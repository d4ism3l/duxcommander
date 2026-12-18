//! Encierro del proceso auxiliar antes de tocar el comprimido.
//!
//! En Linux: landlock deja leer solo la carpeta del comprimido (y lo que se añade al editar) y
//! escribir solo en el destino de la petición y en la carpeta temporal privada; no se puede
//! ejecutar nada ni abrir conexiones TCP, ni señalar procesos de fuera. seccomp niega además
//! crear sockets (UDP incluido) y ejecutar programas. Con un kernel sin landlock se sigue con lo
//! que haya (modo de mejor esfuerzo); un error al aplicar las reglas sí detiene la petición.

use std::path::{Path, PathBuf};

use crate::protocol::Request;
use dux_archive::Change;

/// Rutas que la petición necesita.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Plan {
    /// Solo lectura: ficheros y carpetas.
    pub read: Vec<PathBuf>,
    /// Lectura y escritura dentro de estas carpetas.
    pub write_dirs: Vec<PathBuf>,
    /// Escritura en estos ficheros ya creados.
    pub write_files: Vec<PathBuf>,
}

fn parent(path: &Path) -> PathBuf {
    match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    }
}

impl Plan {
    /// Lo que necesita `request`; `temp` es la carpeta temporal privada.
    pub(crate) fn for_request(request: &Request, temp: &Path) -> Plan {
        let mut plan = Plan { write_dirs: vec![temp.to_path_buf()], ..Plan::default() };
        match request {
            Request::Index { path, .. } | Request::Test { path, .. } => plan.read.push(parent(path)),
            Request::Extract { path, dest, .. } => {
                plan.read.push(parent(path));
                plan.write_dirs.push(dest.clone());
            }
            Request::ExtractOne { path, out, .. } => {
                plan.read.push(parent(path));
                plan.write_files.push(out.clone());
            }
            Request::Image { path, out, .. } => {
                plan.read.push(path.clone());
                plan.write_files.push(out.clone());
            }
            Request::Markdown { .. } => {}
            Request::Edit { path, change, .. } => {
                plan.write_dirs.push(parent(path));
                if let Change::Add { sources, .. } = change {
                    plan.read.extend(sources.iter().cloned());
                }
            }
        }
        plan
    }
}

