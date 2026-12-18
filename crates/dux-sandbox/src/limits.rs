//! Topes del proceso auxiliar.

use std::time::Duration;

/// Espacio de direcciones máximo: los diccionarios ya están acotados por `Limits`, esto
/// corta a un decodificador que se desboque.
#[cfg(unix)]
const MAX_ADDRESS_SPACE: u64 = 4 * 1024 * 1024 * 1024;

/// Ficheros abiertos a la vez.
#[cfg(unix)]
const MAX_OPEN_FILES: u64 = 1024;

/// Limita la memoria, los ficheros abiertos y, si se pide, el tiempo de CPU; desactiva los
/// volcados de memoria.
#[cfg(unix)]
pub(crate) fn apply(cpu: Option<Duration>) {
    let set = |resource, value: u64| {
        let limit = libc::rlimit { rlim_cur: value as libc::rlim_t, rlim_max: value as libc::rlim_t };
        // SAFETY: setrlimit solo lee la estructura, que vive durante la llamada.
        unsafe { libc::setrlimit(resource, &limit) };
    };
    set(libc::RLIMIT_AS, MAX_ADDRESS_SPACE);
    set(libc::RLIMIT_CORE, 0);
    set(libc::RLIMIT_NOFILE, MAX_OPEN_FILES);
    if let Some(cpu) = cpu {
        set(libc::RLIMIT_CPU, cpu.as_secs().max(1));
    }
}

#[cfg(not(unix))]
pub(crate) fn apply(_cpu: Option<Duration>) {}
