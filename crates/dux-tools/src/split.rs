//! Partir un fichero en trozos (`nombre.001`, `nombre.002`…) con un `nombre.crc` al estilo de
//! Total Commander, y volver a unirlos comprobando tamaño y CRC32.
//!
//! Cada trozo y el fichero unido se escriben en un temporal y solo toman su nombre al terminar.
//! El `.crc` es entrada no confiable: el nombre que declara debe ser un único componente válido
//! y el tamaño declarado solo se compara, nunca se usa para reservar memoria.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use crate::fsutil::{BLOCK, TempFile, check, exists, read_capped, read_full};
use crate::rename::validate_name;
use crate::{Progress, ToolError};

/// Tope de trozos, tanto al partir como al unir.
pub const MAX_PARTS: u64 = 9_999;
const MAX_CRC_FILE_BYTES: u64 = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SplitOptions {
    /// Tamaño de cada trozo en bytes; el último puede ser menor.
    pub part_size: u64,
    pub overwrite: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SplitResult {
    pub parts: Vec<PathBuf>,
    pub crc_file: PathBuf,
    pub size: u64,
    pub crc32: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoinResult {
    pub path: PathBuf,
    pub size: u64,
    pub crc32: u32,
    pub parts: usize,
    /// Había `.crc` y el tamaño y el CRC32 coinciden. Sin `.crc` se une sin poder comprobar.
    pub verified: bool,
}

/// Contenido de un `.crc` de Total Commander.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrcInfo {
    pub filename: String,
    pub size: u64,
    pub crc32: u32,
}

pub fn format_crc_file(info: &CrcInfo) -> String {
    format!(
        "filename={}\r\nsize={}\r\ncrc32={:08X}\r\n",
        info.filename, info.size, info.crc32
    )
}

/// Lee un `.crc`. Falla con `invalid_crc_file` si falta un campo o no se entiende, y con
/// `invalid_name` si el nombre declarado no es un nombre de fichero simple y válido.
pub fn parse_crc_file(text: &str) -> Result<CrcInfo, ToolError> {
    let (mut filename, mut size, mut crc32) = (None, None, None);
    for line in text.trim_start_matches('\u{feff}').lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key.trim().to_ascii_lowercase().as_str() {
            "filename" => filename = Some(value.trim_end_matches('\r').to_string()),
            "size" => size = value.trim().parse::<u64>().ok(),
            "crc32" => crc32 = u32::from_str_radix(value.trim(), 16).ok(),
            _ => {}
        }
    }
    let (Some(filename), Some(size), Some(crc32)) = (filename, size, crc32) else {
        return Err(ToolError::Invalid("invalid_crc_file"));
    };
    validate_name(&filename).map_err(|_| ToolError::Invalid("invalid_name"))?;
    Ok(CrcInfo {
        filename,
        size,
        crc32,
    })
}

fn with_suffix(dir: &Path, stem: &OsString, suffix: &str) -> PathBuf {
    let mut name = stem.clone();
    name.push(".");
    name.push(suffix);
    dir.join(name)
}

fn part_path(dir: &Path, stem: &OsString, number: u64) -> PathBuf {
    with_suffix(dir, stem, &format!("{number:03}"))
}

pub(crate) fn same_location(a: &Path, b: &Path) -> bool {
    let canonical = |p: &Path| {
        p.parent()
            .and_then(|d| fs::canonicalize(d).ok())
            .zip(p.file_name().map(|n| n.to_string_lossy().to_lowercase()))
    };
    a == b || canonical(a).is_some_and(|x| Some(x) == canonical(b))
}

/// Copia hasta `limit` bytes de `source` a `dest`, por bloques, y devuelve cuántos copió.
fn copy_limited(
    source: &mut File,
    dest: &mut File,
    limit: u64,
    crc: &mut crc32fast::Hasher,
    cancel: &AtomicBool,
    on_bytes: &mut dyn FnMut(u64),
) -> Result<u64, ToolError> {
    let mut buf = vec![0u8; BLOCK.min(usize::try_from(limit).unwrap_or(BLOCK)).max(1)];
    let mut copied = 0u64;
    while copied < limit {
        check(cancel)?;
        let want = usize::try_from(limit - copied)
            .unwrap_or(buf.len())
            .min(buf.len());
        let n = read_full(source, &mut buf[..want])?;
        if n == 0 {
            break;
        }
        crc.update(&buf[..n]);
        dest.write_all(&buf[..n])?;
        copied += n as u64;
        on_bytes(n as u64);
    }
    Ok(copied)
}

