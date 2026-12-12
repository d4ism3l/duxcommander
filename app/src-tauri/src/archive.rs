//! Comprimidos como carpetas. Una ruta como `/datos/a.zip/src/docs` se resuelve buscando el
//! fichero comprimido entre sus antepasados; lo que queda es la ruta interna. Los comprimidos
//! abiertos se guardan unos minutos en una caché pequeña para no releerlos al navegar.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use dux_archive::{Archive, CreateFormat, CreateOptions, ExtractOptions, OpenOptions};
use dux_core::{Entry, EntryKind};

const MAX_CACHED: usize = 8;

pub type Shared = Arc<Mutex<Archive>>;

struct Cached {
    modified: Option<SystemTime>,
    archive: Shared,
    used: u64,
}

#[derive(Default)]
pub struct Archives {
    cache: Mutex<(u64, HashMap<PathBuf, Cached>)>,
    passwords: Mutex<HashMap<PathBuf, String>>,
}

/// Parte una ruta en (fichero comprimido, ruta interna con `/`) si alguno de sus antepasados
/// es un fichero normal. No comprueba todavía que sea un comprimido.
pub fn split_virtual(path: &Path) -> Option<(PathBuf, String)> {
    let mut inner: Vec<String> = Vec::new();
    let mut current = path;
    loop {
        match std::fs::symlink_metadata(current) {
            Ok(meta) if meta.is_file() => {
                inner.reverse();
                return Some((current.to_path_buf(), inner.join("/")));
            }
            Ok(_) => return None,
            Err(_) => {
                inner.push(current.file_name()?.to_string_lossy().into_owned());
                current = current.parent()?;
            }
        }
    }
}

impl Archives {
    pub fn remember_password(&self, file: &Path, password: String) {
        self.passwords.lock().unwrap().insert(file.to_path_buf(), password);
    }

    /// Copia de las contraseñas conocidas, para una búsqueda dentro de comprimidos.
    pub fn passwords(&self) -> HashMap<PathBuf, String> {
        self.passwords.lock().unwrap().clone()
    }

    pub fn password(&self, file: &Path) -> Option<String> {
        self.passwords.lock().unwrap().get(file).cloned()
    }

    pub fn open(&self, file: &Path) -> Result<Shared, String> {
        let modified = std::fs::metadata(file).and_then(|m| m.modified()).ok();
        {
            let mut guard = self.cache.lock().unwrap();
            let (clock, map) = &mut *guard;
            *clock += 1;
            if let Some(hit) = map.get_mut(file) {
                if hit.modified == modified {
                    hit.used = *clock;
                    return Ok(hit.archive.clone());
                }
            }
        }
        let options = OpenOptions { password: self.password(file), ..OpenOptions::default() };
        let archive = Archive::open(file, &options, &AtomicBool::new(false)).map_err(|e| e.code())?;
        let shared = Arc::new(Mutex::new(archive));
        let mut guard = self.cache.lock().unwrap();
        let (clock, map) = &mut *guard;
        if map.len() >= MAX_CACHED {
            if let Some(oldest) = map.iter().min_by_key(|(_, c)| c.used).map(|(k, _)| k.clone()) {
                map.remove(&oldest);
            }
        }
        map.insert(file.to_path_buf(), Cached { modified, archive: shared.clone(), used: *clock });
        Ok(shared)
    }
}

/// Entradas de una carpeta interna, con la forma que usa el panel.
pub fn list(archive: &Archive, inner: &str) -> Result<Vec<Entry>, String> {
    let entries = archive.list(inner).map_err(|e| e.code())?;
    Ok(entries
        .into_iter()
        .map(|e| Entry {
            name: e.name.clone().into(),
            display: e.name.clone(),
            kind: if e.is_dir { EntryKind::Dir } else if e.is_symlink { EntryKind::Symlink } else { EntryKind::File },
            links_to_dir: false,
            hidden: e.name.starts_with('.'),
            readonly: true,
            size: e.size,
            modified_ms: e.mtime_ms,
        })
        .collect())
}

pub fn join_inner(inner_dir: &str, name: &str) -> String {
    if inner_dir.is_empty() { name.to_owned() } else { format!("{inner_dir}/{name}") }
}

pub fn extract_options(conflict: dux_archive::Conflict, password: Option<String>) -> ExtractOptions {
    ExtractOptions { conflict, password, ..ExtractOptions::default() }
}

