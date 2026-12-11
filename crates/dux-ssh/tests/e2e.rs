//! Pruebas de extremo a extremo contra un servidor SSH/SFTP levantado en la propia prueba.
#![cfg(unix)]

mod support;

use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use dux_core::EntryKind;
use dux_ssh::SshError;
use dux_ssh::catalog::{AuthMethod, Catalog, Connection, Jump};
use dux_ssh::client::{ConnectOptions, Hop, HostKeyDecision, HostKeyPrompt, InteractivePrompt, Prompter, Session, StoredPrompter, Target};
use dux_ssh::keys::{self, SendKeyOutcome};
use dux_ssh::known_hosts::{self, KnownHosts, Verdict};
use dux_ssh::secrets::{MemoryStore, Secret, SecretKind, SecretStore};
use dux_ssh::sftp::SftpVfs;
use dux_ssh::terminal::{TerminalEvent, TerminalOptions};
use dux_ssh::transfer::{self, ConflictPolicy, Phase, TransferOptions, TransferProgress};
use dux_vfs::{Vfs, VfsError, WriteOptions};
use support::{KBD_ANSWER, KBD_PROMPT, PASSWORD, ServerOptions, TestServer, USER, new_key};

const SHA256_HOLA: &str = "b221d9dbb083a7f33428d7c2a3c3198ae925614d70210e28716ccaa7cd4ddb79";
const MD5_HOLA: &str = "4d186321c1a7f0f354b297e8914ab240";

struct TestPrompt {
    decision: HostKeyDecision,
    passwords: Mutex<Vec<Option<String>>>,
    passphrase: Option<String>,
    answer: Option<String>,
    host_prompts: Mutex<Vec<HostKeyPrompt>>,
    interactive: Mutex<Vec<(String, String, Vec<InteractivePrompt>)>>,
    password_calls: AtomicU32,
    passphrase_calls: AtomicU32,
}

impl TestPrompt {
    fn new(decision: HostKeyDecision) -> Self {
        TestPrompt {
            decision,
            passwords: Mutex::new(vec![Some(PASSWORD.to_string())]),
            passphrase: None,
            answer: Some(KBD_ANSWER.to_string()),
            host_prompts: Mutex::new(Vec::new()),
            interactive: Mutex::new(Vec::new()),
            password_calls: AtomicU32::new(0),
            passphrase_calls: AtomicU32::new(0),
        }
    }

    fn accept() -> Arc<Self> {
        Arc::new(Self::new(HostKeyDecision::AcceptAndSave))
    }

    /// Contraseñas que se darán en intentos sucesivos (`None` = el usuario cancela); la última
    /// se repite.
    fn with_passwords(passwords: &[Option<&str>]) -> Arc<Self> {
        let mut prompt = Self::new(HostKeyDecision::AcceptAndSave);
        prompt.passwords = Mutex::new(passwords.iter().map(|p| p.map(str::to_string)).collect());
        Arc::new(prompt)
    }
}

impl Prompter for TestPrompt {
    fn unknown_host_key(&self, prompt: &HostKeyPrompt) -> HostKeyDecision {
        self.host_prompts.lock().unwrap().push(prompt.clone());
        self.decision
    }

    fn password(&self, _hop: &Hop<'_>, attempt: u32) -> Option<Secret> {
        self.password_calls.fetch_add(1, Ordering::Relaxed);
        let passwords = self.passwords.lock().unwrap();
        let index = (attempt as usize).min(passwords.len().checked_sub(1)?);
        passwords[index].clone().map(Secret::new)
    }

    fn passphrase(&self, _hop: &Hop<'_>, _key_path: &Path, _attempt: u32) -> Option<Secret> {
        self.passphrase_calls.fetch_add(1, Ordering::Relaxed);
        self.passphrase.clone().map(Secret::new)
    }

    fn keyboard_interactive(&self, _hop: &Hop<'_>, name: &str, instructions: &str, prompts: &[InteractivePrompt]) -> Option<Vec<Secret>> {
        self.interactive.lock().unwrap().push((name.to_string(), instructions.to_string(), prompts.to_vec()));
        self.answer.clone().map(|a| prompts.iter().map(|_| Secret::new(a.clone())).collect())
    }
}

struct Env {
    tmp: tempfile::TempDir,
    root: PathBuf,
    known_hosts: PathBuf,
    server: TestServer,
}

impl Env {
    fn with(configure: impl FnOnce(&mut ServerOptions, &Path)) -> Env {
        let tmp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(tmp.path()).unwrap().join("raiz");
        fs::create_dir(&root).unwrap();
        let mut options = ServerOptions::new(&root);
        configure(&mut options, tmp.path());
        let known_hosts = tmp.path().join("known_hosts");
        Env { server: TestServer::start(options), root, known_hosts, tmp }
    }

    fn new() -> Env {
        Self::with(|_, _| {})
    }

    fn options(&self) -> ConnectOptions {
        let mut options = ConnectOptions::new(&self.known_hosts);
        options.connect_timeout = Duration::from_secs(10);
        options.operation_timeout = Duration::from_secs(10);
        options
    }

    fn target(&self, auth: AuthMethod) -> Target {
        Target::new("127.0.0.1", self.server.port, USER, vec![auth]).unwrap()
    }

    fn connect_with(&self, auth: AuthMethod, prompt: Arc<TestPrompt>) -> Result<Session, SshError> {
        Session::connect(&self.target(auth), &self.options(), prompt, &AtomicBool::new(false))
    }

    fn session(&self) -> Session {
        self.connect_with(AuthMethod::Password, TestPrompt::accept()).unwrap()
    }

    fn vfs(&self) -> SftpVfs {
        self.session().sftp().unwrap()
    }
}

fn no_cancel() -> AtomicBool {
    AtomicBool::new(false)
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

fn pattern(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8).collect()
}

fn err<T>(result: Result<T, SshError>) -> SshError {
    match result {
        Ok(_) => panic!("se esperaba un error"),
        Err(error) => error,
    }
}

// ---------------------------------------------------------------- clave del servidor

