//! Comprimidos como carpetas. Una ruta como `/datos/a.zip/src/docs` se resuelve buscando el
//! fichero comprimido entre sus antepasados; lo que queda es la ruta interna. Si dentro hay
//! otro comprimido (`/datos/a.zip/b.tar.gz/x`) se extrae a una caché y se abre igual.
//!
//! El comprimido nunca se interpreta en este proceso: el índice, las extracciones, la
//! comprobación y las ediciones las hace el proceso auxiliar de `dux-sandbox`. Aquí solo se
//! guarda el índice que devuelve, unos minutos, para navegar sin releerlo.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use dux_archive::{ArchiveError, Change, CreateFormat, CreateOptions, ExtractOptions, Outcome, Progress, TestReport};
use dux_core::{Entry, EntryKind};
use dux_sandbox::{Listing, Reply, Request};

const MAX_CACHED: usize = 8;
/// Una contraseña que no se usa en este tiempo se olvida.
const PASSWORD_TTL: Duration = Duration::from_secs(30 * 60);
/// Comprimidos dentro de comprimidos que se abren como mucho.
const MAX_NESTING: usize = 4;
/// Tamaño máximo de un comprimido interior que se copia a la caché para abrirlo.
const MAX_NESTED_BYTES: u64 = 4 * 1024 * 1024 * 1024;

/// Índice de un comprimido abierto, listo para listar cualquier carpeta interna.
pub struct Opened {
    /// Fichero real que lee el proceso auxiliar (la copia en caché si es interior).
    pub file: PathBuf,
    /// Ruta con la que lo ve el usuario.
    pub shown: PathBuf,
    /// Está dentro de otro comprimido.
    pub nested: bool,
    pub listing: Listing,
    children: HashMap<String, Vec<usize>>,
    by_path: HashMap<String, usize>,
}

pub type Shared = Arc<Opened>;

fn parent_of(inner: &str) -> &str {
    inner.rsplit_once('/').map_or("", |(parent, _)| parent)
}

impl Opened {
    /// Construye las tablas de navegación. Las rutas vienen de otro proceso: la que no sea
    /// una ruta interna segura se descarta.
    fn new(file: PathBuf, shown: PathBuf, nested: bool, mut listing: Listing) -> Opened {
        let before = listing.entries.len();
        listing.entries.retain(|e| !e.path.is_empty() && dux_archive::is_safe_inner(&e.path));
        listing.rejected += (before - listing.entries.len()) as u64;
        let mut children: HashMap<String, Vec<usize>> = HashMap::from([(String::new(), Vec::new())]);
        let mut by_path = HashMap::new();
        for (i, entry) in listing.entries.iter().enumerate() {
            by_path.insert(entry.path.clone(), i);
            children.entry(parent_of(&entry.path).to_owned()).or_default().push(i);
            if entry.is_dir {
                children.entry(entry.path.clone()).or_default();
            }
        }
        Opened { file, shown, nested, listing, children, by_path }
    }

    pub fn entry(&self, inner: &str) -> Option<&dux_archive::Entry> {
        self.by_path.get(inner).map(|i| &self.listing.entries[*i])
    }

    /// Entradas de una carpeta interna, con la forma que usa el panel.
    pub fn list(&self, inner: &str) -> Result<Vec<Entry>, String> {
        let Some(ids) = self.children.get(inner) else {
            return Err(if self.entry(inner).is_some() { "not_a_directory" } else { "not_in_archive" }.to_owned());
        };
        Ok(ids
            .iter()
            .map(|i| &self.listing.entries[*i])
            .map(|e| Entry {
                name: e.name.clone().into(),
                display: e.name.clone(),
                kind: if e.is_dir { EntryKind::Dir } else if e.is_symlink { EntryKind::Symlink } else { EntryKind::File },
                links_to_dir: false,
                hidden: e.name.starts_with('.'),
                readonly: !self.writable(),
                size: e.size,
                modified_ms: e.mtime_ms,
            })
            .collect())
    }

