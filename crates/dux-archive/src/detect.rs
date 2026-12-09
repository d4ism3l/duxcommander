//! Detección del formato por firma. La extensión solo se usa para desempatar un TAR vacío,
//! que no tiene firma ninguna.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use crate::{ArchiveError, Format};

const BLOCK: usize = 512;

/// Formato del fichero según sus primeros bytes. Un `.gz`, `.xz`, `.bz2` o `.zst` solo se
/// acepta si lo que lleva dentro es un TAR.
pub fn detect_format(path: &Path) -> Result<Format, ArchiveError> {
    let mut file = File::open(path)?;
    let mut head = [0u8; BLOCK];
    let n = read_up_to(&mut file, &mut head)?;
    let head = &head[..n];
    if head.starts_with(b"Rar!\x1a\x07\x01\x00") {
        return Ok(Format::Rar5);
    }
    if head.starts_with(b"Rar!\x1a\x07\x00") {
        return Ok(Format::Rar4);
    }
    if head.starts_with(b"7z\xbc\xaf\x27\x1c") {
        return Ok(Format::SevenZ);
    }
    if head.starts_with(b"PK\x03\x04") || head.starts_with(b"PK\x05\x06") || head.starts_with(b"PK\x07\x08") {
        return Ok(Format::Zip);
    }
    let wrapped = if head.starts_with(b"\x1f\x8b") {
        Some(Format::TarGz)
    } else if head.starts_with(b"BZh") {
        Some(Format::TarBz2)
    } else if head.starts_with(b"\xfd7zXZ\x00") {
        Some(Format::TarXz)
    } else if head.starts_with(b"\x28\xb5\x2f\xfd") {
        Some(Format::TarZst)
    } else {
        None
    };
    if let Some(format) = wrapped {
        let file = File::open(path)?;
        let mut inner = [0u8; BLOCK];
        let got = match crate::backend::tarc::decoder(file, format) {
            Ok(mut reader) => read_up_to(&mut reader, &mut inner).unwrap_or(0),
            Err(_) => 0,
        };
        return if is_tar_block(&inner[..got], path) { Ok(format) } else { Err(ArchiveError::UnsupportedFormat) };
    }
    if is_tar_block(head, path) { Ok(Format::Tar) } else { Err(ArchiveError::UnsupportedFormat) }
}

fn read_up_to(reader: &mut dyn Read, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
}

/// Una cabecera TAR se reconoce por su suma de comprobación, que vale para todas las
/// variantes (v7, ustar, GNU, pax). Un bloque todo a ceros es un TAR vacío solo si la
/// extensión lo dice.
fn is_tar_block(block: &[u8], path: &Path) -> bool {
    if block.len() < BLOCK {
        return false;
    }
    if block.iter().all(|b| *b == 0) {
        return has_tar_extension(path);
    }
    let stored = &block[148..156];
    let digits: Vec<u8> = stored.iter().copied().filter(|b| (b'0'..=b'7').contains(b)).collect();
    let Some(expected) = std::str::from_utf8(&digits).ok().and_then(|s| u32::from_str_radix(s, 8).ok()) else {
        return false;
    };
    let sum: u32 = block.iter().enumerate().map(|(i, b)| if (148..156).contains(&i) { 32 } else { *b as u32 }).sum();
    sum == expected
}

fn has_tar_extension(path: &Path) -> bool {
    let name = path.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    [".tar", ".tar.gz", ".tgz", ".tar.xz", ".txz", ".tar.bz2", ".tbz2", ".tbz", ".tar.zst", ".tzst"].iter().any(|ext| name.ends_with(ext))
}
