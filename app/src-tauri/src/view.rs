//! Visor de ficheros: la interfaz pide líneas o filas hexadecimales por páginas y el fichero se
//! lee en Rust. El contenido es no confiable: solo viajan texto ya saneado y miniaturas PNG.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use base64::Engine;
use dux_view::{Direction, FileKind, HexDoc, Limits, Pattern, TextDoc, TextEncoding};
use serde::Serialize;

const MAX_OPEN: usize = 16;

pub struct View {
    pub path: PathBuf,
    pub text: Arc<TextDoc>,
    pub hex: HexDoc,
    cancel: Arc<AtomicBool>,
    /// Copia temporal extraída de un comprimido; se borra al cerrar el visor.
    temp: Option<PathBuf>,
}

impl Drop for View {
    fn drop(&mut self) {
        if let Some(temp) = &self.temp {
            let _ = std::fs::remove_file(temp);
        }
    }
}

#[derive(Default)]
pub struct Views {
    next: AtomicU64,
    open: Mutex<HashMap<u64, Arc<View>>>,
}

#[derive(Debug, Serialize)]
pub struct ViewInfo {
    pub id: u64,
    pub name: String,
    pub path: String,
    pub size: u64,
    pub kind: &'static str,
    pub mime: &'static str,
    pub encoding: &'static str,
}

#[derive(Debug, Serialize)]
pub struct LineDto {
    pub n: u64,
    pub text: String,
    pub truncated: bool,
}

#[derive(Debug, Serialize)]
pub struct LinesDto {
    pub lines: Vec<LineDto>,
    pub line_count: u64,
    pub complete: bool,
}

#[derive(Debug, Serialize)]
pub struct HexRowDto {
    pub offset: u64,
    pub hex: String,
    pub ascii: String,
}

#[derive(Debug, Serialize)]
pub struct MatchDto {
    pub offset: u64,
    pub len: u64,
    pub line: Option<u64>,
}

fn kind_name(kind: &FileKind) -> &'static str {
    match kind {
        FileKind::Empty | FileKind::Text { .. } => "text",
        FileKind::Image(_) => "image",
        FileKind::Binary => "binary",
        FileKind::Audio => "audio",
        FileKind::Video => "video",
        FileKind::Pdf => "pdf",
        FileKind::Archive => "archive",
    }
}

impl Views {
    /// Abre un fichero y empieza a indexar sus líneas en un hilo aparte.
    pub fn open(&self, path: &Path, encoding: Option<&str>) -> Result<ViewInfo, String> {
        self.open_as(path, encoding, None)
    }

