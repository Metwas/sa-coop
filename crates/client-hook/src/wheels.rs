//! Wheel colours, sizes, and our own wheels.
//!
//! Colours: San Andreas has none, and a wheel model's materials are
//! shared by every car using it, so the colour is applied only while that one
//! car is drawn: CAutomobile::Render is wrapped to tint its wheel materials,
//! draw, then put the original colours back.

use crate::mem::{read, write};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

/// CAutomobile::Render, and the vtables (car, plus three car subclasses) that use it at slot 18.
const AUTOMOBILE_RENDER: usize = 0x006A_2B10;
/// ... then the same for bikes, which have their own.
const BIKE_RENDER: usize = 0x006B_DE20;
const VTABLES: [usize; 6] = [0x0087_1120, 0x0087_17D8, 0x0087_1AE8, 0x0087_1C28, 0x0087_1360, 0x0087_1528];
const FIRST_BIKE: usize = 4;
/// CBike::m_apNodes; front wheel 4, back wheel 5.
const BIKE_NODES: usize = 0x5A0;
/// CVehicle::AddReplacementUpgrade(model, node) and RemoveReplacementUpgrade(node)
const REPLACE_NODE: usize = 0x006D_3830;
const RESTORE_NODE: usize = 0x006D_39E0;
const RENDER_SLOT: usize = 18 * 4;
/// CAutomobile::m_aCarNodes; wheel nodes RF, RM, RB, LF, LM, LB = 2..=7.
const CAR_NODES: usize = 0x648;
/// CVehicleModelInfo::ms_vehicleColourTable: RwRGBA[128]
const COLOUR_TABLE: usize = 0x00B4_E480;
/// RpGeometry flag: use the material colour when drawing.
const GEOM_MODULATE_MATERIAL_COLOUR: u32 = 0x40;

/// (vehicle pointer, RGBA) for cars with coloured wheels, refreshed every frame.
static TINTS: Mutex<Vec<(usize, u32)>> = Mutex::new(Vec::new());

const PRERENDER_SLOT: usize = 17 * 4;
/// CModelInfo::ms_modelInfoPtrs; a vehicle's wheel size is at +0x40
const MODEL_INFO: usize = 0x00A9_B0C8;
/// CBaseModelInfo::SetupVehicleUpgradeFlags(name): marks a model as a part
const SETUP_UPGRADE: usize = 0x004C_4570;
const FRAME_CHANGED: usize = 0x007F_0910;
/// CVehicle: 0x100000 = grips off-road, as in its handling (+0xD0)
const VEH_FLAGS: usize = 0x38C;
const VEH_HANDLING: usize = 0x384;
const GRIPS_OFFROAD: u32 = 0x10_0000;

/// How a car's wheels sit.
#[derive(Clone, Copy, PartialEq, Default)]
pub struct Fit {
    /// per cent bigger, per cent wider, cm further out
    pub by: [i8; 3],
    pub offroad: bool,
    /// a motorbike with wheels of ours, which are made a metre across
    pub replaced: bool,
}

static FITS: Mutex<Vec<(usize, Fit)>> = Mutex::new(Vec::new());
/// Wheels that are further out than usual: frame, usual place, where we put it.
static MOVED: Mutex<Vec<(usize, f32, f32)>> = Mutex::new(Vec::new());
/// Bikes drawn higher than usual: frame, usual place, where we put it.
static LIFTED: Mutex<Vec<(usize, [f32; 3], [f32; 3])>> = Mutex::new(Vec::new());
static PRERENDER: [AtomicUsize; 6] = [const { AtomicUsize::new(0) }; 6];

/// CModelInfo::AddAtomicModel(id): hands out the next of its 14000 records,
/// all of which the game itself uses. { count, records of 32 bytes }
const ADD_ATOMIC: usize = 0x004C_6620;
const ATOMIC_STORE: usize = 0x00AA_E950;
const ATOMIC_ROOM: usize = 14_000;
const ATOMIC_SIZE: usize = 32;
const SPARE_ROOM: usize = 256;

