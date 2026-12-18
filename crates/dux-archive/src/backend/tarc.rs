//! TAR, solo o dentro de gzip, bzip2, xz o zstd.

use std::cell::Cell;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::{Visitor, Want};
use crate::index::{Kind, RawEntry};
use crate::{ArchiveError, Format};

/// Tope de lo que puede ocupar lo que va entre dos entradas (cabeceras, nombres largos GNU y
/// registros pax), que la crate `tar` carga entera en memoria.
const METADATA_BUDGET: u64 = 2 * 1024 * 1024;
/// Memoria máxima del descompresor xz, en KiB.
const XZ_MEMORY_KB: u32 = 768 * 1024;
const CHUNK: usize = 128 * 1024;

#[derive(Clone, Copy)]
enum Trip {
    Cancelled,
    Metadata,
}

struct Shared {
    budget: Cell<u64>,
    trip: Cell<Option<Trip>>,
}

/// Lector por el que pasa todo el flujo ya descomprimido: corta al cancelar y cuando los
/// metadatos se salen de su tope.
struct Guarded<'a, R> {
    inner: R,
    shared: Rc<Shared>,
    cancel: &'a AtomicBool,
}

impl<R: Read> Read for Guarded<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.cancel.load(Ordering::Relaxed) {
            self.shared.trip.set(Some(Trip::Cancelled));
            return Err(std::io::Error::other("cancelled"));
        }
        let allowed = self.shared.budget.get().min(buf.len() as u64) as usize;
        if allowed == 0 && !buf.is_empty() {
            self.shared.trip.set(Some(Trip::Metadata));
            return Err(std::io::Error::other("metadata"));
        }
        let n = self.inner.read(&mut buf[..allowed])?;
        self.shared.budget.set(self.shared.budget.get().saturating_sub(n as u64));
        Ok(n)
    }
}

impl<R: Seek> Seek for Guarded<'_, R> {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        self.inner.seek(pos)
    }
}

pub(crate) fn decoder<'a>(file: impl Read + 'a, format: Format) -> std::io::Result<Box<dyn Read + 'a>> {
    let reader = BufReader::with_capacity(CHUNK, file);
    Ok(match format {
        Format::TarGz => Box::new(flate2::bufread::MultiGzDecoder::new(reader)),
        Format::TarBz2 => Box::new(bzip2::bufread::MultiBzDecoder::new(reader)),
        Format::TarXz => Box::new(lzma_rust2::XzReader::new_mem_limit(reader, true, XZ_MEMORY_KB)),
        Format::TarZst => Box::new(zstd::stream::read::Decoder::with_buffer(reader)?),
        _ => Box::new(reader),
    })
}

pub(crate) struct Walk<'a> {
    pub cancel: &'a AtomicBool,
    pub max_entries: u64,
    /// Leer el flujo hasta el final para que gzip, xz, bzip2 y zstd comprueben su propia suma.
    pub drain_tail: bool,
    pub describe: Option<&'a mut Vec<RawEntry>>,
    pub visitor: Option<&'a mut dyn Visitor>,
}

/// `parts` son los volúmenes en orden; casi siempre uno solo.
pub(crate) fn walk(parts: &[PathBuf], format: Format, mut job: Walk<'_>) -> Result<(), ArchiveError> {
    let shared = Rc::new(Shared { budget: Cell::new(METADATA_BUDGET), trip: Cell::new(None) });
    let cancel = job.cancel;
    let result = if parts.len() > 1 {
        let joined = crate::volumes::Concat::open(parts)?;
        let guarded = Guarded { inner: decoder(joined, format)?, shared: shared.clone(), cancel };
        let mut archive = tar::Archive::new(guarded);
        let done = match archive.entries() {
            Ok(entries) => run(entries, false, &shared, &mut job),
            Err(e) => Err(Failure::Io(e)),
        };
        finish(done, archive, &shared, &job)
    } else if format == Format::Tar {
        let file = File::open(&parts[0])?;
        let guarded = Guarded { inner: BufReader::with_capacity(CHUNK, file), shared: shared.clone(), cancel };
        let mut archive = tar::Archive::new(guarded);
        let done = match archive.entries_with_seek() {
            Ok(entries) => run(entries, true, &shared, &mut job),
            Err(e) => Err(Failure::Io(e)),
        };
        finish(done, archive, &shared, &job)
    } else {
        let file = File::open(&parts[0])?;
        let guarded = Guarded { inner: decoder(file, format)?, shared: shared.clone(), cancel };
        let mut archive = tar::Archive::new(guarded);
        let done = match archive.entries() {
            Ok(entries) => run(entries, false, &shared, &mut job),
            Err(e) => Err(Failure::Io(e)),
        };
        finish(done, archive, &shared, &job)
    };
    result.map_err(|e| match (e, shared.trip.get()) {
        (_, Some(Trip::Cancelled)) => ArchiveError::Cancelled,
        (_, Some(Trip::Metadata)) => ArchiveError::LimitExceeded("metadata"),
        (Failure::Archive(e), None) => e,
        (Failure::Io(e), None) => match e.kind() {
            std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied => ArchiveError::from(e),
            _ => ArchiveError::Corrupt,
        },
    })
}

