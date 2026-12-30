//! In-game client, injected into gta_sa.exe (1.0 US).
//!
//! DllMain runs while the game's main thread is still suspended by the
//! injector, so hooks are installed before the game executes a single frame.

#![cfg(windows)]

mod crash;
mod game;
mod handling;
mod hud;
mod intro;
mod log;
mod mem;
mod net;
mod powers;
mod profiles;
mod menu;
mod sounds;
mod garages;
mod story;
mod swaps;
mod sync;
mod vehicle_mods;
mod wheels;

use protocol::Appearance;
use serde::Deserialize;
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows_sys::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxA, MB_ICONWARNING};

#[derive(Deserialize)]
struct ClientConfig {
    server: String,
    name: String,
    appearance: Appearance,
    /// frames a second at most; 0: no limit
    #[serde(default = "default_fps")]
    fps_limit: u32,
}

fn default_fps() -> u32 {
    60
}

static ORIG_GAME_PROCESS: AtomicUsize = AtomicUsize::new(0);
static PAD_DETOUR: OnceLock<mem::Detour> = OnceLock::new();
static CD_SYNC_DETOUR: OnceLock<mem::Detour> = OnceLock::new();
static OPEN_DETOUR: OnceLock<mem::Detour> = OnceLock::new();

unsafe fn c_str(p: usize) -> String {
    if p == 0 {
        return String::new();
    }
    std::ffi::CStr::from_ptr(p as *const std::ffi::c_char).to_string_lossy().into_owned()
}

/// CFileMgr::OpenFile with a safety net: the game never checks for failure
/// (a missing text file crashes it inside fread). If a relative open fails,
/// retry with the directory CFileMgr meant (its ms_path), and log why.
extern "C" fn hk_open_file(name: *const std::ffi::c_char, mode: *const std::ffi::c_char) -> *mut c_void {
    unsafe {
        let fopen: extern "C" fn(*const std::ffi::c_char, *const std::ffi::c_char) -> *mut c_void = std::mem::transmute(game::CRT_FOPEN);
        if let Some(ours) = handling::instead(&c_str(name as usize)) {
            let f = fopen(ours, mode);
            if !f.is_null() {
                crate::log!("custom handling in use");
                return f;
            }
        }
        let f = fopen(name, mode);
        if !f.is_null() {
            return f;
        }
        let err = windows_sys::Win32::Foundation::GetLastError();
        let n = c_str(name as usize);
        // The load and save screens try all eight saves: an empty slot is normal.
        if n.contains("\\GTASAsf") && c_str(mode as usize).starts_with('r') {
            return f;
        }
        let mut cwd = [0u16; 300];
        let len = windows_sys::Win32::System::Environment::GetCurrentDirectoryW(cwd.len() as u32, cwd.as_mut_ptr()) as usize;
        let cwd = String::from_utf16_lossy(&cwd[..len.min(cwd.len())]);
        let dir = c_str(game::FILEMGR_PATH);
        crate::log!("OpenFile('{n}', '{}') failed: error {err}; cwd '{cwd}', FileMgr dir '{dir}', root '{}'", c_str(mode as usize), c_str(game::FILEMGR_ROOT));
        if !n.contains(':') && !dir.is_empty() {
            let sep = if dir.ends_with('\\') { "" } else { "\\" };
            let full = std::ffi::CString::new(format!("{dir}{sep}{n}")).unwrap_or_default();
            let f2 = fopen(full.as_ptr(), mode);
            crate::log!("  retry '{}' -> {}", full.to_string_lossy(), if f2.is_null() { "failed" } else { "ok" });
            // another of the game's threads can change that directory just as
            // this one's about to use it: look where its files are kept
            if f2.is_null() && !n.contains(['\\', '/']) && c_str(mode as usize).starts_with('r') {
                for sub in ["DATA", "TEXT", "MODELS", "ANIM"] {
                    let full = std::ffi::CString::new(format!("{}{sub}\\{n}", c_str(game::FILEMGR_ROOT))).unwrap_or_default();
                    let f = fopen(full.as_ptr(), mode);
                    if !f.is_null() {
                        crate::log!("  found in {sub}");
                        return f;
                    }
                }
            }
            if !f2.is_null() || !n.to_ascii_uppercase().ends_with(".GXT") {
                return f2;
            }
            // Text file still missing: fall back to the English one rather than crash.
            let eng = std::ffi::CString::new(format!("{}TEXT\\AMERICAN.GXT", c_str(game::FILEMGR_ROOT))).unwrap_or_default();
            let f3 = fopen(eng.as_ptr(), mode);
            crate::log!("  fallback '{}' -> {}", eng.to_string_lossy(), if f3.is_null() { "failed" } else { "ok" });
            return f3;
        }
        f
    }
}

