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

#[test]
fn los_volumenes_de_7z_se_leen_en_el_proceso_encerrado() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    fs::create_dir(&src).unwrap();
    fs::write(src.join("grande.bin"), (0..40_000u32).flat_map(|n| n.wrapping_mul(2_654_435_761).to_le_bytes()).collect::<Vec<u8>>()).unwrap();
    let dest = tmp.path().join("a.7z");
    let options = CreateOptions { volume_size: Some(50_000), ..CreateOptions::new(CreateFormat::SevenZ) };
    dux_archive::create(&[src], &dest, &options, &idle(), &mut |_| {}).unwrap();
    let first = tmp.path().join("a.7z.001");
    let Reply::Index(listing) = run(&Request::Index { path: first.clone(), password: None }).unwrap() else { panic!() };
    assert!(listing.parts >= 3);
    let one = tmp.path().join("grande.bin");
    assert_eq!(run(&Request::ExtractOne { path: first, password: None, inner: "src/grande.bin".into(), out: one.clone() }).unwrap(), Reply::Bytes(160_000));
}

#[test]
fn una_extraccion_fallida_no_deja_el_fichero_de_salida() {
    let tmp = tempfile::tempdir().unwrap();
    let zip = sample_zip(tmp.path());
    let out = tmp.path().join("nada.txt");
    assert_eq!(run(&Request::ExtractOne { path: zip, password: None, inner: "no/existe".into(), out: out.clone() }), Err(dux_archive::ArchiveError::NotInArchive));
    assert!(!out.exists());
}

fn sample_png(path: &Path, width: u32, height: u32) {
    let img = image::RgbImage::from_fn(width, height, |x, y| image::Rgb([(x % 256) as u8, (y % 256) as u8, 90]));
    img.save(path).unwrap();
}

#[test]
fn las_imagenes_se_reducen_en_el_proceso_auxiliar() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("foto.png");
    sample_png(&src, 800, 400);
    let out = tmp.path().join("copia.png");
    let request = Request::Image { path: src.clone(), max_px: 200, purpose: dux_sandbox::ImagePurpose::View, out: out.clone() };
    let Reply::Image(reply) = run(&request).unwrap() else { panic!() };
    assert_eq!((reply.width, reply.height, reply.shown_width, reply.shown_height, reply.mime.as_str()), (800, 400, 200, 100, "image/png"));
    let copy = image::open(&out).unwrap();
    assert_eq!((copy.width(), copy.height()), (200, 100));

    let thumb = tmp.path().join("mini.png");
    let request = Request::Image { path: src, max_px: 64, purpose: dux_sandbox::ImagePurpose::Thumbnail, out: thumb.clone() };
    assert!(matches!(run(&request).unwrap(), Reply::Image(_)));
    assert_eq!(image::open(&thumb).unwrap().width(), 64);
}

#[test]
fn una_imagen_danada_devuelve_su_codigo_y_no_deja_salida() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("rota.png");
    let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
    bytes.extend_from_slice(&[0, 0, 0, 13, b'I', b'H', b'D', b'R', 0, 0, 1, 0, 0, 0, 1, 0, 8, 2, 0, 0, 0, 1, 2, 3, 4, 9, 9, 9]);
    fs::write(&src, bytes).unwrap();
    let out = tmp.path().join("copia.png");
    let request = Request::Image { path: src, max_px: 100, purpose: dux_sandbox::ImagePurpose::View, out: out.clone() };
    let code = dux_sandbox::call_code_with(Some(&program()), &request, &idle(), &mut |_| {}).unwrap_err();
    assert!(code == "invalid_image" || code == "unsupported_image", "{code}");
    assert!(!out.exists());
}

#[test]
fn el_markdown_se_convierte_en_el_proceso_auxiliar() {
    let Reply::Html(html) = run(&Request::Markdown { text: "# Hola\n\n<script>x</script>".into() }).unwrap() else { panic!() };
    assert!(html.contains("<h1>Hola</h1>"), "{html}");
    assert!(!html.contains("<script>"), "{html}");
}
