//! Readers for the stock San Andreas data files the mod needs:
//! peds.ide (character models), vehicles.ide, shopping.dat (CJ clothes),
//! data/Paths/NODES*.DAT (road graph for server-side traffic), and exe version detection.

pub mod model;
pub mod shared;
pub mod handling;
pub mod wheels;
pub mod handling_sheet;
pub mod mods;
pub mod skins;
pub mod sounds;
pub mod vehicle_mods;

use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PedModel {
    pub id: u16,
    pub name: String,
    /// texture archive
    #[serde(default)]
    pub txd: String,
    pub ped_type: String,
    /// how they stand and walk ("man", "woman", "fatman", ...)
    #[serde(default)]
    pub anim_group: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VehicleModel {
    pub id: u16,
    pub name: String,
    pub kind: String,
    /// texture archive
    #[serde(default)]
    pub txd: String,
    /// its name in handling.cfg
    #[serde(default)]
    pub handling: String,
    /// key of its shown name in the game's text
    #[serde(default)]
    pub title_key: String,
    /// rear wheel size compared to the front
    #[serde(default)]
    pub rear_wheel_ratio: f32,
    /// front wheel diameter, metres
    #[serde(default)]
    pub wheel_size: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ClothingOption {
    pub texture: String,
    pub nametag: String,
    pub model: String,
    pub body_part: u8,
}

pub fn body_part_name(part: u8) -> &'static str {
    match part {
        0 => "Torso",
        1 => "Hair",
        2 => "Legs",
        3 => "Shoes",
        13 => "Necklace",
        14 => "Watch",
        15 => "Glasses",
        16 => "Hat",
        17 => "Special",
        _ => "Other",
    }
}

/// Body parts shown in the clothes editor, in display order.
pub const BODY_PARTS: [u8; 8] = [1, 0, 2, 3, 13, 14, 15, 16];

fn csv_fields(line: &str) -> Vec<String> {
    line.split(',').map(|s| s.trim().to_string()).collect()
}

fn strip_comment(line: &str) -> &str {
    line.split('#').next().unwrap_or("").trim()
}

/// Parse an .ide file and return the rows of the given section (`peds`, `cars`, ...).
fn ide_section(text: &str, section: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut inside = false;
    for raw in text.lines() {
        let line = strip_comment(raw);
        if line.is_empty() {
            continue;
        }
        if !inside {
            if line.eq_ignore_ascii_case(section) {
                inside = true;
            }
            continue;
        }
        if line.eq_ignore_ascii_case("end") {
            inside = false;
            continue;
        }
        rows.push(csv_fields(line));
    }
    rows
}

pub fn parse_peds(text: &str) -> Vec<PedModel> {
    let mut v: Vec<PedModel> = ide_section(text, "peds")
        .into_iter()
        .filter_map(|f| {
            let id = f.first()?.parse().ok()?;
            let name = f.get(1)?.clone();
            let ped_type = f.get(3).cloned().unwrap_or_default();
            let txd = f.get(2).cloned().unwrap_or_default();
            let anim_group = f.get(5).cloned().unwrap_or_default();
            Some(PedModel { id, name, txd, ped_type, anim_group })
        })
        .collect();
    v.sort_by_key(|p| p.id);
    v
}

pub fn parse_vehicles(text: &str) -> Vec<VehicleModel> {
    ide_section(text, "cars")
        .into_iter()
        .filter_map(|f| {
            // the game splits on spaces as well as commas, and some rows rely on it
            let f: Vec<&str> = f.iter().flat_map(|x| x.split_whitespace()).collect();
            let size = |i: usize| f.get(i).and_then(|v| v.parse::<f32>().ok()).filter(|v| *v > 0.05);
            let text = |i: usize| f.get(i).map(|v| v.to_string()).unwrap_or_default();
            Some(VehicleModel {
                id: f.first()?.parse().ok()?,
                name: f.get(1)?.to_string(),
                txd: text(2),
                kind: text(3),
                handling: text(4),
                title_key: text(5),
                wheel_size: size(12).unwrap_or(0.7),
                rear_wheel_ratio: size(12).zip(size(13)).map_or(1.0, |(front, rear)| rear / front),
            })
        })
        .collect()
}

/// carcols.dat: the paint palette, and the combinations each vehicle comes in.
#[derive(Clone, Debug, Default)]
pub struct CarColours {
    pub palette: Vec<[u8; 3]>,
    stock: std::collections::HashMap<String, Vec<[u8; 4]>>,
}

impl CarColours {
    pub fn parse(text: &str) -> CarColours {
        let mut out = CarColours::default();
        let mut section = "";
        for line in text.lines() {
            let l = strip_comment(line);
            let l = l.trim();
            match l {
                "" => {}
                "col" => section = "col",
                "car" => section = "car",
                "car4" => section = "car4",
                "end" => section = "",
                _ => {
                    let (name, rest) = if section == "col" { ("", l) } else { l.split_once(',').unwrap_or((l, "")) };
                    let n: Vec<u8> = rest.split(|c: char| !c.is_ascii_digit()).filter_map(|v| v.parse().ok()).collect();
                    match section {
                        "col" if n.len() >= 3 => out.palette.push([n[0], n[1], n[2]]),
                        "car" | "car4" => {
                            let step = if section == "car" { 2 } else { 4 };
                            let sets = n.chunks_exact(step).map(|c| [c[0], c[1], c.get(2).copied().unwrap_or(0), c.get(3).copied().unwrap_or(0)]).collect();
                            out.stock.insert(name.trim().to_ascii_lowercase(), sets);
                        }
                        _ => {}
                    }
                }
            }
        }
        out
    }

    /// The colours this vehicle is sold in (palette numbers).
    pub fn stock(&self, vehicle: &str) -> &[[u8; 4]] {
        self.stock.get(&vehicle.to_ascii_lowercase()).map_or(&[], |v| v)
    }

    pub fn rgb(&self, set: [u8; 4]) -> [[u8; 3]; 4] {
        set.map(|i| self.palette.get(i as usize).copied().unwrap_or([200; 3]))
    }
}

/// Look up `keys` in the main table of a SA text file (.gxt).
fn gxt_lookup(d: &[u8], keys: &[&str]) -> Vec<Option<String>> {
    let u32_at = |o: usize| Some(u32::from_le_bytes(d.get(o..o.checked_add(4)?)?.try_into().ok()?));
    // the game's key hash: CRC-32 without the final flip
    let hash = |k: &str| {
        k.bytes().fold(u32::MAX, |mut c, b| {
            c ^= b.to_ascii_uppercase() as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
            }
            c
        })
    };
    let read = || -> Option<(std::collections::HashMap<u32, usize>, usize)> {
        if d.get(4..8)? != b"TABL" || d.get(12..16)? != b"MAIN" {
            return None;
        }
        let t = u32_at(20)? as usize;
        let size = u32_at(t.checked_add(4)?)? as usize;
        let map = (0..size / 8).map_while(|i| Some((u32_at(t + 12 + i * 8)?, u32_at(t + 8 + i * 8)? as usize))).collect();
        Some((map, t.checked_add(16)?.checked_add(size)?))
    };
    let Some((map, text)) = read() else { return vec![None; keys.len()] };
    keys.iter()
        .map(|k| {
            let s = d.get(text.checked_add(*map.get(&hash(k))?)?..)?;
            let end = s.iter().position(|c| *c == 0)?;
            Some(s[..end].iter().map(|c| *c as char).collect())
        })
        .collect()
}

