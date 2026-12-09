use dux_vfs::VfsError;

/// Errores de la crate como códigos estables; el texto lo pone la interfaz.
#[derive(Debug, thiserror::Error)]
pub enum FtpError {
    /// El perfil pide conectar en claro y no se dio `allow_plaintext`.
    #[error("tls_required")]
    TlsRequired,
    /// El servidor no admite `AUTH TLS`; nunca se degrada a texto claro en silencio.
    #[error("tls_unavailable")]
    TlsUnavailable,
    /// El certificado no valida. Lleva su huella SHA-256 (hexadecimal en minúsculas) para que
    /// la interfaz pueda ofrecer fijarlo en el perfil.
    #[error("tls_untrusted:{fingerprint}")]
    TlsUntrusted { fingerprint: String },
    /// Hay una huella fijada en el perfil y el servidor presenta otro certificado.
    #[error("tls_pin_mismatch:{fingerprint}")]
    TlsPinMismatch { fingerprint: String },
    #[error("tls_failed")]
    TlsFailed,
    #[error("auth_failed")]
    AuthFailed,
    #[error("password_unavailable")]
    PasswordUnavailable,
    #[error("invalid_profile:{0}")]
    InvalidProfile(&'static str),
    #[error("cancelled")]
    Cancelled,
    #[error("{0}")]
    Vfs(#[from] VfsError),
}

impl FtpError {
    /// Código estable para la interfaz.
    pub fn code(&self) -> String {
        self.to_string()
    }

    pub(crate) fn network(code: &str) -> Self {
        FtpError::Vfs(VfsError::Network(code.to_owned()))
    }

    pub(crate) fn io(code: &str) -> Self {
        FtpError::Vfs(VfsError::Io(code.to_owned()))
    }

    pub(crate) fn is_network(&self) -> bool {
        matches!(self, FtpError::Vfs(VfsError::Network(_)))
    }

    pub(crate) fn is_not_found(&self) -> bool {
        matches!(self, FtpError::Vfs(VfsError::NotFound))
    }
}

impl From<FtpError> for VfsError {
    fn from(e: FtpError) -> Self {
        match e {
            FtpError::Vfs(inner) => inner,
            FtpError::Cancelled => VfsError::Io("cancelled".into()),
            other => VfsError::Network(other.to_string()),
        }
    }
}

impl From<std::io::Error> for FtpError {
    fn from(e: std::io::Error) -> Self {
        FtpError::Vfs(VfsError::from(e))
    }
}
