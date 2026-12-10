//! Claves SSH del usuario: listar las de `~/.ssh`, generar pares ed25519 y gestionar el
//! `authorized_keys` de un servidor.
//!
//! De las claves privadas no se lee el material: solo se comprueba que el fichero existe y, por
//! su cabecera, si está cifrado. Generar un par nunca pisa un fichero existente y la privada
//! nace con permisos `0600`. El `authorized_keys` remoto se edita como lista de entradas que
//! conserva opciones, comentarios y cualquier línea que no se entienda, y se escribe en un
//! temporal que se renombra.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use dux_core::names::validate_component;
use dux_vfs::{Vfs, VfsError};
use russh::keys::ssh_key::private::{KeypairData, RsaKeypair};
use russh::keys::ssh_key::{EcdsaCurve, LineEnding};
use russh::keys::{Algorithm, PrivateKey, PublicKey};

use crate::fsutil;
use crate::known_hosts::fingerprint;
use crate::secrets::Secret;
use crate::sftp::{SftpVfs, join_remote};

const MAX_PUBLIC_KEY_BYTES: u64 = 64 * 1024;
const MAX_KEYS_LISTED: usize = 1000;
const PRIVATE_HEADER_BYTES: u64 = 4096;
pub const MAX_AUTHORIZED_KEYS_BYTES: u64 = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum KeyError {
    #[error("key_io:{0}")]
    Io(String),
    #[error("key_invalid")]
    Invalid,
    #[error("key_invalid_name")]
    InvalidName,
    /// Tamaño no admitido para ese tipo de clave.
    #[error("key_invalid_size")]
    InvalidSize,
    /// Ya existe un fichero con ese nombre: no se pisa.
    #[error("key_exists")]
    Exists,
    #[error("key_no_home")]
    NoHome,
    /// Fallo del servidor al leer o escribir `authorized_keys`; dentro va el código del `Vfs`.
    #[error("key_remote:{0}")]
    Remote(String),
}

impl KeyError {
    pub fn code(&self) -> String {
        self.to_string()
    }
}

impl From<std::io::Error> for KeyError {
    fn from(e: std::io::Error) -> Self {
        KeyError::Io(e.kind().to_string())
    }
}

impl From<VfsError> for KeyError {
    fn from(e: VfsError) -> Self {
        KeyError::Remote(e.code())
    }
}

/// Una clave del usuario, descrita por su parte pública.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalKey {
    /// Nombre del fichero de la clave privada (sin `.pub`).
    pub name: String,
    pub public_path: PathBuf,
    /// Ruta de la privada, si está junto a la pública.
    pub private_path: Option<PathBuf>,
    /// Si la privada está cifrada con frase de paso; `None` si no hay privada o no se reconoce
    /// su formato.
    pub private_encrypted: Option<bool>,
    pub algorithm: String,
    pub comment: String,
    /// Huella `SHA256:...`.
    pub fingerprint: String,
    /// Línea pública completa (`tipo base64 comentario`), lista para enviar a un servidor.
    pub public_line: String,
}

/// Carpeta `~/.ssh` del usuario.
pub fn default_dir() -> Result<PathBuf, KeyError> {
    fsutil::home_dir().map(|home| home.join(".ssh")).ok_or(KeyError::NoHome)
}

fn parse_public(text: &str) -> Result<PublicKey, KeyError> {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('#')).ok_or(KeyError::Invalid)?;
    PublicKey::from_openssh(line).map_err(|_| KeyError::Invalid)
}

fn public_line(key: &PublicKey) -> Result<String, KeyError> {
    key.to_openssh().map(|line| line.trim().to_string()).map_err(|_| KeyError::Invalid)
}

/// Huella SHA256 (formato OpenSSH) de una clave pública escrita como `tipo base64 [comentario]`.
pub fn fingerprint_of(public_key_line: &str) -> Result<String, KeyError> {
    parse_public(public_key_line).map(|key| fingerprint(&key))
}

