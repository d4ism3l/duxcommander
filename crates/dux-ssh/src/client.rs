//! Conexión SSH: verificación de la clave del servidor, autenticación y saltos por bastión.
//!
//! `Session::connect` es síncrona. El orden es siempre: TCP (o canal `direct-tcpip` a través
//! del bastión), intercambio de claves, verificación de la clave del servidor contra
//! `known_hosts` y solo después autenticación. La verificación no se puede desactivar: una
//! clave desconocida se consulta a `Prompter::unknown_host_key` (que por defecto rechaza) y una
//! clave cambiada o revocada corta la conexión sin preguntar.
//!
//! Métodos de autenticación: agente (en Unix el de `SSH_AUTH_SOCK`; en Windows el agente de
//! OpenSSH por su tubería con nombre y, si no está, Pageant), fichero de clave con frase de paso
//! opcional (formatos OpenSSH, PKCS#8, PEM clásico y PPK), contraseña y teclado interactivo.
//! Quedan fuera: certificados de usuario y de host, claves FIDO (`sk-*`), GSSAPI, `ProxyCommand`
//! y el reenvío de puertos. El reenvío de agente solo se ofrece a los shells de las conexiones
//! que lo tienen activado (`ConnectionOptions::forward_agent`) y solo en Unix.
//!
//! Las credenciales se piden por `Prompter` en el hilo que llama a `connect`; el tiempo que el
//! usuario tarda en contestar no cuenta para los tiempos máximos.

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use russh::client::{self, AuthResult, KeyboardInteractiveAuthResponse};
use russh::keys::agent::AgentIdentity;
use russh::keys::agent::client::{AgentClient, AgentStream};
use russh::keys::{Algorithm, PrivateKeyWithHashAlg, PublicKey, PublicKeyOrCertificate};
use russh::{ChannelMsg, MethodKind};
use tokio::runtime::Runtime;
use zeroize::Zeroizing;

use crate::catalog::{self, AuthMethod, Resolved, ResolvedJump};
use crate::known_hosts::{self, KnownHosts, Verdict};
use crate::runtime::{self, Limits};
use crate::secrets::{Secret, SecretKind, SecretStore};
use crate::{SshError, fsutil};

const MAX_KEY_FILE_BYTES: u64 = 1024 * 1024;
const MAX_SECRET_ATTEMPTS: u32 = 3;
const MAX_AGENT_IDENTITIES: usize = 32;
const MAX_INTERACTIVE_ROUNDS: usize = 20;

/// A qué conectar y cómo autenticarse, ya validado.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// Id de la conexión del catálogo, si viene de él (sirve para buscar sus secretos).
    pub connection_id: Option<String>,
    pub host: String,
    pub port: u16,
    pub user: String,
    /// Métodos que se prueban, en orden, hasta que uno funciona.
    pub auth: Vec<AuthMethod>,
    pub jump: Option<Box<Target>>,
    pub keepalive_secs: u32,
    pub compression: bool,
    /// Ofrecer el agente SSH local a los shells abiertos en esta sesión.
    pub forward_agent: bool,
}

impl Target {
    pub fn new(host: &str, port: u16, user: &str, auth: Vec<AuthMethod>) -> Result<Self, SshError> {
        let host = catalog::validate_host(host).map_err(|_| SshError::InvalidTarget("host"))?;
        let user = catalog::validate_user(user).map_err(|_| SshError::InvalidTarget("user"))?;
        if port == 0 {
            return Err(SshError::InvalidTarget("port"));
        }
        Ok(Target { connection_id: None, host, port, user, auth, jump: None, keepalive_secs: 30, compression: false, forward_agent: false })
    }

    pub fn with_jump(mut self, jump: Target) -> Self {
        self.jump = Some(Box::new(jump));
        self
    }

    fn from_connection(c: &catalog::Connection) -> Result<Self, SshError> {
        let mut target = Target::new(&c.host, c.port, &c.user, vec![c.auth.clone()])?;
        target.connection_id = Some(c.id.clone());
        target.keepalive_secs = c.options.keepalive_secs;
        target.compression = c.options.compression;
        target.forward_agent = c.options.forward_agent.unwrap_or(false);
        Ok(target)
    }

