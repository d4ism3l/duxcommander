//! Propiedades de ficheros locales: lo que dice el sistema de una entrada y el recuento de lo que
//! contiene una carpeta o una selección, sin seguir enlaces simbólicos.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;

/// Datos de una entrada. Lo que el sistema no da queda en `None`.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Props {
    pub name: String,
    pub path: String,
    /// `file`, `dir`, `link` u `other`.
    pub kind: &'static str,
    pub link_target: Option<String>,
    /// El enlace apunta a algo que no existe.
    pub link_broken: bool,
    /// Si es un enlace, tipo de aquello a lo que apunta.
    pub target_kind: Option<&'static str>,
    pub size: u64,
    /// Espacio ocupado en disco (Unix).
    pub allocated: Option<u64>,
    pub modified_ms: Option<i64>,
    pub accessed_ms: Option<i64>,
    pub created_ms: Option<i64>,
    /// Último cambio de metadatos (Unix).
    pub changed_ms: Option<i64>,
    /// Permisos y bits especiales (Unix).
    pub mode: Option<u32>,
    pub uid: Option<u32>,
    pub gid: Option<u32>,
    pub owner: Option<String>,
    pub group: Option<String>,
    pub inode: Option<u64>,
    pub links: Option<u64>,
    pub readonly: bool,
    pub hidden: bool,
}

/// Lo que hay dentro de las raíces contadas.
#[derive(Debug, Clone, Copy, Default, Serialize, PartialEq, Eq)]
pub struct Totals {
    pub files: u64,
    pub dirs: u64,
    /// Suma de tamaños aparentes.
    pub bytes: u64,
    /// Espacio en disco; los enlaces duros cuentan una vez (Unix).
    pub allocated: u64,
    /// Carpetas o entradas que no se pudieron leer.
    pub errors: u64,
}

fn ms(time: std::io::Result<SystemTime>) -> Option<i64> {
    let time = time.ok()?;
    Some(match time.duration_since(UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_millis()).unwrap_or(i64::MAX),
        Err(e) => -i64::try_from(e.duration().as_millis()).unwrap_or(i64::MAX),
    })
}

fn kind_of(ft: fs::FileType) -> &'static str {
    if ft.is_symlink() {
        "link"
    } else if ft.is_dir() {
        "dir"
    } else if ft.is_file() {
        "file"
    } else {
        "other"
    }
}

#[cfg(unix)]
fn allocated(meta: &fs::Metadata) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    Some(meta.blocks().saturating_mul(512))
}

#[cfg(not(unix))]
fn allocated(_meta: &fs::Metadata) -> Option<u64> {
    None
}

#[cfg(windows)]
fn hidden(meta: &fs::Metadata, _name: &str) -> bool {
    use std::os::windows::fs::MetadataExt;
    meta.file_attributes() & 0x2 != 0
}

#[cfg(not(windows))]
fn hidden(_meta: &fs::Metadata, name: &str) -> bool {
    name.starts_with('.')
}

/// Propiedades de `path` sin seguir el enlace, si lo es.
pub fn inspect(path: &Path) -> std::io::Result<Props> {
    let meta = fs::symlink_metadata(path)?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_string_lossy().into_owned());
    let kind = kind_of(meta.file_type());
    let (link_target, link_broken, target_kind) = if kind == "link" {
        let target = fs::read_link(path).ok().map(|t| t.to_string_lossy().into_owned());
        match fs::metadata(path) {
            Ok(m) => (target, false, Some(kind_of(m.file_type()))),
            Err(_) => (target, true, None),
        }
    } else {
        (None, false, None)
    };
    let mut props = Props {
        hidden: hidden(&meta, &name),
        name,
        path: path.to_string_lossy().into_owned(),
        kind,
        link_target,
        link_broken,
        target_kind,
        size: meta.len(),
        allocated: allocated(&meta),
        modified_ms: ms(meta.modified()),
        accessed_ms: ms(meta.accessed()),
        created_ms: ms(meta.created()),
        changed_ms: None,
        mode: None,
        uid: None,
        gid: None,
        owner: None,
        group: None,
        inode: None,
        links: None,
        readonly: meta.permissions().readonly(),
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        props.changed_ms = Some(meta.ctime().saturating_mul(1000).saturating_add(meta.ctime_nsec() / 1_000_000));
        props.mode = Some(meta.mode() & 0o7777);
        props.uid = Some(meta.uid());
        props.gid = Some(meta.gid());
        props.owner = user_name(meta.uid());
        props.group = group_name(meta.gid());
        props.inode = Some(meta.ino());
        props.links = Some(meta.nlink());
    }
    Ok(props)
}

