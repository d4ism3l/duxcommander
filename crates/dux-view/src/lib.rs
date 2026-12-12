//! Visor de ficheros (F3 «Lister» y vista rápida): detección de tipo, texto paginado, volcado
//! hexadecimal, búsqueda, miniaturas de imagen y comparación de dos ficheros por contenido.
//!
//! El contenido de los ficheros es no confiable y aquí nunca se ejecuta ni se interpreta nada:
//! solo se leen bytes y se devuelven trozos pequeños. Todo tamaño que dependa del fichero o de
//! quien llama pasa por un tope de [`Limits`]. La lectura es siempre posicional (`read_at`), nunca
//! por `mmap`: un fichero proyectado en memoria que otro proceso trunca provoca `SIGBUS` al tocar
//! las páginas que ya no existen y eso mata el proceso entero; con lectura posicional el mismo
//! caso es una lectura corta, que aquí se traduce en menos líneas o menos bytes.

mod detect;
mod diff;
mod encoding;
mod hex;
mod img;
mod io;
mod markdown;
mod search;
mod text;

#[cfg(test)]
mod tests;

pub use detect::{Detected, FileKind, detect};
pub use diff::{BinaryDiff, DiffLimits, DiffOptions, DiffOutcome, DiffRow, DiffSide, RowKind, TextDiff, diff_files};
pub use encoding::{EncodingGuess, LineEnding, TextEncoding, detect_encoding, detect_line_ending};
pub use hex::{HexDoc, HexMatch, HexRow};
pub use img::{ImageFormat, ImageInfo, Picture, image_info, picture, thumbnail};
pub use markdown::markdown_html;
pub use search::{Direction, Pattern, SearchProgress, parse_hex};
pub use text::{IndexProgress, TextChunk, TextDoc, TextLine, TextMatch, TextPosition};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ViewError {
    #[error("not_found")]
    NotFound,
    #[error("permission_denied")]
    PermissionDenied,
    #[error("not_a_file")]
    NotAFile,
    #[error("cancelled")]
    Cancelled,
    /// Ya hay otra indexación en marcha sobre el mismo documento.
    #[error("busy")]
    Busy,
    #[error("invalid_pattern")]
    InvalidPattern,
    #[error("pattern_too_large")]
    PatternTooLarge,
    #[error("unsupported_image")]
    UnsupportedImage,
    #[error("image_too_large")]
    ImageTooLarge,
    #[error("invalid_image")]
    InvalidImage,
    #[error("io:{0}")]
    Io(String),
}

impl ViewError {
    /// Código estable para la interfaz; el texto lo traduce el frontend.
    pub fn code(&self) -> String {
        self.to_string()
    }
}

impl From<std::io::Error> for ViewError {
    fn from(e: std::io::Error) -> Self {
        use std::io::ErrorKind::*;
        match e.kind() {
            NotFound => ViewError::NotFound,
            PermissionDenied => ViewError::PermissionDenied,
            _ => ViewError::Io(e.kind().to_string()),
        }
    }
}

/// Topes de todo lo que el visor lee, reserva o devuelve. Los valores fuera de rango se
/// corrigen al usarlos, así que ningún valor de este struct puede provocar un fallo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limits {
    /// Bytes del comienzo del fichero que se miran para detectar tipo, codificación y finales
    /// de línea.
    pub sniff_bytes: usize,
    /// Tamaño del bloque de lectura al indexar y al buscar.
    pub block_size: usize,
    /// Distancia mínima en bytes entre dos puntos del índice de líneas.
    pub index_granularity: u64,
    /// Máximo de puntos del índice de líneas (16 bytes cada uno); al superarlo se duplica la
    /// distancia entre puntos y se descartan los que sobran.
    pub max_index_entries: usize,
    /// Máximo de líneas que devuelve una llamada a `read_lines`.
    pub max_lines_per_read: usize,
    /// Máximo de caracteres por línea en `read_lines`; el resto se pide con `read_chunk`.
    pub max_line_chars: usize,
    /// Máximo de caracteres que devuelve una llamada a `read_chunk`.
    pub max_chunk_chars: usize,
    /// Distancia máxima al comienzo de línea para la que se calcula la columna de una posición.
    pub max_column_bytes: u64,
    /// Máximo de bytes que devuelve una llamada a `read_hex`.
    pub max_hex_len: usize,
    /// Bytes por fila del volcado hexadecimal.
    pub hex_row_width: usize,
    /// Longitud máxima del patrón de búsqueda, en bytes.
    pub max_pattern_len: usize,
    /// Memoria máxima del autómata de una expresión regular compilada.
    pub regex_size_limit: usize,
    /// Solapamiento entre bloques al buscar: una coincidencia más larga puede perderse.
    pub search_overlap: usize,
    /// Ancho o alto máximo de una imagen para aceptarla.
    pub max_image_dimension: u32,
    /// Máximo de píxeles (ancho × alto) de una imagen para aceptarla.
    pub max_image_pixels: u64,
    /// Memoria máxima que puede reservar el decodificador de imágenes.
    pub max_image_alloc: u64,
    /// Lado máximo de una miniatura.
    pub max_thumbnail_px: u32,
    /// Lado máximo de la copia que se envía al visor de imágenes.
    pub max_view_px: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            sniff_bytes: 64 * 1024,
            block_size: 256 * 1024,
            index_granularity: 64 * 1024,
            max_index_entries: 1 << 20,
            max_lines_per_read: 1000,
            max_line_chars: 2048,
            max_chunk_chars: 64 * 1024,
            max_column_bytes: 1024 * 1024,
            max_hex_len: 64 * 1024,
            hex_row_width: 16,
            max_pattern_len: 1024,
            regex_size_limit: 2 * 1024 * 1024,
            search_overlap: 64 * 1024,
            max_image_dimension: 16_384,
            max_image_pixels: 64_000_000,
            max_image_alloc: 512 * 1024 * 1024,
            max_thumbnail_px: 1024,
            max_view_px: 4096,
        }
    }
}

impl Limits {
    pub(crate) fn sniff(&self) -> usize {
        self.sniff_bytes.clamp(512, 16 << 20)
    }

    /// Tamaño de bloque efectivo: siempre par, para no partir unidades UTF-16.
    pub(crate) fn block(&self) -> usize {
        self.block_size.clamp(16, 64 << 20) & !1
    }

    pub(crate) fn granularity(&self) -> u64 {
        self.index_granularity.max(1)
    }

    pub(crate) fn index_entries(&self) -> usize {
        self.max_index_entries.max(16)
    }

    pub(crate) fn line_chars(&self) -> usize {
        self.max_line_chars.clamp(1, 1 << 20)
    }

    pub(crate) fn chunk_chars(&self) -> usize {
        self.max_chunk_chars.clamp(1, 1 << 20)
    }

    pub(crate) fn hex_len(&self) -> usize {
        self.max_hex_len.min(16 << 20)
    }

    pub(crate) fn hex_width(&self) -> usize {
        self.hex_row_width.clamp(1, 256)
    }

    pub(crate) fn overlap(&self) -> usize {
        self.search_overlap.clamp(2, 16 << 20) & !1
    }
}
