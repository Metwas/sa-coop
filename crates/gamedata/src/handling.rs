//! Custom handling: how vehicles drive, as lines of the game's handling.cfg.
//!
//! The player's own are in `<game>/sa-coop/handling/`, one file per vehicle
//! (or whole handling.cfg files from mods). We merge them with the game's into
//! `sa-coop/handling.cfg`, which the in-game client has it read instead, again
//! whenever that changes. The game's own file doesn't change.

use crate::vehicle_mods::VehicleMod;
use crate::VehicleModel;
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub const DIR: &str = "sa-coop/handling";
pub const MERGED: &str = "sa-coop/handling.cfg";
const MAX_TEXT: u64 = 512 * 1024;

// columns of a line, after the name
pub const MASS: usize = 0;
pub const TURN_MASS: usize = 1;
pub const DRAG: usize = 2;
pub const CENTRE_Y: usize = 4;
pub const CENTRE_Z: usize = 5;
pub const GRIP: usize = 7;
pub const GRIP_SLIDE: usize = 8;
pub const GRIP_BIAS: usize = 9;
pub const GEARS: usize = 10;
pub const TOP_SPEED: usize = 11;
pub const ACCEL: usize = 12;
pub const INERTIA: usize = 13;
pub const DRIVE: usize = 14;
const FUEL: usize = 15;
pub const BRAKES: usize = 16;
pub const BRAKE_BIAS: usize = 17;
pub const STEERING: usize = 19;
pub const SPRING: usize = 20;
pub const DAMPING: usize = 21;
pub const BUMP_DAMPING: usize = 22;
pub const SUSP_UP: usize = 23;
pub const SUSP_DOWN: usize = 24;
pub const SUSP_BIAS: usize = 25;
pub const ANTI_DIVE: usize = 26;
pub const DAMAGE: usize = 28;
const MODEL_FLAGS: usize = 30;
pub const FLAGS: usize = 31;
const ANIM: usize = 34;
const COLUMNS: usize = 35;

pub const OFFROAD: u32 = 0x10_0000;

/// What a number may be: anything the game can live with, not just sensible.
const LIMITS: [(f32, f32); 30] = [
    (50.0, 100_000.0), (10.0, 10_000_000.0), (0.0, 200.0), (-3.0, 3.0), (-3.0, 3.0), (-3.0, 3.0), (5.0, 150.0), // body
    (-5.0, 10.0), (0.0, 50.0), (0.0, 1.0), // grip
    (1.0, 5.0), (5.0, 500.0), (0.1, 200.0), (0.5, 500.0), (0.0, 0.0), (0.0, 0.0), // engine
    (0.01, 60.0), (0.0, 1.0), (0.0, 1.0), (5.0, 80.0), // brakes, steering
    (0.05, 10.0), (0.0, 10.0), (0.0, 500.0), (-1.0, 15.0), (-3.0, 2.0), (0.0, 3.0), (0.0, 3.0), // suspension
    (0.0, 2.0), (0.0, 10.0), (0.0, 1_000_000.0),
];

#[derive(Clone, Debug, PartialEq)]
pub struct Handling {
    /// its name in handling.cfg
    pub id: String,
    cols: Vec<String>,
    /// lines for bikes (!), boats (%) and aircraft ($)
    extra: BTreeMap<char, Vec<String>>,
}

fn number(v: f32) -> String {
    let s = format!("{}", ((v as f64 * 1e4).round() / 1e4) as f32);
    if s.contains('.') { s } else { s + ".0" }
}