    /// Construye el destino de una conexión del catálogo con su cadena de saltos. Un salto
    /// escrito como `usuario@host:puerto` prueba el agente y después la contraseña; sin
    /// usuario, hereda el de la conexión.
    pub fn from_resolved(resolved: &Resolved) -> Result<Self, SshError> {
        let mut previous: Option<Target> = None;
        for jump in &resolved.jumps {
            let mut hop = match jump {
                ResolvedJump::Connection(c) => Target::from_connection(c)?,
                ResolvedJump::Address(a) => {
                    let user = a.user.as_deref().unwrap_or(&resolved.connection.user);
                    Target::new(&a.host, a.port, user, vec![AuthMethod::Agent, AuthMethod::Password])?
                }
            };
            hop.jump = previous.take().map(Box::new);
            previous = Some(hop);
        }
        let mut target = Target::from_connection(&resolved.connection)?;
        target.jump = previous.map(Box::new);
        Ok(target)
    }

    fn hop(&self) -> Hop<'_> {
        Hop { connection_id: self.connection_id.as_deref(), host: &self.host, port: self.port, user: &self.user }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectOptions {
    /// Fichero `known_hosts` contra el que se verifica y en el que se guardan las claves aceptadas.
    pub known_hosts: PathBuf,
    /// Guardar los nombres de host con hash al aceptar una clave.
    pub hash_known_hosts: bool,
    /// Tiempo máximo para abrir la conexión e intercambiar claves, por salto.
    pub connect_timeout: Duration,
    /// Tiempo máximo de cada intento de autenticación.
    pub auth_timeout: Duration,
    /// Tiempo máximo de cada operación posterior (SFTP, abrir canales).
    pub operation_timeout: Duration,
    /// Socket del agente SSH en Unix; `None` usa el de `SSH_AUTH_SOCK`. En Windows se ignora.
    pub agent_socket: Option<PathBuf>,
}

impl ConnectOptions {
    pub fn new(known_hosts: impl Into<PathBuf>) -> Self {
        ConnectOptions {
            known_hosts: known_hosts.into(),
            hash_known_hosts: false,
            connect_timeout: Duration::from_secs(20),
            auth_timeout: Duration::from_secs(60),
            operation_timeout: Duration::from_secs(30),
            agent_socket: None,
        }
    }

