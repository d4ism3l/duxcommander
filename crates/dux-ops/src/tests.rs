use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

use super::*;

fn run_job(job: Job) -> Progress {
    run(job, &Control::default(), &mut |_| {})
}

fn write(path: &Path, text: &str) {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(path, text).unwrap();
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap()
}

fn no_temp_files(dir: &Path) -> bool {
    fs::read_dir(dir).unwrap().flatten().all(|e| {
        let name = e.file_name().to_string_lossy().into_owned();
        !name.ends_with(".duxpart") && (!e.path().is_dir() || no_temp_files(&e.path()))
    })
}

#[test]
fn copia_un_arbol_y_cuenta_ficheros_y_bytes() {
    let tmp = tempfile::tempdir().unwrap();
    let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
    write(&a.join("dir/uno.txt"), "uno");
    write(&a.join("dir/sub/dos.txt"), "dosdos");
    write(&a.join("suelto.txt"), "x");
    fs::create_dir_all(a.join("dir/vacia")).unwrap();
    fs::create_dir(&b).unwrap();

    let p = run_job(Job::Copy { sources: vec![a.join("dir"), a.join("suelto.txt")], dest_dir: b.clone(), conflict: Conflict::Skip });

    assert_eq!(p.phase, Phase::Done);
    assert_eq!((p.files_total, p.files_done, p.bytes_total, p.bytes_done), (3, 3, 10, 10));
    assert!(p.errors.is_empty());
    assert_eq!(read(&b.join("dir/sub/dos.txt")), "dosdos");
    assert_eq!(read(&b.join("suelto.txt")), "x");
    assert!(b.join("dir/vacia").is_dir());
    assert!(a.join("dir/uno.txt").exists());
    assert!(no_temp_files(&b));
}

#[test]
fn la_copia_conserva_la_fecha_de_modificacion() {
    let tmp = tempfile::tempdir().unwrap();
    let (src, dst) = (tmp.path().join("f.txt"), tmp.path().join("out"));
    write(&src, "contenido");
    fs::create_dir(&dst).unwrap();
    let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_600_000_000);
    fs::File::options().write(true).open(&src).unwrap().set_modified(old).unwrap();

    run_job(Job::Copy { sources: vec![src], dest_dir: dst.clone(), conflict: Conflict::Skip });

    assert_eq!(fs::metadata(dst.join("f.txt")).unwrap().modified().unwrap(), old);
}

#[test]
fn las_politicas_de_conflicto_omiten_sobrescriben_o_conservan_ambos() {
    let tmp = tempfile::tempdir().unwrap();
    let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
    write(&a.join("f.txt"), "nuevo");
    write(&b.join("f.txt"), "viejo");
    let job = |conflict| Job::Copy { sources: vec![a.join("f.txt")], dest_dir: b.clone(), conflict };

    let skipped = run_job(job(Conflict::Skip));
    assert_eq!((skipped.skipped, read(&b.join("f.txt")).as_str()), (1, "viejo"));
    assert_eq!((skipped.files_done, skipped.bytes_done), (1, 5));

    let both = run_job(job(Conflict::KeepBoth));
    assert_eq!(both.skipped, 0);
    assert_eq!((read(&b.join("f.txt")), read(&b.join("f (2).txt"))), ("viejo".to_owned(), "nuevo".to_owned()));

    run_job(job(Conflict::KeepBoth));
    assert_eq!(read(&b.join("f (3).txt")), "nuevo");

    let over = run_job(job(Conflict::Overwrite));
    assert_eq!((over.skipped, read(&b.join("f.txt")).as_str()), (0, "nuevo"));
    assert!(no_temp_files(&b));
}

#[test]
fn sobrescribir_mas_antiguos_solo_pisa_si_el_origen_es_mas_nuevo() {
    let tmp = tempfile::tempdir().unwrap();
    let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
    write(&a.join("f.txt"), "origen");
    write(&b.join("f.txt"), "destino");
    let set = |p: &Path, secs| fs::File::options().write(true).open(p).unwrap().set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(secs)).unwrap();
    let job = || Job::Copy { sources: vec![a.join("f.txt")], dest_dir: b.clone(), conflict: Conflict::OverwriteOlder };

    set(&a.join("f.txt"), 1_000);
    set(&b.join("f.txt"), 2_000);
    assert_eq!(run_job(job()).skipped, 1);
    assert_eq!(read(&b.join("f.txt")), "destino");

    set(&a.join("f.txt"), 3_000);
    assert_eq!(run_job(job()).skipped, 0);
    assert_eq!(read(&b.join("f.txt")), "origen");
}

