//! Búsquedas de ficheros en segundo plano. Los resultados viajan a la interfaz por lotes
//! (como mucho uno cada 100 ms) y la búsqueda se corta sola al llegar a `MAX_RESULTS`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dux_search::{ContentQuery, Event, KindFilter, NamePattern, Query};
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

impl Searches {
    pub fn start(self: &Arc<Self>, query: Query, on_batch: Channel<BatchDto>) -> u64 {
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let cancel = Arc::new(AtomicBool::new(false));
        self.running.lock().unwrap().insert(id, cancel.clone());
        let searches = self.clone();
        std::thread::spawn(move || {
            let mut batch = BatchDto::default();
            let mut last = Instant::now();
            let mut sent = 0u64;
            let mut truncated = false;
            let outcome = dux_search::search(&query, &cancel, &mut |event| {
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
            });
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
            whole_word: false, text_invert: false,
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
        Arc::new(Searches::default()).start(query, channel);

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
}
