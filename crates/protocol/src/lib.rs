//! Wire protocol shared by the server, the launcher and the in-game client hook.
//!
//! Transport is UDP. Every datagram is a bincode-encoded [`Packet`]. Messages
//! that must arrive (joins, seat grants, mission events) are sent *reliable*:
//! they carry a sequence number and are resent until acknowledged. High-rate
//! state (positions, traffic) is sent unreliable and simply superseded.

pub mod interp;
pub mod road;
pub mod story;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::ops::{Add, Mul, RangeInclusive, Sub};
use std::time::{Duration, Instant};

pub const PROTOCOL_VERSION: u32 = 20;
pub const DEFAULT_PORT: u16 = 7777;
/// LAN discovery broadcasts a `Discover` to every port in this range.
pub const DISCOVERY_PORTS: RangeInclusive<u16> = 7777..=7786;
/// Default port a master server listens on for server registration/list queries.
pub const MASTER_PORT: u16 = 7790;
pub const MAX_PASSENGERS: usize = 8;
/// Skin id 0 is CJ (the only model that supports clothes).
pub const CJ_SKIN: u16 = 0;

pub type PlayerId = u16;
pub type VehicleId = u32;

// ---------------------------------------------------------------------------
// Math
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq)]
pub struct Vec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Vec3 {
    pub fn cross(self, o: Vec3) -> Vec3 {
        Vec3::new(self.y * o.z - self.z * o.y, self.z * o.x - self.x * o.z, self.x * o.y - self.y * o.x)
    }
    /// Unit vector (or unchanged if ~zero).
    pub fn normalized(self) -> Vec3 {
        let l = self.length();
        if l < 1e-6 {
            self
        } else {
            self * (1.0 / l)
        }
    }
    pub const ZERO: Vec3 = Vec3 { x: 0.0, y: 0.0, z: 0.0 };
    pub const fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }
    pub fn length(self) -> f32 {
        (self.x * self.x + self.y * self.y + self.z * self.z).sqrt()
    }
    pub fn length_2d(self) -> f32 {
        (self.x * self.x + self.y * self.y).sqrt()
    }
    pub fn distance(self, o: Vec3) -> f32 {
        (self - o).length()
    }
    pub fn lerp(self, o: Vec3, t: f32) -> Vec3 {
        self + (o - self) * t
    }
}
impl Add for Vec3 {
    type Output = Vec3;
    fn add(self, o: Vec3) -> Vec3 {
        Vec3::new(self.x + o.x, self.y + o.y, self.z + o.z)
    }
}
impl Sub for Vec3 {
    type Output = Vec3;
    fn sub(self, o: Vec3) -> Vec3 {
        Vec3::new(self.x - o.x, self.y - o.y, self.z - o.z)
    }
}
impl Mul<f32> for Vec3 {
    type Output = Vec3;
    fn mul(self, s: f32) -> Vec3 {
        Vec3::new(self.x * s, self.y * s, self.z * s)
    }
}

// ---------------------------------------------------------------------------
// Appearance
// ---------------------------------------------------------------------------

/// One CJ clothing piece, exactly as the game's `GIVE_PLAYER_CLOTHES_OUTSIDE_SHOP`
/// expects it (texture name, model name, body part index from shopping.dat).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct ClothingItem {
    pub body_part: u8,
    pub texture: String,
    pub model: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Appearance {
    /// Ped model id from peds.ide. 0 = CJ.
    pub skin: u16,
    /// Only applied when `skin == CJ_SKIN`.
    pub clothes: Vec<ClothingItem>,
    /// Custom skin (from the shared skins folder) by its file name; overrides `skin`.
    #[serde(default)]
    pub custom: Option<String>,
    /// CJ's exact outfit as the game stores it (CPedClothesDesc: 28 clothing
    /// keys + fat + muscle). Covers shop-bought clothes, haircuts and tattoos.
    #[serde(default)]
    pub cj_desc: Option<Vec<u32>>,
}

