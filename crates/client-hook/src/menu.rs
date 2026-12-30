//! In-game mod menu (F7). Drawn by `hud`; navigated with
//! arrow keys, Enter and Backspace. Produces `Action`s that `Sync` executes.

use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub enum Action {
    Heal,
    Armour,
    Money(i32),
    GodMode(bool),
    Skin(u16),
    Cloth { body_part: u8, texture: String, model: String },
    ClothesReset,
    Weapon { ty: u8, model: u16 },
    RemoveWeapons,
    Vehicle(u16),
    Repair,
    Flip,
    Ped { model: u16, bodyguard: bool },
    Time(u8),
    SaveGame,
    Weather(u8),
    Noop,
    // ---- vehicle tuning (applies to the vehicle you're in)
    Part(u16),
    RemoveCategory(&'static str),
    Paintjob(Option<u8>),
    Colour { slot: u8, index: u8 },
    RandomColours,
    Engine(u8),
    Brakes(u8),
    BulletproofTyres(bool),
    CarArmour(bool),
    TuneReset,
    Powers(bool),
    CustomSkin(String),
    WheelColour(Option<u8>),
    /// which of protocol::WHEEL_FIT, and up, down or standard
    WheelFit(usize, Option<bool>),
    GarageSave,
    GarageSpawn(usize),
    /// spawned vehicles: sit in them at once; take the one before away
    SpawnInside(bool),
    SpawnReplace(bool),
    GarageDelete(usize),
    // ---- handling of the vehicle you're in
    HandlingPreset(usize),
    HandlingDrive(&'static str),
    /// which slider (group, row), and up, down or standard
    HandlingMove(usize, usize, Option<bool>),
    HandlingReset,
    // ---- saved sets (None: a new one)
    WeaponsSave(Option<usize>),
    WeaponsUse(usize),
    WeaponsDelete(usize),
    OutfitSave(Option<usize>),
    OutfitUse(usize),
    OutfitDelete(usize),
}

pub const HANDLING_LABEL: &str = "Handling";

/// The handling page. `h`: the vehicle's name, its handling, and standard.
pub fn handling_items(h: Option<(&str, &gamedata::handling::Handling, &gamedata::handling::Handling)>) -> Vec<Item> {
    use gamedata::handling_sheet::{preset, GROUPS, PRESETS};
    let Some((name, x, std)) = h else {
        return vec![act("Get in a vehicle", Action::Noop)];
    };
    let mut out = vec![act(name, Action::Noop)];
    let presets = PRESETS.iter().enumerate().map(|(i, p)| act(&mark(x.same(&preset(i, std)), p.0), Action::HandlingPreset(i)));
    out.push(sub("Presets", presets.collect()));
    for (g, (name, list)) in GROUPS.iter().enumerate() {
        let mut page: Vec<Item> = list
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let (now, usual) = (x.get(s.col), std.get(s.col));
                let (lo, hi) = s.bounds(usual, now);
                let along = |v: f32| ((v - lo) / (hi - lo).max(0.0001)).clamp(0.0, 1.0);
                Item { label: s.name.into(), kind: Kind::Slide { at: along(now), usual: along(usual), value: s.text(now), id: (g, i) } }
            })
            .collect();
        if g == 0 {
            page.extend([("F", "Front-wheel drive"), ("R", "Rear-wheel drive"), ("4", "All-wheel drive")].map(|(d, n)| act(&mark(x.drive() == d, n), Action::HandlingDrive(d))));
        }
        out.push(sub(name, page));
    }
    out.push(act("Reset to standard", Action::HandlingReset));
    out
}

/// How the mod menu's vehicles appear: on the pages that spawn them.
fn spawn_switches() -> [Item; 2] {
    [
        Item { label: "Spawn inside it (off: in front)".into(), kind: Kind::ToggleInside },
        Item { label: "Replace the last one".into(), kind: Kind::ToggleReplace },
    ]
}

pub const SETS_LABEL: &str = "Saved sets & outfits";
pub const GARAGE_LABEL: &str = "Garage";

/// Garage page: save the current car, and every saved car with spawn/delete.
pub fn garage_items(saved: &[(String, usize)], in_car: bool) -> Vec<Item> {
    let mut out = vec![if in_car { act("Save this vehicle", Action::GarageSave) } else { act("(get in to save)", Action::Noop) }];
    out.extend(spawn_switches());
    for (i, (label, parts)) in saved.iter().enumerate() {
        out.push(sub(
            &format!("{} {}", i + 1, label),
            vec![
                act(&format!("{parts} part(s) fitted"), Action::Noop),
                act("Spawn", Action::GarageSpawn(i)),
                act("Delete", Action::GarageDelete(i)),
            ],
        ));
    }
    if saved.is_empty() {
        out.push(act("No saved vehicles", Action::Noop));
    }
    out
}

