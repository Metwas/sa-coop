//! Other mods: anything that swaps the game's files for new ones. Each is a
//! folder in `<game>/sa-coop/mods/`, however it's laid out inside.
//!
//! Files the game keeps in its .img archives (models, textures, animations) go
//! into `sa-coop/vehicles.img`, read before its own. For the rest, a list tells
//! the in-game client what to open instead. Nothing of the game's is changed.

use crate::skins::read_img_names;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const DIR: &str = "sa-coop/mods";
const CHOICES: &str = "sa-coop/mods.json";
/// For the in-game client.
pub const SWAPS: &str = "sa-coop/swaps.json";
const MAX_IMG_FILE: u64 = 40 << 20;
const MAX_FILES: usize = 20_000;

/// Relative to the game folder; `files` is lower case, both with backslashes.
#[derive(Serialize, Deserialize, Default, Debug, PartialEq)]
pub struct Swaps {
    /// what the game opens -> what it gets
    pub files: BTreeMap<String, String>,
    /// .asi plugins to load
    pub plugins: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone)]
struct Choice {
    name: String,
    enabled: bool,
    plugins: bool,
}

#[derive(Clone, Debug)]
pub struct Mod {
    pub name: String,
    pub dir: PathBuf,
    pub enabled: bool,
    /// run its plugins (programs), if it has any
    pub run_plugins: bool,
    /// for the game's archives: name there, file
    pub packed: Vec<(String, PathBuf)>,
    /// the game's loose files: path in the game folder, file
    pub loose: Vec<(String, PathBuf)>,
    pub handling: Vec<PathBuf>,
    pub plugins: Vec<PathBuf>,
    /// CLEO scripts, and models for things the game hasn't got
    pub cleo: usize,
    pub unknown: usize,
}

impl Mod {
    pub fn does_something(&self) -> bool {
        !(self.packed.is_empty() && self.loose.is_empty() && self.handling.is_empty() && self.plugins.is_empty())
    }
}

fn ext(p: &Path) -> String {
    p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default()
}

/// Every file under `dir`. Links aren't followed.
fn walk(dir: &Path, depth: u32, out: &mut Vec<PathBuf>) {
    let mut list: Vec<_> = fs::read_dir(dir).into_iter().flatten().flatten().collect();
    list.sort_by_key(|e| e.file_name());
    for e in list {
        let Ok(ty) = e.file_type() else { continue };
        if ty.is_dir() && depth > 0 {
            walk(&e.path(), depth - 1, out);
        } else if ty.is_file() && out.len() < MAX_FILES {
            out.push(e.path());
        }
    }
}

fn windows_path(p: &Path, from: &Path) -> Option<String> {
    let parts: Vec<String> = p.strip_prefix(from).ok()?.iter().map(|c| c.to_string_lossy().into_owned()).collect();
    Some(parts.join("\\"))
}

/// The game's files, to know what a mod's are for.
struct Index {
    packed: HashSet<String>,
    /// path -> itself
    loose: HashSet<String>,
    /// name -> paths
    names: HashMap<String, Vec<String>>,
}

/// Files we look after ourselves, or that could stop the game starting.
fn off_limits(path: &str) -> bool {
    ["data\\gta.dat", "data\\handling.cfg"].contains(&path) || path.ends_with(".exe") || path.ends_with(".dll")
}

impl Index {
    fn new(root: &Path) -> Index {
        let mut x = Index { packed: HashSet::new(), loose: HashSet::new(), names: HashMap::new() };
        for img in ["gta3.img", "gta_int.img"] {
            let names = read_img_names(&root.join("models").join(img)).unwrap_or_default();
            x.packed.extend(names.into_iter().map(|n| n.to_ascii_lowercase()));
        }
        let mut files = vec![];
        for d in fs::read_dir(root).into_iter().flatten().flatten() {
            let name = d.file_name().to_string_lossy().to_ascii_lowercase();
            if ["anim", "audio", "data", "models", "movies", "text"].contains(&name.as_str()) {
                walk(&d.path(), 6, &mut files);
            }
        }
        for f in files {
            let Some(p) = windows_path(&f, root).map(|p| p.to_ascii_lowercase()) else { continue };
            if !off_limits(&p) {
                let name = p.rsplit('\\').next().unwrap_or_default().to_string();
                x.names.entry(name).or_default().push(p.clone());
                x.loose.insert(p);
            }
        }
        x
    }

