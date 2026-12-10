//! Codificar ficheros como texto (MIME/Base64, UUE, XXE) y decodificarlos (además BinHex 4.0),
//! como «Codificar» y «Decodificar» de Total Commander.
//!
//! El fichero que se decodifica es entrada no confiable: el nombre que declara solo se usa si
//! es un único componente válido (si no, se usa el del fichero codificado), las líneas largas
//! se rechazan y los tamaños declarados nunca reservan memoria. Lo decodificado se escribe en un
//! temporal y solo toma su nombre al terminar; nada se sobrescribe sin pedirlo.

use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use crate::fsutil::{BLOCK, TempFile, check, exists, read_full};
use crate::rename::validate_name;
use crate::split::same_location;
use crate::{Progress, ToolError};

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const XX: &[u8; 64] = b"+-0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
const HQX: &[u8; 64] = b"!\"#$%&'()*+,-012345689@ABCDEFGHIJKLMNPQRSTUVXYZ[`abcdefhijklmpqr";
/// Bytes por línea: 57 en MIME (76 caracteres) y 45 en UUE y XXE.
const MIME_LINE: usize = 57;
const UU_LINE: usize = 45;
/// Línea más larga que se acepta al decodificar.
const MAX_LINE: usize = 16 * 1024;
/// Tope de un fichero BinHex, que se decodifica en memoria.
const MAX_BINHEX: u64 = 256 * 1024 * 1024;
const MAX_OUTPUTS: usize = 1000;

/// Formato al codificar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Encoding {
    Mime,
    Uue,
    Xxe,
}

impl Encoding {
    pub fn extension(self) -> &'static str {
        match self {
            Encoding::Mime => "b64",
            Encoding::Uue => "uue",
            Encoding::Xxe => "xxe",
        }
    }
}

