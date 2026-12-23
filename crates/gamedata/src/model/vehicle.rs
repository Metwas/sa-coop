//! Vehicles: paint, one wheel mesh drawn at every axle, glass.

use super::*;

/// RenderWare Section id of a vehicle's collision data, inside its model.
const COLLISION_PLG: u32 = 0x0253_F2FA;

/// Placeholder material colours the game swaps for the car's paint.
const PAINT: [[u8; 3]; 4] = [[60, 255, 0], [255, 0, 175], [0, 255, 255], [255, 0, 255]];
/// ... and for its lights.
const LIGHTS: [[u8; 3]; 4] = [[255, 175, 0], [0, 255, 200], [185, 255, 0], [255, 60, 0]];

pub struct Vehicle {
    clump: Clump,
    textures: HashMap<String, Arc<Texture>>,
    shared: Arc<HashMap<String, Arc<Texture>>>,
    /// textures with see-through parts
    glassy: std::collections::HashSet<String>,
    /// tuning parts fitted
    parts: Vec<Part>,
    placed: Vec<Placed>,
    /// wheel diameter at the front, and the rear compared to it
    wheels: (f32, f32),
    /// texture that replaces the bodywork's
    pub paintjob: Option<Arc<Texture>>,
    pub wheel_colour: Option<[u8; 3]>,
    /// per cent bigger, per cent wider, cm further out; `fit` takes it up
    pub wheel_fit: [i8; 3],
    /// paint: primary, secondary, and the rare third and fourth
    pub colours: [[u8; 3]; 4],
    centre: [f32; 3],
    radius: f32,
}

struct Part {
    name: String,
    clump: Clump,
}

/// A mesh, and where it goes.
struct Placed {
    /// the car itself, or one of its parts
    part: Option<usize>,
    mesh: usize,
    at: Mat,
    wheel: bool,
}

/// The place in a vehicle's model a tuning part goes, and whether it takes the
/// place of what's there. None: nothing to see, or a wheel.
fn attachment(part: &str) -> Option<(&'static str, bool)> {
    const PLACES: [(&str, &str, bool); 17] = [
        ("bnt_", "ug_bonnet", false),
        ("bntl_", "ug_bonnet_left", false),
        ("bntr_", "ug_bonnet_right", false),
        ("spl_", "ug_spoiler", false),
        ("wg_l_", "ug_wing_left", false),
        ("wg_r_", "ug_wing_right", false),
        ("fbb_", "ug_frontbullbar", false),
        ("bbb_", "ug_backbullbar", false),
        ("lgt_", "ug_lights", false),
        ("rf_", "ug_roof", false),
        ("nto_", "ug_nitro", false),
        ("exh_", "exhaust_ok", true),
        ("fbmp_", "bump_front_dummy", true),
        ("rbmp_", "bump_rear_dummy", true),
        ("misc_a_", "misc_a", true),
        ("misc_b_", "misc_b", true),
        ("misc_c_", "misc_c", true),
    ];
    PLACES.iter().find(|p| part.starts_with(p.0)).map(|p| (p.1, p.2))
}

impl Vehicle {
    /// Whether this model has the place a tuning part goes.
    pub fn takes(&self, part: &str) -> bool {
        attachment(part).is_none_or(|(at, _)| self.clump.frames.iter().any(|f| f.name == at))
    }

    /// The vehicle's parts and everything fitted to it, undamaged.
    fn place(&mut self) {
        self.placed = place(&self.clump, &self.parts, self.wheels, self.wheel_fit);
    }
}

/// Loads vehicles from a game folder.
pub struct Showroom {
    models: Img,
    shared: Arc<HashMap<String, Arc<Texture>>>,
}

impl Showroom {
    pub fn open(game: &crate::GameInstall) -> io::Result<Showroom> {
        let mut shared = HashMap::new();
        for f in ["wheels.txd", "vehicle.txd"] {
            shared.extend(std::fs::read(game.root.join("models/generic").join(f)).map(|d| parse_txd(&d)).unwrap_or_default());
        }
        shared.extend(parse_txd(&crate::wheels::txd()));
        Ok(Showroom { models: Img::open(&game.root.join("models/gta3.img"))?, shared: Arc::new(shared) })
    }

