use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use super::*;
use crate::store::LoadOutcome;

const NOW: i64 = 1_800_000_000;
const DAY: i64 = 86_400;
/// 2024-03-15 12:00:00 UTC.
const MARCH_2024: i64 = 1_710_504_000;

fn dir() -> tempfile::TempDir {
    tempfile::Builder::new().prefix("dux-organize").tempdir().unwrap()
}

fn protected() -> Protected {
    Protected { home: Some(PathBuf::from("/home/ana")), system: vec![PathBuf::from("/usr"), PathBuf::from("/etc"), PathBuf::from("/var")], config: vec![PathBuf::from("/home/ana/Library")], app: vec![] }
}

fn file(path: PathBuf, size: u64) -> FileFact {
    FileFact { path, kind: FactKind::File, size, modified: Some(MARCH_2024), hidden: false }
}

fn rule(id: u32, conditions: Vec<Condition>, template: &str) -> Rule {
    Rule { id, name: format!("regla {id}"), enabled: true, join: Join::All, conditions, action: Action::MoveTo { template: template.to_owned() } }
}

fn ext(list: &[&str]) -> Condition {
    Condition::Extension { list: list.iter().map(|e| e.to_string()).collect() }
}

/// Planifica respondiendo «no existe» a todo salvo a lo que se diga en `known`.
fn plan_with(root: &Path, rules: &[Rule], facts: &[FileFact], prot: &Protected, known: &[(PathBuf, Probe)]) -> Result<Plan, Refusal> {
    let known: HashMap<PathBuf, Probe> = known.iter().cloned().collect();
    let probe = move |p: &Path| known.get(p).copied().unwrap_or(Probe::Missing);
    let ctx = PlanContext { probe: &probe, ..PlanContext::on_disk(NOW, 0, prot) };
    plan(root, rules, facts, &ctx)
}

fn dests(plan: &Plan) -> Vec<(PathBuf, Option<Conflict>)> {
    plan.steps.iter().filter_map(|s| if let StepAction::Move { dest, conflict } = &s.action { Some((dest.clone(), *conflict)) } else { None }).collect()
}

fn reasons(plan: &Plan) -> Vec<SkipReason> {
    plan.skipped.iter().map(|s| s.reason).collect()
}

#[test]
fn las_condiciones_miran_mascara_extension_categoria_tamano_antiguedad_y_texto() {
    let matches = |c: Condition, name: &str, size: u64, modified: Option<i64>| rule(1, vec![c], "x").matches(name, size, modified, NOW);
    assert!(matches(Condition::NameMask { mask: "factura_*.pdf;*.xml".into() }, "Factura_2024.PDF", 0, None));
    assert!(!matches(Condition::NameMask { mask: "factura_*.pdf".into() }, "recibo.pdf", 0, None));
    assert!(matches(Condition::NameContains { text: " Nómina ".into() }, "mi nómina mayo.txt", 0, None));
    assert!(matches(ext(&["JPG", ".png", "*.gif"]), "foto.Png", 0, None));
    assert!(!matches(ext(&["jpg"]), "jpg", 0, None));
    assert!(matches(Condition::Category { categories: vec![FileCategory::Video] }, "clip.MKV", 0, None));
    assert!(matches(Condition::Size { cmp: Cmp::Greater, bytes: 100 }, "a", 101, None));
    assert!(!matches(Condition::Size { cmp: Cmp::Less, bytes: 100 }, "a", 100, None));
    assert!(matches(Condition::Age { cmp: Cmp::Greater, days: 30 }, "a", 0, Some(NOW - 31 * DAY)));
    assert!(matches(Condition::Age { cmp: Cmp::Less, days: 30 }, "a", 0, Some(NOW - 29 * DAY)));
    assert!(!matches(Condition::Age { cmp: Cmp::Greater, days: 30 }, "a", 0, None));
}

#[test]
fn las_condiciones_se_unen_con_todas_o_con_alguna() {
    let mut both = rule(1, vec![ext(&["pdf"]), Condition::Size { cmp: Cmp::Greater, bytes: 10 }], "x");
    assert!(both.matches("a.pdf", 11, None, NOW));
    assert!(!both.matches("a.pdf", 5, None, NOW));
    both.join = Join::Any;
    assert!(both.matches("a.pdf", 5, None, NOW));
    assert!(!both.matches("a.txt", 5, None, NOW));
}

