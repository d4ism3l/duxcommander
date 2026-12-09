//! Servidor SSH/SFTP de prueba, levantado dentro de las propias pruebas con el lado servidor de
//! `russh` y `russh-sftp`: escucha en 127.0.0.1 con puerto efímero y sirve un directorio temporal.
//! Los comandos `exec` se pasan a un `/bin/sh -c` real para que el citado de argumentos se
//! pruebe contra un shell de verdad.

#![allow(dead_code)]

use std::collections::HashMap;
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use russh::keys::{Algorithm, PrivateKey, PublicKey};
use russh::server::{Auth, ChannelOpenHandle, Msg, Response, Server as _, Session, VerifiedPublicKey};
use russh::{Channel, ChannelId, ChannelOpenFailure, MethodKind, MethodSet, Pty};
use russh_sftp::protocol::{Attrs, Data, File, FileAttributes, Handle, Name, OpenFlags, Packet, SftpHandle, SftpString, Status, StatusCode, Version};

pub const USER: &str = "tester";
pub const PASSWORD: &str = "secreto-de-prueba";
pub const KBD_PROMPT: &str = "Código: ";
pub const KBD_ANSWER: &str = "123456";

#[derive(Default)]
pub struct Stats {
    pub read_offsets: Mutex<Vec<u64>>,
    pub write_offsets: Mutex<Vec<u64>>,
    pub fsyncs: AtomicU64,
    pub posix_renames: AtomicU64,
    pub plain_renames: AtomicU64,
    pub forwards: AtomicU64,
    pub password_attempts: AtomicU64,
    pub commands: Mutex<Vec<Vec<u8>>>,
}

pub struct ServerOptions {
    pub root: PathBuf,
    pub password: bool,
    pub keyboard_interactive: bool,
    pub authorized: Vec<PublicKey>,
    /// Anunciar `posix-rename` y `fsync`.
    pub extensions: bool,
    pub forwarding: bool,
    pub host_key: Option<PrivateKey>,
}

impl ServerOptions {
    pub fn new(root: &Path) -> Self {
        ServerOptions { root: root.to_path_buf(), password: true, keyboard_interactive: false, authorized: Vec::new(), extensions: true, forwarding: false, host_key: None }
    }
}

struct Shared {
    root: PathBuf,
    password: bool,
    keyboard_interactive: bool,
    authorized: Vec<PublicKey>,
    extensions: bool,
    forwarding: bool,
    methods: MethodSet,
    stats: Arc<Stats>,
    /// Bytes de lectura SFTP que quedan antes de simular un corte; negativo = sin límite.
    read_budget: Arc<AtomicI64>,
    write_budget: Arc<AtomicI64>,
}

pub struct TestServer {
    pub port: u16,
    pub host_key: PublicKey,
    pub stats: Arc<Stats>,
    pub read_budget: Arc<AtomicI64>,
    pub write_budget: Arc<AtomicI64>,
    _rt: tokio::runtime::Runtime,
}

pub fn new_key() -> PrivateKey {
    PrivateKey::random(&mut russh::keys::key::safe_rng(), Algorithm::Ed25519).unwrap()
}

