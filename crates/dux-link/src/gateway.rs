//! Pasarela propia: uno o varios `iroh-relay` autoalojados por los que dos equipos que no se
//! alcanzan directamente se reenvían paquetes. La pasarela solo ve paquetes QUIC cifrados de
//! extremo a extremo entre los dos equipos: no termina la sesión TLS de DuxLink y no puede leer
//! ni alterar el contenido. La conexión del equipo con la pasarela es un TLS corriente aparte,
//! y es ese el que aquí se puede fijar (pinning) a un certificado concreto.

use std::collections::HashMap;
use std::sync::Arc;

use iroh::tls::CaTlsConfig;
use iroh::{RelayConfig, RelayMap, RelayMode, RelayUrl};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, WebPkiSupportedAlgorithms};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use sha2::{Digest, Sha256};

use crate::error::{LinkError, err};

pub const MAX_GATEWAYS: usize = 4;
const MAX_URL_BYTES: usize = 300;

/// Una pasarela configurada por el usuario.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gateway {
    /// `https://host[:puerto]`, ya normalizada con [`normalize_gateway_url`].
    pub url: String,
    /// SHA-256 del certificado (DER) que debe presentar la pasarela. Con huella fijada no se
    /// consulta ninguna autoridad de certificación: vale un certificado autofirmado y no vale
    /// ningún otro, lo firme quien lo firme. Sin huella se exige un certificado válido de una
    /// autoridad pública.
    pub pin_sha256: Option<[u8; 32]>,
    /// Credencial que la pasarela exige a sus clientes, si la tiene configurada.
    pub auth_token: Option<String>,
}

impl Gateway {
    pub fn new(url: &str) -> Result<Gateway, LinkError> {
        Ok(Gateway { url: normalize_gateway_url(url)?, pin_sha256: None, auth_token: None })
    }

    pub fn with_pin(mut self, pin_sha256: [u8; 32]) -> Gateway {
        self.pin_sha256 = Some(pin_sha256);
        self
    }

    fn host(&self) -> &str {
        let rest = self.url.strip_prefix("https://").unwrap_or(&self.url);
        rest.rsplit_once(':').map_or(rest, |(host, _)| host)
    }
}

/// Huella con la que se fija un certificado: SHA-256 de su codificación DER.
pub fn certificate_pin(certificate_der: &[u8]) -> [u8; 32] {
    Sha256::digest(certificate_der).into()
}

/// Por dónde van ahora mismo los datos de una transferencia.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// De equipo a equipo, sin intermediario.
    Direct,
    /// Reenviados por una pasarela (que no puede leerlos).
    Relay,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GatewayStatus {
    pub url: String,
    pub connected: bool,
}

/// Valida y normaliza la URL de una pasarela: solo `https://`, un nombre de equipo o una IPv4,
/// puerto opcional, y nada más (sin usuario, ruta, consulta ni fragmento). El resultado es
/// `https://host` o `https://host:puerto`, en minúsculas.
pub fn normalize_gateway_url(url: &str) -> Result<String, LinkError> {
    let bad = err("invalid_gateway");
    if url.len() > MAX_URL_BYTES || !url.is_ascii() {
        return Err(bad);
    }
    let rest = url.strip_prefix("https://").ok_or(bad)?;
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    let (host, port) = match rest.rsplit_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (rest, None),
    };
    let label_ok = |label: &str| !label.is_empty() && label.len() <= 63 && !label.starts_with('-') && !label.ends_with('-') && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    if host.is_empty() || host.len() > 253 || !host.split('.').all(label_ok) {
        return Err(bad);
    }
    let host = host.to_ascii_lowercase();
    match port {
        None => Ok(format!("https://{host}")),
        Some(port) => {
            let digits = !port.is_empty() && port.len() <= 5 && !port.starts_with('0') && port.bytes().all(|b| b.is_ascii_digit());
            let port: u16 = if digits { port.parse().map_err(|_| bad)? } else { return Err(bad) };
            Ok(if port == 443 { format!("https://{host}") } else { format!("https://{host}:{port}") })
        }
    }
}

pub(crate) fn relay_url(url: &str) -> Result<RelayUrl, LinkError> {
    normalize_gateway_url(url)?.parse().map_err(|_| err("invalid_gateway"))
}

/// El modo de relay del endpoint: desactivado sin pasarelas, y con ellas solo las nuestras.
/// Nunca los relays públicos de terceros.
pub(crate) fn relay_mode(gateways: &[Gateway]) -> Result<RelayMode, LinkError> {
    if gateways.is_empty() {
        return Ok(RelayMode::Disabled);
    }
    if gateways.len() > MAX_GATEWAYS {
        return Err(err("invalid_gateway"));
    }
    let map = RelayMap::empty();
    for gateway in gateways {
        let url = relay_url(&gateway.url)?;
        let mut config = RelayConfig::new(url.clone(), None);
        if let Some(token) = &gateway.auth_token {
            config = config.with_auth_token(token.clone());
        }
        map.insert(url, Arc::new(config));
    }
    Ok(RelayMode::Custom(map))
}

