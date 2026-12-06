//! Look and feel: follows the system light/dark setting, with a true-black
//! dark theme, rounded widgets, roomier spacing and one accent colour.

use eframe::egui::{self, Color32, CornerRadius, FontId, Margin, Stroke, TextStyle, Theme, ThemePreference, Vec2};
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

/// The logo's sunset orange, and text readable on top of it.
pub const ACCENT: Color32 = Color32::from_rgb(252, 140, 56);
const ON_ACCENT: Color32 = Color32::BLACK;
pub const GOOD: Color32 = Color32::from_rgb(52, 199, 89);
pub const BAD: Color32 = Color32::from_rgb(235, 72, 72);
pub const WARN: Color32 = Color32::from_rgb(255, 214, 64);

/// 0 = unknown (let the windowing system decide), 1 = dark, 2 = light.
static SYSTEM: AtomicU8 = AtomicU8::new(0);
static APPLIED: AtomicU8 = AtomicU8::new(255);

/// Install the styles for both themes and start watching the system setting.
pub fn install(ctx: &egui::Context) {
    ctx.set_style_of(Theme::Dark, style(true));
    ctx.set_style_of(Theme::Light, style(false));
    ctx.set_theme(ThemePreference::System);
    SYSTEM.store(read_system(), Ordering::Relaxed);
    std::thread::Builder::new()
        .name("theme-watch".into())
        .spawn(|| loop {
            std::thread::sleep(Duration::from_secs(3));
            SYSTEM.store(read_system(), Ordering::Relaxed);
        })
        .ok();
}

/// Call every frame: switches theme when the system setting changes.
pub fn follow_system(ctx: &egui::Context) {
    let s = SYSTEM.load(Ordering::Relaxed);
    if APPLIED.swap(s, Ordering::Relaxed) != s {
        ctx.set_theme(match s {
            1 => ThemePreference::Dark,
            2 => ThemePreference::Light,
            _ => ThemePreference::System,
        });
    }
}

/// The desktop's preference. GNOME-family desktops (incl. Zorin, Ubuntu) via
/// gsettings; KDE via kdeglobals; elsewhere winit/the OS decides.
fn read_system() -> u8 {
    #[cfg(target_os = "linux")]
    {
        let gs = |key: &str| {
            std::process::Command::new("gsettings")
                .args(["get", "org.gnome.desktop.interface", key])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).to_lowercase())
        };
        if let Some(v) = gs("color-scheme") {
            if v.contains("dark") {
                return 1;
            }
            if v.contains("light") {
                return 2;
            }
            // 'default': fall back to the GTK theme name
            if let Some(t) = gs("gtk-theme") {
                return if t.contains("dark") { 1 } else { 2 };
            }
        }
        if let Some(home) = std::env::var_os("HOME") {
            let kde = std::path::Path::new(&home).join(".config/kdeglobals");
            if let Ok(s) = std::fs::read_to_string(kde) {
                if let Some(l) = s.lines().find(|l| l.starts_with("LookAndFeelPackage=") || l.starts_with("ColorScheme=")) {
                    return if l.to_lowercase().contains("dark") { 1 } else { 2 };
                }
            }
        }
    }
    0
}