#[test]
fn copiar_en_la_misma_carpeta_crea_una_copia_con_otro_nombre() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    write(&dir.join("f.txt"), "dato");
    write(&dir.join("carpeta/dentro.txt"), "d");

    let p = run_job(Job::Copy { sources: vec![dir.join("f.txt"), dir.join("carpeta")], dest_dir: dir.to_path_buf(), conflict: Conflict::Overwrite });

    assert!(p.errors.is_empty(), "{:?}", p.errors);
    assert_eq!(read(&dir.join("f (2).txt")), "dato");
    assert_eq!(read(&dir.join("carpeta (2)/dentro.txt")), "d");
    assert_eq!(read(&dir.join("f.txt")), "dato");
}

#[test]
fn una_carpeta_no_se_copia_ni_se_mueve_dentro_de_si_misma() {
    let tmp = tempfile::tempdir().unwrap();
    let a = tmp.path().join("a");
    write(&a.join("sub/f.txt"), "x");

    for job in [
        Job::Copy { sources: vec![a.clone()], dest_dir: a.join("sub"), conflict: Conflict::Skip },
        Job::Move { sources: vec![a.clone()], dest_dir: a.join("sub"), conflict: Conflict::Skip },
    ] {
        let p = run_job(job);
        assert_eq!(p.errors.len(), 1);
        assert_eq!(p.errors[0].code, "into_itself");
    }
    assert!(a.join("sub/f.txt").exists());
    assert!(!a.join("sub/a").exists());
}

#[test]
fn un_fichero_no_sustituye_a_una_carpeta() {
    let tmp = tempfile::tempdir().unwrap();
    let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
    write(&a.join("cosa"), "fichero");
    fs::create_dir_all(b.join("cosa")).unwrap();

    let p = run_job(Job::Copy { sources: vec![a.join("cosa")], dest_dir: b.clone(), conflict: Conflict::Overwrite });

    assert_eq!(p.errors[0].code, "type_mismatch");
    assert!(b.join("cosa").is_dir());
}

#[test]
fn mover_renombra_y_ante_un_conflicto_omitido_conserva_el_origen() {
    let tmp = tempfile::tempdir().unwrap();
    let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
    write(&a.join("libre.txt"), "L");
    write(&a.join("choca.txt"), "origen");
    write(&a.join("dir/f.txt"), "F");
    write(&b.join("choca.txt"), "destino");

    let p = run_job(Job::Move { sources: vec![a.join("libre.txt"), a.join("choca.txt"), a.join("dir")], dest_dir: b.clone(), conflict: Conflict::Skip });

    assert_eq!((p.files_total, p.files_done, p.skipped), (3, 3, 1));
    assert!(!a.join("libre.txt").exists() && read(&b.join("libre.txt")) == "L");
    assert!(!a.join("dir").exists() && read(&b.join("dir/f.txt")) == "F");
    assert_eq!((read(&a.join("choca.txt")), read(&b.join("choca.txt"))), ("origen".to_owned(), "destino".to_owned()));
}

#[test]
fn mover_sobrescribiendo_fusiona_carpetas_y_borra_el_origen() {
    let tmp = tempfile::tempdir().unwrap();
    let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
    write(&a.join("dir/nuevo.txt"), "N");
    write(&a.join("dir/comun.txt"), "de-a");
    write(&b.join("dir/comun.txt"), "de-b");
    write(&b.join("dir/propio.txt"), "P");

    let p = run_job(Job::Move { sources: vec![a.join("dir")], dest_dir: b.clone(), conflict: Conflict::Overwrite });

    assert!(p.errors.is_empty(), "{:?}", p.errors);
    assert!(!a.join("dir").exists());
    assert_eq!(read(&b.join("dir/comun.txt")), "de-a");
    assert_eq!(read(&b.join("dir/nuevo.txt")), "N");
    assert_eq!(read(&b.join("dir/propio.txt")), "P");
}

