//! Perfiles de conexión: todo lo necesario para conectar salvo la contraseña.

use std::io::{Read, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::encoding::NameEncoding;
use crate::error::FtpError;

const MAX_STORE_BYTES: u64 = 1024 * 1024;
const MAX_PROFILES: usize = 1000;
const STORE_VERSION: u32 = 1;

/// Cifrado del canal de control y de datos.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TlsMode {
    /// FTPS explícito: se conecta en claro y se pasa a TLS con `AUTH TLS` antes de identificarse.
    #[default]
    Explicit,
    /// FTPS implícito: TLS desde el primer byte (puerto 990 por costumbre).
    Implicit,
    /// Sin cifrar. Solo se usa si el perfil lleva además `allow_plaintext = true`.
    None,
}

impl TlsMode {
    pub fn default_port(self) -> u16 {
        if self == TlsMode::Implicit { 990 } else { 21 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DataMode {
    #[default]
    Passive,
    Active,
}

fn utf8_fallback() -> NameEncoding {
    NameEncoding::Utf8
}

/// Un perfil de conexión. No contiene secretos: la contraseña la da un `PasswordSource`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: u16,
    /// `None` es acceso anónimo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    #[serde(default)]
    pub tls: TlsMode,
    /// Permite `tls = "none"`. Sin esto, conectar en claro falla con `tls_required`.
    #[serde(default)]
    pub allow_plaintext: bool,
    #[serde(default)]
    pub data_mode: DataMode,
    /// Conectar a la dirección que el servidor devuelve en PASV aunque no sea la del canal de
    /// control. Por defecto se ignora y se usa la del canal de control.
    #[serde(default)]
    pub trust_pasv_address: bool,
    /// Carpeta inicial absoluta; vacía para la que dé el servidor al entrar.
    #[serde(default)]
    pub initial_dir: String,
    #[serde(default)]
    pub encoding: NameEncoding,
    /// Codificación cuando `encoding` es `auto` y el servidor no anuncia UTF-8.
    #[serde(default = "utf8_fallback")]
    pub fallback_encoding: NameEncoding,
    /// Huella SHA-256 (64 dígitos hexadecimales) del certificado en el que se confía aunque
    /// no valide contra las raíces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_fingerprint: Option<String>,
    /// Grupo en el que se muestra en el gestor de conexiones; vacío = sin grupo.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub group: String,
}

impl Profile {
    /// Perfil con los valores por defecto seguros: FTPS explícito, pasivo, UTF-8 automático.
    pub fn new(id: &str, name: &str, host: &str) -> Self {
        Profile {
            id: id.to_owned(),
            name: name.to_owned(),
            host: host.to_owned(),
            port: TlsMode::Explicit.default_port(),
            user: None,
            tls: TlsMode::Explicit,
            allow_plaintext: false,
            data_mode: DataMode::Passive,
            trust_pasv_address: false,
            initial_dir: String::new(),
            encoding: NameEncoding::Auto,
            fallback_encoding: NameEncoding::Utf8,
            pinned_fingerprint: None,
            group: String::new(),
        }
    }

    /// Comprueba todos los campos. El código del error dice cuál falla (`invalid_profile:host`).
    pub fn validate(&self) -> Result<(), FtpError> {
        let id_ok = !self.id.is_empty()
            && self.id.len() <= 64
            && self.id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        if !id_ok {
            return Err(FtpError::InvalidProfile("id"));
        }
        if self.name.trim().is_empty() || self.name.chars().count() > 128 || self.name.chars().any(char::is_control) {
            return Err(FtpError::InvalidProfile("name"));
        }
        if !valid_host(&self.host) {
            return Err(FtpError::InvalidProfile("host"));
        }
        if self.port == 0 {
            return Err(FtpError::InvalidProfile("port"));
        }
        if let Some(user) = &self.user
            && (user.is_empty() || user.len() > 255 || user.chars().any(char::is_control))
        {
            return Err(FtpError::InvalidProfile("user"));
        }
        let dir = &self.initial_dir;
        if dir.len() > 4096 || dir.chars().any(char::is_control) || !(dir.is_empty() || dir.starts_with('/')) {
            return Err(FtpError::InvalidProfile("initial_dir"));
        }
        if self.fallback_encoding == NameEncoding::Auto {
            return Err(FtpError::InvalidProfile("fallback_encoding"));
        }
        if let Some(pin) = &self.pinned_fingerprint
            && normalize_fingerprint(pin).is_none()
        {
            return Err(FtpError::InvalidProfile("pinned_fingerprint"));
        }
        Ok(())
    }
}

/// Un nombre de máquina o una dirección IP: ASCII, sin espacios, sin caracteres de control y
/// sin nada que pueda leerse como ruta, credenciales u opciones.
fn valid_host(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 253
        && !host.starts_with(['-', '.'])
        && host.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b':'))
}

