//! Draws the mod menu over the game, with the game's own 2D rectangles and
//! fonts, at the end of its 2D drawing.

use crate::mem::{read, redirect_call};
use crate::menu::{Row, RowKind, View};
use std::ffi::CString;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::time::Instant;

/// In Render2dStuff: its last call before it flushes the text.
const CALL_LAST_2D: usize = 0x0053_E522;
const LAST_2D: usize = 0x0044_7790;
/// RwEngineInstance; dOpenDevice.fpRenderStateSet is at +0x20
const RW_ENGINE: usize = 0x00C9_7B24;

const SCREEN_H: usize = 0x00C1_7048;
/// CVehicleModelInfo::ms_vehicleColourTable (r, g, b, a)
const COLOURS: usize = 0x00B4_E480;
// CSprite2d
const DRAW_RECT: usize = 0x0072_7B60;
const DRAW_SPRITE: usize = 0x0072_8350;
// RenderWare
const RASTER_CREATE: usize = 0x007F_B230;
const RASTER_LOCK: usize = 0x007F_B2D0;
const RASTER_UNLOCK: usize = 0x007F_AEC0;
const TEXTURE_CREATE: usize = 0x007F_37C0;

/// The logo: blue, green, red, alpha (made from the launcher's icon).
static LOGO: &[u8; LOGO_SIZE * LOGO_SIZE * 4] = include_bytes!("../assets/logo.bgra");
const LOGO_SIZE: usize = 128;
// CFont
const SET_SCALE: usize = 0x0071_9380;
const SET_COLOUR: usize = 0x0071_9430;
const SET_STYLE: usize = 0x0071_9490;
const SET_WRAP: usize = 0x0071_94D0;
const SET_RIGHT_WRAP: usize = 0x0071_94F0;
const SET_SHADOW: usize = 0x0071_9570;
const SET_EDGE: usize = 0x0071_9590;
const SET_PROPORTIONAL: usize = 0x0071_95B0;
const SET_BACKGROUND: usize = 0x0071_95C0;
const SET_JUSTIFY: usize = 0x0071_9600;
const SET_ALIGN: usize = 0x0071_9610;
const PRINT: usize = 0x0071_A700;
const FLUSH_TEXT: usize = 0x0071_A210;

static ORIG: AtomicUsize = AtomicUsize::new(0);

pub fn install() {
    unsafe {
        let target = (CALL_LAST_2D as isize + 5 + read::<i32>(CALL_LAST_2D + 1) as isize) as usize;
        if read::<u8>(CALL_LAST_2D) != 0xE8 || target != LAST_2D {
            crate::log!("menu: the game's code isn't as expected; no menu");
            return;
        }
        if let Some(orig) = redirect_call(CALL_LAST_2D, hk_last_2d as extern "C" fn() as usize) {
            ORIG.store(orig, Ordering::Relaxed);
        }
    }
}

extern "C" fn hk_last_2d() {
    unsafe {
        let orig: extern "C" fn() = std::mem::transmute(ORIG.load(Ordering::Relaxed));
        orig();
    }
    let r = std::panic::catch_unwind(|| {
        if let Ok(mut g) = crate::SYNC.try_lock() {
            if let Some(s) = g.as_mut() {
                s.draw_menu();
            }
        }
    });
    if r.is_err() {
        crate::log!("panic drawing the menu (continuing)");
    }
}

#[derive(Clone, Copy)]
struct Rgba(u8, u8, u8, u8);

impl Rgba {
    fn fade(self, by: f32) -> Rgba {
        Rgba(self.0, self.1, self.2, (self.3 as f32 * by.clamp(0.0, 1.0)) as u8)
    }
    fn mix(self, o: Rgba, t: f32) -> Rgba {
        let m = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t.clamp(0.0, 1.0)) as u8;
        Rgba(m(self.0, o.0), m(self.1, o.1), m(self.2, o.2), m(self.3, o.3))
    }
}

const ACCENT: Rgba = Rgba(252, 140, 56, 255);
const PANEL: Rgba = Rgba(12, 12, 14, 226);
const LINE: Rgba = Rgba(255, 255, 255, 26);
const TEXT: Rgba = Rgba(236, 236, 238, 255);
const DIM: Rgba = Rgba(150, 150, 156, 255);
const BLACK: Rgba = Rgba(10, 10, 10, 255);

unsafe fn rect(x: f32, y: f32, w: f32, h: f32, c: Rgba) {
    if w <= 0.0 || h <= 0.0 || c.3 == 0 {
        return;
    }
    let f: extern "C" fn(*const [f32; 4], *const [u8; 4]) = std::mem::transmute(DRAW_RECT);
    // left, bottom, right, top
    f(&[x, y + h, x + w, y], &[c.0, c.1, c.2, c.3]);
}

