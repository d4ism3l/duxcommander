//! Diálogo de propiedades: datos de la entrada y recuento del contenido en segundo plano.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dux_extras::props::{self, Props, Totals};
use serde::Serialize;

const PROGRESS_EVERY: Duration = Duration::from_millis(150);

#[derive(Debug, Serialize)]
pub struct PropsInfo {
    /// Datos de la entrada, si se pidió una sola.
    pub single: Option<Props>,
    pub count: usize,
    /// Carpeta que contiene lo pedido.
    pub dir: String,
    pub volume_total: Option<u64>,
    pub volume_available: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CountMsg {
    Progress { totals: Totals },
    Done { totals: Totals },
    Cancelled,
}

/// Recuentos en marcha, para poder cancelarlos al cerrar el diálogo.
#[derive(Default)]
pub struct Counts {
    next: AtomicU64,
    running: Mutex<HashMap<u64, Arc<AtomicBool>>>,
}

/// Propiedades de `paths`, que están todas en `dir`.
pub fn info(dir: &Path, paths: &[PathBuf]) -> Result<PropsInfo, String> {
    let single = match paths {
        [one] => Some(props::inspect(one).map_err(|e| crate::attrs::code(&e))?),
        _ => None,
    };
    let volume = dux_extras::usage::volume_space(dir).ok();
    Ok(PropsInfo {
        single,
        count: paths.len(),
        dir: dir.to_string_lossy().into_owned(),
        volume_total: volume.map(|v| v.total),
        volume_available: volume.map(|v| v.available),
    })
}

impl Counts {
    /// Cuenta en otro hilo lo que hay en `paths`; `emit` recibe el progreso y el final.
    pub fn start(self: &Arc<Self>, paths: Vec<PathBuf>, emit: impl Fn(CountMsg) + Send + 'static) -> u64 {
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let cancel = Arc::new(AtomicBool::new(false));
        self.running.lock().unwrap().insert(id, cancel.clone());
        let me = self.clone();
        std::thread::spawn(move || {
            let result = props::count(&paths, &cancel, PROGRESS_EVERY, |t| emit(CountMsg::Progress { totals: *t }));
            me.running.lock().unwrap().remove(&id);
            emit(match result {
                Some(totals) => CountMsg::Done { totals },
                None => CountMsg::Cancelled,
            });
        });
        id
    }

    pub fn cancel(&self, id: u64) {
        if let Some(flag) = self.running.lock().unwrap().remove(&id) {
            flag.store(true, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn da_datos_de_una_entrada_y_cuenta_en_segundo_plano() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join("c")).unwrap();
        std::fs::write(tmp.path().join("c/x"), b"12345").unwrap();
        let one = info(tmp.path(), &[tmp.path().join("c")]).unwrap();
        assert_eq!((one.count, one.single.as_ref().map(|p| p.kind)), (1, Some("dir")));
        let two = info(tmp.path(), &[tmp.path().join("c"), tmp.path().join("c/x")]).unwrap();
        assert!(two.single.is_none() && two.count == 2);
        assert_eq!(info(tmp.path(), &[tmp.path().join("no")]).unwrap_err(), "not_found");

        let counts = Arc::new(Counts::default());
        let (tx, rx) = mpsc::channel();
        counts.start(vec![tmp.path().join("c")], move |m| tx.send(m).unwrap());
        let last = rx.iter().find(|m| !matches!(m, CountMsg::Progress { .. })).unwrap();
        match last {
            CountMsg::Done { totals } => assert_eq!((totals.files, totals.dirs, totals.bytes), (1, 0, 5)),
            other => panic!("{other:?}"),
        }
        assert!(counts.running.lock().unwrap().is_empty());
        counts.cancel(99);
    }
}
