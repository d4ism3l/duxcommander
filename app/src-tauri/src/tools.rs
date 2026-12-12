//! Herramientas de `dux-tools` para la interfaz: renombrado múltiple, comparar y sincronizar
//! carpetas, sumas de verificación y partir/unir.
//!
//! Las entradas llegan como (id de listado, índice) y las rutas se arman aquí. Un plan de
//! sincronización vive en Rust: la interfaz recibe una copia para mostrarla y solo manda de
//! vuelta el identificador del plan, el índice de un elemento y la acción elegida, de modo que
//! nunca decide sobre qué rutas se copia o se borra.

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use dux_ops::{Conflict, Control, Job, Options, Phase, UndoRecord};
use dux_tools::checksum::{self, Algorithm, VerifyStatus};
use dux_tools::codec::{self, Detected, Encoding};
use dux_tools::compare::{self, Class, CompareMethod, CompareOptions, CompareResult, EntryKind, SideInfo};
use dux_tools::rename::{self, CaseMode, Counter, PlanItem, PlanStatus, RenameEntry, RenameRules, SearchReplace, UndoLog};
use dux_tools::split::{self, SplitOptions};
use dux_tools::sync::{self, Action, Side, SyncMode, SyncPlan, SyncTotals};
use dux_tools::{Progress, ToolError};
use serde::{Deserialize, Serialize};
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager, State};

use dux_ssh::transfer::{self, ConflictPolicy, TransferOptions};
use dux_vfs::{LocalVfs, Vfs};

use crate::listing::{self, Listing, Listings};
use crate::ops::{ErrorDto, JobOptions, Jobs, ProgressDto};
use crate::remote::{self, RemoteConn};

const EMIT_EVERY: Duration = Duration::from_millis(80);
/// Tope de elementos de un plan: todos viajan a la interfaz en un mensaje.
const MAX_PLAN_ITEMS: usize = 200_000;
const MAX_STORED_PLANS: usize = 4;
const MAX_SUM_FILES: usize = 100_000;
const MAX_WALK_DEPTH: usize = 64;
const MAX_ERRORS: usize = 200;
const MAX_UTC_OFFSET_MIN: i32 = 18 * 60;

/// Carpeta de un lado de una comparación: del disco o de una conexión remota (SFTP o FTP).
#[derive(Clone)]
pub struct Root {
    pub path: PathBuf,
    pub remote: Option<Arc<RemoteConn>>,
}

impl Root {
    pub fn local(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into(), remote: None }
    }

    fn vfs(&self) -> Arc<dyn Vfs> {
        match &self.remote {
            Some(conn) => conn.vfs.clone(),
            None => Arc::new(LocalVfs),
        }
    }

    fn show(&self, path: &Path) -> String {
        match &self.remote {
            Some(conn) => conn.virtual_path(path),
            None => text(path),
        }
    }

    /// Ruta de `rel` (relativa y ya comprobada con `safe_rel`) dentro de esta raíz.
    fn child(&self, rel: &Path) -> PathBuf {
        match &self.remote {
            None => self.path.join(rel),
            Some(_) => rel.components().fold(self.path.clone(), |dir, c| remote::join(&dir, c.as_os_str())),
        }
    }

    fn of(listing: &Listing) -> Result<Self, String> {
        if let Some(dir) = &listing.remote {
            if dir.conn.is_closed() {
                return Err("connection_lost".to_owned());
            }
            return Ok(Self { path: dir.inner.clone(), remote: Some(dir.conn.clone()) });
        }
        if !listing.is_local() {
            return Err("tools_local_only".to_owned());
        }
        Ok(Self::local(listing.dir.clone()))
    }
}

/// Comparación guardada de la que sale un plan, con las raíces de cada lado.
pub struct StoredPlan {
    pub left: Root,
    pub right: Root,
    pub result: CompareResult,
    pub plan: SyncPlan,
}

#[derive(Clone)]
struct Handle {
    cancel: Arc<AtomicBool>,
    control: Option<Arc<Control>>,
}

#[derive(Default)]
pub struct Tools {
    next: AtomicU64,
    running: Mutex<HashMap<u64, Handle>>,
    /// Registro del último renombrado múltiple, para deshacerlo.
    rename_undo: Mutex<Option<UndoLog>>,
    plans: Mutex<BTreeMap<u64, StoredPlan>>,
}

fn code(e: ToolError) -> String {
    e.code()
}

fn millis(time: Option<SystemTime>) -> Option<i64> {
    time.and_then(|t| t.duration_since(UNIX_EPOCH).ok()).and_then(|d| i64::try_from(d.as_millis()).ok())
}

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Las herramientas trabajan sobre el disco: un listado de dentro de un comprimido no vale.
fn local_listing(listings: &Listings, id: u64) -> Result<Arc<Listing>, String> {
    let listing = listings.get(id)?;
    if !listing.is_local() {
        return Err("tools_local_only".to_owned());
    }
    Ok(listing)
}

// ---------------------------------------------------------------- renombrado múltiple

#[derive(Debug, Clone, Deserialize)]
pub struct RulesDto {
    pub name_template: String,
    pub ext_template: String,
    pub search: String,
    pub replace: String,
    pub regex: bool,
    pub case_sensitive: bool,
    pub counter_start: i64,
    pub counter_step: i64,
    pub counter_digits: u32,
    pub case: CaseMode,
    #[serde(default)]
    pub only_first: bool,
    #[serde(default = "default_true")]
    pub include_ext: bool,
    /// Nombres editados a mano, en el orden de `indices` (como mucho uno por entrada).
    #[serde(default)]
    pub manual_names: Vec<String>,
    /// `Date.getTimezoneOffset()` del navegador: minutos que hay que sumar a la hora local para
    /// obtener UTC (positivo al oeste de Greenwich).
    pub tz_offset_min: i32,
}

fn default_true() -> bool {
    true
}

