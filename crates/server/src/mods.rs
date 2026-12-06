//! Keeps the players' custom vehicles and skins and hands them out; see
//! `gamedata::shared`. Files live in `<data>/mods/`, named by their contents.

use gamedata::shared::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

const MAX_VISITORS: usize = 8;
const MAX_OWNERS: usize = 64;

#[derive(Serialize, Deserialize, Clone, Default)]
struct Owner {
    player: String,
    mods: Vec<Package>,
}

struct Store {
    dir: PathBuf,
    /// by the owner's secret
    owners: Mutex<BTreeMap<String, Owner>>,
    visitors: AtomicUsize,
    /// names this run's unfinished uploads
    uploads: AtomicUsize,
    news: Sender<String>,
}

/// Serve on TCP `port` until `stop`. Announcements for the players go to `news`.
pub fn start(port: u16, data: &Path, stop: Arc<AtomicBool>, news: Sender<String>) -> io::Result<JoinHandle<()>> {
    let listener = TcpListener::bind(("0.0.0.0", port))?;
    listener.set_nonblocking(true)?;
    let dir = data.join("mods");
    fs::create_dir_all(&dir)?;
    let owners = match fs::read(dir.join("index.json")) {
        Ok(b) => serde_json::from_slice(&b)?,
        Err(_) => BTreeMap::new(),
    };
    for e in fs::read_dir(&dir)?.flatten() {
        if e.path().extension().is_some_and(|x| x == "part") {
            let _ = fs::remove_file(e.path());
        }
    }
    let store = Arc::new(Store { dir, owners: Mutex::new(owners), visitors: AtomicUsize::new(0), uploads: AtomicUsize::new(0), news });
    std::thread::Builder::new().name("sa-coop-mods".into()).spawn(move || {
        while !stop.load(Ordering::Relaxed) {
            let Ok((s, addr)) = listener.accept() else {
                std::thread::sleep(Duration::from_millis(50));
                continue;
            };
            if store.visitors.load(Ordering::Relaxed) >= MAX_VISITORS {
                continue;
            }
            store.visitors.fetch_add(1, Ordering::Relaxed);
            let leave = Leave(store.clone());
            let _ = std::thread::Builder::new().name("sa-coop-mods".into()).spawn(move || {
                if let Err(e) = leave.0.visit(s) {
                    log::info!("mod sharing with {addr}: {e}");
                }
            });
        }
    })
}

struct Leave(Arc<Store>);

impl Drop for Leave {
    fn drop(&mut self) {
        self.0.visitors.fetch_sub(1, Ordering::Relaxed);
    }
}

fn bad(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why)
}

impl Store {
    fn file(&self, hash: &str) -> PathBuf {
        self.dir.join(hash)
    }

    fn has(&self, f: &ModFile) -> bool {
        self.file(&f.hash).metadata().is_ok_and(|m| m.len() == f.size as u64)
    }

    fn complete(&self, p: &Package) -> bool {
        p.files.iter().all(|f| self.has(f))
    }

