use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use dux_core::names::validate_component;
use dux_core::{Entry, EntryKind};

use crate::{Capabilities, Vfs, VfsError, VfsWrite, WriteOptions};

#[derive(Debug, Default, Clone, Copy)]
pub struct LocalVfs;

struct LocalWrite(fs::File);

impl std::io::Write for LocalWrite {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}

impl VfsWrite for LocalWrite {
    fn finish(self: Box<Self>) -> Result<(), VfsError> {
        Ok(self.0.sync_all()?)
    }
}

impl Vfs for LocalVfs {
    fn capabilities(&self) -> Capabilities {
        Capabilities { case_sensitive: !cfg!(any(windows, target_os = "macos")), mtime_resolution_ms: 1, remote: false, writable: true }
    }

    fn stat(&self, path: &Path) -> Result<Entry, VfsError> {
        let meta = fs::symlink_metadata(path)?;
        let name = path.file_name().map(|n| n.to_os_string()).unwrap_or_default();
        Ok(entry_of(name, path, Some(&meta)))
    }

    fn read_link(&self, path: &Path) -> Result<PathBuf, VfsError> {
        Ok(fs::read_link(path)?)
    }

    fn open_read(&self, path: &Path, offset: u64) -> Result<Box<dyn std::io::Read + Send>, VfsError> {
        use std::io::{Seek, SeekFrom};
        if fs::symlink_metadata(path)?.is_dir() {
            return Err(VfsError::Io("is_a_directory".into()));
        }
        let mut file = fs::File::open(path)?;
        if offset > 0 {
            file.seek(SeekFrom::Start(offset))?;
        }
        Ok(Box::new(file))
    }

    fn open_write(&self, path: &Path, options: WriteOptions) -> Result<Box<dyn VfsWrite>, VfsError> {
        let mut open = fs::File::options();
        if options.append {
            open.append(true).create(!options.create_new);
        } else {
            open.write(true).truncate(!options.create_new).create(!options.create_new);
        }
        if options.create_new {
            open.create_new(true);
        }
        Ok(Box::new(LocalWrite(open.open(path)?)))
    }

    fn rename(&self, from: &Path, to: &Path, replace: bool) -> Result<(), VfsError> {
        if !replace && fs::symlink_metadata(to).is_ok() {
            return Err(VfsError::AlreadyExists);
        }
        Ok(fs::rename(from, to)?)
    }

    fn remove_file(&self, path: &Path) -> Result<(), VfsError> {
        Ok(fs::remove_file(path)?)
    }

    fn remove_dir(&self, path: &Path) -> Result<(), VfsError> {
        if !fs::symlink_metadata(path)?.is_dir() {
            return Err(VfsError::NotADirectory);
        }
        Ok(fs::remove_dir(path)?)
    }

    fn set_modified(&self, path: &Path, modified_ms: i64) -> Result<(), VfsError> {
        let time = UNIX_EPOCH + std::time::Duration::from_millis(u64::try_from(modified_ms).unwrap_or(0));
        Ok(fs::File::options().write(true).open(path)?.set_modified(time)?)
    }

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
    entry_of(item.file_name(), &item.path(), item.metadata().ok().as_ref())
}

/// Construye la entrada de `path` a partir de sus metadatos leídos sin seguir enlaces.
pub fn entry_of(name: std::ffi::OsString, path: &Path, meta: Option<&fs::Metadata>) -> Entry {
    let display = name.to_string_lossy().into_owned();
    let meta = meta.cloned();
    let kind = match meta.as_ref().map(|m| m.file_type()) {
        Some(t) if t.is_symlink() => EntryKind::Symlink,
        Some(t) if t.is_dir() => EntryKind::Dir,
        Some(t) if t.is_file() => EntryKind::File,
        _ => EntryKind::Other,
    };
    let links_to_dir = kind == EntryKind::Symlink && fs::metadata(path).map(|m| m.is_dir()).unwrap_or(false);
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

    #[test]
    fn lee_desde_un_desplazamiento_escribe_continua_y_respeta_create_new() {
        use std::io::{Read, Write};
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("f.bin");
        let mut w = LocalVfs.open_write(&path, WriteOptions { create_new: true, append: false }).unwrap();
        w.write_all(b"hola ").unwrap();
        w.finish().unwrap();
        assert!(matches!(LocalVfs.open_write(&path, WriteOptions { create_new: true, append: false }), Err(VfsError::AlreadyExists)));
        let mut w = LocalVfs.open_write(&path, WriteOptions { create_new: false, append: true }).unwrap();
        w.write_all(b"mundo").unwrap();
        w.finish().unwrap();

        let mut text = String::new();
        LocalVfs.open_read(&path, 5).unwrap().read_to_string(&mut text).unwrap();
        assert_eq!(text, "mundo");
        assert_eq!(LocalVfs.stat(&path).unwrap().size, 10);
        assert!(LocalVfs.open_read(tmp.path(), 0).is_err());
    }

    #[test]
    fn renombrar_no_pisa_sin_permiso_y_borrar_carpeta_exige_que_este_vacia() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, b, d) = (tmp.path().join("a"), tmp.path().join("b"), tmp.path().join("d"));
        fs::write(&a, b"A").unwrap();
        fs::write(&b, b"B").unwrap();
        fs::create_dir(&d).unwrap();
        fs::write(d.join("x"), b"").unwrap();

        assert!(matches!(LocalVfs.rename(&a, &b, false), Err(VfsError::AlreadyExists)));
        LocalVfs.rename(&a, &b, true).unwrap();
        assert_eq!(fs::read(&b).unwrap(), b"A");
        assert!(matches!(LocalVfs.remove_dir(&d), Err(VfsError::NotEmpty)));
        LocalVfs.remove_file(&d.join("x")).unwrap();
        LocalVfs.remove_dir(&d).unwrap();
        assert!(matches!(LocalVfs.remove_dir(&b), Err(VfsError::NotADirectory)));

        LocalVfs.set_modified(&b, 1_600_000_000_000).unwrap();
        assert_eq!(LocalVfs.stat(&b).unwrap().modified_ms, Some(1_600_000_000_000));
        assert_eq!(LocalVfs.hash(&b, "sha256").unwrap(), None);
        assert!(LocalVfs.capabilities().writable && !LocalVfs.capabilities().remote);
    }
}