    /// Se puede editar: ZIP, 7z o TAR de un solo volumen que no está dentro de otro.
    pub fn writable(&self) -> bool {
        self.listing.writable && !self.nested
    }

    pub fn rejected(&self) -> u64 {
        self.listing.rejected
    }
}

struct Cached {
    modified: Option<SystemTime>,
    archive: Shared,
    used: u64,
}

#[derive(Default)]
pub struct Archives {
    cache: Mutex<(u64, HashMap<PathBuf, Cached>)>,
    passwords: Mutex<HashMap<PathBuf, (String, Instant)>>,
    nested_dir: Mutex<Option<PathBuf>>,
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

fn code(error: ArchiveError) -> String {
    error.code()
}

/// Borra las carpetas de caché de procesos que ya no existen.
fn clean_stale(base: &Path) {
    let Ok(list) = std::fs::read_dir(base) else { return };
    for entry in list.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let alive = name.parse::<u32>().is_ok_and(|pid| pid == std::process::id() || (cfg!(target_os = "linux") && Path::new("/proc").join(&name).exists()));
        if !alive {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

impl Archives {
    /// Carpeta base para los comprimidos interiores; cada proceso usa su subcarpeta.
    pub fn set_nested_dir(&self, base: PathBuf) {
        clean_stale(&base);
        *self.nested_dir.lock().unwrap() = Some(base.join(std::process::id().to_string()));
    }

    fn nested_dir(&self) -> PathBuf {
        let mut guard = self.nested_dir.lock().unwrap();
        guard.get_or_insert_with(|| std::env::temp_dir().join("duxcommander-nested").join(std::process::id().to_string())).clone()
    }

    /// Borra la caché de comprimidos interiores de este proceso.
    pub fn clear_nested(&self) {
        let _ = std::fs::remove_dir_all(self.nested_dir());
    }

    pub fn remember_password(&self, file: &Path, password: String) {
        self.passwords.lock().unwrap().insert(file.to_path_buf(), (password, Instant::now()));
    }

    /// Contraseñas conocidas que no han caducado, para una búsqueda dentro de comprimidos.
    pub fn passwords(&self) -> HashMap<PathBuf, String> {
        let mut map = self.passwords.lock().unwrap();
        map.retain(|_, (_, used)| used.elapsed() < PASSWORD_TTL);
        map.iter().map(|(k, (p, _))| (k.clone(), p.clone())).collect()
    }

    /// Contraseña conocida del fichero; usarla alarga su vida.
    pub fn password(&self, file: &Path) -> Option<String> {
        let mut map = self.passwords.lock().unwrap();
        match map.get_mut(file) {
            Some((password, used)) if used.elapsed() < PASSWORD_TTL => {
                *used = Instant::now();
                Some(password.clone())
            }
            Some(_) => {
                map.remove(file);
                None
            }
            None => None,
        }
    }

    /// Olvida el índice guardado del fichero, tras cambiarlo.
    pub fn forget(&self, file: &Path) {
        self.cache.lock().unwrap().1.remove(file);
    }

    #[cfg(test)]
    pub fn open(&self, file: &Path) -> Result<Shared, String> {
        self.open_with(file, file, false, None)
    }

    fn open_with(&self, file: &Path, shown: &Path, nested: bool, given: Option<&str>) -> Result<Shared, String> {
        let modified = std::fs::metadata(file).and_then(|m| m.modified()).ok();
        {
            let mut guard = self.cache.lock().unwrap();
            let (clock, map) = &mut *guard;
            *clock += 1;
            if let Some(hit) = map.get_mut(file)
                && hit.modified == modified
            {
                hit.used = *clock;
                return Ok(hit.archive.clone());
            }
        }
        let index = |password: Option<String>| dux_sandbox::call(&Request::Index { path: file.to_path_buf(), password }, &AtomicBool::new(false), &mut |_| {});
        let known = self.password(file);
        let reply = match (index(known.clone()), given.filter(|p| !p.is_empty())) {
            (Err(ArchiveError::NeedPassword | ArchiveError::BadPassword), Some(given)) if known.as_deref() != Some(given) => {
                let reply = index(Some(given.to_owned())).map_err(code)?;
                self.remember_password(file, given.to_owned());
                reply
            }
            (reply, _) => reply.map_err(code)?,
        };
        let Reply::Index(listing) = reply else {
            return Err(code(ArchiveError::Crashed));
        };
        let shared = Arc::new(Opened::new(file.to_path_buf(), shown.to_path_buf(), nested, listing));
        let mut guard = self.cache.lock().unwrap();
        let (clock, map) = &mut *guard;
        if map.len() >= MAX_CACHED
            && let Some(oldest) = map.iter().min_by_key(|(_, c)| c.used).map(|(k, _)| k.clone())
        {
            map.remove(&oldest);
        }
        map.insert(file.to_path_buf(), Cached { modified, archive: shared.clone(), used: *clock });
        Ok(shared)
    }

    /// Copia en la caché el comprimido interior `inner` de `outer`, si no estaba ya.
    fn extract_nested(&self, outer: &Opened, inner: &str) -> Result<PathBuf, String> {
        let entry = outer.entry(inner).ok_or("not_in_archive")?;
        if entry.size > MAX_NESTED_BYTES {
            return Err(code(ArchiveError::LimitExceeded("entry_size")));
        }
        let modified = std::fs::metadata(&outer.file).and_then(|m| m.modified()).ok();
        let mut hasher = std::hash::DefaultHasher::new();
        std::hash::Hash::hash(&(&outer.file, modified, inner), &mut hasher);
        let key = std::hash::Hasher::finish(&hasher);
        let dir = self.nested_dir();
        crate::dirs::create_private_dir(&dir).map_err(|e| code(e.into()))?;
        let target = dir.join(format!("{key:016x}-{}", entry.name));
        if target.is_file() {
            return Ok(target);
        }
        let part = dir.join(format!("{key:016x}.part"));
        let _ = std::fs::remove_file(&part);
        let request = Request::ExtractOne { path: outer.file.clone(), password: self.password(&outer.file), inner: inner.to_owned(), out: part.clone() };
        dux_sandbox::call(&request, &AtomicBool::new(false), &mut |_| {}).map_err(code)?;
        std::fs::rename(&part, &target).map_err(|e| code(e.into()))?;
        Ok(target)
    }

    /// Resuelve una ruta virtual en (comprimido abierto, ruta interna), entrando en los
    /// comprimidos interiores que encuentre por el camino. `password` se usa en el primero
    /// que la pida.
    pub fn resolve(&self, path: &Path, password: Option<&str>) -> Result<(Shared, String), String> {
        let (file, inner) = split_virtual(path).ok_or("not_found")?;
        let mut current = self.open_with(&file, &file, false, password)?;
        let mut rest: Vec<String> = inner.split('/').filter(|c| !c.is_empty()).map(str::to_owned).collect();
        let mut depth = 0;
        'outer: loop {
            for i in 1..=rest.len() {
                let prefix = rest[..i].join("/");
                match current.entry(&prefix) {
                    Some(e) if e.is_dir => continue,
                    Some(e) if !e.is_symlink => {
                        if depth >= MAX_NESTING {
                            return Err("too_deep".to_owned());
                        }
                        let real = self.extract_nested(&current, &prefix)?;
                        let shown = rest[..i].iter().fold(current.shown.clone(), |p, c| p.join(c));
                        current = self.open_with(&real, &shown, true, password)?;
                        rest.drain(..i);
                        depth += 1;
                        continue 'outer;
                    }
                    _ => break 'outer,
                }
            }
            break;
        }
        Ok((current, rest.join("/")))
    }

    /// Extrae entradas (rutas internas; `""` es todo) en una carpeta del disco.
    pub fn extract(&self, archive: &Opened, selection: Vec<String>, dest: PathBuf, options: ExtractOptions, cancel: &AtomicBool, report: &mut dyn FnMut(&Progress)) -> Result<Outcome, ArchiveError> {
        let request = Request::Extract { path: archive.file.clone(), password: options.password.clone().or_else(|| self.password(&archive.file)), selection, dest, options };
        match dux_sandbox::call(&request, cancel, report)? {
            Reply::Outcome(outcome) => Ok(outcome),
            _ => Err(ArchiveError::Crashed),
        }
    }

    /// Escribe una entrada en el fichero nuevo `out`.
    pub fn extract_one(&self, archive: &Opened, inner: &str, out: &Path) -> Result<u64, ArchiveError> {
        let request = Request::ExtractOne { path: archive.file.clone(), password: self.password(&archive.file), inner: inner.to_owned(), out: out.to_path_buf() };
        match dux_sandbox::call(&request, &AtomicBool::new(false), &mut |_| {})? {
            Reply::Bytes(bytes) => Ok(bytes),
            _ => Err(ArchiveError::Crashed),
        }
    }

    /// Comprueba un comprimido entero.
    pub fn test(&self, file: &Path, cancel: &AtomicBool, report: &mut dyn FnMut(&Progress)) -> Result<TestReport, ArchiveError> {
        match dux_sandbox::call(&Request::Test { path: file.to_path_buf(), password: self.password(file) }, cancel, report)? {
            Reply::Test(result) => Ok(result),
            _ => Err(ArchiveError::Crashed),
        }
    }

    /// Cambia el contenido de un comprimido editable y olvida su índice.
    pub fn edit(&self, archive: &Opened, change: Change, cancel: &AtomicBool, report: &mut dyn FnMut(&Progress)) -> Result<Outcome, ArchiveError> {
        if !archive.writable() {
            return Err(ArchiveError::UnsupportedFeature);
        }
        let request = Request::Edit { path: archive.file.clone(), password: self.password(&archive.file), change };
        let result = dux_sandbox::call(&request, cancel, report);
        self.forget(&archive.file);
        match result? {
            Reply::Outcome(outcome) => Ok(outcome),
            _ => Err(ArchiveError::Crashed),
        }
    }
}

pub fn join_inner(inner_dir: &str, name: &str) -> String {
    if inner_dir.is_empty() { name.to_owned() } else { format!("{inner_dir}/{name}") }
}

pub fn extract_options(conflict: dux_archive::Conflict, password: Option<String>) -> ExtractOptions {
    ExtractOptions { conflict, password, ..ExtractOptions::default() }
}

/// Opciones de creación; `volume_mib` parte el resultado en volúmenes de ese tamaño en MiB.
pub fn create_options(format: &str, password: Option<String>, level: Option<u32>, volume_mib: Option<u64>) -> Result<CreateOptions, String> {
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
    options.volume_size = volume_mib.filter(|m| *m > 0).map(|m| m.saturating_mul(1024 * 1024));
    Ok(options)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    fn zip_of(root: &Path, name: &str) -> PathBuf {
        let src = root.join("src");
        std::fs::create_dir_all(src.join("docs")).unwrap();
        std::fs::write(src.join("docs/leeme.txt"), "hola").unwrap();
        std::fs::write(src.join("main.rs"), "fn main() {}").unwrap();
        let zip = root.join(name);
        let options = create_options("zip", None, None, None).unwrap();
        dux_archive::create(&[src], &zip, &options, &AtomicBool::new(false), &mut |_| {}).unwrap();
        zip
    }

    #[test]
    fn una_ruta_dentro_de_un_comprimido_se_parte_en_fichero_y_ruta_interna() {
        let tmp = tempfile::tempdir().unwrap();
        let zip = zip_of(tmp.path(), "a.zip");

        assert_eq!(split_virtual(&zip), Some((zip.clone(), String::new())));
        assert_eq!(split_virtual(&zip.join("src").join("docs")), Some((zip.clone(), "src/docs".to_owned())));
        assert_eq!(split_virtual(tmp.path()), None);
        assert_eq!(split_virtual(&tmp.path().join("no/existe")), None);

        let archives = Archives::default();
        let shared = archives.open(&zip).unwrap();
        assert!(Arc::ptr_eq(&shared, &archives.open(&zip).unwrap()));
        let root = shared.list("").unwrap();
        assert_eq!(root.len(), 1);
        assert!(root[0].is_dir_like() && root[0].display == "src");
        let mut names: Vec<_> = shared.list("src").unwrap().into_iter().map(|e| (e.display, e.size, e.readonly)).collect();
        names.sort();
        assert_eq!(names, [("docs".to_owned(), 0, false), ("main.rs".to_owned(), 12, false)]);
        assert_eq!(shared.list("no-esta").err().as_deref(), Some("not_in_archive"));
        assert_eq!(shared.list("src/main.rs").err().as_deref(), Some("not_a_directory"));
        assert!(shared.writable());
    }

    #[test]
    fn un_fichero_que_no_es_comprimido_da_un_codigo_y_un_formato_desconocido_se_rechaza() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("nota.txt");
        std::fs::write(&file, "texto").unwrap();
        assert_eq!(Archives::default().open(&file).err(), Some("unsupported_format".to_owned()));
        assert!(create_options("rar", None, None, None).is_err());
        assert_eq!(create_options("zip", None, None, Some(2)).unwrap().volume_size, Some(2 * 1024 * 1024));
        assert_eq!(join_inner("", "a"), "a");
        assert_eq!(join_inner("x/y", "a"), "x/y/a");
    }

    #[test]
    fn un_comprimido_dentro_de_otro_se_abre_como_carpeta_y_es_de_solo_lectura() {
        let tmp = tempfile::tempdir().unwrap();
        let inner = zip_of(tmp.path(), "dentro.zip");
        let outer_src = tmp.path().join("fuera");
        std::fs::create_dir(&outer_src).unwrap();
        std::fs::rename(&inner, outer_src.join("dentro.zip")).unwrap();
        let outer = tmp.path().join("fuera.zip");
        dux_archive::create(&[outer_src], &outer, &create_options("zip", None, None, None).unwrap(), &AtomicBool::new(false), &mut |_| {}).unwrap();

        let archives = Archives::default();
        archives.set_nested_dir(tmp.path().join("cache"));
        let (shared, rest) = archives.resolve(&outer.join("fuera/dentro.zip/src/docs"), None).unwrap();
        assert_eq!(rest, "src/docs");
        assert!(shared.nested && !shared.writable());
        assert_eq!(shared.shown, outer.join("fuera/dentro.zip"));
        assert_eq!(shared.list("src/docs").unwrap()[0].display, "leeme.txt");
        assert!(shared.list("src").unwrap().iter().all(|e| e.readonly));
        let out = tmp.path().join("leeme.txt");
        assert_eq!(archives.extract_one(&shared, "src/docs/leeme.txt", &out).unwrap(), 4);
        assert_eq!(archives.edit(&shared, Change::MakeDir("x".into()), &AtomicBool::new(false), &mut |_| {}), Err(ArchiveError::UnsupportedFeature));

        let (top, rest) = archives.resolve(&outer.join("fuera"), None).unwrap();
        assert!(!top.nested && rest == "fuera");
        let text = tmp.path().join("t.zip");
        let src = tmp.path().join("solo");
        std::fs::create_dir(&src).unwrap();
        std::fs::write(src.join("nota.zip"), "no es un zip").unwrap();
        dux_archive::create(&[src], &text, &create_options("zip", None, None, None).unwrap(), &AtomicBool::new(false), &mut |_| {}).unwrap();
        assert_eq!(archives.resolve(&text.join("solo/nota.zip"), None).err().as_deref(), Some("unsupported_format"));
        archives.clear_nested();
        assert!(!tmp.path().join("cache").join(std::process::id().to_string()).exists());
    }

    #[test]
    fn editar_cambia_el_comprimido_y_renueva_el_indice() {
        let tmp = tempfile::tempdir().unwrap();
        let zip = zip_of(tmp.path(), "a.zip");
        let archives = Archives::default();
        let before = archives.open(&zip).unwrap();
        let outcome = archives.edit(&before, Change::MakeDir("src/nueva".into()), &AtomicBool::new(false), &mut |_| {}).unwrap();
        assert_eq!(outcome.dirs, 1);
        let after = archives.open(&zip).unwrap();
        assert!(!Arc::ptr_eq(&before, &after));
        assert!(after.list("src").unwrap().iter().any(|e| e.display == "nueva"));
        let report = archives.test(&zip, &AtomicBool::new(false), &mut |_| {}).unwrap();
        assert_eq!(report.files, 2);
    }

    #[test]
    fn las_contrasenas_caducan_si_no_se_usan() {
        let archives = Archives::default();
        let file = Path::new("/x/a.zip");
        archives.remember_password(file, "clave".into());
        assert_eq!(archives.password(file).as_deref(), Some("clave"));
        archives.passwords.lock().unwrap().get_mut(file).unwrap().1 = Instant::now() - PASSWORD_TTL - Duration::from_secs(1);
        assert_eq!(archives.passwords().len(), 0);
        archives.remember_password(file, "clave".into());
        archives.passwords.lock().unwrap().get_mut(file).unwrap().1 = Instant::now() - PASSWORD_TTL - Duration::from_secs(1);
        assert_eq!(archives.password(file), None);
    }

    #[test]
    fn el_panel_navega_por_el_comprimido_con_rutas_como_las_del_disco() {
        use crate::listing::{self, ListOptions, Listings, SortKeyDto};
        let tmp = tempfile::tempdir().unwrap();
        let zip = zip_of(tmp.path(), "a.zip");

        let opts = ListOptions { sort: SortKeyDto::Name, descending: false, dirs_first: true, show_hidden: true, branch: false };
        let (listings, archives) = (Listings::default(), Archives::default());
        let root = listing::open_archive(&listings, &archives, &zip, opts, None).unwrap();
        assert!(root.archive && root.archive_writable);
        assert_eq!((root.path.as_str(), root.total), (zip.to_string_lossy().as_ref(), 1));
        assert_eq!(root.parent.as_deref(), Some(tmp.path().to_string_lossy().as_ref()));

        let (child, is_dir) = listing::child_path(&listings.get(root.id).unwrap(), 0).unwrap();
        assert!(is_dir && child == zip.join("src"));
        let docs = listing::open_archive(&listings, &archives, &child.join("docs"), opts, None).unwrap();
        assert_eq!((docs.total, docs.files), (1, 1));
        assert_eq!(docs.parent.as_deref(), Some(child.to_string_lossy().as_ref()));
        let inside = listings.get(docs.id).unwrap();
        let dir = inside.archive.as_ref().unwrap();
        assert_eq!(dir.inner, "src/docs");

        let out = tmp.path().join("out");
        std::fs::create_dir(&out).unwrap();
        let ok = archives
            .extract(&dir.archive, vec!["src/docs/leeme.txt".into()], out.clone(), extract_options(dux_archive::Conflict::Skip, None), &AtomicBool::new(false), &mut |_| {})
            .unwrap();
        assert_eq!(ok.files, 1);
        assert_eq!(std::fs::read_to_string(out.join("leeme.txt")).unwrap(), "hola");
        assert!(listing::open_archive(&listings, &archives, &tmp.path().join("nada.zip"), opts, None).is_err());
    }
}
