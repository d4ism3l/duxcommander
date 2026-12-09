//! Lectura posicional de un fichero normal, sin cursor compartido y sin `mmap`.

use std::fs::{self, File};
use std::io;
use std::path::Path;

use crate::ViewError;

#[cfg(unix)]
fn pread(file: &File, buf: &mut [u8], offset: u64) -> io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(file, buf, offset)
}

#[cfg(windows)]
fn pread(file: &File, buf: &mut [u8], offset: u64) -> io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(file, buf, offset)
}

#[cfg(not(any(unix, windows)))]
fn pread(mut file: &File, buf: &mut [u8], offset: u64) -> io::Result<usize> {
    use std::io::{Read, Seek, SeekFrom};
    file.seek(SeekFrom::Start(offset))?;
    file.read(buf)
}

pub(crate) struct Source {
    file: File,
}

impl Source {
    /// Abre solo ficheros normales: una tubería o un dispositivo bloquearían la lectura sin fin.
    /// Un enlace simbólico se sigue, porque ver un enlace es ver su destino.
    pub fn open(path: &Path) -> Result<Self, ViewError> {
        if !fs::metadata(path)?.is_file() {
            return Err(ViewError::NotAFile);
        }
        let file = File::open(path)?;
        if !file.metadata()?.is_file() {
            return Err(ViewError::NotAFile);
        }
        Ok(Self { file })
    }

    pub fn file(&self) -> &File {
        &self.file
    }

    /// Tamaño actual: se consulta cada vez porque el fichero puede crecer o truncarse.
    pub fn len(&self) -> Result<u64, ViewError> {
        Ok(self.file.metadata()?.len())
    }

    /// Lee hasta llenar `buf` o llegar al final; devuelve los bytes leídos.
    pub fn read_at(&self, mut offset: u64, buf: &mut [u8]) -> Result<usize, ViewError> {
        let mut done = 0;
        while done < buf.len() {
            match pread(&self.file, &mut buf[done..], offset) {
                Ok(0) => break,
                Ok(n) => {
                    done += n;
                    offset += n as u64;
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(done)
    }

    /// Hasta `len` bytes desde `offset`. Quien llama ya ha acotado `len`; además no se reserva
    /// más de lo que queda de fichero.
    pub fn read_vec(&self, offset: u64, len: usize) -> Result<Vec<u8>, ViewError> {
        let left = self.len()?.saturating_sub(offset);
        let want = usize::try_from(left).unwrap_or(usize::MAX).min(len);
        let mut buf = vec![0u8; want];
        let n = self.read_at(offset, &mut buf)?;
        buf.truncate(n);
        Ok(buf)
    }
}

/// Ventana de lectura reutilizable para recorrer el fichero hacia delante sin una llamada al
/// sistema por línea.
pub(crate) struct Window<'a> {
    src: &'a Source,
    block: usize,
    buf: Vec<u8>,
    start: u64,
    eof: bool,
}

impl<'a> Window<'a> {
    pub fn new(src: &'a Source, block: usize) -> Self {
        Self {
            src,
            block,
            buf: Vec::new(),
            start: 0,
            eof: false,
        }
    }

    /// Bytes disponibles desde `offset`: al menos `min` salvo que el fichero acabe antes.
    pub fn available(&mut self, offset: u64, min: usize) -> Result<&[u8], ViewError> {
        let end = self.start + self.buf.len() as u64;
        let inside = offset >= self.start && offset <= end;
        let have = if inside { (end - offset) as usize } else { 0 };
        if !inside || (have < min && !self.eof) {
            let want = min.max(self.block);
            self.buf = self.src.read_vec(offset, want)?;
            self.start = offset;
            self.eof = self.buf.len() < want;
        }
        let from = (offset - self.start) as usize;
        Ok(&self.buf[from.min(self.buf.len())..])
    }
}