/// (kind of line, name, values)
fn split(line: &str) -> Option<(char, String, Vec<String>)> {
    let line = line.split(';').next()?.replace(',', " ");
    let mut t = line.split_whitespace();
    let first = t.next()?;
    let (kind, id, want) = match first.chars().next()? {
        '^' => return None,
        c @ ('!' | '%' | '$') => {
            let id = if first.len() > 1 { &first[1..] } else { t.next()? };
            (c, id, match c { '!' => 15, '%' => 14, _ => 21 })
        }
        _ => (' ', first, COLUMNS),
    };
    let cols: Vec<String> = t.map(str::to_string).collect();
    (cols.len() == want && id.len() <= 14 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')).then(|| (kind, id.to_ascii_uppercase(), cols))
}

/// Every vehicle in a handling.cfg. Those with no main line are left out.
pub fn parse(text: &str) -> BTreeMap<String, Handling> {
    let mut out = BTreeMap::new();
    let mut extras = vec![];
    for line in text.lines() {
        match split(line) {
            Some((' ', id, cols)) => {
                out.insert(id.clone(), Handling { id, cols, extra: BTreeMap::new() });
            }
            Some(e) => extras.push(e),
            None => {}
        }
    }
    for (kind, id, cols) in extras {
        if let Some(h) = out.get_mut(&id) {
            h.extra.insert(kind, cols);
        }
    }
    out
}

impl Handling {
    pub fn get(&self, col: usize) -> f32 {
        self.cols[col].parse().unwrap_or(0.0)
    }
    pub fn set(&mut self, col: usize, v: f32) {
        self.cols[col] = if col == GEARS { format!("{}", v.round() as u32) } else { number(v) };
    }
    /// F, R or 4
    pub fn drive(&self) -> &str {
        &self.cols[DRIVE]
    }
    pub fn set_drive(&mut self, d: &str) {
        self.cols[DRIVE] = d.to_string();
    }
    pub fn flags(&self) -> u32 {
        u32::from_str_radix(&self.cols[FLAGS], 16).unwrap_or(0)
    }
    pub fn set_flag(&mut self, flag: u32, on: bool) {
        let f = if on { self.flags() | flag } else { self.flags() & !flag };
        self.cols[FLAGS] = format!("{f:X}");
    }

    /// Drives the same (however the numbers are written).
    pub fn same(&self, o: &Handling) -> bool {
        let eq = |a: &Vec<String>, b: &Vec<String>| {
            a.len() == b.len()
                && a.iter().zip(b).all(|(a, b)| match (a.parse::<f32>(), b.parse::<f32>()) {
                    (Ok(x), Ok(y)) => (x - y).abs() < 0.00005,
                    _ => a.eq_ignore_ascii_case(b),
                })
        };
        eq(&self.cols[..MODEL_FLAGS].to_vec(), &o.cols[..MODEL_FLAGS].to_vec())
            && eq(&self.cols[FLAGS + 1..].to_vec(), &o.cols[FLAGS + 1..].to_vec())
            && self.flags() == o.flags()
            && u32::from_str_radix(&self.cols[MODEL_FLAGS], 16) == u32::from_str_radix(&o.cols[MODEL_FLAGS], 16)
            && self.extra.len() == o.extra.len()
            && self.extra.iter().all(|(k, v)| o.extra.get(k).is_some_and(|w| eq(v, w)))
    }

    /// With anything that could upset the game put right. `stock` is the
    /// game's own for this vehicle.
    fn made_safe(&self, stock: &Handling) -> Handling {
        let mut out = stock.clone();
        for (i, (lo, hi)) in LIMITS.iter().enumerate() {
            match i {
                DRIVE if ["F", "R", "4"].contains(&self.cols[i].to_ascii_uppercase().as_str()) => out.cols[i] = self.cols[i].to_ascii_uppercase(),
                FUEL if ["P", "D", "E"].contains(&self.cols[i].to_ascii_uppercase().as_str()) => out.cols[i] = self.cols[i].to_ascii_uppercase(),
                DRIVE | FUEL => {}
                _ => {
                    if let Some(v) = self.cols[i].parse::<f32>().ok().filter(|v| v.is_finite()) {
                        let v = v.clamp(*lo, *hi);
                        // whole-number columns: submersion, gears, ABS, price
                        out.cols[i] = if [6, GEARS, 18, 29].contains(&i) { format!("{}", v.round() as i32) } else { number(v) };
                    }
                }
            }
        }
        // (some of the game's boats are like that)
        if stock.get(SUSP_UP) > stock.get(SUSP_DOWN) + 0.02 && (out.get(SUSP_UP) - out.get(SUSP_DOWN)).abs() < 0.02 {
            out.set(SUSP_UP, out.get(SUSP_DOWN) + 0.02);
        }
        if let Ok(f) = u32::from_str_radix(&self.cols[MODEL_FLAGS], 16) {
            // it's still a bike, plane, ... if it was one
            let kind = u32::from_str_radix(&stock.cols[MODEL_FLAGS], 16).unwrap_or(0) & 0x0F00_0000;
            out.cols[MODEL_FLAGS] = format!("{:X}", f & !0x0F00_0000 | kind);
        }
        if u32::from_str_radix(&self.cols[FLAGS], 16).is_ok() {
            out.cols[FLAGS] = self.cols[FLAGS].clone();
        }
        for (i, most) in [(32, 3), (33, 3), (ANIM, 29)] {
            if self.cols[i].parse::<u8>().is_ok_and(|v| v <= most) {
                out.cols[i] = self.cols[i].clone();
            }
        }
        for (k, v) in &mut out.extra {
            for (new, old) in self.extra.get(k).into_iter().flatten().zip(v) {
                if let Some(n) = new.parse::<f32>().ok().filter(|n| n.is_finite() && n.abs() <= 1000.0) {
                    *old = format!("{n}");
                }
            }
        }
        out
    }

    /// As lines of a handling.cfg.
    pub fn text(&self) -> String {
        let mut s = format!("{} {}\r\n", self.id, self.cols.join(" "));
        for (k, v) in &self.extra {
            s += &format!("{k} {} {}\r\n", self.id, v.join(" "));
        }
        s
    }
}

fn read(p: &Path) -> Option<String> {
    if p.metadata().ok()?.len() > MAX_TEXT {
        return None;
    }
    Some(String::from_utf8_lossy(&fs::read(p).ok()?).into_owned())
}

/// The game's own.
pub fn stock(root: &Path) -> BTreeMap<String, Handling> {
    read(&root.join("data/handling.cfg")).map(|t| parse(&t)).unwrap_or_default()
}

pub type All = BTreeMap<String, Handling>;

/// What's in `text` that differs from the game's. Lines for vehicles the game
/// hasn't got are for `only`, if that's the only line there is.
fn changes(text: &str, stock: &All, only: Option<&str>) -> All {
    let mut found = parse(text);
    if let (1, Some(id)) = (found.len(), only) {
        let mut h = found.pop_first().map(|f| f.1).filter(|_| stock.contains_key(id));
        if let Some(h) = h.as_mut().filter(|h| !stock.contains_key(&h.id)) {
            h.id = id.to_string();
        }
        found = h.into_iter().map(|h| (h.id.clone(), h)).collect();
    }
    let safe = found.into_values().filter_map(|h| {
        let s = stock.get(&h.id)?;
        let mut h = h;
        // a file may leave out the bike and aircraft lines
        for (k, v) in &s.extra {
            h.extra.entry(*k).or_insert_with(|| v.clone());
        }
        let h = h.made_safe(s);
        (!h.same(s)).then_some(h)
    });
    safe.map(|h| (h.id.clone(), h)).collect()
}

fn own_file(root: &Path, id: &str) -> PathBuf {
    root.join(DIR).join(format!("{id}.cfg"))
}

/// Files in a folder that could hold handling lines.
fn texts_in(dir: &Path) -> Vec<PathBuf> {
    let files = fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path());
    let mut out: Vec<PathBuf> = files.filter(|p| p.is_file() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("cfg") || e.eq_ignore_ascii_case("txt"))).collect();
    out.sort();
    out
}

