//! Mod shops, garage doors, and what's done with a car from the mod menu.

use super::*;
use crate::{garages, story};
use protocol::ShopView;

/// Where the game puts the car in each mod shop: interiors 1 to 3.
const SHOPS: [Vec3; 3] = [Vec3 { x: 617.5, y: -2.0, z: 1000.0 }, Vec3 { x: 616.8, y: -74.8, z: 997.0 }, Vec3 { x: 615.3, y: -124.2, z: 997.0 }];
/// Someone on foot this near the door sees what's going on inside.
const WATCH_RANGE: f32 = 60.0;
const STALE: Duration = Duration::from_secs(4);
const VK_Y: i32 = 0x59;

/// We're watching someone at the mod shop.
struct Watching {
    by: PlayerId,
    vehicle: VehicleId,
    /// riding in it; or else where we were
    back_to: Option<(Vec3, f32, u8)>,
    door: Vec3,
    cam: (Vec3, Vec3),
    /// it's over, and we're waiting for the car to be outside
    over: Option<Instant>,
}

pub(super) struct Shop {
    /// where we last were outside
    outside: Vec3,
    inside: bool,
    sent: Instant,
    looked: Instant,
    views: HashMap<PlayerId, (ShopView, Instant)>,
    /// who's just come out: what still arrives of theirs is old
    closed: HashMap<PlayerId, Instant>,
    /// whose we've stopped watching, until they're out
    enough: Option<PlayerId>,
    watching: Option<Watching>,
    doors_sent: Instant,
    doors: HashMap<(PlayerId, u8), (bool, Instant)>,
    following: [bool; protocol::GARAGES],
    // ---- the mod menu's cars
    pub(super) setup: Spawning,
    last: Option<VehicleId>,
    get_in: Option<(VehicleId, Instant)>,
    /// being got into without the door animation
    pub(super) warp: Option<VehicleId>,
    /// to be taken away: when we last asked, and how often
    discard: Vec<(VehicleId, Instant, u8)>,
}

/// `<game>/sa-coop/spawning.json`
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Default)]
#[serde(default)]
pub(super) struct Spawning {
    /// sit in it at once, instead of having it in front of us
    pub inside: bool,
    /// take the one before it away
    pub replace: bool,
}

impl Spawning {
    fn path() -> Option<std::path::PathBuf> {
        crate::log::dir().map(|d| d.join("spawning.json"))
    }
    pub(super) fn load() -> Spawning {
        Self::path().and_then(|p| std::fs::read(p).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }
    pub(super) fn save(&self) {
        if let (Some(p), Ok(json)) = (Self::path(), serde_json::to_vec_pretty(self)) {
            let _ = std::fs::write(p, json);
        }
    }
}

impl Shop {
    pub(super) fn new() -> Shop {
        let past = Instant::now() - Duration::from_secs(60);
        Shop {
            outside: Vec3::ZERO,
            inside: false,
            sent: past,
            looked: past,
            views: HashMap::new(),
            closed: HashMap::new(),
            enough: None,
            watching: None,
            doors_sent: past,
            doors: HashMap::new(),
            following: [false; protocol::GARAGES],
            setup: Spawning::load(),
            last: None,
            get_in: None,
            warp: None,
            discard: vec![],
        }
    }
}

/// In the interior of one of the shops.
fn in_shop(me: usize) -> bool {
    let pos = unsafe { game::position(me) };
    SHOPS.iter().any(|s| pos.distance(*s) < 60.0)
}

impl Sync {
    // ------------------------------------------------------------ messages

    pub(super) fn on_mod_shop(&mut self, id: PlayerId, view: Option<ShopView>) {
        match view {
            Some(_) if self.shop.closed.get(&id).is_some_and(|t| t.elapsed() < Duration::from_secs(1)) => {}
            Some(v) => {
                self.shop.views.insert(id, (v, Instant::now()));
            }
            None => {
                self.shop.views.remove(&id);
                self.shop.closed.insert(id, Instant::now());
            }
        }
    }

    pub(super) fn on_garages(&mut self, id: PlayerId, doors: Vec<(u8, bool)>) {
        for (g, open) in doors {
            self.shop.doors.insert((id, g), (open, Instant::now()));
        }
    }

