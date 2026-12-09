//! Extracción a disco o a un `Write`, y prueba de integridad.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::backend::{Visitor, Want};
use crate::sanitize::{link_target_is_safe, sanitize_component};
use crate::time::ms_to_system;
use crate::{Archive, ArchiveError, Conflict, ExtractOptions, Format, Limits, Outcome, Progress, TestReport, io_code};

/// Cada cuántos bytes se avisa del progreso dentro de un mismo fichero.
const EMIT_EVERY: u64 = 256 * 1024;
/// Un destino de enlace más largo que esto no es un destino de enlace.
const MAX_LINK_TARGET: usize = 4096;

/// Cuenta los bytes que salen de verdad del descompresor y corta al pasar un límite.
pub(crate) struct Guard {
    limits: Limits,
    archive_size: u64,
    total: u64,
    entry: u64,
    packed: Option<u64>,
}

impl Guard {
    pub fn new(limits: &Limits, archive_size: u64) -> Self {
        Self { limits: limits.clone(), archive_size: archive_size.max(1), total: 0, entry: 0, packed: None }
    }

    /// El tamaño declarado solo sirve para rechazar antes de empezar.
    pub fn start(&mut self, declared: u64, packed: Option<u64>) -> Result<(), ArchiveError> {
        self.entry = 0;
        self.packed = packed.filter(|p| *p > 0);
        if declared > self.limits.max_entry_bytes {
            return Err(ArchiveError::LimitExceeded("entry_size"));
        }
        Ok(())
    }

    pub fn add(&mut self, bytes: u64) -> Result<(), ArchiveError> {
        self.entry = self.entry.saturating_add(bytes);
        self.total = self.total.saturating_add(bytes);
        if self.entry > self.limits.max_entry_bytes {
            return Err(ArchiveError::LimitExceeded("entry_size"));
        }
        if self.total > self.limits.max_total_bytes {
            return Err(ArchiveError::LimitExceeded("total_size"));
        }
        let floor = self.limits.ratio_floor_bytes;
        let entry_bomb = self.packed.is_some_and(|packed| self.entry > floor && self.entry > packed.saturating_mul(self.limits.max_ratio));
        let total_bomb = self.total > floor && self.total > self.archive_size.saturating_mul(self.limits.max_ratio);
        if entry_bomb || total_bomb {
            return Err(ArchiveError::LimitExceeded("ratio"));
        }
        Ok(())
    }
}

fn check(cancel: &AtomicBool) -> Result<(), ArchiveError> {
    if cancel.load(Ordering::Relaxed) { Err(ArchiveError::Cancelled) } else { Ok(()) }
}

/// Lo que hay que escribir de una entrada: su nodo y cuántos componentes de su ruta interna
/// quedan por encima de la carpeta de destino.
struct Item {
    node: usize,
    skip: usize,
}

enum Current {
    File { tmp: PathBuf, file: File, target: PathBuf, mtime_ms: Option<i64> },
    /// Enlace de un ZIP: su destino es el contenido de la entrada.
    Link { dir: PathBuf, name: String, depth: usize, target: Vec<u8> },
}

struct DiskSink<'a> {
    archive: &'a Archive,
    items: HashMap<usize, Item>,
    remaining: usize,
    dest: &'a Path,
    options: &'a ExtractOptions,
    cancel: &'a AtomicBool,
    report: &'a mut dyn FnMut(&Progress),
    progress: Progress,
    last_emit: u64,
    outcome: Outcome,
    guard: Guard,
    current: Option<Current>,
    /// Carpetas del destino ya comprobadas en esta operación.
    verified: HashSet<PathBuf>,
}

impl Drop for DiskSink<'_> {
    fn drop(&mut self) {
        if let Some(Current::File { tmp, file, .. }) = self.current.take() {
            drop(file);
            let _ = fs::remove_file(tmp);
        }
    }
}

