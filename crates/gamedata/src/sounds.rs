//! Custom engine sounds: .wav files in a vehicle mod's folder, or in
//! `<game>/sa-coop/sounds/<vehicle>/` for one that isn't modded.
//!
//! In the game an engine is five sounds in two banks, which many vehicles
//! share. We build new banks (what's missing comes from the vehicle's usual
//! ones) into `sa-coop/sounds.pak`; the in-game client adds that to the game's
//! list of banks and points the vehicles at them. The game's files don't change.

use crate::vehicle_mods::VehicleMod;
use crate::VehicleModel;
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

pub const DIR: &str = "sa-coop/sounds";
pub const PAK: &str = "sa-coop/sounds.pak";
pub const LIST: &str = "sa-coop/sounds.json";

/// The sounds of an engine, and the file names taken for each.
pub const SOUNDS: [(&str, &[&str]); 5] = [
    ("idle", &["idle", "idling"]),
    ("rev", &["rev", "revs", "revving"]),
    ("accel", &["accel", "accelerate", "accelerating", "acceleration", "acc"]),
    ("cruise", &["cruise", "cruising", "drive", "driving", "high"]),
    ("decel", &["decel", "decelerate", "deceleration", "off", "release"]),
];
/// Longest each is kept, seconds, and whether it plays round and round.
const SHAPE: [(f32, bool); 5] = [(1.2, true), (1.2, true), (3.5, true), (2.5, true), (1.5, false)];
/// Room the game has for a bank of each kind (a little less than it allows).
const DUMMY_ROOM: usize = 72_000;
const PLAYER_ROOM: usize = 280_000;
const MAX_WAV: u64 = 60 << 20;
const MAX_RATE: u32 = 22_050;

const BANK_HEADER: usize = 4804;
const SECTOR: usize = 2048;
/// In gta_sa.exe 1.0: 36 bytes a vehicle, from model 400.
const AUDIO_TABLE: u32 = 0x0086_0AF0;

#[derive(Clone, Debug, PartialEq)]
pub struct Clip {
    pub rate: u32,
    pub data: Vec<i16>,
}

pub type Engine = [Option<Clip>; 5];

/// A new pair of banks, for the in-game client: (offset, length) in the pak.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Entry {
    pub model: u16,
    /// heard when you drive
    pub player: Option<(u32, u32)>,
    /// heard from others, and at idle
    pub dummy: Option<(u32, u32)>,
}

// --------------------------------------------------------------- .wav files

pub fn read_wav(d: &[u8]) -> Option<Clip> {
    if d.get(..4)? != b"RIFF" || d.get(8..12)? != b"WAVE" {
        return None;
    }
    let u16_at = |o: usize| Some(u16::from_le_bytes(d.get(o..o + 2)?.try_into().ok()?));
    let u32_at = |o: usize| Some(u32::from_le_bytes(d.get(o..o + 4)?.try_into().ok()?));
    let (mut at, mut fmt) = (12usize, None);
    loop {
        let (id, len) = (d.get(at..at + 4)?, u32_at(at + 4)? as usize);
        let body = at + 8;
        if id == b"fmt " {
            let mut kind = u16_at(body)?;
            if kind == 0xFFFE {
                kind = u16_at(body + 24)?;
            }
            fmt = Some((kind, u16_at(body + 2)? as usize, u32_at(body + 4)?, u16_at(body + 14)?));
        } else if id == b"data" {
            let (kind, channels, rate, bits) = fmt?;
            if !(1..=8).contains(&channels) || !(4000..=200_000).contains(&rate) {
                return None;
            }
            let raw = &d[body..body.saturating_add(len).min(d.len())];
            let one: fn(&[u8]) -> f32 = match (kind, bits) {
                (1, 8) => |b| (b[0] as f32 - 128.0) * 256.0,
                (1, 16) => |b| i16::from_le_bytes([b[0], b[1]]) as f32,
                (1, 24) => |b| i16::from_le_bytes([b[1], b[2]]) as f32,
                (1, 32) => |b| i16::from_le_bytes([b[2], b[3]]) as f32,
                (3, 32) => |b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]) * 32767.0,
                _ => return None,
            };
            let size = bits as usize / 8;
            let mix = |f: &[u8]| (f.chunks_exact(size).map(one).sum::<f32>() / channels as f32).clamp(-32768.0, 32767.0) as i16;
            let data: Vec<i16> = raw.chunks_exact(size * channels).map(mix).collect();
            return (data.len() > 200).then_some(Clip { rate, data });
        }
        at = body.checked_add(len)?.checked_add(len & 1)?;
    }
}

