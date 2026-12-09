use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use super::*;

fn no_cancel() -> AtomicBool {
    AtomicBool::new(false)
}

fn listing(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

struct Fixture {
    _tmp: tempfile::TempDir,
    source: PathBuf,
    parts: PathBuf,
    out: PathBuf,
}

fn fixture(content: &[u8]) -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let (parts, out) = (tmp.path().join("trozos"), tmp.path().join("salida"));
    fs::create_dir_all(&parts).unwrap();
    fs::create_dir_all(&out).unwrap();
    let source = tmp.path().join("datos.bin");
    fs::write(&source, content).unwrap();
    Fixture {
        _tmp: tmp,
        source,
        parts,
        out,
    }
}

fn split(f: &Fixture, part_size: u64) -> Result<SplitResult, ToolError> {
    split_file(
        &f.source,
        &f.parts,
        &SplitOptions {
            part_size,
            overwrite: false,
        },
        &no_cancel(),
        &mut |_| {},
    )
}

fn join(f: &Fixture, first: &str) -> Result<JoinResult, ToolError> {
    join_files(
        &f.parts.join(first),
        &f.out,
        false,
        &no_cancel(),
        &mut |_| {},
    )
}

#[test]
fn parte_por_tamano_y_escribe_el_crc_al_estilo_de_total_commander() {
    let f = fixture(b"0123456789");
    let result = split(&f, 4).unwrap();
    assert_eq!(
        listing(&f.parts),
        ["datos.001", "datos.002", "datos.003", "datos.crc"]
    );
    assert_eq!(fs::read(f.parts.join("datos.001")).unwrap(), b"0123");
    assert_eq!(fs::read(f.parts.join("datos.002")).unwrap(), b"4567");
    assert_eq!(fs::read(f.parts.join("datos.003")).unwrap(), b"89");
    assert_eq!(
        fs::read_to_string(&result.crc_file).unwrap(),
        "filename=datos.bin\r\nsize=10\r\ncrc32=A684C7C6\r\n"
    );
    assert_eq!(
        (result.size, result.crc32, result.parts.len()),
        (10, 0xA684C7C6, 3)
    );
    assert_eq!(fs::read(&f.source).unwrap(), b"0123456789");
}

#[test]
fn unir_reconstruye_el_fichero_y_verifica_tamano_y_crc() {
    let content: Vec<u8> = (0..700_000u32).map(|i| (i % 251) as u8).collect();
    let f = fixture(&content);
    assert_eq!(split(&f, 300_000).unwrap().parts.len(), 3);
    let mut seen = Vec::new();
    let joined = join_files(
        &f.parts.join("datos.crc"),
        &f.out,
        false,
        &no_cancel(),
        &mut |p| seen.push(*p),
    )
    .unwrap();
    assert_eq!(joined.path, f.out.join("datos.bin"));
    assert_eq!(
        (joined.size, joined.parts, joined.verified),
        (700_000, 3, true)
    );
    assert_eq!(fs::read(&joined.path).unwrap(), content);
    assert_eq!(listing(&f.out), ["datos.bin"]);
    let last = seen.last().unwrap();
    assert_eq!(
        (
            last.files_done,
            last.files_total,
            last.bytes_done,
            last.bytes_total
        ),
        (3, 3, 700_000, 700_000)
    );
}

#[test]
fn se_puede_unir_partiendo_del_primer_trozo() {
    let f = fixture(b"0123456789");
    split(&f, 3).unwrap();
    let joined = join(&f, "datos.001").unwrap();
    assert!(joined.verified);
    assert_eq!(fs::read(f.out.join("datos.bin")).unwrap(), b"0123456789");
    assert_eq!(
        join(&f, "datos.002").err(),
        Some(ToolError::Invalid("invalid_part"))
    );
}

#[test]
fn un_trozo_alterado_se_detecta_por_el_crc_y_no_deja_fichero() {
    let f = fixture(b"0123456789");
    split(&f, 4).unwrap();
    fs::write(f.parts.join("datos.002"), b"45X7").unwrap();
    assert_eq!(
        join(&f, "datos.crc").err(),
        Some(ToolError::Invalid("crc_mismatch"))
    );
    assert!(listing(&f.out).is_empty());
}

