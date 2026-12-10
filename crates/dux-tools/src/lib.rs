//! Herramientas de un gestor de doble panel: renombrado múltiple, comparación y sincronización
//! de carpetas, sumas de verificación, partir/unir y codificar/decodificar ficheros.
//!
//! Lógica pura, sin interfaz ni estado global. Reglas comunes a todos los módulos: nunca se
//! siguen enlaces simbólicos al recorrer, nada se sobrescribe salvo que se pida de forma
//! explícita, todo lo que se escribe pasa por un temporal en la misma carpeta, el trabajo largo
//! se puede cancelar con un `AtomicBool` y los errores salen como códigos estables.

pub mod checksum;
pub mod codec;
pub mod compare;
pub mod rename;
pub mod split;
pub mod sync;

mod fsutil;

use serde::{Deserialize, Serialize};

/// Error de una herramienta. `code()` da el código estable que traduce la interfaz.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ToolError {
    #[error("cancelled")]
    Cancelled,
    #[error("not_found")]
    NotFound,
    #[error("permission_denied")]
    PermissionDenied,
    #[error("already_exists")]
    AlreadyExists,
    #[error("storage_full")]
    StorageFull,
    /// Entrada rechazada; el texto es ya el código (`invalid_template`, `crc_mismatch`...).
    #[error("{0}")]
    Invalid(&'static str),
    #[error("io:{0}")]
    Io(String),
    /// Fallo de red de un proveedor remoto, con su código.
    #[error("network:{0}")]
    Network(String),
}

impl ToolError {
    pub fn code(&self) -> String {
        self.to_string()
    }
}

impl From<std::io::Error> for ToolError {
    fn from(e: std::io::Error) -> Self {
        use std::io::ErrorKind::*;
        match e.kind() {
            NotFound => ToolError::NotFound,
            PermissionDenied => ToolError::PermissionDenied,
            AlreadyExists => ToolError::AlreadyExists,
            StorageFull => ToolError::StorageFull,
            other => ToolError::Io(other.to_string()),
        }
    }
}

impl From<dux_vfs::VfsError> for ToolError {
    fn from(e: dux_vfs::VfsError) -> Self {
        use dux_vfs::VfsError::*;
        match e {
            NotFound => ToolError::NotFound,
            PermissionDenied => ToolError::PermissionDenied,
            AlreadyExists => ToolError::AlreadyExists,
            NotADirectory => ToolError::Invalid("not_a_directory"),
            NotEmpty => ToolError::Invalid("not_empty"),
            Unsupported => ToolError::Invalid("unsupported"),
            InvalidName(_) => ToolError::Invalid("invalid_name"),
            Network(code) => ToolError::Network(code),
            Io(kind) => ToolError::Io(kind),
        }
    }
}

/// Fallo de un elemento concreto dentro de un trabajo que sigue o se detiene.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemError {
    pub path: String,
    pub code: String,
}

impl ItemError {
    pub(crate) fn new(path: &std::path::Path, error: &ToolError) -> Self {
        Self {
            path: path.to_string_lossy().into_owned(),
            code: error.code(),
        }
    }
}

/// Avance de un trabajo. Un total a cero significa «todavía no se sabe».
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Progress {
    pub files_done: u64,
    pub files_total: u64,
    pub bytes_done: u64,
    pub bytes_total: u64,
}
