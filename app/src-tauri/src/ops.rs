//! Trabajos de copiar, mover y borrar en segundo plano. Cada trabajo corre en su propio hilo
//! y manda su progreso a la interfaz por un canal, como mucho una vez cada 80 ms. El estado
//! final (con la lista de errores) viaja en un único mensaje al terminar. Una cola deja correr
//! a la vez como mucho `max_jobs` trabajos, por orden de llegada; los demás esperan en «queued».

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use dux_ops::{Conflict, ConflictAnswer, ConflictInfo, Control, Decision, Job, Options, Outcome, Phase, Progress, UndoRecord};
use serde::{Deserialize, Serialize};
use tauri::ipc::Channel;

use crate::listing::Listing;
use crate::slots::Slot;

const EMIT_EVERY: Duration = Duration::from_millis(80);

#[derive(Default)]
pub struct Jobs {
    next: AtomicU64,
    running: Mutex<HashMap<u64, Handle>>,
    /// Por cada trabajo que puede preguntar un conflicto, por dónde llega la respuesta.
    answers: Mutex<HashMap<u64, std::sync::mpsc::Sender<ConflictAnswer>>>,
    undo: Mutex<Vec<UndoRecord>>,
    redo: Mutex<Vec<UndoRecord>>,
    gate: Gate,
}

#[derive(Default)]
struct GateState {
    active: usize,
    limit: usize,
    /// Los que esperan, por orden de llegada, con los discos que van a ocupar.
    queue: VecDeque<(u64, Vec<Slot>)>,
    forced: HashSet<u64>,
    /// Trabajos en marcha por disco.
    busy: HashMap<String, usize>,
    /// Discos que ocupa cada trabajo en marcha.
    held: HashMap<u64, Vec<String>>,
}

impl GateState {
    fn fits(&self, slots: &[Slot], busy: &HashMap<String, usize>, active: usize) -> bool {
        (self.limit == 0 || active < self.limit) && slots.iter().all(|s| busy.get(&s.key).copied().unwrap_or(0) < s.cap)
    }

    /// Si `id` puede empezar ya: por orden de llegada, cada uno de delante que también puede
    /// empezar reserva su sitio; uno bloqueado por su disco no frena a los de otros discos.
    fn can_start(&self, id: u64) -> bool {
        let (mut busy, mut active) = (self.busy.clone(), self.active);
        for (other, slots) in &self.queue {
            let fits = self.fits(slots, &busy, active);
            if *other == id {
                return fits;
            }
            if fits {
                active += 1;
                for s in slots {
                    *busy.entry(s.key.clone()).or_default() += 1;
                }
            }
        }
        false
    }

    fn start(&mut self, id: u64) {
        let Some(pos) = self.queue.iter().position(|(q, _)| *q == id) else { return };
        let (_, slots) = self.queue.remove(pos).unwrap_or_default();
        for s in &slots {
            *self.busy.entry(s.key.clone()).or_default() += 1;
        }
        self.held.insert(id, slots.into_iter().map(|s| s.key).collect());
        self.active += 1;
    }
}

/// Turnos de los trabajos en dos niveles: como mucho `limit` a la vez (0 = sin límite) y, por
/// cada disco físico, como mucho lo que admite su medio.
#[derive(Default)]
struct Gate {
    state: Mutex<GateState>,
    wake: Condvar,
}

impl Gate {
    fn set_limit(&self, limit: usize) {
        self.state.lock().unwrap().limit = limit;
        self.wake.notify_all();
    }

    /// Espera turno. Devuelve `false` si el trabajo se canceló mientras esperaba.
    fn acquire(&self, id: u64, slots: &[Slot], cancelled: &dyn Fn() -> bool, on_wait: &mut dyn FnMut()) -> bool {
        let mut st = self.state.lock().unwrap();
        st.queue.push_back((id, slots.to_vec()));
        let mut announced = false;
        loop {
            if st.forced.remove(&id) || st.can_start(id) {
                st.start(id);
                self.wake.notify_all();
                return true;
            }
            if cancelled() {
                st.queue.retain(|(q, _)| *q != id);
                self.wake.notify_all();
                return false;
            }
            if !announced {
                announced = true;
                drop(st);
                on_wait();
                st = self.state.lock().unwrap();
                continue;
            }
            st = self.wake.wait_timeout(st, Duration::from_millis(200)).unwrap().0;
        }
    }

    fn release(&self, id: u64) {
        let mut st = self.state.lock().unwrap();
        st.active = st.active.saturating_sub(1);
        for key in st.held.remove(&id).unwrap_or_default() {
            if let Some(n) = st.busy.get_mut(&key) {
                *n = n.saturating_sub(1);
                if *n == 0 {
                    st.busy.remove(&key);
                }
            }
        }
        self.wake.notify_all();
    }

    #[cfg(test)]
    fn active(&self) -> usize {
        self.state.lock().unwrap().active
    }

    fn force(&self, id: u64) -> bool {
        let mut st = self.state.lock().unwrap();
        if !st.queue.iter().any(|(q, _)| *q == id) {
            return false;
        }
        st.forced.insert(id);
        self.wake.notify_all();
        true
    }
}

const MAX_UNDO: usize = 30;

