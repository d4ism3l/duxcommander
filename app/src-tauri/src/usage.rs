//! Uso de disco: escaneo en segundo plano con progreso y mapa de árbol de cualquier carpeta
//! del árbol escaneado, sin volver a leer el disco.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dux_extras::usage::{self, CellKind, Rect, ScanEvent, ScanOptions, SizeNode, TreemapOptions};
use serde::Serialize;

/// Escaneos que se conservan; al pasar, se descarta el más antiguo.
const KEEP: usize = 4;
const PROGRESS_EVERY: Duration = Duration::from_millis(150);

struct Scan {
    root: PathBuf,
    tree: Option<Arc<SizeNode>>,
    cancel: Arc<AtomicBool>,
}

#[derive(Default)]
pub struct Usage {
    next: AtomicU64,
    scans: Mutex<HashMap<u64, Scan>>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UsageMsg {
    Progress { files: u64, dirs: u64, bytes: u64, errors: u64 },
    Done { bytes: u64, files: u64, dirs: u64, errors: u64 },
    Cancelled,
    Failed { code: String },
}

#[derive(Debug, Serialize)]
pub struct CellDto {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub depth: usize,
    pub path: Vec<String>,
    pub size: u64,
    /// `dir`, `file` u `other`.
    pub kind: &'static str,
    /// Elementos agrupados en una celda `other`.
    pub count: u64,
    pub leaf: bool,
}

#[derive(Debug, Serialize)]
pub struct MapDto {
    /// Ruta absoluta de la carpeta dibujada.
    pub path: String,
    pub size: u64,
    pub files: u64,
    pub dirs: u64,
    pub errors: u64,
    pub cells: Vec<CellDto>,
    /// Espacio del volumen, si el sistema lo da.
    pub volume_total: Option<u64>,
    pub volume_available: Option<u64>,
}

impl Usage {
    /// Empieza a escanear `root` en otro hilo; `emit` recibe el progreso y el final.
    pub fn start(self: &Arc<Self>, root: PathBuf, emit: impl Fn(UsageMsg) + Send + Sync + 'static) -> u64 {
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let cancel = Arc::new(AtomicBool::new(false));
        {
            let mut scans = self.scans.lock().unwrap();
            while scans.len() >= KEEP {
                let Some(&old) = scans.keys().min() else { break };
                if let Some(s) = scans.remove(&old) {
                    s.cancel.store(true, Ordering::Relaxed);
                }
            }
            scans.insert(id, Scan { root: root.clone(), tree: None, cancel: cancel.clone() });
        }
        let me = self.clone();
        std::thread::spawn(move || {
            let last = Mutex::new(Instant::now() - PROGRESS_EVERY);
            let on_event = |event: ScanEvent| {
                if let ScanEvent::Progress(p) = event {
                    let mut last = last.lock().unwrap();
                    if last.elapsed() >= PROGRESS_EVERY {
                        *last = Instant::now();
                        emit(UsageMsg::Progress { files: p.files, dirs: p.dirs, bytes: p.bytes, errors: p.errors });
                    }
                }
            };
            let options = ScanOptions { tree_depth: 6, max_children: 300, ..ScanOptions::default() };
            match usage::scan(&root, &options, &cancel, &on_event) {
                _ if cancel.load(Ordering::Relaxed) => {
                    me.scans.lock().unwrap().remove(&id);
                    emit(UsageMsg::Cancelled);
                }
                Ok(tree) => {
                    let s = tree.sizes;
                    if let Some(scan) = me.scans.lock().unwrap().get_mut(&id) {
                        scan.tree = Some(Arc::new(tree));
                    }
                    emit(UsageMsg::Done { bytes: s.apparent, files: s.files, dirs: s.dirs, errors: s.errors });
                }
                Err(e) => {
                    me.scans.lock().unwrap().remove(&id);
                    emit(UsageMsg::Failed { code: e.code() });
                }
            }
        });
        id
    }

    pub fn cancel(&self, id: u64) {
        if let Some(s) = self.scans.lock().unwrap().get(&id) {
            s.cancel.store(true, Ordering::Relaxed);
        }
    }

