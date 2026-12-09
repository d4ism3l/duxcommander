//! Pruebas de FTPS contra el servidor de pruebas con certificados generados al vuelo.

use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::AtomicBool;

use dux_vfs::{Vfs, WriteOptions};

use crate::testserver::{Behavior, FixedPassword, ServerTls, TestServer};
use crate::tests::{fast, names};
use crate::{FtpOptions, FtpVfs, TransferOptions, certificate_fingerprint, download, upload};

fn pinned(server: &TestServer) -> FtpVfs {
    let mut profile = server.profile();
    profile.pinned_fingerprint = Some(certificate_fingerprint(&server.cert_der));
    FtpVfs::connect(profile, fast(), FixedPassword::good()).unwrap()
}

fn exercise(server: &TestServer, vfs: &FtpVfs) {
    let content: Vec<u8> = (0..150_000u32).map(|i| (i % 253) as u8).collect();
    fs::write(server.path("datos.bin"), &content).unwrap();
    assert_eq!(names(&vfs.list(Path::new("/")).unwrap()), ["datos.bin"]);
    let mut read = Vec::new();
    vfs.open_read(Path::new("/datos.bin"), 100_000).unwrap().read_to_end(&mut read).unwrap();
    assert_eq!(read, &content[100_000..]);
    let mut writer = vfs.open_write(Path::new("/subido.bin"), WriteOptions::default()).unwrap();
    writer.write_all(&content).unwrap();
    writer.finish().unwrap();
    assert_eq!(fs::read(server.path("subido.bin")).unwrap(), content);
    vfs.open_write(Path::new("/vacio"), WriteOptions::default()).unwrap().finish().unwrap();
    assert_eq!(fs::read(server.path("vacio")).unwrap(), b"");
    vfs.rename(Path::new("/vacio"), Path::new("/renombrado"), false).unwrap();
    vfs.remove_file(Path::new("/renombrado")).unwrap();

    let local = tempfile::tempdir().unwrap();
    let cancel = AtomicBool::new(false);
    let summary = download(vfs, &["/datos.bin".into()], local.path(), &TransferOptions::default(), &cancel, &mut |_| {}).unwrap();
    assert_eq!(summary.files_transferred, 1);
    assert_eq!(fs::read(local.path().join("datos.bin")).unwrap(), content);
    fs::write(local.path().join("local.txt"), b"de vuelta").unwrap();
    let summary = upload(vfs, &[local.path().join("local.txt")], Path::new("/"), &TransferOptions::default(), &cancel, &mut |_| {}).unwrap();
    assert_eq!((summary.files_transferred, summary.failed.len()), (1, 0));
    assert_eq!(fs::read(server.path("local.txt")).unwrap(), b"de vuelta");
}

#[test]
fn un_certificado_no_confiable_es_un_error_que_lleva_su_huella() {
    let server = TestServer::start(ServerTls::Explicit, Behavior::default());
    let error = FtpVfs::connect(server.profile(), fast(), FixedPassword::good()).err().unwrap();
    let fingerprint = certificate_fingerprint(&server.cert_der);
    assert_eq!(fingerprint.len(), 64);
    assert_eq!(error.code(), format!("tls_untrusted:{fingerprint}"));
    assert_eq!(server.count("USER") + server.count("PASS"), 0, "no se envían credenciales a un servidor sin verificar");
    assert_eq!(server.logins(), 0);
}

#[test]
fn fijar_la_huella_permite_conectar_por_ftps_explicito_y_todo_va_cifrado() {
    let server = TestServer::start(ServerTls::Explicit, Behavior::default());
    let vfs = pinned(&server);
    let log = server.log();
    let position = |verb: &str| log.iter().position(|line| line.starts_with(verb)).unwrap_or_else(|| panic!("falta {verb}: {log:?}"));
    assert!(position("AUTH TLS") < position("USER"), "TLS antes de identificarse");
    assert!(position("PROT P") < position("USER"), "canal de datos protegido");
    exercise(&server, &vfs);
}

