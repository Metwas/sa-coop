//! Reading the game's character models (IMG archives, RenderWare DFF meshes
//! and TXD textures, IFP animations) and laying them out for a GPU to draw.
//!
//! Custom skins come from anywhere, so every read is bounds-checked: a broken
//! file gives `None`, never a panic.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::Arc;

pub mod vehicle;

// ------------------------------------------------------------ byte reading

struct Rd<'a> {
    d: &'a [u8],
    o: usize,
}

impl<'a> Rd<'a> {
    fn new(d: &'a [u8]) -> Self {
        Rd { d, o: 0 }
    }
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let s = self.d.get(self.o..self.o.checked_add(n)?)?;
        self.o += n;
        Some(s)
    }
    fn arr<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.take(N)?.try_into().ok()
    }
    fn u8(&mut self) -> Option<u8> {
        self.arr::<1>().map(|b| b[0])
    }
    fn u16(&mut self) -> Option<u16> {
        self.arr().map(u16::from_le_bytes)
    }
    fn i16(&mut self) -> Option<i16> {
        self.arr().map(i16::from_le_bytes)
    }
    fn u32(&mut self) -> Option<u32> {
        self.arr().map(u32::from_le_bytes)
    }
    fn i32(&mut self) -> Option<i32> {
        self.arr().map(i32::from_le_bytes)
    }
    fn f32(&mut self) -> Option<f32> {
        self.arr().map(f32::from_le_bytes).map(|f| if f.is_finite() { f } else { 0.0 })
    }
    fn v3(&mut self) -> Option<[f32; 3]> {
        Some([self.f32()?, self.f32()?, self.f32()?])
    }
    fn name(&mut self, n: usize) -> Option<String> {
        self.take(n).map(cstr)
    }
}

fn cstr(b: &[u8]) -> String {
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..end]).to_ascii_lowercase()
}

struct Chunk<'a> {
    ty: u32,
    version: u32,
    data: &'a [u8],
}

/// The RenderWare chunks directly inside `d`.
fn chunks(d: &[u8]) -> Vec<Chunk<'_>> {
    let mut r = Rd::new(d);
    let mut out = vec![];
    while let (Some(ty), Some(size), Some(v)) = (r.u32(), r.u32(), r.u32()) {
        if ty == 0 {
            break; // sector padding
        }
        let Some(data) = r.take(size as usize) else { break };
        let version = if v & 0xFFFF_0000 == 0 { v << 8 } else { (((v >> 14) & 0x3FF00) + 0x30000) | ((v >> 16) & 0x3F) };
        out.push(Chunk { ty, version, data });
    }
    out
}

fn child<'a>(d: &'a [u8], ty: u32) -> Option<&'a [u8]> {
    chunks(d).into_iter().find(|c| c.ty == ty).map(|c| c.data)
}

const STRUCT: u32 = 0x01;
const STRING: u32 = 0x02;
const EXTENSION: u32 = 0x03;
const TEXTURE: u32 = 0x06;
const MATERIAL: u32 = 0x07;
const MATERIAL_LIST: u32 = 0x08;
const FRAME_LIST: u32 = 0x0E;
const GEOMETRY: u32 = 0x0F;
const CLUMP: u32 = 0x10;
const ATOMIC: u32 = 0x14;
const TEXTURE_NATIVE: u32 = 0x15;
const TEXTURE_DICT: u32 = 0x16;
const GEOMETRY_LIST: u32 = 0x1A;
const FRAME_NAME: u32 = 0x0253_F2FE;
const SKIN_PLG: u32 = 0x116;
const HANIM_PLG: u32 = 0x11E;

// ------------------------------------------------------------- IMG archive

/// An IMG v2 archive's directory; files are read on demand.
pub struct Img {
    file: File,
    entries: HashMap<String, (u64, usize)>,
}

impl Img {
    pub fn open(path: &Path) -> io::Result<Img> {
        let bad = || io::Error::new(io::ErrorKind::InvalidData, "not an IMG v2 archive");
        let mut file = File::open(path)?;
        let mut h = [0u8; 8];
        file.read_exact(&mut h)?;
        if &h[..4] != b"VER2" {
            return Err(bad());
        }
        let n = u32::from_le_bytes([h[4], h[5], h[6], h[7]]) as usize;
        if n > 200_000 {
            return Err(bad());
        }
        let mut dir = vec![0u8; n * 32];
        file.read_exact(&mut dir)?;
        let mut entries = HashMap::new();
        let mut r = Rd::new(&dir);
        for _ in 0..n {
            let (Some(off), Some(a), Some(b), Some(name)) = (r.u32(), r.u16(), r.u16(), r.name(24)) else { break };
            let sectors = if a != 0 { a } else { b };
            // the first entry wins, as in the game
            entries.entry(name).or_insert((off as u64 * 2048, sectors as usize * 2048));
        }
        Ok(Img { file, entries })
    }

    pub fn has(&self, name: &str) -> bool {
        self.entries.contains_key(&name.to_ascii_lowercase())
    }

    pub fn read(&mut self, name: &str) -> Option<Vec<u8>> {
        let &(off, len) = self.entries.get(&name.to_ascii_lowercase())?;
        let mut v = Vec::with_capacity(len);
        self.file.seek(SeekFrom::Start(off)).ok()?;
        (&mut self.file).take(len as u64).read_to_end(&mut v).ok()?;
        Some(v)
    }
}

// ---------------------------------------------------------------- matrices

/// Columns: right, up, at, position.
#[derive(Clone, Copy, Debug)]
pub struct Mat([[f32; 3]; 4]);

impl Mat {
    pub const ID: Mat = Mat([[1., 0., 0.], [0., 1., 0.], [0., 0., 1.], [0., 0., 0.]]);

    fn dir(&self, v: [f32; 3]) -> [f32; 3] {
        let m = &self.0;
        std::array::from_fn(|i| m[0][i] * v[0] + m[1][i] * v[1] + m[2][i] * v[2])
    }
    fn point(&self, v: [f32; 3]) -> [f32; 3] {
        let d = self.dir(v);
        std::array::from_fn(|i| d[i] + self.0[3][i])
    }
    fn mul(&self, b: &Mat) -> Mat {
        Mat([self.dir(b.0[0]), self.dir(b.0[1]), self.dir(b.0[2]), self.point(b.0[3])])
    }
    /// As three rows of four, the way shaders take it.
    pub fn rows(&self) -> [[f32; 4]; 3] {
        std::array::from_fn(|r| std::array::from_fn(|c| self.0[c][r]))
    }
    fn from_quat(q: [f32; 4], pos: [f32; 3]) -> Mat {
        let [x, y, z, w] = q;
        Mat([
            [1. - 2. * (y * y + z * z), 2. * (x * y + w * z), 2. * (x * z - w * y)],
            [2. * (x * y - w * z), 1. - 2. * (x * x + z * z), 2. * (y * z + w * x)],
            [2. * (x * z + w * y), 2. * (y * z - w * x), 1. - 2. * (x * x + y * y)],
            pos,
        ])
    }
}

