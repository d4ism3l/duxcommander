use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use super::*;

const ABC: [(Algorithm, &str); 7] = [
    (Algorithm::Crc32, "352441c2"),
    (Algorithm::Md5, "900150983cd24fb0d6963f7d28e17f72"),
    (Algorithm::Sha1, "a9993e364706816aba3e25717850c26c9cd0d89d"),
    (
        Algorithm::Sha256,
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
    ),
    (
        Algorithm::Sha512,
        "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f",
    ),
    (
        Algorithm::Sha3_256,
        "3a985da74fe225b2045c172d6bd390bd855f086e3e9d525b46bfe24511431532",
    ),
    (
        Algorithm::Blake3,
        "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85",
    ),
];

/// Un millón de `a`: obliga a pasar por varios bloques de lectura.
const MILLION_A: [(Algorithm, &str); 6] = [
    (Algorithm::Crc32, "dc25bfbc"),
    (Algorithm::Md5, "7707d6ae4e027c70eea2a935c2296f21"),
    (Algorithm::Sha1, "34aa973cd4c4daa4f61eeb2bdbad27316534016f"),
    (
        Algorithm::Sha256,
        "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0",
    ),
    (
        Algorithm::Sha512,
        "e718483d0ce769644e2e42c7bc15b4638e1f98b13b2044285632a803afa973ebde0ff244877ea60a4cb0432ce577c31beb009c5c2c49aa2e4eadb217ad8cc09b",
    ),
    (
        Algorithm::Sha3_256,
        "5c8875ae474a3634ba4fd55ec85bffd661f32aca75c6d699d0cdcb6c115891c1",
    ),
];

fn no_cancel() -> AtomicBool {
    AtomicBool::new(false)
}

fn hash(path: &Path, algorithms: &[Algorithm]) -> Vec<Digest> {
    hash_file(path, algorithms, &no_cancel(), &mut |_| {}).unwrap()
}

fn tree() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().join("base");
    fs::create_dir_all(base.join("sub dir")).unwrap();
    fs::write(base.join("abc.txt"), "abc").unwrap();
    fs::write(base.join("sub dir").join("ñu.bin"), "abc").unwrap();
    (tmp, base)
}

fn write_sums(base: &Path, algorithm: Algorithm) -> PathBuf {
    let sum_path = base.join(format!("sumas.{}", algorithm.extension()));
    let files = [base.join("abc.txt"), base.join("sub dir").join("ñu.bin")];
    write_sum_file(
        &sum_path,
        algorithm,
        base,
        &files,
        false,
        &no_cancel(),
        &mut |_| {},
    )
    .unwrap();
    sum_path
}

fn verify(sum_path: &Path) -> Vec<(String, VerifyStatus)> {
    verify_sum_file(sum_path, None, &no_cancel(), &mut |_| {})
        .unwrap()
        .into_iter()
        .map(|i| (i.name, i.status))
        .collect()
}

#[test]
fn cada_algoritmo_da_su_vector_conocido_para_abc() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("abc");
    fs::write(&path, "abc").unwrap();
    for (algorithm, expected) in ABC {
        let digests = hash(&path, &[algorithm]);
        assert_eq!(
            digests,
            [Digest {
                algorithm,
                hex: expected.to_string()
            }]
        );
        assert_eq!(expected.len(), algorithm.hex_len());
    }
}

#[test]
fn varios_algoritmos_se_calculan_en_una_sola_pasada_por_bloques() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("millon");
    fs::write(&path, vec![b'a'; 1_000_000]).unwrap();
    let mut seen = Vec::new();
    let digests = hash_file(&path, &Algorithm::ALL, &no_cancel(), &mut |p| seen.push(*p)).unwrap();
    assert_eq!(digests.len(), 7);
    for (algorithm, expected) in MILLION_A {
        assert_eq!(
            digests
                .iter()
                .find(|d| d.algorithm == algorithm)
                .unwrap()
                .hex,
            expected,
            "{algorithm:?}"
        );
    }
    assert_eq!(
        digests[6].hex,
        blake3::hash(&vec![b'a'; 1_000_000]).to_hex().to_string()
    );
    let last = seen.last().unwrap();
    assert_eq!(
        (last.files_done, last.bytes_done, last.bytes_total),
        (1, 1_000_000, 1_000_000)
    );
    assert!(
        seen.iter()
            .filter(|p| p.bytes_done > 0 && p.bytes_done < 1_000_000)
            .count()
            >= 3
    );
}

