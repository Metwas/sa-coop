//! SA Co-op server. Single-threaded UDP loop at 20 Hz:
//! - sessions + reliable channels per player
//! - seat arbitration (tap F = free seat, hold F = hijack driver)
//! - server-authoritative traffic on the game's road graph
//! - co-op mission campaign (master servers only)
//! - LAN discovery replies and an optional master-server registry

pub mod missions;
pub mod mods;
pub mod peds;
pub mod traffic;

use gamedata::{GameInstall, RoadGraph};
use protocol::*;
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::io;
use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const TICK: Duration = Duration::from_millis(50);
const TIMEOUT: Duration = Duration::from_secs(10);
const TRAFFIC_SEND_EVERY: Duration = Duration::from_millis(100);
const STREAM_RADIUS: f32 = 300.0;
const TRAFFIC_DESPAWN: f32 = 280.0;
const TRAFFIC_SPAWN_MIN: f32 = 90.0;
const TRAFFIC_SPAWN_MAX: f32 = 200.0;
const MAX_PLAYER_VEHICLES: usize = 150;
const PED_SEND_EVERY: Duration = Duration::from_millis(200);
pub const MAX_PEDS_PER_PLAYER: usize = 20;
const PED_STREAM: f32 = 170.0;
const PED_DESPAWN: f32 = 160.0;
const PED_SPAWN_MIN: f32 = 45.0;
const PED_SPAWN_MAX: f32 = 120.0;
/// How long a player's word on where a knocked-about car is counts.
const SEEN_FOR: Duration = Duration::from_millis(1500);
/// A seat granted this recently is still being entered (walking to the door,
/// jack animation): on-foot updates must not free it.
const ENTER_GRACE: Duration = Duration::from_secs(12);
/// How often everyone gets the seat/vehicle roster for desync repair.
const ROSTER_EVERY: Duration = Duration::from_secs(5);
pub const DEFAULT_SPAWN: Vec3 = Vec3::new(2495.0, -1687.0, 13.5); // Grove Street

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ServerConfig {
    pub name: String,
    pub port: u16,
    pub max_players: u16,
    /// Master server: hosts the co-op mission campaign and the server registry.
    pub master: bool,
    /// Run the co-op side-mission campaign (master servers only). Off by default.
    #[serde(default)]
    pub missions: bool,
    /// Game folder (for road graph / ped list). Traffic is disabled without it.
    pub game_dir: Option<PathBuf>,
    /// Target traffic cars around each player.
    pub traffic_per_player: usize,
    pub traffic_max: usize,
    /// Target pedestrians around each player (0 = none).
    #[serde(default = "default_peds")]
    pub peds_per_player: usize,
    /// Where missions.json / campaign.json live.
    pub data_dir: PathBuf,
    /// Optional "host:port" of a master server to list this server on.
    pub register_with: Option<String>,
    /// Pass the players' custom vehicles and skins on to each other.
    #[serde(default = "yes")]
    pub share_mods: bool,
}

fn yes() -> bool {
    true
}

