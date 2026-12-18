//! Validación de las rutas que vienen dentro de un comprimido y saneado de nombres para el disco.
//!
//! Un nombre de entrada es entrada no confiable: aquí se decide, de forma determinista y sin
//! tocar el disco, si una ruta interna es aceptable y en qué componentes se divide.

/// Longitud máxima en bytes de un componente de ruta.
pub(crate) const MAX_COMPONENT_BYTES: usize = 255;

/// Divide una ruta interna en componentes seguros o devuelve el motivo del rechazo.
///
/// La barra invertida se trata siempre como separador, también en Linux: así una entrada
/// `..\..\x` se rechaza igual en todas las plataformas y un comprimido no se comporta distinto
/// según dónde se abra.
pub(crate) fn split_path(raw: &str, max_depth: usize) -> Result<Vec<String>, &'static str> {
    if raw.contains('\0') {
        return Err("nul_byte");
    }
    let unified = raw.replace('\\', "/");
    if unified.starts_with('/') {
        return Err("absolute_path");
    }
    let bytes = unified.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err("drive_prefix");
    }
    let mut parts = Vec::new();
    for comp in unified.split('/') {
        if comp.is_empty() || comp == "." {
            continue;
        }
        if comp == ".." {
            return Err("parent_dir");
        }
        if comp.trim_end_matches(['.', ' ']).is_empty() {
            return Err("dot_name");
        }
        if comp.len() > MAX_COMPONENT_BYTES {
            return Err("name_too_long");
        }
        if parts.len() >= max_depth {
            return Err("too_deep");
        }
        parts.push(comp.to_string());
    }
    Ok(parts)
}

const RESERVED: [&str; 24] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4",
    "LPT5", "LPT6", "LPT7", "LPT8", "LPT9", "CONIN$", "CONOUT$",
];

/// Nombre con el que un componente ya validado se escribe en disco.
///
/// Con `windows_rules` se aplican las reglas de Windows aunque se esté en otro sistema (útil
/// para carpetas compartidas): los caracteres prohibidos y de control pasan a `_`, se quitan
/// los puntos y espacios finales y un nombre de dispositivo (`CON`, `NUL`, `COM1`…, con o sin
/// extensión) recibe un `_` delante. Sin ellas el nombre se deja como está.
pub fn sanitize_component(name: &str, windows_rules: bool) -> String {
    if !windows_rules {
        return name.to_string();
    }
    let mut out: String = name.chars().map(|c| if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*' | '/' | '\\') { '_' } else { c }).collect();
    let kept = out.trim_end_matches(['.', ' ']).len();
    out.truncate(kept);
    if out.is_empty() {
        return "_".to_string();
    }
    let stem = out.split('.').next().unwrap_or("").trim_end_matches(' ').to_ascii_uppercase();
    let stem = stem.replace('\u{b9}', "1").replace('\u{b2}', "2").replace('\u{b3}', "3");
    if RESERVED.contains(&stem.as_str()) {
        out.insert(0, '_');
    }
    out
}

/// Comprueba que el destino de un enlace simbólico es relativo y no sale de la carpeta de
/// extracción. `depth` es el número de carpetas entre la raíz de extracción y el enlace.
pub(crate) fn link_target_is_safe(target: &str, depth: usize) -> bool {
    if target.is_empty() || target.contains('\0') {
        return false;
    }
    let unified = target.replace('\\', "/");
    let bytes = unified.as_bytes();
    if unified.starts_with('/') || (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':') {
        return false;
    }
    let mut level = depth as i64;
    for comp in unified.split('/') {
        match comp {
            "" | "." => {}
            ".." => {
                level -= 1;
                if level < 0 {
                    return false;
                }
            }
            _ => level += 1,
        }
    }
    true
}

/// Si una ruta interna ya normalizada (con `/`, sin barra inicial ni final) es segura: la
/// comprueba quien recibe rutas de otro proceso antes de fiarse de ellas. `""` es la raíz.
pub fn is_safe_inner(inner: &str) -> bool {
    inner.is_empty() || (!inner.ends_with('/') && !inner.contains('\\') && split_path(inner, usize::MAX).is_ok_and(|parts| parts.join("/") == inner))
}
