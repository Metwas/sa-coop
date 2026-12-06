//! The Vehicles tab: every vehicle in 3D, paint, the garage, and custom
//! vehicle mods.

use crate::theme;
use crate::viewer::Turntable;
use eframe::egui::{self, Color32, RichText};
use gamedata::model::vehicle::{Showroom, Vehicle};
use gamedata::model::{Picture, View};
use gamedata::vehicle_mods::{self, VehicleMod};
use gamedata::{CarColours, GameInstall, VehicleModel};
use protocol::SavedVehicle;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

const KINDS: [(&str, &[&str]); 6] = [
    ("All", &[]),
    ("Cars", &["car", "mtruck", "quad"]),
    ("Bikes", &["bike", "bmx"]),
    ("Boats", &["boat"]),
    ("Aircraft", &["heli", "plane"]),
    ("Trains & trailers", &["train", "trailer"]),
];

/// What's in the viewer.
#[derive(Clone, PartialEq)]
enum Pick {
    Stock(u16),
    Mod(String),
}

/// A game folder's vehicles.
struct Loaded {
    dir: String,
    root: PathBuf,
    showroom: Result<Showroom, String>,
    list: Vec<VehicleModel>,
    titles: HashMap<u16, String>,
    colours: CarColours,
    mods: Vec<VehicleMod>,
    /// None: the file is there but unreadable, so leave it alone
    garage: Option<Vec<SavedVehicle>>,
}

pub struct VehiclesTab {
    loaded: Option<Loaded>,
    filter: String,
    kind: usize,
    pick: Pick,
    shown: Option<Pick>,
    vehicle: Option<Vehicle>,
    paint: [u8; 4],
    /// which of the two paints the palette sets
    painting: usize,
    message: Option<Result<String, String>>,
    turntable: Turntable,
}

impl Loaded {
    fn new(game: &GameInstall, dir: &str) -> Loaded {
        let mut list = game.vehicles().unwrap_or_default();
        let titles = game.vehicle_titles(&list);
        let title = |v: &VehicleModel| titles.get(&v.id).unwrap_or(&v.name).to_lowercase();
        list.sort_by_key(|v| (title(v), v.id));
        Loaded {
            dir: dir.to_string(),
            root: game.root.clone(),
            showroom: Showroom::open(game).map_err(|e| e.to_string()),
            mods: vehicle_mods::scan(&game.root, &list),
            garage: read_garage(&game.root),
            colours: game.car_colours().unwrap_or_default(),
            list,
            titles,
        }
    }

    fn by_id(&self, id: u16) -> Option<&VehicleModel> {
        self.list.iter().find(|v| v.id == id)
    }

    fn title(&self, v: &VehicleModel) -> String {
        self.titles.get(&v.id).cloned().unwrap_or_else(|| v.name.clone())
    }

    /// The mod that takes this vehicle's place, if one is on.
    fn replaced_by(&self, v: &VehicleModel) -> Option<&VehicleMod> {
        self.mods.iter().find(|m| m.usable() && m.replaces.as_ref().is_some_and(|r| r.eq_ignore_ascii_case(&v.name)))
    }

    /// The vehicle something in the viewer is (or stands in for).
    fn target(&self, pick: &Pick) -> Option<&VehicleModel> {
        match pick {
            Pick::Stock(id) => self.by_id(*id),
            Pick::Mod(n) => {
                let r = self.mods.iter().find(|m| m.name == *n)?.replaces.as_ref()?;
                self.list.iter().find(|v| v.name.eq_ignore_ascii_case(r))
            }
        }
    }

    fn model(&mut self, pick: &Pick) -> Option<Vehicle> {
        let target = self.target(pick).cloned();
        let room = self.showroom.as_mut().ok()?;
        match pick {
            Pick::Stock(_) => room.stock(&target?),
            Pick::Mod(n) => {
                let m = self.mods.iter().find(|m| m.name == *n)?;
                // not assigned yet: any vehicle will do for the wheel sizes
                let v = target.or_else(|| self.list.first().map(|v| VehicleModel { rear_wheel_ratio: 1.0, ..v.clone() }))?;
                let txd = std::fs::read(&m.txd).unwrap_or_default();
                room.from_files(&std::fs::read(&m.dff).ok()?, &txd, &v)
            }
        }
    }
}

