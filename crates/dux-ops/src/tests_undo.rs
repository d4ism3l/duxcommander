use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use super::tests_journal::{codes, quiet, read, snapshot, write};
use super::*;

fn dirs() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
    fs::create_dir_all(&a).unwrap();
    fs::create_dir_all(&b).unwrap();
    (tmp, a, b)
}

fn undo_quiet(record: &UndoRecord) -> Outcome {
    undo(record, &Control::default(), &mut |_| {})
}

fn failures(progress: &Progress) -> Vec<(PathBuf, &str)> {
    let mut all: Vec<_> = progress.errors.iter().map(|e| (PathBuf::from(&e.path), e.code.as_str())).collect();
    all.sort();
    all
}

#[test]
fn deshacer_una_copia_borra_solo_lo_que_creo_y_no_ha_cambiado() {
    let (_tmp, a, b) = dirs();
    write(&a.join("dir/uno.txt"), "uno");
    write(&a.join("dir/sub/dos.txt"), "dos");
    write(&a.join("suelto.txt"), "suelto");
    write(&a.join("choca.txt"), "nuevo");
    write(&b.join("choca.txt"), "viejo");
    write(&b.join("propio.txt"), "estaba antes");
    let job = Job::Copy { sources: vec![a.join("dir"), a.join("suelto.txt"), a.join("choca.txt")], dest_dir: b.clone(), conflict: Conflict::Overwrite };

    let record = quiet(job, Options::default()).undo.unwrap();
    assert_eq!((record.kind, record.undone, record.truncated), (UndoKind::Copy, false, false));
    assert_eq!(record.overwritten(), vec![b.join("choca.txt").as_path()]);
    assert!(record.can_undo());
    write(&b.join("dir/uno.txt"), "editado por el usuario después de copiar");

    let back = undo_quiet(&record);

    assert_eq!(back.progress.phase, Phase::Done);
    assert_eq!(
        failures(&back.progress),
        [(b.join("choca.txt"), "overwrite_not_restorable"), (b.join("dir"), "not_empty"), (b.join("dir/uno.txt"), "changed")]
    );
    assert_eq!(read(&b.join("dir/uno.txt")), "editado por el usuario después de copiar");
    assert!(!b.join("dir/sub").exists() && !b.join("suelto.txt").exists());
    assert_eq!(read(&b.join("choca.txt")), "nuevo");
    assert_eq!(read(&b.join("propio.txt")), "estaba antes");
    assert_eq!(snapshot(&a).len(), 6);
}

#[test]
fn un_fichero_que_conserva_el_tamano_pero_no_la_fecha_tampoco_se_borra() {
    let (_tmp, a, b) = dirs();
    write(&a.join("f.txt"), "12345");
    let record = quiet(Job::Copy { sources: vec![a.join("f.txt")], dest_dir: b.clone(), conflict: Conflict::Skip }, Options::default()).undo.unwrap();
    fs::write(b.join("f.txt"), "abcde").unwrap();
    fs::File::options().write(true).open(b.join("f.txt")).unwrap().set_modified(SystemTime::now() + Duration::from_secs(3)).unwrap();

    let back = undo_quiet(&record);

    assert_eq!(codes(&back.progress), ["changed"]);
    assert_eq!(read(&b.join("f.txt")), "abcde");
    assert!(back.undo.is_none());
}

#[test]
fn deshacer_rehacer_y_volver_a_deshacer_una_copia() {
    let (_tmp, a, b) = dirs();
    write(&a.join("dir/uno.txt"), "uno");
    write(&a.join("dir/sub/dos.txt"), "dos");
    fs::create_dir_all(a.join("dir/vacia")).unwrap();
    write(&a.join("suelto.txt"), "suelto");
    let copied = quiet(Job::Copy { sources: vec![a.join("dir"), a.join("suelto.txt")], dest_dir: b.clone(), conflict: Conflict::Skip }, Options::default());
    let after_copy = snapshot(&b);
    assert_eq!(after_copy, snapshot(&a));

    let undone = undo_quiet(&copied.undo.unwrap());
    assert!(undone.progress.errors.is_empty(), "{:?}", undone.progress.errors);
    assert!(snapshot(&b).is_empty());
    let redo = undone.undo.unwrap();
    assert!(redo.undone);

    let redone = undo_quiet(&redo);
    assert!(redone.progress.errors.is_empty(), "{:?}", redone.progress.errors);
    assert_eq!(snapshot(&b), after_copy);
    let again = redone.undo.unwrap();
    assert!(!again.undone);

    let undone_again = undo_quiet(&again);
    assert!(undone_again.progress.errors.is_empty(), "{:?}", undone_again.progress.errors);
    assert!(snapshot(&b).is_empty());
    assert_eq!(snapshot(&a).len(), 6);
}

