//! Writes the in-game client config and starts the game through the injector.
//! On Linux the injector (a Windows exe) runs inside the game's Proton prefix.

use crate::settings::{steam_root, Settings};
use protocol::Appearance;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;

pub const DLL_NAME: &str = "sa_coop_client.dll";
pub const INJECTOR_NAME: &str = "sa-coop-injector.exe";
const MOD_DIR: &str = "sa-coop";

/// Read by the hook DLL from `<game>/sa-coop/client.json`.
#[derive(Serialize, Deserialize)]
pub struct ClientConfig {
    pub server: String,
    pub name: String,
    pub appearance: Appearance,
    pub fps_limit: u32,
}

pub fn find_protons() -> Vec<PathBuf> {
    let Some(root) = steam_root() else { return vec![] };
    let mut v: Vec<PathBuf> = std::fs::read_dir(root.join("steamapps/common"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.join("proton").exists())
        .collect();
    // Newest numbered Proton first, Experimental last.
    v.sort_by_key(|p| std::cmp::Reverse(p.file_name().map(|f| f.to_string_lossy().replace("Experimental", "0")).unwrap_or_default()));
    v
}

/// Look for the built DLL/injector next to the launcher (dist layout) or in target dirs.
fn find_artifact(name: &str) -> Option<PathBuf> {
    let exe_dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    let mut c = vec![exe_dir.join(name), exe_dir.join("windows").join(name)];
    for up in [exe_dir.join("../../target/i686-pc-windows-gnu/release"), exe_dir.join("../i686-pc-windows-gnu/release")] {
        c.push(up.join(name));
    }
    c.into_iter().find(|p| p.exists())
}

pub fn install_mod_files(s: &Settings) -> Result<String, String> {
    let dir = Path::new(&s.game_dir).join(MOD_DIR);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut copied = vec![];
    for name in [DLL_NAME, INJECTOR_NAME] {
        let src = find_artifact(name).ok_or_else(|| format!("{name} not found. Run build.sh first"))?;
        std::fs::copy(&src, dir.join(name)).map_err(|e| format!("copy {name}: {e}"))?;
        copied.push(name);
    }
    Ok(format!("Installed {} into {}", copied.join(", "), dir.display()))
}

pub fn launch_game(s: &Settings, cfg: &ClientConfig) -> Result<String, String> {
    let game = PathBuf::from(&s.game_dir);
    let dir = game.join(MOD_DIR);
    // Always refresh the mod files when we can find newer builds.
    let _ = install_mod_files(s);
    let injector = dir.join(INJECTOR_NAME);
    if !injector.exists() || !dir.join(DLL_NAME).exists() {
        return Err("mod files missing. Use Settings → Install mod files".into());
    }
    std::fs::write(dir.join("client.json"), serde_json::to_string_pretty(cfg).unwrap()).map_err(|e| e.to_string())?;

    let mut cmd = if cfg!(windows) {
        Command::new(&injector)
    } else {
        if s.proton.is_empty() {
            return Err("choose a Proton version in Settings".into());
        }
        let mut c = Command::new(Path::new(&s.proton).join("proton"));
        c.arg("run").arg(&injector);
        c.env("STEAM_COMPAT_DATA_PATH", &s.compat_data);
        if let Some(root) = steam_root() {
            c.env("STEAM_COMPAT_CLIENT_INSTALL_PATH", root);
        }
        c.env("SteamAppId", "12120").env("SteamGameId", "12120");
        c
    };
    cmd.current_dir(&game);
    let log_path = dir.join("launch.log");
    if let Ok(f) = std::fs::File::create(&log_path) {
        if let Ok(f2) = f.try_clone() {
            cmd.stdout(f).stderr(f2);
        }
    }
    cmd.spawn().map_err(|e| format!("{e} (see {})", log_path.display()))?;
    Ok(format!("Game starting, connecting to {}. Logs: {}", cfg.server, dir.display()))
}