// --------------------------------------------------------------- DFF models

struct Frame {
    local: Mat,
    parent: Option<usize>,
    bone: Option<i32>,
    name: String,
}

struct Material {
    colour: [u8; 4],
    texture: Option<String>,
}

struct Skin {
    index: Vec<[u8; 4]>,
    weight: Vec<[f32; 4]>,
    inverse: Vec<Mat>,
}

struct Mesh {
    frame: usize,
    pos: Vec<[f32; 3]>,
    normal: Vec<[f32; 3]>,
    uv: Vec<[f32; 2]>,
    /// vertex indices, checked against `pos`
    tris: Vec<([u16; 3], u16)>,
    materials: Vec<Material>,
    skin: Option<Skin>,
}

/// One model: skeleton and meshes.
pub struct Clump {
    frames: Vec<Frame>,
    /// skin bone index -> frame
    bone_frames: Vec<Option<usize>>,
    meshes: Vec<Mesh>,
}

impl Clump {
    /// The model in a DFF. CJ's clothes hold three (muscular, fat, normal);
    /// this is the normal one.
    pub fn parse(dff: &[u8]) -> Option<Clump> {
        let all: Vec<Chunk> = chunks(dff).into_iter().filter(|c| c.ty == CLUMP).collect();
        let d = all.get(2).or(all.first())?.data;
        let mut clump = Clump { frames: vec![], bone_frames: vec![], meshes: vec![] };
        let bones = clump.parse_frames(child(d, FRAME_LIST)?)?;
        clump.bone_frames = bones.iter().map(|id| clump.frames.iter().position(|f| f.bone == Some(*id))).collect();

        let geoms: Vec<Chunk> = chunks(child(d, GEOMETRY_LIST)?).into_iter().filter(|c| c.ty == GEOMETRY).collect();
        for a in chunks(d).into_iter().filter(|c| c.ty == ATOMIC) {
            let mut r = Rd::new(child(a.data, STRUCT)?);
            let (frame, geom) = (r.u32()? as usize, r.u32()? as usize);
            if let (Some(g), true) = (geoms.get(geom), frame < clump.frames.len()) {
                clump.meshes.extend(parse_geometry(g.data, frame));
            }
        }
        (!clump.meshes.is_empty()).then_some(clump)
    }

    /// Returns the skeleton's bone ids in skin order.
    fn parse_frames(&mut self, d: &[u8]) -> Option<Vec<i32>> {
        let list = chunks(d);
        let mut r = Rd::new(&list.first().filter(|c| c.ty == STRUCT)?.data);
        let n = r.u32()? as usize;
        for i in 0..n {
            let (right, up, at, pos, parent, _) = (r.v3()?, r.v3()?, r.v3()?, r.v3()?, r.i32()?, r.u32()?);
            // parents come first in the file, which also rules out loops
            let parent = usize::try_from(parent).ok().filter(|p| *p < i);
            self.frames.push(Frame { local: Mat([right, up, at, pos]), parent, bone: None, name: String::new() });
        }
        let mut bones = vec![];
        for (frame, ext) in self.frames.iter_mut().zip(list.iter().filter(|c| c.ty == EXTENSION)) {
            frame.name = child(ext.data, FRAME_NAME).map(cstr).unwrap_or_default();
            let Some(h) = child(ext.data, HANIM_PLG) else { continue };
            let mut r = Rd::new(h);
            let (_, id, count) = (r.u32()?, r.i32()?, r.u32()?);
            frame.bone = Some(id);
            if count > 0 && bones.is_empty() {
                r.take(8)?;
                for _ in 0..count.min(256) {
                    bones.push(r.i32()?);
                    r.take(8)?;
                }
            }
        }
        Some(bones)
    }

    /// Where each frame is at `time` seconds into `anim`.
    fn pose(&self, anim: Option<&Anim>, time: f32) -> Vec<Mat> {
        let mut out: Vec<Mat> = Vec::with_capacity(self.frames.len());
        for f in &self.frames {
            let mut local = f.local;
            // CJ's shoulders reuse the ids that are chest bones on everyone
            // else; the animation's chest movement would dislocate them.
            let parent = f.parent.and_then(|p| self.frames[p].bone);
            let shoulder = matches!(f.bone, Some(301 | 302)) && matches!(parent, Some(22 | 32));
            if let Some((q, p)) = f.bone.filter(|_| !shoulder).and_then(|b| anim?.sample(b, time)) {
                local = Mat::from_quat(q, p.unwrap_or(local.0[3]));
            }
            out.push(match f.parent {
                Some(p) => out[p].mul(&local),
                None => local,
            });
        }
        out
    }
}

fn parse_geometry(d: &[u8], frame: usize) -> Option<Mesh> {
    let s = chunks(d).into_iter().find(|c| c.ty == STRUCT)?;
    let mut r = Rd::new(s.data);
    let (flags, ntri, nvert, nmorph) = (r.u32()?, r.u32()? as usize, r.u32()? as usize, r.u32()?);
    // "native" geometry is console-only; triangle indices are 16 bit
    if flags & 0x0100_0000 != 0 || nmorph == 0 || nvert > 65_536 || ntri > 500_000 {
        return None;
    }
    if s.version < 0x34000 {
        r.take(12)?;
    }
    if flags & 0x08 != 0 {
        r.take(nvert * 4)?; // vertex colours
    }
    let sets = match (flags >> 16) & 0xFF {
        0 if flags & 0x80 != 0 => 2,
        0 if flags & 0x04 != 0 => 1,
        n => n as usize,
    };
    let mut uv = vec![[0.0; 2]; nvert];
    for set in 0..sets {
        for v in uv.iter_mut() {
            let t = [r.f32()?, r.f32()?];
            if set == 0 {
                *v = t;
            }
        }
    }
    let mut tris = Vec::new();
    for _ in 0..ntri {
        let (b, a, m, c) = (r.u16()?, r.u16()?, r.u16()?, r.u16()?);
        if [a, b, c].iter().all(|i| (*i as usize) < nvert) {
            tris.push(([a, b, c], m));
        }
    }
    r.take(16)?; // bounding sphere
    let (has_pos, has_normals) = (r.u32()?, r.u32()?);
    if has_pos == 0 {
        return None;
    }
    let pos = (0..nvert).map(|_| r.v3()).collect::<Option<Vec<_>>>()?;
    let normal = if has_normals != 0 { (0..nvert).map(|_| r.v3()).collect::<Option<Vec<_>>>()? } else { vec![[0.0; 3]; nvert] };

    let skin = child(d, EXTENSION).and_then(|e| child(e, SKIN_PLG)).and_then(|p| parse_skin(p, nvert));
    Some(Mesh { frame, pos, normal, uv, tris, materials: parse_materials(child(d, MATERIAL_LIST)?)?, skin })
}

