//! Custom vehicles: models the player drops into `<game>/sa-coop/vehicles/`,
//! each taking the place of one of the game's own.
//!
//! The chosen ones are packed into `sa-coop/vehicles.img`. The in-game client
//! has the game read that archive before its own, and the first copy of a file
//! wins. None of the game's files change; started without the mod, or with the
//! archive gone, it has its normal cars.

use crate::VehicleModel;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const DIR: &str = "sa-coop/vehicles";
pub const IMG: &str = "sa-coop/vehicles.img";
const CHOICES: &str = "sa-coop/vehicles.json";
/// Bigger files than this strain a 32-bit game from 2005.
const MAX_FILE: u64 = 40 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub struct VehicleMod {
    pub name: String,
    pub dff: PathBuf,
    pub txd: PathBuf,
    /// paint job textures that came with it (elegy1.txd ...)
    paintjobs: Vec<PathBuf>,
    /// vehicles.ide name of the vehicle it takes the place of
    pub replaces: Option<String>,
    pub enabled: bool,
    /// the player it came from, through the server
    pub shared_by: Option<String>,
    /// why it can't be used
    pub problem: Option<String>,
}

#[derive(Serialize, Deserialize, Clone)]
struct Choice {
    replaces: Option<String>,
    enabled: bool,
}

fn stem(p: &Path) -> String {
    p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

fn is(p: &Path, ext: &str) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext))
}

/// Models, textures, sounds and handling under `dir`.
fn files_in(dir: &Path, depth: u32, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let (p, Ok(ty)) = (e.path(), e.file_type()) else { continue };
        if ty.is_dir() && depth > 0 {
            files_in(&p, depth - 1, out);
        } else if ty.is_file() && ["dff", "txd", "wav", "cfg", "txt"].iter().any(|e| is(&p, e)) {
            out.push(p);
        }
    }
    out.sort();
}

/// Everything in the mods folder.
pub fn scan(root: &Path, vehicles: &[VehicleModel]) -> Vec<VehicleMod> {
    let dir = root.join(DIR);
    let choices: BTreeMap<String, Choice> = fs::read(root.join(CHOICES)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    // loose files, then one group per folder
    let mut groups: Vec<(Option<String>, Vec<PathBuf>)> = vec![(None, vec![])];
    files_in(&dir, 0, &mut groups[0].1);
    let mut folders: Vec<PathBuf> = fs::read_dir(&dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    folders.sort();
    for f in folders {
        let mut files = vec![];
        files_in(&f, 4, &mut files);
        groups.push((f.file_name().map(|n| n.to_string_lossy().into_owned()), files));
    }

    let mut out = vec![];
    for (folder, files) in groups {
        let dffs: Vec<&PathBuf> = files.iter().filter(|f| is(f, "dff")).collect();
        let txds: Vec<&PathBuf> = files.iter().filter(|f| is(f, "txd")).collect();
        for dff in &dffs {
            let s = stem(dff);
            let same = |t: &&&PathBuf| stem(t).eq_ignore_ascii_case(&s);
            let txd = txds.iter().find(|t| same(t) && t.parent() == dff.parent()).or_else(|| txds.iter().find(same));
            // a folder with one model and one texture file belongs together whatever they're called
            let txd = txd.or_else(|| txds.first().filter(|_| dffs.len() == 1 && txds.len() == 1));
            let mut name = match &folder {
                Some(f) if dffs.len() == 1 => f.clone(),
                Some(f) => format!("{f} / {s}"),
                None => s.clone(),
            };
            while out.iter().any(|m: &VehicleMod| m.name == name) {
                name.push('+');
            }
            let paintjobs = txds.iter().filter(|t| paintjob(&stem(t), &s).is_some()).map(|t| t.to_path_buf()).collect();
            let known = |n: &str| vehicles.iter().find(|v| v.name.eq_ignore_ascii_case(n));
            let guess = known(&s).map(|v| v.name.clone());
            let choice = choices.get(&name).cloned().unwrap_or(Choice { enabled: guess.is_some(), replaces: guess });
            let replaces = choice.replaces.filter(|r| known(r).is_some());
            let mut m = VehicleMod { name, dff: dff.to_path_buf(), txd: txd.map(|t| t.to_path_buf()).unwrap_or_default(), paintjobs, replaces, enabled: choice.enabled, shared_by: None, problem: None };
            m.check(vehicles);
            out.push(m);
        }
    }
    // after the player's own, which come first
    for s in crate::shared::load(root) {
        let p = &s.package;
        if !p.has_model() {
            continue; // just a sound
        }
        let Some(v) = vehicles.iter().find(|v| p.replaces.as_ref().is_some_and(|r| v.name.eq_ignore_ascii_case(r))) else { continue };
        let mut name = format!("{} ({})", p.name, s.from);
        while out.iter().any(|m: &VehicleMod| m.name == name) {
            name.push('+');
        }
        let enabled = choices.get(&name).is_none_or(|c| c.enabled);
        let mut m = VehicleMod { name, dff: p.dff(root), txd: p.txd(root), paintjobs: p.paintjobs(root), replaces: Some(v.name.clone()), enabled, shared_by: Some(s.from.clone()), problem: None };
        // someone else's file: don't let it take the launcher down
        let checked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| m.check(vehicles)));
        if checked.is_err() {
            m.problem = Some("the model file can't be read".into());
        }
        out.push(m);
    }
    out
}

