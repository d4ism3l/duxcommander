//! Respaldo cifrado de toda la configuración y las conexiones. El fichero es un `age` cifrado a la clave
//! pública SSH del usuario (`ssh-ed25519` o `ssh-rsa`) y solo se abre con su clave privada; también con
//! `age -d -i <clave>`. Restaurar descifra, valida cada fichero con su propio cargador y solo entonces
//! escribe todo, dejando una copia `.bak` de lo que reemplaza.

use std::fs;
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::{SystemTime, UNIX_EPOCH};

use age::secrecy::SecretString;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use dux_extras::organize::RuleSet;
use dux_extras::recent::Recents;
use dux_extras::shelf::Shelf;
use dux_extras::LoadOutcome;
use dux_extras::tags::TagStore;
use dux_ssh::catalog::Catalog;

use crate::settings::Settings;

const FORMAT: &str = "duxcommander-backup";
const VERSION: u32 = 1;
const MAX_BACKUP_BYTES: u64 = 32 * 1024 * 1024;
const MAX_ITEM_BYTES: u64 = 8 * 1024 * 1024;

/// Carpeta de la que sale cada fichero respaldado.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Place {
    Config,
    Data,
}

/// Todo lo que se respalda: configuración, catálogos de conexiones, etiquetas, bandeja, recientes y reglas.
const ITEMS: [(&str, Place); 7] = [
    ("settings.toml", Place::Config),
    ("ssh-connections.toml", Place::Data),
    ("ftp-connections.toml", Place::Data),
    ("tags.json", Place::Data),
    ("shelf.json", Place::Data),
    ("recent.json", Place::Data),
    ("organize.json", Place::Data),
];

/// Carpetas de configuración y de datos de la aplicación.
pub struct Dirs {
    pub config: PathBuf,
    pub data: PathBuf,
}

impl Dirs {
    fn path_of(&self, name: &str) -> Option<PathBuf> {
        ITEMS.iter().find(|(n, _)| *n == name).map(|(n, place)| match place {
            Place::Config => self.config.join(n),
            Place::Data => self.data.join(n),
        })
    }
}

#[derive(Serialize, Deserialize)]
struct Payload {
    format: String,
    version: u32,
    app_version: String,
    created: i64,
    files: Vec<Item>,
}

#[derive(Serialize, Deserialize)]
struct Item {
    name: String,
    sha256: String,
    content: String,
}

/// Lo que lleva un respaldo, para enseñarlo antes de restaurar y al terminar.
#[derive(Debug, Serialize, Default, PartialEq)]
pub struct Summary {
    pub path: String,
    pub created: i64,
    pub app_version: String,
    pub files: Vec<String>,
    pub ssh: usize,
    pub ftp: usize,
    pub favorites: usize,
    pub key: String,
}

/// Contraseña de la clave privada para `age`, si la clave está cifrada.
#[derive(Clone)]
struct Passphrase(Option<String>);

impl age::Callbacks for Passphrase {
    fn display_message(&self, _message: &str) {}

    fn confirm(&self, _message: &str, _yes: &str, _no: Option<&str>) -> Option<bool> {
        None
    }

    fn request_public_string(&self, _description: &str) -> Option<String> {
        None
    }

    fn request_passphrase(&self, _description: &str) -> Option<SecretString> {
        self.0.clone().map(SecretString::from)
    }
}

fn now_secs() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn io_code(e: &std::io::Error) -> String {
    crate::attrs::code(e)
}

fn sha256_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// La clave privada con la que se cifra: la del ajuste (admite `~/`) o, si está vacío, `~/.ssh/id_ed25519`
/// o `~/.ssh/id_rsa`, la primera que tenga su `.pub`.
pub fn resolve_key(setting: &str, home: &Path) -> Result<PathBuf, String> {
    let setting = setting.trim();
    if !setting.is_empty() {
        return Ok(match setting.strip_prefix("~/") {
            Some(rest) => home.join(rest),
            None => PathBuf::from(setting),
        });
    }
    ["id_ed25519", "id_rsa"]
        .iter()
        .map(|name| home.join(".ssh").join(name))
        .find(|path| public_path(path).is_file())
        .ok_or_else(|| "backup_no_key".to_owned())
}

fn public_path(key: &Path) -> PathBuf {
    let mut name = key.as_os_str().to_owned();
    name.push(".pub");
    PathBuf::from(name)
}

