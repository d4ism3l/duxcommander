//! «Abrir con…»: aplicaciones instaladas que abren un tipo de fichero, según la especificación de
//! entradas de escritorio y de asociaciones de freedesktop (`.desktop` y `mimeapps.list`).
//!
//! Las aplicaciones se vuelven a leer en cada consulta y se lanzan por su identificador, sin
//! intérprete de órdenes: la interfaz nunca envía una orden.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::Serialize;

/// Aplicación que se puede ofrecer.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct AppDto {
    /// Identificador de escritorio (`org.gnome.gedit.desktop`).
    pub id: String,
    pub name: String,
    pub comment: Option<String>,
    /// Es la predeterminada para el tipo.
    pub default: bool,
}

#[derive(Debug, Serialize)]
pub struct OpenWithDto {
    pub mime: String,
    pub apps: Vec<AppDto>,
}

#[derive(Debug, Clone)]
struct DesktopEntry {
    id: String,
    path: PathBuf,
    name: String,
    comment: Option<String>,
    exec: String,
    icon: Option<String>,
    mimes: Vec<String>,
    terminal: bool,
}

/// Dónde buscar: carpetas de datos (con `applications/` dentro) y de configuración.
pub struct Dirs {
    pub data: Vec<PathBuf>,
    pub config: Vec<PathBuf>,
    /// Escritorios actuales (`XDG_CURRENT_DESKTOP`), en minúsculas.
    pub desktops: Vec<String>,
}

impl Dirs {
    pub fn system() -> Dirs {
        let mut config = vec![match std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
            Some(home) => PathBuf::from(home),
            None => crate::roots::home_dir().join(".config"),
        }];
        let system = std::env::var("XDG_CONFIG_DIRS").ok().filter(|v| !v.is_empty()).unwrap_or_else(|| "/etc/xdg".to_owned());
        config.extend(system.split(':').filter(|d| !d.is_empty()).map(PathBuf::from));
        let desktops = std::env::var("XDG_CURRENT_DESKTOP")
            .unwrap_or_default()
            .split(':')
            .filter(|d| !d.is_empty())
            .map(str::to_lowercase)
            .collect();
        Dirs { data: crate::thumbs::data_dirs(), config, desktops }
    }
}

/// Deshace los escapes de un valor de `.desktop` (`\s`, `\n`, `\t`, `\r`, `\\`).
fn unescape_value(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    let mut chars = v.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

/// Lee el grupo `[Desktop Entry]` con nombres localizados a `lang`. `None` si no se ofrece.
fn parse_desktop(text: &str, id: &str, path: &Path, lang: &str, desktops: &[String]) -> Option<DesktopEntry> {
    let mut in_group = false;
    let mut values: HashMap<&str, &str> = HashMap::new();
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_group = line == "[Desktop Entry]";
            continue;
        }
        if !in_group || line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            values.entry(k.trim()).or_insert(v.trim());
        }
    }
    let get = |k: &str| values.get(k).copied();
    let localized = |k: &str| {
        let short = lang.split(['_', '.', '@']).next().unwrap_or(lang);
        [format!("{k}[{lang}]"), format!("{k}[{short}]")]
            .iter()
            .find_map(|key| values.get(key.as_str()).copied())
            .or_else(|| get(k))
            .map(unescape_value)
    };
    if get("Type") != Some("Application") || get("Hidden") == Some("true") || get("NoDisplay") == Some("true") {
        return None;
    }
    let listed = |k: &str| get(k).map(|v| v.split(';').filter(|d| !d.is_empty()).map(str::to_lowercase).collect::<Vec<_>>());
    if let Some(only) = listed("OnlyShowIn")
        && !only.iter().any(|d| desktops.contains(d))
    {
        return None;
    }
    if let Some(not) = listed("NotShowIn")
        && not.iter().any(|d| desktops.contains(d))
    {
        return None;
    }
    let exec = get("Exec")?.to_owned();
    if let Some(try_exec) = get("TryExec")
        && crate::thumbs::find_program(&unescape_value(try_exec)).is_none()
    {
        return None;
    }
    Some(DesktopEntry {
        id: id.to_owned(),
        path: path.to_path_buf(),
        name: localized("Name")?,
        comment: localized("Comment"),
        exec,
        icon: get("Icon").map(unescape_value),
        mimes: get("MimeType").map(|v| v.split(';').map(str::trim).filter(|m| !m.is_empty()).map(str::to_owned).collect()).unwrap_or_default(),
        terminal: get("Terminal") == Some("true"),
    })
}

