//! Raw memory helpers for patching gta_sa.exe.

use std::ffi::c_void;
use windows_sys::Win32::System::Memory::{VirtualProtect, PAGE_EXECUTE_READWRITE};

pub unsafe fn read<T: Copy>(addr: usize) -> T {
    std::ptr::read_unaligned(addr as *const T)
}

pub unsafe fn write<T: Copy>(addr: usize, v: T) {
    std::ptr::write_unaligned(addr as *mut T, v)
}

/// Write into code/read-only pages.
pub unsafe fn patch(addr: usize, bytes: &[u8]) {
    let mut old = 0u32;
    VirtualProtect(addr as *const c_void, bytes.len(), PAGE_EXECUTE_READWRITE, &mut old);
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), addr as *mut u8, bytes.len());
    VirtualProtect(addr as *const c_void, bytes.len(), old, &mut old);
}

/// Replace the target of an `E8 rel32` call at `at`. Returns the original target.
pub unsafe fn redirect_call(at: usize, func: usize) -> Option<usize> {
    if read::<u8>(at) != 0xE8 {
        return None;
    }
    let rel = read::<i32>(at + 1);
    let orig = (at as isize + 5 + rel as isize) as usize;
    let new_rel = (func as isize - (at as isize + 5)) as i32;
    let mut b = [0xE8u8, 0, 0, 0, 0];
    b[1..].copy_from_slice(&new_rel.to_le_bytes());
    patch(at, &b);
    Some(orig)
}

/// 5-byte JMP detour that is toggled off to call the original
/// (fine here: the hooked functions only run on the game thread).
pub struct Detour {
    pub addr: usize,
    orig: [u8; 5],
    jmp: [u8; 5],
}

impl Detour {
    pub unsafe fn new(addr: usize, func: usize) -> Detour {
        let orig: [u8; 5] = read(addr);
        let rel = (func as isize - (addr as isize + 5)) as i32;
        let mut jmp = [0xE9u8, 0, 0, 0, 0];
        jmp[1..].copy_from_slice(&rel.to_le_bytes());
        let d = Detour { addr, orig, jmp };
        d.enable();
        d
    }
    pub unsafe fn enable(&self) {
        patch(self.addr, &self.jmp);
    }
    pub unsafe fn disable(&self) {
        patch(self.addr, &self.orig);
    }
}
