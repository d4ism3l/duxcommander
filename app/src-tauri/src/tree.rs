//! Árbol de carpetas: hijos de una carpeta, solo directorios, cargados bajo demanda.

use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

/// Tope de entradas que se miran para saber si una carpeta tiene subcarpetas.
const PROBE_LIMIT: usize = 4096;

#[derive(Debug, Serialize, PartialEq)]
pub struct TreeNode {
    pub name: String,
    pub path: String,
    pub has_children: bool,
    pub hidden: bool,
    pub link: bool,
}

fn is_hidden(path: &Path, name: &str) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if let Ok(meta) = fs::symlink_metadata(path) {
            return meta.file_attributes() & 0x2 != 0;
        }
        let _ = name;
        false
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        name.starts_with('.')
    }
}

fn has_subdirs(dir: &Path, show_hidden: bool) -> bool {
    let Ok(read) = fs::read_dir(dir) else { return false };
    for entry in read.flatten().take(PROBE_LIMIT) {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if !show_hidden && is_hidden(&path, &name) {
            continue;
        }
        if path.is_dir() {
            return true;
        }
    }
    false
}

/// Subcarpetas directas de `dir`, ordenadas de forma natural. Los enlaces a carpetas se
/// muestran pero no se sondean, para no recorrer ciclos.
pub fn children(dir: &Path, show_hidden: bool) -> Result<Vec<TreeNode>, String> {
    let read = fs::read_dir(dir).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => "not_found".to_owned(),
        std::io::ErrorKind::PermissionDenied => "permission_denied".to_owned(),
        _ => "io".to_owned(),
    })?;
    let mut out = Vec::new();
    for entry in read.flatten() {
        let path: PathBuf = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let link = entry.file_type().map(|t| t.is_symlink()).unwrap_or(false);
        if !path.is_dir() {
            continue;
        }
        let hidden = is_hidden(&path, &name);
        if hidden && !show_hidden {
            continue;
        }
        let has_children = link || has_subdirs(&path, show_hidden);
        out.push(TreeNode { name, path: path.to_string_lossy().into_owned(), has_children, hidden, link });
    }
    out.sort_by(|a, b| dux_core::sort::natural_cmp(&a.name, &b.name));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_only_directories_in_natural_order() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::create_dir(root.join("dir10")).unwrap();
        fs::create_dir(root.join("dir2")).unwrap();
        fs::create_dir(root.join("dir2").join("inner")).unwrap();
        fs::write(root.join("file.txt"), b"x").unwrap();
        let nodes = children(root, false).unwrap();
        let names: Vec<_> = nodes.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(names, ["dir2", "dir10"]);
        assert!(nodes[0].has_children);
        assert!(!nodes[1].has_children);
    }

    #[cfg(unix)]
    #[test]
    fn hides_dot_directories_unless_asked() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir(tmp.path().join(".git")).unwrap();
        fs::create_dir(tmp.path().join("src")).unwrap();
        assert_eq!(children(tmp.path(), false).unwrap().len(), 1);
        let all = children(tmp.path(), true).unwrap();
        assert_eq!(all.len(), 2);
        assert!(all.iter().any(|n| n.hidden && n.name == ".git"));
    }

    #[test]
    fn missing_folder_reports_not_found() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(children(&tmp.path().join("nope"), false).unwrap_err(), "not_found");
    }
}
