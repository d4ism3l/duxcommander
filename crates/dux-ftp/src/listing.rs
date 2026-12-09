//! Analizadores de listados: MLSD/MLST (RFC 3659) y LIST en los formatos Unix y MS-DOS/IIS.
//! Todo lo que llega aquí lo escribe el servidor y no es de fiar: una línea rara se descarta o
//! se degrada (sin fecha, sin tamaño), nunca provoca un pánico.

use std::ffi::OsString;

use dux_core::{Entry, EntryKind};

use crate::time::{civil_parts, parse_timeval, utc_ms};

const DAY_MS: i64 = 86_400_000;

/// Una entrada de un listado con lo que FTP sabe además de `Entry`.
#[derive(Debug, Clone)]
pub(crate) struct Listed {
    pub(crate) entry: Entry,
    /// Destino de un enlace simbólico, si el servidor lo dice.
    pub(crate) link_target: Option<String>,
}

/// Lo que describe una línea MLSx: una entrada, o el propio directorio o su padre.
#[derive(Debug, Clone)]
pub(crate) enum Mlsx {
    Entry(Listed),
    Current(Listed),
    Parent,
}

fn listed(name: &str, kind: EntryKind, size: u64, modified_ms: Option<i64>, readonly: bool, link_target: Option<String>) -> Listed {
    let entry = Entry {
        name: OsString::from(name),
        display: name.to_owned(),
        kind,
        links_to_dir: false,
        hidden: name.starts_with('.'),
        readonly,
        size: if kind == EntryKind::File { size } else { 0 },
        modified_ms,
    };
    Listed { entry, link_target }
}

/// Entrada de un directorio del que solo se sabe que existe (la raíz, o lo que diga MLST).
pub(crate) fn directory(name: &str) -> Listed {
    listed(name, EntryKind::Dir, 0, None, false, None)
}

/// Último componente de un nombre del servidor (algunos devuelven rutas completas). `None` si
/// no queda un nombre utilizable; así un `../../x` malicioso no sale nunca del directorio.
fn base_name(name: &str) -> Option<&str> {
    let base = name.trim_end_matches('/').rsplit('/').next()?;
    (!base.is_empty() && base != "." && base != ".." && !base.contains('\0')).then_some(base)
}

/// Analiza una línea de MLSD o la línea de datos de MLST: `hecho=valor;hecho=valor; nombre`.
pub(crate) fn parse_mlsx(line: &str) -> Option<Mlsx> {
    let (facts, name) = line.split_once(' ')?;
    let mut kind = EntryKind::Other;
    let mut special = None;
    let mut size = 0u64;
    let mut modified_ms = None;
    let mut readonly = false;
    let mut link_target = None;
    for fact in facts.split(';').filter(|f| !f.is_empty()) {
        let (key, value) = fact.split_once('=')?;
        match key.to_ascii_lowercase().as_str() {
            "type" => {
                let lower = value.to_ascii_lowercase();
                match lower.as_str() {
                    "file" => kind = EntryKind::File,
                    "dir" => kind = EntryKind::Dir,
                    "cdir" => {
                        kind = EntryKind::Dir;
                        special = Some(false);
                    }
                    "pdir" => special = Some(true),
                    _ if lower.starts_with("os.unix=slink") || lower.starts_with("os.unix=symlink") => {
                        kind = EntryKind::Symlink;
                        link_target = value.split_once(':').map(|(_, target)| target.to_owned()).filter(|t| !t.is_empty());
                    }
                    _ => kind = EntryKind::Other,
                }
            }
            "size" => size = value.parse().unwrap_or(0),
            "modify" => modified_ms = parse_timeval(value),
            "perm" if !value.to_ascii_lowercase().contains('w') => readonly = true,
            "unix.mode" => {
                if let Ok(mode) = u32::from_str_radix(value, 8) {
                    readonly = mode & 0o222 == 0;
                }
            }
            _ => {}
        }
    }
    match special {
        Some(true) => Some(Mlsx::Parent),
        Some(false) => Some(Mlsx::Current(listed(".", EntryKind::Dir, 0, modified_ms, false, None))),
        None => {
            let name = base_name(name)?;
            let readonly = readonly && kind == EntryKind::File;
            Some(Mlsx::Entry(listed(name, kind, size, modified_ms, readonly, link_target)))
        }
    }
}

