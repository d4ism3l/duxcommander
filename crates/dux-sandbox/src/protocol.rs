//! Mensajes entre la aplicación y el proceso auxiliar.

use std::path::PathBuf;

use dux_archive::{Change, Entry, ExtractOptions, Format, Outcome, Progress, TestReport};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Request {
    /// Abrir y devolver el índice entero.
    Index { path: PathBuf, password: Option<String> },
    /// Extraer las entradas elegidas (`""` es todo) dentro de `dest`.
    Extract { path: PathBuf, password: Option<String>, selection: Vec<String>, dest: PathBuf, options: ExtractOptions },
    /// Escribir una sola entrada en el fichero nuevo `out`.
    ExtractOne { path: PathBuf, password: Option<String>, inner: String, out: PathBuf },
    /// Descomprimir todo sin escribir y comprobar las sumas.
    Test { path: PathBuf, password: Option<String> },
    /// Cambiar el contenido y reescribir el comprimido.
    Edit { path: PathBuf, password: Option<String>, change: Change },
}

/// Índice de un comprimido, ya validado por `dux-archive`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listing {
    pub format: Format,
    /// Cada carpeta antes que su contenido.
    pub entries: Vec<Entry>,
    /// Entradas que no se admitieron.
    pub rejected: u64,
    pub encrypted: bool,
    /// Se puede editar (ZIP, 7z o TAR de un solo volumen).
    pub writable: bool,
    pub parts: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Reply {
    Index(Listing),
    Outcome(Outcome),
    Bytes(u64),
    Test(TestReport),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Event {
    Progress(Progress),
    Done(Reply),
    /// Código de [`dux_archive::ArchiveError`].
    Failed(String),
}
