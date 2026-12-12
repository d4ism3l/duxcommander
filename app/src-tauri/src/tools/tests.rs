use std::fs;
use std::sync::mpsc::Receiver;

use dux_vfs::{LocalVfs, Vfs};
use tauri::ipc::InvokeResponseBody;

use super::*;

fn listing(dir: &Path) -> Listing {
    let mut entries = LocalVfs.list(dir).unwrap();
    entries.sort_by(|a, b| a.display.cmp(&b.display));
    Listing { archive: None, remote: None, comments: None, dir: dir.to_path_buf(), entries }
}

fn index(listing: &Listing, name: &str) -> u32 {
    listing.entries.iter().position(|e| e.display == name).unwrap() as u32
}

fn rules() -> RulesDto {
    RulesDto {
        name_template: "[N]".into(),
        ext_template: "[E]".into(),
        search: String::new(),
        replace: String::new(),
        regex: false,
        case_sensitive: false,
        counter_start: 1,
        counter_step: 1,
        counter_digits: 1,
        case: CaseMode::Unchanged,
        only_first: false,
        include_ext: true,
        manual_names: Vec::new(),
        tz_offset_min: 0,
    }
}

fn write(path: &Path, data: &[u8], secs: u64) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, data).unwrap();
    fs::File::options().write(true).open(path).unwrap().set_modified(UNIX_EPOCH + Duration::from_secs(secs)).unwrap();
}

const T0: u64 = 1_700_000_000;

fn pair() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let (left, right) = (tmp.path().join("izq"), tmp.path().join("der"));
    fs::create_dir_all(&left).unwrap();
    fs::create_dir_all(&right).unwrap();
    (tmp, left, right)
}

fn sync_options(mode: ModeDto) -> SyncOptionsDto {
    SyncOptionsDto { recursive: true, by_content: false, ignore_hidden: false, mask: String::new(), mode }
}

fn channel<T>() -> (Channel<T>, Receiver<serde_json::Value>) {
    let (tx, rx) = std::sync::mpsc::channel();
    let channel = Channel::new(move |body| {
        if let InvokeResponseBody::Json(json) = body {
            let _ = tx.send(serde_json::from_str(&json).unwrap());
        }
        Ok(())
    });
    (channel, rx)
}

fn last(rx: &Receiver<serde_json::Value>) -> serde_json::Value {
    loop {
        let msg = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        if msg["phase"] != "running" && msg["phase"] != "scanning" {
            return msg;
        }
    }
}

fn plan_of(left: &Path, right: &Path, mode: ModeDto) -> StoredPlan {
    build_plan(left, right, &sync_options(mode), &AtomicBool::new(false), &mut |_| {}).unwrap()
}

fn run_plan(stored: &StoredPlan, confirm_delete: bool, delete: &DeleteFn<'_>) -> Result<SyncOutcome, String> {
    let exec = SyncExec {
        left_root: &stored.left.path,
        right_root: &stored.right.path,
        plan: &stored.plan,
        confirm_delete,
        options: &JobOptions::default(),
        control: &Control::default(),
        cancel: &AtomicBool::new(false),
        delete,
    };
    execute_plan(&exec, &mut |_| {})
}

fn remove_for_real(path: &Path) -> Result<Option<UndoRecord>, String> {
    let removed = if fs::symlink_metadata(path).map_err(|e| e.kind().to_string())?.is_dir() { fs::remove_dir(path) } else { fs::remove_file(path) };
    removed.map(|()| None).map_err(|e| e.kind().to_string())
}

#[test]
fn las_reglas_de_la_interfaz_se_traducen_a_las_de_la_herramienta() {
    let dto = RulesDto {
        name_template: "[N]-[C]".into(),
        search: "a".into(),
        replace: "b".into(),
        regex: true,
        case_sensitive: true,
        counter_start: 5,
        counter_step: 2,
        counter_digits: 99,
        case: CaseMode::Upper,
        tz_offset_min: -120,
        ..rules()
    };
    let translated = rules_from(&dto);
    assert_eq!(translated.name_template, "[N]-[C]");
    assert_eq!(translated.counter, Counter { start: 5, step: 2, digits: 20 });
    assert_eq!(translated.search_replace, Some(SearchReplace { search: "a".into(), replace: "b".into(), regex: true, case_sensitive: true, ..Default::default() }));
    assert_eq!(translated.case, CaseMode::Upper);
    assert_eq!(translated.utc_offset_secs, 7200);

    assert_eq!(rules_from(&rules()).search_replace, None);
    assert_eq!(rules_from(&RulesDto { tz_offset_min: 300, ..rules() }).utc_offset_secs, -18_000);
    assert_eq!(rules_from(&RulesDto { tz_offset_min: 99_999, ..rules() }).utc_offset_secs, 0);
    let case: CaseMode = serde_json::from_str("\"first_of_each_word\"").unwrap();
    assert_eq!(case, CaseMode::FirstOfEachWord);
}

