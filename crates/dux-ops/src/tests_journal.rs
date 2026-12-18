use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use super::*;

pub(super) fn write(path: &Path, text: &str) {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(path, text).unwrap();
}

pub(super) fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap()
}

pub(super) fn quiet(job: Job, options: Options<'_>) -> Outcome {
    run_with(job, options, &Control::default(), &mut |_| {})
}

pub(super) fn codes(progress: &Progress) -> Vec<&str> {
    progress.errors.iter().map(|e| e.code.as_str()).collect()
}

/// Contenido de un árbol: cada fichero con sus bytes, cada carpeta y cada enlace con una marca.
pub(super) fn snapshot(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            let key = path.strip_prefix(root).unwrap().to_path_buf();
            let meta = fs::symlink_metadata(&path).unwrap();
            if meta.is_dir() {
                out.insert(key, b"<carpeta>".to_vec());
                walk(root, &path, out);
            } else if meta.file_type().is_symlink() {
                out.insert(key, format!("<enlace a {:?}>", fs::read_link(&path).unwrap()).into_bytes());
            } else {
                out.insert(key, fs::read(&path).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

pub(super) fn temp_files(dir: &Path) -> Vec<PathBuf> {
    snapshot(dir).into_keys().filter(|p| p.to_string_lossy().ends_with(".duxpart")).collect()
}

/// Bytes sin patrón que se repita, para que una copia desplazada o a medias no pase por buena.
pub(super) fn noise(len: usize, seed: u64) -> Vec<u8> {
    let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 24) as u8
        })
        .collect()
}

fn journaled(dir: &Path) -> Options<'static> {
    Options { journal_dir: Some(dir.to_path_buf()), ..Options::default() }
}

fn cut_after_files(dir: &Path, files: u64) -> Options<'static> {
    Options { fault: Some(Fault { abort_after_files: Some(files), ..Fault::default() }), ..journaled(dir) }
}

fn cut_after_bytes(dir: &Path, bytes: u64) -> Options<'static> {
    Options { fault: Some(Fault { abort_after_bytes: Some(bytes), ..Fault::default() }), checkpoint_bytes: 256 * 1024, ..journaled(dir) }
}

fn resume_quiet(journal: &Path, options: Options<'_>) -> Outcome {
    resume(journal, options, &Control::default(), &mut |_| {}).unwrap()
}

fn journals(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir).map(|entries| entries.flatten().map(|e| e.path()).collect()).unwrap_or_default()
}

fn append_line(journal: &Path, line: &str) {
    fs::File::options().append(true).open(journal).unwrap().write_all(line.as_bytes()).unwrap();
}

fn stamp_json(path: &Path) -> serde_json::Value {
    serde_json::to_value(Stamp::at(path).unwrap()).unwrap()
}

struct Scene {
    _tmp: tempfile::TempDir,
    a: PathBuf,
    b: PathBuf,
    journal_dir: PathBuf,
    root: PathBuf,
}

fn scene() -> Scene {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let (a, b, journal_dir) = (root.join("a"), root.join("b"), root.join("diarios"));
    fs::create_dir_all(&a).unwrap();
    fs::create_dir_all(&b).unwrap();
    Scene { _tmp: tmp, a, b, journal_dir, root }
}

#[test]
fn un_trabajo_que_termina_o_se_cancela_no_deja_diario() {
    let s = scene();
    write(&s.a.join("f.txt"), "dato");
    fs::write(s.a.join("grande.bin"), noise(3 * 1024 * 1024, 1)).unwrap();

    let done = quiet(Job::Copy { sources: vec![s.a.join("f.txt")], dest_dir: s.b.clone(), conflict: Conflict::Skip }, journaled(&s.journal_dir));
    assert_eq!((done.progress.phase, done.aborted, done.journal.clone()), (Phase::Done, false, None));
    assert!(journals(&s.journal_dir).is_empty());

    let control = Control::default();
    let cancelled = run_with(
        Job::Copy { sources: vec![s.a.join("grande.bin")], dest_dir: s.b.clone(), conflict: Conflict::Skip },
        journaled(&s.journal_dir),
        &control,
        &mut |p| {
            if p.bytes_done >= 1024 * 1024 {
                control.cancel();
            }
        },
    );
    assert_eq!((cancelled.progress.phase, cancelled.aborted), (Phase::Cancelled, false));
    assert!(journals(&s.journal_dir).is_empty());
    assert!(pending_jobs(&s.journal_dir).is_empty());
    assert!(temp_files(&s.b).is_empty());
}

