//! SA Co-op launcher: character + clothes picker, LAN / master server browser,
//! embedded server host, and game launch (via Proton on Linux).

mod gpu;
mod launch;
mod settings;
mod status;
mod theme;
mod handling;
mod mods;
mod update;
mod vehicles;
mod viewer;

use eframe::egui::{self, Color32, RichText};
use gamedata::{body_part_name, ClothingOption, ExeVersion, GameInstall, PedModel, BODY_PARTS};
use protocol::{ClothingItem, ServerInfo, CJ_SKIN, DEFAULT_PORT, PROTOCOL_VERSION};
use server::{ServerConfig, ServerHandle};
use settings::Settings;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant};

fn main() -> eframe::Result {
    update::init();
    // Log to ~/.config/sa-coop/launcher.log (and stderr), and record crashes there.
    let log_path = settings::config_dir().join("launcher.log");
    let _ = std::fs::create_dir_all(settings::config_dir());
    let mut builder = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn,sa_coop=info,server=info"));
    if let Ok(f) = std::fs::File::create(&log_path) {
        builder.target(env_logger::Target::Pipe(Box::new(f)));
    }
    builder.init();
    let default_hook = std::panic::take_hook();
    let crash_path = log_path.clone();
    std::panic::set_hook(Box::new(move |info| {
        let bt = std::backtrace::Backtrace::force_capture();
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&crash_path) {
            use std::io::Write;
            let _ = writeln!(f, "CRASH (thread {:?}): {info}\n{bt}", std::thread::current().name());
        }
        default_hook(info);
    }));
    log::info!("SA Co-op launcher {} starting", env!("CARGO_PKG_VERSION"));
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_title("SA Co-op")
            // Wayland takes the window icon from the .desktop file with this id
            .with_app_id("sa-coop")
            .with_icon(icon())
            .with_inner_size([1040.0, 720.0])
            .with_min_inner_size([760.0, 480.0]),
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };
    let restart = std::rc::Rc::new(std::cell::Cell::new(None));
    let after = restart.clone();
    eframe::run_native("SA Co-op", opts, Box::new(move |cc| {
        theme::install(&cc.egui_ctx);
        let state = cc.wgpu_render_state.as_ref().ok_or("no graphics card to draw with")?;
        let mut app = App::new(std::sync::Arc::new(gpu::Gpu::new(state)));
        app.restart = restart;
        let icon = icon();
        let img = egui::ColorImage::from_rgba_unmultiplied([icon.width as usize, icon.height as usize], &icon.rgba);
        let opts = egui::TextureOptions { mipmap_mode: Some(egui::TextureFilter::Linear), ..egui::TextureOptions::LINEAR };
        app.logo = Some(cc.egui_ctx.load_texture("logo", img, opts));
        Ok(Box::new(app))
    }))?;
    // Only now: the old copy has saved its settings and let go of its files.
    if let Some(launcher) = after.take() {
        if let Err(e) = std::process::Command::new(&launcher).spawn() {
            log::error!("couldn't start {}: {e}", launcher.display());
        }
    }
    Ok(())
}

/// The app's emblem (window icon and header logo).
fn icon() -> egui::IconData {
    eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")).expect("bundled icon is a valid PNG")
}

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    Play,
    Character,
    Vehicles,
    Mods,
    Host,
    Status,
    Settings,
}

#[derive(Clone)]
struct ListedServer {
    addr: String,
    info: ServerInfo,
    source: &'static str,
}

enum BgResult {
    Lan(Vec<(SocketAddr, ServerInfo)>),
    Master(Result<Vec<(String, ServerInfo)>, String>),
    Manual(String, Option<(SocketAddr, ServerInfo)>),
    Launch(Result<String, String>),
    /// the answer, and whether the player asked
    UpdateCheck(Result<Option<update::Update>, String>, bool),
    UpdateDone(update::Update, Result<PathBuf, String>),
    /// what connecting is up to
    Progress(String),
    /// answer from a server on this PC's host port (None = nothing there)
    Probe(Option<ServerInfo>),
}

/// What the update banner is offering.
enum UpdateStep {
    Idle,
    Available(update::Update, Option<String>),
    Installing(String),
    Installed(String, PathBuf),
}

const UPDATE_CHECK_EVERY: Duration = Duration::from_secs(6 * 3600);

struct App {
    update: UpdateStep,
    last_update_check: Instant,
    /// the launcher to start once this one has closed, after an update
    restart: std::rc::Rc<std::cell::Cell<Option<PathBuf>>>,
    logo: Option<egui::TextureHandle>,
    viewer: viewer::Viewer,
    vehicles: vehicles::VehiclesTab,
    mods: mods::ModsTab,
    tab: Tab,
    settings: Settings,
    peds: Vec<PedModel>,
    clothes: Vec<ClothingOption>,
    exe_version: ExeVersion,
    ped_filter: String,
    servers: Vec<ListedServer>,
    selected_server: Option<usize>,
    manual_addr: String,
    scanning: usize,
    status: String,
    tx: Sender<BgResult>,
    rx: Receiver<BgResult>,
    host: Option<ServerHandle>,
    host_error: Option<String>,
    status_panel: status::StatusPanel,
    /// a server on our host port that this launcher didn't start (e.g. run from a terminal)
    external_server: Option<ServerInfo>,
    probing: bool,
    last_probe: Instant,
    last_refresh: Instant,
    auto_refresh: bool,
    /// swapping mods, or starting the game
    launching: bool,
}