    /// Como `open`, mostrando `shown` como ruta y tratando `path` como temporal propio.
    pub fn open_as(&self, path: &Path, encoding: Option<&str>, shown: Option<&Path>) -> Result<ViewInfo, String> {
        let limits = Limits::default();
        let detected = dux_view::detect(path, &limits).map_err(|e| e.code())?;
        let forced = match encoding {
            Some(label) if !label.is_empty() => Some(TextEncoding::from_label(label).ok_or("unsupported_encoding")?),
            _ => None,
        };
        let text = Arc::new(TextDoc::open(path, forced, Limits::default()).map_err(|e| e.code())?);
        let hex = HexDoc::open(path, Limits::default()).map_err(|e| e.code())?;
        let cancel = Arc::new(AtomicBool::new(false));

        let (doc, stop) = (text.clone(), cancel.clone());
        std::thread::spawn(move || {
            let _ = doc.build_index(&stop, &mut |_| {});
        });

        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let info = ViewInfo {
            id,
            name: shown.unwrap_or(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            path: shown.unwrap_or(path).to_string_lossy().into_owned(),
            size: detected.size,
            kind: kind_name(&detected.kind),
            mime: detected.mime,
            encoding: text.encoding().name(),
        };
        let mut open = self.open.lock().unwrap();
        if open.len() >= MAX_OPEN {
            if let Some(oldest) = open.keys().min().copied() {
                if let Some(view) = open.remove(&oldest) {
                    view.cancel.store(true, Ordering::Relaxed);
                }
            }
        }
        let temp = shown.map(|_| path.to_path_buf());
        open.insert(id, Arc::new(View { path: path.to_path_buf(), text, hex, cancel, temp }));
        Ok(info)
    }

    pub fn get(&self, id: u64) -> Result<Arc<View>, String> {
        self.open.lock().unwrap().get(&id).cloned().ok_or_else(|| "view_gone".to_owned())
    }

    pub fn close(&self, id: u64) {
        if let Some(view) = self.open.lock().unwrap().remove(&id) {
            view.cancel.store(true, Ordering::Relaxed);
        }
    }
}

pub fn lines(view: &View, first: u64, count: usize) -> Result<LinesDto, String> {
    let rows = view.text.read_lines(first, count).map_err(|e| e.code())?;
    let progress = view.text.index_progress().map_err(|e| e.code())?;
    Ok(LinesDto {
        lines: rows.into_iter().map(|l| LineDto { n: l.number, text: l.text, truncated: l.truncated }).collect(),
        line_count: progress.lines,
        complete: progress.complete,
    })
}

pub fn hex(view: &View, offset: u64, len: usize) -> Result<Vec<HexRowDto>, String> {
    let rows = view.hex.read_hex(offset, len).map_err(|e| e.code())?;
    Ok(rows.into_iter().map(|r| HexRowDto { offset: r.offset, hex: r.hex, ascii: r.ascii }).collect())
}

/// Busca desde `from` (desplazamiento en bytes). En modo hexadecimal el patrón es `DE AD BE EF`.
pub fn search(view: &View, pattern: &str, regex: bool, case_sensitive: bool, hex_mode: bool, from: u64, backward: bool) -> Result<Option<MatchDto>, String> {
    let limits = Limits::default();
    let direction = if backward { Direction::Backward } else { Direction::Forward };
    let never = AtomicBool::new(false);
    if hex_mode {
        let pattern = Pattern::hex(pattern, &limits).map_err(|e| e.code())?;
        let found = view.hex.search(&pattern, from, direction, &never, &mut |_| {}).map_err(|e| e.code())?;
        return Ok(found.map(|m| MatchDto { offset: m.offset, len: m.len, line: None }));
    }
    let pattern = Pattern::text(pattern, regex, case_sensitive, &limits).map_err(|e| e.code())?;
    let found = view.text.search(&pattern, from, direction, &never, &mut |_| {}).map_err(|e| e.code())?;
    Ok(found.map(|m| MatchDto { offset: m.offset, len: m.len, line: m.position.map(|p| p.line) }))
}

/// Tope de lo que se lee entero para mostrarlo con formato (Markdown, tabla, JSON).
const FULL_TEXT_LIMIT: usize = 4 * 1024 * 1024;

#[derive(Debug, Serialize)]
pub struct FullTextDto {
    pub text: String,
    pub truncated: bool,
}

/// El texto entero del fichero, hasta `FULL_TEXT_LIMIT` bytes.
pub fn full_text(view: &View) -> Result<FullTextDto, String> {
    let (text, truncated) = view.text.read_all(FULL_TEXT_LIMIT).map_err(|e| e.code())?;
    Ok(FullTextDto { text, truncated })
}

/// El fichero como Markdown ya convertido a HTML saneado; el campo `text` lleva el HTML.
pub fn markdown(view: &View) -> Result<FullTextDto, String> {
    let (text, truncated) = view.text.read_all(FULL_TEXT_LIMIT).map_err(|e| e.code())?;
    let html = match dux_sandbox::call_code(&dux_sandbox::Request::Markdown { text }, &std::sync::atomic::AtomicBool::new(false), &mut |_| {})? {
        dux_sandbox::Reply::Html(html) => html,
        _ => return Err(dux_archive::ArchiveError::Crashed.code()),
    };
    Ok(FullTextDto { text: html, truncated })
}

#[derive(Debug, Serialize)]
pub struct PictureDto {
    pub url: String,
    pub width: u32,
    pub height: u32,
    pub shown_width: u32,
    pub shown_height: u32,
    pub format: String,
}

/// Una imagen que tumba o atasca al proceso auxiliar se trata como imagen no válida.
fn image_error(code: String) -> String {
    match code.as_str() {
        "archive_crashed" | "archive_timeout" => "invalid_image".to_owned(),
        _ => code,
    }
}

/// Copia PNG reducida como URL `data:`, con las dimensiones del original; la imagen original
/// nunca llega al webview.
pub fn image_data_url(view: &View, max_px: u32) -> Result<PictureDto, String> {
    let work = tempfile::Builder::new().prefix("dux-view-").tempdir().map_err(|e| dux_view::ViewError::from(e).code())?;
    let out = work.path().join("imagen.png");
    let request = dux_sandbox::Request::Image { path: view.path.clone(), max_px, purpose: dux_sandbox::ImagePurpose::View, out: out.clone() };
    let dux_sandbox::Reply::Image(pic) = dux_sandbox::call_code(&request, &std::sync::atomic::AtomicBool::new(false), &mut |_| {}).map_err(image_error)? else {
        return Err("invalid_image".to_owned());
    };
    let png = std::fs::read(&out).map_err(|e| dux_view::ViewError::from(e).code())?;
    Ok(PictureDto {
        url: format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(&png)),
        width: pic.width,
        height: pic.height,
        shown_width: pic.shown_width,
        shown_height: pic.shown_height,
        format: pic.mime,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn wait_index(view: &View) {
        let start = Instant::now();
        while !view.text.index_progress().unwrap().complete && start.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn abre_un_texto_lo_pagina_lo_vuelca_en_hex_y_busca() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("nota.txt");
        std::fs::write(&path, "uno\ndos\ntres con aguja\ncuatro\n").unwrap();
        let views = Views::default();
        let info = views.open(&path, None).unwrap();
        assert_eq!((info.kind, info.name.as_str(), info.size), ("text", "nota.txt", 30));
        let view = views.get(info.id).unwrap();
        wait_index(&view);

        let page = lines(&view, 1, 2).unwrap();
        assert_eq!((page.line_count, page.complete), (4, true));
        assert_eq!(page.lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(), ["dos", "tres con aguja"]);

        let rows = hex(&view, 0, 16).unwrap();
        assert_eq!(rows[0].offset, 0);
        assert!(rows[0].hex.to_lowercase().starts_with("75 6e 6f"));

        let found = search(&view, "AGUJA", false, false, false, 0, false).unwrap().unwrap();
        assert_eq!((found.offset, found.line), (17, Some(2)));
        assert!(search(&view, "AGUJA", false, true, false, 0, false).unwrap().is_none());
        assert_eq!(search(&view, "64 6f 73", false, false, true, 0, false).unwrap().unwrap().offset, 4);
        assert_eq!(search(&view, "([", true, false, false, 0, false).err(), Some("invalid_pattern".to_owned()));

        views.close(info.id);
        assert!(views.get(info.id).is_err());
    }

    #[test]
    fn una_imagen_viaja_como_miniatura_png_y_un_svg_se_trata_como_texto() {
        let tmp = tempfile::tempdir().unwrap();
        let png = tmp.path().join("p.png");
        image::RgbImage::from_pixel(40, 20, image::Rgb([200, 30, 30])).save(&png).unwrap();
        let svg = tmp.path().join("v.svg");
        std::fs::write(&svg, "<svg xmlns='http://www.w3.org/2000/svg'><script>alert(1)</script></svg>").unwrap();

        let views = Views::default();
        let image = views.open(&png, None).unwrap();
        assert_eq!(image.kind, "image");
        let pic = image_data_url(&views.get(image.id).unwrap(), 16).unwrap();
        assert!(pic.url.starts_with("data:image/png;base64,iVBOR"));
        assert_eq!((pic.width, pic.height, pic.shown_width, pic.shown_height), (40, 20, 16, 8));

        let vector = views.open(&svg, None).unwrap();
        assert_eq!(vector.kind, "text");
        assert!(image_data_url(&views.get(vector.id).unwrap(), 16).is_err());
    }
}
