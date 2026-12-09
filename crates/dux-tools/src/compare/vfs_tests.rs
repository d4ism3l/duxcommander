//! Pruebas de `compare_vfs` con un proveedor en memoria que hace de remoto.

use std::collections::BTreeMap;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, UNIX_EPOCH};

use dux_core::Entry;
use dux_vfs::{Capabilities, LocalVfs, Vfs, VfsError, VfsWrite, WriteOptions};
use sha2::{Digest, Sha256};

use super::*;
use crate::sync::{Action, Side, SyncMode, plan};

const T0_MS: i64 = 1_700_000_000_000;
const ROOT: &str = "/remoto";

enum Node {
    Dir,
    File {
        data: Vec<u8>,
        modified_ms: i64,
        /// Tamaño que se anuncia al listar, para simular ficheros enormes sin crearlos.
        declared_size: Option<u64>,
    },
}

/// Árbol en memoria con capacidades configurables, fallo de listado en una ruta y suma opcional.
struct MemVfs {
    tree: BTreeMap<PathBuf, Node>,
    caps: Capabilities,
    fail_list: Option<PathBuf>,
    with_hash: bool,
    reads: AtomicUsize,
}

impl MemVfs {
    fn remote() -> Self {
        let mut tree = BTreeMap::new();
        tree.insert(PathBuf::from(ROOT), Node::Dir);
        Self {
            tree,
            caps: Capabilities {
                case_sensitive: true,
                mtime_resolution_ms: 1,
                remote: true,
                writable: true,
            },
            fail_list: None,
            with_hash: false,
            reads: AtomicUsize::new(0),
        }
    }

    fn put(&mut self, rel: &str, data: &[u8], modified_ms: i64) -> &mut Self {
        self.put_sized(rel, data, modified_ms, None)
    }

    fn put_sized(
        &mut self,
        rel: &str,
        data: &[u8],
        modified_ms: i64,
        declared_size: Option<u64>,
    ) -> &mut Self {
        let path = Path::new(ROOT).join(rel);
        let mut dir = path.parent();
        while let Some(d) = dir.filter(|d| d.starts_with(ROOT)) {
            self.tree.entry(d.to_path_buf()).or_insert(Node::Dir);
            dir = d.parent();
        }
        self.tree.insert(
            path,
            Node::File {
                data: data.to_vec(),
                modified_ms,
                declared_size,
            },
        );
        self
    }

    fn reads(&self) -> usize {
        self.reads.load(Ordering::Relaxed)
    }
}

impl Vfs for MemVfs {
    fn capabilities(&self) -> Capabilities {
        self.caps
    }

    fn resolve_dir(&self, path: &Path) -> Result<PathBuf, VfsError> {
        match self.tree.get(path) {
            Some(Node::Dir) => Ok(path.to_path_buf()),
            Some(_) => Err(VfsError::NotADirectory),
            None => Err(VfsError::NotFound),
        }
    }

    fn list(&self, dir: &Path) -> Result<Vec<Entry>, VfsError> {
        if self.fail_list.as_deref() == Some(dir) {
            return Err(VfsError::Network("timeout".into()));
        }
        match self.tree.get(dir) {
            Some(Node::Dir) => {}
            Some(_) => return Err(VfsError::NotADirectory),
            None => return Err(VfsError::NotFound),
        }
        Ok(self
            .tree
            .iter()
            .filter(|(path, _)| path.parent() == Some(dir))
            .map(|(path, node)| {
                let name = path.file_name().unwrap().to_os_string();
                let display = name.to_string_lossy().into_owned();
                let (kind, size, modified_ms) = match node {
                    Node::Dir => (dux_core::EntryKind::Dir, 0, None),
                    Node::File {
                        data,
                        modified_ms,
                        declared_size,
                    } => (
                        dux_core::EntryKind::File,
                        declared_size.unwrap_or(data.len() as u64),
                        Some(*modified_ms),
                    ),
                };
                Entry {
                    hidden: display.starts_with('.'),
                    name,
                    display,
                    kind,
                    links_to_dir: false,
                    readonly: false,
                    size,
                    modified_ms,
                }
            })
            .collect())
    }

