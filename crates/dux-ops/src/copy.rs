//! Copia y movimiento. Además de copiar, cada paso se anota en el diario (si lo hay) y en el
//! registro para deshacer, y al reanudar se salta lo que el diario dice que ya estaba hecho
//! después de comprobarlo contra el disco.
//!
//! Carreras con enlaces simbólicos (TOCTOU). Lo que se hace:
//! - el origen se abre sin seguir un enlace en su último componente (`O_NOFOLLOW` en Unix,
//!   apertura del punto de reanálisis en Windows) y se comprueba que lo abierto es un fichero;
//! - el temporal se crea con `create_new` (nunca atraviesa un enlace en su último componente) y
//!   al continuar uno a medias se abre igual que el origen;
//! - de cada carpeta de destino se guarda su identidad (dispositivo e inodo en Unix) y se
//!   comprueba antes de escribir en ella y antes del renombrado final: si ha pasado a ser un
//!   enlace u otra carpeta, el elemento falla con `dest_changed` y no se escribe;
//! - permisos y fecha de una carpeta de destino se ponen en Unix a través de un descriptor
//!   abierto con `O_NOFOLLOW`.
//!
//! Lo que queda sin cubrir: las comprobaciones de la carpeta van por ruta, así que entre la
//! comprobación y la apertura sigue habiendo una ventana (cerrarla exige recorrer con
//! `openat`/`renameat` sobre descriptores de carpeta); `O_NOFOLLOW` solo protege el último
//! componente, no los intermedios, ni en el origen ni en el destino; y en Windows no hay
//! identidad de carpeta, solo se comprueba que siga siendo una carpeta y no un enlace.

use std::ffi::OsString;
use std::fs::{self, File, Metadata};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::control::Halt;
use crate::journal::Rec;
use crate::options::{ConflictInfo, Decision, valid_name};
use crate::paths::Stamp;
use crate::undo::UndoOp;
use crate::{Conflict, Ctx, Phase, io_code, remove_path};

const CHUNK: usize = 1024 * 1024;
const MAX_ASKS: usize = 32;

/// Identidad de una carpeta de destino, para notar que la han cambiado por otra cosa.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DirId {
    follow: bool,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
}

impl DirId {
    /// La carpeta que da el usuario puede ser un enlace (se sigue); las que crea el trabajo no.
    pub fn read(path: &Path, follow: bool) -> Option<Self> {
        let meta = if follow { fs::metadata(path) } else { fs::symlink_metadata(path) }.ok()?;
        if !meta.is_dir() {
            return None;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            Some(Self { follow, dev: meta.dev(), ino: meta.ino() })
        }
        #[cfg(not(unix))]
        Some(Self { follow })
    }

    fn holds(&self, path: &Path) -> bool {
        Self::read(path, self.follow) == Some(*self)
    }
}

pub(crate) fn parent_intact(dst: &Path, parent: Option<DirId>) -> bool {
    match (parent, dst.parent()) {
        (Some(id), Some(dir)) => id.holds(dir),
        _ => true,
    }
}

pub(crate) fn copy_all(ctx: &mut Ctx<'_>, sources: &[PathBuf], dest_dir: &Path, conflict: Conflict) -> Result<(), Halt> {
    match ctx.planned.take().filter(|plan| plan.len() == sources.len()) {
        Some(plan) => {
            ctx.progress.files_total += plan.iter().map(|t| t.files).sum::<u64>();
            ctx.progress.bytes_total += plan.iter().map(|t| t.bytes).sum::<u64>();
        }
        None => {
            for src in sources {
                ctx.control.check()?;
                scan(ctx, src)?;
            }
        }
    }
    ctx.progress.phase = Phase::Running;
    ctx.emit();
    let root = DirId::read(dest_dir, true);
    let (mut cursor, mut seen) = (0, vec![false; sources.len()]);
    while let Some(index) = ctx.next_index(&mut cursor, &mut seen) {
        let mark = ctx.begin_item(index);
        let done = copy_one(ctx, &sources[index], dest_dir, conflict, root);
        ctx.end_item(mark, done.is_err());
        done?;
    }
    Ok(())
}

fn copy_one(ctx: &mut Ctx<'_>, src: &Path, dest_dir: &Path, conflict: Conflict, root: Option<DirId>) -> Result<(), Halt> {
    let Some(name) = src.file_name() else {
        ctx.fail(src, "invalid_source");
        return Ok(());
    };
    if let Some(code) = placement_error(src, dest_dir) {
        ctx.fail(src, code);
        return Ok(());
    }
    let target = dest_dir.join(name);
    let policy = if target == *src { Conflict::KeepBoth } else { conflict };
    copy_entry(ctx, src, &target, policy, root)
}