enum Failure {
    Io(std::io::Error),
    Archive(ArchiveError),
}

impl From<std::io::Error> for Failure {
    fn from(e: std::io::Error) -> Self {
        Failure::Io(e)
    }
}

impl From<ArchiveError> for Failure {
    fn from(e: ArchiveError) -> Self {
        Failure::Archive(e)
    }
}

fn finish<R: Read>(done: Result<bool, Failure>, archive: tar::Archive<R>, shared: &Shared, job: &Walk<'_>) -> Result<(), Failure> {
    let stopped = done?;
    if job.drain_tail && !stopped {
        shared.budget.set(u64::MAX);
        std::io::copy(&mut archive.into_inner(), &mut std::io::sink())?;
    }
    Ok(())
}

/// Devuelve `true` si el visitante pidió parar antes del final.
fn run<R: Read>(entries: tar::Entries<'_, R>, seekable: bool, shared: &Shared, job: &mut Walk<'_>) -> Result<bool, Failure> {
    let mut entries = entries;
    let mut buf = vec![0u8; CHUNK];
    let mut position = 0usize;
    loop {
        shared.budget.set(METADATA_BUDGET);
        let next = entries.next();
        shared.budget.set(u64::MAX);
        let Some(entry) = next else {
            return Ok(false);
        };
        let mut entry = entry?;
        if position as u64 >= job.max_entries {
            return Err(ArchiveError::LimitExceeded("entries").into());
        }
        if let Some(list) = job.describe.as_deref_mut() {
            list.push(describe(&entry));
        }
        let want = match job.visitor.as_deref_mut() {
            Some(visitor) => visitor.begin(position)?,
            None => Want::Skip,
        };
        match want {
            Want::Stop => return Ok(true),
            Want::Skip => {
                if !seekable {
                    std::io::copy(&mut entry, &mut std::io::sink())?;
                }
            }
            Want::Data => {
                if let Some(visitor) = job.visitor.as_deref_mut() {
                    loop {
                        let n = entry.read(&mut buf)?;
                        if n == 0 {
                            break;
                        }
                        visitor.data(&buf[..n])?;
                    }
                    visitor.end(position)?;
                }
            }
        }
        position += 1;
    }
}

fn describe<R: Read>(entry: &tar::Entry<'_, R>) -> RawEntry {
    let header = entry.header();
    let name = String::from_utf8_lossy(&entry.path_bytes()).into_owned();
    let kind = match header.entry_type() {
        tar::EntryType::Directory => Kind::Dir,
        tar::EntryType::Symlink => Kind::Symlink,
        tar::EntryType::Regular | tar::EntryType::Continuous | tar::EntryType::GNUSparse => {
            if name.ends_with('/') {
                Kind::Dir
            } else {
                Kind::File
            }
        }
        _ => Kind::Special,
    };
    RawEntry {
        name,
        kind,
        size: entry.size(),
        packed: None,
        mtime_ms: header.mtime().ok().and_then(|secs| i64::try_from(secs).ok()).and_then(|secs| secs.checked_mul(1000)),
        encrypted: false,
        link_target: entry.link_name_bytes().map(|target| String::from_utf8_lossy(&target).into_owned()),
    }
}
