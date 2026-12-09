//! Servidor FTP mínimo para las pruebas: hilos y `TcpListener` en 127.0.0.1 sobre un
//! directorio temporal, con TLS opcional y modos para imitar servidores limitados o averiados.

use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::{ServerConnection, StreamOwned};
use sha2::{Digest, Sha256};

use crate::encoding::NameEncoding;
use crate::profile::{Profile, TlsMode};
use crate::secret::{PasswordSource, Secret};
use crate::time::{civil_parts, format_timeval, now_ms, parse_timeval, system_ms, system_time};

pub(crate) const USER: &str = "ana";
pub(crate) const PASSWORD: &str = "s3creto y más";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ServerTls {
    Off,
    Explicit,
    Implicit,
}

/// Cómo se comporta el servidor; se puede cambiar en marcha con `TestServer::set`.
#[derive(Debug, Clone)]
pub(crate) struct Behavior {
    pub(crate) mlsd: bool,
    pub(crate) mfmt: bool,
    pub(crate) mdtm: bool,
    pub(crate) size: bool,
    pub(crate) rest: bool,
    pub(crate) utf8: bool,
    pub(crate) xsha256: bool,
    pub(crate) windows: bool,
    /// LIST en formato MS-DOS en vez de Unix.
    pub(crate) dos_list: bool,
    /// Dirección que se anuncia en PASV en lugar de la real.
    pub(crate) fake_pasv_ip: Option<[u8; 4]>,
    pub(crate) reply_delay: Duration,
    /// Corta de golpe los canales de datos y de control tras tantos bytes de la siguiente
    /// transferencia (una sola vez).
    pub(crate) cut_after: Option<u64>,
    /// Tamaño de bloque y pausa entre bloques de una transferencia.
    pub(crate) throttle: Option<(usize, Duration)>,
    /// Tras un ABOR envía una respuesta de más, como hacen algunos servidores.
    pub(crate) sloppy_abort: bool,
    /// RNTO falla si el destino existe (como IIS).
    pub(crate) rename_refuses_existing: bool,
    /// Cierra toda conexión nueva sin saludar.
    pub(crate) refuse_connections: bool,
    /// Los nombres viajan en Latin-1 en vez de UTF-8.
    pub(crate) latin1: bool,
}

impl Default for Behavior {
    fn default() -> Self {
        Behavior {
            mlsd: true,
            mfmt: true,
            mdtm: true,
            size: true,
            rest: true,
            utf8: true,
            xsha256: true,
            windows: false,
            dos_list: false,
            fake_pasv_ip: None,
            reply_delay: Duration::ZERO,
            cut_after: None,
            throttle: None,
            sloppy_abort: false,
            rename_refuses_existing: false,
            refuse_connections: false,
            latin1: false,
        }
    }
}

struct State {
    root: PathBuf,
    behavior: Mutex<Behavior>,
    log: Mutex<Vec<String>>,
    controls: Mutex<Vec<TcpStream>>,
    logins: AtomicUsize,
    connections: AtomicUsize,
    tls: ServerTls,
    tls_config: Option<Arc<rustls::ServerConfig>>,
    stop: AtomicBool,
}

pub(crate) struct TestServer {
    pub(crate) addr: SocketAddr,
    pub(crate) dir: tempfile::TempDir,
    /// Certificado que presenta el servidor, en DER.
    pub(crate) cert_der: Vec<u8>,
    /// Certificado de la autoridad que lo firma, si se pidió una.
    pub(crate) ca_der: Option<Vec<u8>>,
    state: Arc<State>,
}

/// Contraseña fija para las pruebas, que cuenta cuántas veces se pide.
pub(crate) struct FixedPassword(pub(crate) Option<&'static str>, pub(crate) AtomicUsize);

impl FixedPassword {
    pub(crate) fn good() -> Arc<FixedPassword> {
        Arc::new(FixedPassword(Some(PASSWORD), AtomicUsize::new(0)))
    }
}

impl PasswordSource for FixedPassword {
    fn password(&self, _profile: &Profile) -> Option<Secret> {
        self.1.fetch_add(1, Ordering::SeqCst);
        self.0.map(|p| Secret::new(p.to_owned()))
    }
}

fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    #[allow(deprecated)]
    Arc::new(rustls::crypto::ring::default_provider())
}

