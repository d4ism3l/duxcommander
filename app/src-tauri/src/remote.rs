//! Paneles remotos (SFTP, y en adelante FTP): conexiones abiertas, rutas virtuales
//! `sftp://usuario@host[:puerto]/ruta`, preguntas al usuario durante la conexión, catálogo de
//! conexiones y operaciones (listar, crear, renombrar, borrar, copiar entre local y remoto).

use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dux_ssh::catalog::{AuthMethod, Catalog, Connection};
use dux_ssh::client::{ConnectOptions, HostKeyDecision, HostKeyPrompt, Hop, InteractivePrompt, Prompter, Session, Target};
use dux_ssh::secrets::Secret;
use dux_ssh::transfer::{self, ConflictPolicy, Phase, TransferOptions, TransferProgress};
use dux_core::EntryKind;
use dux_vfs::{LocalVfs, Vfs};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};

use crate::ops::{ErrorDto, ProgressDto, TaskEnd};

const SCHEMES: [&str; 3] = ["sftp://", "ftps://", "ftp://"];
/// Tiempo que se espera la respuesta del usuario a una pregunta de la conexión.
const PROMPT_TIMEOUT: Duration = Duration::from_secs(180);
const MAX_DELETE_DEPTH: usize = 64;

/// Una conexión abierta. El proveedor es el que usan los paneles; la sesión SSH se guarda para
/// que siga viva mientras haya conexión.
pub struct RemoteConn {
    pub authority: String,
    pub label: String,
    pub home: PathBuf,
    pub vfs: Arc<dyn Vfs>,
    session: Option<Session>,
}

impl RemoteConn {
    pub fn is_closed(&self) -> bool {
        self.session.as_ref().is_some_and(Session::is_closed)
    }

    /// Ruta virtual de una ruta del servidor.
    pub fn virtual_path(&self, inner: &Path) -> String {
        let inner = inner.to_string_lossy();
        let inner = inner.replace('\\', "/");
        if inner.starts_with('/') { format!("{}{inner}", self.authority) } else { format!("{}/{inner}", self.authority) }
    }
}

#[derive(Default)]
pub struct Remotes {
    conns: Mutex<HashMap<String, Arc<RemoteConn>>>,
    connecting: Mutex<HashMap<String, Arc<AtomicBool>>>,
    prompts: Mutex<HashMap<u64, mpsc::Sender<PromptAnswer>>>,
    next_prompt: AtomicU64,
}

/// Separa una ruta virtual en «esquema://autoridad» y la ruta del servidor.
pub fn split_remote(path: &str) -> Option<(String, PathBuf)> {
    let scheme = SCHEMES.iter().find(|s| path.starts_with(*s))?;
    let rest = &path[scheme.len()..];
    let (host, inner) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    if host.is_empty() {
        return None;
    }
    Some((format!("{scheme}{host}"), PathBuf::from(inner)))
}

pub fn is_remote(path: &str) -> bool {
    SCHEMES.iter().any(|s| path.starts_with(s))
}

/// Un nombre que llega del servidor solo vale como componente si no puede salirse de su
/// carpeta, ni en el servidor ni al bajarlo al disco local (en Windows, `\\` y `:` también).
pub fn safe_component(name: &OsStr) -> bool {
    let text = name.to_string_lossy();
    let escapes = text.is_empty() || text == "." || text == ".." || text.contains('/') || text.contains('\0');
    let windows_unsafe = cfg!(windows) && (text.contains('\\') || text.contains(':'));
    !escapes && !windows_unsafe && dux_core::names::validate_component(&text).is_ok()
}

/// Une un nombre a una carpeta del servidor, siempre con `/`.
pub fn join(dir: &Path, name: &OsStr) -> PathBuf {
    dux_ssh::sftp::join_remote(dir, name)
}

/// Carpeta superior en el servidor; `None` en la raíz.
pub fn parent(inner: &Path) -> Option<PathBuf> {
    let text = inner.to_string_lossy();
    let trimmed = text.trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    let cut = trimmed.rfind('/')?;
    Some(PathBuf::from(if cut == 0 { "/" } else { &trimmed[..cut] }))
}

