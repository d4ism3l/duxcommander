//! Extremo a extremo en bucle local: emparejamiento, envío, reanudación, cancelación,
//! conflictos, confianza y un emisor hostil.

mod common;

use std::path::PathBuf;
use std::time::Duration;

use common::{Ev, bytes, device, device_with, introduce, listing, pair, same_tree};
use dux_link::proto::{self, Answer, FileHeader, Hello, Item, Purpose};
use dux_link::{ConflictPolicy, Invite, PART_SUFFIX, Route, STAGING_PREFIX, TransferStatus, Visibility, purge_partials};

fn failed(code: &'static str) -> TransferStatus {
    TransferStatus::Failed(dux_link::LinkError::new(code))
}

fn no_partials(inbox: &std::path::Path) {
    let left: Vec<String> = listing(inbox).into_iter().filter(|p| p.contains(PART_SUFFIX) || p.starts_with(STAGING_PREFIX)).collect();
    assert!(left.is_empty(), "quedan temporales: {left:?}");
}

#[test]
fn el_emparejamiento_ensena_el_mismo_codigo_en_los_dos_equipos() {
    let (a, b) = (device("Sobremesa"), device("Portátil"));
    introduce(&a, &b);
    b.link.set_visibility(Visibility::Everyone);
    a.link.pair(b.id()).unwrap();
    let (at_a, at_b) = (a.code(), b.code());
    assert_eq!(at_a.code, at_b.code);
    assert_eq!(at_a.code.len(), 6);
    assert!(at_a.initiated_here && !at_b.initiated_here);
    assert_eq!((at_a.peer, at_a.peer_name.as_str()), (b.id(), "Portátil"));
    assert_eq!((at_b.peer, at_b.peer_name.as_str()), (a.id(), "Sobremesa"));
    assert_eq!(at_a.peer_fingerprint, b.link.fingerprint());
    assert!(at_a.choices.contains(&at_a.code) && at_a.choices.len() == 3);
    assert!(a.link.paired().is_empty(), "sin confirmar nadie confía en nadie");

    a.link.confirm_pairing(&b.id(), &at_a.code).unwrap();
    assert!(a.link.paired().is_empty(), "con una sola confirmación tampoco");
    b.link.confirm_pairing(&a.id(), &format!("{} {}", &at_b.code[..3], &at_b.code[3..])).unwrap();
    assert_eq!(a.paired(), (b.id(), Ok(())));
    assert_eq!(b.paired(), (a.id(), Ok(())));
    assert_eq!(a.link.paired()[0].name, "Portátil");
    assert_eq!(b.link.paired()[0].id, a.id());
    assert_eq!(b.link.paired()[0].fingerprint, a.link.fingerprint());
}

#[test]
fn cada_emparejamiento_tiene_su_propio_codigo() {
    let (a, b) = (device("A"), device("B"));
    let first = pair(&a, &b);
    let codes: Vec<String> = (0..3).map(|_| pair(&a, &b)).collect();
    assert!(codes.iter().any(|c| *c != first), "el código sale de la sesión, no de los equipos");
}

#[test]
fn un_codigo_que_no_coincide_no_empareja() {
    let (a, b) = (device("A"), device("B"));
    introduce(&a, &b);
    b.link.set_visibility(Visibility::Everyone);
    a.link.pair(b.id()).unwrap();
    let (at_a, _at_b) = (a.code(), b.code());
    let wrong = if at_a.code == "000000" { "000001" } else { "000000" };
    assert_eq!(a.link.confirm_pairing(&b.id(), wrong).unwrap_err().code, "pairing_code_mismatch");
    assert_eq!(a.paired().1.unwrap_err().code, "pairing_code_mismatch");
    assert_eq!(b.paired().1.unwrap_err().code, "pairing_rejected_by_peer");
    assert_eq!(a.link.confirm_pairing(&b.id(), &at_a.code).unwrap_err().code, "unknown_pairing", "no hay segundo intento sobre la misma sesión");
    assert!(a.link.paired().is_empty() && b.link.paired().is_empty());
}

