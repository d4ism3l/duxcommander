//! Comparación de dos carpetas: la base de «Comparar directorios» y de «Sincronizar directorios».
//!
//! Recorre los dos árboles sin seguir enlaces y clasifica cada ruta relativa. Si una carpeta no
//! se puede leer en uno de los lados, su subárbol entero se deja fuera y se anota el error: darla
//! por vacía haría que un espejo borrase en el otro lado lo que sí existe.
//!
//! Cada lado es un proveedor `dux_vfs::Vfs`, así que se puede comparar una carpeta local con una
//! remota. `compare_dirs` es el caso de dos carpetas del disco.

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use dux_vfs::{LocalVfs, Vfs, VfsError};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::fsutil::{BLOCK, check, read_full};
use crate::{ItemError, Progress, ToolError};

const MAX_DEPTH: usize = 255;
const DST_SHIFT: Duration = Duration::from_secs(3600);
/// Tope por defecto de un fichero cuyo contenido hay que traer de un proveedor remoto.
pub const REMOTE_CONTENT_LIMIT: u64 = 64 * 1024 * 1024;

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
    /// Si algún proveedor no distingue mayúsculas, los nombres se emparejan sin distinguirlas
    /// aunque `case_insensitive_names` sea `false`. Ponerlo a `false` fuerza lo que diga
    /// `case_insensitive_names`.
    #[serde(default = "default_true")]
    pub case_from_providers: bool,
    /// Tamaño máximo de un fichero que se compara leyendo su contenido. `None` es el valor
    /// automático: sin límite si no hay que traer nada de un proveedor remoto y
    /// `REMOTE_CONTENT_LIMIT` si hay que hacerlo. Un valor explícito limita cualquier lectura.
    /// Por encima del límite el elemento se clasifica por tamaño y fecha y lleva
    /// `content_skipped`. Dos sumas dadas por los proveedores se comparan siempre.
    #[serde(default)]
    pub max_content_size: Option<u64>,
}