#[test]
fn la_categoria_distingue_instaladores_de_comprimidos() {
    for (name, category) in [("setup.EXE", FileCategory::Installer), ("paquete.deb", FileCategory::Installer), ("app.AppImage", FileCategory::Installer), ("copia.zip", FileCategory::Archive),
        ("foto.heic", FileCategory::Image), ("hoja.xlsx", FileCategory::Document), ("leeme.pdf", FileCategory::Document), ("tema.flac", FileCategory::Audio), ("main.rs", FileCategory::Code), ("sin-extension", FileCategory::Other)] {
        assert_eq!(category_of(name), category, "{name}");
    }
}

#[test]
fn una_regla_sin_condiciones_o_con_una_vacia_no_es_valida() {
    assert_eq!(rule(1, vec![], "x").check(), Err(RuleProblem::NoConditions));
    assert!(!rule(1, vec![], "x").matches("cualquiera", 0, None, NOW));
    assert_eq!(rule(1, vec![ext(&[" ", "."])], "x").check(), Err(RuleProblem::EmptyCondition));
    assert_eq!(rule(1, vec![Condition::NameMask { mask: " ; ".into() }], "x").check(), Err(RuleProblem::EmptyCondition));
    assert_eq!(rule(1, vec![Condition::Category { categories: vec![] }], "x").check(), Err(RuleProblem::EmptyCondition));
    assert_eq!(rule(1, vec![ext(&["a"]); MAX_CONDITIONS + 1], "x").check(), Err(RuleProblem::TooManyConditions));
    assert_eq!(rule(1, vec![Condition::NameContains { text: "x".repeat(2000) }], "x").check(), Err(RuleProblem::TextTooLong));
    let tag_zero = Rule { action: Action::Tag { tag: 0 }, ..rule(1, vec![ext(&["a"])], "x") };
    assert_eq!(tag_zero.check(), Err(RuleProblem::UnknownTag));
}

#[test]
fn una_plantilla_que_intenta_salir_de_la_carpeta_no_es_valida() {
    let check = |template: &str| rule(1, vec![ext(&["a"])], template).check();
    assert_eq!(check("../fuera"), Err(RuleProblem::DestinationEscapes));
    assert_eq!(check("dentro/../../fuera"), Err(RuleProblem::DestinationEscapes));
    assert_eq!(check("a\\..\\b"), Err(RuleProblem::DestinationEscapes));
    assert_eq!(check("\\raiz"), Err(RuleProblem::BadTemplate));
    assert_eq!(check("C:fotos"), Err(RuleProblem::BadTemplate));
    assert_eq!(check(".oculta/x"), Err(RuleProblem::BadTemplate));
    assert_eq!(check("a/con*comodin"), Err(RuleProblem::BadTemplate));
    assert_eq!(check("NUL"), Err(RuleProblem::BadTemplate));
    assert_eq!(check("{year"), Err(RuleProblem::BadTemplate));
    assert_eq!(check("year}"), Err(RuleProblem::BadTemplate));
    assert_eq!(check("{usuario}"), Err(RuleProblem::UnknownVariable));
    assert_eq!(check("  "), Err(RuleProblem::EmptyTemplate));
    assert_eq!(check("./"), Err(RuleProblem::EmptyTemplate));
    assert_eq!(check("{category}/{year}-{month}/{day} {ext} {name}"), Ok(()));
}

#[test]
fn el_plan_dice_de_donde_a_donde_va_cada_fichero_sin_tocar_el_disco() {
    let d = dir();
    let root = d.path();
    let rules = [rule(7, vec![Condition::Category { categories: vec![FileCategory::Image] }], "{category}/{year}/{month}-{day}"), rule(8, vec![ext(&["PDF"])], "docs/{ext}")];
    let facts = [file(root.join("playa.JPG"), 10), file(root.join("informe.pdf"), 20), file(root.join("notas.txt"), 30)];
    let plan = plan_with(root, &rules, &facts, &protected(), &[]).unwrap();
    assert_eq!(dests(&plan), vec![(root.join("Images/2024/03-15/playa.JPG"), None), (root.join("docs/pdf/informe.pdf"), None)]);
    assert_eq!((plan.steps[0].rule_id, plan.steps[0].size, plan.steps[0].modified), (7, 10, Some(MARCH_2024)));
    assert!(plan.skipped.is_empty() && !plan.truncated && plan.invalid_rules.is_empty());
    assert_eq!(fs::read_dir(root).unwrap().count(), 0);
}

