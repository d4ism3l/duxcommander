//! Listados de directorio servidos por páginas. El listado completo vive en Rust; la interfaz
//! pide solo las filas visibles y se refiere a las entradas por (id de listado, índice), de modo
//! que un nombre que no sea UTF-8 válido nunca tiene que viajar de ida y vuelta.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use dux_core::{Entry, EntryKind, SortKey, SortSpec, category_for_ext, sort_entries};
use dux_core::Category;
use dux_vfs::{LocalVfs, Vfs, VfsError};
use serde::{Deserialize, Serialize};

pub const MAX_PAGE: usize = 2000;

pub struct Listing {
    pub dir: PathBuf,
    pub entries: Vec<Entry>,
    /// Presente cuando el listado es una carpeta de dentro de un comprimido.
    pub archive: Option<ArchiveDir>,
    /// Carpeta de un servidor: `dir` es la ruta virtual y `inner` la del servidor.
    pub remote: Option<RemoteDir>,
    /// Comentarios de `descript.ion` (carpetas locales), con el nombre en minúsculas como clave.
    pub comments: Option<std::sync::Arc<std::collections::HashMap<String, String>>>,
}

#[derive(Clone)]
pub struct RemoteDir {
    pub conn: std::sync::Arc<crate::remote::RemoteConn>,
    pub inner: PathBuf,
}

impl Listing {
    /// `true` si `dir` y las rutas de sus entradas son del disco local.
    pub fn is_local(&self) -> bool {
        self.archive.is_none() && self.remote.is_none()
    }

    /// Error para las órdenes que solo trabajan en el disco local.
    pub fn require_local(&self) -> Result<(), String> {
        match (&self.archive, &self.remote) {
            (Some(_), _) => Err("read_only_archive".to_owned()),
            (_, Some(_)) => Err("remote_unsupported".to_owned()),
            _ => Ok(()),
        }
    }
}

#[derive(Clone)]
pub struct ArchiveDir {
    /// Fichero real del comprimido (la copia en caché si está dentro de otro).
    pub file: PathBuf,
    pub inner: String,
    pub archive: crate::archive::Shared,
}

#[derive(Default)]
pub struct Listings {
    next: AtomicU64,
    map: Mutex<HashMap<u64, Arc<Listing>>>,
}

impl Listings {
    pub fn insert(&self, listing: Listing) -> u64 {
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        self.map.lock().unwrap().insert(id, Arc::new(listing));
        id
    }

    pub fn get(&self, id: u64) -> Result<Arc<Listing>, String> {
        self.map.lock().unwrap().get(&id).cloned().ok_or_else(|| "listing_gone".to_owned())
    }