fn default_true() -> bool {
    true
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
            case_from_providers: true,
            max_content_size: None,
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
    /// Se pidió comparar por contenido pero el fichero supera `max_content_size`: la clase sale
    /// solo de tamaño y fecha.
    #[serde(default)]
    pub content_skipped: bool,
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

fn to_time(ms: i64) -> Option<SystemTime> {
    let span = Duration::from_millis(ms.unsigned_abs());
    if ms >= 0 {
        UNIX_EPOCH.checked_add(span)
    } else {
        UNIX_EPOCH.checked_sub(span)
    }
}

fn list_dir(
    vfs: &dyn Vfs,
    dir: &Path,
    ignore_hidden: bool,
) -> Result<BTreeMap<OsString, Listed>, VfsError> {
    let mut out = BTreeMap::new();
    for entry in vfs.list(dir)? {
        if ignore_hidden && entry.hidden {
            continue;
        }
        let kind = match entry.kind {
            dux_core::EntryKind::File => EntryKind::File,
            dux_core::EntryKind::Dir => EntryKind::Dir,
            dux_core::EntryKind::Symlink => EntryKind::Symlink,
            dux_core::EntryKind::Other => EntryKind::Other,
        };
        out.insert(
            entry.name.clone(),
            Listed {
                name: entry.name,
                kind,
                size: if kind == EntryKind::File {
                    entry.size
                } else {
                    0
                },
                modified: entry.modified_ms.and_then(to_time),
            },
        );
    }
    Ok(out)
}

type Listing = BTreeMap<OsString, Listed>;

/// Reglas de fecha ya resueltas con lo que garantizan los dos proveedores.
#[derive(Clone, Copy)]
struct TimeRule {
    tolerance: Duration,
    ignore_dst_hour: bool,
}

impl TimeRule {
    /// `None` si las fechas son la misma dentro de la tolerancia o falta alguna.
    fn newer_side(&self, left: Option<SystemTime>, right: Option<SystemTime>) -> Option<Class> {
        let (left, right) = (left?, right?);
        let (diff, class) = match left.duration_since(right) {
            Ok(d) => (d, Class::LeftNewer),
            Err(e) => (e.duration(), Class::RightNewer),
        };
        let same = diff <= self.tolerance
            || (self.ignore_dst_hour && diff.abs_diff(DST_SHIFT) <= self.tolerance);
        (!same).then_some(class)
    }
}

/// Tolerancia efectiva: la mayor entre la del usuario y la resolución de fechas de los dos
/// proveedores. Una resolución de un milisegundo o menos no añade nada.
fn effective_tolerance(opts: &CompareOptions, left: &dyn Vfs, right: &dyn Vfs) -> Duration {
    let resolution = left
        .capabilities()
        .mtime_resolution_ms
        .max(right.capabilities().mtime_resolution_ms);
    let resolution = if resolution <= 1 { 0 } else { resolution };
    Duration::from_secs(opts.time_tolerance_secs).max(Duration::from_millis(resolution))
}

struct Walker<'a> {
    left: &'a dyn Vfs,
    right: &'a dyn Vfs,
    left_root: &'a Path,
    right_root: &'a Path,
    opts: &'a CompareOptions,
    fold_case: bool,
    time: TimeRule,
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

    fn list(&mut self, left_side: bool, rel: Option<&Path>) -> Result<Option<Listing>, ()> {
        let Some(rel) = rel else { return Ok(None) };
        let (vfs, root) = if left_side {
            (self.left, self.left_root)
        } else {
            (self.right, self.right_root)
        };
        let dir = root.join(rel);
        match list_dir(vfs, &dir, self.opts.ignore_hidden) {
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
            content_skipped: false,
        });
        self.state.files_done += 1;
        Ok(())
    }

    fn classify(&mut self, left: &SideInfo, right: &SideInfo) -> Class {
        if left.kind != right.kind {
            return Class::TypeMismatch;
        }
        let newer = self.time.newer_side(left.modified, right.modified);
        if left.kind == EntryKind::Symlink {
            let targets = (
                self.left.read_link(&self.left_root.join(&left.rel)),
                self.right.read_link(&self.right_root.join(&right.rel)),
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

    /// Recorre una pareja de carpetas. `listed` trae los listados ya hechos (las raíces); si
    /// falta, se listan aquí y un fallo en cualquiera de los dos lados deja fuera el subárbol.
    fn walk(
        &mut self,
        dirs: Dirs<'_>,
        listed: Option<(Listing, Listing)>,
    ) -> Result<(), ToolError> {
        check(self.cancel)?;
        let (mut left, mut right) = match listed {
            Some(pair) => pair,
            None => {
                let (Ok(left), Ok(right)) =
                    (self.list(true, dirs.left), self.list(false, dirs.right))
                else {
                    return Ok(());
                };
                (left.unwrap_or_default(), right.unwrap_or_default())
            }
        };

        let mut pairs: Vec<(Option<Listed>, Option<Listed>)> = Vec::new();
        let mut unmatched = Vec::new();
        while let Some((name, l)) = left.pop_first() {
            match right.remove(&name) {
                Some(r) => pairs.push((Some(l), Some(r))),
                None => unmatched.push(l),
            }
        }
        let mut folded: HashMap<String, Vec<OsString>> = HashMap::new();
        if self.fold_case {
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
                self.walk(
                    Dirs {
                        left: left_rel.as_deref(),
                        right: right_rel.as_deref(),
                        key: &key,
                        depth: dirs.depth + 1,
                    },
                    None,
                )?;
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
            let newer = self.time.newer_side(left.modified, right.modified);
            let size = left.size;
            let before = self.state.bytes_done;
            let (state, progress) = (&mut self.state, &mut *self.progress);
            let pair = ContentPair {
                left: self.left,
                right: self.right,
                a: &a,
                b: &b,
                size,
                limit: self.opts.max_content_size,
            };
            let outcome = pair.equal(self.cancel, &mut |n| {
                state.bytes_done += n;
                progress(state);
            });
            let class = match outcome {
                Ok(Some(true)) => Class::Equal,
                Ok(Some(false)) => newer.unwrap_or(Class::Different),
                Ok(None) => {
                    self.result.items[index].content_skipped = true;
                    self.state.bytes_total = self.state.bytes_total.saturating_sub(size);
                    self.state.files_done += 1;
                    (self.progress)(&self.state);
                    continue;
                }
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

/// Dos ficheros del mismo tamaño cuyo contenido hay que comparar.
struct ContentPair<'a> {
    left: &'a dyn Vfs,
    right: &'a dyn Vfs,
    a: &'a Path,
    b: &'a Path,
    size: u64,
    limit: Option<u64>,
}

impl ContentPair<'_> {
    /// `Some(iguales)`, o `None` si el fichero supera el límite y no se ha leído. Primero se
    /// piden las sumas a los proveedores; si solo uno la da, la otra se calcula leyendo ese
    /// lado; sin ninguna, se leen los dos por bloques.
    fn equal(
        &self,
        cancel: &AtomicBool,
        on_bytes: &mut dyn FnMut(u64),
    ) -> Result<Option<bool>, ToolError> {
        let sums = (
            provider_sum(self.left, self.a),
            provider_sum(self.right, self.b),
        );
        if let (Some(x), Some(y)) = &sums {
            return Ok(Some(x == y));
        }
        let (left_remote, right_remote) = (
            self.left.capabilities().remote,
            self.right.capabilities().remote,
        );
        let reads_remote = match &sums {
            (Some(_), None) => right_remote,
            (None, Some(_)) => left_remote,
            _ => left_remote || right_remote,
        };
        let limit = self.limit.unwrap_or(if reads_remote {
            REMOTE_CONTENT_LIMIT
        } else {
            u64::MAX
        });
        if self.size > limit {
            return Ok(None);
        }
        let equal = match sums {
            (Some(sum), None) => read_sum(self.right, self.b, cancel, on_bytes)? == sum,
            (None, Some(sum)) => read_sum(self.left, self.a, cancel, on_bytes)? == sum,
            _ => {
                let mut ra = self.left.open_read(self.a, 0)?;
                let mut rb = self.right.open_read(self.b, 0)?;
                readers_equal(&mut *ra, &mut *rb, cancel, on_bytes)?
            }
        };
        Ok(Some(equal))
    }
}

/// Suma SHA-256 que da el propio proveedor, normalizada. Una respuesta que no tenga la forma
/// de una suma se descarta: viene de fuera y no es de fiar.
fn provider_sum(vfs: &dyn Vfs, path: &Path) -> Option<String> {
    let sum = vfs.hash(path, "sha256").ok().flatten()?;
    let sum = sum.trim().to_ascii_lowercase();
    (sum.len() == 64 && sum.bytes().all(|b| b.is_ascii_hexdigit())).then_some(sum)
}

fn read_sum(
    vfs: &dyn Vfs,
    path: &Path,
    cancel: &AtomicBool,
    on_bytes: &mut dyn FnMut(u64),
) -> Result<String, ToolError> {
    let mut reader = vfs.open_read(path, 0)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; BLOCK];
    loop {
        check(cancel)?;
        let n = read_full(&mut *reader, &mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        on_bytes(n as u64);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

fn readers_equal(
    a: &mut (impl Read + ?Sized),
    b: &mut (impl Read + ?Sized),
    cancel: &AtomicBool,
    on_bytes: &mut dyn FnMut(u64),
) -> Result<bool, ToolError> {
    let (mut ba, mut bb) = (vec![0u8; BLOCK], vec![0u8; BLOCK]);
    loop {
        check(cancel)?;
        let (na, nb) = (read_full(a, &mut ba)?, read_full(b, &mut bb)?);
        if na != nb || ba[..na] != bb[..nb] {
            return Ok(false);
        }
        if na == 0 {
            return Ok(true);
        }
        on_bytes(na as u64);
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
    readers_equal(&mut fa, &mut fb, cancel, on_bytes)
}

/// Compara dos carpetas, cada una en su proveedor. Un fallo al listar cualquiera de las dos
/// raíces aborta con su error; un fallo en una subcarpeta deja fuera ese subárbol y se anota en
/// `errors`. La tolerancia de fecha es la mayor entre la pedida y la resolución de fechas de los
/// proveedores, y los nombres se emparejan sin distinguir mayúsculas si alguno no las distingue
/// (salvo `case_from_providers = false`). Durante el recorrido `files_done` cuenta elementos
/// clasificados; al comparar contenido, ficheros y bytes.
pub fn compare_vfs(
    left: &dyn Vfs,
    left_root: &Path,
    right: &dyn Vfs,
    right_root: &Path,
    opts: &CompareOptions,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(&Progress),
) -> Result<CompareResult, ToolError> {
    let roots = (
        list_dir(left, left_root, opts.ignore_hidden)?,
        list_dir(right, right_root, opts.ignore_hidden)?,
    );
    let fold_case = opts.case_insensitive_names
        || (opts.case_from_providers
            && !(left.capabilities().case_sensitive && right.capabilities().case_sensitive));
    let mut walker = Walker {
        left,
        right,
        left_root,
        right_root,
        opts,
        fold_case,
        time: TimeRule {
            tolerance: effective_tolerance(opts, left, right),
            ignore_dst_hour: opts.ignore_dst_hour,
        },
        masks: Masks::new(opts.include_mask.as_deref(), fold_case),
        cancel,
        progress,
        state: Progress::default(),
        result: CompareResult::default(),
        pending: Vec::new(),
    };
    walker.walk(
        Dirs {
            left: Some(Path::new("")),
            right: Some(Path::new("")),
            key: "",
            depth: 0,
        },
        Some(roots),
    )?;
    walker.compare_contents()?;
    walker.result.items.sort_by(|a, b| a.rel.cmp(&b.rel));
    Ok(walker.result)
}

/// Compara dos carpetas del disco. Las dos raíces deben existir y ser carpetas; es lo único que
/// hace fallar la llamada, junto con la cancelación y el tope de elementos. Las mayúsculas se
/// tratan solo como diga `case_insensitive_names`.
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
    let local = CompareOptions {
        case_from_providers: false,
        ..opts.clone()
    };
    compare_vfs(&LocalVfs, left, &LocalVfs, right, &local, cancel, progress)
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod vfs_tests;