/// Clothes + haircuts from shopping.dat (`section Clothes` / `section Haircuts`).
/// Rows look like: `vestblack  VESTA  vest  0  respect 2  sexy 3  10`.
pub fn parse_clothes(text: &str) -> Vec<ClothingOption> {
    let mut out = Vec::new();
    let mut in_section = false;
    for raw in text.lines() {
        let line = strip_comment(raw);
        if line.is_empty() {
            continue;
        }
        let mut tok = line.split_whitespace();
        let first = tok.next().unwrap_or("");
        if first.eq_ignore_ascii_case("section") {
            let name = tok.next().unwrap_or("");
            in_section = name.eq_ignore_ascii_case("Clothes") || name.eq_ignore_ascii_case("Haircuts");
            continue;
        }
        if first.eq_ignore_ascii_case("end") {
            in_section = false;
            continue;
        }
        if !in_section {
            continue;
        }
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 4 {
            continue;
        }
        let Ok(body_part) = f[3].parse::<u8>() else { continue };
        out.push(ClothingOption {
            texture: f[0].to_string(),
            nametag: f[1].to_string(),
            model: f[2].to_string(),
            body_part,
        });
    }
    out
}

// ---------------------------------------------------------------------------
// Road graph (NODES*.DAT)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
pub struct PathNode {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    /// Lane width hint (raw / 8).
    pub width: f32,
}

/// Vehicle road network: nodes with directed adjacency.
#[derive(Default)]
pub struct RoadGraph {
    pub nodes: Vec<PathNode>,
    /// Vehicle graph: only the directions traffic may legally drive (one-way
    /// streets and each highway carriageway are one-way); boat routes dropped.
    pub links: Vec<Vec<u32>>,
    /// Parallel to `links`: sideways offset (metres, to the right of the travel
    /// direction) of the lane a car drives in on that link.
    pub lane_offsets: Vec<Vec<f32>>,
    /// 64x64 spatial grid over the map (-3000..3000), bucket -> node indices.
    grid: Vec<Vec<u32>>,
}

