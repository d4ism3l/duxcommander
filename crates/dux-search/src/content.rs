//! Búsqueda de texto dentro de un fichero, por bloques y línea a línea.
//!
//! El fichero nunca se carga entero: se lee en bloques de [`BLOCK`] bytes y solo se guarda la
//! línea en curso, que se corta al llegar a [`MAX_LINE`]; la memoria queda acotada aunque el
//! fichero sea enorme o no tenga saltos de línea. Codificaciones: UTF-16 LE/BE si hay marca
//! (BOM); si no, cada línea se lee como UTF-8 y, si no lo es, como Latin-1.

use std::borrow::Cow;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use regex::Regex;

use crate::pattern::build_regex;
use crate::{ContentQuery, MAX_EXCERPT_CHARS, SearchError};

pub(crate) const BLOCK: usize = 64 * 1024;
pub(crate) const MAX_LINE: usize = 256 * 1024;
const BINARY_PROBE: usize = 8 * 1024;
const EXCERPT_LEAD: usize = 40;

pub(crate) struct ContentMatcher {
    regex: Regex,
    whole_word: bool,
    pub invert: bool,
    pub skip_binary: bool,
    pub max_file_size: Option<u64>,
}

pub(crate) enum Outcome {
    Hit(u64, String),
    NoHit,
    /// Binario saltado o lectura interrumpida: no se sabe si contiene el texto.
    Skipped,
}

/// Memoria de trabajo de un hilo, reutilizada de un fichero al siguiente.
pub(crate) struct Scratch {
    block: Vec<u8>,
    line: Vec<u8>,
    units: Vec<u16>,
}

impl Scratch {
    pub fn new() -> Self {
        Self { block: vec![0; BLOCK], line: Vec::new(), units: Vec::new() }
    }
}

impl ContentMatcher {
    pub fn new(query: &ContentQuery) -> Result<Self, SearchError> {
        Ok(Self {
            regex: build_regex(&query.text, !query.regex, query.case_sensitive)?,
            whole_word: query.whole_word,
            invert: query.invert,
            skip_binary: query.skip_binary,
            max_file_size: query.max_file_size,
        })
    }

    fn find(&self, text: &str) -> Option<usize> {
        if !self.whole_word {
            return self.regex.find(text).map(|m| m.start());
        }
        self.regex
            .find_iter(text)
            .find(|m| {
                let before = text[..m.start()].chars().next_back();
                let after = text[m.end()..].chars().next();
                !before.is_some_and(is_word) && !after.is_some_and(is_word)
            })
            .map(|m| m.start())
    }

    fn test_text(&self, text: &str) -> Option<String> {
        self.find(text).map(|at| excerpt(text, at))
    }

    fn test_bytes(&self, bytes: &[u8]) -> Option<String> {
        let text: Cow<'_, str> = match std::str::from_utf8(bytes) {
            Ok(text) => Cow::Borrowed(text),
            Err(_) => Cow::Owned(bytes.iter().map(|&b| char::from(b)).collect()),
        };
        self.test_text(&text)
    }

    fn test_units(&self, units: &[u16]) -> Option<String> {
        self.test_text(&String::from_utf16_lossy(units))
    }
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Texto de la línea para mostrar: sin caracteres de control y, si es larga, la ventana de
/// [`MAX_EXCERPT_CHARS`] caracteres que contiene la coincidencia.
fn excerpt(text: &str, at: usize) -> String {
    let clean = text.trim_end_matches(['\r', '\n']);
    let at = at.min(clean.len());
    let total = clean.chars().count();
    let byte_of = |index: usize| clean.char_indices().nth(index).map_or(clean.len(), |(i, _)| i);
    let (window, cut_start, cut_end) = if total <= MAX_EXCERPT_CHARS {
        (clean, false, false)
    } else {
        let hit = clean[..at].chars().count();
        let first = hit.saturating_sub(EXCERPT_LEAD).min(total - MAX_EXCERPT_CHARS);
        (&clean[byte_of(first)..byte_of(first + MAX_EXCERPT_CHARS)], first > 0, first + MAX_EXCERPT_CHARS < total)
    };
    let shown: String = window.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let mut out = String::with_capacity(shown.len() + 8);
    if cut_start {
        out.push('…');
    }
    out.push_str(if cut_start || cut_end { &shown } else { shown.trim() });
    if cut_end {
        out.push('…');
    }
    out
}

fn read_full(file: &mut File, buf: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match file.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
}

