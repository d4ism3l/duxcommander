use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use tempfile::TempDir;

use crate::extract::Guard;
use crate::sanitize::{link_target_is_safe, split_path};
use crate::*;

const RAR5: &[u8] = include_bytes!("../tests/data/v5.rar");
const RAR5_SOLID: &[u8] = include_bytes!("../tests/data/v5-solido.rar");
/// Los mismos ficheros empaquetados con 7-Zip (bloque sólido) y con Info-ZIP.
const SEVENZ_SOLID: &[u8] = include_bytes!("../tests/data/ext-solido.7z");
const INFOZIP: &[u8] = include_bytes!("../tests/data/ext.zip");
const RAR5_ENCRYPTED: &[u8] = include_bytes!("../tests/data/v5-cifrado.rar");
const RAR5_ENCRYPTED_HEADERS: &[u8] = include_bytes!("../tests/data/v5-cabeceras.rar");
/// 2024-03-05 10:20:30 UTC, la fecha de los ficheros de los RAR de prueba.
const RAR_MTIME_MS: i64 = 1_709_634_030_000;

fn repeated() -> Vec<u8> {
    "linea repetida de prueba para comprimir\n".repeat(400).into_bytes()
}

fn idle() -> AtomicBool {
    AtomicBool::new(false)
}

fn put(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, bytes).unwrap();
    path
}

fn open(path: &Path) -> Archive {
    Archive::open(path, &OpenOptions::default(), &idle()).unwrap()
}

fn open_with(path: &Path, limits: Limits) -> Result<Archive, ArchiveError> {
    Archive::open(path, &OpenOptions { password: None, limits }, &idle())
}

fn extract_all(archive: &Archive, dest: &Path, options: &ExtractOptions) -> Result<Outcome, ArchiveError> {
    archive.extract(&[""], dest, options, &idle(), &mut |_| {})
}

/// Todo lo que hay bajo `root`, sin seguir enlaces; las carpetas acaban en `/` y los enlaces en `@`.
fn tree(root: &Path) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for child in fs::read_dir(&dir).unwrap() {
            let path = child.unwrap().path();
            let meta = fs::symlink_metadata(&path).unwrap();
            let rel = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
            if meta.file_type().is_symlink() {
                out.insert(format!("{rel}@"));
            } else if meta.is_dir() {
                out.insert(format!("{rel}/"));
                stack.push(path);
            } else {
                out.insert(rel);
            }
        }
    }
    out
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

fn codes(outcome: &Outcome) -> Vec<&str> {
    outcome.errors.iter().map(|e| e.code.as_str()).collect()
}

fn rejected_codes(archive: &Archive) -> Vec<&str> {
    archive.rejected().0.iter().map(|r| r.code.as_str()).collect()
}

/// ZIP sin comprimir escrito byte a byte, para poder meter nombres que ninguna crate dejaría.
fn raw_zip(entries: &[(&[u8], &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in entries {
        let offset = out.len() as u32;
        let crc = crc32fast::hash(data);
        let mut common = Vec::new();
        common.extend_from_slice(&20u16.to_le_bytes());
        common.extend_from_slice(&0u16.to_le_bytes());
        common.extend_from_slice(&0u16.to_le_bytes());
        common.extend_from_slice(&0u16.to_le_bytes());
        common.extend_from_slice(&0x5865u16.to_le_bytes());
        common.extend_from_slice(&crc.to_le_bytes());
        common.extend_from_slice(&(data.len() as u32).to_le_bytes());
        common.extend_from_slice(&(data.len() as u32).to_le_bytes());
        common.extend_from_slice(&(name.len() as u16).to_le_bytes());
        common.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(b"PK\x03\x04");
        out.extend_from_slice(&common);
        out.extend_from_slice(name);
        out.extend_from_slice(data);
        central.extend_from_slice(b"PK\x01\x02");
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&common);
        central.extend_from_slice(&[0u8; 2 + 2 + 2 + 4]);
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name);
    }
    let start = out.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(b"PK\x05\x06");
    out.extend_from_slice(&[0u8; 4]);
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(central.len() as u32).to_le_bytes());
    out.extend_from_slice(&start.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

/// Entrada TAR con el nombre puesto a mano: `tar::Builder` se niega a escribir `..` o rutas absolutas.
fn tar_entry(builder: &mut tar::Builder<Vec<u8>>, name: &[u8], kind: tar::EntryType, data: &[u8], link: &[u8]) {
    let mut header = tar::Header::new_gnu();
    {
        let old = header.as_old_mut();
        old.name[..name.len()].copy_from_slice(name);
        old.linkname[..link.len()].copy_from_slice(link);
    }
    header.set_size(data.len() as u64);
    header.set_mode(0o644);
    header.set_mtime(1_700_000_000);
    header.set_entry_type(kind);
    header.set_cksum();
    builder.append(&header, data).unwrap();
}

type TarItem<'a> = (&'a [u8], tar::EntryType, &'a [u8], &'a [u8]);

fn raw_tar(entries: &[TarItem<'_>]) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    for (name, kind, data, link) in entries {
        tar_entry(&mut builder, name, *kind, data, link);
    }
    builder.into_inner().unwrap()
}

fn file_tar(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let items: Vec<_> = entries.iter().map(|(name, data)| (name.as_bytes(), tar::EntryType::Regular, *data, &b""[..])).collect();
    raw_tar(&items)
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

/// RAR 4 con un único fichero sin comprimir, escrito según la descripción pública del formato.
fn raw_rar4(name: &[u8], data: &[u8]) -> Vec<u8> {
    fn block(body: &[u8]) -> Vec<u8> {
        let mut out = ((crc32fast::hash(body) & 0xffff) as u16).to_le_bytes().to_vec();
        out.extend_from_slice(body);
        out
    }
    let mut out = b"Rar!\x1a\x07\x00".to_vec();
    out.extend_from_slice(&block(&[0x73, 0, 0, 13, 0, 0, 0, 0, 0, 0, 0]));
    let mut file = vec![0x74];
    file.extend_from_slice(&0x8000u16.to_le_bytes());
    file.extend_from_slice(&((32 + name.len()) as u16).to_le_bytes());
    file.extend_from_slice(&(data.len() as u32).to_le_bytes());
    file.extend_from_slice(&(data.len() as u32).to_le_bytes());
    file.push(3);
    file.extend_from_slice(&crc32fast::hash(data).to_le_bytes());
    let dos: u32 = (((44 << 9) | (3 << 5) | 5) << 16) | ((10 << 11) | (20 << 5) | 15);
    file.extend_from_slice(&dos.to_le_bytes());
    file.push(29);
    file.push(0x30);
    file.extend_from_slice(&(name.len() as u16).to_le_bytes());
    file.extend_from_slice(&0o100644u32.to_le_bytes());
    file.extend_from_slice(name);
    out.extend_from_slice(&block(&file));
    out.extend_from_slice(data);
    out.extend_from_slice(&block(&[0x7b, 0x00, 0x40, 7, 0]));
    out
}

/// Árbol de prueba: `src/hola.txt`, `src/docs/repetido.txt`, `src/docs/sub/año.txt` y `src/vacia/`.
fn sample(root: &Path) -> PathBuf {
    let src = root.join("src");
    fs::create_dir_all(src.join("docs/sub")).unwrap();
    fs::create_dir_all(src.join("vacia")).unwrap();
    fs::write(src.join("hola.txt"), "hola mundo\n").unwrap();
    fs::write(src.join("docs/repetido.txt"), repeated()).unwrap();
    fs::write(src.join("docs/sub/año.txt"), "ñandú\n").unwrap();
    let stamp = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    fs::File::options().write(true).open(src.join("hola.txt")).unwrap().set_modified(stamp).unwrap();
    src
}

fn pack(src: &Path, dest: &Path, options: &CreateOptions) -> Outcome {
    create(&[src.to_path_buf()], dest, options, &idle(), &mut |_| {}).unwrap()
}

const SAMPLE_TREE: [&str; 7] = ["src/", "src/docs/", "src/docs/repetido.txt", "src/docs/sub/", "src/docs/sub/año.txt", "src/hola.txt", "src/vacia/"];

fn zeros_zip(len: usize) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    writer.start_file("ceros.bin", zip::write::SimpleFileOptions::default()).unwrap();
    writer.write_all(&vec![0u8; len]).unwrap();
    writer.finish().unwrap().into_inner()
}

fn tight(max_ratio: u64) -> Limits {
    Limits { max_ratio, ratio_floor_bytes: 64 * 1024, ..Limits::default() }
}

// ---------------------------------------------------------------- rutas y nombres

#[test]
fn una_ruta_normal_se_divide_en_componentes() {
    assert_eq!(split_path("a/b/./c.txt", 64).unwrap(), ["a", "b", "c.txt"]);
    assert_eq!(split_path("./a//b/", 64).unwrap(), ["a", "b"]);
    assert_eq!(split_path("a\\b", 64).unwrap(), ["a", "b"]);
}

#[test]
fn una_ruta_con_punto_punto_se_rechaza() {
    assert_eq!(split_path("../../evil", 64), Err("parent_dir"));
    assert_eq!(split_path("a/../../evil", 64), Err("parent_dir"));
    assert_eq!(split_path("a/..", 64), Err("parent_dir"));
}

#[test]
fn una_barra_invertida_que_escapa_se_rechaza_tambien_en_linux() {
    assert_eq!(split_path("..\\..\\evil", 64), Err("parent_dir"));
    assert_eq!(split_path("a\\..\\..\\evil", 64), Err("parent_dir"));
    assert_eq!(split_path("\\\\servidor\\recurso\\x", 64), Err("absolute_path"));
}