const GRID: usize = 64;
/// Lane width the game uses for traffic.
const LANE_WIDTH: f32 = 5.0;
const MAP_MIN: f32 = -3000.0;
const CELL: f32 = 6000.0 / GRID as f32;

fn cell_of(x: f32, y: f32) -> (usize, usize) {
    let cx = (((x - MAP_MIN) / CELL) as isize).clamp(0, GRID as isize - 1) as usize;
    let cy = (((y - MAP_MIN) / CELL) as isize).clamp(0, GRID as isize - 1) as usize;
    (cx, cy)
}

impl RoadGraph {
    /// Load NODES0.DAT .. NODES63.DAT from `paths_dir` and keep only vehicle nodes.
    pub fn load(paths_dir: &Path) -> io::Result<RoadGraph> {
        Self::load_kind(paths_dir, false)
    }

    /// Pedestrian path network (pavements, crossings, paths) from the same files.
    pub fn load_peds(paths_dir: &Path) -> io::Result<RoadGraph> {
        Self::load_kind(paths_dir, true)
    }

    /// Each area file holds vehicle nodes first, then ped nodes; links address
    /// nodes by (area, index within that area).
    fn load_kind(paths_dir: &Path, peds: bool) -> io::Result<RoadGraph> {
        // (area, node index within area) -> global index
        let mut area_files: Vec<Option<Vec<u8>>> = Vec::with_capacity(64);
        for area in 0..64 {
            let p = find_case_insensitive(paths_dir, &format!("NODES{area}.DAT"));
            area_files.push(p.and_then(|p| fs::read(p).ok()));
        }
        let mut base = vec![u32::MAX; 64];
        // per area: first node index of the wanted kind, and how many
        let mut first = vec![0u32; 64];
        let mut veh_counts = vec![0u32; 64];
        let mut g = RoadGraph::default();
        let mut node_flags: Vec<u32> = Vec::new();
        for (area, data) in area_files.iter().enumerate() {
            let Some(d) = data else { continue };
            if d.len() < 20 {
                continue;
            }
            let nveh = u32::from_le_bytes(d[4..8].try_into().unwrap());
            let nped = u32::from_le_bytes(d[8..12].try_into().unwrap());
            base[area] = g.nodes.len() as u32;
            first[area] = if peds { nveh } else { 0 };
            veh_counts[area] = if peds { nped } else { nveh };
            for i in 0..veh_counts[area] as usize {
                let o = 20 + (first[area] as usize + i) * 28;
                if o + 28 > d.len() {
                    break;
                }
                let rd = |off: usize| i16::from_le_bytes([d[o + off], d[o + off + 1]]) as f32 / 8.0;
                // byte 22 = path width (byte 24.. is the flags dword holding the link count)
                g.nodes.push(PathNode { x: rd(8), y: rd(10), z: rd(12), width: d[o + 22] as f32 / 8.0 });
                g.links.push(Vec::new());
                g.lane_offsets.push(Vec::new());
                node_flags.push(u32::from_le_bytes(d[o + 24..o + 28].try_into().unwrap()));
            }
        }
        // Navi nodes (lane counts + road direction) of every area, for the
        // vehicle graph: (x, y, dir_x, dir_y, flags).
        let mut navis: Vec<Vec<(f32, f32, f32, f32, u32)>> = vec![Vec::new(); 64];
        if !peds {
            for (area, data) in area_files.iter().enumerate() {
                let Some(d) = data else { continue };
                if d.len() < 20 {
                    continue;
                }
                let n = u32::from_le_bytes(d[0..4].try_into().unwrap()) as usize;
                let nnavi = u32::from_le_bytes(d[12..16].try_into().unwrap()) as usize;
                for i in 0..nnavi {
                    let o = 20 + n * 28 + i * 14;
                    if o + 14 > d.len() {
                        break;
                    }
                    let x = i16::from_le_bytes([d[o], d[o + 1]]) as f32 / 8.0;
                    let y = i16::from_le_bytes([d[o + 2], d[o + 3]]) as f32 / 8.0;
                    let dx = d[o + 8] as i8 as f32 / 100.0;
                    let dy = d[o + 9] as i8 as f32 / 100.0;
                    let fl = u32::from_le_bytes(d[o + 10..o + 14].try_into().unwrap());
                    navis[area].push((x, y, dx, dy, fl));
                }
            }
        }
        for (area, data) in area_files.iter().enumerate() {
            let Some(d) = data else { continue };
            if d.len() < 20 || base[area] == u32::MAX {
                continue;
            }
            let n = u32::from_le_bytes(d[0..4].try_into().unwrap()) as usize;
            let nnavi = u32::from_le_bytes(d[12..16].try_into().unwrap()) as usize;
            let links_off = 20 + n * 28 + nnavi * 14;
            let total_links = u32::from_le_bytes(d[16..20].try_into().unwrap()) as usize;
            let navi_links_off = links_off + total_links * 4 + 768;
            for i in 0..veh_counts[area] as usize {
                let o = 20 + (first[area] as usize + i) * 28;
                let link_base = u16::from_le_bytes([d[o + 16], d[o + 17]]) as usize;
                let flags = u32::from_le_bytes(d[o + 24..o + 28].try_into().unwrap());
                let nlinks = (flags & 0xF) as usize;
                let from = base[area] + i as u32;
                for l in 0..nlinks {
                    let lo = links_off + (link_base + l) * 4;
                    if lo + 4 > d.len() {
                        break;
                    }
                    let ta = u16::from_le_bytes([d[lo], d[lo + 1]]) as usize;
                    let tn = u16::from_le_bytes([d[lo + 2], d[lo + 3]]) as u32;
                    if ta < 64 && base[ta] != u32::MAX && tn >= first[ta] && tn - first[ta] < veh_counts[ta] {
                        let to = base[ta] + tn - first[ta];
                        if peds {
                            g.links[from as usize].push(to);
                            g.lane_offsets[from as usize].push(0.0);
                            continue;
                        }
                        // boat routes aren't roads
                        if node_flags[from as usize] & 0x80 != 0 || node_flags[to as usize] & 0x80 != 0 {
                            continue;
                        }
                        let a = g.nodes[from as usize];
                        let b = g.nodes[to as usize];
                        let (sx, sy) = (b.x - a.x, b.y - a.y);
                        let mut offset = LANE_WIDTH * 0.5 + a.width * 0.5;
                        let lo = navi_links_off + (link_base + l) * 2;
                        if lo + 2 <= d.len() {
                            let nv = u16::from_le_bytes([d[lo], d[lo + 1]]);
                            let (na, ni) = ((nv >> 10) as usize, (nv & 0x3FF) as usize);
                            if let Some(&(_, _, dx, dy, fl)) = navis.get(na).and_then(|v| v.get(ni)) {
                                // "left" lanes run along the navi direction, "right" lanes against it
                                let left = (fl >> 8) & 7;
                                let right = (fl >> 11) & 7;
                                let along = dx * sx + dy * sy >= 0.0;
                                let (mine, other) = if along { (left, right) } else { (right, left) };
                                if mine == 0 && other > 0 {
                                    continue; // wrong way up a one-way road
                                }
                                let median = (fl & 0xFF) as f32 / 8.0;
                                offset = if other == 0 {
                                    // one-way: lanes centred on the path; use the rightmost
                                    LANE_WIDTH * (mine.max(1) as f32 - 1.0) * 0.5
                                } else {
                                    LANE_WIDTH * 0.5 + median * 0.5
                                };
                            }
                        }
                        g.links[from as usize].push(to);
                        g.lane_offsets[from as usize].push(offset);
                    }
                }
            }
        }
        g.grid = vec![Vec::new(); GRID * GRID];
        for (i, n) in g.nodes.iter().enumerate() {
            let (cx, cy) = cell_of(n.x, n.y);
            g.grid[cy * GRID + cx].push(i as u32);
        }
        Ok(g)
    }