    pub fn remove(&self, id: u64) {
        self.map.lock().unwrap().remove(&id);
    }
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortKeyDto {
    Name,
    Ext,
    Size,
    Date,
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct ListOptions {
    pub sort: SortKeyDto,
    pub descending: bool,
    pub dirs_first: bool,
    pub show_hidden: bool,
    /// Vista de rama: todos los ficheros de las subcarpetas en una sola lista.
    #[serde(default)]
    pub branch: bool,
}

impl ListOptions {
    fn spec(self) -> SortSpec {
        let key = match self.sort {
            SortKeyDto::Name => SortKey::Name,
            SortKeyDto::Ext => SortKey::Ext,
            SortKeyDto::Size => SortKey::Size,
            SortKeyDto::Date => SortKey::Date,
        };
        SortSpec { key, descending: self.descending, dirs_first: self.dirs_first }
    }
}

#[derive(Debug, Serialize)]
pub struct ListingInfo {
    pub id: u64,
    pub path: String,
    pub parent: Option<String>,
    pub total: usize,
    pub dirs: usize,
    pub files: usize,
    pub bytes: u64,
    /// Entradas que siguen marcadas tras releer la carpeta (ver `Carry`).
    pub selected: Vec<u32>,
    pub cursor: Option<u32>,
    pub archive: bool,
    /// Dentro de un comprimido que se puede editar (ZIP, 7z o TAR que no está dentro de otro).
    pub archive_writable: bool,
    /// Entradas del comprimido descartadas por peligrosas (rutas que escapan, etc.).
    pub rejected: u64,
    pub branch: bool,
    pub remote: bool,
}

/// Lo que se quiere conservar al releer una carpeta: las entradas marcadas y la del cursor
/// del listado anterior, que se buscan por nombre en el nuevo.
#[derive(Debug, Clone, Deserialize)]
pub struct Carry {
    pub id: u64,
    pub selected: Vec<u32>,
    pub cursor: Option<u32>,
}

#[derive(Debug, Serialize)]
pub struct EntryDto {
    pub name: String,
    pub ext: String,
    pub kind: &'static str,
    pub dir: bool,
    pub hidden: bool,
    pub readonly: bool,
    pub size: u64,
    pub mtime: Option<i64>,
    pub cat: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
}

impl From<&Entry> for EntryDto {
    fn from(e: &Entry) -> Self {
        let dir = e.is_dir_like();
        let cat = if dir { Category::Folder } else { category_for_ext(&e.ext().to_lowercase()) };
        EntryDto {
            name: e.stem().to_owned(),
            ext: e.ext().to_owned(),
            kind: match e.kind {
                EntryKind::File => "file",
                EntryKind::Dir => "dir",
                EntryKind::Symlink => "symlink",
                EntryKind::Other => "other",
            },
            dir,
            hidden: e.hidden,
            readonly: e.readonly,
            size: e.size,
            mtime: e.modified_ms,
            cat: cat.as_str(),
            comment: None,
        }
    }
}

pub fn open(listings: &Listings, dir: &Path, opts: ListOptions) -> Result<ListingInfo, VfsError> {
    let vfs = LocalVfs;
    let dir = vfs.resolve_dir(dir)?;
    let entries = if opts.branch { branch_entries(&vfs, &dir, opts.show_hidden)? } else { vfs.list(&dir)? };
    Ok(publish(listings, dir, entries, opts, None, 0))
}

/// Listado con solo las rutas `paths` que están en la carpeta de la primera (las demás se cuentan
/// en `skipped`), para usarlas como origen de copiar o mover: ficheros soltados desde otra aplicación.
/// Incluye los ocultos aunque el panel no los muestre.
pub fn open_dropped(listings: &Listings, paths: &[PathBuf], opts: ListOptions) -> Result<DroppedInfo, String> {
    let first = paths.iter().find(|p| p.is_absolute() && p.parent().is_some()).ok_or("nothing_selected")?;
    let parent = first.parent().ok_or("nothing_selected")?.to_path_buf();
    let names: std::collections::HashSet<&std::ffi::OsStr> = paths.iter().filter(|p| p.parent() == Some(parent.as_path())).filter_map(|p| p.file_name()).collect();
    let skipped = paths.len() - names.len();
    let vfs = LocalVfs;
    let dir = vfs.resolve_dir(&parent).map_err(|e| e.code())?;
    let entries: Vec<Entry> = vfs.list(&dir).map_err(|e| e.code())?.into_iter().filter(|e| names.contains(e.name.as_os_str())).collect();
    if entries.is_empty() {
        return Err("not_found".to_owned());
    }
    let opts = ListOptions { show_hidden: true, branch: false, ..opts };
    let info = publish(listings, dir, entries, opts, None, 0);
    let indices = (0..info.total as u32).collect();
    Ok(DroppedInfo { info, indices, skipped })
}

#[derive(Debug, Serialize)]
pub struct DroppedInfo {
    pub info: ListingInfo,
    pub indices: Vec<u32>,
    pub skipped: usize,
}

/// Abre una carpeta de un servidor conectado (`sftp://usuario@host/ruta`).
pub fn open_remote(listings: &Listings, remotes: &crate::remote::Remotes, path: &str, opts: ListOptions) -> Result<ListingInfo, String> {
    let (authority, inner) = crate::remote::split_remote(path).ok_or("not_found")?;
    let conn = remotes.get(&authority)?;
    let inner = conn.vfs.resolve_dir(&inner).map_err(|e| e.code())?;
    let mut entries = conn.vfs.list(&inner).map_err(|e| e.code())?;
    let before = entries.len();
    entries.retain(|e| crate::remote::safe_component(&e.name));
    let rejected = (before - entries.len()) as u64;
    let virtual_dir = PathBuf::from(conn.virtual_path(&inner));
    let parent = crate::remote::parent(&inner).map(|p| conn.virtual_path(&p));
    let mut info = publish_with(listings, virtual_dir, entries, ListOptions { branch: false, ..opts }, None, Some(RemoteDir { conn, inner }), rejected);
    info.parent = parent;
    Ok(info)
}

/// Tope de ficheros de una vista de rama, para no agotar la memoria en un disco entero.
pub const BRANCH_LIMIT: usize = 500_000;

/// Ficheros de `root` y de todas sus subcarpetas. Cada entrada lleva como nombre su ruta relativa
/// a `root`, así que `child_path` y las operaciones siguen funcionando. Los enlaces a carpetas no
/// se siguen (evita ciclos) y las subcarpetas ilegibles se saltan.
fn branch_entries(vfs: &LocalVfs, root: &Path, show_hidden: bool) -> Result<Vec<Entry>, VfsError> {
    let mut out = Vec::new();
    let mut stack = vec![PathBuf::new()];
    while let Some(rel) = stack.pop() {
        let list = match vfs.list(&root.join(&rel)) {
            Ok(list) => list,
            Err(e) if rel.as_os_str().is_empty() => return Err(e),
            Err(_) => continue,
        };
        for mut e in list {
            if e.hidden && !show_hidden {
                continue;
            }
            let child = rel.join(&e.name);
            if e.kind == EntryKind::Dir {
                stack.push(child);
                continue;
            }
            if e.is_dir_like() {
                continue;
            }
            e.display = child.to_string_lossy().into_owned();
            e.name = child.into_os_string();
            out.push(e);
            if out.len() >= BRANCH_LIMIT {
                return Ok(out);
            }
        }
    }
    Ok(out)
}

/// Abre una carpeta de dentro de un comprimido como si fuera una carpeta del disco.
/// `password` se usa con el primer comprimido del camino que la pida.
pub fn open_archive(listings: &Listings, archives: &crate::archive::Archives, path: &Path, opts: ListOptions, password: Option<&str>) -> Result<ListingInfo, String> {
    let (shared, inner) = archives.resolve(path, password)?;
    let entries = shared.list(&inner)?;
    let rejected = shared.rejected();
    let virtual_dir = inner.split('/').filter(|c| !c.is_empty()).fold(shared.shown.clone(), |p, c| p.join(c));
    let file = shared.file.clone();
    Ok(publish(listings, virtual_dir, entries, ListOptions { branch: false, ..opts }, Some(ArchiveDir { file, inner, archive: shared }), rejected))
}

fn publish(listings: &Listings, dir: PathBuf, entries: Vec<Entry>, opts: ListOptions, archive: Option<ArchiveDir>, rejected: u64) -> ListingInfo {
    publish_with(listings, dir, entries, opts, archive, None, rejected)
}

fn publish_with(listings: &Listings, dir: PathBuf, mut entries: Vec<Entry>, opts: ListOptions, archive: Option<ArchiveDir>, remote: Option<RemoteDir>, rejected: u64) -> ListingInfo {
    if !opts.show_hidden {
        entries.retain(|e| !e.hidden);
    }
    sort_entries(&mut entries, opts.spec());

    let dirs = entries.iter().filter(|e| e.is_dir_like()).count();
    let bytes = entries.iter().map(|e| e.size).sum();
    let info = ListingInfo {
        id: 0,
        path: dir.to_string_lossy().into_owned(),
        parent: dir.parent().map(|p| p.to_string_lossy().into_owned()),
        total: entries.len(),
        dirs,
        files: entries.len() - dirs,
        bytes,
        selected: Vec::new(),
        cursor: None,
        archive: archive.is_some(),
        archive_writable: archive.as_ref().is_some_and(|a| a.archive.writable()),
        rejected,
        branch: opts.branch,
        remote: remote.is_some(),
    };
    let comments = if archive.is_none() && remote.is_none() { load_comments(&dir) } else { None };
    let id = listings.insert(Listing { dir, entries, archive, remote, comments });
    ListingInfo { id, ..info }
}

/// Comentarios del `descript.ion` de `dir`; un fichero ilegible o demasiado grande se ignora.
pub fn load_comments(dir: &Path) -> Option<std::sync::Arc<std::collections::HashMap<String, String>>> {
    let map = dux_core::descript::load(dir).ok().flatten()?.to_map();
    (!map.is_empty()).then(|| std::sync::Arc::new(map))
}

pub fn page(listing: &Listing, offset: usize, limit: usize) -> Vec<EntryDto> {
    let limit = limit.min(MAX_PAGE);
    listing
        .entries
        .iter()
        .skip(offset)
        .take(limit)
        .map(|e| EntryDto { comment: listing.comments.as_ref().and_then(|c| c.get(&e.display.to_lowercase()).cloned()), ..EntryDto::from(e) })
        .collect()
}

/// Dónde tiene que estar el texto de la búsqueda rápida dentro del nombre.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchMode {
    #[default]
    Start,
    Contains,
    End,
}

/// Forma de comparar en la búsqueda rápida: sin acentos ni otras marcas y en minúsculas.
pub fn fold(text: &str) -> String {
    use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};
    text.nfd().filter(|c| !is_combining_mark(*c)).collect::<String>().to_lowercase()
}

