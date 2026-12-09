//! Dos (o más) equipos DuxLink en este proceso, cada uno con su identidad, su estado y su
//! bandeja, hablando el protocolo real sobre QUIC real.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dux_link::{BindMode, Config, DeviceId, DuxLink, FileKeyStore, LinkError, Listener, Offer, PairingRequest, Progress, Route, TransferResult, Visibility};

#[derive(Debug)]
pub enum Ev {
    Offer(Offer),
    Withdrawn(u64),
    Refused(DeviceId, LinkError),
    Progress(Progress),
    Route(u64, Route),
    Received(u64, DeviceId, PathBuf),
    Finished(u64, TransferResult),
    Code(PairingRequest),
    Paired(DeviceId, Result<(), LinkError>),
    Visibility(Visibility),
}

struct Events(Mutex<Sender<Ev>>);

impl Events {
    fn push(&self, event: Ev) {
        let _ = self.0.lock().unwrap().send(event);
    }
}

impl Listener for Events {
    fn offer(&self, offer: Offer) {
        self.push(Ev::Offer(offer));
    }
    fn offer_withdrawn(&self, offer: u64) {
        self.push(Ev::Withdrawn(offer));
    }
    fn offer_refused(&self, from: DeviceId, reason: LinkError) {
        self.push(Ev::Refused(from, reason));
    }
    fn progress(&self, progress: Progress) {
        assert!(progress.bytes_done <= progress.bytes_total, "progreso por encima del total: {progress:?}");
        assert!(progress.files_done <= progress.files_total);
        self.push(Ev::Progress(progress));
    }
    fn route(&self, transfer: u64, route: Route) {
        self.push(Ev::Route(transfer, route));
    }
    fn file_received(&self, transfer: u64, from: DeviceId, path: &Path) {
        assert!(path.is_file(), "el aviso llega con el fichero ya en su ruta final: {}", path.display());
        self.push(Ev::Received(transfer, from, path.to_path_buf()));
    }
    fn finished(&self, transfer: u64, result: TransferResult) {
        self.push(Ev::Finished(transfer, result));
    }
    fn pairing_code(&self, request: PairingRequest) {
        self.push(Ev::Code(request));
    }
    fn paired(&self, peer: DeviceId, result: Result<(), LinkError>) {
        self.push(Ev::Paired(peer, result));
    }
    fn visibility_changed(&self, visibility: Visibility) {
        self.push(Ev::Visibility(visibility));
    }
}

pub struct Device {
    pub link: DuxLink,
    pub events: Receiver<Ev>,
    pub home: tempfile::TempDir,
}

impl Device {
    pub fn inbox(&self) -> PathBuf {
        self.home.path().join("bandeja")
    }

    pub fn state(&self) -> PathBuf {
        self.home.path().join("estado")
    }

    pub fn id(&self) -> DeviceId {
        self.link.id()
    }

    /// El siguiente suceso para el que `pick` da algo; los demás (progreso, ruta…) se saltan.
    pub fn wait<T>(&self, mut pick: impl FnMut(Ev) -> Option<T>) -> T {
        let deadline = Instant::now() + Duration::from_secs(40);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let event = self.events.recv_timeout(left).expect("no llegó el suceso esperado en 40 s");
            if let Some(found) = pick(event) {
                return found;
            }
        }
    }

    pub fn offer(&self) -> Offer {
        self.wait(|e| if let Ev::Offer(o) = e { Some(o) } else { None })
    }

    pub fn finished(&self) -> (u64, TransferResult) {
        self.wait(|e| if let Ev::Finished(t, r) = e { Some((t, r)) } else { None })
    }

    pub fn code(&self) -> PairingRequest {
        self.wait(|e| if let Ev::Code(c) = e { Some(c) } else { None })
    }

    pub fn paired(&self) -> (DeviceId, Result<(), LinkError>) {
        self.wait(|e| if let Ev::Paired(p, r) = e { Some((p, r)) } else { None })
    }

    pub fn refused(&self) -> (DeviceId, LinkError) {
        self.wait(|e| if let Ev::Refused(p, r) = e { Some((p, r)) } else { None })
    }

    /// Para el servicio y lo vuelve a arrancar con el mismo estado, las mismas claves y la
    /// misma bandeja.
    pub fn restart(self, tweak: impl FnOnce(&mut Config)) -> Device {
        let Device { link, home, .. } = self;
        let name = link.name();
        drop(link);
        start_in(home, &name, tweak).expect("el servicio vuelve a arrancar")
    }
}