    /// Lane offset for driving `a` -> `b`, if that's a link.
    pub fn lane_offset(&self, a: u32, b: u32) -> Option<f32> {
        let i = self.links.get(a as usize)?.iter().position(|&n| n == b)?;
        self.lane_offsets.get(a as usize)?.get(i).copied()
    }

    /// Node indices within `radius` of (x, y).
    pub fn nodes_near(&self, x: f32, y: f32, radius: f32) -> Vec<u32> {
        let (x0, y0) = cell_of(x - radius, y - radius);
        let (x1, y1) = cell_of(x + radius, y + radius);
        let r2 = radius * radius;
        let mut out = Vec::new();
        for cy in y0..=y1 {
            for cx in x0..=x1 {
                for &i in &self.grid[cy * GRID + cx] {
                    let n = self.nodes[i as usize];
                    let (dx, dy) = (n.x - x, n.y - y);
                    if dx * dx + dy * dy <= r2 {
                        out.push(i);
                    }
                }
            }
        }
        out
    }
}

fn find_case_insensitive(dir: &Path, name: &str) -> Option<PathBuf> {
    let direct = dir.join(name);
    if direct.exists() {
        return Some(direct);
    }
    fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).find(|p| {
        p.file_name().and_then(|f| f.to_str()).is_some_and(|f| f.eq_ignore_ascii_case(name))
    })
}