/// The player's own: what they've saved, and what came with their mods.
pub fn own(root: &Path, stock: &All, mods: &[VehicleMod], vehicles: &[VehicleModel]) -> All {
    let mut out = All::new();
    for t in crate::mods::handling(&crate::mods::scan(root)).iter().filter_map(|p| read(p)) {
        out.extend(changes(&t, stock, None));
    }
    for m in mods.iter().filter(|m| m.usable() && m.shared_by.is_none()) {
        let Some(v) = vehicles.iter().find(|v| m.replaces.as_ref().is_some_and(|r| r.eq_ignore_ascii_case(&v.name))) else { continue };
        let Some(dir) = m.sound_folder(root) else { continue };
        let id = v.handling.to_ascii_uppercase();
        for t in texts_in(&dir).iter().filter_map(|p| read(p)) {
            out.extend(changes(&t, stock, Some(&id)).remove(&id).map(|h| (id.clone(), h)));
        }
    }
    let files = texts_in(&root.join(DIR));
    // one vehicle's own file beats one that happens to mention it
    let is_own = |p: &PathBuf| p.file_stem().is_some_and(|s| stock.contains_key(&*s.to_string_lossy()));
    for p in files.iter().filter(|p| !is_own(p)).chain(files.iter().filter(|p| is_own(p))) {
        let name = p.file_stem().map(|s| s.to_string_lossy().into_owned());
        if let Some(t) = read(p) {
            // saved as standard: that beats a mod's
            if let Some(id) = name.filter(|_| is_own(p)) {
                out.remove(&id);
            }
            out.extend(changes(&t, stock, None));
        }
    }
    out
}

