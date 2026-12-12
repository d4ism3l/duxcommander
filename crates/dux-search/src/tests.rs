use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::*;

fn write(path: &Path, bytes: impl AsRef<[u8]>) {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(path, bytes).unwrap();
}

fn run(query: &Query) -> (Vec<Event>, Summary) {
    let mut events = Vec::new();
    let summary = search(query, &AtomicBool::new(false), &mut |e| events.push(e)).unwrap();
    (events, summary)
}

/// Rutas de los resultados relativas a `root`, con `/` y ordenadas.
fn names(root: &Path, query: &Query) -> Vec<String> {
    let mut out: Vec<String> = run(query)
        .0
        .into_iter()
        .filter_map(|e| match e {
            Event::Match { path, .. } => {
                Some(path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"))
            }
            _ => None,
        })
        .collect();
    out.sort();
    out
}

fn masked(root: &Path, mask: &str) -> Query {
    Query { name: NamePattern::Mask(mask.into()), ..Query::in_dir(root) }
}

fn with_content(root: &Path, content: ContentQuery) -> Query {
    Query { content: Some(content), ..Query::in_dir(root) }
}

fn first_line(root: &Path, content: ContentQuery) -> Option<(u64, String)> {
    run(&with_content(root, content)).0.into_iter().find_map(|e| match e {
        Event::Match { line, .. } => line,
        _ => None,
    })
}

fn utf16(text: &str, big_endian: bool) -> Vec<u8> {
    let mut out = if big_endian { vec![0xFE, 0xFF] } else { vec![0xFF, 0xFE] };
    for unit in text.encode_utf16() {
        out.extend(if big_endian { unit.to_be_bytes() } else { unit.to_le_bytes() });
    }
    out
}

fn set_mtime(path: &Path, ms: u64) {
    let file = fs::OpenOptions::new().write(true).open(path).unwrap();
    file.set_modified(UNIX_EPOCH + Duration::from_millis(ms)).unwrap();
}

// ---------------------------------------------------------------- máscaras

#[test]
fn la_mascara_acepta_comodines_sin_distinguir_mayusculas() {
    let mask = NameMask::parse("*.rs;dato?.TXT", false).unwrap();
    assert!(mask.matches("main.rs"));
    assert!(mask.matches("MAIN.RS"));
    assert!(mask.matches("dato1.txt"));
    assert!(!mask.matches("dato12.txt"));
    assert!(!mask.matches("main.rs.bak"));
    assert!(NameMask::parse("ÁRBOL*", false).unwrap().matches("árbol.txt"));
}

#[test]
fn la_mascara_sensible_a_mayusculas_las_distingue() {
    let mask = NameMask::parse("*.RS", true).unwrap();
    assert!(mask.matches("MAIN.RS"));
    assert!(!mask.matches("main.rs"));
}

#[test]
fn las_mascaras_se_separan_con_punto_y_coma_o_espacios() {
    let mask = NameMask::parse("*.rs  *.toml;*.md", false).unwrap();
    assert!(mask.matches("a.rs") && mask.matches("Cargo.toml") && mask.matches("LEEME.md"));
    assert!(!mask.matches("a.txt"));
}

#[test]
fn lo_que_sigue_a_la_barra_vertical_se_excluye() {
    let mask = NameMask::parse("*.rs;*.toml | target*", false).unwrap();
    assert!(mask.matches("main.rs"));
    assert!(!mask.matches("target.rs"));
    assert!(mask.excludes_dir("target"));
    assert!(!mask.excludes_dir("src"));
}

#[test]
fn una_exclusion_acabada_en_barra_solo_afecta_a_carpetas() {
    let mask = NameMask::parse("| node_modules/ .git\\", false).unwrap();
    assert!(mask.excludes_dir("node_modules") && mask.excludes_dir(".git"));
    assert!(mask.matches("node_modules"));
    assert!(!mask.matches_dir("node_modules"));
}

#[test]
fn la_mascara_vacia_lo_acepta_todo_y_asterisco_punto_asterisco_tambien() {
    assert!(NameMask::parse("", false).unwrap().matches("cualquiera"));
    assert!(NameMask::parse("", false).unwrap().is_empty());
    let all = NameMask::parse("*.*", false).unwrap();
    assert!(all.matches("Makefile") && all.matches("a.txt"));
    assert!(NameMask::parse("leeme.*", false).unwrap().matches("LEEME"));
}

#[test]
fn un_nombre_con_espacios_va_entre_comillas() {
    let mask = NameMask::parse("\"mi informe*.txt\";*.rs", false).unwrap();
    assert!(mask.matches("mi informe final.txt") && mask.matches("a.rs"));
    assert!(!mask.matches("informe.txt"));
    assert_eq!(NameMask::parse("\"sin cerrar", false).unwrap_err().code(), "invalid_pattern");
}

#[test]
fn la_mascara_exacta_no_busca_trozos_y_la_de_busqueda_si() {
    assert!(!NameMask::parse("informe", false).unwrap().matches("mi_informe.txt"));
    let search = NameMask::parse_search("informe", false).unwrap();
    assert!(search.matches("mi_informe.txt"));
    assert!(!NameMask::parse_search("informe.txt", false).unwrap().matches("mi_informe.txt"));
}

#[test]
fn muchos_asteriscos_no_disparan_el_coste_de_la_comparacion() {
    let mask = NameMask::parse(&"*a".repeat(1500), false).unwrap();
    let started = Instant::now();
    assert!(!mask.matches(&"a".repeat(1000)));
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[test]
fn una_mascara_desmesurada_es_un_patron_invalido() {
    let huge = "a".repeat(MAX_PATTERN_LEN + 1);
    assert_eq!(NameMask::parse(&huge, false).unwrap_err(), SearchError::InvalidPattern);
}

// ---------------------------------------------------------------- nombre y recorrido

#[test]
fn busca_por_mascara_con_exclusion_y_no_entra_en_las_carpetas_excluidas() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(&root.join("src/main.rs"), "");
    write(&root.join("src/LIB.RS"), "");
    write(&root.join("Cargo.toml"), "");
    write(&root.join("notas.txt"), "");
    write(&root.join("target/debug/build.rs"), "");
    write(&root.join("src/target_viejo.rs"), "");

    assert_eq!(names(root, &masked(root, "*.rs;*.toml | target*")), ["Cargo.toml", "src/LIB.RS", "src/main.rs"]);
}

#[test]
fn la_busqueda_distingue_mayusculas_solo_si_se_pide() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(&root.join("Foto.JPG"), "");
    write(&root.join("otra.jpg"), "");

    assert_eq!(names(root, &masked(root, "*.jpg")), ["Foto.JPG", "otra.jpg"]);
    assert_eq!(names(root, &Query { case_sensitive: true, ..masked(root, "*.jpg") }), ["otra.jpg"]);
}