// ---------------------------------------------------------------------------
// Game install
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExeVersion {
    /// The only version the hook supports (all addresses are for this build).
    V1_0Us,
    V1_0Eu,
    /// Steam "v3.0" re-release. Must be downgraded to 1.0 US.
    Steam3_0,
    Unknown(u64),
    Missing,
}

impl ExeVersion {
    pub fn describe(self) -> String {
        match self {
            ExeVersion::V1_0Us => "1.0 US: supported".into(),
            ExeVersion::V1_0Eu => "1.0 EU: not supported, downgrade to 1.0 US".into(),
            ExeVersion::Steam3_0 => "Steam v3.0: downgrade to 1.0 US required".into(),
            ExeVersion::Unknown(sz) => format!("unknown exe ({sz} bytes)"),
            ExeVersion::Missing => "no game exe found".into(),
        }
    }
}

pub struct GameInstall {
    pub root: PathBuf,
}

impl GameInstall {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Likely Steam install locations on Linux and Windows.
    pub fn guess() -> Option<PathBuf> {
        let mut c: Vec<PathBuf> = Vec::new();
        if let Some(home) = std::env::var_os("HOME") {
            let h = PathBuf::from(home);
            for s in [".steam/steam", ".steam/debian-installation", ".local/share/Steam"] {
                c.push(h.join(s).join("steamapps/common/Grand Theft Auto San Andreas"));
            }
        }
        c.push(PathBuf::from(r"C:\Program Files (x86)\Steam\steamapps\common\Grand Theft Auto San Andreas"));
        c.into_iter().find(|p| p.join("data/peds.ide").exists())
    }

    pub fn data(&self, rel: &str) -> PathBuf {
        self.root.join("data").join(rel)
    }

    /// The exe the injector should launch: prefer a downgraded gta_sa.exe.
    pub fn exe(&self) -> Option<PathBuf> {
        ["gta_sa.exe", "gta-sa.exe"].iter().map(|n| self.root.join(n)).find(|p| p.exists())
    }

    pub fn exe_version(&self) -> ExeVersion {
        let Some(exe) = self.exe() else { return ExeVersion::Missing };
        match fs::metadata(exe).map(|m| m.len()).unwrap_or(0) {
            14_383_616 => ExeVersion::V1_0Us,
            14_405_632 => ExeVersion::V1_0Eu,
            5_971_456 => ExeVersion::Steam3_0,
            n => ExeVersion::Unknown(n),
        }
    }

    pub fn peds(&self) -> io::Result<Vec<PedModel>> {
        Ok(parse_peds(&read_lossy(&self.data("peds.ide"))?))
    }

    pub fn vehicles(&self) -> io::Result<Vec<VehicleModel>> {
        Ok(parse_vehicles(&read_lossy(&self.data("vehicles.ide"))?))
    }

    pub fn car_colours(&self) -> io::Result<CarColours> {
        Ok(CarColours::parse(&read_lossy(&self.data("carcols.dat"))?))
    }

    /// Names as the game shows them ("Landstalker"), by model id.
    pub fn vehicle_titles(&self, vehicles: &[VehicleModel]) -> std::collections::HashMap<u16, String> {
        let text = std::fs::read(self.root.join("text/american.gxt")).unwrap_or_default();
        let keys: Vec<&str> = vehicles.iter().map(|v| v.title_key.as_str()).collect();
        vehicles.iter().zip(gxt_lookup(&text, &keys)).filter_map(|(v, t)| Some((v.id, t.filter(|t| !t.is_empty())?))).collect()
    }

    pub fn clothes(&self) -> io::Result<Vec<ClothingOption>> {
        Ok(parse_clothes(&read_lossy(&self.data("shopping.dat"))?))
    }

    pub fn ped_graph(&self) -> io::Result<RoadGraph> {
        RoadGraph::load_peds(&self.data("Paths"))
    }

    pub fn road_graph(&self) -> io::Result<RoadGraph> {
        RoadGraph::load(&self.data("Paths"))
    }
}

fn read_lossy(p: &Path) -> io::Result<String> {
    Ok(String::from_utf8_lossy(&fs::read(p)?).into_owned())
}

// ---------------------------------------------------------------- tuning

/// A tuning part from veh_mods.ide.
#[derive(Clone, Debug, PartialEq)]
pub struct VehiclePart {
    pub id: u16,
    pub name: String,
    pub category: &'static str,
    pub label: String,
}

