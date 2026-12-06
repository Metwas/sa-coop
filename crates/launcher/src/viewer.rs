//! The 3D character preview on the Character tab: drag to turn, scroll to
//! zoom. Drawn in software by `gamedata::model`, shown as an ordinary image.

use eframe::egui::{self, Color32, CornerRadius, Sense, TextureHandle, TextureOptions, Vec2};
use gamedata::model::{Character, View, Wardrobe};
use gamedata::{GameInstall, PedModel};
use protocol::{Appearance, CJ_SKIN};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const FRONT: View = View { yaw: 0.0, pitch: 0.05, zoom: 1.0 };
const FRAME: Duration = Duration::from_millis(33);
/// Largest picture drawn, in pixels (it's stretched beyond that).
const MAX_PIXELS: f32 = 600_000.0;

pub struct Viewer {
    /// game folder the wardrobe was opened from, and the result
    wardrobe: Option<(String, Result<Wardrobe, String>)>,
    shown: Option<Appearance>,
    character: Option<Character>,
    texture: Option<TextureHandle>,
    view: View,
    /// turns slowly until first touched
    spinning: bool,
    started: Instant,
    last: Instant,
    /// when the picture was drawn, and its size
    drawn: Option<(Instant, [usize; 2])>,
}

impl Viewer {
    pub fn new() -> Self {
        let now = Instant::now();
        Viewer { wardrobe: None, shown: None, character: None, texture: None, view: FRONT, spinning: true, started: now, last: now, drawn: None }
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
        self.drawn = None;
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
        let size = (ui.available_size() - Vec2::new(0.0, 26.0)).max(Vec2::splat(60.0));
        let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
        let backdrop = if ui.visuals().dark_mode { Color32::from_gray(30) } else { Color32::from_gray(222) };
        ui.painter().rect_filled(rect, CornerRadius::same(12), backdrop);

        let dt = self.last.elapsed().as_secs_f32().min(0.1);
        self.last = Instant::now();
        if resp.dragged() {
            let d = resp.drag_delta();
            self.view.yaw += d.x * 0.012;
            self.view.pitch = (self.view.pitch + d.y * 0.006).clamp(-0.5, 1.2);
            self.spinning = false;
        } else if self.spinning {
            self.view.yaw += dt * 0.5;
        }
        if resp.hovered() {
            let scroll = ui.input(|i| i.smooth_scroll_delta().y);
            self.view.zoom = (self.view.zoom * (scroll * 0.004).exp()).clamp(0.8, 5.0);
        }
        if resp.double_clicked() {
            self.view = FRONT;
            self.spinning = false;
        }
        let resp = resp.on_hover_cursor(egui::CursorIcon::Grab);

        let Some(c) = &self.character else {
            let why = match &self.wardrobe {
                Some((_, Err(e))) => format!("Can't read the game's models:\n{e}"),
                _ => "No preview for this character".to_string(),
            };
            ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, why, egui::FontId::proportional(14.0), ui.visuals().weak_text_color());
            return;
        };
        let px = rect.size() * ui.ctx().pixels_per_point();
        let px = px * (MAX_PIXELS / (px.x * px.y)).sqrt().min(1.0);
        let (w, h) = (px.x.max(16.0) as usize, px.y.max(16.0) as usize);
        // at a steady rate, however often the window itself repaints (mouse movement)
        let fresh = self.drawn.is_some_and(|(at, size)| size == [w, h] && at.elapsed() < FRAME.mul_f32(0.8));
        if !fresh {
            self.drawn = Some((Instant::now(), [w, h]));
            let picture = c.render(w, h, self.view, self.started.elapsed().as_secs_f32());
            let image = egui::ColorImage::from_rgba_premultiplied([w, h], &picture);
            match &mut self.texture {
                Some(t) => t.set(image, TextureOptions::LINEAR),
                None => self.texture = Some(ui.ctx().load_texture("character", image, TextureOptions::LINEAR)),
            }
        }
        if let Some(t) = &self.texture {
            let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
            ui.painter().image(t.id(), rect, uv, Color32::WHITE);
        }
        ui.vertical_centered(|ui| ui.weak("Drag to turn · scroll to zoom · double-click to reset"));
        // no need to animate behind the game
        if resp.dragged() || ui.input(|i| i.focused) {
            ui.ctx().request_repaint_after(FRAME);
        }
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
