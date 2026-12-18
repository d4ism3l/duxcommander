//! Carpetas de la aplicación. En modo portable (un fichero `portable` junto al ejecutable) todo
//! se guarda en `<carpeta del programa>/data`, para llevar la aplicación en un USB.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use tauri::{AppHandle, Manager};

const MARKER: &str = "portable";

fn root_for(exe_dir: &Path) -> Option<PathBuf> {
    exe_dir.join(MARKER).is_file().then(|| exe_dir.join("data"))
}

pub fn portable_root() -> Option<&'static Path> {
    static ROOT: OnceLock<Option<PathBuf>> = OnceLock::new();
    ROOT.get_or_init(|| {
        let exe = std::env::current_exe().ok()?;
        root_for(exe.parent()?)
    })
    .as_deref()
}

pub fn config_dir(app: &AppHandle) -> Result<PathBuf, String> {
    match portable_root() {
        Some(root) => Ok(root.join("config")),
        None => app.path().app_config_dir().map_err(|_| "no_config_dir".to_owned()),
    }
}

pub fn data_dir(app: &AppHandle) -> Option<PathBuf> {
    match portable_root() {
        Some(root) => Some(root.join("state")),
        None => app.path().app_data_dir().ok(),
    }
}

pub fn cache_dir(app: &AppHandle) -> Result<PathBuf, String> {
    match portable_root() {
        Some(root) => Ok(root.join("cache")),
        None => app.path().app_cache_dir().map_err(|_| "no_cache_dir".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_switches_to_portable_folder() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(root_for(tmp.path()), None);
        std::fs::write(tmp.path().join(MARKER), b"").unwrap();
        assert_eq!(root_for(tmp.path()), Some(tmp.path().join("data")));
    }

    #[test]
    fn a_folder_named_like_the_marker_does_not_count() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join(MARKER)).unwrap();
        assert_eq!(root_for(tmp.path()), None);
    }
}

/// Crea `dir` y las carpetas que falten solo para el usuario (0700 en Unix) y deja `dir` en
/// 0700 aunque ya existiera.
pub fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}