#[test]
fn una_clave_desconocida_se_consulta_y_al_aceptarla_queda_guardada() {
    let env = Env::new();
    let prompt = TestPrompt::accept();
    let session = env.connect_with(AuthMethod::Password, prompt.clone()).unwrap();

    let expected = known_hosts::fingerprint(&env.server.host_key);
    let asked = prompt.host_prompts.lock().unwrap().clone();
    assert_eq!(asked, vec![HostKeyPrompt { host: "127.0.0.1".into(), port: env.server.port, key_type: "ssh-ed25519".into(), fingerprint: expected.clone() }]);
    assert_eq!(session.host_key_fingerprint(), expected);
    assert!(!session.is_closed());

    let saved = fs::read_to_string(&env.known_hosts).unwrap();
    assert!(saved.starts_with(&format!("[127.0.0.1]:{} ssh-ed25519 ", env.server.port)), "{saved}");
    assert_eq!(fs::metadata(&env.known_hosts).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(KnownHosts::load(&env.known_hosts).unwrap().verify("127.0.0.1", env.server.port, &env.server.host_key).unwrap(), Verdict::Known);

    let strict = Arc::new(TestPrompt::new(HostKeyDecision::Reject));
    env.connect_with(AuthMethod::Password, strict.clone()).unwrap();
    assert!(strict.host_prompts.lock().unwrap().is_empty(), "una clave conocida no se pregunta");
}

#[test]
fn rechazar_una_clave_desconocida_corta_antes_de_autenticar() {
    let env = Env::new();
    let prompt = Arc::new(TestPrompt::new(HostKeyDecision::Reject));
    assert_eq!(err(env.connect_with(AuthMethod::Password, prompt.clone())), SshError::HostKeyRejected);
    assert_eq!(prompt.host_prompts.lock().unwrap().len(), 1);
    assert_eq!(prompt.password_calls.load(Ordering::Relaxed), 0);
    assert_eq!(env.server.stats.password_attempts.load(Ordering::Relaxed), 0);
    assert!(!env.known_hosts.exists());
}

#[test]
fn sin_respuesta_del_usuario_una_clave_desconocida_se_rechaza() {
    struct Mudo;
    impl Prompter for Mudo {}
    let env = Env::new();
    let result = Session::connect(&env.target(AuthMethod::Password), &env.options(), Arc::new(Mudo), &no_cancel());
    assert_eq!(err(result), SshError::HostKeyRejected);
}

#[test]
fn aceptar_una_vez_no_guarda_la_clave() {
    let env = Env::new();
    let prompt = Arc::new(TestPrompt::new(HostKeyDecision::AcceptOnce));
    env.connect_with(AuthMethod::Password, prompt.clone()).unwrap();
    assert!(!env.known_hosts.exists());
    env.connect_with(AuthMethod::Password, prompt.clone()).unwrap();
    assert_eq!(prompt.host_prompts.lock().unwrap().len(), 2);
}

#[test]
fn una_clave_cambiada_bloquea_la_conexion_sin_preguntar() {
    let env = Env::new();
    let old_key = new_key().public_key().clone();
    let mut hosts = KnownHosts::default();
    hosts.add("127.0.0.1", env.server.port, &old_key, false).unwrap();
    hosts.save(&env.known_hosts).unwrap();
    let before = fs::read_to_string(&env.known_hosts).unwrap();

    let prompt = TestPrompt::accept();
    let error = err(env.connect_with(AuthMethod::Password, prompt.clone()));
    assert_eq!(
        error,
        SshError::HostKeyChanged {
            host: "127.0.0.1".into(),
            port: env.server.port,
            old: vec![known_hosts::fingerprint(&old_key)],
            new: known_hosts::fingerprint(&env.server.host_key),
        }
    );
    assert_eq!(error.code(), "host_key_changed");
    assert!(prompt.host_prompts.lock().unwrap().is_empty(), "un cambio de clave nunca se pregunta");
    assert_eq!(prompt.password_calls.load(Ordering::Relaxed), 0);
    assert_eq!(env.server.stats.password_attempts.load(Ordering::Relaxed), 0);
    assert_eq!(fs::read_to_string(&env.known_hosts).unwrap(), before);
}

#[test]
fn una_clave_cambiada_guardada_con_hash_tambien_bloquea() {
    let env = Env::new();
    let mut hosts = KnownHosts::default();
    hosts.add("127.0.0.1", env.server.port, new_key().public_key(), true).unwrap();
    hosts.save(&env.known_hosts).unwrap();
    assert!(matches!(err(env.connect_with(AuthMethod::Password, TestPrompt::accept())), SshError::HostKeyChanged { .. }));
}

#[test]
fn una_clave_revocada_se_rechaza() {
    let env = Env::new();
    let blob = fs::read_to_string({
        let mut hosts = KnownHosts::default();
        hosts.add("x", 22, &env.server.host_key, false).unwrap();
        let path = env.tmp.path().join("aux");
        hosts.save(&path).unwrap();
        path
    })
    .unwrap();
    let key_fields = blob.trim().split_once(' ').unwrap().1;
    fs::write(&env.known_hosts, format!("@revoked * {key_fields}\n")).unwrap();
    assert_eq!(err(env.connect_with(AuthMethod::Password, TestPrompt::accept())), SshError::HostKeyRevoked);
}

#[test]
fn con_hash_activado_la_clave_aceptada_se_guarda_sin_el_nombre() {
    let env = Env::new();
    let mut options = env.options();
    options.hash_known_hosts = true;
    Session::connect(&env.target(AuthMethod::Password), &options, TestPrompt::accept(), &no_cancel()).unwrap();
    let saved = fs::read_to_string(&env.known_hosts).unwrap();
    assert!(saved.starts_with("|1|") && !saved.contains("127.0.0.1"), "{saved}");
    let strict = Arc::new(TestPrompt::new(HostKeyDecision::Reject));
    Session::connect(&env.target(AuthMethod::Password), &options, strict, &no_cancel()).unwrap();
}

// ---------------------------------------------------------------- autenticación

#[test]
fn la_contrasena_correcta_autentica_y_la_incorrecta_falla_tras_tres_intentos() {
    let env = Env::new();
    env.connect_with(AuthMethod::Password, TestPrompt::accept()).unwrap();

    let wrong = TestPrompt::with_passwords(&[Some("mala")]);
    let error = err(env.connect_with(AuthMethod::Password, wrong.clone()));
    assert_eq!(error, SshError::AuthFailed);
    assert_eq!(error.code(), "auth_failed");
    assert_eq!(wrong.password_calls.load(Ordering::Relaxed), 3);
}

#[test]
fn tras_una_contrasena_incorrecta_se_vuelve_a_pedir() {
    let env = Env::new();
    let prompt = TestPrompt::with_passwords(&[Some("mala"), Some(PASSWORD)]);
    env.connect_with(AuthMethod::Password, prompt.clone()).unwrap();
    assert_eq!(prompt.password_calls.load(Ordering::Relaxed), 2);
}

#[test]
fn no_dar_la_contrasena_cancela_la_autenticacion() {
    let env = Env::new();
    assert_eq!(err(env.connect_with(AuthMethod::Password, TestPrompt::with_passwords(&[None]))), SshError::AuthCancelled);
}

#[test]
fn la_contrasena_se_toma_del_almacen_de_secretos_por_id_de_conexion() {
    let env = Env::new();
    let store = Arc::new(MemoryStore::new());
    store.set("conexion-1", SecretKind::Password, &Secret::new(PASSWORD)).unwrap();
    let inner = TestPrompt::new(HostKeyDecision::AcceptAndSave);
    let prompt = Arc::new(StoredPrompter::new(store.clone(), inner));

    let mut target = env.target(AuthMethod::Password);
    target.connection_id = Some("conexion-1".into());
    Session::connect(&target, &env.options(), prompt, &no_cancel()).unwrap();

    store.set("conexion-2", SecretKind::Password, &Secret::new("guardada-mala")).unwrap();
    let inner = TestPrompt::new(HostKeyDecision::AcceptAndSave);
    let prompt = Arc::new(StoredPrompter::new(store, inner));
    target.connection_id = Some("conexion-2".into());
    Session::connect(&target, &env.options(), prompt, &no_cancel()).unwrap();
    assert_eq!(env.server.stats.password_attempts.load(Ordering::Relaxed), 3);
}

fn key_env(passphrase: Option<&str>) -> (Env, PathBuf) {
    let tmp_keys = tempfile::tempdir().unwrap().keep();
    let secret = passphrase.map(Secret::new);
    let key = keys::generate_ed25519(&tmp_keys, "id_prueba", "prueba", secret.as_ref()).unwrap();
    let public = russh::keys::PublicKey::from_openssh(&key.public_line).unwrap();
    let env = Env::with(|options, _| {
        options.password = false;
        options.authorized = vec![public];
    });
    (env, tmp_keys.join("id_prueba"))
}

#[test]
fn una_clave_en_fichero_sin_frase_de_paso_autentica() {
    let (env, path) = key_env(None);
    let prompt = TestPrompt::accept();
    env.connect_with(AuthMethod::KeyFile { path }, prompt.clone()).unwrap();
    assert_eq!(prompt.passphrase_calls.load(Ordering::Relaxed), 0);
}

#[test]
fn una_clave_cifrada_pide_la_frase_de_paso() {
    let (env, path) = key_env(Some("frase de paso"));
    let mut prompt = TestPrompt::new(HostKeyDecision::AcceptAndSave);
    prompt.passphrase = Some("frase de paso".into());
    let prompt = Arc::new(prompt);
    env.connect_with(AuthMethod::KeyFile { path: path.clone() }, prompt.clone()).unwrap();
    assert_eq!(prompt.passphrase_calls.load(Ordering::Relaxed), 1);

    let mut wrong = TestPrompt::new(HostKeyDecision::AcceptAndSave);
    wrong.passphrase = Some("otra".into());
    let wrong = Arc::new(wrong);
    assert_eq!(err(env.connect_with(AuthMethod::KeyFile { path: path.clone() }, wrong.clone())), SshError::KeyPassphraseWrong);
    assert_eq!(wrong.passphrase_calls.load(Ordering::Relaxed), 3);

    assert_eq!(err(env.connect_with(AuthMethod::KeyFile { path }, TestPrompt::accept())), SshError::AuthCancelled);
}

#[test]
fn una_clave_no_autorizada_inexistente_o_invalida_falla_con_su_codigo() {
    let (env, _) = key_env(None);
    let other_dir = env.tmp.path().join("otras");
    keys::generate_ed25519(&other_dir, "id_otra", "", None).unwrap();
    assert_eq!(err(env.connect_with(AuthMethod::KeyFile { path: other_dir.join("id_otra") }, TestPrompt::accept())), SshError::AuthFailed);
    assert_eq!(err(env.connect_with(AuthMethod::KeyFile { path: other_dir.join("no-existe") }, TestPrompt::accept())), SshError::KeyNotFound);
    fs::write(other_dir.join("basura"), b"esto no es una clave").unwrap();
    assert_eq!(err(env.connect_with(AuthMethod::KeyFile { path: other_dir.join("basura") }, TestPrompt::accept())), SshError::KeyInvalid);
}

#[test]
fn el_teclado_interactivo_pasa_las_preguntas_y_autentica() {
    let env = Env::with(|options, _| {
        options.password = false;
        options.keyboard_interactive = true;
    });
    let prompt = TestPrompt::accept();
    env.connect_with(AuthMethod::KeyboardInteractive, prompt.clone()).unwrap();
    let asked = prompt.interactive.lock().unwrap().clone();
    assert_eq!(asked, vec![("Prueba".to_string(), "Introduce el código".to_string(), vec![InteractivePrompt { text: KBD_PROMPT.into(), echo: false }])]);

    let mut wrong = TestPrompt::new(HostKeyDecision::AcceptAndSave);
    wrong.answer = Some("000000".into());
    assert_eq!(err(env.connect_with(AuthMethod::KeyboardInteractive, Arc::new(wrong))), SshError::AuthFailed);

    let mut silent = TestPrompt::new(HostKeyDecision::AcceptAndSave);
    silent.answer = None;
    assert_eq!(err(env.connect_with(AuthMethod::KeyboardInteractive, Arc::new(silent))), SshError::AuthCancelled);
}

#[test]
fn un_metodo_que_el_servidor_no_admite_falla_y_se_prueba_el_siguiente() {
    let env = Env::new();
    assert_eq!(err(env.connect_with(AuthMethod::KeyboardInteractive, TestPrompt::accept())), SshError::AuthFailed);

    let mut target = env.target(AuthMethod::KeyboardInteractive);
    target.auth.push(AuthMethod::Password);
    Session::connect(&target, &env.options(), TestPrompt::accept(), &no_cancel()).unwrap();
}

#[test]
fn sin_agente_la_autenticacion_por_agente_da_agent_unavailable() {
    let env = Env::new();
    let mut options = env.options();
    options.agent_socket = Some(env.tmp.path().join("no-hay-agente.sock"));
    let result = Session::connect(&env.target(AuthMethod::Agent), &options, TestPrompt::accept(), &no_cancel());
    let error = err(result);
    assert_eq!(error, SshError::AgentUnavailable);
    assert_eq!(error.code(), "agent_unavailable");
}

struct Agent {
    child: std::process::Child,
    socket: PathBuf,
}

impl Drop for Agent {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start_agent(dir: &Path, key: Option<&Path>) -> Option<Agent> {
    use std::process::{Command, Stdio};
    let socket = dir.join("agente.sock");
    let child = Command::new("ssh-agent").arg("-D").arg("-a").arg(&socket).stdout(Stdio::null()).stderr(Stdio::null()).spawn().ok()?;
    let agent = Agent { child, socket };
    for _ in 0..100 {
        if agent.socket.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    if let Some(key) = key {
        let added = Command::new("ssh-add").arg(key).env("SSH_AUTH_SOCK", &agent.socket).stdout(Stdio::null()).stderr(Stdio::null()).status().ok()?;
        if !added.success() {
            return None;
        }
    }
    Some(agent)
}

#[test]
fn el_agente_ssh_autentica_con_la_clave_que_tiene_cargada() {
    let (env, key_path) = key_env(None);
    let Some(agent) = start_agent(env.tmp.path(), Some(&key_path)) else {
        eprintln!("ssh-agent no disponible: prueba omitida");
        return;
    };
    let mut options = env.options();
    options.agent_socket = Some(agent.socket.clone());
    Session::connect(&env.target(AuthMethod::Agent), &options, TestPrompt::accept(), &no_cancel()).unwrap();

    let empty_dir = env.tmp.path().join("vacio");
    fs::create_dir(&empty_dir).unwrap();
    let empty = start_agent(&empty_dir, None).unwrap();
    options.agent_socket = Some(empty.socket.clone());
    let result = Session::connect(&env.target(AuthMethod::Agent), &options, TestPrompt::accept(), &no_cancel());
    assert_eq!(err(result), SshError::AuthFailed);
}

// ---------------------------------------------------------------- red, tiempo y cancelación

#[test]
fn un_puerto_cerrado_da_unreachable() {
    let env = Env::new();
    let port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let target = Target::new("127.0.0.1", port, USER, vec![AuthMethod::Password]).unwrap();
    let error = err(Session::connect(&target, &env.options(), TestPrompt::accept(), &no_cancel()));
    assert_eq!(error, SshError::Unreachable);
    assert_eq!(error.code(), "unreachable");
}

#[test]
fn un_servidor_mudo_agota_el_tiempo_maximo() {
    let env = Env::new();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let target = Target::new("127.0.0.1", listener.local_addr().unwrap().port(), USER, vec![AuthMethod::Password]).unwrap();
    let mut options = env.options();
    options.connect_timeout = Duration::from_millis(300);
    let started = std::time::Instant::now();
    let error = err(Session::connect(&target, &options, TestPrompt::accept(), &no_cancel()));
    assert_eq!(error, SshError::Timeout);
    assert_eq!(error.code(), "timeout");
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn la_conexion_se_puede_cancelar() {
    let env = Env::new();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let target = Target::new("127.0.0.1", listener.local_addr().unwrap().port(), USER, vec![AuthMethod::Password]).unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    let canceller = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(150));
        flag.store(true, Ordering::Relaxed);
    });
    let started = std::time::Instant::now();
    let error = err(Session::connect(&target, &env.options(), TestPrompt::accept(), &cancel));
    canceller.join().unwrap();
    assert_eq!(error, SshError::Cancelled);
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn los_datos_de_conexion_invalidos_se_rechazan_antes_de_conectar() {
    assert_eq!(Target::new("-oProxyCommand=x", 22, "ana", vec![]).unwrap_err(), SshError::InvalidTarget("host"));
    assert_eq!(Target::new("host", 22, "-l root", vec![]).unwrap_err(), SshError::InvalidTarget("user"));
    assert_eq!(Target::new("host", 0, "ana", vec![]).unwrap_err(), SshError::InvalidTarget("port"));
    let env = Env::new();
    let mut target = env.target(AuthMethod::Password);
    target.auth.clear();
    assert_eq!(err(Session::connect(&target, &env.options(), TestPrompt::accept(), &no_cancel())), SshError::InvalidTarget("auth"));
}

#[test]
fn tras_cerrar_la_sesion_el_panel_da_error_de_red() {
    let env = Env::new();
    let session = env.session();
    let vfs = session.sftp().unwrap();
    assert!(vfs.list(&env.root).unwrap().is_empty());
    session.close();
    for _ in 0..100 {
        if session.is_closed() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(matches!(vfs.list(&env.root), Err(VfsError::Network(_))));
}

#[test]
fn la_compresion_y_el_keepalive_no_impiden_trabajar() {
    let env = Env::new();
    let mut target = env.target(AuthMethod::Password);
    target.compression = true;
    target.keepalive_secs = 1;
    let session = Session::connect(&target, &env.options(), TestPrompt::accept(), &no_cancel()).unwrap();
    let vfs = session.sftp().unwrap();
    fs::write(env.root.join("a.txt"), vec![b'a'; 200_000]).unwrap();
    assert_eq!(vfs.read_capped(&env.root.join("a.txt"), 1_000_000).unwrap().len(), 200_000);
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(vfs.list(&env.root).unwrap().len(), 1);
}

// ---------------------------------------------------------------- Vfs sobre SFTP

#[test]
fn listar_no_sigue_enlaces_pero_marca_los_que_apuntan_a_carpeta() {
    let env = Env::new();
    fs::write(env.root.join("a.txt"), b"hola").unwrap();
    fs::write(env.root.join(".oculto"), b"").unwrap();
    fs::create_dir(env.root.join("sub")).unwrap();
    std::os::unix::fs::symlink("sub", env.root.join("a-carpeta")).unwrap();
    std::os::unix::fs::symlink("a.txt", env.root.join("a-fichero")).unwrap();
    std::os::unix::fs::symlink("no-existe", env.root.join("roto")).unwrap();
    fs::set_permissions(env.root.join("a.txt"), fs::Permissions::from_mode(0o444)).unwrap();

    let vfs = env.vfs();
    let mut entries = vfs.list(&env.root).unwrap();
    entries.sort_by(|a, b| a.display.cmp(&b.display));
    let summary: Vec<(&str, EntryKind, bool)> = entries.iter().map(|e| (e.display.as_str(), e.kind, e.links_to_dir)).collect();
    assert_eq!(
        summary,
        vec![
            (".oculto", EntryKind::File, false),
            ("a-carpeta", EntryKind::Symlink, true),
            ("a-fichero", EntryKind::Symlink, false),
            ("a.txt", EntryKind::File, false),
            ("roto", EntryKind::Symlink, false),
            ("sub", EntryKind::Dir, false),
        ]
    );
    assert!(entries[0].hidden && !entries[3].hidden);
    assert_eq!(entries[3].size, 4);
    assert!(entries[3].readonly && !entries[0].readonly);
    assert!(entries[3].modified_ms.is_some_and(|ms| ms % 1000 == 0 && ms > 1_500_000_000_000));

    let caps = vfs.capabilities();
    assert!(caps.remote && caps.writable && caps.case_sensitive);
    assert_eq!(caps.mtime_resolution_ms, 1000);
}

#[test]
fn un_fallo_al_listar_es_un_error_y_nunca_una_lista_vacia() {
    let env = Env::new();
    let vfs = env.vfs();
    assert!(matches!(vfs.list(&env.root.join("no-existe")), Err(VfsError::NotFound)));
    fs::write(env.root.join("fichero"), b"x").unwrap();
    assert!(vfs.list(&env.root.join("fichero")).is_err());
    assert!(matches!(vfs.list(Path::new("/")), Err(VfsError::PermissionDenied)));
}

#[test]
fn stat_read_link_y_resolve_dir() {
    let env = Env::new();
    fs::create_dir(env.root.join("sub")).unwrap();
    fs::write(env.root.join("sub/f.bin"), vec![0u8; 1234]).unwrap();
    std::os::unix::fs::symlink("sub", env.root.join("enlace")).unwrap();
    let vfs = env.vfs();

    let file = vfs.stat(&env.root.join("sub/f.bin")).unwrap();
    assert_eq!((file.display.as_str(), file.kind, file.size), ("f.bin", EntryKind::File, 1234));
    let link = vfs.stat(&env.root.join("enlace")).unwrap();
    assert_eq!((link.kind, link.links_to_dir), (EntryKind::Symlink, true));
    assert!(matches!(vfs.stat(&env.root.join("nada")), Err(VfsError::NotFound)));

    assert_eq!(vfs.read_link(&env.root.join("enlace")).unwrap(), PathBuf::from("sub"));
    assert!(vfs.read_link(&env.root.join("sub")).is_err());

    assert_eq!(vfs.resolve_dir(&env.root.join("sub/../enlace")).unwrap(), env.root.join("sub"));
    assert_eq!(vfs.resolve_dir(Path::new(".")).unwrap(), env.root);
    assert_eq!(vfs.home_dir().unwrap(), env.root);
    assert!(matches!(vfs.resolve_dir(&env.root.join("sub/f.bin")), Err(VfsError::NotADirectory)));
    assert!(matches!(vfs.resolve_dir(&env.root.join("nada")), Err(VfsError::NotFound)));
}

#[test]
fn leer_desde_un_desplazamiento() {
    let env = Env::new();
    let data = pattern(300_000);
    fs::write(env.root.join("datos.bin"), &data).unwrap();
    let vfs = env.vfs();

    let mut all = Vec::new();
    vfs.open_read(&env.root.join("datos.bin"), 0).unwrap().read_to_end(&mut all).unwrap();
    assert_eq!(all, data);

    let mut tail = Vec::new();
    vfs.open_read(&env.root.join("datos.bin"), 123_457).unwrap().read_to_end(&mut tail).unwrap();
    assert_eq!(tail, &data[123_457..]);

    let mut past = Vec::new();
    vfs.open_read(&env.root.join("datos.bin"), 999_999).unwrap().read_to_end(&mut past).unwrap();
    assert!(past.is_empty());

    assert!(matches!(vfs.open_read(&env.root.join("nada"), 0), Err(VfsError::NotFound)));
    assert!(matches!(vfs.open_read(&env.root, 0), Err(VfsError::Io(_))));
}

#[test]
fn escribir_crear_truncar_no_pisar_y_anadir() {
    let env = Env::new();
    let vfs = env.vfs();
    let path = env.root.join("nuevo.txt");

    let mut writer = vfs.open_write(&path, WriteOptions::default()).unwrap();
    writer.write_all(b"primera version larga").unwrap();
    writer.finish().unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"primera version larga");
    assert!(env.server.stats.fsyncs.load(Ordering::Relaxed) >= 1, "finish hace fsync si el servidor lo admite");

    let mut writer = vfs.open_write(&path, WriteOptions::default()).unwrap();
    writer.write_all(b"corta").unwrap();
    writer.finish().unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"corta");

    assert!(matches!(vfs.open_write(&path, WriteOptions { create_new: true, append: false }), Err(VfsError::AlreadyExists)));
    assert_eq!(fs::read(&path).unwrap(), b"corta");

    let mut writer = vfs.open_write(&path, WriteOptions { create_new: false, append: true }).unwrap();
    writer.write_all(b"+anadido").unwrap();
    writer.finish().unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"corta+anadido");

    let other = env.root.join("otro.txt");
    let mut writer = vfs.open_write(&other, WriteOptions { create_new: true, append: false }).unwrap();
    writer.write_all(&pattern(500_000)).unwrap();
    writer.finish().unwrap();
    assert_eq!(fs::read(&other).unwrap(), pattern(500_000));

    let mut writer = vfs.open_write(&env.root.join("por-anadir.txt"), WriteOptions { create_new: false, append: true }).unwrap();
    writer.write_all(b"x").unwrap();
    writer.finish().unwrap();
    assert_eq!(fs::read(env.root.join("por-anadir.txt")).unwrap(), b"x");

    assert!(matches!(vfs.open_write(&env.root.join("no/existe/x"), WriteOptions::default()), Err(VfsError::NotFound)));
}

