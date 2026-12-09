//! Caché en memoria de tamaños de carpeta ya calculados.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use super::scan::{SizeNode, Sizes};

#[derive(Default)]
struct Inner {
    entries: HashMap<PathBuf, (Sizes, u64)>,
    clock: u64,
}

/// Tamaños por ruta de carpeta, compartible entre hilos. Las rutas se comparan tal cual: quien
/// llama debe usar siempre la misma forma de escribirlas.
pub struct UsageCache {
    capacity: usize,
    inner: Mutex<Inner>,
}

impl UsageCache {
    pub fn new(capacity: usize) -> Self {
        Self { capacity: capacity.max(1), inner: Mutex::default() }
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn len(&self) -> usize {
        self.inner().entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn get(&self, dir: &Path) -> Option<Sizes> {
        self.inner().entries.get(dir).map(|(sizes, _)| *sizes)
    }

    /// Guarda un tamaño. Al llenarse se descarta la cuarta parte más antigua.
    pub fn insert(&self, dir: &Path, sizes: Sizes) {
        let mut inner = self.inner();
        inner.clock += 1;
        let stamp = inner.clock;
        inner.entries.insert(dir.to_path_buf(), (sizes, stamp));
        if inner.entries.len() > self.capacity {
            let mut stamps: Vec<u64> = inner.entries.values().map(|(_, stamp)| *stamp).collect();
            stamps.sort_unstable();
            let cutoff = stamps[stamps.len() / 4];
            inner.entries.retain(|_, (_, stamp)| *stamp > cutoff);
        }
    }

    /// Guarda la raíz de un recorrido y todas las carpetas que su árbol conserva.
    pub fn insert_tree(&self, root: &Path, node: &SizeNode) {
        let mut pending = vec![(root.to_path_buf(), node)];
        while let Some((path, node)) = pending.pop() {
            if node.is_dir {
                self.insert(&path, node.sizes);
                pending.extend(node.children.iter().map(|child| (path.join(&child.name), child)));
            }
        }
    }

    /// Algo cambió en `path`: se olvidan su tamaño, el de todo lo que tiene dentro y el de
    /// todas las carpetas que lo contienen, porque sus totales ya no valen.
    pub fn invalidate(&self, path: &Path) {
        self.inner().entries.retain(|known, _| !known.starts_with(path) && !path.starts_with(known));
    }

    pub fn clear(&self) {
        self.inner().entries.clear();
    }
}