#[test]
fn un_corte_se_lista_como_pendiente_y_al_reanudar_el_destino_es_identico_al_origen() {
    let s = scene();
    for i in 0..8 {
        write(&s.a.join(format!("arbol/sub{}/f{i}.txt", i % 3)), &format!("contenido {i}"));
    }
    fs::create_dir_all(s.a.join("arbol/vacia")).unwrap();
    let job = Job::Copy { sources: vec![s.a.join("arbol")], dest_dir: s.b.clone(), conflict: Conflict::Skip };

    let cut = quiet(job.clone(), cut_after_files(&s.journal_dir, 3));
    assert!(cut.aborted);
    assert_eq!(cut.progress.phase, Phase::Cancelled);
    assert_eq!(cut.progress.files_done, 3);

    let pending = pending_jobs(&s.journal_dir);
    assert_eq!(pending.len(), 1);
    assert_eq!((pending[0].job.clone(), pending[0].items_done, pending[0].damaged), (job, 3, false));
    assert_eq!(Some(&pending[0].journal), cut.journal.as_ref());
    assert!(pending[0].created.is_some());

    let end = resume_quiet(&pending[0].journal, Options::default());
    assert_eq!((end.progress.phase, end.aborted), (Phase::Done, false));
    assert!(end.progress.errors.is_empty(), "{:?}", end.progress.errors);
    assert_eq!((end.progress.files_total, end.progress.files_done, end.progress.skipped), (8, 8, 0));
    assert_eq!(snapshot(&s.a.join("arbol")), snapshot(&s.b.join("arbol")));
    assert!(temp_files(&s.b).is_empty());
    assert!(pending_jobs(&s.journal_dir).is_empty());
    assert!(journals(&s.journal_dir).is_empty());
}

#[test]
fn dos_mil_ficheros_interrumpidos_a_la_mitad_se_reanudan_sin_recopiar_lo_hecho() {
    let s = scene();
    for i in 0..2000 {
        write(&s.a.join(format!("lote/d{:02}/f{i:04}.txt", i % 20)), &format!("fichero número {i}\n").repeat(1 + i % 7));
    }
    let job = Job::Copy { sources: vec![s.a.join("lote")], dest_dir: s.b.clone(), conflict: Conflict::KeepBoth };

    let cut = quiet(job, cut_after_files(&s.journal_dir, 1000));
    assert!(cut.aborted);
    let half = snapshot(&s.b);
    assert_eq!(half.values().filter(|v| v.as_slice() != b"<carpeta>").count(), 1000);
    let first_half_ids = file_ids(&s.b);

    let pending = pending_jobs(&s.journal_dir);
    assert_eq!((pending.len(), pending[0].items_done), (1, 1000));
    let end = resume_quiet(&pending[0].journal, Options::default());

    assert_eq!((end.progress.phase, end.progress.files_done, end.progress.skipped), (Phase::Done, 2000, 0));
    assert!(end.progress.errors.is_empty(), "{:?}", end.progress.errors);
    assert_eq!(snapshot(&s.a.join("lote")), snapshot(&s.b.join("lote")));
    assert_eq!(snapshot(&s.b).len(), 2000 + 20 + 1);
    assert!(temp_files(&s.b).is_empty());
    assert!(journals(&s.journal_dir).is_empty());
    let after = file_ids(&s.b);
    assert!(first_half_ids.iter().all(|(path, id)| after.get(path) == Some(id)), "lo ya copiado no se vuelve a escribir");
    assert_eq!(end.undo.unwrap().ops.len(), 2000 + 20 + 1);
}

/// Identidad en disco de cada fichero: si se reescribe (temporal + renombrado), cambia.
#[cfg(unix)]
fn file_ids(root: &Path) -> BTreeMap<PathBuf, u64> {
    use std::os::unix::fs::MetadataExt;
    snapshot(root).into_iter().filter(|(_, v)| v.as_slice() != b"<carpeta>").map(|(path, _)| (path.clone(), fs::metadata(root.join(path)).unwrap().ino())).collect()
}

