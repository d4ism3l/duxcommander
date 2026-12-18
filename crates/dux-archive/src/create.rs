//! Creación de comprimidos a partir de rutas del disco.
//!
//! Los enlaces simbólicos nunca se siguen: se guardan como enlaces (ZIP y TAR) o se omiten
//! (7z). El comprimido se escribe en un temporal junto al destino y se renombra al terminar.

use std::fs::{self, File, Metadata};
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

use crate::time::{civil_from_secs, system_to_ms};
use crate::{ArchiveError, Outcome, Progress, io_code};

const EMIT_EVERY: u64 = 256 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum CreateFormat {
    Zip,
    SevenZ,
    Tar,
    TarGz,
    TarBz2,
    TarXz,
    TarZst,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CreateOptions {
    pub format: CreateFormat,
    /// De 0 (sin comprimir o lo más rápido) a 9; `None` deja el valor habitual del formato.
    pub level: Option<u32>,
    /// AES-256 en ZIP y 7z (en 7z cifra también los nombres). TAR no admite contraseña.
    pub password: Option<String>,
    /// Sustituir el destino si ya existe.
    pub overwrite: bool,
    /// Partir el resultado en volúmenes `.001`, `.002`… de este tamaño en bytes.
    #[serde(default)]
    pub volume_size: Option<u64>,
}

impl CreateOptions {
    pub fn new(format: CreateFormat) -> Self {
        Self { format, level: None, password: None, overwrite: false, volume_size: None }
    }
}

enum Kind {
    File,
    Dir,
    Symlink(String),
}

struct Source {
    disk: PathBuf,
    inner: String,
    kind: Kind,
    size: u64,
    mtime: Option<SystemTime>,
    mode: u32,
}

impl Source {
    fn mtime_secs(&self) -> Option<i64> {
        self.mtime.map(|time| system_to_ms(time).div_euclid(1000))
    }
}

#[cfg(unix)]
fn mode_of(meta: &Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o777
}

#[cfg(not(unix))]
fn mode_of(meta: &Metadata) -> u32 {
    if meta.is_dir() { 0o755 } else { 0o644 }
}

fn check(cancel: &AtomicBool) -> Result<(), ArchiveError> {
    if cancel.load(Ordering::Relaxed) { Err(ArchiveError::Cancelled) } else { Ok(()) }
}

/// Recorre las rutas de origen sin seguir enlaces. Los hijos de cada carpeta van ordenados
/// por nombre para que el resultado no dependa del orden del sistema de ficheros.
fn scan(sources: &[PathBuf], exclude: &[PathBuf], cancel: &AtomicBool, outcome: &mut Outcome) -> Result<Vec<Source>, ArchiveError> {
    let mut found: Vec<Source> = Vec::new();
    let mut top_names: Vec<String> = Vec::new();
    for source in sources {
        let Some(name) = source.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            outcome.fail(source.to_string_lossy(), "invalid_source");
            continue;
        };
        if top_names.contains(&name) {
            outcome.fail(source.to_string_lossy(), "duplicate_name");
            continue;
        }
        top_names.push(name.clone());
        let mut stack = vec![(source.clone(), name)];
        while let Some((disk, inner)) = stack.pop() {
            check(cancel)?;
            if std::path::absolute(&disk).is_ok_and(|full| exclude.contains(&full)) {
                continue;
            }
            let meta = match fs::symlink_metadata(&disk) {
                Ok(meta) => meta,
                Err(e) => {
                    outcome.fail(disk.to_string_lossy(), io_code(&e));
                    continue;
                }
            };
            let kind = if meta.file_type().is_symlink() {
                match fs::read_link(&disk) {
                    Ok(target) => Kind::Symlink(target.to_string_lossy().into_owned()),
                    Err(e) => {
                        outcome.fail(disk.to_string_lossy(), io_code(&e));
                        continue;
                    }
                }
            } else if meta.is_dir() {
                match read_children(&disk) {
                    Ok(children) => {
                        for child in children.into_iter().rev() {
                            let child_inner = format!("{inner}/{}", child.to_string_lossy());
                            stack.push((disk.join(&child), child_inner));
                        }
                    }
                    Err(e) => outcome.fail(disk.to_string_lossy(), io_code(&e)),
                }
                Kind::Dir
            } else if meta.is_file() {
                Kind::File
            } else {
                outcome.fail(disk.to_string_lossy(), "special_skipped");
                continue;
            };
            let size = if matches!(kind, Kind::File) { meta.len() } else { 0 };
            found.push(Source { disk, inner, kind, size, mtime: meta.modified().ok(), mode: mode_of(&meta) });
        }
    }
    Ok(found)
}

