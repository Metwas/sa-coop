//! Linked story missions: who hosts, what reaches whom, and the mission's cars.

use protocol::story::{StoryEvent, StoryState};
use protocol::*;
use server::{start, ServerConfig, ServerHandle};
use std::net::UdpSocket;
use std::time::{Duration, Instant};

struct Client {
    sock: UdpSocket,
    chan: Channel,
    id: PlayerId,
    log: Vec<ServerMsg>,
}

impl Client {
    fn connect(port: u16, name: &str) -> Client {
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        sock.connect(("127.0.0.1", port)).unwrap();
        sock.set_read_timeout(Some(Duration::from_millis(10))).unwrap();
        let mut c = Client { sock, chan: Channel::new(), id: 0, log: vec![] };
        c.send(ClientMsg::Hello { version: PROTOCOL_VERSION, name: name.into(), appearance: Appearance::default() });
        if let ServerMsg::Welcome { your_id, .. } = c.wait("welcome", |m| matches!(m, ServerMsg::Welcome { .. })) {
            c.id = your_id;
        }
        c
    }
    fn send(&mut self, m: ClientMsg) {
        let b = self.chan.send(&m, true);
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
    fn wait(&mut self, what: &str, pred: impl Fn(&ServerMsg) -> bool) -> ServerMsg {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(i) = self.log.iter().position(&pred) {
                return self.log.remove(i);
            }
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            self.pump();
        }
    }
    /// Give anything still on its way time to arrive, then see that it didn't.
    fn never(&mut self, what: &str, pred: impl Fn(&ServerMsg) -> bool) {
        let until = Instant::now() + Duration::from_millis(400);
        while Instant::now() < until {
            self.pump();
        }
        assert!(!self.log.iter().any(pred), "{what}");
    }
    fn host_is(&mut self, id: PlayerId) {
        self.wait("story host", |m| *m == ServerMsg::StoryHost { id: Some(id) });
    }
    fn stand(&mut self, pos: Vec3) {
        self.send(ClientMsg::OnFoot(OnFootState { pos, health: 100.0, ..Default::default() }));
    }
}

fn serve(port: u16) -> ServerHandle {
    let dir = std::env::temp_dir().join(format!("sa-coop-story-{port}"));
    std::fs::create_dir_all(&dir).unwrap();
    start(ServerConfig { name: "S".into(), port, data_dir: dir, game_dir: None, share_mods: false, ..Default::default() }).unwrap()
}

fn on_mission(rev: u32, name: Option<&str>) -> ClientMsg {
    ClientMsg::StoryState(StoryState { rev, run: 5, events: 1, mission: name.map(Into::into), ..Default::default() })
}

const GROVE: Vec3 = Vec3 { x: 2495.0, y: -1687.0, z: 13.5 };

#[test]
fn only_the_hosts_story_reaches_the_others() {
    let _s = serve(17931);
    let mut a = Client::connect(17931, "alice");
    a.host_is(a.id);
    let mut b = Client::connect(17931, "bob");
    b.host_is(a.id);

    a.send(on_mission(1, Some("ryder1")));
    b.wait("state", |m| matches!(m, ServerMsg::StoryState(s) if s.mission.as_deref() == Some("ryder1")));
    let started = StoryEvent::MissionStarted { name: "ryder1".into() };
    a.send(ClientMsg::StoryEvent { run: 5, n: 1, event: started.clone() });
    b.wait("event", |m| *m == ServerMsg::StoryEvent { run: 5, n: 1, event: started.clone() });

    b.send(on_mission(1, Some("mine")));
    b.send(ClientMsg::StoryEvent { run: 9, n: 1, event: StoryEvent::CutsceneEnd });
    a.never("a partner's story isn't passed on", |m| matches!(m, ServerMsg::StoryState(_) | ServerMsg::StoryEvent { .. }));
}

