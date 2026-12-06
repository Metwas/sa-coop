//! Custom engine sounds (see `gamedata::sounds`): once the game has read its
//! list of sound banks, add ours to the end and point the vehicles at them.

use crate::mem::{patch, read, redirect_call, write};
use std::ffi::{c_char, CStr};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;

/// In CAEBankLoader's start-up: call LoadSFXPakLookupFile, the last of the lists.
const CALL_LOAD_PAKS: usize = 0x004E_090E;
const LOAD_PAKS: usize = 0x004D_FC70;
/// CdStreamOpen(path, 0): a number to add to sector numbers
const CD_STREAM_OPEN: usize = 0x0040_67B0;
/// The game's own allocator: it frees these lists when it quits.
const GAME_MALLOC: usize = 0x0082_119A;
/// 36 bytes a vehicle from model 400; banks at +2 (player) and +4 (dummy)
const AUDIO_TABLE: usize = 0x0086_0AF0;

// CAEBankLoader
const BANKS: usize = 0x04; // -> { u8 pak, pad, u32 offset, u32 length }
const BANK_COUNT: usize = 0x0E;
const PAK_COUNT: usize = 0x10;
const STREAMS: usize = 0x20; // -> a stream per pak

const PAK: &CStr = c"SA-COOP\\SOUNDS.PAK";

static ORIG: AtomicUsize = AtomicUsize::new(0);
static LIST: OnceLock<Vec<gamedata::sounds::Entry>> = OnceLock::new();

type Load = extern "thiscall" fn(usize) -> u8;

pub fn install(root: &Path) {
    let Ok(json) = std::fs::read(root.join(gamedata::sounds::LIST)) else { return };
    let Ok(list) = serde_json::from_slice::<Vec<gamedata::sounds::Entry>>(&json) else {
        crate::log!("vehicle sounds: the list can't be read");
        return;
    };
    let Ok(size) = std::fs::metadata(root.join(gamedata::sounds::PAK)).map(|m| m.len()) else { return };
    let fits = |b: &Option<(u32, u32)>| b.is_none_or(|(o, n)| o as u64 + n as u64 <= size);
    if list.is_empty() || !list.iter().all(|e| (400..=611).contains(&e.model) && fits(&e.player) && fits(&e.dummy)) {
        return;
    }
    unsafe {
        let target = (CALL_LOAD_PAKS as isize + 5 + read::<i32>(CALL_LOAD_PAKS + 1) as isize) as usize;
        if read::<u8>(CALL_LOAD_PAKS) != 0xE8 || target != LOAD_PAKS {
            crate::log!("vehicle sounds: the game's code isn't as expected; not loading them");
            return;
        }
        let _ = LIST.set(list);
        if let Some(orig) = redirect_call(CALL_LOAD_PAKS, hk_load as Load as usize) {
            ORIG.store(orig, Ordering::Relaxed);
        }
    }
}

extern "thiscall" fn hk_load(this: usize) -> u8 {
    unsafe {
        let orig: Load = std::mem::transmute(ORIG.load(Ordering::Relaxed));
        let ok = orig(this);
        if ok != 0 {
            add(this);
        }
        ok
    }
}

/// A longer copy of one of the game's lists.
unsafe fn grown(field: usize, bytes: usize, extra: usize) -> Option<usize> {
    let malloc: extern "C" fn(usize) -> usize = std::mem::transmute(GAME_MALLOC);
    let old: usize = read(field);
    let new = malloc(bytes + extra);
    if old == 0 || new == 0 {
        return None;
    }
    std::ptr::copy_nonoverlapping(old as *const u8, new as *mut u8, bytes);
    Some(new)
}

unsafe fn add(this: usize) {
    let Some(list) = LIST.get() else { return };
    let banks = read::<i16>(this + BANK_COUNT) as usize;
    let paks = read::<i16>(this + PAK_COUNT) as usize;
    if !(1..2000).contains(&banks) || !(1..32).contains(&paks) {
        crate::log!("vehicle sounds: unexpected lists ({banks} banks, {paks} paks)");
        return;
    }
    let open: extern "C" fn(*const c_char, i32) -> i32 = std::mem::transmute(CD_STREAM_OPEN);
    let stream = open(PAK.as_ptr(), 0);
    if stream == 0 {
        crate::log!("vehicle sounds: the game couldn't open them");
        return;
    }
    let new = list.iter().flat_map(|e| [e.player, e.dummy]).flatten().count();
    let (Some(bank_list), Some(streams)) = (grown(this + BANKS, banks * 12, new * 12), grown(this + STREAMS, paks * 4, 4)) else { return };
    write(streams + paks * 4, stream);
    let mut n = banks;
    let mut place = |bank: Option<(u32, u32)>, setting: usize| {
        let Some((offset, len)) = bank else { return };
        let b = bank_list + n * 12;
        write::<u32>(b, paks as u32);
        write::<u32>(b + 4, offset);
        write::<u32>(b + 8, len);
        patch(setting, &(n as i16).to_le_bytes());
        n += 1;
    };
    for e in list {
        let settings = AUDIO_TABLE + (e.model as usize - 400) * 36;
        place(e.player, settings + 2);
        place(e.dummy, settings + 4);
    }
    write(this + BANKS, bank_list);
    write(this + BANK_COUNT, n as i16);
    write(this + STREAMS, streams);
    write(this + PAK_COUNT, paks as i16 + 1);
    crate::log!("vehicle sounds: {} vehicles, {new} banks", list.len());
}
