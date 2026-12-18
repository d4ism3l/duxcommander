//! Edición de ZIP, 7z y TAR. Ningún formato se puede cambiar en su sitio de forma segura, así
//! que el comprimido se reconstruye: se extrae entero (con los mismos límites y reglas que
//! cualquier extracción) en una carpeta de trabajo junto al original, se aplica el cambio
//! sobre el disco y se vuelve a crear con el mismo formato y contraseña. El original solo se
//! sustituye, por renombrado, cuando el nuevo está completo.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use serde::{Deserialize, Serialize};

use crate::create::{CreateOptions, create};
use crate::{Archive, ArchiveError, Conflict, ExtractOptions, OpenOptions, Outcome, Progress, io_code};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Change {
    /// Copia rutas del disco dentro de la carpeta interna `dir` (`""` es la raíz).
    Add { sources: Vec<PathBuf>, dir: String, conflict: Conflict },
    /// Borra entradas (una carpeta, con todo su contenido).
    Delete(Vec<String>),
    /// Cambia el nombre de la entrada `from` a `to`, en la misma carpeta.
    Rename { from: String, to: String },
    /// Crea la carpeta interna indicada; la de encima debe existir.
    MakeDir(String),
}

/// Carpeta de trabajo oculta junto al comprimido; se borra al soltarla.
struct WorkDir(PathBuf);

impl WorkDir {
    fn next_to(file: &Path) -> Result<WorkDir, ArchiveError> {
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let mut name = std::ffi::OsString::from(".");
        name.push(file.file_name().ok_or(ArchiveError::NotFound)?);
        name.push(format!(".duxedit-{}-{stamp}", std::process::id()));
        let dir = file.with_file_name(name);
        fs::create_dir(&dir)?;
        Ok(WorkDir(dir))
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\', '\0']) && name.len() <= crate::sanitize::MAX_COMPONENT_BYTES
}

/// Ruta en el disco de una ruta interna, comprobando que es segura.
fn on_disk(root: &Path, inner: &str) -> Result<PathBuf, ArchiveError> {
    if inner.is_empty() {
        return Ok(root.to_path_buf());
    }
    if !crate::is_safe_inner(inner) {
        return Err(ArchiveError::NotInArchive);
    }
    Ok(inner.split('/').fold(root.to_path_buf(), |path, part| path.join(part)))
}

fn exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn remove_any(path: &Path) -> std::io::Result<()> {
    if fs::symlink_metadata(path)?.is_dir() { fs::remove_dir_all(path) } else { fs::remove_file(path) }
}

/// Primer nombre libre `nombre (2).ext`, `nombre (3).ext`… dentro de `dir`.
fn free_name(dir: &Path, name: &str) -> PathBuf {
    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem.to_owned(), format!(".{ext}")),
        _ => (name.to_owned(), String::new()),
    };
    (2..).map(|n| dir.join(format!("{stem} ({n}){ext}"))).find(|p| !exists(p)).unwrap_or_else(|| dir.join(name))
}

/// Copia una ruta del disco sin seguir enlaces simbólicos (se copian como enlaces).
fn copy_tree(from: &Path, to: &Path, cancel: &AtomicBool, outcome: &mut Outcome) -> Result<(), ArchiveError> {
    if cancel.load(std::sync::atomic::Ordering::Relaxed) {
        return Err(ArchiveError::Cancelled);
    }
    let meta = match fs::symlink_metadata(from) {
        Ok(meta) => meta,
        Err(e) => {
            outcome.fail(from.to_string_lossy(), io_code(&e));
            return Ok(());
        }
    };
    let done = if meta.file_type().is_symlink() {
        copy_link(from, to).map(|()| outcome.links += 1)
    } else if meta.is_dir() {
        let children = fs::create_dir(to).and_then(|()| fs::read_dir(from)).map(|list| {
            let mut names: Vec<_> = list.filter_map(Result::ok).map(|e| e.file_name()).collect();
            names.sort();
            names
        });
        match children {
            Ok(children) => {
                outcome.dirs += 1;
                for child in children {
                    copy_tree(&from.join(&child), &to.join(&child), cancel, outcome)?;
                }
                Ok(())
            }
            Err(e) => Err(e),
        }
    } else {
        fs::copy(from, to).map(|bytes| {
            outcome.files += 1;
            outcome.bytes += bytes;
            if let Ok(modified) = meta.modified() {
                let _ = fs::File::options().write(true).open(to).and_then(|f| f.set_modified(modified));
            }
        })
    };
    if let Err(e) = done {
        outcome.fail(from.to_string_lossy(), io_code(&e));
    }
    Ok(())
}

#[cfg(unix)]
fn copy_link(from: &Path, to: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(fs::read_link(from)?, to)
}