/// A ped one player owns (menu bodyguard / spawned person), mirrored on the
/// other players' screens.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq)]
pub struct OwnedPed {
    /// owner-local id
    pub id: u16,
    pub model: u16,
    /// Sweet, Ryder...: the game's key for the name of who `model` is on the
    /// owner's PC, one of ten slots each game fills for itself (0: not one)
    pub special: u32,
    pub pos: Vec3,
    pub vel: Vec3,
    pub heading: f32,
    pub weapon: u8,
    pub firing: bool,
    pub aim: Vec3,
    pub dead: bool,
    /// one of the story mission's people (they can be hurt by everyone)
    pub story: bool,
    pub seat: Option<(VehicleId, Seat)>,
}

// ---------------------------------------------------------------------------
// Sync state
// ---------------------------------------------------------------------------

/// Locomotion class; remote peds are driven with the game's own walk/run/sprint
/// tasks so the native animation blend tree plays (no puppeted anims).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MoveState {
    #[default]
    Still,
    Walk,
    Run,
    Sprint,
}

impl MoveState {
    /// Classify from horizontal speed in metres/second.
    pub fn from_speed(speed: f32) -> Self {
        match speed {
            s if s < 0.4 => MoveState::Still,
            s if s < 2.6 => MoveState::Walk,
            s if s < 6.2 => MoveState::Run,
            _ => MoveState::Sprint,
        }
    }

    /// The same for someone already moving like `now`: only changes once the
    /// speed is clearly past the limit, so it doesn't flicker at one.
    pub fn follow(now: MoveState, speed: f32) -> Self {
        let new = Self::from_speed(speed);
        let margin = 0.12 * speed;
        if Self::from_speed(speed - margin) == now || Self::from_speed(speed + margin) == now { now } else { new }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq)]
pub struct OnFootState {
    pub pos: Vec3,
    /// metres / second
    pub vel: Vec3,
    /// radians, game convention (0 = north / +Y)
    pub heading: f32,
    pub move_state: MoveState,
    pub crouched: bool,
    pub health: f32,
    pub armor: f32,
    /// current weapon type (0 = fist)
    pub weapon: u8,
    /// aim button held
    pub aiming: bool,
    /// attack/fire button held
    pub firing: bool,
    /// world point the player is aiming at (camera ray), when aiming/firing
    pub aim: Vec3,
    /// super powers: POWER_* bits
    pub power: u8,
    /// sender's clock (ms) when this was captured, for interpolation (0 = untimed)
    pub t: u32,
    /// what the body is doing beyond walking: ACT_*
    pub act: u8,
    /// the player the crosshair is on (0 = none), so the copy aims at them
    /// wherever they are on the receiver's screen
    pub aim_at: PlayerId,
}

/// `OnFootState::act` values.
pub const ACT_NONE: u8 = 0;
pub const ACT_JUMP: u8 = 1;
pub const ACT_FALL: u8 = 2;
pub const ACT_CLIMB: u8 = 3;
pub const ACT_SWIM: u8 = 4;
pub const ACT_DOWN: u8 = 5;
pub const ACT_DEAD: u8 = 6;
pub const ACT_GETUP: u8 = 7;

/// `OnFootState::power` bits.
pub const POWER_FLYING: u8 = 1;
pub const POWER_AURA: u8 = 2;
pub const POWER_ENABLED: u8 = 4;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq)]
pub struct VehicleState {
    pub id: VehicleId,
    pub pos: Vec3,
    /// metres / second
    pub vel: Vec3,
    /// angular velocity (game turn speed, per second)
    pub turn: Vec3,
    /// rotation rows: right, forward, up
    pub right: Vec3,
    pub forward: Vec3,
    pub up: Vec3,
    pub health: f32,
    /// driver inputs, so other clients show the same steering / throttle / brakes
    pub steer: f32,
    pub gas: f32,
    pub brake: f32,
    pub handbrake: bool,
    /// sender's clock (ms) when this was captured, for interpolation (0 = untimed)
    pub t: u32,
    /// burst tyres, bit per wheel (front-left, rear-left, front-right, rear-right)
    pub tyres: u8,
}

