//! End-to-end: real server on loopback, fake clients speaking the protocol.

use protocol::*;
use server::{start, ServerConfig};
use std::net::UdpSocket;
use std::time::{Duration, Instant};

struct TestClient {
    sock: UdpSocket,
    chan: Channel,
    id: PlayerId,
    log: Vec<ServerMsg>,
}

impl TestClient {
    fn connect(port: u16, name: &str) -> TestClient {
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        sock.connect(("127.0.0.1", port)).unwrap();
        sock.set_read_timeout(Some(Duration::from_millis(10))).unwrap();
        let mut c = TestClient { sock, chan: Channel::new(), id: 0, log: vec![] };
        let hello = ClientMsg::Hello { version: PROTOCOL_VERSION, name: name.into(), appearance: Appearance { skin: 0, clothes: vec![], custom: None, cj_desc: None } };
        let b = c.chan.send(&hello, true);
        c.sock.send(&b).unwrap();
        let w = c.wait(|m| matches!(m, ServerMsg::Welcome { .. }), "welcome");
        if let ServerMsg::Welcome { your_id, .. } = w {
            c.id = your_id;
        }
        c
    }

    fn send(&mut self, m: ClientMsg, reliable: bool) {
        let b = self.chan.send(&m, reliable);
        self.sock.send(&b).unwrap();
    }

    fn pump(&mut self) {
        let mut buf = vec![0u8; 65536];
        while let Ok(n) = self.sock.recv(&mut buf) {
            if let Some(m) = self.chan.receive::<ServerMsg>(&buf[..n]) {
                self.log.push(m);
            }
        }
        for b in self.chan.poll::<ClientMsg>() {
            let _ = self.sock.send(&b);
        }
    }

    fn wait(&mut self, pred: impl Fn(&ServerMsg) -> bool, what: &str) -> ServerMsg {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(i) = self.log.iter().position(&pred) {
                return self.log.remove(i);
            }
            assert!(Instant::now() < deadline, "timed out waiting for {what}; got {:?}", self.log.iter().map(|m| format!("{m:?}").chars().take(60).collect::<String>()).collect::<Vec<_>>());
            self.pump();
        }
    }

    fn on_foot(&mut self, pos: Vec3) {
        self.send(ClientMsg::OnFoot(OnFootState { pos, health: 100.0, ..Default::default() }), false);
    }
}

