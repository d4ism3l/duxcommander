//! `FtpVfs`: el panel remoto por FTP/FTPS detrás del contrato `dux_vfs::Vfs`.

use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use dux_core::names::validate_component;
use dux_core::{Entry, EntryKind};
use dux_vfs::{Capabilities, Vfs, VfsError, VfsWrite, WriteOptions};

use crate::error::FtpError;
use crate::profile::Profile;
use crate::remote::{join, remote_path, to_path};
use crate::secret::PasswordSource;
use crate::session::{FtpOptions, Lease, Shared, Transfer};

/// Lo que el servidor anunció al conectar, para que la interfaz sepa qué puede ofrecer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerFeatures {
    /// Listados exactos con MLSD (fechas en UTC con precisión de segundos).
    pub mlsd: bool,
    /// Se puede fijar la fecha de modificación (MFMT).
    pub mfmt: bool,
    /// Fecha exacta de un fichero con MDTM.
    pub mdtm: bool,
    /// El servidor dice ser Windows (nombres sin distinción de mayúsculas).
    pub windows: bool,
    /// Algoritmos de suma que calcula el servidor (`sha256`, `md5`...).
    pub hashes: Vec<String>,
}

/// Un servidor FTP/FTPS como proveedor de ficheros.
///
/// El contrato `Vfs` es síncrono y una conexión de control FTP solo atiende una orden o una
/// transferencia a la vez, así que el acceso se serializa: cada operación toma una sesión de un
/// almacén acotado (`FtpOptions::max_connections`, 2 por defecto) y la devuelve al acabar. Un
/// fichero abierto con `open_read` u `open_write` retiene su sesión hasta que se lee entero, se
/// llama a `finish` o se suelta; mientras tanto las demás operaciones usan otra sesión o
/// esperan (hasta `io_timeout`, y entonces fallan con `network:busy`). Para transferir varios
/// ficheros en paralelo hacen falta varias conexiones: súbase `max_connections` o pídase un
/// proveedor independiente con [`FtpVfs::clone_connection`].
///
/// Las rutas son absolutas en el servidor (`/pub/datos`). Las fechas son UTC:
/// `capabilities().mtime_resolution_ms` vale 1000 si el servidor ofrece MLSD y 60 000 si solo
/// hay LIST (que además da la hora en el huso del servidor, aquí leída como UTC, y solo el día
/// para ficheros de más de seis meses); `stat` afina la fecha de un fichero con MDTM cuando
/// existe.
pub struct FtpVfs {
    pub(crate) shared: Arc<Shared>,
}

impl FtpVfs {
    /// Conecta e identifica una primera sesión, de modo que los errores de TLS, de certificado
    /// (`tls_untrusted:<huella>`) o de credenciales salen aquí. Con `tls = "none"` y sin
    /// `allow_plaintext` falla con `tls_required` sin abrir ninguna conexión.
    pub fn connect(profile: Profile, options: FtpOptions, password: Arc<dyn PasswordSource>) -> Result<FtpVfs, FtpError> {
        let shared = Shared::new(profile, options, password)?;
        drop(shared.acquire()?);
        Ok(FtpVfs { shared })
    }

    /// Otro proveedor para el mismo perfil con sus propias conexiones, para trabajar en
    /// paralelo sin esperar a este.
    pub fn clone_connection(&self) -> Result<FtpVfs, FtpError> {
        FtpVfs::connect(self.shared.profile.clone(), self.shared.options.clone(), self.shared.password_source())
    }

    pub fn profile(&self) -> &Profile {
        &self.shared.profile
    }

    pub fn features(&self) -> ServerFeatures {
        match self.shared.info() {
            Some(info) => {
                let mut hashes: Vec<String> = info.x_hashes.iter().map(|x| x.trim_start_matches('X').to_ascii_lowercase()).collect();
                hashes.extend(info.hash_algorithms.iter().map(|a| a.replace('-', "").to_ascii_lowercase()));
                hashes.sort();
                hashes.dedup();
                ServerFeatures { mlsd: info.mlsd, mfmt: info.mfmt, mdtm: info.mdtm, windows: info.windows, hashes }
            }
            None => ServerFeatures { mlsd: false, mfmt: false, mdtm: false, windows: false, hashes: Vec::new() },
        }
    }

