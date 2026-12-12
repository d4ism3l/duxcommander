//! Búsqueda de ficheros («Buscar ficheros», Alt+F7) y de duplicados.
//!
//! Lógica pura: una [`Query`] describe qué se busca, [`search`] recorre las carpetas y va
//! entregando cada resultado por un callback según aparece, y [`find_duplicates`] agrupa los
//! ficheros de contenido idéntico. [`NameMask`] es la máscara de nombres al estilo de Total
//! Commander y se usa también fuera de la búsqueda (selección por máscara del panel).
//!
//! Reglas de seguridad: nunca se entra en un enlace simbólico (así no hay bucles ni se sale del
//! árbol pedido), el contenido se lee por bloques con la memoria acotada sea cual sea el tamaño
//! del fichero, y los patrones del usuario se validan y se compilan con un tope de tamaño.

mod content;
mod dupes;
mod engine;
mod mask;
mod nameindex;
mod pattern;

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

pub use dupes::{DupGroup, DupOptions, DupPhase, DupProgress, DupReport, find_duplicates};
pub use engine::{search, search_with};
pub use mask::NameMask;
pub use nameindex::{BuildOptions, DEFAULT_EXCLUDED, IndexError, IndexStats, MAX_ENTRIES, NameIndex};

/// Longitud máxima, en bytes, de una máscara o de una expresión regular del usuario.
pub const MAX_PATTERN_LEN: usize = 4096;
/// Tope de memoria del programa compilado de una expresión regular.
pub const REGEX_SIZE_LIMIT: usize = 1 << 20;
/// Longitud máxima, en caracteres, del texto de la línea que acompaña a un resultado.
pub const MAX_EXCERPT_CHARS: usize = 200;
/// Tamaño máximo por defecto de un fichero para buscar dentro de él.
pub const DEFAULT_MAX_CONTENT_SIZE: u64 = 256 * 1024 * 1024;
/// Errores que se guardan en un informe de duplicados; el resto solo se cuenta.
pub const MAX_ERRORS: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchError {
    InvalidPattern,
    NoRoots,
}

impl SearchError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidPattern => "invalid_pattern",
            Self::NoRoots => "no_roots",
        }
    }
}

impl fmt::Display for SearchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for SearchError {}

