//! Codificación del texto, finales de línea y decodificación acotada.
//!
//! La decodificación nunca falla: una secuencia inválida se devuelve como U+FFFD. Los caracteres
//! de control se sustituyen por un símbolo visible para que el contenido de un fichero no pueda
//! mover el cursor, borrar la pantalla ni partir líneas en la interfaz.

use encoding_rs::Encoding;

/// Codificaciones que el visor sabe paginar: UTF-8, UTF-16 y las de un byte por carácter.
/// Las multibyte antiguas (Shift_JIS, GBK, Big5, EUC…) no están admitidas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextEncoding {
    Utf8,
    Utf16Le,
    Utf16Be,
    Windows1252,
    /// ISO-8859-1 estricto: cada byte es el punto de código del mismo valor.
    Latin1,
    /// Otra codificación de un byte por carácter (ISO-8859-x, Windows-125x, KOI8, IBM866…).
    Legacy(&'static Encoding),
}

impl TextEncoding {
    /// Codificación a partir de una etiqueta («utf-8», «windows-1251», «iso-8859-15»…).
    /// Devuelve `None` si la etiqueta no existe o la codificación no está admitida.
    pub fn from_label(label: &str) -> Option<Self> {
        let label = label.trim().to_ascii_lowercase();
        if matches!(
            label.as_str(),
            "latin1" | "latin-1" | "iso-8859-1" | "iso8859-1" | "l1"
        ) {
            return Some(Self::Latin1);
        }
        let enc = Encoding::for_label(label.as_bytes())?;
        if enc == encoding_rs::UTF_8 {
            Some(Self::Utf8)
        } else if enc == encoding_rs::UTF_16LE {
            Some(Self::Utf16Le)
        } else if enc == encoding_rs::UTF_16BE {
            Some(Self::Utf16Be)
        } else if enc == encoding_rs::WINDOWS_1252 {
            Some(Self::Windows1252)
        } else if enc.is_single_byte() {
            Some(Self::Legacy(enc))
        } else {
            None
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Utf8 => "utf-8",
            Self::Utf16Le => "utf-16le",
            Self::Utf16Be => "utf-16be",
            Self::Windows1252 => "windows-1252",
            Self::Latin1 => "iso-8859-1",
            Self::Legacy(enc) => enc.name(),
        }
    }

    /// `Some(big_endian)` si la codificación es UTF-16.
    pub(crate) fn wide(self) -> Option<bool> {
        match self {
            Self::Utf16Le => Some(false),
            Self::Utf16Be => Some(true),
            _ => None,
        }
    }

