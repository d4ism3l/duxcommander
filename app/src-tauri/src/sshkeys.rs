//! Claves SSH del usuario (`~/.ssh/*.pub`), servidores conocidos (`~/.ssh/known_hosts`) y
//! claves autorizadas (`~/.ssh/authorized_keys`) de un servidor conectado por SFTP.

use std::path::Path;
use std::sync::Arc;

use dux_ssh::keys::{self, AuthorizedKeys, KeyKind, LocalKey, SendKeyOutcome};
use dux_ssh::known_hosts::{self, KnownHosts, Marker};
use dux_ssh::secrets::Secret;
use dux_ssh::sftp::SftpVfs;
use serde::Serialize;
use tauri::{AppHandle, Manager};

use crate::remote::{Remotes, split_remote};

/// Una clave propia, sin la parte privada.
#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct KeyDto {
    pub name: String,
    pub algorithm: String,
    pub comment: String,
    pub fingerprint: String,
    pub public_line: String,
    pub public_path: String,
    pub has_private: bool,
    /// `None` si no hay privada o no se reconoce su formato.
    pub encrypted: Option<bool>,
}

impl From<LocalKey> for KeyDto {
    fn from(k: LocalKey) -> Self {
        KeyDto {
            name: k.name,
            algorithm: k.algorithm,
            comment: k.comment,
            fingerprint: k.fingerprint,
            public_line: k.public_line,
            public_path: k.public_path.to_string_lossy().into_owned(),
            has_private: k.private_path.is_some(),
            encrypted: k.private_encrypted,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct KeysDto {
    pub dir: String,
    pub keys: Vec<KeyDto>,
}

/// Una línea de `known_hosts`.
#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct KnownDto {
    pub line: usize,
    pub hosts: Vec<String>,
    pub hashed: bool,
    /// `revoked`, `cert-authority` o vacío.
    pub marker: &'static str,
    pub key_type: String,
    pub fingerprint: String,
}

#[derive(Debug, Serialize)]
pub struct KnownListDto {
    pub path: String,
    pub entries: Vec<KnownDto>,
    /// Líneas que no se entienden: se conservan al guardar.
    pub warnings: usize,
}

/// Una clave autorizada en el servidor.
#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct AuthorizedDto {
    pub key_type: String,
    pub key_base64: String,
    pub comment: String,
    pub options: String,
    pub fingerprint: String,
}

/// Claves de `dir` (las `.pub` que se entienden).
pub fn list_keys(dir: &Path) -> Result<KeysDto, String> {
    let keys = keys::list_keys(dir).map_err(|e| e.code())?;
    Ok(KeysDto { dir: dir.to_string_lossy().into_owned(), keys: keys.into_iter().map(KeyDto::from).collect() })
}

/// Tipo de clave a partir de su nombre (`ed25519`, `ecdsa`, `rsa`) y tamaño en bits.
fn key_kind(algorithm: &str, bits: u16) -> Result<KeyKind, String> {
    match algorithm {
        "ed25519" => Ok(KeyKind::Ed25519),
        "ecdsa" => Ok(KeyKind::Ecdsa(bits)),
        "rsa" => Ok(KeyKind::Rsa(bits)),
        _ => Err("key_invalid_algorithm".into()),
    }
}

/// Genera un par en `dir`; la frase vacía deja la privada sin cifrar.
pub fn generate(dir: &Path, name: &str, comment: &str, passphrase: &str, algorithm: &str, bits: u16) -> Result<KeyDto, String> {
    let kind = key_kind(algorithm, bits)?;
    let passphrase = Secret::new(passphrase);
    keys::generate_key(dir, name.trim(), comment.trim(), Some(&passphrase), kind).map(KeyDto::from).map_err(|e| e.code())
}

fn known_dto(e: known_hosts::EntryInfo) -> KnownDto {
    KnownDto {
        line: e.line,
        hosts: e.hosts,
        hashed: e.hashed,
        marker: match e.marker {
            Some(Marker::Revoked) => "revoked",
            Some(Marker::CertAuthority) => "cert-authority",
            None => "",
        },
        key_type: e.key_type,
        fingerprint: e.fingerprint,
    }
}

fn load_known(path: &Path) -> Result<KnownHosts, String> {
    match KnownHosts::load(path) {
        Ok(known) => Ok(known),
        Err(known_hosts::KnownHostsError::Io(kind)) if kind == std::io::ErrorKind::NotFound.to_string() => Ok(KnownHosts::default()),
        Err(e) => Err(e.code()),
    }
}

/// Entradas de `known_hosts`; un fichero que no existe da una lista vacía.
pub fn list_known(path: &Path) -> Result<KnownListDto, String> {
    let known = load_known(path)?;
    Ok(KnownListDto { path: path.to_string_lossy().into_owned(), warnings: known.warnings().len(), entries: known.list().into_iter().map(known_dto).collect() })
}

/// Borra la entrada de la línea `line` solo si sigue teniendo esa huella: si el fichero cambió
/// desde que se listó, no se borra nada (`known_hosts_changed`).
pub fn remove_known(path: &Path, line: usize, fingerprint: &str) -> Result<KnownListDto, String> {
    let mut known = load_known(path)?;
    let same = known.list().iter().any(|e| e.line == line && e.fingerprint == fingerprint);
    if !same || !known.remove_line(line) {
        return Err("known_hosts_changed".into());
    }
    known.save(path).map_err(|e| e.code())?;
    list_known(path)
}

fn authorized_dto(e: keys::AuthorizedEntry) -> AuthorizedDto {
    AuthorizedDto { key_type: e.key_type, key_base64: e.key_base64, comment: e.comment, options: e.options.unwrap_or_default(), fingerprint: e.fingerprint.unwrap_or_default() }
}

pub fn list_authorized(vfs: &SftpVfs) -> Result<Vec<AuthorizedDto>, String> {
    Ok(keys::read_authorized_keys(vfs).map_err(|e| e.code())?.entries().into_iter().map(authorized_dto).collect())
}

/// Autoriza una clave pública; `false` si ya lo estaba.
pub fn add_authorized(vfs: &SftpVfs, public_line: &str) -> Result<bool, String> {
    match keys::send_public_key(vfs, public_line).map_err(|e| e.code())? {
        SendKeyOutcome::Added => Ok(true),
        SendKeyOutcome::AlreadyPresent => Ok(false),
    }
}

/// Quita una clave del servidor. Si ya no estaba, no escribe nada.
pub fn remove_authorized(vfs: &SftpVfs, key_type: &str, key_base64: &str) -> Result<Vec<AuthorizedDto>, String> {
    let mut keys: AuthorizedKeys = keys::read_authorized_keys(vfs).map_err(|e| e.code())?;
    if keys.remove(key_type, key_base64) > 0 {
        keys::write_authorized_keys(vfs, &keys).map_err(|e| e.code())?;
    }
    Ok(keys.entries().into_iter().map(authorized_dto).collect())
}

fn key_dir() -> Result<std::path::PathBuf, String> {
    keys::default_dir().map_err(|e| e.code())
}

fn known_path() -> Result<std::path::PathBuf, String> {
    known_hosts::default_path().map_err(|e| e.code())
}

/// Conexión SFTP abierta de una ruta o autoridad `sftp://…`.
fn with_sftp<T>(app: &AppHandle, authority: &str, f: impl FnOnce(&SftpVfs) -> Result<T, String>) -> Result<T, String> {
    let (authority, _) = split_remote(authority).ok_or("remote_not_connected")?;
    let conn = app.state::<Arc<Remotes>>().get(&authority)?;
    let sftp = conn.sftp().ok_or("authorized_keys_sftp_only")?;
    f(sftp)
}

#[tauri::command]
pub async fn dux_keys_list() -> Result<KeysDto, String> {
    crate::blocking(|| list_keys(&key_dir()?)).await
}

#[tauri::command]
pub async fn dux_keys_generate(name: String, comment: String, passphrase: String, algorithm: String, bits: u16) -> Result<KeyDto, String> {
    crate::blocking(move || generate(&key_dir()?, &name, &comment, &passphrase, &algorithm, bits)).await
}

#[tauri::command]
pub async fn dux_known_list() -> Result<KnownListDto, String> {
    crate::blocking(|| list_known(&known_path()?)).await
}

#[tauri::command]
pub async fn dux_known_remove(line: usize, fingerprint: String) -> Result<KnownListDto, String> {
    crate::blocking(move || remove_known(&known_path()?, line, &fingerprint)).await
}

#[tauri::command]
pub async fn dux_authorized_list(app: AppHandle, authority: String) -> Result<Vec<AuthorizedDto>, String> {
    crate::blocking(move || with_sftp(&app, &authority, list_authorized)).await
}

#[tauri::command]
pub async fn dux_authorized_add(app: AppHandle, authority: String, public_line: String) -> Result<bool, String> {
    crate::blocking(move || with_sftp(&app, &authority, |vfs| add_authorized(vfs, &public_line))).await
}

#[tauri::command]
pub async fn dux_authorized_remove(app: AppHandle, authority: String, key_type: String, key_base64: String) -> Result<Vec<AuthorizedDto>, String> {
    crate::blocking(move || with_sftp(&app, &authority, |vfs| remove_authorized(vfs, &key_type, &key_base64))).await
}

#[cfg(test)]
mod tests {
    use super::*;

