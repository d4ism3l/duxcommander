//! Envío, recepción y emparejamiento: una conexión QUIC para cada cosa (ver `proto`).
//!
//! Recepción: todo se escribe en una carpeta temporal dentro de la bandeja de entrada
//! (`.duxlink-<etiqueta>.duxpart`), cada fichero se comprueba con BLAKE3 y solo cuando la oferta
//! entera ha llegado bien toma cada cosa su nombre final. Una transferencia cortada deja la
//! carpeta temporal y la misma oferta del mismo equipo continúa desde ahí; una cancelada no
//! deja nada. Nunca se crean enlaces y nunca se escribe a través de uno.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read as _, Seek as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use iroh::EndpointAddr;
use iroh::endpoint::{Connection, ConnectionError, Incoming, RecvStream, SendStream};
use tokio::sync::OwnedSemaphorePermit;
use tokio::task::block_in_place;

use crate::discovery::Visibility;
use crate::error::{LinkError, err, peer_code};
use crate::gateway::Route;
use crate::identity::{DeviceId, fingerprint_of, to_hex};
use crate::pairing::{self, PairingRequest};
use crate::proto::{
    self, ALPN, Answer, CLOSE_CANCELLED, CLOSE_DONE, CLOSE_ERROR, CLOSE_REFUSED, Done, FileHeader, Hello, Item, MAX_FRAME, MAX_ITEMS, MAX_SMALL_FRAME, Outcome, PART_SUFFIX, PROTOCOL, PairConfirm,
    PairNonce, Purpose, clean_name, read_frame, write_frame,
};
use crate::service::{ConflictPolicy, Inner, Offer, PendingPairing, Progress, TransferCtl, TransferResult, TransferStatus, lock};

/// Principio del nombre de las carpetas temporales de recepción dentro de la bandeja.
pub const STAGING_PREFIX: &str = ".duxlink-";
const CHUNK: usize = 256 << 10;
const CONNECT: Duration = Duration::from_secs(20);
const HELLO: Duration = Duration::from_secs(10);
/// Lo máximo que puede pasar sin que llegue nada en mitad de una transferencia.
const IDLE: Duration = Duration::from_secs(60);
/// El receptor renombra y avisa de cada fichero antes de contestar: se le da tiempo.
const OUTCOME: Duration = Duration::from_secs(600);
const MAX_NUMBERED: u32 = 10_000;

fn lost<E>(_: E) -> LinkError {
    err("connection_lost")
}

// ---------------------------------------------------------------------------------- común

