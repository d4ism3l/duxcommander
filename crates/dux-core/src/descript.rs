//! Comentarios de ficheros en `descript.ion`, el formato de Total Commander y 4DOS.
//!
//! Cada línea es `nombre comentario`, con el nombre entre comillas si lleva espacios. Un
//! comentario de varias líneas se guarda en una sola con las saltos escritos como `\n` y los
//! bytes `0x04 0xC2` al final. El fichero puede ser UTF-8 (con o sin BOM) o ANSI (Windows-1252);
//! al guardar se conserva su codificación salvo que el texto nuevo no quepa en ANSI, en cuyo caso
//! pasa a UTF-8 con BOM. Las líneas que no se entienden se conservan tal cual. El contenido es no
//! confiable: el tamaño leído está acotado y quien muestre los comentarios debe neutralizar los
//! caracteres de control.

use std::collections::HashMap;
use std::fs;
use std::io::{self, Read, Write};
use std::path::Path;

pub const FILE_NAME: &str = "descript.ion";
/// Tamaño máximo de `descript.ion` que se lee.
pub const MAX_FILE_BYTES: u64 = 4 << 20;
/// Longitud máxima de un comentario, en caracteres.
pub const MAX_COMMENT_CHARS: usize = 4096;

const MULTILINE_MARK: [u8; 2] = [0x04, 0xC2];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DescriptError {
    /// El nombre no se puede escribir en `descript.ion` (vacío, con comillas o saltos de línea).
    BadName,
    /// El comentario es demasiado largo o tiene caracteres que el formato no admite.
    BadComment,
    TooLarge,
    Io(io::ErrorKind),
}

impl DescriptError {
    /// Código estable para la interfaz.
    pub fn code(&self) -> String {
        match self {
            Self::BadName => "comment_bad_name".into(),
            Self::BadComment => "comment_bad_text".into(),
            Self::TooLarge => "comment_file_too_big".into(),
            Self::Io(io::ErrorKind::NotFound) => "not_found".into(),
            Self::Io(io::ErrorKind::PermissionDenied) => "permission_denied".into(),
            Self::Io(k) => format!("io:{k}"),
        }
    }
}