#[cfg(not(unix))]
fn file_ids(_: &Path) -> BTreeMap<PathBuf, u64> {
    BTreeMap::new()
}

#[test]
fn un_fichero_grande_a_medias_continua_desde_su_temporal_si_el_origen_no_cambio() {
    for verify in [false, true] {
        let s = scene();
        let data = noise(3 * 1024 * 1024 + 123, 7);
        fs::write(s.a.join("grande.bin"), &data).unwrap();
        write(&s.a.join("zz.txt"), "después");
        let job = Job::Copy { sources: vec![s.a.join("grande.bin"), s.a.join("zz.txt")], dest_dir: s.b.clone(), conflict: Conflict::Skip };

        let cut = quiet(job, cut_after_bytes(&s.journal_dir, 2 * 1024 * 1024));
        assert!(cut.aborted);
        assert!(!s.b.join("grande.bin").exists());
        assert_eq!(temp_files(&s.b), vec![PathBuf::from(".grande.bin.duxpart")]);

        let end = resume_quiet(&cut.journal.unwrap(), Options { verify, ..Options::default() });
        assert!(end.progress.errors.is_empty(), "{:?}", end.progress.errors);
        assert_eq!(end.reused_bytes, 2 * 1024 * 1024);
        assert_eq!((end.progress.bytes_total, end.progress.bytes_done), (data.len() as u64 + 8, data.len() as u64 + 8));
        assert!(fs::read(s.b.join("grande.bin")).unwrap() == data);
        assert_eq!(read(&s.b.join("zz.txt")), "después");
        assert!(temp_files(&s.b).is_empty());
        assert!(journals(&s.journal_dir).is_empty());
    }
}

#[test]
fn si_el_origen_cambio_el_fichero_a_medias_se_copia_entero() {
    let s = scene();
    let src = s.a.join("grande.bin");
    fs::write(&src, noise(3 * 1024 * 1024, 7)).unwrap();
    let job = Job::Copy { sources: vec![src.clone()], dest_dir: s.b.clone(), conflict: Conflict::Skip };
    let cut = quiet(job, cut_after_bytes(&s.journal_dir, 2 * 1024 * 1024));
    assert!(cut.aborted);

    let changed = noise(3 * 1024 * 1024, 99);
    fs::write(&src, &changed).unwrap();
    fs::File::options().write(true).open(&src).unwrap().set_modified(SystemTime::now() + Duration::from_secs(5)).unwrap();

    let end = resume_quiet(&cut.journal.unwrap(), Options::default());
    assert!(end.progress.errors.is_empty(), "{:?}", end.progress.errors);
    assert_eq!(end.reused_bytes, 0);
    assert!(fs::read(s.b.join("grande.bin")).unwrap() == changed);
    assert!(temp_files(&s.b).is_empty());
}

#[test]
fn un_segundo_corte_durante_la_reanudacion_tampoco_pierde_nada() {
    let s = scene();
    let data = noise(4 * 1024 * 1024, 3);
    fs::write(s.a.join("grande.bin"), &data).unwrap();
    let job = Job::Copy { sources: vec![s.a.join("grande.bin")], dest_dir: s.b.clone(), conflict: Conflict::Skip };

    let first = quiet(job, cut_after_bytes(&s.journal_dir, 1024 * 1024));
    let journal = first.journal.unwrap();
    let second = resume(&journal, cut_after_bytes(&s.journal_dir, 1024 * 1024), &Control::default(), &mut |_| {}).unwrap();
    assert!(second.aborted);
    assert_eq!(second.reused_bytes, 1024 * 1024);
    let end = resume_quiet(&journal, Options::default());

    assert_eq!(end.reused_bytes, 2 * 1024 * 1024);
    assert!(fs::read(s.b.join("grande.bin")).unwrap() == data);
    assert!(temp_files(&s.b).is_empty());
}

