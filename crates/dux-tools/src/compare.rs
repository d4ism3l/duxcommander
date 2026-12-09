//! Comparación de dos carpetas: la base de «Comparar directorios» y de «Sincronizar directorios».
//!
//! Recorre los dos árboles sin seguir enlaces y clasifica cada ruta relativa. Si una carpeta no
//! se puede leer en uno de los lados, su subárbol entero se deja fuera y se anota el error: darla
//! por vacía haría que un espejo borrase en el otro lado lo que sí existe.

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use crate::fsutil::{BLOCK, check, read_full};
use crate::{ItemError, Progress, ToolError};

const MAX_DEPTH: usize = 255;
const DST_SHIFT: Duration = Duration::from_secs(3600);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompareMethod {
    /// Tamaño y fecha de modificación.
    SizeAndTime,
    /// Byte a byte cuando el tamaño coincide; la fecha solo decide cuál es más nuevo.
    Content,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompareOptions {
    pub recursive: bool,
    /// Máscaras de nombre de fichero con `*` y `?`, separadas por `;`. Con máscara no se listan
    /// las carpetas que solo están en un lado, aunque sí se recorren.
    pub include_mask: Option<String>,
    pub ignore_hidden: bool,
    pub method: CompareMethod,
    /// Dos fechas que difieren como mucho en esto son la misma (FAT guarda de 2 en 2 segundos).
    pub time_tolerance_secs: u64,
    /// Una diferencia de una hora exacta (más la tolerancia) cuenta como la misma fecha.
    pub ignore_dst_hour: bool,
    /// Empareja `Foto.JPG` con `foto.jpg` y aplica las máscaras sin distinguir mayúsculas.
    pub case_insensitive_names: bool,
    /// Tope de elementos del resultado; al superarlo se devuelve `too_many_entries`.
    pub max_entries: usize,
}

impl Default for CompareOptions {
    fn default() -> Self {
        Self {
            recursive: true,
            include_mask: None,
            ignore_hidden: false,
            method: CompareMethod::SizeAndTime,
            time_tolerance_secs: 2,
            ignore_dst_hour: false,
            case_insensitive_names: cfg!(any(windows, target_os = "macos")),
            max_entries: 1_000_000,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    File,
    Dir,
    Symlink,
    Other,
}

/// Lo que hay en uno de los lados para una ruta relativa.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SideInfo {
    /// Ruta relativa real en ese lado (puede diferir en mayúsculas de la del otro).
    pub rel: PathBuf,
    pub kind: EntryKind,
    pub size: u64,
    pub modified: Option<SystemTime>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Class {
    LeftOnly,
    RightOnly,
    Equal,
    LeftNewer,
    RightNewer,
    /// Misma fecha pero distinto tamaño o contenido: no se puede decidir cuál vale.
    Different,
    /// Fichero frente a carpeta, o frente a enlace.
    TypeMismatch,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompareItem {
    /// Ruta relativa con `/`, para mostrar y ordenar.
    pub rel: String,
    pub left: Option<SideInfo>,
    pub right: Option<SideInfo>,
    pub class: Class,
}

/// Elementos ordenados por ruta, de modo que una carpeta va antes que su contenido. Las carpetas
/// presentes en los dos lados no generan elemento propio.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CompareResult {
    pub items: Vec<CompareItem>,
    /// Carpetas o ficheros que no se pudieron leer.
    pub errors: Vec<ItemError>,
}

/// Coincidencia con `*` (cualquier tramo) y `?` (un carácter), sin retroceso exponencial.
pub fn wildcard_match(pattern: &str, name: &str, case_insensitive: bool) -> bool {
    let fold = |s: &str| -> Vec<char> {
        if case_insensitive {
            s.to_lowercase().chars().collect()
        } else {
            s.chars().collect()
        }
    };
    matches_chars(&fold(pattern), &fold(name))
}

fn matches_chars(pattern: &[char], name: &[char]) -> bool {
    let (mut p, mut n) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        if p < pattern.len() && (pattern[p] == '?' || pattern[p] == name[n]) {
            p += 1;
            n += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some((p, n));
            p += 1;
        } else if let Some((sp, sn)) = star {
            p = sp + 1;
            n = sn + 1;
            star = Some((sp, sn + 1));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|&c| c == '*')
}

struct Masks {
    patterns: Vec<Vec<char>>,
    case_insensitive: bool,
}

impl Masks {
    /// `*.*` equivale a `*`, como en Total Commander: también acepta nombres sin punto.
    fn new(spec: Option<&str>, case_insensitive: bool) -> Self {
        let patterns = spec
            .unwrap_or("")
            .split(';')
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(|m| if m == "*.*" { "*" } else { m })
            .map(|m| {
                if case_insensitive {
                    m.to_lowercase().chars().collect()
                } else {
                    m.chars().collect()
                }
            })
            .collect();
        Self {
            patterns,
            case_insensitive,
        }
    }

    fn active(&self) -> bool {
        !self.patterns.is_empty()
    }

    fn accepts(&self, name: &str) -> bool {
        if !self.active() {
            return true;
        }
        let name: Vec<char> = if self.case_insensitive {
            name.to_lowercase().chars().collect()
        } else {
            name.chars().collect()
        };
        self.patterns.iter().any(|p| matches_chars(p, &name))
    }
}

struct Listed {
    name: OsString,
    kind: EntryKind,
    size: u64,
    modified: Option<SystemTime>,
}

#[cfg(windows)]
fn has_hidden_attribute(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    meta.file_attributes() & 0x2 != 0
}

#[cfg(not(windows))]
fn has_hidden_attribute(_meta: &fs::Metadata) -> bool {
    false
}

fn list_dir(dir: &Path, ignore_hidden: bool) -> std::io::Result<BTreeMap<OsString, Listed>> {
    let mut out = BTreeMap::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let meta = fs::symlink_metadata(entry.path())?;
        let name = entry.file_name();
        if ignore_hidden && (name.to_string_lossy().starts_with('.') || has_hidden_attribute(&meta))
        {
            continue;
        }
        let file_type = meta.file_type();
        let kind = if file_type.is_symlink() {
            EntryKind::Symlink
        } else if file_type.is_dir() {
            EntryKind::Dir
        } else if file_type.is_file() {
            EntryKind::File
        } else {
            EntryKind::Other
        };
        out.insert(
            name.clone(),
            Listed {
                name,
                kind,
                size: if kind == EntryKind::File {
                    meta.len()
                } else {
                    0
                },
                modified: meta.modified().ok(),
            },
        );
    }
    Ok(out)
}

/// `None` si las fechas son la misma dentro de la tolerancia o falta alguna.
fn newer_side(
    left: Option<SystemTime>,
    right: Option<SystemTime>,
    opts: &CompareOptions,
) -> Option<Class> {
    let (left, right) = (left?, right?);
    let (diff, class) = match left.duration_since(right) {
        Ok(d) => (d, Class::LeftNewer),
        Err(e) => (e.duration(), Class::RightNewer),
    };
    let tolerance = Duration::from_secs(opts.time_tolerance_secs);
    let same = diff <= tolerance || (opts.ignore_dst_hour && diff.abs_diff(DST_SHIFT) <= tolerance);
    (!same).then_some(class)
}

struct Walker<'a> {
    left_root: &'a Path,
    right_root: &'a Path,
    opts: &'a CompareOptions,
    masks: Masks,
    cancel: &'a AtomicBool,
    progress: &'a mut dyn FnMut(&Progress),
    state: Progress,
    result: CompareResult,
    /// Parejas de ficheros del mismo tamaño que falta comparar por contenido.
    pending: Vec<usize>,
}

struct Dirs<'a> {
    left: Option<&'a Path>,
    right: Option<&'a Path>,
    key: &'a str,
    depth: usize,
}

