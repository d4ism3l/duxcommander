//! Diario de un trabajo: un fichero `<id>.duxjournal` de texto, una línea JSON por anotación.
//!
//! La primera línea describe el trabajo; las demás, el avance. Cada línea se añade con una sola
//! escritura al final del fichero, así un corte deja como mucho la última línea a medias. Al
//! leer, el diario vale hasta la primera línea que no se entiende o que no acaba en salto de
//! línea; lo que venga después se ignora.
//!
//! El contenido de un diario es un dato no confiable: quien reanuda no borra ni da por bueno
//! nada porque el diario lo diga. Las anotaciones solo sirven de pista y cada una se comprueba
//! contra el disco (ver `copy.rs`); lo único que se borra a partir de un diario son temporales
//! `.nombre.duxpart` que sean ficheros normales dentro de la carpeta de destino del trabajo.
//!
//! Mientras un trabajo corre mantiene su diario bloqueado (`File::try_lock`); el sistema suelta
//! el bloqueo si el proceso muere, y así se distingue un trabajo en marcha de uno interrumpido.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, TryLockError};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::copy::{fsync_dir, temp_path};
use crate::paths::{self, Stamp};
use crate::{Conflict, Job};

pub const JOURNAL_VERSION: u32 = 1;
pub const JOURNAL_EXTENSION: &str = "duxjournal";

const MAX_LINE: u64 = 64 * 1024 * 1024;
const MAX_JOURNAL_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_PENDING: usize = 1000;
const SYNC_EVERY: Duration = Duration::from_millis(500);

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub(crate) enum Rec {
    Job {
        v: u32,
        id: String,
        kind: String,
        #[serde(with = "paths::many")]
        sources: Vec<PathBuf>,
        #[serde(with = "paths::maybe", default)]
        dest_dir: Option<PathBuf>,
        #[serde(default)]
        conflict: Option<String>,
        #[serde(default)]
        to_trash: bool,
        #[serde(default)]
        created: u64,
    },
    /// Se va a escribir `dst` (pasando por su temporal) a partir de `src`, que ahora mide y
    /// data lo que dice `stamp`.
    Start {
        #[serde(with = "paths::one")]
        src: PathBuf,
        #[serde(with = "paths::one")]
        dst: PathBuf,
        stamp: Stamp,
        over: bool,
    },
    /// Los primeros `bytes` del temporal del fichero en curso están escritos.
    Part {
        #[serde(with = "paths::one")]
        src: PathBuf,
        bytes: u64,
    },
    Done {
        #[serde(with = "paths::one")]
        src: PathBuf,
        #[serde(with = "paths::one")]
        dst: PathBuf,
        src_stamp: Stamp,
        dst_stamp: Stamp,
        over: bool,
    },
    Dir {
        #[serde(with = "paths::one")]
        src: PathBuf,
        #[serde(with = "paths::one")]
        dst: PathBuf,
        created: bool,
    },
    /// Se va a mover `src` a `dst` con un renombrado.
    Moving {
        #[serde(with = "paths::one")]
        src: PathBuf,
        #[serde(with = "paths::one")]
        dst: PathBuf,
    },
    Deleting {
        #[serde(with = "paths::one")]
        src: PathBuf,
    },
}

pub(crate) struct StartRec {
    pub dst: PathBuf,
    pub stamp: Stamp,
    pub over: bool,
    pub bytes: u64,
}

pub(crate) struct DoneRec {
    pub dst: PathBuf,
    pub src_stamp: Stamp,
    pub dst_stamp: Stamp,
    pub over: bool,
}

/// Lo que un diario dice que ya estaba hecho, indexado por ruta de origen.
#[derive(Default)]
pub(crate) struct ResumeState {
    pub done: HashMap<PathBuf, DoneRec>,
    pub started: HashMap<PathBuf, StartRec>,
    pub dirs: HashMap<PathBuf, (PathBuf, bool)>,
    pub moving: HashMap<PathBuf, PathBuf>,
    pub deleting: HashSet<PathBuf>,
}

