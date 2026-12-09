//! Reglas + lo que hay en la carpeta → un plan. Nada de aquí escribe en el disco: el plan es
//! una vista previa (de dónde a dónde, y qué choca) que ejecutará `dux-ops`.
//!
//! Lo que un plan garantiza:
//! * solo propone ficheros normales que cuelgan directamente de la carpeta que se organiza;
//! * la primera regla activa que se aplica a un fichero decide;
//! * un fichero nunca cambia de nombre, solo de carpeta, y el destino queda dentro de la
//!   carpeta organizada (o de una de las raíces extra que la aplicación haya permitido);
//! * un destino ocupado, en el disco o por otro paso del mismo plan, se marca como conflicto:
//!   el plan no decide sobrescribir ni renombrar.
//!
//! Un plan puede volver de fuera (de la interfaz) antes de ejecutarse; [`validate_plan`] lo
//! comprueba entero otra vez sin fiarse de nada de lo que diga.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::rule::{Action, Compiled, FileCategory, Part, Rule, RuleProblem, Subject, Template, Var, category_of, clean_value, ext_of, stem_of, valid_segment};
use super::safety::{Protected, Refusal, is_in_use};
use crate::store;

pub const DEFAULT_MAX_ITEMS: usize = 10_000;
pub const MAX_ITEMS: usize = 100_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FactKind {
    File,
    Dir,
    Symlink,
    /// Tubería, zócalo, dispositivo…
    Other,
}

/// Lo que el planificador sabe de una entrada de la carpeta. Lo recoge `super::scan`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileFact {
    pub path: PathBuf,
    pub kind: FactKind,
    pub size: u64,
    /// Fecha de modificación en segundos desde 1970; `None` si no se conoce.
    pub modified: Option<i64>,
    /// Marcada como oculta o de sistema por el sistema de ficheros (los nombres que empiezan
    /// por punto cuentan como ocultos sin necesidad de esto).
    pub hidden: bool,
}

/// Lo que hay en una ruta, sin seguir enlaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Probe {
    Missing,
    File,
    Dir,
    Symlink,
    /// No se pudo averiguar (permiso, error de E/S).
    Unknown,
}

/// La [`Probe`] de verdad, contra el disco.
pub fn disk_probe(path: &Path) -> Probe {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Probe::Symlink,
        Ok(meta) if meta.is_dir() => Probe::Dir,
        Ok(_) => Probe::File,
        Err(e) if e.kind() == ErrorKind::NotFound => Probe::Missing,
        Err(_) => Probe::Unknown,
    }
}

pub struct PlanContext<'a> {
    /// Ahora, en segundos desde 1970 (para las condiciones de antigüedad).
    pub now: i64,
    /// Desfase de la hora local respecto a UTC, para `{year}`, `{month}` y `{day}`.
    pub utc_offset_secs: i32,
    pub protected: &'a Protected,
    /// Qué hay en una ruta. En la aplicación, [`disk_probe`]; las pruebas responden de memoria.
    pub probe: &'a dyn Fn(&Path) -> Probe,
    /// Nombre de carpeta para `{category}` (traducido por la aplicación).
    pub category_label: &'a dyn Fn(FileCategory) -> String,
    /// A qué se expande `{ext}` en un fichero sin extensión.
    pub no_ext_label: &'a str,
    /// Carpetas fuera de la organizada a las que una plantilla absoluta puede enviar ficheros.
    /// Vacío por defecto: nada sale de la carpeta que se organiza.
    pub extra_dest_roots: &'a [PathBuf],
    pub max_items: usize,
}

impl<'a> PlanContext<'a> {
    /// Contexto que consulta el disco, con las etiquetas de categoría en inglés y sin raíces extra.
    pub fn on_disk(now: i64, utc_offset_secs: i32, protected: &'a Protected) -> Self {
        Self {
            now,
            utc_offset_secs,
            protected,
            probe: &disk_probe,
            category_label: &|category| category.default_label().to_owned(),
            no_ext_label: "no-extension",
            extra_dest_roots: &[],
            max_items: DEFAULT_MAX_ITEMS,
        }
    }

