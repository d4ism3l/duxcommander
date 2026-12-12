//! Deshacer y rehacer.
//!
//! Cada trabajo devuelve un `UndoRecord` con lo que hizo de verdad, paso a paso. `undo` recorre
//! esos pasos del último al primero y los invierte; devuelve otro registro con los pasos que sí
//! pudo invertir, marcado como `undone`, y llamar a `undo` con ese registro los vuelve a aplicar
//! (rehacer) y devuelve de nuevo uno para deshacer.
//!
//! Garantías al deshacer:
//! - una copia solo borra ficheros que el trabajo creó y que siguen midiendo y datando lo mismo
//!   que cuando los dejó; si cambiaron, se quedan y se informa con `changed`;
//! - lo que el trabajo pisó no se puede recuperar: el paso lo lleva marcado (`overwrote`) y al
//!   deshacer se informa con `overwrite_not_restorable`; el fichero de una copia que pisó a
//!   otro no se borra, porque esa ruta ya existía antes del trabajo;
//! - mover de vuelta nunca pisa: si el sitio original está ocupado, `already_exists`;
//! - una carpeta creada solo se quita si está vacía (`not_empty` si no);
//! - un borrado definitivo no se deshace (`undo_unsupported`); uno a la papelera se restaura
//!   donde la crate `trash` sabe hacerlo (Linux y Windows) y en el resto da `undo_unsupported`.
//!
//! Un registro es un dato que guarda quien llama: `undo` actúa sobre las rutas que contiene con
//! las comprobaciones de arriba, no con más.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::control::Halt;
use crate::options::{Options, valid_name};
use crate::paths::{self, Stamp};
use crate::{Conflict, Control, Ctx, Outcome, Phase, Progress, copy, io_code, remove_path, rename_in_place, same_file_ignoring_case, trash_code};

pub const UNDO_VERSION: u32 = 1;

