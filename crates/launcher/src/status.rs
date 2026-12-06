//! Status & logs tab: live connection state from the game client
//! (`<game>/sa-coop/status.json`) and tails of the client, server and launch logs.

use eframe::egui::{self, Color32, RichText};
use protocol::ClientStatus;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(PartialEq, Eq, Hash, Clone, Copy)]
pub enum LogView {
    Client,
    Server,
    Launch,
    Launcher,
}

pub struct StatusPanel {
    pub client: Option<ClientStatus>,
    client_log: String,
    launch_log: String,
    file_server_log: String,
    launcher_log: String,
    game_dir: String,
    last_refresh: Instant,
    pub view: LogView,
    filter: String,
    /// "Clear" hides everything up to this byte offset of each log file (the
    /// game and server keep their files open, so they aren't truncated).
    cleared_at: std::collections::HashMap<LogView, u64>,
}

pub enum GameState {
    NotRunning,
    Running(ClientStatus),
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Last ~200 KB of a text file, after byte offset `from`.
fn tail(path: &Path, from: u64) -> String {
    let Ok(bytes) = std::fs::read(path) else { return String::new() };
    // A file shorter than the mark was recreated (new game session): show it all.
    let from = if (from as usize) > bytes.len() { 0 } else { from as usize };
    let start = bytes.len().saturating_sub(200_000).max(from);
    let mut s = String::from_utf8_lossy(&bytes[start..]).into_owned();
    if start > 0 {
        if let Some(i) = s.find('\n') {
            s.drain(..=i);
        }
    }
    s
}

/// server.log written by a standalone `sa-coop-server` started next to the launcher.
fn standalone_server_log() -> Option<PathBuf> {
    let p = std::env::current_exe().ok()?.parent()?.join("server.log");
    p.exists().then_some(p)
}

impl StatusPanel {
    pub fn new() -> Self {
        StatusPanel {
            client: None,
            client_log: String::new(),
            launch_log: String::new(),
            file_server_log: String::new(),
            launcher_log: String::new(),
            game_dir: String::new(),
            last_refresh: Instant::now() - Duration::from_secs(10),
            view: LogView::Client,
            filter: String::new(),
            cleared_at: Default::default(),
        }
    }

    /// Re-read status/log files at most once a second.
    pub fn refresh(&mut self, game_dir: &str) {
        if self.last_refresh.elapsed() < Duration::from_secs(1) {
            return;
        }
        self.last_refresh = Instant::now();
        let dir = Path::new(game_dir).join("sa-coop");
        self.client = std::fs::read_to_string(dir.join("status.json")).ok().and_then(|s| serde_json::from_str(&s).ok());
        let at = |v: LogView| self.cleared_at.get(&v).copied().unwrap_or(0);
        self.client_log = tail(&dir.join("client.log"), at(LogView::Client));
        self.launch_log = tail(&dir.join("launch.log"), at(LogView::Launch));
        self.file_server_log = standalone_server_log().map(|p| tail(&p, at(LogView::Server))).unwrap_or_default();
        self.launcher_log = tail(&crate::settings::config_dir().join("launcher.log"), at(LogView::Launcher));
        self.game_dir = game_dir.to_string();
    }

    fn file_of(&self, v: LogView) -> Option<PathBuf> {
        let dir = Path::new(&self.game_dir).join("sa-coop");
        match v {
            LogView::Client => Some(dir.join("client.log")),
            LogView::Launch => Some(dir.join("launch.log")),
            LogView::Launcher => Some(crate::settings::config_dir().join("launcher.log")),
            LogView::Server => standalone_server_log(),
        }
    }

    /// Hide everything logged so far in this view.
    fn clear(&mut self, v: LogView) {
        let len = self.file_of(v).and_then(|p| std::fs::metadata(p).ok()).map(|m| m.len()).unwrap_or(0);
        self.cleared_at.insert(v, len);
        match v {
            LogView::Client => self.client_log.clear(),
            LogView::Launch => self.launch_log.clear(),
            LogView::Launcher => self.launcher_log.clear(),
            LogView::Server => self.file_server_log.clear(),
        }
    }

    pub fn game_state(&self) -> GameState {
        match &self.client {
            Some(c) if now_ms().saturating_sub(c.updated_ms) < 4000 => GameState::Running(c.clone()),
            _ => GameState::NotRunning,
        }
    }

    /// Small coloured badge for the top bar.
    pub fn badge(&self, ui: &mut egui::Ui) -> egui::Response {
        let (color, text) = match self.game_state() {
            GameState::NotRunning => (Color32::GRAY, "● Game not running".to_string()),
            GameState::Running(c) if c.connected => (crate::theme::GOOD, format!("● Connected to {} · {} ms · {} player(s)", c.server, c.ping_ms, c.players.len())),
            GameState::Running(c) if c.state.starts_with("connecting") => (crate::theme::WARN, format!("● Connecting to {}…", c.server)),
            GameState::Running(_) => (crate::theme::BAD, "● Not connected (see Status)".to_string()),
        };
        ui.add(egui::Label::new(RichText::new(text).color(color)).sense(egui::Sense::click()))
    }