pub(crate) fn move_all(ctx: &mut Ctx<'_>, sources: &[PathBuf], dest_dir: &Path, conflict: Conflict) -> Result<(), Halt> {
    ctx.planned = None;
    ctx.progress.phase = Phase::Running;
    ctx.progress.files_total = sources.len() as u64;
    let root = DirId::read(dest_dir, true);
    let (mut cursor, mut seen) = (0, vec![false; sources.len()]);
    while let Some(index) = ctx.next_index(&mut cursor, &mut seen) {
        let mark = ctx.begin_item(index);
        let done = move_one(ctx, &sources[index], dest_dir, conflict, root);
        ctx.end_item(mark, done.is_err());
        done?;
    }
    Ok(())
}

fn move_one(ctx: &mut Ctx<'_>, src: &PathBuf, dest_dir: &Path, conflict: Conflict, root: Option<DirId>) -> Result<(), Halt> {
    ctx.control.check()?;
    let Some(name) = src.file_name() else {
        ctx.fail(src, "invalid_source");
        ctx.progress.files_done += 1;
        return Ok(());
    };
    ctx.progress.current = src.to_string_lossy().into_owned();
    ctx.emit();
    let target = dest_dir.join(name);
    if target == *src {
        ctx.progress.skipped += 1;
        ctx.progress.files_done += 1;
        return Ok(());
    }
    if already_moved(ctx, src, dest_dir) {
        ctx.progress.files_done += 1;
        return Ok(());
    }
    if let Some(code) = placement_error(src, dest_dir) {
        ctx.fail(src, code);
        ctx.progress.files_done += 1;
        return Ok(());
    }
    if fs::symlink_metadata(&target).is_err() {
        ctx.log(Rec::Moving { src: src.clone(), dst: target.clone() });
        match fs::rename(src, &target) {
            Ok(()) => {
                if ctx.sync {
                    fsync_dir(dest_dir);
                    fsync_parent(src);
                }
                ctx.undo.push(UndoOp::Moved { from: src.clone(), to: target, stamp: None, overwrote: false });
                ctx.progress.files_done += 1;
                return ctx.fault.item_done();
            }
            Err(e) if e.kind() == ErrorKind::CrossesDevices => {}
            Err(e) => {
                ctx.fail_io(src, &e);
                ctx.progress.files_done += 1;
                return Ok(());
            }
        }
    }
    move_by_copy(ctx, src, &target, conflict, root)?;
    ctx.progress.files_done += 1;
    Ok(())
}

/// Al reanudar: el origen ya no está y el diario explica por qué (se renombró, o se copió y se
/// borró), y lo que dice que hay en el destino sigue ahí.
fn already_moved(ctx: &mut Ctx<'_>, src: &Path, dest_dir: &Path) -> bool {
    let Some(resume) = ctx.resume.as_ref() else { return false };
    if fs::symlink_metadata(src).is_ok() {
        return false;
    }
    let direct = |dst: &Path| dst.parent() == Some(dest_dir) && dst.file_name().is_some();
    let renamed = resume.moving.get(src).filter(|dst| direct(dst) && fs::symlink_metadata(dst).is_ok()).cloned();
    let copied = resume.done.get(src).filter(|d| direct(&d.dst) && Stamp::at(&d.dst) == Some(d.dst_stamp)).map(|d| d.dst.clone());
    let merged = resume.dirs.get(src).filter(|(dst, _)| direct(dst) && fs::symlink_metadata(dst).is_ok_and(|m| m.is_dir())).cloned();
    if let Some(to) = renamed.or(copied) {
        ctx.undo.push(UndoOp::Moved { from: src.to_path_buf(), to, stamp: None, overwrote: false });
        true
    } else if let Some((to, created)) = merged {
        if created {
            ctx.undo.push(UndoOp::Moved { from: src.to_path_buf(), to, stamp: None, overwrote: false });
        } else {
            ctx.undo.truncated = true;
        }
        true
    } else {
        false
    }
}

