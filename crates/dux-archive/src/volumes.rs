//! Comprimidos partidos en volúmenes numerados `nombre.001`, `nombre.002`… (un solo fichero
//! cortado en trozos, como los deja 7-Zip). ZIP los lee rarchive directamente; TAR se lee como
//! un flujo continuo; 7z y RAR necesitan un fichero entero y se unen en una copia temporal.

use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::ArchiveError;

const CHUNK: usize = 1024 * 1024;

/// Ruta del volumen `n` (desde 1) de `dest`: `a.zip` → `a.zip.001`.
pub(crate) fn part_path(dest: &Path, n: usize) -> PathBuf {
    let mut name = dest.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{n:03}"));
    dest.with_file_name(name)
}

/// Todos los volúmenes desde el `.001` si `given` es uno de ellos (cualquiera de la serie).
/// `None` si no tiene forma de volumen numerado o no existe el primero.
pub fn numbered_parts(given: &Path) -> Option<Vec<PathBuf>> {
    let name = given.file_name()?.to_str()?;
    let (base, digits) = name.rsplit_once('.')?;
    if base.is_empty() || digits.len() < 3 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let width = digits.len();
    let dir = given.parent().map(Path::to_path_buf).unwrap_or_default();
    let mut out = Vec::new();
    for k in 1usize.. {
        let path = dir.join(format!("{base}.{k:0width$}"));
        if !path.is_file() {
            break;
        }
        out.push(path);
    }
    (!out.is_empty()).then_some(out)
}

pub(crate) fn total_size(parts: &[PathBuf]) -> Result<u64, ArchiveError> {
    let mut total = 0u64;
    for part in parts {
        total = total.saturating_add(fs::metadata(part)?.len());
    }
    Ok(total)
}

/// Lee los volúmenes seguidos, como si fueran un solo fichero.
pub(crate) struct Concat {
    rest: std::collections::VecDeque<PathBuf>,
    current: Option<BufReader<File>>,
}

impl Concat {
    pub(crate) fn open(parts: &[PathBuf]) -> std::io::Result<Concat> {
        let mut rest: std::collections::VecDeque<PathBuf> = parts.iter().cloned().collect();
        let current = rest.pop_front().map(File::open).transpose()?.map(|f| BufReader::with_capacity(CHUNK, f));
        Ok(Concat { rest, current })
    }
}

impl Read for Concat {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        while let Some(reader) = self.current.as_mut() {
            let n = reader.read(buf)?;
            if n > 0 || buf.is_empty() {
                return Ok(n);
            }
            self.current = self.rest.pop_front().map(File::open).transpose()?.map(|f| BufReader::with_capacity(CHUNK, f));
        }
        Ok(0)
    }
}

/// Copia unida de los volúmenes, en la carpeta temporal del sistema; se borra al soltarla.
pub(crate) struct Joined {
    path: PathBuf,
}

impl Joined {
    pub(crate) fn create(parts: &[PathBuf], cancel: &AtomicBool) -> Result<Joined, ArchiveError> {
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let ext = parts[0].file_stem().and_then(|s| Path::new(s).extension()).map(|e| e.to_string_lossy().into_owned()).unwrap_or_default();
        let path = std::env::temp_dir().join(format!("dux-join-{}-{stamp}.{ext}", std::process::id()));
        let joined = Joined { path };
        let mut out = BufWriter::new(File::options().write(true).create_new(true).open(&joined.path)?);
        let mut input = Concat::open(parts)?;
        let mut buf = vec![0u8; CHUNK];
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(ArchiveError::Cancelled);
            }
            let n = input.read(&mut buf)?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n])?;
        }
        out.flush()?;
        Ok(joined)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Joined {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Parte `path` en volúmenes de `size` bytes (`.001`, `.002`…) y borra el original. Si ya hay
/// volúmenes con ese nombre y `overwrite` es falso, no toca nada. Devuelve los volúmenes.
pub fn split_into_volumes(path: &Path, size: u64, overwrite: bool) -> Result<Vec<PathBuf>, ArchiveError> {
    if size == 0 {
        return Err(ArchiveError::UnsupportedFeature);
    }
    if !overwrite && fs::symlink_metadata(part_path(path, 1)).is_ok() {
        return Err(ArchiveError::AlreadyExists);
    }
    let total = fs::metadata(path)?.len();
    let count = total.div_ceil(size).max(1) as usize;
    let mut input = BufReader::with_capacity(CHUNK, File::open(path)?);
    let mut written = Vec::new();
    let result = (|| -> Result<(), ArchiveError> {
        let mut buf = vec![0u8; CHUNK];
        for n in 1..=count {
            let part = part_path(path, n);
            let mut out = BufWriter::new(File::options().write(true).create(true).truncate(true).open(&part)?);
            written.push(part);
            let mut left = size;
            while left > 0 {
                let want = left.min(buf.len() as u64) as usize;
                let got = input.read(&mut buf[..want])?;
                if got == 0 {
                    break;
                }
                out.write_all(&buf[..got])?;
                left -= got as u64;
            }
            out.flush()?;
        }
        let mut stale = count + 1;
        while overwrite && fs::remove_file(part_path(path, stale)).is_ok() {
            stale += 1;
        }
        Ok(())
    })();
    match result {
        Ok(()) => {
            fs::remove_file(path)?;
            Ok(written)
        }
        Err(e) => {
            for part in &written {
                let _ = fs::remove_file(part);
            }
            Err(e)
        }
    }
}
