//! Índice de nombres de una carpeta entera para buscar por nombre en milisegundos en vez de
//! recorrer el disco. Diseño tomado de `rf-win/src/nameindex.rs` de rustyfiles (MIT, © Özer
//! Güzel), reescrito sin dependencias de Windows.
//!
//! Una entrada por fichero o carpeta en columnas (padre, nombre, marcas): 9 bytes por entrada.
//! Cada nombre distinto se guarda una sola vez en una tabla de nombres, porque la mayoría se
//! repiten. La entrada 0 es la carpeta raíz. El padre de una entrada tiene siempre un número
//! menor que ella, también tras añadir y compactar: así no hay ciclos y un fichero guardado se
//! puede validar de una pasada.
//!
//! Se construye recorriendo la raíz en paralelo, sin seguir enlaces, sin entrar en las carpetas
//! de nombre excluido ni en las de otro sistema de ficheros (quedan como entrada, sin contenido).
//! Para buscar se compara cada nombre distinto una vez y luego se escogen las entradas que lo
//! llevan; una entrada cuenta solo si ninguna carpeta por encima se ha quitado. Los resultados
//! se leen del disco antes de entregarse, así que lo que ya no existe no aparece.
//! [`NameIndex::refresh_dirs`] vuelve a leer las carpetas que cambiaron.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::engine::Compiled;
use crate::{Event, Query, SearchError, Summary, io_code, is_hidden, modified_ms, worker_count};

const NONE: u32 = u32::MAX;
const DIR: u8 = 1;
const HIDDEN: u8 = 2;
const LINK: u8 = 4;
/// Carpeta que está en el índice pero cuyo contenido no (excluida o de otro sistema de ficheros).
const SKIPPED: u8 = 8;
const REMOVED: u8 = 128;

const MAGIC: &[u8; 8] = b"DUXNIDX\0";
const VERSION: u32 = 1;
/// Tope de entradas: con más, el índice dejaría de ser pequeño y los números de 32 bits peligran.
pub const MAX_ENTRIES: usize = 200_000_000;
const PROGRESS_EVERY: Duration = Duration::from_millis(100);
const IDLE_WAIT: Duration = Duration::from_millis(50);

/// Carpetas que por defecto no se indexan: cachés, dependencias y control de versiones.
pub const DEFAULT_EXCLUDED: &[&str] =
    &[".git", ".hg", ".svn", "node_modules", "__pycache__", ".cache", ".cargo", ".rustup", ".gradle", ".m2", ".npm", ".pnpm-store", "Trash"];

#[derive(Debug)]
pub enum IndexError {
    Cancelled,
    TooBig,
    Io(io::Error),
    BadFile,
}

impl IndexError {
    pub fn code(&self) -> String {
        match self {
            Self::Cancelled => "cancelled".into(),
            Self::TooBig => "index_too_big".into(),
            Self::Io(e) => io_code(e),
            Self::BadFile => "index_bad_file".into(),
        }
    }
}

impl From<io::Error> for IndexError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// Cómo se construye un índice.
#[derive(Debug, Clone, Default)]
pub struct BuildOptions {
    /// Nombres de carpeta en los que no se entra (sin distinguir mayúsculas).
    pub excluded: Vec<String>,
    /// Hilos del recorrido; `None` elige según los núcleos.
    pub threads: Option<usize>,
}

/// Números de un índice para mostrarlos.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndexStats {
    pub entries: usize,
    pub distinct_names: usize,
    pub memory: usize,
    pub built_ms: i64,
    pub updated_ms: i64,
}

#[cfg(unix)]
fn os_bytes(s: &OsStr) -> Cow<'_, [u8]> {
    use std::os::unix::ffi::OsStrExt;
    Cow::Borrowed(s.as_bytes())
}

#[cfg(not(unix))]
fn os_bytes(s: &OsStr) -> Cow<'_, [u8]> {
    Cow::Owned(s.to_string_lossy().into_owned().into_bytes())
}

#[cfg(unix)]
fn push_bytes(path: &mut PathBuf, bytes: &[u8]) {
    use std::os::unix::ffi::OsStrExt;
    path.push(OsStr::from_bytes(bytes));
}

