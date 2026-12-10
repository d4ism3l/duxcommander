//! Botones y menú de usuario que lanzan un programa externo. El programa se ejecuta directamente,
//! sin intérprete de órdenes: los parámetros se parten primero en argumentos y después se
//! sustituyen los marcadores, así un nombre de fichero nunca puede añadir argumentos ni órdenes.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf, MAIN_SEPARATOR_STR};
use std::process::{Command, Stdio};

use crate::settings::UserItem;

/// Rutas que dan valor a los marcadores. Cada una es `None` si el panel no es una carpeta local.
#[derive(Debug, Default)]
pub struct Context {
    pub source: Option<PathBuf>,
    pub target: Option<PathBuf>,
    /// Nombre de la entrada bajo el cursor (o la primera marcada), relativo a `source`.
    pub current: Option<OsString>,
    /// Nombres marcados (o el del cursor si no hay marcados), relativos a `source`.
    pub selected: Vec<OsString>,
}

/// Parte `text` en argumentos por espacios; las comillas dobles agrupan y `""` dentro de ellas
/// es una comilla literal. Unas comillas sin cerrar son un error.
pub fn split_args(text: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut started = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                cur.push('"');
            }
            '"' => {
                quoted = !quoted;
                started = true;
            }
            c if c.is_whitespace() && !quoted => {
                if started {
                    out.push(std::mem::take(&mut cur));
                    started = false;
                }
            }
            c => {
                cur.push(c);
                started = true;
            }
        }
    }
    if quoted {
        return Err("user_cmd_bad_args".to_owned());
    }
    if started {
        out.push(cur);
    }
    Ok(out)
}

fn with_separator(dir: &Path) -> OsString {
    let mut s = dir.as_os_str().to_owned();
    if !s.to_string_lossy().ends_with(MAIN_SEPARATOR_STR) {
        s.push(MAIN_SEPARATOR_STR);
    }
    s
}

/// Un nombre relativo que empieza por `-` se pasa como `./-nombre`, para que el programa no lo
/// tome por una opción.
fn safe_rel(name: &OsStr) -> OsString {
    if name.to_string_lossy().starts_with('-') {
        let mut s = OsString::from(format!(".{MAIN_SEPARATOR_STR}"));
        s.push(name);
        s
    } else {
        name.to_owned()
    }
}

fn stem_and_ext(name: &OsStr) -> (OsString, OsString) {
    let text = name.to_string_lossy();
    match text.rfind('.') {
        Some(i) if i > 0 => (OsString::from(&text[..i]), OsString::from(&text[i + 1..])),
        _ => (name.to_owned(), OsString::new()),
    }
}

/// Sustituye los marcadores de un argumento: `%P` carpeta de origen y `%T` de destino (con
/// separador final, como en TC), `%N` nombre bajo el cursor, `%O` ese nombre sin extensión, `%E`
/// su extensión y `%%` un `%`. `%S` (los nombres marcados, uno por argumento) solo vale solo.
/// Un nombre al principio del argumento que empieza por `-` lleva delante `./` (ver `safe_rel`).
fn expand_one(arg: &str, ctx: &Context) -> Result<Vec<OsString>, String> {
    if arg == "%S" {
        if ctx.source.is_none() {
            return Err("user_cmd_not_local".to_owned());
        }
        return Ok(ctx.selected.iter().map(|n| safe_rel(n)).collect());
    }
    let mut out = OsString::new();
    let mut chars = arg.chars();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c.encode_utf8(&mut [0; 4]));
            continue;
        }
        let current = || ctx.current.as_ref().filter(|_| ctx.source.is_some()).ok_or_else(|| "user_cmd_not_local".to_owned());
        match chars.next() {
            Some('%') => out.push("%"),
            Some('P') => out.push(with_separator(ctx.source.as_ref().ok_or_else(|| "user_cmd_not_local".to_owned())?)),
            Some('T') => out.push(with_separator(ctx.target.as_ref().ok_or_else(|| "user_cmd_not_local".to_owned())?)),
            Some(c @ ('N' | 'O' | 'E')) => {
                let name = current()?;
                let part = match c {
                    'N' => name.clone(),
                    'O' => stem_and_ext(name).0,
                    _ => stem_and_ext(name).1,
                };
                out.push(if out.is_empty() { safe_rel(&part) } else { part });
            }
            _ => return Err("user_cmd_bad_args".to_owned()),
        }
    }
    Ok(vec![out])
}

