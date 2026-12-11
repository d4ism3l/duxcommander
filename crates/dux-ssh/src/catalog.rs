//! Catálogo de conexiones: lo que hace falta para conectar, sin ningún secreto.
//!
//! De una contraseña o una frase de paso solo se guarda que se usa; su valor vive en
//! `secrets::SecretStore`. El fichero es TOML y se trata como entrada no confiable: al cargar se
//! valida y normaliza campo a campo, lo que no vale se descarta y se informa en `LoadReport`, y
//! ningún contenido puede provocar un pánico. Se guarda en un temporal y se renombra.
//!
//! # Importación de `~/.ssh/config`
//! `import_ssh_config` lee el fichero sin modificarlo. Los `Host` conectables son los alias sin
//! comodines (`*`, `?`) ni negación (`!`). Las opciones efectivas de cada alias las resuelve
//! `russh-config`, que entiende: `HostName`, `User`, `Port`, `IdentityFile` (se usa la primera) y
//! `ProxyJump` (un solo salto). También lee, pero aquí se ignoran a propósito, `ProxyCommand`
//! (no se ejecutan programas: se avisa), `UserKnownHostsFile`, `AddKeysToAgent` y
//! `StrictHostKeyChecking` (la verificación de host nunca se desactiva). Todo lo demás
//! (`Include`, bloques `Match`, `ServerAliveInterval`, `Compression`, `IdentitiesOnly`,
//! `CertificateFile`, los símbolos `%h`/`%p`...) no se interpreta; las claves no entendidas
//! se devuelven en `SshConfigImport::ignored_keys`.

use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::fsutil;

pub const CATALOG_VERSION: u32 = 1;
pub const MAX_CONNECTIONS: usize = 10_000;
pub const MAX_KEEPALIVE_SECS: u32 = 3_600;
/// Saltos encadenados que se admiten al resolver un `ProxyJump`.
pub const MAX_JUMPS: usize = 4;

