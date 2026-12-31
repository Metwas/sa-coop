//! Linked story missions: one game (the story host's) runs the mission, the
//! others wait for it, start with it and see and do what it asks.

use super::*;
use crate::story::{self, Role};
use protocol::story::{InOrder, StoryArea, StoryEvent, StoryState};

const VK_Y: i32 = 0x59;
/// Mission people sent at a time, nearest first (the ped pool has 140).
const MAX_STORY_PEDS: usize = 24;

/// Our copy of the host's cutscene.
enum Scene {
    None,
    Loading { start: Option<u8>, since: Instant },
    Running { since: Instant, ended: Option<Instant> },
}

pub(super) struct Linked {
    host: Option<PlayerId>,
    // ---- host
    run: u32,
    events: u32,
    rev: u32,
    mission: Option<String>,
    /// blips there before the mission began
    before: Vec<Handle>,
    passed_before: String,
    money_before: i32,
    was_scene: bool,
    y_down: bool,
    prompt: Instant,
    last_place: Option<(Vec3, u8)>,
    /// the mission moved us: where from
    moved_from: Option<Vec3>,
    state_sent: Instant,
    last_state: StoryState,
    peds_sent: Instant,
    had_peds: bool,
    peds: HashMap<Handle, u16>,
    cars_sent: Instant,
    /// car -> (people in it, when we said so)
    cars: HashMap<Handle, (u16, Instant)>,
    // ---- partner
    order: InOrder,
    state: Option<(StoryState, Instant)>,
    blips: HashMap<u8, Handle>,
    scene: Scene,
    /// where we were before the cutscene
    back_to: Option<(Vec3, f32, u8)>,
    follow: Option<(Vec3, f32, u8, Instant)>,
    ped_hits: HashMap<u16, f32>,
}

impl Linked {
    pub(super) fn new() -> Linked {
        let past = Instant::now() - Duration::from_secs(60);
        Linked {
            host: None,
            run: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u32).unwrap_or(1),
            events: 0,
            rev: 0,
            mission: None,
            before: vec![],
            passed_before: String::new(),
            money_before: 0,
            was_scene: false,
            y_down: false,
            prompt: past,
            last_place: None,
            moved_from: None,
            state_sent: past,
            last_state: StoryState::default(),
            peds_sent: past,
            had_peds: false,
            peds: HashMap::new(),
            cars_sent: past,
            cars: HashMap::new(),
            order: InOrder::default(),
            state: None,
            blips: HashMap::new(),
            scene: Scene::None,
            back_to: None,
            follow: None,
            ped_hits: HashMap::new(),
        }
    }
}

impl Sync {
    // ------------------------------------------------------------ messages

    /// A new connection: what was sent meanwhile never comes.
    pub(super) fn relink_story(&mut self) {
        self.linked.host = None;
        self.linked.order.reset();
        self.linked.state = None;
        self.linked.cars.clear();
    }

    pub(super) fn on_story_host(&mut self, id: Option<PlayerId>) {
        if self.linked.host == id {
            return;
        }
        self.linked.host = id;
        self.linked.order.reset();
        self.linked.state = None;
        // the server forgot whose mission cars they were
        self.linked.cars.clear();
        if id.is_some() && id == self.my_id {
            self.linked.last_state = StoryState::default();
            crate::log!("story: our game runs it");
        } else if let Some(p) = id.and_then(|i| self.players.get(&i)) {
            crate::log!("story: {}'s game runs it", p.name);
        }
    }

    pub(super) fn on_story_state(&mut self, s: StoryState) {
        if self.linked.state.as_ref().is_some_and(|(o, _)| o.run == s.run && o.rev >= s.rev) {
            return; // overtaken on the way
        }
        self.linked.order.begin(s.run, s.events);
        self.linked.state = Some((s, Instant::now()));
    }

    pub(super) fn on_story_event(&mut self, run: u32, n: u32, e: StoryEvent) {
        self.linked.order.push(run, n, e);
    }