    /// Returns true when the hosted (in-launcher) server's log should be cleared.
    pub fn ui(&mut self, ui: &mut egui::Ui, hosted_log: Option<Vec<String>>) -> bool {
        let mut clear_hosted = false;
        ui.heading("Connection");
        match self.game_state() {
            GameState::NotRunning => {
                ui.label("The game isn't running (or hasn't loaded the co-op client yet).");
                if let Some(c) = &self.client {
                    ui.weak(format!("Last session: {} → {}", c.server, c.state));
                }
            }
            GameState::Running(c) => {
                egui::Grid::new("connstatus").num_columns(2).spacing([16.0, 4.0]).show(ui, |ui| {
                    ui.label("State");
                    let col = if c.connected {
                        crate::theme::GOOD
                    } else if c.state.starts_with("connecting") {
                        crate::theme::WARN
                    } else {
                        crate::theme::BAD
                    };
                    ui.colored_label(col, &c.state);
                    ui.end_row();
                    ui.label("Server");
                    ui.monospace(&c.server);
                    ui.end_row();
                    ui.label("Name / id");
                    ui.label(format!("{}{}", c.name, c.my_id.map(|i| format!("  (#{i})")).unwrap_or_default()));
                    ui.end_row();
                    ui.label("Ping");
                    ui.label(if c.connected { format!("{} ms", c.ping_ms) } else { "-".into() });
                    ui.end_row();
                    ui.label("In game world");
                    ui.label(if c.in_world { "yes" } else { "no (menu, loading or paused)" });
                    ui.end_row();
                    ui.label("Players");
                    ui.label(if c.players.is_empty() { "-".into() } else { c.players.join(", ") });
                    ui.end_row();
                    ui.label("Mission");
                    ui.label(c.mission.clone().unwrap_or_else(|| "none".into()));
                    ui.end_row();
                });
            }
        }
        ui.separator();

        ui.horizontal(|ui| {
            ui.heading("Logs");
            ui.separator();
            ui.selectable_value(&mut self.view, LogView::Client, "Game client");
            ui.selectable_value(&mut self.view, LogView::Server, "Server");
            ui.selectable_value(&mut self.view, LogView::Launch, "Game launch (Proton)");
            ui.selectable_value(&mut self.view, LogView::Launcher, "Launcher");
            ui.separator();
            ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text("filter").desired_width(140.0));
        });
        let text: String = match self.view {
            LogView::Client => self.client_log.clone(),
            LogView::Launch => self.launch_log.clone(),
            LogView::Launcher => self.launcher_log.clone(),
            LogView::Server => match &hosted_log {
                Some(lines) => lines.join("\n"),
                None if !self.file_server_log.is_empty() => self.file_server_log.clone(),
                None => "No server running from this launcher (start one in the Host tab).".into(),
            },
        };
        let shown: String = if self.filter.trim().is_empty() {
            text
        } else {
            let f = self.filter.to_lowercase();
            text.lines().filter(|l| l.to_lowercase().contains(&f)).collect::<Vec<_>>().join("\n")
        };
        let mut clear_view = None;
        ui.horizontal(|ui| {
            if ui.button("📋 Copy").clicked() {
                ui.ctx().copy_text(shown.clone());
            }
            if ui.button("🗑 Clear").on_hover_text("Clear this log view").clicked() {
                clear_view = Some(self.view);
            }
            if ui.button("🗑 Clear all").on_hover_text("Clear the client, server, launch and launcher logs").clicked() {
                for v in [LogView::Client, LogView::Server, LogView::Launch, LogView::Launcher] {
                    self.clear(v);
                }
                clear_hosted = true;
            }
            ui.weak(format!("{} lines", shown.lines().count()));
        });
        if let Some(v) = clear_view {
            self.clear(v);
            if v == LogView::Server {
                clear_hosted = true;
            }
        }
        egui::ScrollArea::both().stick_to_bottom(true).auto_shrink([false, false]).show(ui, |ui| {
            for l in shown.lines() {
                let color = if l.contains("rejected") || l.contains("CRASH") || l.contains("BUG") || l.contains("error") || l.contains("failed") || l.contains("panic") {
                    Some(crate::theme::BAD)
                } else if l.contains("joined") || l.contains("connected") {
                    Some(crate::theme::GOOD)
                } else {
                    None
                };
                match color {
                    Some(c) => ui.label(RichText::new(l).monospace().color(c)),
                    None => ui.monospace(l),
                };
            }
        });
        clear_hosted
    }
}
