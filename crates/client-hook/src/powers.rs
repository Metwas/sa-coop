//! Super powers: flight, energy blasts, charge-up aura, super speed / jump and
//! a teleport dash. Switched on from the F7 menu; the flags travel in
//! `OnFootState::power` and blasts as `PowerBlast` messages, so other players
//! see your aura, flight and blasts (and blasts explode on their screens too).
//!
//! Keys (only while powers are on and you're on foot):
//!   1  toggle flight (W/A/S/D steer toward the camera, Space up, Shift down)
//!   2  energy blast where you're looking (bigger after charging)
//!   3  hold to charge (aura)
//!   4  dash forward
//!   sprint = super speed, jump = super jump

use crate::game::{self, op, Cmd, Handle};
use protocol::{Vec3, POWER_AURA, POWER_ENABLED, POWER_FLYING};
use std::time::{Duration, Instant};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;

const VK_1: i32 = 0x31;
const VK_2: i32 = 0x32;
const VK_3: i32 = 0x33;
const VK_4: i32 = 0x34;
const VK_SPACE: i32 = 0x20;
const VK_SHIFT: i32 = 0x10;

/// CControllerState offsets (PAD0)
const PAD_LEFT_X: usize = 0x00;
const PAD_LEFT_Y: usize = 0x02;
const PAD_JUMP: usize = 0x1C; // ButtonSquare
const PAD_SPRINT: usize = 0x20; // ButtonCross

const FLY_SPEED: f32 = 28.0;
const FLY_BOOST: f32 = 55.0;
const BLAST_SPEED: f32 = 70.0;
const BLAST_RANGE: f32 = 150.0;

