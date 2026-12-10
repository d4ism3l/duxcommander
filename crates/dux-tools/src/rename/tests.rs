use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::*;

fn file(path: &str) -> RenameEntry {
    RenameEntry {
        path: PathBuf::from(path),
        is_dir: false,
        modified: None,
    }
}

fn rules(name: &str, ext: &str) -> RenameRules {
    RenameRules {
        name_template: name.into(),
        ext_template: ext.into(),
        case_insensitive_fs: false,
        ..Default::default()
    }
}

fn preview(entries: &[RenameEntry], rules: &RenameRules) -> Vec<PlanItem> {
    plan_with(entries, rules, &|_| false).unwrap()
}

fn new_names(paths: &[&str], rules: &RenameRules) -> Vec<String> {
    let entries: Vec<RenameEntry> = paths.iter().map(|p| file(p)).collect();
    preview(&entries, rules)
        .into_iter()
        .map(|i| i.new_name)
        .collect()
}

fn one(path: &str, name: &str, ext: &str) -> String {
    new_names(&[path], &rules(name, ext)).remove(0)
}

fn statuses(items: &[PlanItem]) -> Vec<PlanStatus> {
    items.iter().map(|i| i.status).collect()
}

fn touch(dir: &Path, name: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, name).unwrap();
    path
}

