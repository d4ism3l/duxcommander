//! Descubrimiento en la red local por mDNS / DNS-SD con el servicio `_duxlink._udp`. Sin
//! servidor ni cuenta. Solo se anuncia lo que la visibilidad permite:
//!
//! - `Off`: nada.
//! - `PairedOnly`: una etiqueta opaca que solo quien ya conoce el id de este
//!   equipo (sus emparejados) puede reconocer; ni id ni nombre viajan en claro.
//! - `Everyone`: id y nombre visible, durante un tiempo limitado (diez minutos).
//!
//! En ningún caso se anuncian el nombre del sistema, el del usuario ni el sistema operativo: el
//! nombre de instancia y el de equipo mDNS son un valor aleatorio que cambia en cada arranque.
//! Las direcciones IP y el puerto sí se anuncian: sin ellos no hay conexión posible.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Mutex;
use std::time::Duration;

use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};

use crate::error::{LinkError, err};
use crate::identity::{DeviceId, from_hex, to_hex};
use crate::proto::{PROTOCOL, clean_name};

pub const SERVICE: &str = "_duxlink._udp.local.";
/// Tiempo que dura la visibilidad para todos antes de volver a «solo emparejados».
pub const EVERYONE_WINDOW: Duration = Duration::from_secs(600);
const TAG_CONTEXT: &str = "duxlink discovery tag v1";
const MAX_ADDRS: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visibility {
    Off,
    PairedOnly,
    Everyone,
}

/// Lo que se publica por mDNS para una visibilidad dada.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Announcement {
    pub instance: String,
    pub txt: Vec<(String, String)>,
}

/// Construye el anuncio; `None` con visibilidad apagada. `salt` es un valor aleatorio del
/// arranque actual.
pub fn announcement(visibility: Visibility, id: &DeviceId, name: &str, salt: &[u8; 16]) -> Option<Announcement> {
    let instance = to_hex(&salt[..8]);
    let version = ("v".to_string(), PROTOCOL.to_string());
    match visibility {
        Visibility::Off => None,
        Visibility::PairedOnly => Some(Announcement { instance, txt: vec![version, ("s".to_string(), to_hex(salt)), ("t".to_string(), tag(id, salt))] }),
        Visibility::Everyone => Some(Announcement { instance, txt: vec![version, ("id".to_string(), id.to_string()), ("n".to_string(), clean_name(name))] }),
    }
}

fn tag(id: &DeviceId, salt: &[u8; 16]) -> String {
    let key = blake3::derive_key(TAG_CONTEXT, id.as_bytes());
    to_hex(&blake3::keyed_hash(&key, salt).as_bytes()[..16])
}

/// Un equipo visto en la red local.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sighting {
    pub id: DeviceId,
    /// El nombre que anuncia; `None` si se anuncia solo para sus emparejados.
    pub name: Option<String>,
    pub addrs: Vec<SocketAddr>,
}

/// Interpreta el TXT de un anuncio ajeno (entrada no confiable). Un anuncio abierto dice su id;
/// uno «solo emparejados» solo se reconoce si su etiqueta corresponde a alguno de `paired`.
pub fn recognise(txt: &dyn Fn(&str) -> Option<String>, paired: &[DeviceId]) -> Option<(DeviceId, Option<String>)> {
    if txt("v")?.parse::<u32>().ok()? != PROTOCOL {
        return None;
    }
    if let Some(id) = txt("id") {
        let id: DeviceId = id.parse().ok()?;
        return Some((id, Some(clean_name(&txt("n").unwrap_or_default()))));
    }
    let salt: [u8; 16] = from_hex(&txt("s")?)?.try_into().ok()?;
    let seen = txt("t")?;
    paired.iter().find(|id| tag(id, &salt) == seen).map(|id| (*id, None))
}

pub(crate) enum DiscoveryEvent {
    Seen { instance: String, txt: HashMap<String, String>, addrs: Vec<SocketAddr> },
    Gone { instance: String },
}

pub(crate) struct Discovery {
    daemon: ServiceDaemon,
    registered: Mutex<Option<String>>,
}

impl Discovery {
    /// Empieza a buscar; lo que se encuentre llega a `on_event` desde un hilo propio.
    pub(crate) fn start(on_event: impl Fn(DiscoveryEvent) -> bool + Send + 'static) -> Result<Discovery, LinkError> {
        let unavailable = |_| err("discovery_unavailable");
        let daemon = ServiceDaemon::new().map_err(unavailable)?;
        let events = daemon.browse(SERVICE).map_err(unavailable)?;
        let spawned = std::thread::Builder::new().name("dux-link-mdns".into()).spawn(move || {
            while let Ok(event) = events.recv() {
                let keep = match event {
                    ServiceEvent::ServiceResolved(info) => {
                        let txt: HashMap<String, String> = info.get_properties().iter().take(8).map(|p| (p.key().to_string(), p.val_str().to_string())).collect();
                        let port = info.get_port();
                        let mut addrs: Vec<SocketAddr> = info.get_addresses().iter().take(MAX_ADDRS).map(|ip| SocketAddr::new(ip.to_ip_addr(), port)).collect();
                        addrs.sort_by_key(|a| a.is_ipv6());
                        on_event(DiscoveryEvent::Seen { instance: instance_of(info.get_fullname()), txt, addrs })
                    }
                    ServiceEvent::ServiceRemoved(_, fullname) => on_event(DiscoveryEvent::Gone { instance: instance_of(&fullname) }),
                    ServiceEvent::SearchStopped(_) => false,
                    _ => true,
                };
                if !keep {
                    break;
                }
            }
        });
        spawned.map_err(|_| err("discovery_unavailable"))?;
        Ok(Discovery { daemon, registered: Mutex::new(None) })
    }