impl Remotes {
    pub fn get(&self, authority: &str) -> Result<Arc<RemoteConn>, String> {
        let conn = self.conns.lock().unwrap().get(authority).cloned().ok_or("remote_not_connected")?;
        if conn.is_closed() {
            self.conns.lock().unwrap().remove(authority);
            return Err("connection_lost".to_owned());
        }
        Ok(conn)
    }

    pub fn list(&self) -> Vec<ConnInfo> {
        let mut out: Vec<ConnInfo> = self
            .conns
            .lock()
            .unwrap()
            .values()
            .map(|c| ConnInfo { authority: c.authority.clone(), label: c.label.clone(), home: c.virtual_path(&c.home), closed: c.is_closed() })
            .collect();
        out.sort_by(|a, b| a.label.cmp(&b.label));
        out
    }

    pub fn disconnect(&self, authority: &str) -> bool {
        match self.conns.lock().unwrap().remove(authority) {
            Some(conn) => {
                if let Some(s) = &conn.session {
                    s.close();
                }
                true
            }
            None => false,
        }
    }

    pub fn cancel_connect(&self, key: &str) {
        if let Some(flag) = self.connecting.lock().unwrap().get(key) {
            flag.store(true, Ordering::Relaxed);
        }
        for (_, tx) in self.prompts.lock().unwrap().drain() {
            let _ = tx.send(PromptAnswer { cancel: true, ..PromptAnswer::default() });
        }
    }

    pub fn answer(&self, id: u64, answer: PromptAnswer) -> Result<(), String> {
        let tx = self.prompts.lock().unwrap().remove(&id).ok_or("prompt_gone")?;
        tx.send(answer).map_err(|_| "prompt_gone".to_owned())
    }

    /// Conecta por SSH con la conexión `id` del catálogo y abre SFTP. Las preguntas (clave del
    /// servidor, contraseña, frase de la clave) llegan a la interfaz como evento `dux://prompt`.
    pub fn connect_ssh(self: &Arc<Self>, app: &AppHandle, catalog: &Catalog, id: &str) -> Result<ConnInfo, String> {
        let resolved = catalog.resolve(id).map_err(|e| e.code())?;
        let conn = catalog.get(id).ok_or("catalog_not_found")?.clone();
        let authority = if conn.port == 22 { format!("sftp://{}@{}", conn.user, conn.host) } else { format!("sftp://{}@{}:{}", conn.user, conn.host, conn.port) };
        if let Ok(existing) = self.get(&authority) {
            return Ok(ConnInfo { authority, label: existing.label.clone(), home: existing.virtual_path(&existing.home), closed: false });
        }
        let target = Target::from_resolved(&resolved).map_err(|e| e.code())?;
        let options = ConnectOptions::with_default_known_hosts().map_err(|e| e.code())?;
        let cancel = Arc::new(AtomicBool::new(false));
        self.connecting.lock().unwrap().insert(id.to_owned(), cancel.clone());
        let prompter = Arc::new(UiPrompter { app: app.clone(), remotes: self.clone() });
        let result = Session::connect(&target, &options, prompter, &cancel);
        self.connecting.lock().unwrap().remove(id);
        let session = result.map_err(|e| e.code())?;
        let sftp = session.sftp().map_err(|e| e.code())?;
        let home = match conn.initial_dir.as_deref().filter(|d| !d.trim().is_empty()) {
            Some(dir) => sftp.resolve_dir(Path::new(dir)).or_else(|_| sftp.home_dir()).map_err(|e| e.code())?,
            None => sftp.home_dir().unwrap_or_else(|_| PathBuf::from("/")),
        };
        let remote = Arc::new(RemoteConn { authority: authority.clone(), label: conn.name.clone(), home, vfs: Arc::new(sftp), session: Some(session) });
        let info = ConnInfo { authority: authority.clone(), label: remote.label.clone(), home: remote.virtual_path(&remote.home), closed: false };
        self.conns.lock().unwrap().insert(authority, remote);
        Ok(info)
    }