#[test]
fn una_ruta_absoluta_o_con_unidad_se_rechaza() {
    assert_eq!(split_path("/etc/passwd", 64), Err("absolute_path"));
    assert_eq!(split_path("C:\\Windows\\x", 64), Err("drive_prefix"));
    assert_eq!(split_path("c:x", 64), Err("drive_prefix"));
}

#[test]
fn un_nombre_con_byte_nulo_se_rechaza() {
    assert_eq!(split_path("a\0b", 64), Err("nul_byte"));
}

#[test]
fn un_componente_de_solo_puntos_y_espacios_se_rechaza() {
    assert_eq!(split_path("a/.. /b", 64), Err("dot_name"));
    assert_eq!(split_path("a/.../b", 64), Err("dot_name"));
}

#[test]
fn una_ruta_mas_profunda_que_el_limite_se_rechaza() {
    assert_eq!(split_path("a/b/c", 2), Err("too_deep"));
    assert!(split_path("a/b", 2).is_ok());
}

#[test]
fn un_componente_demasiado_largo_se_rechaza() {
    assert_eq!(split_path(&"x".repeat(256), 64), Err("name_too_long"));
}

#[test]
fn los_nombres_reservados_de_windows_se_sanean_siempre_igual() {
    assert_eq!(sanitize_component("CON", true), "_CON");
    assert_eq!(sanitize_component("nul.txt", true), "_nul.txt");
    assert_eq!(sanitize_component("Com1.tar.gz", true), "_Com1.tar.gz");
    assert_eq!(sanitize_component("LPT9", true), "_LPT9");
    assert_eq!(sanitize_component("aux .c", true), "_aux .c");
    assert_eq!(sanitize_component("consola.txt", true), "consola.txt");
    assert_eq!(sanitize_component("COM10", true), "COM10");
}

#[test]
fn los_puntos_y_espacios_finales_y_los_caracteres_prohibidos_se_sanean() {
    assert_eq!(sanitize_component("informe. ", true), "informe");
    assert_eq!(sanitize_component("a:b?c*.txt", true), "a_b_c_.txt");
    assert_eq!(sanitize_component("tab\there", true), "tab_here");
    assert_eq!(sanitize_component("NUL.", true), "_NUL");
}

#[test]
fn sin_reglas_de_windows_el_nombre_no_se_toca() {
    assert_eq!(sanitize_component("aux.c", false), "aux.c");
    assert_eq!(sanitize_component("a:b", false), "a:b");
}

#[test]
fn el_destino_de_un_enlace_no_puede_salir_de_la_extraccion() {
    assert!(link_target_is_safe("hermano.txt", 0));
    assert!(link_target_is_safe("../otro/x", 1));
    assert!(!link_target_is_safe("../x", 0));
    assert!(!link_target_is_safe("a/../../x", 0));
    assert!(!link_target_is_safe("/etc/passwd", 3));
    assert!(!link_target_is_safe("C:\\x", 3));
    assert!(!link_target_is_safe("", 0));
}

// ---------------------------------------------------------------- detección

#[test]
fn el_formato_se_detecta_por_la_firma_aunque_la_extension_mienta() {
    let tmp = TempDir::new().unwrap();
    let src = sample(tmp.path());
    let cases = [
        (CreateFormat::Zip, Format::Zip),
        (CreateFormat::SevenZ, Format::SevenZ),
        (CreateFormat::Tar, Format::Tar),
        (CreateFormat::TarGz, Format::TarGz),
        (CreateFormat::TarBz2, Format::TarBz2),
        (CreateFormat::TarXz, Format::TarXz),
        (CreateFormat::TarZst, Format::TarZst),
    ];
    for (index, (made, expected)) in cases.into_iter().enumerate() {
        let path = tmp.path().join(format!("fichero{index}.jpg"));
        pack(&src, &path, &CreateOptions::new(made));
        assert_eq!(detect_format(&path).unwrap(), expected);
    }
    assert_eq!(detect_format(&put(tmp.path(), "a.txt", RAR5)).unwrap(), Format::Rar5);
    assert_eq!(detect_format(&put(tmp.path(), "b.txt", &raw_rar4(b"x.txt", b"hola"))).unwrap(), Format::Rar4);
}

#[test]
fn un_gzip_que_no_lleva_un_tar_no_es_un_comprimido() {
    let tmp = TempDir::new().unwrap();
    let path = put(tmp.path(), "suelto.tar.gz", &gzip(b"esto no es un tar, es texto comprimido sin mas"));
    assert_eq!(detect_format(&path), Err(ArchiveError::UnsupportedFormat));
    assert_eq!(open_with(&path, Limits::default()).unwrap_err().code(), "unsupported_format");
}

#[test]
fn un_fichero_cualquiera_no_es_un_comprimido() {
    let tmp = TempDir::new().unwrap();
    assert_eq!(detect_format(&put(tmp.path(), "foto.zip", b"no soy un zip")), Err(ArchiveError::UnsupportedFormat));
    assert_eq!(detect_format(&put(tmp.path(), "vacio.rar", b"")), Err(ArchiveError::UnsupportedFormat));
    assert_eq!(detect_format(&tmp.path().join("no-existe.zip")), Err(ArchiveError::NotFound));
}

#[test]
fn un_tar_vacio_se_reconoce_por_la_extension() {
    let tmp = TempDir::new().unwrap();
    assert_eq!(detect_format(&put(tmp.path(), "vacio.tar", &[0u8; 1024])).unwrap(), Format::Tar);
    assert_eq!(detect_format(&put(tmp.path(), "ceros.bin", &[0u8; 1024])), Err(ArchiveError::UnsupportedFormat));
    assert!(open(&tmp.path().join("vacio.tar")).is_empty());
}

// ---------------------------------------------------------------- listado

#[test]
fn las_carpetas_intermedias_sin_entrada_propia_se_sintetizan() {
    let tmp = TempDir::new().unwrap();
    let path = put(tmp.path(), "a.zip", &raw_zip(&[(b"a/b/c.txt", b"contenido"), (b"raiz.txt", b"x")]));
    let archive = open(&path);
    let root: Vec<_> = archive.list("").unwrap().iter().map(|e| (e.name.clone(), e.is_dir, e.synthetic)).collect();
    assert_eq!(root, [("a".to_string(), true, true), ("raiz.txt".to_string(), false, false)]);
    let inner = archive.list("a/b").unwrap();
    assert_eq!(inner.len(), 1);
    assert_eq!((inner[0].path.as_str(), inner[0].size, inner[0].packed_size), ("a/b/c.txt", 9, Some(9)));
    assert_eq!(archive.len(), 4);
}

#[test]
fn listar_acepta_barras_de_mas_y_distingue_lo_que_no_existe() {
    let tmp = TempDir::new().unwrap();
    let archive = open(&put(tmp.path(), "a.zip", &raw_zip(&[(b"a/b/c.txt", b"contenido")])));
    assert_eq!(archive.list("/a/b/").unwrap().len(), 1);
    assert_eq!(archive.list("a/nada").unwrap_err(), ArchiveError::NotInArchive);
    assert_eq!(archive.list("a/b/c.txt").unwrap_err(), ArchiveError::NotADirectory);
    assert_eq!(archive.list("../a").unwrap_err(), ArchiveError::NotInArchive);
    assert!(archive.entry("a/b/c.txt").is_some());
    assert!(archive.entry("").is_none());
}

#[test]
fn una_entrada_repetida_o_que_cuelga_de_un_fichero_se_rechaza() {
    let tmp = TempDir::new().unwrap();
    let archive = open(&put(tmp.path(), "a.zip", &raw_zip(&[(b"x", b"uno"), (b"x", b"dos"), (b"x/dentro.txt", b"tres")])));
    assert_eq!(archive.len(), 1);
    assert_eq!(rejected_codes(&archive), ["duplicate", "conflicting_path"]);
}

#[test]
fn cada_formato_creado_se_lista_y_se_extrae_identico() {
    let tmp = TempDir::new().unwrap();
    let src = sample(tmp.path());
    let formats = [CreateFormat::Zip, CreateFormat::SevenZ, CreateFormat::Tar, CreateFormat::TarGz, CreateFormat::TarBz2, CreateFormat::TarXz, CreateFormat::TarZst];
    for (index, format) in formats.into_iter().enumerate() {
        let path = tmp.path().join(format!("copia{index}.bin"));
        let made = pack(&src, &path, &CreateOptions::new(format));
        assert_eq!((made.files, made.dirs, made.errors.len()), (3, 4, 0), "{format:?}");
        let archive = open(&path);
        let listed: BTreeSet<String> = archive.entries().map(|e| if e.is_dir { format!("{}/", e.path) } else { e.path.clone() }).collect();
        assert_eq!(listed, set(&SAMPLE_TREE), "{format:?}");
        assert!(archive.rejected().0.is_empty(), "{format:?}");
        let hola = archive.entry("src/hola.txt").unwrap();
        assert_eq!((hola.size, hola.mtime_ms, hola.encrypted), (11, Some(1_700_000_000_000), false), "{format:?}");
        let dest = tmp.path().join(format!("salida{index}"));
        let outcome = extract_all(&archive, &dest, &ExtractOptions::default()).unwrap();
        assert_eq!((outcome.files, outcome.dirs, outcome.errors.len(), outcome.bytes), (3, 4, 0, 16_019), "{format:?}");
        assert_eq!(tree(&dest), set(&SAMPLE_TREE), "{format:?}");
        assert_eq!(fs::read(dest.join("src/docs/repetido.txt")).unwrap(), repeated(), "{format:?}");
        assert_eq!(fs::read_to_string(dest.join("src/docs/sub/año.txt")).unwrap(), "ñandú\n", "{format:?}");
        let stamp = fs::metadata(dest.join("src/hola.txt")).unwrap().modified().unwrap();
        assert_eq!(crate::time::system_to_ms(stamp), 1_700_000_000_000, "{format:?}");
        let tested = archive.test(None, &idle(), &mut |_| {}).unwrap();
        assert_eq!((tested.files, tested.bytes), (3, 16_019), "{format:?}");
    }
}

