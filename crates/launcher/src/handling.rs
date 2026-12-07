//! The handling editor, in the Vehicles tab.

use crate::theme;
use eframe::egui::{self, Align, Align2, Color32, CursorIcon, FontId, Layout, Rect, RichText, Sense, Stroke, Vec2};
use gamedata::handling::{self as h, Handling};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};

struct Slider {
    col: usize,
    name: &'static str,
    unit: &'static str,
    range: (f32, f32),
    step: f32,
    help: &'static str,
}

const fn s(col: usize, name: &'static str, unit: &'static str, lo: f32, hi: f32, step: f32, help: &'static str) -> Slider {
    Slider { col, name, unit, range: (lo, hi), step, help }
}

const ENGINE: [Slider; 4] = [
    s(h::TOP_SPEED, "Top speed", "km/h", 40.0, 400.0, 1.0, "The most the engine can do"),
    s(h::ACCEL, "Acceleration", "", 2.0, 80.0, 0.5, "How hard it pulls"),
    s(h::INERTIA, "Throttle lag", "", 1.0, 80.0, 0.5, "Lower: power comes in faster"),
    s(h::GEARS, "Gears", "", 1.0, 5.0, 1.0, ""),
];
const GRIP: [Slider; 3] = [
    s(h::GRIP, "Grip", "", 0.2, 2.0, 0.01, "How well the tyres hold the road"),
    s(h::GRIP_SLIDE, "Grip when sliding", "", 0.3, 1.2, 0.01, "Lower: harder to catch once it slides"),
    s(h::GRIP_BIAS, "Grip balance", "", 0.3, 0.7, 0.005, "Higher: front tyres grip more, so the back slides out"),
];
const CONTROL: [Slider; 3] = [
    s(h::STEERING, "Steering angle", "°", 10.0, 60.0, 0.5, "How far the wheels turn"),
    s(h::BRAKES, "Brake power", "", 0.5, 30.0, 0.1, ""),
    s(h::BRAKE_BIAS, "Brake balance", "", 0.0, 1.0, 0.01, "Higher: more at the front"),
];
const SUSPENSION: [Slider; 5] = [
    s(h::SUSP_DOWN, "Ride height", "", -0.5, 0.1, 0.01, "Further left: sits higher"),
    s(h::SPRING, "Stiffness", "", 0.3, 4.0, 0.05, "Lower: softer and bouncier"),
    s(h::DAMPING, "Damping", "", 0.01, 0.6, 0.01, "Higher: settles faster"),
    s(h::ANTI_DIVE, "Anti-dive", "", 0.0, 1.0, 0.01, "Keeps the nose up when braking"),
    s(h::SUSP_BIAS, "Balance", "", 0.2, 0.8, 0.01, "Higher: front takes more of the load"),
];
const BODY: [Slider; 4] = [
    s(h::MASS, "Weight", "kg", 100.0, 12_000.0, 10.0, "Cars already on the road keep theirs"),
    s(h::DRAG, "Air drag", "", 0.0, 8.0, 0.05, "Lower: keeps its speed"),
    s(h::CENTRE_Z, "Height of weight", "m", -1.0, 0.6, 0.01, "Lower: less likely to roll over"),
    s(h::DAMAGE, "Crash damage", "x", 0.0, 2.0, 0.01, "Lower: tougher"),
];
const FINE: [Slider; 4] = [
    s(h::TURN_MASS, "Turning weight", "", 200.0, 40_000.0, 50.0, "Higher: slower to spin or tumble"),
    s(h::CENTRE_Y, "Weight forward/back", "m", -1.0, 1.0, 0.01, "Higher: towards the front"),
    s(h::SUSP_UP, "Wheel travel up", "", 0.02, 0.8, 0.01, ""),
    s(h::BUMP_DAMPING, "Damping on bumps", "", 0.0, 50.0, 0.5, ""),
];

const PRESETS: [(&str, &str); 6] = [
    ("Standard", "As the game has it"),
    ("Fast", "More power, speed and brakes"),
    ("Drift", "Rear-wheel drive, loose back end, lots of steering"),
    ("Grip", "Sticks to the road"),
    ("Off-road", "Four-wheel drive and soft, tall suspension"),
    ("Low", "Slammed and stiff"),
];