fn parse_materials(d: &[u8]) -> Option<Vec<Material>> {
    let list = chunks(d);
    let mut r = Rd::new(list.first()?.data);
    let n = r.u32()?.min(1024);
    let mut defs = list.iter().filter(|c| c.ty == MATERIAL);
    let mut out: Vec<Material> = vec![];
    for _ in 0..n {
        let same_as = r.i32()?;
        if let Some(m) = usize::try_from(same_as).ok().and_then(|i| out.get(i)) {
            let copy = Material { colour: m.colour, texture: m.texture.clone() };
            out.push(copy);
            continue;
        }
        let m = defs.next()?;
        let mut r = Rd::new(child(m.data, STRUCT)?);
        r.u32()?;
        let colour = r.arr()?;
        let texture = child(m.data, TEXTURE).and_then(|t| child(t, STRING)).map(cstr).filter(|s| !s.is_empty());
        out.push(Material { colour, texture });
    }
    Some(out)
}

fn parse_skin(d: &[u8], nvert: usize) -> Option<Skin> {
    let mut r = Rd::new(d);
    let (bones, used, _, _) = (r.u8()? as usize, r.u8()? as usize, r.u8()?, r.u8()?);
    r.take(used)?;
    let index = (0..nvert).map(|_| r.arr()).collect::<Option<Vec<_>>>()?;
    let weight = (0..nvert).map(|_| Some([r.f32()?, r.f32()?, r.f32()?, r.f32()?])).collect::<Option<Vec<_>>>()?;
    let mut inverse = vec![];
    for _ in 0..bones {
        if used == 0 {
            r.u32()?; // older exporters
        }
        let mut m = [[0.0; 3]; 4];
        for row in m.iter_mut() {
            *row = r.v3()?;
            r.u32()?;
        }
        inverse.push(Mat(m));
    }
    Some(Skin { index, weight, inverse })
}

// ------------------------------------------------------------- TXD textures

#[derive(Clone)]
pub struct Texture {
    pub w: usize,
    pub h: usize,
    /// 4 bytes per pixel
    pub rgba: Vec<u8>,
}

impl Texture {
    /// Nearest texel would shimmer at this size: bilinear, wrapping.
    fn sample(&self, u: f32, v: f32) -> [f32; 4] {
        let wrap = |t: f32, n: usize| {
            let t = (t - t.floor()) * n as f32 - 0.5;
            let t = if t < 0.0 { t + n as f32 } else { t };
            let i = (t as usize).min(n - 1);
            (i, if i + 1 < n { i + 1 } else { 0 }, t - i as f32)
        };
        let (x0, x1, fx) = wrap(u, self.w);
        let (y0, y1, fy) = wrap(v, self.h);
        let at = |x: usize, y: usize| -> [f32; 4] {
            let o = (y * self.w + x) * 4;
            let p = &self.rgba[o..o + 4];
            [p[0] as f32, p[1] as f32, p[2] as f32, p[3] as f32]
        };
        let (a, b, c, d) = (at(x0, y0), at(x1, y0), at(x0, y1), at(x1, y1));
        std::array::from_fn(|i| {
            let top = a[i] + (b[i] - a[i]) * fx;
            let bot = c[i] + (d[i] - c[i]) * fx;
            top + (bot - top) * fy
        })
    }

    /// `top` painted over this one (CJ's clothes over his skin), opaque.
    fn under(&self, top: &Texture) -> Texture {
        let mut out = top.clone();
        for y in 0..top.h {
            for x in 0..top.w {
                let o = (y * top.w + x) * 4;
                let b = ((y * self.h / top.h) * self.w + x * self.w / top.w) * 4;
                let a = top.rgba[o + 3] as u32;
                for c in 0..3 {
                    out.rgba[o + c] = ((top.rgba[o + c] as u32 * a + self.rgba[b + c] as u32 * (255 - a)) / 255) as u8;
                }
                out.rgba[o + 3] = 255;
            }
        }
        out
    }
}

/// Every texture in a TXD, by lower-case name.
pub fn parse_txd(d: &[u8]) -> HashMap<String, Arc<Texture>> {
    let Some(dict) = child(d, TEXTURE_DICT) else { return HashMap::new() };
    chunks(dict).into_iter().filter(|c| c.ty == TEXTURE_NATIVE).filter_map(|c| parse_texture(child(c.data, STRUCT)?)).map(|(n, t)| (n, Arc::new(t))).collect()
}