impl App {
    fn new(gpu: std::sync::Arc<gpu::Gpu>) -> Self {
        let (tx, rx) = channel();
        let settings = Settings::load();
        let mut app = App {
            update: UpdateStep::Idle,
            last_update_check: Instant::now(),
            restart: Default::default(),
            logo: None,
            viewer: viewer::Viewer::new(gpu.clone()),
            vehicles: vehicles::VehiclesTab::new(std::env::args().any(|a| a == "--handling"), gpu),
            mods: Default::default(),
            tab: match std::env::args().nth(1).as_deref() {
                Some("--mods") => Tab::Mods,
                Some("--character") => Tab::Character,
                Some("--vehicles" | "--handling") => Tab::Vehicles,
                _ => Tab::Play,
            },
            settings,
            peds: vec![],
            clothes: vec![],
            exe_version: ExeVersion::Missing,
            ped_filter: String::new(),
            servers: vec![],
            selected_server: None,
            manual_addr: format!("127.0.0.1:{DEFAULT_PORT}"),
            scanning: 0,
            status: String::new(),
            tx,
            rx,
            host: None,
            host_error: None,
            status_panel: status::StatusPanel::new(),
            external_server: None,
            probing: false,
            last_probe: Instant::now() - Duration::from_secs(60),
            last_refresh: Instant::now(),
            auto_refresh: true,
            launching: false,
        };
        app.reload_game_data();
        app.refresh_servers();
        app.check_updates(false);
        app
    }

    /// LAN scan plus the master list (if one is set).
    fn refresh_servers(&mut self) {
        self.last_refresh = Instant::now();
        self.scan_lan();
        if !self.settings.master_address.trim().is_empty() {
            self.query_master();
        }
    }

    fn probe_local_server(&mut self) {
        if self.probing {
            return;
        }
        self.probing = true;
        self.last_probe = Instant::now();
        let tx = self.tx.clone();
        let addr = format!("127.0.0.1:{}", self.settings.host.port);
        std::thread::spawn(move || {
            let _ = tx.send(BgResult::Probe(server::query_server(&addr, Duration::from_millis(600)).map(|(_, i)| i)));
        });
    }

    fn hosting(&self) -> bool {
        self.host.as_ref().is_some_and(|h| h.is_running())
    }

    fn start_host(&mut self) {
        if self.external_server.is_some() {
            self.host_error = Some("Another server is already running on this port: stop it first.".into());
            return;
        }
        let mut cfg: ServerConfig = self.settings.host.clone();
        cfg.game_dir = Some(self.settings.game_dir.clone().into());
        cfg.data_dir = settings::config_dir().join("server");
        self.settings.save();
        match server::start(cfg) {
            Ok(h) => {
                self.host = Some(h);
                self.host_error = None;
                self.status = format!("Server '{}' started on port {}", self.settings.host.name, self.settings.host.port);
            }
            Err(e) => self.host_error = Some(e.to_string()),
        }
        self.refresh_servers();
    }

    /// Stop whichever server is running here: ours, or a standalone one.
    fn stop_host(&mut self) {
        if let Some(mut h) = self.host.take() {
            h.stop();
            self.status = "Server stopped".into();
        } else if self.external_server.is_some() {
            let ok = if cfg!(windows) {
                std::process::Command::new("taskkill").args(["/IM", "sa-coop-server.exe", "/F"]).status()
            } else {
                std::process::Command::new("pkill").args(["-x", "sa-coop-server"]).status()
            }
            .map(|s| s.success())
            .unwrap_or(false);
            self.status = if ok { "Standalone server stopped".into() } else { "Couldn't stop the standalone server (close its window/terminal)".into() };
            self.external_server = None;
        }
        self.last_probe = Instant::now() - Duration::from_secs(60);
        self.servers.retain(|s| !s.addr.ends_with(&format!(":{}", self.settings.host.port)) || s.source == "Master");
    }

    fn game(&self) -> GameInstall {
        GameInstall::new(&self.settings.game_dir)
    }

    fn reload_game_data(&mut self) {
        let g = self.game();
        self.peds = g.peds().unwrap_or_default();
        self.clothes = g.clothes().unwrap_or_default();
        self.exe_version = g.exe_version();
        if self.peds.is_empty() {
            self.status = "Game data not found. Set the game folder in Settings.".into();
        }
    }

    fn appearance_label(&self) -> String {
        match &self.settings.appearance.custom {
            Some(c) => format!("{c} (custom skin)"),
            None => self.ped_label(self.settings.appearance.skin),
        }
    }

    fn ped_label(&self, id: u16) -> String {
        if id == CJ_SKIN {
            return "CJ (Carl Johnson)".into();
        }
        self.peds.iter().find(|p| p.id == id).map(|p| format!("{} ({id})", p.name)).unwrap_or_else(|| format!("#{id}"))
    }

    // ------------------------------------------------------- background jobs