struct Counters {
    bytes: AtomicU64,
    files: AtomicU64,
    current: std::sync::Mutex<String>,
    stop: AtomicBool,
    wake: tokio::sync::Notify,
    task: std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl Counters {
    /// Para el aviso periódico y espera a que haya dado el último progreso.
    async fn finish(&self) {
        self.stop.store(true, Ordering::Relaxed);
        self.wake.notify_one();
        let task = lock(&self.task).take();
        if let Some(task) = task {
            let _ = task.await;
        }
    }
}

/// Informa del progreso y de la ruta como mucho diez veces por segundo hasta que se le para.
fn ticker(inner: Arc<Inner>, transfer: u64, ctl: Arc<TransferCtl>, conn: Connection, bytes_total: u64, files_total: u64, start: u64) -> Arc<Counters> {
    let counters = Arc::new(Counters {
        bytes: AtomicU64::new(start),
        files: AtomicU64::new(0),
        current: std::sync::Mutex::new(String::new()),
        stop: AtomicBool::new(false),
        wake: tokio::sync::Notify::new(),
        task: std::sync::Mutex::new(None),
    });
    let shared = counters.clone();
    let task = tokio::spawn(async move {
        let mut last = (u64::MAX, u64::MAX);
        loop {
            let stopping = shared.stop.load(Ordering::Relaxed);
            let route = route_of(&conn);
            let changed = {
                let mut current = lock(&ctl.route);
                let changed = *current != route && route != Route::Unknown;
                if changed {
                    *current = route;
                }
                changed
            };
            if changed {
                inner.listener.route(transfer, route);
            }
            let now = (shared.bytes.load(Ordering::Relaxed), shared.files.load(Ordering::Relaxed));
            if now != last {
                last = now;
                let current = lock(&shared.current).clone();
                inner.listener.progress(Progress { transfer, bytes_done: now.0.min(bytes_total), bytes_total, files_done: now.1, files_total, current });
            }
            if stopping {
                break;
            }
            let _ = tokio::time::timeout(Duration::from_millis(100), shared.wake.notified()).await;
        }
    });
    *lock(&counters.task) = Some(task);
    counters
}

fn route_of(conn: &Connection) -> Route {
    let paths = conn.paths();
    match paths.iter().find(|p| p.is_selected()).or(paths.iter().next()) {
        Some(path) if path.is_relay() => Route::Relay,
        Some(path) if path.is_ip() => Route::Direct,
        _ => Route::Unknown,
    }
}

fn closed_by_peer_with(conn: &Connection, code: u32) -> bool {
    matches!(conn.close_reason(), Some(ConnectionError::ApplicationClosed(close)) if close.error_code == code.into())
}

fn status_of(ctl: &TransferCtl, conn: Option<&Connection>, result: &Result<Vec<PathBuf>, LinkError>) -> TransferStatus {
    match result {
        Ok(_) => TransferStatus::Completed,
        Err(_) if ctl.cancelled.load(Ordering::SeqCst) => TransferStatus::Cancelled { by_peer: false },
        Err(_) if conn.is_some_and(|c| closed_by_peer_with(c, CLOSE_CANCELLED)) => TransferStatus::Cancelled { by_peer: true },
        Err(error) => TransferStatus::Failed(*error),
    }
}

fn check(ctl: &TransferCtl) -> Result<(), LinkError> {
    if ctl.cancelled.load(Ordering::SeqCst) { Err(err("cancelled")) } else { Ok(()) }
}

/// Termina el flujo de control y espera a que el otro extremo tenga todo lo escrito antes de
/// que nadie cierre la conexión.
async fn flush(send: &mut SendStream) {
    let _ = send.finish();
    let _ = tokio::time::timeout(Duration::from_secs(5), send.stopped()).await;
}

// ---------------------------------------------------------------------------------- envío

/// Las entradas de una oferta para `paths`: ficheros tal cual y carpetas recorridas (una
/// carpeta vacía es una entrada propia). Los enlaces simbólicos y los ficheros especiales no se
/// siguen ni se envían: se cuentan. Un nombre que el protocolo no admite detiene la oferta
/// (`invalid_name`), para no mandar un árbol al que le falten cosas sin decirlo.
pub(crate) fn collect(paths: &[PathBuf], cancelled: &AtomicBool) -> Result<Collected, LinkError> {
    let mut out = Collected { items: Vec::new(), sources: Vec::new(), skipped: 0 };
    for path in paths {
        let name = path.file_name().and_then(|n| n.to_str()).ok_or(err("invalid_name"))?;
        walk(path, &proto::wire_name(name), &mut out, cancelled)?;
    }
    if out.items.is_empty() {
        return Err(err("invalid_offer"));
    }
    Ok(out)
}

pub(crate) struct Collected {
    pub(crate) items: Vec<Item>,
    /// Por cada entrada, el fichero local del que sale (nada para una carpeta vacía).
    pub(crate) sources: Vec<Option<PathBuf>>,
    pub(crate) skipped: u64,
}

fn walk(path: &Path, rel: &str, out: &mut Collected, cancelled: &AtomicBool) -> Result<(), LinkError> {
    if cancelled.load(Ordering::Relaxed) {
        return Err(err("cancelled"));
    }
    proto::safe_parts(rel).map_err(|_| err("invalid_name"))?;
    let meta = std::fs::symlink_metadata(path)?;
    let kind = meta.file_type();
    if kind.is_dir() {
        let mut children = Vec::new();
        for entry in std::fs::read_dir(path)? {
            children.push(entry?.file_name());
        }
        children.sort();
        let before = out.items.len();
        for child in children {
            let name = child.to_str().ok_or(err("invalid_name"))?;
            walk(&path.join(&child), &format!("{rel}/{}", proto::wire_name(name)), out, cancelled)?;
        }
        if out.items.len() == before {
            push(out, Item { path: rel.to_string(), size: 0, dir: true }, None)?;
        }
    } else if kind.is_file() {
        push(out, Item { path: rel.to_string(), size: meta.len(), dir: false }, Some(path.to_path_buf()))?;
    } else {
        out.skipped += 1;
    }
    Ok(())
}

fn push(out: &mut Collected, item: Item, source: Option<PathBuf>) -> Result<(), LinkError> {
    if out.items.len() >= MAX_ITEMS {
        return Err(err("too_many_items"));
    }
    out.items.push(item);
    out.sources.push(source);
    Ok(())
}

async fn connect(inner: &Inner, addr: EndpointAddr) -> Result<Connection, LinkError> {
    let peer = addr.id;
    let conn = tokio::time::timeout(CONNECT, inner.endpoint.connect(addr, ALPN)).await.map_err(|_| err("connection_failed"))?.map_err(|_| err("connection_failed"))?;
    if conn.remote_id() != peer {
        conn.close(CLOSE_REFUSED.into(), b"wrong device");
        return Err(err("connection_failed"));
    }
    Ok(conn)
}

pub(crate) async fn send(inner: Arc<Inner>, transfer: u64, ctl: Arc<TransferCtl>, addr: EndpointAddr, paths: Vec<PathBuf>) {
    let mut skipped = 0;
    let result = send_inner(&inner, transfer, &ctl, addr, paths, &mut skipped).await;
    let conn = lock(&ctl.conn).take();
    let status = status_of(&ctl, conn.as_ref(), &result.map(|()| Vec::new()));
    if let Some(conn) = conn {
        let code = if status == TransferStatus::Completed { CLOSE_DONE } else if matches!(status, TransferStatus::Cancelled { .. }) { CLOSE_CANCELLED } else { CLOSE_ERROR };
        conn.close(code.into(), b"");
    }
    inner.end_transfer(transfer);
    inner.listener.finished(transfer, TransferResult { status, paths: Vec::new(), skipped });
}

async fn send_inner(inner: &Arc<Inner>, transfer: u64, ctl: &Arc<TransferCtl>, addr: EndpointAddr, paths: Vec<PathBuf>, skipped: &mut u64) -> Result<(), LinkError> {
    let scan = ctl.clone();
    let Collected { items, sources, skipped: links } = tokio::task::spawn_blocking(move || collect(&paths, &scan.cancelled)).await.map_err(|_| err("io_error"))??;
    *skipped = links;
    proto::validate_offer(&items, u64::MAX)?;
    check(ctl)?;
    let conn = connect(inner, addr).await?;
    *lock(&ctl.conn) = Some(conn.clone());
    check(ctl)?;
    let (mut control, mut answers) = conn.open_bi().await.map_err(lost)?;
    write_frame(&mut control, &Hello { v: PROTOCOL, name: inner.name(), purpose: Purpose::Offer { items: items.clone() } }).await?;
    let wait = inner.cfg.decision_timeout + HELLO;
    let answer: Answer = tokio::time::timeout(wait, read_frame(&mut answers, MAX_SMALL_FRAME)).await.map_err(|_| err("timeout"))??;
    if !answer.accept {
        return Err(err(peer_code(answer.reason.as_deref().unwrap_or("declined"))));
    }
    let offsets: Vec<u64> = items.iter().enumerate().map(|(i, item)| answer.resume.get(i).copied().unwrap_or(0).min(item.size)).collect();
    let bytes_total: u64 = items.iter().map(|i| i.size).sum();
    let files_total = sources.iter().flatten().count() as u64;
    let counters = ticker(inner.clone(), transfer, ctl.clone(), conn.clone(), bytes_total, files_total, offsets.iter().sum());

    let sent = async {
        for (index, (item, source)) in items.iter().zip(&sources).enumerate() {
            let Some(source) = source else { continue };
            *lock(&counters.current) = item.path.clone();
            send_file(&conn, ctl, index as u32, source, item.size, offsets[index], &counters).await?;
            counters.files.fetch_add(1, Ordering::Relaxed);
        }
        write_frame(&mut control, &Done { files: files_total as u32 }).await?;
        let outcome: Outcome = tokio::time::timeout(OUTCOME, read_frame(&mut answers, MAX_SMALL_FRAME)).await.map_err(|_| err("timeout"))??;
        if outcome.ok { Ok(()) } else { Err(err(peer_code(outcome.error.as_deref().unwrap_or("")))) }
    }
    .await;
    counters.finish().await;
    let _ = control.finish();
    sent
}

/// Manda un fichero desde `offset` por un flujo propio, seguido del BLAKE3 del fichero entero
/// (la parte que el receptor ya tiene también cuenta en el resumen). Un fichero que ya no mide
/// lo ofrecido corta la transferencia (`source_changed`).
async fn send_file(conn: &Connection, ctl: &TransferCtl, index: u32, path: &Path, size: u64, offset: u64, counters: &Counters) -> Result<(), LinkError> {
    let mut stream = conn.open_uni().await.map_err(lost)?;
    write_frame(&mut stream, &FileHeader { index, offset }).await?;
    let mut file = block_in_place(|| -> Result<File, LinkError> {
        let meta = std::fs::symlink_metadata(path)?;
        if !meta.is_file() || meta.len() != size {
            return Err(err("source_changed"));
        }
        Ok(File::open(path)?)
    })?;
    let mut hasher = blake3::Hasher::new();
    let mut buffer = vec![0u8; CHUNK];
    let mut position = 0u64;
    while position < size {
        check(ctl)?;
        let want = (size - position).min(CHUNK as u64) as usize;
        let read = block_in_place(|| read_full(&mut file, &mut buffer[..want]))?;
        if read != want {
            return Err(err("source_changed"));
        }
        hasher.update(&buffer[..read]);
        let skip = offset.saturating_sub(position).min(read as u64) as usize;
        if skip < read {
            stream.write_all(&buffer[skip..read]).await.map_err(lost)?;
            counters.bytes.fetch_add((read - skip) as u64, Ordering::Relaxed);
        }
        position += read as u64;
    }
    if block_in_place(|| read_full(&mut file, &mut buffer[..1]))? != 0 {
        return Err(err("source_changed"));
    }
    stream.write_all(hasher.finalize().as_bytes()).await.map_err(lost)?;
    stream.finish().map_err(lost)?;
    Ok(())
}

fn read_full(file: &mut File, buffer: &mut [u8]) -> Result<usize, LinkError> {
    let mut filled = 0;
    while filled < buffer.len() {
        match file.read(&mut buffer[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(filled)
}

// ---------------------------------------------------------------------------------- entrante

/// Una conexión entrante: su saludo dice si es una oferta o un emparejamiento.
pub(crate) async fn incoming(inner: Arc<Inner>, incoming: Incoming, before_hello: OwnedSemaphorePermit) {
    let greeted = tokio::time::timeout(HELLO, async {
        let conn = incoming.await.map_err(lost)?;
        let (send, mut recv) = conn.accept_bi().await.map_err(lost)?;
        let hello: Result<Hello, LinkError> = read_frame(&mut recv, MAX_FRAME).await;
        Ok::<_, LinkError>((conn, send, recv, hello))
    })
    .await;
    drop(before_hello);
    let Ok(Ok((conn, mut send, mut recv, hello))) = greeted else { return };
    let peer = DeviceId::from_endpoint(conn.remote_id());
    let hello = match hello {
        Ok(hello) if hello.v == PROTOCOL => hello,
        other => {
            let reason = if other.is_ok() { "unsupported_version" } else { "invalid_offer" };
            decline(&conn, &mut send, reason).await;
            return;
        }
    };
    let name = clean_name(&hello.name);
    match hello.purpose {
        Purpose::Offer { items } => receive(&inner, &conn, &mut send, &mut recv, peer, &name, items).await,
        Purpose::Pair { commit, token } => {
            let allowed = inner.visibility() == Visibility::Everyone || inner.is_paired(&peer) || token.as_deref().is_some_and(|t| inner.take_invite(t));
            if !allowed {
                decline(&conn, &mut send, "pairing_closed").await;
            } else if !inner.begin_pairing(&peer) {
                decline(&conn, &mut send, "pairing_busy").await;
            } else {
                let result = pair_respond(&inner, &conn, &mut send, &mut recv, peer, &name, &commit).await;
                finish_pairing(&inner, &conn, peer, &name, result).await;
            }
        }
    }
}

async fn decline(conn: &Connection, send: &mut SendStream, reason: &str) {
    let _ = write_frame(send, &Answer { accept: false, reason: Some(reason.to_string()), ..Default::default() }).await;
    flush(send).await;
    conn.close(CLOSE_REFUSED.into(), b"");
}

// ---------------------------------------------------------------------------------- recepción

async fn receive(inner: &Arc<Inner>, conn: &Connection, send: &mut SendStream, recv: &mut RecvStream, from: DeviceId, hello_name: &str, items: Vec<Item>) {
    let paired_name = inner.paired_name(&from);
    let paired = paired_name.is_some();
    let checked = if !paired && !inner.cfg.accept_unpaired_offers { Err(err("not_paired")) } else { proto::validate_offer(&items, inner.cfg.max_offer_bytes) };
    let summary = match checked {
        Ok(summary) if inner.begin_asking(&from) => summary,
        refused => {
            let reason = refused.err().unwrap_or(err("busy"));
            decline(conn, send, reason.code).await;
            inner.listener.offer_refused(from, reason);
            return;
        }
    };
    let transfer = inner.next_id();
    let from_name = paired_name.unwrap_or_else(|| if hello_name.is_empty() { from.short() } else { hello_name.to_string() });
    let offer = Offer { id: inner.next_id(), transfer, from, from_name, paired, names: summary.top_names.clone(), files: summary.files, bytes: summary.bytes };
    let offer_id = offer.id;
    let decision = inner.ask(offer);
    let decided = tokio::select! {
        answer = decision => answer.ok().flatten().ok_or("declined"),
        _ = conn.closed() => Err("cancelled"),
        _ = tokio::time::sleep(inner.cfg.decision_timeout) => Err("timeout"),
    };
    inner.end_asking(&from);
    let policy = match decided {
        Ok(policy) => policy,
        Err(reason) => {
            if inner.forget_offer(offer_id) {
                inner.listener.offer_withdrawn(offer_id);
            }
            decline(conn, send, reason).await;
            return;
        }
    };

    let ctl = inner.begin_transfer(transfer);
    *lock(&ctl.conn) = Some(conn.clone());
    let staging = staging_dir(&inner.cfg.inbox, &from, &items);
    let result = receive_inner(inner, transfer, &ctl, conn, send, recv, from, &items, &summary.top_names, &staging, policy).await;
    let status = status_of(&ctl, Some(conn), &result);
    if matches!(status, TransferStatus::Cancelled { .. }) {
        let _ = block_in_place(|| remove_staging(&staging));
    }
    if let TransferStatus::Failed(error) = &status {
        let _ = write_frame(send, &Outcome { ok: false, error: Some(error.code.to_string()) }).await;
    }
    flush(send).await;
    let code = match status {
        TransferStatus::Completed => CLOSE_DONE,
        TransferStatus::Cancelled { .. } => CLOSE_CANCELLED,
        TransferStatus::Failed(_) => CLOSE_ERROR,
    };
    conn.close(code.into(), b"");
    inner.end_transfer(transfer);
    inner.listener.finished(transfer, TransferResult { status, paths: result.unwrap_or_default(), skipped: 0 });
}

#[allow(clippy::too_many_arguments)]
async fn receive_inner(
    inner: &Arc<Inner>,
    transfer: u64,
    ctl: &Arc<TransferCtl>,
    conn: &Connection,
    send: &mut SendStream,
    recv: &mut RecvStream,
    from: DeviceId,
    items: &[Item],
    top_names: &[String],
    staging: &Path,
    policy: ConflictPolicy,
) -> Result<Vec<PathBuf>, LinkError> {
    check(ctl)?;
    let resume = block_in_place(|| prepare_staging(&inner.cfg.inbox, staging, items))?;
    write_frame(send, &Answer { accept: true, reason: None, resume: resume.clone(), name: inner.name() }).await?;

    let bytes_total: u64 = items.iter().map(|i| i.size).sum();
    let files_total = items.iter().filter(|i| !i.dir).count();
    let counters = ticker(inner.clone(), transfer, ctl.clone(), conn.clone(), bytes_total, files_total as u64, resume.iter().sum());
    let mut cut = inner.cfg.fault_cut_after;
    let received = async {
        let mut done = vec![false; items.len()];
        for _ in 0..files_total {
            check(ctl)?;
            let mut stream = tokio::time::timeout(IDLE, conn.accept_uni()).await.map_err(|_| err("timeout"))?.map_err(lost)?;
            let header: FileHeader = tokio::time::timeout(IDLE, read_frame(&mut stream, MAX_SMALL_FRAME)).await.map_err(|_| err("timeout"))??;
            let index = header.index as usize;
            let item = items.get(index).filter(|i| !i.dir).ok_or(err("invalid_frame"))?;
            if std::mem::replace(&mut done[index], true) || header.offset != resume[index] {
                return Err(err("invalid_frame"));
            }
            *lock(&counters.current) = item.path.clone();
            receive_file(conn, ctl, &mut stream, staging, item, header.offset, &counters, &mut cut).await?;
            counters.files.fetch_add(1, Ordering::Relaxed);
        }
        let _: Done = tokio::time::timeout(IDLE, read_frame(recv, MAX_SMALL_FRAME)).await.map_err(|_| err("timeout"))??;
        check(ctl)?;
        block_in_place(|| finalize(&inner.cfg.inbox, staging, items, top_names, policy))
    }
    .await;
    counters.finish().await;
    let paths = received?;
    for path in &paths {
        inner.listener.file_received(transfer, from, path);
    }
    write_frame(send, &Outcome { ok: true, error: None }).await?;
    Ok(paths)
}

/// Recibe un fichero en su temporal: comprueba lo que ya había de un intento anterior, escribe
/// exactamente los bytes que faltan y compara el BLAKE3 del conjunto con el que manda el emisor.
/// Si no coincide, el temporal se borra para que el siguiente intento empiece ese fichero de cero.
#[allow(clippy::too_many_arguments)]
async fn receive_file(conn: &Connection, ctl: &TransferCtl, stream: &mut RecvStream, staging: &Path, item: &Item, offset: u64, counters: &Counters, cut: &mut Option<u64>) -> Result<(), LinkError> {
    let parts = proto::safe_parts(&item.path)?;
    let (mut file, target) = block_in_place(|| -> Result<(File, PathBuf), LinkError> {
        let dir = real_dirs(staging, &parts[..parts.len() - 1])?;
        let target = dir.join(parts[parts.len() - 1]);
        let file = open_stage(&target)?;
        file.set_len(offset)?;
        Ok((file, target))
    })?;
    let mut hasher = blake3::Hasher::new();
    let mut buffer = vec![0u8; CHUNK];
    let mut position = 0u64;
    while position < offset {
        check(ctl)?;
        let want = (offset - position).min(CHUNK as u64) as usize;
        let read = block_in_place(|| read_full(&mut file, &mut buffer[..want]))?;
        if read != want {
            return Err(err("io_error"));
        }
        hasher.update(&buffer[..read]);
        position += read as u64;
    }
    block_in_place(|| file.seek(std::io::SeekFrom::Start(offset)))?;
    while position < item.size {
        check(ctl)?;
        let want = (item.size - position).min(CHUNK as u64) as usize;
        let chunk = tokio::time::timeout(IDLE, stream.read_chunk(want)).await.map_err(|_| err("timeout"))?.map_err(lost)?.ok_or(err("connection_lost"))?;
        hasher.update(&chunk);
        block_in_place(|| file.write_all(&chunk))?;
        position += chunk.len() as u64;
        counters.bytes.fetch_add(chunk.len() as u64, Ordering::Relaxed);
        if let Some(left) = cut {
            *left = left.saturating_sub(chunk.len() as u64);
            if *left == 0 {
                block_in_place(|| file.flush())?;
                conn.close(CLOSE_ERROR.into(), b"");
                return Err(err("connection_lost"));
            }
        }
    }
    block_in_place(|| file.flush())?;
    drop(file);
    let mut expected = [0u8; 32];
    tokio::time::timeout(IDLE, stream.read_exact(&mut expected)).await.map_err(|_| err("timeout"))?.map_err(lost)?;
    if hasher.finalize().as_bytes() != &expected {
        let _ = block_in_place(|| std::fs::remove_file(&target));
        return Err(err("hash_mismatch"));
    }
    Ok(())
}

/// La carpeta temporal de una oferta. Su nombre sale del emisor y de la forma exacta de la
/// oferta: solo el mismo equipo ofreciendo lo mismo continúa lo que quedó a medias.
fn staging_dir(inbox: &Path, from: &DeviceId, items: &[Item]) -> PathBuf {
    let mut hasher = blake3::Hasher::new_derive_key("duxlink staging v1");
    hasher.update(from.as_bytes());
    for item in items {
        hasher.update(&(item.path.len() as u64).to_be_bytes());
        hasher.update(item.path.as_bytes());
        hasher.update(&item.size.to_be_bytes());
        hasher.update(&[u8::from(item.dir)]);
    }
    inbox.join(format!("{STAGING_PREFIX}{}{PART_SUFFIX}", to_hex(&hasher.finalize().as_bytes()[..8])))
}

/// Crea la bandeja y la carpeta temporal, y dice cuántos bytes hay ya de cada fichero.
fn prepare_staging(inbox: &Path, staging: &Path, items: &[Item]) -> Result<Vec<u64>, LinkError> {
    std::fs::create_dir_all(inbox)?;
    match std::fs::symlink_metadata(staging) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return Err(err("invalid_path")),
        Err(_) => std::fs::create_dir(staging)?,
    }
    let mut resume = Vec::with_capacity(items.len());
    for item in items {
        let mut path = staging.to_path_buf();
        path.extend(proto::safe_parts(&item.path)?);
        let have = match std::fs::symlink_metadata(&path) {
            Ok(meta) if !item.dir && meta.is_file() && meta.len() <= item.size => meta.len(),
            _ => 0,
        };
        resume.push(have);
    }
    Ok(resume)
}

/// Baja por `parts` desde `root` creando las carpetas que falten. Cada componente que ya
/// exista tiene que ser una carpeta de verdad: nunca se atraviesa un enlace.
fn real_dirs(root: &Path, parts: &[&str]) -> Result<PathBuf, LinkError> {
    let mut dir = root.to_path_buf();
    for part in parts {
        dir.push(part);
        match std::fs::symlink_metadata(&dir) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => return Err(err("invalid_path")),
            Err(_) => std::fs::create_dir(&dir)?,
        }
    }
    Ok(dir)
}

fn open_stage(target: &Path) -> Result<File, LinkError> {
    if let Ok(meta) = std::fs::symlink_metadata(target)
        && !meta.is_file()
    {
        return Err(err("invalid_path"));
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    Ok(options.open(target)?)
}

fn remove_staging(staging: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(staging) {
        Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(staging),
        Ok(_) => std::fs::remove_file(staging),
        Err(_) => Ok(()),
    }
}

/// Da a lo recibido su nombre final en la bandeja, según la política de conflicto, y devuelve
/// las rutas finales de los ficheros. Después no queda carpeta temporal.
fn finalize(inbox: &Path, staging: &Path, items: &[Item], top_names: &[String], policy: ConflictPolicy) -> Result<Vec<PathBuf>, LinkError> {
    for item in items.iter().filter(|i| i.dir) {
        real_dirs(staging, &proto::safe_parts(&item.path)?)?;
    }
    let mut tops: HashMap<String, Option<PathBuf>> = HashMap::new();
    let mut merged: Vec<PathBuf> = Vec::new();
    for top in top_names {
        let staged = staging.join(top);
        if std::fs::symlink_metadata(&staged).is_err() {
            return Err(err("io_error"));
        }
        let wanted = inbox.join(top);
        let placed = match policy {
            ConflictPolicy::KeepBoth => Some(place_numbered(&staged, &wanted)?),
            ConflictPolicy::Skip => match rename_noreplace(&staged, &wanted) {
                Ok(()) => Some(wanted),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => None,
                Err(error) => return Err(error.into()),
            },
            ConflictPolicy::Overwrite => {
                merge(&staged, &wanted, &mut merged)?;
                None
            }
        };
        tops.insert(top.to_lowercase(), placed);
    }
    remove_staging(staging)?;
    if policy == ConflictPolicy::Overwrite {
        return Ok(merged);
    }
    let mut paths = Vec::new();
    for item in items.iter().filter(|i| !i.dir) {
        let parts = proto::safe_parts(&item.path)?;
        if let Some(Some(top)) = tops.get(&parts[0].to_lowercase()) {
            let mut path = top.clone();
            path.extend(&parts[1..]);
            paths.push(path);
        }
    }
    Ok(paths)
}

/// `nombre (2).ext`, `nombre (3).ext`…
fn numbered(path: &Path, n: u32) -> PathBuf {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let (stem, extension) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name.as_str(), ""),
    };
    path.with_file_name(format!("{stem} ({n}){extension}"))
}

/// Mueve `from` a `wanted` o, si ese nombre está ocupado, al primer nombre numerado libre.
fn place_numbered(from: &Path, wanted: &Path) -> Result<PathBuf, LinkError> {
    let mut target = wanted.to_path_buf();
    for n in 2..=MAX_NUMBERED {
        match rename_noreplace(from, &target) {
            Ok(()) => return Ok(target),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => target = numbered(wanted, n),
            Err(error) => return Err(error.into()),
        }
    }
    Err(err("already_exists"))
}

/// Renombra sin sustituir nunca lo que haya en el destino. En Linux es atómico
/// (`renameat2(RENAME_NOREPLACE)`); en el resto se comprueba antes, con una ventana mínima.
fn rename_noreplace(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::ffi::OsStrExt as _;
        let invalid = |_| std::io::Error::from(std::io::ErrorKind::InvalidInput);
        let from_c = std::ffi::CString::new(from.as_os_str().as_bytes()).map_err(invalid)?;
        let to_c = std::ffi::CString::new(to.as_os_str().as_bytes()).map_err(invalid)?;
        // SAFETY: las dos rutas son cadenas C válidas que viven durante la llamada.
        let result = unsafe { libc::renameat2(libc::AT_FDCWD, from_c.as_ptr(), libc::AT_FDCWD, to_c.as_ptr(), libc::RENAME_NOREPLACE) };
        if result == 0 {
            return Ok(());
        }
        let error = std::io::Error::last_os_error();
        if !matches!(error.raw_os_error(), Some(libc::ENOSYS) | Some(libc::EINVAL)) {
            return Err(error);
        }
    }
    if std::fs::symlink_metadata(to).is_ok() {
        return Err(std::io::ErrorKind::AlreadyExists.into());
    }
    std::fs::rename(from, to)
}