fn parse_texture(d: &[u8]) -> Option<(String, Texture)> {
    let mut r = Rd::new(d);
    let (platform, _) = (r.u32()?, r.u32()?);
    let (name, _mask) = (r.name(32)?, r.name(32)?);
    let (raster, d3d, w, h) = (r.u32()?, r.u32()?, r.u16()? as usize, r.u16()? as usize);
    let (depth, _mips, _ty, flags) = (r.u8()?, r.u8()?, r.u8()?, r.u8()?);
    if !(platform == 8 || platform == 9) || w == 0 || h == 0 || w > 4096 || h > 4096 {
        return None;
    }
    let has_alpha = if platform == 9 { flags & 1 != 0 } else { d3d != 0 };
    let dxt = match (platform, &d3d.to_le_bytes(), flags) {
        (9, b"DXT1", _) | (8, _, 1) => 1,
        (9, b"DXT3", _) | (8, _, 3) => 3,
        (9, b"DXT5", _) | (8, _, 5) => 5,
        _ => 0,
    };
    let palette = match raster & 0x6000 {
        0x2000 => Some(r.take(1024)?),
        0x4000 => Some(r.take(if depth == 4 { 64 } else { 128 })?),
        _ => None,
    };
    let size = r.u32()? as usize;
    let px = r.take(size)?;
    let mut rgba = vec![255u8; w * h * 4];
    if dxt != 0 {
        let block = if dxt == 1 { 8 } else { 16 };
        for by in 0..h.div_ceil(4) {
            for bx in 0..w.div_ceil(4) {
                let o = (by * w.div_ceil(4) + bx) * block;
                let t = dxt_block(px.get(o..o + block)?, dxt);
                for (i, p) in t.iter().enumerate() {
                    let (x, y) = (bx * 4 + i % 4, by * 4 + i / 4);
                    if x < w && y < h {
                        rgba[(y * w + x) * 4..][..4].copy_from_slice(p);
                    }
                }
            }
        }
    } else {
        for (i, out) in rgba.chunks_exact_mut(4).enumerate() {
            let p: [u8; 4] = match (palette, depth) {
                (Some(pal), _) => pal.get(*px.get(i)? as usize * 4..)?.get(..4)?.try_into().ok()?,
                (None, 32) => {
                    let b = px.get(i * 4..i * 4 + 4)?;
                    [b[2], b[1], b[0], b[3]]
                }
                (None, 24) => {
                    let b = px.get(i * 3..i * 3 + 3)?;
                    [b[2], b[1], b[0], 255]
                }
                (None, 16) => {
                    let b = px.get(i * 2..i * 2 + 2)?;
                    let v = u16::from_le_bytes([b[0], b[1]]) as u32;
                    let up = |v: u32, max: u32| (v * 255 / max) as u8;
                    match raster & 0xF00 {
                        0x100 => [up(v >> 10 & 31, 31), up(v >> 5 & 31, 31), up(v & 31, 31), if v >> 15 == 1 { 255 } else { 0 }],
                        0x300 => [up(v >> 8 & 15, 15), up(v >> 4 & 15, 15), up(v & 15, 15), up(v >> 12, 15)],
                        _ => [up(v >> 11, 31), up(v >> 5 & 63, 63), up(v & 31, 31), 255],
                    }
                }
                _ => return None,
            };
            out.copy_from_slice(&p);
        }
    }
    if !has_alpha {
        rgba.chunks_exact_mut(4).for_each(|p| p[3] = 255);
    }
    Some((name, Texture { w, h, rgba }))
}

/// One 4x4 block (8 bytes for DXT1, 16 for DXT3/5).
fn dxt_block(b: &[u8], kind: u8) -> [[u8; 4]; 16] {
    let c = if kind == 1 { b } else { &b[8..] };
    let (c0, c1) = (u16::from_le_bytes([c[0], c[1]]), u16::from_le_bytes([c[2], c[3]]));
    let rgb = |v: u16| [(v >> 11) as u32 * 255 / 31, (v >> 5 & 63) as u32 * 255 / 63, (v & 31) as u32 * 255 / 31];
    let (p, q) = (rgb(c0), rgb(c1));
    let mix = |a: u32, b: u32| -> [u8; 4] {
        let x = |i: usize| ((p[i] * a + q[i] * b) / (a + b)) as u8;
        [x(0), x(1), x(2), 255]
    };
    let table = if kind != 1 || c0 > c1 { [mix(1, 0), mix(0, 1), mix(2, 1), mix(1, 2)] } else { [mix(1, 0), mix(0, 1), mix(1, 1), [0; 4]] };
    let bits = u32::from_le_bytes([c[4], c[5], c[6], c[7]]);
    let mut out = [[0u8; 4]; 16];
    for (i, o) in out.iter_mut().enumerate() {
        *o = table[(bits >> (i * 2) & 3) as usize];
        if kind == 3 {
            o[3] = (b[i / 2] >> (i % 2 * 4) & 15) * 17;
        } else if kind == 5 {
            let (a0, a1) = (b[0] as u32, b[1] as u32);
            let mut idx = [0u8; 8];
            idx[..6].copy_from_slice(&b[2..8]);
            o[3] = match ((u64::from_le_bytes(idx) >> (i * 3) & 7) as u32, a0 > a1) {
                (0, _) => a0,
                (1, _) => a1,
                (n, true) => (a0 * (8 - n) + a1 * (n - 1)) / 7,
                (6, false) => 0,
                (7, false) => 255,
                (n, false) => (a0 * (6 - n) + a1 * (n - 1)) / 5,
            } as u8;
        }
    }
    out
}

// ---------------------------------------------------------- IFP animations

struct Key {
    time: f32,
    rot: [f32; 4],
    pos: Option<[f32; 3]>,
}

/// One animation: keys per bone id.
pub struct Anim {
    pub length: f32,
    bones: HashMap<i32, Vec<Key>>,
}

impl Anim {
    /// Find `name` in an ANP3 file (SA's animation package).
    pub fn find(ifp: &[u8], name: &str) -> Option<Anim> {
        let mut r = Rd::new(ifp);
        if r.take(4)? != b"ANP3" {
            return None;
        }
        r.take(4 + 24)?;
        for _ in 0..r.u32()? {
            let this = r.name(24)?;
            let (objects, _, _) = (r.u32()?, r.u32()?, r.u32()?);
            let wanted = this.eq_ignore_ascii_case(name);
            let mut anim = Anim { length: 0.0, bones: HashMap::new() };
            for _ in 0..objects {
                r.take(24)?;
                let (kind, frames, bone) = (r.u32()?, r.u32()? as usize, r.i32()?);
                let mut k = Rd::new(r.take(frames.checked_mul(if kind == 3 { 10 } else { 16 })?)?);
                if !wanted {
                    continue;
                }
                let mut keys: Vec<Key> = vec![];
                for _ in 0..frames {
                    let mut f = |div: f32| k.i16().map(|v| v as f32 / div);
                    let rot = [f(4096.0)?, f(4096.0)?, f(4096.0)?, f(4096.0)?];
                    let time = f(60.0)?;
                    let pos = if kind == 3 { None } else { Some([f(1024.0)?, f(1024.0)?, f(1024.0)?]) };
                    anim.length = anim.length.max(time);
                    keys.push(Key { time, rot, pos });
                }
                anim.bones.insert(bone, keys);
            }
            if wanted {
                return Some(anim);
            }
        }
        None
    }

    fn sample(&self, bone: i32, time: f32) -> Option<([f32; 4], Option<[f32; 3]>)> {
        let keys = self.bones.get(&bone)?;
        let time = if self.length > 0.0 { time.rem_euclid(self.length) } else { 0.0 };
        let i = keys.partition_point(|k| k.time <= time);
        let a = keys.get(i.saturating_sub(1))?;
        let b = keys.get(i).unwrap_or(a);
        let f = if b.time > a.time { ((time - a.time) / (b.time - a.time)).clamp(0.0, 1.0) } else { 0.0 };
        let dot: f32 = (0..4).map(|i| a.rot[i] * b.rot[i]).sum();
        let sign = if dot < 0.0 { -1.0 } else { 1.0 };
        let q: [f32; 4] = std::array::from_fn(|i| a.rot[i] * (1.0 - f) + b.rot[i] * sign * f);
        let len = q.iter().map(|v| v * v).sum::<f32>().sqrt().max(1e-6);
        let pos = match (a.pos, b.pos) {
            (Some(p), Some(q)) => Some(std::array::from_fn(|i| p[i] * (1.0 - f) + q[i] * f)),
            (p, _) => p,
        };
        Some((q.map(|v| v / len), pos))
    }
}

