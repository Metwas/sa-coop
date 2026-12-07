//! New wheels for the mod shop and menus: detailed models made here, so there's
//! nothing to download. Each design comes in three rim sizes.
//!
//! They're a metre across like the game's own (which scales them to the car),
//! with the axle along x and the outside face at +x.

use std::f32::consts::TAU;

/// How much wider a motorbike's back wheel is.
pub const REAR_WIDER: f32 = 1.3;
/// Model ids the game leaves unused.
pub const FIRST_ID: u16 = 6600;
/// Where the game lists its tuning parts.
pub const GAME_LIST: &str = "data/maps/veh_mods/veh_mods.ide";
pub const TXD: &str = "coopwheels";
const TEXTURE: &str = "coopwheel";
/// Materials of this colour are rubber: wheel paint leaves them alone.
pub const RUBBER: [u8; 3] = [250, 250, 250];

#[derive(Clone, Copy, PartialEq)]
enum Tyre {
    Road,
    AllTerrain,
    Mud,
    /// wide and soft, for quads
    Balloon,
    // ---- motorbikes
    Knobbly,
    Trail,
    Street,
}

#[derive(Clone, Copy, PartialEq)]
enum Rim {
    FiveSpoke,
    MultiSpoke,
    Mesh,
    DeepDish,
    Steel,
    Beadlock,
    SixSpoke,
    // ---- motorbikes
    Wire,
    Cast,
}

struct Design {
    label: &'static str,
    tyre: Tyre,
    rim: Rim,
    /// (inches, rim compared to the whole wheel)
    sizes: [(u8, f32); 3],
}

const ROAD: [(u8, f32); 3] = [(17, 0.66), (19, 0.74), (22, 0.83)];
const DIRT: [(u8, f32); 3] = [(18, 0.66), (19, 0.73), (21, 0.80)];
const OFFROAD: [(u8, f32); 3] = [(15, 0.50), (17, 0.58), (20, 0.68)];

const DESIGNS: [Design; 12] = [
    Design { label: "Mud terrain", tyre: Tyre::Mud, rim: Rim::Steel, sizes: OFFROAD },
    Design { label: "Beadlock mud", tyre: Tyre::Mud, rim: Rim::Beadlock, sizes: OFFROAD },
    Design { label: "All-terrain", tyre: Tyre::AllTerrain, rim: Rim::SixSpoke, sizes: OFFROAD },
    Design { label: "Five-spoke", tyre: Tyre::Road, rim: Rim::FiveSpoke, sizes: ROAD },
    Design { label: "Multi-spoke", tyre: Tyre::Road, rim: Rim::MultiSpoke, sizes: ROAD },
    Design { label: "Mesh", tyre: Tyre::Road, rim: Rim::Mesh, sizes: ROAD },
    Design { label: "Deep dish", tyre: Tyre::Road, rim: Rim::DeepDish, sizes: ROAD },
    Design { label: "ATV knobbly", tyre: Tyre::Balloon, rim: Rim::SixSpoke, sizes: [(8, 0.40), (10, 0.47), (12, 0.55)] },
    Design { label: "Motocross", tyre: Tyre::Knobbly, rim: Rim::Wire, sizes: DIRT },
    Design { label: "Trail", tyre: Tyre::Trail, rim: Rim::Wire, sizes: DIRT },
    Design { label: "Sport", tyre: Tyre::Street, rim: Rim::Cast, sizes: [(17, 0.68), (18, 0.75), (19, 0.82)] },
    Design { label: "Cruiser", tyre: Tyre::Street, rim: Rim::Wire, sizes: [(15, 0.58), (16, 0.65), (18, 0.74)] },
];
/// The first that's for motorbikes.
const FIRST_BIKE: usize = 8;

pub const COUNT: u16 = DESIGNS.len() as u16 * 3;

pub fn is_ours(id: u16) -> bool {
    (FIRST_ID..FIRST_ID + COUNT).contains(&id)
}

pub fn ids() -> impl Iterator<Item = u16> {
    FIRST_ID..FIRST_ID + COUNT
}

fn pick(id: u16) -> Option<(&'static Design, (u8, f32))> {
    let n = is_ours(id).then(|| (id - FIRST_ID) as usize)?;
    let d = &DESIGNS[n / 3];
    Some((d, d.sizes[n % 3]))
}

/// The "wheel_" tells the game where it goes.
pub fn name(id: u16) -> String {
    format!("wheel_co{:02}", id - FIRST_ID + 1)
}

pub fn label(id: u16) -> Option<String> {
    pick(id).map(|(d, (inches, _))| format!("{} {inches} inch", d.label))
}

/// For motorbikes and bicycles, rather than cars and quads.
pub fn is_bike(id: u16) -> bool {
    is_ours(id) && (id - FIRST_ID) as usize / 3 >= FIRST_BIKE
}

/// Grips on dirt.
pub fn is_offroad(id: u16) -> bool {
    pick(id).is_some_and(|(d, _)| !matches!(d.tyre, Tyre::Road | Tyre::Street))
}

/// Its model, by name.
pub fn dff_named(n: &str) -> Option<Vec<u8>> {
    ids().find(|id| name(*id) == n).and_then(dff)
}

pub fn dff(id: u16) -> Option<Vec<u8>> {
    let (d, (_, frac)) = pick(id)?;
    Some(build(d, frac).dff(&name(id)))
}

/// Lines for veh_mods.ide, put into the game's own.
pub fn ide(game: &str) -> String {
    let mut out = String::new();
    let mut done = false;
    for l in game.lines() {
        out += l;
        out += "\r\n";
        if l.trim() == "objs" && !done {
            done = true;
            for id in ids() {
                out += &format!("{id}, {}, {TXD}, 100, 2097152\r\n", name(id));
            }
        }
    }
    out
}

// -------------------------------------------------------------------- shapes

const RUBBER_MAT: u16 = 0;
const METAL_MAT: u16 = 1;

/// Rows of the texture (v): where each surface is.
const GROOVE: (f32, f32) = (0.01, 0.05);
const TREAD: (f32, f32) = (0.07, 0.19);
const SIDE: (f32, f32) = (0.21, 0.43);
const LUG: (f32, f32) = (0.45, 0.49);
const METAL: f32 = 0.70;
const DARK: f32 = 0.95;

