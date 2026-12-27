//! Signs: text slots carried by the sign block's state, the keyboard editor
//! opened when one is placed, and the read popup L2 opens on a placed sign.
//! Sixteen slots of four 16-character lines fit the RAM and save budget.

use crate::osk::{Action as OskAction, Direction, Keyboard};
use crate::*;

pub const MAX_SIGNS: usize = crate::bstate::SIGN_STATES as usize;
pub const LINE_CHARS: usize = 16;
pub const LINES: usize = 4;
pub const MAX_TEXT: usize = LINE_CHARS * LINES;
/// Worst-case bytes of the save section: count, then slot + len + text per sign.
pub const SAVE_MAX: usize = 1 + MAX_SIGNS * (2 + MAX_TEXT);

static mut USED: u16 = 0;
static mut LENS: [u8; MAX_SIGNS] = [0; MAX_SIGNS];
static mut TEXTS: [[u8; MAX_TEXT]; MAX_SIGNS] = [[0; MAX_TEXT]; MAX_SIGNS];

/// Which way each sign faces (0 +Z, 1 +X, 2 -Z, 3 -X), with WALL when it hangs
/// on the block behind it instead of standing on the one below.
static mut FACE: [u8; MAX_SIGNS] = [0; MAX_SIGNS];
pub const WALL: u8 = 4;

#[optimize(size)]
pub fn face(slot: u8) -> u8 {
    unsafe { FACE[slot as usize % MAX_SIGNS] }
}

/// Line `i` of the words on a sign.
#[optimize(size)]
pub fn line(slot: u8, i: usize) -> &'static str {
    let slot = slot as usize % MAX_SIGNS;
    unsafe {
        let len = LENS[slot] as usize;
        let from = (i * LINE_CHARS).min(len);
        let to = (from + LINE_CHARS).min(len);
        let text = &*(&raw const TEXTS[slot]);
        // ASCII always: the keyboard types nothing else and load() masks.
        core::str::from_utf8_unchecked(&text[from..to])
    }
}

#[optimize(size)]
pub fn clear() {
    unsafe { USED = 0 };
}

#[optimize(size)]
pub fn room() -> bool {
    unsafe {
        let u = USED;
        let mut i = 0;
        while i < MAX_SIGNS {
            if u & (1u16 << i) == 0 {
                return true;
            }
            i += 1;
        }
        false
    }
}

#[optimize(size)]
pub fn alloc(face: u8) -> Option<u8> {
    unsafe {
        let u = USED;
        let mut i = 0;
        while i < MAX_SIGNS {
            let bit = 1u16 << i;
            if u & bit == 0 {
                USED = u | bit;
                LENS[i] = 0;
                FACE[i] = face;
                return Some(i as u8);
            }
            i += 1;
        }
        None
    }
}

#[optimize(size)]
pub fn free_slot(slot: u8) {
    if (slot as usize) < MAX_SIGNS {
        unsafe { USED &= !(1u16 << slot) };
    }
}

#[optimize(size)]
pub fn save(out: &mut [u8]) -> usize {
    unsafe {
        let mut n = 0usize;
        let mut i = 0;
        while i < MAX_SIGNS {
            if USED & (1u16 << i) != 0 {
                n += 1;
            }
            i += 1;
        }
        out[0] = n as u8;
        let mut at = 1;
        i = 0;
        while i < MAX_SIGNS {
            if USED & (1u16 << i) != 0 {
                let len = LENS[i] as usize;
                // The way it faces rides above the slot number.
                out[at] = i as u8 | FACE[i] << 4;
                out[at + 1] = len as u8;
                let mut k = 0;
                while k < len {
                    out[at + 2 + k] = TEXTS[i][k];
                    k += 1;
                }
                at += 2 + len;
            }
            i += 1;
        }
        at
    }
}

#[optimize(size)]
pub fn validate(src: &[u8]) -> Option<usize> {
    let count = *src.first()? as usize;
    if count > MAX_SIGNS {
        return None;
    }
    let mut at = 1usize;
    let mut r = 0;
    while r < count {
        let slot = *src.get(at)? & 0x8F;
        let len = *src.get(at + 1)? as usize;
        if slot as usize >= MAX_SIGNS || len > MAX_TEXT {
            return None;
        }
        let end = at + 2 + len;
        if end > src.len() {
            return None;
        }
        at = end;
        r += 1;
    }
    Some(at)
}

