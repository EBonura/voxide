//! The nested options tree: Java's pause menu and Options screens.
//!
//! Which pages and rows exist is menu_tree.rs (plain data, host-tested). This
//! file steers and draws it.
//!
//! One pad grammar everywhere, the inventory's and the chests': X
//! enters a sub-page or does the row, LEFT and RIGHT change a value, O goes up
//! one level (and closes the pause menu from its first page), START leaves the
//! whole tree. Each page remembers its cursor. A changed value lives in RAM
//! only until SAVE SETTINGS writes the card; nothing here saves on its own.
//!
//! Drawn through `controls::Ink`, so the pause menu (display list) and the
//! title screen (immediate draws) share one layout. Menu code: built for size
//! and kept out of the gameplay loop.

use crate::controls::Ink;
use crate::menu_tree::{self as tree, Kind, Page, PAGES};
use crate::*;

/// The page number the cheats screen (cheat.rs) publishes: it hangs off
/// GAMEPLAY and draws itself.
pub const CHEATS_PAGE: u32 = 6;

static mut PAGE: Page = Page::Pause;
/// The cursor of every page, kept between visits within one screen's tree
/// (the first page always opens on its first row).
static mut CUR: [u8; PAGES] = [0; PAGES];
/// The tree was opened from the title screen: no pause page, no cheats.
static mut AT_TITLE: bool = false;
/// The cheats screen's cursor (it draws and steers itself, see cheat.rs).
static mut CHEAT_CUR: u8 = 0;
/// LOAD WORLD was pressed over unsaved changes: ask for a second press.
static mut LOAD_ARMED: bool = false;
/// SAVE AND QUIT started the save that is in flight.
static mut QUIT_PENDING: bool = false;
/// That save finished (or was waived): leave for the title screen.
static mut QUIT_READY: bool = false;

/// What the gameplay loop has to do after a frame of the pause menu.
#[derive(Copy, Clone, PartialEq, Eq)]
pub enum Out {
    None,
    /// Leave the menu: BACK TO GAME, O on the first page. On the title
    /// screen, back to the title.
    Close,
    /// Open the controls card.
    Controls,
    /// Open the cheats screen.
    Cheats,
    /// Ask to reset a loaded chunk's edits.
    ResetChunk,
    /// A world was loaded from the card: the player may stand in a portal.
    Loaded,
    /// Save was chosen: show the saving screen before calling `save::begin`.
    Save,
    /// RECORD DEMO was chosen: run the block-budget/record preflight.
    RecordDemo,
    /// STOP RECORDING... was chosen while a recording is active/suspended.
    StopRecording,
}

#[optimize(size)]
fn at_title() -> bool {
    unsafe { AT_TITLE }
}

fn rows(page: Page) -> &'static [tree::Row] {
    tree::rows(page, at_title())
}

#[inline(never)]
#[optimize(size)]
fn clear_msg() {
    // Leaving the row or reopening the menu dismisses the format question.
    // The next press must ask again, even when the same card is still in.
    unsafe {
        OPT_MSG = "";
        SETTINGS_FORMAT_OK = false;
        LOAD_ARMED = false;
    }
    save::cancel_format();
}

/// Every cursor and flag back to a cold boot's (quitting to the title).
#[inline(never)]
#[optimize(size)]
pub fn reset_session() {
    unsafe {
        PAGE = Page::Pause;
        CUR = [0; PAGES];
        AT_TITLE = false;
        CHEAT_CUR = 0;
        LOAD_ARMED = false;
        QUIT_PENDING = false;
        QUIT_READY = false;
    }
    clear_msg();
}

/// The pause menu opens on its first page, first row (Java reopens it fresh).
#[inline(never)]
#[optimize(size)]
pub fn open_pause() {
    open(false);
}

/// The title screen's SETTINGS card: the OPTIONS page, first row.
#[inline(never)]
#[optimize(size)]
pub fn open_title() {
    open(true);
}

fn open(title: bool) {
    let first = tree::first(title);
    unsafe {
        if AT_TITLE != title {
            CUR = [0; PAGES]; // the other screen's tree: no cursor carries over
        }
        AT_TITLE = title;
        PAGE = first;
        CUR[first as usize] = 0;
        QUIT_PENDING = false;
        QUIT_READY = false;
    }
    clear_msg();
}