#[test]
fn los_comprimidos_hechos_por_rar_7zip_e_infozip_se_listan_y_se_extraen() {
    let tmp = TempDir::new().unwrap();
    let cases = [
        ("normal.rar", RAR5, Format::Rar5),
        ("solido.rar", RAR5_SOLID, Format::Rar5),
        ("solido.7z", SEVENZ_SOLID, Format::SevenZ),
        ("infozip.zip", INFOZIP, Format::Zip),
    ];
    for (name, bytes, format) in cases {
        let archive = open(&put(tmp.path(), name, bytes));
        assert_eq!(archive.format(), format);
        let listed: BTreeSet<String> = archive.entries().map(|e| if e.is_dir { format!("{}/", e.path) } else { e.path.clone() }).collect();
        let expected = ["docs/", "docs/repetido.txt", "docs/sub/", "docs/sub/año.txt", "hola.txt"];
        assert_eq!(listed, set(&expected), "{name}");
        let big = archive.entry("docs/repetido.txt").unwrap();
        assert_eq!((big.size, big.mtime_ms, big.encrypted), (16_000, Some(RAR_MTIME_MS), false), "{name}");
        let dest = tmp.path().join(format!("salida-{name}"));
        let outcome = extract_all(&archive, &dest, &ExtractOptions::default()).unwrap();
        assert_eq!((outcome.files, outcome.errors.len()), (3, 0), "{name}");
        assert_eq!(tree(&dest), set(&expected), "{name}");
        assert_eq!(fs::read(dest.join("docs/repetido.txt")).unwrap(), repeated(), "{name}");
        assert_eq!(fs::read_to_string(dest.join("docs/sub/año.txt")).unwrap(), "ñandú\n", "{name}");
        assert_eq!(archive.test(None, &idle(), &mut |_| {}).unwrap().files, 3, "{name}");
    }
}

#[test]
fn un_rar5_cifrado_pide_la_contrasena_y_rechaza_la_mala() {
    let tmp = TempDir::new().unwrap();
    let archive = open(&put(tmp.path(), "cifrado.rar", RAR5_ENCRYPTED));
    assert!(archive.is_encrypted());
    assert!(archive.entry("hola.txt").unwrap().encrypted);
    let mut out = Vec::new();
    assert_eq!(archive.extract_to_writer("hola.txt", &mut out, None, &idle()), Err(ArchiveError::NeedPassword));
    assert_eq!(archive.extract_to_writer("hola.txt", &mut out, Some("otra"), &idle()), Err(ArchiveError::BadPassword));
    assert!(out.is_empty());
    assert_eq!(archive.extract_to_writer("hola.txt", &mut out, Some("clave"), &idle()), Ok(11));
    assert_eq!(out, b"hola mundo\n");
    let options = ExtractOptions { password: Some("clave".into()), ..ExtractOptions::default() };
    let dest = tmp.path().join("salida");
    assert_eq!(extract_all(&archive, &dest, &options).unwrap().files, 3);
    assert_eq!(fs::read(dest.join("docs/repetido.txt")).unwrap(), repeated());
}

#[test]
fn un_rar5_con_los_nombres_cifrados_no_se_abre_sin_contrasena() {
    let tmp = TempDir::new().unwrap();
    let path = put(tmp.path(), "cabeceras.rar", RAR5_ENCRYPTED_HEADERS);
    assert_eq!(open_with(&path, Limits::default()).unwrap_err(), ArchiveError::NeedPassword);
    let wrong = OpenOptions { password: Some("otra".into()), limits: Limits::default() };
    assert_eq!(Archive::open(&path, &wrong, &idle()).unwrap_err(), ArchiveError::BadPassword);
    let right = OpenOptions { password: Some("clave".into()), limits: Limits::default() };
    let archive = Archive::open(&path, &right, &idle()).unwrap();
    let mut out = Vec::new();
    archive.extract_to_writer("hola.txt", &mut out, None, &idle()).unwrap();
    assert_eq!(out, b"hola mundo\n");
}

#[test]
fn un_rar4_sin_comprimir_se_lista_y_se_extrae() {
    let tmp = TempDir::new().unwrap();
    let archive = open(&put(tmp.path(), "viejo.rar", &raw_rar4(b"carpeta/nota.txt", b"contenido del rar 4\n")));
    assert_eq!(archive.format(), Format::Rar4);
    let nota = archive.entry("carpeta/nota.txt").unwrap();
    assert_eq!((nota.size, nota.mtime_ms), (20, Some(RAR_MTIME_MS)));
    assert!(archive.entry("carpeta").unwrap().synthetic);
    let dest = tmp.path().join("salida");
    assert_eq!(extract_all(&archive, &dest, &ExtractOptions::default()).unwrap().files, 1);
    assert_eq!(fs::read(dest.join("carpeta/nota.txt")).unwrap(), b"contenido del rar 4\n");
    assert_eq!(archive.test(None, &idle(), &mut |_| {}).unwrap().files, 1);
}

#[test]
fn un_zip_y_un_7z_con_contrasena_solo_se_extraen_con_ella() {
    let tmp = TempDir::new().unwrap();
    let src = sample(tmp.path());
    let options = CreateOptions { password: Some("secreto".into()), ..CreateOptions::new(CreateFormat::Zip) };
    let path = tmp.path().join("cifrado.zip");
    pack(&src, &path, &options);
    let archive = open(&path);
    assert!(archive.entry("src/hola.txt").unwrap().encrypted);
    let mut out = Vec::new();
    assert_eq!(archive.extract_to_writer("src/hola.txt", &mut out, None, &idle()), Err(ArchiveError::NeedPassword));
    assert_eq!(archive.extract_to_writer("src/hola.txt", &mut out, Some("otra"), &idle()), Err(ArchiveError::BadPassword));
    assert_eq!(archive.extract_to_writer("src/hola.txt", &mut out, Some("secreto"), &idle()), Ok(11));
    assert_eq!(out, b"hola mundo\n");
    assert_eq!(archive.test(Some("secreto"), &idle(), &mut |_| {}).unwrap().files, 3);
    assert!(!fs::read(&path).unwrap().windows(10).any(|w| w == b"hola mundo"));

    let options = CreateOptions { password: Some("secreto".into()), ..CreateOptions::new(CreateFormat::SevenZ) };
    let path = tmp.path().join("cifrado.7z");
    pack(&src, &path, &options);
    assert_eq!(open_with(&path, Limits::default()).unwrap_err(), ArchiveError::NeedPassword);
    let right = OpenOptions { password: Some("secreto".into()), limits: Limits::default() };
    let archive = Archive::open(&path, &right, &idle()).unwrap();
    let dest = tmp.path().join("salida");
    assert_eq!(extract_all(&archive, &dest, &ExtractOptions::default()).unwrap().files, 3);
    assert_eq!(fs::read(dest.join("src/docs/repetido.txt")).unwrap(), repeated());
}

#[test]
fn un_tar_no_admite_contrasena_al_crearlo() {
    let tmp = TempDir::new().unwrap();
    let src = sample(tmp.path());
    let options = CreateOptions { password: Some("x".into()), ..CreateOptions::new(CreateFormat::TarGz) };
    let dest = tmp.path().join("a.tar.gz");
    assert_eq!(create(&[src], &dest, &options, &idle(), &mut |_| {}), Err(ArchiveError::UnsupportedFeature));
    assert!(!dest.exists());
}

// ---------------------------------------------------------------- extracción

#[test]
fn extraer_una_subcarpeta_la_cuelga_del_destino_con_su_nombre() {
    let tmp = TempDir::new().unwrap();
    let src = sample(tmp.path());
    let path = tmp.path().join("a.zip");
    pack(&src, &path, &CreateOptions::new(CreateFormat::Zip));
    let archive = open(&path);
    let dest = tmp.path().join("salida");
    let outcome = archive.extract(&["src/docs/sub", "src/hola.txt", "no/existe"], &dest, &ExtractOptions::default(), &idle(), &mut |_| {}).unwrap();
    assert_eq!(tree(&dest), set(&["hola.txt", "sub/", "sub/año.txt"]));
    assert_eq!(outcome.errors, [ItemError { path: "no/existe".into(), code: "not_in_archive".into() }]);
}

#[test]
fn extraer_una_sola_entrada_a_un_escritor_da_su_contenido() {
    let tmp = TempDir::new().unwrap();
    let src = sample(tmp.path());
    for format in [CreateFormat::Zip, CreateFormat::SevenZ, CreateFormat::TarXz] {
        let path = tmp.path().join(format!("{format:?}.bin"));
        pack(&src, &path, &CreateOptions::new(format));
        let archive = open(&path);
        let mut out = Vec::new();
        assert_eq!(archive.extract_to_writer("src/docs/repetido.txt", &mut out, None, &idle()), Ok(16_000), "{format:?}");
        assert_eq!(out, repeated(), "{format:?}");
        assert_eq!(archive.extract_to_writer("src/docs", &mut out, None, &idle()), Err(ArchiveError::IsADirectory));
        assert_eq!(archive.extract_to_writer("src/nada", &mut out, None, &idle()), Err(ArchiveError::NotInArchive));
    }
}