/// Mover entre discos, o sobre un destino que ya existe: copiar y, solo si no hubo ningún
/// fallo ni omisión nuevos, borrar el origen.
fn move_by_copy(ctx: &mut Ctx<'_>, src: &Path, target: &Path, conflict: Conflict, parent: Option<DirId>) -> Result<(), Halt> {
    let before = (ctx.progress.errors.len() as u64 + ctx.progress.errors_dropped, ctx.progress.skipped);
    let counted = (ctx.progress.files_total, ctx.progress.files_done);
    let mark = ctx.undo.ops.len();
    scan(ctx, src)?;
    let was_moving = std::mem::replace(&mut ctx.moving, true);
    let copied = copy_entry(ctx, src, target, conflict, parent);
    ctx.moving = was_moving;
    let after = (ctx.progress.errors.len() as u64 + ctx.progress.errors_dropped, ctx.progress.skipped);
    ctx.progress.files_total = counted.0;
    ctx.progress.files_done = counted.1;
    if copied.is_ok() && before == after {
        match remove_path(src) {
            Ok(()) if ctx.sync => fsync_parent(src),
            Ok(()) => {}
            Err(e) => ctx.fail_io(src, &e),
        }
    } else {
        ctx.undo.moves_were_copies(mark);
    }
    copied?;
    ctx.fault.item_done()
}

fn placement_error(src: &Path, dest_dir: &Path) -> Option<&'static str> {
    let is_dir = fs::symlink_metadata(src).map(|m| m.is_dir()).unwrap_or(false);
    if !is_dir {
        return None;
    }
    let (Ok(s), Ok(d)) = (fs::canonicalize(src), fs::canonicalize(dest_dir)) else { return None };
    d.starts_with(&s).then_some("into_itself")
}

fn scan(ctx: &mut Ctx<'_>, path: &Path) -> Result<(), Halt> {
    ctx.control.check()?;
    let Ok(meta) = fs::symlink_metadata(path) else { return Ok(()) };
    if meta.is_dir() {
        let Ok(children) = fs::read_dir(path) else { return Ok(()) };
        for child in children.flatten() {
            scan(ctx, &child.path())?;
        }
    } else {
        ctx.progress.files_total += 1;
        if meta.is_file() {
            ctx.progress.bytes_total += meta.len();
        }
        if ctx.progress.files_total.is_multiple_of(512) {
            ctx.emit();
        }
    }
    Ok(())
}

pub(crate) fn copy_entry(ctx: &mut Ctx<'_>, src: &Path, dst: &Path, conflict: Conflict, parent: Option<DirId>) -> Result<(), Halt> {
    ctx.control.check()?;
    let meta = match fs::symlink_metadata(src) {
        Ok(m) => m,
        Err(e) => {
            ctx.fail_io(src, &e);
            return Ok(());
        }
    };
    if meta.is_dir() {
        return copy_dir(ctx, src, dst, &meta, conflict, parent);
    }
    ctx.progress.current = src.to_string_lossy().into_owned();
    if !meta.is_file() && !meta.file_type().is_symlink() {
        ctx.fail(src, "unsupported_type");
        ctx.progress.files_done += 1;
        return Ok(());
    }
    let size = if meta.is_file() { meta.len() } else { 0 };
    ctx.progress.current_done = 0;
    ctx.progress.current_total = size;
    let settled = |ctx: &mut Ctx<'_>| {
        ctx.progress.files_done += 1;
        ctx.progress.bytes_done += size;
        ctx.progress.current_done = size;
        ctx.emit();
    };
    if let Some((done_dst, stamp, overwrote)) = already_copied(ctx, src, dst, &meta) {
        ctx.record_copy(src, &done_dst, stamp, overwrote);
        settled(ctx);
        return Ok(());
    }
    if !parent_intact(dst, parent) {
        ctx.fail(dst, "dest_changed");
        settled(ctx);
        return Ok(());
    }
    let Some((target, overwrote)) = resolve_conflict(ctx, src, dst, &meta, conflict)? else {
        settled(ctx);
        return Ok(());
    };
    ctx.log(Rec::Start { src: src.to_path_buf(), dst: target.clone(), stamp: Stamp::of(&meta), over: overwrote });
    let result = if meta.file_type().is_symlink() { copy_symlink(src, &target).map_err(|e| io_code(&e)) } else { copy_file(ctx, src, &target, &meta, parent)? };
    match result {
        Ok(()) => finished(ctx, src, &target, &meta, overwrote),
        Err(code) => ctx.fail(src, code),
    }
    ctx.progress.files_done += 1;
    ctx.emit();
    ctx.fault.item_done()
}

/// El elemento está en su sitio: asegurar la carpeta en disco y anotarlo como terminado.
fn finished(ctx: &mut Ctx<'_>, src: &Path, target: &Path, meta: &Metadata, overwrote: bool) {
    if ctx.sync {
        fsync_parent(target);
    }
    settle(ctx, src, target, meta, overwrote);
}

