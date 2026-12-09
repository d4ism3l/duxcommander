//! Panel remoto por SFTP: `SftpVfs` implementa `dux_vfs::Vfs` sobre una `Session`.
//!
//! Las rutas remotas son siempre POSIX (`/`). Los nombres se tratan como bytes: en Unix un
//! nombre que no sea UTF-8 se conserva; en Windows se pierde lo que no sea representable y `\`
//! se toma por separador. Nada sigue enlaces salvo la consulta acotada que marca los enlaces a
//! directorio al listar. Todo lo que devuelve el servidor es entrada no confiable.

use std::ffi::OsString;
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use dux_core::names::validate_component;
use dux_core::{Entry, EntryKind};
use dux_vfs::{Capabilities, Vfs, VfsError, VfsWrite, WriteOptions};
use russh_sftp::client::SftpSession;
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::client::fs::File;
use russh_sftp::protocol::{FileAttributes, FileType, OpenFlags, SftpString, StatusCode};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

use crate::SshError;
use crate::client::{Inner, Session, exec_capture, map_russh};
use crate::runtime::{self, Limits};

/// Enlaces de un listado cuyo destino se consulta para saber si es un directorio; los que
/// pasen de aquí se muestran como enlaces sin más.
pub const MAX_LINK_PROBES: usize = 256;
/// Tope de entradas que se aceptan de un solo directorio.
pub const MAX_DIR_ENTRIES: usize = 1_000_000;

const HASH_TIMEOUT: Duration = Duration::from_secs(900);
const HASH_OUTPUT_LIMIT: usize = 4096;

pub struct SftpVfs {
    sftp: Arc<SftpSession>,
    inner: Arc<Inner>,
}

fn network(error: SshError) -> VfsError {
    VfsError::Network(error.code())
}

fn map_sftp(error: SftpError) -> VfsError {
    match error {
        SftpError::Status(status) => match status.status_code {
            StatusCode::NoSuchFile => VfsError::NotFound,
            StatusCode::PermissionDenied => VfsError::PermissionDenied,
            StatusCode::OpUnsupported => VfsError::Unsupported,
            StatusCode::NoConnection | StatusCode::ConnectionLost => VfsError::Network("connection_lost".into()),
            StatusCode::BadMessage => VfsError::Network("protocol".into()),
            _ => VfsError::Io("failure".into()),
        },
        SftpError::Timeout => VfsError::Network("timeout".into()),
        SftpError::IO(_) => VfsError::Network("connection_lost".into()),
        SftpError::Limited(_) => VfsError::Io("limit".into()),
        SftpError::UnexpectedPacket | SftpError::UnexpectedBehavior(_) => VfsError::Network("protocol".into()),
    }
}

fn io_of(error: SshError) -> io::Error {
    let kind = match error {
        SshError::Timeout => io::ErrorKind::TimedOut,
        SshError::Cancelled => io::ErrorKind::Interrupted,
        _ => io::ErrorKind::ConnectionAborted,
    };
    io::Error::new(kind, error.code())
}

#[cfg(unix)]
fn path_bytes(path: &Path) -> Result<Vec<u8>, VfsError> {
    use std::os::unix::ffi::OsStrExt;
    Ok(path.as_os_str().as_bytes().to_vec())
}

#[cfg(not(unix))]
fn path_bytes(path: &Path) -> Result<Vec<u8>, VfsError> {
    Ok(path.to_str().ok_or(VfsError::InvalidName("name_encoding"))?.replace('\\', "/").into_bytes())
}

#[cfg(unix)]
fn os_string(bytes: Vec<u8>) -> OsString {
    use std::os::unix::ffi::OsStringExt;
    OsString::from_vec(bytes)
}

#[cfg(not(unix))]
fn os_string(bytes: Vec<u8>) -> OsString {
    OsString::from(String::from_utf8_lossy(&bytes).into_owned())
}

