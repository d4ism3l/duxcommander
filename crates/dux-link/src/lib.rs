//! DuxLink: envío y recepción cifrada de ficheros entre equipos, en la red local y, cuando dos
//! equipos no se alcanzan directamente, a través de una pasarela propia que solo reenvía
//! paquetes cifrados de extremo a extremo. Módulo opcional: no hace nada hasta que la aplicación
//! llama a [`DuxLink::start`].
//!
//! Transporte: `iroh` (QUIC con TLS 1.3 entre los dos equipos, autenticados por su clave
//! pública) configurado sin ningún servicio de terceros: sin relays públicos, sin búsqueda de
//! direcciones por DNS/pkarr y sin resolutores DNS de reserva. Solo se usan las pasarelas que
//! el usuario configure ([`Gateway`]). La evidencia de esa decisión está en `POC.md`.
//!
//! Seguridad: el id de un equipo es su clave pública y la demuestra en cada conexión. Un equipo
//! pasa a ser de confianza solo por emparejamiento: los dos usuarios confirman el mismo código
//! de seis dígitos, ligado a la sesión ([`pairing`]). Por defecto solo se atienden ofertas de
//! equipos emparejados, toda oferta necesita un sí explícito, y lo recibido se valida
//! ([`proto::safe_parts`]), se verifica con BLAKE3 y se escribe en un temporal dentro de la
//! bandeja de entrada antes de tomar su nombre final, sin sobrescribir nada.
//!
//! La aplicación tiene un [`DuxLink`] (con su propio hilo de ejecución) y se entera de todo por
//! un [`Listener`], llamado desde hilos de esta crate. La API es síncrona y de datos planos.

pub mod discovery;
mod error;
pub mod gateway;
pub mod identity;
pub mod invite;
pub mod pairing;
pub mod proto;
mod service;
mod transfer;
pub mod trust;

pub use discovery::{EVERYONE_WINDOW, SERVICE, Visibility};
pub use error::LinkError;
pub use gateway::{Gateway, GatewayStatus, Route, certificate_pin, normalize_gateway_url};
pub use identity::{DeviceId, FileKeyStore, Identity, KeyStore, fingerprint_of};
pub use invite::Invite;
pub use pairing::{PairingRequest, codes_match};
pub use proto::{ALPN, EXPORTER_LABEL, PART_SUFFIX};
pub use service::{BindMode, Config, ConflictPolicy, DuxLink, Listener, MAX_PENDING_OFFERS, Offer, Peer, Progress, TransferResult, TransferStatus};
pub use transfer::{STAGING_PREFIX, purge_partials};
pub use trust::{PairedDevice, TrustStore};