/// The same, with some more records for when those run out.
extern "C" fn add_atomic(id: i32) -> usize {
    #[repr(align(16))]
    struct Spare([u8; ATOMIC_SIZE * SPARE_ROOM]);
    static mut SPARE: Spare = Spare([0; ATOMIC_SIZE * SPARE_ROOM]);
    static USED: AtomicUsize = AtomicUsize::new(0);
    static BLANK: std::sync::OnceLock<[u8; ATOMIC_SIZE]> = std::sync::OnceLock::new();
    unsafe {
        // an unused record, as the game sets them up
        let blank = BLANK.get_or_init(|| read(ATOMIC_STORE + 4 + (ATOMIC_ROOM - 1) * ATOMIC_SIZE));
        let n = read::<u32>(ATOMIC_STORE) as usize;
        let record = if n < ATOMIC_ROOM {
            write(ATOMIC_STORE, n as u32 + 1);
            ATOMIC_STORE + 4 + n * ATOMIC_SIZE
        } else {
            let k = USED.fetch_add(1, Ordering::Relaxed).min(SPARE_ROOM - 1);
            let at = (&raw mut SPARE) as usize + k * ATOMIC_SIZE;
            write(at, *blank);
            at
        };
        let init: extern "thiscall" fn(usize) = std::mem::transmute(read::<usize>(read::<usize>(record) + 0x18));
        init(record);
        write(MODEL_INFO + id as usize * 4, record);
        record
    }
}

/// Whether the game has this part (ours need the launcher to have set them up).
pub fn available(id: u16) -> bool {
    !gamedata::wheels::is_ours(id) || unsafe { read::<usize>(MODEL_INFO + id as usize * 4) != 0 }
}

/// Tell the game our wheels are wheels. Once it's loaded its models.
pub fn register() {
    let mut n = 0;
    for id in gamedata::wheels::ids().filter(|id| available(*id)) {
        let Ok(name) = std::ffi::CString::new(gamedata::wheels::name(id)) else { continue };
        unsafe {
            let f: extern "thiscall" fn(usize, *const i8) = std::mem::transmute(SETUP_UPGRADE);
            f(read(MODEL_INFO + id as usize * 4), name.as_ptr().cast());
        }
        n += 1;
    }
    crate::log!("{n} new wheels");
}

pub fn is_bike(veh: usize) -> bool {
    VTABLES[FIRST_BIKE..].contains(&unsafe { read::<usize>(veh) })
}

unsafe fn wheel_frames(veh: usize) -> Vec<usize> {
    let (nodes, which) = if is_bike(veh) { (BIKE_NODES, 4..=5) } else { (CAR_NODES, 2..=7) };
    which.map(|n| read::<usize>(veh + nodes + n * 4)).filter(|f| ok_ptr(*f)).collect()
}

/// Put wheels (already loaded) on a motorbike; the game only knows how for cars.
pub unsafe fn fit_bike(veh: usize, id: Option<u16>) {
    if wheel_frames(veh).len() != 2 {
        return;
    }
    for node in [4usize, 5] {
        match id {
            Some(id) => {
                let f: extern "thiscall" fn(usize, usize, usize) = std::mem::transmute(REPLACE_NODE);
                f(veh, id as usize, node);
            }
            None => {
                let f: extern "thiscall" fn(usize, usize) = std::mem::transmute(RESTORE_NODE);
                f(veh, node);
            }
        }
    }
}

/// A motorbike's: the game has just turned them, at their usual size.
unsafe fn sit_bike(veh: usize, fit: Fit, info: usize, root: usize) {
    let (big, wide) = (1.0 + fit.by[0] as f32 / 100.0, 1.0 + fit.by[1] as f32 / 100.0);
    let mut lift = 0.0f32;
    for (i, frame) in wheel_frames(veh).into_iter().enumerate() {
        let size = read::<f32>(info + 0x40 + i * 4).clamp(0.1, 3.0);
        let (mut round, mut across) = (big, wide);
        if fit.replaced {
            round *= size;
            across *= size * if i == 1 { gamedata::wheels::REAR_WIDER } else { 1.0 };
        }
        lift = lift.max((big - 1.0) * size * 0.5);
        if big < 1.0 {
            lift = (big - 1.0) * size * 0.5;
        }
        for (row, by) in [(0, across), (0x10, round), (0x20, round)] {
            for k in 0..3 {
                let at = frame + 0x10 + row + k * 4;
                write(at, read::<f32>(at) * by);
            }
        }
    }
    // Up off the bigger wheels. The bike leans, so go by where it's drawn now.
    let m = root + 0x10;
    if let Ok(mut lifted) = LIFTED.try_lock() {
        let now: [f32; 3] = read(m + 0x30);
        let usual = match lifted.iter().find(|l| l.0 == root) {
            Some((_, usual, put)) if *put == now => *usual,
            _ => now,
        };
        lifted.retain(|l| l.0 != root);
        let up: [f32; 3] = read(m + 0x20);
        let put: [f32; 3] = std::array::from_fn(|i| usual[i] + up[i] * lift);
        write(m + 0x30, put);
        if put != usual {
            lifted.push((root, usual, put));
        }
        lifted.truncate(64);
    }
    let changed: extern "C" fn(usize) -> i32 = std::mem::transmute(FRAME_CHANGED);
    changed(root);
}