#[test]
fn la_vista_previa_da_el_estado_de_cada_fila_sin_tocar_el_disco() {
    let tmp = tempfile::tempdir().unwrap();
    for name in ["a.txt", "b.txt", "c.txt", "ocupado.txt"] {
        fs::write(tmp.path().join(name), name).unwrap();
    }
    let l = listing(tmp.path());
    let picked = [index(&l, "a.txt"), index(&l, "b.txt"), index(&l, "c.txt")];

    let numbered = rename_preview(&RenameSource::Listing(&l, &picked), &RulesDto { name_template: "foto[C]".into(), counter_digits: 2, ..rules() }).unwrap();
    let rows: Vec<(&str, &str, &str)> = numbered.rows.iter().map(|r| (r.from.as_str(), r.to.as_str(), r.status)).collect();
    assert_eq!(rows, [("a.txt", "foto01.txt", "ok"), ("b.txt", "foto02.txt", "ok"), ("c.txt", "foto03.txt", "ok")]);
    assert_eq!((numbered.ok, numbered.blocked), (3, 0));

    let same = rename_preview(&RenameSource::Listing(&l, &picked), &rules()).unwrap();
    assert!(same.rows.iter().all(|r| r.status == "unchanged"));

    let clash = rename_preview(&RenameSource::Listing(&l, &picked), &RulesDto { name_template: "igual".into(), ..rules() }).unwrap();
    assert!(clash.rows.iter().all(|r| r.status == "collision" && r.reason.as_deref() == Some("batch")));
    assert_eq!(clash.blocked, 3);

    let taken = rename_preview(&RenameSource::Listing(&l, &picked[..1]), &RulesDto { name_template: "ocupado".into(), ..rules() }).unwrap();
    assert_eq!((taken.rows[0].status, taken.rows[0].reason.as_deref()), ("collision", Some("existing")));

    let invalid = rename_preview(&RenameSource::Listing(&l, &picked[..1]), &RulesDto { name_template: String::new(), ext_template: String::new(), ..rules() }).unwrap();
    assert_eq!((invalid.rows[0].status, invalid.rows[0].reason.as_deref()), ("invalid", Some("empty")));

    assert_eq!(rename_preview(&RenameSource::Listing(&l, &picked), &RulesDto { name_template: "[".into(), ..rules() }).err(), Some("invalid_template".to_owned()));
    assert_eq!(rename_preview(&RenameSource::Listing(&l, &[]), &rules()).err(), Some("nothing_selected".to_owned()));
    assert_eq!(rename_preview(&RenameSource::Listing(&l, &[99]), &rules()).err(), Some("index_out_of_range".to_owned()));
    assert!(tmp.path().join("a.txt").exists());
}

#[test]
fn aplicar_renombra_guarda_el_registro_y_deshacer_lo_revierte() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("a.txt"), "A").unwrap();
    fs::write(tmp.path().join("b.txt"), "B").unwrap();
    let l = listing(tmp.path());
    let tools = Tools::default();
    assert!(!tools.rename_can_undo());
    assert_eq!(tools.rename_undo().err(), Some("nothing_to_undo".to_owned()));

    let blocked = tools.rename_apply(&RenameSource::Listing(&l, &[0, 1]), &RulesDto { name_template: "igual".into(), ..rules() });
    assert_eq!(blocked.err(), Some("rename_blocked".to_owned()));
    assert!(tmp.path().join("a.txt").exists() && !tools.rename_can_undo());

    let applied = tools.rename_apply(&RenameSource::Listing(&l, &[0, 1]), &RulesDto { name_template: "x-[N]".into(), ..rules() }).unwrap();
    assert_eq!(applied, RenameAppliedDto { renamed: 2, skipped: 0, error: None, can_undo: true });
    assert_eq!(fs::read_to_string(tmp.path().join("x-a.txt")).unwrap(), "A");
    assert!(!tmp.path().join("a.txt").exists());

    let undone = tools.rename_undo().unwrap();
    assert_eq!((undone.undone, undone.error, undone.can_undo), (2, None, false));
    assert_eq!(fs::read_to_string(tmp.path().join("b.txt")).unwrap(), "B");
    assert!(!tmp.path().join("x-b.txt").exists() && !tools.rename_can_undo());
}