    const ED: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIJdD7y3aLq454yWBdwLWbieU1ebz9/cu7/QEXn9OIeZJ ana@portatil";

    #[test]
    fn generar_y_listar_claves_sin_exponer_la_privada() {
        let dir = tempfile::tempdir().unwrap();
        assert!(list_keys(&dir.path().join("no-existe")).unwrap().keys.is_empty());
        let key = generate(dir.path(), " trabajo ", "yo@equipo", "", "ed25519", 256).unwrap();
        assert_eq!(key.name, "trabajo");
        assert_eq!(key.algorithm, "ssh-ed25519");
        assert_eq!(key.encrypted, Some(false));
        assert!(key.has_private && key.public_line.starts_with("ssh-ed25519 "));
        let cifrada = generate(dir.path(), "cifrada", "", "frase", "ecdsa", 384).unwrap();
        assert_eq!(cifrada.algorithm, "ecdsa-sha2-nistp384");
        assert_eq!(cifrada.encrypted, Some(true));
        assert_eq!(generate(dir.path(), "trabajo", "", "", "ed25519", 256).unwrap_err(), "key_exists");
        assert_eq!(generate(dir.path(), "otra", "", "", "dsa", 1024).unwrap_err(), "key_invalid_algorithm");
        assert_eq!(generate(dir.path(), "otra", "", "", "rsa", 1024).unwrap_err(), "key_invalid_size");
        assert_eq!(generate(dir.path(), "../fuera", "", "", "ed25519", 256).unwrap_err(), "key_invalid_name");
        let listed = list_keys(dir.path()).unwrap();
        assert_eq!(listed.keys.iter().map(|k| k.name.as_str()).collect::<Vec<_>>(), ["cifrada", "trabajo"]);
    }

    #[test]
    fn borrar_un_servidor_conocido_exige_la_misma_huella() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        assert!(list_known(&path).unwrap().entries.is_empty());
        std::fs::write(&path, format!("# comentario\nservidor.lan {}\nesto no se entiende\n[otro]:2222 {}\n", &ED[..ED.rfind(' ').unwrap()], &ED[..ED.rfind(' ').unwrap()])).unwrap();
        let listed = list_known(&path).unwrap();
        assert_eq!(listed.entries.len(), 2);
        assert_eq!(listed.warnings, 1);
        let first = &listed.entries[0];
        assert_eq!(first.hosts, ["servidor.lan"]);
        assert_eq!(remove_known(&path, first.line, "SHA256:otra").unwrap_err(), "known_hosts_changed");
        let after = remove_known(&path, first.line, &first.fingerprint).unwrap();
        assert_eq!(after.entries.len(), 1);
        assert_eq!(after.entries[0].hosts, ["[otro]:2222"]);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("# comentario") && text.contains("esto no se entiende"));
    }
}
