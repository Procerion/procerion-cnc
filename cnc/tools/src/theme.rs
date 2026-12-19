//! The colours of Logic Studio's light and dark themes, so the CNC tool looks like Studio.
//! The tool follows the window's light or dark mode ([`follow`] each frame).
use eframe::egui::{self, Color32};
use std::sync::atomic::{AtomicBool, Ordering};

static LIGHT: AtomicBool = AtomicBool::new(false);

/// Takes light or dark from the window's style; call once per frame.
pub fn follow(ctx: &egui::Context) {
    LIGHT.store(!ctx.style().visuals.dark_mode, Ordering::Relaxed);
}
fn light() -> bool {
    LIGHT.load(Ordering::Relaxed)
}
pub fn toolbar() -> Color32 { if light() { Color32::from_rgb(237, 240, 243) } else { Color32::from_rgb(26, 32, 40) } }
pub fn panel() -> Color32 { if light() { Color32::from_rgb(245, 247, 249) } else { Color32::from_rgb(23, 29, 36) } }
pub fn editor() -> Color32 { if light() { Color32::WHITE } else { Color32::from_rgb(14, 19, 25) } }
pub fn accent() -> Color32 { if light() { Color32::from_rgb(196, 0, 24) } else { Color32::from_rgb(255, 165, 36) } }
pub fn muted() -> Color32 { if light() { Color32::from_rgb(85, 99, 112) } else { Color32::from_rgb(161, 176, 191) } }
pub fn text() -> Color32 { if light() { Color32::from_rgb(28, 36, 45) } else { Color32::from_rgb(225, 233, 242) } }
pub fn border() -> Color32 { if light() { Color32::from_rgb(176, 188, 199) } else { Color32::from_rgb(61, 78, 96) } }
pub fn warning() -> Color32 { if light() { Color32::from_rgb(136, 82, 0) } else { Color32::from_rgb(255, 165, 36) } }
pub fn error() -> Color32 { if light() { Color32::from_rgb(177, 25, 40) } else { Color32::LIGHT_RED } }
pub fn info() -> Color32 { if light() { Color32::from_rgb(0, 87, 160) } else { Color32::from_rgb(110, 185, 248) } }
pub fn success() -> Color32 { if light() { Color32::from_rgb(28, 112, 48) } else { Color32::LIGHT_GREEN } }
pub fn on_accent() -> Color32 { if light() { Color32::WHITE } else { editor() } }
