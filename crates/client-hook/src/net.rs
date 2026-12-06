//! Network thread: owns the UDP socket and reliability channel. The game
//! thread only touches the two queues.

use protocol::{Appearance, Channel, ClientMsg, ClientStatus, ServerMsg, PROTOCOL_VERSION};
use std::collections::VecDeque;
use std::net::{ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Default)]
pub struct Net {
    pub inbox: Mutex<VecDeque<ServerMsg>>,
    outbox: Mutex<VecDeque<(ClientMsg, bool)>>,
    pub connected: AtomicBool,
    pub ping_ms: AtomicU32,
    pub status: Mutex<ClientStatus>,
    /// latest appearance (sent in the Hello when reconnecting)
    pub current_appearance: Mutex<Option<Appearance>>,
}

impl Net {
    pub fn send(&self, msg: ClientMsg, reliable: bool) {
        self.outbox.lock().unwrap().push_back((msg, reliable));
    }
    pub fn drain(&self) -> Vec<ServerMsg> {
        self.inbox.lock().unwrap().drain(..).collect()
    }
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

fn set_state(net: &Net, state: impl Into<String>) {
    let state = state.into();
    crate::log!("connection: {state}");
    net.status.lock().unwrap().state = state;
}

/// Writes status.json for the launcher once a second while the game runs.
fn status_writer(net: Arc<Net>) {
    loop {
        std::thread::sleep(Duration::from_secs(1));
        let Some(dir) = crate::log::dir() else { continue };
        let json = {
            let mut st = net.status.lock().unwrap();
            st.updated_ms = now_ms();
            st.connected = net.connected.load(Ordering::Relaxed);
            st.ping_ms = net.ping_ms.load(Ordering::Relaxed);
            st.in_world = crate::game::player_ped().is_some() && !crate::game::game_paused();
            serde_json::to_string_pretty(&*st).unwrap_or_default()
        };
        let tmp = dir.join("status.json.tmp");
        if std::fs::write(&tmp, json).is_ok() {
            let _ = std::fs::rename(&tmp, dir.join("status.json"));
        }
    }
}

pub fn start(server: String, name: String, appearance: Appearance) -> Arc<Net> {
    let net = Arc::new(Net::default());
    {
        let mut st = net.status.lock().unwrap();
        st.server = server.clone();
        st.name = name.clone();
        st.state = "connecting".into();
    }
    let w = net.clone();
    std::thread::spawn(move || status_writer(w));
    let n = net.clone();
    std::thread::spawn(move || loop {
        let appearance = n.current_appearance.lock().unwrap().clone().unwrap_or_else(|| appearance.clone());
        if let Err(e) = run(&n, &server, name.clone(), appearance) {
            crate::log!("network thread stopped: {e}");
            let rejected = n.status.lock().unwrap().state.starts_with("rejected");
            if !rejected {
                let hint = if n.connected.load(Ordering::Relaxed) {
                    format!("disconnected: {e}")
                } else {
                    format!("no response from {server} - check the address, that the server is running, and firewall/port forwarding (UDP)")
                };
                set_state(&n, hint);
            }
            n.connected.store(false, Ordering::Relaxed);
            // Keep trying: the server may be restarting or updating.
            std::thread::sleep(Duration::from_secs(if rejected { 10 } else { 3 }));
            set_state(&n, format!("reconnecting to {server}"));
            continue;
        }
        return; // clean shutdown (Bye)
    });
    net
}

fn run(net: &Net, server: &str, name: String, appearance: Appearance) -> std::io::Result<()> {
    let addr = server
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "bad server address"))?;
    let sock = UdpSocket::bind("0.0.0.0:0")?;
    sock.connect(addr)?;
    sock.set_read_timeout(Some(Duration::from_millis(5)))?;
    crate::log!("connecting to {addr} as {name}");

    let mut chan = Channel::new();
    sock.send(&chan.send(&ClientMsg::Hello { version: PROTOCOL_VERSION, name, appearance }, true))?;

    let mut buf = vec![0u8; 64 * 1024];
    let mut last_poll = Instant::now();
    let mut last_ping = Instant::now();
    let mut last_rx = Instant::now();
    loop {
        match sock.recv(&mut buf) {
            Ok(n) => {
                last_rx = Instant::now();
                if let Some(msg) = chan.receive::<ServerMsg>(&buf[..n]) {
                    match msg {
                        ServerMsg::Pong { t } => net.ping_ms.store(now_ms().saturating_sub(t) as u32, Ordering::Relaxed),
                        ServerMsg::Welcome { your_id, ref server_name, .. } => {
                            net.connected.store(true, Ordering::Relaxed);
                            net.status.lock().unwrap().my_id = Some(your_id);
                            set_state(net, format!("connected to '{server_name}'"));
                            net.inbox.lock().unwrap().push_back(msg);
                        }
                        ServerMsg::Rejected { ref reason } => {
                            set_state(net, format!("rejected: {reason}"));
                            net.inbox.lock().unwrap().push_back(msg);
                            return Err(std::io::Error::other("rejected by server"));
                        }
                        m => net.inbox.lock().unwrap().push_back(m),
                    }
                }
            }
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(_) => {} // ICMP unreachable while the server restarts etc.
        }

        let out: Vec<_> = net.outbox.lock().unwrap().drain(..).collect();
        for (msg, reliable) in out {
            let bye = matches!(msg, ClientMsg::Bye);
            let _ = sock.send(&chan.send(&msg, reliable));
            if bye {
                return Ok(());
            }
        }
        if last_poll.elapsed() >= Duration::from_millis(50) {
            last_poll = Instant::now();
            for b in chan.poll::<ClientMsg>() {
                let _ = sock.send(&b);
            }
        }
        if last_ping.elapsed() >= Duration::from_secs(1) {
            last_ping = Instant::now();
            let _ = sock.send(&chan.send(&ClientMsg::Ping { t: now_ms() }, false));
        }
        if last_rx.elapsed() > Duration::from_secs(12) {
            return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "lost connection to server"));
        }
    }
}
