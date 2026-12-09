//! Pruebas de extremo a extremo de las transferencias contra el servidor FTP de pruebas.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use dux_vfs::Vfs;

use crate::testserver::{Behavior, FixedPassword, ServerTls, TestServer};
use crate::tests::{both, connect, fast, limited, plain, set_mtime};
use crate::time::system_ms;
use crate::{ConflictPolicy, FtpError, FtpVfs, TransferOptions, TransferSummary, TransferTotals, count_download, count_upload, download, upload};

const OLD: i64 = 1_710_074_096_000;

fn pattern(len: usize, seed: u8) -> Vec<u8> {
    (0..len).map(|i| (i as u32).wrapping_mul(31).wrapping_add(u32::from(seed)) as u8).collect()
}

fn policy(conflict: ConflictPolicy) -> TransferOptions {
    TransferOptions { conflict, ..TransferOptions::default() }
}

fn down(vfs: &FtpVfs, sources: &[&str], dest: &Path, options: &TransferOptions) -> Result<TransferSummary, FtpError> {
    let sources: Vec<PathBuf> = sources.iter().map(PathBuf::from).collect();
    download(vfs, &sources, dest, options, &AtomicBool::new(false), &mut |_| {})
}

fn up(vfs: &FtpVfs, sources: &[PathBuf], dest: &str, options: &TransferOptions) -> Result<TransferSummary, FtpError> {
    upload(vfs, sources, Path::new(dest), options, &AtomicBool::new(false), &mut |_| {})
}

fn mtime(path: &Path) -> i64 {
    system_ms(fs::metadata(path).unwrap().modified().unwrap()).unwrap()
}