#[test]
fn sin_confirmacion_explicita_de_los_dos_no_hay_emparejamiento() {
    let (a, b) = (device("A"), device("B"));
    introduce(&a, &b);
    b.link.set_visibility(Visibility::Everyone);

    a.link.pair(b.id()).unwrap();
    let (at_a, _) = (a.code(), b.code());
    a.link.confirm_pairing(&b.id(), &at_a.code).unwrap();
    b.link.reject_pairing(&a.id()).unwrap();
    assert_eq!(b.paired().1.unwrap_err().code, "pairing_rejected");
    assert_eq!(a.paired().1.unwrap_err().code, "pairing_rejected_by_peer");
    assert!(a.link.paired().is_empty() && b.link.paired().is_empty());

    let quick = |c: &mut dux_link::Config| c.decision_timeout = Duration::from_millis(700);
    let (c, d) = (device_with("C", quick), device_with("D", quick));
    introduce(&c, &d);
    d.link.set_visibility(Visibility::Everyone);
    c.link.pair(d.id()).unwrap();
    let (at_c, _) = (c.code(), d.code());
    c.link.confirm_pairing(&d.id(), &at_c.code).unwrap();
    assert!(c.paired().1.is_err(), "si el otro no contesta, se agota el tiempo");
    assert!(d.paired().1.is_err());
    assert!(c.link.paired().is_empty() && d.link.paired().is_empty());
}

#[test]
fn un_equipo_que_no_esta_visible_para_todos_no_admite_emparejamientos() {
    let (a, b) = (device("A"), device("B"));
    introduce(&a, &b);
    assert_eq!(b.link.visibility(), Visibility::PairedOnly);
    a.link.pair(b.id()).unwrap();
    assert_eq!(a.paired().1.unwrap_err().code, "pairing_closed");
    b.link.set_visibility(Visibility::Off);
    a.link.pair(b.id()).unwrap();
    assert_eq!(a.paired().1.unwrap_err().code, "pairing_closed");
    assert!(b.events.try_recv().is_err(), "al usuario de B no se le pregunta nada");
}

#[test]
fn la_visibilidad_para_todos_caduca_sola() {
    let a = device_with("A", |c| c.everyone_window = Duration::from_millis(300));
    a.link.set_visibility(Visibility::Everyone);
    assert_eq!(a.link.visibility(), Visibility::Everyone);
    let back = a.wait(|e| if let Ev::Visibility(v) = e { Some(v) } else { None });
    assert_eq!(back, Visibility::PairedOnly);
    assert_eq!(a.link.visibility(), Visibility::PairedOnly);
}

#[test]
fn una_invitacion_empareja_sin_estar_visible_y_vale_una_sola_vez() {
    let (a, b) = (device("A"), device("B"));
    introduce(&a, &b);
    let link = b.link.create_invite().unwrap().to_link();
    assert!(link.starts_with("duxlink://pair?id="));
    let invite = Invite::parse(&link).unwrap();
    assert_eq!(invite.id, b.id());

    a.link.pair_with_invite(&invite).unwrap();
    let (at_a, at_b) = (a.code(), b.code());
    assert_eq!(at_a.code, at_b.code, "la invitación no sustituye al código");
    a.link.confirm_pairing(&b.id(), &at_a.code).unwrap();
    b.link.confirm_pairing(&a.id(), &at_b.code).unwrap();
    assert_eq!(a.paired().1, Ok(()));
    assert_eq!(b.paired().1, Ok(()));

    let c = device("C");
    introduce(&c, &b);
    c.link.pair_with_invite(&invite).unwrap();
    assert_eq!(c.paired().1.unwrap_err().code, "pairing_closed", "el secreto de la invitación ya se usó");

    let mut foreign = invite.clone();
    foreign.gateways = vec!["https://gw.desconocida.example".into()];
    assert_eq!(c.link.pair_with_invite(&foreign).unwrap_err().code, "unknown_gateway");
}