/// Formato reconocido al decodificar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Detected {
    Mime,
    Base64,
    Uue,
    Xxe,
    BinHex,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodeResult {
    pub path: PathBuf,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodeResult {
    pub format: Detected,
    pub files: Vec<PathBuf>,
    pub bytes: u64,
}

fn encode_group(alphabet: &[u8; 64], chunk: &[u8], out: &mut Vec<u8>) {
    let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
    let quad = [b[0] >> 2, ((b[0] & 3) << 4) | (b[1] >> 4), ((b[1] & 15) << 2) | (b[2] >> 6), b[2] & 63];
    out.extend(quad.iter().map(|&v| alphabet[v as usize]));
}

fn encode_line(encoding: Encoding, data: &[u8], out: &mut Vec<u8>) {
    match encoding {
        Encoding::Mime => {
            let start = out.len();
            for chunk in data.chunks(3) {
                encode_group(B64, chunk, out);
            }
            let pad = (3 - data.len() % 3) % 3;
            let end = out.len();
            out[end - pad..end].fill(b'=');
            debug_assert!(out.len() - start <= 76);
        }
        Encoding::Uue => {
            out.push(b' ' + data.len() as u8);
            for chunk in data.chunks(3) {
                let start = out.len();
                encode_group(B64, chunk, out);
                for c in &mut out[start..] {
                    let v = B64.iter().position(|x| x == c).unwrap() as u8;
                    *c = if v == 0 { b'`' } else { b' ' + v };
                }
            }
        }
        Encoding::Xxe => {
            out.push(XX[data.len()]);
            for chunk in data.chunks(3) {
                encode_group(XX, chunk, out);
            }
        }
    }
    out.push(b'\n');
}

/// Codifica `source` como texto en `dest_dir/<nombre>.<b64|uue|xxe>`.
pub fn encode_file(
    source: &Path,
    dest_dir: &Path,
    encoding: Encoding,
    overwrite: bool,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(&Progress),
) -> Result<EncodeResult, ToolError> {
    let meta = fs::metadata(source)?;
    if !meta.is_file() {
        return Err(ToolError::Invalid("not_a_file"));
    }
    let name = source.file_name().and_then(|n| n.to_str()).ok_or(ToolError::Invalid("unsupported_name"))?;
    if name.contains(['\n', '\r', '"']) {
        return Err(ToolError::Invalid("unsupported_name"));
    }
    let target = dest_dir.join(format!("{name}.{}", encoding.extension()));
    if same_location(&target, source) {
        return Err(ToolError::Invalid("invalid_target"));
    }
    if !overwrite && exists(&target) {
        return Err(ToolError::AlreadyExists);
    }

    let mut state = Progress { files_total: 1, bytes_total: meta.len(), ..Default::default() };
    progress(&state);
    let mut temp = TempFile::beside(&target)?;
    let mut header = Vec::new();
    match encoding {
        Encoding::Mime => write!(
            header,
            "MIME-Version: 1.0\nContent-Type: application/octet-stream; name=\"{name}\"\nContent-Transfer-Encoding: base64\nContent-Disposition: attachment; filename=\"{name}\"\n\n"
        )?,
        Encoding::Uue | Encoding::Xxe => writeln!(header, "begin 644 {name}")?,
    }
    let file = temp.file()?;
    file.write_all(&header)?;
    let line = if encoding == Encoding::Mime { MIME_LINE } else { UU_LINE };
    let mut reader = File::open(source)?;
    let mut buf = vec![0u8; (BLOCK / line) * line];
    let mut out = Vec::with_capacity(buf.len() * 2);
    loop {
        check(cancel)?;
        let n = read_full(&mut reader, &mut buf)?;
        if n == 0 {
            break;
        }
        out.clear();
        for chunk in buf[..n].chunks(line) {
            encode_line(encoding, chunk, &mut out);
        }
        file.write_all(&out)?;
        state.bytes_done += n as u64;
        progress(&state);
    }
    match encoding {
        Encoding::Mime => {}
        Encoding::Uue => file.write_all(b"`\nend\n")?,
        Encoding::Xxe => file.write_all(b"+\nend\n")?,
    }
    let size = file.metadata()?.len();
    temp.persist(&target, overwrite)?;
    state.files_done = 1;
    progress(&state);
    Ok(EncodeResult { path: target, size })
}

/// Nombre de salida: el declarado si es un único componente válido; si no, `fallback`.
fn safe_output_name(declared: &str, fallback: &str) -> String {
    let last = declared.trim().trim_matches('"').rsplit(['/', '\\']).next().unwrap_or("").trim();
    if validate_name(last).is_ok() { last.to_owned() } else { fallback.to_owned() }
}

/// Decodificador por líneas de un bloque UUE, XXE o Base64.
fn decode_quads(alphabet: Option<&[u8; 64]>, text: &[u8], out: &mut Vec<u8>) -> Result<(), ToolError> {
    let value = |c: u8| -> Result<u8, ToolError> {
        match alphabet {
            Some(a) => a.iter().position(|&x| x == c).map(|v| v as u8).ok_or(ToolError::Invalid("bad_encoding")),
            None => Ok(if c == b'`' { 0 } else { c.wrapping_sub(b' ') & 63 }),
        }
    };
    for quad in text.chunks(4) {
        let mut v = [0u8; 4];
        for (i, &c) in quad.iter().enumerate() {
            v[i] = value(c)?;
        }
        out.push((v[0] << 2) | (v[1] >> 4));
        out.push((v[1] << 4) | (v[2] >> 2));
        out.push((v[2] << 6) | v[3]);
    }
    Ok(())
}

fn decode_uu_line(xx: bool, line: &[u8], out: &mut Vec<u8>) -> Result<(), ToolError> {
    let Some(&first) = line.first() else { return Ok(()) };
    let len = if xx {
        XX.iter().position(|&x| x == first).ok_or(ToolError::Invalid("bad_encoding"))?
    } else {
        ((first.wrapping_sub(b' ')) & 63) as usize
    };
    let needed = len.div_ceil(3) * 4;
    let mut body = line[1..].to_vec();
    if body.len() < needed {
        if xx || needed - body.len() > 3 {
            return Err(ToolError::Invalid("bad_encoding"));
        }
        body.resize(needed, b'`');
    }
    let start = out.len();
    decode_quads(if xx { Some(XX) } else { None }, &body[..needed], out)?;
    out.truncate(start + len);
    Ok(())
}

fn decode_b64_line(line: &[u8], out: &mut Vec<u8>, pending: &mut Vec<u8>) -> Result<(), ToolError> {
    for &c in line {
        if c == b'=' {
            break;
        }
        if !c.is_ascii_whitespace() {
            pending.push(c);
        }
    }
    let whole = pending.len() / 4 * 4;
    decode_quads(Some(B64), &pending[..whole], out)?;
    pending.drain(..whole);
    Ok(())
}

fn finish_b64(pending: &mut Vec<u8>, out: &mut Vec<u8>) -> Result<(), ToolError> {
    match pending.len() {
        0 => Ok(()),
        1 => Err(ToolError::Invalid("bad_encoding")),
        n => {
            let mut quad = pending.clone();
            quad.resize(4, b'A');
            let start = out.len();
            decode_quads(Some(B64), &quad, out)?;
            out.truncate(start + n - 1);
            pending.clear();
            Ok(())
        }
    }
}

fn is_b64_line(line: &[u8]) -> bool {
    !line.is_empty() && line.iter().all(|c| B64.contains(c) || *c == b'=')
}

/// Valor de un parámetro (`filename=`, `name=`) en una cabecera MIME.
fn header_param(line: &str, key: &str) -> Option<String> {
    let lower = line.to_ascii_lowercase();
    let at = lower.find(&format!("{key}="))? + key.len() + 1;
    let rest = line[at..].trim_start();
    let value = if let Some(quoted) = rest.strip_prefix('"') { quoted.split('"').next()? } else { rest.split([';', ' ']).next()? };
    Some(value.to_owned())
}

struct Output<'a> {
    dest_dir: &'a Path,
    source: &'a Path,
    overwrite: bool,
    files: Vec<PathBuf>,
    bytes: u64,
    current: Option<(TempFile, PathBuf)>,
}