fn style(dark: bool) -> egui::Style {
    let mut s = egui::Style::default();
    let v = &mut s.visuals;
    *v = if dark { egui::Visuals::dark() } else { egui::Visuals::light() };

    // (background, surface, raised, hover, border, text)
    let (bg, surface, raised, hover, border, text) = if dark {
        (
            Color32::BLACK,
            Color32::from_gray(12),
            Color32::from_gray(22),
            Color32::from_gray(34),
            Color32::from_gray(38),
            Color32::from_gray(232),
        )
    } else {
        (
            Color32::from_rgb(246, 247, 249),
            Color32::WHITE,
            Color32::from_rgb(238, 240, 243),
            Color32::from_rgb(226, 230, 236),
            Color32::from_rgb(218, 222, 228),
            Color32::from_gray(24),
        )
    };
    let r = CornerRadius::same(8);
    v.panel_fill = bg;
    v.window_fill = surface;
    v.faint_bg_color = surface;
    v.extreme_bg_color = if dark { Color32::from_gray(8) } else { Color32::WHITE };
    v.text_edit_bg_color = Some(if dark { Color32::from_gray(16) } else { Color32::WHITE });
    v.window_stroke = Stroke::new(1.0, border);
    v.window_corner_radius = CornerRadius::same(12);
    v.menu_corner_radius = CornerRadius::same(10);
    v.override_text_color = None;
    v.hyperlink_color = ACCENT;
    v.selection.bg_fill = ACCENT.linear_multiply(if dark { 0.3 } else { 0.35 });
    v.selection.stroke = Stroke::new(1.0, if dark { ACCENT } else { Color32::BLACK });
    v.warn_fg_color = WARN;
    v.error_fg_color = BAD;

    let w = &mut v.widgets;
    w.noninteractive.bg_fill = surface;
    w.noninteractive.weak_bg_fill = surface;
    w.noninteractive.bg_stroke = Stroke::new(1.0, border);
    w.noninteractive.fg_stroke = Stroke::new(1.0, text);
    w.noninteractive.corner_radius = r;
    for (wv, fill) in [(&mut w.inactive, raised), (&mut w.hovered, hover), (&mut w.active, hover), (&mut w.open, raised)] {
        wv.bg_fill = fill;
        wv.weak_bg_fill = fill;
        wv.corner_radius = r;
        wv.expansion = 0.0;
        wv.fg_stroke = Stroke::new(1.0, text);
        wv.bg_stroke = Stroke::NONE;
    }
    w.hovered.bg_stroke = Stroke::new(1.0, ACCENT.linear_multiply(0.6));
    w.active.bg_stroke = Stroke::new(1.0, ACCENT);
    w.inactive.bg_stroke = Stroke::new(1.0, if dark { Color32::from_gray(30) } else { border });

    let sp = &mut s.spacing;
    sp.item_spacing = Vec2::new(8.0, 7.0);
    sp.button_padding = Vec2::new(12.0, 6.0);
    sp.interact_size = Vec2::new(40.0, 28.0);
    sp.window_margin = Margin::same(14);
    sp.menu_margin = Margin::same(8);
    sp.indent = 18.0;

    use egui::FontFamily::{Monospace, Proportional};
    s.text_styles = [
        (TextStyle::Heading, FontId::new(22.0, Proportional)),
        (TextStyle::Body, FontId::new(14.5, Proportional)),
        (TextStyle::Button, FontId::new(14.5, Proportional)),
        (TextStyle::Small, FontId::new(11.5, Proportional)),
        (TextStyle::Monospace, FontId::new(13.0, Monospace)),
    ]
    .into();
    s
}

/// Card container: rounded surface with a hairline border.
pub fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let v = ui.visuals();
    egui::Frame::new()
        .fill(v.faint_bg_color)
        .stroke(v.widgets.noninteractive.bg_stroke)
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(14, 10))
        .show(ui, add)
        .inner
}

/// Filled accent ("primary") button.
pub fn primary(text: &str) -> egui::Button<'static> {
    egui::Button::new(egui::RichText::new(text.to_string()).color(ON_ACCENT).strong()).fill(ACCENT)
}

/// Filled button in a given colour (start = green, stop = red ...).
pub fn filled(text: &str, color: Color32) -> egui::Button<'static> {
    egui::Button::new(egui::RichText::new(text.to_string()).color(Color32::WHITE).strong()).fill(color)
}

/// Pill-style tab: accent fill when selected, flat otherwise.
pub fn tab(ui: &mut egui::Ui, selected: bool, text: &str) -> egui::Response {
    let rt = egui::RichText::new(text).size(15.0);
    let b = if selected {
        egui::Button::new(rt.color(ON_ACCENT).strong()).fill(ACCENT)
    } else {
        let dim = ui.visuals().widgets.noninteractive.fg_stroke.color.gamma_multiply(0.7);
        egui::Button::new(rt.color(dim)).fill(Color32::TRANSPARENT).stroke(Stroke::NONE)
    };
    let r = ui.add(b.corner_radius(CornerRadius::same(255)).min_size(Vec2::new(0.0, 32.0)));
    r.on_hover_cursor(egui::CursorIcon::PointingHand)
}
