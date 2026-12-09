use std::path::PathBuf;

use super::*;
use crate::compare::{CompareItem, CompareOptions, compare_dirs};

fn side(rel: &str, size: u64, kind: EntryKind) -> Option<SideInfo> {
    Some(SideInfo {
        rel: PathBuf::from(rel),
        kind,
        size,
        modified: None,
    })
}

fn item(rel: &str, class: Class, left: Option<u64>, right: Option<u64>) -> CompareItem {
    CompareItem {
        rel: rel.into(),
        left: left.and_then(|s| side(rel, s, EntryKind::File)),
        right: right.and_then(|s| side(rel, s, EntryKind::File)),
        class,
        content_skipped: false,
    }
}

/// Un elemento de cada clase, con tamaños distintos para poder comprobar los totales.
fn sample() -> CompareResult {
    CompareResult {
        items: vec![
            item("solo_izq", Class::LeftOnly, Some(1), None),
            item("solo_der", Class::RightOnly, None, Some(2)),
            item("igual", Class::Equal, Some(4), Some(4)),
            item("izq_nuevo", Class::LeftNewer, Some(8), Some(16)),
            item("der_nuevo", Class::RightNewer, Some(32), Some(64)),
            item("distinto", Class::Different, Some(128), Some(256)),
            item("tipo", Class::TypeMismatch, Some(512), Some(0)),
        ],
        errors: Vec::new(),
    }
}

fn actions(plan: &SyncPlan) -> Vec<Action> {
    plan.items.iter().map(|i| i.action).collect()
}

use Action::*;

#[test]
fn de_izquierda_a_derecha_copia_lo_nuevo_y_no_borra_ni_pisa_lo_mas_reciente() {
    let p = plan(&sample(), SyncMode::LeftToRight);
    assert_eq!(
        actions(&p),
        [
            CopyToRight,
            Skip,
            Skip,
            CopyToRight,
            Skip,
            Conflict,
            Conflict
        ]
    );
    let t = p.totals();
    assert_eq!(
        t.copy_to_right,
        Tally {
            files: 2,
            dirs: 0,
            bytes: 9
        }
    );
    assert_eq!(
        t.skip,
        Tally {
            files: 3,
            dirs: 0,
            bytes: 0
        }
    );
    assert_eq!(t.conflict.files, 2);
    assert_eq!(
        (t.copy_to_left, t.delete_left, t.delete_right),
        Default::default()
    );
}

#[test]
fn de_derecha_a_izquierda_es_el_caso_simetrico() {
    let p = plan(&sample(), SyncMode::RightToLeft);
    assert_eq!(
        actions(&p),
        [Skip, CopyToLeft, Skip, Skip, CopyToLeft, Conflict, Conflict]
    );
    assert_eq!(
        p.totals().copy_to_left,
        Tally {
            files: 2,
            dirs: 0,
            bytes: 66
        }
    );
}

#[test]
fn en_ambos_sentidos_gana_el_mas_nuevo() {
    let p = plan(&sample(), SyncMode::Both);
    assert_eq!(
        actions(&p),
        [
            CopyToRight,
            CopyToLeft,
            Skip,
            CopyToRight,
            CopyToLeft,
            Conflict,
            Conflict
        ]
    );
    let t = p.totals();
    assert_eq!((t.copy_to_right.bytes, t.copy_to_left.bytes), (9, 66));
    assert!(p.has_conflicts());
}

#[test]
fn el_espejo_borra_en_el_destino_lo_que_no_esta_en_el_origen() {
    let p = plan(&sample(), SyncMode::Mirror { source: Side::Left });
    assert_eq!(
        actions(&p),
        [
            CopyToRight,
            DeleteRight,
            Skip,
            CopyToRight,
            CopyToRight,
            CopyToRight,
            Conflict
        ]
    );
    let t = p.totals();
    assert_eq!(
        t.copy_to_right,
        Tally {
            files: 4,
            dirs: 0,
            bytes: 1 + 8 + 32 + 128
        }
    );
    assert_eq!(
        t.delete_right,
        Tally {
            files: 1,
            dirs: 0,
            bytes: 2
        }
    );
    assert_eq!(t.delete_left, Tally::default());

    let p = plan(
        &sample(),
        SyncMode::Mirror {
            source: Side::Right,
        },
    );
    assert_eq!(
        actions(&p),
        [
            DeleteLeft, CopyToLeft, Skip, CopyToLeft, CopyToLeft, CopyToLeft, Conflict
        ]
    );
    assert_eq!(
        p.totals().delete_left,
        Tally {
            files: 1,
            dirs: 0,
            bytes: 1
        }
    );
}