/// "elegy2" is paint job '2' of "elegy".
fn paintjob(txd: &str, model: &str) -> Option<char> {
    let (t, m) = (txd.to_ascii_lowercase(), model.to_ascii_lowercase());
    let mut rest = t.strip_prefix(&m)?.chars();
    rest.next().filter(|c| c.is_ascii_digit() && rest.next().is_none())
}

impl VehicleMod {
    /// Re-examine the files (call after changing `replaces`).
    pub fn check(&mut self, vehicles: &[VehicleModel]) {
        let kind = self.replaces.as_ref().and_then(|r| vehicles.iter().find(|v| v.name.eq_ignore_ascii_case(r))).map_or("", |v| v.kind.as_str());
        self.problem = self.examine(kind).err();
    }

    fn examine(&self, kind: &str) -> Result<(), String> {
        if self.txd.as_os_str().is_empty() {
            return Err("no texture file (.txd) goes with this model".into());
        }
        for f in [&self.dff, &self.txd] {
            if fs::metadata(f).map_err(|e| e.to_string())?.len() > MAX_FILE {
                return Err("the files are too big for the game (over 40 MB)".into());
            }
        }
        crate::model::vehicle::check(&fs::read(&self.dff).map_err(|e| e.to_string())?, kind)?;
        if crate::model::parse_txd(&fs::read(&self.txd).map_err(|e| e.to_string())?).is_empty() {
            return Err("the texture file can't be read".into());
        }
        Ok(())
    }

    /// Its own paint jobs: (number from 0, file).
    pub fn paintjobs(&self) -> Vec<(u8, &Path)> {
        let s = stem(&self.dff);
        let n = |p: &PathBuf| paintjob(&stem(p), &s)?.to_digit(10)?.checked_sub(1);
        self.paintjobs.iter().filter_map(|p| Some((n(p)? as u8, p.as_path()))).collect()
    }

    /// Its engine sounds: those in its folder.
    pub fn wavs(&self, root: &Path) -> Vec<PathBuf> {
        match self.sound_folder(root) {
            Some(dir) => crate::sounds::wavs_in(&dir, 3),
            None => vec![],
        }
    }

    /// Where to put them (and its handling). None: not ours to change, or it has no folder.
    pub fn sound_folder(&self, root: &Path) -> Option<PathBuf> {
        let dir = self.dff.parent()?;
        (self.shared_by.is_none() && dir != root.join(DIR)).then(|| dir.to_path_buf())
    }

    /// Another player's mod's sounds.
    pub fn shared_sounds(&self) -> Option<PathBuf> {
        self.shared_by.as_ref()?;
        Some(self.dff.with_extension("snd")).filter(|p| p.exists())
    }

    pub fn usable(&self) -> bool {
        self.enabled && self.problem.is_none() && self.replaces.is_some()
    }
}

/// Remember the choices and pack the enabled mods for the game, which picks
/// them up when it next starts. Returns how many are in.
pub fn apply(root: &Path, mods: &[VehicleMod], vehicles: &[VehicleModel]) -> io::Result<usize> {
    let others = crate::mods::scan(root);
    crate::mods::install(root, &others)?;
    let n = pack(root, mods, vehicles, &others)?;
    crate::sounds::install(root, mods, vehicles)?;
    crate::handling::install(root, mods, vehicles)?;
    Ok(n)
}