/// Everything the mod shop knows: parts, which car takes which, linked pairs,
/// universal wheels, and the colour palette.
#[derive(Clone, Debug, Default)]
pub struct TuningData {
    pub parts: Vec<VehiclePart>,
    /// lower-case car model name -> part ids from carmods.dat
    pub per_car: std::collections::HashMap<String, Vec<u16>>,
    /// left part id -> right part id (installed together)
    pub links: Vec<(u16, u16)>,
    pub wheels: Vec<u16>,
    /// (index, name) of carcols.dat colours
    pub colours: Vec<(u8, String)>,
}

pub const PART_CATEGORIES: &[&str] = &["Spoilers", "Hoods", "Vents", "Roofs", "Side skirts", "Exhausts", "Front bumpers", "Rear bumpers", "Bullbars", "Lights", "Nitro", "Wheels", "Extras"];

fn part_category(name: &str) -> &'static str {
    let p = name.split('_').next().unwrap_or("");
    match p {
        "spl" => "Spoilers",
        "bnt" => "Hoods",
        "bntl" | "bntr" => "Vents",
        "rf" => "Roofs",
        "wg" => "Side skirts",
        "exh" => "Exhausts",
        "fbmp" => "Front bumpers",
        "rbmp" => "Rear bumpers",
        "fbb" | "bbb" | "misc" => "Bullbars",
        "lgt" => "Lights",
        "nto" => "Nitro",
        "wheel" => "Wheels",
        _ => "Extras",
    }
}

/// Names the in-game mod shops use, where they're well known.
fn shop_name(id: u16) -> Option<&'static str> {
    Some(match id {
        1000 => "Pro", 1001 => "Win", 1002 => "Drag", 1003 => "Alpha", 1004 => "Champ scoop", 1005 => "Fury scoop",
        1006 => "Roof scoop", 1007 | 1017 => "Sideskirt", 1008 => "Nitro 5x", 1009 => "Nitro 2x", 1010 => "Nitro 10x",
        1011 => "Race scoop", 1012 => "Worx scoop", 1013 => "Round fog lamps", 1014 => "Champ", 1015 => "Race", 1016 => "Worx",
        1018 => "Upswept", 1019 => "Twin", 1020 => "Large", 1021 => "Medium", 1022 => "Small", 1023 => "Fury",
        1024 => "Square fog lamps", 1025 => "Offroad", 1073 => "Shadow", 1074 => "Mega", 1075 => "Rimshine", 1076 => "Wires",
        1077 => "Classic", 1078 => "Twist", 1079 => "Cutter", 1080 => "Switch", 1081 => "Grove", 1082 => "Import",
        1083 => "Dollar", 1084 => "Trance", 1085 => "Atomic", 1086 => "Stereo (bass boost)", 1087 => "Hydraulics",
        1096 => "Ahab", 1097 => "Virtual", 1098 => "Access",
        _ => return None,
    })
}

fn part_label(id: u16, name: &str) -> String {
    if let Some(n) = shop_name(id) {
        return n.to_string();
    }
    if let Some(n) = wheels::label(id) {
        return n;
    }
    let t: Vec<&str> = name.split('_').collect();
    let style = if t.contains(&"a") {
        "Alien"
    } else if t.contains(&"c") {
        "X-Flow"
    } else if t.contains(&"lr") {
        "Lowrider"
    } else {
        "Custom"
    };
    let what = match (t[0], t.last().copied()) {
        ("bntl" | "bntr", Some("ov")) => return "Oval".into(),
        ("bntl" | "bntr", Some("sq")) => return "Square".into(),
        ("fbb", _) => "Front ",
        ("bbb", _) => "Rear ",
        _ => "",
    };
    let number = name.chars().last().filter(char::is_ascii_digit).map(|c| format!(" {c}")).unwrap_or_default();
    format!("{what}{style}{number}")
}

