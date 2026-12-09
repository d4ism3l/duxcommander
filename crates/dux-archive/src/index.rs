//! Índice en memoria de un comprimido: el árbol de carpetas que el panel navega.

use std::collections::HashMap;

use crate::sanitize::split_path;
use crate::{ArchiveError, Entry, Limits, Rejected};

pub(crate) const MAX_REJECTED: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    File,
    Dir,
    Symlink,
    /// Enlaces duros, dispositivos, tuberías y cabeceras de extensión: no se listan ni se extraen.
    Special,
}

/// Una entrada tal como la da el formato, antes de validar su ruta.
#[derive(Debug, Clone)]
pub(crate) struct RawEntry {
    pub name: String,
    pub kind: Kind,
    pub size: u64,
    pub packed: Option<u64>,
    pub mtime_ms: Option<i64>,
    pub encrypted: bool,
    pub link_target: Option<String>,
}

#[derive(Debug)]
pub(crate) struct Node {
    pub entry: Entry,
    /// Posición de la entrada en el comprimido; `None` en las carpetas sintetizadas.
    pub raw: Option<usize>,
    pub children: Vec<usize>,
}

#[derive(Debug)]
pub(crate) struct Index {
    /// El nodo 0 es la raíz.
    pub nodes: Vec<Node>,
    by_path: HashMap<String, usize>,
    pub rejected: Vec<Rejected>,
    pub rejected_dropped: u64,
}

impl Index {
    pub fn build(raw: &[RawEntry], limits: &Limits) -> Result<Index, ArchiveError> {
        if raw.len() as u64 > limits.max_entries {
            return Err(ArchiveError::LimitExceeded("entries"));
        }
        let root = Node { entry: dir_entry(String::new(), String::new(), true), raw: None, children: Vec::new() };
        let mut index = Index { nodes: vec![root], by_path: HashMap::new(), rejected: Vec::new(), rejected_dropped: 0 };
        index.by_path.insert(String::new(), 0);
        for (position, item) in raw.iter().enumerate() {
            if item.kind == Kind::Special {
                index.reject(&item.name, "unsupported_entry");
                continue;
            }
            match split_path(&item.name, limits.max_depth) {
                Ok(parts) if parts.is_empty() => {}
                Ok(parts) => {
                    if let Err(code) = index.insert(&parts, position, item) {
                        index.reject(&item.name, code);
                    }
                }
                Err(code) => index.reject(&item.name, code),
            }
            if index.nodes.len() as u64 > limits.max_entries.saturating_add(1) {
                return Err(ArchiveError::LimitExceeded("entries"));
            }
        }
        Ok(index)
    }

    fn reject(&mut self, name: &str, code: &'static str) {
        if self.rejected.len() < MAX_REJECTED {
            let shown: String = name.chars().take(512).collect();
            self.rejected.push(Rejected { raw_name: shown, code: code.to_string() });
        } else {
            self.rejected_dropped += 1;
        }
    }

    fn insert(&mut self, parts: &[String], position: usize, item: &RawEntry) -> Result<(), &'static str> {
        let Some((last, parents)) = parts.split_last() else {
            return Ok(());
        };
        for depth in 1..=parents.len() {
            let ancestor = parents[..depth].join("/");
            if self.by_path.get(&ancestor).is_some_and(|id| !self.nodes[*id].entry.is_dir) {
                return Err("conflicting_path");
            }
        }
        let path = parts.join("/");
        if let Some(existing) = self.by_path.get(&path).copied() {
            let node = &mut self.nodes[existing];
            if !(node.entry.is_dir && item.kind == Kind::Dir) {
                return Err("duplicate");
            }
            if node.entry.synthetic {
                node.entry.synthetic = false;
                node.entry.mtime_ms = item.mtime_ms;
                node.raw = Some(position);
            }
            return Ok(());
        }
        let mut parent = 0;
        let mut prefix = String::new();
        for name in parents {
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(name);
            parent = match self.by_path.get(&prefix) {
                Some(id) => *id,
                None => self.push(parent, Node { entry: dir_entry(prefix.clone(), name.clone(), true), raw: None, children: Vec::new() }),
            };
        }
        let entry = Entry {
            path: path.clone(),
            name: last.clone(),
            is_dir: item.kind == Kind::Dir,
            size: if item.kind == Kind::File { item.size } else { 0 },
            packed_size: if item.kind == Kind::File { item.packed } else { None },
            mtime_ms: item.mtime_ms,
            encrypted: item.encrypted,
            is_symlink: item.kind == Kind::Symlink,
            link_target: if item.kind == Kind::Symlink { item.link_target.clone() } else { None },
            synthetic: false,
        };
        self.push(parent, Node { entry, raw: Some(position), children: Vec::new() });
        Ok(())
    }

    fn push(&mut self, parent: usize, node: Node) -> usize {
        let id = self.nodes.len();
        self.by_path.insert(node.entry.path.clone(), id);
        self.nodes.push(node);
        self.nodes[parent].children.push(id);
        id
    }

    /// Nodo de una ruta interna. Acepta barras de más al principio o al final; cualquier
    /// otra cosa rara (`..`, unidad…) simplemente no existe.
    pub fn find(&self, inner: &str) -> Option<usize> {
        let parts = split_path(inner.trim_matches('/'), usize::MAX).ok()?;
        self.by_path.get(&parts.join("/")).copied()
    }

    /// Identificadores del nodo y de todo lo que cuelga de él, los padres antes que los hijos.
    pub fn subtree(&self, start: usize) -> Vec<usize> {
        let mut out = Vec::new();
        let mut stack = vec![start];
        while let Some(id) = stack.pop() {
            out.push(id);
            stack.extend(self.nodes[id].children.iter().rev().copied());
        }
        out
    }
}

fn dir_entry(path: String, name: String, synthetic: bool) -> Entry {
    Entry { path, name, is_dir: true, size: 0, packed_size: None, mtime_ms: None, encrypted: false, is_symlink: false, link_target: None, synthetic }
}
