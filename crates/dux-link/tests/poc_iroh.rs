//! Prueba de concepto de la decisión D12 (transporte `iroh` + `iroh-relay` autoalojado), contra
//! `iroh` a pelo, sin pasar por la API de `dux-link`: es la evidencia de `POC.md`.
//!
//! Criterio 1: el exportador TLS (RFC 5705) da el mismo valor en los dos extremos de una sesión
//! y valores distintos a un intermediario que termina dos sesiones. Criterio 2: con la
//! configuración elegida el endpoint no conoce ni contacta ningún servicio de terceros (ver
//! también `tests/poc_sinkhole.rs`). Criterio 3: mDNS propio (`mdns-sd`) entrega las direcciones
//! al endpoint y la conexión es directa, sin relay.

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

use iroh::dns::DnsResolver;
use iroh::endpoint::{Connection, presets};
use iroh::tls::CaTlsConfig;
use iroh::{Endpoint, EndpointAddr, RelayMode, SecretKey, Watcher};

const ALPN: &[u8] = b"dux-link/1";
const LABEL: &[u8] = b"duxlink pairing";

/// La configuración que usa `dux-link`: sin preajuste `N0`, sin búsqueda de direcciones, sin
/// resolutores DNS públicos de reserva y con los relays que se le pasen (ninguno por defecto).
fn builder(relay: RelayMode) -> iroh::endpoint::Builder {
    Endpoint::builder(presets::Minimal)
        .alpns(vec![ALPN.to_vec()])
        .relay_mode(relay)
        .clear_address_lookup()
        .dns_resolver(DnsResolver::builder().with_system_defaults().disable_fallback().build())
}

async fn local(relay: RelayMode) -> Endpoint {
    builder(relay).clear_ip_transports().bind_addr((Ipv4Addr::LOCALHOST, 0)).unwrap().bind().await.unwrap()
}

fn local_addr(ep: &Endpoint) -> EndpointAddr {
    let port = ep.bound_sockets().iter().find(|a| a.is_ipv4()).unwrap().port();
    EndpointAddr::new(ep.id()).with_ip_addr(SocketAddr::from((Ipv4Addr::LOCALHOST, port)))
}

fn export(conn: &Connection) -> [u8; 32] {
    let mut out = [0u8; 32];
    conn.export_keying_material(&mut out, LABEL, b"").unwrap();
    out
}

async fn connect(from: &Endpoint, to: &Endpoint, addr: EndpointAddr) -> (Connection, Connection) {
    let (dialed, accepted) = tokio::join!(from.connect(addr, ALPN), async { to.accept().await.unwrap().await.unwrap() });
    (dialed.unwrap(), accepted)
}

#[tokio::test]
async fn el_exportador_coincide_en_los_dos_extremos_y_cambia_en_cada_sesion() {
    let (a, b) = (local(RelayMode::Disabled).await, local(RelayMode::Disabled).await);
    let (a1, b1) = connect(&a, &b, local_addr(&b)).await;
    assert_eq!(export(&a1), export(&b1));
    assert_eq!(a1.remote_id(), b.id());
    assert_eq!(b1.remote_id(), a.id());
    let (a2, b2) = connect(&a, &b, local_addr(&b)).await;
    assert_eq!(export(&a2), export(&b2));
    assert_ne!(export(&a1), export(&a2), "cada sesión debe dar un valor propio");
}

#[tokio::test]
async fn un_intermediario_que_termina_dos_sesiones_obtiene_valores_distintos() {
    let (a, m, b) = (local(RelayMode::Disabled).await, local(RelayMode::Disabled).await, local(RelayMode::Disabled).await);
    let (a_side, m_from_a) = connect(&a, &m, local_addr(&m)).await;
    let (m_to_b, b_side) = connect(&m, &b, local_addr(&b)).await;
    assert_eq!(export(&a_side), export(&m_from_a));
    assert_eq!(export(&m_to_b), export(&b_side));
    assert_ne!(export(&a_side), export(&b_side), "A y B no pueden ver el mismo valor a través de M");
    assert_eq!(a_side.remote_id(), m.id(), "A ve la identidad del intermediario, no la de B");
    assert_eq!(b_side.remote_id(), m.id());
}

#[tokio::test]
async fn un_extremo_que_marca_otra_identidad_no_conecta() {
    let (a, b, c) = (local(RelayMode::Disabled).await, local(RelayMode::Disabled).await, local(RelayMode::Disabled).await);
    let port = b.bound_sockets().iter().find(|s| s.is_ipv4()).unwrap().port();
    let wrong = EndpointAddr::new(c.id()).with_ip_addr(SocketAddr::from((Ipv4Addr::LOCALHOST, port)));
    let accept = tokio::spawn({
        let b = b.clone();
        async move {
            if let Some(incoming) = b.accept().await {
                let _ = incoming.await;
            }
        }
    });
    let dialed = tokio::time::timeout(Duration::from_secs(20), a.connect(wrong, ALPN)).await;
    assert!(!matches!(dialed, Ok(Ok(_))), "la identidad del otro extremo va en el saludo TLS");
    accept.abort();
}

