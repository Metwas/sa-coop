//! gta_sa.exe **1.0 US** addresses, entity accessors and a script-command
//! executor. Everything the client does to the world goes through either the
//! game's own SCM opcodes (spawning, tasks, clothes) or well-known struct
//! offsets (positions, velocities, matrices).

use crate::mem::{read, write};
use protocol::Vec3;
use std::ffi::CString;

// ---- version check ---------------------------------------------------------
/// 1.0 US has 0x94BF at this address (same check plugin-sdk / SA-MP use).
pub const VERSION_CHECK_ADDR: usize = 0x0082_457C;
pub const VERSION_CHECK_VALUE: u32 = 0x94BF;

// ---- hooks -----------------------------------------------------------------
/// `call CGame::Process` inside Idle(), runs once per frame on the game thread.
pub const CALL_GAME_PROCESS: usize = 0x0053_E981;
/// `CPad::UpdatePads()`, detoured so we can swallow the native enter-vehicle
/// button while on foot (our F tap/hold system replaces it).
pub const FN_UPDATE_PADS: usize = 0x0054_1DD0;
/// `CRunningScript::ProcessOneCommand()`, thiscall.
pub const FN_PROCESS_ONE_COMMAND: usize = 0x0046_9EB0;
/// `CHud::SetHelpMessage(const char*, bool quick, bool permanent, bool brief)`.
pub const FN_SET_HELP_MESSAGE: usize = 0x0058_8BE0;
/// CdStreamSync(channel) jump stub; the real body (relocated by this exe) is at
/// 0x156CD80. Its wait has a lost-wake-up race that deadlocks the game.
pub const CD_STREAM_SYNC_STUB: usize = 0x0040_6460;
/// CFileMgr::OpenFile(name, mode) is a `jmp fopen` stub; ms_path holds the
/// directory CFileMgr::SetDir last switched to (with trailing backslash).
pub const FILEMGR_OPEN_STUB: usize = 0x0053_8900;
/// CTheScripts::OnAMissionFlag (offset of the "on a mission" global) and ScriptSpace
pub const ON_MISSION_FLAG: usize = 0x00A4_76AC;
/// CPed::m_pLastEntityDamage: who hurt this ped last (ped or vehicle).
pub const PED_LAST_DAMAGER: usize = 0x764;
pub const PED_MAX_HEALTH: usize = 0x544;
/// CPed::m_pVehicle (last/current vehicle)
pub const PED_VEHICLE: usize = 0x58C;
/// CVehicle::m_nVehicleSubClass (0 car, 1 monster truck, 2 quad, 11 trailer, ...)
const VEH_SUBCLASS: usize = 0x594;
/// CAutomobile::m_damageManager.m_anWheelsStatus[4] (0 ok, 1 burst, 2 missing)
const VEH_WHEEL_STATUS: usize = 0x5A0 + 5;
/// CWeather::NewWeatherType
pub const WEATHER_NEW: usize = 0x00C8_131C;
/// CProjectileInfo::AddProjectile(creator, type, pos, force, *dir, victim) (cdecl)
const FN_ADD_PROJECTILE: usize = 0x0073_7C80;

fn has_wheel_status(veh: usize) -> bool {
    unsafe { matches!(read::<u32>(veh + VEH_SUBCLASS), 0 | 1 | 2 | 11) }
}

/// Burst-tyre bits of a car (see `VehicleState::tyres`).
pub fn tyres(veh: usize) -> u8 {
    if !has_wheel_status(veh) {
        return 0;
    }
    (0..4).fold(0, |m, i| if unsafe { read::<u8>(veh + VEH_WHEEL_STATUS + i) } == 1 { m | 1 << i } else { m })
}

pub fn set_tyres(veh: usize, mask: u8) {
    if !has_wheel_status(veh) {
        return;
    }
    for i in 0..4 {
        let cur = unsafe { read::<u8>(veh + VEH_WHEEL_STATUS + i) };
        let want = mask & (1 << i) != 0;
        if cur != 2 && (cur == 1) != want {
            unsafe { write::<u8>(veh + VEH_WHEEL_STATUS + i, want as u8) };
        }
    }
}

/// Launch a projectile the way the game's own weapons do. `weapon` is the
/// player's weapon (rocket launcher, grenade ...), converted here.
pub fn add_projectile(creator: usize, weapon: u8, pos: Vec3, dir: Vec3) -> bool {
    let (ty, force) = match weapon {
        35 | 36 => (19u32, 0.0f32),
        16..=18 => (weapon as u32, 0.65),
        _ => return false,
    };
    unsafe {
        // push $-1; jmp ... : the function we checked
        if read::<[u8; 3]>(FN_ADD_PROJECTILE) != [0x6A, 0xFF, 0xE9] {
            return false;
        }
        let d = [dir.x, dir.y, dir.z];
        let f: extern "C" fn(usize, u32, f32, f32, f32, f32, *const [f32; 3], usize) -> u8 = std::mem::transmute(FN_ADD_PROJECTILE);
        f(creator, ty, pos.x, pos.y, pos.z, force, &d, 0) != 0
    }
}
pub const SCRIPT_SPACE: usize = 0x00A4_9960;
/// C_PcSave::SaveSlot(slot) (thiscall on the PcSaveHelper at 0xC17034) and
/// the slot-list refresh the pause menu calls after it.
const PC_SAVE_HELPER: usize = 0x00C1_7034;
const FN_SAVE_SLOT: usize = 0x0061_9060;
const FN_POPULATE_SLOTS: usize = 0x0061_9140;

pub fn on_mission() -> bool {
    unsafe {
        let off = read::<u32>(ON_MISSION_FLAG) as usize;
        off != 0 && off < 0x10_0000 && read::<u32>(SCRIPT_SPACE + off) == 1
    }
}