/// Server-simulated traffic car. Clients spawn and steer these; they never run
/// their own traffic.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct TrafficCar {
    pub id: VehicleId,
    pub model: u16,
    pub driver_model: u16,
    pub colors: [u8; 2],
    pub pos: Vec3,
    /// radians, game convention
    pub heading: f32,
    /// metres / second along heading
    pub speed: f32,
    /// Upcoming lane points on the server's planned route (next junctions
    /// first), so clients take the same turns.
    pub waypoints: Vec<Vec3>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Seat {
    Driver,
    /// 0 = front passenger, 1 = rear left, 2 = rear right, ...
    Passenger(u8),
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Occupant {
    Player(PlayerId),
    /// Traffic driver controlled by the server.
    Npc,
}

/// Someone's car in the mod shop, as they see it, for the others to watch.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct ShopView {
    pub vehicle: VehicleId,
    /// the interior: 1 Transfender, 2 Loco Low Co., 3 Wheel Arch Angels
    pub area: u8,
    pub cam: Vec3,
    pub look: Vec3,
    /// where they drove in
    pub door: Vec3,
    /// a story mission is on
    pub mission: bool,
}

/// The game has 50 garages.
pub const GARAGES: usize = 50;

/// Mod-shop state of a vehicle; replicated so everyone sees the same car.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Tuning {
    /// installed upgrade models (1000..1193)
    pub parts: Vec<u16>,
    /// paint job index; None = plain colours
    pub paintjob: Option<u8>,
    /// 0 = stock, 1..=3 = engine upgrade stages (more acceleration and top speed)
    pub engine: u8,
    /// 0 = stock, 1..=3 = stronger brakes
    pub brakes: u8,
    pub bulletproof_tyres: bool,
    /// bullet / fire / explosion / collision / melee proof
    pub armour: bool,
    /// wheel colour (game palette index); None = stock wheels
    #[serde(default)]
    pub wheel_colour: Option<u8>,
    /// wheels: per cent bigger and wider than standard, and centimetres further out
    #[serde(default)]
    pub wheel_size: i8,
    #[serde(default)]
    pub wheel_width: i8,
    #[serde(default)]
    pub wheel_out: i8,
}

/// Wheel settings: name, unit, least and most.
pub const WHEEL_FIT: [(&str, &str, i8, i8); 3] = [("Wheel size", "%", -25, 60), ("Wheel width", "%", -35, 90), ("Wheel stance", " cm", -10, 25)];
/// Wheels of our own, after the game's parts.
pub const OWN_WHEELS: std::ops::RangeInclusive<u16> = 6600..=6635;

impl Tuning {
    pub fn fit(&self) -> [i8; 3] {
        [self.wheel_size, self.wheel_width, self.wheel_out]
    }
    pub fn set_fit(&mut self, f: [i8; 3]) {
        [self.wheel_size, self.wheel_width, self.wheel_out] = std::array::from_fn(|i| f[i].clamp(WHEEL_FIT[i].2, WHEEL_FIT[i].3));
    }
    /// Nothing that isn't a real setting.
    pub fn tidy(&mut self) {
        self.parts.retain(|m| (1000..=1193).contains(m) || OWN_WHEELS.contains(m));
        self.parts.truncate(20);
        self.engine = self.engine.min(3);
        self.brakes = self.brakes.min(3);
        self.wheel_colour = self.wheel_colour.filter(|c| *c < 128);
        self.set_fit(self.fit());
    }
}

/// A car saved in the player's garage (`<game>/sa-coop/garage.json`, shared by
/// the launcher and the in-game menu).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SavedVehicle {
    pub name: String,
    pub model: u16,
    pub colors: [u8; 2],
    #[serde(default)]
    pub tuning: Tuning,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct VehicleInfo {
    pub id: VehicleId,
    pub model: u16,
    pub colors: [u8; 2],
    pub max_passengers: u8,
    pub driver: Option<Occupant>,
    pub passengers: Vec<Option<Occupant>>,
    pub traffic: bool,
    pub state: VehicleState,
    pub tuning: Tuning,
}