impl Clip {
    /// No longer than `secs`; a loop that's cut still joins up.
    fn cut(&self, secs: f32, looped: bool) -> Clip {
        let n = (secs * self.rate as f32) as usize;
        if self.data.len() <= n {
            return self.clone();
        }
        let mut data = self.data[..n].to_vec();
        // the end runs on into what followed it, fading into the start
        let fade = (self.rate as usize / 10).min(self.data.len() - n).min(n / 2);
        for i in 0..fade {
            let t = i as f32 / fade as f32;
            if looped {
                data[i] = (self.data[i] as f32 * t + self.data[n + i] as f32 * (1.0 - t)) as i16;
            } else {
                data[n - 1 - i] = (data[n - 1 - i] as f32 * t) as i16;
            }
        }
        Clip { rate: self.rate, data }
    }

    fn resample(&self, rate: u32) -> Clip {
        if rate >= self.rate {
            return self.clone();
        }
        let step = self.rate as f64 / rate as f64;
        let n = (self.data.len() as f64 / step) as usize;
        let out = (0..n).map(|i| {
            let a = (i as f64 * step) as usize;
            let b = (((i + 1) as f64 * step) as usize).clamp(a + 1, self.data.len());
            let s: i64 = self.data[a..b].iter().map(|s| *s as i64).sum();
            (s / (b - a) as i64) as i16
        });
        Clip { rate, data: out.collect() }
    }

    fn loudness(&self) -> f32 {
        (self.data.iter().map(|s| (*s as f32).powi(2)).sum::<f32>() / self.data.len().max(1) as f32).sqrt()
    }

    /// As loud as the sound it replaces.
    fn matched(mut self, to: f32) -> Clip {
        let peak = self.data.iter().map(|s| (*s as f32).abs()).fold(1.0, f32::max);
        let gain = (to / self.loudness().max(1.0)).min(32000.0 / peak).min(4.0);
        self.data.iter_mut().for_each(|s| *s = (*s as f32 * gain) as i16);
        self
    }
}

/// Which sound a file is, by its name.
fn which(path: &Path) -> Option<usize> {
    let stem = path.file_stem()?.to_string_lossy().to_lowercase();
    stem.split(|c: char| !c.is_alphabetic()).rev().find_map(|w| SOUNDS.iter().position(|s| s.1.contains(&w)))
}

/// Which sound a file is in a pack laid out by the game's bank numbers
/// (Bank_041/sound_001.wav).
fn which_in_bank(path: &Path, stock: &Stock) -> Option<usize> {
    let number = |s: &str, after: &str| -> Option<usize> {
        let s = s.to_lowercase();
        let rest = s.strip_prefix(after)?.trim_start_matches([' ', '_', '-']);
        rest.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
    };
    let bank = number(&path.parent()?.file_name()?.to_string_lossy(), "bank")?;
    let n = number(&path.file_stem()?.to_string_lossy(), "sound")?.checked_sub(1)?;
    let id = *stock.engine_banks.get(bank.checked_sub(1)?)? as i16;
    if stock.vehicles.iter().any(|v| v.0 == id) {
        [2, 3, 4].get(n).copied()
    } else if stock.vehicles.iter().any(|v| v.1 == id) {
        [0, 1].get(n).copied()
    } else {
        None
    }
}

