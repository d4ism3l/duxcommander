//! Identidad persistente del equipo: una clave Ed25519 creada una sola vez. El id del equipo es
//! su clave pública, y es la misma con la que el transporte autentica cada conexión: un id no se
//! puede declarar, solo demostrar.
//!
//! La clave privada nunca se escribe desde aquí en un sitio fijo: entra y sale por [`KeyStore`],
//! que la aplicación implementa con el almacén de credenciales del sistema. [`FileKeyStore`]
//! existe solo para pruebas.

use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use sha2::{Digest, Sha256};

use crate::error::{LinkError, err};

/// Nombre con el que se guarda la clave privada del equipo.
pub const KEY_IDENTITY: &str = "duxlink-identity";
const SECRET_LEN: usize = 32;
/// Tamaño máximo de un secreto guardado en fichero.
const MAX_SECRET: u64 = 4096;

/// Almacén de secretos de la aplicación. `name` es siempre uno de los nombres fijos de esta
/// crate (minúsculas, dígitos y guiones).
pub trait KeyStore: Send + Sync {
    /// `Ok(None)` si no hay nada guardado con ese nombre.
    fn get(&self, name: &str) -> Result<Option<Vec<u8>>, LinkError>;
    fn set(&self, name: &str, secret: &[u8]) -> Result<(), LinkError>;
}

/// Almacén en ficheros de una carpeta, con permisos `0600` en Unix. Solo para pruebas: en la
/// aplicación los secretos van al almacén del sistema.
pub struct FileKeyStore {
    dir: PathBuf,
}

impl FileKeyStore {
    pub fn new(dir: impl Into<PathBuf>) -> FileKeyStore {
        FileKeyStore { dir: dir.into() }
    }

    fn path(&self, name: &str) -> Result<PathBuf, LinkError> {
        let valid = !name.is_empty() && name.len() <= 64 && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if valid { Ok(self.dir.join(format!("{name}.key"))) } else { Err(err("invalid_name")) }
    }
}

impl KeyStore for FileKeyStore {
    fn get(&self, name: &str) -> Result<Option<Vec<u8>>, LinkError> {
        let path = self.path(name)?;
        match std::fs::symlink_metadata(&path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
            Ok(meta) if !meta.is_file() || meta.len() > MAX_SECRET => Err(err("keystore_corrupt")),
            Ok(_) => Ok(Some(std::fs::read(&path)?)),
        }
    }

    fn set(&self, name: &str, secret: &[u8]) -> Result<(), LinkError> {
        let path = self.path(name)?;
        std::fs::create_dir_all(&self.dir)?;
        write_private(&path, secret)
    }
}

/// Escribe `bytes` en `path` pasando por un temporal de la misma carpeta, legible solo por el
/// usuario donde la plataforma permite decirlo.
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> Result<(), LinkError> {
    use std::io::Write as _;
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let _ = std::fs::remove_file(&tmp);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let written = options.open(&tmp).and_then(|mut file| {
        file.write_all(bytes)?;
        file.sync_all()
    });
    if let Err(error) = written.and_then(|()| std::fs::rename(&tmp, path)) {
        let _ = std::fs::remove_file(&tmp);
        return Err(error.into());
    }
    Ok(())
}

/// Id estable de un equipo: los 32 bytes de su clave pública. Se escribe como 64 dígitos
/// hexadecimales en minúsculas.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DeviceId([u8; 32]);

impl DeviceId {
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Un id solo es válido si es una clave pública Ed25519 bien formada.
    pub fn from_bytes(bytes: [u8; 32]) -> Result<DeviceId, LinkError> {
        iroh::PublicKey::from_bytes(&bytes).map(|_| DeviceId(bytes)).map_err(|_| err("invalid_id"))
    }

    /// Los 10 primeros dígitos, para registros y nombres provisionales.
    pub fn short(&self) -> String {
        to_hex(&self.0[..5])
    }

    pub(crate) fn from_endpoint(id: iroh::EndpointId) -> DeviceId {
        DeviceId(*id.as_bytes())
    }

    pub(crate) fn endpoint(&self) -> Result<iroh::EndpointId, LinkError> {
        iroh::PublicKey::from_bytes(&self.0).map_err(|_| err("invalid_id"))
    }
}

impl fmt::Display for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&to_hex(&self.0))
    }
}

impl fmt::Debug for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "DeviceId({})", self.short())
    }
}

impl FromStr for DeviceId {
    type Err = LinkError;

    fn from_str(text: &str) -> Result<DeviceId, LinkError> {
        let bytes = from_hex(text).ok_or(err("invalid_id"))?;
        let bytes: [u8; 32] = bytes.try_into().map_err(|_| err("invalid_id"))?;
        DeviceId::from_bytes(bytes)
    }
}

impl serde::Serialize for DeviceId {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> serde::Deserialize<'de> for DeviceId {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<DeviceId, D::Error> {
        let text = <std::borrow::Cow<'de, str>>::deserialize(deserializer)?;
        text.parse().map_err(|_| serde::de::Error::custom("invalid_id"))
    }
}

