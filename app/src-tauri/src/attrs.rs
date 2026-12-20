//! Atributos, fechas y enlaces de las entradas de un listado.

use std::fs;
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Cambios pedidos; `None` deja el valor como está.
#[derive(Debug, Clone, Copy, Default, Deserialize)]
pub struct AttrChange {
    pub readonly: Option<bool>,
    pub executable: Option<bool>,
    pub modified_ms: Option<i64>,
}

#[derive(Debug, Serialize, PartialEq)]
pub struct AttrError {
    pub path: String,
    pub code: String,
}

/// Código de error para la interfaz (`error.<código>` en i18n); lo que no tiene código propio va
/// como `io:<tipo>`, que se muestra como error de entrada y salida con el detalle.
pub(crate) fn code(e: &std::io::Error) -> String {
    use std::io::ErrorKind::*;
    match e.kind() {
        NotFound => "not_found".into(),
        PermissionDenied => "permission_denied".into(),
        Unsupported => "unsupported".into(),
        AlreadyExists => "already_exists".into(),
        StorageFull => "storage_full".into(),
        ReadOnlyFilesystem => "read_only".into(),
        DirectoryNotEmpty => "not_empty".into(),
        other => format!("io:{other}"),
    }
}

fn set_mtime(path: &Path, ms: i64) -> std::io::Result<()> {
    let time = UNIX_EPOCH + Duration::from_millis(u64::try_from(ms).unwrap_or(0));
    #[cfg(windows)]
    let file = {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_WRITE_ATTRIBUTES: u32 = 0x100;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        fs::OpenOptions::new().access_mode(FILE_WRITE_ATTRIBUTES).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(path)?
    };
    #[cfg(not(windows))]
    let file = fs::File::open(path)?;
    file.set_modified(time)
}

#[cfg(unix)]
fn set_mode(path: &Path, readonly: Option<bool>, executable: Option<bool>) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        return Err(std::io::Error::from(std::io::ErrorKind::Unsupported));
    }
    let mut mode = meta.permissions().mode();
    if let Some(ro) = readonly {
        if ro { mode &= !0o222 } else { mode |= 0o200 }
    }
    if let Some(x) = executable {
        if !meta.is_dir() {
            if x { mode |= (mode & 0o444) >> 2 } else { mode &= !0o111 }
        }
    }
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn set_mode(path: &Path, readonly: Option<bool>, _executable: Option<bool>) -> std::io::Result<()> {
    if let Some(ro) = readonly {
        let mut perms = fs::metadata(path)?.permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(ro);
        fs::set_permissions(path, perms)?;
    }
    Ok(())
}

/// Aplica `change` a cada ruta. La fecha va antes que «solo lectura» para poder tocarla aún.
/// Los enlaces simbólicos no se siguen al cambiar permisos.
pub fn apply(paths: &[std::path::PathBuf], change: AttrChange) -> Vec<AttrError> {
    let mut errors = Vec::new();
    for path in paths {
        let result = (|| {
            if change.readonly == Some(false) {
                set_mode(path, Some(false), None)?;
            }
            if let Some(ms) = change.modified_ms {
                set_mtime(path, ms)?;
            }
            let readonly = if change.readonly == Some(true) { Some(true) } else { None };
            if readonly.is_some() || change.executable.is_some() {
                set_mode(path, readonly, change.executable)?;
            }
            Ok::<(), std::io::Error>(())
        })();
        if let Err(e) = result {
            errors.push(AttrError { path: path.to_string_lossy().into_owned(), code: code(&e) });
        }
    }
    errors
}

/// Crea en `dir` un enlace llamado `name` hacia `target`: simbólico o duro.
pub fn make_link(target: &Path, dir: &Path, name: &str, symbolic: bool) -> Result<std::path::PathBuf, String> {
    dux_core::names::validate_component(name).map_err(|e| format!("invalid_name:{}", e.code()))?;
    let link = dir.join(name);
    if fs::symlink_metadata(&link).is_ok() {
        return Err("already_exists".to_owned());
    }
    let result = if symbolic {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, &link)
        }
        #[cfg(windows)]
        {
            if target.is_dir() {
                std::os::windows::fs::symlink_dir(target, &link)
            } else {
                std::os::windows::fs::symlink_file(target, &link)
            }
        }
    } else {
        if target.is_dir() {
            return Err("is_a_directory".to_owned());
        }
        fs::hard_link(target, &link)
    };
    result.map_err(|e| code(&e))?;
    Ok(link)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_date_and_readonly() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("a.txt");
        fs::write(&file, b"x").unwrap();
        let ms = 1_700_000_000_000;
        let errors = apply(std::slice::from_ref(&file), AttrChange { readonly: Some(true), modified_ms: Some(ms), executable: None });
        assert!(errors.is_empty(), "{errors:?}");
        let meta = fs::metadata(&file).unwrap();
        assert!(meta.permissions().readonly());
        let got = meta.modified().unwrap().duration_since(UNIX_EPOCH).unwrap().as_millis() as i64;
        assert_eq!(got, ms);
        let errors = apply(std::slice::from_ref(&file), AttrChange { readonly: Some(false), modified_ms: Some(ms + 1000), executable: None });
        assert!(errors.is_empty(), "{errors:?}");
        assert!(!fs::metadata(&file).unwrap().permissions().readonly());
    }

    #[cfg(unix)]
    #[test]
    fn executable_bit_follows_read_bits() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("run.sh");
        fs::write(&file, b"#!/bin/sh").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
        assert!(apply(std::slice::from_ref(&file), AttrChange { executable: Some(true), ..Default::default() }).is_empty());
        assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o750);
        assert!(apply(std::slice::from_ref(&file), AttrChange { executable: Some(false), ..Default::default() }).is_empty());
        assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o640);
    }

    #[test]
    fn missing_file_is_reported_not_fatal() {
        let tmp = tempfile::tempdir().unwrap();
        let ok = tmp.path().join("ok");
        fs::write(&ok, b"").unwrap();
        let errors = apply(&[tmp.path().join("nope"), ok], AttrChange { modified_ms: Some(0), ..Default::default() });
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].code, "not_found");
    }

    #[test]
    fn hard_and_symbolic_links() {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("t.txt");
        fs::write(&target, b"hola").unwrap();
        let hard = make_link(&target, tmp.path(), "duro.txt", false).unwrap();
        assert_eq!(fs::read(hard).unwrap(), b"hola");
        assert_eq!(make_link(&target, tmp.path(), "duro.txt", false).unwrap_err(), "already_exists");
        assert!(make_link(&target, tmp.path(), "../fuera", true).unwrap_err().starts_with("invalid_name"));
        #[cfg(unix)]
        {
            let soft = make_link(&target, tmp.path(), "blando.txt", true).unwrap();
            assert!(fs::symlink_metadata(&soft).unwrap().file_type().is_symlink());
            assert_eq!(fs::read(soft).unwrap(), b"hola");
        }
    }
}