/// Anota como terminado un elemento cuya carpeta ya está asegurada en disco.
pub(crate) fn settle(ctx: &mut Ctx<'_>, src: &Path, target: &Path, meta: &Metadata, overwrote: bool) {
    let Some(stamp) = Stamp::at(target) else { return };
    ctx.log(Rec::Done { src: src.to_path_buf(), dst: target.to_path_buf(), src_stamp: Stamp::of(meta), dst_stamp: stamp, over: overwrote });
    ctx.record_copy(src, target, stamp, overwrote);
}

fn sibling(candidate: &Path, expected: &Path) -> bool {
    candidate.file_name().is_some() && candidate.parent() == expected.parent()
}

/// Al reanudar: ¿este origen ya se copió? El diario solo da la pista. Se acepta si el origen
/// tiene el mismo tamaño y fecha que entonces y si el destino que nombra está en la carpeta
/// donde este trabajo lo escribiría y conserva el tamaño y la fecha con que quedó.
///
/// También cubre el corte entre el renombrado final y su anotación: sin temporal a la vista y
/// con un destino del mismo tamaño y fecha que el origen, la copia se da por hecha. Eso solo se
/// puede saber cuando se conservan las fechas.
pub(crate) fn already_copied(ctx: &mut Ctx<'_>, src: &Path, dst: &Path, meta: &Metadata) -> Option<(PathBuf, Stamp, bool)> {
    let resume = ctx.resume.as_ref()?;
    let now = Stamp::of(meta);
    if let Some(done) = resume.done.get(src)
        && sibling(&done.dst, dst)
        && done.src_stamp == now
        && Stamp::at(&done.dst) == Some(done.dst_stamp)
    {
        return Some((done.dst.clone(), done.dst_stamp, done.over));
    }
    let start = resume.started.get(src)?;
    if !ctx.preserve || !meta.is_file() || now.mtime.is_none() || !sibling(&start.dst, dst) || start.stamp != now {
        return None;
    }
    if fs::symlink_metadata(temp_path(&start.dst)).is_ok() {
        return None;
    }
    let found = Stamp::at(&start.dst).filter(|s| !s.link && s.size == now.size && s.mtime == now.mtime)?;
    let (done_dst, over) = (start.dst.clone(), start.over);
    ctx.log(Rec::Done { src: src.to_path_buf(), dst: done_dst.clone(), src_stamp: now, dst_stamp: found, over });
    Some((done_dst, found, over))
}

fn copy_dir(ctx: &mut Ctx<'_>, src: &Path, dst: &Path, meta: &Metadata, conflict: Conflict, parent: Option<DirId>) -> Result<(), Halt> {
    let mut dst = dst.to_path_buf();
    let mut created = false;
    let resumed = ctx.resume.as_ref().and_then(|r| r.dirs.get(src)).filter(|(d, _)| sibling(d, &dst) && fs::symlink_metadata(d).is_ok_and(|m| m.is_dir())).cloned();
    if let Some((known, was_created)) = resumed {
        dst = known;
        created = was_created;
    } else {
        if !parent_intact(&dst, parent) {
            ctx.fail(&dst, "dest_changed");
            return Ok(());
        }
        match fs::symlink_metadata(&dst) {
            Ok(existing) if existing.is_dir() => {
                if conflict == Conflict::KeepBoth && same_path(src, &dst) {
                    dst = free_name(&dst);
                    if let Err(e) = fs::create_dir(&dst) {
                        ctx.fail_io(&dst, &e);
                        return Ok(());
                    }
                    created = true;
                }
            }
            Ok(_) => {
                ctx.fail(&dst, "type_mismatch");
                return Ok(());
            }
            Err(_) => {
                if let Err(e) = fs::create_dir(&dst) {
                    ctx.fail_io(&dst, &e);
                    return Ok(());
                }
                created = true;
            }
        }
        ctx.log(Rec::Dir { src: src.to_path_buf(), dst: dst.clone(), created });
    }
    if created {
        ctx.undo.push(UndoOp::DirCreated { path: dst.clone() });
    }
    let Some(id) = DirId::read(&dst, false) else {
        ctx.fail(&dst, "dest_changed");
        return Ok(());
    };
    let children = match fs::read_dir(src) {
        Ok(c) => c,
        Err(e) => {
            ctx.fail_io(src, &e);
            return Ok(());
        }
    };
    let threads = ctx.small_threads();
    let mut small = Vec::new();
    for child in children.flatten() {
        let (path, target) = (child.path(), dst.join(child.file_name()));
        let meta = if threads > 1 { fs::symlink_metadata(&path).ok().filter(crate::small::fits) } else { None };
        let Some(meta) = meta else {
            crate::small::run(ctx, &mut small, &dst, Some(id))?;
            copy_entry(ctx, &path, &target, conflict, Some(id))?;
            continue;
        };
        if small.len() >= crate::small::FLUSH || crate::small::clashes(&small, &target) || fs::symlink_metadata(&target).is_ok() {
            crate::small::run(ctx, &mut small, &dst, Some(id))?;
        }
        if let Some(task) = crate::small::prepare(ctx, &path, &target, meta, conflict, Some(id))? {
            small.push(task);
        }
    }
    crate::small::run(ctx, &mut small, &dst, Some(id))?;
    if ctx.preserve && id.holds(&dst) {
        stamp_dir(&dst, meta);
    }
    if ctx.moving {
        ctx.undo.push(UndoOp::DirRemoved { path: src.to_path_buf() });
    }
    Ok(())
}