    /// The game's own version of a vehicle.
    pub fn stock(&mut self, v: &crate::VehicleModel) -> Option<Vehicle> {
        let (dff, txd) = self.files(v)?;
        self.from_files(&dff, &txd, v)
    }

    pub fn files(&mut self, v: &crate::VehicleModel) -> Option<(Vec<u8>, Vec<u8>)> {
        Some((self.models.read(&format!("{}.dff", v.name))?, self.models.read(&format!("{}.txd", v.txd)).unwrap_or_default()))
    }

    /// How many paint jobs the game has for a vehicle.
    pub fn paintjobs(&self, v: &crate::VehicleModel) -> u8 {
        (0..9).take_while(|n| self.models.has(&format!("{}{}.txd", v.name, n + 1))).count() as u8
    }

    pub fn paintjob(&mut self, v: &crate::VehicleModel, n: u8) -> Option<Arc<Texture>> {
        paintjob(&self.models.read(&format!("{}{}.txd", v.name, n as u32 + 1))?)
    }

    /// Fit exactly these tuning parts (by model name).
    pub fn fit(&mut self, car: &mut Vehicle, parts: &[&str]) {
        car.parts.retain(|p| parts.contains(&p.name.as_str()));
        for name in parts {
            if !car.parts.iter().any(|p| p.name == *name) {
                if let Some(clump) = crate::wheels::dff_named(name).or_else(|| self.models.read(&format!("{name}.dff"))).and_then(|d| Clump::parse(&d)) {
                    car.parts.push(Part { name: name.to_string(), clump });
                }
            }
        }
        car.place();
    }

    pub fn from_files(&self, dff: &[u8], txd: &[u8], v: &crate::VehicleModel) -> Option<Vehicle> {
        let clump = Clump::parse(dff)?;
        let wheels = (v.wheel_size, v.rear_wheel_ratio);
        let placed = place(&clump, &[], wheels, [0; 3]);
        let textures = parse_txd(txd);
        let glassy = textures.iter().chain(self.shared.iter()).filter(|(_, t)| t.rgba.chunks_exact(4).any(|p| p[3] < 250)).map(|(n, _)| n.clone()).collect();
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        for m in &placed {
            for p in &clump.meshes[m.mesh].pos {
                let p = m.at.point(*p);
                for i in 0..3 {
                    lo[i] = lo[i].min(p[i]);
                    hi[i] = hi[i].max(p[i]);
                }
            }
        }
        if lo[0] > hi[0] {
            return None;
        }
        let radius = (0..3).map(|i| (hi[i] - lo[i]).powi(2)).sum::<f32>().sqrt() / 2.0;
        let centre = std::array::from_fn(|i| (lo[i] + hi[i]) / 2.0);
        Some(Vehicle { clump, textures, shared: self.shared.clone(), glassy, parts: vec![], placed, wheels, paintjob: None, wheel_colour: None, wheel_fit: [0; 3], colours: [[200; 3]; 4], centre, radius: radius.clamp(0.1, 500.0) })
    }
}

/// The texture in a paint job's file.
pub fn paintjob(txd: &[u8]) -> Option<Arc<Texture>> {
    parse_txd(txd).into_values().next()
}