/// Opciones de un trabajo que vienen de los ajustes del usuario.
#[derive(Debug, Clone, Default)]
pub struct JobOptions {
    pub journal_dir: Option<PathBuf>,
    pub verify: bool,
    pub durable: bool,
    /// Bytes por segundo; 0 = sin límite.
    pub rate_limit: u64,
    /// Trabajos a la vez; 0 = sin límite.
    pub max_jobs: usize,
    /// Trasladar los comentarios de `descript.ion` al terminar.
    pub copy_comments: bool,
    /// Para saber cuántos trabajos admite cada disco.
    pub queue: crate::settings::QueueSettings,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AskDto {
    pub src: String,
    pub dst: String,
    pub src_size: u64,
    pub dst_size: u64,
    pub src_mtime: Option<i64>,
    pub dst_mtime: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PendingDto {
    pub journal: String,
    pub kind: &'static str,
    pub sources: usize,
    pub first: String,
    pub dest: String,
    pub items_done: u64,
    pub bytes_done: u64,
    pub damaged: bool,
}

fn millis(time: Option<std::time::SystemTime>) -> Option<i64> {
    time.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).and_then(|d| i64::try_from(d.as_millis()).ok())
}

/// Qué hace el hilo de un trabajo: uno nuevo, reanudar un diario o deshacer un registro.
pub enum Work {
    Run(Job),
    Resume(PathBuf),
    Undo(UndoRecord, bool),
}

/// Los trabajos del motor de ficheros y los genéricos admiten pausa; los de comprimidos solo
/// cancelación.
#[derive(Clone)]
enum Handle {
    Ops(Arc<Control>),
    Flag(Arc<std::sync::atomic::AtomicBool>),
    Task(Arc<std::sync::atomic::AtomicBool>, Arc<PauseGate>),
}

/// Pausa de un trabajo genérico: el hilo que trabaja se para en [`PauseGate::wait`] (al informar
/// del avance) hasta que se reanude o se cancele.
#[derive(Default)]
pub struct PauseGate {
    paused: Mutex<bool>,
    wake: Condvar,
}

impl PauseGate {
    pub fn set(&self, paused: bool) {
        *self.paused.lock().unwrap() = paused;
        self.wake.notify_all();
    }

    pub fn wake(&self) {
        self.wake.notify_all();
    }

