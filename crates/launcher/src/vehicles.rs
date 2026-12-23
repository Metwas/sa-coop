//! The Vehicles tab: every vehicle in 3D, paint and tuning, the garage, and
//! custom vehicle mods.

use crate::handling::{chip, Did, Editor};
use crate::theme;
use crate::viewer::Turntable;
use eframe::egui::{self, Color32, RichText};
use gamedata::model::vehicle::{self, Showroom, Vehicle};
use gamedata::model::{Picture, View};
use gamedata::vehicle_mods::{self, VehicleMod};
use gamedata::{handling, sounds};
use gamedata::{CarColours, GameInstall, TuningData, VehicleModel};
use protocol::{SavedVehicle, Tuning};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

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
    tuning: TuningData,
    /// the game's engine sounds, once looked for
    stock_sounds: Option<Option<sounds::Stock>>,
    /// which vehicles' can be changed
    engines: HashMap<u16, bool>,
    mods: Vec<VehicleMod>,
    /// None: the file is there but unreadable, so leave it alone
    garage: Option<Vec<SavedVehicle>>,
    /// when the garage file last changed (the game saves to it too)
    garage_time: Option<SystemTime>,
}

pub struct VehiclesTab {
    loaded: Option<Loaded>,
    filter: String,
    kind: usize,
    pick: Pick,
    shown: Option<Pick>,
    /// model id of what's shown
    shown_target: Option<u16>,
    vehicle: Option<Vehicle>,
    paint: [u8; 4],
    tuning: Tuning,
    /// name it will have in the garage
    name: String,
    /// the garage car being changed, as it was saved
    editing: Option<SavedVehicle>,
    /// a garage car to bring into the viewer
    open: Option<SavedVehicle>,
    /// what the palette colours: main, second, wheels
    painting: usize,
    message: Option<Result<String, String>>,
    /// what's in the sound folder: folder, when looked, (sound, file)
    sounds: Option<(PathBuf, std::time::Instant, Vec<(&'static str, String)>)>,
    turntable: Turntable,
    /// the handling page, rather than looks
    driving: bool,
    editor: Editor,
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
            garage_time: garage_time(&game.root),
            tuning: game.tuning().unwrap_or_default(),
            stock_sounds: None,
            engines: HashMap::new(),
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

fn garage_time(root: &Path) -> Option<SystemTime> {
    garage_file(root).metadata().ok()?.modified().ok()
}

/// What the game's menu can show.
fn clean_name(name: &str) -> String {
    name.chars().filter(|c| c.is_ascii_alphanumeric() || " -_.'()!".contains(*c)).take(20).collect::<String>().trim().to_string()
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
    pub fn new(driving: bool, gpu: std::sync::Arc<crate::gpu::Gpu>) -> Self {
        VehiclesTab {
            loaded: None,
            filter: String::new(),
            kind: 0,
            pick: Pick::Stock(411), // Infernus
            shown: None,
            shown_target: None,
            vehicle: None,
            paint: [0; 4],
            tuning: Tuning::default(),
            name: String::new(),
            editing: None,
            open: None,
            painting: 0,
            message: None,
            sounds: None,
            turntable: Turntable::new(gpu, View { yaw: 0.6, pitch: 0.2, zoom: 1.0 }, false),
            driving,
            editor: Editor::default(),
        }
    }

    /// Re-read the mods and garage when the tab is opened.
    pub fn opened(&mut self) {
        if let Some(l) = &mut self.loaded {
            l.mods = vehicle_mods::scan(&l.root, &l.list);
            self.shown = None;
        }
        self.editor.reload();
    }

    /// Pick up cars saved in the game.
    fn refresh_garage(&mut self) {
        let Some(l) = &mut self.loaded else { return };
        let time = garage_time(&l.root);
        if time != l.garage_time {
            l.garage_time = time;
            l.garage = read_garage(&l.root);
            // the car being changed has gone: it can still be saved as a new one
            let kept = |e: &SavedVehicle| l.garage.as_ref().is_none_or(|g| g.contains(e));
            self.editing = self.editing.take().filter(kept);
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, game: &GameInstall, dir: &str) {
        if self.loaded.as_ref().is_none_or(|l| l.dir != dir) {
            self.loaded = Some(Loaded::new(game, dir));
            self.shown = None;
        }
        self.take_dropped(ui);
        self.refresh_garage();
        self.show_pick();
        egui::Panel::left("vehicle_list").default_size(230.0).resizable(true).show(ui, |ui| self.ui_list(ui));
        egui::Panel::right("vehicle_options").default_size(300.0).min_size(260.0).resizable(true).show(ui, |ui| {
            egui::Panel::bottom("vehicle_save").show(ui, |ui| if self.driving { self.ui_save_handling(ui) } else { self.ui_save(ui) });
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

    /// Load what's picked: a garage car as it was saved, anything else standard
    /// in the first colours it's sold in.
    fn show_pick(&mut self) {
        let Some(l) = &mut self.loaded else { return };
        let saved = self.open.take();
        if let Some(s) = &saved {
            let custom = l.by_id(s.model).and_then(|v| l.replaced_by(v)).map(|m| m.name.clone());
            self.pick = custom.map_or(Pick::Stock(s.model), Pick::Mod);
            self.message = None;
        }
        if self.shown.as_ref() == Some(&self.pick) && saved.is_none() {
            return;
        }
        self.vehicle = l.model(&self.pick);
        let target = l.target(&self.pick);
        if let Some(s) = saved {
            self.paint = [s.colors[0], s.colors[1], 0, 0];
            self.tuning = s.tuning.clone();
            self.name = s.name.clone();
            self.editing = Some(s);
        } else if target.map(|v| v.id) != self.shown_target || self.shown.is_none() && self.name.is_empty() {
            // (a vehicle swapped for the mod that replaces it keeps its tuning)
            let first = target.and_then(|v| l.colours.stock(&v.name).first().copied());
            self.paint = first.unwrap_or([1, 1, 0, 0]);
            self.tuning = Tuning::default();
            self.editing = None;
            self.name = target.map(|v| l.title(v)).unwrap_or_default();
        }
        self.shown_target = target.map(|v| v.id);
        self.shown = Some(self.pick.clone());
        self.refit();
    }

    /// Put the chosen paint and parts on the vehicle in the viewer.
    fn refit(&mut self) {
        self.turntable.redraw();
        let (Some(car), Some(l)) = (&mut self.vehicle, &mut self.loaded) else { return };
        car.colours = l.colours.rgb(self.paint);
        car.wheel_fit = self.tuning.fit();
        car.wheel_colour = self.tuning.wheel_colour.map(|c| l.colours.rgb([c; 4])[0]);
        let target = l.target(&self.pick).cloned();
        let own = match &self.pick {
            Pick::Mod(n) => l.mods.iter().find(|m| m.name == *n),
            Pick::Stock(_) => None,
        };
        let job = self.tuning.paintjob;
        let own = job.and_then(|j| own?.paintjobs().into_iter().find(|p| p.0 == j).and_then(|p| std::fs::read(p.1).ok()));
        let Ok(room) = &mut l.showroom else { return };
        car.paintjob = match own {
            Some(txd) => vehicle::paintjob(&txd),
            None => job.zip(target.as_ref()).and_then(|(j, v)| room.paintjob(v, j)),
        };
        let data = &l.tuning;
        let all = self.tuning.parts.iter().flat_map(|p| std::iter::once(*p).chain(data.linked(*p)));
        let names: Vec<&str> = all.filter_map(|p| data.part(p)).map(|p| p.name.as_str()).collect();
        room.fit(car, &names);
    }

    fn ui_list(&mut self, ui: &mut egui::Ui) {
        let Some(l) = &self.loaded else { return };
        ui.heading("Vehicles");
        let mut remove = None;
        ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text("search…"));
        egui::ComboBox::from_id_salt("vehicle_kind").selected_text(KINDS[self.kind].0).width(180.0).show_ui(ui, |ui| {
            for (i, (name, _)) in KINDS.iter().enumerate() {
                ui.selectable_value(&mut self.kind, i, *name);
            }
        });
        let f = self.filter.to_lowercase();
        let hit = |text: &str| f.is_empty() || text.to_lowercase().contains(&f);
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            match &l.garage {
                None => {
                    ui.colored_label(theme::WARN, "garage.json can't be read");
                    ui.separator();
                }
                Some(g) if !g.is_empty() => {
                    ui.label(RichText::new("My garage").strong());
                    for s in g.iter().filter(|s| hit(&s.name)) {
                        ui.horizontal(|ui| {
                            let extras = if s.tuning == Tuning::default() { "" } else { "  🔧" };
                            if ui.selectable_label(self.editing.as_ref() == Some(s), format!("{}{extras}", s.name)).clicked() {
                                self.open = Some(s.clone());
                                ui.ctx().request_repaint();
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.small_button("✕").on_hover_text("Double-click to remove from the garage").double_clicked() {
                                    remove = Some(s.clone());
                                }
                            });
                        });
                    }
                    ui.separator();
                }
                _ => {}
            }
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
                    if self.editing.is_some() {
                        // from a garage car to a standard one
                        (self.shown, self.shown_target, self.editing) = (None, None, None);
                    }
                    self.pick = Pick::Stock(v.id);
                }
            }
        });
        if let Some(gone) = remove {
            self.change_garage(format!("Removed {}", gone.name), |g| {
                if let Some(i) = g.iter().position(|s| *s == gone) {
                    g.remove(i);
                }
            });
        }
    }

    fn change_garage(&mut self, done: String, change: impl FnOnce(&mut Vec<SavedVehicle>)) -> bool {
        let Some(l) = &mut self.loaded else { return false };
        let saved = edit_garage(&l.root, change);
        let ok = saved.is_ok();
        self.message = Some(saved.map(|g| {
            l.garage = Some(g);
            l.garage_time = garage_time(&l.root);
            done
        }));
        ok
    }

    fn ui_handling(&mut self, ui: &mut egui::Ui, target: Option<&VehicleModel>) {
        let (Some(l), Some(v)) = (&self.loaded, target) else {
            ui.weak("Choose which vehicle it replaces first.");
            return;
        };
        self.editor.show(&l.root, &v.handling, |stock| handling::all(&l.root, stock, &l.mods, &l.list));
        let twins: Vec<String> = l.list.iter().filter(|o| o.id != v.id && o.handling.eq_ignore_ascii_case(&v.handling)).map(|o| l.title(o)).collect();
        let did = self.editor.ui(ui, &twins);
        self.handling_done(did);
        ui.add_space(8.0);
    }

    fn ui_save_handling(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        match &self.message {
            Some(Ok(t)) => drop(ui.colored_label(theme::GOOD, t)),
            Some(Err(t)) => drop(ui.colored_label(theme::BAD, t)),
            None => drop(ui.weak("Works straight away, even while you're playing.")),
        }
        let did = match self.loaded.as_ref().and_then(|l| l.target(&self.pick)) {
            Some(_) => self.editor.ui_save(ui),
            None => Did::Nothing,
        };
        self.handling_done(did);
        ui.add_space(6.0);
    }

    fn handling_done(&mut self, did: Did) {
        let Some(l) = &self.loaded else { return };
        let title = |id: &str| l.list.iter().find(|v| v.handling.eq_ignore_ascii_case(id)).map_or(id.to_string(), |v| l.title(v));
        let done = match did {
            Did::Nothing => return,
            Did::Saved => Ok("Saved. Others get it when they next join.".to_string()),
            Did::Removed => Ok("Your handling for it is gone.".to_string()),
            Did::Imported(Ok(ids)) if ids.len() <= 3 => Ok(format!("New handling for {}", ids.iter().map(|i| title(i)).collect::<Vec<_>>().join(", "))),
            Did::Imported(Ok(ids)) => Ok(format!("New handling for {} vehicles", ids.len())),
            Did::Imported(Err(e)) => Err(format!("Not used: {e}")),
        };
        self.message = Some(done.and_then(|t| match handling::install(&l.root, &l.mods, &l.list) {
            Ok(_) => {
                self.editor.reload();
                Ok(t)
            }
            Err(e) => Err(format!("Couldn't save it: {e}")),
        }));
    }

    /// Where the sounds of what's shown go.
    fn sound_folder(&self) -> Option<PathBuf> {
        let l = self.loaded.as_ref()?;
        if let Pick::Mod(n) = &self.pick {
            let dir = l.mods.iter().find(|m| m.name == *n).and_then(|m| m.sound_folder(&l.root));
            if dir.is_some() {
                return dir;
            }
        }
        Some(sounds::folder(&l.root, &l.target(&self.pick)?.name))
    }

    fn ui_sounds(&mut self, ui: &mut egui::Ui, v: &VehicleModel) {
        let Some(dir) = self.sound_folder() else { return };
        let Some(l) = &mut self.loaded else { return };
        let root = l.root.clone();
        let stock = l.stock_sounds.get_or_insert_with(|| sounds::Stock::open(&root)).as_mut();
        let Some(stock) = stock else { return };
        let takes = *l.engines.entry(v.id).or_insert_with(|| stock.takes(v.id));
        if !takes {
            return;
        }
        // (looking in the folder every frame would be a waste)
        if self.sounds.as_ref().is_none_or(|(d, at, _)| *d != dir || at.elapsed().as_secs() >= 2) {
            let found = sounds::assign(&sounds::wavs_in(&dir, 3), Some(stock));
            let found = found.into_iter().map(|(i, p)| (sounds::SOUNDS[i].0, p.file_name().unwrap_or_default().to_string_lossy().into_owned())).collect();
            self.sounds = Some((dir.clone(), std::time::Instant::now(), found));
        }
        theme::card(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(RichText::new("🔊 Engine sound").strong());
            let found = self.sounds.iter().flat_map(|s| &s.2);
            let mut any = false;
            for (name, file) in found {
                ui.label(format!("{name}: {file}"));
                any = true;
            }
            if !any {
                ui.label("Standard. Drop .wav files here to change it, named idle, rev, accel, cruise or decel; or one called engine for all of them.");
            }
            if ui.button("📂 Open folder").clicked() {
                let _ = std::fs::create_dir_all(&dir);
                let _ = std::process::Command::new(if cfg!(windows) { "explorer" } else { "xdg-open" }).arg(&dir).spawn();
            }
        });
    }

