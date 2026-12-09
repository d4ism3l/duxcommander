//! Bandeja temporal: una lista ordenada y sin duplicados de rutas «aparcadas» desde carpetas
//! distintas, para copiarlas o moverlas juntas después. La bandeja solo guarda rutas: no toca
//! los ficheros, y la copia o el movimiento los hace `dux-ops` con lo que devuelva `items`.

use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::store::{self, Encoded, LoadOutcome};
use crate::ExtrasError;

pub const MAX_ITEMS: usize = 10_000;
const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;
const VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct ShelfFile {
    version: u32,
    items: Vec<Encoded>,
}

/// Lo que pasó con cada ruta de una llamada a [`Shelf::add`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Added {
    pub added: usize,
    pub duplicates: usize,
    /// Rutas relativas o con `..`.
    pub invalid: usize,
    /// Rutas que no entraron porque la bandeja está llena.
    pub over_limit: usize,
}

#[derive(Debug, Default, Clone)]
pub struct Shelf {
    items: Vec<PathBuf>,
    keys: HashSet<OsString>,
}

impl Shelf {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn items(&self) -> &[PathBuf] {
        &self.items
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn contains(&self, path: &Path) -> bool {
        store::normalize(path).is_ok_and(|p| self.keys.contains(&store::path_key(&p)))
    }

    /// Añade al final las rutas que no estén ya, en el orden dado.
    pub fn add<P: AsRef<Path>>(&mut self, paths: impl IntoIterator<Item = P>) -> Added {
        let mut report = Added::default();
        for path in paths {
            let Ok(path) = store::normalize(path.as_ref()) else {
                report.invalid += 1;
                continue;
            };
            let key = store::path_key(&path);
            if self.keys.contains(&key) {
                report.duplicates += 1;
            } else if self.items.len() >= MAX_ITEMS {
                report.over_limit += 1;
            } else {
                self.keys.insert(key);
                self.items.push(path);
                report.added += 1;
            }
        }
        report
    }

    /// Quita las rutas dadas; devuelve cuántas estaban.
    pub fn remove<P: AsRef<Path>>(&mut self, paths: impl IntoIterator<Item = P>) -> usize {
        let gone: HashSet<OsString> = paths.into_iter().filter_map(|p| store::normalize(p.as_ref()).ok()).map(|p| store::path_key(&p)).filter(|k| self.keys.contains(k)).collect();
        self.retain(|key| !gone.contains(key));
        gone.len()
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.keys.clear();
    }

    /// Mueve el elemento de la posición `from` a la posición `to`. `false` si alguna no existe.
    pub fn reorder(&mut self, from: usize, to: usize) -> bool {
        if from >= self.items.len() || to >= self.items.len() {
            return false;
        }
        let item = self.items.remove(from);
        self.items.insert(to, item);
        true
    }

    /// Las rutas que ya no existen (sin seguir enlaces: un enlace roto sigue existiendo). Una
    /// ruta que no se puede comprobar por otro motivo, como un permiso, no se da por perdida.
    pub fn missing(&self) -> Vec<PathBuf> {
        self.items.iter().filter(|p| is_gone(p)).cloned().collect()
    }

    /// Quita de la bandeja las rutas que ya no existen; devuelve cuántas quitó.
    pub fn prune_missing(&mut self) -> usize {
        let gone: HashSet<OsString> = self.items.iter().filter(|p| is_gone(p)).map(|p| store::path_key(p)).collect();
        self.retain(|key| !gone.contains(key));
        gone.len()
    }

    /// Tras mover o renombrar un elemento por fuera: lo sustituye por su ruta nueva en el mismo
    /// puesto. Si la nueva ya estaba, el elemento viejo simplemente desaparece.
    pub fn relocate(&mut self, from: &Path, to: &Path) -> bool {
        let (Ok(from), Ok(to)) = (store::normalize(from), store::normalize(to)) else {
            return false;
        };
        let (old, new) = (store::path_key(&from), store::path_key(&to));
        let Some(index) = self.items.iter().position(|p| store::path_key(p) == old) else {
            return false;
        };
        self.keys.remove(&old);
        if old != new && self.keys.contains(&new) {
            self.items.remove(index);
        } else {
            self.keys.insert(new);
            self.items[index] = to;
        }
        true
    }