impl TestServer {
    pub(crate) fn start(tls: ServerTls, behavior: Behavior) -> TestServer {
        Self::start_with(tls, behavior, false)
    }

    /// Con `with_ca`, el certificado del servidor lo firma una autoridad propia (`ca_der`); si
    /// no, es autofirmado.
    pub(crate) fn start_with(tls: ServerTls, behavior: Behavior, with_ca: bool) -> TestServer {
        let names = vec!["localhost".to_owned(), "127.0.0.1".to_owned()];
        let key = rcgen::KeyPair::generate().unwrap();
        let params = rcgen::CertificateParams::new(names).unwrap();
        let (cert, ca_der) = if with_ca {
            let ca_key = rcgen::KeyPair::generate().unwrap();
            let mut ca_params = rcgen::CertificateParams::new(Vec::<String>::new()).unwrap();
            ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
            ca_params.key_usages = vec![rcgen::KeyUsagePurpose::KeyCertSign, rcgen::KeyUsagePurpose::DigitalSignature];
            let ca_cert = ca_params.self_signed(&ca_key).unwrap();
            let issuer = rcgen::Issuer::new(ca_params, ca_key);
            (params.signed_by(&key, &issuer).unwrap(), Some(ca_cert.der().to_vec()))
        } else {
            (params.self_signed(&key).unwrap(), None)
        };
        let cert_der = cert.der().to_vec();
        let tls_config = (tls != ServerTls::Off).then(|| {
            let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der()));
            let config = rustls::ServerConfig::builder_with_provider(provider())
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(vec![CertificateDer::from(cert_der.clone())], key)
                .unwrap();
            Arc::new(config)
        });
        let dir = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let state = Arc::new(State {
            root: dir.path().to_owned(),
            behavior: Mutex::new(behavior),
            log: Mutex::new(Vec::new()),
            controls: Mutex::new(Vec::new()),
            logins: AtomicUsize::new(0),
            connections: AtomicUsize::new(0),
            tls,
            tls_config,
            stop: AtomicBool::new(false),
        });
        let accept_state = Arc::clone(&state);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                if accept_state.stop.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(stream) = stream else { continue };
                accept_state.connections.fetch_add(1, Ordering::SeqCst);
                if accept_state.behavior.lock().unwrap().refuse_connections {
                    continue;
                }
                let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
                let _ = stream.set_nodelay(true);
                if let Ok(copy) = stream.try_clone() {
                    accept_state.controls.lock().unwrap().push(copy);
                }
                let state = Arc::clone(&accept_state);
                std::thread::spawn(move || Client::new(state, stream).serve());
            }
        });
        TestServer { addr, dir, cert_der, ca_der, state }
    }

    /// Perfil que conecta con este servidor con el usuario de prueba.
    pub(crate) fn profile(&self) -> Profile {
        let mut profile = Profile::new("prueba", "Servidor de prueba", "127.0.0.1");
        profile.port = self.addr.port();
        profile.user = Some(USER.to_owned());
        profile.tls = match self.state.tls {
            ServerTls::Off => TlsMode::None,
            ServerTls::Explicit => TlsMode::Explicit,
            ServerTls::Implicit => TlsMode::Implicit,
        };
        profile.allow_plaintext = self.state.tls == ServerTls::Off;
        profile.encoding = NameEncoding::Auto;
        profile
    }

    pub(crate) fn set(&self, change: impl FnOnce(&mut Behavior)) {
        change(&mut self.state.behavior.lock().unwrap());
    }

    pub(crate) fn path(&self, relative: &str) -> PathBuf {
        self.dir.path().join(relative)
    }

    /// Órdenes recibidas, en orden (`VERBO argumento`; la contraseña no se guarda).
    pub(crate) fn log(&self) -> Vec<String> {
        self.state.log.lock().unwrap().clone()
    }

    pub(crate) fn clear_log(&self) {
        self.state.log.lock().unwrap().clear();
    }

    /// Cuántas órdenes recibidas empiezan por `prefix`.
    pub(crate) fn count(&self, prefix: &str) -> usize {
        self.log().iter().filter(|line| line.starts_with(prefix)).count()
    }

    pub(crate) fn logins(&self) -> usize {
        self.state.logins.load(Ordering::SeqCst)
    }

    pub(crate) fn connections(&self) -> usize {
        self.state.connections.load(Ordering::SeqCst)
    }

    /// Cierra de golpe todas las conexiones de control, como un servidor que expulsa por
    /// inactividad o que se reinicia.
    pub(crate) fn kick(&self) {
        for control in self.state.controls.lock().unwrap().drain(..) {
            let _ = control.shutdown(Shutdown::Both);
        }
        std::thread::sleep(Duration::from_millis(30));
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.state.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.addr);
        for control in self.state.controls.lock().unwrap().drain(..) {
            let _ = control.shutdown(Shutdown::Both);
        }
    }
}

