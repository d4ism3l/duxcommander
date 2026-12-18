//! Lado del proceso auxiliar: atiende una petición y termina.

use std::io::{BufRead, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use dux_archive::{Archive, ArchiveError, OpenOptions, Progress};

use crate::protocol::{Event, Listing, Reply, Request};

const PROGRESS_EVERY: Duration = Duration::from_millis(100);

fn open(path: &std::path::Path, password: &Option<String>, cancel: &AtomicBool) -> Result<Archive, ArchiveError> {
    Archive::open(path, &OpenOptions { password: password.clone(), ..OpenOptions::default() }, cancel)
}

/// Atiende una petición en este proceso.
pub fn handle(request: &Request, cancel: &AtomicBool, progress: &mut dyn FnMut(&Progress)) -> Result<Reply, ArchiveError> {
    match request {
        Request::Index { path, password } => {
            let archive = open(path, password, cancel)?;
            let (rejected, dropped) = archive.rejected();
            Ok(Reply::Index(Listing {
                format: archive.format(),
                entries: archive.entries().cloned().collect(),
                rejected: rejected.len() as u64 + dropped,
                encrypted: archive.is_encrypted(),
                writable: archive.is_writable(),
                parts: archive.parts().len(),
            }))
        }
        Request::Extract { path, password, selection, dest, options } => {
            let archive = open(path, password, cancel)?;
            let refs: Vec<&str> = selection.iter().map(String::as_str).collect();
            Ok(Reply::Outcome(archive.extract(&refs, dest, options, cancel, progress)?))
        }
        Request::ExtractOne { path, password, inner, out } => {
            let archive = open(path, password, cancel)?;
            let mut file = std::fs::File::options().write(true).create_new(true).open(out)?;
            let written = archive.extract_to_writer(inner, &mut file, password.as_deref(), cancel);
            if written.is_err() {
                drop(file);
                let _ = std::fs::remove_file(out);
            }
            Ok(Reply::Bytes(written?))
        }
        Request::Test { path, password } => {
            let archive = open(path, password, cancel)?;
            Ok(Reply::Test(archive.test(password.as_deref(), cancel, progress)?))
        }
        Request::Edit { path, password, change } => {
            let options = OpenOptions { password: password.clone(), ..OpenOptions::default() };
            Ok(Reply::Outcome(dux_archive::edit(path, change, &options, cancel, progress)?))
        }
    }
}

fn send(out: &mut impl Write, event: &Event) -> bool {
    serde_json::to_string(event).is_ok_and(|line| writeln!(out, "{line}").and_then(|()| out.flush()).is_ok())
}

/// Punto de entrada del proceso auxiliar: lee una petición de la entrada estándar, la atiende
/// y escribe el progreso y el resultado. Devuelve el código de salida.
pub fn serve() -> i32 {
    crate::limits::apply();
    let stdin = std::io::stdin();
    let mut first = String::new();
    if stdin.lock().read_line(&mut first).is_err() {
        return 2;
    }
    let Ok(request) = serde_json::from_str::<Request>(&first) else {
        return 2;
    };
    let cancel = Arc::new(AtomicBool::new(false));
    let watcher = cancel.clone();
    std::thread::spawn(move || {
        let mut line = String::new();
        loop {
            line.clear();
            match std::io::stdin().lock().read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) if line.trim() == "cancel" => break,
                Ok(_) => {}
            }
        }
        watcher.store(true, Ordering::Relaxed);
    });
    let stdout = std::io::stdout();
    let mut last = Instant::now() - PROGRESS_EVERY;
    let mut report = |progress: &Progress| {
        let finished = progress.entries_total > 0 && progress.entries_done >= progress.entries_total;
        if finished || last.elapsed() >= PROGRESS_EVERY {
            last = Instant::now();
            send(&mut stdout.lock(), &Event::Progress(progress.clone()));
        }
    };
    let event = match handle(&request, &cancel, &mut report) {
        Ok(reply) => Event::Done(reply),
        Err(error) => Event::Failed(error.code()),
    };
    if send(&mut stdout.lock(), &event) { 0 } else { 1 }
}