// -------------------------------------------------------------- characters

/// Something to draw: models with their textures, and an idle animation.
pub struct Character {
    parts: Vec<Part>,
    anim: Option<Arc<Anim>>,
}

struct Part {
    clump: Clump,
    textures: HashMap<String, Arc<Texture>>,
    /// CJ's clothes: one texture over the whole piece
    all: Option<Arc<Texture>>,
}

impl Character {
    pub fn from_files(dff: &[u8], txd: &[u8], anim: Option<Arc<Anim>>) -> Option<Character> {
        let part = Part { clump: Clump::parse(dff)?, textures: parse_txd(txd), all: None };
        Some(Character { parts: vec![part], anim })
    }
}

/// What CJ wears where nothing else is picked: (body part, texture, model).
pub const CJ_DEFAULT: [(u8, &str, &str); 4] = [(0, "vest", "vest"), (1, "player_face", "head"), (2, "jeansdenim", "jeans"), (3, "sneakerbincblk", "sneaker")];

/// Loads characters from a game folder.
pub struct Wardrobe {
    models: Img,
    player: Img,
    ped_ifp: Vec<u8>,
    anims: HashMap<&'static str, Option<Arc<Anim>>>,
}

impl Wardrobe {
    pub fn open(game: &crate::GameInstall) -> io::Result<Wardrobe> {
        Ok(Wardrobe {
            models: Img::open(&game.root.join("models/gta3.img"))?,
            player: Img::open(&game.root.join("models/player.img"))?,
            ped_ifp: std::fs::read(game.root.join("anim/ped.ifp"))?,
            anims: HashMap::new(),
        })
    }

    fn idle(&mut self, group: &str) -> Option<Arc<Anim>> {
        let g = group.to_ascii_lowercase();
        let name = if g.contains("woman") || g.contains("girl") {
            "woman_idlestance"
        } else if g.contains("fat") {
            "Idlestance_fat"
        } else if g.contains("old") {
            "idlestance_old"
        } else {
            "IDLE_stance"
        };
        let ifp = &self.ped_ifp;
        self.anims.entry(name).or_insert_with(|| Anim::find(ifp, name).map(Arc::new)).clone()
    }

    /// A model from peds.ide.
    pub fn ped(&mut self, ped: &crate::PedModel) -> Option<Character> {
        let dff = self.models.read(&format!("{}.dff", ped.name))?;
        let txd = self.models.read(&format!("{}.txd", ped.txd)).unwrap_or_default();
        self.from_files(&dff, &txd, &ped.anim_group)
    }

    pub fn from_files(&mut self, dff: &[u8], txd: &[u8], anim_group: &str) -> Option<Character> {
        Character::from_files(dff, txd, self.idle(anim_group))
    }

    /// CJ wearing `clothes` (body part, texture, model) over his default outfit.
    pub fn cj(&mut self, clothes: &[(u8, &str, &str)]) -> Option<Character> {
        let pick = |part: u8| clothes.iter().chain(CJ_DEFAULT.iter()).find(|c| c.0 == part).copied();
        let torso = pick(0)?;
        let mut parts = vec![];
        for body_part in [0, 1, 2, 3, 13, 14, 15, 16] {
            let Some((_, tex, model)) = pick(body_part) else { continue };
            // hats go on CJ's plain head, not on top of an afro
            let (tex, model) = if body_part == 1 && pick(16).is_some() { (CJ_DEFAULT[1].1, CJ_DEFAULT[1].2) } else { (tex, model) };
            let mut top = self.player_texture(tex, None);
            // clothes are painted over bare skin
            let skin = match body_part {
                0 => self.player_texture("player_torso", Some("torso")),
                2 => self.player_texture("player_legs", Some("legs")),
                3 => self.player_texture("foot", None),
                _ => None,
            };
            if let (Some(t), Some(s)) = (&top, &skin) {
                top = Some(Arc::new(s.under(t)));
            }
            // some accessories have a version shaped for bulky tops
            let fitted = format!("{model}_{}", torso.2);
            let model = if body_part >= 13 && self.player.has(&format!("{fitted}.dff")) { fitted.as_str() } else { model };
            parts.extend(self.player_part(model, top.clone()));
            if body_part == 0 {
                parts.extend(self.player_part("hands", top));
            }
        }
        (!parts.is_empty()).then(|| Character { parts, anim: self.idle("player") })
    }

    fn player_part(&mut self, model: &str, texture: Option<Arc<Texture>>) -> Option<Part> {
        let clump = Clump::parse(&self.player.read(&format!("{model}.dff"))?)?;
        Some(Part { clump, textures: HashMap::new(), all: texture })
    }

    fn player_texture(&mut self, txd: &str, name: Option<&str>) -> Option<Arc<Texture>> {
        let mut t = parse_txd(&self.player.read(&format!("{txd}.txd"))?);
        let found = t.remove(name.unwrap_or(&txd.to_ascii_lowercase()));
        // "torso" rather than "torso_fat" / "torso_ripped"
        found.or_else(|| t.into_iter().min_by_key(|(n, _)| (n.len(), n.clone())).map(|(_, t)| t))
    }
}

// --------------------------------------------------------------- rendering

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    /// radians; 0 = facing the viewer
    pub yaw: f32,
    /// radians; positive = seen from above
    pub pitch: f32,
    /// 1 = whole body; closer in, the view moves up to the face
    pub zoom: f32,
}

/// A posed, transformed vertex ready to draw.
#[derive(Clone, Copy)]
struct V {
    x: f32,
    y: f32,
    /// 1 / distance
    iz: f32,
    uv: [f32; 2],
    light: f32,
    /// highlight
    shine: f32,
}

/// Where each pixel is tested for edges; colour is worked out once per pixel.
const SAMPLES: [(f32, f32); 4] = [(0.375, 0.125), (0.875, 0.375), (0.125, 0.625), (0.625, 0.875)];

#[derive(Clone, Copy, Default)]
struct Pixel {
    /// 1 / distance; 0 = nothing here
    depth: [f32; 4],
    colour: [[u8; 3]; 4],
}

struct Tri<'a> {
    v: [V; 3],
    tex: Option<&'a Texture>,
    tint: [u8; 4],
    /// how strongly highlights show
    gloss: f32,
    /// see-through: mixed over what's behind instead of cut out
    blend: bool,
}