#[test]
fn se_envian_varios_ficheros_y_un_arbol() {
    let (a, b) = (device("A"), device("B"));
    pair(&a, &b);
    let src = tempfile::tempdir().unwrap();
    let tree = src.path().join("proyecto");
    std::fs::create_dir_all(tree.join("sub/más")).unwrap();
    std::fs::create_dir_all(tree.join("vacía")).unwrap();
    std::fs::write(tree.join("léeme.txt"), b"hola DuxLink").unwrap();
    std::fs::write(tree.join("sub/grande.bin"), bytes(3 << 20, 1)).unwrap();
    std::fs::write(tree.join("sub/más/cero.txt"), b"").unwrap();
    std::fs::write(src.path().join("uno.txt"), b"un fichero").unwrap();
    std::fs::write(src.path().join("dos.bin"), bytes(700_001, 2)).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("/etc/hostname", tree.join("enlace")).unwrap();

    let sent = a.link.send(b.id(), vec![src.path().join("uno.txt"), tree.clone(), src.path().join("dos.bin")]).unwrap();
    let offer = b.offer();
    assert_eq!((offer.from, offer.from_name.as_str(), offer.paired), (a.id(), "A", true));
    assert_eq!(offer.names, ["uno.txt", "proyecto", "dos.bin"]);
    assert_eq!(offer.files, 5);
    assert_eq!(offer.bytes, 10 + 12 + (3 << 20) + 700_001);
    assert!(listing(&b.inbox()).is_empty(), "antes de aceptar no se escribe nada");
    b.link.accept(offer.id, ConflictPolicy::default()).unwrap();

    let mut received = Vec::new();
    let mut routes = Vec::new();
    let (transfer, result) = b.wait(|e| match e {
        Ev::Received(t, from, path) => {
            assert_eq!((t, from), (offer.transfer, a.id()));
            received.push(path);
            None
        }
        Ev::Route(_, route) => {
            routes.push(route);
            None
        }
        Ev::Finished(t, r) => Some((t, r)),
        _ => None,
    });
    assert_eq!((transfer, &result.status), (offer.transfer, &TransferStatus::Completed));
    let (at_a, at_a_result) = a.finished();
    assert_eq!((at_a, at_a_result.status), (sent, TransferStatus::Completed));
    assert_eq!(at_a_result.skipped, u64::from(cfg!(unix)), "el enlace no se sigue ni se envía");
    assert_eq!(routes, [Route::Direct]);

    same_tree(&tree, &b.inbox().join("proyecto"));
    assert_eq!(std::fs::read(b.inbox().join("uno.txt")).unwrap(), b"un fichero");
    assert_eq!(std::fs::read(b.inbox().join("dos.bin")).unwrap(), bytes(700_001, 2));
    assert!(b.inbox().join("proyecto/vacía").is_dir());
    assert!(std::fs::symlink_metadata(b.inbox().join("proyecto/enlace")).is_err());
    no_partials(&b.inbox());
    received.sort();
    let mut expected: Vec<PathBuf> = ["dos.bin", "proyecto/léeme.txt", "proyecto/sub/grande.bin", "proyecto/sub/más/cero.txt", "uno.txt"].iter().map(|p| b.inbox().join(p)).collect();
    expected.sort();
    assert_eq!(received, expected, "el aviso por fichero recibido llega una vez por fichero");
    let mut reported = result.paths.clone();
    reported.sort();
    assert_eq!(reported, expected);
}

#[test]
fn el_progreso_llega_hasta_el_total_en_los_dos_lados() {
    let (a, b) = (device("A"), device("B"));
    pair(&a, &b);
    let src = tempfile::tempdir().unwrap();
    std::fs::write(src.path().join("datos.bin"), bytes(2 << 20, 5)).unwrap();
    a.link.send(b.id(), vec![src.path().join("datos.bin")]).unwrap();
    b.link.accept(b.offer().id, ConflictPolicy::KeepBoth).unwrap();
    for device in [&a, &b] {
        let mut last = None;
        device.wait(|e| match e {
            Ev::Progress(p) => {
                last = Some(p);
                None
            }
            Ev::Finished(_, r) => Some(r),
            _ => None,
        });
        let last = last.expect("hubo progreso");
        assert_eq!((last.bytes_done, last.bytes_total, last.files_done, last.files_total), (2 << 20, 2 << 20, 1, 1));
        assert_eq!(last.current, "datos.bin");
    }
}

#[test]
fn nada_se_sobrescribe_en_silencio_y_por_defecto_se_conservan_ambos() {
    let (a, b) = (device("A"), device("B"));
    pair(&a, &b);
    let src = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(src.path().join("carpeta")).unwrap();
    std::fs::write(src.path().join("informe.pdf"), b"nuevo").unwrap();
    std::fs::write(src.path().join("carpeta/dentro.txt"), b"nuevo dentro").unwrap();
    std::fs::create_dir_all(b.inbox().join("carpeta")).unwrap();
    std::fs::write(b.inbox().join("informe.pdf"), b"viejo").unwrap();
    std::fs::write(b.inbox().join("carpeta/dentro.txt"), b"viejo dentro").unwrap();
    std::fs::write(b.inbox().join("carpeta/otro.txt"), b"otro").unwrap();
    let paths = vec![src.path().join("informe.pdf"), src.path().join("carpeta")];
    let round = |policy: ConflictPolicy| {
        a.link.send(b.id(), paths.clone()).unwrap();
        b.link.accept(b.offer().id, policy).unwrap();
        assert_eq!(a.finished().1.status, TransferStatus::Completed);
        let result = b.finished().1;
        assert_eq!(result.status, TransferStatus::Completed);
        no_partials(&b.inbox());
        result.paths
    };

    let kept = round(ConflictPolicy::KeepBoth);
    assert_eq!(std::fs::read(b.inbox().join("informe.pdf")).unwrap(), b"viejo");
    assert_eq!(std::fs::read(b.inbox().join("informe (2).pdf")).unwrap(), b"nuevo");
    assert_eq!(std::fs::read(b.inbox().join("carpeta/dentro.txt")).unwrap(), b"viejo dentro");
    assert_eq!(std::fs::read(b.inbox().join("carpeta (2)/dentro.txt")).unwrap(), b"nuevo dentro");
    assert!(kept.contains(&b.inbox().join("informe (2).pdf")) && kept.contains(&b.inbox().join("carpeta (2)/dentro.txt")));
    round(ConflictPolicy::KeepBoth);
    assert_eq!(std::fs::read(b.inbox().join("informe (3).pdf")).unwrap(), b"nuevo");

    let before = listing(&b.inbox());
    assert!(round(ConflictPolicy::Skip).is_empty(), "con «omitir» lo recibido se descarta");
    assert_eq!(listing(&b.inbox()), before);
    assert_eq!(std::fs::read(b.inbox().join("informe.pdf")).unwrap(), b"viejo");

    let replaced = round(ConflictPolicy::Overwrite);
    assert_eq!(std::fs::read(b.inbox().join("informe.pdf")).unwrap(), b"nuevo");
    assert_eq!(std::fs::read(b.inbox().join("carpeta/dentro.txt")).unwrap(), b"nuevo dentro");
    assert_eq!(std::fs::read(b.inbox().join("carpeta/otro.txt")).unwrap(), b"otro", "sustituir mezcla carpetas, no las borra");
    assert_eq!(replaced.len(), 2);
    assert_eq!(listing(&b.inbox()), before);
}

