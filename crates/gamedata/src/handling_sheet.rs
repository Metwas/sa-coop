//! What can be changed about a vehicle's handling, as shown in the launcher and
//! the in-game menu.

use crate::handling::{self as h, Handling};

/// A setting to move up and down.
pub struct Slider {
    pub col: usize,
    pub name: &'static str,
    pub unit: &'static str,
    range: (f32, f32),
    pub step: f32,
    pub help: &'static str,
}

const fn s(col: usize, name: &'static str, unit: &'static str, lo: f32, hi: f32, step: f32, help: &'static str) -> Slider {
    Slider { col, name, unit, range: (lo, hi), step, help }
}

const ENGINE: [Slider; 4] = [
    s(h::TOP_SPEED, "Top speed", "km/h", 40.0, 400.0, 1.0, "The most the engine can do"),
    s(h::ACCEL, "Acceleration", "", 2.0, 80.0, 0.5, "How hard it pulls"),
    s(h::INERTIA, "Throttle lag", "", 1.0, 80.0, 0.5, "Lower: power comes in faster"),
    s(h::GEARS, "Gears", "", 1.0, 5.0, 1.0, ""),
];
const GRIP: [Slider; 3] = [
    s(h::GRIP, "Grip", "", 0.2, 2.0, 0.01, "How well the tyres hold the road"),
    s(h::GRIP_SLIDE, "Grip when sliding", "", 0.3, 1.2, 0.01, "Lower: harder to catch once it slides"),
    s(h::GRIP_BIAS, "Grip balance", "", 0.3, 0.7, 0.005, "Higher: front tyres grip more, so the back slides out"),
];
const CONTROL: [Slider; 3] = [
    s(h::STEERING, "Steering angle", "°", 10.0, 60.0, 0.5, "How far the wheels turn"),
    s(h::BRAKES, "Brake power", "", 0.5, 30.0, 0.1, ""),
    s(h::BRAKE_BIAS, "Brake balance", "", 0.0, 1.0, 0.01, "Higher: more at the front"),
];
const SUSPENSION: [Slider; 5] = [
    s(h::SUSP_DOWN, "Ride height", "", -0.5, 0.1, 0.01, "Further left: sits higher"),
    s(h::SPRING, "Stiffness", "", 0.3, 4.0, 0.05, "Lower: softer and bouncier"),
    s(h::DAMPING, "Damping", "", 0.01, 0.6, 0.01, "Higher: settles faster"),
    s(h::ANTI_DIVE, "Anti-dive", "", 0.0, 1.0, 0.01, "Keeps the nose up when braking"),
    s(h::SUSP_BIAS, "Balance", "", 0.2, 0.8, 0.01, "Higher: front takes more of the load"),
];
const BODY: [Slider; 4] = [
    s(h::MASS, "Weight", "kg", 100.0, 12_000.0, 10.0, "Cars already on the road keep theirs"),
    s(h::DRAG, "Air drag", "", 0.0, 8.0, 0.05, "Lower: keeps its speed"),
    s(h::CENTRE_Z, "Height of weight", "m", -1.0, 0.6, 0.01, "Lower: less likely to roll over"),
    s(h::DAMAGE, "Crash damage", "x", 0.0, 2.0, 0.01, "Lower: tougher"),
];
const FINE: [Slider; 4] = [
    s(h::TURN_MASS, "Turning weight", "", 200.0, 40_000.0, 50.0, "Higher: slower to spin or tumble"),
    s(h::CENTRE_Y, "Weight forward/back", "m", -1.0, 1.0, 0.01, "Higher: towards the front"),
    s(h::SUSP_UP, "Wheel travel up", "", 0.02, 0.8, 0.01, ""),
    s(h::BUMP_DAMPING, "Damping on bumps", "", 0.0, 50.0, 0.5, ""),
];

pub const PRESETS: [(&str, &str); 6] = [
    ("Standard", "As the game has it"),
    ("Fast", "More power, speed and brakes"),
    ("Drift", "Rear-wheel drive, loose back end, lots of steering"),
    ("Grip", "Sticks to the road"),
    ("Off-road", "Four-wheel drive and soft, tall suspension"),
    ("Low", "Slammed and stiff"),
];

