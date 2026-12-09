//! Acceso a ficheros detrás de un único contrato (`Vfs`), para que el panel no distinga
//! entre disco local, comprimidos o remotos.

mod local;

use std::path::{Path, PathBuf};

use dux_core::Entry;

pub use local::LocalVfs;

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
            _ => VfsError::Io(e.kind().to_string()),
        }
    }
}

pub trait Vfs: Send + Sync {
    /// Ruta canónica de `path`, que debe ser un directorio.
    fn resolve_dir(&self, path: &Path) -> Result<PathBuf, VfsError>;
    /// Entradas de un directorio, sin ordenar.
    fn list(&self, dir: &Path) -> Result<Vec<Entry>, VfsError>;
    /// Crea un directorio hijo de `dir`. `name` es un único componente ya validado.
    fn make_dir(&self, dir: &Path, name: &str) -> Result<PathBuf, VfsError>;
}