/// The cursor row of the open page.
#[optimize(size)]
pub fn cursor() -> usize {
    unsafe { CUR[PAGE as usize] as usize }
}

/// The open page's number, for the settings receipt.
#[optimize(size)]
pub fn page_id() -> u32 {
    unsafe { PAGE as u32 }
}

#[cfg(not(target_arch = "mips"))]
pub(crate) fn agent_state() -> (u32, u32) {
    unsafe { (PAGE as u32, CUR[PAGE as usize] as u32) }
}

pub fn cheat_cursor() -> usize {
    unsafe { CHEAT_CUR as usize }
}

#[optimize(size)]
pub fn set_cheat_cursor(sel: usize) {
    unsafe { CHEAT_CUR = sel as u8 };
}

/// O: up one level. True when that leaves the tree (the first page).
#[inline(never)]
#[optimize(size)]
pub fn back() -> bool {
    match tree::parent(unsafe { PAGE }, at_title()) {
        Some(page) => {
            unsafe { PAGE = page };
            sfx::blip();
            clear_msg();
            false
        }
        None => true,
    }
}

#[optimize(size)]
fn toggle_tutorial() {
    unsafe {
        TUT_ENABLED = !TUT_ENABLED;
        if TUT_ENABLED && TUT_STEP >= TUT_DONE {
            tut_reset(); // re-enabling after a finish restarts it
        }
        // Kept by SAVE SETTINGS, like the other preferences.
        SETTINGS_PROFILE.set_game_flag(TUTORIAL_OFF, !TUT_ENABLED);
        SETTINGS_DIRTY = true;
        SETTINGS_SAVE_STATUS = "";
        SETTINGS_FORMAT_OK = false;
    }
}

/// One frame of cursor, values and confirm on the open page. Returns the row
/// that X chose when it needs the caller's context; value rows and the
/// tutorial switch are handled here.
#[optimize(size)]
fn step(pad: ButtonState, prev: ButtonState, up: bool, down: bool) -> Option<Kind> {
    let page = unsafe { PAGE };
    let rows = rows(page);
    let n = rows.len();
    let mut cur = (unsafe { CUR[page as usize] } as usize).min(n - 1);
    if up || down {
        cur = if up {
            cur.checked_sub(1).unwrap_or(n - 1)
        } else if cur + 1 == n {
            0
        } else {
            cur + 1
        };
        unsafe { CUR[page as usize] = cur as u8 };
        clear_msg();
        sfx::blip();
        // Never activate a row the player hasn't seen highlighted yet.
        // In particular, Up from Back to Game wraps to Save and Quit.
        return None;
    }
    #[cfg(not(target_arch = "mips"))]
    let mut mouse_cross = false;
    #[cfg(not(target_arch = "mips"))]
    let mut mouse_dir = 0i32;
    #[cfg(not(target_arch = "mips"))]
    {
        let ui = crate::ui_mouse();
        if let Some((mx, my)) = ui.logical() {
            let mut air = 0i16;
            let mut found = None;
            let mut j = 0;
            while j < rows.len() {
                if rows[j].gap {
                    air = 8;
                }
                let y = MENU_ROWS_Y + (j * MENU_ROW_H) as i16 + air;
                let by = y - 3;
                if mx >= MENU_BTN_X
                    && mx < MENU_BTN_X + MENU_BTN_W
                    && my >= by
                    && my < by + MENU_BTN_H
                {
                    found = Some(j);
                    break;
                }
                j += 1;
            }
            if let Some(j) = found {
                if (ui.moved || ui.left || ui.right) && cur != j {
                    cur = j;
                    unsafe { CUR[page as usize] = cur as u8 };
                    clear_msg();
                    sfx::blip();
                }
                if ui.left {
                    let toggle = match rows[cur].kind {
                        Kind::Set(i) => matches!(
                            i,
                            tree::S_INVERT_Y
                                | tree::S_BOBBING
                                | tree::S_COORDS
                                | tree::S_SPRINT_TOGGLE
                                | tree::S_SNEAK_TOGGLE
                        ),
                        Kind::Tutorial | Kind::Difficulty => true,
                        _ => false,
                    };
                    if toggle || !matches!(rows[cur].kind, Kind::Set(_)) {
                        mouse_cross = true;
                    } else {
                        mouse_dir = 1;
                    }
                }
            }
        }
    }
    let kind = rows[cur].kind;
    let pad_dir = if pad.pressed_since(prev, button::LEFT) {
        -1
    } else if pad.pressed_since(prev, button::RIGHT) {
        1
    } else {
        0
    };
    #[cfg(not(target_arch = "mips"))]
    let dir = if pad_dir != 0 { pad_dir } else { mouse_dir };
    #[cfg(target_arch = "mips")]
    let dir = pad_dir;
    // A direction and Cross in the same poll must not toggle twice.
    #[cfg(not(target_arch = "mips"))]
    let cross = pad.pressed_since(prev, button::CROSS) || mouse_cross;
    #[cfg(target_arch = "mips")]
    let cross = pad.pressed_since(prev, button::CROSS);
    let locked_change = match kind {
        Kind::Set(i) => {
            dir != 0
                || (cross
                    && matches!(
                        i,
                        tree::S_INVERT_Y
                            | tree::S_BOBBING
                            | tree::S_COORDS
                            | tree::S_SPRINT_TOGGLE
                            | tree::S_SNEAK_TOGGLE
                    ))
        }
        Kind::Tutorial | Kind::Difficulty => dir != 0 || cross,
        _ => false,
    };
    if crate::demo_run::recording()
        && (locked_change || kind == Kind::ResetChunk)
    {
        unsafe { OPT_MSG = "LOCKED WHILE RECORDING" };
        sfx::blip();
        return None;
    }
    match kind {
        Kind::Set(i)
            if dir != 0
                || (cross
                    && matches!(
                        i,
                        tree::S_INVERT_Y
                            | tree::S_BOBBING
                            | tree::S_COORDS
                            | tree::S_SPRINT_TOGGLE
                            | tree::S_SNEAK_TOGGLE
                    )) =>
        {
            setting_adjust(i, dir);
            clear_msg();
        }
        Kind::Tutorial if dir != 0 || cross => toggle_tutorial(),
        Kind::Difficulty if dir != 0 || cross => {
            crate::mode::set_peaceful(!crate::mode::peaceful());
            clear_msg();
        }
        Kind::Set(_) | Kind::Tutorial | Kind::Difficulty => return None,
        k => return cross.then_some(k),
    }
    sfx::blip();
    None
}

