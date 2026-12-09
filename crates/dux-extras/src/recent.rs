//! Carpetas y ficheros recientes y más usados.
//!
//! Cada visita suma un punto a la ruta y los puntos se desvanecen con el tiempo («frecency»):
//! valen la mitad cada [`Recents::half_life_secs`]. Así una carpeta visitada mucho hace meses
//! acaba por debajo de una visitada unas pocas veces esta semana. La hora la da quien llama
//! (segundos desde 1970), de modo que el almacén no consulta el reloj.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::store::{self, Encoded, LoadOutcome};
use crate::ExtrasError;

pub const DEFAULT_CAPACITY: usize = 500;
pub const MAX_CAPACITY: usize = 10_000;
pub const DEFAULT_HALF_LIFE_SECS: u64 = 14 * 24 * 3600;
const MAX_SCORE: f64 = 1.0e6;
const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;
const VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecentKind {
    Dir,
    File,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RecentEntry {
    pub path: PathBuf,
    pub kind: RecentKind,
    /// Puntuación ya desvanecida hasta el momento de la consulta.
    pub score: f64,
    /// Última visita, en segundos desde 1970.
    pub last: i64,
    pub visits: u32,
}

#[derive(Debug, Clone)]
struct Slot {
    path: PathBuf,
    kind: RecentKind,
    score: f64,
    last: i64,
    visits: u32,
}

#[derive(Serialize, Deserialize)]
struct RecentFile {
    version: u32,
    entries: Vec<SlotRec>,
}

#[derive(Serialize, Deserialize)]
struct SlotRec {
    path: Encoded,
    kind: RecentKind,
    score: f64,
    last: i64,
    visits: u32,
}

#[derive(Debug, Clone)]
pub struct Recents {
    entries: HashMap<OsString, Slot>,
    capacity: usize,
    half_life_secs: u64,
    private: bool,
}

impl Default for Recents {
    fn default() -> Self {
        Self::new(DEFAULT_CAPACITY, DEFAULT_HALF_LIFE_SECS)
    }
}

/// Segundos desde 1970 según el reloj del sistema.
pub fn now_secs() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

impl Recents {
    pub fn new(capacity: usize, half_life_secs: u64) -> Self {
        Self { entries: HashMap::new(), capacity: capacity.clamp(1, MAX_CAPACITY), half_life_secs: half_life_secs.max(1), private: false }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn half_life_secs(&self) -> u64 {
        self.half_life_secs
    }

    pub fn is_private(&self) -> bool {
        self.private
    }

    /// En modo privado las visitas no se registran. Lo ya registrado no se toca, y el modo no
    /// se guarda en el fichero: es de la sesión.
    pub fn set_private(&mut self, private: bool) {
        self.private = private;
    }

    fn decayed(&self, slot: &Slot, now: i64) -> f64 {
        let age = now.saturating_sub(slot.last).max(0) as f64;
        slot.score * 0.5f64.powf(age / self.half_life_secs as f64)
    }

    /// Registra una visita. `false` si no se registró: modo privado o ruta no válida.
    pub fn record(&mut self, path: &Path, kind: RecentKind, now: i64) -> bool {
        if self.private {
            return false;
        }
        let Ok(path) = store::normalize(path) else { return false };
        let key = store::path_key(&path);
        match self.entries.get(&key).cloned() {
            Some(old) => {
                let score = (self.decayed(&old, now) + 1.0).min(MAX_SCORE);
                self.entries.insert(key, Slot { path, kind, score, last: now.max(old.last), visits: old.visits.saturating_add(1) });
            }
            None => {
                self.entries.insert(key, Slot { path, kind, score: 1.0, last: now, visits: 1 });
                self.evict(now);
            }
        }
        true
    }

    /// Mientras sobre alguna entrada, quita la de menor puntuación actual.
    fn evict(&mut self, now: i64) {
        while self.entries.len() > self.capacity {
            let weakest = self.entries.iter().min_by(|a, b| self.decayed(a.1, now).total_cmp(&self.decayed(b.1, now)).then(a.1.last.cmp(&b.1.last))).map(|(key, _)| key.clone());
            match weakest {
                Some(key) => self.entries.remove(&key),
                None => break,
            };
        }
    }

    fn listed(&self, kind: Option<RecentKind>, now: i64) -> Vec<RecentEntry> {
        self.entries
            .values()
            .filter(|slot| kind.is_none_or(|k| k == slot.kind))
            .map(|slot| RecentEntry { path: slot.path.clone(), kind: slot.kind, score: self.decayed(slot, now), last: slot.last, visits: slot.visits })
            .collect()
    }

    /// Las `n` entradas más usadas ahora mismo (mayor puntuación primero).
    pub fn top(&self, kind: Option<RecentKind>, n: usize, now: i64) -> Vec<RecentEntry> {
        let mut list = self.listed(kind, now);
        list.sort_by(|a, b| b.score.total_cmp(&a.score).then(b.last.cmp(&a.last)).then_with(|| a.path.cmp(&b.path)));
        list.truncate(n);
        list
    }

    /// Las `n` entradas visitadas más recientemente (la última primero).
    pub fn latest(&self, kind: Option<RecentKind>, n: usize, now: i64) -> Vec<RecentEntry> {
        let mut list = self.listed(kind, now);
        list.sort_by(|a, b| b.last.cmp(&a.last).then(b.score.total_cmp(&a.score)).then_with(|| a.path.cmp(&b.path)));
        list.truncate(n);
        list
    }

    pub fn forget(&mut self, path: &Path) -> bool {
        store::normalize(path).is_ok_and(|p| self.entries.remove(&store::path_key(&p)).is_some())
    }

    pub fn forget_all(&mut self) {
        self.entries.clear();
    }

    /// Tras mover o renombrar algo por fuera: la entrada conserva su historial en la ruta nueva.
    pub fn relocate(&mut self, from: &Path, to: &Path) -> bool {
        let (Ok(from), Ok(to)) = (store::normalize(from), store::normalize(to)) else { return false };
        match self.entries.remove(&store::path_key(&from)) {
            Some(slot) => {
                self.entries.insert(store::path_key(&to), Slot { path: to, ..slot });
                true
            }
            None => false,
        }
    }

    /// Carga los recientes de `file` con la capacidad y la vida media dadas. Nunca falla: con
    /// un fichero ausente o corrupto empieza vacío y el segundo valor dice por qué.
    pub fn load(file: &Path, capacity: usize, half_life_secs: u64, now: i64) -> (Self, LoadOutcome) {
        let mut recents = Self::new(capacity, half_life_secs);
        let data: RecentFile = match store::read_state(file, MAX_FILE_BYTES) {
            Ok(data) => data,
            Err(outcome) => return (recents, outcome),
        };
        if data.version != VERSION {
            return (recents, LoadOutcome::Corrupt { moved_to: store::quarantine(file) });
        }
        let total = data.entries.len();
        for rec in data.entries.into_iter().take(MAX_CAPACITY) {
            let Some(path) = store::decode(rec.path).and_then(|p| store::normalize(&p).ok()) else { continue };
            if !rec.score.is_finite() || rec.score <= 0.0 || rec.visits == 0 {
                continue;
            }
            let slot = Slot { path, kind: rec.kind, score: rec.score.min(MAX_SCORE), last: rec.last.min(now), visits: rec.visits };
            recents.entries.entry(store::path_key(&slot.path)).or_insert(slot);
        }
        recents.evict(now);
        let dropped = total - recents.entries.len();
        (recents, LoadOutcome::Loaded { dropped })
    }

    pub fn save(&self, file: &Path) -> Result<(), ExtrasError> {
        let mut entries: Vec<&Slot> = self.entries.values().collect();
        entries.sort_by(|a, b| b.last.cmp(&a.last).then_with(|| a.path.cmp(&b.path)));
        let entries = entries.into_iter().map(|s| SlotRec { path: store::encode(&s.path), kind: s.kind, score: s.score, last: s.last, visits: s.visits }).collect();
        store::write_state(file, &RecentFile { version: VERSION, entries }, MAX_FILE_BYTES)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const DAY: i64 = 24 * 3600;
    const T0: i64 = 1_800_000_000;

    fn dir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    fn paths(list: &[RecentEntry]) -> Vec<&Path> {
        list.iter().map(|e| e.path.as_path()).collect()
    }

    #[test]
    fn cada_visita_suma_y_la_mas_visitada_va_primero() {
        let d = dir();
        let (a, b) = (d.path().join("a"), d.path().join("b"));
        let mut recents = Recents::default();
        assert!(recents.record(&a, RecentKind::Dir, T0));
        for _ in 0..3 {
            recents.record(&b, RecentKind::Dir, T0);
        }
        let top = recents.top(None, 10, T0);
        assert_eq!(paths(&top), [b.as_path(), a.as_path()]);
        assert_eq!((top[0].visits, top[0].score), (3, 3.0));
    }

    #[test]
    fn la_puntuacion_se_reduce_a_la_mitad_cada_vida_media() {
        let d = dir();
        let mut recents = Recents::new(10, 7 * DAY as u64);
        recents.record(&d.path().join("a"), RecentKind::Dir, T0);
        let score = |at: i64| recents.top(None, 1, at)[0].score;
        assert!((score(T0 + 7 * DAY) - 0.5).abs() < 1e-9);
        assert!((score(T0 + 14 * DAY) - 0.25).abs() < 1e-9);
        assert_eq!(score(T0 - DAY), 1.0);
    }

    #[test]
    fn lo_visitado_hace_poco_supera_a_lo_muy_visitado_hace_mucho() {
        let d = dir();
        let (old, new) = (d.path().join("antigua"), d.path().join("nueva"));
        let mut recents = Recents::new(10, 7 * DAY as u64);
        for _ in 0..10 {
            recents.record(&old, RecentKind::Dir, T0);
        }
        let later = T0 + 60 * DAY;
        recents.record(&new, RecentKind::Dir, later);
        recents.record(&new, RecentKind::Dir, later);
        assert_eq!(paths(&recents.top(None, 2, later)), [new.as_path(), old.as_path()]);
        assert_eq!(paths(&recents.top(None, 2, T0)), [old.as_path(), new.as_path()]);
    }

    #[test]
    fn las_ultimas_visitadas_salen_por_fecha_y_se_filtra_por_tipo() {
        let d = dir();
        let (dir_a, file_b, dir_c) = (d.path().join("a"), d.path().join("b.txt"), d.path().join("c"));
        let mut recents = Recents::default();
        recents.record(&dir_a, RecentKind::Dir, T0);
        recents.record(&file_b, RecentKind::File, T0 + 10);
        recents.record(&dir_c, RecentKind::Dir, T0 + 20);
        assert_eq!(paths(&recents.latest(None, 2, T0 + 30)), [dir_c.as_path(), file_b.as_path()]);
        assert_eq!(paths(&recents.latest(Some(RecentKind::Dir), 5, T0 + 30)), [dir_c.as_path(), dir_a.as_path()]);
        assert_eq!(paths(&recents.top(Some(RecentKind::File), 5, T0 + 30)), [file_b.as_path()]);
    }

    #[test]
    fn en_modo_privado_no_se_registra_nada() {
        let d = dir();
        let mut recents = Recents::default();
        recents.record(&d.path().join("antes"), RecentKind::Dir, T0);
        recents.set_private(true);
        assert!(!recents.record(&d.path().join("secreta"), RecentKind::Dir, T0));
        assert!(!recents.record(&d.path().join("antes"), RecentKind::Dir, T0));
        assert_eq!(recents.len(), 1);
        assert_eq!(recents.top(None, 5, T0)[0].visits, 1);
        recents.set_private(false);
        assert!(recents.record(&d.path().join("secreta"), RecentKind::Dir, T0));
    }

    #[test]
    fn se_olvida_una_entrada_o_todas() {
        let d = dir();
        let mut recents = Recents::default();
        recents.record(&d.path().join("a"), RecentKind::Dir, T0);
        recents.record(&d.path().join("b"), RecentKind::Dir, T0);
        assert!(recents.forget(&d.path().join("a/")));
        assert!(!recents.forget(&d.path().join("a")));
        assert_eq!(recents.len(), 1);
        recents.forget_all();
        assert!(recents.is_empty());
    }

    #[test]
    fn al_pasar_del_tope_se_va_la_entrada_de_menor_puntuacion() {
        let d = dir();
        let mut recents = Recents::new(3, DAY as u64);
        recents.record(&d.path().join("vieja"), RecentKind::Dir, T0);
        for name in ["a", "b"] {
            recents.record(&d.path().join(name), RecentKind::Dir, T0 + 5 * DAY);
            recents.record(&d.path().join(name), RecentKind::Dir, T0 + 5 * DAY);
        }
        recents.record(&d.path().join("nueva"), RecentKind::Dir, T0 + 5 * DAY);
        assert_eq!(recents.len(), 3);
        assert!(!recents.forget(&d.path().join("vieja")));
        assert!(recents.forget(&d.path().join("nueva")));
    }

    #[test]
    fn una_ruta_relativa_no_se_registra_y_un_reloj_que_retrocede_no_rompe_nada() {
        let d = dir();
        let mut recents = Recents::default();
        assert!(!recents.record(Path::new("relativa"), RecentKind::Dir, T0));
        recents.record(&d.path().join("a"), RecentKind::Dir, T0);
        recents.record(&d.path().join("a"), RecentKind::Dir, T0 - 100 * DAY);
        let top = recents.top(None, 1, T0);
        assert_eq!((top[0].score, top[0].last), (2.0, T0));
    }

    #[test]
    fn una_entrada_movida_conserva_su_historial() {
        let d = dir();
        let mut recents = Recents::default();
        recents.record(&d.path().join("a"), RecentKind::Dir, T0);
        recents.record(&d.path().join("a"), RecentKind::Dir, T0);
        assert!(recents.relocate(&d.path().join("a"), &d.path().join("z")));
        let top = recents.top(None, 5, T0);
        assert_eq!((top.len(), top[0].path.clone(), top[0].visits), (1, d.path().join("z"), 2));
    }

    #[test]
    fn los_recientes_se_guardan_y_se_cargan_igual() {
        let d = dir();
        let file = d.path().join("recent.json");
        let mut recents = Recents::default();
        recents.record(&d.path().join("a"), RecentKind::Dir, T0);
        recents.record(&d.path().join("b.txt"), RecentKind::File, T0 + 5);
        recents.record(&d.path().join("a"), RecentKind::Dir, T0 + 9);
        recents.save(&file).unwrap();
        let (loaded, outcome) = Recents::load(&file, DEFAULT_CAPACITY, DEFAULT_HALF_LIFE_SECS, T0 + 10);
        assert_eq!(outcome, LoadOutcome::Loaded { dropped: 0 });
        let (after, before) = (loaded.top(None, 9, T0 + 10), recents.top(None, 9, T0 + 10));
        assert_eq!(paths(&after), paths(&before));
        for (a, b) in after.iter().zip(&before) {
            assert_eq!((a.kind, a.last, a.visits), (b.kind, b.last, b.visits));
            assert!((a.score - b.score).abs() < 1e-9);
        }
    }

    #[test]
    fn al_cargar_se_descartan_entradas_no_validas_y_se_respeta_el_tope() {
        let d = dir();
        let file = d.path().join("recent.json");
        let entry = |path: serde_json::Value, score: f64, last: i64| serde_json::json!({"path": path, "kind": "dir", "score": score, "last": last, "visits": 1});
        let p = |name: &str| serde_json::json!(d.path().join(name));
        let json = serde_json::json!({"version": 1, "entries": [
            entry(p("a"), 5.0, T0), entry(p("b"), 1.0e300, T0), entry(p("c"), 0.5, T0 + 999 * DAY), entry(p("d"), 0.1, T0),
            entry(serde_json::json!("relativa"), 1.0, T0), entry(p("neg"), -3.0, T0), entry(p("a"), 9.0, T0)
        ]});
        fs::write(&file, json.to_string()).unwrap();
        let (recents, outcome) = Recents::load(&file, 3, DEFAULT_HALF_LIFE_SECS, T0);
        assert_eq!(outcome, LoadOutcome::Loaded { dropped: 4 });
        let top = recents.top(None, 9, T0);
        assert_eq!(paths(&top), [d.path().join("b"), d.path().join("a"), d.path().join("c")]);
        assert_eq!((top[0].score, top[2].last), (MAX_SCORE, T0));
    }

    #[test]
    fn un_fichero_de_recientes_corrupto_arranca_vacio_y_se_aparta() {
        let d = dir();
        let file = d.path().join("recent.json");
        for content in ["[1,2,3", r#"{"version":1,"entries":[{"path":"/x","kind":"otra","score":1,"last":0,"visits":1}]}"#, r#"{"version":2,"entries":[]}"#] {
            fs::write(&file, content).unwrap();
            let (recents, outcome) = Recents::load(&file, 10, 10, T0);
            assert!(recents.is_empty());
            assert!(matches!(outcome, LoadOutcome::Corrupt { moved_to: Some(_) }), "{content}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn una_ruta_no_utf8_se_registra_y_se_recupera() {
        use std::os::unix::ffi::OsStrExt;
        let d = dir();
        let odd = d.path().join(std::ffi::OsStr::from_bytes(b"dir\xc3\x28"));
        let mut recents = Recents::default();
        assert!(recents.record(&odd, RecentKind::Dir, T0));
        let file = d.path().join("recent.json");
        recents.save(&file).unwrap();
        let (loaded, _) = Recents::load(&file, 10, 10, T0);
        assert_eq!(loaded.top(None, 1, T0)[0].path, odd);
    }
}