enum Conn {
    Plain(TcpStream),
    Tls(Box<StreamOwned<ServerConnection, TcpStream>>),
}

impl Conn {
    fn tcp(&self) -> &TcpStream {
        match self {
            Conn::Plain(stream) => stream,
            Conn::Tls(stream) => &stream.sock,
        }
    }

    fn secure(config: &Arc<rustls::ServerConfig>, tcp: TcpStream, handshake_now: bool) -> Option<Conn> {
        let mut stream = StreamOwned::new(ServerConnection::new(Arc::clone(config)).ok()?, tcp);
        while handshake_now && stream.conn.is_handshaking() {
            stream.conn.complete_io(&mut stream.sock).ok()?;
        }
        Some(Conn::Tls(Box::new(stream)))
    }

    /// Cierre ordenado: en TLS avisa con `close_notify` antes de cerrar.
    fn close(self) {
        match self {
            Conn::Plain(stream) => {
                let _ = stream.shutdown(Shutdown::Write);
            }
            Conn::Tls(mut stream) => {
                stream.conn.send_close_notify();
                while stream.conn.wants_write() {
                    if stream.conn.write_tls(&mut stream.sock).is_err() {
                        break;
                    }
                }
                let _ = stream.sock.shutdown(Shutdown::Write);
            }
        }
    }

    /// Cierre brusco, sin despedirse.
    fn kill(&self) {
        let _ = self.tcp().shutdown(Shutdown::Both);
    }
}

impl Read for Conn {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Conn::Plain(stream) => stream.read(buf),
            Conn::Tls(stream) => stream.read(buf),
        }
    }
}

impl Write for Conn {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Conn::Plain(stream) => stream.write(buf),
            Conn::Tls(stream) => stream.write(buf),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Conn::Plain(stream) => stream.flush(),
            Conn::Tls(stream) => stream.flush(),
        }
    }
}

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

struct Client {
    state: Arc<State>,
    control: Option<Conn>,
    cwd: String,
    user: String,
    logged: bool,
    protect: bool,
    passive: Option<TcpListener>,
    active: Option<SocketAddr>,
    rest: u64,
    rename_from: Option<PathBuf>,
}

impl Client {
    fn new(state: Arc<State>, stream: TcpStream) -> Client {
        let control = match (state.tls, &state.tls_config) {
            (ServerTls::Implicit, Some(config)) => Conn::secure(config, stream, false),
            _ => Some(Conn::Plain(stream)),
        };
        Client { state, control, cwd: "/".into(), user: String::new(), logged: false, protect: false, passive: None, active: None, rest: 0, rename_from: None }
    }

    fn behavior(&self) -> Behavior {
        self.state.behavior.lock().unwrap().clone()
    }