impl Output<'_> {
    fn begin(&mut self, declared: &str, fallback: &str) -> Result<(), ToolError> {
        if self.files.len() >= MAX_OUTPUTS {
            return Err(ToolError::Invalid("too_many_parts"));
        }
        let mut name = safe_output_name(declared, fallback);
        let mut target = self.dest_dir.join(&name);
        if same_location(&target, self.source) || self.files.contains(&target) {
            name = format!("{name}.decoded");
            target = self.dest_dir.join(&name);
        }
        if !self.overwrite && exists(&target) {
            return Err(ToolError::AlreadyExists);
        }
        self.current = Some((TempFile::beside(&target)?, target));
        Ok(())
    }

    fn write(&mut self, data: &[u8]) -> Result<(), ToolError> {
        let (temp, _) = self.current.as_mut().ok_or(ToolError::Invalid("bad_encoding"))?;
        temp.file()?.write_all(data)?;
        self.bytes += data.len() as u64;
        Ok(())
    }

    fn finish(&mut self) -> Result<(), ToolError> {
        if let Some((temp, target)) = self.current.take() {
            temp.persist(&target, self.overwrite)?;
            self.files.push(target);
        }
        Ok(())
    }

    fn discard_written(&mut self) {
        self.current = None;
        for file in &self.files {
            let _ = fs::remove_file(file);
        }
    }
}

fn fallback_name(source: &Path) -> String {
    source.file_stem().map(|s| s.to_string_lossy().into_owned()).filter(|s| validate_name(s).is_ok()).unwrap_or_else(|| "decoded".into())
}

