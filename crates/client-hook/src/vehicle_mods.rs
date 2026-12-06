//! Custom vehicles (see `gamedata::vehicle_mods`): have the game index our
//! archive before its own. It keeps the first copy it meets of any file, so
//! ours are used; and since this happens before it sizes its loading buffers,
//! big models are allowed for.

use crate::mem::{read, Detour};
use std::ffi::{c_char, CStr};
use std::sync::OnceLock;

/// CStreaming::LoadCdDirectory(name, archive)
const LOAD_CD_DIRECTORY: usize = 0x005B_6170;
/// CStreaming::AddImageToList(name, not_player)
const ADD_IMAGE: usize = 0x0040_7610;
/// CStreaming::ms_files: 8 x { name[40], not_player, pad, stream }
const IMAGES: usize = 0x008E_48D8;
const IMAGE_SIZE: usize = 0x30;
const IMAGE_COUNT: usize = 8;

const OURS: &CStr = c"SA-COOP\\VEHICLES.IMG";

static HOOK: OnceLock<Detour> = OnceLock::new();

type LoadDir = extern "C" fn(*const c_char, i32);

/// `img`: where the archive is, if the player has any vehicle mods.
pub fn install(img: &std::path::Path) {
    if !img.exists() {
        return;
    }
    unsafe {
        // sub esp,3Ch; mov eax,[esp+40h]
        if read::<[u8; 7]>(LOAD_CD_DIRECTORY) != [0x83, 0xEC, 0x3C, 0x8B, 0x44, 0x24, 0x40] || read::<u8>(ADD_IMAGE) != 0xE9 {
            crate::log!("vehicle mods: the game's code isn't as expected; not loading them");
            return;
        }
        let _ = HOOK.set(Detour::new(LOAD_CD_DIRECTORY, hk_load as LoadDir as usize));
    }
}

unsafe fn image_name(i: usize) -> String {
    let raw: [u8; 40] = read(IMAGES + i * IMAGE_SIZE);
    let end = raw.iter().position(|c| *c == 0).unwrap_or(raw.len());
    String::from_utf8_lossy(&raw[..end]).to_ascii_uppercase().replace('/', "\\")
}

/// The first directory the game loads: slip ours in ahead of it.
extern "C" fn hk_load(name: *const c_char, archive: i32) {
    let Some(hook) = HOOK.get() else { return };
    unsafe {
        hook.disable(); // once is enough
        let load: LoadDir = std::mem::transmute(LOAD_CD_DIRECTORY);
        let names: Vec<String> = (0..IMAGE_COUNT).map(|i| image_name(i)).collect();
        let free = names.iter().filter(|n| n.is_empty()).count();
        // the game still needs a slot for CJ's clothes if it hasn't taken it yet
        let reserved = !names.iter().any(|n| n.ends_with("PLAYER.IMG")) as usize;
        if free > reserved {
            let add: extern "C" fn(*const c_char, u8) -> i32 = std::mem::transmute(ADD_IMAGE);
            add(OURS.as_ptr(), 1);
            let ours = OURS.to_string_lossy();
            match (0..IMAGE_COUNT).find(|i| image_name(*i) == *ours) {
                Some(i) => {
                    load(OURS.as_ptr(), i as i32);
                    crate::log!("vehicle mods: loaded (archive {i} of {names:?})");
                }
                None => crate::log!("vehicle mods: the game didn't take the archive ({names:?})"),
            }
        } else {
            crate::log!("vehicle mods: no archive slot free ({names:?})");
        }
        load(name, archive);
    }
}