#[test]
fn la_politica_de_conflicto_omite_sobrescribe_o_conserva_ambos() {
    let tmp = TempDir::new().unwrap();
    let archive = open(&put(tmp.path(), "a.zip", &raw_zip(&[(b"nota.txt", b"nuevo")])));
    let dest = tmp.path().join("salida");
    fs::create_dir(&dest).unwrap();
    fs::write(dest.join("nota.txt"), "viejo").unwrap();

    let skipped = extract_all(&archive, &dest, &ExtractOptions::default()).unwrap();
    assert_eq!((skipped.files, skipped.skipped), (0, 1));
    assert_eq!(fs::read_to_string(dest.join("nota.txt")).unwrap(), "viejo");

    let both = extract_all(&archive, &dest, &ExtractOptions { conflict: Conflict::KeepBoth, ..ExtractOptions::default() }).unwrap();
    assert_eq!(both.files, 1);
    assert_eq!(fs::read_to_string(dest.join("nota.txt")).unwrap(), "viejo");
    assert_eq!(fs::read_to_string(dest.join("nota (2).txt")).unwrap(), "nuevo");

    let over = extract_all(&archive, &dest, &ExtractOptions { conflict: Conflict::Overwrite, ..ExtractOptions::default() }).unwrap();
    assert_eq!(over.files, 1);
    assert_eq!(fs::read_to_string(dest.join("nota.txt")).unwrap(), "nuevo");
    assert_eq!(tree(&dest), set(&["nota (2).txt", "nota.txt"]));
}

#[test]
fn sobrescribir_no_sustituye_una_carpeta_por_un_fichero() {
    let tmp = TempDir::new().unwrap();
    let archive = open(&put(tmp.path(), "a.zip", &raw_zip(&[(b"nota.txt", b"nuevo")])));
    let dest = tmp.path().join("salida");
    fs::create_dir_all(dest.join("nota.txt")).unwrap();
    let outcome = extract_all(&archive, &dest, &ExtractOptions { conflict: Conflict::Overwrite, ..ExtractOptions::default() }).unwrap();
    assert_eq!(codes(&outcome), ["is_a_directory"]);
    assert_eq!(tree(&dest), set(&["nota.txt/"]));
}

#[test]
fn con_nombres_seguros_para_windows_se_extrae_con_el_nombre_saneado() {
    let tmp = TempDir::new().unwrap();
    let archive = open(&put(tmp.path(), "a.zip", &raw_zip(&[(b"CON.txt", b"1"), (b"dir./a?b.txt", b"2"), (b"aux", b"3")])));
    let dest = tmp.path().join("salida");
    let options = ExtractOptions { windows_safe_names: true, ..ExtractOptions::default() };
    assert_eq!(extract_all(&archive, &dest, &options).unwrap().files, 3);
    assert_eq!(tree(&dest), set(&["_CON.txt", "_aux", "dir/", "dir/a_b.txt"]));
}

// ---------------------------------------------------------------- comprimidos maliciosos

#[test]
fn un_zip_con_entradas_que_escapan_no_escribe_fuera_del_destino() {
    let tmp = TempDir::new().unwrap();
    let evil: [(&[u8], &[u8]); 8] = [
        (b"../../evil.txt", b"1"),
        (b"a/../../../evil.txt", b"2"),
        (b"/tmp/dux-evil-absoluta.txt", b"3"),
        (b"C:\\evil.txt", b"4"),
        (b"..\\..\\evil.txt", b"5"),
        (b"nulo\0.txt", b"6"),
        (b"\\\\servidor\\recurso\\evil.txt", b"7"),
        (b"bueno/ok.txt", b"8"),
    ];
    let path = put(tmp.path(), "malo.zip", &raw_zip(&evil));
    let archive = open(&path);
    assert_eq!(rejected_codes(&archive), ["parent_dir", "parent_dir", "absolute_path", "drive_prefix", "parent_dir", "nul_byte", "absolute_path"]);
    assert_eq!(archive.rejected().0[0].raw_name, "../../evil.txt");
    assert_eq!(archive.len(), 2);
    let dest = tmp.path().join("x/y/destino");
    let outcome = extract_all(&archive, &dest, &ExtractOptions { conflict: Conflict::Overwrite, ..ExtractOptions::default() }).unwrap();
    assert_eq!(outcome.files, 1);
    assert_eq!(tree(tmp.path()), set(&["malo.zip", "x/", "x/y/", "x/y/destino/", "x/y/destino/bueno/", "x/y/destino/bueno/ok.txt"]));
    assert!(!Path::new("/tmp/dux-evil-absoluta.txt").exists());
    let mut out = Vec::new();
    assert_eq!(archive.extract_to_writer("../../evil.txt", &mut out, None, &idle()), Err(ArchiveError::NotInArchive));
    assert_eq!(archive.extract(&["../../evil.txt"], &dest, &ExtractOptions::default(), &idle(), &mut |_| {}).unwrap().errors[0].code, "not_in_archive");
}

#[test]
fn un_tar_con_entradas_que_escapan_no_escribe_fuera_del_destino() {
    let tmp = TempDir::new().unwrap();
    let regular = tar::EntryType::Regular;
    let bytes = raw_tar(&[
        (b"../../evil.txt", regular, b"1", b""),
        (b"/tmp/dux-evil-tar.txt", regular, b"2", b""),
        (b"a/../../evil.txt", regular, b"3", b""),
        (b"bueno/ok.txt", regular, b"4", b""),
    ]);
    for (name, data) in [("malo.tar", bytes.clone()), ("malo.tar.gz", gzip(&bytes))] {
        let root = tmp.path().join(name.replace('.', "_"));
        fs::create_dir(&root).unwrap();
        let archive = open(&put(&root, name, &data));
        assert_eq!(rejected_codes(&archive), ["parent_dir", "absolute_path", "parent_dir"], "{name}");
        let dest = root.join("x/y/destino");
        assert_eq!(extract_all(&archive, &dest, &ExtractOptions::default()).unwrap().files, 1, "{name}");
        assert_eq!(tree(&root), set(&[name, "x/", "x/y/", "x/y/destino/", "x/y/destino/bueno/", "x/y/destino/bueno/ok.txt"]), "{name}");
        assert!(!Path::new("/tmp/dux-evil-tar.txt").exists());
    }
}

#[cfg(unix)]
#[test]
fn un_enlace_del_comprimido_no_se_crea_si_no_se_pide() {
    let tmp = TempDir::new().unwrap();
    let bytes = raw_tar(&[(b"enlace", tar::EntryType::Symlink, b"", b"destino.txt"), (b"destino.txt", tar::EntryType::Regular, b"x", b"")]);
    let archive = open(&put(tmp.path(), "a.tar", &bytes));
    let link = archive.entry("enlace").unwrap();
    assert!(link.is_symlink);
    assert_eq!(link.link_target.as_deref(), Some("destino.txt"));
    let dest = tmp.path().join("salida");
    let outcome = extract_all(&archive, &dest, &ExtractOptions::default()).unwrap();
    assert_eq!(codes(&outcome), ["symlink_skipped"]);
    assert_eq!(tree(&dest), set(&["destino.txt"]));

    let allowed = extract_all(&archive, &dest, &ExtractOptions { allow_symlinks: true, conflict: Conflict::Overwrite, ..ExtractOptions::default() }).unwrap();
    assert_eq!((allowed.links, allowed.errors.len()), (1, 0));
    assert_eq!(tree(&dest), set(&["destino.txt", "enlace@"]));
    assert_eq!(fs::read_link(dest.join("enlace")).unwrap(), Path::new("destino.txt"));
}

#[cfg(unix)]
#[test]
fn un_enlace_que_apunta_fuera_no_se_crea_ni_pidiendolo() {
    let tmp = TempDir::new().unwrap();
    let link = tar::EntryType::Symlink;
    let bytes = raw_tar(&[(b"abs", link, b"", b"/etc/passwd"), (b"sube", link, b"", b"../../fuera"), (b"dir/ok", link, b"", b"../hermano")]);
    let archive = open(&put(tmp.path(), "a.tar", &bytes));
    let dest = tmp.path().join("salida");
    let outcome = extract_all(&archive, &dest, &ExtractOptions { allow_symlinks: true, ..ExtractOptions::default() }).unwrap();
    assert_eq!(codes(&outcome), ["unsafe_link_target", "unsafe_link_target"]);
    assert_eq!(tree(&dest), set(&["dir/", "dir/ok@"]));
}

#[cfg(unix)]
#[test]
fn un_enlace_seguido_de_un_fichero_que_pasa_por_el_no_escribe_fuera() {
    let tmp = TempDir::new().unwrap();
    let outside = tmp.path().join("fuera");
    fs::create_dir(&outside).unwrap();
    let target = outside.to_string_lossy().into_owned();
    let bytes = raw_tar(&[(b"puerta", tar::EntryType::Symlink, b"", target.as_bytes()), (b"puerta/evil.txt", tar::EntryType::Regular, b"malo", b"")]);
    let archive = open(&put(tmp.path(), "a.tar", &bytes));
    assert_eq!(rejected_codes(&archive), ["conflicting_path"]);
    let dest = tmp.path().join("salida");
    let outcome = extract_all(&archive, &dest, &ExtractOptions { allow_symlinks: true, ..ExtractOptions::default() }).unwrap();
    assert_eq!(codes(&outcome), ["unsafe_link_target"]);
    assert!(tree(&outside).is_empty());
    assert!(tree(&dest).is_empty());
}

#[cfg(unix)]
#[test]
fn un_enlace_dentro_de_un_zip_tampoco_se_crea_por_defecto() {
    let tmp = TempDir::new().unwrap();
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    writer.add_symlink("enlace", "../../fuera", zip::write::SimpleFileOptions::default()).unwrap();
    writer.add_symlink("dir/bueno", "../vecino", zip::write::SimpleFileOptions::default()).unwrap();
    let archive = open(&put(tmp.path(), "a.zip", &writer.finish().unwrap().into_inner()));
    assert!(archive.entry("enlace").unwrap().is_symlink);
    let dest = tmp.path().join("salida");
    let outcome = extract_all(&archive, &dest, &ExtractOptions::default()).unwrap();
    assert_eq!(codes(&outcome), ["symlink_skipped", "symlink_skipped"]);
    assert_eq!(tree(&dest), set(&["dir/"]));
    let allowed = extract_all(&archive, &dest, &ExtractOptions { allow_symlinks: true, ..ExtractOptions::default() }).unwrap();
    assert_eq!(codes(&allowed), ["unsafe_link_target"]);
    assert_eq!(tree(&dest), set(&["dir/", "dir/bueno@"]));
    assert_eq!(fs::read_link(dest.join("dir/bueno")).unwrap(), Path::new("../vecino"));
}

