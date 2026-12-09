use std::ffi::OsString;
use std::fs;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use super::*;
use crate::ExtrasError;

fn dir() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

fn write(path: &Path, bytes: usize) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, vec![b'x'; bytes]).unwrap();
}

fn quiet(root: &Path, options: &ScanOptions) -> Result<SizeNode, ExtrasError> {
    scan(root, options, &AtomicBool::new(false), &|_| {})
}

/// a.bin (1000), sub/b.bin (300), sub/deep/c.bin (50), sub/deep/d.bin (20), vacia/
fn sample(root: &Path) {
    write(&root.join("a.bin"), 1000);
    write(&root.join("sub/b.bin"), 300);
    write(&root.join("sub/deep/c.bin"), 50);
    write(&root.join("sub/deep/d.bin"), 20);
    fs::create_dir(root.join("vacia")).unwrap();
}

fn child<'a>(node: &'a SizeNode, name: &str) -> &'a SizeNode {
    node.children.iter().find(|c| c.name == name).unwrap_or_else(|| panic!("falta {name}"))
}

#[test]
fn el_tamano_de_una_carpeta_suma_todo_lo_que_contiene() {
    let d = dir();
    sample(d.path());
    let tree = quiet(d.path(), &ScanOptions::default()).unwrap();
    assert_eq!((tree.sizes.apparent, tree.sizes.files, tree.sizes.dirs, tree.sizes.links, tree.sizes.errors), (1370, 4, 3, 0, 0));
    assert!(tree.is_dir);
    assert_eq!(tree.children.iter().map(|c| c.name.to_str().unwrap()).collect::<Vec<_>>(), ["a.bin", "sub", "vacia"]);
    let sub = child(&tree, "sub");
    assert_eq!((sub.sizes.apparent, sub.sizes.files, sub.sizes.dirs, sub.is_dir), (370, 3, 1, true));
    assert_eq!(child(sub, "deep").sizes.apparent, 70);
    assert_eq!(child(child(sub, "deep"), "c.bin").sizes.apparent, 50);
    assert_eq!((child(&tree, "vacia").sizes.apparent, child(&tree, "vacia").children.len()), (0, 0));
}

#[cfg(unix)]
#[test]
fn en_unix_se_da_tambien_el_espacio_ocupado_en_disco() {
    let d = dir();
    write(&d.path().join("a.bin"), 10_000);
    let tree = quiet(d.path(), &ScanOptions::default()).unwrap();
    let on_disk = tree.sizes.on_disk.unwrap();
    assert!(on_disk.is_multiple_of(512) && on_disk >= 512, "{on_disk}");
}

#[test]
fn el_arbol_solo_guarda_los_niveles_pedidos_pero_el_total_es_el_mismo() {
    let d = dir();
    sample(d.path());
    let flat = quiet(d.path(), &ScanOptions { tree_depth: 0, ..ScanOptions::default() }).unwrap();
    assert_eq!((flat.sizes.apparent, flat.children.len()), (1370, 0));
    let one = quiet(d.path(), &ScanOptions { tree_depth: 1, ..ScanOptions::default() }).unwrap();
    assert_eq!(one.children.len(), 3);
    assert_eq!((child(&one, "sub").sizes.apparent, child(&one, "sub").children.len()), (370, 0));
}

#[test]
fn los_hijos_que_pasan_del_tope_se_resumen_en_otros() {
    let d = dir();
    for i in 1..=500usize {
        write(&d.path().join(format!("f{i:03}")), i);
    }
    let tree = quiet(d.path(), &ScanOptions { max_children: 10, ..ScanOptions::default() }).unwrap();
    assert_eq!(tree.children.iter().map(|c| c.sizes.apparent).collect::<Vec<_>>(), (491..=500).rev().collect::<Vec<u64>>());
    assert_eq!(tree.other_count, 490);
    assert_eq!(tree.other.apparent + tree.children.iter().map(|c| c.sizes.apparent).sum::<u64>(), tree.sizes.apparent);
    assert_eq!(tree.sizes.apparent, 500 * 501 / 2);
}

