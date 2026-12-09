//! Plan de sincronización a partir del resultado de `compare`.
//!
//! Solo decide qué habría que hacer con cada elemento; no copia ni borra nada. El plan es
//! serializable para que el usuario lo revise y cambie acciones antes de ejecutarlo. Quien lo
//! ejecute debe borrar en orden inverso al de la lista, porque una carpeta va antes que su
//! contenido.

use serde::{Deserialize, Serialize};

use crate::ToolError;
use crate::compare::{Class, CompareResult, EntryKind, SideInfo};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncMode {
    /// Copia a la derecha lo que falta o es más antiguo allí. No borra ni pisa lo más nuevo.
    LeftToRight,
    RightToLeft,
    /// Copia en los dos sentidos; en cada pareja gana el más nuevo.
    Both,
    /// Deja el destino igual que `source`: copia todo lo distinto, aunque el destino sea más
    /// nuevo, y borra en el destino lo que no está en el origen.
    Mirror {
        source: Side,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    CopyToRight,
    CopyToLeft,
    DeleteLeft,
    DeleteRight,
    Skip,
    /// No hay forma segura de decidir; el usuario debe elegir una acción.
    Conflict,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncItem {
    pub rel: String,
    pub class: Class,
    pub left: Option<SideInfo>,
    pub right: Option<SideInfo>,
    pub action: Action,
}

impl SyncItem {
    fn affected(&self, action: Action) -> Option<&SideInfo> {
        match action {
            Action::CopyToRight | Action::DeleteLeft => self.left.as_ref(),
            Action::CopyToLeft | Action::DeleteRight => self.right.as_ref(),
            Action::Skip | Action::Conflict => self.left.as_ref().or(self.right.as_ref()),
        }
    }

    /// Bytes que copia o borra la acción actual; cero si se omite o está en conflicto.
    pub fn bytes(&self) -> u64 {
        match self.action {
            Action::Skip | Action::Conflict => 0,
            action => self.affected(action).map_or(0, |side| side.size),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Tally {
    pub files: u64,
    pub dirs: u64,
    pub bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SyncTotals {
    pub copy_to_right: Tally,
    pub copy_to_left: Tally,
    pub delete_left: Tally,
    pub delete_right: Tally,
    pub skip: Tally,
    pub conflict: Tally,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncPlan {
    pub mode: SyncMode,
    pub items: Vec<SyncItem>,
}

fn one_way(class: Class, source: Side) -> Action {
    let (copy, source_only, source_newer) = match source {
        Side::Left => (Action::CopyToRight, Class::LeftOnly, Class::LeftNewer),
        Side::Right => (Action::CopyToLeft, Class::RightOnly, Class::RightNewer),
    };
    match class {
        c if c == source_only || c == source_newer => copy,
        Class::Different | Class::TypeMismatch => Action::Conflict,
        _ => Action::Skip,
    }
}

fn mirror(class: Class, source: Side) -> Action {
    let (copy, delete, source_only) = match source {
        Side::Left => (Action::CopyToRight, Action::DeleteRight, Class::LeftOnly),
        Side::Right => (Action::CopyToLeft, Action::DeleteLeft, Class::RightOnly),
    };
    match class {
        Class::Equal => Action::Skip,
        Class::TypeMismatch => Action::Conflict,
        Class::LeftOnly | Class::RightOnly if class != source_only => delete,
        _ => copy,
    }
}

fn default_action(class: Class, mode: SyncMode) -> Action {
    match mode {
        SyncMode::LeftToRight => one_way(class, Side::Left),
        SyncMode::RightToLeft => one_way(class, Side::Right),
        SyncMode::Mirror { source } => mirror(class, source),
        SyncMode::Both => match class {
            Class::LeftOnly | Class::LeftNewer => Action::CopyToRight,
            Class::RightOnly | Class::RightNewer => Action::CopyToLeft,
            Class::Equal => Action::Skip,
            Class::Different | Class::TypeMismatch => Action::Conflict,
        },
    }
}

/// Propone una acción por elemento según el modo. Lo que no se puede decidir sin riesgo
/// (misma fecha y distinto contenido, fichero frente a carpeta) queda como `Conflict`.
pub fn plan(result: &CompareResult, mode: SyncMode) -> SyncPlan {
    let items = result
        .items
        .iter()
        .map(|item| SyncItem {
            rel: item.rel.clone(),
            class: item.class,
            left: item.left.clone(),
            right: item.right.clone(),
            action: default_action(item.class, mode),
        })
        .collect();
    SyncPlan { mode, items }
}

impl SyncPlan {
    /// Cambia la acción de un elemento. Rechaza con `invalid_action` lo que no se puede hacer:
    /// copiar o borrar desde un lado donde el elemento no existe.
    pub fn set_action(&mut self, index: usize, action: Action) -> Result<(), ToolError> {
        let item = self
            .items
            .get_mut(index)
            .ok_or(ToolError::Invalid("invalid_index"))?;
        let feasible = match action {
            Action::CopyToRight | Action::DeleteLeft => item.left.is_some(),
            Action::CopyToLeft | Action::DeleteRight => item.right.is_some(),
            Action::Skip | Action::Conflict => true,
        };
        if !feasible {
            return Err(ToolError::Invalid("invalid_action"));
        }
        item.action = action;
        Ok(())
    }

    /// Ficheros, carpetas y bytes por acción.
    pub fn totals(&self) -> SyncTotals {
        let mut totals = SyncTotals::default();
        for item in &self.items {
            let tally = match item.action {
                Action::CopyToRight => &mut totals.copy_to_right,
                Action::CopyToLeft => &mut totals.copy_to_left,
                Action::DeleteLeft => &mut totals.delete_left,
                Action::DeleteRight => &mut totals.delete_right,
                Action::Skip => &mut totals.skip,
                Action::Conflict => &mut totals.conflict,
            };
            if item
                .affected(item.action)
                .is_some_and(|side| side.kind == EntryKind::Dir)
            {
                tally.dirs += 1;
            } else {
                tally.files += 1;
            }
            tally.bytes += item.bytes();
        }
        totals
    }

    pub fn has_conflicts(&self) -> bool {
        self.items
            .iter()
            .any(|item| item.action == Action::Conflict)
    }
}

#[cfg(test)]
mod tests;