#[test]
fn the_story_goes_back_to_who_had_it() {
    let _s = serve(17932);
    let mut a = Client::connect(17932, "alice");
    let mut b = Client::connect(17932, "bob");
    b.host_is(a.id);
    a.send(ClientMsg::Bye);
    b.host_is(b.id);
    // not while bob's in the middle of one
    b.send(on_mission(1, Some("sweet1")));
    std::thread::sleep(Duration::from_millis(100));
    let mut a = Client::connect(17932, "alice");
    a.host_is(b.id);
    b.send(on_mission(2, None));
    std::thread::sleep(Duration::from_millis(100));
    let mut c = Client::connect(17932, "carol");
    c.host_is(a.id);
    b.host_is(a.id);
}

#[test]
fn mission_cars_stay_the_hosts() {
    let _s = serve(17933);
    let mut a = Client::connect(17933, "alice");
    let mut b = Client::connect(17933, "bob");
    a.stand(GROVE + Vec3::new(40.0, 0.0, 0.0));
    b.stand(GROVE);
    let car = LocalVehicle { model: 492, colors: [1, 2], pos: GROVE, heading: 0.0 };
    // a driver and one in the back
    a.send(ClientMsg::ShareVehicle { tag: 77, vehicle: VehicleRef::Local(car), npcs: 0b101 });
    let ServerMsg::VehicleShared { info, .. } = a.wait("shared", |m| matches!(m, ServerMsg::VehicleShared { tag: 77, .. })) else { unreachable!() };
    let id = info.id;
    b.wait("spawned", |m| matches!(m, ServerMsg::VehicleSpawned(i) if i.id == id));
    b.wait("seats", |m| matches!(m, ServerMsg::Occupancy { vehicle, driver: Some(Occupant::Npc), passengers } if *vehicle == id && passengers[1] == Some(Occupant::Npc)));
    a.never("the host's own car isn't spawned again", |m| matches!(m, ServerMsg::VehicleSpawned(i) if i.id == id));

    // bob's right next to it, and it's still alice's
    b.wait("owner", |m| matches!(m, ServerMsg::VehicleOwner { id: v, owner } if *v == id && *owner == Some(a.id)));
    let bob = b.id;
    b.never("not bob's", |m| matches!(m, ServerMsg::VehicleOwner { id: v, owner } if *v == id && *owner == Some(bob)));

    // bob gets a free seat, and the car keeps moving with him in it
    b.send(ClientMsg::EnterRequest { vehicle: VehicleRef::Net(id), hijack: false, max_passengers: 3 });
    b.wait("seat", |m| matches!(m, ServerMsg::EnterGranted { seat: Seat::Passenger(0), jacking: None, .. }));
    b.log.clear();
    a.send(ClientMsg::VehicleSync(VehicleState { id, pos: GROVE + Vec3::new(9.0, 0.0, 0.0), health: 900.0, ..Default::default() }));
    b.wait("moving", |m| matches!(m, ServerMsg::Vehicles(l) if l.iter().any(|s| s.id == id && s.health == 900.0)));

    // sharing it again changes seats, not cars; bob keeps his
    a.send(ClientMsg::ShareVehicle { tag: 77, vehicle: VehicleRef::Local(car), npcs: 0 });
    b.wait("driver out", |m| matches!(m, ServerMsg::Occupancy { vehicle, driver: None, passengers } if *vehicle == id && passengers[0] == Some(Occupant::Player(bob))));
    b.never("one car", |m| matches!(m, ServerMsg::VehicleSpawned(i) if i.id != id));

    b.send(ClientMsg::UnshareVehicle { id, gone: true });
    a.never("only the host ends it", |m| matches!(m, ServerMsg::VehicleRemoved { .. }));
    a.send(ClientMsg::UnshareVehicle { id, gone: true });
    b.wait("gone", |m| *m == ServerMsg::VehicleRemoved { id });
}