    fn decode(&self, bytes: &[u8]) -> String {
        if self.behavior().latin1 { bytes.iter().map(|b| char::from(*b)).collect() } else { String::from_utf8_lossy(bytes).into_owned() }
    }

    fn encode(&self, text: &str) -> Vec<u8> {
        if self.behavior().latin1 { text.chars().map(|c| u8::try_from(u32::from(c)).unwrap_or(b'?')).collect() } else { text.as_bytes().to_vec() }
    }

    fn reply(&mut self, text: &str) -> bool {
        let mut line = self.encode(text);
        line.extend_from_slice(b"\r\n");
        match self.control.as_mut() {
            Some(control) => control.write_all(&line).and_then(|()| control.flush()).is_ok(),
            None => false,
        }
    }

    fn read_line(&mut self) -> Option<String> {
        let mut line = Vec::new();
        let mut byte = [0u8; 1];
        loop {
            match self.control.as_mut()?.read(&mut byte) {
                Ok(1) if byte[0] == b'\n' => break,
                Ok(1) => line.push(byte[0]),
                _ => return None,
            }
        }
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        let text = self.decode(&line);
        let logged = if text.to_uppercase().starts_with("PASS ") { "PASS ***".to_owned() } else { text.clone() };
        self.state.log.lock().unwrap().push(logged);
        Some(text)
    }

    /// `true` si el cliente ha enviado algo por el canal de control (un ABOR a media transferencia).
    fn control_pending(&self) -> bool {
        let Some(control) = self.control.as_ref() else { return false };
        let tcp = control.tcp();
        let _ = tcp.set_nonblocking(true);
        let pending = matches!(tcp.peek(&mut [0u8; 1]), Ok(n) if n > 0);
        let _ = tcp.set_nonblocking(false);
        pending
    }

    fn serve(mut self) {
        if !self.reply("220 Servidor de prueba de DuxCommander") {
            return;
        }
        while let Some(line) = self.read_line() {
            let (verb, argument) = match line.split_once(' ') {
                Some((verb, argument)) => (verb.to_uppercase(), argument.to_owned()),
                None => (line.to_uppercase(), String::new()),
            };
            let delay = self.behavior().reply_delay;
            if !delay.is_zero() {
                std::thread::sleep(delay);
            }
            if !self.handle(&verb, &argument) {
                break;
            }
        }
        if let Some(control) = self.control.take() {
            control.kill();
        }
    }

    /// Ruta real de un argumento del cliente, sin dejarle salir del directorio de pruebas.
    fn resolve(&self, argument: &str) -> (String, PathBuf) {
        let full = if argument.starts_with('/') { argument.to_owned() } else { format!("{}/{}", self.cwd, argument) };
        let mut parts: Vec<&str> = Vec::new();
        for part in full.split('/') {
            match part {
                "" | "." => {}
                ".." => {
                    parts.pop();
                }
                other => parts.push(other),
            }
        }
        let real = parts.iter().fold(self.state.root.clone(), |path, part| path.join(part));
        (format!("/{}", parts.join("/")), real)
    }