/// Pasos que guarda un registro como mucho. Un trabajo con más queda con `truncated` y solo se
/// pueden deshacer los primeros.
pub const MAX_UNDO_OPS: usize = 100_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UndoKind {
    Copy,
    Move,
    Delete,
    Rename,
    CreateDir,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum UndoOp {
    /// Se creó `dst` como copia de `src`; `stamp` es cómo quedó `dst`.
    Copied {
        #[serde(with = "paths::one")]
        src: PathBuf,
        #[serde(with = "paths::one")]
        dst: PathBuf,
        stamp: Stamp,
        overwrote: bool,
    },
    /// `from` pasó a ser `to` (mover o renombrar).
    Moved {
        #[serde(with = "paths::one")]
        from: PathBuf,
        #[serde(with = "paths::one")]
        to: PathBuf,
        stamp: Option<Stamp>,
        overwrote: bool,
    },
    DirCreated {
        #[serde(with = "paths::one")]
        path: PathBuf,
    },
    /// Carpeta de origen que desapareció al mover su contenido por copia.
    DirRemoved {
        #[serde(with = "paths::one")]
        path: PathBuf,
    },
    Trashed {
        #[serde(with = "paths::one")]
        path: PathBuf,
    },
    /// Enlace simbólico quitado en lugar de mandarlo a la papelera; deshacer lo vuelve a crear.
    LinkRemoved {
        #[serde(with = "paths::one")]
        path: PathBuf,
        #[serde(with = "paths::one")]
        target: PathBuf,
    },
    /// Borrado definitivo: consta, pero no se puede deshacer.
    Deleted {
        #[serde(with = "paths::one")]
        path: PathBuf,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoRecord {
    pub version: u32,
    pub kind: UndoKind,
    /// `false`: los pasos están hechos y `undo` los deshace. `true`: están deshechos y `undo`
    /// los rehace.
    pub undone: bool,
    pub ops: Vec<UndoOp>,
    /// El registro no recoge todo lo que hizo el trabajo.
    pub truncated: bool,
}

impl UndoRecord {
    /// Rutas cuyo contenido anterior pisó el trabajo y que ningún deshacer va a devolver.
    pub fn overwritten(&self) -> Vec<&Path> {
        self.ops
            .iter()
            .filter_map(|op| match op {
                UndoOp::Copied { dst, overwrote: true, .. } => Some(dst.as_path()),
                UndoOp::Moved { to, overwrote: true, .. } => Some(to.as_path()),
                _ => None,
            })
            .collect()
    }

    /// Hay al menos un paso que `undo` puede intentar en esta plataforma.
    pub fn can_undo(&self) -> bool {
        self.ops.iter().any(|op| match op {
            UndoOp::Deleted { .. } => false,
            UndoOp::Trashed { .. } => self.undone || TRASH_RESTORE,
            _ => true,
        })
    }
}

#[derive(Default)]
pub(crate) struct UndoLog {
    pub ops: Vec<UndoOp>,
    pub truncated: bool,
}

impl UndoLog {
    pub fn push(&mut self, op: UndoOp) {
        if self.ops.len() < MAX_UNDO_OPS {
            self.ops.push(op);
        } else {
            self.truncated = true;
        }
    }

    /// Un movimiento por copia que no llegó a tocar el origen fue, en la práctica, una copia:
    /// deshacerlo es borrar lo copiado, no devolverlo.
    pub fn moves_were_copies(&mut self, from: usize) {
        let tail: Vec<UndoOp> = self.ops.drain(from.min(self.ops.len())..).collect();
        for op in tail {
            match op {
                UndoOp::Moved { from, to, stamp: Some(stamp), overwrote } => self.ops.push(UndoOp::Copied { src: from, dst: to, stamp, overwrote }),
                UndoOp::DirRemoved { .. } => {}
                other => self.ops.push(other),
            }
        }
    }

    pub fn into_record(self, kind: UndoKind) -> Option<UndoRecord> {
        (!self.ops.is_empty()).then_some(UndoRecord { version: UNDO_VERSION, kind, undone: false, ops: self.ops, truncated: self.truncated })
    }
}

fn single(kind: UndoKind, op: UndoOp) -> UndoRecord {
    UndoRecord { version: UNDO_VERSION, kind, undone: false, ops: vec![op], truncated: false }
}

/// Como `rename_in_place`, validando el nombre (`invalid_name`) y devolviendo cómo deshacerlo.
pub fn rename_with_undo(path: &Path, new_name: &str) -> Result<(PathBuf, UndoRecord), String> {
    if !valid_name(new_name) {
        return Err("invalid_name".into());
    }
    let target = rename_in_place(path, new_name)?;
    let op = UndoOp::Moved { from: path.to_path_buf(), to: target.clone(), stamp: None, overwrote: false };
    Ok((target, single(UndoKind::Rename, op)))
}

/// Crea la carpeta `name` dentro de `parent` y devuelve cómo deshacerlo (se quitará solo si
/// sigue vacía). No crea carpetas intermedias ni acepta una que ya exista.
pub fn create_dir_with_undo(parent: &Path, name: &str) -> Result<(PathBuf, UndoRecord), String> {
    if !valid_name(name) {
        return Err("invalid_name".into());
    }
    let path = parent.join(name);
    fs::create_dir(&path).map_err(|e| io_code(&e))?;
    Ok((path.clone(), single(UndoKind::CreateDir, UndoOp::DirCreated { path })))
}

/// Deshace un registro (o lo rehace, si es uno de los que devuelve `undo`). Los pasos que no se
/// pueden invertir se anotan en `Progress::errors` con la ruta afectada y se sigue con el
/// resto. `Outcome::undo` es el registro contrario, con los pasos que sí se invirtieron.
pub fn undo(record: &UndoRecord, control: &Control, report: &mut dyn FnMut(&Progress)) -> Outcome {
    let mut ctx = Ctx::new(Options::default(), control, report);
    ctx.progress.phase = Phase::Running;
    ctx.progress.files_total = record.ops.len() as u64;
    ctx.emit();
    let mut kept = Vec::new();
    let mut trash = TrashList::default();
    let outcome = if record.version != UNDO_VERSION {
        ctx.fail(Path::new(""), "unsupported_version");
        Ok(())
    } else if record.undone {
        record.ops.iter().try_for_each(|op| step(&mut ctx, op, true, &mut kept, &mut trash))
    } else {
        let outcome = record.ops.iter().rev().try_for_each(|op| step(&mut ctx, op, false, &mut kept, &mut trash));
        kept.reverse();
        outcome
    };
    ctx.progress.phase = if outcome.is_err() { Phase::Cancelled } else { Phase::Done };
    ctx.progress.current.clear();
    ctx.emit();
    let inverse = (!kept.is_empty()).then_some(UndoRecord { version: UNDO_VERSION, kind: record.kind, undone: !record.undone, ops: kept, truncated: record.truncated });
    Outcome { progress: ctx.progress, undo: inverse, journal: None, aborted: false, reused_bytes: 0 }
}

fn step(ctx: &mut Ctx<'_>, op: &UndoOp, redo: bool, kept: &mut Vec<UndoOp>, trash: &mut TrashList) -> Result<(), Halt> {
    ctx.control.check()?;
    let subject = match op {
        UndoOp::Copied { dst, .. } => dst,
        UndoOp::Moved { to, .. } => to,
        UndoOp::DirCreated { path } | UndoOp::DirRemoved { path } | UndoOp::Trashed { path } | UndoOp::Deleted { path } => path,
        UndoOp::LinkRemoved { path, .. } => path,
    };
    ctx.progress.current = subject.to_string_lossy().into_owned();
    ctx.emit();
    let done = ctx.progress.files_done;
    let result = if redo { apply(ctx, op, kept) } else { revert(ctx, op, kept, trash) };
    ctx.progress.files_done = done + 1;
    result
}

fn revert(ctx: &mut Ctx<'_>, op: &UndoOp, kept: &mut Vec<UndoOp>, trash: &mut TrashList) -> Result<(), Halt> {
    match op {
        UndoOp::Copied { dst, overwrote: true, .. } => ctx.fail(dst, "overwrite_not_restorable"),
        UndoOp::Copied { dst, stamp, .. } => match Stamp::at(dst) {
            None if fs::symlink_metadata(dst).is_err() => ctx.fail(dst, "not_found"),
            Some(now) if now == *stamp => match fs::remove_file(dst) {
                Ok(()) => kept.push(op.clone()),
                Err(e) => ctx.fail_io(dst, &e),
            },
            _ => ctx.fail(dst, "changed"),
        },
        UndoOp::Moved { from, to, overwrote, .. } => match relocate(ctx, to, from)? {
            Ok(()) => {
                if *overwrote {
                    ctx.fail(to, "overwrite_not_restorable");
                }
                kept.push(UndoOp::Moved { from: from.clone(), to: to.clone(), stamp: None, overwrote: false });
            }
            Err(code) => ctx.fail(if code == "already_exists" { from } else { to }, code),
        },
        UndoOp::DirCreated { path } => match fs::symlink_metadata(path) {
            Ok(meta) if meta.is_dir() => match fs::remove_dir(path) {
                Ok(()) => kept.push(op.clone()),
                Err(e) => ctx.fail_io(path, &e),
            },
            Ok(_) => ctx.fail(path, "changed"),
            Err(e) => ctx.fail_io(path, &e),
        },
        UndoOp::DirRemoved { path } => match fs::create_dir(path) {
            Ok(()) => kept.push(op.clone()),
            Err(e) if e.kind() == ErrorKind::AlreadyExists && fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()) => kept.push(op.clone()),
            Err(e) => ctx.fail_io(path, &e),
        },
        UndoOp::Trashed { path } => match trash.restore(ctx, path)? {
            Ok(()) => kept.push(op.clone()),
            Err(code) => ctx.fail(path, code),
        },
        UndoOp::LinkRemoved { path, target } => match make_symlink(target, path) {
            Ok(()) => kept.push(op.clone()),
            Err(e) => ctx.fail_io(path, &e),
        },
        UndoOp::Deleted { path } => ctx.fail(path, "undo_unsupported"),
    }
    Ok(())
}

/// Vuelve a crear el enlace `path` hacia `target`; nunca pisa lo que haya.
#[cfg(unix)]
fn make_symlink(target: &Path, path: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, path)
}

#[cfg(not(unix))]
fn make_symlink(_target: &Path, _path: &Path) -> std::io::Result<()> {
    Err(ErrorKind::Unsupported.into())
}

fn apply(ctx: &mut Ctx<'_>, op: &UndoOp, kept: &mut Vec<UndoOp>) -> Result<(), Halt> {
    match op {
        UndoOp::Copied { src, dst, .. } => {
            if fs::symlink_metadata(dst).is_ok() {
                ctx.fail(dst, "already_exists");
                return Ok(());
            }
            let saved = std::mem::take(&mut ctx.undo);
            let copied = copy::copy_entry(ctx, src, dst, Conflict::Skip, None);
            let made = std::mem::replace(&mut ctx.undo, saved);
            kept.extend(made.ops);
            copied?;
        }
        UndoOp::Moved { from, to, .. } => match relocate(ctx, from, to)? {
            Ok(()) => kept.push(UndoOp::Moved { from: from.clone(), to: to.clone(), stamp: None, overwrote: false }),
            Err(code) => ctx.fail(if code == "already_exists" { to } else { from }, code),
        },
        UndoOp::DirCreated { path } => match fs::create_dir(path) {
            Ok(()) => kept.push(op.clone()),
            Err(e) => ctx.fail_io(path, &e),
        },
        UndoOp::DirRemoved { path } => match fs::remove_dir(path) {
            Ok(()) => kept.push(op.clone()),
            Err(e) => ctx.fail_io(path, &e),
        },
        UndoOp::Trashed { path } => match trash::delete(path) {
            Ok(()) => kept.push(op.clone()),
            Err(e) => ctx.fail(path, trash_code(&e)),
        },
        UndoOp::LinkRemoved { path, target } => match fs::read_link(path) {
            Ok(now) if now == *target => match fs::remove_file(path) {
                Ok(()) => kept.push(op.clone()),
                Err(e) => ctx.fail_io(path, &e),
            },
            Ok(_) => ctx.fail(path, "changed"),
            Err(e) if e.kind() == ErrorKind::NotFound => ctx.fail_io(path, &e),
            Err(_) => ctx.fail(path, "changed"),
        },
        UndoOp::Deleted { path } => ctx.fail(path, "undo_unsupported"),
    }
    Ok(())
}

/// Lleva `from` a `to` sin pisar nada. Entre discos, copia y luego borra el origen solo si la
/// copia salió entera.
fn relocate(ctx: &mut Ctx<'_>, from: &Path, to: &Path) -> Result<Result<(), String>, Halt> {
    if fs::symlink_metadata(from).is_err() {
        return Ok(Err("not_found".into()));
    }
    if fs::symlink_metadata(to).is_ok() && !same_file_ignoring_case(from, to) {
        return Ok(Err("already_exists".into()));
    }
    match fs::rename(from, to) {
        Ok(()) => Ok(Ok(())),
        Err(e) if e.kind() == ErrorKind::CrossesDevices => match copy_whole(ctx, from, to)? {
            Ok(()) => Ok(remove_path(from).map_err(|e| io_code(&e))),
            Err(code) => Ok(Err(code)),
        },
        Err(e) => Ok(Err(io_code(&e))),
    }
}

/// Copia `from` en `to` sin pisar nada. `move_incomplete` si algún elemento falló o se omitió
/// (cada fallo queda anotado aparte), y entonces el origen no se debe borrar.
fn copy_whole(ctx: &mut Ctx<'_>, from: &Path, to: &Path) -> Result<Result<(), String>, Halt> {
    let trouble = |ctx: &Ctx<'_>| (ctx.progress.errors.len() as u64 + ctx.progress.errors_dropped, ctx.progress.skipped);
    let before = trouble(ctx);
    let saved = std::mem::take(&mut ctx.undo);
    let copied = copy::copy_entry(ctx, from, to, Conflict::Skip, None);
    ctx.undo = saved;
    copied?;
    Ok(if trouble(ctx) == before { Ok(()) } else { Err("move_incomplete".into()) })
}

#[cfg(any(target_os = "windows", all(unix, not(target_os = "macos"), not(target_os = "ios"), not(target_os = "android"))))]
mod bin {
    use std::fs;
    use std::path::{Path, PathBuf};

    use crate::Ctx;
    use crate::control::Halt;

    pub const TRASH_RESTORE: bool = true;

    /// La papelera se lista una sola vez por llamada a `undo`.
    #[derive(Default)]
    pub struct TrashList {
        items: Option<Vec<trash::TrashItem>>,
    }

    impl TrashList {
        /// Restaura lo último que se mandó a la papelera desde `path`, si su sitio sigue libre.
        pub fn restore(&mut self, ctx: &mut Ctx<'_>, path: &Path) -> Result<Result<(), String>, Halt> {
            if fs::symlink_metadata(path).is_ok() {
                return Ok(Err("already_exists".into()));
            }
            if self.items.is_none() {
                match trash::os_limited::list() {
                    Ok(items) => self.items = Some(items),
                    Err(_) => return Ok(Err("trash_failed".into())),
                }
            }
            let Some(items) = self.items.as_mut() else { return Ok(Err("trash_failed".into())) };
            let resolved = path.parent().and_then(|dir| fs::canonicalize(dir).ok()).zip(path.file_name()).map(|(dir, name)| dir.join(name));
            let newest = items
                .iter()
                .enumerate()
                .filter(|(_, item)| {
                    let original = item.original_path();
                    original == path || Some(&original) == resolved.as_ref()
                })
                .max_by_key(|(_, item)| item.time_deleted)
                .map(|(index, _)| index);
            let Some(newest) = newest else { return Ok(Err("not_in_trash".into())) };
            let item = items.swap_remove(newest);
            if let Some(stored) = stored_on_another_device(&item, path) {
                return Ok(match super::copy_whole(ctx, &stored, path)? {
                    Ok(()) => trash::os_limited::purge_all([item]).map_err(|_| "trash_failed".to_owned()),
                    Err(code) => Err(code),
                });
            }
            Ok(trash::os_limited::restore_all([item]).map_err(|e| match e {
                trash::Error::RestoreCollision { .. } => "already_exists".to_owned(),
                _ => "trash_failed".to_owned(),
            }))
        }
    }

    /// La crate `trash` restaura con un renombrado, que falla si la papelera está en otro
    /// sistema de ficheros que el sitio original (pasa con lo borrado fuera de la carpeta
    /// personal cuando no hay papelera propia en ese disco) y deja además un fichero vacío en
    /// el destino. En ese caso se devuelve dónde guarda la papelera el contenido —según la
    /// especificación de Freedesktop, `files/<nombre>` junto a `info/<nombre>.trashinfo`— para
    /// restaurarlo copiando y purgarlo después.
    #[cfg(unix)]
    fn stored_on_another_device(item: &trash::TrashItem, path: &Path) -> Option<PathBuf> {
        use std::os::unix::fs::MetadataExt;
        let info = Path::new(&item.id);
        let stored = info.parent()?.parent()?.join("files").join(info.file_stem()?);
        let parent = path.parent()?;
        fs::create_dir_all(parent).ok()?;
        let here = fs::metadata(parent).ok()?.dev();
        let there = fs::symlink_metadata(&stored).ok()?.dev();
        (here != there).then_some(stored)
    }

    #[cfg(not(unix))]
    fn stored_on_another_device(_: &trash::TrashItem, _: &Path) -> Option<PathBuf> {
        None
    }
}

#[cfg(not(any(target_os = "windows", all(unix, not(target_os = "macos"), not(target_os = "ios"), not(target_os = "android")))))]
mod bin {
    use std::path::Path;

    use crate::Ctx;
    use crate::control::Halt;

    pub const TRASH_RESTORE: bool = false;

    #[derive(Default)]
    pub struct TrashList;

    impl TrashList {
        pub fn restore(&mut self, _: &mut Ctx<'_>, _: &Path) -> Result<Result<(), String>, Halt> {
            Ok(Err("undo_unsupported".into()))
        }
    }
}

use bin::{TRASH_RESTORE, TrashList};