    pub(super) fn on_story_peds(&mut self, owner: PlayerId, alive: Vec<u16>, peds: Vec<OwnedPed>) {
        let now = Instant::now();
        for p in peds.iter().filter(|p| p.story) {
            let e = self.owned.entry((owner, p.id)).or_insert_with(|| OwnedLocal::new(*p));
            e.state = *p;
            e.time = now;
        }
        for ((o, id), e) in self.owned.iter_mut() {
            if *o == owner && e.state.story && !alive.contains(id) {
                e.time = now - Duration::from_secs(60);
            }
        }
    }

    /// Someone hurt one of our peds (their copies only count the damage).
    pub(super) fn on_ped_hit(&mut self, id: u16, damage: f32) {
        let Some(h) = self.linked.peds.iter().find(|(_, i)| **i == id).map(|(h, _)| *h) else { return };
        let Some((_, ptr)) = ped_valid(Some(h)) else { return };
        unsafe {
            let (hp, ar): (f32, f32) = (crate::mem::read(ptr + game::PED_HEALTH), crate::mem::read(ptr + game::PED_ARMOR));
            if hp <= 0.0 {
                return;
            }
            let soak = damage.min(ar);
            crate::mem::write::<f32>(ptr + game::PED_ARMOR, ar - soak);
            let left = hp - (damage - soak);
            if left < 1.0 {
                Cmd::new(op::SET_CHAR_HEALTH).i(h).i(0).run();
            } else {
                crate::mem::write::<f32>(ptr + game::PED_HEALTH, left);
            }
        }
    }

    pub(super) fn on_vehicle_shared(&mut self, tag: Handle, info: VehicleInfo) {
        let Some((h, ptr)) = veh_valid(Some(tag)) else {
            self.net.send(ClientMsg::UnshareVehicle { id: info.id, gone: true }, true);
            return;
        };
        self.adopt_local_car(info.id, LocalCar { handle: h, model: info.model, pos: unsafe { game::position(ptr) } });
        let me = self.my_id;
        if let Some(v) = self.vehicles.get_mut(&info.id) {
            v.colors = info.colors;
            v.driver = info.driver;
            v.passengers = info.passengers;
            v.tuning = info.tuning;
            // ours from the start, or it'd be put back where it was when we sent it
            v.owner = me;
            v.target_time = Instant::now() - Duration::from_secs(1);
        }
    }

    // --------------------------------------------------------------- frame

    pub(super) fn update_linked(&mut self, me: usize, pchar: Handle) {
        let online = self.net.connected.load(Ordering::Relaxed);
        let role = match self.linked.host {
            Some(h) if online && Some(h) == self.my_id && !self.players.is_empty() => Role::Host,
            Some(h) if online && self.players.contains_key(&h) => Role::Partner,
            _ => Role::Solo,
        };
        if story::role() == Role::Partner && role != Role::Partner {
            self.stop_showing(pchar);
        }
        story::set_role(role);
        // interiors: a copy only shows (and stands on the floor) in the one we're in
        let area = story::current_area();
        let my_pos = unsafe { game::position(me) };
        let near = |p: &usize| unsafe { game::position(*p) }.distance(my_pos) < 80.0;
        for p in self.players.values().filter_map(|r| r.ped).chain(self.owned.values().filter_map(|o| o.handle)).filter_map(game::ped_ptr).filter(near) {
            story::set_entity_area(p, area);
        }
        // the role as it is: without the hooks it stays Solo
        match story::role() {
            Role::Partner => self.follow_story(me, pchar),
            _ => self.lead_story(me),
        }
    }

    fn tell(&mut self, event: StoryEvent) {
        if story::role() != Role::Host {
            return;
        }
        self.linked.events += 1;
        let m = ClientMsg::StoryEvent { run: self.linked.run, n: self.linked.events, event };
        self.net.send(m, true);
    }

    // ---------------------------------------------------------------- host

