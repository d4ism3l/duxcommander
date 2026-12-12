//! Recorrido en paralelo y filtrado.
//!
//! Hilos propios de la biblioteca estándar en vez de `ignore`/`walkdir` + `rayon`: el callback
//! del llamante es un `&mut dyn FnMut` que no puede cruzar hilos, así que los trabajadores
//! envían los eventos por un canal acotado y es el hilo que llamó a [`search`] quien los
//! entrega. Una pila compartida de carpetas pendientes basta para repartir el trabajo y evita
//! dependencias. El canal acotado frena a los trabajadores si la interfaz consume despacio.

use std::fs::{self, DirEntry, Metadata};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use regex::Regex;

use crate::content::{self, ContentMatcher, Outcome, Scratch};
use crate::pattern::build_regex;
use crate::{
    AgeUnit, ArchiveItem, ArchiveLister, Event, KindFilter, NameMask, NamePattern, Query, SearchError, Summary, io_code, is_hidden, modified_ms,
    worker_count,
};

const PROGRESS_EVERY: Duration = Duration::from_millis(100);
const IDLE_WAIT: Duration = Duration::from_millis(50);
const CHANNEL_CAPACITY: usize = 4096;

enum NameMatcher {
    Mask(NameMask),
    Regex(Regex),
}

/// La consulta ya validada: patrones compilados y fechas resueltas.
pub(crate) struct Compiled {
    name: NameMatcher,
    pub(crate) max_depth: Option<u32>,
    kind: KindFilter,
    min_size: Option<u64>,
    max_size: Option<u64>,
    from_ms: Option<i64>,
    to_ms: Option<i64>,
    pub(crate) attr_hidden: Option<bool>,
    attr_readonly: Option<bool>,
    pub(crate) include_hidden: bool,
    content: Option<ContentMatcher>,
}

impl Compiled {
    pub fn new(query: &Query) -> Result<Self, SearchError> {
        let name = match &query.name {
            NamePattern::Mask(text) => NameMatcher::Mask(NameMask::parse_search(text, query.case_sensitive)?),
            NamePattern::Regex(text) => NameMatcher::Regex(build_regex(text, false, query.case_sensitive)?),
        };
        let content = match &query.content {
            Some(c) if !c.text.is_empty() => Some(ContentMatcher::new(c)?),
            _ => None,
        };
        let newest_allowed = query.not_older_than.map(|age| {
            let unit_ms: i64 = match age.unit {
                AgeUnit::Minutes => 60_000,
                AgeUnit::Hours => 3_600_000,
                AgeUnit::Days => 86_400_000,
                AgeUnit::Weeks => 7 * 86_400_000,
                AgeUnit::Months => 30 * 86_400_000,
                AgeUnit::Years => 365 * 86_400_000,
            };
            let span = i64::try_from(age.amount).unwrap_or(i64::MAX).saturating_mul(unit_ms);
            now_ms().saturating_sub(span)
        });
        let from_ms = match (query.modified_from_ms, newest_allowed) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
        Ok(Self {
            name,
            max_depth: query.max_depth,
            kind: query.kind,
            min_size: query.min_size,
            max_size: query.max_size,
            from_ms,
            to_ms: query.modified_to_ms,
            attr_hidden: query.attr_hidden,
            attr_readonly: query.attr_readonly,
            include_hidden: query.include_hidden,
            content,
        })
    }

    pub(crate) fn name_matches(&self, name: &str, is_dir: bool) -> bool {
        match &self.name {
            NameMatcher::Mask(mask) if is_dir => mask.matches_dir(name),
            NameMatcher::Mask(mask) => mask.matches(name),
            NameMatcher::Regex(regex) => regex.is_match(name),
        }
    }

    pub(crate) fn prunes_dir(&self, name: &str) -> bool {
        matches!(&self.name, NameMatcher::Mask(mask) if mask.excludes_dir(name))
    }

    pub(crate) fn files_only(&self) -> bool {
        self.min_size.is_some() || self.max_size.is_some() || self.content.is_some()
    }

    pub(crate) fn kind_ok(&self, is_dir: bool) -> bool {
        match self.kind {
            KindFilter::Files => !is_dir,
            KindFilter::Dirs => is_dir,
            KindFilter::Both => true,
        }
    }