#[cfg(unix)]
#[test]
fn no_se_escribe_a_traves_de_un_enlace_que_ya_existe_en_el_destino() {
    let tmp = TempDir::new().unwrap();
    let outside = tmp.path().join("fuera");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("secreto.txt"), "intacto").unwrap();
    let dest = tmp.path().join("salida");
    fs::create_dir(&dest).unwrap();
    std::os::unix::fs::symlink(&outside, dest.join("sub")).unwrap();
    std::os::unix::fs::symlink(outside.join("secreto.txt"), dest.join("nota.txt")).unwrap();
    let archive = open(&put(tmp.path(), "a.zip", &raw_zip(&[(b"sub/evil.txt", b"malo"), (b"sub/mas/evil.txt", b"malo"), (b"nota.txt", b"nuevo")])));

    let outcome = extract_all(&archive, &dest, &ExtractOptions { conflict: Conflict::Overwrite, ..ExtractOptions::default() }).unwrap();
    assert_eq!(codes(&outcome), ["symlink_in_path", "symlink_in_path", "symlink_in_path", "symlink_in_path"]);
    assert_eq!(tree(&outside), set(&["secreto.txt"]));
    assert_eq!(fs::read_to_string(outside.join("secreto.txt")).unwrap(), "intacto");
    assert_eq!(tree(&dest), set(&["nota.txt", "sub@"]));
    assert_eq!(fs::read_to_string(dest.join("nota.txt")).unwrap(), "nuevo");
}

#[test]
fn una_bomba_zip_se_corta_por_proporcion_mientras_se_escribe() {
    let tmp = TempDir::new().unwrap();
    let bytes = zeros_zip(8 * 1024 * 1024);
    assert!(bytes.len() < 64 * 1024);
    let archive = open_with(&put(tmp.path(), "bomba.zip", &bytes), tight(100)).unwrap();
    let dest = tmp.path().join("salida");
    assert_eq!(extract_all(&archive, &dest, &ExtractOptions::default()), Err(ArchiveError::LimitExceeded("ratio")));
    assert!(tree(&dest).is_empty());
    let mut out = Vec::new();
    assert_eq!(archive.extract_to_writer("ceros.bin", &mut out, None, &idle()), Err(ArchiveError::LimitExceeded("ratio")));
    assert!(out.len() < 8 * 1024 * 1024);

    let relaxed = open_with(&tmp.path().join("bomba.zip"), tight(100_000)).unwrap();
    assert_eq!(extract_all(&relaxed, &dest, &ExtractOptions::default()).unwrap().bytes, 8 * 1024 * 1024);
}

#[test]
fn una_bomba_tar_gz_se_corta_por_proporcion_del_total() {
    let tmp = TempDir::new().unwrap();
    let zeros = vec![0u8; 8 * 1024 * 1024];
    let bytes = gzip(&file_tar(&[("ceros.bin", &zeros)]));
    let archive = open_with(&put(tmp.path(), "bomba.tar.gz", &bytes), tight(100)).unwrap();
    let dest = tmp.path().join("salida");
    assert_eq!(extract_all(&archive, &dest, &ExtractOptions::default()), Err(ArchiveError::LimitExceeded("ratio")));
    assert!(tree(&dest).is_empty());
}

#[test]
fn el_tamano_declarado_no_engana_al_limite_por_entrada() {
    let tmp = TempDir::new().unwrap();
    let mut bytes = zeros_zip(1024 * 1024);
    let local = bytes.windows(4).position(|w| w == b"PK\x03\x04").unwrap();
    let central = bytes.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
    bytes[local + 22..local + 26].copy_from_slice(&10u32.to_le_bytes());
    bytes[central + 24..central + 28].copy_from_slice(&10u32.to_le_bytes());
    let limits = Limits { max_entry_bytes: 1000, ..Limits::default() };
    let archive = open_with(&put(tmp.path(), "mentira.zip", &bytes), limits).unwrap();
    assert_eq!(archive.entry("ceros.bin").unwrap().size, 10);
    let dest = tmp.path().join("salida");
    let failed = extract_all(&archive, &dest, &ExtractOptions::default());
    assert!(failed.is_err(), "{failed:?}");
    assert!(tree(&dest).is_empty());
    let mut out = Vec::new();
    assert!(archive.extract_to_writer("ceros.bin", &mut out, None, &idle()).is_err());
    assert!(out.len() <= 1000, "{}", out.len());
}

#[test]
fn el_contador_corta_al_pasar_cada_limite() {
    let limits = Limits { max_total_bytes: 250, max_entry_bytes: 100, max_ratio: 10, ratio_floor_bytes: 0, ..Limits::default() };
    let mut guard = Guard::new(&limits, 1_000_000);
    assert_eq!(guard.start(101, None), Err(ArchiveError::LimitExceeded("entry_size")));
    guard.start(5, None).unwrap();
    assert_eq!(guard.add(100), Ok(()));
    assert_eq!(guard.add(1), Err(ArchiveError::LimitExceeded("entry_size")));
    let mut guard = Guard::new(&limits, 1_000_000);
    for _ in 0..2 {
        guard.start(0, None).unwrap();
        guard.add(100).unwrap();
    }
    guard.start(0, None).unwrap();
    assert_eq!(guard.add(51), Err(ArchiveError::LimitExceeded("total_size")));
    let mut guard = Guard::new(&limits, 1_000_000);
    guard.start(0, Some(5)).unwrap();
    assert_eq!(guard.add(50), Ok(()));
    assert_eq!(guard.add(1), Err(ArchiveError::LimitExceeded("ratio")));
    let mut guard = Guard::new(&limits, 4);
    guard.start(0, None).unwrap();
    assert_eq!(guard.add(41), Err(ArchiveError::LimitExceeded("ratio")));
}

#[test]
fn el_limite_de_tamano_total_y_por_entrada_rechaza_antes_de_escribir() {
    let tmp = TempDir::new().unwrap();
    let block = vec![7u8; 100_000];
    let path = put(tmp.path(), "a.tar", &file_tar(&[("uno.bin", &block), ("dos.bin", &block)]));
    let dest = tmp.path().join("salida");
    let total = open_with(&path, Limits { max_total_bytes: 150_000, ..Limits::default() }).unwrap();
    assert_eq!(extract_all(&total, &dest, &ExtractOptions::default()), Err(ArchiveError::LimitExceeded("total_size")));
    assert!(!dest.exists());
    assert_eq!(total.extract(&["uno.bin"], &dest, &ExtractOptions::default(), &idle(), &mut |_| {}).unwrap().files, 1);
    let entry = open_with(&path, Limits { max_entry_bytes: 99_999, ..Limits::default() }).unwrap();
    let other = tmp.path().join("otra");
    assert_eq!(extract_all(&entry, &other, &ExtractOptions::default()), Err(ArchiveError::LimitExceeded("entry_size")));
    assert!(tree(&other).is_empty());
}

#[test]
fn el_limite_de_numero_de_entradas_corta_al_abrir() {
    let tmp = TempDir::new().unwrap();
    let names: Vec<String> = (0..50).map(|n| format!("f{n}.txt")).collect();
    let entries: Vec<(&[u8], &[u8])> = names.iter().map(|n| (n.as_bytes(), &b"x"[..])).collect();
    let zip = put(tmp.path(), "muchas.zip", &raw_zip(&entries));
    assert_eq!(open_with(&zip, Limits { max_entries: 49, ..Limits::default() }).unwrap_err(), ArchiveError::LimitExceeded("entries"));
    assert_eq!(open_with(&zip, Limits { max_entries: 50, ..Limits::default() }).unwrap().len(), 50);
    let files: Vec<(&str, &[u8])> = names.iter().map(|n| (n.as_str(), &b"x"[..])).collect();
    let tar = put(tmp.path(), "muchas.tar", &file_tar(&files));
    assert_eq!(open_with(&tar, Limits { max_entries: 49, ..Limits::default() }).unwrap_err(), ArchiveError::LimitExceeded("entries"));
    let deep = put(tmp.path(), "sintet.zip", &raw_zip(&[(b"a/b/c/d/e.txt", b"x")]));
    assert_eq!(open_with(&deep, Limits { max_entries: 4, ..Limits::default() }).unwrap_err(), ArchiveError::LimitExceeded("entries"));
}

#[test]
fn una_ruta_mas_profunda_que_el_limite_no_entra_en_el_indice() {
    let tmp = TempDir::new().unwrap();
    let path = put(tmp.path(), "hondo.zip", &raw_zip(&[(b"a/b/c/d/e.txt", b"x"), (b"a/ok.txt", b"y")]));
    let archive = open_with(&path, Limits { max_depth: 3, ..Limits::default() }).unwrap();
    assert_eq!(rejected_codes(&archive), ["too_deep"]);
    assert_eq!(archive.len(), 2);
}

#[test]
fn un_nombre_largo_gnu_desmesurado_no_se_carga_en_memoria() {
    let tmp = TempDir::new().unwrap();
    let huge = vec![b'a'; 3 * 1024 * 1024];
    let bytes = raw_tar(&[(b"././@LongLink", tar::EntryType::GNULongName, &huge, b""), (b"corto.txt", tar::EntryType::Regular, b"x", b"")]);
    let path = put(tmp.path(), "nombre.tar.gz", &gzip(&bytes));
    assert_eq!(open_with(&path, Limits::default()).unwrap_err(), ArchiveError::LimitExceeded("metadata"));
}