#[test]
fn renombra_rutas_de_varias_carpetas_y_rechaza_listas_peligrosas() {
    let tmp = tempfile::tempdir().unwrap();
    let (a, b) = (tmp.path().join("uno"), tmp.path().join("dos"));
    fs::create_dir_all(&a).unwrap();
    fs::create_dir_all(&b).unwrap();
    fs::write(a.join("foto.jpg"), "1").unwrap();
    fs::write(b.join("foto.jpg"), "2").unwrap();
    fs::write(b.join("nota.txt"), "3").unwrap();
    let s = |p: std::path::PathBuf| p.to_string_lossy().into_owned();
    let paths = vec![s(a.join("foto.jpg")), s(b.join("foto.jpg")), s(b.join("nota.txt"))];

    // el mismo nombre nuevo en carpetas distintas no choca; en la misma sí
    let preview = rename_preview(&RenameSource::Paths(&paths), &RulesDto { name_template: "[P]-[N]".into(), ..rules() }).unwrap();
    assert_eq!(preview.rows.iter().map(|r| r.to.as_str()).collect::<Vec<_>>(), ["uno-foto.jpg", "dos-foto.jpg", "dos-nota.txt"]);
    assert_eq!((preview.ok, preview.blocked), (3, 0));
    let clash = rename_preview(&RenameSource::Paths(&paths), &RulesDto { name_template: "x".into(), ext_template: "jpg".into(), ..rules() }).unwrap();
    assert_eq!(clash.blocked, 2);

    let tools = Tools::default();
    let applied = tools.rename_apply(&RenameSource::Paths(&paths), &RulesDto { name_template: "[P]-[N]".into(), ..rules() }).unwrap();
    assert_eq!(applied.renamed, 3);
    assert_eq!(fs::read_to_string(a.join("uno-foto.jpg")).unwrap(), "1");
    assert_eq!(fs::read_to_string(b.join("dos-nota.txt")).unwrap(), "3");
    assert_eq!(tools.rename_undo().unwrap().undone, 3);
    assert!(b.join("foto.jpg").exists());

    let err = |list: Vec<String>| rename_preview(&RenameSource::Paths(&list), &rules()).err();
    assert_eq!(err(vec![]), Some("nothing_selected".to_owned()));
    assert_eq!(err(vec!["relativa.txt".into()]), Some("invalid_path".to_owned()));
    assert_eq!(err(vec![s(a.join("foto.jpg")), s(a.join("foto.jpg"))]), Some("rename_duplicate".to_owned()));
    assert_eq!(err(vec![s(b.clone()), s(b.join("nota.txt"))]), Some("rename_nested".to_owned()));
    assert_eq!(err(vec![s(b.join("no-esta.txt"))]), Some("not_found".to_owned()));
    // un resultado de dentro de un comprimido no es una ruta del disco
    fs::write(tmp.path().join("c.zip"), "x").unwrap();
    assert!(err(vec![s(tmp.path().join("c.zip/dentro.txt"))]).is_some());
}

#[test]
fn comparar_paneles_devuelve_los_indices_de_lo_unico_y_lo_mas_nuevo_de_cada_lado() {
    let (_tmp, left, right) = pair();
    write(&left.join("igual.txt"), b"abc", T0);
    write(&right.join("igual.txt"), b"abc", T0);
    write(&left.join("solo_izq.txt"), b"a", T0);
    write(&right.join("solo_der.txt"), b"a", T0);
    write(&left.join("nuevo_izq.txt"), b"a", T0 + 100);
    write(&right.join("nuevo_izq.txt"), b"a", T0);
    write(&left.join("nuevo_der.txt"), b"a", T0);
    write(&right.join("nuevo_der.txt"), b"ab", T0 + 100);
    write(&left.join("distinto.txt"), b"a", T0);
    write(&right.join("distinto.txt"), b"ab", T0);
    write(&left.join("comun/dentro.txt"), b"a", T0);
    write(&right.join("comun/otro.txt"), b"a", T0);
    fs::create_dir(left.join("carpeta_izq")).unwrap();

    let (l, r) = (listing(&left), listing(&right));
    let marks = compare_marks(&l, &r).unwrap();
    let names = |listing: &Listing, picked: &[u32]| -> Vec<String> { picked.iter().map(|&i| listing.entries[i as usize].display.clone()).collect() };
    assert_eq!(names(&l, &marks.left), ["carpeta_izq", "distinto.txt", "nuevo_izq.txt", "solo_izq.txt"]);
    assert_eq!(names(&r, &marks.right), ["distinto.txt", "nuevo_der.txt", "solo_der.txt"]);
    assert_eq!((marks.equal, marks.errors), (1, 0));

    let hidden_from_panel = Listing { archive: None, remote: None, comments: None, dir: left.clone(), entries: l.entries.iter().filter(|e| e.display != "solo_izq.txt").cloned().collect() };
    let partial = compare_marks(&hidden_from_panel, &r).unwrap();
    assert_eq!(names(&hidden_from_panel, &partial.left), ["carpeta_izq", "distinto.txt", "nuevo_izq.txt"]);

    let gone = Listing { archive: None, remote: None, comments: None, dir: left.join("no-existe"), entries: Vec::new() };
    assert_eq!(compare_marks(&gone, &r).err(), Some("not_found".to_owned()));
}