type P3 = [f32; 3];
type P2 = [f32; 2];

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn cross(a: P3, b: P3) -> P3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn dot(a: P3, b: P3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn unit(a: P3) -> P3 {
    let l = dot(a, a).sqrt().max(1e-9);
    [a[0] / l, a[1] / l, a[2] / l]
}
/// x along the axle, then round it.
fn round(x: f32, r: f32, a: f32) -> P3 {
    [x, r * a.cos(), r * a.sin()]
}

#[derive(Default)]
struct Mesh {
    pos: Vec<P3>,
    nrm: Vec<P3>,
    uv: Vec<P2>,
    tris: Vec<([u16; 3], u16)>,
    metal: [u8; 3],
}

impl Mesh {
    fn vert(&mut self, p: P3, n: P3, uv: P2) -> u16 {
        self.pos.push(p);
        self.nrm.push(unit(n));
        self.uv.push(uv);
        (self.pos.len() - 1) as u16
    }

    /// Wound to face the way its normals do.
    fn tri(&mut self, mut t: [u16; 3], mat: u16) {
        let [a, b, c] = t.map(|i| self.pos[i as usize]);
        let face = cross(sub(b, a), sub(c, a));
        if dot(face, face) < 1e-14 {
            return;
        }
        if dot(face, self.nrm[t[0] as usize]) < 0.0 {
            t.swap(1, 2);
        }
        self.tris.push((t, mat));
    }

    /// A flat four-sided face, seen from the side `out` is on.
    fn quad(&mut self, p: [P3; 4], uv: [P2; 4], out: P3, mat: u16) {
        let mut n = cross(sub(p[2], p[0]), sub(p[3], p[1]));
        if dot(n, out) < 0.0 {
            n = [-n[0], -n[1], -n[2]];
        }
        let v: [u16; 4] = std::array::from_fn(|i| self.vert(p[i], n, uv[i]));
        self.tri([v[0], v[1], v[2]], mat);
        self.tri([v[0], v[2], v[3]], mat);
    }

    /// A ring made by turning a line of (x, radius, v) points round the axle;
    /// the outside is on the left of the line (x across, radius up). Corners
    /// are sharp past 40 degrees. `u` gives the texture across, per point.
    fn turn(&mut self, line: &[(f32, f32, f32)], steps: usize, mat: u16, u: impl Fn(usize, f32) -> f32) {
        let edge = |i: usize| {
            let (a, b) = (line[i], line[i + 1]);
            let (dx, dr) = (b.0 - a.0, b.1 - a.1);
            let l = (dx * dx + dr * dr).sqrt().max(1e-9);
            (-dr / l, dx / l)
        };
        let blend = |a: (f32, f32), b: (f32, f32)| if a.0 * b.0 + a.1 * b.1 > 0.77 { (a.0 + b.0, a.1 + b.1) } else { a };
        for i in 0..line.len() - 1 {
            let e = edge(i);
            let n0 = if i > 0 { blend(e, edge(i - 1)) } else { e };
            let n1 = if i + 2 < line.len() { blend(e, edge(i + 1)) } else { e };
            let mut prev: Option<[u16; 2]> = None;
            for s in 0..=steps {
                let t = s as f32 / steps as f32;
                let a = t * TAU;
                let mut put = |k: usize, n: (f32, f32)| {
                    let (x, r, v) = line[k];
                    self.vert(round(x, r, a), [n.0, n.1 * a.cos(), n.1 * a.sin()], [u(k, t), v])
                };
                let now = [put(i, n0), put(i + 1, n1)];
                if let Some(p) = prev {
                    self.tri([p[0], p[1], now[1]], mat);
                    self.tri([p[0], now[1], now[0]], mat);
                }
                prev = Some(now);
            }
        }
    }

    /// Everything added since `from` (a count of vertices and of triangles),
    /// again on the other side of the wheel.
    fn mirror(&mut self, from: (usize, usize)) {
        let shift = (self.pos.len() - from.0) as u16;
        for i in from.0..self.pos.len() {
            let (p, n) = (self.pos[i], self.nrm[i]);
            self.pos.push([-p[0], p[1], p[2]]);
            self.nrm.push([-n[0], n[1], n[2]]);
            self.uv.push(self.uv[i]);
        }
        for i in from.1..self.tris.len() {
            let ([a, b, c], mat) = self.tris[i];
            self.tris.push(([a + shift, c + shift, b + shift], mat));
        }
    }

    /// A block of rubber standing up from the tread: corners as (angle, x),
    /// from radius `r0` to `r1`, smaller at the top.
    fn block(&mut self, corners: &[P2], r0: f32, r1: f32) {
        let n = corners.len() as f32;
        let mid = corners.iter().fold([0.0, 0.0], |m, c| [m[0] + c[0] / n, m[1] + c[1] / n]);
        let top: Vec<P2> = corners.iter().map(|c| [mid[0] + (c[0] - mid[0]) * 0.86, mid[1] + (c[1] - mid[1]) * 0.9]).collect();
        let up = [0.0, mid[0].cos(), mid[0].sin()];
        let at = |c: P2, r: f32| round(c[1], r, c[0]);
        // face: rubbed grey
        let hub = self.vert(round(mid[1], r1, mid[0]), up, [0.5, (LUG.0 + LUG.1) / 2.0]);
        let rim: Vec<u16> = top.iter().map(|c| self.vert(at(*c, r1), up, [c[1] * 3.0 + 0.5 + (c[0] - mid[0]) * 2.0, LUG.0])).collect();
        for i in 0..rim.len() {
            self.tri([hub, rim[i], rim[(i + 1) % rim.len()]], RUBBER_MAT);
        }
        // sides: dark at the bottom
        for i in 0..corners.len() {
            let j = (i + 1) % corners.len();
            let p = [at(corners[i], r0), at(corners[j], r0), at(top[j], r1), at(top[i], r1)];
            let m = sub(unit_mid(&p), round(mid[1], (r0 + r1) / 2.0, mid[0]));
            let dark = [0.2, GROOVE.0];
            let light = [0.2, TREAD.0];
            self.quad(p, [dark, dark, light, light], m, RUBBER_MAT);
        }
    }

    /// A rib on the sidewall, from radius `r0` to `r1`, standing out `h`.
    fn rib(&mut self, a0: f32, a1: f32, r0: f32, r1: f32, x: f32, h: f32) {
        let s = x.signum();
        let (b0, b1) = (a0 + (a1 - a0) * 0.12, a1 - (a1 - a0) * 0.12);
        let low = [round(x, r0, a0), round(x, r0, a1), round(x * 0.97, r1, a1), round(x * 0.97, r1, a0)];
        let high = [round(x + s * h * 0.4, r0 + 0.004, b0), round(x + s * h * 0.4, r0 + 0.004, b1), round(x + s * h, r1, b1), round(x + s * h, r1, b0)];
        let g = [0.4, LUG.0];
        let d = [0.2, GROOVE.1];
        self.quad(high, [g; 4], [s, 0.0, 0.0], RUBBER_MAT);
        let mid = unit_mid(&low);
        for i in 0..4 {
            let j = (i + 1) % 4;
            let p = [low[i], low[j], high[j], high[i]];
            self.quad(p, [d, d, g, g], sub(unit_mid(&p), mid), RUBBER_MAT);
        }
    }

    /// A round bolt or cap facing out, at a place on the wheel's face.
    fn bolt(&mut self, y: f32, z: f32, r: f32, x0: f32, x1: f32, sides: usize, v: f32, shade: f32) {
        let at = |k: usize, x: f32, r: f32| {
            let a = k as f32 / sides as f32 * TAU;
            [x, y + r * a.cos(), z + r * a.sin()]
        };
        let hub = self.vert([x1, y, z], [1.0, 0.0, 0.0], [shade, v]);
        for k in 0..sides {
            let (a, b) = (at(k, x1, r * 0.85), at(k + 1, x1, r * 0.85));
            let va = self.vert(a, [1.0, 0.0, 0.0], [shade, v]);
            let vb = self.vert(b, [1.0, 0.0, 0.0], [shade, v]);
            self.tri([hub, va, vb], METAL_MAT);
            let p = [at(k, x0, r), at(k + 1, x0, r), b, a];
            let out = sub(unit_mid(&p), [(x0 + x1) / 2.0, y, z]);
            self.quad(p, [[shade * 0.35, v], [shade * 0.35, v], [shade, v], [shade, v]], out, METAL_MAT);
        }
    }

    /// A spoke: stations of (angle, radius, half width, x of its face), `deep`
    /// thick, with bevelled edges.
    fn spoke(&mut self, path: &[(f32, f32, f32, f32)], deep: f32) {
        // across the spoke: (sideways, out, brightness)
        let section = |w: f32, x: f32| {
            let b = (w * 0.3).min(0.008);
            [(-w, x - deep, 0.18), (-w, x - b, 0.55), (-w + b, x, 0.95), (w - b, x, 0.95), (w, x - b, 0.55), (w, x - deep, 0.18)]
        };
        for s in path.windows(2) {
            let ring = |(a, r, w, x): (f32, f32, f32, f32)| section(w, x).map(|(side, x, l)| ([x, r * a.cos() - side * a.sin(), r * a.sin() + side * a.cos()], l));
            let (p, q) = (ring(s[0]), ring(s[1]));
            let mid = unit_mid(&[p[0].0, p[5].0, q[0].0, q[5].0]);
            for i in 0..5 {
                let c = [p[i].0, p[i + 1].0, q[i + 1].0, q[i].0];
                // darker towards the hub and deep in the wheel
                let l = |k: f32, x: f32| (k * (0.72 + x * 2.2)).clamp(0.05, 0.97);
                let uv = [[l(p[i].1, p[i].0[0]), METAL], [l(p[i + 1].1, p[i + 1].0[0]), METAL], [l(q[i + 1].1, q[i + 1].0[0]), METAL], [l(q[i].1, q[i].0[0]), METAL]];
                self.quad(c, uv, sub(unit_mid(&c), mid), METAL_MAT);
            }
        }
    }
}

fn unit_mid(p: &[P3]) -> P3 {
    let n = p.len() as f32;
    p.iter().fold([0.0; 3], |m, q| [m[0] + q[0] / n, m[1] + q[1] / n, m[2] + q[2] / n])
}

fn build(d: &Design, frac: f32) -> Mesh {
    let metal = match d.rim {
        Rim::Steel => [78, 78, 80],
        Rim::Beadlock => [104, 104, 108],
        Rim::SixSpoke => [168, 168, 172],
        Rim::Cast => [120, 120, 124],
        _ => [255; 3],
    };
    let mut m = Mesh { metal, ..Default::default() };
    let outer = 0.495;
    let rr = outer * frac;
    // half the width
    let w = match d.tyre {
        Tyre::Road => 0.150,
        Tyre::AllTerrain => 0.162,
        Tyre::Mud => 0.172,
        Tyre::Balloon => 0.225,
        Tyre::Knobbly | Tyre::Trail => 0.098,
        Tyre::Street => 0.104,
    };
    if matches!(d.rim, Rim::Wire | Rim::Cast) {
        bike_tyre(&mut m, d.tyre, outer, rr, w);
        bike_rim(&mut m, d.rim, rr, w);
        return m;
    }
    tyre(&mut m, d.tyre, outer, rr, w);
    rim(&mut m, d.rim, rr, w);
    m
}

fn tyre(m: &mut Mesh, kind: Tyre, outer: f32, rr: f32, w: f32) {
    const STEPS: usize = 48;
    let tread = match kind {
        Tyre::Road => outer,
        Tyre::AllTerrain => outer - 0.016,
        Tyre::Mud | Tyre::Balloon => outer - 0.030,
        _ => outer,
    };
    let h = tread - rr;
    let v = |t: f32| SIDE.0 + (SIDE.1 - SIDE.0) * t;
    // up one sidewall: it bulges, then rolls over at the shoulder
    let wall: [(f32, f32, f32); 7] = [
        (0.84 * w, rr + 0.004, v(1.0)),
        (0.92 * w, rr + h * 0.10, v(0.92)),
        (0.98 * w, rr + h * 0.32, v(0.7)),
        (1.00 * w, rr + h * 0.52, v(0.5)),
        (0.975 * w, rr + h * 0.74, v(0.25)),
        (0.91 * w, rr + h * 0.91, v(0.08)),
        (0.80 * w, tread - 0.003, v(0.0)),
    ];
    let side: Vec<_> = wall.to_vec();
    let back: Vec<_> = side.iter().map(|p| (-p.0, p.1, p.2)).collect();
    let front: Vec<_> = side.iter().rev().copied().collect();
    m.turn(&back, STEPS, RUBBER_MAT, |_, t| t * 2.0);
    m.turn(&front, STEPS, RUBBER_MAT, |_, t| t * 2.0);

    let edge = 0.80 * w;
    if kind == Tyre::Road {
        // four ribs with grooves between
        let (gw, gd) = (0.009, 0.012);
        let mut line = vec![(-edge, tread - 0.003, TREAD.0), (-edge + 0.02, tread, TREAD.0 + 0.02)];
        for (k, x) in [-0.45, 0.0, 0.45].into_iter().enumerate() {
            let x = x * edge;
            let t = TREAD.0 + (TREAD.1 - TREAD.0) * (k as f32 + 1.0) / 4.0;
            line.extend([(x - gw, tread, t), (x - gw * 0.6, tread - gd, GROOVE.0), (x + gw * 0.6, tread - gd, GROOVE.0), (x + gw, tread, t)]);
        }
        line.extend([(edge - 0.02, tread, TREAD.1 - 0.02), (edge, tread - 0.003, TREAD.1)]);
        m.turn(&line, STEPS, RUBBER_MAT, |_, t| t * 20.0);
        return;
    }
    // bare carcass between the blocks
    m.turn(&[(-edge, tread - 0.003, GROOVE.0), (0.0, tread, GROOVE.1), (edge, tread - 0.003, GROOVE.0)], STEPS, RUBBER_MAT, |_, t| t * 8.0);
    let base = tread - 0.006;
    match kind {
        Tyre::Mud | Tyre::Balloon => {
            let n = if kind == Tyre::Mud { 22 } else { 16 };
            let p = TAU / n as f32;
            for k in 0..n {
                for s in [-1.0f32, 1.0] {
                    let a = (k as f32 + if s > 0.0 { 0.5 } else { 0.0 }) * p;
                    // chevrons down the middle, long and short by turns
                    let long = if k % 2 == 0 { 0.06 } else { -0.04 };
                    let x = |t: f32| s * t * w;
                    m.block(&[[a - p * 0.20, x(0.06)], [a + p * 0.14, x(0.03)], [a + p * 0.42, x(0.42 + long)], [a + p * 0.30, x(0.54 + long)], [a + p * 0.02, x(0.50 + long)]], base, outer);
                    // shoulder blocks, every other one further out
                    let far = if k % 2 == 0 { 1.04 } else { 0.95 };
                    let b = a + p * 0.36;
                    m.block(&[[b - p * 0.30, x(0.64)], [b + p * 0.26, x(0.60)], [b + p * 0.30, x(far)], [b - p * 0.26, x(far)]], base - 0.02, outer - 0.004);
                    // and down the sidewall
                    m.rib(b - p * 0.24, b + p * 0.26, tread - if k % 2 == 0 { 0.085 } else { 0.055 }, outer - 0.012, x(0.96), 0.014);
                }
            }
        }
        _ => {
            let n = 30;
            let p = TAU / n as f32;
            for k in 0..n {
                let a = k as f32 * p;
                for s in [-1.0f32, 1.0] {
                    let x = |t: f32| s * t * w;
                    let a = if s > 0.0 { a + p * 0.5 } else { a };
                    m.block(&[[a - p * 0.36, x(0.04)], [a + p * 0.22, x(0.02)], [a + p * 0.40, x(0.22)], [a + p * 0.12, x(0.31)], [a - p * 0.26, x(0.26)]], base, outer);
                    let b = a + p * 0.42;
                    m.block(&[[b - p * 0.30, x(0.36)], [b + p * 0.34, x(0.34)], [b + p * 0.36, x(0.58)], [b - p * 0.20, x(0.62)]], base, outer);
                    let c = a + p * 0.1;
                    m.block(&[[c - p * 0.34, x(0.68)], [c + p * 0.32, x(0.66)], [c + p * 0.30, x(0.93)], [c - p * 0.32, x(0.93)]], base - 0.012, outer - 0.003);
                    if k % 2 == 0 {
                        m.rib(c - p * 0.3, c + p * 0.3, tread - 0.05, outer - 0.012, x(0.93), 0.008);
                    }
                }
            }
        }
    }
}

fn rim(m: &mut Mesh, kind: Rim, rr: f32, w: f32) {
    const STEPS: usize = 40;
    let lip = 0.93 * w;
    // how far in the face of the wheel sits, at the edge and the middle
    let (edge, hub, hub_r) = match kind {
        Rim::FiveSpoke => (0.74 * w, 0.52 * w, 0.075),
        Rim::MultiSpoke => (0.80 * w, 0.46 * w, 0.070),
        Rim::Mesh => (0.66 * w, 0.40 * w, 0.085),
        Rim::DeepDish => (0.02 * w, 0.10 * w, 0.080),
        Rim::Steel => (0.34 * w, 0.50 * w, 0.095),
        Rim::Beadlock => (0.52 * w, 0.36 * w, 0.090),
        _ => (0.62 * w, 0.44 * w, 0.085f32.min(rr * 0.42)),
    };
    let flat = |shade: f32| move |_: usize, _: f32| shade;
    // lip, then the barrel going in, darker as it goes
    let barrel = [
        (0.82 * w, rr + 0.010, METAL),
        (lip - 0.004, rr + 0.012, METAL),
        (lip, rr + 0.006, METAL),
        (lip, rr - 0.004, METAL),
        (lip - 0.012, rr - 0.014, METAL),
        (0.55 * w, rr - 0.022, METAL),
        (0.1 * w, rr - 0.030, METAL),
        (-0.8 * w, rr - 0.034, METAL),
    ];
    let shade = [0.7, 0.9, 0.97, 0.9, 0.7, 0.45, 0.25, 0.08];
    m.turn(&barrel, STEPS, METAL_MAT, |k, _| shade[k]);
    // what's behind: a dark plate, and the brake disc in front of it
    m.turn(&[(-0.3 * w, rr - 0.03, DARK), (-0.3 * w, 0.0, DARK)], 24, METAL_MAT, flat(0.1));
    let disc = rr * 0.66;
    m.turn(&[(-0.22 * w, disc, DARK), (-0.12 * w, disc, DARK), (-0.12 * w, disc * 0.5, DARK), (-0.06 * w, disc * 0.46, DARK), (-0.06 * w, 0.0, DARK)], 32, METAL_MAT, |k, _| [0.3, 0.75, 0.6, 0.35, 0.3][k]);

    let end = rr - 0.016;
    let start = hub_r * 0.8;
    // points along a straight spoke
    let straight = |a: f32, wide_in: f32, wide_out: f32, r1: f32| -> Vec<(f32, f32, f32, f32)> {
        (0..=4)
            .map(|i| {
                let t = i as f32 / 4.0;
                // rises from the hub, flat towards the edge
                (a, start + (r1 - start) * t, wide_in + (wide_out - wide_in) * t, hub + (edge - hub) * (1.0 - (1.0 - t).powi(2)))
            })
            .collect()
    };
    let deep = 0.030;
    match kind {
        Rim::FiveSpoke | Rim::DeepDish => {
            for k in 0..5 {
                let a = k as f32 / 5.0 * TAU;
                // pairs that part towards the edge
                for s in [-1.0f32, 1.0] {
                    let mut p = straight(a, 0.020, 0.017, end);
                    for (i, q) in p.iter_mut().enumerate() {
                        q.0 += s * (0.020 + 0.012 * i as f32 * if kind == Rim::DeepDish { 0.4 } else { 1.0 }) / q.1.max(0.07);
                    }
                    m.spoke(&p, deep);
                }
            }
        }
        Rim::MultiSpoke => {
            for k in 0..14 {
                m.spoke(&straight(k as f32 / 14.0 * TAU, 0.010, 0.0085, end), deep * 0.8);
            }
        }
        Rim::Mesh => {
            // crossing spokes, half leaning each way
            for k in 0..12 {
                let a = k as f32 / 12.0 * TAU;
                for s in [-1.0f32, 1.0] {
                    let mut p = straight(a, 0.0085, 0.0075, end);
                    for (i, q) in p.iter_mut().enumerate() {
                        q.0 += s * TAU / 24.0 * 1.5 * i as f32 / 4.0;
                    }
                    m.spoke(&p, deep * 0.7);
                }
            }
        }
        Rim::SixSpoke | Rim::Wire | Rim::Cast => {
            for k in 0..6 {
                m.spoke(&straight(k as f32 / 6.0 * TAU, 0.030, 0.036, end), deep);
            }
        }
        Rim::Beadlock => {
            for k in 0..8 {
                m.spoke(&straight(k as f32 / 8.0 * TAU, 0.022, 0.026, end), deep);
            }
        }
        Rim::Steel => {
            // a pressed disc with windows round it
            let (a, b) = (start + (end - start) * 0.52, start + (end - start) * 0.84);
            let x = |r: f32| hub + (edge - hub) * ((r - start) / (end - start)).powi(2);
            m.turn(&[(x(end), end, METAL), (x(b), b, METAL), (x(b) - 0.02, b, METAL)], STEPS, METAL_MAT, |k, _| [0.5, 0.8, 0.15][k]);
            m.turn(&[(x(a) - 0.02, a, METAL), (x(a), a, METAL), (x(a) + 0.006, a * 0.85, METAL), (hub + 0.008, start, METAL)], STEPS, METAL_MAT, |k, _| [0.15, 0.8, 0.9, 0.75][k]);
            for k in 0..10 {
                let c = k as f32 / 10.0 * TAU;
                let wide = |r: f32| r * TAU / 10.0 * 0.26;
                m.spoke(&[(c, a - 0.004, wide(a), x(a)), (c, (a + b) / 2.0, wide(a) * 0.85, x((a + b) / 2.0)), (c, b + 0.004, wide(b), x(b))], 0.02);
            }
        }
    }
    // hub, nuts and cap
    m.turn(
        &[(hub - 0.05, hub_r, METAL), (hub - 0.006, hub_r, METAL), (hub + 0.004, hub_r - 0.008, METAL), (hub + 0.006, 0.036, METAL), (hub + 0.018, 0.032, METAL), (hub + 0.024, 0.024, METAL), (hub + 0.026, 0.0, METAL)],
        28,
        METAL_MAT,
        |k, _| [0.2, 0.6, 0.9, 0.7, 0.95, 0.5, 0.4][k],
    );
    let nuts = if matches!(kind, Rim::SixSpoke | Rim::Steel | Rim::Beadlock) { 6 } else { 5 };
    for k in 0..nuts {
        let a = (k as f32 + 0.5) / nuts as f32 * TAU;
        let r = hub_r * 0.72;
        m.bolt(r * a.cos(), r * a.sin(), 0.009, hub, hub + 0.016, 6, DARK, 0.8);
    }
    if kind == Rim::Beadlock {
        // the ring that clamps the tyre on
        m.turn(&[(lip - 0.004, rr + 0.034, METAL), (lip + 0.014, rr + 0.032, METAL), (lip + 0.016, rr + 0.004, METAL), (lip, rr - 0.004, METAL)], STEPS, METAL_MAT, |k, _| [0.4, 0.95, 0.85, 0.4][k]);
        for k in 0..20 {
            let a = k as f32 / 20.0 * TAU;
            let r = rr + 0.018;
            m.bolt(r * a.cos(), r * a.sin(), 0.0075, lip + 0.012, lip + 0.023, 6, DARK, 0.85);
        }
    }
}

/// Round in section, so it can lean.
fn bike_tyre(m: &mut Mesh, kind: Tyre, outer: f32, rr: f32, w: f32) {
    const STEPS: usize = 48;
    let tall = match kind {
        Tyre::Knobbly => 0.030,
        Tyre::Trail => 0.016,
        _ => 0.0,
    };
    let top = outer - tall;
    // how far down the tread is, out from the middle
    let drop = |x: f32| 0.072 * (x / w).powi(2);
    let bead = 0.62 * w;
    let h = top - drop(w * 0.9) - rr;
    let v = |t: f32| SIDE.0 + (SIDE.1 - SIDE.0) * t;
    let from = (m.pos.len(), m.tris.len());
    // half of it, from the middle of the tread out and down to the rim
    let tread = |k: usize| if tall > 0.0 { GROOVE.0 } else { TREAD.0 + (TREAD.1 - TREAD.0) * k as f32 / 4.0 };
    let crown: Vec<_> = [0.0, 0.25, 0.5, 0.75, 0.9].iter().enumerate().map(|(k, t)| (t * w, top - drop(t * w), tread(k))).collect();
    m.turn(&crown, STEPS, RUBBER_MAT, |_, t| t * 18.0);
    let side = [(0.90 * w, top - drop(0.9 * w), v(0.0)), (0.99 * w, rr + h * 0.62, v(0.3)), (0.92 * w, rr + h * 0.30, v(0.65)), (0.76 * w, rr + h * 0.08, v(0.9)), (bead, rr + 0.004, v(1.0))];
    m.turn(&side, STEPS, RUBBER_MAT, |_, t| t * 2.0);
    if tall > 0.0 {
        let n = if kind == Tyre::Knobbly { 30 } else { 38 };
        let p = TAU / n as f32;
        for k in 0..n {
            let a = k as f32 * p;
            let mut knob = |a: f32, x0: f32, x1: f32, long: f32| {
                let mid = (x0 + x1) / 2.0 * w;
                let lean = (x1 - x0) * 0.25 * p;
                let c = [[a - p * long, x0 * w], [a + p * long, x0 * w], [a + p * long + lean, x1 * w], [a - p * long + lean, x1 * w]];
                m.block(&c, top - drop(mid) - 0.012, outer - drop(mid));
            };
            // by turns: one across the middle (half here, half mirrored) and a pair
            if k % 2 == 0 {
                knob(a, 0.0, 0.26, 0.30);
                knob(a + p * 0.1, 0.60, 0.80, 0.30);
            } else {
                knob(a, 0.16, 0.46, 0.28);
                knob(a, 0.66, 0.86, 0.30);
            }
            knob(a + p * 0.5, 0.86, 1.02, 0.26);
        }
    }
    m.mirror(from);
}

/// Seen from both sides, and through.
fn bike_rim(m: &mut Mesh, kind: Rim, rr: f32, w: f32) {
    const STEPS: usize = 40;
    let from = (m.pos.len(), m.tris.len());
    let lip = 0.66 * w;
    let hoop = [(lip - 0.008, rr + 0.010, METAL), (lip, rr + 0.008, METAL), (lip, rr - 0.004, METAL), (lip - 0.010, rr - 0.012, METAL), (lip * 0.5, rr - 0.022, METAL), (0.0, rr - 0.026, METAL)];
    m.turn(&hoop, STEPS, METAL_MAT, |k, _| [0.7, 0.95, 0.9, 0.8, 0.6, 0.45][k]);
    let end = rr - 0.018;
    let (hub_r, hub_x) = if kind == Rim::Wire { (0.048, 0.072) } else { (0.062, 0.060) };
    if kind == Rim::Wire {
        // thin spokes, laced both ways
        for k in 0..18 {
            let a = k as f32 / 18.0 * TAU;
            let s = if k % 2 == 0 { 1.0 } else { -1.0 };
            m.spoke(&[(a, hub_r * 0.9, 0.0036, hub_x - 0.006), (a + s * 0.38, end, 0.0034, 0.012)], 0.006);
        }
    } else {
        for k in 0..6 {
            let a = k as f32 / 6.0 * TAU;
            // each splits in two at the hoop
            let fork = hub_r + (end - hub_r) * 0.5;
            m.spoke(&[(a, hub_r * 0.8, 0.017, 0.046), (a, fork, 0.013, 0.034)], 0.034);
            for s in [-1.0f32, 1.0] {
                m.spoke(&[(a, fork - 0.008, 0.010, 0.034), (a + s * 0.16, end, 0.009, 0.030)], 0.030);
            }
        }
    }
    m.turn(&[(0.0, hub_r * 0.9, METAL), (hub_x - 0.012, hub_r * 0.9, METAL), (hub_x - 0.012, hub_r, METAL), (hub_x, hub_r, METAL), (hub_x + 0.004, hub_r - 0.006, METAL), (hub_x + 0.006, 0.020, METAL), (hub_x + 0.02, 0.018, METAL), (hub_x + 0.02, 0.0, METAL)], 20, METAL_MAT, |k, _| [0.5, 0.35, 0.5, 0.75, 0.9, 0.7, 0.5, 0.3][k]);
    // brake disc, with its carrier
    let disc = (rr * 0.5).min(0.19);
    let x = hub_x + 0.004;
    m.turn(&[(x - 0.008, disc, DARK), (x, disc, DARK), (x, disc * 0.68, DARK), (x - 0.008, disc * 0.68, DARK)], 32, METAL_MAT, |k, _| [0.5, 0.9, 0.75, 0.4][k]);
    // (its inside face)
    m.turn(&[(x - 0.008, disc * 0.68, DARK), (x - 0.008, disc, DARK)], 32, METAL_MAT, |_, _| 0.45);
    for k in 0..6 {
        m.spoke(&[(k as f32 / 6.0 * TAU, hub_r * 0.7, 0.008, x), (k as f32 / 6.0 * TAU + 0.12, disc * 0.72, 0.007, x)], 0.006);
        let a = (k as f32 + 0.5) / 6.0 * TAU;
        m.bolt(hub_r * 0.75 * a.cos(), hub_r * 0.75 * a.sin(), 0.006, hub_x, hub_x + 0.010, 6, DARK, 0.7);
    }
    m.mirror(from);
}

// --------------------------------------------------------------- model files

const VERSION: u32 = 0x1803_FFFF;

fn chunk(ty: u32, body: &[u8]) -> Vec<u8> {
    let mut v = vec![];
    for x in [ty, body.len() as u32, VERSION] {
        v.extend(x.to_le_bytes());
    }
    v.extend(body);
    v
}

fn text(s: &str) -> Vec<u8> {
    let mut b = s.as_bytes().to_vec();
    b.push(0);
    b.resize(b.len().next_multiple_of(4), 0);
    chunk(2, &b)
}

fn floats(f: &[f32]) -> Vec<u8> {
    f.iter().flat_map(|x| x.to_le_bytes()).collect()
}
fn words(f: &[u32]) -> Vec<u8> {
    f.iter().flat_map(|x| x.to_le_bytes()).collect()
}

/// `shine`: how much light it throws back; `mirror`: how much it reflects.
fn material(colour: [u8; 3], shine: f32, mirror: f32) -> Vec<u8> {
    let mut s = words(&[0]);
    s.extend([colour[0], colour[1], colour[2], 255]);
    s.extend(words(&[0, 1]));
    s.extend(floats(&[0.4, 1.0, 1.0]));
    let mut tex = chunk(1, &0x0001_1106u32.to_le_bytes());
    tex.extend(text(TEXTURE));
    tex.extend(text(""));
    tex.extend(chunk(3, &[]));
    let mut ext = chunk(0x120, &words(&[2, 2, 0, 0, 0, 0]));
    let mut reflect = floats(&[1.0, 1.0, 1.0, 1.0, mirror]);
    reflect.extend(words(&[0]));
    ext.extend(chunk(0x0253_F2FC, &reflect));
    let mut spec = floats(&[shine]);
    let mut dot = b"vehiclespecdot64".to_vec();
    dot.resize(24, 0);
    spec.extend(dot);
    ext.extend(chunk(0x0253_F2F6, &spec));
    let mut b = chunk(1, &s);
    b.extend(chunk(6, &tex));
    b.extend(chunk(3, &ext));
    chunk(7, &b)
}

impl Mesh {
    fn dff(&self, name: &str) -> Vec<u8> {
        let mut g = words(&[0x0001_0076, self.tris.len() as u32, self.pos.len() as u32, 1]);
        for uv in &self.uv {
            g.extend(floats(uv));
        }
        for ([a, b, c], mat) in &self.tris {
            for x in [*b, *a, *mat, *c] {
                g.extend(x.to_le_bytes());
            }
        }
        g.extend(floats(&[0.0, 0.0, 0.0, 0.56]));
        g.extend(words(&[1, 1]));
        for p in self.pos.iter().chain(&self.nrm) {
            g.extend(floats(p));
        }
        let mut mats = chunk(1, &words(&[2, u32::MAX, u32::MAX]));
        mats.extend(material(RUBBER, 0.08, 0.0));
        mats.extend(material(self.metal, 0.35, 0.10));
        // the triangles again, by material
        let mut split = vec![];
        for mat in [RUBBER_MAT, METAL_MAT] {
            let list: Vec<u32> = self.tris.iter().filter(|t| t.1 == mat).flat_map(|t| t.0).map(u32::from).collect();
            split.extend(words(&[list.len() as u32, mat as u32]));
            split.extend(words(&list));
        }
        let mut bin = words(&[0, 2, self.tris.len() as u32 * 3]);
        bin.extend(split);
        let mut ext = chunk(0x50E, &bin);
        ext.extend(chunk(0x0253_F2FD, &[0; 4]));
        let mut geo = chunk(1, &g);
        geo.extend(chunk(8, &mats));
        geo.extend(chunk(3, &ext));
        let mut list = chunk(1, &words(&[1]));
        list.extend(chunk(0xF, &geo));

        let mut f = words(&[1]);
        f.extend(floats(&[1., 0., 0., 0., 1., 0., 0., 0., 1., 0., 0., 0.]));
        f.extend(words(&[u32::MAX, 0x0002_0003]));
        let mut frames = chunk(1, &f);
        frames.extend(chunk(3, &chunk(0x0253_F2FE, name.as_bytes())));

        let mut aext = chunk(0x1F, &words(&[0x120, 0]));
        aext.extend(chunk(0x120, &words(&[1])));
        aext.extend(chunk(0x0253_F2F3, &0x53F2_009Au32.to_le_bytes()));
        let mut atomic = chunk(1, &words(&[0, 0, 5, 0]));
        atomic.extend(chunk(3, &aext));

        let mut c = chunk(1, &words(&[1, 0, 0]));
        c.extend(chunk(0xE, &frames));
        c.extend(chunk(0x1A, &list));
        c.extend(chunk(0x14, &atomic));
        c.extend(chunk(3, &[]));
        chunk(0x10, &c)
    }
}

// ------------------------------------------------------------------- texture

const SIZE: usize = 512;

fn noise(x: usize, y: usize) -> f32 {
    let mut h = (x as u32).wrapping_mul(0x9E37_79B1) ^ (y as u32).wrapping_mul(0x85EB_CA77);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^= h >> 13;
    (h & 0xFFFF) as f32 / 65535.0
}

/// Raised letters for the sidewall, 5 by 7.
const FONT: [(char, [u8; 7]); 9] = [
    ('S', [14, 17, 16, 14, 1, 17, 14]),
    ('A', [14, 17, 17, 31, 17, 17, 17]),
    ('N', [17, 25, 21, 19, 17, 17, 17]),
    ('D', [30, 17, 17, 17, 17, 17, 30]),
    ('R', [30, 17, 17, 30, 20, 18, 17]),
    ('E', [31, 16, 16, 30, 16, 16, 31]),
    ('G', [14, 17, 16, 23, 17, 17, 14]),
    ('I', [14, 4, 4, 4, 4, 4, 14]),
    ('P', [30, 17, 17, 30, 16, 16, 16]),
];

fn lettering(x: usize, y: usize) -> bool {
    const WORDS: &str = "SAN ANDREAS  GRIP";
    const SCALE: usize = 4;
    let (cx, cy) = (x / SCALE, y / SCALE);
    if cy >= 7 {
        return false;
    }
    let Some(c) = WORDS.chars().nth(cx / 6) else { return false };
    cx % 6 < 5 && FONT.iter().find(|f| f.0 == c).is_some_and(|f| f.1[cy] >> (4 - cx % 6) & 1 == 1)
}

fn paint() -> Vec<[u8; 3]> {
    let mut out = Vec::with_capacity(SIZE * SIZE);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let v = (y as f32 + 0.5) / SIZE as f32;
            let u = (x as f32 + 0.5) / SIZE as f32;
            let n = noise(x, y) - 0.5;
            let rubber = |base: f32| {
                let g = base + n * 9.0;
                [g + 1.0, g + 0.5, g]
            };
            let c = if v < 0.06 {
                rubber(16.0)
            } else if v < 0.20 {
                // tread: fine slanting cuts
                let cut = (u * 6.0 + v * 22.0).fract() < 0.16;
                rubber(if cut { 18.0 } else { 46.0 })
            } else if v < 0.44 {
                // sidewall: ribs near the tread and the rim, letters between
                let t = (v - 0.20) / 0.24;
                let mut g = 34.0 + 8.0 * (t * std::f32::consts::PI).sin();
                if t < 0.2 && (u * 64.0).fract() < 0.4 {
                    g -= 9.0;
                }
                if (0.82..0.85).contains(&t) || (0.22..0.24).contains(&t) {
                    g += 14.0;
                }
                let top = (0.44 * SIZE as f32) as usize - 78;
                // (the texture runs from the tread in to the rim)
                if y >= top && (SIZE - 1 - x).checked_sub(40).is_some_and(|x| lettering(x, y - top)) {
                    g += 42.0;
                }
                rubber(g)
            } else if v < 0.5 {
                rubber(54.0)
            } else if v < 0.9 {
                // metal, dark to bright across
                let g = 18.0 + 212.0 * u.powf(0.9) + n * 6.0;
                [g, g + 1.0, g + 4.0]
            } else {
                let g = 20.0 + 120.0 * u + n * 10.0;
                [g, g, g + 2.0]
            };
            out.push(c.map(|x| x.clamp(0.0, 255.0) as u8));
        }
    }
    out
}