#[test]
fn un_nombre_largo_gnu_razonable_se_lee() {
    let tmp = TempDir::new().unwrap();
    let long = format!("{}/{}.txt", "carpeta-larga".repeat(10), "n".repeat(120));
    let mut builder = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_gnu();
    header.set_size(4);
    header.set_mode(0o644);
    builder.append_data(&mut header, &long, &b"hola"[..]).unwrap();
    let archive = open(&put(tmp.path(), "largo.tar", &builder.into_inner().unwrap()));
    assert_eq!(archive.entry(&long).unwrap().size, 4);
}

// ---------------------------------------------------------------- cancelación y progreso

#[test]
fn con_la_cancelacion_ya_pedida_no_se_hace_nada() {
    let tmp = TempDir::new().unwrap();
    let src = sample(tmp.path());
    let cancelled = AtomicBool::new(true);
    let dest = tmp.path().join("a.zip");
    assert_eq!(create(std::slice::from_ref(&src), &dest, &CreateOptions::new(CreateFormat::Zip), &cancelled, &mut |_| {}), Err(ArchiveError::Cancelled));
    assert!(!dest.exists());
    pack(&src, &dest, &CreateOptions::new(CreateFormat::TarGz));
    assert_eq!(Archive::open(&dest, &OpenOptions::default(), &cancelled).unwrap_err(), ArchiveError::Cancelled);
    let archive = open(&dest);
    let out = tmp.path().join("salida");
    assert_eq!(archive.extract(&[""], &out, &ExtractOptions::default(), &cancelled, &mut |_| {}), Err(ArchiveError::Cancelled));
    assert!(!out.exists());
    assert_eq!(archive.test(None, &cancelled, &mut |_| {}), Err(ArchiveError::Cancelled));
}

#[test]
fn cancelar_a_media_extraccion_no_deja_temporales() {
    let tmp = TempDir::new().unwrap();
    let block: Vec<u8> = (0..600_000u32).map(|n| (n % 251) as u8).collect();
    let files: Vec<(String, &[u8])> = (0..6).map(|n| (format!("f{n}.bin"), block.as_slice())).collect();
    let refs: Vec<(&str, &[u8])> = files.iter().map(|(n, d)| (n.as_str(), *d)).collect();
    let tar = file_tar(&refs);
    let zip_entries: Vec<(&[u8], &[u8])> = files.iter().map(|(n, d)| (n.as_bytes(), *d)).collect();
    for (name, bytes) in [("a.tar.gz", gzip(&tar)), ("a.zip", raw_zip(&zip_entries))] {
        let archive = open(&put(tmp.path(), name, &bytes));
        let dest = tmp.path().join(format!("salida-{name}"));
        let cancel = idle();
        let mut seen = 0u64;
        let result = archive.extract(&[""], &dest, &ExtractOptions::default(), &cancel, &mut |p| {
            seen = seen.max(p.bytes_done);
            if p.entries_done == 3 && p.bytes_done > 1_500_000 {
                cancel.store(true, Ordering::Relaxed);
            }
        });
        assert_eq!(result, Err(ArchiveError::Cancelled), "{name}");
        assert!(seen < 3_600_000, "{name}");
        assert_eq!(tree(&dest), set(&["f0.bin", "f1.bin"]), "{name}");
    }
}

#[test]
fn el_progreso_avanza_hasta_el_total() {
    let tmp = TempDir::new().unwrap();
    let src = sample(tmp.path());
    let path = tmp.path().join("a.zip");
    let mut last = Progress::default();
    create(&[src], &path, &CreateOptions::new(CreateFormat::Zip), &idle(), &mut |p| last = p.clone()).unwrap();
    assert_eq!((last.entries_done, last.entries_total, last.bytes_done, last.bytes_total), (7, 7, 16_019, 16_019));
    let archive = open(&path);
    let mut last = Progress::default();
    archive.extract(&[""], &tmp.path().join("salida"), &ExtractOptions::default(), &idle(), &mut |p| last = p.clone()).unwrap();
    assert_eq!((last.entries_done, last.entries_total, last.bytes_done, last.bytes_total), (3, 3, 16_019, 16_019));
    let mut last = Progress::default();
    archive.test(None, &idle(), &mut |p| last = p.clone()).unwrap();
    assert_eq!((last.entries_done, last.entries_total, last.bytes_done), (3, 3, 16_019));
}

// ---------------------------------------------------------------- integridad

#[test]
fn la_prueba_de_integridad_detecta_un_zip_con_datos_cambiados() {
    let tmp = TempDir::new().unwrap();
    let mut bytes = raw_zip(&[(b"bien.txt", b"contenido correcto"), (b"mal.txt", b"contenido original")]);
    assert!(open(&put(tmp.path(), "sano.zip", &bytes)).test(None, &idle(), &mut |_| {}).is_ok());
    let at = bytes.windows(8).position(|w| w == b"original").unwrap();
    bytes[at] ^= 0x20;
    let archive = open(&put(tmp.path(), "roto.zip", &bytes));
    assert_eq!(archive.test(None, &idle(), &mut |_| {}), Err(ArchiveError::BadChecksum("mal.txt".into())));
    let dest = tmp.path().join("salida");
    assert_eq!(extract_all(&archive, &dest, &ExtractOptions::default()), Err(ArchiveError::BadChecksum("mal.txt".into())));
    assert_eq!(tree(&dest), set(&["bien.txt"]));
}

#[test]
fn la_prueba_de_integridad_detecta_un_tar_comprimido_danado() {
    let tmp = TempDir::new().unwrap();
    let src = sample(tmp.path());
    for format in [CreateFormat::TarGz, CreateFormat::TarXz, CreateFormat::TarBz2, CreateFormat::TarZst] {
        let path = tmp.path().join(format!("{format:?}.bin"));
        pack(&src, &path, &CreateOptions::new(format));
        let archive = open(&path);
        let mut bytes = fs::read(&path).unwrap();
        let at = bytes.len() - 6;
        bytes[at] ^= 0xff;
        fs::write(&path, &bytes).unwrap();
        assert!(archive.test(None, &idle(), &mut |_| {}).is_err(), "{format:?}");
    }
}

#[test]
fn un_comprimido_truncado_da_error_y_no_panico() {
    let tmp = TempDir::new().unwrap();
    let src = sample(tmp.path());
    let formats = [CreateFormat::Zip, CreateFormat::SevenZ, CreateFormat::Tar, CreateFormat::TarGz, CreateFormat::TarXz, CreateFormat::TarZst, CreateFormat::TarBz2];
    for format in formats {
        let path = tmp.path().join(format!("{format:?}.bin"));
        pack(&src, &path, &CreateOptions::new(format));
        let bytes = fs::read(&path).unwrap();
        for keep in [bytes.len() / 2, bytes.len() - 3, 40] {
            let cut = put(tmp.path(), "cortado.bin", &bytes[..keep.min(bytes.len())]);
            if let Ok(archive) = Archive::open(&cut, &OpenOptions::default(), &idle()) {
                let _ = archive.test(None, &idle(), &mut |_| {});
            }
        }
    }
    for bytes in [RAR5, RAR5_SOLID, RAR5_ENCRYPTED] {
        for keep in [bytes.len() / 2, bytes.len() - 20, 30] {
            let cut = put(tmp.path(), "cortado.rar", &bytes[..keep]);
            let opened = Archive::open(&cut, &OpenOptions::default(), &idle());
            let tested = opened.as_ref().map(|archive| (archive.len(), archive.test(Some("clave"), &idle(), &mut |_| {})));
            drop(tested);
        }
    }
}

// ---------------------------------------------------------------- creación

#[cfg(unix)]
#[test]
fn al_crear_no_se_siguen_los_enlaces() {
    let tmp = TempDir::new().unwrap();
    let outside = tmp.path().join("fuera");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("secreto.txt"), "no debe entrar").unwrap();
    let src = tmp.path().join("src");
    fs::create_dir(&src).unwrap();
    fs::write(src.join("normal.txt"), "si").unwrap();
    std::os::unix::fs::symlink(&outside, src.join("atajo")).unwrap();
    std::os::unix::fs::symlink(outside.join("secreto.txt"), src.join("fichero-enlazado")).unwrap();
    for format in [CreateFormat::Zip, CreateFormat::TarGz, CreateFormat::SevenZ] {
        let path = tmp.path().join(format!("{format:?}.bin"));
        let made = pack(&src, &path, &CreateOptions::new(format));
        let archive = open(&path);
        let names: BTreeSet<&str> = archive.entries().map(|e| e.path.as_str()).collect();
        if format == CreateFormat::SevenZ {
            assert_eq!(codes(&made), ["symlink_skipped", "symlink_skipped"]);
            assert_eq!(names, BTreeSet::from(["src", "src/normal.txt"]));
        } else {
            assert_eq!((made.files, made.links), (1, 2), "{format:?}");
            assert_eq!(names, BTreeSet::from(["src", "src/atajo", "src/fichero-enlazado", "src/normal.txt"]), "{format:?}");
            assert!(archive.entry("src/atajo").unwrap().is_symlink, "{format:?}");
        }
        assert!(!fs::read(&path).unwrap().windows(14).any(|w| w == b"no debe entrar"), "{format:?}");
        assert_eq!(archive.test(None, &idle(), &mut |_| {}).unwrap().files, 1, "{format:?}");
    }
}