fn default_peds() -> usize {
    14
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            name: "SA Co-op Server".into(),
            port: DEFAULT_PORT,
            max_players: 16,
            master: true,
            missions: false,
            game_dir: GameInstall::guess(),
            traffic_per_player: 14,
            traffic_max: 80,
            peds_per_player: 14,
            data_dir: PathBuf::from("sa-coop-data"),
            register_with: None,
            share_mods: true,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct PlayerStatus {
    pub id: PlayerId,
    pub name: String,
    pub skin: u16,
    pub pos: Vec3,
    pub in_vehicle: Option<(VehicleId, Seat)>,
}

/// Snapshot published for the GUI.
#[derive(Clone, Debug, Default)]
pub struct ServerStatus {
    pub running: bool,
    pub players: Vec<PlayerStatus>,
    pub vehicles: usize,
    pub traffic: usize,
    pub mission: Option<String>,
    pub completed_missions: usize,
    pub total_missions: usize,
    pub log: VecDeque<String>,
}

pub struct ServerHandle {
    stop: Arc<AtomicBool>,
    pub status: Arc<Mutex<ServerStatus>>,
    thread: Option<JoinHandle<()>>,
}

impl ServerHandle {
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
    pub fn is_running(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Bind sockets and run the server on a background thread.
pub fn start(cfg: ServerConfig) -> io::Result<ServerHandle> {
    let stop = Arc::new(AtomicBool::new(false));
    let status = Arc::new(Mutex::new(ServerStatus { running: true, ..Default::default() }));
    let mut server = Server::new(cfg, status.clone())?;
    let mut sharing = None;
    if server.cfg.share_mods {
        let (tx, rx) = std::sync::mpsc::channel();
        match mods::start(server.cfg.port, &server.cfg.data_dir, stop.clone(), tx) {
            Ok(thread) => {
                sharing = Some(thread);
                server.mod_news = Some(rx);
            }
            Err(e) => server.log(format!("can't share mods: {e}")),
        }
    }
    let stop2 = stop.clone();
    let thread = std::thread::Builder::new().name("sa-coop-server".into()).spawn(move || {
        server.run(&stop2);
        // it has the port until it's done
        if let Some(t) = sharing {
            let _ = t.join();
        }
        server.status.lock().unwrap().running = false;
    })?;
    Ok(ServerHandle { stop, status, thread: Some(thread) })
}

struct Player {
    addr: SocketAddr,
    chan: Channel,
    name: String,
    appearance: Appearance,
    last_seen: Instant,
    pos: Vec3,
    health: f32,
    on_foot: Option<OnFootState>,
    vehicle: Option<(VehicleId, Seat)>,
    last_spawn: Instant,
    /// cars they spawned with the mod menu
    spawned: Vec<VehicleId>,
    /// when the current seat was granted, until the client reports being in it
    entering_since: Option<Instant>,
    /// the car they're about to hijack; its driver keeps the seat until they do
    hijacking: Option<VehicleId>,
}

struct Ped {
    agent: peds::PedAgent,
    dead_since: Option<Instant>,
}

struct Vehicle {
    info: VehicleInfo,
    traffic: Option<traffic::Agent>,
    /// where a player's game has it, if that's off its route
    seen: Option<(Vec3, Instant)>,
    last_update: Instant,
    /// player whose game simulates this car while nobody drives it
    owner: Option<PlayerId>,
    /// a story mission's car: the story host simulates it unless a player
    /// drives, however near others are. With the host's name for it.
    story: Option<(PlayerId, i32)>,
}

impl Vehicle {
    fn has_players(&self) -> bool {
        matches!(self.info.driver, Some(Occupant::Player(_)))
            || self.info.passengers.iter().any(|p| matches!(p, Some(Occupant::Player(_))))
    }
}

struct Server {
    /// whose game runs the story missions
    story_host: Option<PlayerId>,
    /// the first to join; gets the story back after a lost connection
    story_name: Option<String>,
    story_mission: bool,
    cfg: ServerConfig,
    /// mods players have just shared
    mod_news: Option<std::sync::mpsc::Receiver<String>>,
    sock: UdpSocket,
    master_sock: Option<UdpSocket>,
    register_addr: Option<SocketAddr>,
    players: HashMap<PlayerId, Player>,
    by_addr: HashMap<SocketAddr, PlayerId>,
    vehicles: HashMap<VehicleId, Vehicle>,
    next_vehicle: VehicleId,
    next_player: PlayerId,
    roads: Option<RoadGraph>,
    ped_paths: Option<RoadGraph>,
    peds: HashMap<u32, Ped>,
    next_ped: u32,
    ped_models: Vec<u16>,
    last_ped_send: Instant,
    drivers: Vec<u16>,
    car_models: Vec<u16>,
    missions: Option<missions::Director>,
    registry: HashMap<SocketAddr, (Instant, ServerInfo)>,
    /// unconnected addresses we've logged recently (connection diagnostics)
    strangers: HashMap<SocketAddr, Instant>,
    status: Arc<Mutex<ServerStatus>>,
    rng: StdRng,
    last_traffic_send: Instant,
    last_register: Instant,
    last_status: Instant,
    last_parked_send: Instant,
    last_owner_check: Instant,
    last_roster: Instant,
    last_positions: Instant,
}

impl Server {
    fn new(cfg: ServerConfig, status: Arc<Mutex<ServerStatus>>) -> io::Result<Server> {
        let sock = UdpSocket::bind(("0.0.0.0", cfg.port))?;
        sock.set_broadcast(true)?;
        sock.set_read_timeout(Some(Duration::from_millis(2)))?;
        let master_sock = if cfg.master {
            match UdpSocket::bind(("0.0.0.0", MASTER_PORT)) {
                Ok(s) => {
                    s.set_nonblocking(true)?;
                    Some(s)
                }
                Err(e) => {
                    log::warn!("master registry port {MASTER_PORT} unavailable: {e}");
                    None
                }
            }
        } else {
            None
        };
        let register_addr = cfg
            .register_with
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .and_then(|s| {
                let s = if s.contains(':') { s.to_string() } else { format!("{s}:{MASTER_PORT}") };
                s.to_socket_addrs().ok()?.next()
            });

        let mut drivers = traffic::DRIVER_MODELS.to_vec();
        let mut ped_models = peds::FALLBACK_MODELS.to_vec();
        let ped_paths = cfg.game_dir.as_ref().and_then(|dir| GameInstall::new(dir).ped_graph().ok()).filter(|g| !g.nodes.is_empty());
        let roads = cfg.game_dir.as_ref().and_then(|dir| {
            let g = GameInstall::new(dir);
            if let Ok(peds) = g.peds() {
                drivers.retain(|id| peds.iter().any(|p| p.id == *id));
                let civ: Vec<u16> = peds
                    .iter()
                    .filter(|p| (p.ped_type == "CIVMALE" || p.ped_type == "CIVFEMALE") && !p.name.to_ascii_lowercase().starts_with("special"))
                    .map(|p| p.id)
                    .collect();
                if civ.len() > 10 {
                    ped_models = civ;
                }
            }
            match g.road_graph() {
                Ok(r) if !r.nodes.is_empty() => Some(r),
                Ok(_) => None,
                Err(e) => {
                    log::warn!("road graph: {e}");
                    None
                }
            }
        });
        if drivers.is_empty() {
            drivers = vec![7];
        }
        // A fixed handful of pedestrian models per session: every distinct model
        // costs streaming memory in each player's game.
        {
            use rand::seq::SliceRandom;
            ped_models.shuffle(&mut rand::thread_rng());
            ped_models.truncate(24);
        }
        // Same idea for traffic: a small set of cars, and drivers from the ped set.
        let mut car_models = traffic::CAR_MODELS.to_vec();
        {
            use rand::seq::SliceRandom;
            car_models.shuffle(&mut rand::thread_rng());
            car_models.truncate(16);
        }
        if ped_models.len() >= 8 {
            drivers = ped_models.clone();
        }
        let mut cfg = cfg;
        cfg.peds_per_player = cfg.peds_per_player.min(MAX_PEDS_PER_PLAYER);
        let missions = (cfg.master && cfg.missions).then(|| missions::Director::load(&cfg.data_dir));
        let now = Instant::now();
        let s = Server {
            story_host: None,
            story_name: None,
            story_mission: false,
            mod_news: None,
            cfg,
            sock,
            master_sock,
            register_addr,
            players: HashMap::new(),
            by_addr: HashMap::new(),
            vehicles: HashMap::new(),
            next_vehicle: 1,
            next_player: 1,
            roads,
            ped_paths,
            peds: HashMap::new(),
            next_ped: 1,
            ped_models,
            last_ped_send: now,
            drivers,
            car_models,
            missions,
            registry: HashMap::new(),
            strangers: HashMap::new(),
            status,
            rng: StdRng::from_entropy(),
            last_traffic_send: now,
            last_register: now - Duration::from_secs(60),
            last_status: now,
            last_parked_send: now,
            last_owner_check: now,
            last_roster: now,
            last_positions: now,
        };
        s.log(format!(
            "'{}' listening on UDP {} ({}; traffic {})",
            s.cfg.name,
            s.cfg.port,
            match (s.cfg.master, s.missions.is_some()) {
                (true, true) => "MASTER: co-op side missions on",
                (true, false) => "MASTER: side missions off",
                _ => "free roam",
            },
            match &s.roads {
                Some(r) => format!("on, {} road nodes", r.nodes.len()),
                None => "off (no game folder)".into(),
            }
        ));
        if let Some(p) = &s.ped_paths {
            s.log(format!("pedestrians: {} path nodes, {} models, {} per player", p.nodes.len(), s.ped_models.len(), s.cfg.peds_per_player));
        }
        Ok(s)
    }

    fn log(&self, line: String) {
        log::info!("{line}");
        // Also keep a file next to missions.json, so a crash can be investigated later.
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(self.cfg.data_dir.join("server.log")) {
            use std::io::Write;
            let _ = writeln!(f, "[{stamp}] {line}");
        }
        let mut st = self.status.lock().unwrap();
        st.log.push_back(line);
        while st.log.len() > 300 {
            st.log.pop_front();
        }
    }

    fn info(&self) -> ServerInfo {
        ServerInfo {
            name: self.cfg.name.clone(),
            port: self.cfg.port,
            players: self.players.len() as u16,
            max_players: self.cfg.max_players,
            master: self.cfg.master,
            active_mission: self.missions.as_ref().and_then(|m| m.active_title()),
            version: PROTOCOL_VERSION,
        }
    }

    fn run(&mut self, stop: &AtomicBool) {
        let mut buf = vec![0u8; 64 * 1024];
        let mut last_tick = Instant::now();
        while !stop.load(Ordering::Relaxed) {
            loop {
                match self.sock.recv_from(&mut buf) {
                    Ok((n, addr)) => {
                        let data = buf[..n].to_vec();
                        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.on_datagram(addr, &data)));
                        if let Err(e) = r {
                            self.log(format!("BUG: panic handling packet from {addr}: {}", panic_text(&e)));
                        }
                    }
                    Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => break,
                    // Windows reports ICMP port-unreachable as ConnectionReset on UDP; ignore.
                    Err(_) => break,
                }
            }
            self.poll_master_socket(&mut buf);
            if last_tick.elapsed() >= TICK {
                let dt = last_tick.elapsed().as_secs_f32().min(0.25);
                last_tick = Instant::now();
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.tick(dt)));
                if let Err(e) = r {
                    self.log(format!("BUG: panic in server tick: {}", panic_text(&e)));
                }
            }
        }
        let ids: Vec<_> = self.players.keys().copied().collect();
        for id in ids {
            self.send(id, ServerMsg::Chat { from: None, text: "Server shutting down".into() }, false);
        }
        self.log("server stopped".into());
    }

    // ---------------------------------------------------------------- input

    fn on_datagram(&mut self, addr: SocketAddr, data: &[u8]) {
        let Some(&pid) = self.by_addr.get(&addr) else {
            // Unconnected: discovery or hello.
            let what = match decode_bare::<ClientMsg>(data) {
                Some(ClientMsg::Discover) => "LAN discovery",
                Some(ClientMsg::Hello { .. }) => "connect",
                _ => "unrecognised packet (different version?)",
            };
            let fresh = self.strangers.get(&addr).is_none_or(|t| t.elapsed() > Duration::from_secs(30));
            if fresh && !addr.ip().is_loopback() {
                self.strangers.insert(addr, Instant::now());
                self.log(format!("{what} from {addr}"));
            }
            match decode_bare::<ClientMsg>(data) {
                Some(ClientMsg::Discover) => {
                    let _ = self.sock.send_to(&encode_bare(&ServerMsg::Info(self.info())), addr);
                }
                Some(ClientMsg::Hello { .. }) => {
                    let mut chan = Channel::new();
                    if let Some(ClientMsg::Hello { version, name, appearance }) = chan.receive::<ClientMsg>(data) {
                        self.on_hello(addr, chan, version, name, appearance);
                    }
                }
                _ => {}
            }
            return;
        };
        let Some(p) = self.players.get_mut(&pid) else { return };
        p.last_seen = Instant::now();
        let Some(msg) = p.chan.receive::<ClientMsg>(data) else { return };
        self.on_message(pid, msg);
    }

    fn on_hello(&mut self, addr: SocketAddr, mut chan: Channel, version: u32, name: String, appearance: Appearance) {
        let reject = if version != PROTOCOL_VERSION {
            Some(format!("version mismatch (server {PROTOCOL_VERSION}, client {version})"))
        } else if self.players.len() >= self.cfg.max_players as usize {
            Some("server full".into())
        } else {
            None
        };
        if let Some(reason) = reject {
            self.log(format!("rejected '{name}' from {addr}: {reason}"));
            let b = chan.send(&ServerMsg::Rejected { reason }, false);
            let _ = self.sock.send_to(&b, addr);
            return;
        }
        let id = self.next_player;
        self.next_player = self.next_player.wrapping_add(1).max(1);
        let name: String = name.chars().filter(|c| !c.is_control()).take(24).collect();
        self.log(format!("{name} joined (id {id}, skin {}) from {addr}", appearance.skin));
        self.players.insert(
            id,
            Player {
                addr,
                chan,
                name: name.clone(),
                appearance: appearance.clone(),
                last_seen: Instant::now(),
                pos: DEFAULT_SPAWN,
                health: 100.0,
                on_foot: None,
                vehicle: None,
                last_spawn: Instant::now() - Duration::from_secs(5),
                spawned: vec![],
                entering_since: None,
                hijacking: None,
            },
        );
        self.by_addr.insert(addr, id);

        let spawn = DEFAULT_SPAWN + Vec3::new(self.rng.gen_range(-3.0..3.0), self.rng.gen_range(-3.0..3.0), 0.0);
        self.send(id, ServerMsg::Welcome { your_id: id, server_name: self.cfg.name.clone(), master: self.cfg.master, spawn }, true);
        // Existing world state.
        let others: Vec<_> = self.players.iter().filter(|(o, _)| **o != id).map(|(o, p)| (*o, p.name.clone(), p.appearance.clone())).collect();
        for (oid, oname, oapp) in others {
            self.send(id, ServerMsg::PlayerJoined { id: oid, name: oname, appearance: oapp }, true);
        }
        let vinfos: Vec<VehicleInfo> = self.vehicles.values().filter(|v| v.traffic.is_none() || v.has_players()).map(|v| v.info.clone()).collect();
        for vi in vinfos {
            self.send(id, ServerMsg::VehicleSpawned(vi), true);
        }
        let owners: Vec<(VehicleId, PlayerId)> = self.vehicles.iter().filter_map(|(vid, v)| v.owner.map(|o| (*vid, o))).collect();
        for (vid, o) in owners {
            self.send(id, ServerMsg::VehicleOwner { id: vid, owner: Some(o) }, true);
        }
        if let Some(m) = &self.missions {
            let markers = m.markers();
            let view = m.view();
            self.send(id, ServerMsg::MissionMarkers(markers), true);
            self.send(id, ServerMsg::Mission(view), true);
        }
        self.broadcast(ServerMsg::PlayerJoined { id, name: name.clone(), appearance }, true, Some(id));
        self.pick_story_host();
        self.send(id, ServerMsg::StoryHost { id: self.story_host }, true);
        self.broadcast(ServerMsg::Chat { from: None, text: format!("{name} joined the game") }, true, None);
    }

    fn on_message(&mut self, pid: PlayerId, msg: ClientMsg) {
        match msg {
            ClientMsg::Discover => {
                let addr = self.players[&pid].addr;
                let _ = self.sock.send_to(&encode_bare(&ServerMsg::Info(self.info())), addr);
            }
            ClientMsg::Hello { .. } => {} // duplicate hello after connect
            ClientMsg::OnFoot(state) => {
                let p = self.players.get_mut(&pid).unwrap();
                let entering = p.entering_since.is_some_and(|t| t.elapsed() < ENTER_GRACE);
                if !entering {
                    if let Some((vid, _)) = p.vehicle.take() {
                        // Client says it's on foot: it left the car without us hearing about it.
                        p.entering_since = None;
                        self.free_seat(vid, pid);
                    }
                }
                let p = self.players.get_mut(&pid).unwrap();
                p.pos = state.pos;
                p.health = state.health;
                p.on_foot = Some(state);
                // Forward at once (not on the next tick): lower latency, and every
                // timestamped state reaches the others for smooth interpolation.
                self.relay_near(pid, state.pos, &ServerMsg::PlayerOnFoot { id: pid, state });
            }
            ClientMsg::Driving(state) => {
                if self.players[&pid].hijacking == Some(state.id) {
                    self.on_hijacked(pid, state.id);
                }
                let is_driver = self.vehicles.get(&state.id).is_some_and(|v| v.info.driver == Some(Occupant::Player(pid)));
                if !is_driver {
                    return;
                }
                let v = self.vehicles.get_mut(&state.id).unwrap();
                v.info.state = state;
                v.last_update = Instant::now();
                let p = self.players.get_mut(&pid).unwrap();
                p.pos = state.pos;
                p.on_foot = None;
                p.entering_since = None;
                // Whoever's riding goes where the car goes, also when the game puts
                // it somewhere far off (a mod shop's interior).
                for q in self.players.values_mut().filter(|q| matches!(q.vehicle, Some((v, Seat::Passenger(_))) if v == state.id) && q.entering_since.is_none()) {
                    q.pos = state.pos;
                }
                self.relay_near(pid, state.pos, &ServerMsg::Vehicles(vec![state]));
            }
            ClientMsg::CarCombat { weapon, firing, aim } => {
                let Some(p) = self.players.get(&pid) else { return };
                if p.vehicle.is_none() {
                    return;
                }
                let at = p.pos;
                self.relay_near(pid, at, &ServerMsg::PlayerCarCombat { id: pid, weapon: weapon.min(46), firing, aim });
            }
            ClientMsg::Hit { target, damage, weapon } => {
                let (Some(p), Some(t)) = (self.players.get(&pid), self.players.get(&target)) else { return };
                // sanity: near each other, plausible amount
                if target == pid || p.pos.distance(t.pos) > 300.0 || !(0.0..=500.0).contains(&damage) {
                    return;
                }
                self.send(target, ServerMsg::PlayerHit { from: pid, damage, weapon }, true);
            }
            ClientMsg::VehicleDamage { vehicle, damage } => {
                // traffic: someone's hit it
                if let Some(a) = self.vehicles.get_mut(&vehicle).and_then(|v| v.traffic.as_mut()) {
                    a.stunned = 3.5;
                    return;
                }
                let Some(owner) = self.vehicles.get(&vehicle).and_then(|v| v.owner) else { return };
                if owner != pid && (0.0..=2000.0).contains(&damage) {
                    self.send(owner, ServerMsg::VehicleDamage { vehicle, damage }, true);
                }
            }
            ClientMsg::TrafficHeld { vehicle, pos } => {
                let near = self.players.get(&pid).is_some_and(|p| p.pos.distance(pos) < 150.0);
                let Some(v) = self.vehicles.get_mut(&vehicle).filter(|v| near && v.info.state.pos.distance(pos) < 60.0) else { return };
                if let Some(a) = v.traffic.as_mut() {
                    a.held = 1.2;
                    v.seen = Some((pos, Instant::now()));
                }
            }
            ClientMsg::Projectile { weapon, pos, dir } => {
                if matches!(weapon, 16 | 17 | 18 | 35 | 36) {
                    self.relay_near(pid, pos, &ServerMsg::PlayerProjectile { id: pid, weapon, pos, dir });
                }
            }
            ClientMsg::Wanted(level) => {
                self.broadcast(ServerMsg::PlayerWanted { id: pid, level: level.min(6) }, true, Some(pid));
            }
            ClientMsg::WorldReport { hour, minute, weather } => {
                // only the lowest-id player's world counts
                if self.players.keys().min() == Some(&pid) {
                    self.broadcast(ServerMsg::World { hour: Some(hour % 24), minute: minute % 60, weather: Some(weather) }, false, Some(pid));
                }
            }
            ClientMsg::SetWorld { hour, weather } => {
                self.broadcast(ServerMsg::World { hour: hour.map(|h| h % 24), minute: 0, weather }, true, Some(pid));
            }
            ClientMsg::VehicleSync(state) => {
                let Some(v) = self.vehicles.get_mut(&state.id) else { return };
                // the mission's people can be driving players around
                // or sit in one that nobody's driving
                let driven = matches!(v.info.driver, Some(Occupant::Player(_)));
                if v.owner != Some(pid) || driven || v.traffic.is_some() {
                    return;
                }
                v.info.state = state;
                v.last_update = Instant::now();
                self.relay_near(pid, state.pos, &ServerMsg::Vehicles(vec![state]));
            }
            ClientMsg::Passenger { vehicle, seat: _, pos } => {
                let p = self.players.get_mut(&pid).unwrap();
                if p.vehicle.map(|(v, _)| v) == Some(vehicle) {
                    p.pos = pos;
                    p.on_foot = None;
                    p.entering_since = None;
                }
            }
            ClientMsg::EnterRequest { vehicle, hijack, max_passengers } => self.on_enter(pid, vehicle, hijack, max_passengers),
            ClientMsg::Hijacked { vehicle } => {
                if self.players[&pid].hijacking == Some(vehicle) {
                    self.on_hijacked(pid, vehicle);
                }
            }
            ClientMsg::NextSeat { vehicle } => self.on_next_seat(pid, vehicle),
            ClientMsg::ExitVehicle { vehicle } => {
                let p = self.players.get_mut(&pid).unwrap();
                if p.hijacking == Some(vehicle) {
                    // changed their mind: nothing's happened yet
                    p.hijacking = None;
                    p.entering_since = None;
                }
                if self.players[&pid].vehicle.map(|(v, _)| v) == Some(vehicle) {
                    self.players.get_mut(&pid).unwrap().vehicle = None;
                    self.free_seat(vehicle, pid);
                }
            }
            ClientMsg::SetAppearance(app) => {
                self.players.get_mut(&pid).unwrap().appearance = app.clone();
                self.broadcast(ServerMsg::PlayerAppearance { id: pid, appearance: app }, true, Some(pid));
            }
            ClientMsg::Chat(text) => {
                let text: String = text.chars().take(128).collect();
                let name = self.players[&pid].name.clone();
                self.log(format!("<{name}> {text}"));
                self.broadcast(ServerMsg::Chat { from: Some(pid), text }, true, None);
            }
            ClientMsg::StartMission { id } => {
                let pos = self.players[&pid].pos;
                let Some(m) = self.missions.as_mut() else {
                    self.send(pid, ServerMsg::Chat { from: None, text: "Missions run on the master server only".into() }, true);
                    return;
                };
                match m.try_start(&id, pos) {
                    Ok((title, vehicles)) => {
                        let name = self.players[&pid].name.clone();
                        self.log(format!("mission '{title}' started by {name}"));
                        for mv in vehicles {
                            if !(400..=611).contains(&mv.model) {
                                self.log(format!("mission vehicle '{}' has invalid model {}", mv.key, mv.model));
                                continue;
                            }
                            let pos = Vec3::new(mv.pos[0], mv.pos[1], mv.pos[2]);
                            let vid = self.create_vehicle(mv.model, mv.colors, pos, mv.heading.to_radians());
                            self.missions.as_mut().unwrap().bind_vehicle(&mv.key, vid, pos);
                        }
                        let view = self.missions.as_ref().unwrap().view();
                        self.broadcast(ServerMsg::MissionMarkers(vec![]), true, None);
                        self.broadcast(ServerMsg::Mission(view), true, None);
                        self.broadcast(ServerMsg::Chat { from: None, text: format!("{name} started '{title}'") }, true, None);
                    }
                    Err(e) => self.send(pid, ServerMsg::Chat { from: None, text: format!("Can't start mission: {e}") }, true),
                }
            }
            ClientMsg::SpawnVehicle { model, pos, heading, colors: saved_colors, tuning } => {
                let p = self.players.get_mut(&pid).unwrap();
                if !(400..=611).contains(&model) || p.last_spawn.elapsed() < Duration::from_millis(800) || p.pos.distance(pos) > 50.0 {
                    return;
                }
                p.last_spawn = Instant::now();
                let name = p.name.clone();
                let colors = saved_colors.unwrap_or([rand::random::<u8>() % 127, rand::random::<u8>() % 127]);
                let id = self.create_vehicle(model, colors, pos, heading);
                if let Some(mut t) = tuning {
                    t.tidy();
                    if let Some(v) = self.vehicles.get_mut(&id) {
                        v.info.tuning = t.clone();
                    }
                    self.broadcast(ServerMsg::VehicleTuned { id, colors, tuning: t }, true, None);
                }
                if let Some(p) = self.players.get_mut(&pid) {
                    p.spawned.push(id);
                }
                self.send(pid, ServerMsg::Spawned { id }, true);
                self.log(format!("{name} spawned vehicle {model} (id {id})"));
            }
            ClientMsg::DiscardVehicle { id } => {
                let theirs = self.players.get(&pid).is_some_and(|p| p.spawned.contains(&id));
                let empty = self.vehicles.get(&id).is_some_and(|v| v.info.driver.is_none() && v.info.passengers.iter().all(|s| s.is_none()) && v.story.is_none());
                if theirs && empty {
                    self.remove_vehicle(id);
                }
            }
            ClientMsg::ModShop(view) => {
                let Some(v) = view else {
                    self.broadcast(ServerMsg::ModShop { id: pid, view: None }, true, Some(pid));
                    return;
                };
                let theirs = self.players.get(&pid).is_some_and(|p| p.vehicle == Some((v.vehicle, Seat::Driver)));
                let real = [v.cam, v.look, v.door].iter().all(|p| p.x.abs() < 20_000.0 && p.y.abs() < 20_000.0 && p.z.abs() < 5_000.0);
                if theirs && real && (1..=3).contains(&v.area) {
                    self.broadcast(ServerMsg::ModShop { id: pid, view: Some(v) }, false, Some(pid));
                }
            }
            ClientMsg::Garages(mut doors) => {
                doors.truncate(protocol::GARAGES);
                doors.retain(|d| (d.0 as usize) < protocol::GARAGES);
                // (to everyone: in a mod shop you're nowhere near your own garage)
                self.broadcast(ServerMsg::Garages { id: pid, doors }, false, Some(pid));
            }
            ClientMsg::OwnedPeds(mut peds) => {
                let Some(p) = self.players.get(&pid) else { return };
                let at = p.pos;
                peds.truncate(16);
                peds.retain(|o| o.pos.distance(at) < 250.0);
                let msg = ServerMsg::OwnedPeds { owner: pid, peds };
                for (oid, o) in self.players.iter_mut() {
                    if *oid != pid && o.pos.distance(at) < STREAM_RADIUS {
                        let b = o.chan.send(&msg, false);
                        let _ = self.sock.send_to(&b, o.addr);
                    }
                }
            }
            ClientMsg::PowerBlast { from, to, charge } => {
                let Some(p) = self.players.get(&pid) else { return };
                if p.pos.distance(from) > 30.0 || from.distance(to) > 400.0 {
                    return;
                }
                let charge = charge.min(100);
                let targets: Vec<PlayerId> = self.players.iter().filter(|(id, o)| **id != pid && o.pos.distance(to) < STREAM_RADIUS).map(|(id, _)| *id).collect();
                for t in targets {
                    self.send(t, ServerMsg::PowerBlast { id: pid, from, to, charge }, true);
                }
            }
            ClientMsg::TuneVehicle { id, colors, mut tuning } => {
                let me = Some(Occupant::Player(pid));
                let Some(v) = self.vehicles.get_mut(&id) else { return };
                if v.info.driver != me && !v.info.passengers.contains(&me) {
                    return;
                }
                tuning.tidy();
                v.info.colors = colors;
                v.info.tuning = tuning.clone();
                // A tuned car is someone's: keep it out of traffic clean-up.
                v.traffic = None;
                v.info.traffic = false;
                self.broadcast(ServerMsg::VehicleTuned { id, colors, tuning }, true, Some(pid));
            }
            ClientMsg::PedKilled { id } => {
                if let Some(p) = self.peds.get_mut(&id) {
                    if p.dead_since.is_none() {
                        p.dead_since = Some(Instant::now());
                        self.broadcast(ServerMsg::PedKilled { id }, true, Some(pid));
                    }
                }
            }
            ClientMsg::StoryState(mut state) => {
                if self.story_host != Some(pid) {
                    return;
                }
                state.blips.truncate(story::MAX_STORY_BLIPS);
                state.areas.truncate(story::MAX_STORY_AREAS);
                let on = state.mission.is_some();
                if on != self.story_mission {
                    self.story_mission = on;
                    self.log(match &state.mission {
                        Some(m) => format!("story mission '{m}' started"),
                        None => "story mission over".into(),
                    });
                }
                self.broadcast(ServerMsg::StoryState(state), false, Some(pid));
            }
            ClientMsg::StoryEvent { run, n, event } => {
                if self.story_host == Some(pid) {
                    self.broadcast(ServerMsg::StoryEvent { run, n, event }, true, Some(pid));
                }
            }
            ClientMsg::StoryPeds { alive, mut peds } => {
                if self.story_host != Some(pid) {
                    return;
                }
                peds.truncate(24);
                let at = self.players[&pid].pos;
                self.relay_near(pid, at, &ServerMsg::StoryPeds { owner: pid, alive, peds });
            }
            ClientMsg::OwnedPedHit { owner, id, damage } => {
                let (Some(p), Some(o)) = (self.players.get(&pid), self.players.get(&owner)) else { return };
                if owner != pid && p.pos.distance(o.pos) < STREAM_RADIUS && (0.0..=2000.0).contains(&damage) {
                    self.send(owner, ServerMsg::OwnedPedHit { id, damage }, true);
                }
            }
            ClientMsg::ShareVehicle { tag, vehicle, npcs } => self.on_share_vehicle(pid, tag, vehicle, npcs),
            ClientMsg::UnshareVehicle { id, gone } => {
                let Some(v) = self.vehicles.get_mut(&id) else { return };
                if v.story.map(|s| s.0) != Some(pid) {
                    return;
                }
                if gone {
                    self.remove_vehicle(id);
                } else {
                    v.story = None;
                    self.set_npcs(id, 0);
                }
            }
            ClientMsg::Ping { t } => self.send(pid, ServerMsg::Pong { t }, false),
            ClientMsg::Bye => self.drop_player(pid, "left"),
        }
    }

    // ---------------------------------------------------------------- story

    /// The first player to join runs the story, and gets it back when they
    /// return (not in the middle of someone else's mission).
    fn pick_story_host(&mut self) {
        let first = self.story_name.as_ref().and_then(|n| self.players.iter().filter(|(_, p)| p.name == *n).map(|(id, _)| *id).min());
        let current = self.story_host.filter(|h| self.players.contains_key(h));
        let is_first = current.is_some_and(|h| Some(&self.players[&h].name) == self.story_name.as_ref());
        let want = match (current, first) {
            (Some(_), Some(f)) if !is_first && !self.story_mission => Some(f),
            (Some(h), _) => Some(h),
            (None, Some(f)) => Some(f),
            (None, None) => self.players.keys().min().copied(),
        };
        if want == self.story_host {
            return;
        }
        // cars of the last host's mission are ordinary ones now
        let old: Vec<VehicleId> = self.vehicles.iter().filter(|(_, v)| v.story.is_some_and(|s| Some(s.0) != want)).map(|(id, _)| *id).collect();
        for id in old {
            self.vehicles.get_mut(&id).unwrap().story = None;
            self.set_npcs(id, 0);
        }
        self.story_host = want;
        self.story_mission = false;
        if let Some(h) = want {
            let name = self.players[&h].name.clone();
            self.log(format!("{name}'s game runs the story missions"));
            self.story_name.get_or_insert(name);
        }
        self.broadcast(ServerMsg::StoryHost { id: want }, true, None);
    }

    fn on_share_vehicle(&mut self, pid: PlayerId, tag: i32, vref: VehicleRef, npcs: u16) {
        if self.story_host != Some(pid) {
            return;
        }
        let known = self.vehicles.iter().find(|(_, v)| v.story == Some((pid, tag))).map(|(id, _)| *id);
        let id = match (known, vref) {
            (Some(id), _) => id,
            (None, VehicleRef::Net(id)) if self.vehicles.contains_key(&id) => id,
            (None, VehicleRef::Net(_)) => return,
            (None, VehicleRef::Local(lv)) => {
                if !(400..=611).contains(&lv.model) {
                    return;
                }
                // Their own game has this car: telling them it spawned could make another.
                self.create_vehicle_except(lv.model, lv.colors, lv.pos, lv.heading, Some(pid))
            }
        };
        let v = self.vehicles.get_mut(&id).unwrap();
        v.story = Some((pid, tag));
        v.traffic = None;
        v.info.traffic = false;
        self.set_npcs(id, npcs);
        let info = self.vehicles[&id].info.clone();
        self.send(pid, ServerMsg::VehicleShared { tag, info }, true);
    }

    /// Which seats the mission's people have. Players keep theirs.
    fn set_npcs(&mut self, id: VehicleId, npcs: u16) {
        let Some(v) = self.vehicles.get_mut(&id) else { return };
        let seat = |now: Option<Occupant>, bit: usize| match now {
            Some(Occupant::Player(_)) => now,
            _ => (npcs & (1 << bit) != 0).then_some(Occupant::Npc),
        };
        let driver = seat(v.info.driver, 0);
        let passengers: Vec<_> = v.info.passengers.iter().enumerate().map(|(i, p)| seat(*p, i + 1)).collect();
        if driver == v.info.driver && passengers == v.info.passengers {
            return;
        }
        v.info.driver = driver;
        v.info.passengers = passengers.clone();
        self.broadcast(ServerMsg::Occupancy { vehicle: id, driver, passengers }, true, None);
    }

    fn remove_vehicle(&mut self, id: VehicleId) {
        self.vehicles.remove(&id);
        for p in self.players.values_mut() {
            p.spawned.retain(|v| *v != id);
            if p.vehicle.is_some_and(|(v, _)| v == id) {
                p.vehicle = None;
                p.entering_since = None;
            }
        }
        self.broadcast(ServerMsg::VehicleRemoved { id }, true, None);
    }

    // ------------------------------------------------------------- vehicles

    fn on_enter(&mut self, pid: PlayerId, vref: VehicleRef, hijack: bool, max_passengers: u8) {
        let vid = match vref {
            VehicleRef::Net(id) => {
                if !self.vehicles.contains_key(&id) {
                    self.send(pid, ServerMsg::EnterDenied { reason: "That vehicle no longer exists".into() }, true);
                    return;
                }
                id
            }
            VehicleRef::Local(lv) => self.register_local_vehicle(lv),
        };

        let Some(v) = self.vehicles.get_mut(&vid) else { return };
        let maxp = (max_passengers as usize).min(MAX_PASSENGERS);
        v.info.max_passengers = maxp as u8;
        v.info.passengers.resize(maxp, None);
        let driver = v.info.driver;
        let free = v.info.passengers.iter().position(|s| s.is_none());

        // Leave any other car first.
        let p = self.players.get_mut(&pid).unwrap();
        p.hijacking = None;
        let inside = p.vehicle.is_some_and(|(c, _)| c == vid) && p.entering_since.is_none();
        if !inside {
            if let Some((old, _)) = p.vehicle.take() {
                self.free_seat(old, pid);
            }
        }

        if let (true, false, Some((_, seat))) = (inside, hijack, self.players[&pid].vehicle) {
            // they're in it already: there they stay
            self.take_seat(pid, vid, seat);
            return;
        }
        if hijack && !inside && driver.is_some_and(|o| o != Occupant::Player(pid)) {
            // They still have to walk over and pull the driver out, and may think
            // better of it: the seat changes hands when they say it's happened.
            let p = self.players.get_mut(&pid).unwrap();
            p.hijacking = Some(vid);
            p.entering_since = Some(Instant::now());
            self.send(pid, ServerMsg::EnterGranted { vehicle: vid, seat: Seat::Driver, jacking: driver }, true);
            return;
        }
        let seat = if hijack || driver.is_none() {
            Seat::Driver
        } else if let Some(i) = free {
            Seat::Passenger(i as u8)
        } else {
            let reason = if maxp == 0 { "No passenger seat. Hold F to hijack the driver" } else { "Vehicle is full. Hold F to hijack the driver" };
            self.send(pid, ServerMsg::EnterDenied { reason: reason.into() }, true);
            return;
        };
        self.take_seat(pid, vid, seat);
    }

    /// A hijack that's really happening.
    fn on_hijacked(&mut self, pid: PlayerId, vid: VehicleId) {
        self.players.get_mut(&pid).unwrap().hijacking = None;
        if self.vehicles.contains_key(&vid) {
            // (they know the seat is theirs)
            self.seat_player(pid, vid, Seat::Driver);
        }
    }

    /// The next free seat of the car they're in, driver's seat included.
    fn on_next_seat(&mut self, pid: PlayerId, vid: VehicleId) {
        let Some((_, now)) = self.players[&pid].vehicle.filter(|(c, _)| *c == vid) else { return };
        let Some(v) = self.vehicles.get(&vid) else { return };
        let seats: Vec<Option<Occupant>> = std::iter::once(v.info.driver).chain(v.info.passengers.iter().copied()).collect();
        let at = match now {
            Seat::Driver => 0,
            Seat::Passenger(i) => i as usize + 1,
        };
        match (1..seats.len()).map(|n| (at + n) % seats.len()).find(|i| seats[*i].is_none()) {
            Some(0) => self.take_seat(pid, vid, Seat::Driver),
            Some(i) => self.take_seat(pid, vid, Seat::Passenger(i as u8 - 1)),
            None => self.send(pid, ServerMsg::EnterDenied { reason: "No other seat is free".into() }, true),
        }
    }

    /// Seats them there, and whoever has that seat is out of the car.
    fn take_seat(&mut self, pid: PlayerId, vid: VehicleId, seat: Seat) {
        let jacking = self.seat_player(pid, vid, seat);
        self.send(pid, ServerMsg::EnterGranted { vehicle: vid, seat, jacking }, true);
    }

    fn seat_player(&mut self, pid: PlayerId, vid: VehicleId, seat: Seat) -> Option<Occupant> {
        let me = Occupant::Player(pid);
        let v = self.vehicles.get_mut(&vid).unwrap();
        let had = match seat {
            Seat::Driver => v.info.driver,
            Seat::Passenger(i) => v.info.passengers[i as usize],
        };
        let jacking = had.filter(|o| *o != me);
        // (from another seat of the same car)
        for s in std::iter::once(&mut v.info.driver).chain(v.info.passengers.iter_mut()) {
            if *s == Some(me) {
                *s = None;
            }
        }
        match seat {
            Seat::Driver => v.info.driver = Some(me),
            Seat::Passenger(i) => v.info.passengers[i as usize] = Some(me),
        }
        let mut converted = false;
        if seat == Seat::Driver && (jacking == Some(Occupant::Npc) || v.traffic.is_some()) {
            // A player now drives this ex-traffic car.
            v.traffic = None;
            v.info.traffic = false;
            converted = true;
        }
        v.last_update = Instant::now();
        let info = v.info.clone();

        if let Some(Occupant::Player(victim)) = jacking {
            if let Some(vp) = self.players.get_mut(&victim) {
                vp.vehicle = None;
            }
            self.send(victim, ServerMsg::Ejected { vehicle: vid, by: pid }, true);
        }
        let p = self.players.get_mut(&pid).unwrap();
        p.vehicle = Some((vid, seat));
        p.entering_since = Some(Instant::now());

        let name = self.players[&pid].name.clone();
        self.log(format!("{name} -> vehicle {vid} model {} as {seat:?}{}", info.model, if jacking.is_some() { " (HIJACK)" } else { "" }));
        if converted {
            self.broadcast(ServerMsg::VehicleSpawned(info.clone()), true, None);
        }
        self.broadcast(ServerMsg::Occupancy { vehicle: vid, driver: info.driver, passengers: info.passengers }, true, None);
        jacking
    }

    /// A client found a vehicle in its own world. Reuse a nearby registered one
    /// of the same model (another player already registered the same parked car).
    fn register_local_vehicle(&mut self, lv: LocalVehicle) -> VehicleId {
        if let Some((&id, _)) = self.vehicles.iter().find(|(_, v)| v.info.model == lv.model && v.info.state.pos.distance(lv.pos) < 4.0) {
            return id;
        }
        self.create_vehicle(lv.model, lv.colors, lv.pos, lv.heading)
    }

    /// Create a server vehicle (parked, no occupants) and replicate it to everyone.
    fn create_vehicle(&mut self, model: u16, colors: [u8; 2], pos: Vec3, heading: f32) -> VehicleId {
        self.create_vehicle_except(model, colors, pos, heading, None)
    }

    fn create_vehicle_except(&mut self, model: u16, colors: [u8; 2], pos: Vec3, heading: f32, except: Option<PlayerId>) -> VehicleId {
        self.trim_player_vehicles();
        let id = self.alloc_vehicle_id();
        let (fx, fy) = dir_from_heading(heading);
        let info = VehicleInfo {
            id,
            model,
            colors,
            max_passengers: 3,
            driver: None,
            passengers: vec![None; 3],
            traffic: false,
            tuning: Default::default(),
            state: VehicleState {
                id,
                pos,
                forward: Vec3::new(fx, fy, 0.0),
                right: Vec3::new(fy, -fx, 0.0),
                up: Vec3::new(0.0, 0.0, 1.0),
                health: 1000.0,
                ..Default::default()
            },
        };
        self.vehicles.insert(id, Vehicle { info: info.clone(), traffic: None, last_update: Instant::now(), owner: None, story: None, seen: None });
        self.broadcast(ServerMsg::VehicleSpawned(info), true, except);
        id
    }

    fn trim_player_vehicles(&mut self) {
        let protected = self.missions.as_ref().map(|m| m.active_vehicles()).unwrap_or_default();
        let mut empty: Vec<(Instant, VehicleId)> = self
            .vehicles
            .iter()
            .filter(|(id, v)| v.traffic.is_none() && !v.has_players() && v.story.is_none() && !protected.contains(id))
            .map(|(id, v)| (v.last_update, *id))
            .collect();
        let total = self.vehicles.values().filter(|v| v.traffic.is_none()).count();
        if total < MAX_PLAYER_VEHICLES {
            return;
        }
        empty.sort();
        for (_, id) in empty.into_iter().take(total + 1 - MAX_PLAYER_VEHICLES) {
            self.vehicles.remove(&id);
            self.broadcast(ServerMsg::VehicleRemoved { id }, true, None);
        }
    }

    fn alloc_vehicle_id(&mut self) -> VehicleId {
        let id = self.next_vehicle;
        self.next_vehicle = self.next_vehicle.wrapping_add(1).max(1);
        id
    }

    fn free_seat(&mut self, vid: VehicleId, pid: PlayerId) {
        let Some(v) = self.vehicles.get_mut(&vid) else { return };
        let me = Some(Occupant::Player(pid));
        let mut changed = false;
        if v.info.driver == me {
            v.info.driver = None;
            changed = true;
        }
        for s in v.info.passengers.iter_mut() {
            if *s == me {
                *s = None;
                changed = true;
            }
        }
        if changed {
            let (driver, passengers) = (v.info.driver, v.info.passengers.clone());
            self.broadcast(ServerMsg::Occupancy { vehicle: vid, driver, passengers }, true, None);
        }
    }

    // ----------------------------------------------------------------- tick

    fn tick(&mut self, dt: f32) {
        let news: Vec<String> = self.mod_news.iter().flat_map(|r| r.try_iter()).collect();
        for text in news {
            self.log(text.clone());
            self.broadcast(ServerMsg::Chat { from: None, text }, true, None);
        }
        // Timeouts.
        let dead: Vec<_> = self.players.iter().filter(|(_, p)| p.last_seen.elapsed() > TIMEOUT).map(|(id, _)| *id).collect();
        for id in dead {
            self.drop_player(id, "timed out");
        }

        self.step_traffic(dt);
        self.step_peds(dt);
        self.step_missions();
        self.update_owners();
        self.broadcast_state();
        if self.last_roster.elapsed() > ROSTER_EVERY {
            self.last_roster = Instant::now();
            let seats = self.players.iter().map(|(id, p)| (*id, p.vehicle)).collect();
            let vehicles = self.vehicles.keys().copied().collect();
            self.broadcast(ServerMsg::Roster { seats, vehicles }, false, None);
        }

        // Reliability resends / bare acks.
        for p in self.players.values_mut() {
            for b in p.chan.poll::<ServerMsg>() {
                let _ = self.sock.send_to(&b, p.addr);
            }
        }

        if let Some(addr) = self.register_addr {
            if self.last_register.elapsed() > Duration::from_secs(10) {
                self.last_register = Instant::now();
                let _ = self.sock.send_to(&encode_bare(&MasterMsg::Register(self.info())), addr);
            }
        }
        if self.last_status.elapsed() > Duration::from_millis(500) {
            self.last_status = Instant::now();
            self.publish_status();
        }
    }

    fn broadcast_state(&mut self) {
        // Map blips: every player's position, any distance, once a second.
        if self.last_positions.elapsed() > Duration::from_secs(1) {
            self.last_positions = Instant::now();
            let all: Vec<(PlayerId, Vec3)> = self.players.iter().map(|(id, p)| (*id, p.pos)).collect();
            for (oid, o) in self.players.iter_mut() {
                let others: Vec<(PlayerId, Vec3)> = all.iter().filter(|(id, _)| id != oid).copied().collect();
                if !others.is_empty() {
                    let b = o.chan.send(&ServerMsg::PlayerPositions(others), false);
                    let _ = self.sock.send_to(&b, o.addr);
                }
            }
        }
        // On-foot players and driven cars are relayed the moment their update
        // arrives (relay_near). Parked player cars: every 2 s.
        let parked_too = self.last_parked_send.elapsed() > Duration::from_secs(2);
        if !parked_too {
            return;
        }
        self.last_parked_send = Instant::now();
        let states: Vec<VehicleState> = self
            .vehicles
            .values()
            .filter(|v| v.traffic.is_none() && !matches!(v.info.driver, Some(Occupant::Player(_))))
            .map(|v| v.info.state)
            .collect();
        if !states.is_empty() {
            for p in self.players.values_mut() {
                let near: Vec<VehicleState> = states.iter().filter(|s| s.pos.distance(p.pos) < STREAM_RADIUS).copied().collect();
                for chunk in near.chunks(24) {
                    let b = p.chan.send(&ServerMsg::Vehicles(chunk.to_vec()), false);
                    let _ = self.sock.send_to(&b, p.addr);
                }
            }
        }
    }

    fn step_peds(&mut self, dt: f32) {
        let Some(g) = self.ped_paths.take() else { return };
        let players: Vec<Vec3> = self.players.values().map(|p| p.pos).collect();
        let mut removed = vec![];
        for (id, p) in self.peds.iter_mut() {
            let (pos, _, _) = peds::pose(&g, &p.agent);
            let far = players.iter().all(|pl| pl.distance(pos) > PED_DESPAWN);
            if far || p.dead_since.is_some_and(|t| t.elapsed() > Duration::from_secs(20)) {
                removed.push(*id);
                continue;
            }
            if p.dead_since.is_none() {
                peds::step(&g, &mut p.agent, dt, &mut self.rng);
            }
        }
        for id in &removed {
            self.peds.remove(id);
        }
        if !removed.is_empty() {
            self.broadcast(ServerMsg::PedsRemoved(removed), true, None);
        }
        // Keep density around each player.
        let want = self.cfg.peds_per_player;
        for &c in &players {
            let near = self.peds.values().filter(|p| peds::pose(&g, &p.agent).0.distance(c) < PED_SPAWN_MAX).count();
            for _ in 0..want.saturating_sub(near).min(2) {
                if self.peds.len() >= want * 6 {
                    break;
                }
                let Some(agent) = peds::spawn(&g, &mut self.rng, c, &players, PED_SPAWN_MIN, PED_SPAWN_MAX, &self.ped_models) else { break };
                let id = self.next_ped;
                self.next_ped = self.next_ped.wrapping_add(1).max(1);
                self.peds.insert(id, Ped { agent, dead_since: None });
            }
        }
        // Stream.
        if self.last_ped_send.elapsed() >= PED_SEND_EVERY {
            self.last_ped_send = Instant::now();
            let all: Vec<NetPed> = self
                .peds
                .iter()
                .map(|(id, p)| {
                    let (pos, heading, next) = peds::pose(&g, &p.agent);
                    let moving = p.dead_since.is_none() && p.agent.pause <= 0.0;
                    NetPed { id: *id, model: p.agent.model, pos, heading, speed: if moving { p.agent.speed } else { 0.0 }, next, dead: p.dead_since.is_some() }
                })
                .collect();
            for pl in self.players.values_mut() {
                let near: Vec<NetPed> = all.iter().filter(|n| n.pos.distance(pl.pos) < PED_STREAM).copied().collect();
                for chunk in near.chunks(24) {
                    let b = pl.chan.send(&ServerMsg::Peds(chunk.to_vec()), false);
                    let _ = self.sock.send_to(&b, pl.addr);
                }
            }
        }
        self.ped_paths = Some(g);
    }

    fn step_traffic(&mut self, dt: f32) {
        let Some(roads) = self.roads.take() else { return };
        self.step_traffic_with(&roads, dt);
        self.roads = Some(roads);
    }

    fn step_traffic_with(&mut self, roads: &RoadGraph, dt: f32) {
        let player_pos: Vec<Vec3> = self.players.values().map(|p| p.pos).collect();

        // What can be in the way: every vehicle and on-foot player, and how it moves.
        let obstacles: Vec<(VehicleId, Vec3, Vec3, Vec3)> = self
            .vehicles
            .iter()
            .map(|(id, v)| (*id, v.traffic.as_ref().map(|a| traffic::pose(roads, a).0).unwrap_or(v.info.state.pos), v.info.state.vel, v.info.state.forward))
            .chain(self.players.values().filter_map(|p| p.on_foot.map(|s| (0, s.pos, Vec3::ZERO, Vec3::ZERO))))
            // a car that's been knocked about is where the players see it, too
            .chain(self.vehicles.iter().filter_map(|(id, v)| v.seen.filter(|(_, t)| t.elapsed() < SEEN_FOR).map(|(p, _)| (*id, p, Vec3::ZERO, v.info.state.forward))))
            .collect();

        // Traffic stops for a player climbing in (as passenger, or before a jack).
        let being_entered: Vec<VehicleId> = self
            .players
            .values()
            .filter(|p| p.entering_since.is_some_and(|t| t.elapsed() < ENTER_GRACE))
            .filter_map(|p| p.hijacking.or(p.vehicle.map(|(v, _)| v)))
            .collect();
        // Every car's next stretch of road: traffic along its route, player cars
        // along their velocity. Used to give way at junctions.
        let routes: Vec<(VehicleId, Vec3, f32, Vec<Vec3>)> = self
            .vehicles
            .iter()
            .filter_map(|(id, v)| match v.traffic.as_ref() {
                Some(a) => {
                    Some((*id, traffic::pose(roads, a).0, a.speed, traffic::lookahead(roads, a, 30.0)))
                }
                None if v.has_players() => {
                    let s = v.info.state;
                    let sp = s.vel.length_2d();
                    (sp > 1.0).then(|| (*id, s.pos, sp, vec![s.pos, s.pos + s.vel * 2.0]))
                }
                None => None,
            })
            .collect();
        let mut removed = Vec::new();
        for (id, v) in self.vehicles.iter_mut() {
            let occupied = v.has_players();
            let Some(agent) = v.traffic.as_mut() else { continue };
            let (pos, _) = traffic::pose(roads, agent);
            if !occupied && player_pos.iter().all(|p| p.distance(pos) > TRAFFIC_DESPAWN) {
                removed.push(*id);
                continue;
            }
            // Stuck for good: gone once nobody's near enough to see it go.
            if !occupied && agent.waited > 20.0 && player_pos.iter().all(|p| p.distance(pos) > if agent.waited > 60.0 { 30.0 } else { 70.0 }) {
                removed.push(*id);
                continue;
            }
            let path = traffic::lookahead(roads, agent, 30.0);
            let behind = |path: &[Vec3]| {
                obstacles
                    .iter()
                    .filter(|(oid, op, ..)| oid != id && op.distance(pos) < 34.0)
                    .filter_map(|(_, op, vel, facing)| road::in_the_way(path, *op, *facing).map(|(along, dir)| road::speed_behind(along, vel.x * dir.x + vel.y * dir.y)))
                    .fold(f32::MAX, f32::min)
            };
            let mut limit = if being_entered.contains(id) { 0.0 } else { behind(&path) };
            // Can't get through (someone's standing there, a crash): turn round.
            if limit < 0.5 && agent.waited > 9.0 && !occupied && !being_entered.contains(id) && v.seen.is_none_or(|(p, t)| t.elapsed() > SEEN_FOR || p.distance(pos) < 4.0) {
                let mut back = agent.clone();
                if traffic::turn_round(roads, &mut back, &mut self.rng) && behind(&traffic::lookahead(roads, &back, 14.0)) > 5.0 {
                    let there = traffic::pose(roads, &back).0;
                    if obstacles.iter().all(|(oid, op, ..)| oid == id || op.distance(there) > 7.0) {
                        *agent = back;
                        limit = 0.0;
                    }
                }
            }
            // Give way: another car's route crosses ours and it gets to the
            // crossing first (ties: lower id goes first). Not for ever: cars that
            // all wait for each other go one by one.
            if limit > 0.5 {
                if let Some((_, _, my_speed, mine)) = routes.iter().find(|r| r.0 == *id) {
                    let patience = 3.0 + (*id % 5) as f32;
                    limit = routes
                        .iter()
                        .filter(|(oid, opos, ..)| oid != id && opos.distance(pos) < 45.0)
                        .filter_map(|(oid, _, ospeed, other)| {
                            // where the routes cross or merge into the same lane
                            let (d_me, d_them) = traffic::conflict(mine, other)?;
                            if agent.waited > patience && *ospeed < 0.3 && d_them > 3.0 {
                                return None;
                            }
                            traffic::give_way(d_me, *my_speed, d_them, *ospeed, oid < id)
                        })
                        .fold(limit, f32::min);
                }
            }
            traffic::step(roads, agent, dt, limit, &mut self.rng);
            let (npos, nheading) = traffic::pose(roads, agent);
            let (fx, fy) = dir_from_heading(nheading);
            let s = &mut v.info.state;
            s.vel = Vec3::new(fx, fy, 0.0) * agent.speed;
            s.pos = npos;
            s.forward = Vec3::new(fx, fy, 0.0);
            s.right = Vec3::new(fy, -fx, 0.0);
            s.up = Vec3::new(0.0, 0.0, 1.0);
        }
        for id in &removed {
            self.vehicles.remove(id);
        }
        if !removed.is_empty() {
            self.broadcast(ServerMsg::TrafficRemoved(removed), false, None);
        }

        // Spawn to keep density around each player.
        let traffic_total = self.vehicles.values().filter(|v| v.traffic.is_some()).count();
        let mut budget = self.cfg.traffic_max.saturating_sub(traffic_total);
        for &center in &player_pos {
            if budget == 0 {
                break;
            }
            let near = self.vehicles.values().filter(|v| v.traffic.is_some() && v.info.state.pos.distance(center) < TRAFFIC_SPAWN_MAX).count();
            // At most 2 spawns per player per tick so density ramps in smoothly.
            for _ in 0..self.cfg.traffic_per_player.saturating_sub(near).min(2) {
                if budget == 0 {
                    break;
                }
                let Some(agent) = traffic::spawn(roads, &mut self.rng, center, &player_pos, TRAFFIC_SPAWN_MIN, TRAFFIC_SPAWN_MAX, &self.drivers) else { break };
                // Never spawn into (or right next to) another car: they'd end up stacked.
                let spawn_at = traffic::pose(roads, &agent).0;
                if self.vehicles.values().any(|v| {
                    let p = v.traffic.as_ref().map(|a| traffic::pose(roads, a).0).unwrap_or(v.info.state.pos);
                    p.distance(spawn_at) < 10.0
                }) {
                    budget -= 1;
                    continue;
                }
                let id = self.next_vehicle;
                self.next_vehicle = self.next_vehicle.wrapping_add(1).max(1);
                let (pos, heading) = traffic::pose(roads, &agent);
                let (fx, fy) = dir_from_heading(heading);
                let model = self.car_models[self.rng.gen_range(0..self.car_models.len())];
                let info = VehicleInfo {
                    id,
                    model,
                    colors: [self.rng.gen_range(0..127), self.rng.gen_range(0..127)],
                    max_passengers: 3,
                    driver: Some(Occupant::Npc),
                    passengers: vec![None; 3],
                    traffic: true,
                    tuning: Default::default(),
                    state: VehicleState {
                        id,
                        pos,
                        forward: Vec3::new(fx, fy, 0.0),
                        right: Vec3::new(fy, -fx, 0.0),
                        up: Vec3::new(0.0, 0.0, 1.0),
                        health: 1000.0,
                        ..Default::default()
                    },
                };
                self.vehicles.insert(id, Vehicle { info, traffic: Some(agent), last_update: Instant::now(), owner: None, story: None, seen: None });
                budget -= 1;
            }
        }

        // Stream traffic to each player at 10 Hz.
        if self.last_traffic_send.elapsed() < TRAFFIC_SEND_EVERY {
            return;
        }
        self.last_traffic_send = Instant::now();
        let cars: Vec<TrafficCar> = self
            .vehicles
            .values()
            .filter_map(|v| {
                let a = v.traffic.as_ref()?;
                let s = &v.info.state;
                Some(TrafficCar {
                    id: v.info.id,
                    model: v.info.model,
                    driver_model: a.driver_model,
                    colors: v.info.colors,
                    pos: s.pos,
                    heading: heading_from_dir(s.forward.x, s.forward.y),
                    speed: a.speed,
                    waypoints: traffic::waypoints(roads, a),
                })
            })
            .collect();
        for p in self.players.values_mut() {
            let near: Vec<TrafficCar> = cars.iter().filter(|c| c.pos.distance(p.pos) < STREAM_RADIUS).cloned().collect();
            for chunk in near.chunks(16) {
                let b = p.chan.send(&ServerMsg::Traffic(chunk.to_vec()), false);
                let _ = self.sock.send_to(&b, p.addr);
            }
        }
    }

    fn step_missions(&mut self) {
        let Some(m) = self.missions.as_mut() else { return };
        let views: Vec<missions::PlayerView> = self
            .players
            .iter()
            .map(|(id, p)| missions::PlayerView { id: *id, name: p.name.clone(), pos: p.pos, vehicle: p.vehicle.map(|(v, _)| v), alive: p.health > 0.0 })
            .collect();
        let vehicle_views: HashMap<VehicleId, missions::VehicleView> = m
            .active_vehicles()
            .into_iter()
            .filter_map(|id| self.vehicles.get(&id).map(|v| (id, missions::VehicleView { pos: v.info.state.pos, health: v.info.state.health })))
            .collect();
        let events = m.tick(&views, &vehicle_views);
        for e in events {
            match e {
                missions::Event::Update(v) => self.broadcast(ServerMsg::Mission(v), false, None),
                missions::Event::Cleanup(ids) => {
                    for id in ids {
                        if self.vehicles.get(&id).is_some_and(|v| !v.has_players()) {
                            self.vehicles.remove(&id);
                            self.broadcast(ServerMsg::VehicleRemoved { id }, true, None);
                        }
                    }
                }
                missions::Event::Passed { title, reward } => {
                    self.log(format!("mission '{title}' PASSED"));
                    self.broadcast(ServerMsg::MissionPassed { title, reward }, true, None);
                }
                missions::Event::Failed { title, reason } => {
                    self.log(format!("mission '{title}' failed: {reason}"));
                    self.broadcast(ServerMsg::MissionFailed { title, reason }, true, None);
                }
                missions::Event::MarkersChanged => {
                    let markers = self.missions.as_ref().unwrap().markers();
                    self.broadcast(ServerMsg::MissionMarkers(markers), true, None);
                }
            }
        }
    }

    // ------------------------------------------------------------- helpers

    fn drop_player(&mut self, pid: PlayerId, why: &str) {
        let Some(p) = self.players.remove(&pid) else { return };
        self.by_addr.remove(&p.addr);
        if let Some((vid, _)) = p.vehicle {
            self.free_seat(vid, pid);
        }
        self.log(format!("{} {why}", p.name));
        self.broadcast(ServerMsg::PlayerLeft { id: pid }, true, None);
        self.pick_story_host();
        self.broadcast(ServerMsg::Chat { from: None, text: format!("{} {why}", p.name) }, true, None);
    }

    fn send(&mut self, pid: PlayerId, msg: ServerMsg, reliable: bool) {
        if let Some(p) = self.players.get_mut(&pid) {
            let b = p.chan.send(&msg, reliable);
            let _ = self.sock.send_to(&b, p.addr);
        }
    }

    /// Give every player car one simulating owner: its driver, or (empty) the
    /// nearest player within range, switching only when someone is clearly closer.
    fn update_owners(&mut self) {
        if self.last_owner_check.elapsed() < Duration::from_millis(500) {
            return;
        }
        self.last_owner_check = Instant::now();
        const RANGE: f32 = 150.0;
        const HYSTERESIS: f32 = 8.0;
        let players: Vec<(PlayerId, Vec3)> = self.players.iter().map(|(id, p)| (*id, p.pos)).collect();
        let mut changes = vec![];
        for (vid, v) in self.vehicles.iter_mut() {
            if v.traffic.is_some() {
                continue;
            }
            let pos = v.info.state.pos;
            let want = if let Some(Occupant::Player(d)) = v.info.driver {
                Some(d)
            } else if let Some((host, _)) = v.story {
                Some(host)
            } else {
                let nearest = players.iter().map(|(id, p)| (*id, p.distance(pos))).filter(|(_, d)| *d < RANGE).min_by(|a, b| a.1.total_cmp(&b.1));
                let current = v.owner.and_then(|o| players.iter().find(|(id, _)| *id == o)).map(|(id, p)| (*id, p.distance(pos))).filter(|(_, d)| *d < RANGE);
                match (current, nearest) {
                    (Some((c, dc)), Some((n, dn))) if n != c && dn + HYSTERESIS < dc => Some(n),
                    (Some((c, _)), _) => Some(c),
                    (None, n) => n.map(|(id, _)| id),
                }
            };
            if want != v.owner {
                v.owner = want;
                changes.push((*vid, want));
            }
        }
        for (id, owner) in changes {
            self.broadcast(ServerMsg::VehicleOwner { id, owner }, true, None);
        }
    }

    /// Unreliable send to every other player within streaming range of `at`.
    fn relay_near(&mut self, from: PlayerId, at: Vec3, msg: &ServerMsg) {
        for (id, p) in self.players.iter_mut() {
            if *id != from && p.pos.distance(at) < STREAM_RADIUS {
                let b = p.chan.send(msg, false);
                let _ = self.sock.send_to(&b, p.addr);
            }
        }
    }

    fn broadcast(&mut self, msg: ServerMsg, reliable: bool, except: Option<PlayerId>) {
        for (id, p) in self.players.iter_mut() {
            if Some(*id) != except {
                let b = p.chan.send(&msg, reliable);
                let _ = self.sock.send_to(&b, p.addr);
            }
        }
    }

    fn poll_master_socket(&mut self, buf: &mut [u8]) {
        let Some(ms) = self.master_sock.as_ref() else { return };
        while let Ok((n, addr)) = ms.recv_from(buf) {
            match decode_bare::<MasterMsg>(&buf[..n]) {
                Some(MasterMsg::Register(info)) => {
                    self.registry.insert(addr, (Instant::now(), info));
                }
                Some(MasterMsg::Query) => {
                    self.registry.retain(|_, (t, _)| t.elapsed() < Duration::from_secs(35));
                    let mut list: Vec<(String, ServerInfo)> =
                        self.registry.iter().map(|(a, (_, i))| (format!("{}:{}", a.ip(), i.port), i.clone())).collect();
                    list.push((format!("{}:{}", local_ip_hint(addr), self.cfg.port), self.info()));
                    let _ = ms.send_to(&encode_bare(&MasterMsg::List(list)), addr);
                }
                _ => {}
            }
        }
    }

    fn publish_status(&self) {
        let mut st = self.status.lock().unwrap();
        st.players = self
            .players
            .iter()
            .map(|(id, p)| PlayerStatus { id: *id, name: p.name.clone(), skin: p.appearance.skin, pos: p.pos, in_vehicle: p.vehicle })
            .collect();
        st.players.sort_by_key(|p| p.id);
        st.vehicles = self.vehicles.values().filter(|v| v.traffic.is_none()).count();
        st.traffic = self.vehicles.len() - st.vehicles;
        st.mission = self.missions.as_ref().and_then(|m| m.active_title());
        st.completed_missions = self.missions.as_ref().map(|m| m.campaign.completed.len()).unwrap_or(0);
        st.total_missions = self.missions.as_ref().map(|m| m.defs.len()).unwrap_or(0);
    }
}