/// Save to slot 0..=7, exactly as the pause menu's save does. Only call when
/// not on a mission. Returns true on success.
pub fn save_game(slot: u8) -> bool {
    unsafe {
        // movsbl 0x4(%esp),%eax - make sure this is the function we expect
        if read::<[u8; 5]>(FN_SAVE_SLOT) != [0x0F, 0xBE, 0x44, 0x24, 0x04] {
            return false;
        }
        let save: extern "thiscall" fn(usize, u32) -> u32 = std::mem::transmute(FN_SAVE_SLOT);
        let refresh: extern "thiscall" fn(usize) = std::mem::transmute(FN_POPULATE_SLOTS);
        let r = save(PC_SAVE_HELPER, slot.min(7) as u32);
        refresh(PC_SAVE_HELPER);
        r & 0xFF == 0
    }
}
pub const CRT_FOPEN: usize = 0x0082_32D8;
pub const FILEMGR_PATH: usize = 0x00B7_1A60;
pub const FILEMGR_ROOT: usize = 0x00B7_1AE0;
pub const CD_STREAM_SYNC_BODY: usize = 0x0156_CD80;
/// gbCdStreamThreaded (nonzero on PC) and gpCdStreamInfo (array of 0x30-byte channels)
pub const CD_STREAM_THREADED: usize = 0x008E_3FE4;
pub const CD_STREAM_INFO: usize = 0x008E_3FFC;

// ---- globals ---------------------------------------------------------------
/// CWorld::Players[0].m_pPed
pub const PLAYER_PED: usize = 0x00B7_CD98;
pub const PED_POOL: usize = 0x00B7_4490;
pub const VEHICLE_POOL: usize = 0x00B7_4494;
/// CPad::Pads[0]
/// CPad's keyboard: what the window last heard, and what the game's acting on.
const KEYS_HEARD: usize = 0x00B7_2CB0;
const KEYS_NOW: usize = 0x00B7_3190;
/// up, down, left, right, enter (two of them), backspace
const MENU_KEYS: [usize; 7] = [0x226, 0x228, 0x22A, 0x22C, 0x23C, 0x25A, 0x254];

pub unsafe fn menu_keys_down() -> bool {
    MENU_KEYS.iter().any(|k| read::<i16>(KEYS_HEARD + k) != 0)
}

pub unsafe fn hide_menu_keys() {
    for k in MENU_KEYS {
        write::<i16>(KEYS_NOW + k, 0);
    }
}

pub const PAD0: usize = 0x00B7_3458;
pub const TIMER_USER_PAUSE: usize = 0x00B7_CB48;
pub const TIMER_CODE_PAUSE: usize = 0x00B7_CB49;
/// FrontEndMenuManager.m_bMenuActive
pub const MENU_ACTIVE: usize = 0x00BA_67A4;

// ---- struct offsets --------------------------------------------------------
pub const ENT_PLACEMENT_POS: usize = 0x04; // CSimpleTransform pos (when no matrix)
pub const ENT_MATRIX: usize = 0x14; // CMatrixLink*
pub const ENT_MODEL: usize = 0x22; // u16
pub const PHYS_MOVE_SPEED: usize = 0x44; // CVector, units per 1/50 s
pub const PHYS_TURN_SPEED: usize = 0x50;
pub const PED_HEALTH: usize = 0x540;
pub const PED_ARMOR: usize = 0x548;
/// CVehicle::m_anUpgrades: the models of the 15 parts it can have, -1 for none.
pub const VEH_UPGRADES: usize = 0x43A;
pub const VEH_COLOR1: usize = 0x434;
/// dirt level, 0 (clean) .. 15
pub const VEH_DIRT: usize = 0x4B0;
pub const VEH_COLOR2: usize = 0x435;
pub const VEH_HEALTH: usize = 0x4C0;
/// CPhysical: what it last ran into this frame
pub const PHYS_HIT_BY: usize = 0xDC;
/// CEntity: low 3 bits are its type
pub const ENT_TYPE: usize = 0x36;
pub const TYPE_VEHICLE: u8 = 2;
pub const MAT_RIGHT: usize = 0x00;
pub const MAT_FORWARD: usize = 0x10;
pub const MAT_UP: usize = 0x20;
pub const MAT_POS: usize = 0x30;
pub const PED_SIZE: usize = 0x7C4;
pub const VEHICLE_SIZE: usize = 0xA18;
/// CControllerState is 24 x i16; ButtonTriangle (enter/exit vehicle) is #15.
pub const PAD_NEW_TRIANGLE: usize = 0x1E;
pub const PAD_OLD_TRIANGLE: usize = 0x30 + 0x1E;

/// Game physics runs in 1/50 s steps; move speeds are per step.
pub const SPEED_SCALE: f32 = 50.0;

pub type Handle = i32;

// ---- pools -----------------------------------------------------------------

#[derive(Clone, Copy)]
pub struct Pool {
    objects: usize,
    flags: usize,
    size: i32,
    stride: usize,
}

impl Pool {
    pub unsafe fn peds() -> Option<Pool> {
        Self::at(PED_POOL, PED_SIZE)
    }
    pub unsafe fn vehicles() -> Option<Pool> {
        Self::at(VEHICLE_POOL, VEHICLE_SIZE)
    }
    unsafe fn at(global: usize, stride: usize) -> Option<Pool> {
        let p = read::<usize>(global);
        if p == 0 {
            return None;
        }
        Some(Pool { objects: read(p), flags: read(p + 4), size: read(p + 8), stride })
    }
    pub unsafe fn get(&self, handle: Handle) -> Option<usize> {
        if handle <= 0 {
            return None;
        }
        let idx = (handle >> 8) as i32;
        if idx >= self.size {
            return None;
        }
        let f = read::<u8>(self.flags + idx as usize);
        if f & 0x80 != 0 || f != (handle & 0xFF) as u8 {
            return None;
        }
        Some(self.objects + idx as usize * self.stride)
    }
    pub unsafe fn handle_of(&self, ptr: usize) -> Option<Handle> {
        if ptr < self.objects {
            return None;
        }
        let idx = (ptr - self.objects) / self.stride;
        if idx as i32 >= self.size || (ptr - self.objects) % self.stride != 0 {
            return None;
        }
        let f = read::<u8>(self.flags + idx);
        (f & 0x80 == 0).then_some(((idx as i32) << 8) | f as i32)
    }
    /// Unused slots (the game crashes if a script creates into a full pool).
    pub unsafe fn free_slots(&self) -> i32 {
        (0..self.size.max(0) as usize).filter(|&i| read::<u8>(self.flags + i) & 0x80 != 0).count() as i32
    }
    /// All live objects.
    pub unsafe fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.size.max(0) as usize).filter(move |&i| read::<u8>(self.flags + i) & 0x80 == 0).map(move |i| self.objects + i * self.stride)
    }
}