#[test]
fn crear_no_pisa_un_destino_que_existe_salvo_que_se_pida() {
    let tmp = TempDir::new().unwrap();
    let src = sample(tmp.path());
    let dest = put(tmp.path(), "a.zip", b"ya estaba");
    let options = CreateOptions::new(CreateFormat::Zip);
    assert_eq!(create(std::slice::from_ref(&src), &dest, &options, &idle(), &mut |_| {}), Err(ArchiveError::AlreadyExists));
    assert_eq!(fs::read(&dest).unwrap(), b"ya estaba");
    pack(&src, &dest, &CreateOptions { overwrite: true, ..options });
    assert_eq!(open(&dest).len(), 7);
    assert_eq!(tree(tmp.path()).iter().filter(|p| p.contains("duxpart")).count(), 0);
}

#[test]
fn cancelar_la_creacion_borra_el_temporal_y_no_deja_destino() {
    let tmp = TempDir::new().unwrap();
    let src = tmp.path().join("src");
    fs::create_dir(&src).unwrap();
    for n in 0..5 {
        fs::write(src.join(format!("f{n}.bin")), vec![n as u8; 700_000]).unwrap();
    }
    for format in [CreateFormat::Zip, CreateFormat::TarXz, CreateFormat::SevenZ] {
        let dest = tmp.path().join("salida.bin");
        let cancel = idle();
        let result = create(std::slice::from_ref(&src), &dest, &CreateOptions::new(format), &cancel, &mut |p| {
            if p.bytes_done > 1_000_000 {
                cancel.store(true, Ordering::Relaxed);
            }
        });
        assert_eq!(result, Err(ArchiveError::Cancelled), "{format:?}");
        assert_eq!(tree(tmp.path()).iter().filter(|p| !p.starts_with("src")).count(), 0, "{format:?}");
    }
}

#[test]
fn un_comprimido_creado_dentro_de_su_origen_no_se_incluye_a_si_mismo() {
    let tmp = TempDir::new().unwrap();
    let src = sample(tmp.path());
    let dest = src.join("copia.tar");
    let made = pack(&src, &dest, &CreateOptions::new(CreateFormat::Tar));
    assert_eq!(made.files, 3);
    assert!(open(&dest).entries().all(|e| !e.path.contains("copia") && !e.path.contains("duxpart")));
}

#[test]
fn un_origen_que_no_existe_se_anota_y_el_resto_se_comprime() {
    let tmp = TempDir::new().unwrap();
    let src = sample(tmp.path());
    let dest = tmp.path().join("a.zip");
    let missing = tmp.path().join("no-existe.txt");
    let made = create(&[missing, src.join("hola.txt"), src.join("docs/../hola.txt")], &dest, &CreateOptions::new(CreateFormat::Zip), &idle(), &mut |_| {}).unwrap();
    assert_eq!(codes(&made), ["not_found", "duplicate_name"]);
    assert_eq!(open(&dest).list("").unwrap().len(), 1);
}

#[test]
fn el_nivel_cero_guarda_sin_comprimir_y_el_nueve_comprime() {
    let tmp = TempDir::new().unwrap();
    let src = sample(tmp.path());
    let stored = tmp.path().join("cero.zip");
    pack(&src, &stored, &CreateOptions { level: Some(0), ..CreateOptions::new(CreateFormat::Zip) });
    let best = tmp.path().join("nueve.zip");
    pack(&src, &best, &CreateOptions { level: Some(9), ..CreateOptions::new(CreateFormat::Zip) });
    assert!(fs::metadata(&stored).unwrap().len() > 16_000);
    assert!(fs::metadata(&best).unwrap().len() < 2_000);
    assert_eq!(open(&stored).entry("src/docs/repetido.txt").unwrap().packed_size, Some(16_000));
}

// ---------------------------------------------------------------- varios

#[test]
fn si_el_fichero_cambia_despues_de_abrirlo_hay_que_reabrirlo() {
    let tmp = TempDir::new().unwrap();
    let path = put(tmp.path(), "a.zip", &raw_zip(&[(b"uno.txt", b"1")]));
    let archive = open(&path);
    put(tmp.path(), "a.zip", &raw_zip(&[(b"otro.txt", b"22"), (b"uno.txt", b"1")]));
    let mut out = Vec::new();
    assert_eq!(archive.extract_to_writer("uno.txt", &mut out, None, &idle()), Err(ArchiveError::Changed));
    assert_eq!(archive.test(None, &idle(), &mut |_| {}), Err(ArchiveError::Changed));
}

#[test]
fn los_codigos_de_error_son_estables() {
    assert_eq!(ArchiveError::LimitExceeded("ratio").code(), "limit_exceeded:ratio");
    assert_eq!(ArchiveError::BadChecksum("x".into()).code(), "bad_checksum");
    assert_eq!(ArchiveError::NeedPassword.code(), "need_password");
    assert_eq!(ArchiveError::from(std::io::Error::from(std::io::ErrorKind::NotFound)).code(), "not_found");
}

#[test]
fn un_comprimido_abierto_se_puede_pasar_entre_hilos() {
    fn needs_send<T: Send>() {}
    needs_send::<Archive>();
}

#[test]
fn las_fechas_dos_se_convierten_a_milisegundos() {
    let dos: u32 = (((44 << 9) | (3 << 5) | 5) << 16) | ((10 << 11) | (20 << 5) | 15);
    assert_eq!(crate::time::dos_to_ms(dos), Some(RAR_MTIME_MS));
    assert_eq!(crate::time::dos_to_ms(0), None);
    assert_eq!(crate::time::civil_from_secs(RAR_MTIME_MS / 1000), (2024, 3, 5, 10, 20, 30));
    assert_eq!(crate::time::civil_from_secs(0), (1970, 1, 1, 0, 0, 0));
    assert_eq!(crate::time::civil_from_secs(951_782_400), (2000, 2, 29, 0, 0, 0));
}

// ---------------------------------------------------------------- edición

fn edited(path: &Path, change: Change, password: Option<&str>) -> Result<Outcome, ArchiveError> {
    let options = OpenOptions { password: password.map(str::to_owned), ..OpenOptions::default() };
    edit(path, &change, &options, &idle(), &mut |_| {})
}

fn listed(path: &Path, password: Option<&str>) -> BTreeSet<String> {
    let options = OpenOptions { password: password.map(str::to_owned), ..OpenOptions::default() };
    let archive = Archive::open(path, &options, &idle()).unwrap();
    archive.entries().map(|e| if e.is_dir { format!("{}/", e.path) } else { e.path.clone() }).collect()
}

fn writable_formats() -> [(CreateFormat, &'static str); 4] {
    [(CreateFormat::Zip, "a.zip"), (CreateFormat::SevenZ, "a.7z"), (CreateFormat::TarGz, "a.tar.gz"), (CreateFormat::Tar, "a.tar")]
}

#[test]
fn se_anaden_ficheros_y_carpetas_dentro_de_zip_7z_y_tar() {
    for (format, name) in writable_formats() {
        let tmp = TempDir::new().unwrap();
        let src = sample(tmp.path());
        let archive = tmp.path().join(name);
        pack(&src, &archive, &CreateOptions::new(format));
        let extra = tmp.path().join("extra");
        fs::create_dir_all(extra.join("dentro")).unwrap();
        fs::write(extra.join("dentro/nuevo.txt"), "nuevo").unwrap();
        let suelto = put(tmp.path(), "suelto.txt", b"suelto");
        let outcome = edited(&archive, Change::Add { sources: vec![extra, suelto], dir: "src/docs".into(), conflict: Conflict::Skip }, None).unwrap();
        assert_eq!((outcome.files, outcome.dirs), (2, 2), "{name}");
        let all = listed(&archive, None);
        assert!(all.contains("src/docs/extra/dentro/nuevo.txt") && all.contains("src/docs/suelto.txt") && all.contains("src/hola.txt"), "{name}: {all:?}");
        let out = tmp.path().join("out");
        extract_all(&open(&archive), &out, &ExtractOptions::default()).unwrap();
        assert_eq!(fs::read_to_string(out.join("src/docs/extra/dentro/nuevo.txt")).unwrap(), "nuevo");
        assert_eq!(fs::read(out.join("src/docs/repetido.txt")).unwrap(), repeated());
        assert!(!fs::read_dir(tmp.path()).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().contains("duxedit")), "{name}: sin carpeta de trabajo");
    }
}

#[test]
fn se_borran_renombran_y_crean_carpetas_dentro_del_comprimido() {
    for (format, name) in writable_formats() {
        let tmp = TempDir::new().unwrap();
        let archive = tmp.path().join(name);
        pack(&sample(tmp.path()), &archive, &CreateOptions::new(format));
        edited(&archive, Change::Delete(vec!["src/docs".into()]), None).unwrap();
        edited(&archive, Change::Rename { from: "src/hola.txt".into(), to: "adios.txt".into() }, None).unwrap();
        edited(&archive, Change::MakeDir("src/nueva".into()), None).unwrap();
        assert_eq!(listed(&archive, None), set(&["src/", "src/adios.txt", "src/nueva/", "src/vacia/"]), "{name}");
        assert_eq!(edited(&archive, Change::MakeDir("src/nueva".into()), None), Err(ArchiveError::AlreadyExists));
        assert_eq!(edited(&archive, Change::Rename { from: "src/adios.txt".into(), to: "../fuera".into() }, None), Err(ArchiveError::Io("invalid_name".into())));
        assert_eq!(edited(&archive, Change::Rename { from: "no/esta".into(), to: "x".into() }, None), Err(ArchiveError::NotInArchive));
        let outcome = edited(&archive, Change::Delete(vec!["no-esta".into()]), None).unwrap();
        assert_eq!(codes(&outcome), ["not_in_archive"]);
    }
}

