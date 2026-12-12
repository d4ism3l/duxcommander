use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use super::tests_journal::{codes, noise, quiet, read, snapshot, temp_files, write};
use super::*;

fn dirs() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
    fs::create_dir_all(&a).unwrap();
    fs::create_dir_all(&b).unwrap();
    (tmp, a, b)
}

fn ask_job(a: &Path, b: &Path, names: &[&str]) -> Job {
    for name in names {
        write(&a.join(name), &format!("nuevo {name}"));
        write(&b.join(name), "viejo");
    }
    Job::Copy { sources: names.iter().map(|n| a.join(n)).collect(), dest_dir: b.to_path_buf(), conflict: Conflict::Ask }
}

fn asking<'a>(callback: &'a mut dyn FnMut(&ConflictInfo) -> ConflictAnswer) -> Options<'a> {
    Options { on_conflict: Some(callback), ..Options::default() }
}

#[test]
fn preguntar_por_conflicto_aplica_la_decision_de_cada_fichero() {
    let (_tmp, a, b) = dirs();
    let job = ask_job(&a, &b, &["omitir.txt", "pisar.txt", "ambos.txt", "renombrar.txt"]);
    write(&a.join("libre.txt"), "sin conflicto");
    let Job::Copy { mut sources, dest_dir, conflict } = job else { unreachable!() };
    sources.push(a.join("libre.txt"));
    let mut asked = Vec::new();
    let mut decide = |info: &ConflictInfo| {
        asked.push(info.clone());
        match info.src.file_name().unwrap().to_str().unwrap() {
            "omitir.txt" => Decision::Skip,
            "pisar.txt" => Decision::Overwrite,
            "ambos.txt" => Decision::KeepBoth,
            _ => Decision::Rename("otro nombre.txt".into()),
        }
        .into()
    };

    let end = quiet(Job::Copy { sources, dest_dir, conflict }, asking(&mut decide));

    assert!(end.progress.errors.is_empty(), "{:?}", end.progress.errors);
    assert_eq!((end.progress.files_done, end.progress.skipped), (5, 1));
    assert_eq!(read(&b.join("omitir.txt")), "viejo");
    assert_eq!(read(&b.join("pisar.txt")), "nuevo pisar.txt");
    assert_eq!((read(&b.join("ambos.txt")), read(&b.join("ambos (2).txt"))), ("viejo".to_owned(), "nuevo ambos.txt".to_owned()));
    assert_eq!((read(&b.join("renombrar.txt")), read(&b.join("otro nombre.txt"))), ("viejo".to_owned(), "nuevo renombrar.txt".to_owned()));
    assert_eq!(read(&b.join("libre.txt")), "sin conflicto");
    assert_eq!(asked.len(), 4);
    let first = &asked[0];
    assert_eq!((first.src.clone(), first.dst.clone(), first.src_size, first.dst_size), (a.join("omitir.txt"), b.join("omitir.txt"), 16, 5));
    assert!(first.src_modified.is_some() && first.dst_modified.is_some());
    assert_eq!(end.undo.unwrap().overwritten(), vec![b.join("pisar.txt").as_path()]);
}

#[test]
fn aplicar_a_todos_deja_de_preguntar() {
    let (_tmp, a, b) = dirs();
    let job = ask_job(&a, &b, &["1.txt", "2.txt", "3.txt"]);
    let mut calls = 0;
    let mut decide = |_: &ConflictInfo| {
        calls += 1;
        ConflictAnswer { decision: Decision::Overwrite, apply_to_all: true }
    };

    let end = quiet(job, asking(&mut decide));

    assert_eq!((end.progress.files_done, end.progress.skipped), (3, 0));
    assert_eq!(calls, 1);
    assert!(["1.txt", "2.txt", "3.txt"].iter().all(|n| read(&b.join(n)) == format!("nuevo {n}")));
}