    fn handle(&mut self, verb: &str, argument: &str) -> bool {
        let b = self.behavior();
        match verb {
            "QUIT" => {
                self.reply("221 Hasta luego.");
                return false;
            }
            "AUTH" => {
                let config = self.state.tls_config.clone().filter(|_| self.state.tls == ServerTls::Explicit);
                let Some(config) = config else { return self.reply("502 AUTH no disponible.") };
                if !self.reply("234 Proceda con la negociación TLS.") {
                    return false;
                }
                let Some(Conn::Plain(tcp)) = self.control.take() else { return false };
                self.control = Conn::secure(&config, tcp, false);
                return self.control.is_some();
            }
            "PBSZ" => return self.reply("200 PBSZ=0"),
            "PROT" => {
                self.protect = argument.eq_ignore_ascii_case("P");
                return self.reply("200 Nivel de protección fijado.");
            }
            "FEAT" => {
                let mut text = String::from("211-Extensiones:\r\n");
                for (on, feature) in [
                    (b.mdtm, " MDTM"),
                    (b.rest, " REST STREAM"),
                    (b.size, " SIZE"),
                    (b.mlsd, " MLST type*;size*;modify*;"),
                    (b.mfmt, " MFMT"),
                    (b.utf8, " UTF8"),
                    (b.xsha256, " XSHA256"),
                    (self.state.tls == ServerTls::Explicit, " AUTH TLS"),
                ] {
                    if on {
                        text.push_str(feature);
                        text.push_str("\r\n");
                    }
                }
                text.push_str("211 Fin");
                return self.reply(&text);
            }
            "USER" => {
                if self.state.tls == ServerTls::Explicit && !matches!(self.control, Some(Conn::Tls(_))) {
                    return self.reply("530 Este servidor exige TLS.");
                }
                self.user = argument.to_owned();
                return self.reply("331 Hace falta contraseña.");
            }
            "PASS" => {
                self.logged = self.user == "anonymous" || (self.user == USER && argument == PASSWORD);
                if self.logged {
                    self.state.logins.fetch_add(1, Ordering::SeqCst);
                    return self.reply("230 Sesión iniciada.");
                }
                return self.reply("530 Login incorrect.");
            }
            _ if !self.logged => return self.reply("530 Please login with USER and PASS."),
            _ => {}
        }
        match verb {
            "SYST" => self.reply(if b.windows { "215 Windows_NT" } else { "215 UNIX Type: L8" }),
            "OPTS" | "TYPE" | "NOOP" | "MODE" | "STRU" => self.reply("200 De acuerdo."),
            "PWD" => {
                let cwd = self.cwd.clone();
                self.reply(&format!("257 \"{cwd}\" es el directorio actual"))
            }
            "CWD" => {
                let (virtual_path, real) = self.resolve(argument);
                if real.is_dir() {
                    self.cwd = virtual_path;
                    self.reply("250 Directory successfully changed.")
                } else {
                    self.reply("550 Failed to change directory.")
                }
            }
            "PASV" | "EPSV" => {
                let listener = TcpListener::bind("127.0.0.1:0").unwrap();
                let port = listener.local_addr().unwrap().port();
                self.passive = Some(listener);
                self.active = None;
                if verb == "EPSV" {
                    return self.reply(&format!("229 Entering Extended Passive Mode (|||{port}|)"));
                }
                let ip = b.fake_pasv_ip.unwrap_or([127, 0, 0, 1]);
                self.reply(&format!("227 Entering Passive Mode ({},{},{},{},{},{}).", ip[0], ip[1], ip[2], ip[3], port / 256, port % 256))
            }
            "PORT" => {
                let numbers: Vec<u16> = argument.split(',').filter_map(|n| n.trim().parse().ok()).collect();
                if numbers.len() != 6 {
                    return self.reply("501 PORT mal formado.");
                }
                let ip = std::net::Ipv4Addr::new(numbers[0] as u8, numbers[1] as u8, numbers[2] as u8, numbers[3] as u8);
                self.active = Some(SocketAddr::new(ip.into(), numbers[4] * 256 + numbers[5]));
                self.passive = None;
                self.reply("200 PORT aceptado.")
            }
            "REST" if b.rest => {
                self.rest = argument.parse().unwrap_or(0);
                self.reply("350 Restart position accepted.")
            }
            "MLSD" if b.mlsd => self.send_listing(argument, true),
            "LIST" => self.send_listing(if argument.starts_with('-') { "" } else { argument }, false),
            "MLST" if b.mlsd => {
                let (virtual_path, real) = self.resolve(argument);
                match self.mlsx_facts(&real) {
                    Some(facts) => self.reply(&format!("250-Hechos de {virtual_path}\r\n {facts} {virtual_path}\r\n250 Fin")),
                    None => self.reply("550 Could not get file info."),
                }
            }
            "RETR" => self.retrieve(argument),
            "STOR" => self.store(argument, false),
            "APPE" => self.store(argument, true),
            "MKD" => {
                let (virtual_path, real) = self.resolve(argument);
                match fs::create_dir(&real) {
                    Ok(()) => self.reply(&format!("257 \"{virtual_path}\" created")),
                    Err(_) => self.reply("550 Create directory operation failed."),
                }
            }
            "RMD" => {
                let (_, real) = self.resolve(argument);
                let removed = fs::symlink_metadata(&real).is_ok_and(|m| m.is_dir()) && fs::remove_dir(&real).is_ok();
                self.reply(if removed { "250 Remove directory operation successful." } else { "550 Remove directory operation failed." })
            }
            "DELE" => {
                let (_, real) = self.resolve(argument);
                let removed = fs::symlink_metadata(&real).is_ok_and(|m| !m.is_dir()) && fs::remove_file(&real).is_ok();
                self.reply(if removed { "250 Delete operation successful." } else { "550 Delete operation failed." })
            }
            "RNFR" => {
                let (_, real) = self.resolve(argument);
                if fs::symlink_metadata(&real).is_ok() {
                    self.rename_from = Some(real);
                    self.reply("350 Ready for RNTO.")
                } else {
                    self.reply("550 RNFR command failed.")
                }
            }
            "RNTO" => {
                let (_, real) = self.resolve(argument);
                let Some(from) = self.rename_from.take() else { return self.reply("503 RNFR required first.") };
                let refused = b.rename_refuses_existing && fs::symlink_metadata(&real).is_ok();
                let renamed = !refused && fs::rename(&from, &real).is_ok();
                self.reply(if renamed { "250 Rename successful." } else { "550 Rename failed." })
            }
            "MDTM" if b.mdtm => {
                let (_, real) = self.resolve(argument);
                let stamp = fs::metadata(&real).ok().filter(|m| m.is_file()).and_then(|m| m.modified().ok()).and_then(system_ms).and_then(format_timeval);
                match stamp {
                    Some(stamp) => self.reply(&format!("213 {stamp}")),
                    None => self.reply("550 Could not get file modification time."),
                }
            }
            "MFMT" if b.mfmt => {
                let Some((stamp, path)) = argument.split_once(' ') else { return self.reply("501 MFMT mal formado.") };
                let (virtual_path, real) = self.resolve(path);
                let done = parse_timeval(stamp)
                    .and_then(|ms| fs::File::options().write(true).open(&real).ok().map(|file| file.set_modified(system_time(ms)).is_ok()))
                    .unwrap_or(false);
                if done { self.reply(&format!("213 Modify={stamp}; {virtual_path}")) } else { self.reply("550 Could not set file modification time.") }
            }
            "SIZE" if b.size => {
                let (_, real) = self.resolve(argument);
                match fs::metadata(&real).ok().filter(|m| m.is_file()) {
                    Some(meta) => self.reply(&format!("213 {}", meta.len())),
                    None => self.reply("550 Could not get file size."),
                }
            }
            "XSHA256" if b.xsha256 => {
                let (_, real) = self.resolve(argument);
                match fs::read(&real) {
                    Ok(bytes) => {
                        let hex: String = Sha256::digest(&bytes).iter().map(|byte| format!("{byte:02X}")).collect();
                        self.reply(&format!("250 {hex}"))
                    }
                    Err(_) => self.reply("550 Failed to open file."),
                }
            }
            "ABOR" => self.reply("226 No transfer to abort."),
            _ => self.reply("500 Unknown command."),
        }
    }