/// Mira la cabecera de una clave privada para saber si está cifrada, sin leer la clave.
fn private_is_encrypted(path: &Path) -> Option<bool> {
    let mut head = Vec::new();
    fs::File::open(path).ok()?.take(PRIVATE_HEADER_BYTES).read_to_end(&mut head).ok()?;
    let text = String::from_utf8_lossy(&head);
    if text.starts_with("PuTTY-User-Key-File-") {
        return text.lines().find_map(|l| l.strip_prefix("Encryption:")).map(|v| v.trim() != "none");
    }
    if text.contains("-----BEGIN ENCRYPTED PRIVATE KEY-----") || text.contains("Proc-Type: 4,ENCRYPTED") {
        return Some(true);
    }
    if text.contains("-----BEGIN OPENSSH PRIVATE KEY-----") {
        let body: String = text.lines().skip_while(|l| !l.starts_with("-----BEGIN")).skip(1).take_while(|l| !l.starts_with("-----")).map(str::trim).collect();
        let prefix = body.get(..body.len().min(64) / 4 * 4)?;
        let bytes = BASE64.decode(prefix).ok()?;
        let rest = bytes.strip_prefix(b"openssh-key-v1\0")?;
        let len = u32::from_be_bytes(rest.get(..4)?.try_into().ok()?) as usize;
        let cipher = rest.get(4..4 + len)?;
        return Some(cipher != b"none");
    }
    if text.contains("PRIVATE KEY-----") {
        return Some(false);
    }
    None
}

fn describe(public_path: &Path) -> Result<LocalKey, KeyError> {
    let bytes = fsutil::read_capped(public_path, MAX_PUBLIC_KEY_BYTES)?;
    let key = parse_public(&String::from_utf8_lossy(&bytes))?;
    let private_path = Some(public_path.with_extension("")).filter(|p| fs::symlink_metadata(p).is_ok_and(|m| m.is_file()));
    Ok(LocalKey {
        name: public_path.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        public_path: public_path.to_path_buf(),
        private_encrypted: private_path.as_deref().and_then(private_is_encrypted),
        private_path,
        algorithm: key.algorithm().as_str().to_string(),
        comment: key.comment().to_string(),
        fingerprint: fingerprint(&key),
        public_line: public_line(&key)?,
    })
}

/// Lista las claves de `dir` a partir de sus ficheros `.pub`. Los que no se entienden se
/// omiten; los enlaces simbólicos no se siguen. Una carpeta inexistente da una lista vacía.
pub fn list_keys(dir: &Path) -> Result<Vec<LocalKey>, KeyError> {
    let listing = match fs::read_dir(dir) {
        Ok(listing) => listing,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let mut keys = Vec::new();
    for item in listing.flatten() {
        let path = item.path();
        let is_public = path.extension().is_some_and(|ext| ext == "pub");
        if !is_public || !fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
            continue;
        }
        if let Ok(key) = describe(&path) {
            keys.push(key);
        }
        if keys.len() >= MAX_KEYS_LISTED {
            break;
        }
    }
    keys.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(keys)
}

/// Tipo y tamaño de una clave nueva.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyKind {
    Ed25519,
    /// Curva NIST de 256, 384 o 521 bits.
    Ecdsa(u16),
    /// RSA de 2048 a 8192 bits, múltiplo de 1024.
    Rsa(u16),
}

impl KeyKind {
    fn private_key<R: russh::keys::ssh_key::rand_core::CryptoRng + ?Sized>(self, rng: &mut R) -> Result<PrivateKey, KeyError> {
        match self {
            KeyKind::Ed25519 => PrivateKey::random(rng, Algorithm::Ed25519).map_err(|_| KeyError::Invalid),
            KeyKind::Ecdsa(bits) => {
                let curve = match bits {
                    256 => EcdsaCurve::NistP256,
                    384 => EcdsaCurve::NistP384,
                    521 => EcdsaCurve::NistP521,
                    _ => return Err(KeyError::InvalidSize),
                };
                PrivateKey::random(rng, Algorithm::Ecdsa { curve }).map_err(|_| KeyError::Invalid)
            }
            KeyKind::Rsa(bits) => {
                if !(2048..=8192).contains(&bits) || bits % 1024 != 0 {
                    return Err(KeyError::InvalidSize);
                }
                let pair = RsaKeypair::random(rng, usize::from(bits)).map_err(|_| KeyError::Invalid)?;
                PrivateKey::new(KeypairData::from(pair), "").map_err(|_| KeyError::Invalid)
            }
        }
    }
}

