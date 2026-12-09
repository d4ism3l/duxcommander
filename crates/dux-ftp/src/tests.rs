//! Pruebas de extremo a extremo de `FtpVfs` contra el servidor FTP de pruebas.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use dux_core::{Entry, EntryKind};
use dux_vfs::{Vfs, VfsError, WriteOptions};

use crate::testserver::{Behavior, FixedPassword, PASSWORD, ServerTls, TestServer};
use crate::time::{system_time, utc_ms};
use crate::{DataMode, FtpOptions, FtpVfs, NameEncoding, Profile, TlsMode};

pub(crate) fn fast() -> FtpOptions {
    FtpOptions { connect_timeout: Duration::from_secs(3), io_timeout: Duration::from_secs(5), ..FtpOptions::default() }
}

pub(crate) fn connect(server: &TestServer) -> FtpVfs {
    FtpVfs::connect(server.profile(), fast(), FixedPassword::good()).unwrap()
}

pub(crate) fn plain() -> TestServer {
    TestServer::start(ServerTls::Off, Behavior::default())
}

/// Servidor antiguo: sin MLSD ni MFMT, solo LIST.
pub(crate) fn limited() -> Behavior {
    Behavior { mlsd: false, mfmt: false, xsha256: false, ..Behavior::default() }
}

pub(crate) fn both() -> Vec<TestServer> {
    vec![plain(), TestServer::start(ServerTls::Off, limited())]
}

pub(crate) fn set_mtime(path: &Path, ms: i64) {
    fs::File::options().write(true).open(path).unwrap().set_modified(system_time(ms)).unwrap();
}

pub(crate) fn names(entries: &[Entry]) -> Vec<String> {
    let mut names: Vec<String> = entries.iter().map(|e| e.display.clone()).collect();
    names.sort();
    names
}

fn find<'a>(entries: &'a [Entry], name: &str) -> &'a Entry {
    entries.iter().find(|e| e.display == name).unwrap_or_else(|| panic!("falta {name}"))
}

fn read_all(vfs: &FtpVfs, path: &str, offset: u64) -> Result<Vec<u8>, VfsError> {
    let mut reader = vfs.open_read(Path::new(path), offset)?;
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes).map_err(|e| VfsError::Io(e.to_string()))?;
    Ok(bytes)
}

fn write_all(vfs: &FtpVfs, path: &str, bytes: &[u8], options: WriteOptions) -> Result<(), VfsError> {
    let mut writer = vfs.open_write(Path::new(path), options)?;
    writer.write_all(bytes).map_err(|e| VfsError::Io(e.to_string()))?;
    writer.finish()
}

fn code<T: std::fmt::Debug>(result: Result<T, VfsError>) -> String {
    result.unwrap_err().code()
}

const OLD: i64 = 1_710_074_096_000;

#[test]
fn listar_da_nombres_tipos_tamanos_y_fechas_con_mlsd_y_con_list() {
    assert_eq!(utc_ms(2024, 3, 10, 12, 34, 56), Some(OLD));
    for server in both() {
        fs::write(server.path("a.txt"), b"hola!").unwrap();
        set_mtime(&server.path("a.txt"), OLD);
        fs::write(server.path("con  dos espacios.txt"), b"1234567").unwrap();
        fs::write(server.path(".oculto"), b"").unwrap();
        fs::write(server.path("reciente.bin"), vec![7u8; 3000]).unwrap();
        fs::create_dir(server.path("carpeta")).unwrap();
        let vfs = connect(&server);
        let entries = vfs.list(Path::new("/")).unwrap();
        assert_eq!(names(&entries), [".oculto", "a.txt", "carpeta", "con  dos espacios.txt", "reciente.bin"]);
        let a = find(&entries, "a.txt");
        assert_eq!((a.kind, a.size, a.hidden), (EntryKind::File, 5, false));
        assert_eq!(find(&entries, "carpeta").kind, EntryKind::Dir);
        assert!(find(&entries, ".oculto").hidden);
        assert_eq!(find(&entries, "con  dos espacios.txt").size, 7);
        let caps = vfs.capabilities();
        assert!(caps.remote && caps.writable && caps.case_sensitive);
        if vfs.features().mlsd {
            assert_eq!(caps.mtime_resolution_ms, 1000);
            assert_eq!(a.modified_ms, Some(OLD));
            assert_eq!((server.count("MLSD"), server.count("LIST")), (1, 0));
        } else {
            assert_eq!(caps.mtime_resolution_ms, 60_000);
            assert_eq!(a.modified_ms, utc_ms(2024, 3, 10, 0, 0, 0), "LIST solo da el día de un fichero antiguo");
            let recent = find(&entries, "reciente.bin").modified_ms.unwrap();
            assert!((crate::time::now_ms() - recent).abs() < 120_000, "fecha reciente con precisión de minuto");
            assert_eq!((server.count("MLSD"), server.count("LIST")), (0, 1));
        }
    }
}