#[test]
fn seats_hijack_traffic_discovery_and_missions() {
    let port = 47_777;
    let dir = std::env::temp_dir().join(format!("sa-coop-test-{}", std::process::id()));
    let cfg = ServerConfig { name: "E2E".into(), port, master: true, missions: true, data_dir: dir.clone(), ..Default::default() };
    let has_roads = cfg.game_dir.is_some();
    let _server = start(cfg).expect("server start");

    // Direct query (same path the launcher's "Add server" uses).
    let (_, info) = server::query_server(&format!("127.0.0.1:{port}"), Duration::from_millis(800)).expect("server answers discovery");
    assert_eq!(info.name, "E2E");
    assert!(info.master);

    let grove = Vec3::new(2495.0, -1687.0, 13.5);
    let mut a = TestClient::connect(port, "Alice");
    let mut b = TestClient::connect(port, "Bob");
    a.wait(|m| matches!(m, ServerMsg::PlayerJoined { name, .. } if name == "Bob"), "Bob joined");
    b.wait(|m| matches!(m, ServerMsg::MissionMarkers(l) if !l.is_empty()), "mission markers");
    a.on_foot(grove);
    b.on_foot(grove);

    // On-foot state is relayed.
    b.on_foot(grove + Vec3::new(1.0, 0.0, 0.0));
    a.wait(|m| matches!(m, ServerMsg::PlayerOnFoot { .. }), "relayed on-foot state");

    // Alice taps F on a parked car => registered + driver seat.
    let car = LocalVehicle { model: 400, colors: [1, 1], pos: grove + Vec3::new(3.0, 0.0, 0.0), heading: 0.0 };
    a.send(ClientMsg::EnterRequest { vehicle: VehicleRef::Local(car), hijack: false, max_passengers: 3 }, true);
    let g = a.wait(|m| matches!(m, ServerMsg::EnterGranted { .. }), "alice granted");
    let ServerMsg::EnterGranted { vehicle: vid, seat, jacking } = g else { unreachable!() };
    assert_eq!(seat, Seat::Driver);
    assert_eq!(jacking, None);
    b.wait(|m| matches!(m, ServerMsg::VehicleSpawned(i) if i.id == vid), "bob sees vehicle");

    // Bob registers the *same* parked car from his world => deduplicated, gets passenger seat 0.
    b.send(ClientMsg::EnterRequest { vehicle: VehicleRef::Local(car), hijack: false, max_passengers: 3 }, true);
    let g = b.wait(|m| matches!(m, ServerMsg::EnterGranted { .. }), "bob granted");
    assert_eq!(g, ServerMsg::EnterGranted { vehicle: vid, seat: Seat::Passenger(0), jacking: None });

    // Driver state flows to the passenger.
    a.send(ClientMsg::Driving(VehicleState { id: vid, pos: car.pos + Vec3::new(0.0, 5.0, 0.0), health: 1000.0, ..Default::default() }), false);
    b.wait(|m| matches!(m, ServerMsg::Vehicles(v) if v.iter().any(|s| s.id == vid && s.pos.y > car.pos.y + 4.0)), "vehicle state");

    // Mission: everyone in the same car at Grove completes step 1 of "grove_rollout".
    a.send(ClientMsg::StartMission { id: "grove_rollout".into() }, true);
    a.wait(|m| matches!(m, ServerMsg::Mission(Some(v)) if v.id == "grove_rollout" && v.step >= 2), "mission advanced to step 2");

    // Bob holds F => hijacks Alice.
    b.send(ClientMsg::EnterRequest { vehicle: VehicleRef::Net(vid), hijack: true, max_passengers: 3 }, true);
    let g = b.wait(|m| matches!(m, ServerMsg::EnterGranted { .. }), "hijack granted");
    assert_eq!(g, ServerMsg::EnterGranted { vehicle: vid, seat: Seat::Driver, jacking: Some(Occupant::Player(a.id)) });
    b.send(ClientMsg::Hijacked { vehicle: vid }, true);
    a.wait(|m| matches!(m, ServerMsg::Ejected { vehicle, by } if *vehicle == vid && *by == b.id), "alice ejected");

    // Car full: a 2-seater with a driver and its one passenger seat taken.
    let small = LocalVehicle { model: 411, colors: [0, 0], pos: grove + Vec3::new(-10.0, 0.0, 0.0), heading: 0.0 };
    a.send(ClientMsg::EnterRequest { vehicle: VehicleRef::Local(small), hijack: false, max_passengers: 0 }, true);
    let ServerMsg::EnterGranted { vehicle: small_id, .. } = a.wait(|m| matches!(m, ServerMsg::EnterGranted { .. }), "alice in 2-seater") else { unreachable!() };
    b.send(ClientMsg::EnterRequest { vehicle: VehicleRef::Net(small_id), hijack: false, max_passengers: 0 }, true);
    b.wait(|m| matches!(m, ServerMsg::EnterDenied { .. }), "denied when no free seat");

    // Traffic streams around players when the road graph is available.
    if has_roads {
        a.wait(|m| matches!(m, ServerMsg::Traffic(c) if !c.is_empty()), "traffic");
    }

    b.send(ClientMsg::Bye, true);
    a.wait(|m| matches!(m, ServerMsg::PlayerLeft { id } if *id == b.id), "bob left");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn mission_spawns_shared_vehicle() {
    let port = 47_779;
    let dir = std::env::temp_dir().join(format!("sa-coop-test-mv-{}", std::process::id()));
    let cfg = ServerConfig { name: "MV".into(), port, master: true, missions: true, data_dir: dir.clone(), game_dir: None, ..Default::default() };
    let _server = start(cfg).expect("server start");
    let mut a = TestClient::connect(port, "Alice");
    let mut b = TestClient::connect(port, "Bob");
    let start_pos = Vec3::new(2510.0, -1672.0, 13.5);
    a.on_foot(start_pos);
    b.on_foot(start_pos);
    std::thread::sleep(Duration::from_millis(100));
    a.send(ClientMsg::StartMission { id: "grove_delivery".into() }, true);

    // Both players get the same server-spawned Greenwood.
    let ServerMsg::VehicleSpawned(car) = a.wait(|m| matches!(m, ServerMsg::VehicleSpawned(i) if i.model == 492), "mission car (alice)") else { unreachable!() };
    b.wait(|m| matches!(m, ServerMsg::VehicleSpawned(i) if i.id == car.id), "mission car (bob)");
    a.wait(|m| matches!(m, ServerMsg::Mission(Some(v)) if v.id == "grove_delivery" && v.target.is_some()), "objective points at car");

    // Both get in => step 2.
    a.send(ClientMsg::EnterRequest { vehicle: VehicleRef::Net(car.id), hijack: false, max_passengers: 3 }, true);
    a.wait(|m| matches!(m, ServerMsg::EnterGranted { seat: Seat::Driver, .. }), "alice drives");
    b.send(ClientMsg::EnterRequest { vehicle: VehicleRef::Net(car.id), hijack: false, max_passengers: 3 }, true);
    b.wait(|m| matches!(m, ServerMsg::EnterGranted { seat: Seat::Passenger(0), .. }), "bob rides");
    a.wait(|m| matches!(m, ServerMsg::Mission(Some(v)) if v.step == 2), "deliver step");

    // Drive to Unity Station => passed.
    let drop = Vec3::new(1760.0, -1900.0, 13.5);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        a.send(ClientMsg::Driving(VehicleState { id: car.id, pos: drop, health: 800.0, ..Default::default() }), false);
        a.pump();
        if a.log.iter().any(|m| matches!(m, ServerMsg::MissionPassed { .. })) {
            break;
        }
        assert!(Instant::now() < deadline, "mission did not pass");
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn menu_spawned_vehicle_reaches_everyone() {
    let port = 47_781;
    let dir = std::env::temp_dir().join(format!("sa-coop-test-sv-{}", std::process::id()));
    let cfg = ServerConfig { name: "SV".into(), port, master: false, data_dir: dir.clone(), game_dir: None, ..Default::default() };
    let _server = start(cfg).expect("server start");
    let mut a = TestClient::connect(port, "Alice");
    let mut b = TestClient::connect(port, "Bob");
    let at = Vec3::new(2495.0, -1687.0, 13.5);
    a.on_foot(at);
    std::thread::sleep(Duration::from_millis(100));
    a.send(ClientMsg::SpawnVehicle { model: 411, pos: at + Vec3::new(5.0, 0.0, 0.0), heading: 0.0, colors: None, tuning: None }, true);
    let ServerMsg::VehicleSpawned(car) = b.wait(|m| matches!(m, ServerMsg::VehicleSpawned(i) if i.model == 411), "bob sees infernus") else { unreachable!() };
    a.wait(|m| matches!(m, ServerMsg::VehicleSpawned(i) if i.id == car.id), "alice sees infernus");
    // A garage car keeps its paint and parts.
    std::thread::sleep(Duration::from_millis(900));
    let t = Tuning { parts: vec![1010, 1080], engine: 2, ..Default::default() };
    a.send(ClientMsg::SpawnVehicle { model: 560, pos: at + Vec3::new(8.0, 0.0, 0.0), heading: 0.0, colors: Some([3, 1]), tuning: Some(t.clone()) }, true);
    let ServerMsg::VehicleSpawned(sultan) = b.wait(|m| matches!(m, ServerMsg::VehicleSpawned(i) if i.model == 560), "bob sees the garage sultan") else { unreachable!() };
    assert_eq!(sultan.colors, [3, 1]);
    b.wait(|m| matches!(m, ServerMsg::VehicleTuned { id, tuning, .. } if *id == sultan.id && *tuning == t), "bob gets its tuning");
    // Invalid model and far-away spawns are ignored.
    a.send(ClientMsg::SpawnVehicle { model: 9999, pos: at, heading: 0.0, colors: None, tuning: None }, true);
    std::thread::sleep(Duration::from_millis(900));
    a.send(ClientMsg::SpawnVehicle { model: 400, pos: at + Vec3::new(500.0, 0.0, 0.0), heading: 0.0, colors: None, tuning: None }, true);
    std::thread::sleep(Duration::from_millis(300));
    b.pump();
    assert!(!b.log.iter().any(|m| matches!(m, ServerMsg::VehicleSpawned(i) if i.model == 400 || i.model == 9999)));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn seat_survives_walking_to_the_car() {
    let port = 47_783;
    let dir = std::env::temp_dir().join(format!("sa-coop-test-seat-{}", std::process::id()));
    let cfg = ServerConfig { name: "SEAT".into(), port, master: false, data_dir: dir.clone(), game_dir: None, ..Default::default() };
    let _server = start(cfg).expect("server start");
    let mut a = TestClient::connect(port, "Alice");
    let mut b = TestClient::connect(port, "Bob");
    let at = Vec3::new(2495.0, -1687.0, 13.5);
    a.on_foot(at);
    let car = LocalVehicle { model: 400, colors: [1, 1], pos: at + Vec3::new(4.0, 0.0, 0.0), heading: 0.0 };
    a.send(ClientMsg::EnterRequest { vehicle: VehicleRef::Local(car), hijack: false, max_passengers: 3 }, true);
    let ServerMsg::EnterGranted { vehicle: vid, .. } = a.wait(|m| matches!(m, ServerMsg::EnterGranted { .. }), "granted") else { unreachable!() };
    // Walking to the door still sends on-foot updates: the seat must stay ours.
    for i in 0..10 {
        a.on_foot(at + Vec3::new(i as f32 * 0.3, 0.0, 0.0));
        std::thread::sleep(Duration::from_millis(30));
    }
    a.send(ClientMsg::Driving(VehicleState { id: vid, pos: car.pos + Vec3::new(0.0, 8.0, 0.0), health: 1000.0, ..Default::default() }), false);
    b.wait(|m| matches!(m, ServerMsg::Vehicles(v) if v.iter().any(|s| s.id == vid && s.pos.y > car.pos.y + 7.0)), "bob sees alice drive");
    a.pump();
    assert!(!a.log.iter().any(|m| matches!(m, ServerMsg::Occupancy { vehicle, driver: None, .. } if *vehicle == vid)), "seat was freed while entering");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn pedestrians_stream_and_deaths_relay() {
    let port = 47_785;
    let dir = std::env::temp_dir().join(format!("sa-coop-test-peds-{}", std::process::id()));
    let cfg = ServerConfig { name: "PEDS".into(), port, master: false, data_dir: dir.clone(), traffic_per_player: 0, ..Default::default() };
    if cfg.game_dir.is_none() {
        return; // needs the game's path files
    }
    let _server = start(cfg).expect("server start");
    let mut a = TestClient::connect(port, "Alice");
    let mut b = TestClient::connect(port, "Bob");
    let at = Vec3::new(2495.0, -1687.0, 13.5);
    let ServerMsg::Peds(list) = a.wait(|m| { a_on(m) }, "peds near alice") else { unreachable!() };
    fn a_on(m: &ServerMsg) -> bool {
        matches!(m, ServerMsg::Peds(l) if !l.is_empty())
    }
    let _ = at;
    let victim = list[0].id;
    b.wait(|m| matches!(m, ServerMsg::Peds(l) if l.iter().any(|p| p.id == victim)), "bob sees the same ped");
    a.send(ClientMsg::PedKilled { id: victim }, true);
    b.wait(|m| matches!(m, ServerMsg::PedKilled { id } if *id == victim), "death relayed to bob");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn hijack_drive_exit_keeps_server_alive() {
    let port = 47_787;
    let dir = std::env::temp_dir().join(format!("sa-coop-test-hx-{}", std::process::id()));
    let cfg = ServerConfig { name: "HX".into(), port, master: true, data_dir: dir.clone(), ..Default::default() };
    if cfg.game_dir.is_none() {
        return;
    }
    let _server = start(cfg).expect("server start");
    let mut a = TestClient::connect(port, "Alice");
    let mut b = TestClient::connect(port, "Bob");
    let at = Vec3::new(2495.0, -1687.0, 13.5);
    a.on_foot(at);
    b.on_foot(at);
    let ServerMsg::Traffic(cars) = a.wait(|m| matches!(m, ServerMsg::Traffic(c) if !c.is_empty()), "traffic") else { unreachable!() };
    let car = cars[0].clone();
    a.send(ClientMsg::EnterRequest { vehicle: VehicleRef::Net(car.id), hijack: true, max_passengers: 3 }, true);
    a.wait(|m| matches!(m, ServerMsg::EnterGranted { .. }), "hijack granted");
    let mut pos = car.pos;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(6) {
        if start.elapsed() < Duration::from_secs(1) {
            a.on_foot(pos);
        } else if start.elapsed() < Duration::from_secs(4) {
            pos = pos + Vec3::new(1.5, 0.0, 0.0);
            a.send(ClientMsg::Driving(VehicleState { id: car.id, pos, health: 900.0, ..Default::default() }), false);
        } else {
            a.send(ClientMsg::ExitVehicle { vehicle: car.id }, true);
            a.on_foot(pos + Vec3::new(2.0, 0.0, 0.0));
        }
        b.on_foot(at);
        a.pump();
        b.pump();
        std::thread::sleep(Duration::from_millis(50));
    }
    a.log.clear();
    a.send(ClientMsg::Ping { t: 7 }, false);
    a.wait(|m| matches!(m, ServerMsg::Pong { t: 7 }), "server still alive");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn tuning_reaches_others_and_late_joiners() {
    let port = 47_791;
    let dir = std::env::temp_dir().join(format!("sa-coop-test-tune-{}", std::process::id()));
    let cfg = ServerConfig { name: "TUNE".into(), port, master: false, data_dir: dir.clone(), game_dir: None, ..Default::default() };
    let _server = start(cfg).expect("server start");
    let mut a = TestClient::connect(port, "Alice");
    let mut b = TestClient::connect(port, "Bob");
    let at = Vec3::new(2495.0, -1687.0, 13.5);
    a.on_foot(at);
    b.on_foot(at + Vec3::new(10.0, 0.0, 0.0));
    let car = LocalVehicle { model: 560, colors: [1, 1], pos: at + Vec3::new(4.0, 0.0, 0.0), heading: 0.0 };
    a.send(ClientMsg::EnterRequest { vehicle: VehicleRef::Local(car), hijack: false, max_passengers: 3 }, true);
    let ServerMsg::EnterGranted { vehicle: vid, .. } = a.wait(|m| matches!(m, ServerMsg::EnterGranted { .. }), "granted") else { unreachable!() };
    let tuning = Tuning { parts: vec![1010, 6603, 1087], engine: 3, brakes: 2, bulletproof_tyres: true, wheel_colour: Some(6), wheel_size: 30, wheel_out: -4, ..Default::default() };
    // Bob isn't in the car: his tuning is refused.
    b.send(ClientMsg::TuneVehicle { id: vid, colors: [6, 6], tuning: Tuning { engine: 1, ..Default::default() } }, true);
    std::thread::sleep(Duration::from_millis(200));
    a.send(ClientMsg::TuneVehicle { id: vid, colors: [3, 1], tuning: tuning.clone() }, true);
    b.wait(|m| matches!(m, ServerMsg::VehicleTuned { id, colors: [3, 1], tuning: t } if *id == vid && *t == tuning), "bob sees the tuning");
    a.pump();
    assert!(!a.log.iter().any(|m| matches!(m, ServerMsg::VehicleTuned { colors: [6, 6], .. })), "bob's tuning was accepted");
    // Someone joining later gets the tuned car.
    let mut c = TestClient::connect(port, "Carol");
    c.on_foot(at);
    c.wait(|m| matches!(m, ServerMsg::VehicleSpawned(i) if i.id == vid && i.tuning == tuning && i.colors == [3, 1]), "carol sees the tuned car");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn power_blasts_and_flight_flags_relay() {
    let port = 47_793;
    let dir = std::env::temp_dir().join(format!("sa-coop-test-pow-{}", std::process::id()));
    let cfg = ServerConfig { name: "POW".into(), port, master: false, data_dir: dir.clone(), game_dir: None, ..Default::default() };
    let _server = start(cfg).expect("server start");
    let mut a = TestClient::connect(port, "Alice");
    let mut b = TestClient::connect(port, "Bob");
    let at = Vec3::new(2495.0, -1687.0, 13.5);
    a.send(ClientMsg::OnFoot(OnFootState { pos: at, power: POWER_ENABLED | POWER_FLYING, ..Default::default() }), false);
    b.on_foot(at + Vec3::new(20.0, 0.0, 0.0));
    b.wait(|m| matches!(m, ServerMsg::PlayerOnFoot { state, .. } if state.power & POWER_FLYING != 0), "bob sees alice flying");
    let to = at + Vec3::new(30.0, 0.0, 0.0);
    a.send(ClientMsg::PowerBlast { from: at, to, charge: 250 }, true);
    b.wait(|m| matches!(m, ServerMsg::PowerBlast { to: t, charge: 100, .. } if *t == to), "bob gets the blast (charge clamped)");
    // A blast from somewhere the player isn't is dropped.
    a.send(ClientMsg::PowerBlast { from: at + Vec3::new(500.0, 0.0, 0.0), to, charge: 10 }, true);
    std::thread::sleep(Duration::from_millis(300));
    b.pump();
    assert!(!b.log.iter().any(|m| matches!(m, ServerMsg::PowerBlast { charge: 10, .. })));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn owned_peds_and_outfits_relay() {
    let port = 47_795;
    let dir = std::env::temp_dir().join(format!("sa-coop-test-own-{}", std::process::id()));
    let cfg = ServerConfig { name: "OWN".into(), port, master: false, data_dir: dir.clone(), game_dir: None, ..Default::default() };
    let _server = start(cfg).expect("server start");
    let mut a = TestClient::connect(port, "Alice");
    let mut b = TestClient::connect(port, "Bob");
    let at = Vec3::new(2495.0, -1687.0, 13.5);
    a.on_foot(at);
    b.on_foot(at + Vec3::new(10.0, 0.0, 0.0));
    std::thread::sleep(Duration::from_millis(150));
    let desc: Vec<u32> = (0..30).collect();
    a.send(ClientMsg::SetAppearance(Appearance { skin: 0, clothes: vec![], custom: None, cj_desc: Some(desc.clone()) }), true);
    b.wait(|m| matches!(m, ServerMsg::PlayerAppearance { appearance, .. } if appearance.cj_desc.as_ref() == Some(&desc)), "bob gets alice's outfit");
    let guard = OwnedPed { id: 1, model: 105, pos: at + Vec3::new(2.0, 0.0, 0.0), weapon: 30, firing: true, ..Default::default() };
    for _ in 0..5 {
        a.send(ClientMsg::OwnedPeds(vec![guard]), false);
        std::thread::sleep(Duration::from_millis(50));
    }
    b.wait(|m| matches!(m, ServerMsg::OwnedPeds { peds, .. } if peds.len() == 1 && peds[0].model == 105 && peds[0].firing), "bob sees alice's bodyguard");
    let _ = std::fs::remove_dir_all(dir);
}


#[test]
fn empty_cars_get_one_owner_whose_updates_everyone_follows() {
    let port = 47_797;
    let dir = std::env::temp_dir().join(format!("sa-coop-test-own2-{}", std::process::id()));
    let cfg = ServerConfig { name: "OWNER".into(), port, master: false, data_dir: dir.clone(), game_dir: None, ..Default::default() };
    let _server = start(cfg).expect("server start");
    let mut a = TestClient::connect(port, "Alice");
    let mut b = TestClient::connect(port, "Bob");
    let (a_id, b_id) = (a.id, b.id);
    let at = Vec3::new(2495.0, -1687.0, 13.5);
    a.on_foot(at);
    b.on_foot(at + Vec3::new(60.0, 0.0, 0.0));
    std::thread::sleep(Duration::from_millis(150));
    a.send(ClientMsg::SpawnVehicle { model: 411, pos: at + Vec3::new(3.0, 0.0, 0.0), heading: 0.0, colors: None, tuning: None }, true);
    let ServerMsg::VehicleSpawned(car) = b.wait(|m| matches!(m, ServerMsg::VehicleSpawned(i) if i.model == 411), "bob sees the car") else { unreachable!() };
    // Alice is nearest: she simulates it.
    b.wait(|m| matches!(m, ServerMsg::VehicleOwner { id, owner: Some(o) } if *id == car.id && *o == a_id), "alice owns the empty car");
    // Her updates for it reach Bob; Bob's (not the owner) are ignored.
    let mut st = car.state;
    st.pos = at + Vec3::new(5.0, 0.0, 0.0);
    st.t = 1234;
    for _ in 0..3 {
        a.send(ClientMsg::VehicleSync(st), false);
        a.on_foot(at);
        std::thread::sleep(Duration::from_millis(30));
    }
    b.wait(|m| matches!(m, ServerMsg::Vehicles(v) if v.iter().any(|s| s.id == car.id && s.t == 1234)), "bob follows alice's car state");
    let mut fake = st;
    fake.t = 999;
    b.send(ClientMsg::VehicleSync(fake), false);
    std::thread::sleep(Duration::from_millis(200));
    a.on_foot(at);
    // Bob walks right up to it (Alice stays 3 m away; Bob ends up much closer than her -> switch).
    a.on_foot(at + Vec3::new(-40.0, 0.0, 0.0));
    b.on_foot(at + Vec3::new(4.0, 0.0, 0.0));
    a.wait(|m| matches!(m, ServerMsg::VehicleOwner { id, owner: Some(o) } if *id == car.id && *o == b_id), "ownership moves to bob");
    assert!(!a.log.iter().any(|m| matches!(m, ServerMsg::Vehicles(v) if v.iter().any(|s| s.t == 999))), "non-owner update relayed");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn drive_by_shooting_relays() {
    let port = 47_798;
    let dir = std::env::temp_dir().join(format!("sa-coop-test-db-{}", std::process::id()));
    let cfg = ServerConfig { name: "DB".into(), port, master: false, data_dir: dir.clone(), game_dir: None, ..Default::default() };
    let _server = start(cfg).expect("server start");
    let mut a = TestClient::connect(port, "Alice");
    let mut b = TestClient::connect(port, "Bob");
    let a_id = a.id;
    let at = Vec3::new(2495.0, -1687.0, 13.5);
    a.on_foot(at);
    b.on_foot(at + Vec3::new(10.0, 0.0, 0.0));
    std::thread::sleep(Duration::from_millis(150));
    // on foot: refused
    a.send(ClientMsg::CarCombat { weapon: 29, firing: true, aim: at }, false);
    let car = LocalVehicle { model: 560, colors: [1, 1], pos: at + Vec3::new(3.0, 0.0, 0.0), heading: 0.0 };
    a.send(ClientMsg::EnterRequest { vehicle: VehicleRef::Local(car), hijack: false, max_passengers: 3 }, true);
    a.wait(|m| matches!(m, ServerMsg::EnterGranted { .. }), "granted");
    for _ in 0..3 {
        a.send(ClientMsg::CarCombat { weapon: 29, firing: true, aim: at + Vec3::new(10.0, 0.0, 1.0) }, false);
        std::thread::sleep(Duration::from_millis(40));
    }
    b.wait(|m| matches!(m, ServerMsg::PlayerCarCombat { id, weapon: 29, firing: true, .. } if *id == a_id), "bob sees alice's drive-by");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn hits_world_and_roster_reach_the_right_players() {
    let port = 47_799;
    let dir = std::env::temp_dir().join(format!("sa-coop-test-hit-{}", std::process::id()));
    let cfg = ServerConfig { name: "HIT".into(), port, master: false, data_dir: dir.clone(), game_dir: None, ..Default::default() };
    let _server = start(cfg).expect("server start");
    let mut a = TestClient::connect(port, "Alice");
    let mut b = TestClient::connect(port, "Bob");
    let (a_id, b_id) = (a.id, b.id);
    let at = Vec3::new(2495.0, -1687.0, 13.5);
    a.on_foot(at);
    b.on_foot(at + Vec3::new(10.0, 0.0, 0.0));
    std::thread::sleep(Duration::from_millis(150));
    // the shooter decides: Bob gets Alice's hit
    a.send(ClientMsg::Hit { target: b_id, damage: 25.0, weapon: 31 }, true);
    b.wait(|m| matches!(m, ServerMsg::PlayerHit { from, weapon: 31, .. } if *from == a_id), "bob is hit by alice");
    // a rocket shows up for Bob
    a.send(ClientMsg::Projectile { weapon: 35, pos: at, dir: Vec3::new(1.0, 0.0, 0.0) }, true);
    b.wait(|m| matches!(m, ServerMsg::PlayerProjectile { id, weapon: 35, .. } if *id == a_id), "bob sees alice's rocket");
    // the lowest id's world is everyone's; a higher id's report is ignored
    let (lo, hi) = if a_id < b_id { (&mut a, &mut b) } else { (&mut b, &mut a) };
    lo.send(ClientMsg::WorldReport { hour: 21, minute: 30, weather: 8 }, false);
    hi.wait(|m| matches!(m, ServerMsg::World { hour: Some(21), minute: 30, weather: Some(8) }), "world follows the leader");
    hi.wait(|m| matches!(m, ServerMsg::Roster { seats, .. } if seats.len() == 2), "roster");
    let _ = std::fs::remove_dir_all(dir);
}