#[test]
fn las_opciones_y_el_plan_se_traducen_entre_la_interfaz_y_la_herramienta() {
    let options = compare_options(&SyncOptionsDto { recursive: false, by_content: true, ignore_hidden: true, mask: " *.txt ".into(), mode: ModeDto::Both });
    assert!(!options.recursive && options.ignore_hidden);
    assert_eq!(options.method, CompareMethod::Content);
    assert_eq!(options.include_mask.as_deref(), Some("*.txt"));
    assert_eq!(options.max_entries, MAX_PLAN_ITEMS);
    assert_eq!(compare_options(&sync_options(ModeDto::Both)).include_mask, None);

    for (text, mode) in [
        ("left_to_right", SyncMode::LeftToRight),
        ("right_to_left", SyncMode::RightToLeft),
        ("both", SyncMode::Both),
        ("mirror_to_right", SyncMode::Mirror { source: Side::Left }),
        ("mirror_to_left", SyncMode::Mirror { source: Side::Right }),
    ] {
        let dto: ModeDto = serde_json::from_str(&format!("\"{text}\"")).unwrap();
        assert_eq!(dto.mode(), mode);
        assert_eq!(ModeDto::of(mode), dto);
    }

    let (_tmp, left, right) = pair();
    write(&left.join("nuevo.txt"), b"abc", T0 + 100);
    write(&right.join("nuevo.txt"), b"a", T0);
    write(&right.join("sobra/x.txt"), b"xy", T0);
    let stored = plan_of(&left, &right, ModeDto::MirrorToRight);
    let json = serde_json::to_value(ToolResult::Plan(plan_dto(7, &stored))).unwrap();
    assert_eq!(json["kind"], "plan");
    assert_eq!((json["id"].as_u64(), json["mode"].as_str()), (Some(7), Some("mirror_to_right")));
    assert_eq!(json["left_root"], left.to_string_lossy().as_ref());
    let items = json["items"].as_array().unwrap();
    let summary: Vec<(&str, &str, &str)> = items.iter().map(|i| (i["rel"].as_str().unwrap(), i["class"].as_str().unwrap(), i["action"].as_str().unwrap())).collect();
    assert_eq!(summary, [("nuevo.txt", "left_newer", "copy_to_right"), ("sobra", "right_only", "delete_right"), ("sobra/x.txt", "right_only", "delete_right")]);
    assert_eq!(items[0]["left"]["size"], 3);
    assert_eq!(items[0]["left"]["mtime"], (T0 + 100) * 1000);
    assert_eq!(items[0]["left"]["kind"], "file");
    assert_eq!(items[1]["right"]["kind"], "dir");
    assert!(items[1]["left"].is_null());
    assert_eq!(items[0]["content_skipped"], false);
    assert_eq!(json["totals"]["copy_to_right"]["bytes"], 3);
    assert_eq!(json["totals"]["delete_right"]["files"], 1);
    assert_eq!(json["totals"]["delete_right"]["dirs"], 1);

    let flat = build_plan(&left, &right, &SyncOptionsDto { recursive: false, ..sync_options(ModeDto::MirrorToRight) }, &AtomicBool::new(false), &mut |_| {}).unwrap();
    assert_eq!(flat.plan.items.len(), 1);
    assert_eq!(flat.plan.items[0].rel, "nuevo.txt");
}

#[test]
fn el_plan_guardado_admite_cambiar_acciones_y_modo_y_no_sale_sin_confirmar_los_borrados() {
    let (_tmp, left, right) = pair();
    write(&left.join("a.txt"), b"abc", T0);
    write(&right.join("b.txt"), b"xy", T0);
    let tools = Tools::default();
    let id = tools.store_plan(plan_of(&left, &right, ModeDto::Both));

    let totals = tools.plan_set_action(id, 0, Action::Skip).unwrap();
    assert_eq!((totals.copy_to_right.files, totals.skip.files), (0, 1));
    assert_eq!(tools.plan_set_action(id, 0, Action::CopyToLeft).err(), Some("invalid_action".to_owned()));
    assert_eq!(tools.plan_set_action(id, 0, Action::Conflict).err(), Some("invalid_action".to_owned()));
    assert_eq!(tools.plan_set_action(id, 9, Action::Skip).err(), Some("invalid_index".to_owned()));
    assert_eq!(tools.plan_set_action(999, 0, Action::Skip).err(), Some("plan_gone".to_owned()));

    let mirrored = tools.plan_set_mode(id, ModeDto::MirrorToRight).unwrap();
    let actions: Vec<Action> = mirrored.items.iter().map(|i| i.action).collect();
    assert_eq!(actions, [Action::CopyToRight, Action::DeleteRight]);
    assert_eq!(tools.plan_take(id, false).err(), Some("delete_not_confirmed".to_owned()));
    assert!(tools.plan_take(id, true).is_ok());
    assert_eq!(tools.plan_take(id, true).err(), Some("plan_gone".to_owned()));

    let ids: Vec<u64> = (0..MAX_STORED_PLANS + 2).map(|_| tools.store_plan(plan_of(&left, &right, ModeDto::Both))).collect();
    assert_eq!(tools.plan_set_action(ids[0], 0, Action::Skip).err(), Some("plan_gone".to_owned()));
    assert!(tools.plan_set_action(*ids.last().unwrap(), 0, Action::Skip).is_ok());
    tools.plan_discard(*ids.last().unwrap());
    assert_eq!(tools.plan_set_action(*ids.last().unwrap(), 0, Action::Skip).err(), Some("plan_gone".to_owned()));
}