/// Política «sustituir»: los ficheros sustituyen a los ficheros y las carpetas se mezclan. Un
/// destino que es un enlace o de otro tipo no se toca ni se atraviesa: lo recibido toma un
/// nombre numerado a su lado.
fn merge(from: &Path, to: &Path, files: &mut Vec<PathBuf>) -> Result<(), LinkError> {
    let source_is_dir = std::fs::symlink_metadata(from)?.is_dir();
    match std::fs::symlink_metadata(to) {
        Err(_) => {
            std::fs::rename(from, to)?;
            list_files(to, files)
        }
        Ok(existing) if source_is_dir && existing.is_dir() => {
            let mut children = Vec::new();
            for entry in std::fs::read_dir(from)? {
                children.push(entry?.file_name());
            }
            for child in children {
                merge(&from.join(&child), &to.join(&child), files)?;
            }
            Ok(std::fs::remove_dir(from)?)
        }
        Ok(existing) if !source_is_dir && existing.is_file() => {
            std::fs::rename(from, to)?;
            files.push(to.to_path_buf());
            Ok(())
        }
        Ok(_) => {
            let placed = place_numbered(from, &numbered(to, 2))?;
            list_files(&placed, files)
        }
    }
}

fn list_files(path: &Path, files: &mut Vec<PathBuf>) -> Result<(), LinkError> {
    let meta = std::fs::symlink_metadata(path)?;
    if meta.is_file() {
        files.push(path.to_path_buf());
    } else if meta.is_dir() {
        for entry in std::fs::read_dir(path)? {
            list_files(&entry?.path(), files)?;
        }
    }
    Ok(())
}