    /// Tamaño, fecha y solo lectura, comunes al disco y a los comprimidos.
    pub(crate) fn keeps(&self, size: u64, modified: Option<i64>, readonly: bool) -> bool {
        !(self.attr_readonly.is_some_and(|wanted| wanted != readonly)
            || self.min_size.is_some_and(|min| size < min)
            || self.max_size.is_some_and(|max| size > max)
            || self.from_ms.is_some_and(|from| modified.is_none_or(|m| m < from))
            || self.to_ms.is_some_and(|to| modified.is_none_or(|m| m > to)))
    }

    /// Si una entrada de comprimido a `depth` del comprimido (1 = primer nivel) es resultado.
    /// Las entradas se tratan como de solo lectura y ocultas si su nombre empieza por punto.
    fn archive_item_matches(&self, item: &ArchiveItem, archive_depth: u32) -> bool {
        let parts: Vec<&str> = item.path.split('/').collect();
        let Some((name, dirs)) = parts.split_last() else { return false };
        let inner_depth = u32::try_from(parts.len()).unwrap_or(u32::MAX);
        if self.max_depth.is_some_and(|max| archive_depth.saturating_add(inner_depth) > max + 1) {
            return false;
        }
        let hidden_dir = dirs.iter().any(|d| d.starts_with('.'));
        let hidden = name.starts_with('.');
        if (!self.include_hidden && (hidden || hidden_dir)) || dirs.iter().any(|d| self.prunes_dir(d)) {
            return false;
        }
        self.content.is_none()
            && self.kind_ok(item.is_dir)
            && !(item.is_dir && self.files_only())
            && self.name_matches(name, item.is_dir)
            && self.attr_hidden.is_none_or(|wanted| wanted == hidden)
            && self.keeps(if item.is_dir { 0 } else { item.size }, item.modified_ms, true)
    }
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).ok().and_then(|d| i64::try_from(d.as_millis()).ok()).unwrap_or(0)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Default)]
struct Pending {
    stack: Vec<(PathBuf, u32)>,
    active: usize,
}

struct Shared<'a> {
    compiled: &'a Compiled,
    archives: Option<&'a dyn ArchiveLister>,
    cancel: &'a AtomicBool,
    /// El receptor desapareció (el callback entró en pánico): no tiene sentido seguir.
    orphaned: AtomicBool,
    pending: Mutex<Pending>,
    wake: Condvar,
    dirs_scanned: AtomicU64,
    files_scanned: AtomicU64,
    current_dir: Mutex<PathBuf>,
}

impl Shared<'_> {
    fn stopped(&self) -> bool {
        self.cancel.load(Ordering::Relaxed) || self.orphaned.load(Ordering::Relaxed)
    }
}

/// Devuelve al terminar una carpeta sus subcarpetas a la pila y la da por atendida, también si
/// el hilo muere a mitad: sin esto los demás esperarían para siempre.
struct DirTicket<'a, 'b> {
    shared: &'a Shared<'b>,
    subdirs: Vec<(PathBuf, u32)>,
}

impl Drop for DirTicket<'_, '_> {
    fn drop(&mut self) {
        let mut pending = lock(&self.shared.pending);
        pending.stack.append(&mut self.subdirs);
        pending.active -= 1;
        drop(pending);
        self.shared.wake.notify_all();
    }
}

/// Metadatos de una entrada, leídos (sin seguir enlaces) solo si algún filtro los necesita.
struct LazyMeta<'a> {
    item: &'a DirEntry,
    loaded: Option<std::io::Result<Metadata>>,
}

impl LazyMeta<'_> {
    fn get(&mut self) -> Result<&Metadata, String> {
        self.loaded.get_or_insert_with(|| self.item.metadata()).as_ref().map_err(io_code)
    }
}

struct Worker<'a, 'b> {
    shared: &'a Shared<'b>,
    events: SyncSender<Event>,
    scratch: Scratch,
}

impl Worker<'_, '_> {
    fn send(&self, event: Event) {
        if self.events.send(event).is_err() {
            self.shared.orphaned.store(true, Ordering::Relaxed);
        }
    }

    fn fail(&self, path: PathBuf, code: String) {
        self.send(Event::Error { path, code });
    }

    fn run(&mut self) {
        while let Some((dir, depth)) = self.next_dir() {
            let mut ticket = DirTicket { shared: self.shared, subdirs: Vec::new() };
            self.scan_dir(&dir, depth, &mut ticket.subdirs);
        }
    }