const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_NAME: usize = 200;
const MAX_HOST: usize = 253;
const MAX_USER: usize = 128;
const MAX_PATH: usize = 4096;
const MAX_TAGS: usize = 32;
const MAX_TAG: usize = 64;
const MAX_ID: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CatalogError {
    #[error("catalog_io:{0}")]
    Io(String),
    #[error("catalog_too_large")]
    TooLarge,
    /// El fichero no es TOML válido o no tiene la forma de un catálogo.
    #[error("catalog_corrupt")]
    Corrupt,
    #[error("catalog_invalid:{0}")]
    Invalid(&'static str),
    #[error("catalog_not_found")]
    NotFound,
    #[error("catalog_duplicate_id")]
    DuplicateId,
    #[error("catalog_jump_not_found")]
    JumpNotFound,
    #[error("catalog_jump_cycle")]
    JumpCycle,
}

impl CatalogError {
    pub fn code(&self) -> String {
        self.to_string()
    }
}

impl From<std::io::Error> for CatalogError {
    fn from(e: std::io::Error) -> Self {
        CatalogError::Io(e.kind().to_string())
    }
}

/// Cómo se autentica una conexión. De los secretos solo consta que se usan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "method", rename_all = "snake_case")]
pub enum AuthMethod {
    /// Las claves que tenga cargadas el agente SSH.
    Agent,
    /// Un fichero de clave privada; si está cifrado, la frase de paso se pide o se lee del almacén.
    KeyFile { path: PathBuf },
    Password,
    KeyboardInteractive,
}

/// Salto por bastión (`ProxyJump`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Jump {
    /// Id de otra conexión del catálogo.
    Connection(String),
    /// `usuario@host:puerto` (usuario y puerto opcionales).
    Address(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ConnectionOptions {
    /// Segundos entre mensajes de mantenimiento; 0 los desactiva.
    pub keepalive_secs: u32,
    pub compression: bool,
    /// Ofrecer el agente SSH local a los shells de esta conexión. `None`: el usuario no lo ha
    /// decidido y manda el `ForwardAgent` de `~/.ssh/config` para ese servidor.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub forward_agent: Option<bool>,
}

impl Default for ConnectionOptions {
    fn default() -> Self {
        ConnectionOptions { keepalive_secs: 30, compression: false, forward_agent: None }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Connection {
    /// Identificador estable: no cambia al renombrar y es la clave de los secretos.
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub auth: AuthMethod,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jump: Option<Jump>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub initial_dir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    pub options: ConnectionOptions,
}

impl Connection {
    /// Conexión nueva con id aleatorio, puerto 22 y autenticación por agente.
    pub fn new(name: &str, host: &str, user: &str) -> Result<Self, CatalogError> {
        normalize(Connection {
            id: new_id()?,
            name: name.to_string(),
            host: host.to_string(),
            port: 22,
            user: user.to_string(),
            auth: AuthMethod::Agent,
            jump: None,
            initial_dir: None,
            group: None,
            tags: Vec::new(),
            options: ConnectionOptions::default(),
        })
    }
}

/// Dirección de un salto escrita como `usuario@host:puerto`, ya validada.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JumpAddress {
    pub user: Option<String>,
    pub host: String,
    pub port: u16,
}

/// Una conexión con su cadena de saltos resuelta, lista para `client::Target::from_resolved`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub connection: Connection,
    /// Saltos en el orden en que se atraviesan (el primero es al que se conecta por TCP).
    pub jumps: Vec<ResolvedJump>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedJump {
    Connection(Box<Connection>),
    Address(JumpAddress),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rejected {
    /// Posición dentro de `connections` en el fichero.
    pub index: usize,
    pub id: Option<String>,
    pub code: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadReport {
    pub catalog: Catalog,
    /// Entradas descartadas por no ser válidas. Guardar el catálogo las elimina del fichero.
    pub rejected: Vec<Rejected>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct Catalog {
    version: u32,
    connections: Vec<Connection>,
}

impl Catalog {
    pub fn new() -> Self {
        Catalog { version: CATALOG_VERSION, connections: Vec::new() }
    }

    pub fn connections(&self) -> &[Connection] {
        &self.connections
    }

    pub fn get(&self, id: &str) -> Option<&Connection> {
        self.connections.iter().find(|c| c.id == id)
    }

    /// Añade una conexión ya validada; falla si el id está repetido.
    pub fn add(&mut self, connection: Connection) -> Result<(), CatalogError> {
        let connection = normalize(connection)?;
        if self.get(&connection.id).is_some() {
            return Err(CatalogError::DuplicateId);
        }
        if self.connections.len() >= MAX_CONNECTIONS {
            return Err(CatalogError::Invalid("too_many_connections"));
        }
        self.connections.push(connection);
        Ok(())
    }

    /// Sustituye la conexión con el mismo id.
    pub fn update(&mut self, connection: Connection) -> Result<(), CatalogError> {
        let connection = normalize(connection)?;
        let slot = self.connections.iter_mut().find(|c| c.id == connection.id).ok_or(CatalogError::NotFound)?;
        *slot = connection;
        Ok(())
    }

    pub fn remove(&mut self, id: &str) -> Result<Connection, CatalogError> {
        let index = self.connections.iter().position(|c| c.id == id).ok_or(CatalogError::NotFound)?;
        Ok(self.connections.remove(index))
    }

    /// Resuelve la cadena de saltos de una conexión, detectando ciclos y saltos inexistentes.
    pub fn resolve(&self, id: &str) -> Result<Resolved, CatalogError> {
        let connection = self.get(id).ok_or(CatalogError::NotFound)?.clone();
        let mut chain = Vec::new();
        let mut seen: HashSet<String> = HashSet::from([connection.id.clone()]);
        let mut next = connection.jump.clone();
        while let Some(jump) = next.take() {
            if chain.len() >= MAX_JUMPS {
                return Err(CatalogError::Invalid("too_many_jumps"));
            }
            match jump {
                Jump::Address(text) => chain.push(ResolvedJump::Address(parse_jump_address(&text)?)),
                Jump::Connection(jump_id) => {
                    if !seen.insert(jump_id.clone()) {
                        return Err(CatalogError::JumpCycle);
                    }
                    let hop = self.get(&jump_id).ok_or(CatalogError::JumpNotFound)?.clone();
                    next = hop.jump.clone();
                    chain.push(ResolvedJump::Connection(Box::new(hop)));
                }
            }
        }
        chain.reverse();
        Ok(Resolved { connection, jumps: chain })
    }

    pub fn to_toml(&self) -> Result<String, CatalogError> {
        let clean = Catalog { version: CATALOG_VERSION, connections: self.connections.clone() };
        toml::to_string_pretty(&clean).map_err(|_| CatalogError::Corrupt)
    }

    /// Interpreta un catálogo en TOML. Solo falla si el texto no es TOML o no es un catálogo;
    /// las conexiones inválidas se descartan una a una y quedan en `LoadReport::rejected`.
    pub fn from_toml(text: &str) -> Result<LoadReport, CatalogError> {
        if text.len() as u64 > MAX_FILE_BYTES {
            return Err(CatalogError::TooLarge);
        }
        let root: toml::Table = text.parse().map_err(|_| CatalogError::Corrupt)?;
        let items = match root.get("connections") {
            None => &Vec::new(),
            Some(toml::Value::Array(items)) => items,
            Some(_) => return Err(CatalogError::Corrupt),
        };
        if items.len() > MAX_CONNECTIONS {
            return Err(CatalogError::TooLarge);
        }

        let mut catalog = Catalog::new();
        let mut rejected = Vec::new();
        for (index, item) in items.iter().enumerate() {
            let id = item.get("id").and_then(toml::Value::as_str).filter(|s| s.len() <= MAX_ID).map(str::to_string);
            let outcome = read_connection(item).and_then(|c| catalog.add(c));
            if let Err(error) = outcome {
                rejected.push(Rejected { index, id, code: error.code() });
            }
        }
        Ok(LoadReport { catalog, rejected })
    }

    /// Carga el catálogo de `path`. Un fichero inexistente es un catálogo vacío.
    pub fn load(path: &Path) -> Result<LoadReport, CatalogError> {
        let bytes = match fsutil::read_capped(path, MAX_FILE_BYTES) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(LoadReport { catalog: Catalog::new(), rejected: Vec::new() });
            }
            Err(e) if e.kind() == std::io::ErrorKind::InvalidData => return Err(CatalogError::TooLarge),
            Err(e) => return Err(e.into()),
        };
        let text = String::from_utf8(bytes).map_err(|_| CatalogError::Corrupt)?;
        Self::from_toml(&text)
    }

    /// Guarda el catálogo de forma atómica (temporal + renombrado), privado en Unix.
    pub fn save(&self, path: &Path) -> Result<(), CatalogError> {
        let text = self.to_toml()?;
        if let Some(dir) = path.parent() {
            fsutil::ensure_private_dir(dir)?;
        }
        Ok(fsutil::atomic_write(path, text.as_bytes(), Some(0o600))?)
    }
}

fn new_id() -> Result<String, CatalogError> {
    Ok(fsutil::random_hex(8)?)
}

fn has_control(text: &str) -> bool {
    text.chars().any(char::is_control)
}

/// Valida un nombre de host o dirección IP: sin espacios ni caracteres de control, sin `-`
/// inicial (no puede confundirse con una opción) y sin separadores de usuario o de ruta.
pub fn validate_host(host: &str) -> Result<String, CatalogError> {
    let host = host.trim();
    let host = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(host);
    if host.is_empty() {
        return Err(CatalogError::Invalid("host_empty"));
    }
    if host.len() > MAX_HOST {
        return Err(CatalogError::Invalid("host_too_long"));
    }
    if host.starts_with('-') {
        return Err(CatalogError::Invalid("host_leading_dash"));
    }
    let allowed = |c: char| c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | ':' | '%');
    if !host.chars().all(allowed) {
        return Err(CatalogError::Invalid("host_chars"));
    }
    Ok(host.to_string())
}

/// Valida un nombre de usuario: sin espacios ni caracteres de control y sin `-` inicial.
pub fn validate_user(user: &str) -> Result<String, CatalogError> {
    let user = user.trim();
    if user.is_empty() {
        return Err(CatalogError::Invalid("user_empty"));
    }
    if user.len() > MAX_USER {
        return Err(CatalogError::Invalid("user_too_long"));
    }
    if user.starts_with('-') {
        return Err(CatalogError::Invalid("user_leading_dash"));
    }
    if user.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(CatalogError::Invalid("user_chars"));
    }
    Ok(user.to_string())
}

fn validate_id(id: &str) -> Result<(), CatalogError> {
    let valid = !id.is_empty() && id.len() <= MAX_ID && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if valid { Ok(()) } else { Err(CatalogError::Invalid("id")) }
}

/// Interpreta `usuario@host:puerto`, `host`, `host:puerto` o `[ipv6]:puerto`.
pub fn parse_jump_address(text: &str) -> Result<JumpAddress, CatalogError> {
    let text = text.trim();
    let (user, rest) = match text.rsplit_once('@') {
        Some((user, rest)) => (Some(validate_user(user)?), rest),
        None => (None, text),
    };
    let (host, port) = if let Some(inner) = rest.strip_prefix('[') {
        let (host, tail) = inner.split_once(']').ok_or(CatalogError::Invalid("jump_address"))?;
        match tail.strip_prefix(':') {
            Some(port) => (host, Some(port)),
            None if tail.is_empty() => (host, None),
            None => return Err(CatalogError::Invalid("jump_address")),
        }
    } else {
        match rest.rsplit_once(':') {
            Some((host, port)) if !host.contains(':') => (host, Some(port)),
            _ => (rest, None),
        }
    };
    let port = match port {
        None => 22,
        Some(text) => text.parse::<u16>().ok().filter(|p| *p != 0).ok_or(CatalogError::Invalid("port"))?,
    };
    Ok(JumpAddress { user, host: validate_host(host)?, port })
}

/// Valida y normaliza una conexión; es el único camino por el que entra una al catálogo.
pub fn normalize(mut c: Connection) -> Result<Connection, CatalogError> {
    validate_id(&c.id)?;
    c.host = validate_host(&c.host)?;
    c.user = validate_user(&c.user)?;
    if c.port == 0 {
        return Err(CatalogError::Invalid("port"));
    }
    c.name = c.name.trim().to_string();
    if c.name.is_empty() {
        c.name = c.host.clone();
    }
    if c.name.len() > MAX_NAME || has_control(&c.name) {
        return Err(CatalogError::Invalid("name"));
    }
    if let AuthMethod::KeyFile { path } = &c.auth {
        let text = path.to_string_lossy();
        if text.is_empty() || text.len() > MAX_PATH || has_control(&text) {
            return Err(CatalogError::Invalid("key_path"));
        }
    }
    c.jump = match c.jump.take() {
        None => None,
        Some(Jump::Connection(id)) => {
            validate_id(&id).map_err(|_| CatalogError::Invalid("jump"))?;
            if id == c.id {
                return Err(CatalogError::JumpCycle);
            }
            Some(Jump::Connection(id))
        }
        Some(Jump::Address(text)) => {
            let address = parse_jump_address(&text)?;
            let host = if address.host.contains(':') { format!("[{}]", address.host) } else { address.host };
            let user = address.user.map(|u| format!("{u}@")).unwrap_or_default();
            Some(Jump::Address(format!("{user}{host}:{}", address.port)))
        }
    };
    c.initial_dir = match c.initial_dir.take().map(|d| d.trim().to_string()).filter(|d| !d.is_empty()) {
        Some(dir) if dir.len() > MAX_PATH || has_control(&dir) => return Err(CatalogError::Invalid("initial_dir")),
        other => other,
    };
    c.group = match c.group.take().map(|g| g.trim().to_string()).filter(|g| !g.is_empty()) {
        Some(group) if group.len() > MAX_NAME || has_control(&group) => return Err(CatalogError::Invalid("group")),
        other => other,
    };
    let mut tags: Vec<String> = Vec::new();
    for tag in std::mem::take(&mut c.tags) {
        let tag = tag.trim().to_string();
        if tag.is_empty() || tags.contains(&tag) {
            continue;
        }
        if tag.len() > MAX_TAG || has_control(&tag) || tags.len() >= MAX_TAGS {
            return Err(CatalogError::Invalid("tags"));
        }
        tags.push(tag);
    }
    c.tags = tags;
    c.options.keepalive_secs = c.options.keepalive_secs.min(MAX_KEEPALIVE_SECS);
    Ok(c)
}

fn text_field<'a>(item: &'a toml::Value, key: &str) -> Result<Option<&'a str>, CatalogError> {
    match item.get(key) {
        None => Ok(None),
        Some(toml::Value::String(text)) => Ok(Some(text)),
        Some(_) => Err(CatalogError::Invalid("field_type")),
    }
}