fn key(vk: i32) -> bool {
    unsafe { (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 }
}

pub struct Blast {
    pos: Vec3,
    to: Vec3,
    charge: u8,
}

pub struct Powers {
    pub enabled: bool,
    pub flying: bool,
    charging: bool,
    charge: f32,
    prev: [bool; 4],
    prev_jump: bool,
    last_blast: Instant,
    last_dash: Instant,
    /// fall-damage immunity until (after landing from flight / big jumps)
    safe_until: Instant,
    blasts: Vec<Blast>,
    proofs_on: bool,
}

pub struct Tick {
    /// blast to tell the server about: (from, to, charge)
    pub blast: Option<(Vec3, Vec3, u8)>,
    pub notify: Option<&'static str>,
}

impl Powers {
    pub fn new() -> Powers {
        let past = Instant::now() - Duration::from_secs(60);
        Powers {
            enabled: false,
            flying: false,
            charging: false,
            charge: 0.0,
            prev: [false; 4],
            prev_jump: false,
            last_blast: past,
            last_dash: past,
            safe_until: past,
            blasts: vec![],
            proofs_on: false,
        }
    }

    pub fn flags(&self) -> u8 {
        let mut f = 0;
        if self.enabled {
            f |= POWER_ENABLED;
        }
        if self.flying {
            f |= POWER_FLYING;
        }
        if self.charging {
            f |= POWER_AURA;
        }
        f
    }

    pub fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
        if !on {
            self.flying = false;
            self.charging = false;
            self.charge = 0.0;
        }
    }

    /// Local player, every frame. `god` = the menu's god mode (proofs to restore).
    pub fn tick(&mut self, pchar: Handle, me: usize, in_car: bool, menu_open: bool, god: bool, dt: f32) -> Tick {
        let mut out = Tick { blast: None, notify: None };
        let keys = [key(VK_1), key(VK_2), key(VK_3), key(VK_4)];
        let pressed: Vec<bool> = keys.iter().zip(self.prev.iter()).map(|(k, p)| *k && !*p).collect();
        self.prev = keys;
        if !self.enabled || in_car || menu_open {
            if self.flying && in_car {
                self.flying = false;
            }
            self.charging = false;
            self.update_proofs(pchar, god);
            return out;
        }
        let pos = unsafe { game::position(me) };
        let vel = unsafe { game::velocity(me) };

        // ---- flight
        if pressed[0] {
            self.flying = !self.flying;
            out.notify = Some(if self.flying { "Flying (1 to land)" } else { "Landing" });
            if self.flying {
                // lift off
                Cmd::new(op::SET_CHAR_COORDINATES).i(pchar).f(pos.x).f(pos.y).f(pos.z + 0.5).run();
            }
        }
        if self.flying {
            self.safe_until = Instant::now() + Duration::from_secs(3);
            let (cam, look) = camera();
            let fwd = (look - cam).normalized();
            let flat = Vec3::new(fwd.x, fwd.y, 0.0).normalized();
            let right = Vec3::new(flat.y, -flat.x, 0.0);
            let sx = unsafe { crate::mem::read::<i16>(game::PAD0 + PAD_LEFT_X) } as f32 / 128.0;
            let sy = -(unsafe { crate::mem::read::<i16>(game::PAD0 + PAD_LEFT_Y) } as f32) / 128.0;
            let mut dir = fwd * sy + right * sx;
            if key(VK_SPACE) {
                dir.z += 1.0;
            }
            if key(VK_SHIFT) {
                dir.z -= 1.0;
            }
            let speed = if self.charging { FLY_BOOST } else { FLY_SPEED };
            let target = if dir.length() > 0.1 { dir.normalized() * speed } else { Vec3::ZERO };
            // ease toward the wanted velocity; cancels gravity while hovering
            let v = vel + (target - vel) * (dt * 4.0).min(1.0);
            unsafe { game::set_velocity(me, Vec3::new(v.x, v.y, v.z + 9.81 * dt)) };
            if Vec3::new(v.x, v.y, 0.0).length_2d() > 2.0 {
                Cmd::new(op::SET_CHAR_HEADING).i(pchar).f(heading_deg(v.x, v.y)).run();
            }
        } else {
            // ---- super speed (sprint) and super jump
            let sprint = unsafe { crate::mem::read::<i16>(game::PAD0 + PAD_SPRINT) } != 0;
            let jump = unsafe { crate::mem::read::<i16>(game::PAD0 + PAD_JUMP) } != 0;
            let on_ground = vel.z.abs() < 0.5;
            let flat = Vec3::new(vel.x, vel.y, 0.0);
            if sprint && on_ground && flat.length_2d() > 3.0 {
                let d = flat.normalized();
                let boosted = d * flat.length_2d().max(22.0);
                unsafe { game::set_velocity(me, Vec3::new(boosted.x, boosted.y, vel.z)) };
            }
            if jump && !self.prev_jump && on_ground {
                unsafe { game::set_velocity(me, Vec3::new(vel.x * 1.5, vel.y * 1.5, 16.0)) };
                self.safe_until = Instant::now() + Duration::from_secs(5);
            }
            self.prev_jump = jump;
        }

        // ---- charge (aura)
        self.charging = keys[2];
        if self.charging {
            self.charge = (self.charge + dt * 40.0).min(100.0);
        }

        // ---- energy blast
        if pressed[1] && self.last_blast.elapsed() > Duration::from_millis(400) {
            self.last_blast = Instant::now();
            let (cam, look) = camera();
            let dir = (look - cam).normalized();
            let hand = pos + Vec3::new(0.0, 0.0, 0.5) + Vec3::new(dir.x, dir.y, 0.0).normalized() * 0.8;
            let to = trace(cam + dir * 2.0, dir, BLAST_RANGE);
            let charge = self.charge as u8;
            self.charge = 0.0;
            self.blasts.push(Blast { pos: hand, to, charge });
            out.blast = Some((hand, to, charge));
        }

        // ---- dash
        if pressed[3] && self.last_dash.elapsed() > Duration::from_millis(600) {
            self.last_dash = Instant::now();
            let (cam, look) = camera();
            let d = Vec3::new(look.x - cam.x, look.y - cam.y, 0.0).normalized();
            let mut to = trace(pos + Vec3::new(0.0, 0.0, 0.3), d, 15.0) - d * 1.0;
            let gz = Cmd::new(op::GET_GROUND_Z_FOR_3D_COORD).f(to.x).f(to.y).f(to.z + 2.0).out(0).run().float(0);
            if gz > to.z - 6.0 && gz < to.z + 3.0 {
                to.z = gz + 1.0;
            }
            Cmd::new(op::SET_CHAR_COORDINATES).i(pchar).f(to.x).f(to.y).f(to.z - 1.0).run();
            unsafe { game::set_velocity(me, d * 6.0) };
            draw_aura(pos, 60.0);
        }

        if self.charging || self.flying {
            draw_aura(pos, if self.charging { self.charge } else { 20.0 });
        }
        self.update_proofs(pchar, god);
        out
    }

    /// Fall/collision immunity while flying and just after landing.
    fn update_proofs(&mut self, pchar: Handle, god: bool) {
        let want = self.enabled && Instant::now() < self.safe_until;
        if want != self.proofs_on {
            self.proofs_on = want;
            let on = want || god;
            // bullet, fire, explosion, collision (falls), melee
            Cmd::new(op::SET_CHAR_PROOFS).i(pchar).b(god).b(god).b(god).b(on).b(god).run();
        }
    }

    pub fn remote_blast(&mut self, from: Vec3, to: Vec3, charge: u8) {
        self.blasts.push(Blast { pos: from, to, charge });
    }

    /// Move blasts along and explode them on arrival (on every client).
    pub fn update_blasts(&mut self, dt: f32) {
        self.blasts.retain_mut(|b| {
            let d = b.to - b.pos;
            let step = BLAST_SPEED * dt;
            let size = 0.6 + b.charge as f32 / 40.0;
            if d.length() <= step {
                let ty = if b.charge >= 70 { 2 } else if b.charge >= 30 { 0 } else { 11 }; // rocket / grenade / small
                Cmd::new(op::ADD_EXPLOSION).f(b.to.x).f(b.to.y).f(b.to.z).i(ty).run();
                false
            } else {
                b.pos = b.pos + d.normalized() * step;
                corona(b.pos, size, (90, 170, 255));
                corona(b.pos, size * 0.5, (230, 245, 255));
                true
            }
        });
    }
}