/// Todas las entradas instaladas por identificador; la primera carpeta de datos manda.
fn scan_apps(dirs: &Dirs, lang: &str) -> HashMap<String, DesktopEntry> {
    let mut seen = HashSet::new();
    let mut apps = HashMap::new();
    for data in &dirs.data {
        let root = data.join("applications");
        let mut stack = vec![root.clone()];
        while let Some(dir) = stack.pop() {
            let Ok(read) = fs::read_dir(&dir) else { continue };
            for entry in read.flatten() {
                let path = entry.path();
                let Ok(ft) = entry.file_type() else { continue };
                if ft.is_dir() {
                    stack.push(path);
                    continue;
                }
                if path.extension().is_none_or(|e| e != "desktop") {
                    continue;
                }
                let Ok(rel) = path.strip_prefix(&root) else { continue };
                let id = rel.to_string_lossy().replace('/', "-");
                if !seen.insert(id.clone()) {
                    continue;
                }
                let Ok(text) = fs::read_to_string(&path) else { continue };
                if let Some(app) = parse_desktop(&text, &id, &path, lang, &dirs.desktops) {
                    apps.insert(id, app);
                }
            }
        }
    }
    apps
}

#[derive(Default)]
struct Assoc {
    defaults: Vec<String>,
    added: Vec<String>,
    removed: HashSet<String>,
}

/// Lee las listas `mimeapps.list` en orden de preferencia para `mime`.
fn read_assoc(dirs: &Dirs, mime: &str) -> Assoc {
    let mut files = Vec::new();
    for config in &dirs.config {
        files.extend(dirs.desktops.iter().map(|d| config.join(format!("{d}-mimeapps.list"))));
        files.push(config.join("mimeapps.list"));
    }
    for data in &dirs.data {
        let apps = data.join("applications");
        files.extend(dirs.desktops.iter().map(|d| apps.join(format!("{d}-mimeapps.list"))));
        files.push(apps.join("mimeapps.list"));
    }
    let mut assoc = Assoc::default();
    for file in files {
        let Ok(text) = fs::read_to_string(&file) else { continue };
        let mut group = "";
        for line in text.lines().map(str::trim) {
            if line.starts_with('[') {
                group = line;
                continue;
            }
            let Some((k, v)) = line.split_once('=') else { continue };
            if k.trim() != mime {
                continue;
            }
            let ids = v.split(';').map(str::trim).filter(|i| !i.is_empty()).map(str::to_owned);
            match group {
                "[Default Applications]" => assoc.defaults.extend(ids),
                "[Added Associations]" => assoc.added.extend(ids.filter(|i| !assoc.removed.contains(i))),
                "[Removed Associations]" => assoc.removed.extend(ids),
                _ => {}
            }
        }
    }
    assoc
}

/// Tipo MIME de `path` para elegir aplicación.
pub fn mime_of(path: &Path) -> String {
    if path.is_dir() {
        return "inode/directory".to_owned();
    }
    path.extension()
        .and_then(|e| crate::thumbs::mime_of_ext(&e.to_string_lossy()))
        .unwrap_or_else(|| "application/octet-stream".to_owned())
}

/// Aplicaciones para `mime`: la predeterminada primero, luego las asociadas y las demás por nombre.
fn apps_for(apps: &HashMap<String, DesktopEntry>, dirs: &Dirs, mime: &str) -> Vec<AppDto> {
    let assoc = read_assoc(dirs, mime);
    let mut parents = vec![mime.to_owned()];
    if mime.starts_with("text/") && mime != "text/plain" {
        parents.push("text/plain".to_owned());
    }
    let default = assoc.defaults.iter().find(|id| apps.contains_key(*id) && !assoc.removed.contains(*id)).cloned();
    let mut ids: Vec<String> = Vec::new();
    ids.extend(default.iter().cloned());
    ids.extend(assoc.added.iter().cloned());
    let mut rest: Vec<&DesktopEntry> = apps.values().filter(|a| a.mimes.iter().any(|m| parents.contains(m))).collect();
    rest.sort_by_key(|a| (a.name.to_lowercase(), a.id.clone()));
    ids.extend(rest.into_iter().map(|a| a.id.clone()));
    let mut taken = HashSet::new();
    ids.into_iter()
        .filter(|id| !assoc.removed.contains(id) && taken.insert(id.clone()))
        .filter_map(|id| apps.get(&id))
        .map(|a| AppDto { id: a.id.clone(), name: a.name.clone(), comment: a.comment.clone(), default: Some(&a.id) == default.as_ref() })
        .collect()
}