/// One corner of a triangle, laid out as the GPU reads it.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Vertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    /// which matrices of the pose move it ...
    pub bones: [u16; 4],
    /// ... and how much each
    pub weights: [f32; 4],
    pub tint: [u8; 4],
    /// how strongly highlights show
    pub gloss: f32,
}

/// A see-through triangle: drawn after the solid ones, furthest first.
#[derive(Clone, Copy, Debug)]
pub struct Glass {
    /// its first vertex; the other two follow
    pub first: u32,
    pub texture: Option<usize>,
}

/// Everything about a model that stays the same from picture to picture.
#[derive(Default)]
pub struct Scene {
    /// three to a triangle
    pub vertices: Vec<Vertex>,
    pub textures: Vec<Arc<Texture>>,
    /// triangles that hide what's behind, by texture
    pub solid: Vec<(Option<usize>, std::ops::Range<u32>)>,
    pub glass: Vec<Glass>,
}

/// Puts a scene together a triangle at a time.
#[derive(Default)]
struct Builder {
    scene: Scene,
    solid: Vec<(Option<usize>, Vec<Vertex>)>,
    glass: Vec<(Option<usize>, [Vertex; 3])>,
}

impl Builder {
    fn add(&mut self, v: [Vertex; 3], texture: Option<&Arc<Texture>>, blend: bool) {
        let textures = &mut self.scene.textures;
        let texture = texture.map(|t| {
            textures.iter().position(|o| Arc::ptr_eq(o, t)).unwrap_or_else(|| {
                textures.push(t.clone());
                textures.len() - 1
            })
        });
        if blend {
            self.glass.push((texture, v));
        } else if let Some((_, l)) = self.solid.iter_mut().find(|(t, _)| *t == texture) {
            l.extend(v);
        } else {
            self.solid.push((texture, v.to_vec()));
        }
    }

    fn finish(self) -> Scene {
        let mut s = self.scene;
        for (texture, v) in self.solid {
            let from = s.vertices.len() as u32;
            s.vertices.extend(v);
            s.solid.push((texture, from..s.vertices.len() as u32));
        }
        for (texture, v) in self.glass {
            s.glass.push(Glass { first: s.vertices.len() as u32, texture });
            s.vertices.extend(v);
        }
        s
    }
}

/// Something that can be drawn.
pub trait Picture {
    fn scene(&self) -> Scene;
    /// The matrices its vertices refer to, `time` seconds into any animation.
    fn pose(&self, time: f32) -> Vec<Mat>;
    fn camera(&self, w: usize, h: usize, view: View) -> Camera;

    /// Draw it without a GPU: slow, but the same on every computer. Tests go by it.
    /// Returns w*h RGBA pixels (premultiplied alpha) on a transparent background.
    fn render(&self, w: usize, h: usize, view: View, time: f32) -> Vec<u8> {
        let (scene, pose, cam) = (self.scene(), self.pose(time), self.camera(w, h, view));
        let verts: Vec<V> = scene.vertices.iter().map(|v| { let (p, n) = posed(v, &pose); cam.vertex(p, n, v.uv) }).collect();
        let tri = |i: usize, texture: Option<usize>, blend: bool| Tri {
            v: [verts[i], verts[i + 1], verts[i + 2]],
            tex: texture.map(|t| &*scene.textures[t]),
            tint: scene.vertices[i].tint,
            gloss: scene.vertices[i].gloss,
            blend,
        };
        let mut tris: Vec<Tri> = vec![];
        for (t, range) in &scene.solid {
            tris.extend(range.clone().step_by(3).map(|i| tri(i as usize, *t, false)));
        }
        tris.extend(scene.glass.iter().map(|g| tri(g.first as usize, g.texture, true)));
        raster(w, h, tris)
    }
}

/// Where a vertex is, and which way it faces, in a pose.
fn posed(v: &Vertex, pose: &[Mat]) -> ([f32; 3], [f32; 3]) {
    let (mut p, mut n) = ([0.0; 3], [0.0; 3]);
    for (bone, weight) in v.bones.iter().zip(v.weights) {
        let Some(m) = pose.get(*bone as usize).filter(|_| weight > 0.0) else { continue };
        let (a, b) = (m.point(v.pos), m.dir(v.normal));
        for c in 0..3 {
            p[c] += a[c] * weight;
            n[c] += b[c] * weight;
        }
    }
    (p, n)
}

impl Scene {
    /// The see-through triangles, furthest from the camera first.
    pub fn glass_in_order(&self, pose: &[Mat], cam: &Camera) -> Vec<Glass> {
        let mut l: Vec<(f32, Glass)> = self
            .glass
            .iter()
            .map(|g| {
                let i = g.first as usize;
                let near: f32 = self.vertices[i..i + 3].iter().map(|v| cam.vertex(posed(v, pose).0, [0.0; 3], v.uv).iz).sum();
                (near, *g)
            })
            .collect();
        l.sort_by(|a, b| a.0.total_cmp(&b.0));
        l.into_iter().map(|(_, g)| g).collect()
    }
}

pub struct Camera {
    size: (f32, f32),
    yaw: (f32, f32),
    pitch: (f32, f32),
    centre: [f32; 3],
    dist: f32,
    scale: f32,
}

impl Camera {
    pub fn new(w: usize, h: usize, view: View, centre: [f32; 3], dist: f32, scale: f32) -> Camera {
        Camera { size: (w as f32, h as f32), yaw: view.yaw.sin_cos(), pitch: view.pitch.sin_cos(), centre, dist, scale }
    }

    /// For a shader, as rows: model space to clip space (depth 1 at the nearest
    /// point that's drawn, 0 far away), and the turn alone, for normals.
    pub fn matrices(&self) -> ([[f32; 4]; 4], [[f32; 4]; 3]) {
        let ((sy, cy), (sp, cp)) = (self.yaw, self.pitch);
        let turn = [[cy, -sy, 0.0], [sy * cp, cy * cp, sp], [-sy * sp, -cy * sp, cp]];
        let row = |r: [f32; 3], s: f32, plus: f32| {
            let c = self.centre;
            [r[0] * s, r[1] * s, r[2] * s, plus - (r[0] * c[0] + r[1] * c[1] + r[2] * c[2]) * s]
        };
        let clip = [
            row(turn[0], -2.0 * self.scale / self.size.0, 0.0),
            row(turn[2], 2.0 * self.scale / self.size.1, 0.0),
            [0.0, 0.0, 0.0, self.dist * 0.03],
            row(turn[1], -1.0, self.dist),
        ];
        (clip, turn.map(|r| [r[0], r[1], r[2], 0.0]))
    }

