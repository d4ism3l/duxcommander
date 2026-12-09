//! Dimensiones y miniaturas de imágenes rasterizadas.
//!
//! El formato se decide por la firma del fichero y solo se admiten PNG, JPEG, GIF, WebP, BMP e
//! ICO; SVG nunca llega al decodificador. Las dimensiones se leen de la cabecera y se comprueban
//! contra `Limits` antes de decodificar un solo píxel, y el decodificador trabaja además con un
//! tope de memoria, de modo que una imagen que declara 100000×100000 se rechaza sin reservar
//! nada en función de ese tamaño.

use std::io::{BufReader, Cursor, Seek, SeekFrom};
use std::path::Path;

use image::{ImageError, ImageReader};

use crate::detect::image_format;
use crate::io::Source;
use crate::{Limits, ViewError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    Png,
    Jpeg,
    Gif,
    WebP,
    Bmp,
    Ico,
}

impl ImageFormat {
    pub fn mime(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Gif => "image/gif",
            Self::WebP => "image/webp",
            Self::Bmp => "image/bmp",
            Self::Ico => "image/x-icon",
        }
    }

    fn codec(self) -> image::ImageFormat {
        match self {
            Self::Png => image::ImageFormat::Png,
            Self::Jpeg => image::ImageFormat::Jpeg,
            Self::Gif => image::ImageFormat::Gif,
            Self::WebP => image::ImageFormat::WebP,
            Self::Bmp => image::ImageFormat::Bmp,
            Self::Ico => image::ImageFormat::Ico,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageInfo {
    pub width: u32,
    pub height: u32,
    pub format: ImageFormat,
}

fn convert(e: ImageError) -> ViewError {
    match e {
        ImageError::Limits(_) => ViewError::ImageTooLarge,
        ImageError::Unsupported(_) => ViewError::UnsupportedImage,
        ImageError::IoError(e) if e.kind() != std::io::ErrorKind::UnexpectedEof => e.into(),
        _ => ViewError::InvalidImage,
    }
}

fn reader(
    src: &Source,
    format: ImageFormat,
) -> Result<ImageReader<BufReader<&std::fs::File>>, ViewError> {
    let mut file = src.file();
    file.seek(SeekFrom::Start(0))?;
    Ok(ImageReader::with_format(
        BufReader::new(file),
        format.codec(),
    ))
}

fn info_of(src: &Source, limits: &Limits) -> Result<ImageInfo, ViewError> {
    let head = src.read_vec(0, 64)?;
    let format = image_format(&head).ok_or(ViewError::UnsupportedImage)?;
    let (width, height) = reader(src, format)?.into_dimensions().map_err(convert)?;
    let max = limits.max_image_dimension;
    let pixels = u64::from(width) * u64::from(height);
    if width > max || height > max || pixels > limits.max_image_pixels {
        return Err(ViewError::ImageTooLarge);
    }
    if width == 0 || height == 0 {
        return Err(ViewError::InvalidImage);
    }
    Ok(ImageInfo {
        width,
        height,
        format,
    })
}

/// Formato y dimensiones leyendo solo la cabecera. Falla con `unsupported_image` si la firma
/// no es de un formato admitido y con `image_too_large` si las dimensiones declaradas superan
/// los límites.
pub fn image_info(path: &Path, limits: &Limits) -> Result<ImageInfo, ViewError> {
    info_of(&Source::open(path)?, limits)
}

/// Miniatura en PNG que cabe en un cuadrado de `max_px` (tope `Limits::max_thumbnail_px`),
/// conservando la proporción. Una imagen más pequeña no se amplía. De un GIF o un WebP
/// animados se usa el primer fotograma.
pub fn thumbnail(path: &Path, max_px: u32, limits: &Limits) -> Result<Vec<u8>, ViewError> {
    let src = Source::open(path)?;
    let info = info_of(&src, limits)?;
    let mut reader = reader(&src, info.format)?;
    let mut caps = image::Limits::default();
    caps.max_image_width = Some(limits.max_image_dimension);
    caps.max_image_height = Some(limits.max_image_dimension);
    caps.max_alloc = Some(limits.max_image_alloc);
    reader.limits(caps);
    let img = reader.decode().map_err(convert)?;
    let max = max_px.clamp(1, limits.max_thumbnail_px.max(1));
    let img = if img.width() > max || img.height() > max {
        img.thumbnail(max, max)
    } else {
        img
    };
    let mut out = Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png)
        .map_err(convert)?;
    Ok(out.into_inner())
}