/// Rutas relativas de todo lo que hay bajo `root`, ordenadas (las carpetas acaban en `/`).
fn tree(root: &Path) -> Vec<String> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
        for item in fs::read_dir(dir).unwrap() {
            let path = item.unwrap().path();
            let relative = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
            if fs::symlink_metadata(&path).unwrap().is_dir() {
                out.push(format!("{relative}/"));
                walk(root, &path, out);
            } else {
                out.push(relative);
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort();
    out
}

fn no_leftovers(root: &Path) {
    let parts: Vec<String> = tree(root).into_iter().filter(|p| p.ends_with(".duxpart")).collect();
    assert_eq!(parts, Vec::<String>::new(), "no debe quedar ningún temporal");
}

fn make_remote_tree(server: &TestServer) -> u64 {
    fs::create_dir_all(server.path("arbol/sub/vacia")).unwrap();
    fs::write(server.path("arbol/a.txt"), pattern(70_000, 1)).unwrap();
    fs::write(server.path("arbol/sub/b con espacio.bin"), pattern(130_000, 2)).unwrap();
    fs::write(server.path("arbol/sub/cero"), b"").unwrap();
    fs::write(server.path("suelto.txt"), b"suelto").unwrap();
    for file in ["arbol/a.txt", "arbol/sub/b con espacio.bin", "arbol/sub/cero", "suelto.txt"] {
        set_mtime(&server.path(file), OLD);
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink("/etc/passwd", server.path("arbol/enlace")).unwrap();
    70_000 + 130_000 + 6
}

#[test]
fn descargar_un_arbol_cuenta_antes_informa_del_progreso_y_conserva_fechas() {
    for server in both() {
        let bytes = make_remote_tree(&server);
        let vfs = connect(&server);
        let local = tempfile::tempdir().unwrap();
        let sources = [PathBuf::from("/arbol"), PathBuf::from("/suelto.txt")];
        let cancel = AtomicBool::new(false);
        let expected = TransferTotals { files: 4, dirs: 3, bytes };
        assert_eq!(count_download(&vfs, &sources, &cancel).unwrap(), expected);

        let mut seen: Vec<(u64, u64, u64, u64, PathBuf, u64, u64)> = Vec::new();
        let summary = download(&vfs, &sources, local.path(), &TransferOptions::default(), &cancel, &mut |p| {
            seen.push((p.files_total, p.files_done, p.bytes_total, p.bytes_done, p.current.to_owned(), p.file_bytes, p.file_size));
        })
        .unwrap();

        assert_eq!(summary.totals, expected);
        assert_eq!((summary.files_transferred, summary.files_skipped, summary.files_resumed), (4, 0, 0));
        assert_eq!(summary.bytes_transferred, bytes);
        assert_eq!(summary.failed, vec![]);
        assert_eq!(summary.special_skipped, u64::from(cfg!(unix)), "el enlace no se sigue ni se copia");
        assert_eq!(summary.dates_not_preserved, 0);
        assert_eq!(tree(local.path()), ["arbol/", "arbol/a.txt", "arbol/sub/", "arbol/sub/b con espacio.bin", "arbol/sub/cero", "arbol/sub/vacia/", "suelto.txt"]);
        assert_eq!(fs::read(local.path().join("arbol/a.txt")).unwrap(), pattern(70_000, 1));
        assert_eq!(fs::read(local.path().join("arbol/sub/b con espacio.bin")).unwrap(), pattern(130_000, 2));
        assert_eq!(fs::read(local.path().join("suelto.txt")).unwrap(), b"suelto");
        for file in ["arbol/a.txt", "arbol/sub/b con espacio.bin", "suelto.txt"] {
            assert_eq!(mtime(&local.path().join(file)), OLD, "{file}: fecha exacta por MLSD o MDTM");
        }

        assert!(seen.iter().all(|s| s.0 == 4 && s.2 == bytes));
        assert!(seen.windows(2).all(|w| w[0].3 <= w[1].3 && w[0].1 <= w[1].1), "el progreso no retrocede");
        assert_eq!(seen.last().map(|s| (s.1, s.3)), Some((4, bytes)));
        assert!(seen.iter().any(|s| s.4 == Path::new("/arbol/sub/b con espacio.bin") && s.5 > 0 && s.5 < s.6 && s.6 == 130_000), "progreso dentro del fichero en curso");
        assert_eq!(server.count("TYPE A"), 0);
    }
}

#[test]
fn subir_un_arbol_cuenta_antes_y_deja_los_ficheros_con_su_fecha() {
    for server in both() {
        let local = tempfile::tempdir().unwrap();
        fs::create_dir_all(local.path().join("arbol/sub/vacia")).unwrap();
        fs::write(local.path().join("arbol/a.txt"), pattern(70_000, 3)).unwrap();
        fs::write(local.path().join("arbol/sub/b con espacio.bin"), pattern(130_000, 4)).unwrap();
        fs::write(local.path().join("arbol/sub/cero"), b"").unwrap();
        fs::write(local.path().join("suelto.txt"), b"suelto").unwrap();
        for file in ["arbol/a.txt", "arbol/sub/b con espacio.bin", "suelto.txt"] {
            set_mtime(&local.path().join(file), OLD + 321);
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink("/etc/passwd", local.path().join("arbol/enlace")).unwrap();
        fs::create_dir(server.path("destino")).unwrap();
        let vfs = connect(&server);
        let sources = [local.path().join("arbol"), local.path().join("suelto.txt")];
        let cancel = AtomicBool::new(false);
        let expected = TransferTotals { files: 4, dirs: 3, bytes: 200_006 };
        assert_eq!(count_upload(&sources, &cancel).unwrap(), expected);

        let mut last = (0, 0);
        let mut monotonic = true;
        let summary = upload(&vfs, &sources, Path::new("/destino"), &TransferOptions::default(), &cancel, &mut |p| {
            monotonic &= p.bytes_done >= last.1 && p.files_done >= last.0;
            last = (p.files_done, p.bytes_done);
        })
        .unwrap();

        assert_eq!(summary.totals, expected);
        assert_eq!((summary.files_transferred, summary.bytes_transferred, summary.failed.len()), (4, 200_006, 0));
        assert_eq!(summary.special_skipped, u64::from(cfg!(unix)));
        assert!(monotonic);
        assert_eq!(last, (4, 200_006));
        let root = server.path("destino");
        assert_eq!(tree(&root), ["arbol/", "arbol/a.txt", "arbol/sub/", "arbol/sub/b con espacio.bin", "arbol/sub/cero", "arbol/sub/vacia/", "suelto.txt"]);
        assert_eq!(fs::read(root.join("arbol/a.txt")).unwrap(), pattern(70_000, 3));
        assert_eq!(fs::read(root.join("arbol/sub/b con espacio.bin")).unwrap(), pattern(130_000, 4));
        if vfs.features().mfmt {
            assert_eq!(summary.dates_not_preserved, 0);
            assert_eq!(mtime(&root.join("arbol/a.txt")), OLD, "MFMT conserva la fecha al segundo");
        } else {
            assert_eq!(summary.dates_not_preserved, 4, "sin MFMT no se puede conservar la fecha y se dice");
        }
        assert_eq!(server.count("STOR /destino/arbol/a.txt.duxpart"), 1, "se sube a un temporal");
        assert_eq!(server.count("RNTO /destino/arbol/a.txt"), 1, "y se renombra al final");
    }
}

#[test]
fn cancelar_una_descarga_aborta_el_canal_de_datos_y_no_deja_restos() {
    let server = TestServer::start(ServerTls::Off, Behavior { throttle: Some((4096, Duration::from_millis(2))), ..Behavior::default() });
    fs::write(server.path("grande.bin"), pattern(1_500_000, 5)).unwrap();
    fs::write(server.path("otro.bin"), b"no debe bajarse").unwrap();
    let vfs = connect(&server);
    let local = tempfile::tempdir().unwrap();
    let cancel = AtomicBool::new(false);
    let sources = [PathBuf::from("/grande.bin"), PathBuf::from("/otro.bin")];
    let result = download(&vfs, &sources, local.path(), &TransferOptions::default(), &cancel, &mut |p| {
        if p.bytes_done > 100_000 {
            cancel.store(true, Ordering::Relaxed);
        }
    });
    assert_eq!(result.unwrap_err().code(), "cancelled");
    assert_eq!(tree(local.path()), Vec::<String>::new(), "ni fichero final ni temporal");
    assert_eq!(server.count("ABOR"), 1);
    assert_eq!(server.count("RETR /otro.bin"), 0);
    assert_eq!(vfs.list(Path::new("/")).unwrap().len(), 2, "la conexión sigue sirviendo");
    assert_eq!(server.logins(), 1, "se leyó la respuesta al ABOR y la sesión quedó sincronizada");
}

#[test]
fn cancelar_una_subida_borra_el_temporal_del_servidor() {
    let server = TestServer::start(ServerTls::Off, Behavior { throttle: Some((4096, Duration::from_millis(2))), ..Behavior::default() });
    let local = tempfile::tempdir().unwrap();
    fs::write(local.path().join("grande.bin"), pattern(3_000_000, 6)).unwrap();
    let vfs = connect(&server);
    let cancel = AtomicBool::new(false);
    let result = upload(&vfs, &[local.path().join("grande.bin")], Path::new("/"), &TransferOptions::default(), &cancel, &mut |p| {
        if p.bytes_done > 200_000 {
            cancel.store(true, Ordering::Relaxed);
        }
    });
    assert_eq!(result.unwrap_err().code(), "cancelled");
    assert_eq!(tree(server.dir.path()), Vec::<String>::new(), "ni fichero final ni temporal en el servidor");
    assert_eq!(server.count("ABOR"), 1);
    assert_eq!(server.count("DELE /grande.bin.duxpart"), 1);
    assert!(vfs.list(Path::new("/")).unwrap().is_empty());
}

#[test]
fn cancelar_antes_de_empezar_no_transfiere_nada() {
    let server = plain();
    fs::write(server.path("a"), b"x").unwrap();
    let vfs = connect(&server);
    let local = tempfile::tempdir().unwrap();
    let cancel = AtomicBool::new(true);
    let result = download(&vfs, &["/a".into()], local.path(), &TransferOptions::default(), &cancel, &mut |_| {});
    assert_eq!(result.unwrap_err().code(), "cancelled");
    assert_eq!(server.count("RETR"), 0);
    assert_eq!(tree(local.path()), Vec::<String>::new());
}

#[test]
fn un_servidor_que_responde_de_mas_al_abor_no_desincroniza_las_operaciones_siguientes() {
    let behavior = Behavior { throttle: Some((4096, Duration::from_millis(2))), sloppy_abort: true, ..Behavior::default() };
    let server = TestServer::start(ServerTls::Off, behavior);
    fs::write(server.path("grande.bin"), pattern(1_500_000, 7)).unwrap();
    let vfs = connect(&server);
    let local = tempfile::tempdir().unwrap();
    let cancel = AtomicBool::new(false);
    let result = download(&vfs, &["/grande.bin".into()], local.path(), &TransferOptions::default(), &cancel, &mut |p| {
        if p.bytes_done > 100_000 {
            cancel.store(true, Ordering::Relaxed);
        }
    });
    assert_eq!(result.unwrap_err().code(), "cancelled");
    assert_eq!(vfs.stat(Path::new("/grande.bin")).unwrap().size, 1_500_000, "respuesta correcta, no una atrasada");
    assert_eq!(vfs.list(Path::new("/")).unwrap().len(), 1);
    assert_eq!(server.logins(), 2, "la sesión dudosa se descartó y se abrió otra");
}

#[test]
fn una_descarga_cortada_se_reanuda_sola_con_rest() {
    for behavior in [Behavior::default(), limited()] {
        let server = TestServer::start(ServerTls::Off, Behavior { cut_after: Some(100_000), ..behavior });
        let content = pattern(400_000, 8);
        fs::write(server.path("datos.bin"), &content).unwrap();
        set_mtime(&server.path("datos.bin"), OLD);
        let vfs = connect(&server);
        let local = tempfile::tempdir().unwrap();
        let summary = down(&vfs, &["/datos.bin"], local.path(), &TransferOptions::default()).unwrap();
        assert_eq!(fs::read(local.path().join("datos.bin")).unwrap(), content);
        assert_eq!((summary.files_transferred, summary.files_resumed, summary.failed.len()), (1, 1, 0));
        assert_eq!(summary.bytes_transferred, 400_000, "no se vuelve a bajar lo que ya estaba");
        let rest: Vec<String> = server.log().into_iter().filter(|l| l.starts_with("REST ")).collect();
        assert_eq!(rest.len(), 1, "{rest:?}");
        let offset: u64 = rest[0][5..].parse().unwrap();
        assert!((100_000..400_000).contains(&offset), "{offset}");
        assert_eq!(server.logins(), 2, "se reconectó tras el corte");
        no_leftovers(local.path());
        assert_eq!(mtime(&local.path().join("datos.bin")), OLD);
    }
}

#[test]
fn una_descarga_cortada_sin_reintentos_deja_el_parcial_y_la_siguiente_llamada_lo_continua() {
    let server = TestServer::start(ServerTls::Off, Behavior { cut_after: Some(100_000), ..Behavior::default() });
    let content = pattern(400_000, 9);
    fs::write(server.path("datos.bin"), &content).unwrap();
    set_mtime(&server.path("datos.bin"), OLD);
    let vfs = connect(&server);
    let local = tempfile::tempdir().unwrap();
    let once = TransferOptions { retries: 0, ..TransferOptions::default() };
    let error = down(&vfs, &["/datos.bin"], local.path(), &once).unwrap_err();
    assert_eq!(error.code(), "network:connection_lost");
    assert_eq!(tree(local.path()), ["datos.bin.duxpart"], "el parcial se conserva; el destino no existe aún");
    let partial = fs::metadata(local.path().join("datos.bin.duxpart")).unwrap().len();
    assert!((100_000..400_000).contains(&partial), "{partial}");

    server.clear_log();
    let summary = down(&vfs, &["/datos.bin"], local.path(), &once).unwrap();
    assert_eq!(server.count(&format!("REST {partial}")), 1);
    assert_eq!((summary.files_resumed, summary.bytes_transferred), (1, 400_000 - partial));
    assert_eq!(fs::read(local.path().join("datos.bin")).unwrap(), content);
    assert_eq!(tree(local.path()), ["datos.bin"]);
}

#[test]
fn si_el_origen_cambio_el_parcial_no_se_reanuda() {
    let server = TestServer::start(ServerTls::Off, Behavior { cut_after: Some(100_000), ..Behavior::default() });
    fs::write(server.path("datos.bin"), pattern(400_000, 10)).unwrap();
    set_mtime(&server.path("datos.bin"), OLD);
    let vfs = connect(&server);
    let local = tempfile::tempdir().unwrap();
    let once = TransferOptions { retries: 0, ..TransferOptions::default() };
    assert!(down(&vfs, &["/datos.bin"], local.path(), &once).is_err());
    assert_eq!(tree(local.path()), ["datos.bin.duxpart"]);

    let changed = pattern(400_000, 11);
    fs::write(server.path("datos.bin"), &changed).unwrap();
    set_mtime(&server.path("datos.bin"), OLD + 5000);
    server.clear_log();
    let summary = down(&vfs, &["/datos.bin"], local.path(), &once).unwrap();
    assert_eq!(server.count("REST"), 0, "otra fecha: se empieza de cero");
    assert_eq!((summary.files_resumed, summary.bytes_transferred), (0, 400_000));
    assert_eq!(fs::read(local.path().join("datos.bin")).unwrap(), changed);

    fs::write(local.path().join("otro.bin.duxpart"), b"basura de otra cosa").unwrap();
    fs::write(server.path("otro.bin"), b"contenido bueno").unwrap();
    let no_resume = TransferOptions { resume: false, ..TransferOptions::default() };
    down(&vfs, &["/otro.bin"], local.path(), &no_resume).unwrap();
    assert_eq!(fs::read(local.path().join("otro.bin")).unwrap(), b"contenido bueno");
    no_leftovers(local.path());
}

#[test]
fn una_subida_cortada_se_reanuda_sola_con_appe() {
    for behavior in [Behavior::default(), limited()] {
        let server = TestServer::start(ServerTls::Off, Behavior { cut_after: Some(100_000), ..behavior });
        let local = tempfile::tempdir().unwrap();
        let content = pattern(2_000_000, 12);
        fs::write(local.path().join("datos.bin"), &content).unwrap();
        let vfs = connect(&server);
        let summary = up(&vfs, &[local.path().join("datos.bin")], "/", &TransferOptions::default()).unwrap();
        assert_eq!(fs::read(server.path("datos.bin")).unwrap(), content);
        assert_eq!((summary.files_transferred, summary.files_resumed, summary.failed.len()), (1, 1, 0));
        assert_eq!(server.count("STOR /datos.bin.duxpart"), 1);
        assert_eq!(server.count("APPE /datos.bin.duxpart"), 1);
        assert_eq!(server.logins(), 2);
        assert_eq!(tree(server.dir.path()), ["datos.bin"]);
    }
}

#[test]
fn una_subida_cortada_sin_reintentos_deja_el_parcial_marcado_y_la_siguiente_llamada_lo_continua() {
    let server = TestServer::start(ServerTls::Off, Behavior { cut_after: Some(100_000), ..Behavior::default() });
    let local = tempfile::tempdir().unwrap();
    let content = pattern(2_000_000, 13);
    fs::write(local.path().join("datos.bin"), &content).unwrap();
    set_mtime(&local.path().join("datos.bin"), OLD + 250);
    let vfs = connect(&server);
    let once = TransferOptions { retries: 0, ..TransferOptions::default() };
    let error = up(&vfs, &[local.path().join("datos.bin")], "/", &once).unwrap_err();
    assert_eq!(error.code(), "network:connection_lost");
    assert_eq!(tree(server.dir.path()), ["datos.bin.duxpart"]);
    let partial = fs::metadata(server.path("datos.bin.duxpart")).unwrap().len();
    assert!((100_000..2_000_000).contains(&partial), "{partial}");
    assert_eq!(mtime(&server.path("datos.bin.duxpart")), OLD, "el parcial lleva la fecha del origen como marca");

    server.clear_log();
    let summary = up(&vfs, &[local.path().join("datos.bin")], "/", &once).unwrap();
    assert_eq!((server.count("APPE /datos.bin.duxpart"), server.count("STOR")), (1, 0));
    assert_eq!((summary.files_resumed, summary.bytes_transferred), (1, 2_000_000 - partial));
    assert_eq!(fs::read(server.path("datos.bin")).unwrap(), content);
    assert_eq!(tree(server.dir.path()), ["datos.bin"]);

    fs::write(server.path("datos.bin.duxpart"), b"parcial de otra version").unwrap();
    fs::remove_file(server.path("datos.bin")).unwrap();
    server.clear_log();
    up(&vfs, &[local.path().join("datos.bin")], "/", &once).unwrap();
    assert_eq!((server.count("APPE"), server.count("STOR")), (0, 1), "un parcial con otra fecha no se continúa");
    assert_eq!(fs::read(server.path("datos.bin")).unwrap(), content);
}

#[test]
fn los_conflictos_al_descargar_siguen_la_politica_elegida() {
    for server in both() {
        fs::write(server.path("a.txt"), b"remoto").unwrap();
        set_mtime(&server.path("a.txt"), OLD);
        let vfs = connect(&server);
        let local = tempfile::tempdir().unwrap();
        let dest = local.path().join("a.txt");
        fs::write(&dest, b"local").unwrap();

        let skipped = down(&vfs, &["/a.txt"], local.path(), &TransferOptions::default()).unwrap();
        assert_eq!((skipped.files_skipped, skipped.files_transferred), (1, 0), "por defecto no se pisa nada");
        assert_eq!(fs::read(&dest).unwrap(), b"local");
        assert_eq!(server.count("RETR"), 0);

        set_mtime(&dest, OLD + 600_000);
        let newer = down(&vfs, &["/a.txt"], local.path(), &policy(ConflictPolicy::OverwriteIfOlder)).unwrap();
        assert_eq!((newer.files_skipped, fs::read(&dest).unwrap()), (1, b"local".to_vec()), "el destino es más nuevo");
        set_mtime(&dest, OLD);
        let same = down(&vfs, &["/a.txt"], local.path(), &policy(ConflictPolicy::OverwriteIfOlder)).unwrap();
        assert_eq!(same.files_skipped, 1, "misma fecha: no es más antiguo");
        set_mtime(&dest, OLD - 600_000);
        let older = down(&vfs, &["/a.txt"], local.path(), &policy(ConflictPolicy::OverwriteIfOlder)).unwrap();
        assert_eq!((older.files_transferred, fs::read(&dest).unwrap()), (1, b"remoto".to_vec()));

        fs::write(&dest, b"local otra vez").unwrap();
        let both_kept = down(&vfs, &["/a.txt"], local.path(), &policy(ConflictPolicy::KeepBoth)).unwrap();
        assert_eq!(both_kept.files_transferred, 1);
        assert_eq!(fs::read(&dest).unwrap(), b"local otra vez");
        assert_eq!(fs::read(local.path().join("a (2).txt")).unwrap(), b"remoto");
        down(&vfs, &["/a.txt"], local.path(), &policy(ConflictPolicy::KeepBoth)).unwrap();
        assert_eq!(fs::read(local.path().join("a (3).txt")).unwrap(), b"remoto");

        let overwritten = down(&vfs, &["/a.txt"], local.path(), &policy(ConflictPolicy::Overwrite)).unwrap();
        assert_eq!((overwritten.files_transferred, fs::read(&dest).unwrap()), (1, b"remoto".to_vec()));
        assert_eq!(tree(local.path()), ["a (2).txt", "a (3).txt", "a.txt"]);
    }
}

#[test]
fn los_conflictos_al_subir_siguen_la_politica_elegida() {
    for behavior in [Behavior::default(), Behavior { rename_refuses_existing: true, ..Behavior::default() }] {
        let server = TestServer::start(ServerTls::Off, behavior);
        let local = tempfile::tempdir().unwrap();
        let source = local.path().join("a.txt");
        fs::write(&source, b"local").unwrap();
        set_mtime(&source, OLD);
        let dest = server.path("a.txt");
        fs::write(&dest, b"remoto").unwrap();
        set_mtime(&dest, OLD + 600_000);
        let vfs = connect(&server);
        let sources = [source.clone()];

        let skipped = up(&vfs, &sources, "/", &TransferOptions::default()).unwrap();
        assert_eq!((skipped.files_skipped, skipped.files_transferred), (1, 0), "por defecto no se pisa nada");
        assert_eq!(fs::read(&dest).unwrap(), b"remoto");
        assert_eq!(server.count("STOR"), 0);

        let newer = up(&vfs, &sources, "/", &policy(ConflictPolicy::OverwriteIfOlder)).unwrap();
        assert_eq!((newer.files_skipped, fs::read(&dest).unwrap()), (1, b"remoto".to_vec()), "el destino es más nuevo");
        set_mtime(&source, OLD + 600_000 + 400);
        let same = up(&vfs, &sources, "/", &policy(ConflictPolicy::OverwriteIfOlder)).unwrap();
        assert_eq!(same.files_skipped, 1, "mismo segundo: no es más antiguo");
        set_mtime(&source, OLD + 900_000);
        let older = up(&vfs, &sources, "/", &policy(ConflictPolicy::OverwriteIfOlder)).unwrap();
        assert_eq!((older.files_transferred, fs::read(&dest).unwrap()), (1, b"local".to_vec()));
        assert_eq!(mtime(&dest), OLD + 900_000);

        fs::write(&dest, b"remoto otra vez").unwrap();
        let both_kept = up(&vfs, &sources, "/", &policy(ConflictPolicy::KeepBoth)).unwrap();
        assert_eq!(both_kept.files_transferred, 1);
        assert_eq!(fs::read(&dest).unwrap(), b"remoto otra vez");
        assert_eq!(fs::read(server.path("a (2).txt")).unwrap(), b"local");

        let overwritten = up(&vfs, &sources, "/", &policy(ConflictPolicy::Overwrite)).unwrap();
        assert_eq!((overwritten.files_transferred, fs::read(&dest).unwrap()), (1, b"local".to_vec()));
        assert_eq!(tree(server.dir.path()), ["a (2).txt", "a.txt"]);
    }
}

#[test]
fn un_elemento_que_falla_se_anota_y_el_resto_sigue() {
    let server = plain();
    fs::create_dir(server.path("d")).unwrap();
    fs::write(server.path("d/dentro.txt"), b"dentro").unwrap();
    fs::write(server.path("bueno.txt"), b"bueno").unwrap();
    let vfs = connect(&server);
    let local = tempfile::tempdir().unwrap();
    fs::write(local.path().join("d"), b"un fichero donde iria la carpeta").unwrap();
    let summary = down(&vfs, &["/d", "/no_existe.txt", "/bueno.txt"], local.path(), &policy(ConflictPolicy::Overwrite)).unwrap();
    let failed: Vec<(String, String)> = summary.failed.iter().map(|f| (f.path.file_name().unwrap().to_string_lossy().into_owned(), f.code.clone())).collect();
    assert_eq!(
        failed,
        [("no_existe.txt".to_owned(), "not_found".to_owned()), ("d".to_owned(), "not_a_directory".to_owned()), ("dentro.txt".to_owned(), "not_a_directory".to_owned())]
    );
    assert_eq!(summary.files_transferred, 1);
    assert_eq!(fs::read(local.path().join("bueno.txt")).unwrap(), b"bueno");
    assert_eq!(fs::read(local.path().join("d")).unwrap(), b"un fichero donde iria la carpeta", "no se pisa un fichero con una carpeta");

    let missing = down(&vfs, &["/bueno.txt"], &local.path().join("no_hay"), &TransferOptions::default()).unwrap_err();
    assert_eq!(missing.code(), "not_found");
    let no_dir = up(&vfs, &[local.path().join("bueno.txt")], "/no_hay", &TransferOptions::default()).unwrap_err();
    assert_eq!(no_dir.code(), "not_found");
}

#[cfg(unix)]
#[test]
fn un_fichero_local_con_salto_de_linea_en_el_nombre_no_se_sube() {
    let server = plain();
    let local = tempfile::tempdir().unwrap();
    fs::write(local.path().join("a\r\nDELE victima"), b"x").unwrap();
    fs::write(local.path().join("normal.txt"), b"normal").unwrap();
    fs::write(server.path("victima"), b"sigue aqui").unwrap();
    let vfs = connect(&server);
    let sources = [local.path().join("a\r\nDELE victima"), local.path().join("normal.txt")];
    let summary = up(&vfs, &sources, "/", &TransferOptions::default()).unwrap();
    assert_eq!(summary.failed.len(), 1);
    assert_eq!(summary.failed[0].code, "invalid_name:line_break");
    assert_eq!(summary.files_transferred, 1);
    assert_eq!(server.count("DELE"), 0);
    assert_eq!(tree(server.dir.path()), ["normal.txt", "victima"]);
}

#[test]
fn si_el_servidor_desaparece_la_transferencia_falla_con_error_de_red_tras_los_reintentos() {
    let server = TestServer::start(ServerTls::Off, Behavior { cut_after: Some(50_000), ..Behavior::default() });
    fs::write(server.path("datos.bin"), pattern(400_000, 14)).unwrap();
    let vfs = FtpVfs::connect(server.profile(), fast(), FixedPassword::good()).unwrap();
    let local = tempfile::tempdir().unwrap();
    let cancel = AtomicBool::new(false);
    let result = download(&vfs, &["/datos.bin".into()], local.path(), &TransferOptions::default(), &cancel, &mut |p| {
        if p.bytes_done > 0 {
            server.set(|b| b.refuse_connections = true);
        }
    });
    let error = result.unwrap_err().code();
    assert!(error.starts_with("network:"), "{error}");
    assert!(!local.path().join("datos.bin").exists(), "nunca aparece un fichero final incompleto");
}
