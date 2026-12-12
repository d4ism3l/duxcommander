//! Búsqueda de ficheros duplicados.
//!
//! Tres cribas, de la más barata a la más cara: mismo tamaño, mismo hash del comienzo
//! ([`PARTIAL_BYTES`]) y mismo hash BLAKE3 del fichero entero. Solo se lee completo lo que ha
//! pasado las dos primeras. No se siguen enlaces simbólicos, y en Unix dos nombres del mismo
//! inodo (enlaces duros) cuentan como un único fichero: borrar uno no liberaría espacio.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::{ItemError, MAX_ERRORS, NameMask, io_code, is_hidden, worker_count};

/// Bytes del comienzo del fichero que cubre el hash parcial.
pub const PARTIAL_BYTES: u64 = 16 * 1024;
const HASH_BLOCK: usize = 128 * 1024;
const PROGRESS_EVERY: Duration = Duration::from_millis(100);

type Hash = [u8; 32];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DupOptions {
    /// Los ficheros vacíos son todos iguales entre sí; por defecto no se tienen en cuenta.
    pub include_empty: bool,
    pub min_size: u64,
    pub max_size: Option<u64>,
    /// Con `false` no se miran los ocultos ni se entra en las carpetas ocultas.
    pub include_hidden: bool,
    /// `None` = sin límite; `0` = solo lo que hay directamente en cada carpeta raíz.
    pub max_depth: Option<u32>,
    /// Tope de ficheros candidatos en memoria; al alcanzarlo se deja de recorrer y el informe
    /// sale con `truncated`.
    pub max_files: usize,
    pub threads: Option<usize>,
    /// Solo los ficheros cuyo nombre acepta la máscara; sus exclusiones de carpetas evitan
    /// entrar en ellas.
    pub name: Option<NameMask>,
}

