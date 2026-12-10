//! Transferencias entre dos `Vfs` (bajar, subir o copiar entre remotos) con progreso total,
//! cancelación, reanudación y política de conflictos.
//!
//! Un fichero se escribe en `<destino>.duxpart` y solo al terminar se renombra a su nombre
//! final. Junto al parcial se guarda `<destino>.duxpart.meta` con el tamaño y la fecha del
//! origen (solo para ficheros de `RESUME_MIN_BYTES` o más): si una transferencia se corta (error de red, cierre), la siguiente continúa el
//! parcial solo cuando el origen sigue teniendo ese mismo tamaño y fecha; si no, empieza de
//! cero. Una cancelación del usuario borra el parcial: no deja restos.
//!
//! Antes de copiar un árbol se recorre entero para contar ficheros y bytes, de modo que el
//! progreso pueda dar el total, la velocidad y el tiempo restante. Los enlaces simbólicos y los
//! ficheros especiales no se siguen ni se copian: se cuentan en `links_skipped`. Los nombres
//! que llegan de un listado remoto se validan antes de usarlos para componer una ruta.

use std::ffi::OsStr;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use dux_core::EntryKind;
use dux_vfs::{LocalVfs, Vfs, VfsError, WriteOptions};

use crate::sftp::join_remote;

pub const PART_SUFFIX: &str = ".duxpart";
pub const META_SUFFIX: &str = ".duxpart.meta";
pub const MAX_ERRORS: usize = 200;
pub const MAX_DEPTH: usize = 64;
pub const MAX_ENTRIES: u64 = 1_000_000;

const BUFFER_BYTES: usize = 64 * 1024;
const PROGRESS_EVERY: Duration = Duration::from_millis(100);
const PROGRESS_BYTES: u64 = 2 * 1024 * 1024;
const META_MAX_BYTES: u64 = 128;
const KEEP_BOTH_TRIES: u32 = 10_000;
/// Por debajo de este tamaño no compensa reanudar: se ahorran las idas y vueltas del `.meta`.
pub const RESUME_MIN_BYTES: u64 = 256 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConflictPolicy {
    /// Dejar el destino como está.
    #[default]
    Skip,
    Overwrite,
    /// Sobrescribir solo si el destino es más antiguo que el origen.
    OverwriteOlder,
    /// Conservar ambos: el nuevo se guarda como `nombre (2).ext`.
    KeepBoth,
    /// Preguntar en cada conflicto con la función que recibe [`transfer_asking`].
    Ask,
}

/// Un fichero que ya existe en el destino, para preguntar qué hacer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConflictQuestion {
    pub src: PathBuf,
    pub dst: PathBuf,
    pub src_size: u64,
    pub dst_size: u64,
    pub src_modified_ms: Option<i64>,
    pub dst_modified_ms: Option<i64>,
}

/// Respuesta a un conflicto.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictChoice {
    Skip,
    Overwrite,
    KeepBoth,
    /// Parar la transferencia como si se hubiera cancelado.
    Cancel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransferOptions {
    pub conflict: ConflictPolicy,
    /// Continuar un parcial `.duxpart` si el origen no ha cambiado.
    pub resume: bool,
    /// Poner al destino la fecha de modificación del origen.
    pub preserve_mtime: bool,
}