    /// Which of the game's loose files this one's for: the longest end of its
    /// path that is one, or else the only file of that name.
    fn place(&self, rel: &str) -> Option<String> {
        let rel = rel.to_ascii_lowercase();
        let mut rest = rel.as_str();
        loop {
            if self.loose.contains(rest) {
                return Some(rest.to_string());
            }
            match rest.split_once('\\') {
                Some((_, r)) => rest = r,
                None => break,
            }
        }
        self.names.get(rest).filter(|p| p.len() == 1).map(|p| p[0].clone())
    }
}

fn examine(dir: &Path, index: &Index) -> Mod {
    let mut m = Mod {
        name: dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        dir: dir.to_path_buf(),
        enabled: true,
        run_plugins: false,
        packed: vec![],
        loose: vec![],
        handling: vec![],
        plugins: vec![],
        cleo: 0,
        unknown: 0,
    };
    let mut files = vec![];
    walk(dir, 8, &mut files);
    for f in files {
        let name = f.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        let size = f.metadata().map_or(0, |m| m.len());
        let rel = windows_path(&f, dir).unwrap_or_default();
        match ext(&f).as_str() {
            "asi" => m.plugins.push(f),
            "cs" | "cs4" | "cs5" | "cleo" => m.cleo += 1,
            _ if name == "handling.cfg" => m.handling.push(f),
            _ if index.packed.contains(&name) && (1..=MAX_IMG_FILE).contains(&size) => {
                if !m.packed.iter().any(|p| p.0 == name) {
                    m.packed.push((name, f));
                }
            }
            e => match index.place(&rel).filter(|_| size > 0) {
                Some(p) if !m.loose.iter().any(|l| l.0 == p) => m.loose.push((p, f)),
                Some(_) => {}
                None => m.unknown += ["dff", "txd", "col", "ifp", "ide", "ipl", "img"].contains(&e) as usize,
            },
        }
    }
    m
}

