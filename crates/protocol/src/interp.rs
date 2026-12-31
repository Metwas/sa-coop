//! Snapshot interpolation, the way GTA Online and most modern netcode show
//! other players: keep the last few timestamped states, and display the remote
//! entity a fixed delay in the past, blending between two real states instead
//! of guessing ahead from the newest one.
//!
//! Clocks are never synchronised: the receiver tracks the smallest observed
//! (local arrival time - sender time), which is the network delay with the
//! least jitter plus the clock offset. Render time is then
//! `now - offset - delay`, expressed on the sender's clock.

use crate::{OnFootState, Vec3, VehicleState};
use std::collections::VecDeque;

/// How far in the past remote entities are shown. Two 50 ms send intervals
/// plus headroom for jitter and one lost packet.
pub const INTERP_DELAY_MS: f64 = 110.0;
/// Longest we keep moving an entity past its newest state when packets stop.
pub const MAX_EXTRAPOLATE_MS: f64 = 250.0;
const KEEP: usize = 32;
/// Nothing gets this far (m) between two states by moving: it was put there (a
/// mod shop, a mission), and doesn't pass through what's in between.
const JUMP: f32 = 40.0;

pub trait Interpolate: Copy {
    /// Blend `self` (at f = 0) toward `b` (at f = 1).
    fn lerp(&self, b: &Self, f: f32) -> Self;
    /// Move `self` forward `secs` along its velocity.
    fn extrapolate(&self, secs: f32) -> Self;
    fn place(&self) -> Vec3;
    fn speed(&self) -> f32;
}

#[derive(Clone, Debug, Default)]
pub struct Timeline<S> {
    buf: VecDeque<(u32, S)>,
    /// local ms - sender ms (minimum-filtered)
    offset: Option<f64>,
}

impl<S: Interpolate> Timeline<S> {
    pub fn new() -> Self {
        Timeline { buf: VecDeque::new(), offset: None }
    }

    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    pub fn clear(&mut self) {
        self.buf.clear();
        self.offset = None;
    }

    /// A state stamped `sender_ms` arrived at local time `local_ms`.
    pub fn push(&mut self, sender_ms: u32, local_ms: f64, state: S) {
        let o = local_ms - sender_ms as f64;
        match self.offset {
            // a different sender clock (new driver, sender restarted): start over
            Some(off) if (o - off).abs() > 3000.0 => self.clear(),
            _ => {}
        }
        if let Some(&(last, _)) = self.buf.back() {
            if sender_ms <= last {
                return; // duplicate or out of order
            }
        }
        // Follow drops in delay at once, rises slowly (0.5 ms per packet), so a
        // single late packet doesn't push everything further into the past.
        self.offset = Some(match self.offset {
            Some(off) if o >= off => off + (o - off).min(0.5),
            _ => o,
        });
        self.buf.push_back((sender_ms, state));
        while self.buf.len() > KEEP {
            self.buf.pop_front();
        }
    }

    /// The state to show at local time `local_ms`.
    pub fn sample(&self, local_ms: f64) -> Option<S> {
        let off = self.offset?;
        let rt = local_ms - off - INTERP_DELAY_MS;
        let (t0, first) = *self.buf.front()?;
        if rt <= t0 as f64 {
            return Some(first);
        }
        for w in self.buf.iter().zip(self.buf.iter().skip(1)) {
            let ((ta, a), (tb, b)) = w;
            let (ta, tb) = (*ta as f64, *tb as f64);
            if rt <= tb {
                let f = ((rt - ta) / (tb - ta).max(1.0)) as f32;
                let moving = a.speed().max(b.speed()) * ((tb - ta) / 1000.0) as f32;
                if a.place().distance(b.place()) > JUMP + 2.0 * moving {
                    return Some(if rt < tb { *a } else { *b });
                }
                return Some(a.lerp(b, f.clamp(0.0, 1.0)));
            }
        }
        let (tl, last) = *self.buf.back()?;
        let ahead = (rt - tl as f64).min(MAX_EXTRAPOLATE_MS);
        Some(last.extrapolate((ahead / 1000.0) as f32))
    }

    /// ms since the newest state was sent, on the render clock (for staleness checks).
    pub fn newest_age(&self, local_ms: f64) -> Option<f64> {
        let off = self.offset?;
        let (tl, _) = *self.buf.back()?;
        Some(local_ms - off - tl as f64)
    }
}

fn lerp_v(a: Vec3, b: Vec3, f: f32) -> Vec3 {
    a + (b - a) * f
}

fn lerp_angle(a: f32, b: f32, f: f32) -> f32 {
    let tau = std::f32::consts::TAU;
    let mut d = (b - a) % tau;
    if d > std::f32::consts::PI {
        d -= tau;
    } else if d < -std::f32::consts::PI {
        d += tau;
    }
    a + d * f
}

impl Interpolate for OnFootState {
    fn lerp(&self, b: &Self, f: f32) -> Self {
        // discrete fields (weapon, crouch, firing...) switch at the midpoint
        let mut out = if f < 0.5 { *self } else { *b };
        out.pos = lerp_v(self.pos, b.pos, f);
        out.vel = lerp_v(self.vel, b.vel, f);
        out.heading = lerp_angle(self.heading, b.heading, f);
        out.aim = lerp_v(self.aim, b.aim, f);
        out.health = self.health + (b.health - self.health) * f;
        out.armor = self.armor + (b.armor - self.armor) * f;
        out
    }
    fn extrapolate(&self, secs: f32) -> Self {
        let mut out = *self;
        out.pos = self.pos + self.vel * secs;
        out
    }
    fn place(&self) -> Vec3 {
        self.pos
    }
    fn speed(&self) -> f32 {
        self.vel.length()
    }
}