#[cfg(unix)]
#[test]
fn un_enlace_simbolico_no_se_sigue() {
    let d = dir();
    write(&d.path().join("fuera/grande.bin"), 100_000);
    write(&d.path().join("dentro/a.bin"), 10);
    std::os::unix::fs::symlink(d.path().join("fuera"), d.path().join("dentro/a-carpeta")).unwrap();
    std::os::unix::fs::symlink(d.path().join("fuera/grande.bin"), d.path().join("dentro/a-fichero")).unwrap();
    std::os::unix::fs::symlink(d.path().join("dentro"), d.path().join("dentro/bucle")).unwrap();
    let tree = quiet(&d.path().join("dentro"), &ScanOptions::default()).unwrap();
    assert_eq!((tree.sizes.files, tree.sizes.dirs, tree.sizes.links), (1, 0, 3));
    assert!(tree.sizes.apparent < 1000, "{}", tree.sizes.apparent);
    assert!(!child(&tree, "a-carpeta").is_dir);
    let link = quiet(&d.path().join("dentro/a-carpeta"), &ScanOptions::default()).unwrap();
    assert_eq!((link.is_dir, link.sizes.links, link.sizes.files), (false, 1, 0));
}

#[cfg(unix)]
#[test]
fn un_fichero_con_varios_enlaces_duros_se_cuenta_una_vez() {
    let d = dir();
    write(&d.path().join("a/original.bin"), 5000);
    fs::create_dir(d.path().join("b")).unwrap();
    fs::hard_link(d.path().join("a/original.bin"), d.path().join("a/gemelo.bin")).unwrap();
    fs::hard_link(d.path().join("a/original.bin"), d.path().join("b/otro.bin")).unwrap();
    write(&d.path().join("b/suelto.bin"), 7);
    for threads in [1, 4] {
        let tree = quiet(d.path(), &ScanOptions { threads, ..ScanOptions::default() }).unwrap();
        assert_eq!((tree.sizes.apparent, tree.sizes.files), (5007, 4));
        let single = fs::metadata(d.path().join("a/original.bin")).map(|m| std::os::unix::fs::MetadataExt::blocks(&m) * 512).unwrap();
        let loose = fs::metadata(d.path().join("b/suelto.bin")).map(|m| std::os::unix::fs::MetadataExt::blocks(&m) * 512).unwrap();
        assert_eq!(tree.sizes.on_disk, Some(single + loose));
    }
}

#[test]
fn el_resultado_no_depende_del_numero_de_hilos() {
    let d = dir();
    for i in 0..40 {
        for j in 0..25 {
            write(&d.path().join(format!("d{i}/s{}/f{j}", j % 3)), i * 7 + j);
        }
    }
    let one = quiet(d.path(), &ScanOptions { threads: 1, ..ScanOptions::default() }).unwrap();
    let many = quiet(d.path(), &ScanOptions { threads: 8, ..ScanOptions::default() }).unwrap();
    assert_eq!(one, many);
    assert_eq!((one.sizes.files, one.sizes.dirs), (1000, 160));
}

#[test]
fn se_informa_del_progreso_y_de_cada_subcarpeta_terminada() {
    let d = dir();
    sample(d.path());
    let done: Mutex<Vec<(OsString, u64)>> = Mutex::default();
    let last: Mutex<Option<Progress>> = Mutex::default();
    let tree = scan(d.path(), &ScanOptions::default(), &AtomicBool::new(false), &|event| match event {
        ScanEvent::ChildDone { name, sizes } => done.lock().unwrap().push((name.to_os_string(), sizes.apparent)),
        ScanEvent::Progress(progress) => *last.lock().unwrap() = Some(progress),
    })
    .unwrap();
    let mut done = done.into_inner().unwrap();
    done.sort();
    assert_eq!(done, vec![("sub".into(), 370), ("vacia".into(), 0)]);
    assert_eq!(last.into_inner().unwrap(), Some(Progress { files: 4, dirs: 3, bytes: tree.sizes.apparent, errors: 0 }));
}

#[test]
fn el_calculo_se_puede_cancelar() {
    let d = dir();
    sample(d.path());
    assert_eq!(scan(d.path(), &ScanOptions::default(), &AtomicBool::new(true), &|_| {}), Err(ExtrasError::Cancelled));
    let cancel = AtomicBool::new(false);
    let midway = scan(d.path(), &ScanOptions { threads: 2, ..ScanOptions::default() }, &cancel, &|event| {
        if matches!(event, ScanEvent::ChildDone { .. }) {
            cancel.store(true, Ordering::Relaxed);
        }
    });
    assert_eq!(midway, Err(ExtrasError::Cancelled));
}

