//! Comentarios (`descript.ion`) que acompañan a los ficheros al copiar, mover, renombrar o
//! borrar, como hace Total Commander con «copiar comentarios con los ficheros».
//!
//! Solo importan los elementos de primer nivel: el comentario de un elemento vive en el
//! `descript.ion` de su carpeta, y lo que hay dentro de una carpeta copiada viaja con su propio
//! `descript.ion`. El destino real de cada elemento (que puede haber cambiado de nombre al
//! resolver un conflicto) se saca del registro de deshacer del trabajo. Todo es de mejor
//! esfuerzo: un fallo al leer o escribir un `descript.ion` no afecta al trabajo ya hecho.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use dux_core::descript::{self, Descriptions};
use dux_ops::{Job, UndoOp, UndoRecord};

/// Lo que hace falta recordar del trabajo para trasladar después sus comentarios.
#[derive(Debug, Clone)]
pub struct CarryPlan {
    sources: Vec<PathBuf>,
    dest_dir: Option<PathBuf>,
    moved: bool,
}

impl CarryPlan {
    pub fn of(job: &Job) -> Self {
        match job {
            Job::Copy { sources, dest_dir, .. } => Self { sources: sources.clone(), dest_dir: Some(dest_dir.clone()), moved: false },
            Job::Move { sources, dest_dir, .. } => Self { sources: sources.clone(), dest_dir: Some(dest_dir.clone()), moved: true },
            Job::Delete { sources, .. } => Self { sources: sources.clone(), dest_dir: None, moved: false },
        }
    }
}

/// `descript.ion` de varias carpetas, cargados una vez y guardados solo si cambian.
#[derive(Default)]
struct Cache {
    dirs: HashMap<PathBuf, (Descriptions, bool)>,
}

impl Cache {
    fn get(&mut self, dir: &Path) -> &mut (Descriptions, bool) {
        self.dirs.entry(dir.to_path_buf()).or_insert_with(|| (descript::load(dir).ok().flatten().unwrap_or_default(), false))
    }

    fn comment(&mut self, path: &Path) -> Option<String> {
        let (dir, name) = (path.parent()?, path.file_name()?.to_str()?);
        self.get(dir).0.get(name).map(str::to_owned)
    }

    fn set(&mut self, path: &Path, comment: Option<&str>) {
        let (Some(dir), Some(name)) = (path.parent(), path.file_name().and_then(|n| n.to_str())) else {
            return;
        };
        let entry = self.get(dir);
        if entry.0.get(name) == comment {
            return;
        }
        if entry.0.set(name, comment).is_ok() {
            entry.1 = true;
        }
    }

    fn save(self) -> usize {
        self.dirs.into_iter().filter(|(dir, (d, dirty))| *dirty && descript::save(dir, d).is_ok()).count()
    }
}

/// Destino de `source` según el registro: el de su propio paso o, si es una carpeta, el que se
/// deduce de cualquier paso de algo que tenía dentro.
fn destination(source: &Path, dest_dir: Option<&Path>, ops: &[UndoOp]) -> Option<PathBuf> {
    for op in ops {
        let (from, to) = match op {
            UndoOp::Copied { src, dst, .. } => (src, dst),
            UndoOp::Moved { from, to, .. } => (from, to),
            _ => continue,
        };
        if from == source {
            return Some(to.clone());
        }
        if let Ok(rel) = from.strip_prefix(source) {
            let depth = rel.components().count();
            return to.ancestors().nth(depth).map(Path::to_path_buf);
        }
    }
    let guess = dest_dir?.join(source.file_name()?);
    ops.iter().any(|op| matches!(op, UndoOp::DirCreated { path } if *path == guess)).then_some(guess)
}

/// Traslada (o, al borrar, quita) los comentarios de los elementos del trabajo. Devuelve cuántos
/// `descript.ion` se han reescrito.
pub fn carry(plan: &CarryPlan, record: Option<&UndoRecord>) -> usize {
    let ops = record.map_or(&[][..], |r| r.ops.as_slice());
    let mut cache = Cache::default();
    for source in &plan.sources {
        if source.file_name().is_some_and(|n| n.eq_ignore_ascii_case(descript::FILE_NAME)) {
            continue;
        }
        let Some(comment) = cache.comment(source) else {
            continue;
        };
        let gone = std::fs::symlink_metadata(source).is_err();
        if plan.dest_dir.is_some() {
            let Some(dst) = destination(source, plan.dest_dir.as_deref(), ops) else {
                continue;
            };
            cache.set(&dst, Some(&comment));
        }
        if gone && (plan.moved || plan.dest_dir.is_none()) {
            cache.set(source, None);
        }
    }
    cache.save()
}

