//! Lado de la aplicación: lanza el proceso auxiliar y espera su respuesta.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use dux_archive::{ArchiveError, Progress};
use zeroize::Zeroize;

use crate::protocol::{Event, Reply, Request};

static PROGRAM: OnceLock<PathBuf> = OnceLock::new();
static REQUIRED: AtomicBool = AtomicBool::new(false);
static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

const POLL: Duration = Duration::from_millis(50);
/// Tiempo que se espera a que el auxiliar pare solo antes de matarlo.
const GRACE: Duration = Duration::from_secs(3);

/// Programa que se ejecuta con [`crate::FLAG`] para atender las peticiones; normalmente la
/// propia aplicación. Solo se puede fijar una vez.
pub fn use_program(program: PathBuf) {
    let _ = PROGRAM.set(program);
}

/// Sin programa configurado, [`call`] falla con [`ArchiveError::Unisolated`] en lugar de leer
/// el comprimido en este proceso.
pub fn require_isolation() {
    REQUIRED.store(true, Ordering::Relaxed);
}

/// Atiende la petición en el proceso auxiliar configurado o, si no hay, en este.
pub fn call(request: &Request, cancel: &AtomicBool, progress: &mut dyn FnMut(&Progress)) -> Result<Reply, ArchiveError> {
    call_code(request, cancel, progress).map_err(|code| ArchiveError::from_code(&code))
}

/// Como [`call`], con el error como código tal cual llega: de `dux-archive` o, en las
/// peticiones de imagen, de `dux-view`.
pub fn call_code(request: &Request, cancel: &AtomicBool, progress: &mut dyn FnMut(&Progress)) -> Result<Reply, String> {
    let program = PROGRAM.get().map(PathBuf::as_path);
    if program.is_none() && REQUIRED.load(Ordering::Relaxed) {
        return Err(ArchiveError::Unisolated.code());
    }
    call_code_with(program, request, cancel, progress)
}

/// Carpeta temporal solo para un proceso auxiliar (0700); se borra al soltarla.
struct PrivateTemp(PathBuf);

impl PrivateTemp {
    fn new() -> std::io::Result<PrivateTemp> {
        let path = std::env::temp_dir().join(format!("dux-sandbox-{}-{}", std::process::id(), NEXT_TEMP.fetch_add(1, Ordering::Relaxed)));
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(&path)?;
        Ok(PrivateTemp(path))
    }
}

impl Drop for PrivateTemp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Como [`call`], con el programa explícito (`None` atiende en este proceso).
pub fn call_with(program: Option<&Path>, request: &Request, cancel: &AtomicBool, progress: &mut dyn FnMut(&Progress)) -> Result<Reply, ArchiveError> {
    call_code_with(program, request, cancel, progress).map_err(|code| ArchiveError::from_code(&code))
}

/// Como [`call_code`], con el programa explícito.
pub fn call_code_with(program: Option<&Path>, request: &Request, cancel: &AtomicBool, progress: &mut dyn FnMut(&Progress)) -> Result<Reply, String> {
    let Some(program) = program else {
        return crate::worker::run(request, None, cancel, progress);
    };
    let result = PrivateTemp::new().map_err(|e| ArchiveError::from(e).code()).and_then(|temp| run_child(program, request, &temp.0, cancel, progress).map_err(|e| e.code_string()));
    if result.is_err()
        && let Request::ExtractOne { out, .. } | Request::Image { out, .. } = request
    {
        let _ = std::fs::remove_file(out);
    }
    result
}

/// Fallo de una llamada: del propio cliente o un código que mandó el proceso auxiliar.
enum Failure {
    Local(ArchiveError),
    Remote(String),
}

impl Failure {
    fn code_string(self) -> String {
        match self {
            Failure::Local(error) => error.code(),
            Failure::Remote(code) => code,
        }
    }
}

impl From<ArchiveError> for Failure {
    fn from(error: ArchiveError) -> Self {
        Failure::Local(error)
    }
}

impl From<std::io::Error> for Failure {
    fn from(error: std::io::Error) -> Self {
        Failure::Local(error.into())
    }
}

fn run_child(program: &Path, request: &Request, temp: &Path, cancel: &AtomicBool, progress: &mut dyn FnMut(&Progress)) -> Result<Reply, Failure> {
    let mut line = serde_json::to_string(request).map_err(|e| ArchiveError::Io(e.to_string()))?;
    let mut child = Command::new(program)
        .arg(crate::FLAG)
        .env_clear()
        .env("TMPDIR", temp)
        .current_dir(temp)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut stdin = child.stdin.take().ok_or(ArchiveError::Crashed)?;
    let stdout = child.stdout.take().ok_or(ArchiveError::Crashed)?;
    let written = writeln!(stdin, "{line}").and_then(|()| stdin.flush());
    line.zeroize();
    if written.is_err() {
        let _ = child.kill();
        let _ = child.wait();
        return Err(ArchiveError::Crashed.into());
    }
    let started = Instant::now();
    let limit = request.time_limit();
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
                    break Err(ArchiveError::Cancelled.into());
                }
                Some(_) => {}
            }
        }
        if limit.is_some_and(|limit| started.elapsed() > limit) {
            let _ = child.kill();
            break Err(ArchiveError::TimedOut.into());
        }
        match rx.recv_timeout(POLL) {
            Ok(Event::Progress(p)) => progress(&p),
            Ok(Event::Done(reply)) => break Ok(reply),
            Ok(Event::Failed(code)) => break Err(Failure::Remote(code)),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break Err(if cancel_sent.is_some() { ArchiveError::Cancelled } else { ArchiveError::Crashed }.into()),
        }
    };
    drop(stdin);
    let _ = child.wait();
    let _ = reader.join();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn la_carpeta_temporal_es_privada_y_se_borra() {
        let temp = PrivateTemp::new().unwrap();
        let path = temp.0.clone();
        std::fs::write(path.join("resto"), "x").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o700);
        }
        drop(temp);
        assert!(!path.exists());
    }
}