/// Which meshes show on an undamaged vehicle, and where.
fn place(clump: &Clump, parts: &[Part], (wheel_size, rear_ratio): (f32, f32), fit: [i8; 3]) -> Vec<Placed> {
    let globals = clump.pose(None, 0.0);
    let name = |f: usize| clump.frames[f].name.as_str();
    let lineage = |f: usize| std::iter::successors(Some(f), |f| clump.frames[*f].parent);
    // optional bits (roof racks, spoilers): the game picks at random, we show one
    let extra = clump.meshes.iter().map(|m| name(m.frame)).filter(|n| n.starts_with("extra")).min().map(str::to_string);
    let has = |n: &str| clump.meshes.iter().any(|m| name(m.frame) == n);
    let replaced: Vec<&str> = parts.iter().filter_map(|p| attachment(&p.name)).filter(|a| a.1).map(|a| a.0).collect();
    let new_wheel = parts.iter().position(|p| p.name.starts_with("wheel_"));
    let still_rotor = has("static_rotor");

    let mut out = vec![];
    let mut wheels = vec![];
    let mut bike_wheels: Vec<usize> = vec![];
    for (i, m) in clump.meshes.iter().enumerate() {
        let n = name(m.frame);
        let hidden = n.ends_with("_dam") || n.ends_with("_vlo") || n.contains("_lo_") || (n.starts_with("extra") && Some(n) != extra.as_deref()) || (n.starts_with("moving_rotor") && still_rotor);
        if hidden || lineage(m.frame).any(|f| replaced.contains(&name(f))) {
            continue;
        }
        // a motorbike's two wheels are separate
        if let Some(w) = lineage(m.frame).find(|f| matches!(name(*f), "wheel_front" | "wheel_rear")) {
            let (big, wide) = (1.0 + fit[0] as f32 / 100.0, 1.0 + fit[1] as f32 / 100.0);
            let rear = name(w) == "wheel_rear";
            let size = if rear { wheel_size * rear_ratio } else { wheel_size };
            let mut hub = globals[w];
            hub.0[3][2] -= (big - 1.0) * size * 0.5;
            let scale = |s: f32, x: f32| Mat([[x * wide, 0., 0.], [0., s * big, 0.], [0., 0., s * big], [0.; 3]]);
            match new_wheel {
                // (once each, however many pieces the old one's in)
                Some(i) if !bike_wheels.contains(&w) => {
                    bike_wheels.push(w);
                    let at = hub.mul(&scale(size, if rear { size * crate::wheels::REAR_WIDER } else { size }));
                    out.extend((0..parts[i].clump.meshes.len()).map(|mesh| Placed { part: Some(i), mesh, at, wheel: true }));
                }
                Some(_) => {}
                None => {
                    let mut rel = Mat::ID;
                    for f in lineage(m.frame).take_while(|f| *f != w) {
                        rel = clump.frames[f].local.mul(&rel);
                    }
                    out.push(Placed { part: None, mesh: i, at: hub.mul(&scale(1.0, 1.0)).mul(&rel), wheel: true });
                }
            }
            continue;
        }
        match lineage(m.frame).find(|f| name(*f) == "wheel") {
            Some(w) => {
                // where this mesh sits relative to the hub it was modelled on
                let hub = clump.frames[w].parent;
                let mut rel = Mat::ID;
                for f in lineage(m.frame).take_while(|f| Some(*f) != hub) {
                    rel = clump.frames[f].local.mul(&rel);
                }
                wheels.push((None, i, rel));
            }
            None => out.push(Placed { part: None, mesh: i, at: globals[m.frame], wheel: false }),
        }
    }
    let undamaged = |p: &Part| (0..p.clump.meshes.len()).filter(|m| !p.clump.frames[p.clump.meshes[*m].frame].name.ends_with("_dam")).collect::<Vec<_>>();
    for (i, p) in parts.iter().enumerate() {
        let Some((at, _)) = attachment(&p.name) else { continue };
        let Some(f) = (0..clump.frames.len()).find(|f| name(*f) == at) else { continue };
        // the game ignores where the part sits in its own file
        out.extend(undamaged(p).into_iter().map(|mesh| Placed { part: Some(i), mesh, at: globals[f], wheel: false }));
    }
    // mod shop wheels are a metre across, to be scaled to the car
    if let (Some(i), true) = (new_wheel, clump.frames.iter().any(|f| f.name == "wheel_rf_dummy")) {
        let s = wheel_size;
        let size = Mat([[s, 0., 0.], [0., s, 0.], [0., 0., s], [0.; 3]]);
        wheels = undamaged(&parts[i]).into_iter().map(|m| (Some(i), m, size)).collect();
    }
    for (part, mesh, rel) in wheels {
        let mut any = false;
        for (f, g) in globals.iter().enumerate() {
            let Some(spot) = name(f).strip_prefix("wheel_").and_then(|s| s.strip_suffix("_dummy")) else { continue };
            let s = if spot.ends_with('f') { 1.0 } else { rear_ratio };
            // the left wheels are the right one turned round
            let side = if spot.starts_with('l') { -s } else { s };
            let (big, wide) = (1.0 + fit[0] as f32 / 100.0, 1.0 + fit[1] as f32 / 100.0);
            let mut hub = *g;
            hub.0[3][0] += (fit[2] as f32 / 100.0 + (wide - 1.0) * 0.06) * side.signum();
            // a bigger wheel lifts the car: here the wheel goes down instead
            hub.0[3][2] -= (big - 1.0) * wheel_size * 0.5;
            out.push(Placed { part, mesh, at: hub.mul(&Mat([[side * wide, 0., 0.], [0., side * big, 0.], [0., 0., s * big], [0.; 3]])).mul(&rel), wheel: true });
            any = true;
        }
        if !any && part.is_none() {
            out.push(Placed { part, mesh, at: globals[clump.meshes[mesh].frame], wheel: true });
        }
    }
    out
}