pub fn wavs_in(dir: &Path, depth: u32) -> Vec<PathBuf> {
    let mut out = vec![];
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let (p, Ok(ty)) = (e.path(), e.file_type()) else { continue };
        if ty.is_dir() && depth > 0 {
            out.extend(wavs_in(&p, depth - 1));
        } else if ty.is_file() && p.extension().is_some_and(|x| x.eq_ignore_ascii_case("wav")) {
            out.push(p);
        }
    }
    out.sort();
    out
}

/// The folder for an unmodded vehicle's sounds.
pub fn folder(root: &Path, vehicle: &str) -> PathBuf {
    let dir = root.join(DIR);
    let found = fs::read_dir(&dir).into_iter().flatten().flatten().map(|e| e.path());
    let mut found = found.filter(|p| p.file_name().is_some_and(|n| n.eq_ignore_ascii_case(vehicle)));
    found.next().unwrap_or_else(|| dir.join(vehicle.to_ascii_lowercase()))
}

/// What the files in a folder are for: (name of the sound, file).
pub fn assign(files: &[PathBuf], stock: Option<&Stock>) -> Vec<(usize, PathBuf)> {
    let mut out: Vec<(usize, PathBuf)> = vec![];
    let mut spare = vec![];
    for f in files {
        match which(f).or_else(|| which_in_bank(f, stock?)) {
            Some(i) if out.iter().any(|o| o.0 == i) => {}
            Some(i) => out.push((i, f.clone())),
            None => spare.push(f),
        }
    }
    // one recording for everything (the game bends its pitch)
    let engine = spare.iter().find(|f| f.file_stem().is_some_and(|s| s.to_string_lossy().to_lowercase().contains("engine")));
    let engine = engine.or_else(|| spare.first().filter(|_| out.is_empty() && spare.len() == 1));
    if let Some(f) = engine {
        for i in 0..4 {
            if !out.iter().any(|o| o.0 == i) {
                out.push((i, f.to_path_buf()));
            }
        }
    }
    out.sort();
    out
}

fn load(files: &[PathBuf], stock: &Stock) -> Option<Engine> {
    let mut e: Engine = Default::default();
    for (i, f) in assign(files, Some(stock)) {
        if f.metadata().is_ok_and(|m| m.len() <= MAX_WAV) {
            let (secs, looped) = SHAPE[i];
            e[i] = fs::read(&f).ok().and_then(|d| read_wav(&d)).map(|c| c.cut(secs, looped).resample(MAX_RATE));
        }
    }
    e.iter().any(Option::is_some).then_some(e)
}

// ------------------------------------------------------------ sharing format

const MAGIC: &[u8] = b"SAENGINE1";

fn encode(e: &Engine) -> Vec<u8> {
    let mut out = MAGIC.to_vec();
    for c in e {
        let (rate, data) = c.as_ref().map_or((0, &[][..]), |c| (c.rate, &c.data));
        out.extend(rate.to_le_bytes());
        out.extend((data.len() as u32).to_le_bytes());
        out.extend(data.iter().flat_map(|s| s.to_le_bytes()));
    }
    out
}

fn decode(d: &[u8]) -> Option<Engine> {
    let mut d = d.strip_prefix(MAGIC)?;
    let mut e: Engine = Default::default();
    for (i, slot) in e.iter_mut().enumerate() {
        let (h, rest) = (d.get(..8)?, d.get(8..)?);
        let rate = u32::from_le_bytes(h[..4].try_into().ok()?);
        let n = u32::from_le_bytes(h[4..].try_into().ok()?) as usize;
        let body = rest.get(..n.checked_mul(2)?)?;
        d = &rest[n * 2..];
        if n > 0 && (4000..=MAX_RATE.max(200_000)).contains(&rate) {
            let data = body.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
            *slot = Some(Clip { rate, data }.cut(SHAPE[i].0, SHAPE[i].1));
        }
    }
    e.iter().any(Option::is_some).then_some(e)
}

/// A mod's sounds as one file to share, if it has any.
pub fn to_share(root: &Path, files: &[PathBuf]) -> Option<Vec<u8>> {
    if files.is_empty() {
        return None;
    }
    load(files, &Stock::open(root)?).map(|e| encode(&e))
}

// -------------------------------------------------------- the game's own ones

