//! Custom vehicles and skins shared through the server.
//!
//! Before the game starts, the launcher opens a TCP connection to the server's
//! port, says what mods this player has, sends the files the server lacks and
//! fetches everyone else's. Those are kept apart from the player's own, in
//! `<game>/sa-coop/shared/`, one folder per mod.
//!
//! On the wire: JSON messages with a 32-bit length in front, and raw file
//! contents in the order last agreed.
//!   player: Hello    server: Need    player: files...
//!   server: Listing  player: Want    server: files...
//! Nothing received ever chooses a file name or path.

use crate::{skins, vehicle_mods, VehicleModel};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::time::Duration;

const DIR: &str = "sa-coop/shared";
const LIST: &str = "sa-coop/shared.json";
pub const MAGIC: &str = "sa-coop-mods-1";
pub const MAX_FILE: u32 = 40 * 1024 * 1024;
/// Mods from one player.
pub const MAX_MODS: usize = 60;
/// Everything one server hands out.
pub const MAX_TOTAL: u64 = 2 << 30;
const SOUNDS: u8 = 11;
const HANDLING: u8 = 12;
const MAX_HANDLING: u32 = 512 * 1024;
const MAX_MESSAGE: u32 = 4 << 20;
/// How long the other end may go quiet.
pub const PATIENCE: Duration = Duration::from_secs(20);

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ModFile {
    /// 0: model, 1: textures, 2..=10: paint job 1..=9, 11: engine sounds,
    /// 12: handling, for any vehicles
    pub role: u8,
    pub size: u32,
    /// of the contents; 32 hex digits
    pub hash: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Package {
    pub name: String,
    /// the vehicle it takes the place of; None: a skin
    pub replaces: Option<String>,
    pub files: Vec<ModFile>,
}

/// Someone else's mod.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Shared {
    pub from: String,
    pub package: Package,
}

#[derive(Serialize, Deserialize)]
pub struct Hello {
    pub magic: String,
    /// secret that identifies this player's mods from one visit to the next
    pub owner: String,
    pub player: String,
    pub mods: Vec<Package>,
}

#[derive(Serialize, Deserialize)]
pub struct Need {
    pub refused: Option<String>,
    pub hashes: Vec<String>,
}

#[derive(Serialize, Deserialize)]
pub struct Listing {
    pub mods: Vec<Shared>,
}

#[derive(Serialize, Deserialize)]
pub struct Want {
    pub hashes: Vec<String>,
}

/// FNV-1a, 128 bits.
pub struct Hasher(u128);

impl Hasher {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Hasher {
        Hasher(0x6c62272e07bb014262b821756295c58d)
    }
    pub fn add(&mut self, data: &[u8]) {
        for b in data {
            self.0 = (self.0 ^ *b as u128).wrapping_mul(0x0000000001000000000000000000013B);
        }
    }
    pub fn hex(&self) -> String {
        format!("{:032x}", self.0)
    }
}

pub fn hash(data: &[u8]) -> String {
    let mut h = Hasher::new();
    h.add(data);
    h.hex()
}