pub fn ped_ptr(h: Handle) -> Option<usize> {
    unsafe { Pool::peds()?.get(h) }
}
pub fn vehicle_ptr(h: Handle) -> Option<usize> {
    unsafe { Pool::vehicles()?.get(h) }
}
pub fn vehicle_handle(ptr: usize) -> Option<Handle> {
    unsafe { Pool::vehicles()?.handle_of(ptr) }
}

// ---- entity access ---------------------------------------------------------

pub unsafe fn read_vec(addr: usize) -> Vec3 {
    Vec3::new(read(addr), read(addr + 4), read(addr + 8))
}
pub unsafe fn write_vec(addr: usize, v: Vec3) {
    write(addr, v.x);
    write(addr + 4, v.y);
    write(addr + 8, v.z);
}

pub unsafe fn matrix(ent: usize) -> usize {
    read::<usize>(ent + ENT_MATRIX)
}

pub unsafe fn position(ent: usize) -> Vec3 {
    let m = matrix(ent);
    if m != 0 {
        read_vec(m + MAT_POS)
    } else {
        read_vec(ent + ENT_PLACEMENT_POS)
    }
}

/// Shift it a little, without any physics.
pub unsafe fn nudge(ent: usize, by: Vec3) {
    let m = matrix(ent);
    if m != 0 {
        write_vec(m + MAT_POS, read_vec(m + MAT_POS) + by);
    }
}

pub unsafe fn forward(ent: usize) -> Vec3 {
    let m = matrix(ent);
    if m != 0 { read_vec(m + MAT_FORWARD) } else { Vec3::new(0.0, 1.0, 0.0) }
}

pub unsafe fn heading(ent: usize) -> f32 {
    let f = forward(ent);
    protocol::heading_from_dir(f.x, f.y)
}

/// Velocity in m/s.
/// A byte for each set of reactions loaded by a script.
const REACTIONS_USED: usize = 0x00C0_B01C;
const REACTIONS_MAX: usize = 20;

/// Takes away a ped's own reactions: a copy that a gunshot or a stolen car
/// frightens runs off while the real one stands still. Missions do the same.
pub fn no_reactions(ped: Handle) {
    static EMPTY: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);
    use std::sync::atomic::Ordering::Relaxed;
    let slot = |h: i32| (h as usize) & 0xFFFF;
    // (loading a save clears them)
    let there = |h: i32| h >= 0 && slot(h) < REACTIONS_MAX && unsafe { read::<u8>(REACTIONS_USED + slot(h)) } != 0;
    if !there(EMPTY.load(Relaxed)) {
        EMPTY.store(Cmd::new(op::LOAD_CHAR_DECISION_MAKER).i(0).out(0).run().handle(0), Relaxed);
    }
    let h = EMPTY.load(Relaxed);
    if there(h) {
        Cmd::new(op::SET_CHAR_DECISION_MAKER).i(ped).i(h).run();
    }
}

/// Moves a ped a little, as it is.
pub unsafe fn shift(ent: usize, x: f32, y: f32) {
    let m = matrix(ent);
    if m != 0 {
        write::<f32>(m + MAT_POS, read::<f32>(m + MAT_POS) + x);
        write::<f32>(m + MAT_POS + 4, read::<f32>(m + MAT_POS + 4) + y);
    }
}

pub unsafe fn velocity(ent: usize) -> Vec3 {
    read_vec(ent + PHYS_MOVE_SPEED) * SPEED_SCALE
}
pub unsafe fn set_velocity(ent: usize, v: Vec3) {
    write_vec(ent + PHYS_MOVE_SPEED, v * (1.0 / SPEED_SCALE));
}
pub unsafe fn turn_speed(ent: usize) -> Vec3 {
    read_vec(ent + PHYS_TURN_SPEED) * SPEED_SCALE
}
pub unsafe fn set_turn_speed(ent: usize, v: Vec3) {
    write_vec(ent + PHYS_TURN_SPEED, v * (1.0 / SPEED_SCALE));
}
pub unsafe fn model(ent: usize) -> u16 {
    read(ent + ENT_MODEL)
}

/// Rotation rows (right, forward, up).
pub unsafe fn rotation(ent: usize) -> (Vec3, Vec3, Vec3) {
    let m = matrix(ent);
    if m == 0 {
        return (Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.0, 0.0, 1.0));
    }
    (read_vec(m + MAT_RIGHT), read_vec(m + MAT_FORWARD), read_vec(m + MAT_UP))
}
pub unsafe fn set_rotation(ent: usize, r: Vec3, f: Vec3, u: Vec3) {
    let m = matrix(ent);
    if m != 0 {
        write_vec(m + MAT_RIGHT, r);
        write_vec(m + MAT_FORWARD, f);
        write_vec(m + MAT_UP, u);
    }
}

pub fn player_ped() -> Option<usize> {
    let p = unsafe { read::<usize>(PLAYER_PED) };
    (p != 0).then_some(p)
}

pub fn game_paused() -> bool {
    unsafe { read::<u8>(TIMER_USER_PAUSE) != 0 || read::<u8>(TIMER_CODE_PAUSE) != 0 || read::<u8>(MENU_ACTIVE) != 0 }
}

pub fn help_message(text: &str) {
    let clean: String = text.chars().map(|c| if c.is_ascii() && !c.is_ascii_control() { c } else { ' ' }).take(200).collect();
    let Ok(c) = CString::new(clean) else { return };
    unsafe {
        let f: extern "C" fn(*const u8, u8, u8, u8) = std::mem::transmute(FN_SET_HELP_MESSAGE);
        f(c.as_ptr() as *const u8, 0, 0, 0);
    }
}

pub const PAD_AIM: usize = 0x0C; // RightShoulder1
/// CPed weapon slots (CWeapon, 0x1C bytes each) and the active slot index.
pub const PED_WEAPONS: usize = 0x5A0;
pub const WEAPON_SLOTS: usize = 13;
const PED_WEAPON_SLOT: usize = 0x718;