/// Parte `Exec` en argumentos según la especificación (comillas dobles con `\"`, `` \` ``, `\$`, `\\`).
fn split_exec(line: &str) -> Option<Vec<String>> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut started = false;
    let mut quoted = false;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                quoted = !quoted;
                started = true;
            }
            '\\' if quoted => current.push(chars.next()?),
            c if c.is_whitespace() && !quoted => {
                if started || !current.is_empty() {
                    args.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            c => current.push(c),
        }
    }
    if quoted {
        return None;
    }
    if started || !current.is_empty() {
        args.push(current);
    }
    Some(args)
}

/// Órdenes que lanzan `app` con `files`: una por fichero si solo acepta uno (`%f`, `%u`).
fn commands_for(app: &DesktopEntry, files: &[PathBuf]) -> Result<Vec<Vec<String>>, String> {
    let template = split_exec(&unescape_value(&app.exec)).filter(|a| !a.is_empty()).ok_or("bad_desktop_entry")?;
    let many = template.iter().any(|a| a == "%F" || a == "%U");
    let one = template.iter().any(|a| a.contains("%f") || a.contains("%u"));
    let groups: Vec<&[PathBuf]> = if many || !one { vec![files] } else { files.chunks(1).collect() };
    let mut out = Vec::new();
    for group in groups {
        let mut args = Vec::new();
        for arg in &template {
            match arg.as_str() {
                "%F" | "%U" => args.extend(group.iter().map(|p| p.to_string_lossy().into_owned())),
                "%i" => {
                    if let Some(icon) = &app.icon {
                        args.push("--icon".to_owned());
                        args.push(icon.clone());
                    }
                }
                _ => {
                    let mut text = String::new();
                    let mut chars = arg.chars();
                    while let Some(c) = chars.next() {
                        if c != '%' {
                            text.push(c);
                            continue;
                        }
                        match chars.next() {
                            Some('%') => text.push('%'),
                            Some('f' | 'u') => text.push_str(&group.first().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()),
                            Some('c') => text.push_str(&app.name),
                            Some('k') => text.push_str(&app.path.to_string_lossy()),
                            _ => {}
                        }
                    }
                    if !text.is_empty() || !arg.starts_with('%') {
                        args.push(text);
                    }
                }
            }
        }
        if app.terminal {
            let term = crate::thumbs::find_program("x-terminal-emulator").ok_or("no_terminal")?;
            args.splice(0..0, [term.to_string_lossy().into_owned(), "-e".to_owned()]);
        }
        out.push(args);
    }
    Ok(out)
}

fn lang() -> String {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()))
        .unwrap_or_else(|| "C".to_owned())
}

/// Aplicaciones que abren `paths` (las de la primera ruta).
pub fn list(dirs: &Dirs, paths: &[PathBuf]) -> Result<OpenWithDto, String> {
    let first = paths.first().ok_or("index_out_of_range")?;
    let mime = mime_of(first);
    let apps = scan_apps(dirs, &lang());
    Ok(OpenWithDto { apps: apps_for(&apps, dirs, &mime), mime })
}