/// Qué nombres se aceptan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NamePattern {
    /// Máscaras de [`NameMask::parse_search`]; vacía acepta cualquier nombre.
    Mask(String),
    /// Expresión regular buscada en cualquier parte del nombre (sin anclar).
    Regex(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum KindFilter {
    Files,
    Dirs,
    #[default]
    Both,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgeUnit {
    Minutes,
    Hours,
    Days,
    Weeks,
    /// Meses de 30 días.
    Months,
    /// Años de 365 días.
    Years,
}

/// «No más antiguo que N unidades», contado desde el momento en que empieza la búsqueda.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Age {
    pub amount: u64,
    pub unit: AgeUnit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentQuery {
    pub text: String,
    /// `text` es una expresión regular en vez de un literal. Se aplica línea a línea.
    pub regex: bool,
    pub case_sensitive: bool,
    /// La coincidencia no puede estar pegada a letras, cifras o `_`.
    pub whole_word: bool,
    /// Devuelve los ficheros que NO contienen el texto.
    pub invert: bool,
    /// Un fichero con bytes nulos en su comienzo (y sin marca UTF-16) no se examina.
    pub skip_binary: bool,
    /// Los ficheros mayores no se examinan ni aparecen en el resultado. `None` = sin tope.
    pub max_file_size: Option<u64>,
}

impl ContentQuery {
    pub fn literal(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            regex: false,
            case_sensitive: false,
            whole_word: false,
            invert: false,
            skip_binary: true,
            max_file_size: Some(DEFAULT_MAX_CONTENT_SIZE),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query {
    pub roots: Vec<PathBuf>,
    /// `None` = sin límite; `0` = solo lo que hay directamente en cada carpeta raíz.
    pub max_depth: Option<u32>,
    pub name: NamePattern,
    pub case_sensitive: bool,
    /// Con un filtro de tamaño las carpetas no aparecen en el resultado.
    pub min_size: Option<u64>,
    pub max_size: Option<u64>,
    /// Fecha de modificación, en milisegundos Unix, ambos extremos incluidos.
    pub modified_from_ms: Option<i64>,
    pub modified_to_ms: Option<i64>,
    pub not_older_than: Option<Age>,
    pub kind: KindFilter,
    /// `Some(true)` exige el atributo, `Some(false)` exige que no lo tenga.
    pub attr_hidden: Option<bool>,
    pub attr_readonly: Option<bool>,
    /// Con `false` los ocultos ni aparecen ni se entra en las carpetas ocultas.
    pub include_hidden: bool,
    /// Con contenido solo aparecen ficheros normales (ni carpetas ni enlaces).
    pub content: Option<ContentQuery>,
    /// Hilos del recorrido; `None` elige según los núcleos disponibles.
    pub threads: Option<usize>,
}

impl Default for Query {
    fn default() -> Self {
        Self {
            roots: Vec::new(),
            max_depth: None,
            name: NamePattern::Mask(String::new()),
            case_sensitive: false,
            min_size: None,
            max_size: None,
            modified_from_ms: None,
            modified_to_ms: None,
            not_older_than: None,
            kind: KindFilter::Both,
            attr_hidden: None,
            attr_readonly: None,
            include_hidden: true,
            content: None,
            threads: None,
        }
    }
}

impl Query {
    pub fn in_dir(root: impl Into<PathBuf>) -> Self {
        Self { roots: vec![root.into()], ..Self::default() }
    }

    /// Comprueba los patrones sin lanzar la búsqueda, para avisar mientras el usuario escribe.
    pub fn validate(&self) -> Result<(), SearchError> {
        engine::Compiled::new(self).map(|_| ())
    }
}

/// Una entrada de un comprimido, como la entrega un [`ArchiveLister`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveItem {
    /// Ruta interna con `/`, sin barra inicial ni final.
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified_ms: Option<i64>,
}

/// Lee el índice de los comprimidos para buscar también dentro de ellos, por nombre, tamaño,
/// fecha y atributos (no por contenido). Los resultados llevan la ruta del comprimido seguida
/// de la interna, como `/datos/a.zip/src/main.rs`. No se entra en comprimidos anidados.
pub trait ArchiveLister: Sync {
    /// Si el fichero, por su nombre, merece abrirse. Se llama con cada fichero: debe ser barato.
    fn wants(&self, name: &str) -> bool;
    /// Entradas del comprimido; el error es un código corto que se entrega como [`Event::Error`].
    fn list(&self, path: &Path, cancel: &AtomicBool) -> Result<Vec<ArchiveItem>, String>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// Un resultado. Un enlace simbólico se entrega como enlace (`is_dir` = `false`) aunque
    /// apunte a una carpeta. `line` es la primera línea coincidente (número desde 1, texto
    /// recortado a [`MAX_EXCERPT_CHARS`]) cuando se busca contenido.
    Match { path: PathBuf, is_dir: bool, size: u64, modified_ms: Option<i64>, line: Option<(u64, String)> },
    Progress { dirs_scanned: u64, files_scanned: u64, current_dir: PathBuf },
    /// Una carpeta o un fichero que no se pudo leer; la búsqueda sigue con el resto.
    Error { path: PathBuf, code: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Summary {
    pub dirs_scanned: u64,
    pub files_scanned: u64,
    pub matches: u64,
    pub errors: u64,
    pub cancelled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemError {
    pub path: PathBuf,
    pub code: String,
}

pub(crate) fn io_code(e: &std::io::Error) -> String {
    use std::io::ErrorKind::*;
    match e.kind() {
        NotFound => "not_found".into(),
        PermissionDenied => "permission_denied".into(),
        NotADirectory => "not_a_directory".into(),
        other => format!("io:{other}"),
    }
}

pub(crate) fn modified_ms(meta: &std::fs::Metadata) -> Option<i64> {
    let time = meta.modified().ok()?;
    match time.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_millis()).ok(),
        Err(e) => i64::try_from(e.duration().as_millis()).ok().map(|ms| -ms),
    }
}

#[cfg(windows)]
pub(crate) fn is_hidden(name: &str, meta: Option<&std::fs::Metadata>) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
    name.starts_with('.') || meta.is_some_and(|m| m.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0)
}

#[cfg(not(windows))]
pub(crate) fn is_hidden(name: &str, _meta: Option<&std::fs::Metadata>) -> bool {
    name.starts_with('.')
}

pub(crate) fn worker_count(requested: Option<usize>) -> usize {
    let auto = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2).min(8);
    requested.unwrap_or(auto).clamp(1, 64)
}

#[cfg(test)]
mod tests;
