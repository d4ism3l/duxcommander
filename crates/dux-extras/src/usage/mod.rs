//! Uso de disco: tamaño recursivo de carpetas, caché, mapa de árbol y espacio del volumen.
//!
//! * `scan`: recorre un árbol en paralelo sin seguir enlaces, cancelable y con progreso.
//! * `cache`: tamaños ya calculados, invalidables por ruta.
//! * `treemap`: rectángulos «squarified» para dibujar el árbol de tamaños.
//! * `volume`: espacio total y libre del volumen de una ruta.

mod cache;
mod scan;
mod treemap;
mod volume;

#[cfg(test)]
mod tests;

pub use cache::UsageCache;
pub use scan::{Progress, ScanEvent, ScanOptions, SizeNode, Sizes, scan};
pub use treemap::{Cell, CellKind, Rect, TreemapOptions, squarify, treemap};
pub use volume::{VolumeSpace, volume_space};