/// Busca la primera línea coincidente. `stop` se consulta en cada bloque.
pub(crate) fn scan(
    path: &Path,
    matcher: &ContentMatcher,
    scratch: &mut Scratch,
    stop: &dyn Fn() -> bool,
) -> io::Result<Outcome> {
    let mut file = File::open(path)?;
    let len = read_full(&mut file, &mut scratch.block)?;
    let head = &scratch.block[..len];
    if head.starts_with(&[0xFF, 0xFE]) {
        return scan_utf16(&mut file, matcher, scratch, len, false, stop);
    }
    if head.starts_with(&[0xFE, 0xFF]) {
        return scan_utf16(&mut file, matcher, scratch, len, true, stop);
    }
    if matcher.skip_binary && head[..len.min(BINARY_PROBE)].contains(&0) {
        return Ok(Outcome::Skipped);
    }
    let skip = if head.starts_with(&[0xEF, 0xBB, 0xBF]) { 3 } else { 0 };
    scan_bytes(&mut file, matcher, scratch, len, skip, stop)
}

fn scan_bytes(
    file: &mut File,
    matcher: &ContentMatcher,
    scratch: &mut Scratch,
    first_len: usize,
    skip: usize,
    stop: &dyn Fn() -> bool,
) -> io::Result<Outcome> {
    scratch.line.clear();
    let mut line_no = 1u64;
    let (mut start, mut len) = (skip, first_len);
    loop {
        let mut rest = &scratch.block[start..len];
        while let Some(pos) = rest.iter().position(|&b| b == b'\n') {
            let hit = if scratch.line.is_empty() {
                matcher.test_bytes(&rest[..pos])
            } else {
                scratch.line.extend_from_slice(&rest[..pos]);
                let hit = matcher.test_bytes(&scratch.line);
                scratch.line.clear();
                hit
            };
            if let Some(text) = hit {
                return Ok(Outcome::Hit(line_no, text));
            }
            line_no += 1;
            rest = &rest[pos + 1..];
        }
        scratch.line.extend_from_slice(rest);
        while scratch.line.len() >= MAX_LINE {
            let cut = char_boundary(&scratch.line, MAX_LINE);
            if let Some(text) = matcher.test_bytes(&scratch.line[..cut]) {
                return Ok(Outcome::Hit(line_no, text));
            }
            scratch.line.drain(..cut);
        }
        if len < BLOCK {
            break;
        }
        if stop() {
            return Ok(Outcome::Skipped);
        }
        len = read_full(file, &mut scratch.block)?;
        start = 0;
    }
    match matcher.test_bytes(&scratch.line) {
        Some(text) if !scratch.line.is_empty() => Ok(Outcome::Hit(line_no, text)),
        _ => Ok(Outcome::NoHit),
    }
}

/// Punto de corte de una línea demasiado larga que no deja a medias un carácter UTF-8: si
/// los últimos bytes antes de `max` empiezan una secuencia que no cabe, se corta antes de ella.
fn char_boundary(bytes: &[u8], max: usize) -> usize {
    for back in 1..=max.min(3) {
        let byte = bytes[max - back];
        if byte & 0xC0 == 0x80 {
            continue;
        }
        let needed = match byte {
            0xF0.. => 4,
            0xE0.. => 3,
            0xC0.. => 2,
            _ => 1,
        };
        return if needed > back { max - back } else { max };
    }
    max
}

fn scan_utf16(
    file: &mut File,
    matcher: &ContentMatcher,
    scratch: &mut Scratch,
    first_len: usize,
    big_endian: bool,
    stop: &dyn Fn() -> bool,
) -> io::Result<Outcome> {
    scratch.units.clear();
    let mut line_no = 1u64;
    let mut pending: Option<u8> = None;
    let (mut start, mut len) = (2, first_len);
    loop {
        for &byte in &scratch.block[start..len] {
            let Some(first) = pending.take() else {
                pending = Some(byte);
                continue;
            };
            let unit = if big_endian { u16::from_be_bytes([first, byte]) } else { u16::from_le_bytes([first, byte]) };
            let end_of_line = unit == 0x000A;
            if !end_of_line {
                scratch.units.push(unit);
            }
            let too_long = scratch.units.len() >= MAX_LINE && !(0xD800..0xDC00).contains(&unit);
            if end_of_line || too_long {
                if let Some(text) = matcher.test_units(&scratch.units) {
                    return Ok(Outcome::Hit(line_no, text));
                }
                scratch.units.clear();
            }
            if end_of_line {
                line_no += 1;
            }
        }
        if len < BLOCK {
            break;
        }
        if stop() {
            return Ok(Outcome::Skipped);
        }
        len = read_full(file, &mut scratch.block)?;
        start = 0;
    }
    match matcher.test_units(&scratch.units) {
        Some(text) if !scratch.units.is_empty() => Ok(Outcome::Hit(line_no, text)),
        _ => Ok(Outcome::NoHit),
    }
}