#[test]
fn busca_por_expresion_regular_sobre_el_nombre() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(&root.join("foto_001.png"), "");
    write(&root.join("foto_abc.png"), "");
    write(&root.join("sub/FOTO_27.PNG"), "");

    let query = Query { name: NamePattern::Regex(r"^foto_\d+\.png$".into()), ..Query::in_dir(root) };
    assert_eq!(names(root, &query), ["foto_001.png", "sub/FOTO_27.PNG"]);
}

#[test]
fn un_patron_invalido_devuelve_un_codigo_y_no_un_panico() {
    let tmp = tempfile::tempdir().unwrap();
    let mut query = Query { name: NamePattern::Regex("(sin cerrar".into()), ..Query::in_dir(tmp.path()) };
    assert_eq!(query.validate().unwrap_err().code(), "invalid_pattern");
    let outcome = search(&query, &AtomicBool::new(false), &mut |_| {});
    assert_eq!(outcome.unwrap_err().code(), "invalid_pattern");

    query.name = NamePattern::Mask(String::new());
    query.content = Some(ContentQuery { regex: true, ..ContentQuery::literal("[a-") });
    assert_eq!(query.validate().unwrap_err(), SearchError::InvalidPattern);
}

#[test]
fn un_patron_desmesurado_se_rechaza_por_longitud_o_por_tamano_compilado() {
    let tmp = tempfile::tempdir().unwrap();
    let mut query = Query { name: NamePattern::Regex(r"(\pL{1000}){1000}".into()), ..Query::in_dir(tmp.path()) };
    assert_eq!(query.validate().unwrap_err().code(), "invalid_pattern");
    query.name = NamePattern::Regex("a".repeat(MAX_PATTERN_LEN + 1));
    assert_eq!(query.validate().unwrap_err().code(), "invalid_pattern");
    query.name = NamePattern::Regex("(".repeat(2000));
    assert_eq!(query.validate().unwrap_err().code(), "invalid_pattern");
}

#[test]
fn sin_carpetas_raiz_la_consulta_es_invalida() {
    let outcome = search(&Query::default(), &AtomicBool::new(false), &mut |_| {});
    assert_eq!(outcome.unwrap_err().code(), "no_roots");
}

#[test]
fn la_profundidad_maxima_limita_el_recorrido() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(&root.join("a.txt"), "");
    write(&root.join("n1/b.txt"), "");
    write(&root.join("n1/n2/c.txt"), "");
    write(&root.join("n1/n2/n3/d.txt"), "");
    let at = |depth| names(root, &Query { max_depth: depth, ..masked(root, "*.txt") });

    assert_eq!(at(Some(0)), ["a.txt"]);
    assert_eq!(at(Some(1)), ["a.txt", "n1/b.txt"]);
    assert_eq!(at(Some(2)), ["a.txt", "n1/b.txt", "n1/n2/c.txt"]);
    assert_eq!(at(None).len(), 4);
}

#[test]
fn busca_en_varias_carpetas_raiz_y_no_repite_la_misma() {
    let tmp = tempfile::tempdir().unwrap();
    let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
    write(&a.join("uno.txt"), "");
    write(&b.join("dos.txt"), "");
    let query = Query { roots: vec![a.clone(), b, a], ..Query::default() };

    assert_eq!(names(tmp.path(), &query), ["a/uno.txt", "b/dos.txt"]);
}

#[test]
fn una_raiz_que_no_existe_es_un_error_que_no_aborta_el_resto() {
    let tmp = tempfile::tempdir().unwrap();
    write(&tmp.path().join("ok/uno.txt"), "");
    let missing = tmp.path().join("no_existe");
    let file = tmp.path().join("ok/uno.txt");
    let query = Query { roots: vec![missing.clone(), file.clone(), tmp.path().join("ok")], ..Query::default() };
    let (events, summary) = run(&query);

    assert!(events.contains(&Event::Error { path: missing, code: "not_found".into() }));
    assert!(events.contains(&Event::Error { path: file, code: "not_a_directory".into() }));
    assert_eq!((summary.matches, summary.errors), (1, 2));
}

#[cfg(unix)]
#[test]
fn una_carpeta_ilegible_es_un_error_y_la_busqueda_sigue() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(&root.join("abierta/a.txt"), "");
    write(&root.join("cerrada/b.txt"), "");
    let closed = root.join("cerrada");
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read_dir(&closed).is_ok() {
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o755)).unwrap();
        return;
    }
    let (events, summary) = run(&masked(root, "*.txt"));
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o755)).unwrap();

    assert!(events.contains(&Event::Error { path: closed, code: "permission_denied".into() }));
    assert_eq!((summary.matches, summary.errors), (1, 1));
}

#[test]
fn el_filtro_de_tipo_separa_ficheros_y_carpetas() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(&root.join("datos/datos.csv"), "x");
    let of = |kind| names(root, &Query { kind, ..masked(root, "datos*") });

    assert_eq!(of(KindFilter::Both), ["datos", "datos/datos.csv"]);
    assert_eq!(of(KindFilter::Files), ["datos/datos.csv"]);
    assert_eq!(of(KindFilter::Dirs), ["datos"]);
}

#[test]
fn un_resultado_lleva_tipo_tamano_y_fecha() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(&root.join("dir/f.bin"), [0u8; 1234]);
    set_mtime(&root.join("dir/f.bin"), 1_600_000_000_000);
    let (events, summary) = run(&Query::in_dir(root));

    assert!(events.contains(&Event::Match {
        path: root.join("dir/f.bin"),
        is_dir: false,
        size: 1234,
        modified_ms: Some(1_600_000_000_000),
        line: None
    }));
    assert!(events.iter().any(|e| matches!(e, Event::Match { path, is_dir: true, size: 0, .. } if *path == root.join("dir"))));
    assert_eq!((summary.matches, summary.dirs_scanned, summary.files_scanned), (2, 2, 1));
    assert_eq!(
        events.last(),
        Some(&Event::Progress { dirs_scanned: 2, files_scanned: 1, current_dir: root.join("dir") })
    );
}

