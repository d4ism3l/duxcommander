//! Organizador por reglas: reglas declarativas ([`Rule`]) que, aplicadas a lo que hay en una
//! carpeta, producen un [`Plan`] de vista previa. Esta crate no mueve nada: el plan lo ejecuta
//! `dux-ops`, después de pasarlo otra vez por [`validate_plan`].
//!
//! * `rule`: condiciones, acciones, plantillas, reglas de fábrica y su fichero.
//! * `safety`: lo que no se toca nunca.
//! * `plan`: reglas + entradas → plan, y la validación de un plan.
//!
//! El diseño (reglas, hechos recogidos aparte, plan puro, exclusiones obligatorias) sigue al
//! organizador de rustyfiles; ver `NOTICE.md`.

mod plan;
mod rule;
mod safety;

#[cfg(test)]
mod tests;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::UNIX_EPOCH;

pub use plan::{Conflict, DEFAULT_MAX_ITEMS, FactKind, FileFact, IssueKind, MAX_ITEMS, Plan, PlanContext, PlanIssue, Probe, SkipReason, Skipped, Step, StepAction, disk_probe, plan, validate_plan};
pub use rule::{
    Action, Cmp, Condition, FileCategory, Join, MAX_CONDITIONS, MAX_RULES, Rule, RuleProblem, RuleSet, TEMPLATE_VARS, category_of, ext_of, factory_rules, stem_of,
};
pub use safety::{IN_USE_EXTS, Protected, Refusal, is_in_use};

use crate::ExtrasError;

/// Fallo al leer la carpeta que se quiere organizar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScanError {
    Refused(Refusal),
    Failed(ExtrasError),
}

impl ScanError {
    pub fn code(&self) -> String {
        match self {
            ScanError::Refused(refusal) => refusal.code().to_owned(),
            ScanError::Failed(error) => error.code(),
        }
    }
}

/// Las entradas de una carpeta, listas para [`plan`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scan {
    pub facts: Vec<FileFact>,
    /// La carpeta tenía más entradas que el tope.
    pub truncated: bool,
}

#[cfg(windows)]
fn real_path(path: &Path) -> std::io::Result<PathBuf> {
    let real = fs::canonicalize(path)?;
    let text = real.to_string_lossy();
    Ok(match text.strip_prefix(r"\\?\") {
        Some(plain) if !plain.starts_with("UNC\\") => PathBuf::from(plain),
        _ => real,
    })
}

#[cfg(not(windows))]
fn real_path(path: &Path) -> std::io::Result<PathBuf> {
    fs::canonicalize(path)
}

/// Comprueba en el disco que `root` se puede organizar: es una carpeta de verdad (no un
/// enlace) y su ruta real, resueltos los enlaces del camino, tampoco es un sitio protegido.
pub fn check_root(root: &Path, protected: &Protected) -> Result<(), Refusal> {
    if let Some(refusal) = protected.refuse_root(root) {
        return Err(refusal);
    }
    match disk_probe(root) {
        Probe::Dir => {}
        Probe::Symlink => return Err(Refusal::Symlink),
        Probe::Unknown => return Err(Refusal::Unreadable),
        Probe::Missing | Probe::File => return Err(Refusal::NotADirectory),
    }
    let real = real_path(root).map_err(|_| Refusal::Unreadable)?;
    protected.refuse_root(&real).map_or(Ok(()), Err)
}

#[cfg(windows)]
fn flagged_hidden(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    meta.file_attributes() & 0x6 != 0
}

#[cfg(not(windows))]
fn flagged_hidden(_: &fs::Metadata) -> bool {
    false
}

/// Lee las entradas que cuelgan directamente de `root` (no baja a subcarpetas ni sigue
/// enlaces), ordenadas por nombre, hasta `max_items`.
pub fn scan(root: &Path, protected: &Protected, max_items: usize, cancel: &AtomicBool) -> Result<Scan, ScanError> {
    check_root(root, protected).map_err(ScanError::Refused)?;
    let limit = max_items.min(MAX_ITEMS);
    let failed = |e: std::io::Error| ScanError::Failed(e.into());
    let mut facts = Vec::new();
    let mut truncated = false;
    for entry in fs::read_dir(root).map_err(failed)? {
        if cancel.load(Ordering::Relaxed) {
            return Err(ScanError::Failed(ExtrasError::Cancelled));
        }
        let entry = entry.map_err(failed)?;
        if facts.len() >= limit {
            truncated = true;
            break;
        }
        let meta = entry.metadata().map_err(failed)?;
        let kind = match meta.file_type() {
            t if t.is_symlink() => FactKind::Symlink,
            t if t.is_dir() => FactKind::Dir,
            t if t.is_file() => FactKind::File,
            _ => FactKind::Other,
        };
        let modified = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64);
        facts.push(FileFact { path: root.join(entry.file_name()), kind, size: meta.len(), modified, hidden: flagged_hidden(&meta) });
    }
    facts.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(Scan { facts, truncated })
}
