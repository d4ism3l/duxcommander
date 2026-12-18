use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::Serialize;

/// Tamaño máximo de un fichero que se edita en el visor.
pub const EDIT_LIMIT: u64 = 5 * 1024 * 1024;
const BOM: &[u8] = b"\xEF\xBB\xBF";

/// Texto de un fichero para editarlo y lo necesario para guardarlo sin pisar cambios ajenos.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct TextFile {
    pub path: String,
    pub text: String,
    /// Fecha de modificación al leerlo, en milisegundos; guardar comprueba que no ha cambiado.
    pub mtime_ms: i64,
    pub bom: bool,
}

/// Lee un fichero de texto UTF-8 local de hasta `EDIT_LIMIT` bytes.
pub fn read(path: &Path) -> Result<TextFile, String> {
    let meta = fs::metadata(path).map_err(|e| crate::attrs::code(&e))?;
    if meta.is_dir() {
        return Err("is_a_directory".to_owned());
    }
    if meta.len() > EDIT_LIMIT {
        return Err("too_large_to_edit".to_owned());
    }
    let bytes = fs::read(path).map_err(|e| crate::attrs::code(&e))?;
    let (bom, body) = match bytes.strip_prefix(BOM) {
        Some(rest) => (true, rest.to_vec()),
        None => (false, bytes),
    };
    if body.contains(&0) {
        return Err("binary_file".to_owned());
    }
    let text = String::from_utf8(body).map_err(|_| "not_utf8".to_owned())?;
    Ok(TextFile { path: path.to_string_lossy().into_owned(), text, mtime_ms: mtime_ms(&meta), bom })
}

/// Guarda `text` en `path` sin dejarlo a medias: escribe un temporal en la misma carpeta, lo
/// sincroniza y lo renombra encima. Si el fichero cambió en disco desde `expected_mtime_ms`, no
/// escribe y devuelve `changed_on_disk`. Devuelve la nueva fecha de modificación.
pub fn save(path: &Path, text: &str, expected_mtime_ms: i64, bom: bool) -> Result<i64, String> {
    if text.len() as u64 > EDIT_LIMIT {
        return Err("too_large_to_edit".to_owned());
    }
    let target = fs::canonicalize(path).map_err(|e| crate::attrs::code(&e))?;
    let meta = fs::metadata(&target).map_err(|e| crate::attrs::code(&e))?;
    if mtime_ms(&meta) != expected_mtime_ms {
        return Err("changed_on_disk".to_owned());
    }
    if meta.permissions().readonly() {
        return Err("read_only".to_owned());
    }
    let temp = temp_beside(&target)?;
    let written = (|| {
        let mut file = fs::File::options().write(true).create_new(true).open(&temp).map_err(|e| crate::attrs::code(&e))?;
        if bom {
            file.write_all(BOM).map_err(|e| crate::attrs::code(&e))?;
        }
        file.write_all(text.as_bytes()).map_err(|e| crate::attrs::code(&e))?;
        file.sync_all().map_err(|e| crate::attrs::code(&e))?;
        fs::set_permissions(&temp, meta.permissions()).map_err(|e| crate::attrs::code(&e))?;
        fs::rename(&temp, &target).map_err(|e| crate::attrs::code(&e))
    })();
    if let Err(code) = written {
        let _ = fs::remove_file(&temp);
        return Err(code);
    }
    let after = fs::metadata(&target).map_err(|e| crate::attrs::code(&e))?;
    Ok(mtime_ms(&after))
}

fn temp_beside(target: &Path) -> Result<PathBuf, String> {
    let dir = target.parent().ok_or("no_parent")?;
    let name = target.file_name().ok_or("no_parent")?.to_string_lossy();
    let stamp = std::time::SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    Ok(dir.join(format!(".{name}.duxedit-{stamp}")))
}

fn mtime_ms(meta: &fs::Metadata) -> i64 {
    meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_millis() as i64).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn lee_edita_y_guarda_conservando_el_bom_y_sin_temporales() {
        let d = dir();
        let f = d.path().join("notas.txt");
        fs::write(&f, b"\xEF\xBB\xBFhola\n").unwrap();
        let doc = read(&f).unwrap();
        assert_eq!(doc.text, "hola\n");
        assert!(doc.bom);
        let new_mtime = save(&f, "adiós\n", doc.mtime_ms, doc.bom).unwrap();
        assert_eq!(fs::read(&f).unwrap(), "\u{FEFF}adiós\n".as_bytes());
        assert!(new_mtime > 0);
        assert_eq!(fs::read_dir(d.path()).unwrap().count(), 1, "no quedan temporales");
    }

    #[test]
    fn no_pisa_un_fichero_que_cambio_en_disco() {
        let d = dir();
        let f = d.path().join("a.txt");
        fs::write(&f, "uno").unwrap();
        let doc = read(&f).unwrap();
        assert_eq!(save(&f, "dos", doc.mtime_ms - 1000, false).unwrap_err(), "changed_on_disk");
        assert_eq!(fs::read_to_string(&f).unwrap(), "uno");
    }

    #[test]
    fn rechaza_binarios_otras_codificaciones_y_ficheros_grandes() {
        let d = dir();
        let bin = d.path().join("b.bin");
        fs::write(&bin, [b'a', 0, b'b']).unwrap();
        assert_eq!(read(&bin).unwrap_err(), "binary_file");
        let latin = d.path().join("l.txt");
        fs::write(&latin, [b'a', 0xE9]).unwrap();
        assert_eq!(read(&latin).unwrap_err(), "not_utf8");
        let big = d.path().join("g.txt");
        fs::write(&big, vec![b'a'; (EDIT_LIMIT + 1) as usize]).unwrap();
        assert_eq!(read(&big).unwrap_err(), "too_large_to_edit");
    }

    #[cfg(unix)]
    #[test]
    fn guardar_por_un_enlace_simbolico_escribe_el_destino_y_conserva_el_enlace() {
        let d = dir();
        let real = d.path().join("real.txt");
        let link = d.path().join("enlace.txt");
        fs::write(&real, "x").unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let doc = read(&link).unwrap();
        save(&link, "y", doc.mtime_ms, false).unwrap();
        assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(fs::read_to_string(&real).unwrap(), "y");
    }
}
