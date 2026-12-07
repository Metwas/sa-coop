//! The Mods tab: any other mods for the game.

use crate::theme;
use eframe::egui::{self, Align, CursorIcon, Layout, RichText, Sense, Vec2};
use gamedata::mods::{self, Mod};
use gamedata::{shared, GameInstall};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};

#[derive(Default)]
pub struct ModsTab {
    /// for the game in this folder
    dir: Option<PathBuf>,
    list: Vec<Mod>,
    message: Option<Result<String, String>>,
    /// asked to delete this one
    removing: Option<String>,
    picking: Option<Receiver<Vec<PathBuf>>>,
}

impl ModsTab {
    /// Look again when the tab's opened.
    pub fn opened(&mut self) {
        self.dir = None;
        self.removing = None;
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, game: &GameInstall) {
        if self.dir.as_ref() != Some(&game.root) {
            self.dir = Some(game.root.clone());
            self.list = mods::scan(&game.root);
        }
        let mut files: Vec<PathBuf> = ui.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| p.exists()).collect());
        if let Some(r) = &self.picking {
            match r.try_recv() {
                Ok(f) => {
                    files.extend(f);
                    self.picking = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => ui.ctx().request_repaint_after(std::time::Duration::from_millis(200)),
                Err(_) => self.picking = None,
            }
        }
        if !files.is_empty() {
            match mods::add(&game.root, &files) {
                Ok(names) => {
                    self.list = mods::scan(&game.root);
                    self.apply(game, format!("Added {}. Restart the game to see it.", names.join(", ")));
                }
                Err(e) => self.message = Some(Err(e)),
            }
        }

        ui.horizontal(|ui| {
            ui.heading("Mods");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("🔄").on_hover_text("Look for changes").clicked() {
                    self.list = mods::scan(&game.root);
                    self.apply(game, "Up to date. Restart the game to see changes.".into());
                }
                if ui.button("📂 Open folder").clicked() {
                    let dir = game.root.join(mods::DIR);
                    let _ = std::fs::create_dir_all(&dir);
                    let _ = std::process::Command::new(if cfg!(windows) { "explorer" } else { "xdg-open" }).arg(&dir).spawn();
                }
                if ui.add(theme::primary("Add a mod")).clicked() && self.picking.is_none() {
                    self.picking = pick(ui.ctx());
                    if self.picking.is_none() {
                        self.message = Some(Err("No file chooser here: drop the mod on this window".into()));
                    }
                }
            });
        });
        ui.weak("Drop a mod here: a .zip, .7z, .rar, folder or files. Weapons, people, textures, the HUD, animations, sounds, game data... Nothing of the game's own is changed.");
        match &self.message {
            Some(Ok(t)) => drop(ui.colored_label(theme::GOOD, t)),
            Some(Err(t)) => drop(ui.colored_label(theme::BAD, t)),
            None => {}
        }
        ui.add_space(6.0);
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| self.ui_list(ui, game));
    }

    fn ui_list(&mut self, ui: &mut egui::Ui, game: &GameInstall) {
        if self.list.is_empty() {
            theme::card(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.add_space(40.0);
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new("No mods yet").size(18.0).strong());
                    ui.weak("Vehicles and skins have their own places: the Vehicles and Character tabs.");
                });
                ui.add_space(40.0);
            });
            return;
        }
        let clashes = mods::clashes(&self.list);
        let (mut changed, mut up, mut gone) = (false, None, None);
        for (i, m) in self.list.iter_mut().enumerate() {
            theme::card(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal(|ui| {
                    changed |= switch(ui, &mut m.enabled).changed();
                    ui.add_space(4.0);
                    let name = RichText::new(&m.name).size(16.0).strong();
                    ui.add(egui::Label::new(if m.enabled { name } else { name.weak() }).truncate());
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if self.removing.as_ref() == Some(&m.name) {
                            if ui.button("Keep").clicked() {
                                self.removing = None;
                            }
                            if ui.add(theme::filled("Delete", theme::BAD)).clicked() {
                                gone = Some(i);
                            }
                        } else {
                            if ui.button("✕").on_hover_text("Delete this mod").clicked() {
                                self.removing = Some(m.name.clone());
                            }
                            if ui.add_enabled(i > 0, egui::Button::new("⬆")).on_hover_text("Goes ahead of the ones below it").clicked() {
                                up = Some(i);
                            }
                        }
                    });
                });
                ui.weak(contents(m));
                if clashes[i] > 0 {
                    ui.colored_label(theme::WARN, format!("{} of its files are covered by a mod above", clashes[i]));
                }
                if !m.plugins.is_empty() {
                    changed |= ui.checkbox(&mut m.run_plugins, "Run its plugin (.asi)").on_hover_text("A plugin is a program: only run ones you trust. Some crash the game together with co-op.").changed();
                }
                if m.cleo > 0 {
                    ui.colored_label(theme::WARN, "Its CLEO scripts won't run");
                }
            });
            ui.add_space(2.0);
        }
        if let Some(i) = up {
            self.list.swap(i, i - 1);
            changed = true;
        }
        if changed {
            self.apply(game, "Saved. Restart the game to see changes.".into());
        }
        if let Some(i) = gone {
            self.removing = None;
            let m = self.list.remove(i);
            match mods::remove(&game.root, &m) {
                Ok(()) => self.apply(game, format!("Deleted {}", m.name)),
                Err(e) => {
                    self.message = Some(Err(format!("Couldn't delete {}: {e}", m.name)));
                    self.list = mods::scan(&game.root);
                }
            }
        }
    }

    fn apply(&mut self, game: &GameInstall, done: String) {
        let list = game.vehicles().unwrap_or_default();
        let saved = mods::save(&game.root, &self.list).and_then(|_| shared::rebuild(&game.root, &list));
        self.message = Some(saved.map(|_| done).map_err(|e| format!("Couldn't save: {e}")));
    }
}