#[test]
fn sin_extension_fsync_finish_tambien_funciona() {
    let env = Env::with(|options, _| options.extensions = false);
    let vfs = env.vfs();
    let mut writer = vfs.open_write(&env.root.join("a"), WriteOptions::default()).unwrap();
    writer.write_all(b"dato").unwrap();
    writer.finish().unwrap();
    assert_eq!(fs::read(env.root.join("a")).unwrap(), b"dato");
    assert_eq!(env.server.stats.fsyncs.load(Ordering::Relaxed), 0);
}

#[test]
fn crear_y_quitar_carpetas() {
    let env = Env::new();
    let vfs = env.vfs();
    assert_eq!(vfs.make_dir(&env.root, "nueva carpeta").unwrap(), env.root.join("nueva carpeta"));
    assert!(env.root.join("nueva carpeta").is_dir());
    assert!(matches!(vfs.make_dir(&env.root, "nueva carpeta"), Err(VfsError::AlreadyExists)));
    for bad in ["", "..", "a/b", "a\nb"] {
        assert!(matches!(vfs.make_dir(&env.root, bad), Err(VfsError::InvalidName(_))), "{bad:?}");
    }
    assert_eq!(names(&env.root), vec!["nueva carpeta"]);

    fs::write(env.root.join("nueva carpeta/f"), b"x").unwrap();
    assert!(matches!(vfs.remove_dir(&env.root.join("nueva carpeta")), Err(VfsError::NotEmpty)));
    assert!(matches!(vfs.remove_dir(&env.root.join("nueva carpeta/f")), Err(VfsError::NotADirectory)));
    assert!(matches!(vfs.remove_dir(&env.root.join("nada")), Err(VfsError::NotFound)));
    vfs.remove_file(&env.root.join("nueva carpeta/f")).unwrap();
    assert!(matches!(vfs.remove_file(&env.root.join("nueva carpeta/f")), Err(VfsError::NotFound)));
    vfs.remove_dir(&env.root.join("nueva carpeta")).unwrap();
    assert!(names(&env.root).is_empty());
}

