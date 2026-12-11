//! Organizador por reglas: vista previa (plan de `dux-extras`), ejecución con revalidación y
//! deshacer del último organizado.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::UNIX_EPOCH;

use dux_extras::organize::{self, FileCategory, MAX_RULES, Plan, PlanContext, Protected, Rule, RuleProblem, RuleSet, StepAction};
use dux_extras::recent::now_secs;
use serde::{Deserialize, Serialize};

use crate::extras::Extras;

pub struct Organizer {
    file: Option<PathBuf>,
    protected: Protected,
    rules: Mutex<RuleSet>,
    next: AtomicU64,
    plan: Mutex<Option<(u64, Plan)>>,
    undo: Mutex<Vec<(PathBuf, PathBuf)>>,
}

#[derive(Debug, Serialize)]
pub struct RuleView {
    #[serde(flatten)]
    pub rule: Rule,
    pub problem: Option<RuleProblem>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PreviewArgs {
    pub path: String,
    pub utc_offset_secs: i32,
    /// Nombre de carpeta por categoría, traducido.
    #[serde(default)]
    pub labels: HashMap<String, String>,
    #[serde(default)]
    pub no_ext_label: String,
}

#[derive(Debug, Serialize)]
pub struct StepDto {
    pub name: String,
    /// Destino relativo a la carpeta organizada, o `None` si la acción es etiquetar.
    pub dest: Option<String>,
    pub tag: Option<u32>,
    pub conflict: Option<&'static str>,
    pub rule_id: u32,
    pub size: u64,
}

#[derive(Debug, Serialize)]
pub struct SkipDto {
    pub name: String,
    pub reason: &'static str,
}

#[derive(Debug, Serialize)]
pub struct PlanDto {
    pub id: u64,
    pub root: String,
    pub steps: Vec<StepDto>,
    pub skipped: Vec<SkipDto>,
    pub invalid_rules: Vec<(u32, RuleProblem)>,
    pub truncated: bool,
}

#[derive(Debug, Default, Serialize)]
pub struct ApplyDto {
    pub moved: usize,
    pub tagged: usize,
    /// Pasos con conflicto o que ya no cuadran con el disco: no se tocan.
    pub left: usize,
    pub errors: Vec<SkipDto>,
}

const CONFLICT_EXISTS: &str = "exists";

fn conflict_code(c: organize::Conflict) -> &'static str {
    match c {
        organize::Conflict::Exists => CONFLICT_EXISTS,
        organize::Conflict::DuplicateInPlan => "duplicate_in_plan",
        organize::Conflict::Unverifiable => "unverifiable",
    }
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

fn modified_secs(meta: &fs::Metadata) -> Option<i64> {
    meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64)
}

impl Organizer {
    /// `data_dir` guarda `organize.json`; `app_dirs` son carpetas propias que no se organizan.
    pub fn load(data_dir: Option<PathBuf>, app_dirs: Vec<PathBuf>) -> Self {
        let file = data_dir.map(|d| d.join("organize.json"));
        let rules = match &file {
            Some(f) if f.exists() => RuleSet::load(f).0,
            _ => RuleSet::factory(),
        };
        let mut protected = Protected::from_env();
        protected.app.extend(app_dirs);
        Self { file, protected, rules: Mutex::new(rules), next: AtomicU64::new(0), plan: Mutex::new(None), undo: Mutex::new(Vec::new()) }
    }

    /// Vuelve a leer las reglas del disco, tras restaurar un respaldo.
    pub fn reload(&self) {
        let rules = match &self.file {
            Some(f) if f.exists() => RuleSet::load(f).0,
            _ => RuleSet::factory(),
        };
        *self.rules.lock().unwrap() = rules;
    }

    pub fn rules(&self) -> Vec<RuleView> {
        self.rules.lock().unwrap().rules.iter().map(|r| RuleView { problem: r.check().err(), rule: r.clone() }).collect()
    }

    pub fn set_rules(&self, rules: Vec<Rule>) -> Result<Vec<RuleView>, String> {
        if rules.len() > MAX_RULES {
            return Err("too_many_rules".to_owned());
        }
        let mut ids = HashSet::new();
        if !rules.iter().all(|r| ids.insert(r.id)) {
            return Err("duplicate_rule_id".to_owned());
        }
        if rules.iter().any(|r| matches!(r.check(), Err(RuleProblem::TextTooLong | RuleProblem::TooManyConditions))) {
            return Err("rule_too_large".to_owned());
        }
        let set = RuleSet { rules };
        if let Some(file) = &self.file {
            if let Some(dir) = file.parent() {
                fs::create_dir_all(dir).map_err(|e| crate::attrs::code(&e))?;
            }
            set.save(file).map_err(|e| e.code())?;
        }
        *self.rules.lock().unwrap() = set;
        *self.plan.lock().unwrap() = None;
        Ok(self.rules())
    }