fn name_matches(name: &str, needle: &str, mode: MatchMode) -> bool {
    let name = fold(name);
    match mode {
        MatchMode::Start => name.starts_with(needle),
        MatchMode::Contains => name.contains(needle),
        MatchMode::End => name.ends_with(needle),
    }
}

/// Primera entrada cuyo nombre casa con `text` según `mode` (sin distinguir mayúsculas ni acentos),
/// buscando desde `start` y dando la vuelta.
pub fn find_match(listing: &Listing, text: &str, mode: MatchMode, start: usize) -> Option<usize> {
    let needle = fold(text);
    let n = listing.entries.len();
    if n == 0 || needle.is_empty() {
        return None;
    }
    (0..n).map(|i| (start + i) % n).find(|&i| name_matches(&listing.entries[i].display, &needle, mode))
}

/// Datos de un listado filtrado; el resto (ruta, tipo) es el del listado del que sale.
#[derive(Debug, Serialize)]
pub struct FilteredInfo {
    pub id: u64,
    pub total: usize,
    pub dirs: usize,
    pub files: usize,
    pub bytes: u64,
    pub selected: Vec<u32>,
    pub cursor: Option<u32>,
}

/// Publica un listado nuevo con las entradas de `base` que casan con `text` (todas si está
/// vacío), en el mismo orden, y lleva a él las marcas y el cursor de `carry` por nombre.
pub fn filter(listings: &Listings, base: &Listing, text: &str, mode: MatchMode, carry: Option<(&Listing, &Carry)>) -> FilteredInfo {
    let needle = fold(text);
    let entries: Vec<Entry> = base.entries.iter().filter(|e| needle.is_empty() || name_matches(&e.display, &needle, mode)).cloned().collect();
    let dirs = entries.iter().filter(|e| e.is_dir_like()).count();
    let bytes = entries.iter().map(|e| e.size).sum();
    let total = entries.len();
    let listing = Listing { dir: base.dir.clone(), entries, archive: base.archive.clone(), remote: base.remote.clone(), comments: base.comments.clone() };
    let (selected, cursor) = carry.map(|(old, data)| carry_over(old, &listing, data)).unwrap_or_default();
    let id = listings.insert(listing);
    FilteredInfo { id, total, dirs, files: total - dirs, bytes, selected, cursor }
}