fn rename_checks(env: &Env) {
    let vfs = env.vfs();
    let (a, b, c) = (env.root.join("a"), env.root.join("b"), env.root.join("c"));
    fs::write(&a, b"A").unwrap();
    fs::write(&b, b"B").unwrap();

    assert!(matches!(vfs.rename(&a, &b, false), Err(VfsError::AlreadyExists)));
    assert_eq!((fs::read(&a).unwrap(), fs::read(&b).unwrap()), (b"A".to_vec(), b"B".to_vec()));

    vfs.rename(&a, &c, false).unwrap();
    assert_eq!(names(&env.root), vec!["b", "c"]);

    vfs.rename(&c, &b, true).unwrap();
    assert_eq!(names(&env.root), vec!["b"]);
    assert_eq!(fs::read(&b).unwrap(), b"A");

    assert!(matches!(vfs.rename(&env.root.join("nada"), &c, true), Err(VfsError::NotFound)));
    assert!(matches!(vfs.rename(&env.root.join("nada"), &c, false), Err(VfsError::NotFound)));
}

#[test]
fn renombrar_usa_posix_rename_y_no_pisa_sin_permiso() {
    let env = Env::new();
    rename_checks(&env);
    assert_eq!(env.server.stats.posix_renames.load(Ordering::Relaxed), 1);
    assert_eq!(env.server.stats.plain_renames.load(Ordering::Relaxed), 2);
}

#[test]
fn renombrar_sin_posix_rename_tambien_sustituye_cuando_se_pide() {
    let env = Env::with(|options, _| options.extensions = false);
    rename_checks(&env);
    assert_eq!(env.server.stats.posix_renames.load(Ordering::Relaxed), 0);
}

#[test]
fn cambiar_la_fecha_de_modificacion() {
    let env = Env::new();
    fs::write(env.root.join("f"), b"x").unwrap();
    let vfs = env.vfs();
    vfs.set_modified(&env.root.join("f"), 1_600_000_000_999).unwrap();
    assert_eq!(vfs.stat(&env.root.join("f")).unwrap().modified_ms, Some(1_600_000_000_000));
    let local = fs::metadata(env.root.join("f")).unwrap().modified().unwrap();
    assert_eq!(local.duration_since(std::time::UNIX_EPOCH).unwrap().as_secs(), 1_600_000_000);
    assert!(matches!(vfs.set_modified(&env.root.join("nada"), 0), Err(VfsError::NotFound)));
}

const WEIRD_NAMES: &[&str] = &[
    "con espacio.txt",
    "comi'lla simple",
    "comi\"lla doble",
    "$(touch pwned-dolar)",
    "`touch pwned-acento`",
    "; touch pwned-punto-y-coma",
    "salto\nde linea",
    "-rf",
    "--help",
    "barra\\invertida",
    "ñandú €.txt",
    "*",
    "a'; touch pwned-mixto; echo '",
];

#[test]
fn la_suma_remota_cita_bien_los_nombres_raros() {
    let env = Env::new();
    for name in WEIRD_NAMES {
        fs::write(env.root.join(name), b"hola").unwrap();
    }
    let vfs = env.vfs();
    for name in WEIRD_NAMES {
        assert_eq!(vfs.hash(&env.root.join(name), "sha256").unwrap().as_deref(), Some(SHA256_HOLA), "{name:?}");
        assert_eq!(vfs.hash(&env.root.join(name), "md5").unwrap().as_deref(), Some(MD5_HOLA), "{name:?}");
        assert_eq!(vfs.hash(Path::new(name), "sha256").unwrap().as_deref(), Some(SHA256_HOLA), "relativa {name:?}");
    }
    let mut expected: Vec<String> = WEIRD_NAMES.iter().map(|n| n.to_string()).collect();
    expected.sort();
    assert_eq!(names(&env.root), expected, "ningún nombre se ejecutó como orden");
    assert!(env.server.stats.commands.lock().unwrap().iter().all(|c| c.starts_with(b"sha256sum '") || c.starts_with(b"md5sum '")));
}

#[test]
fn la_suma_remota_da_none_si_no_se_puede_calcular() {
    let env = Env::new();
    fs::write(env.root.join("f"), b"hola").unwrap();
    let vfs = env.vfs();
    assert_eq!(vfs.hash(&env.root.join("no-existe"), "sha256").unwrap(), None);
    assert_eq!(vfs.hash(&env.root.join("f"), "crc32").unwrap(), None);
    assert_eq!(vfs.hash(&env.root.join("f"), "sha256; touch pwned").unwrap(), None);
    assert_eq!(vfs.hash(&env.root, "sha256").unwrap(), None);
    assert_eq!(names(&env.root), vec!["f"]);
}

#[test]
fn los_nombres_raros_se_listan_leen_y_borran() {
    let env = Env::new();
    for name in WEIRD_NAMES {
        fs::write(env.root.join(name), name.as_bytes()).unwrap();
    }
    let vfs = env.vfs();
    let mut listed: Vec<String> = vfs.list(&env.root).unwrap().into_iter().map(|e| e.display).collect();
    listed.sort();
    assert_eq!(listed, names(&env.root));
    for name in WEIRD_NAMES {
        let path = env.root.join(name);
        assert_eq!(vfs.read_capped(&path, 1024).unwrap(), name.as_bytes(), "{name:?}");
        vfs.rename(&path, &env.root.join(format!("{name}.bak")), false).unwrap();
        vfs.remove_file(&env.root.join(format!("{name}.bak"))).unwrap();
    }
    assert!(names(&env.root).is_empty());
}

#[test]
fn un_nombre_que_no_es_utf8_se_conserva() {
    use std::os::unix::ffi::OsStrExt;
    let env = Env::new();
    let name = std::ffi::OsStr::from_bytes(b"lat\xedn-1.txt");
    if fs::write(env.root.join(name), b"hola").is_err() {
        return;
    }
    let vfs = env.vfs();
    let entries = vfs.list(&env.root).unwrap();
    assert_eq!(entries[0].name, name);
    assert_eq!(vfs.read_capped(&env.root.join(name), 100).unwrap(), b"hola");
    assert_eq!(vfs.hash(&env.root.join(name), "sha256").unwrap().as_deref(), Some(SHA256_HOLA));
}

// ---------------------------------------------------------------- transferencias