/// Deja una huella SHA-256 en 64 dígitos hexadecimales en minúsculas. Admite la forma con dos
/// puntos (`AB:CD:...`). `None` si no es una huella válida.
pub fn normalize_fingerprint(text: &str) -> Option<String> {
    let hex: String = text.chars().filter(|c| *c != ':').map(|c| c.to_ascii_lowercase()).collect();
    (hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit())).then_some(hex)
}

#[derive(Serialize, Deserialize)]
struct StoreFile {
    version: u32,
    #[serde(default, rename = "profile")]
    profiles: Vec<Profile>,
}

/// La lista de perfiles guardada en un fichero TOML.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProfileStore {
    profiles: Vec<Profile>,
}

impl ProfileStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn profiles(&self) -> &[Profile] {
        &self.profiles
    }

    pub fn get(&self, id: &str) -> Option<&Profile> {
        self.profiles.iter().find(|p| p.id == id)
    }

    /// Añade el perfil o sustituye al que tenga el mismo `id`, tras validarlo.
    pub fn upsert(&mut self, profile: Profile) -> Result<(), FtpError> {
        profile.validate()?;
        if let Some(existing) = self.profiles.iter_mut().find(|p| p.id == profile.id) {
            *existing = profile;
        } else if self.profiles.len() >= MAX_PROFILES {
            return Err(FtpError::InvalidProfile("too_many"));
        } else {
            self.profiles.push(profile);
        }
        Ok(())
    }

    pub fn remove(&mut self, id: &str) -> bool {
        let before = self.profiles.len();
        self.profiles.retain(|p| p.id != id);
        self.profiles.len() != before
    }

    /// Lee y valida el contenido de un fichero de perfiles. Nada de lo leído se da por bueno.
    pub fn from_toml(text: &str) -> Result<Self, FtpError> {
        if text.len() as u64 > MAX_STORE_BYTES {
            return Err(FtpError::InvalidProfile("too_large"));
        }
        let file: StoreFile = toml::from_str(text).map_err(|_| FtpError::InvalidProfile("syntax"))?;
        if file.version != STORE_VERSION {
            return Err(FtpError::InvalidProfile("version"));
        }
        if file.profiles.len() > MAX_PROFILES {
            return Err(FtpError::InvalidProfile("too_many"));
        }
        let mut store = ProfileStore::new();
        for profile in file.profiles {
            if store.get(&profile.id).is_some() {
                return Err(FtpError::InvalidProfile("duplicate_id"));
            }
            store.upsert(profile)?;
        }
        Ok(store)
    }

    pub fn to_toml(&self) -> Result<String, FtpError> {
        let file = StoreFile { version: STORE_VERSION, profiles: self.profiles.clone() };
        toml::to_string(&file).map_err(|_| FtpError::InvalidProfile("syntax"))
    }

    /// Carga los perfiles de `path`. Si el fichero no existe devuelve una lista vacía.
    pub fn load(path: &Path) -> Result<Self, FtpError> {
        let file = match std::fs::File::open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(ProfileStore::new()),
            Err(e) => return Err(e.into()),
        };
        let mut bytes = Vec::new();
        file.take(MAX_STORE_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_STORE_BYTES {
            return Err(FtpError::InvalidProfile("too_large"));
        }
        let text = String::from_utf8(bytes).map_err(|_| FtpError::InvalidProfile("syntax"))?;
        Self::from_toml(&text)
    }

    /// Guarda de forma atómica: temporal en la misma carpeta y renombrado final, de modo que
    /// un corte a medias deja el fichero anterior intacto.
    pub fn save(&self, path: &Path) -> Result<(), FtpError> {
        let text = self.to_toml()?;
        let dir = match path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent,
            _ => Path::new("."),
        };
        let mut temp_name = std::ffi::OsString::from(".");
        temp_name.push(path.file_name().ok_or(FtpError::InvalidProfile("path"))?);
        temp_name.push(format!(".{}-{}.tmp", std::process::id(), crate::time::now_ms()));
        let temp = dir.join(temp_name);
        let written = write_private(&temp, text.as_bytes()).and_then(|()| std::fs::rename(&temp, path));
        if let Err(e) = written {
            let _ = std::fs::remove_file(&temp);
            return Err(e.into());
        }
        Ok(())
    }
}

fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut options = std::fs::File::options();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Profile {
        let mut p = Profile::new("trabajo", "Servidor de trabajo", "ftp.example.org");
        p.user = Some("ana".into());
        p.initial_dir = "/pub/datos".into();
        p.pinned_fingerprint = Some("ab".repeat(32));
        p
    }

    #[test]
    fn un_perfil_nuevo_exige_tls_y_usa_modo_pasivo() {
        let p = Profile::new("a", "A", "example.org");
        assert_eq!(p.tls, TlsMode::Explicit);
        assert!(!p.allow_plaintext);
        assert_eq!(p.data_mode, DataMode::Passive);
        assert!(!p.trust_pasv_address);
        assert_eq!(p.port, 21);
        assert!(p.validate().is_ok());
    }

    #[test]
    fn guardar_y_cargar_conserva_los_perfiles() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ftp.toml");
        let mut store = ProfileStore::new();
        store.upsert(sample()).unwrap();
        let mut second = Profile::new("otro", "Otro", "10.0.0.5");
        second.tls = TlsMode::None;
        second.allow_plaintext = true;
        second.data_mode = DataMode::Active;
        second.encoding = NameEncoding::Latin1;
        store.upsert(second).unwrap();
        store.save(&path).unwrap();
        assert_eq!(ProfileStore::load(&path).unwrap(), store);
        let names: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names, vec![std::ffi::OsString::from("ftp.toml")], "no queda ningún temporal");
    }

    #[test]
    fn el_fichero_guardado_no_contiene_ninguna_contrasena() {
        let mut store = ProfileStore::new();
        store.upsert(sample()).unwrap();
        let text = store.to_toml().unwrap().to_lowercase();
        for word in ["password", "passwd", "secret", "contrase"] {
            assert!(!text.contains(word), "{text}");
        }
        let keys: Vec<&str> = text.lines().filter_map(|l| l.split_once(" = ")).map(|(key, _)| key).collect();
        assert!(!keys.contains(&"pass"), "{keys:?}");
    }

    #[test]
    fn guardar_sustituye_el_fichero_anterior_de_una_vez() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ftp.toml");
        let mut store = ProfileStore::new();
        store.upsert(sample()).unwrap();
        store.save(&path).unwrap();
        store.upsert(Profile::new("nuevo", "Nuevo", "example.net")).unwrap();
        store.save(&path).unwrap();
        assert_eq!(ProfileStore::load(&path).unwrap().profiles().len(), 2);
    }

    #[test]
    fn un_fichero_que_no_existe_es_una_lista_vacia() {
        let dir = tempfile::tempdir().unwrap();
        assert!(ProfileStore::load(&dir.path().join("nada.toml")).unwrap().profiles().is_empty());
    }

    #[test]
    fn un_host_con_espacios_o_caracteres_de_control_se_rechaza() {
        for host in ["", "a b", "a\tb", "a\r\nb", "a\0b", "ejemplo.org/ruta", "usuario@host", "-opcion", "ho\u{7f}st", "ñandú.es"] {
            let mut p = sample();
            p.host = host.into();
            assert_eq!(p.validate().unwrap_err().code(), "invalid_profile:host", "{host:?}");
        }
        for host in ["example.org", "10.0.0.1", "::1", "fe80::1", "mi-servidor_2.local", "xn--and-6ma2c.es"] {
            let mut p = sample();
            p.host = host.into();
            assert!(p.validate().is_ok(), "{host:?}");
        }
    }

    #[test]
    fn cada_campo_no_valido_se_rechaza_con_su_codigo() {
        type Change = Box<dyn Fn(&mut Profile)>;
        let cases: Vec<(&str, Change)> = vec![
            ("id", Box::new(|p| p.id = "con espacio".into())),
            ("id", Box::new(|p| p.id = "../x".into())),
            ("name", Box::new(|p| p.name = "  ".into())),
            ("name", Box::new(|p| p.name = "a\nb".into())),
            ("port", Box::new(|p| p.port = 0)),
            ("user", Box::new(|p| p.user = Some("ana\r\nDELE x".into()))),
            ("user", Box::new(|p| p.user = Some(String::new()))),
            ("initial_dir", Box::new(|p| p.initial_dir = "relativa".into())),
            ("initial_dir", Box::new(|p| p.initial_dir = "/a\r\nb".into())),
            ("fallback_encoding", Box::new(|p| p.fallback_encoding = NameEncoding::Auto)),
            ("pinned_fingerprint", Box::new(|p| p.pinned_fingerprint = Some("abc".into()))),
            ("pinned_fingerprint", Box::new(|p| p.pinned_fingerprint = Some("zz".repeat(32)))),
        ];
        for (field, change) in cases {
            let mut p = sample();
            change(&mut p);
            assert_eq!(p.validate().unwrap_err().code(), format!("invalid_profile:{field}"));
        }
    }

    #[test]
    fn un_fichero_corrupto_o_malicioso_es_un_error_y_no_un_panico() {
        let cases = [
            ("no es toml [", "syntax"),
            ("version = 2\n", "version"),
            ("profile = 3\nversion = 1\n", "syntax"),
            ("version = 1\n[[profile]]\nid = \"a\"\nname = \"A\"\nhost = \"a b\"\nport = 21\n", "host"),
            ("version = 1\n[[profile]]\nid = \"a\"\nname = \"A\"\nhost = \"h\"\nport = 70000\n", "syntax"),
            ("version = 1\n[[profile]]\nid = \"a\"\nname = \"A\"\nhost = \"h\"\nport = 21\ntls = \"rot13\"\n", "syntax"),
            (
                "version = 1\n[[profile]]\nid = \"a\"\nname = \"A\"\nhost = \"h\"\nport = 21\n[[profile]]\nid = \"a\"\nname = \"B\"\nhost = \"h\"\nport = 21\n",
                "duplicate_id",
            ),
        ];
        for (text, code) in cases {
            assert_eq!(ProfileStore::from_toml(text).unwrap_err().code(), format!("invalid_profile:{code}"), "{text}");
        }
        let huge = format!("version = 1\n# {}\n", "x".repeat(MAX_STORE_BYTES as usize));
        assert_eq!(ProfileStore::from_toml(&huge).unwrap_err().code(), "invalid_profile:too_large");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ftp.toml");
        std::fs::write(&path, [0xFFu8, 0xFE, 0x00]).unwrap();
        assert_eq!(ProfileStore::load(&path).unwrap_err().code(), "invalid_profile:syntax");
    }

    #[test]
    fn los_campos_que_faltan_toman_el_valor_seguro() {
        let text = "version = 1\n[[profile]]\nid = \"a\"\nname = \"A\"\nhost = \"example.org\"\nport = 21\n";
        let store = ProfileStore::from_toml(text).unwrap();
        let p = store.get("a").unwrap();
        assert_eq!(p.tls, TlsMode::Explicit);
        assert!(!p.allow_plaintext);
        assert_eq!(p.user, None);
        assert_eq!(p.encoding, NameEncoding::Auto);
        assert_eq!(p.fallback_encoding, NameEncoding::Utf8);
    }

    #[test]
    fn un_perfil_guardado_sin_grupo_carga_sin_grupo_y_el_grupo_se_conserva() {
        let text = "version = 1\n[[profile]]\nid = \"a\"\nname = \"A\"\nhost = \"example.org\"\nport = 21\n";
        let mut store = ProfileStore::from_toml(text).unwrap();
        assert_eq!(store.get("a").unwrap().group, "");
        let mut p = store.get("a").unwrap().clone();
        p.group = "Clientes".into();
        store.upsert(p).unwrap();
        let again = ProfileStore::from_toml(&store.to_toml().unwrap()).unwrap();
        assert_eq!(again.get("a").unwrap().group, "Clientes");
    }

    #[test]
    fn una_huella_se_normaliza_a_hexadecimal_en_minusculas() {
        let colons = ["AB"; 32].join(":");
        assert_eq!(normalize_fingerprint(&colons), Some("ab".repeat(32)));
        assert_eq!(normalize_fingerprint("abc"), None);
    }
}
