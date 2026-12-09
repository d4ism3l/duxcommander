//! Sumas de verificación: cálculo, escritura de ficheros de sumas y verificación.
//!
//! Un fichero de sumas es entrada no confiable: se lee con tope de tamaño y de líneas, y una
//! ruta absoluta, con unidad o con `..` nunca llega a abrirse.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::AtomicBool;

use serde::{Deserialize, Serialize};
use sha2::Digest as _;

use crate::fsutil::{BLOCK, TempFile, check, exists, read_capped, read_full};
use crate::{Progress, ToolError};

const MAX_SUM_FILE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_SUM_LINES: usize = 1_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Algorithm {
    Crc32,
    Md5,
    Sha1,
    Sha256,
    Sha512,
    Sha3_256,
    Blake3,
}

impl Algorithm {
    pub const ALL: [Algorithm; 7] = [
        Algorithm::Crc32,
        Algorithm::Md5,
        Algorithm::Sha1,
        Algorithm::Sha256,
        Algorithm::Sha512,
        Algorithm::Sha3_256,
        Algorithm::Blake3,
    ];

    /// No resiste una manipulación intencionada: sirve para detectar errores de copia, no para
    /// comprobar que un fichero es auténtico.
    pub fn is_weak(self) -> bool {
        matches!(self, Algorithm::Crc32 | Algorithm::Md5 | Algorithm::Sha1)
    }

    pub fn name(self) -> &'static str {
        match self {
            Algorithm::Crc32 => "crc32",
            Algorithm::Md5 => "md5",
            Algorithm::Sha1 => "sha1",
            Algorithm::Sha256 => "sha256",
            Algorithm::Sha512 => "sha512",
            Algorithm::Sha3_256 => "sha3-256",
            Algorithm::Blake3 => "blake3",
        }
    }

    /// Extensión del fichero de sumas. La de SHA3-256 (`sha3`) no es un estándar extendido.
    pub fn extension(self) -> &'static str {
        match self {
            Algorithm::Crc32 => "sfv",
            Algorithm::Md5 => "md5",
            Algorithm::Sha1 => "sha1",
            Algorithm::Sha256 => "sha256",
            Algorithm::Sha512 => "sha512",
            Algorithm::Sha3_256 => "sha3",
            Algorithm::Blake3 => "b3",
        }
    }

    pub fn from_extension(ext: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|a| a.extension().eq_ignore_ascii_case(ext))
    }

    /// Longitud de la suma en dígitos hexadecimales.
    pub fn hex_len(self) -> usize {
        match self {
            Algorithm::Crc32 => 8,
            Algorithm::Md5 => 32,
            Algorithm::Sha1 => 40,
            Algorithm::Sha256 | Algorithm::Sha3_256 | Algorithm::Blake3 => 64,
            Algorithm::Sha512 => 128,
        }
    }
}

enum Hasher {
    Crc32(crc32fast::Hasher),
    Md5(md5::Md5),
    Sha1(sha1::Sha1),
    Sha256(sha2::Sha256),
    Sha512(sha2::Sha512),
    Sha3(sha3::Sha3_256),
    Blake3(Box<blake3::Hasher>),
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

impl Hasher {
    fn new(algorithm: Algorithm) -> Self {
        match algorithm {
            Algorithm::Crc32 => Hasher::Crc32(crc32fast::Hasher::new()),
            Algorithm::Md5 => Hasher::Md5(md5::Md5::new()),
            Algorithm::Sha1 => Hasher::Sha1(sha1::Sha1::new()),
            Algorithm::Sha256 => Hasher::Sha256(sha2::Sha256::new()),
            Algorithm::Sha512 => Hasher::Sha512(sha2::Sha512::new()),
            Algorithm::Sha3_256 => Hasher::Sha3(sha3::Sha3_256::new()),
            Algorithm::Blake3 => Hasher::Blake3(Box::new(blake3::Hasher::new())),
        }
    }

