//! Discos físicos que ocupa un trabajo y cuántos trabajos admite cada uno a la vez, para el
//! segundo nivel de turnos: un disco duro o una memoria USB nunca reciben dos trabajos.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use dux_extras::media::{self, MediaInfo, MediaKind};

use crate::settings::QueueSettings;

/// Rutas distintas que se miran como mucho: los orígenes de una selección suelen compartir carpeta.
const MAX_PROBES: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slot {
    pub key: String,
    pub cap: usize,
}

/// Trabajos a la vez que admite un disco de ese medio.
pub fn capacity(info: &MediaInfo, queue: &QueueSettings, cpus: u32) -> usize {
    match info.kind {
        MediaKind::Hdd | MediaKind::Usb => 1,
        _ if queue.mode == "manual" => queue.same_device.max(1) as usize,
        _ => media::recommend(info, info, cpus).same_device.max(1) as usize,
    }
}

/// Los discos de una lista de medios ya detectados, sin repetir; los que no se identifican no cuentan.
pub fn from_media(found: &[MediaInfo], queue: &QueueSettings, cpus: u32) -> Vec<Slot> {
    let mut slots: BTreeMap<String, usize> = BTreeMap::new();
    for info in found.iter().filter(|i| !i.disk.is_empty() && i.kind != MediaKind::Unknown) {
        let key = format!("{}:{}", info.kind.as_str(), info.disk);
        let cap = capacity(info, queue, cpus);
        slots.entry(key).and_modify(|c| *c = (*c).min(cap)).or_insert(cap);
    }
    slots.into_iter().map(|(key, cap)| Slot { key, cap }).collect()
}

/// Los discos de los orígenes (por su carpeta) y del destino.
pub fn of_paths(sources: &[PathBuf], dest: Option<&Path>, queue: &QueueSettings) -> Vec<Slot> {
    let mut dirs: Vec<&Path> = Vec::new();
    for dir in dest.into_iter().chain(sources.iter().map(|s| s.parent().unwrap_or(s))) {
        if dirs.len() >= MAX_PROBES {
            break;
        }
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    let found: Vec<MediaInfo> = dirs.iter().map(|d| media::detect(d)).collect();
    from_media(&found, queue, media::machine().cpus)
}

/// Hilos para los ficheros pequeños al copiar de la carpeta de `source` a `dest`: el valor
/// manual o el recomendado para los dos medios y el equipo.
pub fn small_threads(source: Option<&Path>, dest: &Path, queue: &QueueSettings) -> usize {
    if queue.mode == "manual" {
        return queue.small_workers.max(1) as usize;
    }
    let to = media::detect(dest);
    let from = source.map(|s| media::detect(s.parent().unwrap_or(s))).unwrap_or_else(|| to.clone());
    media::recommend(&from, &to, media::machine().cpus).small_workers.max(1) as usize
}

/// Los hilos para ficheros pequeños de un trabajo de copiar o mover; uno para el resto.
pub fn small_threads_of(job: &dux_ops::Job, queue: &QueueSettings) -> usize {
    match job {
        dux_ops::Job::Copy { sources, dest_dir, .. } | dux_ops::Job::Move { sources, dest_dir, .. } => small_threads(sources.first().map(PathBuf::as_path), dest_dir, queue),
        dux_ops::Job::Delete { .. } => 1,
    }
}

pub fn of_job(job: &dux_ops::Job, queue: &QueueSettings) -> Vec<Slot> {
    match job {
        dux_ops::Job::Copy { sources, dest_dir, .. } | dux_ops::Job::Move { sources, dest_dir, .. } => of_paths(sources, Some(dest_dir), queue),
        dux_ops::Job::Delete { sources, .. } => of_paths(sources, None, queue),
    }
}

/// Límite global efectivo: el menor entre «Trabajos de copia a la vez» (0 = sin límite propio) y
/// «Destinos distintos a la vez» de la cola.
pub fn global_limit(max_jobs: u32, queue: &QueueSettings) -> usize {
    let devices = if queue.mode == "manual" { queue.parallel_devices } else { media::parallel_devices(media::machine().cpus) };
    let devices = devices.max(1) as usize;
    if max_jobs == 0 { devices } else { devices.min(max_jobs as usize) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(kind: MediaKind, disk: &str) -> MediaInfo {
        MediaInfo { kind, disk: disk.into(), fs: String::new(), mount: String::new() }
    }

    #[test]
    fn un_disco_duro_admite_uno_y_el_mismo_disco_no_se_repite() {
        let q = QueueSettings::default();
        let slots = from_media(&[info(MediaKind::Hdd, "sda"), info(MediaKind::Nvme, "nvme0n1"), info(MediaKind::Hdd, "sda"), info(MediaKind::Unknown, ""), info(MediaKind::Ssd, "")], &q, 16);
        assert_eq!(slots, vec![Slot { key: "hdd:sda".into(), cap: 1 }, Slot { key: "nvme:nvme0n1".into(), cap: 2 }]);
    }

    #[test]
    fn en_manual_manda_el_ajuste_salvo_en_disco_duro_y_usb() {
        let q = QueueSettings { mode: "manual".into(), same_device: 3, ..QueueSettings::default() };
        assert_eq!(capacity(&info(MediaKind::Ssd, "sda"), &q, 8), 3);
        assert_eq!(capacity(&info(MediaKind::Usb, "sdb"), &q, 8), 1);
        let q = QueueSettings { mode: "manual".into(), parallel_devices: 3, ..QueueSettings::default() };
        assert_eq!(global_limit(0, &q), 3);
        assert_eq!(global_limit(2, &q), 2);
    }
}