#[derive(Clone)]
struct Sound {
    start: i32,
    headroom: i16,
    clip: Clip,
}

/// The game's engine sounds.
pub struct Stock {
    file: File,
    /// (offset, length) of every bank, if it's in that file
    banks: Vec<Option<(u32, u32)>>,
    /// the ones that are, in order
    engine_banks: Vec<usize>,
    /// each vehicle's (player, dummy) banks, from model 400
    vehicles: Vec<(i16, i16)>,
}

impl Stock {
    pub fn open(root: &Path) -> Option<Stock> {
        let audio = root.join("audio");
        let paks = fs::read(audio.join("CONFIG/PakFiles.dat")).ok()?;
        let pak = paks.chunks_exact(52).position(|p| p.starts_with(b"GENRL\0"))?;
        let lookup = fs::read(audio.join("CONFIG/BankLkup.dat")).ok()?;
        let u32_at = |d: &[u8], o: usize| Some(u32::from_le_bytes(d.get(o..o + 4)?.try_into().ok()?));
        let banks: Vec<_> = lookup.chunks_exact(12).map(|b| (b[0] as usize == pak).then(|| u32_at(b, 4).zip(u32_at(b, 8))).flatten()).collect();
        let engine_banks = (0..banks.len()).filter(|i| banks[*i].is_some()).collect();
        let exe = fs::read(root.join("gta_sa.exe")).ok()?;
        let table = file_offset(&exe, AUDIO_TABLE)?;
        let i16_at = |o: usize| Some(i16::from_le_bytes(exe.get(o..o + 2)?.try_into().ok()?));
        let vehicles: Vec<_> = (0..212).map(|i| Some((i16_at(table + i * 36 + 2)?, i16_at(table + i * 36 + 4)?))).collect::<Option<_>>()?;
        // another version of the game would have something else there
        let sane = |b: i16| b == -1 || banks.get(b as usize).is_some_and(|b| b.is_some());
        if !vehicles.iter().all(|v| sane(v.0) && sane(v.1)) {
            return None;
        }
        Some(Stock { file: File::open(audio.join("sfx/GENRL")).ok()?, banks, engine_banks, vehicles })
    }

    fn bank(&mut self, id: i16) -> Option<Vec<Sound>> {
        let (off, len) = (*self.banks.get(usize::try_from(id).ok()?)?)?;
        let mut d = vec![0u8; BANK_HEADER + (len as usize).min(1 << 20)];
        self.file.seek(SeekFrom::Start(off as u64)).ok()?;
        self.file.read_exact(&mut d).ok()?;
        let (head, audio) = d.split_at(BANK_HEADER);
        let n = u16::from_le_bytes([head[0], head[1]]) as usize;
        let at = |i: usize| u32::from_le_bytes(head[4 + i * 12..8 + i * 12].try_into().unwrap()) as usize;
        (0..n.min(400))
            .map(|i| {
                let h = &head[4 + i * 12..16 + i * 12];
                let end = if i + 1 < n { at(i + 1) } else { audio.len() };
                let data = audio.get(at(i)..end)?.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
                let rate = u16::from_le_bytes([h[8], h[9]]) as u32;
                Some(Sound { start: i32::from_le_bytes(h[4..8].try_into().unwrap()), headroom: i16::from_le_bytes([h[10], h[11]]), clip: Clip { rate, data } })
            })
            .collect()
    }

    /// A vehicle's two banks, with these sounds in place of its usual ones.
    /// None for a bank that stays as it is.
    fn build(&mut self, model: u16, e: &Engine) -> (Option<Vec<u8>>, Option<Vec<u8>>) {
        let Some(&(player, dummy)) = self.vehicles.get((model as usize).wrapping_sub(400)) else { return (None, None) };
        if !self.takes(model) {
            return (None, None); // a different sort of engine (helicopters, bicycles...)
        }
        let mut make = |id: i16, sounds: &[usize], room: usize| -> Option<Vec<u8>> {
            let stock = self.bank(id)?;
            if stock.len() != sounds.len() || sounds.iter().all(|s| e[*s].is_none()) {
                return None;
            }
            Some(build_bank(&stock, sounds, e, room))
        };
        (make(player, &[2, 3, 4], PLAYER_ROOM), make(dummy, &[0, 1], DUMMY_ROOM))
    }

