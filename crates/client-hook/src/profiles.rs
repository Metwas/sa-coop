//! Saved weapon sets and outfits: `<game>/sa-coop/profiles.json`.

use crate::menu::{act, sub, Action, Item};
use protocol::Appearance;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct WeaponSet {
    pub name: String,
    /// (type, ammo)
    pub weapons: Vec<(u8, u32)>,
    /// the one in hand
    #[serde(default)]
    pub held: u8,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Outfit {
    pub name: String,
    pub look: Appearance,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Profiles {
    #[serde(default)]
    pub weapons: Vec<WeaponSet>,
    #[serde(default)]
    pub outfits: Vec<Outfit>,
}

/// type, model, name
const WEAPONS: [(u8, u16, &str); 43] = [
    (1, 331, "Brass knuckles"), (2, 333, "Golf club"), (3, 334, "Nightstick"), (4, 335, "Knife"), (5, 336, "Baseball bat"),
    (6, 337, "Shovel"), (7, 338, "Pool cue"), (8, 339, "Katana"), (9, 341, "Chainsaw"), (10, 321, "Purple toy"),
    (11, 322, "White toy"), (12, 323, "Long toy"), (13, 324, "Silver toy"), (14, 325, "Flowers"), (15, 326, "Cane"),
    (16, 342, "Grenades"), (17, 343, "Tear gas"), (18, 344, "Molotovs"), (22, 346, "9mm"), (23, 347, "Silenced 9mm"),
    (24, 348, "Desert Eagle"), (25, 349, "Shotgun"), (26, 350, "Sawn-off"), (27, 351, "Combat shotgun"), (28, 352, "Micro SMG"),
    (29, 353, "MP5"), (30, 355, "AK-47"), (31, 356, "M4"), (32, 372, "Tec-9"), (33, 357, "Country rifle"),
    (34, 358, "Sniper rifle"), (35, 359, "Rocket launcher"), (36, 360, "Heat-seeker"), (37, 361, "Flamethrower"), (38, 362, "Minigun"),
    (39, 363, "Satchel charges"), (40, 364, "Detonator"), (41, 365, "Spray can"), (42, 366, "Fire extinguisher"), (43, 367, "Camera"),
    (44, 368, "Night vision"), (45, 369, "Thermal goggles"), (46, 371, "Parachute"),
];

/// (model, name) of a weapon that can be given.
pub fn weapon(ty: u8) -> Option<(u16, &'static str)> {
    WEAPONS.iter().find(|w| w.0 == ty).map(|w| (w.1, w.2))
}

/// Fired or thrown, so it needs ammo.
pub fn uses_ammo(ty: u8) -> bool {
    (16..=43).contains(&ty) && ty != 40
}

/// Something like "Set 2" that isn't taken.
pub fn free_name<'a>(base: &str, numbered: bool, taken: impl Iterator<Item = &'a str> + Clone) -> String {
    let base: String = base.chars().filter(|c| c.is_ascii_graphic() || *c == ' ').take(20).collect();
    let base = if base.trim().is_empty() { "Outfit" } else { base.trim() };
    (1..).map(|n| if n == 1 && !numbered { base.to_string() } else { format!("{base} {n}") }).find(|n| !taken.clone().any(|t| t.eq_ignore_ascii_case(n))).unwrap_or_default()
}

pub fn items(p: Option<&Profiles>) -> Vec<Item> {
    let Some(p) = p else { return vec![act("profiles.json can't be read", Action::Noop)] };
    let sure = |a: Action| sub("Delete", vec![act("Yes, delete it", a)]);
    let mut sets = vec![act("Save my weapons", Action::WeaponsSave(None))];
    for (i, s) in p.weapons.iter().enumerate() {
        let mut page = vec![act("Use this set", Action::WeaponsUse(i)), act("Replace with my weapons", Action::WeaponsSave(Some(i))), sure(Action::WeaponsDelete(i))];
        for (ty, ammo) in &s.weapons {
            let name = weapon(*ty).map_or("?", |w| w.1);
            page.push(act(&if uses_ammo(*ty) { format!("{name}: {ammo}") } else { name.to_string() }, Action::Noop));
        }
        sets.push(sub(&s.name, page));
    }
    let mut looks = vec![act("Save my outfit", Action::OutfitSave(None))];
    for (i, o) in p.outfits.iter().enumerate() {
        looks.push(sub(&o.name, vec![act("Wear this", Action::OutfitUse(i)), act("Replace with my outfit", Action::OutfitSave(Some(i))), sure(Action::OutfitDelete(i))]));
    }
    vec![sub("Weapon sets", sets), sub("Outfits", looks)]
}

fn file() -> Option<PathBuf> {
    crate::log::dir().map(|d| d.join("profiles.json"))
}

/// None: it's there but can't be read, so leave it alone.
pub fn load() -> Option<Profiles> {
    match std::fs::read(file()?) {
        Ok(b) => serde_json::from_slice(&b).ok(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(Profiles::default()),
        Err(_) => None,
    }
}

pub fn save(p: &Profiles) -> bool {
    let Some(file) = file() else { return false };
    let tmp = file.with_extension("json.tmp");
    let Ok(json) = serde_json::to_vec_pretty(p) else { return false };
    std::fs::write(&tmp, json).and_then(|_| std::fs::rename(&tmp, &file)).is_ok()
}