#[cfg(not(unix))]
fn push_bytes(path: &mut PathBuf, bytes: &[u8]) {
    path.push(String::from_utf8_lossy(bytes).as_ref());
}

#[cfg(unix)]
fn device(meta: &fs::Metadata) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    Some(meta.dev())
}

#[cfg(not(unix))]
fn device(_meta: &fs::Metadata) -> Option<u64> {
    None
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).ok().and_then(|d| i64::try_from(d.as_millis()).ok()).unwrap_or(0)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Cada nombre distinto una vez: el nombre `k` es `pool[off[k]..off[k + 1]]`, y `slots` es una
/// tabla de direccionamiento abierto con los números de nombre por su hash.
#[derive(Debug, Clone)]
struct Names {
    pool: Vec<u8>,
    off: Vec<u32>,
    slots: Vec<u32>,
}

impl Names {
    fn new() -> Self {
        let mut names = Names { pool: Vec::new(), off: vec![0], slots: vec![NONE; 1024] };
        names.intern(b"");
        names
    }

    fn len(&self) -> usize {
        self.off.len() - 1
    }

    fn get(&self, k: u32) -> &[u8] {
        &self.pool[self.off[k as usize] as usize..self.off[k as usize + 1] as usize]
    }

    fn hash(name: &[u8]) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for &b in name {
            h = (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3);
        }
        h ^ (h >> 29)
    }

    fn slot_of(&self, name: &[u8]) -> (usize, Option<u32>) {
        let mask = self.slots.len() - 1;
        let mut i = (Self::hash(name) as usize) & mask;
        loop {
            match self.slots[i] {
                NONE => return (i, None),
                k if self.get(k) == name => return (i, Some(k)),
                _ => i = (i + 1) & mask,
            }
        }
    }

    fn find(&self, name: &[u8]) -> Option<u32> {
        self.slot_of(name).1
    }

    fn intern(&mut self, name: &[u8]) -> u32 {
        let (slot, found) = self.slot_of(name);
        if let Some(k) = found {
            return k;
        }
        let k = self.len() as u32;
        self.pool.extend_from_slice(name);
        self.off.push(self.pool.len() as u32);
        self.slots[slot] = k;
        if self.len() * 2 > self.slots.len() {
            self.rehash(self.slots.len() * 2);
        }
        k
    }

    fn rehash(&mut self, size: usize) {
        let mut slots = vec![NONE; size.next_power_of_two().max(1024)];
        let mask = slots.len() - 1;
        for k in 0..self.len() as u32 {
            let mut i = (Self::hash(self.get(k)) as usize) & mask;
            while slots[i] != NONE {
                i = (i + 1) & mask;
            }
            slots[i] = k;
        }
        self.slots = slots;
    }

    fn memory(&self) -> usize {
        self.pool.capacity() + self.off.capacity() * 4 + self.slots.capacity() * 4
    }
}

pub struct NameIndex {
    root: PathBuf,
    parent: Vec<u32>,
    name_id: Vec<u32>,
    flags: Vec<u8>,
    names: Names,
    /// Carpetas por (padre, nombre): encontrar la entrada de una ruta.
    dirs: HashMap<(u32, u32), u32>,
    removed: usize,
    excluded: Vec<String>,
    device: Option<u64>,
    built_ms: i64,
    updated_ms: i64,
}

/// El listado de una carpeta hecho por un hilo del recorrido: entradas `base..base + len`.
struct Chunk {
    base: u32,
    parent: u32,
    ids: Vec<u32>,
    flags: Vec<u8>,
}

#[derive(Default)]
struct Pending {
    stack: Vec<(PathBuf, u32)>,
    active: usize,
}

struct Build<'a> {
    excluded: &'a [String],
    device: Option<u64>,
    cancel: &'a AtomicBool,
    next: AtomicU32,
    too_big: AtomicBool,
    names: Mutex<Names>,
    chunks: Mutex<Vec<Chunk>>,
    pending: Mutex<Pending>,
    wake: Condvar,
    scanned: &'a AtomicU64,
}