    fn ask(&self, app: &AppHandle, mut request: PromptRequest) -> Option<PromptAnswer> {
        let id = self.next_prompt.fetch_add(1, Ordering::Relaxed) + 1;
        request.id = id;
        let (tx, rx) = mpsc::channel();
        self.prompts.lock().unwrap().insert(id, tx);
        if app.emit("dux://prompt", &request).is_err() {
            self.prompts.lock().unwrap().remove(&id);
            return None;
        }
        let answer = rx.recv_timeout(PROMPT_TIMEOUT).ok();
        self.prompts.lock().unwrap().remove(&id);
        answer.filter(|a| !a.cancel)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ConnInfo {
    pub authority: String,
    pub label: String,
    /// Ruta virtual de la carpeta inicial.
    pub home: String,
    pub closed: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct PromptRequest {
    pub id: u64,
    /// `host_key`, `password`, `passphrase` o `interactive`.
    pub kind: &'static str,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub key_type: String,
    pub fingerprint: String,
    pub key_path: String,
    pub name: String,
    pub instructions: String,
    pub prompts: Vec<PromptField>,
    pub attempt: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct PromptField {
    pub text: String,
    pub echo: bool,
}

#[derive(Debug, Default, Deserialize)]
pub struct PromptAnswer {
    #[serde(default)]
    pub cancel: bool,
    /// Para `host_key`: `save`, `once` o `reject`.
    #[serde(default)]
    pub decision: Option<String>,
    #[serde(default)]
    pub secrets: Vec<String>,
}

struct UiPrompter {
    app: AppHandle,
    remotes: Arc<Remotes>,
}

impl UiPrompter {
    fn hop_request(kind: &'static str, hop: &Hop<'_>, attempt: u32) -> PromptRequest {
        PromptRequest { kind, host: hop.host.to_owned(), port: hop.port, user: hop.user.to_owned(), attempt, ..PromptRequest::default() }
    }

    fn one_secret(&self, request: PromptRequest) -> Option<Secret> {
        let mut answer = self.remotes.ask(&self.app, request)?;
        if answer.secrets.is_empty() {
            return None;
        }
        Some(Secret::new(std::mem::take(&mut answer.secrets[0])))
    }
}

impl Prompter for UiPrompter {
    fn unknown_host_key(&self, prompt: &HostKeyPrompt) -> HostKeyDecision {
        let request = PromptRequest { kind: "host_key", host: prompt.host.clone(), port: prompt.port, key_type: prompt.key_type.clone(), fingerprint: prompt.fingerprint.clone(), ..PromptRequest::default() };
        match self.remotes.ask(&self.app, request).and_then(|a| a.decision).as_deref() {
            Some("save") => HostKeyDecision::AcceptAndSave,
            Some("once") => HostKeyDecision::AcceptOnce,
            _ => HostKeyDecision::Reject,
        }
    }

    fn password(&self, hop: &Hop<'_>, attempt: u32) -> Option<Secret> {
        self.one_secret(Self::hop_request("password", hop, attempt))
    }

    fn passphrase(&self, hop: &Hop<'_>, key_path: &Path, attempt: u32) -> Option<Secret> {
        let mut request = Self::hop_request("passphrase", hop, attempt);
        request.key_path = key_path.to_string_lossy().into_owned();
        self.one_secret(request)
    }

    fn keyboard_interactive(&self, hop: &Hop<'_>, name: &str, instructions: &str, prompts: &[InteractivePrompt]) -> Option<Vec<Secret>> {
        let mut request = Self::hop_request("interactive", hop, 1);
        request.name = name.to_owned();
        request.instructions = instructions.to_owned();
        request.prompts = prompts.iter().map(|p| PromptField { text: p.text.clone(), echo: p.echo }).collect();
        let answer = self.remotes.ask(&self.app, request)?;
        (answer.secrets.len() == prompts.len()).then(|| answer.secrets.into_iter().map(Secret::new).collect())
    }
}

/// Catálogo de conexiones guardado en la carpeta de datos (sin secretos).
pub struct SshCatalog {
    file: Option<PathBuf>,
    pub catalog: Mutex<Catalog>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnDto {
    #[serde(default)]
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub user: String,
    /// `agent`, `key_file`, `password` o `keyboard_interactive`.
    pub auth: String,
    #[serde(default)]
    pub key_path: String,
    #[serde(default)]
    pub initial_dir: String,
    #[serde(default)]
    pub group: String,
}

impl From<&Connection> for ConnDto {
    fn from(c: &Connection) -> Self {
        let (auth, key_path) = match &c.auth {
            AuthMethod::Agent => ("agent", String::new()),
            AuthMethod::KeyFile { path } => ("key_file", path.to_string_lossy().into_owned()),
            AuthMethod::Password => ("password", String::new()),
            AuthMethod::KeyboardInteractive => ("keyboard_interactive", String::new()),
        };
        ConnDto {
            id: c.id.clone(),
            name: c.name.clone(),
            host: c.host.clone(),
            port: c.port,
            user: c.user.clone(),
            auth: auth.to_owned(),
            key_path,
            initial_dir: c.initial_dir.clone().unwrap_or_default(),
            group: c.group.clone().unwrap_or_default(),
        }
    }
}

impl SshCatalog {
    pub fn load(data_dir: Option<PathBuf>) -> Self {
        let file = data_dir.map(|d| d.join("ssh-connections.toml"));
        let catalog = file.as_ref().filter(|f| f.exists()).and_then(|f| Catalog::load(f).ok()).map(|r| r.catalog).unwrap_or_default();
        Self { file, catalog: Mutex::new(catalog) }
    }

    fn save(&self, catalog: &Catalog) -> Result<(), String> {
        let Some(file) = &self.file else { return Ok(()) };
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir).map_err(|e| crate::attrs::code(&e))?;
        }
        catalog.save(file).map_err(|e| e.code())
    }

    pub fn list(&self) -> Vec<ConnDto> {
        self.catalog.lock().unwrap().connections().iter().map(ConnDto::from).collect()
    }

    /// Crea (sin id) o actualiza una conexión, validada por el catálogo.
    pub fn upsert(&self, dto: ConnDto) -> Result<Vec<ConnDto>, String> {
        let mut conn = Connection::new(&dto.name, &dto.host, &dto.user).map_err(|e| e.code())?;
        conn.port = dto.port;
        conn.auth = match dto.auth.as_str() {
            "agent" => AuthMethod::Agent,
            "key_file" if !dto.key_path.trim().is_empty() => AuthMethod::KeyFile { path: PathBuf::from(dto.key_path.trim()) },
            "key_file" => return Err("catalog_invalid:key_path".to_owned()),
            "keyboard_interactive" => AuthMethod::KeyboardInteractive,
            _ => AuthMethod::Password,
        };
        conn.initial_dir = Some(dto.initial_dir.trim().to_owned()).filter(|d| !d.is_empty());
        conn.group = Some(dto.group.trim().to_owned()).filter(|g| !g.is_empty());
        let mut catalog = self.catalog.lock().unwrap();
        if dto.id.is_empty() {
            catalog.add(conn).map_err(|e| e.code())?;
        } else {
            conn.id = dto.id.clone();
            if let Some(old) = catalog.get(&dto.id) {
                conn.jump = old.jump.clone();
                conn.tags = old.tags.clone();
                conn.options = old.options;
            }
            catalog.update(conn).map_err(|e| e.code())?;
        }
        self.save(&catalog)?;
        Ok(catalog.connections().iter().map(ConnDto::from).collect())
    }

    pub fn remove(&self, id: &str) -> Result<Vec<ConnDto>, String> {
        let mut catalog = self.catalog.lock().unwrap();
        catalog.remove(id).map_err(|e| e.code())?;
        self.save(&catalog)?;
        Ok(catalog.connections().iter().map(ConnDto::from).collect())
    }

    /// Añade las entradas de `~/.ssh/config` que no estén ya (por id). No modifica ese fichero.
    pub fn import_ssh_config(&self) -> Result<usize, String> {
        let path = dux_ssh::catalog::default_ssh_config_path().ok_or("ssh_config_not_found")?;
        if !path.exists() {
            return Err("ssh_config_not_found".to_owned());
        }
        let user = std::env::var("USER").or_else(|_| std::env::var("USERNAME")).unwrap_or_default();
        let import = dux_ssh::catalog::import_ssh_config(&path, &user).map_err(|e| e.code())?;
        let mut catalog = self.catalog.lock().unwrap();
        let mut added = 0;
        for host in import.hosts {
            if catalog.get(&host.connection.id).is_none() && catalog.add(host.connection).is_ok() {
                added += 1;
            }
        }
        self.save(&catalog)?;
        Ok(added)
    }
}

pub fn conflict_policy(c: crate::ops::ConflictDto) -> ConflictPolicy {
    match c {
        crate::ops::ConflictDto::Overwrite => ConflictPolicy::Overwrite,
        crate::ops::ConflictDto::OverwriteOlder => ConflictPolicy::OverwriteOlder,
        crate::ops::ConflictDto::KeepBoth => ConflictPolicy::KeepBoth,
        crate::ops::ConflictDto::Skip | crate::ops::ConflictDto::Ask => ConflictPolicy::Skip,
    }
}

/// Un lado de una copia: el disco local o una conexión remota.
#[derive(Clone)]
pub enum Side {
    Local,
    Remote(Arc<RemoteConn>),
}

impl Side {
    fn vfs(&self) -> Arc<dyn Vfs> {
        match self {
            Side::Local => Arc::new(LocalVfs),
            Side::Remote(c) => c.vfs.clone(),
        }
    }

    fn child(&self, dir: &Path, name: &OsStr) -> PathBuf {
        match self {
            Side::Local => dir.join(name),
            Side::Remote(_) => join(dir, name),
        }
    }
}

fn progress_dto(p: &TransferProgress, base: (u64, u64, u64, u64)) -> ProgressDto {
    ProgressDto {
        phase: match p.phase {
            Phase::Scanning => "scanning",
            _ => "running",
        },
        files_total: base.0 + p.files_total,
        files_done: base.1 + p.files_done,
        bytes_total: base.2 + p.bytes_total,
        bytes_done: base.3 + p.bytes_done,
        current: p.current.clone(),
        skipped: p.skipped,
        errors: Vec::new(),
        errors_total: p.errors.len() as u64 + p.errors_dropped,
        ask: None,
    }
}

/// Copia (o mueve, borrando el origen de lo que se copió sin errores) `sources` a la carpeta
/// `dest_dir` del otro lado. Cada elemento se transfiere entero: carpetas con su contenido.
#[allow(clippy::too_many_arguments)]
pub fn copy_items(src: &Side, sources: &[(PathBuf, String)], dst: &Side, dest_dir: &Path, policy: ConflictPolicy, move_after: bool, cancel: &AtomicBool, emit: &mut dyn FnMut(ProgressDto)) -> TaskEnd {
    let (src_vfs, dst_vfs) = (src.vfs(), dst.vfs());
    let options = TransferOptions { conflict: policy, resume: true, preserve_mtime: true };
    let mut end = TaskEnd::default();
    let mut base = (0u64, 0u64, 0u64, 0u64);
    for (path, name) in sources {
        if cancel.load(Ordering::Relaxed) {
            end.cancelled = true;
            break;
        }
        if !safe_component(OsStr::new(name)) {
            end.errors.push(ErrorDto { path: path.to_string_lossy().into_owned(), code: "unsafe_name".to_owned() });
            continue;
        }
        let target = dst.child(dest_dir, OsStr::new(name));
        let mut last = None;
        let result = transfer::transfer(&*src_vfs, path, &*dst_vfs, &target, &options, cancel, &mut |p| {
            emit(progress_dto(p, base));
            last = Some(p.clone());
        });
        match result {
            Ok(summary) => {
                base = (base.0 + summary.files_total, base.1 + summary.files_done, base.2 + summary.bytes_total, base.3 + summary.bytes_done);
                end.skipped += summary.skipped + summary.links_skipped;
                let failed = !summary.errors.is_empty() || summary.errors_dropped > 0;
                end.errors_dropped += summary.errors_dropped;
                end.errors.extend(summary.errors.into_iter().map(|e| ErrorDto { path: e.path, code: e.code }));
                if matches!(summary.phase, Phase::Cancelled) {
                    end.cancelled = true;
                    break;
                }
                if move_after
                    && !failed
                    && summary.skipped == 0
                    && let Err(code) = remove_tree(&*src_vfs, path, cancel)
                {
                    end.errors.push(ErrorDto { path: path.to_string_lossy().into_owned(), code });
                }
            }
            Err(e) => {
                if let Some(p) = last {
                    base = (base.0 + p.files_total, base.1 + p.files_done, base.2 + p.bytes_total, base.3 + p.bytes_done);
                }
                if cancel.load(Ordering::Relaxed) {
                    end.cancelled = true;
                    break;
                }
                end.errors.push(ErrorDto { path: path.to_string_lossy().into_owned(), code: e.code() });
            }
        }
    }
    end
}

/// Borra un fichero, un enlace o una carpeta con todo su contenido, sin seguir enlaces.
pub fn remove_tree(vfs: &dyn Vfs, path: &Path, cancel: &AtomicBool) -> Result<(), String> {
    fn go(vfs: &dyn Vfs, path: &Path, depth: usize, cancel: &AtomicBool) -> Result<(), String> {
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".to_owned());
        }
        if depth > MAX_DELETE_DEPTH {
            return Err("io:too_deep".to_owned());
        }
        let entry = vfs.stat(path).map_err(|e| e.code())?;
        if entry.kind != EntryKind::Dir {
            return vfs.remove_file(path).map_err(|e| e.code());
        }
        for child in vfs.list(path).map_err(|e| e.code())? {
            if !safe_component(&child.name) {
                return Err("unsafe_name".to_owned());
            }
            go(vfs, &join(path, &child.name), depth + 1, cancel)?;
        }
        vfs.remove_dir(path).map_err(|e| e.code())
    }
    go(vfs, path, 0, cancel)
}

/// Borra entradas remotas, con progreso por elemento.
pub fn delete_items(conn: &RemoteConn, items: &[(PathBuf, String)], cancel: &AtomicBool, emit: &mut dyn FnMut(ProgressDto)) -> TaskEnd {
    let mut end = TaskEnd::default();
    for (i, (path, name)) in items.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            end.cancelled = true;
            break;
        }
        emit(ProgressDto { phase: "running", files_total: items.len() as u64, files_done: i as u64, bytes_total: 0, bytes_done: 0, current: name.clone(), skipped: 0, errors: Vec::new(), errors_total: end.errors.len() as u64, ask: None });
        if let Err(code) = remove_tree(&*conn.vfs, path, cancel) {
            if code == "cancelled" {
                end.cancelled = true;
                break;
            }
            end.errors.push(ErrorDto { path: name.clone(), code });
        }
    }
    end
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn virtual_paths_split_and_climb() {
        assert_eq!(split_remote("sftp://ana@srv:2222/home/ana"), Some(("sftp://ana@srv:2222".to_owned(), PathBuf::from("/home/ana"))));
        assert_eq!(split_remote("sftp://ana@srv"), Some(("sftp://ana@srv".to_owned(), PathBuf::from("/"))));
        assert_eq!(split_remote("ftp://srv/pub"), Some(("ftp://srv".to_owned(), PathBuf::from("/pub"))));
        assert_eq!(split_remote("sftp:///etc"), None);
        assert_eq!(split_remote("/home/ana"), None);
        assert!(!is_remote("C:\\Users"));
        for bad in ["", ".", "..", "a/b", "a\0b"] {
            assert!(!safe_component(OsStr::new(bad)), "{bad:?}");
        }
        assert!(safe_component(OsStr::new("informe 2026.pdf")));
        assert_eq!(parent(Path::new("/home/ana")), Some(PathBuf::from("/home")));
        assert_eq!(parent(Path::new("/home")), Some(PathBuf::from("/")));
        assert_eq!(parent(Path::new("/")), None);
    }

    #[test]
    fn local_copy_and_tree_removal_through_the_same_engine() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::write(src.join("sub/a.txt"), b"hola").unwrap();
        let dest = tmp.path().join("dest");
        std::fs::create_dir(&dest).unwrap();
        let mut events = 0;
        let end = copy_items(&Side::Local, &[(src.clone(), "src".to_owned())], &Side::Local, &dest, ConflictPolicy::Skip, true, &AtomicBool::new(false), &mut |_| events += 1);
        assert!(end.errors.is_empty(), "{:?}", end.errors);
        assert_eq!(std::fs::read(dest.join("src/sub/a.txt")).unwrap(), b"hola");
        assert!(!src.exists(), "mover borra el origen");
        assert!(events > 0);
    }
}