fn pack(root: &Path, mods: &[VehicleMod], vehicles: &[VehicleModel], others: &[crate::mods::Mod]) -> io::Result<usize> {
    let choices: BTreeMap<&str, Choice> = mods.iter().map(|m| (m.name.as_str(), Choice { replaces: m.replaces.clone(), enabled: m.enabled })).collect();
    fs::create_dir_all(root.join(DIR))?;
    fs::write(root.join(CHOICES), serde_json::to_vec_pretty(&choices)?)?;

    let mut files = vec![];
    let mut taken = HashSet::new();
    for m in mods.iter().filter(|m| m.usable()) {
        let Some(v) = vehicles.iter().find(|v| m.replaces.as_ref().is_some_and(|r| v.name.eq_ignore_ascii_case(r))) else { continue };
        if !taken.insert(v.id) {
            continue; // another mod already has this vehicle
        }
        files.push((format!("{}.dff", v.name.to_ascii_lowercase()), fs::read(&m.dff)?));
        files.push((format!("{}.txd", v.txd.to_ascii_lowercase()), fs::read(&m.txd)?));
        for p in &m.paintjobs {
            if let Some(n) = paintjob(&stem(p), &stem(&m.dff)) {
                files.push((format!("{}{n}.txd", v.name.to_ascii_lowercase()), fs::read(p)?));
            }
        }
    }
    if root.join(crate::wheels::GAME_LIST).exists() {
        files.push((format!("{}.txd", crate::wheels::TXD), crate::wheels::txd()));
        files.extend(crate::wheels::ids().filter_map(|id| Some((format!("{}.dff", crate::wheels::name(id)), crate::wheels::dff(id)?))));
    }
    let names: HashSet<String> = files.iter().map(|f| f.0.clone()).collect();
    for (name, f) in crate::mods::packed(others, &names) {
        files.push((name, fs::read(f)?));
    }
    let img = root.join(IMG);
    if files.is_empty() {
        return match fs::remove_file(&img) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(0),
        };
    }
    // a game that's running keeps the file it opened
    let tmp = img.with_extension("img.new");
    crate::skins::write_img(&tmp, &files)?;
    fs::rename(&tmp, &img)?;
    Ok(taken.len())
}

/// Bring dropped files, folders or archives into the mods folder.
pub fn add(root: &Path, dropped: &[PathBuf]) -> Result<String, String> {
    let mut loose = vec![];
    let mut added = vec![];
    for p in dropped {
        if is(p, "dff") || is(p, "txd") || is(p, "wav") || is(p, "cfg") || is(p, "txt") {
            loose.push(p.clone());
        } else if p.is_dir() {
            let mut files = vec![];
            files_in(p, 4, &mut files);
            added.push(copy_in(root, &stem(p), &files)?);
        } else if ["zip", "7z", "rar"].iter().any(|e| is(p, e)) {
            let to = new_folder(&root.join(DIR), &stem(p))?;
            let mut files = vec![];
            let unpacked = unpack(p, &to);
            files_in(&to, 4, &mut files);
            if unpacked.is_err() || !files.iter().any(|f| is(f, "dff")) {
                let _ = fs::remove_dir_all(&to); // the folder we just made
                unpacked?;
                return Err(format!("{} has no vehicle model (.dff) in it", p.display()));
            }
            added.push(stem(&to));
        } else {
            return Err(format!("{} isn't a vehicle mod (.dff, .txd, .zip, .7z or .rar)", p.display()));
        }
    }
    if !loose.is_empty() {
        let name = loose.iter().find(|p| is(p, "dff")).map(|p| stem(p)).unwrap_or_default();
        added.push(copy_in(root, &name, &loose)?);
    }
    Ok(added.join(", "))
}

pub(crate) fn new_folder(dir: &Path, name: &str) -> Result<PathBuf, String> {
    let clean: String = name.chars().map(|c| if c.is_alphanumeric() || " -_()".contains(c) { c } else { '_' }).take(60).collect();
    let clean = if clean.trim().is_empty() { "vehicle" } else { clean.trim() };
    let to = (1..1000).map(|n| dir.join(if n == 1 { clean.to_string() } else { format!("{clean} {n}") })).find(|p| !p.exists()).ok_or("too many mods with that name")?;
    fs::create_dir_all(&to).map_err(|e| e.to_string())?;
    Ok(to)
}

fn copy_in(root: &Path, name: &str, files: &[PathBuf]) -> Result<String, String> {
    if !files.iter().any(|f| is(f, "dff")) {
        return Err("no vehicle model (.dff) there; drop the .dff and .txd together".into());
    }
    let to = new_folder(&root.join(DIR), name)?;
    for f in files {
        fs::copy(f, to.join(f.file_name().unwrap_or_default())).map_err(|e| format!("{}: {e}", f.display()))?;
    }
    Ok(stem(&to))
}