#[test]
fn ejecutar_un_plan_en_ambos_sentidos_copia_lo_nuevo_crea_carpetas_y_no_borra() {
    let (_tmp, left, right) = pair();
    write(&left.join("solo_izq.txt"), b"izq", T0);
    write(&left.join("sub/nueva/dentro.txt"), b"dentro", T0);
    fs::create_dir_all(left.join("vacia")).unwrap();
    write(&right.join("solo_der.txt"), b"der", T0);
    write(&left.join("pisa.txt"), b"nuevo!", T0 + 500);
    write(&right.join("pisa.txt"), b"viejo", T0);
    write(&left.join("igual.txt"), b"=", T0);
    write(&right.join("igual.txt"), b"=", T0);
    write(&left.join("conflicto.txt"), b"a", T0);
    write(&right.join("conflicto.txt"), b"bb", T0);

    let stored = plan_of(&left, &right, ModeDto::Both);
    let deleted = Mutex::new(Vec::<PathBuf>::new());
    let mut seen = Vec::new();
    let exec = SyncExec {
        left_root: &left,
        right_root: &right,
        plan: &stored.plan,
        confirm_delete: false,
        options: &JobOptions::default(),
        control: &Control::default(),
        cancel: &AtomicBool::new(false),
        delete: &|p: &Path| {
            deleted.lock().unwrap().push(p.to_path_buf());
            Ok(None)
        },
    };
    let outcome = execute_plan(&exec, &mut |p| seen.push((p.files_done, p.bytes_done))).unwrap();

    assert_eq!(outcome.progress.phase, "done");
    assert_eq!(outcome.progress.errors_total, 0, "{:?}", outcome.progress.errors);
    assert_eq!(fs::read(right.join("solo_izq.txt")).unwrap(), b"izq");
    assert_eq!(fs::read(right.join("sub/nueva/dentro.txt")).unwrap(), b"dentro");
    assert!(right.join("vacia").is_dir());
    assert_eq!(fs::read(left.join("solo_der.txt")).unwrap(), b"der");
    assert_eq!(fs::read(right.join("pisa.txt")).unwrap(), b"nuevo!");
    assert_eq!(fs::read(right.join("conflicto.txt")).unwrap(), b"bb");
    assert_eq!(fs::read(left.join("conflicto.txt")).unwrap(), b"a");
    assert!(deleted.lock().unwrap().is_empty());
    assert_eq!(outcome.progress.files_done, outcome.progress.files_total);
    assert_eq!(outcome.progress.bytes_done, outcome.progress.bytes_total);
    assert_eq!(outcome.progress.bytes_total, 3 + 6 + 3 + 6);
    assert_eq!(outcome.progress.skipped, 2);
    assert!(seen.windows(2).all(|w| w[0].0 <= w[1].0 && w[0].1 <= w[1].1));
    assert!(!outcome.undo.is_empty());

    let again = plan_of(&left, &right, ModeDto::Both);
    assert!(again.plan.items.iter().all(|i| matches!(i.action, Action::Skip | Action::Conflict)), "{:?}", again.plan.items);
}

#[test]
fn un_espejo_solo_borra_si_se_confirma_y_lo_hace_del_contenido_hacia_la_carpeta() {
    let (_tmp, left, right) = pair();
    write(&left.join("queda.txt"), b"abc", T0);
    write(&right.join("sobra.txt"), b"x", T0);
    write(&right.join("vieja/a.txt"), b"a", T0);
    write(&right.join("vieja/sub/b.txt"), b"b", T0);
    let stored = plan_of(&left, &right, ModeDto::MirrorToRight);

    let calls = Mutex::new(Vec::<PathBuf>::new());
    let spy = |p: &Path| {
        calls.lock().unwrap().push(p.to_path_buf());
        remove_for_real(p)
    };
    assert_eq!(run_plan(&stored, false, &spy).err(), Some("delete_not_confirmed".to_owned()));
    assert!(calls.lock().unwrap().is_empty());
    assert!(right.join("sobra.txt").exists() && !right.join("queda.txt").exists());

    let outcome = run_plan(&stored, true, &spy).unwrap();
    assert_eq!(outcome.progress.errors_total, 0, "{:?}", outcome.progress.errors);
    assert_eq!(outcome.progress.phase, "done");
    let order: Vec<PathBuf> = calls.lock().unwrap().iter().map(|p| p.strip_prefix(&right).unwrap().to_path_buf()).collect();
    let expected: Vec<PathBuf> = ["vieja/sub/b.txt", "vieja/sub", "vieja/a.txt", "vieja", "sobra.txt"].iter().map(PathBuf::from).collect();
    assert_eq!(order, expected);
    assert_eq!(fs::read(right.join("queda.txt")).unwrap(), b"abc");
    assert_eq!(fs::read_dir(&right).unwrap().count(), 1);
    assert!(left.join("queda.txt").exists());
    assert_eq!(fs::read_dir(&left).unwrap().count(), 1);
}

