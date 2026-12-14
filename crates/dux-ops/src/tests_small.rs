use std::fs;
use std::path::Path;

use super::tests_journal::{read, write};
use super::*;

fn threads(n: usize) -> Options<'static> {
    Options { small_threads: n, ..Options::default() }
}

fn leftovers(dir: &Path) -> usize {
    fs::read_dir(dir).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().ends_with(".duxpart")).count()
}

#[test]
fn con_hilos_una_carpeta_de_ficheros_pequenos_se_copia_entera_con_diario_y_deshacer() {
    let tmp = tempfile::tempdir().unwrap();
    let (src, dest) = (tmp.path().join("fotos"), tmp.path().join("destino"));
    for i in 0..300 {
        write(&src.join(format!("f{i:03}.txt")), &format!("fichero {i}"));
    }
    fs::write(src.join("grande.bin"), vec![3u8; 2 * 1024 * 1024 + 17]).unwrap();
    fs::create_dir_all(&dest).unwrap();
    let journal = tmp.path().join("diario");
    let options = Options { small_threads: 4, journal_dir: Some(journal.clone()), ..Options::default() };
    let end = run_with(Job::Copy { sources: vec![src.clone()], dest_dir: dest.clone(), conflict: Conflict::Skip }, options, &Control::default(), &mut |_| {});
    assert_eq!(end.progress.phase, Phase::Done);
    assert!(end.progress.errors.is_empty(), "{:?}", end.progress.errors);
    assert_eq!(end.progress.files_done, 301);
    assert_eq!(end.progress.bytes_done, end.progress.bytes_total);
    let copied = dest.join("fotos");
    assert_eq!(read(&copied.join("f123.txt")), "fichero 123");
    assert_eq!(fs::read(copied.join("grande.bin")).unwrap().len(), 2 * 1024 * 1024 + 17);
    assert_eq!(fs::read_dir(&copied).unwrap().count(), 301);
    assert_eq!(leftovers(&copied), 0);
    assert_eq!(fs::read_dir(&journal).map(|d| d.count()).unwrap_or(0), 0, "el diario se borra al terminar");
    let undone = undo(&end.undo.unwrap(), &Control::default(), &mut |_| {});
    assert_eq!(undone.progress.phase, Phase::Done);
    assert!(!copied.exists(), "deshacer quita lo copiado por los hilos");
}

#[test]
fn con_hilos_conservar_ambos_no_pisa_un_nombre_libre_reservado_por_otro_fichero() {
    let tmp = tempfile::tempdir().unwrap();
    let (src, dest) = (tmp.path().join("a"), tmp.path().join("b"));
    write(&src.join("x.txt"), "nuevo x");
    write(&src.join("x (2).txt"), "nuevo x2");
    for i in 0..20 {
        write(&src.join(format!("otro{i}.txt")), "relleno");
    }
    write(&dest.join("a/x.txt"), "viejo x");
    let end = quiet_threads(Job::Copy { sources: vec![src], dest_dir: dest.clone(), conflict: Conflict::KeepBoth }, 4);
    assert!(end.progress.errors.is_empty(), "{:?}", end.progress.errors);
    let out = dest.join("a");
    let mut found: Vec<String> = fs::read_dir(&out).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with('x')).map(|e| read(&e.path())).collect();
    found.sort();
    assert_eq!(found, vec!["nuevo x", "nuevo x2", "viejo x"], "ningún fichero pisa a otro");
}

fn quiet_threads(job: Job, n: usize) -> Outcome {
    run_with(job, threads(n), &Control::default(), &mut |_| {})
}

