//! Máscaras de nombre sencillas para marcar ficheros en el panel: `*` y `?`, varias
//! separadas por `;`, sin distinguir mayúsculas.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mask {
    patterns: Vec<Vec<char>>,
}

impl Mask {
    /// `None` si la máscara no contiene ningún patrón.
    pub fn parse(text: &str) -> Option<Self> {
        let patterns: Vec<Vec<char>> = text
            .split(';')
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .take(64)
            .map(|p| p.to_lowercase().chars().take(512).collect())
            .collect();
        (!patterns.is_empty()).then_some(Self { patterns })
    }

    pub fn matches(&self, name: &str) -> bool {
        let name: Vec<char> = name.to_lowercase().chars().collect();
        self.patterns.iter().any(|p| wildcard(p, &name) || (p.ends_with(&['.', '*']) && !name.contains(&'.') && wildcard(&p[..p.len() - 2], &name)))
    }
}

/// Comparación con `*` y `?` sin recursión: coste O(patrón × nombre) en el peor caso.
fn wildcard(pattern: &[char], name: &[char]) -> bool {
    let (mut p, mut n) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        if p < pattern.len() && (pattern[p] == '?' || pattern[p] == name[n]) {
            p += 1;
            n += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some((p, n));
            p += 1;
        } else if let Some((sp, sn)) = star {
            p = sp + 1;
            n = sn + 1;
            star = Some((sp, sn + 1));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|&c| c == '*')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(mask: &str, name: &str) -> bool {
        Mask::parse(mask).unwrap().matches(name)
    }

    #[test]
    fn comodines_y_varias_mascaras() {
        assert!(m("*.rs", "main.rs"));
        assert!(m("*.RS", "Main.rs"));
        assert!(!m("*.rs", "main.rs.bak"));
        assert!(m("in?orme*", "informe_2026.pdf"));
        assert!(m("*.txt; *.md", "LEEME.md"));
        assert!(!m("*.txt;*.md", "foto.png"));
        assert!(m("*", "cualquiera"));
        assert!(m("a*b*c", "aXXbYYc"));
        assert!(!m("a*b*c", "aXXbYY"));
    }

    #[test]
    fn asterisco_punto_asterisco_incluye_nombres_sin_extension() {
        assert!(m("*.*", "Makefile"));
        assert!(m("*.*", "a.txt"));
    }

    #[test]
    fn una_mascara_vacia_no_es_valida_y_una_patologica_termina() {
        assert_eq!(Mask::parse("  ;  "), None);
        let name = "a".repeat(5000);
        assert!(!m(&format!("{}b", "*a".repeat(200)), &name));
    }
}