#[test]
fn deshacer_un_movimiento_devuelve_cada_cosa_a_su_sitio_sin_pisar_nada() {
    let (_tmp, a, b) = dirs();
    write(&a.join("f.txt"), "F");
    write(&a.join("g.txt"), "G");
    write(&a.join("dir/dentro.txt"), "D");
    let before = snapshot(&a);
    let job = Job::Move { sources: vec![a.join("f.txt"), a.join("g.txt"), a.join("dir")], dest_dir: b.clone(), conflict: Conflict::Skip };

    let moved = quiet(job, Options::default());
    assert!(snapshot(&a).is_empty());
    write(&a.join("g.txt"), "otro fichero ocupa el sitio");

    let back = undo_quiet(&moved.undo.unwrap());

    assert_eq!(failures(&back.progress), [(a.join("g.txt"), "already_exists")]);
    assert_eq!(read(&a.join("g.txt")), "otro fichero ocupa el sitio");
    assert_eq!(read(&b.join("g.txt")), "G");
    assert_eq!((read(&a.join("f.txt")), read(&a.join("dir/dentro.txt"))), ("F".to_owned(), "D".to_owned()));
    assert_eq!(snapshot(&b).len(), 1);

    fs::remove_file(a.join("g.txt")).unwrap();
    fs::remove_file(b.join("g.txt")).unwrap();
    write(&a.join("g.txt"), "G");
    assert_eq!(snapshot(&a), before);
    let redone = undo_quiet(&back.undo.unwrap());
    assert!(redone.progress.errors.is_empty(), "{:?}", redone.progress.errors);
    assert_eq!((read(&b.join("f.txt")), read(&b.join("dir/dentro.txt"))), ("F".to_owned(), "D".to_owned()));
    assert!(!a.join("f.txt").exists() && !a.join("dir").exists());
}

#[test]
fn deshacer_un_movimiento_que_fusiono_carpetas_devuelve_lo_movido_y_avisa_de_lo_pisado() {
    let (_tmp, a, b) = dirs();
    write(&a.join("dir/nuevo.txt"), "N");
    write(&a.join("dir/comun.txt"), "de-a");
    write(&a.join("dir/sub/hondo.txt"), "H");
    fs::create_dir_all(a.join("dir/vacia")).unwrap();
    write(&b.join("dir/comun.txt"), "de-b");
    write(&b.join("dir/propio.txt"), "P");
    let before = snapshot(&a);

    let moved = quiet(Job::Move { sources: vec![a.join("dir")], dest_dir: b.clone(), conflict: Conflict::Overwrite }, Options::default());
    assert!(moved.progress.errors.is_empty(), "{:?}", moved.progress.errors);
    assert!(!a.join("dir").exists());
    let record = moved.undo.unwrap();
    assert_eq!(record.overwritten(), vec![b.join("dir/comun.txt").as_path()]);

    let back = undo_quiet(&record);

    assert_eq!(failures(&back.progress), [(b.join("dir/comun.txt"), "overwrite_not_restorable")]);
    assert_eq!(snapshot(&a), before);
    assert_eq!(snapshot(&b).into_keys().collect::<Vec<_>>(), [PathBuf::from("dir"), PathBuf::from("dir/propio.txt")]);
    assert_eq!(read(&b.join("dir/propio.txt")), "P");

    let redone = undo_quiet(&back.undo.unwrap());
    assert!(redone.progress.errors.is_empty(), "{:?}", redone.progress.errors);
    assert!(!a.join("dir").exists());
    assert_eq!(snapshot(&b).len(), 1 + 6);
}

#[test]
fn un_movimiento_que_dejo_el_origen_en_su_sitio_se_deshace_como_una_copia() {
    let (_tmp, a, b) = dirs();
    write(&a.join("dir/libre.txt"), "L");
    write(&a.join("dir/choca.txt"), "de-a");
    write(&b.join("dir/choca.txt"), "de-b");
    let before = (snapshot(&a), snapshot(&b));

    let moved = quiet(Job::Move { sources: vec![a.join("dir")], dest_dir: b.clone(), conflict: Conflict::Skip }, Options::default());
    assert_eq!(moved.progress.skipped, 1);
    assert_eq!(read(&b.join("dir/libre.txt")), "L");
    let record = moved.undo.unwrap();
    assert!(record.ops.iter().all(|op| matches!(op, UndoOp::Copied { .. })), "{:?}", record.ops);

    let back = undo_quiet(&record);

    assert!(back.progress.errors.is_empty(), "{:?}", back.progress.errors);
    assert_eq!((snapshot(&a), snapshot(&b)), before);
}