    fn update(&mut self, data: &[u8]) {
        match self {
            Hasher::Crc32(h) => h.update(data),
            Hasher::Md5(h) => h.update(data),
            Hasher::Sha1(h) => h.update(data),
            Hasher::Sha256(h) => h.update(data),
            Hasher::Sha512(h) => h.update(data),
            Hasher::Sha3(h) => h.update(data),
            Hasher::Blake3(h) => {
                h.update(data);
            }
        }
    }

    fn finish(self) -> String {
        match self {
            Hasher::Crc32(h) => format!("{:08x}", h.finalize()),
            Hasher::Md5(h) => hex(&h.finalize()),
            Hasher::Sha1(h) => hex(&h.finalize()),
            Hasher::Sha256(h) => hex(&h.finalize()),
            Hasher::Sha512(h) => hex(&h.finalize()),
            Hasher::Sha3(h) => hex(&h.finalize()),
            Hasher::Blake3(h) => hex(h.finalize().as_bytes()),
        }
    }
}

/// Suma en hexadecimal y minúsculas.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Digest {
    pub algorithm: Algorithm,
    pub hex: String,
}

/// Calcula todas las sumas pedidas leyendo los datos una sola vez, por bloques.
pub fn hash_reader(
    reader: &mut dyn Read,
    algorithms: &[Algorithm],
    cancel: &AtomicBool,
    on_bytes: &mut dyn FnMut(u64),
) -> Result<Vec<Digest>, ToolError> {
    let mut hashers: Vec<(Algorithm, Hasher)> =
        algorithms.iter().map(|&a| (a, Hasher::new(a))).collect();
    let mut buf = vec![0u8; BLOCK];
    loop {
        check(cancel)?;
        let n = read_full(reader, &mut buf)?;
        if n == 0 {
            break;
        }
        for (_, hasher) in &mut hashers {
            hasher.update(&buf[..n]);
        }
        on_bytes(n as u64);
    }
    Ok(hashers
        .into_iter()
        .map(|(algorithm, h)| Digest {
            algorithm,
            hex: h.finish(),
        })
        .collect())
}

fn open_regular(path: &Path) -> Result<(File, u64), ToolError> {
    let meta = fs::metadata(path)?;
    if !meta.is_file() {
        return Err(ToolError::Invalid("not_a_file"));
    }
    Ok((File::open(path)?, meta.len()))
}

/// Sumas de un fichero normal. Una carpeta o un dispositivo dan `not_a_file`.
pub fn hash_file(
    path: &Path,
    algorithms: &[Algorithm],
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(&Progress),
) -> Result<Vec<Digest>, ToolError> {
    let (mut file, size) = open_regular(path)?;
    let mut state = Progress {
        files_total: 1,
        bytes_total: size,
        ..Default::default()
    };
    progress(&state);
    let digests = hash_reader(&mut file, algorithms, cancel, &mut |n| {
        state.bytes_done += n;
        progress(&state);
    })?;
    state.files_done = 1;
    progress(&state);
    Ok(digests)
}

/// Una línea de un fichero de sumas: nombre relativo con `/` y suma en hexadecimal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SumEntry {
    pub name: String,
    pub hex: String,
}

/// Texto de un fichero de sumas: `nombre CRC32` en `.sfv` y `suma  nombre` en los demás.
pub fn format_sum_file(algorithm: Algorithm, entries: &[SumEntry]) -> String {
    let mut out = String::new();
    for entry in entries {
        if algorithm == Algorithm::Crc32 {
            out.push_str(&format!(
                "{} {}\n",
                entry.name,
                entry.hex.to_ascii_uppercase()
            ));
        } else {
            out.push_str(&format!(
                "{}  {}\n",
                entry.hex.to_ascii_lowercase(),
                entry.name
            ));
        }
    }
    out
}

fn relative_name(base_dir: &Path, file: &Path, algorithm: Algorithm) -> Result<String, ToolError> {
    let rel = if file.is_absolute() {
        file.strip_prefix(base_dir)
            .map_err(|_| ToolError::Invalid("outside_base"))?
    } else {
        file
    };
    let mut parts = Vec::new();
    for component in rel.components() {
        match component {
            Component::Normal(part) => parts.push(
                part.to_str()
                    .ok_or(ToolError::Invalid("unsupported_name"))?,
            ),
            Component::CurDir => {}
            _ => return Err(ToolError::Invalid("outside_base")),
        }
    }
    let name = parts.join("/");
    let ambiguous = name.is_empty()
        || name.contains(['\n', '\r'])
        || (algorithm == Algorithm::Crc32 && name.starts_with(';'));
    if ambiguous {
        Err(ToolError::Invalid("unsupported_name"))
    } else {
        Ok(name)
    }
}