fn read_children(dir: &Path) -> std::io::Result<Vec<std::ffi::OsString>> {
    let mut names = Vec::new();
    for child in fs::read_dir(dir)? {
        names.push(child?.file_name());
    }
    names.sort();
    Ok(names)
}

/// Lee un fichero de origen avisando del progreso; al cancelar corta la lectura.
struct Tracked<'a> {
    file: File,
    left: u64,
    cancel: &'a AtomicBool,
    cancelled: &'a mut bool,
    progress: &'a mut Progress,
    last_emit: &'a mut u64,
    report: &'a mut dyn FnMut(&Progress),
}

impl Read for Tracked<'_> {
    /// Entrega exactamente los bytes que tenía el fichero al abrirlo: si crece se corta ahí y
    /// si mengua es un error, porque TAR ya escribió el tamaño en la cabecera.
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.cancel.load(Ordering::Relaxed) {
            *self.cancelled = true;
            return Err(std::io::Error::other("cancelled"));
        }
        let want = self.left.min(buf.len() as u64) as usize;
        if want == 0 {
            return Ok(0);
        }
        let n = self.file.read(&mut buf[..want])?;
        if n == 0 {
            return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof));
        }
        self.left -= n as u64;
        self.progress.bytes_done += n as u64;
        if self.progress.bytes_done - *self.last_emit >= EMIT_EVERY {
            *self.last_emit = self.progress.bytes_done;
            (self.report)(self.progress);
        }
        Ok(n)
    }
}

trait Packer {
    fn dir(&mut self, source: &Source) -> std::io::Result<()>;
    /// `Ok(false)` si el formato no guarda enlaces.
    fn symlink(&mut self, source: &Source, target: &str) -> std::io::Result<bool>;
    fn file(&mut self, source: &Source, size: u64, reader: &mut dyn Read) -> std::io::Result<()>;
    fn finish(self: Box<Self>) -> std::io::Result<()>;
}

fn other(e: impl std::fmt::Display) -> std::io::Error {
    std::io::Error::other(e.to_string())
}

struct ZipPacker {
    writer: zip::ZipWriter<BufWriter<File>>,
    level: Option<u32>,
    password: Option<String>,
}

impl ZipPacker {
    fn options<'k>(level: Option<u32>, password: Option<&'k str>, source: &Source, size: u64) -> std::io::Result<zip::write::FullFileOptions<'k, 'static>> {
        let method = if level == Some(0) { zip::CompressionMethod::Stored } else { zip::CompressionMethod::Deflated };
        let mut options = zip::write::SimpleFileOptions::default().compression_method(method).unix_permissions(source.mode).large_file(size >= 0xffff_0000);
        if method == zip::CompressionMethod::Deflated {
            options = options.compression_level(level.map(|l| i64::from(l.min(9))));
        }
        let secs = source.mtime_secs();
        if let Some(secs) = secs {
            let (year, month, day, hour, minute, second) = civil_from_secs(secs);
            if let Some(stamp) = u16::try_from(year).ok().and_then(|y| zip::DateTime::from_date_and_time(y, month, day, hour, minute, second).ok()) {
                options = options.last_modified_time(stamp);
            }
        }
        let mut options = match password {
            Some(password) => options.with_aes_encryption(zip::AesMode::Aes256, password).into_full_options(),
            None => options.into_full_options(),
        };
        if let Some(secs) = secs.and_then(|s| u32::try_from(s).ok()) {
            options = options.with_extended_timestamp(Some(secs), None, None).map_err(other)?;
        }
        Ok(options)
    }
}

