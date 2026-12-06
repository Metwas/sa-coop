//! Headless dedicated server.
//!
//!   sa-coop-server [--name NAME] [--port 7777] [--max 16] [--free-roam]
//!                  [--game-dir PATH] [--data-dir PATH] [--register-with HOST[:PORT]]
//!                  [--traffic N] [--peds N]

use server::{start, ServerConfig};
use std::path::PathBuf;
use std::time::Duration;

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let mut cfg = ServerConfig::default();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut val = || args.next().unwrap_or_else(|| usage(&format!("{a} needs a value")));
        match a.as_str() {
            "--name" => cfg.name = val(),
            "--port" => cfg.port = val().parse().unwrap_or_else(|_| usage("bad port")),
            "--max" => cfg.max_players = val().parse().unwrap_or_else(|_| usage("bad max")),
            "--free-roam" => cfg.master = false,
            "--missions" => cfg.missions = true,
            "--game-dir" => cfg.game_dir = Some(PathBuf::from(val())),
            "--data-dir" => cfg.data_dir = PathBuf::from(val()),
            "--register-with" => cfg.register_with = Some(val()),
            "--traffic" => cfg.traffic_per_player = val().parse().unwrap_or_else(|_| usage("bad traffic")),
            "--peds" => cfg.peds_per_player = val().parse().unwrap_or_else(|_| usage("bad peds")),
            "-h" | "--help" => usage(""),
            other => usage(&format!("unknown option {other}")),
        }
    }
    let handle = match start(cfg) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("failed to start server: {e}");
            std::process::exit(1);
        }
    };
    while handle.is_running() {
        std::thread::sleep(Duration::from_millis(500));
    }
}

fn usage(err: &str) -> ! {
    if !err.is_empty() {
        eprintln!("error: {err}\n");
    }
    eprintln!(
        "sa-coop-server [--name NAME] [--port 7777] [--max 16] [--free-roam] [--missions]\n\
         \x20              [--game-dir PATH] [--data-dir PATH] [--register-with HOST[:PORT]] [--traffic N] [--peds N]"
    );
    std::process::exit(if err.is_empty() { 0 } else { 2 })
}