pub fn create_options(format: &str, password: Option<String>, level: Option<u32>) -> Result<CreateOptions, String> {
    let format = match format {
        "zip" => CreateFormat::Zip,
        "7z" => CreateFormat::SevenZ,
        "tar" => CreateFormat::Tar,
        "tar.gz" => CreateFormat::TarGz,
        "tar.bz2" => CreateFormat::TarBz2,
        "tar.xz" => CreateFormat::TarXz,
        "tar.zst" => CreateFormat::TarZst,
        _ => return Err("unsupported_format".into()),
    };
    let mut options = CreateOptions::new(format);
    options.password = password.filter(|p| !p.is_empty());
    options.level = level.map(|l| l.min(9));
    Ok(options)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn una_ruta_dentro_de_un_comprimido_se_parte_en_fichero_y_ruta_interna() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        std::fs::create_dir_all(src.join("docs")).unwrap();
        std::fs::write(src.join("docs/leeme.txt"), "hola").unwrap();
        std::fs::write(src.join("main.rs"), "fn main() {}").unwrap();
        let zip = tmp.path().join("a.zip");
        let options = create_options("zip", None, None).unwrap();
        dux_archive::create(&[src], &zip, &options, &AtomicBool::new(false), &mut |_| {}).unwrap();

        assert_eq!(split_virtual(&zip), Some((zip.clone(), String::new())));
        assert_eq!(split_virtual(&zip.join("src").join("docs")), Some((zip.clone(), "src/docs".to_owned())));
        assert_eq!(split_virtual(tmp.path()), None);
        assert_eq!(split_virtual(&tmp.path().join("no/existe")), None);

        let archives = Archives::default();
        let shared = archives.open(&zip).unwrap();
        assert!(Arc::ptr_eq(&shared, &archives.open(&zip).unwrap()));
        let archive = shared.lock().unwrap();
        let root = list(&archive, "").unwrap();
        assert_eq!(root.len(), 1);
        assert!(root[0].is_dir_like() && root[0].display == "src");
        let mut names: Vec<_> = list(&archive, "src").unwrap().into_iter().map(|e| (e.display, e.size)).collect();
        names.sort();
        assert_eq!(names, [("docs".to_owned(), 0), ("main.rs".to_owned(), 12)]);
        assert!(list(&archive, "no-esta").is_err());
    }

    #[test]
    fn un_fichero_que_no_es_comprimido_da_un_codigo_y_un_formato_desconocido_se_rechaza() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("nota.txt");
        std::fs::write(&file, "texto").unwrap();
        assert_eq!(Archives::default().open(&file).err(), Some("unsupported_format".to_owned()));
        assert!(create_options("rar", None, None).is_err());
        assert_eq!(join_inner("", "a"), "a");
        assert_eq!(join_inner("x/y", "a"), "x/y/a");
    }

    #[test]
    fn el_panel_navega_por_el_comprimido_con_rutas_como_las_del_disco() {
        use crate::listing::{self, ListOptions, Listings, SortKeyDto};
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        std::fs::create_dir_all(src.join("docs")).unwrap();
        std::fs::write(src.join("docs/leeme.txt"), "hola").unwrap();
        let zip = tmp.path().join("a.zip");
        dux_archive::create(&[src], &zip, &create_options("zip", None, None).unwrap(), &AtomicBool::new(false), &mut |_| {}).unwrap();

        let opts = ListOptions { sort: SortKeyDto::Name, descending: false, dirs_first: true, show_hidden: true, branch: false };
        let (listings, archives) = (Listings::default(), Archives::default());
        let root = listing::open_archive(&listings, &archives, &zip, opts).unwrap();
        assert!(root.archive);
        assert_eq!((root.path.as_str(), root.total), (zip.to_string_lossy().as_ref(), 1));
        assert_eq!(root.parent.as_deref(), Some(tmp.path().to_string_lossy().as_ref()));

        let (child, is_dir) = listing::child_path(&listings.get(root.id).unwrap(), 0).unwrap();
        assert!(is_dir && child == zip.join("src"));
        let docs = listing::open_archive(&listings, &archives, &child.join("docs"), opts).unwrap();
        assert_eq!((docs.total, docs.files), (1, 1));
        assert_eq!(docs.parent.as_deref(), Some(child.to_string_lossy().as_ref()));
        let inside = listings.get(docs.id).unwrap();
        assert_eq!(inside.archive.as_ref().unwrap().inner, "src/docs");

        let out = tmp.path().join("out");
        std::fs::create_dir(&out).unwrap();
        let ok = inside.archive.as_ref().unwrap().archive.lock().unwrap()
            .extract(&["src/docs/leeme.txt"], &out, &extract_options(dux_archive::Conflict::Skip, None), &AtomicBool::new(false), &mut |_| {})
            .unwrap();
        assert_eq!(ok.files, 1);
        assert_eq!(std::fs::read_to_string(out.join("leeme.txt")).unwrap(), "hola");
        assert!(listing::open_archive(&listings, &archives, &tmp.path().join("nada.zip"), opts).is_err());
    }
}