    /// Opciones con el `~/.ssh/known_hosts` del usuario.
    pub fn with_default_known_hosts() -> Result<Self, SshError> {
        known_hosts::default_path().map(Self::new).map_err(|e| SshError::KnownHosts(e.code()))
    }
}

/// El salto (o el destino final) para el que se pide algo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hop<'a> {
    pub connection_id: Option<&'a str>,
    pub host: &'a str,
    pub port: u16,
    pub user: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostKeyPrompt {
    pub host: String,
    pub port: u16,
    pub key_type: String,
    /// Huella `SHA256:...` para que el usuario la compare.
    pub fingerprint: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostKeyDecision {
    /// Confiar y guardar la clave en `known_hosts`.
    AcceptAndSave,
    /// Confiar solo para esta conexión.
    AcceptOnce,
    Reject,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InteractivePrompt {
    pub text: String,
    /// `false` si la respuesta no debe verse al escribirla.
    pub echo: bool,
}

/// Preguntas al usuario durante la conexión. Todas tienen una respuesta por defecto segura:
/// rechazar la clave desconocida y no dar credenciales.
pub trait Prompter: Send + Sync {
    /// Clave de servidor que no está en `known_hosts`. Se llama desde un hilo interno.
    fn unknown_host_key(&self, _prompt: &HostKeyPrompt) -> HostKeyDecision {
        HostKeyDecision::Reject
    }

    /// Contraseña del usuario; `attempt` empieza en 0. `None` cancela.
    fn password(&self, _hop: &Hop<'_>, _attempt: u32) -> Option<Secret> {
        None
    }

    /// Frase de paso de una clave cifrada. `None` cancela.
    fn passphrase(&self, _hop: &Hop<'_>, _key_path: &Path, _attempt: u32) -> Option<Secret> {
        None
    }

    /// Preguntas de teclado interactivo; hay que devolver una respuesta por pregunta.
    fn keyboard_interactive(&self, _hop: &Hop<'_>, _name: &str, _instructions: &str, _prompts: &[InteractivePrompt]) -> Option<Vec<Secret>> {
        None
    }
}

/// `Prompter` que mira primero en un almacén de secretos: en el primer intento usa lo guardado
/// para la conexión y, si no hay o falla, pregunta al `Prompter` interior.
pub struct StoredPrompter<P: Prompter> {
    store: Arc<dyn SecretStore>,
    inner: P,
}

impl<P: Prompter> StoredPrompter<P> {
    pub fn new(store: Arc<dyn SecretStore>, inner: P) -> Self {
        StoredPrompter { store, inner }
    }

    fn stored(&self, hop: &Hop<'_>, kind: SecretKind, attempt: u32) -> Option<Secret> {
        if attempt != 0 {
            return None;
        }
        self.store.get(hop.connection_id?, kind).ok().flatten()
    }
}

impl<P: Prompter> Prompter for StoredPrompter<P> {
    fn unknown_host_key(&self, prompt: &HostKeyPrompt) -> HostKeyDecision {
        self.inner.unknown_host_key(prompt)
    }

    fn password(&self, hop: &Hop<'_>, attempt: u32) -> Option<Secret> {
        self.stored(hop, SecretKind::Password, attempt).or_else(|| self.inner.password(hop, attempt))
    }

    fn passphrase(&self, hop: &Hop<'_>, key_path: &Path, attempt: u32) -> Option<Secret> {
        self.stored(hop, SecretKind::Passphrase, attempt).or_else(|| self.inner.passphrase(hop, key_path, attempt))
    }

    fn keyboard_interactive(&self, hop: &Hop<'_>, name: &str, instructions: &str, prompts: &[InteractivePrompt]) -> Option<Vec<Secret>> {
        self.inner.keyboard_interactive(hop, name, instructions, prompts)
    }
}

/// Salida de un comando remoto.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ExecOutput {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// `None` si el servidor no lo comunicó o la salida se cortó por tamaño.
    pub exit_status: Option<u32>,
    /// La salida superó el límite y se cortó (el comando se abandona).
    pub truncated: bool,
}

pub(crate) struct Handler {
    host: String,
    port: u16,
    known_hosts: PathBuf,
    hash: bool,
    prompter: Arc<dyn Prompter>,
    failure: Arc<Mutex<Option<SshError>>>,
    prompting: Arc<AtomicBool>,
    fingerprint: Arc<Mutex<String>>,
    forward_agent: bool,
    agent_socket: Option<PathBuf>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Handler {
    fn decide(&self, key: &PublicKey) -> Result<(), SshError> {
        let known = |e: known_hosts::KnownHostsError| SshError::KnownHosts(e.code());
        let hosts = KnownHosts::load(&self.known_hosts).map_err(known)?;
        match hosts.verify(&self.host, self.port, key).map_err(known)? {
            Verdict::Known => Ok(()),
            Verdict::Revoked => Err(SshError::HostKeyRevoked),
            Verdict::Changed { old, new } => Err(SshError::HostKeyChanged {
                host: self.host.clone(),
                port: self.port,
                old: old.into_iter().map(|k| k.fingerprint).collect(),
                new: new.fingerprint,
            }),
            Verdict::Unknown { key_type, fingerprint } => {
                let prompt = HostKeyPrompt { host: self.host.clone(), port: self.port, key_type, fingerprint };
                self.prompting.store(true, Ordering::Relaxed);
                let decision = self.prompter.unknown_host_key(&prompt);
                self.prompting.store(false, Ordering::Relaxed);
                match decision {
                    HostKeyDecision::Reject => Err(SshError::HostKeyRejected),
                    HostKeyDecision::AcceptOnce => Ok(()),
                    HostKeyDecision::AcceptAndSave => {
                        let mut fresh = KnownHosts::load(&self.known_hosts).map_err(known)?;
                        fresh.add(&self.host, self.port, key, self.hash).map_err(known)?;
                        fresh.save(&self.known_hosts).map_err(known)
                    }
                }
            }
        }
    }
}

impl client::Handler for Handler {
    type Error = russh::Error;

    async fn check_server_key(&mut self, server_public_key: &PublicKeyOrCertificate) -> Result<bool, Self::Error> {
        let outcome = match server_public_key {
            PublicKeyOrCertificate::Certificate(_) => Err(SshError::HostKeyUnsupported),
            PublicKeyOrCertificate::PublicKey { key, .. } => {
                *lock(&self.fingerprint) = known_hosts::fingerprint(key);
                tokio::task::block_in_place(|| self.decide(key))
            }
        };
        match outcome {
            Ok(()) => Ok(true),
            Err(error) => {
                *lock(&self.failure) = Some(error);
                Ok(false)
            }
        }
    }

    /// El servidor abre un canal para hablar con el agente local (tras un `agent_forward` del
    /// shell). Solo se atiende si la conexión lo tiene activado; si no, se rechaza.
    async fn server_channel_open_agent_forward(
        &mut self,
        channel: russh::Channel<client::Msg>,
        reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        if !self.forward_agent {
            reply.reject(russh::ChannelOpenFailure::AdministrativelyProhibited).await;
            return Ok(());
        }
        match open_agent_stream(self.agent_socket.as_deref()).await {
            Some(mut agent) => {
                reply.accept().await;
                tokio::spawn(async move {
                    let mut remote = channel.into_stream();
                    let _ = tokio::io::copy_bidirectional(&mut remote, &mut agent).await;
                });
            }
            None => reply.reject(russh::ChannelOpenFailure::ConnectFailed).await,
        }
        Ok(())
    }
}

/// Conexión al agente SSH local para un canal reenviado: el socket indicado o `SSH_AUTH_SOCK`.
#[cfg(unix)]
async fn open_agent_stream(socket: Option<&Path>) -> Option<tokio::net::UnixStream> {
    let path = match socket {
        Some(path) => path.to_path_buf(),
        None => PathBuf::from(std::env::var_os("SSH_AUTH_SOCK").filter(|v| !v.is_empty())?),
    };
    tokio::net::UnixStream::connect(path).await.ok()
}

#[cfg(not(unix))]
async fn open_agent_stream(_socket: Option<&Path>) -> Option<tokio::io::DuplexStream> {
    None
}

pub(crate) struct Inner {
    pub(crate) handle: client::Handle<Handler>,
    /// Sesión del bastión por la que pasa esta; hay que mantenerla viva.
    _via: Option<Arc<Inner>>,
    pub(crate) rt: Arc<Runtime>,
    pub(crate) operation_timeout: Duration,
    fingerprint: String,
    pub(crate) forward_agent: bool,
}

impl Inner {
    pub(crate) fn limits(&self) -> Limits<'static> {
        Limits::timeout(self.operation_timeout)
    }
}

/// Una conexión SSH autenticada. Clonarla comparte la conexión; se cierra al soltar la última
/// copia (y todo lo que se abrió sobre ella) o con `close`.
#[derive(Clone)]
pub struct Session {
    pub(crate) inner: Arc<Inner>,
}

pub(crate) fn map_russh(error: russh::Error) -> SshError {
    use russh::Error as E;
    match error {
        E::ConnectionTimeout | E::KeepaliveTimeout | E::InactivityTimeout | E::Elapsed(_) => SshError::Timeout,
        E::Disconnect | E::HUP | E::SendError | E::IO(_) => SshError::ConnectionLost,
        E::NoCommonAlgo { .. } => SshError::NoCommonAlgorithm,
        E::ChannelOpenFailure(_) | E::RequestDenied => SshError::ChannelRefused,
        E::UnknownKey => SshError::HostKeyRejected,
        E::NotAuthenticated | E::NoAuthMethod => SshError::AuthFailed,
        _ => SshError::Protocol,
    }
}

type DynAgent = AgentClient<Box<dyn AgentStream + Send + Unpin>>;

#[cfg(unix)]
async fn connect_agent(socket: Option<&Path>) -> Result<DynAgent, SshError> {
    let agent = match socket {
        Some(path) => AgentClient::connect_uds(path).await,
        None => AgentClient::connect_env().await,
    };
    agent.map(AgentClient::dynamic).map_err(|_| SshError::AgentUnavailable)
}

#[cfg(windows)]
async fn connect_agent(_socket: Option<&Path>) -> Result<DynAgent, SshError> {
    if let Ok(agent) = AgentClient::connect_named_pipe(r"\\.\pipe\openssh-ssh-agent").await {
        return Ok(agent.dynamic());
    }
    AgentClient::connect_pageant().await.map(AgentClient::dynamic).map_err(|_| SshError::AgentUnavailable)
}

#[cfg(not(any(unix, windows)))]
async fn connect_agent(_socket: Option<&Path>) -> Result<DynAgent, SshError> {
    Err(SshError::AgentUnavailable)
}

/// Resultado de un intento: autenticado, o rechazado con lo que el servidor aún admite.
enum Attempt {
    Success,
    Rejected { password_allowed: bool },
}

fn attempt_of(result: AuthResult) -> Attempt {
    match result {
        AuthResult::Success => Attempt::Success,
        AuthResult::Failure { remaining_methods, .. } => Attempt::Rejected { password_allowed: remaining_methods.contains(&MethodKind::Password) },
    }
}

struct Authenticator<'a> {
    rt: &'a Runtime,
    handle: &'a mut client::Handle<Handler>,
    target: &'a Target,
    options: &'a ConnectOptions,
    prompter: &'a dyn Prompter,
    cancel: &'a AtomicBool,
}

impl<'a> Authenticator<'a> {
    fn limits(&self) -> Limits<'a> {
        Limits::timeout(self.options.auth_timeout).with_cancel(self.cancel)
    }