#[test]
fn la_fecha_de_la_plantilla_usa_el_desfase_horario_local() {
    let d = dir();
    let late = FileFact { modified: Some(1_704_063_600), ..file(d.path().join("a.jpg"), 1) };
    let rules = [rule(1, vec![ext(&["jpg"])], "{year}-{month}-{day}")];
    let prot = protected();
    let probe = |_: &Path| Probe::Missing;
    let utc = PlanContext { probe: &probe, ..PlanContext::on_disk(NOW, 0, &prot) };
    let madrid = PlanContext { probe: &probe, ..PlanContext::on_disk(NOW, 3600, &prot) };
    assert_eq!(dests(&plan(d.path(), &rules, std::slice::from_ref(&late), &utc).unwrap())[0].0, d.path().join("2023-12-31/a.jpg"));
    assert_eq!(dests(&plan(d.path(), &rules, &[late], &madrid).unwrap())[0].0, d.path().join("2024-01-01/a.jpg"));
}

#[test]
fn la_primera_regla_activa_que_se_aplica_decide() {
    let d = dir();
    let mut rules = vec![rule(1, vec![ext(&["jpg"])], "primera"), rule(2, vec![ext(&["jpg"])], "segunda")];
    let facts = [file(d.path().join("a.jpg"), 1)];
    assert_eq!(dests(&plan_with(d.path(), &rules, &facts, &protected(), &[]).unwrap())[0].0, d.path().join("primera/a.jpg"));
    rules[0].enabled = false;
    assert_eq!(dests(&plan_with(d.path(), &rules, &facts, &protected(), &[]).unwrap())[0].0, d.path().join("segunda/a.jpg"));
}

#[test]
fn una_regla_con_problemas_se_ignora_y_se_informa() {
    let d = dir();
    let rules = [rule(1, vec![ext(&["jpg"])], "../fuera"), rule(2, vec![ext(&["jpg"])], "bien")];
    let plan = plan_with(d.path(), &rules, &[file(d.path().join("a.jpg"), 1)], &protected(), &[]).unwrap();
    assert_eq!(plan.invalid_rules, vec![(1, RuleProblem::DestinationEscapes)]);
    assert_eq!(dests(&plan)[0].0, d.path().join("bien/a.jpg"));
}

#[test]
fn una_regla_de_etiquetar_propone_la_etiqueta_sin_mover_nada() {
    let d = dir();
    let tagger = Rule { action: Action::Tag { tag: 3 }, ..rule(1, vec![Condition::Size { cmp: Cmp::Greater, bytes: 1000 }], "x") };
    let plan = plan_with(d.path(), &[tagger], &[file(d.path().join("grande.iso"), 5000), file(d.path().join("chico.iso"), 5)], &protected(), &[]).unwrap();
    assert_eq!(plan.steps.len(), 1);
    assert_eq!((plan.steps[0].source.clone(), plan.steps[0].action.clone()), (d.path().join("grande.iso"), StepAction::Tag { tag: 3 }));
}

#[test]
fn un_valor_de_plantilla_no_puede_colar_separadores_ni_puntos() {
    let d = dir();
    let rules = [rule(1, vec![Condition::NameMask { mask: "*".into() }], "por-nombre/{name}")];
    let odd = ["..txt", "a:b?.txt", "...", "con espacio .txt", "CON.txt"];
    let facts: Vec<FileFact> = odd.iter().map(|n| file(d.path().join(n), 1)).collect();
    let plan = plan_with(d.path(), &rules, &facts, &protected(), &[]).unwrap();
    for (dest, _) in dests(&plan) {
        assert!(dest.starts_with(d.path().join("por-nombre")), "{dest:?}");
        assert_eq!(dest.components().count(), d.path().components().count() + 3, "{dest:?}");
        assert!(!dest.components().any(|c| c.as_os_str() == ".."));
    }
    assert_eq!(dests(&plan).iter().map(|(p, _)| p.parent().unwrap().file_name().unwrap().to_str().unwrap().to_owned()).collect::<Vec<_>>(), ["a_b_", "con espacio"]);
    assert_eq!(reasons(&plan), [SkipReason::Hidden, SkipReason::Hidden, SkipReason::InvalidName]);
}

#[test]
fn un_fichero_sin_extension_o_sin_fecha_usa_la_etiqueta_o_se_salta() {
    let d = dir();
    let rules = [rule(1, vec![Condition::NameContains { text: "a".into() }], "{ext}"), rule(2, vec![Condition::NameContains { text: "b".into() }], "{year}")];
    let facts = [file(d.path().join("a"), 1), FileFact { modified: None, ..file(d.path().join("b.txt"), 1) }];
    let plan = plan_with(d.path(), &rules, &facts, &protected(), &[]).unwrap();
    assert_eq!(dests(&plan), vec![(d.path().join("no-extension/a"), None)]);
    assert_eq!(plan.skipped, vec![Skipped { path: d.path().join("b.txt"), reason: SkipReason::NoDate, rule_id: Some(2) }]);
}

