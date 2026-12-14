//! Ficheros pequeños de una carpeta copiados por varios hilos a la vez.
//!
//! El hilo del trabajo prepara cada fichero como lo haría de uno en uno: comprueba si ya se
//! copió al reanudar, que la carpeta de destino siga siendo la misma, resuelve el conflicto
//! (las preguntas van en serie, desde este hilo) y anota el inicio en el diario. Los hilos solo
//! escriben el temporal, ponen atributos, hacen su `fsync` y lo renombran. Al volver cada uno,
//! el hilo del trabajo lleva el progreso; al terminar el grupo asegura la carpeta con un solo
//! `fsync` y anota los terminados en el diario y en el registro para deshacer, así que sigue
//! habiendo un único escritor de ambos.

use std::fs::{self, File, Metadata};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;

use crate::control::{Control, Halt};
use crate::copy::{DirId, already_copied, create_temp, fsync_dir, open_source, parent_intact, resolve_conflict, settle, temp_path};
use crate::journal::Rec;
use crate::paths::Stamp;
use crate::{Conflict, Ctx, io_code};

/// Tamaño máximo de un fichero que va por los hilos.
pub(crate) const SMALL: u64 = 1024 * 1024;
/// Ficheros que se preparan antes de mandarlos a los hilos.
pub(crate) const FLUSH: usize = 256;
const CHUNK: usize = 256 * 1024;

pub(crate) struct Task {
    src: PathBuf,
    target: PathBuf,
    meta: Metadata,
    overwrote: bool,
}

/// Un fichero normal pequeño y sin huecos.
pub(crate) fn fits(meta: &Metadata) -> bool {
    meta.is_file() && meta.len() <= SMALL && !crate::copy::is_sparse(meta)
}

/// El destino ya está reservado por un fichero del grupo aún sin escribir. Con esto, o con un
/// destino que ya existe, hay que vaciar el grupo antes para que el conflicto se resuelva contra
/// lo que hay en disco.
pub(crate) fn clashes(tasks: &[Task], target: &Path) -> bool {
    tasks.iter().any(|t| t.target == target)
}

/// Lo que haría `copy_entry` antes de escribir. `None` si el fichero ya quedó resuelto aquí
/// (ya copiado, carpeta cambiada u omitido).
pub(crate) fn prepare(ctx: &mut Ctx<'_>, src: &Path, dst: &Path, meta: Metadata, conflict: Conflict, parent: Option<DirId>) -> Result<Option<Task>, Halt> {
    ctx.control.check()?;
    ctx.progress.current = src.to_string_lossy().into_owned();
    let size = meta.len();
    let settled = |ctx: &mut Ctx<'_>| {
        ctx.progress.files_done += 1;
        ctx.progress.bytes_done += size;
        ctx.progress.current_done = size;
        ctx.progress.current_total = size;
        ctx.emit();
    };
    if let Some((done_dst, stamp, overwrote)) = already_copied(ctx, src, dst, &meta) {
        ctx.record_copy(src, &done_dst, stamp, overwrote);
        settled(ctx);
        return Ok(None);
    }
    if !parent_intact(dst, parent) {
        ctx.fail(dst, "dest_changed");
        settled(ctx);
        return Ok(None);
    }
    let Some((target, overwrote)) = resolve_conflict(ctx, src, dst, &meta, conflict)? else {
        settled(ctx);
        return Ok(None);
    };
    ctx.log(Rec::Start { src: src.to_path_buf(), dst: target.clone(), stamp: Stamp::of(&meta), over: overwrote });
    Ok(Some(Task { src: src.to_path_buf(), target, meta, overwrote }))
}

/// Copia el grupo con los hilos del trabajo y lo deja vacío.
pub(crate) fn run(ctx: &mut Ctx<'_>, tasks: &mut Vec<Task>, dir: &Path, parent: Option<DirId>) -> Result<(), Halt> {
    if tasks.is_empty() {
        return Ok(());
    }
    let work = std::mem::take(tasks);
    let threads = ctx.small_threads.clamp(1, work.len());
    let (control, preserve, sync) = (ctx.control, ctx.preserve, ctx.sync);
    let next = AtomicUsize::new(0);
    let mut done = Vec::with_capacity(work.len());
    let mut halt = None;
    std::thread::scope(|scope| {
        let (tx, rx) = mpsc::channel::<(usize, Result<Result<(), String>, Halt>)>();
        for _ in 0..threads {
            let (tx, work, next) = (tx.clone(), &work, &next);
            scope.spawn(move || {
                let mut buf = Vec::new();
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(task) = work.get(index) else { break };
                    let result = copy_small(task, parent, preserve, sync, control, &mut buf);
                    let stop = result.is_err();
                    if tx.send((index, result)).is_err() || stop {
                        break;
                    }
                }
            });
        }
        drop(tx);
        for (index, result) in rx {
            let task = &work[index];
            match result {
                Ok(Ok(())) => done.push(index),
                Ok(Err(code)) => ctx.fail(&task.src, code),
                Err(h) => {
                    halt.get_or_insert(h);
                    next.store(work.len(), Ordering::Relaxed);
                    continue;
                }
            }
            ctx.progress.current = task.src.to_string_lossy().into_owned();
            ctx.progress.current_done = task.meta.len();
            ctx.progress.current_total = task.meta.len();
            ctx.progress.files_done += 1;
            ctx.progress.bytes_done += task.meta.len();
            ctx.emit();
        }
    });
    if sync && !done.is_empty() {
        fsync_dir(dir);
    }
    done.sort_unstable();
    for index in done {
        let task = &work[index];
        settle(ctx, &task.src, &task.target, &task.meta, task.overwrote);
    }
    halt.map_or(Ok(()), Err)
}