#[test]
fn el_fichero_vacio_tiene_suma() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("vacio");
    fs::write(&path, "").unwrap();
    let digests = hash(
        &path,
        &[Algorithm::Crc32, Algorithm::Md5, Algorithm::Sha256],
    );
    assert_eq!(digests[0].hex, "00000000");
    assert_eq!(digests[1].hex, "d41d8cd98f00b204e9800998ecf8427e");
    assert_eq!(
        digests[2].hex,
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
}

#[test]
fn crc32_md5_y_sha1_se_declaran_debiles() {
    let weak: Vec<Algorithm> = Algorithm::ALL.into_iter().filter(|a| a.is_weak()).collect();
    assert_eq!(weak, [Algorithm::Crc32, Algorithm::Md5, Algorithm::Sha1]);
}

#[test]
fn cada_algoritmo_tiene_su_extension() {
    let extensions: Vec<&str> = Algorithm::ALL
        .into_iter()
        .map(Algorithm::extension)
        .collect();
    assert_eq!(
        extensions,
        ["sfv", "md5", "sha1", "sha256", "sha512", "sha3", "b3"]
    );
    assert_eq!(Algorithm::from_extension("SFV"), Some(Algorithm::Crc32));
    assert_eq!(Algorithm::from_extension("B3"), Some(Algorithm::Blake3));
    assert_eq!(Algorithm::from_extension("txt"), None);
}

#[test]
fn calcular_se_puede_cancelar_y_una_carpeta_no_es_un_fichero() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("grande");
    fs::write(&path, vec![0u8; 900_000]).unwrap();
    let cancel = no_cancel();
    let result = hash_file(&path, &[Algorithm::Sha256], &cancel, &mut |p| {
        if p.bytes_done > 0 {
            cancel.store(true, Ordering::Relaxed);
        }
    });
    assert_eq!(result, Err(ToolError::Cancelled));
    assert_eq!(
        hash_file(tmp.path(), &[Algorithm::Md5], &no_cancel(), &mut |_| {}),
        Err(ToolError::Invalid("not_a_file"))
    );
    assert_eq!(
        hash_file(
            &tmp.path().join("no"),
            &[Algorithm::Md5],
            &no_cancel(),
            &mut |_| {}
        ),
        Err(ToolError::NotFound)
    );
}

#[test]
fn el_fichero_de_sumas_usa_rutas_relativas_con_barra() {
    let (_tmp, base) = tree();
    let sha = fs::read_to_string(write_sums(&base, Algorithm::Sha256)).unwrap();
    let hex = ABC[3].1;
    assert_eq!(sha, format!("{hex}  abc.txt\n{hex}  sub dir/ñu.bin\n"));
    let sfv = fs::read_to_string(write_sums(&base, Algorithm::Crc32)).unwrap();
    assert_eq!(sfv, "abc.txt 352441C2\nsub dir/ñu.bin 352441C2\n");
}

#[test]
fn todos_los_formatos_se_escriben_y_se_verifican() {
    let (_tmp, base) = tree();
    for (algorithm, hex) in ABC {
        let sum_path = write_sums(&base, algorithm);
        assert!(
            fs::read_to_string(&sum_path)
                .unwrap()
                .to_lowercase()
                .contains(hex)
        );
        assert_eq!(
            verify(&sum_path),
            [
                ("abc.txt".to_string(), VerifyStatus::Ok),
                ("sub dir/ñu.bin".to_string(), VerifyStatus::Ok)
            ]
        );
    }
    let leftovers = fs::read_dir(&base)
        .unwrap()
        .filter(|e| {
            e.as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .ends_with(".duxpart")
        })
        .count();
    assert_eq!(leftovers, 0);
}