#[test]
fn los_filtros_de_tamano_acotan_por_abajo_y_por_arriba() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(&root.join("vacio"), "");
    write(&root.join("cien"), [1u8; 100]);
    write(&root.join("mil"), [1u8; 1000]);
    write(&root.join("carpeta/diezmil"), [1u8; 10_000]);
    let sized = |min, max| names(root, &Query { min_size: min, max_size: max, ..Query::in_dir(root) });

    assert_eq!(sized(Some(100), None), ["carpeta/diezmil", "cien", "mil"]);
    assert_eq!(sized(None, Some(100)), ["cien", "vacio"]);
    assert_eq!(sized(Some(101), Some(1000)), ["mil"]);
}

#[test]
fn los_filtros_de_fecha_acotan_desde_y_hasta() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for (name, ms) in [("viejo", 1_000_000_000_000), ("medio", 1_500_000_000_000), ("nuevo", 1_700_000_000_000)] {
        write(&root.join(name), "x");
        set_mtime(&root.join(name), ms);
    }
    let dated = |from, to| {
        names(root, &Query { modified_from_ms: from, modified_to_ms: to, kind: KindFilter::Files, ..Query::in_dir(root) })
    };

    assert_eq!(dated(Some(1_500_000_000_000), None), ["medio", "nuevo"]);
    assert_eq!(dated(None, Some(1_500_000_000_000)), ["medio", "viejo"]);
    assert_eq!(dated(Some(1_000_000_000_001), Some(1_699_999_999_999)), ["medio"]);
}

#[test]
fn no_mas_antiguo_que_n_unidades_cuenta_desde_ahora() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64;
    let hour = 3_600_000;
    for (name, age) in [("de_hace_2h", 2 * hour), ("de_hace_3d", 72 * hour), ("de_hace_40d", 40 * 24 * hour)] {
        write(&root.join(name), "x");
        set_mtime(&root.join(name), now - age);
    }
    let recent = |amount, unit| {
        let age = Some(Age { amount, unit });
        names(root, &Query { not_older_than: age, kind: KindFilter::Files, ..Query::in_dir(root) })
    };

    assert_eq!(recent(1, AgeUnit::Hours), [""; 0]);
    assert_eq!(recent(180, AgeUnit::Minutes), ["de_hace_2h"]);
    assert_eq!(recent(1, AgeUnit::Days), ["de_hace_2h"]);
    assert_eq!(recent(1, AgeUnit::Weeks), ["de_hace_2h", "de_hace_3d"]);
    assert_eq!(recent(1, AgeUnit::Months), ["de_hace_2h", "de_hace_3d"]);
    assert_eq!(recent(1, AgeUnit::Years).len(), 3);
    assert_eq!(recent(u64::MAX, AgeUnit::Years).len(), 3);
}

#[test]
fn los_ocultos_se_incluyen_o_no_y_no_se_entra_en_carpetas_ocultas() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(&root.join("visible.txt"), "");
    write(&root.join(".oculto.txt"), "");
    write(&root.join(".git/dentro.txt"), "");
    let query = masked(root, "*.txt");

    assert_eq!(names(root, &query), [".git/dentro.txt", ".oculto.txt", "visible.txt"]);
    assert_eq!(names(root, &Query { include_hidden: false, ..query.clone() }), ["visible.txt"]);
    assert_eq!(names(root, &Query { attr_hidden: Some(true), ..query.clone() }), [".oculto.txt"]);
    assert_eq!(names(root, &Query { attr_hidden: Some(false), ..query }), [".git/dentro.txt", "visible.txt"]);
}

#[test]
fn el_atributo_de_solo_lectura_filtra_en_ambos_sentidos() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(&root.join("libre.txt"), "");
    write(&root.join("fijo.txt"), "");
    let fixed = root.join("fijo.txt");
    let mut perms = fs::metadata(&fixed).unwrap().permissions();
    perms.set_readonly(true);
    fs::set_permissions(&fixed, perms).unwrap();
    let query = masked(root, "*.txt");

    assert_eq!(names(root, &Query { attr_readonly: Some(true), ..query.clone() }), ["fijo.txt"]);
    assert_eq!(names(root, &Query { attr_readonly: Some(false), ..query }), ["libre.txt"]);
}

#[cfg(unix)]
#[test]
fn un_enlace_no_se_sigue_y_un_bucle_de_enlaces_termina() {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("raiz");
    let outside = tmp.path().join("fuera");
    write(&root.join("dentro/a.txt"), "aguja");
    write(&outside.join("secreto.txt"), "aguja");
    symlink(&outside, root.join("enlace_fuera")).unwrap();
    symlink(&root, root.join("dentro/bucle")).unwrap();
    symlink("bucle2", root.join("bucle2")).unwrap();
    symlink(outside.join("secreto.txt"), root.join("enlace.txt")).unwrap();

    let (events, summary) = run(&Query::in_dir(&root));
    let mut found: Vec<(String, bool)> = events
        .iter()
        .filter_map(|e| match e {
            Event::Match { path, is_dir, .. } => {
                Some((path.strip_prefix(&root).unwrap().to_string_lossy().into_owned(), *is_dir))
            }
            _ => None,
        })
        .collect();
    found.sort();
    assert_eq!(
        found,
        [
            ("bucle2".to_owned(), false),
            ("dentro".to_owned(), true),
            ("dentro/a.txt".to_owned(), false),
            ("dentro/bucle".to_owned(), false),
            ("enlace.txt".to_owned(), false),
            ("enlace_fuera".to_owned(), false),
        ]
    );
    assert_eq!((summary.dirs_scanned, summary.errors), (2, 0));

    assert_eq!(names(&root, &with_content(&root, ContentQuery::literal("aguja"))), ["dentro/a.txt"]);
}

#[cfg(unix)]
#[test]
fn una_raiz_que_es_un_enlace_a_una_carpeta_si_se_recorre() {
    let tmp = tempfile::tempdir().unwrap();
    write(&tmp.path().join("real/a.txt"), "");
    let link = tmp.path().join("atajo");
    std::os::unix::fs::symlink(tmp.path().join("real"), &link).unwrap();

    assert_eq!(names(&link, &Query::in_dir(&link)), ["a.txt"]);
}

