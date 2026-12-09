use std::fmt;

/// Fallo de una operación SSH. `code()` da el código estable que traduce la interfaz; los datos
/// adicionales (huellas, salto que falló) van en los campos, nunca en el código.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SshError {
    /// El servidor rechazó todas las credenciales ofrecidas.
    AuthFailed,
    /// El usuario no dio la credencial que se le pidió.
    AuthCancelled,
    /// La clave del servidor no coincide con la guardada: posible suplantación. Nunca se acepta.
    HostKeyChanged { host: String, port: u16, old: Vec<String>, new: String },
    /// El usuario (o la ausencia de respuesta) rechazó una clave desconocida.
    HostKeyRejected,
    /// La clave del servidor figura como revocada en `known_hosts`.
    HostKeyRevoked,
    /// El servidor presentó un certificado de host, que no se valida.
    HostKeyUnsupported,
    Timeout,
    Cancelled,
    /// No se pudo abrir la conexión TCP (resolución de nombre, rechazo, red inalcanzable).
    Unreachable,
    /// No hay agente SSH disponible o no responde.
    AgentUnavailable,
    KeyNotFound,
    /// El fichero de clave no se entiende o usa un formato no admitido.
    KeyInvalid,
    /// La frase de paso de la clave no es correcta.
    KeyPassphraseWrong,
    ConnectionLost,
    /// El servidor se negó a abrir el canal o a ejecutar la petición.
    ChannelRefused,
    /// El servidor y el cliente no comparten algoritmos.
    NoCommonAlgorithm,
    Protocol,
    /// Los datos de la conexión no son válidos (host, usuario, salto).
    InvalidTarget(&'static str),
    /// Falló un salto por bastión; dentro va el error de ese salto.
    Jump(Box<SshError>),
    KnownHosts(String),
    Io(String),
}

impl SshError {
    pub fn code(&self) -> String {
        self.to_string()
    }
}

impl fmt::Display for SshError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SshError::AuthFailed => f.write_str("auth_failed"),
            SshError::AuthCancelled => f.write_str("auth_cancelled"),
            SshError::HostKeyChanged { .. } => f.write_str("host_key_changed"),
            SshError::HostKeyRejected => f.write_str("host_key_rejected"),
            SshError::HostKeyRevoked => f.write_str("host_key_revoked"),
            SshError::HostKeyUnsupported => f.write_str("host_key_unsupported"),
            SshError::Timeout => f.write_str("timeout"),
            SshError::Cancelled => f.write_str("cancelled"),
            SshError::Unreachable => f.write_str("unreachable"),
            SshError::AgentUnavailable => f.write_str("agent_unavailable"),
            SshError::KeyNotFound => f.write_str("key_not_found"),
            SshError::KeyInvalid => f.write_str("key_invalid"),
            SshError::KeyPassphraseWrong => f.write_str("key_passphrase_wrong"),
            SshError::ConnectionLost => f.write_str("connection_lost"),
            SshError::ChannelRefused => f.write_str("channel_refused"),
            SshError::NoCommonAlgorithm => f.write_str("no_common_algorithm"),
            SshError::Protocol => f.write_str("protocol"),
            SshError::InvalidTarget(why) => write!(f, "invalid_target:{why}"),
            SshError::Jump(inner) => write!(f, "jump:{inner}"),
            SshError::KnownHosts(code) => write!(f, "known_hosts:{code}"),
            SshError::Io(kind) => write!(f, "io:{kind}"),
        }
    }
}

impl std::error::Error for SshError {}

impl From<std::io::Error> for SshError {
    fn from(e: std::io::Error) -> Self {
        SshError::Io(e.kind().to_string())
    }
}
