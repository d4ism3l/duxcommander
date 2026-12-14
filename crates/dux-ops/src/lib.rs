//! Motor de operaciones de ficheros: copiar, mover y borrar con progreso, pausa y cancelación.
//!
//! Reglas de seguridad: nunca se siguen enlaces simbólicos al recorrer (un enlace se copia como
//! enlace y se borra como enlace); un fichero se escribe en un temporal `.duxpart` y solo al
//! terminar se renombra a su nombre final, así una copia cortada no deja un fichero a medias con
//! el nombre bueno; nada se sobrescribe salvo que la política de conflictos lo diga.
//!
//! `run` ejecuta un trabajo con las opciones por defecto. `run_with` añade las de `Options`:
//! diario para reanudar tras un corte (`pending_jobs`, `resume`, `discard`), verificación con
//! BLAKE3, límite de velocidad, pregunta por conflicto, `fsync` y copia dispersa; y devuelve un
//! `UndoRecord` con el que `undo` deshace el trabajo y lo vuelve a hacer.

mod control;
mod copy;
mod journal;
mod options;
mod paths;
mod small;
mod undo;

use std::fs;
use std::path::{Path, PathBuf};

use control::Halt;
use journal::Rec;
use options::{FaultState, Limiter};
use undo::UndoLog;

