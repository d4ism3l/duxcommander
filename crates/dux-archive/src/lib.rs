//! Ficheros comprimidos tratados como carpetas: listar, extraer, crear y comprobar.
//!
//! Todo lo que viene dentro de un comprimido es entrada no confiable. Las reglas:
//!
//! - Una entrada cuya ruta es absoluta, lleva `..`, una unidad de Windows o un byte nulo no
//!   entra en el índice: queda en [`Archive::rejected`] y no se puede extraer. La barra
//!   invertida cuenta siempre como separador.
//! - Al extraer nunca se escribe fuera del destino ni a través de un enlace simbólico que ya
//!   exista en él, y los enlaces del comprimido no se crean salvo que se pida.
//! - Los límites de [`Limits`] se aplican contando los bytes que de verdad salen del
//!   descompresor; el tamaño declarado solo sirve para rechazar antes, nunca para fiarse.
//! - Un fichero se escribe en un temporal `.duxpart` de su misma carpeta y se renombra al
//!   terminar; si algo falla o se cancela, el temporal se borra.
//!
//! ZIP, 7z y RAR se leen con la crate `rarchive`; TAR (solo o con gzip, bzip2, xz, zstd) con
//! `tar`. Se crean ZIP (Deflate, AES-256 opcional), 7z (LZMA2, AES-256 opcional) y TAR, y se
//! pueden partir en volúmenes `.001`, `.002`… que luego se leen como un solo comprimido.
//! ZIP, 7z y TAR se editan reconstruyéndolos (ver [`edit`]).

mod backend;
mod create;
mod detect;
mod edit;
mod extract;
mod index;
mod sanitize;
mod time;
mod volumes;

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

pub use create::{CreateFormat, CreateOptions, create};
pub use detect::detect_format;
pub use edit::{Change, edit};
pub use sanitize::{is_safe_inner, sanitize_component};
pub use volumes::{numbered_parts, split_into_volumes};

use serde::{Deserialize, Serialize};

use index::Index;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Format {
    Zip,
    SevenZ,
    Rar4,
    Rar5,
    Tar,
    TarGz,
    TarBz2,
    TarXz,
    TarZst,
}

impl Format {
    pub(crate) fn is_tar(self) -> bool {
        matches!(self, Format::Tar | Format::TarGz | Format::TarBz2 | Format::TarXz | Format::TarZst)
    }