fn preset(i: usize, std: &Handling) -> Handling {
    let mut x = std.clone();
    let mul = |x: &mut Handling, col: usize, by: f32| x.set(col, std.get(col) * by);
    match i {
        1 => {
            mul(&mut x, h::TOP_SPEED, 1.3);
            mul(&mut x, h::ACCEL, 1.45);
            mul(&mut x, h::BRAKES, 1.3);
            mul(&mut x, h::GRIP, 1.1);
            mul(&mut x, h::DRAG, 0.8);
        }
        2 => {
            mul(&mut x, h::ACCEL, 1.35);
            mul(&mut x, h::GRIP, 0.92);
            x.set(h::GRIP_SLIDE, 0.72);
            x.set(h::GRIP_BIAS, std.get(h::GRIP_BIAS) + 0.04);
            x.set(h::STEERING, 48.0);
            x.set(h::CENTRE_Z, std.get(h::CENTRE_Z).min(-0.2));
            x.set_drive("R");
        }
        3 => {
            mul(&mut x, h::GRIP, 1.35);
            mul(&mut x, h::BRAKES, 1.4);
            x.set(h::GRIP_SLIDE, std.get(h::GRIP_SLIDE).max(0.95));
            x.set(h::CENTRE_Z, std.get(h::CENTRE_Z) - 0.12);
            x.set(h::ANTI_DIVE, 0.5);
        }
        4 => {
            mul(&mut x, h::GRIP, 1.2);
            x.set(h::SUSP_DOWN, std.get(h::SUSP_DOWN) - 0.12);
            x.set(h::SPRING, (std.get(h::SPRING) * 0.85).max(0.5));
            x.set(h::CENTRE_Z, std.get(h::CENTRE_Z) - 0.2);
            x.set_drive("4");
            x.set_flag(h::OFFROAD, true);
        }
        5 => {
            x.set(h::SUSP_DOWN, (std.get(h::SUSP_DOWN) + 0.1).min(std.get(h::SUSP_UP) - 0.05));
            mul(&mut x, h::SPRING, 1.5);
            mul(&mut x, h::DAMPING, 1.3);
            x.set(h::CENTRE_Z, std.get(h::CENTRE_Z) - 0.1);
        }
        _ => {}
    }
    x
}

#[derive(Default)]
pub struct Editor {
    root: PathBuf,
    stock: BTreeMap<String, Handling>,
    /// as it is on disk
    saved: Option<Handling>,
    edit: Option<Handling>,
    fine: bool,
    paste: Option<String>,
    picking: Option<Receiver<Option<PathBuf>>>,
}

/// What the player did, for the tab to act on.
pub enum Did {
    Nothing,
    Saved,
    Removed,
    /// a handling file, or lines of one
    Imported(Result<Vec<String>, String>),
}

impl Editor {
    /// Show this vehicle's. `now`: everything that's in use.
    pub fn show(&mut self, root: &Path, id: &str, all: impl FnOnce(&BTreeMap<String, Handling>) -> BTreeMap<String, Handling>) {
        let id = id.to_ascii_uppercase();
        if self.root != root {
            *self = Editor { root: root.to_path_buf(), stock: h::stock(root), ..Default::default() };
        }
        if self.edit.as_ref().is_some_and(|e| e.id == id) {
            return;
        }
        let used = all(&self.stock).remove(&id);
        self.saved = used.or_else(|| self.stock.get(&id).cloned());
        self.edit = self.saved.clone();
        self.paste = None;
    }

    /// Look again at what's saved.
    pub fn reload(&mut self) {
        self.edit = None;
    }

    pub fn import(&self, file: &Path) -> Result<Vec<String>, String> {
        h::import_file(&self.root, &self.stock, file, self.edit.as_ref().map(|e| e.id.as_str()))
    }

    fn unsaved(&self) -> bool {
        self.edit.as_ref().zip(self.saved.as_ref()).is_some_and(|(e, s)| !e.same(s))
    }