/// Calcula la suma de cada fichero y escribe el fichero de sumas con rutas relativas a
/// `base_dir`. Los ficheros deben estar dentro de `base_dir` (o darse ya relativos). No pisa un
/// fichero de sumas existente salvo que `overwrite` lo pida.
pub fn write_sum_file(
    sum_path: &Path,
    algorithm: Algorithm,
    base_dir: &Path,
    files: &[PathBuf],
    overwrite: bool,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(&Progress),
) -> Result<Vec<SumEntry>, ToolError> {
    if !overwrite && exists(sum_path) {
        return Err(ToolError::AlreadyExists);
    }
    let mut state = Progress {
        files_total: files.len() as u64,
        ..Default::default()
    };
    let mut names = Vec::with_capacity(files.len());
    for file in files {
        names.push(relative_name(base_dir, file, algorithm)?);
        state.bytes_total += fs::metadata(base_dir.join(file))?.len();
    }
    let mut entries = Vec::with_capacity(files.len());
    for (file, name) in files.iter().zip(names) {
        let (mut reader, _) = open_regular(&base_dir.join(file))?;
        let digests = hash_reader(&mut reader, &[algorithm], cancel, &mut |n| {
            state.bytes_done += n;
            progress(&state);
        })?;
        let hex = digests
            .into_iter()
            .next()
            .map(|d| d.hex)
            .unwrap_or_default();
        entries.push(SumEntry { name, hex });
        state.files_done += 1;
        progress(&state);
    }
    let mut temp = TempFile::beside(sum_path)?;
    temp.file()?
        .write_all(format_sum_file(algorithm, &entries).as_bytes())?;
    temp.persist(sum_path, overwrite)?;
    Ok(entries)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedLine {
    Entry {
        line: usize,
        name: String,
        hex: String,
    },
    Invalid {
        line: usize,
        text: String,
    },
}

fn is_hex(text: &str, len: usize) -> bool {
    text.len() == len && text.bytes().all(|b| b.is_ascii_hexdigit())
}

fn parse_line(text: &str, algorithm: Algorithm) -> Option<(String, String)> {
    let len = algorithm.hex_len();
    if algorithm == Algorithm::Crc32 {
        let (name, crc) = text.trim_end().rsplit_once([' ', '\t'])?;
        let name = name.trim_end();
        return (is_hex(crc, len) && !name.is_empty())
            .then(|| (name.to_string(), crc.to_ascii_lowercase()));
    }
    let (hash, rest) = text.split_at_checked(len)?;
    let name = rest.strip_prefix(' ')?;
    let name = name.strip_prefix([' ', '*']).unwrap_or(name);
    (is_hex(hash, len) && !name.is_empty()).then(|| (name.to_string(), hash.to_ascii_lowercase()))
}

/// Interpreta el texto de un fichero de sumas. Las líneas vacías y los comentarios (`;` en
/// `.sfv`, `#` en los demás) se saltan; las que no se entienden salen como `Invalid`.
pub fn parse_sum_file(text: &str, algorithm: Algorithm) -> Vec<ParsedLine> {
    let comment = if algorithm == Algorithm::Crc32 {
        ';'
    } else {
        '#'
    };
    let mut out = Vec::new();
    for (index, raw) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let line = index + 1;
        if raw.trim().is_empty() || raw.starts_with(comment) {
            continue;
        }
        out.push(match parse_line(raw, algorithm) {
            Some((name, hex)) => ParsedLine::Entry { line, name, hex },
            None => ParsedLine::Invalid {
                line,
                text: raw.chars().take(200).collect(),
            },
        });
    }
    out
}