fn garage_file(root: &Path) -> PathBuf {
    root.join("sa-coop/garage.json")
}

fn read_garage(root: &Path) -> Option<Vec<SavedVehicle>> {
    match std::fs::read(garage_file(root)) {
        Ok(b) => serde_json::from_slice(&b).ok(),
        Err(_) => Some(vec![]),
    }
}

/// Change the garage as it is on disk now (the game saves to it too).
fn edit_garage(root: &Path, change: impl FnOnce(&mut Vec<SavedVehicle>)) -> Result<Vec<SavedVehicle>, String> {
    let mut list = read_garage(root).ok_or("garage.json can't be read, so it was left alone")?;
    change(&mut list);
    let file = garage_file(root);
    let tmp = file.with_extension("json.tmp");
    let json = serde_json::to_vec_pretty(&list).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(root.join("sa-coop")).and_then(|_| std::fs::write(&tmp, json)).and_then(|_| std::fs::rename(&tmp, &file)).map_err(|e| e.to_string())?;
    Ok(list)
}

impl VehiclesTab {
    pub fn new() -> Self {
        VehiclesTab {
            loaded: None,
            filter: String::new(),
            kind: 0,
            pick: Pick::Stock(411), // Infernus
            shown: None,
            vehicle: None,
            paint: [0; 4],
            painting: 0,
            message: None,
            turntable: Turntable::new(View { yaw: 0.6, pitch: 0.2, zoom: 1.0 }, false),
        }
    }