/// Borra de `inbox` las carpetas temporales de transferencias cortadas que llevan más de
/// `older_than` sin tocarse. Devuelve cuántas borró. Solo mira el primer nivel de la bandeja y
/// solo carpetas de verdad con el nombre exacto que usa esta crate.
pub fn purge_partials(inbox: &Path, older_than: Duration) -> Result<usize, LinkError> {
    let mut removed = 0;
    let now = SystemTime::now();
    for entry in std::fs::read_dir(inbox)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let tag = name.strip_prefix(STAGING_PREFIX).and_then(|rest| rest.strip_suffix(PART_SUFFIX));
        if !tag.is_some_and(|tag| tag.len() == 16 && tag.bytes().all(|b| b.is_ascii_hexdigit())) {
            continue;
        }
        let meta = std::fs::symlink_metadata(entry.path())?;
        let age = meta.modified().ok().and_then(|at| now.duration_since(at).ok()).unwrap_or_default();
        if meta.is_dir() && age >= older_than {
            std::fs::remove_dir_all(entry.path())?;
            removed += 1;
        }
    }
    Ok(removed)
}

// ---------------------------------------------------------------------------------- emparejar

/// Empieza un emparejamiento con `peer` (este equipo inicia).
pub(crate) async fn pair_with(inner: Arc<Inner>, peer: DeviceId, addr: EndpointAddr, token: Option<String>) {
    let mut name = String::new();
    let conn = connect(&inner, addr).await;
    let result = match &conn {
        Ok(conn) => pair_initiate(&inner, conn, peer, token, &mut name).await,
        Err(error) => Err(*error),
    };
    match conn {
        Ok(conn) => finish_pairing(&inner, &conn, peer, &name, result).await,
        Err(_) => {
            inner.end_pairing(&peer);
            inner.listener.paired(peer, result);
        }
    }
}