impl Packer for ZipPacker {
    fn dir(&mut self, source: &Source) -> std::io::Result<()> {
        let options = Self::options(self.level, None, source, 0)?;
        self.writer.add_directory(source.inner.as_str(), options).map_err(other)
    }

    fn symlink(&mut self, source: &Source, target: &str) -> std::io::Result<bool> {
        let options = Self::options(self.level, self.password.as_deref(), source, 0)?;
        self.writer.add_symlink(source.inner.as_str(), target, options).map_err(other)?;
        Ok(true)
    }

    fn file(&mut self, source: &Source, size: u64, reader: &mut dyn Read) -> std::io::Result<()> {
        let options = Self::options(self.level, self.password.as_deref(), source, size)?;
        self.writer.start_file(source.inner.as_str(), options).map_err(other)?;
        std::io::copy(reader, &mut self.writer)?;
        Ok(())
    }

    fn finish(self: Box<Self>) -> std::io::Result<()> {
        self.writer.finish().map_err(other)?.flush()
    }
}

struct SevenZPacker {
    writer: sevenz_rust2::ArchiveWriter<BufWriter<File>>,
}

impl SevenZPacker {
    fn entry(source: &Source, mut entry: sevenz_rust2::ArchiveEntry) -> sevenz_rust2::ArchiveEntry {
        if let Some(stamp) = source.mtime.and_then(|time| sevenz_rust2::NtTime::try_from(time).ok()) {
            entry.has_last_modified_date = true;
            entry.last_modified_date = stamp;
        }
        entry
    }
}

impl Packer for SevenZPacker {
    fn dir(&mut self, source: &Source) -> std::io::Result<()> {
        let entry = Self::entry(source, sevenz_rust2::ArchiveEntry::new_directory(&source.inner));
        self.writer.push_archive_entry(entry, None::<&mut dyn Read>).map(|_| ()).map_err(other)
    }

    fn symlink(&mut self, _source: &Source, _target: &str) -> std::io::Result<bool> {
        Ok(false)
    }

    fn file(&mut self, source: &Source, _size: u64, reader: &mut dyn Read) -> std::io::Result<()> {
        let entry = Self::entry(source, sevenz_rust2::ArchiveEntry::new_file(&source.inner));
        self.writer.push_archive_entry(entry, Some(reader)).map(|_| ()).map_err(other)
    }

    fn finish(self: Box<Self>) -> std::io::Result<()> {
        self.writer.finish()?.flush()
    }
}

enum Encoder {
    Plain(BufWriter<File>),
    Gz(flate2::write::GzEncoder<BufWriter<File>>),
    Bz2(bzip2::write::BzEncoder<BufWriter<File>>),
    Xz(lzma_rust2::XzWriter<BufWriter<File>>),
    Zst(zstd::stream::write::Encoder<'static, BufWriter<File>>),
}

impl Write for Encoder {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Encoder::Plain(w) => w.write(buf),
            Encoder::Gz(w) => w.write(buf),
            Encoder::Bz2(w) => w.write(buf),
            Encoder::Xz(w) => w.write(buf),
            Encoder::Zst(w) => w.write(buf),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Encoder::Plain(w) => w.flush(),
            Encoder::Gz(w) => w.flush(),
            Encoder::Bz2(w) => w.flush(),
            Encoder::Xz(w) => w.flush(),
            Encoder::Zst(w) => w.flush(),
        }
    }
}