impl TestServer {
    pub fn start(options: ServerOptions) -> TestServer {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let host_key = options.host_key.clone().unwrap_or_else(new_key);
        let public = host_key.public_key().clone();
        let stats = Arc::new(Stats::default());
        let read_budget = Arc::new(AtomicI64::new(-1));
        let write_budget = Arc::new(AtomicI64::new(-1));

        let mut methods = Vec::new();
        if options.password {
            methods.push(MethodKind::Password);
        }
        if !options.authorized.is_empty() {
            methods.push(MethodKind::PublicKey);
        }
        if options.keyboard_interactive {
            methods.push(MethodKind::KeyboardInteractive);
        }
        let config = Arc::new(russh::server::Config {
            methods: MethodSet::from(&methods[..]),
            auth_rejection_time: Duration::from_millis(20),
            auth_rejection_time_initial: Some(Duration::ZERO),
            keys: vec![host_key],
            ..Default::default()
        });
        let shared = Arc::new(Shared {
            root: fs::canonicalize(&options.root).unwrap(),
            password: options.password,
            keyboard_interactive: options.keyboard_interactive,
            authorized: options.authorized,
            extensions: options.extensions,
            forwarding: options.forwarding,
            methods: MethodSet::from(&methods[..]),
            stats: stats.clone(),
            read_budget: read_budget.clone(),
            write_budget: write_budget.clone(),
        });

        let listener = rt.block_on(async { tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap() });
        let port = listener.local_addr().unwrap().port();
        rt.spawn(async move {
            let mut server = Factory { shared };
            let _ = server.run_on_socket(config, &listener).await;
        });
        TestServer { port, host_key: public, stats, read_budget, write_budget, _rt: rt }
    }
}

struct Factory {
    shared: Arc<Shared>,
}

impl russh::server::Server for Factory {
    type Handler = Conn;

    fn new_client(&mut self, _: Option<std::net::SocketAddr>) -> Conn {
        Conn { shared: self.shared.clone(), channels: HashMap::new(), ptys: HashMap::new(), shells: Vec::new() }
    }
}

impl Conn {
    /// Rechaza dejando probar otra vez, como hace OpenSSH.
    fn reject(&self) -> Auth {
        Auth::Reject { proceed_with_methods: Some(self.shared.methods.clone()), partial_success: false }
    }
}

struct Conn {
    shared: Arc<Shared>,
    channels: HashMap<ChannelId, Channel<Msg>>,
    ptys: HashMap<ChannelId, (String, u32, u32)>,
    shells: Vec<ChannelId>,
}