/// One frame of the open page. `world` is the player and the world clock in a
/// game, None on the title screen. The caller has already taken O and START.
#[inline(never)]
#[optimize(size)]
pub fn input(
    pad: ButtonState,
    prev: ButtonState,
    up: bool,
    down: bool,
    world: Option<(&mut Player, &mut u32)>,
    fb: &mut crate::screen::Screen,
    font: &FontAtlas,
) -> Out {
    let Some(kind) = step(pad, prev, up, down) else {
        return Out::None;
    };
    sfx::confirm();
    match kind {
        Kind::Go(page) => {
            unsafe { PAGE = page };
            clear_msg();
            Out::None
        }
        Kind::Done => {
            if back() {
                Out::Close
            } else {
                Out::None
            }
        }
        Kind::Resume => Out::Close,
        Kind::Controls => {
            controls::open();
            clear_msg();
            Out::Controls
        }
        Kind::Cheats => {
            clear_msg();
            Out::Cheats
        }
        Kind::ResetChunk => {
            clear_msg();
            Out::ResetChunk
        }
        Kind::SaveSettings => {
            save_shared_settings(fb, font);
            Out::None
        }
        Kind::SaveWorld => {
            if world.is_some() {
                unsafe { OPT_MSG = "" };
                Out::Save
            } else {
                Out::None
            }
        }
        Kind::RecordDemo => {
            clear_msg();
            if crate::demo_run::recording() {
                Out::StopRecording
            } else {
                Out::RecordDemo
            }
        }
        Kind::SaveQuit => {
            // A failed save keeps the player in the menu with the reason
            // (save_step shows it); X again tries the save again.
            if world.is_some() {
                unsafe {
                    QUIT_PENDING = true;
                    OPT_MSG = "";
                }
                Out::Save
            } else {
                Out::None
            }
        }
        Kind::LoadWorld => {
            let Some((player, day)) = world else {
                return Out::None;
            };
            if !unsafe { LOAD_ARMED } && crate::world_dirty() {
                unsafe {
                    LOAD_ARMED = true;
                    OPT_MSG = "UNSAVED CHANGES: X AGAIN TO LOAD";
                }
                sfx::blip();
                return Out::None;
            }
            unsafe { LOAD_ARMED = false };
            let probe = save::probe();
            if !matches!(probe, save::Probe::Save) {
                unsafe {
                    OPT_MSG = match probe {
                        save::Probe::NoCard => "NO MEMORY CARD IN SLOT 1",
                        _ => "NO SAVE ON THIS CARD",
                    };
                }
                return Out::None;
            }
            // Loading replaces the world and uses BUF/JOB: end a recording
            // first (save demo or discard) or cancel the load.
            if crate::demo_run::recording()
                && !crate::demo_run::end_recording_for_card_action(fb, font)
            {
                return Out::None;
            }
            let Some(slot) = crate::worldlist::pick_load(font, fb) else {
                return Out::None;
            };
            match load_game(player, day, fb, font, slot) {
                Ok(()) => {
                    unsafe { OPT_MSG = "LOADED" };
                    Out::Loaded
                }
                Err(error) => {
                    unsafe { OPT_MSG = error.message() };
                    Out::None
                }
            }
        }
        // Set rows, difficulty and the tutorial never come back from `step`.
        Kind::Set(_) | Kind::Tutorial | Kind::Difficulty => Out::None,
    }
}