/// Mueve el comentario de `from` a `to` dentro de la misma carpeta (renombrar).
pub fn rename(from: &Path, to: &Path) {
    let mut cache = Cache::default();
    if let Some(comment) = cache.comment(from) {
        cache.set(from, None);
        cache.set(to, Some(&comment));
        cache.save();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dux_ops::{Conflict, Control, Options};
    use std::fs;

    fn run(job: Job) -> (CarryPlan, Option<UndoRecord>) {
        let plan = CarryPlan::of(&job);
        let outcome = dux_ops::run_with(job, Options::default(), &Control::default(), &mut |_| {});
        (plan, outcome.undo)
    }

    #[test]
    fn copiar_mover_conservar_ambos_y_borrar() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
        fs::create_dir_all(a.join("carpeta/sub")).unwrap();
        fs::create_dir_all(a.join("vacia")).unwrap();
        fs::create_dir(&b).unwrap();
        for n in ["uno.txt", "dos.txt", "carpeta/sub/x.txt"] {
            fs::write(a.join(n), n).unwrap();
        }
        descript::set_comment(&a, "uno.txt", Some("Primero")).unwrap();
        descript::set_comment(&a, "carpeta", Some("Una carpeta")).unwrap();
        descript::set_comment(&a, "vacia", Some("Sin nada")).unwrap();
        fs::write(b.join("uno.txt"), "ya estaba").unwrap();

        let job = Job::Copy { sources: vec![a.join("uno.txt"), a.join("carpeta"), a.join("vacia"), a.join("dos.txt")], dest_dir: b.clone(), conflict: Conflict::KeepBoth };
        let (plan, undo) = run(job);
        assert_eq!(carry(&plan, undo.as_ref()), 1);
        let d = descript::load(&b).unwrap().unwrap();
        let kept: Vec<_> = fs::read_dir(&b).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).filter(|n| n.starts_with("uno") && n != "uno.txt").collect();
        assert_eq!(kept.len(), 1, "conservar ambos crea otro nombre: {kept:?}");
        assert_eq!(d.get(&kept[0]), Some("Primero"), "el comentario sigue al nombre nuevo");
        assert_eq!(d.get("uno.txt"), None, "el que ya estaba no recibe comentario");
        assert_eq!((d.get("carpeta"), d.get("vacia")), (Some("Una carpeta"), Some("Sin nada")));
        assert_eq!(descript::load(&a).unwrap().unwrap().get("uno.txt"), Some("Primero"), "copiar no quita el origen");

        let c = tmp.path().join("c");
        fs::create_dir(&c).unwrap();
        let (plan, undo) = run(Job::Move { sources: vec![a.join("uno.txt")], dest_dir: c.clone(), conflict: Conflict::Skip });
        carry(&plan, undo.as_ref());
        assert_eq!(descript::load(&c).unwrap().unwrap().get("uno.txt"), Some("Primero"));
        assert_eq!(descript::load(&a).unwrap().unwrap().get("uno.txt"), None, "mover lo quita del origen");

        let (plan, undo) = run(Job::Delete { sources: vec![c.join("uno.txt")], to_trash: false });
        carry(&plan, undo.as_ref());
        assert!(!c.join(descript::FILE_NAME).exists(), "borrar quita el comentario y el fichero queda vacío");
    }

    #[test]
    fn renombrar() {
        let tmp = tempfile::tempdir().unwrap();
        descript::set_comment(tmp.path(), "viejo.txt", Some("nota")).unwrap();
        rename(&tmp.path().join("viejo.txt"), &tmp.path().join("nuevo.txt"));
        let d = descript::load(tmp.path()).unwrap().unwrap();
        assert_eq!((d.get("viejo.txt"), d.get("nuevo.txt")), (None, Some("nota")));
    }
}
