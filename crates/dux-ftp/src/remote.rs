//! Rutas del servidor: siempre absolutas, con `/` y validadas antes de salir por el canal de
//! control.

use std::path::{Component, Path, PathBuf};

use dux_vfs::VfsError;

/// Rechaza lo que partiría una orden en dos (`\r`, `\n`) o la truncaría (`\0`). Es la defensa
/// frente a la inyección de órdenes FTP y se aplica a rutas, nombres y credenciales.
pub(crate) fn check_wire(text: &str) -> Result<(), VfsError> {
    if text.contains(['\r', '\n', '\0']) {
        return Err(VfsError::InvalidName("line_break"));
    }
    Ok(())
}

/// Convierte una ruta del panel en la ruta absoluta que se envía al servidor.
pub(crate) fn remote_path(path: &Path) -> Result<String, VfsError> {
    let mut rooted = false;
    let mut out = String::new();
    for component in path.components() {
        match component {
            Component::RootDir => rooted = true,
            Component::CurDir => {}
            Component::ParentDir => return Err(VfsError::InvalidName("path_parent")),
            Component::Prefix(_) => return Err(VfsError::InvalidName("path_prefix")),
            Component::Normal(name) => {
                let name = name.to_str().ok_or(VfsError::InvalidName("not_utf8"))?;
                check_wire(name)?;
                out.push('/');
                out.push_str(name);
            }
        }
    }
    if !rooted {
        return Err(VfsError::InvalidName("relative_path"));
    }
    if out.is_empty() {
        out.push('/');
    }
    Ok(out)
}

pub(crate) fn join(dir: &str, name: &str) -> String {
    if dir.ends_with('/') { format!("{dir}{name}") } else { format!("{dir}/{name}") }
}

/// Divide una ruta absoluta en (padre, nombre). `None` para la raíz.
pub(crate) fn split(path: &str) -> Option<(&str, &str)> {
    let (parent, name) = path.rsplit_once('/')?;
    if name.is_empty() {
        return None;
    }
    Some((if parent.is_empty() { "/" } else { parent }, name))
}

pub(crate) fn to_path(remote: &str) -> PathBuf {
    PathBuf::from(remote)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn una_ruta_del_panel_pasa_a_ruta_absoluta_del_servidor() {
        assert_eq!(remote_path(Path::new("/")).unwrap(), "/");
        assert_eq!(remote_path(Path::new("/pub/mis datos/a.txt")).unwrap(), "/pub/mis datos/a.txt");
        assert_eq!(remote_path(Path::new("/pub/./x/")).unwrap(), "/pub/x");
        assert_eq!(remote_path(&Path::new("/pub").join("x")).unwrap(), "/pub/x");
    }

    #[test]
    fn una_ruta_relativa_o_con_retroceso_se_rechaza() {
        assert_eq!(remote_path(Path::new("pub/x")).unwrap_err().code(), "invalid_name:relative_path");
        assert_eq!(remote_path(Path::new("")).unwrap_err().code(), "invalid_name:relative_path");
        assert_eq!(remote_path(Path::new("/pub/../etc")).unwrap_err().code(), "invalid_name:path_parent");
    }

    #[test]
    fn un_salto_de_linea_en_cualquier_componente_se_rechaza() {
        for bad in ["/a\r\nDELE b", "/a\nb/c", "/dir/x\ry", "/nul\0o"] {
            assert_eq!(remote_path(Path::new(bad)).unwrap_err().code(), "invalid_name:line_break", "{bad:?}");
        }
        assert!(check_wire("contraseña normal").is_ok());
        assert!(check_wire("a\r\nQUIT").is_err());
    }

    #[test]
    fn unir_y_dividir_rutas_del_servidor() {
        assert_eq!(join("/", "a"), "/a");
        assert_eq!(join("/pub", "a b"), "/pub/a b");
        assert_eq!(split("/pub/a b"), Some(("/pub", "a b")));
        assert_eq!(split("/a"), Some(("/", "a")));
        assert_eq!(split("/"), None);
    }
}