/// Verificación TLS de las pasarelas: las que tienen huella fijada solo pasan con ese
/// certificado exacto; las demás, con las raíces públicas incluidas en el binario.
pub(crate) fn tls_config(gateways: &[Gateway]) -> CaTlsConfig {
    let pins: HashMap<String, [u8; 32]> = gateways.iter().filter_map(|g| Some((g.host().to_string(), g.pin_sha256?))).collect();
    if pins.is_empty() {
        return CaTlsConfig::embedded();
    }
    CaTlsConfig::custom_server_cert_verifier(Arc::new(move |provider: Arc<CryptoProvider>| {
        let public = CaTlsConfig::embedded().server_cert_verifier(provider.clone())?;
        let verifier: Arc<dyn ServerCertVerifier> = Arc::new(PinVerifier { pins: pins.clone(), public, algorithms: provider.signature_verification_algorithms });
        Ok(verifier)
    }))
}

#[derive(Debug)]
struct PinVerifier {
    pins: HashMap<String, [u8; 32]>,
    public: Arc<dyn ServerCertVerifier>,
    algorithms: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for PinVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let host = match server_name {
            ServerName::DnsName(name) => name.as_ref().to_ascii_lowercase(),
            ServerName::IpAddress(ip) => std::net::IpAddr::from(*ip).to_string(),
            _ => return Err(rustls::Error::General("unsupported server name".into())),
        };
        match self.pins.get(&host) {
            Some(pin) if certificate_pin(end_entity.as_ref()) == *pin => Ok(ServerCertVerified::assertion()),
            Some(_) => Err(rustls::Error::General("gateway certificate does not match its pin".into())),
            None => self.public.verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now),
        }
    }

    fn verify_tls12_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.algorithms)
    }

    fn verify_tls13_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn una_url_de_pasarela_se_normaliza() {
        assert_eq!(normalize_gateway_url("https://GW.Example.org/").unwrap(), "https://gw.example.org");
        assert_eq!(normalize_gateway_url("https://gw.example.org:443").unwrap(), "https://gw.example.org");
        assert_eq!(normalize_gateway_url("https://gw.example.org:8443").unwrap(), "https://gw.example.org:8443");
        assert_eq!(normalize_gateway_url("https://127.0.0.1:3340").unwrap(), "https://127.0.0.1:3340");
    }

    #[test]
    fn una_url_de_pasarela_rara_se_rechaza() {
        let bad = [
            "", "gw.example.org", "http://gw.example.org", "https://", "https://gw.example.org/ruta", "https://gw.example.org?x=1", "https://gw.example.org#f", "https://usuario@gw.example.org",
            "https://gw.example.org:0", "https://gw.example.org:99999", "https://gw.example.org:", "https://gw.example.org:08", "https://gw..example.org", "https://-gw.example.org", "https://gw.example.org//",
            "https://[::1]:443", "https://gw.exämple.org", "https://gw example.org", "HTTPS://gw.example.org",
        ];
        for url in bad {
            assert_eq!(normalize_gateway_url(url).unwrap_err().code, "invalid_gateway", "{url:?}");
        }
        assert!(normalize_gateway_url(&format!("https://{}.org", "a".repeat(400))).is_err());
    }

    #[test]
    fn sin_pasarelas_el_relay_queda_desactivado_y_con_ellas_solo_estan_las_nuestras() {
        assert_eq!(relay_mode(&[]).unwrap(), RelayMode::Disabled);
        let own = [Gateway::new("https://gw.example.org").unwrap(), Gateway::new("https://gw2.example.org:8443").unwrap()];
        let urls: Vec<RelayUrl> = relay_mode(&own).unwrap().relay_map().urls();
        let mut hosts: Vec<String> = urls.iter().map(|u| u.host_str().unwrap_or_default().to_string()).collect();
        hosts.sort();
        assert_eq!(hosts, ["gw.example.org", "gw2.example.org"]);
        let many: Vec<Gateway> = (0..=MAX_GATEWAYS).map(|i| Gateway::new(&format!("https://gw{i}.example.org")).unwrap()).collect();
        assert!(relay_mode(&many).is_err());
    }

    #[test]
    fn la_huella_de_un_certificado_es_su_sha256() {
        assert_eq!(crate::identity::to_hex(&certificate_pin(b"abc")), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }
}