#[test]
fn nunca_se_propone_mover_carpetas_enlaces_ocultos_ni_ficheros_en_uso() {
    let d = dir();
    let root = d.path();
    let rules = [rule(1, vec![Condition::NameMask { mask: "*".into() }], "ordenado")];
    let kind = |name: &str, kind| FileFact { kind, ..file(root.join(name), 1) };
    let facts = [
        kind("carpeta", FactKind::Dir), kind("enlace.jpg", FactKind::Symlink), kind("tuberia", FactKind::Other), file(root.join(".bashrc"), 1),
        FileFact { hidden: true, ..file(root.join("oculto-por-atributo.txt"), 1) }, file(root.join("pelicula.mkv.part"), 1), file(root.join("iso.crdownload"), 1),
        file(root.join(".copia.bin.duxpart"), 1), file(root.join("copia.bin.DUXPART"), 1), file(root.join("~$informe.docx"), 1), file(root.join("normal.txt"), 1),
    ];
    let plan = plan_with(root, &rules, &facts, &protected(), &[]).unwrap();
    assert_eq!(dests(&plan), vec![(root.join("ordenado/normal.txt"), None)]);
    use SkipReason::*;
    assert_eq!(reasons(&plan), [Directory, Symlink, NotRegular, Hidden, Hidden, InUse, InUse, Hidden, InUse, InUse]);
}

#[test]
fn nada_de_fuera_de_la_carpeta_que_se_organiza_entra_en_el_plan() {
    let d = dir();
    let root = d.path().join("descargas");
    let rules = [rule(1, vec![Condition::NameMask { mask: "*".into() }], "x")];
    let facts = [file(d.path().join("vecino.txt"), 1), file(root.join("sub/profundo.txt"), 1), file(root.join("../escapa.txt"), 1), file(PathBuf::from("relativo.txt"), 1), file(root.join("ok.txt"), 1)];
    let plan = plan_with(&root, &rules, &facts, &protected(), &[]).unwrap();
    assert_eq!(dests(&plan), vec![(root.join("x/ok.txt"), None)]);
    use SkipReason::*;
    assert_eq!(reasons(&plan), [OutsideRoot, OutsideRoot, InvalidPath, InvalidPath]);
}

#[test]
fn no_se_organizan_carpetas_del_sistema_ni_la_personal_entera_ni_las_ocultas() {
    let prot = Protected { app: vec![PathBuf::from("/home/ana/Programas/dux")], ..protected() };
    let refuse = |path: &str| prot.refuse_root(Path::new(path));
    assert_eq!(refuse("/"), Some(Refusal::FilesystemRoot));
    assert_eq!(refuse("relativa"), Some(Refusal::NotAbsolute));
    assert_eq!(refuse("/home/ana/../ana/Descargas"), Some(Refusal::NotAbsolute));
    assert_eq!(refuse("/usr"), Some(Refusal::SystemFolder));
    assert_eq!(refuse("/usr/share/doc"), Some(Refusal::SystemFolder));
    assert_eq!(refuse("/home"), Some(Refusal::SystemFolder));
    assert_eq!(refuse("/home/ana"), Some(Refusal::HomeFolder));
    assert_eq!(refuse("/home/ana/"), Some(Refusal::HomeFolder));
    assert_eq!(refuse("/home/ana/.config/app"), Some(Refusal::HiddenFolder));
    assert_eq!(refuse("/home/ana/.ssh"), Some(Refusal::HiddenFolder));
    assert_eq!(refuse("/mnt/disco/.Trash-1000/files"), Some(Refusal::HiddenFolder));
    assert_eq!(refuse("/home/ana/Library/Preferences"), Some(Refusal::ConfigFolder));
    assert_eq!(refuse("/home/ana/Programas/dux/datos"), Some(Refusal::AppFolder));
    assert_eq!(refuse("/home/ana/Descargas"), None);
    assert_eq!(refuse("/mnt/disco/fotos"), None);
    assert_eq!(plan_with(Path::new("/etc"), &[], &[], &prot, &[]), Err(Refusal::SystemFolder));
}

