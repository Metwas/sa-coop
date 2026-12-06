use gamedata::GameInstall;
use protocol::Appearance;
use serde::{Deserialize, Serialize};
use server::ServerConfig;
use std::path::PathBuf;

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub player_name: String,
    pub appearance: Appearance,
    pub game_dir: String,
    pub proton: String,
    pub compat_data: String,
    pub master_address: String,
    pub last_server: String,
    pub host: ServerConfig,
    /// swap custom vehicles and skins with other players through the server
    pub share_mods: bool,
    /// hold the game to 60 frames a second
    pub limit_fps: bool,
    /// tells the server which mods are ours
    pub mods_id: String,
}

impl Default for Settings {
    fn default() -> Self {
        let game_dir = GameInstall::guess().map(|p| p.display().to_string()).unwrap_or_default();
        let compat_data = steam_root()
            .map(|r| r.join("steamapps/compatdata/12120").display().to_string())
            .unwrap_or_default();
        let proton = crate::launch::find_protons().into_iter().next().map(|p| p.display().to_string()).unwrap_or_default();
        Settings {
            player_name: std::env::var("USER").or_else(|_| std::env::var("USERNAME")).unwrap_or_else(|_| "Player".into()),
            appearance: Appearance::default(),
            game_dir,
            proton,
            compat_data,
            master_address: String::new(),
            last_server: String::new(),
            host: ServerConfig::default(),
            share_mods: true,
            limit_fps: true,
            mods_id: random_id(),
        }
    }
}

/// 32 hex digits.
fn random_id() -> String {
    use std::hash::{BuildHasher, RandomState};
    // (each RandomState is keyed at random)
    let half = |n: u8| RandomState::new().hash_one((n, std::time::SystemTime::now()));
    format!("{:016x}{:016x}", half(0), half(1))
}

pub fn config_dir() -> PathBuf {
    if let Some(a) = std::env::var_os("APPDATA") {
        return PathBuf::from(a).join("sa-coop");
    }
    if let Some(x) = std::env::var_os("XDG_CONFIG_HOME") {
        return PathBuf::from(x).join("sa-coop");
    }
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config/sa-coop")).unwrap_or_else(|| PathBuf::from("."))
}

pub fn steam_root() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    [".steam/steam", ".steam/debian-installation", ".local/share/Steam"]
        .iter()
        .map(|s| home.join(s))
        .find(|p| p.join("steamapps").exists())
}

impl Settings {
    pub fn load() -> Settings {
        let file = std::fs::read_to_string(config_dir().join("launcher.json")).unwrap_or_default();
        let s: Settings = serde_json::from_str(&file).unwrap_or_default();
        if !file.contains("mods_id") {
            s.save(); // keep the id just made
        }
        s
    }

    pub fn save(&self) {
        let dir = config_dir();
        let _ = std::fs::create_dir_all(&dir);
        if let Ok(s) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(dir.join("launcher.json"), s);
        }
    }
}