#[test]
fn la_cancelacion_a_mitad_deja_de_entregar_resultados() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for dir in 0..20 {
        for file in 0..50 {
            write(&root.join(format!("d{dir}/f{file}.txt")), "x");
        }
    }
    let cancel = AtomicBool::new(false);
    let mut seen = 0;
    let summary = search(&masked(root, "*.txt"), &cancel, &mut |e| {
        if matches!(e, Event::Match { .. }) {
            seen += 1;
            if seen == 5 {
                cancel.store(true, Ordering::Relaxed);
            }
        }
    })
    .unwrap();

    assert_eq!(seen, 5);
    assert!(summary.cancelled);
    assert_eq!(summary.matches, 5);
}

#[test]
fn cancelada_de_antemano_no_recorre_nada() {
    let tmp = tempfile::tempdir().unwrap();
    write(&tmp.path().join("a.txt"), "x");
    let mut matches = 0;
    let summary = search(&Query::in_dir(tmp.path()), &AtomicBool::new(true), &mut |e| {
        matches += u32::from(matches!(e, Event::Match { .. }));
    })
    .unwrap();

    assert_eq!((matches, summary.dirs_scanned, summary.cancelled), (0, 0, true));
}

#[test]
fn el_resultado_no_depende_del_numero_de_hilos() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for dir in 0..30 {
        for file in 0..10 {
            write(&root.join(format!("d{dir}/sub{}/f{file}.txt", dir % 3)), if file % 2 == 0 { "par" } else { "impar" });
        }
    }
    let query = Query { name: NamePattern::Mask("*.txt".into()), ..with_content(root, ContentQuery::literal("impar")) };
    let one = names(root, &Query { threads: Some(1), ..query.clone() });
    let many = names(root, &Query { threads: Some(8), ..query });

    assert_eq!(one.len(), 150);
    assert_eq!(one, many);
}

// ---------------------------------------------------------------- contenido

#[test]
fn encuentra_texto_literal_y_da_la_linea_y_su_texto() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(&root.join("a.txt"), "primera\r\n   la Aguja está aquí  \r\ntercera aguja\n");
    write(&root.join("b.txt"), "nada que ver\n");
    let (events, _) = run(&with_content(root, ContentQuery::literal("aguja")));
    let matches: Vec<&Event> = events.iter().filter(|e| matches!(e, Event::Match { .. })).collect();

    assert_eq!(matches.len(), 1);
    let Event::Match { path, line, is_dir, .. } = matches[0] else { unreachable!() };
    assert_eq!((path, *is_dir), (&root.join("a.txt"), false));
    assert_eq!(line, &Some((2, "la Aguja está aquí".to_owned())));
}

#[test]
fn el_contenido_distingue_mayusculas_solo_si_se_pide() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(&root.join("may.txt"), "CANCIÓN\n");
    write(&root.join("min.txt"), "canción\n");
    let exact = ContentQuery { case_sensitive: true, ..ContentQuery::literal("canción") };

    assert_eq!(names(root, &with_content(root, ContentQuery::literal("canción"))), ["may.txt", "min.txt"]);
    assert_eq!(names(root, &with_content(root, exact)), ["min.txt"]);
}

#[test]
fn un_literal_con_caracteres_de_regex_se_busca_tal_cual() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(&root.join("si.txt"), "precio (a+b)*2 [x]\n");
    write(&root.join("no.txt"), "precio ab2 x\n");

    assert_eq!(names(root, &with_content(root, ContentQuery::literal("(a+b)*2 [x]"))), ["si.txt"]);
}

#[test]
fn el_contenido_admite_expresion_regular() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(&root.join("si.log"), "inicio\nerror 404 en /ruta\n");
    write(&root.join("no.log"), "error sin número\n");
    let content = ContentQuery { regex: true, ..ContentQuery::literal(r"ERROR \d{3}") };

    assert_eq!(first_line(root, content.clone()), Some((2, "error 404 en /ruta".to_owned())));
    assert_eq!(names(root, &with_content(root, content)), ["si.log"]);
}

#[test]
fn palabra_completa_no_acepta_trozos_de_otra_palabra() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(&root.join("trozo.txt"), "el gato_negro y el gatopardo\n");
    write(&root.join("entera.txt"), "gatopardo no, pero (gato) sí\n");
    write(&root.join("simbolos.txt"), "usa c++ a diario\n");
    let word = |text: &str| ContentQuery { whole_word: true, ..ContentQuery::literal(text) };

    assert_eq!(names(root, &with_content(root, ContentQuery::literal("gato"))), ["entera.txt", "trozo.txt"]);
    assert_eq!(names(root, &with_content(root, word("gato"))), ["entera.txt"]);
    assert_eq!(names(root, &with_content(root, word("c++"))), ["simbolos.txt"]);
}

#[test]
fn lee_utf8_con_y_sin_marca_utf16_con_marca_y_latin1_como_reserva() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let text = "línea uno\r\nel niño come ñandú\r\nfin\r\n";
    write(&root.join("utf8.txt"), text);
    write(&root.join("utf8bom.txt"), [&[0xEF, 0xBB, 0xBF][..], text.as_bytes()].concat());
    write(&root.join("utf16le.txt"), utf16(text, false));
    write(&root.join("utf16be.txt"), utf16(text, true));
    write(&root.join("latin1.txt"), text.chars().map(|c| c as u8).collect::<Vec<u8>>());
    write(&root.join("otro.txt"), utf16("nada\r\n", false));

    let (events, _) = run(&with_content(root, ContentQuery::literal("NIÑO")));
    let mut found: Vec<(String, Option<(u64, String)>)> = events
        .into_iter()
        .filter_map(|e| match e {
            Event::Match { path, line, .. } => Some((path.file_name().unwrap().to_string_lossy().into_owned(), line)),
            _ => None,
        })
        .collect();
    found.sort();
    let expected = Some((2, "el niño come ñandú".to_owned()));
    assert_eq!(
        found,
        ["latin1.txt", "utf16be.txt", "utf16le.txt", "utf8.txt", "utf8bom.txt"].map(|n| (n.to_owned(), expected.clone()))
    );
}