#[test]
fn una_ruta_interna_que_escapa_no_se_acepta_al_editar() {
    let tmp = TempDir::new().unwrap();
    let archive = tmp.path().join("a.zip");
    pack(&sample(tmp.path()), &archive, &CreateOptions::new(CreateFormat::Zip));
    let fuera = put(tmp.path(), "victima.txt", b"no tocar");
    assert_eq!(edited(&archive, Change::Delete(vec!["../victima.txt".into()]), None), Err(ArchiveError::NotInArchive));
    assert_eq!(edited(&archive, Change::Add { sources: vec![fuera.clone()], dir: "../..".into(), conflict: Conflict::Skip }, None), Err(ArchiveError::NotInArchive));
    assert_eq!(fs::read(&fuera).unwrap(), b"no tocar");
}

#[test]
fn los_conflictos_al_anadir_respetan_la_politica() {
    let tmp = TempDir::new().unwrap();
    let archive = tmp.path().join("a.zip");
    pack(&sample(tmp.path()), &archive, &CreateOptions::new(CreateFormat::Zip));
    let otra = tmp.path().join("otra");
    fs::create_dir(&otra).unwrap();
    let hola = put(&otra, "hola.txt", b"otro contenido");
    let skip = edited(&archive, Change::Add { sources: vec![hola.clone()], dir: "src".into(), conflict: Conflict::Skip }, None).unwrap();
    assert_eq!(skip.skipped, 1);
    edited(&archive, Change::Add { sources: vec![hola.clone()], dir: "src".into(), conflict: Conflict::KeepBoth }, None).unwrap();
    assert!(listed(&archive, None).contains("src/hola (2).txt"));
    edited(&archive, Change::Add { sources: vec![hola], dir: "src".into(), conflict: Conflict::Overwrite }, None).unwrap();
    let mut out = Vec::new();
    open(&archive).extract_to_writer("src/hola.txt", &mut out, None, &idle()).unwrap();
    assert_eq!(out, b"otro contenido");
}

#[test]
fn un_comprimido_cifrado_se_edita_con_su_contrasena_y_sigue_cifrado() {
    for (format, name) in [(CreateFormat::Zip, "c.zip"), (CreateFormat::SevenZ, "c.7z")] {
        let tmp = TempDir::new().unwrap();
        let archive = tmp.path().join(name);
        let options = CreateOptions { password: Some("clave".into()), ..CreateOptions::new(format) };
        pack(&sample(tmp.path()), &archive, &options);
        assert_eq!(edited(&archive, Change::MakeDir("src/x".into()), None), Err(ArchiveError::NeedPassword), "{name}");
        edited(&archive, Change::MakeDir("src/x".into()), Some("clave")).unwrap();
        let reopened = Archive::open(&archive, &OpenOptions { password: Some("clave".into()), ..OpenOptions::default() }, &idle()).unwrap();
        assert!(reopened.is_encrypted(), "{name}");
        assert!(listed(&archive, Some("clave")).contains("src/x/"));
        let mut out = Vec::new();
        assert!(reopened.extract_to_writer("src/hola.txt", &mut out, Some("otra"), &idle()).is_err());
    }
}

#[test]
fn rar_y_los_volumenes_no_se_editan() {
    let tmp = TempDir::new().unwrap();
    let rar = put(tmp.path(), "a.rar", RAR5);
    assert!(!open(&rar).is_writable());
    assert_eq!(edited(&rar, Change::MakeDir("x".into()), None), Err(ArchiveError::UnsupportedFeature));
    let zip = tmp.path().join("v.zip");
    pack(&sample(tmp.path()), &zip, &CreateOptions { volume_size: Some(1000), ..CreateOptions::new(CreateFormat::Zip) });
    let first = tmp.path().join("v.zip.001");
    assert!(!open(&first).is_writable());
}

// ---------------------------------------------------------------- volúmenes

#[test]
fn se_crean_volumenes_y_se_leen_como_un_solo_comprimido() {
    for (format, name) in writable_formats() {
        let tmp = TempDir::new().unwrap();
        let src = sample(tmp.path());
        fs::write(src.join("grande.bin"), (0..40_000u32).flat_map(|n| n.wrapping_mul(2_654_435_761).to_le_bytes()).collect::<Vec<u8>>()).unwrap();
        let dest = tmp.path().join(name);
        let options = CreateOptions { volume_size: Some(50_000), ..CreateOptions::new(format) };
        pack(&src, &dest, &options);
        assert!(!dest.exists(), "{name}: el original se sustituye por los volúmenes");
        let parts = numbered_parts(&tmp.path().join(format!("{name}.002"))).unwrap();
        assert!(parts.len() >= 3, "{name}: {parts:?}");
        assert!(parts.iter().take(parts.len() - 1).all(|p| fs::metadata(p).unwrap().len() == 50_000));
        let archive = open(&parts[0]);
        assert_eq!(archive.parts().len(), parts.len());
        let out = tmp.path().join("out");
        extract_all(&archive, &out, &ExtractOptions::default()).unwrap();
        assert_eq!(fs::read(out.join("src/grande.bin")).unwrap(), fs::read(src.join("grande.bin")).unwrap(), "{name}");
        archive.test(None, &idle(), &mut |_| {}).unwrap();
        assert_eq!(create(std::slice::from_ref(&src), &dest, &options, &idle(), &mut |_| {}).err(), Some(ArchiveError::AlreadyExists));
    }
}

#[test]
fn un_volumen_que_falta_al_final_deja_el_comprimido_incompleto() {
    let tmp = TempDir::new().unwrap();
    let src = sample(tmp.path());
    fs::write(src.join("grande.bin"), (0..40_000u32).flat_map(|n| n.wrapping_mul(2_654_435_761).to_le_bytes()).collect::<Vec<u8>>()).unwrap();
    let dest = tmp.path().join("a.7z");
    pack(&src, &dest, &CreateOptions { volume_size: Some(50_000), ..CreateOptions::new(CreateFormat::SevenZ) });
    let parts = numbered_parts(&tmp.path().join("a.7z.001")).unwrap();
    fs::remove_file(parts.last().unwrap()).unwrap();
    assert!(Archive::open(&parts[0], &OpenOptions::default(), &idle()).is_err());
    assert_eq!(numbered_parts(&tmp.path().join("a.7z")), None);
    assert_eq!(numbered_parts(&tmp.path().join("nota.2024")), None);
}

// ---------------------------------------------------------------- memoria y códigos

#[test]
fn el_presupuesto_de_memoria_se_aplica_y_los_comprimidos_normales_siguen_abriendose() {
    let tmp = TempDir::new().unwrap();
    let rar = put(tmp.path(), "a.rar", RAR5_SOLID);
    let limits = Limits { max_memory_bytes: 64 * 1024 * 1024, ..Limits::default() };
    let archive = open_with(&rar, limits).unwrap();
    archive.test(None, &idle(), &mut |_| {}).unwrap();
    assert_eq!(Limits::default().max_memory_bytes, 1024 * 1024 * 1024);
}

#[test]
fn los_codigos_de_error_se_pueden_reconstruir() {
    let errors = [
        ArchiveError::NotFound,
        ArchiveError::NeedPassword,
        ArchiveError::BadPassword,
        ArchiveError::LimitExceeded("ratio"),
        ArchiveError::LimitExceeded("entries"),
        ArchiveError::Cancelled,
        ArchiveError::Corrupt,
        ArchiveError::Crashed,
        ArchiveError::TimedOut,
        ArchiveError::Unisolated,
        ArchiveError::UnsupportedFeature,
        ArchiveError::Io("invalid_name".into()),
    ];
    for error in errors {
        assert_eq!(ArchiveError::from_code(&error.code()), error);
    }
    assert_eq!(ArchiveError::from_code("limit_exceeded:otro"), ArchiveError::LimitExceeded("total_size"));
    assert!(is_safe_inner("") && is_safe_inner("a/b.txt"));
    assert!(!is_safe_inner("../a") && !is_safe_inner("/a") && !is_safe_inner("a//b") && !is_safe_inner("a\\b") && !is_safe_inner("a/"));
}

// ---------------------------------------------------------------- datos dañados

/// Generador determinista para que un fallo se pueda repetir.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }
}

#[test]
fn comprimidos_danados_al_azar_no_provocan_panico() {
    let tmp = TempDir::new().unwrap();
    let src = sample(tmp.path());
    let mut seeds: Vec<(&str, Vec<u8>)> = vec![("rar", RAR5.to_vec()), ("rar", RAR5_SOLID.to_vec()), ("7z", SEVENZ_SOLID.to_vec()), ("zip", INFOZIP.to_vec()), ("rar", raw_rar4(b"a.txt", b"hola"))];
    for (format, name) in writable_formats() {
        let dest = tmp.path().join(name);
        pack(&src, &dest, &CreateOptions::new(format));
        seeds.push((name.rsplit_once('.').unwrap().1, fs::read(&dest).unwrap()));
    }
    let mut rng = Lcg(0x5eed);
    let target = tmp.path().join("caso");
    for round in 0..400 {
        let (ext, seed) = &seeds[round % seeds.len()];
        let mut bytes = seed.clone();
        for _ in 0..1 + rng.next() % 8 {
            let at = (rng.next() as usize) % bytes.len();
            match rng.next() % 3 {
                0 => bytes[at] = rng.next() as u8,
                1 => bytes.truncate(at.max(1)),
                _ => bytes[at] ^= 1 << (rng.next() % 8),
            }
        }
        let file = target.with_extension(ext);
        fs::write(&file, &bytes).unwrap();
        let out = tmp.path().join(format!("out{round}"));
        let caught = std::panic::catch_unwind(|| {
            if let Ok(archive) = Archive::open(&file, &OpenOptions::default(), &idle()) {
                let _ = archive.test(None, &idle(), &mut |_| {});
                let _ = archive.extract(&[""], &out, &ExtractOptions::default(), &idle(), &mut |_| {});
            }
        });
        assert!(caught.is_ok(), "pánico en la ronda {round} ({ext})");
        let _ = fs::remove_dir_all(&out);
    }
}