    /// Carpeta en la que abrir el panel: la del perfil si la tiene, o la que dio el servidor.
    pub fn initial_dir(&self) -> Result<PathBuf, FtpError> {
        let wanted = self.shared.profile.initial_dir.clone();
        if wanted.is_empty() {
            return Ok(to_path(&self.shared.info().map(|info| info.home).unwrap_or_else(|| "/".to_owned())));
        }
        let wanted = remote_path(Path::new(&wanted))?;
        self.shared.run(|session| session.resolve_dir(&wanted)).map(|dir| to_path(&dir))
    }

    /// Envía NOOP por las conexiones que no están en uso para que el servidor no las cierre por
    /// inactividad; la aplicación lo llama con un temporizador. Devuelve cuántas siguen vivas.
    /// Aunque no se llame, una conexión caída se detecta y se repone sola al usarla.
    pub fn keepalive(&self) -> usize {
        self.shared.keepalive()
    }

    /// Cierra las conexiones que no están en uso. La siguiente operación vuelve a conectar.
    pub fn disconnect(&self) {
        self.shared.disconnect();
    }

    fn run<T>(&self, path: &Path, mut operation: impl FnMut(&mut crate::session::Session, &str) -> Result<T, FtpError>) -> Result<T, VfsError> {
        let remote = remote_path(path)?;
        Ok(self.shared.run(|session| operation(session, &remote))?)
    }
}

fn to_io(error: FtpError) -> io::Error {
    let kind = match &error {
        FtpError::Vfs(VfsError::Network(code)) if code == "timeout" => ErrorKind::TimedOut,
        FtpError::Vfs(VfsError::Network(_)) => ErrorKind::ConnectionAborted,
        FtpError::Vfs(VfsError::NotFound) => ErrorKind::NotFound,
        FtpError::Vfs(VfsError::PermissionDenied) => ErrorKind::PermissionDenied,
        _ => ErrorKind::Other,
    };
    io::Error::new(kind, error.code())
}

fn transport_error(error: &io::Error) -> io::Error {
    let code = if matches!(error.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) { "timeout" } else { "connection_lost" };
    to_io(FtpError::network(code))
}

/// Lectura de un fichero remoto. Al llegar al final confirma la transferencia con el servidor;
/// si se suelta antes, la aborta (ABOR) para dejar la sesión utilizable.
struct FtpRead {
    transfer: Option<Transfer>,
    lease: Option<Lease>,
}

impl Read for FtpRead {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let Some(transfer) = self.transfer.as_mut() else { return Ok(0) };
        if buf.is_empty() {
            return Ok(0);
        }
        match transfer.read(buf) {
            Ok(read) if read > 0 => Ok(read),
            Err(error) if error.kind() == ErrorKind::Interrupted => Err(error),
            Ok(_) => self.end(None),
            Err(error) if error.kind() == ErrorKind::UnexpectedEof => self.end(None),
            Err(error) => self.end(Some(error)),
        }
    }
}

impl FtpRead {
    fn end(&mut self, failure: Option<io::Error>) -> io::Result<usize> {
        let (Some(transfer), Some(mut lease)) = (self.transfer.take(), self.lease.take()) else { return Ok(0) };
        match failure {
            None => lease.finish(transfer).map(|()| 0).map_err(to_io),
            Some(error) => {
                lease.discard(transfer);
                Err(transport_error(&error))
            }
        }
    }
}

impl Drop for FtpRead {
    fn drop(&mut self) {
        if let (Some(transfer), Some(mut lease)) = (self.transfer.take(), self.lease.take()) {
            lease.abort(transfer);
        }
    }
}

/// Escritura de un fichero remoto. `finish` cierra el canal de datos y espera el visto bueno
/// del servidor; soltarla sin `finish` aborta la subida (lo ya enviado queda en el servidor).
struct FtpWrite {
    transfer: Option<Transfer>,
    lease: Option<Lease>,
}

