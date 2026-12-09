use zeroize::Zeroizing;

use crate::profile::Profile;

/// Una contraseña en memoria: se borra al soltarla y nunca se imprime ni se serializa.
pub struct Secret(Zeroizing<String>);

impl Secret {
    pub fn new(value: String) -> Self {
        Secret(Zeroizing::new(value))
    }

    /// El texto del secreto, solo para enviarlo al servidor.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(***)")
    }
}

/// De dónde sale la contraseña de un perfil. La aplicación lo implementa con el almacén de
/// credenciales del sistema; los perfiles nunca la guardan.
pub trait PasswordSource: Send + Sync {
    /// `None` si no hay contraseña disponible (el usuario canceló, el almacén está cerrado...).
    fn password(&self, profile: &Profile) -> Option<Secret>;
}
