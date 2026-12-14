use std::path::{Path, PathBuf};

use super::{MediaInfo, MediaKind};

const NETWORK_FS: &[&str] = &["nfs", "nfs4", "cifs", "smb3", "smbfs", "9p", "afs", "ceph", "glusterfs", "davfs", "fuse.sshfs", "fuse.rclone", "fuse.gvfsd-fuse", "fuse.s3fs"];
const MEMORY_FS: &[&str] = &["tmpfs", "ramfs"];

pub fn detect(path: &Path) -> MediaInfo {
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mountinfo = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
    classify(&canonical, &mountinfo, Path::new("/sys"), Path::new("/dev"))
}

pub fn memory() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    let line = text.lines().find(|l| l.starts_with("MemTotal:"))?;
    let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kb * 1024)
}

/// Una línea de `/proc/self/mountinfo` que interesa.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Mount {
    pub dev: (u32, u32),
    pub point: String,
    pub fs: String,
    pub source: String,
}

fn unescape(s: &str) -> String {
    s.replace("\\040", " ").replace("\\011", "\t").replace("\\012", "\n").replace("\\134", "\\")
}

/// El montaje más profundo que contiene `path`.
pub(super) fn mount_of(path: &Path, mountinfo: &str) -> Option<Mount> {
    let mut best: Option<Mount> = None;
    for line in mountinfo.lines() {
        let Some((left, right)) = line.split_once(" - ") else { continue };
        let fields: Vec<&str> = left.split(' ').collect();
        let tail: Vec<&str> = right.split(' ').collect();
        let (Some(dev), Some(point), Some(fs), Some(source)) = (fields.get(2), fields.get(4), tail.first(), tail.get(1)) else { continue };
        let point = unescape(point);
        if !path.starts_with(&point) {
            continue;
        }
        let Some((major, minor)) = dev.split_once(':').and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?))) else { continue };
        if best.as_ref().is_none_or(|b| point.len() >= b.point.len()) {
            best = Some(Mount { dev: (major, minor), point, fs: (*fs).to_owned(), source: unescape(source) });
        }
    }
    best
}

/// Carpeta de sysfs del dispositivo de bloques del montaje: por el nombre del dispositivo de
/// origen (sirve también con btrfs, cuyo `st_dev` es anónimo) o por `major:minor`.
fn block_dir(mount: &Mount, sys: &Path, dev: &Path) -> Option<PathBuf> {
    if let Some(name) = mount.source.strip_prefix("/dev/") {
        let real = std::fs::canonicalize(dev.join(name)).ok();
        let base = real.as_deref().and_then(Path::file_name).map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| name.rsplit('/').next().unwrap_or(name).to_owned());
        let dir = sys.join("class/block").join(&base);
        if dir.exists() {
            return std::fs::canonicalize(&dir).ok().or(Some(dir));
        }
    }
    if mount.dev.0 != 0 {
        let dir = sys.join(format!("dev/block/{}:{}", mount.dev.0, mount.dev.1));
        if dir.exists() {
            return std::fs::canonicalize(&dir).ok().or(Some(dir));
        }
    }
    None
}

/// El disco físico: sube de la partición al disco y baja de LVM, cifrado o RAID al primer
/// dispositivo que lo forma.
fn physical(mut dir: PathBuf) -> PathBuf {
    for _ in 0..6 {
        if dir.join("partition").exists()
            && let Some(parent) = dir.parent()
        {
            dir = parent.to_path_buf();
            continue;
        }
        let slave = std::fs::read_dir(dir.join("slaves")).ok().and_then(|mut it| it.find_map(|e| e.ok())).map(|e| e.path());
        match slave.and_then(|s| std::fs::canonicalize(s).ok()) {
            Some(next) => dir = next,
            None => break,
        }
    }
    dir
}

fn read_flag(path: PathBuf) -> Option<bool> {
    std::fs::read_to_string(path).ok().map(|s| s.trim() == "1")
}

pub(super) fn classify(path: &Path, mountinfo: &str, sys: &Path, dev: &Path) -> MediaInfo {
    let Some(mount) = mount_of(path, mountinfo) else { return MediaInfo::unknown() };
    let fs_kind = |kind: MediaKind, disk: String| MediaInfo { kind, disk, fs: mount.fs.clone(), mount: mount.point.clone() };
    if NETWORK_FS.contains(&mount.fs.as_str()) {
        let server = mount.source.trim_start_matches("//").split([':', '/']).next().unwrap_or_default().to_owned();
        return fs_kind(MediaKind::Network, server);
    }
    if MEMORY_FS.contains(&mount.fs.as_str()) {
        return fs_kind(MediaKind::Memory, String::new());
    }
    let Some(block) = block_dir(&mount, sys, dev) else { return fs_kind(MediaKind::Unknown, String::new()) };
    let disk = physical(block);
    let name = disk.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let usb = disk.to_string_lossy().contains("/usb");
    let kind = if usb || name.starts_with("mmcblk") || read_flag(disk.join("removable")) == Some(true) {
        MediaKind::Usb
    } else if name.starts_with("nvme") {
        MediaKind::Nvme
    } else if name.starts_with("loop") || name.starts_with("zram") {
        MediaKind::Unknown
    } else {
        match read_flag(disk.join("queue/rotational")) {
            Some(true) => MediaKind::Hdd,
            Some(false) => MediaKind::Ssd,
            None => MediaKind::Unknown,
        }
    };
    fs_kind(kind, name)
}
