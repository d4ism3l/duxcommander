//! Lo que comparten los almacenes persistentes: rutas en forma guardable, claves de comparación
//! de rutas, lectura con tope de tamaño y escritura atómica.
//!
//! Una ruta UTF-8 se guarda como texto; las demás sin pérdida, en Unix como `{"hex": "…"}` y en
//! Windows como `{"wide": […]}` (el mismo formato que usa el diario de `dux-ops`).

use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::ExtrasError;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub(crate) enum Encoded {
    Text(String),
    Bytes { hex: String },
    Wide { wide: Vec<u16> },
}

pub(crate) fn encode(path: &Path) -> Encoded {
    match path.to_str() {
        Some(text) => Encoded::Text(text.to_owned()),
        None => encode_raw(path),
    }
}

#[cfg(unix)]
fn encode_raw(path: &Path) -> Encoded {
    use std::os::unix::ffi::OsStrExt;
    Encoded::Bytes { hex: path.as_os_str().as_bytes().iter().map(|b| format!("{b:02x}")).collect() }
}

#[cfg(windows)]
fn encode_raw(path: &Path) -> Encoded {
    use std::os::windows::ffi::OsStrExt;
    Encoded::Wide { wide: path.as_os_str().encode_wide().collect() }
}

#[cfg(not(any(unix, windows)))]
fn encode_raw(path: &Path) -> Encoded {
    Encoded::Text(path.to_string_lossy().into_owned())
}

pub(crate) fn decode(encoded: Encoded) -> Option<PathBuf> {
    match encoded {
        Encoded::Text(text) => Some(PathBuf::from(text)),
        Encoded::Bytes { hex } => decode_bytes(&hex),
        Encoded::Wide { wide } => decode_wide(&wide),
    }
}

#[cfg(unix)]
fn decode_bytes(hex: &str) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    if !hex.is_ascii() || !hex.len().is_multiple_of(2) {
        return None;
    }
    let bytes: Result<Vec<u8>, _> = (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16)).collect();
    bytes.ok().map(|b| PathBuf::from(OsString::from_vec(b)))
}

#[cfg(not(unix))]
fn decode_bytes(_: &str) -> Option<PathBuf> {
    None
}

#[cfg(windows)]
fn decode_wide(wide: &[u16]) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    Some(PathBuf::from(OsString::from_wide(wide)))
}

#[cfg(not(windows))]
fn decode_wide(_: &[u16]) -> Option<PathBuf> {
    None
}

/// Adaptador de `serde` para un campo `PathBuf`.
pub(crate) mod one {
    use std::path::{Path, PathBuf};

    use serde::de::Error as _;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(path: &Path, serializer: S) -> Result<S::Ok, S::Error> {
        super::encode(path).serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<PathBuf, D::Error> {
        super::decode(super::Encoded::deserialize(deserializer)?).ok_or_else(|| D::Error::custom("invalid_path"))
    }
}

/// Ruta absoluta sin `.` ni separadores sobrantes. Una ruta relativa o con `..` no se acepta:
/// no se resuelve nada contra el directorio de trabajo ni se interpreta léxicamente un `..`.
pub(crate) fn normalize(path: &Path) -> Result<PathBuf, ExtrasError> {
    if !path.is_absolute() {
        return Err(ExtrasError::InvalidPath);
    }
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => return Err(ExtrasError::InvalidPath),
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    Ok(out)
}

/// Un nombre tal como se compara: exacto donde el sistema distingue mayúsculas (Linux y demás
/// Unix) y en minúsculas en Windows y macOS.
pub(crate) fn fold(name: &OsStr) -> OsString {
    #[cfg(any(windows, target_os = "macos"))]
    {
        OsString::from(name.to_string_lossy().to_lowercase())
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        name.to_os_string()
    }
}

/// Clave de comparación de una ruta ya normalizada.
pub(crate) fn path_key(path: &Path) -> OsString {
    fold(path.as_os_str())
}

/// Los componentes de una ruta ya normalizada como claves. Los descendientes de una carpeta
/// son justo las rutas cuya lista empieza por la de la carpeta, y en un mapa ordenado quedan
/// seguidos.
pub(crate) fn component_keys(path: &Path) -> Vec<OsString> {
    path.components().map(|c| fold(c.as_os_str())).collect()
}

/// `child` es `parent` o está por debajo. Ambas normalizadas.
pub(crate) fn is_inside(child: &Path, parent: &Path) -> bool {
    component_keys(child).starts_with(&component_keys(parent))
}

/// Qué pasó al cargar un fichero de estado. En ningún caso es un error para quien llama: el
/// almacén arranca vacío si hace falta y la aplicación decide si avisa.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadOutcome {
    Missing,
    /// `dropped`: entradas descartadas por no ser válidas o por pasar de un tope.
    Loaded { dropped: usize },
    /// No se entendía (o era demasiado grande). Se apartó a `moved_to` para no perderlo; `None`
    /// si no se pudo apartar, y entonces el próximo guardado lo reemplaza.
    Corrupt { moved_to: Option<PathBuf> },
    Unreadable(ExtrasError),
}