#[test]
fn un_nombre_nuevo_invalido_no_escribe_nada_y_uno_ocupado_vuelve_a_preguntar() {
    let (tmp, a, b) = dirs();
    let job = ask_job(&a, &b, &["malo.txt", "ocupado.txt"]);
    write(&b.join("tambien-existe.txt"), "otro viejo");
    let mut asked = Vec::new();
    let mut decide = |info: &ConflictInfo| {
        asked.push(info.dst.clone());
        let name = match info.dst.file_name().unwrap().to_str().unwrap() {
            "malo.txt" => "../fuera.txt",
            "ocupado.txt" => "tambien-existe.txt",
            _ => "por-fin-libre.txt",
        };
        Decision::Rename(name.into()).into()
    };

    let end = quiet(job, asking(&mut decide));

    assert_eq!(codes(&end.progress), ["invalid_name"]);
    assert!(!tmp.path().join("fuera.txt").exists());
    assert_eq!(asked, [b.join("malo.txt"), b.join("ocupado.txt"), b.join("tambien-existe.txt")]);
    assert_eq!(read(&b.join("por-fin-libre.txt")), "nuevo ocupado.txt");
    assert_eq!((read(&b.join("malo.txt")), read(&b.join("ocupado.txt")), read(&b.join("tambien-existe.txt"))), ("viejo".to_owned(), "viejo".to_owned(), "otro viejo".to_owned()));
    for bad in ["", ".", "..", "a/b", "a\\b", "nul\0o"] {
        assert!(!options::valid_name(bad), "{bad:?}");
    }
}

#[test]
fn cancelar_desde_la_pregunta_cancela_el_trabajo_y_sin_quien_responda_se_omite() {
    let (_tmp, a, b) = dirs();
    let job = ask_job(&a, &b, &["1.txt", "2.txt"]);
    let mut decide = |_: &ConflictInfo| Decision::Cancel.into();
    let cancelled = quiet(job.clone(), asking(&mut decide));
    assert_eq!((cancelled.progress.phase, cancelled.progress.files_done), (Phase::Cancelled, 0));

    let silent = quiet(job.clone(), Options::default());
    assert_eq!((silent.progress.phase, silent.progress.skipped), (Phase::Done, 2));
    assert_eq!(run(job, &Control::default(), &mut |_| {}).skipped, 2);
    assert_eq!((read(&b.join("1.txt")), read(&b.join("2.txt"))), ("viejo".to_owned(), "viejo".to_owned()));
}

#[test]
fn la_verificacion_acepta_una_copia_fiel() {
    let (_tmp, a, b) = dirs();
    let data = noise(2 * 1024 * 1024 + 17, 11);
    fs::write(a.join("datos.bin"), &data).unwrap();
    write(&a.join("vacio.txt"), "");

    let end = quiet(Job::Copy { sources: vec![a.join("datos.bin"), a.join("vacio.txt")], dest_dir: b.clone(), conflict: Conflict::Skip }, Options { verify: true, ..Options::default() });

    assert!(end.progress.errors.is_empty(), "{:?}", end.progress.errors);
    assert!(fs::read(b.join("datos.bin")).unwrap() == data);
    assert_eq!(read(&b.join("vacio.txt")), "");
}

#[test]
fn si_la_verificacion_falla_no_queda_destino_ni_se_pierde_el_que_habia() {
    let (_tmp, a, b) = dirs();
    fs::write(a.join("nuevo.bin"), noise(300_000, 2)).unwrap();
    write(&a.join("pisa.txt"), "contenido nuevo");
    write(&b.join("pisa.txt"), "viejo");
    let options = Options { verify: true, fault: Some(Fault { corrupt_before_verify: true, ..Fault::default() }), ..Options::default() };

    let end = quiet(Job::Copy { sources: vec![a.join("nuevo.bin"), a.join("pisa.txt")], dest_dir: b.clone(), conflict: Conflict::Overwrite }, options);

    assert_eq!(codes(&end.progress), ["verify_failed", "verify_failed"]);
    assert_eq!(end.progress.errors[0].path, a.join("nuevo.bin").to_string_lossy());
    assert!(!b.join("nuevo.bin").exists());
    assert_eq!(read(&b.join("pisa.txt")), "viejo");
    assert!(temp_files(&b).is_empty());
    assert!(end.undo.is_none());
    assert_eq!((end.progress.files_done, end.progress.bytes_done), (2, end.progress.bytes_total));
}

