mod archive;
mod listing;
mod ops;
mod watch;
mod roots;
mod search;
mod settings;
mod view;

use std::path::PathBuf;
use std::sync::Arc;

use dux_vfs::{LocalVfs, Vfs};
use tauri::{AppHandle, Manager, State};
use tauri_plugin_clipboard_manager::ClipboardExt;
use tauri_plugin_opener::OpenerExt;

use listing::{EntryDto, ListOptions, ListingInfo, Listings};
use settings::Settings;

async fn blocking<T, F>(f: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, String> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(f).await.map_err(|_| "task_failed".to_owned())?
}

fn settings_path(app: &AppHandle) -> Result<PathBuf, String> {
    app.path().app_config_dir().map(|d| d.join("settings.toml")).map_err(|_| "no_config_dir".to_owned())
}

/// Abre un listado. El destino es `path` o, si viene `from_id`, la entrada `from_index` de ese
/// listado. `replace` libera el listado anterior de la pestaña.
#[tauri::command]
async fn dux_list_open(
    app: AppHandle,
    path: Option<String>,
    from_id: Option<u64>,
    from_index: Option<usize>,
    options: ListOptions,
    replace: Option<u64>,
    carry: Option<listing::Carry>,
    password: Option<String>,
) -> Result<ListingInfo, String> {
    blocking(move || {
        let listings = app.state::<Listings>();
        let dir = match (from_id, from_index, path) {
            (Some(id), Some(index), _) => listing::child_path(&*listings.get(id)?, index)?.0,
            (_, _, Some(p)) if !p.is_empty() => PathBuf::from(p),
            _ => roots::home_dir(),
        };
        let archives = app.state::<archive::Archives>();
        if let (Some(password), Some((file, _))) = (password.filter(|p| !p.is_empty()), archive::split_virtual(&dir)) {
            archives.remember_password(&file, password);
        }
        let mut info = match listing::open(&listings, &dir, options) {
            Ok(info) => info,
            Err(e @ (dux_vfs::VfsError::NotADirectory | dux_vfs::VfsError::NotFound)) => {
                listing::open_archive(&listings, &archives, &dir, options).map_err(|code| if code == "not_found" { e.code() } else { code })?
            }
            Err(e) => return Err(e.code()),
        };
        if let Some(carry) = carry {
            if let (Ok(old), Ok(new)) = (listings.get(carry.id), listings.get(info.id)) {
                if old.dir == new.dir {
                    (info.selected, info.cursor) = listing::carry_over(&old, &new, &carry);
                }
            }
        }
        if let Some(old) = replace {
            listings.remove(old);
        }
        Ok(info)
    })
    .await
}

#[tauri::command]
async fn dux_list_page(app: AppHandle, id: u64, offset: usize, limit: usize) -> Result<Vec<EntryDto>, String> {
    blocking(move || Ok(listing::page(&*app.state::<Listings>().get(id)?, offset, limit))).await
}

#[tauri::command]
fn dux_list_close(listings: State<'_, Listings>, id: u64) {
    listings.remove(id);
}

#[tauri::command]
async fn dux_list_find(app: AppHandle, id: u64, prefix: String, start: usize) -> Result<Option<usize>, String> {
    blocking(move || Ok(listing::find_prefix(&*app.state::<Listings>().get(id)?, &prefix, start))).await
}

#[tauri::command]
async fn dux_list_index_of(app: AppHandle, id: u64, name: String) -> Result<Option<usize>, String> {
    blocking(move || Ok(listing::index_of(&*app.state::<Listings>().get(id)?, &name))).await
}

#[tauri::command]
async fn dux_list_match(app: AppHandle, id: u64, mask: String, include_dirs: bool) -> Result<Vec<u32>, String> {
    blocking(move || listing::match_mask(&*app.state::<Listings>().get(id)?, &mask, include_dirs)).await
}

/// Copia al portapapeles los nombres (`full = false`) o las rutas completas de las entradas, una por línea.
#[tauri::command]
async fn dux_clipboard_copy(app: AppHandle, id: u64, indices: Vec<u32>, full: bool) -> Result<usize, String> {
    let listing = app.state::<Listings>().get(id)?;
    let lines: Vec<String> = indices
        .iter()
        .filter_map(|&i| listing.entries.get(i as usize))
        .map(|e| if full { listing.dir.join(&e.name).to_string_lossy().into_owned() } else { e.display.clone() })
        .collect();
    if lines.is_empty() {
        return Err("nothing_selected".to_owned());
    }
    app.clipboard().write_text(lines.join("\n")).map_err(|_| "clipboard_failed".to_owned())?;
    Ok(lines.len())
}