/// Race-free CdStreamSync. The game's version checks "read still pending",
/// then sets a wake-me flag and blocks on a semaphore; if the loader thread
/// finishes in between, the wake-up is lost and the game hangs forever
/// (every freeze we saw was parked here). Polling the pending count can't miss it.
extern "C" fn hk_cd_stream_sync(channel: i32) -> i32 {
    unsafe {
        if mem::read::<u32>(game::CD_STREAM_THREADED) != 0 {
            let info = mem::read::<usize>(game::CD_STREAM_INFO) + channel as usize * 0x30;
            let mut spins = 0u32;
            while std::ptr::read_volatile((info + 4) as *const u32) != 0 {
                windows_sys::Win32::System::Threading::Sleep(if spins < 50 { 0 } else { 1 });
                spins += 1;
            }
            mem::write::<u8>(info + 0x0E, 0);
            return mem::read::<i32>(info + 0x10);
        }
        let f: extern "C" fn(i32) -> i32 = std::mem::transmute(game::CD_STREAM_SYNC_BODY);
        f(channel)
    }
}
/// Set by the sync each frame: swallow the native enter-vehicle button.
pub static SWALLOW_ENTER: AtomicBool = AtomicBool::new(false);
pub static MENU_OPEN: AtomicBool = AtomicBool::new(false);
/// typing: the player stays still
pub static CHAT_OPEN: AtomicBool = AtomicBool::new(false);
static SYNC: Mutex<Option<sync::Sync>> = Mutex::new(None);
static FRAMES: AtomicUsize = AtomicUsize::new(0);
static PAD_CALLS: AtomicUsize = AtomicUsize::new(0);

static FPS_LIMIT: AtomicUsize = AtomicUsize::new(0);

/// The game's physics is made for 30 frames a second and goes wrong well above
/// 60: grip is worked out per frame, so cars skid as if the brakes were on.
fn limit_frame_rate() {
    static NEXT: Mutex<Option<Instant>> = Mutex::new(None);
    let limit = FPS_LIMIT.load(Ordering::Relaxed);
    if limit == 0 {
        return;
    }
    let step = Duration::from_secs_f64(1.0 / limit.clamp(25, 1000) as f64);
    let Ok(mut next) = NEXT.try_lock() else { return };
    let now = Instant::now();
    let due = next.unwrap_or(now);
    if due > now + step * 2 || due + step < now {
        *next = Some(now + step); // first frame, or running slow
        return;
    }
    // sleeping can overrun, so wait out the last bit awake
    while let Some(left) = due.checked_duration_since(Instant::now()).filter(|l| !l.is_zero()) {
        if left > Duration::from_millis(3) {
            std::thread::sleep(left - Duration::from_millis(2));
        } else {
            std::thread::yield_now();
        }
    }
    *next = Some(due + step);
}

/// Note the frame rate now and then, for the log.
fn log_frame_rate(n: usize) {
    static SINCE: Mutex<Option<(Instant, usize)>> = Mutex::new(None);
    let Ok(mut s) = SINCE.try_lock() else { return };
    let (t, from) = *s.get_or_insert((Instant::now(), n));
    let secs = t.elapsed().as_secs_f32();
    if secs > 60.0 {
        crate::log!("{:.0} frames a second", (n - from) as f32 / secs);
        *s = Some((Instant::now(), n));
    }
}

extern "C" fn hk_game_process() {
    limit_frame_rate();
    let n = FRAMES.fetch_add(1, Ordering::Relaxed);
    log_frame_rate(n);
    if n == 0 || n == 100 || n == 1000 {
        crate::log!("frame {n} (pad hook calls so far: {})", PAD_CALLS.load(Ordering::Relaxed));
    }
    handling::watch();
    let r = std::panic::catch_unwind(|| {
        if let Ok(mut g) = SYNC.try_lock() {
            if let Some(s) = g.as_mut() {
                s.frame();
            }
        }
    });
    if r.is_err() {
        crate::log!("panic in frame handler (continuing)");
    }
    let orig = ORIG_GAME_PROCESS.load(Ordering::Relaxed);
    if orig != 0 {
        let f: extern "C" fn() = unsafe { std::mem::transmute(orig) };
        f();
    }
}

extern "C" fn hk_update_pads() {
    let Some(d) = PAD_DETOUR.get() else { return };
    if PAD_CALLS.fetch_add(1, Ordering::Relaxed) == 0 {
        crate::log!("UpdatePads hook: first call");
    }
    unsafe {
        // the menu has its own keys; the rest still play the game
        static HIDING: AtomicBool = AtomicBool::new(false);
        let open = MENU_OPEN.load(Ordering::Relaxed);
        // (and one that closed it isn't the game's until it's let go)
        let hide = open || HIDING.load(Ordering::Relaxed) && game::menu_keys_down();
        HIDING.store(hide, Ordering::Relaxed);
        if hide {
            game::hide_menu_keys();
        }
        d.disable();
        let f: extern "C" fn() = std::mem::transmute(d.addr);
        f();
        d.enable();
        if hide {
            game::hide_menu_keys();
        }
        if CHAT_OPEN.load(Ordering::Relaxed) {
            game::freeze_player_input();
        } else if SWALLOW_ENTER.load(Ordering::Relaxed) {
            game::swallow_enter_button();
        }
    }
}