#[test]
fn bajar_un_fichero_con_progreso_y_fecha() {
    let env = Env::new();
    let data = pattern(5_000_000);
    fs::write(env.root.join("grande.bin"), &data).unwrap();
    let vfs = env.vfs();
    vfs.set_modified(&env.root.join("grande.bin"), 1_600_000_000_000).unwrap();

    let local = env.tmp.path().join("bajado.bin");
    let mut seen: Vec<TransferProgress> = Vec::new();
    let summary = transfer::download(&vfs, &env.root.join("grande.bin"), &local, &TransferOptions::default(), &no_cancel(), &mut |p| seen.push(p.clone())).unwrap();

    assert_eq!((summary.phase, summary.files_done, summary.bytes_done, summary.bytes_total), (Phase::Done, 1, 5_000_000, 5_000_000));
    assert_eq!(fs::read(&local).unwrap(), data);
    assert_eq!(fs::metadata(&local).unwrap().modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs(), 1_600_000_000);
    assert_eq!(seen.first().unwrap().phase, Phase::Scanning);
    assert!(seen.iter().any(|p| p.phase == Phase::Running && p.bytes_done > 0 && p.bytes_done < 5_000_000), "hay progreso intermedio");
    assert!(seen.windows(2).all(|w| w[0].bytes_done <= w[1].bytes_done));
    assert!(seen.iter().filter(|p| p.phase == Phase::Running).all(|p| p.files_total == 1 && p.bytes_total == 5_000_000));
    assert_eq!(seen.last().unwrap().eta_secs, Some(0));
    assert_eq!(names(env.tmp.path()), vec!["bajado.bin", "known_hosts", "raiz"]);
}

#[test]
fn subir_un_fichero_con_progreso_y_fecha() {
    let env = Env::new();
    let data = pattern(1_200_000);
    let local = env.tmp.path().join("local.bin");
    fs::write(&local, &data).unwrap();
    dux_vfs::LocalVfs.set_modified(&local, 1_650_000_000_000).unwrap();
    let vfs = env.vfs();

    let mut last = None;
    let summary = transfer::upload(&vfs, &local, &env.root.join("subido.bin"), &TransferOptions::default(), &no_cancel(), &mut |p| last = Some(p.clone())).unwrap();
    assert_eq!((summary.phase, summary.files_done, summary.bytes_done), (Phase::Done, 1, 1_200_000));
    assert_eq!(last.unwrap(), summary);
    assert_eq!(fs::read(env.root.join("subido.bin")).unwrap(), data);
    assert_eq!(vfs.stat(&env.root.join("subido.bin")).unwrap().modified_ms, Some(1_650_000_000_000));
    assert_eq!(names(&env.root), vec!["subido.bin"]);
    assert!(env.server.stats.fsyncs.load(Ordering::Relaxed) >= 1);
}

#[test]
fn cancelar_una_subida_o_una_bajada_no_deja_restos() {
    let env = Env::new();
    let data = pattern(8_000_000);
    let local = env.tmp.path().join("local.bin");
    fs::write(&local, &data).unwrap();
    fs::write(env.root.join("remoto.bin"), &data).unwrap();
    let vfs = env.vfs();

    let cancel = AtomicBool::new(false);
    let summary = transfer::upload(&vfs, &local, &env.root.join("subido.bin"), &TransferOptions::default(), &cancel, &mut |p| {
        if p.bytes_done >= 500_000 {
            cancel.store(true, Ordering::Relaxed);
        }
    })
    .unwrap();
    assert_eq!(summary.phase, Phase::Cancelled);
    assert!(summary.bytes_done >= 500_000 && summary.bytes_done < 8_000_000);
    assert_eq!(names(&env.root), vec!["remoto.bin"]);

    let cancel = AtomicBool::new(false);
    let target = env.tmp.path().join("bajado.bin");
    let summary = transfer::download(&vfs, &env.root.join("remoto.bin"), &target, &TransferOptions::default(), &cancel, &mut |p| {
        if p.bytes_done >= 500_000 {
            cancel.store(true, Ordering::Relaxed);
        }
    })
    .unwrap();
    assert_eq!(summary.phase, Phase::Cancelled);
    assert_eq!(names(env.tmp.path()), vec!["known_hosts", "local.bin", "raiz"]);
    assert!(vfs.list(&env.root).is_ok(), "la sesión sigue viva tras cancelar");
}

#[test]
fn una_bajada_cortada_se_reanuda_sin_volver_a_leer_lo_ya_bajado() {
    let env = Env::new();
    let data = pattern(2_000_000);
    fs::write(env.root.join("grande.bin"), &data).unwrap();
    let vfs = env.vfs();
    let local = env.tmp.path().join("bajado.bin");

    env.server.read_budget.store(700_000, Ordering::Relaxed);
    let cut = transfer::download(&vfs, &env.root.join("grande.bin"), &local, &TransferOptions::default(), &no_cancel(), &mut |_| {});
    assert!(matches!(cut, Err(VfsError::Network(_))), "{cut:?}");
    assert!(!local.exists(), "el nombre final no aparece hasta terminar");
    let partial = fs::metadata(transfer::part_path(&local)).unwrap().len();
    assert!(partial > 0 && partial < 2_000_000, "{partial}");
    assert_eq!(fs::read(transfer::part_path(&local)).unwrap(), &data[..partial as usize]);

    env.server.read_budget.store(-1, Ordering::Relaxed);
    env.server.stats.read_offsets.lock().unwrap().clear();
    let vfs = env.vfs();
    let summary = transfer::download(&vfs, &env.root.join("grande.bin"), &local, &TransferOptions::default(), &no_cancel(), &mut |_| {}).unwrap();
    assert_eq!((summary.phase, summary.resumed_bytes, summary.bytes_done), (Phase::Done, partial, 2_000_000));
    assert_eq!(fs::read(&local).unwrap(), data);
    let lowest = *env.server.stats.read_offsets.lock().unwrap().iter().min().unwrap();
    assert_eq!(lowest, partial, "la segunda pasada empieza donde quedó la primera");
    assert_eq!(names(env.tmp.path()), vec!["bajado.bin", "known_hosts", "raiz"]);
}

#[test]
fn una_bajada_cortada_no_se_reanuda_si_el_origen_cambio() {
    let env = Env::new();
    let data = pattern(1_500_000);
    fs::write(env.root.join("grande.bin"), &data).unwrap();
    let vfs = env.vfs();
    vfs.set_modified(&env.root.join("grande.bin"), 1_600_000_000_000).unwrap();
    let local = env.tmp.path().join("bajado.bin");

    env.server.read_budget.store(500_000, Ordering::Relaxed);
    assert!(transfer::download(&vfs, &env.root.join("grande.bin"), &local, &TransferOptions::default(), &no_cancel(), &mut |_| {}).is_err());
    env.server.read_budget.store(-1, Ordering::Relaxed);

    let changed: Vec<u8> = data.iter().map(|b| b.wrapping_add(1)).collect();
    fs::write(env.root.join("grande.bin"), &changed).unwrap();
    let vfs = env.vfs();
    vfs.set_modified(&env.root.join("grande.bin"), 1_700_000_000_000).unwrap();
    let summary = transfer::download(&vfs, &env.root.join("grande.bin"), &local, &TransferOptions::default(), &no_cancel(), &mut |_| {}).unwrap();
    assert_eq!(summary.resumed_bytes, 0);
    assert_eq!(fs::read(&local).unwrap(), changed);
}

#[test]
fn una_subida_cortada_se_reanuda() {
    let env = Env::new();
    let data = pattern(2_000_000);
    let local = env.tmp.path().join("local.bin");
    fs::write(&local, &data).unwrap();
    let vfs = env.vfs();
    let remote = env.root.join("subido.bin");

    env.server.write_budget.store(600_000, Ordering::Relaxed);
    let cut = transfer::upload(&vfs, &local, &remote, &TransferOptions::default(), &no_cancel(), &mut |_| {});
    assert!(matches!(cut, Err(VfsError::Network(_))), "{cut:?}");
    assert!(!remote.exists());
    let partial = fs::metadata(transfer::part_path(&remote)).unwrap().len();
    assert!(partial > 0 && partial < 2_000_000, "{partial}");

    env.server.write_budget.store(-1, Ordering::Relaxed);
    env.server.stats.write_offsets.lock().unwrap().clear();
    let vfs = env.vfs();
    let summary = transfer::upload(&vfs, &local, &remote, &TransferOptions::default(), &no_cancel(), &mut |_| {}).unwrap();
    assert_eq!((summary.phase, summary.resumed_bytes), (Phase::Done, partial));
    assert_eq!(fs::read(&remote).unwrap(), data);
    assert_eq!(*env.server.stats.write_offsets.lock().unwrap().iter().min().unwrap(), partial);
    assert_eq!(names(&env.root), vec!["subido.bin"]);
}

#[test]
fn los_conflictos_al_subir_siguen_la_politica_elegida() {
    let env = Env::new();
    let local = env.tmp.path().join("doc.txt");
    fs::write(&local, b"nuevo").unwrap();
    dux_vfs::LocalVfs.set_modified(&local, 1_700_000_000_000).unwrap();
    let remote = env.root.join("doc.txt");
    fs::write(&remote, b"viejo").unwrap();
    let vfs = env.vfs();
    vfs.set_modified(&remote, 1_600_000_000_000).unwrap();
    let run = |conflict| {
        let options = TransferOptions { conflict, ..TransferOptions::default() };
        transfer::upload(&vfs, &local, &remote, &options, &no_cancel(), &mut |_| {}).unwrap()
    };

    assert_eq!(run(ConflictPolicy::Skip).skipped, 1);
    assert_eq!(fs::read(&remote).unwrap(), b"viejo");

    assert_eq!(run(ConflictPolicy::KeepBoth).files_done, 1);
    assert_eq!(fs::read(&remote).unwrap(), b"viejo");
    assert_eq!(fs::read(env.root.join("doc (2).txt")).unwrap(), b"nuevo");

    assert_eq!(run(ConflictPolicy::OverwriteOlder).files_done, 1);
    assert_eq!(fs::read(&remote).unwrap(), b"nuevo");

    fs::write(&remote, b"mas reciente").unwrap();
    vfs.set_modified(&remote, 1_800_000_000_000).unwrap();
    assert_eq!(run(ConflictPolicy::OverwriteOlder).skipped, 1);
    assert_eq!(fs::read(&remote).unwrap(), b"mas reciente");

    assert_eq!(run(ConflictPolicy::Overwrite).files_done, 1);
    assert_eq!(fs::read(&remote).unwrap(), b"nuevo");
    assert_eq!(names(&env.root), vec!["doc (2).txt", "doc.txt"]);
}

