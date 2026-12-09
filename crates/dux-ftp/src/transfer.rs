//! Descarga y subida de ficheros y árboles: recuento previo, progreso, cancelación,
//! reanudación, temporal `.duxpart` con renombrado final y política de conflictos.
//!
//! Reanudación: un `.duxpart` a medias se continúa (REST al bajar, APPE al subir) solo si el
//! origen no ha cambiado. Dentro de una misma llamada se compara tamaño y fecha del origen
//! antes y después del corte. Entre llamadas, el parcial lleva como fecha de modificación la
//! del origen (al subir, puesta con MFMT; sin MFMT no se reanuda entre llamadas): si coincide
//! con la del origen actual y el parcial no es mayor que él, se continúa; si no, se empieza
//! de nuevo. Una cancelación borra el parcial; un corte de red lo conserva.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use dux_core::EntryKind;
use dux_core::entry::split_ext;
use dux_core::names::validate_component;
use dux_vfs::VfsError;

use crate::error::FtpError;
use crate::remote::{check_wire, join, remote_path, split};
use crate::session::Shared;
use crate::time::{system_ms, system_time};
use crate::vfs::FtpVfs;

const PART_SUFFIX: &str = ".duxpart";
const MAX_DEPTH: usize = 64;
const MAX_STEPS: usize = 1_000_000;
const CHUNK: usize = 64 * 1024;

/// Qué hacer cuando el destino ya existe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConflictPolicy {
    /// No tocar el destino.
    #[default]
    Skip,
    Overwrite,
    /// Sobrescribir solo si el destino es más antiguo que el origen (si falta alguna de las
    /// dos fechas, se omite).
    OverwriteIfOlder,
    /// Guardar el nuevo con otro nombre: `informe (2).pdf`.
    KeepBoth,
}

#[derive(Debug, Clone)]
pub struct TransferOptions {
    pub conflict: ConflictPolicy,
    /// Continuar un `.duxpart` de una transferencia anterior si el origen no ha cambiado.
    pub resume: bool,
    /// Poner al destino la fecha del origen cuando se puede.
    pub preserve_modified: bool,
    /// Reintentos por fichero tras un corte de red, reconectando y reanudando.
    pub retries: u32,
}

impl Default for TransferOptions {
    fn default() -> Self {
        TransferOptions { conflict: ConflictPolicy::Skip, resume: true, preserve_modified: true, retries: 2 }
    }
}

/// Resultado del recuento previo.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TransferTotals {
    pub files: u64,
    pub dirs: u64,
    pub bytes: u64,
}

/// Estado que recibe el callback de progreso.
#[derive(Debug, Clone, Copy)]
pub struct TransferProgress<'a> {
    pub files_total: u64,
    pub files_done: u64,
    pub bytes_total: u64,
    pub bytes_done: u64,
    /// Fichero de origen en curso.
    pub current: &'a Path,
    pub file_bytes: u64,
    pub file_size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferFailure {
    pub path: PathBuf,
    /// Código de error estable.
    pub code: String,
}

#[derive(Debug, Clone, Default)]
pub struct TransferSummary {
    pub totals: TransferTotals,
    pub files_transferred: u64,
    pub files_skipped: u64,
    pub files_resumed: u64,
    /// Bytes enviados o recibidos de verdad (sin contar lo ya presente en un parcial).
    pub bytes_transferred: u64,
    /// Enlaces simbólicos y ficheros especiales que no se copian (nunca se siguen enlaces).
    pub special_skipped: u64,
    /// Ficheros cuya fecha no se pudo conservar (por ejemplo, servidor sin MFMT).
    pub dates_not_preserved: u64,
    /// Elementos que fallaron; el resto de la operación siguió adelante.
    pub failed: Vec<TransferFailure>,
}

enum Step<S> {
    Dir { rel: Vec<String> },
    File { source: S, rel: Vec<String>, size: u64, modified_ms: Option<i64> },
}

struct Plan<S> {
    steps: Vec<Step<S>>,
    totals: TransferTotals,
    special_skipped: u64,
    failed: Vec<TransferFailure>,
}

impl<S> Plan<S> {
    fn new() -> Self {
        Plan { steps: Vec::new(), totals: TransferTotals::default(), special_skipped: 0, failed: Vec::new() }
    }