/// Rounded rectangle, with soft edges to the curves.
unsafe fn round(x: f32, y: f32, w: f32, h: f32, r: f32, c: Rgba) {
    let (x, y, w, h) = (x.round(), y.round(), w.round(), h.round());
    let r = r.min(w / 2.0).min(h / 2.0).floor();
    rect(x, y + r, w, h - 2.0 * r, c);
    for i in 0..r as i32 {
        let up = r - i as f32 - 0.5;
        let inset = r - (r * r - up * up).max(0.0).sqrt();
        let whole = inset.ceil();
        for row in [y + i as f32, y + h - 1.0 - i as f32] {
            rect(x + whole, row, w - 2.0 * whole, 1.0, c);
            let edge = c.fade(whole - inset);
            rect(x + whole - 1.0, row, 1.0, 1.0, edge);
            rect(x + w - whole, row, 1.0, 1.0, edge);
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Align {
    Left,
    Right,
}

/// Text centred on `y`, `size` pixels tall.
unsafe fn text(x: f32, y: f32, size: f32, style: u8, align: Align, c: Rgba, s: &str) {
    // the game stops at a leading '*', and '~' starts a code
    let s: String = s.chars().filter(|c| c.is_ascii() && !c.is_ascii_control() && *c != '~').collect();
    let s = s.trim_start_matches(['*', ' ']);
    let Ok(s) = CString::new(s) else { return };
    if s.is_empty() || c.3 == 0 {
        return;
    }
    let byte = |at: usize, v: u32| std::mem::transmute::<usize, extern "C" fn(u32)>(at)(v);
    let float = |at: usize, v: f32| std::mem::transmute::<usize, extern "C" fn(f32)>(at)(v);
    let scale: extern "C" fn(f32, f32) = std::mem::transmute(SET_SCALE);
    let background: extern "C" fn(u32, u32) = std::mem::transmute(SET_BACKGROUND);
    let print: extern "C" fn(f32, f32, *const i8) = std::mem::transmute(PRINT);
    let tall = size / 18.0;
    byte(SET_STYLE, style as u32);
    scale(tall * 0.47, tall);
    background(0, 0);
    byte(SET_PROPORTIONAL, 1);
    byte(SET_JUSTIFY, 0);
    byte(SET_SHADOW, 0);
    byte(SET_EDGE, 0);
    byte(SET_ALIGN, if align == Align::Left { 1 } else { 2 });
    float(SET_WRAP, 100_000.0);
    float(SET_RIGHT_WRAP, 0.0);
    byte(SET_COLOUR, u32::from_le_bytes([c.0, c.1, c.2, c.3]));
    print(x, y - size * 0.5, s.as_ptr());
}

unsafe fn state(which: u32, value: usize) {
    let engine: usize = read(RW_ENGINE);
    let set: extern "C" fn(u32, usize) -> i32 = std::mem::transmute(read::<usize>(engine + 0x20));
    set(which, value);
}

/// The logo as a texture for the game. 0: it couldn't be made.
unsafe fn logo() -> usize {
    static TEXTURE: OnceLock<usize> = OnceLock::new();
    *TEXTURE.get_or_init(|| {
        let create: extern "C" fn(i32, i32, i32, i32) -> usize = std::mem::transmute(RASTER_CREATE);
        let lock: extern "C" fn(usize, u32, u32) -> *mut u8 = std::mem::transmute(RASTER_LOCK);
        let unlock: extern "C" fn(usize) = std::mem::transmute(RASTER_UNLOCK);
        let texture: extern "C" fn(usize) -> usize = std::mem::transmute(TEXTURE_CREATE);
        // a texture, 8 bits each of red, green, blue and alpha
        let raster = create(LOGO_SIZE as i32, LOGO_SIZE as i32, 32, 0x504);
        if raster == 0 {
            return 0;
        }
        let to = lock(raster, 0, 1);
        if to.is_null() {
            return 0;
        }
        let stride = read::<i32>(raster + 0x18) as usize;
        if stride >= LOGO_SIZE * 4 {
            for (i, row) in LOGO.chunks_exact(LOGO_SIZE * 4).enumerate() {
                std::ptr::copy_nonoverlapping(row.as_ptr(), to.add(i * stride), row.len());
            }
        }
        unlock(raster);
        if stride >= LOGO_SIZE * 4 { texture(raster) } else { 0 }
    })
}

/// False: there isn't one to draw.
unsafe fn draw_logo(x: f32, y: f32, size: f32, fade: f32) -> bool {
    let texture = logo();
    if texture == 0 {
        return false;
    }
    state(9, 2); // smooth when scaled
    state(12, 1);
    let draw: extern "thiscall" fn(*const usize, *const [f32; 4], *const [u8; 4]) = std::mem::transmute(DRAW_SPRITE);
    let a = (255.0 * fade.clamp(0.0, 1.0)) as u8;
    draw(&texture, &[x, y + size, x + size, y], &[255, 255, 255, a]);
    true
}

/// Things that move smoothly.
pub struct Anim {
    last: Instant,
    /// 0 closed, 1 open
    shown: f32,
    cursor: f32,
    /// the page it was on
    page: String,
    last_view: Option<View>,
}

impl Anim {
    pub fn new() -> Anim {
        Anim { last: Instant::now(), shown: 0.0, cursor: 0.0, page: String::new(), last_view: None }
    }

    /// `view`: None when the menu's closed (it fades out).
    pub unsafe fn draw(&mut self, view: Option<View>) {
        let dt = self.last.elapsed().as_secs_f32().min(0.1);
        self.last = Instant::now();
        let to = view.is_some() as u8 as f32;
        self.shown += (to - self.shown) * (1.0 - (-dt * 16.0).exp());
        if view.is_some() {
            self.last_view = view;
        } else if self.shown < 0.02 {
            self.shown = 0.0;
            self.last_view = None;
        }
        let Some(v) = self.last_view.take() else { return };
        let page = v.crumbs.clone() + &v.title;
        let at = (v.cursor - v.first) as f32;
        if page != self.page || (at - self.cursor).abs() > 3.0 {
            self.page = page;
            self.cursor = at;
        }
        self.cursor += (at - self.cursor) * (1.0 - (-dt * 24.0).exp());

        // what the HUD wrote goes underneath
        let flush: extern "C" fn() = std::mem::transmute(FLUSH_TEXT);
        flush();
        for (s, val) in [(6, 0), (8, 0), (7, 2), (12, 1), (10, 5), (11, 6), (14, 0), (20, 1)] {
            state(s, val);
        }
        self.panel(&v);
        flush();
        self.last_view = Some(v);
    }

    unsafe fn panel(&self, v: &View) {
        let h = (read::<i32>(SCREEN_H) as f32).max(480.0);
        let k = h / 1080.0;
        let a = self.shown;
        let (w, row, pad) = (450.0 * k, 40.0 * k, 12.0 * k);
        let (head, foot) = (92.0 * k, 46.0 * k);
        let x = ((36.0 - (1.0 - a) * 40.0) * k).round();
        let y = (48.0 * k).round();
        let rows = v.rows.len() as f32;
        let height = head + rows * row + pad + foot;
        let right = x + w - pad - 14.0 * k;

        // ---- panel, header
        round(x - 1.0, y - 1.0, w + 2.0, height + 2.0, 17.0 * k, LINE.fade(a));
        round(x, y, w, height, 16.0 * k, PANEL.fade(a));
        let tx = if draw_logo((x + pad).round(), (y + 10.0 * k).round(), (74.0 * k).round(), a) {
            x + pad + 86.0 * k
        } else {
            round(x + pad + 2.0 * k, y + 22.0 * k, 5.0 * k, 48.0 * k, 2.5 * k, ACCENT.fade(a));
            x + pad + 20.0 * k
        };
        text(tx, y + 32.0 * k, 19.0 * k, 1, Align::Left, ACCENT.fade(a), if v.crumbs.len() > 30 { v.crumbs.rsplit("  /  ").next().unwrap_or_default() } else { &v.crumbs });
        text(tx, y + 57.0 * k, 33.0 * k, 1, Align::Left, TEXT.fade(a), &v.title);
        text(right, y + 57.0 * k, 20.0 * k, 1, Align::Right, DIM.fade(a), &format!("{} / {}", v.cursor + 1, v.count));
        let top = y + head;

        // ---- rows
        let sel = top + self.cursor * row;
        round(x + pad, sel + 2.0 * k, w - 2.0 * pad, row - 4.0 * k, 10.0 * k, ACCENT.fade(a));
        for (i, r) in v.rows.iter().enumerate() {
            let near = 1.0 - (i as f32 - self.cursor).abs();
            self.row(r, x + pad + 14.0 * k, right, top + (i as f32 + 0.5) * row, k, a, near);
        }
        if v.count > v.rows.len() {
            let track = rows * row - 8.0 * k;
            let bar = (track * rows / v.count as f32).max(20.0 * k);
            let t = v.first as f32 / (v.count - v.rows.len()) as f32;
            round(x + w - 7.0 * k, top + 4.0 * k + (track - bar) * t, 3.0 * k, bar, 1.5 * k, Rgba(255, 255, 255, 90).fade(a));
        }

        // ---- footer
        let fy = top + rows * row + pad;
        rect(x + pad, fy, w - 2.0 * pad, 1.0, LINE.fade(a));
        let mid = fy + foot * 0.5;
        match &v.status {
            Some(s) => {
                round(x + pad + 14.0 * k, mid - 4.0 * k, 8.0 * k, 8.0 * k, 4.0 * k, Rgba(52, 199, 89, 255).fade(a));
                text(x + pad + 32.0 * k, mid, 21.0 * k, 1, Align::Left, TEXT.fade(a), s);
            }
            None => {
                let sliding = v.rows.get(v.cursor - v.first).is_some_and(|r| matches!(r.kind, RowKind::Slider(..)));
                let help = if sliding { "Left / Right change    Enter standard" } else { "Enter select    Backspace back" };
                text(x + pad + 14.0 * k, mid, 19.0 * k, 1, Align::Left, DIM.fade(a), help);
                text(right, mid, 19.0 * k, 1, Align::Right, DIM.fade(a), "F7 close");
            }
        }
    }

    unsafe fn row(&self, r: &Row, x: f32, right: f32, y: f32, k: f32, a: f32, near: f32) {
        let info = matches!(r.kind, RowKind::Info);
        let ink = (if info { DIM } else { TEXT }).mix(BLACK, near * 2.0).fade(a);
        let mut x = x;
        if let RowKind::Colour(c, _) = r.kind {
            let rgb: [u8; 4] = read(COLOURS + c.min(127) as usize * 4);
            round(x - 1.0, y - 11.0 * k - 1.0, 22.0 * k + 2.0, 22.0 * k + 2.0, 6.0 * k, Rgba(255, 255, 255, 90).fade(a));
            round(x, y - 11.0 * k, 22.0 * k, 22.0 * k, 6.0 * k, Rgba(rgb[0], rgb[1], rgb[2], 255).fade(a));
            x += 34.0 * k;
        }
        let label: String = r.label.chars().take(34).collect();
        let y = if matches!(r.kind, RowKind::Slider(..)) { y - 5.0 * k } else { y };
        text(x, y, 23.5 * k, 1, Align::Left, ink, &label);
        text(right, y, 21.0 * k, 1, Align::Right, ink, &r.value);
        match r.kind {
            RowKind::Sub => {
                // a chevron
                for i in 0..6 {
                    let d = i as f32 * k;
                    rect(right - 6.0 * k + d, y - 6.0 * k + d, 2.5 * k, 1.5 * k, ink.fade(0.7));
                    rect(right - 6.0 * k + d, y + 5.0 * k - d, 2.5 * k, 1.5 * k, ink.fade(0.7));
                }
            }
            RowKind::Switch(on) => {
                let (w, h) = (40.0 * k, 22.0 * k);
                let off = Rgba(255, 255, 255, 50).mix(Rgba(0, 0, 0, 70), near);
                let fill = if on { Rgba(52, 199, 89, 255) } else { off };
                round(right - w, y - h / 2.0, w, h, h / 2.0, fill.fade(a));
                let knob = if on { right - h + 3.0 * k } else { right - w + 3.0 * k };
                round(knob, y - h / 2.0 + 3.0 * k, h - 6.0 * k, h - 6.0 * k, h / 2.0, Rgba(255, 255, 255, 255).fade(a));
            }
            RowKind::Tick(on) | RowKind::Colour(_, on) => {
                let d = 18.0 * k;
                let edge = if on { ACCENT.mix(BLACK, near * 2.0) } else { Rgba(255, 255, 255, 60).mix(Rgba(0, 0, 0, 110), near) };
                if on {
                    round(right - d, y - d / 2.0, d, d, d / 2.0, edge.fade(a));
                    let i = 6.0 * k;
                    round(right - d + i, y - d / 2.0 + i, d - 2.0 * i, d - 2.0 * i, d / 2.0, (if near > 0.5 { ACCENT } else { BLACK }).fade(a));
                } else {
                    let i = 4.0 * k;
                    round(right - d + i, y - d / 2.0 + i, d - 2.0 * i, d - 2.0 * i, d / 2.0, edge.fade(a));
                }
            }
            RowKind::Slider(at, usual) => {
                let (w, top) = (right - x, y + 14.0 * k);
                round(x, top, w, 4.0 * k, 2.0 * k, Rgba(255, 255, 255, 40).mix(Rgba(0, 0, 0, 70), near).fade(a));
                round(x, top, (w * at).max(4.0 * k), 4.0 * k, 2.0 * k, ACCENT.mix(BLACK, near * 2.0).fade(a));
                rect(x + w * usual - k, top - 3.0 * k, 2.0 * k, 10.0 * k, Rgba(255, 255, 255, 200).mix(BLACK, near * 2.0).fade(a));
            }
            RowKind::Action | RowKind::Info => {}
        }
    }
}