    fn scan_lan(&mut self) {
        self.scanning += 1;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(BgResult::Lan(server::discover_lan(Duration::from_millis(700))));
        });
    }

    fn query_master(&mut self) {
        self.scanning += 1;
        let tx = self.tx.clone();
        let addr = self.settings.master_address.clone();
        std::thread::spawn(move || {
            let r = server::query_master(&addr, Duration::from_secs(2)).map_err(|e| e.to_string());
            let _ = tx.send(BgResult::Master(r));
        });
    }

    fn query_manual(&mut self) {
        self.scanning += 1;
        let tx = self.tx.clone();
        let addr = self.manual_addr.trim().to_string();
        let addr = if addr.contains(':') { addr } else { format!("{addr}:{DEFAULT_PORT}") };
        std::thread::spawn(move || {
            let r = server::query_server(&addr, Duration::from_millis(1500));
            let _ = tx.send(BgResult::Manual(addr, r));
        });
    }

    fn check_updates(&mut self, asked: bool) {
        self.last_update_check = Instant::now();
        if matches!(self.update, UpdateStep::Installing(_) | UpdateStep::Installed(..)) {
            return;
        }
        if asked {
            self.status = "Checking for updates...".into();
        }
        let tx = self.tx.clone();
        std::thread::spawn(move || drop(tx.send(BgResult::UpdateCheck(update::check(), asked))));
    }

    fn install_update(&mut self, u: update::Update) {
        self.update = UpdateStep::Installing(u.version.clone());
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let result = update::install(&u);
            let _ = tx.send(BgResult::UpdateDone(u, result));
        });
    }

    /// A bar under the tabs while there's an update to install.
    fn update_bar(&mut self, ui: &mut egui::Ui) {
        let (text, button) = match &self.update {
            UpdateStep::Idle => return,
            UpdateStep::Available(_, Some(e)) => (format!("Update failed: {e}"), Some("Try again")),
            UpdateStep::Available(u, None) => (
                format!("SA Co-op {} is out. Everyone you play with needs the same version.", u.version),
                Some(if update::can_install() { "Update" } else { "View release" }),
            ),
            UpdateStep::Installing(v) => (format!("Downloading SA Co-op {v}..."), None),
            UpdateStep::Installed(v, _) => (format!("SA Co-op {v} is installed. Restart the launcher to use it."), Some("Restart")),
        };
        let busy = self.hosting() || self.launching;
        let mut clicked = false;
        ui.add_space(8.0);
        theme::card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(text).strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| match button {
                    Some(b) => {
                        let r = ui.add_enabled(!busy, theme::primary(b)).on_disabled_hover_text("Stop your server first: restarting would disconnect everyone.");
                        clicked = r.clicked();
                    }
                    None => drop(ui.spinner()),
                });
            });
        });
        if !clicked {
            return;
        }
        match std::mem::replace(&mut self.update, UpdateStep::Idle) {
            UpdateStep::Available(u, _) if update::can_install() => self.install_update(u),
            UpdateStep::Installed(v, launcher) => {
                self.restart.set(Some(launcher.clone()));
                self.update = UpdateStep::Installed(v, launcher);
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            }
            step => {
                self.update = step;
                ui.ctx().open_url(egui::OpenUrl::new_tab(update::RELEASES_PAGE));
            }
        }
    }

    fn merge_servers(&mut self, list: Vec<ListedServer>, source: &'static str) {
        self.servers.retain(|s| s.source != source);
        for s in list {
            if !self.servers.iter().any(|o| o.addr == s.addr) {
                self.servers.push(s);
            }
        }
        // Master (mission) servers first, then by player count.
        self.servers.sort_by(|a, b| b.info.master.cmp(&a.info.master).then(b.info.players.cmp(&a.info.players)));
        self.selected_server = None;
    }

    fn poll_background(&mut self) {
        while let Ok(r) = self.rx.try_recv() {
            match r {
                BgResult::Lan(list) => {
                    self.scanning = self.scanning.saturating_sub(1);
                    let l = list.into_iter().map(|(a, info)| ListedServer { addr: format!("{}:{}", a.ip(), info.port), info, source: "LAN" }).collect();
                    self.merge_servers(l, "LAN");
                }
                BgResult::Master(res) => {
                    self.scanning = self.scanning.saturating_sub(1);
                    match res {
                        Ok(list) => {
                            let l = list.into_iter().map(|(addr, info)| ListedServer { addr, info, source: "Master" }).collect();
                            self.merge_servers(l, "Master");
                        }
                        Err(e) => self.status = format!("Master server query failed: {e}"),
                    }
                }
                BgResult::Manual(addr, res) => {
                    self.scanning = self.scanning.saturating_sub(1);
                    match res {
                        Some((_, info)) => {
                            self.servers.retain(|s| s.addr != addr);
                            self.servers.push(ListedServer { addr, info, source: "Manual" });
                        }
                        None => self.status = format!("No answer from {addr}"),
                    }
                }
                BgResult::Probe(info) => {
                    self.probing = false;
                    self.external_server = if self.hosting() { None } else { info };
                }
                BgResult::Progress(s) => self.status = s,
                BgResult::UpdateCheck(result, asked) => {
                    if matches!(self.update, UpdateStep::Installing(_) | UpdateStep::Installed(..)) {
                        continue;
                    }
                    match result {
                        Ok(Some(u)) => {
                            log::info!("version {} is out", u.version);
                            self.status.clear();
                            self.update = UpdateStep::Available(u, None);
                        }
                        Ok(None) if asked => self.status = "You have the latest version.".into(),
                        Ok(None) => {}
                        Err(e) => {
                            log::warn!("couldn't check for updates: {e}");
                            if asked {
                                self.status = format!("Couldn't check for updates: {e}");
                            }
                        }
                    }
                }
                BgResult::UpdateDone(u, result) => {
                    self.update = match result {
                        Ok(launcher) => {
                            log::info!("updated to {}", u.version);
                            UpdateStep::Installed(u.version, launcher)
                        }
                        Err(e) => {
                            log::warn!("update failed: {e}");
                            UpdateStep::Available(u, Some(e))
                        }
                    }
                }
                BgResult::Launch(res) => {
                    self.launching = false;
                    self.vehicles.opened();
                    self.status = match res {
                        Ok(s) => {
                            self.tab = Tab::Status;
                            s
                        }
                        Err(e) => format!("Launch failed: {e}"),
                    }
                }
            }
        }
    }

    fn connect(&mut self, addr: String) {
        if self.launching {
            return;
        }
        // The game would get the new client from this old launcher.
        if matches!(self.update, UpdateStep::Installing(_) | UpdateStep::Installed(..)) {
            self.status = "Restart the launcher first, to finish the update.".into();
            return;
        }
        self.launching = true;
        self.settings.last_server = addr.clone();
        self.settings.save();
        let cfg = launch::ClientConfig {
            server: addr.clone(),
            name: self.settings.player_name.clone(),
            appearance: self.settings.appearance.clone(),
            fps_limit: if self.settings.limit_fps { 60 } else { 0 },
        };
        let settings = self.settings.clone();
        let tx = self.tx.clone();
        let running = matches!(self.status_panel.game_state(), status::GameState::Running(_));
        self.status = format!("Launching game -> {addr} ...");
        std::thread::spawn(move || {
            // a crash here mustn't stop the game starting
            let mods = std::panic::catch_unwind(|| {
                let say = |s: String| drop(tx.send(BgResult::Progress(s)));
                if running { None } else { swap_mods(&settings, &cfg.server, &say) }
            });
            let mods = mods.unwrap_or_else(|_| Some("Mods weren't shared (something went wrong).".into()));
            let result = launch::launch_game(&settings, &cfg).map(|s| match &mods {
                Some(m) => format!("{m} {s}"),
                None => s,
            });
            let _ = tx.send(BgResult::Launch(result));
        });
    }

    // ------------------------------------------------------------------ tabs

    fn ui_play(&mut self, ui: &mut egui::Ui) {
        // ---- who you are
        ui.horizontal(|ui| {
            ui.label("Name");
            if ui.add(egui::TextEdit::singleline(&mut self.settings.player_name).desired_width(160.0)).changed() {
                self.settings.save();
            }
            ui.separator();
            ui.label(RichText::new(self.appearance_label()).strong());
            if ui.button("👕 Change character").clicked() {
                self.tab = Tab::Character;
            }
        });
        if self.exe_version != ExeVersion::V1_0Us {
            ui.colored_label(theme::WARN, format!("⚠ Game exe: {}. See Settings.", self.exe_version.describe()));
        }
        ui.add_space(4.0);

        // ---- toolbar
        ui.horizontal(|ui| {
            ui.heading("Servers");
            if ui.button("🔄 Refresh").clicked() {
                self.refresh_servers();
            }
            ui.checkbox(&mut self.auto_refresh, "auto");
            if self.scanning > 0 {
                ui.spinner();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let add = ui.button("➕ Add");
                let edit = ui.add(egui::TextEdit::singleline(&mut self.manual_addr).desired_width(170.0).hint_text("ip[:port]"));
                ui.label("Address:");
                if add.clicked() || (edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) {
                    self.query_manual();
                }
            });
        });
        ui.add_space(4.0);

        let mut connect_to = None;
        let my_port = self.settings.host.port;
        let local = if self.hosting() {
            self.host.as_ref().map(|h| (self.settings.host.name.clone(), h.status.lock().unwrap().players.len(), "launcher"))
        } else {
            self.external_server.as_ref().map(|i| (i.name.clone(), i.players as usize, "standalone"))
        };
        egui::ScrollArea::vertical().max_height(ui.available_height() - 40.0).auto_shrink([false, false]).show(ui, |ui| {
            // Your own server first.
            if let Some((name, players, kind)) = &local {
                server_card(ui, |ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new(format!("🏠 {name}")).strong().size(16.0));
                        ui.weak(format!("Your server ({kind}) · 127.0.0.1:{my_port} · {players} player(s)"));
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(theme::primary("▶  Join").min_size(egui::vec2(116.0, 32.0))).clicked() {
                            connect_to = Some(format!("127.0.0.1:{my_port}"));
                        }
                    });
                });
            }
            for s in &self.servers {
                // our own server also shows up through LAN discovery
                if local.as_ref().is_some_and(|(name, _, _)| *name == s.info.name && s.info.port == my_port && s.source == "LAN") {
                    continue;
                }
                let compatible = s.info.version == PROTOCOL_VERSION;
                server_card(ui, |ui| {
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(&s.info.name).strong().size(16.0));
                            if s.info.master {
                                ui.colored_label(theme::ACCENT, "master");
                            }
                        });
                        let mission = s.info.active_mission.as_deref().map(|m| format!(" · mission: {m}")).unwrap_or_default();
                        ui.weak(format!("{} · {}/{} players · {}{mission}", s.addr, s.info.players, s.info.max_players, s.source));
                        if !compatible {
                            ui.colored_label(theme::BAD, format!("Different version (server v{}, you v{PROTOCOL_VERSION}): both need the same build", s.info.version));
                        }
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let b = theme::primary("▶  Connect").min_size(egui::vec2(116.0, 32.0));
                        if ui.add_enabled(compatible, b).clicked() {
                            connect_to = Some(s.addr.clone());
                        }
                    });
                });
            }
            if self.servers.is_empty() && local.is_none() {
                ui.add_space(20.0);
                ui.vertical_centered(|ui| {
                    if self.scanning > 0 {
                        ui.label("Looking for servers…");
                    } else {
                        ui.label("No servers found on your network.");
                        ui.weak("Start one with the Start server button at the top, or type an address above.");
                    }
                });
            }
        });

        ui.separator();
        ui.horizontal(|ui| {
            if !self.settings.last_server.is_empty() && ui.button(format!("↩ Reconnect to {}", self.settings.last_server)).clicked() {
                connect_to = Some(self.settings.last_server.clone());
            }
        });
        if let Some(addr) = connect_to {
            self.connect(addr);
        }
    }

    /// Always-visible strip: is a server running here, and buttons to control it.
    fn server_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let port = self.settings.host.port;
            if self.hosting() {
                let n = self.host.as_ref().map(|h| h.status.lock().unwrap().players.len()).unwrap_or(0);
                ui.colored_label(theme::GOOD, "●");
                ui.label(format!("Hosting '{}' on port {port} · {n} player(s)", self.settings.host.name));
            } else if let Some(i) = &self.external_server {
                ui.colored_label(theme::GOOD, "●");
                ui.label(format!("Standalone server '{}' running on port {port} · {}/{} player(s)", i.name, i.players, i.max_players));
            } else {
                ui.colored_label(Color32::GRAY, "○");
                ui.label("No server running on this PC");
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let running = self.hosting() || self.external_server.is_some();
                if running {
                    if ui.add(theme::filled("■  Stop server", theme::BAD)).clicked() {
                        self.stop_host();
                    }
                    if ui.add(theme::primary("▶  Join")).clicked() {
                        self.connect(format!("127.0.0.1:{port}"));
                    }
                } else {
                    if ui.add(theme::filled("▶  Start server", theme::GOOD.gamma_multiply(0.85))).clicked() {
                        self.start_host();
                    }
                    if ui.button("⚙ Server settings").clicked() {
                        self.tab = Tab::Host;
                    }
                }
                if let Some(e) = &self.host_error {
                    ui.colored_label(theme::BAD, e);
                }
            });
        });
    }

    fn ui_character(&mut self, ui: &mut egui::Ui) {
        let mut changed = false;
        egui::Panel::left("ped_list").default_size(250.0).resizable(true).show(ui, |ui| {
            ui.heading("Character model");
            ui.add(egui::TextEdit::singleline(&mut self.ped_filter).hint_text("search…"));
            egui::ScrollArea::vertical().show(ui, |ui| {
                let f = self.ped_filter.to_lowercase();
                let installed = gamedata::skins::installed(std::path::Path::new(&self.settings.game_dir));
                if !installed.is_empty() {
                    ui.label(RichText::new("Custom skins").strong());
                    for (name, _) in &installed {
                        let sel = self.settings.appearance.custom.as_deref() == Some(name.as_str());
                        if ui.selectable_label(sel, format!("⭐ {name}")).clicked() {
                            self.settings.appearance.custom = Some(name.clone());
                            changed = true;
                        }
                    }
                    ui.separator();
                }
                let cj_sel = self.settings.appearance.skin == CJ_SKIN && self.settings.appearance.custom.is_none();
                if ui.selectable_label(cj_sel, RichText::new("CJ (Carl Johnson): custom clothes").strong()).clicked() {
                    self.settings.appearance.skin = CJ_SKIN;
                    self.settings.appearance.custom = None;
                    changed = true;
                }
                // special01..10 are empty placeholder slots for story characters.
                for p in self.peds.iter().filter(|p| p.id != CJ_SKIN && !p.name.to_lowercase().starts_with("special")) {
                    if !f.is_empty() && !p.name.to_lowercase().contains(&f) && !p.id.to_string().contains(&f) {
                        continue;
                    }
                    let sel = self.settings.appearance.skin == p.id && self.settings.appearance.custom.is_none();
                    if ui.selectable_label(sel, format!("{:>3}  {}  ({})", p.id, p.name, p.ped_type)).clicked() {
                        self.settings.appearance.skin = p.id;
                        self.settings.appearance.custom = None;
                        changed = true;
                    }
                }
            });
        });
        egui::Panel::right("character_view").default_size(340.0).min_size(180.0).resizable(true).show(ui, |ui| {
            let game = self.game();
            self.viewer.ui(ui, &game, &self.settings.game_dir, &self.settings.appearance, &self.peds);
        });
        egui::CentralPanel::default().show(ui, |ui| {
            self.ui_custom_skins(ui);
            ui.separator();
            ui.heading(self.appearance_label());
            if let Some(c) = &self.settings.appearance.custom {
                ui.label(format!("Custom skin '{c}'. Other players see it if they have the same files installed; otherwise they see your base character below."));
                return;
            }
            if self.settings.appearance.skin != CJ_SKIN {
                ui.label("Base-game character. Clothes are only available for CJ.");
                ui.label("Remote players see this model, driven by the game's own walk/run/sprint and vehicle animations.");
                return;
            }
            ui.label("Pick an item for each body part. These are the stock shop items from shopping.dat.");
            ui.add_space(8.0);
            egui::Grid::new("clothes").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                for part in BODY_PARTS {
                    ui.label(body_part_name(part));
                    let current = self.settings.appearance.clothes.iter().find(|c| c.body_part == part).cloned();
                    let text = current.as_ref().map(|c| format!("{} / {}", c.texture, c.model)).unwrap_or_else(|| "(default)".into());
                    egui::ComboBox::from_id_salt(("part", part)).selected_text(text).width(220.0).truncate().show_ui(ui, |ui| {
                        if ui.selectable_label(current.is_none(), "(default)").clicked() {
                            self.settings.appearance.clothes.retain(|c| c.body_part != part);
                            changed = true;
                        }
                        for opt in self.clothes.iter().filter(|o| o.body_part == part) {
                            let is = current.as_ref().is_some_and(|c| c.texture == opt.texture && c.model == opt.model);
                            if ui.selectable_label(is, format!("{}  ({})", opt.texture, opt.model)).clicked() {
                                self.settings.appearance.clothes.retain(|c| c.body_part != part);
                                self.settings.appearance.clothes.push(ClothingItem { body_part: part, texture: opt.texture.clone(), model: opt.model.clone() });
                                changed = true;
                            }
                        }
                    });
                    ui.end_row();
                }
            });
            ui.add_space(8.0);
            if ui.button("Reset to default clothes").clicked() {
                self.settings.appearance.clothes.clear();
                changed = true;
            }
        });
        if changed {
            self.settings.save();
        }
    }

    /// Folder for dropped-in skins, and the button that installs them into the game.
    fn ui_custom_skins(&mut self, ui: &mut egui::Ui) {
        let root = std::path::PathBuf::from(&self.settings.game_dir);
        let dir = root.join(gamedata::skins::SKINS_DIR);
        let found = gamedata::skins::scan(&dir);
        let installed = gamedata::skins::installed(&root);
        ui.collapsing(RichText::new(format!("⭐ Custom skins ({} installed)", installed.len())).strong(), |ui| {
            ui.label("Put each character's .dff and .txd (same name, e.g. goku.dff + goku.txd) in:");
            ui.horizontal(|ui| {
                ui.monospace(dir.display().to_string());
                if ui.button("📂 Open").clicked() {
                    let _ = std::fs::create_dir_all(&dir);
                    let _ = std::process::Command::new(if cfg!(windows) { "explorer" } else { "xdg-open" }).arg(&dir).spawn();
                }
            });
            if found.is_empty() {
                ui.weak("No skins in the folder yet.");
            } else {
                ui.label(format!("In the folder: {}", found.iter().map(|s| s.name.as_str()).collect::<Vec<_>>().join(", ")));
            }
            if ui.button("Install skins into the game").clicked() {
                self.status = match gamedata::skins::install(&root) {
                    Ok(s) if s.is_empty() => "No skins found (need a .dff and .txd with the same name)".into(),
                    Ok(s) => format!("Installed {} skin(s). Restart the game to use them; pick one here or in the F7 menu.", s.len()),
                    Err(e) => format!("Skin install failed: {e}"),
                };
            }
            ui.weak("Other players get your skins from the server. Uses the game's special character slots 6-10.");
        });
    }

    fn ui_host(&mut self, ui: &mut egui::Ui) {
        let running = self.host.as_ref().is_some_and(|h| h.is_running());
        ui.heading("Host a server");
        ui.add_enabled_ui(!running, |ui| {
            egui::Grid::new("hostcfg").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                let h = &mut self.settings.host;
                ui.label("Server name");
                ui.text_edit_singleline(&mut h.name);
                ui.end_row();
                ui.label("Port");
                ui.add(egui::DragValue::new(&mut h.port).range(1024..=65535));
                ui.end_row();
                ui.label("Max players");
                ui.add(egui::DragValue::new(&mut h.max_players).range(1..=64));
                ui.end_row();
                ui.label("Master server");
                ui.checkbox(&mut h.master, "Master server (accept server registrations)");
                ui.end_row();
                ui.label("Traffic per player");
                ui.add(egui::DragValue::new(&mut h.traffic_per_player).range(0..=40));
                ui.end_row();
                ui.label("Pedestrians per player");
                ui.add(egui::DragValue::new(&mut h.peds_per_player).range(0..=server::MAX_PEDS_PER_PLAYER));
                ui.end_row();
                ui.label("Mods");
                ui.checkbox(&mut h.share_mods, "Share players' custom vehicles and skins");
                ui.end_row();
                ui.label("List on master");
                let mut reg = h.register_with.clone().unwrap_or_default();
                if ui.add(egui::TextEdit::singleline(&mut reg).hint_text("optional host[:7790]")).changed() {
                    h.register_with = (!reg.trim().is_empty()).then_some(reg);
                }
                ui.end_row();
            });
        });
        ui.horizontal(|ui| {
            let external = self.external_server.is_some();
            if !running && !external {
                if ui.button(RichText::new("▶ Start server").size(16.0)).clicked() {
                    self.start_host();
                }
            } else if ui.button(RichText::new("■ Stop server").size(16.0)).clicked() {
                self.stop_host();
            }
            if (running || external) && ui.button("▶ Join my server").clicked() {
                self.connect(format!("127.0.0.1:{}", self.settings.host.port));
            }
            if external {
                ui.label("A standalone server is using this port; settings above apply the next time you start from here.");
            }
            if let Some(e) = &self.host_error {
                ui.colored_label(Color32::RED, e);
            }
        });
        ui.separator();
        let Some(h) = &self.host else { return };
        let st = h.status.lock().unwrap().clone();
        ui.horizontal(|ui| {
            ui.label(format!("Players: {}", st.players.len()));
            ui.separator();
            ui.label(format!("Player vehicles: {}", st.vehicles));
            ui.separator();
            ui.label(format!("Traffic cars: {}", st.traffic));
            ui.separator();
            if st.total_missions > 0 {
                ui.label(format!("Campaign: {}/{} missions", st.completed_missions, st.total_missions));
                ui.separator();
                ui.label(format!("Active: {}", st.mission.clone().unwrap_or_else(|| "none".into())));
            }
        });
        egui::Grid::new("hostplayers").striped(true).num_columns(4).show(ui, |ui| {
            for hd in ["ID", "Name", "Model", "Position / seat"] {
                ui.strong(hd);
            }
            ui.end_row();
            for p in &st.players {
                ui.label(p.id.to_string());
                ui.label(&p.name);
                ui.label(self.ped_label(p.skin));
                let seat = p.in_vehicle.map(|(v, s)| format!("  in vehicle {v} ({s:?})")).unwrap_or_default();
                ui.label(format!("{:.0}, {:.0}, {:.0}{seat}", p.pos.x, p.pos.y, p.pos.z));
                ui.end_row();
            }
        });
        ui.separator();
        if ui.button("🗑 Clear server log").clicked() {
            h.status.lock().unwrap().log.clear();
        }
        egui::ScrollArea::vertical().stick_to_bottom(true).show(ui, |ui| {
            for l in &st.log {
                ui.monospace(l);
            }
        });
        ui.ctx().request_repaint_after(Duration::from_millis(500));
    }

    fn ui_settings(&mut self, ui: &mut egui::Ui) {
        ui.heading("Settings");
        egui::Grid::new("settings").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            ui.label("GTA San Andreas folder");
            if ui.add(egui::TextEdit::singleline(&mut self.settings.game_dir).desired_width(520.0)).lost_focus() {
                self.settings.save();
                self.reload_game_data();
            }
            ui.end_row();
            ui.label("Game exe");
            let ok = self.exe_version == ExeVersion::V1_0Us;
            ui.colored_label(if ok { theme::GOOD } else { theme::WARN }, self.exe_version.describe());
            ui.end_row();
            if cfg!(not(windows)) {
                ui.label("Proton");
                let protons = launch::find_protons();
                let cur = self.settings.proton.clone();
                egui::ComboBox::from_id_salt("proton").selected_text(if cur.is_empty() { "(choose)".to_string() } else { cur.clone() }).width(520.0).show_ui(ui, |ui| {
                    for p in protons {
                        let s = p.display().to_string();
                        if ui.selectable_label(s == cur, &s).clicked() {
                            self.settings.proton = s;
                            self.settings.save();
                        }
                    }
                });
                ui.end_row();
                ui.label("Proton prefix");
                ui.add(egui::TextEdit::singleline(&mut self.settings.compat_data).desired_width(520.0));
                ui.end_row();
            }
        });
        ui.add_space(8.0);
        if ui.checkbox(&mut self.settings.limit_fps, "Limit the game to 60 frames a second (faster breaks its car physics)").changed() {
            self.settings.save();
        }
        if ui.checkbox(&mut self.settings.share_mods, "Share custom vehicles and skins with other players when joining a server").changed() {
            self.settings.save();
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button("Reload game data").clicked() {
                self.settings.save();
                self.reload_game_data();
            }
            if ui.button("Install mod files into game folder").clicked() {
                self.status = match launch::install_mod_files(&self.settings) {
                    Ok(s) => s,
                    Err(e) => format!("Install failed: {e}"),
                };
            }
            if ui.button("Check for updates").clicked() {
                self.check_updates(true);
            }
        });
        ui.label(&self.status);
        ui.add_space(12.0);
        ui.label(format!("Loaded {} character models and {} clothing items.", self.peds.len(), self.clothes.len()));
        if self.exe_version != ExeVersion::V1_0Us {
            ui.add_space(8.0);
            ui.label(RichText::new("Why a downgrade is needed").strong());
            ui.label(
                "The in-game client patches gta_sa.exe 1.0 US memory directly (like SA-MP and MTA). \
                 The Steam v3.0 exe has a different layout. Use a SA downgrader to make a 1.0 US gta_sa.exe \
                 in the game folder. The launcher picks gta_sa.exe over gta-sa.exe automatically.",
            );
        }
    }
}