    /// Re-read the mods and garage when the tab is opened.
    pub fn opened(&mut self) {
        if let Some(l) = &mut self.loaded {
            l.mods = vehicle_mods::scan(&l.root, &l.list);
            l.garage = read_garage(&l.root);
            self.shown = None;
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, game: &GameInstall, dir: &str) {
        if self.loaded.as_ref().is_none_or(|l| l.dir != dir) {
            self.loaded = Some(Loaded::new(game, dir));
            self.shown = None;
        }
        self.take_dropped(ui);
        self.show_pick();
        egui::Panel::left("vehicle_list").default_size(230.0).resizable(true).show(ui, |ui| self.ui_list(ui));
        egui::Panel::right("vehicle_options").default_size(300.0).min_size(260.0).resizable(true).show(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| self.ui_options(ui));
        });
        egui::CentralPanel::default().show(ui, |ui| {
            let missing = match self.loaded.as_ref().map(|l| &l.showroom) {
                Some(Err(e)) => format!("Can't read the game's models:\n{e}"),
                _ => "This model can't be shown".to_string(),
            };
            self.turntable.ui(ui, self.vehicle.as_ref().map(|v| v as &dyn Picture), &missing);
        });
    }

    /// Load what's picked, in the first colours it's sold in.
    fn show_pick(&mut self) {
        let Some(l) = &mut self.loaded else { return };
        if self.shown.as_ref() != Some(&self.pick) {
            // keep the paint when it's only being reloaded or swapped for its mod
            let changed = self.shown.as_ref().is_some_and(|s| l.target(s).map(|v| v.id) != l.target(&self.pick).map(|v| v.id)) || self.vehicle.is_none();
            self.vehicle = l.model(&self.pick);
            if changed {
                let first = l.target(&self.pick).and_then(|v| l.colours.stock(&v.name).first().copied());
                self.paint = first.unwrap_or([1, 1, 0, 0]);
            }
            self.shown = Some(self.pick.clone());
            self.repaint();
        }
    }

    fn repaint(&mut self) {
        if let (Some(v), Some(l)) = (&mut self.vehicle, &self.loaded) {
            v.colours = l.colours.rgb(self.paint);
        }
        self.turntable.redraw();
    }

    fn ui_list(&mut self, ui: &mut egui::Ui) {
        let Some(l) = &self.loaded else { return };
        ui.heading("Vehicles");
        ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text("search…"));
        egui::ComboBox::from_id_salt("vehicle_kind").selected_text(KINDS[self.kind].0).width(180.0).show_ui(ui, |ui| {
            for (i, (name, _)) in KINDS.iter().enumerate() {
                ui.selectable_value(&mut self.kind, i, *name);
            }
        });
        let f = self.filter.to_lowercase();
        let hit = |text: &str| f.is_empty() || text.to_lowercase().contains(&f);
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let mods: Vec<&VehicleMod> = l.mods.iter().filter(|m| hit(&m.name)).collect();
            if !mods.is_empty() {
                ui.label(RichText::new("Custom vehicles").strong());
                for m in mods {
                    let text = if m.usable() { RichText::new(format!("⭐ {}", m.name)) } else { RichText::new(format!("☆ {}", m.name)).weak() };
                    if ui.selectable_label(self.pick == Pick::Mod(m.name.clone()), text).clicked() {
                        self.pick = Pick::Mod(m.name.clone());
                    }
                }
                ui.separator();
            }
            let kinds = KINDS[self.kind].1;
            for v in l.list.iter().filter(|v| kinds.is_empty() || kinds.contains(&v.kind.to_lowercase().as_str())) {
                let title = l.title(v);
                if !hit(&title) && !hit(&v.name) && !v.id.to_string().contains(&f) {
                    continue;
                }
                let star = if l.replaced_by(v).is_some() { "  ⭐" } else { "" };
                if ui.selectable_label(self.pick == Pick::Stock(v.id), format!("{title}{star}")).on_hover_text(format!("{} · {}", v.id, v.name)).clicked() {
                    self.pick = Pick::Stock(v.id);
                }
            }
        });
    }

    fn ui_options(&mut self, ui: &mut egui::Ui) {
        let Some(l) = &self.loaded else { return };
        let target = l.target(&self.pick).cloned();
        match (&self.pick, &target) {
            (Pick::Mod(n), _) => ui.heading(format!("⭐ {n}")),
            (_, Some(v)) => ui.heading(l.title(v)),
            _ => ui.heading("Vehicles"),
        };
        if let (Pick::Stock(_), Some(v)) = (&self.pick, &target) {
            ui.weak(format!("{} · model {} · {}", v.name, v.id, v.kind));
            if let Some(m) = l.replaced_by(v).map(|m| m.name.clone()) {
                if ui.link(format!("⭐ Replaced by {m}")).clicked() {
                    self.pick = Pick::Mod(m);
                }
            }
        }
        if let Pick::Mod(n) = self.pick.clone() {
            self.ui_mod(ui, &n);
        }
        if let Some(m) = &self.message {
            match m {
                Ok(t) => ui.colored_label(theme::GOOD, t),
                Err(t) => ui.colored_label(theme::BAD, t),
            };
        }
        ui.add_space(6.0);
        self.ui_paint(ui, target.as_ref());
        ui.add_space(6.0);
        self.ui_garage(ui, target.as_ref());
        ui.add_space(6.0);
        self.ui_mods_folder(ui);
    }

    fn ui_paint(&mut self, ui: &mut egui::Ui, target: Option<&VehicleModel>) {
        let Some(l) = &self.loaded else { return };
        let mut paint = self.paint;
        let swatch = |ui: &mut egui::Ui, rgb: [u8; 3], size: f32, on: bool| {
            let (rect, resp) = ui.allocate_exact_size(egui::Vec2::splat(size), egui::Sense::click());
            let edge = if on || resp.hovered() { egui::Stroke::new(2.0, theme::ACCENT) } else { ui.visuals().widgets.noninteractive.bg_stroke };
            ui.painter().rect(rect.shrink(1.0), 3.0, Color32::from_rgb(rgb[0], rgb[1], rgb[2]), edge, egui::StrokeKind::Inside);
            resp.clicked()
        };
        theme::card(ui, |ui| {
            ui.horizontal(|ui| {
                for (i, name) in ["Main colour", "Second colour"].into_iter().enumerate() {
                    if swatch(ui, l.colours.rgb(paint)[i], 18.0, self.painting == i) | ui.selectable_label(self.painting == i, name).clicked() {
                        self.painting = i;
                    }
                }
            });
            ui.spacing_mut().item_spacing = egui::Vec2::splat(1.0);
            ui.spacing_mut().interact_size.y = 17.0;
            ui.horizontal_wrapped(|ui| {
                for (i, rgb) in l.colours.palette.iter().enumerate().take(127) {
                    if swatch(ui, *rgb, 17.0, paint[self.painting] as usize == i) {
                        paint[self.painting] = i as u8;
                    }
                }
            });
            let sets = target.map(|v| l.colours.stock(&v.name)).unwrap_or(&[]);
            if sets.len() > 1 {
                ui.add_space(6.0);
                ui.weak("Sold in");
                ui.horizontal_wrapped(|ui| {
                    for set in sets {
                        let [a, b, ..] = l.colours.rgb(*set);
                        if swatch(ui, a, 17.0, paint == *set) | swatch(ui, b, 17.0, paint == *set) {
                            paint = *set;
                        }
                        ui.add_space(6.0);
                    }
                });
            }
        });
        if paint != self.paint {
            self.paint = paint;
            self.repaint();
        }
    }

    fn ui_garage(&mut self, ui: &mut egui::Ui, target: Option<&VehicleModel>) {
        let Some(l) = &mut self.loaded else { return };
        let mut remove = None;
        theme::card(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(RichText::new("My garage").strong());
            let drivable = target.filter(|v| !matches!(v.kind.to_lowercase().as_str(), "train" | "trailer"));
            let button = ui.add_enabled(drivable.is_some() && l.garage.is_some(), theme::primary("Save to garage"));
            if let (true, Some(v)) = (button.clicked(), drivable) {
                let title = l.title(v);
                let (model, colors) = (v.id, [self.paint[0], self.paint[1]]);
                let mut label = String::new();
                let saved = edit_garage(&l.root, |g| {
                    let n = g.iter().filter(|s| s.model == model).count() + 1;
                    label = if n > 1 { format!("{title} {n}") } else { title };
                    g.push(SavedVehicle { name: label.clone(), model, colors, tuning: Default::default() });
                });
                self.message = Some(saved.map(|g| {
                    l.garage = Some(g);
                    format!("Saved {label}. In the game: F7, then the garage menu.")
                }));
            }
            match &l.garage {
                None => {
                    ui.colored_label(theme::WARN, "garage.json can't be read");
                }
                Some(g) if g.is_empty() => {
                    ui.weak("Nothing saved yet.");
                }
                Some(g) => {
                    for (i, s) in g.iter().enumerate() {
                        ui.horizontal(|ui| {
                            let extras = if s.tuning == Default::default() { "" } else { "  🔧" };
                            if ui.selectable_label(false, format!("{}{extras}", s.name)).on_hover_text("Show it").clicked() {
                                self.pick = Pick::Stock(s.model);
                                self.shown = None;
                                self.vehicle = None;
                                self.paint = [s.colors[0], s.colors[1], 0, 0];
                                remove = None;
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.small_button("✕").on_hover_text("Double-click to remove from the garage").double_clicked() {
                                    remove = Some((i, s.clone()));
                                }
                            });
                        });
                    }
                }
            }
        });
        // a saved car shows in its own colours, not the showroom's
        if self.vehicle.is_none() && self.shown.is_none() {
            self.vehicle = l.model(&self.pick);
            self.shown = Some(self.pick.clone());
            if let Some(v) = &mut self.vehicle {
                v.colours = l.colours.rgb(self.paint);
            }
            self.turntable.redraw();
        }
        if let Some((i, gone)) = remove {
            let saved = edit_garage(&l.root, |g| {
                if g.get(i) == Some(&gone) {
                    g.remove(i);
                }
            });
            self.message = Some(saved.map(|g| {
                l.garage = Some(g);
                format!("Removed {}", gone.name)
            }));
        }
    }

    /// Settings of one mod.
    fn ui_mod(&mut self, ui: &mut egui::Ui, name: &str) {
        let Some(l) = &mut self.loaded else { return };
        let Some(i) = l.mods.iter().position(|m| m.name == name) else { return };
        let mut changed = false;
        let titles = &l.titles;
        let title = |v: &VehicleModel| titles.get(&v.id).cloned().unwrap_or_else(|| v.name.clone());
        let m = &mut l.mods[i];
        theme::card(ui, |ui| {
            ui.set_min_width(ui.available_width());
            changed |= ui.checkbox(&mut m.enabled, "Use in the game").changed();
            ui.horizontal(|ui| {
                ui.label("Replaces");
                let now = m.replaces.as_ref().and_then(|r| l.list.iter().find(|v| v.name.eq_ignore_ascii_case(r)));
                egui::ComboBox::from_id_salt("replaces").selected_text(now.map(title).unwrap_or_else(|| "choose…".into())).width(150.0).height(320.0).show_ui(ui, |ui| {
                    for v in &l.list {
                        let sel = m.replaces.as_ref().is_some_and(|r| r.eq_ignore_ascii_case(&v.name));
                        if ui.selectable_label(sel, format!("{}  ({})", title(v), v.name)).clicked() {
                            m.replaces = Some(v.name.clone());
                            m.enabled = true;
                            changed = true;
                        }
                    }
                });
            });
            if let Some(p) = &m.problem {
                ui.colored_label(theme::BAD, format!("Can't be used: {p}"));
            } else if m.replaces.is_none() {
                ui.colored_label(theme::WARN, "Choose which vehicle it replaces.");
            }
        });
        if changed {
            l.mods[i].check(&l.list);
            // one mod per vehicle: the latest choice wins
            if l.mods[i].usable() {
                let r = l.mods[i].replaces.clone();
                for (j, other) in l.mods.iter_mut().enumerate() {
                    let clash = other.replaces.as_ref().zip(r.as_ref()).is_some_and(|(a, b)| a.eq_ignore_ascii_case(b));
                    if j != i && clash {
                        other.enabled = false;
                    }
                }
            }
            self.shown = None;
            self.apply();
        }
    }

    fn ui_mods_folder(&mut self, ui: &mut egui::Ui) {
        let Some(root) = self.loaded.as_ref().map(|l| l.root.clone()) else { return };
        theme::card(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(RichText::new("⭐ Custom vehicles").strong());
            ui.label("Download a San Andreas vehicle mod and drop it on this window: the .zip, .7z or .rar, or its .dff and .txd files.");
            ui.horizontal(|ui| {
                if ui.button("📂 Open folder").clicked() {
                    let dir = root.join(vehicle_mods::DIR);
                    let _ = std::fs::create_dir_all(&dir);
                    let _ = std::process::Command::new(if cfg!(windows) { "explorer" } else { "xdg-open" }).arg(&dir).spawn();
                }
                if ui.button("🔄 Refresh").clicked() {
                    self.rescan();
                }
            });
            ui.weak("Each one takes the place of a normal vehicle, from the next time the game starts. Your brother sees it if he adds the same mod; otherwise he sees the normal vehicle.");
        });
    }

    fn rescan(&mut self) {
        self.opened();
        self.apply();
    }

    fn apply(&mut self) {
        let Some(l) = &self.loaded else { return };
        self.message = Some(match vehicle_mods::apply(&l.root, &l.mods, &l.list) {
            Ok(n) => Ok(format!("{n} custom vehicle{} on. Restart the game to see changes.", if n == 1 { "" } else { "s" })),
            Err(e) => Err(format!("Couldn't save the vehicle mods: {e}")),
        });
    }

    fn take_dropped(&mut self, ui: &egui::Ui) {
        let files: Vec<PathBuf> = ui.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| p.exists()).collect());
        let Some(l) = &self.loaded else { return };
        if files.is_empty() {
            return;
        }
        let before: Vec<String> = l.mods.iter().map(|m| m.name.clone()).collect();
        match vehicle_mods::add(&l.root, &files) {
            Err(e) => self.message = Some(Err(e)),
            Ok(_) => {
                self.rescan();
                // show what just arrived
                let new = self.loaded.as_ref().and_then(|l| l.mods.iter().find(|m| !before.contains(&m.name)));
                if let Some(m) = new {
                    self.pick = Pick::Mod(m.name.clone());
                }
            }
        }
    }
}