    /// Formato con el que se reconstruye al editar; RAR no se sabe escribir.
    pub fn writable_as(self) -> Option<CreateFormat> {
        Some(match self {
            Format::Zip => CreateFormat::Zip,
            Format::SevenZ => CreateFormat::SevenZ,
            Format::Tar => CreateFormat::Tar,
            Format::TarGz => CreateFormat::TarGz,
            Format::TarBz2 => CreateFormat::TarBz2,
            Format::TarXz => CreateFormat::TarXz,
            Format::TarZst => CreateFormat::TarZst,
            Format::Rar4 | Format::Rar5 => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ArchiveError {
    #[error("not_found")]
    NotFound,
    #[error("permission_denied")]
    PermissionDenied,
    #[error("already_exists")]
    AlreadyExists,
    #[error("storage_full")]
    StorageFull,
    /// El fichero no es un comprimido que se sepa leer.
    #[error("unsupported_format")]
    UnsupportedFormat,
    /// El formato se conoce, pero usa algo que no se sabe tratar (método, volúmenes…).
    #[error("unsupported_feature")]
    UnsupportedFeature,
    #[error("corrupt")]
    Corrupt,
    #[error("need_password")]
    NeedPassword,
    #[error("bad_password")]
    BadPassword,
    /// Los datos de la entrada indicada no coinciden con su suma de comprobación.
    #[error("bad_checksum")]
    BadChecksum(String),
    #[error("limit_exceeded:{0}")]
    LimitExceeded(&'static str),
    #[error("cancelled")]
    Cancelled,
    /// La ruta interna pedida no existe en el comprimido.
    #[error("not_in_archive")]
    NotInArchive,
    /// El fichero cambió desde que se abrió; hay que abrirlo otra vez.
    #[error("archive_changed")]
    Changed,
    #[error("is_a_directory")]
    IsADirectory,
    #[error("not_a_directory")]
    NotADirectory,
    /// El proceso auxiliar que leía el comprimido terminó sin responder.
    #[error("archive_crashed")]
    Crashed,
    /// El proceso auxiliar tardó más de lo permitido y se detuvo.
    #[error("archive_timeout")]
    TimedOut,
    /// No se pudo leer el comprimido aislado en el proceso auxiliar.
    #[error("archive_isolation")]
    Unisolated,
    #[error("io:{0}")]
    Io(String),
}

impl ArchiveError {
    /// Código estable para la interfaz; el texto lo traduce el frontend.
    pub fn code(&self) -> String {
        self.to_string()
    }

    /// Lo contrario de [`ArchiveError::code`], para errores que llegan de otro proceso.
    pub fn from_code(code: &str) -> ArchiveError {
        const LIMITS: [&str; 5] = ["entries", "entry_size", "metadata", "ratio", "total_size"];
        if let Some(name) = code.strip_prefix("limit_exceeded:") {
            return ArchiveError::LimitExceeded(LIMITS.iter().find(|l| **l == name).copied().unwrap_or("total_size"));
        }
        if let Some(rest) = code.strip_prefix("io:") {
            return ArchiveError::Io(rest.to_owned());
        }
        match code {
            "not_found" => ArchiveError::NotFound,
            "permission_denied" => ArchiveError::PermissionDenied,
            "already_exists" => ArchiveError::AlreadyExists,
            "storage_full" => ArchiveError::StorageFull,
            "unsupported_format" => ArchiveError::UnsupportedFormat,
            "unsupported_feature" => ArchiveError::UnsupportedFeature,
            "corrupt" => ArchiveError::Corrupt,
            "need_password" => ArchiveError::NeedPassword,
            "bad_password" => ArchiveError::BadPassword,
            "cancelled" => ArchiveError::Cancelled,
            "not_in_archive" => ArchiveError::NotInArchive,
            "archive_changed" => ArchiveError::Changed,
            "is_a_directory" => ArchiveError::IsADirectory,
            "not_a_directory" => ArchiveError::NotADirectory,
            "archive_crashed" => ArchiveError::Crashed,
            "archive_timeout" => ArchiveError::TimedOut,
            "archive_isolation" => ArchiveError::Unisolated,
            other => match other.strip_prefix("bad_checksum") {
                Some(_) => ArchiveError::BadChecksum(String::new()),
                None => ArchiveError::Io(other.to_owned()),
            },
        }
    }
}

impl From<std::io::Error> for ArchiveError {
    fn from(e: std::io::Error) -> Self {
        use std::io::ErrorKind::*;
        match e.kind() {
            NotFound => ArchiveError::NotFound,
            PermissionDenied => ArchiveError::PermissionDenied,
            AlreadyExists => ArchiveError::AlreadyExists,
            StorageFull => ArchiveError::StorageFull,
            NotADirectory => ArchiveError::NotADirectory,
            IsADirectory => ArchiveError::IsADirectory,
            other => ArchiveError::Io(other.to_string()),
        }
    }
}

pub(crate) fn io_code(e: &std::io::Error) -> String {
    ArchiveError::from(std::io::Error::from(e.kind())).code()
}

/// Topes contra comprimidos hechos para agotar disco, memoria o tiempo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Limits {
    /// Bytes descomprimidos que una operación puede escribir en total.
    pub max_total_bytes: u64,
    /// Bytes descomprimidos de una sola entrada.
    pub max_entry_bytes: u64,
    /// Número de entradas del comprimido (contando las carpetas sintetizadas).
    pub max_entries: u64,
    /// Bytes descomprimidos por cada byte comprimido, por entrada cuando el formato da su
    /// tamaño comprimido y, siempre, del total frente al tamaño del fichero.
    pub max_ratio: u64,
    /// Por debajo de estos bytes descomprimidos la proporción no se mira: un fichero
    /// pequeño de ceros se comprime muchísimo sin ser un ataque.
    pub ratio_floor_bytes: u64,
    /// Niveles de carpeta de una ruta interna.
    pub max_depth: usize,
    /// Memoria que el descompresor de ZIP, 7z y RAR puede usar para sus diccionarios.
    pub max_memory_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_total_bytes: 256 * 1024 * 1024 * 1024,
            max_entry_bytes: 64 * 1024 * 1024 * 1024,
            max_entries: 1_000_000,
            max_ratio: 1000,
            ratio_floor_bytes: 64 * 1024 * 1024,
            max_depth: 64,
            max_memory_bytes: 1024 * 1024 * 1024,
        }
    }
}

/// Una entrada del comprimido, real o sintetizada.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// Ruta interna normalizada, con `/` y sin barra inicial ni final.
    pub path: String,
    pub name: String,
    pub is_dir: bool,
    /// Tamaño descomprimido declarado; 0 en carpetas y enlaces.
    pub size: u64,
    pub packed_size: Option<u64>,
    /// Milisegundos desde la época Unix.
    pub mtime_ms: Option<i64>,
    pub encrypted: bool,
    pub is_symlink: bool,
    /// Destino del enlace, cuando el formato lo da en la cabecera (TAR).
    pub link_target: Option<String>,
    /// Carpeta intermedia que el comprimido no trae como entrada propia.
    pub synthetic: bool,
}

/// Entrada que no se admitió en el índice, con el motivo (`absolute_path`, `parent_dir`,
/// `drive_prefix`, `nul_byte`, `dot_name`, `name_too_long`, `too_deep`, `duplicate`,
/// `conflicting_path`, `unsupported_entry`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rejected {
    pub raw_name: String,
    pub code: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Conflict {
    Skip,
    Overwrite,
    KeepBoth,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OpenOptions {
    /// Hace falta ya al abrir cuando el comprimido cifra también los nombres.
    pub password: Option<String>,
    pub limits: Limits,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractOptions {
    pub conflict: Conflict,
    /// Si es `None` se usa la contraseña con la que se abrió.
    pub password: Option<String>,
    /// Crear los enlaces simbólicos del comprimido. Aun así se rechaza el que apunta a una
    /// ruta absoluta o fuera de la carpeta de extracción.
    pub allow_symlinks: bool,
    /// Aplicar a los nombres las reglas de Windows (ver [`sanitize_component`]).
    pub windows_safe_names: bool,
    pub restore_mtime: bool,
}

impl Default for ExtractOptions {
    fn default() -> Self {
        Self { conflict: Conflict::Skip, password: None, allow_symlinks: false, windows_safe_names: cfg!(windows), restore_mtime: true }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemError {
    pub path: String,
    pub code: String,
}

pub const MAX_ERRORS: usize = 200;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Progress {
    pub entries_total: u64,
    pub entries_done: u64,
    pub bytes_total: u64,
    pub bytes_done: u64,
    pub current: String,
}

/// Resultado de extraer o crear. Los fallos de un elemento van a `errors` y el trabajo sigue;
/// lo que impide seguir (límite, contraseña, datos dañados, cancelación) es un `Err`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outcome {
    pub files: u64,
    pub dirs: u64,
    pub links: u64,
    pub bytes: u64,
    /// Elementos que no se escribieron por la política de conflictos.
    pub skipped: u64,
    pub errors: Vec<ItemError>,
    /// Errores que no caben en `errors` (se guardan los primeros [`MAX_ERRORS`]).
    pub errors_dropped: u64,
}

impl Outcome {
    pub(crate) fn fail(&mut self, path: impl Into<String>, code: impl Into<String>) {
        if self.errors.len() < MAX_ERRORS {
            self.errors.push(ItemError { path: path.into(), code: code.into() });
        } else {
            self.errors_dropped += 1;
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestReport {
    pub files: u64,
    pub bytes: u64,
}

/// Un comprimido abierto: su índice completo en memoria, listo para navegar.
pub struct Archive {
    path: PathBuf,
    /// Los volúmenes `.001`, `.002`… cuando el comprimido viene partido; si no, solo `path`.
    parts: Vec<PathBuf>,
    /// Copia unida de los volúmenes de un 7z o RAR partido, que se borra al cerrar.
    joined: Option<volumes::Joined>,
    format: Format,
    file_size: u64,
    limits: Limits,
    password: Option<String>,
    index: Index,
    handle: Option<rarchive::Archive>,
}

impl std::fmt::Debug for Archive {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Archive").field("path", &self.path).field("format", &self.format).field("entries", &self.len()).finish()
    }
}

impl Archive {
    /// Detecta el formato y lee el índice entero. En un TAR comprimido eso obliga a
    /// descomprimirlo todo una vez, por eso se puede cancelar.
    pub fn open(path: &Path, options: &OpenOptions, cancel: &AtomicBool) -> Result<Archive, ArchiveError> {
        let format = detect_format(path)?;
        let parts = numbered_parts(path).unwrap_or_else(|| vec![path.to_path_buf()]);
        let file_size = volumes::total_size(&parts)?;
        let password = options.password.clone().filter(|p| !p.is_empty());
        let joined = if parts.len() > 1 && matches!(format, Format::SevenZ | Format::Rar4 | Format::Rar5) {
            Some(volumes::Joined::create(&parts, cancel)?)
        } else {
            None
        };
        let (raw, handle) = if format.is_tar() {
            let mut raw = Vec::new();
            let job = backend::tarc::Walk { cancel, max_entries: options.limits.max_entries, drain_tail: false, describe: Some(&mut raw), visitor: None };
            backend::tarc::walk(&parts, format, job)?;
            (raw, None)
        } else {
            let source = joined.as_ref().map_or(path, |j| j.path());
            let handle = backend::rarc::open(source, password.as_deref(), options.limits.max_memory_bytes)?;
            (backend::rarc::raw_entries(&handle), Some(handle))
        };
        let index = Index::build(&raw, &options.limits)?;
        Ok(Archive { path: path.to_path_buf(), parts, joined, format, file_size, limits: options.limits.clone(), password, index, handle })
    }

    /// Si se puede editar: ZIP, 7z o TAR de un solo fichero.
    pub fn is_writable(&self) -> bool {
        self.format.writable_as().is_some() && self.parts.len() == 1 && !self.handle.as_ref().is_some_and(|h| h.is_volume())
    }

    /// Volúmenes del comprimido (uno si no está partido).
    pub fn parts(&self) -> &[PathBuf] {
        &self.parts
    }

    /// Contraseña con la que se abrió.
    pub fn password(&self) -> Option<&str> {
        self.password.as_deref()
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn format(&self) -> Format {
        self.format
    }

    /// Número de entradas del índice, contando las carpetas sintetizadas.
    pub fn len(&self) -> usize {
        self.index.nodes.len() - 1
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Todas las entradas, cada carpeta antes que su contenido.
    pub fn entries(&self) -> impl Iterator<Item = &Entry> {
        self.index.nodes.iter().skip(1).map(|node| &node.entry)
    }

    pub fn entry(&self, inner: &str) -> Option<&Entry> {
        self.index.find(inner).filter(|id| *id != 0).map(|id| &self.index.nodes[id].entry)
    }

    /// Entradas de una carpeta interna (`""` es la raíz), en el orden del comprimido.
    pub fn list(&self, dir: &str) -> Result<Vec<&Entry>, ArchiveError> {
        let id = self.index.find(dir).ok_or(ArchiveError::NotInArchive)?;
        let node = &self.index.nodes[id];
        if !node.entry.is_dir {
            return Err(ArchiveError::NotADirectory);
        }
        Ok(node.children.iter().map(|child| &self.index.nodes[*child].entry).collect())
    }

    /// Entradas que no se admitieron (las primeras 200) y cuántas más hubo.
    pub fn rejected(&self) -> (&[Rejected], u64) {
        (&self.index.rejected, self.index.rejected_dropped)
    }

    pub fn is_encrypted(&self) -> bool {
        self.index.nodes.iter().any(|node| node.entry.encrypted)
    }

    /// Extrae las entradas elegidas (rutas internas; una carpeta arrastra todo su contenido y
    /// `""` es el comprimido entero) dentro de `dest`. Cada elegida cuelga de `dest` con su
    /// propio nombre, sin las carpetas que tuviera por encima.
    pub fn extract(
        &self,
        selection: &[&str],
        dest: &Path,
        options: &ExtractOptions,
        cancel: &AtomicBool,
        report: &mut dyn FnMut(&Progress),
    ) -> Result<Outcome, ArchiveError> {
        extract::to_disk(self, selection, dest, options, cancel, report)
    }

    /// Escribe en `out` el contenido de una sola entrada, con los mismos límites. Devuelve
    /// los bytes escritos.
    pub fn extract_to_writer(&self, inner: &str, out: &mut dyn std::io::Write, password: Option<&str>, cancel: &AtomicBool) -> Result<u64, ArchiveError> {
        extract::to_writer(self, inner, out, password, cancel)
    }

    /// Descomprime todo sin escribir nada y comprueba las sumas de cada entrada. El primer
    /// fallo corta con `bad_checksum` o `corrupt`.
    pub fn test(&self, password: Option<&str>, cancel: &AtomicBool, report: &mut dyn FnMut(&Progress)) -> Result<TestReport, ArchiveError> {
        extract::test(self, password, cancel, report)
    }

    /// Recorre el comprimido entregando los datos al visitante. Las posiciones del índice
    /// solo valen para el fichero que se abrió: si cambió de tamaño hay que volver a abrirlo.
    pub(crate) fn walk(&self, password: Option<&str>, cancel: &AtomicBool, drain_tail: bool, visitor: &mut dyn backend::Visitor) -> Result<(), ArchiveError> {
        if volumes::total_size(&self.parts)? != self.file_size {
            return Err(ArchiveError::Changed);
        }
        let Some(handle) = &self.handle else {
            let job = backend::tarc::Walk { cancel, max_entries: u64::MAX, drain_tail, describe: None, visitor: Some(visitor) };
            return backend::tarc::walk(&self.parts, self.format, job);
        };
        let password = password.filter(|p| !p.is_empty());
        if password.is_none() || password == self.password.as_deref() {
            return backend::rarc::walk(handle, visitor);
        }
        let source = self.joined.as_ref().map_or(self.path.as_path(), |j| j.path());
        let other = backend::rarc::open(source, password, self.limits.max_memory_bytes)?;
        if other.entries().len() != handle.entries().len() {
            return Err(ArchiveError::Corrupt);
        }
        backend::rarc::walk(&other, visitor)
    }
}

#[cfg(test)]
mod tests;
