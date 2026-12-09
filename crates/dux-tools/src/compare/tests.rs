use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::*;

const T0: u64 = 1_700_000_000;

fn write(path: &Path, text: &str, secs: u64) {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(path, text).unwrap();
    let when: SystemTime = UNIX_EPOCH + Duration::from_secs(secs);
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(when)
        .unwrap();
}

struct Pair {
    _tmp: tempfile::TempDir,
    left: std::path::PathBuf,
    right: std::path::PathBuf,
}

fn pair() -> Pair {
    let tmp = tempfile::tempdir().unwrap();
    let (left, right) = (tmp.path().join("izq"), tmp.path().join("der"));
    fs::create_dir_all(&left).unwrap();
    fs::create_dir_all(&right).unwrap();
    Pair {
        _tmp: tmp,
        left,
        right,
    }
}

fn opts() -> CompareOptions {
    CompareOptions {
        case_insensitive_names: false,
        ..Default::default()
    }
}

fn run(p: &Pair, opts: &CompareOptions) -> CompareResult {
    compare_dirs(
        &p.left,
        &p.right,
        opts,
        &AtomicBool::new(false),
        &mut |_| {},
    )
    .unwrap()
}

fn classes(result: &CompareResult) -> Vec<(&str, Class)> {
    result
        .items
        .iter()
        .map(|i| (i.rel.as_str(), i.class))
        .collect()
}

fn class_of(p: &Pair, opts: &CompareOptions) -> Class {
    let result = run(p, opts);
    assert_eq!(result.items.len(), 1, "{:?}", result.items);
    result.items[0].class
}

#[test]
fn clasifica_cada_ruta_relativa_de_los_dos_arboles() {
    let p = pair();
    write(&p.left.join("solo_izq.txt"), "a", T0);
    write(&p.right.join("solo_der.txt"), "a", T0);
    write(&p.left.join("igual.txt"), "abc", T0);
    write(&p.right.join("igual.txt"), "abc", T0);
    write(&p.left.join("sub/izq_nuevo.txt"), "abc", T0 + 60);
    write(&p.right.join("sub/izq_nuevo.txt"), "ab", T0);
    write(&p.left.join("sub/der_nuevo.txt"), "abc", T0);
    write(&p.right.join("sub/der_nuevo.txt"), "abc", T0 + 60);
    write(&p.left.join("distinto.txt"), "abc", T0);
    write(&p.right.join("distinto.txt"), "abcd", T0);
    write(&p.left.join("tipo"), "fichero", T0);
    fs::create_dir(p.right.join("tipo")).unwrap();
    write(&p.right.join("tipo/dentro.txt"), "x", T0);

    let result = run(&p, &opts());
    assert_eq!(
        classes(&result),
        [
            ("distinto.txt", Class::Different),
            ("igual.txt", Class::Equal),
            ("solo_der.txt", Class::RightOnly),
            ("solo_izq.txt", Class::LeftOnly),
            ("sub/der_nuevo.txt", Class::RightNewer),
            ("sub/izq_nuevo.txt", Class::LeftNewer),
            ("tipo", Class::TypeMismatch),
        ]
    );
    assert!(result.errors.is_empty());
    let different = &result.items[0];
    assert_eq!(
        (
            different.left.as_ref().unwrap().size,
            different.right.as_ref().unwrap().size
        ),
        (3, 4)
    );
    assert_eq!(
        result.items[4].left.as_ref().unwrap().rel,
        Path::new("sub").join("der_nuevo.txt")
    );
}

#[test]
fn una_carpeta_de_un_solo_lado_sale_antes_que_su_contenido() {
    let p = pair();
    write(&p.left.join("nueva/a.txt"), "a", T0);
    write(&p.left.join("nueva/sub/b.txt"), "b", T0);
    fs::create_dir(p.right.join("vacia")).unwrap();
    let result = run(&p, &opts());
    assert_eq!(
        classes(&result),
        [
            ("nueva", Class::LeftOnly),
            ("nueva/a.txt", Class::LeftOnly),
            ("nueva/sub", Class::LeftOnly),
            ("nueva/sub/b.txt", Class::LeftOnly),
            ("vacia", Class::RightOnly),
        ]
    );
    assert_eq!(result.items[0].left.as_ref().unwrap().kind, EntryKind::Dir);
}

#[test]
fn sin_subcarpetas_solo_se_mira_el_primer_nivel() {
    let p = pair();
    write(&p.left.join("a.txt"), "a", T0);
    write(&p.left.join("sub/b.txt"), "b", T0);
    write(&p.right.join("sub/c.txt"), "c", T0);
    write(&p.left.join("solo/d.txt"), "d", T0);
    let result = run(
        &p,
        &CompareOptions {
            recursive: false,
            ..opts()
        },
    );
    assert_eq!(
        classes(&result),
        [("a.txt", Class::LeftOnly), ("solo", Class::LeftOnly)]
    );
}

