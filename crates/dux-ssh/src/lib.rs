//! Conexiones SSH para DuxCommander: catálogo de conexiones sin secretos, almacén de secretos,
//! `known_hosts`, cliente con verificación obligatoria de la clave del servidor, panel remoto por
//! SFTP (`SftpVfs` implementa `dux_vfs::Vfs`), transferencias reanudables, terminal remota y
//! gestión de claves.
//!
//! El motor es Rust puro (`russh`, `russh-sftp`, `russh-config`). La API pública es síncrona y
//! bloqueante: cada `Session` lleva su propio runtime de tokio, que nunca se expone. Toda espera
//! tiene tiempo máximo y las operaciones largas aceptan un `&AtomicBool` de cancelación.
//!
//! Reglas de seguridad: la clave del servidor se comprueba contra `known_hosts` antes de
//! autenticar y un cambio de clave bloquea siempre la conexión; los secretos viajan en
//! `secrets::Secret`, que se borra al soltarse y no se puede imprimir; los errores salen como
//! códigos estables y nunca contienen secretos.

pub mod catalog;
pub mod client;
pub mod keys;
pub mod known_hosts;
pub mod secrets;
pub mod sftp;
pub mod terminal;
pub mod transfer;

mod error;
mod fsutil;
mod runtime;

pub use error::SshError;