#[test]
fn utf16_con_caracteres_fuera_del_plano_basico_y_bytes_impares() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut bytes = utf16("uno\nemoji 😀 aguja\n", false);
    bytes.push(0x41);
    write(&root.join("a.txt"), bytes);

    assert_eq!(first_line(root, ContentQuery::literal("😀 aguja")), Some((2, "emoji 😀 aguja".to_owned())));
}

#[test]
fn los_binarios_se_saltan_salvo_que_se_pida_examinarlos() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(&root.join("prog.bin"), b"\x7fELF\0\0\x01\x02aguja\0\xff\xfe");
    write(&root.join("texto.txt"), "una aguja\n");
    let all = ContentQuery { skip_binary: false, ..ContentQuery::literal("aguja") };

    assert_eq!(names(root, &with_content(root, ContentQuery::literal("aguja"))), ["texto.txt"]);
    assert_eq!(names(root, &with_content(root, all.clone())), ["prog.bin", "texto.txt"]);
    let (events, _) = run(&Query { name: NamePattern::Mask("*.bin".into()), ..with_content(root, all) });
    let line = events.into_iter().find_map(|e| match e {
        Event::Match { line, .. } => line,
        _ => None,
    });
    assert_eq!(line, Some((1, "ELF    aguja ÿþ".to_owned())));
}

#[test]
fn no_contiene_devuelve_los_ficheros_sin_el_texto() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(&root.join("con.txt"), "tiene la aguja\n");
    write(&root.join("sin.txt"), "solo paja\n");
    write(&root.join("vacio.txt"), "");
    write(&root.join("carpeta/sin16.txt"), utf16("paja\n", true));
    write(&root.join("binario.bin"), b"\0\0\0paja");
    let content = ContentQuery { invert: true, ..ContentQuery::literal("aguja") };
    let (events, _) = run(&with_content(root, content.clone()));

    assert_eq!(names(root, &with_content(root, content)), ["carpeta/sin16.txt", "sin.txt", "vacio.txt"]);
    assert!(events.iter().all(|e| !matches!(e, Event::Match { line: Some(_), .. })));
}

#[test]
fn un_fichero_mayor_que_el_tope_de_contenido_no_se_examina() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(&root.join("grande.txt"), format!("{}aguja\n", "x".repeat(5000)));
    write(&root.join("chico.txt"), "aguja\n");
    let capped = |invert| ContentQuery { max_file_size: Some(1000), invert, ..ContentQuery::literal("aguja") };
    let unlimited = ContentQuery { max_file_size: None, ..ContentQuery::literal("aguja") };

    assert_eq!(names(root, &with_content(root, capped(false))), ["chico.txt"]);
    assert_eq!(names(root, &with_content(root, capped(true))), [""; 0]);
    assert_eq!(names(root, &with_content(root, unlimited)), ["chico.txt", "grande.txt"]);
}

#[test]
fn encuentra_texto_mas_alla_del_primer_bloque_y_en_lineas_partidas_entre_bloques() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let filler = "relleno de la línea\n".repeat(20_000);
    write(&root.join("largo.txt"), format!("{filler}aquí la aguja\n"));
    let cut = content::BLOCK - 3;
    write(&root.join("partida.txt"), format!("{}\n{}aguja partida\nfin\n", "a".repeat(10), "b".repeat(cut - 11)));
    write(&root.join("largo16.txt"), utf16(&format!("{filler}aquí la aguja\n"), false));
    let line_of = |name: &str| {
        let query = Query { name: NamePattern::Mask(name.into()), ..with_content(root, ContentQuery::literal("aguja")) };
        run(&query).0.into_iter().find_map(|e| match e {
            Event::Match { line, .. } => line.map(|(n, _)| n),
            _ => None,
        })
    };

    assert_eq!(line_of("largo.txt"), Some(20_001));
    assert_eq!(line_of("partida.txt"), Some(2));
    assert_eq!(line_of("largo16.txt"), Some(20_001));
}

#[test]
fn una_linea_enorme_se_trocea_y_el_texto_devuelto_se_recorta() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let long = format!("a{}aguja{}", "ñ".repeat(content::MAX_LINE / 2 + 100), "z".repeat(1000));
    write(&root.join("sin_saltos.txt"), &long);
    let (number, text) = first_line(root, ContentQuery::literal("aguja")).unwrap();

    assert_eq!(number, 1);
    assert!(text.contains("aguja"));
    assert_eq!(text.chars().filter(|c| *c != '…').count(), MAX_EXCERPT_CHARS);
    assert!(text.starts_with('…') && text.ends_with('…'));
    assert!(!text.contains('\u{fffd}') && !text.contains('Ã'));
}

#[test]
fn con_contenido_las_carpetas_no_son_resultado_y_un_texto_vacio_no_filtra() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(&root.join("aguja/aguja.txt"), "aguja\n");

    assert_eq!(names(root, &with_content(root, ContentQuery::literal("aguja"))), ["aguja/aguja.txt"]);
    assert_eq!(names(root, &with_content(root, ContentQuery::literal(""))), ["aguja", "aguja/aguja.txt"]);
}

// ---------------------------------------------------------------- duplicados

fn dupes(roots: &[PathBuf], options: &DupOptions) -> DupReport {
    find_duplicates(roots, options, &AtomicBool::new(false), &mut |_| {})
}

fn group_names(report: &DupReport) -> Vec<Vec<String>> {
    report
        .groups
        .iter()
        .map(|g| g.files.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect())
        .collect()
}

#[test]
fn agrupa_los_ficheros_identicos_y_descarta_los_que_solo_se_parecen() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let big = vec![7u8; 100_000];
    let mut big_other_tail = big.clone();
    big_other_tail[99_999] = 8;
    let mut big_other_head = big.clone();
    big_other_head[0] = 8;
    write(&root.join("g1.bin"), &big);
    write(&root.join("sub/g2.bin"), &big);
    write(&root.join("sub/otro/g3.bin"), &big);
    write(&root.join("cola_distinta.bin"), &big_other_tail);
    write(&root.join("cabeza_distinta.bin"), &big_other_head);
    write(&root.join("p1.txt"), "hola");
    write(&root.join("p2.txt"), "hola");
    write(&root.join("p3.txt"), "halo");
    write(&root.join("unico.txt"), "sin pareja");
    write(&root.join("v1"), "");
    write(&root.join("v2"), "");

    let report = dupes(std::slice::from_ref(&root), &DupOptions::default());
    assert_eq!(group_names(&report), [vec!["g1.bin", "g2.bin", "g3.bin"], vec!["p1.txt", "p2.txt"]]);
    assert_eq!(report.groups[0].size, 100_000);
    assert_eq!(report.groups[0].hash, blake3::hash(&big).to_hex().to_string());
    assert_eq!(report.groups[1].hash, blake3::hash(b"hola").to_hex().to_string());
    assert_eq!(report.groups[0].files[0], root.join("g1.bin"));
    assert_eq!(report.files_scanned, 11);
    assert!(report.errors.is_empty() && !report.cancelled && !report.truncated);
}