impl russh::server::Handler for Conn {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        self.shared.stats.password_attempts.fetch_add(1, Ordering::Relaxed);
        Ok(if self.shared.password && user == USER && password == PASSWORD { Auth::Accept } else { self.reject() })
    }

    async fn auth_publickey(&mut self, user: &str, key: VerifiedPublicKey<'_>) -> Result<Auth, Self::Error> {
        let known = self.shared.authorized.iter().any(|k| k.key_data() == key.public_key.key_data());
        Ok(if user == USER && known { Auth::Accept } else { self.reject() })
    }

    async fn auth_keyboard_interactive<'a>(&mut self, user: &str, _submethods: &str, response: Option<Response<'a>>) -> Result<Auth, Self::Error> {
        if !self.shared.keyboard_interactive {
            return Ok(Auth::reject());
        }
        Ok(match response {
            None => Auth::Partial { name: "Prueba".into(), instructions: "Introduce el código".into(), prompts: vec![(KBD_PROMPT.into(), false)].into() },
            Some(mut answers) => {
                let first = answers.next();
                if user == USER && first.as_deref() == Some(KBD_ANSWER.as_bytes()) { Auth::Accept } else { self.reject() }
            }
        })
    }

    async fn channel_open_session(&mut self, channel: Channel<Msg>, reply: ChannelOpenHandle, _session: &mut Session) -> Result<(), Self::Error> {
        self.channels.insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }

    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<Msg>,
        host_to_connect: &str,
        port_to_connect: u32,
        _originator_address: &str,
        _originator_port: u32,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        if !self.shared.forwarding {
            reply.reject(ChannelOpenFailure::AdministrativelyProhibited).await;
            return Ok(());
        }
        match tokio::net::TcpStream::connect((host_to_connect, port_to_connect as u16)).await {
            Ok(mut socket) => {
                self.shared.stats.forwards.fetch_add(1, Ordering::Relaxed);
                reply.accept().await;
                tokio::spawn(async move {
                    let mut stream = channel.into_stream();
                    let _ = tokio::io::copy_bidirectional(&mut stream, &mut socket).await;
                });
            }
            Err(_) => reply.reject(ChannelOpenFailure::ConnectFailed).await,
        }
        Ok(())
    }

    async fn subsystem_request(&mut self, channel_id: ChannelId, name: &str, session: &mut Session) -> Result<(), Self::Error> {
        match (name, self.channels.remove(&channel_id)) {
            ("sftp", Some(channel)) => {
                session.channel_success(channel_id)?;
                let handler = Sftp { shared: self.shared.clone(), handles: HashMap::new(), next: 0, session: session.handle() };
                russh_sftp::server::run(channel.into_stream(), handler).await;
            }
            _ => session.channel_failure(channel_id)?,
        }
        Ok(())
    }

    async fn exec_request(&mut self, channel: ChannelId, data: &[u8], session: &mut Session) -> Result<(), Self::Error> {
        self.shared.stats.commands.lock().unwrap().push(data.to_vec());
        session.channel_success(channel)?;
        let handle = session.handle();
        let command = std::ffi::OsString::from_vec(data.to_vec());
        let root = self.shared.root.clone();
        tokio::spawn(async move {
            let output = tokio::task::spawn_blocking(move || std::process::Command::new("/bin/sh").arg("-c").arg(command).current_dir(root).output()).await;
            let code = match output {
                Ok(Ok(output)) => {
                    let _ = handle.data(channel, output.stdout).await;
                    if !output.stderr.is_empty() {
                        let _ = handle.extended_data(channel, 1, output.stderr).await;
                    }
                    output.status.code().unwrap_or(255) as u32
                }
                _ => 127,
            };
            let _ = handle.exit_status_request(channel, code).await;
            let _ = handle.eof(channel).await;
            let _ = handle.close(channel).await;
        });
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn pty_request(&mut self, channel: ChannelId, term: &str, col_width: u32, row_height: u32, _pix_width: u32, _pix_height: u32, _modes: &[(Pty, u32)], session: &mut Session) -> Result<(), Self::Error> {
        self.ptys.insert(channel, (term.to_string(), col_width, row_height));
        session.channel_success(channel)?;
        Ok(())
    }

    async fn shell_request(&mut self, channel: ChannelId, session: &mut Session) -> Result<(), Self::Error> {
        let Some((term, cols, rows)) = self.ptys.get(&channel).cloned() else {
            session.channel_failure(channel)?;
            return Ok(());
        };
        self.shells.push(channel);
        session.channel_success(channel)?;
        session.data(channel, format!("shell-de-eco TERM={term} {cols}x{rows}\r\n").into_bytes())?;
        Ok(())
    }

    async fn window_change_request(&mut self, channel: ChannelId, col_width: u32, row_height: u32, _pix_width: u32, _pix_height: u32, session: &mut Session) -> Result<(), Self::Error> {
        if self.shells.contains(&channel) {
            session.data(channel, format!("[tamaño {col_width}x{row_height}]\r\n").into_bytes())?;
        }
        Ok(())
    }

    async fn data(&mut self, channel: ChannelId, data: &[u8], session: &mut Session) -> Result<(), Self::Error> {
        if !self.shells.contains(&channel) {
            return Ok(());
        }
        if data == b"exit\r" {
            session.data(channel, b"adios\r\n".to_vec())?;
            session.exit_status_request(channel, 7)?;
            session.close(channel)?;
        } else {
            session.data(channel, data.to_vec())?;
        }
        Ok(())
    }

    async fn channel_eof(&mut self, channel: ChannelId, session: &mut Session) -> Result<(), Self::Error> {
        if self.shells.contains(&channel) {
            session.close(channel)?;
        }
        Ok(())
    }
}

enum Open {
    File(fs::File),
    Dir(Vec<File>),
}

struct Sftp {
    shared: Arc<Shared>,
    handles: HashMap<Vec<u8>, Open>,
    next: u64,
    session: russh::server::Handle,
}

fn status(id: u32) -> Status {
    Status { id, status_code: StatusCode::Ok, error_message: "Ok".into(), language_tag: "en-US".into() }
}

