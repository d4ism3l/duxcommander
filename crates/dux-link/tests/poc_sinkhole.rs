//! Criterio 2 de la prueba de concepto, parte empírica. Estas pruebas no afirman nada por sí
//! solas: solo ponen en marcha endpoints durante unos segundos. Las lanza
//! `scripts/poc-sinkhole.sh` dentro de un espacio de nombres de red sin salida a Internet
//! (`unshare -rn`) donde toda dirección IP es local y `tcpdump` registra cada paquete: lo que el
//! endpoint intente resolver o contactar queda en la captura, y el guion decide.

use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

use iroh::dns::DnsResolver;
use iroh::endpoint::presets;
use iroh::{Endpoint, EndpointAddr, RelayMode};

const ALPN: &[u8] = b"dux-link/1";
const WATCH: Duration = Duration::from_secs(12);

fn ours(relay: RelayMode) -> iroh::endpoint::Builder {
    Endpoint::builder(presets::Minimal)
        .alpns(vec![ALPN.to_vec()])
        .relay_mode(relay)
        .clear_address_lookup()
        .dns_resolver(DnsResolver::builder().with_system_defaults().disable_fallback().build())
}

async fn talk(a: &Endpoint, b: &Endpoint) {
    let port = b.bound_sockets().iter().find(|s| s.is_ipv4()).unwrap().port();
    let addr = EndpointAddr::new(b.id()).with_ip_addr(SocketAddr::from((Ipv4Addr::LOCALHOST, port)));
    let (dialed, accepted) = tokio::join!(a.connect(addr, ALPN), async { b.accept().await.unwrap().await });
    let (dialed, accepted) = (dialed.unwrap(), accepted.unwrap());
    assert_eq!(dialed.remote_id(), b.id());
    assert_eq!(accepted.remote_id(), a.id());
    println!("conexión directa establecida entre {} y {}", a.id().fmt_short(), b.id().fmt_short());
}

#[tokio::test]
#[ignore = "solo dentro de scripts/poc-sinkhole.sh"]
async fn sin_relays() {
    let a = ours(RelayMode::Disabled).bind().await.unwrap();
    let b = ours(RelayMode::Disabled).bind().await.unwrap();
    talk(&a, &b).await;
    tokio::time::sleep(WATCH).await;
}

#[tokio::test]
#[ignore = "solo dentro de scripts/poc-sinkhole.sh"]
async fn con_pasarela_propia() {
    let relay = RelayMode::custom(["https://gw.duxlink.test".parse().unwrap()]);
    let a = ours(relay.clone()).bind().await.unwrap();
    let b = ours(relay).bind().await.unwrap();
    talk(&a, &b).await;
    tokio::time::sleep(WATCH).await;
}

/// Control: la misma pasarela propia pero con el resolutor DNS por defecto de iroh, que tiene
/// resolutores públicos de reserva.
#[tokio::test]
#[ignore = "solo dentro de scripts/poc-sinkhole.sh"]
async fn control_resolutor_por_defecto() {
    let relay = RelayMode::custom(["https://gw.duxlink.test".parse().unwrap()]);
    let a = Endpoint::builder(presets::Minimal).alpns(vec![ALPN.to_vec()]).relay_mode(relay).bind().await.unwrap();
    tokio::time::sleep(WATCH).await;
    drop(a);
}

/// Control: el preajuste `N0` que recomienda la documentación de iroh.
#[tokio::test]
#[ignore = "solo dentro de scripts/poc-sinkhole.sh"]
async fn control_preajuste_n0() {
    let a = Endpoint::builder(presets::N0).alpns(vec![ALPN.to_vec()]).bind().await.unwrap();
    tokio::time::sleep(WATCH).await;
    drop(a);
}

struct Quiet;

impl dux_link::Listener for Quiet {
    fn offer(&self, _: dux_link::Offer) {}
    fn finished(&self, _: u64, _: dux_link::TransferResult) {}
    fn pairing_code(&self, _: dux_link::PairingRequest) {}
    fn paired(&self, _: dux_link::DeviceId, _: Result<(), dux_link::LinkError>) {}
}

/// El servicio real de esta crate, tal como lo arranca la aplicación: todas las interfaces,
/// mDNS activo, visible para todos y con una pasarela propia configurada.
#[test]
#[ignore = "solo dentro de scripts/poc-sinkhole.sh"]
fn servicio_dux_link() {
    let home = tempfile::tempdir().unwrap();
    let mut config = dux_link::Config::new("Equipo de pruebas", home.path().join("estado"), home.path().join("bandeja"));
    config.gateways = vec![dux_link::Gateway::new("https://gw.duxlink.test").unwrap()];
    let keys = std::sync::Arc::new(dux_link::FileKeyStore::new(home.path().join("claves")));
    let link = dux_link::DuxLink::start(config, keys, std::sync::Arc::new(Quiet)).unwrap();
    link.set_visibility(dux_link::Visibility::Everyone);
    println!("servicio dux-link en marcha: {} (mDNS: {:?})", link.id(), link.discovery_error());
    std::thread::sleep(WATCH);
}
