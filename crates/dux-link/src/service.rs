//! El servicio: un [`DuxLink`] por aplicación, con su endpoint, su lista de confianza, su
//! descubrimiento y sus transferencias en curso.

use std::collections::{HashMap, HashSet};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use iroh::dns::DnsResolver;
use iroh::endpoint::{Connection, presets};
use iroh::{Endpoint, EndpointAddr, Watcher as _};
use tokio::sync::oneshot;

use crate::discovery::{self, Discovery, DiscoveryEvent, EVERYONE_WINDOW, Visibility};
use crate::error::{LinkError, err};
use crate::gateway::{self, Gateway, GatewayStatus, Route};
use crate::identity::{DeviceId, Identity, KeyStore, fingerprint_of, random_bytes, to_hex};
use crate::invite::Invite;
use crate::pairing::{PairingRequest, codes_match};
use crate::proto::{ALPN, clean_name};
use crate::transfer;
use crate::trust::{PairedDevice, TrustStore};

/// Ofertas que pueden estar esperando al usuario a la vez, entre todos los equipos (y una por
/// equipo): quien inunda de ofertas es rechazado en vez de llenar la pantalla de preguntas.
pub const MAX_PENDING_OFFERS: usize = 4;
/// Emparejamientos que pueden estar en curso a la vez.
const MAX_PAIRINGS: usize = 2;
/// Conexiones entrantes que pueden estar a la vez sin haber saludado todavía.
const MAX_BEFORE_HELLO: usize = 16;
const MAX_SIGHTINGS: usize = 256;
const MAX_MANUAL_ADDRS: usize = 8;
const DEFAULT_MAX_OFFER_BYTES: u64 = 64 << 30;
const BIND_TIMEOUT: Duration = Duration::from_secs(20);

/// Dónde escucha el endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BindMode {
    /// Todas las interfaces (lo normal).
    AllInterfaces,
    /// Solo `127.0.0.1`: para pruebas en bucle local.
    Loopback,
    /// Sin sockets IP propios: todo va por la pasarela. Para pruebas de la ruta por pasarela.
    GatewayOnly,
}

/// Lo que la aplicación fija al arrancar el servicio.
#[derive(Debug, Clone)]
pub struct Config {
    /// Nombre visible de este equipo para los demás.
    pub name: String,
    /// Carpeta de estado (lista de emparejados). Ruta absoluta.
    pub state_dir: PathBuf,
    /// Bandeja de entrada: única carpeta en la que se escribe lo recibido. Ruta absoluta.
    pub inbox: PathBuf,
    /// Pasarelas propias. Vacío: solo red local.
    pub gateways: Vec<Gateway>,
    /// Anunciar y buscar por mDNS en la red local.
    pub discovery: bool,
    /// Preguntar también por las ofertas de equipos no emparejados. Por defecto se rechazan
    /// sin preguntar.
    pub accept_unpaired_offers: bool,
    /// Tamaño total máximo de una oferta.
    pub max_offer_bytes: u64,
    pub bind: BindMode,
    /// Cuánto dura [`Visibility::Everyone`] antes de volver a [`Visibility::PairedOnly`].
    pub everyone_window: Duration,
    /// Cuánto se espera la respuesta del usuario a una oferta o a un código.
    pub decision_timeout: Duration,
    /// Solo pruebas: el receptor corta la conexión sin limpiar tras recibir estos bytes, como
    /// haría una caída de la red.
    #[doc(hidden)]
    pub fault_cut_after: Option<u64>,
}

impl Config {
    pub fn new(name: &str, state_dir: impl Into<PathBuf>, inbox: impl Into<PathBuf>) -> Config {
        Config {
            name: name.to_string(),
            state_dir: state_dir.into(),
            inbox: inbox.into(),
            gateways: Vec::new(),
            discovery: true,
            accept_unpaired_offers: false,
            max_offer_bytes: DEFAULT_MAX_OFFER_BYTES,
            bind: BindMode::AllInterfaces,
            everyone_window: EVERYONE_WINDOW,
            decision_timeout: Duration::from_secs(180),
            fault_cut_after: None,
        }
    }
}

