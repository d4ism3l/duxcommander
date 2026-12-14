//! Arrastrar ficheros entre la ventana y otras aplicaciones: sacar las entradas de un listado
//! local con el arrastre nativo, y convertir en listado las rutas que se sueltan en la ventana.

use std::path::PathBuf;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};

use crate::listing::{self, Listings};

/// Fin de un arrastre hacia fuera: qué hizo el destino y, si no pudo empezar, por qué.
#[derive(Debug, Clone, Serialize)]
struct DragEnd {
    outcome: &'static str,
    error: Option<String>,
}

fn finish(app: &AppHandle, outcome: dux_platform::dragout::Outcome, error: Option<String>) {
    let _ = app.emit("dux://drag-end", DragEnd { outcome: outcome.as_str(), error });
}

/// Rutas en disco de las entradas `indices` de un listado local (ni comprimido ni servidor).
fn local_paths(app: &AppHandle, id: u64, indices: &[u32]) -> Result<Vec<PathBuf>, String> {
    let listing = app.state::<Listings>().get(id)?;
    if listing.archive.is_some() {
        return Err("inside_archive".to_owned());
    }
    listing.require_local()?;
    let paths: Vec<PathBuf> = indices.iter().filter_map(|&i| listing.entries.get(i as usize)).map(|e| listing.dir.join(&e.name)).collect();
    if paths.is_empty() {
        return Err("nothing_selected".to_owned());
    }
    Ok(paths)
}

/// Empieza a arrastrar fuera de la ventana las entradas `indices` del listado `id`. El final llega
/// como evento `dux://drag-end`.
#[tauri::command]
pub fn dux_drag_start(app: AppHandle, window: WebviewWindow, id: u64, indices: Vec<u32>) -> Result<(), String> {
    let paths = local_paths(&app, id, &indices)?;
    let handle = app.clone();
    app.run_on_main_thread(move || run(handle, window, paths)).map_err(|e| e.to_string())
}

#[cfg(target_os = "linux")]
fn run(app: AppHandle, window: WebviewWindow, paths: Vec<PathBuf>) {
    let done = app.clone();
    let started = window
        .gtk_window()
        .map_err(|e| e.to_string())
        .and_then(|w| dux_platform::dragout::start(&w, &paths, move |outcome| finish(&done, outcome, None)));
    if let Err(e) = started {
        finish(&app, dux_platform::dragout::Outcome::None, Some(e));
    }
}

#[cfg(windows)]
fn run(app: AppHandle, _window: WebviewWindow, paths: Vec<PathBuf>) {
    match dux_platform::dragout::start(&paths) {
        Ok(outcome) => finish(&app, outcome, None),
        Err(e) => finish(&app, dux_platform::dragout::Outcome::None, Some(e)),
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
fn run(app: AppHandle, _window: WebviewWindow, _paths: Vec<PathBuf>) {
    finish(&app, dux_platform::dragout::Outcome::None, Some("unsupported".to_owned()));
}

/// Listado con los ficheros soltados en la ventana desde otra aplicación, para copiarlos o moverlos.
#[tauri::command]
pub async fn dux_drop_source(app: AppHandle, paths: Vec<String>, options: listing::ListOptions) -> Result<listing::DroppedInfo, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let paths: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
        listing::open_dropped(&app.state::<Listings>(), &paths, options)
    })
    .await
    .map_err(|e| e.to_string())?
}