#[test]
fn los_conflictos_al_bajar_siguen_la_politica_elegida() {
    let env = Env::new();
    fs::write(env.root.join("doc.txt"), b"remoto").unwrap();
    let local = env.tmp.path().join("doc.txt");
    fs::write(&local, b"local").unwrap();
    let vfs = env.vfs();
    let run = |conflict| {
        let options = TransferOptions { conflict, ..TransferOptions::default() };
        transfer::download(&vfs, &env.root.join("doc.txt"), &local, &options, &no_cancel(), &mut |_| {}).unwrap()
    };
    assert_eq!(run(ConflictPolicy::Skip).skipped, 1);
    assert_eq!(fs::read(&local).unwrap(), b"local");
    run(ConflictPolicy::KeepBoth);
    assert_eq!(fs::read(env.tmp.path().join("doc (2).txt")).unwrap(), b"remoto");
    run(ConflictPolicy::Overwrite);
    assert_eq!(fs::read(&local).unwrap(), b"remoto");
}

#[test]
fn un_arbol_se_sube_y_se_baja_con_recuento_previo_y_nombres_raros() {
    let env = Env::new();
    let source = env.tmp.path().join("origen");
    fs::create_dir_all(source.join("sub/profunda")).unwrap();
    fs::create_dir(source.join("vacia")).unwrap();
    let mut total = 0u64;
    for (i, name) in WEIRD_NAMES.iter().filter(|n| !n.contains('\n')).enumerate() {
        let data = pattern(1000 * (i + 1));
        total += data.len() as u64;
        fs::write(source.join("sub").join(name), data).unwrap();
    }
    fs::write(source.join("sub/profunda/final.bin"), pattern(400_000)).unwrap();
    total += 400_000;
    std::os::unix::fs::symlink("/etc/passwd", source.join("enlace")).unwrap();
    let files = WEIRD_NAMES.iter().filter(|n| !n.contains('\n')).count() as u64 + 1;

    let vfs = env.vfs();
    let mut first_running = None;
    let summary = transfer::upload(&vfs, &source, &env.root.join("copia"), &TransferOptions::default(), &no_cancel(), &mut |p| {
        if p.phase == Phase::Running && first_running.is_none() {
            first_running = Some(p.clone());
        }
    })
    .unwrap();
    let first = first_running.unwrap();
    assert_eq!((first.files_total, first.bytes_total, first.files_done, first.bytes_done), (files, total, 0, 0), "el total se conoce antes de copiar");
    assert_eq!((summary.files_done, summary.bytes_done, summary.links_skipped), (files, total, 1));
    assert!(summary.errors.is_empty(), "{:?}", summary.errors);
    assert!(env.root.join("copia/vacia").is_dir());
    assert!(!env.root.join("copia/enlace").exists());

    let count = transfer::count_tree(&vfs, &env.root.join("copia"), &no_cancel()).unwrap();
    assert_eq!((count.files, count.bytes, count.dirs), (files, total, 4));

    let back = env.tmp.path().join("vuelta");
    let summary = transfer::download(&vfs, &env.root.join("copia"), &back, &TransferOptions::default(), &no_cancel(), &mut |_| {}).unwrap();
    assert_eq!((summary.files_done, summary.bytes_done), (files, total));
    for name in WEIRD_NAMES.iter().filter(|n| !n.contains('\n')) {
        assert_eq!(fs::read(back.join("sub").join(name)).unwrap(), fs::read(source.join("sub").join(name)).unwrap(), "{name:?}");
    }
    assert_eq!(fs::read(back.join("sub/profunda/final.bin")).unwrap(), pattern(400_000));
    assert!(back.join("vacia").is_dir());

    let again = transfer::download(&vfs, &env.root.join("copia"), &back, &TransferOptions::default(), &no_cancel(), &mut |_| {}).unwrap();
    assert_eq!((again.files_done, again.skipped, again.bytes_done), (0, files, total));
}

#[test]
fn bajar_de_un_origen_inexistente_es_un_error() {
    let env = Env::new();
    let vfs = env.vfs();
    let result = transfer::download(&vfs, &env.root.join("nada"), &env.tmp.path().join("x"), &TransferOptions::default(), &no_cancel(), &mut |_| {});
    assert!(matches!(result, Err(VfsError::NotFound)));
    assert!(!env.tmp.path().join("x").exists());
}

// ---------------------------------------------------------------- terminal y órdenes

fn wait_for(events: &mpsc::Receiver<TerminalEvent>, seen: &mut Vec<u8>, needle: &str) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !String::from_utf8_lossy(seen).contains(needle) {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        match events.recv_timeout(left) {
            Ok(TerminalEvent::Output(data)) => seen.extend_from_slice(&data),
            Ok(other) => panic!("evento inesperado {other:?} esperando {needle:?}"),
            Err(_) => panic!("no llegó {needle:?}; visto: {:?}", String::from_utf8_lossy(seen)),
        }
    }
}

#[test]
fn la_terminal_abre_con_pty_hace_eco_se_redimensiona_y_se_cierra() {
    let env = Env::new();
    let session = env.session();
    let (sender, events) = mpsc::channel();
    let options = TerminalOptions { cols: 100, rows: 30, term: "xterm".into() };
    let mut terminal = session
        .open_terminal(
            &options,
            Box::new(move |event| {
                let _ = sender.send(event);
            }),
        )
        .unwrap();

    let mut seen = Vec::new();
    wait_for(&events, &mut seen, "shell-de-eco TERM=xterm 100x30");
    terminal.write("hola terminal ñ".as_bytes()).unwrap();
    wait_for(&events, &mut seen, "hola terminal ñ");
    terminal.resize(132, 43).unwrap();
    wait_for(&events, &mut seen, "[tamaño 132x43]");
    assert!(!terminal.is_closed());

    terminal.write(b"exit\r").unwrap();
    wait_for(&events, &mut seen, "adios");
    let mut tail = Vec::new();
    while let Ok(event) = events.recv_timeout(Duration::from_secs(10)) {
        let closed = event == TerminalEvent::Closed;
        tail.push(event);
        if closed {
            break;
        }
    }
    assert_eq!(tail, vec![TerminalEvent::Exit(7), TerminalEvent::Closed]);
    assert!(terminal.is_closed());
    assert_eq!(terminal.write(b"x"), Err(SshError::ConnectionLost));
    terminal.close();
    assert!(!session.is_closed(), "cerrar la terminal no cierra la sesión");
}

#[test]
fn cerrar_la_terminal_desde_el_cliente_avisa_con_closed() {
    let env = Env::new();
    let session = env.session();
    let (sender, events) = mpsc::channel();
    let mut terminal = session.open_terminal(&TerminalOptions::default(), Box::new(move |event| drop(sender.send(event)))).unwrap();
    let mut seen = Vec::new();
    wait_for(&events, &mut seen, "TERM=xterm-256color 80x24");
    terminal.close();
    let closed = std::iter::from_fn(|| events.recv_timeout(Duration::from_secs(10)).ok()).any(|e| e == TerminalEvent::Closed);
    assert!(closed);

    let bad = TerminalOptions { term: "xterm; rm -rf /".into(), ..TerminalOptions::default() };
    assert!(matches!(session.open_terminal(&bad, Box::new(|_| {})), Err(SshError::InvalidTarget("term"))));
}

#[test]
fn ejecutar_una_orden_captura_salida_error_y_codigo() {
    let env = Env::new();
    let session = env.session();
    let output = session.exec(b"echo hola; echo fallo >&2; exit 3", 4096, Duration::from_secs(10), &no_cancel()).unwrap();
    assert_eq!((output.stdout.as_slice(), output.stderr.as_slice(), output.exit_status, output.truncated), (&b"hola\n"[..], &b"fallo\n"[..], Some(3), false));

    let missing = session.exec(b"orden-que-no-existe-dux", 4096, Duration::from_secs(10), &no_cancel()).unwrap();
    assert_eq!(missing.exit_status, Some(127));
}

#[test]
fn la_salida_de_una_orden_tiene_limite_de_tamano() {
    let env = Env::new();
    let session = env.session();
    let output = session.exec(b"head -c 3000000 /dev/zero", 10_000, Duration::from_secs(20), &no_cancel()).unwrap();
    assert!(output.truncated);
    assert_eq!(output.stdout.len(), 10_000);
    assert_eq!(output.exit_status, None);
    let after = session.exec(b"echo sigue", 100, Duration::from_secs(10), &no_cancel()).unwrap();
    assert_eq!(after.stdout, b"sigue\n");
}

#[test]
fn una_orden_lenta_agota_su_tiempo_o_se_cancela() {
    let env = Env::new();
    let session = env.session();
    assert_eq!(session.exec(b"sleep 5", 100, Duration::from_millis(300), &no_cancel()), Err(SshError::Timeout));
    assert_eq!(session.exec(b"sleep 5", 100, Duration::from_secs(10), &AtomicBool::new(true)), Err(SshError::Cancelled));
}

// ---------------------------------------------------------------- claves en el servidor

