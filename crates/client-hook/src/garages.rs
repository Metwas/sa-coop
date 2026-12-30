//! Garage doors: each game runs its garages by where its own player is. When
//! another player's game opens or closes one, ours moves with it instead.

use crate::mem::{self, read, write};
use protocol::{Vec3, GARAGES};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};

/// CGarages::aGarages, 0xD8 each: +0x28 left, right, front and back (f32), +0x38
/// how far open the door is (0..1), +0x4C type (u8), +0x4D what it's doing.
const ARRAY: usize = 0x0096_C048;
const SIZE: usize = 0xD8;
const DOOR: usize = 0x38;
const TYPE: usize = 0x4C;
const STATE: usize = 0x4D;
/// Where CGarages::Update has each one updated.
const CALL_UPDATE: usize = 0x0044_C910;
const FN_UPDATE: usize = 0x0044_AA50;
/// Move the door a bit further open or closed.
const FN_OPEN_MORE: usize = 0x0044_A660;
const FN_CLOSE_MORE: usize = 0x0044_A750;

const CLOSING: u8 = 2;
const OPENING: u8 = 3;
const CLOSED: u8 = 0;
const OPEN: u8 = 1;

/// Bomb shops and spray shops stand open; the others are shut.
fn usually_open(kind: u8) -> bool {
    (2..=5).contains(&kind)
}

/// What another player's game says: 0 nothing, 1 closed, 2 open.
static THEIRS: [AtomicU8; GARAGES] = [const { AtomicU8::new(0) }; GARAGES];
/// Followed on the last frame.
static WAS: [AtomicBool; GARAGES] = [const { AtomicBool::new(false) }; GARAGES];
static UPDATE: AtomicUsize = AtomicUsize::new(0);
static ON: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy)]
pub struct Garage {
    pub index: u8,
    pub open: bool,
    /// something's going on: it's not as it usually is
    pub busy: bool,
    /// a mission's script opens and closes it, whoever's near
    pub scripted: bool,
}

/// The garages within `r` metres of `p` (across the ground).
pub fn near(p: Vec3, r: f32) -> Vec<Garage> {
    if !ON.load(Ordering::Relaxed) {
        return vec![];
    }
    (0..GARAGES)
        .filter_map(|i| unsafe {
            let g = ARRAY + i * SIZE;
            let kind: u8 = read(g + TYPE);
            if kind == 0 {
                return None;
            }
            let side: [f32; 4] = read(g + 0x28);
            let pos = Vec3::new((side[0] + side[1]) / 2.0, (side[2] + side[3]) / 2.0, p.z);
            let state: u8 = read(g + STATE);
            let open = state != CLOSED && state != CLOSING;
            let usual = usually_open(kind);
            let busy = open != usual || read::<f32>(g + DOOR) != if usual { 1.0 } else { 0.0 };
            let scripted = matches!(kind, 1 | 11 | 14 | 15 | 19..=23 | 33..=35);
            (pos.distance(p) < r).then_some(Garage { index: i as u8, open, busy, scripted })
        })
        .collect()
}

/// None: our own game runs it.
pub fn follow(index: u8, open: Option<bool>) {
    if let Some(t) = THEIRS.get(index as usize) {
        t.store(open.map_or(0, |o| 1 + o as u8), Ordering::Relaxed);
    }
}

extern "thiscall" fn hk_update(g: usize, index: u32) {
    type Fn = extern "thiscall" fn(usize, u32);
    type Move = extern "thiscall" fn(usize) -> u8;
    unsafe {
        let theirs = THEIRS.get(index as usize).map_or(0, |t| t.load(Ordering::Relaxed));
        let followed = WAS.get(index as usize).is_some_and(|w| w.swap(theirs != 0, Ordering::Relaxed));
        if theirs == 0 {
            if followed {
                // Back to how it usually is. Straight to the end if the door's
                // there: a spray shop would go on to respray our car.
                let at: f32 = read(g + DOOR);
                let state = match usually_open(read(g + TYPE)) {
                    true if at == 1.0 => OPEN,
                    true => OPENING,
                    false if at == 0.0 => CLOSED,
                    false => CLOSING,
                };
                write::<u8>(g + STATE, state);
            }
            let f: Fn = std::mem::transmute(UPDATE.load(Ordering::Relaxed));
            return f(g, index);
        }
        // Never quite open or closed: scripts of ours that look (the mod shop's)
        // would think it's us in there.
        let (state, at, step) = if theirs == 2 { (OPENING, 1.0, FN_OPEN_MORE) } else { (CLOSING, 0.0, FN_CLOSE_MORE) };
        write::<u8>(g + STATE, state);
        if read::<f32>(g + DOOR) != at {
            let f: Move = std::mem::transmute(step);
            f(g);
        }
    }
}

pub fn install() {
    unsafe {
        let to = (CALL_UPDATE as isize + 5 + read::<i32>(CALL_UPDATE + 1) as isize) as usize;
        // both door functions begin by reading the time step
        let door = |f: usize| read::<u8>(f) == 0xD9 && read::<u8>(f + 1) == 0x05;
        if read::<u8>(CALL_UPDATE) != 0xE8 || to != FN_UPDATE || !door(FN_OPEN_MORE) || !door(FN_CLOSE_MORE) {
            crate::log!("garages: not where expected; doors aren't shared");
            return;
        }
        UPDATE.store(to, Ordering::Relaxed);
        mem::redirect_call(CALL_UPDATE, hk_update as extern "thiscall" fn(usize, u32) as usize);
        ON.store(true, Ordering::Relaxed);
    }
}