impl Default for TransferOptions {
    fn default() -> Self {
        TransferOptions { conflict: ConflictPolicy::Skip, resume: true, preserve_mtime: true }
    }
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

/// Recuento de un árbol antes de copiarlo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TreeCount {
    pub files: u64,
    pub dirs: u64,
    pub bytes: u64,
    /// Enlaces simbólicos y ficheros especiales, que no se copian.
    pub links_skipped: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferProgress {
    pub phase: Phase,
    pub files_total: u64,
    pub files_done: u64,
    pub bytes_total: u64,
    /// Bytes ya resueltos del total: copiados, reanudados u omitidos.
    pub bytes_done: u64,
    /// Fichero en curso (ruta de origen).
    pub current: String,
    pub current_done: u64,
    pub current_total: u64,
    pub skipped: u64,
    pub links_skipped: u64,
    /// Bytes que no hubo que volver a transferir por reanudar parciales.
    pub resumed_bytes: u64,
    /// Velocidad media de esta ejecución, en bytes por segundo.
    pub bytes_per_sec: u64,
    /// Segundos que faltan a la velocidad actual; `None` mientras no se pueda estimar.
    pub eta_secs: Option<u64>,
    pub errors: Vec<ItemError>,
    /// Errores que no caben en `errors`.
    pub errors_dropped: u64,
}

/// Resultado final: el último estado del progreso.
pub type TransferSummary = TransferProgress;

#[derive(Debug, Clone)]
enum PlanKind {
    Dir,
    File { size: u64, modified_ms: Option<i64> },
}

#[derive(Debug, Clone)]
struct PlanItem {
    src: PathBuf,
    dst: PathBuf,
    kind: PlanKind,
}

fn join(vfs: &dyn Vfs, dir: &Path, name: &OsStr) -> PathBuf {
    if vfs.capabilities().remote { join_remote(dir, name) } else { dir.join(name) }
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut text = path.as_os_str().to_os_string();
    text.push(suffix);
    PathBuf::from(text)
}

/// Un nombre recibido de un listado solo vale como componente si no puede salirse de su carpeta.
fn safe_component(name: &OsStr) -> bool {
    let text = name.to_string_lossy();
    let escapes = text.is_empty() || text == "." || text == ".." || text.contains('/') || text.contains('\0');
    let windows_unsafe = cfg!(windows) && (text.contains('\\') || text.contains(':'));
    !escapes && !windows_unsafe
}

fn cancelled(cancel: &AtomicBool) -> bool {
    cancel.load(Ordering::Relaxed)
}

fn is_network(error: &VfsError) -> bool {
    matches!(error, VfsError::Network(_))
}

struct Scan<'a> {
    src: &'a dyn Vfs,
    dst: &'a dyn Vfs,
    cancel: &'a AtomicBool,
    plan: Vec<PlanItem>,
    count: TreeCount,
    errors: Vec<ItemError>,
}

/// Motivo por el que se abandona un recorrido o una copia.
enum Stop {
    Cancelled,
    Failed(VfsError),
}

impl From<VfsError> for Stop {
    fn from(error: VfsError) -> Self {
        Stop::Failed(error)
    }
}

impl Scan<'_> {
    fn visit(&mut self, src: &Path, dst: &Path, kind: EntryKind, size: u64, modified_ms: Option<i64>, depth: usize) -> Result<(), Stop> {
        if cancelled(self.cancel) {
            return Err(Stop::Cancelled);
        }
        if self.count.files + self.count.dirs + self.count.links_skipped >= MAX_ENTRIES {
            return Err(Stop::Failed(VfsError::Io("too_many_entries".into())));
        }
        match kind {
            EntryKind::Symlink | EntryKind::Other => self.count.links_skipped += 1,
            EntryKind::File => {
                self.count.files += 1;
                self.count.bytes += size;
                self.plan.push(PlanItem { src: src.to_path_buf(), dst: dst.to_path_buf(), kind: PlanKind::File { size, modified_ms } });
            }
            EntryKind::Dir => {
                if depth >= MAX_DEPTH {
                    return Err(Stop::Failed(VfsError::Io("too_deep".into())));
                }
                self.count.dirs += 1;
                self.plan.push(PlanItem { src: src.to_path_buf(), dst: dst.to_path_buf(), kind: PlanKind::Dir });
                let mut children = self.src.list(src)?;
                children.sort_by(|a, b| a.name.cmp(&b.name));
                for child in children {
                    if !safe_component(&child.name) {
                        self.errors.push(ItemError { path: join(self.src, src, OsStr::new(&child.display)).to_string_lossy().into_owned(), code: "invalid_name".into() });
                        continue;
                    }
                    let child_src = join(self.src, src, &child.name);
                    let child_dst = join(self.dst, dst, &child.name);
                    self.visit(&child_src, &child_dst, child.kind, child.size, child.modified_ms, depth + 1)?;
                }
            }
        }
        Ok(())
    }
}

/// Cuenta los ficheros, carpetas y bytes de un árbol sin seguir enlaces. Un fallo al listar
/// cualquier carpeta es un error: nunca se da un recuento parcial por bueno.
pub fn count_tree(vfs: &dyn Vfs, path: &Path, cancel: &AtomicBool) -> Result<TreeCount, VfsError> {
    let root = vfs.stat(path)?;
    let mut scan = Scan { src: vfs, dst: &LocalVfs, cancel, plan: Vec::new(), count: TreeCount::default(), errors: Vec::new() };
    match scan.visit(path, Path::new(""), root.kind, root.size, root.modified_ms, 0) {
        Ok(()) => Ok(scan.count),
        Err(Stop::Cancelled) => Err(VfsError::Io("cancelled".into())),
        Err(Stop::Failed(error)) => Err(error),
    }
}