#[test]
fn una_raiz_que_no_existe_es_un_error_y_un_fichero_da_su_tamano() {
    let d = dir();
    write(&d.path().join("solo.bin"), 42);
    assert_eq!(quiet(&d.path().join("no-existe"), &ScanOptions::default()), Err(ExtrasError::NotFound));
    let leaf = quiet(&d.path().join("solo.bin"), &ScanOptions::default()).unwrap();
    assert_eq!((leaf.is_dir, leaf.sizes.apparent, leaf.sizes.files, leaf.name.clone()), (false, 42, 1, "solo.bin".into()));
}

#[cfg(unix)]
#[test]
fn una_subcarpeta_ilegible_cuenta_como_error_y_el_resto_se_suma() {
    use std::os::unix::fs::PermissionsExt;
    let d = dir();
    write(&d.path().join("visible.bin"), 10);
    write(&d.path().join("cerrada/oculto.bin"), 99);
    fs::set_permissions(d.path().join("cerrada"), fs::Permissions::from_mode(0o000)).unwrap();
    let readable_anyway = fs::read_dir(d.path().join("cerrada")).is_ok();
    let tree = quiet(d.path(), &ScanOptions::default());
    let closed = quiet(&d.path().join("cerrada"), &ScanOptions::default());
    fs::set_permissions(d.path().join("cerrada"), fs::Permissions::from_mode(0o755)).unwrap();
    if readable_anyway {
        return;
    }
    let tree = tree.unwrap();
    assert_eq!((tree.sizes.apparent, tree.sizes.errors, child(&tree, "cerrada").sizes.errors), (10, 1, 1));
    assert_eq!(closed, Err(ExtrasError::PermissionDenied));
}

#[cfg(unix)]
#[test]
fn un_nombre_no_utf8_se_mide_y_se_conserva() {
    use std::os::unix::ffi::OsStrExt;
    let d = dir();
    let odd = std::ffi::OsStr::from_bytes(b"dir\xff");
    fs::create_dir(d.path().join(odd)).unwrap();
    fs::write(d.path().join(odd).join(std::ffi::OsStr::from_bytes(b"\xfe.bin")), [0u8; 33]).unwrap();
    let tree = quiet(d.path(), &ScanOptions::default()).unwrap();
    assert_eq!((tree.children[0].name.as_os_str(), tree.children[0].sizes.apparent), (odd, 33));
}

#[test]
fn la_cache_guarda_tamanos_y_se_invalida_por_ruta() {
    let d = dir();
    sample(d.path());
    let cache = UsageCache::new(100);
    let tree = quiet(d.path(), &ScanOptions::default()).unwrap();
    cache.insert_tree(d.path(), &tree);
    cache.insert(&d.path().join("sub-vecina"), Sizes { apparent: 5, ..Sizes::default() });
    assert_eq!(cache.len(), 5);
    assert_eq!(cache.get(d.path()).unwrap().apparent, 1370);
    assert_eq!(cache.get(&d.path().join("sub/deep")).unwrap().apparent, 70);
    assert_eq!(cache.get(&d.path().join("a.bin")), None);
    cache.invalidate(&d.path().join("sub"));
    assert_eq!(cache.get(d.path()), None);
    assert_eq!(cache.get(&d.path().join("sub")), None);
    assert_eq!(cache.get(&d.path().join("sub/deep")), None);
    assert!(cache.get(&d.path().join("vacia")).is_some() && cache.get(&d.path().join("sub-vecina")).is_some());
    cache.clear();
    assert!(cache.is_empty());
}

#[test]
fn la_cache_no_crece_mas_alla_de_su_capacidad_y_descarta_lo_mas_antiguo() {
    let cache = UsageCache::new(100);
    for i in 0..1000 {
        cache.insert(Path::new(&format!("/c/{i}")), Sizes::default());
        assert!(cache.len() <= 100);
    }
    assert!(cache.get(Path::new("/c/999")).is_some() && cache.get(Path::new("/c/0")).is_none());
}