    /// Save and reset buttons, always in view.
    pub fn ui_save(&mut self, ui: &mut egui::Ui) -> Did {
        let Some((e, std)) = self.edit.clone().and_then(|e| Some((self.stock.get(&e.id)?.clone(), e))).map(|(s, e)| (e, s)) else { return Did::Nothing };
        let mut did = Did::Nothing;
        ui.horizontal(|ui| {
            if ui.add_enabled(self.unsaved(), theme::primary("Save handling")).clicked() {
                let done = h::save(&self.root, &e);
                did = done.map_or_else(|e| Did::Imported(Err(e.to_string())), |_| Did::Saved);
            }
            if self.unsaved() {
                if ui.button("Undo").on_hover_text("Back to what's saved").clicked() {
                    self.edit = self.saved.clone();
                }
            } else if !e.same(&std) && ui.button("Reset").on_hover_text("Delete your handling for this vehicle").clicked() {
                let done = h::remove(&self.root, &e.id);
                did = done.map_or_else(|e| Did::Imported(Err(e.to_string())), |_| Did::Removed);
            }
        });
        did
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, shared_with: &[String]) -> Did {
        let mut did = Did::Nothing;
        let Some(std) = self.edit.as_ref().and_then(|e| self.stock.get(&e.id)).cloned() else {
            ui.weak("This one's handling can't be changed.");
            return did;
        };
        let Some(e) = &mut self.edit else { return did };
        if !shared_with.is_empty() {
            ui.weak(format!("Also changes: {}", shared_with.join(", ")));
        }

        // ---- at a glance
        theme::card(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 9.0;
            meter(ui, "Speed", e.get(h::TOP_SPEED) / 320.0, std.get(h::TOP_SPEED) / 320.0);
            let pull = |x: &Handling| x.get(h::ACCEL) / 45.0;
            meter(ui, "Acceleration", pull(e), pull(&std));
            meter(ui, "Braking", e.get(h::BRAKES) / 18.0, std.get(h::BRAKES) / 18.0);
            meter(ui, "Grip", e.get(h::GRIP) / 1.3, std.get(h::GRIP) / 1.3);
        });
        ui.add_space(4.0);

        // ---- quick setups
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::splat(6.0);
            for (i, (name, help)) in PRESETS.iter().enumerate() {
                let p = preset(i, &std);
                if chip(ui, e.same(&p), name).on_hover_text(*help).clicked() {
                    *e = p;
                }
            }
        });
        ui.add_space(4.0);

        group(ui, "Engine", |ui| {
            sliders(ui, &ENGINE, e, &std);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Drive").weak());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    for (d, name) in [("4", "All"), ("R", "Rear"), ("F", "Front")] {
                        if chip(ui, e.drive() == d, name).clicked() {
                            e.set_drive(d);
                        }
                    }
                });
            });
        });
        group(ui, "Grip", |ui| sliders(ui, &GRIP, e, &std));
        group(ui, "Steering and brakes", |ui| sliders(ui, &CONTROL, e, &std));
        group(ui, "Suspension", |ui| sliders(ui, &SUSPENSION, e, &std));
        // the wheels can't hang above where they're pushed up to
        if e.get(h::SUSP_UP) < e.get(h::SUSP_DOWN) + 0.05 && e.get(h::SUSP_UP) != std.get(h::SUSP_UP) {
            e.set(h::SUSP_UP, e.get(h::SUSP_DOWN) + 0.05);
        }
        group(ui, "Body", |ui| sliders(ui, &BODY, e, &std));
        if chip(ui, self.fine, if self.fine { "Less" } else { "More settings" }).clicked() {
            self.fine = !self.fine;
        }
        if self.fine {
            group(ui, "More", |ui| {
                sliders(ui, &FINE, e, &std);
                let mut off = e.flags() & h::OFFROAD != 0;
                if ui.checkbox(&mut off, "Good off-road").changed() {
                    e.set_flag(h::OFFROAD, off);
                }
            });
        }

        // ---- other people's
        group(ui, "Use a handling file", |ui| {
            ui.weak("Choose a handling.cfg or .txt, drop one on this window, or paste the line that came with a mod.");
            ui.horizontal_wrapped(|ui| {
                if ui.add(theme::primary("Upload file")).clicked() && self.picking.is_none() {
                    self.picking = pick_file(ui.ctx());
                    if self.picking.is_none() {
                        did = Did::Imported(Err("no file chooser here: drop the file on this window".into()));
                    }
                }
                if ui.button("Paste").clicked() {
                    self.paste = if self.paste.is_some() { None } else { Some(String::new()) };
                }
                if ui.button("📂").on_hover_text("Open the folder your handling is saved in").clicked() {
                    let dir = self.root.join(h::DIR);
                    let _ = std::fs::create_dir_all(&dir);
                    let _ = std::process::Command::new(if cfg!(windows) { "explorer" } else { "xdg-open" }).arg(&dir).spawn();
                }
            });
            if let Some(t) = &mut self.paste {
                ui.add(egui::TextEdit::multiline(t).hint_text("INFERNUS 1400.0 2725.3 1.5 …").desired_rows(3).desired_width(f32::INFINITY).font(egui::TextStyle::Monospace));
                if ui.add_enabled(!t.trim().is_empty(), theme::primary("Use this")).clicked() {
                    did = Did::Imported(h::import(&self.root, &self.stock, t, Some(&e.id)));
                }
            }
        });
        if let Some(r) = &self.picking {
            match r.try_recv() {
                Ok(Some(f)) => {
                    self.picking = None;
                    did = Did::Imported(self.import(&f));
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => ui.ctx().request_repaint_after(std::time::Duration::from_millis(200)),
                _ => self.picking = None,
            }
        }
        if matches!(did, Did::Imported(Ok(_))) {
            self.paste = None;
        }
        did
    }
}