/// Marks sliders that are for wheels, rather than handling.
const WHEEL_FIT_GROUP: usize = 1000;

pub const TUNING_LABEL: &str = "Tune my vehicle";

/// What the tuning page shows for the current vehicle.
pub struct TuneView<'a> {
    pub car_label: String,
    /// tuning parts allowed (only cars take body parts / wheels)
    pub parts: Vec<&'a gamedata::VehiclePart>,
    pub colours: &'a [(u8, String)],
    pub paintjobs: u8,
    /// how many of the wheel settings it takes
    pub wheels: usize,
    pub tuning: &'a protocol::Tuning,
    pub colors: [u8; 2],
}

fn mark(on: bool, label: &str) -> String {
    if on {
        format!("[x] {label}")
    } else {
        format!("[ ] {label}")
    }
}

/// The "Tune my vehicle" page for the vehicle the player is in.
pub fn tuning_items(v: Option<&TuneView>) -> Vec<Item> {
    let Some(v) = v else {
        return vec![act("Get in a vehicle", Action::Noop)];
    };
    let t = v.tuning;
    let mut out = vec![act(&format!("-- {} --", v.car_label), Action::Noop)];

    // body parts, wheels, nitro, extras by category
    for &cat in gamedata::PART_CATEGORIES {
        let mut parts: Vec<&&gamedata::VehiclePart> = v.parts.iter().filter(|p| p.category == cat).collect();
        // ours first
        parts.sort_by_key(|p| !gamedata::wheels::is_ours(p.id));
        if parts.is_empty() {
            continue;
        }
        let mut items: Vec<Item> = parts.iter().map(|p| act(&mark(t.parts.contains(&p.id), &p.label), Action::Part(p.id))).collect();
        items.push(act(&format!("Remove all {}", cat.to_ascii_lowercase()), Action::RemoveCategory(cat)));
        let installed = parts.iter().filter(|p| t.parts.contains(&p.id)).count();
        let label = if installed > 0 { format!("{cat} ({installed})") } else { cat.to_string() };
        out.push(Item { label, kind: Kind::Sub(items) });
    }

    if v.wheels > 0 {
        let page = protocol::WHEEL_FIT.iter().take(v.wheels).zip(t.fit()).enumerate().map(|(i, ((name, unit, lo, hi), now))| {
            let along = |x: i8| (x as f32 - *lo as f32) / (*hi as f32 - *lo as f32);
            Item { label: name.to_string(), kind: Kind::Slide { at: along(now), usual: along(0), value: format!("{now:+}{unit}"), id: (WHEEL_FIT_GROUP, i) } }
        });
        out.push(sub(if v.wheels > 2 { "Wheel size & stance" } else { "Wheel size" }, page.collect()));
    }

    // paint
    let colour_list = |slot: u8| -> Vec<Item> {
        v.colours.iter().map(|(i, n)| act(&mark(v.colors[slot as usize] == *i, &format!("{i} {n}")), Action::Colour { slot, index: *i })).collect()
    };
    let mut wheel = vec![act(&mark(t.wheel_colour.is_none(), "Stock wheels"), Action::WheelColour(None))];
    wheel.extend(v.colours.iter().map(|(i, n)| act(&mark(t.wheel_colour == Some(*i), &format!("{i} {n}")), Action::WheelColour(Some(*i)))));
    let mut paint = vec![
        sub("Primary colour", colour_list(0)),
        sub("Secondary colour", colour_list(1)),
        sub("Wheel colour", wheel),
        act("Random colours", Action::RandomColours),
    ];
    if v.paintjobs > 0 {
        let mut jobs = vec![act(&mark(t.paintjob.is_none(), "No paint job"), Action::Paintjob(None))];
        for j in 0..v.paintjobs {
            jobs.push(act(&mark(t.paintjob == Some(j), &format!("Paint job {}", j + 1)), Action::Paintjob(Some(j))));
        }
        paint.push(sub("Paint jobs", jobs));
    }
    out.push(sub("Paint & colours", paint));

    // performance
    let stages = |cur: u8, f: fn(u8) -> Action| -> Vec<Item> {
        ["Stock", "Stage 1", "Stage 2", "Stage 3"].iter().enumerate().map(|(i, n)| act(&mark(cur == i as u8, n), f(i as u8))).collect()
    };
    out.push(sub(
        "Performance",
        vec![
            sub(&format!("Engine ({})", if t.engine == 0 { "stock".to_string() } else { format!("stage {}", t.engine) }), stages(t.engine, Action::Engine)),
            sub(&format!("Brakes ({})", if t.brakes == 0 { "stock".to_string() } else { format!("stage {}", t.brakes) }), stages(t.brakes, Action::Brakes)),
            act(&mark(t.bulletproof_tyres, "Bulletproof tyres"), Action::BulletproofTyres(!t.bulletproof_tyres)),
            act(&mark(t.armour, "Armoured (bullet/fire/blast proof)"), Action::CarArmour(!t.armour)),
        ],
    ));
    out.push(act("Repair & clean", Action::Repair));
    out.push(act("Reset all tuning", Action::TuneReset));
    out
}