#[cfg(unix)]
#[test]
fn los_enlaces_se_copian_y_se_borran_como_enlaces_sin_tocar_su_destino() {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir().unwrap();
    let (a, b, secreto) = (tmp.path().join("a"), tmp.path().join("b"), tmp.path().join("secreto"));
    write(&secreto.join("clave.txt"), "no tocar");
    fs::create_dir_all(&a).unwrap();
    fs::create_dir_all(&b).unwrap();
    symlink(&secreto, a.join("enlace")).unwrap();

    let p = run_job(Job::Copy { sources: vec![a.join("enlace")], dest_dir: b.clone(), conflict: Conflict::Skip });
    assert!(p.errors.is_empty());
    assert!(fs::symlink_metadata(b.join("enlace")).unwrap().file_type().is_symlink());
    assert_eq!(fs::read_link(b.join("enlace")).unwrap(), secreto);

    let d = run_job(Job::Delete { sources: vec![b.join("enlace"), a.clone()], to_trash: false });
    assert!(d.errors.is_empty());
    assert!(!b.join("enlace").exists() && !a.exists());
    assert_eq!(read(&secreto.join("clave.txt")), "no tocar");
}

#[test]
fn borrar_definitivamente_quita_ficheros_y_carpetas_y_anota_lo_que_no_existe() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    write(&dir.join("f.txt"), "x");
    write(&dir.join("carpeta/a/b.txt"), "y");

    let p = run_job(Job::Delete { sources: vec![dir.join("f.txt"), dir.join("carpeta"), dir.join("fantasma")], to_trash: false });

    assert_eq!((p.files_total, p.files_done), (3, 3));
    assert_eq!(p.errors.len(), 1);
    assert_eq!(p.errors[0].code, "not_found");
    assert!(!dir.join("f.txt").exists() && !dir.join("carpeta").exists());
}

#[test]
fn cancelar_a_mitad_no_deja_temporales_ni_el_fichero_a_medias() {
    let tmp = tempfile::tempdir().unwrap();
    let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
    fs::create_dir_all(&a).unwrap();
    fs::create_dir_all(&b).unwrap();
    fs::write(a.join("grande.bin"), vec![7u8; 5 * 1024 * 1024]).unwrap();
    write(&a.join("zz-despues.txt"), "no llega");

    let control = Control::default();
    let mut calls = 0;
    let p = run(
        Job::Copy { sources: vec![a.join("grande.bin"), a.join("zz-despues.txt")], dest_dir: b.clone(), conflict: Conflict::Skip },
        &control,
        &mut |p| {
            calls += 1;
            if p.bytes_done >= 2 * 1024 * 1024 {
                control.cancel();
            }
        },
    );

    assert_eq!(p.phase, Phase::Cancelled);
    assert!(calls > 2);
    assert!(!b.join("grande.bin").exists());
    assert!(!b.join("zz-despues.txt").exists());
    assert!(no_temp_files(&b));
    assert!(a.join("grande.bin").exists());
}

#[test]
fn la_pausa_detiene_el_trabajo_hasta_que_se_reanuda() {
    let tmp = tempfile::tempdir().unwrap();
    let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
    write(&a.join("f.txt"), "dato");
    fs::create_dir_all(&b).unwrap();

    let control = std::sync::Arc::new(Control::default());
    control.pause();
    let worker = {
        let (control, a, b) = (control.clone(), a.clone(), b.clone());
        std::thread::spawn(move || run(Job::Copy { sources: vec![a.join("f.txt")], dest_dir: b, conflict: Conflict::Skip }, &control, &mut |_| {}))
    };
    std::thread::sleep(Duration::from_millis(150));
    assert!(!b.join("f.txt").exists());
    assert!(control.is_paused());

    control.resume();
    assert_eq!(worker.join().unwrap().phase, Phase::Done);
    assert_eq!(read(&b.join("f.txt")), "dato");
}

#[test]
fn renombrar_en_el_sitio_no_pisa_un_nombre_existente() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    write(&dir.join("a.txt"), "A");
    write(&dir.join("b.txt"), "B");

    assert_eq!(rename_in_place(&dir.join("a.txt"), "b.txt"), Err("already_exists".to_owned()));
    assert_eq!(rename_in_place(&dir.join("a.txt"), "c.txt"), Ok(dir.join("c.txt")));
    assert_eq!((read(&dir.join("c.txt")), read(&dir.join("b.txt"))), ("A".to_owned(), "B".to_owned()));
}

#[test]
fn los_nombres_libres_respetan_la_extension() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    write(&dir.join("a.tar.gz"), "");
    write(&dir.join("sin_ext"), "");
    assert_eq!(copy::free_name(&dir.join("a.tar.gz")), dir.join("a.tar (2).gz"));
    assert_eq!(copy::free_name(&dir.join("sin_ext")), dir.join("sin_ext (2)"));
}