    fn next_dir(&self) -> Option<(PathBuf, u32)> {
        let shared = self.shared;
        let mut pending = lock(&shared.pending);
        loop {
            if shared.stopped() {
                return None;
            }
            if let Some(job) = pending.stack.pop() {
                pending.active += 1;
                return Some(job);
            }
            if pending.active == 0 {
                shared.wake.notify_all();
                return None;
            }
            pending = shared.wake.wait_timeout(pending, IDLE_WAIT).unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    fn scan_dir(&mut self, dir: &Path, depth: u32, subdirs: &mut Vec<(PathBuf, u32)>) {
        let shared = self.shared;
        *lock(&shared.current_dir) = dir.to_path_buf();
        shared.dirs_scanned.fetch_add(1, Ordering::Relaxed);
        let reader = match fs::read_dir(dir) {
            Ok(reader) => reader,
            Err(e) => return self.fail(dir.to_path_buf(), io_code(&e)),
        };
        for item in reader {
            if shared.stopped() {
                return;
            }
            let item = match item {
                Ok(item) => item,
                Err(e) => {
                    self.fail(dir.to_path_buf(), io_code(&e));
                    continue;
                }
            };
            self.visit(&item, depth, subdirs);
        }
    }

    /// Un enlace simbólico nunca es carpeta aquí: `file_type` no lo sigue, así que no se entra.
    fn visit(&mut self, item: &DirEntry, depth: u32, subdirs: &mut Vec<(PathBuf, u32)>) {
        let compiled = self.shared.compiled;
        let file_type = match item.file_type() {
            Ok(file_type) => file_type,
            Err(e) => return self.fail(item.path(), io_code(&e)),
        };
        let is_dir = file_type.is_dir();
        let os_name = item.file_name();
        let name = os_name.to_string_lossy();
        let mut meta = LazyMeta { item, loaded: None };

        #[cfg(windows)]
        let hidden = is_hidden(&name, meta.get().ok());
        #[cfg(not(windows))]
        let hidden = is_hidden(&name, None);

        if hidden && !compiled.include_hidden {
            return;
        }
        if is_dir {
            if compiled.prunes_dir(&name) {
                return;
            }
            if compiled.max_depth.is_none_or(|max| depth < max) {
                subdirs.push((item.path(), depth + 1));
            }
        } else {
            self.shared.files_scanned.fetch_add(1, Ordering::Relaxed);
            if let Some(lister) = self.shared.archives
                && compiled.content.is_none()
                && file_type.is_file()
                && compiled.max_depth.is_none_or(|max| depth < max)
                && lister.wants(&name)
            {
                self.scan_archive(lister, &item.path(), depth);
            }
        }

        if !compiled.kind_ok(is_dir) || (is_dir && compiled.files_only()) || !compiled.name_matches(&name, is_dir) {
            return;
        }
        if compiled.attr_hidden.is_some_and(|wanted| wanted != hidden) {
            return;
        }
        let meta = match meta.get() {
            Ok(meta) => meta,
            Err(code) => return self.fail(item.path(), code),
        };
        let size = if is_dir { 0 } else { meta.len() };
        let modified = modified_ms(meta);
        if !compiled.keeps(size, modified, meta.permissions().readonly()) {
            return;
        }

        let path = item.path();
        let mut line = None;
        if let Some(matcher) = &compiled.content {
            if !file_type.is_file() || matcher.max_file_size.is_some_and(|max| size > max) {
                return;
            }
            let shared = self.shared;
            match content::scan(&path, matcher, &mut self.scratch, &|| shared.stopped()) {
                Ok(Outcome::Hit(number, text)) if !matcher.invert => line = Some((number, text)),
                Ok(Outcome::NoHit) if matcher.invert => {}
                Ok(_) => return,
                Err(e) => return self.fail(path, io_code(&e)),
            }
        }
        self.send(Event::Match { path, is_dir, size, modified_ms: modified, line });
    }
}

impl Worker<'_, '_> {
    /// Entrega las entradas del comprimido `archive`, que está en una carpeta de profundidad
    /// `depth`, que cumplen la consulta.
    fn scan_archive(&mut self, lister: &dyn ArchiveLister, archive: &Path, depth: u32) {
        let items = match lister.list(archive, self.shared.cancel) {
            Ok(items) => items,
            Err(code) => return self.fail(archive.to_path_buf(), code),
        };
        let compiled = self.shared.compiled;
        for item in items {
            if self.shared.stopped() {
                return;
            }
            if !item.is_dir {
                self.shared.files_scanned.fetch_add(1, Ordering::Relaxed);
            }
            if compiled.archive_item_matches(&item, depth + 1) {
                let path = item.path.split('/').fold(archive.to_path_buf(), |p, part| p.join(part));
                let size = if item.is_dir { 0 } else { item.size };
                self.send(Event::Match { path, is_dir: item.is_dir, size, modified_ms: item.modified_ms, line: None });
            }
        }
    }
}

/// Carpetas raíz válidas, sin repetidas. La raíz sí se resuelve aunque sea un enlace: es la
/// carpeta que el usuario pidió expresamente.
fn resolve_roots(roots: &[PathBuf], on_event: &mut dyn FnMut(Event), errors: &mut u64) -> Vec<(PathBuf, u32)> {
    let mut seen: Vec<PathBuf> = Vec::new();
    let mut out = Vec::new();
    for root in roots {
        let code = match fs::metadata(root) {
            Ok(meta) if meta.is_dir() => {
                let identity = fs::canonicalize(root).unwrap_or_else(|_| root.clone());
                if !seen.contains(&identity) {
                    seen.push(identity);
                    out.push((root.clone(), 0));
                }
                continue;
            }
            Ok(_) => "not_a_directory".to_owned(),
            Err(e) => io_code(&e),
        };
        *errors += 1;
        on_event(Event::Error { path: root.clone(), code });
    }
    out.reverse();
    out
}

/// Ejecuta la búsqueda y entrega cada resultado por `on_event` según aparece, desde el hilo
/// que llama. El orden de los resultados no está definido. Un fallo al leer una carpeta se
/// entrega como [`Event::Error`] y la búsqueda sigue. Con `cancel` a `true` se deja de
/// entregar resultados y se vuelve enseguida con `Summary::cancelled`.
///
/// Solo devuelve error si la consulta es inválida (`invalid_pattern`, `no_roots`).
pub fn search(query: &Query, cancel: &AtomicBool, on_event: &mut dyn FnMut(Event)) -> Result<Summary, SearchError> {
    search_with(query, None, cancel, on_event)
}

/// Como [`search`], y además busca dentro de los comprimidos que `archives` acepte. Con una
/// búsqueda de contenido no se entra en ellos.
pub fn search_with(
    query: &Query,
    archives: Option<&dyn ArchiveLister>,
    cancel: &AtomicBool,
    on_event: &mut dyn FnMut(Event),
) -> Result<Summary, SearchError> {
    let compiled = Compiled::new(query)?;
    if query.roots.is_empty() {
        return Err(SearchError::NoRoots);
    }
    let mut summary = Summary::default();
    let roots = resolve_roots(&query.roots, on_event, &mut summary.errors);
    let shared = Shared {
        compiled: &compiled,
        archives,
        cancel,
        orphaned: AtomicBool::new(false),
        pending: Mutex::new(Pending { stack: roots, active: 0 }),
        wake: Condvar::new(),
        dirs_scanned: AtomicU64::new(0),
        files_scanned: AtomicU64::new(0),
        current_dir: Mutex::new(PathBuf::new()),
    };
    let progress = |shared: &Shared<'_>| Event::Progress {
        dirs_scanned: shared.dirs_scanned.load(Ordering::Relaxed),
        files_scanned: shared.files_scanned.load(Ordering::Relaxed),
        current_dir: lock(&shared.current_dir).clone(),
    };
    let (sender, receiver) = mpsc::sync_channel::<Event>(CHANNEL_CAPACITY);

    std::thread::scope(|scope| {
        let receiver = receiver;
        for _ in 0..worker_count(query.threads) {
            let mut worker = Worker { shared: &shared, events: sender.clone(), scratch: Scratch::new() };
            scope.spawn(move || worker.run());
        }
        drop(sender);
        let mut last_progress = Instant::now();
        loop {
            match receiver.recv_timeout(PROGRESS_EVERY) {
                Ok(event) if !cancel.load(Ordering::Relaxed) => {
                    match &event {
                        Event::Match { .. } => summary.matches += 1,
                        Event::Error { .. } => summary.errors += 1,
                        Event::Progress { .. } => {}
                    }
                    on_event(event);
                }
                Ok(_) | Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            if last_progress.elapsed() >= PROGRESS_EVERY && !cancel.load(Ordering::Relaxed) {
                last_progress = Instant::now();
                on_event(progress(&shared));
            }
        }
    });

    summary.dirs_scanned = shared.dirs_scanned.load(Ordering::Relaxed);
    summary.files_scanned = shared.files_scanned.load(Ordering::Relaxed);
    summary.cancelled = cancel.load(Ordering::Relaxed);
    on_event(progress(&shared));
    Ok(summary)
}