/// Trozos de una línea separados por blancos, con la posición de cada uno.
fn tokens(line: &str) -> Vec<(usize, &str)> {
    let mut out = Vec::new();
    let mut start = None;
    for (i, c) in line.char_indices() {
        match (c == ' ' || c == '\t', start) {
            (true, Some(s)) => {
                out.push((s, &line[s..i]));
                start = None;
            }
            (false, None) => start = Some(i),
            _ => {}
        }
    }
    if let Some(s) = start {
        out.push((s, &line[s..]));
    }
    out
}

const MONTHS: [&[&str]; 12] = [
    &["jan", "january", "ene", "enero", "janv", "gen", "jän", "jaen", "janeiro"],
    &["feb", "february", "febrero", "fev", "fév", "févr", "febr", "fevereiro"],
    &["mar", "march", "marzo", "mars", "mär", "mrz", "mrt", "março"],
    &["apr", "april", "abr", "abril", "avr", "avril"],
    &["may", "mayo", "mai", "mag", "mei", "maj", "maio"],
    &["jun", "june", "junio", "juin", "giu", "juni", "junho"],
    &["jul", "july", "julio", "juil", "lug", "juli", "julho"],
    &["aug", "august", "ago", "agosto", "août", "aout", "aoû", "aou"],
    &["sep", "sept", "september", "septiembre", "set", "setembro"],
    &["oct", "october", "octubre", "okt", "out", "ott", "outubro"],
    &["nov", "november", "noviembre", "novembro"],
    &["dec", "december", "dic", "diciembre", "dez", "déc", "des", "dezembro"],
];

/// Mes (1-12) de una abreviatura en inglés o en los idiomas europeos más comunes, o de la
/// forma numérica `10月`. `None` si no se reconoce.
fn month_of(token: &str) -> Option<u32> {
    let lower = token.trim_end_matches('.').to_lowercase();
    if let Some(number) = lower.strip_suffix('月') {
        return number.parse::<u32>().ok().filter(|m| (1..=12).contains(m));
    }
    MONTHS.iter().position(|names| names.contains(&lower.as_str())).map(|i| i as u32 + 1)
}

fn day_of(token: &str) -> Option<u32> {
    let digits = token.trim_end_matches(['.', '日']);
    if digits.is_empty() || digits.len() > 2 {
        return None;
    }
    digits.parse::<u32>().ok().filter(|d| (1..=31).contains(d))
}

enum Clock {
    Year(i64),
    Time(u32, u32, u32),
}

fn time_of(token: &str) -> Option<(u32, u32, u32)> {
    let mut parts = token.split(':');
    let hour = parts.next()?;
    let minute = parts.next()?;
    let second = parts.next().unwrap_or("0");
    if parts.next().is_some() || hour.is_empty() || hour.len() > 2 || minute.len() != 2 || second.len() > 2 {
        return None;
    }
    let (hour, minute, second) = (hour.parse::<u32>().ok()?, minute.parse::<u32>().ok()?, second.parse::<u32>().ok()?);
    (hour < 24 && minute < 60 && second < 61).then_some((hour, minute, second))
}

fn clock_of(token: &str) -> Option<Clock> {
    if let Some((h, m, s)) = time_of(token) {
        return Some(Clock::Time(h, m, s));
    }
    let digits = token.trim_end_matches('年');
    if digits.len() == 4 && digits.bytes().all(|b| b.is_ascii_digit()) {
        return digits.parse::<i64>().ok().filter(|y| (1601..=9999).contains(y)).map(Clock::Year);
    }
    None
}

/// Fecha de una línea con mes, día y año u hora. Con hora no hay año: es el actual, o el
/// anterior si con el actual la fecha quedara en el futuro (así lo escribe `ls`).
fn resolve_date(month: u32, day: u32, clock: Clock, now_ms: i64) -> Option<i64> {
    match clock {
        Clock::Year(year) => utc_ms(year, month, day, 0, 0, 0),
        Clock::Time(h, m, s) => {
            let this_year = civil_parts(now_ms).0;
            let current = utc_ms(this_year, month, day, h, m, s);
            match current {
                Some(ms) if ms <= now_ms + DAY_MS => Some(ms),
                _ => utc_ms(this_year - 1, month, day, h, m, s).or(current),
            }
        }
    }
}