#[test]
fn renombrar_se_deshace_volviendo_al_nombre_anterior() {
    let (_tmp, a, _b) = dirs();
    write(&a.join("viejo.txt"), "V");
    write(&a.join("otro.txt"), "O");

    assert_eq!(rename_with_undo(&a.join("viejo.txt"), "../fuera.txt").unwrap_err(), "invalid_name");
    assert_eq!(rename_with_undo(&a.join("viejo.txt"), "otro.txt").unwrap_err(), "already_exists");
    let (target, record) = rename_with_undo(&a.join("viejo.txt"), "nuevo.txt").unwrap();
    assert_eq!((target, record.kind), (a.join("nuevo.txt"), UndoKind::Rename));
    assert!(!a.join("viejo.txt").exists());

    let back = undo_quiet(&record);
    assert!(back.progress.errors.is_empty());
    assert_eq!(read(&a.join("viejo.txt")), "V");
    assert!(!a.join("nuevo.txt").exists());

    undo_quiet(&back.undo.unwrap());
    assert_eq!(read(&a.join("nuevo.txt")), "V");
}

#[test]
fn una_carpeta_creada_se_quita_al_deshacer_solo_si_esta_vacia() {
    let (_tmp, a, _b) = dirs();
    assert_eq!(create_dir_with_undo(&a, "sub/dir").unwrap_err(), "invalid_name");
    let (path, record) = create_dir_with_undo(&a, "nueva").unwrap();
    assert_eq!((path.clone(), record.kind), (a.join("nueva"), UndoKind::CreateDir));
    assert_eq!(create_dir_with_undo(&a, "nueva").unwrap_err(), "already_exists");
    write(&path.join("algo.txt"), "el usuario metió algo");

    let refused = undo_quiet(&record);
    assert_eq!(codes(&refused.progress), ["not_empty"]);
    assert!(refused.undo.is_none());
    assert_eq!(read(&path.join("algo.txt")), "el usuario metió algo");

    fs::remove_file(path.join("algo.txt")).unwrap();
    let back = undo_quiet(&record);
    assert!(back.progress.errors.is_empty());
    assert!(!path.exists());

    undo_quiet(&back.undo.unwrap());
    assert!(path.is_dir());
}

#[test]
fn un_borrado_definitivo_no_se_puede_deshacer_y_lo_dice() {
    let (_tmp, a, _b) = dirs();
    write(&a.join("f.txt"), "adiós");
    write(&a.join("dir/g.txt"), "adiós");

    let deleted = quiet(Job::Delete { sources: vec![a.join("f.txt"), a.join("dir"), a.join("fantasma")], to_trash: false }, Options::default());
    let record = deleted.undo.unwrap();
    assert_eq!((record.kind, record.ops.len(), record.can_undo()), (UndoKind::Delete, 2, false));

    let back = undo_quiet(&record);

    assert_eq!(codes(&back.progress), ["undo_unsupported", "undo_unsupported"]);
    assert!(back.undo.is_none());
    assert!(snapshot(&a).is_empty());
}

#[test]
fn una_copia_cortada_devuelve_un_registro_que_deshace_lo_que_llego_a_hacer() {
    let (_tmp, a, b) = dirs();
    let sources: Vec<PathBuf> = (1..=5).map(|i| a.join(format!("{i}.txt"))).collect();
    sources.iter().for_each(|p| write(p, "contenido"));
    let options = Options { fault: Some(Fault { abort_after_files: Some(2), ..Fault::default() }), ..Options::default() };

    let cut = quiet(Job::Copy { sources, dest_dir: b.clone(), conflict: Conflict::Skip }, options);
    assert_eq!(snapshot(&b).len(), 2);
    undo_quiet(&cut.undo.unwrap());

    assert!(snapshot(&b).is_empty());
}

