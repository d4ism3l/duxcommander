//! Runtime de tokio privado de la crate y el puente entre la API síncrona y los futuros.

use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::runtime::Runtime;

use crate::SshError;

const TICK: Duration = Duration::from_millis(25);

pub(crate) fn new_runtime() -> Result<Arc<Runtime>, SshError> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("dux-ssh")
        .enable_all()
        .build()
        .map(Arc::new)
        .map_err(|_| SshError::Io("runtime".into()))
}

/// Límites de una espera: tiempo máximo, cancelación y una pausa del reloj mientras se espera
/// una respuesta del usuario (`paused`), que no debe contar como tiempo de red.
#[derive(Clone, Copy, Default)]
pub(crate) struct Limits<'a> {
    pub timeout: Option<Duration>,
    pub cancel: Option<&'a AtomicBool>,
    pub paused: Option<&'a AtomicBool>,
}

impl<'a> Limits<'a> {
    pub fn timeout(timeout: Duration) -> Self {
        Limits { timeout: Some(timeout), cancel: None, paused: None }
    }

    pub fn with_cancel(mut self, cancel: &'a AtomicBool) -> Self {
        self.cancel = Some(cancel);
        self
    }

    pub fn with_pause(mut self, paused: &'a AtomicBool) -> Self {
        self.paused = Some(paused);
        self
    }
}

/// Ejecuta `future` hasta el final bloqueando el hilo que llama, que no puede ser uno del
/// runtime. Devuelve `timeout` o `cancelled` si se agota el límite antes.
pub(crate) fn block<F: Future>(rt: &Runtime, limits: Limits<'_>, future: F) -> Result<F::Output, SshError> {
    rt.block_on(async move {
        tokio::pin!(future);
        let mut spent = Duration::ZERO;
        loop {
            tokio::select! {
                biased;
                output = &mut future => return Ok(output),
                _ = tokio::time::sleep(TICK) => {
                    if limits.cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                        return Err(SshError::Cancelled);
                    }
                    if !limits.paused.is_some_and(|p| p.load(Ordering::Relaxed)) {
                        spent += TICK;
                    }
                    if limits.timeout.is_some_and(|t| spent >= t) {
                        return Err(SshError::Timeout);
                    }
                }
            }
        }
    })
}