    pub fn discard(&self, id: u64) {
        if let Some(s) = self.scans.lock().unwrap().remove(&id) {
            s.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// Mapa de árbol de la carpeta `sub` (nombres desde la raíz escaneada) en `w`×`h`.
    pub fn map(&self, id: u64, sub: &[String], w: f64, h: f64, depth: usize) -> Result<MapDto, String> {
        let (root, tree) = {
            let scans = self.scans.lock().unwrap();
            let scan = scans.get(&id).ok_or("scan_gone")?;
            (scan.root.clone(), scan.tree.clone().ok_or("scan_running")?)
        };
        let node = descend(&tree, sub).ok_or("not_found")?;
        let bounds = Rect::new(0.0, 0.0, w.clamp(10.0, 10_000.0), h.clamp(10.0, 10_000.0));
        let options = TreemapOptions { max_depth: depth.clamp(1, 4), max_cells: 1_500, ..TreemapOptions::default() };
        let cells = usage::treemap(node, bounds, &options)
            .into_iter()
            .map(|c| {
                let (kind, count) = match c.kind {
                    CellKind::Dir => ("dir", 0),
                    CellKind::File => ("file", 0),
                    CellKind::Other { count } => ("other", count),
                };
                CellDto {
                    x: c.rect.x,
                    y: c.rect.y,
                    w: c.rect.w,
                    h: c.rect.h,
                    depth: c.depth,
                    path: c.path.iter().map(|p| p.to_string_lossy().into_owned()).collect(),
                    size: c.size,
                    kind,
                    count,
                    leaf: c.leaf,
                }
            })
            .collect();
        let path = sub.iter().fold(root.clone(), |p, n| p.join(n));
        let volume = usage::volume_space(&root).ok();
        Ok(MapDto {
            path: path.to_string_lossy().into_owned(),
            size: node.sizes.apparent,
            files: node.sizes.files,
            dirs: node.sizes.dirs,
            errors: node.sizes.errors,
            cells,
            volume_total: volume.map(|v| v.total),
            volume_available: volume.map(|v| v.available),
        })
    }
}

fn descend<'a>(mut node: &'a SizeNode, sub: &[String]) -> Option<&'a SizeNode> {
    for name in sub {
        let name = OsString::from(name);
        node = node.children.iter().find(|c| c.is_dir && c.name == name)?;
    }
    Some(node)
}

/// Comprueba que la raíz a escanear es una carpeta.
pub fn check_root(path: &Path) -> Result<PathBuf, String> {
    let meta = std::fs::metadata(path).map_err(|e| crate::attrs::code(&e))?;
    if !meta.is_dir() {
        return Err("not_a_directory".to_owned());
    }
    Ok(path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn scans_and_maps_subfolders() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("a/b")).unwrap();
        std::fs::write(tmp.path().join("a/b/big.bin"), vec![0u8; 50_000]).unwrap();
        std::fs::write(tmp.path().join("small.txt"), b"hola").unwrap();
        let usage = Arc::new(Usage::default());
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let id = usage.start(tmp.path().to_path_buf(), move |m| tx.lock().unwrap().send(m).unwrap());
        let done = loop {
            match rx.recv_timeout(Duration::from_secs(10)).unwrap() {
                UsageMsg::Progress { .. } => continue,
                m => break m,
            }
        };
        assert!(matches!(done, UsageMsg::Done { files: 2, .. }), "{done:?}");
        let map = usage.map(id, &[], 400.0, 300.0, 2).unwrap();
        assert_eq!(map.size, 50_004);
        assert!(map.cells.iter().any(|c| c.path == ["a"] && c.kind == "dir"));
        let sub = usage.map(id, &["a".to_owned()], 400.0, 300.0, 2).unwrap();
        assert!(sub.cells.iter().any(|c| c.path == ["b", "big.bin"] && c.kind == "file"));
        assert_eq!(usage.map(id, &["nope".to_owned()], 400.0, 300.0, 2).unwrap_err(), "not_found");
        usage.discard(id);
        assert_eq!(usage.map(id, &[], 400.0, 300.0, 2).unwrap_err(), "scan_gone");
    }
}