    fn spin(&self, v: [f32; 3]) -> [f32; 3] {
        let ((sy, cy), (sp, cp)) = (self.yaw, self.pitch);
        let (x, y) = (cy * v[0] - sy * v[1], sy * v[0] + cy * v[1]);
        [x, y * cp + v[2] * sp, v[2] * cp - y * sp]
    }

    fn vertex(&self, p: [f32; 3], n: [f32; 3], uv: [f32; 2]) -> V {
        let p = self.spin(std::array::from_fn(|i| p[i] - self.centre[i]));
        let n = self.spin(n);
        let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        let (mut l, mut shine) = (0.5, 0.0);
        if len > 1e-4 {
            // key light from above the viewer's left shoulder, plus soft fill
            l = (n[0] * 0.45 + n[1] * 0.65 + n[2] * 0.61) / len;
            shine = ((n[0] * 0.25 + n[1] * 0.91 + n[2] * 0.34) / len).clamp(0.0, 1.0).powi(16);
        }
        let iz = 1.0 / (self.dist - p[1]).max(self.dist * 0.03);
        V {
            x: self.size.0 * 0.5 - p[0] * self.scale * iz,
            y: self.size.1 * 0.5 - p[2] * self.scale * iz,
            iz,
            uv,
            light: 0.55 + 0.6 * (l * 0.5 + 0.5),
            shine,
        }
    }
}

impl Picture for Character {
    fn scene(&self) -> Scene {
        let mut b = Builder::default();
        // where this mesh's matrices start in the pose
        let mut base = 0;
        for part in &self.parts {
            for mesh in &part.clump.meshes {
                let bones = mesh.skin.as_ref().map_or(1, |s| s.inverse.len());
                let vertex = |i: usize, tint: [u8; 4]| {
                    let (mut to, mut weights) = ([base as u16; 4], [1.0, 0.0, 0.0, 0.0]);
                    if let Some(s) = &mesh.skin {
                        for k in 0..4 {
                            let n = s.index[i][k] as usize;
                            let there = n < bones;
                            to[k] = if there { (base + n) as u16 } else { 0 };
                            weights[k] = if there { s.weight[i][k] } else { 0.0 };
                        }
                    }
                    Vertex { pos: mesh.pos[i], normal: mesh.normal[i], uv: mesh.uv[i], bones: to, weights, tint, gloss: 0.0 }
                };
                for (tri, m) in &mesh.tris {
                    let mat = mesh.materials.get(*m as usize);
                    let tex = part.all.as_ref().or_else(|| part.textures.get(mat?.texture.as_ref()?));
                    let tint = if part.all.is_some() { [255; 4] } else { mat.map_or([255; 4], |m| m.colour) };
                    b.add(tri.map(|i| vertex(i as usize, tint)), tex, false);
                }
                base += bones;
            }
        }
        b.finish()
    }

    fn pose(&self, time: f32) -> Vec<Mat> {
        let mut out = vec![];
        for part in &self.parts {
            let globals = part.clump.pose(self.anim.as_deref(), time);
            let bone = |i: usize| part.clump.bone_frames.get(i).copied().flatten().map(|f| globals[f]);
            for mesh in &part.clump.meshes {
                match &mesh.skin {
                    Some(s) => out.extend(s.inverse.iter().enumerate().map(|(i, inv)| bone(i).map_or(Mat::ID, |g| g.mul(inv)))),
                    None => out.push(globals[mesh.frame]),
                }
            }
        }
        out
    }

    fn camera(&self, w: usize, h: usize, view: View) -> Camera {
        const DIST: f32 = 6.0;
        // characters stand about 1.9 m tall around their hips at z = 0
        let zoom = view.zoom.max(0.1);
        let centre = -0.07 + 0.95 * (1.0 - 1.0 / zoom.max(1.0));
        Camera::new(w, h, view, [0.0, 0.0, centre], DIST, (h as f32 / 2.15).min(w as f32 / 1.35) * zoom * DIST)
    }
}

fn raster(w: usize, h: usize, mut tris: Vec<Tri>) -> Vec<u8> {
    // Nearest first: whatever is behind is skipped without being coloured.
    // Then the see-through ones, furthest first.
    let near = |t: &Tri| t.v.iter().map(|v| v.iz).sum::<f32>();
    tris.sort_unstable_by(|a, b| a.blend.cmp(&b.blend).then_with(|| if a.blend { near(a).total_cmp(&near(b)) } else { near(b).total_cmp(&near(a)) }));

    // horizontal bands, one per core
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get()).clamp(1, 4);
    let rows = h.div_ceil(threads).max(1);
    let mut out = vec![0u8; w * h * 4];
    std::thread::scope(|scope| {
        for (i, band) in out.chunks_mut((rows * w * 4).max(1)).enumerate() {
            let tris = &tris;
            scope.spawn(move || {
                let mut px = vec![Pixel::default(); band.len() / 4];
                for t in tris {
                    fill(&mut px, w, i * rows, t);
                }
                for (p, out) in px.iter().zip(band.chunks_exact_mut(4)) {
                    for k in (0..4).filter(|k| p.depth[*k] > 0.0) {
                        for c in 0..3 {
                            out[c] += p.colour[k][c] / 4;
                        }
                        out[3] += if out[3] == 192 { 63 } else { 64 };
                    }
                }
            });
        }
    });
    out
}