fn listing(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn disk_plan(dir: &Path, pairs: &[(&str, &str)]) -> Vec<PlanItem> {
    pairs
        .iter()
        .map(|(from, to)| PlanItem {
            from: dir.join(from),
            to: dir.join(to),
            new_name: to.to_string(),
            status: PlanStatus::Ok,
        })
        .collect()
}

fn run(plan: &[PlanItem]) -> ApplyResult {
    apply(plan, &AtomicBool::new(false), &mut |_| {})
}

#[test]
fn la_plantilla_por_defecto_no_cambia_el_nombre() {
    let items = preview(
        &[file("/d/informe.final.txt"), file("/d/LEEME")],
        &rules("[N]", "[E]"),
    );
    assert_eq!(
        statuses(&items),
        [PlanStatus::Unchanged, PlanStatus::Unchanged]
    );
    assert_eq!(items[0].to, items[0].from);
}

#[test]
fn los_rangos_cuentan_caracteres_unicode_y_no_bytes() {
    assert_eq!(one("/d/ñandú café.txt", "[N1-5]", "[E]"), "ñandú.txt");
    assert_eq!(one("/d/ñandú café.txt", "[N7-]", "[E]"), "café.txt");
    assert_eq!(one("/d/ñandú café.txt", "[N-3]", "[E]"), "afé.txt");
    assert_eq!(one("/d/日本語のファイル.txt", "[N2-3]", "[E]"), "本語.txt");
    assert_eq!(one("/d/ñandú.txt", "[N1]", "[E]"), "ñ.txt");
}

#[test]
fn los_rangos_desde_el_final_y_por_longitud_siguen_a_total_commander() {
    assert_eq!(one("/d/abcdefgh.txt", "[N-5-]", ""), "defgh");
    assert_eq!(one("/d/abcdefgh.txt", "[N-5-3]", ""), "def");
    assert_eq!(one("/d/abcdefgh.txt", "[N2--2]", ""), "bcdefg");
    assert_eq!(one("/d/abcdefgh.txt", "[N3,2]", ""), "cd");
    assert_eq!(one("/d/abcdefgh.txt", "x[N20-30]", ""), "x");
    assert_eq!(one("/d/abcdefgh.txt", "[N6-99]", ""), "fgh");
}

#[test]
fn la_extension_y_la_carpeta_padre_tienen_marcador() {
    assert_eq!(
        one("/fotos/Verano 2024/img.jpeg", "[P] - [N]", "[E1-3]"),
        "Verano 2024 - img.jpe"
    );
    assert_eq!(one("/d/archivo.tar.gz", "[E]", "[N]"), "gz.archivo.tar");
}

#[test]
fn una_carpeta_no_tiene_extension() {
    let entry = RenameEntry {
        path: "/d/v1.2".into(),
        is_dir: true,
        modified: None,
    };
    assert_eq!(
        preview(&[entry], &rules("[N]_[E]", ""))[0].new_name,
        "v1.2_"
    );
}

#[test]
fn un_fichero_oculto_sin_extension_es_todo_nombre() {
    assert_eq!(one("/d/.bashrc", "[N]x", "[E]"), ".bashrcx");
}

#[test]
fn los_corchetes_literales_se_escriben_doblados() {
    assert_eq!(one("/d/a.txt", "[[][N][]]", "[E]"), "[a].txt");
    assert_eq!(one("/d/a.txt", "x]y", ""), "x]y");
}

#[test]
fn el_contador_usa_inicio_paso_y_ancho_configurados() {
    let mut r = rules("[N]_[C]", "[E]");
    r.counter = Counter {
        start: 5,
        step: 10,
        digits: 3,
    };
    assert_eq!(
        new_names(&["/d/a.txt", "/d/b.txt", "/d/c.txt"], &r),
        ["a_005.txt", "b_015.txt", "c_025.txt"]
    );
}

#[test]
fn el_contador_admite_ancho_inicio_y_paso_en_el_marcador() {
    let paths = ["/d/a.txt", "/d/b.txt", "/d/c.txt"];
    assert_eq!(
        new_names(&paths, &rules("[C:3]", "")),
        ["001", "002", "003"]
    );
    assert_eq!(
        new_names(&paths, &rules("[C10+5:4]", "")),
        ["0010", "0015", "0020"]
    );
    assert_eq!(new_names(&paths, &rules("[C3-1]", "")), ["3", "2", "1"]);
    assert_eq!(
        new_names(&paths, &rules("[C1-1:2]", "")),
        ["01", "00", "-01"]
    );
}

#[test]
fn la_fecha_de_modificacion_se_desglosa_con_el_desfase_indicado() {
    let modified = Some(UNIX_EPOCH + Duration::from_secs(1_700_000_000));
    let entry = RenameEntry {
        path: "/d/a.txt".into(),
        is_dir: false,
        modified,
    };
    let mut r = rules("[YMD]_[Y]-[M]-[D]_[h][m][s]_[y]", "");
    assert_eq!(
        preview(std::slice::from_ref(&entry), &r)[0].new_name,
        "20231114_2023-11-14_221320_23"
    );
    r.utc_offset_secs = 2 * 3600;
    assert_eq!(
        preview(std::slice::from_ref(&entry), &r)[0].new_name,
        "20231115_2023-11-15_001320_23"
    );
}

#[test]
fn las_fechas_bisiestas_y_anteriores_a_1970_se_calculan_bien() {
    let at = |secs: i64| {
        let modified = if secs >= 0 {
            UNIX_EPOCH + Duration::from_secs(secs as u64)
        } else {
            UNIX_EPOCH - Duration::from_secs((-secs) as u64)
        };
        let entry = RenameEntry {
            path: "/d/a".into(),
            is_dir: false,
            modified: Some(modified),
        };
        preview(&[entry], &rules("[YMD][hms]", ""))[0]
            .new_name
            .clone()
    };
    assert_eq!(at(0), "19700101000000");
    assert_eq!(at(951_782_400), "20000229000000");
    assert_eq!(at(1_709_251_199), "20240229235959");
    assert_eq!(at(-1), "19691231235959");
}

#[test]
fn sin_fecha_los_marcadores_de_fecha_quedan_vacios() {
    assert_eq!(one("/d/a.txt", "[N][YMD]", "[E]"), "a.txt");
}

#[test]
fn una_plantilla_mal_formada_se_rechaza() {
    for template in ["[N", "[X]", "[N0]", "[Na-b]", "[C:0]", "[C1+]", "[]"] {
        let result = plan_with(&[file("/d/a.txt")], &rules(template, "[E]"), &|_| false);
        assert_eq!(
            result,
            Err(ToolError::Invalid("invalid_template")),
            "{template}"
        );
    }
}

fn replaced(path: &str, search: &str, replace: &str, regex: bool, case_sensitive: bool) -> String {
    let mut r = rules("[N]", "[E]");
    r.search_replace = Some(SearchReplace {
        search: search.into(),
        replace: replace.into(),
        regex,
        case_sensitive,
        ..Default::default()
    });
    new_names(&[path], &r).remove(0)
}

#[test]
fn buscar_y_reemplazar_literal_respeta_o_ignora_mayusculas() {
    assert_eq!(
        replaced("/d/Foto foto.JPG", "foto", "img", false, true),
        "Foto img.JPG"
    );
    assert_eq!(
        replaced("/d/Foto foto.JPG", "foto", "img", false, false),
        "img img.JPG"
    );
    assert_eq!(
        replaced("/d/a.b(1).txt", ".b(1)", "$1", false, true),
        "a$1.txt"
    );
}

#[test]
fn varias_parejas_separadas_por_barra_se_aplican_en_orden() {
    assert_eq!(
        replaced("/d/müßig über.txt", "ü|ß", "ue|ss", false, true),
        "muessig ueber.txt"
    );
    assert_eq!(
        replaced("/d/a_b-c.txt", "_|-", " ", false, true),
        "a b c.txt"
    );
    assert_eq!(
        replaced("/d/a_b-c.txt", "_|-|c", "1|2", false, true),
        "a1b2.txt"
    );
}

#[test]
fn el_reemplazo_con_regex_usa_grupos() {
    assert_eq!(
        replaced(
            "/d/2024-03-15 acta.txt",
            r"(\d{4})-(\d{2})-(\d{2})",
            "$3.$2.$1",
            true,
            true
        ),
        "15.03.2024 acta.txt"
    );
    assert_eq!(
        replaced("/d/img12.png", r"(\d+)", "$1b", true, true),
        "img12b.png"
    );
    assert_eq!(replaced("/d/IMG_1.png", "img_|x", "", true, false), "1.png");
    assert_eq!(replaced("/d/a.txt", "a", "5$", true, true), "5$.txt");
}

#[test]
fn una_regex_invalida_se_rechaza() {
    let mut r = rules("[N]", "[E]");
    r.search_replace = Some(SearchReplace {
        search: "(".into(),
        replace: String::new(),
        regex: true,
        case_sensitive: true,
        ..Default::default()
    });
    assert_eq!(
        plan_with(&[file("/d/a.txt")], &r, &|_| false),
        Err(ToolError::Invalid("invalid_regex"))
    );
}

#[test]
fn el_cambio_de_mayusculas_tiene_cinco_modos() {
    let with = |case| {
        let mut r = rules("[N]", "[E]");
        r.case = case;
        new_names(&["/d/mi ÁRBOL-genealógico.TxT"], &r).remove(0)
    };
    assert_eq!(with(CaseMode::Unchanged), "mi ÁRBOL-genealógico.TxT");
    assert_eq!(with(CaseMode::Lower), "mi árbol-genealógico.txt");
    assert_eq!(with(CaseMode::Upper), "MI ÁRBOL-GENEALÓGICO.TXT");
    assert_eq!(with(CaseMode::FirstOfEachWord), "Mi Árbol-Genealógico.TxT");
    assert_eq!(with(CaseMode::FirstLetter), "Mi árbol-genealógico.TxT");
}

#[test]
fn los_nombres_resultantes_invalidos_se_marcan() {
    let status = |name: &str| preview(&[file("/d/a.txt")], &rules(name, ""))[0].status;
    assert_eq!(status(""), PlanStatus::Invalid(InvalidReason::Empty));
    assert_eq!(
        status("sub/[N]"),
        PlanStatus::Invalid(InvalidReason::Separator)
    );
    assert_eq!(
        status("sub\\[N]"),
        PlanStatus::Invalid(InvalidReason::Separator)
    );
    assert_eq!(status(".."), PlanStatus::Invalid(InvalidReason::DotName));
    assert_eq!(status("nul"), PlanStatus::Invalid(InvalidReason::Reserved));
    assert_eq!(
        status("COM1.txt"),
        PlanStatus::Invalid(InvalidReason::Reserved)
    );
    assert_eq!(
        status("a\tb"),
        PlanStatus::Invalid(InvalidReason::ControlChar)
    );
    assert_eq!(
        status(&"ñ".repeat(128)),
        PlanStatus::Invalid(InvalidReason::TooLong)
    );
    assert_eq!(status(&"a".repeat(255)), PlanStatus::Ok);
    assert_eq!(status("COM10"), PlanStatus::Ok);
    let invalid = &preview(&[file("/d/a.txt")], &rules("x/[N]", ""))[0];
    assert_eq!(
        (invalid.to.as_path(), invalid.new_name.as_str()),
        (Path::new("/d/a.txt"), "x/a")
    );
}

#[test]
fn dos_resultados_iguales_chocan_entre_si() {
    let items = preview(
        &[file("/d/a1.txt"), file("/d/a2.txt"), file("/d/b.txt")],
        &rules("[N1]", "[E]"),
    );
    assert_eq!(
        statuses(&items),
        [
            PlanStatus::CollidesInBatch,
            PlanStatus::CollidesInBatch,
            PlanStatus::Unchanged
        ]
    );
}

#[test]
fn el_mismo_nombre_en_carpetas_distintas_no_choca() {
    let items = preview(
        &[file("/d/a1.txt"), file("/e/a2.txt")],
        &rules("[N1]", "[E]"),
    );
    assert_eq!(statuses(&items), [PlanStatus::Ok, PlanStatus::Ok]);
}

#[test]
fn un_resultado_choca_con_un_fichero_ajeno_al_lote() {
    let taken = |p: &Path| p == Path::new("/d/x.txt");
    let mut r = rules("[N]", "[E]");
    r.search_replace = Some(SearchReplace {
        search: "a|b".into(),
        replace: "x|y".into(),
        regex: false,
        case_sensitive: true,
        ..Default::default()
    });
    let items = plan_with(&[file("/d/a.txt"), file("/d/b.txt")], &r, &taken).unwrap();
    assert_eq!(
        statuses(&items),
        [PlanStatus::CollidesWithExisting, PlanStatus::Ok]
    );
}

#[test]
fn el_nombre_que_libera_otro_elemento_del_lote_no_es_colision() {
    let mut r = rules("[N]", "[E]");
    r.search_replace = Some(SearchReplace {
        search: "^(.)".into(),
        replace: "$1$1".into(),
        regex: true,
        case_sensitive: true,
        ..Default::default()
    });
    let items = plan_with(&[file("/d/a.txt"), file("/d/aa.txt")], &r, &|_| true).unwrap();
    assert_eq!(items[0].to, Path::new("/d/aa.txt"));
    assert_eq!(
        statuses(&items),
        [
            PlanStatus::CollidesInBatch,
            PlanStatus::CollidesWithExisting
        ]
    );
    let items = plan_with(&[file("/d/a.txt"), file("/d/aa.txt")], &r, &|p| {
        p != Path::new("/d/aaa.txt")
    })
    .unwrap();
    assert_eq!(statuses(&items), [PlanStatus::Ok, PlanStatus::Ok]);
}

#[test]
fn el_nombre_de_un_elemento_que_no_se_mueve_sigue_ocupado() {
    let items = preview(
        &[file("/d/ab.txt"), file("/d/a.txt")],
        &rules("[N1]", "[E]"),
    );
    assert_eq!(
        statuses(&items),
        [PlanStatus::CollidesInBatch, PlanStatus::Unchanged]
    );

    let mut r = rules("[N]", "[E]");
    r.search_replace = Some(SearchReplace {
        search: r"^c\.txt$".into(),
        replace: "b.txt".into(),
        regex: true,
        case_sensitive: true,
        ..Default::default()
    });
    let blocked = plan_with(&[file("/d/c.txt"), file("/d/b.txt")], &r, &|_| true).unwrap();
    assert_eq!(
        statuses(&blocked),
        [PlanStatus::CollidesInBatch, PlanStatus::Unchanged]
    );
}

#[test]
fn en_un_sistema_que_no_distingue_mayusculas_chocan_los_nombres_que_solo_difieren_en_eso() {
    let mut r = rules("[N1]", "[E]");
    let entries = [file("/d/Ab.txt"), file("/d/aC.TXT")];
    assert_eq!(
        statuses(&preview(&entries, &r)),
        [PlanStatus::Ok, PlanStatus::Ok]
    );
    r.case_insensitive_fs = true;
    assert_eq!(
        statuses(&preview(&entries, &r)),
        [PlanStatus::CollidesInBatch, PlanStatus::CollidesInBatch]
    );

    let mut upper = rules("[N]", "[E]");
    upper.case = CaseMode::Upper;
    upper.case_insensitive_fs = true;
    let only_case = plan_with(&[file("/d/a.txt")], &upper, &|_| true).unwrap();
    assert_eq!(only_case[0].status, PlanStatus::Ok);
}

#[test]
fn un_origen_repetido_o_sin_nombre_utf8_se_marca() {
    let items = preview(
        &[file("/d/a.txt"), file("/d/a.txt"), file("/")],
        &rules("x[N]", "[E]"),
    );
    assert_eq!(
        statuses(&items),
        [
            PlanStatus::Ok,
            PlanStatus::Invalid(InvalidReason::DuplicateSource),
            PlanStatus::Invalid(InvalidReason::UnsupportedSource)
        ]
    );
}

#[test]
fn la_vista_previa_no_toca_el_disco_y_ve_los_ficheros_existentes() {
    let tmp = tempfile::tempdir().unwrap();
    let a = touch(tmp.path(), "a.txt");
    touch(tmp.path(), "nuevo.txt");
    let entry = RenameEntry::from_path(&a).unwrap();
    assert!(!entry.is_dir && entry.modified.is_some());
    let items = plan(&[entry], &rules("nuevo", "[E]")).unwrap();
    assert_eq!(items[0].status, PlanStatus::CollidesWithExisting);
    assert_eq!(listing(tmp.path()), ["a.txt", "nuevo.txt"]);
}

#[test]
fn el_plan_se_serializa() {
    let items = preview(&[file("/d/a.txt"), file("/d/b.txt")], &rules("[N]/", "[E]"));
    let json = serde_json::to_string(&items).unwrap();
    assert!(
        json.contains(r#""status":{"invalid":"separator"}"#),
        "{json}"
    );
    assert_eq!(serde_json::from_str::<Vec<PlanItem>>(&json).unwrap(), items);
}

#[test]
fn aplicar_renombra_y_deshacer_restaura() {
    let tmp = tempfile::tempdir().unwrap();
    let entries = [touch(tmp.path(), "uno.txt"), touch(tmp.path(), "dos.txt")]
        .map(|p| RenameEntry::from_path(&p).unwrap());
    let items = plan(&entries, &rules("[C:2] [N]", "[E]")).unwrap();
    let mut seen = Vec::new();
    let result = apply(&items, &AtomicBool::new(false), &mut |p| {
        seen.push((p.files_done, p.files_total))
    });
    assert_eq!(
        (
            result.renamed,
            result.skipped,
            result.cancelled,
            &result.error
        ),
        (2, 0, false, &None)
    );
    assert_eq!(listing(tmp.path()), ["01 uno.txt", "02 dos.txt"]);
    assert_eq!(seen.last(), Some(&(2, 2)));

    let undone = undo(&result.undo);
    assert_eq!((undone.undone, undone.error), (2, None));
    assert_eq!(listing(tmp.path()), ["dos.txt", "uno.txt"]);
    assert_eq!(
        fs::read_to_string(tmp.path().join("uno.txt")).unwrap(),
        "uno.txt"
    );
}

#[test]
fn un_intercambio_de_nombres_se_resuelve_con_un_temporal() {
    let tmp = tempfile::tempdir().unwrap();
    touch(tmp.path(), "a");
    touch(tmp.path(), "b");
    let result = run(&disk_plan(tmp.path(), &[("a", "b"), ("b", "a")]));
    assert_eq!((result.renamed, &result.error), (2, &None));
    assert_eq!(listing(tmp.path()), ["a", "b"]);
    assert_eq!(fs::read_to_string(tmp.path().join("a")).unwrap(), "b");
    assert_eq!(fs::read_to_string(tmp.path().join("b")).unwrap(), "a");
    assert_eq!(result.undo.steps.len(), 3);

    assert_eq!(undo(&result.undo).undone, 3);
    assert_eq!(fs::read_to_string(tmp.path().join("a")).unwrap(), "a");
    assert_eq!(fs::read_to_string(tmp.path().join("b")).unwrap(), "b");
    assert_eq!(listing(tmp.path()), ["a", "b"]);
}

#[test]
fn un_ciclo_de_tres_y_una_cadena_se_ejecutan_en_orden_seguro() {
    let tmp = tempfile::tempdir().unwrap();
    for name in ["a", "b", "c", "1", "2", "3"] {
        touch(tmp.path(), name);
    }
    let pairs = [
        ("a", "b"),
        ("b", "c"),
        ("c", "a"),
        ("1", "2"),
        ("2", "3"),
        ("3", "4"),
    ];
    let result = run(&disk_plan(tmp.path(), &pairs));
    assert_eq!((result.renamed, &result.error), (6, &None));
    assert_eq!(listing(tmp.path()), ["2", "3", "4", "a", "b", "c"]);
    for (from, to) in pairs {
        assert_eq!(fs::read_to_string(tmp.path().join(to)).unwrap(), from);
    }
    assert_eq!(result.undo.steps.len(), 7);
}

#[test]
fn el_plan_de_un_intercambio_sale_correcto_de_la_vista_previa() {
    let tmp = tempfile::tempdir().unwrap();
    let entries = [touch(tmp.path(), "ab.txt"), touch(tmp.path(), "ba.txt")]
        .map(|p| RenameEntry::from_path(&p).unwrap());
    let mut r = rules("[N]", "[E]");
    r.search_replace = Some(SearchReplace {
        search: "^(a)(b)|^(b)(a)".into(),
        replace: "$2$1$4$3".into(),
        regex: true,
        case_sensitive: true,
        ..Default::default()
    });
    let items = plan(&entries, &r).unwrap();
    assert_eq!(statuses(&items), [PlanStatus::Ok, PlanStatus::Ok]);
    assert_eq!(run(&items).renamed, 2);
    assert_eq!(listing(tmp.path()), ["ab.txt", "ba.txt"]);
    assert_eq!(
        fs::read_to_string(tmp.path().join("ab.txt")).unwrap(),
        "ba.txt"
    );
}

#[test]
fn nunca_se_pisa_un_fichero_que_aparece_despues_de_la_vista_previa() {
    let tmp = tempfile::tempdir().unwrap();
    touch(tmp.path(), "a");
    touch(tmp.path(), "b");
    let items = disk_plan(tmp.path(), &[("a", "x"), ("b", "y")]);
    fs::write(tmp.path().join("y"), "intruso").unwrap();

    let result = run(&items);
    assert_eq!(result.renamed, 1);
    assert_eq!(
        result.error.as_ref().map(|e| e.code.as_str()),
        Some("already_exists")
    );
    assert_eq!(fs::read_to_string(tmp.path().join("y")).unwrap(), "intruso");
    assert_eq!(listing(tmp.path()), ["b", "x", "y"]);

    assert_eq!(undo(&result.undo).undone, 1);
    assert_eq!(listing(tmp.path()), ["a", "b", "y"]);
}

#[test]
fn un_origen_que_falta_detiene_el_trabajo_y_lo_hecho_se_deshace() {
    let tmp = tempfile::tempdir().unwrap();
    touch(tmp.path(), "a");
    touch(tmp.path(), "b");
    let items = disk_plan(tmp.path(), &[("a", "x"), ("falta", "z"), ("b", "y")]);
    let result = run(&items);
    assert_eq!(result.renamed, 1);
    assert_eq!(
        result.error.as_ref().map(|e| e.code.as_str()),
        Some("not_found")
    );
    assert_eq!(listing(tmp.path()), ["b", "x"]);
    let undone = undo(&result.undo);
    assert_eq!((undone.undone, undone.error), (1, None));
    assert_eq!(listing(tmp.path()), ["a", "b"]);
}

#[test]
fn solo_se_ejecutan_los_elementos_correctos_del_plan() {
    let tmp = tempfile::tempdir().unwrap();
    touch(tmp.path(), "a");
    touch(tmp.path(), "b");
    let mut items = disk_plan(tmp.path(), &[("a", "x"), ("b", "y")]);
    items[1].status = PlanStatus::CollidesWithExisting;
    let result = run(&items);
    assert_eq!((result.renamed, result.skipped), (1, 1));
    assert_eq!(listing(tmp.path()), ["b", "x"]);
}

#[test]
fn un_plan_que_saca_ficheros_de_su_carpeta_no_se_ejecuta() {
    let tmp = tempfile::tempdir().unwrap();
    let sub = tmp.path().join("sub");
    fs::create_dir(&sub).unwrap();
    touch(&sub, "a");
    touch(&sub, "b");
    let escape = |to: PathBuf| {
        let mut items = disk_plan(&sub, &[("a", "x")]);
        items.push(PlanItem {
            from: sub.join("b"),
            to,
            new_name: String::new(),
            status: PlanStatus::Ok,
        });
        run(&items)
    };
    for to in [
        tmp.path().join("fuera"),
        sub.join("..").join("fuera"),
        sub.join("nul"),
        sub.join("b"),
    ] {
        let result = escape(to);
        assert_eq!(
            result.error.map(|e| e.code),
            Some("invalid_plan".to_string())
        );
        assert_eq!((result.renamed, result.undo.steps.len()), (0, 0));
    }
    let duplicated = run(&disk_plan(&sub, &[("a", "x"), ("b", "x")]));
    assert_eq!(
        duplicated.error.map(|e| e.code),
        Some("invalid_plan".to_string())
    );
    assert_eq!(listing(&sub), ["a", "b"]);
    assert_eq!(listing(tmp.path()), ["sub"]);
}

#[test]
fn cancelar_detiene_el_trabajo_y_deja_registro_de_lo_hecho() {
    let tmp = tempfile::tempdir().unwrap();
    for name in ["a", "b", "c"] {
        touch(tmp.path(), name);
    }
    let cancel = AtomicBool::new(false);
    let items = disk_plan(tmp.path(), &[("a", "x"), ("b", "y"), ("c", "z")]);
    let result = apply(&items, &cancel, &mut |p| {
        if p.files_done == 1 {
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    });
    assert!(result.cancelled);
    assert_eq!((result.renamed, result.undo.steps.len()), (1, 1));
    assert_eq!(listing(tmp.path()), ["b", "c", "x"]);
}

#[test]
fn deshacer_no_pisa_un_fichero_nuevo_y_devuelve_lo_pendiente() {
    let tmp = tempfile::tempdir().unwrap();
    touch(tmp.path(), "a");
    touch(tmp.path(), "b");
    let result = run(&disk_plan(tmp.path(), &[("a", "x"), ("b", "y")]));
    fs::write(tmp.path().join("a"), "nuevo").unwrap();

    let undone = undo(&result.undo);
    assert_eq!(undone.undone, 1);
    assert_eq!(
        undone.error.map(|e| e.code),
        Some("already_exists".to_string())
    );
    assert_eq!(undone.remaining.steps.len(), 1);
    assert_eq!(fs::read_to_string(tmp.path().join("a")).unwrap(), "nuevo");
    assert_eq!(listing(tmp.path()), ["a", "b", "x"]);
}

#[test]
fn cambiar_solo_las_mayusculas_de_un_nombre_funciona() {
    let tmp = tempfile::tempdir().unwrap();
    let entry = RenameEntry::from_path(&touch(tmp.path(), "leeme.txt")).unwrap();
    let mut r = rules("[N]", "[E]");
    r.case = CaseMode::Upper;
    let items = plan(&[entry], &r).unwrap();
    assert_eq!(run(&items).renamed, 1);
    assert_eq!(listing(tmp.path()), ["LEEME.TXT"]);
}

#[test]
fn renombrar_carpetas_conserva_su_contenido() {
    let tmp = tempfile::tempdir().unwrap();
    for name in ["uno", "dos"] {
        fs::create_dir(tmp.path().join(name)).unwrap();
        touch(&tmp.path().join(name), "dentro.txt");
    }
    let result = run(&disk_plan(tmp.path(), &[("uno", "dos"), ("dos", "uno")]));
    assert_eq!((result.renamed, &result.error), (2, &None));
    assert_eq!(listing(&tmp.path().join("uno")), ["dentro.txt"]);
    assert_eq!(listing(tmp.path()), ["dos", "uno"]);
}

#[cfg(unix)]
#[test]
fn un_enlace_simbolico_se_renombra_como_enlace() {
    let tmp = tempfile::tempdir().unwrap();
    touch(tmp.path(), "real");
    std::os::unix::fs::symlink("real", tmp.path().join("enlace")).unwrap();
    std::os::unix::fs::symlink("no-existe", tmp.path().join("roto")).unwrap();
    let result = run(&disk_plan(
        tmp.path(),
        &[("enlace", "otro"), ("real", "roto")],
    ));
    assert_eq!(result.renamed, 1);
    assert_eq!(
        result.error.map(|e| e.code),
        Some("already_exists".to_string())
    );
    assert!(
        fs::symlink_metadata(tmp.path().join("otro"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(listing(tmp.path()), ["otro", "real", "roto"]);
}

#[test]
fn la_fecha_de_un_fichero_real_entra_en_el_nombre() {
    let tmp = tempfile::tempdir().unwrap();
    let path = touch(tmp.path(), "a.txt");
    let when: SystemTime = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(when)
        .unwrap();
    let items = plan(
        &[RenameEntry::from_path(&path).unwrap()],
        &rules("[N]_[YMD]", "[E]"),
    )
    .unwrap();
    assert_eq!(items[0].new_name, "a_20231114.txt");
}

#[test]
fn el_abuelo_y_las_mayusculas_dentro_de_la_plantilla() {
    assert_eq!(one("/fotos/2024/Verano/img.jpg", "[G]-[P]-[N]", "[E]"), "2024-Verano-img.jpg");
    assert_eq!(one("/d/mi foto.JPG", "[U][N1-2][L][N3-]", "[L][E]"), "MI foto.jpg");
    assert_eq!(one("/d/hola MUNDO cruel.txt", "[F][N]", "[E]"), "Hola Mundo Cruel.txt");
    assert_eq!(one("/d/abc.txt", "[F]x[n][N]", "[E]"), "Xabc.txt");
    assert_eq!(one("/d/abc.txt", "[F]x-[N]", "[E]"), "X-Abc.txt");
    let bad = rules("[Ux]", "[E]");
    assert!(plan_with(&[file("/d/a.txt")], &bad, &|_| false).is_err());
}

#[test]
fn buscar_solo_la_primera_vez_y_sin_tocar_la_extension() {
    let mut r = rules("[N]", "[E]");
    r.search_replace = Some(SearchReplace { search: "a".into(), replace: "o".into(), only_first: true, ..Default::default() });
    assert_eq!(new_names(&["/d/banana.txt"], &r), vec!["bonana.txt"]);
    r.search_replace = Some(SearchReplace { search: "t".into(), replace: "T".into(), case_sensitive: true, include_ext: false, ..Default::default() });
    assert_eq!(new_names(&["/d/tito.txt", "/d/sinext"], &r), vec!["TiTo.txt", "sinexT"]);
    r.search_replace = Some(SearchReplace { search: r"(\d)".into(), replace: "#$1".into(), regex: true, only_first: true, ..Default::default() });
    assert_eq!(new_names(&["/d/a1b2.mp3"], &r), vec!["a#1b2.mp3"]);
}

#[test]
fn los_nombres_editados_a_mano_mandan() {
    let mut r = rules("[N]-[C]", "[E]");
    r.case = CaseMode::Upper;
    r.manual_names = vec!["  propio.txt ".into(), String::new()];
    let items = preview(&[file("/d/a.txt"), file("/d/b.txt"), file("/d/c.txt")], &r);
    assert_eq!(items.iter().map(|i| i.new_name.as_str()).collect::<Vec<_>>(), vec!["propio.txt", "B-2.TXT", "C-3.TXT"]);
    r.manual_names = vec!["x/y".into()];
    assert_eq!(statuses(&preview(&[file("/d/a.txt")], &r)), vec![PlanStatus::Invalid(InvalidReason::Separator)]);
}