fn overlap(a: &Rect, b: &Rect) -> f64 {
    let w = (a.x + a.w).min(b.x + b.w) - a.x.max(b.x);
    let h = (a.y + a.h).min(b.y + b.h) - a.y.max(b.y);
    if w > 0.0 && h > 0.0 { w * h } else { 0.0 }
}

/// Los rectángulos cubren `bounds` sin salirse ni solaparse y cada área es proporcional a su peso.
fn assert_tiles(rects: &[Rect], weights: &[u64], bounds: Rect) {
    assert_eq!(rects.len(), weights.len());
    let total: u64 = weights.iter().sum();
    let eps = bounds.area() * 1e-9;
    let mut covered = 0.0;
    for (i, (rect, &weight)) in rects.iter().zip(weights).enumerate() {
        let want = bounds.area() * weight as f64 / total as f64;
        assert!((rect.area() - want).abs() <= want * 1e-6 + eps, "celda {i}: área {} y tocaba {want}", rect.area());
        assert!(rect.x >= bounds.x - 1e-6 && rect.y >= bounds.y - 1e-6 && rect.x + rect.w <= bounds.x + bounds.w + 1e-6 && rect.y + rect.h <= bounds.y + bounds.h + 1e-6, "celda {i} se sale: {rect:?}");
        covered += rect.area();
    }
    assert!((covered - bounds.area()).abs() <= bounds.area() * 1e-6, "cubierto {covered} de {}", bounds.area());
    for a in 0..rects.len() {
        for b in a + 1..rects.len() {
            assert!(overlap(&rects[a], &rects[b]) <= eps + 1e-6, "se solapan {a} y {b}: {:?} {:?}", rects[a], rects[b]);
        }
    }
}

#[test]
fn el_mapa_cubre_el_rectangulo_sin_solaparse_y_con_areas_proporcionales() {
    let cases: [(&[u64], Rect); 5] = [
        (&[6, 6, 4, 3, 2, 2, 1], Rect::new(0.0, 0.0, 600.0, 400.0)),
        (&[100, 50, 25, 12, 6, 3, 1, 1, 1], Rect::new(10.0, 20.0, 300.0, 700.0)),
        (&[1], Rect::new(0.0, 0.0, 50.0, 80.0)),
        (&[3, 900, 1, 40, 40, 7], Rect::new(-5.0, -5.0, 123.0, 77.0)),
        (&[u64::MAX / 4, u64::MAX / 4, 1 << 40], Rect::new(0.0, 0.0, 1920.0, 1080.0)),
    ];
    for (weights, bounds) in cases {
        assert_tiles(&squarify(weights, bounds), weights, bounds);
    }
    let many: Vec<u64> = (1..=500u64).rev().collect();
    assert_tiles(&squarify(&many, Rect::new(0.0, 0.0, 1000.0, 600.0)), &many, Rect::new(0.0, 0.0, 1000.0, 600.0));
}

#[test]
fn las_celdas_del_mapa_salen_razonablemente_cuadradas() {
    for rect in squarify(&[6, 6, 4, 3, 2, 2, 1], Rect::new(0.0, 0.0, 600.0, 400.0)) {
        assert!((rect.w / rect.h).max(rect.h / rect.w) < 4.0, "{rect:?}");
    }
}

#[test]
fn pesos_cero_y_rectangulos_vacios_no_rompen_el_mapa() {
    let rects = squarify(&[10, 0, 5, 0], Rect::new(0.0, 0.0, 100.0, 100.0));
    assert_eq!((rects[1].area(), rects[3].area()), (0.0, 0.0));
    assert!((rects[0].area() + rects[2].area() - 10_000.0).abs() < 1e-6);
    assert!(squarify(&[], Rect::new(0.0, 0.0, 10.0, 10.0)).is_empty());
    for bounds in [Rect::new(0.0, 0.0, 0.0, 10.0), Rect::new(0.0, 0.0, -3.0, 10.0), Rect::new(0.0, 0.0, f64::NAN, 10.0), Rect::new(0.0, 0.0, f64::INFINITY, 10.0)] {
        assert!(squarify(&[1, 2], bounds).iter().all(|r| r.area() == 0.0));
    }
    assert!(squarify(&[0, 0], Rect::new(0.0, 0.0, 10.0, 10.0)).iter().all(|r| r.area() == 0.0));
}