impl Picture for Vehicle {
    fn scene(&self) -> Scene {
        let mut out = Builder::default();
        for (n, Placed { part, mesh, wheel, .. }) in self.placed.iter().enumerate() {
            let mesh = &part.map_or(&self.clump, |p| &self.parts[p].clump).meshes[*mesh];
            for (tri, m) in &mesh.tris {
                let Some(mat) = mesh.materials.get(*m as usize) else { continue };
                let [r, g, blue, a] = mat.colour;
                let paint = PAINT.iter().position(|p| *p == [r, g, blue]);
                let wheel_colour = self.wheel_colour.filter(|_| *wheel && [r, g, blue] != crate::wheels::RUBBER);
                let [r, g, blue] = match paint {
                    _ if wheel_colour.is_some() => wheel_colour.unwrap_or_default(),
                    Some(i) => self.colours[i],
                    None if LIGHTS.contains(&[r, g, blue]) => [255; 3],
                    None => [r, g, blue],
                };
                let key = mat.texture.as_deref().unwrap_or("");
                let tex = self.paintjob.as_ref().filter(|_| key.starts_with("remap"));
                let tex = tex.or_else(|| self.textures.get(key).or_else(|| self.shared.get(key)));
                let blend = a < 250 || (tex.is_some() && self.glassy.contains(key));
                let gloss = if paint.is_some() { 0.35 } else if a < 250 { 0.5 } else { 0.1 };
                let vertex = |i: u16| {
                    let i = i as usize;
                    Vertex { pos: mesh.pos[i], normal: mesh.normal[i], uv: mesh.uv[i], bones: [n as u16; 4], weights: [1.0, 0.0, 0.0, 0.0], tint: [r, g, blue, a], gloss }
                };
                out.add(tri.map(vertex), tex, blend);
            }
        }
        out.finish()
    }

    fn pose(&self, _time: f32) -> Vec<Mat> {
        self.placed.iter().map(|p| p.at).collect()
    }

    fn camera(&self, w: usize, h: usize, view: View) -> Camera {
        let dist = self.radius * 3.2;
        let scale = 0.47 * (w as f32).min(h as f32 * 1.7) / self.radius * dist * view.zoom.max(0.1);
        Camera::new(w, h, view, self.centre, dist, scale)
    }
}