#[test]
fn verificar_detecta_el_fichero_alterado_y_el_que_falta() {
    let (_tmp, base) = tree();
    let sum_path = write_sums(&base, Algorithm::Sha256);
    fs::write(base.join("abc.txt"), "abd").unwrap();
    fs::remove_file(base.join("sub dir").join("ñu.bin")).unwrap();
    assert_eq!(
        verify(&sum_path),
        [
            ("abc.txt".to_string(), VerifyStatus::Mismatch),
            ("sub dir/ñu.bin".to_string(), VerifyStatus::Missing)
        ]
    );
}

#[test]
fn las_lineas_invalidas_y_los_comentarios_se_distinguen() {
    let (_tmp, base) = tree();
    let hex = ABC[1].1;
    let text = format!(
        "\u{feff}# comentario\r\n\r\n{} *abc.txt\r\nno es una suma\r\n{}  abc.txt\n{hex}abc.txt\n{hex}  \n",
        hex.to_uppercase(),
        &hex[..31]
    );
    let sum_path = base.join("lista.md5");
    fs::write(&sum_path, text).unwrap();
    let items = verify_sum_file(&sum_path, None, &no_cancel(), &mut |_| {}).unwrap();
    let got: Vec<(usize, &VerifyStatus)> = items.iter().map(|i| (i.line, &i.status)).collect();
    assert_eq!(
        got,
        [
            (3, &VerifyStatus::Ok),
            (4, &VerifyStatus::InvalidLine),
            (5, &VerifyStatus::InvalidLine),
            (6, &VerifyStatus::InvalidLine),
            (7, &VerifyStatus::InvalidLine)
        ]
    );
    assert_eq!(items[1].name, "no es una suma");
}

#[test]
fn un_sfv_admite_comentarios_y_nombres_con_espacios() {
    let (_tmp, base) = tree();
    let sum_path = base.join("lista.sfv");
    fs::write(&sum_path, "; generado por otro programa\r\nsub dir\\ñu.bin   352441c2\r\nabc.txt 00000000\r\nabc.txt 12345\r\n").unwrap();
    assert_eq!(
        verify(&sum_path),
        [
            ("sub dir\\ñu.bin".to_string(), VerifyStatus::Ok),
            ("abc.txt".to_string(), VerifyStatus::Mismatch),
            ("abc.txt 12345".to_string(), VerifyStatus::InvalidLine),
        ]
    );
}

#[test]
fn una_ruta_maliciosa_del_fichero_de_sumas_no_se_abre() {
    let (tmp, base) = tree();
    let secret = tmp.path().join("secreto.txt");
    fs::write(&secret, "abc").unwrap();
    let hex = ABC[3].1;
    let absolute = secret.to_string_lossy().into_owned();
    let lines = [
        "../secreto.txt".to_string(),
        "sub dir/../../secreto.txt".to_string(),
        "..\\secreto.txt".to_string(),
        absolute.clone(),
        "C:\\Windows\\win.ini".to_string(),
        "C:secreto.txt".to_string(),
        "\\\\servidor\\recurso\\f".to_string(),
        "abc.txt".to_string(),
    ];
    let text: String = lines
        .iter()
        .map(|name| format!("{hex}  {name}\n"))
        .collect();
    let sum_path = base.join("trampa.sha256");
    fs::write(&sum_path, text).unwrap();

    let got = verify(&sum_path);
    for (name, status) in &got[..7] {
        assert_eq!(status, &VerifyStatus::UnsafePath, "{name}");
    }
    assert_eq!(got[7], ("abc.txt".to_string(), VerifyStatus::Ok));
    assert_eq!(hash(&secret, &[Algorithm::Sha256])[0].hex, hex);
}

#[test]
fn las_rutas_relativas_seguras_se_normalizan() {
    assert_eq!(
        safe_relative_path("a/b.txt"),
        Some(Path::new("a").join("b.txt"))
    );
    assert_eq!(
        safe_relative_path("a\\b.txt"),
        Some(Path::new("a").join("b.txt"))
    );
    assert_eq!(
        safe_relative_path("./a//b.txt"),
        Some(Path::new("a").join("b.txt"))
    );
    assert_eq!(
        safe_relative_path("a..b/...c"),
        Some(Path::new("a..b").join("...c"))
    );
    for bad in [
        "",
        ".",
        "/",
        "/etc/passwd",
        "..",
        "a/..",
        "a/../b",
        "\\a",
        "c:/a",
        "a\0b",
    ] {
        assert_eq!(safe_relative_path(bad), None, "{bad:?}");
    }
}