#[test]
fn una_carpeta_personal_dentro_de_una_del_sistema_si_se_puede_organizar_por_dentro() {
    let prot = Protected { home: Some(PathBuf::from("/var/home/ana")), ..protected() };
    assert_eq!(prot.refuse_root(Path::new("/var/home/ana/Descargas")), None);
    assert_eq!(prot.refuse_root(Path::new("/var/home/ana")), Some(Refusal::HomeFolder));
    assert_eq!(prot.refuse_root(Path::new("/var/home")), Some(Refusal::SystemFolder));
    assert_eq!(prot.refuse_root(Path::new("/var/lib")), Some(Refusal::SystemFolder));
}

#[test]
fn los_ficheros_de_la_propia_aplicacion_no_se_mueven_ni_reciben_nada() {
    let d = dir();
    let root = d.path();
    let prot = Protected { app: vec![root.join("dux-portable.exe"), root.join("DuxDatos")], ..protected() };
    let rules = [rule(1, vec![ext(&["exe"])], "Programas"), rule(2, vec![ext(&["txt"])], "DuxDatos/notas")];
    let plan = plan_with(root, &rules, &[file(root.join("dux-portable.exe"), 1), file(root.join("otro.exe"), 1), file(root.join("a.txt"), 1)], &prot, &[]).unwrap();
    assert_eq!(dests(&plan), vec![(root.join("Programas/otro.exe"), None)]);
    assert_eq!(reasons(&plan), [SkipReason::AppFile, SkipReason::ProtectedDest]);
}

#[test]
fn un_destino_absoluto_solo_vale_si_la_aplicacion_permitio_esa_raiz() {
    let d = dir();
    let (root, other) = (d.path().join("descargas"), d.path().join("fotos"));
    let rules = [rule(1, vec![ext(&["jpg"])], other.join("{year}").to_str().unwrap()), rule(2, vec![ext(&["sh"])], "/usr/local/bin")];
    let facts = [file(root.join("a.jpg"), 1), file(root.join("b.sh"), 1)];
    let closed = plan_with(&root, &rules, &facts, &protected(), &[]).unwrap();
    assert!(closed.steps.is_empty());
    assert_eq!(reasons(&closed), [SkipReason::DestOutsideRoot, SkipReason::DestOutsideRoot]);
    let prot = protected();
    let probe = |_: &Path| Probe::Missing;
    let roots = [other.clone(), PathBuf::from("/usr/local")];
    let open = PlanContext { probe: &probe, extra_dest_roots: &roots, ..PlanContext::on_disk(NOW, 0, &prot) };
    let opened = plan(&root, &rules, &facts, &open).unwrap();
    assert_eq!(dests(&opened), vec![(other.join("2024/a.jpg"), None)]);
    assert_eq!(reasons(&opened), [SkipReason::ProtectedDest]);
    assert!(validate_plan(&opened, &PlanContext { probe: &|p: &Path| if p.ends_with("a.jpg") && p.starts_with(&root) { Probe::File } else { Probe::Missing }, extra_dest_roots: &roots, ..PlanContext::on_disk(NOW, 0, &prot) }).is_empty());
}

#[test]
fn se_detectan_las_colisiones_con_el_disco_y_dentro_del_plan() {
    let d = dir();
    let root = d.path();
    let rules = [rule(1, vec![ext(&["jpg"])], "fotos"), rule(2, vec![ext(&["png"])], "raras")];
    let facts = [file(root.join("a.jpg"), 1), file(root.join("b.jpg"), 1), file(root.join("c.png"), 1)];
    let known = [(root.join("fotos"), Probe::Dir), (root.join("fotos/a.jpg"), Probe::File), (root.join("raras"), Probe::Dir), (root.join("raras/c.png"), Probe::Unknown)];
    let plan = plan_with(root, &rules, &facts, &protected(), &known).unwrap();
    assert_eq!(dests(&plan), vec![(root.join("fotos/a.jpg"), Some(Conflict::Exists)), (root.join("fotos/b.jpg"), None), (root.join("raras/c.png"), Some(Conflict::Unverifiable))]);
    assert_eq!(plan.conflicts(), 2);
}

#[test]
fn un_destino_que_pasa_por_un_fichero_o_un_enlace_queda_bloqueado() {
    let d = dir();
    let root = d.path();
    let rules = [rule(1, vec![ext(&["jpg"])], "fotos/2024"), rule(2, vec![ext(&["txt"])], "enlazada/dentro")];
    let known = [(root.join("fotos"), Probe::File), (root.join("enlazada"), Probe::Symlink)];
    let plan = plan_with(root, &rules, &[file(root.join("a.jpg"), 1), file(root.join("b.txt"), 1)], &protected(), &known).unwrap();
    assert!(plan.steps.is_empty());
    assert_eq!(reasons(&plan), [SkipReason::DestBlocked, SkipReason::DestBlocked]);
}