#[cfg(not(unix))]
fn copy_link(_from: &Path, _to: &Path) -> std::io::Result<()> {
    Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
}

/// Aplica el cambio en la copia extraída del comprimido.
fn apply(root: &Path, change: &Change, cancel: &AtomicBool, outcome: &mut Outcome) -> Result<(), ArchiveError> {
    match change {
        Change::Add { sources, dir, conflict } => {
            let target = on_disk(root, dir)?;
            if !fs::metadata(&target).is_ok_and(|m| m.is_dir()) {
                return Err(ArchiveError::NotADirectory);
            }
            for source in sources {
                let Some(name) = source.file_name().map(|n| n.to_string_lossy().into_owned()) else {
                    outcome.fail(source.to_string_lossy(), "invalid_source");
                    continue;
                };
                let mut dest = target.join(&name);
                if exists(&dest) {
                    match conflict {
                        Conflict::Skip => {
                            outcome.skipped += 1;
                            continue;
                        }
                        Conflict::Overwrite => {
                            if let Err(e) = remove_any(&dest) {
                                outcome.fail(source.to_string_lossy(), io_code(&e));
                                continue;
                            }
                        }
                        Conflict::KeepBoth => dest = free_name(&target, &name),
                    }
                }
                copy_tree(source, &dest, cancel, outcome)?;
            }
        }
        Change::Delete(paths) => {
            for inner in paths {
                let path = on_disk(root, inner)?;
                if inner.is_empty() || !exists(&path) {
                    outcome.fail(inner.clone(), "not_in_archive");
                    continue;
                }
                match remove_any(&path) {
                    Ok(()) => outcome.files += 1,
                    Err(e) => outcome.fail(inner.clone(), io_code(&e)),
                }
            }
        }
        Change::Rename { from, to } => {
            if !valid_name(to) {
                return Err(ArchiveError::Io("invalid_name".into()));
            }
            let source = on_disk(root, from)?;
            if from.is_empty() || !exists(&source) {
                return Err(ArchiveError::NotInArchive);
            }
            let dest = source.with_file_name(to);
            if exists(&dest) {
                return Err(ArchiveError::AlreadyExists);
            }
            fs::rename(&source, &dest)?;
            outcome.files += 1;
        }
        Change::MakeDir(inner) => {
            let path = on_disk(root, inner)?;
            if inner.is_empty() || !path.file_name().and_then(|n| n.to_str()).is_some_and(valid_name) {
                return Err(ArchiveError::Io("invalid_name".into()));
            }
            if exists(&path) {
                return Err(ArchiveError::AlreadyExists);
            }
            fs::create_dir(&path)?;
            outcome.dirs += 1;
        }
    }
    Ok(())
}

/// Aplica `change` al comprimido `path` (ZIP, 7z o TAR de un solo volumen) y lo reescribe con
/// el mismo formato. Si estaba cifrado se vuelve a cifrar con la misma contraseña, que hace
/// falta para leerlo. Los fallos de un elemento quedan en `Outcome::errors`.
pub fn edit(
    path: &Path,
    change: &Change,
    options: &OpenOptions,
    cancel: &AtomicBool,
    report: &mut dyn FnMut(&Progress),
) -> Result<Outcome, ArchiveError> {
    let archive = Archive::open(path, options, cancel)?;
    if !archive.is_writable() {
        return Err(ArchiveError::UnsupportedFeature);
    }
    let format = archive.format().writable_as().ok_or(ArchiveError::UnsupportedFeature)?;
    let encrypted = archive.is_encrypted();
    let password = options.password.clone().filter(|p| !p.is_empty());
    if encrypted && password.is_none() {
        return Err(ArchiveError::NeedPassword);
    }
    let original = fs::metadata(path)?;
    let work = WorkDir::next_to(path)?;
    let root = work.0.join("root");
    let extract_options = ExtractOptions { conflict: Conflict::Overwrite, password: password.clone(), allow_symlinks: true, windows_safe_names: false, restore_mtime: true };
    let extracted = archive.extract(&[""], &root, &extract_options, cancel, report)?;
    drop(archive);
    if let Some(first) = extracted.errors.first() {
        return Err(ArchiveError::Io(format!("extract_failed:{}", first.code)));
    }
    let mut outcome = Outcome::default();
    apply(&root, change, cancel, &mut outcome)?;
    let mut sources: Vec<PathBuf> = fs::read_dir(&root)?.filter_map(Result::ok).map(|e| e.path()).collect();
    sources.sort();
    let create_options = CreateOptions { format, level: None, password: password.filter(|_| encrypted), overwrite: true, volume_size: None };
    let rebuilt = create(&sources, path, &create_options, cancel, report)?;
    for error in rebuilt.errors {
        outcome.fail(error.path, error.code);
    }
    let _ = fs::set_permissions(path, original.permissions());
    Ok(outcome)
}