fn code_of(error: std::io::Error) -> StatusCode {
    match error.kind() {
        std::io::ErrorKind::NotFound => StatusCode::NoSuchFile,
        std::io::ErrorKind::PermissionDenied => StatusCode::PermissionDenied,
        _ => StatusCode::Failure,
    }
}

fn attrs_of(meta: &fs::Metadata) -> FileAttributes {
    let mut attrs = FileAttributes::from(meta);
    attrs.permissions = Some(meta.permissions().mode());
    attrs
}

fn wire_string(data: &mut &[u8]) -> Option<Vec<u8>> {
    let len = u32::from_be_bytes(data.get(..4)?.try_into().ok()?) as usize;
    let value = data.get(4..4 + len)?.to_vec();
    *data = &data[4 + len..];
    Some(value)
}

/// Gasta `amount` del presupuesto; `false` cuando se agota (corte simulado).
fn spend(budget: &AtomicI64, amount: usize) -> bool {
    let left = budget.load(Ordering::Relaxed);
    if left < 0 {
        return true;
    }
    if left == 0 {
        return false;
    }
    budget.store((left - amount as i64).max(0), Ordering::Relaxed);
    true
}

impl Sftp {
    /// Resuelve una ruta del cliente dentro de la raíz servida; lo que se salga se rechaza.
    fn resolve(&self, path: &SftpString) -> Result<PathBuf, StatusCode> {
        let raw = Path::new(std::ffi::OsStr::from_bytes(path.as_bytes()));
        let joined = if raw.is_absolute() { raw.to_path_buf() } else { self.shared.root.join(raw) };
        let mut clean = PathBuf::new();
        for part in joined.components() {
            match part {
                Component::ParentDir => {
                    clean.pop();
                }
                Component::CurDir => {}
                other => clean.push(other),
            }
        }
        if clean.starts_with(&self.shared.root) { Ok(clean) } else { Err(StatusCode::PermissionDenied) }
    }

    fn file(&mut self, handle: &SftpHandle) -> Result<&mut fs::File, StatusCode> {
        match self.handles.get_mut(handle.as_bytes()) {
            Some(Open::File(file)) => Ok(file),
            _ => Err(StatusCode::Failure),
        }
    }

    /// Simula un corte: tira la conexión entera, como una caída de red.
    async fn cut(&self) -> StatusCode {
        let _ = self.session.disconnect(russh::Disconnect::ByApplication, "corte".into(), String::new()).await;
        StatusCode::ConnectionLost
    }

    fn new_handle(&mut self, id: u32, open: Open) -> Handle {
        self.next += 1;
        let name = format!("h{}", self.next).into_bytes();
        self.handles.insert(name.clone(), open);
        Handle { id, handle: SftpHandle::from(name) }
    }

    fn apply(path: &Path, attrs: &FileAttributes) -> std::io::Result<()> {
        if let Some(mode) = attrs.permissions {
            fs::set_permissions(path, fs::Permissions::from_mode(mode & 0o7777))?;
        }
        if let Some(size) = attrs.size {
            fs::File::options().write(true).open(path)?.set_len(size)?;
        }
        if let Some(mtime) = attrs.mtime {
            let times = fs::FileTimes::new()
                .set_modified(UNIX_EPOCH + Duration::from_secs(u64::from(mtime)))
                .set_accessed(UNIX_EPOCH + Duration::from_secs(u64::from(attrs.atime.unwrap_or(mtime))));
            fs::File::open(path)?.set_times(times)?;
        }
        Ok(())
    }

    fn name(id: u32, path: &Path) -> Name {
        let attrs = fs::symlink_metadata(path).map(|m| attrs_of(&m)).unwrap_or_default();
        Name { id, files: vec![File::new(path.as_os_str().as_bytes(), attrs)] }
    }
}

impl russh_sftp::server::Handler for Sftp {
    type Error = StatusCode;