    pub fn reset(&self) -> Result<Vec<RuleView>, String> {
        self.set_rules(organize::factory_rules())
    }

    fn context<'a>(&'a self, args: &'a PreviewArgs, label: &'a dyn Fn(FileCategory) -> String) -> PlanContext<'a> {
        let mut ctx = PlanContext::on_disk(now_secs(), args.utc_offset_secs.clamp(-14 * 3600, 14 * 3600), &self.protected);
        ctx.category_label = label;
        if !args.no_ext_label.trim().is_empty() {
            ctx.no_ext_label = args.no_ext_label.trim();
        }
        ctx
    }

    pub fn preview(&self, args: &PreviewArgs) -> Result<PlanDto, String> {
        let root = PathBuf::from(&args.path);
        let scan = organize::scan(&root, &self.protected, organize::DEFAULT_MAX_ITEMS, &AtomicBool::new(false)).map_err(|e| e.code())?;
        let label = |c: FileCategory| args.labels.get(c.as_str()).filter(|l| !l.trim().is_empty()).cloned().unwrap_or_else(|| c.default_label().to_owned());
        let ctx = self.context(args, &label);
        let rules = self.rules.lock().unwrap().rules.clone();
        let mut plan = organize::plan(&root, &rules, &scan.facts, &ctx).map_err(|r| r.code().to_owned())?;
        plan.truncated |= scan.truncated;
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let dto = PlanDto {
            id,
            root: plan.root.to_string_lossy().into_owned(),
            steps: plan
                .steps
                .iter()
                .map(|s| {
                    let (dest, tag, conflict) = match &s.action {
                        StepAction::Move { dest, conflict } => {
                            let rel = dest.strip_prefix(&plan.root).unwrap_or(dest);
                            (Some(rel.to_string_lossy().into_owned()), None, conflict.map(conflict_code))
                        }
                        StepAction::Tag { tag } => (None, Some(*tag), None),
                    };
                    StepDto { name: file_name(&s.source), dest, tag, conflict, rule_id: s.rule_id, size: s.size }
                })
                .collect(),
            skipped: plan.skipped.iter().map(|s| SkipDto { name: file_name(&s.path), reason: s.reason.code() }).collect(),
            invalid_rules: plan.invalid_rules.clone(),
            truncated: plan.truncated,
        };
        *self.plan.lock().unwrap() = Some((id, plan));
        Ok(dto)
    }

    /// Ejecuta el plan `id` tras validarlo otra vez contra el disco. Los pasos con conflicto,
    /// con algún defecto o cuyo fichero cambió desde la vista previa se dejan como están.
    pub fn apply(&self, id: u64, args: &PreviewArgs, extras: &Extras) -> Result<ApplyDto, String> {
        let plan = {
            let mut slot = self.plan.lock().unwrap();
            match slot.take() {
                Some((pid, plan)) if pid == id => plan,
                other => {
                    *slot = other;
                    return Err("plan_gone".to_owned());
                }
            }
        };
        let label = |c: FileCategory| args.labels.get(c.as_str()).cloned().unwrap_or_else(|| c.default_label().to_owned());
        let ctx = self.context(args, &label);
        let issues = organize::validate_plan(&plan, &ctx);
        if let Some(issue) = issues.iter().find(|i| i.step.is_none()) {
            return Err(issue.kind.code().to_owned());
        }
        let bad: HashSet<usize> = issues.iter().filter_map(|i| i.step).collect();
        let mut out = ApplyDto::default();
        let mut undo = Vec::new();
        let mut tags: HashMap<u32, Vec<PathBuf>> = HashMap::new();
        for (i, step) in plan.steps.iter().enumerate() {
            let unchanged = fs::symlink_metadata(&step.source).is_ok_and(|m| m.is_file() && m.len() == step.size && modified_secs(&m) == step.modified);
            if bad.contains(&i) || !unchanged {
                out.left += 1;
                continue;
            }
            match &step.action {
                StepAction::Move { conflict: Some(_), .. } => out.left += 1,
                StepAction::Move { dest, conflict: None } => match move_file(&step.source, dest) {
                    Ok(()) => {
                        out.moved += 1;
                        undo.push((step.source.clone(), dest.clone()));
                    }
                    Err(code) => out.errors.push(SkipDto { name: file_name(&step.source), reason: code }),
                },
                StepAction::Tag { tag } => tags.entry(*tag).or_default().push(step.source.clone()),
            }
        }
        if !tags.is_empty() {
            let mut store = extras.tags.lock().unwrap();
            for (tag, paths) in &tags {
                out.tagged += store.assign(paths, *tag).map_err(|e| e.code())?;
            }
            drop(store);
            extras.save_tags()?;
        }
        *self.undo.lock().unwrap() = undo;
        Ok(out)
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.lock().unwrap().is_empty()
    }

    /// Devuelve a su sitio lo que movió el último organizado, si sigue donde se dejó y el
    /// sitio original está libre. Las carpetas creadas que quedan vacías se quitan.
    pub fn undo(&self) -> ApplyDto {
        let moves = std::mem::take(&mut *self.undo.lock().unwrap());
        let mut out = ApplyDto::default();
        let mut dirs = Vec::new();
        for (source, dest) in moves.iter().rev() {
            if fs::symlink_metadata(source).is_ok() || !fs::symlink_metadata(dest).is_ok_and(|m| m.is_file()) {
                out.left += 1;
                continue;
            }
            match fs::rename(dest, source) {
                Ok(()) => {
                    out.moved += 1;
                    if let Some(parent) = dest.parent() {
                        dirs.push(parent.to_path_buf());
                    }
                }
                Err(e) => out.errors.push(SkipDto { name: file_name(source), reason: io_static(&e) }),
            }
        }
        dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
        dirs.dedup();
        for dir in dirs {
            let _ = fs::remove_dir(dir);
        }
        out
    }
}