/// Genera un par ed25519 en `dir/<name>` y `dir/<name>.pub`. Con `passphrase` no vacía, la
/// privada se cifra. Falla con `key_exists` si cualquiera de los dos ficheros ya está.
pub fn generate_ed25519(dir: &Path, name: &str, comment: &str, passphrase: Option<&Secret>) -> Result<LocalKey, KeyError> {
    generate_key(dir, name, comment, passphrase, KeyKind::Ed25519)
}

/// Genera un par del tipo `kind` con las mismas reglas que [`generate_ed25519`].
pub fn generate_key(dir: &Path, name: &str, comment: &str, passphrase: Option<&Secret>, kind: KeyKind) -> Result<LocalKey, KeyError> {
    let bad_name = validate_component(name).is_err() || name.starts_with('-') || name.starts_with('.') || name.ends_with(".pub");
    if bad_name || comment.chars().any(char::is_control) || comment.len() > 256 {
        return Err(KeyError::InvalidName);
    }
    let private_path = dir.join(name);
    let public_path = dir.join(format!("{name}.pub"));
    if fs::symlink_metadata(&private_path).is_ok() || fs::symlink_metadata(&public_path).is_ok() {
        return Err(KeyError::Exists);
    }

    let mut rng = russh::keys::key::safe_rng();
    let mut key = kind.private_key(&mut rng)?;
    key.set_comment(comment);
    let public = public_line(key.public_key())?;
    if let Some(passphrase) = passphrase.filter(|p| !p.is_empty()) {
        key = key.encrypt(&mut rng, passphrase.expose()).map_err(|_| KeyError::Invalid)?;
    }
    let private = key.to_openssh(LineEnding::LF).map_err(|_| KeyError::Invalid)?;

    fsutil::ensure_private_dir(dir)?;
    let create = |path: &Path, mode: u32, data: &[u8]| -> std::io::Result<()> {
        let mut options = fs::File::options();
        options.write(true).create_new(true);
        fsutil::apply_mode(&mut options, Some(mode));
        let mut file = options.open(path)?;
        file.write_all(data)?;
        file.sync_all()
    };
    let exists = |e: std::io::Error| if e.kind() == std::io::ErrorKind::AlreadyExists { KeyError::Exists } else { e.into() };
    create(&private_path, 0o600, private.as_bytes()).map_err(exists)?;
    if let Err(error) = create(&public_path, 0o644, format!("{public}\n").as_bytes()) {
        let _ = fs::remove_file(&private_path);
        return Err(exists(error));
    }
    describe(&public_path)
}

/// Una entrada de `authorized_keys`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorizedEntry {
    /// Opciones que preceden a la clave (`command="..."`, `no-pty`...), tal como están escritas.
    pub options: Option<String>,
    pub key_type: String,
    pub key_base64: String,
    pub comment: String,
    /// Huella `SHA256:...`; `None` si el tipo de clave no se sabe interpretar.
    pub fingerprint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum AuthorizedLine {
    Entry { raw: String, entry: AuthorizedEntry },
    /// Comentario, línea en blanco o algo que no se entiende: se conserva tal cual.
    Other(String),
}

/// Contenido de un `authorized_keys` como lista editable. Lo que no se toca sale idéntico.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AuthorizedKeys {
    lines: Vec<AuthorizedLine>,
}

fn is_key_type(token: &str) -> bool {
    ["ssh-", "ecdsa-sha2-", "sk-ssh-", "sk-ecdsa-", "rsa-sha2-"].iter().any(|prefix| token.starts_with(prefix))
}

/// Trocea una línea por espacios respetando las comillas dobles de las opciones.
fn tokens(line: &str) -> Vec<(usize, &str)> {
    let mut out = Vec::new();
    let mut start = None;
    let mut quoted = false;
    let mut escaped = false;
    for (i, c) in line.char_indices() {
        if c.is_whitespace() && !quoted {
            if let Some(s) = start.take() {
                out.push((s, &line[s..i]));
            }
            continue;
        }
        if start.is_none() {
            start = Some(i);
        }
        match c {
            '\\' if quoted && !escaped => escaped = true,
            '"' if !escaped => quoted = !quoted,
            _ => escaped = false,
        }
    }
    if let Some(s) = start {
        out.push((s, &line[s..]));
    }
    out
}