struct Engine<'a> {
    src: &'a dyn Vfs,
    dst: &'a dyn Vfs,
    options: TransferOptions,
    cancel: &'a AtomicBool,
    on_progress: &'a mut dyn FnMut(&TransferProgress),
    ask: &'a mut dyn FnMut(&ConflictQuestion) -> ConflictChoice,
    progress: TransferProgress,
    started: Instant,
    last_report: Option<Instant>,
    last_report_bytes: u64,
    /// Bytes realmente transferidos en esta ejecución (base de la velocidad).
    moved: u64,
    failed_dirs: Vec<PathBuf>,
}

enum FileOutcome {
    Copied,
    Skipped,
}

impl Engine<'_> {
    fn report(&mut self, force: bool) {
        let now = Instant::now();
        let recent = self.last_report.is_some_and(|last| now.duration_since(last) < PROGRESS_EVERY);
        let few_bytes = self.progress.bytes_done.saturating_sub(self.last_report_bytes) < PROGRESS_BYTES;
        if !force && recent && few_bytes {
            return;
        }
        self.last_report = Some(now);
        self.last_report_bytes = self.progress.bytes_done;
        let elapsed = now.duration_since(self.started).as_secs_f64();
        let speed = if elapsed > 0.05 { (self.moved as f64 / elapsed) as u64 } else { 0 };
        self.progress.bytes_per_sec = speed;
        let remaining = self.progress.bytes_total.saturating_sub(self.progress.bytes_done);
        self.progress.eta_secs = if remaining == 0 {
            Some(0)
        } else if speed > 0 {
            Some(remaining.div_ceil(speed))
        } else {
            None
        };
        (self.on_progress)(&self.progress);
    }

    fn record(&mut self, path: &Path, code: String) {
        if self.progress.errors.len() < MAX_ERRORS {
            self.progress.errors.push(ItemError { path: path.to_string_lossy().into_owned(), code });
        } else {
            self.progress.errors_dropped += 1;
        }
    }

    fn exists(&self, path: &Path) -> Result<Option<dux_core::Entry>, VfsError> {
        match self.dst.stat(path) {
            Ok(entry) => Ok(Some(entry)),
            Err(VfsError::NotFound) => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn ensure_dir(&mut self, dst: &Path) -> Result<(), VfsError> {
        match self.exists(dst)? {
            Some(entry) if entry.kind == EntryKind::Dir => Ok(()),
            Some(_) => Err(VfsError::Io("type_mismatch".into())),
            None => {
                let parent = dst.parent().ok_or(VfsError::InvalidName("name_empty"))?;
                let name = dst.file_name().and_then(OsStr::to_str).ok_or(VfsError::InvalidName("name_encoding"))?;
                self.dst.make_dir(parent, name).map(|_| ())
            }
        }
    }

    fn free_name(&self, dst: &Path) -> Result<PathBuf, VfsError> {
        let parent = dst.parent().unwrap_or(Path::new(""));
        let name = dst.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let (stem, ext) = dux_core::entry::split_ext(&name);
        for n in 2..KEEP_BOTH_TRIES {
            let candidate = if ext.is_empty() { format!("{stem} ({n})") } else { format!("{stem} ({n}).{ext}") };
            let path = join(self.dst, parent, OsStr::new(&candidate));
            if self.exists(&path)?.is_none() {
                return Ok(path);
            }
        }
        Err(VfsError::AlreadyExists)
    }

    fn read_meta(&self, meta: &Path) -> Option<String> {
        let mut text = String::new();
        self.dst.open_read(meta, 0).ok()?.take(META_MAX_BYTES).read_to_string(&mut text).ok()?;
        Some(text)
    }

    fn remove_quietly(&self, path: &Path) {
        let _ = self.dst.remove_file(path);
    }

    /// Decide desde dónde continuar y deja listos el parcial y su fichero de metadatos.
    fn prepare_part(&self, part: &Path, meta: &Path, signature: &str, size: u64) -> Result<u64, VfsError> {
        let existing = self.exists(part)?;
        if self.options.resume
            && size >= RESUME_MIN_BYTES
            && let Some(entry) = &existing
            && entry.kind == EntryKind::File
            && entry.size <= size
            && entry.size > 0
            && self.read_meta(meta).as_deref() == Some(signature)
        {
            return Ok(entry.size);
        }
        if existing.is_some() {
            self.dst.remove_file(part)?;
        }
        if size < RESUME_MIN_BYTES {
            return Ok(0);
        }
        let mut writer = self.dst.open_write(meta, WriteOptions::default())?;
        writer.write_all(signature.as_bytes()).map_err(VfsError::from)?;
        writer.finish()?;
        Ok(0)
    }

    /// Un fallo al escribir puede dejar huecos en el parcial (las escrituras remotas van en
    /// paralelo), así que se intenta borrar. Si el fallo es un corte de conexión el borrado
    /// tampoco llega y el parcial, que entonces sí es un prefijo íntegro, queda para reanudar.
    fn abandon_part(&self, writer: Box<dyn dux_vfs::VfsWrite>, part: &Path, meta: &Path) -> Stop {
        drop(writer);
        self.remove_quietly(part);
        self.remove_quietly(meta);
        write_failure(self.dst)
    }

    fn copy_file(&mut self, item: &PlanItem, size: u64, modified_ms: Option<i64>) -> Result<FileOutcome, Stop> {
        let mut dst = item.dst.clone();
        let mut replace = false;
        if let Some(existing) = self.exists(&dst)? {
            if existing.kind == EntryKind::Dir {
                return Err(Stop::Failed(VfsError::Io("type_mismatch".into())));
            }
            match self.options.conflict {
                ConflictPolicy::Skip => return Ok(FileOutcome::Skipped),
                ConflictPolicy::Overwrite => replace = true,
                ConflictPolicy::OverwriteOlder => {
                    let slack = self.src.capabilities().mtime_resolution_ms.max(self.dst.capabilities().mtime_resolution_ms) as i64;
                    let older = match (existing.modified_ms, modified_ms) {
                        (Some(theirs), Some(ours)) => theirs + slack <= ours,
                        _ => false,
                    };
                    if !older {
                        return Ok(FileOutcome::Skipped);
                    }
                    replace = true;
                }
                ConflictPolicy::KeepBoth => dst = self.free_name(&dst)?,
                ConflictPolicy::Ask => {
                    let question = ConflictQuestion {
                        src: item.src.clone(),
                        dst: dst.clone(),
                        src_size: size,
                        dst_size: existing.size,
                        src_modified_ms: modified_ms,
                        dst_modified_ms: existing.modified_ms,
                    };
                    match (self.ask)(&question) {
                        ConflictChoice::Skip => return Ok(FileOutcome::Skipped),
                        ConflictChoice::Overwrite => replace = true,
                        ConflictChoice::KeepBoth => dst = self.free_name(&dst)?,
                        ConflictChoice::Cancel => return Err(Stop::Cancelled),
                    }
                }
            }
        }

        let part = with_suffix(&dst, PART_SUFFIX);
        let meta = with_suffix(&dst, META_SUFFIX);
        let signature = format!("duxpart1 {size} {}\n", modified_ms.unwrap_or(-1));
        let offset = self.prepare_part(&part, &meta, &signature, size)?;

        self.progress.current_done = offset;
        self.progress.bytes_done += offset;
        self.progress.resumed_bytes += offset;
        self.report(true);

        let mut reader = self.src.open_read(&item.src, offset)?;
        let mut writer = self.dst.open_write(&part, WriteOptions { create_new: false, append: offset > 0 })?;
        let mut buffer = vec![0u8; BUFFER_BYTES];
        let mut total = offset;
        loop {
            if cancelled(self.cancel) {
                drop(writer);
                self.remove_quietly(&part);
                self.remove_quietly(&meta);
                return Err(Stop::Cancelled);
            }
            let read = match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(read) => read,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => return Err(Stop::Failed(read_failure(self.src))),
            };
            if writer.write_all(&buffer[..read]).is_err() {
                return Err(self.abandon_part(writer, &part, &meta));
            }
            total += read as u64;
            self.moved += read as u64;
            self.progress.current_done = total;
            self.progress.bytes_done += read as u64;
            self.report(false);
        }
        drop(reader);
        if total != size {
            drop(writer);
            self.remove_quietly(&part);
            self.remove_quietly(&meta);
            self.progress.bytes_done = self.progress.bytes_done.saturating_sub(total);
            return Err(Stop::Failed(VfsError::Io("source_changed".into())));
        }
        writer.finish()?;
        self.dst.rename(&part, &dst, replace)?;
        if size >= RESUME_MIN_BYTES {
            self.remove_quietly(&meta);
        }
        if self.options.preserve_mtime
            && let Some(modified_ms) = modified_ms
        {
            match self.dst.set_modified(&dst, modified_ms) {
                Ok(()) | Err(VfsError::Unsupported) => {}
                Err(error) => return Err(Stop::Failed(error)),
            }
        }
        Ok(FileOutcome::Copied)
    }

    fn run(&mut self, plan: &[PlanItem]) -> Result<(), Stop> {
        for item in plan {
            if cancelled(self.cancel) {
                return Err(Stop::Cancelled);
            }
            let under_failed = self.failed_dirs.iter().any(|dir| item.dst.starts_with(dir));
            match &item.kind {
                PlanKind::Dir if under_failed => {}
                PlanKind::Dir => {
                    if let Err(error) = self.ensure_dir(&item.dst) {
                        if is_network(&error) {
                            return Err(Stop::Failed(error));
                        }
                        self.record(&item.src, error.code());
                        self.failed_dirs.push(item.dst.clone());
                    }
                }
                PlanKind::File { size, modified_ms } => {
                    self.progress.current = item.src.to_string_lossy().into_owned();
                    self.progress.current_total = *size;
                    self.progress.current_done = 0;
                    let before = self.progress.bytes_done;
                    let outcome = if under_failed { Ok(FileOutcome::Skipped) } else { self.copy_file(item, *size, *modified_ms) };
                    match outcome {
                        Ok(FileOutcome::Copied) => self.progress.files_done += 1,
                        Ok(FileOutcome::Skipped) => {
                            self.progress.skipped += 1;
                            self.progress.bytes_done = before + size;
                        }
                        Err(Stop::Cancelled) => return Err(Stop::Cancelled),
                        Err(Stop::Failed(error)) if is_network(&error) => return Err(Stop::Failed(error)),
                        Err(Stop::Failed(error)) => {
                            self.record(&item.src, error.code());
                            self.progress.bytes_done = before + size;
                        }
                    }
                    self.report(true);
                }
            }
        }
        Ok(())
    }
}