#[test]
fn un_crc_alterado_en_el_fichero_crc_se_detecta() {
    let f = fixture(b"0123456789");
    split(&f, 4).unwrap();
    fs::write(
        f.parts.join("datos.crc"),
        "filename=datos.bin\r\nsize=10\r\ncrc32=A684C7C7\r\n",
    )
    .unwrap();
    assert_eq!(
        join(&f, "datos.crc").err(),
        Some(ToolError::Invalid("crc_mismatch"))
    );
    assert!(listing(&f.out).is_empty());
}

#[test]
fn un_trozo_que_falta_o_un_tamano_declarado_falso_se_detectan() {
    let f = fixture(b"0123456789");
    split(&f, 4).unwrap();
    fs::remove_file(f.parts.join("datos.003")).unwrap();
    assert_eq!(
        join(&f, "datos.crc").err(),
        Some(ToolError::Invalid("size_mismatch"))
    );
    fs::write(
        f.parts.join("datos.crc"),
        "filename=datos.bin\nsize=99999999999999\ncrc32=A684C7C6\n",
    )
    .unwrap();
    assert_eq!(
        join(&f, "datos.crc").err(),
        Some(ToolError::Invalid("size_mismatch"))
    );
    fs::remove_file(f.parts.join("datos.001")).unwrap();
    assert_eq!(join(&f, "datos.crc").err(), Some(ToolError::NotFound));
    assert!(listing(&f.out).is_empty());
}

#[test]
fn el_nombre_declarado_en_el_crc_no_puede_salir_de_la_carpeta() {
    let f = fixture(b"0123456789");
    split(&f, 4).unwrap();
    for name in [
        "../fuera.bin",
        "/tmp/fuera.bin",
        "sub\\fuera.bin",
        "..",
        "",
        "nul",
    ] {
        fs::write(
            f.parts.join("datos.crc"),
            format!("filename={name}\r\nsize=10\r\ncrc32=A684C7C6\r\n"),
        )
        .unwrap();
        assert_eq!(
            join(&f, "datos.crc").err(),
            Some(ToolError::Invalid("invalid_name")),
            "{name:?}"
        );
    }
    fs::write(f.parts.join("datos.crc"), "size=10\r\n").unwrap();
    assert_eq!(
        join(&f, "datos.crc").err(),
        Some(ToolError::Invalid("invalid_crc_file"))
    );
    assert!(listing(&f.out).is_empty());
    assert_eq!(
        listing(f.out.parent().unwrap()),
        ["datos.bin", "salida", "trozos"]
    );
}

#[test]
fn sin_fichero_crc_se_une_sin_verificar() {
    let f = fixture(b"0123456789");
    split(&f, 4).unwrap();
    fs::remove_file(f.parts.join("datos.crc")).unwrap();
    let joined = join(&f, "datos.001").unwrap();
    assert!(!joined.verified);
    assert_eq!(joined.path, f.out.join("datos"));
    assert_eq!(fs::read(&joined.path).unwrap(), b"0123456789");
}

