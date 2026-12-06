//! Co-op mission campaign. Only runs on a server started in *master* mode; the
//! master is the single authority for mission state and saved progress.

use protocol::{MissionMarker, MissionView, PlayerId, Vec3, VehicleId};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How close you must be to a mission marker to start it.
pub const START_RADIUS: f32 = 3.0;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MissionDef {
    pub id: String,
    pub title: String,
    pub start: [f32; 3],
    pub reward: i32,
    /// Seconds; mission fails when exceeded.
    #[serde(default)]
    pub time_limit: Option<u32>,
    /// Vehicles the server spawns for everyone when the mission starts.
    #[serde(default)]
    pub vehicles: Vec<MissionVehicle>,
    pub steps: Vec<Step>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MissionVehicle {
    /// Name used by `EnterVehicle` / `DeliverVehicle` steps.
    pub key: String,
    /// vehicles.ide model id (400-611)
    pub model: u16,
    pub pos: [f32; 3],
    /// degrees, game convention (0 = north)
    #[serde(default)]
    pub heading: f32,
    #[serde(default)]
    pub colors: [u8; 2],
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Step {
    pub text: String,
    pub goal: Goal,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum Goal {
    /// Reach a point. `all` = every player must be inside the radius.
    Reach { pos: [f32; 3], radius: f32, #[serde(default)] all: bool },
    /// Every player in some vehicle.
    AllInVehicle,
    /// Every player in the *same* vehicle (true co-op).
    AllInSameVehicle,
    /// Stay alive for N seconds.
    Survive { seconds: u32 },
    /// Get into a mission vehicle. `all` = every player must be inside it.
    EnterVehicle { vehicle: String, #[serde(default)] all: bool },
    /// Bring a mission vehicle into the radius (anyone may drive).
    DeliverVehicle { vehicle: String, pos: [f32; 3], radius: f32 },
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Campaign {
    pub completed: Vec<String>,
    pub history: Vec<HistoryEntry>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub mission: String,
    pub players: Vec<String>,
    pub passed: bool,
    pub unix_time: u64,
}

pub struct PlayerView {
    pub id: PlayerId,
    pub name: String,
    pub pos: Vec3,
    pub vehicle: Option<VehicleId>,
    pub alive: bool,
}

/// Live state of a spawned mission vehicle, supplied by the server each tick.
#[derive(Clone, Copy, Debug)]
pub struct VehicleView {
    pub pos: Vec3,
    pub health: f32,
}

pub enum Event {
    Update(Option<MissionView>),
    /// Vehicles to remove after the mission (unoccupied ones).
    Cleanup(Vec<VehicleId>),
    Passed { title: String, reward: i32 },
    Failed { title: String, reason: String },
    MarkersChanged,
}

struct Active {
    def: usize,
    step: usize,
    started: Instant,
    step_started: Instant,
    last_view: Instant,
    /// mission vehicle key -> spawned vehicle id
    vehicles: HashMap<String, VehicleId>,
    vehicle_pos: HashMap<String, Vec3>,
}

pub struct Director {
    pub defs: Vec<MissionDef>,
    pub campaign: Campaign,
    campaign_path: PathBuf,
    active: Option<Active>,
}

fn v3(a: [f32; 3]) -> Vec3 {
    Vec3::new(a[0], a[1], a[2])
}

impl Director {
    /// Load `missions.json` and `campaign.json` from `dir` (writes defaults if missing).
    pub fn load(dir: &Path) -> Director {
        let _ = std::fs::create_dir_all(dir);
        let mpath = dir.join("missions.json");
        let defs = match std::fs::read_to_string(&mpath) {
            Ok(s) => match serde_json::from_str::<Vec<MissionDef>>(&s) {
                Ok(mut d) => {
                    // Add built-in missions introduced by newer versions.
                    let before = d.len();
                    for m in default_missions() {
                        if !d.iter().any(|x| x.id == m.id) {
                            d.push(m);
                        }
                    }
                    if d.len() != before {
                        let _ = std::fs::write(&mpath, serde_json::to_string_pretty(&d).unwrap());
                    }
                    d
                }
                Err(e) => {
                    log::error!("missions.json invalid ({e}); using built-in missions");
                    default_missions()
                }
            },
            Err(_) => {
                let d = default_missions();
                let _ = std::fs::write(&mpath, serde_json::to_string_pretty(&d).unwrap());
                d
            }
        };
        let campaign_path = dir.join("campaign.json");
        let campaign = std::fs::read_to_string(&campaign_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        Director { defs, campaign, campaign_path, active: None }
    }

    pub fn active_title(&self) -> Option<String> {
        self.active.as_ref().map(|a| self.defs[a.def].title.clone())
    }

    pub fn markers(&self) -> Vec<MissionMarker> {
        if self.active.is_some() {
            return vec![]; // hide markers while a mission runs, like the base game
        }
        self.defs
            .iter()
            .map(|d| MissionMarker {
                id: d.id.clone(),
                title: d.title.clone(),
                pos: v3(d.start),
                completed: self.campaign.completed.contains(&d.id),
            })
            .collect()
    }

    /// Starts the mission. Returns its title and the vehicles to spawn; the
    /// server must call `bind_vehicle` for each one it spawns.
    pub fn try_start(&mut self, id: &str, starter_pos: Vec3) -> Result<(String, Vec<MissionVehicle>), String> {
        if let Some(t) = self.active_title() {
            return Err(format!("'{t}' is already in progress"));
        }
        let idx = self.defs.iter().position(|d| d.id == id).ok_or("unknown mission")?;
        if v3(self.defs[idx].start).distance(starter_pos) > START_RADIUS * 2.0 {
            return Err("too far from the mission marker".into());
        }
        let now = Instant::now();
        self.active = Some(Active {
            def: idx,
            step: 0,
            started: now,
            step_started: now,
            last_view: now - Duration::from_secs(5),
            vehicles: HashMap::new(),
            vehicle_pos: HashMap::new(),
        });
        Ok((self.defs[idx].title.clone(), self.defs[idx].vehicles.clone()))
    }

    pub fn bind_vehicle(&mut self, key: &str, id: VehicleId, pos: Vec3) {
        if let Some(a) = self.active.as_mut() {
            a.vehicles.insert(key.to_string(), id);
            a.vehicle_pos.insert(key.to_string(), pos);
        }
    }

    /// Ids of all vehicles spawned by the active mission.
    pub fn active_vehicles(&self) -> Vec<VehicleId> {
        self.active.as_ref().map(|a| a.vehicles.values().copied().collect()).unwrap_or_default()
    }

    pub fn view(&self) -> Option<MissionView> {
        let a = self.active.as_ref()?;
        let d = &self.defs[a.def];
        let s = &d.steps[a.step];
        let (target, radius) = match &s.goal {
            Goal::Reach { pos, radius, .. } => (Some(v3(*pos)), *radius),
            Goal::DeliverVehicle { pos, radius, .. } => (Some(v3(*pos)), *radius),
            // Point at the car itself so it gets a blip.
            Goal::EnterVehicle { vehicle, .. } => (a.vehicle_pos.get(vehicle).copied(), 0.0),
            _ => (None, 0.0),
        };
        let survive_left = match s.goal {
            Goal::Survive { seconds } => Some(seconds.saturating_sub(a.step_started.elapsed().as_secs() as u32)),
            _ => None,
        };
        let limit_left = d.time_limit.map(|t| t.saturating_sub(a.started.elapsed().as_secs() as u32));
        Some(MissionView {
            id: d.id.clone(),
            title: d.title.clone(),
            objective: s.text.clone(),
            target,
            radius,
            seconds_left: survive_left.or(limit_left),
            step: a.step as u16 + 1,
            steps: d.steps.len() as u16,
        })
    }

    pub fn tick(&mut self, players: &[PlayerView], vehicles: &HashMap<VehicleId, VehicleView>) -> Vec<Event> {
        let mut ev = Vec::new();
        let Some(a) = self.active.as_mut() else { return ev };
        let def = self.defs[a.def].clone();

        // Refresh mission vehicle positions; note destroyed / vanished ones.
        let mut lost: Option<String> = None;
        for (key, id) in &a.vehicles {
            match vehicles.get(id) {
                Some(v) if v.health > 0.0 => {
                    a.vehicle_pos.insert(key.clone(), v.pos);
                }
                _ => lost = Some(key.clone()),
            }
        }

        let fail = if players.is_empty() {
            Some("everyone left".to_string())
        } else if players.iter().all(|p| !p.alive) {
            Some("everyone is wasted".to_string())
        } else if def.time_limit.is_some_and(|t| a.started.elapsed().as_secs() >= t as u64) {
            Some("out of time".to_string())
        } else if let Some(key) = lost {
            Some(format!("the {key} was destroyed"))
        } else {
            None
        };
        if let Some(reason) = fail {
            ev.push(Event::Cleanup(a.vehicles.values().copied().collect()));
            self.finish(&def, players, false);
            ev.push(Event::Failed { title: def.title.clone(), reason });
            ev.push(Event::Update(None));
            ev.push(Event::MarkersChanged);
            return ev;
        }

        let done = match &def.steps[a.step].goal {
            Goal::Reach { pos, radius, all } => {
                let inside = |p: &PlayerView| p.pos.distance(v3(*pos)) <= *radius;
                if *all { players.iter().all(inside) } else { players.iter().any(inside) }
            }
            Goal::AllInVehicle => players.iter().all(|p| p.vehicle.is_some()),
            Goal::AllInSameVehicle => {
                let first = players[0].vehicle;
                first.is_some() && players.iter().all(|p| p.vehicle == first)
            }
            Goal::Survive { seconds } => a.step_started.elapsed().as_secs() >= *seconds as u64,
            Goal::EnterVehicle { vehicle, all } => match a.vehicles.get(vehicle) {
                Some(id) => {
                    let inside = |p: &PlayerView| p.vehicle == Some(*id);
                    if *all { players.iter().all(inside) } else { players.iter().any(inside) }
                }
                None => true, // not spawned (bad model?): don't soft-lock the mission
            },
            Goal::DeliverVehicle { vehicle, pos, radius } => {
                a.vehicle_pos.get(vehicle).is_none_or(|p| p.distance(v3(*pos)) <= *radius)
            }
        };

        if done {
            a.step += 1;
            a.step_started = Instant::now();
            if a.step >= def.steps.len() {
                ev.push(Event::Cleanup(a.vehicles.values().copied().collect()));
                self.finish(&def, players, true);
                ev.push(Event::Passed { title: def.title.clone(), reward: def.reward });
                ev.push(Event::Update(None));
                ev.push(Event::MarkersChanged);
                return ev;
            }
            a.last_view = Instant::now();
            ev.push(Event::Update(self.view()));
        } else if a.last_view.elapsed() >= Duration::from_secs(1) {
            a.last_view = Instant::now();
            ev.push(Event::Update(self.view()));
        }
        ev
    }

    fn finish(&mut self, def: &MissionDef, players: &[PlayerView], passed: bool) {
        self.active = None;
        if passed && !self.campaign.completed.contains(&def.id) {
            self.campaign.completed.push(def.id.clone());
        }
        self.campaign.history.push(HistoryEntry {
            mission: def.id.clone(),
            players: players.iter().map(|p| p.name.clone()).collect(),
            passed,
            unix_time: SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0),
        });
        if let Err(e) = std::fs::write(&self.campaign_path, serde_json::to_string_pretty(&self.campaign).unwrap()) {
            log::error!("saving campaign: {e}");
        }
    }
}

pub fn default_missions() -> Vec<MissionDef> {
    let grove = [2495.0, -1680.0, 13.4];
    vec![
        MissionDef {
            id: "grove_rollout".into(),
            title: "Grove Street Roll Out".into(),
            start: [2495.0, -1687.0, 13.5],
            reward: 2000,
            time_limit: Some(600),
            vehicles: vec![],
            steps: vec![
                Step { text: "Everyone get in the same car.".into(), goal: Goal::AllInSameVehicle },
                Step { text: "Drive to Pershing Square.".into(), goal: Goal::Reach { pos: [1480.0, -1660.0, 13.5], radius: 30.0, all: true } },
                Step { text: "Hold the square for 30 seconds.".into(), goal: Goal::Survive { seconds: 30 } },
                Step { text: "Get back to Grove Street.".into(), goal: Goal::Reach { pos: grove, radius: 20.0, all: true } },
            ],
        },
        MissionDef {
            id: "airport_run".into(),
            title: "Airport Run".into(),
            start: [1760.0, -1895.0, 13.5],
            reward: 1500,
            time_limit: Some(300),
            vehicles: vec![],
            steps: vec![
                Step { text: "Everyone grab a ride.".into(), goal: Goal::AllInVehicle },
                Step { text: "Get to Los Santos International.".into(), goal: Goal::Reach { pos: [1680.0, -2290.0, 13.5], radius: 35.0, all: true } },
            ],
        },
        MissionDef {
            id: "gym_convoy".into(),
            title: "Ganton Convoy".into(),
            start: [2229.0, -1730.0, 13.5],
            reward: 1000,
            time_limit: Some(480),
            vehicles: vec![],
            steps: vec![
                Step { text: "Pile into one car.".into(), goal: Goal::AllInSameVehicle },
                Step { text: "Swing by Unity Station.".into(), goal: Goal::Reach { pos: [1760.0, -1900.0, 13.5], radius: 25.0, all: true } },
                Step { text: "Back to the hood.".into(), goal: Goal::Reach { pos: grove, radius: 20.0, all: true } },
            ],
        },
        MissionDef {
            id: "grove_delivery".into(),
            title: "Grove Street Delivery".into(),
            start: [2510.0, -1672.0, 13.5],
            reward: 3000,
            time_limit: Some(420),
            vehicles: vec![MissionVehicle { key: "greenwood".into(), model: 492, pos: [2505.0, -1680.0, 13.3], heading: 90.0, colors: [59, 59] }],
            steps: vec![
                Step { text: "Get in the green Greenwood. Everyone rides.".into(), goal: Goal::EnterVehicle { vehicle: "greenwood".into(), all: true } },
                Step { text: "Deliver the Greenwood to Unity Station.".into(), goal: Goal::DeliverVehicle { vehicle: "greenwood".into(), pos: [1760.0, -1900.0, 13.5], radius: 15.0 } },
            ],
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn player(pos: Vec3, vehicle: Option<VehicleId>) -> PlayerView {
        PlayerView { id: 1, name: "a".into(), pos, vehicle, alive: true }
    }

    #[test]
    fn deliver_mission_flow() {
        let dir = std::env::temp_dir().join(format!("sa-coop-mtest-{}", std::process::id()));
        let mut d = Director::load(&dir);
        let def = d.defs.iter().find(|m| m.id == "grove_delivery").unwrap().clone();
        let (_, vehicles) = d.try_start("grove_delivery", v3(def.start)).unwrap();
        assert_eq!(vehicles.len(), 1);
        let spawn = v3(vehicles[0].pos);
        d.bind_vehicle("greenwood", 42, spawn);
        let mut vs = HashMap::new();
        vs.insert(42, VehicleView { pos: spawn, health: 1000.0 });

        // Step 1: not in the car yet; the objective points at the car.
        d.tick(&[player(spawn, None)], &vs);
        assert_eq!(d.view().unwrap().step, 1);
        assert_eq!(d.view().unwrap().target, Some(spawn));
        d.tick(&[player(spawn, Some(42))], &vs);
        assert_eq!(d.view().unwrap().step, 2);

        // Step 2: drive it to the drop-off.
        let drop = Vec3::new(1760.0, -1900.0, 13.5);
        vs.insert(42, VehicleView { pos: drop, health: 900.0 });
        let ev = d.tick(&[player(drop, Some(42))], &vs);
        assert!(ev.iter().any(|e| matches!(e, Event::Passed { .. })));
        assert!(ev.iter().any(|e| matches!(e, Event::Cleanup(v) if v == &vec![42])));
        assert!(d.campaign.completed.contains(&"grove_delivery".to_string()));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn destroyed_vehicle_fails() {
        let dir = std::env::temp_dir().join(format!("sa-coop-mtest2-{}", std::process::id()));
        let mut d = Director::load(&dir);
        let def = d.defs.iter().find(|m| m.id == "grove_delivery").unwrap().clone();
        d.try_start("grove_delivery", v3(def.start)).unwrap();
        d.bind_vehicle("greenwood", 7, v3(def.start));
        let mut vs = HashMap::new();
        vs.insert(7, VehicleView { pos: v3(def.start), health: 0.0 });
        let ev = d.tick(&[player(v3(def.start), None)], &vs);
        assert!(ev.iter().any(|e| matches!(e, Event::Failed { reason, .. } if reason.contains("destroyed"))));
        let _ = std::fs::remove_dir_all(dir);
    }
}
