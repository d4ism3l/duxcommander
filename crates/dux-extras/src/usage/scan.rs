//! Cálculo recursivo del tamaño de una carpeta.
//!
//! Las carpetas pendientes van a una cola compartida de la que tiran varios hilos; cada carpeta
//! acumula lo suyo y, cuando ella y todas sus subcarpetas han terminado, vuelca su total en la
//! de arriba. No hay recursión, así que la profundidad del árbol no gasta pila.
//!
//! Qué se cuenta: el tamaño aparente (longitud) de ficheros y enlaces, y en Unix también el
//! espacio que ocupan en disco (bloques). Un enlace simbólico cuenta como enlace y no se
//! sigue. Un fichero con varios enlaces duros se cuenta una vez (Unix). Las carpetas en sí no
//! suman bytes. Una subcarpeta que no se puede leer suma un error y el recorrido continúa: el
//! total es entonces una cota inferior.

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs::{self, Metadata};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::ExtrasError;

const MAX_THREADS: usize = 16;
const PROGRESS_EVERY: Duration = Duration::from_millis(50);
const CANCEL_CHECK_EVERY: usize = 256;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Sizes {
    /// Suma de las longitudes de ficheros y enlaces.
    pub apparent: u64,
    /// Espacio ocupado en disco; `None` donde el sistema no lo da sin una consulta por fichero
    /// (Windows).
    pub on_disk: Option<u64>,
    pub files: u64,
    pub dirs: u64,
    pub links: u64,
    /// Carpetas o entradas que no se pudieron leer.
    pub errors: u64,
}

impl Sizes {
    pub(crate) fn add(&mut self, other: &Sizes) {
        self.apparent = self.apparent.saturating_add(other.apparent);
        self.on_disk = match (self.on_disk, other.on_disk) {
            (Some(a), Some(b)) => Some(a.saturating_add(b)),
            (a, b) => a.or(b),
        };
        self.files += other.files;
        self.dirs += other.dirs;
        self.links += other.links;
        self.errors += other.errors;
    }
}

/// Un nodo del árbol de tamaños. Solo se guardan los niveles pedidos y, de cada carpeta, sus
/// hijos mayores; el resto queda resumido en `other`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SizeNode {
    pub name: OsString,
    pub is_dir: bool,
    pub sizes: Sizes,
    /// Hijos guardados, de mayor a menor tamaño aparente.
    pub children: Vec<SizeNode>,
    /// Suma de los hijos que no se guardaron por pasar de `max_children`.
    pub other: Sizes,
    pub other_count: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScanOptions {
    /// Hilos de trabajo; 0 = según los procesadores disponibles.
    pub threads: usize,
    /// Niveles del árbol que se guardan por debajo de la raíz (0 = solo el total).
    pub tree_depth: usize,
    /// Hijos que se guardan por carpeta.
    pub max_children: usize,
    /// Entrar en otros sistemas de ficheros montados dentro del árbol (solo tiene efecto en Unix).
    pub cross_filesystems: bool,
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self { threads: 0, tree_depth: 3, max_children: 200, cross_filesystems: false }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Progress {
    pub files: u64,
    pub dirs: u64,
    pub bytes: u64,
    pub errors: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanEvent<'a> {
    Progress(Progress),
    /// Una subcarpeta directa de la raíz terminó: ya se conoce su total.
    ChildDone { name: &'a OsStr, sizes: Sizes },
}

struct Acc {
    parent: Option<Arc<Acc>>,
    name: OsString,
    depth: usize,
    /// Trabajos sin terminar: su propio listado más cada subcarpeta.
    pending: AtomicUsize,
    state: Mutex<AccState>,
}

#[derive(Default)]
struct AccState {
    sizes: Sizes,
    children: Vec<SizeNode>,
    other: Sizes,
    other_count: u64,
}

impl AccState {
    /// Deja solo los `keep` hijos mayores y resume el resto.
    fn trim(&mut self, keep: usize) {
        self.children.sort_by(|a, b| b.sizes.apparent.cmp(&a.sizes.apparent).then_with(|| a.name.cmp(&b.name)));
        for extra in self.children.drain(keep.min(self.children.len())..) {
            self.other.add(&extra.sizes);
            self.other_count += 1;
        }
    }

    fn push(&mut self, node: SizeNode, keep: usize) {
        self.children.push(node);
        if self.children.len() > keep.saturating_mul(4).max(64) {
            self.trim(keep);
        }
    }
}

struct Task {
    path: PathBuf,
    acc: Arc<Acc>,
}

#[derive(Default)]
struct Queue {
    tasks: Vec<Task>,
    active: usize,
    done: bool,
}

struct Shared<'a> {
    queue: Mutex<Queue>,
    wake: Condvar,
    cancel: &'a AtomicBool,
    options: ScanOptions,
    on_event: &'a (dyn Fn(ScanEvent) + Sync),
    seen_links: Mutex<HashSet<(u64, u64)>>,
    root_device: Option<u64>,
    root_error: Mutex<Option<ExtrasError>>,
    files: AtomicU64,
    dirs: AtomicU64,
    bytes: AtomicU64,
    errors: AtomicU64,
    last_progress: Mutex<Instant>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(unix)]
fn disk_bytes(meta: &Metadata) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    Some(meta.blocks().saturating_mul(512))
}