#[tauri::command]
fn dux_watch_set(watcher: State<'_, watch::Watcher>, paths: Vec<String>) {
    watcher.set(paths.into_iter().take(64).map(PathBuf::from).collect());
}

#[tauri::command]
async fn dux_list_sum(app: AppHandle, id: u64, indices: Vec<u32>) -> Result<listing::SelectionSummary, String> {
    blocking(move || Ok(listing::summarize(&*app.state::<Listings>().get(id)?, &indices))).await
}

/// Abre un fichero con la aplicación predeterminada del sistema. Las carpetas no pasan por aquí.
#[tauri::command]
async fn dux_entry_open(app: AppHandle, id: u64, index: usize) -> Result<(), String> {
    let listing = app.state::<Listings>().get(id)?;
    if listing.archive.is_some() {
        return Err("inside_archive".to_owned());
    }
    let (path, is_dir) = listing::child_path(&listing, index)?;
    if is_dir {
        return Err("is_a_directory".to_owned());
    }
    app.opener().open_path(path.to_string_lossy(), None::<&str>).map_err(|_| "open_failed".to_owned())
}

#[tauri::command]
async fn dux_make_dir(app: AppHandle, id: u64, name: String) -> Result<String, String> {
    blocking(move || {
        let listing = app.state::<Listings>().get(id)?;
        if listing.archive.is_some() {
            return Err("read_only_archive".to_owned());
        }
        LocalVfs.make_dir(&listing.dir, &name).map_err(|e| e.code())?;
        Ok(name)
    })
    .await
}

/// Lanza un trabajo sobre las entradas `indices` del listado `id`. El destino es la carpeta del
/// listado `dest_id` o, si el usuario escribió otra, `dest_path`.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn dux_ops_start(
    app: AppHandle,
    kind: ops::OpKind,
    id: u64,
    indices: Vec<u32>,
    dest_id: Option<u64>,
    dest_path: Option<String>,
    conflict: ops::ConflictDto,
    to_trash: bool,
    on_progress: tauri::ipc::Channel<ops::ProgressDto>,
) -> Result<u64, String> {
    blocking(move || {
        let listings = app.state::<Listings>();
        let source = listings.get(id)?;
        let dest_dir = match (dest_path, dest_id) {
            (Some(p), _) if !p.is_empty() => Some(PathBuf::from(p)),
            (_, Some(d)) => {
                let dest = listings.get(d)?;
                if dest.archive.is_some() {
                    return Err("read_only_archive".to_owned());
                }
                Some(dest.dir.clone())
            }
            _ => None,
        };
        if let Some(inside) = &source.archive {
            if !matches!(kind, ops::OpKind::Copy) {
                return Err("read_only_archive".to_owned());
            }
            let dest = dest_dir.filter(|d| d.is_dir()).ok_or("not_a_directory")?;
            let selection: Vec<String> = indices
                .iter()
                .filter_map(|&i| source.entries.get(i as usize))
                .map(|e| archive::join_inner(&inside.inner, &e.display))
                .collect();
            if selection.is_empty() {
                return Err("nothing_selected".to_owned());
            }
            let shared = inside.archive.clone();
            let options = archive::extract_options(ops::archive_conflict(conflict), app.state::<archive::Archives>().password(&inside.file));
            return Ok(app.state::<Arc<ops::Jobs>>().start_archive(on_progress, move |cancel, report| {
                let refs: Vec<&str> = selection.iter().map(String::as_str).collect();
                shared.lock().unwrap().extract(&refs, &dest, &options, cancel, report)
            }));
        }
        let job = ops::build_job(kind, &source, &indices, dest_dir, conflict, to_trash)?;
        Ok(app.state::<Arc<ops::Jobs>>().start(job, on_progress))
    })
    .await
}

#[tauri::command]
fn dux_ops_control(jobs: State<'_, Arc<ops::Jobs>>, id: u64, action: ops::ControlAction) -> Result<(), String> {
    jobs.control(id, action)
}

