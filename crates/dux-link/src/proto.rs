//! Protocolo de aplicación de DuxLink sobre una conexión QUIC por transferencia o por
//! emparejamiento (ALPN [`ALPN`]). Quien conecta abre un flujo bidireccional de control y habla
//! primero. Los mensajes de control son tramas: longitud de 4 bytes en orden de red y ese número
//! de bytes de JSON. El contenido de cada fichero va en un flujo unidireccional propio: una
//! trama [`FileHeader`], los bytes desde `offset` y los 32 bytes del BLAKE3 del fichero entero.
//!
//! Todo lo que llega del otro extremo es entrada no confiable: las tramas tienen tope de
//! tamaño, la memoria crece con lo que llega y no con lo anunciado, y las rutas de una oferta
//! pasan por [`safe_parts`] y [`validate_offer`] antes de tocar el disco.

use std::collections::HashSet;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use unicode_normalization::{UnicodeNormalization as _, is_nfc};

use crate::error::{LinkError, err};

pub const ALPN: &[u8] = b"dux-link/1";
pub const PROTOCOL: u32 = 1;
/// Etiqueta del exportador TLS (RFC 5705) del que sale el código de emparejamiento.
pub const EXPORTER_LABEL: &[u8] = b"duxlink pairing";
/// Sufijo de lo que se está recibiendo y aún no tiene su nombre final.
pub const PART_SUFFIX: &str = ".duxpart";

/// Trama de control más grande que se acepta (la oferta de muchos ficheros es la mayor).
pub const MAX_FRAME: usize = 4 << 20;
/// Tramas pequeñas: todo lo que no es el saludo.
pub const MAX_SMALL_FRAME: usize = 256 << 10;
pub const MAX_ITEMS: usize = 20_000;
pub const MAX_PATH_BYTES: usize = 1024;
pub const MAX_PART_BYTES: usize = 255;
pub const MAX_DEPTH: usize = 32;
pub const MAX_NAME_CHARS: usize = 64;
const READ_STEP: usize = 64 << 10;