pub use control::Control;
pub use journal::{JOURNAL_EXTENSION, JOURNAL_VERSION, PendingJob, discard, pending_jobs};
pub use options::{ConflictAnswer, ConflictInfo, DEFAULT_CHECKPOINT, Decision, Fault, ItemEnd, ItemResult, ItemTotals, Options};
pub use paths::Stamp;
pub use undo::{MAX_UNDO_OPS, UNDO_VERSION, UndoKind, UndoOp, UndoRecord, create_dir_with_undo, rename_with_undo, undo};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Conflict {
    Skip,
    Overwrite,
    OverwriteOlder,
    KeepBoth,
    /// Preguntar en cada conflicto a `Options::on_conflict`. Sin ese callback, omite.
    Ask,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Job {
    Copy { sources: Vec<PathBuf>, dest_dir: PathBuf, conflict: Conflict },
    Move { sources: Vec<PathBuf>, dest_dir: PathBuf, conflict: Conflict },
    Delete { sources: Vec<PathBuf>, to_trash: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Scanning,
    Running,
    Done,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemError {
    pub path: String,
    pub code: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Progress {
    pub phase: Phase,
    pub files_total: u64,
    pub files_done: u64,
    pub bytes_total: u64,
    pub bytes_done: u64,
    pub current: String,
    /// Bytes copiados y tamaño del fichero en curso (0 y 0 si no es un fichero).
    pub current_done: u64,
    pub current_total: u64,
    pub skipped: u64,
    pub errors: Vec<ItemError>,
    /// Errores que no caben en `errors` (se guardan los primeros `MAX_ERRORS`).
    pub errors_dropped: u64,
    /// Índice en `sources` del elemento de primer nivel en curso (copiar y mover).
    pub item: Option<u32>,
}

pub const MAX_ERRORS: usize = 200;

impl Default for Progress {
    fn default() -> Self {
        Self {
            phase: Phase::Scanning,
            files_total: 0,
            files_done: 0,
            bytes_total: 0,
            bytes_done: 0,
            current: String::new(),
            current_done: 0,
            current_total: 0,
            skipped: 0,
            errors: Vec::new(),
            errors_dropped: 0,
            item: None,
        }
    }
}

/// Resultado de `run_with`, `resume` y `undo`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub progress: Progress,
    /// Lo necesario para deshacer lo que el trabajo hizo de verdad (también si se canceló a
    /// medias). `None` si no hizo nada. Tras `undo`, es el registro para rehacer.
    pub undo: Option<UndoRecord>,
    /// Diario que queda en disco porque el trabajo se abortó sin terminar.
    pub journal: Option<PathBuf>,
    /// El trabajo lo cortó un fallo inyectado (`Options::fault`); `progress.phase` es `Cancelled`.
    pub aborted: bool,
    /// Bytes que no hubo que volver a copiar porque se continuó un temporal a medias.
    pub reused_bytes: u64,
}

type AskFn<'a> = dyn FnMut(&ConflictInfo) -> ConflictAnswer + 'a;
type NextFn<'a> = dyn FnMut() -> Option<usize> + 'a;
type ItemFn<'a> = dyn FnMut(&ItemEnd) + 'a;

pub(crate) struct Ctx<'a> {
    pub progress: Progress,
    pub control: &'a Control,
    pub report: &'a mut dyn FnMut(&Progress),
    pub ask: Option<Box<AskFn<'a>>>,
    pub sticky: Option<Decision>,
    pub verify: bool,
    pub preserve: bool,
    pub sync: bool,
    pub sparse: bool,
    pub checkpoint: u64,
    pub limiter: Option<Limiter>,
    pub fault: FaultState,
    pub journal: Option<journal::Writer>,
    pub resume: Option<journal::ResumeState>,
    pub undo: UndoLog,
    /// Se está moviendo por copia: lo copiado se anota como movido.
    pub moving: bool,
    pub reused_bytes: u64,
    pub next_item: Option<Box<NextFn<'a>>>,
    pub on_item: Option<Box<ItemFn<'a>>>,
    pub planned: Option<Vec<ItemTotals>>,
    pub small_threads: usize,
    /// Búfer de copia que se reutiliza de un fichero a otro.
    pub buf: Vec<u8>,
}

/// Marca de lo que llevaba el trabajo al empezar un elemento, para saber cómo acabó.
pub(crate) struct ItemMark {
    index: usize,
    errors: u64,
    skipped: u64,
    bytes: u64,
}

impl<'a> Ctx<'a> {
    pub fn new<'o: 'a>(options: Options<'o>, control: &'a Control, report: &'a mut dyn FnMut(&Progress)) -> Self {
        Self {
            progress: Progress::default(),
            control,
            report,
            ask: options.on_conflict.map(|callback| Box::new(callback) as Box<AskFn<'a>>),
            sticky: None,
            verify: options.verify,
            preserve: options.preserve_attributes,
            sync: options.sync.unwrap_or(false),
            sparse: options.sparse,
            checkpoint: options.checkpoint_bytes.max(1),
            limiter: Limiter::new(options.rate_limit),
            fault: FaultState::new(options.fault),
            journal: None,
            resume: None,
            undo: UndoLog::default(),
            moving: false,
            reused_bytes: 0,
            next_item: options.next_item.map(|f| Box::new(f) as Box<NextFn<'a>>),
            on_item: options.on_item.map(|f| Box::new(f) as Box<ItemFn<'a>>),
            planned: options.planned,
            small_threads: options.small_threads.max(1),
            buf: Vec::new(),
        }
    }

    /// Hilos para los ficheros pequeños: uno si algo exige ir de uno en uno.
    pub fn small_threads(&self) -> usize {
        if self.verify || self.limiter.is_some() || self.sparse || !self.fault.idle() { 1 } else { self.small_threads }
    }

    /// Siguiente elemento de primer nivel: el que diga `next_item` o, sin él, el siguiente en
    /// orden. Nunca devuelve dos veces el mismo ni uno fuera de rango.
    pub fn next_index(&mut self, cursor: &mut usize, seen: &mut [bool]) -> Option<usize> {
        let mut misses = 0;
        loop {
            let index = match self.next_item.as_mut() {
                Some(next) => next()?,
                None => {
                    *cursor += 1;
                    *cursor - 1
                }
            };
            if index < seen.len() && !seen[index] {
                seen[index] = true;
                return Some(index);
            }
            if self.next_item.is_none() || misses > seen.len() {
                return None;
            }
            misses += 1;
        }
    }

    pub fn begin_item(&mut self, index: usize) -> ItemMark {
        self.progress.item = u32::try_from(index).ok();
        ItemMark { index, errors: self.error_count(), skipped: self.progress.skipped, bytes: self.progress.bytes_done }
    }

    /// Avisa de cómo terminó el elemento comparando con lo que había al empezarlo.
    pub fn end_item(&mut self, mark: ItemMark, halted: bool) {
        let result = if halted {
            ItemResult::Cancelled
        } else if self.error_count() > mark.errors {
            let code = self.progress.errors.get(usize::try_from(mark.errors).unwrap_or(usize::MAX)).map_or_else(|| "failed".to_owned(), |e| e.code.clone());
            ItemResult::Failed(code)
        } else if self.progress.skipped > mark.skipped {
            ItemResult::Skipped
        } else {
            ItemResult::Done
        };
        let end = ItemEnd { index: mark.index, result, bytes: self.progress.bytes_done.saturating_sub(mark.bytes) };
        self.progress.item = None;
        if let Some(on_item) = self.on_item.as_mut() {
            on_item(&end);
        }
    }

    fn error_count(&self) -> u64 {
        self.progress.errors.len() as u64 + self.progress.errors_dropped
    }

    pub fn emit(&mut self) {
        (self.report)(&self.progress);
    }

    pub fn fail(&mut self, path: &Path, code: impl Into<String>) {
        if self.progress.errors.len() < MAX_ERRORS {
            self.progress.errors.push(ItemError { path: path.to_string_lossy().into_owned(), code: code.into() });
        } else {
            self.progress.errors_dropped += 1;
        }
    }

    pub fn fail_io(&mut self, path: &Path, e: &std::io::Error) {
        self.fail(path, io_code(e));
    }

    /// Anota en el diario. Si no se puede escribir, el trabajo sigue sin diario y lo avisa una
    /// vez con `journal_failed`.
    pub fn log(&mut self, rec: Rec) {
        let Some(journal) = self.journal.as_mut() else { return };
        if journal.append(&rec).is_err() {
            let path = journal.path.clone();
            self.journal = None;
            self.fail(&path, "journal_failed");
        }
    }

    pub fn record_copy(&mut self, src: &Path, dst: &Path, stamp: Stamp, overwrote: bool) {
        let op = if self.moving {
            UndoOp::Moved { from: src.to_path_buf(), to: dst.to_path_buf(), stamp: Some(stamp), overwrote }
        } else {
            UndoOp::Copied { src: src.to_path_buf(), dst: dst.to_path_buf(), stamp, overwrote }
        };
        self.undo.push(op);
    }
}

/// Cuenta ficheros y bytes de cada origen de un trabajo sin seguir enlaces, como hace el trabajo
/// antes de copiar. Devuelve `None` si se cancela.
pub fn plan(job: &Job, control: &Control) -> Option<Vec<ItemTotals>> {
    let sources = match job {
        Job::Copy { sources, .. } | Job::Move { sources, .. } | Job::Delete { sources, .. } => sources,
    };
    let mut out = Vec::with_capacity(sources.len());
    for src in sources {
        let mut totals = ItemTotals::default();
        let mut stack = vec![src.clone()];
        while let Some(path) = stack.pop() {
            if control.is_cancelled() {
                return None;
            }
            let Ok(meta) = fs::symlink_metadata(&path) else { continue };
            if meta.is_dir() {
                if let Ok(children) = fs::read_dir(&path) {
                    stack.extend(children.flatten().map(|c| c.path()));
                }
            } else {
                totals.files += 1;
                if meta.is_file() {
                    totals.bytes += meta.len();
                }
            }
        }
        out.push(totals);
    }
    Some(out)
}

pub(crate) fn io_code(e: &std::io::Error) -> String {
    use std::io::ErrorKind::*;
    match e.kind() {
        NotFound => "not_found".into(),
        PermissionDenied => "permission_denied".into(),
        AlreadyExists => "already_exists".into(),
        StorageFull => "storage_full".into(),
        ReadOnlyFilesystem => "read_only".into(),
        DirectoryNotEmpty => "not_empty".into(),
        other => format!("io:{other}"),
    }
}

/// Ejecuta un trabajo hasta el final o hasta que se cancele. Los fallos de un elemento se
/// anotan en `Progress::errors` y el trabajo sigue con el resto.
pub fn run(job: Job, control: &Control, report: &mut dyn FnMut(&Progress)) -> Progress {
    run_with(job, Options::default(), control, report).progress
}

/// Como `run`, con opciones, y devolviendo además el registro para deshacer.
///
/// Con `Options::journal_dir` el trabajo escribe un diario que se borra al terminar o al
/// cancelar; si el proceso muere antes, el diario queda y `pending_jobs` lo lista. Si el diario
/// no se puede crear, el trabajo no empieza y el resultado lleva el error `journal_failed`.
pub fn run_with(job: Job, options: Options<'_>, control: &Control, report: &mut dyn FnMut(&Progress)) -> Outcome {
    execute(job, options, control, report, None)
}

/// Reanuda el trabajo que describe un diario dejado por `run_with`. Lo ya copiado se salta si
/// origen y destino conservan el tamaño y la fecha anotados; un fichero grande a medias se
/// continúa desde su temporal solo si el origen no ha cambiado, y si cambió se copia entero.
///
/// El trabajo que se ejecuta es el que dice el diario (`PendingJob::job`), que es un fichero y
/// por tanto un dato no confiable: quien llama debe habérselo enseñado al usuario. Las opciones
/// son las de esta llamada (`journal_dir` se ignora: se sigue en el mismo diario).
///
/// Errores: `not_found`, `journal_invalid`, `journal_version`, `journal_too_large`,
/// `journal_busy` (lo tiene un trabajo en marcha).
pub fn resume(journal: &Path, options: Options<'_>, control: &Control, report: &mut dyn FnMut(&Progress)) -> Result<Outcome, String> {
    let file = journal::open_locked(journal)?;
    let loaded = journal::load(&file)?;
    let sync = options.sync.unwrap_or(true);
    let writer = journal::Writer::reopen(file, journal, loaded.valid_len, sync)?;
    Ok(execute(loaded.job, options, control, report, Some((writer, loaded.state))))
}

fn execute(job: Job, options: Options<'_>, control: &Control, report: &mut dyn FnMut(&Progress), resumed: Option<(journal::Writer, journal::ResumeState)>) -> Outcome {
    let journal_dir = options.journal_dir.clone();
    let sync = options.sync.unwrap_or(resumed.is_some() || journal_dir.is_some());
    let mut ctx = Ctx::new(options, control, report);
    ctx.sync = sync;
    ctx.emit();
    match resumed {
        Some((writer, state)) => {
            ctx.journal = Some(writer);
            ctx.resume = Some(state);
        }
        None => {
            if let Some(dir) = journal_dir {
                match journal::Writer::create(&dir, &job, sync) {
                    Ok(writer) => ctx.journal = Some(writer),
                    Err(_) => {
                        ctx.fail(&dir, "journal_failed");
                        ctx.progress.phase = Phase::Done;
                        ctx.emit();
                        return Outcome { progress: ctx.progress, undo: None, journal: None, aborted: false, reused_bytes: 0 };
                    }
                }
            }
        }
    }
    let kind = match &job {
        Job::Copy { .. } => UndoKind::Copy,
        Job::Move { .. } => UndoKind::Move,
        Job::Delete { .. } => UndoKind::Delete,
    };
    let outcome = match job {
        Job::Copy { sources, dest_dir, conflict } => copy::copy_all(&mut ctx, &sources, &dest_dir, conflict),
        Job::Move { sources, dest_dir, conflict } => copy::move_all(&mut ctx, &sources, &dest_dir, conflict),
        Job::Delete { sources, to_trash } => delete_all(&mut ctx, &sources, to_trash),
    };
    let aborted = outcome == Err(Halt::Aborted);
    let journal = match ctx.journal.take() {
        Some(writer) if aborted => Some(writer.path.clone()),
        Some(writer) => {
            writer.finish();
            None
        }
        None => None,
    };
    ctx.progress.phase = if outcome.is_err() { Phase::Cancelled } else { Phase::Done };
    ctx.progress.current.clear();
    ctx.emit();
    let undo = ctx.undo.into_record(kind);
    Outcome { progress: ctx.progress, undo, journal, aborted, reused_bytes: ctx.reused_bytes }
}

fn delete_all(ctx: &mut Ctx<'_>, sources: &[PathBuf], to_trash: bool) -> Result<(), Halt> {
    ctx.progress.phase = Phase::Running;
    ctx.progress.files_total = sources.len() as u64;
    for path in sources {
        ctx.control.check()?;
        ctx.progress.current = path.to_string_lossy().into_owned();
        ctx.emit();
        let link = if to_trash && LINKS_BYPASS_TRASH { fs::symlink_metadata(path).ok().filter(|m| m.file_type().is_symlink()).and_then(|_| fs::read_link(path).ok()) } else { None };
        let op = match (&link, to_trash) {
            (Some(target), _) => UndoOp::LinkRemoved { path: path.clone(), target: target.clone() },
            (None, true) => UndoOp::Trashed { path: path.clone() },
            (None, false) => UndoOp::Deleted { path: path.clone() },
        };
        let gone_before = ctx.resume.as_ref().is_some_and(|r| r.deleting.contains(path)) && fs::symlink_metadata(path).is_err();
        if gone_before {
            ctx.undo.push(op);
            ctx.progress.files_done += 1;
            continue;
        }
        ctx.log(Rec::Deleting { src: path.clone() });
        let result = if to_trash && link.is_none() { trash::delete(path).map_err(|e| trash_code(&e)) } else { remove_path(path).map_err(|e| io_code(&e)) };
        match result {
            Ok(()) => ctx.undo.push(op),
            Err(code) => ctx.fail(path, code),
        }
        ctx.progress.files_done += 1;
        ctx.fault.item_done()?;
    }
    Ok(())
}

/// En la papelera de freedesktop, `trash` 5.4 entra en un bucle sin fin con un enlace a una
/// carpeta en otro dispositivo (sigue el enlace al copiar y toma el fallo por un nombre ocupado).
/// Ahí los enlaces no pasan por la papelera: se quitan y deshacer los vuelve a crear.
const LINKS_BYPASS_TRASH: bool = cfg!(all(unix, not(target_os = "macos"), not(target_os = "ios"), not(target_os = "android")));

pub(crate) fn trash_code(e: &trash::Error) -> String {
    match e {
        trash::Error::CouldNotAccess { .. } => "permission_denied".into(),
        _ => "trash_failed".into(),
    }
}

/// Borra sin seguir enlaces: un enlace a una carpeta se quita como enlace, no su contenido.
pub(crate) fn remove_path(path: &Path) -> std::io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if meta.is_dir() { fs::remove_dir_all(path) } else { fs::remove_file(path) }
}

/// Cambia el nombre de `path` dentro de su carpeta. No pisa nada que ya exista.
pub fn rename_in_place(path: &Path, new_name: &str) -> Result<PathBuf, String> {
    let dir = path.parent().ok_or("not_found")?;
    let target = dir.join(new_name);
    if target == path {
        return Ok(target);
    }
    if fs::symlink_metadata(&target).is_ok() && !same_file_ignoring_case(path, &target) {
        return Err("already_exists".into());
    }
    fs::rename(path, &target).map_err(|e| io_code(&e))?;
    Ok(target)
}

/// En sistemas de ficheros que no distinguen mayúsculas, `a.txt` → `A.TXT` «ya existe» pero es
/// el mismo fichero y el cambio de nombre debe permitirse.
pub(crate) fn same_file_ignoring_case(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_journal;
#[cfg(test)]
mod tests_options;
#[cfg(test)]
mod tests_undo;
#[cfg(test)]
mod tests_items;
#[cfg(test)]
mod tests_small;
