//! Cola de copias por destino. Un trabajo agrupa los lotes que van al mismo dispositivo (o a la
//! misma carpeta si no se sabe el dispositivo) y los hace de uno en uno; con «Lotes del mismo
//! trabajo a la vez» y un disco que lo admita, varios lotes corren a la vez, cada uno con su turno.
//! Trabajos de dispositivos distintos corren en paralelo con el mismo límite que el resto.
//! Cada lote es un `dux_ops::Job` con su diario y su registro para deshacer; el orden de sus
//! elementos pendientes se puede cambiar mientras corre. El estado llega a la interfaz con
//! `emit`: un resumen del trabajo como mucho cada 100 ms y solo los elementos que cambiaron.

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use dux_ops::{Conflict, ConflictAnswer, ConflictInfo, Control, Decision, ItemEnd, ItemResult, ItemTotals, Job, Options, Progress};
use serde::{Deserialize, Serialize};

use crate::ops::{AskDto, ConflictDto, ErrorDto, JobOptions, Jobs};
use crate::slots::Slot;

const EMIT_EVERY: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatchKind {
    Copy,
    Move,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemState {
    Wait,
    Run,
    Done,
    Skipped,
    Error,
    Cancelled,
    Removed,
}

impl ItemState {
    fn finished(self) -> bool {
        !matches!(self, Self::Wait | Self::Run)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatchState {
    Planning,
    Wait,
    Run,
    Done,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Queued,
    Running,
    Done,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ItemDto {
    pub index: u32,
    pub name: String,
    pub path: String,
    pub files: u64,
    pub bytes: u64,
    /// Bytes hechos (al terminar, todos los del elemento).
    pub done: u64,
    pub state: ItemState,
    pub code: Option<String>,
    /// Orden en que empezó (0: aún no).
    pub seq: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchDto {
    pub id: u64,
    pub kind: BatchKind,
    pub source_dir: String,
    pub dest_dir: String,
    pub conflict: ConflictDto,
    pub state: BatchState,
    pub items_total: u64,
    pub items_done: u64,
    pub bytes_total: u64,
    pub bytes_done: u64,
    pub errors: Vec<ErrorDto>,
    pub errors_total: u64,
    pub skipped: u64,
    pub warning: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobDto {
    pub id: u64,
    pub label: String,
    pub dest: String,
    pub device: String,
    /// Medio del destino (NVMe, disco duro, USB, red…); los historiales antiguos no lo traen.
    #[serde(default)]
    pub media: dux_extras::media::MediaKind,
    pub state: JobState,
    pub paused: bool,
    pub bytes_total: u64,
    pub bytes_done: u64,
    pub files_total: u64,
    pub files_done: u64,
    pub items_total: u64,
    pub items_done: u64,
    pub errors_total: u64,
    pub skipped: u64,
    pub current: String,
    pub current_done: u64,
    pub current_total: u64,
    pub free: Option<u64>,
    pub ask: Option<AskDto>,
    pub started_ms: u64,
    pub finished_ms: Option<u64>,
    pub batches: Vec<BatchDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchItems {
    pub batch: u64,
    pub items: Vec<ItemDto>,
    pub pending: Vec<u32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct JobFull {
    pub job: JobDto,
    pub items: Vec<BatchItems>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum QueueEvent {
    Job { job: Box<JobDto> },
    Items { job: u64, batch: u64, items: Vec<ItemDto> },
    Order { job: u64, batch: u64, pending: Vec<u32> },
    Removed { job: u64 },
    /// Un trabajo terminó y pasó al historial (el trabajo vivo se quita a continuación).
    History { entry: Box<crate::history::Summary> },
}

#[derive(Debug, Clone, Serialize)]
pub struct AddResult {
    pub job: u64,
    pub batch: u64,
    pub appended: bool,
}

/// A qué trabajo iría un lote hacia una carpeta, para avisar antes de encolarlo.
#[derive(Debug, Clone, Serialize)]
pub struct Probe {
    pub job: Option<u64>,
    pub label: String,
    pub batches: usize,
    pub media: dux_extras::media::MediaKind,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Place {
    Top,
    Up,
    Down,
    Bottom,
    /// Delante del elemento con ese índice (al final si ya no está pendiente).
    Before(u32),
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobAction {
    Pause,
    Resume,
    Cancel,
    StartNow,
    /// Cancela solo el lote en curso; el trabajo sigue con el siguiente.
    SkipBatch,
}

/// Un lote nuevo: lo que se copia o mueve, adónde y cómo.
#[derive(Debug, Clone)]
pub struct NewBatch {
    pub kind: BatchKind,
    pub sources: Vec<PathBuf>,
    pub dest_dir: PathBuf,
    pub conflict: ConflictDto,
    /// Recuento ya hecho (al importar); sin él se cuenta en segundo plano.
    pub planned: Option<Vec<ItemTotals>>,
}

/// Lo pendiente de un trabajo, para exportarlo.
#[derive(Debug, Clone)]
pub struct Remaining {
    pub dest: PathBuf,
    pub batches: Vec<RemainingBatch>,
}

#[derive(Debug, Clone)]
pub struct RemainingBatch {
    pub kind: BatchKind,
    pub dest_dir: PathBuf,
    pub conflict: ConflictDto,
    pub items: Vec<(PathBuf, ItemTotals)>,
}

struct Batch {
    id: u64,
    kind: BatchKind,
    dest_dir: PathBuf,
    conflict: ConflictDto,
    items: Vec<ItemDto>,
    pending: VecDeque<u32>,
    state: BatchState,
    errors: Vec<ErrorDto>,
    errors_total: u64,
    skipped: u64,
    warning: Option<String>,
    dirty: HashSet<u32>,
    control: Option<Arc<Control>>,
    answer: Option<Sender<ConflictAnswer>>,
    /// Elemento en curso y lo que llevaba el lote al empezarlo (bytes y ficheros).
    running: Option<(u32, u64, u64)>,
    run_files: u64,
}

impl Batch {
    fn source_dir(&self) -> String {
        self.items.first().and_then(|i| Path::new(&i.path).parent()).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()
    }

    fn dto(&self) -> BatchDto {
        let live = self.items.iter().filter(|i| i.state != ItemState::Removed);
        let (mut items_total, mut items_done, mut bytes_total, mut bytes_done) = (0, 0, 0, 0);
        for item in live {
            items_total += 1;
            bytes_total += item.bytes;
            bytes_done += item.done.min(item.bytes);
            if item.state.finished() {
                items_done += 1;
            }
        }
        BatchDto {
            id: self.id,
            kind: self.kind,
            source_dir: self.source_dir(),
            dest_dir: self.dest_dir.to_string_lossy().into_owned(),
            conflict: self.conflict,
            state: self.state,
            items_total,
            items_done,
            bytes_total,
            bytes_done,
            errors: self.errors.clone(),
            errors_total: self.errors_total,
            skipped: self.skipped,
            warning: self.warning.clone(),
        }
    }

    fn take_dirty(&mut self) -> Vec<ItemDto> {
        let mut changed: Vec<u32> = self.dirty.drain().collect();
        changed.sort_unstable();
        changed.into_iter().filter_map(|i| self.items.get(i as usize).cloned()).collect()
    }

    fn mark(&mut self, index: u32) {
        self.dirty.insert(index);
    }
}

struct QJob {
    id: u64,
    key: String,
    label: String,
    dest: PathBuf,
    device: String,
    media: dux_extras::media::MediaKind,
    state: JobState,
    paused: bool,
    cancelled: bool,
    batches: Vec<Batch>,
    ask: Option<AskDto>,
    /// Lote cuyo conflicto se está preguntando: las preguntas van de una en una.
    asking: Option<u64>,
    current: String,
    current_done: u64,
    current_total: u64,
    /// Discos que ocupa el trabajo, para los turnos de los lotes que van a la vez.
    slots: Vec<Slot>,
    /// Hilos de lotes a la vez en marcha o esperando turno, además del principal.
    lanes: usize,
    seq: u64,
    started_ms: u64,
    finished_ms: Option<u64>,
    last_emit: Option<Instant>,
}

impl QJob {
    fn live(&self) -> bool {
        matches!(self.state, JobState::Queued | JobState::Running) && !self.cancelled
    }

    fn batch(&mut self, id: u64) -> Option<&mut Batch> {
        self.batches.iter_mut().find(|b| b.id == id)
    }

    fn dto(&self) -> JobDto {
        let batches: Vec<BatchDto> = self.batches.iter().map(Batch::dto).collect();
        let (mut files_total, mut files_done) = (0, 0);
        for batch in &self.batches {
            for item in batch.items.iter().filter(|i| i.state != ItemState::Removed) {
                files_total += item.files;
                if item.state.finished() {
                    files_done += item.files;
                }
            }
        }
        files_done += self.batches.iter().map(|b| b.run_files).sum::<u64>();
        JobDto {
            id: self.id,
            label: self.label.clone(),
            dest: self.dest.to_string_lossy().into_owned(),
            device: self.device.clone(),
            media: self.media,
            state: self.state,
            paused: self.paused,
            bytes_total: batches.iter().map(|b| b.bytes_total).sum(),
            bytes_done: batches.iter().map(|b| b.bytes_done).sum(),
            files_total,
            files_done: files_done.min(files_total),
            items_total: batches.iter().map(|b| b.items_total).sum(),
            items_done: batches.iter().map(|b| b.items_done).sum(),
            errors_total: batches.iter().map(|b| b.errors_total).sum(),
            skipped: batches.iter().map(|b| b.skipped).sum(),
            current: self.current.clone(),
            current_done: self.current_done,
            current_total: self.current_total,
            free: dux_extras::usage::volume_space(&self.dest).ok().map(|v| v.available),
            ask: self.ask.clone(),
            started_ms: self.started_ms,
            finished_ms: self.finished_ms,
            batches,
        }
    }

    fn full(&self) -> JobFull {
        JobFull {
            job: self.dto(),
            items: self.batches.iter().map(|b| BatchItems { batch: b.id, items: b.items.clone(), pending: b.pending.iter().copied().collect() }).collect(),
        }
    }

    /// El resumen y los elementos que cambiaron desde el último envío.
    fn events(&mut self) -> Vec<QueueEvent> {
        self.last_emit = Some(Instant::now());
        let mut out = vec![QueueEvent::Job { job: Box::new(self.dto()) }];
        for batch in &mut self.batches {
            let items = batch.take_dirty();
            if !items.is_empty() {
                out.push(QueueEvent::Items { job: self.id, batch: batch.id, items });
            }
        }
        out
    }
}

type Emit = Box<dyn Fn(QueueEvent) + Send + Sync>;
type OptionsFn = Box<dyn Fn() -> JobOptions + Send + Sync>;

pub struct Queues {
    jobs: Arc<Jobs>,
    /// Fichero donde se guarda lo pendiente para recuperarlo tras un corte.
    store: Option<PathBuf>,
    imports: Mutex<std::collections::HashMap<u64, (crate::queuefile::QueueFile, Option<PathBuf>)>>,
    next_import: AtomicU64,
    state: Mutex<Vec<QJob>>,
    wake: Condvar,
    next_batch: AtomicU64,
    emit: Emit,
    options: OptionsFn,
    history: Mutex<crate::history::History>,
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

fn dux_conflict(c: ConflictDto) -> Conflict {
    match c {
        ConflictDto::Skip => Conflict::Skip,
        ConflictDto::Overwrite => Conflict::Overwrite,
        ConflictDto::OverwriteOlder => Conflict::OverwriteOlder,
        ConflictDto::KeepBoth => Conflict::KeepBoth,
        ConflictDto::Ask => Conflict::Ask,
    }
}

/// Clave del destino y una descripción del dispositivo. En Unix el dispositivo del sistema de
/// ficheros; en Windows la unidad; si no se puede leer, la carpeta misma.
pub fn dest_key(dir: &Path) -> (String, String) {
    let canonical = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let Ok(meta) = std::fs::metadata(&canonical) {
            let mount = mount_of(&canonical, &std::fs::read_to_string("/proc/mounts").unwrap_or_default());
            return (format!("dev:{}", meta.dev()), mount.unwrap_or_default());
        }
    }
    #[cfg(windows)]
    {
        if let Some(std::path::Component::Prefix(prefix)) = canonical.components().next() {
            let drive = prefix.as_os_str().to_string_lossy().to_uppercase();
            return (format!("vol:{drive}"), drive);
        }
    }
    (format!("path:{}", canonical.to_string_lossy()), String::new())
}

/// Punto de montaje y tipo del sistema de ficheros que contiene `path`, según `/proc/mounts`.
#[cfg_attr(not(unix), allow(dead_code))]
fn mount_of(path: &Path, mounts: &str) -> Option<String> {
    let mut best: Option<(usize, String)> = None;
    for line in mounts.lines() {
        let mut parts = line.split_whitespace();
        let (Some(_), Some(raw), Some(fs)) = (parts.next(), parts.next(), parts.next()) else { continue };
        let point = raw.replace("\\040", " ").replace("\\011", "\t");
        if !path.starts_with(&point) {
            continue;
        }
        if best.as_ref().is_none_or(|(len, _)| point.len() >= *len) {
            best = Some((point.len(), format!("{point} · {fs}")));
        }
    }
    best.map(|(_, label)| label)
}

fn label_of(dir: &Path) -> String {
    dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| dir.to_string_lossy().into_owned())
}

/// Mueve `selected` dentro de `pending` según `place`, conservando el orden relativo de lo movido.
pub fn reorder(pending: &mut VecDeque<u32>, selected: &[u32], place: Place) {
    let chosen: HashSet<u32> = selected.iter().copied().collect();
    match place {
        Place::Top | Place::Bottom => {
            let (moved, rest): (Vec<u32>, Vec<u32>) = pending.iter().partition(|i| chosen.contains(i));
            *pending = match place {
                Place::Top => moved.into_iter().chain(rest).collect(),
                _ => rest.into_iter().chain(moved).collect(),
            };
        }
        Place::Before(target) => {
            let (moved, mut rest): (Vec<u32>, Vec<u32>) = pending.iter().partition(|i| chosen.contains(i));
            let at = rest.iter().position(|&i| i == target).unwrap_or(rest.len());
            rest.splice(at..at, moved);
            *pending = rest.into();
        }
        Place::Up => {
            for pos in 1..pending.len() {
                if chosen.contains(&pending[pos]) && !chosen.contains(&pending[pos - 1]) {
                    pending.swap(pos, pos - 1);
                }
            }
        }
        Place::Down => {
            for pos in (0..pending.len().saturating_sub(1)).rev() {
                if chosen.contains(&pending[pos]) && !chosen.contains(&pending[pos + 1]) {
                    pending.swap(pos, pos + 1);
                }
            }
        }
    }
}

impl Queues {
    pub fn new(jobs: Arc<Jobs>, options: impl Fn() -> JobOptions + Send + Sync + 'static, emit: impl Fn(QueueEvent) + Send + Sync + 'static) -> Self {
        Self {
            jobs,
            store: None,
            imports: Mutex::new(std::collections::HashMap::new()),
            next_import: AtomicU64::new(0),
            state: Mutex::new(Vec::new()),
            wake: Condvar::new(),
            next_batch: AtomicU64::new(0),
            emit: Box::new(emit),
            options: Box::new(options),
            history: Mutex::new(crate::history::History::default()),
        }
    }

    /// Conserva los trabajos terminados en `path` entre sesiones.
    pub fn with_history(self, path: PathBuf) -> Self {
        *self.history.lock().unwrap() = crate::history::History::load(path);
        self
    }

    pub fn history(&self) -> Vec<crate::history::Summary> {
        self.history.lock().unwrap().list()
    }

    pub fn history_entry(&self, id: u64) -> Option<crate::history::Entry> {
        self.history.lock().unwrap().get(id).cloned()
    }

    /// Borra una entrada del historial, o todas con `None`.
    pub fn history_remove(&self, id: Option<u64>) {
        self.history.lock().unwrap().remove(id);
    }

    /// Vuelve a poner en la cola lo que falló o se canceló de un trabajo del historial. Solo lo
    /// que sigue existiendo; devuelve los lotes añadidos.
    pub fn retry(self: &Arc<Self>, id: u64) -> Result<Vec<AddResult>, String> {
        let retry = self.history.lock().unwrap().get(id).map(|e| e.retry.clone()).ok_or("history_gone")?;
        let added: Vec<AddResult> = retry
            .into_iter()
            .filter_map(|r| {
                let sources: Vec<PathBuf> = r.paths.into_iter().filter(|p| p.symlink_metadata().is_ok()).collect();
                self.add(NewBatch { kind: r.kind, sources, dest_dir: r.dest_dir, conflict: r.conflict, planned: None }).ok()
            })
            .collect();
        if added.is_empty() {
            return Err("nothing_to_retry".into());
        }
        Ok(added)
    }

    /// Pasa el trabajo terminado `id` al historial y lo quita de la cola.
    fn archive(&self, id: u64) {
        let full = {
            let mut state = self.lock();
            let Some(at) = state.iter().position(|j| j.id == id) else { return };
            let job = state.remove(at);
            let conflicts: Vec<_> = job.batches.iter().map(|b| (b.id, b.kind, b.dest_dir.clone(), b.conflict)).collect();
            (job.full(), conflicts)
        };
        {
            let mut history = self.history.lock().unwrap();
            let hid = history.next_id();
            let entry = crate::history::Entry::from_full(hid, full.0, &full.1);
            let summary = entry.summary();
            history.push(entry);
            (self.emit)(QueueEvent::History { entry: Box::new(summary) });
        }
        (self.emit)(QueueEvent::Removed { job: id });
    }

    /// Guarda lo pendiente en `path` a cada cambio. Lo que hubiera de una sesión anterior se
    /// aparta a `recovered` para ofrecerlo con [`Queues::recovered`].
    pub fn with_store(mut self, path: PathBuf, recovered: &Path) -> Self {
        if path.is_file() {
            let _ = std::fs::rename(&path, recovered);
        }
        self.store = Some(path);
        self
    }

    fn persist(&self) {
        let Some(path) = &self.store else { return };
        let skip_running = (self.options)().journal_dir.is_some();
        let remaining = self.remaining(None, skip_running);
        if remaining.is_empty() {
            let _ = std::fs::remove_file(path);
            return;
        }
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = crate::queuefile::write(path, &crate::queuefile::build(&remaining, now_ms()), true);
    }

    /// Valida un fichero de cola y lo guarda hasta que se confirme o se descarte. `delete` es el
    /// fichero que se borra al confirmar o descartar (el recuperado de una sesión anterior).
    pub fn import_preview(&self, path: &Path, delete: Option<PathBuf>) -> Result<crate::queuefile::Preview, String> {
        let file = crate::queuefile::read(path)?;
        let token = self.next_import.fetch_add(1, Ordering::Relaxed) + 1;
        let preview = crate::queuefile::preview(&file, token, path);
        self.imports.lock().unwrap().insert(token, (file, delete));
        Ok(preview)
    }

    /// Añade lo que sigue siendo válido de una importación ya revisada. Devuelve los lotes añadidos.
    pub fn import_commit(self: &Arc<Self>, token: u64, with_warnings: bool) -> Result<Vec<AddResult>, String> {
        let (file, delete) = self.imports.lock().unwrap().remove(&token).ok_or("import_gone")?;
        let added = crate::queuefile::accepted(&file, with_warnings).into_iter().filter_map(|b| self.add(b).ok()).collect();
        if let Some(old) = delete {
            let _ = std::fs::remove_file(old);
        }
        Ok(added)
    }

    pub fn import_discard(&self, token: u64) {
        if let Some((_, Some(old))) = self.imports.lock().unwrap().remove(&token) {
            let _ = std::fs::remove_file(old);
        }
    }

    fn lock(&self) -> MutexGuard<'_, Vec<QJob>> {
        self.state.lock().unwrap()
    }

    fn send(&self, events: Vec<QueueEvent>) {
        for event in events {
            (self.emit)(event);
        }
    }

    /// Manda el estado del trabajo `id` ya (con `force`) o si pasó el intervalo.
    fn publish(&self, id: u64, force: bool) {
        let events = {
            let mut state = self.lock();
            let Some(job) = state.iter_mut().find(|j| j.id == id) else { return };
            if !force && job.last_emit.is_some_and(|t| t.elapsed() < EMIT_EVERY) {
                return;
            }
            job.events()
        };
        self.send(events);
    }

    /// A qué trabajo vivo se añadiría un lote hacia `dest`.
    pub fn probe(&self, dest: &Path) -> Probe {
        let (key, _) = dest_key(dest);
        let found = self.lock().iter().find(|j| j.key == key && j.live()).map(|j| (j.id, j.label.clone(), j.batches.len(), j.media));
        match found {
            Some((id, label, batches, media)) => Probe { job: Some(id), label, batches, media },
            None => Probe { job: None, label: label_of(dest), batches: 0, media: dux_extras::media::detect(dest).kind },
        }
    }

    /// Encola un lote: en el trabajo vivo con el mismo destino o en uno nuevo.
    pub fn add(self: &Arc<Self>, new: NewBatch) -> Result<AddResult, String> {
        if new.sources.is_empty() {
            return Err("nothing_selected".into());
        }
        if !new.dest_dir.is_dir() {
            return Err("not_a_directory".into());
        }
        let (key, device) = dest_key(&new.dest_dir);
        let media = dux_extras::media::detect(&new.dest_dir).kind;
        let batch_id = self.next_batch.fetch_add(1, Ordering::Relaxed) + 1;
        let planned = new.planned.clone().filter(|p| p.len() == new.sources.len());
        let items: Vec<ItemDto> = new
            .sources
            .iter()
            .enumerate()
            .map(|(i, path)| {
                let totals = planned.as_ref().map(|p| p[i]).unwrap_or_default();
                ItemDto {
                    index: i as u32,
                    name: label_of(path),
                    path: path.to_string_lossy().into_owned(),
                    files: totals.files,
                    bytes: totals.bytes,
                    done: 0,
                    state: ItemState::Wait,
                    code: None,
                    seq: 0,
                }
            })
            .collect();
        let batch = Batch {
            id: batch_id,
            kind: new.kind,
            dest_dir: new.dest_dir.clone(),
            conflict: new.conflict,
            pending: (0..items.len() as u32).collect(),
            items,
            state: if planned.is_some() { BatchState::Wait } else { BatchState::Planning },
            errors: Vec::new(),
            errors_total: 0,
            skipped: 0,
            warning: None,
            dirty: (0..new.sources.len() as u32).collect(),
            control: None,
            answer: None,
            running: None,
            run_files: 0,
        };
        let (job_id, appended) = {
            let mut state = self.lock();
            match state.iter_mut().find(|j| j.key == key && j.live()) {
                Some(job) => {
                    job.batches.push(batch);
                    (job.id, true)
                }
                None => {
                    let id = self.jobs.new_id();
                    state.push(QJob {
                        id,
                        key,
                        label: label_of(&new.dest_dir),
                        dest: new.dest_dir.clone(),
                        device,
                        media,
                        state: JobState::Queued,
                        paused: false,
                        cancelled: false,
                        batches: vec![batch],
                        ask: None,
                        asking: None,
                        current: String::new(),
                        current_done: 0,
                        current_total: 0,
                        slots: Vec::new(),
                        lanes: 0,
                        seq: 0,
                        started_ms: now_ms(),
                        finished_ms: None,
                        last_emit: None,
                    });
                    (id, false)
                }
            }
        };
        if planned.is_none() {
            let queues = self.clone();
            let job = match new.kind {
                BatchKind::Copy => Job::Copy { sources: new.sources, dest_dir: new.dest_dir, conflict: Conflict::Skip },
                BatchKind::Move => Job::Move { sources: new.sources, dest_dir: new.dest_dir, conflict: Conflict::Skip },
            };
            std::thread::spawn(move || queues.plan_batch(job_id, batch_id, &job));
        }
        if !appended {
            let queues = self.clone();
            std::thread::spawn(move || queues.work(job_id));
        } else {
            self.spawn_lanes(job_id);
        }
        self.publish(job_id, true);
        self.send_order(job_id, batch_id);
        self.persist();
        Ok(AddResult { job: job_id, batch: batch_id, appended })
    }

    fn plan_batch(self: &Arc<Self>, job_id: u64, batch_id: u64, job: &Job) {
        let control = Control::default();
        let totals = dux_ops::plan(job, &control).unwrap_or_default();
        {
            let mut state = self.lock();
            let Some(job) = state.iter_mut().find(|j| j.id == job_id) else { return };
            let free = dux_extras::usage::volume_space(&job.dest).ok().map(|v| v.available);
            let Some(batch) = job.batch(batch_id) else { return };
            for (item, t) in batch.items.iter_mut().zip(&totals) {
                item.files = t.files;
                item.bytes = t.bytes;
                batch.dirty.insert(item.index);
            }
            let needed: u64 = totals.iter().map(|t| t.bytes).sum();
            if batch.kind == BatchKind::Copy && free.is_some_and(|f| f < needed) {
                batch.warning = Some("no_space".into());
            }
            if batch.state == BatchState::Planning {
                batch.state = BatchState::Wait;
            }
        }
        self.wake.notify_all();
        self.spawn_lanes(job_id);
        self.publish(job_id, true);
    }

    /// El hilo de un trabajo: espera turno y hace sus lotes en orden hasta que no quede ninguno.
    fn work(self: Arc<Self>, id: u64) {
        let cancelled = || self.lock().iter().find(|j| j.id == id).is_none_or(|j| j.cancelled);
        let paths = self.lock().iter().find(|j| j.id == id).map(|j| {
            let sources: Vec<PathBuf> = j.batches.iter().flat_map(|b| b.items.iter().map(|i| PathBuf::from(&i.path))).take(64).collect();
            (sources, j.dest.clone())
        });
        let slots = paths.map(|(sources, dest)| crate::slots::of_paths(&sources, Some(&dest), &(self.options)().queue)).unwrap_or_default();
        let started = self.jobs.wait_turn(id, &slots, &cancelled, &mut || {});
        if started {
            if let Some(job) = self.lock().iter_mut().find(|j| j.id == id) {
                job.state = JobState::Running;
                job.slots = slots;
            }
            self.publish(id, true);
            while let Some(batch) = self.next_batch(id) {
                self.spawn_lanes(id);
                self.run_batch(id, batch);
            }
            self.jobs.end_turn(id);
        }
        {
            let mut state = self.lock();
            if let Some(job) = state.iter_mut().find(|j| j.id == id) {
                job.state = if job.cancelled { JobState::Cancelled } else { JobState::Done };
                job.finished_ms = Some(now_ms());
                job.current.clear();
                for batch in &mut job.batches {
                    if matches!(batch.state, BatchState::Planning | BatchState::Wait) {
                        batch.state = BatchState::Cancelled;
                        for index in std::mem::take(&mut batch.pending) {
                            batch.items[index as usize].state = ItemState::Cancelled;
                            batch.dirty.insert(index);
                        }
                    }
                }
            }
        }
        self.publish(id, true);
        self.archive(id);
        self.persist();
    }

    /// El siguiente lote listo, ya marcado en curso. Espera mientras el trabajo está en pausa, el
    /// lote siguiente aún se está contando u otro lote del trabajo sigue en curso; `None` cuando
    /// no queda nada o se canceló (y entonces ya no admite lotes).
    fn next_batch(&self, id: u64) -> Option<u64> {
        let mut state = self.lock();
        loop {
            let job = state.iter_mut().find(|j| j.id == id)?;
            let running = job.batches.iter().any(|b| b.state == BatchState::Run);
            if job.cancelled && !running {
                job.state = JobState::Cancelled;
                return None;
            }
            if !job.cancelled && !job.paused && let Some(batch) = Self::take_ready(job) {
                return Some(batch);
            }
            let busy = job.batches.iter().any(|b| matches!(b.state, BatchState::Planning | BatchState::Run));
            if !busy {
                job.state = JobState::Done;
                return None;
            }
            state = self.wake.wait_timeout(state, Duration::from_millis(200)).unwrap().0;
        }
    }

    fn take_ready(job: &mut QJob) -> Option<u64> {
        let batch = job.batches.iter_mut().find(|b| b.state == BatchState::Wait)?;
        batch.state = BatchState::Run;
        Some(batch.id)
    }

    /// Lotes de un trabajo que pueden ir a la vez: uno salvo con «Lotes del mismo trabajo a la
    /// vez», y entonces lo que admite el disco más lento que ocupa. Si no se reconoce ningún
    /// disco, solo el valor manual; en automático, uno.
    fn lanes_for(&self, slots: &[Slot]) -> usize {
        let queue = (self.options)().queue;
        if !queue.batches_parallel {
            return 1;
        }
        let unknown = if queue.mode == "manual" { queue.same_device as usize } else { 1 };
        slots.iter().map(|s| s.cap).min().unwrap_or(unknown).max(1)
    }

    /// Lanza hilos para los lotes en espera que pueden ir a la vez que el que está en curso.
    fn spawn_lanes(self: &Arc<Self>, id: u64) {
        let extra = {
            let mut state = self.lock();
            let Some(job) = state.iter_mut().find(|j| j.id == id && j.state == JobState::Running && !j.cancelled) else { return };
            let waiting = job.batches.iter().filter(|b| b.state == BatchState::Wait).count();
            let room = self.lanes_for(&job.slots).saturating_sub(1 + job.lanes);
            let extra = room.min(waiting);
            job.lanes += extra;
            (extra, job.slots.clone())
        };
        for _ in 0..extra.0 {
            let (queues, slots) = (self.clone(), extra.1.clone());
            std::thread::spawn(move || queues.lane(id, &slots));
        }
    }

    /// Un hilo de lotes a la vez: pide su propio turno en los discos del trabajo, hace lotes en
    /// espera mientras los haya y suelta el turno.
    fn lane(&self, id: u64, slots: &[Slot]) {
        let turn = self.jobs.new_id();
        let idle = || self.lock().iter().find(|j| j.id == id).is_none_or(|j| !j.live() || j.paused || !j.batches.iter().any(|b| b.state == BatchState::Wait));
        if self.jobs.wait_turn(turn, slots, &idle, &mut || {}) {
            loop {
                let batch = {
                    let mut state = self.lock();
                    match state.iter_mut().find(|j| j.id == id) {
                        Some(job) if job.live() && !job.paused => Self::take_ready(job),
                        _ => None,
                    }
                };
                let Some(batch) = batch else { break };
                self.run_batch(id, batch);
            }
            self.jobs.end_turn(turn);
        }
        if let Some(job) = self.lock().iter_mut().find(|j| j.id == id) {
            job.lanes = job.lanes.saturating_sub(1);
        }
        self.wake.notify_all();
    }

    fn run_batch(&self, id: u64, batch_id: u64) {
        let control = Arc::new(Control::default());
        let (tx, rx) = channel::<ConflictAnswer>();
        let (sources, dest_dir, kind, conflict, planned) = {
            let mut state = self.lock();
            let Some(job) = state.iter_mut().find(|j| j.id == id) else { return };
            if job.paused {
                control.pause();
            }
            let Some(batch) = job.batch(batch_id) else { return };
            batch.control = Some(control.clone());
            batch.answer = Some(tx);
            batch.running = None;
            batch.run_files = 0;
            batch.state = BatchState::Run;
            let sources: Vec<PathBuf> = batch.items.iter().map(|i| PathBuf::from(&i.path)).collect();
            let planned: Vec<ItemTotals> = batch.items.iter().map(|i| ItemTotals { files: i.files, bytes: i.bytes }).collect();
            (sources, batch.dest_dir.clone(), batch.kind, batch.conflict, planned)
        };
        self.publish(id, true);
        let job = match kind {
            BatchKind::Copy => Job::Copy { sources, dest_dir, conflict: dux_conflict(conflict) },
            BatchKind::Move => Job::Move { sources, dest_dir, conflict: dux_conflict(conflict) },
        };
        let opts = (self.options)();
        let small_threads = crate::slots::small_threads_of(&job, &opts.queue);
        let carry = opts.copy_comments.then(|| crate::comments::CarryPlan::of(&job));
        let mut next = || self.take_next(id, batch_id);
        let mut on_item = |end: &ItemEnd| self.item_ended(id, batch_id, end);
        let mut report = |p: &Progress| self.progress(id, batch_id, p);
        let mut ask = |info: &ConflictInfo| self.ask(id, batch_id, info, &rx);
        let options = Options {
            journal_dir: opts.journal_dir.clone(),
            verify: opts.verify,
            rate_limit: (opts.rate_limit > 0).then_some(opts.rate_limit),
            sync: Some(opts.durable),
            on_conflict: Some(&mut ask),
            next_item: Some(&mut next),
            on_item: Some(&mut on_item),
            planned: Some(planned),
            small_threads,
            ..Options::default()
        };
        let outcome = dux_ops::run_with(job, options, &control, &mut report);
        if let Some(plan) = &carry {
            crate::comments::carry(plan, outcome.undo.as_ref());
        }
        if let Some(record) = outcome.undo {
            self.jobs.remember_undo(record);
        }
        {
            let mut state = self.lock();
            if let Some(job) = state.iter_mut().find(|j| j.id == id) {
                if job.asking == Some(batch_id) {
                    job.asking = None;
                    job.ask = None;
                }
                if !job.batches.iter().any(|b| b.id != batch_id && b.state == BatchState::Run) {
                    job.current.clear();
                    job.current_done = 0;
                    job.current_total = 0;
                }
                if let Some(batch) = job.batch(batch_id) {
                    batch.control = None;
                    batch.answer = None;
                    batch.running = None;
                    batch.run_files = 0;
                    let p = &outcome.progress;
                    batch.errors = p.errors.iter().map(|e| ErrorDto { path: e.path.clone(), code: e.code.clone() }).collect();
                    batch.errors_total = p.errors.len() as u64 + p.errors_dropped;
                    batch.skipped = p.skipped;
                    let stopped = p.phase == dux_ops::Phase::Cancelled;
                    batch.state = if stopped { BatchState::Cancelled } else { BatchState::Done };
                    let left: Vec<u32> = batch.pending.drain(..).collect();
                    for index in left {
                        batch.items[index as usize].state = ItemState::Cancelled;
                        batch.dirty.insert(index);
                    }
                }
            }
        }
        self.wake.notify_all();
        self.publish(id, true);
        self.persist();
    }

    fn take_next(&self, id: u64, batch_id: u64) -> Option<usize> {
        let mut state = self.lock();
        let job = state.iter_mut().find(|j| j.id == id)?;
        job.seq += 1;
        let seq = job.seq;
        let batch = job.batch(batch_id)?;
        let index = batch.pending.pop_front()?;
        let item = &mut batch.items[index as usize];
        item.state = ItemState::Run;
        item.seq = seq;
        batch.mark(index);
        Some(index as usize)
    }

    fn item_ended(&self, id: u64, batch_id: u64, end: &ItemEnd) {
        let mut state = self.lock();
        let Some(job) = state.iter_mut().find(|j| j.id == id) else { return };
        let Some(batch) = job.batch(batch_id) else { return };
        batch.running = None;
        batch.run_files = 0;
        let Some(item) = batch.items.get_mut(end.index) else { return };
        let (state, code) = match &end.result {
            ItemResult::Done => (ItemState::Done, None),
            ItemResult::Skipped => (ItemState::Skipped, None),
            ItemResult::Failed(code) => (ItemState::Error, Some(code.clone())),
            ItemResult::Cancelled => (ItemState::Cancelled, None),
        };
        item.state = state;
        item.code = code;
        item.done = if state == ItemState::Cancelled { end.bytes.min(item.bytes) } else { item.bytes };
        let index = item.index;
        batch.mark(index);
    }

    fn progress(&self, id: u64, batch_id: u64, p: &Progress) {
        {
            let mut state = self.lock();
            let Some(job) = state.iter_mut().find(|j| j.id == id) else { return };
            let first = job.batches.iter().find(|b| b.state == BatchState::Run).map(|b| b.id);
            if first.is_none_or(|b| b == batch_id) {
                job.current.clone_from(&p.current);
                job.current_done = p.current_done;
                job.current_total = p.current_total;
            }
            if let Some(index) = p.item
                && let Some(batch) = job.batch(batch_id)
            {
                let base = match batch.running {
                    Some((i, bytes, files)) if i == index => (bytes, files),
                    _ => {
                        batch.running = Some((index, p.bytes_done, p.files_done));
                        (p.bytes_done, p.files_done)
                    }
                };
                batch.run_files = p.files_done.saturating_sub(base.1);
                if let Some(item) = batch.items.get_mut(index as usize) {
                    item.done = p.bytes_done.saturating_sub(base.0).min(item.bytes);
                }
            }
        }
        self.publish(id, false);
    }

    /// Pregunta un conflicto y espera la respuesta. Si otro lote del trabajo ya está preguntando,
    /// espera a que termine: las preguntas van de una en una.
    fn ask(&self, id: u64, batch_id: u64, info: &ConflictInfo, rx: &std::sync::mpsc::Receiver<ConflictAnswer>) -> ConflictAnswer {
        let millis = |t: Option<SystemTime>| t.and_then(|t| t.duration_since(UNIX_EPOCH).ok()).and_then(|d| i64::try_from(d.as_millis()).ok());
        let mut state = self.lock();
        loop {
            match state.iter().find(|j| j.id == id) {
                Some(job) if job.cancelled => return ConflictAnswer { decision: Decision::Cancel, apply_to_all: false },
                Some(job) if job.asking.is_some_and(|b| b != batch_id) => {
                    state = self.wake.wait_timeout(state, Duration::from_millis(200)).unwrap().0;
                }
                _ => break,
            }
        }
        if let Some(job) = state.iter_mut().find(|j| j.id == id) {
            job.asking = Some(batch_id);
            job.ask = Some(AskDto {
                src: info.src.to_string_lossy().into_owned(),
                dst: info.dst.to_string_lossy().into_owned(),
                src_size: info.src_size,
                dst_size: info.dst_size,
                src_mtime: millis(info.src_modified),
                dst_mtime: millis(info.dst_modified),
            });
        }
        drop(state);
        self.publish(id, true);
        let answer = rx.recv().unwrap_or(ConflictAnswer { decision: Decision::Cancel, apply_to_all: false });
        if let Some(job) = self.lock().iter_mut().find(|j| j.id == id) {
            job.ask = None;
            job.asking = None;
        }
        self.wake.notify_all();
        self.publish(id, true);
        answer
    }

    pub fn answer(&self, id: u64, decision: &str, apply_to_all: bool, new_name: Option<String>) -> Result<(), String> {
        let decision = match decision {
            "skip" => Decision::Skip,
            "overwrite" => Decision::Overwrite,
            "keep_both" => Decision::KeepBoth,
            "rename" => Decision::Rename(new_name.filter(|n| !n.is_empty()).ok_or("invalid_name")?),
            "cancel" => Decision::Cancel,
            _ => return Err("invalid_decision".into()),
        };
        let sender = self
            .lock()
            .iter()
            .find(|j| j.id == id)
            .and_then(|j| j.asking.and_then(|b| j.batches.iter().find(|x| x.id == b)).and_then(|b| b.answer.clone()))
            .ok_or("job_gone")?;
        sender.send(ConflictAnswer { decision, apply_to_all }).map_err(|_| "job_gone".to_owned())
    }

    pub fn control(self: &Arc<Self>, id: u64, action: JobAction) -> Result<(), String> {
        {
            let mut state = self.lock();
            let job = state.iter_mut().find(|j| j.id == id && j.live()).ok_or("job_gone")?;
            match action {
                JobAction::Pause => {
                    job.paused = true;
                    job.batches.iter().filter_map(|b| b.control.as_ref()).for_each(|c| c.pause());
                }
                JobAction::Resume => {
                    job.paused = false;
                    job.batches.iter().filter_map(|b| b.control.as_ref()).for_each(|c| c.resume());
                }
                JobAction::Cancel => {
                    job.cancelled = true;
                    for batch in &job.batches {
                        if let Some(c) = &batch.control {
                            c.cancel();
                        }
                        if let Some(tx) = &batch.answer {
                            let _ = tx.send(ConflictAnswer { decision: Decision::Cancel, apply_to_all: false });
                        }
                    }
                }
                JobAction::SkipBatch => {
                    let asking = job.asking;
                    let batch = job
                        .batches
                        .iter()
                        .find(|b| Some(b.id) == asking && b.control.is_some())
                        .or_else(|| job.batches.iter().find(|b| b.control.is_some()))
                        .ok_or("not_running")?;
                    if let Some(c) = &batch.control {
                        c.cancel();
                    }
                    if let Some(tx) = &batch.answer {
                        let _ = tx.send(ConflictAnswer { decision: Decision::Cancel, apply_to_all: false });
                    }
                }
                JobAction::StartNow => {
                    if job.state != JobState::Queued || !self.jobs.force_turn(id) {
                        return Err("not_queued".into());
                    }
                }
            }
        }
        self.wake.notify_all();
        if matches!(action, JobAction::Resume) {
            self.spawn_lanes(id);
        }
        self.publish(id, true);
        Ok(())
    }

    /// Quita un lote que aún no ha empezado.
    pub fn remove_batch(&self, id: u64, batch_id: u64) -> Result<(), String> {
        {
            let mut state = self.lock();
            let job = state.iter_mut().find(|j| j.id == id).ok_or("job_gone")?;
            let pos = job.batches.iter().position(|b| b.id == batch_id).ok_or("batch_gone")?;
            if !matches!(job.batches[pos].state, BatchState::Planning | BatchState::Wait) {
                return Err("batch_started".into());
            }
            job.batches.remove(pos);
        }
        self.wake.notify_all();
        self.publish(id, true);
        self.persist();
        Ok(())
    }

    /// Cambia de sitio un lote que aún no ha empezado entre los que tampoco han empezado.
    pub fn move_batch(&self, id: u64, batch_id: u64, place: Place) -> Result<(), String> {
        {
            let mut state = self.lock();
            let job = state.iter_mut().find(|j| j.id == id).ok_or("job_gone")?;
            let waiting = |b: &Batch| matches!(b.state, BatchState::Planning | BatchState::Wait);
            let slots: Vec<usize> = job.batches.iter().enumerate().filter(|(_, b)| waiting(b)).map(|(i, _)| i).collect();
            let mut order: VecDeque<u32> = slots.iter().map(|&i| job.batches[i].id as u32).collect();
            if !order.contains(&(batch_id as u32)) {
                return Err("batch_started".into());
            }
            reorder(&mut order, &[batch_id as u32], place);
            let mut moved: Vec<Batch> = Vec::new();
            for &slot in slots.iter().rev() {
                moved.push(job.batches.remove(slot));
            }
            for (slot, wanted) in slots.iter().zip(order) {
                let pos = moved.iter().position(|b| b.id as u32 == wanted).unwrap();
                job.batches.insert(*slot, moved.swap_remove(pos));
            }
        }
        self.publish(id, true);
        self.persist();
        Ok(())
    }

    /// Reordena elementos en espera de un lote.
    pub fn move_items(&self, id: u64, batch_id: u64, indices: &[u32], place: Place) -> Result<(), String> {
        {
            let mut state = self.lock();
            let job = state.iter_mut().find(|j| j.id == id).ok_or("job_gone")?;
            let batch = job.batch(batch_id).ok_or("batch_gone")?;
            reorder(&mut batch.pending, indices, place);
        }
        self.send_order(id, batch_id);
        self.persist();
        Ok(())
    }

    /// Quita de la cola elementos en espera.
    pub fn remove_items(&self, id: u64, batch_id: u64, indices: &[u32]) -> Result<(), String> {
        {
            let mut state = self.lock();
            let job = state.iter_mut().find(|j| j.id == id).ok_or("job_gone")?;
            let batch = job.batch(batch_id).ok_or("batch_gone")?;
            let chosen: HashSet<u32> = indices.iter().copied().collect();
            batch.pending.retain(|i| !chosen.contains(i));
            for &index in &chosen {
                if let Some(item) = batch.items.get_mut(index as usize).filter(|i| i.state == ItemState::Wait) {
                    item.state = ItemState::Removed;
                    batch.dirty.insert(index);
                }
            }
        }
        self.publish(id, true);
        self.send_order(id, batch_id);
        self.persist();
        Ok(())
    }

    fn send_order(&self, id: u64, batch_id: u64) {
        let pending = {
            let mut state = self.lock();
            let Some(batch) = state.iter_mut().find(|j| j.id == id).and_then(|j| j.batch(batch_id)) else { return };
            batch.pending.iter().copied().collect()
        };
        (self.emit)(QueueEvent::Order { job: id, batch: batch_id, pending });
    }

    /// Olvida un trabajo terminado (o todos los terminados con `None`).
    pub fn list(&self) -> Vec<JobFull> {
        self.lock().iter().map(QJob::full).collect()
    }

    /// Lo que queda por hacer de un trabajo (o de todos), para exportarlo. Con `skip_running`
    /// se deja fuera el lote en curso (su diario ya permite reanudarlo).
    pub fn remaining(&self, id: Option<u64>, skip_running: bool) -> Vec<Remaining> {
        self.lock()
            .iter()
            .filter(|j| id.is_none_or(|id| id == j.id) && !matches!(j.state, JobState::Done | JobState::Cancelled))
            .map(|j| {
                let batches = j
                    .batches
                    .iter()
                    .filter(|b| !(skip_running && b.state == BatchState::Run))
                    .filter_map(|b| {
                        let left: Vec<(PathBuf, ItemTotals)> = b
                            .pending
                            .iter()
                            .chain(b.items.iter().filter(|i| i.state == ItemState::Run).map(|i| &i.index))
                            .filter_map(|&i| b.items.get(i as usize))
                            .map(|i| (PathBuf::from(&i.path), ItemTotals { files: i.files, bytes: i.bytes }))
                            .collect();
                        (!left.is_empty()).then(|| RemainingBatch { kind: b.kind, dest_dir: b.dest_dir.clone(), conflict: b.conflict, items: left })
                    })
                    .collect::<Vec<_>>();
                Remaining { dest: j.dest.clone(), batches }
            })
            .filter(|r| !r.batches.is_empty())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn el_historial_sin_medio_carga_como_desconocido() {
        let old = serde_json::json!({
            "id": 1, "label": "USB", "dest": "/media/usb", "device": "/media/usb", "state": "done", "paused": false,
            "bytes_total": 0, "bytes_done": 0, "files_total": 0, "files_done": 0, "items_total": 0, "items_done": 0,
            "errors_total": 0, "skipped": 0, "current": "", "current_done": 0, "current_total": 0, "free": null,
            "ask": null, "started_ms": 0, "finished_ms": null, "batches": []
        });
        let dto: JobDto = serde_json::from_value(old).unwrap();
        assert_eq!(dto.media, dux_extras::media::MediaKind::Unknown);
    }

    /// Una cola con el único turno ocupado: nada empieza hasta llamar a `end_turn`.
    fn queues() -> (Arc<Queues>, Arc<Mutex<Vec<QueueEvent>>>, Arc<Jobs>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        let jobs = Arc::new(Jobs::default());
        jobs.set_limit(1);
        assert!(jobs.wait_turn(u64::MAX, &[], &|| false, &mut || {}));
        (Arc::new(Queues::new(jobs.clone(), JobOptions::default, move |e| log.lock().unwrap().push(e))), seen, jobs)
    }

    fn wait_done(q: &Queues, id: u64) -> JobFull {
        let start = Instant::now();
        loop {
            let hid = q.history().iter().find(|e| e.job.id == id).map(|e| e.id);
            if let Some(entry) = hid.and_then(|h| q.history_entry(h)) {
                assert!(q.list().iter().all(|f| f.job.id != id), "terminado: sale de la cola");
                return JobFull { job: entry.job, items: entry.items };
            }
            assert!(start.elapsed() < Duration::from_secs(20), "el trabajo no terminó");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn files(dir: &Path, names: &[&str]) -> Vec<PathBuf> {
        std::fs::create_dir_all(dir).unwrap();
        names
            .iter()
            .map(|n| {
                let p = dir.join(n);
                std::fs::write(&p, format!("datos de {n}")).unwrap();
                p
            })
            .collect()
    }

    fn batch(sources: Vec<PathBuf>, dest: &Path) -> NewBatch {
        NewBatch { kind: BatchKind::Copy, sources, dest_dir: dest.to_path_buf(), conflict: ConflictDto::Skip, planned: None }
    }

    #[test]
    fn lo_pendiente_se_guarda_y_se_recupera_validado_en_la_sesion_siguiente() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("destino");
        std::fs::create_dir_all(&dest).unwrap();
        let store = tmp.path().join("estado/queue.duxqueue");
        let recovered = tmp.path().join("estado/queue.recovered.duxqueue");
        let jobs = Arc::new(Jobs::default());
        jobs.set_limit(1);
        assert!(jobs.wait_turn(u64::MAX, &[], &|| false, &mut || {}));
        let q = Arc::new(Queues::new(jobs.clone(), JobOptions::default, |_| {}).with_store(store.clone(), &recovered));
        let srcs = files(&tmp.path().join("a"), &["1.txt", "2.txt", "3.txt"]);
        let added = q.add(NewBatch { planned: Some(vec![ItemTotals { files: 1, bytes: 14 }; 3]), ..batch(srcs.clone(), &dest) }).unwrap();
        q.move_items(added.job, added.batch, &[2], Place::Top).unwrap();
        assert!(store.is_file(), "lo pendiente queda en disco");

        let next = Arc::new(Queues::new(Arc::new(Jobs::default()), JobOptions::default, |_| {}).with_store(store.clone(), &recovered));
        assert!(!store.exists() && recovered.is_file(), "la sesión siguiente aparta lo anterior");
        std::fs::remove_file(&srcs[0]).unwrap();
        let preview = next.import_preview(&recovered, Some(recovered.clone())).unwrap();
        assert_eq!((preview.ok, preview.bad), (2, 1));
        let paths: Vec<&str> = preview.jobs[0].batches[0].items.iter().map(|i| i.path.as_str()).collect();
        assert!(paths[0].ends_with("3.txt"), "se guarda el orden elegido");
        let added = next.import_commit(preview.token, false).unwrap();
        assert_eq!(added.len(), 1);
        assert!(!recovered.exists(), "confirmar borra lo recuperado");
        assert_eq!(next.import_commit(preview.token, false).unwrap_err(), "import_gone");
        let full = wait_done(&next, added[0].job);
        assert_eq!(full.job.items_done, 2);
        assert!(dest.join("2.txt").exists() && dest.join("3.txt").exists());
        jobs.end_turn(u64::MAX);
    }

    #[test]
    fn reordenar_mueve_lo_elegido_y_conserva_el_resto() {
        let mut p: VecDeque<u32> = (0..6).collect();
        reorder(&mut p, &[3, 4], Place::Top);
        assert_eq!(Vec::from(p.clone()), vec![3, 4, 0, 1, 2, 5]);
        reorder(&mut p, &[0], Place::Bottom);
        assert_eq!(Vec::from(p.clone()), vec![3, 4, 1, 2, 5, 0]);
        reorder(&mut p, &[2, 5], Place::Up);
        assert_eq!(Vec::from(p.clone()), vec![3, 4, 2, 5, 1, 0]);
        reorder(&mut p, &[3], Place::Up);
        assert_eq!(Vec::from(p.clone()), vec![3, 4, 2, 5, 1, 0], "el primero no sube más");
        reorder(&mut p, &[4, 1], Place::Down);
        assert_eq!(Vec::from(p.clone()), vec![3, 2, 4, 5, 0, 1]);
        reorder(&mut p, &[0, 4], Place::Before(2));
        assert_eq!(Vec::from(p.clone()), vec![3, 4, 0, 2, 5, 1]);
        reorder(&mut p, &[3], Place::Before(99));
        assert_eq!(Vec::from(p), vec![4, 0, 2, 5, 1, 3], "sin destino, al final");
    }

    #[test]
    fn el_montaje_mas_largo_que_contiene_la_ruta_da_el_dispositivo() {
        let mounts = "/dev/sda2 / ext4 rw 0 0\n/dev/sdb1 /media/ana/USB\\040DISK vfat rw 0 0\n";
        assert_eq!(mount_of(Path::new("/media/ana/USB DISK/fotos"), mounts).as_deref(), Some("/media/ana/USB DISK · vfat"));
        assert_eq!(mount_of(Path::new("/home/ana"), mounts).as_deref(), Some("/ · ext4"));
    }

    #[test]
    fn dos_lotes_al_mismo_disco_forman_un_trabajo_y_se_copian_en_orden() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("destino");
        std::fs::create_dir_all(dest.join("sub")).unwrap();
        let (q, events, jobs) = queues();
        q.control(999, JobAction::Pause).unwrap_err();
        let first = q.add(batch(files(&tmp.path().join("a"), &["1.txt", "2.txt"]), &dest)).unwrap();
        let second = q.add(batch(files(&tmp.path().join("b"), &["3.txt", "4.txt", "5.txt"]), &dest.join("sub"))).unwrap();
        assert_eq!(second.job, first.job, "mismo dispositivo: mismo trabajo");
        assert!(second.appended);
        assert_eq!(q.probe(&dest).job, Some(first.job));
        q.move_items(first.job, second.batch, &[2], Place::Top).unwrap();
        q.remove_items(first.job, second.batch, &[1]).unwrap();
        jobs.end_turn(u64::MAX);
        let full = wait_done(&q, first.job);
        assert_eq!(full.job.state, JobState::Done);
        assert_eq!(full.job.batches.len(), 2);
        assert_eq!(full.job.items_total, 4, "lo quitado no cuenta");
        assert_eq!(full.job.items_done, 4);
        assert_eq!(full.job.bytes_done, full.job.bytes_total);
        assert!(dest.join("1.txt").exists() && dest.join("sub/3.txt").exists() && dest.join("sub/5.txt").exists());
        assert!(!dest.join("sub/4.txt").exists(), "el quitado no se copia");
        let second_items = &full.items[1].items;
        let seq = |i: usize| second_items[i].seq;
        assert!(seq(2) < seq(0), "el que se subió se copia antes");
        assert_eq!(second_items[1].state, ItemState::Removed);
        assert!(full.items[0].items.iter().all(|i| i.state == ItemState::Done && i.done == i.bytes && i.bytes > 0));
        let events = events.lock().unwrap();
        assert!(events.iter().any(|e| matches!(e, QueueEvent::Items { .. })));
        assert!(events.iter().any(|e| matches!(e, QueueEvent::Order { pending, .. } if pending.first() == Some(&2))));
        assert!(events.iter().any(|e| matches!(e, QueueEvent::History { entry } if entry.job.id == first.job)));
        drop(events);
        assert!(q.add(batch(files(&tmp.path().join("c"), &["6.txt"]), &dest)).unwrap().job != first.job, "terminado: trabajo nuevo");
    }

    #[test]
    fn con_lotes_a_la_vez_dos_lotes_del_mismo_trabajo_corren_juntos_y_sin_el_ajuste_de_uno_en_uno() {
        let run = |parallel: bool| {
            let tmp = tempfile::tempdir().unwrap();
            let dest = tmp.path().join("destino");
            std::fs::create_dir_all(&dest).unwrap();
            let jobs = Arc::new(Jobs::default());
            jobs.set_limit(0);
            let options = move || JobOptions {
                rate_limit: 64 * 1024,
                queue: crate::settings::QueueSettings { mode: "manual".into(), same_device: 2, batches_parallel: parallel, ..Default::default() },
                ..JobOptions::default()
            };
            let q = Arc::new(Queues::new(jobs, options, |_| {}));
            let big = |dir: &str| {
                let d = tmp.path().join(dir);
                std::fs::create_dir_all(&d).unwrap();
                let p = d.join(format!("{dir}.bin"));
                std::fs::write(&p, vec![7u8; 96 * 1024]).unwrap();
                vec![p]
            };
            let first = q.add(batch(big("a"), &dest)).unwrap();
            let second = q.add(batch(big("b"), &dest)).unwrap();
            assert_eq!(first.job, second.job);
            let mut most = 0;
            let start = Instant::now();
            while q.list().iter().any(|f| f.job.id == first.job) && start.elapsed() < Duration::from_secs(20) {
                let now = q.list().iter().filter(|f| f.job.id == first.job).map(|f| f.job.batches.iter().filter(|b| b.state == BatchState::Run).count()).sum::<usize>();
                most = most.max(now);
                std::thread::sleep(Duration::from_millis(10));
            }
            let full = wait_done(&q, first.job);
            assert_eq!(full.job.state, JobState::Done);
            assert!(dest.join("a.bin").exists() && dest.join("b.bin").exists());
            let disk = crate::slots::of_paths(&[tmp.path().join("a/a.bin")], Some(&dest), &options().queue).iter().map(|s| s.cap).min().unwrap_or(2);
            (most, disk.min(2))
        };
        let (most, expected) = run(true);
        assert_eq!(most, expected, "con el ajuste, los lotes que admite el disco a la vez");
        assert_eq!(run(false).0, 1, "sin el ajuste, de uno en uno");
    }

    #[test]
    fn los_lotes_a_la_vez_los_limita_el_disco_mas_lento() {
        let queues = |parallel: bool| {
            let options = move || JobOptions {
                queue: crate::settings::QueueSettings { mode: "manual".into(), same_device: 2, batches_parallel: parallel, ..Default::default() },
                ..JobOptions::default()
            };
            Queues::new(Arc::new(Jobs::default()), options, |_| {})
        };
        let slot = |key: &str, cap: usize| Slot { key: key.into(), cap };
        let q = queues(true);
        assert_eq!(q.lanes_for(&[]), 2, "sin disco reconocido, el valor manual");
        assert_eq!(q.lanes_for(&[slot("ssd:nvme0n1", 2)]), 2);
        assert_eq!(q.lanes_for(&[slot("ssd:nvme0n1", 2), slot("hdd:sda", 1)]), 1, "un disco duro, de uno en uno");
        assert_eq!(queues(false).lanes_for(&[slot("ssd:nvme0n1", 2)]), 1, "sin el ajuste, de uno en uno");
    }

    #[test]
    fn cancelar_el_trabajo_cancela_lo_pendiente_y_los_errores_se_anotan_por_elemento() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("destino");
        std::fs::create_dir_all(&dest).unwrap();
        let (q, _, jobs) = queues();
        jobs.end_turn(u64::MAX);
        let mut sources = files(&tmp.path().join("a"), &["bien.txt"]);
        sources.push(tmp.path().join("a/fantasma.txt"));
        let added = q.add(batch(sources, &dest)).unwrap();
        let full = wait_done(&q, added.job);
        let items = &full.items[0].items;
        assert_eq!((items[0].state, items[1].state), (ItemState::Done, ItemState::Error));
        assert_eq!(items[1].code.as_deref(), Some("not_found"));
        assert_eq!(full.job.errors_total, 1);
        let hid = q.history().iter().find(|e| e.job.id == added.job).unwrap().id;
        assert_eq!(q.history_entry(hid).unwrap().retry[0].paths, vec![tmp.path().join("a/fantasma.txt")]);
        assert_eq!(q.retry(hid).unwrap_err(), "nothing_to_retry", "lo que falló ya no existe");
        files(&tmp.path().join("a"), &["fantasma.txt"]);
        let again = q.retry(hid).unwrap();
        assert_eq!(wait_done(&q, again[0].job).job.items_done, 1);
        assert!(dest.join("fantasma.txt").exists(), "reintentar copia lo que ahora sí existe");

        assert!(jobs.wait_turn(u64::MAX - 1, &[], &|| false, &mut || {}));
        let paused = q.add(batch(files(&tmp.path().join("b"), &["x.txt"]), &dest)).unwrap();
        let later = q.add(batch(files(&tmp.path().join("c"), &["y.txt"]), &dest)).unwrap();
        q.move_batch(paused.job, later.batch, Place::Top).unwrap();
        assert_eq!(q.list().iter().find(|f| f.job.id == paused.job).unwrap().job.batches[0].id, later.batch);
        q.remove_batch(paused.job, paused.batch).unwrap();
        q.control(paused.job, JobAction::Cancel).unwrap();
        let full = wait_done(&q, paused.job);
        jobs.end_turn(u64::MAX - 1);
        assert_eq!(full.job.state, JobState::Cancelled);
        assert!(full.items[0].items.iter().all(|i| i.state == ItemState::Cancelled));
        assert!(!dest.join("y.txt").exists());
        assert_eq!(q.add(NewBatch { sources: vec![], ..batch(vec![], &dest) }).unwrap_err(), "nothing_selected");
        assert!(q.remaining(None, false).is_empty(), "lo cancelado no queda pendiente");
        assert_eq!(q.add(batch(vec![tmp.path().join("a/bien.txt")], &tmp.path().join("no"))).unwrap_err(), "not_a_directory");
    }

    #[test]
    fn el_historial_se_guarda_recortado_y_se_lee_en_la_sesion_siguiente() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("destino");
        std::fs::create_dir_all(&dest).unwrap();
        let path = tmp.path().join("estado/queue-history.json");
        let jobs = Arc::new(Jobs::default());
        let q = Arc::new(Queues::new(jobs, JobOptions::default, |_| {}).with_history(path.clone()));
        let added = q.add(batch(files(&tmp.path().join("a"), &["1.txt", "2.txt"]), &dest)).unwrap();
        wait_done(&q, added.job);
        let next = Queues::new(Arc::new(Jobs::default()), JobOptions::default, |_| {}).with_history(path.clone());
        let list = next.history();
        assert_eq!(list.len(), 1);
        assert_eq!((list[0].job.items_done, list[0].failed), (2, 0));
        let mut entry = next.history_entry(list[0].id).unwrap();
        assert_eq!(entry.items[0].items.len(), 2);
        assert!(!entry.truncated);

        let template = entry.items[0].items[0].clone();
        entry.items[0].items = (0..1500u32).map(|i| ItemDto { index: i, state: if i % 3 == 0 { ItemState::Error } else { ItemState::Done }, ..template.clone() }).collect();
        let mut history = crate::history::History::load(path.clone());
        history.push(entry);
        let reloaded = crate::history::History::load(path);
        let big = reloaded.get(reloaded.list()[0].id).unwrap();
        assert!(big.truncated, "más de 1000 elementos: se recorta");
        assert_eq!(big.items[0].items.len(), 500, "solo lo que no se copió");
    }
}
