//! Mensajes entre la aplicación y el proceso auxiliar.

use std::path::PathBuf;
use std::time::Duration;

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
    /// Decodificar una imagen y escribir en el fichero nuevo `out` una copia PNG que cabe en
    /// `max_px`.
    Image { path: PathBuf, max_px: u32, purpose: ImagePurpose, out: PathBuf },
    /// Convertir Markdown en HTML saneado.
    Markdown { text: String },
}

/// Para qué es la imagen: cambian el tope de tamaño y de memoria.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImagePurpose {
    Thumbnail,
    View,
}

/// Dimensiones de una imagen convertida por [`Request::Image`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageReply {
    /// Del original, ya orientado.
    pub width: u32,
    pub height: u32,
    /// De la copia PNG.
    pub shown_width: u32,
    pub shown_height: u32,
    pub mime: String,
}

impl Request {
    /// Tiempo máximo de reloj de las peticiones que la interfaz no puede cancelar.
    pub fn time_limit(&self) -> Option<Duration> {
        match self {
            Request::Index { .. } => Some(Duration::from_secs(120)),
            Request::ExtractOne { .. } => Some(Duration::from_secs(30 * 60)),
            Request::Image { .. } => Some(Duration::from_secs(60)),
            Request::Markdown { .. } => Some(Duration::from_secs(30)),
            _ => None,
        }
    }

    /// Tiempo máximo de CPU dentro del proceso auxiliar.
    pub(crate) fn cpu_limit(&self) -> Option<Duration> {
        match self {
            Request::Index { .. } => Some(Duration::from_secs(120)),
            Request::Image { .. } => Some(Duration::from_secs(60)),
            Request::Markdown { .. } => Some(Duration::from_secs(30)),
            _ => None,
        }
    }

    /// Borra de la memoria las contraseñas de la petición.
    pub fn wipe(&mut self) {
        use zeroize::Zeroize;
        match self {
            Request::Extract { password, options, .. } => {
                password.zeroize();
                options.password.zeroize();
            }
            Request::Index { password, .. } | Request::ExtractOne { password, .. } | Request::Test { password, .. } | Request::Edit { password, .. } => password.zeroize(),
            Request::Image { .. } | Request::Markdown { .. } => {}
        }
    }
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
    Image(ImageReply),
    Html(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Event {
    Progress(Progress),
    Done(Reply),
    /// Código de [`dux_archive::ArchiveError`] o de [`dux_view::ViewError`].
    Failed(String),
}