/// Take just the models, textures, sounds and handling out of an archive. Folder names inside it
/// are ignored, so nothing can land outside `to`.
fn unpack(archive: &Path, to: &Path) -> Result<(), String> {
    let archive = fs::canonicalize(archive).map_err(|e| e.to_string())?;
    let mut tries: Vec<Command> = vec![];
    let mut seven = Command::new("7z");
    seven.args(["e", "-y", "-aou", "-r", "-p-"]).arg(format!("-o{}", to.display())).arg("--").arg(&archive).args(["*.dff", "*.txd", "*.wav", "*.cfg", "*.txt", "*.DFF", "*.TXD", "*.WAV", "*.CFG", "*.TXT"]);
    if is(&archive, "zip") {
        let mut c = Command::new("unzip");
        c.args(["-q", "-o", "-j", "-C"]).arg(&archive).args(["*.dff", "*.txd", "*.wav", "*.cfg", "*.txt", "-d"]).arg(to);
        tries.push(c);
    }
    if is(&archive, "rar") {
        let mut c = Command::new("unrar");
        c.args(["e", "-y", "-inul", "-p-", "--"]).arg(&archive).args(["*.dff", "*.txd", "*.wav", "*.cfg", "*.txt"]).arg(format!("{}/", to.display()));
        tries.push(c);
    }
    tries.push(seven);
    let mut ran = false;
    for mut c in tries {
        // judged by what came out: these tools also "fail" over harmless warnings
        ran |= c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status().is_ok();
        let mut files = vec![];
        files_in(to, 0, &mut files);
        if files.iter().any(|f| is(f, "dff")) {
            return Ok(());
        }
    }
    if ran {
        Err(format!("couldn't find a vehicle model in {}", archive.display()))
    } else {
        Err("no program to open that archive: install 7-Zip (sudo apt install 7zip), or unpack it yourself and drop the .dff and .txd".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{vehicle::Showroom, Img};
    use crate::GameInstall;

    #[test]
    fn paintjob_names() {
        assert_eq!(paintjob("Elegy2", "elegy"), Some('2'));
        assert_eq!(paintjob("elegy", "elegy"), None);
        assert_eq!(paintjob("elegy12", "elegy"), None);
    }

    /// Drop in, pick a target, pack, switch off - with stock files as the "mods".
    #[test]
    fn whole_round_trip() {
        let Some(game) = GameInstall::guess().map(GameInstall::new) else { return };
        let (Ok(mut room), Ok(list)) = (Showroom::open(&game), game.vehicles()) else { return };
        let tmp = std::env::temp_dir().join(format!("sa-coop-veh-{}", std::process::id()));
        let (root, src) = (tmp.join("game"), tmp.join("src"));
        fs::create_dir_all(&src).unwrap();
        let bullet = list.iter().find(|v| v.name == "bullet").unwrap();
        let (dff, txd) = room.files(bullet).unwrap();

        // a car that isn't named after a stock one
        fs::write(src.join("skyline.DFF"), &dff).unwrap();
        fs::write(src.join("skyline.txd"), &txd).unwrap();
        add(&root, &[src.join("skyline.DFF"), src.join("skyline.txd")]).unwrap();
        // ... and one that is, with junk alongside, as a zip
        fs::write(src.join("bullet.dff"), &dff).unwrap();
        fs::write(src.join("bullet.txd"), &txd).unwrap();
        fs::write(src.join("readme.txt"), "hi").unwrap();
        let zipped = Command::new("7z").current_dir(&src).args(["a", "-tzip", "My Car!.zip", "bullet.dff", "bullet.txd", "readme.txt"]).output().is_ok();
        if zipped {
            add(&root, &[src.join("My Car!.zip")]).unwrap();
        }

        let mut mods = scan(&root, &list);
        let sky = mods.iter().position(|m| m.name == "skyline").unwrap();
        assert!(mods[sky].problem.is_none() && mods[sky].replaces.is_none() && !mods[sky].usable());
        if zipped {
            let z = mods.iter().find(|m| m.name == "My Car_").unwrap();
            assert!(z.usable() && z.replaces.as_deref() == Some("bullet"), "{z:?}");
        }
        // a car can't replace a bike
        mods[sky].replaces = Some("nrg500".into());
        mods[sky].enabled = true;
        mods[sky].check(&list);
        assert!(mods[sky].problem.is_some() && !mods[sky].usable());
        mods[sky].replaces = Some("infernus".into());
        mods[sky].check(&list);
        assert_eq!(apply(&root, &mods, &list).unwrap(), 1 + zipped as usize);
        let mut img = Img::open(&root.join(IMG)).unwrap();
        assert!(img.read("infernus.dff").unwrap().starts_with(&dff[..4096]) && img.has("infernus.txd"));

        // choices are remembered, and switching everything off restores the game
        let mut again = scan(&root, &list);
        assert_eq!(again.iter().find(|m| m.name == "skyline").unwrap().replaces.as_deref(), Some("infernus"));
        again.iter_mut().for_each(|m| m.enabled = false);
        assert_eq!(apply(&root, &again, &list).unwrap(), 0);
        assert!(!root.join(IMG).exists());

        assert!(add(&root, &[src.join("readme.txt")]).is_err());
        assert!(add(&root, &[src.join("bullet.txd")]).is_err());
        fs::remove_dir_all(&tmp).unwrap();
    }
}