/// A vehicle the client found in its own world (parked car etc.) that the
/// server doesn't know yet. Sent with the first enter request so the server
/// can register it and replicate it to everyone else.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct LocalVehicle {
    pub model: u16,
    pub colors: [u8; 2],
    pub pos: Vec3,
    pub heading: f32,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub enum VehicleRef {
    Net(VehicleId),
    Local(LocalVehicle),
}

// ---------------------------------------------------------------------------
// Server listing / missions
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ServerInfo {
    pub name: String,
    pub port: u16,
    pub players: u16,
    pub max_players: u16,
    /// Master servers host and track the co-op mission campaign.
    pub master: bool,
    pub active_mission: Option<String>,
    pub version: u32,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct MissionMarker {
    pub id: String,
    pub title: String,
    pub pos: Vec3,
    pub completed: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct MissionView {
    pub id: String,
    pub title: String,
    pub objective: String,
    pub target: Option<Vec3>,
    pub radius: f32,
    pub seconds_left: Option<u32>,
    pub step: u16,
    pub steps: u16,
}

// ---------------------------------------------------------------------------
// Messages
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub enum ClientMsg {
    /// Unconnected LAN discovery probe. Answered with `ServerMsg::Info`.
    Discover,
    Hello {
        version: u32,
        name: String,
        appearance: Appearance,
    },
    OnFoot(OnFootState),
    /// Sent by the driver of a vehicle (the driver is authoritative for it).
    Driving(VehicleState),
    /// Shooting from a vehicle (driver or passenger drive-by).
    CarCombat { weapon: u8, firing: bool, aim: Vec3 },
    /// Our shot/swing/explosion hurt another player's copy in our game. The
    /// shooter decides hits; the victim's game applies this.
    Hit { target: PlayerId, damage: f32, weapon: u8 },
    /// We damaged a car someone else simulates (its owner applies it).
    VehicleDamage { vehicle: VehicleId, damage: f32 },
    /// This traffic car can't go on here (something's in its way, or it's been
    /// knocked about), and is at `pos`.
    TrafficHeld { vehicle: VehicleId, pos: Vec3 },
    /// We threw/fired a projectile (rocket, grenade, molotov, tear gas).
    Projectile { weapon: u8, pos: Vec3, dir: Vec3 },
    Wanted(u8),
    /// The lowest-id player's clock and weather, every few seconds.
    WorldReport { hour: u8, minute: u8, weather: u8 },
    /// Mod menu: change time and/or weather for everyone.
    SetWorld { hour: Option<u8>, weather: Option<u8> },
    /// State of an empty car whose physics we own (see `ServerMsg::VehicleOwner`).
    VehicleSync(VehicleState),
    /// Passenger heartbeat (lets the server know where we are).
    Passenger { vehicle: VehicleId, seat: Seat, pos: Vec3 },
    /// Tap F => any free seat (driver first). Hold F => hijack the driver seat.
    EnterRequest {
        vehicle: VehicleRef,
        hijack: bool,
        max_passengers: u8,
    },
    ExitVehicle { vehicle: VehicleId },
    /// The hijack we were granted is really happening: the driver's coming
    /// out. Until this, nobody else is told and the driver keeps the seat.
    Hijacked { vehicle: VehicleId },
    /// We sit in this one: the next free seat, please.
    NextSeat { vehicle: VehicleId },
    SetAppearance(Appearance),
    Chat(String),
    StartMission { id: String },
    /// Mod menu: spawn a vehicle for everyone at `pos`.
    /// `colors` / `tuning` set = a saved garage car (otherwise random colours, stock).
    SpawnVehicle { model: u16, pos: Vec3, heading: f32, colors: Option<[u8; 2]>, tuning: Option<Tuning> },
    /// Mod menu: take away a car we spawned, if nobody's in it.
    DiscardVehicle { id: VehicleId },
    /// What we see in the mod shop, a few times a second; None: we're out again.
    ModShop(Option<ShopView>),
    /// Garages near us that our game runs, and whether each is open(ing).
    Garages(Vec<(u8, bool)>),
    /// Your spawned people / bodyguards, a few times a second.
    OwnedPeds(Vec<OwnedPed>),
    /// Energy blast fired from `from`, exploding at `to`; `charge` 0..=100.
    PowerBlast { from: Vec3, to: Vec3, charge: u8 },
    /// New paint / parts for a vehicle the sender is in.
    TuneVehicle { id: VehicleId, colors: [u8; 2], tuning: Tuning },
    /// A server pedestrian died in our game.
    PedKilled { id: u32 },
    /// Story host only: what its mission looks like now.
    StoryState(story::StoryState),
    /// Story host only: number `n` (from 1) of this run of its game.
    StoryEvent { run: u32, n: u32, event: story::StoryEvent },
    /// Story host only: the mission's people. `alive` lists them all, `peds` may be a part.
    StoryPeds { alive: Vec<u16>, peds: Vec<OwnedPed> },
    /// We hurt someone else's ped; its owner's game applies it.
    OwnedPedHit { owner: PlayerId, id: u16, damage: f32 },
    /// Story host only: one of the mission's cars. `npcs`: who of the mission's
    /// people sits in it, bit 0 the driver, bit 1 the first passenger...
    ShareVehicle { tag: i32, vehicle: VehicleRef, npcs: u16 },
    /// The mission's done with it; `gone`: it no longer exists.
    UnshareVehicle { id: VehicleId, gone: bool },
    Ping { t: u64 },
    Bye,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub enum ServerMsg {
    Info(ServerInfo),
    Welcome {
        your_id: PlayerId,
        server_name: String,
        master: bool,
        spawn: Vec3,
    },
    Rejected { reason: String },
    PlayerJoined { id: PlayerId, name: String, appearance: Appearance },
    PlayerLeft { id: PlayerId },
    PlayerAppearance { id: PlayerId, appearance: Appearance },
    PlayerOnFoot { id: PlayerId, state: OnFootState },
    PlayerCarCombat { id: PlayerId, weapon: u8, firing: bool, aim: Vec3 },
    /// `from` hit you.
    PlayerHit { from: PlayerId, damage: f32, weapon: u8 },
    /// Someone damaged a car you simulate.
    VehicleDamage { vehicle: VehicleId, damage: f32 },
    PlayerProjectile { id: PlayerId, weapon: u8, pos: Vec3, dir: Vec3 },
    PlayerWanted { id: PlayerId, level: u8 },
    /// Time/weather to follow (`hour` None = leave the clock alone).
    World { hour: Option<u8>, minute: u8, weather: Option<u8> },
    /// Every few seconds: who sits where and which cars exist, so clients
    /// can repair anything that drifted.
    Roster { seats: Vec<(PlayerId, Option<(VehicleId, Seat)>)>, vehicles: Vec<VehicleId> },
    /// Whose game simulates this empty car (the nearest player); everyone else
    /// follows that player's updates.
    VehicleOwner { id: VehicleId, owner: Option<PlayerId> },
    /// Player-driven / parked player vehicles.
    Vehicles(Vec<VehicleState>),
    VehicleSpawned(VehicleInfo),
    VehicleTuned { id: VehicleId, colors: [u8; 2], tuning: Tuning },
    PowerBlast { id: PlayerId, from: Vec3, to: Vec3, charge: u8 },
    OwnedPeds { owner: PlayerId, peds: Vec<OwnedPed> },
    /// Everyone's position about once a second, at any distance (map blips).
    PlayerPositions(Vec<(PlayerId, Vec3)>),
    VehicleRemoved { id: VehicleId },
    /// The car you asked for in the mod menu.
    Spawned { id: VehicleId },
    ModShop { id: PlayerId, view: Option<ShopView> },
    Garages { id: PlayerId, doors: Vec<(u8, bool)> },
    Occupancy {
        vehicle: VehicleId,
        driver: Option<Occupant>,
        passengers: Vec<Option<Occupant>>,
    },
    EnterGranted {
        vehicle: VehicleId,
        seat: Seat,
        /// Who gets dragged out (hijack).
        jacking: Option<Occupant>,
    },
    EnterDenied { reason: String },
    /// You were hijacked out of the driver seat.
    Ejected { vehicle: VehicleId, by: PlayerId },
    Traffic(Vec<TrafficCar>),
    TrafficRemoved(Vec<VehicleId>),
    /// Server pedestrians near you (5 Hz).
    Peds(Vec<NetPed>),
    PedsRemoved(Vec<u32>),
    /// Someone killed this pedestrian: kill your copy too.
    PedKilled { id: u32 },
    /// Whose game runs the story.
    StoryHost { id: Option<PlayerId> },
    StoryState(story::StoryState),
    StoryEvent { run: u32, n: u32, event: story::StoryEvent },
    StoryPeds { owner: PlayerId, alive: Vec<u16>, peds: Vec<OwnedPed> },
    /// Someone hurt your ped `id`.
    OwnedPedHit { id: u16, damage: f32 },
    /// The car you shared as `tag` is known as this.
    VehicleShared { tag: i32, info: VehicleInfo },
    MissionMarkers(Vec<MissionMarker>),
    Mission(Option<MissionView>),
    MissionPassed { title: String, reward: i32 },
    MissionFailed { title: String, reason: String },
    Chat { from: Option<PlayerId>, text: String },
    Pong { t: u64 },
}

/// Master-server registry protocol (separate port, unreliable request/response).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub enum MasterMsg {
    /// Game server heartbeat: "I exist at <your source ip>:port".
    Register(ServerInfo),
    Query,
    List(Vec<(String, ServerInfo)>),
}

// ---------------------------------------------------------------------------
// Packet + lightweight reliability
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Debug)]
pub struct Packet<M> {
    /// Non-zero => reliable, must be acked.
    pub seq: u32,
    pub acks: Vec<u32>,
    pub msg: Option<M>,
}

