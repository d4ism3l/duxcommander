mod archive;
mod backup;
mod bench;
mod startup;
mod clipfiles;
mod textedit;
mod attrs;
mod dirs;
mod dragout;
mod extras;
mod comments;
mod listing;
mod nameindex;
mod ops;
mod watch;
mod roots;
mod search;
mod settings;
mod slots;
mod tools;
mod tree;
mod usage;
mod openwith;
mod organize;
mod props;
mod history;
mod queue;
mod queuefile;
mod remote;
mod sshkeys;
mod term;
mod thumbs;
mod usercmd;
mod view;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindowBuilder, WindowEvent};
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

const QUEUE_FILE: &str = "queue.duxqueue";
const RECOVERED_QUEUE: &str = "queue.recovered.duxqueue";
const QUEUE_HISTORY: &str = "queue-history.json";

fn journal_dir(app: &AppHandle) -> Option<PathBuf> {
    dirs::data_dir(app).map(|d| d.join("journal"))
}

/// Opciones de los trabajos según los ajustes guardados del usuario.
fn job_options(app: &AppHandle) -> ops::JobOptions {
    let saved = settings_path(app).map(|p| settings::load(&p)).unwrap_or_default();
    let (behavior, queue) = (saved.behavior, saved.queue);
    ops::JobOptions {
        journal_dir: journal_dir(app),
        verify: behavior.verify_copy,
        durable: behavior.durable_copy,
        rate_limit: u64::from(behavior.speed_limit_kb) * 1024,
        max_jobs: slots::global_limit(behavior.max_jobs, &queue),
        copy_comments: behavior.copy_comments,
        queue,
    }
}

