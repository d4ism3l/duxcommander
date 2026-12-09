//! Rutas y sellos (tamaño + fecha) en una forma que se puede guardar como JSON.
//!
//! Una ruta que es UTF-8 válido se guarda como texto. Las que no lo son se guardan sin pérdida:
//! en Unix como `{"hex": "…"}` con sus bytes, en Windows como `{"wide": […]}` con sus unidades
//! UTF-16. Una ruta codificada para otra plataforma no se puede leer y da error.

use std::fs::Metadata;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
pub(crate) enum Encoded {
    Text(String),
    Bytes { hex: String },
    Wide { wide: Vec<u16> },
}

pub(crate) fn encode(path: &Path) -> Result<Encoded, &'static str> {
    if let Some(text) = path.to_str() {
        return Ok(Encoded::Text(text.to_owned()));
    }
    encode_raw(path)
}

#[cfg(unix)]
fn encode_raw(path: &Path) -> Result<Encoded, &'static str> {
    use std::os::unix::ffi::OsStrExt;
    let hex = path.as_os_str().as_bytes().iter().map(|b| format!("{b:02x}")).collect();
    Ok(Encoded::Bytes { hex })
}

#[cfg(windows)]
fn encode_raw(path: &Path) -> Result<Encoded, &'static str> {
    use std::os::windows::ffi::OsStrExt;
    Ok(Encoded::Wide { wide: path.as_os_str().encode_wide().collect() })
}

#[cfg(not(any(unix, windows)))]
fn encode_raw(_: &Path) -> Result<Encoded, &'static str> {
    Err("invalid_path")
}

pub(crate) fn decode(encoded: Encoded) -> Result<PathBuf, &'static str> {
    match encoded {
        Encoded::Text(text) => Ok(PathBuf::from(text)),
        Encoded::Bytes { hex } => decode_bytes(&hex),
        Encoded::Wide { wide } => decode_wide(&wide),
    }
}

#[cfg(unix)]
fn decode_bytes(hex: &str) -> Result<PathBuf, &'static str> {
    use std::os::unix::ffi::OsStringExt;
    if !hex.is_ascii() || !hex.len().is_multiple_of(2) {
        return Err("invalid_path");
    }
    let bytes: Result<Vec<u8>, _> = (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16)).collect();
    bytes.map(|b| PathBuf::from(std::ffi::OsString::from_vec(b))).map_err(|_| "invalid_path")
}

#[cfg(not(unix))]
fn decode_bytes(_: &str) -> Result<PathBuf, &'static str> {
    Err("invalid_path")
}

#[cfg(windows)]
fn decode_wide(wide: &[u16]) -> Result<PathBuf, &'static str> {
    use std::os::windows::ffi::OsStringExt;
    Ok(PathBuf::from(std::ffi::OsString::from_wide(wide)))
}

#[cfg(not(windows))]
fn decode_wide(_: &[u16]) -> Result<PathBuf, &'static str> {
    Err("invalid_path")
}

pub(crate) mod one {
    use std::path::{Path, PathBuf};

    use serde::de::Error as _;
    use serde::ser::Error as _;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(path: &Path, serializer: S) -> Result<S::Ok, S::Error> {
        super::encode(path).map_err(S::Error::custom)?.serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<PathBuf, D::Error> {
        super::decode(super::Encoded::deserialize(deserializer)?).map_err(D::Error::custom)
    }
}

pub(crate) mod many {
    use std::path::PathBuf;

    use serde::de::Error as _;
    use serde::ser::Error as _;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(paths: &[PathBuf], serializer: S) -> Result<S::Ok, S::Error> {
        let encoded: Result<Vec<_>, _> = paths.iter().map(|p| super::encode(p)).collect();
        encoded.map_err(S::Error::custom)?.serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<PathBuf>, D::Error> {
        let encoded = Vec::<super::Encoded>::deserialize(deserializer)?;
        encoded.into_iter().map(super::decode).collect::<Result<_, _>>().map_err(D::Error::custom)
    }
}

pub(crate) mod maybe {
    use std::path::PathBuf;

    use serde::de::Error as _;
    use serde::ser::Error as _;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(path: &Option<PathBuf>, serializer: S) -> Result<S::Ok, S::Error> {
        let encoded = path.as_deref().map(super::encode).transpose().map_err(S::Error::custom)?;
        encoded.serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<PathBuf>, D::Error> {
        let encoded = Option::<super::Encoded>::deserialize(deserializer)?;
        encoded.map(super::decode).transpose().map_err(D::Error::custom)
    }
}

/// Tamaño y fecha de modificación de un fichero o de un enlace (sin seguirlo). Es la huella con
/// la que se decide si algo «sigue siendo lo mismo» al reanudar o al deshacer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stamp {
    pub size: u64,
    /// Segundos y nanosegundos desde 1970; `None` si la plataforma no da la fecha.
    pub mtime: Option<(i64, u32)>,
    pub link: bool,
}

impl Stamp {
    pub(crate) fn of(meta: &Metadata) -> Self {
        let mtime = meta.modified().ok().map(|time| match time.duration_since(UNIX_EPOCH) {
            Ok(after) => (after.as_secs() as i64, after.subsec_nanos()),
            Err(before) => {
                let gap = before.duration();
                if gap.subsec_nanos() == 0 { (-(gap.as_secs() as i64), 0) } else { (-(gap.as_secs() as i64) - 1, 1_000_000_000 - gap.subsec_nanos()) }
            }
        });
        Self { size: meta.len(), mtime, link: meta.file_type().is_symlink() }
    }

    pub(crate) fn at(path: &Path) -> Option<Self> {
        let meta = std::fs::symlink_metadata(path).ok()?;
        (!meta.is_dir()).then(|| Self::of(&meta))
    }
}
