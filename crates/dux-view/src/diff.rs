//! Comparar dos ficheros por contenido (equivale a «Comparar por contenido» de Total Commander).
//!
//! Si los dos son texto se comparan línea a línea con Myers y, dentro de cada pareja de líneas
//! cambiadas, carácter a carácter. Si alguno es binario se comparan byte a byte y se devuelve el
//! primer desplazamiento distinto. El texto pasa por la misma decodificación que el visor: los
//! controles se sustituyen por símbolos visibles y nada del contenido se interpreta. El tiempo
//! del algoritmo está acotado: al superarlo, el resultado sigue siendo correcto pero puede no ser
//! el mínimo, y se marca como aproximado.

use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use similar::{Algorithm, DiffOp, capture_diff_slices_deadline};

use crate::encoding::{detect_encoding, find_break, looks_binary, take_chars, unit_at};
use crate::{TextEncoding, ViewError};

/// Topes de la comparación. Los valores fuera de rango se corrigen al usarlos.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLimits {
    /// Tamaño máximo de cada fichero para compararlo como texto.
    pub max_text_bytes: u64,
    /// Máximo de líneas de cada fichero.
    pub max_lines: usize,
    /// Caracteres que se muestran de cada línea; la comparación usa la línea entera.
    pub max_line_chars: usize,
    /// Longitud máxima de una línea para marcar los caracteres cambiados dentro de ella.
    pub max_inline_chars: usize,
    /// Tiempo máximo del algoritmo de líneas.
    pub time_budget: Duration,
    /// Bloque de lectura de la comparación binaria.
    pub block_size: usize,
}