pub fn set_fits(mut list: Vec<(usize, Fit)>) {
    let Ok(mut f) = FITS.try_lock() else { return };
    // one last go for those put back to standard
    let gone: Vec<_> = f.iter().filter(|(p, old)| *old != Fit::default() && !list.iter().any(|l| l.0 == *p)).map(|(p, _)| (*p, Fit::default())).collect();
    list.extend(gone);
    *f = list;
    if f.is_empty() {
        if let Ok(mut m) = MOVED.try_lock() {
            m.clear();
        }
    }
}

extern "thiscall" fn hk_prerender(this: usize) {
    unsafe {
        let table: usize = read(this);
        let Some(i) = VTABLES.iter().position(|v| *v == table) else { return };
        let orig: extern "thiscall" fn(usize) = std::mem::transmute(PRERENDER[i].load(Ordering::Relaxed));
        orig(this);
        let fit = FITS.try_lock().ok().and_then(|f| f.iter().find(|f| f.0 == this).map(|f| f.1));
        if let Some(fit) = fit {
            sit(this, fit);
        }
    }
}

/// The game has just placed the wheels for this frame: adjust them.
unsafe fn sit(veh: usize, fit: Fit) {
    let model = read::<u16>(veh + crate::game::ENT_MODEL) as usize;
    let info: usize = read(MODEL_INFO + model * 4);
    let (clump, placed): (usize, usize) = (read(veh + 0x18), read(veh + 0x14));
    if !ok_ptr(info) || !ok_ptr(clump) || !ok_ptr(placed) {
        return;
    }
    let root: usize = read(clump + 4);
    if !ok_ptr(root) {
        return;
    }
    let flags: u32 = read(veh + VEH_FLAGS);
    let handling: usize = read(veh + VEH_HANDLING);
    let usual = ok_ptr(handling) && read::<u32>(handling + 0xD0) & GRIPS_OFFROAD != 0;
    let want = if fit.offroad || usual { flags | GRIPS_OFFROAD } else { flags & !GRIPS_OFFROAD };
    if want != flags {
        write(veh + VEH_FLAGS, want);
    }
    if is_bike(veh) {
        return sit_bike(veh, fit, info, root);
    }
    let (big, wide, out) = (1.0 + fit.by[0] as f32 / 100.0, 1.0 + fit.by[1] as f32 / 100.0, fit.by[2] as f32 / 100.0);
    let Ok(mut moved) = MOVED.try_lock() else { return };
    for frame in wheel_frames(veh) {
        // rows: across the wheel, then round it, then where it is
        let m = frame + 0x10;
        for (row, by) in [(0, wide), (0x10, big), (0x20, big)] {
            for i in 0..3 {
                // (the rows are where each of the wheel's own axes points)
                let at = m + row + i * 4;
                write(at, read::<f32>(at) * by);
            }
        }
        // the game leaves this one as it was: start from where it belongs
        let now: f32 = read(m + 0x30);
        let x = match moved.iter().find(|w| w.0 == frame) {
            Some((_, usual, put)) if *put == now => *usual,
            _ => now,
        };
        moved.retain(|w| w.0 != frame);
        let put = x + (out + (wide - 1.0) * 0.06) * x.signum();
        write(m + 0x30, put);
        if put != x {
            moved.push((frame, x, put));
        }
    }
    // a bigger wheel lifts the car
    let lift = (big - 1.0) * read::<f32>(info + 0x40).clamp(0.0, 3.0) * 0.5;
    for i in 0..3 {
        write(root + 0x10 + 0x30 + i * 4, read::<f32>(placed + 0x30 + i * 4) + read::<f32>(placed + 0x20 + i * 4) * lift);
    }
    let changed: extern "C" fn(usize) -> i32 = std::mem::transmute(FRAME_CHANGED);
    changed(root);
}