#[test]
fn dos_segundos_de_diferencia_son_la_misma_fecha() {
    let p = pair();
    write(&p.left.join("f"), "abc", T0 + 2);
    write(&p.right.join("f"), "abc", T0);
    assert_eq!(class_of(&p, &opts()), Class::Equal);
    assert_eq!(
        class_of(
            &p,
            &CompareOptions {
                time_tolerance_secs: 0,
                ..opts()
            }
        ),
        Class::LeftNewer
    );
    write(&p.left.join("f"), "abc", T0 + 3);
    assert_eq!(class_of(&p, &opts()), Class::LeftNewer);
    write(&p.left.join("f"), "abc", T0 - 3);
    assert_eq!(class_of(&p, &opts()), Class::RightNewer);
}

#[test]
fn con_la_misma_fecha_y_distinto_tamano_son_distintos() {
    let p = pair();
    write(&p.left.join("f"), "abc", T0 + 1);
    write(&p.right.join("f"), "abcdef", T0);
    assert_eq!(class_of(&p, &opts()), Class::Different);
}

#[test]
fn una_hora_exacta_de_diferencia_se_puede_ignorar() {
    let p = pair();
    write(&p.left.join("f"), "abc", T0);
    write(&p.right.join("f"), "abc", T0 + 3600);
    let dst = CompareOptions {
        ignore_dst_hour: true,
        ..opts()
    };
    assert_eq!(class_of(&p, &opts()), Class::RightNewer);
    assert_eq!(class_of(&p, &dst), Class::Equal);
    write(&p.right.join("f"), "abc", T0 + 3602);
    assert_eq!(class_of(&p, &dst), Class::Equal);
    write(&p.right.join("f"), "abc", T0 - 3598);
    assert_eq!(class_of(&p, &dst), Class::Equal);
    write(&p.right.join("f"), "abc", T0 + 3603);
    assert_eq!(class_of(&p, &dst), Class::RightNewer);
    write(&p.right.join("f"), "abc", T0 + 7200);
    assert_eq!(class_of(&p, &dst), Class::RightNewer);
    write(&p.right.join("f"), "abc", T0 + 1800);
    assert_eq!(class_of(&p, &dst), Class::RightNewer);
}

#[test]
fn por_contenido_detecta_diferencias_que_tamano_y_fecha_no_ven() {
    let p = pair();
    let content = CompareOptions {
        method: CompareMethod::Content,
        ..opts()
    };
    write(&p.left.join("f"), "abcd", T0);
    write(&p.right.join("f"), "abXd", T0);
    assert_eq!(class_of(&p, &opts()), Class::Equal);
    assert_eq!(class_of(&p, &content), Class::Different);

    write(&p.right.join("f"), "abXd", T0 + 60);
    assert_eq!(class_of(&p, &content), Class::RightNewer);
    write(&p.right.join("f"), "abcd", T0 + 60);
    assert_eq!(class_of(&p, &opts()), Class::RightNewer);
    assert_eq!(class_of(&p, &content), Class::Equal);
    write(&p.right.join("f"), "abcde", T0);
    assert_eq!(class_of(&p, &content), Class::Different);
}

#[test]
fn la_comparacion_por_contenido_recorre_varios_bloques_e_informa_del_progreso() {
    let p = pair();
    let mut data = vec![7u8; 600_000];
    fs::write(p.left.join("grande"), &data).unwrap();
    fs::write(p.right.join("grande"), &data).unwrap();
    write(&p.left.join("otro"), "x", T0);
    let content = CompareOptions {
        method: CompareMethod::Content,
        ..opts()
    };
    let mut seen = Vec::new();
    let result = compare_dirs(
        &p.left,
        &p.right,
        &content,
        &AtomicBool::new(false),
        &mut |s| seen.push(*s),
    )
    .unwrap();
    assert_eq!(
        classes(&result),
        [("grande", Class::Equal), ("otro", Class::LeftOnly)]
    );
    let last = seen.last().unwrap();
    assert_eq!(
        (
            last.files_done,
            last.files_total,
            last.bytes_done,
            last.bytes_total
        ),
        (1, 1, 600_000, 600_000)
    );
    assert!(
        seen.iter()
            .filter(|s| s.bytes_done > 0 && s.bytes_done < 600_000)
            .count()
            >= 2
    );

    let last_byte = data.len() - 1;
    data[last_byte] = 8;
    fs::write(p.right.join("grande"), &data).unwrap();
    let cancel = AtomicBool::new(false);
    assert!(
        !files_equal(
            &p.left.join("grande"),
            &p.right.join("grande"),
            &cancel,
            &mut |_| {}
        )
        .unwrap()
    );
    assert!(
        files_equal(
            &p.left.join("grande"),
            &p.left.join("grande"),
            &cancel,
            &mut |_| {}
        )
        .unwrap()
    );
}

