//! Búsquedas de ficheros en segundo plano. Los resultados viajan a la interfaz por lotes
//! (como mucho uno cada 100 ms) y la búsqueda se corta sola al llegar a `MAX_RESULTS`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use dux_search::{Age, AgeUnit, ArchiveItem, ArchiveLister, ContentQuery, DupOptions, DupPhase, Event, KindFilter, NameIndex, NameMask, NamePattern, Query};
use serde::{Deserialize, Serialize};
use tauri::ipc::Channel;

pub const MAX_RESULTS: u64 = 100_000;
const BATCH_EVERY: Duration = Duration::from_millis(100);

#[derive(Default)]
pub struct Searches {
    next: AtomicU64,
    running: Mutex<HashMap<u64, Arc<AtomicBool>>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct QueryDto {
    pub root: String,
    pub name: String,
    pub name_regex: bool,
    pub case_sensitive: bool,
    pub max_depth: Option<u32>,
    pub include_hidden: bool,
    pub kind: String,
    pub min_size: Option<u64>,
    pub max_size: Option<u64>,
    pub modified_from_ms: Option<i64>,
    pub modified_to_ms: Option<i64>,
    pub text: String,
    pub text_regex: bool,
    pub text_case_sensitive: bool,
    pub whole_word: bool,
    pub text_invert: bool,
    #[serde(default)]
    pub newer_amount: Option<u64>,
    #[serde(default)]
    pub newer_unit: String,
    #[serde(default)]
    pub attr_hidden: Option<bool>,
    #[serde(default)]
    pub attr_readonly: Option<bool>,
    #[serde(default)]
    pub archives: bool,
    #[serde(default)]
    pub use_index: bool,
}

const ARCHIVE_EXTS: &[&str] = &[
    ".zip", ".jar", ".7z", ".rar", ".tar", ".tar.gz", ".tgz", ".tar.xz", ".txz", ".tar.bz2", ".tbz2", ".tbz", ".tar.zst", ".tzst",
];

/// Lector de comprimidos del disco para buscar dentro de ellos, con las contraseñas que el
/// usuario ya dio en esta sesión. Un comprimido cifrado sin contraseña conocida se lista si sus
/// nombres van en claro y, si no, da un error que la búsqueda cuenta y salta.
pub struct DiskArchives {
    pub passwords: HashMap<PathBuf, String>,
}

impl ArchiveLister for DiskArchives {
    fn wants(&self, name: &str) -> bool {
        let lower = name.to_lowercase();
        ARCHIVE_EXTS.iter().any(|ext| lower.ends_with(ext))
    }