/// Get everyone's custom vehicles and skins before the game starts. Returns
/// something to tell the player.
fn swap_mods(s: &Settings, addr: &str, say: &dyn Fn(String)) -> Option<String> {
    use gamedata::shared;
    let game = GameInstall::new(&s.game_dir);
    let vehicles = game.vehicles().ok()?;
    let outcome = if s.share_mods {
        say("Checking the server for custom vehicles and skins...".into());
        shared::sync(&game.root, &vehicles, addr, &s.mods_id, &s.player_name, say)
    } else {
        shared::forget(&game.root).map(|_| Default::default()).map_err(|e| e.to_string())
    };
    // also picks up whatever's been put in the folders by hand
    let rebuilt = shared::rebuild(&game.root, &vehicles);
    match (outcome, rebuilt) {
        (_, Err(e)) => Some(format!("Couldn't install the server's mods: {e}.")),
        (Err(e), _) => Some(format!("Mods weren't shared: {e}.")),
        (Ok(o), _) if !o.new.is_empty() => Some(format!("New from the server: {}.", o.new.join(", "))),
        (Ok(o), _) if o.sent > 0 => Some("Your mods are now on the server.".into()),
        _ => None,
    }
}

/// One row of the server list: framed, with content laid out left to right.
fn server_card(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    theme::card(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(add);
    });
    ui.add_space(6.0);
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        theme::follow_system(ui.ctx());
        self.poll_background();
        self.status_panel.refresh(&self.settings.game_dir);
        ui.ctx().request_repaint_after(Duration::from_secs(1));
        if self.scanning > 0 {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
        if self.last_update_check.elapsed() > UPDATE_CHECK_EVERY {
            self.check_updates(false);
        }
        if self.last_probe.elapsed() > Duration::from_secs(3) {
            self.probe_local_server();
        }
        if self.auto_refresh && self.tab == Tab::Play && self.last_refresh.elapsed() > Duration::from_secs(10) {
            self.refresh_servers();
        }
        let bar_frame = |ui: &egui::Ui| egui::Frame::new().fill(ui.visuals().panel_fill).inner_margin(egui::Margin::symmetric(16, 10));
        egui::Panel::top("tabs").frame(bar_frame(ui)).show(ui, |ui| {
            ui.horizontal(|ui| {
                if let Some(logo) = &self.logo {
                    ui.add(egui::Image::new(logo).fit_to_exact_size(egui::vec2(56.0, 56.0))).on_hover_text("SA Co-op");
                }
                ui.add_space(10.0);
                ui.spacing_mut().button_padding = egui::vec2(16.0, 6.0);
                ui.spacing_mut().item_spacing.x = 4.0;
                for (t, name) in [(Tab::Play, "Servers"), (Tab::Character, "Character"), (Tab::Vehicles, "Vehicles"), (Tab::Mods, "Mods"), (Tab::Host, "Host"), (Tab::Status, "Status & logs"), (Tab::Settings, "Settings")] {
                    if theme::tab(ui, self.tab == t, name).clicked() {
                        if t == Tab::Mods {
                            self.mods.opened();
                        }
                        if t == Tab::Vehicles {
                            self.vehicles.opened();
                        }
                        self.tab = t;
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if self.status_panel.badge(ui).clicked() {
                        self.tab = Tab::Status;
                    }
                });
            });
            ui.add_space(8.0);
            theme::card(ui, |ui| self.server_bar(ui));
            self.update_bar(ui);
        });
        egui::Panel::bottom("statusbar").frame(bar_frame(ui).inner_margin(egui::Margin::symmetric(16, 6))).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.weak(if self.status.is_empty() { "Ready" } else { self.status.as_str() });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.weak(format!("v{} · protocol {}", env!("CARGO_PKG_VERSION"), PROTOCOL_VERSION));
                });
            });
        });
        match self.tab {
            Tab::Character => self.ui_character(ui),
            Tab::Vehicles => {
                let game = self.game();
                self.vehicles.ui(ui, &game, &self.settings.game_dir);
            }
            tab => {
                let central = egui::Frame::new().fill(ui.visuals().panel_fill).inner_margin(egui::Margin::symmetric(18, 12));
                egui::CentralPanel::default().frame(central).show(ui, |ui| match tab {
                    Tab::Play => self.ui_play(ui),
                    Tab::Host => self.ui_host(ui),
                    Tab::Status => {
                        let hosted = self.host.as_ref().map(|h| h.status.lock().unwrap().log.iter().cloned().collect());
                        if self.status_panel.ui(ui, hosted) {
                            if let Some(h) = &self.host {
                                h.status.lock().unwrap().log.clear();
                            }
                        }
                    }
                    Tab::Settings => self.ui_settings(ui),
                    Tab::Mods => {
                        let game = self.game();
                        self.mods.ui(ui, &game);
                    }
                    Tab::Character | Tab::Vehicles => {}
                });
            }
        }
    }

    fn on_exit(&mut self) {
        self.settings.save();
        if let Some(mut h) = self.host.take() {
            h.stop();
        }
    }
}
