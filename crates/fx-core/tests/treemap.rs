//! Treemap layout: areas follow sizes, tiles never overlap, shapes stay squarish.

use fx_core::treemap::{layout, squarify, Rect, SizeNode, Tile};

fn node(name: &str, bytes: u64, children: Vec<SizeNode>) -> SizeNode {
    SizeNode {
        name: name.to_string(),
        path: std::path::PathBuf::from(format!("/{name}")),
        bytes,
        files: 1,
        is_dir: !children.is_empty(),
        children,
    }
}

fn area(r: &Rect) -> f32 {
    r.w * r.h
}

fn overlap(a: &Rect, b: &Rect) -> bool {
    a.x < b.x + b.w - 0.01
        && b.x < a.x + a.w - 0.01
        && a.y < b.y + b.h - 0.01
        && b.y < a.y + a.h - 0.01
}

#[test]
fn squarify_divides_the_rect_in_proportion_without_overlap() {
    let sizes = [6.0, 6.0, 4.0, 3.0, 2.0, 2.0, 1.0];
    let rect = Rect::new(0.0, 0.0, 600.0, 400.0);
    let rects = squarify(&sizes, rect);
    assert_eq!(rects.len(), sizes.len());
    let total: f32 = sizes.iter().sum();
    for (s, r) in sizes.iter().zip(&rects) {
        let expected = area(&rect) * s / total;
        assert!(
            (area(r) - expected).abs() < 1.0,
            "size {s}: {r:?} area {}",
            area(r)
        );
        assert!(r.x >= -0.01 && r.y >= -0.01 && r.x + r.w <= 600.01 && r.y + r.h <= 400.01);
    }
    for i in 0..rects.len() {
        for j in i + 1..rects.len() {
            assert!(
                !overlap(&rects[i], &rects[j]),
                "{:?} overlaps {:?}",
                rects[i],
                rects[j]
            );
        }
    }
    // The classic example from the squarified-treemap paper: no tile is a sliver.
    let worst = rects
        .iter()
        .map(|r| (r.w / r.h).max(r.h / r.w))
        .fold(0.0, f32::max);
    assert!(worst < 3.0, "worst aspect ratio {worst}");
}

#[test]
fn squarify_handles_edge_cases() {
    assert!(squarify(&[], Rect::new(0.0, 0.0, 10.0, 10.0)).is_empty());
    let one = squarify(&[5.0], Rect::new(1.0, 2.0, 10.0, 20.0));
    assert_eq!(one, vec![Rect::new(1.0, 2.0, 10.0, 20.0)]);
    let zeros = squarify(&[0.0, 0.0], Rect::new(0.0, 0.0, 10.0, 10.0));
    assert_eq!(zeros.len(), 2, "zero sizes still get (empty) rects");
    assert!(zeros.iter().all(|r| area(r) == 0.0));
    let degenerate = squarify(&[1.0, 1.0], Rect::new(0.0, 0.0, 0.0, 10.0));
    assert_eq!(degenerate.len(), 2);
}

#[test]
fn layout_nests_directories_and_skips_tiles_too_small_to_see() {
    let tree = node(
        "root",
        1000,
        vec![
            node(
                "big",
                700,
                vec![node("a.bin", 500, vec![]), node("b.bin", 200, vec![])],
            ),
            node("medium", 290, vec![node("c.bin", 290, vec![])]),
            node("tiny", 10, vec![node("d.bin", 10, vec![])]),
        ],
    );
    let rect = Rect::new(0.0, 0.0, 800.0, 500.0);
    let tiles: Vec<Tile> = layout(&tree, rect, 3, 400.0);
    let names: Vec<&str> = tiles.iter().map(|t| t.name.as_str()).collect();
    assert!(names.contains(&"big") && names.contains(&"a.bin") && names.contains(&"medium"));
    assert!(
        names.contains(&"tiny"),
        "10/1000 of 400 000 px² is 4 000 px², visible"
    );
    let big = tiles.iter().find(|t| t.name == "big").unwrap();
    let a = tiles.iter().find(|t| t.name == "a.bin").unwrap();
    assert_eq!(big.depth, 1);
    assert_eq!(a.depth, 2);
    assert!(
        a.rect.x >= big.rect.x
            && a.rect.y >= big.rect.y
            && a.rect.x + a.rect.w <= big.rect.x + big.rect.w + 0.01
            && a.rect.y + a.rect.h <= big.rect.y + big.rect.h + 0.01,
        "children lie inside their parent"
    );
    let leaves: Vec<&Tile> = tiles.iter().filter(|t| !t.is_dir).collect();
    for i in 0..leaves.len() {
        for j in i + 1..leaves.len() {
            assert!(!overlap(&leaves[i].rect, &leaves[j].rect));
        }
    }
    // A small canvas hides the tiny folder's contents, never the folder itself at depth 1.
    let coarse = layout(&tree, Rect::new(0.0, 0.0, 80.0, 50.0), 3, 400.0);
    assert!(coarse.iter().any(|t| t.name == "big"));
    assert!(!coarse.iter().any(|t| t.name == "d.bin"));
    // Depth limit.
    let shallow = layout(&tree, rect, 1, 1.0);
    assert!(shallow.iter().all(|t| t.depth <= 1));
}

#[test]
fn layout_orders_largest_first_and_reports_shares() {
    let tree = node(
        "root",
        100,
        vec![
            node("x", 50, vec![]),
            node("y", 30, vec![]),
            node("z", 20, vec![]),
        ],
    );
    let tiles = layout(&tree, Rect::new(0.0, 0.0, 100.0, 100.0), 2, 1.0);
    let order: Vec<&str> = tiles.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(order, vec!["x", "y", "z"]);
    assert!((tiles[0].share - 0.5).abs() < 1e-6);
    assert!((area(&tiles[0].rect) - 5000.0).abs() < 1.0);
}