    fn agent(&mut self) -> Result<Attempt, SshError> {
        let user = self.target.user.clone();
        let limits = self.limits();
        let handle = &mut *self.handle;
        let socket = self.options.agent_socket.as_deref();
        runtime::block(self.rt, limits, async move {
            let mut agent = connect_agent(socket).await?;
            let identities = agent.request_identities().await.map_err(|_| SshError::AgentUnavailable)?;
            let rsa_hash = handle.best_supported_rsa_hash().await.map_err(map_russh)?.flatten();
            for identity in identities.into_iter().take(MAX_AGENT_IDENTITIES) {
                let AgentIdentity::PublicKey { key, .. } = identity else { continue };
                let hash = if key.algorithm().is_rsa() { rsa_hash } else { None };
                if let Ok(AuthResult::Success) = handle.authenticate_publickey_with(user.clone(), key, hash, &mut agent).await {
                    return Ok(Attempt::Success);
                }
                if handle.is_closed() {
                    return Err(SshError::ConnectionLost);
                }
            }
            Ok(Attempt::Rejected { password_allowed: true })
        })?
    }

    fn load_key(&self, path: &Path) -> Result<russh::keys::PrivateKey, SshError> {
        let path = fsutil::expand_home(path);
        let bytes = fsutil::read_capped(&path, MAX_KEY_FILE_BYTES).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => SshError::KeyNotFound,
            std::io::ErrorKind::InvalidData => SshError::KeyInvalid,
            _ => SshError::Io(e.kind().to_string()),
        })?;
        let text = Zeroizing::new(String::from_utf8(bytes).map_err(|e| {
            let _ = Zeroizing::new(e.into_bytes());
            SshError::KeyInvalid
        })?);
        match russh::keys::decode_secret_key(&text, None) {
            Ok(key) => return Ok(key),
            Err(russh::keys::Error::KeyIsEncrypted) => {}
            Err(_) => return Err(SshError::KeyInvalid),
        }
        for attempt in 0..MAX_SECRET_ATTEMPTS {
            let passphrase = self.prompter.passphrase(&self.target.hop(), &path, attempt).ok_or(SshError::AuthCancelled)?;
            if let Ok(key) = russh::keys::decode_secret_key(&text, Some(passphrase.expose())) {
                return Ok(key);
            }
            if self.cancel.load(Ordering::Relaxed) {
                return Err(SshError::Cancelled);
            }
        }
        Err(SshError::KeyPassphraseWrong)
    }

    fn key_file(&mut self, path: &Path) -> Result<Attempt, SshError> {
        let key = Arc::new(self.load_key(path)?);
        let user = self.target.user.clone();
        let limits = self.limits();
        let handle = &mut *self.handle;
        runtime::block(self.rt, limits, async move {
            let rsa_hash = handle.best_supported_rsa_hash().await.map_err(map_russh)?.flatten();
            let hash = if key.algorithm().is_rsa() { rsa_hash } else { None };
            handle.authenticate_publickey(user, PrivateKeyWithHashAlg::new(key, hash)).await.map(attempt_of).map_err(map_russh)
        })?
    }

    fn password(&mut self) -> Result<Attempt, SshError> {
        for attempt in 0..MAX_SECRET_ATTEMPTS {
            let secret = self.prompter.password(&self.target.hop(), attempt).ok_or(SshError::AuthCancelled)?;
            let user = self.target.user.clone();
            let limits = self.limits();
            let handle = &mut *self.handle;
            let result = runtime::block(self.rt, limits, async move { handle.authenticate_password(user, secret.expose()).await })?;
            match attempt_of(result.map_err(map_russh)?) {
                Attempt::Success => return Ok(Attempt::Success),
                Attempt::Rejected { password_allowed: false } => return Ok(Attempt::Rejected { password_allowed: false }),
                Attempt::Rejected { .. } => {}
            }
        }
        Ok(Attempt::Rejected { password_allowed: true })
    }

    fn keyboard_interactive(&mut self) -> Result<Attempt, SshError> {
        let user = self.target.user.clone();
        let limits = self.limits();
        let handle = &mut *self.handle;
        let mut reply = runtime::block(self.rt, limits, async move { handle.authenticate_keyboard_interactive_start(user, None).await })?.map_err(map_russh)?;
        for _ in 0..MAX_INTERACTIVE_ROUNDS {
            let (name, instructions, prompts) = match reply {
                KeyboardInteractiveAuthResponse::Success => return Ok(Attempt::Success),
                KeyboardInteractiveAuthResponse::Failure { remaining_methods, .. } => {
                    return Ok(Attempt::Rejected { password_allowed: remaining_methods.contains(&MethodKind::Password) });
                }
                KeyboardInteractiveAuthResponse::InfoRequest { name, instructions, prompts } => (name, instructions, prompts),
            };
            let prompts: Vec<InteractivePrompt> = prompts.into_iter().map(|p| InteractivePrompt { text: p.prompt, echo: p.echo }).collect();
            let answers = if prompts.is_empty() {
                Vec::new()
            } else {
                let answers = self.prompter.keyboard_interactive(&self.target.hop(), &name, &instructions, &prompts).ok_or(SshError::AuthCancelled)?;
                if answers.len() != prompts.len() {
                    return Err(SshError::AuthCancelled);
                }
                answers
            };
            let limits = self.limits();
            let handle = &mut *self.handle;
            reply = runtime::block(self.rt, limits, async move {
                let responses = answers.iter().map(|a| a.expose().to_string()).collect();
                handle.authenticate_keyboard_interactive_respond(responses).await
            })?
            .map_err(map_russh)?;
        }
        Err(SshError::Protocol)
    }

    fn run(&mut self) -> Result<(), SshError> {
        if self.target.auth.is_empty() {
            return Err(SshError::InvalidTarget("auth"));
        }
        let mut first_error = None;
        let mut rejected = false;
        for method in &self.target.auth {
            let attempt = match method {
                AuthMethod::Agent => self.agent(),
                AuthMethod::KeyFile { path } => self.key_file(path),
                AuthMethod::Password => self.password(),
                AuthMethod::KeyboardInteractive => self.keyboard_interactive(),
            };
            match attempt {
                Ok(Attempt::Success) => return Ok(()),
                Ok(Attempt::Rejected { .. }) => rejected = true,
                Err(error @ (SshError::AgentUnavailable | SshError::KeyNotFound | SshError::KeyInvalid | SshError::KeyPassphraseWrong)) => {
                    first_error.get_or_insert(error);
                }
                // Un servidor que ya rechazó credenciales suele cortar en vez de seguir contestando.
                Err(SshError::ConnectionLost) if rejected => return Err(SshError::AuthFailed),
                Err(error) => return Err(error),
            }
        }
        Err(if self.target.auth.len() == 1 { first_error.unwrap_or(SshError::AuthFailed) } else { SshError::AuthFailed })
    }
}