/// Everything a ped carries, (type, ammo), and the type in hand.
pub unsafe fn weapons(ped: usize) -> (Vec<(u8, u32)>, u8) {
    let at = |slot: usize| ped + PED_WEAPONS + slot * 0x1C;
    let all = (0..WEAPON_SLOTS).map(|s| (read::<u32>(at(s)).min(255) as u8, read::<u32>(at(s) + 0xC)));
    let held = read::<u8>(ped + PED_WEAPON_SLOT) as usize;
    (all.collect(), if held < WEAPON_SLOTS { read::<u32>(at(held)).min(255) as u8 } else { 0 })
}
pub const PED_ACTIVE_SLOT: usize = 0x718;
/// CWeapon: +4 state (1 = firing), +8 ammo in clip, +0xC total ammo
pub unsafe fn active_weapon(ped: usize) -> (u32, u32, u32) {
    let slot = (read::<u8>(ped + PED_ACTIVE_SLOT) as usize).min(12);
    let w = ped + PED_WEAPONS + slot * 0x1C;
    (read::<u32>(w + 4), read::<u32>(w + 8), read::<u32>(w + 0xC))
}
/// Weapon type in the active slot.
pub unsafe fn active_weapon_type(ped: usize) -> u8 {
    let slot = (read::<u8>(ped + PED_ACTIVE_SLOT) as usize).min(12);
    read::<u32>(ped + PED_WEAPONS + slot * 0x1C).min(46) as u8
}
pub const PAD_FIRE: usize = 0x22; // ButtonCircle
/// CVehicle::m_nCreatedBy: 1 random traffic, 2 mission, 3 parked, 4 permanent
pub const VEH_CREATED_BY: usize = 0x4A4;
pub const VEH_DRIVER: usize = 0x460;
/// driver inputs (floats): steering angle, throttle, brake
pub const VEH_STEER: usize = 0x494;
pub const VEH_GAS: usize = 0x49C;
pub const VEH_BRAKE: usize = 0x4A0;
/// CEntity type (low 3 bits) / status (high 5 bits)
pub const ENT_TYPE_STATUS: usize = 0x36;
/// STATUS_PLAYER_REMOTE: physics on, AI and local input off; uses the stored inputs.
pub const STATUS_PLAYER_REMOTE: u8 = 10;

/// CVehicle flags byte: bit 4 engine on, bit 5 handbrake on.
pub const VEH_FLAGS: usize = 0x428;
pub const STATUS_ABANDONED: u8 = 4;

pub unsafe fn status(ent: usize) -> u8 {
    read::<u8>(ent + ENT_TYPE_STATUS) >> 3
}
pub unsafe fn handbrake(veh: usize) -> bool {
    read::<u8>(veh + VEH_FLAGS) & 0x20 != 0
}
/// Engine on, handbrake as given. Nothing in the game clears the handbrake of
/// a remote-controlled car, so it must be written every frame.
pub unsafe fn set_drive_flags(veh: usize, handbrake: bool) {
    let b = read::<u8>(veh + VEH_FLAGS) | 0x10;
    write::<u8>(veh + VEH_FLAGS, if handbrake { b | 0x20 } else { b & !0x20 });
}

pub unsafe fn set_status(ent: usize, status: u8) {
    let b = read::<u8>(ent + ENT_TYPE_STATUS);
    write::<u8>(ent + ENT_TYPE_STATUS, (b & 0x07) | (status << 3));
}
/// CPed::m_nCreatedBy: 1 random, 2 mission (same scheme as vehicles)
pub const PED_CREATED_BY: usize = 0x484;
/// CPlayerPed::m_pPlayerData; +0x4 = CPedClothesDesc* (0x78 bytes: 0x70 of
/// model/texture keys, then fat and muscle floats). Verified in CClothes::RebuildPlayer (0x5A82C0).
pub const PED_PLAYER_DATA: usize = 0x480;
pub const VEH_PASSENGERS: usize = 0x464; // 8 x CPed*
/// CPed::m_pIntelligence; its task manager is at +4: five primary task
/// pointers (hit reactions, events x2, scripted/chosen, default), then six
/// secondary ones (attack, duck, say, facial, partial anim, IK).
const PED_INTELLIGENCE: usize = 0x47C;

/// Just standing there: not climbing, falling, getting in a car, shooting or
/// ducking. Tasks keep pointers to the animations of the current model, so
/// this is when it's safe to change it.
pub unsafe fn standing_idle(ped: usize) -> bool {
    let brain: usize = read(ped + PED_INTELLIGENCE);
    if brain < 0x10000 || read::<f32>(ped + PED_HEALTH) <= 0.0 {
        return false;
    }
    let task = |i: usize| read::<usize>(brain + 4 + i * 4);
    let busy = (0..4).any(|i| task(i) != 0) || task(5) != 0 || task(6) != 0;
    !busy && task(4) != 0 && velocity(ped).length() < 0.2
}

pub fn ped_handle(ptr: usize) -> Option<Handle> {
    unsafe { Pool::peds()?.handle_of(ptr) }
}

/// Weapon type -> world model id (needed loaded before giving the weapon).
pub fn weapon_model(ty: u8) -> Option<u16> {
    Some(match ty {
        1 => 331, 2 => 333, 3 => 334, 4 => 335, 5 => 336, 6 => 337, 7 => 338, 8 => 339, 9 => 341,
        10 => 321, 11 => 322, 12 => 323, 13 => 324, 14 => 325, 15 => 326, 16 => 342, 17 => 343, 18 => 344,
        22 => 346, 23 => 347, 24 => 348, 25 => 349, 26 => 350, 27 => 351, 28 => 352, 29 => 353, 30 => 355,
        31 => 356, 32 => 372, 33 => 357, 34 => 358, 35 => 359, 36 => 360, 37 => 361, 38 => 362, 39 => 363,
        40 => 364, 41 => 365, 42 => 366, 43 => 367, 44 => 368, 45 => 369, 46 => 371,
        _ => return None,
    })
}

pub fn is_melee(ty: u8) -> bool {
    ty <= 15
}

/// Show `text` in the help box and keep it there (mod menu). Re-sending the
/// same text is cheap: the game ignores an unchanged message.
/// Ordinary (non-sticky) help message, e.g. power notifications.
pub fn help_quick(text: &str) {
    let clean: String = text.chars().map(|c| if c.is_ascii() && !c.is_ascii_control() { c } else { ' ' }).take(395).collect();
    let Ok(c) = CString::new(clean) else { return };
    unsafe {
        let f: extern "C" fn(*const u8, u8, u8, u8) = std::mem::transmute(FN_SET_HELP_MESSAGE);
        f(c.as_ptr() as *const u8, 1, 0, 0);
    }
}