#[test]
fn no_se_pisa_un_fichero_de_sumas_salvo_que_se_pida() {
    let (_tmp, base) = tree();
    let sum_path = base.join("sumas.md5");
    fs::write(&sum_path, "previo").unwrap();
    let files = [PathBuf::from("abc.txt")];
    let write = |overwrite| {
        write_sum_file(
            &sum_path,
            Algorithm::Md5,
            &base,
            &files,
            overwrite,
            &no_cancel(),
            &mut |_| {},
        )
    };
    assert_eq!(write(false), Err(ToolError::AlreadyExists));
    assert_eq!(fs::read_to_string(&sum_path).unwrap(), "previo");
    assert_eq!(write(true).unwrap().len(), 1);
    assert_eq!(
        fs::read_to_string(&sum_path).unwrap(),
        format!("{}  abc.txt\n", ABC[1].1)
    );
}

#[test]
fn no_se_escriben_sumas_de_ficheros_de_fuera_de_la_carpeta_base() {
    let (tmp, base) = tree();
    fs::write(tmp.path().join("fuera.txt"), "x").unwrap();
    let sum_path = base.join("sumas.md5");
    let write = |file: PathBuf| {
        write_sum_file(
            &sum_path,
            Algorithm::Md5,
            &base,
            &[file],
            false,
            &no_cancel(),
            &mut |_| {},
        )
    };
    assert_eq!(
        write(tmp.path().join("fuera.txt")),
        Err(ToolError::Invalid("outside_base"))
    );
    assert_eq!(
        write(PathBuf::from("../fuera.txt")),
        Err(ToolError::Invalid("outside_base"))
    );
    assert_eq!(
        write(PathBuf::from("no-existe.txt")),
        Err(ToolError::NotFound)
    );
    assert_eq!(
        write(PathBuf::from("sub dir")),
        Err(ToolError::Invalid("not_a_file"))
    );
    assert!(!sum_path.exists());
    assert_eq!(fs::read_dir(&base).unwrap().count(), 2);
}

#[test]
fn verificar_informa_del_progreso_y_se_puede_cancelar() {
    let (_tmp, base) = tree();
    fs::write(base.join("abc.txt"), vec![1u8; 700_000]).unwrap();
    let sum_path = write_sums(&base, Algorithm::Blake3);
    let mut seen = Vec::new();
    let items = verify_sum_file(&sum_path, Some(Algorithm::Blake3), &no_cancel(), &mut |p| {
        seen.push(*p)
    })
    .unwrap();
    assert!(items.iter().all(|i| i.status == VerifyStatus::Ok));
    let last = seen.last().unwrap();
    assert_eq!(
        (
            last.files_done,
            last.files_total,
            last.bytes_done,
            last.bytes_total
        ),
        (2, 2, 700_003, 700_003)
    );

    let cancel = no_cancel();
    let result = verify_sum_file(&sum_path, None, &cancel, &mut |p| {
        if p.bytes_done > 0 {
            cancel.store(true, Ordering::Relaxed);
        }
    });
    assert_eq!(result, Err(ToolError::Cancelled));
}

#[test]
fn un_formato_desconocido_o_una_carpeta_en_la_lista_no_rompen_la_verificacion() {
    let (_tmp, base) = tree();
    let unknown = base.join("sumas.txt");
    fs::write(&unknown, "x").unwrap();
    assert_eq!(
        verify_sum_file(&unknown, None, &no_cancel(), &mut |_| {}),
        Err(ToolError::Invalid("unknown_format"))
    );
    let sum_path = base.join("lista.md5");
    fs::write(&sum_path, format!("{}  sub dir\n", ABC[1].1)).unwrap();
    assert_eq!(
        verify(&sum_path),
        [(
            "sub dir".to_string(),
            VerifyStatus::Unreadable("not_a_file".into())
        )]
    );
}