/// Escribe el temporal y lo renombra. Si se cancela o falla, el temporal se borra.
fn copy_small(task: &Task, parent: Option<DirId>, preserve: bool, sync: bool, control: &Control, buf: &mut Vec<u8>) -> Result<Result<(), String>, Halt> {
    control.check()?;
    let tmp = temp_path(&task.target);
    let _ = fs::remove_file(&tmp);
    let result = match write_small(task, &tmp, preserve, sync, control, buf) {
        Err(h) => {
            let _ = fs::remove_file(&tmp);
            return Err(h);
        }
        Ok(Ok(())) if !parent_intact(&task.target, parent) => Err("dest_changed".to_owned()),
        Ok(Ok(())) => fs::rename(&tmp, &task.target).map_err(|e| io_code(&e)),
        Ok(Err(code)) => Err(code),
    };
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    Ok(result)
}

fn write_small(task: &Task, tmp: &Path, preserve: bool, sync: bool, control: &Control, buf: &mut Vec<u8>) -> Result<Result<(), String>, Halt> {
    let mut input = match open_source(&task.src) {
        Ok(f) => f,
        Err(code) => return Ok(Err(code)),
    };
    let mut output = match create_temp(tmp, &task.meta, preserve) {
        Ok(f) => f,
        Err(code) => return Ok(Err(code)),
    };
    let mut fast = true;
    let mut written = 0u64;
    loop {
        if fast {
            match range_chunk(&input, &output, CHUNK) {
                Some(Ok(0)) => break,
                Some(Ok(n)) => {
                    written += n as u64;
                    continue;
                }
                Some(Err(e)) if written > 0 || !range_unsupported(&e) => return Ok(Err(io_code(&e))),
                _ => fast = false,
            }
        }
        if buf.len() < CHUNK {
            buf.resize(CHUNK, 0);
        }
        let n = match input.read(&mut buf[..CHUNK]) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Ok(Err(io_code(&e))),
        };
        if let Err(e) = output.write_all(&buf[..n]) {
            return Ok(Err(io_code(&e)));
        }
        written += n as u64;
        control.check()?;
    }
    if preserve {
        let _ = output.set_permissions(task.meta.permissions());
        if let Ok(time) = task.meta.modified() {
            let _ = output.set_modified(time);
        }
    }
    if sync && let Err(e) = output.sync_all() {
        return Ok(Err(io_code(&e)));
    }
    Ok(output.flush().map_err(|e| io_code(&e)))
}

/// Copia hasta `len` bytes de `input` a `output` dentro del núcleo, desde la posición actual de
/// los dos. `None` donde no existe.
#[cfg(target_os = "linux")]
pub(crate) fn range_chunk(input: &File, output: &File, len: usize) -> Option<std::io::Result<usize>> {
    use std::os::fd::AsRawFd;
    loop {
        // SAFETY: descriptores abiertos y válidos durante la llamada; sin desplazamientos
        // explícitos, el núcleo avanza los de los propios ficheros.
        let n = unsafe { libc::copy_file_range(input.as_raw_fd(), std::ptr::null_mut(), output.as_raw_fd(), std::ptr::null_mut(), len, 0) };
        if n >= 0 {
            return Some(Ok(n as usize));
        }
        let e = std::io::Error::last_os_error();
        if e.kind() != ErrorKind::Interrupted {
            return Some(Err(e));
        }
    }
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn range_chunk(_input: &File, _output: &File, _len: usize) -> Option<std::io::Result<usize>> {
    None
}

/// El sistema de ficheros o el núcleo no admiten la copia dentro del núcleo entre estos dos.
pub(crate) fn range_unsupported(e: &std::io::Error) -> bool {
    #[cfg(target_os = "linux")]
    {
        matches!(e.raw_os_error(), Some(libc::EXDEV | libc::ENOSYS | libc::EINVAL | libc::EOPNOTSUPP | libc::EPERM | libc::EBADF))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = e;
        true
    }
}
