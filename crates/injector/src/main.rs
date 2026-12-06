//! Starts gta_sa.exe suspended, loads sa_coop_client.dll into it, then resumes.
//! Lives in <game>/sa-coop/. Runs natively on Windows or inside Proton on Linux.

#[cfg(not(windows))]
fn main() {
    eprintln!("sa-coop-injector is a Windows program (run it through Proton/Wine on Linux).");
    std::process::exit(1);
}

#[cfg(windows)]
fn main() {
    if let Err(e) = win::run() {
        eprintln!("sa-coop-injector: {e}");
        std::process::exit(1);
    }
}

#[cfg(windows)]
mod win {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError};
    use windows_sys::Win32::System::Diagnostics::Debug::WriteProcessMemory;
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
    use windows_sys::Win32::System::Memory::{VirtualAllocEx, MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE};
    use windows_sys::Win32::System::Threading::{
        CreateProcessW, CreateRemoteThread, GetExitCodeThread, ResumeThread, TerminateProcess, WaitForSingleObject, CREATE_SUSPENDED,
        INFINITE, PROCESS_INFORMATION, STARTUPINFOW,
    };

    fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    fn find_game(dir: &Path) -> Option<PathBuf> {
        // Prefer the downgraded 1.0 exe; the hook refuses to patch anything else.
        ["gta_sa.exe", "gta-sa.exe"].iter().map(|n| dir.join(n)).find(|p| p.exists())
    }

    pub fn run() -> Result<(), String> {
        let me = std::env::current_exe().map_err(|e| e.to_string())?;
        let mod_dir = me.parent().ok_or("no exe dir")?.to_path_buf();
        let game_dir = mod_dir.parent().ok_or("injector must live in <game>/sa-coop/")?.to_path_buf();
        let exe = find_game(&game_dir).ok_or_else(|| format!("gta_sa.exe not found in {}", game_dir.display()))?;
        let dll = mod_dir.join("sa_coop_client.dll");
        if !dll.exists() {
            return Err(format!("{} missing", dll.display()));
        }
        println!("launching {} with {}", exe.display(), dll.display());

        unsafe {
            let app = wide(exe.as_os_str());
            let mut cmdline = wide(std::ffi::OsStr::new(&format!("\"{}\"", exe.display())));
            let cwd = wide(game_dir.as_os_str());
            let mut si: STARTUPINFOW = std::mem::zeroed();
            si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
            let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
            if CreateProcessW(app.as_ptr(), cmdline.as_mut_ptr(), null(), null(), 0, CREATE_SUSPENDED, null(), cwd.as_ptr(), &si, &mut pi) == 0 {
                return Err(format!("CreateProcess failed ({})", GetLastError()));
            }

            let inject = || -> Result<(), String> {
                let path = wide(dll.as_os_str());
                let bytes = path.len() * 2;
                let remote = VirtualAllocEx(pi.hProcess, null(), bytes, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
                if remote.is_null() {
                    return Err(format!("VirtualAllocEx failed ({})", GetLastError()));
                }
                if WriteProcessMemory(pi.hProcess, remote, path.as_ptr() as *const c_void, bytes, null_mut()) == 0 {
                    return Err(format!("WriteProcessMemory failed ({})", GetLastError()));
                }
                let k32 = GetModuleHandleA(b"kernel32.dll\0".as_ptr());
                let load = GetProcAddress(k32, b"LoadLibraryW\0".as_ptr()).ok_or("LoadLibraryW not found")?;
                // kernel32 is mapped at the same address in every process of a session.
                let start: unsafe extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(load);
                let th = CreateRemoteThread(pi.hProcess, null(), 0, Some(start), remote, 0, null_mut());
                if th.is_null() {
                    return Err(format!("CreateRemoteThread failed ({})", GetLastError()));
                }
                WaitForSingleObject(th, INFINITE);
                let mut code = 0u32;
                GetExitCodeThread(th, &mut code);
                CloseHandle(th);
                if code == 0 {
                    return Err("LoadLibrary returned NULL inside the game (DLL failed to load)".into());
                }
                Ok(())
            };

            if let Err(e) = inject() {
                TerminateProcess(pi.hProcess, 1);
                CloseHandle(pi.hThread);
                CloseHandle(pi.hProcess);
                return Err(e);
            }
            ResumeThread(pi.hThread);
            println!("injected; game running (pid {})", pi.dwProcessId);
            // Stay alive while the game runs so Proton keeps the session up.
            WaitForSingleObject(pi.hProcess, INFINITE);
            CloseHandle(pi.hThread);
            CloseHandle(pi.hProcess);
        }
        Ok(())
    }
}
