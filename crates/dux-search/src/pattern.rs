use regex::{Regex, RegexBuilder};

use crate::{MAX_PATTERN_LEN, REGEX_SIZE_LIMIT, SearchError};

/// Compila un patrón del usuario con tope de longitud y de tamaño compilado: uno inválido o
/// desmesurado es un error con código, nunca un pánico ni un consumo de memoria sin límite.
pub(crate) fn build_regex(pattern: &str, literal: bool, case_sensitive: bool) -> Result<Regex, SearchError> {
    if pattern.len() > MAX_PATTERN_LEN {
        return Err(SearchError::InvalidPattern);
    }
    let source = if literal { regex::escape(pattern) } else { pattern.to_owned() };
    RegexBuilder::new(&source)
        .case_insensitive(!case_sensitive)
        .size_limit(REGEX_SIZE_LIMIT)
        .dfa_size_limit(4 * REGEX_SIZE_LIMIT)
        .build()
        .map_err(|_| SearchError::InvalidPattern)
}