impl ResumeState {
    fn apply(&mut self, rec: Rec) -> bool {
        match rec {
            Rec::Job { .. } => return false,
            Rec::Start { src, dst, stamp, over } => {
                self.done.remove(&src);
                self.started.insert(src, StartRec { dst, stamp, over, bytes: 0 });
            }
            Rec::Part { src, bytes } => {
                if let Some(start) = self.started.get_mut(&src) {
                    start.bytes = bytes;
                }
            }
            Rec::Done { src, dst, src_stamp, dst_stamp, over } => {
                self.started.remove(&src);
                self.done.insert(src, DoneRec { dst, src_stamp, dst_stamp, over });
            }
            Rec::Dir { src, dst, created } => {
                self.dirs.insert(src, (dst, created));
            }
            Rec::Moving { src, dst } => {
                self.moving.insert(src, dst);
            }
            Rec::Deleting { src } => {
                self.deleting.insert(src);
            }
        }
        true
    }
}

pub(crate) struct Loaded {
    pub id: String,
    pub job: Job,
    pub created: u64,
    pub state: ResumeState,
    /// Bytes del fichero que forman líneas válidas.
    pub valid_len: u64,
    /// Había algo ilegible después de la parte válida.
    pub damaged: bool,
}

/// Un trabajo que quedó a medias, tal como lo describe su diario. `job` es lo que `resume`
/// ejecutará: hay que enseñárselo al usuario antes de reanudar, porque sale de un fichero.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingJob {
    pub journal: PathBuf,
    pub id: String,
    pub job: Job,
    pub created: Option<SystemTime>,
    /// Elementos que el diario da por terminados (sin comprobar todavía contra el disco).
    pub items_done: u64,
    pub bytes_done: u64,
    /// El diario tenía una cola ilegible que se ha ignorado.
    pub damaged: bool,
}

fn conflict_name(conflict: Conflict) -> &'static str {
    match conflict {
        Conflict::Skip => "skip",
        Conflict::Overwrite => "overwrite",
        Conflict::OverwriteOlder => "overwrite_older",
        Conflict::KeepBoth => "keep_both",
        Conflict::Ask => "ask",
    }
}

fn conflict_from(name: &str) -> Option<Conflict> {
    Some(match name {
        "skip" => Conflict::Skip,
        "overwrite" => Conflict::Overwrite,
        "overwrite_older" => Conflict::OverwriteOlder,
        "keep_both" => Conflict::KeepBoth,
        "ask" => Conflict::Ask,
        _ => return None,
    })
}

fn header(job: &Job, id: &str) -> Rec {
    let created = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let (kind, sources, dest_dir, conflict, to_trash) = match job {
        Job::Copy { sources, dest_dir, conflict } => ("copy", sources, Some(dest_dir.clone()), Some(*conflict), false),
        Job::Move { sources, dest_dir, conflict } => ("move", sources, Some(dest_dir.clone()), Some(*conflict), false),
        Job::Delete { sources, to_trash } => ("delete", sources, None, None, *to_trash),
    };
    Rec::Job {
        v: JOURNAL_VERSION,
        id: id.to_owned(),
        kind: kind.to_owned(),
        sources: sources.clone(),
        dest_dir,
        conflict: conflict.map(|c| conflict_name(c).to_owned()),
        to_trash,
        created,
    }
}

fn job_from(kind: &str, sources: Vec<PathBuf>, dest_dir: Option<PathBuf>, conflict: Option<&str>, to_trash: bool) -> Option<Job> {
    let conflict = conflict.and_then(conflict_from);
    Some(match kind {
        "copy" => Job::Copy { sources, dest_dir: dest_dir?, conflict: conflict? },
        "move" => Job::Move { sources, dest_dir: dest_dir?, conflict: conflict? },
        "delete" => Job::Delete { sources, to_trash },
        _ => return None,
    })
}

