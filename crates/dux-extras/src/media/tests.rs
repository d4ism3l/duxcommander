use std::path::Path;

use super::*;

fn info(kind: MediaKind, disk: &str) -> MediaInfo {
    MediaInfo { kind, disk: disk.into(), fs: String::new(), mount: String::new() }
}

#[test]
fn manda_el_medio_mas_lento_y_el_mismo_disco_duro_no_escribe_en_paralelo() {
    let nvme = info(MediaKind::Nvme, "nvme0n1");
    let hdd = info(MediaKind::Hdd, "sda");
    let usb = info(MediaKind::Usb, "sdb");
    assert_eq!(recommend(&nvme, &nvme, 16), Recommendation { same_device: 2, small_workers: 32 }, "medido en H5: un NVMe con fsync sigue ganando hasta 32 hilos");
    assert_eq!(recommend(&hdd, &nvme, 16).small_workers, 2, "un disco duro de origen limita los hilos");
    assert_eq!(recommend(&nvme, &usb, 16), Recommendation { same_device: 1, small_workers: 3 });
    assert_eq!(recommend(&hdd, &hdd, 16).same_device, 1);
    assert_eq!(recommend(&nvme, &info(MediaKind::Network, "nas"), 16).small_workers, 16);
    assert_eq!(recommend(&nvme, &nvme, 2).small_workers, 4, "como mucho dos hilos por núcleo");
    assert_eq!(recommend(&nvme, &nvme, 0).small_workers, 2, "nunca cero");
    assert_eq!((parallel_devices(2), parallel_devices(16), parallel_devices(64)), (2, 4, 4));
}

#[cfg(target_os = "linux")]
mod linux_sysfs {
    use std::fs;

    use super::*;
    use crate::media::linux::{classify, mount_of};

    const MOUNTINFO: &str = "\
34 2 259:5 / / rw,relatime shared:1 - ext4 /dev/nvme0n1p5 rw
55 34 259:2 / /home rw,relatime shared:48 - ext4 /dev/nvme0n1p2 rw
60 34 8:17 / /media/ana/USB\\040DISK rw,nosuid - vfat /dev/sdb1 rw
61 34 8:1 / /mnt/datos rw - ext4 /dev/sda1 rw
62 34 0:45 / /mnt/btr rw - btrfs /dev/mapper/vg-root rw
63 34 0:50 / /mnt/nas rw - nfs4 nas.local:/export rw
64 34 0:51 / /mnt/smb rw - cifs //fileserver/share rw
65 34 0:28 / /run/user/1000 rw - tmpfs tmpfs rw
";

    /// Un sysfs con un NVMe, un disco duro, una memoria USB y un LVM sobre el disco duro.
    fn sysfs(root: &Path) {
        let disk = |path: &str, rotational: &str, removable: &str| {
            let d = root.join("sys/devices").join(path);
            fs::create_dir_all(d.join("queue")).unwrap();
            fs::write(d.join("queue/rotational"), rotational).unwrap();
            fs::write(d.join("removable"), removable).unwrap();
            d
        };
        let part = |disk: &Path, name: &str| {
            let p = disk.join(name);
            fs::create_dir_all(&p).unwrap();
            fs::write(p.join("partition"), "1").unwrap();
            p
        };
        let nvme = disk("pci0/nvme/nvme0/nvme0n1", "0", "0");
        let sda = disk("pci0/ata1/host0/block/sda", "1", "0");
        let sdb = disk("pci0/usb2/2-1/host6/block/sdb", "1", "0");
        let dm = disk("virtual/block/dm-0", "0", "0");
        let class = root.join("sys/class/block");
        fs::create_dir_all(&class).unwrap();
        let link = |target: &Path, name: &str| std::os::unix::fs::symlink(target, class.join(name)).unwrap();
        link(&part(&nvme, "nvme0n1p2"), "nvme0n1p2");
        link(&part(&nvme, "nvme0n1p5"), "nvme0n1p5");
        let sda1 = part(&sda, "sda1");
        link(&sda1, "sda1");
        link(&part(&sdb, "sdb1"), "sdb1");
        link(&dm, "dm-0");
        fs::create_dir_all(dm.join("slaves")).unwrap();
        std::os::unix::fs::symlink(&sda1, dm.join("slaves/sda1")).unwrap();
        let dev = root.join("dev/mapper");
        fs::create_dir_all(&dev).unwrap();
        fs::write(root.join("dev/dm-0"), "").unwrap();
        std::os::unix::fs::symlink("../dm-0", dev.join("vg-root")).unwrap();
    }

    #[test]
    fn el_montaje_mas_profundo_gana_y_se_quitan_los_escapes() {
        let m = mount_of(Path::new("/media/ana/USB DISK/fotos"), MOUNTINFO).unwrap();
        assert_eq!((m.point.as_str(), m.fs.as_str(), m.source.as_str(), m.dev), ("/media/ana/USB DISK", "vfat", "/dev/sdb1", (8, 17)));
        assert_eq!(mount_of(Path::new("/home/ana"), MOUNTINFO).unwrap().point, "/home");
        assert_eq!(mount_of(Path::new("/etc"), MOUNTINFO).unwrap().point, "/");
    }

    #[test]
    fn se_reconoce_cada_medio_desde_sysfs() {
        let tmp = tempfile::tempdir().unwrap();
        sysfs(tmp.path());
        let (sys, dev) = (tmp.path().join("sys"), tmp.path().join("dev"));
        let kind = |p: &str| {
            let i = classify(Path::new(p), MOUNTINFO, &sys, &dev);
            (i.kind, i.disk)
        };
        assert_eq!(kind("/home/ana"), (MediaKind::Nvme, "nvme0n1".into()));
        assert_eq!(kind("/media/ana/USB DISK"), (MediaKind::Usb, "sdb".into()), "bajo /usb aunque gire");
        assert_eq!(kind("/mnt/datos/x"), (MediaKind::Hdd, "sda".into()));
        assert_eq!(kind("/mnt/btr"), (MediaKind::Hdd, "sda".into()), "LVM: el disco que lo forma");
        assert_eq!(kind("/mnt/nas/a"), (MediaKind::Network, "nas.local".into()));
        assert_eq!(kind("/mnt/smb"), (MediaKind::Network, "fileserver".into()));
        assert_eq!(kind("/run/user/1000/x").0, MediaKind::Memory);
        assert_eq!(classify(Path::new("/x"), "", &sys, &dev).kind, MediaKind::Unknown);
    }

    #[test]
    fn la_carpeta_personal_de_este_equipo_tiene_medio() {
        let home = std::env::var_os("HOME").map(std::path::PathBuf::from).unwrap_or_else(|| "/".into());
        let found = detect(&home);
        assert!(!found.mount.is_empty(), "{found:?}");
        assert!(machine().cpus >= 1);
    }
}