#[cfg(unix)]
#[test]
fn sustituir_nunca_escribe_a_traves_de_un_enlace_de_la_bandeja() {
    let (a, b) = (device("A"), device("B"));
    pair(&a, &b);
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("dentro.txt"), b"intacto").unwrap();
    std::fs::create_dir_all(b.inbox()).unwrap();
    std::os::unix::fs::symlink(outside.path(), b.inbox().join("carpeta")).unwrap();
    let src = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(src.path().join("carpeta")).unwrap();
    std::fs::write(src.path().join("carpeta/dentro.txt"), b"recibido").unwrap();
    a.link.send(b.id(), vec![src.path().join("carpeta")]).unwrap();
    b.link.accept(b.offer().id, ConflictPolicy::Overwrite).unwrap();
    assert_eq!(b.finished().1.status, TransferStatus::Completed);
    assert_eq!(std::fs::read(outside.path().join("dentro.txt")).unwrap(), b"intacto");
    assert_eq!(listing(outside.path()), ["dentro.txt"]);
    assert_eq!(std::fs::read(b.inbox().join("carpeta (2)/dentro.txt")).unwrap(), b"recibido");
}

#[test]
fn una_transferencia_cortada_se_reanuda_donde_quedo() {
    let (a, b) = (device("A"), device_with("B", |c| c.fault_cut_after = Some(1 << 20)));
    pair(&a, &b);
    let src = tempfile::tempdir().unwrap();
    let big = bytes(5 << 20, 9);
    std::fs::write(src.path().join("pequeño.txt"), b"entero").unwrap();
    std::fs::write(src.path().join("vídeo.bin"), &big).unwrap();
    let paths = vec![src.path().join("pequeño.txt"), src.path().join("vídeo.bin")];

    a.link.send(b.id(), paths.clone()).unwrap();
    b.link.accept(b.offer().id, ConflictPolicy::KeepBoth).unwrap();
    assert_eq!(b.finished().1.status, failed("connection_lost"));
    assert_eq!(a.finished().1.status, failed("connection_lost"));
    let partial = listing(&b.inbox());
    assert!(partial.iter().all(|p| p.starts_with(STAGING_PREFIX)), "nada con nombre definitivo: {partial:?}");
    let staged = partial.iter().find(|p| p.ends_with("vídeo.bin")).expect("queda el temporal del fichero cortado");
    let have = std::fs::metadata(b.inbox().join(staged)).unwrap().len();
    assert!((1 << 20..5 << 20).contains(&have), "{have}");
    assert_eq!(purge_partials(&b.inbox(), Duration::from_secs(3600)).unwrap(), 0, "un temporal reciente no se purga");

    let b = b.restart(|c| c.fault_cut_after = None);
    introduce(&a, &b);
    a.link.send(b.id(), paths).unwrap();
    b.link.accept(b.offer().id, ConflictPolicy::KeepBoth).unwrap();
    let mut first = None;
    let result = b.wait(|e| match e {
        Ev::Progress(p) => {
            first.get_or_insert(p.bytes_done);
            None
        }
        Ev::Finished(_, r) => Some(r),
        _ => None,
    });
    assert_eq!(result.status, TransferStatus::Completed);
    assert!(first.unwrap() >= have, "se continúa desde lo que ya había ({first:?} de {have})");
    let mut sender_first = None;
    let at_a = a.wait(|e| match e {
        Ev::Progress(p) => {
            sender_first.get_or_insert(p.bytes_done);
            None
        }
        Ev::Finished(_, r) => Some(r),
        _ => None,
    });
    assert_eq!(at_a.status, TransferStatus::Completed);
    assert!(sender_first.unwrap() >= have, "el emisor no vuelve a mandar lo ya recibido");
    assert!(std::fs::read(b.inbox().join("vídeo.bin")).unwrap() == big);
    assert_eq!(std::fs::read(b.inbox().join("pequeño.txt")).unwrap(), b"entero");
    no_partials(&b.inbox());
}