#[tauri::command]
async fn dux_rename(app: AppHandle, id: u64, index: usize, name: String) -> Result<String, String> {
    blocking(move || {
        dux_core::names::validate_component(&name).map_err(|e| format!("invalid_name:{}", e.code()))?;
        let listing = app.state::<Listings>().get(id)?;
        if listing.archive.is_some() {
            return Err("read_only_archive".to_owned());
        }
        let (path, _) = listing::child_path(&listing, index)?;
        dux_ops::rename_in_place(&path, &name)?;
        Ok(name)
    })
    .await
}

#[tauri::command]
fn dux_search_start(
    searches: State<'_, Arc<search::Searches>>,
    query: search::QueryDto,
    on_batch: tauri::ipc::Channel<search::BatchDto>,
) -> Result<u64, String> {
    Ok(searches.start(search::build_query(query)?, on_batch))
}

#[tauri::command]
fn dux_search_cancel(searches: State<'_, Arc<search::Searches>>, id: u64) {
    searches.cancel(id);
}

#[tauri::command]
async fn dux_view_open(app: AppHandle, id: u64, index: usize, encoding: Option<String>) -> Result<view::ViewInfo, String> {
    blocking(move || {
        let listing = app.state::<Listings>().get(id)?;
        let (path, is_dir) = listing::child_path(&listing, index)?;
        if is_dir {
            return Err("is_a_directory".to_owned());
        }
        let Some(inside) = &listing.archive else {
            return app.state::<view::Views>().open(&path, encoding.as_deref());
        };
        let entry = listing.entries.get(index).ok_or("index_out_of_range")?;
        let dir = app.path().app_cache_dir().map_err(|_| "no_cache_dir".to_owned())?.join("view");
        std::fs::create_dir_all(&dir).map_err(|e| e.kind().to_string())?;
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let temp = dir.join(format!("{stamp}.tmp"));
        let password = app.state::<archive::Archives>().password(&inside.file);
        let written = (|| {
            let mut out = std::fs::File::options().write(true).create_new(true).open(&temp).map_err(|e| e.kind().to_string())?;
            inside
                .archive
                .lock()
                .unwrap()
                .extract_to_writer(&archive::join_inner(&inside.inner, &entry.display), &mut out, password.as_deref(), &std::sync::atomic::AtomicBool::new(false))
                .map_err(|e| e.code())
        })();
        if let Err(code) = written {
            let _ = std::fs::remove_file(&temp);
            return Err(code);
        }
        app.state::<view::Views>().open_as(&temp, encoding.as_deref(), Some(&path)).inspect_err(|_| {
            let _ = std::fs::remove_file(&temp);
        })
    })
    .await
}

#[tauri::command]
async fn dux_view_lines(app: AppHandle, id: u64, first: u64, count: usize) -> Result<view::LinesDto, String> {
    blocking(move || view::lines(&*app.state::<view::Views>().get(id)?, first, count)).await
}

#[tauri::command]
async fn dux_view_hex(app: AppHandle, id: u64, offset: u64, len: usize) -> Result<Vec<view::HexRowDto>, String> {
    blocking(move || view::hex(&*app.state::<view::Views>().get(id)?, offset, len)).await
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn dux_view_search(
    app: AppHandle,
    id: u64,
    pattern: String,
    regex: bool,
    case_sensitive: bool,
    hex_mode: bool,
    from: u64,
    backward: bool,
) -> Result<Option<view::MatchDto>, String> {
    blocking(move || view::search(&*app.state::<view::Views>().get(id)?, &pattern, regex, case_sensitive, hex_mode, from, backward)).await
}

#[tauri::command]
async fn dux_view_image(app: AppHandle, id: u64, max_px: u32) -> Result<String, String> {
    blocking(move || view::image_data_url(&*app.state::<view::Views>().get(id)?, max_px)).await
}

#[tauri::command]
fn dux_view_close(views: State<'_, view::Views>, id: u64) {
    views.close(id);
}

/// Crea un comprimido con las entradas elegidas. `dest_id` es el listado (del disco) donde se deja.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn dux_archive_create(
    app: AppHandle,
    id: u64,
    indices: Vec<u32>,
    dest_id: u64,
    name: String,
    format: String,
    password: Option<String>,
    level: Option<u32>,
    on_progress: tauri::ipc::Channel<ops::ProgressDto>,
) -> Result<u64, String> {
    blocking(move || {
        dux_core::names::validate_component(&name).map_err(|e| format!("invalid_name:{}", e.code()))?;
        let listings = app.state::<Listings>();
        let (source, dest) = (listings.get(id)?, listings.get(dest_id)?);
        if source.archive.is_some() || dest.archive.is_some() {
            return Err("read_only_archive".to_owned());
        }
        let sources: Vec<PathBuf> = indices.iter().filter_map(|&i| source.entries.get(i as usize)).map(|e| source.dir.join(&e.name)).collect();
        if sources.is_empty() {
            return Err("nothing_selected".to_owned());
        }
        let options = archive::create_options(&format, password, level)?;
        let target = dest.dir.join(&name);
        Ok(app.state::<Arc<ops::Jobs>>().start_archive(on_progress, move |cancel, report| dux_archive::create(&sources, &target, &options, cancel, report)))
    })
    .await
}