    fn push(&mut self, step: Step<S>) -> Result<(), FtpError> {
        if self.steps.len() >= MAX_STEPS {
            return Err(FtpError::io("too_many_entries"));
        }
        match &step {
            Step::Dir { .. } => self.totals.dirs += 1,
            Step::File { size, .. } => {
                self.totals.files += 1;
                self.totals.bytes += size;
            }
        }
        self.steps.push(step);
        Ok(())
    }

    fn fail(&mut self, path: PathBuf, error: &FtpError) {
        self.failed.push(TransferFailure { path, code: error.code() });
    }
}

/// Valida un nombre que viene del servidor antes de crear nada con él en el disco local. En
/// Windows se rechazan además los caracteres que cambiarían de unidad o abrirían un flujo
/// alternativo (`C:x`, `a:b`) y los que el sistema no admite.
fn local_name(name: &str) -> Result<(), FtpError> {
    validate_component(name).map_err(|e| VfsError::InvalidName(e.code()))?;
    if cfg!(windows) && (name.contains(['<', '>', ':', '"', '|', '?', '*']) || name.ends_with(['.', ' '])) {
        return Err(VfsError::InvalidName("name_reserved").into());
    }
    Ok(())
}

fn check_cancel(cancel: &AtomicBool) -> Result<(), FtpError> {
    if cancel.load(Ordering::Relaxed) { Err(FtpError::Cancelled) } else { Ok(()) }
}

/// Errores que detienen toda la operación; los demás se anotan y se sigue con el siguiente.
fn fatal(error: &FtpError) -> bool {
    !matches!(error, FtpError::Vfs(inner) if !matches!(inner, VfsError::Network(_)))
}

fn with_rel<T: AsRef<str>>(rel: &[T], extra: &str) -> Vec<String> {
    rel.iter().map(|r| r.as_ref().to_owned()).chain(std::iter::once(extra.to_owned())).collect()
}

fn plan_remote_dir(shared: &Arc<Shared>, dir: &str, rel: &[String], depth: usize, cancel: &AtomicBool, plan: &mut Plan<String>) -> Result<(), FtpError> {
    check_cancel(cancel)?;
    if depth > MAX_DEPTH {
        return Err(FtpError::io("too_deep"));
    }
    let mut children = shared.run(|session| session.list(dir))?;
    children.sort_by(|a, b| a.entry.display.cmp(&b.entry.display));
    for child in children {
        let name = child.entry.display;
        let path = join(dir, &name);
        if let Err(error) = local_name(&name) {
            plan.fail(PathBuf::from(&path), &error);
            continue;
        }
        let child_rel = with_rel(rel, &name);
        match child.entry.kind {
            EntryKind::File => plan.push(Step::File { source: path, rel: child_rel, size: child.entry.size, modified_ms: child.entry.modified_ms })?,
            EntryKind::Dir => {
                plan.push(Step::Dir { rel: child_rel.clone() })?;
                plan_remote_dir(shared, &path, &child_rel, depth + 1, cancel, plan)?;
            }
            _ => plan.special_skipped += 1,
        }
    }
    Ok(())
}

fn plan_download(shared: &Arc<Shared>, sources: &[PathBuf], cancel: &AtomicBool) -> Result<Plan<String>, FtpError> {
    let mut plan = Plan::new();
    for source in sources {
        check_cancel(cancel)?;
        let remote = remote_path(source)?;
        let Some((_, name)) = split(&remote) else { return Err(VfsError::InvalidName("no_name").into()) };
        if let Err(error) = local_name(name) {
            plan.fail(source.clone(), &error);
            continue;
        }
        let listed = match shared.run(|session| session.stat(&remote)) {
            Ok(listed) => listed,
            Err(error) if fatal(&error) => return Err(error),
            Err(error) => {
                plan.fail(source.clone(), &error);
                continue;
            }
        };
        let rel = vec![name.to_owned()];
        match listed.entry.kind {
            EntryKind::File => plan.push(Step::File { source: remote.clone(), rel, size: listed.entry.size, modified_ms: listed.entry.modified_ms })?,
            EntryKind::Dir => {
                plan.push(Step::Dir { rel: rel.clone() })?;
                plan_remote_dir(shared, &remote, &rel, 1, cancel, &mut plan)?;
            }
            _ => plan.special_skipped += 1,
        }
    }
    Ok(plan)
}