#[test]
fn un_diario_con_la_ultima_linea_cortada_se_lee_hasta_donde_es_valido() {
    let s = scene();
    let sources: Vec<PathBuf> = (0..5).map(|i| s.a.join(format!("f{i}.txt"))).collect();
    sources.iter().for_each(|p| write(p, "contenido"));
    let cut = quiet(Job::Copy { sources, dest_dir: s.b.clone(), conflict: Conflict::Skip }, cut_after_files(&s.journal_dir, 2));
    let journal = cut.journal.unwrap();
    append_line(&journal, "{\"t\":\"done\",\"src\":\"/medio/escri");

    let pending = pending_jobs(&s.journal_dir);
    assert_eq!(pending.len(), 1);
    assert_eq!((pending[0].items_done, pending[0].damaged), (2, true));

    let end = resume_quiet(&journal, Options::default());
    assert!(end.progress.errors.is_empty(), "{:?}", end.progress.errors);
    assert_eq!(snapshot(&s.a), snapshot(&s.b));
    assert!(journals(&s.journal_dir).is_empty());
}

#[test]
fn basura_en_mitad_de_un_diario_solo_invalida_lo_que_viene_despues() {
    let s = scene();
    let sources: Vec<PathBuf> = (0..4).map(|i| s.a.join(format!("f{i}.txt"))).collect();
    sources.iter().for_each(|p| write(p, "contenido"));
    let cut = quiet(Job::Copy { sources, dest_dir: s.b.clone(), conflict: Conflict::Skip }, cut_after_files(&s.journal_dir, 3));
    let journal = cut.journal.unwrap();
    let text = fs::read_to_string(&journal).unwrap();
    let mut lines: Vec<&str> = text.lines().collect();
    lines.insert(3, "\u{0}\u{1}esto no es JSON }{");
    lines.insert(4, "[1, 2, 3]");
    fs::write(&journal, lines.join("\n") + "\n").unwrap();

    let pending = pending_jobs(&s.journal_dir);
    assert_eq!((pending.len(), pending[0].items_done, pending[0].damaged), (1, 1, true));
    let end = resume_quiet(&journal, Options::default());

    assert_eq!(snapshot(&s.a), snapshot(&s.b));
    assert_eq!(end.progress.files_done, 4);
    assert!(temp_files(&s.b).is_empty());
}

#[test]
fn lo_que_no_es_un_diario_ni_se_lista_ni_se_reanuda_ni_provoca_panico() {
    let s = scene();
    fs::create_dir_all(&s.journal_dir).unwrap();
    let cases: [(&str, &[u8]); 7] = [
        ("vacio.duxjournal", b""),
        ("binario.duxjournal", &[0xff, 0xfe, 0x00, 0x0a, 0x80]),
        ("sin-salto.duxjournal", b"{\"t\":\"job\",\"v\":1,\"id\":\"x\",\"kind\":\"delete\",\"sources\":[]}"),
        ("futuro.duxjournal", b"{\"t\":\"job\",\"v\":99,\"id\":\"x\",\"kind\":\"delete\",\"sources\":[]}\n"),
        ("tipo-raro.duxjournal", b"{\"t\":\"job\",\"v\":1,\"id\":\"x\",\"kind\":\"formatear\",\"sources\":[]}\n"),
        ("sin-destino.duxjournal", b"{\"t\":\"job\",\"v\":1,\"id\":\"x\",\"kind\":\"copy\",\"sources\":[\"/a\"],\"conflict\":\"skip\"}\n"),
        ("otra-cosa.txt", b"{\"t\":\"job\",\"v\":1,\"id\":\"x\",\"kind\":\"delete\",\"sources\":[]}\n"),
    ];
    for (name, content) in cases {
        fs::write(s.journal_dir.join(name), content).unwrap();
    }
    fs::create_dir(s.journal_dir.join("carpeta.duxjournal")).unwrap();

    assert!(pending_jobs(&s.journal_dir).is_empty());
    assert!(pending_jobs(&s.root.join("no-existe")).is_empty());
    let try_resume = |name: &str| resume(&s.journal_dir.join(name), Options::default(), &Control::default(), &mut |_| {}).unwrap_err();
    assert_eq!(try_resume("vacio.duxjournal"), "journal_invalid");
    assert_eq!(try_resume("binario.duxjournal"), "journal_invalid");
    assert_eq!(try_resume("sin-salto.duxjournal"), "journal_invalid");
    assert_eq!(try_resume("futuro.duxjournal"), "journal_version");
    assert_eq!(try_resume("tipo-raro.duxjournal"), "journal_invalid");
    assert_eq!(try_resume("sin-destino.duxjournal"), "journal_invalid");
    assert_eq!(try_resume("otra-cosa.txt"), "journal_invalid");
    assert_eq!(try_resume("carpeta.duxjournal"), "journal_invalid");
    assert_eq!(try_resume("fantasma.duxjournal"), "not_found");
    assert_eq!(discard(&s.journal_dir.join("otra-cosa.txt")), Err("journal_invalid".to_owned()));
    assert!(s.journal_dir.join("otra-cosa.txt").exists());
}