fn module_dir(hinst: *mut c_void) -> PathBuf {
    let mut buf = [0u16; 1024];
    let n = unsafe { GetModuleFileNameW(hinst, buf.as_mut_ptr(), buf.len() as u32) } as usize;
    let p = PathBuf::from(String::from_utf16_lossy(&buf[..n]));
    p.parent().map(|d| d.to_path_buf()).unwrap_or_default()
}

fn warn_box(text: &str) {
    let t = std::ffi::CString::new(text).unwrap_or_default();
    unsafe {
        MessageBoxA(std::ptr::null_mut(), t.as_ptr() as *const u8, b"SA Co-op\0".as_ptr(), MB_ICONWARNING);
    }
}

fn init(hinst: *mut c_void) {
    let dir = module_dir(hinst);
    log::init(&dir);
    crash::install();
    if wheels::install() {
        crate::log!("wheel colour hook installed");
    } else {
        crate::log!("car render function not as expected; wheel colours off");
    }
    crate::log!("SA Co-op client {} loaded from {}", env!("CARGO_PKG_VERSION"), dir.display());

    let version = unsafe { mem::read::<u32>(game::VERSION_CHECK_ADDR) };
    if version != game::VERSION_CHECK_VALUE {
        crate::log!("unsupported exe (version marker {version:#x}); not hooking");
        warn_box("SA Co-op needs gta_sa.exe version 1.0 US.\nThis exe is a different version, so multiplayer is disabled.\nDowngrade the game and try again.");
        return;
    }

    let cfg: ClientConfig = match std::fs::read_to_string(dir.join("client.json")).ok().and_then(|s| serde_json::from_str(&s).ok()) {
        Some(c) => c,
        None => {
            crate::log!("client.json missing or invalid");
            warn_box("SA Co-op: client.json missing. Start the game from the SA Co-op launcher.");
            return;
        }
    };

    unsafe {
        match mem::redirect_call(game::CALL_GAME_PROCESS, hk_game_process as extern "C" fn() as usize) {
            Some(orig) => ORIG_GAME_PROCESS.store(orig, Ordering::Relaxed),
            None => {
                crate::log!("CGame::Process call site not found; aborting");
                return;
            }
        }
        let _ = PAD_DETOUR.set(mem::Detour::new(game::FN_UPDATE_PADS, hk_update_pads as extern "C" fn() as usize));
        let ostub: [u8; 5] = mem::read(game::FILEMGR_OPEN_STUB);
        let otarget = (game::FILEMGR_OPEN_STUB as i64 + 5 + i32::from_le_bytes([ostub[1], ostub[2], ostub[3], ostub[4]]) as i64) as usize;
        if ostub[0] == 0xE9 && otarget == game::CRT_FOPEN {
            let _ = OPEN_DETOUR.set(mem::Detour::new(game::FILEMGR_OPEN_STUB, hk_open_file as extern "C" fn(*const std::ffi::c_char, *const std::ffi::c_char) -> *mut c_void as usize));
        }
        // Only patch if the stub is the expected `jmp 0x156CD80`.
        let stub: [u8; 5] = mem::read(game::CD_STREAM_SYNC_STUB);
        let target = (game::CD_STREAM_SYNC_STUB as i64 + 5 + i32::from_le_bytes([stub[1], stub[2], stub[3], stub[4]]) as i64) as usize;
        if stub[0] == 0xE9 && target == game::CD_STREAM_SYNC_BODY {
            let _ = CD_SYNC_DETOUR.set(mem::Detour::new(game::CD_STREAM_SYNC_STUB, hk_cd_stream_sync as extern "C" fn(i32) -> i32 as usize));
            crate::log!("patched CdStreamSync deadlock");
        } else {
            crate::log!("CdStreamSync stub not as expected ({stub:02x?}); not patched");
        }
    }

    FPS_LIMIT.store(cfg.fps_limit as usize, Ordering::Relaxed);
    crate::log!("frame limit: {}", cfg.fps_limit);
    intro::skip();
    story::install();
    garages::install();
    hud::install();
    handling::install(dir.join("handling.cfg"));
    vehicle_mods::install(&dir.join("vehicles.img"));
    if let Some(root) = dir.parent() {
        sounds::install(root);
        swaps::install(root);
    }

    let net = net::start(cfg.server.clone(), cfg.name.clone(), cfg.appearance.clone());
    *SYNC.lock().unwrap() = Some(sync::Sync::new(net, cfg.appearance, dir.parent().map(|p| p.to_path_buf()).unwrap_or_default()));
    crate::log!("hooks installed; server {}", cfg.server);
}

#[no_mangle]
#[allow(non_snake_case)]
pub extern "system" fn DllMain(hinst: *mut c_void, reason: u32, _reserved: *mut c_void) -> i32 {
    const DLL_PROCESS_ATTACH: u32 = 1;
    if reason == DLL_PROCESS_ATTACH {
        init(hinst);
    }
    1
}