/// Patch the render slots. Only touches slots that still hold the stock function.
pub fn install() -> bool {
    let mut n = 0;
    unsafe {
        // mov eax,[store]; push esi
        if read::<[u8; 6]>(ADD_ATOMIC) == [0xA1, 0x50, 0xE9, 0xAA, 0x00, 0x56] {
            std::mem::forget(crate::mem::Detour::new(ADD_ATOMIC, add_atomic as extern "C" fn(i32) -> usize as usize));
        }
        for vt in VTABLES {
            let slot = vt + RENDER_SLOT;
            let bike = VTABLES[FIRST_BIKE..].contains(&vt);
            if read::<u32>(slot) as usize == if bike { BIKE_RENDER } else { AUTOMOBILE_RENDER } {
                crate::mem::patch(slot, &(hk_render as extern "thiscall" fn(usize) as usize as u32).to_le_bytes());
                n += 1;
                let i = VTABLES.iter().position(|v| *v == vt).unwrap_or(0);
                let pre = vt + PRERENDER_SLOT;
                PRERENDER[i].store(read::<u32>(pre) as usize, Ordering::Relaxed);
                crate::mem::patch(pre, &(hk_prerender as extern "thiscall" fn(usize) as usize as u32).to_le_bytes());
            }
        }
    }
    n > 0
}

/// Game palette colour as RGBA bytes packed little-endian (RwRGBA layout).
pub fn palette(index: u8) -> u32 {
    unsafe { read::<u32>(COLOUR_TABLE + (index.min(127) as usize) * 4) | 0xFF00_0000 }
}

pub fn set_tints(list: Vec<(usize, u32)>) {
    if let Ok(mut t) = TINTS.try_lock() {
        *t = list;
    }
}

extern "thiscall" fn hk_render(this: usize) {
    let orig: extern "thiscall" fn(usize) = unsafe { std::mem::transmute(if is_bike(this) { BIKE_RENDER } else { AUTOMOBILE_RENDER }) };
    let tint = TINTS.try_lock().ok().and_then(|t| t.iter().find(|(p, _)| *p == this).map(|(_, c)| *c));
    let Some(colour) = tint else {
        orig(this);
        return;
    };
    let saved = unsafe { tint_wheels(this, colour) };
    orig(this);
    unsafe { restore(&saved) };
}

enum Saved {
    GeomFlags(usize, u32),
    MatColour(usize, u32),
}

fn ok_ptr(p: usize) -> bool {
    (0x10000..0x8000_0000).contains(&p)
}

/// Atomics hanging off a frame and its children (two levels).
unsafe fn atomics(frame: usize, depth: u32, out: &mut Vec<usize>) {
    if !ok_ptr(frame) || depth > 2 || out.len() > 16 {
        return;
    }
    // RwFrame.objectList (RwLinkList) at 0x90; links are RwObjectHasFrame.lFrame (+8)
    let head = frame + 0x90;
    let mut link: usize = read(head);
    let mut guard = 0;
    while link != head && ok_ptr(link) && guard < 16 {
        let obj = link - 8;
        if read::<u8>(obj) == 1 {
            out.push(obj); // rpATOMIC
        }
        link = read(link);
        guard += 1;
    }
    let mut child: usize = read(frame + 0x98);
    let mut guard = 0;
    while ok_ptr(child) && guard < 8 {
        atomics(child, depth + 1, out);
        child = read(child + 0x9C);
        guard += 1;
    }
}

unsafe fn tint_wheels(veh: usize, colour: u32) -> Vec<Saved> {
    let mut saved = vec![];
    let mut list = vec![];
    for frame in wheel_frames(veh) {
        atomics(frame, 0, &mut list);
    }
    for atomic in list {
        let geom: usize = read(atomic + 0x18);
        if !ok_ptr(geom) {
            continue;
        }
        let flags: u32 = read(geom + 8);
        saved.push(Saved::GeomFlags(geom, flags));
        write(geom + 8, flags | GEOM_MODULATE_MATERIAL_COLOUR);
        let mats: usize = read(geom + 0x20);
        let n: i32 = read(geom + 0x24);
        if !ok_ptr(mats) || !(1..=32).contains(&n) {
            continue;
        }
        for i in 0..n as usize {
            let m: usize = read(mats + i * 4);
            if !ok_ptr(m) {
                continue;
            }
            let [r, g, b, _] = read::<[u8; 4]>(m + 4);
            if [r, g, b] == gamedata::wheels::RUBBER {
                continue;
            }
            saved.push(Saved::MatColour(m, read(m + 4)));
            write(m + 4, colour);
        }
    }
    saved
}

unsafe fn restore(saved: &[Saved]) {
    // reverse order: shared geometry/materials end up exactly as found
    for s in saved.iter().rev() {
        match *s {
            Saved::GeomFlags(g, f) => write(g + 8, f),
            Saved::MatColour(m, c) => write(m + 4, c),
        }
    }
}