#[test]
fn descartar_borra_los_temporales_propios_y_el_diario_y_nada_mas() {
    let s = scene();
    let outside = s.root.join("fuera");
    fs::write(s.a.join("grande.bin"), noise(3 * 1024 * 1024, 5)).unwrap();
    write(&s.a.join("antes.txt"), "ya copiado");
    write(&outside.join(".victima.txt.duxpart"), "temporal de otro, fuera del destino");
    write(&outside.join("victima.txt"), "fichero ajeno");
    write(&s.b.join("normal.txt"), "no es un temporal");
    fs::create_dir(s.b.join(".carpeta.duxpart")).unwrap();
    let job = Job::Copy { sources: vec![s.a.join("antes.txt"), s.a.join("grande.bin")], dest_dir: s.b.clone(), conflict: Conflict::Skip };
    let cut = quiet(job, cut_after_bytes(&s.journal_dir, 1024 * 1024 + 10));
    let journal = cut.journal.unwrap();
    assert!(s.b.join(".grande.bin.duxpart").exists());

    let stamp = stamp_json(&s.a.join("antes.txt"));
    for dst in [outside.join("victima.txt"), s.b.join("..").join("fuera").join("victima.txt"), s.b.join("normal.txt"), s.b.join("carpeta"), s.b.clone()] {
        let line = serde_json::json!({"t": "start", "src": dst.to_str().unwrap(), "dst": dst.to_str().unwrap(), "stamp": stamp, "over": false});
        append_line(&journal, &format!("{line}\n"));
    }

    assert_eq!(discard(&journal), Ok(1));
    assert!(!s.b.join(".grande.bin.duxpart").exists());
    assert!(!journal.exists());
    assert!(pending_jobs(&s.journal_dir).is_empty());
    assert_eq!(read(&s.b.join("antes.txt")), "ya copiado");
    assert_eq!(read(&outside.join(".victima.txt.duxpart")), "temporal de otro, fuera del destino");
    assert_eq!(read(&outside.join("victima.txt")), "fichero ajeno");
    assert_eq!(read(&s.b.join("normal.txt")), "no es un temporal");
    assert!(s.b.join(".carpeta.duxpart").is_dir());
    assert_eq!(discard(&journal), Err("not_found".to_owned()));
}

#[test]
fn reanudar_no_se_fia_de_las_rutas_que_dice_el_diario() {
    let s = scene();
    let outside = s.root.join("fuera");
    let sources: Vec<PathBuf> = (1..=3).map(|i| s.a.join(format!("{i}.txt"))).collect();
    sources.iter().for_each(|p| write(p, "contenido"));
    write(&outside.join("2.txt"), "intocable");
    write(&outside.join(".3.txt.duxpart"), "temporal ajeno");
    let cut = quiet(Job::Copy { sources: sources.clone(), dest_dir: s.b.clone(), conflict: Conflict::Skip }, cut_after_files(&s.journal_dir, 1));
    let journal = cut.journal.unwrap();

    let forged_done = serde_json::json!({
        "t": "done", "src": sources[1].to_str().unwrap(), "dst": outside.join("2.txt").to_str().unwrap(),
        "src_stamp": stamp_json(&sources[1]), "dst_stamp": stamp_json(&outside.join("2.txt")), "over": false,
    });
    let forged_start = serde_json::json!({"t": "start", "src": sources[2].to_str().unwrap(), "dst": outside.join("3.txt").to_str().unwrap(), "stamp": stamp_json(&sources[2]), "over": false});
    let forged_part = serde_json::json!({"t": "part", "src": sources[2].to_str().unwrap(), "bytes": 4});
    append_line(&journal, &format!("{forged_done}\n{forged_start}\n{forged_part}\n"));

    let end = resume_quiet(&journal, Options::default());

    assert!(end.progress.errors.is_empty(), "{:?}", end.progress.errors);
    assert_eq!(end.reused_bytes, 0);
    assert_eq!(snapshot(&s.a), snapshot(&s.b));
    assert_eq!(read(&outside.join("2.txt")), "intocable");
    assert_eq!(read(&outside.join(".3.txt.duxpart")), "temporal ajeno");
    let record = end.undo.unwrap();
    assert_eq!(record.ops.len(), 3);
    assert!(record.ops.iter().all(|op| matches!(op, UndoOp::Copied { dst, .. } if dst.starts_with(&s.b))));

    undo(&record, &Control::default(), &mut |_| {});
    assert!(snapshot(&s.b).is_empty());
    assert_eq!(read(&outside.join("2.txt")), "intocable");
}