    pub(super) fn on_spawned(&mut self, id: VehicleId) {
        if let Some(old) = self.shop.last.replace(id).filter(|_| self.shop.setup.replace) {
            self.shop.discard.push((old, Instant::now() - Duration::from_secs(60), 0));
        }
        if self.shop.setup.inside {
            self.shop.get_in = Some((id, Instant::now()));
        }
    }

    /// The server's forgotten who we were, and its cars have other numbers.
    pub(super) fn forget_shop(&mut self) {
        self.shop.views.clear();
        self.shop.doors.clear();
        self.shop.last = None;
        self.shop.get_in = None;
        self.shop.warp = None;
        self.shop.discard.clear();
    }

    // --------------------------------------------------------------- frame

    pub(super) fn update_shop(&mut self, me: usize, pchar: Handle, car: Option<Handle>) {
        let online = self.net.connected.load(Ordering::Relaxed);
        self.show_own_shop(me, car);
        self.watch_shop(me, pchar, online);
        self.share_doors(me, online);
        self.update_spawned(me, pchar, car);
    }

    /// Is it us at the mod shop? Then the others get to see it, and any change to the car.
    fn show_own_shop(&mut self, me: usize, car: Option<Handle>) {
        let pos = unsafe { game::position(me) };
        let area = story::current_area();
        let driving = self.my_driven_vehicle().filter(|_| self.entering.is_none());
        let inside = self.shop.watching.is_none() && (1..=3).contains(&area) && pos.distance(SHOPS[area as usize - 1]) < 15.0;
        if area == 0 && self.shop.watching.is_none() {
            self.shop.outside = pos;
        }
        if let (Some(id), Some(h)) = (driving, car) {
            if self.shop.looked.elapsed() > Duration::from_millis(300) {
                self.shop.looked = Instant::now();
                self.share_changes(id, h, inside);
            }
            if inside && self.shop.sent.elapsed() > Duration::from_millis(150) {
                if !self.shop.inside {
                    crate::log!("at the mod shop (interior {area})");
                }
                self.shop.inside = true;
                self.shop.sent = Instant::now();
                let at = |op: u16| {
                    let r = Cmd::new(op).out(0).out(1).out(2).run();
                    Vec3::new(r.float(0), r.float(1), r.float(2))
                };
                let view = ShopView {
                    vehicle: id,
                    area,
                    cam: at(op::GET_ACTIVE_CAMERA_COORDINATES),
                    look: at(op::GET_ACTIVE_CAMERA_POINT_AT),
                    door: self.shop.outside,
                    mission: story::story_mission().is_some(),
                };
                self.net.send(ClientMsg::ModShop(Some(view)), false);
            }
        }
        if self.shop.inside && (!inside || driving.is_none()) {
            self.shop.inside = false;
            crate::log!("out of the mod shop");
            self.net.send(ClientMsg::ModShop(None), true);
        }
    }

    /// The game changed our car's paint or parts (a mod shop, a respray, a
    /// mission): everyone's copy gets the same.
    fn share_changes(&mut self, id: VehicleId, h: Handle, in_shop: bool) {
        let Some(v) = self.vehicles.get_mut(&id).filter(|v| v.handle == Some(h)) else { return };
        let Some(ptr) = game::vehicle_ptr(h) else { return };
        // only once what we wanted of it is on
        if v.applied.as_ref() != Some(&(h, v.tuning.clone(), v.colors)) {
            return;
        }
        let colors: [u8; 2] = unsafe { [crate::mem::read(ptr + game::VEH_COLOR1), crate::mem::read(ptr + game::VEH_COLOR2)] };
        let mut t = v.tuning.clone();
        if in_shop && !crate::wheels::is_bike(ptr) {
            let on: [u16; 15] = unsafe { crate::mem::read(ptr + game::VEH_UPGRADES) };
            let on: Vec<u16> = on.into_iter().filter(|m| (1000..=1193).contains(m) || protocol::OWN_WHEELS.contains(m)).collect();
            // (the other half of a pair, like the right skirt, comes by itself)
            let second: Vec<u16> = on.iter().filter_map(|p| self.tuning_data.linked(*p)).collect();
            let on: Vec<u16> = on.into_iter().filter(|p| !second.contains(p)).collect();
            if on.len() != t.parts.len() || on.iter().any(|p| !t.parts.contains(p)) {
                t.parts = on;
            }
            let job = Cmd::new(op::GET_CURRENT_VEHICLE_PAINTJOB).i(h).out(0).run().vars[0];
            t.paintjob = u8::try_from(job).ok();
        }
        if t == v.tuning && colors == v.colors {
            return;
        }
        crate::log!("the game changed car {id}: parts {:?} paint {:?} colours {colors:?}", t.parts, t.paintjob);
        v.tuning = t.clone();
        v.colors = colors;
        v.applied = Some((h, t.clone(), colors));
        self.net.send(ClientMsg::TuneVehicle { id, colors, tuning: t }, true);
    }

