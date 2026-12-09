use std::ffi::OsString;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Dir,
    Symlink,
    Other,
}

/// Una entrada de un listado. El nombre se conserva tal cual lo da el sistema de ficheros
/// (puede no ser UTF-8 válido); `display` es la versión para mostrar y ordenar.
#[derive(Debug, Clone)]
pub struct Entry {
    pub name: OsString,
    pub display: String,
    pub kind: EntryKind,
    /// Destino de un enlace simbólico que apunta a un directorio.
    pub links_to_dir: bool,
    pub hidden: bool,
    pub readonly: bool,
    pub size: u64,
    /// Milisegundos desde la época Unix; `None` si el sistema no lo da.
    pub modified_ms: Option<i64>,
}

impl Entry {
    pub fn is_dir_like(&self) -> bool {
        self.kind == EntryKind::Dir || self.links_to_dir
    }

    /// Extensión en minúsculas, sin punto. Las carpetas y los ficheros que solo empiezan por
    /// punto (`.bashrc`) no tienen extensión.
    pub fn ext(&self) -> &str {
        if self.is_dir_like() {
            return "";
        }
        split_ext(&self.display).1
    }

    pub fn stem(&self) -> &str {
        if self.is_dir_like() {
            return &self.display;
        }
        split_ext(&self.display).0
    }
}

/// Divide `nombre.ext` en (`nombre`, `ext`). Un punto inicial no cuenta como separador. Si el
/// nombre es una ruta relativa (vista de rama), solo cuenta el último componente.
pub fn split_ext(name: &str) -> (&str, &str) {
    let start = name.rfind(std::path::is_separator).map_or(0, |i| i + 1);
    match name[start..].rfind('.') {
        Some(i) if i > 0 && start + i + 1 < name.len() => (&name[..start + i], &name[start + i + 1..]),
        _ => (name, ""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn un_punto_inicial_no_es_extension() {
        assert_eq!(split_ext(".bashrc"), (".bashrc", ""));
        assert_eq!(split_ext("a.tar.gz"), ("a.tar", "gz"));
        assert_eq!(split_ext("sin_ext"), ("sin_ext", ""));
        assert_eq!(split_ext("fin."), ("fin.", ""));
        assert_eq!(split_ext("src/main.rs"), ("src/main", "rs"));
        assert_eq!(split_ext("v1.2/LEEME"), ("v1.2/LEEME", ""));
        assert_eq!(split_ext("conf/.env"), ("conf/.env", ""));
    }
}