#[allow(deprecated)]
fn recipient(key: &Path) -> Result<age::ssh::Recipient, String> {
    let text = fs::read_to_string(public_path(key)).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => "backup_no_public_key".to_owned(),
        _ => io_code(&e),
    })?;
    let line = text.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('#')).ok_or("backup_key_invalid")?;
    age::ssh::Recipient::from_str(line).map_err(|e| match e {
        age::ssh::ParseRecipientKeyError::Invalid(_) => "backup_key_invalid".to_owned(),
        _ => "backup_key_unsupported".to_owned(),
    })
}

fn read_item(path: &Path) -> Result<Option<String>, String> {
    match fs::metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io_code(&e)),
        Ok(meta) if meta.len() > MAX_ITEM_BYTES => return Err("backup_too_large".to_owned()),
        Ok(_) => {}
    }
    fs::read_to_string(path).map(Some).map_err(|e| io_code(&e))
}

/// Escribe `bytes` en `path` pasando por un temporal de la misma carpeta; privado en Unix.
fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut tmp_name = path.as_os_str().to_owned();
    tmp_name.push(".tmp");
    let tmp = PathBuf::from(tmp_name);
    let result = (|| {
        let mut file = fs::File::create(&tmp)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result.map_err(|e| io_code(&e))
}

/// Cifra en `dest` todos los ficheros de configuración y conexiones que existan. Si `dest` ya existe
/// solo se reemplaza con `overwrite`.
pub fn export(dirs: &Dirs, key: &Path, dest: &Path, overwrite: bool) -> Result<Summary, String> {
    let recipient = recipient(key)?;
    if dest.exists() && !overwrite {
        return Err("backup_exists".to_owned());
    }
    let mut files = Vec::new();
    for (name, _) in ITEMS {
        let Some(path) = dirs.path_of(name) else { continue };
        if let Some(content) = read_item(&path)? {
            files.push(Item { name: name.to_owned(), sha256: sha256_hex(&content), content });
        }
    }
    let payload = Payload { format: FORMAT.to_owned(), version: VERSION, app_version: env!("CARGO_PKG_VERSION").to_owned(), created: now_secs(), files };
    let plain = zeroize::Zeroizing::new(serde_json::to_vec(&payload).map_err(|_| "backup_failed")?);
    #[allow(deprecated)]
    let encryptor = age::Encryptor::with_recipients(std::iter::once(&recipient as &dyn age::Recipient)).map_err(|_| "backup_failed")?;
    let mut sealed = Vec::new();
    let mut writer = encryptor.wrap_output(&mut sealed).map_err(|e| io_code(&e))?;
    writer.write_all(&plain).map_err(|e| io_code(&e))?;
    writer.finish().map_err(|e| io_code(&e))?;
    write_private(dest, &sealed)?;
    let mut summary = summarize(&payload)?;
    summary.path = dest.to_string_lossy().into_owned();
    summary.key = key.to_string_lossy().into_owned();
    Ok(summary)
}

fn decrypt(path: &Path, key: &Path, passphrase: Option<String>) -> Result<Payload, String> {
    let meta = fs::metadata(path).map_err(|e| io_code(&e))?;
    if meta.len() > MAX_BACKUP_BYTES {
        return Err("backup_too_large".to_owned());
    }
    let sealed = fs::read(path).map_err(|e| io_code(&e))?;
    let key_file = fs::File::open(key).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => "backup_no_private_key".to_owned(),
        _ => io_code(&e),
    })?;
    let identity = age::ssh::Identity::from_buffer(BufReader::new(key_file), Some(key.to_string_lossy().into_owned()))
        .map_err(|_| "backup_key_invalid")?;
    match &identity {
        age::ssh::Identity::Unsupported(_) => return Err("backup_key_unsupported".to_owned()),
        age::ssh::Identity::Encrypted(_) if passphrase.as_deref().is_none_or(str::is_empty) => {
            return Err("backup_passphrase_required".to_owned());
        }
        _ => {}
    }
    let identity = identity.with_callbacks(Passphrase(passphrase));
    let decryptor = age::Decryptor::new(&sealed[..]).map_err(|_| "backup_not_backup")?;
    let reader = decryptor.decrypt(std::iter::once(&identity as &dyn age::Identity)).map_err(|e| match e {
        age::DecryptError::NoMatchingKeys => "backup_wrong_key".to_owned(),
        age::DecryptError::KeyDecryptionFailed => "backup_bad_passphrase".to_owned(),
        _ => "backup_corrupt".to_owned(),
    })?;
    let mut plain = zeroize::Zeroizing::new(Vec::new());
    reader.take(MAX_BACKUP_BYTES + 1).read_to_end(&mut plain).map_err(|_| "backup_corrupt")?;
    if plain.len() as u64 > MAX_BACKUP_BYTES {
        return Err("backup_too_large".to_owned());
    }
    let payload: Payload = serde_json::from_slice(&plain).map_err(|_| "backup_corrupt")?;
    if payload.format != FORMAT {
        return Err("backup_not_backup".to_owned());
    }
    if payload.version > VERSION {
        return Err("backup_too_new".to_owned());
    }
    Ok(payload)
}

