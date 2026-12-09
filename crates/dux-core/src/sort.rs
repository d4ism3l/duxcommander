use std::cmp::Ordering;

use crate::entry::Entry;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortKey {
    #[default]
    Name,
    Ext,
    Size,
    Date,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SortSpec {
    pub key: SortKey,
    pub descending: bool,
    pub dirs_first: bool,
}

impl Default for SortSpec {
    fn default() -> Self {
        Self { key: SortKey::Name, descending: false, dirs_first: true }
    }
}

/// Compara nombres sin distinguir mayúsculas y tratando las cifras como números
/// (`f2` antes que `f10`).
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let mut ai = a.chars().peekable();
    let mut bi = b.chars().peekable();
    loop {
        match (ai.peek().copied(), bi.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(ca), Some(cb)) if ca.is_ascii_digit() && cb.is_ascii_digit() => {
                let na = take_number(&mut ai);
                let nb = take_number(&mut bi);
                let ord = na.len().cmp(&nb.len()).then_with(|| na.cmp(&nb));
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (Some(ca), Some(cb)) => {
                let ord = ca.to_lowercase().cmp(cb.to_lowercase());
                if ord != Ordering::Equal {
                    return ord;
                }
                ai.next();
                bi.next();
            }
        }
    }
}

fn take_number(it: &mut std::iter::Peekable<std::str::Chars<'_>>) -> String {
    let mut digits = String::new();
    while let Some(c) = it.peek().copied().filter(char::is_ascii_digit) {
        digits.push(c);
        it.next();
    }
    let trimmed = digits.trim_start_matches('0');
    if trimmed.is_empty() { "0".to_owned() } else { trimmed.to_owned() }
}

pub fn sort_entries(entries: &mut [Entry], spec: SortSpec) {
    entries.sort_by(|a, b| {
        if spec.dirs_first {
            let ord = b.is_dir_like().cmp(&a.is_dir_like());
            if ord != Ordering::Equal {
                return ord;
            }
        }
        let by_name = || natural_cmp(&a.display, &b.display);
        let ord = match spec.key {
            SortKey::Name => by_name(),
            SortKey::Ext => natural_cmp(a.ext(), b.ext()).then_with(by_name),
            SortKey::Size => a.size.cmp(&b.size).then_with(by_name),
            SortKey::Date => a.modified_ms.cmp(&b.modified_ms).then_with(by_name),
        };
        if spec.descending { ord.reverse() } else { ord }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::EntryKind;

    fn e(name: &str, kind: EntryKind, size: u64) -> Entry {
        Entry {
            name: name.into(),
            display: name.to_owned(),
            kind,
            links_to_dir: false,
            hidden: false,
            readonly: false,
            size,
            modified_ms: None,
        }
    }

    fn names(v: &[Entry]) -> Vec<&str> {
        v.iter().map(|x| x.display.as_str()).collect()
    }

    #[test]
    fn las_cifras_se_ordenan_como_numeros() {
        let mut v = vec![
            e("f10.txt", EntryKind::File, 0),
            e("F2.txt", EntryKind::File, 0),
            e("f1.txt", EntryKind::File, 0),
        ];
        sort_entries(&mut v, SortSpec::default());
        assert_eq!(names(&v), ["f1.txt", "F2.txt", "f10.txt"]);
    }

    #[test]
    fn las_carpetas_van_primero_tambien_en_orden_descendente() {
        let mut v = vec![
            e("b.txt", EntryKind::File, 5),
            e("zeta", EntryKind::Dir, 0),
            e("a.txt", EntryKind::File, 9),
            e("alfa", EntryKind::Dir, 0),
        ];
        sort_entries(&mut v, SortSpec { key: SortKey::Size, descending: true, dirs_first: true });
        assert_eq!(names(&v), ["zeta", "alfa", "a.txt", "b.txt"]);
    }

    #[test]
    fn por_extension_y_luego_por_nombre() {
        let mut v = vec![
            e("b.rs", EntryKind::File, 0),
            e("a.toml", EntryKind::File, 0),
            e("a.rs", EntryKind::File, 0),
        ];
        sort_entries(&mut v, SortSpec { key: SortKey::Ext, descending: false, dirs_first: true });
        assert_eq!(names(&v), ["a.rs", "b.rs", "a.toml"]);
    }
}
