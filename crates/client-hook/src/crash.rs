//! Writes the faulting address, registers and a stack scan to client.log when
//! the game hits a fatal CPU exception, so crashes can be traced afterwards.

use std::sync::atomic::{AtomicU32, Ordering};
use windows_sys::Win32::Foundation::{EXCEPTION_ACCESS_VIOLATION, EXCEPTION_ILLEGAL_INSTRUCTION, EXCEPTION_INT_DIVIDE_BY_ZERO, EXCEPTION_PRIV_INSTRUCTION, EXCEPTION_STACK_OVERFLOW};
use windows_sys::Win32::System::Diagnostics::Debug::{AddVectoredExceptionHandler, EXCEPTION_POINTERS};
use windows_sys::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT};
use windows_sys::Win32::System::Memory::{VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_COMMIT};

static REPORTS: AtomicU32 = AtomicU32::new(0);

fn module_of(addr: usize) -> String {
    unsafe {
        let mut h = std::ptr::null_mut();
        if GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, addr as *const u16, &mut h) == 0 {
            return "?".into();
        }
        let mut buf = [0u16; 260];
        let n = GetModuleFileNameW(h, buf.as_mut_ptr(), buf.len() as u32) as usize;
        let name = String::from_utf16_lossy(&buf[..n]);
        let short = name.rsplit(['\\', '/']).next().unwrap_or(&name).to_string();
        format!("{short}+{:#x}", addr - h as usize)
    }
}

fn readable(addr: usize, len: usize) -> bool {
    unsafe {
        let mut mbi: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
        if VirtualQuery(addr as *const _, &mut mbi, std::mem::size_of::<MEMORY_BASIC_INFORMATION>()) == 0 {
            return false;
        }
        mbi.State == MEM_COMMIT && mbi.Protect & 0x101 == 0 && addr + len <= mbi.BaseAddress as usize + mbi.RegionSize
    }
}

fn is_code(v: usize) -> bool {
    (0x401000..0x857000).contains(&v) || (0xcb1000..0x12fb000).contains(&v) || {
        let ours = crate::crash::our_range();
        ours.0 <= v && v < ours.1
    }
}

pub fn our_range() -> (usize, usize) {
    static R: std::sync::OnceLock<(usize, usize)> = std::sync::OnceLock::new();
    *R.get_or_init(|| unsafe {
        let mut h = std::ptr::null_mut();
        GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, our_range as *const u16, &mut h);
        let base = h as usize;
        // size from the PE header
        let pe = base + *((base + 0x3c) as *const u32) as usize;
        let size = *((pe + 0x50) as *const u32) as usize;
        (base, base + size)
    })
}

unsafe extern "system" fn handler(info: *mut EXCEPTION_POINTERS) -> i32 {
    let rec = &*(*info).ExceptionRecord;
    let code = rec.ExceptionCode;
    let fatal = [EXCEPTION_ACCESS_VIOLATION, EXCEPTION_ILLEGAL_INSTRUCTION, EXCEPTION_INT_DIVIDE_BY_ZERO, EXCEPTION_PRIV_INSTRUCTION, EXCEPTION_STACK_OVERFLOW];
    if !fatal.contains(&code) || REPORTS.fetch_add(1, Ordering::Relaxed) >= 3 {
        return 0; // EXCEPTION_CONTINUE_SEARCH
    }
    let c = &*(*info).ContextRecord;
    let at = rec.ExceptionAddress as usize;
    let mut s = format!("CRASH {code:#x} at {at:#010x} ({})", module_of(at));
    if code == EXCEPTION_ACCESS_VIOLATION && rec.NumberParameters >= 2 {
        let what = if rec.ExceptionInformation[0] == 1 { "write" } else { "read" };
        s.push_str(&format!(" {what} of {:#010x}", rec.ExceptionInformation[1]));
    }
    let err = windows_sys::Win32::Foundation::GetLastError();
    let mut cwd = [0u16; 300];
    let len = windows_sys::Win32::System::Environment::GetCurrentDirectoryW(cwd.len() as u32, cwd.as_mut_ptr()) as usize;
    s.push_str(&format!("\n  last error {err}, cwd '{}'", String::from_utf16_lossy(&cwd[..len.min(cwd.len())])));
    s.push_str(&format!(
        "\n  eax={:08x} ebx={:08x} ecx={:08x} edx={:08x} esi={:08x} edi={:08x} ebp={:08x} esp={:08x}",
        c.Eax, c.Ebx, c.Ecx, c.Edx, c.Esi, c.Edi, c.Ebp, c.Esp
    ));
    s.push_str("\n  stack:");
    let esp = c.Esp as usize;
    let mut found = 0;
    for i in 0..1024 {
        let a = esp + i * 4;
        if !readable(a, 4) {
            break;
        }
        let v = *(a as *const u32) as usize;
        if is_code(v) {
            s.push_str(&format!(" {}", module_of(v)));
            found += 1;
            if found >= 24 {
                break;
            }
        }
    }
    crate::log::write_crash(&s);
    0
}

pub fn install() {
    unsafe {
        our_range();
        AddVectoredExceptionHandler(1, Some(handler));
    }
}