/// Parte `source` en trozos de `part_size` bytes dentro de `dest_dir` y escribe el `.crc`.
/// Sin `overwrite`, si ya existe alguno de los nombres de salida no se escribe nada. Si falla o
/// se cancela a mitad, se borran los trozos que se habían creado.
pub fn split_file(
    source: &Path,
    dest_dir: &Path,
    opts: &SplitOptions,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(&Progress),
) -> Result<SplitResult, ToolError> {
    if opts.part_size == 0 {
        return Err(ToolError::Invalid("invalid_size"));
    }
    let meta = fs::metadata(source)?;
    if !meta.is_file() {
        return Err(ToolError::Invalid("not_a_file"));
    }
    let filename = source
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or(ToolError::Invalid("unsupported_name"))?;
    if filename.contains(['\n', '\r']) {
        return Err(ToolError::Invalid("unsupported_name"));
    }
    let stem = source
        .file_stem()
        .ok_or(ToolError::Invalid("unsupported_name"))?
        .to_os_string();
    let count = meta.len().div_ceil(opts.part_size).max(1);
    if count > MAX_PARTS {
        return Err(ToolError::Invalid("too_many_parts"));
    }
    let crc_file = with_suffix(dest_dir, &stem, "crc");
    let planned: Vec<PathBuf> = (1..=count).map(|n| part_path(dest_dir, &stem, n)).collect();
    for target in planned.iter().chain([&crc_file]) {
        if same_location(target, source) {
            return Err(ToolError::Invalid("invalid_target"));
        }
        if !opts.overwrite && exists(target) {
            return Err(ToolError::AlreadyExists);
        }
    }

    let mut state = Progress {
        files_total: count,
        bytes_total: meta.len(),
        ..Default::default()
    };
    progress(&state);
    let mut created: Vec<PathBuf> = Vec::new();
    let mut crc = crc32fast::Hasher::new();
    let mut size = 0u64;
    let outcome: Result<(), ToolError> = (|| {
        let mut reader = File::open(source)?;
        for target in &planned {
            check(cancel)?;
            let mut temp = TempFile::beside(target)?;
            let copied = copy_limited(
                &mut reader,
                temp.file()?,
                opts.part_size,
                &mut crc,
                cancel,
                &mut |n| {
                    state.bytes_done += n;
                    progress(&state);
                },
            )?;
            if copied == 0 && !created.is_empty() {
                break;
            }
            temp.persist(target, opts.overwrite)?;
            created.push(target.clone());
            size += copied;
            state.files_done += 1;
            progress(&state);
        }
        Ok(())
    })();
    let crc32 = crc.finalize();
    let outcome = outcome.and_then(|()| {
        let mut temp = TempFile::beside(&crc_file)?;
        temp.file()?.write_all(
            format_crc_file(&CrcInfo {
                filename: filename.to_string(),
                size,
                crc32,
            })
            .as_bytes(),
        )?;
        Ok(temp.persist(&crc_file, opts.overwrite)?)
    });
    if let Err(e) = outcome {
        for part in &created {
            let _ = fs::remove_file(part);
        }
        return Err(e);
    }
    Ok(SplitResult {
        parts: created,
        crc_file,
        size,
        crc32,
    })
}

/// Une los trozos que acompañan a `first` (el `.crc` o el trozo `.001`) y deja el resultado en
/// `dest_dir`. Con `.crc`, el nombre original sale de él y el tamaño y el CRC32 deben coincidir:
/// si no (`size_mismatch`, `crc_mismatch`) no queda ningún fichero. Sin `.crc` el resultado se
/// llama como los trozos sin extensión y `verified` es `false`.
pub fn join_files(
    first: &Path,
    dest_dir: &Path,
    overwrite: bool,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(&Progress),
) -> Result<JoinResult, ToolError> {
    let dir = first.parent().ok_or(ToolError::NotFound)?;
    let stem = first
        .file_stem()
        .ok_or(ToolError::Invalid("invalid_part"))?
        .to_os_string();
    let extension = first
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if extension != "crc" && extension != "001" {
        return Err(ToolError::Invalid("invalid_part"));
    }
    let crc_path = with_suffix(dir, &stem, "crc");
    let info = if exists(&crc_path) {
        Some(parse_crc_file(&String::from_utf8_lossy(&read_capped(
            &crc_path,
            MAX_CRC_FILE_BYTES,
        )?))?)
    } else {
        None
    };
    let dest = match &info {
        Some(info) => dest_dir.join(&info.filename),
        None => dest_dir.join(&stem),
    };

    let mut parts = Vec::new();
    let mut state = Progress::default();
    for number in 1.. {
        let path = part_path(dir, &stem, number);
        let Ok(meta) = fs::symlink_metadata(&path) else {
            break;
        };
        if number > MAX_PARTS {
            return Err(ToolError::Invalid("too_many_parts"));
        }
        if !meta.is_file() {
            return Err(ToolError::Invalid("not_a_file"));
        }
        if same_location(&path, &dest) {
            return Err(ToolError::Invalid("invalid_target"));
        }
        state.bytes_total += meta.len();
        parts.push(path);
    }
    if parts.is_empty() {
        return Err(ToolError::NotFound);
    }
    if !overwrite && exists(&dest) {
        return Err(ToolError::AlreadyExists);
    }

    state.files_total = parts.len() as u64;
    progress(&state);
    let mut temp = TempFile::beside(&dest)?;
    let mut crc = crc32fast::Hasher::new();
    let mut size = 0u64;
    for part in &parts {
        check(cancel)?;
        let mut reader = File::open(part)?;
        size += copy_limited(
            &mut reader,
            temp.file()?,
            u64::MAX,
            &mut crc,
            cancel,
            &mut |n| {
                state.bytes_done += n;
                progress(&state);
            },
        )?;
        state.files_done += 1;
        progress(&state);
    }
    let crc32 = crc.finalize();
    if let Some(info) = &info {
        if info.size != size {
            return Err(ToolError::Invalid("size_mismatch"));
        }
        if info.crc32 != crc32 {
            return Err(ToolError::Invalid("crc_mismatch"));
        }
    }
    temp.persist(&dest, overwrite)?;
    Ok(JoinResult {
        path: dest,
        size,
        crc32,
        parts: parts.len(),
        verified: info.is_some(),
    })
}

#[cfg(test)]
mod tests;