/// SAVE AND QUIT has finished its save and the game should go back to the
/// title screen.
#[optimize(size)]
pub fn quit_ready() -> bool {
    unsafe { QUIT_READY }
}

/// The title screen is up again: the quit is over.
#[optimize(size)]
pub fn quit_done() {
    unsafe {
        QUIT_READY = false;
        QUIT_PENDING = false;
    }
}

/// A save finished. If SAVE AND QUIT started it, a good save leaves for the
/// title. Any other outcome stays in the menu: a blank card asks (X again
/// formats, saves, and leaves), a failure shows its reason (save_step) and X
/// again tries again. Java does not quit on a failed save either.
#[inline(never)]
#[optimize(size)]
pub fn quit_after(outcome: &save::Outcome) {
    unsafe {
        if QUIT_PENDING && matches!(outcome, save::Outcome::Saved) {
            QUIT_READY = true;
        }
        QUIT_PENDING = false;
    }
}

/// A button hint on the panel: pill, then its action in dark ink.
#[optimize(size)]
fn hint(
    ink: &dyn Ink,
    font: &FontAtlas,
    x: i16,
    key: &str,
    tint: (u8, u8, u8),
    action: &str,
) -> i16 {
    let nx = ink.pill(font, x, MENU_HINT_Y, key, tint) + 3;
    ink.text(font, nx, MENU_HINT_Y, action, MC_INK);
    nx + action.len() as i16 * 8 + 8
}