impl Default for DupOptions {
    fn default() -> Self {
        Self {
            include_empty: false,
            min_size: 0,
            max_size: None,
            include_hidden: true,
            max_depth: None,
            max_files: 5_000_000,
            threads: None,
            name: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DupPhase {
    Scanning,
    PartialHash,
    FullHash,
    Done,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DupProgress {
    pub phase: DupPhase,
    pub files_scanned: u64,
    /// Ficheros que siguen siendo candidatos en la fase actual.
    pub candidates: u64,
    pub bytes_hashed: u64,
    pub bytes_total: u64,
    pub current: PathBuf,
}

/// Ficheros de contenido idéntico, ordenados por ruta.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DupGroup {
    pub size: u64,
    /// BLAKE3 del contenido, en hexadecimal.
    pub hash: String,
    pub files: Vec<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DupReport {
    /// De mayor a menor tamaño. Si se canceló, vacío.
    pub groups: Vec<DupGroup>,
    pub files_scanned: u64,
    pub errors: Vec<ItemError>,
    pub errors_dropped: u64,
    pub truncated: bool,
    pub cancelled: bool,
}

impl DupReport {
    fn fail(&mut self, path: &Path, code: String) {
        if self.errors.len() < MAX_ERRORS {
            self.errors.push(ItemError { path: path.to_path_buf(), code });
        } else {
            self.errors_dropped += 1;
        }
    }
}

struct Candidate {
    path: PathBuf,
    size: u64,
    identity: Option<(u64, u64)>,
}

#[cfg(unix)]
fn identity(meta: &fs::Metadata) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    Some((meta.dev(), meta.ino()))
}

#[cfg(not(unix))]
fn identity(_meta: &fs::Metadata) -> Option<(u64, u64)> {
    None
}

struct Run<'a> {
    options: &'a DupOptions,
    cancel: &'a AtomicBool,
    report: DupReport,
    progress: DupProgress,
    on_progress: &'a mut dyn FnMut(&DupProgress),
    last_emit: Instant,
}

impl Run<'_> {
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    fn emit(&mut self) {
        self.last_emit = Instant::now();
        (self.on_progress)(&self.progress);
    }

    fn emit_throttled(&mut self) {
        if self.last_emit.elapsed() >= PROGRESS_EVERY {
            self.emit();
        }
    }

    fn enter(&mut self, phase: DupPhase, candidates: &[&Candidate], limit: Option<u64>) {
        self.progress.phase = phase;
        self.progress.candidates = candidates.len() as u64;
        self.progress.bytes_hashed = 0;
        self.progress.bytes_total = candidates.iter().map(|c| limit.map_or(c.size, |l| c.size.min(l))).sum();
        self.emit();
    }

    fn collect(&mut self, roots: &[PathBuf]) -> Vec<Candidate> {
        let mut stack: Vec<(PathBuf, u32)> = Vec::new();
        for root in roots {
            match fs::canonicalize(root) {
                Ok(path) if path.is_dir() => stack.push((path, 0)),
                Ok(_) => self.report.fail(root, "not_a_directory".into()),
                Err(e) => self.report.fail(root, io_code(&e)),
            }
        }
        let mut found = Vec::new();
        while let Some((dir, depth)) = stack.pop() {
            if self.cancelled() || self.report.truncated {
                break;
            }
            self.progress.current = dir.clone();
            self.emit_throttled();
            let reader = match fs::read_dir(&dir) {
                Ok(reader) => reader,
                Err(e) => {
                    self.report.fail(&dir, io_code(&e));
                    continue;
                }
            };
            for item in reader {
                if self.cancelled() {
                    break;
                }
                let Ok(item) = item else { continue };
                let Ok(file_type) = item.file_type() else { continue };
                if !file_type.is_dir() && !file_type.is_file() {
                    continue;
                }
                let path = item.path();
                let meta = match item.metadata() {
                    Ok(meta) => meta,
                    Err(e) => {
                        self.report.fail(&path, io_code(&e));
                        continue;
                    }
                };
                if !self.options.include_hidden && is_hidden(&item.file_name().to_string_lossy(), Some(&meta)) {
                    continue;
                }
                let name = item.file_name().to_string_lossy().into_owned();
                if file_type.is_dir() {
                    if self.options.name.as_ref().is_some_and(|m| m.excludes_dir(&name)) {
                        continue;
                    }
                    if self.options.max_depth.is_none_or(|max| depth < max) {
                        stack.push((path, depth + 1));
                    }
                    continue;
                }
                self.report.files_scanned += 1;
                self.progress.files_scanned += 1;
                if self.options.name.as_ref().is_some_and(|m| !m.matches(&name)) {
                    continue;
                }
                let size = meta.len();
                let wanted = (size > 0 || self.options.include_empty)
                    && size >= self.options.min_size
                    && self.options.max_size.is_none_or(|max| size <= max);
                if !wanted {
                    continue;
                }
                if found.len() >= self.options.max_files {
                    self.report.truncated = true;
                    break;
                }
                found.push(Candidate { path, size, identity: identity(&meta) });
            }
        }
        found.sort_by(|a, b| a.path.cmp(&b.path));
        found.dedup_by(|b, a| a.path == b.path);
        let mut seen = std::collections::HashSet::new();
        found.retain(|c| c.identity.is_none_or(|id| seen.insert(id)));
        found
    }

    /// Calcula en paralelo el hash de cada candidato (entero, o de sus primeros `limit` bytes).
    /// Un fichero ilegible se anota como error y deja de ser candidato.
    fn hash_all<'c>(&mut self, items: &[&'c Candidate], limit: Option<u64>) -> Vec<(&'c Candidate, Hash)> {
        let next = AtomicUsize::new(0);
        let hashed = AtomicU64::new(0);
        let cancel = self.cancel;
        let workers = worker_count(self.options.threads).min(items.len().max(1));
        let mut out = Vec::with_capacity(items.len());
        std::thread::scope(|scope| {
            let (sender, receiver) = mpsc::channel::<(usize, io::Result<Option<Hash>>)>();
            for _ in 0..workers {
                let sender = sender.clone();
                let (next, hashed) = (&next, &hashed);
                scope.spawn(move || {
                    let mut block = vec![0u8; HASH_BLOCK];
                    loop {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        if index >= items.len() || cancel.load(Ordering::Relaxed) {
                            break;
                        }
                        let result = hash_file(&items[index].path, limit, &mut block, cancel, hashed);
                        if sender.send((index, result)).is_err() {
                            break;
                        }
                    }
                });
            }
            drop(sender);
            for (index, result) in receiver {
                let item = items[index];
                match result {
                    Ok(Some(hash)) => out.push((item, hash)),
                    Ok(None) => {}
                    Err(e) => self.report.fail(&item.path, io_code(&e)),
                }
                self.progress.bytes_hashed = hashed.load(Ordering::Relaxed);
                self.progress.current = item.path.clone();
                self.emit_throttled();
            }
        });
        self.progress.bytes_hashed = hashed.load(Ordering::Relaxed);
        out
    }
}