#[test]
fn mission_people_and_hits_on_them() {
    let _s = serve(17934);
    let mut a = Client::connect(17934, "alice");
    let mut b = Client::connect(17934, "bob");
    a.stand(GROVE);
    b.stand(GROVE);
    std::thread::sleep(Duration::from_millis(100));
    let ped = OwnedPed { id: 3, model: 102, pos: GROVE, story: true, seat: Some((4, Seat::Driver)), ..Default::default() };
    a.send(ClientMsg::StoryPeds { alive: vec![3, 4], peds: vec![ped] });
    b.wait("people", |m| *m == ServerMsg::StoryPeds { owner: a.id, alive: vec![3, 4], peds: vec![ped] });
    b.send(ClientMsg::OwnedPedHit { owner: a.id, id: 3, damage: 40.0 });
    a.wait("hit", |m| *m == ServerMsg::OwnedPedHit { id: 3, damage: 40.0 });
    b.send(ClientMsg::StoryPeds { alive: vec![1], peds: vec![ped] });
    b.send(ClientMsg::OwnedPedHit { owner: a.id, id: 3, damage: f32::NAN });
    a.never("partners share none", |m| matches!(m, ServerMsg::StoryPeds { .. } | ServerMsg::OwnedPedHit { .. }));
}

#[test]
fn shares_the_mod_shop_and_takes_back_spawned_cars() {
    let s = serve(17935);
    let (mut a, mut b) = (Client::connect(17935, "A"), Client::connect(17935, "B"));
    a.stand(GROVE);
    b.stand(GROVE);
    let view = |vehicle| ShopView { vehicle, area: 1, cam: GROVE, look: GROVE, door: GROVE, mission: false };
    a.send(ClientMsg::SpawnVehicle { model: 411, pos: GROVE, heading: 0.0, colors: None, tuning: None });
    let ServerMsg::Spawned { id } = a.wait("spawned", |m| matches!(m, ServerMsg::Spawned { .. })) else { unreachable!() };
    // only from whoever drives it
    a.send(ClientMsg::ModShop(Some(view(id))));
    b.never("not their car", |m| matches!(m, ServerMsg::ModShop { .. }));
    a.send(ClientMsg::EnterRequest { vehicle: VehicleRef::Net(id), hijack: false, max_passengers: 1 });
    a.wait("seat", |m| matches!(m, ServerMsg::EnterGranted { .. }));
    a.send(ClientMsg::ModShop(Some(view(id))));
    let (from, v) = (a.id, view(id));
    b.wait("the shop", |m| *m == ServerMsg::ModShop { id: from, view: Some(v) });
    // the shop is far off: whoever's riding along still hears where the car is
    b.send(ClientMsg::EnterRequest { vehicle: VehicleRef::Net(id), hijack: false, max_passengers: 1 });
    b.wait("their seat", |m| matches!(m, ServerMsg::EnterGranted { seat: Seat::Passenger(0), .. }));
    b.send(ClientMsg::Passenger { vehicle: id, seat: Seat::Passenger(0), pos: GROVE });
    let there = Vec3::new(617.5, -2.0, 1000.0);
    a.send(ClientMsg::Driving(VehicleState { id, pos: there, ..Default::default() }));
    b.wait("the car in the shop", |m| matches!(m, ServerMsg::Vehicles(v) if v.iter().any(|s| s.id == id && s.pos == there)));
    b.send(ClientMsg::ExitVehicle { vehicle: id });
    a.send(ClientMsg::ModShop(None));
    b.wait("out again", |m| *m == ServerMsg::ModShop { id: from, view: None });
    a.send(ClientMsg::Garages(vec![(3, true), (99, true)]));
    b.wait("doors", |m| *m == ServerMsg::Garages { id: from, doors: vec![(3, true)] });
    // not while it's used, nor by someone else
    a.send(ClientMsg::DiscardVehicle { id });
    a.never("still in it", |m| matches!(m, ServerMsg::VehicleRemoved { .. }));
    a.send(ClientMsg::ExitVehicle { vehicle: id });
    b.send(ClientMsg::DiscardVehicle { id });
    a.never("not B's car", |m| matches!(m, ServerMsg::VehicleRemoved { .. }));
    a.send(ClientMsg::DiscardVehicle { id });
    b.wait("gone", |m| *m == ServerMsg::VehicleRemoved { id });
    drop(s);
}