enum Kind {
    Sub(Vec<Item>),
    Act(Action),
    ToggleGod,
    TogglePowers,
    ToggleInside,
    ToggleReplace,
    /// 0..1 along, where standard is, and which one
    Slide { at: f32, usual: f32, value: String, id: (usize, usize) },
}

pub struct Item {
    label: String,
    kind: Kind,
}

pub fn act(label: &str, a: Action) -> Item {
    Item { label: label.into(), kind: Kind::Act(a) }
}
pub fn sub(label: &str, items: Vec<Item>) -> Item {
    Item { label: label.into(), kind: Kind::Sub(items) }
}

const VK_F7: i32 = 0x76;
const VK_UP: i32 = 0x26;
const VK_DOWN: i32 = 0x28;
const VK_LEFT: i32 = 0x25;
const VK_RIGHT: i32 = 0x27;
const VK_RETURN: i32 = 0x0D;
const VK_BACK: i32 = 0x08;
const KEYS: [i32; 7] = [VK_F7, VK_UP, VK_DOWN, VK_LEFT, VK_RIGHT, VK_RETURN, VK_BACK];

/// Visible rows.
const WINDOW: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RowKind {
    /// opens another page
    Sub,
    Action,
    /// just text
    Info,
    Switch(bool),
    /// one of several to choose from, or fitted or not
    Tick(bool),
    /// a car colour
    Colour(u8, bool),
    /// how far along, and where standard is
    Slider(f32, f32),
}

pub struct Row {
    pub label: String,
    /// at the other end
    pub value: String,
    pub kind: RowKind,
}

/// What's on screen.
pub struct View {
    pub title: String,
    /// the pages above it
    pub crumbs: String,
    pub rows: Vec<Row>,
    /// which of them all the first row is
    pub first: usize,
    pub count: usize,
    pub cursor: usize,
    pub status: Option<String>,
}

pub struct Menu {
    root: Vec<Item>,
    /// indices of the submenus we descended through
    stack: Vec<usize>,
    cursor: usize,
    pub open: bool,
    pub god: bool,
    pub powers: bool,
    pub spawn_inside: bool,
    pub spawn_replace: bool,
    prev: [bool; KEYS.len()],
    held_since: [Option<Instant>; KEYS.len()],
    last_repeat: Instant,
    status: Option<(String, Instant)>,
}

impl Menu {
    pub fn new(peds: &[(u16, String)], clothes: &[(u8, String, String, String)], skins: &[String]) -> Menu {
        Menu {
            powers: false,
            spawn_inside: false,
            spawn_replace: false,
            root: build(peds, clothes, skins),
            stack: vec![],
            cursor: 0,
            open: false,
            god: false,
            prev: [false; KEYS.len()],
            held_since: [None; KEYS.len()],
            last_repeat: Instant::now(),
            status: None,
        }
    }

    /// Swap in a fresh tuning page (the vehicle or its state changed). Keeps
    /// the cursor where it was when the page still has the same shape.
    pub fn set_tuning(&mut self, items: Vec<Item>) {
        self.set_page(TUNING_LABEL, items);
    }

    /// Replace a top-level page's items (pages built from live game state).
    pub fn set_page(&mut self, label: &str, items: Vec<Item>) {
        if let Some(it) = self.root.iter_mut().find(|i| i.label == label) {
            it.kind = Kind::Sub(items);
        }
        // Drop any part of the path that no longer exists.
        let mut l = &self.root;
        let mut valid = 0;
        for &i in &self.stack {
            match l.get(i).map(|it| &it.kind) {
                Some(Kind::Sub(items)) => {
                    l = items;
                    valid += 1;
                }
                _ => break,
            }
        }
        if valid < self.stack.len() {
            self.stack.truncate(valid);
            self.cursor = 0;
        }
        let n = self.list().len();
        if self.cursor >= n {
            self.cursor = n.saturating_sub(1);
        }
    }

