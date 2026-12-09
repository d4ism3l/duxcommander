//! Código de emparejamiento: seis dígitos que los dos equipos enseñan y que cada usuario
//! confirma (eligiéndolo o tecleándolo) antes de que ninguno confíe en el otro.
//!
//! El código sale de tres cosas: el exportador TLS (RFC 5705) de ESA sesión, los id de los dos
//! equipos y un número aleatorio de cada lado. El exportador liga el código a la sesión: un
//! intermediario que termina dos sesiones tiene dos valores distintos. Los números aleatorios,
//! con compromiso previo de quien inicia, cierran lo que el exportador solo no cierra con un
//! código tan corto: un intermediario que participa en los dos saludos TLS podría repetir su
//! parte hasta que los dos exportadores den el mismo código de seis dígitos (hay solo un millón).
//! Con el compromiso, cuando el intermediario conoce todo lo que fija un código ya no puede
//! cambiar nada del otro, y acierta una vez entre un millón por intento, con los dos usuarios
//! mirando.

use crate::error::{LinkError, err};
use crate::identity::{DeviceId, from_hex, random_bytes, to_hex};
use crate::proto::EXPORTER_LABEL;

pub const CODE_DIGITS: usize = 6;
/// Códigos entre los que la interfaz puede hacer elegir (el bueno y dos señuelos).
pub const CODE_CHOICES: usize = 3;
const COMMIT_CONTEXT: &str = "duxlink pairing commit v1";
const CODE_CONTEXT: &[u8] = b"duxlink pairing code v1";

/// Lo que la interfaz necesita para preguntar al usuario por un emparejamiento.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingRequest {
    pub peer: DeviceId,
    pub peer_name: String,
    pub peer_fingerprint: String,
    /// El código de esta sesión. Debe coincidir con el que enseña el otro equipo.
    pub code: String,
    /// El código mezclado con señuelos, por si la interfaz prefiere hacer elegir.
    pub choices: Vec<String>,
    /// Este equipo empezó el emparejamiento.
    pub initiated_here: bool,
}

pub(crate) fn new_nonce() -> Result<[u8; 32], LinkError> {
    random_bytes::<32>()
}

/// Compromiso de quien inicia con su número aleatorio, ligado a su id.
pub(crate) fn commit(nonce: &[u8; 32], initiator: &DeviceId) -> String {
    let mut hasher = blake3::Hasher::new_derive_key(COMMIT_CONTEXT);
    hasher.update(initiator.as_bytes());
    hasher.update(nonce);
    hasher.finalize().to_hex().to_string()
}

pub(crate) fn parse_nonce(hex: &str) -> Result<[u8; 32], LinkError> {
    from_hex(hex).and_then(|bytes| bytes.try_into().ok()).ok_or(err("pairing_failed"))
}

pub(crate) fn nonce_hex(nonce: &[u8; 32]) -> String {
    to_hex(nonce)
}

/// El secreto de la sesión TLS de `conn`, con los dos id como contexto.
pub(crate) fn session_secret(conn: &iroh::endpoint::Connection, initiator: &DeviceId, responder: &DeviceId) -> Result<[u8; 32], LinkError> {
    let mut context = [0u8; 64];
    context[..32].copy_from_slice(initiator.as_bytes());
    context[32..].copy_from_slice(responder.as_bytes());
    let mut secret = [0u8; 32];
    conn.export_keying_material(&mut secret, EXPORTER_LABEL, &context).map_err(|_| err("pairing_failed"))?;
    Ok(secret)
}

/// El código de seis dígitos de una sesión.
pub(crate) fn code(session_secret: &[u8; 32], initiator: &DeviceId, responder: &DeviceId, initiator_nonce: &[u8; 32], responder_nonce: &[u8; 32]) -> String {
    let mut hasher = blake3::Hasher::new_keyed(session_secret);
    hasher.update(CODE_CONTEXT);
    hasher.update(initiator.as_bytes());
    hasher.update(responder.as_bytes());
    hasher.update(initiator_nonce);
    hasher.update(responder_nonce);
    let digest = hasher.finalize();
    let mut first = [0u8; 8];
    first.copy_from_slice(&digest.as_bytes()[..8]);
    format!("{:06}", u64::from_be_bytes(first) % 1_000_000)
}

