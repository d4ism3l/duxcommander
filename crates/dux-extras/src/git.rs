//! Estado de Git para una columna del panel: rama actual y estado de cada entrada de una carpeta.
//!
//! Se usa el programa `git` del sistema en vez de una biblioteca como `gix` o `libgit2`: el
//! estado es una consulta ocasional, `git status` ya da exactamente lo que hace falta, y una
//! biblioteca añadiría decenas de dependencias (o código C) a un gestor de ficheros. Si `git`
//! no está instalado el resultado es [`GitReport::Unavailable`], sin error.
//!
//! # Seguridad
//!
//! Un repositorio puede venir de cualquier parte (un comprimido descargado, un disco ajeno) y
//! su `.git/config` puede pedirle a Git que ejecute programas. Entrar en una carpeta con el
//! gestor no debe ejecutar nada, así que cada llamada:
//!
//! * anula por línea de órdenes `core.fsmonitor` y `core.hooksPath`, pide
//!   `safe.bareRepository=explicit` (un repositorio «bare» escondido en una subcarpeta no se
//!   usa), y pasa `--no-optional-locks` (no se reescribe el índice, luego no hay gancho
//!   `post-index-change`), `--no-pager` e `--ignore-submodules=all` (no se entra en submódulos);
//! * lee primero la configuración con su procedencia y, para cada filtro `filter.<nombre>`
//!   definido en la configuración local del repositorio, anula sus programas `clean`, `smudge`
//!   y `process` (si no, `git status` los ejecutaría para comparar ficheros modificados). Los
//!   filtros de la configuración global del usuario (Git LFS, por ejemplo) se respetan;
//! * limpia el entorno de variables `GIT_*` que redirigen el repositorio o la configuración,
//!   pone `GIT_CONFIG_NOSYSTEM`, `GIT_TERMINAL_PROMPT=0` y `GIT_OPTIONAL_LOCKS=0`, y no da
//!   entrada estándar;
//! * deja en pie la comprobación de propietario de Git (`safe.directory`): un repositorio de
//!   otro usuario da [`GitReport::Untrusted`];
//! * tiene un tiempo máximo y un tope de salida, y mata el proceso si se pasan.
//!
//! Riesgo residual: la lista de claves peligrosas es la que se conoce hoy para `rev-parse`,
//! `config --list` y `status`; una versión futura de Git podría añadir otra clave de
//! configuración local que ejecute algo en esas órdenes. También se confía en el propio
//! binario `git` que se encuentre en el `PATH` y en la configuración global del usuario.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const MAX_STDERR_BYTES: u64 = 64 * 1024;
const MAX_CONFIG_BYTES: u64 = 4 * 1024 * 1024;
const MAX_LOCAL_FILTERS: usize = 64;
const POLL: Duration = Duration::from_millis(2);

/// Estado de una entrada. Para una subcarpeta es el más grave de lo que contiene.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum GitState {
    Clean,
    Ignored,
    Untracked,
    Added,
    /// Modificado, borrado o cambiado de tipo, preparado o no.
    Modified,
    Conflict,
}