#[test]
fn el_plan_no_pasa_del_limite_de_elementos() {
    let d = dir();
    let rules = [rule(1, vec![ext(&["txt"])], "t")];
    let facts: Vec<FileFact> = (0..25).map(|i| file(d.path().join(format!("{i}.txt")), 1)).collect();
    let prot = protected();
    let probe = |_: &Path| Probe::Missing;
    let ctx = PlanContext { probe: &probe, max_items: 10, ..PlanContext::on_disk(NOW, 0, &prot) };
    let small = plan(d.path(), &rules, &facts, &ctx).unwrap();
    assert_eq!((small.steps.len(), small.truncated), (10, true));
    let full = plan_with(d.path(), &rules, &facts, &prot, &[]).unwrap();
    assert_eq!((full.steps.len(), full.truncated), (25, false));
    assert_eq!(validate_plan(&full, &ctx)[0], PlanIssue { step: None, kind: IssueKind::TooManyItems });
}

/// Un plan real sobre el disco y su contexto de validación.
fn real_plan(root: &Path, prot: &Protected) -> Plan {
    for name in ["a.jpg", "b.jpg", "c.pdf"] {
        fs::write(root.join(name), b"x").unwrap();
    }
    let facts = scan(root, prot, 100, &AtomicBool::new(false)).unwrap().facts;
    plan(root, &factory_rules(), &facts, &PlanContext::on_disk(NOW, 0, prot)).unwrap()
}

#[test]
fn un_plan_recien_hecho_pasa_la_validacion_tambien_tras_viajar_como_json() {
    let d = dir();
    let prot = protected();
    let made = real_plan(d.path(), &prot);
    assert_eq!(made.steps.len(), 3);
    let back: Plan = serde_json::from_str(&serde_json::to_string(&made).unwrap()).unwrap();
    assert_eq!(back, made);
    assert_eq!(validate_plan(&back, &PlanContext::on_disk(NOW, 0, &prot)), vec![]);
}

#[test]
fn la_validacion_rechaza_un_plan_manipulado() {
    let d = dir();
    let root = d.path();
    let prot = protected();
    let made = real_plan(root, &prot);
    fs::write(root.join(".secreto"), b"x").unwrap();
    fs::write(root.join("bajando.part"), b"x").unwrap();
    fs::create_dir(root.join("carpeta")).unwrap();
    fs::create_dir(root.join("Images")).unwrap();
    fs::write(root.join("Images/b.jpg"), b"ya estaba").unwrap();
    let step = |source: PathBuf, dest: PathBuf| Step { source, action: StepAction::Move { dest, conflict: None }, rule_id: 1, size: 1, modified: None };
    let forged = Plan {
        steps: vec![
            made.steps[0].clone(),
            step(root.join("b.jpg"), root.join("Images/b.jpg")),
            step(root.join("c.pdf"), root.join("../fuera/c.pdf")),
            step(root.join("c.pdf"), d.path().parent().unwrap().join("c.pdf")),
            step(root.join("c.pdf"), root.join("x/otro-nombre.pdf")),
            step(root.join("c.pdf"), root.join("c.pdf")),
            step(root.join("c.pdf"), root.join(".oculta/c.pdf")),
            step(root.join("Images/b.jpg"), root.join("x/b.jpg")),
            step(root.join(".secreto"), root.join("x/.secreto")),
            step(root.join("bajando.part"), root.join("x/bajando.part")),
            step(root.join("carpeta"), root.join("x/carpeta")),
            step(root.join("no-existe.txt"), root.join("x/no-existe.txt")),
            step(root.join("a.jpg"), root.join("x/a.jpg")),
            step(PathBuf::from("/etc/passwd"), root.join("x/passwd")),
        ],
        ..made
    };
    use IssueKind::*;
    let found: Vec<(usize, IssueKind)> = validate_plan(&forged, &PlanContext::on_disk(NOW, 0, &prot)).into_iter().map(|i| (i.step.unwrap(), i.kind)).collect();
    assert_eq!(
        found,
        vec![
            (1, UnflaggedConflict(Conflict::Exists)),
            (2, Dest(SkipReason::InvalidPath)),
            (3, DuplicateSource),
            (4, DuplicateSource),
            (5, DuplicateSource),
            (6, DuplicateSource),
            (7, Source(SkipReason::OutsideRoot)),
            (8, Source(SkipReason::Hidden)),
            (9, Source(SkipReason::InUse)),
            (10, Source(SkipReason::Directory)),
            (11, SourceMissing),
            (12, DuplicateSource),
            (13, Source(SkipReason::OutsideRoot)),
        ]
    );
    let single = |source: &str, dest: PathBuf| {
        let one = Plan { steps: vec![step(root.join(source), dest)], ..forged.clone() };
        validate_plan(&one, &PlanContext::on_disk(NOW, 0, &prot)).into_iter().map(|i| i.kind).collect::<Vec<_>>()
    };
    assert_eq!(single("c.pdf", d.path().parent().unwrap().join("c.pdf")), [Dest(SkipReason::DestOutsideRoot)]);
    assert_eq!(single("c.pdf", root.join("x/otro-nombre.pdf")), [Renamed]);
    assert_eq!(single("c.pdf", root.join("c.pdf")), [Dest(SkipReason::DestOutsideRoot)]);
    assert_eq!(single("c.pdf", root.join(".oculta/c.pdf")), [Dest(SkipReason::ProtectedDest)]);
    assert_eq!(single("c.pdf", root.join("Images/b.jpg/c.pdf")), [Dest(SkipReason::DestBlocked)]);
    let moved_root = Plan { root: PathBuf::from("/etc"), ..forged };
    assert_eq!(validate_plan(&moved_root, &PlanContext::on_disk(NOW, 0, &prot)), vec![PlanIssue { step: None, kind: Root(Refusal::SystemFolder) }]);
}

