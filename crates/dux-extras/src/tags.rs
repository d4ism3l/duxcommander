//! Etiquetas de color y de texto para ficheros y carpetas.
//!
//! Es una base de datos propia indexada por ruta (no atributos extendidos, que no existen en
//! todas partes ni sobreviven a todos los sistemas de ficheros). Las rutas se agrupan por
//! carpeta, así que pintar la columna de un panel cuesta lo que haya etiquetado en esa carpeta
//! y no lo que haya en el panel ni en toda la base.
//!
//! La base no vigila el disco: la aplicación avisa con [`TagStore::on_renamed`] y
//! [`TagStore::on_removed`] cuando mueve o borra algo, y [`TagStore::prune_orphans`] limpia lo
//! que haya cambiado por fuera.

use std::collections::{BTreeMap, HashMap};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};

use crate::store::{self, Encoded, LoadOutcome};
use crate::ExtrasError;

pub const MAX_TAGS: usize = 256;
pub const MAX_TAG_NAME_CHARS: usize = 64;
pub const MAX_TAGGED_PATHS: usize = 200_000;
pub const MAX_TAGS_PER_PATH: usize = 32;
const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
const VERSION: u32 = 1;

/// Colores de las etiquetas de partida (los de rustyfiles), con un nombre en inglés que la
/// interfaz puede traducir al crearlas.
pub const DEFAULT_TAGS: [(&str, u32); 7] =
    [("red", 0xFF453A), ("orange", 0xFF9F0A), ("yellow", 0xFFD60A), ("green", 0x30D158), ("blue", 0x0A84FF), ("purple", 0xBF5AF2), ("gray", 0x8E8E93)];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TagDef {
    pub id: u32,
    pub name: String,
    /// `0xRRGGBB`.
    pub color: u32,
}

#[derive(Debug, Clone, Default)]
struct DirSlot {
    path: PathBuf,
    items: HashMap<OsString, Item>,
}

#[derive(Debug, Clone)]
struct Item {
    name: OsString,
    tags: Vec<u32>,
}

#[derive(Serialize, Deserialize)]
struct TagFile {
    version: u32,
    next_id: u32,
    defs: Vec<TagDef>,
    dirs: Vec<DirRec>,
}

#[derive(Serialize, Deserialize)]
struct DirRec {
    dir: Encoded,
    items: Vec<ItemRec>,
}

#[derive(Serialize, Deserialize)]
struct ItemRec {
    name: Encoded,
    tags: Vec<u32>,
}

#[derive(Debug, Clone, Default)]
pub struct TagStore {
    defs: Vec<TagDef>,
    next_id: u32,
    dirs: BTreeMap<Vec<OsString>, DirSlot>,
    count: usize,
}

fn split(path: &Path) -> Result<(PathBuf, OsString), ExtrasError> {
    let path = store::normalize(path)?;
    match (path.parent(), path.file_name()) {
        (Some(dir), Some(name)) => Ok((dir.to_path_buf(), name.to_os_string())),
        _ => Err(ExtrasError::InvalidPath),
    }
}

fn clean_name(name: &str) -> Result<String, ExtrasError> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > MAX_TAG_NAME_CHARS || name.chars().any(char::is_control) {
        return Err(ExtrasError::InvalidName);
    }
    Ok(name.to_owned())
}

impl TagStore {
    pub fn new() -> Self {
        Self { next_id: 1, ..Self::default() }
    }

    /// Una base con las siete etiquetas de color de [`DEFAULT_TAGS`].
    pub fn with_default_tags() -> Self {
        let mut tags = Self::new();
        for (name, color) in DEFAULT_TAGS {
            let _ = tags.define(name, color);
        }
        tags
    }

    pub fn defs(&self) -> &[TagDef] {
        &self.defs
    }

    pub fn def(&self, id: u32) -> Option<&TagDef> {
        self.defs.iter().find(|d| d.id == id)
    }

