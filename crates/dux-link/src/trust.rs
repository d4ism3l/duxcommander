//! Equipos emparejados: id, nombre, fecha y huella de cada uno, en un fichero JSON cuya
//! integridad protege un HMAC-SHA256. La clave del HMAC vive en el [`KeyStore`], no junto al
//! fichero: quien pueda escribir el fichero pero no leer el almacén no puede añadir un equipo.
//!
//! El fichero lleva además un contador de generación que también se guarda en el almacén: una
//! copia antigua del fichero (válida en su día, por ejemplo de antes de olvidar un equipo) se
//! detecta y se rechaza. Un fichero manipulado nunca se usa a medias: [`TrustStore::open`] falla
//! y la aplicación decide ([`TrustStore::reset`] empieza una lista vacía).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

use crate::error::{LinkError, err};
use crate::identity::{DeviceId, KeyStore, fingerprint_of, from_hex, random_bytes, to_hex, write_private};

/// Nombre de la clave del HMAC en el almacén.
pub const KEY_TRUST_MAC: &str = "duxlink-trust-mac";
/// Nombre del contador de generación en el almacén.
pub const KEY_TRUST_GENERATION: &str = "duxlink-trust-generation";
pub const TRUST_FILE: &str = "paired.json";
pub const TRUST_VERSION: u32 = 1;
pub const MAX_PAIRED: usize = 256;
const MAX_FILE: u64 = 1 << 20;
const MAC_DOMAIN: &[u8] = b"duxlink trust v1\0";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedDevice {
    pub id: DeviceId,
    pub name: String,
    /// Segundos desde 1970-01-01 UTC.
    pub paired_at: u64,
    pub fingerprint: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TrustFile {
    version: u32,
    generation: u64,
    devices: Vec<PairedDevice>,
    mac: String,
}

pub struct TrustStore {
    path: PathBuf,
    keystore: Arc<dyn KeyStore>,
    mac_key: Vec<u8>,
    generation: u64,
    devices: Vec<PairedDevice>,
}

impl TrustStore {
    /// Abre la lista de `dir`. Sin fichero la lista está vacía. Un fichero que no cuadra con
    /// su HMAC da `trust_tampered`; uno más antiguo que el último escrito, `trust_rollback`.
    pub fn open(dir: &Path, keystore: Arc<dyn KeyStore>) -> Result<TrustStore, LinkError> {
        let path = dir.join(TRUST_FILE);
        let known_generation = stored_generation(keystore.as_ref())?;
        let bytes = match std::fs::symlink_metadata(&path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
            Ok(meta) if !meta.is_file() || meta.len() > MAX_FILE => return Err(err("trust_tampered")),
            Ok(_) => Some(std::fs::read(&path)?),
        };
        let Some(bytes) = bytes else {
            let mac_key = match keystore.get(KEY_TRUST_MAC)? {
                Some(key) => key,
                None => {
                    let key = random_bytes::<32>()?.to_vec();
                    keystore.set(KEY_TRUST_MAC, &key)?;
                    key
                }
            };
            return Ok(TrustStore { path, keystore, mac_key, generation: known_generation, devices: Vec::new() });
        };
        let mac_key = keystore.get(KEY_TRUST_MAC)?.ok_or(err("trust_tampered"))?;
        let file: TrustFile = serde_json::from_slice(&bytes).map_err(|_| err("trust_tampered"))?;
        if file.version != TRUST_VERSION || file.devices.len() > MAX_PAIRED {
            return Err(err("trust_tampered"));
        }
        let expected = from_hex(&file.mac).ok_or(err("trust_tampered"))?;
        mac_of(&mac_key, file.generation, &file.devices)?.verify_slice(&expected).map_err(|_| err("trust_tampered"))?;
        if file.devices.iter().any(|d| d.fingerprint != fingerprint_of(&d.id)) {
            return Err(err("trust_tampered"));
        }
        if file.generation < known_generation {
            return Err(err("trust_rollback"));
        }
        if file.generation > known_generation {
            keystore.set(KEY_TRUST_GENERATION, &file.generation.to_be_bytes())?;
        }
        Ok(TrustStore { path, keystore, mac_key, generation: file.generation, devices: file.devices })
    }

    /// Descarta la lista de `dir` y empieza una vacía con clave nueva. Es la salida explícita
    /// tras un `trust_tampered` o `trust_rollback`: todos los equipos dejan de estar emparejados.
    pub fn reset(dir: &Path, keystore: Arc<dyn KeyStore>) -> Result<TrustStore, LinkError> {
        let path = dir.join(TRUST_FILE);
        let generation = stored_generation(keystore.as_ref())?;
        let mac_key = random_bytes::<32>()?.to_vec();
        keystore.set(KEY_TRUST_MAC, &mac_key)?;
        let mut store = TrustStore { path, keystore, mac_key, generation, devices: Vec::new() };
        store.save()?;
        Ok(store)
    }

    pub fn devices(&self) -> &[PairedDevice] {
        &self.devices
    }

    pub fn get(&self, id: &DeviceId) -> Option<&PairedDevice> {
        self.devices.iter().find(|d| d.id == *id)
    }

    pub fn is_paired(&self, id: &DeviceId) -> bool {
        self.get(id).is_some()
    }

    /// Añade un equipo (o le cambia el nombre si ya estaba) y escribe el fichero.
    pub fn add(&mut self, id: DeviceId, name: &str) -> Result<(), LinkError> {
        let before = self.devices.clone();
        let name = crate::proto::clean_name(name);
        if let Some(device) = self.devices.iter_mut().find(|d| d.id == id) {
            device.name = name;
        } else if self.devices.len() >= MAX_PAIRED {
            return Err(err("too_many_paired"));
        } else {
            self.devices.push(PairedDevice { id, name, paired_at: now(), fingerprint: fingerprint_of(&id) });
        }
        self.save().inspect_err(|_| self.devices = before)
    }

    /// Olvida un equipo. `Ok(false)` si no estaba.
    pub fn forget(&mut self, id: &DeviceId) -> Result<bool, LinkError> {
        let before = self.devices.clone();
        self.devices.retain(|d| d.id != *id);
        if self.devices.len() == before.len() {
            return Ok(false);
        }
        self.save().inspect_err(|_| self.devices = before).map(|()| true)
    }

    fn save(&mut self) -> Result<(), LinkError> {
        let generation = self.generation.checked_add(1).ok_or(err("trust_tampered"))?;
        let mac = to_hex(&mac_of(&self.mac_key, generation, &self.devices)?.finalize().into_bytes());
        let file = TrustFile { version: TRUST_VERSION, generation, devices: self.devices.clone(), mac };
        let bytes = serde_json::to_vec_pretty(&file).map_err(|_| err("io_error"))?;
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        write_private(&self.path, &bytes)?;
        self.generation = generation;
        self.keystore.set(KEY_TRUST_GENERATION, &generation.to_be_bytes())
    }
}

fn stored_generation(keystore: &dyn KeyStore) -> Result<u64, LinkError> {
    match keystore.get(KEY_TRUST_GENERATION)? {
        None => Ok(0),
        Some(bytes) => Ok(u64::from_be_bytes(bytes.try_into().map_err(|_| err("keystore_corrupt"))?)),
    }
}

fn mac_of(key: &[u8], generation: u64, devices: &[PairedDevice]) -> Result<Hmac<Sha256>, LinkError> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).map_err(|_| err("keystore_corrupt"))?;
    mac.update(MAC_DOMAIN);
    mac.update(&generation.to_be_bytes());
    mac.update(&serde_json::to_vec(devices).map_err(|_| err("io_error"))?);
    Ok(mac)
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::{FileKeyStore, Identity};

    fn some_id() -> DeviceId {
        let dir = tempfile::tempdir().unwrap();
        Identity::load_or_create(&FileKeyStore::new(dir.path())).unwrap().id()
    }

    fn keystore(dir: &Path) -> Arc<dyn KeyStore> {
        Arc::new(FileKeyStore::new(dir.join("keys")))
    }

    #[test]
    fn un_equipo_emparejado_se_guarda_con_nombre_fecha_y_huella() {
        let dir = tempfile::tempdir().unwrap();
        let id = some_id();
        let mut store = TrustStore::open(dir.path(), keystore(dir.path())).unwrap();
        assert!(!store.is_paired(&id));
        store.add(id, "Portátil").unwrap();
        let again = TrustStore::open(dir.path(), keystore(dir.path())).unwrap();
        let device = again.get(&id).unwrap();
        assert_eq!(device.name, "Portátil");
        assert_eq!(device.fingerprint, fingerprint_of(&id));
        assert!(device.paired_at > 1_600_000_000);
    }

    #[test]
    fn olvidar_un_equipo_lo_quita_de_la_lista() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (some_id(), some_id());
        let mut store = TrustStore::open(dir.path(), keystore(dir.path())).unwrap();
        store.add(a, "A").unwrap();
        store.add(b, "B").unwrap();
        assert!(store.forget(&a).unwrap());
        assert!(!store.forget(&a).unwrap());
        let again = TrustStore::open(dir.path(), keystore(dir.path())).unwrap();
        assert!(!again.is_paired(&a));
        assert!(again.is_paired(&b));
    }

    #[test]
    fn un_fichero_manipulado_se_detecta_y_se_rechaza() {
        let dir = tempfile::tempdir().unwrap();
        let (a, intruder) = (some_id(), some_id());
        let mut store = TrustStore::open(dir.path(), keystore(dir.path())).unwrap();
        store.add(a, "A").unwrap();
        let path = dir.path().join(TRUST_FILE);
        let original = std::fs::read_to_string(&path).unwrap();

        let swapped = original.replace(&a.to_string(), &intruder.to_string()).replace(&fingerprint_of(&a), &fingerprint_of(&intruder));
        assert_ne!(swapped, original);
        std::fs::write(&path, swapped).unwrap();
        assert_eq!(TrustStore::open(dir.path(), keystore(dir.path())).err().unwrap().code, "trust_tampered");

        std::fs::write(&path, original.replace("\"A\"", "\"B\"")).unwrap();
        assert_eq!(TrustStore::open(dir.path(), keystore(dir.path())).err().unwrap().code, "trust_tampered");

        std::fs::write(&path, b"{ no es json").unwrap();
        assert_eq!(TrustStore::open(dir.path(), keystore(dir.path())).err().unwrap().code, "trust_tampered");

        std::fs::write(&path, &original).unwrap();
        assert!(TrustStore::open(dir.path(), keystore(dir.path())).unwrap().is_paired(&a));
    }

    #[test]
    fn una_copia_antigua_del_fichero_no_resucita_un_equipo_olvidado() {
        let dir = tempfile::tempdir().unwrap();
        let a = some_id();
        let mut store = TrustStore::open(dir.path(), keystore(dir.path())).unwrap();
        store.add(a, "A").unwrap();
        let path = dir.path().join(TRUST_FILE);
        let old = std::fs::read(&path).unwrap();
        store.forget(&a).unwrap();
        std::fs::write(&path, old).unwrap();
        assert_eq!(TrustStore::open(dir.path(), keystore(dir.path())).err().unwrap().code, "trust_rollback");
    }

    #[test]
    fn sin_la_clave_del_almacen_el_fichero_no_vale() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = TrustStore::open(dir.path(), keystore(dir.path())).unwrap();
        store.add(some_id(), "A").unwrap();
        let other = tempfile::tempdir().unwrap();
        assert_eq!(TrustStore::open(dir.path(), keystore(other.path())).err().unwrap().code, "trust_tampered");
    }

    #[test]
    fn tras_una_manipulacion_se_puede_empezar_una_lista_vacia() {
        let dir = tempfile::tempdir().unwrap();
        let a = some_id();
        let mut store = TrustStore::open(dir.path(), keystore(dir.path())).unwrap();
        store.add(a, "A").unwrap();
        std::fs::write(dir.path().join(TRUST_FILE), b"basura").unwrap();
        assert!(TrustStore::open(dir.path(), keystore(dir.path())).is_err());
        let mut fresh = TrustStore::reset(dir.path(), keystore(dir.path())).unwrap();
        assert!(fresh.devices().is_empty());
        fresh.add(a, "A").unwrap();
        assert!(TrustStore::open(dir.path(), keystore(dir.path())).unwrap().is_paired(&a));
    }
}
