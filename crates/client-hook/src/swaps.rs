//! Other mods (see `gamedata::mods`): when the game opens a file that a mod
//! replaces, it gets the mod's. Also loads any plugins the player has allowed.

use crate::mem::{patch, read};
use std::collections::HashMap;
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::OnceLock;
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress, LoadLibraryW};

/// Where the game keeps the Windows functions it uses.
const IMPORTS: std::ops::Range<usize> = 0x0085_8000..0x0085_8600;
const GENERIC_WRITE: u32 = 0x4000_0000;

type Open<C> = extern "system" fn(*const C, u32, u32, *const c_void, u32, u32, *mut c_void) -> isize;

struct Swap {
    /// the game folder, lower case, with a backslash at the end
    root: String,
    files: HashMap<String, Vec<u16>>,
    plugins: Vec<Vec<u16>>,
    full_path: extern "system" fn(*const u8, u32, *mut u8, *mut *mut u8) -> u32,
    open_wide: Open<u16>,
}

static SWAP: OnceLock<Swap> = OnceLock::new();
static ORIG: AtomicUsize = AtomicUsize::new(0);
static LOADED: AtomicBool = AtomicBool::new(false);

/// `root`: the game folder, which is also the current one.
pub fn install(root: &std::path::Path) {
    let Ok(json) = std::fs::read(root.join("sa-coop").join("swaps.json")) else { return };
    let Ok(list) = serde_json::from_slice::<gamedata::mods::Swaps>(&json) else {
        crate::log!("mods: the list can't be read");
        return;
    };
    let Ok(here) = std::env::current_dir() else { return };
    let wide = |p: PathBuf| -> Vec<u16> { p.as_os_str().encode_wide().chain([0]).collect() };
    unsafe {
        let kernel = GetModuleHandleA(c"kernel32.dll".as_ptr().cast());
        let find = |n: &std::ffi::CStr| GetProcAddress(kernel, n.as_ptr().cast()).map(|f| f as usize);
        let (Some(open), Some(open_wide), Some(full_path)) = (find(c"CreateFileA"), find(c"CreateFileW"), find(c"GetFullPathNameA")) else { return };
        let slots: Vec<usize> = IMPORTS.step_by(4).filter(|a| read::<usize>(*a) == open).collect();
        if slots.is_empty() {
            crate::log!("mods: can't find where the game opens files; not loading them");
            return;
        }
        let mut folder = here.to_string_lossy().to_ascii_lowercase();
        if !folder.ends_with('\\') {
            folder.push('\\');
        }
        crate::log!("mods: {} files, {} plugins", list.files.len(), list.plugins.len());
        let _ = SWAP.set(Swap {
            root: folder,
            files: list.files.into_iter().map(|(k, v)| (k, wide(here.join(v)))).collect(),
            plugins: list.plugins.into_iter().map(|p| wide(here.join(p))).collect(),
            full_path: std::mem::transmute(full_path),
            open_wide: std::mem::transmute(open_wide),
        });
        ORIG.store(open, Ordering::Relaxed);
        for s in slots {
            patch(s, &(hk_open as Open<u8> as usize).to_le_bytes());
        }
    }
}

/// The game's own files go through here, on any thread.
extern "system" fn hk_open(name: *const u8, access: u32, share: u32, security: *const c_void, how: u32, flags: u32, template: *mut c_void) -> isize {
    let orig: Open<u8> = unsafe { std::mem::transmute(ORIG.load(Ordering::Relaxed)) };
    if let Some(s) = SWAP.get() {
        // the game's under way now, and free to load things
        if !LOADED.swap(true, Ordering::Relaxed) {
            for p in &s.plugins {
                let ok = unsafe { !LoadLibraryW(p.as_ptr()).is_null() };
                crate::log!("mods: plugin {} {}", String::from_utf16_lossy(&p[..p.len() - 1]), if ok { "loaded" } else { "couldn't be loaded" });
            }
        }
        if !name.is_null() && access & GENERIC_WRITE == 0 {
            let mut full = [0u8; 520];
            let n = (s.full_path)(name, full.len() as u32, full.as_mut_ptr(), std::ptr::null_mut()) as usize;
            if n > 0 && n < full.len() {
                full[..n].make_ascii_lowercase();
                let ours = full[..n].strip_prefix(s.root.as_bytes()).and_then(|r| std::str::from_utf8(r).ok()).and_then(|r| Some((r, s.files.get(r)?)));
                if let Some((rel, path)) = ours {
                    let h = (s.open_wide)(path.as_ptr(), access, share, security, how, flags, template);
                    if h != -1 {
                        crate::log!("mods: {rel}");
                        return h;
                    }
                    crate::log!("mods: {rel} couldn't be opened; using the game's");
                }
            }
        }
    }
    orig(name, access, share, security, how, flags, template)
}