    fn stat(&self, _path: &Path) -> Result<Entry, VfsError> {
        Err(VfsError::Unsupported)
    }

    fn read_link(&self, _path: &Path) -> Result<PathBuf, VfsError> {
        Err(VfsError::Unsupported)
    }

    fn open_read(
        &self,
        path: &Path,
        offset: u64,
    ) -> Result<Box<dyn std::io::Read + Send>, VfsError> {
        let Some(Node::File { data, .. }) = self.tree.get(path) else {
            return Err(VfsError::NotFound);
        };
        self.reads.fetch_add(1, Ordering::Relaxed);
        let mut cursor = Cursor::new(data.clone());
        cursor.set_position(offset);
        Ok(Box::new(cursor))
    }

    fn open_write(
        &self,
        _path: &Path,
        _options: WriteOptions,
    ) -> Result<Box<dyn VfsWrite>, VfsError> {
        Err(VfsError::Unsupported)
    }

    fn make_dir(&self, _dir: &Path, _name: &str) -> Result<PathBuf, VfsError> {
        Err(VfsError::Unsupported)
    }

    fn rename(&self, _from: &Path, _to: &Path, _replace: bool) -> Result<(), VfsError> {
        Err(VfsError::Unsupported)
    }

    fn remove_file(&self, _path: &Path) -> Result<(), VfsError> {
        Err(VfsError::Unsupported)
    }

    fn remove_dir(&self, _path: &Path) -> Result<(), VfsError> {
        Err(VfsError::Unsupported)
    }

    fn set_modified(&self, _path: &Path, _modified_ms: i64) -> Result<(), VfsError> {
        Err(VfsError::Unsupported)
    }

    fn hash(&self, path: &Path, algorithm: &str) -> Result<Option<String>, VfsError> {
        if !self.with_hash || algorithm != "sha256" {
            return Ok(None);
        }
        let Some(Node::File { data, .. }) = self.tree.get(path) else {
            return Err(VfsError::NotFound);
        };
        let sum: String = Sha256::digest(data)
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect();
        Ok(Some(sum))
    }
}

fn local_file(dir: &Path, rel: &str, data: &[u8], modified_ms: i64) {
    let path = dir.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, data).unwrap();
    let when = UNIX_EPOCH + Duration::from_millis(modified_ms as u64);
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(when)
        .unwrap();
}

fn opts() -> CompareOptions {
    CompareOptions {
        case_insensitive_names: false,
        ..Default::default()
    }
}

fn content() -> CompareOptions {
    CompareOptions {
        method: CompareMethod::Content,
        ..opts()
    }
}

fn run(
    left: &dyn Vfs,
    left_root: &Path,
    right: &dyn Vfs,
    opts: &CompareOptions,
) -> Result<CompareResult, ToolError> {
    compare_vfs(
        left,
        left_root,
        right,
        Path::new(ROOT),
        opts,
        &AtomicBool::new(false),
        &mut |_| {},
    )
}

fn classes(result: &CompareResult) -> Vec<(&str, Class)> {
    result
        .items
        .iter()
        .map(|i| (i.rel.as_str(), i.class))
        .collect()
}