/// Ruta remota en bytes, lista para enviarla. Rechaza la vacía y la que lleva un byte nulo.
pub(crate) fn remote_path(path: &Path) -> Result<SftpString, VfsError> {
    let bytes = path_bytes(path)?;
    if bytes.is_empty() {
        return Err(VfsError::InvalidName("name_empty"));
    }
    if bytes.contains(&0) {
        return Err(VfsError::InvalidName("name_control"));
    }
    Ok(SftpString::from(bytes))
}

fn local_path(remote: SftpString) -> PathBuf {
    PathBuf::from(os_string(remote.into_bytes()))
}

/// Une un nombre a una ruta remota siempre con `/`, sea cual sea el sistema local.
pub fn join_remote(dir: &Path, name: &std::ffi::OsStr) -> PathBuf {
    let mut joined = dir.as_os_str().to_os_string();
    if !joined.to_string_lossy().ends_with('/') {
        joined.push("/");
    }
    joined.push(name);
    PathBuf::from(joined)
}

/// Cita `bytes` para un shell POSIX: entre comillas simples, con cada comilla simple cerrada,
/// escapada y reabierta. El resultado es siempre una única palabra, contenga lo que contenga.
pub fn shell_quote(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() + 2);
    out.push(b'\'');
    for byte in bytes {
        if *byte == b'\'' {
            out.extend_from_slice(b"'\\''");
        } else {
            out.push(*byte);
        }
    }
    out.push(b'\'');
    out
}

/// Orden que calcula la suma de `path` en el servidor, o `None` si el algoritmo no se conoce o
/// la ruta no se puede pasar a un shell. La ruta va citada y nunca empieza por `-`.
pub(crate) fn hash_command(path: &[u8], algorithm: &str) -> Option<(Vec<u8>, usize)> {
    let (program, hex_len) = match algorithm.to_ascii_lowercase().as_str() {
        "md5" => ("md5sum", 32),
        "sha1" => ("sha1sum", 40),
        "sha256" => ("sha256sum", 64),
        "sha512" => ("sha512sum", 128),
        _ => return None,
    };
    if path.is_empty() || path.contains(&0) {
        return None;
    }
    let mut argument = Vec::with_capacity(path.len() + 2);
    if path[0] != b'/' {
        argument.extend_from_slice(b"./");
    }
    argument.extend_from_slice(path);
    let mut command = program.as_bytes().to_vec();
    command.push(b' ');
    command.extend_from_slice(&shell_quote(&argument));
    Some((command, hex_len))
}

/// Extrae la suma de la salida de `sha256sum` y similares (que anteponen `\` cuando el nombre
/// lleva caracteres escapados). Solo acepta hexadecimal de la longitud esperada.
pub(crate) fn parse_hash_output(stdout: &[u8], hex_len: usize) -> Option<String> {
    let text = stdout.strip_prefix(b"\\").unwrap_or(stdout);
    let digest = text.get(..hex_len)?;
    let terminated = matches!(text.get(hex_len), Some(b' ') | Some(b'\n') | None);
    if !terminated || !digest.iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    Some(String::from_utf8_lossy(digest).to_ascii_lowercase())
}

fn entry_of(name: OsString, attrs: &FileAttributes, links_to_dir: bool) -> Entry {
    let display = name.to_string_lossy().into_owned();
    let kind = match attrs.file_type() {
        FileType::Dir => EntryKind::Dir,
        FileType::File => EntryKind::File,
        FileType::Symlink => EntryKind::Symlink,
        FileType::Other => EntryKind::Other,
    };
    Entry {
        hidden: display.starts_with('.'),
        name,
        display,
        kind,
        links_to_dir: kind == EntryKind::Symlink && links_to_dir,
        readonly: attrs.permissions.is_some_and(|mode| mode & 0o200 == 0),
        size: if kind == EntryKind::File { attrs.size.unwrap_or(0) } else { 0 },
        modified_ms: attrs.mtime.map(|secs| i64::from(secs) * 1000),
    }
}

struct SftpRead {
    file: File,
    inner: Arc<Inner>,
}

impl io::Read for SftpRead {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let file = &mut self.file;
        runtime::block(&self.inner.rt, self.inner.limits(), file.read(buf)).map_err(io_of)?
    }
}