#[test]
fn la_comparacion_por_contenido_se_puede_cancelar() {
    let p = pair();
    fs::write(p.left.join("grande"), vec![1u8; 900_000]).unwrap();
    fs::write(p.right.join("grande"), vec![1u8; 900_000]).unwrap();
    let content = CompareOptions {
        method: CompareMethod::Content,
        ..opts()
    };
    let cancel = AtomicBool::new(false);
    let result = compare_dirs(&p.left, &p.right, &content, &cancel, &mut |s| {
        if s.bytes_done > 0 {
            cancel.store(true, Ordering::Relaxed);
        }
    });
    assert_eq!(result, Err(ToolError::Cancelled));
    let cancelled = AtomicBool::new(true);
    assert_eq!(
        compare_dirs(&p.left, &p.right, &opts(), &cancelled, &mut |_| {}),
        Err(ToolError::Cancelled)
    );
}

#[test]
fn los_nombres_se_emparejan_sin_distinguir_mayusculas_si_se_pide() {
    let p = pair();
    write(&p.left.join("Foto.JPG"), "abc", T0);
    write(&p.right.join("foto.jpg"), "abc", T0);
    write(&p.left.join("Sub/a.txt"), "a", T0);
    write(&p.right.join("sub/A.TXT"), "a", T0);
    let exact = run(&p, &opts());
    assert_eq!(
        exact
            .items
            .iter()
            .filter(|i| i.class == Class::Equal)
            .count(),
        0
    );
    assert_eq!(exact.items.len(), 6);

    let folded = run(
        &p,
        &CompareOptions {
            case_insensitive_names: true,
            ..opts()
        },
    );
    assert_eq!(
        classes(&folded),
        [("Foto.JPG", Class::Equal), ("Sub/a.txt", Class::Equal)]
    );
    assert_eq!(
        folded.items[1].right.as_ref().unwrap().rel,
        Path::new("sub").join("A.TXT")
    );
}

#[test]
fn con_nombres_que_solo_difieren_en_mayusculas_en_un_lado_gana_la_coincidencia_exacta() {
    let p = pair();
    write(&p.left.join("a.txt"), "1", T0);
    write(&p.left.join("A.txt"), "22", T0);
    write(&p.right.join("A.txt"), "22", T0);
    if fs::read_dir(&p.left).unwrap().count() != 2 {
        return;
    }
    let folded = run(
        &p,
        &CompareOptions {
            case_insensitive_names: true,
            ..opts()
        },
    );
    assert_eq!(
        classes(&folded),
        [("A.txt", Class::Equal), ("a.txt", Class::LeftOnly)]
    );
}

#[test]
fn la_mascara_filtra_ficheros_pero_no_impide_entrar_en_subcarpetas() {
    let p = pair();
    write(&p.left.join("a.txt"), "a", T0);
    write(&p.left.join("b.jpg"), "b", T0);
    write(&p.left.join("sub/c.TXT"), "c", T0);
    write(&p.left.join("sub/d.png"), "d", T0);
    write(&p.right.join("foto1.jpg"), "e", T0);
    let masked = |mask: &str, ci: bool| {
        let o = CompareOptions {
            include_mask: Some(mask.into()),
            case_insensitive_names: ci,
            ..opts()
        };
        run(&p, &o)
            .items
            .into_iter()
            .map(|i| i.rel)
            .collect::<Vec<_>>()
    };
    assert_eq!(masked("*.txt", false), ["a.txt"]);
    assert_eq!(masked("*.txt", true), ["a.txt", "sub/c.TXT"]);
    assert_eq!(
        masked("*.txt; *.png", true),
        ["a.txt", "sub/c.TXT", "sub/d.png"]
    );
    assert_eq!(masked("?.jpg", false), ["b.jpg"]);
    assert_eq!(masked("foto?.*", false), ["foto1.jpg"]);
    assert_eq!(masked("*.*", false).len(), 5);
    assert_eq!(masked(" ; ", false).len(), 6);
}

#[test]
fn los_comodines_no_se_disparan_con_patrones_patologicos() {
    assert!(wildcard_match("*a*b*c", "xxaxxbxxc", false));
    assert!(!wildcard_match("*a*b*c", "xxaxxbxx", false));
    assert!(wildcard_match("ñ?ñ*", "ñañdú", false));
    assert!(wildcard_match("*.TXT", "a.txt", true));
    assert!(!wildcard_match("*.TXT", "a.txt", false));
    assert!(
        wildcard_match("", "", false)
            && !wildcard_match("", "a", false)
            && wildcard_match("***", "", false)
    );
    assert!(!wildcard_match(&"*a".repeat(40), &"a".repeat(39), false));
    assert!(!wildcard_match(
        &format!("{}b", "a*".repeat(30)),
        &"a".repeat(5000),
        false
    ));
}