/// Traslada marcas y cursor de un listado a otro de la misma carpeta, por nombre.
pub fn carry_over(old: &Listing, new: &Listing, carry: &Carry) -> (Vec<u32>, Option<u32>) {
    let by_name: HashMap<&std::ffi::OsStr, u32> =
        new.entries.iter().enumerate().map(|(i, e)| (e.name.as_os_str(), i as u32)).collect();
    let find = |i: u32| old.entries.get(i as usize).and_then(|e| by_name.get(e.name.as_os_str()).copied());
    let mut selected: Vec<u32> = carry.selected.iter().filter_map(|&i| find(i)).collect();
    selected.sort_unstable();
    (selected, carry.cursor.and_then(find))
}

/// Índices de las entradas cuyo nombre cumple la máscara (`*.txt;*.md`).
pub fn match_mask(listing: &Listing, mask: &str, include_dirs: bool) -> Result<Vec<u32>, String> {
    let mask = dux_core::glob::Mask::parse(mask).ok_or("invalid_mask")?;
    Ok(listing
        .entries
        .iter()
        .enumerate()
        .filter(|(_, e)| (include_dirs || !e.is_dir_like()) && mask.matches(&e.display))
        .map(|(i, _)| i as u32)
        .collect())
}

/// Tope del fichero de selección que se lee.
pub const SELECTION_FILE_MAX: u64 = 4 * 1024 * 1024;

