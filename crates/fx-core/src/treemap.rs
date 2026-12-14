//! Squarified treemap layout (Bruls, Huizing and van Wijk) over a size tree.

use std::path::PathBuf;

/// Axis-aligned rectangle in screen units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    /// Left edge.
    pub x: f32,
    /// Top edge.
    pub y: f32,
    /// Width.
    pub w: f32,
    /// Height.
    pub h: f32,
}

impl Rect {
    /// Build a rect.
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    /// Width times height.
    pub fn area(&self) -> f32 {
        self.w * self.h
    }

    /// Shrink by `pad` on every side, never below zero size.
    pub fn shrink(&self, pad: f32) -> Rect {
        let w = (self.w - 2.0 * pad).max(0.0);
        let h = (self.h - 2.0 * pad).max(0.0);
        Rect::new(
            self.x + (self.w - w) / 2.0,
            self.y + (self.h - h) / 2.0,
            w,
            h,
        )
    }

    /// Is the point inside?
    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && py >= self.y && px < self.x + self.w && py < self.y + self.h
    }
}

/// A folder or file with its total size, as the scanner reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SizeNode {
    /// Display name.
    pub name: String,
    /// Full path.
    pub path: PathBuf,
    /// Total bytes beneath (or of) this node.
    pub bytes: u64,
    /// Files beneath (or 1 for a file).
    pub files: u64,
    /// Directory (children may be folded or empty) or file.
    pub is_dir: bool,
    /// Children, largest first once laid out.
    pub children: Vec<SizeNode>,
}

/// One rectangle to paint.
#[derive(Clone, Debug, PartialEq)]
pub struct Tile {
    /// Display name.
    pub name: String,
    /// Full path.
    pub path: PathBuf,
    /// Bytes.
    pub bytes: u64,
    /// Fraction of the root's bytes.
    pub share: f32,
    /// Where to paint it.
    pub rect: Rect,
    /// 1 for the root's children.
    pub depth: u32,
    /// Directory or file.
    pub is_dir: bool,
}

/// Padding inside a directory tile before its children are laid out.
pub const PAD: f32 = 2.0;
/// Height reserved for a directory tile's caption.
pub const CAPTION: f32 = 14.0;

/// Lay out `sizes` (any order) inside `rect`, returning one rect per size in
/// the same order. Rows are chosen so aspect ratios stay close to 1.
pub fn squarify(sizes: &[f32], rect: Rect) -> Vec<Rect> {
    let n = sizes.len();
    let mut out = vec![Rect::new(rect.x, rect.y, 0.0, 0.0); n];
    if n == 0 {
        return out;
    }
    let total: f32 = sizes.iter().map(|s| s.max(0.0)).sum();
    if total <= 0.0 || rect.area() <= 0.0 {
        return out;
    }
    // Work on indices sorted by size, largest first; sizes scaled to areas.
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| {
        sizes[b]
            .partial_cmp(&sizes[a])
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let scale = rect.area() / total;
    let areas: Vec<f32> = order.iter().map(|&i| sizes[i].max(0.0) * scale).collect();

    let mut free = rect;
    let mut start = 0;
    while start < areas.len() {
        // Grow the row while the worst aspect ratio improves.
        let side = free.w.min(free.h);
        let mut end = start + 1;
        let mut row_sum = areas[start];
        let mut worst = worst_ratio(&areas[start..end], row_sum, side);
        while end < areas.len() {
            let next_sum = row_sum + areas[end];
            let next_worst = worst_ratio(&areas[start..end + 1], next_sum, side);
            if next_worst > worst && areas[end] > 0.0 {
                break;
            }
            row_sum = next_sum;
            worst = next_worst;
            end += 1;
        }
        // Lay the row along the shorter side of the free rect.
        let horizontal_strip = free.w >= free.h; // row stacks vertically along the left
        let thickness = if side > 0.0 { row_sum / side } else { 0.0 };
        let mut offset = 0.0;
        for k in start..end {
            let a = areas[k];
            let len = if row_sum > 0.0 {
                side * a / row_sum
            } else {
                0.0
            };
            let r = if horizontal_strip {
                Rect::new(free.x, free.y + offset, thickness, len)
            } else {
                Rect::new(free.x + offset, free.y, len, thickness)
            };
            out[order[k]] = r;
            offset += len;
        }
        if horizontal_strip {
            free = Rect::new(
                free.x + thickness,
                free.y,
                (free.w - thickness).max(0.0),
                free.h,
            );
        } else {
            free = Rect::new(
                free.x,
                free.y + thickness,
                free.w,
                (free.h - thickness).max(0.0),
            );
        }
        start = end;
    }
    out
}

fn worst_ratio(row: &[f32], sum: f32, side: f32) -> f32 {
    if sum <= 0.0 || side <= 0.0 {
        return f32::INFINITY;
    }
    let (mut max, mut min) = (0.0f32, f32::INFINITY);
    for &a in row {
        max = max.max(a);
        min = min.min(a);
    }
    if min <= 0.0 {
        return f32::INFINITY;
    }
    let s2 = side * side;
    (s2 * max / (sum * sum)).max(sum * sum / (s2 * min))
}

/// Tiles for `root`'s descendants inside `rect`, largest first at each level,
/// nesting directories up to `max_depth` and dropping anything smaller than
/// `min_area` square units. The root itself is not a tile.
pub fn layout(root: &SizeNode, rect: Rect, max_depth: u32, min_area: f32) -> Vec<Tile> {
    let mut tiles = Vec::new();
    let total = root.bytes.max(1) as f32;
    place_children(root, rect, 1, max_depth, min_area, total, &mut tiles);
    tiles
}

fn place_children(
    node: &SizeNode,
    rect: Rect,
    depth: u32,
    max_depth: u32,
    min_area: f32,
    total: f32,
    out: &mut Vec<Tile>,
) {
    if depth > max_depth || rect.area() < min_area || node.children.is_empty() {
        return;
    }
    let mut kids: Vec<&SizeNode> = node.children.iter().filter(|c| c.bytes > 0).collect();
    kids.sort_by_key(|k| std::cmp::Reverse(k.bytes));
    let sizes: Vec<f32> = kids.iter().map(|c| c.bytes as f32).collect();
    let rects = squarify(&sizes, rect);
    for (child, r) in kids.iter().zip(rects) {
        if r.area() < min_area {
            continue;
        }
        out.push(Tile {
            name: child.name.clone(),
            path: child.path.clone(),
            bytes: child.bytes,
            share: child.bytes as f32 / total,
            rect: r,
            depth,
            is_dir: child.is_dir,
        });
        if child.is_dir {
            let inner = Rect::new(
                r.x + PAD,
                r.y + PAD + CAPTION,
                (r.w - 2.0 * PAD).max(0.0),
                (r.h - 2.0 * PAD - CAPTION).max(0.0),
            );
            place_children(child, inner, depth + 1, max_depth, min_area, total, out);
        }
    }
}
