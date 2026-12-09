use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use dux_core::names::validate_component;
use dux_core::{Entry, EntryKind};

use crate::{Vfs, VfsError};

#[derive(Debug, Default, Clone, Copy)]
pub struct LocalVfs;

impl Vfs for LocalVfs {
    fn resolve_dir(&self, path: &Path) -> Result<PathBuf, VfsError> {
        let canonical = fs::canonicalize(path)?;
        if !canonical.is_dir() {
            return Err(VfsError::NotADirectory);
        }
        Ok(strip_verbatim(canonical))
    }

    fn list(&self, dir: &Path) -> Result<Vec<Entry>, VfsError> {
        let mut out = Vec::new();
        for item in fs::read_dir(dir)? {
            let Ok(item) = item else { continue };
            out.push(entry_from(&item));
        }
        Ok(out)
    }

    fn make_dir(&self, dir: &Path, name: &str) -> Result<PathBuf, VfsError> {
        validate_component(name).map_err(|e| VfsError::InvalidName(e.code()))?;
        let target = dir.join(name);
        fs::create_dir(&target)?;
        Ok(target)
    }
}

/// Lee los metadatos sin seguir enlaces; solo consulta el destino para saber si un enlace
/// apunta a un directorio.
fn entry_from(item: &fs::DirEntry) -> Entry {
    let name = item.file_name();
    let display = name.to_string_lossy().into_owned();
    let meta = item.metadata().ok();
    let file_type = item.file_type().ok();

    let kind = match file_type {
        Some(t) if t.is_symlink() => EntryKind::Symlink,
        Some(t) if t.is_dir() => EntryKind::Dir,
        Some(t) if t.is_file() => EntryKind::File,
        _ => EntryKind::Other,
    };
    let links_to_dir =
        kind == EntryKind::Symlink && fs::metadata(item.path()).map(|m| m.is_dir()).unwrap_or(false);
    let size = match (&meta, kind) {
        (Some(m), EntryKind::File) => m.len(),
        _ => 0,
    };
    let modified_ms = meta
        .as_ref()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .and_then(|d| i64::try_from(d.as_millis()).ok());
    let readonly = meta.as_ref().map(|m| m.permissions().readonly()).unwrap_or(false);

    Entry { hidden: is_hidden(&display, meta.as_ref()), name, display, kind, links_to_dir, readonly, size, modified_ms }
}

#[cfg(windows)]
fn is_hidden(name: &str, meta: Option<&fs::Metadata>) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
    name.starts_with('.') || meta.is_some_and(|m| m.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0)
}

#[cfg(not(windows))]
fn is_hidden(name: &str, _meta: Option<&fs::Metadata>) -> bool {
    name.starts_with('.')
}

#[cfg(windows)]
fn strip_verbatim(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy();
    match s.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => p,
    }
}

#[cfg(not(windows))]
fn strip_verbatim(p: PathBuf) -> PathBuf {
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lista_ficheros_carpetas_y_ocultos() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("a.txt"), b"hola").unwrap();
        fs::write(tmp.path().join(".oculto"), b"").unwrap();
        fs::create_dir(tmp.path().join("sub")).unwrap();

        let mut entries = LocalVfs.list(tmp.path()).unwrap();
        entries.sort_by(|a, b| a.display.cmp(&b.display));

        assert_eq!(entries.len(), 3);
        assert!(entries[0].hidden && entries[0].display == ".oculto");
        assert_eq!((entries[1].display.as_str(), entries[1].size, entries[1].kind), ("a.txt", 4, EntryKind::File));
        assert_eq!(entries[2].kind, EntryKind::Dir);
        assert!(entries[1].modified_ms.is_some());
    }

    #[cfg(unix)]
    #[test]
    fn un_enlace_a_carpeta_se_marca_sin_dejar_de_ser_enlace() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir(tmp.path().join("real")).unwrap();
        std::os::unix::fs::symlink(tmp.path().join("real"), tmp.path().join("enlace")).unwrap();
        std::os::unix::fs::symlink(tmp.path().join("no-existe"), tmp.path().join("roto")).unwrap();

        let entries = LocalVfs.list(tmp.path()).unwrap();
        let enlace = entries.iter().find(|e| e.display == "enlace").unwrap();
        let roto = entries.iter().find(|e| e.display == "roto").unwrap();

        assert_eq!(enlace.kind, EntryKind::Symlink);
        assert!(enlace.links_to_dir && enlace.is_dir_like());
        assert_eq!(roto.kind, EntryKind::Symlink);
        assert!(!roto.links_to_dir);
    }

    #[test]
    fn crear_carpeta_valida_el_nombre_y_no_pisa_una_existente() {
        let tmp = tempfile::tempdir().unwrap();
        let made = LocalVfs.make_dir(tmp.path(), "nueva").unwrap();
        assert!(made.is_dir());
        assert!(matches!(LocalVfs.make_dir(tmp.path(), "nueva"), Err(VfsError::AlreadyExists)));
        assert!(matches!(LocalVfs.make_dir(tmp.path(), "../fuera"), Err(VfsError::InvalidName(_))));
        assert!(matches!(LocalVfs.make_dir(tmp.path(), ".."), Err(VfsError::InvalidName(_))));
    }

    #[test]
    fn resolver_un_fichero_como_carpeta_falla() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("f");
        fs::write(&file, b"").unwrap();
        assert!(matches!(LocalVfs.resolve_dir(&file), Err(VfsError::NotADirectory)));
        assert!(matches!(LocalVfs.resolve_dir(&tmp.path().join("nada")), Err(VfsError::NotFound)));
    }
}