    fn mlsx_facts(&self, real: &std::path::Path) -> Option<String> {
        let meta = fs::symlink_metadata(real).ok()?;
        let stamp = meta.modified().ok().and_then(system_ms).and_then(format_timeval).unwrap_or_default();
        Some(if meta.file_type().is_symlink() {
            let target = fs::read_link(real).ok()?;
            format!("type=OS.unix=slink:{};modify={stamp};", target.display())
        } else if meta.is_dir() {
            format!("type=dir;modify={stamp};perm=el;")
        } else {
            let perm = if meta.permissions().readonly() { "r" } else { "adfrw" };
            format!("type=file;size={};modify={stamp};perm={perm};", meta.len())
        })
    }

    fn list_line(&self, name: &str, real: &std::path::Path, dos: bool) -> Option<String> {
        let meta = fs::symlink_metadata(real).ok()?;
        let ms = meta.modified().ok().and_then(system_ms).unwrap_or(0);
        let (year, month, day, hour, minute, _) = civil_parts(ms);
        if dos {
            let (half, hour12) = (if hour >= 12 { "PM" } else { "AM" }, if hour % 12 == 0 { 12 } else { hour % 12 });
            let what = if meta.is_dir() { "<DIR>".to_owned() } else { meta.len().to_string() };
            return Some(format!("{month:02}-{day:02}-{:02}  {hour12:02}:{minute:02}{half} {what:>20} {name}", year % 100));
        }
        let recent = ms <= now_ms() && now_ms() - ms < 180 * 86_400_000;
        let when = if recent { format!("{hour:02}:{minute:02}") } else { format!("{year:>5}") };
        let date = format!("{} {day:>2} {when}", MONTHS[month as usize - 1]);
        Some(if meta.file_type().is_symlink() {
            let target = fs::read_link(real).ok()?;
            format!("lrwxrwxrwx    1 ftp      ftp      {:>10} {date} {name} -> {}", 0, target.display())
        } else if meta.is_dir() {
            format!("drwxr-xr-x    2 ftp      ftp      {:>10} {date} {name}", 4096)
        } else {
            let perms = if meta.permissions().readonly() { "-r--r--r--" } else { "-rw-r--r--" };
            format!("{perms}    1 ftp      ftp      {:>10} {date} {name}", meta.len())
        })
    }