    fn list(&self, path: &std::path::Path, cancel: &AtomicBool) -> Result<Vec<ArchiveItem>, String> {
        let request = dux_sandbox::Request::Index { path: path.to_path_buf(), password: self.passwords.get(path).cloned() };
        let dux_sandbox::Reply::Index(listing) = dux_sandbox::call(&request, cancel, &mut |_| {}).map_err(|e| e.code())? else {
            return Err(dux_archive::ArchiveError::Crashed.code());
        };
        Ok(listing
            .entries
            .into_iter()
            .filter(|e| dux_archive::is_safe_inner(&e.path))
            .map(|e| ArchiveItem { path: e.path, is_dir: e.is_dir, size: e.size, modified_ms: e.mtime_ms })
            .collect())
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct MatchDto {
    pub path: String,
    pub dir: bool,
    pub size: u64,
    pub mtime: Option<i64>,
    pub line: Option<(u64, String)>,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct BatchDto {
    pub matches: Vec<MatchDto>,
    pub dirs_scanned: u64,
    pub files_scanned: u64,
    pub current: String,
    pub errors: u64,
    pub done: bool,
    pub cancelled: bool,
    pub truncated: bool,
    /// Momento de la última puesta al día del índice de nombres usado; `None` si se recorrió el disco.
    pub indexed_ms: Option<i64>,
}

pub fn build_query(dto: QueryDto) -> Result<Query, String> {
    if dto.root.is_empty() {
        return Err("no_roots".into());
    }
    let mut query = Query::in_dir(PathBuf::from(&dto.root));
    let name = if dto.name.trim().is_empty() { "*".to_owned() } else { dto.name };
    query.name = if dto.name_regex { NamePattern::Regex(name) } else { NamePattern::Mask(name) };
    query.case_sensitive = dto.case_sensitive;
    query.max_depth = dto.max_depth;
    query.include_hidden = dto.include_hidden;
    query.kind = match dto.kind.as_str() {
        "files" => KindFilter::Files,
        "dirs" => KindFilter::Dirs,
        _ => KindFilter::Both,
    };
    query.min_size = dto.min_size;
    query.max_size = dto.max_size;
    query.modified_from_ms = dto.modified_from_ms;
    query.modified_to_ms = dto.modified_to_ms;
    if let (Some(from), Some(to)) = (dto.min_size, dto.max_size)
        && from > to
    {
        return Err("search_size_range".into());
    }
    if let (Some(from), Some(to)) = (dto.modified_from_ms, dto.modified_to_ms)
        && from > to
    {
        return Err("search_date_range".into());
    }
    if let Some(amount) = dto.newer_amount.filter(|&n| n > 0) {
        let unit = match dto.newer_unit.as_str() {
            "minutes" => AgeUnit::Minutes,
            "hours" => AgeUnit::Hours,
            "days" => AgeUnit::Days,
            "weeks" => AgeUnit::Weeks,
            "months" => AgeUnit::Months,
            "years" => AgeUnit::Years,
            _ => return Err("search_bad_age".into()),
        };
        query.not_older_than = Some(Age { amount, unit });
    }
    query.attr_hidden = dto.attr_hidden;
    query.attr_readonly = dto.attr_readonly;
    if dto.attr_hidden == Some(true) {
        query.include_hidden = true;
    }
    if !dto.text.is_empty() {
        let mut content = ContentQuery::literal(dto.text);
        content.regex = dto.text_regex;
        content.case_sensitive = dto.text_case_sensitive;
        content.whole_word = dto.whole_word;
        content.invert = dto.text_invert;
        query.content = Some(content);
    }
    query.validate().map_err(|e| e.code().to_owned())?;
    Ok(query)
}

#[derive(Debug, Clone, Deserialize)]
pub struct DupesDto {
    pub root: String,
    pub name: String,
    pub include_hidden: bool,
    pub max_depth: Option<u32>,
    pub min_size: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DupGroupDto {
    pub size: u64,
    pub files: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct DupBatchDto {
    pub phase: &'static str,
    pub files_scanned: u64,
    pub candidates: u64,
    pub bytes_hashed: u64,
    pub bytes_total: u64,
    pub current: String,
    pub groups: Vec<DupGroupDto>,
    pub errors: u64,
    pub done: bool,
    pub cancelled: bool,
    pub truncated: bool,
}

fn phase_name(phase: DupPhase) -> &'static str {
    match phase {
        DupPhase::Scanning => "scanning",
        DupPhase::PartialHash => "partial",
        DupPhase::FullHash => "full",
        DupPhase::Done => "done",
        DupPhase::Cancelled => "cancelled",
    }
}

pub fn build_dupes(dto: DupesDto) -> Result<(PathBuf, DupOptions), String> {
    if dto.root.is_empty() {
        return Err("no_roots".into());
    }
    let name = dto.name.trim();
    let mask = if name.is_empty() { None } else { Some(NameMask::parse_search(name, false).map_err(|e| e.code().to_owned())?) };
    let options = DupOptions {
        include_hidden: dto.include_hidden,
        max_depth: dto.max_depth,
        min_size: dto.min_size.unwrap_or(0),
        name: mask,
        ..DupOptions::default()
    };
    Ok((PathBuf::from(dto.root), options))
}

impl Searches {
    /// Busca ficheros de contenido idéntico; el progreso llega por lotes y los grupos en el último.
    pub fn start_dupes(self: &Arc<Self>, root: PathBuf, options: DupOptions, on_batch: Channel<DupBatchDto>) -> u64 {
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let cancel = Arc::new(AtomicBool::new(false));
        self.running.lock().unwrap().insert(id, cancel.clone());
        let searches = self.clone();
        std::thread::spawn(move || {
            let report = dux_search::find_duplicates(&[root], &options, &cancel, &mut |p| {
                let _ = on_batch.send(DupBatchDto {
                    phase: phase_name(p.phase),
                    files_scanned: p.files_scanned,
                    candidates: p.candidates,
                    bytes_hashed: p.bytes_hashed,
                    bytes_total: p.bytes_total,
                    current: p.current.to_string_lossy().into_owned(),
                    ..DupBatchDto::default()
                });
            });
            searches.running.lock().unwrap().remove(&id);
            let mut files = 0u64;
            let mut truncated = report.truncated;
            let mut groups = Vec::new();
            for g in report.groups {
                if files + g.files.len() as u64 > MAX_RESULTS {
                    truncated = true;
                    break;
                }
                files += g.files.len() as u64;
                groups.push(DupGroupDto { size: g.size, files: g.files.iter().map(|f| f.to_string_lossy().into_owned()).collect() });
            }
            let _ = on_batch.send(DupBatchDto {
                phase: if report.cancelled { "cancelled" } else { "done" },
                files_scanned: report.files_scanned,
                candidates: files,
                groups,
                errors: report.errors.len() as u64 + report.errors_dropped,
                done: true,
                cancelled: report.cancelled,
                truncated,
                ..DupBatchDto::default()
            });
        });
        id
    }


    pub fn start(self: &Arc<Self>, query: Query, archives: Option<DiskArchives>, index: Option<Arc<RwLock<NameIndex>>>, on_batch: Channel<BatchDto>) -> u64 {
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let cancel = Arc::new(AtomicBool::new(false));
        self.running.lock().unwrap().insert(id, cancel.clone());
        let searches = self.clone();
        std::thread::spawn(move || {
            let mut batch = BatchDto::default();
            let mut last = Instant::now();
            let mut sent = 0u64;
            let mut truncated = false;
            let lister = archives.as_ref().map(|a| a as &dyn ArchiveLister);
            let guard = index.as_ref().and_then(|ix| ix.read().ok());
            batch.indexed_ms = guard.as_ref().map(|ix| ix.stats().updated_ms);
            let mut on_event = |event| {
                match event {
                    Event::Match { path, is_dir, size, modified_ms, line } => {
                        if sent + batch.matches.len() as u64 >= MAX_RESULTS {
                            truncated = true;
                            cancel.store(true, Ordering::Relaxed);
                            return;
                        }
                        batch.matches.push(MatchDto { path: path.to_string_lossy().into_owned(), dir: is_dir, size, mtime: modified_ms, line });
                    }
                    Event::Progress { dirs_scanned, files_scanned, current_dir } => {
                        batch.dirs_scanned = dirs_scanned;
                        batch.files_scanned = files_scanned;
                        batch.current = current_dir.to_string_lossy().into_owned();
                    }
                    Event::Error { .. } => batch.errors += 1,
                }
                if last.elapsed() >= BATCH_EVERY || batch.matches.len() >= 2000 {
                    last = Instant::now();
                    sent += batch.matches.len() as u64;
                    let _ = on_batch.send(batch.clone());
                    batch.matches.clear();
                }
            };
            let outcome = match &guard {
                Some(ix) => ix.search(&query, &cancel, &mut on_event),
                None => dux_search::search_with(&query, lister, &cancel, &mut on_event),
            };
            drop(guard);
            searches.running.lock().unwrap().remove(&id);
            if let Ok(summary) = &outcome {
                batch.dirs_scanned = summary.dirs_scanned;
                batch.files_scanned = summary.files_scanned;
                batch.errors = summary.errors;
            }
            batch.done = true;
            batch.truncated = truncated;
            batch.cancelled = !truncated && cancel.load(Ordering::Relaxed);
            batch.current.clear();
            let _ = on_batch.send(batch);
        });
        id
    }

    pub fn cancel(&self, id: u64) {
        if let Some(flag) = self.running.lock().unwrap().get(&id) {
            flag.store(true, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dto(root: &str) -> QueryDto {
        QueryDto {
            root: root.to_owned(), name: String::new(), name_regex: false, case_sensitive: false, max_depth: None,
            include_hidden: true, kind: "both".into(), min_size: None, max_size: None, modified_from_ms: None,
            modified_to_ms: None, text: String::new(), text_regex: false, text_case_sensitive: false,
            whole_word: false, text_invert: false, newer_amount: None, newer_unit: String::new(), attr_hidden: None,
            attr_readonly: None, archives: false, use_index: false,
        }
    }

    #[test]
    fn una_consulta_sin_raiz_o_con_regex_invalida_se_rechaza() {
        assert_eq!(build_query(dto("")).err(), Some("no_roots".to_owned()));
        let bad = QueryDto { name: "([".into(), name_regex: true, ..dto("/tmp") };
        assert_eq!(build_query(bad).err(), Some("invalid_pattern".to_owned()));
        assert!(build_query(dto("/tmp")).is_ok());
    }

    #[test]
    fn los_filtros_de_tamano_fecha_y_atributos_llegan_a_la_consulta() {
        let q = build_query(QueryDto {
            min_size: Some(10), max_size: Some(20), newer_amount: Some(3), newer_unit: "weeks".into(),
            attr_hidden: Some(true), attr_readonly: Some(false), include_hidden: false, ..dto("/tmp")
        })
        .unwrap();
        assert_eq!((q.min_size, q.max_size), (Some(10), Some(20)));
        assert_eq!(q.not_older_than, Some(Age { amount: 3, unit: AgeUnit::Weeks }));
        assert_eq!((q.attr_hidden, q.attr_readonly, q.include_hidden), (Some(true), Some(false), true), "solo ocultos implica recorrerlos");
        assert_eq!(build_query(QueryDto { newer_amount: Some(0), newer_unit: "raro".into(), ..dto("/tmp") }).unwrap().not_older_than, None);
        assert_eq!(build_query(QueryDto { newer_amount: Some(1), newer_unit: "raro".into(), ..dto("/tmp") }).err(), Some("search_bad_age".to_owned()));
        assert_eq!(build_query(QueryDto { min_size: Some(5), max_size: Some(1), ..dto("/tmp") }).err(), Some("search_size_range".to_owned()));
        assert_eq!(build_query(QueryDto { modified_from_ms: Some(5), modified_to_ms: Some(1), ..dto("/tmp") }).err(), Some("search_date_range".to_owned()));
    }

    #[test]
    fn la_busqueda_de_duplicados_entrega_los_grupos_en_el_ultimo_lote() {
        use std::sync::mpsc;
        use tauri::ipc::InvokeResponseBody;

        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join("sub")).unwrap();
        std::fs::write(tmp.path().join("a.jpg"), "misma foto").unwrap();
        std::fs::write(tmp.path().join("sub/b.jpg"), "misma foto").unwrap();
        std::fs::write(tmp.path().join("c.txt"), "misma foto").unwrap();
        std::fs::write(tmp.path().join("d.jpg"), "otra").unwrap();

        let (tx, rx) = mpsc::channel::<String>();
        let channel = Channel::new(move |body| {
            if let InvokeResponseBody::Json(json) = body {
                let _ = tx.send(json);
            }
            Ok(())
        });
        let dto = DupesDto { root: tmp.path().to_string_lossy().into_owned(), name: "*.jpg".into(), include_hidden: true, max_depth: None, min_size: None };
        let (root, options) = build_dupes(dto).unwrap();
        Arc::new(Searches::default()).start_dupes(root, options, channel);
        loop {
            let batch: serde_json::Value = serde_json::from_str(&rx.recv_timeout(Duration::from_secs(10)).unwrap()).unwrap();
            if batch["done"] == true {
                let groups = batch["groups"].as_array().unwrap();
                assert_eq!(groups.len(), 1);
                let files: Vec<&str> = groups[0]["files"].as_array().unwrap().iter().map(|f| f.as_str().unwrap()).collect();
                assert_eq!(files.len(), 2);
                assert!(files[0].ends_with("a.jpg") && files[1].ends_with("b.jpg"));
                assert_eq!(batch["phase"], "done");
                break;
            }
        }
        let bad = DupesDto { root: String::new(), name: String::new(), include_hidden: true, max_depth: None, min_size: None };
        assert_eq!(build_dupes(bad).err(), Some("no_roots".to_owned()));
    }

    #[test]
    fn una_busqueda_lanzada_entrega_resultados_y_un_lote_final() {
        use std::sync::mpsc;
        use tauri::ipc::InvokeResponseBody;

        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join("sub")).unwrap();
        std::fs::write(tmp.path().join("sub/nota.txt"), "la clave está aquí").unwrap();
        std::fs::write(tmp.path().join("otro.txt"), "nada").unwrap();
        std::fs::write(tmp.path().join("foto.png"), "clave").unwrap();

        let (tx, rx) = mpsc::channel::<String>();
        let channel = Channel::new(move |body| {
            if let InvokeResponseBody::Json(json) = body {
                let _ = tx.send(json);
            }
            Ok(())
        });
        let query = build_query(QueryDto { name: "*.txt".into(), text: "CLAVE".into(), ..dto(&tmp.path().to_string_lossy()) }).unwrap();
        Arc::new(Searches::default()).start(query, None, None, channel);

        let mut found = Vec::new();
        loop {
            let batch: serde_json::Value = serde_json::from_str(&rx.recv_timeout(Duration::from_secs(10)).unwrap()).unwrap();
            for m in batch["matches"].as_array().unwrap() {
                found.push((m["path"].as_str().unwrap().to_owned(), m["line"][0].as_u64()));
            }
            if batch["done"] == true {
                assert_eq!(batch["cancelled"], false);
                break;
            }
        }
        assert_eq!(found.len(), 1);
        assert!(found[0].0.ends_with("nota.txt"));
        assert_eq!(found[0].1, Some(1));
    }

    #[test]
    fn con_indice_la_busqueda_sale_de_el_y_lo_dice_en_los_lotes() {
        use std::sync::mpsc;
        use tauri::ipc::InvokeResponseBody;

        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join("sub")).unwrap();
        std::fs::write(tmp.path().join("sub/nota.txt"), "x").unwrap();
        std::fs::write(tmp.path().join("otro.md"), "x").unwrap();
        let index = NameIndex::build(tmp.path(), &dux_search::BuildOptions::default(), &AtomicBool::new(false), &AtomicU64::new(0)).unwrap();
        let updated = index.stats().updated_ms;
        // lo creado después de indexar no está hasta releer la carpeta: prueba que no se recorrió el disco
        std::fs::write(tmp.path().join("sub/tarde.txt"), "x").unwrap();

        let (tx, rx) = mpsc::channel::<String>();
        let channel = Channel::new(move |body| {
            if let InvokeResponseBody::Json(json) = body {
                let _ = tx.send(json);
            }
            Ok(())
        });
        let query = build_query(QueryDto { name: "*.txt".into(), use_index: true, ..dto(&tmp.path().to_string_lossy()) }).unwrap();
        Arc::new(Searches::default()).start(query, None, Some(Arc::new(RwLock::new(index))), channel);
        let mut found = Vec::new();
        loop {
            let batch: serde_json::Value = serde_json::from_str(&rx.recv_timeout(Duration::from_secs(10)).unwrap()).unwrap();
            assert_eq!(batch["indexed_ms"], updated);
            found.extend(batch["matches"].as_array().unwrap().iter().map(|m| m["path"].as_str().unwrap().to_owned()));
            if batch["done"] == true {
                break;
            }
        }
        assert_eq!(found.len(), 1);
        assert!(found[0].ends_with("nota.txt"));
    }

    #[test]
    fn busca_dentro_de_un_zip_real_con_el_lector_del_disco() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("proyecto");
        std::fs::create_dir_all(src.join("docs")).unwrap();
        std::fs::write(src.join("docs/leeme.md"), "hola").unwrap();
        std::fs::write(src.join("main.rs"), "fn main() {}").unwrap();
        let zip = tmp.path().join("copia.ZIP");
        dux_archive::create(std::slice::from_ref(&src), &zip, &crate::archive::create_options("zip", None, None, None).unwrap(), &AtomicBool::new(false), &mut |_| {}).unwrap();
        std::fs::write(tmp.path().join("falso.zip"), "no soy un zip").unwrap();

        let query = build_query(QueryDto { name: "*.md".into(), ..dto(&tmp.path().to_string_lossy()) }).unwrap();
        let lister = DiskArchives { passwords: HashMap::new() };
        let mut found = Vec::new();
        let mut errors = 0;
        dux_search::search_with(&query, Some(&lister), &AtomicBool::new(false), &mut |e| match e {
            Event::Match { path, .. } => found.push(path),
            Event::Error { .. } => errors += 1,
            Event::Progress { .. } => {}
        })
        .unwrap();
        assert_eq!(found.len(), 2, "el del disco y el del comprimido: {found:?}");
        assert!(found.contains(&src.join("docs").join("leeme.md")));
        assert!(found.contains(&zip.join("proyecto").join("docs").join("leeme.md")), "la extensión se compara sin mayúsculas: {found:?}");
        assert_eq!(errors, 1, "un .zip que no lo es se cuenta como error y se sigue");
        assert!(crate::archive::split_virtual(&found.iter().find(|p| p.starts_with(&zip)).unwrap().clone()).is_some_and(|(file, inner)| file == zip && inner == "proyecto/docs/leeme.md"));
    }
}