    fn unimplemented(&self) -> Self::Error {
        StatusCode::OpUnsupported
    }

    async fn init(&mut self, _version: u32, _extensions: HashMap<String, String>) -> Result<Version, Self::Error> {
        let mut version = Version::new();
        if self.shared.extensions {
            version.extensions.insert("posix-rename@openssh.com".into(), "1".into());
            version.extensions.insert("fsync@openssh.com".into(), "1".into());
        }
        Ok(version)
    }

    async fn open(&mut self, id: u32, filename: SftpString, pflags: OpenFlags, attrs: FileAttributes) -> Result<Handle, Self::Error> {
        let path = self.resolve(&filename)?;
        let mut options: fs::OpenOptions = pflags.into();
        if let Some(mode) = attrs.permissions {
            options.mode(mode & 0o7777);
        }
        let file = options.open(&path).map_err(code_of)?;
        Ok(self.new_handle(id, Open::File(file)))
    }

    async fn close(&mut self, id: u32, handle: SftpHandle) -> Result<Status, Self::Error> {
        self.handles.remove(handle.as_bytes()).map(|_| status(id)).ok_or(StatusCode::Failure)
    }

    async fn read(&mut self, id: u32, handle: SftpHandle, offset: u64, len: u32) -> Result<Data, Self::Error> {
        self.shared.stats.read_offsets.lock().unwrap().push(offset);
        let budget = self.shared.read_budget.clone();
        let file = self.file(&handle)?;
        let mut data = vec![0u8; (len as usize).min(256 * 1024)];
        file.seek(SeekFrom::Start(offset)).map_err(code_of)?;
        let mut filled = 0;
        while filled < data.len() {
            match file.read(&mut data[filled..]).map_err(code_of)? {
                0 => break,
                n => filled += n,
            }
        }
        if filled == 0 {
            return Err(StatusCode::Eof);
        }
        if !spend(&budget, filled) {
            return Err(self.cut().await);
        }
        data.truncate(filled);
        Ok(Data { id, data })
    }

    async fn write(&mut self, id: u32, handle: SftpHandle, offset: u64, data: Vec<u8>) -> Result<Status, Self::Error> {
        self.shared.stats.write_offsets.lock().unwrap().push(offset);
        if !spend(&self.shared.write_budget.clone(), data.len()) {
            return Err(self.cut().await);
        }
        let file = self.file(&handle)?;
        file.seek(SeekFrom::Start(offset)).map_err(code_of)?;
        file.write_all(&data).map_err(code_of)?;
        Ok(status(id))
    }

    async fn lstat(&mut self, id: u32, path: SftpString) -> Result<Attrs, Self::Error> {
        let meta = fs::symlink_metadata(self.resolve(&path)?).map_err(code_of)?;
        Ok(Attrs { id, attrs: attrs_of(&meta) })
    }

    async fn stat(&mut self, id: u32, path: SftpString) -> Result<Attrs, Self::Error> {
        let meta = fs::metadata(self.resolve(&path)?).map_err(code_of)?;
        Ok(Attrs { id, attrs: attrs_of(&meta) })
    }

    async fn fstat(&mut self, id: u32, handle: SftpHandle) -> Result<Attrs, Self::Error> {
        let meta = self.file(&handle)?.metadata().map_err(code_of)?;
        Ok(Attrs { id, attrs: attrs_of(&meta) })
    }

    async fn setstat(&mut self, id: u32, path: SftpString, attrs: FileAttributes) -> Result<Status, Self::Error> {
        Self::apply(&self.resolve(&path)?, &attrs).map_err(code_of)?;
        Ok(status(id))
    }