fn settings_path(app: &AppHandle) -> Result<PathBuf, String> {
    dirs::config_dir(app).map(|d| d.join("settings.toml"))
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
        let text = dir.to_string_lossy().into_owned();
        if remote::is_remote(&text) {
            let mut info = listing::open_remote(&listings, &app.state::<Arc<remote::Remotes>>(), &text, options)?;
            if let Some(carry) = carry
                && let (Ok(old), Ok(new)) = (listings.get(carry.id), listings.get(info.id))
                && old.dir == new.dir
            {
                (info.selected, info.cursor) = listing::carry_over(&old, &new, &carry);
            }
            if let Some(old) = replace {
                listings.remove(old);
            }
            return Ok(info);
        }
        let archives = app.state::<archive::Archives>();
        let mut info = match listing::open(&listings, &dir, options) {
            Ok(info) => info,
            Err(e @ (dux_vfs::VfsError::NotADirectory | dux_vfs::VfsError::NotFound)) => {
                listing::open_archive(&listings, &archives, &dir, options, password.as_deref()).map_err(|code| if code == "not_found" { e.code() } else { code })?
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
async fn dux_list_find(app: AppHandle, id: u64, prefix: String, start: usize, mode: Option<listing::MatchMode>) -> Result<Option<usize>, String> {
    blocking(move || Ok(listing::find_match(&*app.state::<Listings>().get(id)?, &prefix, mode.unwrap_or_default(), start))).await
}

/// Listado nuevo con las entradas de `base` que casan con `text`; `carry` lleva las marcas y
/// el cursor del listado que se está viendo.
#[tauri::command]
async fn dux_list_filter(app: AppHandle, base: u64, text: String, mode: listing::MatchMode, carry: Option<listing::Carry>) -> Result<listing::FilteredInfo, String> {
    blocking(move || {
        let listings = app.state::<Listings>();
        let source = listings.get(base)?;
        let old = carry.as_ref().map(|c| listings.get(c.id)).transpose()?;
        Ok(listing::filter(&listings, &source, &text, mode, old.as_deref().zip(carry.as_ref())))
    })
    .await
}

#[tauri::command]
async fn dux_list_index_of(app: AppHandle, id: u64, name: String) -> Result<Option<usize>, String> {
    blocking(move || Ok(listing::index_of(&*app.state::<Listings>().get(id)?, &name))).await
}

#[tauri::command]
async fn dux_list_match(app: AppHandle, id: u64, mask: String, include_dirs: bool) -> Result<Vec<u32>, String> {
    blocking(move || listing::match_mask(&*app.state::<Listings>().get(id)?, &mask, include_dirs)).await
}

/// Guarda en el fichero `path` los nombres de las entradas marcadas, uno por línea.
#[tauri::command]
async fn dux_selection_save(app: AppHandle, id: u64, indices: Vec<u32>, path: String, overwrite: bool) -> Result<usize, String> {
    blocking(move || listing::save_selection(&*app.state::<Listings>().get(id)?, &indices, Path::new(&path), overwrite)).await
}

/// Índices de las entradas cuyos nombres están en el fichero `path`.
#[tauri::command]
async fn dux_selection_load(app: AppHandle, id: u64, path: String) -> Result<Vec<u32>, String> {
    blocking(move || listing::load_selection(&*app.state::<Listings>().get(id)?, Path::new(&path))).await
}

/// Pone o quita el comentario (`descript.ion`) de las entradas `indices`.
#[tauri::command]
async fn dux_comment_set(app: AppHandle, id: u64, indices: Vec<u32>, comment: Option<String>) -> Result<usize, String> {
    blocking(move || listing::set_comments(&*app.state::<Listings>().get(id)?, &indices, comment.as_deref())).await
}

/// Abre en el visor un fichero local por su ruta (visores minimizados y ficheros fijados).
#[tauri::command]
async fn dux_view_open_path(app: AppHandle, path: String, encoding: Option<String>) -> Result<view::ViewInfo, String> {
    blocking(move || {
        let path = PathBuf::from(path);
        if !path.is_absolute() {
            return Err("not_found".to_owned());
        }
        app.state::<view::Views>().open(&path, encoding.as_deref())
    })
    .await
}

/// Texto del elemento `index` de un listado local para editarlo en el visor.
#[tauri::command]
async fn dux_text_read(app: AppHandle, id: u64, index: usize) -> Result<textedit::TextFile, String> {
    blocking(move || {
        let listing = app.state::<Listings>().get(id)?;
        listing.require_local()?;
        let (path, is_dir) = listing::child_path(&listing, index)?;
        if is_dir {
            return Err("is_a_directory".to_owned());
        }
        textedit::read(&path)
    })
    .await
}

/// Texto de un fichero local por su ruta para editarlo en el visor.
#[tauri::command]
async fn dux_text_read_path(path: String) -> Result<textedit::TextFile, String> {
    blocking(move || textedit::read(&PathBuf::from(path))).await
}

/// Guarda el texto editado en el visor; `changed_on_disk` si otro lo cambió mientras tanto.
#[tauri::command]
async fn dux_text_save(path: String, text: String, mtime_ms: i64, bom: bool) -> Result<i64, String> {
    blocking(move || {
        let path = PathBuf::from(path);
        if !path.is_absolute() {
            return Err("not_found".to_owned());
        }
        textedit::save(&path, &text, mtime_ms, bom)
    })
    .await
}

/// Sale de la aplicación aunque esté activo cerrar a la bandeja.
#[tauri::command]
fn dux_app_quit(app: AppHandle) {
    app.exit(0);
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

/// Texto del portapapeles del sistema, leído desde el backend porque el webview no deja leer lo copiado en otras aplicaciones; vacío si no hay texto.
#[tauri::command]
async fn dux_clipboard_read(app: AppHandle) -> Result<String, String> {
    match app.clipboard().read_text() {
        Ok(text) => Ok(text),
        Err(e) if e.to_string() == arboard::Error::ContentNotAvailable.to_string() => Ok(String::new()),
        Err(_) => Err("clipboard_failed".to_owned()),
    }
}

/// Rutas de los ficheros copiados en otra aplicación; vacío si en el portapapeles no hay ficheros.
#[tauri::command]
async fn dux_clipboard_files(app: AppHandle) -> Result<Vec<String>, String> {
    blocking(move || {
        let paths = clipfiles::read(|| app.clipboard().read_text().ok());
        Ok(paths.into_iter().map(|p| p.to_string_lossy().into_owned()).collect())
    })
    .await
}

/// Escribe texto en el portapapeles del sistema.
#[tauri::command]
async fn dux_clipboard_write(app: AppHandle, text: String) -> Result<(), String> {
    app.clipboard().write_text(text).map_err(|_| "clipboard_failed".to_owned())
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
    listing.require_local()?;
    let (path, is_dir) = listing::child_path(&listing, index)?;
    if is_dir {
        return Err("is_a_directory".to_owned());
    }
    app.opener().open_path(path.to_string_lossy(), None::<&str>).map_err(|_| "open_failed".to_owned())
}

/// F4: abre el fichero con el editor configurado o, si no hay, con el predeterminado del sistema.
/// El programa se lanza directamente, sin intérprete de órdenes, y recibe la ruta como único argumento.
#[tauri::command]
async fn dux_entry_edit(app: AppHandle, id: u64, index: usize) -> Result<(), String> {
    let listing = app.state::<Listings>().get(id)?;
    if listing.archive.is_some() {
        return Err("inside_archive".to_owned());
    }
    listing.require_local()?;
    let (path, is_dir) = listing::child_path(&listing, index)?;
    if is_dir {
        return Err("is_a_directory".to_owned());
    }
    let editor = settings_path(&app).map(|p| settings::load(&p).behavior.editor).unwrap_or_default();
    if editor.is_empty() {
        return app.opener().open_path(path.to_string_lossy(), None::<&str>).map_err(|_| "open_failed".to_owned());
    }
    std::process::Command::new(&editor)
        .arg(&path)
        .current_dir(&listing.dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|_| "editor_failed".to_owned())
}

/// Lanza el programa de un botón de usuario (`list = "buttons"`) o del menú de usuario (`"menu"`).
/// El elemento se lee del `settings.toml` guardado y tiene que coincidir con el programa y los
/// parámetros que la interfaz mostró al pedir confirmación. Los paneles que no son carpetas
/// locales no dan valor a los marcadores.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn dux_user_run(
    app: AppHandle,
    list: String,
    index: usize,
    program: String,
    args: String,
    source: Option<u64>,
    target: Option<u64>,
    cursor: Option<u32>,
    indices: Vec<u32>,
) -> Result<(), String> {
    blocking(move || {
        let s = settings::load(&settings_path(&app)?);
        let items = match list.as_str() {
            "buttons" => &s.buttons,
            "menu" => &s.user_menu,
            _ => return Err("bad_request".to_owned()),
        };
        let item = items.get(index).filter(|i| i.program == program && i.args == args).ok_or_else(|| "user_cmd_stale".to_owned())?;
        let listings = app.state::<Listings>();
        let local = |id: Option<u64>| id.and_then(|id| listings.get(id).ok()).filter(|l| l.is_local());
        let src = local(source);
        let name = |i: u32| src.as_ref().and_then(|l| l.entries.get(i as usize)).map(|e| e.name.clone());
        let ctx = usercmd::Context {
            current: cursor.and_then(name),
            selected: indices.iter().take(100_000).filter_map(|&i| name(i)).collect(),
            source: src.as_ref().map(|l| l.dir.clone()),
            target: local(target).map(|l| l.dir.clone()),
        };
        usercmd::launch(item, &ctx)
    })
    .await
}

/// Cambia solo lectura, ejecutable y fecha de modificación de las entradas `indices`.
#[tauri::command]
async fn dux_attrs_set(app: AppHandle, id: u64, indices: Vec<u32>, change: attrs::AttrChange) -> Result<Vec<attrs::AttrError>, String> {
    blocking(move || {
        let listing = app.state::<Listings>().get(id)?;
        if listing.archive.is_some() {
            return Err("read_only_archive".to_owned());
        }
        listing.require_local()?;
        let paths = indices
            .iter()
            .map(|&i| listing::child_path(&listing, i as usize).map(|(p, _)| p))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(attrs::apply(&paths, change))
    })
    .await
}

/// Rutas locales de las entradas `indices` del listado `id`, con su carpeta.
fn local_paths(app: &AppHandle, id: u64, indices: &[u32]) -> Result<(PathBuf, Vec<PathBuf>), String> {
    let listing = app.state::<Listings>().get(id)?;
    listing.require_local()?;
    let paths = indices
        .iter()
        .map(|&i| listing::child_path(&listing, i as usize).map(|(p, _)| p))
        .collect::<Result<Vec<_>, _>>()?;
    Ok((listing.dir.clone(), paths))
}

/// Propiedades de las entradas `indices`: datos completos si es una sola.
#[tauri::command]
async fn dux_props_get(app: AppHandle, id: u64, indices: Vec<u32>) -> Result<props::PropsInfo, String> {
    blocking(move || {
        let (dir, paths) = local_paths(&app, id, &indices)?;
        props::info(&dir, &paths)
    })
    .await
}

/// Empieza a contar lo que hay en las entradas `indices`; el progreso llega por `on_event`.
#[tauri::command]
fn dux_props_count(app: AppHandle, id: u64, indices: Vec<u32>, on_event: tauri::ipc::Channel<props::CountMsg>) -> Result<u64, String> {
    let (_, paths) = local_paths(&app, id, &indices)?;
    Ok(app.state::<Arc<props::Counts>>().start(paths, move |m| {
        let _ = on_event.send(m);
    }))
}

#[tauri::command]
fn dux_props_cancel(counts: State<'_, Arc<props::Counts>>, id: u64) {
    counts.cancel(id);
}

/// Aplicaciones instaladas que abren las entradas `indices` (Linux y BSD).
#[tauri::command]
async fn dux_open_with_list(app: AppHandle, id: u64, indices: Vec<u32>) -> Result<openwith::OpenWithDto, String> {
    if cfg!(any(windows, target_os = "macos")) {
        return Err("unsupported".to_owned());
    }
    blocking(move || {
        let (_, paths) = local_paths(&app, id, &indices)?;
        openwith::list(&openwith::Dirs::system(), &paths)
    })
    .await
}

/// Abre las entradas `indices` con la aplicación `app_id`, que se vuelve a buscar entre las instaladas.
#[tauri::command]
async fn dux_open_with(app: AppHandle, id: u64, indices: Vec<u32>, app_id: String) -> Result<(), String> {
    if cfg!(any(windows, target_os = "macos")) {
        return Err("unsupported".to_owned());
    }
    blocking(move || {
        let (dir, paths) = local_paths(&app, id, &indices)?;
        openwith::launch(&openwith::Dirs::system(), &app_id, &paths, &dir)
    })
    .await
}

/// Crea en la carpeta del listado `dest_id` un enlace `name` a la entrada `index` del listado `id`.
#[tauri::command]
async fn dux_link_create(app: AppHandle, id: u64, index: usize, dest_id: u64, name: String, symbolic: bool) -> Result<String, String> {
    blocking(move || {
        let listings = app.state::<Listings>();
        let source = listings.get(id)?;
        let dest = listings.get(dest_id)?;
        if source.archive.is_some() || dest.archive.is_some() {
            return Err("read_only_archive".to_owned());
        }
        source.require_local()?;
        dest.require_local()?;
        let (target, _) = listing::child_path(&source, index)?;
        attrs::make_link(&target, &dest.dir, &name, symbolic)?;
        Ok(name)
    })
    .await
}

/// Etiquetas y estado de Git de una carpeta, para pintarlos sobre su listado.
#[tauri::command]
async fn dux_decor(app: AppHandle, path: String, git: bool) -> Result<extras::DecorDto, String> {
    blocking(move || Ok(app.state::<extras::Extras>().decor(Path::new(&path), git))).await
}

#[tauri::command]
async fn dux_recent_record(app: AppHandle, path: String) -> Result<(), String> {
    blocking(move || {
        app.state::<extras::Extras>().record_dir(Path::new(&path));
        Ok(())
    })
    .await
}

#[tauri::command]
fn dux_recent_dirs(extras: State<'_, extras::Extras>, limit: usize) -> Vec<extras::RecentDto> {
    extras.recent_dirs(limit.min(100))
}

#[tauri::command]
fn dux_shelf_list(extras: State<'_, extras::Extras>) -> Vec<String> {
    extras.shelf_items()
}

/// Añade a la bandeja las entradas `indices` del listado `id`.
#[tauri::command]
fn dux_shelf_add(app: AppHandle, id: u64, indices: Vec<u32>) -> Result<usize, String> {
    let listing = app.state::<Listings>().get(id)?;
    if listing.archive.is_some() {
        return Err("inside_archive".to_owned());
    }
    listing.require_local()?;
    let paths = indices.iter().map(|&i| listing::child_path(&listing, i as usize).map(|(p, _)| p)).collect::<Result<Vec<_>, _>>()?;
    let extras = app.state::<extras::Extras>();
    let added = extras.shelf.lock().unwrap().add(paths).added;
    extras.save_shelf()?;
    Ok(added)
}

#[tauri::command]
fn dux_shelf_remove(extras: State<'_, extras::Extras>, paths: Vec<String>) -> Result<usize, String> {
    let removed = if paths.is_empty() {
        let mut shelf = extras.shelf.lock().unwrap();
        let n = shelf.len();
        shelf.clear();
        n
    } else {
        extras.shelf.lock().unwrap().remove(paths.iter().map(PathBuf::from))
    };
    extras.save_shelf()?;
    Ok(removed)
}

#[tauri::command]
fn dux_tags_defs(extras: State<'_, extras::Extras>) -> Vec<extras::TagDefDto> {
    extras.tag_defs()
}

/// Pone (`on`) o quita la etiqueta `tag` a las entradas `indices` del listado `id`.
#[tauri::command]
fn dux_tags_set(app: AppHandle, id: u64, indices: Vec<u32>, tag: u32, on: bool) -> Result<usize, String> {
    let listing = app.state::<Listings>().get(id)?;
    if listing.archive.is_some() {
        return Err("inside_archive".to_owned());
    }
    listing.require_local()?;
    let paths = indices.iter().map(|&i| listing::child_path(&listing, i as usize).map(|(p, _)| p)).collect::<Result<Vec<_>, _>>()?;
    let extras = app.state::<extras::Extras>();
    let changed = {
        let mut tags = extras.tags.lock().unwrap();
        if on { tags.assign(&paths, tag).map_err(|e| e.code())? } else { tags.unassign(&paths, tag) }
    };
    extras.save_tags()?;
    Ok(changed)
}

/// Empieza a medir el uso de disco de `path`; el progreso y el final llegan por `on_event`.
#[tauri::command]
fn dux_usage_scan(usage: State<'_, Arc<usage::Usage>>, path: String, on_event: tauri::ipc::Channel<usage::UsageMsg>) -> Result<u64, String> {
    let root = usage::check_root(Path::new(&path))?;
    Ok(usage.start(root, move |m| {
        let _ = on_event.send(m);
    }))
}

#[tauri::command]
async fn dux_usage_map(app: AppHandle, id: u64, sub: Vec<String>, width: f64, height: f64, depth: usize) -> Result<usage::MapDto, String> {
    blocking(move || app.state::<Arc<usage::Usage>>().map(id, &sub, width, height, depth)).await
}

#[tauri::command]
fn dux_usage_cancel(usage: State<'_, Arc<usage::Usage>>, id: u64, discard: bool) {
    if discard { usage.discard(id) } else { usage.cancel(id) }
}

#[tauri::command]
fn dux_organize_rules(org: State<'_, organize::Organizer>) -> Vec<organize::RuleView> {
    org.rules()
}

#[tauri::command]
fn dux_organize_set_rules(org: State<'_, organize::Organizer>, rules: Vec<dux_extras::organize::Rule>) -> Result<Vec<organize::RuleView>, String> {
    org.set_rules(rules)
}

#[tauri::command]
fn dux_organize_reset(org: State<'_, organize::Organizer>) -> Result<Vec<organize::RuleView>, String> {
    org.reset()
}

#[tauri::command]
async fn dux_organize_preview(app: AppHandle, args: organize::PreviewArgs) -> Result<organize::PlanDto, String> {
    blocking(move || app.state::<organize::Organizer>().preview(&args)).await
}

#[tauri::command]
async fn dux_organize_apply(app: AppHandle, id: u64, args: organize::PreviewArgs) -> Result<organize::ApplyDto, String> {
    blocking(move || app.state::<organize::Organizer>().apply(id, &args, &app.state::<extras::Extras>())).await
}

#[tauri::command]
async fn dux_organize_undo(app: AppHandle) -> Result<organize::ApplyDto, String> {
    blocking(move || Ok(app.state::<organize::Organizer>().undo())).await
}

#[tauri::command]
fn dux_organize_can_undo(org: State<'_, organize::Organizer>) -> bool {
    org.can_undo()
}

#[tauri::command]
fn dux_ssh_catalog(catalog: State<'_, remote::SshCatalog>) -> Vec<remote::ConnDto> {
    catalog.list()
}

#[tauri::command]
fn dux_ssh_save(catalog: State<'_, remote::SshCatalog>, conn: remote::ConnDto) -> Result<Vec<remote::ConnDto>, String> {
    catalog.upsert(conn)
}

#[tauri::command]
fn dux_ssh_delete(catalog: State<'_, remote::SshCatalog>, id: String) -> Result<Vec<remote::ConnDto>, String> {
    catalog.remove(&id)
}

#[tauri::command]
fn dux_ssh_import(catalog: State<'_, remote::SshCatalog>) -> Result<usize, String> {
    catalog.import_ssh_config()
}

/// Conecta con la conexión `id` del catálogo. Las preguntas llegan como evento `dux://prompt`.
#[tauri::command]
async fn dux_ssh_connect(app: AppHandle, id: String) -> Result<remote::ConnInfo, String> {
    blocking(move || {
        let catalog = app.state::<remote::SshCatalog>().catalog.lock().unwrap().clone();
        let info = app.state::<Arc<remote::Remotes>>().connect_ssh(&app, &catalog, &id)?;
        if info.forward_agent_auto {
            app.state::<remote::SshCatalog>().remember_forward_agent(&id);
        }
        Ok(info)
    })
    .await
}

#[tauri::command]
fn dux_ftp_catalog(catalog: State<'_, remote::FtpCatalog>) -> Vec<remote::FtpDto> {
    catalog.list()
}

#[tauri::command]
fn dux_ftp_save(catalog: State<'_, remote::FtpCatalog>, conn: remote::FtpDto) -> Result<Vec<remote::FtpDto>, String> {
    catalog.upsert(conn)
}

#[tauri::command]
fn dux_ftp_delete(catalog: State<'_, remote::FtpCatalog>, id: String) -> Result<Vec<remote::FtpDto>, String> {
    catalog.remove(&id)
}

/// Conecta con el perfil FTP `id`. Contraseña y certificado se preguntan con `dux://prompt`.
#[tauri::command]
async fn dux_ftp_connect(app: AppHandle, id: String) -> Result<remote::ConnInfo, String> {
    blocking(move || app.state::<Arc<remote::Remotes>>().connect_ftp(&app, &app.state::<remote::FtpCatalog>(), &id)).await
}

#[tauri::command]
fn dux_ssh_cancel(remotes: State<'_, Arc<remote::Remotes>>, id: String) {
    remotes.cancel_connect(&id);
}

#[tauri::command]
fn dux_prompt_answer(remotes: State<'_, Arc<remote::Remotes>>, id: u64, answer: remote::PromptAnswer) -> Result<(), String> {
    remotes.answer(id, answer)
}

#[tauri::command]
fn dux_remote_list(remotes: State<'_, Arc<remote::Remotes>>) -> Vec<remote::ConnInfo> {
    remotes.list()
}

/// Reconecta la conexión de una ruta remota tras una caída, con la entrada del catálogo que le corresponde.
#[tauri::command]
async fn dux_remote_reconnect(app: AppHandle, authority: String) -> Result<remote::ConnInfo, String> {
    blocking(move || {
        app.state::<Arc<remote::Remotes>>().reconnect(&app, &app.state::<remote::SshCatalog>(), &app.state::<remote::FtpCatalog>(), &authority)
    })
    .await
}

#[tauri::command]
fn dux_remote_disconnect(remotes: State<'_, Arc<remote::Remotes>>, authority: String) -> bool {
    remotes.disconnect(&authority)
}

#[tauri::command]
async fn dux_make_dir(app: AppHandle, id: u64, name: String) -> Result<String, String> {
    blocking(move || {
        let listing = app.state::<Listings>().get(id)?;
        dux_core::names::validate_component(&name).map_err(|e| format!("invalid_name:{}", e.code()))?;
        if let Some(inside) = &listing.archive {
            let change = dux_archive::Change::MakeDir(archive::join_inner(&inside.inner, &name));
            app.state::<archive::Archives>().edit(&inside.archive, change, &AtomicBool::new(false), &mut |_| {}).map_err(|e| archive_error(&e))?;
            return Ok(name);
        }
        if let Some(r) = &listing.remote {
            r.conn.vfs.make_dir(&r.inner, &name).map_err(|e| e.code())?;
            return Ok(name);
        }
        listing.require_local()?;
        let (_, record) = dux_ops::create_dir_with_undo(&listing.dir, &name)?;
        app.state::<Arc<ops::Jobs>>().remember_undo(record);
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
        let dest_listing = dest_id.map(|d| listings.get(d)).transpose()?;
        let typed_remote = dest_path.as_deref().filter(|p| remote::is_remote(p)).map(str::to_owned);
        if source.remote.is_some() || typed_remote.is_some() || dest_listing.as_ref().is_some_and(|d| d.remote.is_some() && dest_path.as_deref().is_none_or(str::is_empty)) {
            return start_remote_job(&app, kind, &source, &indices, dest_listing.as_deref(), dest_path.as_deref(), conflict, on_progress);
        }
        let typed = dest_path.filter(|p| !p.is_empty()).map(PathBuf::from);
        let dest_archive = match (&typed, &dest_listing) {
            (Some(p), _) if !p.is_dir() && archive::split_virtual(p).is_some() => Some(app.state::<archive::Archives>().resolve(p, None)?),
            (None, Some(d)) => d.archive.as_ref().map(|a| (a.archive.clone(), a.inner.clone())),
            _ => None,
        };
        let dest_dir = match (typed, &dest_listing) {
            _ if dest_archive.is_some() => None,
            (Some(p), _) => Some(p),
            (None, Some(dest)) => {
                dest.require_local()?;
                Some(dest.dir.clone())
            }
            _ => None,
        };
        if source.archive.is_some() || dest_archive.is_some() {
            let work = archive_transfer(&app, kind, &source, &indices, dest_dir, dest_archive, conflict)?;
            app.state::<Arc<ops::Jobs>>().set_limit(job_options(&app).max_jobs);
            return Ok(app.state::<Arc<ops::Jobs>>().start_archive(on_progress, work));
        }
        let job = ops::build_job(kind, &source, &indices, dest_dir, conflict, to_trash)?;
        Ok(app.state::<Arc<ops::Jobs>>().start_work(ops::Work::Run(job), job_options(&app), on_progress))
    })
    .await
}

/// Código para la interfaz de un fallo de comprimido: lo que no se puede editar (RAR,
/// volúmenes, comprimido interior) se presenta como de solo lectura.
fn archive_error(error: &dux_archive::ArchiveError) -> String {
    match error {
        dux_archive::ArchiveError::UnsupportedFeature => "read_only_archive".to_owned(),
        other => other.code(),
    }
}

type ArchiveWork = Box<dyn FnOnce(&AtomicBool, &mut dyn FnMut(&dux_archive::Progress)) -> Result<dux_archive::Outcome, dux_archive::ArchiveError> + Send>;

/// Copiar, mover o borrar cuando el origen o el destino está dentro de un comprimido. Mover
/// solo borra el origen si la copia terminó sin errores ni omisiones.
fn archive_transfer(
    app: &AppHandle,
    kind: ops::OpKind,
    source: &listing::Listing,
    indices: &[u32],
    dest_dir: Option<PathBuf>,
    dest_archive: Option<(archive::Shared, String)>,
    conflict: ops::ConflictDto,
) -> Result<ArchiveWork, String> {
    let app = app.clone();
    let conflict = ops::archive_conflict(conflict);
    if let Some((target, _)) = &dest_archive
        && !target.writable()
    {
        return Err("read_only_archive".to_owned());
    }
    if let Some(inside) = &source.archive {
        let selection: Vec<String> = indices.iter().filter_map(|&i| source.entries.get(i as usize)).map(|e| archive::join_inner(&inside.inner, &e.display)).collect();
        if selection.is_empty() {
            return Err("nothing_selected".to_owned());
        }
        let from = inside.archive.clone();
        if !matches!(kind, ops::OpKind::Copy) && !from.writable() {
            return Err("read_only_archive".to_owned());
        }
        if matches!(kind, ops::OpKind::Delete) {
            return Ok(Box::new(move |cancel, report| app.state::<archive::Archives>().edit(&from, dux_archive::Change::Delete(selection), cancel, report)));
        }
        let staging = match &dest_archive {
            Some(_) => Some(dirs::cache_dir(&app)?.join("transfer").join(format!("{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)))),
            None => None,
        };
        let dest = match (&staging, dest_dir) {
            (Some(dir), _) => dir.clone(),
            (None, Some(dir)) if dir.is_dir() => dir,
            _ => return Err("not_a_directory".to_owned()),
        };
        let password = app.state::<archive::Archives>().password(&inside.file);
        return Ok(Box::new(move |cancel, report| {
            let archives = app.state::<archive::Archives>();
            let result = (|| {
                let mut outcome = archives.extract(&from, selection.clone(), dest.clone(), archive::extract_options(conflict, password), cancel, report)?;
                if let Some((target, inner)) = &dest_archive {
                    let mut sources: Vec<PathBuf> = std::fs::read_dir(&dest)?.filter_map(Result::ok).map(|e| e.path()).collect();
                    sources.sort();
                    let extracted = outcome;
                    outcome = archives.edit(target, dux_archive::Change::Add { sources, dir: inner.clone(), conflict }, cancel, report)?;
                    outcome.skipped += extracted.skipped;
                    outcome.errors.splice(0..0, extracted.errors);
                }
                if matches!(kind, ops::OpKind::Move) && outcome.errors.is_empty() && outcome.skipped == 0 {
                    let removed = archives.edit(&from, dux_archive::Change::Delete(selection), cancel, report)?;
                    outcome.errors.extend(removed.errors);
                }
                Ok(outcome)
            })();
            if let Some(dir) = &staging {
                let _ = std::fs::remove_dir_all(dir);
            }
            result
        }));
    }
    let (target, inner) = dest_archive.ok_or("not_a_directory")?;
    if matches!(kind, ops::OpKind::Delete) {
        return Err("read_only_archive".to_owned());
    }
    source.require_local()?;
    let sources: Vec<PathBuf> = indices.iter().map(|&i| listing::child_path(source, i as usize).map(|(p, _)| p)).collect::<Result<_, _>>()?;
    if sources.is_empty() {
        return Err("nothing_selected".to_owned());
    }
    if sources.iter().any(|s| target.file.starts_with(s) || *s == target.file) {
        return Err("into_itself".to_owned());
    }
    Ok(Box::new(move |cancel, report| {
        let archives = app.state::<archive::Archives>();
        let mut outcome = archives.edit(&target, dux_archive::Change::Add { sources: sources.clone(), dir: inner, conflict }, cancel, report)?;
        if matches!(kind, ops::OpKind::Move) && outcome.errors.is_empty() && outcome.skipped == 0 {
            for path in &sources {
                let removed = if std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()) { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path) };
                if let Err(e) = removed {
                    outcome.errors.push(dux_archive::ItemError { path: path.to_string_lossy().into_owned(), code: dux_archive::ArchiveError::from(e).code() });
                }
            }
        }
        Ok(outcome)
    }))
}

/// Copiar, mover o borrar cuando el origen o el destino es un servidor.
#[allow(clippy::too_many_arguments)]
fn start_remote_job(
    app: &AppHandle,
    kind: ops::OpKind,
    source: &listing::Listing,
    indices: &[u32],
    dest: Option<&listing::Listing>,
    dest_path: Option<&str>,
    conflict: ops::ConflictDto,
    on_progress: tauri::ipc::Channel<ops::ProgressDto>,
) -> Result<u64, String> {
    if source.archive.is_some() {
        return Err("remote_unsupported".to_owned());
    }
    let jobs = app.state::<Arc<ops::Jobs>>();
    jobs.set_limit(job_options(app).max_jobs);
    let src_side = source.remote.as_ref().map_or(remote::Side::Local, |r| remote::Side::Remote(r.conn.clone()));
    let items = indices
        .iter()
        .map(|&i| match source.remote {
            Some(_) => listing::remote_child(source, i as usize),
            None => listing::child_path(source, i as usize).map(|(p, _)| {
                let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                (p, name)
            }),
        })
        .collect::<Result<Vec<_>, _>>()?;
    if items.is_empty() {
        return Err("nothing_selected".to_owned());
    }
    if matches!(kind, ops::OpKind::Delete) {
        let conn = source.remote.as_ref().ok_or("remote_unsupported")?.conn.clone();
        return Ok(jobs.start_task(on_progress, move |cancel, emit, _ask| remote::delete_items(&conn, &items, cancel, emit)));
    }
    let (dst_side, dest_dir) = match (dest_path.filter(|p| !p.is_empty()), dest) {
        (Some(p), _) if remote::is_remote(p) => {
            let (authority, inner) = remote::split_remote(p).ok_or("not_found")?;
            (remote::Side::Remote(app.state::<Arc<remote::Remotes>>().get(&authority)?), inner)
        }
        (Some(p), _) => (remote::Side::Local, PathBuf::from(p)),
        (None, Some(d)) => match &d.remote {
            Some(r) => (remote::Side::Remote(r.conn.clone()), r.inner.clone()),
            None => {
                d.require_local()?;
                (remote::Side::Local, d.dir.clone())
            }
        },
        (None, None) => return Err("not_a_directory".to_owned()),
    };
    if matches!(dst_side, remote::Side::Local) && !dest_dir.is_dir() {
        return Err("not_a_directory".to_owned());
    }
    let policy = remote::conflict_policy(conflict);
    let move_after = matches!(kind, ops::OpKind::Move);
    Ok(jobs.start_task(on_progress, move |cancel, emit, ask| remote::copy_items(&src_side, &items, &dst_side, &dest_dir, policy, move_after, cancel, emit, ask)))
}

/// Por qué un envío a la cola va directo como trabajo normal: origen o destino remoto o dentro
/// de un comprimido, o mover dentro del mismo dispositivo (es un renombrado instantáneo).
fn queue_target(app: &AppHandle, kind: queue::BatchKind, id: u64, dest_id: Option<u64>, dest_path: Option<&str>) -> Result<Result<(Arc<listing::Listing>, PathBuf), String>, String> {
    let listings = app.state::<Listings>();
    let source = listings.get(id)?;
    if source.remote.is_some() || source.archive.is_some() {
        return Ok(Err("queue_unsupported".into()));
    }
    let dest = match (dest_path.filter(|p| !p.is_empty()), dest_id) {
        (Some(p), _) if remote::is_remote(p) => return Ok(Err("queue_unsupported".into())),
        (Some(p), _) => PathBuf::from(p),
        (None, Some(d)) => {
            let dest = listings.get(d)?;
            if dest.remote.is_some() || dest.archive.is_some() {
                return Ok(Err("queue_unsupported".into()));
            }
            dest.dir.clone()
        }
        (None, None) => return Err("not_a_directory".into()),
    };
    if !dest.is_dir() {
        return Err("not_a_directory".into());
    }
    if kind == queue::BatchKind::Move && queue::dest_key(&source.dir).0 == queue::dest_key(&dest).0 {
        return Ok(Err("same_device".into()));
    }
    Ok(Ok((source, dest)))
}

#[derive(serde::Serialize)]
struct QueueProbe {
    /// Motivo para hacerlo como trabajo normal en vez de encolarlo.
    direct: Option<String>,
    job: Option<u64>,
    label: String,
    batches: usize,
    media: dux_extras::media::MediaKind,
}

#[tauri::command]
async fn dux_queue_probe(app: AppHandle, kind: queue::BatchKind, id: u64, dest_id: Option<u64>, dest_path: Option<String>) -> Result<QueueProbe, String> {
    blocking(move || {
        Ok(match queue_target(&app, kind, id, dest_id, dest_path.as_deref())? {
            Err(reason) => QueueProbe { direct: Some(reason), job: None, label: String::new(), batches: 0, media: Default::default() },
            Ok((_, dest)) => {
                let p = app.state::<Arc<queue::Queues>>().probe(&dest);
                QueueProbe { direct: None, job: p.job, label: p.label, batches: p.batches, media: p.media }
            }
        })
    })
    .await
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn dux_queue_add(app: AppHandle, kind: queue::BatchKind, id: u64, indices: Vec<u32>, dest_id: Option<u64>, dest_path: Option<String>, conflict: ops::ConflictDto) -> Result<queue::AddResult, String> {
    blocking(move || {
        let (source, dest_dir) = queue_target(&app, kind, id, dest_id, dest_path.as_deref())??;
        let sources = indices.iter().map(|&i| listing::child_path(&source, i as usize).map(|(p, _)| p)).collect::<Result<Vec<_>, _>>()?;
        app.state::<Arc<ops::Jobs>>().set_limit(job_options(&app).max_jobs);
        app.state::<Arc<queue::Queues>>().add(queue::NewBatch { kind, sources, dest_dir, conflict, planned: None })
    })
    .await
}

#[tauri::command]
fn dux_queue_list(queues: State<'_, Arc<queue::Queues>>) -> Vec<queue::JobFull> {
    queues.list()
}

#[tauri::command]
fn dux_queue_control(queues: State<'_, Arc<queue::Queues>>, job: u64, action: queue::JobAction) -> Result<(), String> {
    queues.control(job, action)
}

#[tauri::command]
fn dux_queue_answer(queues: State<'_, Arc<queue::Queues>>, job: u64, decision: String, apply_to_all: bool, new_name: Option<String>) -> Result<(), String> {
    queues.answer(job, &decision, apply_to_all, new_name)
}

#[derive(Debug, Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum QueueEdit {
    Remove,
    Top,
    Up,
    Down,
    Bottom,
    Before,
}

impl QueueEdit {
    fn place(self, before: Option<u32>) -> Result<Option<queue::Place>, String> {
        Ok(match self {
            Self::Remove => None,
            Self::Top => Some(queue::Place::Top),
            Self::Up => Some(queue::Place::Up),
            Self::Down => Some(queue::Place::Down),
            Self::Bottom => Some(queue::Place::Bottom),
            Self::Before => Some(queue::Place::Before(before.ok_or("invalid_place")?)),
        })
    }
}

#[tauri::command]
fn dux_queue_batch(queues: State<'_, Arc<queue::Queues>>, job: u64, batch: u64, action: QueueEdit) -> Result<(), String> {
    match action.place(Some(u32::MAX))? {
        Some(place) => queues.move_batch(job, batch, place),
        None => queues.remove_batch(job, batch),
    }
}

#[tauri::command]
fn dux_queue_items(queues: State<'_, Arc<queue::Queues>>, job: u64, batch: u64, indices: Vec<u32>, action: QueueEdit, before: Option<u32>) -> Result<(), String> {
    match action.place(before)? {
        Some(place) => queues.move_items(job, batch, &indices, place),
        None => queues.remove_items(job, batch, &indices),
    }
}

#[derive(serde::Serialize)]
struct MediaRow {
    kind: dux_extras::media::MediaKind,
    recommended: dux_extras::media::Recommendation,
}

#[derive(serde::Serialize)]
struct MediaReport {
    machine: dux_extras::media::Machine,
    /// Medio de cada ruta pedida, en el mismo orden.
    paths: Vec<dux_extras::media::MediaInfo>,
    /// Recomendado al copiar dentro de cada tipo de medio en este equipo.
    table: Vec<MediaRow>,
    /// Con dos rutas, lo que se aplicaría copiando de la primera a la segunda con los ajustes de ahora.
    limits: Option<settings::QueueLimits>,
}

/// Medio de las rutas y valores de la cola recomendados para este equipo.
#[tauri::command]
async fn dux_media_report(app: AppHandle, paths: Vec<String>) -> Result<MediaReport, String> {
    use dux_extras::media::{self, MediaKind};
    blocking(move || {
        let machine = media::machine();
        let found: Vec<media::MediaInfo> = paths.iter().take(8).map(|p| media::detect(Path::new(p))).collect();
        let table = MediaKind::ALL
            .iter()
            .map(|&kind| {
                let info = media::MediaInfo { kind, ..media::MediaInfo::unknown() };
                MediaRow { kind, recommended: media::recommend(&info, &info, machine.cpus) }
            })
            .collect();
        let limits = match found.as_slice() {
            [src, dst, ..] => {
                let queue = settings_path(&app).map(|p| settings::load(&p).queue).unwrap_or_default();
                Some(queue.limits(media::recommend(src, dst, machine.cpus), machine.parallel_devices))
            }
            _ => None,
        };
        Ok(MediaReport { machine, paths: found, table, limits })
    })
    .await
}

/// Botón «Medir»: copia un juego de prueba a la ruta y recomienda hilos y copias a la vez.
#[tauri::command]
async fn dux_media_measure(path: String) -> Result<bench::Measure, String> {
    blocking(move || bench::measure(Path::new(&path))).await
}

#[tauri::command]
fn dux_queue_history(queues: State<'_, Arc<queue::Queues>>) -> Vec<history::Summary> {
    queues.history()
}

#[tauri::command]
fn dux_queue_history_entry(queues: State<'_, Arc<queue::Queues>>, id: u64) -> Result<history::Entry, String> {
    queues.history_entry(id).ok_or_else(|| "history_gone".to_owned())
}

/// Borra una entrada del historial, o todo con `id` vacío.
#[tauri::command]
fn dux_queue_history_remove(queues: State<'_, Arc<queue::Queues>>, id: Option<u64>) {
    queues.history_remove(id);
}

/// Vuelve a poner en la cola lo que falló de un trabajo del historial. Devuelve cuántos lotes.
#[tauri::command]
async fn dux_queue_retry(app: AppHandle, id: u64) -> Result<usize, String> {
    blocking(move || app.state::<Arc<queue::Queues>>().retry(id).map(|added| added.len())).await
}

/// Guarda lo pendiente de un trabajo (o de todos) en `path`. Devuelve cuántos elementos.
#[tauri::command]
async fn dux_queue_export(app: AppHandle, job: Option<u64>, path: String, overwrite: bool) -> Result<usize, String> {
    blocking(move || {
        let remaining = app.state::<Arc<queue::Queues>>().remaining(job, false);
        let count = remaining.iter().flat_map(|r| &r.batches).map(|b| b.items.len()).sum();
        if count == 0 {
            return Err("nothing_to_export".into());
        }
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
        queuefile::write(Path::new(&path), &queuefile::build(&remaining, now), overwrite)?;
        Ok(count)
    })
    .await
}

#[tauri::command]
async fn dux_queue_import(app: AppHandle, path: String) -> Result<queuefile::Preview, String> {
    blocking(move || app.state::<Arc<queue::Queues>>().import_preview(Path::new(&path), None)).await
}

#[tauri::command]
async fn dux_queue_import_commit(app: AppHandle, token: u64, with_warnings: bool) -> Result<usize, String> {
    blocking(move || {
        app.state::<Arc<ops::Jobs>>().set_limit(job_options(&app).max_jobs);
        let queues = app.state::<Arc<queue::Queues>>().inner().clone();
        Ok(queues.import_commit(token, with_warnings)?.len())
    })
    .await
}

#[tauri::command]
fn dux_queue_import_discard(queues: State<'_, Arc<queue::Queues>>, token: u64) {
    queues.import_discard(token);
}

/// La cola que quedó pendiente en la sesión anterior, ya validada, si la hay.
#[tauri::command]
async fn dux_queue_recovered(app: AppHandle) -> Result<Option<queuefile::Preview>, String> {
    blocking(move || {
        let Some(path) = dirs::data_dir(&app).map(|d| d.join(RECOVERED_QUEUE)) else { return Ok(None) };
        if !path.is_file() {
            return Ok(None);
        }
        match app.state::<Arc<queue::Queues>>().import_preview(&path, Some(path.clone())) {
            Ok(preview) => Ok(Some(preview)),
            Err(_) => {
                let _ = std::fs::remove_file(&path);
                Ok(None)
            }
        }
    })
    .await
}

#[tauri::command]
fn dux_ops_control(jobs: State<'_, Arc<ops::Jobs>>, id: u64, action: ops::ControlAction) -> Result<(), String> {
    jobs.control(id, action)
}

#[tauri::command]
fn dux_ops_answer(jobs: State<'_, Arc<ops::Jobs>>, id: u64, decision: String, apply_to_all: bool, new_name: Option<String>) -> Result<(), String> {
    jobs.answer(id, &decision, apply_to_all, new_name)
}

/// Deshace (o rehace) el último trabajo. Devuelve el id del trabajo que lo ejecuta.
#[tauri::command]
fn dux_ops_undo(app: AppHandle, jobs: State<'_, Arc<ops::Jobs>>, redo: bool, on_progress: tauri::ipc::Channel<ops::ProgressDto>) -> Result<u64, String> {
    let record = jobs.take_undo(redo).ok_or("nothing_to_undo")?;
    Ok(jobs.start_work(ops::Work::Undo(record, redo), job_options(&app), on_progress))
}

#[tauri::command]
fn dux_ops_undo_depth(jobs: State<'_, Arc<ops::Jobs>>) -> (usize, usize) {
    jobs.undo_depth()
}

/// Trabajos que quedaron a medias en una ejecución anterior.
#[tauri::command]
async fn dux_ops_pending(app: AppHandle) -> Result<Vec<ops::PendingDto>, String> {
    blocking(move || Ok(journal_dir(&app).map(|d| ops::pending(&d)).unwrap_or_default())).await
}

#[tauri::command]
fn dux_ops_resume(app: AppHandle, jobs: State<'_, Arc<ops::Jobs>>, journal: String, on_progress: tauri::ipc::Channel<ops::ProgressDto>) -> Result<u64, String> {
    let dir = journal_dir(&app).ok_or("journal_invalid")?;
    let journal = ops::checked_journal(&dir, &journal)?;
    Ok(jobs.start_work(ops::Work::Resume(journal), job_options(&app), on_progress))
}

#[tauri::command]
async fn dux_ops_discard(app: AppHandle, journal: String) -> Result<u64, String> {
    blocking(move || {
        let dir = journal_dir(&app).ok_or("journal_invalid")?;
        dux_ops::discard(&ops::checked_journal(&dir, &journal)?)
    })
    .await
}

#[tauri::command]
async fn dux_rename(app: AppHandle, id: u64, index: usize, name: String) -> Result<String, String> {
    blocking(move || {
        dux_core::names::validate_component(&name).map_err(|e| format!("invalid_name:{}", e.code()))?;
        let listing = app.state::<Listings>().get(id)?;
        if let Some(inside) = &listing.archive {
            let entry = listing.entries.get(index).ok_or("index_out_of_range")?;
            let change = dux_archive::Change::Rename { from: archive::join_inner(&inside.inner, &entry.display), to: name.clone() };
            app.state::<archive::Archives>().edit(&inside.archive, change, &AtomicBool::new(false), &mut |_| {}).map_err(|e| archive_error(&e))?;
            return Ok(name);
        }
        if let Some(r) = &listing.remote {
            let (from, _) = listing::remote_child(&listing, index)?;
            let to = remote::join(&r.inner, std::ffi::OsStr::new(&name));
            if r.conn.vfs.stat(&to).is_ok() {
                return Err("already_exists".to_owned());
            }
            r.conn.vfs.rename(&from, &to, false).map_err(|e| e.code())?;
            return Ok(name);
        }
        listing.require_local()?;
        let (path, _) = listing::child_path(&listing, index)?;
        let (_, record) = dux_ops::rename_with_undo(&path, &name)?;
        app.state::<Arc<ops::Jobs>>().remember_undo(record);
        if job_options(&app).copy_comments {
            comments::rename(&path, &path.with_file_name(&name));
        }
        Ok(name)
    })
    .await
}

#[tauri::command]
fn dux_search_start(
    searches: State<'_, Arc<search::Searches>>,
    archives: State<'_, archive::Archives>,
    indexes: State<'_, Arc<nameindex::Indexes>>,
    query: search::QueryDto,
    on_batch: tauri::ipc::Channel<search::BatchDto>,
) -> Result<u64, String> {
    let lister = query.archives.then(|| search::DiskArchives { passwords: archives.passwords() });
    let use_index = query.use_index && !query.archives;
    let query = search::build_query(query)?;
    let index = if use_index { indexes.find(&query) } else { None };
    Ok(searches.start(query, lister, index, on_batch))
}

#[tauri::command]
fn dux_index_status(indexes: State<'_, Arc<nameindex::Indexes>>) -> Vec<nameindex::IndexStatusDto> {
    indexes.status()
}

#[tauri::command]
fn dux_index_rebuild(indexes: State<'_, Arc<nameindex::Indexes>>) {
    indexes.rebuild();
}

#[tauri::command]
fn dux_dupes_start(
    searches: State<'_, Arc<search::Searches>>,
    query: search::DupesDto,
    on_batch: tauri::ipc::Channel<search::DupBatchDto>,
) -> Result<u64, String> {
    let (root, options) = search::build_dupes(query)?;
    Ok(searches.start_dupes(root, options, on_batch))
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
        if let Some(r) = &listing.remote {
            let (inner, _) = listing::remote_child(&listing, index)?;
            let entry = listing.entries.get(index).ok_or("index_out_of_range")?;
            if entry.size > REMOTE_VIEW_LIMIT {
                return Err("remote_too_large_to_view".to_owned());
            }
            let dir = dirs::cache_dir(&app)?.join("view");
            std::fs::create_dir_all(&dir).map_err(|e| crate::attrs::code(&e))?;
            let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
            let temp = dir.join(format!("{stamp}.tmp"));
            let written = (|| {
                let mut out = std::fs::File::options().write(true).create_new(true).open(&temp).map_err(|e| crate::attrs::code(&e))?;
                let reader = r.conn.vfs.open_read(&inner, 0).map_err(|e| e.code())?;
                std::io::copy(&mut std::io::Read::take(reader, REMOTE_VIEW_LIMIT), &mut out).map_err(|e| crate::attrs::code(&e))?;
                Ok::<(), String>(())
            })();
            if let Err(code) = written {
                let _ = std::fs::remove_file(&temp);
                return Err(code);
            }
            return app.state::<view::Views>().open_as(&temp, encoding.as_deref(), Some(&path)).inspect_err(|_| {
                let _ = std::fs::remove_file(&temp);
            });
        }
        let Some(inside) = &listing.archive else {
            return app.state::<view::Views>().open(&path, encoding.as_deref());
        };
        let entry = listing.entries.get(index).ok_or("index_out_of_range")?;
        let dir = dirs::cache_dir(&app)?.join("view");
        std::fs::create_dir_all(&dir).map_err(|e| crate::attrs::code(&e))?;
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let temp = dir.join(format!("{stamp}.tmp"));
        let written = app.state::<archive::Archives>().extract_one(&inside.archive, &archive::join_inner(&inside.inner, &entry.display), &temp).map_err(|e| e.code());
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

/// Tamaño máximo de un fichero remoto que se baja para verlo.
const REMOTE_VIEW_LIMIT: u64 = 256 * 1024 * 1024;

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
async fn dux_view_image(app: AppHandle, id: u64, max_px: u32) -> Result<view::PictureDto, String> {
    blocking(move || view::image_data_url(&*app.state::<view::Views>().get(id)?, max_px)).await
}

#[tauri::command]
async fn dux_view_text(app: AppHandle, id: u64) -> Result<view::FullTextDto, String> {
    blocking(move || view::full_text(&*app.state::<view::Views>().get(id)?)).await
}

#[tauri::command]
async fn dux_view_markdown(app: AppHandle, id: u64) -> Result<view::FullTextDto, String> {
    blocking(move || view::markdown(&*app.state::<view::Views>().get(id)?)).await
}

/// Abre en el navegador un enlace pulsado en el visor; solo `http`, `https` y `mailto`.
#[tauri::command]
fn dux_open_url(app: AppHandle, url: String) -> Result<(), String> {
    let lower = url.trim().to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("mailto:")) {
        return Err("unsupported_url".to_owned());
    }
    app.opener().open_url(url.trim(), None::<&str>).map_err(|_| "open_failed".to_owned())
}

/// Etiqueta de la ventana de vista rápida separada.
const QUICK_WINDOW: &str = "quickview";

/// Abre la ventana de vista rápida separada, o la trae al frente si ya está abierta.
#[tauri::command]
fn dux_quick_window(app: AppHandle, title: String) -> Result<(), String> {
    if let Some(w) = app.get_webview_window(QUICK_WINDOW) {
        let _ = w.unminimize();
        return w.set_focus().map_err(|e| e.to_string());
    }
    let title: String = title.chars().filter(|c| !c.is_control()).take(120).collect();
    WebviewWindowBuilder::new(&app, QUICK_WINDOW, WebviewUrl::App("index.html".into()))
        .title(title)
        .inner_size(760.0, 560.0)
        .min_inner_size(360.0, 240.0)
        .build()
        .map(|_| ())
        .map_err(|e| e.to_string())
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
    volume_mib: Option<u64>,
    on_progress: tauri::ipc::Channel<ops::ProgressDto>,
) -> Result<u64, String> {
    blocking(move || {
        dux_core::names::validate_component(&name).map_err(|e| format!("invalid_name:{}", e.code()))?;
        let listings = app.state::<Listings>();
        let (source, dest) = (listings.get(id)?, listings.get(dest_id)?);
        if source.archive.is_some() || dest.archive.is_some() {
            return Err("read_only_archive".to_owned());
        }
        source.require_local()?;
        dest.require_local()?;
        let sources: Vec<PathBuf> = indices.iter().filter_map(|&i| source.entries.get(i as usize)).map(|e| source.dir.join(&e.name)).collect();
        if sources.is_empty() {
            return Err("nothing_selected".to_owned());
        }
        let options = archive::create_options(&format, password, level, volume_mib)?;
        let target = dest.dir.join(&name);
        app.state::<Arc<ops::Jobs>>().set_limit(job_options(&app).max_jobs);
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
        source.require_local()?;
        dest.require_local()?;
        let (file, _) = listing::child_path(&source, index)?;
        let archives = app.state::<archive::Archives>();
        let shared = archives.resolve(&file, password.as_deref())?.0;
        let mut target = dest.dir.clone();
        if let Some(sub) = subfolder.filter(|s| !s.is_empty()) {
            dux_core::names::validate_component(&sub).map_err(|e| format!("invalid_name:{}", e.code()))?;
            target = target.join(sub);
            if !target.is_dir() {
                std::fs::create_dir(&target).map_err(|e| crate::attrs::code(&e))?;
            }
        }
        let options = archive::extract_options(ops::archive_conflict(conflict), archives.password(&shared.file));
        app.state::<Arc<ops::Jobs>>().set_limit(job_options(&app).max_jobs);
        let worker = app.clone();
        Ok(app.state::<Arc<ops::Jobs>>().start_archive(on_progress, move |cancel, report| worker.state::<archive::Archives>().extract(&shared, vec![String::new()], target, options, cancel, report)))
    })
    .await
}

/// Comprueba la integridad del comprimido de la entrada `index` del listado `id`, sin escribir
/// nada. El resultado (ficheros y bytes comprobados) llega como el de una extracción.
#[tauri::command]
async fn dux_archive_test(app: AppHandle, id: u64, index: usize, password: Option<String>, on_progress: tauri::ipc::Channel<ops::ProgressDto>) -> Result<u64, String> {
    blocking(move || {
        let source = app.state::<Listings>().get(id)?;
        let archives = app.state::<archive::Archives>();
        let path = match &source.archive {
            Some(_) => source.dir.join(&source.entries.get(index).ok_or("index_out_of_range")?.display),
            None => {
                source.require_local()?;
                listing::child_path(&source, index)?.0
            }
        };
        let (shared, rest) = archives.resolve(&path, password.as_deref())?;
        if !rest.is_empty() {
            return Err("unsupported_format".to_owned());
        }
        let worker = app.clone();
        Ok(app.state::<Arc<ops::Jobs>>().start_archive(on_progress, move |cancel, report| {
            let tested = worker.state::<archive::Archives>().test(&shared.file, cancel, report)?;
            Ok(dux_archive::Outcome { files: tested.files, bytes: tested.bytes, ..dux_archive::Outcome::default() })
        }))
    })
    .await
}

#[tauri::command]
async fn dux_tree_children(path: String, show_hidden: bool) -> Result<Vec<tree::TreeNode>, String> {
    blocking(move || tree::children(std::path::Path::new(&path), show_hidden)).await
}

#[tauri::command]
fn dux_roots() -> roots::Roots {
    roots::Roots { home: roots::home_dir().to_string_lossy().into_owned(), roots: roots::list() }
}

/// Lo que la interfaz debe saber de la última carga de `settings.toml`: claves descartadas y si
/// era el primer arranque (sin fichero), para avisar o elegir el idioma del sistema una vez.
#[derive(Default, Clone, serde::Serialize)]
struct SettingsNotes {
    dropped: Vec<String>,
    fresh: bool,
}

static SETTINGS_NOTES: std::sync::Mutex<Option<SettingsNotes>> = std::sync::Mutex::new(None);

#[tauri::command]
async fn dux_settings_load(app: AppHandle) -> Result<Settings, String> {
    let path = settings_path(&app)?;
    blocking(move || {
        let loaded = settings::read_keeping_bad(&path);
        *SETTINGS_NOTES.lock().unwrap_or_else(|e| e.into_inner()) = Some(SettingsNotes { dropped: loaded.dropped, fresh: loaded.fresh });
        Ok(loaded.settings)
    })
    .await
}

#[tauri::command]
fn dux_settings_notes() -> SettingsNotes {
    SETTINGS_NOTES.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default()
}

#[tauri::command]
async fn dux_settings_save(app: AppHandle, settings: Settings) -> Result<Settings, String> {
    let path = settings_path(&app)?;
    blocking(move || {
        let clean = settings.normalized();
        settings::save(&path, &clean)?;
        app.state::<Arc<nameindex::Indexes>>().configure(&clean.search, &roots::home_dir());
        startup::configure(&app, &clean.interface)?;
        Ok(clean)
    })
    .await
}

fn backup_dirs(app: &AppHandle) -> Result<backup::Dirs, String> {
    Ok(backup::Dirs { config: dirs::config_dir(app)?, data: dirs::data_dir(app).ok_or("no_data_dir")? })
}

fn backup_key(app: &AppHandle) -> Result<PathBuf, String> {
    let setting = settings::load(&settings_path(app)?).connections.backup_key;
    backup::resolve_key(&setting, &roots::home_dir())
}

#[tauri::command]
async fn dux_backup_key(app: AppHandle) -> Result<String, String> {
    blocking(move || backup_key(&app).map(|k| k.to_string_lossy().into_owned())).await
}

#[tauri::command]
async fn dux_backup_export(app: AppHandle, dest: String, overwrite: bool) -> Result<backup::Summary, String> {
    blocking(move || backup::export(&backup_dirs(&app)?, &backup_key(&app)?, std::path::Path::new(&dest), overwrite)).await
}

#[tauri::command]
async fn dux_backup_inspect(app: AppHandle, path: String, passphrase: Option<String>) -> Result<backup::Summary, String> {
    blocking(move || backup::inspect(&backup_dirs(&app)?, std::path::Path::new(&path), &backup_key(&app)?, passphrase)).await
}

/// Restaura un respaldo y vuelve a cargar del disco los catálogos y almacenes; la interfaz recarga los ajustes.
#[tauri::command]
async fn dux_backup_restore(app: AppHandle, path: String, passphrase: Option<String>) -> Result<backup::Summary, String> {
    blocking(move || {
        let summary = backup::restore(&backup_dirs(&app)?, std::path::Path::new(&path), &backup_key(&app)?, passphrase)?;
        app.state::<remote::SshCatalog>().reload();
        app.state::<remote::FtpCatalog>().reload();
        app.state::<extras::Extras>().reload();
        app.state::<organize::Organizer>().reload();
        Ok(summary)
    })
    .await
}

/// Fichero local de la entrada que pide una URL `thumb://localhost/<listado>/<índice>`.
fn thumb_target(app: &AppHandle, raw_path: &str) -> Result<PathBuf, u16> {
    let decoded = percent_encoding::percent_decode_str(raw_path).decode_utf8_lossy();
    let mut parts = decoded.trim_matches('/').split('/');
    let id: u64 = parts.next().and_then(|v| v.parse().ok()).ok_or(400u16)?;
    let index: usize = parts.next().and_then(|v| v.parse().ok()).ok_or(400u16)?;
    let listing = app.state::<Listings>().get(id).map_err(|_| 404u16)?;
    if !listing.is_local() {
        return Err(404);
    }
    match listing::child_path(&listing, index) {
        Ok((path, false)) => Ok(path),
        _ => Err(404),
    }
}

fn thumb_response(result: Result<Vec<u8>, u16>) -> tauri::http::Response<Vec<u8>> {
    let builder = tauri::http::Response::builder();
    match result {
        Ok(png) => builder
            .header(tauri::http::header::CONTENT_TYPE, "image/png")
            .header(tauri::http::header::CACHE_CONTROL, "max-age=31536000, immutable")
            .body(png),
        Err(code) => builder.status(code).header(tauri::http::header::CACHE_CONTROL, "no-store").body(Vec::new()),
    }
    .unwrap_or_default()
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_autostart::Builder::new().args([startup::AUTOSTART_ARG]).build())
        .manage(Listings::default())
        .manage(Arc::new(ops::Jobs::default()))
        .manage(Arc::new(search::Searches::default()))
        .manage(view::Views::default())
        .manage(archive::Archives::default())
        .manage(Arc::new(tools::Tools::default()))
        .manage(Arc::new(usage::Usage::default()))
        .manage(Arc::new(props::Counts::default()))
        .manage(Arc::new(remote::Remotes::default()))
        .manage(Arc::new(term::Terms::default()))
        .register_asynchronous_uri_scheme_protocol("thumb", |ctx, request, responder| {
            let app = ctx.app_handle().clone();
            let query = request.uri().query().unwrap_or("").to_owned();
            let reply: thumbs::Reply = Box::new(move |result| responder.respond(thumb_response(result)));
            match thumb_target(&app, request.uri().path()) {
                Ok(path) => app.state::<Arc<thumbs::Thumbs>>().request(path, thumbs::parse_opts(&query), reply),
                Err(code) => reply(Err(code)),
            }
        })
        .setup(|app| {
            dux_sandbox::require_isolation();
            if let Ok(exe) = std::env::current_exe() {
                dux_sandbox::use_program(exe);
            }
            if let Ok(cache) = dirs::cache_dir(app.handle()) {
                app.state::<archive::Archives>().set_nested_dir(cache.join("nested"));
            }
            let thumb_cache = match dirs::portable_root() {
                Some(_) => dirs::cache_dir(app.handle()).ok().map(|d| d.join("thumbnails")),
                None => Some(thumbs::shared_cache_root(&roots::home_dir())),
            };
            app.manage(thumbs::Thumbs::new(thumb_cache));
            let search_settings = settings_path(app.handle()).map(|p| settings::load(&p).search).unwrap_or_default();
            let index_cache = dirs::cache_dir(app.handle()).ok().map(|d| d.join("nameindex"));
            app.manage(nameindex::Indexes::start(index_cache, &search_settings, &roots::home_dir()));
            app.manage(watch::Watcher::new(app.handle().clone()));
            app.manage(extras::Extras::load(dirs::data_dir(app.handle())));
            let own = [dirs::config_dir(app.handle()).ok(), dirs::data_dir(app.handle()), dirs::cache_dir(app.handle()).ok()].into_iter().flatten().collect();
            app.manage(organize::Organizer::load(dirs::data_dir(app.handle()), own));
            app.manage(remote::SshCatalog::load(dirs::data_dir(app.handle())));
            app.manage(remote::FtpCatalog::load(dirs::data_dir(app.handle())));
            let (emitter, settings_app) = (app.handle().clone(), app.handle().clone());
            let jobs = app.state::<Arc<ops::Jobs>>().inner().clone();
            let mut queues = queue::Queues::new(jobs, move || job_options(&settings_app), move |event| {
                let _ = emitter.emit("dux://queue", event);
            });
            if let Some(dir) = dirs::data_dir(app.handle()) {
                queues = queues.with_store(dir.join(QUEUE_FILE), &dir.join(RECOVERED_QUEUE)).with_history(dir.join(QUEUE_HISTORY));
            }
            app.manage(Arc::new(queues));
            let ui = settings_path(app.handle()).map(|p| settings::load(&p).interface).unwrap_or_default();
            let from_autostart = std::env::args().any(|a| a == startup::AUTOSTART_ARG);
            startup::apply(app.handle(), &ui, from_autostart);
            let _ = startup::configure(app.handle(), &ui);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            dragout::dux_drag_start,
            dragout::dux_drop_source,
            dux_list_open,
            dux_list_page,
            dux_list_close,
            dux_list_find,
            dux_list_filter,
            dux_selection_save,
            dux_selection_load,
            dux_comment_set,
            dux_user_run,
            dux_list_index_of,
            dux_list_sum,
            dux_list_match,
            dux_watch_set,
            dux_clipboard_copy,
            dux_clipboard_read,
            dux_clipboard_files,
            dux_app_quit,
            dux_view_open_path,
            dux_text_read,
            dux_text_read_path,
            dux_text_save,
            dux_clipboard_write,
            dux_entry_open,
            dux_make_dir,
            dux_ops_start,
            dux_queue_probe,
            dux_queue_add,
            dux_queue_list,
            dux_queue_control,
            dux_queue_answer,
            dux_queue_batch,
            dux_queue_items,
            dux_queue_history,
            dux_queue_history_entry,
            dux_queue_history_remove,
            dux_media_report,
            dux_media_measure,
            dux_queue_retry,
            dux_queue_export,
            dux_queue_import,
            dux_queue_import_commit,
            dux_queue_import_discard,
            dux_queue_recovered,
            dux_ops_control,
            dux_ops_answer,
            dux_ops_undo,
            dux_ops_undo_depth,
            dux_ops_pending,
            dux_ops_resume,
            dux_ops_discard,
            dux_rename,
            dux_search_start,
            dux_index_status,
            dux_index_rebuild,
            dux_search_cancel,
            dux_dupes_start,
            dux_view_open,
            dux_view_lines,
            dux_view_hex,
            dux_view_text,
            dux_view_markdown,
            dux_open_url,
            dux_quick_window,
            dux_view_search,
            dux_view_image,
            dux_view_close,
            dux_archive_create,
            dux_archive_extract_all,
            dux_archive_test,
            dux_roots,
            dux_tree_children,
            dux_entry_edit,
            dux_decor,
            dux_recent_record,
            dux_recent_dirs,
            dux_shelf_list,
            dux_shelf_add,
            dux_shelf_remove,
            dux_tags_defs,
            dux_tags_set,
            dux_usage_scan,
            dux_usage_map,
            dux_usage_cancel,
            dux_organize_rules,
            dux_organize_set_rules,
            dux_organize_reset,
            dux_organize_preview,
            dux_organize_apply,
            dux_organize_undo,
            dux_organize_can_undo,
            dux_ssh_catalog,
            dux_ssh_save,
            dux_ssh_delete,
            dux_ssh_import,
            dux_ssh_connect,
            dux_ssh_cancel,
            dux_ftp_catalog,
            dux_ftp_save,
            dux_ftp_delete,
            dux_ftp_connect,
            dux_prompt_answer,
            dux_remote_list,
            dux_remote_disconnect,
            dux_remote_reconnect,
            tools::dux_tools_rename_preview,
            tools::dux_tools_rename_preview_paths,
            tools::dux_tools_rename_apply_paths,
            tools::dux_tools_rename_apply,
            tools::dux_tools_rename_undo,
            tools::dux_tools_rename_can_undo,
            tools::dux_tools_compare_panels,
            term::dux_term_open,
            term::dux_term_write,
            term::dux_term_resize,
            term::dux_term_close,
            sshkeys::dux_keys_list,
            sshkeys::dux_keys_generate,
            sshkeys::dux_known_list,
            sshkeys::dux_known_remove,
            sshkeys::dux_authorized_list,
            sshkeys::dux_authorized_add,
            sshkeys::dux_authorized_remove,
            tools::dux_tools_sync_compare,
            tools::dux_tools_sync_set_action,
            tools::dux_tools_sync_set_mode,
            tools::dux_tools_sync_discard,
            tools::dux_tools_sync_run,
            tools::dux_tools_cancel,
            tools::dux_tools_algorithms,
            tools::dux_tools_checksum_create,
            tools::dux_tools_checksum_verify,
            tools::dux_tools_split,
            tools::dux_tools_join,
            tools::dux_tools_encode,
            tools::dux_tools_decode,
            tools::dux_tools_diff,
            dux_attrs_set,
            dux_props_get,
            dux_props_count,
            dux_props_cancel,
            dux_open_with_list,
            dux_open_with,
            dux_link_create,
            dux_settings_load,
            dux_settings_notes,
            dux_backup_key,
            dux_backup_export,
            dux_backup_inspect,
            dux_backup_restore,
            dux_settings_save,
        ])
        .build(tauri::generate_context!())
        .expect("error while running tauri application")
        .run(|app, event| match event {
            tauri::RunEvent::Exit => {
                app.state::<Arc<term::Terms>>().close_all();
                app.state::<archive::Archives>().clear_nested();
            }
            tauri::RunEvent::WindowEvent { label, event: WindowEvent::CloseRequested { api, .. }, .. } => {
                if label == "main" && startup::close_to_tray(app) {
                    api.prevent_close();
                    if let Some(w) = app.get_webview_window("main") {
                        let _ = w.hide();
                    }
                }
            }
            tauri::RunEvent::WindowEvent { label, event: WindowEvent::Destroyed, .. } => {
                if label == "main" {
                    if let Some(w) = app.get_webview_window(QUICK_WINDOW) {
                        let _ = w.close();
                    }
                } else if label == QUICK_WINDOW {
                    let _ = app.emit("dux://quick-closed", ());
                }
            }
            _ => {}
        });
}