pub fn start_in(home: tempfile::TempDir, name: &str, tweak: impl FnOnce(&mut Config)) -> Result<Device, (tempfile::TempDir, LinkError)> {
    let mut config = Config::new(name, home.path().join("estado"), home.path().join("bandeja"));
    config.discovery = false;
    config.bind = BindMode::Loopback;
    tweak(&mut config);
    let (tx, events) = channel();
    let keys = Arc::new(FileKeyStore::new(home.path().join("claves")));
    match DuxLink::start(config, keys, Arc::new(Events(Mutex::new(tx)))) {
        Ok(link) => Ok(Device { link, events, home }),
        Err(error) => Err((home, error)),
    }
}

pub fn device_with(name: &str, tweak: impl FnOnce(&mut Config)) -> Device {
    start_in(tempfile::tempdir().unwrap(), name, tweak).map_err(|(_, e)| e).expect("el servicio arranca")
}

pub fn device(name: &str) -> Device {
    device_with(name, |_| {})
}

/// Cada uno aprende la dirección de bucle local del otro (no hay mDNS en estas pruebas).
pub fn introduce(a: &Device, b: &Device) {
    for (x, y) in [(a, b), (b, a)] {
        for addr in y.link.local_addrs() {
            x.link.add_peer_address(y.id(), addr).unwrap();
        }
    }
}

/// Empareja `a` con `b` confirmando el código en los dos lados; devuelve el código.
pub fn pair(a: &Device, b: &Device) -> String {
    introduce(a, b);
    b.link.set_visibility(Visibility::Everyone);
    a.link.pair(b.id()).unwrap();
    let (at_a, at_b) = (a.code(), b.code());
    assert_eq!(at_a.code, at_b.code, "los dos equipos enseñan el mismo código");
    a.link.confirm_pairing(&b.id(), &at_a.code).unwrap();
    b.link.confirm_pairing(&a.id(), &at_b.code).unwrap();
    assert_eq!(a.paired(), (b.id(), Ok(())));
    assert_eq!(b.paired(), (a.id(), Ok(())));
    b.link.set_visibility(Visibility::PairedOnly);
    at_a.code
}

pub fn bytes(len: usize, seed: u32) -> Vec<u8> {
    (0..len as u32).map(|i| (i.wrapping_add(seed).wrapping_mul(2_654_435_761) >> 24) as u8).collect()
}

/// Todo lo que hay bajo `dir`, como rutas relativas con `/`, ordenado; las carpetas acaban en `/`.
pub fn listing(dir: &Path) -> Vec<String> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            let rel = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
            if std::fs::symlink_metadata(&path).unwrap().is_dir() {
                out.push(format!("{rel}/"));
                walk(root, &path, out);
            } else {
                out.push(rel);
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

pub fn same_tree(sent: &Path, received: &Path) {
    for entry in std::fs::read_dir(sent).unwrap().flatten() {
        let other = received.join(entry.file_name());
        let meta = std::fs::symlink_metadata(entry.path()).unwrap();
        if meta.is_dir() {
            assert!(other.is_dir(), "falta la carpeta {}", other.display());
            same_tree(&entry.path(), &other);
        } else if meta.is_file() {
            assert!(std::fs::read(entry.path()).unwrap() == std::fs::read(&other).unwrap(), "{} no es igual", other.display());
        } else {
            assert!(std::fs::symlink_metadata(&other).is_err(), "un enlace no se envía: {}", other.display());
        }
    }
}