/// `Ok(None)` si se canceló a mitad.
fn hash_file(
    path: &Path,
    limit: Option<u64>,
    block: &mut [u8],
    cancel: &AtomicBool,
    hashed: &AtomicU64,
) -> io::Result<Option<Hash>> {
    let mut file = File::open(path)?;
    let mut hasher = blake3::Hasher::new();
    let mut left = limit.unwrap_or(u64::MAX);
    while left > 0 {
        if cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let want = block.len().min(usize::try_from(left).unwrap_or(usize::MAX));
        let read = match file.read(&mut block[..want]) {
            Ok(0) => break,
            Ok(read) => read,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        hasher.update(&block[..read]);
        hashed.fetch_add(read as u64, Ordering::Relaxed);
        left -= read as u64;
    }
    Ok(Some(*hasher.finalize().as_bytes()))
}

/// Deja solo los candidatos cuya clave comparten al menos dos.
fn repeated<'c, K: std::hash::Hash + Eq>(items: Vec<(&'c Candidate, K)>) -> Vec<(K, Vec<&'c Candidate>)> {
    let mut groups: HashMap<K, Vec<&'c Candidate>> = HashMap::new();
    for (item, key) in items {
        groups.entry(key).or_default().push(item);
    }
    groups.into_iter().filter(|(_, members)| members.len() > 1).collect()
}

/// Busca grupos de ficheros idénticos bajo `roots`. Los fallos de lectura se anotan en
/// `DupReport::errors` y el trabajo sigue. `progress` se llama desde el hilo que llama.
pub fn find_duplicates(
    roots: &[PathBuf],
    options: &DupOptions,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(&DupProgress),
) -> DupReport {
    let mut run = Run {
        options,
        cancel,
        report: DupReport::default(),
        progress: DupProgress {
            phase: DupPhase::Scanning,
            files_scanned: 0,
            candidates: 0,
            bytes_hashed: 0,
            bytes_total: 0,
            current: PathBuf::new(),
        },
        on_progress: progress,
        last_emit: Instant::now(),
    };
    run.emit();
    let found = run.collect(roots);

    let by_size = repeated(found.iter().map(|c| (c, c.size)).collect());
    let same_size: Vec<&Candidate> = by_size.into_iter().flat_map(|(_, members)| members).collect();
    run.enter(DupPhase::PartialHash, &same_size, Some(PARTIAL_BYTES));
    let partial = run.hash_all(&same_size, Some(PARTIAL_BYTES));
    let by_partial = repeated(partial.into_iter().map(|(c, hash)| (c, (c.size, hash))).collect());

    let mut identical: Vec<(&Candidate, (u64, Hash))> = Vec::new();
    let mut to_read: Vec<&Candidate> = Vec::new();
    for ((size, hash), members) in by_partial {
        if size <= PARTIAL_BYTES {
            identical.extend(members.into_iter().map(|c| (c, (size, hash))));
        } else {
            to_read.extend(members);
        }
    }
    run.enter(DupPhase::FullHash, &to_read, None);
    let full = run.hash_all(&to_read, None);
    identical.extend(full.into_iter().map(|(c, hash)| (c, (c.size, hash))));

    run.report.cancelled = run.cancelled();
    if !run.report.cancelled {
        run.report.groups = repeated(identical)
            .into_iter()
            .map(|((size, hash), mut members)| {
                members.sort_by(|a, b| a.path.cmp(&b.path));
                DupGroup {
                    size,
                    hash: blake3::Hash::from_bytes(hash).to_hex().to_string(),
                    files: members.into_iter().map(|c| c.path.clone()).collect(),
                }
            })
            .collect();
        run.report.groups.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.files.cmp(&b.files)));
    }
    run.progress.phase = if run.report.cancelled { DupPhase::Cancelled } else { DupPhase::Done };
    run.progress.candidates = run.report.groups.iter().map(|g| g.files.len() as u64).sum();
    run.progress.current = PathBuf::new();
    run.emit();
    run.report
}
