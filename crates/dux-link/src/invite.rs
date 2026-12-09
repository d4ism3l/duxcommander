//! Invitaciones para emparejar a distancia: un enlace `duxlink://pair?id=…&gw=…&t=…` que un
//! equipo genera y el otro abre. Lleva el id de quien invita, las pasarelas por las que se le
//! alcanza y un secreto de un solo uso. El enlace no da confianza por sí mismo: quien lo abre
//! tiene que confirmar después el mismo código de seis dígitos que quien invita.
//!
//! Un enlace recibido es entrada no confiable y se analiza de forma estricta: cualquier cosa
//! fuera del formato exacto lo invalida entero.

use crate::error::{LinkError, err};
use crate::gateway::{MAX_GATEWAYS, normalize_gateway_url};
use crate::identity::DeviceId;

pub const INVITE_PREFIX: &str = "duxlink://pair?";
pub const MAX_INVITE_BYTES: usize = 2048;
const TOKEN_HEX: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invite {
    pub id: DeviceId,
    /// URL normalizadas de las pasarelas de quien invita.
    pub gateways: Vec<String>,
    /// Secreto de un solo uso (32 dígitos hexadecimales).
    pub token: Option<String>,
}

impl Invite {
    pub fn to_link(&self) -> String {
        let mut link = format!("{INVITE_PREFIX}id={}", self.id);
        for gateway in &self.gateways {
            link.push_str("&gw=");
            link.push_str(&percent_encode(gateway));
        }
        if let Some(token) = &self.token {
            link.push_str("&t=");
            link.push_str(token);
        }
        link
    }

    /// Analiza un enlace. Exige el prefijo exacto, `id` una sola vez y bien formado, como mucho
    /// [`MAX_GATEWAYS`] `gw` (cada una URL `https` válida, sin repetir) y como mucho un `t`.
    /// Parámetros desconocidos, vacíos o repetidos invalidan el enlace.
    pub fn parse(link: &str) -> Result<Invite, LinkError> {
        let bad = err("invalid_invite");
        if link.len() > MAX_INVITE_BYTES || !link.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(bad);
        }
        let query = link.strip_prefix(INVITE_PREFIX).ok_or(bad)?;
        let (mut id, mut gateways, mut token) = (None, Vec::new(), None);
        for pair in query.split('&') {
            let (key, value) = pair.split_once('=').ok_or(bad)?;
            match key {
                "id" if id.is_none() => id = Some(value.parse::<DeviceId>().map_err(|_| bad)?),
                "gw" if gateways.len() < MAX_GATEWAYS => {
                    let decoded = percent_decode(value).ok_or(bad)?;
                    let url = normalize_gateway_url(&decoded).map_err(|_| bad)?;
                    if url != decoded || gateways.contains(&url) {
                        return Err(bad);
                    }
                    gateways.push(url);
                }
                "t" if token.is_none() => {
                    if value.len() != TOKEN_HEX || !value.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
                        return Err(bad);
                    }
                    token = Some(value.to_string());
                }
                _ => return Err(bad),
            }
        }
        Ok(Invite { id: id.ok_or(bad)?, gateways, token })
    }
}

fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Descodifica `%XX` (solo mayúsculas, solo ASCII imprimible) y rechaza lo que no debería ir
/// codificado o sin codificar: así un enlace tiene una única forma válida.
fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let byte = bytes[i];
        if byte == b'%' {
            let hex = bytes.get(i + 1..i + 3)?;
            let digit = |b: u8| match b {
                b'0'..=b'9' => Some(b - b'0'),
                b'A'..=b'F' => Some(b - b'A' + 10),
                _ => None,
            };
            let decoded = digit(hex[0])? << 4 | digit(hex[1])?;
            let plain = decoded.is_ascii_alphanumeric() || matches!(decoded, b'-' | b'.' | b'_' | b'~');
            if !decoded.is_ascii_graphic() || plain {
                return None;
            }
            out.push(decoded as char);
            i += 3;
        } else if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
            i += 1;
        } else {
            return None;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::{FileKeyStore, Identity};

    fn some_id() -> DeviceId {
        let dir = tempfile::tempdir().unwrap();
        Identity::load_or_create(&FileKeyStore::new(dir.path())).unwrap().id()
    }

    #[test]
    fn una_invitacion_se_genera_y_se_analiza_igual() {
        let invite = Invite { id: some_id(), gateways: vec!["https://gw.example.org".into(), "https://gw2.example.org:8443".into()], token: Some("0123456789abcdef".repeat(2)) };
        let link = invite.to_link();
        assert!(link.starts_with("duxlink://pair?id="));
        assert!(link.contains("&gw=https%3A%2F%2Fgw.example.org&gw=https%3A%2F%2Fgw2.example.org%3A8443&t="));
        assert_eq!(Invite::parse(&link).unwrap(), invite);
        let bare = Invite { id: invite.id, gateways: vec![], token: None };
        assert_eq!(Invite::parse(&bare.to_link()).unwrap(), bare);
    }

    #[test]
    fn un_enlace_fuera_del_formato_exacto_se_rechaza() {
        let id = some_id().to_string();
        let gw = "https%3A%2F%2Fgw.example.org";
        let token = "ab".repeat(16);
        let bad = [
            String::new(),
            "duxlink://pair?".to_string(),
            format!("duxlink://pair?gw={gw}"),
            format!("DUXLINK://pair?id={id}"),
            format!("duxlink://pair/?id={id}"),
            format!("duxlink://other?id={id}"),
            format!("https://pair?id={id}"),
            format!(" duxlink://pair?id={id}"),
            format!("duxlink://pair?id={id} "),
            format!("duxlink://pair?id={id}\n"),
            format!("duxlink://pair?id={id}&id={id}"),
            format!("duxlink://pair?id={}", id.to_uppercase()),
            format!("duxlink://pair?id={}", &id[..63]),
            format!("duxlink://pair?id={id}&"),
            format!("duxlink://pair?id={id}&x=1"),
            format!("duxlink://pair?id={id}&gw="),
            format!("duxlink://pair?id={id}&gw=https://gw.example.org"),
            format!("duxlink://pair?id={id}&gw=http%3A%2F%2Fgw.example.org"),
            format!("duxlink://pair?id={id}&gw={gw}%2Fruta"),
            format!("duxlink://pair?id={id}&gw={gw}%2F"),
            format!("duxlink://pair?id={id}&gw=https%3a%2f%2fgw.example.org"),
            format!("duxlink://pair?id={id}&gw=https%3A%2F%2FGW.example.org"),
            format!("duxlink://pair?id={id}&gw=https%3A%2F%2Fgw%2Eexample.org"),
            format!("duxlink://pair?id={id}&gw={gw}&gw={gw}"),
            format!("duxlink://pair?id={id}&gw=https%3A%2F%2Fusuario%40gw.example.org"),
            format!("duxlink://pair?id={id}&t=corto"),
            format!("duxlink://pair?id={id}&t={}", token.to_uppercase()),
            format!("duxlink://pair?id={id}&t={token}&t={token}"),
            format!("duxlink://pair?id={id}#frag"),
            format!("duxlink://pair?id={id}&gw=%"),
            format!("duxlink://pair?id={id}&gw=%0A"),
        ];
        for link in &bad {
            assert_eq!(Invite::parse(link).unwrap_err().code, "invalid_invite", "{link:?}");
        }
        let many = (0..=MAX_GATEWAYS).map(|i| format!("&gw=https%3A%2F%2Fgw{i}.example.org")).collect::<String>();
        assert!(Invite::parse(&format!("duxlink://pair?id={id}{many}")).is_err());
        assert!(Invite::parse(&format!("duxlink://pair?id={id}&t={token}{}", "&x=".repeat(1000))).is_err());
    }
}
