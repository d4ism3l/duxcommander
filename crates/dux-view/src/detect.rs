//! Tipo de un fichero por su firma y su contenido, nunca por la extensión.
//!
//! SVG no tiene firma propia aquí a propósito: es XML que puede llevar guiones y referencias
//! externas, así que se clasifica como texto y se sugiere `text/plain` para que la interfaz no
//! lo dibuje.

use std::path::Path;

use crate::encoding::{detect_encoding, detect_line_ending, looks_binary};
use crate::img::ImageFormat;
use crate::io::Source;
use crate::{Limits, LineEnding, TextEncoding, ViewError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    Empty,
    Text {
        encoding: TextEncoding,
        bom: bool,
        /// Finales de línea vistos en la muestra inicial.
        line_ending: LineEnding,
    },
    Binary,
    /// Imagen de un formato que `thumbnail` sabe decodificar.
    Image(ImageFormat),
    Audio,
    Video,
    Pdf,
    Archive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Detected {
    pub kind: FileKind,
    pub size: u64,
    /// Tipo MIME sugerido. Es una pista para la interfaz, no una garantía sobre el contenido.
    pub mime: &'static str,
}

/// Clasifica un fichero leyendo solo sus primeros `Limits::sniff_bytes` bytes.
pub fn detect(path: &Path, limits: &Limits) -> Result<Detected, ViewError> {
    let src = Source::open(path)?;
    let size = src.len()?;
    let head = src.read_vec(0, limits.sniff())?;
    if head.is_empty() {
        return Ok(Detected {
            kind: FileKind::Empty,
            size,
            mime: "application/x-empty",
        });
    }
    if let Some((kind, mime)) = signature(&head) {
        return Ok(Detected { kind, size, mime });
    }
    let complete = head.len() as u64 >= size;
    let guess = detect_encoding(&head, complete);
    let body = &head[guess.bom_len..];
    if looks_binary(body, guess.encoding) {
        return Ok(Detected {
            kind: FileKind::Binary,
            size,
            mime: "application/octet-stream",
        });
    }
    let kind = FileKind::Text {
        encoding: guess.encoding,
        bom: guess.bom_len > 0,
        line_ending: detect_line_ending(body, guess.encoding, complete),
    };
    Ok(Detected {
        kind,
        size,
        mime: "text/plain",
    })
}

fn at(head: &[u8], offset: usize, sig: &[u8]) -> bool {
    head.get(offset..offset + sig.len()) == Some(sig)
}

fn contains(head: &[u8], needle: &[u8]) -> bool {
    memchr::memmem::find(head, needle).is_some()
}

/// Formato de imagen admitido según la firma.
pub(crate) fn image_format(h: &[u8]) -> Option<ImageFormat> {
    if at(h, 0, &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some(ImageFormat::Png)
    } else if at(h, 0, &[0xFF, 0xD8, 0xFF]) {
        Some(ImageFormat::Jpeg)
    } else if at(h, 0, b"GIF87a") || at(h, 0, b"GIF89a") {
        Some(ImageFormat::Gif)
    } else if at(h, 0, b"RIFF") && at(h, 8, b"WEBP") {
        Some(ImageFormat::WebP)
    } else if at(h, 0, b"BM")
        && at(h, 6, &[0, 0, 0, 0])
        && matches!(h.get(14), Some(12 | 40 | 52 | 56 | 64 | 108 | 124))
    {
        Some(ImageFormat::Bmp)
    } else if at(h, 0, &[0, 0, 1, 0]) && h.len() >= 22 && (h[4] != 0 || h[5] != 0) && h[9] == 0 {
        Some(ImageFormat::Ico)
    } else {
        None
    }
}

/// Cabecera de un fotograma de audio MPEG (capas II y III) o de AAC en ADTS.
fn mpeg_audio(h: &[u8]) -> Option<&'static str> {
    let (&b0, &b1, &b2) = (h.first()?, h.get(1)?, h.get(2)?);
    if b0 != 0xFF {
        return None;
    }
    if b1 & 0xF6 == 0xF0 && (b2 >> 2) & 0x0F < 13 {
        return Some("audio/aac");
    }
    let version = (b1 >> 3) & 3;
    let layer = (b1 >> 1) & 3;
    let bitrate = b2 >> 4;
    let rate = (b2 >> 2) & 3;
    let frame = b1 & 0xE0 == 0xE0
        && version != 1
        && matches!(layer, 1 | 2)
        && !matches!(bitrate, 0 | 15)
        && rate != 3;
    frame.then_some("audio/mpeg")
}