fn parse_entry(line: &str) -> Option<AuthorizedEntry> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let parts = tokens(line);
    let index = parts.iter().position(|(_, token)| is_key_type(token))?;
    let (type_at, key_type) = parts[index];
    let (blob_at, blob) = *parts.get(index + 1)?;
    let decoded = BASE64.decode(blob).ok()?;
    let options = Some(line[..type_at].trim()).filter(|o| !o.is_empty()).map(str::to_string);
    Some(AuthorizedEntry {
        options,
        key_type: key_type.to_string(),
        key_base64: blob.to_string(),
        comment: line[blob_at + blob.len()..].trim().to_string(),
        fingerprint: russh::keys::key::parse_public_key(&decoded).ok().map(|key| fingerprint(&key)),
    })
}

impl AuthorizedKeys {
    pub fn parse(text: &str) -> Self {
        let lines = text
            .lines()
            .map(|raw| match parse_entry(raw) {
                Some(entry) => AuthorizedLine::Entry { raw: raw.to_string(), entry },
                None => AuthorizedLine::Other(raw.to_string()),
            })
            .collect();
        AuthorizedKeys { lines }
    }

    pub fn to_text(&self) -> String {
        let mut out = String::new();
        for line in &self.lines {
            out.push_str(match line {
                AuthorizedLine::Entry { raw, .. } => raw,
                AuthorizedLine::Other(raw) => raw,
            });
            out.push('\n');
        }
        out
    }

    pub fn entries(&self) -> Vec<AuthorizedEntry> {
        self.lines
            .iter()
            .filter_map(|line| match line {
                AuthorizedLine::Entry { entry, .. } => Some(entry.clone()),
                AuthorizedLine::Other(_) => None,
            })
            .collect()
    }

    pub fn contains(&self, key_type: &str, key_base64: &str) -> bool {
        self.lines.iter().any(|line| matches!(line, AuthorizedLine::Entry { entry, .. } if entry.key_type == key_type && entry.key_base64 == key_base64))
    }

    /// Añade una clave pública (`tipo base64 [comentario]`). Devuelve `false` si ya estaba.
    pub fn add(&mut self, public_key_line: &str) -> Result<bool, KeyError> {
        let key = parse_public(public_key_line)?;
        let raw = public_line(&key)?;
        let entry = parse_entry(&raw).ok_or(KeyError::Invalid)?;
        if self.contains(&entry.key_type, &entry.key_base64) {
            return Ok(false);
        }
        self.lines.push(AuthorizedLine::Entry { raw, entry });
        Ok(true)
    }