impl DiskSink<'_> {
    fn rel(&self, item: &Item) -> Vec<String> {
        self.archive.index.nodes[item.node].entry.path.split('/').skip(item.skip).map(|c| sanitize_component(c, self.options.windows_safe_names)).collect()
    }

    /// Baja desde el destino creando las carpetas que falten. Se niega a pasar por un
    /// enlace simbólico o por algo que no sea una carpeta.
    fn safe_dir(&mut self, parts: &[String]) -> Result<PathBuf, String> {
        let mut path = self.dest.to_path_buf();
        for part in parts {
            path.push(part);
            if self.verified.contains(&path) {
                continue;
            }
            match fs::symlink_metadata(&path) {
                Ok(meta) if meta.file_type().is_symlink() => return Err("symlink_in_path".into()),
                Ok(meta) if meta.is_dir() => {}
                Ok(_) => return Err("not_a_directory".into()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => fs::create_dir(&path).map_err(|e| io_code(&e))?,
                Err(e) => return Err(io_code(&e)),
            }
            self.verified.insert(path.clone());
        }
        Ok(path)
    }

    /// Nombre final según la política, o `None` si el elemento no se escribe.
    fn resolve(&mut self, target: PathBuf, label: &str) -> Option<PathBuf> {
        let Ok(existing) = fs::symlink_metadata(&target) else {
            return Some(target);
        };
        match self.options.conflict {
            Conflict::Skip => {
                self.outcome.skipped += 1;
                None
            }
            Conflict::Overwrite if existing.is_dir() => {
                self.outcome.fail(label, "is_a_directory");
                None
            }
            Conflict::Overwrite => Some(target),
            Conflict::KeepBoth => match free_name(&target) {
                Some(free) => Some(free),
                None => {
                    self.outcome.fail(label, "already_exists");
                    None
                }
            },
        }
    }

    fn place_link(&mut self, dir: &Path, name: &str, depth: usize, target: &str, label: &str) {
        if !link_target_is_safe(target, depth) {
            self.outcome.fail(label, "unsafe_link_target");
            return;
        }
        let Some(path) = self.resolve(dir.join(name), label) else {
            return;
        };
        if fs::symlink_metadata(&path).is_ok()
            && let Err(e) = fs::remove_file(&path)
        {
            self.outcome.fail(label, io_code(&e));
            return;
        }
        match make_symlink(target, &path) {
            Ok(()) => self.outcome.links += 1,
            Err(e) => self.outcome.fail(label, io_code(&e)),
        }
    }

    fn emit(&mut self) {
        self.last_emit = self.progress.bytes_done;
        (self.report)(&self.progress);
    }

    fn begin_item(&mut self, position: usize) -> Result<Want, ArchiveError> {
        let Some(item) = self.items.get(&position) else {
            return Ok(if self.remaining == 0 { Want::Stop } else { Want::Skip });
        };
        let item = Item { node: item.node, skip: item.skip };
        self.remaining -= 1;
        self.progress.entries_done += 1;
        let entry = self.archive.index.nodes[item.node].entry.clone();
        self.progress.current = entry.path.clone();
        self.emit();
        let rel = self.rel(&item);
        let Some((name, parents)) = rel.split_last() else {
            return Ok(Want::Skip);
        };
        if entry.is_symlink && !self.options.allow_symlinks {
            self.outcome.fail(&entry.path, "symlink_skipped");
            return Ok(Want::Skip);
        }
        if entry.is_symlink && entry.link_target.is_none() && self.archive.format != Format::Zip {
            self.outcome.fail(&entry.path, "symlink_unsupported");
            return Ok(Want::Skip);
        }
        let dir = match self.safe_dir(parents) {
            Ok(dir) => dir,
            Err(code) => {
                self.outcome.fail(&entry.path, code);
                return Ok(Want::Skip);
            }
        };
        if entry.is_symlink {
            if let Some(target) = &entry.link_target {
                self.place_link(&dir, name, parents.len(), target, &entry.path);
                return Ok(Want::Skip);
            }
            self.guard.start(0, None)?;
            self.current = Some(Current::Link { dir, name: name.clone(), depth: parents.len(), target: Vec::new() });
            return Ok(Want::Data);
        }
        let Some(target) = self.resolve(dir.join(name), &entry.path) else {
            return Ok(Want::Skip);
        };
        self.guard.start(entry.size, entry.packed_size)?;
        let tmp = dir.join(format!(".dux-{}-{}.duxpart", std::process::id(), self.progress.entries_done));
        let _ = fs::remove_file(&tmp);
        match File::options().write(true).create_new(true).open(&tmp) {
            Ok(file) => {
                self.current = Some(Current::File { tmp, file, target, mtime_ms: entry.mtime_ms });
                Ok(Want::Data)
            }
            Err(e) => {
                self.outcome.fail(&entry.path, io_code(&e));
                Ok(Want::Skip)
            }
        }
    }
}