/// Carpeta temporal para probar los ficheros con sus cargadores; se borra al soltarse.
struct Staging(PathBuf);

impl Staging {
    fn new(parent: &Path) -> Result<Self, String> {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
        let dir = parent.join(format!(".backup-check-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&dir).map_err(|e| io_code(&e))?;
        Ok(Self(dir))
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn loaded(outcome: LoadOutcome) -> bool {
    matches!(outcome, LoadOutcome::Loaded { .. })
}

/// Comprueba un fichero del respaldo con el mismo cargador que usa la aplicación.
fn validate(item: &Item, staging: &Path, summary: &mut Summary) -> Result<(), String> {
    let invalid = || format!("backup_invalid:{}", item.name);
    if sha256_hex(&item.content) != item.sha256 {
        return Err(format!("backup_checksum:{}", item.name));
    }
    if item.content.len() as u64 > MAX_ITEM_BYTES {
        return Err("backup_too_large".to_owned());
    }
    let staged = || -> Result<PathBuf, String> {
        let path = staging.join(&item.name);
        fs::write(&path, &item.content).map_err(|e| io_code(&e))?;
        Ok(path)
    };
    let ok = match item.name.as_str() {
        "settings.toml" => match toml::from_str::<Settings>(&item.content) {
            Ok(settings) => {
                summary.favorites = settings.favorites.len();
                true
            }
            Err(_) => false,
        },
        "ssh-connections.toml" => match Catalog::from_toml(&item.content) {
            Ok(report) if report.rejected.is_empty() => {
                summary.ssh = report.catalog.connections().len();
                true
            }
            _ => false,
        },
        "ftp-connections.toml" => match dux_ftp::ProfileStore::from_toml(&item.content) {
            Ok(store) => {
                summary.ftp = store.profiles().len();
                true
            }
            Err(_) => false,
        },
        "tags.json" => loaded(TagStore::load(&staged()?).1),
        "shelf.json" => loaded(Shelf::load(&staged()?).1),
        "recent.json" => loaded(Recents::load(&staged()?, crate::extras::RECENT_CAPACITY, crate::extras::RECENT_HALF_LIFE, now_secs()).1),
        "organize.json" => loaded(RuleSet::load(&staged()?).1),
        _ => return Err(format!("backup_unknown_file:{}", item.name)),
    };
    if ok { Ok(()) } else { Err(invalid()) }
}

fn summarize(payload: &Payload) -> Result<Summary, String> {
    let mut summary = Summary { created: payload.created, app_version: payload.app_version.clone(), ..Summary::default() };
    let tmp = std::env::temp_dir();
    let staging = Staging::new(&tmp)?;
    check_all(payload, &staging.0, &mut summary)?;
    Ok(summary)
}

fn check_all(payload: &Payload, staging: &Path, summary: &mut Summary) -> Result<(), String> {
    let mut seen = std::collections::HashSet::new();
    for item in &payload.files {
        if !seen.insert(item.name.as_str()) {
            return Err(format!("backup_duplicate:{}", item.name));
        }
        validate(item, staging, summary)?;
        summary.files.push(item.name.clone());
    }
    Ok(())
}

/// Descifra y valida un respaldo sin tocar nada: devuelve qué contiene.
pub fn inspect(dirs: &Dirs, path: &Path, key: &Path, passphrase: Option<String>) -> Result<Summary, String> {
    let payload = decrypt(path, key, passphrase)?;
    let mut summary = Summary { created: payload.created, app_version: payload.app_version.clone(), ..Summary::default() };
    fs::create_dir_all(&dirs.data).map_err(|e| io_code(&e))?;
    let staging = Staging::new(&dirs.data)?;
    check_all(&payload, &staging.0, &mut summary)?;
    summary.path = path.to_string_lossy().into_owned();
    summary.key = key.to_string_lossy().into_owned();
    Ok(summary)
}

/// Restaura un respaldo: lo descifra, valida todos sus ficheros y, si todo es correcto, los escribe en su
/// sitio (cada uno con una copia `.bak` del que reemplaza). Si algo falla antes de reemplazar, no cambia nada.
pub fn restore(dirs: &Dirs, path: &Path, key: &Path, passphrase: Option<String>) -> Result<Summary, String> {
    let payload = decrypt(path, key, passphrase)?;
    let mut summary = Summary { created: payload.created, app_version: payload.app_version.clone(), ..Summary::default() };
    fs::create_dir_all(&dirs.data).map_err(|e| io_code(&e))?;
    {
        let staging = Staging::new(&dirs.data)?;
        check_all(&payload, &staging.0, &mut summary)?;
    }
    let mut prepared: Vec<(PathBuf, PathBuf)> = Vec::new();
    let cleanup = |prepared: &[(PathBuf, PathBuf)]| prepared.iter().for_each(|(tmp, _)| drop(fs::remove_file(tmp)));
    for item in &payload.files {
        let dest = dirs.path_of(&item.name).ok_or_else(|| format!("backup_unknown_file:{}", item.name))?;
        let mut tmp_name = dest.as_os_str().to_owned();
        tmp_name.push(".restore-tmp");
        let tmp = PathBuf::from(tmp_name);
        let written = (|| {
            if let Some(dir) = dest.parent() {
                fs::create_dir_all(dir)?;
            }
            let mut file = fs::File::create(&tmp)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                file.set_permissions(fs::Permissions::from_mode(0o600))?;
            }
            file.write_all(item.content.as_bytes())?;
            file.sync_all()
        })();
        if let Err(e) = written {
            let _ = fs::remove_file(&tmp);
            cleanup(&prepared);
            return Err(io_code(&e));
        }
        prepared.push((tmp, dest));
    }
    for (_, dest) in &prepared {
        if dest.exists() {
            let mut bak = dest.as_os_str().to_owned();
            bak.push(".bak");
            if let Err(e) = fs::copy(dest, PathBuf::from(bak)) {
                cleanup(&prepared);
                return Err(io_code(&e));
            }
        }
    }
    for (tmp, dest) in &prepared {
        fs::rename(tmp, dest).map_err(|e| io_code(&e))?;
    }
    summary.path = path.to_string_lossy().into_owned();
    summary.key = key.to_string_lossy().into_owned();
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Favorite;

    fn setup(tmp: &Path) -> Dirs {
        let dirs = Dirs { config: tmp.join("config"), data: tmp.join("state") };
        fs::create_dir_all(&dirs.config).unwrap();
        fs::create_dir_all(&dirs.data).unwrap();
        let mut settings = Settings::default();
        settings.favorites.push(Favorite { name: "obra".into(), path: "/srv/obra".into() });
        crate::settings::save(&dirs.config.join("settings.toml"), &settings).unwrap();
        let mut catalog = Catalog::new();
        catalog.add(dux_ssh::catalog::Connection::new("web", "web.example", "deploy").unwrap()).unwrap();
        catalog.add(dux_ssh::catalog::Connection::new("db", "db.example", "root").unwrap()).unwrap();
        catalog.save(&dirs.data.join("ssh-connections.toml")).unwrap();
        let mut tags = TagStore::with_default_tags();
        tags.assign(&[tmp.join("a.txt")], tags.defs()[0].id).unwrap();
        tags.save(&dirs.data.join("tags.json")).unwrap();
        dirs
    }

    fn key(dir: &Path, name: &str, passphrase: &str, algorithm: &str, bits: u16) -> PathBuf {
        crate::sshkeys::generate(dir, name, "prueba", passphrase, algorithm, bits).unwrap();
        dir.join(name)
    }

    #[test]
    fn exportar_y_restaurar_devuelve_todo_y_deja_copias() {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = setup(tmp.path());
        let keys = tmp.path().join("keys");
        fs::create_dir_all(&keys).unwrap();
        let key = key(&keys, "id_ed25519", "", "ed25519", 256);
        let file = tmp.path().join("copia.duxbackup");

        let out = export(&dirs, &key, &file, false).unwrap();
        assert_eq!(out.files, vec!["settings.toml", "ssh-connections.toml", "tags.json"]);
        assert_eq!((out.ssh, out.ftp, out.favorites), (2, 0, 1));
        assert!(!fs::read(&file).unwrap().windows(11).any(|w| w == b"web.example"));
        assert_eq!(export(&dirs, &key, &file, false).unwrap_err(), "backup_exists");
        export(&dirs, &key, &file, true).unwrap();

        let original_settings = fs::read_to_string(dirs.config.join("settings.toml")).unwrap();
        let original_ssh = fs::read_to_string(dirs.data.join("ssh-connections.toml")).unwrap();
        fs::write(dirs.config.join("settings.toml"), "roto = [").unwrap();
        fs::remove_file(dirs.data.join("ssh-connections.toml")).unwrap();

        let seen = inspect(&dirs, &file, &key, None).unwrap();
        assert_eq!(seen.ssh, 2);
        assert_eq!(fs::read_to_string(dirs.config.join("settings.toml")).unwrap(), "roto = [");

        let done = restore(&dirs, &file, &key, None).unwrap();
        assert_eq!(done.files.len(), 3);
        assert_eq!(fs::read_to_string(dirs.config.join("settings.toml")).unwrap(), original_settings);
        assert_eq!(fs::read_to_string(dirs.data.join("ssh-connections.toml")).unwrap(), original_ssh);
        assert_eq!(fs::read_to_string(dirs.config.join("settings.toml.bak")).unwrap(), "roto = [");
        assert!(!dirs.data.join("ssh-connections.toml.bak").exists());
        let leftovers: Vec<_> = fs::read_dir(&dirs.data).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.contains("tmp") || n.starts_with(".backup")).collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    #[test]
    fn rechaza_otra_clave_otro_fichero_y_contenido_alterado() {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = setup(tmp.path());
        let keys = tmp.path().join("keys");
        fs::create_dir_all(&keys).unwrap();
        let mine = key(&keys, "mia", "", "rsa", 2048);
        let other = key(&keys, "otra", "", "ed25519", 256);
        let file = tmp.path().join("copia.duxbackup");
        export(&dirs, &mine, &file, false).unwrap();

        assert_eq!(restore(&dirs, &file, &other, None).unwrap_err(), "backup_wrong_key");
        let plain = tmp.path().join("plano.txt");
        fs::write(&plain, "no soy un respaldo").unwrap();
        assert_eq!(inspect(&dirs, &plain, &mine, None).unwrap_err(), "backup_not_backup");
        let mut bytes = fs::read(&file).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 0xff;
        fs::write(&file, bytes).unwrap();
        assert_eq!(inspect(&dirs, &file, &mine, None).unwrap_err(), "backup_corrupt");

        let ecdsa = key(&keys, "ecdsa", "", "ecdsa", 256);
        assert_eq!(export(&dirs, &ecdsa, &file, true).unwrap_err(), "backup_key_unsupported");
    }

    #[test]
    fn clave_con_frase_y_ficheros_invalidos_no_tocan_nada() {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = setup(tmp.path());
        let keys = tmp.path().join("keys");
        fs::create_dir_all(&keys).unwrap();
        let key = key(&keys, "id_ed25519", "secreta", "ed25519", 256);
        let file = tmp.path().join("copia.duxbackup");
        export(&dirs, &key, &file, false).unwrap();
        assert_eq!(inspect(&dirs, &file, &key, None).unwrap_err(), "backup_passphrase_required");
        assert_eq!(inspect(&dirs, &file, &key, Some("mala".into())).unwrap_err(), "backup_bad_passphrase");
        assert_eq!(inspect(&dirs, &file, &key, Some("secreta".into())).unwrap().ssh, 2);

        let mut payload = decrypt(&file, &key, Some("secreta".into())).unwrap();
        payload.files[1].content.push_str("\n[[connections]]\nname = 1\n");
        let staging = Staging::new(&dirs.data).unwrap();
        let mut summary = Summary::default();
        assert_eq!(check_all(&payload, &staging.0, &mut summary).unwrap_err(), "backup_checksum:ssh-connections.toml");
        payload.files[1].sha256 = sha256_hex(&payload.files[1].content);
        assert_eq!(check_all(&payload, &staging.0, &mut Summary::default()).unwrap_err(), "backup_invalid:ssh-connections.toml");
    }

    #[test]
    fn la_clave_se_busca_en_el_ajuste_o_en_las_habituales() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        assert_eq!(resolve_key("", home).unwrap_err(), "backup_no_key");
        fs::create_dir_all(home.join(".ssh")).unwrap();
        fs::write(home.join(".ssh/id_rsa.pub"), "x").unwrap();
        assert_eq!(resolve_key("", home).unwrap(), home.join(".ssh/id_rsa"));
        fs::write(home.join(".ssh/id_ed25519.pub"), "x").unwrap();
        assert_eq!(resolve_key("  ", home).unwrap(), home.join(".ssh/id_ed25519"));
        assert_eq!(resolve_key("~/claves/trabajo", home).unwrap(), home.join("claves/trabajo"));
        assert_eq!(resolve_key("/opt/k", home).unwrap(), PathBuf::from("/opt/k"));
    }
}
