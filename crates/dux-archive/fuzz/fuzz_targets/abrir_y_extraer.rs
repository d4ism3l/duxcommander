//! Abre bytes arbitrarios como comprimido (el primer byte elige la extensión, que decide un
//! TAR vacío y los volúmenes), lo comprueba y lo extrae a una carpeta temporal. Ejecutar con
//! `cargo +nightly fuzz run abrir_y_extraer` desde `crates/dux-archive`.
#![no_main]

use std::sync::atomic::AtomicBool;

use dux_archive::{Archive, ExtractOptions, OpenOptions};
use libfuzzer_sys::fuzz_target;

const EXTENSIONS: [&str; 8] = ["zip", "7z", "rar", "tar", "tar.gz", "tar.xz", "tar.bz2", "tar.zst"];

fuzz_target!(|data: &[u8]| {
    let Some((first, bytes)) = data.split_first() else { return };
    let dir = std::env::temp_dir().join(format!("dux-fuzz-{}", std::process::id()));
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let file = dir.join(format!("caso.{}", EXTENSIONS[*first as usize % EXTENSIONS.len()]));
    if std::fs::write(&file, bytes).is_err() {
        return;
    }
    let cancel = AtomicBool::new(false);
    if let Ok(archive) = Archive::open(&file, &OpenOptions::default(), &cancel) {
        let _ = archive.list("");
        let _ = archive.test(None, &cancel, &mut |_| {});
        let out = dir.join("out");
        let _ = archive.extract(&[""], &out, &ExtractOptions::default(), &cancel, &mut |_| {});
        let _ = std::fs::remove_dir_all(&out);
    }
    let _ = std::fs::remove_file(&file);
});