#[test]
fn con_hilos_las_preguntas_de_conflicto_van_de_una_en_una_desde_el_hilo_del_trabajo() {
    let tmp = tempfile::tempdir().unwrap();
    let (src, dest) = (tmp.path().join("a"), tmp.path().join("b"));
    for i in 0..10 {
        write(&src.join(format!("{i}.txt")), &format!("nuevo {i}"));
    }
    write(&dest.join("a/3.txt"), "viejo");
    write(&dest.join("a/7.txt"), "viejo");
    let caller = std::thread::current().id();
    let mut asked = Vec::new();
    let mut ask = |info: &ConflictInfo| {
        assert_eq!(std::thread::current().id(), caller);
        asked.push(info.dst.file_name().unwrap().to_string_lossy().into_owned());
        ConflictAnswer { decision: Decision::Overwrite, apply_to_all: false }
    };
    let options = Options { small_threads: 4, on_conflict: Some(&mut ask), ..Options::default() };
    let end = run_with(Job::Copy { sources: vec![src], dest_dir: dest.clone(), conflict: Conflict::Ask }, options, &Control::default(), &mut |_| {});
    assert_eq!(end.progress.phase, Phase::Done);
    asked.sort();
    assert_eq!(asked, vec!["3.txt", "7.txt"]);
    assert_eq!(read(&dest.join("a/3.txt")), "nuevo 3");
    assert_eq!(read(&dest.join("a/9.txt")), "nuevo 9");
}

#[test]
fn con_hilos_cancelar_a_mitad_no_deja_temporales() {
    let tmp = tempfile::tempdir().unwrap();
    let (src, dest) = (tmp.path().join("a"), tmp.path().join("b"));
    for i in 0..600 {
        write(&src.join(format!("{i}.txt")), &"x".repeat(2000));
    }
    fs::create_dir_all(&dest).unwrap();
    let control = Control::default();
    let mut report = |p: &Progress| {
        if p.files_done >= 100 {
            control.cancel();
        }
    };
    let end = run_with(Job::Copy { sources: vec![src], dest_dir: dest.clone(), conflict: Conflict::Skip }, threads(4), &control, &mut report);
    assert_eq!(end.progress.phase, Phase::Cancelled);
    let out = dest.join("a");
    assert_eq!(leftovers(&out), 0);
    let copied = fs::read_dir(&out).unwrap().count();
    assert!(copied < 600, "se paró antes de acabar ({copied})");
}

#[test]
fn sin_hilos_y_con_verificacion_se_copia_como_antes() {
    let tmp = tempfile::tempdir().unwrap();
    let (src, dest) = (tmp.path().join("a"), tmp.path().join("b"));
    for i in 0..5 {
        write(&src.join(format!("{i}.txt")), &format!("dato {i}"));
    }
    fs::create_dir_all(&dest).unwrap();
    let options = Options { small_threads: 8, verify: true, ..Options::default() };
    let end = run_with(Job::Copy { sources: vec![src], dest_dir: dest.clone(), conflict: Conflict::Skip }, options, &Control::default(), &mut |_| {});
    assert_eq!(end.progress.phase, Phase::Done);
    assert_eq!(read(&dest.join("a/4.txt")), "dato 4");
}

/// Medida a mano del criterio de F15: `DUX_SMALL_BENCH=/ruta cargo test --release tests_small::veinte_mil -- --ignored --nocapture`.
#[test]
#[ignore]
fn veinte_mil_ficheros_de_4_kb_con_y_sin_hilos() {
    let Ok(root) = std::env::var("DUX_SMALL_BENCH") else { return };
    let root = Path::new(&root);
    let src = root.join("origen");
    fs::create_dir_all(&src).unwrap();
    let block = vec![b'x'; 4096];
    for i in 0..20_000 {
        fs::write(src.join(format!("{i:05}.dat")), &block).unwrap();
    }
    for sync in [false, true] {
        for n in [1, 4, 16, 32] {
            let dest = root.join(format!("destino-{n}-{sync}"));
            fs::create_dir_all(&dest).unwrap();
            let start = std::time::Instant::now();
            let options = Options { small_threads: n, sync: Some(sync), ..Options::default() };
            let end = run_with(Job::Copy { sources: vec![src.clone()], dest_dir: dest.clone(), conflict: Conflict::Skip }, options, &Control::default(), &mut |_| {});
            assert_eq!(end.progress.files_done, 20_000);
            println!("fsync={sync} hilos={n}: {:.2} s", start.elapsed().as_secs_f64());
            fs::remove_dir_all(&dest).unwrap();
        }
    }
    fs::remove_dir_all(&src).unwrap();
}
