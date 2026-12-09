//! Una sesión FTP (una conexión de control) y el pequeño almacén acotado que las reparte.

use std::io::{BufRead, BufReader, ErrorKind, Read};
use std::net::{Shutdown, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use dux_core::EntryKind;
use dux_vfs::VfsError;
use suppaftp::types::FileType;
use suppaftp::{FtpError as Wire, Mode, RustlsConnector, RustlsFtpStream, Status, TlsConnector, TransferStream};

use crate::encoding::{Charset, PASSWORD_MARK, SecretSlot, WireEncoding};
use crate::error::FtpError;
use crate::listing::{Listed, Mlsx, is_list_noise, parse_list_line, parse_mlsx};
use crate::profile::{DataMode, Profile, TlsMode, normalize_fingerprint};
use crate::remote::{check_wire, join};
use crate::secret::{PasswordSource, Secret};
use crate::time::{format_timeval, now_ms, parse_timeval};
use crate::tls::{Rejection, TlsContext};

/// Conexión de datos de una transferencia en curso.
pub(crate) type Transfer = TransferStream<<RustlsConnector as TlsConnector>::Stream>;

const MAX_LIST_LINE: usize = 64 * 1024;
const MAX_LIST_ENTRIES: usize = 500_000;
const MAX_LIST_BYTES: usize = 256 * 1024 * 1024;
const MAX_LINK_PROBES: usize = 32;
const OK: &[Status] = &[Status::RequestedFileActionOk, Status::CommandOk];

/// Ajustes de conexión que no pertenecen al perfil.
#[derive(Debug, Clone)]
pub struct FtpOptions {
    pub connect_timeout: Duration,
    /// Tiempo máximo sin recibir nada en el canal de control o en el de datos.
    pub io_timeout: Duration,
    /// Inactividad a partir de la cual una sesión se comprueba con NOOP antes de usarla.
    pub keepalive: Duration,
    /// Reconexiones seguidas que se intentan cuando el canal de control se ha caído.
    pub reconnect_attempts: u32,
    /// Conexiones de control simultáneas como máximo (entre 1 y 8).
    pub max_connections: usize,
    /// Certificados raíz adicionales en DER (por ejemplo, la CA interna de una empresa).
    pub extra_roots: Vec<Vec<u8>>,
}

impl Default for FtpOptions {
    fn default() -> Self {
        FtpOptions {
            connect_timeout: Duration::from_secs(15),
            io_timeout: Duration::from_secs(30),
            keepalive: Duration::from_secs(30),
            reconnect_attempts: 2,
            max_connections: 2,
            extra_roots: Vec::new(),
        }
    }
}

/// Lo que el servidor anunció al entrar.
#[derive(Debug, Clone)]
pub(crate) struct ServerInfo {
    pub(crate) mlsd: bool,
    pub(crate) mlst: bool,
    pub(crate) mfmt: bool,
    pub(crate) mdtm: bool,
    pub(crate) size: bool,
    pub(crate) windows: bool,
    /// Órdenes de suma propias (`XSHA256`, `XMD5`...) anunciadas en FEAT.
    pub(crate) x_hashes: Vec<String>,
    /// Algoritmos de la orden `HASH` (`SHA-256`, `MD5`...).
    pub(crate) hash_algorithms: Vec<String>,
    pub(crate) charset: Charset,
    pub(crate) home: String,
}

pub(crate) struct Reply {
    pub(crate) text: String,
}

fn reply_code(body: &[u8]) -> u32 {
    body.get(..3).and_then(|c| std::str::from_utf8(c).ok()).and_then(|c| c.parse().ok()).unwrap_or(0)
}

/// Traduce una respuesta de error del servidor. Un 550 sin texto reconocible queda como
/// `io:refused` y quien lo recibe lo afina consultando el estado real.
fn reply_error(code: u32, text: &str) -> FtpError {
    let vfs = match code {
        421 => VfsError::Network("server_unavailable".into()),
        425 | 426 => VfsError::Network("data_connection".into()),
        530 | 532 => VfsError::Network("not_logged_in".into()),
        450 => VfsError::Io("file_busy".into()),
        452 | 552 => VfsError::Io("storage_full".into()),
        500 | 502 | 504 => VfsError::Unsupported,
        553 => VfsError::InvalidName("rejected_by_server"),
        550 => {
            let lower = text.to_lowercase();
            let has = |needles: &[&str]| needles.iter().any(|n| lower.contains(n));
            if has(&["no such", "not found", "not exist", "doesn't exist"]) {
                VfsError::NotFound
            } else if has(&["permission", "denied", "not allowed", "not permitted"]) {
                VfsError::PermissionDenied
            } else if has(&["not empty"]) {
                VfsError::NotEmpty
            } else if has(&["not a directory"]) {
                VfsError::NotADirectory
            } else if has(&["exists"]) {
                VfsError::AlreadyExists
            } else {
                VfsError::Io("refused".into())
            }
        }
        other => VfsError::Io(format!("ftp_{other}")),
    };
    FtpError::Vfs(vfs)
}

fn io_error(e: &std::io::Error) -> FtpError {
    match e.kind() {
        ErrorKind::TimedOut | ErrorKind::WouldBlock => FtpError::network("timeout"),
        _ => FtpError::network("connection_lost"),
    }
}

/// Traduce un error de `suppaftp` y dice si deja la sesión inservible.
fn classify(error: Wire, charset: Charset) -> (FtpError, bool) {
    match error {
        Wire::ConnectionError(io) if io.kind() == ErrorKind::InvalidInput => {
            let encoding = io.get_ref().is_some_and(|inner| inner.to_string() == "name_encoding");
            (FtpError::Vfs(VfsError::InvalidName(if encoding { "name_encoding" } else { "line_break" })), false)
        }
        Wire::ConnectionError(io) => (io_error(&io), true),
        Wire::UnexpectedResponse(response) => {
            let code = reply_code(&response.body);
            (reply_error(code, &charset.decode(&response.body)), matches!(code, 421 | 530 | 532))
        }
        Wire::SecureError(_) => (FtpError::TlsFailed, true),
        Wire::DataConnectionAlreadyOpen => (FtpError::io("busy"), true),
        _ => (FtpError::network("bad_response"), true),
    }
}

fn refused(error: &FtpError) -> bool {
    matches!(error, FtpError::Vfs(VfsError::Io(code)) if code == "refused")
}

/// `true` si el error dice que el canal de control ya no existe (y no que el servidor rechazó
/// algo), que es cuando tiene sentido reconectar.
fn connection_lost(error: &FtpError) -> bool {
    matches!(error, FtpError::Vfs(VfsError::Network(code)) if matches!(code.as_str(), "connection_lost" | "server_unavailable" | "not_logged_in"))
}

fn open_tcp(profile: &Profile, options: &FtpOptions) -> Result<TcpStream, FtpError> {
    let addresses: Vec<SocketAddr> =
        (profile.host.as_str(), profile.port).to_socket_addrs().map_err(|_| FtpError::network("dns_failed"))?.collect();
    let mut last = FtpError::network("dns_failed");
    for address in addresses {
        match TcpStream::connect_timeout(&address, options.connect_timeout) {
            Ok(stream) => {
                tune_socket(&stream, options.io_timeout);
                return Ok(stream);
            }
            Err(e) if e.kind() == ErrorKind::TimedOut => last = FtpError::network("timeout"),
            Err(_) => last = FtpError::network("connect_failed"),
        }
    }
    Err(last)
}

fn tune_socket(stream: &TcpStream, timeout: Duration) {
    let timeout = Some(timeout).filter(|t| !t.is_zero());
    let _ = stream.set_read_timeout(timeout);
    let _ = stream.set_write_timeout(timeout);
    let _ = stream.set_nodelay(true);
}

fn tls_error(error: Wire) -> FtpError {
    match error {
        Wire::UnexpectedResponse(_) => FtpError::TlsUnavailable,
        Wire::ConnectionError(io) if matches!(io.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => FtpError::network("timeout"),
        _ => FtpError::TlsFailed,
    }
}

/// Una conexión de control ya identificada, en modo binario.
pub(crate) struct Session {
    ftp: RustlsFtpStream,
    pub(crate) info: ServerInfo,
    io_timeout: Duration,
    last_used: Instant,
    /// Respuestas correctas recibidas; sirve para saber si una operación llegó a empezar.
    replies: u64,
    broken: bool,
}

impl Session {
    fn connect(shared: &Shared) -> Result<Session, FtpError> {
        let profile = &shared.profile;
        if profile.tls == TlsMode::None && !profile.allow_plaintext {
            return Err(FtpError::TlsRequired);
        }
        let stream = open_tcp(profile, &shared.options)?;
        if let Some(tls) = &shared.tls {
            tls.verdict.take();
        }
        Self::establish(shared, stream).map_err(|error| match shared.tls.as_ref().and_then(|tls| tls.verdict.take()) {
            Some(Rejection::Untrusted(fingerprint)) => FtpError::TlsUntrusted { fingerprint },
            Some(Rejection::PinMismatch(fingerprint)) => FtpError::TlsPinMismatch { fingerprint },
            None => error,
        })
    }

    fn establish(shared: &Shared, stream: TcpStream) -> Result<Session, FtpError> {
        let profile = &shared.profile;
        let options = &shared.options;
        let peer = stream.peer_addr().map_err(|e| io_error(&e))?;
        let plain = |e: Wire| classify(e, Charset::Utf8).0;
        let connector = || shared.tls.as_ref().map(|tls| RustlsConnector::from(Arc::clone(&tls.config))).ok_or(FtpError::TlsFailed);
        let mut ftp = match profile.tls {
            TlsMode::None => RustlsFtpStream::connect_with_stream(stream).map_err(plain)?,
            TlsMode::Explicit => {
                RustlsFtpStream::connect_with_stream(stream).map_err(plain)?.into_secure(connector()?, &profile.host).map_err(tls_error)?
            }
            TlsMode::Implicit => {
                let mut ftp =
                    RustlsFtpStream::connect_secure_implicit_with_stream(stream, connector()?, &profile.host).map_err(tls_error)?;
                ftp.custom_command("PBSZ 0", &[Status::CommandOk]).map_err(tls_error)?;
                ftp.custom_command("PROT P", &[Status::CommandOk]).map_err(tls_error)?;
                ftp
            }
        };

        let (connect_timeout, io_timeout, trust_pasv) = (options.connect_timeout, options.io_timeout, profile.trust_pasv_address);
        ftp = ftp.passive_stream_builder(move |announced: SocketAddr| {
            let target = if trust_pasv { announced } else { SocketAddr::new(peer.ip(), announced.port()) };
            let data = TcpStream::connect_timeout(&target, connect_timeout).map_err(Wire::ConnectionError)?;
            tune_socket(&data, io_timeout);
            Ok(data)
        });
        match profile.data_mode {
            DataMode::Active => ftp = ftp.active_mode(io_timeout),
            DataMode::Passive if peer.is_ipv6() => ftp.set_mode(Mode::ExtendedPassive),
            DataMode::Passive => ftp.set_mode(Mode::Passive),
        }

        let announces_utf8 = |ftp: &mut RustlsFtpStream| ftp.feat().map(|features| features.keys().any(|name| name.eq_ignore_ascii_case("UTF8")));
        let login_charset = match announces_utf8(&mut ftp) {
            Ok(utf8) => Charset::choose(profile.encoding, profile.fallback_encoding, utf8),
            Err(Wire::UnexpectedResponse(_)) => Charset::choose(profile.encoding, profile.fallback_encoding, true),
            Err(other) => return Err(plain(other)),
        };
        let slot = Arc::new(SecretSlot::default());
        ftp.set_encoding(WireEncoding { charset: login_charset, secret: Arc::clone(&slot) });
        let (user, secret) = match &profile.user {
            Some(user) => (user.as_str(), shared.password.password(profile).ok_or(FtpError::PasswordUnavailable)?),
            None => ("anonymous", Secret::new("anonymous@".to_owned())),
        };
        check_wire(user)?;
        check_wire(secret.expose())?;
        slot.arm(secret);
        let logged = ftp.login(user, PASSWORD_MARK);
        slot.clear();
        logged.map_err(|error| match error {
            Wire::UnexpectedResponse(response) if matches!(reply_code(&response.body), 430 | 530 | 532 | 331 | 332) => FtpError::AuthFailed,
            other => plain(other),
        })?;

        let features = match ftp.feat() {
            Ok(features) => features,
            Err(Wire::UnexpectedResponse(_)) => Default::default(),
            Err(other) => return Err(plain(other)),
        };
        let features: Vec<(String, String)> =
            features.into_iter().map(|(name, value)| (name.to_ascii_uppercase(), value.unwrap_or_default())).collect();
        let has = |name: &str| features.iter().any(|(feature, _)| feature == name);
        let utf8 = has("UTF8");
        if utf8 {
            match ftp.custom_command("OPTS UTF8 ON", &[Status::CommandOk, Status::CommandNotImplemented]) {
                Ok(_) | Err(Wire::UnexpectedResponse(_)) => {}
                Err(other) => return Err(plain(other)),
            }
        }
        let windows = match ftp.custom_command("SYST", &[Status::Name]) {
            Ok(response) => String::from_utf8_lossy(&response.body).to_lowercase().contains("windows"),
            Err(Wire::UnexpectedResponse(_)) => false,
            Err(other) => return Err(plain(other)),
        };
        ftp.transfer_type(FileType::Binary).map_err(plain)?;
        let charset = Charset::choose(profile.encoding, profile.fallback_encoding, utf8);
        ftp.set_encoding(WireEncoding { charset, secret: slot });
        let home = ftp.pwd().ok().filter(|dir| dir.starts_with('/')).unwrap_or_else(|| "/".to_owned());

        let info = ServerInfo {
            mlsd: has("MLST") || has("MLSD"),
            mlst: has("MLST"),
            mfmt: has("MFMT"),
            mdtm: has("MDTM"),
            size: has("SIZE"),
            windows,
            x_hashes: features.iter().filter(|(name, _)| matches!(name.as_str(), "XSHA256" | "XSHA1" | "XMD5" | "XSHA512")).map(|(name, _)| name.clone()).collect(),
            hash_algorithms: features
                .iter()
                .filter(|(name, _)| name == "HASH")
                .flat_map(|(_, value)| value.split(';'))
                .map(|algorithm| algorithm.trim().trim_end_matches('*').to_ascii_uppercase())
                .filter(|algorithm| !algorithm.is_empty())
                .collect(),
            charset,
            home,
        };
        Ok(Session { ftp, info, io_timeout, last_used: Instant::now(), replies: 0, broken: false })
    }

    fn fail(&mut self, error: Wire) -> FtpError {
        let (error, broken) = classify(error, self.info.charset);
        self.broken |= broken;
        error
    }

    pub(crate) fn is_broken(&self) -> bool {
        self.broken
    }

    /// Cierra el canal de control de golpe. Tras un fallo a media transferencia no se puede
    /// saber qué respuestas quedan por llegar, así que la sesión no se reutiliza.
    pub(crate) fn kill(&mut self) {
        self.broken = true;
        let _ = self.ftp.get_ref().shutdown(Shutdown::Both);
    }

    /// Abandona una transferencia que ha fallado sin esperar a un servidor que quizá no responda.
    pub(crate) fn discard(&mut self, transfer: Transfer) {
        self.kill();
        drop(transfer);
    }

    pub(crate) fn command(&mut self, line: &str, expected: &[Status]) -> Result<Reply, FtpError> {
        check_wire(line)?;
        match self.ftp.custom_command(line, expected) {
            Ok(response) => {
                self.replies += 1;
                self.last_used = Instant::now();
                Ok(Reply { text: self.info.charset.decode(&response.body) })
            }
            Err(error) => Err(self.fail(error)),
        }
    }

    pub(crate) fn noop(&mut self) -> Result<(), FtpError> {
        self.command("NOOP", &[Status::CommandOk]).map(|_| ())
    }

    /// `true` si `path` es un directorio en el que se puede entrar.
    fn enters(&mut self, path: &str) -> Result<bool, FtpError> {
        match self.command(&format!("CWD {path}"), OK) {
            Ok(_) => Ok(true),
            Err(error) if self.broken => Err(error),
            Err(_) => Ok(false),
        }
    }

    /// Ruta canónica de un directorio, tal como la da el servidor.
    pub(crate) fn resolve_dir(&mut self, path: &str) -> Result<String, FtpError> {
        if let Err(error) = self.command(&format!("CWD {path}"), OK) {
            return Err(self.refine(error, path, Refine::Directory));
        }
        let reply = self.command("PWD", &[Status::PathCreated])?;
        let quoted = match (reply.text.find('"'), reply.text.rfind('"')) {
            (Some(begin), Some(end)) if begin < end => reply.text[begin + 1..end].replace("\"\"", "\""),
            _ => return Err(FtpError::network("bad_response")),
        };
        check_wire(&quoted).map_err(|_| FtpError::network("bad_response"))?;
        if !quoted.starts_with('/') {
            return Err(FtpError::network("bad_response"));
        }
        Ok(quoted)
    }

    fn tune(&self, transfer: &Transfer) {
        tune_socket(transfer.get_ref().get_ref(), self.io_timeout);
    }

    /// Ejecuta una orden que responde por el canal de datos y devuelve sus líneas, con topes de
    /// tamaño. Cualquier fallo es un error: nunca se devuelve un listado a medias.
    fn data_lines(&mut self, command: &str) -> Result<Vec<String>, FtpError> {
        check_wire(command)?;
        let opened = self.ftp.custom_data_command(command, &[Status::AboutToSend, Status::AlreadyOpen]);
        let (_, transfer) = opened.map_err(|e| self.fail(e))?;
        self.tune(&transfer);
        let mut reader = BufReader::with_capacity(32 * 1024, transfer);
        let mut lines = Vec::new();
        let mut total = 0usize;
        let outcome = loop {
            let mut raw = Vec::new();
            match (&mut reader).take(MAX_LIST_LINE as u64 + 1).read_until(b'\n', &mut raw) {
                Ok(0) => break Ok(()),
                Err(e) if e.kind() == ErrorKind::UnexpectedEof => break Ok(()),
                Err(e) => break Err(io_error(&e)),
                Ok(read) => {
                    total += read;
                    if raw.len() > MAX_LIST_LINE || lines.len() >= MAX_LIST_ENTRIES || total > MAX_LIST_BYTES {
                        break Err(FtpError::io("listing_too_large"));
                    }
                    let line = raw.strip_suffix(b"\n").unwrap_or(&raw);
                    let line = line.strip_suffix(b"\r").unwrap_or(line);
                    if !line.is_empty() {
                        lines.push(self.info.charset.decode(line));
                    }
                }
            }
        };
        let transfer = reader.into_inner();
        match outcome {
            Ok(()) => {
                transfer.finish().map_err(|e| self.fail(e))?;
                self.replies += 1;
                self.last_used = Instant::now();
                Ok(lines)
            }
            Err(error) => {
                self.discard(transfer);
                Err(error)
            }
        }
    }

    /// Entradas de un directorio: MLSD si el servidor lo anuncia; si no, CWD y LIST.
    pub(crate) fn list(&mut self, dir: &str) -> Result<Vec<Listed>, FtpError> {
        let mut entries = Vec::new();
        let mut unparsed = 0usize;
        let mut lines = None;
        if self.info.mlsd {
            match self.data_lines(&format!("MLSD {dir}")) {
                Ok(found) => lines = Some(found),
                Err(FtpError::Vfs(VfsError::Unsupported)) => self.info.mlsd = false,
                Err(error) => return Err(self.refine(error, dir, Refine::Directory)),
            }
        }
        if let Some(lines) = lines {
            for line in lines {
                match parse_mlsx(&line) {
                    Some(Mlsx::Entry(listed)) => entries.push(listed),
                    Some(_) => {}
                    None => unparsed += 1,
                }
            }
        } else {
            if let Err(error) = self.command(&format!("CWD {dir}"), OK) {
                return Err(self.refine(error, dir, Refine::Directory));
            }
            let now = now_ms();
            for line in self.data_lines("LIST")? {
                match parse_list_line(&line, now) {
                    Some(listed) => entries.push(listed),
                    None if is_list_noise(&line) => {}
                    None => unparsed += 1,
                }
            }
        }
        if entries.is_empty() && unparsed > 0 {
            return Err(FtpError::io("list_unparseable"));
        }
        for listed in entries.iter_mut().filter(|l| l.entry.kind == EntryKind::Symlink).take(MAX_LINK_PROBES) {
            if let Some(name) = listed.entry.name.to_str() {
                listed.entry.links_to_dir = self.enters(&join(dir, name))?;
            }
        }
        Ok(entries)
    }

    /// Metadatos de una ruta sin seguir un enlace final: MLST si existe; si no, del listado del
    /// directorio padre (y con MDTM para afinar la fecha de un fichero).
    pub(crate) fn stat(&mut self, path: &str) -> Result<Listed, FtpError> {
        let Some((parent, name)) = crate::remote::split(path) else {
            return Ok(crate::listing::directory("/"));
        };
        if self.info.mlst {
            match self.command(&format!("MLST {path}"), &[Status::RequestedFileActionOk]) {
                Ok(reply) => {
                    let fact_line = reply.text.lines().nth(1).map(str::trim_start).ok_or_else(|| FtpError::network("bad_response"))?;
                    let mut listed = match parse_mlsx(fact_line) {
                        Some(Mlsx::Entry(listed)) | Some(Mlsx::Current(listed)) => listed,
                        Some(Mlsx::Parent) => crate::listing::directory(name),
                        None => return Err(FtpError::network("bad_response")),
                    };
                    listed.entry.name = name.into();
                    listed.entry.display = name.to_owned();
                    listed.entry.hidden = name.starts_with('.');
                    if listed.entry.kind == EntryKind::Symlink {
                        listed.entry.links_to_dir = self.enters(path)?;
                    }
                    return Ok(listed);
                }
                Err(FtpError::Vfs(VfsError::Unsupported)) => self.info.mlst = false,
                Err(error) if refused(&error) => return Err(VfsError::NotFound.into()),
                Err(error) => return Err(error),
            }
        }
        let siblings = self.list(parent)?;
        let exact = siblings.iter().position(|l| l.entry.display == name);
        let found = exact.or_else(|| {
            let lower = name.to_lowercase();
            self.info.windows.then(|| siblings.iter().position(|l| l.entry.display.to_lowercase() == lower)).flatten()
        });
        let mut listed = siblings.into_iter().nth(found.ok_or(VfsError::NotFound)?).ok_or(VfsError::NotFound)?;
        if listed.entry.kind == EntryKind::File && !self.info.mlsd && self.info.mdtm {
            match self.modified(path) {
                Ok(ms) => listed.entry.modified_ms = Some(ms),
                Err(error) if self.broken => return Err(error),
                Err(_) => {}
            }
        }
        Ok(listed)
    }

    /// Fecha de modificación exacta (UTC) con MDTM.
    pub(crate) fn modified(&mut self, path: &str) -> Result<i64, FtpError> {
        let reply = self.command(&format!("MDTM {path}"), &[Status::File])?;
        reply.text.split_whitespace().nth(1).and_then(parse_timeval).ok_or_else(|| FtpError::network("bad_response"))
    }

    pub(crate) fn size(&mut self, path: &str) -> Result<u64, FtpError> {
        let reply = self.command(&format!("SIZE {path}"), &[Status::File])?;
        reply.text.split_whitespace().nth(1).and_then(|s| s.parse().ok()).ok_or_else(|| FtpError::network("bad_response"))
    }

    pub(crate) fn set_modified(&mut self, path: &str, modified_ms: i64) -> Result<(), FtpError> {
        if !self.info.mfmt {
            return Err(VfsError::Unsupported.into());
        }
        let stamp = format_timeval(modified_ms).ok_or(VfsError::Unsupported)?;
        match self.command(&format!("MFMT {stamp} {path}"), &[Status::File]) {
            Ok(_) => Ok(()),
            Err(error) => Err(self.refine(error, path, Refine::Existing)),
        }
    }

    pub(crate) fn make_dir(&mut self, path: &str) -> Result<(), FtpError> {
        match self.command(&format!("MKD {path}"), &[Status::PathCreated, Status::RequestedFileActionOk]) {
            Ok(_) => Ok(()),
            Err(error) => Err(self.refine(error, path, Refine::Creating)),
        }
    }

    pub(crate) fn remove_file(&mut self, path: &str) -> Result<(), FtpError> {
        match self.command(&format!("DELE {path}"), OK) {
            Ok(_) => Ok(()),
            Err(error) => Err(self.refine(error, path, Refine::File)),
        }
    }

    pub(crate) fn remove_dir(&mut self, path: &str) -> Result<(), FtpError> {
        match self.command(&format!("RMD {path}"), OK) {
            Ok(_) => Ok(()),
            Err(error) => Err(self.refine(error, path, Refine::EmptyDirectory)),
        }
    }

    fn rename_once(&mut self, from: &str, to: &str) -> Result<(), FtpError> {
        if let Err(error) = self.command(&format!("RNFR {from}"), &[Status::RequestFilePending]) {
            return Err(self.refine(error, from, Refine::Existing));
        }
        match self.command(&format!("RNTO {to}"), OK) {
            Ok(_) => Ok(()),
            Err(error) if refused(&error) => Err(VfsError::PermissionDenied.into()),
            Err(error) => Err(error),
        }
    }

    /// RNFR/RNTO. Con `replace = false` se comprueba antes que el destino no exista. Con
    /// `replace = true`, si el servidor se niega a pisar un fichero (IIS), se borra y se repite.
    pub(crate) fn rename(&mut self, from: &str, to: &str, replace: bool) -> Result<(), FtpError> {
        if !replace {
            match self.stat(to) {
                Ok(_) => return Err(VfsError::AlreadyExists.into()),
                Err(error) if error.is_not_found() => {}
                Err(error) => return Err(error),
            }
            return self.rename_once(from, to);
        }
        match self.rename_once(from, to) {
            Err(FtpError::Vfs(VfsError::PermissionDenied | VfsError::AlreadyExists)) => {
                match self.stat(to) {
                    Ok(listed) if listed.entry.kind != EntryKind::Dir => self.remove_file(to)?,
                    _ => return Err(VfsError::PermissionDenied.into()),
                }
                self.rename_once(from, to)
            }
            other => other,
        }
    }

    /// Suma calculada por el servidor, si anuncia cómo. `Ok(None)` si no sabe.
    pub(crate) fn hash(&mut self, path: &str, algorithm: &str) -> Result<Option<String>, FtpError> {
        let (digits, x_command, name) = match algorithm.to_ascii_lowercase().replace('-', "").as_str() {
            "sha256" => (64, "XSHA256", "SHA-256"),
            "sha512" => (128, "XSHA512", "SHA-512"),
            "sha1" => (40, "XSHA1", "SHA-1"),
            "md5" => (32, "XMD5", "MD5"),
            _ => return Ok(None),
        };
        let reply = if self.info.x_hashes.iter().any(|x| x == x_command) {
            self.command(&format!("{x_command} {path}"), &[Status::RequestedFileActionOk, Status::File, Status::CommandOk])
        } else if self.info.hash_algorithms.iter().any(|a| a == name) {
            self.command(&format!("OPTS HASH {name}"), &[Status::CommandOk])?;
            self.command(&format!("HASH {path}"), &[Status::File])
        } else {
            return Ok(None);
        };
        let reply = match reply {
            Ok(reply) => reply,
            Err(error) => return Err(self.refine(error, path, Refine::File)),
        };
        let digest = reply.text.split_whitespace().find(|token| token.len() == digits && token.bytes().all(|b| b.is_ascii_hexdigit()));
        digest.map(|d| Some(d.to_ascii_lowercase())).ok_or_else(|| FtpError::network("bad_response"))
    }

    /// Abre la descarga de `path` desde `offset` (REST).
    pub(crate) fn retrieve(&mut self, path: &str, offset: u64) -> Result<Transfer, FtpError> {
        check_wire(path)?;
        let offset = usize::try_from(offset).map_err(|_| VfsError::Unsupported)?;
        let _ = self.ftp.resume_transfer(offset);
        match self.ftp.retr_as_stream(path) {
            Ok(transfer) => Ok(self.opened(transfer)),
            Err(error) => {
                let error = self.fail(error);
                Err(self.refine(error, path, Refine::File))
            }
        }
    }

    /// Abre la subida a `path`: STOR (trunca) o APPE (continúa al final).
    pub(crate) fn store(&mut self, path: &str, append: bool) -> Result<Transfer, FtpError> {
        check_wire(path)?;
        let opened = if append { self.ftp.append_with_stream(path) } else { self.ftp.put_with_stream(path) };
        match opened {
            Ok(transfer) => Ok(self.opened(transfer)),
            Err(error) => {
                let error = self.fail(error);
                Err(self.refine(error, path, Refine::Writing))
            }
        }
    }

    fn opened(&mut self, transfer: Transfer) -> Transfer {
        self.tune(&transfer);
        self.replies += 1;
        self.last_used = Instant::now();
        transfer
    }

    /// Cierra el canal de datos y lee la respuesta final de la transferencia.
    pub(crate) fn finish(&mut self, transfer: Transfer) -> Result<(), FtpError> {
        match transfer.finish() {
            Ok(()) => {
                self.replies += 1;
                self.last_used = Instant::now();
                Ok(())
            }
            Err(error) => Err(self.fail(error)),
        }
    }

    /// Aborta una transferencia: ABOR, cierre del canal de datos y lectura de la respuesta.
    /// Después se comprueba con PWD que no ha quedado ninguna respuesta atrasada (hay servidores
    /// que contestan dos veces); si no se puede asegurar, la sesión se descarta.
    pub(crate) fn abort(&mut self, transfer: Transfer) {
        if self.broken {
            return self.discard(transfer);
        }
        let aborted = self.ftp.abort(transfer);
        if aborted.is_err() || self.command("PWD", &[Status::PathCreated]).is_err() {
            self.kill();
        }
    }

    /// Convierte un 550 sin explicación en el error concreto mirando el estado real.
    fn refine(&mut self, error: FtpError, path: &str, what: Refine) -> FtpError {
        if !refused(&error) || self.broken {
            return error;
        }
        let parent_missing = |session: &mut Session| {
            crate::remote::split(path).is_some_and(|(parent, _)| session.stat(parent).is_err_and(|e| e.is_not_found()))
        };
        let vfs = match (what, self.stat(path)) {
            (_, Err(error)) if !error.is_not_found() => return error,
            (Refine::Creating, Ok(_)) => VfsError::AlreadyExists,
            (Refine::Creating, Err(_)) if parent_missing(self) => VfsError::NotFound,
            (Refine::Creating, Err(_)) => VfsError::PermissionDenied,
            (Refine::Writing, Err(_)) if parent_missing(self) => VfsError::NotFound,
            (Refine::Writing, Err(_)) => VfsError::PermissionDenied,
            (_, Err(_)) => VfsError::NotFound,
            (Refine::File | Refine::Writing, Ok(listed)) if listed.entry.kind == EntryKind::Dir => VfsError::Io("is_a_directory".into()),
            (Refine::Directory | Refine::EmptyDirectory, Ok(listed)) if listed.entry.kind != EntryKind::Dir && !listed.entry.links_to_dir => {
                VfsError::NotADirectory
            }
            (Refine::EmptyDirectory, Ok(_)) => match self.list(path) {
                Ok(children) if !children.is_empty() => VfsError::NotEmpty,
                _ => VfsError::PermissionDenied,
            },
            _ => VfsError::PermissionDenied,
        };
        FtpError::Vfs(vfs)
    }
}

/// Qué se intentaba hacer cuando el servidor contestó 550.
#[derive(Clone, Copy)]
enum Refine {
    Existing,
    File,
    Directory,
    EmptyDirectory,
    Creating,
    Writing,
}

impl Drop for Session {
    fn drop(&mut self) {
        if !self.broken {
            let _ = self.ftp.get_ref().set_read_timeout(Some(Duration::from_secs(2)));
            let _ = self.ftp.quit();
        }
    }
}

struct PoolState {
    idle: Vec<Session>,
    open: usize,
}

/// Lo que comparten todas las sesiones de un `FtpVfs`.
pub(crate) struct Shared {
    pub(crate) profile: Profile,
    pub(crate) options: FtpOptions,
    password: Arc<dyn PasswordSource>,
    tls: Option<TlsContext>,
    state: Mutex<PoolState>,
    freed: Condvar,
    info: Mutex<Option<ServerInfo>>,
}

impl Shared {
    pub(crate) fn new(profile: Profile, mut options: FtpOptions, password: Arc<dyn PasswordSource>) -> Result<Arc<Shared>, FtpError> {
        profile.validate()?;
        if profile.tls == TlsMode::None && !profile.allow_plaintext {
            return Err(FtpError::TlsRequired);
        }
        options.max_connections = options.max_connections.clamp(1, 8);
        let tls = match profile.tls {
            TlsMode::None => None,
            _ => Some(TlsContext::build(profile.pinned_fingerprint.as_deref().and_then(normalize_fingerprint), &options.extra_roots)?),
        };
        let state = Mutex::new(PoolState { idle: Vec::new(), open: 0 });
        Ok(Arc::new(Shared { profile, options, password, tls, state, freed: Condvar::new(), info: Mutex::new(None) }))
    }

    pub(crate) fn password_source(&self) -> Arc<dyn PasswordSource> {
        Arc::clone(&self.password)
    }

    fn state(&self) -> MutexGuard<'_, PoolState> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Lo anunciado por el servidor en la primera sesión abierta.
    pub(crate) fn info(&self) -> Option<ServerInfo> {
        self.info.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    fn release_slot(&self) {
        self.state().open -= 1;
        self.freed.notify_one();
    }

    fn open_session(self: &Arc<Self>) -> Result<Lease, FtpError> {
        match Session::connect(self) {
            Ok(session) => {
                self.info.lock().unwrap_or_else(|p| p.into_inner()).get_or_insert_with(|| session.info.clone());
                Ok(Lease { session: Some(session), shared: Arc::clone(self) })
            }
            Err(error) => {
                self.release_slot();
                Err(error)
            }
        }
    }

    /// Toma una sesión libre, abre otra si queda hueco o espera a que se libere una. Una sesión
    /// que lleva tiempo parada se comprueba con NOOP y, si ha muerto, se sustituye por otra.
    pub(crate) fn acquire(self: &Arc<Self>) -> Result<Lease, FtpError> {
        let deadline = Instant::now() + self.options.io_timeout;
        let mut state = self.state();
        let candidate = loop {
            if let Some(session) = state.idle.pop() {
                break Some(session);
            }
            if state.open < self.options.max_connections {
                state.open += 1;
                break None;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(FtpError::network("busy"));
            }
            state = self.freed.wait_timeout(state, left).unwrap_or_else(|p| p.into_inner()).0;
        };
        drop(state);
        match candidate {
            Some(mut session) => {
                if session.last_used.elapsed() >= self.options.keepalive && session.noop().is_err() {
                    session.kill();
                    drop(session);
                    return self.open_session();
                }
                Ok(Lease { session: Some(session), shared: Arc::clone(self) })
            }
            None => self.open_session(),
        }
    }

    /// Ejecuta `operation` con una sesión. Si el canal de control resulta estar caído antes de
    /// que la operación haya recibido ninguna respuesta, reconecta y la repite, como mucho
    /// `reconnect_attempts` veces.
    pub(crate) fn run<T>(self: &Arc<Self>, operation: impl FnMut(&mut Session) -> Result<T, FtpError>) -> Result<T, FtpError> {
        self.begin(operation).map(|(_, value)| value)
    }

    /// Como `run`, pero devuelve también la sesión, que queda reservada para quien la recibe
    /// (una transferencia la ocupa hasta que termina).
    pub(crate) fn begin<T>(self: &Arc<Self>, mut operation: impl FnMut(&mut Session) -> Result<T, FtpError>) -> Result<(Lease, T), FtpError> {
        let mut attempts = 0;
        loop {
            let mut lease = match self.acquire() {
                Ok(lease) => lease,
                Err(error) if connection_lost(&error) && attempts < self.options.reconnect_attempts => {
                    attempts += 1;
                    continue;
                }
                Err(error) => return Err(error),
            };
            let before = lease.replies;
            match operation(&mut lease) {
                Err(error) if lease.broken && lease.replies == before && connection_lost(&error) && attempts < self.options.reconnect_attempts => {
                    attempts += 1;
                }
                Err(error) => return Err(error),
                Ok(value) => return Ok((lease, value)),
            }
        }
    }

    /// Envía NOOP por las sesiones libres para que el servidor no las cierre por inactividad.
    /// Devuelve cuántas siguen vivas.
    pub(crate) fn keepalive(self: &Arc<Self>) -> usize {
        let sessions: Vec<Session> = std::mem::take(&mut self.state().idle);
        let mut alive = 0;
        for mut session in sessions {
            let ok = session.noop().is_ok();
            alive += usize::from(ok);
            if !ok {
                session.kill();
            }
            drop(Lease { session: Some(session), shared: Arc::clone(self) });
        }
        alive
    }

    /// Cierra las sesiones libres (las que estén en uso se cierran al devolverse rotas o al
    /// soltar el `FtpVfs`).
    pub(crate) fn disconnect(&self) {
        let sessions: Vec<Session> = std::mem::take(&mut self.state().idle);
        for session in sessions {
            drop(session);
            self.release_slot();
        }
    }
}

/// Una sesión en préstamo: vuelve al almacén al soltarla, o se cierra si quedó inservible.
pub(crate) struct Lease {
    session: Option<Session>,
    shared: Arc<Shared>,
}

impl std::ops::Deref for Lease {
    type Target = Session;

    fn deref(&self) -> &Session {
        self.session.as_ref().expect("la sesión existe hasta soltar el préstamo")
    }
}

impl std::ops::DerefMut for Lease {
    fn deref_mut(&mut self) -> &mut Session {
        self.session.as_mut().expect("la sesión existe hasta soltar el préstamo")
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let Some(session) = self.session.take() else { return };
        if session.is_broken() {
            drop(session);
            self.shared.release_slot();
        } else {
            self.shared.state().idle.push(session);
            self.shared.freed.notify_one();
        }
    }
}
