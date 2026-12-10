//! Tipos y reglas compartidas de DuxCommander: entradas de directorio, orden, categorías y comentarios (`descript.ion`).

pub mod category;
pub mod descript;
pub mod entry;
pub mod glob;
pub mod names;
pub mod sort;

pub use category::{Category, category_for_ext};
pub use entry::{Entry, EntryKind};
pub use sort::{SortKey, SortSpec, sort_entries};