#[test]
fn un_directorio_vacio_es_una_lista_vacia_y_uno_que_no_existe_es_un_error() {
    for server in both() {
        fs::create_dir(server.path("vacia")).unwrap();
        fs::write(server.path("fichero"), b"x").unwrap();
        let vfs = connect(&server);
        assert!(vfs.list(Path::new("/vacia")).unwrap().is_empty());
        assert_eq!(code(vfs.list(Path::new("/no_existe"))), "not_found");
        assert_eq!(code(vfs.list(Path::new("/vacia/tampoco/mas"))), "not_found");
        assert_eq!(code(vfs.list(Path::new("/fichero"))), "not_a_directory");
        assert_eq!(code(vfs.list(Path::new("relativa"))), "invalid_name:relative_path");
    }
}

#[test]
fn un_fallo_al_listar_es_un_error_y_nunca_una_lista_vacia() {
    let server = plain();
    fs::write(server.path("a"), b"x").unwrap();
    let vfs = connect(&server);
    server.set(|b| b.refuse_connections = true);
    server.kick();
    let error = code(vfs.list(Path::new("/")));
    assert!(error.starts_with("network:"), "{error}");

    let mut profile = server.profile();
    profile.trust_pasv_address = true;
    server.set(|b| {
        b.refuse_connections = false;
        b.fake_pasv_ip = Some([127, 0, 0, 2]);
    });
    let trusting = FtpVfs::connect(profile, fast(), FixedPassword::good()).unwrap();
    let error = code(trusting.list(Path::new("/")));
    assert!(error.starts_with("network:"), "sin canal de datos no hay listado: {error}");
}

#[test]
fn stat_describe_ficheros_carpetas_y_la_raiz() {
    for server in both() {
        fs::create_dir(server.path("carpeta")).unwrap();
        fs::write(server.path("carpeta/f.bin"), vec![1u8; 1234]).unwrap();
        set_mtime(&server.path("carpeta/f.bin"), OLD);
        let vfs = connect(&server);
        let file = vfs.stat(Path::new("/carpeta/f.bin")).unwrap();
        assert_eq!((file.display.as_str(), file.kind, file.size), ("f.bin", EntryKind::File, 1234));
        assert_eq!(file.modified_ms, Some(OLD), "MLST o MDTM dan la fecha exacta en UTC");
        assert_eq!(vfs.stat(Path::new("/carpeta")).unwrap().kind, EntryKind::Dir);
        assert_eq!(vfs.stat(Path::new("/")).unwrap().kind, EntryKind::Dir);
        assert_eq!(code(vfs.stat(Path::new("/carpeta/nada"))), "not_found");
        assert_eq!(code(vfs.stat(Path::new("/nada/nada"))), "not_found");
        assert_eq!(server.count("MLST") > 0, vfs.features().mlsd);
    }
}

#[test]
fn leer_un_fichero_entero_y_desde_un_desplazamiento() {
    for server in both() {
        let content: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        fs::write(server.path("datos.bin"), &content).unwrap();
        fs::write(server.path("vacio"), b"").unwrap();
        fs::create_dir(server.path("carpeta")).unwrap();
        let vfs = connect(&server);
        assert_eq!(read_all(&vfs, "/datos.bin", 0).unwrap(), content);
        assert_eq!(server.count("REST"), 0);
        assert_eq!(read_all(&vfs, "/datos.bin", 150_000).unwrap(), &content[150_000..]);
        assert_eq!(server.count("REST 150000"), 1);
        assert_eq!(read_all(&vfs, "/datos.bin", 200_000).unwrap(), b"");
        assert_eq!(read_all(&vfs, "/vacio", 0).unwrap(), b"");
        assert_eq!(code(read_all(&vfs, "/no_esta", 0)), "not_found");
        assert_eq!(code(read_all(&vfs, "/carpeta", 0)), "io:is_a_directory");
        assert_eq!(server.count("TYPE I"), server.logins(), "siempre en modo binario");
        assert_eq!(server.logins(), 1);
    }
}