impl Walker<'_> {
    fn fail(&mut self, path: &Path, error: &ToolError) {
        self.result.errors.push(ItemError::new(path, error));
    }

    fn list(
        &mut self,
        root: &Path,
        rel: Option<&Path>,
    ) -> Result<Option<BTreeMap<OsString, Listed>>, ()> {
        let Some(rel) = rel else { return Ok(None) };
        let dir = root.join(rel);
        match list_dir(&dir, self.opts.ignore_hidden) {
            Ok(map) => Ok(Some(map)),
            Err(e) => {
                self.fail(&dir, &e.into());
                Err(())
            }
        }
    }

    fn push(
        &mut self,
        rel: String,
        left: Option<SideInfo>,
        right: Option<SideInfo>,
        class: Class,
    ) -> Result<(), ToolError> {
        if self.result.items.len() >= self.opts.max_entries {
            return Err(ToolError::Invalid("too_many_entries"));
        }
        self.result.items.push(CompareItem {
            rel,
            left,
            right,
            class,
        });
        self.state.files_done += 1;
        Ok(())
    }

    fn classify(&mut self, left: &SideInfo, right: &SideInfo) -> Class {
        if left.kind != right.kind {
            return Class::TypeMismatch;
        }
        let newer = newer_side(left.modified, right.modified, self.opts);
        if left.kind == EntryKind::Symlink {
            let targets = (
                fs::read_link(self.left_root.join(&left.rel)),
                fs::read_link(self.right_root.join(&right.rel)),
            );
            return match targets {
                (Ok(a), Ok(b)) if a == b => Class::Equal,
                _ => newer.unwrap_or(Class::Different),
            };
        }
        if left.size != right.size {
            return newer.unwrap_or(Class::Different);
        }
        if self.opts.method == CompareMethod::Content && left.kind == EntryKind::File {
            self.pending.push(self.result.items.len());
            self.state.bytes_total += left.size;
        }
        newer.unwrap_or(Class::Equal)
    }

    fn walk(&mut self, dirs: Dirs<'_>) -> Result<(), ToolError> {
        check(self.cancel)?;
        let (Ok(left), Ok(right)) = (
            self.list(self.left_root, dirs.left),
            self.list(self.right_root, dirs.right),
        ) else {
            return Ok(());
        };
        let (mut left, mut right) = (left.unwrap_or_default(), right.unwrap_or_default());

        let mut pairs: Vec<(Option<Listed>, Option<Listed>)> = Vec::new();
        let mut unmatched = Vec::new();
        while let Some((name, l)) = left.pop_first() {
            match right.remove(&name) {
                Some(r) => pairs.push((Some(l), Some(r))),
                None => unmatched.push(l),
            }
        }
        let mut folded: HashMap<String, Vec<OsString>> = HashMap::new();
        if self.opts.case_insensitive_names {
            for name in right.keys().rev() {
                folded
                    .entry(name.to_string_lossy().to_lowercase())
                    .or_default()
                    .push(name.clone());
            }
        }
        for l in unmatched {
            let twin = folded
                .get_mut(&l.name.to_string_lossy().to_lowercase())
                .and_then(Vec::pop)
                .and_then(|n| right.remove(&n));
            pairs.push((Some(l), twin));
        }
        pairs.extend(right.into_values().map(|r| (None, Some(r))));

        for (l, r) in pairs {
            let Some(name) = l
                .as_ref()
                .or(r.as_ref())
                .map(|e| e.name.to_string_lossy().into_owned())
            else {
                continue;
            };
            let key = if dirs.key.is_empty() {
                name.clone()
            } else {
                format!("{}/{name}", dirs.key)
            };
            let side = |parent: Option<&Path>, e: &Listed| SideInfo {
                rel: parent.unwrap_or(Path::new("")).join(&e.name),
                kind: e.kind,
                size: e.size,
                modified: e.modified,
            };
            let left_info = l.as_ref().map(|e| side(dirs.left, e));
            let right_info = r.as_ref().map(|e| side(dirs.right, e));
            let is_dir =
                |info: &Option<SideInfo>| info.as_ref().is_some_and(|i| i.kind == EntryKind::Dir);
            let descend = (is_dir(&left_info) || left_info.is_none())
                && (is_dir(&right_info) || right_info.is_none());

            if descend {
                if (left_info.is_none() || right_info.is_none()) && !self.masks.active() {
                    let class = if left_info.is_some() {
                        Class::LeftOnly
                    } else {
                        Class::RightOnly
                    };
                    self.push(key.clone(), left_info.clone(), right_info.clone(), class)?;
                }
                if !self.opts.recursive {
                    continue;
                }
                if dirs.depth >= MAX_DEPTH {
                    let deepest = left_info.as_ref().map(|i| self.left_root.join(&i.rel));
                    let deepest = deepest
                        .or_else(|| right_info.as_ref().map(|i| self.right_root.join(&i.rel)));
                    self.fail(
                        &deepest.unwrap_or_default(),
                        &ToolError::Invalid("too_deep"),
                    );
                    continue;
                }
                let (left_rel, right_rel) = (left_info.map(|i| i.rel), right_info.map(|i| i.rel));
                self.walk(Dirs {
                    left: left_rel.as_deref(),
                    right: right_rel.as_deref(),
                    key: &key,
                    depth: dirs.depth + 1,
                })?;
                continue;
            }

            if !self.masks.accepts(&name) {
                continue;
            }
            let class = match (&left_info, &right_info) {
                (Some(a), Some(b)) => self.classify(a, b),
                (Some(_), None) => Class::LeftOnly,
                _ => Class::RightOnly,
            };
            self.push(key, left_info, right_info, class)?;
        }
        (self.progress)(&self.state);
        Ok(())
    }

    fn compare_contents(&mut self) -> Result<(), ToolError> {
        self.state.files_total = self.pending.len() as u64;
        self.state.files_done = 0;
        (self.progress)(&self.state);
        for index in std::mem::take(&mut self.pending) {
            let item = &self.result.items[index];
            let (Some(left), Some(right)) = (&item.left, &item.right) else {
                continue;
            };
            let (a, b) = (
                self.left_root.join(&left.rel),
                self.right_root.join(&right.rel),
            );
            let newer = newer_side(left.modified, right.modified, self.opts);
            let size = left.size;
            let before = self.state.bytes_done;
            let (state, progress) = (&mut self.state, &mut *self.progress);
            let outcome = files_equal(&a, &b, self.cancel, &mut |n| {
                state.bytes_done += n;
                progress(state);
            });
            let class = match outcome {
                Ok(true) => Class::Equal,
                Ok(false) => newer.unwrap_or(Class::Different),
                Err(ToolError::Cancelled) => return Err(ToolError::Cancelled),
                Err(e) => {
                    self.fail(&a, &e);
                    newer.unwrap_or(Class::Different)
                }
            };
            self.result.items[index].class = class;
            self.state.bytes_done = before + size;
            self.state.files_done += 1;
            (self.progress)(&self.state);
        }
        Ok(())
    }
}