/// Traduce las reglas de la interfaz. Un desfase horario imposible se ignora.
pub fn rules_from(dto: &RulesDto) -> RenameRules {
    let offset = if dto.tz_offset_min.abs() <= MAX_UTC_OFFSET_MIN { -dto.tz_offset_min * 60 } else { 0 };
    RenameRules {
        name_template: dto.name_template.clone(),
        ext_template: dto.ext_template.clone(),
        counter: Counter { start: dto.counter_start, step: dto.counter_step, digits: dto.counter_digits.clamp(1, 20) },
        search_replace: (!dto.search.is_empty()).then(|| SearchReplace {
            search: dto.search.clone(),
            replace: dto.replace.clone(),
            regex: dto.regex,
            case_sensitive: dto.case_sensitive,
            only_first: dto.only_first,
            include_ext: dto.include_ext,
        }),
        case: dto.case,
        utc_offset_secs: offset,
        manual_names: dto.manual_names.iter().take(1_000_000).cloned().collect(),
        ..RenameRules::default()
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct RenameRowDto {
    pub from: String,
    pub to: String,
    /// `ok`, `unchanged`, `invalid` o `collision`.
    pub status: &'static str,
    /// Motivo de `invalid` (`empty`, `too_long`...) o de `collision` (`batch`, `existing`).
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct RenamePreviewDto {
    pub rows: Vec<RenameRowDto>,
    pub ok: usize,
    pub blocked: usize,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct RenameAppliedDto {
    pub renamed: usize,
    pub skipped: usize,
    pub error: Option<ErrorDto>,
    pub can_undo: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct RenameUndoneDto {
    pub undone: usize,
    pub error: Option<ErrorDto>,
    pub can_undo: bool,
}

impl PartialEq for ErrorDto {
    fn eq(&self, other: &Self) -> bool {
        self.path == other.path && self.code == other.code
    }
}

impl Eq for ErrorDto {}

fn item_error(e: dux_tools::ItemError) -> ErrorDto {
    ErrorDto { path: e.path, code: e.code }
}

fn row_of(item: &PlanItem) -> RenameRowDto {
    let (status, reason) = match item.status {
        PlanStatus::Ok => ("ok", None),
        PlanStatus::Unchanged => ("unchanged", None),
        PlanStatus::Invalid(reason) => ("invalid", serde_json::to_value(reason).ok().and_then(|v| v.as_str().map(str::to_owned))),
        PlanStatus::CollidesInBatch => ("collision", Some("batch".to_owned())),
        PlanStatus::CollidesWithExisting => ("collision", Some("existing".to_owned())),
    };
    let from = item.from.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    RenameRowDto { from, to: item.new_name.clone(), status, reason }
}

fn blocked(status: PlanStatus) -> bool {
    !matches!(status, PlanStatus::Ok | PlanStatus::Unchanged)
}

/// Qué se renombra: entradas de un listado del panel o rutas sueltas (resultados de una búsqueda).
pub enum RenameSource<'a> {
    Listing(&'a Listing, &'a [u32]),
    Paths(&'a [String]),
}

/// Tope de rutas sueltas por renombrado.
const MAX_RENAME_PATHS: usize = 100_000;

fn rename_entries(source: &RenameSource<'_>) -> Result<Vec<RenameEntry>, String> {
    match source {
        RenameSource::Listing(listing, indices) => {
            if indices.is_empty() {
                return Err("nothing_selected".to_owned());
            }
            let mut entries = Vec::with_capacity(indices.len());
            for &index in indices.iter() {
                let (path, _) = listing::child_path(listing, index as usize)?;
                entries.push(RenameEntry::from_path(&path).map_err(code)?);
            }
            Ok(entries)
        }
        RenameSource::Paths(paths) => path_entries(paths),
    }
}

/// Rutas absolutas, sin repetir y sin ninguna dentro de otra de la lista: al renombrar una
/// carpeta, lo de dentro dejaría de estar donde dice el plan.
fn path_entries(paths: &[String]) -> Result<Vec<RenameEntry>, String> {
    if paths.is_empty() {
        return Err("nothing_selected".to_owned());
    }
    if paths.len() > MAX_RENAME_PATHS {
        return Err("rename_too_many".to_owned());
    }
    let list: Vec<PathBuf> = paths.iter().map(PathBuf::from).collect();
    if list.iter().any(|p| !p.is_absolute() || p.file_name().is_none()) {
        return Err("invalid_path".to_owned());
    }
    let set: std::collections::HashSet<&Path> = list.iter().map(PathBuf::as_path).collect();
    if set.len() != list.len() {
        return Err("rename_duplicate".to_owned());
    }
    if list.iter().any(|p| p.ancestors().skip(1).any(|a| set.contains(a))) {
        return Err("rename_nested".to_owned());
    }
    list.iter().map(|p| RenameEntry::from_path(p).map_err(code)).collect()
}

fn rename_plan(source: &RenameSource<'_>, rules: &RulesDto) -> Result<Vec<PlanItem>, String> {
    rename::plan(&rename_entries(source)?, &rules_from(rules)).map_err(code)
}

/// Vista previa: nombre antiguo, nombre nuevo y estado de cada entrada. No toca el disco.
pub fn rename_preview(source: &RenameSource<'_>, rules: &RulesDto) -> Result<RenamePreviewDto, String> {
    let plan = rename_plan(source, rules)?;
    Ok(RenamePreviewDto {
        ok: plan.iter().filter(|i| i.status == PlanStatus::Ok).count(),
        blocked: plan.iter().filter(|i| blocked(i.status)).count(),
        rows: plan.iter().map(row_of).collect(),
    })
}

impl Tools {
    /// Recalcula el plan (la vista previa de la interfaz no se da por buena) y lo ejecuta. Con
    /// alguna colisión o nombre no válido no se renombra nada.
    pub fn rename_apply(&self, source: &RenameSource<'_>, rules: &RulesDto) -> Result<RenameAppliedDto, String> {
        let plan = rename_plan(source, rules)?;
        if plan.iter().any(|i| blocked(i.status)) {
            return Err("rename_blocked".to_owned());
        }
        let result = rename::apply(&plan, &AtomicBool::new(false), &mut |_| {});
        let can_undo = !result.undo.steps.is_empty();
        if can_undo {
            *self.rename_undo.lock().unwrap() = Some(result.undo);
        }
        Ok(RenameAppliedDto { renamed: result.renamed, skipped: result.skipped, error: result.error.map(item_error), can_undo })
    }

    /// Deshace el último renombrado múltiple. Si se queda a medias, lo que falta sigue pendiente.
    pub fn rename_undo(&self) -> Result<RenameUndoneDto, String> {
        let log = self.rename_undo.lock().unwrap().take().ok_or("nothing_to_undo")?;
        let result = rename::undo(&log);
        let can_undo = !result.remaining.steps.is_empty();
        if can_undo {
            *self.rename_undo.lock().unwrap() = Some(result.remaining);
        }
        Ok(RenameUndoneDto { undone: result.undone, error: result.error.map(item_error), can_undo })
    }

    pub fn rename_can_undo(&self) -> bool {
        self.rename_undo.lock().unwrap().is_some()
    }
}

// ---------------------------------------------------------------- comparar carpetas

#[derive(Debug, Clone, Serialize, PartialEq, Eq, Default)]
pub struct MarksDto {
    /// Índices del listado izquierdo que solo están allí, son más nuevos o difieren.
    pub left: Vec<u32>,
    pub right: Vec<u32>,
    pub equal: usize,
    pub errors: usize,
}

/// Compara las carpetas de dos listados (del disco o remotas), sin subcarpetas y por tamaño y
/// fecha, y devuelve qué entradas marcar en cada uno.
pub fn compare_marks(left: &Listing, right: &Listing) -> Result<MarksDto, String> {
    let options = CompareOptions { recursive: false, method: CompareMethod::SizeAndTime, ..CompareOptions::default() };
    let result = compare_roots(&Root::of(left)?, &Root::of(right)?, &options, &AtomicBool::new(false), &mut |_| {}).map_err(code)?;
    let index_of = |listing: &Listing| -> HashMap<std::ffi::OsString, u32> {
        listing.entries.iter().enumerate().map(|(i, e)| (e.name.clone(), i as u32)).collect()
    };
    let (left_index, right_index) = (index_of(left), index_of(right));
    let find = |index: &HashMap<std::ffi::OsString, u32>, side: &Option<SideInfo>| -> Option<u32> {
        side.as_ref().and_then(|s| index.get(s.rel.as_os_str())).copied()
    };
    let mut marks = MarksDto { errors: result.errors.len(), ..MarksDto::default() };
    for item in &result.items {
        let (mark_left, mark_right) = match item.class {
            Class::Equal => {
                marks.equal += 1;
                (false, false)
            }
            Class::LeftOnly | Class::LeftNewer => (true, false),
            Class::RightOnly | Class::RightNewer => (false, true),
            Class::Different | Class::TypeMismatch => (true, true),
        };
        if mark_left {
            marks.left.extend(find(&left_index, &item.left));
        }
        if mark_right {
            marks.right.extend(find(&right_index, &item.right));
        }
    }
    marks.left.sort_unstable();
    marks.right.sort_unstable();
    Ok(marks)
}

/// Único punto por el que se comparan dos raíces: entre carpetas del disco, `compare_dirs`;
/// si algún lado es remoto, `compare_vfs` con el proveedor de cada lado.
fn compare_roots(
    left: &Root,
    right: &Root,
    options: &CompareOptions,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(&Progress),
) -> Result<CompareResult, ToolError> {
    if left.remote.is_none() && right.remote.is_none() {
        return compare::compare_dirs(&left.path, &right.path, options, cancel, progress);
    }
    compare::compare_vfs(&*left.vfs(), &left.path, &*right.vfs(), &right.path, options, cancel, progress)
}

// ---------------------------------------------------------------- sincronizar carpetas

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModeDto {
    LeftToRight,
    RightToLeft,
    Both,
    /// Deja la derecha igual que la izquierda; borra en la derecha.
    MirrorToRight,
    /// Deja la izquierda igual que la derecha; borra en la izquierda.
    MirrorToLeft,
}

impl ModeDto {
    pub fn mode(self) -> SyncMode {
        match self {
            ModeDto::LeftToRight => SyncMode::LeftToRight,
            ModeDto::RightToLeft => SyncMode::RightToLeft,
            ModeDto::Both => SyncMode::Both,
            ModeDto::MirrorToRight => SyncMode::Mirror { source: Side::Left },
            ModeDto::MirrorToLeft => SyncMode::Mirror { source: Side::Right },
        }
    }

    fn of(mode: SyncMode) -> Self {
        match mode {
            SyncMode::LeftToRight => ModeDto::LeftToRight,
            SyncMode::RightToLeft => ModeDto::RightToLeft,
            SyncMode::Both => ModeDto::Both,
            SyncMode::Mirror { source: Side::Left } => ModeDto::MirrorToRight,
            SyncMode::Mirror { source: Side::Right } => ModeDto::MirrorToLeft,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct SyncOptionsDto {
    pub recursive: bool,
    pub by_content: bool,
    pub ignore_hidden: bool,
    pub mask: String,
    pub mode: ModeDto,
}

pub fn compare_options(dto: &SyncOptionsDto) -> CompareOptions {
    CompareOptions {
        recursive: dto.recursive,
        include_mask: Some(dto.mask.trim().to_owned()).filter(|m| !m.is_empty()),
        ignore_hidden: dto.ignore_hidden,
        method: if dto.by_content { CompareMethod::Content } else { CompareMethod::SizeAndTime },
        max_entries: MAX_PLAN_ITEMS,
        ..CompareOptions::default()
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SideDto {
    pub kind: EntryKind,
    pub size: u64,
    pub mtime: Option<i64>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SyncItemDto {
    pub rel: String,
    pub class: Class,
    pub action: Action,
    pub left: Option<SideDto>,
    pub right: Option<SideDto>,
    pub content_skipped: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct PlanDto {
    pub id: u64,
    pub left_root: String,
    pub right_root: String,
    pub mode: ModeDto,
    pub items: Vec<SyncItemDto>,
    pub errors: Vec<ErrorDto>,
    pub totals: SyncTotals,
}

fn side_dto(side: &Option<SideInfo>) -> Option<SideDto> {
    side.as_ref().map(|s| SideDto { kind: s.kind, size: s.size, mtime: millis(s.modified) })
}

pub fn plan_dto(id: u64, stored: &StoredPlan) -> PlanDto {
    let items = stored
        .plan
        .items
        .iter()
        .zip(&stored.result.items)
        .map(|(item, compared)| SyncItemDto {
            rel: item.rel.clone(),
            class: item.class,
            action: item.action,
            left: side_dto(&item.left),
            right: side_dto(&item.right),
            content_skipped: compared.content_skipped,
        })
        .collect();
    PlanDto {
        id,
        left_root: stored.left.show(&stored.left.path),
        right_root: stored.right.show(&stored.right.path),
        mode: ModeDto::of(stored.plan.mode),
        items,
        errors: stored.result.errors.iter().cloned().map(item_error).collect(),
        totals: stored.plan.totals(),
    }
}

fn is_dir_item(item: &compare::CompareItem) -> bool {
    [&item.left, &item.right].into_iter().flatten().all(|s| s.kind == EntryKind::Dir)
}

/// Compara dos carpetas y propone un plan. Sin subcarpetas, las carpetas quedan fuera del plan:
/// su contenido no se ha mirado y no se puede decidir nada sobre ellas.
#[cfg(test)]
pub fn build_plan(
    left: &Path,
    right: &Path,
    options: &SyncOptionsDto,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(&Progress),
) -> Result<StoredPlan, String> {
    build_plan_on(Root::local(left), Root::local(right), options, cancel, progress)
}

/// Igual que `build_plan`, con raíces que pueden ser remotas.
pub fn build_plan_on(
    left: Root,
    right: Root,
    options: &SyncOptionsDto,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(&Progress),
) -> Result<StoredPlan, String> {
    let mut result = compare_roots(&left, &right, &compare_options(options), cancel, progress).map_err(code)?;
    if !options.recursive {
        result.items.retain(|item| !is_dir_item(item));
    }
    let plan = sync::plan(&result, options.mode.mode());
    Ok(StoredPlan { left, right, result, plan })
}

fn is_delete(action: Action) -> bool {
    matches!(action, Action::DeleteLeft | Action::DeleteRight)
}

impl Tools {
    pub fn store_plan(&self, stored: StoredPlan) -> u64 {
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let mut plans = self.plans.lock().unwrap();
        plans.insert(id, stored);
        while plans.len() > MAX_STORED_PLANS {
            plans.pop_first();
        }
        id
    }

    /// Cambia la acción de un elemento. `conflict` no se puede elegir: es un estado, no una acción.
    pub fn plan_set_action(&self, plan: u64, index: usize, action: Action) -> Result<SyncTotals, String> {
        if action == Action::Conflict {
            return Err("invalid_action".to_owned());
        }
        let mut plans = self.plans.lock().unwrap();
        let stored = plans.get_mut(&plan).ok_or("plan_gone")?;
        stored.plan.set_action(index, action).map_err(code)?;
        Ok(stored.plan.totals())
    }

    /// Vuelve a proponer las acciones con otro modo, sin repetir la comparación.
    pub fn plan_set_mode(&self, plan: u64, mode: ModeDto) -> Result<PlanDto, String> {
        let mut plans = self.plans.lock().unwrap();
        let stored = plans.get_mut(&plan).ok_or("plan_gone")?;
        stored.plan = sync::plan(&stored.result, mode.mode());
        Ok(plan_dto(plan, stored))
    }

    pub fn plan_discard(&self, plan: u64) {
        self.plans.lock().unwrap().remove(&plan);
    }

    /// Saca el plan para ejecutarlo. Si borra algo y no viene la confirmación, se queda guardado.
    pub fn plan_take(&self, plan: u64, confirm_delete: bool) -> Result<StoredPlan, String> {
        let mut plans = self.plans.lock().unwrap();
        let stored = plans.get(&plan).ok_or("plan_gone")?;
        if !confirm_delete && stored.plan.items.iter().any(|i| is_delete(i.action)) {
            return Err("delete_not_confirmed".to_owned());
        }
        plans.remove(&plan).ok_or_else(|| "plan_gone".to_owned())
    }
}

/// Borra una ruta (un fichero, un enlace o una carpeta vacía) y devuelve cómo deshacerlo.
pub type DeleteFn<'a> = dyn Fn(&Path) -> Result<Option<UndoRecord>, String> + Send + 'a;

/// Borrado de verdad: a la papelera, con el motor de operaciones.
pub fn trash_path(path: &Path) -> Result<Option<UndoRecord>, String> {
    let job = Job::Delete { sources: vec![path.to_path_buf()], to_trash: true };
    let outcome = dux_ops::run_with(job, Options::default(), &Control::default(), &mut |_| {});
    match outcome.progress.errors.first() {
        Some(e) => Err(e.code.clone()),
        None => Ok(outcome.undo),
    }
}

/// Todo lo que hace falta para ejecutar un plan. `delete` es inyectable para las pruebas.
pub struct SyncExec<'a> {
    pub left_root: &'a Path,
    pub right_root: &'a Path,
    pub plan: &'a SyncPlan,
    /// Sin esto, un plan con borrados se rechaza entero con `delete_not_confirmed`.
    pub confirm_delete: bool,
    pub options: &'a JobOptions,
    pub control: &'a Control,
    pub cancel: &'a AtomicBool,
    pub delete: &'a DeleteFn<'a>,
}

pub struct SyncOutcome {
    pub progress: ProgressDto,
    pub undo: Vec<UndoRecord>,
}

/// Una ruta relativa de un plan solo puede bajar desde su raíz.
fn safe_rel(rel: &Path) -> bool {
    !rel.as_os_str().is_empty() && rel.components().all(|c| matches!(c, Component::Normal(_)))
}

struct Running<'a> {
    state: ProgressDto,
    report: &'a mut dyn FnMut(&ProgressDto),
}

impl Running<'_> {
    fn fail(&mut self, path: &Path, code: impl Into<String>) {
        self.state.errors_total += 1;
        if self.state.errors.len() < MAX_ERRORS {
            self.state.errors.push(ErrorDto { path: text(path), code: code.into() });
        }
    }

    fn emit(&mut self) {
        (self.report)(&self.state);
    }
}

/// Origen, carpeta de destino y ruta de destino de un elemento que se copia.
struct CopyStep {
    src: PathBuf,
    dest_dir: PathBuf,
    dest: PathBuf,
    is_dir: bool,
}

fn copy_step(exec: &SyncExec<'_>, item: &sync::SyncItem) -> Option<Result<CopyStep, PathBuf>> {
    let (from, to, from_root, to_root) = match item.action {
        Action::CopyToRight => (&item.left, &item.right, exec.left_root, exec.right_root),
        Action::CopyToLeft => (&item.right, &item.left, exec.right_root, exec.left_root),
        _ => return None,
    };
    let from = from.as_ref()?;
    let dest_rel = to.as_ref().map_or(&from.rel, |t| &t.rel);
    if !safe_rel(&from.rel) || !safe_rel(dest_rel) {
        return Some(Err(from_root.join(&from.rel)));
    }
    let dest = to_root.join(dest_rel);
    let dest_dir = dest.parent().map_or_else(|| to_root.to_path_buf(), Path::to_path_buf);
    Some(Ok(CopyStep { src: from_root.join(&from.rel), dest_dir, dest, is_dir: from.kind == EntryKind::Dir }))
}

/// Ejecuta un plan: primero las copias (una carpeta del plan solo se crea; su contenido son
/// otros elementos), agrupadas por carpeta de destino y pisando lo que haya; después los
/// borrados, en orden inverso para que el contenido vaya antes que su carpeta. Una carpeta que
/// no esté vacía al llegar su turno no se borra (`not_empty`): dentro queda algo que el plan no
/// mandó borrar. Lo que esté en conflicto u omitido no se toca.
pub fn execute_plan(exec: &SyncExec<'_>, report: &mut dyn FnMut(&ProgressDto)) -> Result<SyncOutcome, String> {
    let items = &exec.plan.items;
    if !exec.confirm_delete && items.iter().any(|i| is_delete(i.action)) {
        return Err("delete_not_confirmed".to_owned());
    }
    let acting = |a: Action| !matches!(a, Action::Skip | Action::Conflict);
    let copying = |a: Action| matches!(a, Action::CopyToLeft | Action::CopyToRight);
    let mut run = Running {
        state: ProgressDto {
            phase: "running",
            files_total: items.iter().filter(|i| acting(i.action)).count() as u64,
            files_done: 0,
            bytes_total: items.iter().filter(|i| copying(i.action)).map(sync::SyncItem::bytes).sum(),
            bytes_done: 0,
            current: String::new(),
            skipped: items.iter().filter(|i| !acting(i.action)).count() as u64,
            errors: Vec::new(),
            errors_total: 0,
            current_done: 0,
            current_total: 0,
            resumed: 0,
            ask: None,
        },
        report,
    };
    run.emit();
    let mut undo = Vec::new();
    let mut cancelled = false;

    let mut groups: BTreeMap<PathBuf, Vec<PathBuf>> = BTreeMap::new();
    for item in items {
        match copy_step(exec, item) {
            None => {}
            Some(Err(path)) => {
                run.fail(&path, "unsafe_path");
                run.state.files_done += 1;
            }
            Some(Ok(step)) if step.is_dir => {
                if let Err(e) = std::fs::create_dir_all(&step.dest) {
                    run.fail(&step.dest, code(e.into()));
                }
                run.state.files_done += 1;
            }
            Some(Ok(step)) => groups.entry(step.dest_dir).or_default().push(step.src),
        }
    }
    for (dest_dir, sources) in groups {
        if exec.cancel.load(Ordering::Relaxed) {
            cancelled = true;
            break;
        }
        let count = sources.len() as u64;
        let (files_before, bytes_before) = (run.state.files_done, run.state.bytes_done);
        if let Err(e) = std::fs::create_dir_all(&dest_dir) {
            run.fail(&dest_dir, code(e.into()));
            run.state.files_done += count;
            continue;
        }
        let options = Options {
            verify: exec.options.verify,
            rate_limit: (exec.options.rate_limit > 0).then_some(exec.options.rate_limit),
            sync: Some(exec.options.durable),
            ..Options::default()
        };
        let job = Job::Copy { sources, dest_dir, conflict: Conflict::Overwrite };
        let outcome = dux_ops::run_with(job, options, exec.control, &mut |p| {
            run.state.files_done = files_before + p.files_done.min(count);
            run.state.bytes_done = bytes_before + p.bytes_done;
            run.state.current.clone_from(&p.current);
            run.emit();
        });
        run.state.files_done = files_before + count;
        run.state.bytes_done = bytes_before + outcome.progress.bytes_done;
        for e in &outcome.progress.errors {
            run.fail(Path::new(&e.path), e.code.clone());
        }
        run.state.errors_total += outcome.progress.errors_dropped;
        undo.extend(outcome.undo);
        if outcome.progress.phase == Phase::Cancelled {
            cancelled = true;
            break;
        }
    }

    for item in items.iter().rev() {
        let (side, root) = match item.action {
            Action::DeleteLeft => (&item.left, exec.left_root),
            Action::DeleteRight => (&item.right, exec.right_root),
            _ => continue,
        };
        if cancelled || exec.cancel.load(Ordering::Relaxed) {
            cancelled = true;
            break;
        }
        let Some(side) = side else { continue };
        let path = root.join(&side.rel);
        run.state.current = text(&path);
        let outcome = if !safe_rel(&side.rel) {
            Err("unsafe_path".to_owned())
        } else {
            match std::fs::symlink_metadata(&path) {
                Ok(meta) if meta.is_dir() && std::fs::read_dir(&path).map(|mut d| d.next().is_some()).unwrap_or(true) => Err("not_empty".to_owned()),
                Ok(_) => (exec.delete)(&path),
                Err(e) => Err(code(e.into())),
            }
        };
        match outcome {
            Ok(record) => undo.extend(record),
            Err(e) => run.fail(&path, e),
        }
        run.state.files_done += 1;
        run.emit();
    }

    run.state.phase = if cancelled { "cancelled" } else { "done" };
    run.state.current.clear();
    Ok(SyncOutcome { progress: run.state, undo })
}

/// Plan con algún lado remoto. Las copias van una a una por el motor de transferencias (SFTP o
/// FTP) pisando el destino y conservando la fecha; los borrados del lado local van a la papelera
/// con `delete`, y los del lado remoto son definitivos: el servidor no tiene papelera.
pub struct VfsExec<'a> {
    pub left: &'a Root,
    pub right: &'a Root,
    pub plan: &'a SyncPlan,
    pub confirm_delete: bool,
    pub cancel: &'a AtomicBool,
    pub delete: &'a DeleteFn<'a>,
}

/// Crea, si faltan, las carpetas de `rel` dentro de `root`, una a una desde la raíz.
fn ensure_dirs(vfs: &dyn Vfs, root: &Root, rel: &Path) -> Result<(), String> {
    let mut dir = root.path.clone();
    for part in rel.components() {
        let name = part.as_os_str();
        let next = if root.remote.is_some() { remote::join(&dir, name) } else { dir.join(name) };
        match vfs.stat(&next) {
            Ok(entry) if entry.kind == dux_core::EntryKind::Dir => {}
            Ok(_) => return Err("not_a_directory".to_owned()),
            Err(_) => {
                let name = name.to_str().ok_or("unsafe_name")?;
                vfs.make_dir(&dir, name).map_err(|e| e.code())?;
            }
        }
        dir = next;
    }
    Ok(())
}

/// Borra en el servidor un fichero, un enlace o una carpeta vacía.
fn remove_remote(vfs: &dyn Vfs, path: &Path) -> Result<(), String> {
    let entry = vfs.stat(path).map_err(|e| e.code())?;
    if entry.kind != dux_core::EntryKind::Dir {
        return vfs.remove_file(path).map_err(|e| e.code());
    }
    if !vfs.list(path).map_err(|e| e.code())?.is_empty() {
        return Err("not_empty".to_owned());
    }
    vfs.remove_dir(path).map_err(|e| e.code())
}

/// Ejecuta un plan con algún lado remoto, en el mismo orden que `execute_plan`: primero las
/// copias (las carpetas antes que su contenido, como las devuelve la comparación) y después los
/// borrados en orden inverso.
pub fn execute_vfs_plan(exec: &VfsExec<'_>, report: &mut dyn FnMut(&ProgressDto)) -> Result<SyncOutcome, String> {
    let items = &exec.plan.items;
    if !exec.confirm_delete && items.iter().any(|i| is_delete(i.action)) {
        return Err("delete_not_confirmed".to_owned());
    }
    let acting = |a: Action| !matches!(a, Action::Skip | Action::Conflict);
    let copying = |a: Action| matches!(a, Action::CopyToLeft | Action::CopyToRight);
    let mut run = Running {
        state: ProgressDto {
            phase: "running",
            files_total: items.iter().filter(|i| acting(i.action)).count() as u64,
            files_done: 0,
            bytes_total: items.iter().filter(|i| copying(i.action)).map(sync::SyncItem::bytes).sum(),
            bytes_done: 0,
            current: String::new(),
            skipped: items.iter().filter(|i| !acting(i.action)).count() as u64,
            errors: Vec::new(),
            errors_total: 0,
            current_done: 0,
            current_total: 0,
            resumed: 0,
            ask: None,
        },
        report,
    };
    run.emit();
    let (left_vfs, right_vfs) = (exec.left.vfs(), exec.right.vfs());
    let options = TransferOptions { conflict: ConflictPolicy::Overwrite, resume: false, preserve_mtime: true };
    let mut undo = Vec::new();
    let mut cancelled = false;

    for item in items {
        let (from, to, src, dst, src_vfs, dst_vfs) = match item.action {
            Action::CopyToRight => (&item.left, &item.right, exec.left, exec.right, &left_vfs, &right_vfs),
            Action::CopyToLeft => (&item.right, &item.left, exec.right, exec.left, &right_vfs, &left_vfs),
            _ => continue,
        };
        if exec.cancel.load(Ordering::Relaxed) {
            cancelled = true;
            break;
        }
        let Some(from) = from else { continue };
        let dest_rel = to.as_ref().map_or(&from.rel, |t| &t.rel);
        let src_path = src.child(&from.rel);
        if !safe_rel(&from.rel) || !safe_rel(dest_rel) {
            run.fail(Path::new(&src.show(&src_path)), "unsafe_path");
            run.state.files_done += 1;
            continue;
        }
        let dest_path = dst.child(dest_rel);
        run.state.current = src.show(&src_path);
        run.emit();
        if from.kind == EntryKind::Dir {
            if let Err(e) = ensure_dirs(&**dst_vfs, dst, dest_rel) {
                run.fail(Path::new(&dst.show(&dest_path)), e);
            }
        } else {
            let parent = dest_rel.parent().unwrap_or(Path::new(""));
            let bytes_before = run.state.bytes_done;
            let outcome = ensure_dirs(&**dst_vfs, dst, parent).and_then(|()| {
                transfer::transfer(&**src_vfs, &src_path, &**dst_vfs, &dest_path, &options, exec.cancel, &mut |p| {
                    run.state.bytes_done = bytes_before + p.bytes_done;
                    run.emit();
                })
                .map_err(|e| e.code())
            });
            match outcome {
                Ok(summary) => {
                    run.state.bytes_done = bytes_before + summary.bytes_done;
                    for e in summary.errors {
                        run.fail(Path::new(&e.path), e.code);
                    }
                    run.state.errors_total += summary.errors_dropped;
                    if matches!(summary.phase, transfer::Phase::Cancelled) {
                        cancelled = true;
                        break;
                    }
                }
                Err(_) if exec.cancel.load(Ordering::Relaxed) => {
                    cancelled = true;
                    break;
                }
                Err(e) => run.fail(Path::new(&src.show(&src_path)), e),
            }
        }
        run.state.files_done += 1;
        run.emit();
    }

    for item in items.iter().rev() {
        let (side, root, vfs) = match item.action {
            Action::DeleteLeft => (&item.left, exec.left, &left_vfs),
            Action::DeleteRight => (&item.right, exec.right, &right_vfs),
            _ => continue,
        };
        if cancelled || exec.cancel.load(Ordering::Relaxed) {
            cancelled = true;
            break;
        }
        let Some(side) = side else { continue };
        let path = root.child(&side.rel);
        let shown = root.show(&path);
        run.state.current.clone_from(&shown);
        let outcome = if !safe_rel(&side.rel) {
            Err("unsafe_path".to_owned())
        } else if root.remote.is_some() {
            remove_remote(&**vfs, &path).map(|()| None)
        } else {
            match std::fs::symlink_metadata(&path) {
                Ok(meta) if meta.is_dir() && std::fs::read_dir(&path).map(|mut d| d.next().is_some()).unwrap_or(true) => Err("not_empty".to_owned()),
                Ok(_) => (exec.delete)(&path),
                Err(e) => Err(code(e.into())),
            }
        };
        match outcome {
            Ok(record) => undo.extend(record),
            Err(e) => run.fail(Path::new(&shown), e),
        }
        run.state.files_done += 1;
        run.emit();
    }

    run.state.phase = if cancelled { "cancelled" } else { "done" };
    run.state.current.clear();
    Ok(SyncOutcome { progress: run.state, undo })
}

// ---------------------------------------------------------------- trabajos con progreso

#[derive(Debug, Clone, Serialize)]
pub struct VerifyRowDto {
    pub line: usize,
    pub name: String,
    /// `ok`, `mismatch`, `missing`, `invalid_line`, `unsafe_path` o `unreadable`.
    pub status: &'static str,
    /// Código del error de lectura cuando el estado es `unreadable`.
    pub code: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ToolResult {
    Plan(PlanDto),
    Sums { path: String, count: usize },
    Verify { items: Vec<VerifyRowDto>, ok: usize, failed: usize },
    Split { parts: usize, crc_file: String, size: u64, crc32: String },
    Join { path: String, size: u64, crc32: String, parts: usize, verified: bool },
    Encode { path: String, size: u64 },
    Decode { format: Detected, files: Vec<String>, bytes: u64 },
    Diff(DiffDto),
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct DiffOptionsDto {
    #[serde(default)]
    pub ignore_case: bool,
    #[serde(default)]
    pub ignore_space: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct DiffSideDto {
    pub encoding: &'static str,
    pub size: u64,
    pub lines: Vec<String>,
    pub cut_lines: usize,
}

/// Fila de la vista lado a lado: `equal`, `delete` (solo izquierda), `insert` (solo derecha) o
/// `change`. Los tramos son rangos de caracteres `[inicio, fin)` de la línea mostrada.
#[derive(Debug, Clone, Serialize)]
pub struct DiffRowDto {
    pub kind: &'static str,
    pub left: Option<u32>,
    pub right: Option<u32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub left_spans: Vec<(u32, u32)>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub right_spans: Vec<(u32, u32)>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum DiffDto {
    Text { left: DiffSideDto, right: DiffSideDto, rows: Vec<DiffRowDto>, hunks: usize, added: usize, removed: usize, changed: usize, identical: bool, approximate: bool },
    Binary { left_size: u64, right_size: u64, first_difference: Option<u64>, differing_bytes: u64 },
}

fn side_of(side: dux_view::DiffSide) -> DiffSideDto {
    DiffSideDto { encoding: side.encoding, size: side.size, lines: side.lines, cut_lines: side.cut_lines }
}

fn row_kind(kind: dux_view::RowKind) -> &'static str {
    match kind {
        dux_view::RowKind::Equal => "equal",
        dux_view::RowKind::Delete => "delete",
        dux_view::RowKind::Insert => "insert",
        dux_view::RowKind::Change => "change",
    }
}

pub fn diff_dto(outcome: dux_view::DiffOutcome) -> DiffDto {
    match outcome {
        dux_view::DiffOutcome::Text(t) => DiffDto::Text {
            rows: t.rows.into_iter().map(|r| DiffRowDto { kind: row_kind(r.kind), left: r.left, right: r.right, left_spans: r.left_spans, right_spans: r.right_spans }).collect(),
            left: side_of(t.left),
            right: side_of(t.right),
            hunks: t.hunks,
            added: t.added,
            removed: t.removed,
            changed: t.changed,
            identical: t.identical,
            approximate: t.approximate,
        },
        dux_view::DiffOutcome::Binary(b) => DiffDto::Binary { left_size: b.left_size, right_size: b.right_size, first_difference: b.first_difference, differing_bytes: b.differing_bytes },
    }
}

/// Mensaje de un trabajo de herramientas. El último lleva `done`, `cancelled` o `error`.
#[derive(Debug, Clone, Serialize)]
pub struct ToolMsg {
    pub phase: &'static str,
    pub files_done: u64,
    pub files_total: u64,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub error: Option<String>,
    pub result: Option<ToolResult>,
}

impl ToolMsg {
    fn of(phase: &'static str, p: &Progress) -> Self {
        Self { phase, files_done: p.files_done, files_total: p.files_total, bytes_done: p.bytes_done, bytes_total: p.bytes_total, error: None, result: None }
    }
}

impl Tools {
    fn register(&self, control: Option<Arc<Control>>) -> (u64, Arc<AtomicBool>) {
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let cancel = Arc::new(AtomicBool::new(false));
        self.running.lock().unwrap().insert(id, Handle { cancel: cancel.clone(), control });
        (id, cancel)
    }

    pub fn cancel(&self, id: u64) {
        if let Some(handle) = self.running.lock().unwrap().get(&id) {
            handle.cancel.store(true, Ordering::Relaxed);
            if let Some(control) = &handle.control {
                control.cancel();
            }
        }
    }

    /// Lanza un trabajo en su hilo. `work` recibe la bandera de cancelación y por dónde informar
    /// del avance; su resultado viaja en el último mensaje.
    pub fn start<F>(self: &Arc<Self>, on_msg: Channel<ToolMsg>, work: F) -> u64
    where
        F: FnOnce(&AtomicBool, &mut dyn FnMut(&Progress)) -> Result<ToolResult, String> + Send + 'static,
    {
        let (id, cancel) = self.register(None);
        let tools = self.clone();
        std::thread::spawn(move || {
            let mut last = Instant::now() - EMIT_EVERY;
            let mut latest = Progress::default();
            let outcome = work(&cancel, &mut |p| {
                latest = *p;
                if last.elapsed() >= EMIT_EVERY {
                    last = Instant::now();
                    let _ = on_msg.send(ToolMsg::of("running", p));
                }
            });
            tools.running.lock().unwrap().remove(&id);
            let end = match outcome {
                Ok(result) => ToolMsg { result: Some(result), ..ToolMsg::of("done", &latest) },
                Err(e) if e == "cancelled" => ToolMsg::of("cancelled", &latest),
                Err(e) => ToolMsg { error: Some(e), ..ToolMsg::of("error", &latest) },
            };
            let _ = on_msg.send(end);
        });
        id
    }

    /// Ejecuta un plan guardado en su hilo, con el mismo formato de progreso que copiar o mover.
    /// Lo que se pueda deshacer se apunta en `jobs`, si viene.
    pub fn start_sync(
        self: &Arc<Self>,
        plan: u64,
        confirm_delete: bool,
        options: JobOptions,
        jobs: Option<Arc<Jobs>>,
        delete: Box<DeleteFn<'static>>,
        on_progress: Channel<ProgressDto>,
    ) -> Result<u64, String> {
        let stored = self.plan_take(plan, confirm_delete)?;
        let control = Arc::new(Control::default());
        let (id, cancel) = self.register(Some(control.clone()));
        let tools = self.clone();
        std::thread::spawn(move || {
            let mut last = Instant::now() - EMIT_EVERY;
            let mut report = |p: &ProgressDto| {
                if last.elapsed() >= EMIT_EVERY {
                    last = Instant::now();
                    let mut dto = p.clone();
                    dto.errors.clear();
                    let _ = on_progress.send(dto);
                }
            };
            let outcome = if stored.left.remote.is_none() && stored.right.remote.is_none() {
                let exec = SyncExec {
                    left_root: &stored.left.path,
                    right_root: &stored.right.path,
                    plan: &stored.plan,
                    confirm_delete,
                    options: &options,
                    control: &control,
                    cancel: &cancel,
                    delete: &*delete,
                };
                execute_plan(&exec, &mut report)
            } else {
                let exec = VfsExec { left: &stored.left, right: &stored.right, plan: &stored.plan, confirm_delete, cancel: &cancel, delete: &*delete };
                execute_vfs_plan(&exec, &mut report)
            };
            tools.running.lock().unwrap().remove(&id);
            if let Ok(outcome) = outcome {
                if let Some(jobs) = &jobs {
                    for record in outcome.undo {
                        jobs.remember_undo(record);
                    }
                }
                let _ = on_progress.send(outcome.progress);
            }
        });
        Ok(id)
    }
}

// ---------------------------------------------------------------- sumas, partir y unir

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct AlgorithmDto {
    pub id: Algorithm,
    pub name: &'static str,
    pub extension: &'static str,
    pub weak: bool,
}

pub fn algorithms() -> Vec<AlgorithmDto> {
    Algorithm::ALL.iter().map(|&a| AlgorithmDto { id: a, name: a.name(), extension: a.extension(), weak: a.is_weak() }).collect()
}

/// Ficheros normales de las entradas elegidas; las carpetas se recorren sin seguir enlaces.
pub fn collect_files(listing: &Listing, indices: &[u32], cancel: &AtomicBool) -> Result<Vec<PathBuf>, String> {
    fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>, cancel: &AtomicBool) -> Result<(), String> {
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".to_owned());
        }
        if depth > MAX_WALK_DEPTH {
            return Err("too_deep".to_owned());
        }
        let mut children: Vec<PathBuf> = std::fs::read_dir(dir).map_err(|e| code(e.into()))?.filter_map(Result::ok).map(|e| e.path()).collect();
        children.sort();
        for child in children {
            add(&child, depth, out, cancel)?;
        }
        Ok(())
    }
    fn add(path: &Path, depth: usize, out: &mut Vec<PathBuf>, cancel: &AtomicBool) -> Result<(), String> {
        let meta = std::fs::symlink_metadata(path).map_err(|e| code(e.into()))?;
        if meta.is_dir() {
            return walk(path, depth + 1, out, cancel);
        }
        if meta.is_file() {
            if out.len() >= MAX_SUM_FILES {
                return Err("too_many_entries".to_owned());
            }
            out.push(path.to_path_buf());
        }
        Ok(())
    }
    let mut out = Vec::new();
    for &index in indices {
        let (path, _) = listing::child_path(listing, index as usize)?;
        add(&path, 0, &mut out, cancel)?;
    }
    if out.is_empty() {
        return Err("nothing_selected".to_owned());
    }
    Ok(out)
}

/// Nombre del fichero de sumas dentro de la carpeta del listado, con la extensión del algoritmo.
pub fn sum_file_path(dir: &Path, name: &str, algorithm: Algorithm) -> Result<PathBuf, String> {
    let ext = algorithm.extension();
    let name = name.trim();
    let has_ext = Path::new(name).extension().and_then(OsStr::to_str).is_some_and(|e| e.eq_ignore_ascii_case(ext));
    let file = if has_ext { name.to_owned() } else { format!("{name}.{ext}") };
    dux_core::names::validate_component(&file).map_err(|e| format!("invalid_name:{}", e.code()))?;
    if name.is_empty() {
        return Err("invalid_name:name_empty".to_owned());
    }
    Ok(dir.join(file))
}

pub fn verify_row(item: checksum::VerifyItem) -> VerifyRowDto {
    let (status, code) = match item.status {
        VerifyStatus::Ok => ("ok", None),
        VerifyStatus::Mismatch => ("mismatch", None),
        VerifyStatus::Missing => ("missing", None),
        VerifyStatus::InvalidLine => ("invalid_line", None),
        VerifyStatus::UnsafePath => ("unsafe_path", None),
        VerifyStatus::Unreadable(code) => ("unreadable", Some(code)),
    };
    VerifyRowDto { line: item.line, name: item.name, status, code }
}

fn create_sums(listing: &Listing, indices: &[u32], algorithm: Algorithm, name: &str, overwrite: bool, cancel: &AtomicBool, progress: &mut dyn FnMut(&Progress)) -> Result<ToolResult, String> {
    let sum_path = sum_file_path(&listing.dir, name, algorithm)?;
    let files: Vec<PathBuf> = collect_files(listing, indices, cancel)?.into_iter().filter(|f| *f != sum_path).collect();
    let entries = checksum::write_sum_file(&sum_path, algorithm, &listing.dir, &files, overwrite, cancel, progress).map_err(code)?;
    Ok(ToolResult::Sums { path: text(&sum_path), count: entries.len() })
}

fn verify_sums(path: &Path, cancel: &AtomicBool, progress: &mut dyn FnMut(&Progress)) -> Result<ToolResult, String> {
    let items = checksum::verify_sum_file(path, None, cancel, progress).map_err(code)?;
    let ok = items.iter().filter(|i| i.status == VerifyStatus::Ok).count();
    let failed = items.len() - ok;
    Ok(ToolResult::Verify { items: items.into_iter().map(verify_row).collect(), ok, failed })
}

fn split(source: &Path, dest_dir: &Path, part_size: u64, overwrite: bool, cancel: &AtomicBool, progress: &mut dyn FnMut(&Progress)) -> Result<ToolResult, String> {
    let result = split::split_file(source, dest_dir, &SplitOptions { part_size, overwrite }, cancel, progress).map_err(code)?;
    Ok(ToolResult::Split { parts: result.parts.len(), crc_file: text(&result.crc_file), size: result.size, crc32: format!("{:08X}", result.crc32) })
}

fn join(first: &Path, dest_dir: &Path, overwrite: bool, cancel: &AtomicBool, progress: &mut dyn FnMut(&Progress)) -> Result<ToolResult, String> {
    let result = split::join_files(first, dest_dir, overwrite, cancel, progress).map_err(code)?;
    Ok(ToolResult::Join { path: text(&result.path), size: result.size, crc32: format!("{:08X}", result.crc32), parts: result.parts, verified: result.verified })
}

fn encode(source: &Path, dest_dir: &Path, encoding: Encoding, overwrite: bool, cancel: &AtomicBool, progress: &mut dyn FnMut(&Progress)) -> Result<ToolResult, String> {
    let result = codec::encode_file(source, dest_dir, encoding, overwrite, cancel, progress).map_err(code)?;
    Ok(ToolResult::Encode { path: text(&result.path), size: result.size })
}

fn decode(source: &Path, dest_dir: &Path, overwrite: bool, cancel: &AtomicBool, progress: &mut dyn FnMut(&Progress)) -> Result<ToolResult, String> {
    let result = codec::decode_file(source, dest_dir, overwrite, cancel, progress).map_err(code)?;
    Ok(ToolResult::Decode { format: result.format, files: result.files.iter().map(|p| text(p)).collect(), bytes: result.bytes })
}

// ---------------------------------------------------------------- comandos

type ToolsState<'a> = State<'a, Arc<Tools>>;

#[tauri::command]
pub async fn dux_tools_rename_preview(app: AppHandle, id: u64, indices: Vec<u32>, rules: RulesDto) -> Result<RenamePreviewDto, String> {
    crate::blocking(move || rename_preview(&RenameSource::Listing(&*local_listing(&app.state::<Listings>(), id)?, &indices), &rules)).await
}

#[tauri::command]
pub async fn dux_tools_rename_preview_paths(paths: Vec<String>, rules: RulesDto) -> Result<RenamePreviewDto, String> {
    crate::blocking(move || rename_preview(&RenameSource::Paths(&paths), &rules)).await
}

#[tauri::command]
pub async fn dux_tools_rename_apply_paths(app: AppHandle, paths: Vec<String>, rules: RulesDto) -> Result<RenameAppliedDto, String> {
    crate::blocking(move || app.state::<Arc<Tools>>().rename_apply(&RenameSource::Paths(&paths), &rules)).await
}

#[tauri::command]
pub async fn dux_tools_rename_apply(app: AppHandle, id: u64, indices: Vec<u32>, rules: RulesDto) -> Result<RenameAppliedDto, String> {
    crate::blocking(move || {
        let listing = local_listing(&app.state::<Listings>(), id)?;
        app.state::<Arc<Tools>>().rename_apply(&RenameSource::Listing(&listing, &indices), &rules)
    })
    .await
}

#[tauri::command]
pub async fn dux_tools_rename_undo(app: AppHandle) -> Result<RenameUndoneDto, String> {
    crate::blocking(move || app.state::<Arc<Tools>>().rename_undo()).await
}

#[tauri::command]
pub fn dux_tools_rename_can_undo(tools: ToolsState<'_>) -> bool {
    tools.rename_can_undo()
}

#[tauri::command]
pub async fn dux_tools_compare_panels(app: AppHandle, left_id: u64, right_id: u64) -> Result<MarksDto, String> {
    crate::blocking(move || {
        let listings = app.state::<Listings>();
        compare_marks(&*listings.get(left_id)?, &*listings.get(right_id)?)
    })
    .await
}

#[tauri::command]
pub fn dux_tools_sync_compare(
    listings: State<'_, Listings>,
    tools: ToolsState<'_>,
    left_id: u64,
    right_id: u64,
    options: SyncOptionsDto,
    on_progress: Channel<ToolMsg>,
) -> Result<u64, String> {
    let (left, right) = (Root::of(&*listings.get(left_id)?)?, Root::of(&*listings.get(right_id)?)?);
    let store = tools.inner().clone();
    Ok(tools.start(on_progress, move |cancel, progress| {
        let stored = build_plan_on(left, right, &options, cancel, progress)?;
        let dto = plan_dto(0, &stored);
        Ok(ToolResult::Plan(PlanDto { id: store.store_plan(stored), ..dto }))
    }))
}

#[tauri::command]
pub fn dux_tools_sync_set_action(tools: ToolsState<'_>, plan: u64, index: usize, action: Action) -> Result<SyncTotals, String> {
    tools.plan_set_action(plan, index, action)
}

#[tauri::command]
pub async fn dux_tools_sync_set_mode(app: AppHandle, plan: u64, mode: ModeDto) -> Result<PlanDto, String> {
    crate::blocking(move || app.state::<Arc<Tools>>().plan_set_mode(plan, mode)).await
}

#[tauri::command]
pub fn dux_tools_sync_discard(tools: ToolsState<'_>, plan: u64) {
    tools.plan_discard(plan);
}

#[tauri::command]
pub fn dux_tools_sync_run(app: AppHandle, tools: ToolsState<'_>, jobs: State<'_, Arc<Jobs>>, plan: u64, confirm_delete: bool, on_progress: Channel<ProgressDto>) -> Result<u64, String> {
    tools.start_sync(plan, confirm_delete, crate::job_options(&app), Some(jobs.inner().clone()), Box::new(trash_path), on_progress)
}

#[tauri::command]
pub fn dux_tools_cancel(tools: ToolsState<'_>, id: u64) {
    tools.cancel(id);
}

#[tauri::command]
pub fn dux_tools_algorithms() -> Vec<AlgorithmDto> {
    algorithms()
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub fn dux_tools_checksum_create(
    listings: State<'_, Listings>,
    tools: ToolsState<'_>,
    id: u64,
    indices: Vec<u32>,
    algorithm: Algorithm,
    name: String,
    overwrite: bool,
    on_progress: Channel<ToolMsg>,
) -> Result<u64, String> {
    let listing = local_listing(&listings, id)?;
    sum_file_path(&listing.dir, &name, algorithm)?;
    Ok(tools.start(on_progress, move |cancel, progress| create_sums(&listing, &indices, algorithm, &name, overwrite, cancel, progress)))
}

#[tauri::command]
pub fn dux_tools_checksum_verify(listings: State<'_, Listings>, tools: ToolsState<'_>, id: u64, index: usize, on_progress: Channel<ToolMsg>) -> Result<u64, String> {
    let (path, _) = listing::child_path(&*local_listing(&listings, id)?, index)?;
    Ok(tools.start(on_progress, move |cancel, progress| verify_sums(&path, cancel, progress)))
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub fn dux_tools_split(
    listings: State<'_, Listings>,
    tools: ToolsState<'_>,
    id: u64,
    index: usize,
    dest_id: u64,
    part_size: u64,
    overwrite: bool,
    on_progress: Channel<ToolMsg>,
) -> Result<u64, String> {
    let (source, _) = listing::child_path(&*local_listing(&listings, id)?, index)?;
    let dest = local_listing(&listings, dest_id)?.dir.clone();
    Ok(tools.start(on_progress, move |cancel, progress| split(&source, &dest, part_size, overwrite, cancel, progress)))
}

#[tauri::command]
pub fn dux_tools_join(listings: State<'_, Listings>, tools: ToolsState<'_>, id: u64, index: usize, dest_id: u64, overwrite: bool, on_progress: Channel<ToolMsg>) -> Result<u64, String> {
    let (first, _) = listing::child_path(&*local_listing(&listings, id)?, index)?;
    let dest = local_listing(&listings, dest_id)?.dir.clone();
    Ok(tools.start(on_progress, move |cancel, progress| join(&first, &dest, overwrite, cancel, progress)))
}

/// Codifica el fichero `index` como texto (MIME, UUE o XXE) en la carpeta del listado `dest_id`.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub fn dux_tools_encode(
    listings: State<'_, Listings>,
    tools: ToolsState<'_>,
    id: u64,
    index: usize,
    dest_id: u64,
    encoding: Encoding,
    overwrite: bool,
    on_progress: Channel<ToolMsg>,
) -> Result<u64, String> {
    let (source, is_dir) = listing::child_path(&*local_listing(&listings, id)?, index)?;
    if is_dir {
        return Err("not_a_file".into());
    }
    let dest = local_listing(&listings, dest_id)?.dir.clone();
    Ok(tools.start(on_progress, move |cancel, progress| encode(&source, &dest, encoding, overwrite, cancel, progress)))
}

/// Compara por contenido el fichero `left_index` del listado `left_id` con el `right_index` de `right_id`.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub fn dux_tools_diff(
    listings: State<'_, Listings>,
    tools: ToolsState<'_>,
    left_id: u64,
    left_index: usize,
    right_id: u64,
    right_index: usize,
    options: DiffOptionsDto,
    on_progress: Channel<ToolMsg>,
) -> Result<u64, String> {
    let file = |id: u64, index: usize| -> Result<PathBuf, String> {
        let (path, is_dir) = listing::child_path(&*local_listing(&listings, id)?, index)?;
        if is_dir { Err("not_a_file".into()) } else { Ok(path) }
    };
    let (left, right) = (file(left_id, left_index)?, file(right_id, right_index)?);
    let options = dux_view::DiffOptions { ignore_case: options.ignore_case, ignore_space: options.ignore_space };
    Ok(tools.start(on_progress, move |cancel, _| {
        dux_view::diff_files(&left, &right, options, &dux_view::DiffLimits::default(), cancel).map(|d| ToolResult::Diff(diff_dto(d))).map_err(|e| e.code())
    }))
}

/// Decodifica el fichero `index` (MIME, Base64, UUE, XXE o BinHex) en la carpeta del listado `dest_id`.
#[tauri::command]
pub fn dux_tools_decode(listings: State<'_, Listings>, tools: ToolsState<'_>, id: u64, index: usize, dest_id: u64, overwrite: bool, on_progress: Channel<ToolMsg>) -> Result<u64, String> {
    let (source, is_dir) = listing::child_path(&*local_listing(&listings, id)?, index)?;
    if is_dir {
        return Err("not_a_file".into());
    }
    let dest = local_listing(&listings, dest_id)?.dir.clone();
    Ok(tools.start(on_progress, move |cancel, progress| decode(&source, &dest, overwrite, cancel, progress)))
}

#[cfg(test)]
mod tests;