    /// Also runs when we're alone, so someone who joins mid-mission is told right.
    fn lead_story(&mut self, me: usize) {
        let hosting = story::role() == Role::Host;
        let pos = unsafe { game::position(me) };
        let area = story::current_area();
        if hosting {
            let partners = self
                .players
                .values()
                .map(|rp| {
                    let copy = ped_valid(rp.ped).map(|(_, p)| unsafe { game::position(p) });
                    (rp.name.clone(), copy.or(rp.far_pos))
                })
                .collect();
            story::set_partners(partners);
        }

        let mission = story::story_mission();
        if mission.is_some() && self.linked.mission.is_none() {
            self.linked.before = story::all_blips();
            self.linked.passed_before = story::last_passed();
            self.linked.money_before = story::money();
            let name = mission.clone().unwrap_or_default();
            crate::log!("story mission '{name}' started");
            self.tell(StoryEvent::MissionStarted { name });
        }
        for e in story::take_said() {
            self.tell(e);
        }
        let scene = story::cutscene_running();
        if self.linked.was_scene && !scene && mission.is_some() {
            self.tell(StoryEvent::CutsceneEnd);
        }
        self.linked.was_scene = scene;
        if let (None, Some(name)) = (&mission, self.linked.mission.clone()) {
            if scene {
                self.tell(StoryEvent::CutsceneEnd);
            }
            let passed = story::last_passed() != self.linked.passed_before;
            let reward = if passed { (story::money() - self.linked.money_before).max(0) } else { 0 };
            crate::log!("story mission '{name}' over, passed: {passed}, earned {reward}");
            self.tell(StoryEvent::MissionEnded { name, passed, reward });
            self.linked.moved_from = None;
        }
        self.linked.mission = mission.clone();

        // Did the mission put us somewhere else? Tell once we're there and can move.
        if let Some((was, was_area)) = self.linked.last_place {
            let far = was.distance(pos);
            if mission.is_some() && self.linked.moved_from.is_none() && (far > 30.0 || area != was_area && far > 3.0) {
                self.linked.moved_from = Some(was);
            }
        }
        self.linked.last_place = Some((pos, area));
        if mission.is_some() && story::free_to_move() {
            if let Some(from) = self.linked.moved_from.take() {
                if from.distance(pos) > 8.0 {
                    self.tell(StoryEvent::Follow { pos, heading: unsafe { game::heading(me) }, area });
                }
            }
        }

        let waiting = story::waiting();
        if let (true, Some((_, names))) = (hosting, &waiting) {
            if self.linked.prompt.elapsed() > Duration::from_secs(3) {
                self.linked.prompt = Instant::now();
                game::help_quick(&format!("Waiting for {} at the mission marker. ~y~Y~w~: start now and bring them here", names.join(", ")));
            }
        }
        let y = key_down(VK_Y);
        if y && !self.linked.y_down && waiting.is_some() && self.chat.is_none() && !self.menu.open {
            story::start_now();
            self.tell(StoryEvent::Follow { pos, heading: unsafe { game::heading(me) }, area });
        }
        self.linked.y_down = y;

        if hosting {
            self.send_story_state(mission.clone(), waiting.map(|w| w.0));
            self.share_people(me, mission.is_some());
        }
        self.share_cars(me, hosting && mission.is_some());
    }

    fn send_story_state(&mut self, mission: Option<String>, waiting: Option<StoryArea>) {
        let l = &mut self.linked;
        if l.state_sent.elapsed() < Duration::from_millis(250) {
            return;
        }
        // blips of ours that aren't the mission's: the other players', side missions'
        let mut before = l.before.clone();
        before.extend(self.players.values().flat_map(|p| [p.blip, p.far_blip.map(|b| b.0)]).flatten());
        before.extend(self.mission_blip.iter().map(|b| b.0));
        before.extend(self.markers.iter().filter_map(|m| m.1));
        let mut s = StoryState { rev: l.last_state.rev, run: l.run, events: l.events, blips: story::story_blips(mission.is_some(), &before), areas: vec![], mission, waiting };
        if s.mission.is_some() {
            s.areas = story::mission_areas();
        }
        if s == l.last_state && l.state_sent.elapsed() < Duration::from_secs(1) {
            return;
        }
        l.rev += 1;
        s.rev = l.rev;
        l.last_state = s.clone();
        l.state_sent = Instant::now();
        self.net.send(ClientMsg::StoryState(s), false);
    }

