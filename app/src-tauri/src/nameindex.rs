//! Índices de nombres de las carpetas configuradas en Ajustes → Búsqueda, para que el diálogo
//! de búsqueda responda al instante. Un hilo propio los lee de la caché al arrancar, los
//! construye si faltan o han caducado (uno cada vez, con dos hilos de recorrido) y los guarda.
//! Las carpetas que el vigilante de los paneles ve cambiar se releen en el índice al momento.
//! La caché guarda los nombres de todos los ficheros: va en una carpeta solo del usuario y se
//! borra al quitar una carpeta o desactivar el índice.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use dux_search::{BuildOptions, NameIndex, Query};
use serde::Serialize;

use crate::settings::SearchSettings;

const IDLE: Duration = Duration::from_secs(60);
const BUILD_THREADS: usize = 2;

#[derive(Debug, Clone, PartialEq)]
struct Config {
    enabled: bool,
    roots: Vec<PathBuf>,
    excluded: Vec<String>,
    refresh_ms: i64,
}

impl Config {
    fn from_settings(s: &SearchSettings, home: &Path) -> Self {
        let roots = if s.index_roots.is_empty() { vec![home.to_path_buf()] } else { s.index_roots.iter().map(PathBuf::from).collect() };
        Config {
            enabled: s.index_enabled,
            roots,
            excluded: s.index_excluded.iter().map(|x| x.trim().to_lowercase()).filter(|x| !x.is_empty()).collect(),
            refresh_ms: i64::from(s.index_refresh_hours.max(1)) * 3_600_000,
        }
    }
}

struct Slot {
    root: PathBuf,
    index: Option<Arc<RwLock<NameIndex>>>,
    /// Ya se intentó leer de la caché.
    loaded: bool,
    building: Option<Arc<AtomicU64>>,
    cancel: Arc<AtomicBool>,
    error: Option<String>,
    dirty: bool,
    force: bool,
}

impl Slot {
    fn new(root: PathBuf) -> Self {
        Slot { root, index: None, loaded: false, building: None, cancel: Arc::new(AtomicBool::new(false)), error: None, dirty: false, force: false }
    }
}

struct State {
    config: Config,
    slots: Vec<Slot>,
}

pub struct Indexes {
    cache: Option<PathBuf>,
    state: Mutex<State>,
    wake: Condvar,
}