impl TuningData {
    pub fn parse(ide: &str, carmods: &str, carcols: &str) -> TuningData {
        let mut d = TuningData::default();
        let mut in_objs = false;
        for line in ide.lines() {
            let l = line.split('#').next().unwrap_or("").trim();
            match l {
                "objs" => in_objs = true,
                "end" => in_objs = false,
                _ if in_objs => {
                    let f: Vec<&str> = l.split(',').map(|x| x.trim()).collect();
                    if f.len() >= 2 {
                        if let Ok(id) = f[0].parse::<u16>() {
                            let name = f[1].to_ascii_lowercase();
                            d.parts.push(VehiclePart { id, category: part_category(&name), label: part_label(id, &name), name });
                        }
                    }
                }
                _ => {}
            }
        }
        let by_name = |d: &TuningData, n: &str| d.parts.iter().find(|p| p.name == n.trim().to_ascii_lowercase()).map(|p| p.id);
        let mut section = "";
        for line in carmods.lines() {
            let l = line.split('#').next().unwrap_or("").trim();
            if l.is_empty() {
                continue;
            }
            if matches!(l, "link" | "mods" | "wheel") {
                section = if l == "link" { "link" } else if l == "mods" { "mods" } else { "wheel" };
                continue;
            }
            if l == "end" {
                section = "";
                continue;
            }
            let f: Vec<&str> = l.split(',').map(|x| x.trim()).filter(|x| !x.is_empty()).collect();
            match section {
                "link" if f.len() >= 2 => {
                    if let (Some(a), Some(b)) = (by_name(&d, f[0]), by_name(&d, f[1])) {
                        d.links.push((a, b));
                    }
                }
                "mods" if f.len() >= 2 => {
                    let ids: Vec<u16> = f[1..].iter().filter_map(|n| by_name(&d, n)).collect();
                    d.per_car.entry(f[0].to_ascii_lowercase()).or_default().extend(ids);
                }
                _ => {}
            }
        }
        let mut wheels: Vec<u16> = d.parts.iter().filter(|p| p.category == "Wheels").map(|p| p.id).collect();
        wheels.sort();
        d.wheels = wheels;
        let mut in_col = false;
        let mut idx = 0u16;
        for line in carcols.lines() {
            let l = line.trim();
            if l == "col" {
                in_col = true;
                continue;
            }
            if !in_col {
                continue;
            }
            if l == "end" {
                break;
            }
            if l.is_empty() || l.starts_with('#') {
                continue;
            }
            // "r,g,b   # 3 cherry red   red"
            let name = l
                .split_once('#')
                .map(|(_, c)| {
                    let c = c.trim();
                    let c = c.trim_start_matches(|ch: char| ch.is_ascii_digit()).trim();
                    c.split('\t').next().unwrap_or(c).trim().to_string()
                })
                .unwrap_or_default();
            let name = if name.is_empty() { format!("Colour {idx}") } else { name };
            if idx <= 255 {
                d.colours.push((idx as u8, name));
            }
            idx += 1;
        }
        d
    }

    pub fn part(&self, id: u16) -> Option<&VehiclePart> {
        self.parts.iter().find(|p| p.id == id)
    }

    /// Parts that fit this car (by vehicles.ide name), plus universal wheels,
    /// stereo and hydraulics. Right-hand halves of linked pairs are hidden
    /// (they're installed with their left half).
    pub fn parts_for(&self, car_name: &str) -> Vec<&VehiclePart> {
        let mut ids: Vec<u16> = self.per_car.get(&car_name.to_ascii_lowercase()).cloned().unwrap_or_default();
        ids.extend(self.wheels.iter().copied());
        for extra in ["stereo", "hydralics"] {
            if let Some(p) = self.parts.iter().find(|p| p.name == extra) {
                ids.push(p.id);
            }
        }
        ids.retain(|id| !self.links.iter().any(|(_, r)| r == id));
        ids.sort();
        ids.dedup();
        ids.iter().filter_map(|&id| self.part(id)).collect()
    }

    /// The same, for any kind of vehicle (as in vehicles.ide).
    pub fn parts_for_kind(&self, name: &str, kind: &str) -> Vec<&VehiclePart> {
        match kind.to_ascii_lowercase().as_str() {
            "car" => self.parts_for(name).into_iter().filter(|p| !wheels::is_bike(p.id)).collect(),
            "quad" => self.parts.iter().filter(|p| p.category == "Wheels" && !wheels::is_bike(p.id)).collect(),
            "bike" | "bmx" => self.parts.iter().filter(|p| wheels::is_bike(p.id)).collect(),
            _ => vec![],
        }
    }

    /// Where on the car a part goes; each place takes one part.
    pub fn slot(&self, id: u16) -> &str {
        self.part(id).map_or("", |p| p.name.split('_').next().unwrap_or(""))
    }

    /// Put a part on in place of whatever is there.
    pub fn install(&self, parts: &mut Vec<u16>, id: u16) {
        parts.retain(|p| self.slot(*p) != self.slot(id));
        parts.push(id);
    }

    pub fn linked(&self, id: u16) -> Option<u16> {
        self.links.iter().find(|(l, _)| *l == id).map(|(_, r)| *r)
    }
}

impl GameInstall {
    pub fn tuning(&self) -> io::Result<TuningData> {
        let ide = read_lossy(&self.data("maps/veh_mods/veh_mods.ide"))?;
        let carmods = read_lossy(&self.data("carmods.dat"))?;
        let carcols = read_lossy(&self.data("carcols.dat")).unwrap_or_default();
        Ok(TuningData::parse(&wheels::ide(&ide), &carmods, &carcols))
    }
}

#[cfg(test)]
mod tuning_tests {
    use super::*;