    /// Peds here that are copies of someone else's, or ours for another reason.
    fn not_the_missions(&self) -> std::collections::HashSet<Handle> {
        let mut s: std::collections::HashSet<Handle> = self.players.values().filter_map(|p| p.ped).collect();
        s.extend(self.owned.values().filter_map(|o| o.handle));
        s.extend(self.net_peds.values().filter_map(|p| p.handle));
        s.extend(self.vehicles.values().filter_map(|v| v.npc));
        s.extend(self.menu_peds.iter().copied());
        s.extend(self.doomed_npcs.iter().map(|d| d.0));
        s
    }

    fn share_people(&mut self, me: usize, on: bool) {
        if self.linked.peds_sent.elapsed() < Duration::from_millis(110) {
            return;
        }
        self.linked.peds_sent = Instant::now();
        if !on {
            self.linked.peds.clear();
            if std::mem::take(&mut self.linked.had_peds) {
                self.net.send(ClientMsg::StoryPeds { alive: vec![], peds: vec![] }, true);
            }
            return;
        }
        let my_pos = unsafe { game::position(me) };
        let skip = self.not_the_missions();
        let Some(pool) = (unsafe { game::Pool::peds() }) else { return };
        let mut found: Vec<(f32, Handle, usize)> = unsafe { pool.iter() }
            .filter(|&p| p != me && unsafe { crate::mem::read::<u8>(p + game::PED_CREATED_BY) } == 2)
            .filter_map(|p| Some((unsafe { game::position(p) }.distance(my_pos), game::ped_handle(p)?, p)))
            .filter(|(d, h, _)| *d < 200.0 && !skip.contains(h))
            .collect();
        found.sort_by(|a, b| a.0.total_cmp(&b.0));
        found.truncate(MAX_STORY_PEDS);
        self.linked.peds.retain(|h, _| ped_valid(Some(*h)).is_some());
        let mut peds = vec![];
        for (_, h, p) in found {
            let id = match self.linked.peds.get(&h) {
                Some(id) => *id,
                None => {
                    self.next_owned_id = self.next_owned_id.wrapping_add(1).max(1);
                    self.linked.peds.insert(h, self.next_owned_id);
                    self.next_owned_id
                }
            };
            let seat = Cmd::new(op::IS_CHAR_IN_ANY_CAR).i(h).run().cond.then(|| self.seat_of_ped(p)).flatten();
            unsafe {
                let (pos, f) = (game::position(p), game::forward(p));
                peds.push(OwnedPed {
                    id,
                    model: game::model(p),
                    special: game::special_key(game::model(p)),
                    pos,
                    vel: game::velocity(p),
                    heading: game::heading(p),
                    weapon: game::active_weapon_type(p),
                    firing: game::active_weapon(p).0 == 1,
                    aim: pos + Vec3::new(f.x, f.y, 0.0) * 20.0,
                    dead: Cmd::new(op::IS_CHAR_DEAD).i(h).run().cond,
                    story: true,
                    seat,
                });
            }
        }
        if peds.is_empty() && !self.linked.had_peds {
            return;
        }
        self.linked.had_peds = !peds.is_empty();
        let alive: Vec<u16> = peds.iter().map(|p| p.id).collect();
        // a part at a time, so each fits in a packet
        if peds.is_empty() {
            self.net.send(ClientMsg::StoryPeds { alive, peds }, false);
        } else {
            for part in peds.chunks(12) {
                self.net.send(ClientMsg::StoryPeds { alive: alive.clone(), peds: part.to_vec() }, false);
            }
        }
    }