fn read_connection(item: &toml::Value) -> Result<Connection, CatalogError> {
    if !item.is_table() {
        return Err(CatalogError::Invalid("not_a_table"));
    }
    let port = match item.get("port") {
        None => 22,
        Some(toml::Value::Integer(n)) => u16::try_from(*n).map_err(|_| CatalogError::Invalid("port"))?,
        Some(_) => return Err(CatalogError::Invalid("port")),
    };
    let auth = match item.get("auth") {
        None => AuthMethod::Agent,
        Some(auth) => match text_field(auth, "method")? {
            Some("agent") => AuthMethod::Agent,
            Some("password") => AuthMethod::Password,
            Some("keyboard_interactive") => AuthMethod::KeyboardInteractive,
            Some("key_file") => {
                let path = text_field(auth, "path")?.ok_or(CatalogError::Invalid("key_path"))?;
                AuthMethod::KeyFile { path: PathBuf::from(path) }
            }
            _ => return Err(CatalogError::Invalid("auth")),
        },
    };
    let jump = match item.get("jump") {
        None => None,
        Some(jump) => match (text_field(jump, "connection")?, text_field(jump, "address")?) {
            (Some(id), None) => Some(Jump::Connection(id.to_string())),
            (None, Some(address)) => Some(Jump::Address(address.to_string())),
            _ => return Err(CatalogError::Invalid("jump")),
        },
    };
    let tags = match item.get("tags") {
        None => Vec::new(),
        Some(toml::Value::Array(tags)) if tags.len() <= MAX_TAGS => {
            tags.iter().map(|t| t.as_str().map(str::to_string).ok_or(CatalogError::Invalid("tags"))).collect::<Result<_, _>>()?
        }
        Some(_) => return Err(CatalogError::Invalid("tags")),
    };
    let mut options = ConnectionOptions::default();
    if let Some(table) = item.get("options") {
        match table.get("keepalive_secs") {
            None => {}
            Some(toml::Value::Integer(n)) => options.keepalive_secs = u32::try_from((*n).clamp(0, i64::from(MAX_KEEPALIVE_SECS))).unwrap_or(0),
            Some(_) => return Err(CatalogError::Invalid("keepalive")),
        }
        match table.get("compression") {
            None => {}
            Some(toml::Value::Boolean(on)) => options.compression = *on,
            Some(_) => return Err(CatalogError::Invalid("compression")),
        }
        match table.get("forward_agent") {
            None => {}
            Some(toml::Value::Boolean(on)) => options.forward_agent = Some(*on),
            Some(_) => return Err(CatalogError::Invalid("forward_agent")),
        }
    }
    let host = text_field(item, "host")?.ok_or(CatalogError::Invalid("host_empty"))?;
    let id = match text_field(item, "id")? {
        Some(id) => id.to_string(),
        None => new_id()?,
    };
    normalize(Connection {
        id,
        name: text_field(item, "name")?.unwrap_or_default().to_string(),
        host: host.to_string(),
        port,
        user: text_field(item, "user")?.unwrap_or_default().to_string(),
        auth,
        jump,
        initial_dir: text_field(item, "initial_dir")?.map(str::to_string),
        group: text_field(item, "group")?.map(str::to_string),
        tags,
        options,
    })
}