/// Escribe en `path` los nombres de las entradas `indices`, uno por línea (UTF-8). Los nombres
/// con salto de línea no caben en el formato y se omiten. Sin `overwrite` no pisa un fichero que
/// ya exista. Devuelve cuántos nombres escribió.
pub fn save_selection(listing: &Listing, indices: &[u32], path: &Path, overwrite: bool) -> Result<usize, String> {
    if !path.is_absolute() {
        return Err("path_not_absolute".into());
    }
    if !overwrite && path.symlink_metadata().is_ok() {
        return Err("selfile_exists".into());
    }
    if path.is_dir() {
        return Err("type_mismatch".into());
    }
    let names: Vec<&str> = indices
        .iter()
        .filter_map(|&i| listing.entries.get(i as usize))
        .map(|e| e.display.as_str())
        .filter(|n| !n.contains(['\n', '\r']))
        .collect();
    if names.is_empty() {
        return Err("nothing_selected".into());
    }
    let mut text = names.join("\n");
    text.push('\n');
    let name = path.file_name().ok_or("path_not_absolute")?.to_string_lossy();
    let tmp = path.with_file_name(format!(".{name}.duxtmp-{}", std::process::id()));
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .and_then(|mut f| std::io::Write::write_all(&mut f, text.as_bytes()).and_then(|_| f.sync_all()))
        .and_then(|_| std::fs::rename(&tmp, path));
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(VfsError::from(e).code());
    }
    Ok(names.len())
}

/// Índices de las entradas cuyo nombre aparece en el fichero `path` (un nombre o una ruta por
/// línea; de una ruta cuenta el último componente).
pub fn load_selection(listing: &Listing, path: &Path) -> Result<Vec<u32>, String> {
    use std::io::Read;
    let file = std::fs::File::open(path).map_err(|e| VfsError::from(e).code())?;
    if file.metadata().map_err(|e| VfsError::from(e).code())?.len() > SELECTION_FILE_MAX {
        return Err("selfile_too_big".into());
    }
    let mut bytes = Vec::new();
    file.take(SELECTION_FILE_MAX + 1).read_to_end(&mut bytes).map_err(|e| VfsError::from(e).code())?;
    let text = String::from_utf8_lossy(&bytes);
    let wanted: std::collections::HashSet<&str> = text
        .lines()
        .map(|l| l.trim_end_matches('\r'))
        .map(|l| l.rsplit(['/', '\\']).next().unwrap_or(l))
        .filter(|l| !l.is_empty())
        .collect();
    Ok(listing.entries.iter().enumerate().filter(|(_, e)| wanted.contains(e.display.as_str())).map(|(i, _)| i as u32).collect())
}

pub fn index_of(listing: &Listing, name: &str) -> Option<usize> {
    listing.entries.iter().position(|e| e.display == name)
}

/// Ruta de la entrada `index`: del disco, virtual dentro de un comprimido o virtual de un
/// servidor (`sftp://…`), según el listado.
pub fn child_path(listing: &Listing, index: usize) -> Result<(PathBuf, bool), String> {
    let e = listing.entries.get(index).ok_or_else(|| "index_out_of_range".to_owned())?;
    if let Some(remote) = &listing.remote {
        let inner = crate::remote::join(&remote.inner, &e.name);
        return Ok((PathBuf::from(remote.conn.virtual_path(&inner)), e.is_dir_like()));
    }
    Ok((listing.dir.join(&e.name), e.is_dir_like()))
}

/// Pone (o, con `None` o texto vacío, quita) el mismo comentario a las entradas `indices` en el
/// `descript.ion` de la carpeta. Devuelve cuántas entradas se han cambiado.
pub fn set_comments(listing: &Listing, indices: &[u32], comment: Option<&str>) -> Result<usize, String> {
    listing.require_local()?;
    let code = |e: dux_core::descript::DescriptError| e.code();
    let mut d = dux_core::descript::load(&listing.dir).map_err(code)?.unwrap_or_default();
    for &i in indices {
        let e = listing.entries.get(i as usize).ok_or("index_out_of_range")?;
        let name = e.name.to_str().ok_or("comment_bad_name")?;
        d.set(name, comment).map_err(code)?;
    }
    dux_core::descript::save(&listing.dir, &d).map_err(code)?;
    Ok(indices.len())
}

/// Ruta en el servidor de la entrada `index` de un listado remoto, con su nombre.
pub fn remote_child(listing: &Listing, index: usize) -> Result<(PathBuf, String), String> {
    let remote = listing.remote.as_ref().ok_or("not_remote")?;
    let e = listing.entries.get(index).ok_or_else(|| "index_out_of_range".to_owned())?;
    Ok((crate::remote::join(&remote.inner, &e.name), e.name.to_string_lossy().into_owned()))
}