#[test]
fn el_limite_de_velocidad_frena_la_copia() {
    let (_tmp, a, b) = dirs();
    let data = noise(64 * 1024, 4);
    fs::write(a.join("f.bin"), &data).unwrap();
    let job = Job::Copy { sources: vec![a.join("f.bin")], dest_dir: b.clone(), conflict: Conflict::Overwrite };

    let start = Instant::now();
    let end = quiet(job.clone(), Options { rate_limit: Some(128 * 1024), ..Options::default() });
    let limited = start.elapsed();
    assert!(end.progress.errors.is_empty());
    assert!(fs::read(b.join("f.bin")).unwrap() == data);
    assert!(limited >= Duration::from_millis(400), "64 KiB a 128 KiB/s deben tardar medio segundo y tardaron {limited:?}");
    assert!(limited < Duration::from_secs(5), "{limited:?}");

    let start = Instant::now();
    quiet(job, Options { rate_limit: Some(0), ..Options::default() });
    assert!(start.elapsed() < Duration::from_millis(300), "un límite de 0 es no tener límite");
}

#[test]
fn el_limite_de_velocidad_respeta_la_cancelacion() {
    let (_tmp, a, b) = dirs();
    fs::write(a.join("f.bin"), noise(4 * 1024 * 1024, 4)).unwrap();
    let control = std::sync::Arc::new(Control::default());
    let canceller = {
        let control = control.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            control.cancel();
        })
    };

    let start = Instant::now();
    let end = run_with(
        Job::Copy { sources: vec![a.join("f.bin")], dest_dir: b.clone(), conflict: Conflict::Skip },
        Options { rate_limit: Some(1024), ..Options::default() },
        &control,
        &mut |_| {},
    );
    canceller.join().unwrap();

    assert_eq!(end.progress.phase, Phase::Cancelled);
    assert!(start.elapsed() < Duration::from_secs(3), "{:?}", start.elapsed());
    assert!(!b.join("f.bin").exists());
    assert!(temp_files(&b).is_empty());
}

#[test]
fn el_limite_de_velocidad_respeta_la_pausa() {
    let (_tmp, a, b) = dirs();
    fs::write(a.join("f.bin"), noise(32 * 1024, 4)).unwrap();
    let control = std::sync::Arc::new(Control::default());
    let mut resumer = None;

    let start = Instant::now();
    let end = run_with(
        Job::Copy { sources: vec![a.join("f.bin")], dest_dir: b.clone(), conflict: Conflict::Skip },
        Options { rate_limit: Some(256 * 1024), ..Options::default() },
        &control,
        &mut |p| {
            if p.bytes_done > 0 && resumer.is_none() {
                control.pause();
                let control = control.clone();
                resumer = Some(std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(600));
                    control.resume();
                }));
            }
        },
    );
    resumer.unwrap().join().unwrap();

    assert_eq!(end.progress.phase, Phase::Done);
    assert!(start.elapsed() >= Duration::from_millis(600), "{:?}", start.elapsed());
    assert_eq!(fs::read(b.join("f.bin")).unwrap().len(), 32 * 1024);
}

