//! Búsqueda por bloques con solapamiento, cancelable y con progreso.
//!
//! El patrón se compila siempre a una expresión regular sobre bytes (crate `regex`, tiempo
//! lineal y sin retroceso, con tope de memoria). Un texto en UTF-8 y los bytes en crudo se
//! buscan directamente sobre el fichero; las demás codificaciones se decodifican bloque a
//! bloque y la posición encontrada se traduce de vuelta a bytes del fichero.
//!
//! Límites conocidos: una coincidencia más larga que el solapamiento puede no encontrarse o
//! encontrarse recortada, y las coincidencias vacías se ignoran.

use std::fmt::Write;
use std::sync::atomic::{AtomicBool, Ordering};

use regex::bytes::{Regex, RegexBuilder};

use crate::encoding::{decode_all, raw_len, unit_at};
use crate::io::Source;
use crate::{Limits, TextEncoding, ViewError};

/// Bytes anteriores al punto de búsqueda que se incluyen como contexto, para que `^` y `\b`
/// no den un falso positivo en el corte del bloque.
const LEAD: u64 = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Forward,
    Backward,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchProgress {
    pub bytes_scanned: u64,
    pub bytes_total: u64,
}

/// Patrón de búsqueda ya validado y compilado.
#[derive(Debug, Clone)]
pub struct Pattern {
    re: Regex,
    /// Alcance mínimo en bytes que debe cubrir el solapamiento para no perder un literal.
    reach: usize,
}

impl Pattern {
    /// Texto literal o, con `regex`, una expresión regular (sintaxis de la crate `regex`; `^` y
    /// `$` casan en cada línea). Sin distinguir mayúsculas se aplica el plegado de Unicode.
    pub fn text(
        pattern: &str,
        regex: bool,
        case_sensitive: bool,
        limits: &Limits,
    ) -> Result<Self, ViewError> {
        check_len(pattern.len(), limits)?;
        let source = if regex {
            pattern.to_owned()
        } else {
            regex::escape(pattern)
        };
        let reach = if regex {
            0
        } else {
            pattern.len().saturating_mul(4)
        };
        Ok(Self {
            re: compile(&source, !case_sensitive, true, limits)?,
            reach,
        })
    }

    /// Secuencia de bytes escrita en hexadecimal: «DE AD BE EF», «deadbeef»…
    pub fn hex(pattern: &str, limits: &Limits) -> Result<Self, ViewError> {
        Self::bytes(&parse_hex(pattern)?, limits)
    }

    /// Secuencia exacta de bytes.
    pub fn bytes(bytes: &[u8], limits: &Limits) -> Result<Self, ViewError> {
        check_len(bytes.len(), limits)?;
        let mut source = String::with_capacity(bytes.len() * 4);
        for b in bytes {
            let _ = write!(source, "\\x{b:02X}");
        }
        Ok(Self {
            re: compile(&source, false, false, limits)?,
            reach: bytes.len(),
        })
    }
}

fn check_len(len: usize, limits: &Limits) -> Result<(), ViewError> {
    match len {
        0 => Err(ViewError::InvalidPattern),
        n if n > limits.max_pattern_len => Err(ViewError::PatternTooLarge),
        _ => Ok(()),
    }
}

fn compile(
    source: &str,
    insensitive: bool,
    unicode: bool,
    limits: &Limits,
) -> Result<Regex, ViewError> {
    RegexBuilder::new(source)
        .case_insensitive(insensitive)
        .unicode(unicode)
        .multi_line(true)
        .crlf(true)
        .size_limit(limits.regex_size_limit)
        .dfa_size_limit(limits.regex_size_limit)
        .nest_limit(64)
        .build()
        .map_err(|e| match e {
            regex::Error::CompiledTooBig(_) => ViewError::PatternTooLarge,
            _ => ViewError::InvalidPattern,
        })
}

/// Convierte «DE AD BE EF» en bytes. Admite espacios entre bytes y mayúsculas o minúsculas.
pub fn parse_hex(pattern: &str) -> Result<Vec<u8>, ViewError> {
    let digits: Vec<u8> = pattern
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if digits.is_empty() || !digits.len().is_multiple_of(2) {
        return Err(ViewError::InvalidPattern);
    }
    let nibble = |d: u8| {
        char::from(d)
            .to_digit(16)
            .map(|v| v as u8)
            .ok_or(ViewError::InvalidPattern)
    };
    digits
        .as_chunks::<2>()
        .0
        .iter()
        .map(|p| Ok(nibble(p[0])? << 4 | nibble(p[1])?))
        .collect()
}

