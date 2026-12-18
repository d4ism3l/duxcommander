//! Topes del proceso auxiliar.

/// Espacio de direcciones máximo: los diccionarios ya están acotados por `Limits`, esto
/// corta a un decodificador que se desboque.
#[cfg(unix)]
const MAX_ADDRESS_SPACE: u64 = 4 * 1024 * 1024 * 1024;

/// Limita la memoria y desactiva los volcados de memoria del proceso actual.
#[cfg(unix)]
pub(crate) fn apply() {
    let set = |resource, value: u64| {
        let limit = libc::rlimit { rlim_cur: value as libc::rlim_t, rlim_max: value as libc::rlim_t };
        // SAFETY: setrlimit solo lee la estructura, que vive durante la llamada.
        unsafe { libc::setrlimit(resource, &limit) };
    };
    set(libc::RLIMIT_AS, MAX_ADDRESS_SPACE);
    set(libc::RLIMIT_CORE, 0);
}

#[cfg(not(unix))]
pub(crate) fn apply() {}