#[cfg(unix)]
#[test]
fn la_copia_dispersa_no_escribe_los_bloques_de_ceros() {
    use std::io::{Seek, SeekFrom, Write};
    use std::os::unix::fs::MetadataExt;
    let (_tmp, a, b) = dirs();
    let mut data = vec![0u8; 8 * 1024 * 1024];
    data[..4096].copy_from_slice(&noise(4096, 1));
    data[5 * 1024 * 1024..5 * 1024 * 1024 + 100].copy_from_slice(&noise(100, 2));
    fs::write(a.join("disco.img"), &data).unwrap();
    fs::write(a.join("acaba-en-ceros.img"), vec![0u8; 3 * 1024 * 1024]).unwrap();
    let job = |dest: &Path| Job::Copy { sources: vec![a.join("disco.img"), a.join("acaba-en-ceros.img")], dest_dir: dest.to_path_buf(), conflict: Conflict::Skip };

    let end = quiet(job(&b), Options { sparse: true, verify: true, ..Options::default() });

    assert!(end.progress.errors.is_empty(), "{:?}", end.progress.errors);
    assert!(fs::read(b.join("disco.img")).unwrap() == data);
    assert_eq!(fs::read(b.join("acaba-en-ceros.img")).unwrap(), vec![0u8; 3 * 1024 * 1024]);

    let probe = b.join("sonda");
    let mut file = fs::File::create(&probe).unwrap();
    file.seek(SeekFrom::Start(4 * 1024 * 1024)).unwrap();
    file.write_all(b"x").unwrap();
    drop(file);
    let holes_supported = fs::metadata(&probe).unwrap().blocks() * 512 < 1024 * 1024;
    if holes_supported {
        let used = fs::metadata(b.join("disco.img")).unwrap().blocks() * 512;
        assert!(used < 4 * 1024 * 1024, "8 MiB casi todo ceros ocupan {used} bytes");
        assert!(fs::metadata(b.join("acaba-en-ceros.img")).unwrap().blocks() * 512 < 1024 * 1024);
    }
}

#[cfg(unix)]
#[test]
fn un_origen_disperso_se_copia_disperso_sin_pedirlo() {
    use std::io::{Seek, SeekFrom, Write};
    use std::os::unix::fs::MetadataExt;
    let (_tmp, a, b) = dirs();
    let mut file = fs::File::create(a.join("vm.img")).unwrap();
    file.write_all(&noise(4096, 3)).unwrap();
    file.seek(SeekFrom::Start(16 * 1024 * 1024)).unwrap();
    file.write_all(&noise(4096, 4)).unwrap();
    drop(file);
    let src_meta = fs::metadata(a.join("vm.img")).unwrap();
    if !crate::copy::is_sparse(&src_meta) {
        return; // el sistema de ficheros de pruebas no admite huecos
    }
    let dense = vec![7u8; 256 * 1024];
    fs::write(a.join("lleno.bin"), &dense).unwrap();
    assert!(!crate::copy::is_sparse(&fs::metadata(a.join("lleno.bin")).unwrap()));

    let end = quiet(
        Job::Copy { sources: vec![a.join("vm.img"), a.join("lleno.bin")], dest_dir: b.clone(), conflict: Conflict::Skip },
        Options { verify: true, ..Options::default() },
    );
    assert!(end.progress.errors.is_empty(), "{:?}", end.progress.errors);
    assert_eq!(fs::read(b.join("vm.img")).unwrap(), fs::read(a.join("vm.img")).unwrap());
    let copied = fs::metadata(b.join("vm.img")).unwrap();
    assert_eq!(copied.len(), src_meta.len());
    assert!(copied.blocks() * 512 < 2 * 1024 * 1024, "16 MiB con huecos ocupan {} bytes", copied.blocks() * 512);
    assert_eq!(fs::read(b.join("lleno.bin")).unwrap(), dense);
}

