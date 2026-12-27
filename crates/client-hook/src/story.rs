//! The game's side of linked story missions: hooks on the script engine, and
//! reading and showing what a mission puts on screen. `sync/linked.rs` decides
//! what to do with it.
//!
//! How missions are held back and which engine functions carry them was learned
//! from https://github.com/Karimov-Akbar/sa-coop (MIT, (c) 2026 Karimov-Akbar),
//! which targets the same 1.0 US exe. This is our own implementation.

use crate::game::{self, op, Cmd, Handle};
use crate::mem::{self, read, write, Detour};
use protocol::story::{missing, StoryArea, StoryBlip, StoryEvent, TextKind, MAX_STORY_AREAS, MAX_STORY_BLIPS, MAX_STORY_TEXT};
use protocol::Vec3;
use std::ffi::c_char;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// `call CRunningScript::Process` in CTheScripts::Process, its only caller.
const CALL_SCRIPT_PROCESS: usize = 0x0046_A21B;
/// `call CTheScripts::IsPlayerOnAMission` where the radar and the markers in
/// the world leave out missions' start points.
const CALLS_RADAR_ON_MISSION: [usize; 2] = [0x0058_6D81, 0x0058_5C4E];
const FN_CAN_START_MISSION: usize = 0x0060_9590;
const FN_HIGHLIGHT_AREA: usize = 0x0048_5E00;
const FN_LOAD_CUTSCENE: usize = 0x004D_5E80;
const FN_START_CUTSCENE: usize = 0x005B_1460;
const FN_SKIP_CUTSCENE: usize = 0x005B_1700;
const FN_MESSAGE: usize = 0x0069_F0B0;
const FN_MESSAGE_NOW: usize = 0x0069_F1E0;
const FN_MESSAGE_NUM: usize = 0x0069_E360;
const FN_MESSAGE_NOW_NUM: usize = 0x0069_E4E0;
const FN_BIG: usize = 0x0069_F2B0;
const FN_BIG_QUEUED: usize = 0x0069_F370;
const FN_BIG_NUM: usize = 0x0069_E5F0;
const FN_BIG_QUEUED_NUM: usize = 0x0069_E6E0;
const FN_CLEAR: usize = 0x0069_DCD0;
const FN_CLEAR_SMALL: usize = 0x0069_DD30;

const ACTIVE_SCRIPTS: usize = 0x00A8_B42C;
const MAIN_SCRIPT_SIZE: usize = 0x00A4_44C4;
const RADAR_TRACES: usize = 0x00BA_86F0;
const NUM_TRACES: usize = 175;
const TRACE_SIZE: usize = 0x28;
const CUTSCENE_RUNNING: usize = 0x00B5_F851;
const CUTSCENE_OFFSET: usize = 0x00BC_4034;
const FADE_ALPHA: usize = 0x00B6_F028 + 0xBFC;
const PAD_CONTROLS_OFF: usize = game::PAD0 + 0x10E;
const CURRENT_AREA: usize = 0x00B7_2914;
const LAST_PASSED: usize = 0x00B7_8A00;
const MONEY: usize = 0x00B7_CE50;
const ENTITY_AREA: usize = 0x2F;

const RS_NEXT: usize = 0x00;
const RS_NAME: usize = 0x08;
const RS_IP: usize = 0x14;
const RS_EXTERNAL: usize = 0xC7;
const RS_IS_MISSION: usize = 0xDC;