fn plan_local_dir(dir: &Path, rel: &[String], depth: usize, cancel: &AtomicBool, plan: &mut Plan<PathBuf>) -> Result<(), FtpError> {
    check_cancel(cancel)?;
    if depth > MAX_DEPTH {
        return Err(FtpError::io("too_deep"));
    }
    let mut names: Vec<OsString> = Vec::new();
    for item in fs::read_dir(dir)? {
        names.push(item?.file_name());
    }
    names.sort();
    for name in names {
        plan_local(&dir.join(&name), rel, depth, cancel, plan)?;
    }
    Ok(())
}

fn plan_local(path: &Path, rel: &[String], depth: usize, cancel: &AtomicBool, plan: &mut Plan<PathBuf>) -> Result<(), FtpError> {
    let name = match path.file_name().map(|n| n.to_str()) {
        Some(Some(name)) if check_wire(name).is_ok() => name,
        Some(Some(_)) => {
            plan.fail(path.to_owned(), &FtpError::Vfs(VfsError::InvalidName("line_break")));
            return Ok(());
        }
        Some(None) => {
            plan.fail(path.to_owned(), &FtpError::Vfs(VfsError::InvalidName("not_utf8")));
            return Ok(());
        }
        None => return Err(VfsError::InvalidName("no_name").into()),
    };
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) => {
            plan.fail(path.to_owned(), &error.into());
            return Ok(());
        }
    };
    let child_rel = with_rel(rel, name);
    if meta.is_file() {
        let modified_ms = meta.modified().ok().and_then(system_ms);
        plan.push(Step::File { source: path.to_owned(), rel: child_rel, size: meta.len(), modified_ms })?;
    } else if meta.is_dir() {
        plan.push(Step::Dir { rel: child_rel.clone() })?;
        if let Err(error) = plan_local_dir(path, &child_rel, depth + 1, cancel, plan) {
            if fatal(&error) || matches!(&error, FtpError::Vfs(VfsError::Io(code)) if code == "too_deep" || code == "too_many_entries") {
                return Err(error);
            }
            plan.fail(path.to_owned(), &error);
        }
    } else {
        plan.special_skipped += 1;
    }
    Ok(())
}

fn plan_upload(sources: &[PathBuf], cancel: &AtomicBool) -> Result<Plan<PathBuf>, FtpError> {
    let mut plan = Plan::new();
    for source in sources {
        check_cancel(cancel)?;
        plan_local(source, &[], 0, cancel, &mut plan)?;
    }
    Ok(plan)
}

/// Cuenta lo que descargaría `download` con esos orígenes (rutas del servidor).
pub fn count_download(vfs: &FtpVfs, sources: &[PathBuf], cancel: &AtomicBool) -> Result<TransferTotals, FtpError> {
    plan_download(&vfs.shared, sources, cancel).map(|plan| plan.totals)
}

/// Cuenta lo que subiría `upload` con esos orígenes (rutas locales). No sigue enlaces.
pub fn count_upload(sources: &[PathBuf], cancel: &AtomicBool) -> Result<TransferTotals, FtpError> {
    plan_upload(sources, cancel).map(|plan| plan.totals)
}

struct Tracker<'a> {
    summary: TransferSummary,
    files_done: u64,
    bytes_done: u64,
    callback: &'a mut dyn FnMut(&TransferProgress<'_>),
}

impl Tracker<'_> {
    /// Progreso dentro del fichero en curso.
    fn report(&mut self, current: &Path, file_bytes: u64, file_size: u64) {
        self.emit(current, self.bytes_done + file_bytes.min(file_size), file_bytes, file_size);
    }

    fn emit(&mut self, current: &Path, bytes_done: u64, file_bytes: u64, file_size: u64) {
        (self.callback)(&TransferProgress {
            files_total: self.summary.totals.files,
            files_done: self.files_done,
            bytes_total: self.summary.totals.bytes,
            bytes_done,
            current,
            file_bytes,
            file_size,
        });
    }

    /// Anota el resultado de un fichero. `Err` solo si el error detiene toda la operación.
    fn settle(&mut self, source: &Path, size: u64, outcome: Result<Outcome, FtpError>) -> Result<(), FtpError> {
        match outcome {
            Ok(Outcome::Skipped) => self.summary.files_skipped += 1,
            Ok(Outcome::Done { resumed, date_kept }) => {
                self.summary.files_transferred += 1;
                self.summary.files_resumed += u64::from(resumed);
                self.summary.dates_not_preserved += u64::from(!date_kept);
            }
            Err(error) if fatal(&error) => return Err(error),
            Err(error) => self.summary.failed.push(TransferFailure { path: source.to_owned(), code: error.code() }),
        }
        self.files_done += 1;
        self.bytes_done += size;
        self.emit(source, self.bytes_done, size, size);
        Ok(())
    }
}

