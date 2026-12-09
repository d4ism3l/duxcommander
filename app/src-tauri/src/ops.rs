//! Trabajos de copiar, mover y borrar en segundo plano. Cada trabajo corre en su propio hilo
//! y manda su progreso a la interfaz por un canal, como mucho una vez cada 80 ms. El estado
//! final (con la lista de errores) viaja en un único mensaje al terminar.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dux_ops::{Conflict, Control, Job, Phase, Progress};
use serde::{Deserialize, Serialize};
use tauri::ipc::Channel;

use crate::listing::Listing;

const EMIT_EVERY: Duration = Duration::from_millis(80);

#[derive(Default)]
pub struct Jobs {
    next: AtomicU64,
    running: Mutex<HashMap<u64, Handle>>,
}

/// Los trabajos del motor de ficheros admiten pausa; los de comprimidos solo cancelación.
#[derive(Clone)]
enum Handle {
    Ops(Arc<Control>),
    Flag(Arc<std::sync::atomic::AtomicBool>),
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OpKind {
    Copy,
    Move,
    Delete,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictDto {
    Skip,
    Overwrite,
    OverwriteOlder,
    KeepBoth,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlAction {
    Pause,
    Resume,
    Cancel,
}

#[derive(Debug, Clone, Serialize)]
pub struct ErrorDto {
    pub path: String,
    pub code: String,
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
        }
    }
}

/// «Sobrescribir si es más antiguo» no existe al extraer: se trata como omitir.
pub fn archive_conflict(conflict: ConflictDto) -> dux_archive::Conflict {
    match conflict {
        ConflictDto::Overwrite => dux_archive::Conflict::Overwrite,
        ConflictDto::KeepBoth => dux_archive::Conflict::KeepBoth,
        ConflictDto::Skip | ConflictDto::OverwriteOlder => dux_archive::Conflict::Skip,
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
    };
    let need_dest = || dest_dir.clone().filter(|d| d.is_dir()).ok_or_else(|| "not_a_directory".to_owned());
    Ok(match kind {
        OpKind::Copy => Job::Copy { sources, dest_dir: need_dest()?, conflict },
        OpKind::Move => Job::Move { sources, dest_dir: need_dest()?, conflict },
        OpKind::Delete => Job::Delete { sources, to_trash },
    })
}

impl Jobs {
    pub fn start(self: &Arc<Self>, job: Job, on_progress: Channel<ProgressDto>) -> u64 {
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let control = Arc::new(Control::default());
        self.running.lock().unwrap().insert(id, Handle::Ops(control.clone()));
        let jobs = self.clone();
        std::thread::spawn(move || {
            let mut last = Instant::now() - EMIT_EVERY;
            let mut last_phase = None;
            let end = dux_ops::run(job, &control, &mut |p| {
                if matches!(p.phase, Phase::Done | Phase::Cancelled) {
                    return;
                }
                let phase_changed = last_phase != Some(p.phase);
                if phase_changed || last.elapsed() >= EMIT_EVERY {
                    last = Instant::now();
                    last_phase = Some(p.phase);
                    let _ = on_progress.send(ProgressDto::from(p, false));
                }
            });
            jobs.running.lock().unwrap().remove(&id);
            let _ = on_progress.send(ProgressDto::from(&end, true));
        });
        id
    }

    pub fn control(&self, id: u64, action: ControlAction) -> Result<(), String> {
        let handle = self.running.lock().unwrap().get(&id).cloned().ok_or("job_gone")?;
        match (handle, action) {
            (Handle::Ops(c), ControlAction::Pause) => c.pause(),
            (Handle::Ops(c), ControlAction::Resume) => c.resume(),
            (Handle::Ops(c), ControlAction::Cancel) => c.cancel(),
            (Handle::Flag(f), ControlAction::Cancel) => f.store(true, Ordering::Relaxed),
            (Handle::Flag(_), _) => return Err("pause_unsupported".into()),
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use dux_core::{Entry, EntryKind};

    fn listing(dir: &std::path::Path, names: &[&str]) -> Listing {
        Listing {
            archive: None,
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
}