/// Nombre del usuario `uid`, si el sistema lo conoce.
#[cfg(unix)]
pub fn user_name(uid: u32) -> Option<String> {
    let mut size = 1024;
    while size <= 1 << 20 {
        let mut buf = vec![0 as libc::c_char; size];
        let mut pwd = std::mem::MaybeUninit::<libc::passwd>::zeroed();
        let mut out: *mut libc::passwd = std::ptr::null_mut();
        // SAFETY: `pwd` y `buf` son memoria propia del tamaño indicado; la llamada solo escribe en
        // ellas y deja en `out` un puntero a `pwd` o nulo.
        let rc = unsafe { libc::getpwuid_r(uid, pwd.as_mut_ptr(), buf.as_mut_ptr(), buf.len(), &mut out) };
        if rc == libc::ERANGE {
            size *= 4;
            continue;
        }
        if rc != 0 || out.is_null() {
            return None;
        }
        // SAFETY: `out` no es nulo, así que `pwd` está relleno y `pw_name` apunta dentro de `buf`,
        // que sigue vivo, a una cadena terminada en nulo.
        let name = unsafe { std::ffi::CStr::from_ptr(pwd.assume_init().pw_name) };
        return Some(name.to_string_lossy().into_owned());
    }
    None
}

/// Nombre del grupo `gid`, si el sistema lo conoce.
#[cfg(unix)]
pub fn group_name(gid: u32) -> Option<String> {
    let mut size = 1024;
    while size <= 1 << 20 {
        let mut buf = vec![0 as libc::c_char; size];
        let mut grp = std::mem::MaybeUninit::<libc::group>::zeroed();
        let mut out: *mut libc::group = std::ptr::null_mut();
        // SAFETY: como en `user_name`, con la estructura `group`.
        let rc = unsafe { libc::getgrgid_r(gid, grp.as_mut_ptr(), buf.as_mut_ptr(), buf.len(), &mut out) };
        if rc == libc::ERANGE {
            size *= 4;
            continue;
        }
        if rc != 0 || out.is_null() {
            return None;
        }
        // SAFETY: como en `user_name`.
        let name = unsafe { std::ffi::CStr::from_ptr(grp.assume_init().gr_name) };
        return Some(name.to_string_lossy().into_owned());
    }
    None
}

#[cfg(unix)]
fn disk_id(meta: &fs::Metadata) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    (meta.nlink() > 1 && !meta.is_dir()).then(|| (meta.dev(), meta.ino()))
}

#[cfg(not(unix))]
fn disk_id(_meta: &fs::Metadata) -> Option<(u64, u64)> {
    None
}