    /// Publica `announcement` en `port`, o retira lo publicado con `None`.
    pub(crate) fn announce(&self, announcement: Option<&Announcement>, port: u16) -> Result<(), LinkError> {
        let mut registered = self.registered.lock().unwrap_or_else(|e| e.into_inner());
        let Some(announcement) = announcement else {
            if let Some(fullname) = registered.take() {
                let _ = self.daemon.unregister(&fullname);
            }
            return Ok(());
        };
        let host = format!("{}.local.", announcement.instance);
        let info = ServiceInfo::new(SERVICE, &announcement.instance, &host, "", port, &announcement.txt[..]).map_err(|_| err("discovery_unavailable"))?.enable_addr_auto();
        let fullname = info.get_fullname().to_string();
        self.daemon.register(info).map_err(|_| err("discovery_unavailable"))?;
        *registered = Some(fullname);
        Ok(())
    }

    pub(crate) fn shutdown(&self) {
        let _ = self.announce(None, 0);
        let _ = self.daemon.shutdown();
    }
}

fn instance_of(fullname: &str) -> String {
    fullname.split('.').next().unwrap_or_default().chars().take(64).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::{FileKeyStore, Identity};

    fn some_id() -> DeviceId {
        let dir = tempfile::tempdir().unwrap();
        Identity::load_or_create(&FileKeyStore::new(dir.path())).unwrap().id()
    }

    fn lookup(announcement: &Announcement) -> impl Fn(&str) -> Option<String> + '_ {
        |key| announcement.txt.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
    }

    #[test]
    fn con_la_visibilidad_apagada_no_se_anuncia_nada() {
        assert_eq!(announcement(Visibility::Off, &some_id(), "PC", &[1; 16]), None);
    }

    #[test]
    fn para_todos_se_anuncian_solo_id_nombre_y_version() {
        let id = some_id();
        let ann = announcement(Visibility::Everyone, &id, "  Mi PC\n", &[1; 16]).unwrap();
        let mut keys: Vec<&str> = ann.txt.iter().map(|(k, _)| k.as_str()).collect();
        keys.sort();
        assert_eq!(keys, ["id", "n", "v"]);
        assert_eq!(recognise(&lookup(&ann), &[]), Some((id, Some("Mi PC".to_string()))));
        assert!(!ann.instance.contains(&id.to_string()[..8]));
    }

    #[test]
    fn solo_para_emparejados_no_viajan_ni_el_id_ni_el_nombre() {
        let (id, stranger) = (some_id(), some_id());
        let ann = announcement(Visibility::PairedOnly, &id, "Mi PC", &[5; 16]).unwrap();
        let text = format!("{ann:?}");
        assert!(!text.contains(&id.to_string()));
        assert!(!text.contains("Mi PC"));
        assert_eq!(recognise(&lookup(&ann), &[stranger, id]), Some((id, None)), "un emparejado lo reconoce");
        assert_eq!(recognise(&lookup(&ann), &[stranger]), None, "un desconocido no");
        let other = announcement(Visibility::PairedOnly, &id, "Mi PC", &[6; 16]).unwrap();
        assert_ne!(ann.txt, other.txt, "la etiqueta cambia con cada arranque");
        assert_ne!(ann.instance, other.instance);
    }

    #[test]
    fn un_anuncio_ajeno_mal_formado_se_ignora() {
        let id = some_id().to_string();
        let cases: Vec<Vec<(&str, &str)>> = vec![
            vec![],
            vec![("id", &id)],
            vec![("v", "2"), ("id", &id)],
            vec![("v", "x"), ("id", &id)],
            vec![("v", "1"), ("id", "no-es-un-id")],
            vec![("v", "1"), ("s", "zz"), ("t", "00")],
            vec![("v", "1"), ("s", "00"), ("t", "00")],
            vec![("v", "1")],
        ];
        for case in cases {
            let get = |key: &str| case.iter().find(|(k, _)| *k == key).map(|(_, v)| v.to_string());
            assert_eq!(recognise(&get, &[]), None, "{case:?}");
        }
        let get = |key: &str| match key {
            "v" => Some("1".to_string()),
            "id" => Some(id.clone()),
            "n" => Some("mal\u{202e}o\u{0}".to_string()),
            _ => None,
        };
        assert_eq!(recognise(&get, &[]).unwrap().1.unwrap(), "malo");
    }
}