/// Lee la siguiente línea sin el salto; `None` al acabar. Rechaza líneas larguísimas.
fn next_line(reader: &mut impl BufRead, line: &mut Vec<u8>, read: &mut u64) -> Result<bool, ToolError> {
    line.clear();
    let n = reader.by_ref().take(MAX_LINE as u64 + 2).read_until(b'\n', line)?;
    if n == 0 {
        return Ok(false);
    }
    *read += n as u64;
    if line.last() != Some(&b'\n') && n > MAX_LINE {
        return Err(ToolError::Invalid("bad_encoding"));
    }
    while matches!(line.last(), Some(b'\n' | b'\r')) {
        line.pop();
    }
    Ok(true)
}

/// Decodifica `source` (MIME, Base64 suelto, UUE, XXE o BinHex 4.0, que se reconoce solo) y deja
/// los ficheros en `dest_dir`. Si algo falla no queda ningún fichero a medias.
pub fn decode_file(
    source: &Path,
    dest_dir: &Path,
    overwrite: bool,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(&Progress),
) -> Result<DecodeResult, ToolError> {
    let meta = fs::metadata(source)?;
    if !meta.is_file() {
        return Err(ToolError::Invalid("not_a_file"));
    }
    let mut state = Progress { files_total: 1, bytes_total: meta.len(), ..Default::default() };
    progress(&state);
    let mut out = Output { dest_dir, source, overwrite, files: Vec::new(), bytes: 0, current: None };
    let result = decode_into(source, &meta, &mut out, cancel, &mut |done| {
        state.bytes_done = done;
        progress(&state);
    });
    match result {
        Ok(format) if !out.files.is_empty() => {
            state.files_done = 1;
            progress(&state);
            Ok(DecodeResult { format, files: out.files, bytes: out.bytes })
        }
        Ok(_) => Err(ToolError::Invalid("nothing_to_decode")),
        Err(e) => {
            out.discard_written();
            Err(e)
        }
    }
}

fn decode_into(source: &Path, meta: &fs::Metadata, out: &mut Output<'_>, cancel: &AtomicBool, progress: &mut dyn FnMut(u64)) -> Result<Detected, ToolError> {
    let mut reader = BufReader::with_capacity(BLOCK, File::open(source)?);
    let fallback = fallback_name(source);
    let mut line = Vec::new();
    let mut read = 0u64;
    let mut buf = Vec::with_capacity(BLOCK);

    let mut format: Option<Detected> = None;
    let mut mime_name: Option<String> = None;
    let mut mime_b64 = false;
    let mut in_headers = true;
    let mut lines = 0u64;
    let mut pending = Vec::new();
    let mut b64_body = false;

    while next_line(&mut reader, &mut line, &mut read)? {
        lines += 1;
        if lines.is_multiple_of(4096) {
            check(cancel)?;
            progress(read);
        }
        let text = String::from_utf8_lossy(&line);

        if text.starts_with("(This file must be converted with BinHex") {
            if meta.len() > MAX_BINHEX {
                return Err(ToolError::Invalid("too_large"));
            }
            let mut rest = Vec::new();
            reader.read_to_end(&mut rest)?;
            decode_binhex(&rest, &fallback, out)?;
            progress(meta.len());
            return Ok(Detected::BinHex);
        }

        if let Some(rest) = text.strip_prefix("begin ") {
            let mut parts = rest.splitn(2, ' ');
            let mode = parts.next().unwrap_or("");
            if !mode.is_empty() && mode.chars().all(|c| c.is_digit(8)) {
                let declared = parts.next().unwrap_or("").to_owned();
                out.finish()?;
                let xx = decode_uu_block(&mut reader, &mut line, &mut read, &declared, &fallback, out, cancel)?;
                format.get_or_insert(if xx { Detected::Xxe } else { Detected::Uue });
                continue;
            }
        }

        if b64_body {
            if line.is_empty() || line.starts_with(b"--") || !is_b64_line(&line) {
                finish_b64(&mut pending, &mut buf)?;
                out.write(&buf)?;
                buf.clear();
                out.finish()?;
                b64_body = false;
                in_headers = line.starts_with(b"--");
                mime_name = None;
                mime_b64 = false;
                continue;
            }
            decode_b64_line(&line, &mut buf, &mut pending)?;
            if buf.len() >= BLOCK {
                out.write(&buf)?;
                buf.clear();
            }
            continue;
        }

        let lower = text.to_ascii_lowercase();
        if lower.starts_with("content-transfer-encoding:") && lower.contains("base64") {
            mime_b64 = true;
            in_headers = true;
        }
        if (lower.starts_with("content-type:") || lower.starts_with("content-disposition:") || lower.starts_with(' ') || lower.starts_with('\t'))
            && let Some(name) = header_param(&text, "filename").or_else(|| header_param(&text, "name"))
        {
            mime_name = Some(name);
        }
        if line.starts_with(b"--") {
            in_headers = true;
            mime_name = None;
            mime_b64 = false;
        }
        if line.is_empty() && in_headers && mime_b64 {
            out.finish()?;
            out.begin(mime_name.as_deref().unwrap_or(""), &fallback)?;
            format.get_or_insert(Detected::Mime);
            b64_body = true;
            continue;
        }
        if format.is_none() && lines == 1 && is_b64_line(&line) && line.len() % 4 == 0 && line.len() >= 8 {
            out.begin("", &fallback)?;
            format = Some(Detected::Base64);
            b64_body = true;
            decode_b64_line(&line, &mut buf, &mut pending)?;
        }
    }
    if b64_body {
        finish_b64(&mut pending, &mut buf)?;
        out.write(&buf)?;
    }
    out.finish()?;
    progress(read);
    format.ok_or(ToolError::Invalid("nothing_to_decode"))
}