/// Huella de un equipo para enseñar y comparar a ojo: SHA-256 de su id, los 16 primeros bytes
/// en grupos de cuatro dígitos.
pub fn fingerprint_of(id: &DeviceId) -> String {
    let digest = Sha256::digest(id.as_bytes());
    let hex = to_hex(&digest[..16]);
    hex.as_bytes().chunks(4).map(|group| String::from_utf8_lossy(group).into_owned()).collect::<Vec<_>>().join(" ")
}

/// La identidad de este equipo.
pub struct Identity {
    secret: [u8; SECRET_LEN],
    id: DeviceId,
}

impl Identity {
    /// Lee la identidad del almacén o crea una nueva y la guarda. Una clave guardada que no se
    /// puede usar es un error (`identity_corrupt`): no se sustituye en silencio, porque el
    /// equipo dejaría de ser quien era para todos sus emparejados.
    pub fn load_or_create(store: &dyn KeyStore) -> Result<Identity, LinkError> {
        if let Some(stored) = store.get(KEY_IDENTITY)? {
            let secret: [u8; SECRET_LEN] = stored.try_into().map_err(|_| err("identity_corrupt"))?;
            return Ok(Identity::from_secret(secret));
        }
        let secret = random_bytes::<SECRET_LEN>()?;
        store.set(KEY_IDENTITY, &secret)?;
        Ok(Identity::from_secret(secret))
    }

    fn from_secret(secret: [u8; SECRET_LEN]) -> Identity {
        let id = DeviceId(*iroh::SecretKey::from_bytes(&secret).public().as_bytes());
        Identity { secret, id }
    }

    pub fn id(&self) -> DeviceId {
        self.id
    }

    pub fn fingerprint(&self) -> String {
        fingerprint_of(&self.id)
    }

    pub(crate) fn secret_key(&self) -> iroh::SecretKey {
        iroh::SecretKey::from_bytes(&self.secret)
    }
}

impl Drop for Identity {
    fn drop(&mut self) {
        self.secret.fill(0);
    }
}

pub(crate) fn random_bytes<const N: usize>() -> Result<[u8; N], LinkError> {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).map_err(|_| err("no_random"))?;
    Ok(bytes)
}

pub(crate) fn to_hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(DIGITS[usize::from(byte >> 4)] as char);
        out.push(DIGITS[usize::from(byte & 15)] as char);
    }
    out
}

/// Hexadecimal estricto: solo minúsculas y longitud par.
pub(crate) fn from_hex(text: &str) -> Option<Vec<u8>> {
    let digit = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    };
    let bytes = text.as_bytes();
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    bytes.chunks(2).map(|pair| Some(digit(pair[0])? << 4 | digit(pair[1])?)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn la_identidad_se_crea_una_vez_y_se_recupera_igual() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileKeyStore::new(dir.path());
        let first = Identity::load_or_create(&store).unwrap();
        let again = Identity::load_or_create(&store).unwrap();
        assert_eq!(first.id(), again.id());
        assert_eq!(first.id().to_string().len(), 64);
        assert_eq!(first.fingerprint(), again.fingerprint());
        assert_eq!(first.fingerprint().split(' ').count(), 8);
    }

    #[test]
    fn dos_equipos_tienen_identidades_distintas() {
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let a = Identity::load_or_create(&FileKeyStore::new(a.path())).unwrap();
        let b = Identity::load_or_create(&FileKeyStore::new(b.path())).unwrap();
        assert_ne!(a.id(), b.id());
    }

    #[cfg(unix)]
    #[test]
    fn la_clave_en_fichero_solo_la_lee_el_usuario() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        Identity::load_or_create(&FileKeyStore::new(dir.path())).unwrap();
        let meta = std::fs::metadata(dir.path().join("duxlink-identity.key")).unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn una_clave_guardada_inservible_no_se_sustituye_en_silencio() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileKeyStore::new(dir.path());
        store.set(KEY_IDENTITY, b"corta").unwrap();
        assert_eq!(Identity::load_or_create(&store).err().unwrap().code, "identity_corrupt");
        assert_eq!(store.get(KEY_IDENTITY).unwrap().unwrap(), b"corta");
    }

    #[test]
    fn el_almacen_en_fichero_rechaza_nombres_que_salen_de_su_carpeta() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileKeyStore::new(dir.path());
        for name in ["", "../x", "a/b", "A", "a.b"] {
            assert_eq!(store.set(name, b"x").unwrap_err().code, "invalid_name", "{name:?}");
            assert_eq!(store.get(name).unwrap_err().code, "invalid_name", "{name:?}");
        }
    }

    #[test]
    fn un_id_se_escribe_y_se_lee_en_hexadecimal_estricto() {
        let dir = tempfile::tempdir().unwrap();
        let id = Identity::load_or_create(&FileKeyStore::new(dir.path())).unwrap().id();
        let text = id.to_string();
        assert_eq!(text.parse::<DeviceId>().unwrap(), id);
        assert!(text.to_uppercase().parse::<DeviceId>().is_err());
        assert!(text[..62].parse::<DeviceId>().is_err());
        assert!(format!("{text}00").parse::<DeviceId>().is_err());
        assert!("zz".repeat(32).parse::<DeviceId>().is_err());
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(serde_json::from_str::<DeviceId>(&json).unwrap(), id);
    }
}