#[test]
fn soltar_una_lectura_a_medias_aborta_la_transferencia_y_la_sesion_sigue_sirviendo() {
    let server = TestServer::start(ServerTls::Off, Behavior { throttle: Some((4096, Duration::from_millis(2))), ..Behavior::default() });
    fs::write(server.path("grande.bin"), vec![9u8; 2_000_000]).unwrap();
    let vfs = connect(&server);
    let mut reader = vfs.open_read(Path::new("/grande.bin"), 0).unwrap();
    let mut first = [0u8; 1000];
    reader.read_exact(&mut first).unwrap();
    drop(reader);
    assert_eq!(server.count("ABOR"), 1);
    assert_eq!(vfs.stat(Path::new("/grande.bin")).unwrap().size, 2_000_000);
    assert_eq!(server.logins(), 1, "tras ABOR la misma sesión queda sincronizada");
}

#[test]
fn escribir_crea_trunca_anade_y_respeta_create_new() {
    for server in both() {
        let vfs = connect(&server);
        write_all(&vfs, "/nuevo.txt", b"primera version larga", WriteOptions::default()).unwrap();
        assert_eq!(fs::read(server.path("nuevo.txt")).unwrap(), b"primera version larga");
        write_all(&vfs, "/nuevo.txt", b"corta", WriteOptions::default()).unwrap();
        assert_eq!(fs::read(server.path("nuevo.txt")).unwrap(), b"corta");
        write_all(&vfs, "/nuevo.txt", b" y mas", WriteOptions { append: true, create_new: false }).unwrap();
        assert_eq!(fs::read(server.path("nuevo.txt")).unwrap(), b"corta y mas");
        assert_eq!(server.count("APPE /nuevo.txt"), 1);
        let exclusive = WriteOptions { create_new: true, append: false };
        assert_eq!(code(write_all(&vfs, "/nuevo.txt", b"x", exclusive)), "already_exists");
        assert_eq!(fs::read(server.path("nuevo.txt")).unwrap(), b"corta y mas", "no se toca lo que ya estaba");
        write_all(&vfs, "/otro.txt", b"exclusivo", exclusive).unwrap();
        assert_eq!(fs::read(server.path("otro.txt")).unwrap(), b"exclusivo");
        write_all(&vfs, "/vacio.txt", b"", WriteOptions::default()).unwrap();
        assert_eq!(fs::read(server.path("vacio.txt")).unwrap(), b"");
        assert_eq!(code(write_all(&vfs, "/no/existe/f.txt", b"x", WriteOptions::default())), "not_found");
        fs::create_dir(server.path("carpeta")).unwrap();
        assert_eq!(code(write_all(&vfs, "/carpeta", b"x", WriteOptions::default())), "io:is_a_directory");
    }
}

#[test]
fn soltar_una_escritura_sin_finish_la_abandona_y_la_sesion_sigue_sirviendo() {
    let server = plain();
    let vfs = connect(&server);
    let mut writer = vfs.open_write(Path::new("/a_medias.bin"), WriteOptions::default()).unwrap();
    writer.write_all(&[1u8; 5000]).unwrap();
    drop(writer);
    assert_eq!(server.count("ABOR"), 1);
    assert!(vfs.list(Path::new("/")).is_ok());
}

#[test]
fn crear_carpetas() {
    for server in both() {
        let vfs = connect(&server);
        assert_eq!(vfs.make_dir(Path::new("/"), "nueva carpeta").unwrap(), PathBuf::from("/nueva carpeta"));
        assert!(server.path("nueva carpeta").is_dir());
        assert_eq!(vfs.make_dir(Path::new("/nueva carpeta"), "hija").unwrap(), PathBuf::from("/nueva carpeta/hija"));
        assert_eq!(code(vfs.make_dir(Path::new("/"), "nueva carpeta")), "already_exists");
        assert_eq!(code(vfs.make_dir(Path::new("/no_existe"), "x")), "not_found");
        assert_eq!(code(vfs.make_dir(Path::new("/"), "a/b")), "invalid_name:name_separator");
        assert_eq!(code(vfs.make_dir(Path::new("/"), "..")), "invalid_name:name_reserved");
        assert_eq!(code(vfs.make_dir(Path::new("/"), "a\r\nb")), "invalid_name:name_control");
    }
}