    /// Bytes de la unidad mínima de la codificación.
    pub(crate) fn unit(self) -> usize {
        if self.wide().is_some() { 2 } else { 1 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncodingGuess {
    pub encoding: TextEncoding,
    /// Bytes de la marca de orden (BOM) al comienzo; 0 si no hay.
    pub bom_len: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineEnding {
    /// No hay ningún final de línea en la muestra.
    None,
    Lf,
    CrLf,
    Cr,
    Mixed,
}

/// Adivina la codificación de una muestra del comienzo del fichero. `complete` indica que la
/// muestra llega hasta el final del fichero. Orden: BOM, UTF-16 sin BOM (por la posición de los
/// bytes nulos), UTF-8 válido y, si nada encaja, Windows-1252.
pub fn detect_encoding(sample: &[u8], complete: bool) -> EncodingGuess {
    let guess = |encoding, bom_len| EncodingGuess { encoding, bom_len };
    if sample.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return guess(TextEncoding::Utf8, 3);
    }
    if sample.starts_with(&[0xFF, 0xFE]) {
        return guess(TextEncoding::Utf16Le, 2);
    }
    if sample.starts_with(&[0xFE, 0xFF]) {
        return guess(TextEncoding::Utf16Be, 2);
    }
    if let Some(encoding) = guess_utf16(sample) {
        return guess(encoding, 0);
    }
    let utf8 = match std::str::from_utf8(sample) {
        Ok(_) => true,
        Err(e) => !complete && e.error_len().is_none(),
    };
    guess(
        if utf8 {
            TextEncoding::Utf8
        } else {
            TextEncoding::Windows1252
        },
        0,
    )
}

/// UTF-16 sin BOM: en texto mayoritariamente latino uno de los dos bytes de cada unidad es
/// casi siempre nulo y el otro casi nunca. No detecta UTF-16 sin BOM de texto que apenas
/// tenga caracteres por debajo de U+0100 (chino, japonés…).
fn guess_utf16(sample: &[u8]) -> Option<TextEncoding> {
    let pairs = sample.len() / 2;
    if pairs < 2 {
        return None;
    }
    let (mut even, mut odd) = (0usize, 0usize);
    for pair in sample.as_chunks::<2>().0 {
        even += usize::from(pair[0] == 0);
        odd += usize::from(pair[1] == 0);
    }
    let encoding = if odd * 10 >= pairs * 3 && even * 20 <= pairs {
        TextEncoding::Utf16Le
    } else if even * 10 >= pairs * 3 && odd * 20 <= pairs {
        TextEncoding::Utf16Be
    } else {
        return None;
    };
    (!looks_binary(sample, encoding)).then_some(encoding)
}

fn is_text_control(c: u32) -> bool {
    matches!(c, 0x09 | 0x0A | 0x0C | 0x0D | 0x1B)
}

/// Heurística de «esto no es texto» sobre una muestra ya sin BOM.
pub(crate) fn looks_binary(sample: &[u8], encoding: TextEncoding) -> bool {
    if let Some(be) = encoding.wide() {
        let mut units = 0usize;
        let mut bad = 0usize;
        for r in char::decode_utf16(units_of(sample, be)) {
            units += 1;
            match r {
                Ok(c) if (c as u32) < 0x20 && !is_text_control(c as u32) => bad += 1,
                Ok(_) => {}
                Err(_) => bad += 1,
            }
        }
        return bad > units / 50 + 1;
    }
    if sample.contains(&0) {
        return true;
    }
    let legacy = encoding != TextEncoding::Utf8;
    let bad = sample
        .iter()
        .filter(|&&b| {
            (b < 0x20 && !is_text_control(u32::from(b)))
                || b == 0x7F
                || (legacy && matches!(b, 0x81 | 0x8D | 0x8F | 0x90 | 0x9D))
        })
        .count();
    bad * 20 > sample.len()
}

fn units_of(bytes: &[u8], be: bool) -> impl Iterator<Item = u16> + '_ {
    bytes.as_chunks::<2>().0.iter().map(move |&p| {
        if be {
            u16::from_be_bytes(p)
        } else {
            u16::from_le_bytes(p)
        }
    })
}

/// Unidad de código que empieza en el byte `i`, si está entera en `buf`.
pub(crate) fn unit_at(buf: &[u8], i: usize, encoding: TextEncoding) -> Option<u16> {
    match encoding.wide() {
        None => buf.get(i).map(|&b| u16::from(b)),
        Some(be) => {
            let p = buf.get(i..i.checked_add(2)?)?;
            Some(if be {
                u16::from_be_bytes([p[0], p[1]])
            } else {
                u16::from_le_bytes([p[0], p[1]])
            })
        }
    }
}

/// Primer CR o LF de `buf`: posición en bytes y si es LF. En UTF-16 `buf` debe empezar en
/// frontera de unidad.
pub(crate) fn find_break(buf: &[u8], encoding: TextEncoding) -> Option<(usize, bool)> {
    match encoding.wide() {
        None => memchr::memchr2(b'\n', b'\r', buf).map(|p| (p, buf[p] == b'\n')),
        Some(be) => units_of(buf, be).enumerate().find_map(|(k, u)| match u {
            0x0A => Some((k * 2, true)),
            0x0D => Some((k * 2, false)),
            _ => None,
        }),
    }
}

/// Finales de línea presentes en una muestra ya sin BOM.
pub fn detect_line_ending(sample: &[u8], encoding: TextEncoding, complete: bool) -> LineEnding {
    let unit = encoding.unit();
    let (mut lf, mut crlf, mut cr) = (false, false, false);
    let mut i = 0;
    while i < sample.len() {
        let Some((p, is_lf)) = find_break(&sample[i..], encoding) else {
            break;
        };
        let p = i + p;
        i = p + unit;
        if is_lf {
            lf = true;
            continue;
        }
        match unit_at(sample, i, encoding) {
            Some(0x0A) => {
                crlf = true;
                i += unit;
            }
            Some(_) => cr = true,
            None => cr |= complete,
        }
    }
    match (lf, crlf, cr) {
        (false, false, false) => LineEnding::None,
        (true, false, false) => LineEnding::Lf,
        (false, true, false) => LineEnding::CrLf,
        (false, false, true) => LineEnding::Cr,
        _ => LineEnding::Mixed,
    }
}

/// Sustituye los caracteres de control por un símbolo visible. El tabulador se conserva.
pub(crate) fn visible(c: char) -> char {
    match c as u32 {
        0x09 => c,
        n @ 0x00..=0x1F => char::from_u32(0x2400 + n).unwrap_or('\u{FFFD}'),
        0x7F => '\u{2421}',
        0x80..=0x9F => '\u{FFFD}',
        0x2028 | 0x2029 => '\u{2424}',
        _ => c,
    }
}

/// Longitud de `bytes` sin la secuencia UTF-8 que queda a medias al final.
fn utf8_cut(bytes: &[u8]) -> usize {
    let len = bytes.len();
    for k in 1..=len.min(3) {
        let b = bytes[len - k];
        if b & 0xC0 == 0x80 {
            continue;
        }
        let need = match b {
            0xF0..=0xFF => 4,
            0xE0..=0xEF => 3,
            0xC0..=0xDF => 2,
            _ => 1,
        };
        return if need > k { len - k } else { len };
    }
    len
}

/// Decodifica como mucho `max_chars` caracteres del comienzo de `bytes` y devuelve el texto,
/// ya con los controles sustituidos, y los bytes consumidos. Si `at_end` es falso, `bytes` es
/// un tramo cortado y un carácter que quede a medias al final no se consume.
pub(crate) fn take_chars(
    encoding: TextEncoding,
    bytes: &[u8],
    max_chars: usize,
    at_end: bool,
) -> (String, usize) {
    let mut out = String::new();
    let mut used = 0;
    let mut n = 0;
    match encoding {
        TextEncoding::Utf8 => {
            let usable = if at_end {
                bytes
            } else {
                &bytes[..utf8_cut(bytes)]
            };
            'chunks: for chunk in usable.utf8_chunks() {
                for c in chunk.valid().chars() {
                    if n == max_chars {
                        break 'chunks;
                    }
                    out.push(visible(c));
                    used += c.len_utf8();
                    n += 1;
                }
                if !chunk.invalid().is_empty() {
                    if n == max_chars {
                        break;
                    }
                    out.push('\u{FFFD}');
                    used += chunk.invalid().len();
                    n += 1;
                }
            }
        }
        TextEncoding::Utf16Le | TextEncoding::Utf16Be => {
            while n < max_chars {
                let Some(u) = unit_at(bytes, used, encoding) else {
                    break;
                };
                let mut step = 2;
                let c = match u {
                    0xD800..=0xDBFF => match unit_at(bytes, used + 2, encoding) {
                        Some(low @ 0xDC00..=0xDFFF) => {
                            step = 4;
                            let code = 0x10000
                                + ((u32::from(u) - 0xD800) << 10)
                                + (u32::from(low) - 0xDC00);
                            char::from_u32(code).unwrap_or('\u{FFFD}')
                        }
                        None if !at_end => break,
                        _ => '\u{FFFD}',
                    },
                    0xDC00..=0xDFFF => '\u{FFFD}',
                    _ => char::from_u32(u32::from(u)).unwrap_or('\u{FFFD}'),
                };
                out.push(visible(c));
                used += step;
                n += 1;
            }
            if at_end && n < max_chars && used + 1 == bytes.len() {
                out.push('\u{FFFD}');
                used += 1;
            }
        }
        _ => {
            let take = bytes.len().min(max_chars);
            out.extend(decode_all(encoding, &bytes[..take]).chars().map(visible));
            used = take;
        }
    }
    (out, used)
}

/// Decodifica un tramo entero sin sustituir controles; lo usa la búsqueda.
pub(crate) fn decode_all(encoding: TextEncoding, bytes: &[u8]) -> String {
    match encoding {
        TextEncoding::Utf8 => String::from_utf8_lossy(bytes).into_owned(),
        TextEncoding::Utf16Le | TextEncoding::Utf16Be => {
            let be = encoding == TextEncoding::Utf16Be;
            char::decode_utf16(units_of(bytes, be))
                .map(|r| r.unwrap_or('\u{FFFD}'))
                .collect()
        }
        TextEncoding::Latin1 => bytes.iter().map(|&b| char::from(b)).collect(),
        TextEncoding::Windows1252 => encoding_rs::WINDOWS_1252
            .decode_without_bom_handling(bytes)
            .0
            .into_owned(),
        TextEncoding::Legacy(enc) => enc.decode_without_bom_handling(bytes).0.into_owned(),
    }
}

/// Bytes que ocupa en el fichero un tramo de texto ya decodificado a UTF-8, para una
/// codificación que no es UTF-8. Admite un tramo que no acabe en frontera de carácter.
pub(crate) fn raw_len(encoding: TextEncoding, utf8: &[u8]) -> usize {
    let chars = utf8.iter().filter(|&&b| b & 0xC0 != 0x80).count();
    if encoding.wide().is_some() {
        (chars + utf8.iter().filter(|&&b| b >= 0xF0).count()) * 2
    } else {
        chars
    }
}