/// Glow around a player (local or remote); strength 0..100.
pub fn draw_aura(pos: Vec3, strength: f32) {
    let s = 1.2 + strength / 50.0;
    corona(pos, s, (255, 215, 60));
    corona(pos + Vec3::new(0.0, 0.0, 0.6), s * 0.7, (255, 240, 150));
    corona(pos - Vec3::new(0.0, 0.0, 0.6), s * 0.6, (255, 190, 40));
}

fn corona(p: Vec3, size: f32, (r, g, b): (i32, i32, i32)) {
    // type 0 = plain star corona, flare 0 = none
    Cmd::new(op::DRAW_CORONA).f(p.x).f(p.y).f(p.z).f(size).i(0).i(0).i(r).i(g).i(b).run();
}

fn camera() -> (Vec3, Vec3) {
    let c = Cmd::new(op::GET_ACTIVE_CAMERA_COORDINATES).out(0).out(1).out(2).run();
    let p = Cmd::new(op::GET_ACTIVE_CAMERA_POINT_AT).out(0).out(1).out(2).run();
    (Vec3::new(c.float(0), c.float(1), c.float(2)), Vec3::new(p.float(0), p.float(1), p.float(2)))
}

/// First obstacle (buildings, cars, peds, objects) along a ray, or the ray's end.
pub fn trace(from: Vec3, dir: Vec3, range: f32) -> Vec3 {
    let step = 4.0;
    let mut a = from;
    let mut t = 0.0;
    while t < range {
        let b = a + dir * step;
        let clear = Cmd::new(op::IS_LINE_OF_SIGHT_CLEAR).f(a.x).f(a.y).f(a.z).f(b.x).f(b.y).f(b.z).b(true).b(true).b(true).b(true).b(false).run().cond;
        if !clear {
            // refine within this step
            let mut lo = a;
            for _ in 0..4 {
                let mid = lo + dir * (step / 4.0);
                let c = Cmd::new(op::IS_LINE_OF_SIGHT_CLEAR).f(lo.x).f(lo.y).f(lo.z).f(mid.x).f(mid.y).f(mid.z).b(true).b(true).b(true).b(true).b(false).run().cond;
                if !c {
                    return mid;
                }
                lo = mid;
            }
            return b;
        }
        a = b;
        t += step;
    }
    a
}

fn heading_deg(dx: f32, dy: f32) -> f32 {
    let d = protocol::heading_from_dir(dx, dy).to_degrees() % 360.0;
    if d < 0.0 {
        d + 360.0
    } else {
        d
    }
}

/// Remote player flying: follow their position directly (no walking tasks).
pub fn steer_flying_remote(ped: Handle, pp: usize, target: Vec3, vel: Vec3, heading: f32) {
    let cur = unsafe { game::position(pp) };
    let err = target - cur;
    if err.length() > 12.0 {
        Cmd::new(op::SET_CHAR_COORDINATES).i(ped).f(target.x).f(target.y).f(target.z - 1.0).run();
    } else {
        unsafe { game::set_velocity(pp, vel + err * 4.0) };
    }
    let d = heading.to_degrees() % 360.0;
    Cmd::new(op::SET_CHAR_HEADING).i(ped).f(if d < 0.0 { d + 360.0 } else { d }).run();
}