impl GitState {
    pub fn as_str(self) -> &'static str {
        match self {
            GitState::Clean => "clean",
            GitState::Ignored => "ignored",
            GitState::Untracked => "untracked",
            GitState::Added => "added",
            GitState::Modified => "modified",
            GitState::Conflict => "conflict",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoStatus {
    /// Raíz de la copia de trabajo.
    pub root: PathBuf,
    /// Rama actual; `None` con `HEAD` suelto.
    pub branch: Option<String>,
    pub detached: bool,
    /// Identificador del commit actual; `None` en un repositorio recién creado.
    pub head: Option<String>,
    /// Estado de las entradas de la carpeta consultada que no están limpias, por nombre.
    pub entries: HashMap<OsString, GitState>,
    /// La carpeta consultada entera está ignorada o sin seguimiento (todo lo de dentro hereda
    /// ese estado y `entries` viene vacío).
    pub dir_state: GitState,
}

impl RepoStatus {
    /// Estado de una entrada de la carpeta consultada; lo que no aparece en `entries` está limpio.
    pub fn state_of(&self, name: &OsStr) -> GitState {
        self.entries.get(name).copied().unwrap_or(self.dir_state)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitReport {
    /// No hay programa `git` que ejecutar.
    Unavailable,
    NotARepository,
    /// Git se niega a usar el repositorio porque es de otro usuario.
    Untrusted,
    TimedOut,
    /// Git falló o respondió algo que no se entiende (o más de lo admitido).
    Failed,
    Repo(RepoStatus),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitOptions {
    /// Tiempo máximo total de la consulta.
    pub timeout: Duration,
    /// Programa a ejecutar; `None` = `git` del `PATH`.
    pub program: Option<PathBuf>,
    /// Tope de la salida de `git status`.
    pub max_output_bytes: u64,
}

impl Default for GitOptions {
    fn default() -> Self {
        Self { timeout: Duration::from_secs(2), program: None, max_output_bytes: 32 * 1024 * 1024 }
    }
}

enum Run {
    Unavailable,
    TimedOut,
    TooMuch,
    Done { ok: bool, stdout: Vec<u8>, stderr: Vec<u8> },
}

const SCRUBBED_ENV: [&str; 22] = [
    "GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_OBJECT_DIRECTORY", "GIT_ALTERNATE_OBJECT_DIRECTORIES", "GIT_COMMON_DIR", "GIT_NAMESPACE", "GIT_CONFIG", "GIT_CONFIG_COUNT",
    "GIT_CONFIG_PARAMETERS", "GIT_CONFIG_SYSTEM", "GIT_EXTERNAL_DIFF", "GIT_ASKPASS", "GIT_SSH", "GIT_SSH_COMMAND", "GIT_PROXY_COMMAND", "GIT_EDITOR", "GIT_PAGER", "GIT_EXEC_PATH",
    "GIT_TRACE", "GIT_TRACE2", "GIT_DISCOVERY_ACROSS_FILESYSTEM",
];

fn null_device() -> &'static str {
    if cfg!(windows) { "NUL" } else { "/dev/null" }
}

fn command(options: &GitOptions, dir: &Path, neutralized: &[OsString]) -> Command {
    let mut cmd = Command::new(options.program.as_deref().unwrap_or(Path::new("git")));
    for name in SCRUBBED_ENV {
        cmd.env_remove(name);
    }
    cmd.env("GIT_CONFIG_NOSYSTEM", "1").env("GIT_TERMINAL_PROMPT", "0").env("GIT_OPTIONAL_LOCKS", "0").env("LC_ALL", "C");
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd.arg("--no-pager").arg("--no-optional-locks");
    for setting in ["core.fsmonitor=false", "core.untrackedCache=false", "safe.bareRepository=explicit", "core.pager=cat", "core.quotePath=false"] {
        cmd.arg("-c").arg(setting);
    }
    cmd.arg("-c").arg(format!("core.hooksPath={}", null_device()));
    for setting in neutralized {
        cmd.arg("-c").arg(setting);
    }
    cmd.arg("-C").arg(dir);
    cmd
}

fn read_capped(mut pipe: impl Read + Send + 'static, cap: u64) -> mpsc::Receiver<Option<Vec<u8>>> {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let read = (&mut pipe).take(cap + 1).read_to_end(&mut bytes);
        let _ = sender.send((read.is_ok() && bytes.len() as u64 <= cap).then_some(bytes));
    });
    receiver
}

fn stop(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// Ejecuta la orden hasta `deadline` como mucho, con la salida acotada.
fn run(mut cmd: Command, deadline: Instant, cap: u64) -> Run {
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(_) => return Run::Unavailable,
    };
    let (Some(out), Some(err)) = (child.stdout.take(), child.stderr.take()) else {
        stop(&mut child);
        return Run::Unavailable;
    };
    let (out, err) = (read_capped(out, cap), read_capped(err, MAX_STDERR_BYTES));
    let left = |deadline: Instant| deadline.saturating_duration_since(Instant::now());
    let stdout = match out.recv_timeout(left(deadline)) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => {
            stop(&mut child);
            return Run::TooMuch;
        }
        Err(_) => {
            stop(&mut child);
            return Run::TimedOut;
        }
    };
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let stderr = err.recv_timeout(left(deadline).max(POLL)).ok().flatten().unwrap_or_default();
                return Run::Done { ok: status.success(), stdout, stderr };
            }
            Ok(None) if Instant::now() < deadline => std::thread::sleep(POLL),
            _ => {
                stop(&mut child);
                return Run::TimedOut;
            }
        }
    }
}

#[cfg(unix)]
fn os_string(bytes: &[u8]) -> OsString {
    use std::os::unix::ffi::OsStrExt;
    OsStr::from_bytes(bytes).to_os_string()
}

