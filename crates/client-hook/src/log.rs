use std::fs::File;
use std::io::Write;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

static START: OnceLock<Instant> = OnceLock::new();

static LOG: Mutex<Option<File>> = Mutex::new(None);
static DIR: OnceLock<std::path::PathBuf> = OnceLock::new();

/// The mod folder (`<game>/sa-coop`).
pub fn dir() -> Option<&'static Path> {
    DIR.get().map(|p| p.as_path())
}

pub fn init(dir: &Path) {
    let _ = DIR.set(dir.to_path_buf());
    if let Ok(f) = File::create(dir.join("client.log")) {
        *LOG.lock().unwrap() = Some(f);
    }
}

pub fn write(s: &str) {
    let t = START.get_or_init(Instant::now).elapsed().as_secs_f32();
    if let Some(f) = LOG.lock().unwrap().as_mut() {
        let _ = writeln!(f, "[{t:8.2}] {s}");
        let _ = f.flush();
    }
}

/// From the crash handler: never block on the log lock.
pub fn write_crash(s: &str) {
    let t = START.get_or_init(Instant::now).elapsed().as_secs_f32();
    if let Ok(mut g) = LOG.try_lock() {
        if let Some(f) = g.as_mut() {
            let _ = writeln!(f, "[{t:8.2}] {s}");
            let _ = f.flush();
        }
    }
}

#[macro_export]
macro_rules! log {
    ($($t:tt)*) => { $crate::log::write(&format!($($t)*)) };
}
