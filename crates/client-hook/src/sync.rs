//! Per-frame world synchronisation (runs on the game thread, before CGame::Process).
//!
//! * Local player: sampled at 20 Hz and sent as on-foot / driving / passenger state.
//! * Remote players: real game peds driven by the game's own go-to / enter-car /
//!   leave-car tasks, so walk, run, sprint, door, jack and seat animations are all native.
//! * Vehicles: the driver's client is authoritative; everyone else velocity-steers
//!   the car towards the extrapolated server state, so physics and wheels stay natural.
//! * Traffic: spawned and steered from server state only; local traffic is disabled.
//! * F key: tap = any free seat (driver first), hold = hijack the driver seat.
//!   Riding along: tap = get out (or jump, if it's moving), hold = take the wheel.
//!   J: the next free seat.

use protocol::interp::Timeline;
use crate::game::{self, op, Cmd, Handle};
use crate::net::Net;
use protocol::*;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;

mod linked;
mod shop;

const SEND_EVERY: Duration = Duration::from_millis(50);

/// Whose updates a car follows: its player driver, else the player who owns
/// (simulates) it while empty - unless that's us.
fn state_source(v: &NetVehicle, me: Option<PlayerId>) -> Option<Occupant> {
    match v.driver {
        Some(Occupant::Player(p)) => Some(Occupant::Player(p)),
        _ => v.owner.filter(|o| Some(*o) != me).map(Occupant::Player),
    }
}

/// Milliseconds on this client's own clock (stamped on outgoing states).
fn now_ms() -> f64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64() * 1000.0 + 1000.0
}
const HOLD_TO_HIJACK: Duration = Duration::from_millis(450);
const ENTER_RANGE: f32 = 7.0;
/// how long climbing in may take before we put them in the seat
const ENTER_STALLED: Duration = Duration::from_millis(3500);
/// ... and this long after they last did something about it
const ENTER_IDLE: Duration = Duration::from_millis(1200);
const ENTER_LONGEST: Duration = Duration::from_millis(7500);
/// at the door: what someone climbing in plays
const CLIMBING_IN: [&str; 7] = ["CAR_shuffle_RHS", "CAR_open_LHS", "CAR_open_RHS", "CAR_pullout_LHS", "CAR_pullout_RHS", "CAR_getin_LHS", "CAR_getin_RHS"];
const SPAWN_RADIUS: f32 = 220.0;
const DESPAWN_RADIUS: f32 = 270.0;
const TRAFFIC_STALE: Duration = Duration::from_secs(6);
const PED_SPAWN_RADIUS: f32 = 110.0;
/// most server pedestrians we create locally, and ped-pool headroom we always keep
const MAX_LOCAL_PEDS: usize = 30;
const PED_POOL_RESERVE: i32 = 35;
const PED_DESPAWN_RADIUS: f32 = 150.0;
/// Shown in place of a remote CJ until we can build him in his own clothes.
const CJ_STAND_IN: u16 = 105;
const VK_F: i32 = 0x46;
const VK_RETURN: i32 = 0x0D;
const VK_F5: i32 = 0x74;
const VK_J: i32 = 0x4A;
/// Save slot used by quicksave (F5) and autosave after missions (slot 8 in the menu).
const QUICKSAVE_SLOT: u8 = 7;
const MISSION_START_RADIUS: f32 = 3.0;

struct RemotePlayer {
    /// last position from the once-a-second all-players update (map blip when far)
    far_pos: Option<Vec3>,
    /// coordinate blip while their ped isn't streamed in: (blip, where, when)
    far_blip: Option<(Handle, Vec3, Instant)>,
    name: String,
    appearance: Appearance,
    ped: Option<Handle>,
    blip: Option<Handle>,
    state: OnFootState,
    has_state: bool,
    state_time: Instant,
    /// when the server last sent how they move (it does while they're near)
    heard: Instant,
    task_target: Vec3,
    /// the way they were going when the order was given
    task_dir: Vec3,
    task_mode: i32,
    task_time: Instant,
    /// how they're moving, without flickering between two
    pace: MoveState,
    steered: Instant,
    crouched: bool,
    seat: Option<(VehicleId, Seat)>,
    seat_task: Option<Instant>,
    /// last seen climbing in
    climbing: Instant,
    leave_task: Option<Instant>,
    /// weapon currently given to the stand-in
    weapon: u8,
    combat_time: Instant,
    combo: u8,
    was_firing: bool,
    /// spawned as the generic stand-in although they're CJ (upgrade later)
    generic_cj: bool,
    /// timestamped states, shown a little in the past (snapshot interpolation)
    timeline: Timeline<OnFootState>,
    /// drive-by from their seat: (weapon, firing, aim, when)
    car_combat: Option<(u8, bool, Vec3, Instant)>,
    driveby_time: Instant,
    /// ACT_* the copy is currently playing
    act: u8,
    /// last rocket/grenade they threw (their copy's damage counts as theirs a while)
    proj_time: Instant,
}

struct NetVehicle {
    /// driver's timestamped states (snapshot interpolation), and whose they are
    timeline: Timeline<VehicleState>,
    timeline_driver: Option<Occupant>,
    /// player whose game simulates this car while it's empty
    owner: Option<PlayerId>,
    last_sync: Instant,
    model: u16,
    colors: [u8; 2],
    traffic: bool,
    handle: Option<Handle>,
    npc: Option<Handle>,
    target: VehicleState,
    target_time: Instant,
    new_rotation: bool,
    /// since when our copy hasn't got to where the driver's is
    off_since: Option<Instant>,
    /// traffic only
    heading: f32,
    speed: f32,
    driver_model: u16,
    driver: Option<Occupant>,
    passengers: Vec<Option<Occupant>>,
    /// last native-AI order (traffic): when, and the target point
    ai_time: Instant,
    ai_target: Vec3,
    waypoints: Vec<Vec3>,
    /// traffic: the speed we gave it last frame
    given: Option<Vec3>,
    /// traffic that's been hit: when it may drive on, and when that began
    knocked: Option<(Instant, Instant)>,
    told: Instant,
    health: f32,
    /// when the server last sent where it is (it does while it's near)
    heard: Instant,
    /// traffic that can't go on: since when, and when we last said so
    stuck: Option<Instant>,
    held_told: Instant,
    /// traffic: how far it is from where the server has it
    astray: f32,
    /// wheels of ours fitted to a motorbike here
    bike_wheels: Option<u16>,
    tuning: protocol::Tuning,
    /// what's actually on the local car (None = nothing applied yet)
    applied: Option<(Handle, protocol::Tuning, [u8; 2])>,
    /// we created the local car; false = it already existed in our world (a
    /// parked car, or a story mission's car) and must never be deleted by us
    spawned_by_us: bool,
}

/// A server pedestrian and our local copy of it.
struct NetPedLocal {
    state: NetPed,
    time: Instant,
    handle: Option<Handle>,
    task_time: Instant,
    task_target: Vec3,
    reported: bool,
}

struct LocalCar {
    handle: Handle,
    model: u16,
    pos: Vec3,
}

/// Our copy of a ped another player owns (their bodyguard etc.).
struct OwnedLocal {
    state: protocol::OwnedPed,
    time: Instant,
    handle: Option<Handle>,
    task_time: Instant,
    task_target: Vec3,
    weapon: u8,
    shooting: bool,
}

impl OwnedLocal {
    fn new(state: protocol::OwnedPed) -> OwnedLocal {
        let now = Instant::now();
        OwnedLocal { state, time: now, handle: None, task_time: now - Duration::from_secs(10), task_target: Vec3::ZERO, weapon: 0, shooting: false }
    }
}

pub struct Sync {
    linked: linked::Linked,
    /// chat line being typed (T opens, Enter sends, Esc cancels)
    chat: Option<String>,
    chat_keys: Vec<bool>,
    chat_log: std::collections::VecDeque<String>,
    /// damage our weapons did to other players' copies, not yet sent
    hits_out: HashMap<PlayerId, (f32, u8)>,
    hits_sent: Instant,
    /// hits from others waiting to be applied to us
    hits_in: Vec<(PlayerId, f32)>,
    my_hp: (f32, f32),
    killed_by: Option<(PlayerId, Instant)>,
    wanted_sent: u8,
    wanted_seen: HashMap<PlayerId, u8>,
    wanted_enabled: bool,
    world_sent: Instant,
    roster_seat_mismatch: u8,
    was_on_mission: bool,
    autosave_at: Option<Instant>,
    f5_down: bool,
    car_ammo: (u8, u32, u32),
    car_shot: Instant,
    car_combat_sent: (bool, Instant),
    garage: Vec<protocol::SavedVehicle>,
    /// read from disk since the menu was opened
    garage_fresh: bool,
    /// saved weapon sets and outfits; None: the file can't be read
    profiles: Option<crate::profiles::Profiles>,
    profiles_shown: bool,
    game_root: std::path::PathBuf,
    wheels_ready: bool,
    /// model -> its name in handling.cfg
    handling_ids: HashMap<u16, String>,
    stock_handling: gamedata::handling::All,
    /// the handling on show: model, and as it's been changed
    handling: Option<(u16, gamedata::handling::Handling)>,
    /// changed but not yet saved, and since when
    handling_dirty: Option<Instant>,
    handling_shown: bool,
    garage_page: Option<(bool, usize)>,
    shop: shop::Shop,
    menu_ped_info: HashMap<Handle, (u16, u16)>,
    next_owned_id: u16,
    last_owned_send: Instant,
    owned: HashMap<(PlayerId, u16), OwnedLocal>,
    last_desc_check: Instant,
    last_owned_count: usize,
    powers: crate::powers::Powers,
    power_time: Instant,
    tuning_data: gamedata::TuningData,
    /// model id -> (name, kind) from vehicles.ide
    vehicle_models: HashMap<u16, (String, String)>,
    /// what the tuning page was last built for: (car handle, tuning, colours, paint jobs)
    tune_page: Option<(Handle, protocol::Tuning, [u8; 2], u8)>,
    tune_time: Instant,
    /// (weapon, clip, total) last frame, to spot shots
    last_ammo: (u8, u32, u32),
    last_shot: Instant,
    prev_fire_btn: bool,
    fire_pressed: Instant,
    net: Arc<Net>,
    appearance: Appearance,
    my_id: Option<PlayerId>,
    spawn: Option<Vec3>,
    spawned: bool,
    deferred: VecDeque<ServerMsg>,
    players: HashMap<PlayerId, RemotePlayer>,
    vehicles: HashMap<VehicleId, NetVehicle>,
    my_seat: Option<(VehicleId, Seat)>,
    entering: Option<(VehicleId, Seat, Instant, bool)>,
    /// the granted entry is a hijack (the occupant gets dragged out on purpose)
    enter_jacking: bool,
    /// a hijack that hasn't happened yet: the car's driver when we set off
    /// (0 = nobody in it here). Nobody else knows of it until it does.
    hijack: Option<usize>,
    /// it's a change of seat in the car we're in
    enter_inside: bool,
    /// through the door already: too late to change our mind
    enter_sure: bool,
    enter_tried: Instant,
    /// last seen walking to the car or climbing in
    climbing: Instant,
    /// told to get out of the car we ride in
    leaving: Instant,
    prev_j: bool,
    /// we already warped in after the door animation stalled
    enter_warped: bool,
    pending_req: Option<(Instant, Option<LocalCar>)>,
    auto_register_at: Instant,
    f_since: Option<Instant>,
    f_fired: bool,
    ejected: Option<(Instant, VehicleId)>,
    markers: Vec<(MissionMarker, Option<Handle>, Option<Handle>)>,
    markers_dirty: bool,
    mission: Option<MissionView>,
    mission_blip: Option<(Handle, Option<Handle>, Vec3)>,
    last_start_request: Instant,
    /// true while standing in a marker; a mission starts only on walking *into* one
    in_marker: bool,
    last_send: Instant,
    last_density: Instant,
    doomed_npcs: Vec<(Handle, Instant)>,
    was_in_world: bool,
    stage_logs: u32,
    menu: crate::menu::Menu,
    /// when it was last up
    menu_seen: Option<std::time::Instant>,
    menu_anim: crate::hud::Anim,
    last_purge: Instant,
    /// local player is CJ, on foot: we can build clothed CJ models this frame
    can_build_cj: bool,
    /// last time we turned into CJ to build one (see `as_cj`)
    last_as_cj: Instant,
    last_status: Instant,
    net_peds: HashMap<u32, NetPedLocal>,
    /// peds spawned from the mod menu (kept by the ped purge)
    menu_peds: Vec<Handle>,
    /// F/Enter still held since our last enter request: keep the game's own
    /// enter/exit button swallowed so it doesn't throw us straight back out
    f_latch: bool,
    f_seen: Instant,
}

