//! Secretos (contraseñas y frases de paso) fuera del catálogo: en el almacén del sistema.
//!
//! Un `Secret` no se puede imprimir (`Debug` lo oculta y no hay `Display`) y se borra de memoria
//! al soltarse. Los errores de este módulo nunca llevan el secreto ni el texto del almacén.

use std::collections::HashMap;
use std::fmt;
use std::sync::Mutex;

use zeroize::Zeroizing;

/// Un secreto en memoria. Se borra al soltarse; `expose` es la única forma de leerlo.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(Zeroizing<String>);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Secret(Zeroizing::new(value.into()))
    }

    pub fn expose(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(***)")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SecretKind {
    Password,
    Passphrase,
}

impl SecretKind {
    fn tag(self) -> &'static str {
        match self {
            SecretKind::Password => "password",
            SecretKind::Passphrase => "passphrase",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SecretError {
    /// No hay almacén de secretos en este sistema o está bloqueado.
    #[error("secret_store_unavailable")]
    Unavailable,
    #[error("secret_store_failed")]
    Failed,
    #[error("secret_invalid_id")]
    InvalidId,
}

impl SecretError {
    pub fn code(&self) -> String {
        self.to_string()
    }
}

/// Almacén de secretos indexado por (id de conexión, tipo).
pub trait SecretStore: Send + Sync {
    fn get(&self, connection_id: &str, kind: SecretKind) -> Result<Option<Secret>, SecretError>;
    fn set(&self, connection_id: &str, kind: SecretKind, secret: &Secret) -> Result<(), SecretError>;
    /// Borra el secreto; `Ok(false)` si no existía.
    fn delete(&self, connection_id: &str, kind: SecretKind) -> Result<bool, SecretError>;
}

fn check_id(connection_id: &str) -> Result<(), SecretError> {
    let valid = !connection_id.is_empty()
        && connection_id.len() <= 128
        && connection_id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.');
    if valid { Ok(()) } else { Err(SecretError::InvalidId) }
}

/// Almacén en memoria, para pruebas y para sesiones que no quieren persistir nada.
#[derive(Default)]
pub struct MemoryStore {
    items: Mutex<HashMap<(String, SecretKind), Secret>>,
}

impl MemoryStore {
    pub fn new() -> Self {
        Self::default()
    }

    fn items(&self) -> std::sync::MutexGuard<'_, HashMap<(String, SecretKind), Secret>> {
        self.items.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl SecretStore for MemoryStore {
    fn get(&self, connection_id: &str, kind: SecretKind) -> Result<Option<Secret>, SecretError> {
        check_id(connection_id)?;
        Ok(self.items().get(&(connection_id.to_string(), kind)).cloned())
    }

    fn set(&self, connection_id: &str, kind: SecretKind, secret: &Secret) -> Result<(), SecretError> {
        check_id(connection_id)?;
        self.items().insert((connection_id.to_string(), kind), secret.clone());
        Ok(())
    }

    fn delete(&self, connection_id: &str, kind: SecretKind) -> Result<bool, SecretError> {
        check_id(connection_id)?;
        Ok(self.items().remove(&(connection_id.to_string(), kind)).is_some())
    }
}

/// Almacén del sistema: Secret Service en Linux, Credential Manager en Windows y Keychain en
/// macOS, a través de `keyring`.
pub struct KeyringStore {
    service: String,
}

impl KeyringStore {
    /// `service` es el nombre bajo el que el sistema agrupa las entradas (p. ej. `DuxCommander`).
    pub fn new(service: impl Into<String>) -> Self {
        KeyringStore { service: service.into() }
    }

    fn entry(&self, connection_id: &str, kind: SecretKind) -> Result<keyring::Entry, SecretError> {
        check_id(connection_id)?;
        keyring::Entry::new(&self.service, &format!("{connection_id}:{}", kind.tag())).map_err(map_keyring)
    }
}

fn map_keyring(error: keyring::Error) -> SecretError {
    match error {
        keyring::Error::NoStorageAccess(_) | keyring::Error::NoDefaultStore | keyring::Error::NotSupportedByStore(_) => SecretError::Unavailable,
        _ => SecretError::Failed,
    }
}

impl SecretStore for KeyringStore {
    fn get(&self, connection_id: &str, kind: SecretKind) -> Result<Option<Secret>, SecretError> {
        match self.entry(connection_id, kind)?.get_password() {
            Ok(value) => Ok(Some(Secret::new(value))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(map_keyring(e)),
        }
    }

    fn set(&self, connection_id: &str, kind: SecretKind, secret: &Secret) -> Result<(), SecretError> {
        self.entry(connection_id, kind)?.set_password(secret.expose()).map_err(map_keyring)
    }

    fn delete(&self, connection_id: &str, kind: SecretKind) -> Result<bool, SecretError> {
        match self.entry(connection_id, kind)?.delete_credential() {
            Ok(()) => Ok(true),
            Err(keyring::Error::NoEntry) => Ok(false),
            Err(e) => Err(map_keyring(e)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn el_almacen_en_memoria_guarda_lee_y_borra_por_conexion_y_tipo() {
        let store = MemoryStore::new();
        assert_eq!(store.get("c1", SecretKind::Password).unwrap(), None);
        store.set("c1", SecretKind::Password, &Secret::new("uno")).unwrap();
        store.set("c1", SecretKind::Passphrase, &Secret::new("dos")).unwrap();
        store.set("c2", SecretKind::Password, &Secret::new("tres")).unwrap();

        assert_eq!(store.get("c1", SecretKind::Password).unwrap().unwrap().expose(), "uno");
        assert_eq!(store.get("c1", SecretKind::Passphrase).unwrap().unwrap().expose(), "dos");
        assert_eq!(store.get("c2", SecretKind::Password).unwrap().unwrap().expose(), "tres");

        assert!(store.delete("c1", SecretKind::Password).unwrap());
        assert!(!store.delete("c1", SecretKind::Password).unwrap());
        assert_eq!(store.get("c1", SecretKind::Password).unwrap(), None);
        assert!(store.get("c1", SecretKind::Passphrase).unwrap().is_some());
    }

    #[test]
    fn un_secreto_no_se_puede_imprimir() {
        let secret = Secret::new("hunter2-muy-secreta");
        let printed = format!("{secret:?} {:?}", Some(&secret));
        assert!(!printed.contains("hunter2"));
        assert!(printed.contains("***"));
    }

    #[test]
    fn un_id_de_conexion_raro_se_rechaza_sin_tocar_el_almacen() {
        let store = MemoryStore::new();
        for id in ["", "a b", "a/b", "a:b", "ñ", &"x".repeat(200)] {
            assert_eq!(store.set(id, SecretKind::Password, &Secret::new("x")), Err(SecretError::InvalidId), "{id:?}");
            assert_eq!(store.get(id, SecretKind::Password), Err(SecretError::InvalidId));
        }
    }

    #[test]
    fn los_errores_del_almacen_son_codigos_sin_datos() {
        assert_eq!(SecretError::Unavailable.code(), "secret_store_unavailable");
        assert_eq!(SecretError::Failed.code(), "secret_store_failed");
    }
}
