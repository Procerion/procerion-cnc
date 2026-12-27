//! The colours of Procerion Logic Studio (`procerion-ui`), and what only the CNC tools need of
//! their own: the colour of a hovered move and the tools' picture.
use eframe::egui::{pos2, Color32, Painter, Rect, Stroke};
pub use procerion_ui::{
    accent, border, editor, error, muted, on_accent, panel, success, text, toolbar, warning,
};

/// What the pointer is on, and the axis words of the G-code.
pub fn info() -> Color32 {
    if procerion_ui::light() {
        Color32::from_rgb(0, 87, 160)
    } else {
        Color32::from_rgb(110, 185, 248)
    }
}

/// The colour of X, Y and Z in every drawing.
pub fn axis(index: usize) -> Color32 {
    let light = procerion_ui::light();
    match (index, light) {
        (0, false) => Color32::from_rgb(235, 127, 101),
        (1, false) => Color32::from_rgb(117, 201, 151),
        (_, false) => Color32::from_rgb(106, 174, 240),
        (0, true) => Color32::from_rgb(178, 62, 34),
        (1, true) => Color32::from_rgb(28, 120, 66),
        (_, true) => Color32::from_rgb(0, 87, 160),
    }
}

/// A spindle over its path: the picture of the CNC tools.
pub fn mill(painter: &Painter, rect: Rect) {
    let at = |x: f32, y: f32| pos2(rect.left() + rect.width() * x, rect.top() + rect.height() * y);
    let stroke = Stroke::new((rect.width() / 13.).max(1.3), accent());
    let line = |points: &[(f32, f32)]| {
        for pair in points.windows(2) {
            painter.line_segment([at(pair[0].0, pair[0].1), at(pair[1].0, pair[1].1)], stroke);
        }
    };
    line(&[(0.3, 0.04), (0.3, 0.36), (0.7, 0.36), (0.7, 0.04), (0.3, 0.04)]);
    line(&[(0.42, 0.36), (0.42, 0.56), (0.5, 0.68), (0.58, 0.56), (0.58, 0.36)]);
    line(&[(0.04, 0.68), (0.04, 0.94), (0.96, 0.94), (0.96, 0.68)]);
}