fn iso_date_of(token: &str) -> Option<(i64, u32, u32)> {
    let mut parts = token.split('-');
    let (year, month, day) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() || year.len() != 4 || month.len() != 2 || day.len() != 2 {
        return None;
    }
    Some((year.parse().ok()?, month.parse().ok()?, day.parse().ok()?))
}

/// Busca la fecha a partir del trozo `i`. Devuelve los trozos que ocupa y la fecha.
fn date_at(toks: &[(usize, &str)], i: usize, now_ms: i64) -> Option<(usize, Option<i64>)> {
    let at = |k: usize| toks.get(k).map(|t| t.1);
    if let (Some(a), Some(b), Some(c)) = (at(i), at(i + 1), at(i + 2))
        && let Some(clock) = clock_of(c)
    {
        if let (Some(month), Some(day)) = (month_of(a), day_of(b)) {
            return Some((3, resolve_date(month, day, clock, now_ms)));
        }
        if let (Some(day), Some(month)) = (day_of(a), month_of(b)) {
            return Some((3, resolve_date(month, day, clock, now_ms)));
        }
    }
    if let (Some(a), Some(b)) = (at(i), at(i + 1))
        && let (Some((year, month, day)), Some((h, m, s))) = (iso_date_of(a), time_of(b))
    {
        return Some((2, utc_ms(year, month, day, h, m, s)));
    }
    None
}

fn is_number(token: &str) -> bool {
    !token.is_empty() && token.bytes().all(|b| b.is_ascii_digit())
}

fn unix_permissions(token: &str) -> Option<(char, &[u8])> {
    let bytes = token.as_bytes();
    let kind = *bytes.first()? as char;
    let bits = bytes.get(1..10)?;
    (matches!(kind, '-' | 'd' | 'l' | 'b' | 'c' | 'p' | 's') && bits.iter().all(|b| b"rwxsStTlL-".contains(b))).then_some((kind, bits))
}

/// Línea al estilo de `ls -l`. Localiza la fecha en vez de contar columnas, porque el grupo
/// puede faltar o llevar espacios; el nombre es todo lo que sigue a la fecha tras un espacio.
fn parse_unix(line: &str, now_ms: i64) -> Option<Listed> {
    let toks = tokens(line);
    let (kind_char, bits) = unix_permissions(toks.first()?.1)?;
    let mut found = None;
    for i in 3..toks.len().min(10) {
        if is_number(toks[i - 1].1)
            && let Some((used, date)) = date_at(&toks, i, now_ms)
        {
            found = Some((i, used, date));
            break;
        }
    }
    let (size_at, name_at, modified_ms) = match found {
        Some((i, used, date)) => (i - 1, i + used, date),
        None if toks.len() >= 9 && is_number(toks[4].1) => (4, 8, None),
        None if toks.len() >= 8 && is_number(toks[3].1) => (3, 7, None),
        None => return None,
    };
    let (last_start, last) = *toks.get(name_at - 1)?;
    let raw_name = line.get(last_start + last.len() + 1..).filter(|n| !n.is_empty())?;
    let kind = match kind_char {
        '-' => EntryKind::File,
        'd' => EntryKind::Dir,
        'l' => EntryKind::Symlink,
        _ => EntryKind::Other,
    };
    let (name, link_target) = match raw_name.split_once(" -> ") {
        Some((name, target)) if kind == EntryKind::Symlink => (name, Some(target.to_owned())),
        _ => (raw_name, None),
    };
    let readonly = kind == EntryKind::File && bits[1] != b'w' && bits[4] != b'w' && bits[7] != b'w';
    let size = toks[size_at].1.parse().unwrap_or(0);
    Some(listed(base_name(name)?, kind, size, modified_ms, readonly, link_target))
}