#[optimize(size)]
pub fn load(src: &[u8]) -> usize {
    clear();
    if src.is_empty() {
        return 0;
    }
    let count = (src[0] as usize).min(MAX_SIGNS);
    let mut at = 1usize;
    let mut r = 0;
    unsafe {
        while r < count {
            if at + 2 > src.len() {
                return at;
            }
            let slot = (src[at] & 0x8F) as usize;
            let len = (src[at + 1] as usize).min(MAX_TEXT);
            if slot < MAX_SIGNS && at + 2 + len <= src.len() {
                USED |= 1u16 << slot;
                LENS[slot] = len as u8;
                FACE[slot] = src[at] >> 4 & 7;
                let mut k = 0;
                while k < len {
                    TEXTS[slot][k] = src[at + 2 + k] & 0x7F;
                    k += 1;
                }
                at += 2 + len;
            } else {
                return at;
            }
            r += 1;
        }
    }
    at
}

#[optimize(size)]
fn draw_text(font: &FontAtlas, x: i16, y: i16, bytes: &[u8], color: (u8, u8, u8)) {
    if bytes.is_empty() {
        return;
    }
    let s = unsafe { core::str::from_utf8_unchecked(bytes) };
    text_now(font, x, y, s, color);
}

/// The keyboard editor for a freshly placed sign. CIRCLE leaves it blank.
#[inline(never)]
#[optimize(size)]
pub fn edit(
    font: &FontAtlas,
    fb: &mut screen::Screen,
    slot: u8,
    prev_pad: ButtonState,
) -> bool {
    if slot as usize >= MAX_SIGNS {
        return true;
    }
    // Demos recorded before modal replay skipped the sign UI; don't stall them.
    if crate::demo_run::playing() && !crate::demo_run::modal_frames() {
        return true;
    }
    // PC live editing accepts direct keyboard typing; recording/playback keep
    // the recorded pad-driven OSK so VXDM streams stay cross-platform.
    #[cfg(not(target_arch = "mips"))]
    let text_input = !crate::demo_run::recording() && !crate::demo_run::playing();
    #[cfg(not(target_arch = "mips"))]
    if text_input {
        psx_io::ui::set_text_mode(true);
    }
    // Wait out the gameplay frame still in flight before drawing the immediate-
    // mode card; otherwise the first screen swap races the queued world frame
    // and flashes for a frame.
    settle_gpu();
    let mut buf = [0u8; MAX_TEXT];
    let mut len = 0usize;
    let mut kb = Keyboard::new();
    let mut prev = prev_pad;
    let mut real_prev = ButtonState::NONE;
    let (mut rl, mut rr, mut ru, mut rd) = (0u16, 0u16, 0u16, 0u16);
    loop {
        sfx::tick();
        music::tick();
        let state = poll_pad();
        let Some(pad) = crate::demo_run::modal_pad(&state, &mut real_prev) else {
            #[cfg(not(target_arch = "mips"))]
            if text_input {
                psx_io::ui::set_text_mode(false);
            }
            return false;
        };
        #[cfg(not(target_arch = "mips"))]
        if text_input {
            loop {
                let code = psx_io::ui::take_text();
                if code == 0 {
                    break;
                }
                match code {
                    8 => {
                        if len > 0 {
                            len -= 1;
                            sfx::blip();
                        }
                    }
                    10 => {
                        unsafe {
                            LENS[slot as usize] = len as u8;
                            let mut k = 0;
                            while k < len {
                                TEXTS[slot as usize][k] = buf[k];
                                k += 1;
                            }
                        }
                        psx_io::ui::set_text_mode(false);
                        sfx::confirm();
                        return true;
                    }
                    27 => {
                        psx_io::ui::set_text_mode(false);
                        sfx::blip();
                        return true;
                    }
                    c if (0x20..=0x7E).contains(&c) => {
                        if len < MAX_TEXT {
                            buf[len] = c as u8;
                            len += 1;
                            sfx::blip();
                        }
                    }
                    _ => {}
                }
            }
        }
        if pad.pressed_since(prev, button::CIRCLE) {
            #[cfg(not(target_arch = "mips"))]
            if text_input {
                psx_io::ui::set_text_mode(false);
            }
            sfx::blip();
            return true;
        }
        if nav_repeat(pad.is_held(button::LEFT), &mut rl) {
            kb.step(Direction::Left);
            sfx::blip();
        }
        if nav_repeat(pad.is_held(button::RIGHT), &mut rr) {
            kb.step(Direction::Right);
            sfx::blip();
        }
        if nav_repeat(pad.is_held(button::UP), &mut ru) {
            kb.step(Direction::Up);
            sfx::blip();
        }
        if nav_repeat(pad.is_held(button::DOWN), &mut rd) {
            kb.step(Direction::Down);
            sfx::blip();
        }
        let action = if pad.pressed_since(prev, button::CROSS) {
            Some(kb.activate())
        } else {
            kb.shortcut(pad, prev)
        };
        if let Some(action) = action {
            match action {
                OskAction::Insert(c) => {
                    if (0x20..=0x7E).contains(&c) && len < MAX_TEXT {
                        buf[len] = c;
                        len += 1;
                    }
                    sfx::blip();
                }
                OskAction::Backspace => {
                    if len > 0 {
                        len -= 1;
                    }
                    sfx::blip();
                }
                OskAction::Commit => {
                    unsafe {
                        LENS[slot as usize] = len as u8;
                        let mut k = 0;
                        while k < len {
                            TEXTS[slot as usize][k] = buf[k];
                            k += 1;
                        }
                    }
                    #[cfg(not(target_arch = "mips"))]
                    if text_input {
                        psx_io::ui::set_text_mode(false);
                    }
                    sfx::confirm();
                    return true;
                }
                OskAction::None => sfx::blip(),
            }
        }
        prev = pad;
        let white = (0xF0, 0xF0, 0xF0);
        gpu::draw_rect_flat(0, 0, crate::screen_w() as u16, 240, 0x18, 0x14, 0x10);
        let mut line = 0usize;
        while line < LINES {
            let start = line * LINE_CHARS;
            if start < len {
                let end = (start + LINE_CHARS).min(len);
                draw_text(font, 96, 8 + line as i16 * 12, &buf[start..end], white);
            }
            line += 1;
        }
        if len < MAX_TEXT {
            let cx = len % LINE_CHARS;
            let cy = len / LINE_CHARS;
            text_now(font, 96 + cx as i16 * 8, 8 + cy as i16 * 12, "_", amber());
        }
        kb.draw(font, "X: TYPE  O: CANCEL  []: DEL");
        draw_brightness_now();
        gpu::draw_sync();
        fb.swap();
    }
    true
}

