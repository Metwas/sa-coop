//! The 3D previews: drag to turn, scroll to zoom. Drawn on the GPU (`gpu.rs`)
//! at the screen's own rate.

use crate::gpu::{Gpu, Stage};
use eframe::egui::{self, emath::GuiRounding, Color32, CornerRadius, Sense, Vec2};
use gamedata::model::{Character, Picture, View, Wardrobe};
use gamedata::{GameInstall, PedModel};
use protocol::{Appearance, CJ_SKIN};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// A model you can turn and look at.
pub struct Turntable {
    home: View,
    view: View,
    /// moves by itself, so keep drawing
    animated: bool,
    /// turns slowly until first touched
    spinning: bool,
    /// seconds into the animation
    time: f64,
    stage: Stage,
    /// the model changed since the stage got it
    stale: bool,
    /// what the picture shows
    drawn: Option<([u32; 2], View, f64)>,
}

impl Turntable {
    pub fn new(gpu: Arc<Gpu>, home: View, animated: bool) -> Self {
        Turntable { home, view: home, animated, spinning: true, time: 0.0, stage: Stage::new(gpu), stale: true, drawn: None }
    }

    /// The model changed.
    pub fn redraw(&mut self) {
        self.stale = true;
    }

    /// Fills the rest of `ui`; says `missing` if there's no model.
    pub fn ui(&mut self, ui: &mut egui::Ui, model: Option<&dyn Picture>, missing: &str) {
        let size = (ui.available_size() - Vec2::new(0.0, 26.0)).max(Vec2::splat(60.0));
        let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
        let backdrop = if ui.visuals().dark_mode { Color32::from_gray(30) } else { Color32::from_gray(222) };
        ui.painter().rect_filled(rect, CornerRadius::same(12), backdrop);

        // no need to animate behind the game
        let focused = ui.input(|i| i.focused);
        // the time between two pictures on screen, not between two calls of this
        let dt = ui.input(|i| i.stable_dt).min(0.1);
        if resp.dragged() {
            let d = resp.drag_delta();
            self.view.yaw += d.x * 0.012;
            self.view.pitch = (self.view.pitch + d.y * 0.006).clamp(-0.5, 1.2);
            self.spinning = false;
        } else if self.spinning && focused {
            self.view.yaw = (self.view.yaw + dt * 0.5) % std::f32::consts::TAU;
        }
        if self.animated && focused {
            self.time += dt as f64;
        }
        if resp.hovered() {
            let scroll = ui.input(|i| i.smooth_scroll_delta().y);
            self.view.zoom = (self.view.zoom * (scroll * 0.004).exp()).clamp(0.8, 5.0);
        }
        if resp.double_clicked() {
            self.view = self.home;
            self.spinning = false;
        }
        resp.on_hover_cursor(egui::CursorIcon::Grab);

        let Some(model) = model else {
            ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, missing, egui::FontId::proportional(14.0), ui.visuals().weak_text_color());
            return;
        };
        if std::mem::take(&mut self.stale) {
            self.stage.load(model);
            self.drawn = None;
        }
        // a pixel of the picture is a pixel of the screen
        let ppp = ui.ctx().pixels_per_point();
        let rect = rect.round_to_pixels(ppp);
        let px = (rect.size() * ppp).round();
        let now = ([px.x.max(16.0) as u32, px.y.max(16.0) as u32], self.view, self.time);
        // the window also repaints for other reasons: nothing moved, nothing to draw
        if self.drawn != Some(now) {
            self.drawn = Some(now);
            self.stage.draw(model, now.0, self.view, self.time as f32);
        }
        if let Some(t) = self.stage.picture() {
            let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
            ui.painter().image(t, rect, uv, Color32::WHITE);
        }
        ui.vertical_centered(|ui| ui.weak("Drag to turn · scroll to zoom · double-click to reset"));
        if focused && (self.animated || self.spinning) {
            ui.ctx().request_repaint(); // the next one, at the screen's pace
        }
    }
}

/// The Character tab's preview.
pub struct Viewer {
    /// game folder the wardrobe was opened from, and the result
    wardrobe: Option<(String, Result<Wardrobe, String>)>,
    shown: Option<Appearance>,
    character: Option<Character>,
    turntable: Turntable,
}

impl Viewer {
    pub fn new(gpu: Arc<Gpu>) -> Self {
        Viewer { wardrobe: None, shown: None, character: None, turntable: Turntable::new(gpu, View { yaw: 0.0, pitch: 0.05, zoom: 1.0 }, true) }
    }

    fn load(&mut self, game: &GameInstall, dir: &str, look: &Appearance, peds: &[PedModel]) {
        if self.wardrobe.as_ref().is_none_or(|(d, _)| d != dir) {
            self.wardrobe = Some((dir.to_string(), Wardrobe::open(game).map_err(|e| e.to_string())));
            self.shown = None;
        }
        if self.shown.as_ref() == Some(look) {
            return;
        }
        self.shown = Some(look.clone());
        self.character = None;
        self.turntable.redraw();
        let Some((_, Ok(w))) = &mut self.wardrobe else { return };
        self.character = if let Some(name) = &look.custom {
            custom_skin(w, &game.root, name)
        } else if look.skin == CJ_SKIN {
            let clothes: Vec<(u8, &str, &str)> = look.clothes.iter().map(|c| (c.body_part, c.texture.as_str(), c.model.as_str())).collect();
            w.cj(&clothes)
        } else {
            peds.iter().find(|p| p.id == look.skin).and_then(|p| w.ped(p))
        };
    }

    /// Fills the rest of `ui`.
    pub fn ui(&mut self, ui: &mut egui::Ui, game: &GameInstall, dir: &str, look: &Appearance, peds: &[PedModel]) {
        self.load(game, dir, look, peds);
        let missing = match &self.wardrobe {
            Some((_, Err(e))) => format!("Can't read the game's models:\n{e}"),
            _ => "No preview for this character".to_string(),
        };
        self.turntable.ui(ui, self.character.as_ref().map(|c| c as &dyn Picture), &missing);
    }
}

/// The player's own file if it's still in the skins folder, else the copy
/// installed into the game.
fn custom_skin(w: &mut Wardrobe, root: &Path, name: &str) -> Option<Character> {
    use gamedata::skins;
    let dir: PathBuf = root.join(skins::SKINS_DIR);
    let (dff, txd) = match skins::scan(&dir).into_iter().find(|s| s.name.eq_ignore_ascii_case(name)) {
        Some(s) => (std::fs::read(s.dff).ok()?, std::fs::read(s.txd).ok()?),
        None => {
            let mut img = gamedata::model::Img::open(&root.join(skins::SKINS_IMG)).ok()?;
            let id = skins::internal_name(name);
            (img.read(&format!("{id}.dff"))?, img.read(&format!("{id}.txd"))?)
        }
    };
    w.from_files(&dff, &txd, "man")
}
