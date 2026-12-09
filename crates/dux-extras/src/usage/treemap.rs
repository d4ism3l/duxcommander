//! Mapa de árbol «squarified» (Bruls, Huizing y van Wijk): cada elemento es un rectángulo de
//! área proporcional a su tamaño y lo más cuadrado posible.
//!
//! `squarify` está adaptado de `treemap.rs` de rustyfiles (MIT; ver `NOTICE.md`).

use std::collections::VecDeque;
use std::ffi::OsString;

use super::scan::SizeNode;

const MAX_CELLS: usize = 100_000;
const MAX_DEPTH: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }

    pub fn area(&self) -> f64 {
        self.w * self.h
    }

    /// El rectángulo encogido `d` por cada lado, sin bajar de tamaño cero.
    pub fn inset(&self, d: f64) -> Self {
        let (w, h) = ((self.w - 2.0 * d).max(0.0), (self.h - 2.0 * d).max(0.0));
        Self { x: self.x + (self.w - w) / 2.0, y: self.y + (self.h - h) / 2.0, w, h }
    }
}

/// Peor proporción (≥ 1) de una fila de áreas tendida sobre un lado de longitud `side`.
fn worst(min: f64, max: f64, sum: f64, side: f64) -> f64 {
    if sum <= 0.0 || side <= 0.0 || min <= 0.0 {
        return f64::MAX;
    }
    let s2 = side * side;
    ((s2 * max) / (sum * sum)).max((sum * sum) / (s2 * min))
}