#[test]
fn una_huella_fijada_que_no_coincide_se_rechaza_con_la_huella_real() {
    let server = TestServer::start(ServerTls::Explicit, Behavior::default());
    let mut profile = server.profile();
    profile.pinned_fingerprint = Some("00".repeat(32));
    let error = FtpVfs::connect(profile, fast(), FixedPassword::good()).err().unwrap();
    assert_eq!(error.code(), format!("tls_pin_mismatch:{}", certificate_fingerprint(&server.cert_der)));
    assert_eq!(server.count("USER"), 0);
}

#[test]
fn la_huella_fijada_admite_mayusculas_y_dos_puntos() {
    let server = TestServer::start(ServerTls::Explicit, Behavior::default());
    let hex = certificate_fingerprint(&server.cert_der).to_uppercase();
    let colons: Vec<&str> = (0..32).map(|i| &hex[i * 2..i * 2 + 2]).collect();
    let mut profile = server.profile();
    profile.pinned_fingerprint = Some(colons.join(":"));
    let vfs = FtpVfs::connect(profile, fast(), FixedPassword::good()).unwrap();
    assert!(vfs.list(Path::new("/")).is_ok());
}

#[test]
fn un_certificado_firmado_por_una_raiz_de_confianza_valida_sin_fijar_nada() {
    let server = TestServer::start_with(ServerTls::Explicit, Behavior::default(), true);
    let untrusted = FtpVfs::connect(server.profile(), fast(), FixedPassword::good()).err().unwrap();
    assert_eq!(untrusted.code(), format!("tls_untrusted:{}", certificate_fingerprint(&server.cert_der)));

    let options = FtpOptions { extra_roots: vec![server.ca_der.clone().unwrap()], ..fast() };
    let vfs = FtpVfs::connect(server.profile(), options.clone(), FixedPassword::good()).unwrap();
    exercise(&server, &vfs);

    let mut by_name = server.profile();
    by_name.host = "localhost".into();
    assert!(FtpVfs::connect(by_name, options.clone(), FixedPassword::good()).is_ok());

    let bad_root = FtpOptions { extra_roots: vec![vec![1, 2, 3]], ..fast() };
    let error = FtpVfs::connect(server.profile(), bad_root, FixedPassword::good()).err().unwrap();
    assert_eq!(error.code(), "invalid_profile:extra_root");
}

#[test]
fn ftps_implicito_funciona_con_la_huella_fijada() {
    let server = TestServer::start(ServerTls::Implicit, Behavior::default());
    let error = FtpVfs::connect(server.profile(), fast(), FixedPassword::good()).err().unwrap();
    assert_eq!(error.code(), format!("tls_untrusted:{}", certificate_fingerprint(&server.cert_der)));
    let vfs = pinned(&server);
    assert_eq!(server.count("AUTH"), 0, "en implícito no hay AUTH: TLS desde el primer byte");
    assert_eq!(server.count("PROT P"), 1);
    exercise(&server, &vfs);
}

#[test]
fn ftps_tambien_funciona_con_un_servidor_sin_mlsd_y_se_repone_de_una_caida() {
    let server = TestServer::start(ServerTls::Explicit, crate::tests::limited());
    let vfs = pinned(&server);
    exercise(&server, &vfs);
    server.kick();
    assert!(vfs.list(Path::new("/")).is_ok());
    assert_eq!(server.count("AUTH TLS"), 2, "la reconexión vuelve a negociar TLS");
}

#[test]
fn hablar_tls_con_un_servidor_que_no_lo_es_falla_sin_colgarse() {
    let server = crate::tests::plain();
    let mut profile = server.profile();
    profile.tls = crate::TlsMode::Implicit;
    profile.allow_plaintext = false;
    let options = FtpOptions { io_timeout: std::time::Duration::from_millis(800), ..fast() };
    let error = FtpVfs::connect(profile, options, FixedPassword::good()).err().unwrap();
    assert!(matches!(error.code().as_str(), "tls_failed" | "network:timeout"), "{}", error.code());
    assert_eq!(server.logins(), 0);
}