#[test]
fn renombrar_no_pisa_un_destino_salvo_que_se_pida() {
    for server in both() {
        fs::write(server.path("a"), b"A").unwrap();
        fs::write(server.path("b"), b"B").unwrap();
        fs::create_dir(server.path("dir")).unwrap();
        let vfs = connect(&server);
        assert_eq!(code(vfs.rename(Path::new("/a"), Path::new("/b"), false)), "already_exists");
        assert_eq!((fs::read(server.path("a")).unwrap(), fs::read(server.path("b")).unwrap()), (b"A".to_vec(), b"B".to_vec()));
        assert_eq!(server.count("RNFR"), 0, "ni se intenta");
        vfs.rename(Path::new("/a"), Path::new("/dir/c"), false).unwrap();
        assert_eq!(fs::read(server.path("dir/c")).unwrap(), b"A");
        assert!(!server.path("a").exists());
        vfs.rename(Path::new("/dir/c"), Path::new("/b"), true).unwrap();
        assert_eq!(fs::read(server.path("b")).unwrap(), b"A");
        assert_eq!(code(vfs.rename(Path::new("/fantasma"), Path::new("/z"), false)), "not_found");
        assert_eq!(code(vfs.rename(Path::new("/fantasma"), Path::new("/z"), true)), "not_found");
        vfs.rename(Path::new("/dir"), Path::new("/carpeta"), false).unwrap();
        assert!(server.path("carpeta").is_dir());
    }
}

#[test]
fn renombrar_reemplazando_funciona_aunque_el_servidor_no_pise_destinos() {
    let server = TestServer::start(ServerTls::Off, Behavior { rename_refuses_existing: true, ..Behavior::default() });
    fs::write(server.path("a"), b"A").unwrap();
    fs::write(server.path("b"), b"B").unwrap();
    let vfs = connect(&server);
    vfs.rename(Path::new("/a"), Path::new("/b"), true).unwrap();
    assert_eq!(fs::read(server.path("b")).unwrap(), b"A");
    assert!(!server.path("a").exists());
}

#[test]
fn borrar_ficheros_y_carpetas_vacias() {
    for server in both() {
        fs::write(server.path("f"), b"x").unwrap();
        fs::create_dir_all(server.path("llena/sub")).unwrap();
        fs::create_dir(server.path("vacia")).unwrap();
        let vfs = connect(&server);
        assert_eq!(code(vfs.remove_dir(Path::new("/llena"))), "not_empty");
        assert_eq!(code(vfs.remove_dir(Path::new("/f"))), "not_a_directory");
        assert_eq!(code(vfs.remove_dir(Path::new("/nada"))), "not_found");
        assert_eq!(code(vfs.remove_file(Path::new("/vacia"))), "io:is_a_directory");
        assert_eq!(code(vfs.remove_file(Path::new("/nada"))), "not_found");
        assert!(server.path("f").exists() && server.path("vacia").exists() && server.path("llena/sub").exists());
        vfs.remove_file(Path::new("/f")).unwrap();
        vfs.remove_dir(Path::new("/vacia")).unwrap();
        vfs.remove_dir(Path::new("/llena/sub")).unwrap();
        vfs.remove_dir(Path::new("/llena")).unwrap();
        assert!(fs::read_dir(server.dir.path()).unwrap().next().is_none());
    }
}

#[test]
fn fijar_la_fecha_usa_mfmt_y_sin_mfmt_no_se_admite() {
    let server = plain();
    fs::write(server.path("f"), b"x").unwrap();
    let vfs = connect(&server);
    vfs.set_modified(Path::new("/f"), OLD + 789).unwrap();
    assert_eq!(server.count("MFMT 20240310123456 /f"), 1);
    assert_eq!(vfs.stat(Path::new("/f")).unwrap().modified_ms, Some(OLD), "MFMT trabaja en segundos");
    assert_eq!(code(vfs.set_modified(Path::new("/nada"), OLD)), "not_found");

    let old = TestServer::start(ServerTls::Off, limited());
    fs::write(old.path("f"), b"x").unwrap();
    let vfs = connect(&old);
    assert_eq!(code(vfs.set_modified(Path::new("/f"), OLD)), "unsupported");
    assert_eq!(old.count("MFMT"), 0);
}

#[cfg(unix)]
#[test]
fn un_enlace_se_lista_como_enlace_y_se_lee_su_destino() {
    for server in both() {
        fs::create_dir(server.path("real")).unwrap();
        fs::write(server.path("real/f.txt"), b"contenido").unwrap();
        std::os::unix::fs::symlink("real", server.path("a_carpeta")).unwrap();
        std::os::unix::fs::symlink("real/f.txt", server.path("a_fichero")).unwrap();
        let vfs = connect(&server);
        let entries = vfs.list(Path::new("/")).unwrap();
        let dir_link = find(&entries, "a_carpeta");
        assert_eq!((dir_link.kind, dir_link.links_to_dir), (EntryKind::Symlink, true));
        let file_link = find(&entries, "a_fichero");
        assert_eq!((file_link.kind, file_link.links_to_dir), (EntryKind::Symlink, false));
        assert_eq!(vfs.read_link(Path::new("/a_carpeta")).unwrap(), PathBuf::from("real"));
        assert_eq!(vfs.read_link(Path::new("/a_fichero")).unwrap(), PathBuf::from("real/f.txt"));
        assert_eq!(vfs.stat(Path::new("/a_carpeta")).unwrap().kind, EntryKind::Symlink, "stat no sigue el enlace");
        assert_eq!(code(vfs.read_link(Path::new("/real"))), "io:not_a_link");
        assert_eq!(code(vfs.read_link(Path::new("/nada"))), "not_found");
        assert_eq!(vfs.resolve_dir(Path::new("/a_carpeta")).unwrap(), PathBuf::from("/a_carpeta"));
    }
}