#[test]
fn partir_no_pisa_nada_existente_salvo_que_se_pida() {
    let f = fixture(b"0123456789");
    fs::write(f.parts.join("datos.002"), "ajeno").unwrap();
    assert_eq!(split(&f, 4).err(), Some(ToolError::AlreadyExists));
    assert_eq!(listing(&f.parts), ["datos.002"]);
    assert_eq!(
        fs::read_to_string(f.parts.join("datos.002")).unwrap(),
        "ajeno"
    );

    let forced = split_file(
        &f.source,
        &f.parts,
        &SplitOptions {
            part_size: 4,
            overwrite: true,
        },
        &no_cancel(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(forced.parts.len(), 3);
    assert_eq!(fs::read(f.parts.join("datos.002")).unwrap(), b"4567");
}

#[test]
fn unir_no_pisa_el_destino_salvo_que_se_pida() {
    let f = fixture(b"0123456789");
    split(&f, 4).unwrap();
    fs::write(f.out.join("datos.bin"), "ajeno").unwrap();
    assert_eq!(join(&f, "datos.crc").err(), Some(ToolError::AlreadyExists));
    assert_eq!(
        fs::read_to_string(f.out.join("datos.bin")).unwrap(),
        "ajeno"
    );
    assert_eq!(listing(&f.out), ["datos.bin"]);
    join_files(
        &f.parts.join("datos.crc"),
        &f.out,
        true,
        &no_cancel(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(fs::read(f.out.join("datos.bin")).unwrap(), b"0123456789");
    assert_eq!(listing(&f.out), ["datos.bin"]);
}

#[test]
fn cancelar_al_partir_o_al_unir_no_deja_restos() {
    let f = fixture(&vec![5u8; 900_000]);
    let cancel = no_cancel();
    let result = split_file(
        &f.source,
        &f.parts,
        &SplitOptions {
            part_size: 300_000,
            overwrite: false,
        },
        &cancel,
        &mut |p| {
            if p.files_done == 1 {
                cancel.store(true, Ordering::Relaxed);
            }
        },
    );
    assert_eq!(result.err(), Some(ToolError::Cancelled));
    assert!(listing(&f.parts).is_empty());

    split(&f, 300_000).unwrap();
    let cancel = no_cancel();
    let result = join_files(
        &f.parts.join("datos.crc"),
        &f.out,
        false,
        &cancel,
        &mut |p| {
            if p.files_done == 1 {
                cancel.store(true, Ordering::Relaxed);
            }
        },
    );
    assert_eq!(result.err(), Some(ToolError::Cancelled));
    assert!(listing(&f.out).is_empty());
    assert_eq!(listing(&f.parts).len(), 4);
}

#[test]
fn un_fichero_vacio_y_uno_menor_que_el_trozo_dan_un_solo_trozo() {
    let f = fixture(b"");
    let result = split(&f, 100).unwrap();
    assert_eq!((result.parts.len(), result.size, result.crc32), (1, 0, 0));
    assert_eq!(join(&f, "datos.crc").unwrap().size, 0);
    assert_eq!(fs::read(f.out.join("datos.bin")).unwrap(), b"");

    let f = fixture(b"abc");
    assert_eq!(split(&f, 3).unwrap().parts.len(), 1);
    assert_eq!(listing(&f.parts), ["datos.001", "datos.crc"]);
}

#[test]
fn se_rechazan_el_tamano_cero_el_exceso_de_trozos_y_lo_que_no_es_un_fichero() {
    let f = fixture(&vec![0u8; 20_000]);
    assert_eq!(split(&f, 0).err(), Some(ToolError::Invalid("invalid_size")));
    assert_eq!(
        split(&f, 1).err(),
        Some(ToolError::Invalid("too_many_parts"))
    );
    let dir_as_source = split_file(
        &f.parts,
        &f.out,
        &SplitOptions {
            part_size: 10,
            overwrite: true,
        },
        &no_cancel(),
        &mut |_| {},
    );
    assert_eq!(dir_as_source.err(), Some(ToolError::Invalid("not_a_file")));
    assert!(listing(&f.parts).is_empty());
}

#[test]
fn partir_nunca_escribe_encima_del_fichero_de_origen() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("datos.001");
    fs::write(&source, b"0123456789").unwrap();
    let result = split_file(
        &source,
        tmp.path(),
        &SplitOptions {
            part_size: 4,
            overwrite: true,
        },
        &no_cancel(),
        &mut |_| {},
    );
    assert_eq!(result.err(), Some(ToolError::Invalid("invalid_target")));
    assert_eq!(fs::read(&source).unwrap(), b"0123456789");
    assert_eq!(listing(tmp.path()), ["datos.001"]);
}

#[test]
fn el_nombre_con_varios_puntos_se_conserva() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("copia.tar.gz");
    fs::write(&source, b"0123456789").unwrap();
    let out = tmp.path().join("out");
    fs::create_dir(&out).unwrap();
    split_file(
        &source,
        &out,
        &SplitOptions {
            part_size: 6,
            overwrite: false,
        },
        &no_cancel(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(
        listing(&out),
        ["copia.tar.001", "copia.tar.002", "copia.tar.crc"]
    );
    let joined = join_files(
        &out.join("copia.tar.001"),
        &out,
        false,
        &no_cancel(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(joined.path, out.join("copia.tar.gz"));
    assert_eq!(fs::read(joined.path).unwrap(), b"0123456789");
}

#[cfg(unix)]
#[test]
fn un_trozo_que_es_un_enlace_no_se_lee() {
    let f = fixture(b"0123456789");
    split(&f, 4).unwrap();
    fs::remove_file(f.parts.join("datos.002")).unwrap();
    std::os::unix::fs::symlink(&f.source, f.parts.join("datos.002")).unwrap();
    assert_eq!(
        join(&f, "datos.crc").err(),
        Some(ToolError::Invalid("not_a_file"))
    );
    assert!(listing(&f.out).is_empty());
}
