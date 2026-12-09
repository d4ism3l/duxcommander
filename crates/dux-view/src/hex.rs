//! Volcado hexadecimal paginado.

use std::fmt::Write;
use std::path::Path;
use std::sync::atomic::AtomicBool;

use crate::io::Source;
use crate::search::{self, Direction, Pattern, SearchProgress};
use crate::{Limits, ViewError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HexRow {
    pub offset: u64,
    pub bytes: Vec<u8>,
    /// Los bytes en hexadecimal en mayúsculas separados por espacios.
    pub hex: String,
    /// Un carácter por byte: el ASCII imprimible tal cual y el resto como «.».
    pub ascii: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HexMatch {
    pub offset: u64,
    pub len: u64,
}

pub struct HexDoc {
    src: Source,
    limits: Limits,
}

impl HexDoc {
    pub fn open(path: &Path, limits: Limits) -> Result<Self, ViewError> {
        Ok(Self {
            src: Source::open(path)?,
            limits,
        })
    }

    /// Tamaño actual del fichero en bytes.
    pub fn size(&self) -> Result<u64, ViewError> {
        self.src.len()
    }

    /// Filas de `Limits::hex_row_width` bytes desde `offset`; `len` se recorta a
    /// `Limits::max_hex_len`. Devuelve menos filas, o ninguna, si el fichero acaba antes.
    pub fn read_hex(&self, offset: u64, len: usize) -> Result<Vec<HexRow>, ViewError> {
        let data = self.src.read_vec(offset, len.min(self.limits.hex_len()))?;
        let width = self.limits.hex_width();
        let mut rows = Vec::with_capacity(data.len().div_ceil(width));
        for (i, chunk) in data.chunks(width).enumerate() {
            let mut hex = String::with_capacity(chunk.len() * 3);
            for (k, b) in chunk.iter().enumerate() {
                if k > 0 {
                    hex.push(' ');
                }
                let _ = write!(hex, "{b:02X}");
            }
            let ascii = chunk
                .iter()
                .map(|&b| {
                    if (0x20..0x7F).contains(&b) {
                        char::from(b)
                    } else {
                        '.'
                    }
                })
                .collect();
            rows.push(HexRow {
                offset: offset + (i * width) as u64,
                bytes: chunk.to_vec(),
                hex,
                ascii,
            });
        }
        Ok(rows)
    }

    /// Busca una secuencia de bytes (`Pattern::hex`, `Pattern::bytes`) o un texto
    /// (`Pattern::text`, comparado con los bytes del fichero como UTF-8). Hacia delante, la
    /// primera coincidencia que empieza en `from` o después; hacia atrás, la última que empieza
    /// antes de `from`.
    pub fn search(
        &self,
        pattern: &Pattern,
        from: u64,
        direction: Direction,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(&SearchProgress),
    ) -> Result<Option<HexMatch>, ViewError> {
        let found = search::find(
            &self.src,
            pattern,
            None,
            0,
            from,
            direction,
            &self.limits,
            cancel,
            progress,
        )?;
        Ok(found.map(|(offset, len)| HexMatch { offset, len }))
    }
}