fn half(px: &[[u8; 3]], s: usize) -> Vec<[u8; 3]> {
    let n = s / 2;
    (0..n * n)
        .map(|i| {
            let (x, y) = (i % n * 2, i / n * 2);
            std::array::from_fn(|c| ([0, 1, s, s + 1].iter().map(|o| px[y * s + x + o][c] as u32).sum::<u32>() / 4) as u8)
        })
        .collect()
}

/// DXT1.
fn squash(px: &[[u8; 3]], s: usize) -> Vec<u8> {
    let mut out = vec![];
    let five = |c: [u8; 3]| (c[0] as u16 >> 3) << 11 | (c[1] as u16 >> 2) << 5 | c[2] as u16 >> 3;
    for by in 0..s.div_ceil(4) {
        for bx in 0..s.div_ceil(4) {
            let block: [[u8; 3]; 16] = std::array::from_fn(|i| px[(by * 4 + i / 4).min(s - 1) * s + (bx * 4 + i % 4).min(s - 1)]);
            let light = |c: &[u8; 3]| c.iter().map(|x| *x as u32).sum::<u32>();
            let hi = *block.iter().max_by_key(|c| light(c)).unwrap();
            let lo = *block.iter().min_by_key(|c| light(c)).unwrap();
            let (a, b) = (five(hi).max(five(lo)), five(hi).min(five(lo)));
            out.extend(a.to_le_bytes());
            out.extend(b.to_le_bytes());
            let mut bits = 0u32;
            if a > b {
                let (l0, l1) = (light(&lo) as f32, light(&hi) as f32);
                for (i, c) in block.iter().enumerate() {
                    let t = (light(c) as f32 - l0) / (l1 - l0).max(1.0);
                    // 0: hi, 1: lo, 2: two thirds hi, 3: one third
                    let k = if t > 0.83 { 0 } else if t > 0.5 { 2 } else if t > 0.17 { 3 } else { 1 };
                    bits |= k << (i * 2);
                }
            }
            out.extend(bits.to_le_bytes());
        }
    }
    out
}