    #[test]
    fn one_part_per_place() {
        let d = TuningData::parse("objs\n1, spl_a, x\n2, spl_b, x\n3, fbb_x, x\n4, bbb_x, x\nend", "", "");
        let mut on = vec![];
        for id in [1, 3, 4, 2] {
            d.install(&mut on, id);
        }
        assert_eq!(on, [3, 4, 2]);
    }

    #[test]
    fn road_graph_respects_one_way_roads() {
        let Some(root) = GameInstall::guess() else { return };
        let g = GameInstall::new(root).road_graph().unwrap();
        let mut two_way = 0;
        let mut one_way = 0;
        let mut dead_ends = 0;
        for (a, l) in g.links.iter().enumerate() {
            let has_in = g.links.iter().any(|o| o.contains(&(a as u32))) ;
            if l.is_empty() && has_in {
                dead_ends += 1;
            }
            for &b in l {
                if g.links[b as usize].contains(&(a as u32)) { two_way += 1 } else { one_way += 1 }
            }
        }
        eprintln!("links: {two_way} two-way, {one_way} one-way, {dead_ends} dead ends of {} nodes", g.nodes.len());
        assert!(one_way > 5000, "one-way roads not detected: {one_way}");
        assert!(g.nodes.iter().zip(&g.links).all(|(n, l)| l.is_empty() || n.z > -50.0));
    }

    #[test]
    fn tuning_data_loads() {
        let Some(root) = GameInstall::guess() else { return };
        let t = GameInstall::new(root).tuning().unwrap();
        assert!(t.parts.len() > 180, "{}", t.parts.len());
        assert_eq!(t.wheels.len(), 17 + wheels::COUNT as usize);
        assert!(t.colours.len() >= 127, "{}", t.colours.len());
        assert_eq!(t.colours[3].1, "cherry red");
        let sultan = t.parts_for("sultan");
        assert!(sultan.iter().any(|p| p.label == "Nitro 10x"));
        assert!(sultan.iter().any(|p| p.category == "Exhausts" && p.label.starts_with("Alien")));
        assert!(sultan.iter().any(|p| p.label == "Hydraulics"));
        assert!(t.linked(1007).is_some() || t.linked(1017).is_some());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ped_rows() {
        let t = "peds\n0, null, generic, PLAYER1, STAT_PLAYER, player, 0, 0, null, 9,9, PED_TYPE_PLAYER, V, V\n7, male01, male01, CIVMALE, x\nend\n";
        let p = parse_peds(t);
        assert_eq!(p.len(), 2);
        assert_eq!(p[1].name, "male01");
    }

    #[test]
    fn parses_clothes_rows() {
        let t = "section Clothes\n # comment\n vestblack VESTA vest 0 respect 2 sexy 3 10\nend\nsection Food\n burger B b 0\nend\n";
        let c = parse_clothes(t);
        assert_eq!(c, vec![ClothingOption { texture: "vestblack".into(), nametag: "VESTA".into(), model: "vest".into(), body_part: 0 }]);
    }

    /// Runs against the real install when present.
    #[test]
    fn real_install_if_present() {
        let Some(root) = GameInstall::guess() else { return };
        let g = GameInstall::new(root);
        assert!(g.peds().unwrap().len() > 200);
        assert!(g.clothes().unwrap().len() > 100);
        let roads = g.road_graph().unwrap();
        assert!(roads.nodes.len() > 10_000, "nodes: {}", roads.nodes.len());
        assert!(roads.links.iter().filter(|l| !l.is_empty()).count() > 10_000);
    }
}

#[cfg(test)]
mod path_tests {
    use super::*;

    #[test]
    fn ped_paths_load_and_connect() {
        let Some(root) = GameInstall::guess() else { return };
        let g = GameInstall::new(root);
        let peds = g.ped_graph().unwrap();
        let cars = g.road_graph().unwrap();
        assert!(peds.nodes.len() > 10_000, "ped nodes: {}", peds.nodes.len());
        let linked = peds.links.iter().filter(|l| !l.is_empty()).count();
        assert!(linked * 10 > peds.nodes.len() * 9, "most ped nodes have links");
        // Links are short hops, not jumps across the map.
        for (i, l) in peds.links.iter().enumerate().take(5000) {
            for &j in l {
                let (a, b) = (peds.nodes[i], peds.nodes[j as usize]);
                assert!(((a.x - b.x).powi(2) + (a.y - b.y).powi(2)).sqrt() < 120.0);
            }
        }
        // Grove Street has pavements.
        assert!(!peds.nodes_near(2495.0, -1687.0, 60.0).is_empty());
        assert_eq!(cars.nodes.len(), 30587);
    }
}
