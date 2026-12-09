//! Utilidades de disco compartidas: lectura con tope de tamaño y escritura atómica.

use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

/// Lee un fichero entero negándose a pasar de `max` bytes, para que un fichero enorme o un
/// dispositivo no agoten la memoria.
pub(crate) fn read_capped(path: &Path, max: u64) -> io::Result<Vec<u8>> {
    let file = fs::File::open(path)?;
    let mut out = Vec::new();
    file.take(max + 1).read_to_end(&mut out)?;
    if out.len() as u64 > max {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "too_large"));
    }
    Ok(out)
}

pub(crate) fn random_hex(bytes: usize) -> io::Result<String> {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf).map_err(|_| io::Error::other("no_random"))?;
    Ok(buf.iter().map(|b| format!("{b:02x}")).collect())
}

/// Escribe `data` en un temporal de la misma carpeta y lo renombra sobre `path`, de modo que un
/// corte nunca deja el fichero a medias. En Unix el fichero nace ya con `mode`.
pub(crate) fn atomic_write(path: &Path, data: &[u8], mode: Option<u32>) -> io::Result<()> {
    let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."));
    let name = path.file_name().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no_name"))?;
    let mut tmp_name = std::ffi::OsString::from(".");
    tmp_name.push(name);
    tmp_name.push(format!(".{}.tmp", random_hex(6)?));
    let tmp = dir.join(tmp_name);

    let mut options = fs::File::options();
    options.write(true).create_new(true);
    apply_mode(&mut options, mode);
    let result = (|| {
        let mut file = options.open(&tmp)?;
        file.write_all(data)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

#[cfg(unix)]
pub(crate) fn apply_mode(options: &mut fs::OpenOptions, mode: Option<u32>) {
    use std::os::unix::fs::OpenOptionsExt;
    if let Some(mode) = mode {
        options.mode(mode);
    }
}

#[cfg(not(unix))]
pub(crate) fn apply_mode(_options: &mut fs::OpenOptions, _mode: Option<u32>) {}

/// Crea la carpeta si falta; en Unix, privada (`0700`).
pub(crate) fn ensure_private_dir(dir: &Path) -> io::Result<()> {
    if dir.as_os_str().is_empty() || fs::symlink_metadata(dir).is_ok() {
        return Ok(());
    }
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir)
}

/// Carpeta personal del usuario, o `None` si el entorno no la da.
pub(crate) fn home_dir() -> Option<PathBuf> {
    std::env::home_dir().filter(|p| !p.as_os_str().is_empty())
}

/// Expande un `~/` inicial; el resto de la ruta se deja tal cual.
pub(crate) fn expand_home(path: &Path) -> PathBuf {
    let Some(text) = path.to_str() else { return path.to_path_buf() };
    if text == "~" {
        return home_dir().unwrap_or_else(|| path.to_path_buf());
    }
    match text.strip_prefix("~/").or_else(|| text.strip_prefix("~\\")) {
        Some(rest) => home_dir().map(|h| h.join(rest)).unwrap_or_else(|| path.to_path_buf()),
        None => path.to_path_buf(),
    }
}