#[cfg(unix)]
fn stamp_dir(dst: &Path, meta: &Metadata) {
    use std::os::unix::fs::OpenOptionsExt;
    let Ok(dir) = File::options().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY).open(dst) else { return };
    let _ = dir.set_permissions(meta.permissions());
    if let Ok(time) = meta.modified() {
        let _ = dir.set_modified(time);
    }
}

#[cfg(not(unix))]
fn stamp_dir(dst: &Path, meta: &Metadata) {
    let _ = fs::set_permissions(dst, meta.permissions());
    if let (Ok(time), Ok(dir)) = (meta.modified(), File::open(dst)) {
        let _ = dir.set_modified(time);
    }
}

fn same_path(a: &Path, b: &Path) -> bool {
    a == b || matches!((fs::canonicalize(a), fs::canonicalize(b)), (Ok(x), Ok(y)) if x == y)
}

/// Decide dónde escribir cuando el destino ya existe: la ruta y si pisa algo. `None` significa
/// omitir.
pub(crate) fn resolve_conflict(ctx: &mut Ctx<'_>, src: &Path, dst: &Path, src_meta: &Metadata, conflict: Conflict) -> Result<Option<(PathBuf, bool)>, Halt> {
    let mut dst = dst.to_path_buf();
    for _ in 0..MAX_ASKS {
        let Ok(existing) = fs::symlink_metadata(&dst) else { return Ok(Some((dst, false))) };
        if existing.is_dir() {
            ctx.fail(&dst, "type_mismatch");
            return Ok(None);
        }
        let decision = match conflict {
            Conflict::Skip => Decision::Skip,
            Conflict::Overwrite => Decision::Overwrite,
            Conflict::KeepBoth => Decision::KeepBoth,
            Conflict::OverwriteOlder => {
                let newer = matches!((src_meta.modified(), existing.modified()), (Ok(s), Ok(d)) if s > d);
                if newer && !same_path(src, &dst) { Decision::Overwrite } else { Decision::Skip }
            }
            Conflict::Ask => ask(ctx, src, &dst, src_meta, &existing),
        };
        match decision {
            Decision::Skip => {
                ctx.progress.skipped += 1;
                return Ok(None);
            }
            Decision::Overwrite if same_path(src, &dst) => {
                ctx.fail(src, "same_file");
                return Ok(None);
            }
            Decision::Overwrite => return Ok(Some((dst, true))),
            Decision::KeepBoth => return Ok(Some((free_name(&dst), false))),
            Decision::Rename(name) => {
                if !valid_name(&name) {
                    ctx.fail(src, "invalid_name");
                    return Ok(None);
                }
                dst = dst.with_file_name(name);
            }
            Decision::Cancel => return Err(Halt::Cancelled),
        }
    }
    ctx.fail(&dst, "already_exists");
    Ok(None)
}

fn ask(ctx: &mut Ctx<'_>, src: &Path, dst: &Path, src_meta: &Metadata, existing: &Metadata) -> Decision {
    if let Some(decision) = &ctx.sticky {
        return decision.clone();
    }
    let Some(callback) = ctx.ask.as_mut() else { return Decision::Skip };
    let answer = callback(&ConflictInfo {
        src: src.to_path_buf(),
        dst: dst.to_path_buf(),
        src_size: src_meta.len(),
        dst_size: existing.len(),
        src_modified: src_meta.modified().ok(),
        dst_modified: existing.modified().ok(),
    });
    if answer.apply_to_all && matches!(answer.decision, Decision::Skip | Decision::Overwrite | Decision::KeepBoth) {
        ctx.sticky = Some(answer.decision.clone());
    }
    answer.decision
}