/// Pone por delante los algoritmos de clave de host que ya se conocen para este servidor, de
/// modo que presente una clave comparable con la guardada.
fn preferred_host_keys(known: &[Algorithm]) -> Vec<Algorithm> {
    let defaults = russh::Preferred::DEFAULT.key;
    let is_known = |a: &Algorithm| known.iter().any(|k| k == a || (k.clone().is_rsa() && a.clone().is_rsa()));
    let mut ordered: Vec<Algorithm> = defaults.iter().filter(|a| is_known(a)).cloned().collect();
    ordered.extend(defaults.iter().filter(|a| !is_known(a)).cloned());
    ordered
}

fn client_config(target: &Target, options: &ConnectOptions) -> client::Config {
    let mut config = client::Config { nodelay: true, ..Default::default() };
    if target.keepalive_secs > 0 {
        config.keepalive_interval = Some(Duration::from_secs(u64::from(target.keepalive_secs)));
        config.keepalive_max = 3;
    }
    if target.compression {
        config.preferred.compression = Cow::Borrowed(&[russh::compression::ZLIB_LEGACY, russh::compression::ZLIB, russh::compression::NONE]);
    } else {
        config.preferred.compression = Cow::Borrowed(&[russh::compression::NONE]);
    }
    let known = KnownHosts::load(&options.known_hosts).map(|hosts| hosts.algorithms_for(&target.host, target.port)).unwrap_or_default();
    if !known.is_empty() {
        config.preferred.key = Cow::Owned(preferred_host_keys(&known));
    }
    config
}