pub fn help_box(text: &str) {
    let clean: String = text.chars().map(|c| if c.is_ascii() && !c.is_ascii_control() { c } else { ' ' }).take(395).collect();
    let Ok(c) = CString::new(clean) else { return };
    unsafe {
        let f: extern "C" fn(*const u8, u8, u8, u8) = std::mem::transmute(FN_SET_HELP_MESSAGE);
        f(c.as_ptr() as *const u8, 1, 1, 0);
    }
}

/// Remove any help-box text.
pub fn clear_help() {
    unsafe {
        let f: extern "C" fn(*const u8, u8, u8, u8) = std::mem::transmute(FN_SET_HELP_MESSAGE);
        f(std::ptr::null(), 0, 0, 0);
    }
}

/// Zero this frame's player input (controller state is 0x30 bytes).
pub unsafe fn freeze_player_input() {
    for i in (0..0x30).step_by(2) {
        write::<i16>(PAD0 + i, 0);
    }
}

/// Clear the enter/exit vehicle button so the native "F = enter as driver /
/// jack" logic never fires while on foot.
pub unsafe fn swallow_enter_button() {
    write::<i16>(PAD0 + PAD_NEW_TRIANGLE, 0);
    write::<i16>(PAD0 + PAD_OLD_TRIANGLE, 0);
}

// ---- script commands ---------------------------------------------------------

/// Builder for one SCM instruction, executed immediately via a scratch
/// CRunningScript (the same technique CLEO and plugin-sdk use).
pub struct Cmd {
    code: Vec<u8>,
}

/// Result of running a command: condition flag + local variables (for outputs).
pub struct CmdResult {
    pub cond: bool,
    pub vars: [i32; 32],
}

impl CmdResult {
    pub fn handle(&self, var: usize) -> Handle {
        self.vars[var]
    }
    pub fn float(&self, var: usize) -> f32 {
        f32::from_bits(self.vars[var] as u32)
    }
}

const RS_SIZE: usize = 0x100;
const RS_NAME: usize = 0x08;
const RS_BASE_IP: usize = 0x10;
const RS_CUR_IP: usize = 0x14;
const RS_LOCALS: usize = 0x3C;
const RS_ACTIVE: usize = 0xC4;
const RS_COND: usize = 0xC5;

impl Cmd {
    pub fn new(opcode: u16) -> Cmd {
        Cmd { code: opcode.to_le_bytes().to_vec() }
    }
    pub fn i(mut self, v: i32) -> Cmd {
        self.code.push(0x01);
        self.code.extend_from_slice(&v.to_le_bytes());
        self
    }
    pub fn f(mut self, v: f32) -> Cmd {
        self.code.push(0x06);
        self.code.extend_from_slice(&v.to_le_bytes());
        self
    }
    pub fn b(self, v: bool) -> Cmd {
        self.i(v as i32)
    }
    /// Output into local variable `idx` (read back from `CmdResult::vars`).
    pub fn out(mut self, idx: u16) -> Cmd {
        self.code.push(0x03);
        self.code.extend_from_slice(&idx.to_le_bytes());
        self
    }
    /// Variable-length string literal (type 0x0E).
    pub fn s(mut self, v: &str) -> Cmd {
        let bytes: Vec<u8> = v.bytes().take(255).collect();
        self.code.push(0x0E);
        self.code.push(bytes.len() as u8);
        self.code.extend_from_slice(&bytes);
        self
    }
    pub fn run(mut self) -> CmdResult {
        if !room_for_task(&self.code) {
            return CmdResult { cond: false, vars: [0; 32] };
        }
        // Padding so a mis-sized read never runs off the buffer.
        self.code.extend_from_slice(&[0u8; 16]);
        let mut rs = [0u8; RS_SIZE];
        rs[RS_NAME..RS_NAME + 5].copy_from_slice(b"coop\0");
        let ip = self.code.as_ptr() as usize as u32;
        rs[RS_BASE_IP..RS_BASE_IP + 4].copy_from_slice(&ip.to_le_bytes());
        rs[RS_CUR_IP..RS_CUR_IP + 4].copy_from_slice(&ip.to_le_bytes());
        rs[RS_ACTIVE] = 1;
        unsafe {
            let f: unsafe extern "thiscall" fn(*mut u8) -> i8 = std::mem::transmute(FN_PROCESS_ONE_COMMAND);
            f(rs.as_mut_ptr());
        }
        let mut vars = [0i32; 32];
        for (i, v) in vars.iter_mut().enumerate() {
            let o = RS_LOCALS + i * 4;
            *v = i32::from_le_bytes(rs[o..o + 4].try_into().unwrap());
        }
        CmdResult { cond: rs[RS_COND] != 0, vars }
    }
}

