//! Acceso a ficheros detrás de un único contrato (`Vfs`), para que el panel no distinga
//! entre disco local, comprimidos o remotos.

mod local;

use std::path::{Path, PathBuf};

use dux_core::Entry;

pub use local::{LocalVfs, entry_of};

#[derive(Debug, thiserror::Error)]
pub enum VfsError {
    #[error("not_found")]
    NotFound,
    #[error("permission_denied")]
    PermissionDenied,
    #[error("not_a_directory")]
    NotADirectory,
    #[error("already_exists")]
    AlreadyExists,
    #[error("not_empty")]
    NotEmpty,
    #[error("unsupported")]
    Unsupported,
    #[error("network:{0}")]
    Network(String),
    #[error("invalid_name:{0}")]
    InvalidName(&'static str),
    #[error("io:{0}")]
    Io(String),
}

impl VfsError {
    /// Código estable para la interfaz; el texto lo traduce el frontend.
    pub fn code(&self) -> String {
        self.to_string()
    }
}

impl From<std::io::Error> for VfsError {
    fn from(e: std::io::Error) -> Self {
        use std::io::ErrorKind::*;
        match e.kind() {
            NotFound => VfsError::NotFound,
            PermissionDenied => VfsError::PermissionDenied,
            NotADirectory => VfsError::NotADirectory,
            AlreadyExists => VfsError::AlreadyExists,
            DirectoryNotEmpty => VfsError::NotEmpty,
            _ => VfsError::Io(e.kind().to_string()),
        }
    }
}

/// Lo que un proveedor sabe hacer o garantiza; la interfaz y las herramientas se adaptan a ello.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capabilities {
    /// `false` en sistemas que no distinguen mayúsculas (Windows, FAT, algunos servidores).
    pub case_sensitive: bool,
    /// Precisión de las fechas de modificación, en milisegundos (FTP suele dar 60 000 o 1 000).
    pub mtime_resolution_ms: u64,
    /// El proveedor es remoto: leer es caro y los errores de red son posibles.
    pub remote: bool,
    /// Admite escritura.
    pub writable: bool,
}

/// Cómo abrir un fichero para escribir.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WriteOptions {
    /// Fallar con `already_exists` si el fichero ya está.
    pub create_new: bool,
    /// Continuar al final de un fichero existente (reanudar una transferencia).
    pub append: bool,
}

/// Un fichero abierto para escritura. `finish` confirma los datos; soltarlo sin llamarla
/// equivale a abandonar la escritura.
pub trait VfsWrite: std::io::Write + Send {
    fn finish(self: Box<Self>) -> Result<(), VfsError>;
}

/// Contrato único de acceso a ficheros: disco local, remoto (SFTP, FTP) o comprimido.
/// Es síncrono: un proveedor remoto bloquea el hilo que llama, que nunca es el de la interfaz.
/// Ningún método sigue enlaces simbólicos salvo que lo diga.
pub trait Vfs: Send + Sync {
    fn capabilities(&self) -> Capabilities;
    /// Ruta canónica de `path`, que debe ser un directorio.
    fn resolve_dir(&self, path: &Path) -> Result<PathBuf, VfsError>;
    /// Entradas de un directorio, sin ordenar. Un fallo es un error: nunca una lista vacía.
    fn list(&self, dir: &Path) -> Result<Vec<Entry>, VfsError>;
    /// Metadatos de una ruta, sin seguir un enlace final.
    fn stat(&self, path: &Path) -> Result<Entry, VfsError>;
    fn read_link(&self, path: &Path) -> Result<PathBuf, VfsError>;
    /// Abre un fichero para leer desde `offset`.
    fn open_read(&self, path: &Path, offset: u64) -> Result<Box<dyn std::io::Read + Send>, VfsError>;
    fn open_write(&self, path: &Path, options: WriteOptions) -> Result<Box<dyn VfsWrite>, VfsError>;
    /// Crea un directorio hijo de `dir`. `name` es un único componente ya validado.
    fn make_dir(&self, dir: &Path, name: &str) -> Result<PathBuf, VfsError>;
    /// Renombra dentro del mismo proveedor. Con `replace = false` no pisa un destino existente.
    fn rename(&self, from: &Path, to: &Path, replace: bool) -> Result<(), VfsError>;
    fn remove_file(&self, path: &Path) -> Result<(), VfsError>;
    /// Quita un directorio vacío.
    fn remove_dir(&self, path: &Path) -> Result<(), VfsError>;
    fn set_modified(&self, path: &Path, modified_ms: i64) -> Result<(), VfsError>;
    /// Suma del fichero calculada por el propio proveedor (`sha256`, `md5`...), en hexadecimal.
    /// `Ok(None)` si no sabe hacerlo sin transferir el fichero.
    fn hash(&self, _path: &Path, _algorithm: &str) -> Result<Option<String>, VfsError> {
        Ok(None)
    }
}