/// Draw the open page.
#[inline(never)]
#[optimize(size)]
pub fn draw(ink: &dyn Ink, font: &FontAtlas) {
    let page = unsafe { PAGE };
    let rows = rows(page);
    let sel = cursor();
    let title = if page == Page::Pause && crate::demo_run::recording() {
        "RECORDING DEMO"
    } else {
        tree::title_of(page, at_title())
    };
    ink.frame(font, title);
    let mut hx = hint(ink, font, MENU_TEXT_X, "X", PS_CROSS, "SELECT");
    if tree::adjusts(page, at_title()) {
        hx = hint(ink, font, hx, "< >", PS_KEY, "ADJUST");
    }
    let closes = page == Page::Pause;
    hint(
        ink,
        font,
        hx,
        "O",
        PS_CIRCLE,
        if closes { "CLOSE" } else { "BACK" },
    );
    let mut air = 0i16;
    let mut j = 0;
    while j < rows.len() {
        let r = &rows[j];
        if r.gap {
            air = 8;
        }
        let y = MENU_ROWS_Y + (j * MENU_ROW_H) as i16 + air;
        ink.button(y - 3, j == sel);
        let color = if j == sel { MC_LABEL_SEL } else { MC_LABEL };
        let label = if r.kind == Kind::RecordDemo && crate::demo_run::recording() {
            "STOP RECORDING..."
        } else {
            r.label
        };
        ink.text(font, MENU_TEXT_X, y, label, color);
        let mut buf = [0u8; 12];
        let value: Option<(usize, (u8, u8, u8))> = match r.kind {
            Kind::Set(i) => Some((setting_value(i, &mut buf), (0x70, 0xE0, 0x70))),
            Kind::SaveSettings => Some((setting_value(tree::S_SAVE, &mut buf), (0x70, 0xE0, 0x70))),
            Kind::Tutorial => {
                let (s, tint) = if unsafe { TUT_ENABLED } {
                    (&b"ON"[..], (0x70, 0xE0, 0x70))
                } else {
                    (&b"OFF"[..], MC_LABEL_OFF)
                };
                buf[..s.len()].copy_from_slice(s);
                Some((s.len(), tint))
            }
            Kind::Difficulty => {
                let (s, tint) = if crate::mode::peaceful() {
                    (&b"PEACEFUL"[..], (0x70, 0xE0, 0x70))
                } else {
                    (&b"NORMAL"[..], (0x70, 0xE0, 0x70))
                };
                buf[..s.len()].copy_from_slice(s);
                Some((s.len(), tint))
            }
            _ => None,
        };
        if let Some((k, tint)) = value {
            let txt = unsafe { core::str::from_utf8_unchecked(&buf[..k]) };
            ink.text(font, 278 - k as i16 * 8, y, txt, tint);
        }
        j += 1;
    }
    // One line under the list: the outcome of the last card operation (in the
    // edits bar's place), else the rule that a changed value is only kept by
    // SAVE SETTINGS.
    let msg = unsafe { OPT_MSG };
    if page == Page::Pause && msg.is_empty() {
        draw_edits_bar(ink, font);
    }
    let line = if !msg.is_empty() {
        msg
    } else if tree::holds_settings(page) {
        "CHANGES KEEP ON SAVE SETTINGS"
    } else {
        ""
    };
    ink.text(
        font,
        (SCREEN_W as i16 - line.len() as i16 * 8) / 2,
        168,
        line,
        MC_INK,
    );
}

#[optimize(size)]
fn append_dec(buf: &mut [u8], at: &mut usize, v: usize) {
    let mut digits = [0u8; psx_math::fmt::I32_DEC_MAX];
    let s = psx_math::fmt::i32_dec(&mut digits, v as i32).as_bytes();
    buf[*at..*at + s.len()].copy_from_slice(s);
    *at += s.len();
}

/// The pause page shows how much of the fixed world's edit budget is left,
/// both as a number and as a shrinking green bar.
#[inline(never)]
#[optimize(size)]
fn draw_edits_bar(ink: &dyn Ink, font: &FontAtlas) {
    let free = crate::edit_room();
    let total = crate::MAX_EDITS;
    let (x, w) = (MENU_TEXT_X, MENU_BTN_W - 16);
    let mut buf = [0u8; 24];
    let mut n = 0usize;
    append_dec(&mut buf, &mut n, free);
    buf[n..n + 3].copy_from_slice(b" / ");
    n += 3;
    append_dec(&mut buf, &mut n, total);
    let value = unsafe { core::str::from_utf8_unchecked(&buf[..n]) };
    ink.text(font, x, 162, "EDITS FREE", MC_INK);
    ink.text(font, x + w - n as i16 * 8, 162, value, MC_INK);
    let (bx, by, bh) = (x, 172, 6);
    let pct = if total == 0 { 0 } else { w as usize * free / total };
    let fill = pct.min(w as usize) as i16;
    let color = if free == 0 {
        (0xD0, 0x50, 0x40)
    } else if free * 4 < total {
        (0xD0, 0x80, 0x30)
    } else {
        (0x50, 0xC0, 0x40)
    };
    crate::rect(bx - 1, by - 1, w + 2, bh + 2, 0x1E, 0x1E, 0x1E);
    crate::rect(bx, by, w, bh, 0x3A, 0x3A, 0x3A);
    if fill > 0 {
        crate::rect(bx, by, fill, bh, color.0, color.1, color.2);
    }
}
