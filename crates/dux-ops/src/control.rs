use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

/// Motivo por el que un trabajo se detiene antes de acabar: lo canceló el usuario, o un fallo
/// inyectado en pruebas lo abortó dejando el estado tal cual, como haría un corte de luz.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Halt {
    Cancelled,
    Aborted,
}

#[derive(Default)]
struct State {
    paused: bool,
    cancelled: bool,
}

/// Pausa y cancelación de un trabajo en curso, compartidas entre el hilo que trabaja y la interfaz.
#[derive(Default)]
pub struct Control {
    state: Mutex<State>,
    wake: Condvar,
}

impl Control {
    pub fn pause(&self) {
        self.state.lock().unwrap().paused = true;
    }

    pub fn resume(&self) {
        self.state.lock().unwrap().paused = false;
        self.wake.notify_all();
    }

    pub fn cancel(&self) {
        self.state.lock().unwrap().cancelled = true;
        self.wake.notify_all();
    }

    pub fn is_paused(&self) -> bool {
        self.state.lock().unwrap().paused
    }

    pub fn is_cancelled(&self) -> bool {
        self.state.lock().unwrap().cancelled
    }

    /// Espera mientras el trabajo esté en pausa y devuelve error si se canceló.
    pub(crate) fn check(&self) -> Result<(), Halt> {
        let mut state = self.state.lock().unwrap();
        while state.paused && !state.cancelled {
            state = self.wake.wait(state).unwrap();
        }
        if state.cancelled { Err(Halt::Cancelled) } else { Ok(()) }
    }

    /// Duerme `time` como mucho; una cancelación lo interrumpe al instante y una pausa lo alarga
    /// hasta que se reanude.
    pub(crate) fn sleep(&self, time: Duration) -> Result<(), Halt> {
        let deadline = Instant::now() + time;
        let mut state = self.state.lock().unwrap();
        loop {
            if state.cancelled {
                return Err(Halt::Cancelled);
            }
            if state.paused {
                state = self.wake.wait(state).unwrap();
                continue;
            }
            let now = Instant::now();
            if now >= deadline {
                return Ok(());
            }
            state = self.wake.wait_timeout(state, deadline - now).unwrap().0;
        }
    }
}