async fn finish_pairing(inner: &Arc<Inner>, conn: &Connection, peer: DeviceId, name: &str, result: Result<(), LinkError>) {
    inner.end_pairing(&peer);
    let result = result.and_then(|()| inner.trust_device(peer, name));
    conn.close(if result.is_ok() { CLOSE_DONE } else { CLOSE_REFUSED }.into(), b"");
    inner.listener.paired(peer, result);
}

async fn pair_initiate(inner: &Arc<Inner>, conn: &Connection, peer: DeviceId, token: Option<String>, name: &mut String) -> Result<(), LinkError> {
    let me = inner.me.id();
    let nonce = pairing::new_nonce()?;
    let (mut send, mut recv) = conn.open_bi().await.map_err(lost)?;
    write_frame(&mut send, &Hello { v: PROTOCOL, name: inner.name(), purpose: Purpose::Pair { commit: pairing::commit(&nonce, &me), token } }).await?;
    let answer: Answer = tokio::time::timeout(HELLO, read_frame(&mut recv, MAX_SMALL_FRAME)).await.map_err(|_| err("timeout"))??;
    if !answer.accept {
        return Err(err(peer_code(answer.reason.as_deref().unwrap_or("declined"))));
    }
    *name = clean_name(&answer.name);
    let theirs: PairNonce = tokio::time::timeout(HELLO, read_frame(&mut recv, MAX_SMALL_FRAME)).await.map_err(|_| err("timeout"))??;
    let their_nonce = pairing::parse_nonce(&theirs.nonce)?;
    write_frame(&mut send, &PairNonce { nonce: pairing::nonce_hex(&nonce) }).await?;
    let secret = pairing::session_secret(conn, &me, &peer)?;
    let code = pairing::code(&secret, &me, &peer, &nonce, &their_nonce);
    confirm(inner, &mut send, &mut recv, peer, name, code, true).await
}

