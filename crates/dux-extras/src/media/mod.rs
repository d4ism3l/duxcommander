//! Tipo de medio de una carpeta (NVMe, SSD, disco duro, USB, red…) y los valores de copia que
//! le convienen según el equipo. La cola de copias lo usa para decidir cuánto paralelismo dar a
//! cada destino.

use std::path::Path;

use serde::{Deserialize, Serialize};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;
#[cfg(test)]
mod tests;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    Nvme,
    Ssd,
    Hdd,
    /// Memoria USB, tarjeta SD o cualquier disco extraíble.
    Usb,
    Network,
    /// Sistema de ficheros en memoria (tmpfs).
    Memory,
    #[default]
    Unknown,
}

impl MediaKind {
    pub fn as_str(self) -> &'static str {
        match self {
            MediaKind::Nvme => "nvme",
            MediaKind::Ssd => "ssd",
            MediaKind::Hdd => "hdd",
            MediaKind::Usb => "usb",
            MediaKind::Network => "network",
            MediaKind::Memory => "memory",
            MediaKind::Unknown => "unknown",
        }
    }

    pub const ALL: [MediaKind; 7] = [MediaKind::Nvme, MediaKind::Ssd, MediaKind::Hdd, MediaKind::Usb, MediaKind::Network, MediaKind::Memory, MediaKind::Unknown];
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MediaInfo {
    pub kind: MediaKind,
    /// Disco físico (`nvme0n1`, `sdb`, `C:`) o el servidor en red; vacío si no se sabe.
    pub disk: String,
    /// Sistema de ficheros (`ext4`, `ntfs`, `nfs4`…).
    pub fs: String,
    /// Punto de montaje o raíz del volumen.
    pub mount: String,
}

impl MediaInfo {
    pub fn unknown() -> Self {
        Self { kind: MediaKind::Unknown, disk: String::new(), fs: String::new(), mount: String::new() }
    }
}

/// Valores recomendados para copiar de un medio a otro.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Recommendation {
    /// Lotes que pueden escribir a la vez en el mismo destino.
    pub same_device: u32,
    /// Hilos para copiar ficheros pequeños dentro de un lote.
    pub small_workers: u32,
}

/// Lo que se sabe del equipo para recomendar.
#[derive(Debug, Clone, Serialize)]
pub struct Machine {
    pub cpus: u32,
    /// Memoria total en bytes, si se pudo leer.
    pub memory: Option<u64>,
    /// Destinos distintos que conviene copiar a la vez.
    pub parallel_devices: u32,
}

/// Qué medio hay debajo de `path`. Nunca falla: si no se puede saber, `Unknown`.
pub fn detect(path: &Path) -> MediaInfo {
    #[cfg(target_os = "linux")]
    {
        linux::detect(path)
    }
    #[cfg(windows)]
    {
        windows::detect(path)
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = path;
        MediaInfo::unknown()
    }
}

pub fn machine() -> Machine {
    let cpus = std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(1);
    #[cfg(target_os = "linux")]
    let memory = linux::memory();
    #[cfg(windows)]
    let memory = windows::memory();
    #[cfg(not(any(target_os = "linux", windows)))]
    let memory = None;
    Machine { cpus, memory, parallel_devices: parallel_devices(cpus) }
}

/// Destinos distintos a la vez: dos como mínimo, uno más por cada cuatro núcleos, cuatro como mucho.
pub fn parallel_devices(cpus: u32) -> u32 {
    (cpus / 4).clamp(2, 4)
}

fn base(kind: MediaKind) -> Recommendation {
    let (same_device, small_workers) = match kind {
        MediaKind::Nvme => (2, 32),
        MediaKind::Memory => (2, 8),
        MediaKind::Ssd => (2, 8),
        MediaKind::Hdd => (1, 2),
        MediaKind::Usb => (1, 3),
        MediaKind::Network => (1, 16),
        MediaKind::Unknown => (1, 4),
    };
    Recommendation { same_device, small_workers }
}

/// Recomendación para copiar de `src` a `dst` en un equipo con `cpus` núcleos. Manda el medio
/// más lento: un disco duro de origen limita los hilos aunque el destino sea un NVMe, y si origen
/// y destino son el mismo disco duro no se escribe en paralelo.
pub fn recommend(src: &MediaInfo, dst: &MediaInfo, cpus: u32) -> Recommendation {
    let (from, to) = (base(src.kind), base(dst.kind));
    let reads_limit = match src.kind {
        MediaKind::Hdd | MediaKind::Usb => from.small_workers,
        _ => u32::MAX,
    };
    let same_disk = !dst.disk.is_empty() && src.disk == dst.disk;
    let same_device = if same_disk && matches!(dst.kind, MediaKind::Hdd | MediaKind::Usb) { 1 } else { to.same_device };
    let small_workers = to.small_workers.min(reads_limit).min((cpus.max(1) * 2).min(32)).max(1);
    Recommendation { same_device, small_workers }
}