/// The system's file chooser, off to one side. None: there isn't one.
fn pick_file(ctx: &egui::Context) -> Option<Receiver<Option<PathBuf>>> {
    use std::process::{Command, Stdio};
    let mut tries = [Command::new("zenity"), Command::new("kdialog")];
    tries[0].args(["--file-selection", "--title=Choose a handling file", "--file-filter=Handling | *.cfg *.CFG *.txt *.TXT", "--file-filter=All files | *"]);
    tries[1].args(["--getopenfilename", ".", "*.cfg *.CFG *.txt *.TXT"]);
    let child = tries.iter_mut().find_map(|c| c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok())?;
    let (tx, rx) = channel();
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let out = child.wait_with_output().ok().filter(|o| o.status.success());
        let path = out.map(|o| String::from_utf8_lossy(&o.stdout).trim_end_matches('\n').to_string()).filter(|p| !p.is_empty());
        let _ = tx.send(path.map(PathBuf::from));
        ctx.request_repaint();
    });
    Some(rx)
}

fn group(ui: &mut egui::Ui, name: &str, add: impl FnOnce(&mut egui::Ui)) {
    ui.add_space(4.0);
    theme::card(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.label(RichText::new(name).strong());
        add(ui);
    });
}

/// A pill to press.
pub fn chip(ui: &mut egui::Ui, on: bool, text: &str) -> egui::Response {
    let rt = RichText::new(text).size(13.0);
    let b = if on { egui::Button::new(rt.color(Color32::BLACK)).fill(theme::ACCENT) } else { egui::Button::new(rt) };
    ui.add(b.corner_radius(255).min_size(Vec2::new(0.0, 26.0))).on_hover_cursor(CursorIcon::PointingHand)
}

/// A bar, with a tick where the standard one is.
fn meter(ui: &mut egui::Ui, name: &str, value: f32, std: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 16.0), Sense::hover());
    let text = ui.visuals().text_color();
    ui.painter().text(rect.left_center(), Align2::LEFT_CENTER, name, FontId::proportional(13.0), text.gamma_multiply(0.75));
    let bar = Rect::from_min_max(egui::pos2(rect.left() + 96.0, rect.center().y - 3.0), egui::pos2(rect.right(), rect.center().y + 3.0));
    let to = |v: f32| bar.left() + bar.width() * v.clamp(0.0, 1.0);
    let shown = ui.ctx().animate_value_with_time(ui.scope_id().with(("meter", name)), value, 0.2);
    ui.painter().rect_filled(bar, 3.0, ui.visuals().widgets.hovered.bg_fill);
    ui.painter().rect_filled(Rect::from_min_max(bar.min, egui::pos2(to(shown), bar.bottom())), 3.0, theme::ACCENT);
    if (value - std).abs() > 0.003 {
        ui.painter().vline(to(std), bar.y_range().expand(3.0), Stroke::new(2.0, text));
    }
}

