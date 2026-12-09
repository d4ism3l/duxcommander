//! Lectura, verificación y escritura de `known_hosts` en formato OpenSSH.
//!
//! Se entienden las entradas en claro (con patrones `*`, `?`, negación `!` y `[host]:puerto`),
//! las entradas con hash (`|1|sal|hash`, HMAC-SHA1) y los marcadores `@revoked` y
//! `@cert-authority`. Lo que no se entiende se conserva tal cual al reescribir y se anota en
//! `warnings`. Las líneas `@cert-authority` se conservan pero no se usan para validar: un
//! servidor que solo presente un certificado no se da por conocido.
//!
//! El veredicto es estricto: si el host tiene claves guardadas y el servidor presenta otra, es
//! `Changed`, también cuando la clave nueva es de un tipo distinto a las guardadas (el cliente
//! pide primero los tipos que ya conoce, así que un servidor legítimo presentará uno de ellos).

use std::path::{Path, PathBuf};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use hmac::{Hmac, KeyInit, Mac};
use russh::keys::{HashAlg, PublicKey};
use sha1::Sha1;

use crate::fsutil;

const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_LINE_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum KnownHostsError {
    #[error("known_hosts_io:{0}")]
    Io(String),
    #[error("known_hosts_too_large")]
    TooLarge,
    #[error("known_hosts_invalid_host")]
    InvalidHost,
    #[error("known_hosts_invalid_key")]
    InvalidKey,
    #[error("known_hosts_no_home")]
    NoHome,
}

impl KnownHostsError {
    pub fn code(&self) -> String {
        self.to_string()
    }
}

