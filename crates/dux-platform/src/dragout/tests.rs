use super::Outcome;

#[test]
fn el_resultado_se_nombra_como_lo_espera_la_interfaz() {
    let names: Vec<&str> = [Outcome::Copy, Outcome::Move, Outcome::Link, Outcome::None].iter().map(|o| o.as_str()).collect();
    assert_eq!(names, ["copy", "move", "link", "none"]);
}

#[cfg(target_os = "linux")]
#[test]
fn las_rutas_con_caracteres_especiales_salen_codificadas() {
    use std::path::PathBuf;
    let uris = super::file_uris(&[PathBuf::from("/tmp/a b#1%.txt"), PathBuf::from("/tmp/año ñ.txt"), PathBuf::from("relativa.txt")]);
    assert_eq!(uris, ["file:///tmp/a%20b%231%25.txt", "file:///tmp/a%C3%B1o%20%C3%B1.txt"]);
}