    pub(super) fn seat_of_ped(&self, p: usize) -> Option<(VehicleId, Seat)> {
        unsafe {
            let car: usize = crate::mem::read(p + game::PED_VEHICLE);
            let id = self.vehicle_id_by_handle(game::vehicle_handle(car)?)?;
            if crate::mem::read::<usize>(car + game::VEH_DRIVER) == p {
                return Some((id, Seat::Driver));
            }
            (0..MAX_PASSENGERS).find(|i| crate::mem::read::<usize>(car + game::VEH_PASSENGERS + i * 4) == p).map(|i| (id, Seat::Passenger(i as u8)))
        }
    }

    fn share_cars(&mut self, me: usize, on: bool) {
        // One that's gone goes at once: left in our list, it would be made again.
        let gone: Vec<Handle> = self.linked.cars.keys().copied().filter(|h| !on || veh_valid(Some(*h)).is_none()).collect();
        for h in gone {
            self.linked.cars.remove(&h);
            if let Some(id) = self.vehicle_id_by_handle(h) {
                let gone = veh_valid(Some(h)).is_none();
                self.net.send(ClientMsg::UnshareVehicle { id, gone }, true);
                if gone {
                    self.remove_vehicle(id);
                }
            }
        }
        if !on || self.linked.cars_sent.elapsed() < Duration::from_millis(300) {
            return;
        }
        self.linked.cars_sent = Instant::now();
        let my_pos = unsafe { game::position(me) };
        let copies: Vec<usize> = self.players.values().filter_map(|p| p.ped).filter_map(game::ped_ptr).chain([me]).collect();
        let Some(pool) = (unsafe { game::Pool::vehicles() }) else { return };
        for ptr in unsafe { pool.iter() }.collect::<Vec<_>>() {
            let Some(h) = game::vehicle_handle(ptr) else { continue };
            let known = self.vehicle_id_by_handle(h);
            let ours = self.linked.cars.contains_key(&h);
            unsafe {
                let missions = crate::mem::read::<u8>(ptr + game::VEH_CREATED_BY) == 2;
                let copy = known.and_then(|id| self.vehicles.get(&id)).is_some_and(|v| v.spawned_by_us || v.traffic);
                if !ours && (!missions || copy || game::position(ptr).distance(my_pos) > 220.0) {
                    continue;
                }
                let npc = |at: usize| {
                    let p: usize = crate::mem::read(at);
                    p != 0 && !copies.contains(&p)
                };
                let mut npcs = npc(ptr + game::VEH_DRIVER) as u16;
                for i in 0..MAX_PASSENGERS {
                    npcs |= (npc(ptr + game::VEH_PASSENGERS + i * 4) as u16) << (i + 1);
                }
                // again if it changed, or if the server hasn't answered
                let due = match self.linked.cars.get(&h) {
                    None => true,
                    Some((said, at)) => *said != npcs || known.is_none() && at.elapsed() > Duration::from_secs(3),
                };
                if !due {
                    continue;
                }
                self.linked.cars.insert(h, (npcs, Instant::now()));
                let vehicle = match known {
                    Some(id) => VehicleRef::Net(id),
                    None => VehicleRef::Local(LocalVehicle {
                        model: game::model(ptr),
                        colors: [crate::mem::read(ptr + game::VEH_COLOR1), crate::mem::read(ptr + game::VEH_COLOR2)],
                        pos: game::position(ptr),
                        heading: game::heading(ptr),
                    }),
                };
                self.net.send(ClientMsg::ShareVehicle { tag: h, vehicle, npcs }, true);
            }
        }
    }

    // ------------------------------------------------------------- partner