    fn retain(&mut self, keep: impl Fn(&OsString) -> bool) {
        self.items.retain(|p| keep(&store::path_key(p)));
        self.keys.retain(|k| keep(k));
    }

    /// Carga la bandeja de `file`. Nunca falla: si el fichero falta o no se entiende, la
    /// bandeja empieza vacía y el segundo valor dice por qué.
    pub fn load(file: &Path) -> (Self, LoadOutcome) {
        let data: ShelfFile = match store::read_state(file, MAX_FILE_BYTES) {
            Ok(data) => data,
            Err(outcome) => return (Self::new(), outcome),
        };
        if data.version != VERSION {
            return (Self::new(), LoadOutcome::Corrupt { moved_to: store::quarantine(file) });
        }
        let total = data.items.len();
        let mut shelf = Self::new();
        let report = shelf.add(data.items.into_iter().filter_map(store::decode));
        (shelf, LoadOutcome::Loaded { dropped: total - report.added })
    }

    pub fn save(&self, file: &Path) -> Result<(), ExtrasError> {
        let data = ShelfFile { version: VERSION, items: self.items.iter().map(|p| store::encode(p)).collect() };
        store::write_state(file, &data, MAX_FILE_BYTES)
    }
}

fn is_gone(path: &Path) -> bool {
    matches!(fs::symlink_metadata(path), Err(e) if e.kind() == ErrorKind::NotFound)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn las_rutas_se_anaden_en_orden_y_sin_duplicados() {
        let d = dir();
        let (a, b) = (d.path().join("a.txt"), d.path().join("b"));
        let mut shelf = Shelf::new();
        assert_eq!(shelf.add([&a, &b]), Added { added: 2, ..Added::default() });
        let again = shelf.add([d.path().join("b/"), d.path().join("./a.txt"), d.path().join("c")]);
        assert_eq!(again, Added { added: 1, duplicates: 2, ..Added::default() });
        assert_eq!(shelf.items(), &[a.clone(), b, d.path().join("c")]);
        assert!(shelf.contains(&a));
    }

    #[test]
    fn una_ruta_relativa_o_con_puntos_no_entra_en_la_bandeja() {
        let d = dir();
        let mut shelf = Shelf::new();
        let report = shelf.add([PathBuf::from("relativa.txt"), d.path().join("x/../../etc")]);
        assert_eq!(report, Added { invalid: 2, ..Added::default() });
        assert!(shelf.is_empty());
    }

    #[test]
    fn quitar_vaciar_y_reordenar() {
        let d = dir();
        let names = ["a", "b", "c", "d"].map(|n| d.path().join(n));
        let mut shelf = Shelf::new();
        shelf.add(&names);
        assert_eq!(shelf.remove([&names[1], &d.path().join("no-esta")]), 1);
        assert!(shelf.reorder(2, 0));
        assert_eq!(shelf.items(), &[names[3].clone(), names[0].clone(), names[2].clone()]);
        assert!(!shelf.reorder(0, 3));
        assert_eq!(shelf.add([&names[1]]).added, 1);
        shelf.clear();
        assert!(shelf.is_empty() && !shelf.contains(&names[0]));
    }

    #[test]
    fn se_detectan_y_se_podan_las_rutas_que_ya_no_existen() {
        let d = dir();
        let (kept, gone) = (d.path().join("queda.txt"), d.path().join("se-fue.txt"));
        fs::write(&kept, b"x").unwrap();
        let mut shelf = Shelf::new();
        shelf.add([&kept, &gone]);
        assert_eq!(shelf.missing(), vec![gone.clone()]);
        assert_eq!(shelf.prune_missing(), 1);
        assert_eq!(shelf.items(), &[kept]);
        assert_eq!(shelf.add([&gone]).added, 1);
    }

    #[cfg(unix)]
    #[test]
    fn un_enlace_roto_no_cuenta_como_ruta_perdida() {
        let d = dir();
        let link = d.path().join("enlace");
        std::os::unix::fs::symlink(d.path().join("nada"), &link).unwrap();
        let mut shelf = Shelf::new();
        shelf.add([&link]);
        assert!(shelf.missing().is_empty());
    }

    #[test]
    fn un_elemento_movido_conserva_su_puesto_con_la_ruta_nueva() {
        let d = dir();
        let names = ["a", "b", "c"].map(|n| d.path().join(n));
        let mut shelf = Shelf::new();
        shelf.add(&names);
        assert!(shelf.relocate(&names[1], &d.path().join("z")));
        assert_eq!(shelf.items()[1], d.path().join("z"));
        assert!(shelf.relocate(&names[0], &names[2]));
        assert_eq!(shelf.items(), &[d.path().join("z"), names[2].clone()]);
        assert!(!shelf.relocate(&names[0], &names[1]));
    }

    #[test]
    fn la_bandeja_no_pasa_de_su_tope() {
        let d = dir();
        let mut shelf = Shelf::new();
        let report = shelf.add((0..MAX_ITEMS + 5).map(|i| d.path().join(i.to_string())));
        assert_eq!((report.added, report.over_limit), (MAX_ITEMS, 5));
    }

    #[test]
    fn la_bandeja_se_guarda_y_se_carga_igual() {
        let d = dir();
        let file = d.path().join("shelf.json");
        let mut shelf = Shelf::new();
        shelf.add([d.path().join("uno"), d.path().join("dos años.txt")]);
        shelf.save(&file).unwrap();
        let (loaded, outcome) = Shelf::load(&file);
        assert_eq!(outcome, LoadOutcome::Loaded { dropped: 0 });
        assert_eq!(loaded.items(), shelf.items());
        assert_eq!(Shelf::load(&d.path().join("no-hay.json")).1, LoadOutcome::Missing);
    }

    #[test]
    fn al_cargar_se_descartan_las_entradas_no_validas_y_las_repetidas() {
        let d = dir();
        let file = d.path().join("shelf.json");
        let good = d.path().join("bien");
        let json = serde_json::json!({ "version": 1, "items": [good, "relativa", good, d.path().join("a/../b"), { "wide": [1], "hex": "zz" }, { "hex": "zz" }] });
        fs::write(&file, json.to_string()).unwrap();
        let (shelf, outcome) = Shelf::load(&file);
        assert_eq!(shelf.items(), &[good]);
        assert_eq!(outcome, LoadOutcome::Loaded { dropped: 5 });
    }

    #[test]
    fn un_fichero_de_bandeja_corrupto_deja_la_bandeja_vacia_y_se_aparta() {
        let d = dir();
        let file = d.path().join("shelf.json");
        for content in ["\u{0}\u{1}basura", r#"{"version": 99, "items": []}"#, r#"{"version": 1, "items": 7}"#] {
            fs::write(&file, content).unwrap();
            let (shelf, outcome) = Shelf::load(&file);
            assert!(shelf.is_empty());
            assert!(matches!(outcome, LoadOutcome::Corrupt { moved_to: Some(_) }), "{content}");
            assert!(!file.exists());
        }
    }

    #[cfg(unix)]
    #[test]
    fn una_ruta_no_utf8_sobrevive_a_guardar_y_cargar() {
        use std::os::unix::ffi::OsStrExt;
        let d = dir();
        let odd = d.path().join(std::ffi::OsStr::from_bytes(b"caf\xe9.txt"));
        let mut shelf = Shelf::new();
        shelf.add([&odd]);
        let file = d.path().join("shelf.json");
        shelf.save(&file).unwrap();
        assert_eq!(Shelf::load(&file).0.items(), &[odd]);
    }
}