fn contents(m: &Mod) -> String {
    let n = |n: usize, one: &str, many: &str| (n > 0).then(|| format!("{n} {}", if n == 1 { one } else { many }));
    let kinds = [
        n(m.packed.len(), "model or texture", "models and textures"),
        n(m.loose.len(), "game file", "game files"),
        n(m.handling.len(), "handling file", "handling files"),
        n(m.plugins.len(), "plugin", "plugins"),
        n(m.unknown, "file the game has no use for", "files the game has no use for"),
    ];
    let text: Vec<String> = kinds.into_iter().flatten().collect();
    if text.is_empty() { "Nothing in it the game can use".into() } else { text.join("  ·  ") }
}

fn switch(ui: &mut egui::Ui, on: &mut bool) -> egui::Response {
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(38.0, 22.0), Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let t = ui.ctx().animate_bool(resp.id, *on);
    let fill = if *on { theme::GOOD } else { ui.visuals().widgets.hovered.bg_fill };
    ui.painter().rect_filled(rect, 11.0, fill);
    let x = egui::lerp(rect.left() + 11.0..=rect.right() - 11.0, t);
    ui.painter().circle_filled(egui::pos2(x, rect.center().y), 8.0, egui::Color32::WHITE);
    resp.on_hover_cursor(CursorIcon::PointingHand)
}

/// The system's file chooser. None: there isn't one.
fn pick(ctx: &egui::Context) -> Option<Receiver<Vec<PathBuf>>> {
    use std::process::{Command, Stdio};
    let mut tries = [Command::new("zenity"), Command::new("kdialog")];
    tries[0].args(["--file-selection", "--multiple", "--separator=\n", "--title=Choose a mod"]);
    tries[1].args(["--getopenfilename", "--multiple", "--separate-output", "."]);
    let child = tries.iter_mut().find_map(|c| c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok())?;
    let (tx, rx) = channel();
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let out = child.wait_with_output().ok().filter(|o| o.status.success());
        let text = out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
        let _ = tx.send(text.lines().map(PathBuf::from).filter(|p| p.exists()).collect());
        ctx.request_repaint();
    });
    Some(rx)
}