#[test]
fn la_suma_la_calcula_el_servidor_solo_si_lo_anuncia() {
    let server = plain();
    fs::write(server.path("f"), b"abc").unwrap();
    let vfs = connect(&server);
    let expected = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    assert_eq!(vfs.hash(Path::new("/f"), "sha256").unwrap().as_deref(), Some(expected));
    assert_eq!(vfs.hash(Path::new("/f"), "SHA-256").unwrap().as_deref(), Some(expected));
    assert_eq!(vfs.hash(Path::new("/f"), "md5").unwrap(), None);
    assert_eq!(vfs.hash(Path::new("/f"), "blake3").unwrap(), None);
    assert_eq!(code(vfs.hash(Path::new("/nada"), "sha256")), "not_found");
    assert_eq!(vfs.features().hashes, ["sha256"]);

    let old = TestServer::start(ServerTls::Off, limited());
    fs::write(old.path("f"), b"abc").unwrap();
    let vfs = connect(&old);
    assert_eq!(vfs.hash(Path::new("/f"), "sha256").unwrap(), None);
    assert_eq!(old.count("XSHA256"), 0);
}

#[test]
fn un_servidor_windows_no_distingue_mayusculas() {
    let server = TestServer::start(ServerTls::Off, Behavior { windows: true, mlsd: false, dos_list: true, ..Behavior::default() });
    fs::write(server.path("Informe Final.DOC"), b"12345678").unwrap();
    set_mtime(&server.path("Informe Final.DOC"), OLD);
    fs::create_dir(server.path("Mis Documentos")).unwrap();
    let vfs = connect(&server);
    assert!(!vfs.capabilities().case_sensitive);
    assert!(vfs.features().windows);
    let entries = vfs.list(Path::new("/")).unwrap();
    assert_eq!(names(&entries), ["Informe Final.DOC", "Mis Documentos"]);
    let doc = find(&entries, "Informe Final.DOC");
    assert_eq!((doc.kind, doc.size, doc.modified_ms), (EntryKind::File, 8, utc_ms(2024, 3, 10, 12, 34, 0)));
    assert_eq!(find(&entries, "Mis Documentos").kind, EntryKind::Dir);
    assert_eq!(vfs.stat(Path::new("/informe final.doc")).unwrap().display, "Informe Final.DOC");
}

#[test]
fn resolver_un_directorio_da_su_ruta_canonica() {
    for server in both() {
        fs::create_dir_all(server.path("a/b c")).unwrap();
        fs::write(server.path("f"), b"x").unwrap();
        let vfs = connect(&server);
        assert_eq!(vfs.resolve_dir(Path::new("/a/b c/")).unwrap(), PathBuf::from("/a/b c"));
        assert_eq!(vfs.resolve_dir(Path::new("/")).unwrap(), PathBuf::from("/"));
        assert_eq!(code(vfs.resolve_dir(Path::new("/f"))), "not_a_directory");
        assert_eq!(code(vfs.resolve_dir(Path::new("/nada"))), "not_found");
        assert_eq!(code(vfs.resolve_dir(Path::new("/a/../a"))), "invalid_name:path_parent");
    }
}

#[test]
fn la_carpeta_inicial_es_la_del_perfil_o_la_del_servidor() {
    let server = plain();
    fs::create_dir(server.path("pub")).unwrap();
    assert_eq!(connect(&server).initial_dir().unwrap(), PathBuf::from("/"));
    let mut profile = server.profile();
    profile.initial_dir = "/pub".into();
    let vfs = FtpVfs::connect(profile.clone(), fast(), FixedPassword::good()).unwrap();
    assert_eq!(vfs.initial_dir().unwrap(), PathBuf::from("/pub"));
    profile.initial_dir = "/no_existe".into();
    let vfs = FtpVfs::connect(profile, fast(), FixedPassword::good()).unwrap();
    assert_eq!(vfs.initial_dir().unwrap_err().code(), "not_found");
}