// Opcodes used (names as in Sanny Builder's SA opcode database).
pub mod op {
    pub const SET_CHAR_COORDINATES: u16 = 0x00A1;
    pub const DO_FADE: u16 = 0x016A;
    pub const SET_PLAYER_CONTROL: u16 = 0x01B4;
    pub const SWITCH_WIDESCREEN: u16 = 0x02A3;
    pub const LOAD_CUTSCENE: u16 = 0x02E4;
    pub const HAS_CUTSCENE_LOADED: u16 = 0x06B9;
    pub const START_CUTSCENE: u16 = 0x02E7;
    pub const HAS_CUTSCENE_FINISHED: u16 = 0x02E9;
    pub const CLEAR_CUTSCENE: u16 = 0x02EA;
    pub const RESTORE_CAMERA_JUMPCUT: u16 = 0x02EB;
    pub const PLAY_MISSION_PASSED_TUNE: u16 = 0x0394;
    pub const LOAD_SCENE: u16 = 0x03CB;
    pub const SET_AREA_VISIBLE: u16 = 0x04BB;
    pub const FREEZE_CHAR_POSITION: u16 = 0x04D7;
    pub const SET_CHAR_AREA_VISIBLE: u16 = 0x0860;
    pub const CREATE_CHAR: u16 = 0x009A;
    pub const DELETE_CHAR: u16 = 0x009B;
    pub const CREATE_CAR: u16 = 0x00A5;
    pub const DELETE_CAR: u16 = 0x00A6;
    pub const SET_CAR_COORDINATES: u16 = 0x00AB;
    pub const CAR_GOTO_COORDINATES: u16 = 0x00A7;
    pub const SET_CAR_CRUISE_SPEED: u16 = 0x00AD;
    pub const SET_CAR_DRIVING_STYLE: u16 = 0x00AE;
    pub const IS_CHAR_IN_CAR: u16 = 0x00DB;
    pub const IS_CHAR_IN_ANY_CAR: u16 = 0x00DF;
    pub const ADD_SCORE: u16 = 0x0109;
    pub const CREATE_CHAR_INSIDE_CAR: u16 = 0x0129;
    pub const REMOVE_BLIP: u16 = 0x0164;
    pub const CHANGE_BLIP_COLOUR: u16 = 0x0165;
    pub const CHANGE_BLIP_DISPLAY: u16 = 0x018B;
    pub const SET_CHAR_HEADING: u16 = 0x0173;
    pub const SET_CAR_HEADING: u16 = 0x0175;
    pub const ADD_BLIP_FOR_CHAR: u16 = 0x0187;
    pub const ADD_BLIP_FOR_COORD: u16 = 0x018A;
    pub const GET_MAXIMUM_NUMBER_OF_PASSENGERS: u16 = 0x01EA;
    pub const SET_CAR_DENSITY_MULTIPLIER: u16 = 0x01EB;
    pub const SET_MAX_WANTED_LEVEL: u16 = 0x01F0;
    pub const GET_PLAYER_CHAR: u16 = 0x01F5;
    pub const SET_CAR_COLOURS: u16 = 0x0229;
    pub const REQUEST_MODEL: u16 = 0x0247;
    pub const HAS_MODEL_LOADED: u16 = 0x0248;
    pub const SET_CHAR_PROOFS: u16 = 0x02AB;
    pub const GIVE_WEAPON_TO_CHAR: u16 = 0x01B2;
    pub const SET_PED_DENSITY_MULTIPLIER: u16 = 0x03DE;
    pub const MARK_MODEL_AS_NO_LONGER_NEEDED: u16 = 0x0249;
    pub const IS_CHAR_DEAD: u16 = 0x0118;
    pub const SET_CAR_PROOFS: u16 = 0x02AC;
    pub const SET_CURRENT_CHAR_WEAPON: u16 = 0x01B9;
    pub const GET_CURRENT_CHAR_WEAPON: u16 = 0x0470;
    pub const TASK_PLAY_ANIM: u16 = 0x0605;
    pub const GET_SCRIPT_TASK_STATUS: u16 = 0x062E;
    pub const IS_CHAR_PLAYING_ANIM: u16 = 0x0611;
    pub const IS_CHAR_IN_WATER: u16 = 0x04AD;
    pub const STORE_WANTED_LEVEL: u16 = 0x01C0;
    pub const ALTER_WANTED_LEVEL_NO_DROP: u16 = 0x010E;
    pub const IS_CAR_DEAD: u16 = 0x0119;
    pub const EXPLODE_CAR: u16 = 0x020B;
    pub const GET_TIME_OF_DAY: u16 = 0x00BF;
    pub const SET_CHAR_SUFFERS_CRITICAL_HITS: u16 = 0x0446;
    pub const IS_PLAYER_PLAYING: u16 = 0x0256;
    pub const REQUEST_ANIMATION: u16 = 0x04ED;
    pub const HAS_ANIMATION_LOADED: u16 = 0x04EE;
    pub const TASK_DRIVE_BY: u16 = 0x0713;
    pub const SET_CHAR_ACCURACY: u16 = 0x02E2;
    pub const SET_CHAR_SHOOT_RATE: u16 = 0x07DD;
    pub const TASK_AIM_GUN_AT_COORD: u16 = 0x0667;
    pub const TASK_SHOOT_AT_COORD: u16 = 0x0668;
    pub const GET_ACTIVE_CAMERA_COORDINATES: u16 = 0x068D;
    pub const GET_ACTIVE_CAMERA_POINT_AT: u16 = 0x068E;
    pub const REMOVE_ALL_CHAR_WEAPONS: u16 = 0x048F;
    pub const SET_CHAR_HEALTH: u16 = 0x0223;
    pub const ADD_ARMOUR_TO_CHAR: u16 = 0x035F;
    pub const SET_CAR_HEALTH: u16 = 0x0224;
    pub const FIX_CAR: u16 = 0x0A30;
    pub const GET_PLAYER_GROUP: u16 = 0x07AF;
    pub const SET_GROUP_MEMBER: u16 = 0x0631;
    pub const SET_TIME_OF_DAY: u16 = 0x00C0;
    pub const FORCE_WEATHER_NOW: u16 = 0x01B5;
    pub const SET_FIXED_CAMERA_POSITION: u16 = 0x015F;
    pub const POINT_CAMERA_AT_POINT: u16 = 0x0160;
    pub const GET_CURRENT_VEHICLE_PAINTJOB: u16 = 0x0988;
    pub const WARP_CHAR_INTO_CAR: u16 = 0x036A;
    pub const WARP_CHAR_FROM_CAR_TO_COORD: u16 = 0x0362;
    pub const LOAD_ALL_MODELS_NOW: u16 = 0x038B;
    pub const ADD_SPHERE: u16 = 0x03BC;
    pub const REMOVE_SPHERE: u16 = 0x03BD;
    pub const STORE_CAR_CHAR_IS_IN_NO_SAVE: u16 = 0x03C0;
    pub const WARP_CHAR_INTO_CAR_AS_PASSENGER: u16 = 0x0430;
    pub const TASK_TOGGLE_DUCK: u16 = 0x04EB;
    pub const IS_CHAR_DUCKING: u16 = 0x0597;
    pub const TASK_ENTER_CAR_AS_PASSENGER: u16 = 0x05CA;
    pub const TASK_ENTER_CAR_AS_DRIVER: u16 = 0x05CB;
    pub const TASK_GO_STRAIGHT_TO_COORD: u16 = 0x05D3;
    pub const TASK_LEAVE_ANY_CAR: u16 = 0x0633;
    /// also when it's moving: they roll out
    pub const TASK_LEAVE_CAR_IMMEDIATELY: u16 = 0x0622;
    pub const CLEAR_CHAR_TASKS: u16 = 0x0687;
    pub const LOAD_CHAR_DECISION_MAKER: u16 = 0x060A;
    pub const SET_CHAR_DECISION_MAKER: u16 = 0x060B;
    /// also stops what can't be interrupted, like climbing into a car
    pub const CLEAR_CHAR_TASKS_IMMEDIATELY: u16 = 0x0792;
    pub const BUILD_PLAYER_MODEL: u16 = 0x070D;
    pub const GIVE_PLAYER_CLOTHES_OUTSIDE_SHOP: u16 = 0x087B;
    pub const SET_PLAYER_MODEL: u16 = 0x09C7;
    pub const SET_CAN_BURST_CAR_TYRES: u16 = 0x053F;
    pub const DRAW_CORONA: u16 = 0x024F;
    pub const ADD_EXPLOSION: u16 = 0x020C;
    pub const IS_LINE_OF_SIGHT_CLEAR: u16 = 0x06BD;
    pub const GET_GROUND_Z_FOR_3D_COORD: u16 = 0x02CE;
    pub const LOAD_SPECIAL_CHARACTER: u16 = 0x023C;
    pub const HAS_SPECIAL_CHARACTER_LOADED: u16 = 0x023D;
    pub const ADD_VEHICLE_MOD: u16 = 0x06E7;
    pub const REMOVE_VEHICLE_MOD: u16 = 0x06E8;
    pub const REQUEST_VEHICLE_MOD: u16 = 0x06E9;
    pub const HAS_VEHICLE_MOD_LOADED: u16 = 0x06EA;
    pub const MARK_VEHICLE_MOD_AS_NO_LONGER_NEEDED: u16 = 0x06EB;
    pub const GET_NUM_AVAILABLE_PAINTJOBS: u16 = 0x06EC;
    pub const GIVE_VEHICLE_PAINTJOB: u16 = 0x06ED;
}