    /// Quita todas las entradas con esa clave. Devuelve cuántas quitó.
    pub fn remove(&mut self, key_type: &str, key_base64: &str) -> usize {
        let before = self.lines.len();
        self.lines.retain(|line| !matches!(line, AuthorizedLine::Entry { entry, .. } if entry.key_type == key_type && entry.key_base64 == key_base64));
        before - self.lines.len()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendKeyOutcome {
    Added,
    AlreadyPresent,
}

fn remote_ssh_dir(vfs: &SftpVfs) -> Result<PathBuf, KeyError> {
    Ok(join_remote(&vfs.home_dir()?, std::ffi::OsStr::new(".ssh")))
}

fn authorized_keys_path(ssh_dir: &Path) -> PathBuf {
    join_remote(ssh_dir, std::ffi::OsStr::new("authorized_keys"))
}

/// Lee `~/.ssh/authorized_keys` del servidor. Si no existe, la lista está vacía.
pub fn read_authorized_keys(vfs: &SftpVfs) -> Result<AuthorizedKeys, KeyError> {
    let path = authorized_keys_path(&remote_ssh_dir(vfs)?);
    match vfs.read_capped(&path, MAX_AUTHORIZED_KEYS_BYTES) {
        Ok(bytes) => Ok(AuthorizedKeys::parse(&String::from_utf8_lossy(&bytes))),
        Err(VfsError::NotFound) => Ok(AuthorizedKeys::default()),
        Err(error) => Err(error.into()),
    }
}

/// Escribe `~/.ssh/authorized_keys` en el servidor: crea `.ssh` con `0700` si falta, escribe un
/// temporal con `0600` (o los permisos que ya tuviera el fichero, sin escritura para grupo y
/// otros) y lo renombra sobre el definitivo.
pub fn write_authorized_keys(vfs: &SftpVfs, keys: &AuthorizedKeys) -> Result<(), KeyError> {
    let ssh_dir = remote_ssh_dir(vfs)?;
    match vfs.stat(&ssh_dir) {
        Ok(entry) if entry.is_dir_like() => {}
        Ok(_) => return Err(KeyError::Remote("not_a_directory".into())),
        Err(VfsError::NotFound) => vfs.make_dir_with_mode(&ssh_dir, 0o700)?,
        Err(error) => return Err(error.into()),
    }
    let path = authorized_keys_path(&ssh_dir);
    let mode = match vfs.permissions(&path) {
        Ok(Some(mode)) => mode & 0o755 & !0o111,
        Ok(None) | Err(VfsError::NotFound) => 0o600,
        Err(error) => return Err(error.into()),
    };
    let temp = join_remote(&ssh_dir, std::ffi::OsStr::new("authorized_keys.duxpart"));
    match vfs.remove_file(&temp) {
        Ok(()) | Err(VfsError::NotFound) => {}
        Err(error) => return Err(error.into()),
    }
    let mut writer = vfs.create_with_mode(&temp, mode)?;
    let written = writer.write_all(keys.to_text().as_bytes()).map_err(|_| VfsError::Network("write".into())).and_then(|()| writer.finish());
    let result = written.and_then(|()| vfs.set_permissions(&temp, mode)).and_then(|()| vfs.rename(&temp, &path, true));
    if result.is_err() {
        let _ = vfs.remove_file(&temp);
    }
    Ok(result?)
}

/// Autoriza una clave pública en el servidor, sin duplicarla si ya estaba.
pub fn send_public_key(vfs: &SftpVfs, public_key_line: &str) -> Result<SendKeyOutcome, KeyError> {
    let mut keys = read_authorized_keys(vfs)?;
    if !keys.add(public_key_line)? {
        return Ok(SendKeyOutcome::AlreadyPresent);
    }
    write_authorized_keys(vfs, &keys)?;
    Ok(SendKeyOutcome::Added)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ED: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIJdD7y3aLq454yWBdwLWbieU1ebz9/cu7/QEXn9OIeZJ ana@portatil";

    #[test]
    fn generar_un_par_ed25519_sin_frase_de_paso() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(".ssh");
        let key = generate_ed25519(&dir, "id_prueba", "ana@pc", None).unwrap();
        assert_eq!((key.name.as_str(), key.algorithm.as_str(), key.comment.as_str()), ("id_prueba", "ssh-ed25519", "ana@pc"));
        assert_eq!(key.private_encrypted, Some(false));
        assert!(key.fingerprint.starts_with("SHA256:"));
        assert_eq!(fingerprint_of(&key.public_line).unwrap(), key.fingerprint);

        let private = fs::read_to_string(dir.join("id_prueba")).unwrap();
        assert!(private.starts_with("-----BEGIN OPENSSH PRIVATE KEY-----"));
        let loaded = russh::keys::decode_secret_key(&private, None).unwrap();
        assert_eq!(fingerprint(loaded.public_key()), key.fingerprint);
    }

    #[test]
    fn generar_ecdsa_y_rsa_con_su_tamano_y_rechazar_tamanos_raros() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(".ssh");
        for (name, kind, algorithm) in [("ec256", KeyKind::Ecdsa(256), "ecdsa-sha2-nistp256"), ("ec521", KeyKind::Ecdsa(521), "ecdsa-sha2-nistp521"), ("rsa", KeyKind::Rsa(2048), "ssh-rsa")] {
            let key = generate_key(&dir, name, "c", Some(&Secret::new("frase")), kind).unwrap();
            assert_eq!(key.algorithm, algorithm);
            assert_eq!((key.comment.as_str(), key.private_encrypted), ("c", Some(true)));
            let private = fs::read_to_string(dir.join(name)).unwrap();
            let loaded = russh::keys::decode_secret_key(&private, Some("frase")).unwrap();
            assert_eq!(fingerprint(loaded.public_key()), key.fingerprint);
        }
        for kind in [KeyKind::Ecdsa(255), KeyKind::Rsa(1024), KeyKind::Rsa(3000), KeyKind::Rsa(16384)] {
            assert_eq!(generate_key(&dir, "mala", "", None, kind), Err(KeyError::InvalidSize));
        }
        assert!(!dir.join("mala").exists());
    }

