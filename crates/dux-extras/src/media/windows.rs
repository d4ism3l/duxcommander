use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, GetDriveTypeW, GetVolumeInformationW, GetVolumePathNameW, OPEN_EXISTING};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

use super::{MediaInfo, MediaKind};

const DRIVE_REMOVABLE: u32 = 2;
const DRIVE_FIXED: u32 = 3;
const DRIVE_REMOTE: u32 = 4;
const DRIVE_RAMDISK: u32 = 6;

const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
const STORAGE_DEVICE_PROPERTY: u32 = 0;
const STORAGE_DEVICE_SEEK_PENALTY_PROPERTY: u32 = 7;
const PROPERTY_STANDARD_QUERY: u32 = 0;
const BUS_TYPE_USB: u32 = 7;
const BUS_TYPE_SD: u32 = 12;
const BUS_TYPE_MMC: u32 = 13;
const BUS_TYPE_NVME: u32 = 17;

#[repr(C)]
struct PropertyQuery {
    property_id: u32,
    query_type: u32,
    additional: [u8; 4],
}

#[repr(C)]
#[derive(Default)]
struct SeekPenalty {
    version: u32,
    size: u32,
    incurs_seek_penalty: u8,
}

#[repr(C)]
#[derive(Default)]
struct DeviceDescriptor {
    version: u32,
    size: u32,
    device_type: u8,
    device_type_modifier: u8,
    removable_media: u8,
    command_queueing: u8,
    vendor_id_offset: u32,
    product_id_offset: u32,
    product_revision_offset: u32,
    serial_number_offset: u32,
    bus_type: u32,
    raw_properties_length: u32,
    raw_device_properties: [u8; 4],
}

fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
    s.encode_wide().chain([0]).collect()
}

fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// Raíz del volumen que contiene `path` (`C:\`, `\\servidor\recurso\` o un punto de montaje).
fn volume_root(path: &Path) -> Option<String> {
    let input = wide(path.as_os_str());
    let mut out = vec![0u16; 1024];
    // SAFETY: `input` termina en nulo y `out` tiene la longitud que se indica.
    let ok = unsafe { GetVolumePathNameW(input.as_ptr(), out.as_mut_ptr(), out.len() as u32) };
    (ok != 0).then(|| from_wide(&out))
}

fn fs_name(root: &[u16]) -> String {
    let mut name = vec![0u16; 64];
    // SAFETY: `root` termina en nulo; solo se pide el nombre del sistema de ficheros, en un búfer
    // de la longitud indicada, y el resto de punteros son nulos, que la API admite.
    let ok = unsafe { GetVolumeInformationW(root.as_ptr(), std::ptr::null_mut(), 0, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), name.as_mut_ptr(), name.len() as u32) };
    if ok != 0 { from_wide(&name).to_lowercase() } else { String::new() }
}

/// Consulta una propiedad del disco que hay debajo de la unidad `letter` (`C:`).
fn query<T: Default>(letter: &str, property: u32) -> Option<T> {
    let device = wide(std::ffi::OsStr::new(&format!("\\\\.\\{letter}")));
    // SAFETY: `device` termina en nulo. Con acceso 0 no hace falta ser administrador para las
    // consultas de propiedades; el resultado se comprueba antes de usarlo.
    let handle = unsafe { CreateFileW(device.as_ptr(), 0, FILE_SHARE_READ | FILE_SHARE_WRITE, std::ptr::null(), OPEN_EXISTING, 0, std::ptr::null_mut()) };
    if handle == INVALID_HANDLE_VALUE {
        return None;
    }
    let request = PropertyQuery { property_id: property, query_type: PROPERTY_STANDARD_QUERY, additional: [0; 4] };
    let mut answer = T::default();
    let mut returned = 0u32;
    // SAFETY: entrada y salida apuntan a estructuras vivas del tamaño indicado y `handle` es válido.
    let ok = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_STORAGE_QUERY_PROPERTY,
            (&request as *const PropertyQuery).cast(),
            size_of::<PropertyQuery>() as u32,
            (&mut answer as *mut T).cast(),
            size_of::<T>() as u32,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    // SAFETY: `handle` se abrió arriba y no se usa después.
    unsafe { CloseHandle(handle) };
    (ok != 0 && returned as usize >= size_of::<T>().min(12)).then_some(answer)
}

pub fn detect(path: &Path) -> MediaInfo {
    let Some(root) = volume_root(path) else { return MediaInfo::unknown() };
    let root_w = wide(std::ffi::OsStr::new(&root));
    // SAFETY: `root_w` es una cadena UTF-16 terminada en nulo.
    let drive = unsafe { GetDriveTypeW(root_w.as_ptr()) };
    let fs = fs_name(&root_w);
    let info = |kind: MediaKind, disk: String| MediaInfo { kind, disk, fs: fs.clone(), mount: root.clone() };
    match drive {
        DRIVE_REMOTE => {
            let server = root.trim_start_matches('\\').split('\\').next().unwrap_or_default().to_owned();
            info(MediaKind::Network, server)
        }
        DRIVE_RAMDISK => info(MediaKind::Memory, String::new()),
        DRIVE_REMOVABLE => info(MediaKind::Usb, root.trim_end_matches('\\').to_owned()),
        DRIVE_FIXED => {
            let letter: String = root.chars().take(2).collect();
            if letter.len() != 2 || !letter.ends_with(':') {
                return info(MediaKind::Unknown, String::new());
            }
            let bus = query::<DeviceDescriptor>(&letter, STORAGE_DEVICE_PROPERTY).map(|d| d.bus_type);
            let kind = match bus {
                Some(BUS_TYPE_USB | BUS_TYPE_SD | BUS_TYPE_MMC) => MediaKind::Usb,
                Some(BUS_TYPE_NVME) => MediaKind::Nvme,
                _ => match query::<SeekPenalty>(&letter, STORAGE_DEVICE_SEEK_PENALTY_PROPERTY) {
                    Some(p) if p.incurs_seek_penalty != 0 => MediaKind::Hdd,
                    Some(_) => MediaKind::Ssd,
                    None => MediaKind::Unknown,
                },
            };
            info(kind, letter)
        }
        _ => info(MediaKind::Unknown, String::new()),
    }
}

pub fn memory() -> Option<u64> {
    // SAFETY: `MEMORYSTATUSEX` son enteros: el patrón de ceros es un valor válido.
    let mut status = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..unsafe { std::mem::zeroed() } };
    // SAFETY: `status` es una estructura viva con `dwLength` puesto, como pide la API.
    let ok = unsafe { GlobalMemoryStatusEx(&mut status) };
    (ok != 0).then_some(status.ullTotalPhys)
}