/// Decodifica las líneas de un bloque `begin … end` y devuelve si era XXE.
fn decode_uu_block(
    reader: &mut impl BufRead,
    line: &mut Vec<u8>,
    read: &mut u64,
    declared: &str,
    fallback: &str,
    out: &mut Output<'_>,
    cancel: &AtomicBool,
) -> Result<bool, ToolError> {
    out.begin(declared, fallback)?;
    let mut xx: Option<bool> = None;
    let mut buf = Vec::with_capacity(BLOCK);
    let mut count = 0u64;
    loop {
        if !next_line(reader, line, read)? {
            return Err(ToolError::Invalid("bad_encoding"));
        }
        count += 1;
        if count.is_multiple_of(4096) {
            check(cancel)?;
        }
        if line.as_slice() == b"end" {
            break;
        }
        if line.is_empty() {
            continue;
        }
        let is_xx = *xx.get_or_insert_with(|| line[0] == b'h' || (line[0] != b'M' && line.iter().all(|c| XX.contains(c)) && !line.contains(&b' ')));
        decode_uu_line(is_xx, line, &mut buf)?;
        if buf.len() >= BLOCK {
            out.write(&buf)?;
            buf.clear();
        }
    }
    out.write(&buf)?;
    out.finish()?;
    Ok(xx.unwrap_or(false))
}

fn crc16(data: &[u8], mut crc: u16) -> u16 {
    for &b in data {
        crc ^= (b as u16) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 { (crc << 1) ^ 0x1021 } else { crc << 1 };
        }
    }
    crc
}