impl From<io::Error> for DescriptError {
    fn from(e: io::Error) -> Self {
        Self::Io(e.kind())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Encoding {
    Utf8,
    Ansi,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Line {
    Entry { name: String, comment: String },
    Raw(String),
}

/// Contenido de un `descript.ion`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Descriptions {
    lines: Vec<Line>,
    encoding: Encoding,
    bom: bool,
    crlf: bool,
    /// No viene de un fichero: la BOM se decide por el contenido.
    fresh: bool,
}

impl Default for Descriptions {
    fn default() -> Self {
        Self { lines: Vec::new(), encoding: Encoding::Utf8, bom: false, crlf: true, fresh: true }
    }
}

fn raw_lines(body: &[u8]) -> impl Iterator<Item = (&[u8], bool)> {
    body.split(|&b| b == b'\n').filter_map(|raw| {
        let raw = raw.strip_suffix(b"\r").unwrap_or(raw);
        if raw.is_empty() {
            return None;
        }
        Some(match raw.strip_suffix(&MULTILINE_MARK) {
            Some(r) => (r, true),
            None => (raw, false),
        })
    })
}

const CP1252_HIGH: [u16; 32] = [
    0x20AC, 0x0081, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160, 0x2039, 0x0152, 0x008D, 0x017D, 0x008F,
    0x0090, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014, 0x02DC, 0x2122, 0x0161, 0x203A, 0x0153, 0x009D, 0x017E, 0x0178,
];

fn ansi_decode(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|&b| match b {
            0x80..=0x9F => char::from_u32(u32::from(CP1252_HIGH[usize::from(b - 0x80)])).unwrap_or('\u{FFFD}'),
            _ => char::from(b),
        })
        .collect()
}

fn ansi_byte(c: char) -> Option<u8> {
    let n = c as u32;
    if n < 0x80 || (0xA0..=0xFF).contains(&n) {
        return Some(n as u8);
    }
    CP1252_HIGH.iter().position(|&x| u32::from(x) == n).map(|i| 0x80 + i as u8)
}

fn split_entry(line: &str) -> Option<(String, String)> {
    let (name, rest) = if let Some(quoted) = line.strip_prefix('"') {
        let end = quoted.find('"')?;
        (&quoted[..end], &quoted[end + 1..])
    } else {
        let end = line.find([' ', '\t']).unwrap_or(line.len());
        (&line[..end], &line[end..])
    };
    if name.is_empty() {
        return None;
    }
    Some((name.to_owned(), rest.trim_start_matches([' ', '\t']).to_owned()))
}

fn lower(name: &str) -> String {
    name.to_lowercase()
}

impl Descriptions {
    pub fn parse(bytes: &[u8]) -> Self {
        let bom = bytes.starts_with(&[0xEF, 0xBB, 0xBF]);
        let body = if bom { &bytes[3..] } else { bytes };
        let utf8 = bom || raw_lines(body).all(|(raw, _)| std::str::from_utf8(raw).is_ok());
        let encoding = if utf8 { Encoding::Utf8 } else { Encoding::Ansi };
        let crlf = !body.contains(&b'\n') || memchr_crlf(body);
        let mut lines = Vec::new();
        for (raw, multi) in raw_lines(body) {
            let text = match encoding {
                Encoding::Utf8 => String::from_utf8_lossy(raw).into_owned(),
                Encoding::Ansi => ansi_decode(raw),
            };
            let (text, multi) = match text.strip_suffix("\u{4}\u{C2}") {
                Some(t) => (t.to_owned(), true),
                None => (text, multi),
            };
            lines.push(match split_entry(&text) {
                Some((name, comment)) => Line::Entry { name, comment: if multi { comment.replace("\\n", "\n") } else { comment } },
                None if multi => Line::Raw(format!("{text}\u{4}\u{C2}")),
                None => Line::Raw(text),
            });
        }
        Self { lines, encoding, bom, crlf, fresh: false }
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    /// Comentario de `name`, sin distinguir mayúsculas.
    pub fn get(&self, name: &str) -> Option<&str> {
        let key = lower(name);
        self.lines.iter().find_map(|l| match l {
            Line::Entry { name, comment } if lower(name) == key => Some(comment.as_str()),
            _ => None,
        })
    }

    /// Todos los comentarios, con el nombre en minúsculas como clave. Si un nombre se repite
    /// vale el primero, como al buscarlo con [`get`](Self::get).
    pub fn to_map(&self) -> HashMap<String, String> {
        let mut map = HashMap::new();
        for l in &self.lines {
            if let Line::Entry { name, comment } = l {
                map.entry(lower(name)).or_insert_with(|| comment.clone());
            }
        }
        map
    }

    /// Pone, cambia o (con `None` o texto vacío) quita el comentario de `name`.
    pub fn set(&mut self, name: &str, comment: Option<&str>) -> Result<(), DescriptError> {
        if name.is_empty() || name.contains(['"', '\n', '\r', '\0']) {
            return Err(DescriptError::BadName);
        }
        let comment = comment.map(|c| c.trim_end_matches(['\n', ' ', '\t'])).filter(|c| !c.trim().is_empty());
        if let Some(c) = comment
            && (c.chars().count() > MAX_COMMENT_CHARS || c.contains(['\r', '\0', '\u{4}']))
        {
            return Err(DescriptError::BadComment);
        }
        let key = lower(name);
        let mut found = false;
        self.lines.retain_mut(|l| match l {
            Line::Entry { name: n, comment: old } if lower(n) == key => {
                if found {
                    return false;
                }
                found = true;
                match comment {
                    Some(c) => {
                        *n = name.to_owned();
                        *old = c.to_owned();
                        true
                    }
                    None => false,
                }
            }
            _ => true,
        });
        if !found && let Some(c) = comment {
            self.lines.push(Line::Entry { name: name.to_owned(), comment: c.to_owned() });
        }
        Ok(())
    }

    /// Cambia el nombre al que pertenece un comentario (al renombrar el fichero).
    pub fn rename(&mut self, from: &str, to: &str) -> Result<bool, DescriptError> {
        let Some(comment) = self.get(from).map(str::to_owned) else {
            return Ok(false);
        };
        self.set(to, Some(&comment))?;
        if lower(from) != lower(to) {
            self.set(from, None)?;
        }
        Ok(true)
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let texts: Vec<(String, bool)> = self
            .lines
            .iter()
            .map(|l| match l {
                Line::Raw(t) => (t.clone(), false),
                Line::Entry { name, comment } => {
                    let name = if name.contains([' ', '\t']) { format!("\"{name}\"") } else { name.clone() };
                    let multi = comment.contains('\n');
                    (format!("{name} {}", if multi { comment.replace('\n', "\\n") } else { comment.clone() }), multi)
                }
            })
            .collect();
        let ansi = self.encoding == Encoding::Ansi && texts.iter().all(|(t, _)| t.chars().all(|c| ansi_byte(c).is_some()));
        let utf8_bom = !ansi
            && match (self.fresh, self.encoding) {
                (true, _) => texts.iter().any(|(t, _)| !t.is_ascii()),
                (false, Encoding::Utf8) => self.bom,
                (false, Encoding::Ansi) => true,
            };
        let mut out = Vec::new();
        if utf8_bom {
            out.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
        }
        for (text, multi) in texts {
            if ansi {
                out.extend(text.chars().filter_map(ansi_byte));
            } else {
                out.extend_from_slice(text.as_bytes());
            }
            if multi {
                out.extend_from_slice(&MULTILINE_MARK);
            }
            out.extend_from_slice(if self.crlf { b"\r\n" } else { b"\n" });
        }
        out
    }
}

fn memchr_crlf(body: &[u8]) -> bool {
    body.windows(2).any(|w| w == b"\r\n")
}

/// Lee el `descript.ion` de `dir`. `None` si no existe.
pub fn load(dir: &Path) -> Result<Option<Descriptions>, DescriptError> {
    let file = match fs::File::open(dir.join(FILE_NAME)) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    if !file.metadata()?.is_file() {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(DescriptError::TooLarge);
    }
    Ok(Some(Descriptions::parse(&bytes)))
}

/// Escribe `descriptions` en `dir` de forma atómica; si queda vacío, borra el fichero.
pub fn save(dir: &Path, descriptions: &Descriptions) -> Result<(), DescriptError> {
    let path = dir.join(FILE_NAME);
    if descriptions.is_empty() {
        return match fs::remove_file(&path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        };
    }
    let tmp = dir.join(format!(".{FILE_NAME}.duxtmp-{}", std::process::id()));
    let written = (|| -> io::Result<()> {
        let mut f = fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        f.write_all(&descriptions.to_bytes())?;
        f.sync_all()?;
        fs::rename(&tmp, &path)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    Ok(written?)
}

/// Pone o quita el comentario de `name` en el `descript.ion` de `dir`.
pub fn set_comment(dir: &Path, name: &str, comment: Option<&str>) -> Result<(), DescriptError> {
    let mut d = load(dir)?.unwrap_or_default();
    d.set(name, comment)?;
    save(dir, &d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lee_nombres_con_y_sin_comillas_y_multilinea() {
        let mut bytes = b"informe.pdf Resumen anual\r\n\"mi foto.jpg\" Playa de 2024\r\nnotas.txt Primera\\nSegunda".to_vec();
        bytes.extend_from_slice(&MULTILINE_MARK);
        bytes.extend_from_slice(b"\r\nlinea rara sin nombre\"\r\n\"sin cierre\r\n");
        let d = Descriptions::parse(&bytes);
        assert_eq!(Descriptions::parse(b"\"a b\"    x").get("a b"), Some("x"));
        assert_eq!(d.get("INFORME.PDF"), Some("Resumen anual"));
        assert_eq!(d.get("mi foto.jpg"), Some("Playa de 2024"));
        assert_eq!(d.get("notas.txt"), Some("Primera\nSegunda"));
        assert_eq!(d.to_map().len(), 4, "«linea» también cuenta como nombre");
        assert_eq!(d.to_bytes(), bytes, "lo que no se toca se escribe igual");
    }

    #[test]
    fn ansi_y_utf8() {
        let d = Descriptions::parse(b"a.txt Caf\xe9 \x80\r\n");
        assert_eq!(d.get("a.txt"), Some("Café €"));
        assert_eq!(d.to_bytes(), b"a.txt Caf\xe9 \x80\r\n", "sigue en ANSI");

        let mut d2 = d.clone();
        d2.set("b.txt", Some("日本")).unwrap();
        let out = d2.to_bytes();
        assert!(out.starts_with(&[0xEF, 0xBB, 0xBF]), "pasa a UTF-8 con BOM");
        let back = Descriptions::parse(&out);
        assert_eq!((back.get("a.txt"), back.get("b.txt")), (Some("Café €"), Some("日本")));

        let mut fresh = Descriptions::default();
        fresh.set("x", Some("plain")).unwrap();
        assert_eq!(fresh.to_bytes(), b"x plain\r\n");
        fresh.set("y", Some("ñ")).unwrap();
        assert!(fresh.to_bytes().starts_with(&[0xEF, 0xBB, 0xBF]));

        let lf = Descriptions::parse(b"a b\n");
        assert_eq!(lf.to_bytes(), b"a b\n", "conserva LF");
        let mut plain = Descriptions::parse("a ñ\r\n".as_bytes());
        plain.set("b", Some("ü")).unwrap();
        assert_eq!(plain.to_bytes(), "a ñ\r\nb ü\r\n".as_bytes(), "UTF-8 sin BOM sigue sin BOM");
        let mut multi = "m á\\nb".as_bytes().to_vec();
        multi.extend_from_slice(&MULTILINE_MARK);
        assert_eq!(Descriptions::parse(&multi).get("m"), Some("á\nb"), "la marca no la hace ANSI");
    }

    #[test]
    fn poner_cambiar_y_quitar() {
        let mut d = Descriptions::parse(b"A.txt uno\r\na.TXT duplicado\r\nb.txt dos\r\n");
        d.set("a.txt", Some("nuevo\nde dos líneas")).unwrap();
        assert_eq!(d.get("A.TXT"), Some("nuevo\nde dos líneas"));
        assert_eq!(d.to_map().len(), 2, "el duplicado desaparece");
        d.set("con espacio.txt", Some("x")).unwrap();
        let text = String::from_utf8_lossy(&d.to_bytes()).into_owned();
        assert!(text.contains("\"con espacio.txt\" x"));
        assert!(text.contains("a.txt nuevo\\nde dos líneas\u{4}"));
        d.set("b.txt", Some("   ")).unwrap();
        assert_eq!(d.get("b.txt"), None);
        assert!(d.rename("a.txt", "c.txt").unwrap());
        assert_eq!((d.get("a.txt"), d.get("c.txt")), (None, Some("nuevo\nde dos líneas")));
        assert!(!d.rename("zz", "yy").unwrap());

        assert_eq!(d.set("a\"b", Some("x")), Err(DescriptError::BadName));
        assert_eq!(d.set("", Some("x")), Err(DescriptError::BadName));
        assert_eq!(d.set("a", Some("x\ry")), Err(DescriptError::BadComment));
        assert_eq!(d.set("a", Some(&"x".repeat(MAX_COMMENT_CHARS + 1))), Err(DescriptError::BadComment));
    }

    #[test]
    fn cargar_guardar_y_borrar_si_queda_vacio() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load(dir.path()).unwrap(), None);
        set_comment(dir.path(), "f.txt", Some("hola")).unwrap();
        assert_eq!(load(dir.path()).unwrap().unwrap().get("f.txt"), Some("hola"));
        set_comment(dir.path(), "f.txt", None).unwrap();
        assert!(!dir.path().join(FILE_NAME).exists());
        let names: Vec<_> = fs::read_dir(dir.path()).unwrap().collect();
        assert!(names.is_empty(), "sin temporales");

        fs::write(dir.path().join(FILE_NAME), vec![b'a'; MAX_FILE_BYTES as usize + 1]).unwrap();
        assert_eq!(load(dir.path()), Err(DescriptError::TooLarge));
    }
}
