//! Lado del proceso auxiliar: atiende una petición y termina.

use std::io::{BufRead, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use dux_archive::{Archive, ArchiveError, OpenOptions, Progress};
use zeroize::Zeroize;

use crate::protocol::{Event, ImagePurpose, ImageReply, Listing, Reply, Request};

const PROGRESS_EVERY: Duration = Duration::from_millis(100);

fn open(path: &std::path::Path, password: &Option<String>, cancel: &AtomicBool) -> Result<Archive, ArchiveError> {
    Archive::open(path, &OpenOptions { password: password.clone(), ..OpenOptions::default() }, cancel)
}

/// Atiende una petición en este proceso.
pub fn handle(request: &Request, cancel: &AtomicBool, progress: &mut dyn FnMut(&Progress)) -> Result<Reply, ArchiveError> {
    run(request, None, cancel, progress).map_err(|code| ArchiveError::from_code(&code))
}

/// Como [`handle`], con el error como código de `dux-archive` o de `dux-view`; `created` es el
/// fichero de salida de `ExtractOne` o `Image` si ya se abrió.
pub(crate) fn run(request: &Request, created: Option<std::fs::File>, cancel: &AtomicBool, progress: &mut dyn FnMut(&Progress)) -> Result<Reply, String> {
    match request {
        Request::Image { path, max_px, purpose, out } => image(path, *max_px, *purpose, out, created).map_err(|e| e.code()),
        Request::Markdown { text } => Ok(Reply::Html(dux_view::markdown_html(text))),
        _ => archive_request(request, created, cancel, progress).map_err(|e| e.code()),
    }
}

/// Tope de memoria de una miniatura: más bajo que el del visor porque se piden muchas a la vez.
const THUMBNAIL_ALLOC: u64 = 256 * 1024 * 1024;

fn image(path: &std::path::Path, max_px: u32, purpose: ImagePurpose, out: &std::path::Path, created: Option<std::fs::File>) -> Result<Reply, dux_view::ViewError> {
    let mut file = match created {
        Some(file) => file,
        None => std::fs::File::options().write(true).create_new(true).open(out)?,
    };
    let limits = match purpose {
        ImagePurpose::Thumbnail => dux_view::Limits { max_image_alloc: THUMBNAIL_ALLOC, ..dux_view::Limits::default() },
        ImagePurpose::View => dux_view::Limits::default(),
    };
    let reply = match purpose {
        ImagePurpose::Thumbnail => {
            let png = dux_view::thumbnail(path, max_px, &limits)?;
            file.write_all(&png)?;
            ImageReply { width: 0, height: 0, shown_width: 0, shown_height: 0, mime: "image/png".to_owned() }
        }
        ImagePurpose::View => {
            let pic = dux_view::picture(path, max_px, &limits)?;
            file.write_all(&pic.png)?;
            ImageReply { width: pic.info.width, height: pic.info.height, shown_width: pic.width, shown_height: pic.height, mime: pic.info.format.mime().to_owned() }
        }
    };
    Ok(Reply::Image(reply))
}

fn archive_request(request: &Request, created: Option<std::fs::File>, cancel: &AtomicBool, progress: &mut dyn FnMut(&Progress)) -> Result<Reply, ArchiveError> {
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
            let mut file = match created {
                Some(file) => file,
                None => std::fs::File::options().write(true).create_new(true).open(out)?,
            };
            let archive = open(path, password, cancel)?;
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
        Request::Image { .. } | Request::Markdown { .. } => Err(ArchiveError::UnsupportedFeature),
    }
}

/// Lo que hay que crear antes del encierro, que ya no deja crear nada fuera del destino: la
/// carpeta de `Extract` y el fichero de `ExtractOne` o `Image`.
fn prepare(request: &Request) -> Result<Option<std::fs::File>, ArchiveError> {
    match request {
        Request::Extract { dest, .. } => {
            std::fs::create_dir_all(dest)?;
            Ok(None)
        }
        Request::ExtractOne { out, .. } | Request::Image { out, .. } => Ok(Some(std::fs::File::options().write(true).create_new(true).open(out)?)),
        _ => Ok(None),
    }
}

fn send(out: &mut impl Write, event: &Event) -> bool {
    serde_json::to_string(event).is_ok_and(|line| writeln!(out, "{line}").and_then(|()| out.flush()).is_ok())
}

/// Punto de entrada del proceso auxiliar: lee una petición de la entrada estándar, la atiende
/// y escribe el progreso y el resultado. Devuelve el código de salida.
pub fn serve() -> i32 {
    let stdin = std::io::stdin();
    let mut first = String::new();
    if stdin.lock().read_line(&mut first).is_err() {
        return 2;
    }
    let parsed = serde_json::from_str::<Request>(&first);
    first.zeroize();
    let Ok(mut request) = parsed else {
        return 2;
    };
    crate::limits::apply(request.cpu_limit());
    let created = match prepare(&request) {
        Ok(created) => created,
        Err(error) => {
            request.wipe();
            return if send(&mut std::io::stdout().lock(), &Event::Failed(error.code())) { 0 } else { 1 };
        }
    };
    if crate::confine::apply(&crate::confine::Plan::for_request(&request, &std::env::temp_dir())).is_err() {
        request.wipe();
        return if send(&mut std::io::stdout().lock(), &Event::Failed(ArchiveError::Unisolated.code())) { 0 } else { 1 };
    }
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
    let event = match run(&request, created, &cancel, &mut report) {
        Ok(reply) => Event::Done(reply),
        Err(code) => Event::Failed(code),
    };
    request.wipe();
    if send(&mut stdout.lock(), &event) { 0 } else { 1 }
}
