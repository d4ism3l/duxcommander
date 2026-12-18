//! ZIP, 7z y RAR a través de la crate `rarchive`.

use std::path::Path;

use rarchive::{Archive, Entry, Error, Sink};

use super::{Visitor, Want};
use crate::ArchiveError;
use crate::index::{Kind, RawEntry};
use crate::time::{dos_to_ms, system_to_ms};

pub(crate) fn open(path: &Path, password: Option<&str>, memory_budget: u64) -> Result<Archive, ArchiveError> {
    let mut archive = Archive::open_with_password(path, password).map_err(map_error)?;
    archive.set_memory_budget(memory_budget);
    Ok(archive)
}

pub(crate) fn raw_entries(archive: &Archive) -> Vec<RawEntry> {
    archive
        .entries()
        .iter()
        .map(|e| RawEntry {
            name: e.name.clone(),
            kind: if e.is_dir {
                Kind::Dir
            } else if e.is_link {
                Kind::Symlink
            } else {
                Kind::File
            },
            size: e.size,
            packed: Some(e.packed_size),
            mtime_ms: e.mtime.map(system_to_ms).or_else(|| e.dos_time.and_then(dos_to_ms)),
            encrypted: e.encrypted,
            link_target: None,
        })
        .collect()
}

pub(crate) fn map_error(error: Error) -> ArchiveError {
    match error {
        Error::Io(e) => ArchiveError::from(e),
        Error::NotArchive => ArchiveError::UnsupportedFormat,
        Error::OldFormat | Error::Unsupported(_) => ArchiveError::UnsupportedFeature,
        Error::Corrupt(_) => ArchiveError::Corrupt,
        Error::NeedPassword => ArchiveError::NeedPassword,
        Error::BadPassword => ArchiveError::BadPassword,
        Error::BadChecksum(name) => ArchiveError::BadChecksum(name),
    }
}

struct Adapter<'a> {
    entries: &'a [Entry],
    visitor: &'a mut dyn Visitor,
    failure: Option<ArchiveError>,
    stopped: bool,
    active: bool,
}

impl Adapter<'_> {
    /// rarchive entrega referencias a elementos de su propia lista: la posición sale de la
    /// dirección, sin depender del nombre (que puede estar repetido).
    fn position(&self, entry: &Entry) -> Option<usize> {
        let base = self.entries.as_ptr() as usize;
        let offset = (entry as *const Entry as usize).checked_sub(base)?;
        let size = std::mem::size_of::<Entry>();
        (offset % size == 0 && offset / size < self.entries.len()).then_some(offset / size)
    }

    fn fail(&mut self, error: ArchiveError) -> std::io::Error {
        self.failure = Some(error);
        std::io::Error::other("dux-archive")
    }
}

impl Sink for Adapter<'_> {
    fn begin(&mut self, entry: &Entry) -> std::io::Result<bool> {
        self.active = false;
        let Some(position) = self.position(entry) else {
            return Err(self.fail(ArchiveError::Io("backend_mismatch".into())));
        };
        match self.visitor.begin(position) {
            Ok(Want::Data) => {
                self.active = true;
                Ok(true)
            }
            Ok(Want::Skip) => Ok(false),
            Ok(Want::Stop) => {
                self.stopped = true;
                Err(std::io::Error::other("dux-archive"))
            }
            Err(e) => Err(self.fail(e)),
        }
    }

    fn data(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        if !self.active {
            return Ok(());
        }
        self.visitor.data(bytes).map_err(|e| self.fail(e))
    }

    fn end(&mut self, entry: &Entry) -> std::io::Result<()> {
        if !std::mem::take(&mut self.active) {
            return Ok(());
        }
        let Some(position) = self.position(entry) else {
            return Err(self.fail(ArchiveError::Io("backend_mismatch".into())));
        };
        self.visitor.end(position).map_err(|e| self.fail(e))
    }
}

pub(crate) fn walk(archive: &Archive, visitor: &mut dyn Visitor) -> Result<(), ArchiveError> {
    let mut sink = Adapter { entries: archive.entries(), visitor, failure: None, stopped: false, active: false };
    let result = archive.extract(&mut sink);
    if let Some(error) = sink.failure.take() {
        return Err(error);
    }
    if sink.stopped {
        return Ok(());
    }
    result.map_err(map_error)
}
