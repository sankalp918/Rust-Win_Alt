//! Geometry for history charts, kept free of any GUI types so it is testable.
//!
//! Charts are drawn like the Windows Task Manager: the newest sample sits
//! at the right edge and the series grows leftwards until it fills the width.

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

/// Map a right-aligned series to screen points.
///
/// `capacity` is how many samples would fill the width; `max` is the value
/// drawn at the top edge. Values are clamped into the rectangle. If more than
/// `capacity` values are given only the newest `capacity` are used.
pub fn polyline(
    values: impl Iterator<Item = f32>,
    capacity: usize,
    max: f32,
    rect: Rect,
) -> Vec<(f32, f32)> {
    let mut vals: Vec<f32> = values.collect();
    let capacity = capacity.max(1);
    if vals.len() > capacity {
        vals.drain(..vals.len() - capacity);
    }
    let n = vals.len();
    if n == 0 {
        return Vec::new();
    }
    let step = if capacity > 1 {
        rect.w / (capacity - 1) as f32
    } else {
        0.0
    };
    let max = if max > 0.0 && max.is_finite() {
        max
    } else {
        1.0
    };
    let right = rect.x + rect.w;
    vals.iter()
        .enumerate()
        .map(|(i, &v)| {
            let x = right - (n - 1 - i) as f32 * step;
            let frac = (v / max).clamp(0.0, 1.0);
            let frac = if frac.is_finite() { frac } else { 0.0 };
            let y = rect.y + rect.h * (1.0 - frac);
            (x, y)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const RECT: Rect = Rect {
        x: 10.0,
        y: 20.0,
        w: 100.0,
        h: 50.0,
    };

    #[test]
    fn empty_series_yields_no_points() {
        assert!(polyline(std::iter::empty(), 10, 100.0, RECT).is_empty());
    }

    #[test]
    fn newest_sample_is_at_the_right_edge_and_series_is_right_aligned() {
        // 3 of a possible 10 samples: they occupy the rightmost 3/10 of the width.
        let pts = polyline([0.0, 50.0, 100.0].into_iter(), 10, 100.0, RECT);
        assert_eq!(pts.len(), 3);
        let last = pts[2];
        assert!(
            (last.0 - (RECT.x + RECT.w)).abs() < 1e-4,
            "newest at right edge"
        );
        assert!(
            (last.1 - RECT.y).abs() < 1e-4,
            "100% is the top of the rect"
        );
        let first = pts[0];
        let step = RECT.w / 9.0; // capacity-1 intervals across the width
        assert!((first.0 - (RECT.x + RECT.w - 2.0 * step)).abs() < 1e-3);
        assert!(
            (first.1 - (RECT.y + RECT.h)).abs() < 1e-4,
            "0% is the bottom"
        );
        assert!((pts[1].1 - (RECT.y + RECT.h / 2.0)).abs() < 1e-4);
    }

    #[test]
    fn full_series_spans_the_whole_width() {
        let pts = polyline((0..10).map(|i| i as f32), 10, 100.0, RECT);
        assert!((pts[0].0 - RECT.x).abs() < 1e-4);
        assert!((pts[9].0 - (RECT.x + RECT.w)).abs() < 1e-4);
    }

    #[test]
    fn values_are_clamped_into_the_rect() {
        let pts = polyline([-50.0, 250.0].into_iter(), 2, 100.0, RECT);
        assert!((pts[0].1 - (RECT.y + RECT.h)).abs() < 1e-4);
        assert!((pts[1].1 - RECT.y).abs() < 1e-4);
    }

    #[test]
    fn degenerate_inputs_do_not_divide_by_zero() {
        let pts = polyline([42.0].into_iter(), 1, 100.0, RECT);
        assert_eq!(pts.len(), 1);
        assert!(pts[0].0.is_finite() && pts[0].1.is_finite());
        let pts = polyline([1.0, 2.0].into_iter(), 2, 0.0, RECT);
        assert!(pts.iter().all(|p| p.1.is_finite()));
        let pts = polyline([1.0].into_iter(), 0, 100.0, RECT);
        assert_eq!(pts.len(), 1);
    }

    #[test]
    fn more_values_than_capacity_keeps_only_the_newest() {
        let pts = polyline((0..20).map(|i| i as f32), 10, 100.0, RECT);
        assert_eq!(pts.len(), 10);
        // Newest value (19) maps to the right edge.
        assert!((pts[9].0 - (RECT.x + RECT.w)).abs() < 1e-4);
        assert!((pts[9].1 - (RECT.y + RECT.h * (1.0 - 0.19))).abs() < 1e-3);
    }
}