async fn pair_respond(inner: &Arc<Inner>, conn: &Connection, send: &mut SendStream, recv: &mut RecvStream, peer: DeviceId, name: &str, commit: &str) -> Result<(), LinkError> {
    let me = inner.me.id();
    let nonce = pairing::new_nonce()?;
    write_frame(send, &Answer { accept: true, name: inner.name(), ..Default::default() }).await?;
    write_frame(send, &PairNonce { nonce: pairing::nonce_hex(&nonce) }).await?;
    let theirs: PairNonce = tokio::time::timeout(HELLO, read_frame(recv, MAX_SMALL_FRAME)).await.map_err(|_| err("timeout"))??;
    let their_nonce = pairing::parse_nonce(&theirs.nonce)?;
    if pairing::commit(&their_nonce, &peer) != commit {
        return Err(err("pairing_failed"));
    }
    let secret = pairing::session_secret(conn, &peer, &me)?;
    let code = pairing::code(&secret, &peer, &me, &their_nonce, &nonce);
    confirm(inner, send, recv, peer, name, code, false).await
}

/// Los dos lados hacen esto: enseñar el código, esperar al usuario de aquí, decírselo al otro
/// y oír su respuesta. Solo con dos síes hay emparejamiento.
async fn confirm(inner: &Arc<Inner>, send: &mut SendStream, recv: &mut RecvStream, peer: DeviceId, name: &str, code: String, initiated_here: bool) -> Result<(), LinkError> {
    let (tx, mut answer) = tokio::sync::oneshot::channel();
    lock(&inner.pairings).insert(peer, PendingPairing { code: code.clone(), answer: tx });
    let peer_name = if name.is_empty() { peer.short() } else { name.to_string() };
    inner.listener.pairing_code(PairingRequest { peer, peer_name, peer_fingerprint: fingerprint_of(&peer), choices: pairing::choices(&code), code, initiated_here });

    let deadline = tokio::time::sleep(inner.cfg.decision_timeout);
    let their_answer = read_frame::<PairConfirm>(recv, MAX_SMALL_FRAME);
    tokio::pin!(deadline, their_answer);
    let (mut mine, mut theirs) = (false, false);
    let result = loop {
        tokio::select! {
            decided = &mut answer, if !mine => {
                let decided = decided.unwrap_or(Err(err("pairing_rejected")));
                if write_frame(send, &PairConfirm { ok: decided.is_ok() }).await.is_err() {
                    break Err(err("connection_lost"));
                }
                if let Err(error) = decided {
                    break Err(error);
                }
                mine = true;
            }
            frame = &mut their_answer, if !theirs => match frame {
                Ok(confirm) if confirm.ok => theirs = true,
                Ok(_) => break Err(err("pairing_rejected_by_peer")),
                Err(error) => break Err(error),
            },
            _ = &mut deadline => break Err(err("timeout")),
        }
        if mine && theirs {
            break Ok(());
        }
    };
    if !mine && result.is_err() {
        let _ = write_frame(send, &PairConfirm { ok: false }).await;
    }
    flush(send).await;
    result
}
