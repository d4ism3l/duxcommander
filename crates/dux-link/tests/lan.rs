//! Red local de verdad: mDNS por multidifusión en esta máquina y conexión directa a las
//! direcciones descubiertas, sin pasarela. Necesita una interfaz de red con multidifusión; sin
//! ella el servicio lo dice (`discovery_error`) y la prueba se salta avisando.

mod common;

use std::time::{Duration, Instant};

use common::{Ev, device_with};
use dux_link::{BindMode, ConflictPolicy, Route, TransferStatus, Visibility};

fn lan(c: &mut dux_link::Config) {
    c.discovery = true;
    c.bind = BindMode::AllInterfaces;
}

fn until(what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(25);
    while !ready() {
        assert!(Instant::now() < deadline, "no ocurrió a tiempo: {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn dos_equipos_se_descubren_por_mdns_se_emparejan_y_envian_en_directo() {
    let (a, b) = (device_with("Equipo A", lan), device_with("Equipo B", lan));
    if let Some(error) = a.link.discovery_error().or(b.link.discovery_error()) {
        eprintln!("SALTADA: no hay mDNS en esta máquina ({error})");
        return;
    }
    std::thread::sleep(Duration::from_secs(2));
    assert!(a.link.peers().iter().all(|p| p.id != b.id()), "con «solo emparejados» un desconocido no reconoce el anuncio");

    b.link.set_visibility(Visibility::Everyone);
    until("A ve a B anunciado para todos", || a.link.peers().iter().any(|p| p.id == b.id() && p.name == "Equipo B" && !p.paired));
    a.link.pair(b.id()).unwrap();
    let (at_a, at_b) = (a.code(), b.code());
    assert_eq!(at_a.code, at_b.code);
    a.link.confirm_pairing(&b.id(), &at_a.code).unwrap();
    b.link.confirm_pairing(&a.id(), &at_b.code).unwrap();
    assert_eq!(a.paired().1, Ok(()));
    assert_eq!(b.paired().1, Ok(()));

    b.link.set_visibility(Visibility::PairedOnly);
    until("A sigue viendo a B, ahora como emparejado, por su etiqueta opaca", || a.link.peers().iter().any(|p| p.id == b.id() && p.paired));
    until("B reconoce a A por su etiqueta opaca", || b.link.peers().iter().any(|p| p.id == a.id() && p.paired));

    let src = tempfile::tempdir().unwrap();
    std::fs::write(src.path().join("lan.txt"), b"por la red local").unwrap();
    let sent = b.link.send(a.id(), vec![src.path().join("lan.txt")]).unwrap();
    let offer = a.offer();
    a.link.accept(offer.id, ConflictPolicy::KeepBoth).unwrap();
    let mut routes = Vec::new();
    let result = b.wait(|e| match e {
        Ev::Route(t, route) if t == sent => {
            routes.push(route);
            None
        }
        Ev::Finished(_, r) => Some(r),
        _ => None,
    });
    assert_eq!(result.status, TransferStatus::Completed);
    assert_eq!(routes, [Route::Direct], "sin pasarela configurada la ruta solo puede ser directa");
    assert_eq!(a.finished().1.status, TransferStatus::Completed);
    assert_eq!(std::fs::read(a.inbox().join("lan.txt")).unwrap(), b"por la red local");

    b.link.set_visibility(Visibility::Off);
    until("B deja de anunciarse al apagar la visibilidad", || a.link.peers().iter().all(|p| p.id != b.id()));
}