impl Encoder {
    fn new(format: CreateFormat, level: Option<u32>, out: BufWriter<File>) -> std::io::Result<Encoder> {
        let level = level.map(|l| l.min(9));
        Ok(match format {
            CreateFormat::TarGz => Encoder::Gz(flate2::write::GzEncoder::new(out, flate2::Compression::new(level.unwrap_or(6)))),
            CreateFormat::TarBz2 => Encoder::Bz2(bzip2::write::BzEncoder::new(out, bzip2::Compression::new(level.unwrap_or(6).max(1)))),
            CreateFormat::TarXz => Encoder::Xz(lzma_rust2::XzWriter::new(out, lzma_rust2::XzOptions::with_preset(level.unwrap_or(6))).map_err(other)?),
            CreateFormat::TarZst => Encoder::Zst(zstd::stream::write::Encoder::new(out, level.map_or(3, |l| (l as i32 * 2).max(1)))?),
            _ => Encoder::Plain(out),
        })
    }

    fn finish(self) -> std::io::Result<()> {
        let mut out = match self {
            Encoder::Plain(w) => w,
            Encoder::Gz(w) => w.finish()?,
            Encoder::Bz2(w) => w.finish()?,
            Encoder::Xz(w) => w.finish().map_err(other)?,
            Encoder::Zst(w) => w.finish()?,
        };
        out.flush()
    }
}

struct TarPacker {
    builder: tar::Builder<Encoder>,
}

impl TarPacker {
    /// Sin usuario ni grupo: el comprimido no cuenta quién lo hizo.
    fn header(source: &Source, kind: tar::EntryType, size: u64) -> tar::Header {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(kind);
        header.set_size(size);
        header.set_mode(source.mode);
        header.set_uid(0);
        header.set_gid(0);
        header.set_mtime(source.mtime_secs().and_then(|s| u64::try_from(s).ok()).unwrap_or(0));
        header
    }
}

impl Packer for TarPacker {
    fn dir(&mut self, source: &Source) -> std::io::Result<()> {
        let mut header = Self::header(source, tar::EntryType::Directory, 0);
        self.builder.append_data(&mut header, format!("{}/", source.inner), std::io::empty())
    }

    fn symlink(&mut self, source: &Source, target: &str) -> std::io::Result<bool> {
        let mut header = Self::header(source, tar::EntryType::Symlink, 0);
        self.builder.append_link(&mut header, &source.inner, target)?;
        Ok(true)
    }

    fn file(&mut self, source: &Source, size: u64, reader: &mut dyn Read) -> std::io::Result<()> {
        let mut header = Self::header(source, tar::EntryType::Regular, size);
        self.builder.append_data(&mut header, &source.inner, reader)
    }

    fn finish(self: Box<Self>) -> std::io::Result<()> {
        self.builder.into_inner()?.finish()
    }
}

fn packer(options: &CreateOptions, out: BufWriter<File>) -> std::io::Result<Box<dyn Packer>> {
    let password = options.password.clone().filter(|p| !p.is_empty());
    Ok(match options.format {
        CreateFormat::Zip => Box::new(ZipPacker { writer: zip::ZipWriter::new(out), level: options.level, password }),
        CreateFormat::SevenZ => {
            let mut writer = sevenz_rust2::ArchiveWriter::new(out).map_err(other)?;
            let lzma2 = sevenz_rust2::encoder_options::Lzma2Options::from_level(options.level.unwrap_or(6).min(9));
            match password {
                Some(password) => {
                    let aes = sevenz_rust2::encoder_options::AesEncoderOptions::new(sevenz_rust2::Password::from(password.as_str()));
                    writer.set_content_methods(vec![aes.into(), lzma2.into()]);
                }
                None => {
                    writer.set_content_methods(vec![lzma2.into()]);
                }
            }
            Box::new(SevenZPacker { writer })
        }
        format => Box::new(TarPacker { builder: tar::Builder::new(Encoder::new(format, options.level, out)?) }),
    })
}

fn temp_path(dest: &Path) -> Option<PathBuf> {
    let mut name = std::ffi::OsString::from(".");
    name.push(dest.file_name()?);
    name.push(".duxpart");
    Some(dest.with_file_name(name))
}