/// Cuenta ficheros, carpetas y bytes de `roots` y de todo lo que hay debajo, sin seguir enlaces.
/// Si solo hay una raíz y es carpeta, ella misma no cuenta. `progress` recibe el recuento como
/// mucho cada `every`. Devuelve `None` si `cancel` se activa.
pub fn count(roots: &[PathBuf], cancel: &AtomicBool, every: Duration, mut progress: impl FnMut(&Totals)) -> Option<Totals> {
    let mut totals = Totals::default();
    let mut seen = HashSet::new();
    let mut stack: Vec<PathBuf> = Vec::new();
    let mut last = Instant::now();
    let skip_root = roots.len() == 1;
    let mut add = |meta: &fs::Metadata, totals: &mut Totals, counted: bool| {
        if counted {
            if meta.is_dir() { totals.dirs += 1 } else { totals.files += 1 }
        }
        if meta.is_dir() {
            if counted {
                totals.allocated += allocated(meta).unwrap_or(0);
            }
            return;
        }
        totals.bytes += meta.len();
        if disk_id(meta).is_none_or(|id| seen.insert(id)) {
            totals.allocated += allocated(meta).unwrap_or(0);
        }
    };
    for root in roots {
        match fs::symlink_metadata(root) {
            Ok(meta) => {
                add(&meta, &mut totals, !(skip_root && meta.is_dir()));
                if meta.is_dir() {
                    stack.push(root.clone());
                }
            }
            Err(_) => totals.errors += 1,
        }
    }
    while let Some(dir) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let Ok(read) = fs::read_dir(&dir) else {
            totals.errors += 1;
            continue;
        };
        for entry in read {
            let meta = match entry.and_then(|e| e.metadata().map(|m| (e.path(), m))) {
                Ok((path, meta)) => {
                    if meta.is_dir() {
                        stack.push(path);
                    }
                    meta
                }
                Err(_) => {
                    totals.errors += 1;
                    continue;
                }
            };
            add(&meta, &mut totals, true);
        }
        if last.elapsed() >= every {
            last = Instant::now();
            progress(&totals);
        }
    }
    Some(totals)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspecciona_fichero_carpeta_y_enlaces() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("a.txt");
        fs::write(&file, b"hola").unwrap();
        let p = inspect(&file).unwrap();
        assert_eq!((p.name.as_str(), p.kind, p.size), ("a.txt", "file", 4));
        assert!(p.modified_ms.is_some() && !p.hidden && p.link_target.is_none());
        assert_eq!(inspect(tmp.path()).unwrap().kind, "dir");
        assert!(inspect(&tmp.path().join("nada")).is_err());
        #[cfg(unix)]
        {
            assert_eq!(p.owner, user_name(p.uid.unwrap()));
            assert!(p.owner.is_some() && p.group.is_some() && p.mode.is_some());
            assert_eq!(p.links, Some(1));
            let link = tmp.path().join(".enlace");
            std::os::unix::fs::symlink("a.txt", &link).unwrap();
            let l = inspect(&link).unwrap();
            assert_eq!((l.kind, l.target_kind, l.link_broken, l.hidden), ("link", Some("file"), false, true));
            assert_eq!(l.link_target.as_deref(), Some("a.txt"));
            let roto = tmp.path().join("roto");
            std::os::unix::fs::symlink("no-existe", &roto).unwrap();
            let r = inspect(&roto).unwrap();
            assert!(r.link_broken && r.target_kind.is_none());
        }
    }

    #[test]
    fn cuenta_contenido_sin_seguir_enlaces_y_se_puede_cancelar() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("raiz");
        fs::create_dir_all(root.join("sub/dentro")).unwrap();
        fs::write(root.join("uno"), vec![0u8; 100]).unwrap();
        fs::write(root.join("sub/dos"), vec![0u8; 50]).unwrap();
        fs::write(root.join("sub/dentro/tres"), vec![0u8; 7]).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(tmp.path(), root.join("bucle")).unwrap();
            fs::hard_link(root.join("uno"), root.join("uno-duro")).unwrap();
        }
        let cancel = AtomicBool::new(false);
        let t = count(std::slice::from_ref(&root), &cancel, Duration::ZERO, |_| {}).unwrap();
        assert_eq!(t.dirs, 2);
        assert_eq!(t.errors, 0);
        #[cfg(unix)]
        {
            assert_eq!(t.files, 5);
            assert_eq!(t.bytes, 100 + 100 + 50 + 7 + fs::symlink_metadata(root.join("bucle")).unwrap().len());
            let solo = count(&[root.join("uno")], &cancel, Duration::ZERO, |_| {}).unwrap();
            let duros = count(&[root.join("uno"), root.join("uno-duro")], &cancel, Duration::ZERO, |_| {}).unwrap();
            assert_eq!((duros.files, duros.bytes), (2, 200));
            assert_eq!(duros.allocated, solo.allocated);
        }
        let varias = count(&[root.join("sub"), root.join("uno"), tmp.path().join("falta")], &cancel, Duration::ZERO, |_| {}).unwrap();
        assert_eq!((varias.dirs, varias.files, varias.errors), (2, 3, 1));
        cancel.store(true, Ordering::Relaxed);
        assert!(count(&[root], &cancel, Duration::ZERO, |_| {}).is_none());
    }
}