fn leaf(name: &str, size: u64) -> SizeNode {
    SizeNode { name: name.into(), is_dir: false, sizes: Sizes { apparent: size, files: 1, ..Sizes::default() }, children: vec![], other: Sizes::default(), other_count: 0 }
}

fn folder(name: &str, children: Vec<SizeNode>) -> SizeNode {
    let apparent = children.iter().map(|c| c.sizes.apparent).sum();
    SizeNode { name: name.into(), is_dir: true, sizes: Sizes { apparent, ..Sizes::default() }, children, other: Sizes::default(), other_count: 0 }
}

fn forest() -> SizeNode {
    let photos = folder("fotos", vec![leaf("a.jpg", 300), leaf("b.jpg", 200), folder("2024", vec![leaf("c.jpg", 60), leaf("d.jpg", 40)])]);
    folder("raiz", vec![photos, leaf("video.mkv", 300), leaf("nota.txt", 100), leaf("vacio", 0)])
}

const BOUNDS: Rect = Rect { x: 0.0, y: 0.0, w: 800.0, h: 500.0 };

#[test]
fn el_mapa_de_un_arbol_cubre_el_rectangulo_en_cada_nivel() {
    let cells = treemap(&forest(), BOUNDS, &TreemapOptions { max_depth: 3, max_cells: 100, min_side: 0.0, padding: 0.0 });
    let level = |depth: usize, parent: &[&str]| -> Vec<&Cell> { cells.iter().filter(|c| c.depth == depth && c.path[..depth - 1].iter().map(|p| p.to_str().unwrap()).eq(parent.iter().copied())).collect() };
    let check = |list: Vec<&Cell>, bounds: Rect| assert_tiles(&list.iter().map(|c| c.rect).collect::<Vec<_>>(), &list.iter().map(|c| c.size).collect::<Vec<_>>(), bounds);
    let top = level(1, &[]);
    assert_eq!(top.iter().map(|c| (c.path[0].to_str().unwrap(), c.size, c.kind, c.leaf)).collect::<Vec<_>>(), [("fotos", 600, CellKind::Dir, false), ("video.mkv", 300, CellKind::File, true), ("nota.txt", 100, CellKind::File, true)]);
    let photos = top[0].rect;
    check(top, BOUNDS);
    let inside = level(2, &["fotos"]);
    assert_eq!(inside.len(), 3);
    let year = inside.iter().find(|c| c.kind == CellKind::Dir).unwrap().rect;
    check(inside, photos);
    check(level(3, &["fotos", "2024"]), year);
    let leaves: Vec<&Cell> = cells.iter().filter(|c| c.leaf).collect();
    assert_eq!(leaves.len(), 6);
    check(leaves, BOUNDS);
}

#[test]
fn el_mapa_respeta_la_profundidad_maxima_y_el_margen() {
    let flat = treemap(&forest(), BOUNDS, &TreemapOptions { max_depth: 1, ..TreemapOptions::default() });
    assert!(flat.len() == 3 && flat.iter().all(|c| c.depth == 1 && c.leaf));
    let padded = treemap(&forest(), BOUNDS, &TreemapOptions { max_depth: 2, max_cells: 100, min_side: 0.0, padding: 5.0 });
    let outer = padded.iter().find(|c| c.path == ["fotos"]).unwrap().rect;
    for cell in padded.iter().filter(|c| c.depth == 2) {
        assert!(cell.rect.x >= outer.x + 5.0 - 1e-9 && cell.rect.y >= outer.y + 5.0 - 1e-9 && cell.rect.x + cell.rect.w <= outer.x + outer.w - 5.0 + 1e-9);
    }
    assert!(padded.iter().all(|c| c.depth <= 2));
}