    /// Espera mientras esté en pausa; una cancelación la corta aunque nadie avise.
    pub fn wait(&self, cancel: &std::sync::atomic::AtomicBool) {
        let mut paused = self.paused.lock().unwrap();
        while *paused && !cancel.load(Ordering::Relaxed) {
            paused = self.wake.wait_timeout(paused, Duration::from_millis(200)).unwrap().0;
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OpKind {
    Copy,
    Move,
    Delete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictDto {
    Skip,
    Overwrite,
    OverwriteOlder,
    KeepBoth,
    Ask,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlAction {
    Pause,
    Resume,
    Cancel,
    /// Saltarse la cola y empezar ya.
    StartNow,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErrorDto {
    pub path: String,
    pub code: String,
}

/// Cómo terminó un trabajo lanzado con [`Jobs::start_task`].
#[derive(Debug, Default)]
pub struct TaskEnd {
    pub cancelled: bool,
    pub skipped: u64,
    pub errors: Vec<ErrorDto>,
    pub errors_dropped: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProgressDto {
    pub phase: &'static str,
    pub files_total: u64,
    pub files_done: u64,
    pub bytes_total: u64,
    pub bytes_done: u64,
    pub current: String,
    pub skipped: u64,
    pub errors: Vec<ErrorDto>,
    pub errors_total: u64,
    /// Bytes hechos y tamaño del fichero en curso.
    pub current_done: u64,
    pub current_total: u64,
    /// Bytes que no hubo que volver a enviar por reanudar un parcial.
    pub resumed: u64,
    /// Presente cuando el trabajo espera a que el usuario resuelva un conflicto.
    pub ask: Option<AskDto>,
}

impl ProgressDto {
    /// Durante el trabajo solo viaja el recuento de errores; la lista va en el mensaje final.
    fn from(p: &Progress, with_errors: bool) -> Self {
        Self {
            phase: match p.phase {
                Phase::Scanning => "scanning",
                Phase::Running => "running",
                Phase::Done => "done",
                Phase::Cancelled => "cancelled",
            },
            files_total: p.files_total,
            files_done: p.files_done,
            bytes_total: p.bytes_total,
            bytes_done: p.bytes_done,
            current: p.current.clone(),
            skipped: p.skipped,
            errors: if with_errors {
                p.errors.iter().map(|e| ErrorDto { path: e.path.clone(), code: e.code.clone() }).collect()
            } else {
                Vec::new()
            },
            errors_total: p.errors.len() as u64 + p.errors_dropped,
            current_done: p.current_done,
            current_total: p.current_total,
            resumed: 0,
            ask: None,
        }
    }
}

fn push_capped(stack: &Mutex<Vec<UndoRecord>>, record: UndoRecord) {
    let mut stack = stack.lock().unwrap();
    stack.push(record);
    if stack.len() > MAX_UNDO {
        stack.remove(0);
    }
}

/// Trabajos que quedaron a medias (el proceso murió): se leen de los diarios de `dir`.
pub fn pending(dir: &std::path::Path) -> Vec<PendingDto> {
    dux_ops::pending_jobs(dir)
        .into_iter()
        .map(|p| {
            let (kind, sources, dest) = match &p.job {
                Job::Copy { sources, dest_dir, .. } => ("copy", sources, dest_dir.to_string_lossy().into_owned()),
                Job::Move { sources, dest_dir, .. } => ("move", sources, dest_dir.to_string_lossy().into_owned()),
                Job::Delete { sources, .. } => ("delete", sources, String::new()),
            };
            PendingDto {
                journal: p.journal.to_string_lossy().into_owned(),
                kind,
                sources: sources.len(),
                first: sources.first().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
                dest,
                items_done: p.items_done,
                bytes_done: p.bytes_done,
                damaged: p.damaged,
            }
        })
        .collect()
}

/// Un diario que llega de la interfaz solo se acepta si es un fichero de diario dentro de `dir`.
pub fn checked_journal(dir: &std::path::Path, journal: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(journal);
    let inside = path.parent().and_then(|p| std::fs::canonicalize(p).ok()) == std::fs::canonicalize(dir).ok();
    let named = path.extension().and_then(|e| e.to_str()) == Some(dux_ops::JOURNAL_EXTENSION);
    if inside && named && path.is_file() { Ok(path) } else { Err("journal_invalid".into()) }
}

/// «Sobrescribir si es más antiguo» no existe al extraer: se trata como omitir.
pub fn archive_conflict(conflict: ConflictDto) -> dux_archive::Conflict {
    match conflict {
        ConflictDto::Overwrite => dux_archive::Conflict::Overwrite,
        ConflictDto::KeepBoth => dux_archive::Conflict::KeepBoth,
        ConflictDto::Skip | ConflictDto::OverwriteOlder | ConflictDto::Ask => dux_archive::Conflict::Skip,
    }
}

pub fn build_job(
    kind: OpKind,
    source: &Listing,
    indices: &[u32],
    dest_dir: Option<PathBuf>,
    conflict: ConflictDto,
    to_trash: bool,
) -> Result<Job, String> {
    let sources: Vec<PathBuf> = indices
        .iter()
        .filter_map(|&i| source.entries.get(i as usize))
        .map(|e| source.dir.join(&e.name))
        .collect();
    if sources.is_empty() {
        return Err("nothing_selected".into());
    }
    let conflict = match conflict {
        ConflictDto::Skip => Conflict::Skip,
        ConflictDto::Overwrite => Conflict::Overwrite,
        ConflictDto::OverwriteOlder => Conflict::OverwriteOlder,
        ConflictDto::KeepBoth => Conflict::KeepBoth,
        ConflictDto::Ask => Conflict::Ask,
    };
    let need_dest = || dest_dir.clone().filter(|d| d.is_dir()).ok_or_else(|| "not_a_directory".to_owned());
    Ok(match kind {
        OpKind::Copy => Job::Copy { sources, dest_dir: need_dest()?, conflict },
        OpKind::Move => Job::Move { sources, dest_dir: need_dest()?, conflict },
        OpKind::Delete => Job::Delete { sources, to_trash },
    })
}

impl Jobs {
    #[cfg(test)]
    pub fn start(self: &Arc<Self>, job: Job, on_progress: Channel<ProgressDto>) -> u64 {
        self.start_work(Work::Run(job), JobOptions::default(), on_progress)
    }

    /// Lanza el trabajo en un hilo. El progreso viaja por el canal; si la política es preguntar,
    /// el hilo se detiene en cada conflicto hasta que llega la respuesta por `answer`.
    pub fn start_work(self: &Arc<Self>, work: Work, opts: JobOptions, on_progress: Channel<ProgressDto>) -> u64 {
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let control = Arc::new(Control::default());
        self.running.lock().unwrap().insert(id, Handle::Ops(control.clone()));
        let (tx, rx) = std::sync::mpsc::channel::<ConflictAnswer>();
        self.answers.lock().unwrap().insert(id, tx);
        let jobs = self.clone();
        self.gate.set_limit(opts.max_jobs);
        std::thread::spawn(move || {
            let queued = || {
                let mut dto = ProgressDto::from(&Progress::default(), false);
                dto.phase = "queued";
                let _ = on_progress.send(dto);
            };
            let mut queued = queued;
            let slots = match &work {
                Work::Run(job) => crate::slots::of_job(job, &opts.queue),
                Work::Resume(_) | Work::Undo(..) => Vec::new(),
            };
            let small_threads = match &work {
                Work::Run(job) => crate::slots::small_threads_of(job, &opts.queue),
                Work::Resume(_) | Work::Undo(..) => 1,
            };
            if !jobs.gate.acquire(id, &slots, &|| control.is_cancelled(), &mut queued) {
                jobs.running.lock().unwrap().remove(&id);
                jobs.answers.lock().unwrap().remove(&id);
                let mut end = ProgressDto::from(&Progress::default(), false);
                end.phase = "cancelled";
                let _ = on_progress.send(end);
                return;
            }
            let mut last = Instant::now() - EMIT_EVERY;
            let mut last_phase = None;
            let latest: Mutex<Option<ProgressDto>> = Mutex::new(None);
            let mut report = |p: &Progress| {
                if matches!(p.phase, Phase::Done | Phase::Cancelled) {
                    return;
                }
                let dto = ProgressDto::from(p, false);
                let phase_changed = last_phase != Some(p.phase);
                if phase_changed || last.elapsed() >= EMIT_EVERY {
                    last = Instant::now();
                    last_phase = Some(p.phase);
                    let _ = on_progress.send(dto.clone());
                }
                *latest.lock().unwrap() = Some(dto);
            };
            let mut ask = |info: &ConflictInfo| {
                let mut dto = latest.lock().unwrap().clone().unwrap_or_else(|| ProgressDto::from(&Progress::default(), false));
                dto.ask = Some(AskDto {
                    src: info.src.to_string_lossy().into_owned(),
                    dst: info.dst.to_string_lossy().into_owned(),
                    src_size: info.src_size,
                    dst_size: info.dst_size,
                    src_mtime: millis(info.src_modified),
                    dst_mtime: millis(info.dst_modified),
                });
                let _ = on_progress.send(dto);
                rx.recv().unwrap_or(ConflictAnswer { decision: Decision::Cancel, apply_to_all: false })
            };
            let options = Options {
                journal_dir: opts.journal_dir.clone(),
                verify: opts.verify,
                rate_limit: (opts.rate_limit > 0).then_some(opts.rate_limit),
                sync: Some(opts.durable),
                on_conflict: Some(&mut ask),
                small_threads,
                ..Options::default()
            };
            let carry = match &work {
                Work::Run(job) if opts.copy_comments => Some(crate::comments::CarryPlan::of(job)),
                _ => None,
            };
            let (outcome, redo): (Result<Outcome, String>, Option<bool>) = match work {
                Work::Run(job) => (Ok(dux_ops::run_with(job, options, &control, &mut report)), None),
                Work::Resume(journal) => (dux_ops::resume(&journal, options, &control, &mut report), None),
                Work::Undo(record, is_redo) => {
                    drop(options);
                    (Ok(dux_ops::undo(&record, &control, &mut report)), Some(is_redo))
                }
            };
            jobs.gate.release(id);
            jobs.running.lock().unwrap().remove(&id);
            jobs.answers.lock().unwrap().remove(&id);
            let end = match outcome {
                Ok(outcome) => {
                    if let Some(plan) = &carry {
                        crate::comments::carry(plan, outcome.undo.as_ref());
                    }
                    if let Some(record) = outcome.undo.filter(|r| r.can_undo()) {
                        match redo {
                            None => {
                                jobs.redo.lock().unwrap().clear();
                                push_capped(&jobs.undo, record);
                            }
                            Some(false) => push_capped(&jobs.redo, record),
                            Some(true) => push_capped(&jobs.undo, record),
                        }
                    }
                    ProgressDto::from(&outcome.progress, true)
                }
                Err(code) => {
                    let mut dto = ProgressDto::from(&Progress::default(), false);
                    dto.phase = "done";
                    dto.errors = vec![ErrorDto { path: String::new(), code }];
                    dto.errors_total = 1;
                    dto
                }
            };
            let _ = on_progress.send(end);
        });
        id
    }

    pub fn set_limit(&self, max_jobs: usize) {
        self.gate.set_limit(max_jobs);
    }

    /// Identificador nuevo, del mismo contador que los trabajos, para turnos de la cola.
    pub fn new_id(&self) -> u64 {
        self.next.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// Espera turno en la misma cola que los demás trabajos. `false` si se canceló esperando.
    pub fn wait_turn(&self, id: u64, slots: &[Slot], cancelled: &dyn Fn() -> bool, on_wait: &mut dyn FnMut()) -> bool {
        self.gate.acquire(id, slots, cancelled, on_wait)
    }

    pub fn end_turn(&self, id: u64) {
        self.gate.release(id);
    }

    /// Salta la cola con `id` si está esperando turno.
    pub fn force_turn(&self, id: u64) -> bool {
        self.gate.force(id)
    }

    /// Entrega la respuesta del usuario a un conflicto pendiente.
    pub fn answer(&self, id: u64, decision: &str, apply_to_all: bool, new_name: Option<String>) -> Result<(), String> {
        let decision = match decision {
            "skip" => Decision::Skip,
            "overwrite" => Decision::Overwrite,
            "keep_both" => Decision::KeepBoth,
            "rename" => Decision::Rename(new_name.filter(|n| !n.is_empty()).ok_or("invalid_name")?),
            "cancel" => Decision::Cancel,
            _ => return Err("invalid_decision".into()),
        };
        let sender = self.answers.lock().unwrap().get(&id).cloned().ok_or("job_gone")?;
        sender.send(ConflictAnswer { decision, apply_to_all }).map_err(|_| "job_gone".to_owned())
    }

    pub fn remember_undo(&self, record: UndoRecord) {
        if record.can_undo() {
            self.redo.lock().unwrap().clear();
            push_capped(&self.undo, record);
        }
    }

    /// Saca el último registro de la pila de deshacer (o de rehacer).
    pub fn take_undo(&self, redo: bool) -> Option<UndoRecord> {
        if redo { self.redo.lock().unwrap().pop() } else { self.undo.lock().unwrap().pop() }
    }

    pub fn undo_depth(&self) -> (usize, usize) {
        (self.undo.lock().unwrap().len(), self.redo.lock().unwrap().len())
    }

    pub fn control(&self, id: u64, action: ControlAction) -> Result<(), String> {
        let handle = self.running.lock().unwrap().get(&id).cloned().ok_or("job_gone")?;
        if let ControlAction::StartNow = action {
            return if self.gate.force(id) { Ok(()) } else { Err("not_queued".into()) };
        }
        match (handle, action) {
            (Handle::Ops(c), ControlAction::Pause) => c.pause(),
            (Handle::Ops(c), ControlAction::Resume) => c.resume(),
            (Handle::Ops(c), ControlAction::Cancel) => {
                c.cancel();
                if let Some(waiting) = self.answers.lock().unwrap().get(&id) {
                    let _ = waiting.send(ConflictAnswer { decision: Decision::Cancel, apply_to_all: false });
                }
            }
            (Handle::Flag(f), ControlAction::Cancel) => {
                f.store(true, Ordering::Relaxed);
                if let Some(waiting) = self.answers.lock().unwrap().get(&id) {
                    let _ = waiting.send(ConflictAnswer { decision: Decision::Cancel, apply_to_all: false });
                }
            }
            (Handle::Task(_, gate), ControlAction::Pause) => gate.set(true),
            (Handle::Task(_, gate), ControlAction::Resume) => gate.set(false),
            (Handle::Task(f, gate), ControlAction::Cancel) => {
                f.store(true, Ordering::Relaxed);
                gate.wake();
                if let Some(waiting) = self.answers.lock().unwrap().get(&id) {
                    let _ = waiting.send(ConflictAnswer { decision: Decision::Cancel, apply_to_all: false });
                }
            }
            (Handle::Flag(_), _) => return Err("pause_unsupported".into()),
            (_, ControlAction::StartNow) => unreachable!(),
        }
        Ok(())
    }

    /// Lanza un trabajo de comprimidos (extraer o crear). `work` recibe la bandera de
    /// cancelación y una función para informar del avance, y devuelve el resultado final.
    pub fn start_archive<F>(self: &Arc<Self>, on_progress: Channel<ProgressDto>, work: F) -> u64
    where
        F: FnOnce(&std::sync::atomic::AtomicBool, &mut dyn FnMut(&dux_archive::Progress)) -> Result<dux_archive::Outcome, dux_archive::ArchiveError> + Send + 'static,
    {
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.running.lock().unwrap().insert(id, Handle::Flag(cancel.clone()));
        let jobs = self.clone();
        std::thread::spawn(move || {
            let mut queued = || {
                let mut dto = ProgressDto::from(&Progress::default(), false);
                dto.phase = "queued";
                let _ = on_progress.send(dto);
            };
            if !jobs.gate.acquire(id, &[], &|| cancel.load(Ordering::Relaxed), &mut queued) {
                jobs.running.lock().unwrap().remove(&id);
                let mut end = ProgressDto::from(&Progress::default(), false);
                end.phase = "cancelled";
                let _ = on_progress.send(end);
                return;
            }
            let dto = |p: &dux_archive::Progress| ProgressDto {
                phase: "running",
                files_total: p.entries_total,
                files_done: p.entries_done,
                bytes_total: p.bytes_total,
                bytes_done: p.bytes_done,
                current: p.current.clone(),
                skipped: 0,
                errors: Vec::new(),
                errors_total: 0,
                current_done: 0,
                current_total: 0,
                resumed: 0,
                ask: None,
            };
            let mut last = Instant::now() - EMIT_EVERY;
            let mut latest: Option<ProgressDto> = None;
            let result = work(&cancel, &mut |p| {
                let snapshot = dto(p);
                if last.elapsed() >= EMIT_EVERY {
                    last = Instant::now();
                    let _ = on_progress.send(snapshot.clone());
                }
                latest = Some(snapshot);
            });
            jobs.gate.release(id);
            jobs.running.lock().unwrap().remove(&id);
            let mut end = latest.unwrap_or_else(|| dto(&dux_archive::Progress { entries_total: 0, entries_done: 0, bytes_total: 0, bytes_done: 0, current: String::new() }));
            end.current.clear();
            match result {
                Ok(outcome) => {
                    end.phase = "done";
                    end.skipped = outcome.skipped;
                    end.errors_total = outcome.errors.len() as u64 + outcome.errors_dropped;
                    end.errors = outcome.errors.into_iter().map(|e| ErrorDto { path: e.path, code: e.code }).collect();
                }
                Err(dux_archive::ArchiveError::Cancelled) => end.phase = "cancelled",
                Err(e) => {
                    end.phase = "done";
                    end.errors = vec![ErrorDto { path: String::new(), code: e.code() }];
                    end.errors_total = 1;
                }
            }
            let _ = on_progress.send(end);
        });
        id
    }

    /// Lanza un trabajo cualquiera con la cola, la cancelación y el canal de progreso de los
    /// demás. `work` informa con `emit` (se envía como mucho cada 80 ms; en pausa, `emit` no
    /// vuelve hasta que se reanude o se cancele), puede preguntar un conflicto con `ask` (espera
    /// la respuesta del usuario) y devuelve el final.
    pub fn start_task<F>(self: &Arc<Self>, on_progress: Channel<ProgressDto>, work: F) -> u64
    where
        F: FnOnce(&std::sync::atomic::AtomicBool, &mut dyn FnMut(ProgressDto), &mut dyn FnMut(AskDto) -> ConflictAnswer) -> TaskEnd + Send + 'static,
    {
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let pause = Arc::new(PauseGate::default());
        self.running.lock().unwrap().insert(id, Handle::Task(cancel.clone(), pause.clone()));
        let (tx, rx) = std::sync::mpsc::channel::<ConflictAnswer>();
        self.answers.lock().unwrap().insert(id, tx);
        let jobs = self.clone();
        std::thread::spawn(move || {
            let mut queued = || {
                let mut dto = ProgressDto::from(&Progress::default(), false);
                dto.phase = "queued";
                let _ = on_progress.send(dto);
            };
            if !jobs.gate.acquire(id, &[], &|| cancel.load(Ordering::Relaxed), &mut queued) {
                jobs.running.lock().unwrap().remove(&id);
                jobs.answers.lock().unwrap().remove(&id);
                let mut end = ProgressDto::from(&Progress::default(), false);
                end.phase = "cancelled";
                let _ = on_progress.send(end);
                return;
            }
            let mut last = Instant::now() - EMIT_EVERY;
            let latest: std::cell::RefCell<Option<ProgressDto>> = std::cell::RefCell::new(None);
            let end = work(
                &cancel,
                &mut |p| {
                    if last.elapsed() >= EMIT_EVERY {
                        last = Instant::now();
                        let _ = on_progress.send(p.clone());
                    }
                    *latest.borrow_mut() = Some(p);
                    pause.wait(&cancel);
                },
                &mut |ask| {
                    if cancel.load(Ordering::Relaxed) {
                        return ConflictAnswer { decision: Decision::Cancel, apply_to_all: false };
                    }
                    let mut dto = latest.borrow().clone().unwrap_or_else(|| ProgressDto::from(&Progress::default(), false));
                    dto.ask = Some(ask);
                    let _ = on_progress.send(dto);
                    let answer = rx.recv().unwrap_or(ConflictAnswer { decision: Decision::Cancel, apply_to_all: false });
                    if let Some(mut dto) = latest.borrow().clone() {
                        dto.ask = None;
                        let _ = on_progress.send(dto);
                    }
                    answer
                },
            );
            jobs.gate.release(id);
            jobs.running.lock().unwrap().remove(&id);
            jobs.answers.lock().unwrap().remove(&id);
            let mut dto = latest.into_inner().unwrap_or_else(|| ProgressDto::from(&Progress::default(), false));
            dto.current.clear();
            dto.phase = if end.cancelled || cancel.load(Ordering::Relaxed) { "cancelled" } else { "done" };
            dto.skipped = dto.skipped.max(end.skipped);
            dto.errors_total = end.errors.len() as u64 + end.errors_dropped;
            dto.errors = end.errors;
            let _ = on_progress.send(dto);
        });
        id
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dux_core::{Entry, EntryKind};

    fn listing(dir: &std::path::Path, names: &[&str]) -> Listing {
        Listing {
            archive: None,
            remote: None,
            comments: None,
            dir: dir.to_path_buf(),
            entries: names
                .iter()
                .map(|n| Entry {
                    name: n.into(),
                    display: (*n).to_owned(),
                    kind: EntryKind::File,
                    links_to_dir: false,
                    hidden: false,
                    readonly: false,
                    size: 0,
                    modified_ms: None,
                })
                .collect(),
        }
    }

    #[test]
    fn el_trabajo_se_arma_con_las_rutas_reales_del_listado() {
        let tmp = tempfile::tempdir().unwrap();
        let l = listing(tmp.path(), &["a.txt", "b.txt"]);
        let job = build_job(OpKind::Copy, &l, &[1, 0, 9], Some(tmp.path().to_path_buf()), ConflictDto::KeepBoth, false).unwrap();
        assert_eq!(
            job,
            Job::Copy {
                sources: vec![tmp.path().join("b.txt"), tmp.path().join("a.txt")],
                dest_dir: tmp.path().to_path_buf(),
                conflict: Conflict::KeepBoth,
            }
        );
    }

    #[test]
    fn sin_seleccion_o_sin_destino_valido_no_hay_trabajo() {
        let tmp = tempfile::tempdir().unwrap();
        let l = listing(tmp.path(), &["a.txt"]);
        assert_eq!(build_job(OpKind::Copy, &l, &[5], None, ConflictDto::Skip, false), Err("nothing_selected".into()));
        assert_eq!(build_job(OpKind::Move, &l, &[0], None, ConflictDto::Skip, false), Err("not_a_directory".into()));
        let missing = Some(tmp.path().join("no-existe"));
        assert_eq!(build_job(OpKind::Copy, &l, &[0], missing, ConflictDto::Skip, false), Err("not_a_directory".into()));
        assert!(matches!(build_job(OpKind::Delete, &l, &[0], None, ConflictDto::Skip, true), Ok(Job::Delete { to_trash: true, .. })));
    }

    #[test]
    fn un_trabajo_lanzado_copia_y_manda_el_mensaje_final_por_el_canal() {
        use std::sync::mpsc;
        use tauri::ipc::InvokeResponseBody;

        let tmp = tempfile::tempdir().unwrap();
        let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(a.join("f.txt"), b"hola").unwrap();
        std::fs::write(a.join("g.txt"), b"mundo").unwrap();

        let (tx, rx) = mpsc::channel::<String>();
        let channel = Channel::new(move |body| {
            if let InvokeResponseBody::Json(json) = body {
                let _ = tx.send(json);
            }
            Ok(())
        });
        let jobs = Arc::new(Jobs::default());
        let job = build_job(OpKind::Copy, &listing(&a, &["f.txt", "g.txt", "fantasma"]), &[0, 1, 2], Some(b.clone()), ConflictDto::Skip, false).unwrap();
        let id = jobs.start(job, channel);

        let mut last = String::new();
        while let Ok(msg) = rx.recv_timeout(Duration::from_secs(10)) {
            last = msg;
            if last.contains("\"phase\":\"done\"") {
                break;
            }
        }
        let end: serde_json::Value = serde_json::from_str(&last).unwrap();
        assert_eq!(end["phase"], "done");
        assert_eq!(end["bytes_done"], 9);
        assert_eq!(end["errors_total"], 1);
        assert_eq!(end["errors"][0]["code"], "not_found");
        assert_eq!(std::fs::read(b.join("g.txt")).unwrap(), b"mundo");
        assert_eq!(jobs.control(id, ControlAction::Cancel), Err("job_gone".into()));
    }

    fn collect(rx: &std::sync::mpsc::Receiver<String>, until: impl Fn(&serde_json::Value) -> bool) -> serde_json::Value {
        loop {
            let msg: serde_json::Value = serde_json::from_str(&rx.recv_timeout(Duration::from_secs(10)).unwrap()).unwrap();
            if until(&msg) {
                return msg;
            }
        }
    }

    fn channel() -> (Channel<ProgressDto>, std::sync::mpsc::Receiver<String>) {
        use tauri::ipc::InvokeResponseBody;
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        let channel = Channel::new(move |body| {
            if let InvokeResponseBody::Json(json) = body {
                let _ = tx.send(json);
            }
            Ok(())
        });
        (channel, rx)
    }

    #[test]
    fn un_conflicto_se_pregunta_se_responde_y_el_trabajo_se_puede_deshacer_y_rehacer() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(a.join("f.txt"), b"nuevo").unwrap();
        std::fs::write(a.join("g.txt"), b"libre").unwrap();
        std::fs::write(b.join("f.txt"), b"viejo").unwrap();

        let jobs = Arc::new(Jobs::default());
        let job = build_job(OpKind::Copy, &listing(&a, &["f.txt", "g.txt"]), &[0, 1], Some(b.clone()), ConflictDto::Ask, false).unwrap();
        let (ch, rx) = channel();
        let id = jobs.start_work(Work::Run(job), JobOptions::default(), ch);

        let asked = collect(&rx, |m| !m["ask"].is_null());
        assert!(asked["ask"]["dst"].as_str().unwrap().ends_with("f.txt"));
        assert_eq!((asked["ask"]["src_size"].as_u64(), asked["ask"]["dst_size"].as_u64()), (Some(5), Some(5)));
        assert_eq!(jobs.answer(id, "bogus", false, None), Err("invalid_decision".into()));
        jobs.answer(id, "keep_both", false, None).unwrap();
        let end = collect(&rx, |m| m["phase"] == "done");
        assert_eq!(end["errors_total"], 0);
        assert_eq!(std::fs::read(b.join("f.txt")).unwrap(), b"viejo");
        assert_eq!(std::fs::read(b.join("f (2).txt")).unwrap(), b"nuevo");
        assert!(b.join("g.txt").exists());
        assert_eq!(jobs.undo_depth(), (1, 0));

        let (ch, rx) = channel();
        jobs.start_work(Work::Undo(jobs.take_undo(false).unwrap(), false), JobOptions::default(), ch);
        collect(&rx, |m| m["phase"] == "done");
        assert!(!b.join("g.txt").exists() && !b.join("f (2).txt").exists());
        assert_eq!(std::fs::read(b.join("f.txt")).unwrap(), b"viejo");
        assert!(a.join("g.txt").exists());
        assert_eq!(jobs.undo_depth(), (0, 1));

        let (ch, rx) = channel();
        jobs.start_work(Work::Undo(jobs.take_undo(true).unwrap(), true), JobOptions::default(), ch);
        collect(&rx, |m| m["phase"] == "done");
        assert!(b.join("g.txt").exists());
        assert_eq!(jobs.undo_depth(), (1, 0));
    }

    #[test]
    fn cancelar_mientras_se_pregunta_termina_el_trabajo_y_un_diario_ajeno_se_rechaza() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(a.join("f.txt"), b"nuevo").unwrap();
        std::fs::write(b.join("f.txt"), b"viejo").unwrap();

        let jobs = Arc::new(Jobs::default());
        let job = build_job(OpKind::Copy, &listing(&a, &["f.txt"]), &[0], Some(b.clone()), ConflictDto::Ask, false).unwrap();
        let (ch, rx) = channel();
        let id = jobs.start_work(Work::Run(job), JobOptions { journal_dir: Some(tmp.path().join("diario")), ..JobOptions::default() }, ch);
        collect(&rx, |m| !m["ask"].is_null());
        jobs.control(id, ControlAction::Cancel).unwrap();
        let end = collect(&rx, |m| m["phase"] == "cancelled" || m["phase"] == "done");
        assert_eq!(end["phase"], "cancelled");
        assert_eq!(std::fs::read(b.join("f.txt")).unwrap(), b"viejo");
        assert!(pending(&tmp.path().join("diario")).is_empty());

        let outside = tmp.path().join("x.duxjournal");
        std::fs::write(&outside, b"{}").unwrap();
        assert!(checked_journal(&tmp.path().join("diario"), &outside.to_string_lossy()).is_err());
        assert!(checked_journal(tmp.path(), &outside.to_string_lossy()).is_ok());
        assert!(checked_journal(tmp.path(), &a.join("f.txt").to_string_lossy()).is_err());
    }

    #[test]
    fn la_cola_respeta_el_limite_el_orden_y_empezar_ya() {
        use std::sync::atomic::AtomicBool;
        let gate = Arc::new(Gate::default());
        gate.set_limit(1);
        let mut noop = || {};
        assert!(gate.acquire(1, &[], &|| false, &mut noop));
        let started = Arc::new(AtomicBool::new(false));
        let waited = Arc::new(AtomicBool::new(false));
        let (g, st, w) = (gate.clone(), started.clone(), waited.clone());
        let second = std::thread::spawn(move || {
            let mut on_wait = || w.store(true, Ordering::SeqCst);
            assert!(g.acquire(2, &[], &|| false, &mut on_wait));
            st.store(true, Ordering::SeqCst);
        });
        std::thread::sleep(Duration::from_millis(100));
        assert!(waited.load(Ordering::SeqCst), "el segundo trabajo debía avisar de que espera");
        assert!(!started.load(Ordering::SeqCst));
        assert!(gate.force(2));
        second.join().unwrap();
        assert!(started.load(Ordering::SeqCst));
        assert_eq!(gate.active(), 2);
        gate.release(1);
        gate.release(2);
        assert_eq!(gate.active(), 0);
    }

    #[test]
    fn el_mismo_disco_duro_espera_y_otro_disco_no_queda_frenado_detras() {
        let gate = Arc::new(Gate::default());
        gate.set_limit(3);
        let hdd = |k: &str| Slot { key: k.into(), cap: 1 };
        let ssd = Slot { key: "ssd:nvme0n1".into(), cap: 2 };
        let mut noop = || {};
        assert!(gate.acquire(1, &[hdd("hdd:sda"), ssd.clone()], &|| false, &mut noop));
        let (tx, rx) = std::sync::mpsc::channel();
        let (g, t) = (gate.clone(), tx.clone());
        let blocked = std::thread::spawn(move || {
            let mut noop = || {};
            assert!(g.acquire(2, &[hdd("hdd:sda")], &|| false, &mut noop));
            t.send(2).unwrap();
        });
        std::thread::sleep(Duration::from_millis(60));
        let (g, t) = (gate.clone(), tx);
        let other = std::thread::spawn(move || {
            let mut noop = || {};
            assert!(g.acquire(3, &[hdd("hdd:sdb"), Slot { key: "ssd:nvme0n1".into(), cap: 2 }], &|| false, &mut noop));
            t.send(3).unwrap();
        });
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), 3, "el de otro disco entra aunque llegó después");
        assert!(rx.recv_timeout(Duration::from_millis(150)).is_err(), "el mismo disco duro no recibe dos trabajos");
        gate.release(1);
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), 2);
        blocked.join().unwrap();
        other.join().unwrap();
        assert_eq!(gate.active(), 2);
        gate.release(2);
        gate.release(3);
        let st = gate.state.lock().unwrap();
        assert!(st.busy.is_empty() && st.held.is_empty());
    }

    #[test]
    fn un_trabajo_en_cola_se_puede_cancelar() {
        use std::sync::atomic::AtomicBool;
        let gate = Arc::new(Gate::default());
        gate.set_limit(1);
        let mut noop = || {};
        assert!(gate.acquire(1, &[], &|| false, &mut noop));
        let cancel = Arc::new(AtomicBool::new(false));
        let (g, c) = (gate.clone(), cancel.clone());
        let waiting = std::thread::spawn(move || {
            let mut noop = || {};
            g.acquire(2, &[], &|| c.load(Ordering::SeqCst), &mut noop)
        });
        std::thread::sleep(Duration::from_millis(50));
        cancel.store(true, Ordering::SeqCst);
        assert!(!waiting.join().unwrap());
        assert_eq!(gate.active(), 1);
        gate.release(1);
        let mut noop = || {};
        assert!(gate.acquire(3, &[], &|| false, &mut noop), "tras liberar, el siguiente entra");
    }

    #[test]
    fn la_pausa_retiene_el_trabajo_hasta_reanudar_o_cancelar() {
        use std::sync::atomic::AtomicBool;
        let gate = Arc::new(PauseGate::default());
        let cancel = Arc::new(AtomicBool::new(false));
        gate.wait(&cancel);

        let run = |gate: Arc<PauseGate>, cancel: Arc<AtomicBool>| {
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                gate.wait(&cancel);
                tx.send(()).unwrap();
            });
            rx
        };

        gate.set(true);
        let done = run(gate.clone(), cancel.clone());
        assert!(done.recv_timeout(Duration::from_millis(300)).is_err(), "en pausa no avanza");
        gate.set(false);
        assert!(done.recv_timeout(Duration::from_secs(2)).is_ok(), "reanudar lo suelta");

        gate.set(true);
        let done = run(gate.clone(), cancel.clone());
        assert!(done.recv_timeout(Duration::from_millis(300)).is_err());
        cancel.store(true, Ordering::Relaxed);
        gate.wake();
        assert!(done.recv_timeout(Duration::from_secs(2)).is_ok(), "cancelar lo suelta aunque siga en pausa");
    }
}