/// Best guess of the address a querying client should use to reach this server.
fn local_ip_hint(peer: SocketAddr) -> String {
    UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| {
            s.connect(peer)?;
            s.local_addr()
        })
        .map(|a| a.ip().to_string())
        .unwrap_or_else(|_| "127.0.0.1".into())
}

// --------------------------------------------------------------------------
// Client-side helpers used by the launcher (LAN scan + master query)
// --------------------------------------------------------------------------

/// Broadcast a discovery probe on the LAN and collect replies for `wait`.
pub fn discover_lan(wait: Duration) -> Vec<(SocketAddr, ServerInfo)> {
    let Ok(sock) = UdpSocket::bind("0.0.0.0:0") else { return vec![] };
    let _ = sock.set_broadcast(true);
    let _ = sock.set_read_timeout(Some(Duration::from_millis(50)));
    let probe = encode_bare(&ClientMsg::Discover);
    for port in DISCOVERY_PORTS {
        let _ = sock.send_to(&probe, ("255.255.255.255", port));
        let _ = sock.send_to(&probe, ("127.0.0.1", port)); // servers on this machine
    }
    collect_infos(&sock, wait)
}

fn collect_infos(sock: &UdpSocket, wait: Duration) -> Vec<(SocketAddr, ServerInfo)> {
    let deadline = Instant::now() + wait;
    let mut out: Vec<(SocketAddr, ServerInfo)> = Vec::new();
    let mut buf = [0u8; 2048];
    while Instant::now() < deadline {
        if let Ok((n, addr)) = sock.recv_from(&mut buf) {
            if let Some(ServerMsg::Info(info)) = decode_bare::<ServerMsg>(&buf[..n]) {
                // Same server seen via loopback and LAN: keep one.
                if !out.iter().any(|(a, i)| a.port() == addr.port() && i.name == info.name) {
                    out.push((addr, info));
                }
            }
        }
    }
    out
}

