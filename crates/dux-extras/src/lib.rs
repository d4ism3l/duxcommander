//! Funciones que dan versatilidad al gestor más allá de copiar y mover: bandeja temporal,
//! etiquetas, organizador por reglas, uso de disco con mapa de árbol, recientes y estado de Git.
//!
//! Todo es lógica pura: sin interfaz y sin estado global. Los almacenes (`Shelf`, `TagStore`,
//! `Recents`, `RuleSet`) viven en memoria y se guardan en el fichero que diga la aplicación, con
//! escritura atómica; al cargar, el contenido del fichero se trata como dato no confiable.
//!
//! Varias ideas vienen de rustyfiles (MIT); lo adaptado está anotado en `NOTICE.md`.

mod error;
mod store;

pub mod git;
pub mod media;
pub mod organize;
pub mod props;
pub mod recent;
pub mod shelf;
pub mod tags;
pub mod usage;

pub use error::ExtrasError;
pub use store::LoadOutcome;