struct Connector<'a> {
    rt: &'a Arc<Runtime>,
    options: &'a ConnectOptions,
    prompter: &'a Arc<dyn Prompter>,
    cancel: &'a AtomicBool,
}

impl Connector<'_> {
    fn connect(&self, target: &Target, depth: usize) -> Result<Arc<Inner>, SshError> {
        if depth > catalog::MAX_JUMPS {
            return Err(SshError::InvalidTarget("too_many_jumps"));
        }
        let via = match &target.jump {
            Some(jump) => Some(self.connect(jump, depth + 1).map_err(|e| SshError::Jump(Box::new(e)))?),
            None => None,
        };

        let failure = Arc::new(Mutex::new(None));
        let prompting = Arc::new(AtomicBool::new(false));
        let fingerprint = Arc::new(Mutex::new(String::new()));
        let handler = Handler {
            host: target.host.clone(),
            port: target.port,
            known_hosts: self.options.known_hosts.clone(),
            hash: self.options.hash_known_hosts,
            prompter: self.prompter.clone(),
            failure: failure.clone(),
            prompting: prompting.clone(),
            fingerprint: fingerprint.clone(),
            forward_agent: target.forward_agent,
            agent_socket: self.options.agent_socket.clone(),
        };
        let config = Arc::new(client_config(target, self.options));
        let limits = Limits::timeout(self.options.connect_timeout).with_cancel(self.cancel).with_pause(&prompting);
        let (host, port) = (target.host.clone(), target.port);
        let via_ref = via.as_deref();
        let connected = runtime::block(self.rt, limits, async move {
            match via_ref {
                Some(via) => {
                    let channel = via
                        .handle
                        .channel_open_direct_tcpip(host, u32::from(port), "127.0.0.1", 0)
                        .await
                        .map_err(|e| match e {
                            russh::Error::ChannelOpenFailure(_) => SshError::Unreachable,
                            other => map_russh(other),
                        })?;
                    client::connect_stream(config, channel.into_stream(), handler).await.map_err(map_russh)
                }
                None => {
                    let socket = tokio::net::TcpStream::connect((host.as_str(), port)).await.map_err(|_| SshError::Unreachable)?;
                    let _ = socket.set_nodelay(true);
                    client::connect_stream(config, socket, handler).await.map_err(map_russh)
                }
            }
        });
        let mut handle = match connected {
            Ok(Ok(handle)) => handle,
            Ok(Err(error)) | Err(error) => return Err(lock(&failure).take().unwrap_or(error)),
        };

        let prompter: &dyn Prompter = self.prompter.as_ref();
        Authenticator { rt: self.rt, handle: &mut handle, target, options: self.options, prompter, cancel: self.cancel }.run()?;
        let fingerprint = lock(&fingerprint).clone();
        Ok(Arc::new(Inner { handle, _via: via, rt: self.rt.clone(), operation_timeout: self.options.operation_timeout, fingerprint, forward_agent: target.forward_agent }))
    }
}

