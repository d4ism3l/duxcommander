//! Panel remoto por FTP y FTPS: perfiles de conexión sin secretos, un proveedor `dux_vfs::Vfs`
//! y transferencias de ficheros y árboles con progreso, cancelación y reanudación.
//!
//! Seguridad por defecto: se exige TLS (conectar en claro pide `allow_plaintext` en el perfil),
//! un certificado que no valida es un error con su huella y nunca se acepta en silencio, la
//! dirección que el servidor devuelve en PASV se ignora en favor de la del canal de control, y
//! ningún nombre, ruta ni credencial con `\r` o `\n` llega al canal de control.

mod encoding;
mod error;
mod listing;
mod profile;
mod remote;
mod secret;
mod session;
mod time;
mod tls;
mod transfer;
mod vfs;

#[cfg(test)]
mod testserver;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_tls;
#[cfg(test)]
mod tests_transfer;

pub use encoding::NameEncoding;
pub use error::FtpError;
pub use profile::{DataMode, Profile, ProfileStore, TlsMode, normalize_fingerprint};
pub use secret::{PasswordSource, Secret};
pub use session::FtpOptions;
pub use tls::certificate_fingerprint;
pub use transfer::{
    ConflictPolicy, TransferFailure, TransferOptions, TransferProgress, TransferSummary, TransferTotals, count_download, count_upload,
    download, upload,
};
pub use vfs::{FtpVfs, ServerFeatures};