impl Write for FtpWrite {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let Some(transfer) = self.transfer.as_mut() else { return Err(to_io(FtpError::network("connection_lost"))) };
        match transfer.write(buf) {
            Ok(written) => Ok(written),
            Err(error) if error.kind() == ErrorKind::Interrupted => Err(error),
            Err(error) => {
                if let (Some(transfer), Some(mut lease)) = (self.transfer.take(), self.lease.take()) {
                    lease.discard(transfer);
                }
                Err(transport_error(&error))
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self.transfer.as_mut() {
            Some(transfer) => transfer.flush(),
            None => Ok(()),
        }
    }
}

impl VfsWrite for FtpWrite {
    fn finish(mut self: Box<Self>) -> Result<(), VfsError> {
        let (Some(mut transfer), Some(mut lease)) = (self.transfer.take(), self.lease.take()) else {
            return Err(VfsError::Network("connection_lost".into()));
        };
        if transfer.flush().is_err() {
            lease.discard(transfer);
            return Err(VfsError::Network("connection_lost".into()));
        }
        Ok(lease.finish(transfer)?)
    }
}

impl Drop for FtpWrite {
    fn drop(&mut self) {
        if let (Some(transfer), Some(mut lease)) = (self.transfer.take(), self.lease.take()) {
            lease.abort(transfer);
        }
    }
}

impl Vfs for FtpVfs {
    fn capabilities(&self) -> Capabilities {
        let info = self.shared.info();
        Capabilities {
            case_sensitive: !info.as_ref().is_some_and(|i| i.windows),
            mtime_resolution_ms: if info.as_ref().is_some_and(|i| i.mlsd) { 1000 } else { 60_000 },
            remote: true,
            writable: true,
        }
    }

    fn resolve_dir(&self, path: &Path) -> Result<PathBuf, VfsError> {
        self.run(path, |session, remote| session.resolve_dir(remote)).map(|dir| to_path(&dir))
    }

    fn list(&self, dir: &Path) -> Result<Vec<Entry>, VfsError> {
        let listed = self.run(dir, |session, remote| session.list(remote))?;
        Ok(listed.into_iter().map(|l| l.entry).collect())
    }

    fn stat(&self, path: &Path) -> Result<Entry, VfsError> {
        self.run(path, |session, remote| session.stat(remote)).map(|l| l.entry)
    }

    fn read_link(&self, path: &Path) -> Result<PathBuf, VfsError> {
        let listed = self.run(path, |session, remote| session.stat(remote))?;
        if listed.entry.kind != EntryKind::Symlink {
            return Err(VfsError::Io("not_a_link".into()));
        }
        listed.link_target.map(PathBuf::from).ok_or(VfsError::Unsupported)
    }

    fn open_read(&self, path: &Path, offset: u64) -> Result<Box<dyn Read + Send>, VfsError> {
        let remote = remote_path(path)?;
        let (lease, transfer) = self.shared.begin(|session| session.retrieve(&remote, offset))?;
        Ok(Box::new(FtpRead { transfer: Some(transfer), lease: Some(lease) }))
    }

    /// FTP no tiene creación exclusiva: con `create_new` se comprueba antes que el fichero no
    /// exista, lo que deja una ventana entre la comprobación y la subida. `append` usa APPE.
    fn open_write(&self, path: &Path, options: WriteOptions) -> Result<Box<dyn VfsWrite>, VfsError> {
        let remote = remote_path(path)?;
        if options.create_new {
            match self.shared.run(|session| session.stat(&remote)) {
                Ok(_) => return Err(VfsError::AlreadyExists),
                Err(error) if error.is_not_found() => {}
                Err(error) => return Err(error.into()),
            }
        }
        let (lease, transfer) = self.shared.begin(|session| session.store(&remote, options.append))?;
        Ok(Box::new(FtpWrite { transfer: Some(transfer), lease: Some(lease) }))
    }

    fn make_dir(&self, dir: &Path, name: &str) -> Result<PathBuf, VfsError> {
        validate_component(name).map_err(|e| VfsError::InvalidName(e.code()))?;
        let target = join(&remote_path(dir)?, name);
        self.shared.run(|session| session.make_dir(&target))?;
        Ok(to_path(&target))
    }

    fn rename(&self, from: &Path, to: &Path, replace: bool) -> Result<(), VfsError> {
        let to = remote_path(to)?;
        self.run(from, |session, from| session.rename(from, &to, replace))
    }

    fn remove_file(&self, path: &Path) -> Result<(), VfsError> {
        self.run(path, |session, remote| session.remove_file(remote))
    }

    fn remove_dir(&self, path: &Path) -> Result<(), VfsError> {
        self.run(path, |session, remote| session.remove_dir(remote))
    }

    /// Con MFMT, que trabaja en segundos enteros (UTC). Sin MFMT, `unsupported`.
    fn set_modified(&self, path: &Path, modified_ms: i64) -> Result<(), VfsError> {
        self.run(path, |session, remote| session.set_modified(remote, modified_ms))
    }

    fn hash(&self, path: &Path, algorithm: &str) -> Result<Option<String>, VfsError> {
        self.run(path, |session, remote| session.hash(remote, algorithm))
    }
}