#[test]
fn el_registro_se_guarda_y_se_lee_como_json_y_uno_de_otra_version_se_rechaza() {
    let (_tmp, a, b) = dirs();
    write(&a.join("dir/f.txt"), "F");
    write(&a.join("pisa.txt"), "nuevo");
    write(&b.join("pisa.txt"), "viejo");
    let record = quiet(Job::Copy { sources: vec![a.join("dir"), a.join("pisa.txt")], dest_dir: b.clone(), conflict: Conflict::Overwrite }, Options::default()).undo.unwrap();

    let text = serde_json::to_string(&record).unwrap();
    let loaded: UndoRecord = serde_json::from_str(&text).unwrap();
    assert_eq!(loaded, record);
    assert!(serde_json::from_str::<UndoRecord>("{\"version\":1,\"kind\":\"copy\",\"undone\":false,\"ops\":[{\"op\":\"formatear\"}],\"truncated\":false}").is_err());

    let future = UndoRecord { version: UNDO_VERSION + 1, ..loaded.clone() };
    let refused = undo_quiet(&future);
    assert_eq!(codes(&refused.progress), ["unsupported_version"]);
    assert_eq!(read(&b.join("dir/f.txt")), "F");

    let back = undo_quiet(&loaded);
    assert_eq!(codes(&back.progress), ["overwrite_not_restorable"]);
    assert!(!b.join("dir").exists());
}

#[test]
fn deshacer_se_puede_cancelar() {
    let (_tmp, a, b) = dirs();
    let sources: Vec<PathBuf> = (1..=5).map(|i| a.join(format!("{i}.txt"))).collect();
    sources.iter().for_each(|p| write(p, "contenido"));
    let record = quiet(Job::Copy { sources, dest_dir: b.clone(), conflict: Conflict::Skip }, Options::default()).undo.unwrap();
    let control = Control::default();

    let back = undo(&record, &control, &mut |p| {
        if p.files_done == 2 {
            control.cancel();
        }
    });

    assert_eq!(back.progress.phase, Phase::Cancelled);
    assert_eq!(snapshot(&b).len(), 2);
    assert_eq!(back.undo.unwrap().ops.len(), 3);
}

/// Mover entre dos sistemas de ficheros obliga a copiar y borrar. Solo se puede probar si la
/// máquina tiene `/dev/shm` en un dispositivo distinto del de la carpeta temporal.
#[cfg(target_os = "linux")]
#[test]
fn mover_entre_dispositivos_copia_borra_el_origen_y_se_puede_deshacer() {
    use std::os::unix::fs::MetadataExt;
    let (_tmp, a, _b) = dirs();
    let Ok(other) = tempfile::tempdir_in("/dev/shm") else { return };
    if fs::metadata(other.path()).unwrap().dev() == fs::metadata(&a).unwrap().dev() {
        return;
    }
    let b: &Path = other.path();
    write(&a.join("dir/f.txt"), "F");
    write(&a.join("dir/sub/g.txt"), "G");
    write(&a.join("suelto.txt"), "S");
    let before = snapshot(&a);

    let moved = quiet(Job::Move { sources: vec![a.join("dir"), a.join("suelto.txt")], dest_dir: b.to_path_buf(), conflict: Conflict::Skip }, Options::default());
    assert!(moved.progress.errors.is_empty(), "{:?}", moved.progress.errors);
    assert!(snapshot(&a).is_empty());
    assert_eq!(snapshot(b), before);

    let back = undo_quiet(&moved.undo.unwrap());
    assert!(back.progress.errors.is_empty(), "{:?}", back.progress.errors);
    assert_eq!(snapshot(&a), before);
    assert!(snapshot(b).is_empty());
}