impl Default for DiffLimits {
    fn default() -> Self {
        Self {
            max_text_bytes: 16 << 20,
            max_lines: 500_000,
            max_line_chars: 2048,
            max_inline_chars: 2000,
            time_budget: Duration::from_secs(5),
            block_size: 256 * 1024,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DiffOptions {
    pub ignore_case: bool,
    /// Ignora los espacios al principio y al final y trata cualquier tramo de espacios como uno.
    pub ignore_space: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowKind {
    Equal,
    /// Solo en el fichero de la izquierda.
    Delete,
    /// Solo en el fichero de la derecha.
    Insert,
    Change,
}

/// Una fila de la vista lado a lado. Los índices de línea empiezan en 0; los tramos son
/// rangos de caracteres `[inicio, fin)` del texto mostrado de esa línea.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffRow {
    pub kind: RowKind,
    pub left: Option<u32>,
    pub right: Option<u32>,
    pub left_spans: Vec<(u32, u32)>,
    pub right_spans: Vec<(u32, u32)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffSide {
    pub encoding: &'static str,
    pub size: u64,
    pub lines: Vec<String>,
    /// Líneas cortadas a `max_line_chars` para mostrarlas.
    pub cut_lines: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextDiff {
    pub left: DiffSide,
    pub right: DiffSide,
    pub rows: Vec<DiffRow>,
    /// Bloques de diferencias consecutivas.
    pub hunks: usize,
    pub added: usize,
    pub removed: usize,
    pub changed: usize,
    /// Los dos ficheros son idénticos byte a byte.
    pub identical: bool,
    /// Se agotó el tiempo y la lista de diferencias puede no ser la mínima.
    pub approximate: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BinaryDiff {
    pub left_size: u64,
    pub right_size: u64,
    /// Primer desplazamiento distinto; `None` si son idénticos.
    pub first_difference: Option<u64>,
    /// Bytes distintos en la parte común (sin contar la diferencia de tamaño).
    pub differing_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffOutcome {
    Text(TextDiff),
    Binary(BinaryDiff),
}

/// Compara `left` y `right`. Se compara como texto si los dos lo son y caben en los topes;
/// en otro caso, byte a byte.
pub fn diff_files(left: &Path, right: &Path, options: DiffOptions, limits: &DiffLimits, cancel: &AtomicBool) -> Result<DiffOutcome, ViewError> {
    let max = limits.max_text_bytes.clamp(1024, 256 << 20);
    let (a, b) = (read_capped(left, max)?, read_capped(right, max)?);
    let text = match (&a, &b) {
        (Some(a), Some(b)) => match (as_text(a), as_text(b)) {
            (Some(ea), Some(eb)) => Some((ea, eb)),
            _ => None,
        },
        _ => None,
    };
    if let (Some(a), Some(b), Some((ea, eb))) = (&a, &b, text)
        && let Some(diff) = text_diff(a, ea, b, eb, options, limits, cancel)?
    {
        return Ok(DiffOutcome::Text(diff));
    }
    binary_diff(left, right, limits.block_size.clamp(4096, 16 << 20), cancel).map(DiffOutcome::Binary)
}

fn read_capped(path: &Path, max: u64) -> Result<Option<Vec<u8>>, ViewError> {
    let file = File::open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(ViewError::NotAFile);
    }
    if meta.len() > max {
        return Ok(None);
    }
    let mut buf = Vec::with_capacity(meta.len() as usize);
    file.take(max + 1).read_to_end(&mut buf)?;
    Ok((buf.len() as u64 <= max).then_some(buf))
}

/// Codificación y longitud de la BOM, si el contenido es texto.
fn as_text(bytes: &[u8]) -> Option<(TextEncoding, usize)> {
    let guess = detect_encoding(bytes, true);
    let body = &bytes[guess.bom_len..];
    (!looks_binary(body, guess.encoding)).then_some((guess.encoding, guess.bom_len))
}

struct Decoded {
    shown: Vec<String>,
    keys: Vec<String>,
    cut: usize,
}

fn split_lines(bytes: &[u8], (encoding, bom): (TextEncoding, usize), options: DiffOptions, limits: &DiffLimits, cancel: &AtomicBool) -> Result<Option<Decoded>, ViewError> {
    let shown_max = limits.max_line_chars.clamp(16, 1 << 20);
    let max_lines = limits.max_lines.max(1);
    let unit = encoding.unit();
    let mut out = Decoded { shown: Vec::new(), keys: Vec::new(), cut: 0 };
    let mut pos = bom;
    while pos < bytes.len() {
        if out.shown.len().is_multiple_of(4096) && cancel.load(Ordering::Relaxed) {
            return Err(ViewError::Cancelled);
        }
        if out.shown.len() == max_lines {
            return Ok(None);
        }
        let rest = &bytes[pos..];
        let (end, next) = match find_break(rest, encoding) {
            Some((p, true)) => (p, p + unit),
            Some((p, false)) => (p, if unit_at(rest, p + unit, encoding) == Some(0x0A) { p + 2 * unit } else { p + unit }),
            None => (rest.len(), rest.len()),
        };
        let (full, _) = take_chars(encoding, &rest[..end], usize::MAX, true);
        let shown: String = if full.chars().count() > shown_max {
            out.cut += 1;
            full.chars().take(shown_max).collect()
        } else {
            full.clone()
        };
        out.keys.push(key_of(&full, options));
        out.shown.push(shown);
        pos += next;
    }
    Ok(Some(out))
}

fn key_of(line: &str, options: DiffOptions) -> String {
    let line = if options.ignore_space { line.split_whitespace().collect::<Vec<_>>().join(" ") } else { line.to_owned() };
    if options.ignore_case { line.to_lowercase() } else { line }
}

fn text_diff(
    a: &[u8],
    ea: (TextEncoding, usize),
    b: &[u8],
    eb: (TextEncoding, usize),
    options: DiffOptions,
    limits: &DiffLimits,
    cancel: &AtomicBool,
) -> Result<Option<TextDiff>, ViewError> {
    let (Some(left), Some(right)) = (split_lines(a, ea, options, limits, cancel)?, split_lines(b, eb, options, limits, cancel)?) else {
        return Ok(None);
    };
    let budget = limits.time_budget.clamp(Duration::from_millis(50), Duration::from_secs(60));
    let deadline = Instant::now() + budget;
    let ops = capture_diff_slices_deadline(Algorithm::Myers, &left.keys, &right.keys, Some(deadline));
    let approximate = Instant::now() > deadline;
    if cancel.load(Ordering::Relaxed) {
        return Err(ViewError::Cancelled);
    }
    let inline_max = limits.max_inline_chars.min(1 << 16);
    let mut diff = TextDiff {
        left: DiffSide { encoding: ea.0.name(), size: a.len() as u64, lines: Vec::new(), cut_lines: left.cut },
        right: DiffSide { encoding: eb.0.name(), size: b.len() as u64, lines: Vec::new(), cut_lines: right.cut },
        rows: Vec::with_capacity(left.shown.len().max(right.shown.len())),
        hunks: 0,
        added: 0,
        removed: 0,
        changed: 0,
        identical: a == b,
        approximate,
    };
    let row = |kind, l: Option<usize>, r: Option<usize>| DiffRow {
        kind,
        left: l.map(|i| i as u32),
        right: r.map(|i| i as u32),
        left_spans: Vec::new(),
        right_spans: Vec::new(),
    };
    for op in &ops {
        let (_, old, new) = op.as_tag_tuple();
        if !matches!(op, DiffOp::Equal { .. }) {
            diff.hunks += 1;
        }
        match *op {
            DiffOp::Equal { .. } => {
                diff.rows.extend(old.zip(new).map(|(l, r)| row(RowKind::Equal, Some(l), Some(r))));
            }
            DiffOp::Delete { .. } => {
                diff.removed += old.len();
                diff.rows.extend(old.map(|l| row(RowKind::Delete, Some(l), None)));
            }
            DiffOp::Insert { .. } => {
                diff.added += new.len();
                diff.rows.extend(new.map(|r| row(RowKind::Insert, None, Some(r))));
            }
            DiffOp::Replace { .. } => {
                let paired = old.len().min(new.len());
                diff.changed += paired;
                diff.removed += old.len() - paired;
                diff.added += new.len() - paired;
                for k in 0..paired {
                    let (l, r) = (old.start + k, new.start + k);
                    let mut x = row(RowKind::Change, Some(l), Some(r));
                    (x.left_spans, x.right_spans) = inline_spans(&left.shown[l], &right.shown[r], inline_max, deadline);
                    diff.rows.push(x);
                }
                diff.rows.extend(old.skip(paired).map(|l| row(RowKind::Delete, Some(l), None)));
                diff.rows.extend(new.skip(paired).map(|r| row(RowKind::Insert, None, Some(r))));
            }
        }
    }
    diff.left.lines = left.shown;
    diff.right.lines = right.shown;
    Ok(Some(diff))
}

type Spans = Vec<(u32, u32)>;

/// Tramos de caracteres distintos entre dos líneas. Si alguna es demasiado larga se marca
/// la línea entera.
fn inline_spans(a: &str, b: &str, max: usize, deadline: Instant) -> (Spans, Spans) {
    let (ca, cb): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let whole = |v: &[char]| if v.is_empty() { Vec::new() } else { vec![(0, v.len() as u32)] };
    if ca.len() > max || cb.len() > max {
        return (whole(&ca), whole(&cb));
    }
    let inline_deadline = deadline.max(Instant::now() + Duration::from_millis(20));
    let ops = capture_diff_slices_deadline(Algorithm::Myers, &ca, &cb, Some(inline_deadline));
    let (mut left, mut right): (Spans, Spans) = (Vec::new(), Vec::new());
    let push = |spans: &mut Spans, r: std::ops::Range<usize>| {
        if r.is_empty() {
            return;
        }
        match spans.last_mut() {
            Some(last) if last.1 as usize == r.start => last.1 = r.end as u32,
            _ => spans.push((r.start as u32, r.end as u32)),
        }
    };
    for op in ops {
        if matches!(op, DiffOp::Equal { .. }) {
            continue;
        }
        let (_, old, new) = op.as_tag_tuple();
        push(&mut left, old);
        push(&mut right, new);
    }
    (left, right)
}

fn binary_diff(left: &Path, right: &Path, block: usize, cancel: &AtomicBool) -> Result<BinaryDiff, ViewError> {
    let (mut fa, mut fb) = (File::open(left)?, File::open(right)?);
    let (ma, mb) = (fa.metadata()?, fb.metadata()?);
    if !ma.is_file() || !mb.is_file() {
        return Err(ViewError::NotAFile);
    }
    let mut out = BinaryDiff { left_size: ma.len(), right_size: mb.len(), first_difference: None, differing_bytes: 0 };
    let (mut ba, mut bb) = (vec![0u8; block], vec![0u8; block]);
    let mut offset = 0u64;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(ViewError::Cancelled);
        }
        let (na, nb) = (fill(&mut fa, &mut ba)?, fill(&mut fb, &mut bb)?);
        let common = na.min(nb);
        for (i, (x, y)) in ba[..common].iter().zip(&bb[..common]).enumerate() {
            if x != y {
                out.differing_bytes += 1;
                out.first_difference.get_or_insert(offset + i as u64);
            }
        }
        if na != nb {
            out.first_difference.get_or_insert(offset + common as u64);
            break;
        }
        if na == 0 {
            break;
        }
        offset += na as u64;
    }
    Ok(out)
}

/// Llena `buf` todo lo posible; devuelve menos solo al llegar al final del fichero.
fn fill(file: &mut File, buf: &mut [u8]) -> Result<usize, ViewError> {
    let mut n = 0;
    while n < buf.len() {
        match file.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(a: &[u8], b: &[u8], options: DiffOptions, limits: &DiffLimits) -> DiffOutcome {
        let dir = tempfile::tempdir().unwrap();
        let (pa, pb) = (dir.path().join("a"), dir.path().join("b"));
        std::fs::write(&pa, a).unwrap();
        std::fs::write(&pb, b).unwrap();
        diff_files(&pa, &pb, options, limits, &AtomicBool::new(false)).unwrap()
    }

    fn text(outcome: DiffOutcome) -> TextDiff {
        match outcome {
            DiffOutcome::Text(t) => t,
            other => panic!("se esperaba texto: {other:?}"),
        }
    }

    fn kinds(d: &TextDiff) -> Vec<RowKind> {
        d.rows.iter().map(|r| r.kind).collect()
    }

    #[test]
    fn lineas_iguales_borradas_anadidas_y_cambiadas() {
        let d = text(run(b"uno\ndos\ntres\ncuatro\n", b"uno\nDOS\ntres\ncinco\ncuatro\n", DiffOptions::default(), &DiffLimits::default()));
        use RowKind::*;
        assert_eq!(kinds(&d), vec![Equal, Change, Equal, Insert, Equal]);
        assert_eq!((d.added, d.removed, d.changed, d.hunks), (1, 0, 1, 2));
        assert_eq!(d.rows[1].left_spans, vec![(0, 3)]);
        assert_eq!(d.rows[3].right, Some(3));
        assert!(!d.identical && !d.approximate);
        assert_eq!(d.left.lines, vec!["uno", "dos", "tres", "cuatro"]);

        let d = text(run(b"a\nb\nc", b"a\nc", DiffOptions::default(), &DiffLimits::default()));
        assert_eq!(kinds(&d), vec![Equal, Delete, Equal]);
        assert_eq!(d.removed, 1);
    }

    #[test]
    fn marca_solo_los_caracteres_cambiados() {
        let d = text(run("let x = 10;\n".as_bytes(), "let y = 12;\n".as_bytes(), DiffOptions::default(), &DiffLimits::default()));
        assert_eq!(d.rows[0].kind, RowKind::Change);
        assert_eq!(d.rows[0].left_spans, vec![(4, 5), (9, 10)]);
        assert_eq!(d.rows[0].right_spans, vec![(4, 5), (9, 10)]);
    }

    #[test]
    fn identicos_y_finales_de_linea_distintos() {
        let d = text(run(b"a\nb\n", b"a\nb\n", DiffOptions::default(), &DiffLimits::default()));
        assert!(d.identical);
        assert_eq!(d.hunks, 0);
        let d = text(run(b"a\r\nb\r\n", b"a\nb\n", DiffOptions::default(), &DiffLimits::default()));
        assert!(!d.identical);
        assert_eq!(d.hunks, 0, "solo cambia el final de línea");
    }

    #[test]
    fn opciones_de_mayusculas_y_espacios() {
        let (a, b) = (b"Hola  Mundo\n".as_slice(), b"  hola mundo \n".as_slice());
        assert_eq!(text(run(a, b, DiffOptions::default(), &DiffLimits::default())).hunks, 1);
        let only_space = DiffOptions { ignore_space: true, ..DiffOptions::default() };
        assert_eq!(text(run(a, b, only_space, &DiffLimits::default())).hunks, 1);
        let both = DiffOptions { ignore_case: true, ignore_space: true };
        let d = text(run(a, b, both, &DiffLimits::default()));
        assert_eq!(d.hunks, 0);
        assert_eq!(d.left.lines, vec!["Hola  Mundo"], "se muestra el texto original");
    }

    #[test]
    fn codificaciones_distintas_y_controles_visibles() {
        let utf16: Vec<u8> = [0xFF, 0xFE].into_iter().chain("año\n".encode_utf16().flat_map(u16::to_le_bytes)).collect();
        let d = text(run(&utf16, "año\n".as_bytes(), DiffOptions::default(), &DiffLimits::default()));
        assert_eq!((d.left.encoding, d.right.encoding), ("utf-16le", "utf-8"));
        assert_eq!(d.hunks, 0);
        let d = text(run(b"a\x1b[2Jb\n", b"ab\n", DiffOptions::default(), &DiffLimits::default()));
        assert!(!d.left.lines[0].contains('\x1b'));
    }

    #[test]
    fn binarios_y_texto_demasiado_grande() {
        let a: Vec<u8> = (0u8..64).collect();
        let mut b = a.clone();
        b[2] = 99;
        b.push(7);
        match run(&a, &b, DiffOptions::default(), &DiffLimits::default()) {
            DiffOutcome::Binary(x) => {
                assert_eq!(x.first_difference, Some(2));
                assert_eq!(x.differing_bytes, 1);
                assert_eq!((x.left_size, x.right_size), (64, 65));
            }
            other => panic!("{other:?}"),
        }
        match run(&a, &a, DiffOptions::default(), &DiffLimits::default()) {
            DiffOutcome::Binary(x) => assert_eq!(x.first_difference, None),
            other => panic!("{other:?}"),
        }
        let big = "x\n".repeat(1024).into_bytes();
        let limits = DiffLimits { max_text_bytes: 1024, ..DiffLimits::default() };
        assert!(matches!(run(&big, &big, DiffOptions::default(), &limits), DiffOutcome::Binary(_)));
        let limits = DiffLimits { max_lines: 10, ..DiffLimits::default() };
        assert!(matches!(run(&big, &big, DiffOptions::default(), &limits), DiffOutcome::Binary(_)));
    }

    #[test]
    fn lineas_largas_se_cortan_para_mostrar_pero_se_comparan_enteras() {
        let (a, b) = (format!("{}A\n", "x".repeat(100)), format!("{}B\n", "x".repeat(100)));
        let limits = DiffLimits { max_line_chars: 16, ..DiffLimits::default() };
        let d = text(run(a.as_bytes(), b.as_bytes(), DiffOptions::default(), &limits));
        assert_eq!(d.hunks, 1);
        assert_eq!(d.left.cut_lines, 1);
        assert_eq!(d.left.lines[0].chars().count(), 16);
    }

    #[test]
    fn cancelar() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a");
        std::fs::write(&p, b"a\n").unwrap();
        let r = diff_files(&p, &p, DiffOptions::default(), &DiffLimits::default(), &AtomicBool::new(true));
        assert_eq!(r, Err(ViewError::Cancelled));
    }
}
