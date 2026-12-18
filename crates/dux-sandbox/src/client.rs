//! Lado de la aplicación: lanza el proceso auxiliar y espera su respuesta.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use dux_archive::{ArchiveError, Progress};

use crate::protocol::{Event, Reply, Request};

static PROGRAM: OnceLock<PathBuf> = OnceLock::new();

const POLL: Duration = Duration::from_millis(50);
/// Tiempo que se espera a que el auxiliar pare solo antes de matarlo.
const GRACE: Duration = Duration::from_secs(3);

/// Programa que se ejecuta con [`crate::FLAG`] para atender las peticiones; normalmente la
/// propia aplicación. Solo se puede fijar una vez.
pub fn use_program(program: PathBuf) {
    let _ = PROGRAM.set(program);
}

/// Atiende la petición en el proceso auxiliar configurado o, si no hay, en este.
pub fn call(request: &Request, cancel: &AtomicBool, progress: &mut dyn FnMut(&Progress)) -> Result<Reply, ArchiveError> {
    call_with(PROGRAM.get().map(PathBuf::as_path), request, cancel, progress)
}

/// Como [`call`], con el programa explícito (`None` atiende en este proceso).
pub fn call_with(program: Option<&Path>, request: &Request, cancel: &AtomicBool, progress: &mut dyn FnMut(&Progress)) -> Result<Reply, ArchiveError> {
    let Some(program) = program else {
        return crate::worker::handle(request, cancel, progress);
    };
    let line = serde_json::to_string(request).map_err(|e| ArchiveError::Io(e.to_string()))?;
    let mut child = Command::new(program)
        .arg(crate::FLAG)
        .env_clear()
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut stdin = child.stdin.take().ok_or(ArchiveError::Crashed)?;
    let stdout = child.stdout.take().ok_or(ArchiveError::Crashed)?;
    if writeln!(stdin, "{line}").and_then(|()| stdin.flush()).is_err() {
        let _ = child.kill();
        let _ = child.wait();
        return Err(ArchiveError::Crashed);
    }
    let (tx, rx) = channel::<Event>();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            let Ok(event) = serde_json::from_str::<Event>(&line) else { break };
            if tx.send(event).is_err() {
                break;
            }
        }
    });
    let mut cancel_sent: Option<Instant> = None;
    let result = loop {
        if cancel.load(Ordering::Relaxed) {
            match cancel_sent {
                None => {
                    let _ = writeln!(stdin, "cancel").and_then(|()| stdin.flush());
                    cancel_sent = Some(Instant::now());
                }
                Some(at) if at.elapsed() > GRACE => {
                    let _ = child.kill();
                    break Err(ArchiveError::Cancelled);
                }
                Some(_) => {}
            }
        }
        match rx.recv_timeout(POLL) {
            Ok(Event::Progress(p)) => progress(&p),
            Ok(Event::Done(reply)) => break Ok(reply),
            Ok(Event::Failed(code)) => break Err(ArchiveError::from_code(&code)),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break Err(if cancel_sent.is_some() { ArchiveError::Cancelled } else { ArchiveError::Crashed }),
        }
    };
    drop(stdin);
    let _ = child.wait();
    let _ = reader.join();
    result
}