#[test]
fn se_puede_pedir_que_no_se_conserven_los_atributos() {
    let (_tmp, a, b) = dirs();
    let src = a.join("f.txt");
    write(&src, "contenido");
    let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_600_000_000);
    fs::File::options().write(true).open(&src).unwrap().set_modified(old).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&src, fs::Permissions::from_mode(0o640)).unwrap();
    }
    let (kept, fresh) = (b.join("conserva"), b.join("no-conserva"));
    fs::create_dir_all(&kept).unwrap();
    fs::create_dir_all(&fresh).unwrap();
    let job = |dest: &Path| Job::Copy { sources: vec![src.clone()], dest_dir: dest.to_path_buf(), conflict: Conflict::Skip };

    quiet(job(&kept), Options::default());
    quiet(job(&fresh), Options { preserve_attributes: false, ..Options::default() });

    assert_eq!(fs::metadata(kept.join("f.txt")).unwrap().modified().unwrap(), old);
    let age = fs::metadata(fresh.join("f.txt")).unwrap().modified().unwrap().elapsed().unwrap_or_default();
    assert!(age < Duration::from_secs(60), "sin conservar, la fecha es la de la copia");
    assert_eq!(read(&fresh.join("f.txt")), "contenido");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(kept.join("f.txt")).unwrap().permissions().mode() & 0o777, 0o640);
    }
}

#[test]
fn con_fsync_activado_la_copia_y_el_movimiento_funcionan_igual() {
    let (_tmp, a, b) = dirs();
    write(&a.join("dir/f.txt"), "dato");
    write(&a.join("suelto.txt"), "s");
    let options = || Options { sync: Some(true), ..Options::default() };

    let copied = quiet(Job::Copy { sources: vec![a.join("dir")], dest_dir: b.clone(), conflict: Conflict::Skip }, options());
    let moved = quiet(Job::Move { sources: vec![a.join("suelto.txt")], dest_dir: b.clone(), conflict: Conflict::Skip }, options());

    assert!(copied.progress.errors.is_empty() && moved.progress.errors.is_empty());
    assert_eq!((read(&b.join("dir/f.txt")), read(&b.join("suelto.txt"))), ("dato".to_owned(), "s".to_owned()));
    assert!(!a.join("suelto.txt").exists());
}

#[cfg(unix)]
mod enlaces {
    use std::os::unix::fs::symlink;

    use super::*;

    #[test]
    fn el_origen_no_se_abre_a_traves_de_un_enlace() {
        let (tmp, a, _b) = dirs();
        write(&tmp.path().join("secreto.txt"), "no leer");
        symlink(tmp.path().join("secreto.txt"), a.join("enlace")).unwrap();
        symlink(tmp.path(), a.join("enlace-a-carpeta")).unwrap();
        write(&a.join("normal.txt"), "sí");

        assert_eq!(copy::open_source(&a.join("enlace")).unwrap_err(), "symlink_not_followed");
        assert_eq!(copy::open_source(&a.join("enlace-a-carpeta")).unwrap_err(), "symlink_not_followed");
        assert_eq!(copy::open_source(&a).unwrap_err(), "unsupported_type");
        assert!(copy::open_source(&a.join("normal.txt")).is_ok());
    }

    #[test]
    fn si_una_carpeta_de_destino_pasa_a_ser_un_enlace_no_se_escribe_fuera_del_destino() {
        let (tmp, a, b) = dirs();
        let outside = tmp.path().join("fuera");
        fs::create_dir(&outside).unwrap();
        for i in 0..6 {
            write(&a.join(format!("d/f{i}.txt")), "contenido");
        }
        let mut swapped = false;

        let end = run_with(Job::Copy { sources: vec![a.join("d")], dest_dir: b.clone(), conflict: Conflict::Overwrite }, Options::default(), &Control::default(), &mut |p| {
            if p.files_done == 2 && !swapped {
                swapped = true;
                fs::rename(b.join("d"), b.join("d-de-verdad")).unwrap();
                symlink(&outside, b.join("d")).unwrap();
            }
        });

        assert!(swapped);
        assert!(snapshot(&outside).is_empty(), "nada debe aparecer fuera: {:?}", snapshot(&outside));
        assert_eq!(codes(&end.progress), ["dest_changed"; 4]);
        assert_eq!(snapshot(&b.join("d-de-verdad")).len(), 2);
        assert_eq!(end.undo.unwrap().ops.len(), 3);
    }