pub fn encode<T: Serialize>(v: &T) -> Vec<u8> {
    bincode::serialize(v).expect("bincode serialize")
}

pub fn decode<T: DeserializeOwned>(b: &[u8]) -> Option<T> {
    bincode::deserialize(b).ok()
}

const RESEND_AFTER: Duration = Duration::from_millis(150);
const DEDUP_WINDOW: usize = 1024;

/// Per-peer reliability state. One per connection on each side.
#[derive(Default)]
pub struct Channel {
    next_seq: u32,
    unacked: BTreeMap<u32, (Instant, Vec<u8>)>,
    pending_acks: Vec<u32>,
    seen: HashSet<u32>,
    seen_order: VecDeque<u32>,
}

impl Channel {
    pub fn new() -> Self {
        Self::default()
    }

    /// Encode an outgoing message. Reliable messages are stored for resend.
    pub fn send<M: Serialize>(&mut self, msg: &M, reliable: bool) -> Vec<u8> {
        let seq = if reliable {
            self.next_seq = self.next_seq.wrapping_add(1).max(1);
            self.next_seq
        } else {
            0
        };
        let pkt = Packet { seq, acks: std::mem::take(&mut self.pending_acks), msg: Some(msg) };
        let bytes = encode(&pkt);
        if reliable {
            self.unacked.insert(seq, (Instant::now(), bytes.clone()));
        }
        bytes
    }