fn encode(rec: &Rec) -> Option<Vec<u8>> {
    let mut line = serde_json::to_vec(rec).ok()?;
    line.push(b'\n');
    Some(line)
}

pub(crate) struct Writer {
    file: File,
    pub path: PathBuf,
    sync: bool,
    last_sync: Instant,
}

impl Writer {
    pub fn create(dir: &Path, job: &Job, sync: bool) -> Result<Self, String> {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(dir).map_err(|e| crate::io_code(&e))?;
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        for attempt in 0..64u32 {
            let id = format!("{nanos:x}-{:x}-{attempt:x}", std::process::id());
            let path = dir.join(format!("{id}.{JOURNAL_EXTENSION}"));
            let mut options = File::options();
            options.append(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            let file = match options.open(&path) {
                Ok(file) => file,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(crate::io_code(&e)),
            };
            let _ = file.try_lock();
            let mut writer = Self { file, path, sync, last_sync: Instant::now() };
            let line = encode(&header(job, &id)).ok_or("invalid_path")?;
            if let Err(e) = writer.file.write_all(&line) {
                let _ = fs::remove_file(&writer.path);
                return Err(crate::io_code(&e));
            }
            if sync {
                let _ = writer.file.sync_all();
                fsync_dir(dir);
            }
            return Ok(writer);
        }
        Err("already_exists".into())
    }

    /// Sigue escribiendo en un diario ya abierto y bloqueado, descartando su cola ilegible.
    pub fn reopen(file: File, path: &Path, valid_len: u64, sync: bool) -> Result<Self, String> {
        file.set_len(valid_len).map_err(|e| crate::io_code(&e))?;
        Ok(Self { file, path: path.to_path_buf(), sync, last_sync: Instant::now() })
    }

    pub fn append(&mut self, rec: &Rec) -> Result<(), ()> {
        let line = encode(rec).ok_or(())?;
        self.file.write_all(&line).map_err(drop)?;
        if self.sync && self.last_sync.elapsed() >= SYNC_EVERY {
            self.flush();
        }
        Ok(())
    }

    pub fn flush(&mut self) {
        if self.sync {
            let _ = self.file.sync_data();
            self.last_sync = Instant::now();
        }
    }

    /// El trabajo acabó: su diario ya no hace falta.
    pub fn finish(self) {
        let Self { file, path, sync, .. } = self;
        let _ = fs::remove_file(&path);
        drop(file);
        if sync && let Some(dir) = path.parent() {
            fsync_dir(dir);
        }
    }
}

fn is_journal(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == JOURNAL_EXTENSION) && fs::symlink_metadata(path).is_ok_and(|m| m.is_file())
}

/// Abre un diario para trabajar sobre él en exclusiva. `journal_busy` si lo tiene un trabajo en
/// marcha, en este proceso o en otro.
pub(crate) fn open_locked(path: &Path) -> Result<File, String> {
    if fs::symlink_metadata(path).is_err() {
        return Err("not_found".into());
    }
    if !is_journal(path) {
        return Err("journal_invalid".into());
    }
    let file = File::options().read(true).append(true).open(path).map_err(|e| crate::io_code(&e))?;
    match file.try_lock() {
        Err(TryLockError::WouldBlock) => Err("journal_busy".into()),
        _ => Ok(file),
    }
}