#[test]
fn los_ficheros_vacios_solo_cuentan_si_se_pide() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    write(&root.join("v1"), "");
    write(&root.join("v2"), "");

    assert!(dupes(std::slice::from_ref(&root), &DupOptions::default()).groups.is_empty());
    let report = dupes(&[root], &DupOptions { include_empty: true, ..DupOptions::default() });
    assert_eq!(group_names(&report), [["v1", "v2"]]);
    assert_eq!(report.groups[0].size, 0);
}

#[cfg(unix)]
#[test]
fn los_enlaces_duros_son_el_mismo_fichero_y_los_simbolicos_no_se_siguen() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    write(&root.join("a.txt"), "contenido repetido");
    fs::hard_link(root.join("a.txt"), root.join("b_duro.txt")).unwrap();
    std::os::unix::fs::symlink(root.join("a.txt"), root.join("c_simbolico.txt")).unwrap();
    std::os::unix::fs::symlink(&root, root.join("bucle")).unwrap();

    assert!(dupes(std::slice::from_ref(&root), &DupOptions::default()).groups.is_empty());

    write(&root.join("d_copia.txt"), "contenido repetido");
    let report = dupes(&[root], &DupOptions::default());
    assert_eq!(group_names(&report), [["a.txt", "d_copia.txt"]]);
}

#[test]
fn raices_repetidas_o_anidadas_no_emparejan_un_fichero_consigo_mismo() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    write(&root.join("sub/solo.txt"), "único");

    let report = dupes(&[root.clone(), root.join("sub"), root], &DupOptions::default());
    assert!(report.groups.is_empty());
}

#[test]
fn los_duplicados_respetan_tamano_profundidad_ocultos_y_tope_de_ficheros() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    write(&root.join("a"), "12345");
    write(&root.join("hondo/b"), "12345");
    write(&root.join(".oculta/c"), "12345");
    let with = |options: DupOptions| dupes(std::slice::from_ref(&root), &options);

    assert_eq!(group_names(&with(DupOptions::default())), [["c", "a", "b"]]);
    assert_eq!(group_names(&with(DupOptions { include_hidden: false, ..DupOptions::default() })), [["a", "b"]]);
    assert!(with(DupOptions { max_depth: Some(0), ..DupOptions::default() }).groups.is_empty());
    let mask = |text: &str| Some(NameMask::parse(text, false).unwrap());
    assert_eq!(group_names(&with(DupOptions { name: mask("a;c"), ..DupOptions::default() })), [["c", "a"]]);
    assert_eq!(group_names(&with(DupOptions { name: mask("* | .oculta/"), ..DupOptions::default() })), [["a", "b"]]);
    assert!(with(DupOptions { name: mask("*.zz"), ..DupOptions::default() }).groups.is_empty());
    assert!(with(DupOptions { min_size: 6, ..DupOptions::default() }).groups.is_empty());
    assert!(with(DupOptions { max_size: Some(4), ..DupOptions::default() }).groups.is_empty());
    assert!(with(DupOptions { max_files: 1, ..DupOptions::default() }).truncated);
}

#[test]
fn una_raiz_inexistente_se_anota_como_error_en_los_duplicados() {
    let tmp = tempfile::tempdir().unwrap();
    let missing = tmp.path().join("no_existe");
    let report = dupes(std::slice::from_ref(&missing), &DupOptions::default());

    assert_eq!(report.errors, [ItemError { path: missing, code: "not_found".into() }]);
}

#[test]
fn los_duplicados_informan_del_progreso_por_fases() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    write(&root.join("a"), vec![1u8; 50_000]);
    write(&root.join("b"), vec![1u8; 50_000]);
    let mut phases = Vec::new();
    let mut last = None;
    find_duplicates(&[root], &DupOptions::default(), &AtomicBool::new(false), &mut |p| {
        if phases.last() != Some(&p.phase) {
            phases.push(p.phase);
        }
        if p.phase == DupPhase::Done {
            last = Some(p.clone());
        }
    });

    assert_eq!(phases, [DupPhase::Scanning, DupPhase::PartialHash, DupPhase::FullHash, DupPhase::Done]);
    let last = last.unwrap();
    assert_eq!((last.files_scanned, last.candidates, last.bytes_hashed, last.bytes_total), (2, 2, 100_000, 100_000));
}

#[test]
fn los_duplicados_se_cancelan_sin_devolver_grupos() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    write(&root.join("a"), vec![1u8; 300_000]);
    write(&root.join("b"), vec![1u8; 300_000]);
    let cancel = AtomicBool::new(false);
    let mut phases = Vec::new();
    let report = find_duplicates(std::slice::from_ref(&root), &DupOptions::default(), &cancel, &mut |p| {
        phases.push(p.phase);
        if p.phase == DupPhase::FullHash {
            cancel.store(true, Ordering::Relaxed);
        }
    });

    assert!(report.cancelled && report.groups.is_empty());
    assert_eq!(phases.last(), Some(&DupPhase::Cancelled));
    assert!(find_duplicates(&[root], &DupOptions::default(), &AtomicBool::new(true), &mut |_| {}).cancelled);
}

// ---------------------------------------------------------------- rendimiento