/// Draw one triangle into a band of the picture starting at row `top`.
fn fill(px: &mut [Pixel], w: usize, top: usize, t: &Tri) {
    let [a, b, c] = t.v;
    let area = (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x);
    if !area.is_finite() || area.abs() < 1e-6 {
        return;
    }
    let range = |p: f32, q: f32, r: f32, from: usize, to: usize| ((p.min(q).min(r).floor().max(0.0) as usize).max(from), (p.max(q).max(r).ceil().max(0.0) as usize).min(to));
    let (x0, x1) = range(a.x, b.x, c.x, 0, w);
    let (y0, y1) = range(a.y, b.y, c.y, top, top + px.len() / w);
    // how b's and c's weights change per pixel
    let (bx, by) = ((c.y - a.y) / area, -(c.x - a.x) / area);
    let (cx, cy) = (-(b.y - a.y) / area, (b.x - a.x) / area);
    // a weight below minus this at the pixel's corner is negative all over it
    let (mb, mc, ma) = (bx.abs() + by.abs(), cx.abs() + cy.abs(), (bx + cx).abs() + (by + cy).abs());
    let nearest = a.iz.max(b.iz).max(c.iz);
    for y in y0..y1 {
        for x in x0..x1 {
            let (dx, dy) = (x as f32 - a.x, y as f32 - a.y);
            let (wb, wc) = (dx * bx + dy * by, dx * cx + dy * cy);
            if wb < -mb || wc < -mc || 1.0 - wb - wc < -ma {
                continue;
            }
            let p = &mut px[(y - top) * w + x];
            if p.depth.iter().all(|d| *d >= nearest) {
                continue; // wholly behind something
            }
            let mut hit = [0f32; 4];
            let (mut n, mut sb, mut sc) = (0.0, 0.0, 0.0);
            for (k, (ox, oy)) in SAMPLES.iter().enumerate() {
                let (wb, wc) = (wb + ox * bx + oy * by, wc + ox * cx + oy * cy);
                let wa = 1.0 - wb - wc;
                if wa >= 0.0 && wb >= 0.0 && wc >= 0.0 {
                    let iz = a.iz * wa + b.iz * wb + c.iz * wc;
                    if iz > p.depth[k] {
                        hit[k] = iz;
                        (n, sb, sc) = (n + 1.0, sb + wb, sc + wc);
                    }
                }
            }
            if n == 0.0 {
                continue;
            }
            // shade in the middle of the part that shows
            let (wb, wc) = (sb / n, sc / n);
            let wa = 1.0 - wb - wc;
            let iz = a.iz * wa + b.iz * wb + c.iz * wc;
            let persp = |p: f32, q: f32, r: f32| (p * a.iz * wa + q * b.iz * wb + r * c.iz * wc) / iz;
            let texel = t.tex.map_or([255.0; 4], |t| t.sample(persp(a.uv[0], b.uv[0], c.uv[0]), persp(a.uv[1], b.uv[1], c.uv[1])));
            let alpha = texel[3] * t.tint[3] as f32 / (255.0 * 255.0);
            if t.blend && alpha < 0.02 || !t.blend && texel[3] < 100.0 {
                continue; // cut-out (hair, straps)
            }
            let light = a.light * wa + b.light * wb + c.light * wc;
            let shine = (a.shine * wa + b.shine * wb + c.shine * wc) * t.gloss * 255.0;
            let colour: [f32; 3] = std::array::from_fn(|i| (texel[i] * t.tint[i] as f32 / 255.0 * light + shine).min(255.0));
            for k in (0..4).filter(|k| hit[*k] > 0.0) {
                if t.blend {
                    // over nothing: as if in front of the dark backdrop
                    let under = if p.depth[k] > 0.0 { p.colour[k].map(f32::from) } else { [30.0; 3] };
                    p.colour[k] = std::array::from_fn(|i| (under[i] + (colour[i] - under[i]) * alpha) as u8);
                    if p.depth[k] > 0.0 {
                        continue;
                    }
                } else {
                    p.colour[k] = colour.map(|c| c as u8);
                }
                p.depth[k] = hit[k];
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::GameInstall;

    const FRONT: View = View { yaw: 0.0, pitch: 0.0, zoom: 1.0 };

    /// Share of pixels drawn, and the bounding box's height / width.
    fn coverage(px: &[u8], w: usize) -> (f32, usize, usize) {
        let on: Vec<(usize, usize)> = px.chunks(4).enumerate().filter(|(_, p)| p[3] > 0).map(|(i, _)| (i % w, i / w)).collect();
        let span = |f: fn(&(usize, usize)) -> usize| on.iter().map(f).max().unwrap_or(0) - on.iter().map(f).min().unwrap_or(0);
        (on.len() as f32 / (px.len() / 4) as f32, span(|p| p.0), span(|p| p.1))
    }

    #[test]
    fn broken_files_are_refused() {
        assert!(Clump::parse(&[]).is_none());
        assert!(Clump::parse(&[0x10, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0]).is_none());
        assert!(parse_txd(&[0x16; 64]).is_empty());
        assert!(Anim::find(b"ANP3\xff\xff", "x").is_none());
    }

    #[test]
    fn dxt1_solid_red() {
        let t = dxt_block(&[0x00, 0xF8, 0, 0, 0, 0, 0, 0], 1);
        assert!(t.iter().all(|p| *p == [255, 0, 0, 255]));
    }

    /// Every stock character loads and looks like a standing person.
    /// (Skipped without the game. SA_DUMP=dir writes raw RGBA pictures.)
    #[test]
    fn every_character_draws() {
        let Some(root) = GameInstall::guess() else { return };
        let game = GameInstall::new(root);
        let Ok(mut wardrobe) = Wardrobe::open(&game) else { return };
        let dump = std::env::var("SA_DUMP").ok();
        let check = |name: &str, c: Option<Character>, v: View| {
            let px = c.unwrap_or_else(|| panic!("{name} doesn't load")).render(150, 240, v, 0.5);
            if let Some(d) = &dump {
                std::fs::write(format!("{d}/{name}.rgba"), &px).unwrap();
            }
            if v.zoom == 1.0 {
                let (share, width, height) = coverage(&px, 150);
                assert!(share > 0.08 && height > 170 && width < 130, "{name}: {share} {width}x{height}");
            }
        };
        for p in game.peds().unwrap().iter().filter(|p| p.id != 0 && !p.name.to_lowercase().starts_with("special")) {
            let c = wardrobe.ped(p);
            check(&format!("{}-{}", p.id, p.name), c, FRONT);
        }
        for c in game.clothes().unwrap() {
            let name = format!("shop-{}-{}-{}", c.body_part, c.model, c.texture);
            let look = wardrobe.cj(&[(c.body_part, &c.texture, &c.model)]);
            let worn = [0, 1, 2, 3, 13, 14, 15, 16].contains(&c.body_part);
            let expect = if c.body_part < 4 { 5 } else { 6 };
            if worn {
                assert_eq!(look.as_ref().unwrap().parts.len(), expect, "{name}: a piece is missing");
                assert!(look.as_ref().unwrap().parts.iter().all(|p| p.all.is_some()), "{name}: no texture");
            }
            check(&name, look, FRONT);
        }
        let outfits: [(&str, &[(u8, &str, &str)]); 3] = [
            ("cj", &[]),
            ("cj-hoody", &[(0, "hoodyablack", "hoodya"), (13, "neckgold", "neck"), (16, "capblk", "cap"), (15, "glasses01", "glasses01")]),
            ("cj-afro", &[(1, "afro", "afro"), (14, "watchgno", "watch")]),
        ];
        for (name, o) in outfits {
            let c = wardrobe.cj(o);
            check(name, c, FRONT);
            let c = wardrobe.cj(o);
            check(&format!("{name}-side"), c, View { yaw: 1.0, pitch: 0.2, zoom: 1.0 });
            let c = wardrobe.cj(o);
            check(&format!("{name}-face"), c, View { yaw: 0.4, pitch: 0.0, zoom: 3.0 });
        }
    }
}
