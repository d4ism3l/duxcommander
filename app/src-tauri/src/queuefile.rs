//! Ficheros `.duxqueue`: lo pendiente de la cola de copias, para exportarlo, importarlo o
//! recuperarlo tras un corte. Un fichero importado es un dato no confiable: antes de añadir nada
//! se valida cada ruta contra el disco y el usuario ve el resultado.

use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

use crate::ops::ConflictDto;
use crate::queue::{BatchKind, NewBatch, Remaining};

const FORMAT: &str = "duxqueue";
const VERSION: u32 = 1;
const MAX_BYTES: u64 = 4 * 1024 * 1024;
const MAX_JOBS: usize = 64;
const MAX_BATCHES: usize = 256;
const MAX_ITEMS: usize = 100_000;

#[derive(Debug, Serialize, Deserialize)]
pub struct QueueFile {
    pub format: String,
    pub version: u32,
    pub created_ms: u64,
    pub jobs: Vec<FileJob>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct FileJob {
    pub dest: PathBuf,
    pub batches: Vec<FileBatch>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct FileBatch {
    pub kind: BatchKind,
    pub dest_dir: PathBuf,
    pub conflict: ConflictDto,
    pub items: Vec<FileItem>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct FileItem {
    pub path: PathBuf,
    pub bytes: u64,
    /// Fecha de modificación al exportar (solo ficheros), para avisar si cambió.
    pub mtime_ms: Option<u64>,
}

/// Resultado de validar un elemento al importar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Check {
    Ok,
    /// Existe pero su tamaño o fecha no son los exportados.
    Changed,
    Missing,
    /// Ruta relativa, con `..`, vacía o con caracteres de control.
    Rejected,
    /// Una carpeta que se copiaría dentro de sí misma.
    IntoItself,
}

impl Check {
    pub fn usable(self, with_warnings: bool) -> bool {
        self == Self::Ok || (with_warnings && self == Self::Changed)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct PreviewItem {
    pub path: String,
    pub bytes: u64,
    pub check: Check,
}

#[derive(Debug, Clone, Serialize)]
pub struct PreviewBatch {
    pub kind: BatchKind,
    pub dest_dir: String,
    pub conflict: ConflictDto,
    /// Motivo por el que el destino no vale (`dest_missing`, `dest_read_only`, `rejected`).
    pub dest_error: Option<String>,
    /// Con el destino no válido, ningún elemento cuenta como válido aunque su origen lo sea.
    pub items: Vec<PreviewItem>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PreviewJob {
    pub dest: String,
    pub free: Option<u64>,
    /// Bytes de lo válido que se copiaría a este destino.
    pub needed: u64,
    pub no_space: bool,
    pub batches: Vec<PreviewBatch>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Preview {
    pub token: u64,
    pub path: String,
    pub jobs: Vec<PreviewJob>,
    pub ok: u64,
    pub changed: u64,
    pub bad: u64,
    pub bytes: u64,
}

fn mtime_ms(meta: &std::fs::Metadata) -> Option<u64> {
    meta.modified().ok()?.duration_since(UNIX_EPOCH).ok().map(|d| d.as_millis() as u64)
}

/// Lo pendiente de la cola como fichero.
pub fn build(remaining: &[Remaining], created_ms: u64) -> QueueFile {
    QueueFile {
        format: FORMAT.into(),
        version: VERSION,
        created_ms,
        jobs: remaining
            .iter()
            .map(|r| FileJob {
                dest: r.dest.clone(),
                batches: r
                    .batches
                    .iter()
                    .map(|b| FileBatch {
                        kind: b.kind,
                        dest_dir: b.dest_dir.clone(),
                        conflict: b.conflict,
                        items: b
                            .items
                            .iter()
                            .map(|(path, totals)| FileItem {
                                path: path.clone(),
                                bytes: totals.bytes,
                                mtime_ms: std::fs::symlink_metadata(path).ok().filter(|m| m.is_file()).and_then(|m| mtime_ms(&m)),
                            })
                            .collect(),
                    })
                    .collect(),
            })
            .collect(),
    }
}

/// Escribe el fichero sin dejarlo a medias: temporal al lado y renombrado.
pub fn write(path: &Path, file: &QueueFile, overwrite: bool) -> Result<(), String> {
    if !path.is_absolute() {
        return Err("path_not_absolute".into());
    }
    if !overwrite && path.symlink_metadata().is_ok() {
        return Err("selfile_exists".into());
    }
    if path.is_dir() {
        return Err("type_mismatch".into());
    }
    let text = serde_json::to_vec_pretty(file).map_err(|_| "queue_invalid")?;
    let name = path.file_name().ok_or("path_not_absolute")?.to_string_lossy();
    let tmp = path.with_file_name(format!(".{name}.duxtmp-{}", std::process::id()));
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .and_then(|mut f| std::io::Write::write_all(&mut f, &text).and_then(|_| f.sync_all()))
        .and_then(|_| std::fs::rename(&tmp, path));
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(crate::attrs::code(&e));
    }
    Ok(())
}

/// Lee y comprueba la forma del fichero, sin mirar todavía el disco.
pub fn read(path: &Path) -> Result<QueueFile, String> {
    let meta = std::fs::metadata(path).map_err(|e| crate::attrs::code(&e))?;
    if !meta.is_file() {
        return Err("type_mismatch".into());
    }
    if meta.len() > MAX_BYTES {
        return Err("queue_too_large".into());
    }
    let text = std::fs::read(path).map_err(|e| crate::attrs::code(&e))?;
    parse(&text)
}

pub fn parse(text: &[u8]) -> Result<QueueFile, String> {
    let file: QueueFile = serde_json::from_slice(text).map_err(|_| "queue_invalid")?;
    if file.format != FORMAT {
        return Err("queue_invalid".into());
    }
    if file.version != VERSION {
        return Err("queue_version".into());
    }
    let batches: usize = file.jobs.iter().map(|j| j.batches.len()).sum();
    let items: usize = file.jobs.iter().flat_map(|j| &j.batches).map(|b| b.items.len()).sum();
    if file.jobs.len() > MAX_JOBS || batches > MAX_BATCHES || items > MAX_ITEMS {
        return Err("queue_too_large".into());
    }
    Ok(file)
}

/// Una ruta del fichero solo se usa si es absoluta, sin `..` y sin caracteres de control.
pub fn safe_path(path: &Path) -> bool {
    let text = path.to_string_lossy();
    path.is_absolute() && !text.is_empty() && !text.chars().any(char::is_control) && !path.components().any(|c| c == Component::ParentDir)
}

#[cfg(unix)]
fn writable(dir: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(c) = std::ffi::CString::new(dir.as_os_str().as_bytes()) else { return false };
    // SAFETY: `c` es una cadena C válida que vive durante la llamada.
    unsafe { libc::access(c.as_ptr(), libc::W_OK) == 0 }
}

#[cfg(not(unix))]
fn writable(dir: &Path) -> bool {
    std::fs::metadata(dir).is_ok_and(|m| !m.permissions().readonly())
}

fn check_dest(dir: &Path) -> Option<String> {
    if !safe_path(dir) {
        return Some("rejected".into());
    }
    if !dir.is_dir() {
        return Some("dest_missing".into());
    }
    (!writable(dir)).then(|| "dest_read_only".into())
}

fn check_item(item: &FileItem, dest: &Path) -> Check {
    if !safe_path(&item.path) {
        return Check::Rejected;
    }
    let Ok(meta) = std::fs::symlink_metadata(&item.path) else { return Check::Missing };
    if meta.is_dir() {
        if let (Ok(src), Ok(dst)) = (std::fs::canonicalize(&item.path), std::fs::canonicalize(dest))
            && dst.starts_with(&src)
        {
            return Check::IntoItself;
        }
        return Check::Ok;
    }
    if meta.is_file() && (meta.len() != item.bytes || item.mtime_ms.is_some_and(|t| mtime_ms(&meta) != Some(t))) {
        return Check::Changed;
    }
    Check::Ok
}

/// Valida cada destino y cada elemento contra el disco.
pub fn preview(file: &QueueFile, token: u64, path: &Path) -> Preview {
    let mut out = Preview { token, path: path.to_string_lossy().into_owned(), jobs: Vec::new(), ok: 0, changed: 0, bad: 0, bytes: 0 };
    for job in &file.jobs {
        let mut pj = PreviewJob { dest: job.dest.to_string_lossy().into_owned(), free: None, needed: 0, no_space: false, batches: Vec::new() };
        for batch in &job.batches {
            let dest_error = check_dest(&batch.dest_dir);
            if dest_error.is_none() && pj.free.is_none() {
                pj.free = dux_extras::usage::volume_space(&batch.dest_dir).ok().map(|v| v.available);
            }
            let items: Vec<PreviewItem> = batch
                .items
                .iter()
                .map(|item| {
                    PreviewItem { path: item.path.to_string_lossy().into_owned(), bytes: item.bytes, check: check_item(item, &batch.dest_dir) }
                })
                .collect();
            for (item, raw) in items.iter().zip(&batch.items) {
                match item.check {
                    _ if dest_error.is_some() => out.bad += 1,
                    Check::Ok => out.ok += 1,
                    Check::Changed => out.changed += 1,
                    _ => out.bad += 1,
                }
                if dest_error.is_none() && item.check.usable(true) {
                    out.bytes += raw.bytes;
                    if batch.kind == BatchKind::Copy {
                        pj.needed += raw.bytes;
                    }
                }
            }
            pj.batches.push(PreviewBatch {
                kind: batch.kind,
                dest_dir: batch.dest_dir.to_string_lossy().into_owned(),
                conflict: batch.conflict,
                dest_error,
                items,
            });
        }
        pj.no_space = pj.free.is_some_and(|f| f < pj.needed);
        out.jobs.push(pj);
    }
    out
}

/// Los lotes que se añaden tras la vista previa: solo con destino válido y con los elementos
/// que siguen siendo válidos ahora (se vuelve a comprobar el disco).
pub fn accepted(file: &QueueFile, with_warnings: bool) -> Vec<NewBatch> {
    let mut out = Vec::new();
    for batch in file.jobs.iter().flat_map(|j| &j.batches) {
        if check_dest(&batch.dest_dir).is_some() {
            continue;
        }
        let sources: Vec<PathBuf> = batch.items.iter().filter(|i| check_item(i, &batch.dest_dir).usable(with_warnings)).map(|i| i.path.clone()).collect();
        if !sources.is_empty() {
            out.push(NewBatch { kind: batch.kind, sources, dest_dir: batch.dest_dir.clone(), conflict: batch.conflict, planned: None });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::queue::RemainingBatch;
    use dux_ops::ItemTotals;

    #[test]
    fn exportar_e_importar_valida_cada_ruta_contra_el_disco() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        let dest = tmp.path().join("dest");
        std::fs::create_dir_all(src.join("carpeta")).unwrap();
        std::fs::create_dir_all(&dest).unwrap();
        for n in ["igual.txt", "cambia.txt", "borrado.txt"] {
            std::fs::write(src.join(n), "1234").unwrap();
        }
        let totals = ItemTotals { files: 1, bytes: 4 };
        let remaining = vec![Remaining {
            dest: dest.clone(),
            batches: vec![
                RemainingBatch {
                    kind: BatchKind::Copy,
                    dest_dir: dest.clone(),
                    conflict: ConflictDto::Skip,
                    items: ["igual.txt", "cambia.txt", "borrado.txt"].iter().map(|n| (src.join(n), totals)).chain([(src.clone(), totals)]).collect(),
                },
                RemainingBatch { kind: BatchKind::Move, dest_dir: tmp.path().join("desmontado"), conflict: ConflictDto::KeepBoth, items: vec![(src.join("igual.txt"), totals)] },
            ],
        }];
        let file_path = tmp.path().join("cola.duxqueue");
        write(&file_path, &build(&remaining, 1), false).unwrap();
        assert_eq!(write(&file_path, &build(&remaining, 1), false), Err("selfile_exists".into()));

        std::fs::write(src.join("cambia.txt"), "123456").unwrap();
        std::fs::remove_file(src.join("borrado.txt")).unwrap();
        let mut file = read(&file_path).unwrap();
        file.jobs[0].batches[0].items.push(FileItem { path: PathBuf::from("/tmp/../etc/passwd"), bytes: 0, mtime_ms: None });
        file.jobs[0].batches[0].items.push(FileItem { path: PathBuf::from("relativo.txt"), bytes: 0, mtime_ms: None });
        std::fs::create_dir_all(dest.join("dentro")).unwrap();
        file.jobs[0].batches.push(FileBatch { kind: BatchKind::Copy, dest_dir: src.join("carpeta"), conflict: ConflictDto::Skip, items: vec![FileItem { path: src.clone(), bytes: 0, mtime_ms: None }] });

        let p = preview(&file, 7, &file_path);
        let checks: Vec<Check> = p.jobs[0].batches[0].items.iter().map(|i| i.check).collect();
        assert_eq!(checks, vec![Check::Ok, Check::Changed, Check::Missing, Check::Ok, Check::Rejected, Check::Rejected]);
        assert_eq!(p.jobs[0].batches[1].dest_error.as_deref(), Some("dest_missing"));
        assert_eq!(p.jobs[0].batches[2].items[0].check, Check::IntoItself);
        assert_eq!((p.ok, p.changed, p.bad), (2, 1, 5));

        let strict = accepted(&file, false);
        assert_eq!(strict.len(), 1, "solo el lote con destino válido y algo válido");
        assert_eq!(strict[0].sources, vec![src.join("igual.txt"), src.clone()]);
        assert_eq!(accepted(&file, true)[0].sources.len(), 3, "con avisos entra el que cambió");
    }

    #[test]
    fn un_fichero_mal_formado_o_de_otra_version_se_rechaza() {
        assert_eq!(parse(b"no es json").unwrap_err(), "queue_invalid");
        assert_eq!(parse(br#"{"format":"otro","version":1,"created_ms":0,"jobs":[]}"#).unwrap_err(), "queue_invalid");
        assert_eq!(parse(br#"{"format":"duxqueue","version":9,"created_ms":0,"jobs":[]}"#).unwrap_err(), "queue_version");
        assert!(parse(br#"{"format":"duxqueue","version":1,"created_ms":0,"jobs":[]}"#).is_ok());
        assert!(!safe_path(Path::new("/a/b\u{7}c")));
        assert!(safe_path(Path::new("/a/b c")));
    }
}
