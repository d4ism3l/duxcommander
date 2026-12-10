//! Terminales integradas: un shell local con PTY (`portable-pty`) o un shell remoto sobre la
//! sesión SSH de un panel conectado (`dux_ssh::terminal`).
//!
//! La salida viaja a la interfaz en base64 por un `Channel`, en trozos tal como llegan, para que
//! xterm.js decodifique el UTF-8 aunque un carácter quede partido entre dos trozos. La entrada
//! del usuario llega como texto y se escribe tal cual en el shell: la terminal no interpreta nada.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use base64::Engine;
use dux_ssh::terminal::{Terminal, TerminalEvent, TerminalOptions};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use serde::Serialize;
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager, State};

use crate::remote::{self, Remotes};

const MAX_TERMINALS: usize = 16;
const MAX_SIDE: u16 = 2000;
const READ_CHUNK: usize = 16 * 1024;

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TermMsg {
    Data { data: String },
    Exit { code: Option<u32> },
    Closed,
}

#[derive(Debug, Clone, Serialize)]
pub struct TermInfo {
    pub id: u64,
    pub title: String,
    pub remote: bool,
}

struct LocalTerm {
    master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    child: Box<dyn Child + Send + Sync>,
}

enum Backend {
    Local(LocalTerm),
    Ssh(Terminal),
}

#[derive(Default)]
pub struct Terms {
    next: AtomicU64,
    open: Mutex<HashMap<u64, Arc<Mutex<Backend>>>>,
}

fn side(value: u16) -> u16 {
    value.clamp(1, MAX_SIDE)
}

fn data_msg(bytes: &[u8]) -> TermMsg {
    TermMsg::Data { data: base64::engine::general_purpose::STANDARD.encode(bytes) }
}

fn pty_error<E>(_: E) -> String {
    "terminal_failed".to_owned()
}

/// Nombre corto para la pestaña: la última carpeta, o la ruta entera si es la raíz.
fn title_of(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    let name = trimmed.rsplit(['/', '\\']).next().unwrap_or("");
    if name.is_empty() { path.to_owned() } else { name.to_owned() }
}

fn open_local(dir: &Path, cols: u16, rows: u16, on_event: Channel<TermMsg>) -> Result<Backend, String> {
    if !dir.is_dir() {
        return Err("not_a_directory".to_owned());
    }
    let pair = native_pty_system()
        .openpty(PtySize { rows: side(rows), cols: side(cols), pixel_width: 0, pixel_height: 0 })
        .map_err(pty_error)?;
    let mut command = CommandBuilder::new_default_prog();
    command.cwd(dir);
    command.env("TERM", "xterm-256color");
    command.env("COLORTERM", "truecolor");
    let child = pair.slave.spawn_command(command).map_err(pty_error)?;
    drop(pair.slave);
    let mut reader = pair.master.try_clone_reader().map_err(pty_error)?;
    let writer = pair.master.take_writer().map_err(pty_error)?;
    std::thread::spawn(move || {
        let mut buffer = vec![0u8; READ_CHUNK];
        loop {
            match reader.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if on_event.send(data_msg(&buffer[..n])).is_err() {
                        break;
                    }
                }
            }
        }
        let _ = on_event.send(TermMsg::Closed);
    });
    Ok(Backend::Local(LocalTerm { master: pair.master, writer, child }))
}

fn open_ssh(remotes: &Remotes, path: &str, cols: u16, rows: u16, on_event: Channel<TermMsg>) -> Result<Backend, String> {
    let (authority, inner) = remote::split_remote(path).ok_or("not_found")?;
    let conn = remotes.get(&authority)?;
    let session = conn.ssh_session().ok_or("terminal_ftp_unsupported")?;
    let options = TerminalOptions { cols: u32::from(side(cols)), rows: u32::from(side(rows)), ..TerminalOptions::default() };
    let terminal = session
        .open_terminal(
            &options,
            Box::new(move |event| {
                let msg = match event {
                    TerminalEvent::Output(bytes) | TerminalEvent::ErrorOutput(bytes) => data_msg(&bytes),
                    TerminalEvent::Exit(code) => TermMsg::Exit { code: Some(code) },
                    TerminalEvent::Closed => TermMsg::Closed,
                };
                let _ = on_event.send(msg);
            }),
        )
        .map_err(|e| e.code())?;
    let mut cd = b" cd -- ".to_vec();
    cd.extend(dux_ssh::sftp::shell_quote(inner.to_string_lossy().as_bytes()));
    cd.extend_from_slice(b" && clear\n");
    terminal.write(&cd).map_err(|e| e.code())?;
    Ok(Backend::Ssh(terminal))
}

impl Terms {
    fn get(&self, id: u64) -> Result<Arc<Mutex<Backend>>, String> {
        self.open.lock().unwrap().get(&id).cloned().ok_or_else(|| "terminal_gone".to_owned())
    }

    pub fn open(&self, remotes: &Remotes, path: &str, cols: u16, rows: u16, on_event: Channel<TermMsg>) -> Result<TermInfo, String> {
        if self.open.lock().unwrap().len() >= MAX_TERMINALS {
            return Err("too_many_terminals".to_owned());
        }
        let remote = remote::is_remote(path);
        let backend = if remote { open_ssh(remotes, path, cols, rows, on_event)? } else { open_local(Path::new(path), cols, rows, on_event)? };
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        self.open.lock().unwrap().insert(id, Arc::new(Mutex::new(backend)));
        Ok(TermInfo { id, title: title_of(path), remote })
    }