/// Reparte `weights` dentro de `bounds`: un rectángulo por peso, en el mismo orden, que
/// cubren `bounds` sin solaparse y con áreas proporcionales a los pesos. Conviene darlos de
/// mayor a menor (si no, funciona igual pero con peores formas). Un peso cero recibe un
/// rectángulo vacío.
pub fn squarify(weights: &[u64], bounds: Rect) -> Vec<Rect> {
    let mut out = vec![Rect::new(bounds.x, bounds.y, 0.0, 0.0); weights.len()];
    let total: f64 = weights.iter().map(|&w| w as f64).sum();
    let usable = bounds.w.is_finite() && bounds.h.is_finite() && bounds.w > 0.0 && bounds.h > 0.0;
    if total <= 0.0 || !usable {
        return out;
    }
    let scale = bounds.area() / total;
    let live: Vec<(usize, f64)> = weights.iter().enumerate().filter(|(_, w)| **w > 0).map(|(i, &w)| (i, w as f64 * scale)).collect();
    let (mut x, mut y, mut w, mut h) = (bounds.x, bounds.y, bounds.w, bounds.h);
    let mut i = 0;
    while i < live.len() {
        let side = w.min(h);
        let (mut min, mut max, mut sum) = (live[i].1, live[i].1, live[i].1);
        let mut j = i + 1;
        while j < live.len() {
            let area = live[j].1;
            let (next_min, next_max, next_sum) = (min.min(area), max.max(area), sum + area);
            if worst(next_min, next_max, next_sum, side) > worst(min, max, sum, side) {
                break;
            }
            (min, max, sum) = (next_min, next_max, next_sum);
            j += 1;
        }
        let last = j == live.len();
        if w >= h {
            let column = if last { w } else { (sum / h).min(w) };
            let mut top = y;
            for (k, &(index, area)) in live[i..j].iter().enumerate() {
                let height = if k == j - i - 1 { y + h - top } else { area / column };
                out[index] = Rect::new(x, top, column, height);
                top += height;
            }
            x += column;
            w -= column;
        } else {
            let row = if last { h } else { (sum / w).min(h) };
            let mut left = x;
            for (k, &(index, area)) in live[i..j].iter().enumerate() {
                let width = if k == j - i - 1 { x + w - left } else { area / row };
                out[index] = Rect::new(left, y, width, row);
                left += width;
            }
            y += row;
            h -= row;
        }
        i = j;
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TreemapOptions {
    /// Niveles que se dibujan por debajo de la raíz (mínimo 1).
    pub max_depth: usize,
    /// Tope de celdas devueltas, entre todos los niveles.
    pub max_cells: usize,
    /// Lado mínimo aproximado de una celda; lo que saldría más pequeño se agrupa en «otros».
    pub min_side: f64,
    /// Margen entre una carpeta y las celdas de su contenido.
    pub padding: f64,
}

impl Default for TreemapOptions {
    fn default() -> Self {
        Self { max_depth: 3, max_cells: 2_000, min_side: 4.0, padding: 1.0 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CellKind {
    Dir,
    File,
    /// Varios elementos pequeños juntos.
    Other { count: u64 },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Cell {
    pub rect: Rect,
    /// 1 para los hijos directos de la raíz.
    pub depth: usize,
    /// Nombres desde la raíz (sin incluirla) hasta el elemento. En una celda «otros», los de
    /// la carpeta que los contiene.
    pub path: Vec<OsString>,
    /// Tamaño aparente.
    pub size: u64,
    pub kind: CellKind,
    /// `false` si la celda es una carpeta cuyo contenido también se devuelve, dibujado encima.
    pub leaf: bool,
}

struct Pending<'a> {
    node: &'a SizeNode,
    rect: Rect,
    depth: usize,
    path: Vec<OsString>,
    cell: Option<usize>,
}

/// Rectángulos para dibujar `root` dentro de `bounds`, por niveles: primero todos los hijos
/// directos, luego el contenido de las carpetas que caben, hasta `max_depth` niveles y
/// `max_cells` celdas. En cada carpeta, lo que no llega al tamaño mínimo o no cabe en el
/// tope se suma en una celda «otros», de modo que las celdas de un nivel siempre cubren
/// entera la de su carpeta (menos el margen).
pub fn treemap(root: &SizeNode, bounds: Rect, options: &TreemapOptions) -> Vec<Cell> {
    let max_cells = options.max_cells.min(MAX_CELLS);
    let max_depth = options.max_depth.clamp(1, MAX_DEPTH);
    let min_area = options.min_side.max(0.0).powi(2);
    let mut cells: Vec<Cell> = Vec::new();
    let mut queue = VecDeque::from([Pending { node: root, rect: bounds, depth: 0, path: Vec::new(), cell: None }]);
    while let Some(Pending { node, rect, depth, path, cell }) = queue.pop_front() {
        let room = max_cells - cells.len();
        if room == 0 {
            break;
        }
        let mut items: Vec<&SizeNode> = node.children.iter().filter(|c| c.sizes.apparent > 0).collect();
        items.sort_by(|a, b| b.sizes.apparent.cmp(&a.sizes.apparent).then_with(|| a.name.cmp(&b.name)));
        let listed: u64 = items.iter().map(|c| c.sizes.apparent).sum();
        let total = listed.saturating_add(node.other.apparent);
        if total == 0 || rect.area() <= 0.0 {
            continue;
        }
        let per_byte = rect.area() / total as f64;
        let big_enough = items.iter().take_while(|c| c.sizes.apparent as f64 * per_byte >= min_area).count();
        let mut shown = big_enough.min(room);
        let mut other_size = node.other.apparent + items[shown..].iter().map(|c| c.sizes.apparent).sum::<u64>();
        if other_size > 0 && shown == room {
            shown -= 1;
            other_size += items[shown].sizes.apparent;
        }
        if shown == 0 && cell.is_some() {
            continue;
        }
        let other_count = node.other_count + (node.children.len() - shown) as u64;
        let mut weights: Vec<u64> = items[..shown].iter().map(|c| c.sizes.apparent).collect();
        if other_size > 0 {
            weights.push(other_size);
        }
        let rects = squarify(&weights, rect);
        if let Some(index) = cell {
            cells[index].leaf = false;
        }
        for (item, item_rect) in items[..shown].iter().zip(&rects) {
            let mut item_path = path.clone();
            item_path.push(item.name.clone());
            let kind = if item.is_dir { CellKind::Dir } else { CellKind::File };
            cells.push(Cell { rect: *item_rect, depth: depth + 1, path: item_path.clone(), size: item.sizes.apparent, kind, leaf: true });
            let inner = item_rect.inset(options.padding.max(0.0));
            if item.is_dir && depth + 1 < max_depth && !item.children.is_empty() && inner.area() >= min_area {
                queue.push_back(Pending { node: item, rect: inner, depth: depth + 1, path: item_path, cell: Some(cells.len() - 1) });
            }
        }
        if other_size > 0 {
            cells.push(Cell { rect: rects[shown], depth: depth + 1, path, size: other_size, kind: CellKind::Other { count: other_count }, leaf: true });
        }
    }
    cells
}