impl Interpolate for VehicleState {
    fn lerp(&self, b: &Self, f: f32) -> Self {
        let mut out = if f < 0.5 { *self } else { *b };
        out.pos = lerp_v(self.pos, b.pos, f);
        out.vel = lerp_v(self.vel, b.vel, f);
        out.turn = lerp_v(self.turn, b.turn, f);
        // blend the rotation and rebuild an orthonormal frame
        let fw = lerp_v(self.forward, b.forward, f).normalized();
        let up0 = lerp_v(self.up, b.up, f).normalized();
        let r = fw.cross(up0).normalized();
        out.forward = fw;
        out.right = r;
        out.up = r.cross(fw).normalized();
        out.steer = self.steer + (b.steer - self.steer) * f;
        out.gas = self.gas + (b.gas - self.gas) * f;
        out.brake = self.brake + (b.brake - self.brake) * f;
        out.health = self.health + (b.health - self.health) * f;
        out
    }
    fn extrapolate(&self, secs: f32) -> Self {
        let mut out = *self;
        out.pos = self.pos + self.vel * secs;
        out
    }
    fn place(&self) -> Vec3 {
        self.pos
    }
    fn speed(&self) -> f32 {
        self.vel.length()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st(x: f32, vx: f32) -> OnFootState {
        OnFootState { pos: Vec3::new(x, 0.0, 0.0), vel: Vec3::new(vx, 0.0, 0.0), ..Default::default() }
    }

    #[test]
    fn blends_between_real_states_in_the_past() {
        let mut tl = Timeline::new();
        // sender clock starts at 10_000; network delay 30 ms; clock offset arbitrary
        for i in 0..10u32 {
            let t = 10_000 + i * 50;
            tl.push(t, 500_000.0 + (t - 10_000) as f64 + 30.0, st(i as f32, 20.0));
        }
        // now = arrival of the last packet; show INTERP_DELAY in the past:
        // rt = sender 10_450 - 110 = 10_340 -> between samples 6 (10_300) and 7 (10_350)
        let now = 500_000.0 + 450.0 + 30.0;
        let s = tl.sample(now).unwrap();
        assert!((s.pos.x - 6.8).abs() < 1e-3, "{}", s.pos.x);
    }

    #[test]
    fn jitter_does_not_move_the_timeline_back() {
        let mut tl = Timeline::new();
        tl.push(1000, 2030.0, st(0.0, 0.0));
        tl.push(1050, 2200.0, st(1.0, 0.0)); // very late packet
        tl.push(1100, 2130.0, st(2.0, 0.0));
        // offset stays near the fastest observed (1030), only crept by 0.5
        let s = tl.sample(2130.0 + 110.0).unwrap();
        assert!(s.pos.x > 1.9, "{}", s.pos.x);
    }

    #[test]
    fn drops_duplicates_and_extrapolates_briefly() {
        let mut tl = Timeline::new();
        tl.push(1000, 1000.0, st(0.0, 10.0));
        tl.push(1000, 1001.0, st(99.0, 10.0)); // duplicate stamp ignored
        tl.push(1050, 1050.0, st(0.5, 10.0));
        // 1 s after the last packet: extrapolation capped at MAX_EXTRAPOLATE_MS
        let s = tl.sample(2050.0 + INTERP_DELAY_MS).unwrap();
        assert!((s.pos.x - (0.5 + 10.0 * (MAX_EXTRAPOLATE_MS as f32 / 1000.0))).abs() < 1e-3, "{}", s.pos.x);
    }

    #[test]
    fn a_jump_is_not_a_flight() {
        let mut tl = Timeline::new();
        tl.push(1000, 1000.0, st(0.0, 0.0));
        tl.push(2000, 2000.0, st(1500.0, 0.0)); // out of the mod shop, after loading
        tl.push(2050, 2050.0, st(1501.0, 20.0));
        let at = |t: f64| tl.sample(t + INTERP_DELAY_MS).unwrap().pos.x;
        assert_eq!((at(1500.0), at(1990.0), at(2000.0)), (0.0, 0.0, 1500.0));
        // fast, and a second without packets: still moving
        tl.push(3050, 3050.0, st(1571.0, 70.0));
        assert!((tl.sample(2550.0 + INTERP_DELAY_MS).unwrap().pos.x - 1536.0).abs() < 0.1);
    }

    #[test]
    fn new_sender_clock_resets() {
        let mut tl = Timeline::new();
        tl.push(1000, 5000.0, st(0.0, 0.0));
        tl.push(1050, 5050.0, st(1.0, 0.0));
        // new driver whose clock is far away
        tl.push(900_000, 5100.0, st(50.0, 0.0));
        assert_eq!(tl.sample(5100.0 + 200.0).unwrap().pos.x, 50.0);
    }

    #[test]
    fn heading_blends_the_short_way_round() {
        let a = OnFootState { heading: 3.0, ..Default::default() };
        let b = OnFootState { heading: -3.0, ..Default::default() };
        let m = a.lerp(&b, 0.5).heading;
        assert!(m.abs() > 3.1, "{m}"); // through +-pi, not through 0
    }
}
