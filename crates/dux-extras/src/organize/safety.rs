//! Lo que el organizador no toca nunca, digan lo que digan las reglas: carpetas del sistema, la
//! carpeta personal entera, carpetas ocultas o de configuración, las de la propia aplicación y
//! ficheros que otro programa está escribiendo.

use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::rule::ext_of;
use crate::store;

/// Extensiones de ficheros a medio escribir (descargas de navegadores y clientes torrent,
/// temporales de copia, intercambio de editores) o que sirven de cerrojo.
pub const IN_USE_EXTS: [&str; 20] = [
    "part", "crdownload", "duxpart", "partial", "download", "downloading", "opdownload", "filepart", "unconfirmed", "tmp", "temp", "!ut", "!bt", "!qb", "bc!", "aria2", "crswap",
    "swp", "lock", "lck",
];

/// Un fichero que con toda evidencia está en uso: una descarga o copia a medias por su
/// extensión, o un cerrojo de una suite de oficina por su nombre.
pub fn is_in_use(name: &OsStr) -> bool {
    let lower = name.to_string_lossy().to_lowercase();
    lower.starts_with("~$") || lower.starts_with(".~lock.") || IN_USE_EXTS.contains(&ext_of(&lower))
}

/// Por qué una carpeta no se puede organizar (o no puede ser destino).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Refusal {
    NotAbsolute,
    FilesystemRoot,
    SystemFolder,
    /// La carpeta personal entera; sí se puede una subcarpeta suya como Descargas.
    HomeFolder,
    ConfigFolder,
    HiddenFolder,
    AppFolder,
    NotADirectory,
    Symlink,
    Unreadable,
}

impl Refusal {
    pub fn code(self) -> &'static str {
        match self {
            Refusal::NotAbsolute => "organize_not_absolute",
            Refusal::FilesystemRoot => "organize_filesystem_root",
            Refusal::SystemFolder => "organize_system_folder",
            Refusal::HomeFolder => "organize_home_folder",
            Refusal::ConfigFolder => "organize_config_folder",
            Refusal::HiddenFolder => "organize_hidden_folder",
            Refusal::AppFolder => "organize_app_folder",
            Refusal::NotADirectory => "organize_not_a_directory",
            Refusal::Symlink => "organize_symlink",
            Refusal::Unreadable => "organize_unreadable",
        }
    }
}

/// Los sitios protegidos. La aplicación los toma del entorno con [`Protected::from_env`] y
/// añade sus propias carpetas en `app`; las pruebas ponen los suyos.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Protected {
    pub home: Option<PathBuf>,
    /// Carpetas del sistema: ni ellas ni nada de dentro (salvo lo que esté dentro de `home`).
    pub system: Vec<PathBuf>,
    /// Carpetas de configuración y datos de programas.
    pub config: Vec<PathBuf>,
    /// Carpetas y ficheros de la propia aplicación.
    pub app: Vec<PathBuf>,
}

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).map(PathBuf::from).and_then(|p| store::normalize(&p).ok())
}

impl Protected {
    #[cfg(windows)]
    pub fn from_env() -> Self {
        let system = ["SystemRoot", "windir", "ProgramFiles", "ProgramFiles(x86)", "ProgramW6432", "ProgramData"].iter().filter_map(|n| env_path(n)).collect();
        let config = ["APPDATA", "LOCALAPPDATA"].iter().filter_map(|n| env_path(n)).filter_map(|p| p.parent().map(Path::to_path_buf)).collect();
        Self { home: env_path("USERPROFILE"), system, config, app: Vec::new() }
    }

    #[cfg(not(windows))]
    pub fn from_env() -> Self {
        let home = env_path("HOME");
        let mut system: Vec<PathBuf> =
            ["/bin", "/boot", "/dev", "/etc", "/lib", "/lib32", "/lib64", "/libx32", "/opt", "/proc", "/root", "/run", "/sbin", "/snap", "/srv", "/sys", "/usr", "/var"].iter().map(PathBuf::from).collect();
        let mut config: Vec<PathBuf> = ["XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME"].iter().filter_map(|n| env_path(n)).collect();
        if cfg!(target_os = "macos") {
            system.extend(["/System", "/Library", "/Applications", "/private", "/cores"].iter().map(PathBuf::from));
            config.extend(home.iter().map(|h| h.join("Library")));
        }
        Self { home, system, config, app: Vec::new() }
    }

    fn below_home(&self, path: &Path) -> bool {
        self.home.as_deref().is_some_and(|home| store::is_inside(path, home) && store::path_key(path) != store::path_key(home))
    }

    /// Carpeta del sistema, de configuración o de la aplicación.
    fn reserved(&self, path: &Path) -> Option<Refusal> {
        let inside = |places: &[PathBuf]| places.iter().any(|place| store::is_inside(path, place));
        if inside(&self.app) {
            Some(Refusal::AppFolder)
        } else if inside(&self.config) {
            Some(Refusal::ConfigFolder)
        } else if !self.below_home(path) && inside(&self.system) {
            Some(Refusal::SystemFolder)
        } else if has_hidden_component(path) {
            Some(Refusal::HiddenFolder)
        } else {
            None
        }
    }

    /// ¿Se puede organizar `root`? Solo mira la ruta; `super::scan` comprueba además en el
    /// disco que es una carpeta de verdad y repite la pregunta con su ruta real.
    pub fn refuse_root(&self, root: &Path) -> Option<Refusal> {
        let Ok(root) = store::normalize(root) else { return Some(Refusal::NotAbsolute) };
        if root.file_name().is_none() || root.parent().is_none() {
            return Some(Refusal::FilesystemRoot);
        }
        if let Some(home) = &self.home {
            if store::path_key(&root) == store::path_key(home) {
                return Some(Refusal::HomeFolder);
            }
            if store::is_inside(home, &root) {
                return Some(Refusal::SystemFolder);
            }
        }
        self.reserved(&root)
    }

    /// ¿Se pueden dejar ficheros en `dir`?
    pub fn refuse_dest(&self, dir: &Path) -> Option<Refusal> {
        match store::normalize(dir) {
            Ok(dir) => self.reserved(&dir),
            Err(_) => Some(Refusal::NotAbsolute),
        }
    }

    pub fn is_app_path(&self, path: &Path) -> bool {
        self.app.iter().any(|place| store::is_inside(path, place))
    }
}

pub(crate) fn has_hidden_component(path: &Path) -> bool {
    path.components().any(|part| matches!(part, Component::Normal(name) if name.to_string_lossy().starts_with('.')))
}