    // ------------------------------------------------- watching someone's

    fn watch_shop(&mut self, me: usize, pchar: Handle, online: bool) {
        let players = &self.players;
        self.shop.views.retain(|id, (_, t)| t.elapsed() < STALE && players.contains_key(id));
        if self.shop.enough.is_some_and(|p| !self.shop.views.contains_key(&p)) {
            self.shop.enough = None;
        }
        let dead = Cmd::new(op::IS_CHAR_DEAD).i(pchar).run().cond;
        if let Some(w) = &mut self.shop.watching {
            let view = self.shop.views.get(&w.by).map(|v| v.0).filter(|v| v.vehicle == w.vehicle);
            let left_car = w.back_to.is_none() && self.my_seat.map(|s| s.0) != Some(w.vehicle);
            let had_enough = w.back_to.is_some() && self.chat.is_none() && !self.menu.open && key_down(VK_Y);
            if had_enough {
                self.shop.enough = Some(w.by);
            }
            match view {
                Some(v) if online && !dead && !left_car && !had_enough => {
                    w.over = None;
                    self.keep_watching(v);
                }
                // The car's still in there: it leaves a moment after the driver's.
                // Outdoors again before that, we'd be standing in the shop's own
                // doorway (CARMOD1-3), and the game would take us back inside.
                _ if !dead && !left_car && w.back_to.is_none() && in_shop(me) && w.over.get_or_insert_with(Instant::now).elapsed() < Duration::from_secs(5) => {}
                _ => self.stop_watching(me, pchar),
            }
            return;
        }
        if !online || dead || self.shop.inside || self.entering.is_some() || self.pending_req.is_some() || self.in_story_scene() {
            return;
        }
        let pos = unsafe { game::position(me) };
        let mission = story::role() == story::Role::Partner && !story::busy_with_own();
        let on_foot = self.my_seat.is_none() && !Cmd::new(op::IS_CHAR_IN_ANY_CAR).i(pchar).run().cond;
        let view = self.shop.views.iter().find_map(|(by, (v, _))| {
            let riding = matches!(self.my_seat, Some((c, Seat::Passenger(_))) if c == v.vehicle);
            let near = on_foot && story::current_area() == 0 && pos.distance(v.door) < WATCH_RANGE;
            (riding || self.shop.enough != Some(*by) && (near || v.mission && mission)).then_some((*by, *v, riding))
        });
        let Some((by, v, riding)) = view else { return };
        crate::log!("watching {by}'s car {} at the mod shop, riding: {riding}", v.vehicle);
        Cmd::new(op::SET_PLAYER_CONTROL).i(0).i(0).run();
        let back_to = (!riding).then(|| (pos, unsafe { game::heading(me) }, story::current_area()));
        if !riding {
            if !on_foot {
                Cmd::new(op::WARP_CHAR_FROM_CAR_TO_COORD).i(pchar).f(pos.x).f(pos.y).f(pos.z).run();
            }
            Cmd::new(op::FREEZE_CHAR_POSITION).i(pchar).i(1).run();
        }
        let at = SHOPS[v.area.clamp(1, 3) as usize - 1];
        Cmd::new(op::SET_AREA_VISIBLE).i(v.area as i32).run();
        Cmd::new(op::SET_CHAR_AREA_VISIBLE).i(pchar).i(v.area as i32).run();
        if !riding {
            // out of sight under the floor, but there, so the place is loaded
            Cmd::new(op::SET_CHAR_COORDINATES).i(pchar).f(at.x).f(at.y).f(at.z - 6.0).run();
        }
        Cmd::new(op::LOAD_SCENE).f(at.x).f(at.y).f(at.z).run();
        Cmd::new(op::DO_FADE).i(300).i(1).run();
        let who = self.players.get(&by).map(|p| p.name.clone()).unwrap_or_default();
        game::help_quick(&if riding { format!("{who} is modifying the car") } else { format!("{who} is modifying the car. ~y~Y~w~: stop watching") });
        self.shop.watching = Some(Watching { by, vehicle: v.vehicle, back_to, door: v.door, cam: (Vec3::ZERO, Vec3::ZERO), over: None });
        self.keep_watching(v);
    }