#[test]
fn el_escaneo_lee_solo_el_primer_nivel_y_no_sigue_enlaces() {
    let d = dir();
    let root = d.path();
    fs::write(root.join("b.txt"), b"hola").unwrap();
    fs::create_dir(root.join("sub")).unwrap();
    fs::write(root.join("sub/dentro.txt"), b"x").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(root.join("sub"), root.join("a-enlace")).unwrap();
    let found = scan(root, &protected(), 100, &AtomicBool::new(false)).unwrap();
    let seen: Vec<(String, FactKind, u64)> = found.facts.iter().map(|f| (f.path.file_name().unwrap().to_string_lossy().into_owned(), f.kind, f.size)).collect();
    #[cfg(unix)]
    assert_eq!(seen[0].0, "a-enlace");
    #[cfg(unix)]
    assert_eq!(seen[0].1, FactKind::Symlink);
    assert!(seen.contains(&("b.txt".into(), FactKind::File, 4)));
    assert!(seen.iter().any(|s| s.0 == "sub" && s.1 == FactKind::Dir));
    assert!(!seen.iter().any(|s| s.0 == "dentro.txt"));
    assert!(found.facts.iter().all(|f| f.modified.is_some()) && !found.truncated);
}

#[test]
fn el_escaneo_respeta_el_tope_y_la_cancelacion() {
    let d = dir();
    for i in 0..10 {
        fs::write(d.path().join(format!("{i}.txt")), b"").unwrap();
    }
    let cut = scan(d.path(), &protected(), 4, &AtomicBool::new(false)).unwrap();
    assert_eq!((cut.facts.len(), cut.truncated), (4, true));
    assert_eq!(scan(d.path(), &protected(), 100, &AtomicBool::new(true)), Err(ScanError::Failed(crate::ExtrasError::Cancelled)));
}

#[cfg(unix)]
#[test]
fn no_se_escanea_un_enlace_ni_una_carpeta_cuya_ruta_real_esta_protegida() {
    let d = dir();
    let secret = d.path().join("reservada");
    fs::create_dir_all(secret.join("dentro")).unwrap();
    fs::create_dir(d.path().join("normal")).unwrap();
    std::os::unix::fs::symlink(&secret, d.path().join("atajo")).unwrap();
    let prot = Protected { system: vec![fs::canonicalize(&secret).unwrap()], ..protected() };
    let cancel = AtomicBool::new(false);
    assert_eq!(scan(&d.path().join("atajo"), &prot, 10, &cancel), Err(ScanError::Refused(Refusal::Symlink)));
    assert_eq!(scan(&d.path().join("atajo/dentro"), &prot, 10, &cancel), Err(ScanError::Refused(Refusal::SystemFolder)));
    assert_eq!(scan(&d.path().join("no-existe"), &prot, 10, &cancel), Err(ScanError::Refused(Refusal::NotADirectory)));
    assert_eq!(scan(&d.path().join("normal"), &prot, 10, &cancel).map(|s| s.facts.len()), Ok(0));
}