struct SftpWrite {
    file: File,
    inner: Arc<Inner>,
}

impl io::Write for SftpWrite {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let file = &mut self.file;
        runtime::block(&self.inner.rt, self.inner.limits(), file.write(buf)).map_err(io_of)?
    }

    fn flush(&mut self) -> io::Result<()> {
        let file = &mut self.file;
        runtime::block(&self.inner.rt, self.inner.limits(), file.flush()).map_err(io_of)?
    }
}

impl VfsWrite for SftpWrite {
    fn finish(self: Box<Self>) -> Result<(), VfsError> {
        let SftpWrite { mut file, inner } = *self;
        runtime::block(&inner.rt, inner.limits(), async move {
            file.flush().await.map_err(|_| VfsError::Io("write".into()))?;
            match file.sync_all().await.map_err(map_sftp) {
                Ok(()) | Err(VfsError::Unsupported) => {}
                Err(error) => return Err(error),
            }
            file.shutdown().await.map_err(|_| VfsError::Io("close".into()))
        })
        .map_err(network)?
    }
}

impl SftpVfs {
    /// Abre el subsistema SFTP sobre una sesión ya autenticada.
    pub fn open(session: &Session) -> Result<Self, SshError> {
        let inner = session.inner.clone();
        let timeout = inner.operation_timeout;
        let handle = &inner.handle;
        let sftp = runtime::block(&inner.rt, Limits::timeout(timeout), async move {
            let channel = handle.channel_open_session().await.map_err(map_russh)?;
            channel.request_subsystem(true, "sftp").await.map_err(map_russh)?;
            let config = russh_sftp::client::Config { request_timeout_secs: timeout.as_secs().max(1), ..Default::default() };
            SftpSession::new_with_config(channel.into_stream(), config).await.map_err(|e| match e {
                SftpError::Timeout => SshError::Timeout,
                SftpError::IO(_) => SshError::ChannelRefused,
                _ => SshError::Protocol,
            })
        })??;
        Ok(SftpVfs { sftp: Arc::new(sftp), inner })
    }

    fn run<T>(&self, future: impl Future<Output = Result<T, SftpError>>) -> Result<T, VfsError> {
        runtime::block(&self.inner.rt, self.inner.limits(), future).map_err(network)?.map_err(map_sftp)
    }

    fn lstat(&self, path: &Path) -> Result<FileAttributes, VfsError> {
        let remote = remote_path(path)?;
        self.run(self.sftp.symlink_metadata(remote))
    }

