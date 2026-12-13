use std::fs;
use std::path::PathBuf;

use super::tests_journal::{codes, quiet, read, write};
use super::*;

fn scene(names: &[&str]) -> (tempfile::TempDir, PathBuf, PathBuf, Vec<PathBuf>) {
    let tmp = tempfile::tempdir().unwrap();
    let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
    fs::create_dir_all(&b).unwrap();
    let sources = names
        .iter()
        .map(|n| {
            write(&a.join(n), &format!("contenido de {n}"));
            a.join(n)
        })
        .collect();
    (tmp, a, b, sources)
}

#[test]
fn el_orden_lo_decide_next_item_y_lo_no_pedido_no_se_copia() {
    let (_tmp, _a, b, sources) = scene(&["uno.txt", "dos.txt", "tres.txt"]);
    let mut order = vec![2, 0, 2, 9].into_iter();
    let mut next = || order.next();
    let mut ended = Vec::new();
    let mut on_item = |end: &ItemEnd| ended.push((end.index, end.result.clone(), end.bytes));
    let options = Options { next_item: Some(&mut next), on_item: Some(&mut on_item), ..Options::default() };
    let end = quiet(Job::Copy { sources, dest_dir: b.clone(), conflict: Conflict::Skip }, options);
    assert_eq!(end.progress.phase, Phase::Done);
    assert_eq!(ended, vec![(2, ItemResult::Done, 21), (0, ItemResult::Done, 20)]);
    assert_eq!(read(&b.join("tres.txt")), "contenido de tres.txt");
    assert!(b.join("uno.txt").exists());
    assert!(!b.join("dos.txt").exists(), "lo que nunca se pidió no se copia");
}

#[test]
fn cada_elemento_dice_si_se_hizo_se_omitio_o_fallo() {
    let (_tmp, a, b, mut sources) = scene(&["bien.txt", "choca.txt"]);
    write(&b.join("choca.txt"), "ya estaba");
    sources.push(a.join("fantasma.txt"));
    let mut ended = Vec::new();
    let mut on_item = |end: &ItemEnd| ended.push((end.index, end.result.clone()));
    let options = Options { on_item: Some(&mut on_item), ..Options::default() };
    let end = quiet(Job::Copy { sources, dest_dir: b.clone(), conflict: Conflict::Skip }, options);
    assert_eq!(ended, vec![(0, ItemResult::Done), (1, ItemResult::Skipped), (2, ItemResult::Failed("not_found".into()))]);
    assert_eq!(codes(&end.progress), vec!["not_found"]);
    assert_eq!(read(&b.join("choca.txt")), "ya estaba");
}

#[test]
fn el_recuento_previo_cuenta_carpetas_y_evita_volver_a_recorrer() {
    let (_tmp, a, b, mut sources) = scene(&["suelto.txt"]);
    write(&a.join("carpeta/x.txt"), "123");
    write(&a.join("carpeta/sub/y.txt"), "4567");
    sources.push(a.join("carpeta"));
    let job = Job::Copy { sources, dest_dir: b.clone(), conflict: Conflict::Skip };
    let plan = plan(&job, &Control::default()).unwrap();
    assert_eq!(plan, vec![ItemTotals { files: 1, bytes: 23 }, ItemTotals { files: 2, bytes: 7 }]);
    let cancelled = Control::default();
    cancelled.cancel();
    assert_eq!(super::plan(&job, &cancelled), None);

    let fake = vec![ItemTotals { files: 10, bytes: 1000 }, ItemTotals { files: 5, bytes: 500 }];
    let mut first = None;
    let mut report = |p: &Progress| {
        if p.phase == Phase::Running && first.is_none() {
            first = Some((p.files_total, p.bytes_total));
        }
    };
    let end = run_with(job, Options { planned: Some(fake), ..Options::default() }, &Control::default(), &mut report);
    assert_eq!(first, Some((15, 1500)), "con recuento previo no se vuelve a contar");
    assert_eq!(end.progress.bytes_done, 30);
    assert_eq!(read(&b.join("carpeta/sub/y.txt")), "4567");
}

#[test]
fn mover_respeta_el_orden_y_avisa_por_elemento() {
    let (_tmp, a, b, sources) = scene(&["p.txt", "q.txt"]);
    let mut order = vec![1, 0].into_iter();
    let mut next = || order.next();
    let mut ended = Vec::new();
    let mut on_item = |end: &ItemEnd| ended.push(end.index);
    let options = Options { next_item: Some(&mut next), on_item: Some(&mut on_item), ..Options::default() };
    let end = quiet(Job::Move { sources, dest_dir: b.clone(), conflict: Conflict::Skip }, options);
    assert!(codes(&end.progress).is_empty());
    assert_eq!(ended, vec![1, 0]);
    assert!(b.join("p.txt").exists() && b.join("q.txt").exists());
    assert!(!a.join("p.txt").exists());
}

#[test]
fn reanudar_tras_un_corte_con_otro_orden_no_pierde_nada() {
    let (tmp, _a, b, sources) = scene(&["r1.txt", "r2.txt", "r3.txt"]);
    let journal_dir = tmp.path().join("diario");
    let mut order = vec![2, 1, 0].into_iter();
    let mut next = || order.next();
    let options = Options {
        journal_dir: Some(journal_dir.clone()),
        fault: Some(Fault { abort_after_files: Some(1), ..Fault::default() }),
        next_item: Some(&mut next),
        ..Options::default()
    };
    let cut = quiet(Job::Copy { sources, dest_dir: b.clone(), conflict: Conflict::Skip }, options);
    assert!(cut.aborted);
    assert!(b.join("r3.txt").exists() && !b.join("r1.txt").exists());
    let journal = cut.journal.unwrap();
    let end = resume(&journal, Options::default(), &Control::default(), &mut |_| {}).unwrap();
    assert_eq!(end.progress.phase, Phase::Done);
    for n in ["r1.txt", "r2.txt", "r3.txt"] {
        assert_eq!(read(&b.join(n)), format!("contenido de {n}"));
    }
}