fn io_static(e: &std::io::Error) -> &'static str {
    match e.kind() {
        std::io::ErrorKind::NotFound => "not_found",
        std::io::ErrorKind::PermissionDenied => "permission_denied",
        std::io::ErrorKind::AlreadyExists => "already_exists",
        std::io::ErrorKind::CrossesDevices => "cross_device",
        _ => "io",
    }
}

/// Mueve sin sobrescribir: crea la carpeta de destino y renombra solo si el destino no existe.
fn move_file(source: &Path, dest: &Path) -> Result<(), &'static str> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| io_static(&e))?;
    }
    if fs::symlink_metadata(dest).is_ok() {
        return Err("already_exists");
    }
    fs::rename(source, dest).map_err(|e| io_static(&e))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(path: &Path) -> PreviewArgs {
        PreviewArgs { path: path.to_string_lossy().into_owned(), utc_offset_secs: 0, labels: HashMap::from([("image".to_owned(), "Imágenes".to_owned())]), no_ext_label: String::new() }
    }

    #[test]
    fn preview_apply_and_undo() {
        let tmp = tempfile::Builder::new().prefix("dux-org").tempdir().unwrap();
        let root = tmp.path().join("Descargas");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("foto.jpg"), b"jpg").unwrap();
        fs::write(root.join("notas.pdf"), b"pdf").unwrap();
        fs::write(root.join("raro.xyz"), b"?").unwrap();
        fs::create_dir(root.join("Imágenes")).unwrap();
        fs::write(root.join("Imágenes/foto.jpg"), b"otra").unwrap();
        let org = Organizer::load(None, Vec::new());
        let extras = Extras::load(None);
        let plan = org.preview(&args(&root)).unwrap();
        let foto = plan.steps.iter().find(|s| s.name == "foto.jpg").unwrap();
        assert_eq!(foto.conflict, Some(CONFLICT_EXISTS));
        let pdf = plan.steps.iter().find(|s| s.name == "notas.pdf").unwrap();
        assert_eq!(pdf.dest.as_deref(), Some(Path::new("Documents/notas.pdf").to_string_lossy().as_ref()));
        assert!(plan.steps.iter().all(|s| s.name != "raro.xyz"));

        let done = org.apply(plan.id, &args(&root), &extras).unwrap();
        assert_eq!((done.moved, done.left), (1, 1));
        assert!(root.join("Documents/notas.pdf").is_file());
        assert_eq!(fs::read(root.join("foto.jpg")).unwrap(), b"jpg");
        assert_eq!(org.apply(plan.id, &args(&root), &extras).unwrap_err(), "plan_gone");

        assert!(org.can_undo());
        let back = org.undo();
        assert_eq!(back.moved, 1);
        assert!(root.join("notas.pdf").is_file());
        assert!(!root.join("Documents").exists());
    }

    #[test]
    fn changed_file_is_left_alone() {
        let tmp = tempfile::Builder::new().prefix("dux-org").tempdir().unwrap();
        let root = tmp.path().join("work");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("a.pdf"), b"pdf").unwrap();
        let org = Organizer::load(None, Vec::new());
        let plan = org.preview(&args(&root)).unwrap();
        fs::write(root.join("a.pdf"), b"pdf cambiado").unwrap();
        let done = org.apply(plan.id, &args(&root), &Extras::load(None)).unwrap();
        assert_eq!((done.moved, done.left), (0, 1));
    }

    #[test]
    fn protected_roots_and_bad_rules_are_refused() {
        let org = Organizer::load(None, Vec::new());
        assert!(org.preview(&args(Path::new("/"))).is_err());
        let mut rules = organize::factory_rules();
        rules[1].id = rules[0].id;
        assert_eq!(org.set_rules(rules).unwrap_err(), "duplicate_rule_id");
    }
}