#[test]
fn un_salto_de_linea_en_un_nombre_se_rechaza_antes_de_enviar_nada() {
    let server = plain();
    fs::write(server.path("victima"), b"x").unwrap();
    let vfs = connect(&server);
    server.clear_log();
    let evil = Path::new("/a\r\nDELE victima");
    let evil_lf = Path::new("/a\nDELE victima");
    assert_eq!(code(vfs.list(evil)), "invalid_name:line_break");
    assert_eq!(code(vfs.stat(evil_lf)), "invalid_name:line_break");
    assert_eq!(code(vfs.resolve_dir(evil)), "invalid_name:line_break");
    assert_eq!(code(vfs.read_link(evil)), "invalid_name:line_break");
    assert_eq!(code(vfs.open_read(evil, 0).map(|_| ())), "invalid_name:line_break");
    assert_eq!(code(vfs.open_write(evil_lf, WriteOptions::default()).map(|_| ())), "invalid_name:line_break");
    assert_eq!(code(vfs.make_dir(Path::new("/a\rb"), "x")), "invalid_name:line_break");
    assert_eq!(code(vfs.make_dir(Path::new("/"), "x\r\nDELE victima")), "invalid_name:name_control");
    assert_eq!(code(vfs.rename(evil, Path::new("/b"), true)), "invalid_name:line_break");
    assert_eq!(code(vfs.rename(Path::new("/victima"), evil, true)), "invalid_name:line_break");
    assert_eq!(code(vfs.remove_file(evil)), "invalid_name:line_break");
    assert_eq!(code(vfs.remove_dir(evil_lf)), "invalid_name:line_break");
    assert_eq!(code(vfs.set_modified(evil, 0)), "invalid_name:line_break");
    assert_eq!(code(vfs.hash(evil, "sha256")), "invalid_name:line_break");
    assert_eq!(code(vfs.stat(Path::new("/nul\0o"))), "invalid_name:line_break");
    assert_eq!(server.log(), Vec::<String>::new(), "ninguna orden llegó al servidor");
    assert!(server.path("victima").exists());
}

#[test]
fn un_salto_de_linea_en_las_credenciales_se_rechaza() {
    let server = plain();
    let mut profile = server.profile();
    profile.user = Some("ana\r\nDELE x".into());
    let error = FtpVfs::connect(profile, fast(), FixedPassword::good()).err().unwrap();
    assert_eq!(error.code(), "invalid_profile:user");
    let evil = Arc::new(FixedPassword(Some("clave\r\nDELE x"), Default::default()));
    let error = FtpVfs::connect(server.profile(), fast(), evil).err().unwrap();
    assert_eq!(error.code(), "invalid_name:line_break");
    assert_eq!(server.count("USER") + server.count("PASS") + server.count("DELE"), 0);
}

#[test]
fn tls_es_obligatorio_salvo_permiso_explicito_para_texto_claro() {
    let server = plain();
    let mut profile = server.profile();
    profile.allow_plaintext = false;
    let error = FtpVfs::connect(profile, fast(), FixedPassword::good()).err().unwrap();
    assert_eq!(error.code(), "tls_required");
    assert_eq!(server.connections(), 0, "ni siquiera se abre la conexión");

    let mut by_default = Profile::new("p", "Por defecto", "127.0.0.1");
    by_default.port = server.addr.port();
    by_default.user = Some("ana".into());
    assert_eq!(by_default.tls, TlsMode::Explicit);
    let source = FixedPassword::good();
    let error = FtpVfs::connect(by_default, fast(), source.clone()).err().unwrap();
    assert_eq!(error.code(), "tls_unavailable", "si el servidor no ofrece TLS no se degrada a texto claro");
    assert_eq!(server.count("AUTH TLS"), 1);
    assert_eq!(server.count("USER") + server.count("PASS"), 0, "las credenciales no salen en claro");
    assert_eq!(source.1.load(Ordering::SeqCst), 0, "ni se pide la contraseña");
}

#[test]
fn las_credenciales_incorrectas_o_ausentes_dan_su_propio_error() {
    let server = plain();
    let wrong = Arc::new(FixedPassword(Some("otra"), Default::default()));
    assert_eq!(FtpVfs::connect(server.profile(), fast(), wrong).err().unwrap().code(), "auth_failed");
    let missing = Arc::new(FixedPassword(None, Default::default()));
    assert_eq!(FtpVfs::connect(server.profile(), fast(), missing).err().unwrap().code(), "password_unavailable");
    assert_eq!(server.logins(), 0);

    let mut anonymous = server.profile();
    anonymous.user = None;
    let source = Arc::new(FixedPassword(None, Default::default()));
    let vfs = FtpVfs::connect(anonymous, fast(), source.clone()).unwrap();
    assert!(vfs.list(Path::new("/")).is_ok());
    assert_eq!(server.count("USER anonymous"), 1);
    assert_eq!(source.1.load(Ordering::SeqCst), 0, "el acceso anónimo no consulta el almacén de contraseñas");
}