#[optimize(size)]
fn amber() -> (u8, u8, u8) {
    (0xFF, 0xD0, 0x60)
}

/// Read a placed sign: a dark card with its four lines; O/X closes.
#[inline(never)]
#[optimize(size)]
pub fn read(
    font: &FontAtlas,
    fb: &mut screen::Screen,
    slot: u8,
    prev_pad: ButtonState,
) -> bool {
    let slot = slot as usize;
    if slot >= MAX_SIGNS {
        return true;
    }
    // Demos recorded before modal replay skipped the sign UI; don't stall them.
    if crate::demo_run::playing() && !crate::demo_run::modal_frames() {
        return true;
    }
    // Settle the asynchronous gameplay frame before the first immediate-mode
    // swap, matching the jukebox/loading/login screens (fixes sign-open flash).
    settle_gpu();
    let mut prev = prev_pad;
    let mut real_prev = ButtonState::NONE;
    loop {
        sfx::tick();
        music::tick();
        let state = poll_pad();
        let Some(pad) = crate::demo_run::modal_pad(&state, &mut real_prev) else {
            return false;
        };
        if pad.pressed_since(prev, button::CIRCLE)
            || pad.pressed_since(prev, button::CROSS)
            || pad.pressed_since(prev, button::START)
        {
            sfx::blip();
            break;
        }
        prev = pad;
        let white = (0xF0, 0xF0, 0xF0);
        let grey = (0x90, 0x90, 0x98);
        gpu::draw_rect_flat(0, 0, crate::screen_w() as u16, 240, 0x18, 0x14, 0x10);
        let len = unsafe {
            if USED & (1u16 << slot) != 0 {
                LENS[slot] as usize
            } else {
                0
            }
        };
        if len == 0 {
            text_now(font, 120, 96, "EMPTY SIGN", grey);
        } else {
            let mut line = 0usize;
            while line < LINES {
                let start = line * LINE_CHARS;
                if start < len {
                    let end = (start + LINE_CHARS).min(len);
                    let bytes = unsafe { &TEXTS[slot][start..end] };
                    draw_text(font, 96, 72 + line as i16 * 12, bytes, white);
                }
                line += 1;
            }
        }
        text_now(font, 132, 204, "O: BACK", white);
        draw_brightness_now();
        gpu::draw_sync();
        fb.swap();
    }
    true
}
