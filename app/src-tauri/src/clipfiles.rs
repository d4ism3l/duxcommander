use std::path::{Path, PathBuf};

use percent_encoding::percent_decode_str;

/// Rutas de ficheros que hay en el portapapeles del sistema, en este orden: la lista de ficheros
/// que dejan los gestores de ficheros (`text/uri-list` en X11, el formato del sistema en Windows)
/// o, si no hay, un texto que sea solo URIs `file://` o rutas absolutas que existen.
pub fn read(text: impl FnOnce() -> Option<String>) -> Vec<PathBuf> {
    let listed = arboard::Clipboard::new().ok().and_then(|mut c| c.get().file_list().ok()).unwrap_or_default();
    let listed: Vec<PathBuf> = listed.into_iter().filter(|p| p.is_absolute() && p.exists()).collect();
    if !listed.is_empty() {
        return listed;
    }
    text().map(|t| from_text(&t, |p| p.exists())).unwrap_or_default()
}

/// Interpreta un texto copiado como lista de ficheros: una ruta o URI `file://` por línea, con la
/// primera línea `copy` o `cut` de los gestores de GNOME permitida. Vacío si alguna línea no lo es.
pub fn from_text(text: &str, exists: impl Fn(&Path) -> bool) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for (i, line) in text.lines().map(str::trim).filter(|l| !l.is_empty()).enumerate() {
        if i == 0 && (line == "copy" || line == "cut") {
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        let path = match line.strip_prefix("file://") {
            Some(rest) => {
                let rest = rest.strip_prefix("localhost").unwrap_or(rest);
                let decoded = percent_decode_str(rest).decode_utf8_lossy().into_owned();
                PathBuf::from(windows_drive(decoded))
            }
            None => PathBuf::from(line),
        };
        if !path.is_absolute() || !exists(&path) {
            return Vec::new();
        }
        out.push(path);
    }
    out
}

fn windows_drive(path: String) -> String {
    let b = path.as_bytes();
    if cfg!(windows) && b.len() > 2 && b[0] == b'/' && b[2] == b':' {
        path[1..].to_owned()
    } else {
        path
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(_: &Path) -> bool {
        true
    }

    #[cfg(unix)]
    #[test]
    fn uris_de_gestores_de_ficheros_y_rutas_sueltas() {
        assert_eq!(from_text("copy\nfile:///home/a/b%20c.txt\nfile:///tmp/d", all), vec![PathBuf::from("/home/a/b c.txt"), PathBuf::from("/tmp/d")]);
        assert_eq!(from_text("/etc/hosts\n", all), vec![PathBuf::from("/etc/hosts")]);
        assert_eq!(from_text("file://localhost/srv/x", all), vec![PathBuf::from("/srv/x")]);
    }

    #[cfg(unix)]
    #[test]
    fn un_texto_cualquiera_no_son_ficheros() {
        assert!(from_text("hola mundo", all).is_empty());
        assert!(from_text("/etc/hosts\nnota", all).is_empty());
        assert!(from_text("/no/existe", |_| false).is_empty());
        assert!(from_text("", all).is_empty());
    }
}
