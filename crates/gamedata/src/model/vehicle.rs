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
    /// mesh index, and where it goes
    placed: Vec<(usize, Mat)>,
    /// paint: primary, secondary, and the rare third and fourth
    pub colours: [[u8; 3]; 4],
    centre: [f32; 3],
    radius: f32,
}

/// Loads vehicles from a game folder.
pub struct Showroom {
    models: Img,
    shared: Arc<HashMap<String, Arc<Texture>>>,
}

impl Showroom {
    pub fn open(game: &crate::GameInstall) -> io::Result<Showroom> {
        let shared = std::fs::read(game.root.join("models/generic/vehicle.txd")).map(|d| parse_txd(&d)).unwrap_or_default();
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

    pub fn from_files(&self, dff: &[u8], txd: &[u8], v: &crate::VehicleModel) -> Option<Vehicle> {
        let clump = Clump::parse(dff)?;
        let placed = place(&clump, v.rear_wheel_ratio);
        let textures = parse_txd(txd);
        let glassy = textures.iter().chain(self.shared.iter()).filter(|(_, t)| t.rgba.chunks_exact(4).any(|p| p[3] < 250)).map(|(n, _)| n.clone()).collect();
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        for (m, at) in &placed {
            for p in &clump.meshes[*m].pos {
                let p = at.point(*p);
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
        Some(Vehicle { clump, textures, shared: self.shared.clone(), glassy, placed, colours: [[200; 3]; 4], centre, radius: radius.clamp(0.1, 500.0) })
    }
}

/// Which meshes show on an undamaged vehicle, and where.
fn place(clump: &Clump, rear_ratio: f32) -> Vec<(usize, Mat)> {
    let globals = clump.pose(None, 0.0);
    let name = |f: usize| clump.frames[f].name.as_str();
    let lineage = |f: usize| std::iter::successors(Some(f), |f| clump.frames[*f].parent);
    // optional bits (roof racks, spoilers): the game picks at random, we show one
    let extra = clump.meshes.iter().map(|m| name(m.frame)).filter(|n| n.starts_with("extra")).min().map(str::to_string);
    let has = |n: &str| clump.meshes.iter().any(|m| name(m.frame) == n);
    let still_rotor = has("static_rotor");

    let mut out = vec![];
    let mut wheels = vec![];
    for (i, m) in clump.meshes.iter().enumerate() {
        let n = name(m.frame);
        let hidden = n.ends_with("_dam") || n.ends_with("_vlo") || n.contains("_lo_") || (n.starts_with("extra") && Some(n) != extra.as_deref()) || (n.starts_with("moving_rotor") && still_rotor);
        if hidden {
            continue;
        }
        match lineage(m.frame).find(|f| name(*f) == "wheel") {
            Some(w) => wheels.push((i, m.frame, clump.frames[w].parent)),
            None => out.push((i, globals[m.frame])),
        }
    }
    for (mesh, frame, hub) in wheels {
        // where this mesh sits relative to the hub it was modelled on
        let mut rel = Mat::ID;
        for f in lineage(frame).take_while(|f| Some(*f) != hub) {
            rel = clump.frames[f].local.mul(&rel);
        }
        let mut any = false;
        for (f, g) in globals.iter().enumerate() {
            let Some(spot) = name(f).strip_prefix("wheel_").and_then(|s| s.strip_suffix("_dummy")) else { continue };
            let s = if spot.ends_with('f') { 1.0 } else { rear_ratio };
            // the left wheels are the right one turned round
            let side = if spot.starts_with('l') { -s } else { s };
            out.push((mesh, g.mul(&Mat([[side, 0., 0.], [0., side, 0.], [0., 0., s], [0.; 3]])).mul(&rel)));
            any = true;
        }
        if !any {
            out.push((mesh, globals[frame]));
        }
    }
    out
}

impl Picture for Vehicle {
    fn render(&self, w: usize, h: usize, view: View, _time: f32) -> Vec<u8> {
        let dist = self.radius * 3.2;
        let zoom = view.zoom.max(0.1);
        let scale = 0.47 * (w as f32).min(h as f32 * 1.7) / self.radius * dist * zoom;
        let cam = Camera::new(w, h, view, self.centre, dist, scale);
        let mut tris = vec![];
        for (m, at) in &self.placed {
            let mesh = &self.clump.meshes[*m];
            let verts: Vec<V> = (0..mesh.pos.len()).map(|i| cam.vertex(at.point(mesh.pos[i]), at.dir(mesh.normal[i]), mesh.uv[i])).collect();
            for (tri, m) in &mesh.tris {
                let Some(mat) = mesh.materials.get(*m as usize) else { continue };
                let [r, g, b, a] = mat.colour;
                let paint = PAINT.iter().position(|p| *p == [r, g, b]);
                let [r, g, b] = match paint {
                    Some(i) => self.colours[i],
                    None if LIGHTS.contains(&[r, g, b]) => [255; 3],
                    None => [r, g, b],
                };
                let key = mat.texture.as_deref().unwrap_or("");
                let tex = self.textures.get(key).or_else(|| self.shared.get(key));
                let blend = a < 250 || (tex.is_some() && self.glassy.contains(key));
                let gloss = if paint.is_some() { 0.35 } else if a < 250 { 0.5 } else { 0.1 };
                tris.push(Tri { v: tri.map(|i| verts[i as usize]), tex: tex.map(|t| &**t), tint: [r, g, b, a], gloss, blend });
            }
        }
        raster(w, h, tris)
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
