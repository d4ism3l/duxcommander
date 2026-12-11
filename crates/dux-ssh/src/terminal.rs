//! Terminal remota: un shell con PTY sobre una `Session`.
//!
//! La salida llega por un callback que se invoca desde un hilo interno de la crate: debe
//! devolver pronto (lo normal es reenviar los bytes por un canal a la interfaz) y no puede
//! llamar a métodos bloqueantes de esta crate.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use russh::{ChannelMsg, ChannelWriteHalf, client};

use crate::SshError;
use crate::client::{Inner, Session, map_russh};
use crate::runtime;

pub const MAX_TERMINAL_SIDE: u32 = 2000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalOptions {
    pub cols: u32,
    pub rows: u32,
    /// Valor de `TERM` (p. ej. `xterm-256color`).
    pub term: String,
}

impl Default for TerminalOptions {
    fn default() -> Self {
        TerminalOptions { cols: 80, rows: 24, term: "xterm-256color".into() }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalEvent {
    Output(Vec<u8>),
    /// Salida de error fuera del PTY (poco habitual con terminal).
    ErrorOutput(Vec<u8>),
    /// El shell terminó con este código.
    Exit(u32),
    /// El canal se cerró; es siempre el último evento.
    Closed,
}

pub type TerminalCallback = Box<dyn FnMut(TerminalEvent) + Send>;

/// Una sesión de shell abierta. Soltarla la cierra.
pub struct Terminal {
    writer: Option<ChannelWriteHalf<client::Msg>>,
    closed: Arc<AtomicBool>,
    stop: Arc<tokio::sync::Notify>,
    inner: Arc<Inner>,
}

fn side(value: u32) -> u32 {
    value.clamp(1, MAX_TERMINAL_SIDE)
}

fn valid_term(term: &str) -> bool {
    !term.is_empty() && term.len() <= 64 && term.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '+'))
}

impl Session {
    /// Abre un shell con PTY. `on_event` recibe la salida hasta `TerminalEvent::Closed`.
    pub fn open_terminal(&self, options: &TerminalOptions, mut on_event: TerminalCallback) -> Result<Terminal, SshError> {
        if !valid_term(&options.term) {
            return Err(SshError::InvalidTarget("term"));
        }
        let inner = self.inner.clone();
        let handle = &inner.handle;
        let (cols, rows, term) = (side(options.cols), side(options.rows), options.term.clone());
        let forward_agent = inner.forward_agent;
        let (channel, early) = runtime::block(&inner.rt, inner.limits(), async move {
            let mut channel = handle.channel_open_session().await.map_err(map_russh)?;
            let mut early = Vec::new();
            channel.request_pty(true, &term, cols, rows, 0, 0, &[]).await.map_err(map_russh)?;
            wait_reply(&mut channel, &mut early).await?;
            if forward_agent {
                channel.agent_forward(false).await.map_err(map_russh)?;
            }
            channel.request_shell(true).await.map_err(map_russh)?;
            wait_reply(&mut channel, &mut early).await?;
            Ok::<_, SshError>((channel, early))
        })??;

        let (mut reader, writer) = channel.split();
        let closed = Arc::new(AtomicBool::new(false));
        let closed_flag = closed.clone();
        let stop = Arc::new(tokio::sync::Notify::new());
        let stopped = stop.clone();
        inner.rt.spawn(async move {
            let mut emit = move |event: TerminalEvent| tokio::task::block_in_place(|| on_event(event));
            if !early.is_empty() {
                emit(TerminalEvent::Output(early));
            }
            loop {
                let message = tokio::select! {
                    message = reader.wait() => message,
                    _ = stopped.notified() => None,
                };
                let Some(message) = message else { break };
                match message {
                    ChannelMsg::Data { data } => emit(TerminalEvent::Output(data.to_vec())),
                    ChannelMsg::ExtendedData { data, .. } => emit(TerminalEvent::ErrorOutput(data.to_vec())),
                    ChannelMsg::ExitStatus { exit_status } => emit(TerminalEvent::Exit(exit_status)),
                    ChannelMsg::Close => break,
                    _ => {}
                }
            }
            closed_flag.store(true, Ordering::Relaxed);
            emit(TerminalEvent::Closed);
        });
        Ok(Terminal { writer: Some(writer), closed, stop, inner })
    }
}

async fn wait_reply(channel: &mut russh::Channel<client::Msg>, early: &mut Vec<u8>) -> Result<(), SshError> {
    loop {
        match channel.wait().await {
            Some(ChannelMsg::Success) => return Ok(()),
            Some(ChannelMsg::Failure) => return Err(SshError::ChannelRefused),
            Some(ChannelMsg::Data { data }) if early.len() < 64 * 1024 => early.extend_from_slice(&data),
            Some(ChannelMsg::Close) | None => return Err(SshError::ConnectionLost),
            Some(_) => {}
        }
    }
}

impl Terminal {
    fn writer(&self) -> Result<&ChannelWriteHalf<client::Msg>, SshError> {
        if self.is_closed() {
            return Err(SshError::ConnectionLost);
        }
        self.writer.as_ref().ok_or(SshError::ConnectionLost)
    }

    /// Envía bytes al shell (lo que teclea el usuario).
    pub fn write(&self, bytes: &[u8]) -> Result<(), SshError> {
        let writer = self.writer()?;
        runtime::block(&self.inner.rt, self.inner.limits(), writer.data(bytes))?.map_err(map_russh)
    }

    /// Comunica el nuevo tamaño de la ventana.
    pub fn resize(&self, cols: u32, rows: u32) -> Result<(), SshError> {
        let writer = self.writer()?;
        runtime::block(&self.inner.rt, self.inner.limits(), writer.window_change(side(cols), side(rows), 0, 0))?.map_err(map_russh)
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Relaxed)
    }

    /// Cierra el shell. Llamarla más de una vez no hace daño.
    pub fn close(&mut self) {
        if let Some(writer) = self.writer.take() {
            let stop = self.stop.clone();
            self.inner.rt.spawn(async move {
                let _ = writer.eof().await;
                let _ = writer.close().await;
                stop.notify_one();
            });
        }
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        self.close();
    }
}