fn key_down(vk: i32) -> bool {
    unsafe { (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 }
}

fn deg(rad: f32) -> f32 {
    let d = rad.to_degrees() % 360.0;
    if d < 0.0 { d + 360.0 } else { d }
}

fn wrap_angle(a: f32) -> f32 {
    let mut a = a % std::f32::consts::TAU;
    if a > std::f32::consts::PI {
        a -= std::f32::consts::TAU;
    } else if a < -std::f32::consts::PI {
        a += std::f32::consts::TAU;
    }
    a
}

fn ped_valid(h: Option<Handle>) -> Option<(Handle, usize)> {
    let h = h?;
    game::ped_ptr(h).map(|p| (h, p))
}

fn veh_valid(h: Option<Handle>) -> Option<(Handle, usize)> {
    let h = h?;
    game::vehicle_ptr(h).map(|p| (h, p))
}

fn is_state_msg(m: &ServerMsg) -> bool {
    matches!(m, ServerMsg::PlayerOnFoot { .. } | ServerMsg::Vehicles(_) | ServerMsg::Traffic(_) | ServerMsg::Mission(_) | ServerMsg::Info(_) | ServerMsg::Pong { .. } | ServerMsg::StoryState(_) | ServerMsg::StoryPeds { .. } | ServerMsg::Garages { .. } | ServerMsg::ModShop { view: Some(_), .. })
}

impl Sync {
    pub fn new(net: Arc<Net>, appearance: Appearance, game_dir: std::path::PathBuf) -> Sync {
        let past = Instant::now() - Duration::from_secs(60);
        let install = gamedata::GameInstall::new(game_dir);
        let peds: Vec<(u16, String)> = install
            .peds()
            .unwrap_or_default()
            .into_iter()
            .filter(|p| !p.name.to_ascii_lowercase().starts_with("special"))
            .map(|p| (p.id, p.name))
            .collect();
        let clothes: Vec<(u8, String, String, String)> =
            install.clothes().unwrap_or_default().into_iter().map(|c| (c.body_part, c.nametag, c.texture, c.model)).collect();
        let tuning_data = install.tuning().unwrap_or_default();
        let skins = gamedata::skins::installed(&install.root);
        let skin_names: Vec<String> = skins.iter().map(|(n, _)| n.clone()).collect();
        crate::log!("custom skins: {:?}", skin_names);
        let _ = SKINS.set(skins);
        let vehicle_list = install.vehicles().unwrap_or_default();
        let vehicle_models: HashMap<u16, (String, String)> =
            vehicle_list.iter().map(|v| (v.id, (v.name.to_ascii_lowercase(), v.kind.to_ascii_lowercase()))).collect();
        crate::log!("mod menu: {} skins, {} clothing items, {} tuning parts (F7)", peds.len(), clothes.len(), tuning_data.parts.len());
        Sync {
            linked: linked::Linked::new(),
            net,
            appearance,
            my_id: None,
            spawn: None,
            spawned: false,
            deferred: VecDeque::new(),
            players: HashMap::new(),
            vehicles: HashMap::new(),
            my_seat: None,
            entering: None,
            enter_jacking: false,
            hijack: None,
            enter_inside: false,
            enter_sure: false,
            enter_tried: past,
            climbing: past,
            leaving: past,
            prev_j: false,
            enter_warped: false,
            pending_req: None,
            auto_register_at: past,
            f_since: None,
            f_fired: false,
            ejected: None,
            markers: vec![],
            markers_dirty: false,
            mission: None,
            mission_blip: None,
            last_start_request: past,
            in_marker: true, // assume inside until seen outside (spawn may be on a marker)
            last_send: past,
            last_density: past,
            doomed_npcs: vec![],
            was_in_world: false,
            stage_logs: 0,
            menu: crate::menu::Menu::new(&peds, &clothes, &skin_names),
            menu_seen: None,
            menu_anim: crate::hud::Anim::new(),
            powers: crate::powers::Powers::new(),
            garage: load_garage(),
            garage_fresh: false,
            profiles: None,
            profiles_shown: false,
            handling_ids: vehicle_list.iter().map(|v| (v.id, v.handling.to_ascii_uppercase())).collect(),
            stock_handling: gamedata::handling::stock(&install.root),
            game_root: install.root.clone(),
            wheels_ready: false,
            handling: None,
            handling_dirty: None,
            handling_shown: false,
            car_ammo: (0, 0, 0),
            was_on_mission: false,
            chat: None,
            chat_keys: vec![false; 256],
            chat_log: Default::default(),
            hits_out: HashMap::new(),
            hits_sent: past,
            hits_in: Vec::new(),
            my_hp: (-1.0, -1.0),
            killed_by: None,
            wanted_sent: 0,
            wanted_seen: HashMap::new(),
            wanted_enabled: false,
            world_sent: past,
            roster_seat_mismatch: 0,
            autosave_at: None,
            f5_down: false,
            car_shot: past,
            car_combat_sent: (false, past),
            garage_page: None,
            shop: shop::Shop::new(),
            menu_ped_info: HashMap::new(),
            next_owned_id: 1,
            last_owned_send: past,
            owned: HashMap::new(),
            last_desc_check: past,
            last_owned_count: 0,
            power_time: Instant::now(),
            last_purge: past,
            can_build_cj: false,
            last_as_cj: past,
            last_status: past,
            net_peds: HashMap::new(),
            menu_peds: vec![],
            f_latch: false,
            f_seen: past,
            tuning_data,
            vehicle_models,
            tune_page: None,
            tune_time: Instant::now(),
            last_ammo: (0, 0, 0),
            last_shot: past,
            prev_fire_btn: false,
            fire_pressed: past,
        }
    }

    /// Called once per game frame.
    pub fn frame(&mut self) {
        let in_world = game::player_ped().is_some() && !game::game_paused();
        if in_world != self.was_in_world {
            crate::log!("in_world -> {in_world} (ped {:?}, paused {})", game::player_ped(), game::game_paused());
            self.was_in_world = in_world;
        }
        let incoming = self.net.drain();
        if !in_world {
            crate::MENU_OPEN.store(false, Ordering::Relaxed);
            crate::CHAT_OPEN.store(false, Ordering::Relaxed);
            // Keep reliable events for later; drop stale high-rate state.
            self.deferred.extend(incoming.into_iter().filter(|m| !is_state_msg(m)));
            crate::SWALLOW_ENTER.store(false, Ordering::Relaxed);
            return;
        }
        let msgs: Vec<ServerMsg> = self.deferred.drain(..).chain(incoming).collect();
        for m in msgs {
            if self.stage_logs < 3 {
                crate::log!("  msg: {}", format!("{m:?}").chars().take(80).collect::<String>());
            }
            self.handle(m);
        }
        if self.my_id.is_none() {
            return;
        }
        let trace = self.stage_logs < 3;
        self.stage_logs += 1;
        macro_rules! stage { ($s:expr) => { if trace { crate::log!("  stage: {}", $s); } } }
        if self.last_status.elapsed() > Duration::from_millis(900) {
            self.last_status = Instant::now();
            let mut names: Vec<String> = self.players.values().map(|p| p.name.clone()).collect();
            names.sort();
            let mut st = self.net.status.lock().unwrap();
            names.insert(0, format!("{} (you)", st.name));
            st.players = names;
            st.mission = self.mission.as_ref().map(|m| format!("{} - step {}/{}: {}", m.title, m.step, m.steps, m.objective));
        }
        let Some(me_ptr) = game::player_ped() else { return };
        stage!("player_char");
        let pchar = game::player_char();
        stage!(format!("pchar={pchar}"));

        if !self.spawned {
            stage!("first_spawn");
            self.first_spawn(pchar);
        }
        stage!("density");
        if self.last_density.elapsed() > Duration::from_secs(2) {
            self.last_density = Instant::now();
            game::ensure_streaming_memory();
            Cmd::new(op::SET_CAR_DENSITY_MULTIPLIER).f(0.0).run();
            // Pedestrians come from the server too.
            Cmd::new(op::SET_PED_DENSITY_MULTIPLIER).f(0.0).run();
            if !self.wanted_enabled {
                // (earlier versions turned police off entirely)
                Cmd::new(op::SET_MAX_WANTED_LEVEL).i(6).run();
                self.wanted_enabled = true;
            }
        }

        let in_car = Cmd::new(op::IS_CHAR_IN_ANY_CAR).i(pchar).run().cond;
        let car = if in_car { Some(Cmd::new(op::STORE_CAR_CHAR_IS_IN_NO_SAVE).i(pchar).out(0).run().handle(0)) } else { None };
        // (a moment after it's let go: the game's own look at the keys is a bit
        // older, and to whoever's just taken the wheel it'd mean "get out")
        if key_down(VK_F) || key_down(VK_RETURN) {
            self.f_seen = Instant::now();
        } else if self.f_seen.elapsed() > Duration::from_millis(150) {
            self.f_latch = false;
        }
        // Only block the game's own enter/exit button when it would grab a car
        // (shop menus, the phone etc. use the same key to leave).
        let car_near = !in_car && vehicle_within(unsafe { game::position(me_ptr) }, 8.0);
        // The game never lets a passenger out: that's ours to do.
        let riding = in_car && matches!(self.my_seat, Some((_, Seat::Passenger(_))));
        crate::SWALLOW_ENTER.store(car_near || riding || self.f_latch, Ordering::Relaxed);

        stage!(format!("in_car={in_car} car={car:?}"));
        // Building one takes a CJ body: ours (in a car too: the game moves the
        // animations over to the rebuilt body), or if we're someone else, ours
        // after changing into him for a moment, on foot.
        self.can_build_cj = !self.menu.open
            && (unsafe { game::model(me_ptr) } == 0
                || (!in_car && self.last_as_cj.elapsed() > Duration::from_secs(1) && unsafe { game::standing_idle(me_ptr) }));
        self.update_menu(pchar, me_ptr, car);
        self.update_local(pchar, me_ptr, car);
        {
            let dt = self.power_time.elapsed().as_secs_f32().min(0.1);
            self.power_time = Instant::now();
            let t = self.powers.tick(pchar, me_ptr, in_car, self.chat.is_some(), self.menu.god, dt);
            if let Some((from, to, charge)) = t.blast {
                self.net.send(ClientMsg::PowerBlast { from, to, charge }, true);
            }
            if let Some(n) = t.notify {
                game::help_quick(n);
            }
            self.powers.update_blasts(dt);
        }
        stage!("local done");
        if self.chat.is_some() || self.menu.open {
            // what's typed, or chosen with Enter, isn't for the car
            self.f_since = None;
            self.f_latch |= key_down(VK_F) || key_down(VK_RETURN);
            self.prev_j = true;
        } else {
            if !in_car || riding {
                self.update_f_key(me_ptr, pchar, car);
            }
            self.update_seat_key(car);
        }
        let my_pos = unsafe { game::position(me_ptr) };
        self.update_linked(me_ptr, pchar);
        self.update_shop(me_ptr, pchar, car);
        self.check_outfit(me_ptr);
        self.update_saving(pchar, car.is_some());
        self.send_owned_peds();
        self.update_owned_peds(my_pos);
        self.apply_interpolation();
        self.send_owned_vehicles();
        self.update_remote_players(my_pos);
        self.collect_hits(me_ptr);
        self.guard_my_health(me_ptr, pchar);
        self.send_vehicle_damage();
        self.update_wanted_and_world();
        self.update_chat();
        stage!("remote players done");
        self.agree_on_parked_cars(my_pos, car);
        self.purge_ambient_traffic(my_pos, car);
        self.update_net_peds(my_pos);
        self.update_vehicles(my_pos, car);
        stage!("vehicles done");
        if !self.wheels_ready {
            self.wheels_ready = true;
            crate::wheels::register();
        }
        crate::wheels::set_fits(
            self.vehicles
                .values()
                .filter_map(|v| {
                    let fit = crate::wheels::Fit { by: v.tuning.fit(), offroad: v.tuning.parts.iter().any(|p| gamedata::wheels::is_offroad(*p)), replaced: v.bike_wheels.is_some() };
                    Some((veh_valid(v.handle)?.1, fit)).filter(|f| f.1 != Default::default())
                })
                .collect(),
        );
        // wheel colours for the render hook
        crate::wheels::set_tints(
            self.vehicles
                .values()
                .filter_map(|v| {
                    let c = v.tuning.wheel_colour?;
                    let (_, ptr) = veh_valid(v.handle)?;
                    Some((ptr, crate::wheels::palette(c)))
                })
                .collect(),
        );
        self.update_missions(my_pos);
        stage!("missions done");
        self.doomed_npcs.retain(|(h, t)| {
            if t.elapsed() > Duration::from_secs(8) {
                if ped_valid(Some(*h)).is_some() {
                    Cmd::new(op::DELETE_CHAR).i(*h).run();
                }
                false
            } else {
                true
            }
        });
    }

    // ----------------------------------------------------------- pedestrians

    /// Mirror the server's pedestrians; remove the game's own random ones.
    fn update_net_peds(&mut self, my_pos: Vec3) {
        let mut spawned = 0;
        let mut local_count = self.net_peds.values().filter(|p| p.handle.is_some()).count();
        let mut gone = vec![];
        for (id, p) in self.net_peds.iter_mut() {
            if p.time.elapsed() > Duration::from_secs(4) {
                gone.push(*id);
                continue;
            }
            let dist = p.state.pos.distance(my_pos);
            let Some((h, ptr)) = ped_valid(p.handle) else {
                p.handle = None;
                if !p.state.dead && dist < PED_SPAWN_RADIUS && spawned < 2 && local_count < MAX_LOCAL_PEDS && game::ped_slots_free() > PED_POOL_RESERVE {
                    if !game::request_model(p.state.model) {
                        continue; // streaming in; spawn on a later frame
                    }
                    spawned += 1;
                    local_count += 1;
                    let s = p.state;
                    let h = Cmd::new(op::CREATE_CHAR).i(game::PEDTYPE_CIVMALE).i(s.model as i32).f(s.pos.x).f(s.pos.y).f(s.pos.z).out(0).run().handle(0);
                    game::release_model(s.model);
                    if ped_valid(Some(h)).is_some() {
                        Cmd::new(op::SET_CHAR_HEADING).i(h).f(deg(s.heading)).run();
                        p.handle = Some(h);
                        p.task_time = Instant::now() - Duration::from_secs(10);
                    }
                }
                continue;
            };
            let local = unsafe { game::position(ptr) };
            if dist > PED_DESPAWN_RADIUS && local.distance(my_pos) > PED_DESPAWN_RADIUS {
                delete_net_ped(p);
                continue;
            }
            let locally_dead = Cmd::new(op::IS_CHAR_DEAD).i(h).run().cond;
            if locally_dead {
                if !p.reported && !p.state.dead {
                    p.reported = true;
                    p.state.dead = true;
                    self.net.send(ClientMsg::PedKilled { id: *id }, true);
                }
                continue;
            }
            if p.state.dead {
                Cmd::new(op::SET_CHAR_HEALTH).i(h).i(0).run();
                continue;
            }
            // Where the server has them now (extrapolated toward the next point).
            let s = p.state;
            let to_next = s.next - s.pos;
            let len = to_next.length_2d().max(0.01);
            let adv = (s.speed * p.time.elapsed().as_secs_f32().min(1.0)).min(len);
            let target = s.pos + to_next * (adv / len);
            let err = (target - local).length_2d();
            let unseen = local.distance(my_pos) > 60.0;
            if err > 20.0 || (err > 6.0 && unseen) {
                Cmd::new(op::SET_CHAR_COORDINATES).i(h).f(target.x).f(target.y).f(target.z).run();
                p.task_time = Instant::now() - Duration::from_secs(10);
            }
            if s.speed < 0.1 {
                continue; // pausing
            }
            if s.next.distance(p.task_target) > 0.5 || p.task_time.elapsed() > Duration::from_secs(2) {
                Cmd::new(op::TASK_GO_STRAIGHT_TO_COORD).i(h).f(s.next.x).f(s.next.y).f(s.next.z).i(game::MOVE_WALK).i(20000).run();
                p.task_time = Instant::now();
                p.task_target = s.next;
            }
        }
        for id in gone {
            if let Some(mut p) = self.net_peds.remove(&id) {
                delete_net_ped(&mut p);
            }
        }
        // Menu peds: forget dead/removed ones, delete ones left far behind.
        self.menu_peds.retain(|&h| match ped_valid(Some(h)) {
            Some((_, ptr)) if unsafe { game::position(ptr) }.distance(my_pos) > 200.0 => {
                Cmd::new(op::DELETE_CHAR).i(h).run();
                false
            }
            Some(_) => true,
            None => false,
        });
        self.purge_random_peds();
    }

    fn purge_random_peds(&mut self) {
        // Runs with the car purge's timer (every 300 ms).
        if self.last_purge.elapsed() > Duration::from_millis(30) {
            return;
        }
        let Some(pool) = (unsafe { game::Pool::peds() }) else { return };
        let me = game::player_ped().unwrap_or(0);
        for ptr in unsafe { pool.iter() }.collect::<Vec<_>>() {
            unsafe {
                if ptr == me || crate::mem::read::<u8>(ptr + game::PED_CREATED_BY) != 1 {
                    continue;
                }
                let Some(h) = game::ped_handle(ptr) else { continue };
                if self.menu_peds.contains(&h) || Cmd::new(op::IS_CHAR_IN_ANY_CAR).i(h).run().cond {
                    continue;
                }
                Cmd::new(op::DELETE_CHAR).i(h).run();
            }
        }
    }

    // ------------------------------------------------------- ambient traffic

    /// Parked cars: the same ones for everyone. Any the game put out before we
    /// got to it are its own choice, so they go, if nobody's by them.
    fn agree_on_parked_cars(&mut self, my_pos: Vec3, my_car: Option<Handle>) {
        if !self.net.connected.load(Ordering::Relaxed) {
            return;
        }
        let known: Vec<Handle> = self.vehicles.values().filter_map(|v| v.handle).chain(my_car).collect();
        for h in game::agree_on_parked_cars() {
            let Some((_, ptr)) = veh_valid(Some(h)) else { continue };
            let (empty, parked) = unsafe { (crate::mem::read::<usize>(ptr + game::VEH_DRIVER) == 0, crate::mem::read::<u8>(ptr + game::VEH_CREATED_BY) == 3) };
            if empty && parked && !known.contains(&h) && unsafe { game::position(ptr) }.distance(my_pos) > 15.0 {
                Cmd::new(op::DELETE_CAR).i(h).run();
            }
        }
    }

    /// Traffic comes from the server only: delete the game's own randomly
    /// generated cars (and their drivers). Parked, mission and our cars stay.
    fn purge_ambient_traffic(&mut self, my_pos: Vec3, my_car: Option<Handle>) {
        if self.last_purge.elapsed() < Duration::from_millis(300) {
            return;
        }
        self.last_purge = Instant::now();
        let Some(pool) = (unsafe { game::Pool::vehicles() }) else { return };
        let mut keep: Vec<Handle> = self.vehicles.values().filter_map(|v| v.handle).collect();
        keep.extend(my_car);
        if let Some((_, Some(l))) = &self.pending_req {
            keep.push(l.handle);
        }
        let mut removed = 0;
        for ptr in unsafe { pool.iter() }.collect::<Vec<_>>() {
            unsafe {
                if crate::mem::read::<u8>(ptr + game::VEH_CREATED_BY) != 1 {
                    continue;
                }
                let Some(h) = game::vehicle_handle(ptr) else { continue };
                if keep.contains(&h) || game::position(ptr).distance(my_pos) < 5.0 {
                    continue;
                }
                let mut occupants = vec![crate::mem::read::<usize>(ptr + game::VEH_DRIVER)];
                for i in 0..8 {
                    occupants.push(crate::mem::read::<usize>(ptr + game::VEH_PASSENGERS + i * 4));
                }
                // Never delete a car a real player (local or remote stand-in) sits in.
                let me = game::player_ped().unwrap_or(0);
                let stand_ins: Vec<usize> = self.players.values().filter_map(|rp| ped_valid(rp.ped).map(|(_, p)| p)).collect();
                if occupants.iter().any(|&o| o != 0 && (o == me || stand_ins.contains(&o))) {
                    continue;
                }
                for o in occupants.into_iter().filter(|&o| o != 0) {
                    if let Some(ph) = game::ped_handle(o) {
                        Cmd::new(op::DELETE_CHAR).i(ph).run();
                    }
                }
                Cmd::new(op::DELETE_CAR).i(h).run();
                removed += 1;
            }
        }
        if removed > 0 && self.stage_logs < 50 {
            self.stage_logs += 1;
            crate::log!("removed {removed} ambient car(s)");
        }
    }

    // ------------------------------------------------------------- mod menu

    fn update_menu(&mut self, pchar: Handle, me: usize, car: Option<Handle>) {
        (self.menu.spawn_inside, self.menu.spawn_replace) = (self.shop.setup.inside, self.shop.setup.replace);
        self.refresh_tuning_page(car);
        self.refresh_handling_page(car);
        if self.menu.open && !self.garage_fresh {
            // the launcher adds cars to the same file
            self.garage = load_garage();
            self.garage_page = None;
            self.profiles = crate::profiles::load();
            self.profiles_shown = false;
        }
        if self.menu.open && !self.profiles_shown {
            self.profiles_shown = true;
            self.menu.set_page(crate::menu::SETS_LABEL, crate::profiles::items(self.profiles.as_ref()));
        }
        self.garage_fresh = self.menu.open;
        if self.menu.open {
            let key = (car.is_some(), self.garage.len());
            if self.garage_page != Some(key) {
                let list: Vec<(String, usize)> = self.garage.iter().map(|g| (g.name.clone(), g.tuning.parts.len())).collect();
                self.menu.set_page(crate::menu::GARAGE_LABEL, crate::menu::garage_items(&list, car.is_some()));
                self.garage_page = Some(key);
            }
        }
        let action = self.menu.tick(&key_down);
        crate::MENU_OPEN.store(self.menu.open, Ordering::Relaxed);
        crate::CHAT_OPEN.store(self.chat.is_some(), Ordering::Relaxed);
        if let Some(a) = action {
            if !matches!(a, crate::menu::Action::HandlingMove(..) | crate::menu::Action::WheelFit(..)) {
                crate::log!("menu: {a:?}");
            }
            self.run_menu_action(a, pchar, me, car);
        }
        if self.menu.open {
            self.menu_seen = Some(std::time::Instant::now());
        } else {
            self.menu_seen = None;
        }
    }

    fn refresh_handling_page(&mut self, car: Option<Handle>) {
        use gamedata::handling as hd;
        // the game reads the new one shortly after it's written
        if self.handling_dirty.is_some_and(|t| t.elapsed() > Duration::from_millis(350)) {
            self.save_handling();
        }
        if !self.menu.open {
            self.save_handling();
            self.handling_shown = false;
            return;
        }
        let model = car.and_then(game::vehicle_ptr).map(|p| unsafe { game::model(p) });
        if self.handling_shown && model == self.handling.as_ref().map(|h| h.0) {
            return;
        }
        if model != self.handling.as_ref().map(|h| h.0) {
            self.save_handling();
            self.handling = None;
        }
        if self.handling_dirty.is_none() {
            let id = model.and_then(|m| Some((m, self.handling_ids.get(&m)?)));
            self.handling = id.and_then(|(m, id)| Some((m, hd::in_use(&self.game_root, &self.stock_handling, id)?)));
        }
        // (one whose handling can't be found looks like being on foot)
        self.handling_shown = model.is_none() || self.handling.is_some();
        self.show_handling();
    }

    fn show_handling(&mut self) {
        let name = self.handling.as_ref().map(|h| self.model_info(h.0).0).unwrap_or_default();
        let shown = self.handling.as_ref().and_then(|(_, x)| Some((name.as_str(), x, self.stock_handling.get(&x.id)?)));
        self.menu.set_page(crate::menu::HANDLING_LABEL, crate::menu::handling_items(shown));
    }

    fn save_handling(&mut self) {
        use gamedata::handling as hd;
        if self.handling_dirty.take().is_none() {
            return;
        }
        let Some((_, x)) = &self.handling else { return };
        let standard = self.stock_handling.get(&x.id).is_some_and(|s| s.same(x));
        let kept = if standard { hd::remove(&self.game_root, &x.id) } else { hd::save(&self.game_root, x) };
        if let Err(e) = kept.and_then(|_| hd::use_now(&self.game_root, x)) {
            crate::log!("handling: couldn't save: {e}");
            self.menu.notify("Couldn't save the handling");
        }
    }

    fn handling_action(&mut self, a: crate::menu::Action) {
        use crate::menu::Action as A;
        use gamedata::handling_sheet::{preset, GROUPS, PRESETS};
        let Some((_, x)) = &mut self.handling else { return };
        let Some(std) = self.stock_handling.get(&x.id) else { return };
        match a {
            A::HandlingPreset(i) => {
                *x = preset(i, std);
                self.menu.notify(format!("{} handling", PRESETS.get(i).map_or("", |p| p.0)));
            }
            A::HandlingDrive(d) => x.set_drive(d),
            A::HandlingMove(g, i, way) => {
                let Some(s) = GROUPS.get(g).and_then(|g| g.1.get(i)) else { return };
                match way {
                    Some(up) => s.nudge(x, std, up),
                    None => s.set(x, std, std.get(s.col)),
                }
            }
            A::HandlingReset => {
                *x = std.clone();
                self.menu.notify("Standard handling");
            }
            _ => return,
        }
        self.handling_dirty = Some(Instant::now());
        self.show_handling();
    }

    /// Saving and using weapon sets and outfits.
    fn profile_action(&mut self, a: crate::menu::Action, pchar: Handle, me: usize, car: Option<Handle>) {
        use crate::menu::Action as A;
        use crate::profiles::{self, Outfit, WeaponSet};
        self.profiles = profiles::load();
        self.profiles_shown = false;
        let Some(p) = &mut self.profiles else {
            self.menu.notify("profiles.json can't be read");
            return;
        };
        let done = match a {
            A::WeaponsSave(at) => {
                let (all, held) = unsafe { game::weapons(me) };
                let weapons: Vec<(u8, u32)> = all.into_iter().filter(|(ty, ammo)| *ty != 40 && profiles::weapon(*ty).is_some() && (*ammo > 0 || !profiles::uses_ammo(*ty))).collect();
                if weapons.is_empty() {
                    self.menu.notify("You have no weapons");
                    return;
                }
                match at {
                    Some(i) => {
                        let Some(s) = p.weapons.get_mut(i) else { return };
                        (s.weapons, s.held) = (weapons, held);
                        format!("Updated {}", s.name)
                    }
                    None => {
                        let name = profiles::free_name("Set", true, p.weapons.iter().map(|s| s.name.as_str()));
                        p.weapons.push(WeaponSet { name: name.clone(), weapons, held });
                        format!("Saved {name}")
                    }
                }
            }
            A::WeaponsUse(i) => {
                let Some(s) = p.weapons.get(i) else { return };
                Cmd::new(op::REMOVE_ALL_CHAR_WEAPONS).i(pchar).run();
                for (ty, ammo) in &s.weapons {
                    let Some((model, _)) = profiles::weapon(*ty) else { continue };
                    game::load_model(model);
                    if *ty == 39 {
                        game::load_model(364); // detonator
                    }
                    let ammo = if profiles::uses_ammo(*ty) { (*ammo).clamp(1, 99_999) } else { 1 };
                    Cmd::new(op::GIVE_WEAPON_TO_CHAR).i(pchar).i(*ty as i32).i(ammo as i32).run();
                }
                let held = if s.weapons.iter().any(|w| w.0 == s.held) && car.is_none() { s.held } else { 0 };
                Cmd::new(op::SET_CURRENT_CHAR_WEAPON).i(pchar).i(held as i32).run();
                self.menu.notify(format!("{} ready", s.name));
                return;
            }
            A::WeaponsDelete(i) => {
                if i >= p.weapons.len() {
                    return;
                }
                format!("Deleted {}", p.weapons.remove(i).name)
            }
            A::OutfitSave(at) => {
                let mut look = self.appearance.clone();
                let mut base = "Outfit".to_string();
                if let Some(c) = &look.custom {
                    base = c.clone();
                } else if unsafe { game::model(me) } == 0 {
                    look.skin = CJ_SKIN;
                    look.cj_desc = read_clothes_desc(me);
                } else {
                    look.skin = unsafe { game::model(me) };
                    base = format!("Skin {}", look.skin);
                }
                match at {
                    Some(i) => {
                        let Some(o) = p.outfits.get_mut(i) else { return };
                        o.look = look;
                        format!("Updated {}", o.name)
                    }
                    None => {
                        let name = profiles::free_name(&base, base == "Outfit", p.outfits.iter().map(|s| s.name.as_str()));
                        p.outfits.push(Outfit { name: name.clone(), look });
                        format!("Saved {name}")
                    }
                }
            }
            A::OutfitUse(i) => {
                let Some(o) = p.outfits.get(i) else { return };
                if car.is_some() {
                    self.menu.notify("Get out of the vehicle first");
                    return;
                }
                if o.look.custom.as_deref().is_some_and(|c| custom_model(c).is_none()) {
                    self.menu.notify("That skin isn't installed");
                    return;
                }
                let name = o.name.clone();
                self.appearance = o.look.clone();
                let weapons = unsafe { game::weapons(me) };
                wear(&self.appearance);
                give_back_weapons(pchar, &weapons.0);
                *self.net.current_appearance.lock().unwrap() = Some(self.appearance.clone());
                self.net.send(ClientMsg::SetAppearance(self.appearance.clone()), true);
                self.menu.notify(format!("Wearing {name}"));
                return;
            }
            A::OutfitDelete(i) => {
                if i >= p.outfits.len() {
                    return;
                }
                format!("Deleted {}", p.outfits.remove(i).name)
            }
            _ => return,
        };
        let saved = profiles::save(p);
        self.menu.notify(if saved { done } else { "Couldn't save it".into() });
    }

    /// Called while the game draws its HUD.
    pub fn draw_menu(&mut self) {
        // (not over a pause or loading screen, when it isn't being updated)
        let live = self.menu_seen.is_some_and(|t| t.elapsed().as_millis() < 500);
        let view = live.then(|| self.menu.view());
        unsafe { self.menu_anim.draw(view) };
    }

    fn run_menu_action(&mut self, a: crate::menu::Action, pchar: Handle, me: usize, car: Option<Handle>) {
        use crate::menu::Action as A;
        let pos = unsafe { game::position(me) };
        let fwd = unsafe { game::forward(me) };
        match a {
            A::Heal => {
                Cmd::new(op::SET_CHAR_HEALTH).i(pchar).i(100).run();
                self.menu.notify("Healed");
            }
            A::Armour => {
                Cmd::new(op::ADD_ARMOUR_TO_CHAR).i(pchar).i(100).run();
                self.menu.notify("Armour added");
            }
            A::Money(n) => {
                Cmd::new(op::ADD_SCORE).i(0).i(n).run();
                self.menu.notify(format!("+${n}"));
            }
            A::GodMode(on) => {
                Cmd::new(op::SET_CHAR_PROOFS).i(pchar).b(on).b(on).b(on).b(on).b(on).run();
                self.menu.notify(if on { "God mode on" } else { "God mode off" });
            }
            A::Skin(id) => {
                if car.is_some() {
                    self.menu.notify("Get out of the vehicle first");
                    return;
                }
                self.appearance.skin = id;
                self.appearance.custom = None;
                apply_local_appearance(&self.appearance);
                { *self.net.current_appearance.lock().unwrap() = Some(self.appearance.clone()); self.net.send(ClientMsg::SetAppearance(self.appearance.clone()), true); }
                self.menu.notify("Skin changed");
            }
            A::Cloth { body_part, texture, model } => {
                if car.is_some() {
                    self.menu.notify("Get out of the vehicle first");
                    return;
                }
                self.appearance.skin = CJ_SKIN;
                self.appearance.custom = None;
                self.appearance.clothes.retain(|c| c.body_part != body_part);
                self.appearance.clothes.push(ClothingItem { body_part, texture, model });
                apply_local_appearance(&self.appearance);
                { *self.net.current_appearance.lock().unwrap() = Some(self.appearance.clone()); self.net.send(ClientMsg::SetAppearance(self.appearance.clone()), true); }
                self.menu.notify("Clothes changed");
            }
            A::ClothesReset => {
                if car.is_some() {
                    self.menu.notify("Get out of the vehicle first");
                    return;
                }
                self.appearance.skin = CJ_SKIN;
                self.appearance.custom = None;
                self.appearance.clothes = [(0, "vest", "vest"), (1, "player_face", "head"), (2, "jeansdenim", "jeans"), (3, "sneakerbincblk", "sneaker")]
                    .iter()
                    .map(|(p, t, m)| ClothingItem { body_part: *p, texture: t.to_string(), model: m.to_string() })
                    .collect();
                apply_local_appearance(&self.appearance);
                { *self.net.current_appearance.lock().unwrap() = Some(self.appearance.clone()); self.net.send(ClientMsg::SetAppearance(self.appearance.clone()), true); }
                self.menu.notify("Default clothes");
            }
            A::Weapon { ty, model } => {
                game::load_model(model);
                if ty == 39 {
                    game::load_model(364); // detonator
                }
                let ammo = if ty <= 15 { 1 } else { 500 };
                Cmd::new(op::GIVE_WEAPON_TO_CHAR).i(pchar).i(ty as i32).i(ammo).run();
                self.menu.notify("Weapon given");
            }
            A::RemoveWeapons => {
                Cmd::new(op::REMOVE_ALL_CHAR_WEAPONS).i(pchar).run();
                self.menu.notify("Weapons removed");
            }
            A::Vehicle(model) => self.spawn_car(me, car.is_some(), model, None, None),
            A::SpawnInside(on) => {
                self.shop.setup.inside = on;
                self.shop.setup.save();
                self.menu.notify(if on { "You'll be sitting in it" } else { "It'll be in front of you" });
            }
            A::SpawnReplace(on) => {
                self.shop.setup.replace = on;
                self.shop.setup.save();
                self.menu.notify(if on { "The last one goes when you spawn another" } else { "Spawned vehicles stay" });
            }
            A::Repair => match car {
                Some(h) => {
                    Cmd::new(op::FIX_CAR).i(h).run();
                    Cmd::new(op::SET_CAR_HEALTH).i(h).i(1000).run();
                    if let Some(p) = game::vehicle_ptr(h) {
                        unsafe { crate::mem::write::<f32>(p + game::VEH_DIRT, 0.0) };
                    }
                    self.menu.notify("Vehicle repaired");
                }
                None => self.menu.notify("You're not in a vehicle"),
            },
            A::Flip => match car.and_then(|h| game::vehicle_ptr(h).map(|p| (h, p))) {
                Some((h, ptr)) => {
                    let p = unsafe { game::position(ptr) };
                    let hd = unsafe { game::heading(ptr) };
                    Cmd::new(op::SET_CAR_COORDINATES).i(h).f(p.x).f(p.y).f(p.z + 1.0).run();
                    Cmd::new(op::SET_CAR_HEADING).i(h).f(deg(hd)).run();
                    self.menu.notify("Flipped");
                }
                None => self.menu.notify("You're not in a vehicle"),
            },
            A::Noop => {}
            A::GarageSave => {
                let Some(h) = car else { return };
                let Some(ptr) = game::vehicle_ptr(h) else { return };
                let model = unsafe { crate::mem::read::<u16>(ptr + game::ENT_MODEL) };
                let (tuning, colors) = match self.vehicle_id_by_handle(h).and_then(|id| self.vehicles.get(&id)) {
                    Some(v) => (v.tuning.clone(), v.colors),
                    None => (Default::default(), unsafe { [crate::mem::read(ptr + game::VEH_COLOR1), crate::mem::read(ptr + game::VEH_COLOR2)] }),
                };
                let (name, _) = self.model_info(model);
                let n = self.garage.iter().filter(|g| g.model == model).count() + 1;
                let label = if n > 1 { format!("{name} {n}") } else { name };
                self.garage = load_garage();
                self.garage.push(protocol::SavedVehicle { name: label.clone(), model, colors, tuning });
                save_garage(&self.garage);
                self.garage_page = None;
                self.menu.notify(format!("Saved {label}"));
            }
            A::GarageSpawn(i) => {
                let Some(g) = self.garage.get(i).cloned() else { return };
                self.spawn_car(me, car.is_some(), g.model, Some(g.colors), Some(g.tuning));
            }
            A::GarageDelete(i) => {
                let Some(g) = self.garage.get(i).cloned() else { return };
                // as it is on disk now: the launcher edits it too
                self.garage = load_garage();
                self.garage_page = None;
                if self.garage.get(i) == Some(&g) {
                    self.garage.remove(i);
                    save_garage(&self.garage);
                    self.garage_page = None;
                    self.menu.notify(format!("Deleted {}", g.name));
                }
            }
            A::HandlingPreset(_) | A::HandlingDrive(_) | A::HandlingMove(..) | A::HandlingReset => self.handling_action(a),
            A::WeaponsSave(_) | A::WeaponsUse(_) | A::WeaponsDelete(_) | A::OutfitSave(_) | A::OutfitUse(_) | A::OutfitDelete(_) => self.profile_action(a, pchar, me, car),
            A::Powers(on) => {
                self.powers.set_enabled(on);
                self.menu.notify(if on { "Powers ON: keys 1-4" } else { "Super powers off" });
            }
            A::CustomSkin(name) => {
                if car.is_some() {
                    self.menu.notify("Get out of the vehicle first");
                    return;
                }
                if custom_model(&name).is_none() {
                    self.menu.notify("Couldn't load that skin");
                    return;
                }
                self.appearance.custom = Some(name);
                apply_local_appearance(&self.appearance);
                { *self.net.current_appearance.lock().unwrap() = Some(self.appearance.clone()); self.net.send(ClientMsg::SetAppearance(self.appearance.clone()), true); }
                self.menu.notify("Custom skin on");
            }
            A::Part(_) | A::RemoveCategory(_) | A::Paintjob(_) | A::Colour { .. } | A::WheelColour(_) | A::WheelFit(..) | A::RandomColours | A::Engine(_) | A::Brakes(_) | A::BulletproofTyres(_) | A::CarArmour(_) | A::TuneReset => {
                self.tune_action(a, car);
            }
            A::Ped { model, bodyguard } => {
                if game::ped_slots_free() < PED_POOL_RESERVE {
                    self.menu.notify("Too many people around - try later");
                    return;
                }
                game::load_model(model);
                let side = Vec3::new(fwd.y, -fwd.x, 0.0);
                let at = pos + Vec3::new(fwd.x, fwd.y, 0.0) * 3.0 + side * 1.5;
                // Grove (gang2) for bodyguards so they're friendly; civilians otherwise.
                let ped_type = if bodyguard { 8 } else { game::PEDTYPE_CIVMALE };
                let h = Cmd::new(op::CREATE_CHAR).i(ped_type).i(model as i32).f(at.x).f(at.y).f(at.z).out(0).run().handle(0);
                if ped_valid(Some(h)).is_none() {
                    self.menu.notify("Couldn't spawn that ped");
                    return;
                }
                if bodyguard {
                    game::load_model(355);
                    Cmd::new(op::GIVE_WEAPON_TO_CHAR).i(h).i(30).i(500).run();
                    let group = Cmd::new(op::GET_PLAYER_GROUP).i(0).out(0).run().handle(0);
                    Cmd::new(op::SET_GROUP_MEMBER).i(group).i(h).run();
                }
                self.menu_peds.push(h);
                self.menu_ped_info.insert(h, (self.next_owned_id, model));
                self.next_owned_id = self.next_owned_id.wrapping_add(1).max(1);
                self.menu.notify(if bodyguard { "Bodyguard joined" } else { "Ped spawned" });
            }
            A::SaveGame => {
                let msg = self.try_save(game::player_char(), car.is_some());
                self.menu.notify(msg);
            }
            A::Time(h) => {
                Cmd::new(op::SET_TIME_OF_DAY).i(h as i32).i(0).run();
                self.net.send(ClientMsg::SetWorld { hour: Some(h), weather: None }, true);
                self.menu.notify("Time set for everyone");
            }
            A::Weather(w) => {
                Cmd::new(op::FORCE_WEATHER_NOW).i(w as i32).run();
                self.net.send(ClientMsg::SetWorld { hour: None, weather: Some(w) }, true);
                self.menu.notify("Weather set for everyone");
            }
        }
    }

    // ------------------------------------------------------------- messages

    fn handle(&mut self, m: ServerMsg) {
        match m {
            ServerMsg::Welcome { your_id, server_name, master, spawn } => {
                crate::log!("welcome: id {your_id} on '{server_name}' (master: {master})");
                let reconnect = self.my_id.is_some();
                self.relink_story();
                self.forget_shop();
                self.my_id = Some(your_id);
                self.spawn = Some(spawn);
                if reconnect {
                    // Fresh session: drop everything from the old one, but don't move the player.
                    crate::log!("reconnected: resetting world state");
                    for rp in self.players.values_mut() {
                        destroy_remote_ped(rp);
                    }
                    self.players.clear();
                    let ids: Vec<VehicleId> = self.vehicles.keys().copied().collect();
                    for id in ids {
                        self.remove_vehicle(id);
                    }
                    for (_, mut p) in self.net_peds.drain() {
                        delete_net_ped(&mut p);
                    }
                    self.my_seat = None;
                    self.entering = None;
                    self.pending_req = None;
                    self.mission = None;
                    self.clear_markers();
                    { *self.net.current_appearance.lock().unwrap() = Some(self.appearance.clone()); self.net.send(ClientMsg::SetAppearance(self.appearance.clone()), true); }
                } else {
                    self.spawned = false;
                }
                game::help_message(&format!("Connected to {server_name}. Tap F: get in. Hold F: hijack the driver. J: change seats."));
            }
            ServerMsg::Rejected { reason } => {
                crate::log!("rejected: {reason}");
                game::help_message(&format!("SA Co-op: {reason}"));
            }
            ServerMsg::PlayerJoined { id, name, appearance } => {
                let now = Instant::now();
                self.players.insert(
                    id,
                    RemotePlayer {
                        heard: Instant::now(),
                        far_pos: None,
                        far_blip: None,
                        weapon: 0,
                        combat_time: Instant::now(),
                        combo: 0,
                        was_firing: false,
                        generic_cj: false,
                        timeline: Timeline::new(),
                        car_combat: None,
                        driveby_time: now - Duration::from_secs(10),
                        act: 0,
                        proj_time: now - Duration::from_secs(60),
                        name,
                        appearance,
                        ped: None,
                        blip: None,
                        state: OnFootState::default(),
                        has_state: false,
                        state_time: now,
                        task_target: Vec3::ZERO,
                        task_mode: 0,
                        task_dir: Vec3::ZERO,
                        pace: MoveState::Still,
                        steered: Instant::now(),
                        task_time: now,
                        crouched: false,
                        seat: None,
                        seat_task: None,
                        climbing: Instant::now(),
                        leave_task: None,
                    },
                );
            }
            ServerMsg::PlayerLeft { id } => {
                if let Some(mut rp) = self.players.remove(&id) {
                    destroy_remote_ped(&mut rp);
                }
                for ((o, _), e) in self.owned.iter_mut() {
                    if *o == id {
                        e.time = Instant::now() - Duration::from_secs(60);
                    }
                }
            }
            ServerMsg::PlayerAppearance { id, appearance } => {
                if let Some(rp) = self.players.get_mut(&id) {
                    rp.appearance = appearance;
                    destroy_remote_ped(rp); // respawned next frame with the new model
                }
            }
            ServerMsg::PlayerOnFoot { id, state } => {
                if let Some(rp) = self.players.get_mut(&id) {
                    rp.heard = Instant::now();
                    if state.t != 0 {
                        rp.timeline.push(state.t, now_ms(), state);
                    }
                    if !rp.has_state || state.t == 0 {
                        rp.state = state;
                        rp.state_time = Instant::now();
                    }
                    rp.has_state = true;
                }
            }
            ServerMsg::Vehicles(states) => {
                let my_vehicle = self.my_driven_vehicle();
                for s in states {
                    if Some(s.id) == my_vehicle {
                        continue;
                    }
                    let me = self.my_id;
                    if let Some(v) = self.vehicles.get_mut(&s.id) {
                        v.heard = Instant::now();
                        if v.owner.is_some() && v.owner == me && !matches!(v.driver, Some(Occupant::Player(_))) {
                            continue; // we simulate it: ignore our own echoes / stale copies
                        }
                        let src = state_source(v, me);
                        if s.t != 0 && src.is_some() {
                            if v.timeline_driver != src {
                                v.timeline.clear();
                                v.timeline_driver = src;
                            }
                            v.timeline.push(s.t, now_ms(), s);
                            if v.timeline.newest_age(now_ms()).is_none() {
                                v.target = s;
                                v.target_time = Instant::now();
                            }
                        } else {
                            v.target = s;
                            v.target_time = Instant::now();
                            v.new_rotation = true;
                        }
                    }
                }
            }
            ServerMsg::VehicleSpawned(info) => self.on_vehicle_info(info),
            ServerMsg::VehicleOwner { id, owner } => {
                let me = self.my_id;
                if let Some(v) = self.vehicles.get_mut(&id) {
                    v.owner = owner;
                    v.timeline.clear();
                    v.timeline_driver = None;
                    if owner.is_some() && owner == me {
                        // ours to simulate now: normal physics, no remote control
                        if let Some((_, ptr)) = veh_valid(v.handle) {
                            if unsafe { game::status(ptr) } == game::STATUS_PLAYER_REMOTE && !matches!(v.driver, Some(Occupant::Player(_))) {
                                unsafe { game::set_status(ptr, game::STATUS_ABANDONED) };
                            }
                        }
                    }
                }
            }
            ServerMsg::PlayerHit { from, damage, .. } => {
                self.hits_in.push((from, damage));
            }
            ServerMsg::VehicleDamage { vehicle, damage } => {
                if let Some((_, vp)) = veh_valid(self.vehicles.get(&vehicle).and_then(|v| v.handle)) {
                    unsafe {
                        let hp: f32 = crate::mem::read(vp + game::VEH_HEALTH);
                        crate::mem::write::<f32>(vp + game::VEH_HEALTH, (hp - damage).max(0.0));
                    }
                }
            }
            ServerMsg::PlayerProjectile { id, weapon, pos, dir } => {
                if let Some(rp) = self.players.get_mut(&id) {
                    rp.proj_time = Instant::now();
                    if let Some((_, pp)) = ped_valid(rp.ped) {
                        let ok = game::add_projectile(pp, weapon, pos, dir);
                        crate::log!("projectile from {id}: weapon {weapon} -> {ok}");
                    }
                }
            }
            ServerMsg::PlayerWanted { id, level } => {
                let before = self.wanted_seen.insert(id, level).unwrap_or(0);
                let mine = Cmd::new(op::STORE_WANTED_LEVEL).i(0).out(0).run().handle(0).max(0) as u8;
                let near = self.players.get(&id).and_then(|rp| ped_valid(rp.ped)).is_some();
                // only a rise spreads (so a player who loses the cops isn't dragged back)
                if near && level > before && level > mine {
                    Cmd::new(op::ALTER_WANTED_LEVEL_NO_DROP).i(0).i(level as i32).run();
                    self.wanted_sent = level;
                }
            }
            ServerMsg::World { hour, minute, weather } => {
                if let Some(h) = hour {
                    let r = Cmd::new(op::GET_TIME_OF_DAY).out(0).out(1).run();
                    let (lh, lm) = (r.handle(0), r.handle(1));
                    let diff = ((h as i32 * 60 + minute as i32) - (lh * 60 + lm)).rem_euclid(1440);
                    if diff.min(1440 - diff) > 3 {
                        Cmd::new(op::SET_TIME_OF_DAY).i(h as i32).i(minute as i32).run();
                    }
                }
                if let Some(w) = weather {
                    let cur = unsafe { crate::mem::read::<i16>(game::WEATHER_NEW) };
                    if cur != w as i16 {
                        Cmd::new(op::FORCE_WEATHER_NOW).i(w as i32).run();
                    }
                }
            }
            ServerMsg::Roster { seats, vehicles } => self.repair(seats, vehicles),
            ServerMsg::PlayerCarCombat { id, weapon, firing, aim } => {
                if let Some(rp) = self.players.get_mut(&id) {
                    rp.car_combat = Some((weapon, firing, aim, Instant::now()));
                }
            }
            ServerMsg::OwnedPeds { owner, peds } => {
                let now = Instant::now();
                for p in &peds {
                    let e = self.owned.entry((owner, p.id)).or_insert_with(|| OwnedLocal::new(*p));
                    e.state = *p;
                    e.time = now;
                }
                // ones the owner no longer lists are gone
                for ((o, id), e) in self.owned.iter_mut() {
                    if *o == owner && !e.state.story && !peds.iter().any(|p| p.id == *id) {
                        e.time = now - Duration::from_secs(60);
                    }
                }
            }
            ServerMsg::PowerBlast { id: _, from, to, charge } => {
                self.powers.remote_blast(from, to, charge);
            }
            ServerMsg::PlayerPositions(list) => {
                for (id, pos) in list {
                    if let Some(rp) = self.players.get_mut(&id) {
                        rp.far_pos = Some(pos);
                    }
                }
            }
            ServerMsg::VehicleTuned { id, colors, tuning } => {
                if let Some(v) = self.vehicles.get_mut(&id) {
                    v.colors = colors;
                    v.tuning = tuning;
                }
            }
            ServerMsg::VehicleRemoved { id } => self.remove_vehicle(id),
            ServerMsg::Spawned { id } => self.on_spawned(id),
            ServerMsg::ModShop { id, view } => self.on_mod_shop(id, view),
            ServerMsg::Garages { id, doors } => self.on_garages(id, doors),
            ServerMsg::Occupancy { vehicle, driver, passengers } => self.on_occupancy(vehicle, driver, passengers),
            ServerMsg::EnterGranted { vehicle, seat, jacking } => {
                crate::log!("enter granted: vehicle {vehicle} {seat:?} jacking {jacking:?}");
                if let Some((_, Some(local))) = self.pending_req.take() {
                    self.adopt_local_car(vehicle, local);
                }
                self.pending_req = None;
                self.my_seat = Some((vehicle, seat));
                self.entering = Some((vehicle, seat, Instant::now(), false));
                self.enter_jacking = jacking.is_some();
                self.enter_warped = false;
                self.enter_sure = false;
                self.enter_tried = Instant::now() - Duration::from_secs(10);
                self.enter_inside = game::player_ped().and_then(|me| self.seat_of_ped(me)).is_some_and(|(v, _)| v == vehicle);
                self.hijack = (jacking.is_some() && !self.enter_inside)
                    .then(|| self.vehicles.get(&vehicle).and_then(|v| veh_valid(v.handle)).map_or(0, |(_, vp)| unsafe { crate::mem::read(vp + game::VEH_DRIVER) }));
            }
            ServerMsg::EnterDenied { reason } => {
                self.pending_req = None;
                game::help_message(&reason);
            }
            ServerMsg::Ejected { vehicle, by } => {
                let who = self.players.get(&by).map(|p| p.name.clone()).unwrap_or_else(|| "Someone".into());
                game::help_message(&format!("{who} hijacked your ride!"));
                self.my_seat = None;
                self.entering = None;
                // Someone riding with us pushes us out at once; from outside, they
                // come and drag us out.
                let rode_along = self.players.get(&by).is_some_and(|p| {
                    p.seat.is_some_and(|(v, _)| v == vehicle) || p.ped.and_then(game::ped_ptr).and_then(|p| self.seat_of_ped(p)).is_some_and(|(v, _)| v == vehicle)
                });
                let since = if rode_along { Duration::from_secs(5) } else { Duration::ZERO };
                self.ejected = Some((Instant::now() - since, vehicle));
            }
            ServerMsg::Traffic(cars) => {
                let now = Instant::now();
                for c in cars {
                    let v = self.vehicles.entry(c.id).or_insert_with(|| NetVehicle {
                        model: c.model,
                        colors: c.colors,
                        traffic: true,
                        handle: None,
                        npc: None,
                        target: VehicleState { id: c.id, pos: c.pos, health: 1000.0, ..Default::default() },
                        target_time: now,
                        new_rotation: false,
                        off_since: None,
                        heading: c.heading,
                        speed: c.speed,
                        driver_model: c.driver_model,
                        driver: Some(Occupant::Npc),
                        passengers: vec![],
                        ai_time: now - Duration::from_secs(10),
                        ai_target: Vec3::ZERO,
            given: None,
            knocked: None,
            told: Instant::now(),
            health: 1000.0,
            heard: Instant::now(),
            stuck: None,
            held_told: Instant::now(),
            astray: 0.0,
            bike_wheels: None,
                waypoints: vec![],
                tuning: Default::default(),
                applied: None,
                spawned_by_us: false,
                timeline: Timeline::new(),
                timeline_driver: None,
                owner: None,
                last_sync: Instant::now(),
                    });
                    if v.traffic {
                        v.target.pos = c.pos;
                        v.heading = c.heading;
                        v.speed = c.speed;
                        v.target_time = now;
                        v.waypoints = c.waypoints;
                    }
                }
            }
            ServerMsg::Peds(list) => {
                let now = Instant::now();
                for p in list {
                    let e = self.net_peds.entry(p.id).or_insert_with(|| NetPedLocal {
                        state: p,
                        time: now,
                        handle: None,
                        task_time: now - Duration::from_secs(10),
                        task_target: Vec3::ZERO,
                        reported: false,
                    });
                    let was_dead = e.state.dead;
                    e.state = p;
                    e.state.dead |= was_dead;
                    e.time = now;
                }
            }
            ServerMsg::PedsRemoved(ids) => {
                for id in ids {
                    if let Some(mut p) = self.net_peds.remove(&id) {
                        delete_net_ped(&mut p);
                    }
                }
            }
            ServerMsg::PedKilled { id } => {
                if let Some(p) = self.net_peds.get_mut(&id) {
                    p.state.dead = true;
                }
            }
            ServerMsg::TrafficRemoved(ids) => {
                for id in ids {
                    self.remove_vehicle(id);
                }
            }
            ServerMsg::MissionMarkers(list) => {
                self.clear_markers();
                self.markers = list.into_iter().map(|m| (m, None, None)).collect();
                self.markers_dirty = true;
            }
            ServerMsg::Mission(view) => self.on_mission_view(view),
            ServerMsg::MissionPassed { title, reward } => {
                Cmd::new(op::ADD_SCORE).i(0).i(reward).run();
                game::help_message(&format!("MISSION PASSED! {title}  +${reward}"));
            }
            ServerMsg::MissionFailed { title, reason } => {
                game::help_message(&format!("MISSION FAILED: {title} ({reason})"));
            }
            ServerMsg::Chat { from, text } => {
                let who = from.and_then(|id| self.players.get(&id).map(|p| p.name.clone()));
                let line = match who {
                    Some(n) => format!("{n}: {text}"),
                    None => text,
                };
                crate::log!("[chat] {line}");
                self.chat_log.push_back(line.clone());
                while self.chat_log.len() > 5 {
                    self.chat_log.pop_front();
                }
                if self.chat.is_none() && !self.menu.open {
                    game::help_message(&line);
                }
            }
            ServerMsg::StoryHost { id } => self.on_story_host(id),
            ServerMsg::StoryState(s) => self.on_story_state(s),
            ServerMsg::StoryEvent { run, n, event } => self.on_story_event(run, n, event),
            ServerMsg::StoryPeds { owner, alive, peds } => self.on_story_peds(owner, alive, peds),
            ServerMsg::OwnedPedHit { id, damage } => self.on_ped_hit(id, damage),
            ServerMsg::VehicleShared { tag, info } => self.on_vehicle_shared(tag, info),
            ServerMsg::Info(_) | ServerMsg::Pong { .. } => {}
        }
    }

    fn on_vehicle_info(&mut self, info: VehicleInfo) {
        if let Some(v) = self.vehicles.get_mut(&info.id) {
            let was_traffic = v.traffic;
            v.traffic = info.traffic;
            v.driver = info.driver;
            v.passengers = info.passengers.clone();
            v.tuning = info.tuning.clone();
            v.colors = info.colors;
            if was_traffic && !info.traffic {
                if let Some((h, ptr)) = veh_valid(v.handle) {
                    // Stop the NPC's driving AI so the car waits for its new driver.
                    let p = unsafe { game::position(ptr) };
                    Cmd::new(op::SET_CAR_CRUISE_SPEED).i(h).f(0.0).run();
                    Cmd::new(op::CAR_GOTO_COORDINATES).i(h).f(p.x).f(p.y).f(p.z).run();
                }
                // A player took the wheel. Let the native jack animation throw the
                // NPC out if the hijacker is right there, otherwise remove it.
                if let Some((h, _)) = ped_valid(v.npc.take()) {
                    let hijacker_near = match info.driver {
                        Some(Occupant::Player(p)) if Some(p) == self.my_id => true,
                        Some(Occupant::Player(p)) => self
                            .players
                            .get(&p)
                            .and_then(|rp| ped_valid(rp.ped))
                            .zip(veh_valid(v.handle))
                            .is_some_and(|((_, pp), (_, vp))| unsafe { game::position(pp).distance(game::position(vp)) } < 10.0),
                        _ => false,
                    };
                    if hijacker_near {
                        self.doomed_npcs.push((h, Instant::now()));
                    } else {
                        Cmd::new(op::DELETE_CHAR).i(h).run();
                    }
                }
            }
            return;
        }
        let mut handle = None;
        if let Some((_, Some(local))) = &self.pending_req {
            if local.model == info.model && local.pos.distance(info.state.pos) < 5.0 {
                handle = Some(local.handle);
            }
        }
        // Someone registered a parked car that also exists in our world: reuse ours.
        if handle.is_none() && !info.traffic {
            handle = find_local_vehicle(info.model, info.state.pos, &self.vehicles);
        }
        self.vehicles.insert(
            info.id,
            NetVehicle {
                model: info.model,
                colors: info.colors,
                traffic: info.traffic,
                handle,
                npc: None,
                target: info.state,
                target_time: Instant::now(),
                new_rotation: true,
                off_since: None,
                heading: heading_from_dir(info.state.forward.x, info.state.forward.y),
                speed: 0.0,
                driver_model: 7,
                driver: info.driver,
                passengers: info.passengers,
                ai_time: Instant::now(),
                ai_target: Vec3::ZERO,
            given: None,
            knocked: None,
            told: Instant::now(),
            health: 1000.0,
            heard: Instant::now(),
            stuck: None,
            held_told: Instant::now(),
            astray: 0.0,
            bike_wheels: None,
                waypoints: vec![],
                tuning: info.tuning.clone(),
                applied: None,
                spawned_by_us: false,
                timeline: Timeline::new(),
                timeline_driver: None,
                owner: None,
                last_sync: Instant::now(),
            },
        );
    }

    fn adopt_local_car(&mut self, vid: VehicleId, local: LocalCar) {
        let v = self.vehicles.entry(vid).or_insert_with(|| NetVehicle {
            model: local.model,
            colors: [0, 0],
            traffic: false,
            handle: None,
            npc: None,
            target: VehicleState { id: vid, pos: local.pos, health: 1000.0, ..Default::default() },
            target_time: Instant::now(),
            new_rotation: false,
            off_since: None,
            heading: 0.0,
            speed: 0.0,
            driver_model: 7,
            driver: None,
            passengers: vec![],
            ai_time: Instant::now(),
            ai_target: Vec3::ZERO,
            given: None,
            knocked: None,
            told: Instant::now(),
            health: 1000.0,
            heard: Instant::now(),
            stuck: None,
            held_told: Instant::now(),
            astray: 0.0,
            bike_wheels: None,
                waypoints: vec![],
                tuning: Default::default(),
                applied: None,
                spawned_by_us: false,
                timeline: Timeline::new(),
                timeline_driver: None,
                owner: None,
                last_sync: Instant::now(),
        });
        if v.handle.is_none() {
            v.handle = Some(local.handle);
        }
    }

    fn on_occupancy(&mut self, vid: VehicleId, driver: Option<Occupant>, passengers: Vec<Option<Occupant>>) {
        if let Some(v) = self.vehicles.get_mut(&vid) {
            v.driver = driver;
            v.passengers = passengers.clone();
        }
        let seat_of = |pid: PlayerId| -> Option<Seat> {
            if driver == Some(Occupant::Player(pid)) {
                return Some(Seat::Driver);
            }
            passengers.iter().position(|s| *s == Some(Occupant::Player(pid))).map(|i| Seat::Passenger(i as u8))
        };
        for (pid, rp) in self.players.iter_mut() {
            match seat_of(*pid) {
                Some(seat) => {
                    if rp.seat != Some((vid, seat)) {
                        rp.seat = Some((vid, seat));
                        rp.seat_task = None;
                    }
                }
                None => {
                    if rp.seat.map(|(v, _)| v) == Some(vid) {
                        rp.seat = None;
                        rp.leave_task = None;
                        stay_put(rp);
                    }
                }
            }
        }
        if let Some(me) = self.my_id {
            // (a hijack that's still to happen isn't in there)
            if self.hijack.is_none() && self.my_seat.map(|(v, _)| v) == Some(vid) && seat_of(me).is_none() {
                self.my_seat = None;
                self.entering = None;
            }
        }
    }

    fn on_mission_view(&mut self, view: Option<MissionView>) {
        let new_target = view.as_ref().and_then(|v| v.target.map(|t| (t, v.radius)));
        let old_target = self.mission_blip.as_ref().map(|(_, _, p)| *p);
        // Moving targets (a mission car) only re-blip after moving a few metres.
        let moved = match (new_target, old_target) {
            (Some((n, _)), Some(o)) => n.distance(o) > 5.0,
            (None, None) => false,
            _ => true,
        };
        if moved {
            if let Some((b, s, _)) = self.mission_blip.take() {
                Cmd::new(op::REMOVE_BLIP).i(b).run();
                if let Some(s) = s {
                    Cmd::new(op::REMOVE_SPHERE).i(s).run();
                }
            }
            if let Some((t, r)) = new_target {
                let b = Cmd::new(op::ADD_BLIP_FOR_COORD).f(t.x).f(t.y).f(t.z).out(0).run().handle(0);
                let s = (r >= 1.0).then(|| Cmd::new(op::ADD_SPHERE).f(t.x).f(t.y).f(t.z).f(r.min(8.0)).out(0).run().handle(0));
                self.mission_blip = Some((b, s, t));
            }
        }
        let changed = match (&self.mission, &view) {
            (Some(a), Some(b)) => a.step != b.step || a.id != b.id,
            (None, Some(_)) => true,
            _ => false,
        };
        if let (true, Some(v)) = (changed, &view) {
            game::help_message(&format!("{} ({}/{}): {}", v.title, v.step, v.steps, v.objective));
        } else if let Some(v) = &view {
            if let Some(s) = v.seconds_left {
                if s > 0 && (s <= 10 || s % 30 == 0) && self.mission.as_ref().and_then(|m| m.seconds_left) != Some(s) {
                    game::help_message(&format!("{}: {}s left", v.objective, s));
                }
            }
        }
        self.mission = view;
    }

    // ----------------------------------------------------------- local side

    fn first_spawn(&mut self, pchar: Handle) {
        self.spawned = true;
        apply_local_appearance(&self.appearance);
        // Stay where the save game put us. Teleporting to the server's spawn
        // point used to leave a save that starts in a safehouse interior
        // "indoors" at street coordinates: an empty grey void.
        let _ = (pchar, self.spawn);
        crate::log!("spawned locally with skin {}", self.appearance.skin);
    }

    /// (model name, kind) of a vehicle model, from vehicles.ide.
    fn model_info(&self, model: u16) -> (String, String) {
        self.vehicle_models.get(&model).cloned().unwrap_or_else(|| (format!("model {model}"), "car".into()))
    }

    fn refresh_tuning_page(&mut self, car: Option<Handle>) {
        if !self.menu.open {
            return;
        }
        let key = car.and_then(|h| {
            let ptr = game::vehicle_ptr(h)?;
            let vid = self.vehicle_id_by_handle(h);
            let (tuning, colors) = match vid.and_then(|id| self.vehicles.get(&id)) {
                Some(v) => (v.tuning.clone(), v.colors),
                None => (Default::default(), unsafe { [crate::mem::read(ptr + game::VEH_COLOR1), crate::mem::read(ptr + game::VEH_COLOR2)] }),
            };
            let jobs = Cmd::new(op::GET_NUM_AVAILABLE_PAINTJOBS).i(h).out(0).run().vars[0].clamp(0, 8) as u8;
            Some((h, tuning, colors, jobs))
        });
        if key == self.tune_page {
            return;
        }
        let items = match &key {
            None => crate::menu::tuning_items(None),
            Some((h, tuning, colors, jobs)) => {
                let model = game::vehicle_ptr(*h).map(|p| unsafe { crate::mem::read::<u16>(p + game::ENT_MODEL) }).unwrap_or(0);
                let (name, kind) = self.model_info(model);
                let view = crate::menu::TuneView {
                    car_label: name.clone(),
                    parts: self.tuning_data.parts_for_kind(&name, &kind),
                    colours: &self.tuning_data.colours,
                    paintjobs: *jobs,
                    wheels: match kind.as_str() {
                        "car" | "mtruck" | "quad" => 3,
                        "bike" | "bmx" => 2,
                        _ => 0,
                    },
                    tuning,
                    colors: *colors,
                };
                crate::menu::tuning_items(Some(&view))
            }
        };
        self.menu.set_tuning(items);
        self.tune_page = key;
    }

    fn tune_action(&mut self, a: crate::menu::Action, car: Option<Handle>) {
        use crate::menu::Action as A;
        let Some(h) = car else {
            self.menu.notify("Get in a vehicle first");
            return;
        };
        let Some(ptr) = game::vehicle_ptr(h) else { return };
        let Some(vid) = self.vehicle_id_by_handle(h) else {
            self.menu.notify("Vehicle not synced yet - try again");
            return;
        };
        let data = &self.tuning_data;
        let Some(v) = self.vehicles.get_mut(&vid) else { return };
        let mut t = v.tuning.clone();
        let mut colors = v.colors;
        let msg: String = match a {
            A::Part(id) => {
                if t.parts.contains(&id) {
                    t.parts.retain(|p| *p != id);
                    "Part removed".into()
                } else {
                    data.install(&mut t.parts, id);
                    format!("Installed {}", data.part(id).map(|p| p.label.as_str()).unwrap_or("part"))
                }
            }
            A::RemoveCategory(cat) => {
                t.parts.retain(|p| data.part(*p).map(|q| q.category) != Some(cat));
                format!("Removed {}", cat.to_ascii_lowercase())
            }
            A::Paintjob(j) => {
                t.paintjob = j;
                if j.is_some() { "Paint job applied".into() } else { "Paint job removed".into() }
            }
            A::Colour { slot, index } => {
                colors[slot as usize] = index;
                "Colour changed".into()
            }
            A::WheelColour(c) => {
                t.wheel_colour = c;
                if c.is_some() { "Wheel colour changed".into() } else { "Stock wheels".into() }
            }
            A::WheelFit(i, way) => {
                let mut f = t.fit();
                let Some((name, unit, lo, hi)) = protocol::WHEEL_FIT.get(i) else { return };
                f[i] = match way {
                    Some(up) => f[i].saturating_add(if up { 1 } else { -1 }).clamp(*lo, *hi),
                    None => 0,
                };
                t.set_fit(f);
                format!("{name} {:+}{unit}", f[i])
            }
            A::RandomColours => {
                let n = data.colours.len().max(2) as u32;
                let r = Instant::now().elapsed().as_nanos() as u32 ^ (unsafe { game::position(ptr) }.x.to_bits());
                colors = [(r % n) as u8, ((r / 7 + 31) % n) as u8];
                t.paintjob = None;
                "Random colours".into()
            }
            A::Engine(n) => {
                t.engine = n;
                if n == 0 { "Stock engine".into() } else { format!("Engine stage {n}") }
            }
            A::Brakes(n) => {
                t.brakes = n;
                if n == 0 { "Stock brakes".into() } else { format!("Brakes stage {n}") }
            }
            A::BulletproofTyres(on) => {
                t.bulletproof_tyres = on;
                if on { "Bulletproof tyres".into() } else { "Normal tyres".into() }
            }
            A::CarArmour(on) => {
                t.armour = on;
                if on { "Armour on".into() } else { "Armour off".into() }
            }
            A::TuneReset => {
                t = Default::default();
                "Tuning reset".into()
            }
            _ => return,
        };
        v.tuning = t.clone();
        v.colors = colors;
        self.net.send(ClientMsg::TuneVehicle { id: vid, colors, tuning: t }, true);
        self.menu.notify(msg);
    }

    /// Send our real CJ outfit (shop clothes, haircut, tattoos, fat/muscle)
    /// whenever it changes, so others build exactly the same CJ.
    fn check_outfit(&mut self, me: usize) {
        if self.last_desc_check.elapsed() < Duration::from_secs(2) {
            return;
        }
        self.last_desc_check = Instant::now();
        if unsafe { game::model(me) } != 0 || self.appearance.custom.is_some() {
            return;
        }
        let Some(desc) = read_clothes_desc(me) else { return };
        if self.appearance.cj_desc.as_ref() == Some(&desc) && self.appearance.skin == CJ_SKIN {
            return;
        }
        self.appearance.skin = CJ_SKIN;
        self.appearance.cj_desc = Some(desc);
        crate::log!("outfit changed; sending it");
        *self.net.current_appearance.lock().unwrap() = Some(self.appearance.clone());
        self.net.send(ClientMsg::SetAppearance(self.appearance.clone()), true);
    }

    /// Our bodyguards / spawned people, for the other players' screens.
    fn send_owned_peds(&mut self) {
        if self.last_owned_send.elapsed() < Duration::from_millis(120) {
            return;
        }
        self.last_owned_send = Instant::now();
        let mut list = vec![];
        for &h in &self.menu_peds {
            let Some((_, ptr)) = ped_valid(Some(h)) else { continue };
            let Some(&(id, model)) = self.menu_ped_info.get(&h) else { continue };
            unsafe {
                let weapon = Cmd::new(op::GET_CURRENT_CHAR_WEAPON).i(h).out(0).run().handle(0).clamp(0, 46) as u8;
                let firing = game::active_weapon(ptr).0 == 1;
                let f = game::forward(ptr);
                let pos = game::position(ptr);
                list.push(protocol::OwnedPed {
                    id,
                    model,
                    special: 0,
                    pos,
                    vel: game::velocity(ptr),
                    heading: game::heading(ptr),
                    weapon,
                    firing,
                    aim: pos + Vec3::new(f.x, f.y, 0.0) * 20.0,
                    dead: Cmd::new(op::IS_CHAR_DEAD).i(h).run().cond,
                    story: false,
                    seat: None,
                });
            }
        }
        self.menu_ped_info.retain(|h, _| self.menu_peds.contains(h));
        if !list.is_empty() || self.last_owned_count > 0 {
            self.net.send(ClientMsg::OwnedPeds(list.clone()), false);
        }
        self.last_owned_count = list.len();
    }

    /// Show other players' bodyguards / spawned people.
    fn update_owned_peds(&mut self, my_pos: Vec3) {
        self.owned.retain(|_, o| {
            if o.time.elapsed() > Duration::from_secs(3) {
                if let Some((h, _)) = ped_valid(o.handle.take()) {
                    Cmd::new(op::DELETE_CHAR).i(h).run();
                }
                return false;
            }
            true
        });
        let mut hits = self.ped_hits();
        let me = game::player_ped().unwrap_or(0);
        let my_car = if me != 0 { unsafe { crate::mem::read::<usize>(me + game::PED_VEHICLE) } } else { 0 };
        for o in self.owned.values_mut() {
            let s = o.state;
            let dist = s.pos.distance(my_pos);
            let Some((h, ptr)) = ped_valid(o.handle) else {
                o.handle = None;
                if !s.dead && dist < 200.0 && game::ped_slots_free() > PED_POOL_RESERVE {
                    let model = if s.special != 0 { story_character(s.special).unwrap_or(CJ_STAND_IN) } else { s.model };
                    if !game::request_model(model) {
                        continue;
                    }
                    let c = Cmd::new(op::CREATE_CHAR).i(8).i(model as i32).f(s.pos.x).f(s.pos.y).f(s.pos.z - 1.0).out(0).run().handle(0);
                    if let Some((c, _)) = ped_valid(Some(c)) {
                        // damage is decided on the owner's game
                        if s.story {
                            // ... but it lands here, to be counted and passed on
                            Cmd::new(op::SET_CHAR_PROOFS).i(c).b(false).b(true).b(false).b(true).b(false).run();
                            Cmd::new(op::SET_CHAR_SUFFERS_CRITICAL_HITS).i(c).b(false).run();
                            if let Some(p) = game::ped_ptr(c) {
                                unsafe {
                                    crate::mem::write::<f32>(p + game::PED_MAX_HEALTH, STANDIN_HEALTH);
                                    crate::mem::write::<f32>(p + game::PED_HEALTH, STANDIN_HEALTH);
                                }
                            }
                        } else {
                            Cmd::new(op::SET_CHAR_PROOFS).i(c).b(true).b(true).b(true).b(true).b(true).run();
                        }
                        Cmd::new(op::SET_CHAR_HEADING).i(c).f(deg(s.heading)).run();
                        game::no_reactions(c);
                        o.handle = Some(c);
                        o.weapon = 0;
                    }
                    game::release_model(model);
                }
                continue;
            };
            if dist > 230.0 {
                Cmd::new(op::DELETE_CHAR).i(h).run();
                o.handle = None;
                continue;
            }
            if s.dead {
                if !Cmd::new(op::IS_CHAR_DEAD).i(h).run().cond {
                    Cmd::new(op::SET_CHAR_PROOFS).i(h).b(false).b(false).b(false).b(false).b(false).run();
                    Cmd::new(op::SET_CHAR_HEALTH).i(h).i(0).run();
                }
                continue;
            }
            if s.story {
                Self::note_ped_hit(&mut hits, s.id, ptr, me, my_car);
                let in_car = Cmd::new(op::IS_CHAR_IN_ANY_CAR).i(h).run().cond;
                match s.seat.map(|(id, seat)| (self.vehicles.get(&id).and_then(|v| veh_valid(v.handle)), seat)) {
                    Some((Some((car, vp)), seat)) => {
                        let at = match seat {
                            Seat::Driver => game::VEH_DRIVER,
                            Seat::Passenger(i) => game::VEH_PASSENGERS + (i as usize).min(MAX_PASSENGERS - 1) * 4,
                        };
                        // (a player who's pulled them out is about to sit there)
                        let taken = s.seat.and_then(|(id, seat)| {
                            let v = self.vehicles.get(&id)?;
                            Some(match seat {
                                Seat::Driver => matches!(v.driver, Some(Occupant::Player(_))),
                                Seat::Passenger(i) => matches!(v.passengers.get(i as usize), Some(Some(Occupant::Player(_)))),
                            })
                        });
                        if !in_car && taken != Some(true) && unsafe { crate::mem::read::<usize>(vp + at) } == 0 {
                            warp_into(h, car, seat);
                        }
                        continue;
                    }
                    Some((None, _)) => continue, // its car isn't here yet
                    None if in_car => {
                        Cmd::new(op::WARP_CHAR_FROM_CAR_TO_COORD).i(h).f(s.pos.x).f(s.pos.y).f(s.pos.z).run();
                        continue;
                    }
                    None => {}
                }
            }
            if s.weapon != o.weapon {
                if s.weapon == 0 {
                    Cmd::new(op::REMOVE_ALL_CHAR_WEAPONS).i(h).run();
                } else if let Some(m) = game::weapon_model(s.weapon) {
                    if game::request_model(m) {
                        Cmd::new(op::GIVE_WEAPON_TO_CHAR).i(h).i(s.weapon as i32).i(9999).run();
                        Cmd::new(op::SET_CURRENT_CHAR_WEAPON).i(h).i(s.weapon as i32).run();
                        o.weapon = s.weapon;
                    }
                }
                if s.weapon == 0 {
                    o.weapon = 0;
                }
            }
            let age = o.time.elapsed().as_secs_f32().min(0.4);
            let target = s.pos + s.vel * age;
            let cur = unsafe { game::position(ptr) };
            let err = (target - cur).length_2d();
            if err > 8.0 || (target.z - cur.z).abs() > 4.0 {
                Cmd::new(op::SET_CHAR_COORDINATES).i(h).f(target.x).f(target.y).f(target.z - 1.0).run();
                o.task_time = Instant::now() - Duration::from_secs(10);
                continue;
            }
            if s.firing && s.weapon != 0 && !game::is_melee(s.weapon) {
                if !o.shooting || o.task_time.elapsed() > Duration::from_millis(400) {
                    Cmd::new(op::TASK_SHOOT_AT_COORD).i(h).f(s.aim.x).f(s.aim.y).f(s.aim.z).i(1000).run();
                    o.task_time = Instant::now();
                    o.shooting = true;
                }
                continue;
            }
            if o.shooting {
                Cmd::new(op::CLEAR_CHAR_TASKS).i(h).run();
                o.shooting = false;
            }
            let speed = s.vel.length_2d();
            if speed > 0.4 || err > 1.5 {
                if o.task_time.elapsed() > Duration::from_millis(300) || target.distance(o.task_target) > 1.5 {
                    let mode = if speed > 4.5 { game::MOVE_SPRINT } else if speed > 2.2 { game::MOVE_RUN } else { game::MOVE_WALK };
                    let goal = s.pos + s.vel * 0.6;
                    Cmd::new(op::TASK_GO_STRAIGHT_TO_COORD).i(h).f(goal.x).f(goal.y).f(goal.z).i(mode).i(20000).run();
                    o.task_time = Instant::now();
                    o.task_target = target;
                }
            } else if o.task_time.elapsed() > Duration::from_millis(300) {
                Cmd::new(op::SET_CHAR_HEADING).i(h).f(deg(s.heading)).run();
            }
        }
        self.keep_ped_hits(hits);
    }

    /// Feed the blended (slightly delayed) state of every remote player and
    /// player-driven car to the code that moves their stand-ins, with age 0:
    /// the timeline already did the timing, so no further guessing ahead.
    fn apply_interpolation(&mut self) {
        let now = now_ms();
        let inst = Instant::now();
        for rp in self.players.values_mut() {
            if let Some(s) = rp.timeline.sample(now) {
                rp.state = s;
                rp.state_time = inst;
            }
        }
        let mine = self.my_driven_vehicle();
        let me = self.my_id;
        for (id, v) in self.vehicles.iter_mut() {
            if Some(*id) == mine || v.traffic {
                continue;
            }
            let src = state_source(v, me);
            if src.is_none() || v.timeline_driver != src {
                if !v.timeline.is_empty() {
                    v.timeline.clear();
                    v.timeline_driver = None;
                }
                continue;
            }
            if let Some(s) = v.timeline.sample(now) {
                v.target = s;
                v.target_time = inst;
                v.new_rotation = true;
            }
        }
    }

    /// Empty cars we own: send their state (10 Hz while moving, every 2 s at rest).
    fn send_owned_vehicles(&mut self) {
        let Some(me) = self.my_id else { return };
        let mut out = vec![];
        for (id, v) in self.vehicles.iter_mut() {
            if v.traffic || v.owner != Some(me) || matches!(v.driver, Some(Occupant::Player(_))) {
                continue;
            }
            let Some((_, vp)) = veh_valid(v.handle) else { continue };
            let (vel, turn) = unsafe { (game::velocity(vp), game::turn_speed(vp)) };
            let moving = vel.length() > 0.3 || turn.length() > 0.2;
            let every = if moving { Duration::from_millis(100) } else { Duration::from_secs(2) };
            if v.last_sync.elapsed() < every {
                continue;
            }
            v.last_sync = Instant::now();
            let (right, forward, up) = unsafe { game::rotation(vp) };
            out.push(VehicleState {
                id: *id,
                pos: unsafe { game::position(vp) },
                vel,
                turn,
                right,
                forward,
                up,
                health: unsafe { crate::mem::read::<f32>(vp + game::VEH_HEALTH) },
                handbrake: unsafe { game::handbrake(vp) },
                tyres: game::tyres(vp),
                t: now_ms() as u32,
                ..Default::default()
            });
        }
        for s in out {
            self.net.send(ClientMsg::VehicleSync(s), false);
        }
    }

    /// What the crosshair is really on: a player within ~1.2 m of the camera
    /// ray (their chest), else the first thing the ray hits, else 60 m out.
    /// (A point a fixed 40 m along the camera ray misses up close: the gun
    /// isn't where the camera is.)
    fn precise_aim(&self, me: usize) -> (Vec3, PlayerId) {
        let c = Cmd::new(op::GET_ACTIVE_CAMERA_COORDINATES).out(0).out(1).out(2).run();
        let p = Cmd::new(op::GET_ACTIVE_CAMERA_POINT_AT).out(0).out(1).out(2).run();
        let cam = Vec3::new(c.float(0), c.float(1), c.float(2));
        let dir = (Vec3::new(p.float(0), p.float(1), p.float(2)) - cam).normalized();
        let mut best: Option<(f32, Vec3, PlayerId)> = None;
        for (id, rp) in self.players.iter() {
            let Some((_, pp)) = ped_valid(rp.ped) else { continue };
            let chest = unsafe { game::position(pp) } + Vec3::new(0.0, 0.0, 0.3);
            let v = chest - cam;
            let t = v.x * dir.x + v.y * dir.y + v.z * dir.z;
            if t > 1.0 && t < 150.0 && (v - dir * t).length() < 1.2 && best.is_none_or(|(bt, _, _)| t < bt) {
                best = Some((t, chest, *id));
            }
        }
        if let Some((_, p, id)) = best {
            return (p, id);
        }
        // start just past our own body so the trace doesn't hit us
        let mine = unsafe { game::position(me) } - cam;
        let t0 = (mine.x * dir.x + mine.y * dir.y + mine.z * dir.z).max(0.0) + 1.0;
        (crate::powers::trace(cam + dir * t0, dir, 60.0), 0)
    }

    /// Shooting from a car: real shots (ammo going down) sent to the others.
    fn send_car_combat(&mut self, me: usize, pchar: Handle) {
        let weapon = Cmd::new(op::GET_CURRENT_CHAR_WEAPON).i(pchar).out(0).run().handle(0).clamp(0, 46) as u8;
        let (_, clip, total) = unsafe { game::active_weapon(me) };
        if self.car_ammo.0 == weapon && (clip < self.car_ammo.1 || total < self.car_ammo.2) {
            self.car_shot = Instant::now();
        }
        self.car_ammo = (weapon, clip, total);
        let firing = weapon != 0 && self.car_shot.elapsed() < Duration::from_millis(300);
        let (was, at) = self.car_combat_sent;
        if firing != was || (firing && at.elapsed() > Duration::from_millis(150)) {
            let aim = if firing { self.precise_aim(me).0 } else { Vec3::ZERO };
            self.net.send(ClientMsg::CarCombat { weapon, firing, aim }, false);
            self.car_combat_sent = (firing, Instant::now());
        }
    }

    /// Our weapons hurt another player's copy: that's a hit, decided here.
    fn collect_hits(&mut self, me: usize) {
        let my_car = unsafe { crate::mem::read::<usize>(me + game::PED_VEHICLE) };
        let weapon = unsafe { game::active_weapon_type(me) };
        for (id, rp) in self.players.iter() {
            let Some((_, pp)) = ped_valid(rp.ped) else { continue };
            unsafe {
                let hp: f32 = crate::mem::read(pp + game::PED_HEALTH);
                if hp >= STANDIN_HEALTH - 0.5 {
                    continue;
                }
                let by: usize = crate::mem::read(pp + game::PED_LAST_DAMAGER);
                if hp > 0.0 && (by == me || (by != 0 && by == my_car)) {
                    let e = self.hits_out.entry(*id).or_insert((0.0, weapon));
                    e.0 += STANDIN_HEALTH - hp;
                    e.1 = weapon;
                }
                crate::mem::write::<f32>(pp + game::PED_HEALTH, STANDIN_HEALTH);
            }
        }
        if !self.hits_out.is_empty() && self.hits_sent.elapsed() > Duration::from_millis(100) {
            for (target, (damage, weapon)) in self.hits_out.drain() {
                self.net.send(ClientMsg::Hit { target, damage, weapon }, true);
            }
            self.hits_sent = Instant::now();
        }
    }

    /// Damage the other players' copies do to us in our own game is cancelled
    /// (their game decides, and sends PlayerHit); those hits are applied here.
    fn guard_my_health(&mut self, me: usize, pchar: Handle) {
        unsafe {
            let (hp, ar): (f32, f32) = (crate::mem::read(me + game::PED_HEALTH), crate::mem::read(me + game::PED_ARMOR));
            let (php, par) = self.my_hp;
            if php > 0.0 && (hp < php - 0.01 || ar < par - 0.01) {
                let by: usize = crate::mem::read(me + game::PED_LAST_DAMAGER);
                let from_copy = by != 0
                    && self.players.values().any(|rp| {
                        let busy = rp.state.firing || rp.proj_time.elapsed() < Duration::from_secs(4) || rp.car_combat.is_some_and(|c| c.1 && c.3.elapsed() < Duration::from_secs(1));
                        busy && ped_valid(rp.ped).is_some_and(|(_, pp)| pp == by || crate::mem::read::<usize>(pp + game::PED_VEHICLE) == by)
                    });
                if from_copy && hp > 0.0 {
                    crate::mem::write::<f32>(me + game::PED_HEALTH, php);
                    crate::mem::write::<f32>(me + game::PED_ARMOR, par);
                }
            }
            for (from, dmg) in std::mem::take(&mut self.hits_in) {
                let (mut hp, mut ar): (f32, f32) = (crate::mem::read(me + game::PED_HEALTH), crate::mem::read(me + game::PED_ARMOR));
                if hp <= 0.0 {
                    continue;
                }
                let soak = dmg.min(ar);
                ar -= soak;
                hp -= dmg - soak;
                crate::mem::write::<f32>(me + game::PED_ARMOR, ar);
                if hp <= 0.0 {
                    Cmd::new(op::SET_CHAR_HEALTH).i(pchar).i(0).run();
                    self.killed_by = Some((from, Instant::now()));
                    let name = self.players.get(&from).map(|p| p.name.clone()).unwrap_or_else(|| "someone".into());
                    self.net.send(ClientMsg::Chat(format!("* was wasted by {name}")), true);
                } else {
                    crate::mem::write::<f32>(me + game::PED_HEALTH, hp);
                }
            }
            self.my_hp = (crate::mem::read(me + game::PED_HEALTH), crate::mem::read(me + game::PED_ARMOR));
        }
    }

    /// Damage we did to cars other players simulate goes to their owner.
    fn send_vehicle_damage(&mut self) {
        let list = CAR_DAMAGE.lock().map(|mut d| std::mem::take(&mut *d)).unwrap_or_default();
        // only count it while we're actually fighting (not the car's own bumps)
        let fighting = self.last_shot.elapsed() < Duration::from_secs(1) || self.car_shot.elapsed() < Duration::from_secs(1) || self.fire_pressed.elapsed() < Duration::from_secs(2);
        if !fighting {
            return;
        }
        let mut sum: HashMap<VehicleId, f32> = HashMap::new();
        for (id, d) in list {
            *sum.entry(id).or_default() += d;
        }
        for (vehicle, damage) in sum {
            let other_owner = self.vehicles.get(&vehicle).is_some_and(|v| v.owner.is_some() && v.owner != self.my_id && !v.traffic);
            if other_owner {
                self.net.send(ClientMsg::VehicleDamage { vehicle, damage }, true);
            }
        }
    }

    /// Wanted level out to the others; the lowest-id player's clock and weather.
    fn update_wanted_and_world(&mut self) {
        let lvl = Cmd::new(op::STORE_WANTED_LEVEL).i(0).out(0).run().handle(0).clamp(0, 6) as u8;
        if lvl != self.wanted_sent {
            self.wanted_sent = lvl;
            self.net.send(ClientMsg::Wanted(lvl), true);
        }
        let Some(me) = self.my_id else { return };
        let leader = self.players.keys().all(|id| *id > me);
        if leader && self.world_sent.elapsed() > Duration::from_secs(5) {
            self.world_sent = Instant::now();
            let r = Cmd::new(op::GET_TIME_OF_DAY).out(0).out(1).run();
            let weather = unsafe { crate::mem::read::<i16>(game::WEATHER_NEW) }.clamp(0, 255) as u8;
            self.net.send(ClientMsg::WorldReport { hour: r.handle(0).clamp(0, 23) as u8, minute: r.handle(1).clamp(0, 59) as u8, weather }, false);
        }
    }

    /// The server's view of seats and cars, every 5 s: fix what drifted.
    fn repair(&mut self, seats: Vec<(PlayerId, Option<(VehicleId, Seat)>)>, vehicles: Vec<VehicleId>) {
        let alive: std::collections::HashSet<VehicleId> = vehicles.into_iter().collect();
        let ghosts: Vec<VehicleId> = self
            .vehicles
            .iter()
            .filter(|(id, v)| !alive.contains(id) && v.target_time.elapsed() > Duration::from_secs(6))
            .map(|(id, _)| *id)
            .collect();
        for id in ghosts {
            crate::log!("repair: removing ghost vehicle {id}");
            self.remove_vehicle(id);
        }
        for (pid, seat) in seats {
            if Some(pid) == self.my_id {
                // server thinks we're in a car we've left: tell it again
                match (seat, self.my_seat, self.entering.is_some()) {
                    (Some((vid, _)), None, false) => {
                        self.roster_seat_mismatch += 1;
                        if self.roster_seat_mismatch >= 2 {
                            crate::log!("repair: server had us in {vid}, sending exit");
                            self.net.send(ClientMsg::ExitVehicle { vehicle: vid }, true);
                            self.roster_seat_mismatch = 0;
                        }
                    }
                    _ => self.roster_seat_mismatch = 0,
                }
                continue;
            }
            let who = Some(Occupant::Player(pid));
            for (vid, v) in self.vehicles.iter_mut() {
                let here = seat.filter(|(sv, _)| sv == vid).map(|(_, s)| s);
                let is_driver = here == Some(Seat::Driver);
                if is_driver != (v.driver == who) {
                    crate::log!("repair: player {pid} driver of {vid} -> {is_driver}");
                    if is_driver {
                        v.driver = who;
                    } else {
                        v.driver = None;
                    }
                }
                for (i, p) in v.passengers.iter_mut().enumerate() {
                    let should = here == Some(Seat::Passenger(i as u8));
                    if should != (*p == who) {
                        crate::log!("repair: player {pid} passenger {i} of {vid} -> {should}");
                        *p = if should { who } else { None };
                    }
                }
            }
        }
    }

    /// T: type a chat line (Enter sends, Esc or Backspace on empty cancels).
    fn update_chat(&mut self) {
        let edge = |keys: &mut Vec<bool>, vk: i32| {
            let d = key_down(vk);
            let fresh = d && !keys[vk as usize];
            keys[vk as usize] = d;
            fresh
        };
        let Some(mut line) = self.chat.take() else {
            if edge(&mut self.chat_keys, 0x54) && !self.menu.open {
                // swallow the T itself, start typing
                for vk in 0..256 {
                    self.chat_keys[vk] = key_down(vk as i32);
                }
                self.chat = Some(String::new());
            }
            return;
        };
        let shift = key_down(0x10);
        let mut done = false;
        let mut send = false;
        for vk in 0..256i32 {
            if !edge(&mut self.chat_keys, vk) {
                continue;
            }
            let c = match vk {
                0x41..=0x5A => Some(if shift { vk as u8 as char } else { (vk as u8 + 32) as char }),
                0x30..=0x39 => Some(if shift { b")!@#$%^&*("[(vk - 0x30) as usize] as char } else { vk as u8 as char }),
                0x20 => Some(' '),
                0xBC => Some(','),
                0xBE => Some('.'),
                0xBF => Some(if shift { '?' } else { '/' }),
                0xBA => Some(if shift { ':' } else { ';' }),
                0xDE => Some(if shift { '"' } else { '\'' }),
                0xBD => Some(if shift { '_' } else { '-' }),
                0xBB => Some(if shift { '+' } else { '=' }),
                _ => None,
            };
            match (vk, c) {
                (_, Some(c)) if line.len() < 100 => line.push(c),
                (0x08, _) => {
                    if line.pop().is_none() {
                        done = true;
                    }
                }
                (0x0D, _) => {
                    done = true;
                    send = true;
                }
                (0x1B, _) => done = true,
                _ => {}
            }
        }
        if done {
            game::clear_help();
            if send && !line.trim().is_empty() {
                self.net.send(ClientMsg::Chat(line.trim().to_string()), true);
            }
            return;
        }
        let mut text: String = self.chat_log.iter().map(|l| format!("{l}~n~")).collect();
        text.push_str(&format!("~y~Say:~w~ {line}_"));
        game::help_box(&text);
        self.chat = Some(line);
    }

    /// F5 quicksave, and an autosave a few seconds after each mission ends.
    fn update_saving(&mut self, pchar: Handle, in_car: bool) {
        let on = game::on_mission();
        if self.was_on_mission && !on {
            // let the pass/fail screen, respawn or arrest finish first
            self.autosave_at = Some(Instant::now() + Duration::from_secs(8));
        }
        self.was_on_mission = on;
        if let Some(t) = self.autosave_at {
            if Instant::now() >= t {
                if on {
                    self.autosave_at = None; // straight into the next mission
                } else if in_car || !Cmd::new(op::IS_PLAYER_PLAYING).i(0).run().cond {
                    self.autosave_at = Some(Instant::now() + Duration::from_secs(3)); // wait
                } else {
                    self.autosave_at = None;
                    let ok = game::save_game(QUICKSAVE_SLOT);
                    crate::log!("autosave after mission: {ok}");
                    game::help_message(if ok { "Autosaved (save slot 8)" } else { "Autosave failed" });
                }
            }
        }
        let f5 = key_down(VK_F5);
        if f5 && !self.f5_down && !self.menu.open {
            let msg = self.try_save(pchar, in_car);
            game::help_message(msg);
        }
        self.f5_down = f5;
    }

    fn try_save(&mut self, pchar: Handle, in_car: bool) -> &'static str {
        if game::on_mission() {
            return "Can't save during a mission";
        }
        if in_car {
            return "Get out of the vehicle to save";
        }
        if !Cmd::new(op::IS_PLAYER_PLAYING).i(0).run().cond {
            return "Can't save right now";
        }
        let _ = pchar;
        let ok = game::save_game(QUICKSAVE_SLOT);
        crate::log!("quicksave: {ok}");
        if ok { "Game saved (save slot 8)" } else { "Save failed" }
    }

    fn my_driven_vehicle(&self) -> Option<VehicleId> {
        match self.my_seat {
            // (until a hijack happens, someone else is driving it)
            Some((v, Seat::Driver)) if self.hijack.is_none() => Some(v),
            _ => None,
        }
    }

    fn vehicle_id_by_handle(&self, h: Handle) -> Option<VehicleId> {
        self.vehicles.iter().find(|(_, v)| v.handle == Some(h)).map(|(id, _)| *id)
    }

    fn update_local(&mut self, pchar: Handle, me: usize, car: Option<Handle>) {
        // Finish or time out a granted entry.
        if let Some((vid, seat, since, issued)) = self.entering {
            let vh = self.vehicles.get(&vid).and_then(|v| veh_valid(v.handle));
            let in_it = car.is_some() && vh.map(|(h, _)| h) == car;
            if playing_any(pchar, &CLIMBING_IN) || unsafe { game::velocity(me) }.length() > 0.5 {
                self.climbing = Instant::now();
                self.enter_sure |= playing_any(pchar, &["CAR_getin_LHS", "CAR_getin_RHS"]);
            }
            let stalled = since.elapsed() > ENTER_LONGEST || since.elapsed() > ENTER_STALLED && self.climbing.elapsed() > ENTER_IDLE;
            if let (Some(driver), Some((_, vp))) = (self.hijack, vh) {
                let driver_now: usize = unsafe { crate::mem::read(vp + game::VEH_DRIVER) };
                let pulling = playing_any(pchar, &["CAR_pullout_LHS", "CAR_pullout_RHS"]);
                if in_it || pulling || (driver != 0 && driver_now != driver) {
                    self.hijack_happens(vid);
                }
            }
            let sits = vh.filter(|_| in_it).and_then(|(_, vp)| seat_in(vp, me));
            if in_it && (sits == Some(seat) || !self.enter_inside) {
                self.entering = None;
            } else if since.elapsed() > Duration::from_secs(9) || vh.is_none() {
                self.net.send(ClientMsg::ExitVehicle { vehicle: vid }, true);
                self.forget_entry();
            } else if in_it {
                // changing seats: whoever's still in it has to go first
                if self.enter_tried.elapsed() > Duration::from_millis(500) {
                    self.enter_tried = Instant::now();
                    let (h, vp) = vh.unwrap();
                    turn_out(vp, seat, me);
                    warp_into(pchar, h, seat);
                    self.entering = Some((vid, seat, since, true));
                }
            } else if !issued && self.hijack.is_some() && since.elapsed() < Duration::from_millis(1200) && unsafe { game::velocity(vh.unwrap().1) }.length() > 1.5 {
                // traffic stops for someone who wants in: give it a moment
            } else if !issued && self.hijack.is_some() && unsafe { game::position(vh.unwrap().1).distance(game::position(me)) } > ENTER_RANGE + 5.0 {
                self.net.send(ClientMsg::ExitVehicle { vehicle: vid }, true);
                self.forget_entry(); // it's driven off
            } else if !issued {
                let (h, vp) = vh.unwrap();
                // The server gave us this seat, so anyone else in it on our screen is
                // stale (unless we're hijacking on purpose): move them out first, or
                // the door animation drags them out like a carjacking.
                if !self.enter_jacking {
                    self.clear_stale_occupant(vp, seat, me);
                }
                // The door animation gives up on a moving car (a car someone else
                // drives is never perfectly still here): warp straight in instead.
                let moving = unsafe { game::velocity(vp) }.length() > 1.5 || self.shop.warp == Some(vid);
                if moving {
                    turn_out(vp, seat, me);
                    warp_into(pchar, h, seat);
                    self.enter_warped = true;
                } else {
                    match seat {
                        Seat::Driver => Cmd::new(op::TASK_ENTER_CAR_AS_DRIVER).i(pchar).i(h).i(20000).run(),
                        Seat::Passenger(i) => Cmd::new(op::TASK_ENTER_CAR_AS_PASSENGER).i(pchar).i(h).i(20000).i(i as i32).run(),
                    };
                }
                self.entering = Some((vid, seat, since, true));
            } else if !self.enter_warped && since.elapsed() > Duration::from_millis(600) && {
                // Walked away (the normal way to cancel in SA): the enter task is gone.
                let task = if matches!(seat, Seat::Driver) { op::TASK_ENTER_CAR_AS_DRIVER } else { op::TASK_ENTER_CAR_AS_PASSENGER };
                Cmd::new(op::GET_SCRIPT_TASK_STATUS).i(pchar).i(task as i32).out(0).run().handle(0) == 7
            } {
                crate::log!("enter cancelled (walked away)");
                self.net.send(ClientMsg::ExitVehicle { vehicle: vid }, true);
                self.forget_entry();
            } else if !self.enter_warped && stalled {
                // door animation stalled (blocked door, car nudged): just get in
                let (h, vp) = vh.unwrap();
                if !self.enter_jacking {
                    self.clear_stale_occupant(vp, seat, me);
                }
                turn_out(vp, seat, me);
                crate::log!("enter animation stalled; warping into {seat:?}");
                warp_into(pchar, h, seat);
                self.enter_warped = true;
            }
        }

        // Got out (or fell off a bike) on our own.
        if let Some((vid, _)) = self.my_seat {
            let my_vh = self.vehicles.get(&vid).and_then(|v| v.handle);
            if self.entering.is_none() && (car.is_none() || car != my_vh) {
                self.net.send(ClientMsg::ExitVehicle { vehicle: vid }, true);
                self.my_seat = None;
                // We left it: it's parked right here now (not wherever we got in).
                let me = self.my_id;
                if let Some(v) = self.vehicles.get_mut(&vid) {
                    if let Some((_, vp)) = veh_valid(v.handle) {
                        let (right, forward, up) = unsafe { game::rotation(vp) };
                        v.target = VehicleState { id: vid, pos: unsafe { game::position(vp) }, right, forward, up, health: unsafe { crate::mem::read::<f32>(vp + game::VEH_HEALTH) }, ..Default::default() };
                        v.target_time = Instant::now() - Duration::from_secs(1);
                    }
                    if matches!(v.driver, Some(Occupant::Player(p)) if Some(p) == me) {
                        v.driver = None;
                    }
                }
            }
        }

        // In a car the server doesn't know we're in (e.g. put there by a story script).
        // (Not when we've just lost the seat: that'd be hijacking it right back.)
        if let (Some(h), None, None, None, None) = (car, self.my_seat, self.entering.as_ref(), self.pending_req.as_ref(), self.ejected.as_ref()) {
            if self.auto_register_at.elapsed() > Duration::from_secs(2) {
                let driving = game::vehicle_ptr(h).is_some_and(|v| unsafe { crate::mem::read::<usize>(v + game::VEH_DRIVER) } == me);
                let npc_drives = self.vehicle_id_by_handle(h).and_then(|id| self.vehicles.get(&id)).is_some_and(|v| v.driver == Some(Occupant::Npc));
                // A passenger of the mission's driver: once the server knows of
                // them, or it'd give us the wheel.
                if driving || npc_drives || crate::story::role() != crate::story::Role::Host {
                    self.auto_register_at = Instant::now();
                    // (only the wheel if we have it: someone else may be driving)
                    self.request_enter_handle(h, driving);
                }
            }
        }

        // Ejected but still sitting there: out, next to the car.
        if let Some((t, _)) = self.ejected {
            if t.elapsed() > Duration::from_secs(4) {
                if let (Some(vp), None) = (car.and_then(game::vehicle_ptr), self.my_seat) {
                    let (p, (right, _, _)) = unsafe { (game::position(vp), game::rotation(vp)) };
                    let out = p + right * -2.5;
                    Cmd::new(op::WARP_CHAR_FROM_CAR_TO_COORD).i(pchar).f(out.x).f(out.y).f(out.z).run();
                }
                self.ejected = None;
            }
        }

        if self.last_send.elapsed() < SEND_EVERY {
            return;
        }
        self.last_send = Instant::now();
        if car.is_some() {
            self.send_car_combat(me, pchar);
        }
        unsafe {
            match (car.and_then(|h| game::vehicle_ptr(h).map(|p| (h, p))), self.my_seat) {
                (Some((_, vp)), Some((vid, Seat::Driver))) if self.entering.is_none() => {
                    let (right, forward, up) = game::rotation(vp);
                    let state = VehicleState {
                        id: vid,
                        pos: game::position(vp),
                        vel: game::velocity(vp),
                        turn: game::turn_speed(vp),
                        right,
                        forward,
                        up,
                        health: crate::mem::read::<f32>(vp + game::VEH_HEALTH),
                        steer: crate::mem::read::<f32>(vp + game::VEH_STEER),
                        gas: crate::mem::read::<f32>(vp + game::VEH_GAS),
                        brake: crate::mem::read::<f32>(vp + game::VEH_BRAKE),
                        handbrake: game::handbrake(vp),
                        t: now_ms() as u32,
                        tyres: game::tyres(vp),
                    };
                    // Our own record follows the car too, so nothing ever pulls it back
                    // to where we got in (e.g. right after we climb out).
                    if let Some(v) = self.vehicles.get_mut(&vid) {
                        v.target = state;
                        v.target_time = Instant::now();
                    }
                    self.net.send(ClientMsg::Driving(state), false);
                }
                (Some((_, vp)), Some((vid, seat))) => {
                    self.net.send(ClientMsg::Passenger { vehicle: vid, seat, pos: game::position(vp) }, false);
                }
                _ => {
                    let vel = game::velocity(me);
                    let crouched = Cmd::new(op::IS_CHAR_DUCKING).i(pchar).run().cond;
                    let weapon = Cmd::new(op::GET_CURRENT_CHAR_WEAPON).i(pchar).out(0).run().handle(0).clamp(0, 46) as u8;
                    let aiming = crate::mem::read::<i16>(game::PAD0 + game::PAD_AIM) != 0;
                    // Firing = a shot actually went off (weapon state / ammo), not the raw
                    // button: on PC that button reads as held far more often than you shoot.
                    let (wstate, clip, total) = game::active_weapon(me);
                    // The weapon state of a slot is left at "firing" when you switch away
                    // mid-shot (scrolling, getting on a bike), so on its own it means
                    // nothing: it only counts while the fire button is held. Ammo going
                    // down on the same weapon is a real shot.
                    let fire_btn = crate::mem::read::<i16>(game::PAD0 + game::PAD_FIRE) != 0;
                    let switched = self.last_ammo.0 != weapon;
                    let shot = !switched && ((wstate == 1 && fire_btn) || clip < self.last_ammo.1 || total < self.last_ammo.2);
                    self.last_ammo = (weapon, clip, total);
                    if switched {
                        self.last_shot = Instant::now() - Duration::from_secs(10);
                    }
                    if shot {
                        self.last_shot = Instant::now();
                    }
                    if fire_btn && !self.prev_fire_btn {
                        self.fire_pressed = Instant::now();
                    }
                    self.prev_fire_btn = fire_btn;
                    let firing = if game::is_melee(weapon) {
                        // swings for a while after a real press, never forever on a stuck button
                        fire_btn && self.fire_pressed.elapsed() < Duration::from_millis(1500)
                    } else {
                        self.last_shot.elapsed() < Duration::from_millis(250)
                    };
                    let (aim, aim_at) = if aiming || firing { self.precise_aim(me) } else { (Vec3::ZERO, 0) };
                    // rockets and grenades travel as events, launched in everyone's game at once
                    if shot && matches!(weapon, 16..=18 | 35 | 36) {
                        let from = game::position(me) + Vec3::new(0.0, 0.0, 0.6);
                        let to = if aim == Vec3::ZERO { self.precise_aim(me).0 } else { aim };
                        let dir = (to - from).normalized();
                        self.net.send(ClientMsg::Projectile { weapon, pos: from + dir * 0.8, dir }, true);
                    }
                    let act = my_act(pchar, me);
                    self.net.send(
                        ClientMsg::OnFoot(OnFootState {
                            pos: game::position(me),
                            vel,
                            heading: game::heading(me),
                            move_state: MoveState::from_speed(vel.length_2d()),
                            crouched,
                            health: crate::mem::read(me + game::PED_HEALTH),
                            armor: crate::mem::read(me + game::PED_ARMOR),
                            weapon,
                            aiming,
                            firing,
                            aim,
                            power: self.powers.flags(),
                            t: now_ms() as u32,
                            act,
                            aim_at,
                        }),
                        false,
                    );
                }
            }
        }
    }

    /// The driver's coming out: now it's a hijack, and the others are told.
    fn hijack_happens(&mut self, vid: VehicleId) {
        self.hijack = None;
        crate::log!("hijack of {vid} is happening");
        self.net.send(ClientMsg::Hijacked { vehicle: vid }, true);
        // as the server's answer will have it
        if let Some(v) = self.vehicles.get_mut(&vid) {
            v.driver = self.my_id.map(Occupant::Player);
        }
        for rp in self.players.values_mut().filter(|rp| rp.seat == Some((vid, Seat::Driver))) {
            rp.seat = None;
            rp.leave_task = Some(Instant::now());
            stay_put(rp);
        }
    }

    fn forget_entry(&mut self) {
        self.entering = None;
        self.my_seat = None;
        self.hijack = None;
    }

    /// J: on to the next free seat.
    fn update_seat_key(&mut self, car: Option<Handle>) {
        let down = key_down(VK_J);
        let was = std::mem::replace(&mut self.prev_j, down);
        if !down || was || car.is_none() || self.entering.is_some() || self.pending_req.is_some() || self.enter_tried.elapsed() < Duration::from_millis(400) || self.in_story_scene() {
            return;
        }
        if let Some((vehicle, _)) = self.my_seat {
            self.net.send(ClientMsg::NextSeat { vehicle }, true);
        }
    }

    fn update_f_key(&mut self, me: usize, pchar: Handle, car: Option<Handle>) {
        if let Some((vid, _, since, _)) = self.entering {
            // a fresh F press while walking to the car cancels it
            let down = key_down(VK_F) || key_down(VK_RETURN) && !self.menu.open; // (Enter's the menu's)
            let too_late = self.enter_sure || self.enter_jacking && self.hijack.is_none(); // the driver's already out
            if down && !self.f_latch && !too_late && car.is_none() && since.elapsed() > Duration::from_millis(600) {
                crate::log!("enter cancelled");
                Cmd::new(op::CLEAR_CHAR_TASKS).i(game::player_char()).run();
                self.net.send(ClientMsg::ExitVehicle { vehicle: vid }, true);
                self.forget_entry();
                self.f_latch = true;
            }
            self.f_since = None;
            return;
        }
        if let Some((t, _)) = &self.pending_req {
            if t.elapsed() < Duration::from_secs(3) {
                return;
            }
            self.pending_req = None;
        }
        if self.f_latch {
            self.f_since = None; // still held from before
            return;
        }
        let down = key_down(VK_F) || key_down(VK_RETURN) && !self.menu.open; // (Enter's the menu's)
        match (down, self.f_since) {
            (true, None) => {
                self.f_since = Some(Instant::now());
                self.f_fired = false;
            }
            (true, Some(t)) if !self.f_fired && t.elapsed() >= HOLD_TO_HIJACK => {
                self.f_fired = true;
                self.f_latch = true;
                match car {
                    Some(h) => self.request_enter_handle(h, true),
                    None => self.request_enter_nearest(me, true),
                }
            }
            (false, Some(_)) => {
                if !self.f_fired {
                    self.f_latch = true;
                    match car {
                        None => self.request_enter_nearest(me, false),
                        Some(_) if self.leaving.elapsed() > Duration::from_secs(2) => {
                            // (at speed, the game makes a jump of it)
                            self.leaving = Instant::now();
                            Cmd::new(op::TASK_LEAVE_ANY_CAR).i(pchar).run();
                        }
                        Some(_) => {}
                    }
                }
                self.f_since = None;
            }
            _ => {}
        }
    }

    /// Someone sitting in `seat` who shouldn't be (per the server): a leftover
    /// stand-in is moved out next to the car, a stray game ped is removed.
    fn clear_stale_occupant(&self, vp: usize, seat: Seat, me: usize) {
        let occ: usize = unsafe {
            match seat {
                Seat::Driver => crate::mem::read(vp + game::VEH_DRIVER),
                Seat::Passenger(i) => crate::mem::read(vp + game::VEH_PASSENGERS + (i as usize).min(7) * 4),
            }
        };
        if occ == 0 || occ == me {
            return;
        }
        let Some(h) = game::ped_handle(occ) else { return };
        let is_stand_in = self.players.values().any(|rp| rp.ped == Some(h));
        if is_stand_in {
            let p = unsafe { game::position(vp) };
            let (r, _, _) = unsafe { game::rotation(vp) };
            let out = p + r * 2.5;
            Cmd::new(op::WARP_CHAR_FROM_CAR_TO_COORD).i(h).f(out.x).f(out.y).f(out.z).run();
        } else {
            Cmd::new(op::DELETE_CHAR).i(h).run();
        }
        crate::log!("cleared a stale occupant from {seat:?}");
    }

    fn request_enter_nearest(&mut self, me: usize, hijack: bool) {
        let my_pos = unsafe { game::position(me) };
        let Some(pool) = (unsafe { game::Pool::vehicles() }) else { return };
        let nearest = unsafe {
            pool.iter()
                .map(|p| (p, game::position(p).distance(my_pos)))
                .filter(|(p, d)| *d < ENTER_RANGE && crate::mem::read::<f32>(*p + game::VEH_HEALTH) > 0.0)
                .min_by(|a, b| a.1.total_cmp(&b.1))
        };
        let Some((ptr, _)) = nearest else { return };
        if let Some(h) = game::vehicle_handle(ptr) {
            self.request_enter_handle(h, hijack);
        }
    }

    fn request_enter_handle(&mut self, h: Handle, hijack: bool) {
        let Some(ptr) = game::vehicle_ptr(h) else { return };
        let maxp = Cmd::new(op::GET_MAXIMUM_NUMBER_OF_PASSENGERS).i(h).out(0).run().handle(0).clamp(0, MAX_PASSENGERS as i32) as u8;
        let (vref, local) = match self.vehicle_id_by_handle(h) {
            Some(id) => (VehicleRef::Net(id), None),
            None => unsafe {
                let lv = LocalVehicle {
                    model: game::model(ptr),
                    colors: [crate::mem::read(ptr + game::VEH_COLOR1), crate::mem::read(ptr + game::VEH_COLOR2)],
                    pos: game::position(ptr),
                    heading: game::heading(ptr),
                };
                (VehicleRef::Local(lv), Some(LocalCar { handle: h, model: lv.model, pos: lv.pos }))
            },
        };
        crate::log!("enter request {vref:?} hijack={hijack} maxp={maxp}");
        self.net.send(ClientMsg::EnterRequest { vehicle: vref, hijack, max_passengers: maxp }, true);
        self.pending_req = Some((Instant::now(), local));
    }

    // -------------------------------------------------------- remote players

    fn update_remote_players(&mut self, my_pos: Vec3) {
        let vehicles = &self.vehicles;
        let can_build_cj = self.can_build_cj;
        let look = &self.appearance;
        let last_as_cj = &mut self.last_as_cj;
        let mut upgraded = false;
        let my_car = self.my_seat.map(|(v, _)| v);
        for rp in self.players.values_mut() {
            if ped_valid(rp.ped).is_none() {
                rp.ped = None;
            }
            update_far_blip(rp);
            let seat_vehicle = rp.seat.and_then(|(vid, seat)| vehicles.get(&vid).and_then(|v| veh_valid(v.handle)).map(|vh| (vh, seat)));
            let anchor = match seat_vehicle {
                Some(((_, vp), _)) => unsafe { game::position(vp) },
                None if rp.has_state => rp.state.pos,
                None => continue,
            };
            // Out of the server's range: what we have is where we last saw them.
            // Where they really are comes once a second, for the map.
            let heard = seat_vehicle.and(rp.seat).and_then(|(vid, _)| vehicles.get(&vid)).map_or(rp.heard, |v| v.heard.max(rp.heard));
            // (someone in the same car as us can't be: when the car's put somewhere
            // else, that second-old position is just behind)
            let with_us = my_car.is_some() && rp.seat.map(|(v, _)| v) == my_car;
            if !with_us && moved_on(anchor, rp.far_pos, heard) {
                if rp.ped.is_some() {
                    crate::log!("{} is far away now", rp.name);
                    destroy_remote_ped(rp);
                }
                continue;
            }
            let dist = my_pos.distance(anchor);

            // Stream in / out.
            if ped_valid(rp.ped).is_none() {
                rp.ped = None;
                if dist < SPAWN_RADIUS {
                    spawn_remote_ped(rp, anchor, can_build_cj && !upgraded, look, last_as_cj);
                    upgraded |= rp.appearance.skin == CJ_SKIN && !rp.generic_cj;
                }
                continue;
            }
            // A CJ shown as the generic stand-in: rebuild in their clothes once
            // we can (one per frame; only while they're on foot).
            if rp.generic_cj && can_build_cj && !upgraded {
                destroy_remote_ped(rp);
                spawn_remote_ped(rp, anchor, true, look, last_as_cj);
                upgraded = true;
                // driving: straight back into the seat, no walk-up animation
                if let (Some(((vh, _), seat)), Some((ped, _))) = (seat_vehicle, ped_valid(rp.ped)) {
                    match seat {
                        Seat::Driver => Cmd::new(op::WARP_CHAR_INTO_CAR).i(ped).i(vh).run(),
                        Seat::Passenger(i) => Cmd::new(op::WARP_CHAR_INTO_CAR_AS_PASSENGER).i(ped).i(vh).i(i as i32).run(),
                    };
                    rp.seat_task = Some(Instant::now());
                }
                continue;
            }
            if dist > DESPAWN_RADIUS {
                destroy_remote_ped(rp);
                continue;
            }
            let (ped, pp) = ped_valid(rp.ped).unwrap();

            // Vehicle seat.
            if let Some(((vh, vp), seat)) = seat_vehicle {
                rp.leave_task = None;
                let inside = Cmd::new(op::IS_CHAR_IN_CAR).i(ped).i(vh).run().cond;
                if inside {
                    let changed = seat_in(vp, pp).is_some_and(|s| s != seat);
                    if changed && rp.seat_task.is_none_or(|t| t.elapsed() > Duration::from_millis(500)) {
                        // they've changed seats
                        rp.seat_task = Some(Instant::now());
                        if turn_out(vp, seat, pp) {
                            warp_into(ped, vh, seat);
                        }
                    }
                    remote_drive_by(rp, ped, seat);
                    continue;
                }
                if playing_any(ped, &CLIMBING_IN) {
                    rp.climbing = Instant::now();
                }
                let near = unsafe { game::position(pp).distance(game::position(vp)) } < 10.0;
                // Never use the door animation on a moving car (it fails) or into a
                // passenger seat someone sits in (it jacks them): warp instead.
                let moving = unsafe { game::velocity(vp) }.length() > 1.5;
                let seat_taken = match seat {
                    Seat::Passenger(i) => (unsafe { crate::mem::read::<usize>(vp + game::VEH_PASSENGERS + (i as usize).min(7) * 4) }) != 0,
                    Seat::Driver => false,
                };
                if seat_taken {
                    // whoever's there is stale (the server owns seats): move them out
                    let occ: usize = unsafe { crate::mem::read(vp + game::VEH_PASSENGERS + (match seat { Seat::Passenger(i) => i as usize, _ => 0 }).min(7) * 4) };
                    if let Some(oh) = game::ped_handle(occ) {
                        if oh != ped && Some(occ) != game::player_ped() {
                            let p = unsafe { game::position(vp) };
                            let (r, _, _) = unsafe { game::rotation(vp) };
                            let out = p + r * 2.5;
                            Cmd::new(op::WARP_CHAR_FROM_CAR_TO_COORD).i(oh).f(out.x).f(out.y).f(out.z).run();
                        }
                    }
                }
                if (moving || seat_taken) && rp.seat_task.is_none() {
                    rp.seat_task = Some(Instant::now() - Duration::from_secs(60));
                }
                match rp.seat_task {
                    None if near => {
                        // Walk over and use the door: native open/jack/climb-in animations.
                        match seat {
                            Seat::Driver => Cmd::new(op::TASK_ENTER_CAR_AS_DRIVER).i(ped).i(vh).i(20000).run(),
                            Seat::Passenger(i) => Cmd::new(op::TASK_ENTER_CAR_AS_PASSENGER).i(ped).i(vh).i(20000).i(i as i32).run(),
                        };
                        rp.seat_task = Some(Instant::now());
                    }
                    Some(t) if t.elapsed() < ENTER_LONGEST && (t.elapsed() < ENTER_STALLED || rp.climbing.elapsed() < ENTER_IDLE) => {}
                    _ => {
                        // Too far, or the animation got stuck: warp in.
                        if turn_out(vp, seat, pp) {
                            warp_into(ped, vh, seat);
                            rp.seat_task = Some(Instant::now());
                        } else {
                            // we're still in it ourselves: again in a moment
                            rp.seat_task = Some(Instant::now() - ENTER_LONGEST + Duration::from_millis(300));
                        }
                    }
                }
                continue;
            }

            // Should be on foot.
            if Cmd::new(op::IS_CHAR_IN_ANY_CAR).i(ped).run().cond {
                let car = Cmd::new(op::STORE_CAR_CHAR_IS_IN_NO_SAVE).i(ped).out(0).run().handle(0);
                // (asked to get out, they'd wait for a moving one to stop)
                let moving = game::vehicle_ptr(car).is_some_and(|p| unsafe { game::velocity(p) }.length() > 2.0);
                match rp.leave_task {
                    None if moving => {
                        Cmd::new(op::TASK_LEAVE_CAR_IMMEDIATELY).i(ped).i(car).run();
                        rp.leave_task = Some(Instant::now());
                    }
                    None => {
                        Cmd::new(op::TASK_LEAVE_ANY_CAR).i(ped).run();
                        rp.leave_task = Some(Instant::now());
                    }
                    Some(t) if t.elapsed() > if moving { Duration::from_millis(700) } else { Duration::from_secs(3) } => {
                        let p = rp.state.pos;
                        Cmd::new(op::WARP_CHAR_FROM_CAR_TO_COORD).i(ped).f(p.x).f(p.y).f(p.z).run();
                    }
                    _ => {}
                }
                continue;
            }
            // They were on their way into a car and thought better of it.
            if rp.seat_task.take().is_some() && rp.leave_task.is_none() {
                Cmd::new(op::CLEAR_CHAR_TASKS_IMMEDIATELY).i(ped).run();
                rp.task_mode = 0;
            }
            let power = rp.state.power;
            if power & (protocol::POWER_AURA | protocol::POWER_FLYING) != 0 {
                let p = unsafe { game::position(pp) };
                crate::powers::draw_aura(p, if power & protocol::POWER_AURA != 0 { 70.0 } else { 20.0 });
            }
            if power & protocol::POWER_FLYING != 0 {
                let age = rp.state_time.elapsed().as_secs_f32().min(0.4);
                crate::powers::steer_flying_remote(ped, pp, rp.state.pos + rp.state.vel * age, rp.state.vel, rp.state.heading);
                continue;
            }
            if remote_act(rp, ped, pp) {
                continue; // jumping, falling, climbing, knocked down, dead
            }
            if rp.state.aim_at != 0 && Some(rp.state.aim_at) == self.my_id {
                // aiming at us: track where we are on this screen, not a stale point
                rp.state.aim = my_pos + Vec3::new(0.0, 0.0, 0.3);
            }
            if remote_combat(rp, ped, pp, my_pos) {
                continue; // combat tasks own the ped this frame
            }
            steer_remote_ped(rp, ped, pp);
        }
    }

    // ------------------------------------------------------------- vehicles

    fn update_vehicles(&mut self, my_pos: Vec3, my_car: Option<Handle>) {
        let my_id = self.my_id;
        let my_vehicle = self.my_seat.map(|(v, _)| v);
        let dt = self.tune_time.elapsed().as_secs_f32().min(0.1);
        self.tune_time = Instant::now();
        // traffic keeping to its lane: cars like that don't knock each other about
        let calm: Vec<usize> = self.vehicles.values().filter(|v| v.traffic && v.knocked.is_none()).filter_map(|v| veh_valid(v.handle).map(|x| x.1)).collect();
        let things = self.things_on_the_road(my_pos, my_car.is_some());
        let online = self.net.connected.load(Ordering::Relaxed);
        let mut remove = vec![];
        let ids: Vec<VehicleId> = self.vehicles.keys().copied().collect();
        for id in ids {
            let v = self.vehicles.get_mut(&id).unwrap();
            if v.handle.is_some() && veh_valid(v.handle).is_none() {
                v.handle = None; // destroyed by the game (exploded and cleaned up)
                v.npc = None;
            }
            let mine = my_vehicle == Some(id) || (my_car.is_some() && v.handle == my_car);
            let pos = v.target.pos;
            let dist = my_pos.distance(pos);

            if v.traffic && v.target_time.elapsed() > TRAFFIC_STALE && !mine {
                remove.push(id);
                continue;
            }
            // Out of the server's range, a car is only where we last saw it: don't
            // show it there. (The server repeats cars that stand every 2 seconds.)
            let gone = !v.traffic
                && !mine
                && online
                && match v.driver {
                    _ if self.my_seat.is_some_and(|s| s.0 == id) => false, // never from under us
                    Some(Occupant::Player(p)) => self.players.get(&p).is_some_and(|rp| moved_on(pos, rp.far_pos, v.heard)),
                    _ => v.owner != my_id && v.heard.elapsed() > Duration::from_secs(8),
                };
            if gone {
                if let Some((_, ptr)) = veh_valid(v.handle) {
                    // a mission's own car is the mission's to remove
                    let missions = unsafe { crate::mem::read::<u8>(ptr + game::VEH_CREATED_BY) } == 2 && !v.spawned_by_us;
                    if !missions && (v.spawned_by_us || matches!(v.driver, Some(Occupant::Player(_)))) {
                        destroy_vehicle_local(v, &mut self.players);
                    }
                }
                continue;
            }
            match veh_valid(v.handle) {
                None => {
                    // Never spawn traffic into a spot another car occupies (instant pile-up).
                    let ready = !v.traffic
                        || (game::vehicle_slots_free() > 10
                            && game::ped_slots_free() > 15
                            && game::request_model(v.model) & game::request_model(v.driver_model));
                    if dist < SPAWN_RADIUS && ready && (!v.traffic || spot_clear(pos, 5.5)) {
                        let heading = if v.traffic { v.heading } else { heading_from_dir(v.target.forward.x, v.target.forward.y) };
                        v.handle = spawn_vehicle(id, v.model, v.colors, pos, heading);
                        v.spawned_by_us = v.handle.is_some();
                        if v.traffic {
                            if let Some(h) = v.handle {
                                (v.given, v.knocked, v.health) = (None, None, 1000.0);
                                let npc = Cmd::new(op::CREATE_CHAR_INSIDE_CAR).i(h).i(game::PEDTYPE_CIVMALE).i(v.driver_model as i32).out(0).run().handle(0);
                                game::release_model(v.driver_model);
                                game::release_model(v.model);
                                v.npc = ped_valid(Some(npc)).map(|(h, _)| h);
                                if v.npc.is_none() {
                                    crate::log!("traffic {id}: driver model {} failed to spawn (handle {npc})", v.driver_model);
                                }
                                // Let the game's own driving AI handle steering, throttle and brakes.
                                Cmd::new(op::SET_CAR_DRIVING_STYLE).i(h).i(0).run();
                                v.ai_time = Instant::now() - Duration::from_secs(10);
                            }
                        }
                    }
                }
                Some((h, ptr)) => {
                    // Use where the car actually is here, not just the server's idea of it,
                    // so cars right in front of you are never deleted.
                    let local_dist = unsafe { game::position(ptr) }.distance(my_pos);
                    // Cars that were already in our world (story mission cars!) stay: the
                    // game streams those itself, and deleting one fails the mission.
                    if dist > DESPAWN_RADIUS && local_dist > DESPAWN_RADIUS && !mine && v.spawned_by_us {
                        destroy_vehicle_local(v, &mut self.players);
                        continue;
                    }
                    if v.applied.as_ref().map(|(ah, t, c)| (*ah, t, *c)) != Some((h, &v.tuning, v.colors)) {
                        unsafe { apply_tuning(v, h, ptr, &self.tuning_data) };
                    }
                    let driven_by_me = matches!(v.driver, Some(Occupant::Player(p)) if Some(p) == my_id) && mine;
                    if driven_by_me {
                        unsafe {
                            tuning_physics(ptr, &v.tuning, dt);
                            coast_assist(ptr, dt);
                        }
                        continue; // we are authoritative
                    }
                    let player_driver = matches!(v.driver, Some(Occupant::Player(_)));
                    if !v.traffic && !player_driver && v.owner.is_some() && v.owner == my_id {
                        continue; // empty car we simulate: our physics is the truth (sent below)
                    }
                    unsafe {
                        if v.traffic {
                            if traffic_hit(v, ptr, &calm) && v.told.elapsed() > Duration::from_secs(1) {
                                v.told = Instant::now();
                                self.net.send(ClientMsg::VehicleDamage { vehicle: id, damage: 0.0 }, true);
                            }
                            let limit = room_ahead(v, ptr, &things);
                            if v.knocked.is_none() {
                                steer_traffic(v, h, ptr, my_pos, dt, limit);
                            }
                            // It can't go on: the server's car waits for it too, and
                            // what's behind it learns where it really is.
                            if v.knocked.is_some() || limit < 1.0 || v.astray > 5.0 {
                                v.stuck.get_or_insert_with(Instant::now);
                                if v.held_told.elapsed() > Duration::from_millis(500) && local_dist < 140.0 {
                                    v.held_told = Instant::now();
                                    self.net.send(ClientMsg::TrafficHeld { vehicle: id, pos: game::position(ptr) }, false);
                                }
                            } else {
                                v.stuck = None;
                            }
                        } else if player_driver {
                            steer_remote_vehicle(v, h, ptr);
                        } else if v.owner.is_some() && !v.timeline.is_empty() {
                            // empty car someone else simulates: follow their updates
                            steer_remote_vehicle(v, h, ptr);
                        } else if game::status(ptr) == game::STATUS_PLAYER_REMOTE && !mine {
                            // Remote driver got out: let it roll to a stop like a normal parked car.
                            game::set_status(ptr, game::STATUS_ABANDONED);
                        } else if v.target_time.elapsed() < Duration::from_millis(300) && game::position(ptr).distance(v.target.pos) > 3.0 && !mine {
                            // Parked car someone else moved: snap it.
                            let p = v.target.pos;
                            Cmd::new(op::SET_CAR_COORDINATES).i(h).f(p.x).f(p.y).f(p.z).run();
                            game::set_rotation(ptr, v.target.right, v.target.forward, v.target.up);
                        }
                    }
                }
            }
        }
        for id in remove {
            self.remove_vehicle(id);
        }
    }

    /// Everything a traffic car might run into here.
    fn things_on_the_road(&self, my_pos: Vec3, in_car: bool) -> Vec<Thing> {
        let on_course: Vec<usize> =
            self.vehicles.values().filter(|v| v.traffic && v.knocked.is_none() && v.stuck.is_none()).filter_map(|v| veh_valid(v.handle).map(|x| x.1)).collect();
        let mut out = vec![];
        if let Some(pool) = unsafe { game::Pool::vehicles() } {
            out.extend(unsafe { pool.iter() }.map(|p| unsafe {
                Thing { ptr: p, pos: game::position(p), vel: game::velocity(p), facing: game::forward(p), on_course: on_course.contains(&p) }
            }));
        }
        let on_foot = |ptr: usize, pos: Vec3| Thing { ptr, pos, vel: Vec3::ZERO, facing: Vec3::ZERO, on_course: false };
        if !in_car {
            out.push(on_foot(0, my_pos));
        }
        for (_, p) in self.players.values().filter(|rp| rp.seat.is_none()).filter_map(|rp| ped_valid(rp.ped)) {
            out.push(on_foot(p, unsafe { game::position(p) }));
        }
        out
    }

    fn remove_vehicle(&mut self, id: VehicleId) {
        let my_car = self.my_seat.map(|(v, _)| v);
        if let Some(mut v) = self.vehicles.remove(&id) {
            if my_car == Some(id) {
                // We're sitting in it: keep the car, just forget the network record.
                return;
            }
            destroy_vehicle_local(&mut v, &mut self.players);
        }
    }

    // ------------------------------------------------------------- missions

    fn clear_markers(&mut self) {
        for (_, b, s) in self.markers.drain(..) {
            if let Some(b) = b {
                Cmd::new(op::REMOVE_BLIP).i(b).run();
            }
            if let Some(s) = s {
                Cmd::new(op::REMOVE_SPHERE).i(s).run();
            }
        }
    }

    fn update_missions(&mut self, my_pos: Vec3) {
        if self.markers_dirty {
            self.markers_dirty = false;
            for (m, b, s) in self.markers.iter_mut() {
                let p = m.pos;
                *b = Some(Cmd::new(op::ADD_BLIP_FOR_COORD).f(p.x).f(p.y).f(p.z).out(0).run().handle(0));
                *s = Some(Cmd::new(op::ADD_SPHERE).f(p.x).f(p.y).f(p.z).f(MISSION_START_RADIUS).out(0).run().handle(0));
            }
        }
        let hit = self.markers.iter().find(|(m, _, _)| m.pos.distance(my_pos) < MISSION_START_RADIUS).map(|(m, _, _)| (m.id.clone(), m.title.clone()));
        let entered = hit.is_some() && !self.in_marker;
        self.in_marker = hit.is_some();
        if !entered || self.mission.is_some() || self.last_start_request.elapsed() < Duration::from_secs(5) {
            return;
        }
        let (id, title) = hit.unwrap();
        self.last_start_request = Instant::now();
        crate::log!("walked into mission marker '{id}'");
        game::help_message(&format!("Starting co-op mission: {title}"));
        self.net.send(ClientMsg::StartMission { id }, true);
    }
}