/// El código bueno entre señuelos distintos, en una posición al azar.
pub(crate) fn choices(code: &str) -> Vec<String> {
    let random = random_bytes::<16>().unwrap_or([7; 16]);
    let mut list = vec![code.to_string()];
    let mut seed = u64::from_le_bytes([random[0], random[1], random[2], random[3], random[4], random[5], random[6], random[7]]) | 1;
    while list.len() < CODE_CHOICES {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let decoy = format!("{:06}", seed % 1_000_000);
        if !list.contains(&decoy) {
            list.push(decoy);
        }
    }
    list.swap(0, usize::from(random[8]) % CODE_CHOICES);
    list
}

/// Compara el código de la sesión con el que el usuario eligió o tecleó (se toleran espacios y
/// guiones de separación).
pub fn codes_match(code: &str, entered: &str) -> bool {
    let digits: String = entered.chars().filter(|c| !c.is_whitespace() && *c != '-').collect();
    digits.len() == CODE_DIGITS && digits == code
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::{FileKeyStore, Identity};

    fn some_id() -> DeviceId {
        let dir = tempfile::tempdir().unwrap();
        Identity::load_or_create(&FileKeyStore::new(dir.path())).unwrap().id()
    }

    #[test]
    fn el_codigo_tiene_seis_digitos_y_depende_de_todo_lo_que_lo_fija() {
        let (a, b) = (some_id(), some_id());
        let (secret, na, nb) = ([1u8; 32], [2u8; 32], [3u8; 32]);
        let base = code(&secret, &a, &b, &na, &nb);
        assert_eq!(base.len(), CODE_DIGITS);
        assert!(base.bytes().all(|c| c.is_ascii_digit()));
        assert_eq!(base, code(&secret, &a, &b, &na, &nb));
        let variants = [code(&[9u8; 32], &a, &b, &na, &nb), code(&secret, &b, &a, &na, &nb), code(&secret, &a, &b, &[8u8; 32], &nb), code(&secret, &a, &b, &na, &[8u8; 32])];
        assert!(variants.iter().filter(|v| **v != base).count() >= 3, "cada entrada cambia el código");
    }

    #[test]
    fn el_compromiso_ata_el_numero_aleatorio_y_a_quien_lo_hizo() {
        let (a, b) = (some_id(), some_id());
        let nonce = new_nonce().unwrap();
        assert_eq!(commit(&nonce, &a), commit(&nonce, &a));
        assert_ne!(commit(&nonce, &a), commit(&nonce, &b));
        assert_ne!(commit(&nonce, &a), commit(&new_nonce().unwrap(), &a));
        assert_eq!(parse_nonce(&nonce_hex(&nonce)).unwrap(), nonce);
        assert!(parse_nonce("abcd").is_err());
    }

    #[test]
    fn las_opciones_incluyen_el_codigo_bueno_una_sola_vez() {
        for _ in 0..50 {
            let list = choices("123456");
            assert_eq!(list.len(), CODE_CHOICES);
            assert_eq!(list.iter().filter(|c| *c == "123456").count(), 1);
            assert!(list.iter().all(|c| c.len() == CODE_DIGITS));
        }
    }

    #[test]
    fn el_codigo_tecleado_tolera_separadores_pero_no_errores() {
        assert!(codes_match("012345", "012345"));
        assert!(codes_match("012345", "012 345"));
        assert!(codes_match("012345", " 012-345 "));
        assert!(!codes_match("012345", "012346"));
        assert!(!codes_match("012345", "12345"));
        assert!(!codes_match("012345", ""));
        assert!(!codes_match("012345", "0123456"));
    }
}
