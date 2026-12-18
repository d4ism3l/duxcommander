//! Las reglas de nombres no deben fallar con ninguna cadena, y una ruta que se declara
//! segura nunca puede salir de su carpeta. `cargo +nightly fuzz run rutas_internas`.
#![no_main]

use dux_archive::{is_safe_inner, sanitize_component};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    let _ = sanitize_component(&text, true);
    let _ = sanitize_component(&text, false);
    if is_safe_inner(&text) {
        assert!(!text.starts_with('/') && !text.contains('\\') && !text.split('/').any(|c| c == ".." || c.is_empty() && !text.is_empty()));
    }
});