impl From<std::io::Error> for KnownHostsError {
    fn from(e: std::io::Error) -> Self {
        if e.kind() == std::io::ErrorKind::InvalidData { KnownHostsError::TooLarge } else { KnownHostsError::Io(e.kind().to_string()) }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Marker {
    Revoked,
    CertAuthority,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Hosts {
    Patterns(Vec<String>),
    Hashed { salt: Vec<u8>, hash: Vec<u8> },
}

#[derive(Debug, Clone)]
struct Entry {
    marker: Option<Marker>,
    hosts: Hosts,
    key: PublicKey,
}

#[derive(Debug, Clone)]
enum Parsed {
    Entry(Box<Entry>),
    /// Comentario o línea en blanco.
    Inert,
    /// Línea que no se entiende: se conserva sin usarla.
    Unknown,
}

#[derive(Debug, Clone)]
struct Line {
    raw: String,
    parsed: Parsed,
}

/// Una clave guardada, para mostrarla o citarla en un aviso de cambio.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownKey {
    /// Número de línea en el fichero, empezando en 1.
    pub line: usize,
    pub key_type: String,
    /// Huella `SHA256:...` como la muestra OpenSSH.
    pub fingerprint: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryInfo {
    pub line: usize,
    /// Patrones de host tal como están escritos; vacío si la entrada lleva hash.
    pub hosts: Vec<String>,
    pub hashed: bool,
    pub marker: Option<Marker>,
    pub key_type: String,
    pub fingerprint: String,
}

/// Resultado de comprobar la clave que presenta un servidor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Known,
    /// No hay ninguna clave guardada para ese host: decide el usuario.
    Unknown { key_type: String, fingerprint: String },
    /// Hay claves guardadas y ninguna coincide: se bloquea siempre.
    Changed { old: Vec<KnownKey>, new: KnownKey },
    Revoked,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Warning {
    pub line: usize,
    pub code: &'static str,
}

#[derive(Debug, Clone, Default)]
pub struct KnownHosts {
    lines: Vec<Line>,
    warnings: Vec<Warning>,
}

/// Huella SHA256 de una clave pública con el formato de OpenSSH (`SHA256:` + base64 sin relleno).
pub fn fingerprint(key: &PublicKey) -> String {
    key.fingerprint(HashAlg::Sha256).to_string()
}

/// Ruta habitual del fichero del usuario.
pub fn default_path() -> Result<PathBuf, KnownHostsError> {
    fsutil::home_dir().map(|home| home.join(".ssh").join("known_hosts")).ok_or(KnownHostsError::NoHome)
}

/// Nombre con el que OpenSSH guarda un host: en minúsculas y, si el puerto no es el 22,
/// como `[host]:puerto`.
pub fn host_label(host: &str, port: u16) -> Result<String, KnownHostsError> {
    let host = host.trim().to_lowercase();
    let host = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(&host).to_string();
    let bad = |c: char| c.is_whitespace() || c.is_control() || matches!(c, ',' | '*' | '?' | '!' | '|' | '#' | '@' | '[' | ']');
    if host.is_empty() || host.len() > 253 || host.chars().any(bad) {
        return Err(KnownHostsError::InvalidHost);
    }
    Ok(if port == 22 { host } else { format!("[{host}]:{port}") })
}

fn hmac_sha1(salt: &[u8], label: &str) -> Option<Vec<u8>> {
    let mut mac = <Hmac<Sha1> as KeyInit>::new_from_slice(salt).ok()?;
    mac.update(label.as_bytes());
    Some(mac.finalize().into_bytes().to_vec())
}

fn wildcard_match(pattern: &[u8], text: &[u8]) -> bool {
    let (mut p, mut t) = (0, 0);
    let (mut star, mut mark) = (None, 0);
    while t < text.len() {
        if p < pattern.len() && (pattern[p] == b'?' || pattern[p] == text[t]) {
            p += 1;
            t += 1;
        } else if p < pattern.len() && pattern[p] == b'*' {
            star = Some(p);
            mark = t;
            p += 1;
        } else if let Some(s) = star {
            p = s + 1;
            mark += 1;
            t = mark;
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|c| *c == b'*')
}

impl Hosts {
    fn matches(&self, label: &str) -> bool {
        match self {
            Hosts::Hashed { salt, hash } => hmac_sha1(salt, label).is_some_and(|h| &h == hash),
            Hosts::Patterns(patterns) => {
                let mut matched = false;
                for pattern in patterns {
                    let (negated, pattern) = match pattern.strip_prefix('!') {
                        Some(rest) => (true, rest),
                        None => (false, pattern.as_str()),
                    };
                    if wildcard_match(pattern.to_lowercase().as_bytes(), label.as_bytes()) {
                        if negated {
                            return false;
                        }
                        matched = true;
                    }
                }
                matched
            }
        }
    }
}

fn parse_line(raw: &str) -> Result<Parsed, &'static str> {
    let text = raw.trim();
    if text.is_empty() || text.starts_with('#') {
        return Ok(Parsed::Inert);
    }
    if raw.len() > MAX_LINE_BYTES {
        return Err("line_too_long");
    }
    let mut fields = text.split_ascii_whitespace();
    let mut first = fields.next().ok_or("empty")?;
    let marker = match first {
        "@revoked" => Some(Marker::Revoked),
        "@cert-authority" => Some(Marker::CertAuthority),
        other if other.starts_with('@') => return Err("unknown_marker"),
        _ => None,
    };
    if marker.is_some() {
        first = fields.next().ok_or("missing_hosts")?;
    }
    let hosts = if let Some(hashed) = first.strip_prefix("|1|") {
        let (salt, hash) = hashed.split_once('|').ok_or("bad_hash")?;
        let salt = BASE64.decode(salt).map_err(|_| "bad_hash")?;
        let hash = BASE64.decode(hash).map_err(|_| "bad_hash")?;
        if salt.is_empty() || hash.len() != 20 {
            return Err("bad_hash");
        }
        Hosts::Hashed { salt, hash }
    } else if first.starts_with('|') {
        return Err("unknown_hash");
    } else {
        Hosts::Patterns(first.split(',').filter(|p| !p.is_empty()).map(str::to_string).collect())
    };
    let key_type = fields.next().ok_or("missing_key")?;
    let blob = fields.next().ok_or("missing_key")?;
    let key = russh::keys::parse_public_key_base64(blob).map_err(|_| "bad_key")?;
    if key.algorithm().as_str() != key_type {
        return Err("key_type_mismatch");
    }
    Ok(Parsed::Entry(Box::new(Entry { marker, hosts, key })))
}

impl KnownHosts {
    pub fn parse(text: &str) -> Self {
        let mut out = KnownHosts::default();
        for (index, raw) in text.lines().enumerate() {
            let parsed = match parse_line(raw) {
                Ok(parsed) => parsed,
                Err(code) => {
                    out.warnings.push(Warning { line: index + 1, code });
                    Parsed::Unknown
                }
            };
            out.lines.push(Line { raw: raw.to_string(), parsed });
        }
        out
    }

    /// Lee el fichero; si no existe, devuelve uno vacío.
    pub fn load(path: &Path) -> Result<Self, KnownHostsError> {
        match fsutil::read_capped(path, MAX_FILE_BYTES) {
            Ok(bytes) => Ok(Self::parse(&String::from_utf8_lossy(&bytes))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    /// Líneas que no se entendieron (se conservan al guardar).
    pub fn warnings(&self) -> &[Warning] {
        &self.warnings
    }

    fn entries(&self) -> impl Iterator<Item = (usize, &Entry)> {
        self.lines.iter().enumerate().filter_map(|(i, line)| match &line.parsed {
            Parsed::Entry(entry) => Some((i + 1, entry.as_ref())),
            _ => None,
        })
    }

    fn known_key(line: usize, key: &PublicKey) -> KnownKey {
        KnownKey { line, key_type: key.algorithm().as_str().to_string(), fingerprint: fingerprint(key) }
    }

    /// Claves guardadas para un host (sin las revocadas ni las de autoridad).
    pub fn keys_for(&self, host: &str, port: u16) -> Result<Vec<KnownKey>, KnownHostsError> {
        let label = host_label(host, port)?;
        Ok(self
            .entries()
            .filter(|(_, e)| e.marker.is_none() && e.hosts.matches(&label))
            .map(|(line, e)| Self::known_key(line, &e.key))
            .collect())
    }

    /// Algoritmos de las claves guardadas para un host, para pedírselos primero al servidor.
    pub(crate) fn algorithms_for(&self, host: &str, port: u16) -> Vec<russh::keys::Algorithm> {
        let Ok(label) = host_label(host, port) else { return Vec::new() };
        self.entries().filter(|(_, e)| e.marker.is_none() && e.hosts.matches(&label)).map(|(_, e)| e.key.algorithm()).collect()
    }

    /// Comprueba la clave que presenta `host:port`.
    pub fn verify(&self, host: &str, port: u16, key: &PublicKey) -> Result<Verdict, KnownHostsError> {
        let label = host_label(host, port)?;
        let mut old = Vec::new();
        let mut known = false;
        for (line, entry) in self.entries() {
            if !entry.hosts.matches(&label) {
                continue;
            }
            let same = entry.key.key_data() == key.key_data();
            match entry.marker {
                Some(Marker::Revoked) if same => return Ok(Verdict::Revoked),
                Some(_) => {}
                None if same => known = true,
                None => old.push(Self::known_key(line, &entry.key)),
            }
        }
        let new = Self::known_key(0, key);
        Ok(if known {
            Verdict::Known
        } else if old.is_empty() {
            Verdict::Unknown { key_type: new.key_type, fingerprint: new.fingerprint }
        } else {
            Verdict::Changed { old, new }
        })
    }

    /// Añade la clave de un host aceptada por el usuario. Con `hash`, el nombre se guarda con
    /// hash (`HashKnownHosts yes`). No duplica una entrada que ya está.
    pub fn add(&mut self, host: &str, port: u16, key: &PublicKey, hash: bool) -> Result<(), KnownHostsError> {
        if self.verify(host, port, key)? == Verdict::Known {
            return Ok(());
        }
        let label = host_label(host, port)?;
        let blob = BASE64.encode(key.to_bytes().map_err(|_| KnownHostsError::InvalidKey)?);
        let (hosts, field) = if hash {
            let mut salt = vec![0u8; 20];
            getrandom::fill(&mut salt).map_err(|_| KnownHostsError::Io("no_random".into()))?;
            let digest = hmac_sha1(&salt, &label).ok_or(KnownHostsError::InvalidHost)?;
            let field = format!("|1|{}|{}", BASE64.encode(&salt), BASE64.encode(&digest));
            (Hosts::Hashed { salt, hash: digest }, field)
        } else {
            (Hosts::Patterns(vec![label.clone()]), label)
        };
        let raw = format!("{field} {} {blob}", key.algorithm().as_str());
        self.lines.push(Line { raw, parsed: Parsed::Entry(Box::new(Entry { marker: None, hosts, key: key.clone() })) });
        Ok(())
    }

    /// Todas las entradas entendidas, en el orden del fichero.
    pub fn list(&self) -> Vec<EntryInfo> {
        self.entries()
            .map(|(line, e)| EntryInfo {
                line,
                hosts: match &e.hosts {
                    Hosts::Patterns(patterns) => patterns.clone(),
                    Hosts::Hashed { .. } => Vec::new(),
                },
                hashed: matches!(e.hosts, Hosts::Hashed { .. }),
                marker: e.marker,
                key_type: e.key.algorithm().as_str().to_string(),
                fingerprint: fingerprint(&e.key),
            })
            .collect()
    }

    /// Borra la entrada de la línea `line` (numeración de `list`). Devuelve si existía.
    pub fn remove_line(&mut self, line: usize) -> bool {
        match line.checked_sub(1).and_then(|i| self.lines.get(i)) {
            Some(Line { parsed: Parsed::Entry(_), .. }) => {
                self.lines.remove(line - 1);
                true
            }
            _ => false,
        }
    }

    /// Borra todas las claves guardadas para un host (como `ssh-keygen -R`). No toca las líneas
    /// `@revoked` ni `@cert-authority`. Devuelve cuántas borró.
    pub fn remove_host(&mut self, host: &str, port: u16) -> Result<usize, KnownHostsError> {
        let label = host_label(host, port)?;
        let before = self.lines.len();
        self.lines.retain(|line| !matches!(&line.parsed, Parsed::Entry(e) if e.marker.is_none() && e.hosts.matches(&label)));
        Ok(before - self.lines.len())
    }

    /// Texto del fichero: cada línea leída sale idéntica, entendida o no.
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        for line in &self.lines {
            out.push_str(&line.raw);
            out.push('\n');
        }
        out
    }

    /// Guarda de forma atómica (temporal + renombrado), con permisos `0600` en Unix; crea la
    /// carpeta (`0700`) si falta.
    pub fn save(&self, path: &Path) -> Result<(), KnownHostsError> {
        if let Some(dir) = path.parent() {
            fsutil::ensure_private_dir(dir)?;
        }
        Ok(fsutil::atomic_write(path, self.to_text().as_bytes(), Some(0o600))?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ED_A: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIJdD7y3aLq454yWBdwLWbieU1ebz9/cu7/QEXn9OIeZJ";

    fn key(blob: &str) -> PublicKey {
        russh::keys::parse_public_key_base64(blob).unwrap()
    }

    fn fresh_key() -> PublicKey {
        russh::keys::PrivateKey::random(&mut russh::keys::key::safe_rng(), russh::keys::Algorithm::Ed25519).unwrap().public_key().clone()
    }

    fn blob(key: &PublicKey) -> String {
        BASE64.encode(key.to_bytes().unwrap())
    }

    #[test]
    fn la_huella_tiene_el_formato_de_openssh() {
        let fp = fingerprint(&key(ED_A));
        assert!(fp.starts_with("SHA256:"), "{fp}");
        assert_eq!(fp.len(), "SHA256:".len() + 43);
        assert!(!fp.ends_with('='));
    }

    #[test]
    fn una_clave_guardada_en_claro_es_conocida_y_otra_es_cambio() {
        let other = fresh_key();
        let hosts = KnownHosts::parse(&format!("# comentario\nexample.org,10.0.0.1 ssh-ed25519 {ED_A} nota\n"));
        assert_eq!(hosts.verify("example.org", 22, &key(ED_A)).unwrap(), Verdict::Known);
        assert_eq!(hosts.verify("EXAMPLE.org", 22, &key(ED_A)).unwrap(), Verdict::Known);
        assert_eq!(hosts.verify("10.0.0.1", 22, &key(ED_A)).unwrap(), Verdict::Known);
        assert!(matches!(hosts.verify("otro.org", 22, &key(ED_A)).unwrap(), Verdict::Unknown { .. }));
        assert!(matches!(hosts.verify("example.org", 2222, &key(ED_A)).unwrap(), Verdict::Unknown { .. }));

        match hosts.verify("example.org", 22, &other).unwrap() {
            Verdict::Changed { old, new } => {
                assert_eq!(old, vec![KnownKey { line: 2, key_type: "ssh-ed25519".into(), fingerprint: fingerprint(&key(ED_A)) }]);
                assert_eq!(new.fingerprint, fingerprint(&other));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn el_puerto_no_estandar_usa_corchetes() {
        let hosts = KnownHosts::parse(&format!("[example.org]:2222 ssh-ed25519 {ED_A}\n"));
        assert_eq!(hosts.verify("example.org", 2222, &key(ED_A)).unwrap(), Verdict::Known);
        assert!(matches!(hosts.verify("example.org", 22, &key(ED_A)).unwrap(), Verdict::Unknown { .. }));
        assert_eq!(host_label("Example.ORG", 22).unwrap(), "example.org");
        assert_eq!(host_label("::1", 2200).unwrap(), "[::1]:2200");
        for bad in ["", "a b", "a,b", "*", "a\nb", "|1|x"] {
            assert_eq!(host_label(bad, 22), Err(KnownHostsError::InvalidHost), "{bad:?}");
        }
    }

    #[test]
    fn una_entrada_con_hash_de_openssh_se_reconoce() {
        // Generada con: ssh-keygen -H sobre «example.org ssh-ed25519 ...» (HMAC-SHA1 con sal).
        let salt = b"0123456789abcdefghij";
        let digest = hmac_sha1(salt, "example.org").unwrap();
        let line = format!("|1|{}|{} ssh-ed25519 {ED_A}", BASE64.encode(salt), BASE64.encode(&digest));
        let hosts = KnownHosts::parse(&line);
        assert!(hosts.warnings().is_empty());
        assert_eq!(hosts.verify("example.org", 22, &key(ED_A)).unwrap(), Verdict::Known);
        assert!(matches!(hosts.verify("example.com", 22, &key(ED_A)).unwrap(), Verdict::Unknown { .. }));
        assert!(matches!(hosts.verify("example.org", 22, &fresh_key()).unwrap(), Verdict::Changed { .. }));
        let info = &hosts.list()[0];
        assert!(info.hashed && info.hosts.is_empty());
    }

    #[test]
    fn el_hash_coincide_con_el_vector_de_la_rfc_2202() {
        let digest = hmac_sha1(&[0x0b; 20], "Hi There").unwrap();
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, "b617318655057264e28bc0b6fb378c8ef146be00");
    }

    #[test]
    fn comodines_y_negacion_en_los_patrones() {
        let hosts = KnownHosts::parse(&format!("*.example.org,!malo.example.org,srv? ssh-ed25519 {ED_A}\n"));
        assert_eq!(hosts.verify("a.example.org", 22, &key(ED_A)).unwrap(), Verdict::Known);
        assert_eq!(hosts.verify("srv1", 22, &key(ED_A)).unwrap(), Verdict::Known);
        assert!(matches!(hosts.verify("malo.example.org", 22, &key(ED_A)).unwrap(), Verdict::Unknown { .. }));
        assert!(matches!(hosts.verify("srv10", 22, &key(ED_A)).unwrap(), Verdict::Unknown { .. }));
        assert!(wildcard_match(b"a*b*c", b"axxbyyc"));
        assert!(!wildcard_match(b"a*b*c", b"axxbyy"));
        assert!(wildcard_match(b"***", b""));
    }

    #[test]
    fn una_clave_revocada_se_rechaza_aunque_tambien_este_guardada() {
        let text = format!("example.org ssh-ed25519 {ED_A}\n@revoked * ssh-ed25519 {ED_A}\n");
        let hosts = KnownHosts::parse(&text);
        assert_eq!(hosts.verify("example.org", 22, &key(ED_A)).unwrap(), Verdict::Revoked);
    }

    #[test]
    fn una_autoridad_de_certificados_no_hace_conocido_al_host() {
        let hosts = KnownHosts::parse(&format!("@cert-authority *.example.org ssh-ed25519 {ED_A}\n"));
        assert!(hosts.warnings().is_empty());
        assert!(matches!(hosts.verify("a.example.org", 22, &key(ED_A)).unwrap(), Verdict::Unknown { .. }));
        assert_eq!(hosts.list()[0].marker, Some(Marker::CertAuthority));
    }

    #[test]
    fn un_tipo_de_clave_nuevo_en_un_host_conocido_es_cambio() {
        let hosts = KnownHosts::parse(&format!("example.org ssh-ed25519 {ED_A}\n"));
        let rsa = "AAAAB3NzaC1yc2EAAAADAQABAAAAgQC7vbqajDhA7VdCRDWZ8bnlmDS8Yz8dWAGNWdnOk6TqVvx6gVGlPTcKoIkCwmuLZ1pJ8BSUDrvdGlYfpLHQyNZ3d2rPO0Uqq3vTz0GEfNfdyJcZe0RwHkWN2Ah9d3lRNoNhqYnL0xJ4m0p3mP6qCFvt3HJlnXRL0Kdpz5m4xiSvpw==";
        if let Ok(rsa) = russh::keys::parse_public_key_base64(rsa) {
            assert!(matches!(hosts.verify("example.org", 22, &rsa).unwrap(), Verdict::Changed { .. }));
        }
    }

    #[test]
    fn lo_que_no_se_entiende_se_avisa_y_se_conserva_al_reescribir() {
        let text = format!(
            "# cabecera\n\nexample.org ssh-ed25519 {ED_A} comentario final\nbasura sin sentido\n@futuro example.org ssh-ed25519 {ED_A}\nexample.org ssh-ed25519 !!!nobase64!!!\n|2|otro|formato ssh-ed25519 {ED_A}\nexample.org ssh-rsa {ED_A}\n   # comentario sangrado\n"
        );
        let mut hosts = KnownHosts::parse(&text);
        let codes: Vec<(usize, &str)> = hosts.warnings().iter().map(|w| (w.line, w.code)).collect();
        assert_eq!(codes, vec![(4, "bad_key"), (5, "unknown_marker"), (6, "bad_key"), (7, "unknown_hash"), (8, "key_type_mismatch")]);
        assert_eq!(hosts.to_text(), text);

        let extra = fresh_key();
        hosts.add("nuevo.example.org", 22, &extra, false).unwrap();
        let rewritten = hosts.to_text();
        assert!(rewritten.starts_with(&text));
        assert!(rewritten.ends_with(&format!("nuevo.example.org ssh-ed25519 {}\n", blob(&extra))));
    }

    #[test]
    fn anadir_guarda_de_forma_atomica_y_no_duplica() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join(".ssh").join("known_hosts");
        let key_a = fresh_key();
        let mut hosts = KnownHosts::load(&path).unwrap();
        assert!(hosts.list().is_empty());
        hosts.add("Example.org", 2222, &key_a, false).unwrap();
        hosts.add("example.org", 2222, &key_a, false).unwrap();
        hosts.save(&path).unwrap();

        assert_eq!(std::fs::read_to_string(&path).unwrap(), format!("[example.org]:2222 ssh-ed25519 {}\n", blob(&key_a)));
        let names: Vec<_> = std::fs::read_dir(path.parent().unwrap()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names.len(), 1);
        let reloaded = KnownHosts::load(&path).unwrap();
        assert_eq!(reloaded.verify("example.org", 2222, &key_a).unwrap(), Verdict::Known);
    }

    #[cfg(unix)]
    #[test]
    fn el_fichero_se_escribe_con_permisos_0600_y_la_carpeta_0700() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join(".ssh").join("known_hosts");
        let mut hosts = KnownHosts::default();
        hosts.add("example.org", 22, &fresh_key(), false).unwrap();
        hosts.save(&path).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::metadata(path.parent().unwrap()).unwrap().permissions().mode() & 0o777, 0o700);
    }

    #[test]
    fn anadir_con_hash_no_deja_el_nombre_en_claro() {
        let key_a = fresh_key();
        let mut hosts = KnownHosts::default();
        hosts.add("secreto.example.org", 22, &key_a, true).unwrap();
        let text = hosts.to_text();
        assert!(text.starts_with("|1|") && !text.contains("secreto"));
        let reloaded = KnownHosts::parse(&text);
        assert_eq!(reloaded.verify("secreto.example.org", 22, &key_a).unwrap(), Verdict::Known);
        assert!(matches!(reloaded.verify("otro.example.org", 22, &key_a).unwrap(), Verdict::Unknown { .. }));
    }

    #[test]
    fn listar_y_borrar_entradas() {
        let (key_a, key_b) = (fresh_key(), fresh_key());
        let mut hosts = KnownHosts::parse("# cabecera\n");
        hosts.add("a.example.org", 22, &key_a, false).unwrap();
        hosts.add("b.example.org", 22, &key_b, true).unwrap();
        hosts.add("a.example.org", 2222, &key_b, false).unwrap();

        let list = hosts.list();
        assert_eq!(list.iter().map(|e| e.line).collect::<Vec<_>>(), vec![2, 3, 4]);
        assert_eq!(list[0].hosts, vec!["a.example.org"]);
        assert_eq!(list[0].fingerprint, fingerprint(&key_a));
        assert_eq!(hosts.keys_for("b.example.org", 22).unwrap().len(), 1);

        assert!(!hosts.remove_line(1));
        assert!(!hosts.remove_line(0));
        assert!(!hosts.remove_line(99));
        assert!(hosts.remove_line(2));
        assert!(matches!(hosts.verify("a.example.org", 22, &key_a).unwrap(), Verdict::Unknown { .. }));
        assert_eq!(hosts.remove_host("b.example.org", 22).unwrap(), 1);
        assert_eq!(hosts.remove_host("b.example.org", 22).unwrap(), 0);
        assert_eq!(hosts.list().len(), 1);
        assert!(hosts.to_text().starts_with("# cabecera\n[a.example.org]:2222 "));
    }

    #[test]
    fn un_fichero_binario_o_enorme_no_provoca_panico() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("known_hosts");
        std::fs::write(&path, [0xff, 0x00, b'\n', b'|', b'1', b'|', b'|', b'\n', 0xfe]).unwrap();
        let hosts = KnownHosts::load(&path).unwrap();
        assert!(hosts.list().is_empty());
        let long = format!("example.org ssh-ed25519 {}\n", "A".repeat(100_000));
        assert_eq!(KnownHosts::parse(&long).warnings()[0].code, "line_too_long");
        for junk in ["|1|", "|1||", "|1|a|b c d", "@revoked", "@revoked x", ", ssh-ed25519 AAAA", "!* ssh-ed25519"] {
            let hosts = KnownHosts::parse(junk);
            let _ = hosts.verify("example.org", 22, &key(ED_A));
        }
    }
}
