//! Raíces navegables: unidades en Windows, puntos de montaje de usuario en Linux y macOS.

use std::path::PathBuf;

use serde::Serialize;

#[derive(Debug, Serialize, PartialEq)]
pub struct Root {
    pub path: String,
    pub label: String,
    pub kind: &'static str,
}

#[derive(Debug, Serialize)]
pub struct Roots {
    pub home: String,
    pub roots: Vec<Root>,
}

pub fn home_dir() -> PathBuf {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var).map(PathBuf::from).filter(|p| p.is_dir()).unwrap_or_else(|| PathBuf::from(if cfg!(windows) { "C:\\" } else { "/" }))
}

#[cfg(windows)]
pub fn list() -> Vec<Root> {
    (b'A'..=b'Z')
        .map(|c| format!("{}:\\", c as char))
        .filter(|p| std::path::Path::new(p).exists())
        .map(|p| Root { label: p[..2].to_owned(), path: p, kind: "drive" })
        .collect()
}

#[cfg(not(windows))]
pub fn list() -> Vec<Root> {
    let mut roots = vec![Root { path: "/".into(), label: "/".into(), kind: "drive" }];
    let mounts = std::fs::read_to_string("/proc/mounts").unwrap_or_default();
    roots.extend(parse_mounts(&mounts));
    roots
}

/// Montajes bajo `/media`, `/mnt`, `/run/media` y `/Volumes`: lo que el usuario reconoce como
/// discos. Las rutas de `/proc/mounts` escapan el espacio como `\040`.
#[cfg_attr(windows, allow(dead_code))]
pub fn parse_mounts(text: &str) -> Vec<Root> {
    let mut out: Vec<Root> = Vec::new();
    for line in text.lines() {
        let Some(raw) = line.split_whitespace().nth(1) else { continue };
        let path = raw.replace("\\040", " ").replace("\\011", "\t");
        let user_visible = ["/media/", "/mnt/", "/run/media/", "/Volumes/"].iter().any(|p| path.starts_with(p));
        if !user_visible || out.iter().any(|r| r.path == path) {
            continue;
        }
        let label = path.rsplit('/').next().unwrap_or(&path).to_owned();
        out.push(Root { path, label, kind: "removable" });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn solo_los_montajes_de_usuario_y_sin_repetir() {
        let text = "\
sysfs /sys sysfs rw 0 0
/dev/nvme0n1p2 / ext4 rw 0 0
/dev/sdb1 /media/ana/USB\\040DISK vfat rw 0 0
/dev/sdb1 /media/ana/USB\\040DISK vfat rw 0 0
/dev/sdc1 /mnt/datos ext4 rw 0 0
tmpfs /run/user/1000 tmpfs rw 0 0
";
        let roots = parse_mounts(text);
        assert_eq!(roots.len(), 2);
        assert_eq!((roots[0].path.as_str(), roots[0].label.as_str()), ("/media/ana/USB DISK", "USB DISK"));
        assert_eq!(roots[1].label, "datos");
    }
}