    fn list(&self) -> &Vec<Item> {
        let mut l = &self.root;
        for &i in &self.stack {
            match &l[i].kind {
                Kind::Sub(items) => l = items,
                _ => break,
            }
        }
        l
    }

    pub fn notify(&mut self, s: impl Into<String>) {
        self.status = Some((s.into(), Instant::now()));
    }

    /// Edge-triggered key presses, with auto-repeat for held arrows.
    fn pressed(&mut self, key_down: &dyn Fn(i32) -> bool) -> [bool; KEYS.len()] {
        let mut out = [false; KEYS.len()];
        let sliding = self.open && self.slider().is_some();
        for (i, &k) in KEYS.iter().enumerate() {
            let d = key_down(k);
            if d && !self.prev[i] {
                out[i] = true;
                self.held_since[i] = Some(Instant::now());
            } else if d && (k == VK_UP || k == VK_DOWN || sliding && (k == VK_LEFT || k == VK_RIGHT)) {
                if let Some(t) = self.held_since[i] {
                    if t.elapsed() > Duration::from_millis(400) && self.last_repeat.elapsed() > Duration::from_millis(70) {
                        out[i] = true;
                        self.last_repeat = Instant::now();
                    }
                }
            } else if !d {
                self.held_since[i] = None;
            }
            self.prev[i] = d;
        }
        out
    }

    /// The slider the cursor's on.
    fn slider(&self) -> Option<(usize, usize)> {
        match &self.list().get(self.cursor)?.kind {
            Kind::Slide { id, .. } => Some(*id),
            _ => None,
        }
    }

    /// Process input; returns an action to perform, if any.
    pub fn tick(&mut self, key_down: &dyn Fn(i32) -> bool) -> Option<Action> {
        let p = self.pressed(key_down);
        let [f7, up, down, left, right, enter, back] = p;
        if f7 {
            self.open = !self.open;
            return None;
        }
        if !self.open {
            return None;
        }
        let n = self.list().len();
        if up {
            self.cursor = (self.cursor + n - 1) % n;
        }
        if down {
            self.cursor = (self.cursor + 1) % n;
        }
        if let Some((g, i)) = self.slider().filter(|_| !back && (left || right || enter)) {
            if g == WHEEL_FIT_GROUP {
                return Some(Action::WheelFit(i, if enter { None } else { Some(right) }));
            }
            return Some(Action::HandlingMove(g, i, if enter { None } else { Some(right) }));
        }
        if back || left {
            match self.stack.pop() {
                Some(i) => self.cursor = i,
                None if back => {
                    self.open = false;
                }
                None => {}
            }
            return None;
        }
        if enter || right {
            let c = self.cursor;
            let god = self.god;
            let result = match &self.list()[c].kind {
                Kind::Sub(_) => Some(None),
                Kind::Act(a) => Some(Some(a.clone())),
                Kind::ToggleGod => Some(Some(Action::GodMode(!god))),
                Kind::TogglePowers => Some(Some(Action::Powers(!self.powers))),
                Kind::ToggleInside => Some(Some(Action::SpawnInside(!self.spawn_inside))),
                Kind::ToggleReplace => Some(Some(Action::SpawnReplace(!self.spawn_replace))),
                Kind::Slide { .. } => None,
            };
            match result {
                Some(None) => {
                    self.stack.push(c);
                    self.cursor = 0;
                }
                Some(Some(a)) => {
                    if let Action::GodMode(on) = a {
                        self.god = on;
                    }
                    if let Action::Powers(on) = a {
                        self.powers = on;
                    }
                    return Some(a);
                }
                None => {}
            }
        }
        None
    }