/// To send to other players, if there's anything.
pub fn to_share(root: &Path, mods: &[VehicleMod], vehicles: &[VehicleModel]) -> Option<String> {
    let own = own(root, &stock(root), mods, vehicles);
    (!own.is_empty()).then(|| own.values().map(Handling::text).collect())
}

/// Everything to use in the game: other players', then the player's own.
pub fn all(root: &Path, stock: &All, mods: &[VehicleMod], vehicles: &[VehicleModel]) -> All {
    let mut out = All::new();
    for s in crate::shared::load(root).into_iter().filter_map(|s| s.package.handling(root)) {
        out.extend(read(&s).map(|t| changes(&t, stock, None)).unwrap_or_default());
    }
    out.extend(own(root, stock, mods, vehicles));
    out
}

/// Save one vehicle's.
pub fn save(root: &Path, h: &Handling) -> io::Result<()> {
    write(&own_file(root, &h.id), &h.text())
}

/// Back to what it would be without a saved one.
pub fn remove(root: &Path, id: &str) -> io::Result<()> {
    match fs::remove_file(own_file(root, id)) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

fn write(file: &Path, text: &str) -> io::Result<()> {
    let tmp = file.with_extension("new");
    fs::create_dir_all(file.parent().unwrap_or(file))?;
    fs::write(&tmp, text)?;
    fs::rename(&tmp, file)
}

/// Take in someone's handling file. Returns the vehicles it changed. `current`:
/// what a lone line for an unknown vehicle is meant for.
pub fn import(root: &Path, stock: &All, text: &str, current: Option<&str>) -> Result<Vec<String>, String> {
    if parse(text).is_empty() {
        return Err("no handling lines in there (they have a name and 35 values)".into());
    }
    let found = changes(text, stock, current);
    for h in found.values() {
        save(root, h).map_err(|e| e.to_string())?;
    }
    if found.is_empty() {
        return Err("nothing in there differs from the game's own handling".into());
    }
    Ok(found.into_keys().collect())
}

pub fn import_file(root: &Path, stock: &All, file: &Path, current: Option<&str>) -> Result<Vec<String>, String> {
    import(root, stock, &read(file).ok_or("that file can't be read")?, current)
}

fn merge(stock: &str, with: &All) -> String {
    let mut out = String::new();
    for line in stock.lines() {
        let ours = split(line).and_then(|(kind, id, _)| {
            let h = with.get(&id)?;
            match kind {
                ' ' => Some(format!("{id} {}", h.cols.join(" "))),
                k => Some(format!("{k} {id} {}", h.extra.get(&k)?.join(" "))),
            }
        });
        out += ours.as_deref().unwrap_or(line);
        out += "\r\n";
    }
    out
}

/// What the game's using for one vehicle.
pub fn in_use(root: &Path, stock: &All, id: &str) -> Option<Handling> {
    read(&root.join(MERGED)).and_then(|t| parse(&t).remove(id)).or_else(|| stock.get(id).cloned())
}

/// Change just one vehicle's in the file for the game.
pub fn use_now(root: &Path, h: &Handling) -> io::Result<()> {
    let file = root.join(MERGED);
    let text = read(&file).or_else(|| read(&root.join("data/handling.cfg"))).ok_or(io::ErrorKind::NotFound)?;
    write(&file, &merge(&text, &All::from([(h.id.clone(), h.clone())])))
}

/// Put everyone's into the file for the game. Fine while it's running.
pub fn install(root: &Path, mods: &[VehicleMod], vehicles: &[VehicleModel]) -> io::Result<usize> {
    let file = root.join(MERGED);
    let game = read(&root.join("data/handling.cfg")).unwrap_or_default();
    let with = all(root, &parse(&game), mods, vehicles);
    // (a running game needs to be told when there are none any more)
    if !with.is_empty() || file.exists() {
        let new = merge(&game, &with);
        if read(&file).as_ref() != Some(&new) {
            write(&file, &new)?;
        }
    }
    Ok(with.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::GameInstall;

    #[test]
    fn the_games_own_comes_through_unchanged() {
        let Some(game) = GameInstall::guess().map(GameInstall::new) else { return };
        let all = stock(&game.root);
        assert_eq!(all.len(), 210);
        for h in all.values() {
            let safe = h.made_safe(h);
            assert!(safe.same(h), "{}\n{}", safe.text(), h.text());
            assert!(parse(&h.text())[&h.id].same(h));
        }
        for v in game.vehicles().unwrap() {
            assert!(all.contains_key(&v.handling.to_ascii_uppercase()), "{} {}", v.name, v.handling);
        }
        assert!(changes(&read(&game.root.join("data/handling.cfg")).unwrap(), &all, None).is_empty());
        assert!(!all["DIRTBIKE"].extra.is_empty() || all.values().any(|h| h.extra.contains_key(&'!')));
    }

    #[test]
    fn saved_imported_and_merged() {
        let Some(game) = GameInstall::guess().map(GameInstall::new) else { return };
        let root = std::env::temp_dir().join(format!("sa-coop-hnd-{}", std::process::id()));
        fs::create_dir_all(root.join("data")).unwrap();
        fs::copy(game.root.join("data/handling.cfg"), root.join("data/handling.cfg")).unwrap();
        let list = game.vehicles().unwrap();
        let std = stock(&root);
        assert_eq!(install(&root, &[], &list).unwrap(), 0);
        assert!(!root.join(MERGED).exists());

        let mut h = std["INFERNUS"].clone();
        h.set(TOP_SPEED, 321.0);
        h.set_drive("R");
        h.set_flag(OFFROAD, true);
        save(&root, &h).unwrap();
        // a line for a car the game hasn't got goes to the one on show
        let mut elegy = std["ELEGY"].clone();
        elegy.set(GRIP, 1.1);
        let odd = elegy.text().replace("ELEGY", "SKYLINE").replacen(std["ELEGY"].cols[0].as_str(), "nan", 1).replacen(" 5 ", " 999 ", 1);
        assert_eq!(import(&root, &std, &odd, Some("ELEGY")).unwrap_or_default(), ["ELEGY"]);
        assert!(import(&root, &std, "hello", None).is_err());
        assert_eq!(install(&root, &[], &list).unwrap(), 2);
        let game_reads = parse(&read(&root.join(MERGED)).unwrap());
        assert_eq!(game_reads.len(), 210);
        assert!(game_reads["INFERNUS"].same(&h));
        assert_eq!(game_reads["ELEGY"].get(MASS), std["ELEGY"].get(MASS));
        assert!(game_reads["ELEGY"].get(GEARS) <= 5.0);
        let changed = game_reads.values().filter(|g| !g.same(&std[&g.id])).count();
        assert_eq!(changed, 2);

        for id in ["INFERNUS", "ELEGY"] {
            remove(&root, id).unwrap();
        }
        assert_eq!(install(&root, &[], &list).unwrap(), 0);
        assert!(parse(&read(&root.join(MERGED)).unwrap()).values().all(|g| g.same(&std[&g.id])));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn nasty_values_are_tamed() {
        let line = |v: &str| format!("INFERNUS {}", vec![v; 35].join(" "));
        let Some(game) = GameInstall::guess().map(GameInstall::new) else { return };
        let std = stock(&game.root);
        for v in ["nan", "inf", "-1e30", "0", "99999999999", "zz", "FFFFFFFF"] {
            for h in changes(&line(v), &std, None).into_values() {
                for (i, (lo, hi)) in LIMITS.iter().enumerate().filter(|(i, _)| *i != DRIVE && *i != FUEL) {
                    assert!((*lo..=*hi).contains(&h.get(i)) || i == SUSP_UP, "{v} {i}");
                }
                assert!((h.get(SUSP_UP) - h.get(SUSP_DOWN)).abs() > 0.01);
                assert!(["F", "R", "4"].contains(&h.drive()));
                assert_eq!(u32::from_str_radix(&h.cols[MODEL_FLAGS], 16).unwrap() & 0x0F00_0000, 0);
            }
        }
    }
}