/// Resultado de importar `~/.ssh/config`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SshConfigImport {
    pub hosts: Vec<ImportedHost>,
    /// Claves presentes en el fichero que no se interpretan (en minúsculas, sin repetir).
    pub ignored_keys: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedHost {
    /// El alias tal como aparece en la línea `Host`.
    pub alias: String,
    /// Conexión propuesta, con id `sshconfig-<alias>`; el llamante decide si la añade.
    pub connection: Connection,
    /// Códigos de aviso: `proxy_command_unsupported`, `proxy_jump_multi_hop_unsupported`...
    pub warnings: Vec<String>,
}

const SSH_CONFIG_MAX_BYTES: u64 = 1024 * 1024;
const SSH_CONFIG_UNDERSTOOD: &[&str] =
    &["host", "hostname", "user", "port", "identityfile", "proxyjump", "proxycommand", "userknownhostsfile", "addkeystoagent", "stricthostkeychecking", "forwardagent"];

fn split_config_line(line: &str) -> Option<(String, &str)> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let end = line.find(|c: char| c.is_whitespace() || c == '=').unwrap_or(line.len());
    let (key, rest) = line.split_at(end);
    let value = rest.trim_start().strip_prefix('=').unwrap_or(rest).trim();
    Some((key.to_ascii_lowercase(), value))
}

/// Alias conectables de un `ssh_config`: los de las líneas `Host` sin comodines ni negación.
pub fn ssh_config_hosts(contents: &str) -> Vec<String> {
    let mut hosts: Vec<String> = Vec::new();
    for line in contents.lines() {
        let Some((key, value)) = split_config_line(line) else { continue };
        if key != "host" {
            continue;
        }
        for alias in value.split_ascii_whitespace() {
            let alias = alias.trim_matches('"');
            let connectable = !alias.is_empty() && !alias.contains(['*', '?', '!']) && validate_host(alias).is_ok();
            if connectable && !hosts.iter().any(|h| h == alias) {
                hosts.push(alias.to_string());
            }
        }
    }
    hosts
}

/// Reescribe el fichero en la forma estricta que entiende `russh-config` (`Clave valor`, con
/// las opciones globales bajo `Host *`), quitando los bloques `Match`, que no sabe interpretar.
fn canonical_ssh_config(contents: &str, ignored: &mut BTreeSet<String>) -> String {
    let mut out = String::new();
    let mut in_host = false;
    let mut in_match = false;
    for line in contents.lines() {
        let Some((key, value)) = split_config_line(line) else { continue };
        if !SSH_CONFIG_UNDERSTOOD.contains(&key.as_str()) {
            ignored.insert(key.clone());
        }
        if key == "match" {
            in_match = true;
            continue;
        }
        if key == "host" {
            in_match = false;
            in_host = true;
        } else if in_match || value.is_empty() {
            continue;
        } else if !in_host {
            out.push_str("Host *\n");
            in_host = true;
        }
        out.push_str(&key);
        out.push(' ');
        out.push_str(value);
        out.push('\n');
    }
    out
}