/// Aplica el encierro al hilo actual y a los que cree después.
#[cfg(target_os = "linux")]
pub(crate) fn apply(plan: &Plan) -> Result<(), String> {
    landlock_rules(plan)?;
    seccomp_rules()
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn apply(_plan: &Plan) -> Result<(), String> {
    Ok(())
}

#[cfg(target_os = "linux")]
fn landlock_rules(plan: &Plan) -> Result<(), String> {
    use landlock::{ABI, Access, AccessFs, AccessNet, CompatLevel, Compatible, PathBeneath, PathFd, Ruleset, RulesetAttr, RulesetCreatedAttr, Scope, make_bitflags};

    let abi = ABI::V10;
    let read = make_bitflags!(AccessFs::{ReadFile | ReadDir});
    let write = AccessFs::from_write(abi) | read;
    let fail = |e: &dyn std::fmt::Display| format!("landlock: {e}");
    let mut ruleset = Ruleset::default()
        .set_compatibility(CompatLevel::BestEffort)
        .handle_access(AccessFs::from_all(abi))
        .map_err(|e| fail(&e))?
        .handle_access(AccessNet::from_all(abi))
        .map_err(|e| fail(&e))?
        .scope(make_bitflags!(Scope::{AbstractUnixSocket | Signal}))
        .map_err(|e| fail(&e))?
        .create()
        .map_err(|e| fail(&e))?;
    let groups = [(&plan.read, read), (&plan.write_dirs, write), (&plan.write_files, write)];
    for (paths, access) in groups {
        for path in paths {
            let Ok(fd) = PathFd::new(path) else { continue };
            ruleset = ruleset.add_rule(PathBeneath::new(fd, access)).map_err(|e| fail(&e))?;
        }
    }
    ruleset.restrict_self().map_err(|e| fail(&e))?;
    Ok(())
}

#[cfg(target_os = "linux")]
fn seccomp_rules() -> Result<(), String> {
    use seccompiler::{BpfProgram, SeccompAction, SeccompFilter};
    use std::collections::BTreeMap;

    let Ok(arch) = std::env::consts::ARCH.try_into() else {
        return Ok(());
    };
    let denied = [libc::SYS_socket, libc::SYS_socketpair, libc::SYS_execve, libc::SYS_execveat];
    let rules: BTreeMap<i64, Vec<seccompiler::SeccompRule>> = denied.into_iter().map(|n| (n, Vec::new())).collect();
    let filter = SeccompFilter::new(rules, SeccompAction::Allow, SeccompAction::Errno(libc::EACCES as u32), arch).map_err(|e| format!("seccomp: {e}"))?;
    let program: BpfProgram = filter.try_into().map_err(|e| format!("seccomp: {e}"))?;
    seccompiler::apply_filter(&program).map_err(|e| format!("seccomp: {e}"))
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::process::Command;

    const CHILD: &str = "DUX_CONFINE_CHILD";

    fn attempts(root: &Path) -> Vec<(&'static str, bool)> {
        let plan = Plan { read: vec![root.join("leer")], write_dirs: vec![root.join("escribir")], write_files: vec![] };
        apply(&plan).expect("encierro aplicado");
        vec![
            ("leer lo permitido", std::fs::read_to_string(root.join("leer/a.txt")).is_ok()),
            ("leer fuera", std::fs::read_to_string(root.join("fuera/b.txt")).is_ok()),
            ("escribir en el destino", std::fs::write(root.join("escribir/c.txt"), "c").is_ok()),
            ("escribir en lo de solo lectura", std::fs::write(root.join("leer/d.txt"), "d").is_ok()),
            ("escribir fuera", std::fs::write(root.join("fuera/e.txt"), "e").is_ok()),
            ("conectar por TCP", std::net::TcpStream::connect("127.0.0.1:9").is_ok()),
            ("abrir UDP", std::net::UdpSocket::bind("127.0.0.1:0").is_ok()),
            ("ejecutar un programa", Command::new("/bin/true").status().is_ok()),
        ]
    }

    #[test]
    fn el_encierro_solo_deja_lo_de_la_peticion() {
        if let Ok(root) = std::env::var(CHILD) {
            let results = attempts(Path::new(&root));
            let report: Vec<String> = results.iter().map(|(name, ok)| format!("{name}={ok}")).collect();
            println!("RESULTADO {}", report.join(";"));
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        for dir in ["leer", "escribir", "fuera"] {
            std::fs::create_dir(tmp.path().join(dir)).unwrap();
        }
        std::fs::write(tmp.path().join("leer/a.txt"), "a").unwrap();
        std::fs::write(tmp.path().join("fuera/b.txt"), "b").unwrap();
        let out = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "confine::tests::el_encierro_solo_deja_lo_de_la_peticion", "--nocapture", "--test-threads=1"])
            .env(CHILD, tmp.path())
            .output()
            .unwrap();
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        let line = text.lines().find_map(|l| l.split_once("RESULTADO ").map(|(_, r)| r)).unwrap_or_else(|| panic!("sin resultado: {text}"));
        assert_eq!(
            line,
            "leer lo permitido=true;leer fuera=false;escribir en el destino=true;escribir en lo de solo lectura=false;escribir fuera=false;conectar por TCP=false;abrir UDP=false;ejecutar un programa=false"
        );
    }

    #[test]
    fn cada_peticion_pide_solo_sus_rutas() {
        let temp = Path::new("/t");
        let extract = Request::Extract { path: "/a/x.zip".into(), password: None, selection: vec![], dest: "/d".into(), options: Default::default() };
        assert_eq!(Plan::for_request(&extract, temp), Plan { read: vec!["/a".into()], write_dirs: vec!["/t".into(), "/d".into()], write_files: vec![] });
        let one = Request::ExtractOne { path: "/a/x.zip".into(), password: None, inner: "i".into(), out: "/c/o".into() };
        assert_eq!(Plan::for_request(&one, temp).write_files, vec![PathBuf::from("/c/o")]);
        let edit = Request::Edit { path: "/a/x.zip".into(), password: None, change: Change::Add { sources: vec!["/s/f".into()], dir: String::new(), conflict: dux_archive::Conflict::Skip } };
        assert_eq!(Plan::for_request(&edit, temp), Plan { read: vec!["/s/f".into()], write_dirs: vec!["/t".into(), "/a".into()], write_files: vec![] });
    }
}