/// Extrae un comprimido entero a la carpeta del listado `dest_id`, opcionalmente en una subcarpeta.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn dux_archive_extract_all(
    app: AppHandle,
    id: u64,
    index: usize,
    dest_id: u64,
    subfolder: Option<String>,
    conflict: ops::ConflictDto,
    password: Option<String>,
    on_progress: tauri::ipc::Channel<ops::ProgressDto>,
) -> Result<u64, String> {
    blocking(move || {
        let listings = app.state::<Listings>();
        let (source, dest) = (listings.get(id)?, listings.get(dest_id)?);
        if source.archive.is_some() || dest.archive.is_some() {
            return Err("read_only_archive".to_owned());
        }
        let (file, _) = listing::child_path(&source, index)?;
        let archives = app.state::<archive::Archives>();
        if let Some(password) = password.filter(|p| !p.is_empty()) {
            archives.remember_password(&file, password);
        }
        let shared = archives.open(&file)?;
        let mut target = dest.dir.clone();
        if let Some(sub) = subfolder.filter(|s| !s.is_empty()) {
            dux_core::names::validate_component(&sub).map_err(|e| format!("invalid_name:{}", e.code()))?;
            target = target.join(sub);
            if !target.is_dir() {
                std::fs::create_dir(&target).map_err(|e| e.kind().to_string())?;
            }
        }
        let options = archive::extract_options(ops::archive_conflict(conflict), archives.password(&file));
        Ok(app.state::<Arc<ops::Jobs>>().start_archive(on_progress, move |cancel, report| shared.lock().unwrap().extract(&[""], &target, &options, cancel, report)))
    })
    .await
}

#[tauri::command]
fn dux_roots() -> roots::Roots {
    roots::Roots { home: roots::home_dir().to_string_lossy().into_owned(), roots: roots::list() }
}

#[tauri::command]
async fn dux_settings_load(app: AppHandle) -> Result<Settings, String> {
    let path = settings_path(&app)?;
    blocking(move || Ok(settings::load(&path))).await
}

#[tauri::command]
async fn dux_settings_save(app: AppHandle, settings: Settings) -> Result<Settings, String> {
    let path = settings_path(&app)?;
    blocking(move || {
        let clean = settings.normalized();
        settings::save(&path, &clean)?;
        Ok(clean)
    })
    .await
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .manage(Listings::default())
        .manage(Arc::new(ops::Jobs::default()))
        .manage(Arc::new(search::Searches::default()))
        .manage(view::Views::default())
        .manage(archive::Archives::default())
        .setup(|app| {
            app.manage(watch::Watcher::new(app.handle().clone()));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            dux_list_open,
            dux_list_page,
            dux_list_close,
            dux_list_find,
            dux_list_index_of,
            dux_list_sum,
            dux_list_match,
            dux_watch_set,
            dux_clipboard_copy,
            dux_entry_open,
            dux_make_dir,
            dux_ops_start,
            dux_ops_control,
            dux_rename,
            dux_search_start,
            dux_search_cancel,
            dux_view_open,
            dux_view_lines,
            dux_view_hex,
            dux_view_search,
            dux_view_image,
            dux_view_close,
            dux_archive_create,
            dux_archive_extract_all,
            dux_roots,
            dux_settings_load,
            dux_settings_save,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
