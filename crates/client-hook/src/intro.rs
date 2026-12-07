//! Straight to the menu: no logo or titles.

use crate::mem::{patch, read, write};

/// Where WinMain's setup puts 0 (the first logo) in the game's state.
const SET_STATE: usize = 0x0074_7483;
const STATE: usize = 0x00C8_D4C0;
/// Past the films: get the menu ready.
const START_MENU: u32 = 5;

pub fn skip() {
    unsafe {
        // mov [0C8D4C0h], esi
        if read::<[u8; 6]>(SET_STATE) != [0x89, 0x35, 0xC0, 0xD4, 0xC8, 0x00] {
            crate::log!("intro: the game's code isn't as expected; not skipping it");
            return;
        }
        patch(SET_STATE, &[0x90; 6]);
        write(STATE, START_MENU);
    }
}
