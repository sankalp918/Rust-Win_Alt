//! Toolbar icons painted with shapes, because the default egui fonts have
//! no arrow or refresh glyphs.

use eframe::egui::{Color32, Pos2, Response, Sense, Shape, Stroke, Ui, Vec2};

/// Which icon to paint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    /// Left-pointing triangle.
    Back,
    /// Right-pointing triangle.
    Forward,
    /// Up-pointing triangle.
    Up,
    /// Circular arrow.
    Refresh,
}

/// A square button with a painted icon; `enabled` greys it out.
pub fn icon_button(ui: &mut Ui, icon: Icon, enabled: bool, tooltip: &str) -> Response {
    let size = Vec2::splat(24.0);
    let (rect, response) = ui.allocate_exact_size(
        size,
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let visuals = if enabled {
        ui.style().interact(&response)
    } else {
        &ui.style().visuals.widgets.noninteractive
    };
    if enabled && (response.hovered() || response.has_focus()) {
        ui.painter()
            .rect_filled(rect, visuals.corner_radius, visuals.weak_bg_fill);
    }
    let color = if enabled {
        visuals.fg_stroke.color
    } else {
        ui.visuals().weak_text_color().linear_multiply(0.6)
    };
    paint_icon(ui, rect.center(), icon, color);
    if enabled {
        response.on_hover_text(tooltip)
    } else {
        response
    }
}

fn paint_icon(ui: &Ui, c: Pos2, icon: Icon, color: Color32) {
    let p = ui.painter();
    let s = 5.0;
    match icon {
        Icon::Back => p.add(Shape::convex_polygon(
            vec![
                Pos2::new(c.x - s, c.y),
                Pos2::new(c.x + s * 0.8, c.y - s),
                Pos2::new(c.x + s * 0.8, c.y + s),
            ],
            color,
            Stroke::NONE,
        )),
        Icon::Forward => p.add(Shape::convex_polygon(
            vec![
                Pos2::new(c.x + s, c.y),
                Pos2::new(c.x - s * 0.8, c.y - s),
                Pos2::new(c.x - s * 0.8, c.y + s),
            ],
            color,
            Stroke::NONE,
        )),
        Icon::Up => p.add(Shape::convex_polygon(
            vec![
                Pos2::new(c.x, c.y - s),
                Pos2::new(c.x + s, c.y + s * 0.8),
                Pos2::new(c.x - s, c.y + s * 0.8),
            ],
            color,
            Stroke::NONE,
        )),
        Icon::Refresh => {
            // Three quarters of a circle plus an arrow head.
            let r = s;
            let stroke = Stroke::new(1.8, color);
            let pts: Vec<Pos2> = (0..=24)
                .map(|i| {
                    let t = -0.25 + 1.5 * (i as f32 / 24.0);
                    let a = t * std::f32::consts::TAU;
                    Pos2::new(c.x + r * a.cos(), c.y + r * a.sin())
                })
                .collect();
            p.add(Shape::line(pts, stroke));
            let a = 1.25 * std::f32::consts::TAU;
            let tip = Pos2::new(c.x + r * a.cos(), c.y + r * a.sin());
            p.add(Shape::convex_polygon(
                vec![
                    Pos2::new(tip.x - 4.0, tip.y - 1.0),
                    Pos2::new(tip.x + 2.5, tip.y - 3.5),
                    Pos2::new(tip.x + 2.0, tip.y + 3.5),
                ],
                color,
                Stroke::NONE,
            ))
        }
    };
}
