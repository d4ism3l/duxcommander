//! Proceso auxiliar que lee los comprimidos. Todo lo que viene de dentro de un comprimido es
//! entrada no confiable y lo interpretan decodificadores complejos; si uno de ellos falla
//! (pánico, que en release aborta, o un error de memoria) cae este proceso y no la aplicación.
//!
//! Cada operación lanza un proceso nuevo: la aplicación vuelve a ejecutarse a sí misma con
//! [`FLAG`], le escribe la petición en una línea JSON por la entrada estándar y lee por la
//! salida estándar el progreso y el resultado, también en JSON. Una línea `cancel` (o cerrar la
//! entrada) pide parar. El endurecimiento por sistema operativo (seccomp, landlock, token
//! restringido) queda para más adelante; aquí solo se limitan la memoria y los volcados.
//!
//! Sin programa configurado ([`use_program`]) las peticiones se atienden en el mismo proceso,
//! como en las pruebas.

mod client;
mod limits;
mod protocol;
mod worker;

pub use client::{call, call_with, use_program};
pub use protocol::{Listing, Reply, Request};
pub use worker::{handle, serve};

/// Primer argumento con el que la aplicación arranca como proceso auxiliar.
pub const FLAG: &str = "--dux-sandbox";