    pub fn write(&self, id: u64, data: &str) -> Result<(), String> {
        let term = self.get(id)?;
        let mut term = term.lock().unwrap();
        match &mut *term {
            Backend::Local(local) => local.writer.write_all(data.as_bytes()).and_then(|()| local.writer.flush()).map_err(|_| "terminal_closed".to_owned()),
            Backend::Ssh(ssh) => ssh.write(data.as_bytes()).map_err(|e| e.code()),
        }
    }

    pub fn resize(&self, id: u64, cols: u16, rows: u16) -> Result<(), String> {
        let term = self.get(id)?;
        let term = term.lock().unwrap();
        match &*term {
            Backend::Local(local) => local.master.resize(PtySize { rows: side(rows), cols: side(cols), pixel_width: 0, pixel_height: 0 }).map_err(pty_error),
            Backend::Ssh(ssh) => ssh.resize(u32::from(side(cols)), u32::from(side(rows))).map_err(|e| e.code()),
        }
    }

    /// Cierra el shell: el local se mata (con lo que tenga en marcha) y el remoto se cierra.
    pub fn close(&self, id: u64) {
        let Some(term) = self.open.lock().unwrap().remove(&id) else { return };
        let mut term = term.lock().unwrap();
        match &mut *term {
            Backend::Local(local) => {
                let _ = local.child.kill();
                let _ = local.child.wait();
            }
            Backend::Ssh(ssh) => ssh.close(),
        }
    }

    pub fn close_all(&self) {
        let ids: Vec<u64> = self.open.lock().unwrap().keys().copied().collect();
        for id in ids {
            self.close(id);
        }
    }
}

#[tauri::command]
pub async fn dux_term_open(app: AppHandle, path: String, cols: u16, rows: u16, on_event: Channel<TermMsg>) -> Result<TermInfo, String> {
    crate::blocking(move || {
        let remotes = app.state::<Arc<Remotes>>();
        app.state::<Arc<Terms>>().open(&remotes, &path, cols, rows, on_event)
    })
    .await
}

#[tauri::command]
pub async fn dux_term_write(app: AppHandle, id: u64, data: String) -> Result<(), String> {
    crate::blocking(move || app.state::<Arc<Terms>>().write(id, &data)).await
}

#[tauri::command]
pub fn dux_term_resize(terms: State<'_, Arc<Terms>>, id: u64, cols: u16, rows: u16) -> Result<(), String> {
    terms.resize(id, cols, rows)
}

#[tauri::command]
pub async fn dux_term_close(app: AppHandle, id: u64) -> Result<(), String> {
    crate::blocking(move || {
        app.state::<Arc<Terms>>().close(id);
        Ok(())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn el_titulo_es_la_ultima_carpeta_o_la_raiz() {
        assert_eq!(title_of("/home/ana/proyectos/"), "proyectos");
        assert_eq!(title_of("/"), "/");
        assert_eq!(title_of("C:\\Users\\ana"), "ana");
        assert_eq!(title_of("sftp://ana@srv/home/ana"), "ana");
        assert_eq!(side(0), 1);
        assert_eq!(side(u16::MAX), MAX_SIDE);
    }

    #[cfg(unix)]
    #[test]
    fn un_shell_local_arranca_en_la_carpeta_pedida_y_responde() {
        use tauri::ipc::InvokeResponseBody;
        let tmp = tempfile::tempdir().unwrap();
        let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
        let channel = Channel::new(move |body| {
            if let InvokeResponseBody::Json(json) = body {
                let msg: serde_json::Value = serde_json::from_str(&json).unwrap();
                if let Some(data) = msg["data"].as_str() {
                    let _ = tx.send(base64::engine::general_purpose::STANDARD.decode(data).unwrap());
                }
            }
            Ok(())
        });
        let terms = Terms::default();
        let info = terms.open(&Remotes::default(), &tmp.path().to_string_lossy(), 100, 30, channel).unwrap();
        assert!(!info.remote);
        terms.resize(info.id, 120, 40).unwrap();
        terms.write(info.id, "echo dux-$((40+2)); pwd\n").unwrap();
        let wanted = tmp.path().canonicalize().unwrap().to_string_lossy().into_owned();
        let mut seen = Vec::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while std::time::Instant::now() < deadline {
            if let Ok(chunk) = rx.recv_timeout(std::time::Duration::from_millis(200)) {
                seen.extend(chunk);
            }
            let text = String::from_utf8_lossy(&seen);
            if text.contains("dux-42") && text.contains(&wanted) {
                break;
            }
        }
        let text = String::from_utf8_lossy(&seen);
        assert!(text.contains("dux-42") && text.contains(&wanted), "{text}");
        terms.close(info.id);
        assert_eq!(terms.write(info.id, "x").err(), Some("terminal_gone".to_owned()));
        assert_eq!(terms.open(&Remotes::default(), "sftp://nadie@srv/", 80, 24, Channel::new(|_| Ok(()))).err(), Some("remote_not_connected".to_owned()));
    }
}
