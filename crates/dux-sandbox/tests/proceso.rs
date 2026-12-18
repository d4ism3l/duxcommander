use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use dux_archive::{Change, Conflict, CreateFormat, CreateOptions, ExtractOptions};
use dux_sandbox::{Reply, Request, call_with};

fn program() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_dux-sandbox"))
}

fn idle() -> AtomicBool {
    AtomicBool::new(false)
}

fn sample_zip(root: &Path) -> PathBuf {
    let src = root.join("src");
    fs::create_dir_all(src.join("docs")).unwrap();
    fs::write(src.join("docs/leeme.txt"), "hola").unwrap();
    fs::write(src.join("grande.bin"), vec![7u8; 300_000]).unwrap();
    let zip = root.join("a.zip");
    dux_archive::create(&[src], &zip, &CreateOptions::new(CreateFormat::Zip), &idle(), &mut |_| {}).unwrap();
    zip
}

fn run(request: &Request) -> Result<Reply, dux_archive::ArchiveError> {
    call_with(Some(&program()), request, &idle(), &mut |_| {})
}

#[test]
fn el_proceso_auxiliar_lista_extrae_comprueba_y_edita() {
    let tmp = tempfile::tempdir().unwrap();
    let zip = sample_zip(tmp.path());
    let Reply::Index(listing) = run(&Request::Index { path: zip.clone(), password: None }).unwrap() else { panic!() };
    assert!(listing.writable && !listing.encrypted && listing.parts == 1);
    assert!(listing.entries.iter().any(|e| e.path == "src/docs/leeme.txt"));

    let dest = tmp.path().join("out");
    let mut seen = 0;
    let request = Request::Extract { path: zip.clone(), password: None, selection: vec!["src/docs".into()], dest: dest.clone(), options: ExtractOptions::default() };
    let Reply::Outcome(outcome) = call_with(Some(&program()), &request, &idle(), &mut |_| seen += 1).unwrap() else { panic!() };
    assert_eq!(outcome.files, 1);
    assert!(seen > 0, "llega progreso");
    assert_eq!(fs::read_to_string(dest.join("docs/leeme.txt")).unwrap(), "hola");

    let one = tmp.path().join("uno.txt");
    assert_eq!(run(&Request::ExtractOne { path: zip.clone(), password: None, inner: "src/docs/leeme.txt".into(), out: one.clone() }).unwrap(), Reply::Bytes(4));
    assert_eq!(fs::read_to_string(&one).unwrap(), "hola");

    let Reply::Test(report) = run(&Request::Test { path: zip.clone(), password: None }).unwrap() else { panic!() };
    assert_eq!(report.files, 2);

    let extra = tmp.path().join("extra.txt");
    fs::write(&extra, "extra").unwrap();
    run(&Request::Edit { path: zip.clone(), password: None, change: Change::Add { sources: vec![extra], dir: "src".into(), conflict: Conflict::Skip } }).unwrap();
    let Reply::Index(after) = run(&Request::Index { path: zip, password: None }).unwrap() else { panic!() };
    assert!(after.entries.iter().any(|e| e.path == "src/extra.txt"));
}

#[test]
fn los_errores_llegan_con_su_codigo() {
    let tmp = tempfile::tempdir().unwrap();
    let text = tmp.path().join("nota.txt");
    fs::write(&text, "no soy un comprimido").unwrap();
    assert_eq!(run(&Request::Index { path: text, password: None }), Err(dux_archive::ArchiveError::UnsupportedFormat));
    assert_eq!(run(&Request::Index { path: tmp.path().join("no-existe.zip"), password: None }), Err(dux_archive::ArchiveError::NotFound));
}

#[test]
fn si_el_proceso_muere_sin_responder_se_informa() {
    let tmp = tempfile::tempdir().unwrap();
    let zip = sample_zip(tmp.path());
    let fake = if cfg!(windows) { PathBuf::from("cmd") } else { PathBuf::from("/bin/true") };
    let result = call_with(Some(&fake), &Request::Index { path: zip, password: None }, &idle(), &mut |_| {});
    assert_eq!(result, Err(dux_archive::ArchiveError::Crashed));
}

#[test]
fn cancelar_detiene_el_proceso_y_no_deja_temporales() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    fs::create_dir(&src).unwrap();
    for n in 0..30 {
        fs::write(src.join(format!("f{n}.bin")), (0..1_000_000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8).collect::<Vec<u8>>()).unwrap();
    }
    let tar = tmp.path().join("a.tar.gz");
    dux_archive::create(&[src], &tar, &CreateOptions { level: Some(1), ..CreateOptions::new(CreateFormat::TarGz) }, &idle(), &mut |_| {}).unwrap();
    let dest = tmp.path().join("out");
    let cancel = AtomicBool::new(false);
    let request = Request::Extract { path: tar, password: None, selection: vec![String::new()], dest: dest.clone(), options: ExtractOptions::default() };
    let result = call_with(Some(&program()), &request, &cancel, &mut |p| {
        if p.bytes_done > 0 {
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    });
    assert_eq!(result, Err(dux_archive::ArchiveError::Cancelled));
    let leftovers: Vec<_> = walk(&dest).into_iter().filter(|p| p.to_string_lossy().ends_with(".duxpart")).collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

fn walk(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(list) = fs::read_dir(&dir) else { continue };
        for entry in list.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path.clone());
            }
            out.push(path);
        }
    }
    out
}