#[derive(Debug, Clone, Serialize)]
pub struct IndexStatusDto {
    pub root: String,
    pub entries: u64,
    pub names: u64,
    pub memory: u64,
    pub built_ms: Option<i64>,
    pub updated_ms: Option<i64>,
    pub building: bool,
    pub scanned: u64,
    pub error: Option<String>,
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).ok().and_then(|d| i64::try_from(d.as_millis()).ok()).unwrap_or(0)
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Nombre estable del fichero de caché de una carpeta (FNV-1a de su ruta).
fn cache_name(root: &Path) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in root.to_string_lossy().bytes() {
        h = (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{h:016x}.idx")
}

fn private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

impl Indexes {
    /// Arranca el hilo de los índices. `cache` es la carpeta donde se guardan.
    pub fn start(cache: Option<PathBuf>, settings: &SearchSettings, home: &Path) -> Arc<Self> {
        let indexes = Arc::new(Indexes {
            cache,
            state: Mutex::new(State { config: Config { enabled: false, roots: Vec::new(), excluded: Vec::new(), refresh_ms: 0 }, slots: Vec::new() }),
            wake: Condvar::new(),
        });
        indexes.configure(settings, home);
        let worker = indexes.clone();
        std::thread::Builder::new().name("dux-index".into()).spawn(move || worker.run()).ok();
        indexes
    }

    fn cache_file(&self, root: &Path) -> Option<PathBuf> {
        self.cache.as_ref().map(|c| c.join(cache_name(root)))
    }

    fn forget(&self, slot: &Slot) {
        slot.cancel.store(true, Ordering::Relaxed);
        if let Some(file) = self.cache_file(&slot.root) {
            let _ = std::fs::remove_file(file);
        }
    }

    /// Aplica los ajustes: añade, quita o rehace índices según las carpetas y exclusiones.
    pub fn configure(&self, settings: &SearchSettings, home: &Path) {
        let config = Config::from_settings(settings, home);
        let mut state = lock(&self.state);
        if state.config == config {
            return;
        }
        let excluded_changed = state.config.excluded != config.excluded;
        let old = std::mem::take(&mut state.slots);
        let mut slots = Vec::new();
        for slot in old {
            if config.enabled && !excluded_changed && config.roots.contains(&slot.root) {
                slots.push(slot);
            } else {
                self.forget(&slot);
            }
        }
        if config.enabled {
            for root in &config.roots {
                if !slots.iter().any(|s| &s.root == root) {
                    slots.push(Slot::new(root.clone()));
                }
            }
            slots.sort_by_key(|s| config.roots.iter().position(|r| r == &s.root));
        }
        state.slots = slots;
        state.config = config;
        drop(state);
        self.wake.notify_all();
    }

    /// Vuelve a construir todos los índices ya.
    pub fn rebuild(&self) {
        for slot in lock(&self.state).slots.iter_mut() {
            slot.force = true;
        }
        self.wake.notify_all();
    }

    /// El índice que puede responder a `query`, si lo hay.
    pub fn find(&self, query: &Query) -> Option<Arc<RwLock<NameIndex>>> {
        let candidates: Vec<_> = lock(&self.state).slots.iter().filter_map(|s| s.index.clone()).collect();
        candidates.into_iter().find(|ix| ix.read().is_ok_and(|ix| ix.covers(query)))
    }

    /// Relee en los índices las carpetas (o las de los ficheros) que cambiaron.
    pub fn refresh(&self, paths: &[PathBuf]) {
        let targets: Vec<(usize, Arc<RwLock<NameIndex>>, PathBuf)> = lock(&self.state)
            .slots
            .iter()
            .enumerate()
            .filter_map(|(k, s)| s.index.clone().map(|ix| (k, ix, s.root.clone())))
            .collect();
        for (k, ix, root) in targets {
            let mine: Vec<PathBuf> = paths.iter().filter(|p| p.starts_with(&root)).cloned().collect();
            if mine.is_empty() {
                continue;
            }
            let read = ix.write().map(|mut ix| ix.refresh_dirs(&mine, &AtomicBool::new(false))).unwrap_or(0);
            if read > 0
                && let Some(slot) = lock(&self.state).slots.get_mut(k)
                && slot.root == root
            {
                slot.dirty = true;
            }
        }
    }

    pub fn status(&self) -> Vec<IndexStatusDto> {
        let state = lock(&self.state);
        state
            .slots
            .iter()
            .map(|s| {
                let stats = s.index.as_ref().and_then(|ix| ix.read().ok().map(|ix| ix.stats()));
                IndexStatusDto {
                    root: s.root.to_string_lossy().into_owned(),
                    entries: stats.map_or(0, |st| st.entries as u64),
                    names: stats.map_or(0, |st| st.distinct_names as u64),
                    memory: stats.map_or(0, |st| st.memory as u64),
                    built_ms: stats.map(|st| st.built_ms),
                    updated_ms: stats.map(|st| st.updated_ms),
                    building: s.building.is_some(),
                    scanned: s.building.as_ref().map_or(0, |n| n.load(Ordering::Relaxed)),
                    error: s.error.clone(),
                }
            })
            .collect()
    }

    fn run(self: Arc<Self>) {
        loop {
            let job = {
                let mut state = lock(&self.state);
                loop {
                    if let Some(job) = self.next_job(&mut state) {
                        break job;
                    }
                    state = self.wake.wait_timeout(state, IDLE).unwrap_or_else(PoisonError::into_inner).0;
                }
            };
            match job {
                Job::Load(root) => self.load(&root),
                Job::Build(root, excluded, scanned, cancel) => self.build(&root, excluded, &scanned, &cancel),
                Job::Save(root, ix) => self.save(&root, &ix),
            }
        }
    }

    fn next_job(&self, state: &mut State) -> Option<Job> {
        let now = now_ms();
        let refresh_ms = state.config.refresh_ms;
        let excluded = state.config.excluded.clone();
        if let Some(slot) = state.slots.iter_mut().find(|s| !s.loaded) {
            slot.loaded = true;
            return Some(Job::Load(slot.root.clone()));
        }
        if state.slots.iter().any(|s| s.building.is_some()) {
            return None;
        }
        let stale = |s: &Slot| {
            s.force || (s.error.is_none() && s.index.as_ref().is_none_or(|ix| ix.read().is_ok_and(|ix| now - ix.stats().built_ms > refresh_ms)))
        };
        if let Some(slot) = state.slots.iter_mut().find(|s| stale(s)) {
            let scanned = Arc::new(AtomicU64::new(0));
            slot.cancel = Arc::new(AtomicBool::new(false));
            slot.building = Some(scanned.clone());
            slot.force = false;
            slot.error = None;
            return Some(Job::Build(slot.root.clone(), excluded, scanned, slot.cancel.clone()));
        }
        if let Some(slot) = state.slots.iter_mut().find(|s| s.dirty && s.index.is_some()) {
            slot.dirty = false;
            return slot.index.clone().map(|ix| Job::Save(slot.root.clone(), ix));
        }
        None
    }

    fn load(&self, root: &Path) {
        let Some(file) = self.cache_file(root) else { return };
        let Ok(ix) = NameIndex::load(&file) else { return };
        let mut state = lock(&self.state);
        let excluded = state.config.excluded.clone();
        if ix.root() != root || ix.excluded() != excluded.as_slice() {
            return;
        }
        if let Some(slot) = state.slots.iter_mut().find(|s| s.root == root && s.index.is_none()) {
            slot.index = Some(Arc::new(RwLock::new(ix)));
        }
    }

    fn build(&self, root: &Path, excluded: Vec<String>, scanned: &AtomicU64, cancel: &AtomicBool) {
        let options = BuildOptions { excluded: excluded.clone(), threads: Some(BUILD_THREADS) };
        let result = NameIndex::build(root, &options, cancel, scanned);
        let mut state = lock(&self.state);
        let current = state.config.excluded == excluded;
        let Some(slot) = state.slots.iter_mut().find(|s| s.root == root && s.building.is_some()) else { return };
        slot.building = None;
        match result {
            Ok(ix) if current => {
                slot.index = Some(Arc::new(RwLock::new(ix)));
                slot.dirty = true;
            }
            Ok(_) => {}
            Err(e) if cancel.load(Ordering::Relaxed) => drop(e),
            Err(e) => slot.error = Some(e.code()),
        }
        drop(state);
        self.wake.notify_all();
    }

    fn save(&self, root: &Path, ix: &RwLock<NameIndex>) {
        let (Some(dir), Some(file)) = (self.cache.as_ref(), self.cache_file(root)) else { return };
        if private_dir(dir).is_err() {
            return;
        }
        if let Ok(ix) = ix.read() {
            let _ = ix.save(&file);
        }
        if !lock(&self.state).slots.iter().any(|s| s.root == root) {
            let _ = std::fs::remove_file(file);
        }
    }
}

enum Job {
    Load(PathBuf),
    Build(PathBuf, Vec<String>, Arc<AtomicU64>, Arc<AtomicBool>),
    Save(PathBuf, Arc<RwLock<NameIndex>>),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(enabled: bool, roots: &[&Path]) -> SearchSettings {
        SearchSettings { index_enabled: enabled, index_roots: roots.iter().map(|r| r.to_string_lossy().into_owned()).collect(), ..SearchSettings::default() }
    }

    fn wait_until(what: impl Fn() -> bool) {
        for _ in 0..200 {
            if what() {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!("no llegó a tiempo");
    }

    #[test]
    fn construye_guarda_vuelve_a_leer_y_borra_la_cache_al_desactivar() {
        let tree = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        let root = tree.path().to_path_buf();
        std::fs::create_dir_all(root.join("docs")).unwrap();
        std::fs::write(root.join("docs/informe.md"), "x").unwrap();
        let cache_dir = cache.path().join("nameindex");
        let home = PathBuf::from("/no-existe");

        let ix = Indexes::start(Some(cache_dir.clone()), &settings(true, &[&root]), &home);
        wait_until(|| ix.status().first().is_some_and(|s| s.built_ms.is_some() && !s.building));
        let query = Query { name: dux_search::NamePattern::Mask("informe".into()), ..Query::in_dir(&root) };
        assert!(ix.find(&query).is_some());
        assert!(ix.find(&Query::in_dir("/otra")).is_none());
        let file = cache_dir.join(cache_name(&root));
        wait_until(|| file.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&cache_dir).unwrap().permissions().mode() & 0o777, 0o700);
        }

        // un fichero nuevo en una carpeta vigilada entra al releerla
        std::fs::write(root.join("docs/informe-2.md"), "x").unwrap();
        ix.refresh(&[root.join("docs/informe-2.md")]);
        let mut found = 0;
        ix.find(&query).unwrap().read().unwrap().search(&query, &AtomicBool::new(false), &mut |e| {
            if matches!(e, dux_search::Event::Match { .. }) {
                found += 1;
            }
        })
        .unwrap();
        assert_eq!(found, 2);

        // otro arranque lo lee de la caché sin construir
        let again = Indexes::start(Some(cache_dir.clone()), &settings(true, &[&root]), &home);
        wait_until(|| again.find(&query).is_some());

        again.configure(&settings(false, &[&root]), &home);
        assert!(again.status().is_empty());
        assert!(again.find(&query).is_none());
        assert!(!file.exists());
    }

    #[test]
    fn sin_carpetas_indexa_la_personal_y_una_carpeta_que_falta_queda_con_error() {
        let home = tempfile::tempdir().unwrap();
        let config = Config::from_settings(&settings(true, &[]), home.path());
        assert_eq!(config.roots, vec![home.path().to_path_buf()]);
        let ix = Indexes::start(None, &settings(true, &[Path::new("/no/existe/dux")]), home.path());
        wait_until(|| ix.status().first().is_some_and(|s| s.error.is_some()));
        assert_eq!(ix.status()[0].error.as_deref(), Some("not_found"));
    }
}