#[test]
fn solo_el_espejo_propone_borrar() {
    for mode in [SyncMode::LeftToRight, SyncMode::RightToLeft, SyncMode::Both] {
        let p = plan(&sample(), mode);
        assert!(
            p.items
                .iter()
                .all(|i| !matches!(i.action, DeleteLeft | DeleteRight)),
            "{mode:?}"
        );
    }
}

#[test]
fn el_usuario_puede_cambiar_una_accion_y_los_totales_se_actualizan() {
    let mut p = plan(&sample(), SyncMode::Both);
    p.set_action(5, CopyToLeft).unwrap();
    p.set_action(6, Skip).unwrap();
    p.set_action(0, DeleteLeft).unwrap();
    assert!(!p.has_conflicts());
    let t = p.totals();
    assert_eq!(t.copy_to_left.bytes, 66 + 256);
    assert_eq!(
        t.delete_left,
        Tally {
            files: 1,
            dirs: 0,
            bytes: 1
        }
    );
    assert_eq!(
        t.copy_to_right,
        Tally {
            files: 1,
            dirs: 0,
            bytes: 8
        }
    );
}

#[test]
fn no_se_acepta_una_accion_imposible() {
    let mut p = plan(&sample(), SyncMode::Both);
    assert_eq!(
        p.set_action(0, CopyToLeft),
        Err(ToolError::Invalid("invalid_action"))
    );
    assert_eq!(
        p.set_action(0, DeleteRight),
        Err(ToolError::Invalid("invalid_action"))
    );
    assert_eq!(
        p.set_action(1, CopyToRight),
        Err(ToolError::Invalid("invalid_action"))
    );
    assert_eq!(
        p.set_action(99, Skip),
        Err(ToolError::Invalid("invalid_index"))
    );
    assert_eq!(actions(&p)[..2], [CopyToRight, CopyToLeft]);
}

#[test]
fn las_carpetas_se_cuentan_aparte_de_los_ficheros() {
    let dir = CompareItem {
        rel: "nueva".into(),
        left: side("nueva", 0, EntryKind::Dir),
        right: None,
        class: Class::LeftOnly,
        content_skipped: false,
    };
    let result = CompareResult {
        items: vec![dir, item("nueva/a", Class::LeftOnly, Some(10), None)],
        errors: Vec::new(),
    };
    let t = plan(&result, SyncMode::LeftToRight).totals();
    assert_eq!(
        t.copy_to_right,
        Tally {
            files: 1,
            dirs: 1,
            bytes: 10
        }
    );
}

#[test]
fn el_plan_se_serializa_y_se_recupera_igual() {
    let mut p = plan(&sample(), SyncMode::Mirror { source: Side::Left });
    p.set_action(1, Skip).unwrap();
    let json = serde_json::to_string(&p).unwrap();
    assert!(
        json.contains(r#""mode":{"mirror":{"source":"left"}}"#),
        "{json}"
    );
    assert!(json.contains(r#""action":"copy_to_right""#), "{json}");
    let back: SyncPlan = serde_json::from_str(&json).unwrap();
    assert_eq!(back, p);
    assert_eq!(back.totals(), p.totals());
}

#[test]
fn planificar_no_toca_el_disco_y_parte_de_una_comparacion_real() {
    let tmp = tempfile::tempdir().unwrap();
    let (left, right) = (tmp.path().join("a"), tmp.path().join("b"));
    std::fs::create_dir_all(left.join("sub")).unwrap();
    std::fs::create_dir_all(&right).unwrap();
    std::fs::write(left.join("sub/f.txt"), "hola").unwrap();
    std::fs::write(right.join("viejo.txt"), "adios!").unwrap();
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let result = compare_dirs(
        &left,
        &right,
        &CompareOptions::default(),
        &cancel,
        &mut |_| {},
    )
    .unwrap();

    let p = plan(&result, SyncMode::Mirror { source: Side::Left });
    assert_eq!(
        p.items
            .iter()
            .map(|i| (i.rel.as_str(), i.action))
            .collect::<Vec<_>>(),
        [
            ("sub", CopyToRight),
            ("sub/f.txt", CopyToRight),
            ("viejo.txt", DeleteRight)
        ]
    );
    let t = p.totals();
    assert_eq!(
        (t.copy_to_right, t.delete_right),
        (
            Tally {
                files: 1,
                dirs: 1,
                bytes: 4
            },
            Tally {
                files: 1,
                dirs: 0,
                bytes: 6
            }
        )
    );
    assert!(right.join("viejo.txt").exists() && !right.join("sub").exists());
}