/// Crea un comprimido con las rutas dadas; cada una entra con su nombre en la raíz y, si es
/// carpeta, con todo su contenido. Lo que no se pudo leer queda en `Outcome::errors`.
pub fn create(sources: &[PathBuf], dest: &Path, options: &CreateOptions, cancel: &AtomicBool, report: &mut dyn FnMut(&Progress)) -> Result<Outcome, ArchiveError> {
    check(cancel)?;
    let is_tar = !matches!(options.format, CreateFormat::Zip | CreateFormat::SevenZ);
    if is_tar && options.password.as_deref().is_some_and(|p| !p.is_empty()) {
        return Err(ArchiveError::UnsupportedFeature);
    }
    let tmp = temp_path(dest).ok_or(ArchiveError::NotFound)?;
    let volume_size = options.volume_size.filter(|size| *size > 0);
    if !options.overwrite && (fs::symlink_metadata(dest).is_ok() || volume_size.is_some() && fs::symlink_metadata(crate::volumes::part_path(dest, 1)).is_ok()) {
        return Err(ArchiveError::AlreadyExists);
    }
    let exclude: Vec<PathBuf> = [dest, tmp.as_path()].iter().filter_map(|p| std::path::absolute(p).ok()).collect();
    let mut outcome = Outcome::default();
    let found = scan(sources, &exclude, cancel, &mut outcome)?;
    let _ = fs::remove_file(&tmp);
    let file = File::options().write(true).create_new(true).open(&tmp)?;
    let written = write_all(&found, BufWriter::new(file), options, cancel, report, &mut outcome).and_then(|()| {
        if !options.overwrite && fs::symlink_metadata(dest).is_ok() {
            return Err(ArchiveError::AlreadyExists);
        }
        Ok(fs::rename(&tmp, dest)?)
    });
    match written {
        Ok(()) => {
            if let Some(size) = volume_size {
                crate::volumes::split_into_volumes(dest, size, options.overwrite)?;
            }
            Ok(outcome)
        }
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            Err(e)
        }
    }
}

fn write_all(
    found: &[Source],
    out: BufWriter<File>,
    options: &CreateOptions,
    cancel: &AtomicBool,
    report: &mut dyn FnMut(&Progress),
    outcome: &mut Outcome,
) -> Result<(), ArchiveError> {
    let mut packer = packer(options, out)?;
    let mut progress = Progress { entries_total: found.len() as u64, bytes_total: found.iter().map(|s| s.size).sum(), ..Progress::default() };
    let mut last_emit = 0u64;
    report(&progress);
    for source in found {
        check(cancel)?;
        progress.current = source.inner.clone();
        report(&progress);
        match &source.kind {
            Kind::Dir => {
                packer.dir(source)?;
                outcome.dirs += 1;
            }
            Kind::Symlink(target) => {
                if packer.symlink(source, target)? {
                    outcome.links += 1;
                } else {
                    outcome.fail(source.disk.to_string_lossy(), "symlink_skipped");
                }
            }
            Kind::File => match File::open(&source.disk).and_then(|file| file.metadata().map(|meta| (file, meta.len()))) {
                Ok((file, size)) => {
                    let mut cancelled = false;
                    let mut reader = Tracked { file, left: size, cancel, cancelled: &mut cancelled, progress: &mut progress, last_emit: &mut last_emit, report };
                    let packed = packer.file(source, size, &mut reader);
                    if cancelled {
                        return Err(ArchiveError::Cancelled);
                    }
                    packed?;
                    outcome.files += 1;
                    outcome.bytes += size;
                }
                Err(e) => outcome.fail(source.disk.to_string_lossy(), io_code(&e)),
            },
        }
        progress.entries_done += 1;
    }
    check(cancel)?;
    packer.finish()?;
    progress.current.clear();
    report(&progress);
    Ok(())
}