#[test]
fn una_carpeta_con_algo_que_el_plan_no_manda_borrar_no_se_borra() {
    let (_tmp, left, right) = pair();
    write(&left.join("queda.txt"), b"abc", T0);
    write(&right.join("queda.txt"), b"abc", T0);
    write(&right.join("vieja/a.txt"), b"a", T0);
    write(&right.join("vieja/conservar.txt"), b"c", T0);
    let mut stored = plan_of(&left, &right, ModeDto::MirrorToRight);
    let keep = stored.plan.items.iter().position(|i| i.rel == "vieja/conservar.txt").unwrap();
    stored.plan.set_action(keep, Action::Skip).unwrap();

    let outcome = run_plan(&stored, true, &remove_for_real).unwrap();
    assert!(!right.join("vieja/a.txt").exists());
    assert_eq!(fs::read(right.join("vieja/conservar.txt")).unwrap(), b"c");
    assert_eq!(outcome.progress.errors_total, 1);
    assert_eq!(outcome.progress.errors[0].code, "not_empty");
    assert!(outcome.progress.errors[0].path.ends_with("vieja"));
}

#[test]
fn una_ruta_del_plan_que_sale_de_su_raiz_no_se_copia_ni_se_borra() {
    let (tmp, left, right) = pair();
    write(&tmp.path().join("fuera.txt"), b"secreto", T0);
    write(&left.join("a.txt"), b"a", T0);
    let mut stored = plan_of(&left, &right, ModeDto::LeftToRight);
    stored.plan.items[0].left.as_mut().unwrap().rel = PathBuf::from("../fuera.txt");
    let copied = run_plan(&stored, true, &remove_for_real).unwrap();
    assert_eq!(copied.progress.errors[0].code, "unsafe_path");
    assert!(!right.join("fuera.txt").exists());

    stored.plan.items[0].action = Action::DeleteLeft;
    let deleted = run_plan(&stored, true, &remove_for_real).unwrap();
    assert_eq!(deleted.progress.errors[0].code, "unsafe_path");
    assert!(tmp.path().join("fuera.txt").exists());
}

#[test]
fn un_plan_cancelado_antes_de_empezar_no_toca_nada() {
    let (_tmp, left, right) = pair();
    write(&left.join("a.txt"), b"a", T0);
    write(&right.join("b.txt"), b"b", T0);
    let stored = plan_of(&left, &right, ModeDto::MirrorToRight);
    let exec = SyncExec {
        left_root: &left,
        right_root: &right,
        plan: &stored.plan,
        confirm_delete: true,
        options: &JobOptions::default(),
        control: &Control::default(),
        cancel: &AtomicBool::new(true),
        delete: &remove_for_real,
    };
    let outcome = execute_plan(&exec, &mut |_| {}).unwrap();
    assert_eq!(outcome.progress.phase, "cancelled");
    assert!(!right.join("a.txt").exists() && right.join("b.txt").exists());
}

#[test]
fn comparar_y_sincronizar_como_trabajos_mandan_el_plan_y_el_final_por_el_canal() {
    let (_tmp, left, right) = pair();
    write(&left.join("a.txt"), b"hola", T0);
    write(&right.join("sobra.txt"), b"x", T0);
    let tools = Arc::new(Tools::default());

    let (ch, rx) = channel::<ToolMsg>();
    let (store, l, r) = (tools.clone(), left.clone(), right.clone());
    tools.start(ch, move |cancel, progress| {
        let stored = build_plan(&l, &r, &sync_options(ModeDto::MirrorToRight), cancel, progress)?;
        let dto = plan_dto(0, &stored);
        Ok(ToolResult::Plan(PlanDto { id: store.store_plan(stored), ..dto }))
    });
    let end = last(&rx);
    assert_eq!(end["phase"], "done");
    assert_eq!(end["result"]["kind"], "plan");
    assert_eq!(end["result"]["items"].as_array().unwrap().len(), 2);
    let plan = end["result"]["id"].as_u64().unwrap();

    let (ch, _rx) = channel::<ProgressDto>();
    let refused = tools.start_sync(plan, false, JobOptions::default(), None, Box::new(remove_for_real), ch);
    assert_eq!(refused.err(), Some("delete_not_confirmed".to_owned()));
    assert!(right.join("sobra.txt").exists());

    let (ch, rx) = channel::<ProgressDto>();
    let jobs = Arc::new(Jobs::default());
    let id = tools.start_sync(plan, true, JobOptions::default(), Some(jobs.clone()), Box::new(remove_for_real), ch).unwrap();
    let end = last(&rx);
    assert_eq!(end["phase"], "done");
    assert_eq!(end["errors_total"], 0);
    assert_eq!(end["files_done"], 2);
    assert_eq!(fs::read(right.join("a.txt")).unwrap(), b"hola");
    assert!(!right.join("sobra.txt").exists());
    assert_eq!(jobs.undo_depth().0, 1);
    tools.cancel(id);

    let (ch, rx) = channel::<ToolMsg>();
    tools.start(ch, |_, _| Err("not_found".to_owned()));
    let failed = last(&rx);
    assert_eq!((failed["phase"].as_str(), failed["error"].as_str()), (Some("error"), Some("not_found")));
    let (ch, rx) = channel::<ToolMsg>();
    tools.start(ch, |_, _| Err("cancelled".to_owned()));
    assert_eq!(last(&rx)["phase"], "cancelled");
}

