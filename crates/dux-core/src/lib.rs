//! Tipos y reglas compartidas de DuxCommander: entradas de directorio, orden y categorías.

pub mod category;
pub mod entry;
pub mod glob;
pub mod names;
pub mod sort;

pub use category::{Category, category_for_ext};
pub use entry::{Entry, EntryKind};
pub use sort::{SortKey, SortSpec, sort_entries};