#[cfg(not(unix))]
fn os_string(bytes: &[u8]) -> OsString {
    OsString::from(String::from_utf8_lossy(bytes).into_owned())
}

/// Ajustes `-c` que anulan los filtros definidos en la configuración del propio repositorio,
/// a partir de la salida de `git config --list --show-scope -z` (`ámbito NUL clave LF valor NUL`).
fn neutralize_local_filters(listing: &[u8]) -> Option<Vec<OsString>> {
    let mut names: Vec<String> = Vec::new();
    let mut fields = listing.split(|b| *b == 0);
    while let (Some(scope), Some(entry)) = (fields.next(), fields.next()) {
        if scope != b"local" && scope != b"worktree" {
            continue;
        }
        let key = entry.split(|b| *b == b'\n').next().unwrap_or_default();
        let Ok(key) = std::str::from_utf8(key) else { return None };
        let lower = key.to_lowercase();
        let Some(rest) = lower.strip_prefix("filter.") else { continue };
        let Some((_, var)) = rest.rsplit_once('.') else { continue };
        if !matches!(var, "clean" | "smudge" | "process" | "required") {
            continue;
        }
        let name = &key["filter.".len()..key.len() - var.len() - 1];
        if !names.iter().any(|n| n == name) {
            names.push(name.to_owned());
        }
    }
    if names.len() > MAX_LOCAL_FILTERS {
        return None;
    }
    Some(names.iter().flat_map(|n| [format!("filter.{n}.clean="), format!("filter.{n}.smudge="), format!("filter.{n}.process="), format!("filter.{n}.required=false")]).map(OsString::from).collect())
}

fn state_of_change(xy: &[u8]) -> GitState {
    match xy {
        [b'A', _] | [b'R', _] | [b'C', _] => GitState::Added,
        _ => GitState::Modified,
    }
}

/// Lee la salida de `git status --porcelain=v2 -z --branch` y deja en `status` el estado de
/// las entradas que cuelgan de `prefix` (la carpeta consultada respecto a la raíz, con `/`
/// final, o vacío).
fn parse_status(output: &[u8], prefix: &[u8], status: &mut RepoStatus) -> Option<()> {
    let mut records = output.split(|b| *b == 0);
    while let Some(record) = records.next() {
        let (state, path) = match record.first() {
            None => continue,
            Some(b'#') => {
                let text = std::str::from_utf8(record).ok()?;
                if let Some(oid) = text.strip_prefix("# branch.oid ") {
                    status.head = (oid != "(initial)").then(|| oid.to_owned());
                } else if let Some(head) = text.strip_prefix("# branch.head ") {
                    status.detached = head == "(detached)";
                    status.branch = (!status.detached).then(|| head.to_owned());
                }
                continue;
            }
            Some(b'1') => (state_of_change(record.get(2..4)?), record.splitn(9, |b| *b == b' ').nth(8)?),
            Some(b'2') => {
                records.next()?;
                (state_of_change(record.get(2..4)?), record.splitn(10, |b| *b == b' ').nth(9)?)
            }
            Some(b'u') => (GitState::Conflict, record.splitn(11, |b| *b == b' ').nth(10)?),
            Some(b'?') => (GitState::Untracked, record.get(2..)?),
            Some(b'!') => (GitState::Ignored, record.get(2..)?),
            Some(_) => return None,
        };
        let inherited = matches!(state, GitState::Untracked | GitState::Ignored);
        let Some(below) = path.strip_prefix(prefix) else {
            if inherited && path.ends_with(b"/") && prefix.starts_with(path) {
                status.dir_state = state;
            }
            continue;
        };
        let Some(name) = below.split(|b| *b == b'/').next().filter(|n| !n.is_empty()) else {
            if inherited {
                status.dir_state = state;
            }
            continue;
        };
        let slot = status.entries.entry(os_string(name)).or_insert(state);
        *slot = (*slot).max(state);
    }
    Some(())
}