#[test]
fn un_temporal_estropeado_se_detecta_con_el_resumen_y_se_descarta() {
    let (a, b) = (device("A"), device_with("B", |c| c.fault_cut_after = Some(1 << 20)));
    pair(&a, &b);
    let src = tempfile::tempdir().unwrap();
    let big = bytes(3 << 20, 4);
    std::fs::write(src.path().join("datos.bin"), &big).unwrap();
    let paths = vec![src.path().join("datos.bin")];
    a.link.send(b.id(), paths.clone()).unwrap();
    b.link.accept(b.offer().id, ConflictPolicy::KeepBoth).unwrap();
    assert_eq!(b.finished().1.status, failed("connection_lost"));
    a.finished();
    let staged = listing(&b.inbox()).into_iter().find(|p| p.ends_with("datos.bin")).unwrap();
    let mut damaged = std::fs::read(b.inbox().join(&staged)).unwrap();
    damaged[100] ^= 0xff;
    std::fs::write(b.inbox().join(&staged), damaged).unwrap();

    let b = b.restart(|c| c.fault_cut_after = None);
    introduce(&a, &b);
    a.link.send(b.id(), paths.clone()).unwrap();
    b.link.accept(b.offer().id, ConflictPolicy::KeepBoth).unwrap();
    assert_eq!(b.finished().1.status, failed("hash_mismatch"));
    assert_eq!(a.finished().1.status, failed("hash_mismatch"));
    assert!(!b.inbox().join("datos.bin").exists(), "un fichero que no cuadra no llega a la bandeja");
    assert!(!b.inbox().join(&staged).exists(), "el temporal estropeado se borra");

    a.link.send(b.id(), paths).unwrap();
    b.link.accept(b.offer().id, ConflictPolicy::KeepBoth).unwrap();
    assert_eq!(b.finished().1.status, TransferStatus::Completed);
    assert!(std::fs::read(b.inbox().join("datos.bin")).unwrap() == big);
}

fn sparse(dir: &std::path::Path, name: &str, len: u64) -> PathBuf {
    let path = dir.join(name);
    std::fs::File::create(&path).unwrap().set_len(len).unwrap();
    path
}

#[test]
fn cancelar_desde_el_receptor_no_deja_restos() {
    let (a, b) = (device("A"), device("B"));
    pair(&a, &b);
    let src = tempfile::tempdir().unwrap();
    let big = sparse(src.path(), "enorme.bin", 1 << 30);
    a.link.send(b.id(), vec![big]).unwrap();
    let offer = b.offer();
    b.link.accept(offer.id, ConflictPolicy::KeepBoth).unwrap();
    b.wait(|e| matches!(e, Ev::Progress(p) if p.bytes_done > 0).then_some(()));
    assert!(!listing(&b.inbox()).is_empty(), "hay un temporal mientras se recibe");
    b.link.cancel(offer.transfer).unwrap();
    assert_eq!(b.finished().1.status, TransferStatus::Cancelled { by_peer: false });
    assert_eq!(a.finished().1.status, TransferStatus::Cancelled { by_peer: true });
    assert!(listing(&b.inbox()).is_empty(), "tras cancelar no queda nada: {:?}", listing(&b.inbox()));
    assert_eq!(b.link.cancel(offer.transfer).unwrap_err().code, "unknown_transfer");
}

#[test]
fn cancelar_desde_el_emisor_no_deja_restos() {
    let (a, b) = (device("A"), device("B"));
    pair(&a, &b);
    let src = tempfile::tempdir().unwrap();
    let big = sparse(src.path(), "enorme.bin", 1 << 30);
    let sent = a.link.send(b.id(), vec![big]).unwrap();
    b.link.accept(b.offer().id, ConflictPolicy::KeepBoth).unwrap();
    a.wait(|e| matches!(e, Ev::Progress(p) if p.bytes_done > 0).then_some(()));
    a.link.cancel(sent).unwrap();
    assert_eq!(a.finished().1.status, TransferStatus::Cancelled { by_peer: false });
    assert_eq!(b.finished().1.status, TransferStatus::Cancelled { by_peer: true });
    assert!(listing(&b.inbox()).is_empty(), "tras cancelar no queda nada: {:?}", listing(&b.inbox()));
}