/// Abre `paths` con la aplicación `id`, sin intérprete, en `cwd`.
pub fn launch(dirs: &Dirs, id: &str, paths: &[PathBuf], cwd: &Path) -> Result<(), String> {
    let apps = scan_apps(dirs, &lang());
    let app = apps.get(id).ok_or("app_not_found")?;
    for args in commands_for(app, paths)? {
        let (program, rest) = args.split_first().ok_or("bad_desktop_entry")?;
        let mut child = Command::new(program)
            .args(rest)
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| "open_failed".to_owned())?;
        std::thread::spawn(move || child.wait());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn desktop(dir: &Path, rel: &str, body: &str) {
        let path = dir.join("applications").join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, format!("[Desktop Entry]\nType=Application\n{body}")).unwrap();
    }

    #[test]
    fn ordena_predeterminada_asociadas_y_resto_y_respeta_lo_quitado() {
        let tmp = tempfile::tempdir().unwrap();
        let (home, sys, cfg) = (tmp.path().join("home"), tmp.path().join("sys"), tmp.path().join("cfg"));
        desktop(&sys, "zeta.desktop", "Name=Zeta\nExec=zeta %F\nMimeType=text/plain;");
        desktop(&sys, "alfa.desktop", "Name=Alfa\nName[es]=Alfa ES\nExec=alfa %f\nMimeType=text/x-csrc;");
        desktop(&sys, "oculta.desktop", "Name=Oculta\nExec=x\nNoDisplay=true\nMimeType=text/plain;");
        desktop(&sys, "solo-kde.desktop", "Name=KDE\nExec=x\nOnlyShowIn=KDE;\nMimeType=text/plain;");
        desktop(&sys, "quitada.desktop", "Name=Quitada\nExec=q\nMimeType=text/plain;");
        desktop(&sys, "org/sub.desktop", "Name=Sub\nExec=sub %u\n");
        desktop(&home, "zeta.desktop", "Name=Zeta casa\nExec=zeta2 %F\nMimeType=text/plain;");
        desktop(&sys, "ed.desktop", "Name=Editor\nExec=ed\n");
        fs::create_dir_all(&cfg).unwrap();
        fs::write(
            cfg.join("mimeapps.list"),
            "[Default Applications]\ntext/x-csrc=nada.desktop;org-sub.desktop\n[Added Associations]\ntext/x-csrc=ed.desktop;\n[Removed Associations]\ntext/x-csrc=quitada.desktop\n",
        )
        .unwrap();
        let dirs = Dirs { data: vec![home, sys], config: vec![cfg], desktops: vec!["x-cinnamon".into()] };
        let apps = scan_apps(&dirs, "es_ES.UTF-8");
        assert_eq!(apps["zeta.desktop"].name, "Zeta casa");
        assert_eq!(apps["alfa.desktop"].name, "Alfa ES");
        assert!(!apps.contains_key("oculta.desktop") && !apps.contains_key("solo-kde.desktop"));
        let got: Vec<(String, bool)> = apps_for(&apps, &dirs, "text/x-csrc").into_iter().map(|a| (a.id, a.default)).collect();
        assert_eq!(
            got,
            [("org-sub.desktop", true), ("ed.desktop", false), ("alfa.desktop", false), ("zeta.desktop", false)]
                .map(|(i, d)| (i.to_owned(), d))
        );
    }

    #[test]
    fn expande_exec_sin_interprete() {
        assert_eq!(split_exec(r#"sh -c "echo \"hola\" \$HOME" "" x"#).unwrap(), ["sh", "-c", "echo \"hola\" $HOME", "", "x"]);
        assert!(split_exec("abierta \"sin cerrar").is_none());
        let app = |exec: &str| DesktopEntry {
            id: "a.desktop".into(),
            path: PathBuf::from("/apps/a.desktop"),
            name: "Ap".into(),
            comment: None,
            exec: exec.into(),
            icon: Some("ico".into()),
            mimes: vec![],
            terminal: false,
        };
        let files = [PathBuf::from("/d/uno; rm -rf ~"), PathBuf::from("/d/$(dos)")];
        assert_eq!(
            commands_for(&app("prog --x %F"), &files).unwrap(),
            [vec!["prog", "--x", "/d/uno; rm -rf ~", "/d/$(dos)"]].map(|v| v.into_iter().map(String::from).collect::<Vec<_>>())
        );
        assert_eq!(commands_for(&app("prog %u"), &files).unwrap().len(), 2);
        assert_eq!(commands_for(&app("prog %i --name=%c %k %% %d"), &files[..1]).unwrap()[0], ["prog", "--icon", "ico", "--name=Ap", "/apps/a.desktop", "%"]);
        assert_eq!(commands_for(&app("prog"), &files).unwrap()[0], ["prog"]);
        assert_eq!(commands_for(&app(""), &files).unwrap_err(), "bad_desktop_entry");
    }

    #[test]
    #[ignore = "lee las aplicaciones instaladas en este equipo"]
    fn con_las_aplicaciones_del_sistema() {
        let dirs = Dirs::system();
        let apps = scan_apps(&dirs, &lang());
        for mime in ["text/plain", "image/png", "application/pdf", "inode/directory"] {
            let list = apps_for(&apps, &dirs, mime);
            eprintln!("{mime}: {:?}", list.iter().map(|a| format!("{}{}", a.name, if a.default { "*" } else { "" })).collect::<Vec<_>>());
            assert!(!list.is_empty(), "{mime}");
        }
    }
}