    fn visit(&self, mut s: TcpStream) -> io::Result<()> {
        s.set_nonblocking(false)?;
        s.set_read_timeout(Some(PATIENCE))?;
        s.set_write_timeout(Some(PATIENCE))?;
        let hello: Hello = receive(&mut s)?;
        if hello.magic != MAGIC || !is_hash(&hello.owner) {
            return Err(bad("not a launcher"));
        }
        let player = match clean_name(&hello.player) {
            p if p.is_empty() => "Player".to_string(),
            p => p,
        };
        if hello.mods.len() > MAX_MODS || !hello.mods.iter().all(Package::is_sane) {
            return send(&mut s, &Need { refused: Some("the server couldn't accept your mods".into()), hashes: vec![] });
        }
        let before: Vec<bool> = hello.mods.iter().map(|p| self.complete(p)).collect();
        if !self.register(&hello.owner, Owner { player: player.clone(), mods: hello.mods.clone() })? {
            return send(&mut s, &Need { refused: Some("the server has no room for more mods".into()), hashes: vec![] });
        }

        // what we lack
        let mut need: BTreeMap<String, u32> = BTreeMap::new();
        for f in hello.mods.iter().flat_map(|p| &p.files).filter(|f| !self.has(f)) {
            need.insert(f.hash.clone(), f.size);
        }
        send(&mut s, &Need { refused: None, hashes: need.keys().cloned().collect() })?;
        for (hash, size) in &need {
            let tmp = self.dir.join(format!("{}.part", self.uploads.fetch_add(1, Ordering::Relaxed)));
            let got = take(&mut s, &tmp, hash, *size).and_then(|_| fs::rename(&tmp, self.file(hash)));
            if got.is_err() {
                let _ = fs::remove_file(&tmp);
            }
            got?;
        }
        let new: Vec<&str> = hello.mods.iter().zip(before).filter(|(p, had)| !had && self.complete(p)).map(|(p, _)| p.name.as_str()).collect();
        if !new.is_empty() {
            let _ = self.news.send(format!("{player} shared {}. Restart the game to see it.", new.join(", ")));
        }

        // what everyone else has
        let mut mods = vec![];
        for (id, o) in self.owners.lock().unwrap_or_else(|e| e.into_inner()).iter() {
            for p in o.mods.iter().filter(|p| *id != hello.owner && self.complete(p)) {
                // the same mod from two people counts once
                let twice = |q: &Package| q.files == p.files && q.replaces == p.replaces;
                if !hello.mods.iter().any(twice) && !mods.iter().any(|m: &Shared| twice(&m.package)) {
                    mods.push(Shared { from: o.player.clone(), package: p.clone() });
                }
            }
        }
        send(&mut s, &Listing { mods: mods.clone() })?;
        let want: Want = receive(&mut s)?;
        let offered: HashSet<&str> = mods.iter().flat_map(|m| &m.package.files).map(|f| f.hash.as_str()).collect();
        let mut sent = HashSet::new();
        for h in &want.hashes {
            if !offered.contains(h.as_str()) || !sent.insert(h) {
                return Err(bad("asked for something not offered"));
            }
            io::copy(&mut fs::File::open(self.file(h))?, &mut s)?;
        }
        s.flush()
    }

    /// Note a player's mods in place of those they had. False: no room.
    fn register(&self, id: &str, owner: Owner) -> io::Result<bool> {
        let mut owners = self.owners.lock().unwrap_or_else(|e| e.into_inner());
        let mut next = owners.clone();
        if owner.mods.is_empty() {
            next.remove(id);
        } else {
            next.insert(id.to_string(), owner);
        }
        let files: BTreeMap<&str, u64> = next.values().flat_map(|o| &o.mods).flat_map(|p| &p.files).map(|f| (f.hash.as_str(), f.size as u64)).collect();
        if next.len() > MAX_OWNERS || files.values().sum::<u64>() > MAX_TOTAL {
            return Ok(false);
        }
        let tmp = self.dir.join("index.new");
        fs::write(&tmp, serde_json::to_vec_pretty(&next)?)?;
        fs::rename(&tmp, self.dir.join("index.json"))?;
        // files nobody has any more
        for e in fs::read_dir(&self.dir)?.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if is_hash(&name) && !files.contains_key(name.as_str()) {
                let _ = fs::remove_file(e.path());
            }
        }
        *owners = next;
        Ok(true)
    }
}

/// Receive a file, checking it's what was promised.
fn take(s: &mut TcpStream, to: &Path, hash: &str, size: u32) -> io::Result<()> {
    let mut out = fs::File::create(to)?;
    let mut h = Hasher::new();
    let mut left = size as usize;
    let mut buf = vec![0u8; 64 * 1024];
    while left > 0 {
        let want = left.min(buf.len());
        let n = s.read(&mut buf[..want])?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        h.add(&buf[..n]);
        out.write_all(&buf[..n])?;
        left -= n;
    }
    if h.hex() == hash {
        Ok(())
    } else {
        Err(bad("a file arrived damaged"))
    }
}