/// Compara dos ficheros byte a byte por bloques. `on_bytes` recibe los bytes leídos de cada uno.
pub fn files_equal(
    a: &Path,
    b: &Path,
    cancel: &AtomicBool,
    on_bytes: &mut dyn FnMut(u64),
) -> Result<bool, ToolError> {
    let (mut fa, mut fb) = (File::open(a)?, File::open(b)?);
    if fa.metadata()?.len() != fb.metadata()?.len() {
        return Ok(false);
    }
    let (mut ba, mut bb) = (vec![0u8; BLOCK], vec![0u8; BLOCK]);
    loop {
        check(cancel)?;
        let (na, nb) = (read_full(&mut fa, &mut ba)?, read_full(&mut fb, &mut bb)?);
        if na != nb || ba[..na] != bb[..nb] {
            return Ok(false);
        }
        if na == 0 {
            return Ok(true);
        }
        on_bytes(na as u64);
    }
}

/// Compara dos carpetas. Las dos raíces deben existir y ser carpetas; es lo único que hace
/// fallar la llamada, junto con la cancelación y el tope de elementos. Durante el recorrido
/// `files_done` cuenta elementos clasificados; al comparar contenido, ficheros y bytes.
pub fn compare_dirs(
    left: &Path,
    right: &Path,
    opts: &CompareOptions,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(&Progress),
) -> Result<CompareResult, ToolError> {
    for root in [left, right] {
        if !fs::metadata(root)?.is_dir() {
            return Err(ToolError::Invalid("not_a_directory"));
        }
        fs::read_dir(root)?;
    }
    let mut walker = Walker {
        left_root: left,
        right_root: right,
        opts,
        masks: Masks::new(opts.include_mask.as_deref(), opts.case_insensitive_names),
        cancel,
        progress,
        state: Progress::default(),
        result: CompareResult::default(),
        pending: Vec::new(),
    };
    walker.walk(Dirs {
        left: Some(Path::new("")),
        right: Some(Path::new("")),
        key: "",
        depth: 0,
    })?;
    walker.compare_contents()?;
    walker.result.items.sort_by(|a, b| a.rel.cmp(&b.rel));
    Ok(walker.result)
}

#[cfg(test)]
mod tests;