fn read_failure(src: &dyn Vfs) -> VfsError {
    if src.capabilities().remote { VfsError::Network("read".into()) } else { VfsError::Io("read".into()) }
}

fn write_failure(dst: &dyn Vfs) -> Stop {
    Stop::Failed(if dst.capabilities().remote { VfsError::Network("write".into()) } else { VfsError::Io("write".into()) })
}

/// Copia `src_path` (fichero o árbol) de `src` a `dst_path` en `dst`; `dst_path` es la ruta
/// final del elemento, no la carpeta que lo contiene. Devuelve el estado final; los fallos de
/// elementos sueltos van en `errors`. Solo es `Err` lo que impide seguir: no poder leer el
/// origen o listar una carpeta, o un fallo de red (los parciales quedan para reanudar).
pub fn transfer(
    src: &dyn Vfs,
    src_path: &Path,
    dst: &dyn Vfs,
    dst_path: &Path,
    options: &TransferOptions,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(&TransferProgress),
) -> Result<TransferSummary, VfsError> {
    transfer_asking(src, src_path, dst, dst_path, options, cancel, on_progress, &mut |_| ConflictChoice::Skip)
}

/// Como [`transfer`], pero con [`ConflictPolicy::Ask`] pregunta a `ask` qué hacer con cada
/// fichero que ya existe en el destino (con otra política `ask` no se llama).
#[allow(clippy::too_many_arguments)]
pub fn transfer_asking(
    src: &dyn Vfs,
    src_path: &Path,
    dst: &dyn Vfs,
    dst_path: &Path,
    options: &TransferOptions,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(&TransferProgress),
    ask: &mut dyn FnMut(&ConflictQuestion) -> ConflictChoice,
) -> Result<TransferSummary, VfsError> {
    let mut progress = TransferProgress {
        phase: Phase::Scanning,
        files_total: 0,
        files_done: 0,
        bytes_total: 0,
        bytes_done: 0,
        current: String::new(),
        current_done: 0,
        current_total: 0,
        skipped: 0,
        links_skipped: 0,
        resumed_bytes: 0,
        bytes_per_sec: 0,
        eta_secs: None,
        errors: Vec::new(),
        errors_dropped: 0,
    };
    on_progress(&progress);

    let root = src.stat(src_path)?;
    let mut scan = Scan { src, dst, cancel, plan: Vec::new(), count: TreeCount::default(), errors: Vec::new() };
    match scan.visit(src_path, dst_path, root.kind, root.size, root.modified_ms, 0) {
        Ok(()) => {}
        Err(Stop::Cancelled) => {
            progress.phase = Phase::Cancelled;
            on_progress(&progress);
            return Ok(progress);
        }
        Err(Stop::Failed(error)) => return Err(error),
    }
    progress.phase = Phase::Running;
    progress.files_total = scan.count.files;
    progress.bytes_total = scan.count.bytes;
    progress.links_skipped = scan.count.links_skipped;
    progress.errors = scan.errors;

    let mut engine = Engine { src, dst, options: *options, cancel, on_progress, ask, progress, started: Instant::now(), last_report: None, last_report_bytes: 0, moved: 0, failed_dirs: Vec::new() };
    engine.report(true);
    let outcome = engine.run(&scan.plan);
    engine.progress.phase = match outcome {
        Ok(()) => Phase::Done,
        Err(Stop::Cancelled) => Phase::Cancelled,
        Err(Stop::Failed(error)) => {
            engine.report(true);
            return Err(error);
        }
    };
    engine.progress.current_done = engine.progress.current_total;
    engine.report(true);
    Ok(engine.progress)
}