    pub fn view(&self) -> View {
        let list = self.list();
        let first = self.cursor.saturating_sub(WINDOW / 2).min(list.len().saturating_sub(WINDOW));
        let rows = list.iter().skip(first).take(WINDOW).map(|it| {
            let ticked = it.label.strip_prefix("[x] ").map(|l| (true, l)).or(it.label.strip_prefix("[ ] ").map(|l| (false, l)));
            let kind = match (&it.kind, ticked) {
                (Kind::Sub(_), _) => RowKind::Sub,
                (Kind::Slide { at, usual, .. }, _) => RowKind::Slider(*at, *usual),
                (Kind::ToggleGod, _) => RowKind::Switch(self.god),
                (Kind::TogglePowers, _) => RowKind::Switch(self.powers),
                (Kind::ToggleInside, _) => RowKind::Switch(self.spawn_inside),
                (Kind::ToggleReplace, _) => RowKind::Switch(self.spawn_replace),
                (Kind::Act(Action::BulletproofTyres(_) | Action::CarArmour(_)), Some((on, _))) => RowKind::Switch(on),
                (Kind::Act(Action::Colour { index, .. } | Action::WheelColour(Some(index))), Some((on, _))) => RowKind::Colour(*index, on),
                (_, Some((on, _))) => RowKind::Tick(on),
                (Kind::Act(Action::Noop), _) => RowKind::Info,
                _ => RowKind::Action,
            };
            Row { label: ticked.map_or(it.label.as_str(), |t| t.1).trim_matches(['-', ' ']).to_string(), value: if let Kind::Slide { value, .. } = &it.kind { value.clone() } else { String::new() }, kind }
        });
        let status = self.status.as_ref().filter(|(_, at)| at.elapsed() < Duration::from_secs(3)).map(|s| s.0.clone());
        let mut path = vec!["SA CO-OP".to_string()];
        let mut l = &self.root;
        for &i in &self.stack {
            path.push(l[i].label.clone());
            if let Kind::Sub(items) = &l[i].kind {
                l = items;
            }
        }
        let title = if path.len() > 1 { path.pop().unwrap_or_default() } else { "Mod menu".to_string() };
        View { title, crumbs: path.join("  /  "), rows: rows.collect(), first, count: list.len(), cursor: self.cursor, status }
    }
}

