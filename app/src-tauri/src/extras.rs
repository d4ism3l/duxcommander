//! Puente con `dux-extras`: bandeja, etiquetas, recientes y estado de Git, con sus almacenes
//! guardados en la carpeta de datos de la aplicación.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use dux_extras::git::{self, GitOptions, GitReport};
use dux_extras::recent::{RecentKind, Recents, now_secs};
use dux_extras::shelf::Shelf;
use dux_extras::tags::{TagDef, TagStore};
use serde::Serialize;

pub(crate) const RECENT_CAPACITY: usize = 500;
pub(crate) const RECENT_HALF_LIFE: u64 = 14 * 24 * 3600;

pub struct Extras {
    dir: Option<PathBuf>,
    pub shelf: Mutex<Shelf>,
    pub tags: Mutex<TagStore>,
    pub recents: Mutex<Recents>,
}

#[derive(Debug, Serialize)]
pub struct TagDefDto {
    pub id: u32,
    pub name: String,
    pub color: String,
}

impl From<&TagDef> for TagDefDto {
    fn from(d: &TagDef) -> Self {
        Self { id: d.id, name: d.name.clone(), color: format!("#{:06x}", d.color & 0xFF_FFFF) }
    }
}

#[derive(Debug, Serialize)]
pub struct GitDto {
    pub branch: Option<String>,
    pub detached: bool,
    pub dir_state: &'static str,
    pub entries: HashMap<String, &'static str>,
}

/// Lo que se pinta encima de un listado: etiquetas por nombre y estado de Git.
#[derive(Debug, Serialize)]
pub struct DecorDto {
    pub tags: HashMap<String, Vec<u32>>,
    pub git: Option<GitDto>,
}

#[derive(Debug, Serialize)]
pub struct RecentDto {
    pub path: String,
    pub visits: u32,
    pub last: i64,
}

impl Extras {
    /// Carga los almacenes de `dir`. Un fichero dañado se aparta y se empieza de cero.
    pub fn load(dir: Option<PathBuf>) -> Self {
        let file = |name: &str| dir.as_ref().map(|d| d.join(name));
        let shelf = file("shelf.json").map(|f| Shelf::load(&f).0).unwrap_or_default();
        let tags = file("tags.json")
            .map(|f| {
                let (store, _) = TagStore::load(&f);
                if store.defs().is_empty() { TagStore::with_default_tags() } else { store }
            })
            .unwrap_or_else(TagStore::with_default_tags);
        let recents = file("recent.json")
            .map(|f| Recents::load(&f, RECENT_CAPACITY, RECENT_HALF_LIFE, now_secs()).0)
            .unwrap_or_else(|| Recents::new(RECENT_CAPACITY, RECENT_HALF_LIFE));
        Self { dir, shelf: Mutex::new(shelf), tags: Mutex::new(tags), recents: Mutex::new(recents) }
    }

    /// Vuelve a leer los almacenes del disco, tras restaurar un respaldo.
    pub fn reload(&self) {
        let fresh = Self::load(self.dir.clone());
        *self.shelf.lock().unwrap() = fresh.shelf.into_inner().unwrap();
        *self.tags.lock().unwrap() = fresh.tags.into_inner().unwrap();
        *self.recents.lock().unwrap() = fresh.recents.into_inner().unwrap();
    }

    fn file(&self, name: &str) -> Result<PathBuf, String> {
        let dir = self.dir.as_ref().ok_or("no_data_dir")?;
        std::fs::create_dir_all(dir).map_err(|e| crate::attrs::code(&e))?;
        Ok(dir.join(name))
    }

    pub fn save_shelf(&self) -> Result<(), String> {
        self.shelf.lock().unwrap().save(&self.file("shelf.json")?).map_err(|e| e.code())
    }

    pub fn save_tags(&self) -> Result<(), String> {
        self.tags.lock().unwrap().save(&self.file("tags.json")?).map_err(|e| e.code())
    }

    pub fn save_recents(&self) -> Result<(), String> {
        self.recents.lock().unwrap().save(&self.file("recent.json")?).map_err(|e| e.code())
    }

    pub fn shelf_items(&self) -> Vec<String> {
        self.shelf.lock().unwrap().items().iter().map(|p| p.to_string_lossy().into_owned()).collect()
    }

    pub fn tag_defs(&self) -> Vec<TagDefDto> {
        self.tags.lock().unwrap().defs().iter().map(TagDefDto::from).collect()
    }

    pub fn record_dir(&self, path: &Path) {
        if self.recents.lock().unwrap().record(path, RecentKind::Dir, now_secs()) {
            let _ = self.save_recents();
        }
    }

    pub fn recent_dirs(&self, n: usize) -> Vec<RecentDto> {
        self.recents
            .lock()
            .unwrap()
            .top(Some(RecentKind::Dir), n, now_secs())
            .into_iter()
            .filter(|e| e.path.is_dir())
            .map(|e| RecentDto { path: e.path.to_string_lossy().into_owned(), visits: e.visits, last: e.last })
            .collect()
    }

    pub fn decor(&self, dir: &Path, with_git: bool) -> DecorDto {
        let tags = self
            .tags
            .lock()
            .unwrap()
            .tags_in_dir(dir)
            .into_iter()
            .map(|(name, ids)| (name.to_string_lossy().into_owned(), ids))
            .collect();
        let git = if with_git { git_status(dir) } else { None };
        DecorDto { tags, git }
    }
}

pub fn git_status(dir: &Path) -> Option<GitDto> {
    match git::status(dir, &GitOptions::default()) {
        GitReport::Repo(repo) => Some(GitDto {
            branch: repo.branch,
            detached: repo.detached,
            dir_state: repo.dir_state.as_str(),
            entries: repo.entries.into_iter().map(|(name, state)| (name.to_string_lossy().into_owned(), state.as_str())).collect(),
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stores_survive_a_reload() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("state");
        let work = tmp.path().join("work");
        std::fs::create_dir(&work).unwrap();
        std::fs::write(work.join("a.txt"), b"x").unwrap();
        let extras = Extras::load(Some(data.clone()));
        let tag = extras.tag_defs()[0].id;
        extras.tags.lock().unwrap().assign(&[work.join("a.txt")], tag).unwrap();
        extras.save_tags().unwrap();
        extras.shelf.lock().unwrap().add([work.join("a.txt")]);
        extras.save_shelf().unwrap();
        extras.record_dir(&work);

        let again = Extras::load(Some(data));
        assert_eq!(again.decor(&work, false).tags.get("a.txt"), Some(&vec![tag]));
        assert_eq!(again.shelf_items().len(), 1);
        assert_eq!(again.recent_dirs(5)[0].path, work.to_string_lossy());
        assert!(again.tag_defs()[0].color.starts_with('#'));
    }

    #[test]
    fn without_data_dir_nothing_is_saved_but_works() {
        let extras = Extras::load(None);
        assert!(!extras.tag_defs().is_empty());
        assert_eq!(extras.save_shelf().unwrap_err(), "no_data_dir");
    }
}