fn dos_date_of(token: &str) -> Option<(i64, u32, u32)> {
    let mut parts = token.split(['-', '/']);
    let (month, day, year) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() || month.len() != 2 || day.len() != 2 || !(year.len() == 2 || year.len() == 4) {
        return None;
    }
    let (month, day, mut year) = (month.parse::<u32>().ok()?, day.parse::<u32>().ok()?, year.parse::<i64>().ok()?);
    if year < 100 {
        year += if year >= 70 { 1900 } else { 2000 };
    }
    Some((year, month, day))
}

fn dos_time_of(token: &str) -> Option<(u32, u32, bool)> {
    let upper = token.to_ascii_uppercase();
    let (clock, half) = match (upper.strip_suffix("AM"), upper.strip_suffix("PM")) {
        (Some(clock), _) => (clock, Some(false)),
        (_, Some(clock)) => (clock, Some(true)),
        _ => (upper.as_str(), None),
    };
    let (hour, minute, _) = time_of(clock)?;
    match half {
        None => Some((hour, minute, false)),
        Some(_) if hour == 0 || hour > 12 => None,
        Some(pm) => Some((hour % 12 + if pm { 12 } else { 0 }, minute, true)),
    }
}

/// Línea al estilo de `dir` de MS-DOS, la que da IIS: `MM-DD-YY  HH:MMAM  <DIR>|tamaño  nombre`.
fn parse_dos(line: &str) -> Option<Listed> {
    let toks = tokens(line);
    let (year, month, day) = dos_date_of(toks.first()?.1)?;
    let (mut hour, minute, has_half) = dos_time_of(toks.get(1)?.1)?;
    let mut next = 2;
    if !has_half && let Some(half) = toks.get(2).map(|t| t.1.to_ascii_uppercase()).filter(|t| t == "AM" || t == "PM") {
        if hour == 0 || hour > 12 {
            return None;
        }
        hour = hour % 12 + if half == "PM" { 12 } else { 0 };
        next = 3;
    }
    let (_, what) = *toks.get(next)?;
    let (kind, size) = if what.starts_with('<') && what.ends_with('>') {
        let upper = what.to_ascii_uppercase();
        let kind = match upper.as_str() {
            "<DIR>" => EntryKind::Dir,
            _ if upper.contains("LINK") || upper.contains("JUNCTION") => EntryKind::Symlink,
            _ => EntryKind::Other,
        };
        (kind, 0)
    } else {
        let digits: String = what.chars().filter(|c| !matches!(c, ',' | '.')).collect();
        if !is_number(&digits) {
            return None;
        }
        (EntryKind::File, digits.parse().unwrap_or(0))
    };
    let name = line.get(toks.get(next + 1)?.0..)?;
    Some(listed(base_name(name)?, kind, size, utc_ms(year, month, day, hour, minute, 0), false, None))
}

/// Analiza una línea de LIST. `None` si no es una entrada (cabeceras, `total 12`, `.`/`..`,
/// formatos desconocidos).
pub(crate) fn parse_list_line(line: &str, now_ms: i64) -> Option<Listed> {
    let line = line.trim_end_matches(['\r', '\n']);
    parse_unix(line, now_ms).or_else(|| parse_dos(line))
}

