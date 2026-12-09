//! Codificación de los nombres en el canal de control y en los listados.

use std::io;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::secret::Secret;

/// Codificación de nombres de un perfil. `Auto` usa UTF-8 si el servidor lo anuncia en FEAT y,
/// si no, la codificación de reserva del perfil.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NameEncoding {
    #[default]
    Auto,
    Utf8,
    Latin1,
    Windows1252,
}

/// Codificación concreta ya decidida para una sesión.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Charset {
    Utf8,
    Latin1,
    Windows1252,
}

const CP1252_HIGH: [char; 32] = [
    '\u{20AC}', '\u{81}', '\u{201A}', '\u{192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}', '\u{2C6}', '\u{2030}',
    '\u{160}', '\u{2039}', '\u{152}', '\u{8D}', '\u{17D}', '\u{8F}', '\u{90}', '\u{2018}', '\u{2019}', '\u{201C}',
    '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}', '\u{2DC}', '\u{2122}', '\u{161}', '\u{203A}', '\u{153}', '\u{9D}',
    '\u{17E}', '\u{178}',
];

impl Charset {
    /// Elige la codificación de la sesión a partir del perfil y de si el servidor anuncia UTF-8.
    pub(crate) fn choose(wanted: NameEncoding, fallback: NameEncoding, server_utf8: bool) -> Charset {
        let concrete = |e: NameEncoding| match e {
            NameEncoding::Latin1 => Charset::Latin1,
            NameEncoding::Windows1252 => Charset::Windows1252,
            NameEncoding::Utf8 | NameEncoding::Auto => Charset::Utf8,
        };
        match wanted {
            NameEncoding::Auto if server_utf8 => Charset::Utf8,
            NameEncoding::Auto => concrete(fallback),
            other => concrete(other),
        }
    }

    /// Nunca falla: en UTF-8 los bytes no válidos pasan a U+FFFD (ese nombre se ve, pero no se
    /// puede volver a enviar tal cual al servidor).
    pub(crate) fn decode(self, bytes: &[u8]) -> String {
        match self {
            Charset::Utf8 => String::from_utf8_lossy(bytes).into_owned(),
            Charset::Latin1 => bytes.iter().map(|b| char::from(*b)).collect(),
            Charset::Windows1252 => bytes
                .iter()
                .map(|b| match b {
                    0x80..=0x9F => CP1252_HIGH[usize::from(b - 0x80)],
                    _ => char::from(*b),
                })
                .collect(),
        }
    }

    pub(crate) fn encode(self, text: &str) -> io::Result<Vec<u8>> {
        let unrepresentable = || io::Error::new(io::ErrorKind::InvalidInput, "name_encoding");
        match self {
            Charset::Utf8 => Ok(text.as_bytes().to_vec()),
            Charset::Latin1 => text.chars().map(|c| u8::try_from(u32::from(c)).map_err(|_| unrepresentable())).collect(),
            Charset::Windows1252 => text
                .chars()
                .map(|c| {
                    if let Some(i) = CP1252_HIGH.iter().position(|h| *h == c) {
                        return Ok(0x80 + i as u8);
                    }
                    match u8::try_from(u32::from(c)) {
                        Ok(b) if !(0x80..=0x9F).contains(&b) => Ok(b),
                        _ => Err(unrepresentable()),
                    }
                })
                .collect(),
        }
    }
}

/// Texto que ocupa el sitio de la contraseña en la orden `PASS` que ve `suppaftp`.
pub(crate) const PASSWORD_MARK: &str = "\u{1}dux-password\u{1}";

/// Hueco de un solo uso para la contraseña de la sesión que se está abriendo.
#[derive(Debug, Default)]
pub(crate) struct SecretSlot(Mutex<Option<Secret>>);

impl SecretSlot {
    pub(crate) fn arm(&self, secret: Secret) {
        *self.0.lock().unwrap_or_else(|p| p.into_inner()) = Some(secret);
    }

    pub(crate) fn clear(&self) {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).take();
    }

    fn take(&self) -> Option<Secret> {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).take()
    }
}

/// Codificación que se entrega a `suppaftp`. Además de traducir nombres, pone la contraseña
/// real en la orden `PASS` justo al codificarla: así el secreto no pasa por las cadenas ni por
/// las trazas de `suppaftp`, que registra en `trace` cada orden que envía.
#[derive(Debug)]
pub(crate) struct WireEncoding {
    pub(crate) charset: Charset,
    pub(crate) secret: Arc<SecretSlot>,
}

impl suppaftp::Encoding for WireEncoding {
    fn decode(&self, bytes: &[u8]) -> String {
        self.charset.decode(bytes)
    }

    fn encode(&self, text: &str) -> io::Result<Vec<u8>> {
        let is_password = text
            .strip_prefix("PASS ")
            .and_then(|rest| rest.strip_suffix("\r\n"))
            .is_some_and(|argument| argument == PASSWORD_MARK);
        if !is_password {
            return self.charset.encode(text);
        }
        let secret = self.secret.take().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "password_unavailable"))?;
        let mut line = b"PASS ".to_vec();
        line.extend_from_slice(&self.charset.encode(secret.expose())?);
        line.extend_from_slice(b"\r\n");
        Ok(line)
    }
}

#[cfg(test)]
mod tests {
    use suppaftp::Encoding;

    use super::*;

    #[test]
    fn latin1_y_windows_1252_son_reversibles_para_todos_los_bytes() {
        let all: Vec<u8> = (0u8..=255).collect();
        for charset in [Charset::Latin1, Charset::Windows1252] {
            let text = charset.decode(&all);
            assert_eq!(charset.encode(&text).unwrap(), all, "{charset:?}");
        }
        assert_eq!(Charset::Windows1252.decode(b"\x80 caf\xE9"), "€ café");
        assert_eq!(Charset::Latin1.decode(b"ca\xF1\xF3n"), "cañón");
    }

    #[test]
    fn un_caracter_que_no_cabe_en_la_codificacion_es_un_error() {
        assert!(Charset::Latin1.encode("precio €").is_err());
        assert!(Charset::Windows1252.encode("日本").is_err());
        assert_eq!(Charset::Windows1252.encode("precio €").unwrap(), b"precio \x80");
        assert_eq!(Charset::Utf8.encode("日本").unwrap(), "日本".as_bytes());
    }

    #[test]
    fn auto_usa_utf8_si_el_servidor_lo_anuncia_y_si_no_la_reserva() {
        use NameEncoding::*;
        assert_eq!(Charset::choose(Auto, Latin1, true), Charset::Utf8);
        assert_eq!(Charset::choose(Auto, Latin1, false), Charset::Latin1);
        assert_eq!(Charset::choose(Auto, Utf8, false), Charset::Utf8);
        assert_eq!(Charset::choose(Windows1252, Utf8, true), Charset::Windows1252);
    }

    #[test]
    fn la_contrasena_solo_aparece_en_los_bytes_que_van_al_servidor() {
        let slot = Arc::new(SecretSlot::default());
        let wire = WireEncoding { charset: Charset::Utf8, secret: Arc::clone(&slot) };
        slot.arm(Secret::new("s3creto".into()));
        let line = format!("PASS {PASSWORD_MARK}\r\n");
        assert_eq!(wire.encode(&line).unwrap(), b"PASS s3creto\r\n");
        assert!(wire.encode(&line).is_err(), "el hueco es de un solo uso");
        assert_eq!(wire.encode("USER ana\r\n").unwrap(), b"USER ana\r\n");
        assert!(!format!("{wire:?}").contains("s3creto"));
    }
}