/// Códigos de cierre de la conexión QUIC.
pub const CLOSE_DONE: u32 = 0;
pub const CLOSE_REFUSED: u32 = 1;
pub const CLOSE_CANCELLED: u32 = 3;
pub const CLOSE_ERROR: u32 = 4;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Hello {
    pub v: u32,
    /// Nombre visible del equipo que conecta. Su id no viaja aquí: es el que demostró en TLS.
    pub name: String,
    pub purpose: Purpose,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Purpose {
    Offer {
        items: Vec<Item>,
    },
    Pair {
        /// Compromiso (BLAKE3, hexadecimal) con el número aleatorio de quien inicia.
        commit: String,
        /// Secreto de un solo uso de una invitación, si se empareja por enlace.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token: Option<String>,
    },
}

/// Una entrada de una oferta: un fichero o una carpeta vacía. `path` es relativa, con `/` entre
/// sus partes y en Unicode NFC. No hay enlaces en el protocolo.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Item {
    pub path: String,
    pub size: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dir: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Answer {
    pub accept: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Por cada entrada de la oferta, cuántos bytes tiene ya el receptor de un intento anterior.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resume: Vec<u64>,
    /// Nombre visible de quien contesta.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FileHeader {
    pub index: u32,
    pub offset: u64,
}

/// Tras el último fichero: el emisor ha terminado y espera el [`Outcome`].
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Done {
    pub files: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Outcome {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Número aleatorio de 32 bytes en hexadecimal: el de quien responde, y después el de quien
/// inició (que abre su compromiso).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PairNonce {
    pub nonce: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PairConfirm {
    pub ok: bool,
}

pub fn encode<T: Serialize>(value: &T) -> Result<Vec<u8>, LinkError> {
    let body = serde_json::to_vec(value).map_err(|_| err("invalid_frame"))?;
    if body.len() > MAX_FRAME {
        return Err(err("too_many_items"));
    }
    let mut frame = Vec::with_capacity(body.len() + 4);
    frame.extend_from_slice(&(body.len() as u32).to_be_bytes());
    frame.extend_from_slice(&body);
    Ok(frame)
}

/// Longitud del cuerpo que anuncia una cabecera, si no pasa de `max`.
pub fn frame_len(header: [u8; 4], max: usize) -> Result<usize, LinkError> {
    let len = u32::from_be_bytes(header) as usize;
    if len == 0 || len > max.min(MAX_FRAME) { Err(err("invalid_frame")) } else { Ok(len) }
}

pub fn decode<T: DeserializeOwned>(body: &[u8]) -> Result<T, LinkError> {
    serde_json::from_slice(body).map_err(|_| err("invalid_frame"))
}

/// Decodifica una trama completa (cabecera y cuerpo) tal como viaja.
pub fn decode_frame<T: DeserializeOwned>(frame: &[u8], max: usize) -> Result<T, LinkError> {
    let header: [u8; 4] = frame.get(..4).and_then(|h| h.try_into().ok()).ok_or(err("invalid_frame"))?;
    let len = frame_len(header, max)?;
    if frame.len() - 4 != len {
        return Err(err("invalid_frame"));
    }
    decode(&frame[4..])
}

pub(crate) async fn write_frame<T: Serialize>(send: &mut iroh::endpoint::SendStream, value: &T) -> Result<(), LinkError> {
    let frame = encode(value)?;
    send.write_all(&frame).await.map_err(|_| err("connection_lost"))
}

pub(crate) async fn read_frame<T: DeserializeOwned>(recv: &mut iroh::endpoint::RecvStream, max: usize) -> Result<T, LinkError> {
    let mut header = [0u8; 4];
    recv.read_exact(&mut header).await.map_err(|_| err("connection_lost"))?;
    let len = frame_len(header, max)?;
    let mut body = Vec::with_capacity(len.min(READ_STEP));
    while body.len() < len {
        let want = (len - body.len()).min(READ_STEP);
        match recv.read_chunk(want).await {
            Ok(Some(chunk)) => body.extend_from_slice(&chunk),
            Ok(None) | Err(_) => return Err(err("connection_lost")),
        }
    }
    decode(&body)
}

/// Nombre visible tal como se guarda y se enseña: sin caracteres de control ni de dirección de
/// escritura, sin espacios en los extremos y con longitud acotada.
pub fn clean_name(name: &str) -> String {
    let kept: String = name.chars().filter(|c| !c.is_control() && !is_direction_mark(*c)).collect();
    kept.trim().chars().take(MAX_NAME_CHARS).collect::<String>().trim_end().to_string()
}

fn is_direction_mark(c: char) -> bool {
    matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
}

/// Ruta de fichero local a ruta de la oferta: nombre en NFC. La validez la decide [`safe_parts`].
pub fn wire_name(name: &str) -> String {
    name.nfc().collect()
}

/// Las partes de una ruta relativa recibida, o `invalid_path`. La regla es la misma en todas
/// las plataformas, para que una oferta valga igual en Linux, Windows y macOS: sin rutas
/// absolutas ni unidades, sin `.` ni `..`, sin separador `\`, sin caracteres de control ni de
/// dirección de escritura, sin los caracteres que Windows prohíbe, sin punto o espacio final,
/// sin nombres de dispositivo de Windows, sin el sufijo de los temporales, en NFC, y con
/// longitud y profundidad acotadas.
pub fn safe_parts(path: &str) -> Result<Vec<&str>, LinkError> {
    let bad = err("invalid_path");
    if path.is_empty() || path.len() > MAX_PATH_BYTES || !is_nfc(path) {
        return Err(bad);
    }
    let parts: Vec<&str> = path.split('/').collect();
    if parts.len() > MAX_DEPTH || !parts.iter().all(|part| safe_part(part)) {
        return Err(bad);
    }
    Ok(parts)
}

fn safe_part(part: &str) -> bool {
    if part.is_empty() || part.len() > MAX_PART_BYTES || part == "." || part == ".." {
        return false;
    }
    if part.chars().any(|c| c.is_control() || is_direction_mark(c) || "<>:\"|?*\\/".contains(c)) {
        return false;
    }
    if part.ends_with('.') || part.ends_with(' ') || part.starts_with(' ') {
        return false;
    }
    if part.to_lowercase().ends_with(PART_SUFFIX) {
        return false;
    }
    !is_windows_device(part)
}

/// `CON`, `PRN`, `AUX`, `NUL`, `COM0`…`COM9`, `LPT0`…`LPT9` (también con los superíndices ¹²³),
/// solos o seguidos de una extensión, sin distinguir mayúsculas.
fn is_windows_device(part: &str) -> bool {
    let base = part.split('.').next().unwrap_or_default().trim_end_matches(' ').to_ascii_uppercase();
    if matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") {
        return true;
    }
    let mut chars = base.chars();
    let prefix: String = chars.by_ref().take(3).collect();
    match (prefix.as_str(), chars.next(), chars.next()) {
        ("COM" | "LPT", Some(digit), None) => digit.is_ascii_digit() || matches!(digit, '¹' | '²' | '³'),
        _ => false,
    }
}

/// Lo que una oferta válida suma.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OfferSummary {
    pub files: u64,
    pub bytes: u64,
    /// Nombres de primer nivel, en orden de aparición.
    pub top_names: Vec<String>,
}

/// Valida una oferta entera: número de entradas, cada ruta, tamaño total, rutas repetidas
/// (sin distinguir mayúsculas, porque serían un solo fichero en NTFS y APFS) y un fichero que
/// a la vez es carpeta de otra entrada.
pub fn validate_offer(items: &[Item], max_bytes: u64) -> Result<OfferSummary, LinkError> {
    if items.is_empty() {
        return Err(err("invalid_offer"));
    }
    if items.len() > MAX_ITEMS {
        return Err(err("too_many_items"));
    }
    let mut summary = OfferSummary::default();
    let mut seen: HashSet<String> = HashSet::with_capacity(items.len());
    let mut files: HashSet<String> = HashSet::new();
    let mut parents: HashSet<String> = HashSet::new();
    for item in items {
        let parts = safe_parts(&item.path)?;
        if item.dir && item.size != 0 {
            return Err(err("invalid_offer"));
        }
        let key = item.path.to_lowercase();
        if !seen.insert(key.clone()) {
            return Err(err("invalid_offer"));
        }
        let mut prefix = String::new();
        for part in &parts[..parts.len() - 1] {
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(&part.to_lowercase());
            parents.insert(prefix.clone());
        }
        if !item.dir {
            files.insert(key);
            summary.files += 1;
        }
        summary.bytes = summary.bytes.checked_add(item.size).ok_or(err("too_large"))?;
        if summary.bytes > max_bytes {
            return Err(err("too_large"));
        }
        if !summary.top_names.iter().any(|name| name.to_lowercase() == parts[0].to_lowercase()) {
            summary.top_names.push(parts[0].to_string());
        }
    }
    if files.iter().any(|file| parents.contains(file)) {
        return Err(err("invalid_offer"));
    }
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, size: u64) -> Item {
        Item { path: path.into(), size, dir: false }
    }

    #[test]
    fn una_ruta_normal_se_acepta_por_partes() {
        assert_eq!(safe_parts("fotos/2024/playa.jpg").unwrap(), vec!["fotos", "2024", "playa.jpg"]);
        assert_eq!(safe_parts("Añó nuevo.txt").unwrap(), vec!["Añó nuevo.txt"]);
        assert!(safe_parts(".oculto").is_ok());
        assert!(safe_parts("COMPUTER.txt").is_ok());
        assert!(safe_parts("console").is_ok());
    }

    #[test]
    fn las_rutas_que_podrian_salir_de_la_bandeja_se_rechazan() {
        let bad = [
            "", "/etc/passwd", "../x", "a/../../x", "a/./b", "a//b", "a/", "/", "..", ".", "a\\b", "..\\x", "C:\\Windows\\x", "C:/Windows", "C:x", "\\\\servidor\\recurso",
            "a\u{0}b", "a\nb", "a\u{7f}b", "nombre\u{202e}gpj.exe",
        ];
        for path in bad {
            assert_eq!(safe_parts(path).unwrap_err().code, "invalid_path", "{path:?}");
        }
    }

    #[test]
    fn los_nombres_que_windows_no_admite_se_rechazan_en_todas_las_plataformas() {
        let bad = [
            "CON", "con", "nul.txt", "NUL.tar.gz", "aux", "PRN", "COM1", "com9.log", "LPT1", "lpt0", "COM¹", "dir/NUL", "CON .txt", "a<b", "a>b", "a:b", "a\"b", "a|b", "a?b", "a*b",
            "punto.", "espacio ", " espacio", "dir./x", "CONIN$",
        ];
        for path in bad {
            assert_eq!(safe_parts(path).unwrap_err().code, "invalid_path", "{path:?}");
        }
    }

    #[test]
    fn la_longitud_y_la_profundidad_de_una_ruta_estan_acotadas() {
        assert!(safe_parts(&"a".repeat(MAX_PART_BYTES)).is_ok());
        assert!(safe_parts(&"a".repeat(MAX_PART_BYTES + 1)).is_err());
        assert!(safe_parts(&vec!["d"; MAX_DEPTH].join("/")).is_ok());
        assert!(safe_parts(&vec!["d"; MAX_DEPTH + 1].join("/")).is_err());
        assert!(safe_parts(&vec!["a".repeat(200); 6].join("/")).is_err());
    }

    #[test]
    fn un_nombre_que_no_esta_en_nfc_o_que_parece_un_temporal_se_rechaza() {
        assert!(safe_parts("cafe\u{301}.txt").is_err());
        assert!(safe_parts(&wire_name("cafe\u{301}.txt")).is_ok());
        assert!(safe_parts("x.duxpart").is_err());
        assert!(safe_parts("dir.DUXPART/x").is_err());
    }

    #[test]
    fn una_oferta_valida_se_resume() {
        let items = vec![file("a.txt", 3), file("dir/b.bin", 10), Item { path: "dir/vacia".into(), size: 0, dir: true }, file("Dir/c", 1)];
        let summary = validate_offer(&items, 100).unwrap();
        assert_eq!(summary, OfferSummary { files: 3, bytes: 14, top_names: vec!["a.txt".into(), "dir".into()] });
    }

    #[test]
    fn una_oferta_incoherente_o_demasiado_grande_se_rechaza() {
        assert_eq!(validate_offer(&[], 10).unwrap_err().code, "invalid_offer");
        assert_eq!(validate_offer(&[file("a", 11)], 10).unwrap_err().code, "too_large");
        assert_eq!(validate_offer(&[file("a", u64::MAX), file("b", 1)], u64::MAX).unwrap_err().code, "too_large");
        assert_eq!(validate_offer(&[file("a", 1), file("A", 1)], 10).unwrap_err().code, "invalid_offer");
        assert_eq!(validate_offer(&[file("a", 1), file("a/b", 1)], 10).unwrap_err().code, "invalid_offer");
        assert_eq!(validate_offer(&[file("A/b", 1), file("a", 1)], 10).unwrap_err().code, "invalid_offer");
        assert_eq!(validate_offer(&[Item { path: "d".into(), size: 5, dir: true }], 10).unwrap_err().code, "invalid_offer");
        assert_eq!(validate_offer(&[file("ok", 1), file("../fuera", 1)], 10).unwrap_err().code, "invalid_path");
        let many: Vec<Item> = (0..=MAX_ITEMS).map(|i| file(&format!("f{i}"), 0)).collect();
        assert_eq!(validate_offer(&many, 10).unwrap_err().code, "too_many_items");
    }

    #[test]
    fn los_mensajes_conservan_su_forma_en_el_cable() {
        let hello = Hello { v: 1, name: "PC".into(), purpose: Purpose::Offer { items: vec![file("a", 3)] } };
        let frame = encode(&hello).unwrap();
        assert_eq!(&frame[..4], &((frame.len() - 4) as u32).to_be_bytes());
        assert!(String::from_utf8_lossy(&frame[4..]).contains("\"kind\":\"offer\""));
        assert_eq!(decode_frame::<Hello>(&frame, MAX_FRAME).unwrap(), hello);
        let pair = Hello { v: 1, name: "PC".into(), purpose: Purpose::Pair { commit: "00".into(), token: None } };
        assert_eq!(decode_frame::<Hello>(&encode(&pair).unwrap(), MAX_FRAME).unwrap(), pair);
    }

    #[test]
    fn una_trama_mal_formada_o_enorme_se_rechaza() {
        assert!(decode_frame::<Hello>(b"", MAX_FRAME).is_err());
        assert!(decode_frame::<Hello>(&[0, 0, 0, 0], MAX_FRAME).is_err());
        assert!(decode_frame::<Hello>(&[0xff, 0xff, 0xff, 0xff, b'{'], MAX_FRAME).is_err());
        assert!(frame_len(((MAX_FRAME + 1) as u32).to_be_bytes(), MAX_FRAME).is_err());
        assert!(frame_len(1000u32.to_be_bytes(), 999).is_err());
        let mut frame = encode(&Answer { accept: true, ..Default::default() }).unwrap();
        frame.push(b' ');
        assert!(decode_frame::<Answer>(&frame, MAX_FRAME).is_err());
        let unknown = br#"{"accept":true,"extra":1}"#;
        assert!(decode::<Answer>(unknown).is_err());
    }

    #[test]
    fn un_nombre_visible_se_limpia() {
        assert_eq!(clean_name("  Mi PC\n"), "Mi PC");
        assert_eq!(clean_name("a\u{202e}b\u{0}c"), "abc");
        assert_eq!(clean_name(&"x".repeat(500)).chars().count(), MAX_NAME_CHARS);
        assert_eq!(clean_name("\u{7}"), "");
    }

    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
    }

    fn decode_all(frame: &[u8]) {
        let _ = decode_frame::<Answer>(frame, MAX_SMALL_FRAME);
        let _ = decode_frame::<FileHeader>(frame, MAX_SMALL_FRAME);
        let _ = decode_frame::<Done>(frame, MAX_SMALL_FRAME);
        let _ = decode_frame::<Outcome>(frame, MAX_SMALL_FRAME);
        let _ = decode_frame::<PairNonce>(frame, MAX_SMALL_FRAME);
        let _ = decode_frame::<PairConfirm>(frame, MAX_SMALL_FRAME);
        if let Ok(hello) = decode_frame::<Hello>(frame, MAX_FRAME) {
            let _ = clean_name(&hello.name);
            if let Purpose::Offer { items } = &hello.purpose
                && validate_offer(items, 1 << 40).is_ok()
            {
                for item in items {
                    let parts = safe_parts(&item.path).expect("una oferta válida solo lleva rutas válidas");
                    assert!(parts.iter().all(|p| !p.is_empty() && *p != ".." && !p.contains(['/', '\\', ':'])));
                }
            }
        }
    }

    /// Robustez: tramas aleatorias y tramas válidas mutadas, con semilla fija. Nada puede
    /// entrar en pánico, y una oferta que pasa la validación solo lleva rutas seguras.
    #[test]
    fn las_tramas_aleatorias_o_mutadas_nunca_rompen_el_analizador() {
        let mut rng = Rng(0x5eed_d0c5_11c4_2026);
        let nasty = ["..", "/", "\\", "C:", "NUL", "a/../b", "\u{0}", "\u{202e}", "x.duxpart", " ", ".", "é", "e\u{301}", "\"", "{", "}", "[", ",", ":", "9999999999999999999999"];
        let seeds: Vec<Vec<u8>> = vec![
            encode(&Hello { v: 1, name: "PC de pruebas".into(), purpose: Purpose::Offer { items: vec![file("dir/a.txt", 12), file("b", 0), Item { path: "c".into(), size: 0, dir: true }] } }).unwrap(),
            encode(&Hello { v: 1, name: "x".into(), purpose: Purpose::Pair { commit: "ab".repeat(32), token: Some("cd".repeat(16)) } }).unwrap(),
            encode(&Answer { accept: true, reason: Some("declined".into()), resume: vec![0, 5, u64::MAX], name: "n".into() }).unwrap(),
            encode(&FileHeader { index: 7, offset: 99 }).unwrap(),
            encode(&Outcome { ok: false, error: Some("hash_mismatch".into()) }).unwrap(),
            encode(&PairNonce { nonce: "00".repeat(32) }).unwrap(),
        ];
        for round in 0..6000 {
            let mut frame = if round % 5 == 0 { (0..rng.below(200)).map(|_| rng.next() as u8).collect() } else { seeds[rng.below(seeds.len())].clone() };
            for _ in 0..1 + rng.below(4) {
                if frame.is_empty() {
                    break;
                }
                let at = rng.below(frame.len());
                match rng.below(6) {
                    0 => frame[at] = rng.next() as u8,
                    1 => frame.truncate(at),
                    2 => {
                        let insert = nasty[rng.below(nasty.len())].as_bytes();
                        frame.splice(at..at, insert.iter().copied());
                    }
                    3 => frame[at] ^= 1 << rng.below(8),
                    4 => {
                        let end = (at + rng.below(8)).min(frame.len());
                        frame.drain(at..end);
                    }
                    _ => {}
                }
            }
            if round % 2 == 0 && frame.len() >= 4 {
                let len = (frame.len() - 4) as u32;
                frame[..4].copy_from_slice(&len.to_be_bytes());
            }
            decode_all(&frame);
            let text = String::from_utf8_lossy(&frame);
            if let Ok(parts) = safe_parts(&text) {
                assert!(parts.iter().all(|p| *p != ".." && *p != "."));
            }
            let _ = clean_name(&text);
            let _ = wire_name(&text);
            let _ = crate::invite::Invite::parse(&text);
            let _ = text.parse::<crate::identity::DeviceId>();
        }
    }
}
