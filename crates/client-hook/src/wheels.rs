//! Wheel colours. San Andreas has none, and a wheel model's materials are
//! shared by every car using it, so the colour is applied only while that one
//! car is drawn: CAutomobile::Render is wrapped to tint its wheel materials,
//! draw, then put the original colours back.

use crate::mem::{read, write};
use std::sync::Mutex;

/// CAutomobile::Render, and the vtables (car, plus three car subclasses) that use it at slot 18.
const AUTOMOBILE_RENDER: usize = 0x006A_2B10;
const VTABLES: [usize; 4] = [0x0087_1120, 0x0087_17D8, 0x0087_1AE8, 0x0087_1C28];
const RENDER_SLOT: usize = 18 * 4;
/// CAutomobile::m_aCarNodes; wheel nodes RF, RM, RB, LF, LM, LB = 2..=7.
const CAR_NODES: usize = 0x648;
/// CVehicleModelInfo::ms_vehicleColourTable: RwRGBA[128]
const COLOUR_TABLE: usize = 0x00B4_E480;
/// RpGeometry flag: use the material colour when drawing.
const GEOM_MODULATE_MATERIAL_COLOUR: u32 = 0x40;

/// (vehicle pointer, RGBA) for cars with coloured wheels, refreshed every frame.
static TINTS: Mutex<Vec<(usize, u32)>> = Mutex::new(Vec::new());

/// Patch the render slots. Only touches slots that still hold the stock function.
pub fn install() -> bool {
    let mut n = 0;
    unsafe {
        for vt in VTABLES {
            let slot = vt + RENDER_SLOT;
            if read::<u32>(slot) as usize == AUTOMOBILE_RENDER {
                crate::mem::patch(slot, &(hk_render as extern "thiscall" fn(usize) as usize as u32).to_le_bytes());
                n += 1;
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
    let orig: extern "thiscall" fn(usize) = unsafe { std::mem::transmute(AUTOMOBILE_RENDER) };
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
    for node in 2..=7 {
        atomics(read(veh + CAR_NODES + node * 4), 0, &mut list);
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