/// Primera coincidencia no vacía que empieza en `[from, stop)`, o la última si `want_last`.
fn pick(
    re: &Regex,
    hay: &[u8],
    from: usize,
    stop: usize,
    want_last: bool,
) -> Option<(usize, usize)> {
    let mut at = from;
    let mut found = None;
    while at <= hay.len() {
        let Some(m) = re.find_at(hay, at) else { break };
        if m.start() >= stop {
            break;
        }
        if m.is_empty() {
            at = m.end() + 1;
            continue;
        }
        found = Some((m.start(), m.end()));
        if !want_last {
            break;
        }
        at = m.end();
    }
    found
}

/// Busca en un bloque `raw` una coincidencia que empiece en `[lead, stop)`. Devuelve su
/// comienzo y su final como posiciones dentro de `raw`.
fn scan(
    re: &Regex,
    decode: Option<TextEncoding>,
    raw: &[u8],
    lead: usize,
    stop: usize,
    want_last: bool,
) -> Option<(usize, usize)> {
    let stop = stop.min(raw.len());
    let Some(encoding) = decode else {
        return pick(re, raw, lead, stop, want_last);
    };
    let split_pair =
        matches!(unit_at(raw, stop, encoding), Some(0xDC00..=0xDFFF)) && encoding.wide().is_some();
    let stop = if split_pair { stop + 2 } else { stop };
    let mut hay = decode_all(encoding, &raw[..lead]);
    let lead_len = hay.len();
    hay.push_str(&decode_all(encoding, &raw[lead..stop]));
    let stop_len = hay.len();
    hay.push_str(&decode_all(encoding, &raw[stop..]));
    let hay = hay.as_bytes();
    let (a, b) = pick(re, hay, lead_len, stop_len, want_last)?;
    let start = lead + raw_len(encoding, &hay[lead_len..a]);
    Some((start, start + raw_len(encoding, &hay[a..b])))
}

/// Recorre el fichero por bloques desde `from`. `base` es el primer byte que cuenta (tras el
/// BOM) y `decode` la codificación a la que hay que pasar cada bloque antes de buscar, o `None`
/// para buscar sobre los bytes tal cual. Devuelve desplazamiento y longitud en bytes.
#[allow(clippy::too_many_arguments)]
pub(crate) fn find(
    src: &Source,
    pattern: &Pattern,
    decode: Option<TextEncoding>,
    base: u64,
    from: u64,
    direction: Direction,
    limits: &Limits,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(&SearchProgress),
) -> Result<Option<(u64, u64)>, ViewError> {
    let unit = decode.map_or(1, TextEncoding::unit) as u64;
    let align = |n: u64| n - n % unit;
    let block = limits.block() as u64;
    let overlap = (limits.overlap().max(pattern.reach) as u64 + 1) & !1;
    let total = src.len()?;
    let hit = |at: u64, (s, e): (usize, usize)| Some((at + s as u64, (e - s) as u64));
    match direction {
        Direction::Forward => {
            let start = align(from.max(base));
            let mut pos = start;
            while pos < total {
                if cancel.load(Ordering::Relaxed) {
                    return Err(ViewError::Cancelled);
                }
                let lead = align((pos - base).min(LEAD));
                let want = (lead + block + overlap) as usize;
                let raw = src.read_vec(pos - lead, want)?;
                let lead = lead as usize;
                if raw.len() <= lead {
                    break;
                }
                let at_eof = raw.len() < want;
                let stop = if at_eof {
                    raw.len()
                } else {
                    lead + block as usize
                };
                if let Some(found) = scan(&pattern.re, decode, &raw, lead, stop, false) {
                    return Ok(hit(pos - lead as u64, found));
                }
                if at_eof {
                    break;
                }
                pos += block;
                progress(&SearchProgress {
                    bytes_scanned: pos - start,
                    bytes_total: total - start,
                });
            }
        }
        Direction::Backward => {
            let top = align(from.min(total)).max(base);
            let mut end = top;
            while end > base {
                if cancel.load(Ordering::Relaxed) {
                    return Err(ViewError::Cancelled);
                }
                let start = end.saturating_sub(block).max(base);
                let lead = align((start - base).min(LEAD));
                let raw = src.read_vec(start - lead, (lead + (end - start) + overlap) as usize)?;
                let lead = lead as usize;
                let stop = lead + (end - start) as usize;
                if raw.len() > lead
                    && let Some(found) = scan(&pattern.re, decode, &raw, lead, stop, true)
                {
                    return Ok(hit(start - lead as u64, found));
                }
                end = start;
                progress(&SearchProgress {
                    bytes_scanned: top - end,
                    bytes_total: top - base,
                });
            }
        }
    }
    Ok(None)
}