    fn follow_story(&mut self, me: usize, pchar: Handle) {
        self.linked.mission = None;
        self.linked.last_place = None;
        // a taxi job, a race, a date: the story waits until we're done
        let busy = story::busy_with_own();
        while let Some(e) = self.linked.order.pop() {
            if !busy {
                self.show_event(e, me, pchar);
            }
        }
        self.update_scene(pchar);
        self.update_follow(me, pchar);

        let fresh = self.linked.state.as_ref().filter(|(_, t)| t.elapsed() < Duration::from_secs(6)).map(|(s, _)| s.clone());
        story::hide_contacts(fresh.is_some());
        let s = fresh.filter(|_| !busy).unwrap_or_default();
        self.linked.blips.retain(|slot, h| {
            let keep = s.blips.iter().any(|b| b.slot == *slot);
            if !keep {
                story::remove_blip(*h);
            }
            keep
        });
        for b in &s.blips {
            let have = self.linked.blips.get(&b.slot).copied();
            match story::show_blip(have, b) {
                Some(h) => self.linked.blips.insert(b.slot, h),
                None => self.linked.blips.remove(&b.slot),
            };
        }
        let my_pos = unsafe { game::position(me) };
        let starts = s.blips.iter().filter(|b| b.contact && b.display != 0 && b.pos.distance(my_pos) < 80.0).map(|b| StoryArea::around(b.pos, 1.5));
        for (n, a) in s.areas.iter().copied().chain(starts).enumerate() {
            story::show_area(n, &a);
        }

        if self.linked.prompt.elapsed() > Duration::from_secs(4) {
            let host = self.linked.host.and_then(|h| self.players.get(&h)).map(|p| p.name.clone()).unwrap_or_default();
            let at_start = s.blips.iter().any(|b| b.contact && b.pos.distance(my_pos) < 4.0);
            let text = match &s.waiting {
                Some(a) if a.holds(my_pos, protocol::story::MARKER_SLACK) => None, // it starts any moment
                Some(_) => Some(format!("{host} is waiting for you at the mission marker")),
                None if at_start => Some(format!("Waiting for {host}: the mission starts when you're both here")),
                None => None,
            };
            if let Some(t) = text {
                self.linked.prompt = Instant::now();
                game::help_quick(&t);
            }
        }
        self.send_ped_hits();
    }