/// Datos de un BinHex 4.0 entre los dos `:`: 6 bits por carácter y luego RLE con 0x90.
fn binhex_bytes(text: &[u8]) -> Result<Vec<u8>, ToolError> {
    let start = text.iter().position(|&c| c == b':').ok_or(ToolError::Invalid("bad_encoding"))? + 1;
    let mut bits = 0u32;
    let mut nbits = 0;
    let mut packed = Vec::with_capacity(text.len() * 3 / 4);
    let mut closed = false;
    for &c in &text[start..] {
        if c == b':' {
            closed = true;
            break;
        }
        if c.is_ascii_whitespace() {
            continue;
        }
        let v = HQX.iter().position(|&x| x == c).ok_or(ToolError::Invalid("bad_encoding"))? as u32;
        bits = (bits << 6) | v;
        nbits += 6;
        if nbits >= 8 {
            nbits -= 8;
            packed.push((bits >> nbits) as u8);
        }
    }
    if !closed {
        return Err(ToolError::Invalid("bad_encoding"));
    }
    let mut out = Vec::with_capacity(packed.len());
    let mut i = 0;
    while i < packed.len() {
        let b = packed[i];
        if b == 0x90 && i + 1 < packed.len() {
            let count = packed[i + 1] as usize;
            i += 2;
            if count == 0 {
                out.push(0x90);
            } else {
                let last = *out.last().ok_or(ToolError::Invalid("bad_encoding"))?;
                if out.len() + count > MAX_BINHEX as usize {
                    return Err(ToolError::Invalid("too_large"));
                }
                out.extend(std::iter::repeat_n(last, count - 1));
            }
        } else {
            out.push(b);
            i += 1;
        }
    }
    Ok(out)
}