/// `cargo test -p dux-search --release -- --ignored --nocapture`
#[test]
#[ignore = "medición de rendimiento: crea 20.000 ficheros"]
fn rendimiento_con_veinte_mil_ficheros() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let started = Instant::now();
    for dir in 0..200 {
        let folder = root.join(format!("nivel{}/carpeta{dir}", dir % 10));
        fs::create_dir_all(&folder).unwrap();
        for file in 0..100 {
            let index = dir * 100 + file;
            let ext = ["rs", "txt", "md", "toml"][index % 4];
            let mut body = format!("fichero {index}\n").repeat(40);
            if index % 100 == 0 {
                body.push_str("la aguja del pajar\n");
            }
            fs::write(folder.join(format!("fichero{index}.{ext}")), body).unwrap();
        }
    }
    println!("creación de 20.000 ficheros: {:?}", started.elapsed());

    for threads in [None, Some(1)] {
        let label = if threads.is_some() { "1 hilo" } else { "hilos automáticos" };
        let by_name = Query { name: NamePattern::Mask("*.rs;*.toml | carpeta1?".into()), threads, ..Query::in_dir(root) };
        let started = Instant::now();
        let (_, summary) = run(&by_name);
        println!("por nombre ({label}): {:?} — {} resultados de {} ficheros", started.elapsed(), summary.matches, summary.files_scanned);
        assert_eq!(summary.matches, 9500);

        let by_content = Query { threads, ..with_content(root, ContentQuery::literal("AGUJA DEL")) };
        let started = Instant::now();
        let (_, summary) = run(&by_content);
        println!("por contenido ({label}): {:?} — {} resultados de {} ficheros", started.elapsed(), summary.matches, summary.files_scanned);
        assert_eq!(summary.matches, 200);
    }

    let started = Instant::now();
    let report = dupes(&[root.to_path_buf()], &DupOptions::default());
    println!("duplicados: {:?} — {} grupos de {} ficheros", started.elapsed(), report.groups.len(), report.files_scanned);
}

/// Lector de prueba: cualquier `.zip` trae el mismo índice; `roto.zip` falla.
struct FakeArchives;

impl ArchiveLister for FakeArchives {
    fn wants(&self, name: &str) -> bool {
        name.ends_with(".zip")
    }

    fn list(&self, path: &Path, _cancel: &AtomicBool) -> Result<Vec<ArchiveItem>, String> {
        if path.ends_with("roto.zip") {
            return Err("corrupt".into());
        }
        let item = |path: &str, is_dir: bool, size: u64| ArchiveItem { path: path.into(), is_dir, size, modified_ms: Some(1_000) };
        Ok(vec![
            item("src", true, 0),
            item("src/main.rs", false, 10),
            item("src/grande.rs", false, 5_000),
            item(".oculta/x.rs", false, 1),
            item("leeme.txt", false, 3),
        ])
    }
}

fn in_archives(root: &Path, query: &Query) -> (Vec<String>, u64) {
    let mut out = Vec::new();
    let mut errors = 0;
    search_with(query, Some(&FakeArchives), &AtomicBool::new(false), &mut |e| match e {
        Event::Match { path, .. } => out.push(path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/")),
        Event::Error { .. } => errors += 1,
        Event::Progress { .. } => {}
    })
    .unwrap();
    out.sort();
    (out, errors)
}

#[test]
fn busca_dentro_de_los_comprimidos_con_los_mismos_filtros() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(&root.join("a.zip"), "x");
    write(&root.join("sub/b.zip"), "x");
    write(&root.join("roto.zip"), "x");
    write(&root.join("otro.rs"), "x");

    let (found, errors) = in_archives(root, &Query { include_hidden: false, ..masked(root, "*.rs") });
    assert_eq!(found, ["a.zip/src/grande.rs", "a.zip/src/main.rs", "otro.rs", "sub/b.zip/src/grande.rs", "sub/b.zip/src/main.rs"]);
    assert_eq!(errors, 1, "el comprimido ilegible se avisa y la búsqueda sigue");

    let small = Query { max_size: Some(100), include_hidden: true, ..masked(root, "*.rs") };
    assert_eq!(in_archives(root, &small).0, ["a.zip/.oculta/x.rs", "a.zip/src/main.rs", "otro.rs", "sub/b.zip/.oculta/x.rs", "sub/b.zip/src/main.rs"]);

    let shallow = Query { max_depth: Some(1), ..masked(root, "*") };
    let found = in_archives(root, &shallow).0;
    assert!(found.contains(&"a.zip/leeme.txt".to_owned()) && found.contains(&"a.zip/src".to_owned()));
    assert!(!found.iter().any(|p| p.starts_with("a.zip/src/") || p.starts_with("sub/b.zip/")), "la profundidad cuenta el comprimido como una carpeta: {found:?}");

    let dirs = Query { kind: KindFilter::Dirs, ..masked(root, "src") };
    assert_eq!(in_archives(root, &dirs).0, ["a.zip/src", "sub/b.zip/src"]);

    let content = with_content(root, ContentQuery::literal("x"));
    assert!(in_archives(root, &content).0.iter().all(|p| !p.contains(".zip/")), "el contenido no se busca dentro");
    assert!(names(root, &masked(root, "*.rs")).iter().all(|p| !p.contains(".zip/")), "sin lector no se entra");
}

// ---------------------------------------------------------------- índice de nombres

fn build_index(root: &Path, excluded: &[&str]) -> NameIndex {
    let options = BuildOptions { excluded: excluded.iter().map(|s| s.to_string()).collect(), threads: Some(3) };
    NameIndex::build(root, &options, &AtomicBool::new(false), &std::sync::atomic::AtomicU64::new(0)).unwrap()
}