impl Build<'_> {
    fn stopped(&self) -> bool {
        self.cancel.load(Ordering::Relaxed) || self.too_big.load(Ordering::Relaxed)
    }

    fn next_dir(&self) -> Option<(PathBuf, u32)> {
        let mut pending = lock(&self.pending);
        loop {
            if self.stopped() {
                return None;
            }
            if let Some(job) = pending.stack.pop() {
                pending.active += 1;
                return Some(job);
            }
            if pending.active == 0 {
                self.wake.notify_all();
                return None;
            }
            pending = self.wake.wait_timeout(pending, IDLE_WAIT).unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    fn done_dir(&self, mut subdirs: Vec<(PathBuf, u32)>) {
        let mut pending = lock(&self.pending);
        pending.stack.append(&mut subdirs);
        pending.active -= 1;
        drop(pending);
        self.wake.notify_all();
    }

    fn run(&self) {
        while let Some((dir, id)) = self.next_dir() {
            let subdirs = self.list(&dir, id);
            self.done_dir(subdirs);
        }
    }

    fn list(&self, dir: &Path, parent: u32) -> Vec<(PathBuf, u32)> {
        let mut subdirs = Vec::new();
        let Some(listing) = read_listing(dir, self.excluded, self.device) else { return subdirs };
        self.scanned.fetch_add(listing.len() as u64, Ordering::Relaxed);
        let n = u32::try_from(listing.len()).unwrap_or(u32::MAX);
        let base = self.next.fetch_add(n, Ordering::Relaxed);
        if base as usize + n as usize > MAX_ENTRIES {
            self.too_big.store(true, Ordering::Relaxed);
            return subdirs;
        }
        let ids: Vec<u32> = {
            let mut names = lock(&self.names);
            listing.iter().map(|e| names.intern(&e.name)).collect()
        };
        let mut flags = Vec::with_capacity(listing.len());
        for (k, entry) in listing.into_iter().enumerate() {
            if entry.flags & DIR != 0 && entry.flags & SKIPPED == 0 {
                subdirs.push((dir.join(entry.os_name), base + k as u32));
            }
            flags.push(entry.flags);
        }
        lock(&self.chunks).push(Chunk { base, parent, ids, flags });
        subdirs
    }
}

struct Listed {
    name: Vec<u8>,
    os_name: std::ffi::OsString,
    flags: u8,
}

/// Lee una carpeta sin seguir enlaces. `None` si no se puede leer: queda sin contenido.
fn read_listing(dir: &Path, excluded: &[String], dev: Option<u64>) -> Option<Vec<Listed>> {
    let reader = fs::read_dir(dir).ok()?;
    let mut out = Vec::new();
    for item in reader.flatten() {
        let Ok(file_type) = item.file_type() else { continue };
        let os_name = item.file_name();
        let name_text = os_name.to_string_lossy();
        #[cfg(windows)]
        let hidden = is_hidden(&name_text, item.metadata().ok().as_ref());
        #[cfg(not(windows))]
        let hidden = is_hidden(&name_text, None);
        let mut flags = if hidden { HIDDEN } else { 0 };
        if file_type.is_symlink() {
            flags |= LINK;
        } else if file_type.is_dir() {
            flags |= DIR;
            let lower = name_text.to_lowercase();
            let excluded_name = excluded.contains(&lower);
            let other_device = dev.is_some() && item.metadata().ok().as_ref().and_then(device) != dev;
            if excluded_name || other_device {
                flags |= SKIPPED;
            }
        }
        out.push(Listed { name: os_bytes(&os_name).into_owned(), os_name, flags });
    }
    Some(out)
}

impl NameIndex {
    fn empty(root: PathBuf, excluded: Vec<String>, device: Option<u64>) -> Self {
        let now = now_ms();
        NameIndex {
            root,
            parent: vec![NONE],
            name_id: vec![0],
            flags: vec![DIR],
            names: Names::new(),
            dirs: HashMap::new(),
            removed: 0,
            excluded,
            device,
            built_ms: now,
            updated_ms: now,
        }
    }

    /// Recorre `root` y devuelve su índice. `scanned` cuenta las entradas leídas, para mostrar
    /// el avance. Cancelado devuelve [`IndexError::Cancelled`]: un índice a medias no sirve.
    pub fn build(root: &Path, options: &BuildOptions, cancel: &AtomicBool, scanned: &AtomicU64) -> Result<NameIndex, IndexError> {
        let meta = fs::metadata(root)?;
        if !meta.is_dir() {
            return Err(IndexError::Io(io::Error::new(io::ErrorKind::NotADirectory, "not a directory")));
        }
        let excluded: Vec<String> = options.excluded.iter().map(|x| x.trim().to_lowercase()).filter(|x| !x.is_empty()).collect();
        let mut ix = NameIndex::empty(root.to_path_buf(), excluded.clone(), device(&meta));
        let build = Build {
            excluded: &excluded,
            device: ix.device,
            cancel,
            next: AtomicU32::new(1),
            too_big: AtomicBool::new(false),
            names: Mutex::new(Names::new()),
            chunks: Mutex::new(Vec::new()),
            pending: Mutex::new(Pending { stack: vec![(root.to_path_buf(), 0)], active: 0 }),
            wake: Condvar::new(),
            scanned,
        };
        std::thread::scope(|s| {
            for _ in 0..worker_count(options.threads) {
                s.spawn(|| build.run());
            }
        });
        if build.too_big.load(Ordering::Relaxed) {
            return Err(IndexError::TooBig);
        }
        if cancel.load(Ordering::Relaxed) {
            return Err(IndexError::Cancelled);
        }
        let total = build.next.load(Ordering::Relaxed) as usize;
        ix.names = build.names.into_inner().unwrap_or_else(PoisonError::into_inner);
        ix.parent.resize(total, NONE);
        ix.name_id.resize(total, 0);
        ix.flags.resize(total, REMOVED);
        for chunk in build.chunks.into_inner().unwrap_or_else(PoisonError::into_inner) {
            for (k, (&id, &flags)) in chunk.ids.iter().zip(&chunk.flags).enumerate() {
                let i = chunk.base as usize + k;
                ix.parent[i] = chunk.parent;
                ix.name_id[i] = id;
                ix.flags[i] = flags;
            }
        }
        ix.removed = ix.flags.iter().filter(|&&f| f & REMOVED != 0).count();
        ix.index_dirs();
        ix.parent.shrink_to_fit();
        ix.name_id.shrink_to_fit();
        ix.flags.shrink_to_fit();
        Ok(ix)
    }

    fn index_dirs(&mut self) {
        self.dirs.clear();
        for i in 1..self.parent.len() {
            if self.flags[i] & (DIR | REMOVED) == DIR {
                self.dirs.insert((self.parent[i], self.name_id[i]), i as u32);
            }
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn excluded(&self) -> &[String] {
        &self.excluded
    }

    pub fn stats(&self) -> IndexStats {
        IndexStats {
            entries: self.parent.len() - self.removed - 1,
            distinct_names: self.names.len(),
            memory: self.parent.capacity() * 9 + self.names.memory() + self.dirs.capacity() * 16,
            built_ms: self.built_ms,
            updated_ms: self.updated_ms,
        }
    }

    /// La ruta de la entrada `i`.
    fn path(&self, i: u32) -> PathBuf {
        let mut parts = Vec::new();
        let mut j = i;
        while j != 0 && j != NONE {
            parts.push(j);
            j = self.parent[j as usize];
        }
        let mut path = self.root.clone();
        for &k in parts.iter().rev() {
            push_bytes(&mut path, self.names.get(self.name_id[k as usize]));
        }
        path
    }

    /// La entrada de la carpeta `path` si su contenido está en el índice.
    fn node_of(&self, path: &Path) -> Option<u32> {
        let rest = path.strip_prefix(&self.root).ok()?;
        let mut node = 0u32;
        for part in rest.components() {
            let Component::Normal(name) = part else { return None };
            let id = self.names.find(&os_bytes(name))?;
            node = *self.dirs.get(&(node, id))?;
        }
        (self.flags[node as usize] & (SKIPPED | REMOVED) == 0).then_some(node)
    }

    /// Si el índice puede responder a `query`: todas sus carpetas están en él con su contenido
    /// y no se busca por contenido.
    pub fn covers(&self, query: &Query) -> bool {
        !query.roots.is_empty()
            && query.content.as_ref().is_none_or(|c| c.text.is_empty())
            && query.roots.iter().all(|r| self.node_of(r).is_some())
    }

    /// Como [`crate::search`], pero con los nombres del índice en vez de recorrer el disco.
    /// Cada resultado se lee del disco (sin seguir enlaces) para los filtros de tamaño, fecha y
    /// atributos; lo que ya no existe se descarta sin error. Devuelve `no_roots` si el índice no
    /// cubre la consulta (ver [`Self::covers`]).
    pub fn search(&self, query: &Query, cancel: &AtomicBool, on_event: &mut dyn FnMut(Event)) -> Result<Summary, SearchError> {
        let compiled = Compiled::new(query)?;
        if !self.covers(query) {
            return Err(SearchError::NoRoots);
        }
        let mut unders: Vec<u32> = query.roots.iter().filter_map(|r| self.node_of(r)).collect();
        unders.sort_unstable();
        unders.dedup();
        let threads = worker_count(query.threads);
        let names = self.name_bits(&compiled, threads);
        let hits = self.candidates(&compiled, &names, &unders, threads, cancel);

        let mut summary = Summary { dirs_scanned: unders.len() as u64, ..Summary::default() };
        let checked = AtomicU64::new(0);
        let (sender, receiver) = mpsc::sync_channel::<Event>(4096);
        let root_shown = query.roots.first().cloned().unwrap_or_default();
        std::thread::scope(|s| {
            let per = hits.len().div_ceil(threads).max(1);
            for part in hits.chunks(per) {
                let (sender, compiled, checked) = (sender.clone(), &compiled, &checked);
                s.spawn(move || {
                    for &i in part {
                        if cancel.load(Ordering::Relaxed) {
                            return;
                        }
                        checked.fetch_add(1, Ordering::Relaxed);
                        if let Some(event) = self.check(i, compiled)
                            && sender.send(event).is_err()
                        {
                            return;
                        }
                    }
                });
            }
            drop(sender);
            let mut last = Instant::now();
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
                if last.elapsed() >= PROGRESS_EVERY && !cancel.load(Ordering::Relaxed) {
                    last = Instant::now();
                    on_event(Event::Progress { dirs_scanned: summary.dirs_scanned, files_scanned: checked.load(Ordering::Relaxed), current_dir: root_shown.clone() });
                }
            }
        });
        summary.files_scanned = checked.load(Ordering::Relaxed);
        summary.cancelled = cancel.load(Ordering::Relaxed);
        on_event(Event::Progress { dirs_scanned: summary.dirs_scanned, files_scanned: summary.files_scanned, current_dir: root_shown });
        Ok(summary)
    }

    /// Por cada nombre distinto: 1 = vale para fichero, 2 = vale para carpeta, 4 = la máscara
    /// excluye la carpeta de ese nombre.
    fn name_bits(&self, compiled: &Compiled, threads: usize) -> Vec<u8> {
        let mut bits = vec![0u8; self.names.len()];
        let per = bits.len().div_ceil(threads).max(1);
        std::thread::scope(|s| {
            for (t, out) in bits.chunks_mut(per).enumerate() {
                s.spawn(move || {
                    for (k, b) in out.iter_mut().enumerate() {
                        let raw = self.names.get((t * per + k) as u32);
                        let name = String::from_utf8_lossy(raw);
                        *b = u8::from(compiled.name_matches(&name, false))
                            | (u8::from(compiled.name_matches(&name, true)) << 1)
                            | (u8::from(compiled.prunes_dir(&name)) << 2);
                    }
                });
            }
        });
        bits
    }

    /// Entradas que cumplen nombre, tipo, ocultos y profundidad, en orden del índice.
    fn candidates(&self, compiled: &Compiled, names: &[u8], unders: &[u32], threads: usize, cancel: &AtomicBool) -> Vec<u32> {
        let n = self.parent.len();
        let per = n.div_ceil(threads).max(1);
        let mut parts: Vec<(usize, Vec<u32>)> = Vec::new();
        std::thread::scope(|s| {
            let handles: Vec<_> = (0..threads)
                .map(|t| (t * per, ((t + 1) * per).min(n)))
                .filter(|(lo, hi)| lo < hi)
                .map(|(lo, hi)| {
                    s.spawn(move || {
                        let mut hits = Vec::new();
                        for i in lo.max(1)..hi {
                            if i % 65_536 == 0 && cancel.load(Ordering::Relaxed) {
                                break;
                            }
                            if self.wanted(i as u32, compiled, names, unders) {
                                hits.push(i as u32);
                            }
                        }
                        (lo, hits)
                    })
                })
                .collect();
            for h in handles {
                if let Ok(part) = h.join() {
                    parts.push(part);
                }
            }
        });
        parts.sort_unstable_by_key(|p| p.0);
        parts.into_iter().flat_map(|p| p.1).collect()
    }

    fn wanted(&self, i: u32, compiled: &Compiled, names: &[u8], unders: &[u32]) -> bool {
        let flags = self.flags[i as usize];
        if flags & REMOVED != 0 {
            return false;
        }
        let is_dir = flags & DIR != 0;
        let hidden = flags & HIDDEN != 0;
        let bits = names[self.name_id[i as usize] as usize];
        if bits & if is_dir { 2 } else { 1 } == 0
            || !compiled.kind_ok(is_dir)
            || (is_dir && compiled.files_only())
            || (hidden && !compiled.include_hidden)
            || compiled.attr_hidden.is_some_and(|wanted| wanted != hidden)
        {
            return false;
        }
        let mut depth = 0u32;
        let mut j = self.parent[i as usize];
        loop {
            if j == NONE {
                return false;
            }
            if unders.contains(&j) {
                return compiled.max_depth.is_none_or(|max| depth <= max);
            }
            let f = self.flags[j as usize];
            if f & REMOVED != 0 || (f & HIDDEN != 0 && !compiled.include_hidden) || names[self.name_id[j as usize] as usize] & 4 != 0 {
                return false;
            }
            depth += 1;
            j = self.parent[j as usize];
        }
    }

    /// Lee del disco la entrada `i` y la entrega si sigue existiendo y cumple los filtros.
    fn check(&self, i: u32, compiled: &Compiled) -> Option<Event> {
        let path = self.path(i);
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return None,
            Err(e) => return Some(Event::Error { path, code: io_code(&e) }),
        };
        let is_dir = meta.is_dir();
        if is_dir != (self.flags[i as usize] & DIR != 0) {
            return None;
        }
        let size = if is_dir { 0 } else { meta.len() };
        let modified = modified_ms(&meta);
        compiled
            .keeps(size, modified, meta.permissions().readonly())
            .then_some(Event::Match { path, is_dir, size, modified_ms: modified, line: None })
    }

    /// Vuelve a leer las carpetas `dirs` (sin subcarpetas, salvo las nuevas, que se recorren
    /// enteras). Una carpeta que no está en el índice hace leer la más cercana que sí está.
    /// Devuelve cuántas carpetas se leyeron.
    pub fn refresh_dirs(&mut self, dirs: &[PathBuf], cancel: &AtomicBool) -> usize {
        let mut targets: HashSet<u32> = HashSet::new();
        for dir in dirs {
            let mut probe = dir.as_path();
            loop {
                if let Some(node) = self.node_of(probe) {
                    targets.insert(node);
                    break;
                }
                match probe.parent() {
                    Some(up) if up.starts_with(&self.root) => probe = up,
                    _ => break,
                }
            }
        }
        if targets.is_empty() {
            return 0;
        }
        let mut children: HashMap<u32, Vec<u32>> = targets.iter().map(|&t| (t, Vec::new())).collect();
        for i in 1..self.parent.len() {
            if self.flags[i] & REMOVED == 0
                && let Some(list) = children.get_mut(&self.parent[i])
            {
                list.push(i as u32);
            }
        }
        let mut count = 0;
        let mut targets: Vec<u32> = targets.into_iter().collect();
        targets.sort_unstable();
        for node in targets {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            if self.flags[node as usize] & REMOVED != 0 {
                continue;
            }
            count += 1;
            let old = children.remove(&node).unwrap_or_default();
            self.refresh_one(node, old, cancel);
        }
        self.updated_ms = now_ms();
        if self.removed * 4 > self.parent.len() {
            self.compact();
        }
        count
    }

    fn refresh_one(&mut self, node: u32, old: Vec<u32>, cancel: &AtomicBool) {
        let dir = self.path(node);
        let Some(listing) = read_listing(&dir, &self.excluded, self.device) else {
            if node != 0 && fs::symlink_metadata(&dir).is_err() {
                self.remove(node);
            }
            for i in old {
                self.remove(i);
            }
            return;
        };
        let kind = |f: u8| f & (DIR | LINK | SKIPPED);
        let mut by_name: HashMap<u32, u32> = old.iter().map(|&i| (self.name_id[i as usize], i)).collect();
        for entry in listing {
            let id = self.names.intern(&entry.name);
            match by_name.remove(&id) {
                Some(i) if kind(self.flags[i as usize]) == kind(entry.flags) => {
                    self.flags[i as usize] = entry.flags;
                }
                previous => {
                    if let Some(i) = previous {
                        self.remove(i);
                    }
                    if self.parent.len() >= MAX_ENTRIES {
                        continue;
                    }
                    let i = self.push(node, id, entry.flags);
                    if entry.flags & (DIR | SKIPPED) == DIR {
                        self.walk_new(i, dir.join(&entry.os_name), cancel);
                    }
                }
            }
        }
        for (_, i) in by_name {
            self.remove(i);
        }
    }

    fn push(&mut self, parent: u32, name_id: u32, flags: u8) -> u32 {
        let i = self.parent.len() as u32;
        self.parent.push(parent);
        self.name_id.push(name_id);
        self.flags.push(flags);
        if flags & DIR != 0 {
            self.dirs.insert((parent, name_id), i);
        }
        i
    }

    fn remove(&mut self, i: u32) {
        let f = &mut self.flags[i as usize];
        if *f & REMOVED == 0 {
            *f |= REMOVED;
            self.removed += 1;
            if *f & DIR != 0 && self.dirs.get(&(self.parent[i as usize], self.name_id[i as usize])) == Some(&i) {
                self.dirs.remove(&(self.parent[i as usize], self.name_id[i as usize]));
            }
        }
    }

    fn walk_new(&mut self, node: u32, dir: PathBuf, cancel: &AtomicBool) {
        let mut stack = vec![(node, dir)];
        while let Some((parent, dir)) = stack.pop() {
            if cancel.load(Ordering::Relaxed) || self.parent.len() >= MAX_ENTRIES {
                return;
            }
            let Some(listing) = read_listing(&dir, &self.excluded, self.device) else { continue };
            for entry in listing {
                let id = self.names.intern(&entry.name);
                let i = self.push(parent, id, entry.flags);
                if entry.flags & (DIR | SKIPPED) == DIR {
                    stack.push((i, dir.join(&entry.os_name)));
                }
            }
        }
    }

    /// Quita del todo las entradas quitadas y lo que tenían debajo.
    pub fn compact(&mut self) {
        let n = self.parent.len();
        let mut map = vec![NONE; n];
        let (mut parent, mut name_id, mut flags) = (Vec::with_capacity(n - self.removed), Vec::with_capacity(n - self.removed), Vec::with_capacity(n - self.removed));
        for i in 0..n {
            let p = self.parent[i];
            let alive = self.flags[i] & REMOVED == 0 && (i == 0 || map[p as usize] != NONE);
            if alive {
                map[i] = parent.len() as u32;
                parent.push(if i == 0 { NONE } else { map[p as usize] });
                name_id.push(self.name_id[i]);
                flags.push(self.flags[i]);
            }
        }
        self.parent = parent;
        self.name_id = name_id;
        self.flags = flags;
        self.removed = 0;
        self.index_dirs();
    }

    /// Guarda el índice en `path` (se escribe aparte y se renombra al final).
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let tmp = path.with_extension("tmp");
        {
            let mut w = io::BufWriter::new(fs::File::create(&tmp)?);
            w.write_all(MAGIC)?;
            w.write_all(&VERSION.to_le_bytes())?;
            w.write_all(&self.built_ms.to_le_bytes())?;
            w.write_all(&self.updated_ms.to_le_bytes())?;
            write_bytes(&mut w, &os_bytes(self.root.as_os_str()))?;
            w.write_all(&(self.excluded.len() as u32).to_le_bytes())?;
            for x in &self.excluded {
                write_bytes(&mut w, x.as_bytes())?;
            }
            w.write_all(&self.device.unwrap_or(u64::MAX).to_le_bytes())?;
            w.write_all(&(self.parent.len() as u32).to_le_bytes())?;
            for v in &self.parent {
                w.write_all(&v.to_le_bytes())?;
            }
            for v in &self.name_id {
                w.write_all(&v.to_le_bytes())?;
            }
            w.write_all(&self.flags)?;
            w.write_all(&(self.names.len() as u32).to_le_bytes())?;
            for v in &self.names.off {
                w.write_all(&v.to_le_bytes())?;
            }
            w.write_all(&self.names.pool)?;
            w.into_inner().map_err(|e| e.into_error())?.sync_all()?;
        }
        fs::rename(&tmp, path)
    }

    /// Lee un índice guardado con [`Self::save`], comprobando que es coherente.
    pub fn load(path: &Path) -> Result<NameIndex, IndexError> {
        let data = fs::read(path)?;
        let mut r = Reader { data: &data, at: 0 };
        if r.take(8)? != MAGIC || r.u32()? != VERSION {
            return Err(IndexError::BadFile);
        }
        let built_ms = r.i64()?;
        let updated_ms = r.i64()?;
        let root = r.bytes()?;
        let mut root_path = PathBuf::new();
        push_bytes(&mut root_path, root);
        let mut excluded = Vec::new();
        for _ in 0..r.u32()? {
            excluded.push(String::from_utf8(r.bytes()?.to_vec()).map_err(|_| IndexError::BadFile)?);
        }
        let device = Some(r.u64()?).filter(|&d| d != u64::MAX);
        let n = r.u32()? as usize;
        if n == 0 || n > MAX_ENTRIES {
            return Err(IndexError::BadFile);
        }
        let parent = r.u32s(n)?;
        let name_id = r.u32s(n)?;
        let flags = r.take(n)?.to_vec();
        let count = r.u32()? as usize;
        let off = r.u32s(count + 1)?;
        let pool = r.take(r.data.len() - r.at)?.to_vec();
        let offsets_ok = off[0] == 0 && off.windows(2).all(|w| w[0] <= w[1]) && off[count] as usize == pool.len();
        let entries_ok = parent[0] == NONE
            && (1..n).all(|i| (parent[i] as usize) < i && flags[parent[i] as usize] & DIR != 0)
            && name_id.iter().all(|&k| (k as usize) < count);
        if !offsets_ok || !entries_ok || count == 0 {
            return Err(IndexError::BadFile);
        }
        let mut names = Names { pool, off, slots: Vec::new() };
        names.rehash(count * 2);
        let removed = flags.iter().filter(|&&f| f & REMOVED != 0).count();
        let mut ix = NameIndex { root: root_path, parent, name_id, flags, names, dirs: HashMap::new(), removed, excluded, device, built_ms, updated_ms };
        ix.index_dirs();
        Ok(ix)
    }
}

fn write_bytes(w: &mut impl Write, bytes: &[u8]) -> io::Result<()> {
    w.write_all(&(bytes.len() as u32).to_le_bytes())?;
    w.write_all(bytes)
}

struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], IndexError> {
        let end = self.at.checked_add(n).filter(|&e| e <= self.data.len()).ok_or(IndexError::BadFile)?;
        let out = &self.data[self.at..end];
        self.at = end;
        Ok(out)
    }

    fn u32(&mut self) -> Result<u32, IndexError> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().map_err(|_| IndexError::BadFile)?))
    }

    fn u64(&mut self) -> Result<u64, IndexError> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().map_err(|_| IndexError::BadFile)?))
    }

    fn i64(&mut self) -> Result<i64, IndexError> {
        Ok(self.u64()? as i64)
    }

    fn bytes(&mut self) -> Result<&'a [u8], IndexError> {
        let n = self.u32()? as usize;
        self.take(n)
    }

    fn u32s(&mut self, n: usize) -> Result<Vec<u32>, IndexError> {
        let raw = self.take(n.checked_mul(4).ok_or(IndexError::BadFile)?)?;
        Ok(raw.as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c)).collect())
    }
}
