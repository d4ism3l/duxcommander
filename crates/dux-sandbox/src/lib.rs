//! Proceso auxiliar que lee los comprimidos. Todo lo que viene de dentro de un comprimido es
//! entrada no confiable y lo interpretan decodificadores complejos; si uno de ellos falla
//! (pánico, que en release aborta, o un error de memoria) cae este proceso y no la aplicación.
//!
//! Cada operación lanza un proceso nuevo: la aplicación vuelve a ejecutarse a sí misma con
//! [`FLAG`], le escribe la petición en una línea JSON por la entrada estándar y lee por la
//! salida estándar el progreso y el resultado, también en JSON. Una línea `cancel` (o cerrar la
//! entrada) pide parar. Antes de leer nada el proceso se encierra: en Linux
//! con landlock y seccomp; limita además la memoria, los ficheros abiertos, la CPU al listar y
//! los volcados. En Windows y macOS solo queda la separación en otro proceso.
//!
//! Sin programa configurado ([`use_program`]) las peticiones se atienden en el mismo proceso,
//! como en las pruebas, salvo que se haya pedido lo contrario con [`require_isolation`].

mod client;
mod confine;
mod limits;
mod protocol;
mod worker;

pub use client::{call, call_code, call_code_with, call_with, require_isolation, use_program};
pub use protocol::{ImagePurpose, ImageReply, Listing, Reply, Request};
pub use worker::{handle, serve};

/// Primer argumento con el que la aplicación arranca como proceso auxiliar.
pub const FLAG: &str = "--dux-sandbox";