fn decode_binhex(text: &[u8], fallback: &str, out: &mut Output<'_>) -> Result<(), ToolError> {
    let data = binhex_bytes(text)?;
    let bad = || ToolError::Invalid("bad_encoding");
    let name_len = *data.first().ok_or_else(bad)? as usize;
    let header_end = 1 + name_len + 1 + 4 + 4 + 2 + 4 + 4;
    let header = data.get(..header_end).ok_or_else(bad)?;
    let stored = data.get(header_end..header_end + 2).ok_or_else(bad)?;
    if crc16(&[0, 0], crc16(header, 0)) != u16::from_be_bytes([stored[0], stored[1]]) {
        return Err(ToolError::Invalid("binhex_crc"));
    }
    let name = String::from_utf8_lossy(&header[1..1 + name_len]).into_owned();
    let at = 1 + name_len + 1 + 4 + 4 + 2;
    let data_len = u32::from_be_bytes(header[at..at + 4].try_into().unwrap()) as usize;
    let fork_start = header_end + 2;
    let fork = data.get(fork_start..fork_start + data_len).ok_or_else(bad)?;
    let fork_crc = data.get(fork_start + data_len..fork_start + data_len + 2).ok_or_else(bad)?;
    if crc16(&[0, 0], crc16(fork, 0)) != u16::from_be_bytes([fork_crc[0], fork_crc[1]]) {
        return Err(ToolError::Invalid("binhex_crc"));
    }
    out.begin(&name, fallback)?;
    out.write(fork)?;
    out.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_encode(dir: &Path, name: &str, data: &[u8], enc: Encoding) -> PathBuf {
        let src = dir.join(name);
        fs::write(&src, data).unwrap();
        encode_file(&src, dir, enc, false, &AtomicBool::new(false), &mut |_| {}).unwrap().path
    }

    #[test]
    fn codificar_y_decodificar_da_el_original_en_los_tres_formatos() {
        let data: Vec<u8> = (0..20_000u32).map(|i| (i * 7 + i / 13) as u8).collect();
        for (enc, detected) in [(Encoding::Mime, Detected::Mime), (Encoding::Uue, Detected::Uue), (Encoding::Xxe, Detected::Xxe)] {
            for len in [0usize, 1, 2, 3, 44, 45, 46, 57, 58, data.len()] {
                let tmp = tempfile::tempdir().unwrap();
                let encoded = run_encode(tmp.path(), "datos.bin", &data[..len], enc);
                let out = tmp.path().join("salida");
                fs::create_dir(&out).unwrap();
                let result = decode_file(&encoded, &out, false, &AtomicBool::new(false), &mut |_| {});
                if len == 0 && enc == Encoding::Mime {
                    let r = result.unwrap();
                    assert_eq!(fs::read(&r.files[0]).unwrap(), b"");
                    continue;
                }
                let r = result.unwrap_or_else(|e| panic!("{enc:?} {len}: {e}"));
                assert_eq!(r.format, detected);
                assert_eq!(r.files, vec![out.join("datos.bin")]);
                assert_eq!(fs::read(&r.files[0]).unwrap(), &data[..len], "{enc:?} con {len} bytes");
            }
        }
    }

    #[test]
    fn el_formato_es_el_de_las_herramientas_de_siempre() {
        let tmp = tempfile::tempdir().unwrap();
        let uue = run_encode(tmp.path(), "cat.txt", b"Cat", Encoding::Uue);
        assert_eq!(fs::read_to_string(uue).unwrap(), "begin 644 cat.txt\n#0V%T\n`\nend\n");
        let mime = run_encode(tmp.path(), "hola.txt", b"hola mundo", Encoding::Mime);
        let text = fs::read_to_string(mime).unwrap();
        assert!(text.contains("filename=\"hola.txt\""));
        assert!(text.ends_with("\n\naG9sYSBtdW5kbw==\n"));
        let xxe = run_encode(tmp.path(), "cat.txt", b"Cat", Encoding::Xxe);
        assert_eq!(fs::read_to_string(xxe).unwrap(), "begin 644 cat.txt\n1Eq3o\n+\nend\n");
    }

    #[test]
    fn decodifica_adjuntos_de_un_mensaje_y_base64_suelto() {
        let tmp = tempfile::tempdir().unwrap();
        let mail = tmp.path().join("correo.eml");
        fs::write(
            &mail,
            "From: a@b\r\nContent-Type: multipart/mixed; boundary=\"XX\"\r\n\r\n--XX\r\nContent-Type: text/plain\r\n\r\nhola\r\n--XX\r\nContent-Type: application/pdf;\r\n name=\"informe.pdf\"\r\nContent-Transfer-Encoding: base64\r\n\r\nJVBERi0x\r\nLjQK\r\n--XX\r\nContent-Type: image/png; name=\"../../fuera.png\"\r\nContent-Transfer-Encoding: base64\r\n\r\niVBORw==\r\n--XX--\r\n",
        )
        .unwrap();
        let r = decode_file(&mail, tmp.path(), false, &AtomicBool::new(false), &mut |_| {}).unwrap();
        assert_eq!(r.format, Detected::Mime);
        assert_eq!(r.files, vec![tmp.path().join("informe.pdf"), tmp.path().join("fuera.png")], "la ruta declarada se queda en el nombre");
        assert_eq!(fs::read(tmp.path().join("informe.pdf")).unwrap(), b"%PDF-1.4\n");
        assert_eq!(fs::read(tmp.path().join("fuera.png")).unwrap(), [0x89, b'P', b'N', b'G']);

        let loose = tmp.path().join("suelto.b64");
        fs::write(&loose, "aG9sYSBtdW5kbw==\n").unwrap();
        let r = decode_file(&loose, tmp.path(), false, &AtomicBool::new(false), &mut |_| {}).unwrap();
        assert_eq!((r.format, r.files.clone()), (Detected::Base64, vec![tmp.path().join("suelto")]));
        assert_eq!(fs::read(&r.files[0]).unwrap(), b"hola mundo");
    }

    #[test]
    fn nombres_peligrosos_existentes_y_basura_no_dejan_nada() {
        let tmp = tempfile::tempdir().unwrap();
        let evil = tmp.path().join("malo.uue");
        fs::write(&evil, "begin 644 ../../etc/passwd\n#0V%T\n`\nend\n").unwrap();
        let r = decode_file(&evil, tmp.path(), false, &AtomicBool::new(false), &mut |_| {}).unwrap();
        assert_eq!(r.files, vec![tmp.path().join("passwd")]);
        assert_eq!(decode_file(&evil, tmp.path(), false, &AtomicBool::new(false), &mut |_| {}), Err(ToolError::AlreadyExists));
        assert!(decode_file(&evil, tmp.path(), true, &AtomicBool::new(false), &mut |_| {}).is_ok());

        let cut = tmp.path().join("cortado.uue");
        fs::write(&cut, "begin 644 trozo.bin\nM86)C9&5F9VAI:FML;6YO<'%R<W1U=G=X>7HQ,C,T-38W.#DP86)C9&5F9VAI\n").unwrap();
        assert_eq!(decode_file(&cut, tmp.path(), false, &AtomicBool::new(false), &mut |_| {}), Err(ToolError::Invalid("bad_encoding")));
        assert!(!tmp.path().join("trozo.bin").exists());

        let plain = tmp.path().join("texto.txt");
        fs::write(&plain, "esto no es nada codificado\n").unwrap();
        assert_eq!(decode_file(&plain, tmp.path(), false, &AtomicBool::new(false), &mut |_| {}), Err(ToolError::Invalid("nothing_to_decode")));
        let names: Vec<_> = fs::read_dir(tmp.path()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert!(!names.iter().any(|n| n.ends_with(".duxpart")), "{names:?}");
    }

    fn binhex_encode(name: &str, fork: &[u8]) -> String {
        let mut raw = vec![name.len() as u8];
        raw.extend(name.as_bytes());
        raw.push(0);
        raw.extend(b"TEXTttxt");
        raw.extend([0, 0]);
        raw.extend((fork.len() as u32).to_be_bytes());
        raw.extend(0u32.to_be_bytes());
        let hcrc = crc16(&[0, 0], crc16(&raw, 0));
        raw.extend(hcrc.to_be_bytes());
        raw.extend(fork);
        raw.extend(crc16(&[0, 0], crc16(fork, 0)).to_be_bytes());
        raw.extend(crc16(&[0, 0], 0).to_be_bytes());
        let mut rle = Vec::new();
        for &b in &raw {
            rle.push(b);
            if b == 0x90 {
                rle.push(0);
            }
        }
        let mut text = String::from("(This file must be converted with BinHex 4.0)\n:");
        let mut bits = 0u32;
        let mut n = 0;
        for &b in &rle {
            bits = (bits << 8) | b as u32;
            n += 8;
            while n >= 6 {
                n -= 6;
                text.push(HQX[((bits >> n) & 63) as usize] as char);
            }
        }
        if n > 0 {
            text.push(HQX[((bits << (6 - n)) & 63) as usize] as char);
        }
        text.push(':');
        text
    }

    #[test]
    fn binhex_saca_la_parte_de_datos_y_comprueba_los_crc() {
        let tmp = tempfile::tempdir().unwrap();
        let fork: Vec<u8> = (0..1000u32).map(|i| if i % 50 < 20 { 0x90 } else { i as u8 }).collect();
        let hqx = tmp.path().join("doc.hqx");
        fs::write(&hqx, binhex_encode("Léeme", &fork)).unwrap();
        let r = decode_file(&hqx, tmp.path(), false, &AtomicBool::new(false), &mut |_| {}).unwrap();
        assert_eq!(r.format, Detected::BinHex);
        assert_eq!(fs::read(&r.files[0]).unwrap(), fork);

        let mut broken = binhex_encode("roto", b"datos de prueba");
        let at = broken.find(':').unwrap() + 30;
        broken.replace_range(at..at + 1, if &broken[at..at + 1] == "A" { "B" } else { "A" });
        let bad = tmp.path().join("roto.hqx");
        fs::write(&bad, broken).unwrap();
        assert!(decode_file(&bad, tmp.path(), false, &AtomicBool::new(false), &mut |_| {}).is_err());
        assert!(!tmp.path().join("roto").exists());
    }
}