#[test]
fn enviar_la_clave_publica_crea_ssh_y_authorized_keys_con_permisos_estrictos() {
    let env = Env::new();
    let vfs = env.vfs();
    let key = keys::generate_ed25519(&env.tmp.path().join("claves"), "id_a", "ana@pc", None).unwrap();

    assert_eq!(keys::send_public_key(&vfs, &key.public_line).unwrap(), SendKeyOutcome::Added);
    let ssh_dir = env.root.join(".ssh");
    assert_eq!(fs::metadata(&ssh_dir).unwrap().permissions().mode() & 0o777, 0o700);
    assert_eq!(fs::metadata(ssh_dir.join("authorized_keys")).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(fs::read_to_string(ssh_dir.join("authorized_keys")).unwrap(), format!("{}\n", key.public_line));

    assert_eq!(keys::send_public_key(&vfs, &key.public_line).unwrap(), SendKeyOutcome::AlreadyPresent);
    assert_eq!(fs::read_to_string(ssh_dir.join("authorized_keys")).unwrap(), format!("{}\n", key.public_line));
    assert_eq!(names(&ssh_dir), vec!["authorized_keys"], "sin temporales");
    assert!(keys::send_public_key(&vfs, "esto no es una clave").is_err());
}

#[test]
fn editar_authorized_keys_conserva_opciones_y_comentarios() {
    let env = Env::new();
    let ssh_dir = env.root.join(".ssh");
    fs::create_dir(&ssh_dir).unwrap();
    let old = keys::generate_ed25519(&env.tmp.path().join("claves"), "id_vieja", "vieja", None).unwrap();
    let new = keys::generate_ed25519(&env.tmp.path().join("claves"), "id_nueva", "nueva", None).unwrap();
    let original = format!("# gestionado a mano\ncommand=\"/bin/copia --todo\",no-pty {}\n\nlinea rara\n", old.public_line);
    fs::write(ssh_dir.join("authorized_keys"), &original).unwrap();
    fs::set_permissions(ssh_dir.join("authorized_keys"), fs::Permissions::from_mode(0o644)).unwrap();
    let vfs = env.vfs();

    let listed = keys::read_authorized_keys(&vfs).unwrap();
    let entries = listed.entries();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].options.as_deref(), Some("command=\"/bin/copia --todo\",no-pty"));
    assert_eq!((entries[0].comment.as_str(), entries[0].fingerprint.as_deref()), ("vieja", Some(old.fingerprint.as_str())));

    assert_eq!(keys::send_public_key(&vfs, &new.public_line).unwrap(), SendKeyOutcome::Added);
    assert_eq!(fs::read_to_string(ssh_dir.join("authorized_keys")).unwrap(), format!("{original}{}\n", new.public_line));
    assert_eq!(fs::metadata(ssh_dir.join("authorized_keys")).unwrap().permissions().mode() & 0o777, 0o644);

    let mut edited = keys::read_authorized_keys(&vfs).unwrap();
    assert_eq!(edited.remove(&entries[0].key_type, &entries[0].key_base64), 1);
    keys::write_authorized_keys(&vfs, &edited).unwrap();
    assert_eq!(fs::read_to_string(ssh_dir.join("authorized_keys")).unwrap(), format!("# gestionado a mano\n\nlinea rara\n{}\n", new.public_line));
    assert_eq!(names(&ssh_dir), vec!["authorized_keys"]);
}

#[test]
fn la_clave_enviada_sirve_para_entrar_despues() {
    let tmp = tempfile::tempdir().unwrap();
    let key = keys::generate_ed25519(tmp.path(), "id_e2e", "e2e", None).unwrap();
    let public = russh::keys::PublicKey::from_openssh(&key.public_line).unwrap();
    let env = Env::with(|options, _| options.authorized = vec![public]);
    let vfs = env.vfs();
    assert_eq!(keys::send_public_key(&vfs, &key.public_line).unwrap(), SendKeyOutcome::Added);
    env.connect_with(AuthMethod::KeyFile { path: tmp.path().join("id_e2e") }, TestPrompt::accept()).unwrap();
}

// ---------------------------------------------------------------- salto por bastión

#[test]
fn proxyjump_llega_al_destino_a_traves_del_bastion() {
    let bastion = Env::with(|options, _| options.forwarding = true);
    let inner = Env::new();
    fs::write(inner.root.join("solo-en-el-destino.txt"), b"hola").unwrap();

    let prompt = TestPrompt::accept();
    let target = inner.target(AuthMethod::Password).with_jump(bastion.target(AuthMethod::Password));
    let session = Session::connect(&target, &bastion.options(), prompt.clone(), &no_cancel()).unwrap();

    let asked: Vec<u16> = prompt.host_prompts.lock().unwrap().iter().map(|p| p.port).collect();
    assert_eq!(asked, vec![bastion.server.port, inner.server.port], "se verifica la clave de cada salto");
    assert_eq!(session.host_key_fingerprint(), known_hosts::fingerprint(&inner.server.host_key));
    assert_eq!(bastion.server.stats.forwards.load(Ordering::Relaxed), 1);

    let vfs = session.sftp().unwrap();
    let listed: Vec<String> = vfs.list(&inner.root).unwrap().into_iter().map(|e| e.display).collect();
    assert_eq!(listed, vec!["solo-en-el-destino.txt"]);
    assert_eq!(vfs.hash(&inner.root.join("solo-en-el-destino.txt"), "sha256").unwrap().as_deref(), Some(SHA256_HOLA));
    let output = session.exec(b"echo por-el-tunel", 100, Duration::from_secs(10), &no_cancel()).unwrap();
    assert_eq!(output.stdout, b"por-el-tunel\n");
    assert_eq!(inner.server.stats.password_attempts.load(Ordering::Relaxed), 1);
}

#[test]
fn proxyjump_desde_el_catalogo_con_dos_saltos() {
    let first = Env::with(|options, _| options.forwarding = true);
    let second = Env::with(|options, _| options.forwarding = true);
    let inner = Env::new();

    let mut catalog = Catalog::new();
    let mut a = Connection::new("Primero", "127.0.0.1", USER).unwrap();
    a.id = "primero".into();
    a.port = first.server.port;
    a.auth = AuthMethod::Password;
    catalog.add(a).unwrap();
    let mut b = Connection::new("Destino", "127.0.0.1", USER).unwrap();
    b.id = "destino".into();
    b.port = inner.server.port;
    b.auth = AuthMethod::Password;
    b.jump = Some(Jump::Address(format!("{USER}@127.0.0.1:{}", second.server.port)));
    catalog.add(b).unwrap();
    let mut c = Connection::new("Segundo", "127.0.0.1", USER).unwrap();
    c.id = "segundo".into();
    c.port = second.server.port;
    c.auth = AuthMethod::Password;
    c.jump = Some(Jump::Connection("primero".into()));
    catalog.add(c).unwrap();
    let mut d = Connection::new("Final", "127.0.0.1", USER).unwrap();
    d.id = "final".into();
    d.port = inner.server.port;
    d.auth = AuthMethod::Password;
    d.jump = Some(Jump::Connection("segundo".into()));
    catalog.add(d).unwrap();

    let target = Target::from_resolved(&catalog.resolve("final").unwrap()).unwrap();
    let session = Session::connect(&target, &first.options(), TestPrompt::accept(), &no_cancel()).unwrap();
    assert_eq!(session.exec(b"echo dos-saltos", 100, Duration::from_secs(10), &no_cancel()).unwrap().stdout, b"dos-saltos\n");
    assert_eq!((first.server.stats.forwards.load(Ordering::Relaxed), second.server.stats.forwards.load(Ordering::Relaxed)), (1, 1));

    let mut options = first.options();
    options.agent_socket = Some(first.tmp.path().join("sin-agente.sock"));
    let by_address = Target::from_resolved(&catalog.resolve("destino").unwrap()).unwrap();
    assert_eq!(by_address.jump.as_ref().unwrap().auth, vec![AuthMethod::Agent, AuthMethod::Password]);
    Session::connect(&by_address, &options, TestPrompt::accept(), &no_cancel()).unwrap();
}

#[test]
fn los_fallos_de_un_salto_se_distinguen_de_los_del_destino() {
    let closed = Env::new();
    let inner = Env::new();
    let target = inner.target(AuthMethod::Password).with_jump(closed.target(AuthMethod::Password));
    let result = Session::connect(&target, &closed.options(), TestPrompt::accept(), &no_cancel());
    assert_eq!(err(result), SshError::Unreachable, "el bastión no reenvía");

    let bastion = Env::with(|options, _| options.forwarding = true);
    let target = inner.target(AuthMethod::Password).with_jump(bastion.target(AuthMethod::Password));
    let wrong = TestPrompt::with_passwords(&[Some("mala")]);
    let error = err(Session::connect(&target, &bastion.options(), wrong, &no_cancel()));
    assert_eq!(error, SshError::Jump(Box::new(SshError::AuthFailed)));
    assert_eq!(error.code(), "jump:auth_failed");
    assert_eq!(inner.server.stats.password_attempts.load(Ordering::Relaxed), 0);

    let mut hosts = KnownHosts::default();
    hosts.add("127.0.0.1", inner.server.port, new_key().public_key(), false).unwrap();
    hosts.save(&bastion.known_hosts).unwrap();
    let target = inner.target(AuthMethod::Password).with_jump(bastion.target(AuthMethod::Password));
    let result = Session::connect(&target, &bastion.options(), TestPrompt::accept(), &no_cancel());
    assert!(matches!(err(result), SshError::HostKeyChanged { .. }), "la clave del destino también se verifica a través del túnel");
}

// ---------------------------------------------------------------- interoperabilidad real

struct Sshd {
    child: std::process::Child,
    port: u16,
}