// ---------------------------------------------------------------- helpers

/// The local CJ's clothes description (28 keys + fat + muscle).
fn read_clothes_desc(me: usize) -> Option<Vec<u32>> {
    unsafe {
        let pd: usize = crate::mem::read(me + game::PED_PLAYER_DATA);
        if pd < 0x10000 {
            return None;
        }
        let desc: usize = crate::mem::read(pd + 4);
        if desc < 0x10000 {
            return None;
        }
        Some((0..0x78).step_by(4).map(|i| crate::mem::read::<u32>(desc + i)).collect())
    }
}

fn garage_path() -> Option<std::path::PathBuf> {
    crate::log::dir().map(|d| d.join("garage.json"))
}

fn load_garage() -> Vec<protocol::SavedVehicle> {
    garage_path().and_then(|p| std::fs::read(p).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn save_garage(list: &[protocol::SavedVehicle]) {
    if let (Some(p), Ok(json)) = (garage_path(), serde_json::to_vec_pretty(list)) {
        let tmp = p.with_extension("json.tmp");
        if std::fs::write(&tmp, json).is_ok() {
            let _ = std::fs::rename(&tmp, &p);
        }
    }
}

/// Installed custom skins: (file name, internal name).
static SKINS: std::sync::OnceLock<Vec<(String, String)>> = std::sync::OnceLock::new();
/// internal name -> special character slot it's loaded in
static SPECIAL_SLOTS: std::sync::Mutex<Vec<(String, u8)>> = std::sync::Mutex::new(Vec::new());
/// Special slots we use. The game's missions use 1 to 5, and 10 for Big Smoke:
/// in that one, someone's skin turned into him.
const OUR_SLOTS: [u8; 4] = [9, 8, 7, 6];

/// Model id for a custom skin, loading it into a special-character slot.
fn custom_model(name: &str) -> Option<u16> {
    let internal = SKINS.get()?.iter().find(|(n, _)| n.eq_ignore_ascii_case(name))?.1.clone();
    let mut slots = SPECIAL_SLOTS.lock().unwrap();
    let mut fresh = false;
    let slot = match slots.iter().find(|(n, _)| *n == internal) {
        Some((_, s)) => *s,
        None => {
            fresh = true;
            let free = OUR_SLOTS.iter().copied().find(|s| !slots.iter().any(|(_, t)| t == s));
            let s = match free {
                Some(s) => s,
                None => {
                    // all in use: recycle the oldest
                    let (_, s) = slots.remove(0);
                    s
                }
            };
            slots.push((internal.clone(), s));
            s
        }
    };
    let model = 290 + slot as u16 - 1;
    // (another mod's script can still have put someone else in it)
    let theirs = game::special_key(model) != game::name_key(&internal);
    if fresh || theirs || !Cmd::new(op::HAS_SPECIAL_CHARACTER_LOADED).i(slot as i32).run().cond {
        if theirs && !fresh {
            crate::log!("custom skin '{name}': slot {slot} had someone else in it");
        }
        Cmd::new(op::LOAD_SPECIAL_CHARACTER).i(slot as i32).s(&internal).run();
        // (a skin the game has no file for leaves the slot as it was)
        if game::special_key(model) == game::name_key(&internal) {
            Cmd::new(op::LOAD_ALL_MODELS_NOW).run();
        }
    }
    if game::special_key(model) != game::name_key(&internal) || !Cmd::new(op::HAS_SPECIAL_CHARACTER_LOADED).i(slot as i32).run().cond {
        crate::log!("custom skin '{name}' ({internal}) failed to load into slot {slot}");
        slots.retain(|(n, _)| *n != internal);
        return None;
    }
    Some(model)
}

/// Slots for our copies of the host's characters: the ones missions use, as
/// ours has none of its own on then.
const STORY_SLOTS: std::ops::RangeInclusive<u8> = 1..=5;

/// Model id for one of the story's characters, by the key of their name.
fn story_character(key: u32) -> Option<u16> {
    let model = |slot: u8| 290 + slot as u16 - 1;
    let loaded = |slot: u8| Cmd::new(op::HAS_SPECIAL_CHARACTER_LOADED).i(slot as i32).run().cond;
    // (a script of ours can have changed who's in them)
    let slot = match STORY_SLOTS.clone().find(|s| game::special_key(model(*s)) == key) {
        Some(s) => s,
        None => STORY_SLOTS.clone().find(|s| !game::has_file(model(*s))).or_else(|| STORY_SLOTS.clone().find(|s| !game::model_in_use(model(*s))))?,
    };
    if game::special_key(model(slot)) != key || !loaded(slot) {
        let name = game::special_name(key)?;
        crate::log!("story: {name} is character {slot} here");
        Cmd::new(op::LOAD_SPECIAL_CHARACTER).i(slot as i32).s(&name).run();
        Cmd::new(op::LOAD_ALL_MODELS_NOW).run();
    }
    loaded(slot).then(|| model(slot))
}

/// A saved look: CJ's exactly as he was, haircut and tattoos too.
fn wear(look: &Appearance) {
    let desc = look.cj_desc.as_ref().filter(|d| d.len() == 0x78 / 4 && look.skin == CJ_SKIN && look.custom.is_none());
    let Some(d) = desc else { return apply_local_appearance(look) };
    Cmd::new(op::SET_PLAYER_MODEL).i(0).i(0).run();
    unsafe {
        let pd = game::player_ped().map_or(0, |me| crate::mem::read::<usize>(me + game::PED_PLAYER_DATA));
        let to = if pd > 0x10000 { crate::mem::read::<usize>(pd + 4) } else { 0 };
        if to < 0x10000 {
            return apply_local_appearance(look);
        }
        for (i, k) in d.iter().enumerate() {
            crate::mem::write::<u32>(to + i * 4, *k);
        }
    }
    Cmd::new(op::BUILD_PLAYER_MODEL).i(0).run();
}

/// Changing model can drop weapons: hand back the ones that went missing.
fn give_back_weapons(pchar: Handle, had: &[(u8, u32)]) {
    let Some(me) = game::player_ped() else { return };
    let left = unsafe { game::weapons(me) }.0;
    for (ty, ammo) in had.iter().filter(|w| w.0 != 0 && !left.iter().any(|l| l.0 == w.0)) {
        if let Some((model, _)) = crate::profiles::weapon(*ty) {
            game::load_model(model);
            Cmd::new(op::GIVE_WEAPON_TO_CHAR).i(pchar).i(*ty as i32).i((*ammo).clamp(1, 99_999) as i32).run();
        }
    }
}

/// Run `f` with the local player as CJ, then turn them back into `look`. It
/// all happens inside one frame, so it's never drawn.
fn as_cj<T>(look: &Appearance, f: impl FnOnce() -> T) -> Option<T> {
    let me = game::player_ped()?;
    let model = unsafe { game::model(me) };
    if model == 0 {
        return Some(f());
    }
    let pchar = game::ped_handle(me)?;
    let (weapons, held) = unsafe { game::weapons(me) };
    Cmd::new(op::SET_PLAYER_MODEL).i(0).i(0).run();
    let r = f();
    let back = match look.custom.as_deref().and_then(custom_model) {
        Some(m) => m,
        None => {
            game::load_model(model);
            model
        }
    };
    Cmd::new(op::SET_PLAYER_MODEL).i(0).i(back as i32).run();
    give_back_weapons(pchar, &weapons);
    Cmd::new(op::SET_CURRENT_CHAR_WEAPON).i(pchar).i(held as i32).run();
    Some(r)
}

fn apply_local_appearance(app: &Appearance) {
    crate::log!("  apply appearance skin {} ({} clothes, custom {:?})", app.skin, app.clothes.len(), app.custom);
    if let Some(m) = app.custom.as_deref().and_then(custom_model) {
        Cmd::new(op::SET_PLAYER_MODEL).i(0).i(m as i32).run();
        return;
    }
    if app.skin == CJ_SKIN {
        Cmd::new(op::SET_PLAYER_MODEL).i(0).i(0).run();
        for c in &app.clothes {
            Cmd::new(op::GIVE_PLAYER_CLOTHES_OUTSIDE_SHOP).i(0).s(&c.texture).s(&c.model).i(c.body_part as i32).run();
        }
        Cmd::new(op::BUILD_PLAYER_MODEL).i(0).run();
    } else {
        game::load_model(app.skin);
        Cmd::new(op::SET_PLAYER_MODEL).i(0).i(app.skin as i32).run();
    }
}

const DEFAULT_CJ_CLOTHES: [(u8, &str, &str); 4] =
    [(0, "vest", "vest"), (1, "player_face", "head"), (2, "jeansdenim", "jeans"), (3, "sneakerbincblk", "sneaker")];

/// Create a CJ ped wearing `app`'s clothes. Every ped keeps its own copy of
/// its model, so: dress the local player in those clothes, rebuild, create the
/// ped from the rebuilt CJ model, then restore the local outfit exactly - all
/// inside one frame. Requires the local player to be CJ (see `as_cj`).
fn create_clothed_cj(app: &Appearance, at: Vec3) -> Option<Handle> {
    use crate::mem::{read, write};
    let me = game::player_ped()?;
    unsafe {
        let pd: usize = read(me + game::PED_PLAYER_DATA);
        if pd < 0x10000 {
            return None;
        }
        let desc: usize = read(pd + 4);
        if desc < 0x10000 {
            return None;
        }
        let saved: Vec<u32> = (0..0x78).step_by(4).map(|i| read::<u32>(desc + i)).collect();
        let restore = || {
            for (k, v) in saved.iter().enumerate() {
                write::<u32>(desc + k * 4, *v);
            }
        };
        if let Some(d) = app.cj_desc.as_ref().filter(|d| d.len() == 0x78 / 4) {
            // exact outfit: write the whole description
            for (k, v) in d.iter().enumerate() {
                write::<u32>(desc + k * 4, *v);
            }
            Cmd::new(op::BUILD_PLAYER_MODEL).i(0).run();
            let h = Cmd::new(op::CREATE_CHAR).i(game::PEDTYPE_CIVMALE).i(0).f(at.x).f(at.y).f(at.z).out(0).run().handle(0);
            restore();
            Cmd::new(op::BUILD_PLAYER_MODEL).i(0).run();
            return ped_valid(Some(h)).map(|(h, _)| h);
        }
        for i in (0..0x70).step_by(4) {
            write::<u32>(desc + i, 0);
        }
        for (p, t, m) in DEFAULT_CJ_CLOTHES {
            Cmd::new(op::GIVE_PLAYER_CLOTHES_OUTSIDE_SHOP).i(0).s(t).s(m).i(p as i32).run();
        }
        for c in &app.clothes {
            Cmd::new(op::GIVE_PLAYER_CLOTHES_OUTSIDE_SHOP).i(0).s(&c.texture).s(&c.model).i(c.body_part as i32).run();
        }
        if (0..0x70).step_by(4).all(|i| read::<u32>(desc + i) == 0) {
            crate::log!("clothes desc did not change; not building clothed CJ");
            restore();
            return None;
        }
        Cmd::new(op::BUILD_PLAYER_MODEL).i(0).run();
        let h = Cmd::new(op::CREATE_CHAR).i(game::PEDTYPE_CIVMALE).i(0).f(at.x).f(at.y).f(at.z).out(0).run().handle(0);
        restore();
        Cmd::new(op::BUILD_PLAYER_MODEL).i(0).run();
        ped_valid(Some(h)).map(|(h, _)| h)
    }
}

/// `look` is what the local player looks like, `last_as_cj` when they last had to be CJ for this.
fn spawn_remote_ped(rp: &mut RemotePlayer, at: Vec3, can_build_cj: bool, look: &Appearance, last_as_cj: &mut Instant) {
    if game::ped_slots_free() < 4 {
        return; // pool full: try next frame rather than crash the game
    }
    let mut h = None;
    rp.generic_cj = false;
    let custom = rp.appearance.custom.as_deref().and_then(custom_model);
    if let Some(m) = custom {
        let c = Cmd::new(op::CREATE_CHAR).i(game::PEDTYPE_CIVMALE).i(m as i32).f(at.x).f(at.y).f(at.z).out(0).run().handle(0);
        h = ped_valid(Some(c)).map(|(c, _)| c);
    } else if rp.appearance.custom.is_some() {
        crate::log!("{}: custom skin {:?} isn't installed here; using their base skin", rp.name, rp.appearance.custom);
    }
    if h.is_none() && rp.appearance.skin == CJ_SKIN {
        if can_build_cj {
            if game::player_ped().is_some_and(|me| unsafe { game::model(me) } != 0) {
                *last_as_cj = Instant::now();
            }
            h = as_cj(look, || create_clothed_cj(&rp.appearance, at)).flatten();
            if h.is_some() {
                crate::log!("{}: CJ built with {} clothing item(s)", rp.name, rp.appearance.clothes.len());
            }
        }
        rp.generic_cj = h.is_none();
    }
    // Can't dress them right now (the menu is open, or we're driving as
    // someone other than CJ...): a
    // stand-in for a moment, rebuilt in their real outfit as soon as we can.
    // (Cloning our own CJ showed them wearing *our* clothes.)
    let model = if rp.appearance.skin == CJ_SKIN { CJ_STAND_IN } else { rp.appearance.skin };
    let h = h.unwrap_or_else(|| {
        game::load_model(model);
        Cmd::new(op::CREATE_CHAR).i(game::PEDTYPE_CIVMALE).i(model as i32).f(at.x).f(at.y).f(at.z).out(0).run().handle(0)
    });
    if ped_valid(Some(h)).is_none() {
        crate::log!("failed to create ped for {} (model {model})", rp.name);
        return;
    }
    // Damage is owned by each player's own client; the stand-in is immune locally.
    // Bullets, explosions and melee land on it so the shooter's game can see
    // the hit (collect_hits); its health is topped up every frame.
    Cmd::new(op::SET_CHAR_PROOFS).i(h).b(false).b(true).b(false).b(true).b(false).run();
    Cmd::new(op::SET_CHAR_SUFFERS_CRITICAL_HITS).i(h).b(false).run();
    if let Some(p) = game::ped_ptr(h) {
        unsafe {
            crate::mem::write::<f32>(p + game::PED_MAX_HEALTH, STANDIN_HEALTH);
            crate::mem::write::<f32>(p + game::PED_HEALTH, STANDIN_HEALTH);
        }
    }
    game::no_reactions(h);
    // It fires where the real player aimed: no NPC spread, no NPC fire delay.
    Cmd::new(op::SET_CHAR_ACCURACY).i(h).i(100).run();
    Cmd::new(op::SET_CHAR_SHOOT_RATE).i(h).i(100).run();
    Cmd::new(op::SET_CHAR_HEADING).i(h).f(deg(rp.state.heading)).run();
    let b = Cmd::new(op::ADD_BLIP_FOR_CHAR).i(h).out(0).run().handle(0);
    Cmd::new(op::CHANGE_BLIP_COLOUR).i(b).i(PLAYER_BLIP_COLOUR).run();
    rp.blip = Some(b);
    remove_far_blip(rp);
    rp.ped = Some(h);
    rp.task_mode = 0;
    rp.seat_task = None;
    rp.crouched = false;
    rp.weapon = 0;
}

/// Where in the car this ped sits.
fn seat_in(vp: usize, ped: usize) -> Option<Seat> {
    unsafe {
        if crate::mem::read::<usize>(vp + game::VEH_DRIVER) == ped {
            return Some(Seat::Driver);
        }
        (0..MAX_PASSENGERS).find(|i| crate::mem::read::<usize>(vp + game::VEH_PASSENGERS + i * 4) == ped).map(|i| Seat::Passenger(i as u8))
    }
}

/// Empties a seat for `who`: whoever has it ends up next to the car. False if
/// that's us: only our own game gets us out.
fn turn_out(vp: usize, seat: Seat, who: usize) -> bool {
    let at = match seat {
        Seat::Driver => game::VEH_DRIVER,
        Seat::Passenger(i) => game::VEH_PASSENGERS + (i as usize).min(MAX_PASSENGERS - 1) * 4,
    };
    let occ: usize = unsafe { crate::mem::read(vp + at) };
    if occ == 0 || occ == who {
        return true;
    }
    if Some(occ) == game::player_ped() {
        return false;
    }
    if let Some(h) = game::ped_handle(occ) {
        let (p, (r, _, _)) = unsafe { (game::position(vp), game::rotation(vp)) };
        let out = p + r * if seat == Seat::Driver { -2.5 } else { 2.5 };
        Cmd::new(op::WARP_CHAR_FROM_CAR_TO_COORD).i(h).f(out.x).f(out.y).f(out.z).run();
    }
    true
}

fn playing_any(ped: Handle, anims: &[&str]) -> bool {
    anims.iter().any(|a| Cmd::new(op::IS_CHAR_PLAYING_ANIM).i(ped).s(a).run().cond)
}

/// Out of the car, until we hear where they go: what we last heard of them on
/// foot is from before they got in.
fn stay_put(rp: &mut RemotePlayer) {
    let Some((h, p)) = ped_valid(rp.ped) else { return };
    if Cmd::new(op::IS_CHAR_IN_ANY_CAR).i(h).run().cond {
        rp.timeline.clear();
        rp.state = OnFootState { pos: unsafe { game::position(p) }, heading: unsafe { game::heading(p) }, health: rp.state.health, armor: rp.state.armor, weapon: rp.state.weapon, ..Default::default() };
        rp.state_time = Instant::now();
    }
}

fn warp_into(ped: Handle, car: Handle, seat: Seat) {
    match seat {
        Seat::Driver => Cmd::new(op::WARP_CHAR_INTO_CAR).i(ped).i(car).run(),
        Seat::Passenger(i) => Cmd::new(op::WARP_CHAR_INTO_CAR_AS_PASSENGER).i(ped).i(car).i(i as i32).run(),
    };
}

/// Mirror the remote player's weapon, aiming, shooting and melee on the
/// stand-in. Guns fire real bullets locally (so they hit you here); melee
/// swings play the fight animation and damage you if you're in reach.
/// Returns true when combat owns the ped this frame.
fn remote_combat(rp: &mut RemotePlayer, ped: Handle, pp: usize, my_pos: Vec3) -> bool {
    let s = rp.state;
    if s.weapon != rp.weapon {
        if s.weapon == 0 {
            Cmd::new(op::REMOVE_ALL_CHAR_WEAPONS).i(ped).run();
        } else if let Some(m) = game::weapon_model(s.weapon) {
            game::load_model(m);
            Cmd::new(op::GIVE_WEAPON_TO_CHAR).i(ped).i(s.weapon as i32).i(9999).run();
            Cmd::new(op::SET_CURRENT_CHAR_WEAPON).i(ped).i(s.weapon as i32).run();
        }
        rp.weapon = s.weapon;
    }
    let fresh_press = s.firing && !rp.was_firing;
    rp.was_firing = s.firing;
    let cur = unsafe { game::position(pp) };

    if game::is_melee(s.weapon) {
        // A swing on each press, and repeated while held (combo).
        if s.firing && (fresh_press || rp.combat_time.elapsed() > Duration::from_millis(450)) {
            if (s.pos - cur).length_2d() > 2.0 {
                Cmd::new(op::SET_CHAR_COORDINATES).i(ped).f(s.pos.x).f(s.pos.y).f(s.pos.z - 1.0).run();
            }
            Cmd::new(op::SET_CHAR_HEADING).i(ped).f(deg(s.heading)).run();
            rp.combo = (rp.combo + 1) % 3;
            let (block, anim) = melee_anim(s.weapon, rp.combo);
            Cmd::new(op::TASK_PLAY_ANIM).i(ped).s(anim).s(block).f(8.0).b(false).b(false).b(false).b(false).i(-1).run();
            rp.combat_time = Instant::now();
            rp.task_mode = -1;
            // (damage is decided by the attacker's game and arrives as PlayerHit)
            let _ = my_pos;
            return true;
        }
        return rp.combat_time.elapsed() < Duration::from_millis(400);
    }

    // Guns.
    if s.aiming || s.firing {
        if (s.pos - cur).length_2d() > 1.5 {
            Cmd::new(op::SET_CHAR_COORDINATES).i(ped).f(s.pos.x).f(s.pos.y).f(s.pos.z - 1.0).run();
        }
        // rockets/grenades arrive as projectile events: the copy only aims
        let fires = s.firing && !matches!(s.weapon, 16..=18 | 35 | 36);
        let op_code = if fires { op::TASK_SHOOT_AT_COORD } else { op::TASK_AIM_GUN_AT_COORD };
        let mode = if fires { -3 } else { -2 };
        if rp.task_mode != mode || rp.combat_time.elapsed() > Duration::from_millis(250) || s.aim.distance(rp.task_target) > 1.0 {
            Cmd::new(op_code).i(ped).f(s.aim.x).f(s.aim.y).f(s.aim.z).i(1000).run();
            rp.combat_time = Instant::now();
            rp.task_mode = mode;
            rp.task_target = s.aim;
        }
        return true;
    }
    if rp.task_mode < 0 {
        Cmd::new(op::CLEAR_CHAR_TASKS).i(ped).run();
        rp.task_mode = 0;
    }
    false
}

const STANDIN_HEALTH: f32 = 1000.0;

/// Health written to followed cars last frame (by car pointer), and damage we
/// did to them since, for `Sync::send_vehicle_damage`.
static CAR_HEALTH: std::sync::Mutex<Vec<(usize, f32)>> = std::sync::Mutex::new(Vec::new());
static CAR_DAMAGE: std::sync::Mutex<Vec<(VehicleId, f32)>> = std::sync::Mutex::new(Vec::new());

/// A car someone else simulates: their health, burst tyres and explosion.
unsafe fn follow_damage(id: VehicleId, h: Handle, ptr: usize, t: &VehicleState) {
    let cur: f32 = crate::mem::read(ptr + game::VEH_HEALTH);
    if let Ok(mut list) = CAR_HEALTH.lock() {
        if let Some(e) = list.iter_mut().find(|e| e.0 == ptr) {
            if cur < e.1 - 1.0 && e.1 > 0.0 {
                if let Ok(mut d) = CAR_DAMAGE.lock() {
                    d.push((id, e.1 - cur));
                }
            }
            e.1 = t.health;
        } else {
            list.push((ptr, t.health));
            if list.len() > 64 {
                list.remove(0);
            }
        }
    }
    if t.t == 0 {
        return; // no real state yet
    }
    if t.health <= 0.0 {
        if !Cmd::new(op::IS_CAR_DEAD).i(h).run().cond {
            Cmd::new(op::EXPLODE_CAR).i(h).run();
        }
        return;
    }
    crate::mem::write::<f32>(ptr + game::VEH_HEALTH, t.health);
    game::set_tyres(ptr, t.tyres);
}

/// What our own body is doing, for `OnFootState::act`.
fn my_act(pchar: Handle, me: usize) -> u8 {
    use protocol::*;
    let hp: f32 = unsafe { crate::mem::read(me + game::PED_HEALTH) };
    if hp < 1.0 || Cmd::new(op::IS_CHAR_DEAD).i(pchar).run().cond {
        return ACT_DEAD;
    }
    if Cmd::new(op::IS_CHAR_IN_WATER).i(pchar).run().cond {
        return ACT_SWIM;
    }
    let any = |names: &[&str]| names.iter().any(|n| Cmd::new(op::IS_CHAR_PLAYING_ANIM).i(pchar).s(n).run().cond);
    if any(&["getup", "getup_front"]) {
        ACT_GETUP
    } else if any(&[
        "KO_skid_back", "KO_skid_front", "KO_shot_front", "KO_shot_face", "KO_shot_stom", "KO_spin_L", "KO_spin_R", "KD_left", "KD_right",
        "FLOOR_hit", "FLOOR_hit_f", "FALL_back", "FALL_front", "FALL_collapse", "BIKE_fall_off", "CAR_fallout_LHS", "CAR_fallout_RHS", "EV_dive",
    ]) {
        ACT_DOWN
    } else if any(&["CLIMB_jump", "CLIMB_Pull", "CLIMB_Stand", "CLIMB_idle", "CLIMB_jump_B", "CLIMB_Stand_finish"]) {
        ACT_CLIMB
    } else if any(&["JUMP_launch", "JUMP_launch_R", "JUMP_glide"]) {
        ACT_JUMP
    } else if any(&["FALL_fall", "FALL_glide", "FALL_skyDive"]) {
        ACT_FALL
    } else {
        ACT_NONE
    }
}

/// Play the same jump / fall / climb / knockdown / death as the real player,
/// pinned to their real position (walking there would float up walls).
fn remote_act(rp: &mut RemotePlayer, ped: Handle, pp: usize) -> bool {
    use protocol::*;
    let act = rp.state.act;
    if act == ACT_NONE || act == ACT_SWIM {
        if rp.act != ACT_NONE && rp.act != ACT_SWIM {
            Cmd::new(op::CLEAR_CHAR_TASKS).i(ped).run();
            rp.task_mode = 0;
        }
        rp.act = act;
        return false;
    }
    if act != rp.act {
        rp.act = act;
        let (anim, looped, hold) = match act {
            ACT_JUMP => ("JUMP_launch", false, true),
            ACT_FALL => ("FALL_fall", true, false),
            ACT_CLIMB => ("CLIMB_Pull", false, true),
            ACT_DOWN => ("KO_skid_back", false, true),
            ACT_DEAD => ("KO_shot_front", false, true),
            _ => ("getup", false, true),
        };
        Cmd::new(op::TASK_PLAY_ANIM).i(ped).s(anim).s("PED").f(6.0).b(looped).b(false).b(false).b(hold).i(-1).run();
        rp.task_mode = -5;
    }
    let p = rp.state.pos;
    unsafe {
        let m = game::matrix(pp);
        if m != 0 && (game::position(pp).distance(p) > 0.15) {
            crate::mem::write::<f32>(m + game::MAT_POS, p.x);
            crate::mem::write::<f32>(m + game::MAT_POS + 4, p.y);
            crate::mem::write::<f32>(m + game::MAT_POS + 8, p.z);
        }
    }
    Cmd::new(op::SET_CHAR_HEADING).i(ped).f(deg(rp.state.heading)).run();
    true
}

/// A seated stand-in mirrors the real player's drive-by: weapon out and
/// firing at their aim point while they shoot, put away when they stop.
fn remote_drive_by(rp: &mut RemotePlayer, ped: Handle, seat: Seat) {
    let active = rp.car_combat.filter(|(_, f, _, t)| *f && t.elapsed() < Duration::from_millis(500));
    match active {
        Some((weapon, _, aim, _)) if weapon != 0 && !game::is_melee(weapon) => {
            if rp.weapon != weapon {
                if let Some(m) = game::weapon_model(weapon) {
                    if !game::request_model(m) {
                        return;
                    }
                }
                Cmd::new(op::GIVE_WEAPON_TO_CHAR).i(ped).i(weapon as i32).i(9999).run();
                Cmd::new(op::SET_CURRENT_CHAR_WEAPON).i(ped).i(weapon as i32).run();
                rp.weapon = weapon;
            }
            if rp.driveby_time.elapsed() > Duration::from_millis(400) {
                let right_side = !matches!(seat, Seat::Driver);
                Cmd::new(op::TASK_DRIVE_BY).i(ped).i(-1).i(-1).f(aim.x).f(aim.y).f(aim.z).f(0.0).i(4).b(right_side).i(100).run();
                rp.driveby_time = Instant::now();
            }
        }
        _ => {
            if rp.driveby_time.elapsed() < Duration::from_secs(5) && rp.weapon != 0 {
                // stopped shooting: put the gun away (ends the drive-by)
                Cmd::new(op::REMOVE_ALL_CHAR_WEAPONS).i(ped).run();
                rp.weapon = 0;
                rp.driveby_time = Instant::now() - Duration::from_secs(10);
            }
        }
    }
}

/// The weapon's own swing animation (names checked against the game's .ifp
/// files); falls back to the fist swing while a block is still loading.
fn melee_anim(weapon: u8, combo: u8) -> (&'static str, &'static str) {
    let c = combo as usize % 3;
    let (block, names): (&str, [&str; 3]) = match weapon {
        2 | 3 | 5 | 6 | 7 | 15 => ("BASEBALL", ["Bat_1", "Bat_2", "Bat_3"]),
        4 => ("KNIFE", ["knife_1", "knife_2", "knife_3"]),
        8 => ("SWORD", ["sword_1", "sword_2", "sword_3"]),
        9 => ("CHAINSAW", ["CSAW_1", "CSAW_2", "CSAW_3"]),
        10..=13 => ("DILDO", ["DILDO_1", "DILDO_2", "DILDO_3"]),
        _ => ("PED", ["FightA_1", "FightA_2", "FightA_3"]),
    };
    if block != "PED" && !Cmd::new(op::HAS_ANIMATION_LOADED).s(block).run().cond {
        Cmd::new(op::REQUEST_ANIMATION).s(block).run();
        return ("PED", ["FightA_1", "FightA_2", "FightA_3"][c]);
    }
    (block, names[c])
}

const PLAYER_BLIP_COLOUR: i32 = 6; // cyan

/// Have they left where we last saw them, `seen`? True when the server has sent
/// nothing of them for a bit (they're out of range) and its map position is
/// somewhere else.
fn moved_on(seen: Vec3, far_pos: Option<Vec3>, heard: Instant) -> bool {
    heard.elapsed() > Duration::from_millis(1500) && far_pos.is_some_and(|p| (p - seen).length_2d() > 80.0)
}

fn remove_far_blip(rp: &mut RemotePlayer) {
    if let Some((b, _, _)) = rp.far_blip.take() {
        Cmd::new(op::REMOVE_BLIP).i(b).run();
    }
}

/// Keep a map blip on players whose ped isn't streamed in (far away).
fn update_far_blip(rp: &mut RemotePlayer) {
    if rp.ped.is_some() {
        remove_far_blip(rp);
        return;
    }
    let pos = match rp.far_pos {
        Some(p) => p,
        None if rp.has_state => rp.state.pos,
        None => return,
    };
    if let Some((_, at, t)) = rp.far_blip {
        if at.distance(pos) < 10.0 || t.elapsed() < Duration::from_millis(900) {
            return;
        }
    }
    remove_far_blip(rp);
    let b = Cmd::new(op::ADD_BLIP_FOR_COORD).f(pos.x).f(pos.y).f(pos.z).out(0).run().handle(0);
    Cmd::new(op::CHANGE_BLIP_COLOUR).i(b).i(PLAYER_BLIP_COLOUR).run();
    Cmd::new(op::CHANGE_BLIP_DISPLAY).i(b).i(2).run(); // radar/map only, no 3D marker
    rp.far_blip = Some((b, pos, Instant::now()));
}

fn destroy_remote_ped(rp: &mut RemotePlayer) {
    remove_far_blip(rp);
    if let Some(b) = rp.blip.take() {
        Cmd::new(op::REMOVE_BLIP).i(b).run();
    }
    if let Some((h, _)) = ped_valid(rp.ped.take()) {
        Cmd::new(op::DELETE_CHAR).i(h).run();
    }
}

/// Drive the stand-in ped with native locomotion tasks toward where the real
/// player is (slightly extrapolated), so the game's own walk/run/sprint blend plays.
fn steer_remote_ped(rp: &mut RemotePlayer, ped: Handle, pp: usize) {
    let dt = rp.steered.elapsed().as_secs_f32().min(0.1);
    rp.steered = Instant::now();
    let age = rp.state_time.elapsed().as_secs_f32().min(0.4);
    let target = rp.state.pos + rp.state.vel * age;
    let cur = unsafe { game::position(pp) };
    let err = target - cur;
    let dist = err.length_2d();

    if dist > 8.0 || err.z.abs() > 5.0 {
        stand_still(rp, ped);
        Cmd::new(op::SET_CHAR_COORDINATES).i(ped).f(target.x).f(target.y).f(target.z - 1.0).run();
        Cmd::new(op::SET_CHAR_HEADING).i(ped).f(deg(rp.state.heading)).run();
        return;
    }

    if rp.state.crouched != rp.crouched {
        Cmd::new(op::TASK_TOGGLE_DUCK).i(ped).b(rp.state.crouched).run();
        rp.crouched = rp.state.crouched;
    }

    // The walking itself is the game's, at its own speed, which isn't quite the
    // real player's (CJ runs faster than most). Without this the copy trails
    // metres behind or overtakes them and turns back. Little by little, so it
    // doesn't show.
    let ease = |gain: f32, most: f32| {
        let step = err * (gain * dt).min(1.0);
        let step = step * (most * dt / step.length_2d().max(1e-6)).min(1.0);
        unsafe { game::shift(pp, step.x, step.y) };
    };

    let speed = rp.state.vel.length_2d();
    rp.pace = MoveState::follow(rp.pace, speed);
    if rp.pace == MoveState::Still {
        if dist > 1.5 {
            // walk to the exact spot (past it, they'd pace back and forth)
            let mode = if dist > 4.0 { game::MOVE_RUN } else { game::MOVE_WALK };
            if mode != rp.task_mode || target.distance(rp.task_target) > 0.5 || rp.task_time.elapsed() > Duration::from_secs(2) {
                walk_to(rp, ped, target, Vec3::ZERO, mode);
            }
            return;
        }
        stand_still(rp, ped);
        if dist > 0.02 {
            ease(6.0, 3.0);
        }
        let h = unsafe { game::heading(pp) };
        if wrap_angle(rp.state.heading - h).abs() > 0.25 {
            Cmd::new(op::SET_CHAR_HEADING).i(ped).f(deg(rp.state.heading)).run();
        }
        return;
    }

    let mode = match rp.pace {
        MoveState::Still | MoveState::Walk => game::MOVE_WALK,
        MoveState::Run => game::MOVE_RUN,
        MoveState::Sprint => game::MOVE_SPRINT,
    };
    ease(5.0, 2.0 + 2.0 * dist);
    // Aim well past them, so the copy never gets there and slows down; a new
    // order only when they turn, change pace, or it's nearly there after all.
    let dir = Vec3::new(rp.state.vel.x, rp.state.vel.y, 0.0) * (1.0 / speed.max(0.01));
    let left = rp.task_target - cur;
    let turned = dir.x * rp.task_dir.x + dir.y * rp.task_dir.y < 0.985;
    if mode != rp.task_mode || turned || left.x * dir.x + left.y * dir.y < 4.0 || rp.task_time.elapsed() > Duration::from_secs(3) {
        walk_to(rp, ped, target + dir * 10.0, dir, mode);
    }
}

fn walk_to(rp: &mut RemotePlayer, ped: Handle, goal: Vec3, dir: Vec3, mode: i32) {
    Cmd::new(op::TASK_GO_STRAIGHT_TO_COORD).i(ped).f(goal.x).f(goal.y).f(goal.z).i(mode).i(20000).run();
    rp.task_target = goal;
    rp.task_dir = dir;
    rp.task_mode = mode;
    rp.task_time = Instant::now();
}

/// Takes back the order to walk: left alone, it goes on for 20 seconds.
fn stand_still(rp: &mut RemotePlayer, ped: Handle) {
    if rp.task_mode != 0 {
        Cmd::new(op::CLEAR_CHAR_TASKS).i(ped).run();
        rp.task_mode = 0;
    }
}

fn spawn_vehicle(id: VehicleId, model: u16, colors: [u8; 2], pos: Vec3, heading: f32) -> Option<Handle> {
    if !(400..=611).contains(&model) {
        return None;
    }
    game::load_model(model);
    let h = game::with_same_luck(id, || Cmd::new(op::CREATE_CAR).i(model as i32).f(pos.x).f(pos.y).f(pos.z).out(0).run().handle(0));
    veh_valid(Some(h))?;
    Cmd::new(op::SET_CAR_HEADING).i(h).f(deg(heading)).run();
    Cmd::new(op::SET_CAR_COLOURS).i(h).i(colors[0] as i32).i(colors[1] as i32).run();
    Some(h)
}

fn destroy_vehicle_local(v: &mut NetVehicle, players: &mut HashMap<PlayerId, RemotePlayer>) {
    if !v.spawned_by_us {
        // Not ours to delete (parked / mission car): just stop tracking it.
        v.handle = None;
        if let Some((n, _)) = ped_valid(v.npc.take()) {
            Cmd::new(op::DELETE_CHAR).i(n).run();
        }
        return;
    }
    let Some((h, _)) = veh_valid(v.handle.take()) else {
        v.npc = None;
        return;
    };
    // Remove our stand-in peds from the car first so nothing dangles.
    for rp in players.values_mut() {
        if let Some((ph, _)) = ped_valid(rp.ped) {
            if Cmd::new(op::IS_CHAR_IN_CAR).i(ph).i(h).run().cond {
                destroy_remote_ped(rp);
            }
        }
    }
    if let Some((n, _)) = ped_valid(v.npc.take()) {
        Cmd::new(op::DELETE_CHAR).i(n).run();
    }
    let pchar = game::player_char();
    if !Cmd::new(op::IS_CHAR_IN_CAR).i(pchar).i(h).run().cond {
        Cmd::new(op::DELETE_CAR).i(h).run();
    }
}

/// Any vehicle within `r` metres of `p`.
fn vehicle_within(p: Vec3, r: f32) -> bool {
    let Some(pool) = (unsafe { game::Pool::vehicles() }) else { return false };
    let near = unsafe { pool.iter().any(|v| game::position(v).distance(p) < r) };
    near
}

/// No vehicle within `r` metres of `p` in our world.
fn spot_clear(p: Vec3, r: f32) -> bool {
    spot_clear_but(p, r, 0)
}

/// ... not counting the car `me`.
fn spot_clear_but(p: Vec3, r: f32, me: usize) -> bool {
    let Some(pool) = (unsafe { game::Pool::vehicles() }) else { return true };
    let clear = unsafe { pool.iter().all(|v| v == me || game::position(v).distance(p) > r) };
    clear
}

fn delete_net_ped(p: &mut NetPedLocal) {
    if let Some((h, _)) = ped_valid(p.handle.take()) {
        Cmd::new(op::DELETE_CHAR).i(h).run();
    }
}

fn find_local_vehicle(model: u16, pos: Vec3, known: &HashMap<VehicleId, NetVehicle>) -> Option<Handle> {
    let pool = unsafe { game::Pool::vehicles()? };
    let found = unsafe {
        pool.iter()
            .filter(|&p| game::model(p) == model && game::position(p).distance(pos) < 4.0)
            .filter_map(game::vehicle_handle)
            .find(|h| !known.values().any(|v| v.handle == Some(*h)))
    };
    found
}

/// Server traffic: the NPC driver uses the game's native driving AI toward the
/// next lane waypoint on the *server's planned route*, so it takes the same
/// turns. Snapping only happens for big drift, and only out of the player's sight.
/// Bring the local car in line with its replicated tuning. Non-blocking: if a
/// part's model isn't streamed in yet it's requested and we try again next frame.
unsafe fn apply_tuning(v: &mut NetVehicle, h: Handle, ptr: usize, data: &gamedata::TuningData) {
    let bike = crate::wheels::is_bike(ptr);
    let takes = |p: &u16| crate::wheels::available(*p) && bike == gamedata::wheels::is_bike(*p);
    let want: Vec<u16> = v.tuning.parts.iter().flat_map(|&p| std::iter::once(p).chain(data.linked(p))).filter(takes).collect();
    let (old_parts, old_t) = match &v.applied {
        Some((ah, t, _)) if *ah == h => (t.parts.iter().flat_map(|&p| std::iter::once(p).chain(data.linked(p))).filter(takes).collect::<Vec<u16>>(), Some(t.clone())),
        _ => (vec![], None),
    };
    let mut ready = true;
    for &m in want.iter().filter(|m| !old_parts.contains(m)) {
        if !Cmd::new(op::HAS_VEHICLE_MOD_LOADED).i(m as i32).run().cond {
            Cmd::new(op::REQUEST_VEHICLE_MOD).i(m as i32).run();
            ready = false;
        }
    }
    if !ready {
        return;
    }
    if v.applied.as_ref().is_none_or(|a| a.0 != h) {
        v.bike_wheels = None; // another bike
    }
    if bike {
        let on = want.last().copied();
        if on != v.bike_wheels {
            crate::wheels::fit_bike(ptr, on);
            v.bike_wheels = on;
        }
        for m in &want {
            Cmd::new(op::MARK_VEHICLE_MOD_AS_NO_LONGER_NEEDED).i(*m as i32).run();
        }
    }
    for &m in old_parts.iter().filter(|m| !bike && !want.contains(m)) {
        Cmd::new(op::REMOVE_VEHICLE_MOD).i(h).i(m as i32).run();
    }
    for &m in want.iter().filter(|m| !bike && !old_parts.contains(m)) {
        Cmd::new(op::ADD_VEHICLE_MOD).i(h).i(m as i32).out(0).run();
        Cmd::new(op::MARK_VEHICLE_MOD_AS_NO_LONGER_NEEDED).i(m as i32).run();
    }
    let t = &v.tuning;
    let paint_changed = old_t.as_ref().map(|o| o.paintjob) != Some(t.paintjob);
    if paint_changed && (t.paintjob.is_some() || old_t.is_some()) {
        Cmd::new(op::GIVE_VEHICLE_PAINTJOB).i(h).i(t.paintjob.map(|j| j as i32).unwrap_or(-1)).run();
    }
    let old_colors = match &v.applied {
        Some((ah, _, c)) if *ah == h => Some(*c),
        _ => None,
    };
    if old_colors != Some(v.colors) {
        Cmd::new(op::SET_CAR_COLOURS).i(h).i(v.colors[0] as i32).i(v.colors[1] as i32).run();
    }
    if !v.traffic && old_t.as_ref().map(|o| o.armour) != Some(t.armour) && (t.armour || old_t.is_some()) {
        let a = t.armour;
        Cmd::new(op::SET_CAR_PROOFS).i(h).b(a).b(a).b(a).b(a).b(a).run();
    }
    if old_t.as_ref().map(|o| o.bulletproof_tyres) != Some(t.bulletproof_tyres) && (t.bulletproof_tyres || old_t.is_some()) {
        Cmd::new(op::SET_CAN_BURST_CAR_TYRES).i(h).b(!t.bulletproof_tyres).run();
    }
    let _ = ptr;
    crate::log!("tuning applied to car {h}: parts {:?} paint {:?} colours {:?}", want, t.paintjob, v.colors);
    v.applied = Some((h, t.clone(), v.colors));
}

/// Engine and brake upgrades, applied by whoever drives (their physics is the
/// one everyone else follows).
unsafe fn tuning_physics(ptr: usize, t: &protocol::Tuning, dt: f32) {
    if t.engine == 0 && t.brakes == 0 {
        return;
    }
    let f = game::forward(ptr);
    let vel = game::velocity(ptr);
    let along = vel.x * f.x + vel.y * f.y + vel.z * f.z;
    let gas = crate::mem::read::<f32>(ptr + game::VEH_GAS);
    let brake = crate::mem::read::<f32>(ptr + game::VEH_BRAKE);
    let mut dv = 0.0;
    if t.engine > 0 && gas > 0.1 && along > -0.5 {
        // +2.2 m/s^2 per stage, fading out toward a raised top speed
        let top = 50.0 + t.engine as f32 * 9.0;
        let fade = (1.0 - along / top).clamp(0.0, 1.0);
        dv += t.engine as f32 * 2.2 * gas * fade * dt;
    }
    if t.brakes > 0 && brake > 0.1 && along > 1.0 {
        dv -= (t.brakes as f32 * 4.0 * brake * dt).min(along - 0.5);
    }
    if dv != 0.0 {
        game::set_velocity(ptr, vel + f * dv);
    }
}

/// Aircraft, boats and trains: no coast assist.
const NOT_ROAD_VEHICLES: &[u16] = &[
    417, 425, 447, 469, 487, 488, 497, 548, 563, // helicopters
    460, 476, 511, 512, 513, 519, 520, 553, 577, 592, 593, // planes
    430, 446, 452, 453, 454, 472, 473, 484, 493, 595, // boats
    449, 537, 538, 569, 570, 590, // trains / trams
];

/// The base game slows a car hard as soon as the accelerator is released
/// (engine braking). While rolling with no pedal pressed, give most of that
/// back so the car coasts. Slopes, crashes and real braking are untouched.
unsafe fn coast_assist(ptr: usize, dt: f32) {
    static PREV: std::sync::Mutex<Option<(usize, f32)>> = std::sync::Mutex::new(None);
    let Ok(mut prev) = PREV.lock() else { return };
    if NOT_ROAD_VEHICLES.contains(&game::model(ptr)) || dt < 0.001 {
        *prev = None;
        return;
    }
    let (_, f, up) = game::rotation(ptr);
    let vel = game::velocity(ptr);
    let mut along = vel.x * f.x + vel.y * f.y + vel.z * f.z;
    let gas = crate::mem::read::<f32>(ptr + game::VEH_GAS);
    let brake = crate::mem::read::<f32>(ptr + game::VEH_BRAKE);
    let coasting = gas.abs() < 0.05 && brake < 0.05 && !game::handbrake(ptr) && along > 3.0 && up.z > 0.7;
    if let Some((p, last)) = *prev {
        if p == ptr && coasting {
            let decel = (last - along) / dt; // m/s^2, positive = slowing
            let slope = 9.81 * f.z; // uphill slows you down naturally
            // leave ~0.7 m/s^2 of rolling drag; ignore crashes (huge decel)
            let engine = decel - slope.max(0.0) - 0.7;
            if engine > 0.0 && decel < 12.0 {
                let add = (engine * 0.8).min(5.0) * dt;
                game::set_velocity(ptr, vel + f * add);
                along += add;
            }
        }
    }
    *prev = Some((ptr, along));
}

/// Point `dist` metres along the polyline (clamped to its end).
fn walk_path(path: &[Vec3], mut dist: f32) -> Vec3 {
    for w in path.windows(2) {
        let seg = w[1] - w[0];
        let len = seg.length();
        if dist <= len && len > 1e-3 {
            return w[0] + seg * (dist / len);
        }
        dist -= len;
    }
    *path.last().unwrap()
}

/// Something a traffic car might run into.
struct Thing {
    ptr: usize,
    pos: Vec3,
    vel: Vec3,
    /// zero for someone on foot
    facing: Vec3,
    /// traffic that's where the server has it
    on_course: bool,
}

/// The most speed that lets this traffic car stop behind whatever is really in
/// front of it here. The server knows its own cars and the players', not the
/// game's parked ones or where a crash has thrown them.
unsafe fn room_ahead(v: &NetVehicle, ptr: usize, things: &[Thing]) -> f32 {
    let cur = game::position(ptr);
    let f = game::forward(ptr);
    let f = Vec3::new(f.x, f.y, 0.0).normalized();
    let mut route = vec![v.target.pos];
    route.extend(v.waypoints.iter().copied());
    // from its bumper to its lane a little way on, then along that
    let at = walk_path(&route, 0.0).distance(cur).min(4.0);
    let mut path = vec![cur, cur + f * 2.5];
    path.extend([8.0, 12.0, 17.0, 23.0].iter().map(|d| walk_path(&route, d - at)).filter(|p| {
        let d = *p - cur;
        d.x * f.x + d.y * f.y > 3.0
    }));
    let mut limit = f32::MAX;
    for t in things.iter().filter(|t| t.ptr != ptr && t.pos.distance(cur) < 28.0) {
        let Some((along, dir)) = protocol::road::in_the_way(&path, t.pos, t.facing) else { continue };
        let speed = t.vel.x * dir.x + t.vel.y * dir.y;
        if !t.on_course {
            limit = limit.min(protocol::road::speed_behind(along, speed));
        } else if t.facing.x * dir.x + t.facing.y * dir.y > 0.5 {
            // the server keeps these apart; this is for when we've lagged behind
            limit = limit.min(protocol::road::speed_behind(along + 2.5, speed).max(1.0));
        }
    }
    limit
}

/// A traffic car that something has run into is left to the game's physics for
/// a bit, so it's shoved, spun and dented like any other. True: just been hit.
unsafe fn traffic_hit(v: &mut NetVehicle, ptr: usize, calm: &[usize]) -> bool {
    let now = Instant::now();
    let vel = game::velocity(ptr);
    let by: usize = crate::mem::read(ptr + game::PHYS_HIT_BY);
    let by_car = by != 0 && crate::mem::read::<u8>(by + game::ENT_TYPE) & 7 == game::TYPE_VEHICLE;
    // how much the crash changed its speed (while we're steering it)
    let jolt = v.given.take().map_or(0.0, |g| (vel - g).length_2d());
    let hit = if by_car && calm.contains(&by) {
        jolt > 5.0
    } else if by_car {
        jolt > 0.3 || v.knocked.is_some()
    } else {
        by == 0 && jolt > 3.5 // an explosion, say
    };
    // A bad crash wrecks it, but only being shot or blown up sets it alight.
    let health: f32 = crate::mem::read(ptr + game::VEH_HEALTH);
    if by != 0 && health < 400.0 && v.health > health {
        crate::mem::write(ptr + game::VEH_HEALTH, v.health.min(400.0));
    }
    v.health = crate::mem::read(ptr + game::VEH_HEALTH);
    if hit {
        if v.knocked.is_none() {
            crate::log!("traffic hit: {jolt:.1} m/s");
        }
        let since = v.knocked.map_or(now, |k| k.1);
        let rest = Duration::from_secs_f32((1.5 + jolt * 0.25).min(3.5));
        let until = v.knocked.map_or(now + rest, |k| k.0.max(now + Duration::from_millis(1200)));
        v.knocked = Some((until, since));
        game::set_status(ptr, game::STATUS_PLAYER_REMOTE);
    }
    if let Some((until, since)) = v.knocked {
        // the driver's shaken: no pedals until it's nearly stopped
        crate::mem::write::<f32>(ptr + game::VEH_GAS, 0.0);
        crate::mem::write::<f32>(ptr + game::VEH_BRAKE, if vel.length_2d() < 1.5 && now > until { 0.5 } else { 0.0 });
        game::set_drive_flags(ptr, false);
        let still = vel.length_2d() < 3.0;
        if now > until && (still || now - since > Duration::from_secs(8)) {
            v.knocked = None;
        }
    }
    hit
}

unsafe fn steer_traffic(v: &mut NetVehicle, h: Handle, ptr: usize, my_pos: Vec3, dt: f32, limit: f32) {
    let age = v.target_time.elapsed().as_secs_f32().min(1.0);
    let (dx, dy) = dir_from_heading(v.heading);
    let dir = Vec3::new(dx, dy, 0.0);
    let predicted = v.target.pos + dir * (v.speed * age);
    let cur = game::position(ptr);
    let err = (predicted - cur).length_2d();
    let unseen = cur.distance(my_pos) > 90.0 && predicted.distance(my_pos) > 90.0;
    // Upside down or on its side: put it back on its wheels (prevents the burn-out explosion).
    let (_, _, up) = game::rotation(ptr);
    if up.z < 0.3 {
        let p = game::position(ptr);
        if !spot_clear_but(p, 5.0, ptr) {
            // not on top of the others: it lies there, and doesn't burn out
            let health: f32 = crate::mem::read(ptr + game::VEH_HEALTH);
            if health > 0.0 && health < 400.0 && v.health >= 300.0 {
                crate::mem::write(ptr + game::VEH_HEALTH, 400.0f32);
            }
            v.astray = v.astray.max(6.0);
            return;
        }
        Cmd::new(op::SET_CAR_COORDINATES).i(h).f(p.x).f(p.y).f(p.z + 1.0).run();
        Cmd::new(op::SET_CAR_HEADING).i(h).f(deg(v.heading)).run();
        return;
    }
    let _ = predicted;
    let mut path: Vec<Vec3> = Vec::with_capacity(v.waypoints.len() + 1);
    path.push(v.target.pos);
    path.extend(v.waypoints.iter().copied());
    let goal = walk_path(&path, v.speed * age);
    let look = walk_path(&path, v.speed * age + (v.speed * 0.8).max(5.0));
    let goal_err = (goal - cur).length_2d();
    // Knocked well off its road (crash, shoved, physics glitch): put it back
    // on the road rather than dragging it sideways through everything.
    // The same if it's been wedged somewhere for a while.
    v.astray = goal_err;
    let wedged = goal_err > 1.5 && v.stuck.is_some_and(|t| t.elapsed() > Duration::from_secs(12)) && goal.distance(my_pos) > 8.0;
    if (goal_err > 30.0 || (goal_err > 12.0 && unseen) || wedged) && spot_clear_but(goal, 5.5, ptr) {
        v.stuck = None;
        let d = Vec3::new(look.x - goal.x, look.y - goal.y, 0.0);
        let d = if d.length_2d() > 0.5 { d.normalized() } else { dir };
        Cmd::new(op::SET_CAR_COORDINATES).i(h).f(goal.x).f(goal.y).f(goal.z).run();
        Cmd::new(op::SET_CAR_HEADING).i(h).f(deg(protocol::heading_from_dir(d.x, d.y))).run();
        game::set_velocity(ptr, d * v.speed);
        v.ai_time = Instant::now() - Duration::from_secs(10);
        return;
    }
    let _ = err;
    // Follow the server's road path directly (the game's own AI cut corners,
    // left the road and picked its own turns). The car stays a physics object,
    // so it still collides, bumps and can be shot or jacked.
    game::set_status(ptr, game::STATUS_PLAYER_REMOTE);
    let mut fwd2 = Vec3::new(look.x - cur.x, look.y - cur.y, 0.0);
    if fwd2.length_2d() < 0.5 || v.speed < 0.3 {
        fwd2 = dir;
    }
    let fwd2 = fwd2.normalized();
    // Turn toward the road smoothly, keeping the car's own pitch/roll.
    let (_, cf, cu) = game::rotation(ptr);
    let cf2 = Vec3::new(cf.x, cf.y, 0.0).normalized();
    let turn = 1.0 - 0.8f32.powf(dt * 60.0); // the same at any frame rate
    // no faster than a car can turn: one that's been spun round drives round
    let angle = (cf2.x * fwd2.x + cf2.y * fwd2.y).clamp(-1.0, 1.0).acos();
    let most = (0.7 + game::velocity(ptr).length_2d() * 0.25) * dt;
    let turn = if angle * turn > most { most / angle } else { turn };
    // waiting for what's in front: it doesn't turn on the spot
    let turn = if limit < 0.5 && game::velocity(ptr).length_2d() < 0.5 { 0.0 } else { turn };
    let mut toward = fwd2 - cf2;
    if angle > 2.8 {
        toward = Vec3::new(-cf2.y, cf2.x, 0.0) * 2.0; // dead opposite: pick a side
    }
    let blend = (cf2 + toward * turn).normalized();
    let f = Vec3::new(blend.x, blend.y, cf.z).normalized();
    let r = f.cross(cu).normalized();
    let u = r.cross(f).normalized();
    game::set_rotation(ptr, r, f, u);
    game::set_turn_speed(ptr, Vec3::ZERO);
    // Drive the way it's facing, faster or slower to keep up with the server.
    // Any sideways speed and the tyres skid, the more so at high frame rates,
    // as if the handbrake were on; so sideways error is eased out by shifting
    // the car a little instead.
    let off = Vec3::new(goal.x - cur.x, goal.y - cur.y, 0.0);
    let along = off.x * blend.x + off.y * blend.y;
    let mut speed = (v.speed + (along * 1.5).clamp(-8.0, 8.0)).max(0.0);
    if speed > limit {
        // brake for it, as hard as a car can
        speed = speed.min(limit.max(game::velocity(ptr).length_2d() - 14.0 * dt));
    }
    if v.speed < 0.3 && speed < 0.5 {
        speed = 0.0; // stopped, near enough
    }
    let vz = game::velocity(ptr).z;
    let given = Vec3::new(blend.x * speed, blend.y * speed, vz);
    game::set_velocity(ptr, given);
    v.given = Some(given);
    let aside = off - blend * along;
    let l = aside.length_2d();
    if speed > 0.0 && l > 0.02 {
        game::nudge(ptr, aside * ((l * 1.5).min(2.0) * dt / l).min(1.0));
    }
    // Wheels and lights to match.
    let side = cf2.x * fwd2.y - cf2.y * fwd2.x;
    crate::mem::write::<f32>(ptr + game::VEH_STEER, (side * 1.5).clamp(-0.6, 0.6));
    crate::mem::write::<f32>(ptr + game::VEH_GAS, if speed > 0.0 { 0.15 } else { 0.0 });
    crate::mem::write::<f32>(ptr + game::VEH_BRAKE, if speed > 0.0 { 0.0 } else { 1.0 });
    game::set_drive_flags(ptr, false);
}

/// Player-driven car on someone else's machine.
unsafe fn steer_remote_vehicle(v: &mut NetVehicle, h: Handle, ptr: usize) {
    let t = v.target;
    follow_damage(v.target.id, h, ptr, &t);
    // Remote-controlled: no local AI braking against us; the driver's real
    // inputs turn the wheels and light the brake lamps.
    game::set_status(ptr, game::STATUS_PLAYER_REMOTE);
    crate::mem::write::<f32>(ptr + game::VEH_STEER, t.steer);
    crate::mem::write::<f32>(ptr + game::VEH_GAS, t.gas);
    crate::mem::write::<f32>(ptr + game::VEH_BRAKE, t.brake);
    game::set_drive_flags(ptr, t.handbrake);

    let age = v.target_time.elapsed().as_secs_f32().min(0.35);
    let predicted = t.pos + t.vel * age;
    let cur = game::position(ptr);
    let err = predicted - cur;
    // Something's between it and there: one put down in a low garage can be on
    // its roof.
    let stuck = err.length() > 1.5 && v.off_since.get_or_insert_with(Instant::now).elapsed() > Duration::from_secs(1);
    if err.length() <= 1.5 {
        v.off_since = None;
    }
    if err.length() > 25.0 || stuck {
        v.off_since = None;
        Cmd::new(op::SET_CAR_COORDINATES).i(h).f(predicted.x).f(predicted.y).f(predicted.z).run();
        // (the game puts it a bit higher than asked)
        game::nudge(ptr, predicted - game::position(ptr));
        game::set_rotation(ptr, t.right, t.forward, t.up);
        game::set_velocity(ptr, t.vel);
        v.new_rotation = false;
        return;
    }
    // Ease toward the driver's rotation. The target is already a smooth blend
    // of real states (snapshot interpolation), so this only hides tiny steps.
    let (cr, cf, cu) = game::rotation(ptr);
    let _ = cr;
    let a = 0.6;
    let f = (cf + (t.forward - cf) * a).normalized();
    let u0 = (cu + (t.up - cu) * a).normalized();
    let r = f.cross(u0).normalized();
    let u = r.cross(f).normalized();
    game::set_rotation(ptr, r, f, u);
    game::set_turn_speed(ptr, t.turn);
    v.new_rotation = false;
    // Gentle position correction on top of the driver's velocity.
    let mut corr = err * 2.5;
    let l = corr.length();
    if l > 10.0 {
        corr = corr * (10.0 / l);
    }
    game::set_velocity(ptr, t.vel + corr);
}