#[test]
fn una_oferta_que_el_emisor_retira_deja_de_esperar_respuesta() {
    let (a, b) = (device("A"), device("B"));
    pair(&a, &b);
    let src = tempfile::tempdir().unwrap();
    std::fs::write(src.path().join("a.txt"), b"x").unwrap();
    let sent = a.link.send(b.id(), vec![src.path().join("a.txt")]).unwrap();
    let offer = b.offer();
    a.link.cancel(sent).unwrap();
    assert_eq!(a.finished().1.status, TransferStatus::Cancelled { by_peer: false });
    assert_eq!(b.wait(|e| if let Ev::Withdrawn(o) = e { Some(o) } else { None }), offer.id);
    assert_eq!(b.link.accept(offer.id, ConflictPolicy::KeepBoth).unwrap_err().code, "unknown_offer");
    assert!(listing(&b.inbox()).is_empty());
}

#[test]
fn rechazar_una_oferta_no_escribe_nada() {
    let (a, b) = (device("A"), device("B"));
    pair(&a, &b);
    let src = tempfile::tempdir().unwrap();
    std::fs::write(src.path().join("a.txt"), b"x").unwrap();
    a.link.send(b.id(), vec![src.path().join("a.txt")]).unwrap();
    b.link.reject(b.offer().id).unwrap();
    assert_eq!(a.finished().1.status, failed("declined"));
    assert!(listing(&b.inbox()).is_empty());
}

#[test]
fn la_oferta_de_un_equipo_no_emparejado_se_rechaza_por_defecto() {
    let (a, b) = (device("A"), device("B"));
    introduce(&a, &b);
    let src = tempfile::tempdir().unwrap();
    std::fs::write(src.path().join("a.txt"), b"x").unwrap();
    a.link.send(b.id(), vec![src.path().join("a.txt")]).unwrap();
    assert_eq!(a.finished().1.status, failed("not_paired"));
    assert_eq!(b.refused(), (a.id(), dux_link::LinkError::new("not_paired")));
    assert!(b.events.try_recv().is_err(), "al usuario no se le pregunta");
    assert!(listing(&b.inbox()).is_empty());

    let c = device_with("C", |c| c.accept_unpaired_offers = true);
    introduce(&a, &c);
    a.link.send(c.id(), vec![src.path().join("a.txt")]).unwrap();
    let offer = c.offer();
    assert!(!offer.paired, "si la aplicación lo permite se pregunta, marcando que no es de confianza");
    c.link.accept(offer.id, ConflictPolicy::KeepBoth).unwrap();
    assert_eq!(c.finished().1.status, TransferStatus::Completed);
}

#[test]
fn olvidar_un_equipo_revoca_su_confianza() {
    let (a, b) = (device("A"), device("B"));
    pair(&a, &b);
    let src = tempfile::tempdir().unwrap();
    std::fs::write(src.path().join("a.txt"), b"x").unwrap();
    assert!(b.link.forget(&a.id()).unwrap());
    assert!(!b.link.forget(&a.id()).unwrap());
    assert!(b.link.paired().is_empty());
    a.link.send(b.id(), vec![src.path().join("a.txt")]).unwrap();
    assert_eq!(a.finished().1.status, failed("not_paired"));

    let b = b.restart(|_| {});
    assert!(b.link.paired().is_empty(), "la revocación persiste");
    introduce(&a, &b);
    a.link.send(b.id(), vec![src.path().join("a.txt")]).unwrap();
    assert_eq!(a.finished().1.status, failed("not_paired"));
}

#[test]
fn la_identidad_y_los_emparejados_sobreviven_a_un_reinicio() {
    let (a, b) = (device("A"), device("B"));
    pair(&a, &b);
    let id = b.id();
    let b = b.restart(|_| {});
    assert_eq!(b.id(), id);
    assert_eq!(b.link.paired().len(), 1);
    introduce(&a, &b);
    let src = tempfile::tempdir().unwrap();
    std::fs::write(src.path().join("a.txt"), b"x").unwrap();
    a.link.send(b.id(), vec![src.path().join("a.txt")]).unwrap();
    b.link.accept(b.offer().id, ConflictPolicy::KeepBoth).unwrap();
    assert_eq!(b.finished().1.status, TransferStatus::Completed);
}