fn sliders(ui: &mut egui::Ui, list: &[Slider], e: &mut Handling, std: &Handling) {
    for s in list {
        slider(ui, s, e, std);
    }
}

fn slider(ui: &mut egui::Ui, s: &Slider, e: &mut Handling, std: &Handling) {
    let (was, usual) = (e.get(s.col), std.get(s.col));
    let mut v = was;
    let changed = (v - usual).abs() > 0.00005;
    // trucks and boats go past what suits a car
    let (lo, hi) = (s.range.0.min(usual).min(was), s.range.1.max(usual).max(was));
    let digits = if s.step >= 1.0 { 0 } else if s.step >= 0.05 { 1 + (s.step < 0.1) as usize } else { 2 + (s.step < 0.01) as usize };
    ui.horizontal(|ui| {
        let name = RichText::new(s.name).color(if changed { theme::ACCENT } else { ui.visuals().text_color().gamma_multiply(0.75) });
        let label = ui.label(name);
        if !s.help.is_empty() {
            label.on_hover_text(s.help);
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let suffix = match s.unit {
                "" => String::new(),
                "°" | "x" => s.unit.to_string(),
                u => format!(" {u}"),
            };
            ui.add(egui::DragValue::new(&mut v).range(lo..=hi).speed(s.step).max_decimals(digits.max(2)).min_decimals(digits).suffix(suffix));
            if changed && ui.add(egui::Button::new("↺").frame(false).small()).on_hover_text("Standard").clicked() {
                v = usual;
            }
        });
    });
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 18.0), Sense::click_and_drag());
    let rail = Rect::from_center_size(rect.center(), Vec2::new(rect.width() - 14.0, 4.0));
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    if let Some(p) = resp.interact_pointer_pos().filter(|_| resp.dragged() || resp.clicked()) {
        let t = ((p.x - rail.left()) / rail.width()).clamp(0.0, 1.0);
        v = ((lo + (hi - lo) * t) / s.step).round() * s.step;
        // easy to land on the standard value
        if (v - usual).abs() < (hi - lo) * 0.012 {
            v = usual;
        }
        v = v.clamp(lo, hi);
    }
    let x = |v: f32| rail.left() + rail.width() * ((v - lo) / (hi - lo).max(0.0001)).clamp(0.0, 1.0);
    let p = ui.painter();
    p.rect_filled(rail, 2.0, ui.visuals().widgets.hovered.bg_fill);
    p.rect_filled(Rect::from_min_max(rail.min, egui::pos2(x(v), rail.bottom())), 2.0, theme::ACCENT);
    p.vline(x(usual), rail.y_range().expand(3.0), Stroke::new(1.5, ui.visuals().text_color().gamma_multiply(0.5)));
    let r = if resp.hovered() || resp.dragged() { 8.0 } else { 7.0 };
    p.circle(egui::pos2(x(v), rail.center().y), r, Color32::WHITE, Stroke::new(2.0, theme::ACCENT));
    if v != was {
        e.set(s.col, v);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_suit_every_vehicle() {
        let Some(root) = gamedata::GameInstall::guess() else { return };
        for std in h::stock(Path::new(&root)).values() {
            assert!(preset(0, std).same(std));
            for i in 1..PRESETS.len() {
                let p = preset(i, std);
                assert!(p.get(h::SUSP_UP) > p.get(h::SUSP_DOWN) || std.get(h::SUSP_UP) <= std.get(h::SUSP_DOWN) + 0.05, "{} {i}", std.id);
            }
        }
    }
}