pub fn is_hash(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// A name that's safe to show, and to put in the game's lists.
pub fn clean_name(s: &str) -> String {
    let s: String = s.chars().filter(|c| c.is_alphanumeric() || " -_.+/()[]&'!".contains(*c)).take(60).collect();
    s.trim().to_string()
}

impl Package {
    /// Not something a launcher would send: don't trust any of it.
    pub fn is_sane(&self) -> bool {
        let roles: HashSet<u8> = self.files.iter().map(|f| f.role).collect();
        if roles.contains(&HANDLING) {
            return self.name == "handling" && self.replaces.is_none() && self.files.len() == 1 && is_hash(&self.files[0].hash) && (1..=MAX_HANDLING).contains(&self.files[0].size);
        }
        !self.name.is_empty()
            && clean_name(&self.name) == self.name
            && roles.len() == self.files.len()
            && (roles.contains(&0) && roles.contains(&1) || roles.len() == 1 && roles.contains(&SOUNDS))
            && roles.iter().all(|r| *r <= if self.replaces.is_some() { SOUNDS } else { 1 })
            && self.files.iter().all(|f| is_hash(&f.hash) && (1..=MAX_FILE).contains(&f.size))
            && self.replaces.as_ref().is_none_or(|r| r.len() <= 20 && r.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
    }

    /// Folder it's kept in.
    fn dir(&self, root: &Path) -> PathBuf {
        let mut h = Hasher::new();
        for f in &self.files {
            h.add(&[f.role]);
            h.add(f.hash.as_bytes());
        }
        root.join(DIR).join(h.hex())
    }

    fn path(&self, root: &Path, role: u8) -> PathBuf {
        self.dir(root).join(match role {
            0 => "model.dff".to_string(),
            1 => "model.txd".to_string(),
            SOUNDS => "model.snd".to_string(),
            HANDLING => "handling.cfg".to_string(),
            n => format!("model{}.txd", n - 1),
        })
    }

    fn is_here(&self, root: &Path) -> bool {
        self.files.iter().all(|f| self.path(root, f.role).metadata().is_ok_and(|m| m.len() == f.size as u64))
    }

    /// (or it's only a sound, or handling)
    pub fn has_model(&self) -> bool {
        self.files.iter().any(|f| f.role == 0)
    }
    pub fn sounds(&self, root: &Path) -> PathBuf {
        self.path(root, SOUNDS)
    }
    pub fn handling(&self, root: &Path) -> Option<PathBuf> {
        self.files.iter().any(|f| f.role == HANDLING).then(|| self.path(root, HANDLING))
    }
    pub fn dff(&self, root: &Path) -> PathBuf {
        self.path(root, 0)
    }
    pub fn txd(&self, root: &Path) -> PathBuf {
        self.path(root, 1)
    }
    pub fn paintjobs(&self, root: &Path) -> Vec<PathBuf> {
        self.files.iter().filter(|f| (2..SOUNDS).contains(&f.role)).map(|f| self.path(root, f.role)).collect()
    }
}

/// The mods other players have shared, from the last visit to a server.
pub fn load(root: &Path) -> Vec<Shared> {
    let list: Vec<Shared> = fs::read(root.join(LIST)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    list.into_iter().filter(|s| s.package.is_sane() && s.package.is_here(root)).collect()
}

/// The skins among them.
pub fn skins(root: &Path) -> Vec<skins::Skin> {
    let list = load(root).into_iter().map(|s| s.package).filter(|p| p.replaces.is_none() && p.has_model());
    list.filter(|p| readable(&p.dff(root), &p.txd(root))).map(|p| skins::Skin { name: p.name.clone(), dff: p.dff(root), txd: p.txd(root) }).collect()
}

fn readable(dff: &Path, txd: &Path) -> bool {
    let (Ok(d), Ok(t)) = (fs::read(dff), fs::read(txd)) else { return false };
    std::panic::catch_unwind(|| crate::model::Clump::parse(&d).is_some() && !crate::model::parse_txd(&t).is_empty()).unwrap_or(false)
}

/// This player's own mods, and where each file is.
fn mine(root: &Path, vehicles: &[VehicleModel]) -> Vec<(Package, Vec<PathBuf>)> {
    let mut found: Vec<(String, Option<String>, Vec<(u8, PathBuf)>)> = vec![];
    let mods = vehicle_mods::scan(root, vehicles);
    if let Some(f) = crate::handling::to_share(root, &mods, vehicles).and_then(|t| outbox(root, "handling", t.as_bytes())) {
        found.push(("handling".into(), None, vec![(HANDLING, f)]));
    }
    for m in mods.into_iter().filter(|m| m.usable() && m.shared_by.is_none()) {
        let mut files = vec![(0, m.dff.clone()), (1, m.txd.clone())];
        files.extend(m.paintjobs().into_iter().map(|(n, p)| (n + 2, p.to_path_buf())));
        if let Some(f) = sound_file(root, &m.name, &m.wavs(root)) {
            files.push((SOUNDS, f));
        }
        found.push((m.name, m.replaces.map(|r| r.to_ascii_lowercase()), files));
    }
    for v in vehicles {
        if let Some(f) = sound_file(root, &v.name, &crate::sounds::wavs_in(&crate::sounds::folder(root, &v.name), 3)) {
            found.push((format!("{} sound", v.name), Some(v.name.to_ascii_lowercase()), vec![(SOUNDS, f)]));
        }
    }
    for s in skins::scan(&root.join(skins::SKINS_DIR)) {
        if readable(&s.dff, &s.txd) {
            found.push((s.name, None, vec![(0, s.dff), (1, s.txd)]));
        }
    }
    let mut out = vec![];
    for (name, replaces, files) in found {
        let mut p = Package { name: if replaces.is_some() { clean_name(&name) } else { name }, replaces, files: vec![] };
        let mut paths = vec![];
        for (role, path) in files {
            let Ok(d) = fs::read(&path) else { continue };
            p.files.push(ModFile { role, size: d.len().min(u32::MAX as usize) as u32, hash: hash(&d) });
            paths.push(path);
        }
        if p.is_sane() {
            out.push((p, paths));
        }
    }
    out.truncate(MAX_MODS);
    out
}

/// A mod's sounds, made ready to send.
fn sound_file(root: &Path, name: &str, wavs: &[PathBuf]) -> Option<PathBuf> {
    outbox(root, name, &crate::sounds::to_share(root, wavs)?)
}

fn outbox(root: &Path, name: &str, d: &[u8]) -> Option<PathBuf> {
    let dir = root.join("sa-coop/outbox");
    let file = dir.join(hash(name.as_bytes()));
    fs::create_dir_all(&dir).and_then(|_| fs::write(&file, d)).ok()?;
    Some(file)
}

// ---------------------------------------------------------------- messages

pub fn send(w: &mut impl Write, msg: &impl Serialize) -> io::Result<()> {
    let b = serde_json::to_vec(msg)?;
    w.write_all(&(b.len() as u32).to_le_bytes())?;
    w.write_all(&b)?;
    w.flush()
}

pub fn receive<T: DeserializeOwned>(r: &mut impl Read) -> io::Result<T> {
    let mut n = [0u8; 4];
    r.read_exact(&mut n)?;
    let n = u32::from_le_bytes(n);
    if n > MAX_MESSAGE {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "message too long"));
    }
    let mut b = vec![];
    r.take(n as u64).read_to_end(&mut b)?;
    Ok(serde_json::from_slice(&b)?)
}

// ------------------------------------------------------------------ syncing

#[derive(Debug, Default, PartialEq)]
pub struct Outcome {
    /// files sent to the server
    pub sent: usize,
    /// mods that weren't here before
    pub new: Vec<String>,
    /// other players' mods now here
    pub total: usize,
}

/// Swap mods with the server at `addr`. Err: it couldn't be done, and what was
/// here before still is. Doesn't touch the game: call `rebuild` after.
pub fn sync(root: &Path, vehicles: &[VehicleModel], addr: &str, owner: &str, player: &str, progress: &dyn Fn(String)) -> Result<Outcome, String> {
    let text = |e: io::Error| match e.kind() {
        io::ErrorKind::ConnectionRefused => "the server doesn't share mods (it needs updating)".to_string(),
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => "no answer; the server's firewall may be blocking TCP".to_string(),
        _ => e.to_string(),
    };
    let to = addr.to_socket_addrs().map_err(text)?.find(|a| a.is_ipv4()).ok_or("bad address")?;
    let mut s = TcpStream::connect_timeout(&to, Duration::from_secs(3)).map_err(text)?;
    s.set_read_timeout(Some(PATIENCE)).map_err(text)?;
    s.set_write_timeout(Some(PATIENCE)).map_err(text)?;
    let own = mine(root, vehicles);
    let hello = Hello { magic: MAGIC.into(), owner: owner.into(), player: player.into(), mods: own.iter().map(|m| m.0.clone()).collect() };
    send(&mut s, &hello).map_err(text)?;

    let need: Need = receive(&mut s).map_err(text)?;
    if let Some(why) = need.refused {
        return Err(why);
    }
    let mut out = Outcome::default();
    for (i, h) in need.hashes.iter().enumerate() {
        // only what we offered
        let file = own.iter().flat_map(|(p, paths)| p.files.iter().zip(paths)).find(|(f, _)| f.hash == *h);
        let (f, path) = file.ok_or("the server asked for something we don't have")?;
        progress(format!("Sharing your mods: file {} of {}", i + 1, need.hashes.len()));
        let d = fs::read(path).map_err(text)?;
        if d.len() != f.size as usize {
            return Err("a mod changed while it was being sent".into());
        }
        s.write_all(&d).map_err(text)?;
        out.sent += 1;
    }

    let mut list = receive::<Listing>(&mut s).map_err(text)?.mods;
    list.retain(|m| m.package.is_sane());
    for m in &mut list {
        m.from = clean_name(&m.from);
    }
    let mut missing: BTreeMap<String, u32> = BTreeMap::new();
    let mut places: Vec<(String, PathBuf)> = vec![];
    for m in &list {
        let p = &m.package;
        if p.is_here(root) {
            continue;
        }
        out.new.push(p.name.clone());
        for f in &p.files {
            missing.insert(f.hash.clone(), f.size);
            places.push((f.hash.clone(), p.path(root, f.role)));
        }
    }
    let bytes: u64 = missing.values().map(|s| *s as u64).sum();
    if bytes > MAX_TOTAL {
        return Err("the server's mods are too big".into());
    }
    send(&mut s, &Want { hashes: missing.keys().cloned().collect() }).map_err(text)?;
    for (i, (h, size)) in missing.iter().enumerate() {
        progress(format!("Getting the server's mods: file {} of {} ({} MB in all)", i + 1, missing.len(), bytes.div_ceil(1 << 20)));
        let mut d = vec![];
        (&mut s).take(*size as u64).read_to_end(&mut d).map_err(text)?;
        if d.len() != *size as usize || hash(&d) != *h {
            return Err("a file arrived damaged".into());
        }
        for (_, path) in places.iter().filter(|p| p.0 == *h) {
            let tmp = path.with_extension("part");
            fs::create_dir_all(path.parent().unwrap_or(root)).and_then(|_| fs::write(&tmp, &d)).and_then(|_| fs::rename(&tmp, path)).map_err(text)?;
        }
    }

    out.total = list.len();
    save(root, &list).map_err(text)?;
    Ok(out)
}

/// Keep this list, and only its files.
fn save(root: &Path, list: &[Shared]) -> io::Result<()> {
    if list.is_empty() && !root.join(DIR).exists() {
        return Ok(());
    }
    fs::create_dir_all(root.join(DIR))?;
    fs::write(root.join(LIST), serde_json::to_vec_pretty(list)?)?;
    let keep: HashSet<PathBuf> = list.iter().map(|s| s.package.dir(root)).collect();
    for e in fs::read_dir(root.join(DIR))?.flatten() {
        // (our own folders only)
        if is_hash(&e.file_name().to_string_lossy()) && !keep.contains(&e.path()) {
            let _ = fs::remove_dir_all(e.path());
        }
    }
    Ok(())
}

/// Forget everyone else's mods.
pub fn forget(root: &Path) -> io::Result<()> {
    save(root, &[])
}

/// Pack this player's and everyone else's mods for the game. Not while it runs.
pub fn rebuild(root: &Path, vehicles: &[VehicleModel]) -> io::Result<()> {
    vehicle_mods::apply(root, &vehicle_mods::scan(root, vehicles), vehicles)?;
    skins::install(root)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn odd_packages_are_refused() {
        let f = |role| ModFile { role, size: 10, hash: hash(&[role]) };
        let good = Package { name: "Goku".into(), replaces: None, files: vec![f(0), f(1)] };
        assert!(good.is_sane());
        assert!(!Package { files: vec![f(0)], ..good.clone() }.is_sane());
        assert!(!Package { files: vec![f(0), f(1), f(2)], ..good.clone() }.is_sane());
        assert!(Package { files: vec![f(0), f(1), f(2)], replaces: Some("elegy".into()), ..good.clone() }.is_sane());
        assert!(!Package { files: vec![f(11)], ..good.clone() }.is_sane());
        assert!(Package { files: vec![f(11)], replaces: Some("elegy".into()), ..good.clone() }.is_sane());
        let handling = Package { name: "handling".into(), files: vec![f(12)], ..good.clone() };
        assert!(handling.is_sane());
        assert!(!Package { files: vec![f(12), f(0), f(1)], ..handling.clone() }.is_sane());
        assert!(!Package { name: "x".into(), ..handling }.is_sane());
        assert!(!Package { replaces: Some("../x".into()), ..good.clone() }.is_sane());
        assert!(!Package { name: "a\tb".into(), ..good.clone() }.is_sane());
        let mut bad = good.clone();
        bad.files[0].hash = "../../../../../../etc/passwd00000".into();
        assert!(!bad.is_sane());
        bad.files[0] = ModFile { size: MAX_FILE + 1, ..f(0) };
        assert!(!bad.is_sane());
    }
}