#[test]
fn una_lista_de_confianza_manipulada_impide_arrancar() {
    let (a, b) = (device("A"), device("B"));
    pair(&a, &b);
    let intruder = device("Intruso");
    let common::Device { link, home, .. } = b;
    drop(link);
    let file = home.path().join("estado").join("paired.json");
    let original = std::fs::read_to_string(&file).unwrap();
    let forged = original.replace(&a.id().to_string(), &intruder.id().to_string()).replace(&a.link.fingerprint(), &intruder.link.fingerprint());
    assert_ne!(forged, original);
    std::fs::write(&file, forged).unwrap();
    let (home, error) = common::start_in(home, "B", |_| {}).err().expect("no arranca con la lista manipulada");
    assert_eq!(error.code, "trust_tampered");
    std::fs::write(&file, original).unwrap();
    let b = common::start_in(home, "B", |_| {}).map_err(|(_, e)| e).unwrap();
    assert_eq!(b.link.paired()[0].id, a.id());
}

#[test]
fn las_ofertas_pendientes_estan_limitadas_por_equipo() {
    let (a, b) = (device("A"), device("B"));
    pair(&a, &b);
    let src = tempfile::tempdir().unwrap();
    std::fs::write(src.path().join("a.txt"), b"x").unwrap();
    let first = a.link.send(b.id(), vec![src.path().join("a.txt")]).unwrap();
    let offer = b.offer();
    let second = a.link.send(b.id(), vec![src.path().join("a.txt")]).unwrap();
    assert_eq!(a.finished(), (second, dux_link::TransferResult { status: failed("busy"), paths: vec![], skipped: 0 }));
    assert_eq!(b.refused().1.code, "busy");
    b.link.accept(offer.id, ConflictPolicy::KeepBoth).unwrap();
    assert_eq!(a.finished().0, first);
}

#[test]
fn un_nombre_que_el_protocolo_no_admite_detiene_el_envio_en_origen() {
    let (a, b) = (device("A"), device("B"));
    pair(&a, &b);
    let src = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(src.path().join("dir")).unwrap();
    std::fs::write(src.path().join("dir/NUL.txt"), b"x").unwrap();
    a.link.send(b.id(), vec![src.path().join("dir")]).unwrap();
    assert_eq!(a.finished().1.status, failed("invalid_name"));
    a.link.send(b.id(), vec![src.path().join("no-existe")]).unwrap();
    assert_eq!(a.finished().1.status, failed("not_found"));
    assert!(b.events.try_recv().is_err());
}

// ------------------------------------------------------------------------------ emisor hostil

/// Un equipo que habla el protocolo a mano, para mandar lo que un emisor honrado nunca manda.
struct Hostile {
    runtime: tokio::runtime::Runtime,
    endpoint: iroh::Endpoint,
}

impl Hostile {
    fn new() -> Hostile {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let endpoint = runtime.block_on(async { iroh::Endpoint::builder(iroh::endpoint::presets::Minimal).clear_ip_transports().bind_addr("127.0.0.1:0").unwrap().bind().await.unwrap() });
        Hostile { runtime, endpoint }
    }

    fn id(&self) -> dux_link::DeviceId {
        self.endpoint.id().to_string().parse().unwrap()
    }

    fn connect(&self, target: &common::Device) -> iroh::endpoint::Connection {
        let id: iroh::EndpointId = target.id().to_string().parse().unwrap();
        let addr = iroh::EndpointAddr::new(id).with_ip_addr(target.link.local_addrs()[0]);
        self.runtime.block_on(self.endpoint.connect(addr, dux_link::ALPN)).unwrap()
    }

    /// Manda `frame` tal cual como saludo y devuelve la respuesta, si la hay.
    fn hello_raw(&self, target: &common::Device, frame: Vec<u8>) -> Option<Answer> {
        let conn = self.connect(target);
        self.runtime.block_on(async {
            let (mut send, mut recv) = conn.open_bi().await.unwrap();
            send.write_all(&frame).await.unwrap();
            let _ = send.finish();
            let reply = tokio::time::timeout(Duration::from_secs(15), recv.read_to_end(1 << 16)).await.ok()?.ok()?;
            proto::decode_frame::<Answer>(&reply, proto::MAX_SMALL_FRAME).ok()
        })
    }

    fn offer(&self, target: &common::Device, items: Vec<Item>) -> Option<Answer> {
        self.hello_raw(target, proto::encode(&Hello { v: 1, name: "hostil".into(), purpose: Purpose::Offer { items } }).unwrap())
    }
}

