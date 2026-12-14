//! Arrastrar ficheros del disco fuera de la ventana: GTK en Linux y el arrastre del Explorador
//! (`SHDoDragDrop`) en Windows. Los dos se llaman desde el hilo principal de la interfaz.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;

#[cfg(test)]
mod tests;

#[cfg(target_os = "linux")]
pub use linux::{file_uris, start};
#[cfg(windows)]
pub use windows::start;

/// Lo que hizo con los ficheros la aplicación donde se soltaron.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Copy,
    Move,
    Link,
    /// Se canceló, o el destino no aceptó los ficheros.
    None,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Outcome::Copy => "copy",
            Outcome::Move => "move",
            Outcome::Link => "link",
            Outcome::None => "none",
        }
    }
}