    fn open_data(&mut self) -> Option<Conn> {
        let tcp = if let Some(listener) = self.passive.take() {
            listener.set_nonblocking(true).ok()?;
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline => std::thread::sleep(Duration::from_millis(2)),
                    Err(_) => return None,
                }
            }
        } else {
            TcpStream::connect_timeout(&self.active.take()?, Duration::from_secs(5)).ok()?
        };
        tcp.set_nonblocking(false).ok()?;
        let _ = tcp.set_read_timeout(Some(Duration::from_secs(10)));
        let _ = tcp.set_nodelay(true);
        match self.state.tls_config.as_ref().filter(|_| self.protect) {
            Some(config) => Conn::secure(config, tcp, true),
            None => Some(Conn::Plain(tcp)),
        }
    }

    fn send_listing(&mut self, argument: &str, machine: bool) -> bool {
        let (_, real) = self.resolve(argument);
        let Ok(reader) = fs::read_dir(&real) else {
            self.passive = None;
            return self.reply("550 Failed to open directory.");
        };
        let dos = self.behavior().dos_list;
        let mut names: Vec<String> = reader.filter_map(|item| item.ok()?.file_name().into_string().ok()).collect();
        names.sort();
        let mut text = String::new();
        if machine {
            text.push_str("type=cdir;perm=el; .\r\ntype=pdir;perm=el; ..\r\n");
        } else if !dos {
            text.push_str("total 8\r\n");
        }
        for name in names {
            let line = if machine { self.mlsx_facts(&real.join(&name)).map(|facts| format!("{facts} {name}")) } else { self.list_line(&name, &real.join(&name), dos) };
            if let Some(line) = line {
                text.push_str(&line);
                text.push_str("\r\n");
            }
        }
        if !self.reply("150 Here comes the directory listing.") {
            return false;
        }
        let Some(mut data) = self.open_data() else { return self.reply("425 Can't open data connection.") };
        let payload = self.encode(&text);
        let sent = data.write_all(&payload).and_then(|()| data.flush()).is_ok();
        data.close();
        self.reply(if sent { "226 Directory send OK." } else { "426 Failure writing network stream." })
    }

    /// Corta los dos canales de golpe si toca hacerlo tras `moved` bytes.
    fn cut_now(&mut self, moved: u64, data: &Conn) -> bool {
        let mut behavior = self.state.behavior.lock().unwrap();
        if !behavior.cut_after.is_some_and(|limit| moved >= limit) {
            return false;
        }
        behavior.cut_after = None;
        drop(behavior);
        data.kill();
        if let Some(control) = self.control.as_ref() {
            control.kill();
        }
        true
    }

    /// Respuestas a un ABOR recibido durante una transferencia.
    fn aborted(&mut self, data: Conn) -> bool {
        data.kill();
        if self.read_line().is_none() {
            return false;
        }
        let sloppy = self.behavior().sloppy_abort;
        self.reply("426 Connection closed; transfer aborted.") && self.reply("226 Abort successful.") && (!sloppy || self.reply("226 Closing data connection."))
    }

    fn retrieve(&mut self, argument: &str) -> bool {
        let (_, real) = self.resolve(argument);
        let offset = std::mem::take(&mut self.rest);
        let bytes = match fs::read(&real) {
            Ok(bytes) if real.is_file() => bytes,
            _ => {
                self.passive = None;
                return self.reply("550 Failed to open file.");
            }
        };
        if !self.reply("150 Opening BINARY mode data connection.") {
            return false;
        }
        let Some(mut data) = self.open_data() else { return self.reply("425 Can't open data connection.") };
        let (chunk, pause) = self.behavior().throttle.unwrap_or((16 * 1024, Duration::ZERO));
        let body = &bytes[(offset as usize).min(bytes.len())..];
        let mut sent = 0u64;
        for piece in body.chunks(chunk.max(1)) {
            if data.write_all(piece).and_then(|()| data.flush()).is_err() {
                return self.aborted(data);
            }
            sent += piece.len() as u64;
            if self.cut_now(sent, &data) {
                return false;
            }
            if self.control_pending() {
                return self.aborted(data);
            }
            if !pause.is_zero() {
                std::thread::sleep(pause);
            }
        }
        data.close();
        self.reply("226 Transfer complete.")
    }

    fn store(&mut self, argument: &str, append: bool) -> bool {
        let (_, real) = self.resolve(argument);
        let offset = std::mem::take(&mut self.rest);
        let mut options = fs::File::options();
        if append {
            options.append(true).create(true);
        } else {
            options.write(true).create(true).truncate(offset == 0);
        }
        let opened = if real.is_dir() { None } else { options.open(&real).ok() };
        let Some(mut file) = opened else {
            self.passive = None;
            return self.reply("550 Could not create file.");
        };
        if !append && offset > 0 && (file.set_len(offset).is_err() || file.seek(SeekFrom::Start(offset)).is_err()) {
            return self.reply("451 No se pudo situar el fichero.");
        }
        if !self.reply("150 Ok to send data.") {
            return false;
        }
        let Some(mut data) = self.open_data() else { return self.reply("425 Can't open data connection.") };
        let pause = self.behavior().throttle.map(|(_, pause)| pause).unwrap_or(Duration::ZERO);
        let mut buffer = vec![0u8; 16 * 1024];
        let mut received = 0u64;
        loop {
            match data.read(&mut buffer) {
                Ok(read) if read > 0 => {
                    if file.write_all(&buffer[..read]).is_err() {
                        break;
                    }
                    received += read as u64;
                    if self.cut_now(received, &data) {
                        return false;
                    }
                    if !pause.is_zero() {
                        std::thread::sleep(pause);
                    }
                }
                _ => break,
            }
        }
        drop(file);
        if !self.control_pending() {
            std::thread::sleep(Duration::from_millis(5));
        }
        if self.control_pending() {
            return self.aborted(data);
        }
        data.close();
        self.reply("226 Transfer complete.")
    }
}