/// Baja `remote_path` (fichero o árbol) a la ruta local `local_path`.
pub fn download(
    remote: &dyn Vfs,
    remote_path: &Path,
    local_path: &Path,
    options: &TransferOptions,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(&TransferProgress),
) -> Result<TransferSummary, VfsError> {
    transfer(remote, remote_path, &LocalVfs, local_path, options, cancel, on_progress)
}

/// Sube la ruta local `local_path` (fichero o árbol) a `remote_path`.
pub fn upload(
    remote: &dyn Vfs,
    local_path: &Path,
    remote_path: &Path,
    options: &TransferOptions,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(&TransferProgress),
) -> Result<TransferSummary, VfsError> {
    transfer(&LocalVfs, local_path, remote, remote_path, options, cancel, on_progress)
}

/// Nombre del parcial que corresponde a un destino.
pub fn part_path(dst: &Path) -> PathBuf {
    with_suffix(dst, PART_SUFFIX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn run(src: &Path, dst: &Path, options: TransferOptions) -> TransferSummary {
        transfer(&LocalVfs, src, &LocalVfs, dst, &options, &AtomicBool::new(false), &mut |_| {}).unwrap()
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }

    #[test]
    fn un_arbol_se_cuenta_antes_de_copiarlo_y_se_copia_entero() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("origen");
        fs::create_dir_all(src.join("sub/vacia")).unwrap();
        fs::write(src.join("a.txt"), b"hola").unwrap();
        fs::write(src.join("sub/b.bin"), vec![7u8; 100_000]).unwrap();

        let count = count_tree(&LocalVfs, &src, &AtomicBool::new(false)).unwrap();
        assert_eq!(count, TreeCount { files: 2, dirs: 3, bytes: 100_004, links_skipped: 0 });

        let mut seen = Vec::new();
        let dst = tmp.path().join("destino");
        let summary = transfer(&LocalVfs, &src, &LocalVfs, &dst, &TransferOptions::default(), &AtomicBool::new(false), &mut |p| seen.push(p.clone())).unwrap();
        assert_eq!((summary.phase, summary.files_done, summary.bytes_done), (Phase::Done, 2, 100_004));
        assert_eq!(fs::read(dst.join("sub/b.bin")).unwrap(), vec![7u8; 100_000]);
        assert!(dst.join("sub/vacia").is_dir());
        assert_eq!(names(&dst), vec!["a.txt", "sub"]);

        assert_eq!(seen[0].phase, Phase::Scanning);
        let first_running = seen.iter().find(|p| p.phase == Phase::Running).unwrap();
        assert_eq!((first_running.files_total, first_running.bytes_total, first_running.bytes_done), (2, 100_004, 0));
        assert!(seen.windows(2).all(|w| w[0].bytes_done <= w[1].bytes_done));
        assert_eq!(seen.last().unwrap().eta_secs, Some(0));
    }

    #[test]
    fn la_fecha_del_origen_se_conserva() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("a.txt");
        fs::write(&src, b"x").unwrap();
        LocalVfs.set_modified(&src, 1_600_000_000_000).unwrap();
        run(&src, &tmp.path().join("b.txt"), TransferOptions::default());
        assert_eq!(LocalVfs.stat(&tmp.path().join("b.txt")).unwrap().modified_ms, Some(1_600_000_000_000));
    }

    #[test]
    fn cada_politica_de_conflicto_hace_lo_suyo() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, dst) = (tmp.path().join("nuevo.txt"), tmp.path().join("dest.txt"));
        fs::write(&src, b"nuevo").unwrap();
        fs::write(&dst, b"viejo").unwrap();
        LocalVfs.set_modified(&src, 1_700_000_000_000).unwrap();
        LocalVfs.set_modified(&dst, 1_600_000_000_000).unwrap();
        let with = |conflict| TransferOptions { conflict, ..TransferOptions::default() };

        let summary = run(&src, &dst, with(ConflictPolicy::Skip));
        assert_eq!((summary.skipped, summary.files_done, summary.bytes_done), (1, 0, 5));
        assert_eq!(fs::read(&dst).unwrap(), b"viejo");

        run(&src, &dst, with(ConflictPolicy::KeepBoth));
        assert_eq!(fs::read(&dst).unwrap(), b"viejo");
        assert_eq!(fs::read(tmp.path().join("dest (2).txt")).unwrap(), b"nuevo");
        run(&src, &dst, with(ConflictPolicy::KeepBoth));
        assert!(tmp.path().join("dest (3).txt").exists());

        assert_eq!(run(&src, &dst, with(ConflictPolicy::OverwriteOlder)).files_done, 1);
        assert_eq!(fs::read(&dst).unwrap(), b"nuevo");

        fs::write(&dst, b"mas reciente").unwrap();
        LocalVfs.set_modified(&dst, 1_800_000_000_000).unwrap();
        assert_eq!(run(&src, &dst, with(ConflictPolicy::OverwriteOlder)).skipped, 1);
        assert_eq!(fs::read(&dst).unwrap(), b"mas reciente");

        assert_eq!(run(&src, &dst, with(ConflictPolicy::Overwrite)).files_done, 1);
        assert_eq!(fs::read(&dst).unwrap(), b"nuevo");
        assert!(names(tmp.path()).iter().all(|n| !n.contains("duxpart")));
    }

    #[test]
    fn preguntar_cada_conflicto_aplica_la_respuesta_y_cancelar_para() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, dst) = (tmp.path().join("origen"), tmp.path().join("destino"));
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();
        for name in ["a.txt", "b.txt", "c.txt"] {
            fs::write(src.join(name), b"nuevo").unwrap();
            fs::write(dst.join(name), b"viejo!").unwrap();
        }
        let options = TransferOptions { conflict: ConflictPolicy::Ask, ..TransferOptions::default() };
        let mut asked = Vec::new();
        let summary = transfer_asking(&LocalVfs, &src, &LocalVfs, &dst, &options, &AtomicBool::new(false), &mut |_| {}, &mut |q| {
            asked.push((q.dst.file_name().unwrap().to_string_lossy().into_owned(), q.src_size, q.dst_size));
            match asked.len() {
                1 => ConflictChoice::Overwrite,
                2 => ConflictChoice::KeepBoth,
                _ => ConflictChoice::Skip,
            }
        })
        .unwrap();
        assert_eq!(asked, [("a.txt".to_string(), 5, 6), ("b.txt".to_string(), 5, 6), ("c.txt".to_string(), 5, 6)]);
        assert_eq!((summary.files_done, summary.skipped), (2, 1));
        assert_eq!(fs::read(dst.join("a.txt")).unwrap(), b"nuevo");
        assert_eq!(fs::read(dst.join("b.txt")).unwrap(), b"viejo!");
        assert_eq!(fs::read(dst.join("b (2).txt")).unwrap(), b"nuevo");
        assert_eq!(fs::read(dst.join("c.txt")).unwrap(), b"viejo!");

        let cancelled = transfer_asking(&LocalVfs, &src, &LocalVfs, &dst, &options, &AtomicBool::new(false), &mut |_| {}, &mut |_| ConflictChoice::Cancel).unwrap();
        assert_eq!(cancelled.phase, Phase::Cancelled);
        assert_eq!(fs::read(dst.join("c.txt")).unwrap(), b"viejo!");
    }

    #[test]
    fn un_parcial_se_continua_solo_si_el_origen_no_cambio() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, dst) = (tmp.path().join("grande.bin"), tmp.path().join("copia.bin"));
        let data: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
        fs::write(&src, &data).unwrap();
        LocalVfs.set_modified(&src, 1_600_000_000_000).unwrap();

        fs::write(part_path(&dst), &data[..120_000]).unwrap();
        fs::write(with_suffix(&dst, META_SUFFIX), "duxpart1 300000 1600000000000\n").unwrap();
        let summary = run(&src, &dst, TransferOptions::default());
        assert_eq!((summary.resumed_bytes, summary.bytes_done, summary.files_done), (120_000, 300_000, 1));
        assert_eq!(fs::read(&dst).unwrap(), data);
        assert_eq!(names(tmp.path()), vec!["copia.bin", "grande.bin"]);

        fs::remove_file(&dst).unwrap();
        fs::write(part_path(&dst), vec![0u8; 120_000]).unwrap();
        fs::write(with_suffix(&dst, META_SUFFIX), "duxpart1 300000 1500000000000\n").unwrap();
        let summary = run(&src, &dst, TransferOptions::default());
        assert_eq!(summary.resumed_bytes, 0);
        assert_eq!(fs::read(&dst).unwrap(), data);

        fs::remove_file(&dst).unwrap();
        fs::write(part_path(&dst), vec![0u8; 120_000]).unwrap();
        let summary = run(&src, &dst, TransferOptions::default());
        assert_eq!(summary.resumed_bytes, 0, "sin metadatos no se reanuda");
        assert_eq!(fs::read(&dst).unwrap(), data);

        fs::remove_file(&dst).unwrap();
        fs::write(part_path(&dst), &data[..120_000]).unwrap();
        fs::write(with_suffix(&dst, META_SUFFIX), "duxpart1 300000 1600000000000\n").unwrap();
        let summary = run(&src, &dst, TransferOptions { resume: false, ..TransferOptions::default() });
        assert_eq!(summary.resumed_bytes, 0);
        assert_eq!(fs::read(&dst).unwrap(), data);
    }

    #[test]
    fn cancelar_no_deja_restos() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, dst) = (tmp.path().join("grande.bin"), tmp.path().join("copia.bin"));
        fs::write(&src, vec![1u8; 2_000_000]).unwrap();
        let cancel = AtomicBool::new(false);
        let summary = transfer(&LocalVfs, &src, &LocalVfs, &dst, &TransferOptions::default(), &cancel, &mut |p| {
            if p.phase == Phase::Running && !p.current.is_empty() {
                cancel.store(true, Ordering::Relaxed);
            }
        })
        .unwrap();
        assert_eq!(summary.phase, Phase::Cancelled);
        assert!(summary.bytes_done < 2_000_000);
        assert_eq!(names(tmp.path()), vec!["grande.bin"]);
    }

    #[cfg(unix)]
    #[test]
    fn los_enlaces_no_se_siguen_ni_se_copian() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("origen");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("real.txt"), b"x").unwrap();
        std::os::unix::fs::symlink("/etc", src.join("enlace")).unwrap();
        let dst = tmp.path().join("destino");
        let summary = run(&src, &dst, TransferOptions::default());
        assert_eq!((summary.files_done, summary.links_skipped), (1, 1));
        assert_eq!(names(&dst), vec!["real.txt"]);
    }

    #[test]
    fn un_fichero_sobre_una_carpeta_es_un_error_del_elemento() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("a");
        fs::write(&src, b"x").unwrap();
        let dst = tmp.path().join("b");
        fs::create_dir(&dst).unwrap();
        let summary = run(&src, &dst, TransferOptions { conflict: ConflictPolicy::Overwrite, ..TransferOptions::default() });
        assert_eq!(summary.errors, vec![ItemError { path: src.to_string_lossy().into_owned(), code: "io:type_mismatch".into() }]);
        assert!(dst.is_dir());
    }

    #[test]
    fn un_origen_inexistente_es_un_error() {
        let tmp = tempfile::tempdir().unwrap();
        let result = transfer(&LocalVfs, &tmp.path().join("nada"), &LocalVfs, &tmp.path().join("x"), &TransferOptions::default(), &AtomicBool::new(false), &mut |_| {});
        assert!(matches!(result, Err(VfsError::NotFound)));
    }

    #[test]
    fn los_nombres_que_escapan_de_su_carpeta_se_rechazan() {
        for bad in ["", ".", "..", "a/b", "../x", "a\0b"] {
            assert!(!safe_component(OsStr::new(bad)), "{bad:?}");
        }
        for good in ["a", "con espacio", "-rf", "$(x)", "a\nb", "..a"] {
            assert!(safe_component(OsStr::new(good)), "{good:?}");
        }
    }
}