    /// Decode an incoming datagram. Returns `None` for pure acks, duplicates or garbage.
    pub fn receive<M: DeserializeOwned>(&mut self, bytes: &[u8]) -> Option<M> {
        let pkt: Packet<M> = decode(bytes)?;
        for a in &pkt.acks {
            self.unacked.remove(a);
        }
        if pkt.seq != 0 {
            self.pending_acks.push(pkt.seq);
            if !self.seen.insert(pkt.seq) {
                return None; // duplicate resend
            }
            self.seen_order.push_back(pkt.seq);
            if self.seen_order.len() > DEDUP_WINDOW {
                if let Some(old) = self.seen_order.pop_front() {
                    self.seen.remove(&old);
                }
            }
        }
        pkt.msg
    }

    /// Datagrams to (re)send now: overdue reliable packets plus a bare ack
    /// packet if we owe acks and had nothing else to piggyback them on.
    pub fn poll<M: Serialize>(&mut self) -> Vec<Vec<u8>> {
        let now = Instant::now();
        let mut out = Vec::new();
        for (_, (sent, bytes)) in self.unacked.iter_mut() {
            if now.duration_since(*sent) >= RESEND_AFTER {
                *sent = now;
                out.push(bytes.clone());
            }
        }
        if !self.pending_acks.is_empty() {
            let pkt: Packet<M> = Packet { seq: 0, acks: std::mem::take(&mut self.pending_acks), msg: None };
            out.push(encode(&pkt));
        }
        out
    }