#[test]
fn una_oferta_con_rutas_maliciosas_se_rechaza_entera_y_no_escribe_nada() {
    let b = device_with("B", |c| c.accept_unpaired_offers = true);
    let hostile = Hostile::new();
    let evil = [
        "../fuera.txt", "../../fuera.txt", "/tmp/fuera.txt", "dir/../../fuera.txt", "..", "C:\\Windows\\fuera.txt", "C:/fuera.txt", "\\\\servidor\\x", "dir\\..\\..\\fuera.txt", "NUL", "com1.txt",
        "a\u{0}b", "nombre.", "x.duxpart", "./a", "a//b", "",
    ];
    for path in evil {
        let items = vec![Item { path: "bueno.txt".into(), size: 1, dir: false }, Item { path: path.into(), size: 1, dir: false }];
        let answer = hostile.offer(&b, items).unwrap_or_else(|| panic!("sin respuesta para {path:?}"));
        assert!(!answer.accept, "{path:?}");
        assert_eq!(answer.reason.as_deref(), Some("invalid_path"), "{path:?}");
        assert_eq!(b.refused(), (hostile.id(), dux_link::LinkError::new("invalid_path")), "{path:?}");
    }
    assert!(b.events.try_recv().is_err(), "ninguna de esas ofertas llega al usuario");
    assert!(!b.inbox().exists(), "ni siquiera se crea la bandeja");
    assert_eq!(listing(b.home.path()).iter().filter(|p| p.contains("fuera")).count(), 0);
    assert!(!b.home.path().parent().unwrap().join("fuera.txt").exists());
}

#[test]
fn las_ofertas_incoherentes_enormes_o_ilegibles_se_rechazan_sin_tumbar_el_servicio() {
    let b = device_with("B", |c| {
        c.accept_unpaired_offers = true;
        c.max_offer_bytes = 1000;
    });
    let hostile = Hostile::new();
    let file = |path: &str, size: u64| Item { path: path.into(), size, dir: false };
    assert_eq!(hostile.offer(&b, vec![file("a", 1001)]).unwrap().reason.as_deref(), Some("too_large"));
    assert_eq!(hostile.offer(&b, vec![file("a", u64::MAX), file("b", u64::MAX)]).unwrap().reason.as_deref(), Some("too_large"));
    assert_eq!(hostile.offer(&b, vec![file("a", 1), file("A", 1)]).unwrap().reason.as_deref(), Some("invalid_offer"));
    assert_eq!(hostile.offer(&b, vec![file("a", 1), file("a/b", 1)]).unwrap().reason.as_deref(), Some("invalid_offer"));
    assert_eq!(hostile.offer(&b, vec![]).unwrap().reason.as_deref(), Some("invalid_offer"));
    let many: Vec<Item> = (0..25_000).map(|i| file(&format!("f{i}"), 0)).collect();
    assert_eq!(hostile.offer(&b, many).unwrap().reason.as_deref(), Some("too_many_items"));

    let wrong_version = proto::encode(&Hello { v: 99, name: "x".into(), purpose: Purpose::Offer { items: vec![file("a", 1)] } }).unwrap();
    assert_eq!(hostile.hello_raw(&b, wrong_version).unwrap().reason.as_deref(), Some("unsupported_version"));
    for garbage in [vec![0u8; 3], vec![0xff; 64], b"\x00\x00\x00\x05hola!".to_vec(), [&[0x7f, 0xff, 0xff, 0xff][..], &[b'x'; 100][..]].concat(), b"\x00\x00\x00\x02{}".to_vec()] {
        let answer = hostile.hello_raw(&b, garbage);
        assert!(answer.is_none_or(|a| !a.accept));
    }

    let ok = hostile.runtime.spawn({
        let conn = hostile.connect(&b);
        async move {
            let (mut send, mut recv) = conn.open_bi().await.unwrap();
            send.write_all(&proto::encode(&Hello { v: 1, name: "hostil\u{202e}\n".into(), purpose: Purpose::Offer { items: vec![Item { path: "a.txt".into(), size: 4, dir: false }] } }).unwrap()).await.unwrap();
            let mut header = [0u8; 4];
            recv.read_exact(&mut header).await.unwrap();
            let mut body = vec![0u8; u32::from_be_bytes(header) as usize];
            recv.read_exact(&mut body).await.unwrap();
            let answer: Answer = proto::decode(&body).unwrap();
            assert!(answer.accept);
            let mut file = conn.open_uni().await.unwrap();
            file.write_all(&proto::encode(&FileHeader { index: 0, offset: 0 }).unwrap()).await.unwrap();
            file.write_all(b"malo").await.unwrap();
            file.write_all(&[0u8; 32]).await.unwrap();
            let _ = file.finish();
            let _ = conn.closed().await;
        }
    });
    let offer = b.wait(|e| if let Ev::Offer(o) = e { Some(o) } else { None });
    assert_eq!(offer.from_name, "hostil", "el nombre que llega se limpia antes de enseñarlo");
    b.link.accept(offer.id, ConflictPolicy::KeepBoth).unwrap();
    assert_eq!(b.finished().1.status, failed("hash_mismatch"), "tras toda la basura anterior el servicio sigue atendiendo");
    hostile.runtime.block_on(ok).unwrap();
    assert!(!b.inbox().join("a.txt").exists(), "un fichero cuyo resumen no cuadra no llega a la bandeja");
}