#[test]
fn las_sumas_se_crean_para_lo_marcado_y_se_verifican_linea_a_linea() {
    let tmp = tempfile::tempdir().unwrap();
    write(&tmp.path().join("a.txt"), b"hola", T0);
    write(&tmp.path().join("dir/b.txt"), b"mundo", T0);
    write(&tmp.path().join("fuera.txt"), b"no entra", T0);
    let l = Arc::new(listing(tmp.path()));
    let picked = vec![index(&l, "a.txt"), index(&l, "dir")];
    let tools = Arc::new(Tools::default());

    let listed = algorithms();
    assert_eq!(listed.len(), Algorithm::ALL.len());
    let weak: Vec<&str> = listed.iter().filter(|a| a.weak).map(|a| a.extension).collect();
    assert!(weak.contains(&"md5") && !weak.contains(&"sha256"));
    assert_eq!(serde_json::to_value(&listed[3]).unwrap()["id"], "sha256");

    assert_eq!(sum_file_path(tmp.path(), "sumas", Algorithm::Sha256).unwrap(), tmp.path().join("sumas.sha256"));
    assert_eq!(sum_file_path(tmp.path(), "sumas.SHA256", Algorithm::Sha256).unwrap(), tmp.path().join("sumas.SHA256"));
    assert!(sum_file_path(tmp.path(), "../sumas", Algorithm::Sha256).is_err());
    assert!(sum_file_path(tmp.path(), "  ", Algorithm::Sha256).is_err());

    let (ch, rx) = channel::<ToolMsg>();
    let (listing, indices) = (l.clone(), picked.clone());
    tools.start(ch, move |cancel, progress| create_sums(&listing, &indices, Algorithm::Sha256, "sumas", false, cancel, progress));
    let created = last(&rx);
    assert_eq!(created["phase"], "done", "{created}");
    assert_eq!((created["result"]["kind"].as_str(), created["result"]["count"].as_u64()), (Some("sums"), Some(2)));
    let sum_path = tmp.path().join("sumas.sha256");
    let text = fs::read_to_string(&sum_path).unwrap();
    assert!(text.contains("a.txt") && text.contains("dir/b.txt") && !text.contains("fuera"));

    let (ch, rx) = channel::<ToolMsg>();
    let (listing, indices) = (l.clone(), picked.clone());
    tools.start(ch, move |cancel, progress| create_sums(&listing, &indices, Algorithm::Sha256, "sumas", false, cancel, progress));
    assert_eq!(last(&rx)["error"], "already_exists");

    fs::write(tmp.path().join("dir/b.txt"), b"MUNDO").unwrap();
    fs::remove_file(tmp.path().join("a.txt")).unwrap();
    fs::write(&sum_path, format!("{text}{}  ../fuera.txt\nbasura\n", "0".repeat(64))).unwrap();
    let (ch, rx) = channel::<ToolMsg>();
    let path = sum_path.clone();
    tools.start(ch, move |cancel, progress| verify_sums(&path, cancel, progress));
    let verified = last(&rx);
    assert_eq!(verified["result"]["kind"], "verify");
    let statuses: Vec<&str> = verified["result"]["items"].as_array().unwrap().iter().map(|i| i["status"].as_str().unwrap()).collect();
    assert_eq!(statuses, ["missing", "mismatch", "unsafe_path", "invalid_line"]);
    assert_eq!((verified["result"]["ok"].as_u64(), verified["result"]["failed"].as_u64()), (Some(0), Some(4)));

    let unreadable = verify_row(checksum::VerifyItem { line: 3, name: "x".into(), status: VerifyStatus::Unreadable("permission_denied".into()) });
    assert_eq!((unreadable.status, unreadable.code.as_deref()), ("unreadable", Some("permission_denied")));
    assert_eq!(collect_files(&l, &[], &AtomicBool::new(false)).err(), Some("nothing_selected".to_owned()));
    assert_eq!(collect_files(&l, &picked[1..], &AtomicBool::new(true)).err(), Some("cancelled".to_owned()));
}

#[cfg(unix)]
#[test]
fn al_reunir_ficheros_para_las_sumas_no_se_sigue_un_enlace() {
    let tmp = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    write(&outside.path().join("secreto.txt"), b"s", T0);
    write(&tmp.path().join("dir/a.txt"), b"a", T0);
    std::os::unix::fs::symlink(outside.path(), tmp.path().join("dir/enlace")).unwrap();
    let l = listing(tmp.path());
    let files = collect_files(&l, &[index(&l, "dir")], &AtomicBool::new(false)).unwrap();
    assert_eq!(files, [tmp.path().join("dir/a.txt")]);
}