/// `true` si la línea no describe ninguna entrada y es normal que no se pueda analizar.
pub(crate) fn is_list_noise(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return true;
    }
    let mut words = trimmed.split_whitespace();
    let first = words.next().unwrap_or("").to_lowercase();
    let is_total = matches!(first.as_str(), "total" | "insgesamt" | "totale") && words.next().is_some_and(is_number) && words.next().is_none();
    is_total || trimmed.ends_with(" .") || trimmed.ends_with(" ..")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2024-06-15 12:00:00 UTC.
    const NOW: i64 = 1_718_452_800_000;

    fn at(y: i64, mo: u32, d: u32, h: u32, mi: u32) -> Option<i64> {
        utc_ms(y, mo, d, h, mi, 0)
    }

    fn unix(line: &str) -> Listed {
        parse_list_line(line, NOW).unwrap_or_else(|| panic!("no se analizó: {line}"))
    }

    #[test]
    fn una_linea_unix_corriente_da_nombre_tamano_tipo_y_fecha() {
        let f = unix("-rw-r--r--    1 ftp      ftp          1024 Jan 15 10:30 readme.txt");
        assert_eq!(f.entry.display, "readme.txt");
        assert_eq!(f.entry.kind, EntryKind::File);
        assert_eq!(f.entry.size, 1024);
        assert_eq!(f.entry.modified_ms, at(2024, 1, 15, 10, 30));
        assert!(!f.entry.readonly && !f.entry.hidden);
        let d = unix("drwxr-xr-x    2 ftp      ftp          4096 Dec 31  2019 pub");
        assert_eq!((d.entry.display.as_str(), d.entry.kind, d.entry.size), ("pub", EntryKind::Dir, 0));
        assert_eq!(d.entry.modified_ms, at(2019, 12, 31, 0, 0));
    }

    #[test]
    fn una_hora_sin_ano_es_de_este_ano_o_del_anterior_si_quedaria_en_el_futuro() {
        assert_eq!(unix("-rw-r--r-- 1 a b 1 Jun 15 11:59 x").entry.modified_ms, at(2024, 6, 15, 11, 59));
        assert_eq!(unix("-rw-r--r-- 1 a b 1 Jun 16 08:00 x").entry.modified_ms, at(2024, 6, 16, 8, 0), "margen de un día por el huso");
        assert_eq!(unix("-rw-r--r-- 1 a b 1 Dec 31 23:00 x").entry.modified_ms, at(2023, 12, 31, 23, 0));
        assert_eq!(unix("-rw-r--r-- 1 a b 1 Jul  1 00:00 x").entry.modified_ms, at(2023, 7, 1, 0, 0));
        assert_eq!(unix("-rw-r--r-- 1 a b 1 Feb 29 09:00 x").entry.modified_ms, at(2024, 2, 29, 9, 0));
        let in_2023 = utc_ms(2023, 3, 1, 0, 0, 0).unwrap();
        let leap = parse_list_line("-rw-r--r-- 1 a b 1 Feb 29 09:00 x", in_2023).unwrap();
        assert_eq!(leap.entry.modified_ms, None, "29 de febrero no existe ni en 2023 ni en 2022");
        assert_eq!(leap.entry.display, "x");
    }

    #[test]
    fn un_nombre_con_espacios_se_conserva_entero() {
        assert_eq!(unix("-rw-r--r--   1 owner    group         1803128 Jul 10 10:18 file with  two spaces.zip").entry.display, "file with  two spaces.zip");
        assert_eq!(unix("-rwxr-xr-x 1 1000 1000 20 Nov 30 23:59  empieza con espacio").entry.display, " empieza con espacio");
        assert_eq!(unix("-rw-r--r-- 1 u g 5 Jan  1  2020 termina con espacio ").entry.display, "termina con espacio ");
        assert_eq!(unix("-rw-r--r-- 1 u g 5 Jan  1  2020 Jan 15 10:30").entry.display, "Jan 15 10:30");
    }

    #[test]
    fn un_enlace_separa_el_nombre_de_su_destino() {
        let l = unix("lrwxrwxrwx    1 root     root           11 Mar  3  2021 latest -> releases/v2");
        assert_eq!(l.entry.kind, EntryKind::Symlink);
        assert_eq!(l.entry.display, "latest");
        assert_eq!(l.link_target.as_deref(), Some("releases/v2"));
        assert_eq!(l.entry.size, 0);
        let spaced = unix("lrwxrwxrwx 1 u g 9 Mar  3  2021 mi enlace -> /srv/mis datos");
        assert_eq!((spaced.entry.display.as_str(), spaced.link_target.as_deref()), ("mi enlace", Some("/srv/mis datos")));
        let bare = unix("lrwxrwxrwx 1 u g 9 Mar  3  2021 sin_destino");
        assert_eq!((bare.entry.kind, bare.link_target), (EntryKind::Symlink, None));
    }

    #[test]
    fn una_flecha_en_un_nombre_que_no_es_enlace_forma_parte_del_nombre() {
        let f = unix("-rw-r--r-- 1 u g 9 Mar  3  2021 a -> b");
        assert_eq!((f.entry.display.as_str(), f.entry.kind, f.link_target), ("a -> b", EntryKind::File, None));
        let d = unix("dr-xr-xr-x   2 root     wheel         512 Aug  1  2000 a -> b");
        assert_eq!((d.entry.display.as_str(), d.entry.kind), ("a -> b", EntryKind::Dir));
    }

    #[test]
    fn las_rarezas_de_columnas_no_rompen_el_analisis() {
        let no_group = unix("-rw-------  1 peter         848 Dec 14 11:22 00README.txt");
        assert_eq!((no_group.entry.display.as_str(), no_group.entry.size), ("00README.txt", 848));
        let spaced_group = unix("drwxrwxrwx+  1 user  Domain Users     0 Jun 12 2023 Shared Docs");
        assert_eq!((spaced_group.entry.display.as_str(), spaced_group.entry.kind), ("Shared Docs", EntryKind::Dir));
        let huge = unix("-rw-r--r--    1 0        0        12345678901 Feb 29  2024 grande.iso");
        assert_eq!(huge.entry.size, 12_345_678_901);
        let device = unix("crw-rw-rw-    1 root     root       1,   3 Jan  1 00:00 null");
        assert_eq!((device.entry.display.as_str(), device.entry.kind, device.entry.size), ("null", EntryKind::Other, 0));
        let numeric_ids = unix("-rw-r--r--    1 1001     1001      5 Apr  9 07:05 .oculto");
        assert!(numeric_ids.entry.hidden);
        let setuid = unix("-rwsr-xr-x 1 root root 54256 May 17  2017 su");
        assert_eq!(setuid.entry.size, 54_256);
        let sticky = unix("drwxrwxrwt 10 root root 4096 Jan  1 00:00 tmp");
        assert_eq!(sticky.entry.kind, EntryKind::Dir);
        let acl_dot = unix("-rw-r--r--. 1 root root 12 Oct  5  2022 selinux.conf");
        assert_eq!(acl_dot.entry.display, "selinux.conf");
        let tabs = unix("-rw-r--r--\t1\tu\tg\t7\tOct\t5\t2022 tabulado");
        assert_eq!((tabs.entry.display.as_str(), tabs.entry.size), ("tabulado", 7));
    }

    #[test]
    fn un_fichero_sin_permiso_de_escritura_es_de_solo_lectura() {
        assert!(unix("-r--r--r-- 1 user group 10 Jan 01 2001 solo_lectura").entry.readonly);
        assert!(!unix("-r--rw-r-- 1 user group 10 Jan 01 2001 grupo_escribe").entry.readonly);
        assert!(!unix("dr-xr-xr-x 1 user group 10 Jan 01 2001 carpeta").entry.readonly);
    }

    #[test]
    fn los_meses_en_otros_idiomas_se_reconocen_o_se_degradan_sin_perder_el_nombre() {
        assert_eq!(unix("-rw-r--r-- 1 user group 0 ene 5 2021 informe.txt").entry.modified_ms, at(2021, 1, 5, 0, 0));
        assert_eq!(unix("-rw-r--r-- 1 user group 0 dic 24 2020 nochebuena.txt").entry.modified_ms, at(2020, 12, 24, 0, 0));
        assert_eq!(unix("-rw-r--r-- 1 user group 0 août 15 2022 été.txt").entry.modified_ms, at(2022, 8, 15, 0, 0));
        assert_eq!(unix("-rw-r--r-- 1 user group 0 Okt 3 2022 bericht.txt").entry.modified_ms, at(2022, 10, 3, 0, 0));
        assert_eq!(unix("-rw-r--r-- 1 user group 0 févr. 2 2022 neige.txt").entry.modified_ms, at(2022, 2, 2, 0, 0));
        let german = unix("-rw-r--r-- 1 user group 512 15. Mär 2021 bericht.doc");
        assert_eq!((german.entry.display.as_str(), german.entry.modified_ms), ("bericht.doc", at(2021, 3, 15, 0, 0)));
        let japanese = unix("-rw-r--r--   1 user group 77 10月 3 2022 月報.txt");
        assert_eq!((japanese.entry.display.as_str(), japanese.entry.modified_ms), ("月報.txt", at(2022, 10, 3, 0, 0)));
        let russian = unix("-rw-r--r-- 1 user group 512 янв 5 2021 привет мир.txt");
        assert_eq!((russian.entry.display.as_str(), russian.entry.size, russian.entry.modified_ms), ("привет мир.txt", 512, None));
        let no_group_unknown = unix("-rw-r--r-- 1 user 512 янв 5 2021 sin_grupo.txt");
        assert_eq!((no_group_unknown.entry.display.as_str(), no_group_unknown.entry.modified_ms), ("sin_grupo.txt", None));
    }

    #[test]
    fn el_formato_de_fecha_iso_tambien_se_entiende() {
        let f = unix("-rw-r--r-- 1 user group 512 2021-03-15 14:22 iso.txt");
        assert_eq!((f.entry.display.as_str(), f.entry.modified_ms), ("iso.txt", at(2021, 3, 15, 14, 22)));
        let seconds = unix("-rw-r--r-- 1 user group 512 2021-03-15 14:22:07 con segundos");
        assert_eq!(seconds.entry.modified_ms, utc_ms(2021, 3, 15, 14, 22, 7));
    }

    #[test]
    fn una_fecha_imposible_deja_la_entrada_sin_fecha() {
        let f = unix("-rw-r--r-- 1 user group 9 Feb 31 2021 raro.txt");
        assert_eq!((f.entry.display.as_str(), f.entry.size, f.entry.modified_ms), ("raro.txt", 9, None));
    }

    #[test]
    fn un_nombre_con_ruta_no_sale_del_directorio() {
        assert_eq!(unix("-rw-r--r-- 1 u g 10 Jan 01 2001 ../../etc/passwd").entry.display, "passwd");
        assert_eq!(unix("-rw-r--r-- 1 u g 10 Jan 01 2001 /abs/ruta/f.txt").entry.display, "f.txt");
        assert!(parse_list_line("drwxr-xr-x 2 u g 10 Jan 01 2001 ..", NOW).is_none());
        assert!(parse_list_line("drwxr-xr-x 2 u g 10 Jan 01 2001 .", NOW).is_none());
        assert!(parse_list_line("drwxr-xr-x 2 u g 10 Jan 01 2001 ../", NOW).is_none());
    }

    #[test]
    fn el_formato_ms_dos_de_iis_se_analiza() {
        let dir = unix("02-11-21  03:05PM       <DIR>          aspnet_client");
        assert_eq!((dir.entry.display.as_str(), dir.entry.kind), ("aspnet_client", EntryKind::Dir));
        assert_eq!(dir.entry.modified_ms, at(2021, 2, 11, 15, 5));
        let file = unix("10-19-20  03:19AM               456728 archivo con espacios.pdf");
        assert_eq!((file.entry.display.as_str(), file.entry.kind, file.entry.size), ("archivo con espacios.pdf", EntryKind::File, 456_728));
        assert_eq!(file.entry.modified_ms, at(2020, 10, 19, 3, 19));
        assert_eq!(unix("12-31-1999  12:00AM                 0 fin de siglo.txt").entry.modified_ms, at(1999, 12, 31, 0, 0));
        assert_eq!(unix("07-04-98  12:30PM             1,024 viejo.dat").entry.modified_ms, at(1998, 7, 4, 12, 30));
        assert_eq!(unix("07-04-98  12:30PM             1,024 viejo.dat").entry.size, 1024);
        assert_eq!(unix("01-02-24  17:45       <DIR>          veinticuatro").entry.modified_ms, at(2024, 1, 2, 17, 45));
        assert_eq!(unix("01-02-24  05:45 PM       <DIR>          separado").entry.modified_ms, at(2024, 1, 2, 17, 45));
        assert_eq!(unix("01-02-24  05:45PM       <SYMLINKD>     enlace").entry.kind, EntryKind::Symlink);
    }

    #[test]
    fn lo_que_no_es_una_entrada_se_descarta_sin_panico() {
        for line in [
            "",
            "total 24",
            "d [R----F--] supervisor 512 Jan 16 18:53 login",
            "esto no es un listado",
            "-rw-r--r--",
            "-rw-r--r-- 1 u g",
            "-rw-r--r-- 1 u g 10 Jan 01 2001",
            "-rw-r--r-- 1 u g 10 Jan 01 2001 ",
            "13-45-21  03:05PM       <DIR>",
            "02-11-21  25:05PM       <DIR>          x",
            "02-11-21  13:05PM       <DIR>          x",
            "02-11-21  03:05PM       doce           x",
            "\u{feff}\u{0}\u{0}",
            "-rw-r--r-- 1 u g 99999999999999999999999 Jan 01 2001",
        ] {
            assert!(parse_list_line(line, NOW).is_none(), "{line:?}");
        }
        assert!(is_list_noise("total 24"));
        assert!(is_list_noise("  "));
        assert!(is_list_noise("drwxr-xr-x 2 u g 10 Jan 01 2001 .."));
        assert!(!is_list_noise("esto no es un listado"));
        assert!(!is_list_noise("-rw-r--r-- 1 u g 10 Jan 01 2001 total 24"));
    }

    #[test]
    fn un_tamano_desbordado_se_queda_en_cero_sin_perder_la_entrada() {
        let f = unix("-rw-r--r-- 1 u g 99999999999999999999999 Jan 01 2001 enorme");
        assert_eq!((f.entry.display.as_str(), f.entry.size), ("enorme", 0));
    }

    fn mlsx(line: &str) -> Listed {
        match parse_mlsx(line) {
            Some(Mlsx::Entry(listed)) => listed,
            other => panic!("no es una entrada: {line} -> {other:?}"),
        }
    }

    #[test]
    fn una_linea_mlsd_da_los_hechos_exactos_en_utc() {
        let f = mlsx("type=file;size=1234;modify=20240229123456;perm=adfrw;unix.mode=0644; informe final.pdf");
        assert_eq!((f.entry.display.as_str(), f.entry.kind, f.entry.size), ("informe final.pdf", EntryKind::File, 1234));
        assert_eq!(f.entry.modified_ms, Some(1_709_210_096_000));
        assert!(!f.entry.readonly);
        let d = mlsx("Type=dir;Modify=20240229123456.250;Perm=el; .config");
        assert_eq!((d.entry.kind, d.entry.modified_ms, d.entry.hidden), (EntryKind::Dir, Some(1_709_210_096_250), true));
        assert!(mlsx("type=file;size=1;perm=r; fijo").entry.readonly);
        assert!(mlsx("type=file;size=1;unix.mode=0444;perm=r; fijo").entry.readonly);
    }

    #[test]
    fn mlsd_distingue_el_propio_directorio_el_padre_y_los_enlaces() {
        assert!(matches!(parse_mlsx("type=cdir;modify=20240101000000; ."), Some(Mlsx::Current(_))));
        assert!(matches!(parse_mlsx("type=pdir;modify=20240101000000; .."), Some(Mlsx::Parent)));
        let with_target = mlsx("type=OS.unix=slink:/srv/datos;size=4; datos");
        assert_eq!((with_target.entry.kind, with_target.link_target.as_deref()), (EntryKind::Symlink, Some("/srv/datos")));
        let without = mlsx("type=OS.unix=symlink;size=4; datos");
        assert_eq!((without.entry.kind, without.link_target), (EntryKind::Symlink, None));
        assert_eq!(mlsx("type=OS.unix=chr-1/3; null").entry.kind, EntryKind::Other);
    }

    #[test]
    fn una_linea_mlsd_mal_formada_se_descarta() {
        for line in ["", "sin_espacio", "type=file;size=1; ..", "type=file;size=1; ", "basura sin igual; x", "type=file; a/../.."] {
            assert!(parse_mlsx(line).is_none(), "{line:?}");
        }
        assert_eq!(mlsx("type=file;size=no; x").entry.size, 0);
        assert_eq!(mlsx("type=file;modify=ayer; x").entry.modified_ms, None);
        assert_eq!(mlsx("type=file;size=3; /pub/ruta/completa.txt").entry.display, "completa.txt");
        assert_eq!(mlsx(" sin_hechos").entry.kind, EntryKind::Other);
    }
}