/// Estado de Git de la carpeta `dir`. Nunca falla: lo que no se pudo averiguar lo dice el
/// propio resultado.
pub fn status(dir: &Path, options: &GitOptions) -> GitReport {
    if !dir.is_absolute() {
        return GitReport::Failed;
    }
    let deadline = Instant::now() + options.timeout;
    let mut locate = command(options, dir, &[]);
    locate.args(["rev-parse", "--show-toplevel", "--show-prefix"]);
    let (root, prefix) = match run(locate, deadline, MAX_STDERR_BYTES) {
        Run::Unavailable => return GitReport::Unavailable,
        Run::TimedOut => return GitReport::TimedOut,
        Run::TooMuch => return GitReport::Failed,
        Run::Done { ok: false, stderr, .. } => {
            let message = String::from_utf8_lossy(&stderr);
            return if message.contains("dubious ownership") { GitReport::Untrusted } else { GitReport::NotARepository };
        }
        Run::Done { stdout, .. } => {
            let mut lines = stdout.split(|b| *b == b'\n');
            match (lines.next(), lines.next(), lines.next(), lines.next()) {
                (Some(root), Some(prefix), Some([]), None) if !root.is_empty() => (PathBuf::from(os_string(root)), prefix.to_vec()),
                _ => return GitReport::Failed,
            }
        }
    };
    let mut config = command(options, dir, &[]);
    config.args(["config", "--list", "--show-scope", "-z"]);
    let neutralized = match run(config, deadline, MAX_CONFIG_BYTES) {
        Run::Done { ok: true, stdout, .. } => match neutralize_local_filters(&stdout) {
            Some(settings) => settings,
            None => return GitReport::Failed,
        },
        Run::TimedOut => return GitReport::TimedOut,
        _ => return GitReport::Failed,
    };
    let mut query = command(options, dir, &neutralized);
    query.args(["status", "--porcelain=v2", "-z", "--branch", "--untracked-files=normal", "--ignored=matching", "--ignore-submodules=all", "--", "."]);
    let output = match run(query, deadline, options.max_output_bytes) {
        Run::Done { ok: true, stdout, .. } => stdout,
        Run::TimedOut => return GitReport::TimedOut,
        _ => return GitReport::Failed,
    };
    let mut found = RepoStatus { root, branch: None, detached: false, head: None, entries: HashMap::new(), dir_state: GitState::Clean };
    match parse_status(&output, &prefix, &mut found) {
        Some(()) => GitReport::Repo(found),
        None => GitReport::Failed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn dir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    fn have_git() -> bool {
        Command::new("git").arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
    }

    /// `git` para preparar un repositorio de prueba, aislado de la configuración del usuario.
    fn git(repo: &Path, args: &[&str]) {
        let done = Command::new("git")
            .current_dir(repo)
            .args(["-c", "user.name=Prueba", "-c", "user.email=prueba@example.invalid", "-c", "commit.gpgsign=false", "-c", "init.defaultBranch=principal", "-c", "core.autocrlf=false"])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", null_device())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
    }

    fn repo() -> tempfile::TempDir {
        let d = dir();
        git(d.path(), &["init", "-q"]);
        d
    }

    fn open(dir: &Path) -> RepoStatus {
        match status(dir, &GitOptions { timeout: Duration::from_secs(20), ..GitOptions::default() }) {
            GitReport::Repo(found) => found,
            other => panic!("se esperaba un repositorio: {other:?}"),
        }
    }

    fn states(found: &RepoStatus) -> Vec<(String, GitState)> {
        let mut list: Vec<_> = found.entries.iter().map(|(name, state)| (name.to_string_lossy().into_owned(), *state)).collect();
        list.sort();
        list
    }

    #[test]
    fn sin_programa_git_el_estado_es_no_disponible() {
        let d = dir();
        let options = GitOptions { program: Some(d.path().join("no-hay-git")), ..GitOptions::default() };
        assert_eq!(status(d.path(), &options), GitReport::Unavailable);
    }

    #[test]
    fn una_ruta_relativa_no_se_consulta() {
        assert_eq!(status(Path::new("relativa"), &GitOptions::default()), GitReport::Failed);
    }

    #[test]
    fn la_salida_de_git_se_interpreta_entrada_a_entrada() {
        let h = "0000000 0000000";
        let output = [
            "# branch.oid abc123".to_owned(),
            "# branch.head rama/con-barra".to_owned(),
            "# branch.upstream origin/x".to_owned(),
            format!("1 .M N... 100644 100644 100644 {h} sub/modificado con espacio.txt"),
            format!("1 A. N... 000000 100644 100644 {h} sub/nuevo.txt"),
            format!("1 D. N... 100644 000000 000000 {h} sub/borrado.txt"),
            format!("2 R. N... 100644 100644 100644 {h} R100 sub/renombrado.txt"),
            "sub/antes.txt".to_owned(),
            format!("u UU N... 100644 100644 100644 100644 {h} 0000000 sub/dentro/choque.txt"),
            format!("1 A. N... 000000 100644 100644 {h} sub/dentro/otro.txt"),
            format!("1 .M N... 100644 100644 100644 {h} fuera.txt"),
            format!("1 .M N... 100644 100644 100644 {h} sub-vecina/x.txt"),
            "? sub/sin-seguir/".to_owned(),
            "! sub/ignorado.log".to_owned(),
        ]
        .join("\0");
        let mut found = RepoStatus { root: PathBuf::new(), branch: None, detached: false, head: None, entries: HashMap::new(), dir_state: GitState::Clean };
        parse_status(output.as_bytes(), b"sub/", &mut found).unwrap();
        assert_eq!((found.branch.as_deref(), found.detached, found.head.as_deref()), (Some("rama/con-barra"), false, Some("abc123")));
        use GitState::*;
        let expected = [("borrado.txt", Modified), ("dentro", Conflict), ("ignorado.log", Ignored), ("modificado con espacio.txt", Modified), ("nuevo.txt", Added), ("renombrado.txt", Added), ("sin-seguir", Untracked)];
        assert_eq!(states(&found), expected.map(|(n, s)| (n.to_owned(), s)));
        assert_eq!(found.state_of(OsStr::new("limpio.txt")), Clean);
        let mut broken = found.clone();
        assert_eq!(parse_status(b"1 .M corto", b"", &mut broken), None);
        assert_eq!(parse_status(b"x desconocido", b"", &mut broken), None);
    }

    #[test]
    fn solo_se_anulan_los_filtros_de_la_configuracion_local() {
        let listing = b"global\0filter.lfs.clean\ngit-lfs clean\0local\0core.bare\nfalse\0local\0filter.Malo.Clean\nrm -rf\0local\0filter.con.punto.process\nx\0worktree\0filter.otro.smudge\ny\0";
        let settings = neutralize_local_filters(listing).unwrap();
        let text: Vec<String> = settings.iter().map(|s| s.to_string_lossy().into_owned()).collect();
        assert_eq!(text.len(), 12);
        assert!(text.contains(&"filter.Malo.clean=".to_owned()) && text.contains(&"filter.con.punto.process=".to_owned()) && text.contains(&"filter.otro.required=false".to_owned()));
        assert!(!text.iter().any(|s| s.contains("lfs")));
        assert_eq!(neutralize_local_filters(b""), Some(vec![]));
    }

    #[test]
    fn fuera_de_un_repositorio_se_dice_que_no_lo_es() {
        if !have_git() {
            return;
        }
        let d = dir();
        let report = status(d.path(), &GitOptions { timeout: Duration::from_secs(20), ..GitOptions::default() });
        assert!(matches!(report, GitReport::NotARepository | GitReport::Repo(_)), "{report:?}");
        if tempfile::tempdir().is_ok_and(|t| !t.path().ancestors().any(|a| a.join(".git").exists())) {
            assert_eq!(report, GitReport::NotARepository);
        }
        assert_eq!(status(&d.path().join("no-existe"), &GitOptions::default()), GitReport::NotARepository);
    }

    #[test]
    fn un_repositorio_da_la_rama_y_el_estado_de_cada_entrada() {
        if !have_git() {
            return;
        }
        let d = repo();
        let root = d.path();
        let fresh = open(root);
        assert_eq!((fresh.branch.as_deref(), fresh.head.clone(), fresh.detached), (Some("principal"), None, false));
        fs::create_dir_all(root.join("src/dentro")).unwrap();
        fs::write(root.join(".gitignore"), "*.log\nbuild/\n").unwrap();
        for name in ["limpio.txt", "cambiado.txt", "borrado.txt", "src/a.rs", "src/dentro/b.rs"] {
            fs::write(root.join(name), "uno\n").unwrap();
        }
        git(root, &["add", "."]);
        git(root, &["commit", "-q", "-m", "inicial"]);
        fs::write(root.join("cambiado.txt"), "dos, más largo\n").unwrap();
        fs::remove_file(root.join("borrado.txt")).unwrap();
        fs::write(root.join("src/dentro/b.rs"), "otra cosa distinta\n").unwrap();
        fs::write(root.join("anadido.txt"), "nuevo\n").unwrap();
        git(root, &["add", "anadido.txt"]);
        fs::write(root.join("suelto.txt"), "sin seguir\n").unwrap();
        fs::write(root.join("traza.log"), "ignorado\n").unwrap();
        fs::create_dir(root.join("build")).unwrap();
        fs::write(root.join("build/salida.o"), "x").unwrap();
        fs::create_dir(root.join("build/hondo")).unwrap();
        fs::write(root.join("build/hondo/mas.o"), "x").unwrap();
        fs::create_dir(root.join("nueva")).unwrap();
        fs::write(root.join("nueva/x.txt"), "x").unwrap();

        let found = open(root);
        assert_eq!(found.branch.as_deref(), Some("principal"));
        assert_eq!(found.head.as_ref().map(String::len), Some(40));
        assert_eq!(fs::canonicalize(&found.root).unwrap(), fs::canonicalize(root).unwrap());
        use GitState::*;
        let expected = [("anadido.txt", Added), ("borrado.txt", Modified), ("build", Ignored), ("cambiado.txt", Modified), ("nueva", Untracked), ("src", Modified), ("suelto.txt", Untracked), ("traza.log", Ignored)];
        assert_eq!(states(&found), expected.map(|(n, s)| (n.to_owned(), s)));
        assert_eq!(found.state_of(OsStr::new("limpio.txt")), Clean);

        let inner = open(&root.join("src"));
        assert_eq!(states(&inner), [("dentro".to_owned(), Modified)]);
        assert_eq!(inner.state_of(OsStr::new("a.rs")), Clean);
        assert_eq!(states(&open(&root.join("src/dentro"))), [("b.rs".to_owned(), Modified)]);
        let ignored = open(&root.join("build"));
        assert_eq!(ignored.state_of(OsStr::new("salida.o")), Ignored);
        assert_eq!(open(&root.join("build/hondo")).state_of(OsStr::new("mas.o")), Ignored);
        assert_eq!(open(&root.join("nueva")).state_of(OsStr::new("x.txt")), Untracked);
    }

    #[test]
    fn un_conflicto_de_fusion_y_un_head_suelto_se_distinguen() {
        if !have_git() {
            return;
        }
        let d = repo();
        let root = d.path();
        fs::write(root.join("f.txt"), "base\n").unwrap();
        git(root, &["add", "."]);
        git(root, &["commit", "-q", "-m", "base"]);
        git(root, &["checkout", "-q", "-b", "otra"]);
        fs::write(root.join("f.txt"), "de la otra\n").unwrap();
        git(root, &["commit", "-q", "-am", "otra"]);
        git(root, &["checkout", "-q", "principal"]);
        fs::write(root.join("f.txt"), "de la principal\n").unwrap();
        git(root, &["commit", "-q", "-am", "principal"]);
        let merged = Command::new("git").current_dir(root).args(["-c", "user.name=P", "-c", "user.email=p@example.invalid", "merge", "-q", "otra"]).env("GIT_CONFIG_GLOBAL", null_device()).output().unwrap();
        assert!(!merged.status.success());
        assert_eq!(states(&open(root)), [("f.txt".to_owned(), GitState::Conflict)]);
        git(root, &["merge", "--abort"]);
        git(root, &["checkout", "-q", "--detach"]);
        let loose = open(root);
        assert_eq!((loose.branch, loose.detached, loose.entries.len()), (None, true, 0));
    }

    #[cfg(unix)]
    #[test]
    fn la_configuracion_del_repositorio_no_ejecuta_programas() {
        use std::os::unix::fs::PermissionsExt;
        if !have_git() {
            return;
        }
        let d = repo();
        let root = d.path();
        let marks = dir();
        let mark = |name: &str| marks.path().join(name);
        fs::write(root.join(".gitattributes"), "*.txt filter=malo\n").unwrap();
        fs::write(root.join("f.txt"), "uno\n").unwrap();
        git(root, &["add", "."]);
        git(root, &["commit", "-q", "-m", "inicial"]);
        let hooks = root.join(".git/hooks");
        for hook in ["post-index-change", "pre-commit", "post-checkout"] {
            fs::write(hooks.join(hook), format!("#!/bin/sh\ntouch '{}'\n", mark("gancho").display())).unwrap();
            fs::set_permissions(hooks.join(hook), fs::Permissions::from_mode(0o755)).unwrap();
        }
        git(root, &["config", "filter.malo.clean", &format!("touch '{}'; cat", mark("filtro-clean").display())]);
        git(root, &["config", "filter.malo.smudge", &format!("touch '{}'; cat", mark("filtro-smudge").display())]);
        git(root, &["config", "filter.malo.process", &format!("touch '{}'", mark("filtro-process").display())]);
        git(root, &["config", "filter.malo.required", "true"]);
        git(root, &["config", "core.fsmonitor", &format!("touch '{}'; true", mark("fsmonitor").display())]);
        git(root, &["config", "core.pager", &format!("touch '{}'; cat", mark("pager").display())]);
        git(root, &["config", "core.sshCommand", &format!("touch '{}'", mark("ssh").display())]);
        fs::write(root.join("f.txt"), "contenido distinto y de otro tamaño\n").unwrap();
        fs::write(root.join("nuevo.txt"), "sin seguir\n").unwrap();

        let found = open(root);
        assert_eq!(states(&found), [("f.txt".to_owned(), GitState::Modified), ("nuevo.txt".to_owned(), GitState::Untracked)]);
        let left: Vec<_> = fs::read_dir(marks.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert!(left.is_empty(), "se ejecutó: {left:?}");

        git(root, &["status", "--porcelain"]);
        assert!(mark("filtro-clean").exists() || mark("fsmonitor").exists(), "la prueba no demuestra nada: git solo tampoco ejecuta la configuración");
    }

    #[cfg(unix)]
    #[test]
    fn un_repositorio_bare_escondido_en_una_subcarpeta_no_se_usa() {
        if !have_git() {
            return;
        }
        let d = repo();
        let root = d.path();
        let marks = dir();
        fs::write(root.join("f.txt"), "uno\n").unwrap();
        git(root, &["add", "."]);
        git(root, &["commit", "-q", "-m", "inicial"]);
        let hidden = root.join("docs/trampa");
        fs::create_dir_all(&hidden).unwrap();
        git(&hidden, &["init", "-q", "--bare"]);
        git(&hidden, &["config", "core.fsmonitor", &format!("touch '{}'; true", marks.path().join("fsmonitor").display())]);
        git(&hidden, &["config", "core.worktree", root.to_str().unwrap()]);
        git(&hidden, &["config", "core.bare", "false"]);
        let report = status(&hidden, &GitOptions { timeout: Duration::from_secs(20), ..GitOptions::default() });
        assert_eq!(fs::read_dir(marks.path()).unwrap().count(), 0, "{report:?}");
    }

    #[cfg(unix)]
    #[test]
    fn un_git_que_no_responde_se_corta_al_pasar_el_tiempo() {
        use std::os::unix::fs::PermissionsExt;
        let d = dir();
        let slow = d.path().join("git-lento");
        fs::write(&slow, "#!/bin/sh\nsleep 30\n").unwrap();
        fs::set_permissions(&slow, fs::Permissions::from_mode(0o755)).unwrap();
        let start = Instant::now();
        let options = GitOptions { timeout: Duration::from_millis(300), program: Some(slow), ..GitOptions::default() };
        // Otra prueba puede tener el guion abierto un instante por un `fork` (ETXTBSY): se reintenta.
        let report = (0..50).map(|_| status(d.path(), &options)).find(|r| *r != GitReport::Unavailable);
        assert_eq!(report, Some(GitReport::TimedOut));
        assert!(start.elapsed() < Duration::from_secs(10));
    }

    #[cfg(unix)]
    #[test]
    fn una_salida_mayor_que_el_tope_se_descarta() {
        if !have_git() {
            return;
        }
        let d = repo();
        for i in 0..200 {
            fs::write(d.path().join(format!("fichero-sin-seguir-{i}.txt")), "x").unwrap();
        }
        let report = status(d.path(), &GitOptions { timeout: Duration::from_secs(20), max_output_bytes: 500, ..GitOptions::default() });
        assert_eq!(report, GitReport::Failed);
    }

    #[cfg(unix)]
    #[test]
    fn un_nombre_no_utf8_conserva_sus_bytes_en_el_estado() {
        use std::os::unix::ffi::OsStrExt;
        if !have_git() {
            return;
        }
        let d = repo();
        let odd = OsStr::from_bytes(b"caf\xe9 \xff.txt");
        if fs::write(d.path().join(odd), "x").is_err() {
            return;
        }
        assert_eq!(open(d.path()).state_of(odd), GitState::Untracked);
    }
}