    pub fn unacked_count(&self) -> usize {
        self.unacked.len()
    }
}

/// Encode a one-off unconnected message (discovery, master queries).
pub fn encode_bare<M: Serialize>(msg: &M) -> Vec<u8> {
    encode(&Packet { seq: 0, acks: vec![], msg: Some(msg) })
}

pub fn decode_bare<M: DeserializeOwned>(b: &[u8]) -> Option<M> {
    decode::<Packet<M>>(b)?.msg
}

/// GTA heading (radians, 0 = +Y, counter-clockwise) from a direction vector.
pub fn heading_from_dir(dx: f32, dy: f32) -> f32 {
    (-dx).atan2(dy)
}

/// Direction vector for a GTA heading.
pub fn dir_from_heading(h: f32) -> (f32, f32) {
    (-h.sin(), h.cos())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pace_doesnt_flicker_at_a_limit() {
        use MoveState::*;
        // jogging at about the speed where sprinting starts
        assert!([6.1, 6.3, 6.0, 6.4].iter().all(|s| MoveState::follow(Run, *s) == Run));
        assert!([6.1, 6.3, 6.0, 6.4].iter().all(|s| MoveState::follow(Sprint, *s) == Sprint));
        assert_eq!(MoveState::follow(Run, 8.0), Sprint);
        assert_eq!(MoveState::follow(Sprint, 5.0), Run);
        assert_eq!(MoveState::follow(Run, 0.0), Still);
        assert_eq!(MoveState::follow(Still, 1.0), Walk);
    }

    #[test]
    fn reliable_roundtrip_and_dedup() {
        let mut a = Channel::new();
        let mut b = Channel::new();
        let bytes = a.send(&ClientMsg::Chat("hi".into()), true);
        assert_eq!(b.receive::<ClientMsg>(&bytes), Some(ClientMsg::Chat("hi".into())));
        assert_eq!(b.receive::<ClientMsg>(&bytes), None, "duplicate dropped");
        assert_eq!(a.unacked_count(), 1);
        for p in b.poll::<ServerMsg>() {
            let _ = a.receive::<ServerMsg>(&p);
        }
        assert_eq!(a.unacked_count(), 0);
    }

    #[test]
    fn heading_roundtrip() {
        for h in [-3.0f32, -1.0, 0.0, 0.5, 2.0, 3.1] {
            let (x, y) = dir_from_heading(h);
            assert!((heading_from_dir(x, y) - h).abs() < 1e-4);
        }
    }
}

/// Written by the game client to `<game>/sa-coop/status.json` once a second;
/// read by the launcher's Status tab.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct ClientStatus {
    /// unix time (ms) of the last write; stale => game not running
    pub updated_ms: u64,
    pub server: String,
    pub name: String,
    /// human readable: connecting / connected / rejected: ... / disconnected: ...
    pub state: String,
    pub connected: bool,
    pub ping_ms: u32,
    pub my_id: Option<PlayerId>,
    pub in_world: bool,
    /// everyone on the server, including you
    pub players: Vec<String>,
    pub mission: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct NetPed {
    pub id: u32,
    pub model: u16,
    pub pos: Vec3,
    pub heading: f32,
    /// metres / second (0 = standing)
    pub speed: f32,
    /// point it's walking towards
    pub next: Vec3,
    pub dead: bool,
}