    /// Número de rutas etiquetadas.
    pub fn len(&self) -> usize {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    fn name_taken(&self, name: &str, except: Option<u32>) -> bool {
        let wanted = name.to_lowercase();
        self.defs.iter().any(|d| Some(d.id) != except && d.name.to_lowercase() == wanted)
    }

    /// Crea una etiqueta y devuelve su id, que no se reutiliza aunque la etiqueta se borre.
    pub fn define(&mut self, name: &str, color: u32) -> Result<u32, ExtrasError> {
        let name = clean_name(name)?;
        if color > 0xFF_FFFF {
            return Err(ExtrasError::InvalidValue);
        }
        if self.name_taken(&name, None) {
            return Err(ExtrasError::Duplicate);
        }
        if self.defs.len() >= MAX_TAGS {
            return Err(ExtrasError::LimitExceeded);
        }
        let id = self.next_id.max(1);
        self.next_id = id.checked_add(1).ok_or(ExtrasError::LimitExceeded)?;
        self.defs.push(TagDef { id, name, color });
        Ok(id)
    }

    pub fn rename_tag(&mut self, id: u32, name: &str) -> Result<(), ExtrasError> {
        let name = clean_name(name)?;
        if self.name_taken(&name, Some(id)) {
            return Err(ExtrasError::Duplicate);
        }
        self.defs.iter_mut().find(|d| d.id == id).map(|d| d.name = name).ok_or(ExtrasError::UnknownTag)
    }

    pub fn recolor_tag(&mut self, id: u32, color: u32) -> Result<(), ExtrasError> {
        if color > 0xFF_FFFF {
            return Err(ExtrasError::InvalidValue);
        }
        self.defs.iter_mut().find(|d| d.id == id).map(|d| d.color = color).ok_or(ExtrasError::UnknownTag)
    }

    /// Borra la etiqueta y la quita de todas las rutas; devuelve de cuántas la quitó.
    pub fn delete_tag(&mut self, id: u32) -> Result<usize, ExtrasError> {
        let before = self.defs.len();
        self.defs.retain(|d| d.id != id);
        if self.defs.len() == before {
            return Err(ExtrasError::UnknownTag);
        }
        let mut touched = 0;
        for slot in self.dirs.values_mut() {
            for item in slot.items.values_mut() {
                let had = item.tags.len();
                item.tags.retain(|t| *t != id);
                touched += usize::from(item.tags.len() != had);
            }
            slot.items.retain(|_, item| !item.tags.is_empty());
        }
        self.sweep();
        Ok(touched)
    }

    /// Quita las carpetas que se quedaron sin nada y rehace el recuento.
    fn sweep(&mut self) {
        self.dirs.retain(|_, slot| !slot.items.is_empty());
        self.count = self.dirs.values().map(|slot| slot.items.len()).sum();
    }

    fn item(&self, path: &Path) -> Option<&Item> {
        let (dir, name) = split(path).ok()?;
        self.dirs.get(&store::component_keys(&dir))?.items.get(&store::fold(&name))
    }

    /// Pone la etiqueta a cada ruta; devuelve a cuántas se la puso de nuevas. Con una ruta no
    /// válida o al llegar a un tope se detiene con error, y las anteriores quedan etiquetadas.
    pub fn assign<P: AsRef<Path>>(&mut self, paths: &[P], tag: u32) -> Result<usize, ExtrasError> {
        if self.def(tag).is_none() {
            return Err(ExtrasError::UnknownTag);
        }
        let mut changed = 0;
        for path in paths {
            let (dir, name) = split(path.as_ref())?;
            let key = store::fold(&name);
            let dir_key = store::component_keys(&dir);
            let known = self.dirs.get(&dir_key).is_some_and(|slot| slot.items.contains_key(&key));
            if !known && self.count >= MAX_TAGGED_PATHS {
                return Err(ExtrasError::LimitExceeded);
            }
            let slot = self.dirs.entry(dir_key).or_insert_with(|| DirSlot { path: dir, items: HashMap::new() });
            let item = slot.items.entry(key).or_insert_with(|| Item { name, tags: Vec::new() });
            self.count += usize::from(!known);
            if item.tags.contains(&tag) {
                continue;
            }
            if item.tags.len() >= MAX_TAGS_PER_PATH {
                return Err(ExtrasError::LimitExceeded);
            }
            item.tags.push(tag);
            changed += 1;
        }
        Ok(changed)
    }

    /// Quita la etiqueta de cada ruta; devuelve de cuántas la quitó.
    pub fn unassign<P: AsRef<Path>>(&mut self, paths: &[P], tag: u32) -> usize {
        self.strip(paths, |tags| tags.retain(|t| *t != tag))
    }

    /// Quita todas las etiquetas de cada ruta (solo de ella, no de lo que tenga dentro).
    pub fn clear_paths<P: AsRef<Path>>(&mut self, paths: &[P]) -> usize {
        self.strip(paths, Vec::clear)
    }

    fn strip<P: AsRef<Path>>(&mut self, paths: &[P], edit: impl Fn(&mut Vec<u32>)) -> usize {
        let mut changed = 0;
        for path in paths {
            let Ok((dir, name)) = split(path.as_ref()) else { continue };
            let Some(slot) = self.dirs.get_mut(&store::component_keys(&dir)) else { continue };
            let key = store::fold(&name);
            let Some(item) = slot.items.get_mut(&key) else { continue };
            let had = item.tags.len();
            edit(&mut item.tags);
            changed += usize::from(item.tags.len() != had);
            if item.tags.is_empty() {
                slot.items.remove(&key);
            }
        }
        self.sweep();
        changed
    }

    /// Las etiquetas de una ruta, en el orden en que se pusieron.
    pub fn tags_of(&self, path: &Path) -> &[u32] {
        self.item(path).map(|item| item.tags.as_slice()).unwrap_or(&[])
    }

    /// Las etiquetas de todo lo que cuelga directamente de `dir`, como (nombre, etiquetas).
    /// Solo devuelve las entradas etiquetadas y su coste no depende del tamaño de la carpeta.
    pub fn tags_in_dir(&self, dir: &Path) -> Vec<(OsString, Vec<u32>)> {
        let Ok(dir) = store::normalize(dir) else { return Vec::new() };
        match self.dirs.get(&store::component_keys(&dir)) {
            Some(slot) => slot.items.values().map(|item| (item.name.clone(), item.tags.clone())).collect(),
            None => Vec::new(),
        }
    }

    /// Todas las rutas que llevan la etiqueta, ordenadas.
    pub fn find_by_tag(&self, tag: u32) -> Vec<PathBuf> {
        let mut found: Vec<PathBuf> =
            self.dirs.values().flat_map(|slot| slot.items.values().filter(|item| item.tags.contains(&tag)).map(|item| slot.path.join(&item.name))).collect();
        found.sort();
        found
    }

    /// Saca de la base la ruta y todo lo que tenga por debajo, como (ruta relativa a `path`,
    /// etiquetas); la propia ruta sale con una relativa vacía.
    fn take_subtree(&mut self, path: &Path) -> Vec<(PathBuf, Vec<u32>)> {
        let mut taken = Vec::new();
        if let Ok((dir, name)) = split(path)
            && let Some(slot) = self.dirs.get_mut(&store::component_keys(&dir))
            && let Some(item) = slot.items.remove(&store::fold(&name))
        {
            taken.push((PathBuf::new(), item.tags));
        }
        let prefix = store::component_keys(path);
        let depth = path.components().count();
        let below: Vec<Vec<OsString>> = self.dirs.range(prefix.clone()..).take_while(|(key, _)| key.starts_with(&prefix)).map(|(key, _)| key.clone()).collect();
        for key in below {
            if let Some(slot) = self.dirs.remove(&key) {
                let relative: PathBuf = slot.path.components().skip(depth).collect();
                taken.extend(slot.items.into_values().map(|item| (relative.join(item.name), item.tags)));
            }
        }
        self.sweep();
        taken
    }

    /// La aplicación renombró o movió `from` a `to`: sus etiquetas, y las de todo lo que tenga
    /// dentro si es una carpeta, pasan a la ruta nueva. Lo que hubiera etiquetado en `to` se
    /// olvida, porque ha sido reemplazado. Devuelve cuántas rutas etiquetadas se movieron.
    pub fn on_renamed(&mut self, from: &Path, to: &Path) -> Result<usize, ExtrasError> {
        let (from, to) = (store::normalize(from)?, store::normalize(to)?);
        split(&to)?;
        let moved = self.take_subtree(&from);
        self.take_subtree(&to);
        for (relative, tags) in &moved {
            let target = if relative.as_os_str().is_empty() { to.clone() } else { to.join(relative) };
            if let Ok((dir, name)) = split(&target) {
                let slot = self.dirs.entry(store::component_keys(&dir)).or_insert_with(|| DirSlot { path: dir, items: HashMap::new() });
                slot.items.insert(store::fold(&name), Item { name, tags: tags.clone() });
            }
        }
        self.sweep();
        Ok(moved.len())
    }

    /// La aplicación borró `path`: se olvidan sus etiquetas y las de todo lo que tuviera dentro.
    pub fn on_removed(&mut self, path: &Path) -> usize {
        match store::normalize(path) {
            Ok(path) => self.take_subtree(&path).len(),
            Err(_) => 0,
        }
    }

    /// Olvida las rutas etiquetadas que ya no existen (sin seguir enlaces). Una ruta que no se
    /// puede comprobar por otro motivo (permiso, unidad desconectada que da otro error) se
    /// conserva. Hace una consulta al disco por ruta: es trabajo largo y cancelable.
    pub fn prune_orphans(&mut self, cancel: &AtomicBool) -> Result<usize, ExtrasError> {
        let mut removed = 0;
        let mut cancelled = false;
        for slot in self.dirs.values_mut() {
            let dir = &slot.path;
            slot.items.retain(|_, item| {
                cancelled = cancelled || cancel.load(Ordering::Relaxed);
                let gone = !cancelled && matches!(fs::symlink_metadata(dir.join(&item.name)), Err(e) if e.kind() == ErrorKind::NotFound);
                removed += usize::from(gone);
                !gone
            });
        }
        self.sweep();
        if cancelled { Err(ExtrasError::Cancelled) } else { Ok(removed) }
    }

    /// Carga la base de `file`. Nunca falla: con un fichero ausente o corrupto la base empieza
    /// vacía (sin etiquetas definidas) y el segundo valor dice por qué.
    pub fn load(file: &Path) -> (Self, LoadOutcome) {
        let data: TagFile = match store::read_state(file, MAX_FILE_BYTES) {
            Ok(data) => data,
            Err(outcome) => return (Self::new(), outcome),
        };
        if data.version != VERSION {
            return (Self::new(), LoadOutcome::Corrupt { moved_to: store::quarantine(file) });
        }
        let mut tags = Self::new();
        let mut dropped = 0;
        for def in data.defs {
            let valid = clean_name(&def.name).is_ok_and(|name| name == def.name && !tags.name_taken(&name, None));
            if valid && def.id != 0 && def.color <= 0xFF_FFFF && tags.def(def.id).is_none() && tags.defs.len() < MAX_TAGS {
                tags.defs.push(def);
            } else {
                dropped += 1;
            }
        }
        let highest = tags.defs.iter().map(|d| d.id).max().unwrap_or(0);
        tags.next_id = data.next_id.max(highest.saturating_add(1));
        for rec in data.dirs {
            let dir = store::decode(rec.dir).and_then(|dir| store::normalize(&dir).ok());
            for item in rec.items {
                let name = store::decode(item.name).filter(|name| is_single_name(name));
                let mut ids: Vec<u32> = Vec::new();
                for id in item.tags.into_iter().take(MAX_TAGS_PER_PATH) {
                    if tags.def(id).is_some() && !ids.contains(&id) {
                        ids.push(id);
                    }
                }
                let (Some(dir), Some(name)) = (&dir, name) else {
                    dropped += 1;
                    continue;
                };
                let slot = tags.dirs.entry(store::component_keys(dir)).or_insert_with(|| DirSlot { path: dir.clone(), items: HashMap::new() });
                let key = store::fold(name.as_os_str());
                if ids.is_empty() || tags.count >= MAX_TAGGED_PATHS || slot.items.contains_key(&key) {
                    dropped += 1;
                    continue;
                }
                slot.items.insert(key, Item { name: name.into_os_string(), tags: ids });
                tags.count += 1;
            }
        }
        tags.sweep();
        (tags, LoadOutcome::Loaded { dropped })
    }

    pub fn save(&self, file: &Path) -> Result<(), ExtrasError> {
        let dirs = self
            .dirs
            .values()
            .map(|slot| DirRec {
                dir: store::encode(&slot.path),
                items: slot.items.values().map(|item| ItemRec { name: store::encode(Path::new(&item.name)), tags: item.tags.clone() }).collect(),
            })
            .collect();
        let data = TagFile { version: VERSION, next_id: self.next_id, defs: self.defs.clone(), dirs };
        store::write_state(file, &data, MAX_FILE_BYTES)
    }
}

fn is_single_name(name: &Path) -> bool {
    let mut parts = name.components();
    matches!((parts.next(), parts.next()), (Some(Component::Normal(only)), None) if only == name.as_os_str()) && name.as_os_str() != OsStr::new("")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    fn store_with(names: &[&str]) -> (TagStore, Vec<u32>) {
        let mut tags = TagStore::new();
        let ids = names.iter().map(|n| tags.define(n, 0x112233).unwrap()).collect();
        (tags, ids)
    }

    fn sorted(mut list: Vec<(OsString, Vec<u32>)>) -> Vec<(OsString, Vec<u32>)> {
        list.sort();
        list
    }

    #[test]
    fn las_etiquetas_se_definen_con_nombre_y_color_validos_y_unicos() {
        let mut tags = TagStore::with_default_tags();
        assert_eq!(tags.defs().len(), 7);
        assert_eq!(tags.define("  Urgente ", 0xFF0000), Ok(8));
        assert_eq!(tags.def(8).unwrap().name, "Urgente");
        assert_eq!(tags.define("urgente", 0), Err(ExtrasError::Duplicate));
        assert_eq!(tags.define("  ", 0), Err(ExtrasError::InvalidName));
        assert_eq!(tags.define("a\nb", 0), Err(ExtrasError::InvalidName));
        assert_eq!(tags.define(&"x".repeat(65), 0), Err(ExtrasError::InvalidName));
        assert_eq!(tags.define("color", 0x1_000_000), Err(ExtrasError::InvalidValue));
        tags.rename_tag(8, "Hoy").unwrap();
        tags.recolor_tag(8, 0x00FF00).unwrap();
        assert_eq!(tags.def(8), Some(&TagDef { id: 8, name: "Hoy".into(), color: 0x00FF00 }));
        assert_eq!(tags.rename_tag(8, "RED"), Err(ExtrasError::Duplicate));
        assert_eq!(tags.rename_tag(99, "x"), Err(ExtrasError::UnknownTag));
    }

    #[test]
    fn el_id_de_una_etiqueta_borrada_no_se_reutiliza() {
        let (mut tags, ids) = store_with(&["a", "b"]);
        tags.delete_tag(ids[1]).unwrap();
        assert_eq!(tags.define("c", 0), Ok(3));
        assert_eq!(tags.delete_tag(ids[1]), Err(ExtrasError::UnknownTag));
    }

    #[test]
    fn asignar_y_quitar_etiquetas_a_varias_rutas() {
        let d = dir();
        let (mut tags, ids) = store_with(&["a", "b"]);
        let paths = [d.path().join("uno.txt"), d.path().join("dos.txt")];
        assert_eq!(tags.assign(&paths, ids[0]), Ok(2));
        assert_eq!(tags.assign(&paths, ids[0]), Ok(0));
        assert_eq!(tags.assign(&paths[..1], ids[1]), Ok(1));
        assert_eq!(tags.tags_of(&paths[0]), &[ids[0], ids[1]]);
        assert_eq!(tags.len(), 2);
        assert_eq!(tags.unassign(&paths, ids[0]), 2);
        assert_eq!(tags.tags_of(&paths[0]), &[ids[1]]);
        assert_eq!(tags.len(), 1);
        assert_eq!(tags.clear_paths(&paths), 1);
        assert!(tags.is_empty());
    }

    #[test]
    fn no_se_asigna_una_etiqueta_desconocida_ni_a_una_ruta_no_valida() {
        let d = dir();
        let (mut tags, ids) = store_with(&["a"]);
        assert_eq!(tags.assign(&[d.path().join("x")], 77), Err(ExtrasError::UnknownTag));
        assert_eq!(tags.assign(&[PathBuf::from("relativa")], ids[0]), Err(ExtrasError::InvalidPath));
        assert_eq!(tags.assign(&[d.path().join("a/../b")], ids[0]), Err(ExtrasError::InvalidPath));
        assert!(tags.is_empty());
    }

    #[test]
    fn las_etiquetas_de_una_carpeta_salen_en_una_sola_consulta() {
        let d = dir();
        let (mut tags, ids) = store_with(&["a", "b"]);
        tags.assign(&[d.path().join("f1"), d.path().join("sub")], ids[0]).unwrap();
        tags.assign(&[d.path().join("sub/dentro"), d.path().join("sub-otra/x")], ids[1]).unwrap();
        let top = sorted(tags.tags_in_dir(d.path()));
        assert_eq!(top, vec![("f1".into(), vec![ids[0]]), ("sub".into(), vec![ids[0]])]);
        assert_eq!(tags.tags_in_dir(&d.path().join("sub/")), vec![("dentro".into(), vec![ids[1]])]);
        assert!(tags.tags_in_dir(&d.path().join("vacia")).is_empty());
    }

    #[test]
    fn consultar_una_carpeta_no_depende_de_cuanto_haya_etiquetado_fuera() {
        let d = dir();
        let (mut tags, ids) = store_with(&["a"]);
        let big: Vec<PathBuf> = (0..100_000).map(|i| d.path().join("grande").join(format!("f{i}"))).collect();
        tags.assign(&big, ids[0]).unwrap();
        tags.assign(&[d.path().join("pequeña/solo")], ids[0]).unwrap();
        let start = std::time::Instant::now();
        for _ in 0..1000 {
            assert_eq!(tags.tags_in_dir(&d.path().join("pequeña")).len(), 1);
        }
        assert!(start.elapsed() < std::time::Duration::from_secs(2));
        assert_eq!(tags.tags_in_dir(&d.path().join("grande")).len(), 100_000);
    }

    #[test]
    fn buscar_por_etiqueta_devuelve_las_rutas_ordenadas() {
        let d = dir();
        let (mut tags, ids) = store_with(&["a", "b"]);
        tags.assign(&[d.path().join("z"), d.path().join("m/a")], ids[0]).unwrap();
        tags.assign(&[d.path().join("otra")], ids[1]).unwrap();
        assert_eq!(tags.find_by_tag(ids[0]), vec![d.path().join("m/a"), d.path().join("z")]);
        assert!(tags.find_by_tag(99).is_empty());
    }

    #[test]
    fn borrar_una_etiqueta_la_quita_de_todas_las_rutas() {
        let d = dir();
        let (mut tags, ids) = store_with(&["a", "b"]);
        tags.assign(&[d.path().join("x"), d.path().join("y")], ids[0]).unwrap();
        tags.assign(&[d.path().join("y")], ids[1]).unwrap();
        assert_eq!(tags.delete_tag(ids[0]), Ok(2));
        assert_eq!(tags.len(), 1);
        assert_eq!(tags.tags_of(&d.path().join("y")), &[ids[1]]);
    }

    #[test]
    fn renombrar_un_fichero_lleva_sus_etiquetas_a_la_ruta_nueva() {
        let d = dir();
        let (mut tags, ids) = store_with(&["a", "b"]);
        tags.assign(&[d.path().join("viejo.txt")], ids[0]).unwrap();
        tags.assign(&[d.path().join("destino/pisado.txt")], ids[1]).unwrap();
        assert_eq!(tags.on_renamed(&d.path().join("viejo.txt"), &d.path().join("destino/pisado.txt")), Ok(1));
        assert!(tags.tags_of(&d.path().join("viejo.txt")).is_empty());
        assert_eq!(tags.tags_of(&d.path().join("destino/pisado.txt")), &[ids[0]]);
        assert_eq!(tags.len(), 1);
        assert_eq!(tags.on_renamed(&d.path().join("sin-etiquetas"), &d.path().join("x")), Ok(0));
    }

    #[test]
    fn mover_una_carpeta_mueve_las_etiquetas_de_todo_lo_que_tiene_dentro() {
        let d = dir();
        let (mut tags, ids) = store_with(&["a"]);
        let inside = [d.path().join("fotos"), d.path().join("fotos/a.jpg"), d.path().join("fotos/2024/b.jpg")];
        tags.assign(&inside, ids[0]).unwrap();
        tags.assign(&[d.path().join("fotos-viejas/c.jpg")], ids[0]).unwrap();
        assert_eq!(tags.on_renamed(&d.path().join("fotos"), &d.path().join("archivo/imagenes")), Ok(3));
        let moved = d.path().join("archivo/imagenes");
        assert_eq!(tags.find_by_tag(ids[0]), vec![moved.clone(), moved.join("2024/b.jpg"), moved.join("a.jpg"), d.path().join("fotos-viejas/c.jpg")]);
        assert_eq!(tags.len(), 4);
    }

    #[test]
    fn borrar_una_carpeta_olvida_las_etiquetas_de_su_contenido() {
        let d = dir();
        let (mut tags, ids) = store_with(&["a"]);
        tags.assign(&[d.path().join("c"), d.path().join("c/x"), d.path().join("c/s/y"), d.path().join("cc/z")], ids[0]).unwrap();
        assert_eq!(tags.on_removed(&d.path().join("c")), 3);
        assert_eq!(tags.find_by_tag(ids[0]), vec![d.path().join("cc/z")]);
        assert_eq!(tags.on_removed(Path::new("relativa")), 0);
    }

    #[test]
    fn la_limpieza_quita_solo_las_rutas_que_ya_no_existen() {
        let d = dir();
        let (mut tags, ids) = store_with(&["a"]);
        fs::write(d.path().join("vivo"), b"x").unwrap();
        tags.assign(&[d.path().join("vivo"), d.path().join("muerto"), d.path().join("nada/x")], ids[0]).unwrap();
        assert_eq!(tags.prune_orphans(&AtomicBool::new(false)), Ok(2));
        assert_eq!(tags.find_by_tag(ids[0]), vec![d.path().join("vivo")]);
    }

    #[test]
    fn la_limpieza_cancelada_no_borra_nada_mas() {
        let d = dir();
        let (mut tags, ids) = store_with(&["a"]);
        tags.assign(&[d.path().join("muerto")], ids[0]).unwrap();
        assert_eq!(tags.prune_orphans(&AtomicBool::new(true)), Err(ExtrasError::Cancelled));
        assert_eq!(tags.len(), 1);
    }

    #[test]
    fn una_ruta_no_admite_mas_etiquetas_que_el_tope() {
        let d = dir();
        let mut tags = TagStore::new();
        let path = [d.path().join("x")];
        for i in 0..MAX_TAGS_PER_PATH {
            let id = tags.define(&format!("t{i}"), 0).unwrap();
            tags.assign(&path, id).unwrap();
        }
        let extra = tags.define("de-mas", 0).unwrap();
        assert_eq!(tags.assign(&path, extra), Err(ExtrasError::LimitExceeded));
    }

    #[test]
    fn la_base_se_guarda_y_se_carga_igual() {
        let d = dir();
        let file = d.path().join("tags.json");
        let (mut tags, ids) = store_with(&["a", "b"]);
        tags.delete_tag(ids[0]).unwrap();
        tags.assign(&[d.path().join("x"), d.path().join("s/y ñ.txt")], ids[1]).unwrap();
        tags.save(&file).unwrap();
        let (loaded, outcome) = TagStore::load(&file);
        assert_eq!(outcome, LoadOutcome::Loaded { dropped: 0 });
        assert_eq!(loaded.defs(), tags.defs());
        assert_eq!(loaded.find_by_tag(ids[1]), tags.find_by_tag(ids[1]));
        let mut loaded = loaded;
        assert_eq!(loaded.define("c", 0), Ok(3));
    }

    #[test]
    fn al_cargar_se_descartan_definiciones_y_rutas_no_validas() {
        let d = dir();
        let file = d.path().join("tags.json");
        let json = serde_json::json!({
            "version": 1, "next_id": 1,
            "defs": [{"id": 5, "name": "ok", "color": 255}, {"id": 5, "name": "repetida", "color": 0}, {"id": 6, "name": "OK", "color": 0},
                     {"id": 7, "name": "", "color": 0}, {"id": 8, "name": "color", "color": 4294967295u32}],
            "dirs": [
                {"dir": d.path(), "items": [{"name": "bien", "tags": [5, 5, 99]}, {"name": "sin-etiqueta-valida", "tags": [99]},
                                             {"name": "../fuera", "tags": [5]}, {"name": "a/b", "tags": [5]}, {"name": "bien", "tags": [5]}]},
                {"dir": "relativa", "items": [{"name": "x", "tags": [5]}]},
                {"dir": d.path().join("a/../b"), "items": [{"name": "x", "tags": [5]}]}
            ]
        });
        fs::write(&file, json.to_string()).unwrap();
        let (mut tags, outcome) = TagStore::load(&file);
        assert_eq!(tags.defs().len(), 1);
        assert_eq!(tags.find_by_tag(5), vec![d.path().join("bien")]);
        assert_eq!(tags.tags_of(&d.path().join("bien")), &[5]);
        assert_eq!(outcome, LoadOutcome::Loaded { dropped: 4 + 6 });
        assert_eq!(tags.define("nueva", 0), Ok(6));
    }

    #[test]
    fn una_base_corrupta_arranca_vacia_y_el_fichero_se_aparta() {
        let d = dir();
        let file = d.path().join("tags.json");
        fs::write(&file, b"{\"version\":1,\"defs\":[{\"id\":").unwrap();
        let (tags, outcome) = TagStore::load(&file);
        assert!(tags.is_empty() && tags.defs().is_empty());
        assert_eq!(outcome, LoadOutcome::Corrupt { moved_to: Some(d.path().join("tags.json.corrupt")) });
        tags.save(&file).unwrap();
        assert_eq!(TagStore::load(&file).1, LoadOutcome::Loaded { dropped: 0 });
    }

    #[cfg(unix)]
    #[test]
    fn un_nombre_no_utf8_se_etiqueta_y_sobrevive_a_guardar_y_cargar() {
        use std::os::unix::ffi::OsStrExt;
        let d = dir();
        let odd = d.path().join(OsStr::from_bytes(b"\xff\xfe.bin"));
        let (mut tags, ids) = store_with(&["a"]);
        tags.assign(&[&odd], ids[0]).unwrap();
        let file = d.path().join("tags.json");
        tags.save(&file).unwrap();
        let (loaded, _) = TagStore::load(&file);
        assert_eq!(loaded.tags_of(&odd), &[ids[0]]);
        assert_eq!(loaded.tags_in_dir(d.path())[0].0, OsStr::from_bytes(b"\xff\xfe.bin"));
    }

    #[cfg(unix)]
    #[test]
    fn en_un_sistema_que_distingue_mayusculas_dos_nombres_son_dos_rutas() {
        if cfg!(target_os = "macos") {
            return;
        }
        let d = dir();
        let (mut tags, ids) = store_with(&["a"]);
        tags.assign(&[d.path().join("Foto.jpg")], ids[0]).unwrap();
        assert!(tags.tags_of(&d.path().join("foto.jpg")).is_empty());
    }
}