    fn show_event(&mut self, e: StoryEvent, me: usize, pchar: Handle) {
        if !matches!(e, StoryEvent::Text { .. }) {
            crate::log!("story: {e:?}");
        }
        match e {
            StoryEvent::MissionStarted { .. } => {}
            StoryEvent::MissionEnded { passed, reward, .. } => {
                if !matches!(self.linked.scene, Scene::None) {
                    self.end_scene(pchar);
                }
                if passed {
                    if (1..=1_000_000).contains(&reward) {
                        Cmd::new(op::ADD_SCORE).i(0).i(reward).run();
                    }
                    Cmd::new(op::PLAY_MISSION_PASSED_TUNE).i(1).run();
                }
            }
            StoryEvent::Text { kind, text, time, flag, numbers } => story::show_text(kind, &text, time, flag, numbers),
            StoryEvent::CutsceneLoad { name } => {
                if name.is_empty() || name.len() > 8 || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') {
                    return;
                }
                if !matches!(self.linked.scene, Scene::None) {
                    self.end_scene(pchar);
                }
                if Cmd::new(op::IS_CHAR_DEAD).i(pchar).run().cond {
                    return;
                }
                let pos = unsafe { game::position(me) };
                self.linked.back_to = Some((pos, unsafe { game::heading(me) }, story::current_area()));
                if Cmd::new(op::IS_CHAR_IN_ANY_CAR).i(pchar).run().cond {
                    Cmd::new(op::WARP_CHAR_FROM_CAR_TO_COORD).i(pchar).f(pos.x).f(pos.y).f(pos.z).run();
                }
                Cmd::new(op::LOAD_CUTSCENE).s(&name).run();
                self.linked.scene = Scene::Loading { start: None, since: Instant::now() };
            }
            StoryEvent::CutsceneStart { area } => {
                if let Scene::Loading { start, .. } = &mut self.linked.scene {
                    *start = Some(area);
                }
            }
            StoryEvent::CutsceneEnd => match &mut self.linked.scene {
                Scene::None => {}
                Scene::Loading { .. } => self.end_scene(pchar),
                Scene::Running { ended, .. } => *ended = Some(Instant::now()),
            },
            StoryEvent::Follow { pos, heading, area } => {
                if self.linked.back_to.is_some() {
                    self.linked.back_to = Some((beside(pos, heading), heading, area));
                } else {
                    self.linked.follow = Some((pos, heading, area, Instant::now()));
                }
            }
        }
    }

    fn update_scene(&mut self, pchar: Handle) {
        match self.linked.scene {
            Scene::None => {}
            Scene::Loading { start: Some(area), .. } if Cmd::new(op::HAS_CUTSCENE_LOADED).run().cond => {
                let at = story::cutscene_place();
                Cmd::new(op::SET_PLAYER_CONTROL).i(0).i(0).run();
                Cmd::new(op::SET_AREA_VISIBLE).i(area as i32).run();
                Cmd::new(op::SET_CHAR_AREA_VISIBLE).i(pchar).i(area as i32).run();
                // we wait where it plays, so the place is loaded; held, or we'd fall
                Cmd::new(op::FREEZE_CHAR_POSITION).i(pchar).i(1).run();
                Cmd::new(op::SET_CHAR_COORDINATES).i(pchar).f(at.x).f(at.y).f(at.z).run();
                Cmd::new(op::LOAD_SCENE).f(at.x).f(at.y).f(at.z).run();
                Cmd::new(op::START_CUTSCENE).run();
                self.linked.scene = Scene::Running { since: Instant::now(), ended: None };
            }
            Scene::Loading { since, .. } if since.elapsed() > Duration::from_secs(45) => {
                crate::log!("story: the cutscene never started here");
                self.end_scene(pchar);
            }
            Scene::Loading { .. } => {}
            Scene::Running { since, ended } => {
                // (at the very start it can still say so of the one before)
                let over = since.elapsed() > Duration::from_secs(1) && Cmd::new(op::HAS_CUTSCENE_FINISHED).run().cond || !story::cutscene_running();
                // a moment to finish by itself; the host skipping it ends ours too
                if over || ended.is_some_and(|t| t.elapsed() > Duration::from_millis(800)) {
                    if !over {
                        story::skip_cutscene();
                    }
                    self.end_scene(pchar);
                }
            }
        }
    }

    /// What a mission's script does after one, and back to where we were.
    fn end_scene(&mut self, pchar: Handle) {
        let started = matches!(self.linked.scene, Scene::Running { .. });
        self.linked.scene = Scene::None;
        Cmd::new(op::CLEAR_CUTSCENE).run();
        if let Some((pos, heading, area)) = self.linked.back_to.take() {
            if started {
                put_player(pchar, pos, heading, area);
            } else {
                // it never moved us, but the host may have since
                self.linked.follow = Some((pos, heading, area, Instant::now()));
            }
        }
        Cmd::new(op::FREEZE_CHAR_POSITION).i(pchar).i(0).run();
        Cmd::new(op::RESTORE_CAMERA_JUMPCUT).run();
        Cmd::new(op::SWITCH_WIDESCREEN).i(0).run();
        Cmd::new(op::SET_PLAYER_CONTROL).i(0).i(1).run();
        // it goes dark at its end
        Cmd::new(op::DO_FADE).i(500).i(1).run();
    }

    fn update_follow(&mut self, me: usize, pchar: Handle) {
        let Some((pos, heading, area, since)) = self.linked.follow else { return };
        if since.elapsed() > Duration::from_secs(20) || Cmd::new(op::IS_CHAR_DEAD).i(pchar).run().cond {
            self.linked.follow = None;
            return;
        }
        if self.entering.is_some() {
            return; // once we're in
        }
        self.linked.follow = None;
        let host_car = self.linked.host.and_then(|h| self.players.get(&h)).and_then(|p| p.seat).map(|s| s.0);
        let with_host = host_car.is_some() && host_car == self.my_seat.map(|s| s.0);
        let near = unsafe { game::position(me) }.distance(pos) < 8.0 && story::current_area() == area;
        if with_host && area == 0 || near {
            return;
        }
        if Cmd::new(op::IS_CHAR_IN_ANY_CAR).i(pchar).run().cond {
            Cmd::new(op::WARP_CHAR_FROM_CAR_TO_COORD).i(pchar).f(pos.x).f(pos.y).f(pos.z).run();
        }
        put_player(pchar, beside(pos, heading), heading, area);
    }

    pub(super) fn in_story_scene(&self) -> bool {
        !matches!(self.linked.scene, Scene::None)
    }

    /// The story host, while we know they're on a mission.
    pub(super) fn story_mission_host(&self) -> Option<PlayerId> {
        self.linked.state.as_ref().filter(|(s, t)| s.mission.is_some() && t.elapsed() < Duration::from_secs(6)).and(self.linked.host)
    }

    fn stop_showing(&mut self, pchar: Handle) {
        if !matches!(self.linked.scene, Scene::None) {
            self.end_scene(pchar);
        }
        for (_, h) in self.linked.blips.drain() {
            story::remove_blip(h);
        }
        self.linked.follow = None;
        self.linked.back_to = None;
        story::hide_contacts(false);
    }

    /// Count what we did to the mission's people. Called for each copy, each frame.
    pub(super) fn note_ped_hit(hits: &mut HashMap<u16, f32>, id: u16, ped: usize, me: usize, my_car: usize) {
        unsafe {
            let hp: f32 = crate::mem::read(ped + game::PED_HEALTH);
            // (below 0: already counted as killed)
            if hp < 0.0 || hp >= STANDIN_HEALTH - 0.5 {
                return;
            }
            let by: usize = crate::mem::read(ped + game::PED_LAST_DAMAGER);
            if by == me || by != 0 && by == my_car {
                *hits.entry(id).or_default() += STANDIN_HEALTH - hp.max(0.0);
            }
            crate::mem::write::<f32>(ped + game::PED_HEALTH, if hp > 0.0 { STANDIN_HEALTH } else { -1.0 });
        }
    }

    fn send_ped_hits(&mut self) {
        let Some(owner) = self.linked.host else { return };
        for (id, damage) in self.linked.ped_hits.drain() {
            self.net.send(ClientMsg::OwnedPedHit { owner, id, damage }, true);
        }
    }

    pub(super) fn ped_hits(&mut self) -> HashMap<u16, f32> {
        std::mem::take(&mut self.linked.ped_hits)
    }
    pub(super) fn keep_ped_hits(&mut self, hits: HashMap<u16, f32>) {
        self.linked.ped_hits = hits;
    }
}

/// A step to the right of someone facing `heading`.
fn beside(p: Vec3, heading: f32) -> Vec3 {
    p + Vec3::new(heading.cos(), heading.sin(), 0.0) * 1.3
}

pub(super) fn put_player(pchar: Handle, pos: Vec3, heading: f32, area: u8) {
    Cmd::new(op::SET_AREA_VISIBLE).i(area as i32).run();
    Cmd::new(op::SET_CHAR_AREA_VISIBLE).i(pchar).i(area as i32).run();
    Cmd::new(op::LOAD_SCENE).f(pos.x).f(pos.y).f(pos.z).run();
    // scripts give the ground, we have the middle of the body
    Cmd::new(op::SET_CHAR_COORDINATES).i(pchar).f(pos.x).f(pos.y).f(pos.z - 1.0).run();
    Cmd::new(op::SET_CHAR_HEADING).i(pchar).f(deg(heading)).run();
}