/// Argumentos finales del programa.
pub fn expand(args: &str, ctx: &Context) -> Result<Vec<OsString>, String> {
    let mut out = Vec::new();
    for arg in split_args(args)? {
        out.extend(expand_one(&arg, ctx)?);
    }
    Ok(out)
}

/// Carpeta de trabajo: la del elemento (que puede ser `%P` o `%T`) o, si está vacía, la de origen.
fn work_dir(item: &UserItem, ctx: &Context) -> Option<PathBuf> {
    match item.dir.trim() {
        "" | "%P" => ctx.source.clone(),
        "%T" => ctx.target.clone(),
        dir => Some(PathBuf::from(dir)),
    }
}

/// Lanza el programa del elemento sin esperar a que termine.
pub fn launch(item: &UserItem, ctx: &Context) -> Result<(), String> {
    let program = item.program.trim();
    if program.is_empty() {
        return Err("user_cmd_no_program".to_owned());
    }
    let args = expand(&item.args, ctx)?;
    let mut cmd = Command::new(program);
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    if let Some(dir) = work_dir(item, ctx).filter(|d| d.is_dir()) {
        cmd.current_dir(dir);
    }
    cmd.spawn().map(|_| ()).map_err(|_| "user_cmd_failed".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> Context {
        Context {
            source: Some(PathBuf::from("/a b")),
            target: Some(PathBuf::from("/dest/")),
            current: Some("informe final.tar.gz".into()),
            selected: vec!["uno.txt".into(), "dos; rm -rf.txt".into()],
        }
    }

    #[test]
    fn partir_argumentos() {
        assert_eq!(split_args(r#"  -a "b c"  d""e "x ""y""" "" "#).unwrap(), vec!["-a", "b c", "de", "x \"y\"", ""]);
        assert!(split_args("\"abierto").is_err());
        assert!(split_args("").unwrap().is_empty());
    }

    #[test]
    fn marcadores() {
        let c = ctx();
        let sep = MAIN_SEPARATOR_STR;
        let got = expand(r#"--in "%P%N" -o %T%O.%E %S 100%%"#, &c).unwrap();
        assert_eq!(
            got,
            vec![
                OsString::from("--in"),
                OsString::from(format!("/a b{sep}informe final.tar.gz")),
                OsString::from("-o"),
                OsString::from("/dest/informe final.tar.gz"),
                OsString::from("uno.txt"),
                OsString::from("dos; rm -rf.txt"),
                OsString::from("100%"),
            ]
        );
        assert_eq!(expand("x%Sy", &c).unwrap_err(), "user_cmd_bad_args");
        let dash = Context { current: Some("-rf".into()), selected: vec!["-rf".into(), "a-b".into()], ..ctx() };
        assert_eq!(
            expand("%N %S --x=%N %P%N", &dash).unwrap(),
            vec![
                OsString::from(format!(".{sep}-rf")),
                OsString::from(format!(".{sep}-rf")),
                OsString::from("a-b"),
                OsString::from("--x=-rf"),
                OsString::from(format!("/a b{sep}-rf")),
            ]
        );
        assert_eq!(expand("%Q", &c).unwrap_err(), "user_cmd_bad_args");
        assert_eq!(expand("%", &c).unwrap_err(), "user_cmd_bad_args");
        let remote = Context { target: None, ..ctx() };
        assert_eq!(expand("%T", &remote).unwrap_err(), "user_cmd_not_local");
        assert_eq!(expand("--fijo", &remote).unwrap(), vec![OsString::from("--fijo")]);
    }

    #[test]
    fn nombre_sin_extension() {
        assert_eq!(stem_and_ext(OsStr::new(".bashrc")), (".bashrc".into(), "".into()));
        assert_eq!(stem_and_ext(OsStr::new("a.b.c")), ("a.b".into(), "c".into()));
    }

    #[cfg(unix)]
    #[test]
    fn lanza_sin_interprete() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("salida");
        let item = UserItem {
            title: "t".into(),
            program: "touch".into(),
            args: "%P%N".into(),
            ..Default::default()
        };
        let c = Context { source: Some(dir.path().into()), target: None, current: Some("salida".into()), selected: vec![] };
        launch(&item, &c).unwrap();
        for _ in 0..50 {
            if out.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(out.exists());
    }
}