#[test]
fn partir_y_unir_devuelven_su_resultado_y_reconstruyen_el_fichero() {
    let (_tmp, left, right) = pair();
    let data: Vec<u8> = (0..2500u32).map(|i| (i % 251) as u8).collect();
    fs::write(left.join("datos.bin"), &data).unwrap();
    let tools = Arc::new(Tools::default());

    let (ch, rx) = channel::<ToolMsg>();
    let (source, dest) = (left.join("datos.bin"), right.clone());
    tools.start(ch, move |cancel, progress| split(&source, &dest, 1000, false, cancel, progress));
    let parted = last(&rx);
    assert_eq!(parted["phase"], "done", "{parted}");
    assert_eq!((parted["result"]["kind"].as_str(), parted["result"]["parts"].as_u64(), parted["result"]["size"].as_u64()), (Some("split"), Some(3), Some(2500)));
    assert_eq!(parted["result"]["crc32"].as_str().unwrap().len(), 8);
    assert!(right.join("datos.001").exists() && right.join("datos.crc").exists());

    let (ch, rx) = channel::<ToolMsg>();
    let (first, dest) = (right.join("datos.crc"), right.clone());
    tools.start(ch, move |cancel, progress| join(&first, &dest, false, cancel, progress));
    let joined = last(&rx);
    assert_eq!(joined["phase"], "done", "{joined}");
    assert_eq!((joined["result"]["kind"].as_str(), joined["result"]["verified"].as_bool(), joined["result"]["parts"].as_u64()), (Some("join"), Some(true), Some(3)));
    assert_eq!(joined["result"]["crc32"], parted["result"]["crc32"]);
    assert_eq!(fs::read(right.join("datos.bin")).unwrap(), data);

    let (ch, rx) = channel::<ToolMsg>();
    let (source, dest) = (left.join("datos.bin"), right.clone());
    tools.start(ch, move |cancel, progress| split(&source, &dest, 0, false, cancel, progress));
    assert_eq!(last(&rx)["error"], "invalid_size");
}

#[test]
fn un_listado_de_dentro_de_un_comprimido_no_sirve_para_las_herramientas() {
    let tmp = tempfile::tempdir().unwrap();
    let listings = Listings::default();
    let id = listings.insert(listing(tmp.path()));
    assert!(local_listing(&listings, id).is_ok());
    assert_eq!(local_listing(&listings, id + 1).err(), Some("listing_gone".to_owned()));
}

#[test]
fn el_ejecutor_por_proveedores_espeja_carpetas_conserva_fechas_y_deja_igual_al_recomparar() {
    let (_tmp, left, right) = pair();
    write(&left.join("a.txt"), b"izq", T0);
    write(&left.join("sub/hondo/b.txt"), b"dentro", T0 + 10);
    fs::create_dir_all(left.join("vacia")).unwrap();
    write(&left.join("pisa.txt"), b"nuevo!", T0 + 500);
    write(&right.join("pisa.txt"), b"viejo", T0);
    write(&right.join("sobra/x.txt"), b"x", T0);

    let stored = plan_of(&left, &right, ModeDto::MirrorToRight);
    let (l, r) = (Root::local(&left), Root::local(&right));
    let deleted = Mutex::new(Vec::<PathBuf>::new());
    let delete = |p: &Path| {
        deleted.lock().unwrap().push(p.to_path_buf());
        remove_for_real(p)
    };
    let mut exec = VfsExec { left: &l, right: &r, plan: &stored.plan, confirm_delete: false, cancel: &AtomicBool::new(false), delete: &delete };
    assert_eq!(execute_vfs_plan(&exec, &mut |_| {}).err(), Some("delete_not_confirmed".to_owned()));

    exec.confirm_delete = true;
    let outcome = execute_vfs_plan(&exec, &mut |_| {}).unwrap();
    assert_eq!(outcome.progress.phase, "done");
    assert_eq!(outcome.progress.errors_total, 0, "{:?}", outcome.progress.errors);
    assert_eq!(fs::read(right.join("a.txt")).unwrap(), b"izq");
    assert_eq!(fs::read(right.join("sub/hondo/b.txt")).unwrap(), b"dentro");
    assert_eq!(fs::read(right.join("pisa.txt")).unwrap(), b"nuevo!");
    assert!(right.join("vacia").is_dir());
    assert!(!right.join("sobra").exists());
    assert_eq!(deleted.lock().unwrap().len(), 2);

    let again = plan_of(&left, &right, ModeDto::MirrorToRight);
    assert!(again.plan.items.iter().all(|i| i.action == Action::Skip), "{:?}", again.plan.items.iter().map(|i| (&i.rel, i.action)).collect::<Vec<_>>());
}

#[test]
fn borrar_en_el_servidor_no_vacia_carpetas_con_contenido() {
    let (_tmp, left, _right) = pair();
    write(&left.join("llena/f.txt"), b"f", T0);
    fs::create_dir_all(left.join("vacia")).unwrap();
    assert_eq!(remove_remote(&LocalVfs, &left.join("llena")).err(), Some("not_empty".to_owned()));
    remove_remote(&LocalVfs, &left.join("llena/f.txt")).unwrap();
    remove_remote(&LocalVfs, &left.join("vacia")).unwrap();
    remove_remote(&LocalVfs, &left.join("llena")).unwrap();
    assert!(fs::read_dir(&left).unwrap().next().is_none());
    assert!(ensure_dirs(&LocalVfs, &Root::local(&left), Path::new("x/y/z")).is_ok());
    assert!(left.join("x/y/z").is_dir());
}