#[test]
fn la_contrasena_llega_al_servidor_pero_no_a_los_registros_ni_al_debug() {
    let server = plain();
    let vfs = connect(&server);
    assert_eq!(server.logins(), 1, "el servidor recibió exactamente {PASSWORD:?}");
    assert!(vfs.list(Path::new("/")).is_ok());
    let secret = crate::Secret::new(PASSWORD.to_owned());
    assert_eq!(format!("{secret:?}"), "Secret(***)");
    assert_eq!(secret.expose(), PASSWORD);
}

#[test]
fn una_conexion_de_control_caida_se_repone_sola() {
    let server = plain();
    fs::write(server.path("a"), b"x").unwrap();
    let vfs = connect(&server);
    assert_eq!(vfs.list(Path::new("/")).unwrap().len(), 1);
    server.kick();
    assert_eq!(vfs.list(Path::new("/")).unwrap().len(), 1, "transparente para quien llama");
    assert_eq!(server.logins(), 2);
    server.kick();
    assert_eq!(vfs.stat(Path::new("/a")).unwrap().size, 1);
    server.kick();
    assert_eq!(read_all(&vfs, "/a", 0).unwrap(), b"x");
    assert_eq!(server.logins(), 4);
}

#[test]
fn la_reconexion_tiene_un_numero_de_intentos_acotado() {
    let server = plain();
    let options = FtpOptions { reconnect_attempts: 3, ..fast() };
    let vfs = FtpVfs::connect(server.profile(), options, FixedPassword::good()).unwrap();
    server.set(|b| b.refuse_connections = true);
    server.kick();
    let before = server.connections();
    assert_eq!(code(vfs.list(Path::new("/"))), "network:connection_lost");
    assert_eq!(server.connections() - before, 3, "tres reconexiones y se rinde");
    server.set(|b| b.refuse_connections = false);
    assert!(vfs.list(Path::new("/")).is_ok(), "cuando el servidor vuelve, vuelve a funcionar");
}

#[test]
fn keepalive_envia_noop_y_una_sesion_parada_se_comprueba_antes_de_usarla() {
    let server = plain();
    let vfs = connect(&server);
    assert_eq!(vfs.keepalive(), 1);
    assert_eq!(server.count("NOOP"), 1);
    server.kick();
    assert_eq!(vfs.keepalive(), 0, "la sesión muerta se descarta");
    assert!(vfs.list(Path::new("/")).is_ok());

    let options = FtpOptions { keepalive: Duration::ZERO, ..fast() };
    let eager = FtpVfs::connect(server.profile(), options, FixedPassword::good()).unwrap();
    server.clear_log();
    assert!(eager.list(Path::new("/")).is_ok());
    assert_eq!(server.log().first().map(String::as_str), Some("NOOP"), "comprobación previa");
    let logins = server.logins();
    server.kick();
    assert!(eager.make_dir(Path::new("/"), "tras_caida").is_ok());
    assert_eq!(server.logins(), logins + 1);
    assert_eq!(server.count("MKD"), 1, "la orden no se envía dos veces");
}

#[test]
fn la_ip_falsa_de_pasv_se_ignora_y_se_usa_la_del_canal_de_control() {
    let server = TestServer::start(ServerTls::Off, Behavior { fake_pasv_ip: Some([10, 255, 255, 1]), ..Behavior::default() });
    fs::write(server.path("a"), b"contenido").unwrap();
    let vfs = connect(&server);
    assert_eq!(vfs.list(Path::new("/")).unwrap().len(), 1);
    assert_eq!(read_all(&vfs, "/a", 0).unwrap(), b"contenido");
    assert!(server.count("PASV") >= 2);
}

#[test]
fn un_servidor_lento_funciona_y_uno_que_no_contesta_da_timeout() {
    let server = TestServer::start(ServerTls::Off, Behavior { reply_delay: Duration::from_millis(40), ..Behavior::default() });
    fs::write(server.path("a"), b"x").unwrap();
    let options = FtpOptions { io_timeout: Duration::from_millis(600), ..fast() };
    let vfs = FtpVfs::connect(server.profile(), options, FixedPassword::good()).unwrap();
    assert_eq!(vfs.list(Path::new("/")).unwrap().len(), 1);
    server.set(|b| b.reply_delay = Duration::from_millis(1500));
    assert_eq!(code(vfs.stat(Path::new("/a"))), "network:timeout");
    server.set(|b| b.reply_delay = Duration::ZERO);
    assert_eq!(vfs.stat(Path::new("/a")).unwrap().size, 1, "la sesión colgada se sustituye por otra");
}