/// Comodines de `ssh_config`: `*` es cualquier secuencia y `?` un carácter; sin distinguir
/// mayúsculas. Recorrido lineal con vuelta atrás al último `*`.
fn glob_matches(pattern: &[u8], text: &[u8]) -> bool {
    let (mut p, mut t) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while t < text.len() {
        match pattern.get(p) {
            Some(b'*') => {
                star = Some((p, t));
                p += 1;
            }
            Some(c) if *c == b'?' || c.eq_ignore_ascii_case(&text[t]) => {
                p += 1;
                t += 1;
            }
            _ => match star {
                Some((sp, st)) => {
                    p = sp + 1;
                    t = st + 1;
                    star = Some((sp, st + 1));
                }
                None => return false,
            },
        }
    }
    pattern[p..].iter().all(|c| *c == b'*')
}

/// Una línea `Host` aplica si algún patrón coincide y ninguno negado (`!patrón`) lo hace.
fn host_line_matches(patterns: &str, alias: &str) -> bool {
    let mut matched = false;
    for pattern in patterns.split_ascii_whitespace().map(|p| p.trim_matches('"')) {
        match pattern.strip_prefix('!') {
            Some(negated) if glob_matches(negated.as_bytes(), alias.as_bytes()) => return false,
            Some(_) => {}
            None => matched |= glob_matches(pattern.as_bytes(), alias.as_bytes()),
        }
    }
    matched
}

/// Valor de `ForwardAgent` para `alias` en un `ssh_config` ya canónico: como en OpenSSH, manda
/// el primer valor que aparezca en un bloque `Host` aplicable. Solo `yes` lo activa (una ruta de
/// socket propia no se admite); `None` si ningún bloque aplicable lo menciona.
fn forward_agent_for(canonical: &str, alias: &str) -> Option<bool> {
    let mut applies = false;
    for line in canonical.lines() {
        let Some((key, value)) = split_config_line(line) else { continue };
        match key.as_str() {
            "host" => applies = host_line_matches(value, alias),
            "forwardagent" if applies => return Some(value.trim_matches('"').eq_ignore_ascii_case("yes")),
            _ => {}
        }
    }
    None
}

/// `ForwardAgent` que da el `ssh_config` de `path` (normalmente `~/.ssh/config`, que solo se
/// lee) para `alias`; `None` si el fichero no existe, no se puede leer o no lo dice.
pub fn ssh_config_forward_agent(path: &Path, alias: &str) -> Option<bool> {
    let bytes = fsutil::read_capped(path, SSH_CONFIG_MAX_BYTES).ok()?;
    let mut ignored = BTreeSet::new();
    forward_agent_for(&canonical_ssh_config(&String::from_utf8_lossy(&bytes), &mut ignored), alias)
}

fn import_id(alias: &str) -> String {
    let clean: String = alias.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    let mut id = format!("sshconfig-{clean}");
    id.truncate(MAX_ID);
    id
}

/// Importa las conexiones de un texto con formato `ssh_config`. `default_user` es el usuario
/// para los alias que no declaran `User` (normalmente el del sistema).
pub fn import_ssh_config_text(contents: &str, default_user: &str) -> SshConfigImport {
    let mut ignored = BTreeSet::new();
    let canonical = canonical_ssh_config(contents, &mut ignored);
    let aliases = ssh_config_hosts(contents);
    let mut hosts = Vec::new();
    for alias in &aliases {
        let Ok(config) = russh_config::parse(&canonical, alias) else { continue };
        let host_config = &config.host_config;
        let mut warnings = Vec::new();
        if host_config.proxy_command.is_some() {
            warnings.push("proxy_command_unsupported".to_string());
        }
        let jump = match host_config.proxy_jump.as_deref().map(str::trim) {
            None | Some("") | Some("none") => None,
            Some(text) if text.contains(',') => {
                warnings.push("proxy_jump_multi_hop_unsupported".to_string());
                None
            }
            Some(text) if aliases.iter().any(|a| a == text) => Some(Jump::Connection(import_id(text))),
            Some(text) => Some(Jump::Address(text.to_string())),
        };
        let auth = match host_config.identity_file.as_ref().and_then(|files| files.first()) {
            Some(path) => AuthMethod::KeyFile { path: path.clone() },
            None => AuthMethod::Agent,
        };
        let connection = Connection {
            id: import_id(alias),
            name: alias.clone(),
            host: host_config.hostname.clone().unwrap_or_else(|| alias.clone()),
            port: host_config.port.unwrap_or(22),
            user: host_config.user.clone().unwrap_or_else(|| default_user.to_string()),
            auth,
            jump,
            initial_dir: None,
            group: None,
            tags: Vec::new(),
            options: ConnectionOptions { forward_agent: forward_agent_for(&canonical, alias), ..ConnectionOptions::default() },
        };
        match normalize(connection) {
            Ok(connection) => hosts.push(ImportedHost { alias: alias.clone(), connection, warnings }),
            Err(_) => continue,
        }
    }
    SshConfigImport { hosts, ignored_keys: ignored.into_iter().collect() }
}

/// Importa las conexiones de un fichero `ssh_config` (normalmente `~/.ssh/config`), que solo se
/// lee. Un fichero inexistente da una importación vacía.
pub fn import_ssh_config(path: &Path, default_user: &str) -> Result<SshConfigImport, CatalogError> {
    let bytes = match fsutil::read_capped(path, SSH_CONFIG_MAX_BYTES) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(SshConfigImport::default()),
        Err(e) if e.kind() == std::io::ErrorKind::InvalidData => return Err(CatalogError::TooLarge),
        Err(e) => return Err(e.into()),
    };
    Ok(import_ssh_config_text(&String::from_utf8_lossy(&bytes), default_user))
}

