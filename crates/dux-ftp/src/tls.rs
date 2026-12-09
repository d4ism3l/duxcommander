//! Verificación del certificado del servidor: raíces del sistema, o una huella fijada en el
//! perfil. Un certificado que no valida nunca se acepta en silencio.

use std::sync::{Arc, Mutex};

use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme};
use sha2::{Digest, Sha256};

use crate::error::FtpError;

/// Huella SHA-256 de un certificado en DER, en hexadecimal en minúsculas.
pub fn certificate_fingerprint(der: &[u8]) -> String {
    Sha256::digest(der).iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Rejection {
    Untrusted(String),
    PinMismatch(String),
}

/// Último certificado rechazado, para convertir el fallo genérico del saludo TLS en un error
/// con la huella.
#[derive(Debug, Default)]
pub(crate) struct Verdict(Mutex<Option<Rejection>>);

impl Verdict {
    pub(crate) fn take(&self) -> Option<Rejection> {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).take()
    }

    fn set(&self, rejection: Rejection) {
        *self.0.lock().unwrap_or_else(|p| p.into_inner()) = Some(rejection);
    }
}

#[derive(Debug)]
struct PinningVerifier {
    inner: Arc<WebPkiServerVerifier>,
    provider: Arc<CryptoProvider>,
    pin: Option<String>,
    verdict: Arc<Verdict>,
}

impl ServerCertVerifier for PinningVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let fingerprint = certificate_fingerprint(end_entity.as_ref());
        if let Some(pin) = &self.pin {
            if *pin == fingerprint {
                return Ok(ServerCertVerified::assertion());
            }
            self.verdict.set(Rejection::PinMismatch(fingerprint));
            return Err(rustls::Error::General("pin_mismatch".into()));
        }
        self.inner.verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now).inspect_err(|_| {
            self.verdict.set(Rejection::Untrusted(fingerprint));
        })
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

/// Proveedor criptográfico `ring`: se compila en Linux y Windows sin CMake ni NASM, a
/// diferencia de `aws-lc-rs`. `rustls` lo marca como obsoleto desde 0.23.48 solo porque no
/// ofrece intercambio de claves poscuántico; se pide de forma explícita para no depender del
/// proveedor global del proceso.
#[allow(deprecated)]
fn ring_provider() -> CryptoProvider {
    rustls::crypto::ring::default_provider()
}

/// Configuración TLS de un perfil, compartida por el canal de control y los de datos (lo que
/// además permite al servidor exigir que los de datos reanuden la sesión del de control).
pub(crate) struct TlsContext {
    pub(crate) config: Arc<ClientConfig>,
    pub(crate) verdict: Arc<Verdict>,
}

impl TlsContext {
    /// Con `pin`, solo se acepta el certificado con esa huella (aunque esté caducado, sea
    /// autofirmado o no corresponda al nombre): es lo que el usuario decidió confiar. Sin `pin`,
    /// validación completa contra las raíces del sistema (o las de Mozilla si el sistema no da
    /// ninguna) más las raíces extra indicadas.
    pub(crate) fn build(pin: Option<String>, extra_roots: &[Vec<u8>]) -> Result<Self, FtpError> {
        let provider = Arc::new(ring_provider());
        let mut roots = RootCertStore::empty();
        roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
        if roots.is_empty() {
            roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        }
        for der in extra_roots {
            roots.add(CertificateDer::from(der.clone())).map_err(|_| FtpError::InvalidProfile("extra_root"))?;
        }
        let inner = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), Arc::clone(&provider))
            .build()
            .map_err(|_| FtpError::TlsFailed)?;
        let verdict = Arc::new(Verdict::default());
        let verifier = PinningVerifier { inner, provider: Arc::clone(&provider), pin, verdict: Arc::clone(&verdict) };
        let config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|_| FtpError::TlsFailed)?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(verifier))
            .with_no_client_auth();
        Ok(TlsContext { config: Arc::new(config), verdict })
    }
}