/// `informe.txt` → `informe (2).txt`, `informe (3).txt`… el primero que no exista.
pub(crate) fn free_name(path: &Path) -> PathBuf {
    let dir = path.parent().unwrap_or(Path::new(""));
    let stem = path.file_stem().unwrap_or_default();
    let ext = path.extension();
    for n in 2u32.. {
        let mut name = OsString::from(stem);
        name.push(format!(" ({n})"));
        if let Some(ext) = ext {
            name.push(".");
            name.push(ext);
        }
        let candidate = dir.join(name);
        if fs::symlink_metadata(&candidate).is_err() {
            return candidate;
        }
    }
    unreachable!()
}

pub(crate) fn temp_path(target: &Path) -> PathBuf {
    let mut name = OsString::from(".");
    name.push(target.file_name().unwrap_or_default());
    name.push(".duxpart");
    target.with_file_name(name)
}

/// `fsync` de una carpeta, para que un renombrado o un fichero nuevo sobrevivan a un corte. En
/// Windows una carpeta no se puede abrir como fichero con `std` y no se hace nada.
pub(crate) fn fsync_dir(dir: &Path) {
    #[cfg(unix)]
    if let Ok(handle) = File::open(dir) {
        let _ = handle.sync_all();
    }
    #[cfg(not(unix))]
    let _ = dir;
}

fn fsync_parent(path: &Path) {
    if let Some(dir) = path.parent() {
        fsync_dir(dir);
    }
}

/// Al reanudar: desde qué byte se puede continuar el temporal de este fichero. Solo si el
/// origen mide y data lo mismo que cuando se empezó, el destino es el mismo y el temporal es un
/// fichero normal que llega al menos hasta el último punto anotado.
fn resume_offset(ctx: &mut Ctx<'_>, src: &Path, target: &Path, tmp: &Path, meta: &Metadata) -> u64 {
    let Some(start) = ctx.resume.as_mut().and_then(|r| r.started.remove(src)) else { return 0 };
    let usable = start.bytes > 0
        && start.bytes <= meta.len()
        && start.dst == target
        && start.stamp == Stamp::of(meta)
        && fs::symlink_metadata(tmp).is_ok_and(|m| m.is_file() && m.len() >= start.bytes);
    if usable { start.bytes } else { 0 }
}

/// Copia a un temporal y lo renombra al final. Si se cancela o falla, el temporal se borra y
/// el destino queda como estaba. Si el trabajo se aborta (corte simulado), todo se queda tal
/// cual para poder reanudar.
/// Si el fichero ocupa en disco claramente menos que su tamaño (tiene huecos): su copia se hace
/// dispersa aunque no se pida, como `cp --sparse=auto`.
#[cfg(unix)]
pub(crate) fn is_sparse(meta: &Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    meta.is_file() && meta.len() >= 64 * 1024 && meta.blocks().saturating_mul(512) < meta.len() / 8 * 7
}

#[cfg(not(unix))]
pub(crate) fn is_sparse(_meta: &Metadata) -> bool {
    false
}

fn copy_file(ctx: &mut Ctx<'_>, src: &Path, target: &Path, meta: &Metadata, parent: Option<DirId>) -> Result<Result<(), String>, Halt> {
    let tmp = temp_path(target);
    let start_bytes = ctx.progress.bytes_done;
    let offset = resume_offset(ctx, src, target, &tmp, meta);
    if offset == 0 {
        let _ = fs::remove_file(&tmp);
    }
    let result = match write_temp(ctx, src, &tmp, meta, offset) {
        Err(Halt::Cancelled) => {
            let _ = fs::remove_file(&tmp);
            return Err(Halt::Cancelled);
        }
        Err(Halt::Aborted) => return Err(Halt::Aborted),
        Ok(Ok(())) if !parent_intact(target, parent) => Err("dest_changed".to_owned()),
        Ok(Ok(())) => fs::rename(&tmp, target).map_err(|e| io_code(&e)),
        Ok(Err(code)) => Err(code),
    };
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
        ctx.progress.bytes_done = start_bytes + meta.len();
    }
    Ok(result)
}

#[cfg(unix)]
fn no_follow(options: &mut fs::OpenOptions) {
    use std::os::unix::fs::OpenOptionsExt;
    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
}

#[cfg(windows)]
fn no_follow(options: &mut fs::OpenOptions) {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
}