#[derive(Debug, Default, Serialize, PartialEq)]
pub struct SelectionSummary {
    pub bytes: u64,
    pub files: usize,
    pub dirs: usize,
}

pub fn summarize(listing: &Listing, indices: &[u32]) -> SelectionSummary {
    let mut out = SelectionSummary::default();
    for e in indices.iter().filter_map(|&i| listing.entries.get(i as usize)) {
        out.bytes += e.size;
        if e.is_dir_like() { out.dirs += 1 } else { out.files += 1 }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const OPTS: ListOptions =
        ListOptions { sort: SortKeyDto::Name, descending: false, dirs_first: true, show_hidden: false, branch: false };

    #[test]
    fn los_ficheros_soltados_forman_un_listado_con_solo_ellos_y_los_ocultos_incluidos() {
        let tmp = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        for n in ["a b#1.txt", ".oculto", "c.md", "queda.txt"] {
            fs::write(tmp.path().join(n), b"x").unwrap();
        }
        fs::write(other.path().join("lejos.txt"), b"x").unwrap();
        let listings = Listings::default();
        let paths = [tmp.path().join("a b#1.txt"), tmp.path().join(".oculto"), other.path().join("lejos.txt"), tmp.path().join("no-existe")];
        let dropped = open_dropped(&listings, &paths, OPTS).unwrap();
        let listing = listings.get(dropped.info.id).unwrap();
        let names: Vec<&str> = listing.entries.iter().map(|e| e.display.as_str()).collect();
        assert_eq!(names, [".oculto", "a b#1.txt"]);
        assert_eq!(dropped.indices, [0, 1]);
        assert_eq!(dropped.skipped, 1);
        assert_eq!(open_dropped(&listings, &[PathBuf::from("relativa.txt")], OPTS).unwrap_err(), "nothing_selected");
    }

    #[test]
    fn guardar_y_cargar_la_seleccion_en_un_fichero() {
        let tmp = tempfile::tempdir().unwrap();
        for n in ["a.txt", "b.txt", "c.md"] {
            fs::write(tmp.path().join(n), b"x").unwrap();
        }
        let listings = Listings::default();
        let info = open(&listings, tmp.path(), OPTS).unwrap();
        let l = listings.get(info.id).unwrap();
        let out = tmp.path().join("sel.lst");
        assert_eq!(save_selection(&l, &[0, 2, 99], &out, false), Ok(2));
        assert_eq!(fs::read_to_string(&out).unwrap(), "a.txt\nc.md\n");
        assert_eq!(save_selection(&l, &[1], &out, false), Err("selfile_exists".into()));
        assert_eq!(save_selection(&l, &[1], &out, true), Ok(1));
        assert_eq!(save_selection(&l, &[], &out, true), Err("nothing_selected".into()));
        assert_eq!(save_selection(&l, &[1], Path::new("rel.txt"), true), Err("path_not_absolute".into()));

        fs::write(&out, "c.md\r\n/otra/carpeta/a.txt\nno-existe\n\n").unwrap();
        assert_eq!(load_selection(&l, &out), Ok(vec![0, 2]));
        let names: Vec<_> = fs::read_dir(tmp.path()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert!(!names.iter().any(|n| n.contains("duxtmp")), "no quedan temporales: {names:?}");
    }

    #[test]
    fn comentarios_de_descript_ion_en_el_listado() {
        let tmp = tempfile::tempdir().unwrap();
        for n in ["a.txt", "B.txt", "c.md"] {
            fs::write(tmp.path().join(n), b"x").unwrap();
        }
        fs::write(tmp.path().join("descript.ion"), b"b.TXT Segundo\r\n").unwrap();
        let listings = Listings::default();
        let l = listings.get(open(&listings, tmp.path(), OPTS).unwrap().id).unwrap();
        let comment = |l: &Listing, name: &str| page(l, 0, 100).into_iter().find(|e| format!("{}.{}", e.name, e.ext) == name).and_then(|e| e.comment);
        assert_eq!(comment(&l, "B.txt").as_deref(), Some("Segundo"), "sin distinguir mayúsculas");
        assert_eq!(comment(&l, "a.txt"), None);

        let a = l.entries.iter().position(|e| e.display == "a.txt").unwrap() as u32;
        let c = l.entries.iter().position(|e| e.display == "c.md").unwrap() as u32;
        assert_eq!(set_comments(&l, &[a, c], Some("Dos\nlíneas")), Ok(2));
        let l2 = listings.get(open(&listings, tmp.path(), OPTS).unwrap().id).unwrap();
        assert_eq!(comment(&l2, "c.md").as_deref(), Some("Dos\nlíneas"));
        let filtered = filter(&listings, &l2, "c.", MatchMode::Start, None);
        assert_eq!(page(&listings.get(filtered.id).unwrap(), 0, 10)[0].comment.as_deref(), Some("Dos\nlíneas"), "el filtro conserva los comentarios");

        let b = l2.entries.iter().position(|e| e.display == "B.txt").unwrap() as u32;
        let (a, c) = (l2.entries.iter().position(|e| e.display == "a.txt").unwrap() as u32, l2.entries.iter().position(|e| e.display == "c.md").unwrap() as u32);
        assert_eq!(set_comments(&l2, &[a, b, c], None), Ok(3));
        assert!(!tmp.path().join("descript.ion").exists(), "sin comentarios se borra el fichero");
    }

    #[test]
    fn abre_ordena_pagina_y_busca() {
        let tmp = tempfile::tempdir().unwrap();
        for n in ["b.txt", "a.txt", ".oculto", "Camino.md"] {
            fs::write(tmp.path().join(n), b"12345").unwrap();
        }
        fs::create_dir(tmp.path().join("zeta")).unwrap();

        let listings = Listings::default();
        let info = open(&listings, tmp.path(), OPTS).unwrap();
        assert_eq!((info.total, info.dirs, info.files, info.bytes), (4, 1, 3, 15));

        let l = listings.get(info.id).unwrap();
        let rows = page(&l, 0, 10);
        let shown: Vec<_> = rows.iter().map(|r| format!("{}.{}", r.name, r.ext)).collect();
        assert_eq!(shown, ["zeta.", "a.txt", "b.txt", "Camino.md"]);
        assert_eq!(rows[0].cat, "folder");
        assert_eq!(rows[3].cat, "text");

        assert_eq!(page(&l, 2, 1).len(), 1);
        assert_eq!(find_match(&l, "cam", MatchMode::Start, 0), Some(3));
        assert_eq!(find_match(&l, "a", MatchMode::Start, 2), Some(1));
        assert_eq!(find_match(&l, "nada", MatchMode::Start, 0), None);
        assert_eq!(find_match(&l, "MINO", MatchMode::Contains, 0), Some(3));
        assert_eq!(find_match(&l, ".txt", MatchMode::End, 0), Some(1));
        assert_eq!(find_match(&l, "cam", MatchMode::End, 0), None);
        assert_eq!(fold("Música ÁRBOL Ñandú"), "musica arbol nandu");
        assert_eq!(find_match(&l, "cámi", MatchMode::Start, 0), Some(3), "los acentos no cuentan");

        let txt = filter(&listings, &l, ".TXT", MatchMode::End, Some((&l, &Carry { id: info.id, selected: vec![2, 3], cursor: Some(2) })));
        assert_eq!((txt.total, txt.files, txt.dirs, txt.bytes), (2, 2, 0, 10));
        assert_eq!((txt.selected.clone(), txt.cursor), (vec![1], Some(1)), "b.txt sigue marcado y con el cursor");
        let narrowed = listings.get(txt.id).unwrap();
        let names: Vec<_> = narrowed.entries.iter().map(|e| e.display.as_str()).collect();
        assert_eq!(names, ["a.txt", "b.txt"]);
        let all = filter(&listings, &l, "", MatchMode::Start, Some((&narrowed, &Carry { id: txt.id, selected: vec![1], cursor: Some(0) })));
        assert_eq!((all.total, all.selected, all.cursor), (4, vec![2], Some(1)), "al quitar el filtro vuelven todas y las marcas siguen");
        assert_eq!(index_of(&l, "b.txt"), Some(2));
        assert_eq!(summarize(&l, &[0, 1, 2, 99]), SelectionSummary { bytes: 10, files: 2, dirs: 1 });

        let (p, is_dir) = child_path(&l, 0).unwrap();
        assert!(is_dir && p.ends_with("zeta"));
        assert!(child_path(&l, 50).is_err());

        listings.remove(info.id);
        assert!(listings.get(info.id).is_err());
    }

    #[test]
    fn al_releer_se_conservan_marcas_y_cursor_por_nombre_y_la_mascara_marca_ficheros() {
        let tmp = tempfile::tempdir().unwrap();
        for n in ["a.txt", "b.txt", "c.md"] {
            fs::write(tmp.path().join(n), b"").unwrap();
        }
        fs::create_dir(tmp.path().join("dir.txt")).unwrap();
        let listings = Listings::default();
        let first = open(&listings, tmp.path(), OPTS).unwrap();
        let old = listings.get(first.id).unwrap();
        assert_eq!(match_mask(&old, "*.txt", false).unwrap(), vec![1, 2]);
        assert_eq!(match_mask(&old, "*.txt", true).unwrap(), vec![0, 1, 2]);
        assert_eq!(match_mask(&old, " ; ", false), Err("invalid_mask".to_owned()));

        fs::remove_file(tmp.path().join("a.txt")).unwrap();
        fs::write(tmp.path().join("0-nuevo.txt"), b"").unwrap();
        let second = open(&listings, tmp.path(), OPTS).unwrap();
        let new = listings.get(second.id).unwrap();
        let carry = Carry { id: first.id, selected: vec![1, 2, 3], cursor: Some(3) };
        assert_eq!(carry_over(&old, &new, &carry), (vec![2, 3], Some(3)));
    }

    #[test]
    fn los_ocultos_aparecen_solo_si_se_piden() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join(".oculto"), b"").unwrap();
        let listings = Listings::default();
        assert_eq!(open(&listings, tmp.path(), OPTS).unwrap().total, 0);
        let all = ListOptions { show_hidden: true, ..OPTS };
        assert_eq!(open(&listings, tmp.path(), all).unwrap().total, 1);
    }

    #[test]
    fn la_pagina_tiene_un_tope() {
        let tmp = tempfile::tempdir().unwrap();
        let listings = Listings::default();
        let info = open(&listings, tmp.path(), OPTS).unwrap();
        let l = listings.get(info.id).unwrap();
        assert!(page(&l, 0, usize::MAX).is_empty());
    }

    /// Medición de F0: `cargo test -p duxcommander --release -- --ignored --nocapture cien_mil`
    #[test]
    #[ignore]
    fn cien_mil_entradas() {
        let tmp = tempfile::tempdir().unwrap();
        for i in 0..100_000 {
            fs::write(tmp.path().join(format!("fichero_{i:06}.txt")), b"").unwrap();
        }
        let listings = Listings::default();
        let t0 = std::time::Instant::now();
        let info = open(&listings, tmp.path(), OPTS).unwrap();
        let opened = t0.elapsed();
        let l = listings.get(info.id).unwrap();
        let t1 = std::time::Instant::now();
        let rows = page(&l, 99_800, 200);
        let paged = t1.elapsed();
        let t2 = std::time::Instant::now();
        let found = find_match(&l, "fichero_099999", MatchMode::Start, 0);
        let searched = t2.elapsed();
        println!("abrir+ordenar 100000: {opened:?}; pagina de 200: {paged:?}; busqueda por prefijo: {searched:?}");
        assert_eq!((info.total, rows.len(), found), (100_000, 200, Some(99_999)));
    }

    #[test]
    fn vista_de_rama_lista_los_ficheros_de_las_subcarpetas() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::create_dir_all(root.join("a/b")).unwrap();
        fs::create_dir(root.join(".oculta")).unwrap();
        fs::write(root.join("raiz.txt"), b"1").unwrap();
        fs::write(root.join("a/uno.rs"), b"22").unwrap();
        fs::write(root.join("a/b/dos.md"), b"333").unwrap();
        fs::write(root.join(".oculta/x.txt"), b"4").unwrap();
        let listings = Listings::default();
        let info = open(&listings, root, ListOptions { branch: true, ..OPTS }).unwrap();
        assert!(info.branch);
        assert_eq!(info.total, 3);
        assert_eq!(info.dirs, 0);
        assert_eq!(info.bytes, 6);
        let listing = listings.get(info.id).unwrap();
        let sep = std::path::MAIN_SEPARATOR;
        let names: Vec<_> = listing.entries.iter().map(|e| e.display.clone()).collect();
        assert!(names.contains(&format!("a{sep}b{sep}dos.md")));
        let i = names.iter().position(|n| n == &format!("a{sep}uno.rs")).unwrap();
        let (path, is_dir) = child_path(&listing, i).unwrap();
        assert!(!is_dir);
        assert_eq!(fs::read(path).unwrap(), b"22");
        assert_eq!(EntryDto::from(&listing.entries[i]).ext, "rs");
    }
}