#[tokio::test]
async fn la_configuracion_elegida_no_contiene_servicios_de_terceros() {
    let ep = builder(RelayMode::Disabled).bind().await.unwrap();
    assert!(ep.address_lookup().unwrap().is_empty(), "sin DNS/pkarr de n0");
    assert_eq!(ep.addr().relay_urls().count(), 0);
    assert!(ep.home_relay_status().get().is_empty());
    assert!(RelayMode::Disabled.relay_map().is_empty());
    assert!(ep.addr().ip_addrs().count() > 0, "el endpoint funciona sin relay: tiene direcciones propias");

    let own: iroh::RelayUrl = "https://gw.duxlink.example".parse().unwrap();
    let mode = RelayMode::custom([own.clone()]);
    let urls: Vec<iroh::RelayUrl> = mode.relay_map().urls();
    assert_eq!(urls, vec![own], "con pasarela propia solo figura la nuestra");

    let n0: Vec<iroh::RelayUrl> = RelayMode::Default.relay_map().urls();
    assert!(n0.iter().all(|u| u.as_str().contains("iroh.link")), "control: el preajuste por defecto sí lleva los relays de n0");
}

#[tokio::test]
async fn por_un_relay_propio_la_ruta_es_relay_y_el_exportador_sigue_coincidiendo() {
    let (map, url, _server) = iroh::test_utils::run_relay_server().await.unwrap();
    let relay_only = |key: SecretKey| {
        builder(RelayMode::Custom(map.clone())).secret_key(key).clear_ip_transports().ca_tls_config(CaTlsConfig::insecure_skip_verify()).bind()
    };
    let a = relay_only(SecretKey::generate()).await.unwrap();
    let b = relay_only(SecretKey::generate()).await.unwrap();
    tokio::time::timeout(Duration::from_secs(20), async { tokio::join!(a.online(), b.online()) }).await.expect("los dos llegan al relay local");
    assert!(a.bound_sockets().is_empty(), "sin transporte IP no hay ruta directa posible");

    let addr = EndpointAddr::new(b.id()).with_relay_url(url.clone());
    let (a_conn, b_conn) = connect(&a, &b, addr).await;
    assert_eq!(export(&a_conn), export(&b_conn), "el relay no termina la sesión TLS: es de extremo a extremo");
    for conn in [&a_conn, &b_conn] {
        let paths = conn.paths();
        assert!(!paths.is_empty());
        assert!(paths.iter().all(|p| p.is_relay()), "solo ruta por relay");
    }
    let mut send = a_conn.open_uni().await.unwrap();
    send.write_all(b"por la pasarela").await.unwrap();
    send.finish().unwrap();
    let mut recv = b_conn.accept_uni().await.unwrap();
    assert_eq!(recv.read_to_end(64).await.unwrap(), b"por la pasarela");
}

/// mDNS real por multidifusión en esta máquina: dos demonios `mdns-sd` anuncian y buscan
/// `_duxlink._udp`; lo que uno descubre del otro (puerto y direcciones) basta para una conexión
/// directa de iroh sin relay ni búsqueda de direcciones. Necesita una interfaz con multidifusión.
#[tokio::test]
async fn mdns_entrega_las_direcciones_y_la_conexion_es_directa() {
    const SERVICE: &str = "_duxlink._udp.local.";
    let a = builder(RelayMode::Disabled).bind().await.unwrap();
    let b = builder(RelayMode::Disabled).bind().await.unwrap();
    let b_port = b.bound_sockets().iter().find(|s| s.is_ipv4()).unwrap().port();

    let announcer = mdns_sd::ServiceDaemon::new().unwrap();
    let instance = b.id().to_string();
    let props: HashMap<String, String> = HashMap::from([("v".to_string(), "1".to_string())]);
    let info = mdns_sd::ServiceInfo::new(SERVICE, &instance[..20], &format!("{}.local.", &instance[..20]), "", b_port, props).unwrap().enable_addr_auto();
    announcer.register(info).unwrap();

    let browser = mdns_sd::ServiceDaemon::new().unwrap();
    let events = browser.browse(SERVICE).unwrap();
    let found = tokio::task::spawn_blocking(move || {
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        while let Ok(event) = events.recv_deadline(deadline) {
            if let mdns_sd::ServiceEvent::ServiceResolved(info) = event
                && info.get_fullname().starts_with(&instance[..20])
            {
                let addrs: Vec<SocketAddr> = info.get_addresses_v4().into_iter().map(|ip| SocketAddr::from((ip, info.get_port()))).collect();
                return Some(addrs);
            }
        }
        None
    })
    .await
    .unwrap()
    .expect("el anuncio mDNS debe verse en esta máquina");
    assert!(!found.is_empty());
    assert!(found.iter().all(|a| a.port() == b_port));

    let mut addr = EndpointAddr::new(b.id());
    for ip in &found {
        addr = addr.with_ip_addr(*ip);
    }
    let (a_conn, b_conn) = connect(&a, &b, addr).await;
    assert_eq!(export(&a_conn), export(&b_conn));
    assert!(a_conn.paths().iter().all(|p| p.is_ip()), "ruta directa, sin relay");
    let _ = announcer.shutdown();
    let _ = browser.shutdown();
}