impl Visitor for DiskSink<'_> {
    fn begin(&mut self, position: usize) -> Result<Want, ArchiveError> {
        check(self.cancel)?;
        self.begin_item(position)
    }

    fn data(&mut self, bytes: &[u8]) -> Result<(), ArchiveError> {
        check(self.cancel)?;
        self.guard.add(bytes.len() as u64)?;
        match &mut self.current {
            Some(Current::File { file, .. }) => {
                file.write_all(bytes)?;
                self.outcome.bytes += bytes.len() as u64;
                self.progress.bytes_done += bytes.len() as u64;
                if self.progress.bytes_done - self.last_emit >= EMIT_EVERY {
                    self.emit();
                }
            }
            Some(Current::Link { target, .. }) => {
                if target.len() + bytes.len() > MAX_LINK_TARGET {
                    return Err(ArchiveError::Corrupt);
                }
                target.extend_from_slice(bytes);
            }
            None => {}
        }
        Ok(())
    }

    fn end(&mut self, _position: usize) -> Result<(), ArchiveError> {
        let label = self.progress.current.clone();
        match self.current.take() {
            Some(Current::File { tmp, file, target, mtime_ms }) => {
                let done = finish_file(&tmp, file, &target, mtime_ms.filter(|_| self.options.restore_mtime));
                match done {
                    Ok(()) => self.outcome.files += 1,
                    Err(e) => {
                        let _ = fs::remove_file(&tmp);
                        self.outcome.fail(label, io_code(&e));
                    }
                }
            }
            Some(Current::Link { dir, name, depth, target }) => match String::from_utf8(target) {
                Ok(target) => self.place_link(&dir, &name, depth, &target, &label),
                Err(_) => self.outcome.fail(label, "unsafe_link_target"),
            },
            None => {}
        }
        self.emit();
        Ok(())
    }
}

/// Cierra el temporal y lo deja con su nombre final. El renombrado sustituye lo que hubiera
/// con ese nombre sin abrirlo, así que nunca se escribe a través de un enlace.
fn finish_file(tmp: &Path, mut file: File, target: &Path, mtime_ms: Option<i64>) -> std::io::Result<()> {
    file.flush()?;
    if let Some(ms) = mtime_ms {
        let _ = file.set_modified(ms_to_system(ms));
    }
    drop(file);
    fs::rename(tmp, target)
}

/// `informe.txt` → `informe (2).txt`, `informe (3).txt`… el primero que no exista.
fn free_name(path: &Path) -> Option<PathBuf> {
    let stem = path.file_stem()?.to_os_string();
    let extension = path.extension().map(|e| e.to_os_string());
    (2..10_000u32).find_map(|n| {
        let mut name = stem.clone();
        name.push(format!(" ({n})"));
        if let Some(ext) = &extension {
            name.push(".");
            name.push(ext);
        }
        let candidate = path.with_file_name(name);
        fs::symlink_metadata(&candidate).is_err().then_some(candidate)
    })
}

#[cfg(unix)]
fn make_symlink(target: &str, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(windows)]
fn make_symlink(target: &str, link: &Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_file(target.replace('/', "\\"), link)
}

#[cfg(not(any(unix, windows)))]
fn make_symlink(_target: &str, _link: &Path) -> std::io::Result<()> {
    Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
}

pub(crate) fn to_disk(
    archive: &Archive,
    selection: &[&str],
    dest: &Path,
    options: &ExtractOptions,
    cancel: &AtomicBool,
    report: &mut dyn FnMut(&Progress),
) -> Result<Outcome, ArchiveError> {
    check(cancel)?;
    let index = &archive.index;
    let mut outcome = Outcome::default();
    let mut items = HashMap::new();
    let mut dirs: Vec<Item> = Vec::new();
    let mut bytes_total = 0u64;
    for chosen in selection {
        let Some(id) = index.find(chosen) else {
            outcome.fail(*chosen, "not_in_archive");
            continue;
        };
        let starts = if id == 0 { index.nodes[0].children.clone() } else { vec![id] };
        for start in starts {
            let skip = index.nodes[start].entry.path.split('/').count() - 1;
            for node in index.subtree(start) {
                let entry = &index.nodes[node].entry;
                if entry.is_dir {
                    dirs.push(Item { node, skip });
                } else if let Some(position) = index.nodes[node].raw
                    && items.insert(position, Item { node, skip }).is_none()
                {
                    bytes_total = bytes_total.saturating_add(entry.size);
                }
            }
        }
    }
    if bytes_total > archive.limits.max_total_bytes {
        return Err(ArchiveError::LimitExceeded("total_size"));
    }
    fs::create_dir_all(dest)?;
    if !fs::metadata(dest)?.is_dir() {
        return Err(ArchiveError::NotADirectory);
    }
    let password = options.password.as_deref().or(archive.password.as_deref());
    let mut sink = DiskSink {
        archive,
        remaining: items.len(),
        progress: Progress { entries_total: items.len() as u64, bytes_total, ..Progress::default() },
        items,
        dest,
        options,
        cancel,
        report,
        last_emit: 0,
        outcome,
        guard: Guard::new(&archive.limits, archive.file_size),
        current: None,
        verified: HashSet::new(),
    };
    sink.emit();
    for dir in &dirs {
        check(cancel)?;
        let rel = sink.rel(dir);
        match sink.safe_dir(&rel) {
            Ok(_) => sink.outcome.dirs += 1,
            Err(code) => {
                let label = index.nodes[dir.node].entry.path.clone();
                sink.outcome.fail(label, code);
            }
        }
    }
    if sink.remaining > 0 {
        archive.walk(password, cancel, false, &mut sink)?;
    }
    sink.progress.current.clear();
    sink.emit();
    Ok(std::mem::take(&mut sink.outcome))
}