#[test]
fn el_mapa_agrupa_lo_pequeno_en_otros_y_no_pasa_del_tope_de_celdas() {
    let mut files: Vec<SizeNode> = (1..=1000u64).map(|i| leaf(&format!("f{i}"), i)).collect();
    files.push(leaf("enorme", 1_000_000));
    let mut root = folder("raiz", files);
    root.other = Sizes { apparent: 5_000, ..Sizes::default() };
    root.other_count = 50;
    root.sizes.apparent += 5_000;
    let capped = treemap(&root, BOUNDS, &TreemapOptions { max_depth: 1, max_cells: 20, min_side: 0.0, padding: 0.0 });
    assert_eq!(capped.len(), 20);
    assert_eq!(capped.iter().map(|c| c.size).sum::<u64>(), root.sizes.apparent);
    assert_eq!(capped[19].kind, CellKind::Other { count: 50 + 1001 - 19 });
    assert_tiles(&capped.iter().map(|c| c.rect).collect::<Vec<_>>(), &capped.iter().map(|c| c.size).collect::<Vec<_>>(), BOUNDS);
    let coarse = treemap(&root, BOUNDS, &TreemapOptions { max_depth: 1, max_cells: 5000, min_side: 10.0, padding: 0.0 });
    let (other, shown) = coarse.split_last().unwrap();
    assert!(matches!(other.kind, CellKind::Other { .. }));
    assert!(shown.len() < 1001 && shown.iter().all(|c| c.rect.area() >= 100.0 - 1e-6));
    assert_eq!(coarse.iter().map(|c| c.size).sum::<u64>(), root.sizes.apparent);
    assert!(treemap(&root, BOUNDS, &TreemapOptions { max_cells: 0, ..TreemapOptions::default() }).is_empty());
    assert!(treemap(&folder("vacia", vec![]), BOUNDS, &TreemapOptions::default()).is_empty());
}

#[test]
fn el_mapa_de_un_recorrido_real_reparte_todo_el_tamano() {
    let d = dir();
    sample(d.path());
    let tree = quiet(d.path(), &ScanOptions::default()).unwrap();
    let cells = treemap(&tree, BOUNDS, &TreemapOptions { max_depth: 4, max_cells: 100, min_side: 0.0, padding: 0.0 });
    let leaves: Vec<&Cell> = cells.iter().filter(|c| c.leaf).collect();
    assert_eq!(leaves.iter().map(|c| c.size).sum::<u64>(), 1370);
    assert_tiles(&leaves.iter().map(|c| c.rect).collect::<Vec<_>>(), &leaves.iter().map(|c| c.size).collect::<Vec<_>>(), BOUNDS);
}

#[test]
fn el_espacio_del_volumen_da_total_y_libre() {
    let d = dir();
    let space = volume_space(d.path()).unwrap();
    assert!(space.total > 0 && space.free <= space.total && space.available <= space.free, "{space:?}");
    assert_eq!(volume_space(&d.path().join("no-existe")), Err(ExtrasError::NotFound));
}

/// `cargo test -p dux-extras --release -- --ignored --nocapture rendimiento`
#[test]
#[ignore = "prueba de rendimiento: crea unos 50 000 ficheros"]
fn rendimiento_del_calculo_de_uso_sobre_50_000_ficheros() {
    let d = dir();
    let start = Instant::now();
    for i in 0..500 {
        let folder = d.path().join(format!("d{:02}/s{i:03}", i % 25));
        fs::create_dir_all(&folder).unwrap();
        for j in 0..100 {
            fs::write(folder.join(format!("f{j:03}.dat")), [0u8; 64]).unwrap();
        }
    }
    println!("crear 50 000 ficheros en {} carpetas: {:?}", 525, start.elapsed());
    for threads in [1, 2, 4, 8] {
        let mut best = None;
        for _ in 0..3 {
            let start = Instant::now();
            let tree = quiet(d.path(), &ScanOptions { threads, ..ScanOptions::default() }).unwrap();
            let took = start.elapsed();
            assert_eq!((tree.sizes.files, tree.sizes.dirs, tree.sizes.apparent), (50_000, 525, 3_200_000));
            best = Some(best.map_or(took, |b: std::time::Duration| b.min(took)));
        }
        println!("uso de disco, {threads} hilo(s): {:?} (mejor de 3)", best.unwrap());
    }
    let tree = quiet(d.path(), &ScanOptions { tree_depth: 3, max_children: 200, ..ScanOptions::default() }).unwrap();
    let start = Instant::now();
    let cells = treemap(&tree, BOUNDS, &TreemapOptions::default());
    println!("mapa de árbol: {} celdas en {:?}", cells.len(), start.elapsed());
}