#[cfg(not(unix))]
fn disk_bytes(_: &Metadata) -> Option<u64> {
    None
}

#[cfg(unix)]
fn device(meta: &Metadata) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    Some(meta.dev())
}

#[cfg(not(unix))]
fn device(_: &Metadata) -> Option<u64> {
    None
}

/// Identidad de un fichero con más de un enlace duro; `None` si solo tiene uno.
#[cfg(unix)]
fn hard_link_id(meta: &Metadata) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    (meta.nlink() > 1).then(|| (meta.dev(), meta.ino()))
}

#[cfg(not(unix))]
fn hard_link_id(_: &Metadata) -> Option<(u64, u64)> {
    None
}

fn leaf_sizes(meta: &Metadata, shared: Option<&Shared>) -> Sizes {
    let link = meta.file_type().is_symlink();
    let repeated = !link && shared.is_some_and(|s| hard_link_id(meta).is_some_and(|id| !lock(&s.seen_links).insert(id)));
    let (apparent, on_disk) = if repeated { (0, disk_bytes(meta).map(|_| 0)) } else { (meta.len(), disk_bytes(meta)) };
    Sizes { apparent, on_disk, files: u64::from(!link), dirs: 0, links: u64::from(link), errors: 0 }
}

impl Shared<'_> {
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    fn progress(&self) -> Progress {
        let load = |n: &AtomicU64| n.load(Ordering::Relaxed);
        Progress { files: load(&self.files), dirs: load(&self.dirs), bytes: load(&self.bytes), errors: load(&self.errors) }
    }

    fn report(&self) {
        if let Ok(mut last) = self.last_progress.try_lock()
            && last.elapsed() >= PROGRESS_EVERY
        {
            *last = Instant::now();
            (self.on_event)(ScanEvent::Progress(self.progress()));
        }
    }

    fn next(&self) -> Option<Task> {
        let mut queue = lock(&self.queue);
        loop {
            if queue.done || self.cancelled() {
                queue.done = true;
                self.wake.notify_all();
                return None;
            }
            if let Some(task) = queue.tasks.pop() {
                queue.active += 1;
                return Some(task);
            }
            if queue.active == 0 {
                queue.done = true;
                self.wake.notify_all();
                return None;
            }
            queue = self.wake.wait_timeout(queue, PROGRESS_EVERY).unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    fn finished(&self, subdirs: Vec<Task>) {
        let mut queue = lock(&self.queue);
        let added = subdirs.len();
        queue.tasks.extend(subdirs);
        queue.active -= 1;
        if added > 0 || queue.active == 0 {
            self.wake.notify_all();
        }
    }

    /// Lista una carpeta: suma sus ficheros y devuelve sus subcarpetas como trabajos nuevos.
    fn list(&self, task: &Task) -> Vec<Task> {
        let acc = &task.acc;
        let mut own = AccState::default();
        let mut subdirs = Vec::new();
        let keep_children = acc.depth < self.options.tree_depth;
        let entries = match fs::read_dir(&task.path) {
            Ok(entries) => entries,
            Err(e) => {
                if acc.depth == 0 {
                    *lock(&self.root_error) = Some(e.into());
                }
                self.errors.fetch_add(1, Ordering::Relaxed);
                lock(&acc.state).sizes.errors += 1;
                return subdirs;
            }
        };
        for (index, entry) in entries.enumerate() {
            if index % CANCEL_CHECK_EVERY == 0 && self.cancelled() {
                break;
            }
            let found = entry.and_then(|entry| entry.file_type().map(|kind| (entry, kind)));
            let Ok((entry, kind)) = found else {
                own.sizes.errors += 1;
                self.errors.fetch_add(1, Ordering::Relaxed);
                continue;
            };
            if kind.is_dir() {
                own.sizes.dirs += 1;
                self.dirs.fetch_add(1, Ordering::Relaxed);
                let other_device = !self.options.cross_filesystems && self.root_device.is_some() && entry.metadata().ok().and_then(|m| device(&m)) != self.root_device;
                if !other_device {
                    acc.pending.fetch_add(1, Ordering::AcqRel);
                    let child = Acc { parent: Some(acc.clone()), name: entry.file_name(), depth: acc.depth + 1, pending: AtomicUsize::new(1), state: Mutex::default() };
                    subdirs.push(Task { path: entry.path(), acc: Arc::new(child) });
                }
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                own.sizes.errors += 1;
                self.errors.fetch_add(1, Ordering::Relaxed);
                continue;
            };
            let sizes = leaf_sizes(&meta, Some(self));
            own.sizes.add(&sizes);
            self.files.fetch_add(1, Ordering::Relaxed);
            self.bytes.fetch_add(sizes.apparent, Ordering::Relaxed);
            if keep_children {
                own.push(SizeNode { name: entry.file_name(), is_dir: false, sizes, children: Vec::new(), other: Sizes::default(), other_count: 0 }, self.options.max_children);
            }
        }
        let mut state = lock(&acc.state);
        state.sizes.add(&own.sizes);
        state.other.add(&own.other);
        state.other_count += own.other_count;
        for child in own.children {
            state.push(child, self.options.max_children);
        }
        subdirs
    }

    /// Da por terminado un trabajo de `acc`; si era el último, vuelca su total en la carpeta
    /// de arriba y repite hacia la raíz.
    fn complete(&self, mut acc: Arc<Acc>) {
        while acc.pending.fetch_sub(1, Ordering::AcqRel) == 1 {
            let Some(parent) = acc.parent.clone() else { break };
            let mut state = std::mem::take(&mut *lock(&acc.state));
            state.trim(self.options.max_children);
            let sizes = state.sizes;
            if acc.depth == 1 {
                (self.on_event)(ScanEvent::ChildDone { name: &acc.name, sizes });
            }
            let mut above = lock(&parent.state);
            above.sizes.add(&sizes);
            if acc.depth <= self.options.tree_depth {
                let node = SizeNode { name: acc.name.clone(), is_dir: true, sizes, children: state.children, other: state.other, other_count: state.other_count };
                above.push(node, self.options.max_children);
            }
            drop(above);
            acc = parent;
        }
    }

    fn work(&self) {
        while let Some(task) = self.next() {
            let subdirs = self.list(&task);
            self.finished(subdirs);
            self.complete(task.acc);
            self.report();
        }
    }
}

/// Calcula el tamaño de `root` y de lo que contiene. `on_event` recibe el progreso (como
/// mucho unas veinte veces por segundo, desde cualquiera de los hilos) y el total de cada
/// subcarpeta directa en cuanto se conoce. Si `root` es un fichero o un enlace devuelve solo
/// su tamaño. Falla si la raíz no se puede leer o si se cancela.
pub fn scan(root: &Path, options: &ScanOptions, cancel: &AtomicBool, on_event: &(dyn Fn(ScanEvent) + Sync)) -> Result<SizeNode, ExtrasError> {
    let meta = fs::symlink_metadata(root)?;
    let name = root.file_name().map(OsStr::to_os_string).unwrap_or_else(|| root.as_os_str().to_os_string());
    if !meta.is_dir() {
        return Ok(SizeNode { name, is_dir: false, sizes: leaf_sizes(&meta, None), children: Vec::new(), other: Sizes::default(), other_count: 0 });
    }
    let threads = match options.threads {
        0 => std::thread::available_parallelism().map_or(4, usize::from).min(8),
        n => n.min(MAX_THREADS),
    };
    let top = Arc::new(Acc { parent: None, name: name.clone(), depth: 0, pending: AtomicUsize::new(1), state: Mutex::default() });
    let shared = Shared {
        queue: Mutex::new(Queue { tasks: vec![Task { path: root.to_path_buf(), acc: top.clone() }], active: 0, done: false }),
        wake: Condvar::new(),
        cancel,
        options: *options,
        on_event,
        seen_links: Mutex::default(),
        root_device: device(&meta),
        root_error: Mutex::new(None),
        files: AtomicU64::new(0),
        dirs: AtomicU64::new(0),
        bytes: AtomicU64::new(0),
        errors: AtomicU64::new(0),
        last_progress: Mutex::new(Instant::now()),
    };
    std::thread::scope(|scope| {
        for _ in 1..threads {
            scope.spawn(|| shared.work());
        }
        shared.work();
    });
    if shared.cancelled() {
        return Err(ExtrasError::Cancelled);
    }
    if let Some(error) = lock(&shared.root_error).take() {
        return Err(error);
    }
    on_event(ScanEvent::Progress(shared.progress()));
    let mut state = std::mem::take(&mut *lock(&top.state));
    state.trim(options.max_children);
    Ok(SizeNode { name, is_dir: true, sizes: state.sizes, children: state.children, other: state.other, other_count: state.other_count })
}