fn signature(h: &[u8]) -> Option<(FileKind, &'static str)> {
    use FileKind::{Archive, Audio, Binary, Pdf, Video};
    if let Some(format) = image_format(h) {
        return Some((FileKind::Image(format), format.mime()));
    }
    if at(h, 0, b"%PDF-") {
        return Some((Pdf, "application/pdf"));
    }
    if at(h, 0, b"RIFF") {
        if at(h, 8, b"WAVE") {
            return Some((Audio, "audio/wav"));
        }
        if at(h, 8, b"AVI ") {
            return Some((Video, "video/x-msvideo"));
        }
    }
    if at(h, 4, b"ftyp") {
        return Some(match h.get(8..12) {
            Some(b"M4A " | b"M4B " | b"M4P ") => (Audio, "audio/mp4"),
            Some(b"avif" | b"avis") => (Binary, "image/avif"),
            Some(b"heic" | b"heix" | b"hevc" | b"mif1" | b"msf1") => (Binary, "image/heif"),
            Some(b"qt  ") => (Video, "video/quicktime"),
            _ => (Video, "video/mp4"),
        });
    }
    if at(h, 0, &[0x1A, 0x45, 0xDF, 0xA3]) {
        let webm = contains(&h[..h.len().min(64)], b"webm");
        return Some((
            Video,
            if webm {
                "video/webm"
            } else {
                "video/x-matroska"
            },
        ));
    }
    if at(h, 0, b"OggS") {
        let video = contains(&h[..h.len().min(64)], b"theora");
        return Some(if video {
            (Video, "video/ogg")
        } else {
            (Audio, "audio/ogg")
        });
    }
    if at(h, 0, b"FORM") && (at(h, 8, b"AIFF") || at(h, 8, b"AIFC")) {
        return Some((Audio, "audio/aiff"));
    }
    if at(h, 257, b"ustar") {
        return Some((Archive, "application/x-tar"));
    }
    const TABLE: &[(&[u8], FileKind, &str)] = &[
        (&[0x00, 0x00, 0x01, 0xBA], Video, "video/mpeg"),
        (&[0x00, 0x00, 0x01, 0xB3], Video, "video/mpeg"),
        (b"FLV\x01", Video, "video/x-flv"),
        (
            &[0x30, 0x26, 0xB2, 0x75, 0x8E, 0x66, 0xCF, 0x11],
            Video,
            "video/x-ms-asf",
        ),
        (b"fLaC", Audio, "audio/flac"),
        (b"ID3", Audio, "audio/mpeg"),
        (b"MThd", Audio, "audio/midi"),
        (b"#!AMR", Audio, "audio/amr"),
        (b"PK\x03\x04", Archive, "application/zip"),
        (b"PK\x05\x06", Archive, "application/zip"),
        (b"PK\x07\x08", Archive, "application/zip"),
        (&[0x1F, 0x8B], Archive, "application/gzip"),
        (&[0x1F, 0x9D], Archive, "application/x-compress"),
        (b"BZh", Archive, "application/x-bzip2"),
        (
            &[0xFD, b'7', b'z', b'X', b'Z', 0x00],
            Archive,
            "application/x-xz",
        ),
        (
            &[b'7', b'z', 0xBC, 0xAF, 0x27, 0x1C],
            Archive,
            "application/x-7z-compressed",
        ),
        (b"Rar!\x1A\x07", Archive, "application/vnd.rar"),
        (&[0x28, 0xB5, 0x2F, 0xFD], Archive, "application/zstd"),
        (&[0x04, 0x22, 0x4D, 0x18], Archive, "application/x-lz4"),
        (b"MSCF", Archive, "application/vnd.ms-cab-compressed"),
        (b"LZIP", Archive, "application/x-lzip"),
    ];
    if let Some(&(_, kind, mime)) = TABLE.iter().find(|(sig, _, _)| at(h, 0, sig)) {
        return Some((kind, mime));
    }
    mpeg_audio(h).map(|mime| (Audio, mime))
}