/// Why a model can't stand in for a vehicle of this kind ("car", "bike", ...).
/// The game doesn't check: it crashes when one of these is missing.
pub fn check(dff: &[u8], kind: &str) -> Result<(), String> {
    let clump = Clump::parse(dff).ok_or("the model file can't be read (it may be locked, or not for San Andreas)")?;
    let d = child(dff, CLUMP).ok_or("not a model file")?;
    if !chunks(d).iter().any(|c| c.ty == EXTENSION && child(c.data, COLLISION_PLG).is_some()) {
        return Err("the model has no collision data, which would crash the game".into());
    }
    let need: &[&str] = match kind.to_ascii_lowercase().as_str() {
        "car" | "mtruck" | "quad" => &["chassis_dummy", "wheel_lf_dummy", "wheel_rf_dummy", "wheel_lb_dummy", "wheel_rb_dummy"],
        "bike" => &["chassis", "handlebars", "forks_front", "wheel_front", "wheel_rear"],
        "bmx" => &["chassis", "handlebars", "wheel_front", "wheel_rear"],
        _ => &[],
    };
    match need.iter().find(|n| !clump.frames.iter().any(|f| f.name == **n)) {
        Some(n) => Err(format!("it isn't made for a {kind} (no part named {n})")),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::GameInstall;

    /// Every stock vehicle draws, and passes the checks mods must pass.
    #[test]
    fn every_vehicle_draws() {
        let Some(root) = GameInstall::guess() else { return };
        let game = GameInstall::new(root);
        let Ok(mut room) = Showroom::open(&game) else { return };
        let dump = std::env::var("SA_DUMP").ok();
        let cols = game.car_colours().unwrap();
        let list = game.vehicles().unwrap();
        assert_eq!(list.len(), 212);
        for v in &list {
            let (dff, _) = room.files(v).unwrap_or_else(|| panic!("{}: no files", v.name));
            check(&dff, &v.kind).unwrap_or_else(|e| panic!("{} ({}): {e}", v.name, v.kind));
            let mut car = room.stock(v).unwrap();
            car.colours = cols.rgb(cols.stock(&v.name).first().copied().unwrap_or([1, 1, 1, 1]));
            let px = car.render(240, 180, View { yaw: 0.6, pitch: 0.2, zoom: 1.0 }, 0.0);
            let drawn = px.chunks(4).filter(|p| p[3] > 0).count() as f32 / (240.0 * 180.0);
            assert!(drawn > 0.02, "{}: {drawn}", v.name);
            if let Some(d) = &dump {
                std::fs::write(format!("{d}/veh-{}-{}.rgba", v.id, v.name), &px).unwrap();
            }
        }
        let titles = game.vehicle_titles(&list);
        assert_eq!(titles.get(&411).map(String::as_str), Some("Infernus"));
    }

    /// Every part the game offers for a car finds its place on that car.
    #[test]
    fn every_part_fits() {
        let Some(root) = GameInstall::guess() else { return };
        let game = GameInstall::new(root);
        let Ok(mut room) = Showroom::open(&game) else { return };
        let (tuning, cols) = (game.tuning().unwrap(), game.car_colours().unwrap());
        let dump = std::env::var("SA_DUMP").ok();
        let mut misfits = vec![];
        for v in game.vehicles().unwrap().iter().filter(|v| v.kind == "car" && tuning.per_car.contains_key(&v.name)) {
            let mut car = room.stock(v).unwrap();
            let mut parts = vec![];
            for p in tuning.parts_for(&v.name) {
                if !car.takes(&p.name) {
                    misfits.push(format!("{} {}", v.name, p.name));
                    continue;
                }
                let before = car.placed.len();
                room.fit(&mut car, &[&p.name]);
                assert!(car.placed.len() > 10 && before > 10, "{} {}", v.name, p.name);
                tuning.install(&mut parts, p.id);
            }
            let all: Vec<u16> = parts.iter().flat_map(|p| std::iter::once(*p).chain(tuning.linked(*p))).collect();
            let names: Vec<&str> = all.iter().map(|p| tuning.part(*p).unwrap().name.as_str()).collect();
            room.fit(&mut car, &names);
            let textured = car.parts.iter().flat_map(|p| &p.clump.meshes).flat_map(|m| &m.materials).filter_map(|m| m.texture.as_deref());
            let lost: Vec<_> = textured.filter(|t| !car.textures.contains_key(*t) && !car.shared.contains_key(*t)).collect();
            if !lost.is_empty() {
                println!("{}: no texture {lost:?}", v.name);
            }
            car.colours = cols.rgb([3, 1, 1, 1]);
            if room.paintjobs(v) > 0 {
                car.paintjob = room.paintjob(v, 0);
                assert!(car.paintjob.is_some());
                car.colours = cols.rgb([1; 4]);
            }
            if let Some(d) = &dump {
                for (n, yaw) in [("a", 0.6), ("b", 0.6 + std::f32::consts::PI)] {
                    let px = car.render(240, 180, View { yaw, pitch: 0.2, zoom: 1.2 }, 0.0);
                    std::fs::write(format!("{d}/tune-{}-{n}.rgba", v.name), &px).unwrap();
                }
            }
        }
        println!("misfits: {misfits:?}");
        let elegy = game.vehicles().unwrap().into_iter().find(|v| v.name == "elegy").unwrap();
        assert_eq!(room.paintjobs(&elegy), 3);
    }

    #[test]
    fn the_wrong_sort_of_model_is_refused() {
        assert!(check(b"nonsense", "car").is_err());
        let Some(root) = GameInstall::guess() else { return };
        let game = GameInstall::new(root);
        let (Ok(mut room), Ok(list)) = (Showroom::open(&game), game.vehicles()) else { return };
        let bike = list.iter().find(|v| v.name == "nrg500").unwrap();
        let (dff, _) = room.files(bike).unwrap();
        assert!(check(&dff, "bike").is_ok());
        assert!(check(&dff, "car").is_err());
    }
}