struct WriterSink<'a> {
    wanted: usize,
    declared: u64,
    packed: Option<u64>,
    out: &'a mut dyn Write,
    cancel: &'a AtomicBool,
    guard: Guard,
    written: u64,
    done: bool,
}

impl Visitor for WriterSink<'_> {
    fn begin(&mut self, position: usize) -> Result<Want, ArchiveError> {
        check(self.cancel)?;
        if self.done {
            return Ok(Want::Stop);
        }
        if position != self.wanted {
            return Ok(Want::Skip);
        }
        self.guard.start(self.declared, self.packed)?;
        Ok(Want::Data)
    }

    fn data(&mut self, bytes: &[u8]) -> Result<(), ArchiveError> {
        check(self.cancel)?;
        self.guard.add(bytes.len() as u64)?;
        self.out.write_all(bytes)?;
        self.written += bytes.len() as u64;
        Ok(())
    }

    fn end(&mut self, _position: usize) -> Result<(), ArchiveError> {
        self.done = true;
        Ok(())
    }
}

pub(crate) fn to_writer(archive: &Archive, inner: &str, out: &mut dyn Write, password: Option<&str>, cancel: &AtomicBool) -> Result<u64, ArchiveError> {
    let id = archive.index.find(inner).filter(|id| *id != 0).ok_or(ArchiveError::NotInArchive)?;
    let node = &archive.index.nodes[id];
    if node.entry.is_dir {
        return Err(ArchiveError::IsADirectory);
    }
    if node.entry.is_symlink {
        return Err(ArchiveError::UnsupportedFeature);
    }
    let wanted = node.raw.ok_or(ArchiveError::NotInArchive)?;
    let mut sink = WriterSink {
        wanted,
        declared: node.entry.size,
        packed: node.entry.packed_size,
        out,
        cancel,
        guard: Guard::new(&archive.limits, archive.file_size),
        written: 0,
        done: false,
    };
    archive.walk(password.or(archive.password.as_deref()), cancel, false, &mut sink)?;
    if !sink.done {
        return Err(ArchiveError::Corrupt);
    }
    sink.out.flush()?;
    Ok(sink.written)
}

struct TestSink<'a> {
    cancel: &'a AtomicBool,
    report: &'a mut dyn FnMut(&Progress),
    progress: Progress,
    last_emit: u64,
    names: HashMap<usize, &'a str>,
    result: TestReport,
}

impl Visitor for TestSink<'_> {
    fn begin(&mut self, position: usize) -> Result<Want, ArchiveError> {
        check(self.cancel)?;
        self.progress.current = self.names.get(&position).map(|name| name.to_string()).unwrap_or_default();
        Ok(Want::Data)
    }

    fn data(&mut self, bytes: &[u8]) -> Result<(), ArchiveError> {
        check(self.cancel)?;
        self.result.bytes += bytes.len() as u64;
        self.progress.bytes_done += bytes.len() as u64;
        if self.progress.bytes_done - self.last_emit >= EMIT_EVERY {
            self.last_emit = self.progress.bytes_done;
            (self.report)(&self.progress);
        }
        Ok(())
    }

    fn end(&mut self, position: usize) -> Result<(), ArchiveError> {
        if self.names.contains_key(&position) {
            self.result.files += 1;
            self.progress.entries_done += 1;
        }
        (self.report)(&self.progress);
        Ok(())
    }
}

pub(crate) fn test(archive: &Archive, password: Option<&str>, cancel: &AtomicBool, report: &mut dyn FnMut(&Progress)) -> Result<TestReport, ArchiveError> {
    check(cancel)?;
    let mut names = HashMap::new();
    let mut bytes_total = 0u64;
    for node in &archive.index.nodes {
        if let Some(position) = node.raw.filter(|_| !node.entry.is_dir && !node.entry.is_symlink) {
            names.insert(position, node.entry.path.as_str());
            bytes_total = bytes_total.saturating_add(node.entry.size);
        }
    }
    let progress = Progress { entries_total: names.len() as u64, bytes_total, ..Progress::default() };
    let mut sink = TestSink { cancel, report, progress, last_emit: 0, names, result: TestReport::default() };
    (sink.report)(&sink.progress);
    archive.walk(password.or(archive.password.as_deref()), cancel, true, &mut sink)?;
    sink.progress.current.clear();
    (sink.report)(&sink.progress);
    Ok(sink.result)
}