#[test]
fn los_ocultos_se_pueden_ignorar() {
    let p = pair();
    write(&p.left.join(".oculto"), "a", T0);
    write(&p.left.join(".git/config"), "a", T0);
    write(&p.left.join("visible"), "a", T0);
    assert_eq!(run(&p, &opts()).items.len(), 4);
    let result = run(
        &p,
        &CompareOptions {
            ignore_hidden: true,
            ..opts()
        },
    );
    assert_eq!(classes(&result), [("visible", Class::LeftOnly)]);
}

#[cfg(unix)]
#[test]
fn un_enlace_no_se_sigue() {
    use std::os::unix::fs::symlink;
    let p = pair();
    let outside = p.left.parent().unwrap().join("fuera");
    write(&outside.join("secreto.txt"), "s", T0);
    symlink(&outside, p.left.join("enlace")).unwrap();
    symlink(&outside, p.right.join("enlace")).unwrap();
    symlink("a", p.left.join("distinto")).unwrap();
    symlink("b", p.right.join("distinto")).unwrap();
    symlink(&outside, p.left.join("mezcla")).unwrap();
    fs::create_dir(p.right.join("mezcla")).unwrap();

    let content = CompareOptions {
        method: CompareMethod::Content,
        ..opts()
    };
    let result = run(&p, &content);
    assert!(result.items.iter().all(|i| !i.rel.contains("secreto")));
    assert_eq!(result.items.len(), 3);
    let by_name = |name: &str| result.items.iter().find(|i| i.rel == name).unwrap();
    assert_eq!(by_name("enlace").class, Class::Equal);
    assert_eq!(
        by_name("enlace").left.as_ref().unwrap().kind,
        EntryKind::Symlink
    );
    assert_ne!(by_name("distinto").class, Class::Equal);
    assert_eq!(by_name("mezcla").class, Class::TypeMismatch);
}

#[cfg(unix)]
#[test]
fn una_carpeta_ilegible_se_anota_y_su_contenido_no_se_da_por_ausente() {
    use std::os::unix::fs::PermissionsExt;
    let p = pair();
    write(&p.left.join("sub/a.txt"), "a", T0);
    write(&p.right.join("sub/a.txt"), "a", T0);
    write(&p.right.join("sub/b.txt"), "b", T0);
    write(&p.left.join("ok.txt"), "a", T0);
    let locked = p.left.join("sub");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let readable_anyway = fs::read_dir(&locked).is_ok();
    let result = run(&p, &opts());
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    if readable_anyway {
        return;
    }
    assert_eq!(classes(&result), [("ok.txt", Class::LeftOnly)]);
    assert_eq!(result.errors.len(), 1);
    assert_eq!(result.errors[0].code, "permission_denied");
}

#[test]
fn las_raices_deben_ser_carpetas_existentes() {
    let p = pair();
    write(&p.left.join("f"), "a", T0);
    let cancel = AtomicBool::new(false);
    assert_eq!(
        compare_dirs(&p.left.join("no"), &p.right, &opts(), &cancel, &mut |_| {}),
        Err(ToolError::NotFound)
    );
    assert_eq!(
        compare_dirs(&p.left, &p.left.join("f"), &opts(), &cancel, &mut |_| {}),
        Err(ToolError::Invalid("not_a_directory"))
    );
}

#[test]
fn hay_un_tope_de_elementos() {
    let p = pair();
    for i in 0..5 {
        write(&p.left.join(format!("f{i}")), "a", T0);
    }
    let limited = CompareOptions {
        max_entries: 4,
        ..opts()
    };
    assert_eq!(
        compare_dirs(
            &p.left,
            &p.right,
            &limited,
            &AtomicBool::new(false),
            &mut |_| {}
        ),
        Err(ToolError::Invalid("too_many_entries"))
    );
    assert_eq!(
        run(
            &p,
            &CompareOptions {
                max_entries: 5,
                ..opts()
            }
        )
        .items
        .len(),
        5
    );
}

#[test]
fn comparar_no_modifica_ninguno_de_los_dos_arboles() {
    let p = pair();
    write(&p.left.join("a"), "1", T0);
    write(&p.right.join("a"), "22", T0 + 100);
    run(
        &p,
        &CompareOptions {
            method: CompareMethod::Content,
            ..opts()
        },
    );
    assert_eq!(fs::read_to_string(p.left.join("a")).unwrap(), "1");
    assert_eq!(
        fs::metadata(p.right.join("a")).unwrap().modified().unwrap(),
        UNIX_EPOCH + Duration::from_secs(T0 + 100)
    );
    assert_eq!(
        fs::read_dir(&p.left).unwrap().count() + fs::read_dir(&p.right).unwrap().count(),
        2
    );
}