    fn exists(&self, path: &Path) -> Result<bool, VfsError> {
        match self.lstat(path) {
            Ok(_) => Ok(true),
            Err(VfsError::NotFound) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Carpeta en la que el servidor deja al usuario al entrar (normalmente su carpeta personal).
    pub fn home_dir(&self) -> Result<PathBuf, VfsError> {
        self.run(self.sftp.canonicalize(".")).map(local_path)
    }

    /// Bits de permisos POSIX de una ruta, sin seguir un enlace final; `None` si el servidor no
    /// los da.
    pub fn permissions(&self, path: &Path) -> Result<Option<u32>, VfsError> {
        Ok(self.lstat(path)?.permissions.map(|mode| mode & 0o7777))
    }

    pub fn set_permissions(&self, path: &Path, mode: u32) -> Result<(), VfsError> {
        let remote = remote_path(path)?;
        let attrs = FileAttributes { permissions: Some(mode & 0o7777), ..FileAttributes::empty() };
        self.run(self.sftp.set_metadata(remote, attrs))
    }

    /// Crea un directorio con los permisos dados (el servidor les aplica su máscara, así que
    /// después se fijan de forma explícita).
    pub fn make_dir_with_mode(&self, path: &Path, mode: u32) -> Result<(), VfsError> {
        let remote = remote_path(path)?;
        self.run(self.sftp.create_dir(remote)).map_err(|error| self.refine_exists(path, error))?;
        self.set_permissions(path, mode)
    }

    /// Crea un fichero nuevo (falla si existe) que nace ya con los permisos dados.
    pub fn create_with_mode(&self, path: &Path, mode: u32) -> Result<Box<dyn VfsWrite>, VfsError> {
        let remote = remote_path(path)?;
        let flags = OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE;
        let attrs = FileAttributes { permissions: Some(mode & 0o7777), ..FileAttributes::empty() };
        let file = self.run(self.sftp.open_with_flags_and_attributes(remote, flags, attrs)).map_err(|error| self.refine_exists(path, error))?;
        Ok(Box::new(SftpWrite { file, inner: self.inner.clone() }))
    }

    /// Lee un fichero remoto entero negándose a pasar de `max` bytes.
    pub fn read_capped(&self, path: &Path, max: u64) -> Result<Vec<u8>, VfsError> {
        use io::Read;
        let mut out = Vec::new();
        self.open_read(path, 0)?.take(max + 1).read_to_end(&mut out).map_err(|e| VfsError::Io(e.kind().to_string()))?;
        if out.len() as u64 > max {
            return Err(VfsError::Io("too_large".into()));
        }
        Ok(out)
    }

    /// El servidor contesta `failure` sin más detalle cuando el destino ya existe: se comprueba
    /// para dar el código preciso.
    fn refine_exists(&self, path: &Path, error: VfsError) -> VfsError {
        match error {
            VfsError::Io(_) if self.exists(path).unwrap_or(false) => VfsError::AlreadyExists,
            other => other,
        }
    }
}

impl Vfs for SftpVfs {
    fn capabilities(&self) -> Capabilities {
        Capabilities { case_sensitive: true, mtime_resolution_ms: 1000, remote: true, writable: true }
    }

    fn resolve_dir(&self, path: &Path) -> Result<PathBuf, VfsError> {
        let remote = remote_path(path)?;
        let canonical = self.run(self.sftp.canonicalize(remote))?;
        let attrs = self.run(self.sftp.metadata(canonical.clone()))?;
        if !attrs.is_dir() {
            return Err(VfsError::NotADirectory);
        }
        Ok(local_path(canonical))
    }

    fn list(&self, dir: &Path) -> Result<Vec<Entry>, VfsError> {
        let remote = remote_path(dir)?;
        let listing = self.run(self.sftp.read_dir(remote.clone())).map_err(|error| match error {
            VfsError::Io(_) if self.lstat(dir).is_ok_and(|a| !a.is_dir() && !a.is_symlink()) => VfsError::NotADirectory,
            other => other,
        })?;
        let mut entries = Vec::new();
        let mut probes = 0;
        for item in listing {
            if entries.len() >= MAX_DIR_ENTRIES {
                return Err(VfsError::Io("too_many_entries".into()));
            }
            let name = item.file_name().into_bytes();
            if name.is_empty() || name.contains(&b'/') || name.contains(&0) {
                continue;
            }
            let attrs = item.metadata();
            let mut links_to_dir = false;
            if attrs.is_symlink() && probes < MAX_LINK_PROBES {
                probes += 1;
                links_to_dir = self.run(self.sftp.metadata(remote.join(&name))).is_ok_and(|target| target.is_dir());
            }
            entries.push(entry_of(os_string(name), &attrs, links_to_dir));
        }
        Ok(entries)
    }

    fn stat(&self, path: &Path) -> Result<Entry, VfsError> {
        let attrs = self.lstat(path)?;
        let links_to_dir = attrs.is_symlink() && self.run(self.sftp.metadata(remote_path(path)?)).is_ok_and(|target| target.is_dir());
        let name = path.file_name().map(|n| n.to_os_string()).unwrap_or_default();
        Ok(entry_of(name, &attrs, links_to_dir))
    }

    fn read_link(&self, path: &Path) -> Result<PathBuf, VfsError> {
        let remote = remote_path(path)?;
        self.run(self.sftp.read_link(remote)).map(local_path)
    }

    fn open_read(&self, path: &Path, offset: u64) -> Result<Box<dyn io::Read + Send>, VfsError> {
        if self.lstat(path)?.is_dir() {
            return Err(VfsError::Io("is_a_directory".into()));
        }
        let remote = remote_path(path)?;
        let file = self.run(async {
            let mut file = self.sftp.open(remote).await?;
            if offset > 0 {
                file.seek(io::SeekFrom::Start(offset)).await?;
            }
            Ok(file)
        })?;
        Ok(Box::new(SftpRead { file, inner: self.inner.clone() }))
    }

    fn open_write(&self, path: &Path, options: WriteOptions) -> Result<Box<dyn VfsWrite>, VfsError> {
        let remote = remote_path(path)?;
        let mut flags = OpenFlags::WRITE;
        if options.create_new {
            flags |= OpenFlags::CREATE | OpenFlags::EXCLUDE;
        } else if options.append {
            flags |= OpenFlags::CREATE;
        } else {
            flags |= OpenFlags::CREATE | OpenFlags::TRUNCATE;
        }
        let file = self
            .run(async {
                let mut file = self.sftp.open_with_flags(remote, flags).await?;
                if options.append {
                    let size = file.metadata().await?.size.unwrap_or(0);
                    file.seek(io::SeekFrom::Start(size)).await?;
                }
                Ok(file)
            })
            .map_err(|error| if options.create_new { self.refine_exists(path, error) } else { error })?;
        Ok(Box::new(SftpWrite { file, inner: self.inner.clone() }))
    }

    fn make_dir(&self, dir: &Path, name: &str) -> Result<PathBuf, VfsError> {
        validate_component(name).map_err(|e| VfsError::InvalidName(e.code()))?;
        let target = join_remote(dir, std::ffi::OsStr::new(name));
        let remote = remote_path(&target)?;
        self.run(self.sftp.create_dir(remote)).map_err(|error| self.refine_exists(&target, error))?;
        Ok(target)
    }

    fn rename(&self, from: &Path, to: &Path, replace: bool) -> Result<(), VfsError> {
        let (old, new) = (remote_path(from)?, remote_path(to)?);
        if !replace {
            if self.exists(to)? {
                return Err(VfsError::AlreadyExists);
            }
            return self.run(self.sftp.rename(old, new)).map_err(|error| self.refine_exists(to, error));
        }
        if self.run(self.sftp.posix_rename(old.clone(), new.clone()))? {
            return Ok(());
        }
        match self.run(self.sftp.rename(old.clone(), new.clone())) {
            Err(VfsError::Io(_)) if self.exists(to)? => {
                self.run(self.sftp.remove_file(new.clone()))?;
                self.run(self.sftp.rename(old, new))
            }
            other => other,
        }
    }

    fn remove_file(&self, path: &Path) -> Result<(), VfsError> {
        let remote = remote_path(path)?;
        self.run(self.sftp.remove_file(remote))
    }

    fn remove_dir(&self, path: &Path) -> Result<(), VfsError> {
        if !self.lstat(path)?.is_dir() {
            return Err(VfsError::NotADirectory);
        }
        let remote = remote_path(path)?;
        self.run(self.sftp.remove_dir(remote.clone())).map_err(|error| match error {
            VfsError::Io(_) if self.run(self.sftp.read_dir(remote)).is_ok_and(|mut listing| listing.next().is_some()) => VfsError::NotEmpty,
            other => other,
        })
    }

    fn set_modified(&self, path: &Path, modified_ms: i64) -> Result<(), VfsError> {
        let remote = remote_path(path)?;
        let mtime = u32::try_from(modified_ms.div_euclid(1000).max(0)).unwrap_or(u32::MAX);
        let atime = self.run(self.sftp.metadata(remote.clone()))?.atime.unwrap_or(mtime);
        let attrs = FileAttributes { atime: Some(atime), mtime: Some(mtime), ..FileAttributes::empty() };
        self.run(self.sftp.set_metadata(remote, attrs))
    }

    fn hash(&self, path: &Path, algorithm: &str) -> Result<Option<String>, VfsError> {
        let Some((command, hex_len)) = hash_command(&path_bytes(path)?, algorithm) else { return Ok(None) };
        let handle = &self.inner.handle;
        let output = runtime::block(&self.inner.rt, Limits::timeout(HASH_TIMEOUT), exec_capture(handle, command, HASH_OUTPUT_LIMIT));
        match output {
            Ok(Ok(output)) if output.exit_status == Some(0) && !output.truncated => Ok(parse_hash_output(&output.stdout, hex_len)),
            Ok(Err(SshError::ConnectionLost)) => Err(VfsError::Network("connection_lost".into())),
            _ => Ok(None),
        }
    }
}

impl Session {
    /// Abre un panel SFTP sobre esta sesión.
    pub fn sftp(&self) -> Result<SftpVfs, SshError> {
        SftpVfs::open(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn citar_para_el_shell_encierra_todo_en_una_palabra() {
        assert_eq!(shell_quote(b"simple"), b"'simple'");
        assert_eq!(shell_quote(b"con espacio"), b"'con espacio'");
        assert_eq!(shell_quote(b"it's"), b"'it'\\''s'");
        assert_eq!(shell_quote(b"$(rm -rf /)`id`;&|"), b"'$(rm -rf /)`id`;&|'");
        assert_eq!(shell_quote(b"a\nb"), b"'a\nb'");
        assert_eq!(shell_quote(b""), b"''");
        assert_eq!(shell_quote(b"'''"), b"''\\'''\\'''\\'''");
    }

    #[test]
    fn la_orden_de_suma_nunca_deja_un_nombre_que_empiece_por_guion() {
        assert_eq!(hash_command(b"/tmp/a b", "sha256").unwrap(), (b"sha256sum '/tmp/a b'".to_vec(), 64));
        assert_eq!(hash_command(b"-rf", "MD5").unwrap(), (b"md5sum './-rf'".to_vec(), 32));
        assert_eq!(hash_command(b"--help", "sha1").unwrap().0, b"sha1sum './--help'".to_vec());
        assert!(hash_command(b"/x", "crc32").is_none());
        assert!(hash_command(b"/x; rm -rf /", "sha256sum; id").is_none());
        assert!(hash_command(b"/a\0b", "sha256").is_none());
        assert!(hash_command(b"", "sha256").is_none());
    }

    #[test]
    fn la_salida_de_la_suma_se_valida_antes_de_aceptarla() {
        let hex = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        assert_eq!(parse_hash_output(format!("{hex}  /tmp/x\n").as_bytes(), 64).as_deref(), Some(hex));
        assert_eq!(parse_hash_output(format!("\\{hex}  /tmp/a\\nb\n").as_bytes(), 64).as_deref(), Some(hex));
        assert_eq!(parse_hash_output(format!("{}  x\n", hex.to_uppercase()).as_bytes(), 64).as_deref(), Some(hex));
        assert_eq!(parse_hash_output(hex.as_bytes(), 64).as_deref(), Some(hex));
        assert_eq!(parse_hash_output(b"sha256sum: x: No such file\n", 64), None);
        assert_eq!(parse_hash_output(format!("{hex}ff  x").as_bytes(), 64), None);
        assert_eq!(parse_hash_output(&hex.as_bytes()[..40], 64), None);
        assert_eq!(parse_hash_output(b"", 64), None);
    }

    #[test]
    fn las_rutas_remotas_se_unen_con_barra_y_rechazan_el_byte_nulo() {
        assert_eq!(join_remote(Path::new("/home/ana"), std::ffi::OsStr::new("x")), PathBuf::from("/home/ana/x"));
        assert_eq!(join_remote(Path::new("/"), std::ffi::OsStr::new("x")), PathBuf::from("/x"));
        assert!(matches!(remote_path(Path::new("")), Err(VfsError::InvalidName(_))));
        assert!(matches!(remote_path(Path::new("/a\0b")), Err(VfsError::InvalidName(_))));
        assert_eq!(remote_path(Path::new("/a/b")).unwrap().as_bytes(), b"/a/b");
    }
}