/// Qué hacer cuando lo recibido tiene el nombre de algo que ya está en la bandeja.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConflictPolicy {
    /// Conservar ambos: lo nuevo toma un nombre numerado (`informe (2).pdf`).
    #[default]
    KeepBoth,
    /// Conservar lo que había y descartar lo recibido con ese nombre.
    Skip,
    /// Sustituir los ficheros existentes y mezclar las carpetas. Solo si el usuario lo pide.
    Overwrite,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peer {
    pub id: DeviceId,
    pub name: String,
    pub fingerprint: String,
    pub paired: bool,
}

/// Una oferta de ficheros de otro equipo, a la espera de [`DuxLink::accept`] o
/// [`DuxLink::reject`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub id: u64,
    /// La transferencia en la que se convierte si se acepta.
    pub transfer: u64,
    pub from: DeviceId,
    pub from_name: String,
    pub paired: bool,
    /// Nombres de primer nivel ofrecidos.
    pub names: Vec<String>,
    pub files: u64,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Progress {
    pub transfer: u64,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub files_done: u64,
    pub files_total: u64,
    /// Ruta relativa del fichero en curso.
    pub current: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransferStatus {
    Completed,
    Cancelled { by_peer: bool },
    Failed(LinkError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferResult {
    pub status: TransferStatus,
    /// En el receptor: rutas finales de los ficheros recibidos.
    pub paths: Vec<PathBuf>,
    /// En el emisor: enlaces simbólicos y ficheros especiales que no se enviaron.
    pub skipped: u64,
}

/// Todo lo que la crate cuenta a la aplicación. Se llama desde hilos de la crate: una
/// interfaz salta a su hilo principal y no debe bloquear aquí.
pub trait Listener: Send + Sync {
    fn peers_changed(&self, _peers: Vec<Peer>) {}
    /// Llega una oferta que hay que contestar.
    fn offer(&self, offer: Offer);
    /// Una oferta pendiente ya no espera respuesta (el otro la retiró o se agotó el tiempo).
    fn offer_withdrawn(&self, _offer: u64) {}
    /// Se rechazó una oferta sin preguntar (`not_paired`, `invalid_path`, `too_large`, `busy`…).
    fn offer_refused(&self, _from: DeviceId, _reason: LinkError) {}
    /// Como mucho unas diez veces por segundo por transferencia.
    fn progress(&self, _progress: Progress) {}
    /// La ruta de una transferencia (directa o por pasarela), al empezar y cuando cambia.
    fn route(&self, _transfer: u64, _route: Route) {}
    /// Un fichero recibido ya está en su ruta final. Es el momento de marcarlo como llegado de
    /// fuera (`Zone.Identifier` en Windows, cuarentena en macOS).
    fn file_received(&self, _transfer: u64, _from: DeviceId, _path: &Path) {}
    fn finished(&self, transfer: u64, result: TransferResult);
    /// Un emparejamiento enseña este código en los dos equipos. Se contesta con
    /// [`DuxLink::confirm_pairing`] pasando el código que el usuario eligió o tecleó.
    fn pairing_code(&self, request: PairingRequest);
    fn paired(&self, peer: DeviceId, result: Result<(), LinkError>);
    /// La visibilidad cambió sola (se acabó el tiempo de «todos»).
    fn visibility_changed(&self, _visibility: Visibility) {}
}

pub(crate) struct TransferCtl {
    pub(crate) cancelled: AtomicBool,
    pub(crate) conn: Mutex<Option<Connection>>,
    pub(crate) route: Mutex<Route>,
}

pub(crate) struct PendingPairing {
    pub(crate) code: String,
    pub(crate) answer: oneshot::Sender<Result<(), LinkError>>,
}

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

struct RawSighting {
    txt: HashMap<String, String>,
    addrs: Vec<SocketAddr>,
}

pub(crate) struct Inner {
    pub(crate) cfg: Config,
    pub(crate) me: Identity,
    pub(crate) listener: Arc<dyn Listener>,
    pub(crate) endpoint: Endpoint,
    pub(crate) trust: Mutex<TrustStore>,
    name: Mutex<String>,
    visibility: Mutex<(Visibility, u64)>,
    salt: [u8; 16],
    sightings: Mutex<HashMap<String, RawSighting>>,
    manual: Mutex<HashMap<DeviceId, Vec<SocketAddr>>>,
    offers: Mutex<HashMap<u64, oneshot::Sender<Option<ConflictPolicy>>>>,
    asking: Mutex<HashSet<DeviceId>>,
    pairing_busy: Mutex<HashSet<DeviceId>>,
    pub(crate) pairings: Mutex<HashMap<DeviceId, PendingPairing>>,
    invite: Mutex<Option<(String, Instant)>>,
    transfers: Mutex<HashMap<u64, Arc<TransferCtl>>>,
    next: AtomicU64,
    discovery: Mutex<Option<Discovery>>,
    discovery_error: Mutex<Option<LinkError>>,
    handle: tokio::runtime::Handle,
}

impl Inner {
    pub(crate) fn next_id(&self) -> u64 {
        self.next.fetch_add(1, Ordering::Relaxed)
    }

    pub(crate) fn name(&self) -> String {
        lock(&self.name).clone()
    }

    pub(crate) fn visibility(&self) -> Visibility {
        lock(&self.visibility).0
    }

    pub(crate) fn is_paired(&self, id: &DeviceId) -> bool {
        lock(&self.trust).is_paired(id)
    }

    pub(crate) fn paired_name(&self, id: &DeviceId) -> Option<String> {
        lock(&self.trust).get(id).map(|d| d.name.clone())
    }

    pub(crate) fn trust_device(&self, id: DeviceId, name: &str) -> Result<(), LinkError> {
        let name = if clean_name(name).is_empty() { id.short() } else { clean_name(name) };
        lock(&self.trust).add(id, &name)?;
        self.notify_peers();
        Ok(())
    }

    pub(crate) fn begin_transfer(&self, id: u64) -> Arc<TransferCtl> {
        let ctl = Arc::new(TransferCtl { cancelled: AtomicBool::new(false), conn: Mutex::new(None), route: Mutex::new(Route::Unknown) });
        lock(&self.transfers).insert(id, ctl.clone());
        ctl
    }

    pub(crate) fn end_transfer(&self, id: u64) {
        lock(&self.transfers).remove(&id);
    }

    /// Toma sitio entre las ofertas que esperan al usuario; falso si ese equipo ya tiene una
    /// esperando o hay demasiadas.
    pub(crate) fn begin_asking(&self, from: &DeviceId) -> bool {
        let mut asking = lock(&self.asking);
        asking.len() < MAX_PENDING_OFFERS && asking.insert(*from)
    }

    pub(crate) fn end_asking(&self, from: &DeviceId) {
        lock(&self.asking).remove(from);
    }

    pub(crate) fn ask(&self, offer: Offer) -> oneshot::Receiver<Option<ConflictPolicy>> {
        let (tx, rx) = oneshot::channel();
        lock(&self.offers).insert(offer.id, tx);
        self.listener.offer(offer);
        rx
    }

    pub(crate) fn forget_offer(&self, offer: u64) -> bool {
        lock(&self.offers).remove(&offer).is_some()
    }

    pub(crate) fn begin_pairing(&self, peer: &DeviceId) -> bool {
        let mut busy = lock(&self.pairing_busy);
        busy.len() < MAX_PAIRINGS && busy.insert(*peer)
    }

    pub(crate) fn end_pairing(&self, peer: &DeviceId) {
        lock(&self.pairing_busy).remove(peer);
        lock(&self.pairings).remove(peer);
    }

    /// Consume la invitación activa si `token` es el suyo y no ha caducado.
    pub(crate) fn take_invite(&self, token: &str) -> bool {
        let mut invite = lock(&self.invite);
        let valid = matches!(&*invite, Some((expected, until)) if Instant::now() < *until && constant_time_eq(expected.as_bytes(), token.as_bytes()));
        if valid {
            *invite = None;
        }
        valid
    }

    /// Dónde buscar a un equipo: lo que anunció en la red local, lo que la aplicación añadió a
    /// mano y nuestras pasarelas.
    pub(crate) fn addr_of(&self, peer: &DeviceId) -> Result<EndpointAddr, LinkError> {
        let mut addr = EndpointAddr::new(peer.endpoint()?);
        for sighting in self.sightings() {
            if sighting.id == *peer {
                for ip in sighting.addrs {
                    addr = addr.with_ip_addr(ip);
                }
            }
        }
        for ip in lock(&self.manual).get(peer).into_iter().flatten() {
            addr = addr.with_ip_addr(*ip);
        }
        for gateway in &self.cfg.gateways {
            addr = addr.with_relay_url(gateway::relay_url(&gateway.url)?);
        }
        if addr.is_empty() { Err(err("unknown_peer")) } else { Ok(addr) }
    }

    fn sightings(&self) -> Vec<discovery::Sighting> {
        let paired: Vec<DeviceId> = lock(&self.trust).devices().iter().map(|d| d.id).collect();
        let me = self.me.id();
        lock(&self.sightings)
            .values()
            .filter_map(|raw| {
                let (id, name) = discovery::recognise(&|key| raw.txt.get(key).cloned(), &paired)?;
                (id != me).then(|| discovery::Sighting { id, name, addrs: raw.addrs.clone() })
            })
            .collect()
    }

    fn peer_list(&self) -> Vec<Peer> {
        let mut peers: Vec<Peer> = Vec::new();
        for sighting in self.sightings() {
            if peers.iter().any(|p| p.id == sighting.id) {
                continue;
            }
            let paired_name = self.paired_name(&sighting.id);
            let paired = paired_name.is_some();
            let name = paired_name.or(sighting.name.filter(|n| !n.is_empty())).unwrap_or_else(|| sighting.id.short());
            peers.push(Peer { id: sighting.id, name, fingerprint: fingerprint_of(&sighting.id), paired });
        }
        peers.sort_by(|a, b| b.paired.cmp(&a.paired).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())).then_with(|| a.id.cmp(&b.id)));
        peers
    }

    pub(crate) fn notify_peers(&self) {
        self.listener.peers_changed(self.peer_list());
    }

    fn on_discovery(&self, event: DiscoveryEvent) {
        match event {
            DiscoveryEvent::Seen { instance, txt, addrs } => {
                let mut sightings = lock(&self.sightings);
                if sightings.len() >= MAX_SIGHTINGS && !sightings.contains_key(&instance) {
                    return;
                }
                sightings.insert(instance, RawSighting { txt, addrs });
            }
            DiscoveryEvent::Gone { instance } => {
                if lock(&self.sightings).remove(&instance).is_none() {
                    return;
                }
            }
        }
        self.notify_peers();
    }

    fn port(&self) -> u16 {
        let sockets = self.endpoint.bound_sockets();
        sockets.iter().find(|a| a.is_ipv4()).or(sockets.first()).map_or(0, |a| a.port())
    }

    fn announce(&self) {
        let announcement = discovery::announcement(self.visibility(), &self.me.id(), &self.name(), &self.salt);
        if let Some(discovery) = lock(&self.discovery).as_ref()
            && let Err(error) = discovery.announce(announcement.as_ref(), self.port())
        {
            *lock(&self.discovery_error) = Some(error);
        }
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// El servicio DuxLink en marcha.
pub struct DuxLink {
    inner: Arc<Inner>,
    runtime: Mutex<Option<tokio::runtime::Runtime>>,
}

impl DuxLink {
    /// Arranca el servicio: identidad, lista de confianza, endpoint y (si `config.discovery`)
    /// mDNS con visibilidad [`Visibility::PairedOnly`]. Una lista de confianza manipulada
    /// impide arrancar (`trust_tampered`, `trust_rollback`).
    pub fn start(config: Config, keystore: Arc<dyn KeyStore>, listener: Arc<dyn Listener>) -> Result<DuxLink, LinkError> {
        let name = clean_name(&config.name);
        if name.is_empty() || !config.state_dir.is_absolute() || !config.inbox.is_absolute() || config.max_offer_bytes == 0 {
            return Err(err("invalid_config"));
        }
        if config.bind == BindMode::GatewayOnly && config.gateways.is_empty() {
            return Err(err("invalid_config"));
        }
        let me = Identity::load_or_create(keystore.as_ref())?;
        let trust = TrustStore::open(&config.state_dir, keystore)?;
        let relay_mode = gateway::relay_mode(&config.gateways)?;
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(4).thread_name("dux-link").enable_all().build().map_err(|_| err("io_error"))?;

        let mut builder = Endpoint::builder(presets::Minimal)
            .secret_key(me.secret_key())
            .alpns(vec![ALPN.to_vec()])
            .relay_mode(relay_mode)
            .clear_address_lookup()
            .dns_resolver(DnsResolver::builder().with_system_defaults().disable_fallback().build())
            .ca_tls_config(gateway::tls_config(&config.gateways));
        builder = match config.bind {
            BindMode::AllInterfaces => builder,
            BindMode::Loopback => builder.clear_ip_transports().bind_addr((Ipv4Addr::LOCALHOST, 0)).map_err(|_| err("network_unavailable"))?,
            BindMode::GatewayOnly => builder.clear_ip_transports(),
        };
        let endpoint = runtime.block_on(async { tokio::time::timeout(BIND_TIMEOUT, builder.bind()).await }).map_err(|_| err("timeout"))?.map_err(|_| err("network_unavailable"))?;

        let inner = Arc::new(Inner {
            name: Mutex::new(name),
            me,
            listener,
            endpoint,
            trust: Mutex::new(trust),
            visibility: Mutex::new((Visibility::PairedOnly, 0)),
            salt: random_bytes::<16>()?,
            sightings: Mutex::new(HashMap::new()),
            manual: Mutex::new(HashMap::new()),
            offers: Mutex::new(HashMap::new()),
            asking: Mutex::new(HashSet::new()),
            pairing_busy: Mutex::new(HashSet::new()),
            pairings: Mutex::new(HashMap::new()),
            invite: Mutex::new(None),
            transfers: Mutex::new(HashMap::new()),
            next: AtomicU64::new(1),
            discovery: Mutex::new(None),
            discovery_error: Mutex::new(None),
            handle: runtime.handle().clone(),
            cfg: config,
        });

        let accepting = inner.clone();
        runtime.spawn(async move {
            let before_hello = Arc::new(tokio::sync::Semaphore::new(MAX_BEFORE_HELLO));
            while let Some(incoming) = accepting.endpoint.accept().await {
                let Ok(permit) = before_hello.clone().try_acquire_owned() else {
                    incoming.refuse();
                    continue;
                };
                tokio::spawn(transfer::incoming(accepting.clone(), incoming, permit));
            }
        });

        if inner.cfg.discovery {
            let weak: Weak<Inner> = Arc::downgrade(&inner);
            let started = Discovery::start(move |event| match weak.upgrade() {
                Some(inner) => {
                    inner.on_discovery(event);
                    true
                }
                None => false,
            });
            match started {
                Ok(discovery) => {
                    *lock(&inner.discovery) = Some(discovery);
                    inner.announce();
                }
                Err(error) => *lock(&inner.discovery_error) = Some(error),
            }
        }
        Ok(DuxLink { inner, runtime: Mutex::new(Some(runtime)) })
    }

    pub fn id(&self) -> DeviceId {
        self.inner.me.id()
    }

    pub fn fingerprint(&self) -> String {
        self.inner.me.fingerprint()
    }

    pub fn name(&self) -> String {
        self.inner.name()
    }

    /// Cambia el nombre visible (y lo vuelve a anunciar si procede).
    pub fn set_name(&self, name: &str) -> Result<(), LinkError> {
        let name = clean_name(name);
        if name.is_empty() {
            return Err(err("invalid_name"));
        }
        *lock(&self.inner.name) = name;
        self.inner.announce();
        Ok(())
    }

    /// Por qué no hay descubrimiento en la red local, si se pidió y no pudo arrancar.
    pub fn discovery_error(&self) -> Option<LinkError> {
        *lock(&self.inner.discovery_error)
    }

    pub fn visibility(&self) -> Visibility {
        self.inner.visibility()
    }

    /// Cambia la visibilidad. [`Visibility::Everyone`] vuelve sola a
    /// [`Visibility::PairedOnly`] al pasar `Config::everyone_window`.
    pub fn set_visibility(&self, visibility: Visibility) {
        let epoch = {
            let mut current = lock(&self.inner.visibility);
            *current = (visibility, current.1 + 1);
            current.1
        };
        self.inner.announce();
        if visibility == Visibility::Everyone {
            let inner = self.inner.clone();
            let window = inner.cfg.everyone_window;
            self.inner.handle.spawn(async move {
                tokio::time::sleep(window).await;
                let expired = {
                    let mut current = lock(&inner.visibility);
                    let expired = current.1 == epoch;
                    if expired {
                        *current = (Visibility::PairedOnly, epoch + 1);
                    }
                    expired
                };
                if expired {
                    inner.announce();
                    inner.listener.visibility_changed(Visibility::PairedOnly);
                }
            });
        }
    }

    /// Equipos vistos ahora en la red local, los emparejados primero.
    pub fn peers(&self) -> Vec<Peer> {
        self.inner.peer_list()
    }

    pub fn paired(&self) -> Vec<PairedDevice> {
        lock(&self.inner.trust).devices().to_vec()
    }

    /// Olvida un equipo emparejado: sus ofertas vuelven a rechazarse. `Ok(false)` si no estaba.
    pub fn forget(&self, peer: &DeviceId) -> Result<bool, LinkError> {
        let removed = lock(&self.inner.trust).forget(peer)?;
        if removed {
            self.inner.notify_peers();
        }
        Ok(removed)
    }

    /// Direcciones locales en las que escucha este equipo.
    pub fn local_addrs(&self) -> Vec<SocketAddr> {
        self.inner.endpoint.bound_sockets()
    }

    /// Añade a mano una dirección para un equipo que la red local no anuncia.
    pub fn add_peer_address(&self, peer: DeviceId, addr: SocketAddr) -> Result<(), LinkError> {
        peer.endpoint()?;
        let mut manual = lock(&self.inner.manual);
        let addrs = manual.entry(peer).or_default();
        if !addrs.contains(&addr) {
            if addrs.len() >= MAX_MANUAL_ADDRS {
                addrs.remove(0);
            }
            addrs.push(addr);
        }
        Ok(())
    }

    /// Estado de la conexión con cada pasarela configurada.
    pub fn gateway_status(&self) -> Vec<GatewayStatus> {
        let connected: Vec<String> = self.inner.endpoint.home_relay_status().get().iter().filter(|s| s.is_connected()).map(|s| s.url().to_string()).collect();
        self.inner
            .cfg
            .gateways
            .iter()
            .map(|g| {
                let url = gateway::relay_url(&g.url).map(|u| u.to_string()).unwrap_or_default();
                GatewayStatus { url: g.url.clone(), connected: connected.contains(&url) }
            })
            .collect()
    }

    /// Empieza a emparejar con `peer`: los dos equipos enseñarán el mismo código
    /// ([`Listener::pairing_code`]). El otro equipo solo lo admite si está visible para todos.
    pub fn pair(&self, peer: DeviceId) -> Result<(), LinkError> {
        self.start_pairing(peer, None)
    }

    /// Genera una invitación para emparejar a distancia, válida durante
    /// `Config::everyone_window` y para un solo uso. Sustituye a la anterior.
    pub fn create_invite(&self) -> Result<Invite, LinkError> {
        let token = to_hex(&random_bytes::<16>()?);
        *lock(&self.inner.invite) = Some((token.clone(), Instant::now() + self.inner.cfg.everyone_window));
        Ok(Invite { id: self.id(), gateways: self.inner.cfg.gateways.iter().map(|g| g.url.clone()).collect(), token: Some(token) })
    }

    /// Empareja con quien generó `invite`. Las pasarelas del enlace solo se usan si ya están
    /// entre las configuradas aquí (`unknown_gateway` si alguna no lo está): un enlace recibido
    /// no puede hacer que este equipo contacte con un servidor que el usuario no eligió.
    pub fn pair_with_invite(&self, invite: &Invite) -> Result<(), LinkError> {
        if invite.id == self.id() {
            return Err(err("invalid_invite"));
        }
        let known = |url: &String| self.inner.cfg.gateways.iter().any(|g| g.url == *url);
        if !invite.gateways.iter().all(known) {
            return Err(err("unknown_gateway"));
        }
        self.start_pairing(invite.id, invite.token.clone())
    }

    fn start_pairing(&self, peer: DeviceId, token: Option<String>) -> Result<(), LinkError> {
        if peer == self.id() {
            return Err(err("unknown_peer"));
        }
        let addr = self.inner.addr_of(&peer)?;
        if !self.inner.begin_pairing(&peer) {
            return Err(err("pairing_busy"));
        }
        self.inner.handle.spawn(transfer::pair_with(self.inner.clone(), peer, addr, token));
        Ok(())
    }

    /// La respuesta del usuario al código de un emparejamiento: el código que eligió o tecleó.
    /// Si no es el de la sesión, el emparejamiento se da por rechazado
    /// (`pairing_code_mismatch`): no hay segundos intentos sobre la misma sesión.
    pub fn confirm_pairing(&self, peer: &DeviceId, entered_code: &str) -> Result<(), LinkError> {
        let pending = lock(&self.inner.pairings).remove(peer).ok_or(err("unknown_pairing"))?;
        let answer = if codes_match(&pending.code, entered_code) { Ok(()) } else { Err(err("pairing_code_mismatch")) };
        let _ = pending.answer.send(answer);
        answer
    }

    pub fn reject_pairing(&self, peer: &DeviceId) -> Result<(), LinkError> {
        let pending = lock(&self.inner.pairings).remove(peer).ok_or(err("unknown_pairing"))?;
        let _ = pending.answer.send(Err(err("pairing_rejected")));
        Ok(())
    }

    /// Ofrece ficheros y carpetas a `peer`. Devuelve el id de la transferencia al momento; el
    /// resto llega al [`Listener`]. Los enlaces simbólicos no se siguen ni se envían.
    pub fn send(&self, peer: DeviceId, paths: Vec<PathBuf>) -> Result<u64, LinkError> {
        if paths.is_empty() || peer == self.id() {
            return Err(err("invalid_offer"));
        }
        let addr = self.inner.addr_of(&peer)?;
        let transfer = self.inner.next_id();
        let ctl = self.inner.begin_transfer(transfer);
        self.inner.handle.spawn(transfer::send(self.inner.clone(), transfer, ctl, addr, paths));
        Ok(transfer)
    }

    /// Acepta una oferta pendiente: se recibe en la bandeja de entrada con la política dada.
    pub fn accept(&self, offer: u64, conflict: ConflictPolicy) -> Result<(), LinkError> {
        let waiting = lock(&self.inner.offers).remove(&offer).ok_or(err("unknown_offer"))?;
        waiting.send(Some(conflict)).map_err(|_| err("unknown_offer"))
    }

    pub fn reject(&self, offer: u64) -> Result<(), LinkError> {
        let waiting = lock(&self.inner.offers).remove(&offer).ok_or(err("unknown_offer"))?;
        waiting.send(None).map_err(|_| err("unknown_offer"))
    }

    /// Cancela una transferencia desde cualquiera de los dos lados. Su final se sigue
    /// notificando, con [`TransferStatus::Cancelled`]; en el receptor no queda nada a medias.
    pub fn cancel(&self, transfer: u64) -> Result<(), LinkError> {
        let ctl = lock(&self.inner.transfers).get(&transfer).cloned().ok_or(err("unknown_transfer"))?;
        ctl.cancelled.store(true, Ordering::SeqCst);
        if let Some(conn) = lock(&ctl.conn).as_ref() {
            conn.close(crate::proto::CLOSE_CANCELLED.into(), b"cancelled");
        }
        Ok(())
    }

    /// Por dónde van ahora los datos de una transferencia en curso.
    pub fn route(&self, transfer: u64) -> Route {
        lock(&self.inner.transfers).get(&transfer).map_or(Route::Unknown, |ctl| *lock(&ctl.route))
    }

    /// Para el anuncio, la escucha y todas las transferencias. No llamar desde un método del
    /// [`Listener`] si se quiere esperar al cierre ordenado.
    pub fn stop(&self) {
        if let Some(discovery) = lock(&self.inner.discovery).take() {
            discovery.shutdown();
        }
        for ctl in lock(&self.inner.transfers).values() {
            ctl.cancelled.store(true, Ordering::SeqCst);
            if let Some(conn) = lock(&ctl.conn).as_ref() {
                conn.close(crate::proto::CLOSE_CANCELLED.into(), b"stopped");
            }
        }
        let Some(runtime) = lock(&self.runtime).take() else { return };
        if tokio::runtime::Handle::try_current().is_ok() {
            runtime.shutdown_background();
            return;
        }
        let endpoint = self.inner.endpoint.clone();
        runtime.block_on(async move {
            let _ = tokio::time::timeout(Duration::from_secs(3), endpoint.close()).await;
        });
        runtime.shutdown_timeout(Duration::from_secs(2));
    }
}

impl Drop for DuxLink {
    fn drop(&mut self) {
        self.stop();
    }
}