/// `std`: the vehicle's standard handling.
pub fn preset(i: usize, std: &Handling) -> Handling {
    let mut x = std.clone();
    let mul = |x: &mut Handling, col: usize, by: f32| x.set(col, std.get(col) * by);
    match i {
        1 => {
            mul(&mut x, h::TOP_SPEED, 1.3);
            mul(&mut x, h::ACCEL, 1.45);
            mul(&mut x, h::BRAKES, 1.3);
            mul(&mut x, h::GRIP, 1.1);
            mul(&mut x, h::DRAG, 0.8);
        }
        2 => {
            mul(&mut x, h::ACCEL, 1.35);
            mul(&mut x, h::GRIP, 0.92);
            x.set(h::GRIP_SLIDE, 0.72);
            x.set(h::GRIP_BIAS, std.get(h::GRIP_BIAS) + 0.04);
            x.set(h::STEERING, 48.0);
            x.set(h::CENTRE_Z, std.get(h::CENTRE_Z).min(-0.2));
            x.set_drive("R");
        }
        3 => {
            mul(&mut x, h::GRIP, 1.35);
            mul(&mut x, h::BRAKES, 1.4);
            x.set(h::GRIP_SLIDE, std.get(h::GRIP_SLIDE).max(0.95));
            x.set(h::CENTRE_Z, std.get(h::CENTRE_Z) - 0.12);
            x.set(h::ANTI_DIVE, 0.5);
        }
        4 => {
            mul(&mut x, h::GRIP, 1.2);
            x.set(h::SUSP_DOWN, std.get(h::SUSP_DOWN) - 0.12);
            x.set(h::SPRING, (std.get(h::SPRING) * 0.85).max(0.5));
            x.set(h::CENTRE_Z, std.get(h::CENTRE_Z) - 0.2);
            x.set_drive("4");
            x.set_flag(h::OFFROAD, true);
        }
        5 => {
            x.set(h::SUSP_DOWN, (std.get(h::SUSP_DOWN) + 0.1).min(std.get(h::SUSP_UP) - 0.05));
            mul(&mut x, h::SPRING, 1.5);
            mul(&mut x, h::DAMPING, 1.3);
            x.set(h::CENTRE_Z, std.get(h::CENTRE_Z) - 0.1);
        }
        _ => {}
    }
    x
}

pub const GROUPS: [(&str, &[Slider]); 6] = [("Engine", &ENGINE), ("Grip", &GRIP), ("Steering and brakes", &CONTROL), ("Suspension", &SUSPENSION), ("Body", &BODY), ("More", &FINE)];

impl Slider {
    /// Trucks and boats go past what suits a car.
    pub fn bounds(&self, usual: f32, now: f32) -> (f32, f32) {
        (self.range.0.min(usual).min(now), self.range.1.max(usual).max(now))
    }

    pub fn set(&self, x: &mut Handling, std: &Handling, v: f32) {
        x.set(self.col, v);
        // the wheels can't hang above where they're pushed up to
        if [h::SUSP_UP, h::SUSP_DOWN].contains(&self.col) && std.get(h::SUSP_UP) > std.get(h::SUSP_DOWN) && x.get(h::SUSP_UP) < x.get(h::SUSP_DOWN) + 0.05 {
            x.set(h::SUSP_UP, x.get(h::SUSP_DOWN) + 0.05);
        }
    }

    /// One press along: about an eightieth of the way.
    pub fn nudge(&self, x: &mut Handling, std: &Handling, up: bool) {
        let (now, usual) = (x.get(self.col), std.get(self.col));
        let (lo, hi) = self.bounds(usual, now);
        let by = (((hi - lo) / 80.0 / self.step).round().max(1.0) * self.step) * if up { 1.0 } else { -1.0 };
        let mut v = ((now + by) / self.step).round() * self.step;
        // stop at the standard value on the way past
        if (now < usual && v > usual) || (now > usual && v < usual) {
            v = usual;
        }
        self.set(x, std, v.clamp(lo, hi));
    }

    pub fn text(&self, v: f32) -> String {
        let n = if self.step >= 1.0 { format!("{v:.0}") } else if self.step >= 0.1 { format!("{v:.1}") } else { format!("{v:.2}") };
        match self.unit {
            "" | "°" => n,
            "x" => n + "x",
            u => format!("{n} {u}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nudging_reaches_both_ends_and_stays_safe() {
        let Some(root) = crate::GameInstall::guess() else { return };
        let std = &h::stock(std::path::Path::new(&root))["INFERNUS"];
        for s in GROUPS.iter().flat_map(|g| g.1) {
            let (lo, hi) = s.bounds(std.get(s.col), std.get(s.col));
            for (up, end) in [(true, hi), (false, lo)] {
                let mut x = std.clone();
                let mut passed = true;
                for _ in 0..200 {
                    s.nudge(&mut x, std, up);
                    passed &= x.get(h::SUSP_UP) > x.get(h::SUSP_DOWN);
                }
                assert!(passed && ((x.get(s.col) - end).abs() < 0.011 || s.col == h::SUSP_UP), "{} {} {end}", s.name, x.get(s.col));
                for _ in 0..200 {
                    s.nudge(&mut x, std, !up);
                }
            }
            let mut x = std.clone();
            let up = std.get(s.col) < hi;
            s.nudge(&mut x, std, up);
            s.nudge(&mut x, std, !up);
            assert!((x.get(s.col) - std.get(s.col)).abs() <= s.step, "{}", s.name);
        }
    }
}
