//! Historial de trabajos de la cola ya terminados: se conserva entre sesiones para consultarlos y
//! volver a intentar lo que falló.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::ops::ConflictDto;
use crate::queue::{BatchItems, BatchKind, ItemState, JobDto, JobFull};

/// Trabajos que se conservan.
pub const KEEP: usize = 50;
/// Elementos por trabajo que se guardan en disco; del resto solo cuenta el resumen.
pub const ITEMS_ON_DISK: usize = 1000;
/// Rutas fallidas por lote que se guardan para reintentar.
pub const RETRY_MAX: usize = 5000;
const FILE_MAX: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RetryBatch {
    pub kind: BatchKind,
    pub dest_dir: PathBuf,
    pub conflict: ConflictDto,
    pub paths: Vec<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    pub id: u64,
    pub job: JobDto,
    pub items: Vec<BatchItems>,
    /// La lista de elementos está recortada (solo se ve el resumen y lo que falló).
    pub truncated: bool,
    pub retry: Vec<RetryBatch>,
}

/// Lo que se manda a la lista del historial: el resumen sin elementos.
#[derive(Debug, Clone, Serialize)]
pub struct Summary {
    pub id: u64,
    pub job: JobDto,
    pub failed: usize,
}

impl Entry {
    pub fn from_full(id: u64, full: JobFull, conflicts: &[(u64, BatchKind, PathBuf, ConflictDto)]) -> Self {
        let retry = full
            .items
            .iter()
            .filter_map(|b| {
                let (_, kind, dest_dir, conflict) = conflicts.iter().find(|c| c.0 == b.batch)?;
                let paths: Vec<PathBuf> = b.items.iter().filter(|i| matches!(i.state, ItemState::Error | ItemState::Cancelled)).take(RETRY_MAX).map(|i| PathBuf::from(&i.path)).collect();
                (!paths.is_empty()).then(|| RetryBatch { kind: *kind, dest_dir: dest_dir.clone(), conflict: *conflict, paths })
            })
            .collect();
        let mut job = full.job;
        job.free = None;
        job.ask = None;
        job.current.clear();
        Self { id, job, items: full.items, truncated: false, retry }
    }

    pub fn summary(&self) -> Summary {
        Summary { id: self.id, job: self.job.clone(), failed: self.retry.iter().map(|r| r.paths.len()).sum() }
    }

    /// La copia que se guarda en disco: sin lo quitado y, si es muy larga, solo lo que no se copió.
    fn for_disk(&self) -> Self {
        let count: usize = self.items.iter().map(|b| b.items.len()).sum();
        let mut out = self.clone();
        for batch in &mut out.items {
            batch.items.retain(|i| i.state != ItemState::Removed);
            batch.pending.clear();
        }
        if count > ITEMS_ON_DISK {
            out.truncated = true;
            let mut left = ITEMS_ON_DISK;
            for batch in &mut out.items {
                batch.items.retain(|i| !matches!(i.state, ItemState::Done | ItemState::Skipped));
                batch.items.truncate(left);
                left -= batch.items.len();
            }
        }
        out
    }
}

#[derive(Default)]
pub struct History {
    path: Option<PathBuf>,
    entries: VecDeque<Entry>,
    next: u64,
}

impl History {
    pub fn load(path: PathBuf) -> Self {
        let entries: VecDeque<Entry> = std::fs::metadata(&path)
            .ok()
            .filter(|m| m.len() <= FILE_MAX)
            .and_then(|_| std::fs::read(&path).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let next = entries.iter().map(|e| e.id).max().unwrap_or(0);
        Self { path: Some(path), entries, next }
    }

    pub fn next_id(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    pub fn push(&mut self, entry: Entry) {
        self.entries.push_front(entry);
        self.entries.truncate(KEEP);
        self.save();
    }

    pub fn list(&self) -> Vec<Summary> {
        self.entries.iter().map(Entry::summary).collect()
    }

    pub fn get(&self, id: u64) -> Option<&Entry> {
        self.entries.iter().find(|e| e.id == id)
    }

    pub fn remove(&mut self, id: Option<u64>) {
        self.entries.retain(|e| id.is_some_and(|id| id != e.id));
        self.save();
    }

    fn save(&self) {
        let Some(path) = &self.path else { return };
        let disk: Vec<Entry> = self.entries.iter().map(Entry::for_disk).collect();
        let Ok(bytes) = serde_json::to_vec(&disk) else { return };
        write_atomic(path, &bytes);
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) {
    if let Some(dir) = path.parent() {
        let _ = crate::dirs::create_private_dir(dir);
    }
    let tmp = path.with_extension("tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut options = std::fs::File::options();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let written = options.open(&tmp).and_then(|mut file| std::io::Write::write_all(&mut file, bytes));
    if written.is_ok() {
        let _ = std::fs::rename(&tmp, path);
    } else {
        let _ = std::fs::remove_file(&tmp);
    }
}