    /// Whether this vehicle's engine can be changed.
    pub fn takes(&mut self, model: u16) -> bool {
        let Some(&(player, _)) = self.vehicles.get((model as usize).wrapping_sub(400)) else { return false };
        self.bank(player).is_some_and(|b| b.len() == 3)
    }
}

/// Where an address ends up in the .exe file.
fn file_offset(exe: &[u8], address: u32) -> Option<usize> {
    let u32_at = |o: usize| Some(u32::from_le_bytes(exe.get(o..o + 4)?.try_into().ok()?));
    let u16_at = |o: usize| Some(u16::from_le_bytes(exe.get(o..o + 2)?.try_into().ok()?) as usize);
    let pe = u32_at(0x3C)? as usize;
    let rva = address.checked_sub(u32_at(pe + 52)?)?;
    let first = pe + 24 + u16_at(pe + 20)?;
    (0..u16_at(pe + 6)?).find_map(|i| {
        let s = first + i * 40;
        let (start, size, raw) = (u32_at(s + 12)?, u32_at(s + 16)?, u32_at(s + 20)?);
        let into = rva.checked_sub(start).filter(|o| *o < size)?;
        Some(raw as usize + into as usize)
    })
}

fn build_bank(stock: &[Sound], which: &[usize], e: &Engine, room: usize) -> Vec<u8> {
    let kept: usize = stock.iter().zip(which).filter(|(_, w)| e[**w].is_none()).map(|(s, _)| s.clip.data.len() * 2).sum();
    let new: usize = which.iter().filter_map(|w| e[*w].as_ref()).map(|c| c.data.len() * 2).sum();
    let squeeze = (room.saturating_sub(kept + 64) as f64 / new.max(1) as f64).min(1.0);
    let sounds: Vec<Sound> = stock
        .iter()
        .zip(which)
        .map(|(s, w)| match &e[*w] {
            None => s.clone(),
            Some(c) => {
                let rate = (c.rate as f64 * squeeze) as u32;
                Sound { start: if SHAPE[*w].1 { 0 } else { -1 }, headroom: s.headroom, clip: c.resample(rate.max(2000)).matched(s.clip.loudness()) }
            }
        })
        .collect();
    let mut out = vec![0u8; BANK_HEADER];
    out[..2].copy_from_slice(&(sounds.len() as u16).to_le_bytes());
    for (i, s) in sounds.iter().enumerate() {
        let at = (out.len() - BANK_HEADER) as u32;
        let h = &mut out[4 + i * 12..16 + i * 12];
        h[..4].copy_from_slice(&at.to_le_bytes());
        h[4..8].copy_from_slice(&s.start.to_le_bytes());
        h[8..10].copy_from_slice(&(s.clip.rate as u16).to_le_bytes());
        h[10..12].copy_from_slice(&s.headroom.to_le_bytes());
        out.extend(s.clip.data.iter().flat_map(|s| s.to_le_bytes()));
    }
    out.truncate(BANK_HEADER + room);
    out
}

