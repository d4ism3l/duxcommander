use std::fmt;

/// Fallo de esta crate como código estable; el texto para el usuario lo pone la interfaz.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtrasError {
    NotFound,
    PermissionDenied,
    NotADirectory,
    /// Ruta relativa, con `..` o sin nombre final.
    InvalidPath,
    InvalidName,
    InvalidValue,
    UnknownTag,
    Duplicate,
    /// Se alcanzó un tope de elementos de la propia crate.
    LimitExceeded,
    /// Un fichero de estado supera el tamaño admitido.
    TooLarge,
    Cancelled,
    Unsupported,
    Io(String),
}

impl ExtrasError {
    pub fn code(&self) -> String {
        self.to_string()
    }
}

impl fmt::Display for ExtrasError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let code = match self {
            ExtrasError::NotFound => "not_found",
            ExtrasError::PermissionDenied => "permission_denied",
            ExtrasError::NotADirectory => "not_a_directory",
            ExtrasError::InvalidPath => "invalid_path",
            ExtrasError::InvalidName => "invalid_name",
            ExtrasError::InvalidValue => "invalid_value",
            ExtrasError::UnknownTag => "unknown_tag",
            ExtrasError::Duplicate => "duplicate",
            ExtrasError::LimitExceeded => "limit_exceeded",
            ExtrasError::TooLarge => "too_large",
            ExtrasError::Cancelled => "cancelled",
            ExtrasError::Unsupported => "unsupported",
            ExtrasError::Io(kind) => return write!(f, "io:{kind}"),
        };
        f.write_str(code)
    }
}

impl std::error::Error for ExtrasError {}

impl From<std::io::Error> for ExtrasError {
    fn from(e: std::io::Error) -> Self {
        use std::io::ErrorKind::*;
        match e.kind() {
            NotFound => ExtrasError::NotFound,
            PermissionDenied => ExtrasError::PermissionDenied,
            NotADirectory => ExtrasError::NotADirectory,
            kind => ExtrasError::Io(kind.to_string()),
        }
    }
}