pub(crate) fn read_state<T: DeserializeOwned>(path: &Path, max_bytes: u64) -> Result<T, LoadOutcome> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(LoadOutcome::Missing),
        Err(e) => return Err(LoadOutcome::Unreadable(e.into())),
    };
    let mut bytes = Vec::new();
    if let Err(e) = file.take(max_bytes + 1).read_to_end(&mut bytes) {
        return Err(LoadOutcome::Unreadable(e.into()));
    }
    if bytes.len() as u64 > max_bytes {
        return Err(LoadOutcome::Corrupt { moved_to: quarantine(path) });
    }
    serde_json::from_slice(&bytes).map_err(|_| LoadOutcome::Corrupt { moved_to: quarantine(path) })
}

/// Aparta un fichero ilegible a `<nombre>.corrupt` (o `.corrupt-2`…) sin pisar nada.
pub(crate) fn quarantine(path: &Path) -> Option<PathBuf> {
    let name = path.file_name()?;
    for n in 1..=9 {
        let mut aside = name.to_os_string();
        aside.push(if n == 1 { ".corrupt".to_owned() } else { format!(".corrupt-{n}") });
        let target = path.with_file_name(aside);
        if fs::symlink_metadata(&target).is_ok() {
            continue;
        }
        return fs::rename(path, &target).ok().map(|_| target);
    }
    None
}

pub(crate) fn write_state<T: Serialize>(path: &Path, value: &T, max_bytes: u64) -> Result<(), ExtrasError> {
    let bytes = serde_json::to_vec(value).map_err(|_| ExtrasError::InvalidValue)?;
    if bytes.len() as u64 > max_bytes {
        return Err(ExtrasError::TooLarge);
    }
    write_atomic(path, &bytes)
}

/// Escribe en un temporal `.nombre.duxpart` de la misma carpeta y lo renombra encima del
/// destino. El temporal se crea nuevo (un resto anterior, aunque sea un enlace, se quita antes)
/// y, en Unix, solo legible por el usuario: estos ficheros dicen qué carpetas visita.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), ExtrasError> {
    let name = path.file_name().ok_or(ExtrasError::InvalidPath)?;
    let mut temp_name = OsString::from(".");
    temp_name.push(name);
    temp_name.push(".duxpart");
    let temp = path.with_file_name(temp_name);
    let _ = fs::remove_file(&temp);
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temp)?;
    let written = file.write_all(bytes).and_then(|_| file.sync_all()).and_then(|_| fs::rename(&temp, path));
    if let Err(e) = written {
        let _ = fs::remove_file(&temp);
        return Err(e.into());
    }
    #[cfg(unix)]
    if let Some(dir) = path.parent()
        && let Ok(handle) = File::open(dir)
    {
        let _ = handle.sync_all();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn una_ruta_relativa_o_con_puntos_no_se_normaliza() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(normalize(Path::new("relativa/x")), Err(ExtrasError::InvalidPath));
        assert_eq!(normalize(&dir.path().join("a/../b")), Err(ExtrasError::InvalidPath));
        assert_eq!(normalize(&dir.path().join("a/./b/")).unwrap(), dir.path().join("a").join("b"));
    }

    #[test]
    fn la_escritura_atomica_reemplaza_el_fichero_y_no_deja_temporal() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("estado.json");
        fs::write(dir.path().join(".estado.json.duxpart"), b"resto").unwrap();
        write_atomic(&file, b"uno").unwrap();
        write_atomic(&file, b"dos").unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"dos");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn un_fichero_corrupto_se_aparta_sin_pisar_otro_apartado() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("estado.json");
        fs::write(&file, b"{no es json").unwrap();
        fs::write(dir.path().join("estado.json.corrupt"), b"anterior").unwrap();
        let outcome = read_state::<Vec<u32>>(&file, 1024).unwrap_err();
        let aside = dir.path().join("estado.json.corrupt-2");
        assert_eq!(outcome, LoadOutcome::Corrupt { moved_to: Some(aside.clone()) });
        assert_eq!(fs::read(aside).unwrap(), b"{no es json");
        assert_eq!(fs::read(dir.path().join("estado.json.corrupt")).unwrap(), b"anterior");
        assert_eq!(read_state::<Vec<u32>>(&file, 1024).unwrap_err(), LoadOutcome::Missing);
    }

    #[test]
    fn un_fichero_mayor_que_el_tope_no_se_carga() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("estado.json");
        fs::write(&file, format!("[{}1]", "1,".repeat(5000))).unwrap();
        assert!(matches!(read_state::<Vec<u32>>(&file, 100), Err(LoadOutcome::Corrupt { .. })));
        assert_eq!(write_state(&file, &vec![1u32; 1000], 100), Err(ExtrasError::TooLarge));
    }

    #[cfg(unix)]
    #[test]
    fn una_ruta_no_utf8_se_guarda_y_se_recupera_sin_perdida() {
        use std::os::unix::ffi::OsStrExt;
        let path = PathBuf::from(OsStr::from_bytes(b"/tmp/caf\xe9/\xff.txt"));
        let json = serde_json::to_string(&encode(&path)).unwrap();
        assert!(json.contains("hex"));
        assert_eq!(decode(serde_json::from_str(&json).unwrap()), Some(path));
    }
}