/// Build everyone's sounds for the game. Returns how many vehicles have them.
pub fn install(root: &Path, mods: &[VehicleMod], vehicles: &[VehicleModel]) -> io::Result<usize> {
    let shared = crate::shared::load(root);
    let alone = |v: &VehicleModel| shared.iter().map(|s| &s.package).find(|p| !p.has_model() && p.replaces.as_ref().is_some_and(|r| r.eq_ignore_ascii_case(&v.name)));
    let mut stock = None;
    let mut pak: Vec<u8> = vec![];
    let mut list = vec![];
    for v in vehicles {
        // your own folder for it, then the mod in its place, then other players'
        let mine = wavs_in(&folder(root, &v.name), 3);
        let m = mods.iter().find(|m| m.usable() && m.replaces.as_ref().is_some_and(|r| r.eq_ignore_ascii_case(&v.name)));
        let wavs = if mine.is_empty() { m.map(|m| m.wavs(root)).unwrap_or_default() } else { mine };
        let packed = m.and_then(|m| m.shared_sounds()).or_else(|| alone(v).map(|p| p.sounds(root)));
        let packed = packed.filter(|p| wavs.is_empty() && p.exists());
        if wavs.is_empty() && packed.is_none() {
            continue;
        }
        if stock.is_none() {
            stock = Stock::open(root);
        }
        let Some(stock) = &mut stock else { break };
        let engine = match packed {
            Some(p) => fs::read(p).ok().and_then(|d| decode(&d)),
            None => load(&wavs, stock),
        };
        let Some(engine) = engine else { continue };
        let (player, dummy) = stock.build(v.id, &engine);
        let mut add = |bank: Option<Vec<u8>>| {
            let bank = bank?;
            let at = pak.len() as u32;
            let len = (bank.len() - BANK_HEADER) as u32;
            pak.extend(bank);
            pak.resize(pak.len().next_multiple_of(SECTOR), 0);
            Some((at, len))
        };
        let entry = Entry { model: v.id, player: add(player), dummy: add(dummy) };
        if entry.player.is_some() || entry.dummy.is_some() {
            list.push(entry);
        }
    }
    if list.is_empty() {
        for f in [LIST, PAK] {
            match fs::remove_file(root.join(f)) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        }
        return Ok(0);
    }
    // the game reads a little past the end
    pak.resize(pak.len() + 4 * SECTOR, 0);
    for (f, d) in [(PAK, pak), (LIST, serde_json::to_vec_pretty(&list)?)] {
        let tmp = root.join(f).with_extension("new");
        fs::write(&tmp, d)?;
        fs::rename(&tmp, root.join(f))?;
    }
    Ok(list.len())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::GameInstall;

    pub fn wav(rate: u32, secs: f32, hz: f32) -> Vec<u8> {
        let n = (rate as f32 * secs) as u32;
        let mut d = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
        d.extend(16u32.to_le_bytes());
        d.extend([1, 0, 2, 0]); // stereo
        d.extend(rate.to_le_bytes());
        d.extend((rate * 4).to_le_bytes());
        d.extend([4, 0, 16, 0]);
        d.extend(b"data");
        d.extend((n * 4).to_le_bytes());
        for i in 0..n {
            let s = ((i as f32 / rate as f32 * hz * std::f32::consts::TAU).sin() * 20000.0) as i16;
            d.extend(s.to_le_bytes());
            d.extend(s.to_le_bytes());
        }
        d
    }

    #[test]
    fn files_are_known_by_name() {
        let names = |l: &[&str]| assign(&l.iter().map(PathBuf::from).collect::<Vec<_>>(), None).into_iter().map(|(i, p)| format!("{} {}", SOUNDS[i].0, p.display())).collect::<Vec<_>>();
        assert_eq!(names(&["Sanchez_Idle.wav", "rev 2.wav"]), ["idle Sanchez_Idle.wav", "rev rev 2.wav"]);
        assert_eq!(names(&["v8.wav"]).len(), 4);
        assert_eq!(names(&["a.wav", "b.wav"]).len(), 0);
        assert_eq!(names(&["engine.wav", "idle.wav"])[0], "idle idle.wav");
    }

    #[test]
    fn wavs_are_read_and_cut() {
        let c = read_wav(&wav(44100, 5.0, 100.0)).unwrap();
        assert_eq!((c.rate, c.data.len()), (44100, 220500));
        let c = c.cut(1.2, true).resample(MAX_RATE);
        assert!((26400..=26460).contains(&c.data.len()), "{}", c.data.len());
        // no click where it goes round
        let jump = (c.data[0] as i32 - c.data[c.data.len() - 1] as i32).abs();
        assert!(jump < 1500, "{jump}");
        let mut e: Engine = Default::default();
        e[1] = Some(c);
        assert_eq!(decode(&encode(&e)), Some(e.clone()));
        for n in [0, 5, 20, 400] {
            assert!(decode(&encode(&e)[..n]).is_none());
        }
        for n in 0..60 {
            let _ = read_wav(&wav(44100, 0.1, 100.0)[..n]);
        }
    }

    /// Every car's and bike's banks can be read, rebuilt, and fit.
    #[test]
    fn every_engine_can_be_replaced() {
        let Some(game) = GameInstall::guess().map(GameInstall::new) else { return };
        let Some(mut stock) = Stock::open(&game.root) else { return };
        let long = read_wav(&wav(44100, 20.0, 80.0)).unwrap();
        let full: Engine = std::array::from_fn(|i| Some(long.cut(SHAPE[i].0, SHAPE[i].1).resample(MAX_RATE)));
        let mut done = 0;
        for v in game.vehicles().unwrap() {
            for e in [full.clone(), [full[0].clone(), None, None, None, full[4].clone()]] {
                let (p, d) = stock.build(v.id, &e);
                for (b, room, n) in [(&p, PLAYER_ROOM, 3usize), (&d, DUMMY_ROOM, 2)] {
                    let Some(b) = b else { continue };
                    assert!(b.len() <= room + BANK_HEADER && b.len() > BANK_HEADER + 1000);
                    assert_eq!(b[0] as usize, n);
                    let at = |i: usize| u32::from_le_bytes(b[4 + i * 12..8 + i * 12].try_into().unwrap()) as usize;
                    assert!((0..n).all(|i| at(i) % 2 == 0 && at(i) + BANK_HEADER < b.len()));
                    let rate = |i: usize| u16::from_le_bytes([b[12 + i * 12], b[13 + i * 12]]);
                    assert!((0..n).all(|i| (7000..=32000).contains(&rate(i))), "{}: {}", v.name, rate(0));
                }
                done += (p.is_some() && d.is_some()) as usize;
            }
        }
        assert!(done > 300, "{done}");
        assert!(stock.takes(468) && stock.takes(411) && !stock.takes(481));
    }

    #[cfg(unix)]
    #[test]
    fn sounds_are_installed_and_removed() {
        let Some(game) = GameInstall::guess().map(GameInstall::new) else { return };
        if Stock::open(&game.root).is_none() {
            return;
        }
        let list = game.vehicles().unwrap();
        let root = std::env::temp_dir().join(format!("sa-coop-snd-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        for f in ["audio", "gta_sa.exe"] {
            std::os::unix::fs::symlink(game.root.join(f), root.join(f)).unwrap();
        }
        let dir = root.join(DIR).join("Sanchez");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("idle.wav"), wav(44100, 3.0, 60.0)).unwrap();
        // ... and the Infernus the Sanchez's cruising sound, as sound packs lay it out
        let stock = Stock::open(&root).unwrap();
        let n = stock.engine_banks.iter().position(|b| *b == 48).unwrap() + 1;
        let packed = root.join(DIR).join("infernus").join(format!("Bank_{n:03}"));
        fs::create_dir_all(&packed).unwrap();
        fs::write(packed.join("sound_002.wav"), wav(22050, 3.0, 60.0)).unwrap();
        assert_eq!(install(&root, &[], &list).unwrap(), 2);
        let l: Vec<Entry> = serde_json::from_slice(&fs::read(root.join(LIST)).unwrap()).unwrap();
        let get = |m| l.iter().find(|e| e.model == m).unwrap();
        assert!(get(468).player.is_none() && get(468).dummy.is_some());
        assert!(get(411).player.is_some() && get(411).dummy.is_none());
        let size = fs::metadata(root.join(PAK)).unwrap().len();
        assert!(l.iter().flat_map(|e| [e.player, e.dummy]).flatten().all(|(o, n)| o % 2048 == 0 && (o + n) as u64 + 4096 <= size));
        fs::remove_dir_all(root.join(DIR)).unwrap();
        assert_eq!(install(&root, &[], &list).unwrap(), 0);
        assert!(!root.join(PAK).exists());
        fs::remove_dir_all(&root).unwrap();
    }
}