/// Ask a master server for its registered servers.
pub fn query_master(master: &str, wait: Duration) -> io::Result<Vec<(String, ServerInfo)>> {
    let addr = if master.contains(':') { master.to_string() } else { format!("{master}:{MASTER_PORT}") };
    let sock = UdpSocket::bind("0.0.0.0:0")?;
    sock.set_read_timeout(Some(wait))?;
    sock.send_to(&encode_bare(&MasterMsg::Query), &addr)?;
    let mut buf = vec![0u8; 64 * 1024];
    let (n, _) = sock.recv_from(&mut buf)?;
    match decode_bare::<MasterMsg>(&buf[..n]) {
        Some(MasterMsg::List(l)) => Ok(l),
        _ => Err(io::Error::new(io::ErrorKind::InvalidData, "bad master reply")),
    }
}

/// Ping one server directly (manual IP entry).
pub fn query_server(addr: &str, wait: Duration) -> Option<(SocketAddr, ServerInfo)> {
    let target = addr.to_socket_addrs().ok()?.next()?;
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.set_read_timeout(Some(Duration::from_millis(50))).ok()?;
    sock.send_to(&encode_bare(&ClientMsg::Discover), target).ok()?;
    collect_infos(&sock, wait).into_iter().next()
}

fn panic_text(e: &Box<dyn std::any::Any + Send>) -> String {
    e.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| e.downcast_ref::<String>().cloned()).unwrap_or_else(|| "unknown".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::SeedableRng;

    /// Do two cars (4.8 x 2 m) or a car and a point overlap?
    fn touching(a: &VehicleState, b: &VehicleState, half_b: (f32, f32)) -> bool {
        let half_a = (2.4, 1.0);
        let d = b.pos - a.pos;
        if d.z.abs() > 3.0 {
            return false;
        }
        let dot = |u: Vec3, v: Vec3| u.x * v.x + u.y * v.y;
        [a.forward, a.right, b.forward, b.right].iter().all(|ax| {
            let ra = half_a.0 * dot(a.forward, *ax).abs() + half_a.1 * dot(a.right, *ax).abs();
            let rb = half_b.0 * dot(b.forward, *ax).abs() + half_b.1 * dot(b.right, *ax).abs();
            dot(d, *ax).abs() < ra + rb
        })
    }

    #[derive(Debug, Default)]
    struct Seen {
        /// different pairs of cars that drove into each other
        crashes: usize,
        /// cars that drove into the player
        run_over: usize,
        /// longest a car has stood still, seconds
        longest_stop: f32,
        /// share of the time cars were standing
        standing: f32,
        /// how many cars there were, on average
        cars: f32,
    }

    /// `minutes` of traffic round a player standing at `at`.
    fn watch(at: Vec3, minutes: f32, seed: u64) -> Option<Seen> {
        let game_dir = GameInstall::guess()?;
        let cfg = ServerConfig { port: 0, master: false, peds_per_player: 0, game_dir: Some(game_dir), share_mods: false, ..Default::default() };
        let mut s = Server::new(cfg, Default::default()).unwrap();
        s.rng = StdRng::seed_from_u64(seed);
        let addr: SocketAddr = s.sock.local_addr().map(|a| ([127, 0, 0, 1], a.port()).into()).unwrap();
        let now = Instant::now();
        s.players.insert(1, Player {
            addr,
            chan: Channel::new(),
            name: "Me".into(),
            appearance: Default::default(),
            last_seen: now,
            pos: at,
            health: 100.0,
            on_foot: Some(OnFootState { pos: at, ..Default::default() }),
            vehicle: None,
            last_spawn: now,
            spawned: vec![],
            entering_since: None,
            hijacking: None,
        });
        let roads = s.roads.take()?;
        let me = VehicleState { pos: at, forward: Vec3::new(0.0, 1.0, 0.0), right: Vec3::new(1.0, 0.0, 0.0), ..Default::default() };
        let (mut out, mut pairs, mut hit) = (Seen::default(), std::collections::HashSet::new(), std::collections::HashSet::new());
        let mut still: HashMap<VehicleId, f32> = HashMap::new();
        let (dt, steps) = (0.05, (minutes * 60.0 / 0.05) as usize);
        let (mut stood, mut total) = (0usize, 0usize);
        for _ in 0..steps {
            s.step_traffic_with(&roads, dt);
            let cars: Vec<(VehicleId, VehicleState, f32)> = s.vehicles.iter().filter_map(|(id, v)| Some((*id, v.info.state, v.traffic.as_ref()?.speed))).collect();
            for (i, (id, a, speed)) in cars.iter().enumerate() {
                let t = still.entry(*id).or_default();
                *t = if *speed < 0.3 { *t + dt } else { 0.0 };
                out.longest_stop = out.longest_stop.max(*t);
                stood += (*speed < 0.3) as usize;
                total += 1;
                if touching(a, &me, (0.4, 0.4)) {
                    hit.insert(*id);
                }
                for (id2, b, _) in &cars[i + 1..] {
                    if touching(a, b, (2.4, 1.0)) {
                        if pairs.insert((*id.min(id2), *id.max(id2))) && std::env::var("SHOW").is_ok() {
                            let cos = a.forward.x * b.forward.x + a.forward.y * b.forward.y;
                            println!("  crash {id}/{id2} at ({:.0}, {:.0}) cos {cos:.2} speeds {:.1} {:.1} apart {:.1}", a.pos.x, a.pos.y, a.vel.length(), b.vel.length(), a.pos.distance(b.pos));
                        }
                    }
                }
            }
        }
        (out.crashes, out.run_over) = (pairs.len(), hit.len());
        (out.standing, out.cars) = (stood as f32 / total.max(1) as f32, total as f32 / steps as f32);
        Some(out)
    }

    /// Places to stand: in the lane of roads round Grove Street, and off them.
    fn spots() -> Option<Vec<(&'static str, Vec3)>> {
        let g = GameInstall::new(GameInstall::guess()?).road_graph().ok()?;
        let mut rng = StdRng::seed_from_u64(3);
        let near = |x: f32, y: f32, r: &mut StdRng| traffic::spawn(&g, r, Vec3::new(x, y, 13.0), &[], 0.0, 25.0, &[7]).map(|a| traffic::pose(&g, &a).0);
        Some(vec![
            ("off the road", Vec3::new(2495.0, -1640.0, 14.0)),
            ("Grove Street", near(2490.0, -1668.0, &mut rng)?),
            ("its entrance", near(2410.0, -1660.0, &mut rng)?),
            ("a junction", near(2340.0, -1660.0, &mut rng)?),
        ])
    }

    #[test]
    fn traffic_stops_for_what_is_in_the_road() {
        let Some(spots) = spots() else { return };
        let all: Vec<_> = std::thread::scope(|sc| {
            let runs: Vec<_> = spots.iter().flat_map(|&(name, at)| (11..14).map(move |seed| (name, at, seed))).map(|(name, at, seed)| sc.spawn(move || (name, at, watch(at, 6.0, seed)))).collect();
            runs.into_iter().map(|r| r.join().unwrap()).collect()
        });
        let (mut crashes, mut run_over) = (0, 0);
        for (name, at, seen) in &all {
            let Some(seen) = seen else { return };
            println!("{name} {at:?}: {seen:?}");
            assert!(seen.cars > 5.0, "hardly any traffic {name}");
            crashes += seen.crashes;
            run_over += seen.run_over;
        }
        // (over 100 crashes, and the player run over, before cars gave way; it
        // isn't the same every time, hence the slack)
        assert!(crashes <= 15, "{crashes} crashes");
        assert_eq!(run_over, 0, "drove into the player");
    }
}