#[test]
fn un_corte_entre_el_renombrado_y_su_anotacion_no_duplica_el_fichero() {
    let s = scene();
    let sources: Vec<PathBuf> = (1..=3).map(|i| s.a.join(format!("{i}.txt"))).collect();
    sources.iter().for_each(|p| write(p, "contenido"));
    let cut = quiet(Job::Copy { sources, dest_dir: s.b.clone(), conflict: Conflict::KeepBoth }, cut_after_files(&s.journal_dir, 2));
    let journal = cut.journal.unwrap();
    let text = fs::read_to_string(&journal).unwrap();
    let without_last = text.trim_end().rsplit_once('\n').unwrap().0;
    assert!(text.trim_end().rsplit_once('\n').unwrap().1.contains("\"t\":\"done\""));
    fs::write(&journal, format!("{without_last}\n")).unwrap();

    let end = resume_quiet(&journal, Options::default());

    assert_eq!((end.progress.files_done, end.progress.skipped), (3, 0));
    assert_eq!(snapshot(&s.a), snapshot(&s.b));
}

#[cfg(unix)]
#[test]
fn un_trabajo_en_marcha_no_aparece_como_pendiente_ni_se_puede_reanudar_o_descartar() {
    let s = scene();
    write(&s.a.join("f.txt"), "dato");
    let mut seen = Vec::new();
    let end = run_with(
        Job::Copy { sources: vec![s.a.join("f.txt")], dest_dir: s.b.clone(), conflict: Conflict::Skip },
        journaled(&s.journal_dir),
        &Control::default(),
        &mut |p| {
            if p.phase == Phase::Running {
                let files = journals(&s.journal_dir);
                let busy = files.first().map(|j| (discard(j), resume(j, Options::default(), &Control::default(), &mut |_| {}).map(|_| ())));
                seen.push((files.len(), pending_jobs(&s.journal_dir).len(), busy));
            }
        },
    );
    assert_eq!(end.progress.phase, Phase::Done);
    assert!(!seen.is_empty());
    for (files, pending, busy) in seen {
        assert_eq!((files, pending), (1, 0));
        assert_eq!(busy, Some((Err("journal_busy".to_owned()), Err("journal_busy".to_owned()))));
    }
    assert_eq!(read(&s.b.join("f.txt")), "dato");
}

#[test]
fn un_movimiento_interrumpido_se_reanuda_sin_dar_por_perdido_lo_ya_movido() {
    let s = scene();
    let sources: Vec<PathBuf> = (1..=4).map(|i| s.a.join(format!("{i}.txt"))).collect();
    sources.iter().for_each(|p| write(p, "contenido"));
    write(&s.a.join("dir/dentro.txt"), "D");
    write(&s.b.join("dir/propio.txt"), "P");
    let mut all = sources.clone();
    all.push(s.a.join("dir"));
    let job = Job::Move { sources: all, dest_dir: s.b.clone(), conflict: Conflict::Overwrite };

    let cut = quiet(job.clone(), cut_after_files(&s.journal_dir, 2));
    assert!(cut.aborted);
    assert!(!sources[0].exists() && !sources[1].exists() && sources[2].exists());
    let pending = pending_jobs(&s.journal_dir);
    assert_eq!((pending.len(), pending[0].job.clone()), (1, job));

    let end = resume_quiet(&pending[0].journal, Options::default());

    assert!(end.progress.errors.is_empty(), "{:?}", end.progress.errors);
    assert_eq!((end.progress.files_total, end.progress.files_done), (5, 5));
    assert!(snapshot(&s.a).is_empty());
    assert_eq!(snapshot(&s.b).len(), 4 + 1 + 2);
    assert_eq!((read(&s.b.join("dir/dentro.txt")), read(&s.b.join("dir/propio.txt"))), ("D".to_owned(), "P".to_owned()));

    let back = undo(&end.undo.unwrap(), &Control::default(), &mut |_| {});
    assert!(back.progress.errors.is_empty(), "{:?}", back.progress.errors);
    assert_eq!(snapshot(&s.a).len(), 4 + 1 + 1);
    assert_eq!(snapshot(&s.b).len(), 2);
}