pub fn txd() -> Vec<u8> {
    let mut levels = vec![];
    let (mut px, mut s) = (paint(), SIZE);
    while s >= 4 {
        levels.push(squash(&px, s));
        px = half(&px, s);
        s /= 2;
    }
    let mut t = words(&[9, 0x1106]);
    for n in [TEXTURE, ""] {
        let mut b = n.as_bytes().to_vec();
        b.resize(32, 0);
        t.extend(b);
    }
    t.extend(words(&[0x8200]));
    t.extend(b"DXT1");
    t.extend((SIZE as u16).to_le_bytes());
    t.extend((SIZE as u16).to_le_bytes());
    t.extend([16, levels.len() as u8, 4, 8]);
    for l in levels {
        t.extend((l.len() as u32).to_le_bytes());
        t.extend(l);
    }
    let mut native = chunk(1, &t);
    native.extend(chunk(3, &[]));
    let mut d = chunk(1, &[1, 0, 2, 0]);
    d.extend(chunk(0x15, &native));
    d.extend(chunk(3, &[]));
    chunk(0x16, &d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{parse_txd, Clump};

    #[test]
    fn wheels_are_well_made() {
        assert!(parse_txd(&txd()).contains_key(TEXTURE));
        for id in ids() {
            let (d, (_, frac)) = pick(id).unwrap();
            let m = build(d, frac);
            assert!(m.pos.len() < 20_000 && m.tris.len() < 9_000 && m.tris.len() > 1_500, "{} {}", name(id), m.tris.len());
            for p in &m.pos {
                assert!(p.iter().all(|c| c.is_finite()) && (p[1] * p[1] + p[2] * p[2]).sqrt() < 0.503 && p[0].abs() < 0.26, "{} {p:?}", name(id));
            }
            assert!(m.nrm.iter().all(|n| (dot(*n, *n) - 1.0).abs() < 0.01));
            assert!(Clump::parse(&dff(id).unwrap()).is_some());
            assert!(dff_named(&name(id)).is_some() && label(id).is_some());
        }
        assert!(is_offroad(FIRST_ID) && !is_offroad(FIRST_ID + COUNT - 1) && !is_ours(FIRST_ID + COUNT));
        assert!(!is_bike(6623) && is_bike(6624) && label(6624).unwrap().starts_with("Motocross"));
        assert_eq!(FIRST_ID + COUNT - 1, 6635); // as in protocol::OWN_WHEELS
    }

    #[test]
    fn the_games_list_is_kept() {
        let l = ide("objs\r\n1025, wheel_or1, vehicle, 100, 1\r\nend\r\nobjs\r\nend\r\n");
        assert_eq!(l.matches("wheel_").count(), 1 + COUNT as usize);
        assert!(l.contains("1025"));
    }
}