    #[cfg(unix)]
    #[test]
    fn la_clave_privada_nace_con_permisos_0600() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(".ssh");
        generate_ed25519(&dir, "id_x", "", None).unwrap();
        assert_eq!(fs::metadata(dir.join("id_x")).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
    }

    #[test]
    fn generar_con_frase_de_paso_cifra_la_privada() {
        let tmp = tempfile::tempdir().unwrap();
        let key = generate_ed25519(tmp.path(), "id_cifrada", "c", Some(&Secret::new("frase larga"))).unwrap();
        assert_eq!(key.private_encrypted, Some(true));
        let private = fs::read_to_string(tmp.path().join("id_cifrada")).unwrap();
        assert!(!private.contains("frase larga"));
        assert!(matches!(russh::keys::decode_secret_key(&private, None), Err(russh::keys::Error::KeyIsEncrypted)));
        assert!(russh::keys::decode_secret_key(&private, Some("otra")).is_err());
        let opened = russh::keys::decode_secret_key(&private, Some("frase larga")).unwrap();
        assert_eq!(fingerprint(opened.public_key()), key.fingerprint);
    }

    #[test]
    fn generar_no_pisa_ficheros_existentes() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("id_a"), b"no tocar").unwrap();
        assert_eq!(generate_ed25519(tmp.path(), "id_a", "", None).unwrap_err(), KeyError::Exists);
        assert_eq!(fs::read(tmp.path().join("id_a")).unwrap(), b"no tocar");
        assert!(!tmp.path().join("id_a.pub").exists());

        fs::write(tmp.path().join("id_b.pub"), b"no tocar").unwrap();
        assert_eq!(generate_ed25519(tmp.path(), "id_b", "", None).unwrap_err(), KeyError::Exists);
        assert!(!tmp.path().join("id_b").exists());
    }

    #[test]
    fn los_nombres_de_clave_peligrosos_se_rechazan() {
        let tmp = tempfile::tempdir().unwrap();
        for name in ["", "..", "a/b", "../fuera", "-x", ".oculta", "x.pub", "a\nb"] {
            assert_eq!(generate_ed25519(tmp.path(), name, "", None).unwrap_err(), KeyError::InvalidName, "{name:?}");
        }
        assert_eq!(generate_ed25519(tmp.path(), "ok", "a\nb", None).unwrap_err(), KeyError::InvalidName);
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 0);
    }

    #[test]
    fn listar_claves_lee_solo_las_publicas() {
        let tmp = tempfile::tempdir().unwrap();
        generate_ed25519(tmp.path(), "id_b", "b", Some(&Secret::new("x"))).unwrap();
        generate_ed25519(tmp.path(), "id_a", "a", None).unwrap();
        fs::write(tmp.path().join("suelta.pub"), format!("{ED}\n")).unwrap();
        fs::write(tmp.path().join("basura.pub"), b"esto no es una clave").unwrap();
        fs::write(tmp.path().join("known_hosts"), b"x").unwrap();
        fs::write(tmp.path().join("config"), b"Host x").unwrap();

        let keys = list_keys(tmp.path()).unwrap();
        assert_eq!(keys.iter().map(|k| k.name.as_str()).collect::<Vec<_>>(), vec!["id_a", "id_b", "suelta"]);
        assert_eq!(keys.iter().map(|k| k.private_encrypted).collect::<Vec<_>>(), vec![Some(false), Some(true), None]);
        assert!(keys[2].private_path.is_none());
        assert_eq!(keys[2].comment, "ana@portatil");
        assert_eq!(list_keys(&tmp.path().join("no-existe")).unwrap(), Vec::new());
    }

    #[test]
    fn el_cifrado_de_una_privada_se_reconoce_por_su_cabecera() {
        let tmp = tempfile::tempdir().unwrap();
        let cases: [(&str, &str, Option<bool>); 5] = [
            ("pem_cifrada", "-----BEGIN RSA PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\nDEK-Info: AES-128-CBC,00\n\nAAAA\n", Some(true)),
            ("pem_clara", "-----BEGIN RSA PRIVATE KEY-----\nMIIE\n", Some(false)),
            ("pkcs8_cifrada", "-----BEGIN ENCRYPTED PRIVATE KEY-----\nMIIE\n", Some(true)),
            ("ppk", "PuTTY-User-Key-File-3: ssh-ed25519\nEncryption: aes256-cbc\n", Some(true)),
            ("rara", "hola", None),
        ];
        for (name, text, expected) in cases {
            let path = tmp.path().join(name);
            fs::write(&path, text).unwrap();
            assert_eq!(private_is_encrypted(&path), expected, "{name}");
        }
    }

    #[test]
    fn authorized_keys_conserva_opciones_comentarios_y_lineas_raras() {
        let text = format!(
            "# claves de ana\n\ncommand=\"echo hola mundo\",no-pty,from=\"10.0.0.*\" {ED}\n{}\nlinea que no es una clave\nssh-ed25519 !!!no-base64!!! x\n",
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIGzC4zV0xcUxqCxlM1JjPHXn5q6dPg3OVJ3ZPuSy0dYu otra clave con espacios"
        );
        let keys = AuthorizedKeys::parse(&text);
        assert_eq!(keys.to_text(), text);
        let entries = keys.entries();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].options.as_deref(), Some("command=\"echo hola mundo\",no-pty,from=\"10.0.0.*\""));
        assert_eq!(entries[0].comment, "ana@portatil");
        assert_eq!(entries[0].fingerprint.as_deref(), Some(fingerprint_of(ED).unwrap().as_str()));
        assert_eq!(entries[1].options, None);
        assert_eq!(entries[1].comment, "otra clave con espacios");
    }

    #[test]
    fn anadir_no_duplica_y_quitar_respeta_el_resto() {
        let mut keys = AuthorizedKeys::parse(&format!("# cabecera\nno-pty {ED}\n"));
        assert!(!keys.add(ED).unwrap());
        assert!(!keys.add("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIJdD7y3aLq454yWBdwLWbieU1ebz9/cu7/QEXn9OIeZJ otro-comentario").unwrap());

        let tmp = tempfile::tempdir().unwrap();
        let fresh = generate_ed25519(tmp.path(), "id", "nueva", None).unwrap();
        assert!(keys.add(&fresh.public_line).unwrap());
        assert!(!keys.add(&fresh.public_line).unwrap());
        assert_eq!(keys.to_text(), format!("# cabecera\nno-pty {ED}\n{}\n", fresh.public_line));

        let first = &keys.entries()[0];
        assert_eq!(keys.remove(&first.key_type, &first.key_base64), 1);
        assert_eq!(keys.remove(&first.key_type, &first.key_base64), 0);
        assert_eq!(keys.to_text(), format!("# cabecera\n{}\n", fresh.public_line));
    }

    #[test]
    fn una_clave_publica_invalida_no_se_anade() {
        let mut keys = AuthorizedKeys::default();
        for bad in ["", "no es clave", "ssh-ed25519", "ssh-ed25519 AAAA", "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIJdD7y3aLq454yWBdwLWbieU1ebz9/cu7/QEXn9OIeZJ\ncommand=\"x\" ssh-rsa AAAA"] {
            let before = keys.clone();
            if keys.add(bad).is_ok() {
                assert_eq!(keys.to_text().lines().count(), 1, "{bad:?}");
                keys = before;
            }
        }
        assert!(keys.add("\u{0}").is_err());
        assert!(fingerprint_of("basura").is_err());
    }
}