    fn keep_watching(&mut self, v: ShopView) {
        let Some(w) = &mut self.shop.watching else { return };
        if w.cam.0.distance(v.cam) > 0.02 || w.cam.1.distance(v.look) > 0.02 {
            w.cam = (v.cam, v.look);
            Cmd::new(op::SET_FIXED_CAMERA_POSITION).f(v.cam.x).f(v.cam.y).f(v.cam.z).f(0.0).f(0.0).f(0.0).run();
            Cmd::new(op::POINT_CAMERA_AT_POINT).f(v.look.x).f(v.look.y).f(v.look.z).i(2).run();
        }
        self.set_car_area(v.vehicle, v.area);
    }

    /// The car and the others in it: they only show in the interior they're in.
    fn set_car_area(&self, id: VehicleId, area: u8) {
        if let Some((_, ptr)) = self.vehicles.get(&id).and_then(|c| veh_valid(c.handle)) {
            story::set_entity_area(ptr, area);
        }
        for rp in self.players.values().filter(|rp| rp.seat.is_some_and(|s| s.0 == id)) {
            if let Some((_, ptr)) = ped_valid(rp.ped) {
                story::set_entity_area(ptr, area);
            }
        }
    }

    fn stop_watching(&mut self, me: usize, pchar: Handle) {
        let Some(w) = self.shop.watching.take() else { return };
        crate::log!("no longer watching the mod shop");
        self.set_car_area(w.vehicle, 0);
        match w.back_to {
            Some((pos, heading, area)) => linked::put_player(pchar, pos, heading, area),
            // lost the seat in there, or the car never came out: to the door by ourselves
            None if in_shop(me) => {
                if Cmd::new(op::IS_CHAR_IN_ANY_CAR).i(pchar).run().cond {
                    Cmd::new(op::WARP_CHAR_FROM_CAR_TO_COORD).i(pchar).f(w.door.x).f(w.door.y).f(w.door.z).run();
                }
                linked::put_player(pchar, w.door, 0.0, 0)
            }
            None => {
                Cmd::new(op::SET_AREA_VISIBLE).i(0).run();
                Cmd::new(op::SET_CHAR_AREA_VISIBLE).i(pchar).i(0).run();
                Cmd::new(op::LOAD_SCENE).f(w.door.x).f(w.door.y).f(w.door.z).run();
            }
        }
        Cmd::new(op::FREEZE_CHAR_POSITION).i(pchar).i(0).run();
        Cmd::new(op::RESTORE_CAMERA_JUMPCUT).run();
        Cmd::new(op::SET_PLAYER_CONTROL).i(0).i(1).run();
    }

    // ------------------------------------------------------- garage doors