#[test]
fn hijacks_count_once_they_happen_and_seats_change() {
    let _s = serve(17936);
    let (mut a, mut b) = (Client::connect(17936, "A"), Client::connect(17936, "B"));
    a.stand(GROVE);
    b.stand(GROVE);
    let (ann, bob) = (Occupant::Player(a.id), Occupant::Player(b.id));
    // a mission's car, with its driver and nobody else
    let car = LocalVehicle { model: 492, colors: [1, 2], pos: GROVE, heading: 0.0 };
    a.send(ClientMsg::ShareVehicle { tag: 5, vehicle: VehicleRef::Local(car), npcs: 1 });
    let ServerMsg::VehicleShared { info, .. } = a.wait("shared", |m| matches!(m, ServerMsg::VehicleShared { .. })) else { unreachable!() };
    let id = info.id;
    let vehicle = VehicleRef::Net(id);
    a.wait("the driver", |m| matches!(m, ServerMsg::Occupancy { driver: Some(Occupant::Npc), .. }));

    // B sets off to hijack it and thinks better of it: nobody hears a thing
    b.send(ClientMsg::EnterRequest { vehicle, hijack: true, max_passengers: 3 });
    b.wait("go ahead", |m| *m == ServerMsg::EnterGranted { vehicle: id, seat: Seat::Driver, jacking: Some(Occupant::Npc) });
    b.stand(GROVE);
    b.send(ClientMsg::ExitVehicle { vehicle: id });
    b.send(ClientMsg::Hijacked { vehicle: id }); // too late
    a.never("cancelled", |m| matches!(m, ServerMsg::Occupancy { .. } | ServerMsg::VehicleSpawned(_)));

    // this time it happens
    b.send(ClientMsg::EnterRequest { vehicle, hijack: true, max_passengers: 3 });
    b.send(ClientMsg::Hijacked { vehicle: id });
    a.wait("hijacked", |m| matches!(m, ServerMsg::Occupancy { driver, .. } if *driver == Some(bob)));

    // A rides along, B moves over, and A takes the wheel from the inside
    a.send(ClientMsg::EnterRequest { vehicle, hijack: false, max_passengers: 3 });
    a.wait("a seat", |m| matches!(m, ServerMsg::EnterGranted { seat: Seat::Passenger(0), .. }));
    a.send(ClientMsg::Passenger { vehicle: id, seat: Seat::Passenger(0), pos: GROVE });
    a.log.clear();
    b.send(ClientMsg::Driving(VehicleState { id, pos: GROVE, ..Default::default() }));
    b.log.clear();
    b.send(ClientMsg::NextSeat { vehicle: id });
    b.wait("the back", |m| matches!(m, ServerMsg::EnterGranted { seat: Seat::Passenger(1), jacking: None, .. }));
    a.wait("nobody drives", |m| matches!(m, ServerMsg::Occupancy { driver: None, passengers, .. } if passengers[..] == [Some(ann), Some(bob), None]));
    b.send(ClientMsg::Passenger { vehicle: id, seat: Seat::Passenger(1), pos: GROVE });
    b.send(ClientMsg::NextSeat { vehicle: id });
    b.wait("the other side", |m| matches!(m, ServerMsg::EnterGranted { seat: Seat::Passenger(2), .. }));
    b.send(ClientMsg::NextSeat { vehicle: id });
    b.wait("round to the wheel", |m| matches!(m, ServerMsg::EnterGranted { seat: Seat::Driver, .. }));
    b.send(ClientMsg::Driving(VehicleState { id, pos: GROVE, ..Default::default() }));
    a.send(ClientMsg::EnterRequest { vehicle, hijack: true, max_passengers: 3 });
    a.wait("the wheel", |m| *m == ServerMsg::EnterGranted { vehicle: id, seat: Seat::Driver, jacking: Some(bob) });
    b.wait("pushed out", |m| *m == ServerMsg::Ejected { vehicle: id, by: a.id });
    b.wait("only A in it", |m| matches!(m, ServerMsg::Occupancy { driver, passengers, .. } if *driver == Some(ann) && passengers.iter().all(|p| p.is_none())));
}