#[cfg(unix)]
#[test]
fn un_fichero_de_nombre_no_utf8_se_mueve_conservando_su_nombre() {
    use std::os::unix::ffi::OsStrExt;
    let d = dir();
    let odd = d.path().join(std::ffi::OsStr::from_bytes(b"fo\xf1o.jpg"));
    fs::write(&odd, b"x").unwrap();
    let prot = protected();
    let ctx = PlanContext::on_disk(NOW, 0, &prot);
    let facts = scan(d.path(), &prot, 10, &AtomicBool::new(false)).unwrap().facts;
    let made = plan(d.path(), &[rule(1, vec![ext(&["jpg"])], "{category}/{name}")], &facts, &ctx).unwrap();
    let (dest, _) = dests(&made)[0].clone();
    assert_eq!(dest.file_name(), odd.file_name());
    assert!(dest.starts_with(d.path().join("Images")));
    let back: Plan = serde_json::from_str(&serde_json::to_string(&made).unwrap()).unwrap();
    assert_eq!(back, made);
    assert!(validate_plan(&back, &ctx).is_empty());
}

#[test]
fn las_reglas_de_fabrica_son_validas_y_ordenan_por_tipo() {
    let d = dir();
    let rules = factory_rules();
    assert_eq!(rules.len(), 6);
    assert!(rules.iter().all(|r| r.check().is_ok() && r.enabled));
    let names = ["foto.png", "carta.docx", "clip.mp4", "tema.mp3", "copia.7z", "setup.msi", "main.rs", "raro.xyz"];
    let facts: Vec<FileFact> = names.iter().map(|n| file(d.path().join(n), 1)).collect();
    let plan = plan_with(d.path(), &rules, &facts, &protected(), &[]).unwrap();
    let folders: Vec<String> = dests(&plan).iter().map(|(p, _)| p.parent().unwrap().file_name().unwrap().to_string_lossy().into_owned()).collect();
    assert_eq!(folders, ["Images", "Documents", "Videos", "Audio", "Archives", "Installers"]);
}

#[test]
fn las_reglas_se_guardan_y_se_cargan_y_un_fichero_corrupto_no_da_reglas() {
    let d = dir();
    let file = d.path().join("rules.json");
    let set = RuleSet::factory();
    set.save(&file).unwrap();
    assert_eq!(RuleSet::load(&file), (set.clone(), LoadOutcome::Loaded { dropped: 0 }));
    let mut json: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    let extra = serde_json::json!([
        {"id": 1, "name": "id repetido", "conditions": [], "action": {"type": "tag", "tag": 1}},
        {"id": 50, "name": "x".repeat(5000), "conditions": [], "action": {"type": "tag", "tag": 1}},
        {"id": 51, "name": "rota pero corregible", "conditions": [], "action": {"type": "move_to", "template": "../x"}}
    ]);
    json["rules"].as_array_mut().unwrap().extend(extra.as_array().unwrap().iter().cloned());
    fs::write(&file, json.to_string()).unwrap();
    let (loaded, outcome) = RuleSet::load(&file);
    assert_eq!((loaded.rules.len(), outcome), (7, LoadOutcome::Loaded { dropped: 2 }));
    assert!(loaded.rules[6].enabled && loaded.rules[6].check().is_err());
    fs::write(&file, r#"{"version":1,"rules":[{"id":1,"name":"x","conditions":[{"type":"borrar_todo"}],"action":{"type":"tag","tag":1}}]}"#).unwrap();
    let (broken, outcome) = RuleSet::load(&file);
    assert!(broken.rules.is_empty());
    assert!(matches!(outcome, LoadOutcome::Corrupt { moved_to: Some(_) }));
}

#[test]
fn los_ficheros_en_uso_se_reconocen_por_extension_o_por_nombre() {
    for name in ["video.mp4.part", "setup.exe.crdownload", ".x.duxpart", "a.TMP", "~$carta.docx", ".~lock.hoja.ods#", "datos.db.lock"] {
        assert!(is_in_use(std::ffi::OsStr::new(name)), "{name}");
    }
    for name in ["partitura.pdf", "part", "informe.docx"] {
        assert!(!is_in_use(std::ffi::OsStr::new(name)), "{name}");
    }
}