    /// Whose game runs a garage: the story host's if it's one a mission uses.
    /// Otherwise whoever's game is doing something with it (the first to join, if
    /// that's several). Everyone works it out for themselves.
    fn share_doors(&mut self, me: usize, online: bool) {
        self.shop.doors.retain(|_, (_, t)| t.elapsed() < Duration::from_millis(1500));
        let mut follow = [None; protocol::GARAGES];
        let mut ours = vec![];
        if let Some(my_id) = self.my_id.filter(|_| online && !self.players.is_empty()) {
            let here = if self.shop.inside || self.shop.watching.is_some() { self.shop.outside } else { unsafe { game::position(me) } };
            let host = match story::role() {
                story::Role::Host if story::story_mission().is_some() => Some(my_id),
                story::Role::Partner => self.story_mission_host(),
                _ => None,
            };
            for g in garages::near(here, 120.0) {
                let theirs = self.shop.doors.iter().filter(|((_, i), _)| *i == g.index).map(|((id, _), (open, _))| (*id, *open)).min();
                let scripted = host.filter(|_| g.scripted);
                let following = self.shop.following[g.index as usize];
                match (scripted, theirs) {
                    (Some(h), _) if h == my_id => ours.push((g.index, g.open)),
                    (Some(h), _) => follow[g.index as usize] = self.shop.doors.get(&(h, g.index)).map(|d| d.0),
                    (None, Some((id, open))) if following || !g.busy || id < my_id => follow[g.index as usize] = Some(open),
                    (None, _) if g.busy && !following => ours.push((g.index, g.open)),
                    _ => {}
                }
            }
        }
        for (i, f) in follow.iter().enumerate() {
            garages::follow(i as u8, *f);
            self.shop.following[i] = f.is_some();
        }
        if !ours.is_empty() && self.shop.doors_sent.elapsed() > Duration::from_millis(250) {
            self.shop.doors_sent = Instant::now();
            self.net.send(ClientMsg::Garages(ours), false);
        }
    }

    // ------------------------------------------------ the mod menu's cars

    pub(super) fn spawn_car(&mut self, me: usize, in_car: bool, model: u16, colors: Option<[u8; 2]>, tuning: Option<protocol::Tuning>) {
        let (pos, fwd, heading) = unsafe { (game::position(me), game::forward(me), game::heading(me)) };
        // In front of us, a bit further when already in a vehicle; facing across
        // our path, or our way if we're getting in.
        let dist = if in_car { 9.0 } else { 5.0 };
        let at = pos + Vec3::new(fwd.x, fwd.y, 0.0) * dist + Vec3::new(0.0, 0.0, 0.5);
        let inside = self.shop.setup.inside;
        let heading = if inside { heading } else { heading + std::f32::consts::FRAC_PI_2 };
        self.net.send(ClientMsg::SpawnVehicle { model, pos: at, heading, colors, tuning }, true);
        self.menu.notify(if inside { "Spawned" } else { "Spawned: tap F" });
    }

    fn update_spawned(&mut self, me: usize, pchar: Handle, car: Option<Handle>) {
        if let Some((id, since)) = self.shop.get_in {
            let here = self.vehicles.get(&id).and_then(|v| veh_valid(v.handle)).map(|v| v.0);
            let sitting = self.my_seat.is_some_and(|s| s.0 == id) && car.is_some() && car == here;
            if sitting || since.elapsed() > Duration::from_secs(8) || self.shop.watching.is_some() || self.shop.inside {
                self.shop.get_in = None;
                self.shop.warp = None;
            } else if self.shop.warp == Some(id) {
                // asked for: it's being answered
            } else if let (Some(h), None, None) = (here, self.entering.as_ref(), self.pending_req.as_ref()) {
                if car.is_some() {
                    let p = unsafe { game::position(me) };
                    Cmd::new(op::WARP_CHAR_FROM_CAR_TO_COORD).i(pchar).f(p.x).f(p.y).f(p.z).run();
                } else if self.my_seat.is_none() {
                    self.shop.warp = Some(id);
                    self.request_enter_handle(h, false);
                }
            }
        }
        // the one before goes once we're out of it, unless someone else is in it
        let mine = self.my_seat.map(|s| s.0);
        let waiting = self.shop.get_in.is_some();
        let (vehicles, net) = (&self.vehicles, &self.net);
        self.shop.discard.retain_mut(|(id, asked, times)| {
            if !vehicles.contains_key(id) || *times >= 8 {
                return false;
            }
            if mine != Some(*id) && !waiting && asked.elapsed() > Duration::from_secs(1) {
                (*asked, *times) = (Instant::now(), *times + 1);
                net.send(ClientMsg::DiscardVehicle { id: *id }, true);
            }
            true
        });
    }
}