#[test]
fn un_borrado_interrumpido_se_reanuda_sin_errores_por_lo_ya_borrado() {
    let s = scene();
    let sources: Vec<PathBuf> = (1..=4).map(|i| s.a.join(format!("{i}.txt"))).collect();
    sources.iter().for_each(|p| write(p, "contenido"));

    let cut = quiet(Job::Delete { sources: sources.clone(), to_trash: false }, cut_after_files(&s.journal_dir, 2));
    assert!(cut.aborted);
    assert_eq!(snapshot(&s.a).len(), 2);

    let end = resume_quiet(&cut.journal.unwrap(), Options::default());

    assert!(end.progress.errors.is_empty(), "{:?}", end.progress.errors);
    assert_eq!((end.progress.files_total, end.progress.files_done), (4, 4));
    assert!(snapshot(&s.a).is_empty());
    assert!(journals(&s.journal_dir).is_empty());
}

#[test]
fn si_no_se_puede_crear_el_diario_el_trabajo_no_empieza() {
    let s = scene();
    write(&s.a.join("f.txt"), "dato");
    write(&s.root.join("ocupado"), "soy un fichero, no una carpeta");

    let end = quiet(Job::Copy { sources: vec![s.a.join("f.txt")], dest_dir: s.b.clone(), conflict: Conflict::Skip }, journaled(&s.root.join("ocupado")));

    assert_eq!(codes(&end.progress), ["journal_failed"]);
    assert!(!s.b.join("f.txt").exists());
    assert!(end.undo.is_none());
}

#[cfg(unix)]
#[test]
fn el_diario_guarda_sin_perdida_las_rutas_que_no_son_utf8() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let s = scene();
    let odd = s.a.join(OsStr::from_bytes(b"raro-\xff\xfe.txt"));
    fs::write(&odd, "bytes sueltos").unwrap();
    write(&s.a.join("zz.txt"), "z");
    let job = Job::Copy { sources: vec![odd.clone(), s.a.join("zz.txt")], dest_dir: s.b.clone(), conflict: Conflict::Skip };

    let cut = quiet(job.clone(), cut_after_files(&s.journal_dir, 1));
    let pending = pending_jobs(&s.journal_dir);
    assert_eq!(pending[0].job, job);
    let end = resume_quiet(&cut.journal.unwrap(), Options::default());

    assert!(end.progress.errors.is_empty(), "{:?}", end.progress.errors);
    assert_eq!(fs::read(s.b.join(OsStr::from_bytes(b"raro-\xff\xfe.txt"))).unwrap(), b"bytes sueltos");
    let record = end.undo.unwrap();
    let text = serde_json::to_string(&record).unwrap();
    assert_eq!(serde_json::from_str::<UndoRecord>(&text).unwrap(), record);
}

#[cfg(unix)]
#[test]
fn el_diario_solo_lo_puede_leer_el_usuario() {
    use std::os::unix::fs::PermissionsExt;
    let s = scene();
    let job = Job::Copy { sources: vec![s.a.join("f.txt")], dest_dir: s.b.clone(), conflict: Conflict::Skip };
    let _writer = journal::Writer::create(&s.journal_dir, &job, false).unwrap();
    assert_eq!(fs::metadata(&s.journal_dir).unwrap().permissions().mode() & 0o777, 0o700);
    let files: Vec<_> = fs::read_dir(&s.journal_dir).unwrap().flatten().map(|e| e.path()).collect();
    assert_eq!(files.len(), 1);
    assert_eq!(fs::metadata(&files[0]).unwrap().permissions().mode() & 0o777, 0o600);
}