/// Convierte un nombre leído de un fichero de sumas en una ruta relativa, o `None` si intenta
/// salir de la carpeta: ruta absoluta, unidad de Windows, `..` o un carácter nulo. Acepta `/` y
/// `\` como separadores porque los ficheros de sumas viajan entre sistemas.
pub fn safe_relative_path(name: &str) -> Option<PathBuf> {
    if name.starts_with(['/', '\\']) || name.contains('\0') {
        return None;
    }
    let mut path = PathBuf::new();
    for part in name.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => return None,
            _ if part.contains(':') && (cfg!(windows) || path.as_os_str().is_empty()) => {
                return None;
            }
            _ => path.push(part),
        }
    }
    (!path.as_os_str().is_empty()).then_some(path)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerifyStatus {
    Ok,
    Mismatch,
    Missing,
    InvalidLine,
    /// La línea nombra una ruta fuera de la carpeta del fichero de sumas; no se ha abierto.
    UnsafePath,
    /// El fichero existe pero no se pudo leer; lleva el código del error.
    Unreadable(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifyItem {
    pub line: usize,
    /// Nombre tal como viene en el fichero de sumas, o el texto de la línea si no es válida.
    pub name: String,
    pub status: VerifyStatus,
}

/// Verifica un fichero de sumas contra los ficheros de su misma carpeta. Si no se indica el
/// algoritmo se deduce de la extensión (`unknown_format` si no se reconoce).
pub fn verify_sum_file(
    sum_path: &Path,
    algorithm: Option<Algorithm>,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(&Progress),
) -> Result<Vec<VerifyItem>, ToolError> {
    let from_extension = || {
        sum_path
            .extension()
            .and_then(|e| e.to_str())
            .and_then(Algorithm::from_extension)
    };
    let algorithm = algorithm
        .or_else(from_extension)
        .ok_or(ToolError::Invalid("unknown_format"))?;
    let base_dir = sum_path.parent().ok_or(ToolError::NotFound)?;
    let text = String::from_utf8_lossy(&read_capped(sum_path, MAX_SUM_FILE_BYTES)?).into_owned();
    let lines = parse_sum_file(&text, algorithm);
    if lines.len() > MAX_SUM_LINES {
        return Err(ToolError::Invalid("too_many_entries"));
    }

    let mut state = Progress {
        files_total: lines.len() as u64,
        ..Default::default()
    };
    let targets: Vec<Option<PathBuf>> = lines
        .iter()
        .map(|line| match line {
            ParsedLine::Entry { name, .. } => {
                safe_relative_path(name).map(|rel| base_dir.join(rel))
            }
            ParsedLine::Invalid { .. } => None,
        })
        .collect();
    state.bytes_total = targets
        .iter()
        .flatten()
        .filter_map(|p| fs::metadata(p).ok())
        .filter(|m| m.is_file())
        .map(|m| m.len())
        .sum();
    progress(&state);

    let mut items = Vec::with_capacity(lines.len());
    for (parsed, target) in lines.into_iter().zip(targets) {
        check(cancel)?;
        let (line, name, status) = match (parsed, target) {
            (ParsedLine::Invalid { line, text }, _) => (line, text, VerifyStatus::InvalidLine),
            (ParsedLine::Entry { line, name, .. }, None) => (line, name, VerifyStatus::UnsafePath),
            (ParsedLine::Entry { line, name, hex }, Some(path)) => {
                let hashed = open_regular(&path).and_then(|(mut file, _)| {
                    hash_reader(&mut file, &[algorithm], cancel, &mut |n| {
                        state.bytes_done += n;
                        progress(&state);
                    })
                });
                let status = match hashed {
                    Ok(digests) if digests.first().is_some_and(|d| d.hex == hex) => {
                        VerifyStatus::Ok
                    }
                    Ok(_) => VerifyStatus::Mismatch,
                    Err(ToolError::Cancelled) => return Err(ToolError::Cancelled),
                    Err(ToolError::NotFound) => VerifyStatus::Missing,
                    Err(e) => VerifyStatus::Unreadable(e.code()),
                };
                (line, name, status)
            }
        };
        items.push(VerifyItem { line, name, status });
        state.files_done += 1;
        progress(&state);
    }
    Ok(items)
}

#[cfg(test)]
mod tests;