    #[test]
    fn un_enlace_plantado_en_el_destino_tras_el_escaneo_no_se_atraviesa() {
        let (tmp, a, b) = dirs();
        let outside = tmp.path().join("fuera");
        write(&outside.join("f.txt"), "no pisar");
        write(&a.join("d/f.txt"), "nuevo");
        write(&a.join("d/sub/g.txt"), "nuevo");
        write(&a.join("suelto.txt"), "nuevo");
        let mut planted = false;

        let end = run_with(
            Job::Copy { sources: vec![a.join("d"), a.join("suelto.txt")], dest_dir: b.clone(), conflict: Conflict::Overwrite },
            Options::default(),
            &Control::default(),
            &mut |p| {
                if p.phase == Phase::Running && !planted {
                    planted = true;
                    symlink(&outside, b.join("d")).unwrap();
                    symlink(outside.join("f.txt"), b.join("suelto.txt")).unwrap();
                }
            },
        );

        assert_eq!(codes(&end.progress), ["type_mismatch"]);
        assert_eq!(snapshot(&outside).len(), 1);
        assert_eq!(read(&outside.join("f.txt")), "no pisar");
        assert_eq!(read(&b.join("suelto.txt")), "nuevo");
        assert!(fs::symlink_metadata(b.join("suelto.txt")).unwrap().is_file(), "el enlace se sustituye, no se escribe a través de él");
    }

    #[test]
    fn si_una_carpeta_de_origen_pasa_a_ser_un_enlace_se_copia_el_enlace_y_no_lo_que_apunta() {
        let (tmp, a, b) = dirs();
        let secret = tmp.path().join("secreto");
        write(&secret.join("clave.txt"), "no copiar");
        write(&a.join("sub/f.txt"), "f");
        write(&a.join("primero.txt"), "p");
        let mut swapped = false;

        let end = run_with(
            Job::Copy { sources: vec![a.join("primero.txt"), a.join("sub")], dest_dir: b.clone(), conflict: Conflict::Skip },
            Options::default(),
            &Control::default(),
            &mut |p| {
                if p.phase == Phase::Running && !swapped {
                    swapped = true;
                    fs::remove_dir_all(a.join("sub")).unwrap();
                    symlink(&secret, a.join("sub")).unwrap();
                }
            },
        );

        assert!(end.progress.errors.is_empty(), "{:?}", end.progress.errors);
        assert!(fs::symlink_metadata(b.join("sub")).unwrap().file_type().is_symlink());
        assert_eq!(snapshot(&b).len(), 2);
        assert_eq!(read(&secret.join("clave.txt")), "no copiar");
    }

    #[test]
    fn un_temporal_a_medias_cambiado_por_un_enlace_no_se_continua() {
        let (tmp, a, b) = dirs();
        let journal_dir = tmp.path().join("diarios");
        let victim = tmp.path().join("victima.bin");
        let data = noise(3 * 1024 * 1024, 8);
        fs::write(a.join("grande.bin"), &data).unwrap();
        let options = Options {
            journal_dir: Some(journal_dir),
            checkpoint_bytes: 256 * 1024,
            fault: Some(Fault { abort_after_bytes: Some(2 * 1024 * 1024), ..Fault::default() }),
            ..Options::default()
        };
        let cut = quiet(Job::Copy { sources: vec![a.join("grande.bin")], dest_dir: b.clone(), conflict: Conflict::Skip }, options);
        let part = b.join(".grande.bin.duxpart");
        fs::rename(&part, &victim).unwrap();
        symlink(&victim, &part).unwrap();
        let before = fs::read(&victim).unwrap();

        let end = resume(&cut.journal.unwrap(), Options::default(), &Control::default(), &mut |_| {}).unwrap();

        assert!(end.progress.errors.is_empty(), "{:?}", end.progress.errors);
        assert_eq!(end.reused_bytes, 0);
        assert!(fs::read(&victim).unwrap() == before, "lo que hay tras el enlace no se toca");
        assert!(fs::read(b.join("grande.bin")).unwrap() == data);
        assert!(fs::symlink_metadata(b.join("grande.bin")).unwrap().is_file());
        assert!(temp_files(&b).is_empty());
    }
}