    fn limit(&self) -> usize {
        self.max_items.min(MAX_ITEMS)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Conflict {
    /// Ya hay algo con ese nombre en el destino.
    Exists,
    /// Otro paso anterior del mismo plan va al mismo destino.
    DuplicateInPlan,
    /// No se pudo comprobar si el destino está libre.
    Unverifiable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StepAction {
    Move {
        #[serde(with = "store::one")]
        dest: PathBuf,
        conflict: Option<Conflict>,
    },
    Tag {
        tag: u32,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    #[serde(with = "store::one")]
    pub source: PathBuf,
    pub action: StepAction,
    pub rule_id: u32,
    /// Tamaño y fecha del fichero cuando se planificó, para que quien ejecute pueda dejarlo
    /// en paz si ya no es el mismo.
    pub size: u64,
    pub modified: Option<i64>,
}

/// Por qué un fichero al que se aplicaba una regla se queda donde está.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkipReason {
    InvalidPath,
    /// No cuelga directamente de la carpeta que se organiza.
    OutsideRoot,
    Directory,
    Symlink,
    NotRegular,
    Hidden,
    InUse,
    AppFile,
    /// La plantilla usa la fecha y el fichero no tiene.
    NoDate,
    InvalidName,
    DestOutsideRoot,
    ProtectedDest,
    /// En el camino al destino hay un fichero o un enlace donde haría falta una carpeta.
    DestBlocked,
}

impl SkipReason {
    pub fn code(self) -> &'static str {
        match self {
            SkipReason::InvalidPath => "invalid_path",
            SkipReason::OutsideRoot => "outside_root",
            SkipReason::Directory => "is_directory",
            SkipReason::Symlink => "is_symlink",
            SkipReason::NotRegular => "not_regular_file",
            SkipReason::Hidden => "hidden",
            SkipReason::InUse => "in_use",
            SkipReason::AppFile => "app_file",
            SkipReason::NoDate => "no_date",
            SkipReason::InvalidName => "invalid_name",
            SkipReason::DestOutsideRoot => "dest_outside_root",
            SkipReason::ProtectedDest => "protected_dest",
            SkipReason::DestBlocked => "dest_blocked",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Skipped {
    #[serde(with = "store::one")]
    pub path: PathBuf,
    pub reason: SkipReason,
    pub rule_id: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    #[serde(with = "store::one")]
    pub root: PathBuf,
    pub steps: Vec<Step>,
    pub skipped: Vec<Skipped>,
    /// Reglas activas que no se usaron por tener un problema: (id, problema).
    pub invalid_rules: Vec<(u32, RuleProblem)>,
    /// Había más entradas que el tope y las sobrantes no se miraron.
    pub truncated: bool,
}

impl Plan {
    pub fn conflicts(&self) -> usize {
        self.steps.iter().filter(|s| matches!(s.action, StepAction::Move { conflict: Some(_), .. })).count()
    }
}

/// Fecha civil (año, mes, día) de un instante, con el algoritmo de días de Howard Hinnant.
fn civil(secs: i64) -> Option<(i64, i64, i64)> {
    let z = secs.div_euclid(86_400) + 719_468;
    let (era, doe) = (z.div_euclid(146_097), z.rem_euclid(146_097));
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (day, month) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let year = yoe + era * 400 + i64::from(month <= 2);
    (1..=9999).contains(&year).then_some((year, month, day))
}

fn expand(template: &Template, root: &Path, name: &str, modified: Option<i64>, ctx: &PlanContext) -> Result<PathBuf, SkipReason> {
    let date = modified.and_then(|m| civil(m.saturating_add(i64::from(ctx.utc_offset_secs))));
    if template.uses_date() && date.is_none() {
        return Err(SkipReason::NoDate);
    }
    let (year, month, day) = date.unwrap_or((0, 0, 0));
    let mut dir = template.base.clone().unwrap_or_else(|| root.to_path_buf());
    for segment in &template.segments {
        let mut folder = String::new();
        for part in segment {
            match part {
                Part::Lit(text) => folder.push_str(text),
                Part::Var(Var::Name) => folder.push_str(&clean_value(stem_of(name))),
                Part::Var(Var::Ext) => {
                    let ext = ext_of(name).to_lowercase();
                    folder.push_str(&clean_value(if ext.is_empty() { ctx.no_ext_label } else { &ext }));
                }
                Part::Var(Var::Category) => folder.push_str(&clean_value(&(ctx.category_label)(category_of(name)))),
                Part::Var(Var::Year) => folder.push_str(&format!("{year:04}")),
                Part::Var(Var::Month) => folder.push_str(&format!("{month:02}")),
                Part::Var(Var::Day) => folder.push_str(&format!("{day:02}")),
            }
        }
        if !valid_segment(&folder) {
            return Err(SkipReason::InvalidName);
        }
        dir.push(folder);
    }
    Ok(dir)
}

/// Comprobaciones de un origen que solo dependen de su ruta.
fn source_refusal(root: &Path, source: &Path, protected: &Protected) -> Option<SkipReason> {
    let name = source.file_name()?;
    if source.parent().map(store::path_key) != Some(store::path_key(root)) {
        Some(SkipReason::OutsideRoot)
    } else if name.to_string_lossy().starts_with('.') {
        Some(SkipReason::Hidden)
    } else if is_in_use(name) {
        Some(SkipReason::InUse)
    } else if protected.is_app_path(source) {
        Some(SkipReason::AppFile)
    } else {
        None
    }
}

/// Memoria de lo ya preguntado al disco y de los destinos ya ocupados por el plan.
struct Ground<'a, 'c> {
    ctx: &'a PlanContext<'c>,
    root: &'a Path,
    probes: HashMap<PathBuf, Probe>,
    claimed: HashSet<OsString>,
}

impl Ground<'_, '_> {
    fn probe(&mut self, path: &Path) -> Probe {
        if let Some(known) = self.probes.get(path) {
            return *known;
        }
        let found = (self.ctx.probe)(path);
        self.probes.insert(path.to_path_buf(), found);
        found
    }

    /// ¿Puede `dir` recibir ficheros? Tiene que estar dentro de la carpeta organizada (o de una
    /// raíz extra), no ser sitio protegido ni oculto, y no pasar por un fichero ni por un enlace.
    fn dest_refusal(&mut self, dir: &Path) -> Option<SkipReason> {
        let extra = self.ctx.extra_dest_roots.iter().filter_map(|r| store::normalize(r).ok()).find(|r| store::is_inside(dir, r));
        let base = match extra {
            _ if store::is_inside(dir, self.root) => self.root.to_path_buf(),
            Some(extra) => extra,
            None => return Some(SkipReason::DestOutsideRoot),
        };
        if self.ctx.protected.refuse_dest(dir).is_some() {
            return Some(SkipReason::ProtectedDest);
        }
        let below: Vec<_> = dir.components().skip(base.components().count()).collect();
        let mut walked = base;
        let mut exists = true;
        for part in below {
            if !part.as_os_str().to_str().is_some_and(valid_segment) {
                return Some(SkipReason::InvalidName);
            }
            walked.push(part.as_os_str());
            if exists {
                match self.probe(&walked) {
                    Probe::Dir => {}
                    Probe::Missing => exists = false,
                    Probe::File | Probe::Symlink | Probe::Unknown => return Some(SkipReason::DestBlocked),
                }
            }
        }
        None
    }

    fn conflict(&mut self, dest: &Path) -> Option<Conflict> {
        let on_disk = match self.probe(dest) {
            Probe::Missing => None,
            Probe::Unknown => Some(Conflict::Unverifiable),
            _ => Some(Conflict::Exists),
        };
        let fresh = self.claimed.insert(store::path_key(dest));
        on_disk.or((!fresh).then_some(Conflict::DuplicateInPlan))
    }
}

/// Aplica las reglas a las entradas de `root` y devuelve el plan. No toca el disco salvo por
/// las preguntas de `ctx.probe`. Falla solo si `root` no se puede organizar.
pub fn plan(root: &Path, rules: &[Rule], facts: &[FileFact], ctx: &PlanContext) -> Result<Plan, Refusal> {
    if let Some(refusal) = ctx.protected.refuse_root(root) {
        return Err(refusal);
    }
    let root = store::normalize(root).map_err(|_| Refusal::NotAbsolute)?;
    let mut out = Plan { root: root.clone(), steps: Vec::new(), skipped: Vec::new(), invalid_rules: Vec::new(), truncated: false };
    let mut compiled: Vec<Compiled> = Vec::new();
    for rule in rules.iter().filter(|r| r.enabled) {
        match rule.compile() {
            Ok(ready) => compiled.push(ready),
            Err(problem) => out.invalid_rules.push((rule.id, problem)),
        }
    }
    let mut ground = Ground { ctx, root: &root, probes: HashMap::new(), claimed: HashSet::new() };
    for (index, fact) in facts.iter().enumerate() {
        if index >= ctx.limit() {
            out.truncated = true;
            break;
        }
        let mut skip = |reason, rule_id| out.skipped.push(Skipped { path: fact.path.clone(), reason, rule_id });
        let Some((source, name)) = store::normalize(&fact.path).ok().and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()).map(|n| (p, n))) else {
            skip(SkipReason::InvalidPath, None);
            continue;
        };
        let by_path = source_refusal(&root, &source, ctx.protected);
        if by_path == Some(SkipReason::OutsideRoot) {
            skip(SkipReason::OutsideRoot, None);
            continue;
        }
        let subject = Subject { name: &name, size: fact.size, modified: fact.modified, now: ctx.now };
        let Some(matched) = compiled.iter().find(|c| c.matches(&subject)) else { continue };
        let rule_id = matched.rule.id;
        let by_kind = match fact.kind {
            FactKind::File => fact.hidden.then_some(SkipReason::Hidden),
            FactKind::Dir => Some(SkipReason::Directory),
            FactKind::Symlink => Some(SkipReason::Symlink),
            FactKind::Other => Some(SkipReason::NotRegular),
        };
        if let Some(reason) = by_kind.or(by_path) {
            skip(reason, Some(rule_id));
            continue;
        }
        let action = match (&matched.rule.action, &matched.template) {
            (Action::Tag { tag }, _) => StepAction::Tag { tag: *tag },
            (Action::MoveTo { .. }, Some(template)) => {
                let dir = match expand(template, &root, &name, fact.modified, ctx) {
                    Ok(dir) => dir,
                    Err(reason) => {
                        skip(reason, Some(rule_id));
                        continue;
                    }
                };
                if let Some(reason) = ground.dest_refusal(&dir) {
                    skip(reason, Some(rule_id));
                    continue;
                }
                let dest = match source.file_name() {
                    Some(file_name) => dir.join(file_name),
                    None => continue,
                };
                let conflict = ground.conflict(&dest);
                StepAction::Move { dest, conflict }
            }
            (Action::MoveTo { .. }, None) => continue,
        };
        out.steps.push(Step { source, action, rule_id, size: fact.size, modified: fact.modified });
    }
    Ok(out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IssueKind {
    Root(Refusal),
    TooManyItems,
    /// El origen no se puede mover (fuera de la carpeta, oculto, en uso, enlace, carpeta…).
    Source(SkipReason),
    SourceMissing,
    DuplicateSource,
    /// El paso cambiaría el nombre del fichero.
    Renamed,
    Dest(SkipReason),
    /// El destino choca y el paso no lo decía.
    UnflaggedConflict(Conflict),
}

impl IssueKind {
    pub fn code(self) -> &'static str {
        match self {
            IssueKind::Root(refusal) => refusal.code(),
            IssueKind::TooManyItems => "too_many_items",
            IssueKind::Source(reason) | IssueKind::Dest(reason) => reason.code(),
            IssueKind::SourceMissing => "source_missing",
            IssueKind::DuplicateSource => "duplicate_source",
            IssueKind::Renamed => "renamed",
            IssueKind::UnflaggedConflict(_) => "unflagged_conflict",
        }
    }
}

/// Un defecto de un plan; `step` es el índice del paso, o `None` si es del plan entero.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlanIssue {
    pub step: Option<usize>,
    pub kind: IssueKind,
}

/// Comprueba un plan desde cero contra las reglas de seguridad y contra lo que diga
/// `ctx.probe` ahora. Vacío = el plan se puede ejecutar. Un paso con un conflicto ya marcado
/// no es un defecto: quien ejecuta decide qué hacer con él.
pub fn validate_plan(plan: &Plan, ctx: &PlanContext) -> Vec<PlanIssue> {
    let mut issues = Vec::new();
    if let Some(refusal) = ctx.protected.refuse_root(&plan.root) {
        return vec![PlanIssue { step: None, kind: IssueKind::Root(refusal) }];
    }
    let Ok(root) = store::normalize(&plan.root) else { return vec![PlanIssue { step: None, kind: IssueKind::Root(Refusal::NotAbsolute) }] };
    if plan.steps.len() > ctx.limit() {
        issues.push(PlanIssue { step: None, kind: IssueKind::TooManyItems });
    }
    let mut ground = Ground { ctx, root: &root, probes: HashMap::new(), claimed: HashSet::new() };
    let mut sources: HashSet<OsString> = HashSet::new();
    for (index, step) in plan.steps.iter().enumerate().take(ctx.limit()) {
        let mut issue = |kind| issues.push(PlanIssue { step: Some(index), kind });
        let source = match store::normalize(&step.source) {
            Ok(source) if source.file_name().is_some() => source,
            _ => {
                issue(IssueKind::Source(SkipReason::InvalidPath));
                continue;
            }
        };
        if let Some(reason) = source_refusal(&root, &source, ctx.protected) {
            issue(IssueKind::Source(reason));
            continue;
        }
        if !sources.insert(store::path_key(&source)) {
            issue(IssueKind::DuplicateSource);
            continue;
        }
        match ground.probe(&source) {
            Probe::File => {}
            Probe::Missing => issue(IssueKind::SourceMissing),
            Probe::Dir => issue(IssueKind::Source(SkipReason::Directory)),
            Probe::Symlink => issue(IssueKind::Source(SkipReason::Symlink)),
            Probe::Unknown => issue(IssueKind::Source(SkipReason::NotRegular)),
        }
        let StepAction::Move { dest, conflict } = &step.action else { continue };
        let Some((dest, dir)) = store::normalize(dest).ok().and_then(|d| d.parent().map(Path::to_path_buf).map(|dir| (d, dir))) else {
            issue(IssueKind::Dest(SkipReason::InvalidPath));
            continue;
        };
        if dest.file_name() != source.file_name() {
            issue(IssueKind::Renamed);
            continue;
        }
        if store::path_key(&dir) == store::path_key(&root) {
            issue(IssueKind::Dest(SkipReason::DestOutsideRoot));
            continue;
        }
        if let Some(reason) = ground.dest_refusal(&dir) {
            issue(IssueKind::Dest(reason));
            continue;
        }
        if let (Some(found), None) = (ground.conflict(&dest), conflict) {
            issue(IssueKind::UnflaggedConflict(found));
        }
    }
    issues
}
