//! Errores de `dux-link`: códigos estables en `snake_case`; el texto para el usuario lo pone la
//! interfaz a partir del código.

use std::fmt;
use std::io;

/// Un error identificado por su código. Dos errores con el mismo código son el mismo error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LinkError {
    pub code: &'static str,
}

impl LinkError {
    pub const fn new(code: &'static str) -> LinkError {
        LinkError { code }
    }
}

impl fmt::Display for LinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code)
    }
}

impl std::error::Error for LinkError {}

impl From<io::Error> for LinkError {
    fn from(error: io::Error) -> LinkError {
        LinkError::new(match error.kind() {
            io::ErrorKind::NotFound => "not_found",
            io::ErrorKind::PermissionDenied => "permission_denied",
            io::ErrorKind::AlreadyExists => "already_exists",
            io::ErrorKind::StorageFull => "disk_full",
            io::ErrorKind::InvalidInput | io::ErrorKind::InvalidFilename => "invalid_name",
            _ => "io_error",
        })
    }
}

pub(crate) const fn err(code: &'static str) -> LinkError {
    LinkError::new(code)
}

/// Códigos que el otro extremo puede mandar como motivo de un rechazo o de un fallo. Lo que
/// llega por la red es entrada no confiable: solo se acepta un código de esta lista y cualquier
/// otro texto se queda en `peer_error`, así nunca llega a la interfaz texto elegido por el otro.
const PEER_CODES: &[&str] = &[
    "declined",
    "not_paired",
    "busy",
    "too_large",
    "too_many_items",
    "invalid_path",
    "invalid_offer",
    "pairing_closed",
    "pairing_busy",
    "unsupported_version",
    "hash_mismatch",
    "disk_full",
    "permission_denied",
    "io_error",
    "timeout",
    "cancelled",
];

pub(crate) fn peer_code(text: &str) -> &'static str {
    PEER_CODES.iter().copied().find(|code| *code == text).unwrap_or("peer_error")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn un_motivo_desconocido_del_otro_extremo_no_pasa_tal_cual() {
        assert_eq!(peer_code("declined"), "declined");
        assert_eq!(peer_code("<script>alert(1)</script>"), "peer_error");
        assert_eq!(peer_code(""), "peer_error");
    }

    #[test]
    fn un_error_de_disco_se_convierte_en_codigo() {
        assert_eq!(LinkError::from(io::Error::from(io::ErrorKind::NotFound)).code, "not_found");
        assert_eq!(LinkError::from(io::Error::other("x")).to_string(), "io_error");
    }
}