fn build(peds: &[(u16, String)], clothes: &[(u8, String, String, String)], skins: &[String]) -> Vec<Item> {
    // ---- player
    let mut custom: Vec<Item> = skins.iter().map(|n| act(n, Action::CustomSkin(n.clone()))).collect();
    if custom.is_empty() {
        custom.push(act("None installed", Action::Noop));
    }
    let mut skins = vec![act("CJ", Action::Skin(0))];
    skins.extend(peds.iter().filter(|(id, _)| *id != 0).map(|(id, name)| act(&format!("{id} {name}"), Action::Skin(*id))));
    let player = sub(
        "Player",
        vec![
            act("Heal", Action::Heal),
            act("Full armour", Action::Armour),
            act("+$10,000", Action::Money(10_000)),
            Item { label: "God mode".into(), kind: Kind::ToggleGod },
            sub("Change skin", skins),
            sub("Custom skins", custom),
        ],
    );

    // ---- super powers
    let powers = sub(
        "Super powers",
        vec![
            Item { label: "Super powers".into(), kind: Kind::TogglePowers },
            act("1 fly/land", Action::Noop),
            act("Space up, Shift down", Action::Noop),
            act("2 energy blast", Action::Noop),
            act("3 hold: charge aura", Action::Noop),
            act("4 dash forward", Action::Noop),
            act("Sprint: super speed", Action::Noop),
            act("Jump: super jump", Action::Noop),
        ],
    );

    // ---- clothes (CJ only), grouped by body part
    let mut parts: Vec<(u8, Vec<Item>)> = vec![];
    for (part, label, texture, model) in clothes {
        let item = act(label, Action::Cloth { body_part: *part, texture: texture.clone(), model: model.clone() });
        match parts.iter_mut().find(|(p, _)| p == part) {
            Some((_, v)) => v.push(item),
            None => parts.push((*part, vec![item])),
        }
    }
    let mut clothes_menu: Vec<Item> = parts.into_iter().map(|(p, items)| sub(gamedata::body_part_name(p), items)).collect();
    clothes_menu.push(act("Reset to default", Action::ClothesReset));

    // ---- weapons
    let w = |name: &str, ty: u8, model: u16| act(name, Action::Weapon { ty, model });
    let weapons = sub(
        "Weapons",
        vec![
            sub("Melee", vec![w("Brass knuckles", 1, 331), w("Golf club", 2, 333), w("Nightstick", 3, 334), w("Knife", 4, 335), w("Baseball bat", 5, 336), w("Shovel", 6, 337), w("Pool cue", 7, 338), w("Katana", 8, 339), w("Chainsaw", 9, 341), w("Flowers", 14, 325), w("Cane", 15, 326)]),
            sub("Pistols", vec![w("9mm", 22, 346), w("Silenced 9mm", 23, 347), w("Desert Eagle", 24, 348)]),
            sub("Shotguns", vec![w("Shotgun", 25, 349), w("Sawn-off", 26, 350), w("Combat shotgun", 27, 351)]),
            sub("SMGs", vec![w("Micro SMG", 28, 352), w("MP5", 29, 353), w("Tec-9", 32, 372)]),
            sub("Rifles", vec![w("AK-47", 30, 355), w("M4", 31, 356), w("Country rifle", 33, 357), w("Sniper rifle", 34, 358)]),
            sub("Heavy", vec![w("Rocket launcher", 35, 359), w("Heat-seeker", 36, 360), w("Flamethrower", 37, 361), w("Minigun", 38, 362)]),
            sub("Thrown", vec![w("Grenades", 16, 342), w("Tear gas", 17, 343), w("Molotovs", 18, 344), w("Satchel charges", 39, 363)]),
            sub("Other", vec![w("Spray can", 41, 365), w("Fire extinguisher", 42, 366), w("Camera", 43, 367), w("Night vision", 44, 368), w("Thermal goggles", 45, 369), w("Parachute", 46, 371)]),
            act("Remove all weapons", Action::RemoveWeapons),
        ],
    );

    // ---- vehicles
    let vl = |list: &[(u16, &str)]| list.iter().map(|(id, n)| act(n, Action::Vehicle(*id))).collect::<Vec<_>>();
    let vehicles = sub(
        "Vehicles",
        vec![
            sub("Cars", vl(&[(400, "Landstalker"), (401, "Bravura"), (405, "Sentinel"), (410, "Manana"), (412, "Voodoo"), (419, "Esperanto"), (421, "Washington"), (426, "Premier"), (445, "Admiral"), (466, "Glendale"), (467, "Oceanic"), (474, "Hermes"), (475, "Sabre"), (492, "Greenwood"), (507, "Elegant"), (517, "Majestic"), (518, "Buccaneer"), (527, "Cadrona"), (534, "Remington"), (535, "Slamvan"), (536, "Blade"), (540, "Vincent"), (542, "Clover"), (546, "Intruder"), (547, "Primo"), (549, "Tampa"), (550, "Sunrise"), (551, "Merit"), (560, "Sultan"), (562, "Elegy"), (565, "Flash"), (566, "Tahoma"), (567, "Savanna"), (575, "Broadway"), (576, "Tornado"), (580, "Stafford"), (585, "Emperor"), (600, "Picador")])),
            sub("Sports", vl(&[(402, "Buffalo"), (411, "Infernus"), (415, "Cheetah"), (429, "Banshee"), (451, "Turismo"), (477, "ZR-350"), (480, "Comet"), (494, "Hotring Racer"), (496, "Blista Compact"), (506, "Super GT"), (541, "Bullet"), (555, "Windsor"), (558, "Uranus"), (559, "Jester"), (587, "Euros"), (589, "Club"), (602, "Alpha"), (603, "Phoenix")])),
            sub("Bikes", vl(&[(448, "Pizzaboy"), (461, "PCJ-600"), (462, "Faggio"), (463, "Freeway"), (468, "Sanchez"), (471, "Quad"), (481, "BMX"), (509, "Bike"), (510, "Mountain bike"), (521, "FCR-900"), (522, "NRG-500"), (581, "BF-400"), (586, "Wayfarer")])),
            sub("Vans & trucks", vl(&[(403, "Linerunner"), (406, "Dumper"), (413, "Pony"), (414, "Mule"), (422, "Bobcat"), (440, "Rumpo"), (443, "Packer"), (455, "Flatbed"), (456, "Yankee"), (478, "Walton"), (482, "Burrito"), (489, "Rancher"), (495, "Sandking"), (498, "Boxville"), (499, "Benson"), (500, "Mesa"), (508, "Journey"), (515, "Roadtrain"), (543, "Sadler"), (554, "Yosemite"), (556, "Monster truck"), (573, "Dune"), (579, "Huntley")])),
            sub("Emergency", vl(&[(407, "Fire truck"), (416, "Ambulance"), (427, "Enforcer"), (428, "Securicar"), (432, "Rhino"), (433, "Barracks"), (470, "Patriot"), (490, "FBI Rancher"), (523, "HPV1000"), (528, "FBI Truck"), (596, "Police LS"), (597, "Police SF"), (598, "Police LV"), (599, "Police Ranger"), (601, "S.W.A.T.")])),
            sub("Aircraft", vl(&[(417, "Leviathan"), (425, "Hunter"), (447, "Seasparrow"), (460, "Skimmer"), (469, "Sparrow"), (476, "Rustler"), (487, "Maverick"), (488, "News chopper"), (497, "Police Maverick"), (511, "Beagle"), (512, "Cropduster"), (513, "Stuntplane"), (519, "Shamal"), (520, "Hydra"), (548, "Cargobob"), (553, "Nevada"), (563, "Raindance"), (593, "Dodo")])),
            sub("Boats", vl(&[(430, "Predator"), (446, "Squalo"), (452, "Speeder"), (453, "Reefer"), (454, "Tropic"), (472, "Coastguard"), (473, "Dinghy"), (484, "Marquis"), (493, "Jetmax"), (595, "Launch")])),
            sub("Fun", vl(&[(408, "Trashmaster"), (409, "Stretch"), (420, "Taxi"), (423, "Mr Whoopee"), (424, "BF Injection"), (431, "Bus"), (434, "Hotknife"), (437, "Coach"), (442, "Romero"), (444, "Monster"), (457, "Caddy"), (483, "Camper"), (486, "Dozer"), (504, "Bloodring Banger"), (525, "Tow truck"), (530, "Forklift"), (531, "Tractor"), (532, "Combine"), (539, "Vortex"), (545, "Hustler"), (568, "Bandito"), (571, "Kart"), (572, "Mower"), (574, "Sweeper"), (588, "Hotdog")])),
            act("Repair my vehicle", Action::Repair),
            act("Flip my vehicle", Action::Flip),
        ]
        .into_iter()
        .chain(spawn_switches())
        .collect(),
    );

    // ---- peds
    let p = |name: &str, model: u16, bodyguard: bool| act(name, Action::Ped { model, bodyguard });
    let spawn = sub(
        "Spawn people",
        vec![
            sub("Bodyguards (follow you)", vec![p("Grove: Sweet's crew", 105, true), p("Grove: OG", 106, true), p("Grove: young", 107, true), p("Cop", 280, true), p("SWAT", 285, true), p("Army", 287, true)]),
            sub("Gangs", vec![p("Ballas 1", 102, false), p("Ballas 2", 103, false), p("Ballas 3", 104, false), p("Vagos 1", 108, false), p("Vagos 2", 109, false), p("Vagos 3", 110, false), p("Aztecas 1", 114, false), p("Aztecas 2", 115, false), p("Triads", 117, false), p("Da Nang", 121, false)]),
            sub("Civilians", vec![p("Beach woman", 138, false), p("Business man", 17, false), p("Street guy", 7, false), p("Old man", 94, false), p("Hippie", 72, false), p("Jogger", 96, false), p("Clown", 264, false), p("Elvis", 82, false)]),
        ],
    );

    let mut weather = vec![];
    for (id, name) in [(0, "Sunny"), (4, "Cloudy"), (8, "Rain"), (9, "Fog"), (11, "Heatwave"), (16, "Rainy LS"), (19, "Sandstorm")] {
        weather.push(act(name, Action::Weather(id)));
    }
    let world = sub(
        "World (everyone)",
        vec![
            sub("Time", [(6u8, "Morning 06:00"), (12, "Noon 12:00"), (18, "Evening 18:00"), (21, "Night 21:00"), (0, "Midnight 00:00")].iter().map(|(h, n)| act(n, Action::Time(*h))).collect()),
            sub("Weather", weather),
            act("Save game (F5)", Action::SaveGame),
        ],
    );

    vec![player, powers, sub("Clothes (CJ)", clothes_menu), weapons, vehicles, sub(TUNING_LABEL, tuning_items(None)), sub(HANDLING_LABEL, handling_items(None)), sub(GARAGE_LABEL, garage_items(&[], false)), sub(SETS_LABEL, vec![act("Nothing saved", Action::Noop)]), spawn, world]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn navigate_and_pick_weapon() {
        let mut m = Menu::new(&[(7, "MALE01".into())], &[(0, "Grey vest".into(), "vestgrey".into(), "vest".into())], &[]);
        let key = Cell::new(0i32);
        let press = |m: &mut Menu, k: i32| {
            key.set(k);
            let a = m.tick(&|v| v == key.get());
            key.set(0);
            m.tick(&|_| false);
            a
        };
        press(&mut m, VK_F7);
        assert!(m.open);
        press(&mut m, VK_DOWN); // Powers
        press(&mut m, VK_DOWN); // Clothes
        press(&mut m, VK_DOWN); // Weapons
        press(&mut m, VK_RETURN);
        press(&mut m, VK_DOWN); // Pistols
        press(&mut m, VK_RETURN);
        press(&mut m, VK_DOWN); // Silenced
        press(&mut m, VK_DOWN); // Deagle
        let a = press(&mut m, VK_RETURN);
        assert!(matches!(a, Some(Action::Weapon { ty: 24, model: 348 })), "{a:?}");
        let v = m.view();
        assert_eq!((v.title.as_str(), v.crumbs.as_str(), v.cursor), ("Pistols", "SA CO-OP  /  Weapons", 2));
        press(&mut m, VK_BACK);
        press(&mut m, VK_BACK);
        press(&mut m, VK_BACK);
        assert!(!m.open);
    }

    #[test]
    fn tuning_pages_fit_and_produce_actions() {
        let Some(root) = gamedata::GameInstall::guess() else { return };
        let data = gamedata::GameInstall::new(root).tuning().unwrap();
        let tuning = protocol::Tuning { parts: vec![1010], ..Default::default() };
        let view = TuneView { car_label: "sultan".into(), parts: data.parts_for("sultan"), colours: &data.colours, paintjobs: 3, wheels: 3, tuning: &tuning, colors: [3, 1] };
        let mut m = Menu::new(&[], &[], &[]);
        m.set_tuning(tuning_items(Some(&view)));
        fn walk(m: &mut Menu, depth: usize, actions: &mut usize) {
            let n = m.list().len();
            for c in 0..n {
                m.cursor = c;
                check(m);
                match &m.list()[c].kind {
                    Kind::Sub(_) if depth < 4 => {
                        m.stack.push(c);
                        walk(m, depth + 1, actions);
                        m.stack.pop();
                    }
                    Kind::Act(_) => *actions += 1,
                    _ => {}
                }
            }
        }
        let tune_idx = m.root.iter().position(|i| i.label == TUNING_LABEL).unwrap();
        m.stack.push(tune_idx);
        let mut actions = 0;
        walk(&mut m, 1, &mut actions);
        assert!(actions > 280, "{actions}"); // parts + 2x127 colours + paint jobs + performance
        // nitro page shows the installed 10x
        let text: Vec<String> = match &m.root[tune_idx].kind {
            Kind::Sub(items) => items.iter().map(|i| i.label.clone()).collect(),
            _ => vec![],
        };
        assert!(text.iter().any(|l| l == "Nitro (1)"), "{text:?}");
        // a page rebuilt for a different car never leaves the cursor dangling
        m.stack = vec![tune_idx, 3, 2];
        m.set_tuning(tuning_items(None));
        check(&m);
    }

    #[test]
    fn sliders_move_and_dont_leave_the_page() {
        let Some(root) = gamedata::GameInstall::guess() else { return };
        let std = gamedata::handling::stock(std::path::Path::new(&root)).remove("INFERNUS").unwrap();
        let mut m = Menu::new(&[], &[], &[]);
        m.set_page(HANDLING_LABEL, handling_items(Some(("infernus", &std, &std))));
        m.open = true;
        m.stack = vec![m.root.iter().position(|i| i.label == HANDLING_LABEL).unwrap(), 2];
        assert_eq!(m.view().title, "Engine");
        check(&m);
        for (k, want) in [(VK_LEFT, Some(false)), (VK_RIGHT, Some(true)), (VK_RETURN, None)] {
            let a = m.tick(&|v| v == k);
            assert!(matches!(a, Some(Action::HandlingMove(0, 0, w)) if w == want), "{a:?}");
            m.tick(&|_| false);
        }
        assert_eq!(m.stack.len(), 2);
        m.cursor = 4; // a tick box: left still goes back
        m.tick(&|v| v == VK_LEFT);
        assert_eq!(m.stack.len(), 1);
    }

    fn check(m: &Menu) {
        let v = m.view();
        assert!(!v.rows.is_empty() && v.rows.len() <= WINDOW && v.count >= v.rows.len());
        assert!((v.first..v.first + v.rows.len()).contains(&v.cursor));
        assert!(v.rows.iter().all(|r| !r.label.is_empty() && !r.label.starts_with('[')));
        // fits the panel
        assert!(v.title.len() <= 30 && v.rows.iter().all(|r| r.label.len() <= 36), "{}", v.title);
    }

    #[test]
    fn every_page_fits() {
        let peds: Vec<(u16, String)> = (1..300).map(|i| (i, format!("PEDMODELNAME{i}"))).collect();
        let m = Menu::new(&peds, &[], &["goku".to_string()]);
        fn walk(m: &mut Menu, depth: usize) {
            let n = m.list().len();
            for c in 0..n {
                m.cursor = c;
                check(m);
                if depth < 3 && matches!(m.list()[c].kind, Kind::Sub(_)) {
                    m.stack.push(c);
                    walk(m, depth + 1);
                    m.stack.pop();
                }
            }
        }
        let mut m = m;
        walk(&mut m, 0);
    }
}
