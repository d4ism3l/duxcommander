//! Renombrado múltiple al estilo de Total Commander (Ctrl+M).
//!
//! `plan` calcula los nombres nuevos sin modificar nada y marca lo que no se puede hacer;
//! `apply` ejecuta solo lo marcado como correcto, en un orden que resuelve cadenas, ciclos e
//! intercambios mediante nombres temporales, y devuelve un registro con el que `undo` lo revierte.
//!
//! El nombre nuevo se forma así: plantilla de nombre + `.` + plantilla de extensión, después
//! buscar y reemplazar sobre el nombre completo y por último el cambio de mayúsculas.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::{SystemTime, UNIX_EPOCH};

use regex::{NoExpand, Regex, RegexBuilder};
use serde::{Deserialize, Serialize};

use crate::fsutil::{check, exists};
use crate::{ItemError, Progress, ToolError};

const REGEX_SIZE_LIMIT: usize = 1 << 20;
const MAX_NAME_BYTES: usize = 255;

/// Un fichero o carpeta que entra en el lote.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenameEntry {
    pub path: PathBuf,
    /// En una carpeta todo el nombre es `[N]` y `[E]` queda vacío.
    pub is_dir: bool,
    pub modified: Option<SystemTime>,
}

impl RenameEntry {
    /// Lee tipo y fecha del disco sin seguir enlaces.
    pub fn from_path(path: &Path) -> Result<Self, ToolError> {
        let meta = fs::symlink_metadata(path)?;
        Ok(Self {
            path: path.to_path_buf(),
            is_dir: meta.is_dir(),
            modified: meta.modified().ok(),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaseMode {
    #[default]
    Unchanged,
    Lower,
    Upper,
    /// Primera letra de cada palabra en mayúscula y el resto en minúscula; no toca la extensión.
    FirstOfEachWord,
    /// Primera letra en mayúscula y el resto en minúscula; no toca la extensión.
    FirstLetter,
}

/// Valores de `[C]` cuando el marcador no trae los suyos.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Counter {
    pub start: i64,
    pub step: i64,
    pub digits: u32,
}

impl Default for Counter {
    fn default() -> Self {
        Self {
            start: 1,
            step: 1,
            digits: 1,
        }
    }
}

/// Buscar y reemplazar. En modo literal, `search` y `replace` admiten varias parejas separadas
/// por `|` que se aplican una tras otra; si `replace` trae un solo texto vale para todas. En
/// modo regex `|` es alternancia y `replace` admite `$0`…`$9`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchReplace {
    pub search: String,
    pub replace: String,
    pub regex: bool,
    pub case_sensitive: bool,
    /// Solo la primera aparición (de cada texto buscado, en modo literal).
    #[serde(default)]
    pub only_first: bool,
    /// También en la extensión; si no, solo en el nombre sin extensión (como la casilla «[E]» de TC).
    #[serde(default = "yes")]
    pub include_ext: bool,
}

fn yes() -> bool {
    true
}

impl Default for SearchReplace {
    fn default() -> Self {
        Self {
            search: String::new(),
            replace: String::new(),
            regex: false,
            case_sensitive: false,
            only_first: false,
            include_ext: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenameRules {
    pub name_template: String,
    pub ext_template: String,
    pub counter: Counter,
    pub search_replace: Option<SearchReplace>,
    pub case: CaseMode,
    /// Desfase respecto a UTC, en segundos, con el que se leen `[Y]`, `[M]`, `[D]`, `[h]`…
    /// Lo aporta quien llama porque la biblioteca estándar no da la zona horaria local.
    pub utc_offset_secs: i32,
    /// Dos nombres que solo difieren en mayúsculas chocan (Windows, macOS).
    pub case_insensitive_fs: bool,
    /// Nombres escritos a mano («Editar nombres»), en el orden del lote. Uno vacío o que falte
    /// deja el calculado; uno presente sustituye a plantilla, buscar y reemplazar y mayúsculas.
    #[serde(default)]
    pub manual_names: Vec<String>,
}

impl Default for RenameRules {
    fn default() -> Self {
        Self {
            name_template: "[N]".into(),
            ext_template: "[E]".into(),
            counter: Counter::default(),
            search_replace: None,
            case: CaseMode::Unchanged,
            utc_offset_secs: 0,
            case_insensitive_fs: cfg!(any(windows, target_os = "macos")),
            manual_names: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InvalidReason {
    Empty,
    DotName,
    Separator,
    ControlChar,
    Reserved,
    TooLong,
    ForbiddenChar,
    /// El nombre de origen no es UTF-8 o la ruta no tiene nombre.
    UnsupportedSource,
    DuplicateSource,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanStatus {
    Ok,
    Unchanged,
    Invalid(InvalidReason),
    /// Otro elemento del lote acaba con el mismo nombre, o lo conserva porque no se mueve.
    CollidesInBatch,
    /// Ya existe un fichero con ese nombre que no forma parte del lote.
    CollidesWithExisting,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanItem {
    pub from: PathBuf,
    /// Destino dentro de la misma carpeta. Si el nombre no es válido coincide con `from`.
    pub to: PathBuf,
    /// Nombre calculado, también cuando no es válido, para poder mostrarlo.
    pub new_name: String,
    pub status: PlanStatus,
}

#[derive(Debug, Clone, Copy)]
struct Pos {
    n: usize,
    from_end: bool,
}

#[derive(Debug, Clone, Copy)]
enum Range {
    All,
    Single(Pos),
    Span(Pos, Option<Pos>),
    Count(Pos, usize),
}

#[derive(Debug, Clone, Copy)]
enum Field {
    Name,
    Ext,
    Parent,
    Grandparent,
}

/// Mayúsculas dentro de la plantilla: afectan a lo que viene detrás hasta el siguiente marcador.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InlineCase {
    Keep,
    Upper,
    Lower,
    Words,
}

#[derive(Debug, Clone)]
enum Token {
    Literal(String),
    Text(Field, Range),
    Counter {
        start: Option<i64>,
        step: Option<i64>,
        digits: Option<u32>,
    },
    Date(Vec<char>),
    Case(InlineCase),
}

fn leading_digits(s: &str) -> (&str, &str) {
    let end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    s.split_at(end)
}

fn parse_pos(s: &str) -> Option<(Pos, &str)> {
    let (from_end, s) = match s.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, s),
    };
    let (digits, rest) = leading_digits(s);
    let n: usize = digits.parse().ok()?;
    (n >= 1).then_some((Pos { n, from_end }, rest))
}

/// Rangos de TC, con posiciones desde 1: vacío (todo), `n`, `a-b`, `a-`, `a,n` (`n` caracteres
/// desde `a`) y, contando desde el final, `-n` (los `n` últimos), `-a-` , `-a-b` (del `a`-ésimo
/// por el final al `b`-ésimo por el final) y `a--b`.
fn parse_range(s: &str) -> Option<Range> {
    if s.is_empty() {
        return Some(Range::All);
    }
    let (start, rest) = parse_pos(s)?;
    if rest.is_empty() {
        return Some(Range::Single(start));
    }
    if let Some(count) = rest.strip_prefix(',') {
        let (digits, tail) = leading_digits(count);
        return tail
            .is_empty()
            .then(|| digits.parse().ok())
            .flatten()
            .map(|n| Range::Count(start, n));
    }
    let rest = rest.strip_prefix('-')?;
    if rest.is_empty() {
        return Some(Range::Span(start, None));
    }
    let (mut end, tail) = parse_pos(rest)?;
    end.from_end |= start.from_end;
    tail.is_empty().then_some(Range::Span(start, Some(end)))
}

/// `[C]`, `[C:3]`, `[C10]`, `[C10+5]`, `[C10-1:4]`: inicio, paso y ancho opcionales.
fn parse_counter(s: &str) -> Option<Token> {
    let (main, digits) = match s.split_once(':') {
        Some((main, d)) => {
            let (num, tail) = leading_digits(d);
            let width: u32 = num.parse().ok()?;
            if !tail.is_empty() || !(1..=20).contains(&width) {
                return None;
            }
            (main, Some(width))
        }
        None => (s, None),
    };
    if main.is_empty() {
        return Some(Token::Counter {
            start: None,
            step: None,
            digits,
        });
    }
    let (num, rest) = leading_digits(main);
    let start: i64 = num.parse().ok()?;
    let step = match rest.chars().next() {
        None => None,
        Some(sign @ ('+' | '-')) => {
            let (num, tail) = leading_digits(&rest[1..]);
            let value: i64 = num.parse().ok()?;
            if !tail.is_empty() {
                return None;
            }
            Some(if sign == '-' { -value } else { value })
        }
        Some(_) => return None,
    };
    Some(Token::Counter {
        start: Some(start),
        step,
        digits,
    })
}

fn parse_marker(body: &str) -> Option<Token> {
    let mut chars = body.chars();
    let first = chars.next()?;
    let rest = chars.as_str();
    match first {
        'N' => parse_range(rest).map(|r| Token::Text(Field::Name, r)),
        'E' => parse_range(rest).map(|r| Token::Text(Field::Ext, r)),
        'P' => parse_range(rest).map(|r| Token::Text(Field::Parent, r)),
        'G' => parse_range(rest).map(|r| Token::Text(Field::Grandparent, r)),
        'C' => parse_counter(rest),
        'U' if rest.is_empty() => Some(Token::Case(InlineCase::Upper)),
        'L' if rest.is_empty() => Some(Token::Case(InlineCase::Lower)),
        'F' if rest.is_empty() => Some(Token::Case(InlineCase::Words)),
        'n' if rest.is_empty() => Some(Token::Case(InlineCase::Keep)),
        _ if body.chars().all(|c| "YyMDhms".contains(c)) => {
            Some(Token::Date(body.chars().collect()))
        }
        _ => None,
    }
}

fn parse_template(template: &str) -> Result<Vec<Token>, ToolError> {
    let mut tokens = Vec::new();
    let mut literal = String::new();
    let mut rest = template;
    while let Some(open) = rest.find('[') {
        literal.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        if let Some(tail) = after.strip_prefix("[]") {
            literal.push('[');
            rest = tail;
        } else if let Some(tail) = after.strip_prefix("]]") {
            literal.push(']');
            rest = tail;
        } else {
            let close = after
                .find(']')
                .ok_or(ToolError::Invalid("invalid_template"))?;
            let token =
                parse_marker(&after[..close]).ok_or(ToolError::Invalid("invalid_template"))?;
            if !literal.is_empty() {
                tokens.push(Token::Literal(std::mem::take(&mut literal)));
            }
            tokens.push(token);
            rest = &after[close + 1..];
        }
    }
    literal.push_str(rest);
    if !literal.is_empty() {
        tokens.push(Token::Literal(literal));
    }
    Ok(tokens)
}

fn slice_chars(text: &str, range: Range) -> String {
    let len = text.chars().count();
    let index = |p: Pos| {
        if p.from_end {
            len.saturating_sub(p.n)
        } else {
            p.n - 1
        }
    };
    let (start, end) = match range {
        Range::All => (0, len),
        Range::Single(p) if p.from_end => (index(p), len),
        Range::Single(p) => (index(p), p.n),
        Range::Span(a, None) => (index(a), len),
        Range::Span(a, Some(b)) => (
            index(a),
            if b.from_end {
                (len + 1).saturating_sub(b.n)
            } else {
                b.n
            },
        ),
        Range::Count(a, n) => (index(a), index(a).saturating_add(n)),
    };
    let end = end.min(len);
    if start >= end {
        String::new()
    } else {
        text.chars().skip(start).take(end - start).collect()
    }
}

struct CivilTime {
    year: i64,
    month: i64,
    day: i64,
    hour: i64,
    minute: i64,
    second: i64,
}

/// Fecha civil (calendario gregoriano proléptico) de un instante con un desfase fijo.
fn civil_time(time: SystemTime, utc_offset_secs: i32) -> CivilTime {
    let unix = match time.duration_since(UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_secs()).unwrap_or(i64::MAX / 4),
        Err(e) => {
            let d = e.duration();
            let whole = i64::try_from(d.as_secs()).unwrap_or(i64::MAX / 4);
            -whole - i64::from(d.subsec_nanos() > 0)
        }
    };
    let local = unix.saturating_add(i64::from(utc_offset_secs));
    let (days, secs) = (local.div_euclid(86_400), local.rem_euclid(86_400));
    let z = days + 719_468;
    let (era, doe) = (z.div_euclid(146_097), z.rem_euclid(146_097));
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    CivilTime {
        year,
        month,
        day,
        hour: secs / 3_600,
        minute: secs % 3_600 / 60,
        second: secs % 60,
    }
}

fn format_counter(value: i64, digits: u32) -> String {
    let width = digits as usize;
    let abs = value.unsigned_abs();
    if value < 0 {
        format!("-{abs:0width$}")
    } else {
        format!("{abs:0width$}")
    }
}

struct Source<'a> {
    name: &'a str,
    ext: &'a str,
    parent: &'a str,
    grandparent: &'a str,
    modified: Option<SystemTime>,
    index: usize,
}

fn push_cased(out: &mut String, text: &str, case: InlineCase) {
    match case {
        InlineCase::Keep => out.push_str(text),
        InlineCase::Upper => out.push_str(&text.to_uppercase()),
        InlineCase::Lower => out.push_str(&text.to_lowercase()),
        InlineCase::Words => {
            let mut at_start = out.chars().last().is_none_or(|c| !c.is_alphanumeric());
            for c in text.chars() {
                if !c.is_alphanumeric() {
                    out.push(c);
                    at_start = true;
                } else if at_start {
                    out.extend(c.to_uppercase());
                    at_start = false;
                } else {
                    out.extend(c.to_lowercase());
                }
            }
        }
    }
}

fn render(tokens: &[Token], src: &Source<'_>, rules: &RenameRules) -> String {
    let mut out = String::new();
    let mut case = InlineCase::Keep;
    for token in tokens {
        match token {
            Token::Case(c) => case = *c,
            Token::Literal(text) => push_cased(&mut out, text, case),
            Token::Text(field, range) => {
                let text = match field {
                    Field::Name => src.name,
                    Field::Ext => src.ext,
                    Field::Parent => src.parent,
                    Field::Grandparent => src.grandparent,
                };
                push_cased(&mut out, &slice_chars(text, *range), case);
            }
            Token::Counter {
                start,
                step,
                digits,
            } => {
                let start = start.unwrap_or(rules.counter.start);
                let step = step.unwrap_or(rules.counter.step);
                let index = i64::try_from(src.index).unwrap_or(i64::MAX);
                let value = start.saturating_add(step.saturating_mul(index));
                out.push_str(&format_counter(
                    value,
                    digits.unwrap_or(rules.counter.digits).clamp(1, 20),
                ));
            }
            Token::Date(parts) => {
                let Some(time) = src.modified else { continue };
                let t = civil_time(time, rules.utc_offset_secs);
                for part in parts {
                    let text = match part {
                        'Y' => format!("{:04}", t.year),
                        'y' => format!("{:02}", t.year.rem_euclid(100)),
                        'M' => format!("{:02}", t.month),
                        'D' => format!("{:02}", t.day),
                        'h' => format!("{:02}", t.hour),
                        'm' => format!("{:02}", t.minute),
                        _ => format!("{:02}", t.second),
                    };
                    out.push_str(&text);
                }
            }
        }
    }
    out
}

enum Replacer {
    Literal(Regex, String),
    Pattern(Regex, String),
}

fn build_regex(pattern: &str, case_sensitive: bool) -> Result<Regex, ToolError> {
    RegexBuilder::new(pattern)
        .case_insensitive(!case_sensitive)
        .size_limit(REGEX_SIZE_LIMIT)
        .build()
        .map_err(|_| ToolError::Invalid("invalid_regex"))
}

/// Pasa `$1` al formato `${1}` del motor (que leería `$1abc` como un grupo con nombre) y deja
/// cualquier otro `$` como texto.
fn convert_replacement(replace: &str) -> String {
    let mut out = String::new();
    let mut rest = replace;
    while let Some(pos) = rest.find('$') {
        out.push_str(&rest[..pos]);
        let (digits, tail) = leading_digits(&rest[pos + 1..]);
        if digits.is_empty() {
            out.push_str("$$");
        } else {
            out.push_str(&format!("${{{digits}}}"));
        }
        rest = tail;
    }
    out.push_str(rest);
    out
}

fn build_replacers(sr: &SearchReplace) -> Result<Vec<Replacer>, ToolError> {
    if sr.search.is_empty() {
        return Ok(Vec::new());
    }
    if sr.regex {
        let regex = build_regex(&sr.search, sr.case_sensitive)?;
        return Ok(vec![Replacer::Pattern(
            regex,
            convert_replacement(&sr.replace),
        )]);
    }
    let replacements: Vec<&str> = sr.replace.split('|').collect();
    let mut out = Vec::new();
    for (i, needle) in sr.search.split('|').enumerate() {
        if needle.is_empty() {
            continue;
        }
        let replacement = if replacements.len() == 1 {
            replacements[0]
        } else {
            replacements.get(i).copied().unwrap_or("")
        };
        out.push(Replacer::Literal(
            build_regex(&regex::escape(needle), sr.case_sensitive)?,
            replacement.to_string(),
        ));
    }
    Ok(out)
}

fn split_name(name: &str, is_dir: bool) -> (&str, &str) {
    if is_dir {
        return (name, "");
    }
    match name.rfind('.') {
        Some(pos) if pos > 0 => (&name[..pos], &name[pos + 1..]),
        _ => (name, ""),
    }
}

fn capitalize(text: &str, every_word: bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at_start = true;
    for c in text.chars() {
        if !c.is_alphanumeric() {
            out.push(c);
            at_start = at_start || every_word;
        } else if at_start {
            out.extend(c.to_uppercase());
            at_start = false;
        } else {
            out.extend(c.to_lowercase());
        }
    }
    out
}

fn apply_case(name: &str, is_dir: bool, mode: CaseMode) -> String {
    let every_word = match mode {
        CaseMode::Unchanged => return name.to_string(),
        CaseMode::Lower => return name.to_lowercase(),
        CaseMode::Upper => return name.to_uppercase(),
        CaseMode::FirstOfEachWord => true,
        CaseMode::FirstLetter => false,
    };
    let (stem, ext) = split_name(name, is_dir);
    if stem.len() == name.len() {
        capitalize(name, every_word)
    } else {
        format!("{}.{ext}", capitalize(stem, every_word))
    }
}

/// Comprueba que `name` sirve como nombre de fichero en cualquiera de las plataformas
/// soportadas. Los caracteres que solo prohíbe Windows se rechazan solo en Windows.
pub fn validate_name(name: &str) -> Result<(), InvalidReason> {
    if name.is_empty() {
        return Err(InvalidReason::Empty);
    }
    if name == "." || name == ".." {
        return Err(InvalidReason::DotName);
    }
    if name.contains(['/', '\\']) {
        return Err(InvalidReason::Separator);
    }
    if name.chars().any(char::is_control) {
        return Err(InvalidReason::ControlChar);
    }
    if is_reserved(name) {
        return Err(InvalidReason::Reserved);
    }
    if name.len() > MAX_NAME_BYTES {
        return Err(InvalidReason::TooLong);
    }
    if cfg!(windows)
        && (name.contains(['<', '>', ':', '"', '|', '?', '*']) || name.ends_with([' ', '.']))
    {
        return Err(InvalidReason::ForbiddenChar);
    }
    Ok(())
}

/// Nombres de dispositivo de Windows: lo son con cualquier extensión (`NUL.txt`).
fn is_reserved(name: &str) -> bool {
    let base = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    match base.as_str() {
        "CON" | "PRN" | "AUX" | "NUL" => true,
        _ => {
            base.len() == 4
                && (base.starts_with("COM") || base.starts_with("LPT"))
                && base.ends_with(|c: char| ('1'..='9').contains(&c))
        }
    }
}

fn collision_key(path: &Path, case_insensitive: bool) -> PathBuf {
    if !case_insensitive {
        return path.to_path_buf();
    }
    match (path.parent(), path.file_name()) {
        (Some(dir), Some(name)) => dir.join(name.to_string_lossy().to_lowercase()),
        _ => path.to_path_buf(),
    }
}

/// Vista previa leyendo el disco solo para saber qué nombres están ocupados.
pub fn plan(entries: &[RenameEntry], rules: &RenameRules) -> Result<Vec<PlanItem>, ToolError> {
    plan_with(entries, rules, &exists)
}

/// Vista previa pura: `exists` dice si una ruta está ocupada. Falla solo si las reglas no son
/// válidas (`invalid_template`, `invalid_regex`); los problemas de cada elemento van en su estado.
pub fn plan_with(
    entries: &[RenameEntry],
    rules: &RenameRules,
    exists: &dyn Fn(&Path) -> bool,
) -> Result<Vec<PlanItem>, ToolError> {
    let name_tokens = parse_template(&rules.name_template)?;
    let ext_tokens = parse_template(&rules.ext_template)?;
    let replacers = match &rules.search_replace {
        Some(sr) => build_replacers(sr)?,
        None => Vec::new(),
    };
    let (limit, include_ext) = rules.search_replace.as_ref().map_or((0, true), |sr| (usize::from(sr.only_first), sr.include_ext));
    let ci = rules.case_insensitive_fs;

    let mut items = Vec::with_capacity(entries.len());
    let mut sources: HashMap<PathBuf, usize> = HashMap::new();
    for (index, entry) in entries.iter().enumerate() {
        let unsupported = |reason| PlanItem {
            from: entry.path.clone(),
            to: entry.path.clone(),
            new_name: String::new(),
            status: PlanStatus::Invalid(reason),
        };
        let (Some(dir), Some(old)) = (
            entry.path.parent(),
            entry.path.file_name().and_then(|n| n.to_str()),
        ) else {
            items.push(unsupported(InvalidReason::UnsupportedSource));
            continue;
        };
        if sources
            .insert(collision_key(&entry.path, ci), index)
            .is_some()
        {
            items.push(unsupported(InvalidReason::DuplicateSource));
            continue;
        }
        let (name, ext) = split_name(old, entry.is_dir);
        let parent = dir
            .file_name()
            .map(|n| n.to_string_lossy())
            .unwrap_or_default();
        let grandparent = dir
            .parent()
            .and_then(Path::file_name)
            .map(|n| n.to_string_lossy())
            .unwrap_or_default();
        let src = Source {
            name,
            ext,
            parent: &parent,
            grandparent: &grandparent,
            modified: entry.modified,
            index,
        };
        let manual = rules
            .manual_names
            .get(index)
            .map(|n| n.trim())
            .filter(|n| !n.is_empty());
        let new_name = match manual {
            Some(name) => name.to_string(),
            None => {
                let mut new_name = render(&name_tokens, &src, rules);
                let new_ext = render(&ext_tokens, &src, rules);
                if !new_ext.is_empty() {
                    new_name.push('.');
                    new_name.push_str(&new_ext);
                }
                let (mut target, tail) = if include_ext {
                    (new_name, String::new())
                } else {
                    let (stem, ext) = split_name(&new_name, entry.is_dir);
                    let tail = if stem.len() == new_name.len() { String::new() } else { format!(".{ext}") };
                    (stem.to_string(), tail)
                };
                for replacer in &replacers {
                    target = match replacer {
                        Replacer::Literal(regex, text) => {
                            regex.replacen(&target, limit, NoExpand(text)).into_owned()
                        }
                        Replacer::Pattern(regex, text) => {
                            regex.replacen(&target, limit, text.as_str()).into_owned()
                        }
                    };
                }
                target.push_str(&tail);
                apply_case(&target, entry.is_dir, rules.case)
            }
        };
        let (to, status) = match validate_name(&new_name) {
            Err(reason) => (entry.path.clone(), PlanStatus::Invalid(reason)),
            Ok(()) if new_name == old => (entry.path.clone(), PlanStatus::Unchanged),
            Ok(()) => (dir.join(&new_name), PlanStatus::Ok),
        };
        items.push(PlanItem {
            from: entry.path.clone(),
            to,
            new_name,
            status,
        });
    }

    let mut targets: HashMap<PathBuf, Vec<usize>> = HashMap::new();
    for (i, item) in items.iter().enumerate() {
        if matches!(item.status, PlanStatus::Ok | PlanStatus::Unchanged) {
            targets
                .entry(collision_key(&item.to, ci))
                .or_default()
                .push(i);
        }
    }
    for group in targets.values().filter(|g| g.len() > 1) {
        for &i in group {
            if items[i].status == PlanStatus::Ok {
                items[i].status = PlanStatus::CollidesInBatch;
            }
        }
    }

    for item in &mut items {
        if item.status == PlanStatus::Ok
            && !sources.contains_key(&collision_key(&item.to, ci))
            && exists(&item.to)
        {
            item.status = PlanStatus::CollidesWithExisting;
        }
    }
    loop {
        let mut changed = false;
        for i in 0..items.len() {
            if items[i].status != PlanStatus::Ok {
                continue;
            }
            if let Some(&owner) = sources.get(&collision_key(&items[i].to, ci))
                && owner != i
                && items[owner].status != PlanStatus::Ok
            {
                items[i].status = PlanStatus::CollidesInBatch;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    Ok(items)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenameStep {
    pub from: PathBuf,
    pub to: PathBuf,
}

/// Cambios de nombre hechos, en el orden en que se hicieron, incluidos los pasos por nombres
/// temporales. `undo` los revierte del último al primero.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct UndoLog {
    pub steps: Vec<RenameStep>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ApplyResult {
    /// Elementos que ya tienen su nombre final.
    pub renamed: usize,
    /// Elementos del plan que no estaban en estado `Ok` y no se han tocado.
    pub skipped: usize,
    pub cancelled: bool,
    /// Fallo que detuvo el trabajo. Lo hecho hasta entonces está en `undo`.
    pub error: Option<ItemError>,
    pub undo: UndoLog,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UndoResult {
    pub undone: usize,
    pub error: Option<ItemError>,
    /// Pasos que quedan por revertir si hubo un fallo.
    pub remaining: UndoLog,
}

/// En un sistema de ficheros que no distingue mayúsculas, `a.txt` → `A.TXT` «ya existe» pero es
/// el mismo fichero. Solo se acepta si además de coincidir el nombre es la misma entrada.
fn same_entry(a: &Path, b: &Path) -> bool {
    let (Some(name_a), Some(name_b)) = (a.file_name(), b.file_name()) else {
        return false;
    };
    if a.parent() != b.parent()
        || name_a.to_string_lossy().to_lowercase() != name_b.to_string_lossy().to_lowercase()
    {
        return false;
    }
    same_inode(a, b)
}

#[cfg(unix)]
fn same_inode(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (fs::symlink_metadata(a), fs::symlink_metadata(b)) {
        (Ok(x), Ok(y)) => x.dev() == y.dev() && x.ino() == y.ino(),
        _ => false,
    }
}

#[cfg(not(unix))]
fn same_inode(_a: &Path, _b: &Path) -> bool {
    true
}

/// Renombra sin pisar: si el destino existe y no es la misma entrada, falla.
fn rename_no_clobber(from: &Path, to: &Path) -> Result<(), ToolError> {
    if exists(to) && !same_entry(from, to) {
        return Err(ToolError::AlreadyExists);
    }
    Ok(fs::rename(from, to)?)
}

fn temp_name(dir: &Path) -> Result<PathBuf, ToolError> {
    (0..100_000u32)
        .map(|n| dir.join(format!(".duxren-{}-{n}.tmp", std::process::id())))
        .find(|p| !exists(p))
        .ok_or(ToolError::AlreadyExists)
}

struct Runner<'a> {
    plan: &'a [PlanItem],
    current: Vec<PathBuf>,
    from_keys: Vec<PathBuf>,
    to_keys: Vec<PathBuf>,
    done: Vec<bool>,
    moved: Vec<bool>,
    occupied: HashMap<PathBuf, usize>,
    waiters: HashMap<PathBuf, Vec<usize>>,
    queue: VecDeque<usize>,
    log: UndoLog,
}

impl Runner<'_> {
    /// Un elemento puede ir a su destino cuando ningún otro pendiente sigue ocupándolo.
    fn ready(&self, i: usize) -> bool {
        let own = usize::from(!self.moved[i] && self.from_keys[i] == self.to_keys[i]);
        self.occupied.get(&self.to_keys[i]).copied().unwrap_or(0) <= own
    }

    fn release(&mut self, i: usize) {
        self.moved[i] = true;
        if let Some(count) = self.occupied.get_mut(&self.from_keys[i]) {
            *count = count.saturating_sub(1);
        }
        let waiting = self
            .waiters
            .get(&self.from_keys[i])
            .cloned()
            .unwrap_or_default();
        for w in waiting {
            if !self.done[w] && self.ready(w) {
                self.queue.push_back(w);
            }
        }
    }

    fn step(&mut self, i: usize, to: PathBuf) -> Result<(), ItemError> {
        rename_no_clobber(&self.current[i], &to)
            .map_err(|e| ItemError::new(&self.current[i], &e))?;
        self.log.steps.push(RenameStep {
            from: std::mem::replace(&mut self.current[i], to.clone()),
            to,
        });
        Ok(())
    }

    fn finish(&mut self, i: usize) -> Result<(), ItemError> {
        self.step(i, self.plan[i].to.clone())?;
        self.done[i] = true;
        if !self.moved[i] {
            self.release(i);
        }
        Ok(())
    }

    /// Rompe un ciclo apartando un elemento a un nombre temporal, lo que libera su nombre.
    fn park(&mut self, i: usize) -> Result<(), ItemError> {
        let dir = self.plan[i].from.parent().unwrap_or(Path::new(""));
        let temp = temp_name(dir).map_err(|e| ItemError::new(&self.plan[i].from, &e))?;
        self.step(i, temp)?;
        self.release(i);
        if self.ready(i) {
            self.queue.push_back(i);
        }
        Ok(())
    }
}

/// Un plan puede llegar de fuera: solo se aceptan cambios de nombre dentro de la misma carpeta,
/// a un nombre válido y sin orígenes ni destinos repetidos.
fn validate_plan(plan: &[PlanItem], active: &[usize]) -> Result<(), ItemError> {
    let invalid = |item: &PlanItem| ItemError {
        path: item.from.to_string_lossy().into_owned(),
        code: "invalid_plan".into(),
    };
    let (mut froms, mut tos) = (HashSet::new(), HashSet::new());
    for &i in active {
        let item = &plan[i];
        let name_ok = item
            .to
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| validate_name(n).is_ok());
        let same_dir = item.from.parent().is_some() && item.from.parent() == item.to.parent();
        if !name_ok || !same_dir || item.from.file_name().is_none() || item.from == item.to {
            return Err(invalid(item));
        }
        if !froms.insert(&item.from) || !tos.insert(&item.to) {
            return Err(invalid(item));
        }
    }
    Ok(())
}

/// Ejecuta los elementos en estado `Ok`. Nunca pisa un fichero existente: cada paso comprueba
/// el destino justo antes de renombrar. Al primer fallo, o si se cancela, se detiene y devuelve
/// lo hecho en `undo`; un elemento apartado a un nombre temporal también vuelve a su sitio con
/// `undo`. Si el plan no es válido no se toca nada.
pub fn apply(
    plan: &[PlanItem],
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(&Progress),
) -> ApplyResult {
    let active: Vec<usize> = (0..plan.len())
        .filter(|&i| plan[i].status == PlanStatus::Ok)
        .collect();
    let mut result = ApplyResult {
        skipped: plan.len() - active.len(),
        ..Default::default()
    };
    if let Err(error) = validate_plan(plan, &active) {
        result.error = Some(error);
        return result;
    }

    let mut runner = Runner {
        plan,
        current: plan.iter().map(|p| p.from.clone()).collect(),
        from_keys: plan.iter().map(|p| collision_key(&p.from, true)).collect(),
        to_keys: plan.iter().map(|p| collision_key(&p.to, true)).collect(),
        done: vec![false; plan.len()],
        moved: vec![false; plan.len()],
        occupied: HashMap::new(),
        waiters: HashMap::new(),
        queue: VecDeque::new(),
        log: UndoLog::default(),
    };
    for &i in &active {
        *runner
            .occupied
            .entry(runner.from_keys[i].clone())
            .or_default() += 1;
        runner
            .waiters
            .entry(runner.to_keys[i].clone())
            .or_default()
            .push(i);
    }
    let ready: Vec<usize> = active
        .iter()
        .copied()
        .filter(|&i| runner.ready(i))
        .collect();
    runner.queue.extend(ready);

    let mut state = Progress {
        files_total: active.len() as u64,
        ..Default::default()
    };
    progress(&state);
    let mut next_parked = 0;
    let outcome: Result<(), ItemError> = (|| {
        loop {
            while let Some(i) = runner.queue.pop_front() {
                if runner.done[i] || !runner.ready(i) {
                    continue;
                }
                if check(cancel).is_err() {
                    result.cancelled = true;
                    return Ok(());
                }
                runner.finish(i)?;
                result.renamed += 1;
                state.files_done += 1;
                progress(&state);
            }
            while next_parked < active.len() && runner.moved[active[next_parked]] {
                next_parked += 1;
            }
            let Some(&i) = active.get(next_parked) else {
                return Ok(());
            };
            if check(cancel).is_err() {
                result.cancelled = true;
                return Ok(());
            }
            runner.park(i)?;
        }
    })();
    result.error = outcome.err();
    result.undo = runner.log;
    result
}

/// Revierte un registro del último paso al primero, sin pisar nada. Si un paso falla se
/// detiene y devuelve en `remaining` lo que queda por revertir.
pub fn undo(log: &UndoLog) -> UndoResult {
    let mut result = UndoResult::default();
    for (i, step) in log.steps.iter().enumerate().rev() {
        if let Err(e) = rename_no_clobber(&step.to, &step.from) {
            result.error = Some(ItemError::new(&step.to, &e));
            result.remaining = UndoLog {
                steps: log.steps[..=i].to_vec(),
            };
            return result;
        }
        result.undone += 1;
    }
    result
}

#[cfg(test)]
mod tests;