#[test]
fn la_tolerancia_de_fecha_crece_hasta_la_resolucion_del_remoto() {
    let tmp = tempfile::tempdir().unwrap();
    local_file(tmp.path(), "f", b"abc", T0_MS + 59_000);
    local_file(tmp.path(), "g", b"abc", T0_MS + 61_000);
    let mut remote = MemVfs::remote();
    remote.put("f", b"abc", T0_MS).put("g", b"abc", T0_MS);

    let exact = run(&LocalVfs, tmp.path(), &remote, &opts()).unwrap();
    assert_eq!(
        classes(&exact),
        [("f", Class::LeftNewer), ("g", Class::LeftNewer)]
    );

    remote.caps.mtime_resolution_ms = 60_000;
    let by_minute = run(&LocalVfs, tmp.path(), &remote, &opts()).unwrap();
    assert_eq!(
        classes(&by_minute),
        [("f", Class::Equal), ("g", Class::LeftNewer)]
    );
    let swapped = compare_vfs(
        &remote,
        Path::new(ROOT),
        &LocalVfs,
        tmp.path(),
        &opts(),
        &AtomicBool::new(false),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(
        classes(&swapped),
        [("f", Class::Equal), ("g", Class::RightNewer)]
    );

    let wide = CompareOptions {
        time_tolerance_secs: 120,
        ..opts()
    };
    let result = run(&LocalVfs, tmp.path(), &remote, &wide).unwrap();
    assert!(result.items.iter().all(|i| i.class == Class::Equal));
}

#[test]
fn si_un_proveedor_no_distingue_mayusculas_los_nombres_se_emparejan_sin_distinguirlas() {
    let tmp = tempfile::tempdir().unwrap();
    local_file(tmp.path(), "Foto.JPG", b"abc", T0_MS);
    let mut remote = MemVfs::remote();
    remote.put("foto.jpg", b"abc", T0_MS);

    let sensitive = run(&LocalVfs, tmp.path(), &remote, &opts()).unwrap();
    if LocalVfs.capabilities().case_sensitive {
        assert_eq!(sensitive.items.len(), 2);
    }

    remote.caps.case_sensitive = false;
    let folded = run(&LocalVfs, tmp.path(), &remote, &opts()).unwrap();
    assert_eq!(classes(&folded), [("Foto.JPG", Class::Equal)]);
    assert_eq!(
        folded.items[0].right.as_ref().unwrap().rel,
        Path::new("foto.jpg")
    );

    let masked = CompareOptions {
        include_mask: Some("*.jpg".into()),
        ..opts()
    };
    assert_eq!(
        run(&LocalVfs, tmp.path(), &remote, &masked)
            .unwrap()
            .items
            .len(),
        1
    );

    let forced = CompareOptions {
        case_from_providers: false,
        ..opts()
    };
    let result = run(&LocalVfs, tmp.path(), &remote, &forced).unwrap();
    assert_eq!(
        classes(&result),
        [
            ("Foto.JPG", Class::LeftOnly),
            ("foto.jpg", Class::RightOnly)
        ]
    );
}

#[test]
fn un_fallo_de_red_en_una_subcarpeta_omite_el_subarbol_y_el_espejo_no_borra_nada_de_el() {
    let tmp = tempfile::tempdir().unwrap();
    local_file(tmp.path(), "sub/local.txt", b"a", T0_MS);
    local_file(tmp.path(), "sub/dentro/otro.txt", b"a", T0_MS);
    local_file(tmp.path(), "ok.txt", b"a", T0_MS);
    let mut remote = MemVfs::remote();
    remote
        .put("sub/remoto.txt", b"b", T0_MS)
        .put("sub/dentro/mas.txt", b"b", T0_MS)
        .put("sobra.txt", b"c", T0_MS);
    remote.fail_list = Some(Path::new(ROOT).join("sub"));

    let result = run(&LocalVfs, tmp.path(), &remote, &opts()).unwrap();
    assert_eq!(
        classes(&result),
        [("ok.txt", Class::LeftOnly), ("sobra.txt", Class::RightOnly)]
    );
    assert_eq!(result.errors.len(), 1);
    assert_eq!(result.errors[0].code, "network:timeout");
    assert!(result.errors[0].path.ends_with("sub"));

    for source in [Side::Left, Side::Right] {
        let mirror = plan(&result, SyncMode::Mirror { source });
        assert!(mirror.items.iter().all(|i| !i.rel.starts_with("sub")));
        let deletes: Vec<&str> = mirror
            .items
            .iter()
            .filter(|i| matches!(i.action, Action::DeleteLeft | Action::DeleteRight))
            .map(|i| i.rel.as_str())
            .collect();
        let expected = if source == Side::Left {
            "sobra.txt"
        } else {
            "ok.txt"
        };
        assert_eq!(deletes, [expected]);
    }

    let swapped = compare_vfs(
        &remote,
        Path::new(ROOT),
        &LocalVfs,
        tmp.path(),
        &opts(),
        &AtomicBool::new(false),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(
        classes(&swapped),
        [("ok.txt", Class::RightOnly), ("sobra.txt", Class::LeftOnly)]
    );
    assert_eq!(swapped.errors.len(), 1);
}

#[test]
fn un_fallo_al_listar_la_raiz_de_cualquier_lado_aborta() {
    let tmp = tempfile::tempdir().unwrap();
    local_file(tmp.path(), "a.txt", b"a", T0_MS);
    let mut remote = MemVfs::remote();
    remote.put("b.txt", b"b", T0_MS);
    remote.fail_list = Some(PathBuf::from(ROOT));

    assert_eq!(
        run(&LocalVfs, tmp.path(), &remote, &opts()),
        Err(ToolError::Network("timeout".into()))
    );
    let cancel = AtomicBool::new(false);
    assert_eq!(
        compare_vfs(
            &remote,
            Path::new(ROOT),
            &LocalVfs,
            tmp.path(),
            &opts(),
            &cancel,
            &mut |_| {}
        ),
        Err(ToolError::Network("timeout".into()))
    );
    remote.fail_list = None;
    assert_eq!(
        run(&LocalVfs, &tmp.path().join("no"), &remote, &opts()),
        Err(ToolError::NotFound)
    );
    assert_eq!(
        compare_vfs(
            &LocalVfs,
            tmp.path(),
            &remote,
            &Path::new(ROOT).join("b.txt"),
            &opts(),
            &cancel,
            &mut |_| {}
        ),
        Err(ToolError::Invalid("not_a_directory"))
    );
}

#[test]
fn con_suma_remota_el_contenido_se_compara_sin_traer_el_fichero() {
    let tmp = tempfile::tempdir().unwrap();
    local_file(tmp.path(), "igual", b"abcd", T0_MS);
    local_file(tmp.path(), "distinto", b"abcd", T0_MS);
    let mut remote = MemVfs::remote();
    remote
        .put("igual", b"abcd", T0_MS)
        .put("distinto", b"abXd", T0_MS);
    remote.with_hash = true;

    let mut seen = Vec::new();
    let result = compare_vfs(
        &LocalVfs,
        tmp.path(),
        &remote,
        Path::new(ROOT),
        &content(),
        &AtomicBool::new(false),
        &mut |s| seen.push(*s),
    )
    .unwrap();
    assert_eq!(
        classes(&result),
        [("distinto", Class::Different), ("igual", Class::Equal)]
    );
    assert_eq!(remote.reads(), 0);
    assert!(result.errors.is_empty());
    let last = seen.last().unwrap();
    assert_eq!((last.files_done, last.bytes_done), (2, 8));

    let mut other = MemVfs::remote();
    other
        .put("igual", b"abcd", T0_MS)
        .put("distinto", b"abcd", T0_MS);
    other.with_hash = true;
    let both = compare_vfs(
        &other,
        Path::new(ROOT),
        &remote,
        Path::new(ROOT),
        &content(),
        &AtomicBool::new(false),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(
        classes(&both),
        [("distinto", Class::Different), ("igual", Class::Equal)]
    );
    assert_eq!((other.reads(), remote.reads()), (0, 0));
}

#[test]
fn con_suma_en_un_solo_remoto_solo_se_trae_el_fichero_del_otro() {
    let mut with_sum = MemVfs::remote();
    with_sum.put("f", b"abcd", T0_MS);
    with_sum.with_hash = true;
    let mut without = MemVfs::remote();
    without.put("f", b"abcd", T0_MS);

    let result = run(&with_sum, Path::new(ROOT), &without, &content()).unwrap();
    assert_eq!(classes(&result), [("f", Class::Equal)]);
    assert_eq!((with_sum.reads(), without.reads()), (0, 1));
}

#[test]
fn sin_suma_el_contenido_se_compara_por_bloques_con_progreso_y_cancelacion() {
    let tmp = tempfile::tempdir().unwrap();
    let mut data = vec![7u8; 600_000];
    local_file(tmp.path(), "grande", &data, T0_MS);
    local_file(tmp.path(), "cambia", &data, T0_MS);
    let mut remote = MemVfs::remote();
    remote.put("grande", &data, T0_MS);
    data[599_999] = 8;
    remote.put("cambia", &data, T0_MS);

    let mut seen = Vec::new();
    let result = compare_vfs(
        &LocalVfs,
        tmp.path(),
        &remote,
        Path::new(ROOT),
        &content(),
        &AtomicBool::new(false),
        &mut |s| seen.push(*s),
    )
    .unwrap();
    assert_eq!(
        classes(&result),
        [("cambia", Class::Different), ("grande", Class::Equal)]
    );
    assert_eq!(remote.reads(), 2);
    assert!(result.items.iter().all(|i| !i.content_skipped));
    let last = seen.last().unwrap();
    assert_eq!(
        (last.files_done, last.files_total, last.bytes_done),
        (2, 2, 1_200_000)
    );
    assert!(
        seen.iter()
            .filter(|s| s.bytes_done > 0 && s.bytes_done < 600_000)
            .count()
            >= 2
    );

    let cancel = AtomicBool::new(false);
    let cancelled = compare_vfs(
        &LocalVfs,
        tmp.path(),
        &remote,
        Path::new(ROOT),
        &content(),
        &cancel,
        &mut |s| {
            if s.bytes_done > 0 {
                cancel.store(true, Ordering::Relaxed);
            }
        },
    );
    assert_eq!(cancelled, Err(ToolError::Cancelled));
}

#[test]
fn por_encima_del_limite_no_se_trae_el_contenido_y_se_marca_el_elemento() {
    let tmp = tempfile::tempdir().unwrap();
    local_file(tmp.path(), "f", b"abcdefgh", T0_MS);
    local_file(tmp.path(), "chico", b"ab", T0_MS);
    let mut remote = MemVfs::remote();
    remote
        .put("f", b"abcdXfgh", T0_MS)
        .put("chico", b"aX", T0_MS);

    let limited = CompareOptions {
        max_content_size: Some(4),
        ..content()
    };
    let mut seen = Vec::new();
    let result = compare_vfs(
        &LocalVfs,
        tmp.path(),
        &remote,
        Path::new(ROOT),
        &limited,
        &AtomicBool::new(false),
        &mut |s| seen.push(*s),
    )
    .unwrap();
    assert_eq!(
        classes(&result),
        [("chico", Class::Different), ("f", Class::Equal)]
    );
    let skipped: Vec<bool> = result.items.iter().map(|i| i.content_skipped).collect();
    assert_eq!(skipped, [false, true]);
    assert_eq!(remote.reads(), 1);
    let last = seen.last().unwrap();
    assert_eq!(
        (
            last.files_done,
            last.files_total,
            last.bytes_done,
            last.bytes_total
        ),
        (2, 2, 2, 2)
    );

    let unlimited = run(&LocalVfs, tmp.path(), &remote, &content()).unwrap();
    assert_eq!(
        classes(&unlimited),
        [("chico", Class::Different), ("f", Class::Different)]
    );
}

#[test]
fn el_limite_por_defecto_es_de_64_mib_solo_cuando_hay_que_traer_de_un_remoto() {
    let big = Some(REMOTE_CONTENT_LIMIT + 1);
    let mut a = MemVfs::remote();
    a.put_sized("enorme", b"abcd", T0_MS, big).put_sized(
        "justo",
        b"abcd",
        T0_MS,
        Some(REMOTE_CONTENT_LIMIT),
    );
    let mut b = MemVfs::remote();
    b.put_sized("enorme", b"abXd", T0_MS, big).put_sized(
        "justo",
        b"abXd",
        T0_MS,
        Some(REMOTE_CONTENT_LIMIT),
    );

    let result = run(&a, Path::new(ROOT), &b, &content()).unwrap();
    assert_eq!(
        classes(&result),
        [("enorme", Class::Equal), ("justo", Class::Different)]
    );
    assert!(result.items[0].content_skipped && !result.items[1].content_skipped);
    assert_eq!((a.reads(), b.reads()), (1, 1));

    a.caps.remote = false;
    b.caps.remote = false;
    let local = run(&a, Path::new(ROOT), &b, &content()).unwrap();
    assert_eq!(local.items[0].class, Class::Different);
    assert!(!local.items[0].content_skipped);

    a.caps.remote = true;
    b.caps.remote = true;
    a.with_hash = true;
    b.with_hash = true;
    let reads_before = (a.reads(), b.reads());
    let by_sum = run(&a, Path::new(ROOT), &b, &content()).unwrap();
    assert_eq!(by_sum.items[0].class, Class::Different);
    assert!(!by_sum.items[0].content_skipped);
    assert_eq!((a.reads(), b.reads()), reads_before);
}

#[test]
fn una_suma_remota_con_forma_invalida_no_se_usa() {
    struct BadSum(MemVfs);
    impl Vfs for BadSum {
        fn capabilities(&self) -> Capabilities {
            self.0.capabilities()
        }
        fn resolve_dir(&self, path: &Path) -> Result<PathBuf, VfsError> {
            self.0.resolve_dir(path)
        }
        fn list(&self, dir: &Path) -> Result<Vec<Entry>, VfsError> {
            self.0.list(dir)
        }
        fn stat(&self, path: &Path) -> Result<Entry, VfsError> {
            self.0.stat(path)
        }
        fn read_link(&self, path: &Path) -> Result<PathBuf, VfsError> {
            self.0.read_link(path)
        }
        fn open_read(
            &self,
            path: &Path,
            offset: u64,
        ) -> Result<Box<dyn std::io::Read + Send>, VfsError> {
            self.0.open_read(path, offset)
        }
        fn open_write(
            &self,
            path: &Path,
            options: WriteOptions,
        ) -> Result<Box<dyn VfsWrite>, VfsError> {
            self.0.open_write(path, options)
        }
        fn make_dir(&self, dir: &Path, name: &str) -> Result<PathBuf, VfsError> {
            self.0.make_dir(dir, name)
        }
        fn rename(&self, from: &Path, to: &Path, replace: bool) -> Result<(), VfsError> {
            self.0.rename(from, to, replace)
        }
        fn remove_file(&self, path: &Path) -> Result<(), VfsError> {
            self.0.remove_file(path)
        }
        fn remove_dir(&self, path: &Path) -> Result<(), VfsError> {
            self.0.remove_dir(path)
        }
        fn set_modified(&self, path: &Path, modified_ms: i64) -> Result<(), VfsError> {
            self.0.set_modified(path, modified_ms)
        }
        fn hash(&self, _path: &Path, _algorithm: &str) -> Result<Option<String>, VfsError> {
            Ok(Some("no es una suma".into()))
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    local_file(tmp.path(), "f", b"abcd", T0_MS);
    let mut inner = MemVfs::remote();
    inner.put("f", b"abXd", T0_MS);
    let remote = BadSum(inner);

    let result = run(&LocalVfs, tmp.path(), &remote, &content()).unwrap();
    assert_eq!(classes(&result), [("f", Class::Different)]);
    assert_eq!(remote.0.reads(), 1);
}
