//! Custom handling (see `gamedata::handling`): the game reads our merged
//! handling.cfg in place of its own, again whenever the launcher changes it.

use crate::mem::read;
use std::ffi::{c_char, CStr};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

/// cHandlingDataMgr::LoadHandlingData, and the one there is
const LOAD: usize = 0x005B_D830;
const MANAGER: usize = 0x00C2_B9C8;
/// the game opens it from its DATA folder
const THEIRS: &str = "HANDLING.CFG";
const OURS: &CStr = c"..\\SA-COOP\\HANDLING.CFG";

static FILE: OnceLock<PathBuf> = OnceLock::new();

/// `file`: our merged handling.cfg, which may not be there yet.
pub fn install(file: PathBuf) {
    let _ = FILE.set(file);
}

/// The game's opening a file: what it should open first, if it's there.
pub fn instead(name: &str) -> Option<*const c_char> {
    (name.eq_ignore_ascii_case(THEIRS) && FILE.get()?.exists()).then_some(OURS.as_ptr())
}

/// Call every frame in the world, on the game's thread.
pub fn watch() {
    static SEEN: Mutex<Option<(Instant, Option<SystemTime>)>> = Mutex::new(None);
    let Ok(mut seen) = SEEN.try_lock() else { return };
    if seen.is_some_and(|s| s.0.elapsed() < Duration::from_millis(400)) {
        return;
    }
    let time = FILE.get().and_then(|f| f.metadata().ok()?.modified().ok());
    let before = seen.replace((Instant::now(), time));
    // (the first look: the game has just read it itself)
    if before.is_none_or(|b| b.1 == time) || time.is_none() {
        return;
    }
    unsafe {
        // sub esp,0FCh; push ebp
        if read::<[u8; 7]>(LOAD) != [0x81, 0xEC, 0xFC, 0, 0, 0, 0x55] {
            return;
        }
        let load: extern "thiscall" fn(usize) = std::mem::transmute(LOAD);
        load(MANAGER);
    }
    crate::log!("handling reloaded");
}