/// ped type for remote players / traffic drivers (CIVMALE).
pub const PEDTYPE_CIVMALE: i32 = 4;
/// `TASK_GO_STRAIGHT_TO_COORD` move modes.
pub const MOVE_WALK: i32 = 4;
pub const MOVE_RUN: i32 = 6;
pub const MOVE_SPRINT: i32 = 7;

/// CStreaming::ms_memoryAvailable (bytes); the game starts it at 50 MB.
pub const STREAMING_MEMORY: usize = 0x008A_5A80;
pub const STREAMING_MEMORY_WANTED: u32 = 256 * 1024 * 1024;

/// Models we've asked the streamer for and are still waiting on.
static PENDING: std::sync::Mutex<Vec<(u16, std::time::Instant)>> = std::sync::Mutex::new(Vec::new());
const MAX_PENDING: usize = 4;

/// Non-blocking: true once the model is in memory; otherwise asks the streamer
/// for it and returns false (try again next frame). Never stalls the game, and
/// keeps at most a few requests outstanding: a pile of queued requests is what
/// made a later "load everything now" overflow streaming memory and hang.
pub fn request_model(model: u16) -> bool {
    if !has_file(model) {
        return false;
    }
    let mut pending = PENDING.lock().unwrap();
    if Cmd::new(op::HAS_MODEL_LOADED).i(model as i32).run().cond {
        pending.retain(|(m, _)| *m != model);
        return true;
    }
    // Drop requests that never completed (and tell the streamer to forget them).
    pending.retain(|(m, t)| {
        let stale = t.elapsed() > std::time::Duration::from_secs(8);
        if stale {
            Cmd::new(op::MARK_MODEL_AS_NO_LONGER_NEEDED).i(*m as i32).run();
        }
        !stale
    });
    if pending.iter().any(|(m, _)| *m == model) {
        return false;
    }
    if pending.len() >= MAX_PENDING {
        return false;
    }
    Cmd::new(op::REQUEST_MODEL).i(model as i32).run();
    pending.push((model, std::time::Instant::now()));
    false
}

/// Make sure the streamer has room for co-op's extra peds and cars.
pub fn ensure_streaming_memory() {
    unsafe {
        if read::<u32>(STREAMING_MEMORY) < STREAMING_MEMORY_WANTED {
            write::<u32>(STREAMING_MEMORY, STREAMING_MEMORY_WANTED);
        }
    }
}

/// Let the streamer unload the model once nothing uses it.
pub fn release_model(model: u16) {
    Cmd::new(op::MARK_MODEL_AS_NO_LONGER_NEEDED).i(model as i32).run();
}

/// Free ped pool slots (140 total in this build).
pub fn ped_slots_free() -> i32 {
    unsafe { Pool::peds().map(|p| p.free_slots()).unwrap_or(0) }
}

pub fn vehicle_slots_free() -> i32 {
    unsafe { Pool::vehicles().map(|p| p.free_slots()).unwrap_or(0) }
}

/// CModelInfo's pointers; in each, +4 the key of its name, +8 users (u16).
const MODEL_INFOS: usize = 0x00A9_B0C8;
/// CStreaming's list, 0x14 bytes a model; +0xC is its size on disc.
const STREAMING_INFOS: usize = 0x008E_4CC0;
/// CDirectory of what's in the archives without a model of its own, such as the
/// story's characters: +0 entries (0x20 bytes, name at +8), +8 how many.
const EXTRA_OBJECTS: usize = 0x008E_48D0;
const FN_UPPERCASE_KEY: usize = 0x0053_CF30;
/// Models a script fills with a character by name ("special characters").
pub const SPECIAL_MODELS: std::ops::RangeInclusive<u16> = 290..=299;

/// Is there a file to load for this model? The game waits forever for one that
/// hasn't, as an empty special character slot.
pub fn has_file(model: u16) -> bool {
    (model as usize) < 20_000 && unsafe { read::<usize>(MODEL_INFOS + model as usize * 4) != 0 && read::<u32>(STREAMING_INFOS + model as usize * 0x14 + 0xC) != 0 }
}

/// Who's in a special character slot now, as the key of their name.
pub fn special_key(model: u16) -> u32 {
    if !SPECIAL_MODELS.contains(&model) || !has_file(model) {
        return 0;
    }
    unsafe { read(read::<usize>(MODEL_INFOS + model as usize * 4) + 4) }
}

/// The game's key for a name.
pub fn name_key(name: &str) -> u32 {
    let Ok(name) = std::ffi::CString::new(name) else { return 0 };
    let key_of: extern "C" fn(*const u8) -> u32 = unsafe { std::mem::transmute(FN_UPPERCASE_KEY) };
    key_of(name.as_ptr() as *const u8)
}

