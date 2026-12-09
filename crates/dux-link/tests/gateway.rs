//! Ruta por pasarela: un `iroh-relay` levantado dentro de la prueba, con certificado
//! autofirmado fijado por huella, y dos equipos sin sockets IP propios, de modo que la única
//! ruta posible entre ellos es la pasarela.

mod common;

use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

use common::{Ev, bytes, device_with, listing};
use dux_link::{BindMode, ConflictPolicy, Gateway, Invite, Route, TransferStatus, certificate_pin};
use iroh_relay::server::{CertConfig, QuicConfig, RelayConfig, RelayUrls, Server, ServerConfig, TlsConfig};

struct Relay {
    _runtime: tokio::runtime::Runtime,
    _server: Server,
    url: String,
    pin: [u8; 32],
}

fn relay() -> Relay {
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let (certs, server_config) = iroh_relay::server::testing::self_signed_tls_certs_and_config();
    let pin = certificate_pin(certs[0].as_ref());
    let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let tls = TlsConfig::from_https_listener(listener, CertConfig::Manual { server_config }).unwrap();
    let url = format!("https://{}", tls.https_bind_addr);
    let mut relay = RelayConfig::new((Ipv4Addr::LOCALHOST, 0));
    relay.tls = Some(tls);
    relay.relay_urls = Some(RelayUrls::new([url.parse().unwrap()]).unwrap());
    let mut config = ServerConfig::default();
    config.relay = Some(relay);
    config.quic = None::<QuicConfig>;
    let server = runtime.block_on(Server::spawn(config)).unwrap();
    Relay { _runtime: runtime, _server: server, url, pin }
}

fn online(device: &common::Device, within: Duration) -> bool {
    let deadline = Instant::now() + within;
    while Instant::now() < deadline {
        if device.link.gateway_status().iter().any(|g| g.connected) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

#[test]
fn por_la_pasarela_el_codigo_coincide_y_la_transferencia_llega_entera() {
    let relay = relay();
    let gateway = Gateway::new(&relay.url).unwrap().with_pin(relay.pin);
    let via_gateway = |c: &mut dux_link::Config| {
        c.gateways = vec![gateway.clone()];
        c.bind = BindMode::GatewayOnly;
    };
    let (a, b) = (device_with("A", via_gateway), device_with("B", via_gateway));
    assert!(a.link.local_addrs().is_empty() && b.link.local_addrs().is_empty(), "sin sockets IP no hay ruta directa posible");
    assert!(online(&a, Duration::from_secs(30)) && online(&b, Duration::from_secs(30)), "los dos llegan a la pasarela fijada");
    assert_eq!(a.link.gateway_status()[0].url, gateway.url);

    let link = b.link.create_invite().unwrap().to_link();
    assert!(link.contains("&gw=https%3A%2F%2F127.0.0.1%3A"));
    let invite = Invite::parse(&link).unwrap();
    assert_eq!(invite.gateways, std::slice::from_ref(&gateway.url));
    a.link.pair_with_invite(&invite).unwrap();
    let (at_a, at_b) = (a.code(), b.code());
    assert_eq!(at_a.code, at_b.code, "la pasarela no termina la sesión: el código es de extremo a extremo");
    a.link.confirm_pairing(&b.id(), &at_a.code).unwrap();
    b.link.confirm_pairing(&a.id(), &at_b.code).unwrap();
    assert_eq!(a.paired().1, Ok(()));
    assert_eq!(b.paired().1, Ok(()));

    let src = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(src.path().join("árbol/sub")).unwrap();
    std::fs::write(src.path().join("árbol/sub/datos.bin"), bytes(600_000, 3)).unwrap();
    std::fs::write(src.path().join("árbol/nota.txt"), b"por la pasarela").unwrap();
    let sent = a.link.send(b.id(), vec![src.path().join("árbol")]).unwrap();
    let offer = b.offer();
    assert!(offer.paired);
    b.link.accept(offer.id, ConflictPolicy::KeepBoth).unwrap();
    for (device, transfer) in [(&a, sent), (&b, offer.transfer)] {
        let mut routes = Vec::new();
        let result = device.wait(|e| match e {
            Ev::Route(t, route) if t == transfer => {
                routes.push(route);
                None
            }
            Ev::Finished(_, r) => Some(r),
            _ => None,
        });
        assert_eq!(result.status, TransferStatus::Completed);
        assert_eq!(routes, [Route::Relay], "la ruta se conoce y es la pasarela");
    }
    common::same_tree(&src.path().join("árbol"), &b.inbox().join("árbol"));
    assert_eq!(listing(&b.inbox()), ["árbol/", "árbol/nota.txt", "árbol/sub/", "árbol/sub/datos.bin"]);
}

#[test]
fn con_la_huella_equivocada_no_se_usa_la_pasarela() {
    let relay = relay();
    let wrong = Gateway::new(&relay.url).unwrap().with_pin([7u8; 32]);
    let a = device_with("A", |c| {
        c.gateways = vec![wrong.clone()];
        c.bind = BindMode::GatewayOnly;
    });
    assert!(!online(&a, Duration::from_secs(4)), "un certificado que no es el fijado no vale");

    let unpinned = Gateway::new(&relay.url).unwrap();
    let b = device_with("B", |c| {
        c.gateways = vec![unpinned.clone()];
        c.bind = BindMode::GatewayOnly;
    });
    assert!(!online(&b, Duration::from_secs(4)), "sin huella se exige una autoridad pública, y un autofirmado no lo es");

    let right = Gateway::new(&relay.url).unwrap().with_pin(relay.pin);
    let c = device_with("C", |c| {
        c.gateways = vec![right.clone()];
        c.bind = BindMode::GatewayOnly;
    });
    assert!(online(&c, Duration::from_secs(30)), "control: con la huella buena sí conecta");
}
