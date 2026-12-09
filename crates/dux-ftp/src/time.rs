//! Fechas del protocolo (`YYYYMMDDHHMMSS[.sss]`, siempre UTC) sin dependencias de calendario.

const MS_PER_DAY: i64 = 86_400_000;

/// Días desde 1970-01-01 de una fecha civil del calendario gregoriano proléptico.
pub(crate) fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = (i64::from(month) + 9) % 12;
    let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Fecha civil (año, mes, día) de un número de días desde 1970-01-01.
pub(crate) fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        _ => 28,
    }
}

/// Milisegundos Unix de una fecha y hora UTC; `None` si algún campo está fuera de rango.
pub(crate) fn utc_ms(year: i64, month: u32, day: u32, hour: u32, minute: u32, second: u32) -> Option<i64> {
    if !(1601..=9999).contains(&year) || !(1..=12).contains(&month) {
        return None;
    }
    if day == 0 || day > days_in_month(year, month) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let seconds = i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second.min(59));
    Some(days_from_civil(year, month, day) * MS_PER_DAY + seconds * 1000)
}

/// Lee `YYYYMMDDHHMMSS` con fracción opcional (`.sss`), como en MDTM y en el hecho `modify`.
pub(crate) fn parse_timeval(text: &str) -> Option<i64> {
    let (whole, fraction) = match text.split_once('.') {
        Some((w, f)) => (w, f),
        None => (text, ""),
    };
    if whole.len() != 14 || !whole.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let num = |range: std::ops::Range<usize>| whole.get(range).and_then(|s| s.parse::<u32>().ok());
    let base = utc_ms(i64::from(num(0..4)?), num(4..6)?, num(6..8)?, num(8..10)?, num(10..12)?, num(12..14)?)?;
    let mut millis = 0i64;
    let mut scale = 100i64;
    for digit in fraction.bytes().take(3) {
        millis += i64::from(digit - b'0') * scale;
        scale /= 10;
    }
    Some(base + millis)
}

/// Escribe una fecha como `YYYYMMDDHHMMSS` (UTC, segundos enteros) para MFMT.
pub(crate) fn format_timeval(ms: i64) -> Option<String> {
    let (year, month, day, hour, minute, second) = civil_parts(ms);
    if !(1601..=9999).contains(&year) {
        return None;
    }
    Some(format!("{year:04}{month:02}{day:02}{hour:02}{minute:02}{second:02}"))
}

/// Descompone unos milisegundos Unix en (año, mes, día, hora, minuto, segundo) UTC.
pub(crate) fn civil_parts(ms: i64) -> (i64, u32, u32, u32, u32, u32) {
    let days = ms.div_euclid(MS_PER_DAY);
    let rest = ms.rem_euclid(MS_PER_DAY) / 1000;
    let (year, month, day) = civil_from_days(days);
    (year, month, day, (rest / 3600) as u32, (rest % 3600 / 60) as u32, (rest % 60) as u32)
}

pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// Milisegundos Unix de la fecha de modificación de unos metadatos locales.
pub(crate) fn system_ms(time: std::time::SystemTime) -> Option<i64> {
    match time.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_millis()).ok(),
        Err(e) => i64::try_from(e.duration().as_millis()).ok().map(|ms| -ms),
    }
}

pub(crate) fn system_time(ms: i64) -> std::time::SystemTime {
    let magnitude = std::time::Duration::from_millis(ms.unsigned_abs());
    if ms >= 0 { std::time::UNIX_EPOCH + magnitude } else { std::time::UNIX_EPOCH - magnitude }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn las_fechas_del_protocolo_se_leen_en_utc() {
        assert_eq!(parse_timeval("19700101000000"), Some(0));
        assert_eq!(parse_timeval("20240229123456"), Some(1_709_210_096_000));
        assert_eq!(parse_timeval("20240229123456.789"), Some(1_709_210_096_789));
        assert_eq!(parse_timeval("20240229123456.5"), Some(1_709_210_096_500));
    }

    #[test]
    fn una_fecha_imposible_no_se_acepta() {
        assert_eq!(parse_timeval("20230229000000"), None);
        assert_eq!(parse_timeval("20241301000000"), None);
        assert_eq!(parse_timeval("2024010100000"), None);
        assert_eq!(parse_timeval("2024010100000x"), None);
        assert_eq!(parse_timeval("20240101250000"), None);
        assert_eq!(parse_timeval(""), None);
    }

    #[test]
    fn escribir_y_leer_una_fecha_es_reversible() {
        for ms in [0i64, 1_709_210_096_000, 951_782_400_000, 4_102_444_799_000, -86_400_000] {
            let text = format_timeval(ms).unwrap();
            assert_eq!(parse_timeval(&text), Some(ms), "{text}");
        }
        assert_eq!(format_timeval(1_709_210_096_999).as_deref(), Some("20240229123456"));
    }
}