impl Drop for Sshd {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start_sshd(dir: &Path, authorized_keys: &Path) -> Option<Sshd> {
    use std::process::{Command, Stdio};
    let binary = ["/usr/sbin/sshd", "/usr/bin/sshd", "/sbin/sshd"].into_iter().find(|p| Path::new(p).exists())?;
    let host_key = dir.join("host_ed25519");
    let made = Command::new("ssh-keygen").args(["-q", "-t", "ed25519", "-N", "", "-f"]).arg(&host_key).status().ok()?;
    if !made.success() {
        return None;
    }
    let port = std::net::TcpListener::bind("127.0.0.1:0").ok()?.local_addr().ok()?.port();
    let config = dir.join("sshd_config");
    fs::write(
        &config,
        format!(
            "Port {port}\nListenAddress 127.0.0.1\nHostKey {}\nPidFile none\nAuthorizedKeysFile {}\nStrictModes no\nUsePAM no\nPasswordAuthentication no\nKbdInteractiveAuthentication no\nPubkeyAuthentication yes\nSubsystem sftp internal-sftp\nLogLevel ERROR\n",
            host_key.display(),
            authorized_keys.display()
        ),
    )
    .ok()?;
    let child = Command::new(binary).arg("-D").arg("-e").arg("-f").arg(&config).stdout(Stdio::null()).stderr(Stdio::null()).spawn().ok()?;
    let sshd = Sshd { child, port };
    for _ in 0..100 {
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return Some(sshd);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    None
}

/// Interoperabilidad con un `sshd` de OpenSSH real, lanzado sin privilegios con configuración y
/// claves temporales. Se ejecuta con `cargo test -p dux-ssh -- --ignored`.
#[test]
#[ignore = "necesita un sshd de OpenSSH instalado"]
fn interoperabilidad_con_openssh_sshd() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = fs::canonicalize(tmp.path()).unwrap();
    let user = std::env::var("USER").or_else(|_| std::env::var("LOGNAME")).expect("usuario del sistema");
    let key = keys::generate_ed25519(&dir.join("cliente"), "id_cliente", "interop", Some(&Secret::new("frase"))).unwrap();
    let authorized = dir.join("authorized_keys");
    fs::write(&authorized, format!("{}\n", key.public_line)).unwrap();
    let sshd = start_sshd(&dir, &authorized).expect("no se pudo lanzar sshd");

    let mut prompt = TestPrompt::new(HostKeyDecision::AcceptAndSave);
    prompt.passphrase = Some("frase".into());
    let prompt = Arc::new(prompt);
    let mut options = ConnectOptions::new(dir.join("known_hosts"));
    options.connect_timeout = Duration::from_secs(15);
    let mut target = Target::new("127.0.0.1", sshd.port, &user, vec![AuthMethod::KeyFile { path: dir.join("cliente/id_cliente") }]).unwrap();
    target.compression = true;
    let session = Session::connect(&target, &options, prompt.clone(), &no_cancel()).unwrap();

    let host_public = fs::read_to_string(dir.join("host_ed25519.pub")).unwrap();
    assert_eq!(session.host_key_fingerprint(), keys::fingerprint_of(&host_public).unwrap());
    let check = std::process::Command::new("ssh-keygen").arg("-F").arg(format!("[127.0.0.1]:{}", sshd.port)).arg("-f").arg(dir.join("known_hosts")).output().unwrap();
    assert!(check.status.success(), "ssh-keygen reconoce la entrada que escribimos");

    let strict = Arc::new(TestPrompt { passphrase: Some("frase".into()), ..TestPrompt::new(HostKeyDecision::Reject) });
    Session::connect(&target, &options, strict, &no_cancel()).unwrap();

    let vfs = session.sftp().unwrap();
    let work = dir.join("trabajo");
    vfs.make_dir(&dir, "trabajo").unwrap();
    let data = pattern(2_500_000);
    let local = dir.join("local.bin");
    fs::write(&local, &data).unwrap();
    let weird = work.join("it's $(touch pwned) \"raro\".bin");
    let up = transfer::upload(&vfs, &local, &weird, &TransferOptions::default(), &no_cancel(), &mut |_| {}).unwrap();
    assert_eq!((up.phase, up.bytes_done), (Phase::Done, 2_500_000));
    assert_eq!(fs::read(&weird).unwrap(), data);

    let listed: Vec<String> = vfs.list(&work).unwrap().into_iter().map(|e| e.display).collect();
    assert_eq!(listed, vec!["it's $(touch pwned) \"raro\".bin"]);
    assert_eq!(vfs.stat(&weird).unwrap().size, 2_500_000);

    let expected = std::process::Command::new("sha256sum").arg(&local).output().unwrap();
    let expected = String::from_utf8_lossy(&expected.stdout).split_whitespace().next().unwrap().to_string();
    assert_eq!(vfs.hash(&weird, "sha256").unwrap(), Some(expected));
    assert!(!work.join("pwned").exists() && !dir.join("pwned").exists());

    let down = dir.join("bajado.bin");
    transfer::download(&vfs, &weird, &down, &TransferOptions::default(), &no_cancel(), &mut |_| {}).unwrap();
    assert_eq!(fs::read(&down).unwrap(), data);

    vfs.rename(&weird, &work.join("b.bin"), false).unwrap();
    fs::write(work.join("c.bin"), b"c").unwrap();
    assert!(matches!(vfs.rename(&work.join("b.bin"), &work.join("c.bin"), false), Err(VfsError::AlreadyExists)));
    vfs.rename(&work.join("b.bin"), &work.join("c.bin"), true).unwrap();
    assert_eq!(fs::metadata(work.join("c.bin")).unwrap().len(), 2_500_000);
    assert!(matches!(vfs.make_dir(&dir, "trabajo"), Err(VfsError::AlreadyExists)));
    assert!(matches!(vfs.remove_dir(&work), Err(VfsError::NotEmpty)));
    vfs.set_modified(&work.join("c.bin"), 1_600_000_000_000).unwrap();
    assert_eq!(vfs.stat(&work.join("c.bin")).unwrap().modified_ms, Some(1_600_000_000_000));
    vfs.remove_file(&work.join("c.bin")).unwrap();
    vfs.remove_dir(&work).unwrap();
    assert!(matches!(vfs.list(&work), Err(VfsError::NotFound)));

    let output = session.exec(b"printf interop", 100, Duration::from_secs(10), &no_cancel()).unwrap();
    assert_eq!((output.stdout.as_slice(), output.exit_status), (&b"interop"[..], Some(0)));

    let (sender, events) = mpsc::channel();
    let mut terminal = session.open_terminal(&TerminalOptions { cols: 90, rows: 20, term: "xterm".into() }, Box::new(move |event| drop(sender.send(event)))).unwrap();
    terminal.write(b"stty size; echo fin-$TERM\n").unwrap();
    let mut seen = Vec::new();
    wait_for(&events, &mut seen, "fin-xterm");
    assert!(String::from_utf8_lossy(&seen).contains("20 90"), "{:?}", String::from_utf8_lossy(&seen));
    terminal.close();

    let other = Env::new();
    let jump_prompt = Arc::new(TestPrompt { passphrase: Some("frase".into()), ..TestPrompt::new(HostKeyDecision::AcceptAndSave) });
    let through = other.target(AuthMethod::Password).with_jump(target.clone());
    let tunneled = Session::connect(&through, &options, jump_prompt, &no_cancel()).unwrap();
    assert_eq!(tunneled.exec(b"echo tunel", 100, Duration::from_secs(10), &no_cancel()).unwrap().stdout, b"tunel\n");
}

/// Reenvío de agente con un `sshd` real: el shell de una conexión con `forward_agent` ve las
/// claves de un `ssh-agent` local temporal; sin la opción, no ve ninguna.
#[test]
#[ignore = "necesita un sshd de OpenSSH instalado"]
fn el_shell_ve_el_agente_local_solo_si_se_reenvia() {
    use std::process::{Command, Stdio};
    let tmp = tempfile::tempdir().unwrap();
    let dir = fs::canonicalize(tmp.path()).unwrap();
    let user = std::env::var("USER").or_else(|_| std::env::var("LOGNAME")).expect("usuario del sistema");
    let login = keys::generate_ed25519(&dir.join("cliente"), "id_cliente", "login", None).unwrap();
    let authorized = dir.join("authorized_keys");
    fs::write(&authorized, format!("{}\n", login.public_line)).unwrap();
    let sshd = start_sshd(&dir, &authorized).expect("no se pudo lanzar sshd");

    let socket = dir.join("agente.sock");
    let mut agent = Command::new("ssh-agent").arg("-D").arg("-a").arg(&socket).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    for _ in 0..100 {
        if socket.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let shared = keys::generate_ed25519(&dir.join("agente"), "id_agente", "reenviada", None).unwrap();
    let added = Command::new("ssh-add").arg(dir.join("agente/id_agente")).env("SSH_AUTH_SOCK", &socket).stdout(Stdio::null()).stderr(Stdio::null()).status().unwrap();
    assert!(added.success());
    let fingerprint = keys::fingerprint_of(&shared.public_line).unwrap();

    let mut options = ConnectOptions::new(dir.join("known_hosts"));
    options.connect_timeout = Duration::from_secs(15);
    options.agent_socket = Some(socket.clone());
    let shell_sees = |forward: bool, marker: &str| {
        let mut target = Target::new("127.0.0.1", sshd.port, &user, vec![AuthMethod::KeyFile { path: dir.join("cliente/id_cliente") }]).unwrap();
        target.forward_agent = forward;
        let session = Session::connect(&target, &options, Arc::new(TestPrompt::new(HostKeyDecision::AcceptAndSave)), &no_cancel()).unwrap();
        let (sender, events) = mpsc::channel();
        let mut terminal = session.open_terminal(&TerminalOptions::default(), Box::new(move |event| drop(sender.send(event)))).unwrap();
        terminal.write(format!("ssh-add -l 2>&1; echo {marker}-$((40+2))\n").as_bytes()).unwrap();
        let mut seen = Vec::new();
        wait_for(&events, &mut seen, &format!("{marker}-42"));
        terminal.close();
        String::from_utf8_lossy(&seen).into_owned()
    };
    let forwarded = shell_sees(true, "con");
    let plain = shell_sees(false, "sin");
    let _ = agent.kill();
    let _ = agent.wait();
    assert!(forwarded.contains(&fingerprint), "con reenvío se ve la clave del agente: {forwarded:?}");
    assert!(!plain.contains(&fingerprint), "sin reenvío no se ve: {plain:?}");
}