pub(crate) fn load(file: &File) -> Result<Loaded, String> {
    let size = file.metadata().map_err(|e| crate::io_code(&e))?.len();
    if size > MAX_JOURNAL_BYTES {
        return Err("journal_too_large".into());
    }
    let mut reader = BufReader::new(file.take(MAX_JOURNAL_BYTES));
    let mut line = Vec::new();
    let mut read_line = |line: &mut Vec<u8>| -> Option<usize> {
        line.clear();
        let n = (&mut reader).take(MAX_LINE).read_until(b'\n', line).ok()?;
        (n > 0 && line.ends_with(b"\n")).then_some(n)
    };

    let first = read_line(&mut line).ok_or("journal_invalid")?;
    let Ok(Rec::Job { v, id, kind, sources, dest_dir, conflict, to_trash, created }) = serde_json::from_slice::<Rec>(&line) else {
        return Err("journal_invalid".into());
    };
    if v != JOURNAL_VERSION {
        return Err("journal_version".into());
    }
    let job = job_from(&kind, sources, dest_dir, conflict.as_deref(), to_trash).ok_or("journal_invalid")?;

    let mut state = ResumeState::default();
    let mut valid_len = first as u64;
    while let Some(n) = read_line(&mut line) {
        let Ok(rec) = serde_json::from_slice::<Rec>(&line) else { break };
        if !state.apply(rec) {
            break;
        }
        valid_len += n as u64;
    }
    Ok(Loaded { id, job, created, state, valid_len, damaged: valid_len < size })
}

/// Trabajos interrumpidos cuyo diario está en `dir`, del más antiguo al más reciente. No
/// aparecen los que siguen en marcha ni los ficheros que no son un diario legible de esta
/// versión. Nunca falla: una carpeta que no existe o no se puede leer da una lista vacía.
pub fn pending_jobs(dir: &Path) -> Vec<PendingJob> {
    let Ok(entries) = fs::read_dir(dir) else { return Vec::new() };
    let mut jobs = Vec::new();
    for entry in entries.flatten() {
        if jobs.len() >= MAX_PENDING {
            break;
        }
        let path = entry.path();
        if !is_journal(&path) {
            continue;
        }
        let Ok(file) = File::open(&path) else { continue };
        if matches!(file.try_lock_shared(), Err(TryLockError::WouldBlock)) {
            continue;
        }
        let Ok(loaded) = load(&file) else { continue };
        let state = &loaded.state;
        jobs.push(PendingJob {
            journal: path,
            id: loaded.id,
            job: loaded.job,
            created: (loaded.created > 0).then(|| UNIX_EPOCH + Duration::from_secs(loaded.created)),
            items_done: (state.done.len() + state.moving.len() + state.deleting.len()) as u64,
            bytes_done: state.done.values().filter(|d| !d.dst_stamp.link).map(|d| d.dst_stamp.size).sum(),
            damaged: loaded.damaged,
        });
    }
    jobs.sort_by(|a, b| (a.created, &a.journal).cmp(&(b.created, &b.journal)));
    jobs
}

fn inside(path: &Path, dir: &Path) -> bool {
    path.starts_with(dir) && !path.components().any(|c| matches!(c, Component::ParentDir))
}

/// Descarta un trabajo interrumpido: borra los temporales que dejó y luego su diario. Lo que ya
/// se copió entero se queda donde está. Devuelve cuántos temporales borró.
///
/// Solo se borra un temporal si se llama `.nombre.duxpart`, es un fichero normal (no un enlace
/// ni una carpeta) y está dentro de la carpeta de destino que declara el propio diario. Un
/// diario ilegible se borra sin tocar nada más.
pub fn discard(journal: &Path) -> Result<u64, String> {
    let file = open_locked(journal)?;
    let mut removed = 0;
    if let Ok(loaded) = load(&file) {
        let dest_dir = match &loaded.job {
            Job::Copy { dest_dir, .. } | Job::Move { dest_dir, .. } => Some(dest_dir.clone()),
            Job::Delete { .. } => None,
        };
        if let Some(dest_dir) = dest_dir {
            for start in loaded.state.started.values() {
                if start.dst.file_name().is_none() || !inside(&start.dst, &dest_dir) {
                    continue;
                }
                let tmp = temp_path(&start.dst);
                if fs::symlink_metadata(&tmp).is_ok_and(|m| m.is_file()) && fs::remove_file(&tmp).is_ok() {
                    removed += 1;
                }
            }
        }
    }
    fs::remove_file(journal).map_err(|e| crate::io_code(&e))?;
    drop(file);
    Ok(removed)
}