    async fn opendir(&mut self, id: u32, path: SftpString) -> Result<Handle, Self::Error> {
        let path = self.resolve(&path)?;
        let mut files = Vec::new();
        for item in fs::read_dir(&path).map_err(code_of)? {
            let item = item.map_err(code_of)?;
            let meta = fs::symlink_metadata(item.path()).map_err(code_of)?;
            files.push(File::new(item.file_name().as_bytes(), attrs_of(&meta)));
        }
        files.push(File::new(".", FileAttributes::dummy()));
        files.push(File::new("..", FileAttributes::dummy()));
        Ok(self.new_handle(id, Open::Dir(files)))
    }

    async fn readdir(&mut self, id: u32, handle: SftpHandle) -> Result<Name, Self::Error> {
        match self.handles.get_mut(handle.as_bytes()) {
            Some(Open::Dir(files)) if files.is_empty() => Err(StatusCode::Eof),
            Some(Open::Dir(files)) => {
                let rest = files.split_off(files.len().min(50));
                let batch = std::mem::replace(files, rest);
                Ok(Name { id, files: batch })
            }
            _ => Err(StatusCode::Failure),
        }
    }

    async fn remove(&mut self, id: u32, filename: SftpString) -> Result<Status, Self::Error> {
        fs::remove_file(self.resolve(&filename)?).map_err(code_of)?;
        Ok(status(id))
    }

    async fn mkdir(&mut self, id: u32, path: SftpString, attrs: FileAttributes) -> Result<Status, Self::Error> {
        let mut builder = fs::DirBuilder::new();
        if let Some(mode) = attrs.permissions {
            builder.mode(mode & 0o7777);
        }
        builder.create(self.resolve(&path)?).map_err(code_of)?;
        Ok(status(id))
    }

    async fn rmdir(&mut self, id: u32, path: SftpString) -> Result<Status, Self::Error> {
        fs::remove_dir(self.resolve(&path)?).map_err(code_of)?;
        Ok(status(id))
    }

    async fn realpath(&mut self, id: u32, path: SftpString) -> Result<Name, Self::Error> {
        let path = self.resolve(&path)?;
        let real = fs::canonicalize(&path).unwrap_or(path);
        Ok(Self::name(id, &real))
    }

    async fn rename(&mut self, id: u32, oldpath: SftpString, newpath: SftpString) -> Result<Status, Self::Error> {
        let (old, new) = (self.resolve(&oldpath)?, self.resolve(&newpath)?);
        self.shared.stats.plain_renames.fetch_add(1, Ordering::Relaxed);
        if fs::symlink_metadata(&new).is_ok() {
            return Err(StatusCode::Failure);
        }
        fs::rename(old, new).map_err(code_of)?;
        Ok(status(id))
    }

    async fn readlink(&mut self, id: u32, path: SftpString) -> Result<Name, Self::Error> {
        let target = fs::read_link(self.resolve(&path)?).map_err(code_of)?;
        Ok(Name { id, files: vec![File::new(target.as_os_str().as_bytes(), FileAttributes::default())] })
    }

    async fn extended(&mut self, id: u32, request: String, data: Vec<u8>) -> Result<Packet, Self::Error> {
        let mut rest = &data[..];
        match request.as_str() {
            "posix-rename@openssh.com" if self.shared.extensions => {
                let old = wire_string(&mut rest).ok_or(StatusCode::BadMessage)?;
                let new = wire_string(&mut rest).ok_or(StatusCode::BadMessage)?;
                let (old, new) = (self.resolve(&SftpString::from(old))?, self.resolve(&SftpString::from(new))?);
                fs::rename(old, new).map_err(code_of)?;
                self.shared.stats.posix_renames.fetch_add(1, Ordering::Relaxed);
            }
            "fsync@openssh.com" if self.shared.extensions => {
                let handle = wire_string(&mut rest).ok_or(StatusCode::BadMessage)?;
                self.file(&SftpHandle::from(handle))?.sync_all().map_err(code_of)?;
                self.shared.stats.fsyncs.fetch_add(1, Ordering::Relaxed);
            }
            _ => return Err(StatusCode::OpUnsupported),
        }
        Ok(Packet::status(id, StatusCode::Ok, "Ok", "en-US"))
    }
}