impl Session {
    /// Conecta y autentica, atravesando los saltos de `target.jump`. Bloquea el hilo que llama;
    /// `cancel` la interrumpe.
    pub fn connect(target: &Target, options: &ConnectOptions, prompter: Arc<dyn Prompter>, cancel: &AtomicBool) -> Result<Session, SshError> {
        let rt = runtime::new_runtime()?;
        let connector = Connector { rt: &rt, options, prompter: &prompter, cancel };
        connector.connect(target, 0).map(|inner| Session { inner })
    }

    pub fn is_closed(&self) -> bool {
        self.inner.handle.is_closed()
    }

    /// Huella `SHA256:...` de la clave con la que se identificó el servidor.
    pub fn host_key_fingerprint(&self) -> &str {
        &self.inner.fingerprint
    }

    /// Cierra la conexión avisando al servidor. Lo abierto sobre ella deja de funcionar.
    pub fn close(&self) {
        let handle = &self.inner.handle;
        let _ = runtime::block(&self.inner.rt, Limits::timeout(Duration::from_secs(2)), async move {
            let _ = handle.disconnect(russh::Disconnect::ByApplication, "", "en").await;
        });
    }

    /// Ejecuta `command` (lo interpreta el shell remoto: quien llama responde de citar bien sus
    /// argumentos, véase `sftp::shell_quote`) y captura hasta `max_output` bytes de cada salida.
    pub fn exec(&self, command: &[u8], max_output: usize, timeout: Duration, cancel: &AtomicBool) -> Result<ExecOutput, SshError> {
        let limits = Limits::timeout(timeout).with_cancel(cancel);
        runtime::block(&self.inner.rt, limits, exec_capture(&self.inner.handle, command.to_vec(), max_output))?
    }
}

pub(crate) async fn exec_capture(handle: &client::Handle<Handler>, command: Vec<u8>, max_output: usize) -> Result<ExecOutput, SshError> {
    let mut channel = handle.channel_open_session().await.map_err(map_russh)?;
    channel.exec(true, command).await.map_err(map_russh)?;
    let mut out = ExecOutput::default();
    let push = |buffer: &mut Vec<u8>, data: &[u8]| {
        let room = max_output.saturating_sub(buffer.len());
        buffer.extend_from_slice(&data[..data.len().min(room)]);
        data.len() > room
    };
    while let Some(message) = channel.wait().await {
        let overflow = match message {
            ChannelMsg::Data { data } => push(&mut out.stdout, &data),
            ChannelMsg::ExtendedData { data, ext: 1 } => push(&mut out.stderr, &data),
            ChannelMsg::ExitStatus { exit_status } => {
                out.exit_status = Some(exit_status);
                false
            }
            ChannelMsg::Failure => return Err(SshError::ChannelRefused),
            ChannelMsg::Close => break,
            _ => false,
        };
        if overflow {
            out.truncated = true;
            out.exit_status = None;
            let _ = channel.close().await;
            break;
        }
    }
    Ok(out)
}
