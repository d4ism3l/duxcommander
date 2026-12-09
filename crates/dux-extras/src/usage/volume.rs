//! Espacio total y libre del volumen que contiene una ruta.

use std::path::Path;

use crate::ExtrasError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VolumeSpace {
    pub total: u64,
    /// Libre en el volumen, incluido lo reservado al administrador.
    pub free: u64,
    /// Lo que puede usar quien ejecuta la aplicación (cuotas y reserva descontadas).
    pub available: u64,
}

/// Espacio del volumen donde está `path`, que tiene que existir.
#[cfg(unix)]
pub fn volume_space(path: &Path) -> Result<VolumeSpace, ExtrasError> {
    use std::os::unix::ffi::OsStrExt;
    let c_path = std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(|_| ExtrasError::InvalidPath)?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::zeroed();
    // SAFETY: `c_path` es una cadena C válida terminada en nulo y `stat` apunta a memoria
    // propia del tamaño de `statvfs`, que la llamada rellena si devuelve 0.
    let result = unsafe { libc::statvfs(c_path.as_ptr(), stat.as_mut_ptr()) };
    if result != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    // SAFETY: la llamada devolvió 0, así que rellenó la estructura (que además partía a cero).
    let stat = unsafe { stat.assume_init() };
    #[allow(clippy::unnecessary_cast)]
    let (unit, blocks, free, available) = (stat.f_frsize as u64, stat.f_blocks as u64, stat.f_bfree as u64, stat.f_bavail as u64);
    Ok(VolumeSpace { total: blocks.saturating_mul(unit), free: free.saturating_mul(unit), available: available.saturating_mul(unit) })
}

#[cfg(windows)]
pub fn volume_space(path: &Path) -> Result<VolumeSpace, ExtrasError> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    if wide.contains(&0) {
        return Err(ExtrasError::InvalidPath);
    }
    let wide: Vec<u16> = wide.into_iter().chain([0]).collect();
    let (mut available, mut total, mut free) = (0u64, 0u64, 0u64);
    // SAFETY: `wide` es una cadena UTF-16 terminada en nulo y los tres punteros apuntan a
    // enteros de 64 bits vivos durante la llamada.
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut available, &mut total, &mut free) };
    if ok == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(VolumeSpace { total, free, available })
}

#[cfg(not(any(unix, windows)))]
pub fn volume_space(_: &Path) -> Result<VolumeSpace, ExtrasError> {
    Err(ExtrasError::Unsupported)
}