/// Is anyone wearing this model?
pub fn model_in_use(model: u16) -> bool {
    let info: usize = unsafe { read(MODEL_INFOS + model as usize * 4) };
    info != 0 && unsafe { read::<u16>(info + 8) } != 0
}

/// The character with this key, if this game has them.
pub fn special_name(key: u32) -> Option<String> {
    unsafe {
        let dir: usize = read(EXTRA_OBJECTS);
        if dir < 0x10000 || key == 0 {
            return None;
        }
        let (list, n): (usize, u32) = (read(dir), read(dir + 8));
        let key_of: extern "C" fn(*const u8) -> u32 = std::mem::transmute(FN_UPPERCASE_KEY);
        (0..n.min(4096) as usize).map(|i| list + i * 0x20 + 8).find_map(|name| {
            let b: [u8; 24] = read(name);
            // (a script's text for a name is 8 long)
            let len = b.iter().position(|c| *c == 0).filter(|l| (1..8).contains(l))?;
            (key_of(name as *const u8) == key).then(|| String::from_utf8_lossy(&b[..len]).into_owned())
        })
    }
}

pub fn load_model(model: u16) {
    if !has_file(model) {
        crate::log!("model {model} has no file here; not loading it");
        return;
    }
    let r = Cmd::new(op::HAS_MODEL_LOADED).i(model as i32).run();
    if !r.cond {
        Cmd::new(op::REQUEST_MODEL).i(model as i32).run();
        Cmd::new(op::LOAD_ALL_MODELS_NOW).run();
    }
}

pub fn player_char() -> Handle {
    Cmd::new(op::GET_PLAYER_CHAR).i(0).out(0).run().handle(0)
}

/// CTheCarGenerators' places for parked cars, 0x20 bytes each: +0 model (i16;
/// below zero: any, and then which it picked last), +2 its two colours, +4 where
/// (three i16, eighths of a metre), +0x18 the car there now (i16), +0x1C the map
/// file it's from (0: a script's, and then it goes into saves), +0x1D in use.
const PARKING: usize = 0x00C2_7AD0;
const PARKING_PLACES: usize = 500;
/// The game's loop over them (`mov eax, PARKING + 0x1D`).
const PARKING_LOOP: usize = 0x006F_31C0;

/// Fill the map's places for any parked car with one everyone agrees on, instead
/// of each game with its own. Returns the cars that were there already.
pub fn agree_on_parked_cars() -> Vec<Handle> {
    let mut old = vec![];
    unsafe {
        if read::<u8>(PARKING_LOOP) != 0xB8 || read::<u32>(PARKING_LOOP + 1) != (PARKING + 0x1D) as u32 {
            return old;
        }
        for p in (0..PARKING_PLACES).map(|i| PARKING + i * 0x20) {
            if read::<u8>(p + 0x1D) == 0 || read::<u8>(p + 0x1C) == 0 || read::<i16>(p) >= 0 {
                continue;
            }
            let (model, colours) = protocol::road::parked_car(read(p + 4));
            write::<i16>(p, model as i16);
            write::<[u8; 2]>(p + 2, colours);
            old.extend(Some(read::<i16>(p + 0x18) as Handle).filter(|h| vehicle_ptr(*h).is_some()));
        }
    }
    old
}

/// The C library's srand() and rand(), which the game uses for everything.
const FN_SRAND: usize = 0x0082_1B11;
const FN_RAND: usize = 0x0082_1B1E;

/// Run `f` with the game's dice falling the same way for the same `seed` on
/// every PC. A car's extra parts (roof rack, load...) are picked with them.
pub fn with_same_luck<T>(seed: u32, f: impl FnOnce() -> T) -> T {
    // (`mov ecx, [esp+4]`, and the multiplier in rand())
    if unsafe { read::<u32>(FN_SRAND + 5) != 0x0424_4C8B || read::<u32>(FN_RAND + 10) != 0x0003_43FD } {
        return f();
    }
    let (srand, rand): (extern "C" fn(u32), extern "C" fn() -> u32) = unsafe { (std::mem::transmute(FN_SRAND), std::mem::transmute(FN_RAND)) };
    let after = (rand() << 16) ^ rand();
    srand(seed.wrapping_mul(0x9E37_79B1));
    let out = f();
    srand(after);
    out
}

/// The orders scripts have given people, until they're done: +0 the opcode, +4 the
/// event if they haven't got to it yet, +8 the task, +0xC who. With all of them
/// taken the game writes outside the table and crashes.
const TASK_ORDERS: usize = 0x00C0_B1E8;
const TASK_ORDERS_MAX: usize = 128;
/// Kept free for the game's own scripts.
const TASK_ORDERS_SPARE: usize = 16;

/// May this command run? Not if it's one more order for someone who hasn't got
/// to the last ones, or if there's no room for it.
fn room_for_task(code: &[u8]) -> bool {
    let op = u16::from_le_bytes([code[0], code[1]]);
    let task = [op::TASK_PLAY_ANIM, op::TASK_DRIVE_BY, op::TASK_AIM_GUN_AT_COORD, op::TASK_SHOOT_AT_COORD, op::TASK_TOGGLE_DUCK, op::TASK_ENTER_CAR_AS_PASSENGER, op::TASK_ENTER_CAR_AS_DRIVER, op::TASK_GO_STRAIGHT_TO_COORD, op::TASK_LEAVE_ANY_CAR, op::TASK_LEAVE_CAR_IMMEDIATELY];
    if !task.contains(&op) || code.len() < 7 || code[2] != 0x01 {
        return true;
    }
    let who = ped_ptr(Handle::from_le_bytes([code[3], code[4], code[5], code[6]])).unwrap_or(0);
    let (mut free, mut waiting) = (0, 0);
    for at in (0..TASK_ORDERS_MAX).map(|i| TASK_ORDERS + i * 0x14) {
        let (event, task, ped): (usize, usize, usize) = unsafe { (read(at + 4), read(at + 8), read(at + 0xC)) };
        free += (event == 0 && task == 0 && ped == 0) as usize;
        waiting += (event != 0 && ped != 0 && ped == who) as usize;
    }
    let ok = free > TASK_ORDERS_SPARE && waiting < 2;
    if free <= TASK_ORDERS_SPARE {
        static TOLD: std::sync::Once = std::sync::Once::new();
        TOLD.call_once(|| crate::log!("only {free} task orders free: holding back"));
    }
    ok
}