#[cfg(not(any(unix, windows)))]
fn no_follow(_: &mut fs::OpenOptions) {}

fn open_code(e: &std::io::Error) -> String {
    #[cfg(unix)]
    if matches!(e.raw_os_error(), Some(libc::ELOOP) | Some(libc::EMLINK)) {
        return "symlink_not_followed".into();
    }
    io_code(e)
}

/// Abre un fichero que ya debería existir sin seguir un enlace en su último componente y
/// comprueba que lo abierto es un fichero normal.
fn open_plain(path: &Path, options: &mut fs::OpenOptions) -> Result<File, String> {
    no_follow(options);
    let file = options.open(path).map_err(|e| open_code(&e))?;
    let meta = file.metadata().map_err(|e| io_code(&e))?;
    if meta.file_type().is_symlink() {
        return Err("symlink_not_followed".into());
    }
    if !meta.is_file() {
        return Err("unsupported_type".into());
    }
    Ok(file)
}

pub(crate) fn open_source(path: &Path) -> Result<File, String> {
    open_plain(path, File::options().read(true))
}

pub(crate) fn create_temp(tmp: &Path, meta: &Metadata, preserve: bool) -> Result<File, String> {
    let mut options = File::options();
    options.read(true).write(true).create_new(true);
    no_follow(&mut options);
    #[cfg(unix)]
    if preserve {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    #[cfg(windows)]
    if preserve {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
        options.attributes(meta.file_attributes() & FILE_ATTRIBUTE_HIDDEN);
    }
    let _ = (meta, preserve);
    options.open(tmp).map_err(|e| open_code(&e))
}

fn hash_matches(ctx: &mut Ctx<'_>, file: &mut File, expected: blake3::Hash, buf: &mut [u8]) -> Result<Result<bool, String>, Halt> {
    if let Err(e) = file.seek(SeekFrom::Start(0)) {
        return Ok(Err(io_code(&e)));
    }
    let mut hasher = blake3::Hasher::new();
    loop {
        ctx.control.check()?;
        match file.read(buf) {
            Ok(0) => break,
            Ok(n) => hasher.update(&buf[..n]),
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Ok(Err(io_code(&e))),
        };
    }
    Ok(Ok(hasher.finalize() == expected))
}

macro_rules! item_try {
    ($value:expr) => {
        match $value {
            Ok(value) => value,
            Err(e) => return Ok(Err(io_code(&e))),
        }
    };
}

/// Escribe el temporal con el búfer del trabajo, que se reutiliza de un fichero a otro.
fn write_temp(ctx: &mut Ctx<'_>, src: &Path, tmp: &Path, meta: &Metadata, offset: u64) -> Result<Result<(), String>, Halt> {
    let chunk = CHUNK.min(meta.len().max(1) as usize).max(64 * 1024);
    let chunk = ctx.limiter.as_ref().map_or(chunk, |l| l.chunk(chunk));
    let mut buf = std::mem::take(&mut ctx.buf);
    if buf.len() < chunk {
        buf.resize(chunk, 0);
    }
    let result = write_temp_with(ctx, src, tmp, meta, offset, &mut buf[..chunk]);
    ctx.buf = buf;
    result
}

fn write_temp_with(ctx: &mut Ctx<'_>, src: &Path, tmp: &Path, meta: &Metadata, offset: u64, buf: &mut [u8]) -> Result<Result<(), String>, Halt> {
    let mut input = match open_source(src) {
        Ok(f) => f,
        Err(code) => return Ok(Err(code)),
    };
    let opened = if offset > 0 { open_plain(tmp, File::options().read(true).write(true)) } else { create_temp(tmp, meta, ctx.preserve) };
    let mut output = match opened {
        Ok(f) => f,
        Err(code) => return Ok(Err(code)),
    };
    let mut hasher = ctx.verify.then(blake3::Hasher::new);
    let mut pos = 0u64;

    if offset > 0 {
        item_try!(output.set_len(offset));
        item_try!(output.seek(SeekFrom::Start(offset)));
        if let Some(hasher) = hasher.as_mut() {
            while pos < offset {
                ctx.control.check()?;
                let want = buf.len().min((offset - pos) as usize);
                match input.read(&mut buf[..want]) {
                    Ok(0) => return Ok(Err("source_changed".into())),
                    Ok(n) => {
                        hasher.update(&buf[..n]);
                        pos += n as u64;
                    }
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(e) => return Ok(Err(io_code(&e))),
                }
            }
        } else {
            item_try!(input.seek(SeekFrom::Start(offset)));
            pos = offset;
        }
        ctx.progress.bytes_done += offset;
        ctx.progress.current_done = offset;
        ctx.reused_bytes += offset;
        ctx.log(Rec::Part { src: src.to_path_buf(), bytes: offset });
    }

    let sparse = ctx.sparse || is_sparse(meta);
    let mut fast = hasher.is_none() && ctx.limiter.is_none() && !sparse;
    let mut hole = false;
    let mut since_checkpoint = 0u64;
    loop {
        ctx.control.check()?;
        if fast {
            match crate::small::range_chunk(&input, &output, buf.len()) {
                Some(Ok(0)) => break,
                Some(Ok(n)) => {
                    pos += n as u64;
                    ctx.progress.bytes_done += n as u64;
                    ctx.progress.current_done = pos;
                    ctx.emit();
                    since_checkpoint += n as u64;
                    if ctx.journal.is_some() && since_checkpoint >= ctx.checkpoint {
                        since_checkpoint = 0;
                        if ctx.sync {
                            item_try!(output.sync_data());
                        }
                        ctx.log(Rec::Part { src: src.to_path_buf(), bytes: pos });
                        if let Some(journal) = ctx.journal.as_mut() {
                            journal.flush();
                        }
                    }
                    ctx.fault.wrote(n as u64)?;
                    continue;
                }
                Some(Err(e)) if pos > offset || !crate::small::range_unsupported(&e) => return Ok(Err(io_code(&e))),
                _ => {
                    fast = false;
                    continue;
                }
            }
        }
        let n = match input.read(buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Ok(Err(io_code(&e))),
        };
        if let Some(limiter) = ctx.limiter.as_mut() {
            limiter.take(n as u64, ctx.control)?;
        }
        let data = &buf[..n];
        if let Some(hasher) = hasher.as_mut() {
            hasher.update(data);
        }
        hole = sparse && data.iter().all(|byte| *byte == 0);
        if hole {
            item_try!(output.seek(SeekFrom::Current(n as i64)));
        } else {
            item_try!(output.write_all(data));
        }
        pos += n as u64;
        ctx.progress.bytes_done += n as u64;
        ctx.progress.current_done = pos;
        ctx.emit();
        since_checkpoint += n as u64;
        if ctx.journal.is_some() && since_checkpoint >= ctx.checkpoint {
            since_checkpoint = 0;
            if hole {
                item_try!(output.set_len(pos));
            }
            if ctx.sync {
                item_try!(output.sync_data());
            }
            ctx.log(Rec::Part { src: src.to_path_buf(), bytes: pos });
            if let Some(journal) = ctx.journal.as_mut() {
                journal.flush();
            }
        }
        ctx.fault.wrote(n as u64)?;
    }
    if hole {
        item_try!(output.set_len(pos));
    }
    if let Some(hasher) = hasher {
        if ctx.fault.corrupt && pos > 0 {
            item_try!(output.seek(SeekFrom::Start(0)));
            let mut first = [0u8; 1];
            item_try!(output.read_exact(&mut first));
            item_try!(output.seek(SeekFrom::Start(0)));
            item_try!(output.write_all(&[!first[0]]));
        }
        match hash_matches(ctx, &mut output, hasher.finalize(), buf)? {
            Ok(true) => {}
            Ok(false) => return Ok(Err("verify_failed".into())),
            Err(code) => return Ok(Err(code)),
        }
    }
    if ctx.preserve {
        let _ = output.set_permissions(meta.permissions());
        if let Ok(time) = meta.modified() {
            let _ = output.set_modified(time);
        }
    }
    if ctx.sync {
        item_try!(output.sync_all());
    }
    Ok(output.flush().map_err(|e| io_code(&e)))
}

#[cfg(unix)]
fn copy_symlink(src: &Path, target: &Path) -> std::io::Result<()> {
    let link = fs::read_link(src)?;
    if fs::symlink_metadata(target).is_ok() {
        fs::remove_file(target)?;
    }
    std::os::unix::fs::symlink(link, target)
}

#[cfg(windows)]
fn copy_symlink(src: &Path, target: &Path) -> std::io::Result<()> {
    let link = fs::read_link(src)?;
    if fs::symlink_metadata(target).is_ok() {
        fs::remove_file(target)?;
    }
    if fs::metadata(src).map(|m| m.is_dir()).unwrap_or(false) {
        std::os::windows::fs::symlink_dir(link, target)
    } else {
        std::os::windows::fs::symlink_file(link, target)
    }
}
