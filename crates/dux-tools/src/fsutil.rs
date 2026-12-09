use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::ToolError;

pub(crate) const BLOCK: usize = 256 * 1024;

pub(crate) fn check(cancel: &AtomicBool) -> Result<(), ToolError> {
    if cancel.load(Ordering::Relaxed) {
        Err(ToolError::Cancelled)
    } else {
        Ok(())
    }
}

/// Existe algo con ese nombre, aunque sea un enlace roto.
pub(crate) fn exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// Llena `buf` salvo que se acabe el fichero; una lectura corta no significa fin de datos.
pub(crate) fn read_full(reader: &mut (impl Read + ?Sized), buf: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
}

/// Lee un fichero de texto pequeño de procedencia no confiable sin pasar de `limit` bytes.
pub(crate) fn read_capped(path: &Path, limit: u64) -> Result<Vec<u8>, ToolError> {
    let mut data = Vec::new();
    File::open(path)?.take(limit + 1).read_to_end(&mut data)?;
    if data.len() as u64 > limit {
        Err(ToolError::Invalid("too_large"))
    } else {
        Ok(data)
    }
}

/// Fichero temporal junto a su destino. Si no se llega a `persist`, se borra al soltarlo.
pub(crate) struct TempFile {
    path: PathBuf,
    file: Option<File>,
}

impl TempFile {
    pub fn beside(dest: &Path) -> io::Result<Self> {
        let dir = dest.parent().ok_or(ErrorKind::NotFound)?;
        for attempt in 0..10_000u32 {
            let path = dir.join(format!(".dux-{}-{attempt}.duxpart", std::process::id()));
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(file) => {
                    return Ok(Self {
                        path,
                        file: Some(file),
                    });
                }
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
        Err(ErrorKind::AlreadyExists.into())
    }

    pub fn file(&mut self) -> io::Result<&mut File> {
        self.file
            .as_mut()
            .ok_or_else(|| ErrorKind::BrokenPipe.into())
    }

    /// Da al temporal su nombre final. Sin `overwrite` se usa un enlace duro, que falla de forma
    /// atómica si el destino ya existe; donde no hay enlaces duros queda comprobar y renombrar.
    pub fn persist(mut self, dest: &Path, overwrite: bool) -> io::Result<()> {
        if let Some(file) = self.file.take() {
            file.sync_all()?;
        }
        if overwrite {
            return fs::rename(&self.path, dest);
        }
        match fs::hard_link(&self.path, dest) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => Err(e),
            Err(_) if exists(dest) => Err(ErrorKind::AlreadyExists.into()),
            Err(_) => fs::rename(&self.path, dest),
        }
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        self.file.take();
        let _ = fs::remove_file(&self.path);
    }
}