    /// Name and save buttons, always in view.
    fn ui_save(&mut self, ui: &mut egui::Ui) {
        let Some(l) = &self.loaded else { return };
        let target = l.target(&self.pick).filter(|v| !matches!(v.kind.to_lowercase().as_str(), "train" | "trailer"));
        let Some(v) = target else { return };
        let (model, title, can) = (v.id, l.title(v), l.garage.is_some());
        let count = l.garage.iter().flatten().filter(|s| s.model == model).count();
        ui.add_space(6.0);
        if let Some(m) = &self.message {
            match m {
                Ok(t) => ui.colored_label(theme::GOOD, t),
                Err(t) => ui.colored_label(theme::BAD, t),
            };
        }
        ui.horizontal(|ui| {
            ui.label("Name");
            ui.add(egui::TextEdit::singleline(&mut self.name).char_limit(20).desired_width(f32::INFINITY));
        });
        let typed = clean_name(&self.name);
        let mut name = if typed.is_empty() { title.clone() } else { typed };
        let car = |name: &str| SavedVehicle { name: name.to_string(), model, colors: [self.paint[0], self.paint[1]], tuning: self.tuning.clone() };
        let (mut update, mut add) = (false, false);
        ui.horizontal(|ui| {
            if let Some(old) = &self.editing {
                let changed = car(&name) != *old;
                update = ui.add_enabled(can && changed, theme::primary("Save changes")).clicked();
                add = ui.add_enabled(can, egui::Button::new("Save as new")).clicked();
            } else {
                add = ui.add_enabled(can, theme::primary("Save to garage")).clicked();
            }
        });
        ui.add_space(6.0);
        if !update && !add {
            return;
        }
        // don't fill the list with the same name
        if add && count > 0 && (name == title || self.editing.as_ref().is_some_and(|e| e.name == name)) {
            name = format!("{} {}", name.chars().take(17).collect::<String>().trim_end(), count + 1);
        }
        let new = car(&name);
        let old = self.editing.clone().filter(|_| update);
        let to_save = new.clone();
        let ok = self.change_garage(format!("Saved {name}. In the game: F7, then the garage menu."), move |g| {
            match old.and_then(|o| g.iter().position(|s| *s == o)) {
                Some(i) => g[i] = to_save,
                None => g.push(to_save),
            }
        });
        if ok {
            self.name = name;
            self.editing = Some(new);
        }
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
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            for (on, name) in [(false, "Look and sound"), (true, "Handling")] {
                if chip(ui, self.driving == on, name).clicked() {
                    self.driving = on;
                    self.message = None;
                }
            }
        });
        ui.add_space(4.0);
        if self.driving {
            self.ui_handling(ui, target.as_ref());
            return;
        }
        if let Pick::Mod(n) = self.pick.clone() {
            self.ui_mod(ui, &n);
        }
        // (what can be saved shows messages by the save button)
        if let (Some(m), None) = (&self.message, &target) {
            match m {
                Ok(t) => ui.colored_label(theme::GOOD, t),
                Err(t) => ui.colored_label(theme::BAD, t),
            };
        }
        ui.add_space(6.0);
        self.ui_paint(ui, target.as_ref());
        if let Some(v) = target.filter(|v| !matches!(v.kind.to_lowercase().as_str(), "train" | "trailer")) {
            ui.add_space(6.0);
            self.ui_tuning(ui, &v);
            ui.add_space(6.0);
            self.ui_sounds(ui, &v);
        }
        ui.add_space(6.0);
        self.ui_mods_folder(ui);
    }

    fn ui_paint(&mut self, ui: &mut egui::Ui, target: Option<&VehicleModel>) {
        let Some(l) = &self.loaded else { return };
        let mut paint = self.paint;
        let mut wheels = self.tuning.wheel_colour;
        let has_wheels = target.is_some_and(|v| matches!(v.kind.to_lowercase().as_str(), "car" | "mtruck" | "quad" | "bike" | "bmx"));
        if !has_wheels {
            self.painting = self.painting.min(1);
        }
        let swatch = |ui: &mut egui::Ui, rgb: [u8; 3], size: f32, on: bool| {
            let (rect, resp) = ui.allocate_exact_size(egui::Vec2::splat(size), egui::Sense::click());
            let edge = if on || resp.hovered() { egui::Stroke::new(2.0, theme::ACCENT) } else { ui.visuals().widgets.noninteractive.bg_stroke };
            ui.painter().rect(rect.shrink(1.0), 3.0, Color32::from_rgb(rgb[0], rgb[1], rgb[2]), edge, egui::StrokeKind::Inside);
            resp.clicked()
        };
        theme::card(ui, |ui| {
            ui.horizontal(|ui| {
                for (i, name) in ["Main", "Second", "Wheels"].into_iter().enumerate().take(if has_wheels { 3 } else { 2 }) {
                    let rgb = if i < 2 { l.colours.rgb(paint)[i] } else { wheels.map_or([150; 3], |c| l.colours.rgb([c; 4])[0]) };
                    if swatch(ui, rgb, 18.0, self.painting == i) | ui.selectable_label(self.painting == i, name).clicked() {
                        self.painting = i;
                    }
                }
            });
            ui.spacing_mut().item_spacing = egui::Vec2::splat(1.0);
            ui.spacing_mut().interact_size.y = 17.0;
            ui.horizontal_wrapped(|ui| {
                for (i, rgb) in l.colours.palette.iter().enumerate().take(127) {
                    let now = if self.painting < 2 { Some(paint[self.painting]) } else { wheels };
                    if swatch(ui, *rgb, 17.0, now == Some(i as u8)) {
                        match self.painting {
                            2 => wheels = Some(i as u8),
                            n => paint[n] = i as u8,
                        }
                    }
                }
            });
            if self.painting == 2 && wheels.is_some() {
                ui.add_space(6.0);
                if ui.button("Standard wheel colour").clicked() {
                    wheels = None;
                }
            }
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
        if paint != self.paint || wheels != self.tuning.wheel_colour {
            self.paint = paint;
            self.tuning.wheel_colour = wheels;
            self.refit();
        }
    }

    /// Paint jobs, parts and performance: what the mod shops and F7 menu offer.
    fn ui_tuning(&mut self, ui: &mut egui::Ui, v: &VehicleModel) {
        let Some(l) = &self.loaded else { return };
        let data = &l.tuning;
        let mut t = self.tuning.clone();
        let mut paint = self.paint;
        let mut jobs = l.showroom.as_ref().map_or(0, |r| r.paintjobs(v));
        if let Pick::Mod(n) = &self.pick {
            let own = l.mods.iter().find(|m| m.name == *n).and_then(|m| m.paintjobs().iter().map(|p| p.0 + 1).max());
            jobs = jobs.max(own.unwrap_or(0));
        }
        let car = self.vehicle.as_ref();
        let parts: Vec<_> = data.parts_for_kind(&v.name, &v.kind).into_iter().filter(|p| car.is_none_or(|c| c.takes(&p.name))).collect();

        theme::card(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new("Customise").strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if t != Tuning::default() && ui.small_button("Reset").clicked() {
                        t = Tuning::default();
                    }
                });
            });
            egui::Grid::new("tuning").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                if jobs > 0 {
                    ui.label("Paint job");
                    let name = |j: Option<u8>| j.map_or("None".to_string(), |j| format!("Paint job {}", j + 1));
                    egui::ComboBox::from_id_salt("paintjob").selected_text(name(t.paintjob)).width(150.0).show_ui(ui, |ui| {
                        for j in std::iter::once(None).chain((0..jobs).map(Some)) {
                            if ui.selectable_label(t.paintjob == j, name(j)).clicked() && t.paintjob != j {
                                t.paintjob = j;
                                if j.is_some() {
                                    // the paint tints it: white shows it as designed
                                    paint = [1, 1, paint[2], paint[3]];
                                }
                            }
                        }
                    });
                    ui.end_row();
                }
                // one row for each place a part goes
                for &cat in gamedata::PART_CATEGORIES {
                    let mut slots: Vec<&str> = parts.iter().filter(|p| p.category == cat).map(|p| data.slot(p.id)).collect();
                    slots.sort();
                    slots.dedup();
                    for slot in slots {
                        let choices: Vec<_> = parts.iter().filter(|p| data.slot(p.id) == slot).collect();
                        if cat == "Extras" {
                            let p = choices[0];
                            ui.label(&p.label);
                            let mut on = t.parts.contains(&p.id);
                            if ui.checkbox(&mut on, "").changed() {
                                t.parts.retain(|x| *x != p.id);
                                if on {
                                    data.install(&mut t.parts, p.id);
                                }
                            }
                        } else {
                            ui.label(match slot {
                                "fbb" => "Front bullbar",
                                "bbb" => "Rear bullbar",
                                _ => cat,
                            });
                            let now = choices.iter().find(|p| t.parts.contains(&p.id)).map(|p| p.id);
                            let label = |id: Option<u16>| id.and_then(|i| data.part(i)).map_or("Standard", |p| p.label.as_str());
                            egui::ComboBox::from_id_salt(("part", slot)).selected_text(label(now)).width(150.0).height(400.0).show_ui(ui, |ui| {
                                for id in std::iter::once(None).chain(choices.iter().map(|p| Some(p.id))) {
                                    if ui.selectable_label(now == id, label(id)).clicked() {
                                        t.parts.retain(|p| data.slot(*p) != slot);
                                        t.parts.extend(id);
                                    }
                                }
                            });
                        }
                        ui.end_row();
                    }
                }
                for (name, stage) in [("Engine", &mut t.engine), ("Brakes", &mut t.brakes)] {
                    ui.label(name);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        for (i, n) in ["Stock", "1", "2", "3"].into_iter().enumerate() {
                            ui.selectable_value(stage, i as u8, n);
                        }
                    });
                    ui.end_row();
                }
            });
            if matches!(v.kind.to_lowercase().as_str(), "car" | "mtruck" | "quad" | "bike" | "bmx") {
                let mut fit = t.fit();
                let bike = v.kind.to_lowercase().starts_with('b');
                for (value, (name, unit, lo, hi)) in fit.iter_mut().zip(protocol::WHEEL_FIT).take(if bike { 2 } else { 3 }) {
                    ui.add_space(2.0);
                    ui.horizontal(|ui| {
                        ui.label(name);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.add(egui::DragValue::new(value).range(lo..=hi).custom_formatter(move |n, _| format!("{n:+.0}{unit}")));
                        });
                    });
                    ui.spacing_mut().slider_width = ui.available_width() - 8.0;
                    ui.add(egui::Slider::new(value, lo..=hi).show_value(false).trailing_fill(true));
                }
                t.set_fit(fit);
                ui.add_space(4.0);
            }
            ui.checkbox(&mut t.bulletproof_tyres, "Bulletproof tyres");
            ui.checkbox(&mut t.armour, "Armoured (bullet, fire and blast proof)");
        });
        if t != self.tuning || paint != self.paint {
            (self.tuning, self.paint) = (t, paint);
            self.refit();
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
            if let Some(from) = &m.shared_by {
                ui.weak(format!("Shared by {from}, through the server."));
            }
            ui.add_enabled_ui(m.shared_by.is_none(), |ui| ui.horizontal(|ui| {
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
            }));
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
            ui.weak("Each one takes the place of a normal vehicle, from the next time the game starts. Other players get it from the server when they next join.");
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
        // sounds alone are for the vehicle that's showing
        let wav = |p: &PathBuf| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("wav"));
        if files.iter().all(wav) {
            let Some(dir) = self.sound_folder() else { return };
            let copied = std::fs::create_dir_all(&dir).and_then(|_| files.iter().try_for_each(|f| std::fs::copy(f, dir.join(f.file_name().unwrap_or_default())).map(drop)));
            self.sounds = None;
            self.rescan();
            if let Err(e) = copied {
                self.message = Some(Err(format!("Couldn't copy the sounds: {e}")));
            }
            return;
        }
        // and so is handling
        let cfg = |p: &PathBuf| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("cfg") || e.eq_ignore_ascii_case("txt"));
        if files.iter().all(cfg) {
            if let Some(v) = l.target(&self.pick).or(l.list.first()) {
                self.editor.show(&l.root, &v.handling, |stock| handling::all(&l.root, stock, &l.mods, &l.list));
            }
            self.driving = true;
            for f in &files {
                let did = Did::Imported(self.editor.import(f));
                self.handling_done(did);
            }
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