enum Outcome {
    Skipped,
    Done { resumed: bool, date_kept: bool },
}

/// `true` si el destino es más antiguo que el origen, comparando con la precisión que dan las
/// fechas del servidor.
fn is_older(dest_ms: Option<i64>, source_ms: Option<i64>, resolution_ms: i64) -> bool {
    match (dest_ms, source_ms) {
        (Some(dest), Some(source)) => dest.div_euclid(resolution_ms) < source.div_euclid(resolution_ms),
        _ => false,
    }
}

fn numbered(name: &str, n: u32) -> String {
    match split_ext(name) {
        (stem, "") => format!("{stem} ({n})"),
        (stem, ext) => format!("{stem} ({n}).{ext}"),
    }
}

fn part_name(name: &str) -> String {
    format!("{name}{PART_SUFFIX}")
}

fn resolution(shared: &Shared) -> i64 {
    if shared.info().is_some_and(|info| info.mlsd) { 1000 } else { 60_000 }
}

/// Descarga ficheros y carpetas del servidor (`sources`, rutas absolutas remotas) dentro de la
/// carpeta local `dest_dir`, que debe existir. Cuenta primero, informa del progreso tras cada
/// bloque y consulta `cancel` con la misma frecuencia. Un fallo de un elemento se anota en el
/// resumen y se sigue; un fallo de red que no se recupera o una cancelación detienen todo.
pub fn download(
    vfs: &FtpVfs,
    sources: &[PathBuf],
    dest_dir: &Path,
    options: &TransferOptions,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(&TransferProgress<'_>),
) -> Result<TransferSummary, FtpError> {
    let shared = &vfs.shared;
    if !fs::metadata(dest_dir)?.is_dir() {
        return Err(VfsError::NotADirectory.into());
    }
    let plan = plan_download(shared, sources, cancel)?;
    let summary = TransferSummary { totals: plan.totals, special_skipped: plan.special_skipped, failed: plan.failed, ..Default::default() };
    let mut tracker = Tracker { summary, files_done: 0, bytes_done: 0, callback: progress };
    let mut blocked: Vec<Vec<String>> = Vec::new();
    for step in plan.steps {
        check_cancel(cancel)?;
        match step {
            Step::Dir { rel } => {
                if blocked.iter().any(|b| rel.starts_with(b)) {
                    continue;
                }
                let local = rel.iter().fold(dest_dir.to_owned(), |path, part| path.join(part));
                let made = match fs::symlink_metadata(&local) {
                    Ok(meta) if meta.is_dir() => Ok(()),
                    Ok(_) => Err(FtpError::Vfs(VfsError::NotADirectory)),
                    Err(e) if e.kind() == ErrorKind::NotFound => fs::create_dir(&local).map_err(FtpError::from),
                    Err(e) => Err(e.into()),
                };
                if let Err(error) = made {
                    tracker.summary.failed.push(TransferFailure { path: local, code: error.code() });
                    blocked.push(rel);
                }
            }
            Step::File { source, rel, size, modified_ms } => {
                let source_path = PathBuf::from(&source);
                let outcome = if blocked.iter().any(|b| rel.starts_with(b)) {
                    Err(FtpError::Vfs(VfsError::NotADirectory))
                } else {
                    let local = rel.iter().fold(dest_dir.to_owned(), |path, part| path.join(part));
                    download_file(shared, &source, &local, size, modified_ms, options, cancel, &mut tracker)
                };
                tracker.settle(&source_path, size, outcome)?;
            }
        }
    }
    Ok(tracker.summary)
}

fn sibling(path: &Path, name: &str) -> PathBuf {
    path.parent().map(|parent| parent.join(name)).unwrap_or_else(|| PathBuf::from(name))
}

/// Decide dónde escribir según la política. `None` es «omitir».
fn local_target(dest: &Path, source_ms: Option<i64>, policy: ConflictPolicy, resolution_ms: i64) -> Result<Option<PathBuf>, FtpError> {
    let meta = match fs::symlink_metadata(dest) {
        Ok(meta) => meta,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Some(dest.to_owned())),
        Err(e) => return Err(e.into()),
    };
    match policy {
        ConflictPolicy::Skip => Ok(None),
        ConflictPolicy::KeepBoth => {
            let name = dest.file_name().and_then(|n| n.to_str()).ok_or(VfsError::InvalidName("not_utf8"))?;
            (2..10_000u32)
                .map(|n| sibling(dest, &numbered(name, n)))
                .find(|candidate| fs::symlink_metadata(candidate).is_err())
                .map(Some)
                .ok_or_else(|| VfsError::AlreadyExists.into())
        }
        _ if meta.is_dir() => Err(VfsError::AlreadyExists.into()),
        ConflictPolicy::Overwrite => Ok(Some(dest.to_owned())),
        ConflictPolicy::OverwriteIfOlder => {
            let dest_ms = meta.modified().ok().and_then(system_ms);
            Ok(is_older(dest_ms, source_ms, resolution_ms).then(|| dest.to_owned()))
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn download_file(
    shared: &Arc<Shared>,
    remote: &str,
    dest: &Path,
    size: u64,
    listed_ms: Option<i64>,
    options: &TransferOptions,
    cancel: &AtomicBool,
    tracker: &mut Tracker<'_>,
) -> Result<Outcome, FtpError> {
    let exact_dates = shared.info().is_some_and(|info| !info.mlsd && info.mdtm);
    let modified_ms = if exact_dates { shared.run(|session| session.modified(remote)).ok().or(listed_ms) } else { listed_ms };
    let Some(dest) = local_target(dest, modified_ms, options.conflict, resolution(shared))? else {
        return Ok(Outcome::Skipped);
    };
    let name = dest.file_name().and_then(|n| n.to_str()).ok_or(VfsError::InvalidName("not_utf8"))?;
    let temp = sibling(&dest, &part_name(name));
    let mut offset = 0u64;
    match fs::symlink_metadata(&temp) {
        Ok(meta) if meta.is_file() => {
            let tagged = modified_ms.is_some() && meta.modified().ok().and_then(system_ms) == modified_ms;
            if options.resume && tagged && meta.len() <= size {
                offset = meta.len();
            }
        }
        Ok(meta) if meta.is_dir() => return Err(VfsError::AlreadyExists.into()),
        Ok(_) => fs::remove_file(&temp)?,
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let source_path = PathBuf::from(remote);
    let mut resumed = offset > 0;
    let mut attempts = 0;
    let file = loop {
        let mut file = if offset > 0 { fs::File::options().append(true).open(&temp)? } else { fs::File::create(&temp)? };
        let mut received = 0u64;
        let pumped = pump_download(shared, remote, offset, &mut file, cancel, &mut |bytes| {
            received = bytes;
            tracker.report(&source_path, offset + bytes, size);
        });
        tracker.summary.bytes_transferred += received;
        match pumped {
            Ok(()) => break file,
            Err(FtpError::Vfs(VfsError::Unsupported)) if offset > 0 => {
                offset = 0;
                resumed = false;
            }
            Err(error) if error.is_network() => {
                if let Some(ms) = modified_ms {
                    let _ = file.flush();
                    let _ = file.set_modified(system_time(ms));
                }
                drop(file);
                if attempts >= options.retries {
                    return Err(error);
                }
                attempts += 1;
                check_cancel(cancel)?;
                let now = shared.run(|session| session.stat(remote))?;
                let have = fs::metadata(&temp)?.len();
                let unchanged = now.entry.size == size && (now.entry.modified_ms == modified_ms || !exact_dates && now.entry.modified_ms == listed_ms);
                offset = if unchanged && have <= size { have } else { 0 };
                resumed |= offset > 0;
            }
            Err(error) => {
                drop(file);
                let _ = fs::remove_file(&temp);
                return Err(error);
            }
        }
    };
    file.sync_all()?;
    let mut date_kept = !options.preserve_modified;
    if options.preserve_modified && let Some(ms) = modified_ms {
        date_kept = file.set_modified(system_time(ms)).is_ok();
    }
    drop(file);
    let may_replace = matches!(options.conflict, ConflictPolicy::Overwrite | ConflictPolicy::OverwriteIfOlder);
    if !may_replace && fs::symlink_metadata(&dest).is_ok() {
        let _ = fs::remove_file(&temp);
        return Err(VfsError::AlreadyExists.into());
    }
    fs::rename(&temp, &dest)?;
    Ok(Outcome::Done { resumed, date_kept })
}

/// Baja `remote` desde `offset` añadiendo a `file`. Al cancelar aborta la transferencia con
/// ABOR y deja la sesión comprobada.
fn pump_download(
    shared: &Arc<Shared>,
    remote: &str,
    offset: u64,
    file: &mut fs::File,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64),
) -> Result<(), FtpError> {
    let (mut lease, mut transfer) = shared.begin(|session| session.retrieve(remote, offset))?;
    let mut buffer = vec![0u8; CHUNK];
    let mut received = 0u64;
    loop {
        if cancel.load(Ordering::Relaxed) {
            lease.abort(transfer);
            return Err(FtpError::Cancelled);
        }
        match transfer.read(&mut buffer) {
            Ok(0) => break,
            Err(e) if e.kind() == ErrorKind::UnexpectedEof => break,
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => {
                lease.discard(transfer);
                let code = if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) { "timeout" } else { "connection_lost" };
                return Err(FtpError::network(code));
            }
            Ok(read) => {
                if let Err(e) = file.write_all(&buffer[..read]) {
                    lease.abort(transfer);
                    return Err(e.into());
                }
                received += read as u64;
                progress(received);
            }
        }
    }
    lease.finish(transfer)
}

/// Tipo, tamaño y fecha de una entrada remota.
type RemoteEntry = (EntryKind, u64, Option<i64>);

/// Lo que se sabe de un directorio remoto de destino, por nombre.
type RemoteDir = HashMap<String, RemoteEntry>;

struct RemoteDirs {
    known: HashMap<String, RemoteDir>,
    case_sensitive: bool,
}

impl RemoteDirs {
    fn load(&mut self, shared: &Arc<Shared>, dir: &str) -> Result<(), FtpError> {
        if !self.known.contains_key(dir) {
            let listed = shared.run(|session| session.list(dir))?;
            let entries = listed.into_iter().map(|l| (l.entry.display, (l.entry.kind, l.entry.size, l.entry.modified_ms))).collect();
            self.known.insert(dir.to_owned(), entries);
        }
        Ok(())
    }

    fn find(&self, dir: &str, name: &str) -> Option<(String, RemoteEntry)> {
        let entries = self.known.get(dir)?;
        if let Some(found) = entries.get(name) {
            return Some((name.to_owned(), *found));
        }
        if self.case_sensitive {
            return None;
        }
        let lower = name.to_lowercase();
        entries.iter().find(|(existing, _)| existing.to_lowercase() == lower).map(|(existing, found)| (existing.clone(), *found))
    }
}

/// Sube ficheros y carpetas locales (`sources`) dentro de la carpeta remota `dest_dir`, que
/// debe existir. Mismo contrato de recuento, progreso, cancelación y errores que `download`.
/// Los enlaces simbólicos locales no se siguen ni se suben.
pub fn upload(
    vfs: &FtpVfs,
    sources: &[PathBuf],
    dest_dir: &Path,
    options: &TransferOptions,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(&TransferProgress<'_>),
) -> Result<TransferSummary, FtpError> {
    let shared = &vfs.shared;
    let base = remote_path(dest_dir)?;
    let plan = plan_upload(sources, cancel)?;
    let mut dirs = RemoteDirs { known: HashMap::new(), case_sensitive: !shared.info().is_some_and(|info| info.windows) };
    dirs.load(shared, &base)?;
    let summary = TransferSummary { totals: plan.totals, special_skipped: plan.special_skipped, failed: plan.failed, ..Default::default() };
    let mut tracker = Tracker { summary, files_done: 0, bytes_done: 0, callback: progress };
    let mut blocked: Vec<Vec<String>> = Vec::new();
    let remote_of = |rel: &[String]| rel.iter().fold(base.clone(), |path, part| join(&path, part));
    for step in plan.steps {
        check_cancel(cancel)?;
        match step {
            Step::Dir { rel } => {
                if blocked.iter().any(|b| rel.starts_with(b)) {
                    continue;
                }
                let (parent, target) = (remote_of(&rel[..rel.len() - 1]), remote_of(&rel));
                let name = &rel[rel.len() - 1];
                let made = upload_dir(shared, &mut dirs, &parent, name, &target);
                match made {
                    Ok(()) => {}
                    Err(error) if fatal(&error) => return Err(error),
                    Err(error) => {
                        tracker.summary.failed.push(TransferFailure { path: PathBuf::from(target), code: error.code() });
                        blocked.push(rel);
                    }
                }
            }
            Step::File { source, rel, size, modified_ms } => {
                let outcome = if blocked.iter().any(|b| rel.starts_with(b)) {
                    Err(FtpError::Vfs(VfsError::NotADirectory))
                } else {
                    let parent = remote_of(&rel[..rel.len() - 1]);
                    upload_file(shared, &mut dirs, &source, &parent, &rel[rel.len() - 1], size, modified_ms, options, cancel, &mut tracker)
                };
                tracker.settle(&source, size, outcome)?;
            }
        }
    }
    Ok(tracker.summary)
}

/// Asegura que existe el directorio remoto `target`, creándolo si hace falta.
fn upload_dir(shared: &Arc<Shared>, dirs: &mut RemoteDirs, parent: &str, name: &str, target: &str) -> Result<(), FtpError> {
    dirs.load(shared, parent)?;
    match dirs.find(parent, name) {
        Some((_, (EntryKind::Dir, ..))) => Ok(()),
        Some(_) => Err(VfsError::NotADirectory.into()),
        None => {
            shared.run(|session| session.make_dir(target))?;
            dirs.known.insert(target.to_owned(), RemoteDir::new());
            if let Some(entries) = dirs.known.get_mut(parent) {
                entries.insert(name.to_owned(), (EntryKind::Dir, 0, None));
            }
            Ok(())
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn upload_file(
    shared: &Arc<Shared>,
    dirs: &mut RemoteDirs,
    source: &Path,
    parent: &str,
    name: &str,
    size: u64,
    modified_ms: Option<i64>,
    options: &TransferOptions,
    cancel: &AtomicBool,
    tracker: &mut Tracker<'_>,
) -> Result<Outcome, FtpError> {
    dirs.load(shared, parent)?;
    let info = shared.info();
    let mfmt = info.as_ref().is_some_and(|i| i.mfmt);
    let mut final_name = name.to_owned();
    let mut replace = false;
    if let Some((existing, (kind, _, dest_ms))) = dirs.find(parent, name) {
        match options.conflict {
            ConflictPolicy::Skip => return Ok(Outcome::Skipped),
            ConflictPolicy::KeepBoth => {
                final_name = (2..10_000u32).map(|n| numbered(name, n)).find(|c| dirs.find(parent, c).is_none()).ok_or(VfsError::AlreadyExists)?;
            }
            _ if kind == EntryKind::Dir => return Err(VfsError::AlreadyExists.into()),
            ConflictPolicy::OverwriteIfOlder if !is_older(dest_ms, modified_ms, resolution(shared)) => return Ok(Outcome::Skipped),
            _ => {
                final_name = existing;
                replace = true;
            }
        }
    }
    let target = join(parent, &final_name);
    let temp_name = part_name(&final_name);
    let temp = join(parent, &temp_name);

    let mut offset = 0u64;
    if let Some((_, (kind, part_size, part_ms))) = dirs.find(parent, &temp_name) {
        if kind == EntryKind::Dir {
            return Err(VfsError::AlreadyExists.into());
        }
        let exact = info.as_ref().is_some_and(|i| i.mlsd);
        let tag = if exact { part_ms } else { shared.run(|session| session.modified(&temp)).ok() };
        let same_second = matches!((tag, modified_ms), (Some(a), Some(b)) if a.div_euclid(1000) == b.div_euclid(1000));
        if options.resume && mfmt && kind == EntryKind::File && same_second && part_size <= size {
            offset = part_size;
        }
    }

    let mut file = fs::File::open(source)?;
    let mut resumed = offset > 0;
    let mut attempts = 0;
    loop {
        file.seek(SeekFrom::Start(offset))?;
        let mut sent = 0u64;
        let pumped = pump_upload(shared, &temp, offset, &mut file, cancel, &mut |bytes| {
            sent = bytes;
            tracker.report(source, offset + bytes, size);
        });
        tracker.summary.bytes_transferred += sent;
        match pumped {
            Ok(()) => break,
            Err(FtpError::Cancelled) => {
                let _ = shared.run(|session| session.remove_file(&temp));
                return Err(FtpError::Cancelled);
            }
            Err(error) if error.is_network() => {
                if mfmt && let Some(ms) = modified_ms {
                    let _ = shared.run(|session| session.set_modified(&temp, ms));
                }
                if attempts >= options.retries {
                    return Err(error);
                }
                attempts += 1;
                check_cancel(cancel)?;
                let meta = file.metadata()?;
                if meta.len() != size || meta.modified().ok().and_then(system_ms) != modified_ms {
                    return Err(FtpError::io("source_changed"));
                }
                let stored = shared.run(|session| if session.info.size { session.size(&temp) } else { session.stat(&temp).map(|l| l.entry.size) });
                offset = match stored {
                    Ok(stored) if stored <= size => stored,
                    Ok(_) => 0,
                    Err(e) if e.is_not_found() => 0,
                    Err(e) => return Err(e),
                };
                resumed |= offset > 0;
            }
            Err(error) => {
                let _ = shared.run(|session| session.remove_file(&temp));
                return Err(error);
            }
        }
    }
    shared.run(|session| session.rename(&temp, &target, replace))?;
    let mut date_kept = !options.preserve_modified;
    if options.preserve_modified && mfmt && let Some(ms) = modified_ms {
        date_kept = shared.run(|session| session.set_modified(&target, ms)).is_ok();
    }
    if let Some(entries) = dirs.known.get_mut(parent) {
        entries.remove(&temp_name);
        entries.insert(final_name, (EntryKind::File, size, if date_kept { modified_ms } else { None }));
    }
    Ok(Outcome::Done { resumed, date_kept })
}

/// Sube `file` (ya colocado en `offset`) a `temp`: STOR desde cero o APPE para continuar.
fn pump_upload(
    shared: &Arc<Shared>,
    temp: &str,
    offset: u64,
    file: &mut fs::File,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64),
) -> Result<(), FtpError> {
    let (mut lease, mut transfer) = shared.begin(|session| session.store(temp, offset > 0))?;
    let mut buffer = vec![0u8; CHUNK];
    let mut sent = 0u64;
    loop {
        if cancel.load(Ordering::Relaxed) {
            lease.abort(transfer);
            return Err(FtpError::Cancelled);
        }
        let read = match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => {
                lease.abort(transfer);
                return Err(e.into());
            }
        };
        if let Err(e) = transfer.write_all(&buffer[..read]) {
            lease.discard(transfer);
            let code = if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) { "timeout" } else { "connection_lost" };
            return Err(FtpError::network(code));
        }
        sent += read as u64;
        progress(sent);
    }
    if transfer.flush().is_err() {
        lease.discard(transfer);
        return Err(FtpError::network("connection_lost"));
    }
    lease.finish(transfer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conservar_ambos_numera_antes_de_la_extension() {
        assert_eq!(numbered("informe.pdf", 2), "informe (2).pdf");
        assert_eq!(numbered("a.tar.gz", 3), "a.tar (3).gz");
        assert_eq!(numbered("LEEME", 2), "LEEME (2)");
        assert_eq!(numbered(".bashrc", 2), ".bashrc (2)");
    }

    #[test]
    fn mas_antiguo_se_decide_con_la_precision_de_las_fechas() {
        assert!(is_older(Some(10_000), Some(11_000), 1000));
        assert!(!is_older(Some(10_000), Some(10_999), 1000), "misma fecha a precisión de segundo");
        assert!(!is_older(Some(11_000), Some(10_000), 1000));
        assert!(!is_older(Some(60_000), Some(119_000), 60_000), "mismo minuto");
        assert!(is_older(Some(60_000), Some(120_000), 60_000));
        assert!(!is_older(None, Some(1), 1000));
        assert!(!is_older(Some(1), None, 1000));
    }

    #[test]
    fn contar_una_subida_no_sigue_enlaces() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("arbol/sub")).unwrap();
        fs::write(dir.path().join("arbol/a.txt"), b"12345").unwrap();
        fs::write(dir.path().join("arbol/sub/b.txt"), b"123").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("/etc", dir.path().join("arbol/enlace")).unwrap();
        let cancel = AtomicBool::new(false);
        let totals = count_upload(&[dir.path().join("arbol")], &cancel).unwrap();
        assert_eq!(totals, TransferTotals { files: 2, dirs: 2, bytes: 8 });
        cancel.store(true, Ordering::Relaxed);
        assert_eq!(count_upload(&[dir.path().join("arbol")], &cancel).unwrap_err().code(), "cancelled");
    }
}