#[test]
fn sin_utf8_en_el_servidor_se_usa_la_codificacion_de_reserva() {
    let server = TestServer::start(ServerTls::Off, Behavior { utf8: false, latin1: true, ..Behavior::default() });
    fs::write(server.path("cañón.txt"), b"pum").unwrap();
    let mut profile = server.profile();
    profile.fallback_encoding = NameEncoding::Latin1;
    let vfs = FtpVfs::connect(profile, fast(), FixedPassword::good()).unwrap();
    assert_eq!(names(&vfs.list(Path::new("/")).unwrap()), ["cañón.txt"]);
    assert_eq!(read_all(&vfs, "/cañón.txt", 0).unwrap(), b"pum");
    vfs.make_dir(Path::new("/"), "año").unwrap();
    assert!(server.path("año").is_dir());
    assert_eq!(code(vfs.make_dir(Path::new("/"), "日本")), "invalid_name:name_encoding");
    assert_eq!(server.count("OPTS UTF8"), 0);

    let utf8 = plain();
    fs::write(utf8.path("cañón 日本.txt"), b"pum").unwrap();
    let vfs = connect(&utf8);
    assert_eq!(names(&vfs.list(Path::new("/")).unwrap()), ["cañón 日本.txt"]);
    assert_eq!(read_all(&vfs, "/cañón 日本.txt", 0).unwrap(), b"pum");
    assert_eq!(utf8.count("OPTS UTF8 ON"), 1);
}

#[test]
fn las_transferencias_simultaneas_usan_conexiones_distintas_hasta_el_tope() {
    let server = plain();
    fs::write(server.path("a"), vec![1u8; 300_000]).unwrap();
    fs::write(server.path("b"), vec![2u8; 300_000]).unwrap();
    let vfs = connect(&server);
    let mut first = vfs.open_read(Path::new("/a"), 0).unwrap();
    let mut second = vfs.open_read(Path::new("/b"), 0).unwrap();
    assert_eq!(server.logins(), 2, "dos lecturas abiertas, dos conexiones de control");
    let (mut a, mut b) = (Vec::new(), Vec::new());
    second.read_to_end(&mut b).unwrap();
    first.read_to_end(&mut a).unwrap();
    assert_eq!((a, b), (vec![1u8; 300_000], vec![2u8; 300_000]));
    assert!(vfs.list(Path::new("/")).is_ok());
    assert_eq!(server.logins(), 2, "las sesiones se reutilizan");

    let options = FtpOptions { max_connections: 1, io_timeout: Duration::from_millis(300), ..fast() };
    let single = FtpVfs::connect(server.profile(), options, FixedPassword::good()).unwrap();
    let held = single.open_read(Path::new("/a"), 0).unwrap();
    assert_eq!(code(single.stat(Path::new("/b"))), "network:busy", "con una sola conexión, las demás operaciones esperan");
    let clone = single.clone_connection().unwrap();
    assert_eq!(clone.stat(Path::new("/b")).unwrap().size, 300_000, "un proveedor clonado tiene su propia conexión");
    drop(held);
    assert_eq!(single.stat(Path::new("/b")).unwrap().size, 300_000);
}

#[test]
fn el_modo_activo_funciona_en_local() {
    let server = plain();
    fs::write(server.path("a"), b"activo").unwrap();
    let mut profile = server.profile();
    profile.data_mode = DataMode::Active;
    let vfs = FtpVfs::connect(profile, fast(), FixedPassword::good()).unwrap();
    assert_eq!(names(&vfs.list(Path::new("/")).unwrap()), ["a"]);
    assert_eq!(read_all(&vfs, "/a", 0).unwrap(), b"activo");
    write_all(&vfs, "/b", b"subido en activo", WriteOptions::default()).unwrap();
    assert_eq!(fs::read(server.path("b")).unwrap(), b"subido en activo");
    assert!(server.count("PORT") >= 3);
    assert_eq!(server.count("PASV") + server.count("EPSV"), 0);
}

#[test]
fn desconectar_cierra_las_sesiones_y_la_siguiente_operacion_vuelve_a_conectar() {
    let server = plain();
    let vfs = connect(&server);
    vfs.disconnect();
    assert_eq!(server.count("QUIT"), 1);
    assert!(vfs.list(Path::new("/")).is_ok());
    assert_eq!(server.logins(), 2);
}