/// Usa la papelera de verdad del usuario, así que no corre por defecto:
/// `cargo test -p dux-ops -- --ignored papelera`.
#[cfg(any(target_os = "windows", all(unix, not(target_os = "macos"), not(target_os = "ios"), not(target_os = "android"))))]
#[test]
#[ignore = "manda un fichero a la papelera real del usuario y lo restaura"]
fn lo_enviado_a_la_papelera_se_restaura_al_deshacer() {
    let base = std::env::var_os("DUX_OPS_TRASH_TEST_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let tmp = tempfile::tempdir_in(base).unwrap();
    let a = tmp.path().to_path_buf();
    let name = format!("dux-ops-prueba-{}.txt", std::process::id());
    write(&a.join(&name), "ida y vuelta");
    write(&a.join("carpeta-prueba/dentro.txt"), "dentro");

    let trashed = quiet(Job::Delete { sources: vec![a.join(&name), a.join("carpeta-prueba")], to_trash: true }, Options::default());
    assert!(trashed.progress.errors.is_empty(), "{:?}", trashed.progress.errors);
    assert!(snapshot(&a).is_empty());
    let record = trashed.undo.unwrap();
    assert!(record.can_undo());

    let back = undo_quiet(&record);
    assert!(back.progress.errors.is_empty(), "{:?}", back.progress.errors);
    assert_eq!(read(&a.join(&name)), "ida y vuelta");
    assert_eq!(read(&a.join("carpeta-prueba/dentro.txt")), "dentro");

    write(&a.join("ocupado.txt"), "v1");
    let occupied = quiet(Job::Delete { sources: vec![a.join("ocupado.txt")], to_trash: true }, Options::default()).undo.unwrap();
    write(&a.join("ocupado.txt"), "v2, creado después");
    assert_eq!(codes(&undo_quiet(&occupied).progress), ["already_exists"]);
    assert_eq!(read(&a.join("ocupado.txt")), "v2, creado después");
    fs::remove_file(a.join("ocupado.txt")).unwrap();
    assert!(undo_quiet(&occupied).progress.errors.is_empty());
    assert_eq!(read(&a.join("ocupado.txt")), "v1");

    let again = undo_quiet(&back.undo.unwrap());
    assert!(again.progress.errors.is_empty(), "{:?}", again.progress.errors);
    assert!(!a.join(&name).exists());
    let restored = undo_quiet(&again.undo.unwrap());
    assert!(restored.progress.errors.is_empty(), "{:?}", restored.progress.errors);
    assert_eq!(read(&a.join(&name)), "ida y vuelta");
    assert_eq!(read(&a.join("carpeta-prueba/dentro.txt")), "dentro");
    let left: Vec<_> = trash::os_limited::list().unwrap().into_iter().filter(|item| item.original_parent.starts_with(&a)).collect();
    assert!(left.is_empty(), "no debe quedar nada de la prueba en la papelera: {left:?}");
}

/// Con la papelera de freedesktop los enlaces no pasan por ella (la librería entra en un bucle
/// con un enlace a una carpeta en otro dispositivo): se quitan y deshacer los vuelve a crear.
#[cfg(all(unix, not(target_os = "macos"), not(target_os = "ios"), not(target_os = "android")))]
#[test]
fn a_la_papelera_va_el_enlace_y_no_lo_que_apunta() {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir().unwrap();
    let a = tmp.path().join("panel");
    let target = tmp.path().join("destino");
    write(&target.join("valioso.txt"), "no tocar");
    write(&tmp.path().join("suelto.txt"), "tampoco");
    fs::create_dir_all(&a).unwrap();
    symlink(&target, a.join("enlace-carpeta")).unwrap();
    symlink(tmp.path().join("suelto.txt"), a.join("enlace-fichero")).unwrap();
    symlink(tmp.path().join("no-existe"), a.join("enlace-roto")).unwrap();
    let names = ["enlace-carpeta", "enlace-fichero", "enlace-roto"];

    let sources = names.iter().map(|n| a.join(n)).collect();
    let trashed = quiet(Job::Delete { sources, to_trash: true }, Options::default());
    assert!(trashed.progress.errors.is_empty(), "{:?}", trashed.progress.errors);
    assert!(fs::read_dir(&a).unwrap().next().is_none());
    assert_eq!(read(&target.join("valioso.txt")), "no tocar");
    assert_eq!(read(&tmp.path().join("suelto.txt")), "tampoco");
    let record = trashed.undo.unwrap();
    assert!(record.can_undo());
    assert!(record.ops.iter().all(|op| matches!(op, UndoOp::LinkRemoved { .. })), "{:?}", record.ops);

    let back = undo_quiet(&record);
    assert!(back.progress.errors.is_empty(), "{:?}", back.progress.errors);
    for name in names {
        assert!(fs::symlink_metadata(a.join(name)).unwrap().file_type().is_symlink(), "{name}");
    }
    assert_eq!(fs::read_link(a.join("enlace-carpeta")).unwrap(), target);
    assert_eq!(read(&a.join("enlace-carpeta/valioso.txt")), "no tocar");

    fs::remove_file(a.join("enlace-roto")).unwrap();
    symlink(&target, a.join("enlace-roto")).unwrap();
    let again = undo_quiet(&back.undo.unwrap());
    assert_eq!(codes(&again.progress), ["changed"], "un enlace que ya apunta a otro sitio no se quita");
    assert!(fs::symlink_metadata(a.join("enlace-roto")).is_ok());
    assert!(fs::symlink_metadata(a.join("enlace-carpeta")).is_err() && fs::symlink_metadata(a.join("enlace-fichero")).is_err());
    assert_eq!(read(&target.join("valioso.txt")), "no tocar");
}
