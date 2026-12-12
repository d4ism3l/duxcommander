//! Documento de texto paginado sobre un fichero de cualquier tamaño.
//!
//! Nunca se carga el fichero entero. Un índice disperso guarda el número y el desplazamiento
//! de una línea cada `index_granularity` bytes como mínimo (16 bytes por punto), y para llegar
//! a una línea concreta se lee desde el punto anterior. La línea que sigue a otra más larga que
//! esa distancia es siempre un punto del índice, así que saltar una línea de 100 MB no obliga a
//! recorrerla.
//!
//! Coste del índice: 16 bytes por cada 64 KiB de fichero con los valores por defecto (256 KiB
//! por GiB) y nunca más de `max_index_entries` puntos (16 MiB): al llegar al tope se duplica la
//! distancia entre puntos. Llegar a una línea cuesta leer, como mucho, unas dos veces esa
//! distancia.
//!
//! Final de línea es LF, CR LF o un CR suelto. Una línea existe solo si tiene al menos un
//! carácter o un final de línea propio: «a\n» es una línea y «a\nb» son dos.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard, TryLockError};

use crate::encoding::{detect_encoding, detect_line_ending, find_break, take_chars, unit_at};
use crate::io::{Source, Window};
use crate::search::{self, Direction, Pattern, SearchProgress};
use crate::{Limits, LineEnding, TextEncoding, ViewError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextLine {
    /// Número de línea, empezando en 0.
    pub number: u64,
    /// Desplazamiento en bytes del comienzo de la línea.
    pub offset: u64,
    pub text: String,
    /// La línea sigue más allá de `text`; el resto se pide con `read_chunk(next_offset, …)`.
    pub truncated: bool,
    pub next_offset: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextChunk {
    pub text: String,
    /// Desplazamiento desde el que pedir el tramo siguiente.
    pub next_offset: u64,
    /// El tramo llega hasta el final de la línea (o del fichero).
    pub line_end: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndexProgress {
    pub bytes_scanned: u64,
    pub bytes_total: u64,
    /// Líneas encontradas hasta ahora.
    pub lines: u64,
    pub complete: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextPosition {
    pub line: u64,
    /// Desplazamiento en bytes del comienzo de esa línea.
    pub line_offset: u64,
    /// Columna en caracteres, empezando en 0; `None` si está demasiado lejos del comienzo de
    /// la línea como para contarla (`Limits::max_column_bytes`).
    pub column: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextMatch {
    /// Desplazamiento en bytes de la coincidencia y su longitud en bytes del fichero.
    pub offset: u64,
    pub len: u64,
    /// `None` si el índice de líneas todavía no ha llegado a esa parte del fichero.
    pub position: Option<TextPosition>,
}

struct Index {
    /// Pares (número de línea, desplazamiento), crecientes en ambos.
    points: Vec<(u64, u64)>,
    lines: u64,
    scanned: u64,
    at_line_start: bool,
    pending_cr: bool,
    complete: bool,
    granularity: u64,
}

impl Index {
    fn new(start: u64, granularity: u64) -> Self {
        Self {
            points: Vec::new(),
            lines: 0,
            scanned: start,
            at_line_start: true,
            pending_cr: false,
            complete: false,
            granularity,
        }
    }

    fn commit(&mut self, offset: u64, max_entries: usize) {
        let line = self.lines;
        self.lines += 1;
        if self
            .points
            .last()
            .is_some_and(|&(_, o)| offset - o < self.granularity)
        {
            return;
        }
        self.points.push((line, offset));
        if self.points.len() > max_entries {
            self.granularity = self.granularity.saturating_mul(2);
            let granularity = self.granularity;
            let mut kept: Option<u64> = None;
            self.points.retain(|&(_, o)| {
                if kept.is_some_and(|k| o - k < granularity) {
                    return false;
                }
                kept = Some(o);
                true
            });
        }
    }

    /// Avanza el autómata de finales de línea sobre un bloque que empieza en `base`.
    fn scan(&mut self, buf: &[u8], base: u64, encoding: TextEncoding, max_entries: usize) {
        let unit = encoding.unit();
        let mut i = 0;
        while i < buf.len() {
            if self.pending_cr {
                self.pending_cr = false;
                self.at_line_start = true;
                if unit_at(buf, i, encoding) == Some(0x0A) {
                    i += unit;
                    continue;
                }
            }
            if self.at_line_start {
                self.commit(base + i as u64, max_entries);
                self.at_line_start = false;
            }
            let Some((p, is_lf)) = find_break(&buf[i..], encoding) else {
                break;
            };
            if is_lf {
                self.at_line_start = true;
            } else {
                self.pending_cr = true;
            }
            i += p + unit;
        }
    }
}

enum LineEnd {
    /// Comienzo de la línea siguiente.
    Found(u64),
    Eof,
    Budget,
}

struct Piece {
    text: String,
    next: u64,
    line_end: bool,
    /// Comienzo de la línea siguiente, si su final de línea ya se vio.
    following: Option<u64>,
    eof: bool,
}

pub struct TextDoc {
    src: Source,
    limits: Limits,
    encoding: TextEncoding,
    bom_len: u64,
    line_ending: LineEnding,
    index: RwLock<Index>,
    indexing: Mutex<()>,
}

impl TextDoc {
    /// Abre un fichero como texto. `forced` impone una codificación; si es `None` se detecta.
    /// No indexa nada: hasta llamar a `build_index` el documento tiene 0 líneas.
    pub fn open(
        path: &Path,
        forced: Option<TextEncoding>,
        limits: Limits,
    ) -> Result<Self, ViewError> {
        let src = Source::open(path)?;
        let sample = src.read_vec(0, limits.sniff())?;
        let complete = sample.len() as u64 >= src.len()?;
        let guess = detect_encoding(&sample, complete);
        let (encoding, bom_len) = match forced {
            None => (guess.encoding, guess.bom_len),
            Some(e) if e == guess.encoding => (e, guess.bom_len),
            Some(e) => (e, 0),
        };
        let line_ending = detect_line_ending(&sample[bom_len..], encoding, complete);
        let index = RwLock::new(Index::new(bom_len as u64, limits.granularity()));
        Ok(Self {
            src,
            limits,
            encoding,
            bom_len: bom_len as u64,
            line_ending,
            index,
            indexing: Mutex::new(()),
        })
    }

    pub fn encoding(&self) -> TextEncoding {
        self.encoding
    }

    pub fn has_bom(&self) -> bool {
        self.bom_len > 0
    }

    /// Finales de línea vistos en la muestra inicial (`Limits::sniff_bytes`), no en todo el
    /// fichero.
    pub fn line_ending(&self) -> LineEnding {
        self.line_ending
    }

    /// Tamaño actual del fichero en bytes.
    pub fn size(&self) -> Result<u64, ViewError> {
        self.src.len()
    }

    /// El texto entero desde el principio, sin la marca de orden de bytes, leyendo como mucho
    /// `max_bytes` del fichero. Devuelve también si quedó parte del fichero sin leer.
    pub fn read_all(&self, max_bytes: usize) -> Result<(String, bool), ViewError> {
        let total = self.src.len()?.saturating_sub(self.bom_len);
        let unit = self.encoding.unit();
        let want = usize::try_from(total).unwrap_or(usize::MAX).min(max_bytes);
        let want = want - want % unit;
        let bytes = self.src.read_vec(self.bom_len, want)?;
        Ok((crate::encoding::decode_all(self.encoding, &bytes), (bytes.len() as u64) < total))
    }

    /// Líneas indexadas hasta ahora; es el total solo cuando el índice está completo.
    pub fn line_count(&self) -> u64 {
        self.read_index().lines
    }

    pub fn index_progress(&self) -> Result<IndexProgress, ViewError> {
        let total = self.src.len()?;
        Ok(self.progress_of(&self.read_index(), total))
    }

    fn progress_of(&self, index: &Index, total: u64) -> IndexProgress {
        IndexProgress {
            bytes_scanned: index.scanned,
            bytes_total: total,
            lines: index.lines,
            complete: index.complete,
        }
    }

    fn read_index(&self) -> RwLockReadGuard<'_, Index> {
        self.index.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn write_index(&self) -> RwLockWriteGuard<'_, Index> {
        self.index.write().unwrap_or_else(PoisonError::into_inner)
    }

    /// Construye o continúa el índice de líneas hasta el final del fichero. Pensado para un
    /// hilo aparte: mientras tanto `line_count` y `read_lines` ven las líneas ya indexadas.
    /// Si se cancela devuelve `Cancelled` y conserva lo hecho; otra llamada sigue donde quedó.
    /// Si el fichero creció desde la última vez indexa lo nuevo; si se truncó, empieza de cero.
    pub fn build_index(
        &self,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(&IndexProgress),
    ) -> Result<IndexProgress, ViewError> {
        let _guard = match self.indexing.try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
            Err(TryLockError::WouldBlock) => return Err(ViewError::Busy),
        };
        let unit = self.encoding.unit();
        let mut buf = vec![0u8; self.limits.block()];
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(ViewError::Cancelled);
            }
            let total = self.src.len()?;
            let mut from = self.read_index().scanned;
            if total < from {
                *self.write_index() = Index::new(self.bom_len, self.limits.granularity());
                from = self.bom_len;
            }
            let n = self.src.read_at(from, &mut buf)?;
            let n = n - n % unit;
            let state = {
                let mut index = self.write_index();
                if n == 0 {
                    index.complete = true;
                } else {
                    index.complete = false;
                    index.scan(&buf[..n], from, self.encoding, self.limits.index_entries());
                    index.scanned = from + n as u64;
                }
                self.progress_of(&index, total)
            };
            progress(&state);
            if state.complete {
                return Ok(state);
            }
        }
    }

    /// Hasta `count` líneas a partir de la línea `first` (tope `Limits::max_lines_per_read`),
    /// cada una recortada a `Limits::max_line_chars` caracteres. Devuelve menos líneas si el
    /// índice aún no llega tan lejos o si el fichero se ha acortado desde que se indexó.
    pub fn read_lines(&self, first: u64, count: usize) -> Result<Vec<TextLine>, ViewError> {
        let count = count.min(self.limits.max_lines_per_read);
        let (total, granularity) = {
            let index = self.read_index();
            (index.lines, index.granularity)
        };
        if count == 0 || first >= total {
            return Ok(Vec::new());
        }
        let last = first.saturating_add(count as u64).min(total);
        let mut win = Window::new(&self.src, self.limits.block());
        let Some(mut offset) = self.seek_line(&mut win, first)? else {
            return Ok(Vec::new());
        };
        let budget = granularity.saturating_mul(2);
        let mut out = Vec::new();
        for number in first..last {
            let piece = self.piece_at(&mut win, offset, self.limits.line_chars())?;
            if piece.eof && piece.next == offset {
                break;
            }
            out.push(TextLine {
                number,
                offset,
                text: piece.text,
                truncated: !piece.line_end,
                next_offset: piece.next,
            });
            if number + 1 == last || piece.eof {
                break;
            }
            offset = match piece.following {
                Some(next) => next,
                None => match self.line_end_from(&mut win, piece.next, budget)? {
                    LineEnd::Found(next) => next,
                    LineEnd::Eof => break,
                    LineEnd::Budget => match self.checkpoint_of(number + 1) {
                        Some(next) => next,
                        None => break,
                    },
                },
            };
        }
        Ok(out)
    }

    /// Un tramo de texto desde un desplazamiento en bytes, hasta el final de su línea o hasta
    /// `max_chars` caracteres (tope `Limits::max_chunk_chars`). Sirve para leer por tramos una
    /// línea truncada, encadenando `next_offset`, y para mostrar el contexto de una búsqueda.
    pub fn read_chunk(&self, offset: u64, max_chars: usize) -> Result<TextChunk, ViewError> {
        let max_chars = max_chars.clamp(1, self.limits.chunk_chars());
        let mut win = Window::new(&self.src, self.limits.block());
        let offset = self.align(&mut win, offset)?;
        let piece = self.piece_at(&mut win, offset, max_chars)?;
        Ok(TextChunk {
            text: piece.text,
            next_offset: piece.next,
            line_end: piece.line_end,
        })
    }

    /// Línea y columna de un desplazamiento en bytes; `None` si el índice aún no llega ahí.
    pub fn locate(&self, offset: u64) -> Result<Option<TextPosition>, ViewError> {
        let (mut line, mut start, granularity) = {
            let index = self.read_index();
            let i = index.points.partition_point(|&(_, o)| o <= offset);
            if i == 0 || offset >= index.scanned {
                return Ok(None);
            }
            (
                index.points[i - 1].0,
                index.points[i - 1].1,
                index.granularity,
            )
        };
        let mut win = Window::new(&self.src, self.limits.block());
        let limit = offset.min(start.saturating_add(granularity.saturating_mul(2)));
        while start < limit {
            match self.line_end_from(&mut win, start, limit - start)? {
                LineEnd::Found(next) if next <= offset => {
                    line += 1;
                    start = next;
                }
                _ => break,
            }
        }
        let column = if offset - start <= self.limits.max_column_bytes {
            Some(self.count_chars(&mut win, start, offset)?)
        } else {
            None
        };
        Ok(Some(TextPosition {
            line,
            line_offset: start,
            column,
        }))
    }

    /// Busca la siguiente coincidencia. Hacia delante, la primera que empieza en `from` o
    /// después; hacia atrás, la última que empieza antes de `from`. `from` es un desplazamiento
    /// en bytes (por ejemplo `TextLine::offset` o el de la coincidencia anterior).
    pub fn search(
        &self,
        pattern: &Pattern,
        from: u64,
        direction: Direction,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(&SearchProgress),
    ) -> Result<Option<TextMatch>, ViewError> {
        let decode = (self.encoding != TextEncoding::Utf8).then_some(self.encoding);
        let found = search::find(
            &self.src,
            pattern,
            decode,
            self.bom_len,
            from,
            direction,
            &self.limits,
            cancel,
            progress,
        )?;
        match found {
            None => Ok(None),
            Some((offset, len)) => Ok(Some(TextMatch {
                offset,
                len,
                position: self.locate(offset)?,
            })),
        }
    }

    /// Lleva un desplazamiento arbitrario a una frontera de carácter.
    fn align(&self, win: &mut Window<'_>, offset: u64) -> Result<u64, ViewError> {
        let offset = offset.max(self.bom_len);
        Ok(match self.encoding {
            TextEncoding::Utf16Le | TextEncoding::Utf16Be => offset & !1,
            TextEncoding::Utf8 => {
                let head = win.available(offset, 4)?;
                let skip = head
                    .iter()
                    .take(3)
                    .take_while(|&&b| b & 0xC0 == 0x80)
                    .count();
                offset + skip as u64
            }
            _ => offset,
        })
    }

    fn checkpoint_of(&self, line: u64) -> Option<u64> {
        let index = self.read_index();
        let i = index.points.binary_search_by_key(&line, |&(l, _)| l).ok()?;
        Some(index.points[i].1)
    }

    fn seek_line(&self, win: &mut Window<'_>, line: u64) -> Result<Option<u64>, ViewError> {
        let (from_line, mut offset) = {
            let index = self.read_index();
            let i = index.points.partition_point(|&(l, _)| l <= line);
            if i == 0 {
                return Ok(None);
            }
            index.points[i - 1]
        };
        for _ in from_line..line {
            match self.line_end_from(win, offset, u64::MAX)? {
                LineEnd::Found(next) => offset = next,
                _ => return Ok(None),
            }
        }
        Ok(Some(offset))
    }

    /// Busca el comienzo de la línea siguiente a la que contiene `from`, leyendo como mucho
    /// unos `budget` bytes.
    fn line_end_from(
        &self,
        win: &mut Window<'_>,
        from: u64,
        budget: u64,
    ) -> Result<LineEnd, ViewError> {
        let unit = self.encoding.unit();
        let mut pos = from;
        loop {
            if pos - from > budget {
                return Ok(LineEnd::Budget);
            }
            let buf = win.available(pos, unit * 2)?;
            let usable = buf.len() - buf.len() % unit;
            if usable == 0 {
                return Ok(LineEnd::Eof);
            }
            let Some((p, is_lf)) = find_break(&buf[..usable], self.encoding) else {
                pos += usable as u64;
                continue;
            };
            let after = pos + (p + unit) as u64;
            if is_lf {
                return Ok(LineEnd::Found(after));
            }
            let follows = match unit_at(buf, p + unit, self.encoding) {
                Some(u) => Some(u),
                None => unit_at(win.available(after, unit)?, 0, self.encoding),
            };
            let crlf = follows == Some(0x0A);
            return Ok(LineEnd::Found(if crlf {
                after + unit as u64
            } else {
                after
            }));
        }
    }

    /// Decodifica desde `offset` hasta el final de la línea o hasta `max_chars` caracteres,
    /// leyendo como mucho 4 bytes por carácter pedido.
    fn piece_at(
        &self,
        win: &mut Window<'_>,
        offset: u64,
        max_chars: usize,
    ) -> Result<Piece, ViewError> {
        let unit = self.encoding.unit();
        let cap = max_chars.saturating_mul(4);
        let head = win.available(offset, cap + unit)?;
        let head = &head[..head.len().min(cap + unit)];
        let body = &head[..head.len().min(cap)];
        if let Some((p, is_lf)) = find_break(body, self.encoding) {
            let (text, used) = take_chars(self.encoding, &body[..p], max_chars, true);
            let crlf = !is_lf && unit_at(head, p + unit, self.encoding) == Some(0x0A);
            let term = if crlf { unit * 2 } else { unit };
            return Ok(Piece {
                text,
                next: offset + used as u64,
                line_end: used == p,
                following: Some(offset + (p + term) as u64),
                eof: false,
            });
        }
        let at_end = head.len() <= cap;
        let (text, used) = take_chars(self.encoding, body, max_chars, at_end);
        let done = at_end && used == body.len();
        Ok(Piece {
            text,
            next: offset + used as u64,
            line_end: done,
            following: None,
            eof: done,
        })
    }

    fn count_chars(&self, win: &mut Window<'_>, start: u64, end: u64) -> Result<u64, ViewError> {
        let unit = self.encoding.unit();
        let mut pos = start;
        let mut chars = 0u64;
        while pos < end {
            let buf = win.available(pos, unit)?;
            let take = usize::try_from(end - pos)
                .unwrap_or(usize::MAX)
                .min(buf.len());
            let take = take - take % unit;
            if take == 0 {
                break;
            }
            let part = &buf[..take];
            chars += match self.encoding {
                TextEncoding::Utf8 => part.iter().filter(|&&b| b & 0xC0 != 0x80).count(),
                TextEncoding::Utf16Le | TextEncoding::Utf16Be => (0..take)
                    .step_by(2)
                    .filter(|&i| !matches!(unit_at(part, i, self.encoding), Some(0xDC00..=0xDFFF)))
                    .count(),
                _ => take,
            } as u64;
            pos += take as u64;
        }
        Ok(chars)
    }
}