fn indexed(index: &NameIndex, root: &Path, query: &Query) -> Vec<String> {
    let mut out = Vec::new();
    index
        .search(query, &AtomicBool::new(false), &mut |e| {
            if let Event::Match { path, .. } = e {
                out.push(path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"));
            }
        })
        .unwrap();
    out.sort();
    out
}

fn index_tree() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(&root.join("informe.txt"), "abc");
    write(&root.join("docs/Informe final.md"), "x".repeat(5000));
    write(&root.join("docs/notas.md"), "");
    write(&root.join("docs/2026/plan.md"), "plan");
    write(&root.join(".oculta/secreto.md"), "s");
    write(&root.join("src/main.rs"), "fn main() {}");
    write(&root.join("src/target/basura.rs"), "");
    write(&root.join("node_modules/paquete/index.md"), "");
    fs::create_dir_all(root.join("vacia")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(root.join("docs"), root.join("enlace")).unwrap();
    tmp
}

#[test]
fn el_indice_da_lo_mismo_que_recorrer_el_disco() {
    let tmp = index_tree();
    let root = tmp.path();
    let index = build_index(root, &[]);
    let docs = root.join("docs");
    let queries = vec![
        masked(root, ""),
        masked(root, "*.md"),
        masked(root, "informe"),
        masked(root, "*.md | docs\\"),
        masked(root, "*.rs | target\\"),
        Query { include_hidden: false, ..masked(root, "*.md") },
        Query { attr_hidden: Some(true), ..masked(root, "") },
        Query { max_depth: Some(0), ..masked(root, "") },
        Query { max_depth: Some(1), ..masked(root, "*.md") },
        Query { kind: KindFilter::Dirs, ..masked(root, "") },
        Query { kind: KindFilter::Files, ..masked(root, "*a*") },
        Query { min_size: Some(10), ..masked(root, "") },
        Query { name: NamePattern::Regex("^[a-z]+\\.md$".into()), ..Query::in_dir(root) },
        Query { case_sensitive: true, ..masked(root, "Informe*") },
        Query { roots: vec![docs.clone()], ..masked(root, "*.md") },
        Query { roots: vec![docs.clone(), root.join("src")], ..masked(root, "") },
    ];
    for query in queries {
        assert!(index.covers(&query), "{query:?}");
        assert_eq!(indexed(&index, root, &query), names(root, &query), "{query:?}");
    }
}

#[test]
fn el_indice_no_cubre_lo_excluido_ni_lo_de_fuera_ni_el_contenido() {
    let tmp = index_tree();
    let root = tmp.path();
    let index = build_index(root, &["NODE_MODULES"]);
    assert!(index.covers(&Query::in_dir(root)));
    assert!(!index.covers(&Query::in_dir(root.join("node_modules"))));
    assert!(!index.covers(&Query::in_dir(root.join("node_modules/paquete"))));
    assert!(!index.covers(&Query::in_dir(root.join("enlace"))));
    assert!(!index.covers(&Query::in_dir(root.join("no-existe"))));
    assert!(!index.covers(&Query::in_dir(root.parent().unwrap())));
    assert!(!index.covers(&with_content(root, ContentQuery::literal("abc"))));
    assert!(index.covers(&with_content(root, ContentQuery::literal(""))));
    assert_eq!(index.search(&Query::in_dir(root.join("node_modules")), &AtomicBool::new(false), &mut |_| {}), Err(SearchError::NoRoots));
    // la carpeta excluida aparece, su contenido no
    let found = indexed(&index, root, &masked(root, "*.md;node_modules"));
    assert!(found.contains(&"node_modules".to_owned()));
    assert!(!found.iter().any(|p| p.starts_with("node_modules/")));
}

#[test]
fn el_indice_descarta_lo_borrado_y_se_pone_al_dia_al_releer_carpetas() {
    let tmp = index_tree();
    let root = tmp.path();
    let mut index = build_index(root, &[]);
    fs::remove_file(root.join("docs/notas.md")).unwrap();
    write(&root.join("docs/nuevo.md"), "");
    write(&root.join("docs/sub/nueva/hondo.md"), "");
    // sin releer: lo borrado no sale (se comprueba en disco) y lo nuevo aún no está
    let before = indexed(&index, root, &masked(root, "*.md"));
    assert!(!before.contains(&"docs/notas.md".to_owned()));
    assert!(!before.contains(&"docs/nuevo.md".to_owned()));

    fs::remove_dir_all(root.join("docs/2026")).unwrap();
    fs::remove_file(root.join("informe.txt")).unwrap();
    fs::create_dir(root.join("informe.txt")).unwrap();
    let read = index.refresh_dirs(&[root.join("docs"), root.join("docs/sub/nueva"), root.to_path_buf()], &AtomicBool::new(false));
    assert_eq!(read, 2);
    for query in [masked(root, ""), masked(root, "*.md"), Query { kind: KindFilter::Dirs, ..masked(root, "") }] {
        assert_eq!(indexed(&index, root, &query), names(root, &query), "{query:?}");
    }
    assert!(!index.covers(&Query::in_dir(root.join("docs/2026"))));
    assert!(index.covers(&Query::in_dir(root.join("docs/sub/nueva"))));

    index.compact();
    assert_eq!(indexed(&index, root, &masked(root, "")), names(root, &masked(root, "")));
    assert_eq!(index.stats().entries, names(root, &masked(root, "")).len());
}

#[test]
fn el_indice_se_guarda_y_se_lee_y_rechaza_un_fichero_danado() {
    let tmp = index_tree();
    let root = tmp.path();
    let index = build_index(root, &["node_modules"]);
    let file = tempfile::tempdir().unwrap();
    let path = file.path().join("indice.bin");
    index.save(&path).unwrap();
    let loaded = NameIndex::load(&path).unwrap();
    assert_eq!(loaded.root(), root);
    assert_eq!(loaded.excluded(), ["node_modules".to_owned()]);
    assert_eq!(loaded.stats().entries, index.stats().entries);
    assert!(!loaded.covers(&Query::in_dir(root.join("node_modules"))));
    assert_eq!(indexed(&loaded, root, &masked(root, "")), indexed(&index, root, &masked(root, "")));

    let mut bytes = fs::read(&path).unwrap();
    let good = bytes.clone();
    bytes.truncate(bytes.len() - 3);
    fs::write(&path, &bytes).unwrap();
    assert!(matches!(NameIndex::load(&path), Err(IndexError::BadFile)));
    // un padre que apunta hacia delante haría ciclos: se rechaza
    let mut bytes = good.clone();
    let header = 8 + 4 + 8 + 8 + 4 + root.as_os_str().len() + 4 + (4 + "node_modules".len()) + 8;
    let n = u32::from_le_bytes(bytes[header..header + 4].try_into().unwrap()) as usize;
    let second_parent = header + 4 + 4;
    bytes[second_parent..second_parent + 4].copy_from_slice(&((n - 1) as u32).to_le_bytes());
    fs::write(&path, &bytes).unwrap();
    assert!(matches!(NameIndex::load(&path), Err(IndexError::BadFile)));
    fs::write(&path, b"otra cosa").unwrap();
    assert!(matches!(NameIndex::load(&path), Err(IndexError::BadFile)));
}

#[test]
fn construir_el_indice_se_puede_cancelar() {
    let tmp = index_tree();
    let cancel = AtomicBool::new(true);
    let result = NameIndex::build(tmp.path(), &BuildOptions::default(), &cancel, &std::sync::atomic::AtomicU64::new(0));
    assert!(matches!(result, Err(IndexError::Cancelled)));
}
