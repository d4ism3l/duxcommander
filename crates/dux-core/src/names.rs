//! Validación de nombres que llegan de la interfaz antes de tocar el disco.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameError {
    Empty,
    Reserved,
    Separator,
    Control,
    TooLong,
}

impl NameError {
    pub fn code(self) -> &'static str {
        match self {
            NameError::Empty => "name_empty",
            NameError::Reserved => "name_reserved",
            NameError::Separator => "name_separator",
            NameError::Control => "name_control",
            NameError::TooLong => "name_too_long",
        }
    }
}

/// Acepta un único componente de ruta: sin separadores, sin `.`/`..`, sin caracteres de
/// control y de 255 bytes como máximo.
pub fn validate_component(name: &str) -> Result<(), NameError> {
    if name.is_empty() || name.trim().is_empty() {
        return Err(NameError::Empty);
    }
    if name == "." || name == ".." {
        return Err(NameError::Reserved);
    }
    if name.contains('/') || name.contains('\\') {
        return Err(NameError::Separator);
    }
    if name.chars().any(char::is_control) {
        return Err(NameError::Control);
    }
    if name.len() > 255 {
        return Err(NameError::TooLong);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rechaza_rutas_y_nombres_reservados() {
        assert_eq!(validate_component("nueva"), Ok(()));
        assert_eq!(validate_component(""), Err(NameError::Empty));
        assert_eq!(validate_component("  "), Err(NameError::Empty));
        assert_eq!(validate_component(".."), Err(NameError::Reserved));
        assert_eq!(validate_component("a/b"), Err(NameError::Separator));
        assert_eq!(validate_component("a\\b"), Err(NameError::Separator));
        assert_eq!(validate_component("a\nb"), Err(NameError::Control));
        assert_eq!(validate_component(&"x".repeat(256)), Err(NameError::TooLong));
    }
}
