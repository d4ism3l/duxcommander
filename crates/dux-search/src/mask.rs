use crate::{MAX_PATTERN_LEN, SearchError};

/// Máscara de nombres al estilo de Total Commander.
///
/// Varias máscaras separadas por `;` o por espacios; `*` vale por cualquier tramo y `?` por un
/// carácter; lo que sigue a `|` son exclusiones: `*.rs;*.toml | target*`. Un nombre con
/// espacios va entre comillas dobles. Una máscara acabada en `.*` acepta también el nombre sin
/// extensión (`*.*` lo acepta todo). Una exclusión acabada en `/` o `\` afecta solo a carpetas.
/// Sin máscaras de inclusión se acepta cualquier nombre.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NameMask {
    include: Vec<Glob>,
    exclude: Vec<Glob>,
    exclude_dirs: Vec<Glob>,
    case_sensitive: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Glob {
    pattern: Vec<char>,
    without_ext: Option<Vec<char>>,
}

impl NameMask {
    /// Máscaras exactas: `informe` solo acepta el nombre `informe`. Es la variante de la
    /// selección por máscara del panel.
    pub fn parse(text: &str, case_sensitive: bool) -> Result<Self, SearchError> {
        Self::build(text, case_sensitive, false)
    }

    /// Variante del diálogo de búsqueda: una máscara de inclusión sin comodines ni punto busca
    /// el texto en cualquier parte del nombre (`informe` equivale a `*informe*`).
    pub fn parse_search(text: &str, case_sensitive: bool) -> Result<Self, SearchError> {
        Self::build(text, case_sensitive, true)
    }

    fn build(text: &str, case_sensitive: bool, partial: bool) -> Result<Self, SearchError> {
        if text.len() > MAX_PATTERN_LEN {
            return Err(SearchError::InvalidPattern);
        }
        let (include_tokens, exclude_tokens) = tokenize(text)?;
        let mut mask = Self { include: Vec::new(), exclude: Vec::new(), exclude_dirs: Vec::new(), case_sensitive };
        for token in include_tokens {
            let token = token.trim_end_matches(['/', '\\']);
            if token.is_empty() {
                continue;
            }
            let plain = !token.contains(['*', '?', '.']);
            let source = if partial && plain { format!("*{token}*") } else { token.to_owned() };
            mask.include.push(Glob::new(&source, case_sensitive));
        }
        for token in exclude_tokens {
            let name = token.trim_end_matches(['/', '\\']);
            if name.is_empty() {
                continue;
            }
            let glob = Glob::new(name, case_sensitive);
            if name.len() == token.len() { mask.exclude.push(glob) } else { mask.exclude_dirs.push(glob) }
        }
        Ok(mask)
    }

    /// ¿Acepta la máscara este nombre de fichero?
    pub fn matches(&self, name: &str) -> bool {
        let folded = self.fold_name(name);
        self.included(&folded) && !any(&self.exclude, &folded)
    }

    /// ¿Acepta la máscara este nombre de carpeta? Cuenta también las exclusiones de carpetas.
    pub fn matches_dir(&self, name: &str) -> bool {
        let folded = self.fold_name(name);
        self.included(&folded) && !any(&self.exclude, &folded) && !any(&self.exclude_dirs, &folded)
    }

    /// ¿Excluye la máscara esta carpeta? Un recorrido no debe entrar en ella.
    pub fn excludes_dir(&self, name: &str) -> bool {
        let folded = self.fold_name(name);
        any(&self.exclude, &folded) || any(&self.exclude_dirs, &folded)
    }

    /// `true` si la máscara no restringe nada (ni inclusiones ni exclusiones).
    pub fn is_empty(&self) -> bool {
        self.include.is_empty() && self.exclude.is_empty() && self.exclude_dirs.is_empty()
    }

    fn included(&self, folded: &[char]) -> bool {
        self.include.is_empty() || any(&self.include, folded)
    }

    fn fold_name(&self, name: &str) -> Vec<char> {
        if self.case_sensitive { name.chars().collect() } else { name.chars().map(fold).collect() }
    }
}

impl Glob {
    fn new(source: &str, case_sensitive: bool) -> Self {
        let mut pattern: Vec<char> = Vec::with_capacity(source.len());
        for c in source.chars() {
            let c = if case_sensitive { c } else { fold(c) };
            if c == '*' && pattern.last() == Some(&'*') {
                continue;
            }
            pattern.push(c);
        }
        let without_ext =
            (pattern.len() > 2 && pattern.ends_with(&['.', '*'])).then(|| pattern[..pattern.len() - 2].to_vec());
        Self { pattern, without_ext }
    }

    fn matches(&self, name: &[char]) -> bool {
        glob_match(&self.pattern, name) || self.without_ext.as_deref().is_some_and(|p| glob_match(p, name))
    }
}

fn any(globs: &[Glob], name: &[char]) -> bool {
    globs.iter().any(|g| g.matches(name))
}

fn fold(c: char) -> char {
    let mut lower = c.to_lowercase();
    match (lower.next(), lower.next()) {
        (Some(l), None) => l,
        _ => c,
    }
}

/// Parte el texto en máscaras de inclusión y de exclusión. Unas comillas sin cerrar son un
/// patrón inválido.
fn tokenize(text: &str) -> Result<(Vec<String>, Vec<String>), SearchError> {
    let mut sides = (Vec::new(), Vec::new());
    let mut excluding = false;
    let mut quoted = false;
    let mut current = String::new();
    let mut flush = |current: &mut String, excluding: bool| {
        if !current.is_empty() {
            let token = std::mem::take(current);
            if excluding { sides.1.push(token) } else { sides.0.push(token) }
        }
    };
    for c in text.chars() {
        match c {
            '"' => quoted = !quoted,
            _ if quoted => current.push(c),
            '|' => {
                flush(&mut current, excluding);
                excluding = true;
            }
            ';' => flush(&mut current, excluding),
            _ if c.is_whitespace() => flush(&mut current, excluding),
            _ => current.push(c),
        }
    }
    if quoted {
        return Err(SearchError::InvalidPattern);
    }
    flush(&mut current, excluding);
    Ok(sides)
}

/// Comparación con comodines sin recursión: coste acotado por `patrón × nombre`.
fn glob_match(pattern: &[char], name: &[char]) -> bool {
    let (mut p, mut n) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        if p < pattern.len() && pattern[p] != '*' && (pattern[p] == '?' || pattern[p] == name[n]) {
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
