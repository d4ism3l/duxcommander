//! Vigilancia de las carpetas abiertas en los paneles. Los cambios se agrupan durante 300 ms y
//! se avisa a la interfaz con el evento `dux://changed` y la lista de carpetas afectadas; los
//! índices de nombres releen esas carpetas.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use notify::{RecommendedWatcher, RecursiveMode, Watcher as _};
use tauri::{AppHandle, Emitter, Manager};

use crate::nameindex::Indexes;

const QUIET: Duration = Duration::from_millis(300);

pub struct Watcher {
    inner: Mutex<Inner>,
}

struct Inner {
    watcher: Option<RecommendedWatcher>,
    watched: HashSet<PathBuf>,
}

impl Watcher {
    pub fn new(app: AppHandle) -> Self {
        let (tx, rx) = mpsc::channel::<PathBuf>();
        let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            let Ok(event) = event else { return };
            if matches!(event.kind, notify::EventKind::Access(_)) {
                return;
            }
            for path in event.paths {
                if let Some(dir) = path.parent() {
                    let _ = tx.send(dir.to_path_buf());
                }
                let _ = tx.send(path);
            }
        })
        .ok();

        std::thread::spawn(move || {
            let mut dirty: HashSet<PathBuf> = HashSet::new();
            loop {
                match rx.recv_timeout(if dirty.is_empty() { Duration::from_secs(3600) } else { QUIET }) {
                    Ok(path) => {
                        dirty.insert(path);
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        if !dirty.is_empty() {
                            let changed: Vec<PathBuf> = dirty.drain().collect();
                            let _ = app.emit("dux://changed", changed.iter().map(|p| p.to_string_lossy().into_owned()).collect::<Vec<_>>());
                            if let Some(indexes) = app.try_state::<Arc<Indexes>>() {
                                indexes.refresh(&changed);
                            }
                        }
                    }
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
        });

        Self { inner: Mutex::new(Inner { watcher, watched: HashSet::new() }) }
    }

    /// Sustituye el conjunto de carpetas vigiladas (sin subcarpetas).
    pub fn set(&self, paths: HashSet<PathBuf>) {
        let mut inner = self.inner.lock().unwrap();
        let Inner { watcher, watched } = &mut *inner;
        let Some(watcher) = watcher.as_mut() else { return };
        for gone in watched.difference(&paths) {
            let _ = watcher.unwatch(gone);
        }
        let mut now = HashSet::new();
        for path in paths {
            if watched.contains(&path) || watcher.watch(&path, RecursiveMode::NonRecursive).is_ok() {
                now.insert(path);
            }
        }
        *watched = now;
    }
}