/// Ruta habitual del fichero de configuración de OpenSSH del usuario.
pub fn default_ssh_config_path() -> Option<PathBuf> {
    fsutil::home_dir().map(|home| home.join(".ssh").join("config"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Catalog {
        let mut catalog = Catalog::new();
        let mut bastion = Connection::new("Bastión", "bastion.example.org", "ops").unwrap();
        bastion.id = "bastion".into();
        bastion.auth = AuthMethod::KeyFile { path: PathBuf::from("~/.ssh/id_ed25519") };
        catalog.add(bastion).unwrap();

        let mut web = Connection::new("Web", "10.0.0.5", "deploy").unwrap();
        web.id = "web".into();
        web.port = 2222;
        web.auth = AuthMethod::Password;
        web.jump = Some(Jump::Connection("bastion".into()));
        web.initial_dir = Some("/var/www".into());
        web.group = Some("Producción".into());
        web.tags = vec!["prod".into(), " web ".into(), "prod".into()];
        web.options = ConnectionOptions { keepalive_secs: 15, compression: true, forward_agent: Some(true) };
        catalog.add(web).unwrap();

        let mut db = Connection::new("", "db.internal", "admin").unwrap();
        db.id = "db".into();
        db.auth = AuthMethod::KeyboardInteractive;
        db.jump = Some(Jump::Address("salto@gw.example.org:2200".into()));
        catalog.add(db).unwrap();
        catalog
    }

    #[test]
    fn el_catalogo_se_guarda_y_se_vuelve_a_cargar_identico() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("conf").join("connections.toml");
        let catalog = sample();
        catalog.save(&path).unwrap();

        let report = Catalog::load(&path).unwrap();
        assert!(report.rejected.is_empty());
        assert_eq!(report.catalog, catalog);
        assert_eq!(report.catalog.get("web").unwrap().tags, vec!["prod", "web"]);
        assert_eq!(report.catalog.get("db").unwrap().name, "db.internal");
        let leftovers: Vec<_> = std::fs::read_dir(path.parent().unwrap()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(leftovers, vec![std::ffi::OsString::from("connections.toml")]);
    }

    #[cfg(unix)]
    #[test]
    fn el_fichero_del_catalogo_es_privado() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("connections.toml");
        sample().save(&path).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn el_fichero_guardado_no_contiene_campos_de_secretos() {
        let text = sample().to_toml().unwrap();
        for forbidden in ["password =", "passphrase", "secret"] {
            assert!(!text.contains(forbidden), "{forbidden} en:\n{text}");
        }
        assert!(text.contains("method = \"password\""));
    }

    #[test]
    fn un_fichero_inexistente_es_un_catalogo_vacio() {
        let tmp = tempfile::tempdir().unwrap();
        let report = Catalog::load(&tmp.path().join("no-existe.toml")).unwrap();
        assert!(report.catalog.connections().is_empty());
    }

    #[test]
    fn un_fichero_corrupto_da_error_y_no_panico() {
        for text in ["[[connections", "connections = 3", "\u{0}\u{1}\u{2}", "connections = [1, 2"] {
            assert_eq!(Catalog::from_toml(text).unwrap_err(), CatalogError::Corrupt, "{text:?}");
        }
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("binario.toml");
        std::fs::write(&path, [0xff, 0xfe, 0x00, 0x80]).unwrap();
        assert_eq!(Catalog::load(&path).unwrap_err(), CatalogError::Corrupt);
    }

    #[test]
    fn un_fichero_malicioso_se_filtra_entrada_a_entrada() {
        let text = r#"
version = 999
desconocido = { a = 1 }

[[connections]]
id = "buena"
name = "Buena"
host = "example.org"
user = "ana"
campo_extra = "se ignora"

[[connections]]
id = "opcion"
host = "-oProxyCommand=touch /tmp/pwned"
user = "ana"

[[connections]]
id = "espacios"
host = "example.org evil"
user = "ana"

[[connections]]
id = "control"
host = "example.org"
user = "ana\nProxyCommand x"

[[connections]]
id = "usuario-guion"
host = "example.org"
user = "-lroot"

[[connections]]
id = "puerto"
host = "example.org"
user = "ana"
port = 99999999999

[[connections]]
id = "tipos"
host = 42
user = ["a"]

[[connections]]
id = "buena"
host = "duplicada.example.org"
user = "ana"

[[connections]]
id = "../../etc/passwd"
host = "example.org"
user = "ana"

[[connections]]
id = "auth-rara"
host = "example.org"
user = "ana"
auth = { method = "password", password = "no-deberia-estar" }

[[connections]]
id = "auth-desconocida"
host = "example.org"
user = "ana"
auth = { method = "exec", command = "rm -rf /" }

[[connections]]
id = "salto-malo"
host = "example.org"
user = "ana"
jump = { address = "-oProxyCommand=x@host" }

[[connections]]
id = "autosalto"
host = "example.org"
user = "ana"
jump = { connection = "autosalto" }

[[connections]]
id = "keepalive"
host = "example.org"
user = "ana"
options = { keepalive_secs = 99999999, compression = true }
"#;
        let report = Catalog::from_toml(text).unwrap();
        let ids: Vec<&str> = report.catalog.connections().iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, vec!["buena", "auth-rara", "keepalive"]);
        assert_eq!(report.rejected.len(), 11);
        assert_eq!(report.catalog.get("buena").unwrap().host, "example.org");
        assert_eq!(report.catalog.get("keepalive").unwrap().options.keepalive_secs, MAX_KEEPALIVE_SECS);

        let saved = report.catalog.to_toml().unwrap();
        assert!(!saved.contains("no-deberia-estar"));
        let codes: Vec<&str> = report.rejected.iter().map(|r| r.code.as_str()).collect();
        assert!(codes.contains(&"catalog_invalid:host_leading_dash"));
        assert!(codes.contains(&"catalog_invalid:user_leading_dash"));
        assert!(codes.contains(&"catalog_duplicate_id"));
        assert!(codes.contains(&"catalog_jump_cycle"));
    }

    #[test]
    fn datos_gigantes_o_profundos_no_provocan_panico() {
        let long = "a".repeat(100_000);
        let text = format!("[[connections]]\nid = \"x\"\nhost = \"{long}\"\nuser = \"{long}\"\nname = \"{long}\"\ntags = [\"{long}\"]\n");
        let report = Catalog::from_toml(&text).unwrap();
        assert!(report.catalog.connections().is_empty());
        assert_eq!(report.rejected.len(), 1);

        let nested = format!("connections = {}{}", "[".repeat(200), "]".repeat(200));
        let _ = Catalog::from_toml(&nested);
        assert_eq!(Catalog::from_toml(&"x".repeat(5 * 1024 * 1024)).unwrap_err(), CatalogError::TooLarge);
    }

    #[test]
    fn hosts_y_usuarios_se_validan() {
        assert_eq!(validate_host(" example.org ").unwrap(), "example.org");
        assert_eq!(validate_host("[fe80::1%eth0]").unwrap(), "fe80::1%eth0");
        assert_eq!(validate_host("servidor_ñ.local").unwrap(), "servidor_ñ.local");
        for bad in ["", "-x", "a b", "a\tb", "a\u{0}b", "a;b", "$(id)", "a/b", "user@host", "a`b`"] {
            assert!(validate_host(bad).is_err(), "{bad:?}");
        }
        assert_eq!(validate_user("DOMINIO\\ana").unwrap(), "DOMINIO\\ana");
        for bad in ["", "-oX", "a b", "a\nb", "\u{7f}"] {
            assert!(validate_user(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn la_direccion_de_un_salto_admite_usuario_puerto_e_ipv6() {
        assert_eq!(parse_jump_address("gw").unwrap(), JumpAddress { user: None, host: "gw".into(), port: 22 });
        assert_eq!(parse_jump_address("ana@gw:2200").unwrap(), JumpAddress { user: Some("ana".into()), host: "gw".into(), port: 2200 });
        assert_eq!(parse_jump_address("ana@[::1]:2200").unwrap(), JumpAddress { user: Some("ana".into()), host: "::1".into(), port: 2200 });
        assert_eq!(parse_jump_address("::1").unwrap().port, 22);
        for bad in ["", "@gw", "gw:0", "gw:x", "gw:70000", "-x@gw", "ana@-gw", "[::1", "a b"] {
            assert!(parse_jump_address(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn los_saltos_se_resuelven_en_orden_y_se_detectan_ciclos() {
        let mut catalog = sample();
        let resolved = catalog.resolve("web").unwrap();
        assert_eq!(resolved.jumps.len(), 1);
        assert!(matches!(&resolved.jumps[0], ResolvedJump::Connection(c) if c.id == "bastion"));

        let resolved = catalog.resolve("db").unwrap();
        assert!(matches!(&resolved.jumps[0], ResolvedJump::Address(a) if a.host == "gw.example.org" && a.port == 2200));

        let mut bastion = catalog.get("bastion").unwrap().clone();
        bastion.jump = Some(Jump::Connection("web".into()));
        catalog.update(bastion).unwrap();
        assert_eq!(catalog.resolve("web").unwrap_err(), CatalogError::JumpCycle);

        let mut web = catalog.get("web").unwrap().clone();
        web.jump = Some(Jump::Connection("fantasma".into()));
        catalog.update(web).unwrap();
        assert_eq!(catalog.resolve("web").unwrap_err(), CatalogError::JumpNotFound);
        assert_eq!(catalog.resolve("nadie").unwrap_err(), CatalogError::NotFound);
    }

    #[test]
    fn anadir_actualizar_y_quitar_conexiones() {
        let mut catalog = sample();
        let duplicate = catalog.get("web").unwrap().clone();
        assert_eq!(catalog.add(duplicate).unwrap_err(), CatalogError::DuplicateId);
        let mut web = catalog.get("web").unwrap().clone();
        web.host = "-malo".into();
        assert!(catalog.update(web).is_err());
        assert_eq!(catalog.get("web").unwrap().host, "10.0.0.5");
        assert_eq!(catalog.remove("web").unwrap().id, "web");
        assert_eq!(catalog.remove("web").unwrap_err(), CatalogError::NotFound);
        let fresh = Connection::new("x", "h", "u").unwrap();
        assert_eq!(fresh.id.len(), 16);
    }

    const SSH_CONFIG: &str = "
# opciones globales antes de cualquier Host
ServerAliveInterval 60

Host bastion
\tHostName=bastion.example.org
\tUser ops
\tPort 2200
\tIdentityFile /claves/bastion_ed25519
\tIdentityFile /claves/otra

Host web web-alias *.interno !prohibido
    HostName 10.0.0.5
    ProxyJump bastion
    StrictHostKeyChecking no
    UserKnownHostsFile /dev/null

Host directo
    ProxyJump ana@gw.example.org:2222

Host multi
    ProxyJump a,b
    ProxyCommand nc %h %p

Host -oProxyCommand=x
    HostName evil

Match host *.example.org
    User deberia-ignorarse

Host *
    Compression yes
    User global
";

    #[test]
    fn ssh_config_lista_solo_los_host_conectables() {
        assert_eq!(ssh_config_hosts(SSH_CONFIG), vec!["bastion", "web", "web-alias", "directo", "multi"]);
    }

    #[test]
    fn ssh_config_se_importa_con_sus_opciones_efectivas() {
        let import = import_ssh_config_text(SSH_CONFIG, "local");
        let by_alias = |alias: &str| import.hosts.iter().find(|h| h.alias == alias).unwrap();

        let bastion = &by_alias("bastion").connection;
        assert_eq!((bastion.host.as_str(), bastion.port, bastion.user.as_str()), ("bastion.example.org", 2200, "ops"));
        assert_eq!(bastion.auth, AuthMethod::KeyFile { path: PathBuf::from("/claves/bastion_ed25519") });
        assert_eq!(bastion.id, "sshconfig-bastion");

        let web = &by_alias("web").connection;
        assert_eq!((web.host.as_str(), web.port, web.user.as_str()), ("10.0.0.5", 22, "global"));
        assert_eq!(web.jump, Some(Jump::Connection("sshconfig-bastion".into())));
        assert_eq!(web.auth, AuthMethod::Agent);

        assert_eq!(by_alias("directo").connection.jump, Some(Jump::Address("ana@gw.example.org:2222".into())));
        assert_eq!(by_alias("directo").connection.host, "directo");

        let multi = by_alias("multi");
        assert_eq!(multi.connection.jump, None);
        assert_eq!(multi.warnings, vec!["proxy_command_unsupported", "proxy_jump_multi_hop_unsupported"]);

        assert!(import.ignored_keys.contains(&"serveraliveinterval".to_string()));
        assert!(import.ignored_keys.contains(&"match".to_string()));
        assert!(import.ignored_keys.contains(&"compression".to_string()));
        assert!(import.hosts.iter().all(|h| h.connection.user != "deberia-ignorarse"));
    }

    #[test]
    fn forward_agent_se_importa_como_openssh() {
        let config = "
ForwardAgent no
Host *.priv !viejo.priv
    ForwardAgent yes
Host int1.priv viejo.priv otro
    User ops
Host GIT.priv
    ForwardAgent no
Host match-*
Match host x
    ForwardAgent yes
";
        let import = import_ssh_config_text(config, "local");
        let forward = |alias: &str| import.hosts.iter().find(|h| h.alias == alias).unwrap().connection.options.forward_agent;
        assert_eq!(forward("int1.priv"), Some(false), "el ForwardAgent global anterior manda");
        let config = config.replacen("ForwardAgent no\n", "", 1);
        let import = import_ssh_config_text(&config, "local");
        let forward = |alias: &str| import.hosts.iter().find(|h| h.alias == alias).unwrap().connection.options.forward_agent;
        assert_eq!(forward("int1.priv"), Some(true));
        assert_eq!(forward("GIT.priv"), Some(true), "el primer bloque aplicable gana aunque otro diga no");
        assert_eq!(forward("viejo.priv"), None, "un patrón negado excluye el host");
        assert_eq!(forward("otro"), None);
        assert!(!import.ignored_keys.contains(&"forwardagent".to_string()));

        assert!(glob_matches(b"*.priv", b"INT1.priv") && glob_matches(b"i?t*", b"int1.priv") && !glob_matches(b"*.priv", b"priv"));
        assert!(!glob_matches(b"*a*a*a*a*a*a*a*b", "a".repeat(200).as_bytes()));

        let mut catalog = Catalog::new();
        let mut connection = import.hosts.iter().find(|h| h.alias == "int1.priv").unwrap().connection.clone();
        connection.id = "int1".into();
        catalog.add(connection).unwrap();
        let reloaded = Catalog::from_toml(&catalog.to_toml().unwrap()).unwrap();
        assert!(reloaded.rejected.is_empty());
        assert_eq!(reloaded.catalog.get("int1").unwrap().options.forward_agent, Some(true));

        let file = tempfile::tempdir().unwrap();
        let path = file.path().join("config");
        std::fs::write(&path, "Host *.priv\n  ForwardAgent yes\n").unwrap();
        assert_eq!(ssh_config_forward_agent(&path, "int1.priv"), Some(true));
        assert_eq!(ssh_config_forward_agent(&path, "web.example"), None);
        assert_eq!(ssh_config_forward_agent(&file.path().join("no-existe"), "int1.priv"), None);
        let undecided = Catalog::from_toml("[[connections]]\nid = \"a\"\nhost = \"a\"\nuser = \"u\"\n").unwrap();
        assert_eq!(undecided.catalog.get("a").unwrap().options.forward_agent, None);
        assert!(!undecided.catalog.to_toml().unwrap().contains("forward_agent"));
    }

    #[test]
    fn importar_ssh_config_no_modifica_el_fichero() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config");
        std::fs::write(&path, SSH_CONFIG).unwrap();
        let before = std::fs::metadata(&path).unwrap().modified().unwrap();
        let import = import_ssh_config(&path, "local").unwrap();
        assert_eq!(import.hosts.len(), 5);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), SSH_CONFIG);
        assert_eq!(std::fs::metadata(&path).unwrap().modified().unwrap(), before);
        assert_eq!(import_ssh_config(&tmp.path().join("nada"), "local").unwrap(), SshConfigImport::default());
    }

    #[test]
    fn un_ssh_config_basura_no_provoca_panico() {
        for text in ["Host", "Host \t", "=\n==\nHost = = =", "HostName solo", "Host a\nPort 999999\nUser -x", "\u{0}\u{1}Host \u{2}"] {
            let _ = import_ssh_config_text(text, "local");
        }
        let import = import_ssh_config_text("Host a\nPort 999999\nUser -x\n", "local");
        assert!(import.hosts.is_empty());
    }
}
