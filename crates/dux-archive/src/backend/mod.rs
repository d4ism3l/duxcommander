//! Lectura de los formatos. Los dos motores (rarchive para ZIP, 7z y RAR; `tar` para TAR)
//! recorren el comprimido en orden y entregan los datos a un [`Visitor`], que es quien
//! decide qué hacer con cada entrada.

pub(crate) mod rarc;
pub(crate) mod tarc;

use crate::ArchiveError;

pub(crate) enum Want {
    Data,
    Skip,
    /// Ya no hace falta nada más: el recorrido termina sin error.
    Stop,
}

/// Las entradas se identifican por su posición en el comprimido, la misma que guarda el índice.
pub(crate) trait Visitor {
    fn begin(&mut self, position: usize) -> Result<Want, ArchiveError>;
    fn data(&mut self, bytes: &[u8]) -> Result<(), ArchiveError>;
    /// Solo se llama para las entradas cuyo `begin` pidió datos, cuando llegaron enteros y,
    /// si el formato lleva suma de comprobación, esta coincide.
    fn end(&mut self, position: usize) -> Result<(), ArchiveError>;
}