fn choices(root: &Path) -> Vec<Choice> {
    fs::read(root.join(CHOICES)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// The player's mods, the most important first.
pub fn scan(root: &Path) -> Vec<Mod> {
    let mut dirs: Vec<PathBuf> = fs::read_dir(root.join(DIR)).into_iter().flatten().flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).map(|e| e.path()).collect();
    if dirs.is_empty() {
        return vec![];
    }
    dirs.sort();
    let index = Index::new(root);
    let had = choices(root);
    let at = |n: &str| had.iter().position(|c| c.name == n);
    let mut mods: Vec<Mod> = dirs.iter().map(|d| examine(d, &index)).collect();
    for m in &mut mods {
        if let Some(c) = at(&m.name).map(|i| &had[i]) {
            (m.enabled, m.run_plugins) = (c.enabled, c.plugins);
        }
    }
    mods.sort_by_key(|m| at(&m.name).unwrap_or(usize::MAX));
    mods
}

/// Remember what's on, and the order.
pub fn save(root: &Path, mods: &[Mod]) -> io::Result<()> {
    let list: Vec<Choice> = mods.iter().map(|m| Choice { name: m.name.clone(), enabled: m.enabled, plugins: m.run_plugins }).collect();
    write(&root.join(CHOICES), &serde_json::to_vec_pretty(&list)?)
}

fn write(file: &Path, d: &[u8]) -> io::Result<()> {
    let tmp = file.with_extension("new");
    fs::create_dir_all(file.parent().unwrap_or(file))?;
    fs::write(&tmp, d)?;
    fs::rename(&tmp, file)
}

/// Files for the archive, apart from those in `taken`.
pub fn packed(mods: &[Mod], taken: &HashSet<String>) -> Vec<(String, PathBuf)> {
    let mut seen = taken.clone();
    mods.iter().filter(|m| m.enabled).flat_map(|m| &m.packed).filter(|p| seen.insert(p.0.clone())).cloned().collect()
}

/// Handling files in mods that are on, the least important first.
pub fn handling(mods: &[Mod]) -> Vec<PathBuf> {
    mods.iter().rev().filter(|m| m.enabled).flat_map(|m| m.handling.clone()).collect()
}

/// Write the list for the in-game client.
pub fn install(root: &Path, mods: &[Mod]) -> io::Result<()> {
    let mut s = Swaps::default();
    for m in mods.iter().filter(|m| m.enabled) {
        for (to, f) in &m.loose {
            if let Some(f) = windows_path(f, root) {
                s.files.entry(to.clone()).or_insert(f);
            }
        }
        if m.run_plugins {
            s.plugins.extend(m.plugins.iter().filter_map(|p| windows_path(p, root)));
        }
    }
    // our wheels, in the game's list of parts
    const PARTS: &str = "data\\maps\\veh_mods\\veh_mods.ide";
    let theirs = mods.iter().filter(|m| m.enabled).flat_map(|m| &m.loose).find(|l| l.0 == PARTS).map_or_else(|| root.join(crate::wheels::GAME_LIST), |l| l.1.clone());
    if let Ok(d) = fs::read(theirs) {
        write(&root.join("sa-coop/wheels.ide"), crate::wheels::ide(&String::from_utf8_lossy(&d)).as_bytes())?;
        s.files.insert(PARTS.into(), "sa-coop\\wheels.ide".into());
    }
    let file = root.join(SWAPS);
    if s == Swaps::default() {
        return match fs::remove_file(file) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    write(&file, &serde_json::to_vec_pretty(&s)?)
}

/// What each mod loses to one above it: (mod, how many files).
pub fn clashes(mods: &[Mod]) -> Vec<usize> {
    let mut seen = HashSet::new();
    let count = |m: &Mod, seen: &mut HashSet<String>| m.packed.iter().chain(&m.loose).filter(|f| !seen.insert(f.0.clone())).count();
    mods.iter().map(|m| if m.enabled { count(m, &mut seen) } else { 0 }).collect()
}

// ------------------------------------------------------------------- adding

/// Bring in a folder, archive or loose files. Returns the mods' names.
pub fn add(root: &Path, dropped: &[PathBuf]) -> Result<Vec<String>, String> {
    let dir = root.join(DIR);
    let text = |e: io::Error| e.to_string();
    let mut made = vec![];
    let mut loose: Vec<&PathBuf> = vec![];
    for p in dropped {
        let name = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        if p.is_dir() {
            let name = p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            let to = crate::vehicle_mods::new_folder(&dir, &name)?;
            made.push(to.clone());
            let mut files = vec![];
            walk(p, 8, &mut files);
            let copied = files.iter().try_for_each(|f| {
                let t = to.join(f.strip_prefix(p).unwrap_or(f));
                fs::create_dir_all(t.parent().unwrap_or(&to))?;
                fs::copy(f, t).map(drop)
            });
            if let Err(e) = copied {
                let _ = fs::remove_dir_all(&to); // the folder we just made
                return Err(text(e));
            }
        } else if ["zip", "7z", "rar"].contains(&ext(p).as_str()) {
            let to = crate::vehicle_mods::new_folder(&dir, &name)?;
            if let Err(e) = unpack(p, &to) {
                let _ = fs::remove_dir_all(&to);
                return Err(e);
            }
            made.push(to);
        } else {
            loose.push(p);
        }
    }
    if let Some(first) = loose.first() {
        let name = first.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let to = crate::vehicle_mods::new_folder(&dir, &name)?;
        for f in &loose {
            if let Err(e) = fs::copy(f, to.join(f.file_name().unwrap_or_default())) {
                let _ = fs::remove_dir_all(&to);
                return Err(text(e));
            }
        }
        made.push(to);
    }
    let index = Index::new(root);
    let mut names = vec![];
    for d in made {
        let m = examine(&d, &index);
        if !m.does_something() {
            let _ = fs::remove_dir_all(&d);
            return Err(match m.cleo {
                0 => format!("{}: none of its files are ones the game has", m.name),
                _ => format!("{} is a CLEO script, which isn't supported", m.name),
            });
        }
        names.push(m.name);
    }
    Ok(names)
}

/// These tools all refuse to write outside `to`.
fn unpack(archive: &Path, to: &Path) -> Result<(), String> {
    let archive = fs::canonicalize(archive).map_err(|e| e.to_string())?;
    let mut tries = vec![];
    if ext(&archive) == "zip" {
        let mut c = Command::new("unzip");
        c.args(["-q", "-o"]).arg(&archive).arg("-d").arg(to);
        tries.push(c);
    }
    if ext(&archive) == "rar" {
        let mut c = Command::new("unrar");
        c.args(["x", "-y", "-inul", "-p-", "--"]).arg(&archive).arg(format!("{}/", to.display()));
        tries.push(c);
    }
    let mut c = Command::new("7z");
    c.args(["x", "-y", "-p-"]).arg(format!("-o{}", to.display())).arg("--").arg(&archive);
    tries.push(c);
    let mut ran = false;
    for mut c in tries {
        // judged by what came out: they also "fail" over harmless warnings
        ran |= c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok();
        let mut files = vec![];
        walk(to, 8, &mut files);
        if !files.is_empty() {
            return Ok(());
        }
    }
    Err(if ran { format!("couldn't unpack {}", archive.display()) } else { "no program to open that archive: install 7-Zip (sudo apt install 7zip), or unpack it and drop the folder".into() })
}

/// Delete a mod's folder.
pub fn remove(root: &Path, m: &Mod) -> io::Result<()> {
    if m.dir.parent() != Some(&root.join(DIR)) {
        return Err(io::Error::other("not one of the mods"));
    }
    fs::remove_dir_all(&m.dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::GameInstall;

    #[cfg(unix)]
    #[test]
    fn mods_are_sorted_out() {
        let Some(game) = GameInstall::guess().map(GameInstall::new) else { return };
        let root = std::env::temp_dir().join(format!("sa-coop-mod-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        for d in ["anim", "audio", "models", "text"] {
            std::os::unix::fs::symlink(game.root.join(d), root.join(d)).unwrap();
        }
        fs::create_dir_all(root.join("data")).unwrap();
        for f in ["weapon.dat", "gta.dat", "handling.cfg"] {
            fs::copy(game.root.join("data").join(f), root.join("data").join(f)).unwrap();
        }
        let src = root.join("My Mod");
        for f in ["stuff/models/gta3.img/AK47.dff", "stuff/Data/Weapon.DAT", "hud.txd", "gta.dat", "deep/handling.cfg", "evil.exe", "readme.txt", "x.asi", "made_up.dff"] {
            fs::create_dir_all(src.join(f).parent().unwrap()).unwrap();
            fs::write(src.join(f), b"x").unwrap();
        }
        std::os::unix::fs::symlink("/etc/passwd", src.join("fonts.txd")).unwrap();
        assert_eq!(add(&root, &[src.clone()]).unwrap(), ["My Mod"]);
        let junk = root.join("junk.cs");
        fs::write(&junk, b"x").unwrap();
        assert!(add(&root, &[junk]).unwrap_err().contains("CLEO"));

        let mut mods = scan(&root);
        assert_eq!(mods.len(), 1);
        let m = &mods[0];
        assert_eq!(m.packed.iter().map(|p| p.0.as_str()).collect::<Vec<_>>(), ["ak47.dff"]);
        let mut loose: Vec<_> = m.loose.iter().map(|p| p.0.as_str()).collect();
        loose.sort();
        assert_eq!(loose, ["data\\weapon.dat", "models\\hud.txd"]);
        assert_eq!((m.handling.len(), m.plugins.len(), m.unknown), (1, 1, 1));

        install(&root, &mods).unwrap();
        let s: Swaps = serde_json::from_slice(&fs::read(root.join(SWAPS)).unwrap()).unwrap();
        assert_eq!(s.files["data\\weapon.dat"], "sa-coop\\mods\\My Mod\\stuff\\Data\\Weapon.DAT");
        assert!(s.plugins.is_empty()); // not unless they say so
        mods[0].enabled = false;
        save(&root, &mods).unwrap();
        let mods = scan(&root);
        assert!(!mods[0].enabled);
        install(&root, &mods).unwrap();
        assert!(!root.join(SWAPS).exists());

        // two mods after the same file: the first wins
        add(&root, &[src]).unwrap();
        let mut mods = scan(&root);
        mods.iter_mut().for_each(|m| m.enabled = true);
        assert_eq!(clashes(&mods), [0, 3]);
        assert_eq!(packed(&mods, &HashSet::new()).len(), 1);
        mods.reverse();
        save(&root, &mods).unwrap();
        assert_eq!(scan(&root)[0].name, mods[0].name);
        remove(&root, &mods[0]).unwrap();
        assert_eq!(scan(&root).len(), 1);
        fs::remove_dir_all(&root).unwrap();
    }
}