/// Threads of main.scm that only start side activities: each player's own.
const SIDE_THREADS: [&str; 18] = [
    "gym", "trace", "hotr", "kicks", "bloodr", "tri", "psch", "bikes", "bschoo", "shoot", "trucks", "quarrys", "trainsl", "adplane", "psave1", "gfagnt", "valet", "mob_ran",
];
/// Side activities' missions: each player's own as well.
const SIDE_MISSIONS: [&str; 32] = [
    "none", "dual", "shtr", "grav", "otb", "pool2", "lowr", "zero5", "shrange", "gymls", "gymsf", "gymlv", "truck", "quarry", "boat", "bskool", "taxiodd", "ambulan", "firetru", "copcar",
    "burgjb", "freight", "pimp", "blood", "kicksta", "tria", "bcour", "mtbiker", "stunt", "cprace", "buypro1", "noname",
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Role {
    /// alone, or not connected: the game as it always was
    Solo,
    Host,
    Partner,
}

static ROLE: AtomicU8 = AtomicU8::new(Role::Solo as u8);
/// partner: the host's start points are on our radar, ours are hidden
static HIDE_CONTACTS: AtomicBool = AtomicBool::new(false);
static READY: AtomicBool = AtomicBool::new(false);
/// the script the engine is running right now
static CURRENT: AtomicUsize = AtomicUsize::new(0);
static ORIG_SCRIPT_PROCESS: AtomicUsize = AtomicUsize::new(0);
static ORIG_ON_MISSION: AtomicUsize = AtomicUsize::new(0);
/// inside an original we called: what it calls in turn is part of the same thing
static DEPTH: AtomicUsize = AtomicUsize::new(0);
static OUT: Mutex<Vec<StoryEvent>> = Mutex::new(Vec::new());

#[derive(Clone, Copy)]
struct Seen {
    area: StoryArea,
    at: Instant,
    mission: bool,
}
static AREAS: Mutex<Vec<Seen>> = Mutex::new(Vec::new());

#[derive(Default)]
struct Gate {
    /// everyone else, and where they are
    partners: Vec<(String, Option<Vec3>)>,
    waiting: Option<(StoryArea, Instant)>,
    /// start here without waiting, until then
    go: Option<(StoryArea, Instant)>,
}
static GATE: Mutex<Gate> = Mutex::new(Gate { partners: Vec::new(), waiting: None, go: None });

pub fn role() -> Role {
    match ROLE.load(Ordering::Relaxed) {
        1 => Role::Host,
        2 => Role::Partner,
        _ => Role::Solo,
    }
}

pub fn set_role(r: Role) {
    let r = if READY.load(Ordering::Relaxed) { r } else { Role::Solo };
    if role() != r {
        crate::log!("story: {r:?}");
        ROLE.store(r as u8, Ordering::Relaxed);
        if let Ok(mut g) = GATE.lock() {
            *g = Gate::default();
        }
        if let Ok(mut o) = OUT.lock() {
            o.clear();
        }
    }
}

pub fn hide_contacts(on: bool) {
    HIDE_CONTACTS.store(on, Ordering::Relaxed);
}

// ---------------------------------------------------------------- scripts

unsafe fn text8(addr: usize) -> String {
    let b: [u8; 8] = read(addr);
    b.iter().take_while(|c| **c != 0).map(|c| c.to_ascii_lowercase() as char).collect()
}

fn mission_script() -> Option<String> {
    unsafe {
        let mut s: usize = read(ACTIVE_SCRIPTS);
        for _ in 0..200 {
            if s == 0 {
                break;
            }
            if read::<u8>(s + RS_IS_MISSION) != 0 {
                return Some(text8(s + RS_NAME));
            }
            s = read(s + RS_NEXT);
        }
        None
    }
}

/// Any mission of this game's own, side activities too.
pub fn busy_with_own() -> bool {
    mission_script().is_some()
}

/// The story mission this game is running.
pub fn story_mission() -> Option<String> {
    mission_script().filter(|n| !SIDE_MISSIONS.contains(&n.as_str()))
}

/// Is the engine in a script that speaks for the story: main.scm's own or a
/// mission, not a shop's or another mod's?
fn story_speaks() -> bool {
    let s = CURRENT.load(Ordering::Relaxed);
    if s == 0 || role() != Role::Host {
        return false;
    }
    unsafe {
        let ip: usize = read(s + RS_IP);
        read::<u8>(s + RS_EXTERNAL) == 0 && (game::SCRIPT_SPACE..game::SCRIPT_SPACE + 269_000).contains(&ip) && story_mission().is_some()
    }
}

fn say(e: StoryEvent) {
    if DEPTH.load(Ordering::Relaxed) > 0 {
        return;
    }
    if let Ok(mut o) = OUT.lock() {
        if o.len() < 256 {
            o.push(e);
        }
    }
}

pub fn take_said() -> Vec<StoryEvent> {
    OUT.lock().map(|mut o| std::mem::take(&mut *o)).unwrap_or_default()
}

extern "thiscall" fn hk_script_process(script: usize) {
    let before = CURRENT.swap(script, Ordering::Relaxed);
    let f: extern "thiscall" fn(usize) = unsafe { std::mem::transmute(ORIG_SCRIPT_PROCESS.load(Ordering::Relaxed)) };
    f(script);
    CURRENT.store(before, Ordering::Relaxed);
}

extern "C" fn hk_radar_on_mission() -> u8 {
    let f: extern "C" fn() -> u8 = unsafe { std::mem::transmute(ORIG_ON_MISSION.load(Ordering::Relaxed)) };
    if HIDE_CONTACTS.load(Ordering::Relaxed) { 1 } else { f() }
}

/// Run the original of a detoured function.
macro_rules! original {
    ($d:expr, $t:ty, $($a:expr),*) => {{
        let d = $d.get().expect("installed");
        unsafe {
            d.disable();
            let f: $t = std::mem::transmute(d.addr);
            DEPTH.fetch_add(1, Ordering::Relaxed);
            let r = f($($a),*);
            DEPTH.fetch_sub(1, Ordering::Relaxed);
            d.enable();
            r
        }
    }};
}

static D_CAN_START: OnceLock<Detour> = OnceLock::new();
static D_HIGHLIGHT: OnceLock<Detour> = OnceLock::new();
static D_LOAD_CS: OnceLock<Detour> = OnceLock::new();
static D_START_CS: OnceLock<Detour> = OnceLock::new();
static D_MSG: OnceLock<Detour> = OnceLock::new();
static D_MSG_NOW: OnceLock<Detour> = OnceLock::new();
static D_MSG_NUM: OnceLock<Detour> = OnceLock::new();
static D_MSG_NOW_NUM: OnceLock<Detour> = OnceLock::new();
static D_BIG: OnceLock<Detour> = OnceLock::new();
static D_BIG_Q: OnceLock<Detour> = OnceLock::new();
static D_BIG_NUM: OnceLock<Detour> = OnceLock::new();
static D_BIG_Q_NUM: OnceLock<Detour> = OnceLock::new();
static D_CLEAR: OnceLock<Detour> = OnceLock::new();
static D_CLEAR_SMALL: OnceLock<Detour> = OnceLock::new();

// ------------------------------------------------------- starting a mission

/// CPlayerPed::CanPlayerStartMission: what every mission trigger asks first.
extern "thiscall" fn hk_can_start(player: usize) -> u8 {
    let ok = original!(D_CAN_START, extern "thiscall" fn(usize) -> u8, player);
    let s = CURRENT.load(Ordering::Relaxed);
    if ok == 0 || s == 0 || role() == Role::Solo {
        return ok;
    }
    unsafe {
        let ip: usize = read(s + RS_IP);
        let main = read::<u32>(MAIN_SCRIPT_SIZE).min(200_000) as usize;
        let of_the_story = read::<u8>(s + RS_IS_MISSION) == 0 && read::<u8>(s + RS_EXTERNAL) == 0 && (game::SCRIPT_SPACE..game::SCRIPT_SPACE + main).contains(&ip);
        if !of_the_story || SIDE_THREADS.contains(&text8(s + RS_NAME).as_str()) {
            return ok;
        }
    }
    (role() == Role::Host && everyone_here(player)) as u8
}

/// Host: is everyone at the marker we stand in? Without a marker (a phone
/// call, something the story does by itself) there's nowhere to wait.
fn everyone_here(player: usize) -> bool {
    let Some(area) = marker_at(unsafe { game::position(player) }) else { return true };
    let Ok(mut g) = GATE.lock() else { return true };
    if missing(&area, &g.partners).is_empty() || g.go.is_some_and(|(a, until)| Instant::now() < until && same_place(&a, &area)) {
        g.waiting = None;
        return true;
    }
    g.waiting = Some((area, Instant::now()));
    false
}

fn same_place(a: &StoryArea, b: &StoryArea) -> bool {
    ((a.x1 + a.x2) - (b.x1 + b.x2)).abs() < 6.0 && ((a.y1 + a.y2) - (b.y1 + b.y2)).abs() < 6.0
}

fn marker_at(p: Vec3) -> Option<StoryArea> {
    let contact = contacts().find(|(_, c)| (*c - p).length_2d() < 2.0 && (c.z - p.z).abs() < 3.0).map(|(_, c)| StoryArea::around(c, 1.5));
    contact.or_else(|| AREAS.lock().ok()?.iter().find(|a| a.at.elapsed() < Duration::from_secs(1) && a.area.holds(p, 0.0)).map(|a| a.area))
}

pub fn set_partners(list: Vec<(String, Option<Vec3>)>) {
    if let Ok(mut g) = GATE.lock() {
        g.partners = list;
    }
}

/// Host: the marker it's being held at, and who for.
pub fn waiting() -> Option<(StoryArea, Vec<String>)> {
    let g = GATE.lock().ok()?;
    let (area, at) = g.waiting?;
    (at.elapsed() < Duration::from_millis(1500)).then(|| (area, missing(&area, &g.partners).into_iter().map(String::from).collect()))
}

pub fn start_now() {
    if let Ok(mut g) = GATE.lock() {
        if let Some((area, _)) = g.waiting.take() {
            g.go = Some((area, Instant::now() + Duration::from_secs(15)));
        }
    }
}

// ----------------------------------------------------------- markers, blips

type HighlightFn = extern "C" fn(u32, f32, f32, f32, f32, f32);

extern "C" fn hk_highlight(id: u32, x1: f32, y1: f32, x2: f32, y2: f32, z: f32) {
    let s = CURRENT.load(Ordering::Relaxed);
    if s != 0 && role() == Role::Host && unsafe { read::<u8>(s + RS_EXTERNAL) } == 0 {
        let seen = Seen { area: StoryArea { x1, y1, x2, y2, z }, at: Instant::now(), mission: unsafe { read::<u8>(s + RS_IS_MISSION) } != 0 };
        if let Ok(mut l) = AREAS.lock() {
            l.retain(|a| a.at.elapsed() < Duration::from_secs(1) && a.area != seen.area);
            if l.len() < 64 {
                l.push(seen);
            }
        }
    }
    original!(D_HIGHLIGHT, HighlightFn, id, x1, y1, x2, y2, z)
}

/// The mission's own markers on show right now.
pub fn mission_areas() -> Vec<StoryArea> {
    let l = AREAS.lock().map(|l| l.clone()).unwrap_or_default();
    l.iter().filter(|a| a.mission && a.at.elapsed() < Duration::from_millis(300)).map(|a| a.area).take(MAX_STORY_AREAS).collect()
}

/// Draw a marker for this frame.
pub fn show_area(n: usize, a: &StoryArea) {
    if READY.load(Ordering::Relaxed) {
        let f: HighlightFn = unsafe { std::mem::transmute(FN_HIGHLIGHT_AREA) };
        f(0x4C4B_0000 + n as u32, a.x1, a.y1, a.x2, a.y2, a.z);
    }
}

fn trace(i: usize) -> usize {
    RADAR_TRACES + i * TRACE_SIZE
}
unsafe fn trace_used(t: usize) -> bool {
    read::<u8>(t + 0x25) & 2 != 0
}
unsafe fn trace_type(t: usize) -> u8 {
    (read::<u8>(t + 0x26) >> 2) & 0xF
}
/// A blip's handle, as scripts know it.
unsafe fn trace_handle(i: usize) -> Handle {
    ((read::<u16>(trace(i) + 0x14) as i32) << 16) | i as i32
}

/// Missions' start points on the radar (not save houses, properties or gyms).
fn contacts() -> impl Iterator<Item = (usize, Vec3)> {
    (0..NUM_TRACES).filter_map(|i| unsafe {
        let t = trace(i);
        let start = trace_used(t) && trace_type(t) == 5 && !matches!(read::<u8>(t + 0x24), 31 | 32 | 35 | 54);
        start.then(|| (i, game::read_vec(t + 0x08)))
    })
}

pub fn all_blips() -> Vec<Handle> {
    (0..NUM_TRACES).filter(|i| unsafe { trace_used(trace(*i)) }).map(|i| unsafe { trace_handle(i) }).collect()
}

/// The mission's blips (those not in `before`), or between missions the start points.
pub fn story_blips(on_mission: bool, before: &[Handle]) -> Vec<StoryBlip> {
    let mut out = vec![];
    for i in 0..NUM_TRACES {
        if out.len() >= MAX_STORY_BLIPS {
            break;
        }
        unsafe {
            let t = trace(i);
            if !trace_used(t) {
                continue;
            }
            let entity: Handle = read(t + 0x04);
            let pos = match trace_type(t) {
                1 if on_mission => game::vehicle_ptr(entity).map(|p| game::position(p)),
                2 if on_mission => game::ped_ptr(entity).map(|p| game::position(p)),
                4 if on_mission => Some(game::read_vec(t + 0x08)),
                _ => None,
            };
            let contact = !on_mission && contacts().any(|(c, _)| c == i);
            let pos = if contact { Some(game::read_vec(t + 0x08)) } else { pos.filter(|_| !before.contains(&trace_handle(i))) };
            let Some(pos) = pos else { continue };
            out.push(StoryBlip {
                slot: i as u8,
                pos,
                colour: read(t),
                size: read(t + 0x1C),
                sprite: read(t + 0x24),
                flags: read(t + 0x25),
                display: read::<u8>(t + 0x26) & 3,
                contact,
            });
        }
    }
    out
}

fn blip_trace(h: Handle) -> Option<usize> {
    let i = (h & 0xFFFF) as usize;
    (h != 0 && i < NUM_TRACES && unsafe { trace_used(trace(i)) && trace_handle(i) == h }).then(|| trace(i))
}

/// Make or move our copy of one of the host's blips.
pub fn show_blip(have: Option<Handle>, b: &StoryBlip) -> Option<Handle> {
    let h = have.filter(|h| blip_trace(*h).is_some()).unwrap_or_else(|| Cmd::new(op::ADD_BLIP_FOR_COORD).f(b.pos.x).f(b.pos.y).f(b.pos.z).out(0).run().handle(0));
    let t = blip_trace(h)?;
    unsafe {
        write::<u32>(t, b.colour);
        game::write_vec(t + 0x08, b.pos);
        write::<u16>(t + 0x1C, b.size);
        // the radar has 64 pictures
        write::<u8>(t + 0x24, if b.sprite < 64 { b.sprite } else { 0 });
        write::<u8>(t + 0x25, b.flags | 2);
        write::<u8>(t + 0x26, (read::<u8>(t + 0x26) & !3) | (b.display & 3));
    }
    Some(h)
}

pub fn remove_blip(h: Handle) {
    if blip_trace(h).is_some() {
        Cmd::new(op::REMOVE_BLIP).i(h).run();
    }
}

// ------------------------------------------------------------------- texts

type MsgFn = extern "C" fn(*const c_char, u32, u32, u32);
type MsgNumFn = extern "C" fn(*const c_char, u32, u32, i32, i32, i32, i32, i32, i32, u32);
type BigFn = extern "C" fn(*const c_char, u32, u32);
type BigNumFn = extern "C" fn(*const c_char, u32, u32, i32, i32, i32, i32, i32, i32);

fn say_text(kind: TextKind, t: *const c_char, time: u32, flag: u32, numbers: Option<[i32; 6]>) {
    if t.is_null() || !story_speaks() {
        return;
    }
    let text = unsafe { std::ffi::CStr::from_ptr(t) }.to_bytes();
    if !text.is_empty() && text.len() <= MAX_STORY_TEXT {
        say(StoryEvent::Text { kind, text: text.to_vec(), time, flag: flag as u16, numbers });
    }
}

extern "C" fn hk_msg(t: *const c_char, time: u32, flag: u32, brief: u32) {
    say_text(TextKind::Message, t, time, flag, None);
    original!(D_MSG, MsgFn, t, time, flag, brief)
}
extern "C" fn hk_msg_now(t: *const c_char, time: u32, flag: u32, brief: u32) {
    say_text(TextKind::MessageNow, t, time, flag, None);
    original!(D_MSG_NOW, MsgFn, t, time, flag, brief)
}
extern "C" fn hk_msg_num(t: *const c_char, time: u32, flag: u32, a: i32, b: i32, c: i32, d: i32, e: i32, f: i32, brief: u32) {
    say_text(TextKind::Message, t, time, flag, Some([a, b, c, d, e, f]));
    original!(D_MSG_NUM, MsgNumFn, t, time, flag, a, b, c, d, e, f, brief)
}
extern "C" fn hk_msg_now_num(t: *const c_char, time: u32, flag: u32, a: i32, b: i32, c: i32, d: i32, e: i32, f: i32, brief: u32) {
    say_text(TextKind::MessageNow, t, time, flag, Some([a, b, c, d, e, f]));
    original!(D_MSG_NOW_NUM, MsgNumFn, t, time, flag, a, b, c, d, e, f, brief)
}
extern "C" fn hk_big(t: *const c_char, time: u32, style: u32) {
    say_text(TextKind::Big, t, time, style, None);
    original!(D_BIG, BigFn, t, time, style)
}
extern "C" fn hk_big_q(t: *const c_char, time: u32, style: u32) {
    say_text(TextKind::BigQueued, t, time, style, None);
    original!(D_BIG_Q, BigFn, t, time, style)
}
extern "C" fn hk_big_num(t: *const c_char, time: u32, style: u32, a: i32, b: i32, c: i32, d: i32, e: i32, f: i32) {
    say_text(TextKind::Big, t, time, style, Some([a, b, c, d, e, f]));
    original!(D_BIG_NUM, BigNumFn, t, time, style, a, b, c, d, e, f)
}
extern "C" fn hk_big_q_num(t: *const c_char, time: u32, style: u32, a: i32, b: i32, c: i32, d: i32, e: i32, f: i32) {
    say_text(TextKind::BigQueued, t, time, style, Some([a, b, c, d, e, f]));
    original!(D_BIG_Q_NUM, BigNumFn, t, time, style, a, b, c, d, e, f)
}
extern "C" fn hk_clear(brief: u32) {
    if story_speaks() {
        say(StoryEvent::Text { kind: TextKind::Clear, text: vec![], time: 0, flag: brief as u16, numbers: None });
    }
    original!(D_CLEAR, extern "C" fn(u32), brief)
}
extern "C" fn hk_clear_small() {
    if story_speaks() {
        say(StoryEvent::Text { kind: TextKind::ClearSmall, text: vec![], time: 0, flag: 0, numbers: None });
    }
    original!(D_CLEAR_SMALL, extern "C" fn(),)
}

/// The game keeps pointers to its messages: they must stay put a good while.
fn keep_text(text: &[u8]) -> *const c_char {
    static POOL: Mutex<(usize, [[u8; MAX_STORY_TEXT + 1]; 256])> = Mutex::new((0, [[0; MAX_STORY_TEXT + 1]; 256]));
    let Ok(mut p) = POOL.lock() else { return c"".as_ptr() };
    let n = p.0 % 256;
    p.0 += 1;
    let slot = &mut p.1[n];
    let len = text.iter().position(|c| *c == 0).unwrap_or(text.len()).min(MAX_STORY_TEXT);
    slot[..len].copy_from_slice(&text[..len]);
    slot[len] = 0;
    slot.as_ptr() as *const c_char
}

pub fn show_text(kind: TextKind, text: &[u8], time: u32, flag: u16, n: Option<[i32; 6]>) {
    if !READY.load(Ordering::Relaxed) {
        return;
    }
    let f = flag as u32;
    // the game has 7 styles of big message
    if text.len() > MAX_STORY_TEXT || matches!(kind, TextKind::Big | TextKind::BigQueued) && f > 6 {
        return;
    }
    let msg = |plain: usize, num: usize| unsafe {
        let t = keep_text(text);
        match n {
            None => std::mem::transmute::<usize, MsgFn>(plain)(t, time, f, 1),
            Some([a, b, c, d, e, g]) => std::mem::transmute::<usize, MsgNumFn>(num)(t, time, f, a, b, c, d, e, g, 1),
        }
    };
    let big = |plain: usize, num: usize| unsafe {
        let t = keep_text(text);
        match n {
            None => std::mem::transmute::<usize, BigFn>(plain)(t, time, f),
            Some([a, b, c, d, e, g]) => std::mem::transmute::<usize, BigNumFn>(num)(t, time, f, a, b, c, d, e, g),
        }
    };
    match kind {
        TextKind::Message => msg(FN_MESSAGE, FN_MESSAGE_NUM),
        TextKind::MessageNow => msg(FN_MESSAGE_NOW, FN_MESSAGE_NOW_NUM),
        TextKind::Big => big(FN_BIG, FN_BIG_NUM),
        TextKind::BigQueued => big(FN_BIG_QUEUED, FN_BIG_QUEUED_NUM),
        TextKind::Clear => unsafe { std::mem::transmute::<usize, extern "C" fn(u32)>(FN_CLEAR)(f) },
        TextKind::ClearSmall => unsafe { std::mem::transmute::<usize, extern "C" fn()>(FN_CLEAR_SMALL)() },
    }
}

// --------------------------------------------------------------- cutscenes

extern "C" fn hk_load_cutscene(name: *const c_char) {
    if !name.is_null() && story_speaks() {
        // straight from one to the next: the first one's end goes first
        if cutscene_running() {
            say(StoryEvent::CutsceneEnd);
        }
        say(StoryEvent::CutsceneLoad { name: unsafe { std::ffi::CStr::from_ptr(name) }.to_string_lossy().into_owned() });
    }
    original!(D_LOAD_CS, extern "C" fn(*const c_char), name)
}
extern "C" fn hk_start_cutscene() {
    if story_speaks() {
        say(StoryEvent::CutsceneStart { area: current_area() });
    }
    original!(D_START_CS, extern "C" fn(),)
}

/// From loading one until the script clears it.
pub fn cutscene_running() -> bool {
    unsafe { read::<u8>(CUTSCENE_RUNNING) != 0 }
}
pub fn cutscene_place() -> Vec3 {
    unsafe { game::read_vec(CUTSCENE_OFFSET) }
}
pub fn skip_cutscene() {
    if cutscene_running() {
        unsafe { std::mem::transmute::<usize, extern "C" fn()>(FN_SKIP_CUTSCENE)() }
    }
}

// ------------------------------------------------------------------- state

/// The interior that's on show (0: outdoors).
pub fn current_area() -> u8 {
    unsafe { read::<u32>(CURRENT_AREA) as u8 }
}
pub fn set_entity_area(ptr: usize, area: u8) {
    unsafe { write::<u8>(ptr + ENTITY_AREA, area) }
}
/// Nothing on screen between the player and the game.
pub fn free_to_move() -> bool {
    unsafe { !cutscene_running() && read::<f32>(FADE_ALPHA) < 1.0 && read::<u16>(PAD_CONTROLS_OFF) == 0 }
}
pub fn last_passed() -> String {
    unsafe { text8(LAST_PASSED) }
}
pub fn money() -> i32 {
    unsafe { read(MONEY) }
}

// ----------------------------------------------------------------- install

unsafe fn call_target(at: usize) -> Option<usize> {
    (read::<u8>(at) == 0xE8).then(|| (at as isize + 5 + read::<i32>(at + 1) as isize) as usize)
}

/// All or nothing: with half of it, a mission could be held back for good.
pub fn install() -> bool {
    unsafe {
        let functions = [
            FN_CAN_START_MISSION, FN_HIGHLIGHT_AREA, FN_LOAD_CUTSCENE, FN_START_CUTSCENE, FN_SKIP_CUTSCENE, FN_MESSAGE, FN_MESSAGE_NOW, FN_MESSAGE_NUM, FN_MESSAGE_NOW_NUM, FN_BIG,
            FN_BIG_QUEUED, FN_BIG_NUM, FN_BIG_QUEUED_NUM, FN_CLEAR, FN_CLEAR_SMALL,
        ];
        // the exe's version is known by now; this only catches one that's been stripped or patched out
        for f in functions {
            let first: u8 = read(f);
            if matches!(first, 0x00 | 0x90 | 0xC3 | 0xCC) {
                crate::log!("story: no function at {f:#x} ({first:02x}); missions stay unlinked");
                return false;
            }
        }
        let radar = CALLS_RADAR_ON_MISSION.map(|c| call_target(c));
        let (Some(process), Some(on_mission)) = (call_target(CALL_SCRIPT_PROCESS), radar[0]) else {
            crate::log!("story: the script engine's calls aren't where expected; missions stay unlinked");
            return false;
        };
        if radar[1] != Some(on_mission) {
            crate::log!("story: the radar's calls differ ({radar:x?}); missions stay unlinked");
            return false;
        }
        ORIG_SCRIPT_PROCESS.store(process, Ordering::Relaxed);
        ORIG_ON_MISSION.store(on_mission, Ordering::Relaxed);
        mem::redirect_call(CALL_SCRIPT_PROCESS, hk_script_process as extern "thiscall" fn(usize) as usize);
        for c in CALLS_RADAR_ON_MISSION {
            mem::redirect_call(c, hk_radar_on_mission as extern "C" fn() -> u8 as usize);
        }
        let hook = |d: &OnceLock<Detour>, at: usize, f: usize| {
            let _ = d.set(Detour::new(at, f));
        };
        hook(&D_CAN_START, FN_CAN_START_MISSION, hk_can_start as extern "thiscall" fn(usize) -> u8 as usize);
        hook(&D_HIGHLIGHT, FN_HIGHLIGHT_AREA, hk_highlight as HighlightFn as usize);
        hook(&D_LOAD_CS, FN_LOAD_CUTSCENE, hk_load_cutscene as extern "C" fn(*const c_char) as usize);
        hook(&D_START_CS, FN_START_CUTSCENE, hk_start_cutscene as extern "C" fn() as usize);
        hook(&D_MSG, FN_MESSAGE, hk_msg as MsgFn as usize);
        hook(&D_MSG_NOW, FN_MESSAGE_NOW, hk_msg_now as MsgFn as usize);
        hook(&D_MSG_NUM, FN_MESSAGE_NUM, hk_msg_num as MsgNumFn as usize);
        hook(&D_MSG_NOW_NUM, FN_MESSAGE_NOW_NUM, hk_msg_now_num as MsgNumFn as usize);
        hook(&D_BIG, FN_BIG, hk_big as BigFn as usize);
        hook(&D_BIG_Q, FN_BIG_QUEUED, hk_big_q as BigFn as usize);
        hook(&D_BIG_NUM, FN_BIG_NUM, hk_big_num as BigNumFn as usize);
        hook(&D_BIG_Q_NUM, FN_BIG_QUEUED_NUM, hk_big_q_num as BigNumFn as usize);
        hook(&D_CLEAR, FN_CLEAR, hk_clear as extern "C" fn(u32) as usize);
        hook(&D_CLEAR_SMALL, FN_CLEAR_SMALL, hk_clear_small as extern "C" fn() as usize);
        READY.store(true, Ordering::Relaxed);
        crate::log!("story missions can be linked");
        true
    }
}
