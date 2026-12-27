//! The inventory, chest and furnace screens, in VoXide's own look: icon tabs
//! over a grid, the player page with gear, defence and the 2x2 grid, a strip
//! that says what the thing under the cursor is for, and a prompt bar. Under
//! them lies the slot inventory (inventory.rs): 36 real stacks, nine of them
//! the hotbar, four armour slots and the off hand, each with its own wear.
//!
//! A tab lists the real stacks of its kind, so a full pack shows as one. The
//! stack in hand has left its slot; CIRCLE, START and a death put it back.
//!
//! Every screen speaks one pad grammar (hand.rs): X takes a stack and places
//! it (swapping with what is there), SQUARE takes half and places one,
//! TRIANGLE quick-moves the stack under the cursor, CIRCLE puts the stack in
//! hand back, or closes. The prompt bar prints what each button does for the
//! slot under the cursor, from the same table the input uses. All of it is
//! built for size: RAM is the budget that binds.

use crate::hand::{self, Act, Btn, Spot, Zone};
use crate::inventory::{self, ItemStack};
use crate::*;

const CURSOR: (u8, u8, u8) = (0xFF, 0xE0, 0x40);
const LABEL: (u8, u8, u8) = (0xE0, 0xE0, 0xE0);
const GREY: (u8, u8, u8) = (0xA8, 0xA8, 0xA8);
const SLOT: i16 = 18;
const COLS: usize = 9;
const ROWS: usize = 4;
const PER_PAGE: usize = COLS * ROWS;
/// The item tabs' fifth cursor row is the hotbar itself.
const HOT_ROW: usize = ROWS;
const GRID_X: i16 = HOTBAR_X0; // the grid sits on the hotbar's columns
const GRID_Y: i16 = 53;

/// A place a stack can be: what the cursor is on, and where the hand's stack
/// came from. `None` is an empty cell of a list; `Catalogue` a kind in the
/// SHOW ALL view that you own none of (creative takes it from there).
#[derive(Copy, Clone, PartialEq, Eq)]
enum Src {
    None,
    Stock(usize),
    Armor(usize),
    Offhand,
    Grid(usize),
    Chest(usize),
    FurnIn,
    FurnFuel,
    FurnOut,
    Result,
    Catalogue(u8),
}

const TABS: usize = crate::layoutfile::TAB_COUNT;
/// Pages in display order: the player, then the item tabs.
const PAGES: usize = TABS + 1;
const PAGE_TILES: [u8; PAGES] = [
    tex::T_I_ARMOR,
    tex::T_GRASS_SIDE,
    tex::T_I_BOW,
    tex::T_I_BREAD,
    tex::T_I_COAL,
];
/// Two filters `in_list` knows besides the tabs: what a furnace takes, and
/// armour.
const L_FURNACE: usize = TABS;
const L_ARMOR: usize = TABS + 1;

static mut TAB: usize = 0;
/// True while the player page, not an item tab, is showing.
static mut ON_PLAYER: bool = true;
static mut PAGE: usize = 0;
static mut CUR_X: usize = 0;
static mut CUR_Y: usize = 0;
static mut SHOW_ALL: bool = false;
static mut CARRY: ItemStack = ItemStack::EMPTY;
static mut CARRY_FROM: Src = Src::None;
static mut OPEN_IDX: usize = 0;
/// Page of each chest pane (L2/R2 page the pane under the cursor).
static mut BOX_PAGE: [usize; 2] = [0; 2];
/// Hold-to-repeat timers: up, down, left, right.
static mut NAV_T: [u16; 4] = [0; 4];
/// Frames a repeating button (SQUARE placing ones, CROSS on the result) has been held.
static mut HOLD_T: u16 = 0;
/// A one-line note in the info strip after an action, for NOTE_T frames.
static mut NOTE: &str = "";
static mut NOTE_T: u8 = 0;
/// Set on open: the TRIANGLE that opened the menu must not also Quick Move.
static mut FRESH: bool = false;
/// The player page's cursor: zone and index within it.
static mut PZ: usize = 0;
static mut PI: usize = 0;

// -- drawing primitives shared with craft/controls ---------------------------------

#[inline(never)]
#[optimize(size)]
pub fn panel(x: i16, y: i16, w: i16, h: i16) {
    rect(x, y, w, h, 0, 0, 0);
    rect(x + 1, y + 1, w - 2, h - 2, 0xC6, 0xC6, 0xC6);
    rect(x + 1, y + 1, w - 3, 1, 0xFF, 0xFF, 0xFF);
    rect(x + 1, y + 1, 1, h - 3, 0xFF, 0xFF, 0xFF);
    rect(x + 2, y + h - 2, w - 3, 1, 0x55, 0x55, 0x55);
    rect(x + w - 2, y + 2, 1, h - 3, 0x55, 0x55, 0x55);
}

#[inline(never)]
#[optimize(size)]
pub fn slot(x: i16, y: i16) {
    rect(x, y, 17, 17, 30, 30, 36);
    rect(x + 1, y + 1, 16, 16, 96, 96, 106);
    rect(x + 1, y + 1, 15, 15, 54, 54, 62);
}

#[inline(never)]
#[optimize(size)]
pub fn frame(x: i16, y: i16, c: (u8, u8, u8)) {
    rect(x - 2, y - 2, 22, 2, c.0, c.1, c.2);
    rect(x - 2, y + 18, 22, 2, c.0, c.1, c.2);
    rect(x - 2, y, 2, 18, c.0, c.1, c.2);
    rect(x + 18, y, 2, 18, c.0, c.1, c.2);
}

#[inline(never)]
#[optimize(size)]
pub fn tabs(font: &FontAtlas, y: i16, tiles: &[u8], sel: usize) {
    let n = tiles.len() as i16;
    let total = n * 24 - 2;
    let x0 = (SCREEN_W as i16 - total) / 2;
    ui_badge(font, x0 - 26, y + 7, "L1", PS_KEY);
    let mut i = 0;
    while i < tiles.len() {
        let x = x0 + i as i16 * 24;
        if i == sel {
            rect(x, y - 2, 22, 22, 0, 0, 0);
            rect(x + 1, y - 1, 20, 20, 0xE6, 0xE6, 0xE6);
            draw_tile(x + 3, y + 1, tiles[i], (128, 128, 128));
        } else {
            rect(x, y, 22, 20, 0, 0, 0);
            rect(x + 1, y + 1, 20, 18, 0x8B, 0x8B, 0x8B);
            draw_tile(x + 3, y + 2, tiles[i], (70, 70, 70));
        }
        i += 1;
    }
    ui_badge(font, x0 + total + 5, y + 7, "R1", PS_KEY);
}

#[inline(never)]
pub fn number(v: u16, buf: &mut [u8; 5]) -> &str {
    psx_math::fmt::u32_dec(&mut buf[..], u32::from(v))
}

/// A stack in the slot at (x, y): icon, count, and a wear bar when used.
#[inline(never)]
#[optimize(size)]
fn draw_stack(x: i16, y: i16, st: ItemStack) {
    if st.is_empty() {
        return;
    }
    draw_icon(x + 1, y + 1, st.item, 128);
    if crate::mode::creative() {
        return;
    }
    if st.count > 1 {
        draw_count(x, y, st.count as u16);
    }
    let (left, max) = (st.durability as i32, inventory::item_max_durability(st.item) as i32);
    if left > 0 && left < max {
        let w = (14 * left / max).max(1) as i16;
        let g = (255 * left / max) as u8;
        rect(x + 1, y + 13, 14, 2, 0, 0, 0);
        rect(x + 1, y + 13, w, 1, 255 - g, g, 0);
    }
}

#[optimize(size)]
fn note(s: &'static str) {
    unsafe {
        NOTE = s;
        NOTE_T = 75;
    }
}

// -- stacks and the hand -----------------------------------------------------------

#[inline(never)]
#[optimize(size)]
fn get_src(src: Src) -> ItemStack {
    unsafe {
        match src {
            Src::Stock(i) if i < inventory::INV_SLOTS => STOCK.slots[i],
            Src::Armor(i) if i < inventory::ARMOR_SLOTS => STOCK.armor[i],
            Src::Offhand => STOCK.offhand,
            Src::Grid(i) if i < 4 => {
                let k = grid::kind(i);
                let n = grid::count(i);
                if k == AIR || n == 0 {
                    ItemStack::EMPTY
                } else {
                    ItemStack::new(k, n.min(64) as u8)
                }
            }
            Src::Chest(s) if s < inventory::CHEST_SLOTS => CHEST_INV[OPEN_IDX][s],
            Src::FurnIn => {
                let k = FURN_IN[OPEN_IDX];
                let n = FURN_IN_N[OPEN_IDX];
                if k == AIR || n == 0 {
                    ItemStack::EMPTY
                } else {
                    ItemStack::new(k, n.min(64) as u8)
                }
            }
            Src::FurnOut => {
                let k = FURN_OUT[OPEN_IDX];
                let n = FURN_OUT_N[OPEN_IDX];
                if k == AIR || n == 0 {
                    ItemStack::EMPTY
                } else {
                    ItemStack::new(k, n.min(64) as u8)
                }
            }
            Src::Catalogue(item) if crate::mode::creative() => {
                ItemStack::new(item, inventory::item_max_stack(item))
            }
            _ => ItemStack::EMPTY,
        }
    }
}

#[inline(never)]
#[optimize(size)]
fn set_src(src: Src, st: ItemStack) {
    unsafe {
        match src {
            Src::Stock(i) if i < inventory::INV_SLOTS => STOCK.slots[i] = st,
            Src::Armor(i) if i < inventory::ARMOR_SLOTS => STOCK.armor[i] = st,
            Src::Offhand => STOCK.offhand = st,
            Src::Grid(i) if i < 4 => {
                if st.is_empty() {
                    let _ = grid::take_cell(i);
                } else {
                    let _ = grid::take_cell(i);
                    let _ = grid::place_cell(i, st.item, st.count as u16);
                }
            }
            Src::Chest(s) if s < inventory::CHEST_SLOTS => CHEST_INV[OPEN_IDX][s] = st,
            Src::FurnIn => {
                if st.is_empty() {
                    FURN_IN[OPEN_IDX] = AIR;
                    FURN_IN_N[OPEN_IDX] = 0;
                    FURN_PROG[OPEN_IDX] = 0;
                } else {
                    FURN_IN[OPEN_IDX] = st.item;
                    FURN_IN_N[OPEN_IDX] = st.count as u16;
                }
            }
            Src::FurnOut => {
                if st.is_empty() {
                    FURN_OUT[OPEN_IDX] = AIR;
                    FURN_OUT_N[OPEN_IDX] = 0;
                } else {
                    FURN_OUT[OPEN_IDX] = st.item;
                    FURN_OUT_N[OPEN_IDX] = st.count as u16;
                }
            }
            _ => {}
        }
    }
}

#[inline(never)]
#[optimize(size)]
fn clear_carry() {
    unsafe {
        CARRY = ItemStack::EMPTY;
        CARRY_FROM = Src::None;
    }
}

/// Forget the hand: a new world starts with nothing in it.
#[optimize(size)]
pub fn reset() {
    clear_carry();
}

/// The screen closed by another way than CIRCLE (START, a death): put the
/// carried stack back, or on the ground when the pack is full. Called on every
/// gameplay frame, so a stack that fits nowhere stays in the hand and is
/// tried again.
#[inline(never)]
#[optimize(size)]
pub fn settle_hand(player: &Player) {
    if unsafe { CARRY.is_empty() } {
        return;
    }
    if !return_carry() {
        let _ = drop_carry(player);
    }
    crate::mark_world_dirty();
}

/// Whether slot `src` may hold `item`: an armour slot only its own piece, the
/// furnace input only what smelts, the crafting grid only things without wear
/// (its cells keep no durability).
#[inline(never)]
#[optimize(size)]
fn slot_takes(src: Src, item: u8) -> bool {
    match src {
        Src::Armor(i) => inventory::armor_slot_takes(i, item),
        Src::FurnIn => crate::smelt_result(item) != AIR,
        Src::FurnOut | Src::Result => false,
        Src::Grid(_) => inventory::item_max_durability(item) == 0,
        _ => true,
    }
}

/// Take `n` items out of `src`. The furnace slots count past one stack, so
/// they are lowered in place and not written back from a 64 stack.
#[inline(never)]
#[optimize(size)]
fn take_from(src: Src, n: u8) {
    unsafe {
        match src {
            Src::FurnIn if FURN_IN_N[OPEN_IDX] > n as u16 => FURN_IN_N[OPEN_IDX] -= n as u16,
            Src::FurnOut if FURN_OUT_N[OPEN_IDX] > n as u16 => FURN_OUT_N[OPEN_IDX] -= n as u16,
            _ => {
                let mut st = get_src(src);
                let _ = st.split(n);
                set_src(src, st);
            }
        }
    }
}

/// More in the slot than a hand can hold.
#[optimize(size)]
fn over_full(src: Src, slot: &ItemStack) -> bool {
    slot.count > inventory::MAX_STACK
        || (src == Src::FurnIn && unsafe { FURN_IN_N[OPEN_IDX] } > inventory::MAX_STACK as u16)
}

/// Drop the carried stack into the world in front of the player. If the drop
/// pool is full, put it back so it is not lost.
#[inline(never)]
#[optimize(size)]
fn drop_carry(player: &Player) -> bool {
    let st = unsafe { CARRY };
    if st.is_empty() {
        return false;
    }
    let seed = st.item as u32
        ^ ((st.count as u32) << 8)
        ^ ((st.durability as u32) << 16);
    if crate::spawn_player_drop(player, st, seed) {
        clear_carry();
        crate::mark_world_dirty();
        true
    } else {
        let _ = return_carry();
        false
    }
}

/// Put the carried stack back where it came from (or into the pack). Returns
/// false only if there is nowhere to put any of it.
#[inline(never)]
#[optimize(size)]
fn return_carry() -> bool {
    let st = unsafe { CARRY };
    if st.is_empty() {
        return true;
    }
    let from = unsafe { CARRY_FROM };
    if let Src::Catalogue(_) = from {
        clear_carry();
        return true;
    }
    // Try the exact source slot first when it is empty or matching.
    let cur = get_src(from);
    // (Not the furnace output: taking it out again would pay its experience twice.)
    if cur.is_empty() && !matches!(from, Src::Result | Src::FurnFuel | Src::FurnOut | Src::None) {
        set_src(from, st);
        clear_carry();
        return true;
    }
    if cur.matches(&st) {
        cross_slot(from); // onto the rest of the stack it was taken from
    }
    let left = unsafe { STOCK.add_stack(CARRY) };
    if left.is_empty() {
        clear_carry();
        true
    } else {
        unsafe { CARRY = left };
        false
    }
}

#[inline(never)]
#[optimize(size)]
fn cross_slot(src: Src) {
    let mut slot = get_src(src);
    let carry = unsafe { CARRY };
    if carry.is_empty() {
        if !slot.is_empty() {
            // The hand gets one normal 64 stack; the rest of a double chest
            // stack stays in its slot.
            slot.count = slot.count.min(inventory::MAX_STACK);
            take_from(src, slot.count);
            unsafe {
                CARRY = slot;
                CARRY_FROM = src;
            }
            sfx::blip();
        }
        return;
    }
    if !slot_takes(src, carry.item) {
        sfx::blip();
        return;
    }
    if slot.is_empty() {
        set_src(src, carry);
        clear_carry();
    } else if slot.matches(&carry) && inventory::item_max_stack(slot.item) > 1 {
        let cap = if matches!(src, Src::Chest(_)) {
            inventory::CHEST_STACK
        } else {
            inventory::MAX_STACK
        };
        let room = (cap as u16).saturating_sub(slot.count as u16);
        let add = (carry.count as u16).min(room) as u8;
        if add > 0 {
            slot.count += add;
            set_src(src, slot);
            if add == carry.count {
                clear_carry();
            } else {
                unsafe { CARRY.count -= add };
            }
        }
    } else if over_full(src, &slot) {
        // A big chest stack cannot be carried whole; merge or empty its
        // neighbours first (a same-kind hand merged above).
        sfx::blip();
        return;
    } else {
        set_src(src, carry);
        unsafe {
            CARRY = slot;
            CARRY_FROM = src;
        }
    }
    sfx::blip();
}

/// Put one of the stack in hand into `src`.
#[inline(never)]
#[optimize(size)]
fn place_one(src: Src) {
    let one = ItemStack { count: 1, ..unsafe { CARRY } };
    let mut slot = get_src(src);
    if !slot_takes(src, one.item) || over_full(src, &slot) {
        return;
    }
    if slot.is_empty() {
        slot = one;
    } else if slot.matches(&one) && slot.add_count(1) == 0 {
    } else {
        return;
    }
    set_src(src, slot);
    spend(1);
}

/// `n` items have left the hand.
#[optimize(size)]
fn spend(n: u8) {
    unsafe {
        let _ = CARRY.split(n);
        if CARRY.is_empty() {
            clear_carry();
        }
    }
    crate::mark_world_dirty();
    sfx::blip();
}

/// Lift half of `src` into the empty hand.
#[inline(never)]
#[optimize(size)]
fn take_half(src: Src) {
    let mut slot = get_src(src);
    let out = slot.split_half();
    take_from(src, out.count);
    if src == Src::FurnOut {
        crate::furnace_took(unsafe { OPEN_IDX }, out.item, out.count as u16);
    }
    unsafe {
        CARRY = out;
        CARRY_FROM = src;
    }
    crate::mark_world_dirty();
    sfx::blip();
}

/// Lift all of `src` (at most one stack) into the empty hand.
#[optimize(size)]
fn take_all(src: Src) {
    cross_slot(src);
    if src == Src::FurnOut {
        let st = unsafe { CARRY };
        crate::furnace_took(unsafe { OPEN_IDX }, st.item, st.count as u16);
    }
    crate::mark_world_dirty();
}

/// Send the whole of `src` to the pack, the hotbar, main storage or the
/// chest. What does not fit stays. True when any of it moved.
#[inline(never)]
#[optimize(size)]
fn send(src: Src, to: Side) -> bool {
    let st = get_src(src);
    let left = unsafe {
        match to {
            Side::Pack => STOCK.add_stack(st),
            Side::Hotbar => inventory::add_stack_to_slots(&mut STOCK.slots[..HOTBAR_VIS], st),
            Side::Storage => inventory::add_stack_to_slots(&mut STOCK.slots[HOTBAR_VIS..], st),
            Side::Chest => inventory::add_stack_to_chest_slots(&mut CHEST_INV[OPEN_IDX], st),
        }
    };
    let moved = st.count - left.count;
    if moved > 0 {
        take_from(src, moved);
        if src == Src::FurnOut {
            crate::furnace_took(unsafe { OPEN_IDX }, st.item, moved as u16);
        }
        crate::mark_world_dirty();
    }
    sfx::blip();
    moved > 0
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum Side {
    Pack,
    Hotbar,
    Storage,
    Chest,
}

/// Put up to `n` of the stack in hand on `to`.
#[inline(never)]
#[optimize(size)]
fn hand_to(to: Side, n: u8) {
    let st = unsafe { CARRY };
    let part = ItemStack { count: n.min(st.count), ..st };
    let left = unsafe {
        match to {
            Side::Chest => inventory::add_stack_to_chest_slots(&mut CHEST_INV[OPEN_IDX], part),
            Side::Storage => inventory::add_stack_to_slots(&mut STOCK.slots[HOTBAR_VIS..], part),
            _ => STOCK.add_stack(part),
        }
    };
    if left.count == part.count {
        note("NO ROOM THERE");
    }
    spend(part.count - left.count);
}

/// CIRCLE in a chest (menu 2) or furnace (3) with a stack in hand: put it
/// back where it was. False when the hand was empty, or on any other menu, so
/// CIRCLE closes the screen instead.
#[inline(never)]
#[optimize(size)]
pub fn put_back(menu: u8, player: &Player) -> bool {
    if !(menu == 2 || menu == 3 || menu == MENU_INV) || unsafe { CARRY.is_empty() } {
        return false;
    }
    settle_hand(player);
    sfx::blip();
    true
}

// -- lists ---------------------------------------------------------------------------

#[optimize(size)]
fn listed(item: u8) -> bool {
    (0..TABS).any(|t| crate::layout::tab_table(t).contains(&item))
}

/// Whether list `l` shows `item`. Tools live with the items; the materials
/// tab also collects anything no tab lists, so nothing owned is invisible.
#[inline(never)]
#[optimize(size)]
fn in_list(l: usize, item: u8) -> bool {
    match l {
        L_FURNACE => fuel_smelts(item) > 0 || smelt_result(item) != AIR,
        L_ARMOR => inventory::is_armor_item(item),
        _ if inventory::is_tool_item(item) => l == 1,
        _ => crate::layout::tab_table(l).contains(&item) || (l == TABS - 1 && !listed(item)),
    }
}

/// The slots of your pack (or of the open chest) whose stacks list `l` shows.
/// The slot the hand was filled from keeps its place, so nothing moves under
/// the cursor while you carry.
#[inline(never)]
#[optimize(size)]
fn stacks(l: usize, chest: bool, out: &mut [u8; BLOCK_KINDS]) -> usize {
    let slots: &[ItemStack] = unsafe {
        if chest {
            &CHEST_INV[OPEN_IDX]
        } else {
            &STOCK.slots
        }
    };
    let mut n = 0;
    let mut i = 0;
    while i < slots.len() {
        let here = if chest { Src::Chest(i) } else { Src::Stock(i) };
        let st = if slots[i].is_empty() && unsafe { CARRY_FROM } == here {
            unsafe { CARRY }
        } else {
            slots[i]
        };
        if !st.is_empty() && in_list(l, st.item) {
            out[n] = i as u8;
            n += 1;
        }
        i += 1;
    }
    n
}

/// How many slots hold something.
#[optimize(size)]
fn used(slots: &[ItemStack]) -> u16 {
    slots.iter().filter(|s| !s.is_empty()).count() as u16
}

/// The item tab's list: your stacks (slots), or every kind with SHOW ALL.
#[optimize(size)]
fn tab_list(out: &mut [u8; BLOCK_KINDS]) -> usize {
    let (tab, all) = unsafe { (TAB, SHOW_ALL) };
    if !all {
        return stacks(tab, false, out);
    }
    let t = crate::layout::tab_table(tab);
    out[..t.len()].copy_from_slice(t);
    t.len()
}

/// What cell `i` of the item tab is.
#[inline(never)]
#[optimize(size)]
fn tab_src(list: &[u8; BLOCK_KINDS], n: usize, i: usize) -> Src {
    if i >= n {
        return Src::None;
    }
    let v = list[i];
    if !unsafe { SHOW_ALL } {
        return Src::Stock(v as usize);
    }
    if !crate::mode::creative() {
        if let Some(s) = unsafe { STOCK.slots.iter().position(|s| s.item == v && !s.is_empty()) } {
            return Src::Stock(s);
        }
    }
    Src::Catalogue(v)
}

fn pages_of(n: usize, per: usize) -> usize {
    (n.max(1) + per - 1) / per
}

#[inline(never)]
#[optimize(size)]
pub fn hotbar_slot_of(item: u8) -> Option<usize> {
    unsafe {
        STOCK.slots[..HOTBAR_VIS]
            .iter()
            .position(|s| s.item == item && !s.is_empty())
    }
}

/// True for the crafting materials the inventory lists under MATERIALS.
#[inline(never)]
#[optimize(size)]
pub fn is_material(item: u8) -> bool {
    crate::layout::tab_table(TABS - 1).contains(&item)
}

/// The slot of the best tool of `class` you carry.
#[inline(never)]
#[optimize(size)]
fn best_tool(class: u8) -> Option<usize> {
    let mut best = None;
    let mut top = 0;
    let mut i = 0;
    while i < inventory::INV_SLOTS {
        let st = unsafe { STOCK.slots[i] };
        if let Some((c, t)) = inventory::tool_item_info(st.item) {
            if c == class && t > top && !st.is_empty() {
                (best, top) = (Some(i), t);
            }
        }
        i += 1;
    }
    best
}

// -- input shared by the screens ------------------------------------------------------

/// How many items a held button moves this frame: one on the press, then after
/// a short delay a repeat that speeds up the longer it is held, ending at a
/// handful per frame so a stack of hundreds still empties in a few seconds.
#[optimize(size)]
fn hold_step(held: bool) -> u16 {
    let t = unsafe { &mut HOLD_T };
    if !held {
        *t = 0;
        return 0;
    }
    *t = t.saturating_add(1);
    match *t {
        1 => 1,
        2..=14 => 0,
        15..=44 => (*t % 3 == 0) as u16,
        45..=89 => 1,
        _ => 4,
    }
}

/// The prompt table's view of `src`. `other`: the stack in hand may be put
/// down here (it came from the other side, or this is a slot of your own).
#[inline(never)]
#[optimize(size)]
fn spot(zone: Zone, src: Src, other: bool) -> Spot {
    let st = get_src(src);
    let c = unsafe { CARRY };
    Spot {
        zone,
        full: !st.is_empty(),
        count: st.count as u16,
        holding: !c.is_empty(),
        same: st.matches(&c),
        from_other: !c.is_empty() && other,
    }
}

/// A held SQUARE places one at a time, speeding up like the old repeat.
/// Only a press made while a stack was in hand starts it.
static mut ONE_ARMED: bool = false;
#[optimize(size)]
fn place_ones(pad: ButtonState, previous: ButtonState, can: bool) -> u16 {
    let held = pad.is_held(button::SQUARE);
    unsafe {
        if can && pad.pressed_since(previous, button::SQUARE) {
            ONE_ARMED = true;
        }
        if !held || !can {
            ONE_ARMED = false;
        }
        hold_step(ONE_ARMED && held)
    }
}

/// Snap the cursor over `cols` columns and `rows` rows, wrapping.
#[inline(never)]
#[optimize(size)]
fn nav(pad: ButtonState, cols: usize, rows: usize) {
    let mut d = 0;
    while d < 4 {
        if let Some(d) = nav_dir(pad, d) {
            unsafe {
                match d {
                    0 => CUR_Y = (CUR_Y + rows - 1) % rows,
                    1 => CUR_Y = (CUR_Y + 1) % rows,
                    2 => CUR_X = (CUR_X + cols - 1) % cols,
                    _ => CUR_X = (CUR_X + 1) % cols,
                }
            }
        }
        d += 1;
    }
}

/// Direction `d` (up, down, left, right) if the D-pad steps that way now.
#[optimize(size)]
fn nav_dir(pad: ButtonState, d: usize) -> Option<usize> {
    let dirs = [button::UP, button::DOWN, button::LEFT, button::RIGHT];
    if !nav_repeat(pad.is_held(dirs[d]), unsafe { &mut NAV_T[d] }) {
        return None;
    }
    unsafe { NOTE_T = 0 };
    sfx::blip();
    Some(d)
}

/// L2/R2 turn `page` over `np` pages.
#[optimize(size)]
fn turn(pad: ButtonState, previous: ButtonState, page: &mut usize, np: usize) {
    let r2 = pad.pressed_since(previous, button::R2);
    if np > 1 && (r2 || pad.pressed_since(previous, button::L2)) {
        *page = (*page + if r2 { 1 } else { np - 1 }) % np;
        sfx::blip();
    }
    *page = (*page).min(np - 1);
}

#[optimize(size)]
fn tick_note() {
    unsafe { NOTE_T = NOTE_T.saturating_sub(1) };
}

// -- opening -------------------------------------------------------------------------

/// Everything the screens share, back to its start. The hand is left alone: a
/// stack that found no room is still in it.
#[inline(never)]
#[optimize(size)]
fn open() {
    unsafe {
        CARRY_FROM = Src::None;
        NOTE_T = 0;
        ON_PLAYER = true;
        PZ = Z_ARMOR;
        PI = 0;
        TAB = 0;
        PAGE = 0;
        CUR_X = 0;
        CUR_Y = 0;
        BOX_PAGE = [0; 2];
        NAV_T = [0; 4];
        HOLD_T = 0;
        ONE_ARMED = false;
        OUT_ARMED = false;
        FRESH = true;
        SHOW_ALL = crate::mode::creative();
    }
}

/// Open on the player page; the tabs start on the item in hand.
#[inline(never)]
#[optimize(size)]
pub fn inventory_open(selected: u8) {
    if crate::legacy::active() {
        crate::legacy::inventory_open(selected);
        return;
    }
    open();
    if selected != AIR {
        unsafe { TAB = (0..TABS).find(|&t| in_list(t, selected)).unwrap_or(0) };
    }
}

/// Open on the player page with the cursor on the crafting output, as the
/// recipe book does after it lays a shape in the grid.
#[inline(never)]
#[optimize(size)]
pub fn inventory_open_grid() {
    open();
    unsafe { PZ = Z_OUT };
}

#[inline(never)]
#[optimize(size)]
pub fn container_open(idx: usize) {
    open();
    unsafe { OPEN_IDX = idx };
}

// -- the inventory's input -------------------------------------------------------------

/// One frame of inventory input. Returns true when the menu should close.
#[inline(never)]
#[optimize(size)]
pub fn inventory_input(pad: ButtonState, previous: ButtonState, player: &mut Player) -> bool {
    if crate::legacy::active() {
        return crate::legacy::inventory_input(pad, previous, player);
    }
    let pressed = |b: u16| pad.pressed_since(previous, b);
    tick_note();
    if unsafe { core::mem::replace(&mut *(&raw mut FRESH), false) } {
        return false;
    }
    if pressed(button::CIRCLE) {
        return !put_back(MENU_INV, player);
    }
    if pressed(button::L1) || pressed(button::R1) {
        unsafe {
            let d = if ON_PLAYER { 0 } else { TAB + 1 };
            let nd = (d + if pressed(button::R1) { 1 } else { PAGES - 1 }) % PAGES;
            ON_PLAYER = nd == 0;
            if nd > 0 {
                TAB = nd - 1;
            }
            PAGE = 0;
            CUR_X = 0;
            CUR_Y = if CUR_Y == HOT_ROW { HOT_ROW } else { 0 };
            NOTE_T = 0;
        }
        sfx::blip();
    }
    if unsafe { ON_PLAYER } {
        player_input(pad, previous, player);
    } else {
        tab_input(pad, previous);
    }
    player.selected = held_item();
    false
}

/// What the item tab's cursor is on.
#[inline(never)]
#[optimize(size)]
fn tab_cursor(list: &[u8; BLOCK_KINDS], n: usize) -> (Src, Spot) {
    let (x, y, page) = unsafe { (CUR_X, CUR_Y, PAGE) };
    let (zone, src) = if y == HOT_ROW {
        (Zone::Hotbar, Src::Stock(x))
    } else {
        (Zone::Grid, tab_src(list, n, page * PER_PAGE + y * COLS + x))
    };
    (src, spot(zone, src, !matches!(src, Src::Catalogue(_))))
}

#[inline(never)]
#[optimize(size)]
fn tab_input(pad: ButtonState, previous: ButtonState) {
    let pressed = |b: u16| pad.pressed_since(previous, b);
    if pressed(button::SELECT) {
        unsafe {
            SHOW_ALL = !SHOW_ALL;
            PAGE = 0;
        }
        sfx::blip();
    }
    let mut list = [0u8; BLOCK_KINDS];
    let n = tab_list(&mut list);
    turn(pad, previous, unsafe { &mut *(&raw mut PAGE) }, pages_of(n, PER_PAGE));
    nav(pad, COLS, HOT_ROW + 1);
    let (src, s) = tab_cursor(&list, n);
    let ones = place_ones(pad, previous, hand::decide(s, Btn::Square) == Act::One);
    if pressed(button::CROSS) {
        unsafe { NOTE_T = 0 };
        match hand::decide(s, Btn::Cross) {
            Act::Take => take_all(src),
            Act::Place if src == Src::None => hand_to(Side::Storage, 64),
            Act::Place | Act::Swap => cross_slot(src),
            _ => {
                if matches!(src, Src::Catalogue(_)) && !s.holding {
                    note("YOU HAVE NONE YET");
                }
                sfx::blip();
            }
        }
        crate::mark_world_dirty();
    }
    if pressed(button::SQUARE) && hand::decide(s, Btn::Square) == Act::Half {
        take_half(src);
    }
    if ones > 0 {
        if src == Src::None {
            hand_to(Side::Storage, ones as u8);
        } else {
            place_one(src);
        }
    }
    if pressed(button::TRIANGLE) {
        unsafe { NOTE_T = 0 };
        match (hand::decide(s, Btn::Triangle), src) {
            (Act::ToHotbar, Src::Stock(i)) if i < HOTBAR_VIS => note("ALREADY ON THE HOTBAR"),
            (Act::ToHotbar, _) => note(if send(src, Side::Hotbar) {
                "MOVED TO THE HOTBAR"
            } else {
                "HOTBAR FULL. PLACE ONE BY HAND"
            }),
            (Act::ToPack, _) => note(if send(src, Side::Storage) {
                "BACK IN THE PACK"
            } else {
                "THE PACK IS FULL"
            }),
            _ => sfx::blip(),
        }
    }
}

// -- the player page's input -----------------------------------------------------------
//
// The first page: the four armour slots down the left, the player between them
// and the stats, the off hand, the weapon in your hand, the armour you carry
// and the 2x2 crafting grid. The hotbar is the bottom row, as on the item tabs.

const Z_ARMOR: usize = 0;
const Z_OFF: usize = 1;
const Z_WEAP: usize = 2;
const Z_STOCK: usize = 3;
const Z_HOT: usize = 4;
const Z_GRID: usize = 5;
const Z_OUT: usize = 6;
const AX: i16 = 16;
const AY: i16 = 42;
const OFF_SX: i16 = 96;
const OFF_SY: i16 = 96;
const WX: i16 = 124;
const WY: i16 = 92;
const SX0: i16 = 16;
const SY0: i16 = 126;
const STOCK_N: usize = 8;
/// The 2x2 grid's top-left cell and its output slot.
const GX: i16 = 220;
const GY: i16 = 54;
const OUT_X: i16 = 274;
const OUT_Y: i16 = 63;
const SLOT_NAME: [&str; 4] = ["HELMET", "CHESTPLATE", "LEGGINGS", "BOOTS"];

/// Where the cursor goes for a D-pad direction (0 up, 1 down, 2 left, 3
/// right), as (zone, index).
#[optimize(size)]
fn pmove(z: usize, i: usize, d: usize, ns: usize) -> (usize, usize) {
    let last = ns.max(1) - 1;
    match (z, d) {
        (Z_ARMOR, 0) => {
            if i > 0 {
                (Z_ARMOR, i - 1)
            } else {
                (Z_HOT, 0)
            }
        }
        (Z_ARMOR, 1) => {
            if i < 3 {
                (Z_ARMOR, i + 1)
            } else {
                (Z_STOCK, 0)
            }
        }
        (Z_ARMOR, 3) => {
            if i == 3 {
                (Z_OFF, 0)
            } else {
                (Z_WEAP, 0)
            }
        }
        (Z_OFF, 0) => (Z_ARMOR, 1),
        (Z_OFF, 1) => (Z_STOCK, 0),
        (Z_OFF, 2) => (Z_ARMOR, 3),
        (Z_OFF, 3) => (Z_WEAP, 0),
        (Z_WEAP, 0) => {
            if i >= 3 {
                (Z_GRID, 2)
            } else {
                (Z_ARMOR, 0)
            }
        }
        (Z_WEAP, 1) => (Z_STOCK, i.min(last)),
        (Z_WEAP, 2) => {
            if i > 0 {
                (Z_WEAP, i - 1)
            } else {
                (Z_OFF, 0)
            }
        }
        (Z_WEAP, 3) => {
            if i < 4 {
                (Z_WEAP, i + 1)
            } else {
                (Z_GRID, 2)
            }
        }
        (Z_GRID, 0) => {
            if i >= 2 {
                (Z_GRID, i - 2)
            } else {
                (Z_HOT, 4)
            }
        }
        (Z_GRID, 1) => {
            if i < 2 {
                (Z_HOT, 5)
            } else {
                (Z_STOCK, 5 + i - 2)
            }
        }
        (Z_GRID, 2) => {
            if i % 2 == 1 {
                (Z_GRID, i - 1)
            } else {
                (Z_WEAP, 4)
            }
        }
        (Z_GRID, 3) => {
            if i % 2 == 0 {
                (Z_GRID, i + 1)
            } else {
                (Z_OUT, 0)
            }
        }
        (Z_OUT, 0) => (Z_HOT, 7),
        (Z_OUT, 1) => (Z_STOCK, 7),
        (Z_OUT, 2) => (Z_GRID, 1),
        (Z_STOCK, 0) => {
            if i < 2 {
                (Z_ARMOR, 3)
            } else if i >= 5 {
                (Z_GRID, 2 + (i >= 7) as usize)
            } else {
                (Z_WEAP, (i - 2).min(4))
            }
        }
        (Z_STOCK, 1) => (Z_HOT, i),
        (Z_STOCK, 2) => (Z_STOCK, (i + STOCK_N - 1) % STOCK_N),
        (Z_STOCK, 3) => (Z_STOCK, (i + 1) % STOCK_N),
        (Z_HOT, 0) => (Z_STOCK, i.min(STOCK_N - 1)),
        (Z_HOT, 1) => (Z_ARMOR, 0),
        (Z_HOT, 2) => (Z_HOT, (i + HOTBAR_VIS - 1) % HOTBAR_VIS),
        (Z_HOT, 3) => (Z_HOT, (i + 1) % HOTBAR_VIS),
        _ => (z, i),
    }
}

/// What the player page's cursor is on, for the prompt table.
#[inline(never)]
#[optimize(size)]
fn player_cursor() -> (Src, Spot) {
    let (z, i) = unsafe { (PZ, PI) };
    let (zone, src) = match z {
        Z_ARMOR => (Zone::Armor, Src::Armor(i)),
        Z_OFF => (Zone::Off, Src::Offhand),
        Z_WEAP => (Zone::Weapon, Src::None),
        Z_STOCK => {
            let mut st = [0u8; BLOCK_KINDS];
            let n = stacks(L_ARMOR, false, &mut st);
            (Zone::Pack, if i < n { Src::Stock(st[i] as usize) } else { Src::None })
        }
        Z_GRID => (Zone::Cell, Src::Grid(i)),
        Z_OUT => (Zone::Result, Src::Result),
        _ => (Zone::Hotbar, Src::Stock(i)),
    };
    let mut s = spot(zone, src, true);
    s.full |= match z {
        Z_WEAP => i == 0 || best_tool(equip::WEAPONS[i]).is_some(),
        Z_OUT => grid::output().is_some(),
        _ => false,
    };
    (src, s)
}

/// Bring weapon `i` into the hand: its hotbar slot is selected, or it changes
/// places with what the selected slot holds.
#[optimize(size)]
fn wield(i: usize) {
    let slot = if i == 0 {
        unsafe { STOCK.slots[..HOTBAR_VIS].iter().position(|s| s.is_empty()) }
    } else {
        best_tool(equip::WEAPONS[i])
    };
    match slot {
        Some(j) => unsafe {
            if j < HOTBAR_VIS {
                STOCK.set_selected(j);
            } else {
                STOCK.slots.swap(STOCK.selected as usize, j);
            }
            crate::mark_world_dirty();
            note("IN YOUR HAND");
            sfx::confirm();
        },
        None => note("NO FREE HOTBAR SLOT"),
    }
}

/// One frame of the player page.
#[inline(never)]
#[optimize(size)]
fn player_input(pad: ButtonState, previous: ButtonState, p: &mut Player) {
    let pressed = |b: u16| pad.pressed_since(previous, b);
    let mut d = 0;
    while d < 4 {
        if nav_dir(pad, d).is_some() {
            unsafe { (PZ, PI) = pmove(PZ, PI, d, STOCK_N) };
        }
        d += 1;
    }
    let (z, i) = unsafe { (PZ, PI) };
    let (src, s) = player_cursor();
    let ones = place_ones(pad, previous, hand::decide(s, Btn::Square) == Act::One);
    if pressed(button::CROSS) {
        unsafe { NOTE_T = 0 };
        match hand::decide(s, Btn::Cross) {
            Act::Take => take_all(src),
            Act::Place | Act::Swap | Act::Wear => {
                if slot_takes(src, unsafe { CARRY.item }) {
                    cross_slot(src);
                    if z == Z_ARMOR {
                        note("WORN");
                        sfx::confirm();
                    }
                } else {
                    note(if z != Z_ARMOR {
                        "THAT CAN'T GO IN THE GRID"
                    } else if inventory::is_armor_item(unsafe { CARRY.item }) {
                        "THAT PIECE GOES IN ANOTHER SLOT"
                    } else {
                        "THAT IS NOT ARMOR"
                    });
                }
                crate::mark_world_dirty();
            }
            Act::Equip => wield(i),
            Act::Craft => {
                if grid::craft_once() {
                    sfx::confirm();
                }
            }
            _ => match z {
                Z_WEAP => note("YOU HAVE NONE OF THOSE"),
                Z_OUT => note("PUT THE INGREDIENTS IN THE GRID"),
                _ => {}
            },
        }
        sfx::blip();
    }
    if pressed(button::SQUARE) && hand::decide(s, Btn::Square) == Act::Half {
        take_half(src);
    }
    if ones > 0 {
        place_one(src);
    }
    if pressed(button::TRIANGLE) {
        unsafe { NOTE_T = 0 };
        match hand::decide(s, Btn::Triangle) {
            Act::ToPack => {
                let to = if z == Z_HOT { Side::Storage } else { Side::Pack };
                note(if !send(src, to) {
                    "THE PACK IS FULL"
                } else if z == Z_ARMOR {
                    "TAKEN OFF"
                } else {
                    "BACK IN THE PACK"
                });
            }
            Act::Wear => {
                if let (Src::Stock(j), Some((_, k))) = (src, armor_piece(get_src(src).item)) {
                    unsafe {
                        core::mem::swap(&mut STOCK.slots[j], &mut STOCK.armor[k]);
                    }
                    crate::mark_world_dirty();
                    note("WORN");
                    sfx::confirm();
                }
            }
            Act::CraftAll => {
                if grid::craft_all() > 0 {
                    sfx::confirm();
                }
            }
            _ => {}
        }
    }
    let _ = p;
    // A held CROSS on the output keeps crafting, after a short delay. Only a
    // press made on the output arms it: the press that laid a recipe in the
    // grid is still down when this screen opens, and must not craft it.
    unsafe {
        if z == Z_OUT && pressed(button::CROSS) {
            OUT_ARMED = true;
        }
        if !pad.is_held(button::CROSS) || z != Z_OUT {
            OUT_ARMED = false;
        }
        if OUT_ARMED {
            let m = hold_step(true);
            if m > 1 || (m == 1 && !pressed(button::CROSS)) {
                let mut k = 0;
                while k < m && grid::craft_once() {
                    k += 1;
                }
            }
        } else if !ONE_ARMED {
            hold_step(false);
        }
    }
}

/// True while a CROSS pressed on the crafting output is still held.
static mut OUT_ARMED: bool = false;

// -- chest and furnace: two panes on the grid ---------------------------------
//
// YOU on the left, the container on the right, on the inventory's 18px slots.
// The cursor crosses between the panes; what it sits on moves the other way.

const PANE_COLS: usize = 7;
const PANE_ROWS: usize = 4;
const PANE_PAGE: usize = PANE_COLS * PANE_ROWS;
const YOU_X: i16 = 22;
const BOX_X: i16 = 176;
const PANE_Y: i16 = 53;

/// The stack under the cursor in a pane listing `list[..n]`.
#[inline(never)]
#[optimize(size)]
fn pane_src(list: &[u8; BLOCK_KINDS], n: usize, chest: bool) -> Src {
    let (x, y) = unsafe { (CUR_X % PANE_COLS, CUR_Y) };
    let i = unsafe { BOX_PAGE[chest as usize] } * PANE_PAGE + y * PANE_COLS + x;
    if i >= n {
        Src::None
    } else if chest {
        Src::Chest(list[i] as usize)
    } else {
        Src::Stock(list[i] as usize)
    }
}

/// What the chest's cursor is on.
#[inline(never)]
#[optimize(size)]
fn chest_cursor() -> (Src, Spot, usize) {
    let theirs = unsafe { CUR_X } >= PANE_COLS;
    let mut list = [0u8; BLOCK_KINDS];
    let n = stacks(unsafe { TAB }, theirs, &mut list);
    let src = pane_src(&list, n, theirs);
    let from_chest = matches!(unsafe { CARRY_FROM }, Src::Chest(_));
    let zone = if theirs { Zone::Theirs } else { Zone::Mine };
    (src, spot(zone, src, theirs != from_chest), n)
}

#[inline(never)]
#[optimize(size)]
pub fn chest_input(idx: usize, pad: ButtonState, previous: ButtonState) {
    let pressed = |b: u16| pad.pressed_since(previous, b);
    unsafe { OPEN_IDX = idx };
    tick_note();
    if pressed(button::L1) || pressed(button::R1) {
        unsafe {
            TAB = (TAB + if pressed(button::R1) { 1 } else { TABS - 1 }) % TABS;
            BOX_PAGE = [0; 2];
        }
        sfx::blip();
    }
    nav(pad, 2 * PANE_COLS, PANE_ROWS);
    let theirs = unsafe { CUR_X } >= PANE_COLS;
    let (_, _, n) = chest_cursor();
    let page = unsafe { &mut *(&raw mut BOX_PAGE[theirs as usize]) };
    turn(pad, previous, page, pages_of(n, PANE_PAGE));
    let (src, s, _) = chest_cursor();
    let here = if theirs { Side::Chest } else { Side::Pack };
    let ones = place_ones(pad, previous, hand::decide(s, Btn::Square) == Act::One);
    if pressed(button::CROSS) {
        match hand::decide(s, Btn::Cross) {
            Act::Take => take_all(src),
            Act::Place => hand_to(here, 64),
            _ => {}
        }
    }
    if pressed(button::SQUARE) && hand::decide(s, Btn::Square) == Act::Half {
        take_half(src);
    }
    if ones > 0 {
        hand_to(here, ones as u8);
    }
    if pressed(button::TRIANGLE)
        && hand::decide(s, Btn::Triangle) != Act::None
        && !send(src, if theirs { Side::Pack } else { Side::Chest })
    {
        note("NO ROOM THERE");
    }
}

/// The furnace pane's three slots, as cursor rows: input, output, fuel.
const F_SRC: [Src; 3] = [Src::FurnIn, Src::FurnOut, Src::FurnFuel];

/// Whether the furnace slot takes this kind: the fuel slot what burns, the
/// input slot what smelts.
#[optimize(size)]
fn furn_fits(src: Src, item: u8) -> bool {
    if src == Src::FurnFuel {
        let (n, kind) = unsafe { (FURN_FUEL[OPEN_IDX], FURN_FUEL_KIND[OPEN_IDX]) };
        // One kind at a time: breaking the furnace gives its fuel back.
        fuel_smelts(item) > 0 && (n == 0 || kind == item)
    } else {
        slot_takes(src, item)
    }
}

/// What the furnace's cursor is on.
#[inline(never)]
#[optimize(size)]
fn furnace_cursor() -> (Src, Spot, usize) {
    let (x, y) = unsafe { (CUR_X, CUR_Y) };
    let mut list = [0u8; BLOCK_KINDS];
    let n = stacks(L_FURNACE, false, &mut list);
    let (zone, src) = if x < PANE_COLS {
        (Zone::MineFurnace, pane_src(&list, n, false))
    } else {
        let z = [Zone::FurnIn, Zone::FurnOut, Zone::FurnFuel];
        (z[y], F_SRC[y])
    };
    let from_furnace = matches!(unsafe { CARRY_FROM }, Src::FurnIn | Src::FurnOut);
    let other = if x < PANE_COLS {
        from_furnace
    } else {
        !from_furnace && furn_fits(src, unsafe { CARRY.item })
    };
    (src, spot(zone, src, other), n)
}

/// Burn `n` of `src` (or of the hand, `Src::None`) as the furnace's fuel.
#[inline(never)]
#[optimize(size)]
fn add_fuel(src: Src, n: u8) {
    let st = if src == Src::None { unsafe { CARRY } } else { get_src(src) };
    let n = n.min(st.count);
    unsafe {
        FURN_FUEL_KIND[OPEN_IDX] = st.item;
        FURN_FUEL[OPEN_IDX] =
            FURN_FUEL[OPEN_IDX].saturating_add(fuel_smelts(st.item) * n as u16);
    }
    if src == Src::None {
        spend(n);
    } else {
        take_from(src, n);
        crate::mark_world_dirty();
        sfx::blip();
    }
}

#[inline(never)]
#[optimize(size)]
pub fn furnace_input(idx: usize, pad: ButtonState, previous: ButtonState) {
    let pressed = |b: u16| pad.pressed_since(previous, b);
    unsafe { OPEN_IDX = idx };
    tick_note();
    // Your pane is 7x4; the furnace pane is one column of three slots.
    let right = unsafe { CUR_X } >= PANE_COLS;
    nav(pad, PANE_COLS + 1, if right { 3 } else { PANE_ROWS });
    unsafe {
        if CUR_X >= PANE_COLS {
            CUR_Y = CUR_Y.min(2);
        }
    }
    let (_, _, n) = furnace_cursor();
    let page = unsafe { &mut *(&raw mut BOX_PAGE[0]) };
    turn(pad, previous, page, pages_of(n, PANE_PAGE));
    let (src, s, _) = furnace_cursor();
    let place = |n: u8| match (s.zone, n) {
        (Zone::MineFurnace, _) => hand_to(Side::Pack, n),
        (Zone::FurnFuel, _) => add_fuel(Src::None, n),
        (_, 64) => cross_slot(src),
        _ => place_one(src),
    };
    let ones = place_ones(pad, previous, hand::decide(s, Btn::Square) == Act::One);
    if pressed(button::CROSS) {
        match hand::decide(s, Btn::Cross) {
            Act::Take => take_all(src),
            Act::Place => place(64),
            _ => {}
        }
        crate::mark_world_dirty();
    }
    if pressed(button::SQUARE) && hand::decide(s, Btn::Square) == Act::Half {
        take_half(src);
    }
    if ones > 0 {
        place(ones as u8);
    }
    if pressed(button::TRIANGLE) {
        match hand::decide(s, Btn::Triangle) {
            Act::ToFurnace => {
                let st = get_src(src);
                let inn = get_src(Src::FurnIn);
                if furn_fits(Src::FurnFuel, st.item) {
                    add_fuel(src, st.count);
                } else if slot_takes(Src::FurnIn, st.item)
                    && !over_full(Src::FurnIn, &inn)
                    && (inn.is_empty() || inn.matches(&st))
                    && inn.count < inventory::MAX_STACK
                {
                    let m = st.count.min(inventory::MAX_STACK - inn.count);
                    set_src(Src::FurnIn, ItemStack::new(st.item, inn.count + m));
                    take_from(src, m);
                    crate::mark_world_dirty();
                    sfx::blip();
                } else {
                    note("NO ROOM THERE");
                }
            }
            Act::ToPack => {
                if !send(src, Side::Pack) {
                    note("THE PACK IS FULL");
                }
            }
            _ => {}
        }
    }
}

#[cfg(not(target_arch = "mips"))]
pub(crate) fn agent_ui_state() -> (u8, u8, u8, ItemStack) {
    unsafe {
        let page = if ON_PLAYER { 0 } else { TAB as u8 + 1 };
        (page, CUR_X as u8, CUR_Y as u8, CARRY)
    }
}

// -- drawing ------------------------------------------------------------------

/// The prompt bar every screen shares, in three columns on two rows: what X,
/// SQUARE and TRIANGLE do for the slot under the cursor (nothing for a button
/// that does nothing there), then CIRCLE, the tabs and one more button.
#[inline(never)]
#[optimize(size)]
fn prompt_bar(font: &FontAtlas, y: i16, s: Spot, tab: &str, key: &str, does: &str) {
    for (x, y, b, key, tint) in [
        (COL_1, y, Btn::Cross, "X", PS_CROSS),
        (COL_2, y, Btn::Square, "[]", PS_SQUARE),
        (COL_3, y, Btn::Triangle, "/\\", PS_TRIANGLE),
        (COL_1, y + ROW_H, Btn::Circle, "O", PS_CIRCLE),
    ] {
        let a = hand::decide(s, b);
        if a != Act::None {
            hint_item(font, x, y, key, tint, hand::label(a));
        }
    }
    if !tab.is_empty() {
        hint_item(font, COL_2, y + ROW_H, "L1R1", PS_KEY, tab);
    }
    if !does.is_empty() {
        hint_item(font, COL_3, y + ROW_H, key, PS_KEY, does);
    }
}

const COL_1: i16 = 16;
const COL_2: i16 = 88;
const COL_3: i16 = 168;
const ROW_H: i16 = 15;
/// First prompt row under an item tab, a chest or a furnace.
const HINT_Y: i16 = 175;

/// The stack in hand rides the cursor, up and to the right.
#[optimize(size)]
fn draw_cursor(x: i16, y: i16) {
    frame(x, y, CURSOR);
    draw_stack(x + 5, y - 11, unsafe { CARRY });
}

/// "3/36" ending at `x1`, after `name`.
#[inline(never)]
#[optimize(size)]
fn ratio(font: &FontAtlas, x1: i16, y: i16, name: &str, a: u16, b: u16) {
    let mut ab = [0u8; 5];
    let mut bb = [0u8; 5];
    let (a, b) = (number(a, &mut ab), number(b, &mut bb));
    let mut x = x1 - (name.len() + a.len() + b.len() + 2) as i16 * 8;
    for s in [name, " ", a, "/", b] {
        ui_text(font, x, y, s, MC_INK);
        x += s.len() as i16 * 8;
    }
}

/// The info strip's name line at (x, y): what is in the hand, or the stack
/// under the cursor with its count or the uses it has left.
#[inline(never)]
#[optimize(size)]
fn name_line(font: &FontAtlas, x: i16, y: i16, st: ItemStack) -> i16 {
    let mut nb = [0u8; 5];
    let mut x = x;
    let mut put = |s: &str, c: (u8, u8, u8)| {
        ui_text(font, x, y, s, c);
        x += (s.len() as i16 + 1) * 8;
    };
    if !unsafe { CARRY.is_empty() } {
        put("HOLDING", LABEL);
        put(number(st.count as u16, &mut nb), LABEL);
        put(block_name(st.item), LABEL);
        return x;
    }
    put(block_name(st.item), LABEL);
    if let Some((t, k)) = armor_piece(st.item) {
        put("DEF", GREY);
        put(number(ARMOR_POINTS[t][k] as u16, &mut nb), GREY);
    }
    if inventory::item_max_durability(st.item) > 0 {
        put("USES", GREY);
        put(number(st.durability, &mut nb), GREY);
    } else if st.count > 0 && !crate::mode::creative() {
        put("X", GREY);
        x -= 8;
        let n = number(st.count as u16, &mut nb);
        ui_text(font, x, y, n, GREY);
        x += n.len() as i16 * 8;
    }
    x
}

/// The hand's stack, or `st` when the hand is empty.
fn shown(st: ItemStack) -> ItemStack {
    let c = unsafe { CARRY };
    if c.is_empty() {
        st
    } else {
        c
    }
}

/// Where the strip's text starts: past the icon, or at the edge without one.
fn text_x(item: u8) -> i16 {
    if item == AIR {
        22
    } else {
        42
    }
}

/// The strip's second line: the note if there is one.
#[inline(never)]
#[optimize(size)]
fn second_line(font: &FontAtlas, x: i16, y: i16, text: &str) {
    let (t, s) = unsafe { (NOTE_T, NOTE) };
    if t > 0 {
        ui_text(font, x, y, s, (0xF0, 0xE0, 0x80));
    } else {
        ui_text(font, x, y, text, GREY);
    }
}

/// What an item is for, one line for the info strip.
#[inline(never)]
#[optimize(size)]
fn purpose(item: u8) -> &'static str {
    match item {
        BREAD | COOKED_MEAT | RAW_MEAT => "EATEN WHEN YOU GET HUNGRY",
        ARROW => "AMMO FOR THE BOW",
        BOW => "HOLD L2 TO DRAW. LET GO: SHOOT",
        LEVER => "L2 PLACES, L2 AGAIN THROWS IT",
        DOOR_C => "L2 PLACES, L2 AGAIN OPENS IT",
        BED => "L2 PLACES. L2 AT NIGHT: SLEEP",
        WIRE => "POWER FADES BY 1 EACH BLOCK",
        RSTORCH => "POWER SOURCE. TURNS OFF IF FED",
        PISTON => "WHEN POWERED PUSHES 12 BLOCKS",
        SEEDS => "L2 PLANTS THEM ON SOIL",
        WHEAT_ITEM => "ANIMALS FOLLOW IT. MAKES BREAD",
        BOAT => "L2 ON WATER, L2 AGAIN RIDES IT",
        MINECART => "L2 ON A RAIL, L2 AGAIN RIDES IT",
        SIGN => "L2 PLACES IT, THEN WRITE ON IT",
        JUKEBOX => "L2 PLACES, L2 AGAIN PLAYS MUSIC",
        _ if inventory::is_tool_item(item) => "HOLD IT AND PRESS R2",
        _ if armor_piece(item).is_some() => "WEAR IT ON THE PLAYER PAGE",
        _ if in_placeable(item) => "L2 PLACES IT.",
        _ if fuel_smelts(item) > 0 => "BURNS AS FURNACE FUEL",
        _ if smelt_result(item) != AIR => "SMELTS IN A FURNACE",
        _ if is_material(item) => "A CRAFTING MATERIAL",
        _ => "L2 USES IT.",
    }
}

#[inline(never)]
#[optimize(size)]
pub fn draw_inventory(font: &FontAtlas, player: &Player) {
    if crate::legacy::active() {
        crate::legacy::draw_inventory(font, player);
        return;
    }
    dim_screen();
    panel(8, 3, 304, 207);
    draw_centered(font, 8, "INVENTORY", MC_INK);
    if unsafe { ON_PLAYER } {
        tabs(font, 20, &PAGE_TILES, 0);
        draw_player_page(font, player);
    } else {
        tabs(font, 20, &PAGE_TILES, unsafe { TAB } + 1);
        draw_tab(font, player);
    }
}

#[inline(never)]
#[optimize(size)]
fn draw_tab(font: &FontAtlas, player: &Player) {
    let (tab, page, all, cx, cy) = unsafe { (TAB, PAGE, SHOW_ALL, CUR_X, CUR_Y) };
    let mut list = [0u8; BLOCK_KINDS];
    let n = tab_list(&mut list);
    let np = pages_of(n, PER_PAGE);
    ui_text(font, GRID_X, 43, crate::layout::tab_name(tab), MC_INK);
    if all {
        ratio(font, GRID_X + 162, 43, "PAGE", page as u16 + 1, np as u16);
    } else {
        let u = used(unsafe { &STOCK.slots });
        ratio(font, GRID_X + 162, 43, "PACK", u, inventory::INV_SLOTS as u16);
    }

    // The best tool of each class you carry, with its wear.
    ui_text(font, 16, 43, "GEAR", MC_INK);
    let mut g = 0;
    while g < 4 {
        let (x, y) = (16 + (g % 2) as i16 * 19, GRID_Y + (g / 2) as i16 * SLOT);
        slot(x, y);
        if let Some(i) = best_tool(TOOL_PICK + g) {
            draw_stack(x, y, unsafe { STOCK.slots[i] });
        }
        g += 1;
    }

    let mut k = 0;
    while k < PER_PAGE {
        let x = GRID_X + (k % COLS) as i16 * SLOT;
        let y = GRID_Y + (k / COLS) as i16 * SLOT;
        slot(x, y);
        match tab_src(&list, n, page * PER_PAGE + k) {
            Src::Catalogue(b) if !crate::mode::creative() => draw_icon(x + 1, y + 1, b, 48),
            Src::Stock(i) if all => {
                let st = unsafe { STOCK.slots[i] };
                draw_icon(x + 1, y + 1, st.item, 128);
                let c = inv_count(st.item);
                if c > 1 {
                    draw_count(x, y, c);
                }
            }
            s => draw_stack(x, y, get_src(s)),
        }
        k += 1;
    }

    // Info strip: what is under (or on) the cursor, and what it is for.
    mc_slot(16, 130, 288, 34);
    let (src, s) = tab_cursor(&list, n);
    let mut st = shown(get_src(src));
    if let (true, Src::Catalogue(b)) = (st.is_empty(), src) {
        st.item = b; // a kind you have none of
    }
    let mut end = 42;
    if st.item != AIR {
        draw_icon(22, 135, st.item, 128);
        end = name_line(font, 42, 134, st);
    }
    second_line(
        font,
        text_x(st.item),
        148,
        if s.holding {
            "CHOOSE A SLOT. O PUTS IT BACK"
        } else if st.item != AIR {
            purpose(st.item)
        } else {
            "AN EMPTY SLOT"
        },
    );
    if let (Src::Stock(i), false) = (src, s.holding) {
        if i < HOTBAR_VIS && cy != HOT_ROW && end <= 248 {
            ui_text(font, 248, 134, "SLOT", GREY);
            draw_digit(font, 288, 134, i);
        }
    }

    let view = if all { "SHOW OWNED" } else { "SHOW ALL" };
    prompt_bar(font, HINT_Y, s, "TAB", "SEL", view);
    if np > 1 {
        ui_badge(font, GRID_X + 167, 43, "L2R2", PS_KEY);
    }

    // The live hotbar is the grid's fifth row, drawn over the dimming.
    draw_hotbar(hud_tool(player, AIR));
    let y = if cy == HOT_ROW {
        HUD_HOTBAR_Y
    } else {
        GRID_Y + cy as i16 * SLOT
    };
    draw_cursor(GRID_X + cx as i16 * SLOT, y);
}

/// Hotbar slot `i` as the player counts it, from 1.
#[optimize(size)]
fn draw_digit(font: &FontAtlas, x: i16, y: i16, i: usize) {
    let mut b = [0u8; 5];
    ui_text(font, x, y, number(i as u16 + 1, &mut b), GREY);
}

/// One line of the stats: a label, and its number ending under the others.
#[optimize(size)]
fn stat(font: &FontAtlas, y: i16, name: &str, v: i32, unit: &str) {
    let mut b = [0u8; 5];
    let v = number(v as u16, &mut b);
    let x = WX + 88 - unit.len() as i16 * 8;
    ui_text(font, WX, y, name, MC_INK);
    ui_text(font, x - v.len() as i16 * 8, y, v, MC_INK);
    ui_text(font, x, y, unit, MC_INK);
}

/// The player page: everything on it, then the cursor.
#[inline(never)]
#[optimize(size)]
fn draw_player_page(font: &FontAtlas, p: &Player) {
    let (z, i) = unsafe { (PZ, PI) };

    // Armour slots, a ghost of the missing piece when bare.
    let mut diamond = false;
    let mut s = 0;
    while s < 4 {
        let y = AY + s as i16 * SLOT;
        slot(AX, y);
        let st = unsafe { STOCK.armor[s] };
        if st.is_empty() {
            draw_tile(AX + 1, y + 1, armor_tile(s), (30, 30, 36));
        } else {
            draw_stack(AX, y, st);
            diamond |= matches!(armor_piece(st.item), Some((1, _)));
        }
        s += 1;
    }

    // The figure, in a dark box, with the off hand beside it.
    mc_slot(AX + 22, AY, 48, 4 * SLOT - 2);
    equip::draw_figure(AX + 30, AY + 4, p);
    slot(OFF_SX, OFF_SY);
    draw_stack(OFF_SX, OFF_SY, unsafe { STOCK.offhand });
    ui_text(font, OFF_SX - 3, OFF_SY - 20, "OFF", MC_INK);
    ui_text(font, OFF_SX - 7, OFF_SY - 10, "HAND", MC_INK);

    // Armour: Java's pips (two defense points each), defense and toughness,
    // and how much of a hit of ten it takes away.
    let (pts, tough) = armor_points(p);
    let fill = if diamond { (28, 150, 160) } else { (84, 88, 104) };
    let mut j = 0i16;
    while j < 10 {
        let x = WX + j * 8;
        rect(x, AY, 6, 7, 150, 150, 158);
        let w = (pts as i16 - j * 2).clamp(0, 2) * 3;
        if w > 0 {
            rect(x, AY, w, 7, fill.0, fill.1, fill.2);
        }
        j += 1;
    }
    stat(font, AY + 10, "DEFENSE", pts, "");
    stat(font, AY + 19, "TOUGHNESS", tough, "");
    stat(font, AY + 28, "DAMAGE -", (10 - armored(10, p)) * 10, "%");

    // The 2x2 crafting grid, its arrow and the output slot.
    ui_text(font, GX, AY + 1, "CRAFT", MC_INK);
    ui_text(font, OUT_X - 10, AY + 1, "MAKES", MC_INK);
    let mut c = 0;
    while c < 4 {
        let (x, y) = (GX + (c % 2) as i16 * SLOT, GY + (c / 2) as i16 * SLOT);
        slot(x, y);
        draw_stack(x, y, get_src(Src::Grid(c)));
        c += 1;
    }
    ui_text(font, OUT_X - 13, OUT_Y + 4, ">", MC_INK);
    slot(OUT_X, OUT_Y);
    let made = grid::output();
    if let Some((out, qty)) = made {
        draw_icon(OUT_X + 1, OUT_Y + 1, out, 128);
        if qty > 1 {
            draw_count(OUT_X, OUT_Y, qty);
        }
    }

    // Weapon: the best of each you can swing, the one in hand marked, its numbers.
    let (wc, wt) = equip::weapon_of(p);
    ui_text(font, WX, WY - 10, "WEAPON", MC_INK);
    let mut w = 0;
    while w < 5 {
        let x = WX + w as i16 * SLOT;
        slot(x, WY);
        let class = equip::WEAPONS[w];
        if class == TOOL_NONE {
            rect(x + 6, WY + 6, 5, 5, 200, 150, 110); // a fist
        } else if let Some(i) = best_tool(class) {
            draw_stack(x, WY, unsafe { STOCK.slots[i] });
        } else {
            draw_tile(x + 1, WY + 1, tool_tile(class), (40, 40, 44));
        }
        if class == wc {
            rect(x - 1, WY + 17, 19, 2, 0xFF, 0xE0, 0x40);
        }
        w += 1;
    }
    let (dmg, spd) = equip::stats(wc, wt);
    let mut b1 = [0u8; 8];
    let mut b2 = [0u8; 8];
    let dmg = psx_math::fmt::tenths_dec(&mut b1, ((dmg + 5) / 10) as u32);
    let spd = psx_math::fmt::tenths_dec(&mut b2, spd as u32);
    for (x, s) in [(0, "DMG"), (32, dmg), (72, "SPEED"), (120, spd)] {
        ui_text(font, WX + x, WY + 22, s, MC_INK);
    }

    // The armour you carry.
    let mut st = [0u8; BLOCK_KINDS];
    let ns = stacks(L_ARMOR, false, &mut st);
    let mut n = 0;
    while n < STOCK_N {
        let x = SX0 + n as i16 * SLOT;
        slot(x, SY0);
        if n < ns {
            draw_stack(x, SY0, unsafe { STOCK.slots[st[n] as usize] });
        }
        n += 1;
    }
    ui_text(font, SX0 + 8 * SLOT + 6, SY0 + 5, "ARMOR IN PACK", MC_INK);

    // Info strip: the thing under the cursor and what X does there.
    mc_slot(16, 148, 288, 26);
    let (src, s) = player_cursor();
    let mut st = get_src(src);
    let (l1, l2) = match z {
        Z_ARMOR if st.is_empty() => (SLOT_NAME[i], "EMPTY. PLACE AN ARMOR PIECE HERE"),
        Z_ARMOR => ("", "TRIANGLE TAKES IT OFF"),
        Z_OFF => ("OFF HAND", "OFF HAND. L1+R1 SWAPS HANDS"),
        Z_WEAP => (
            ["FIST", "SWORD", "AXE", "PICKAXE", "SHOVEL"][i],
            if s.full {
                "X TAKES IT IN YOUR HAND"
            } else {
                "YOU HAVE NONE. CRAFT ONE"
            },
        ),
        Z_GRID if st.is_empty() => ("CRAFTING GRID", "PLACE A STACK HERE"),
        Z_GRID => ("", "A STACK IN THE GRID"),
        Z_OUT => match made {
            Some((out, n)) => {
                st = ItemStack { item: out, count: n as u8, durability: 0 };
                ("", "WHAT THE GRID MAKES")
            }
            None => ("CRAFTING RESULT", "FILL THE GRID TO MAKE SOMETHING"),
        },
        Z_STOCK if st.is_empty() => ("NO ARMOR HERE", "CRAFT IT AT A TABLE"),
        Z_STOCK => ("", "TRIANGLE WEARS IT"),
        _ => ("", "YOUR HOTBAR"),
    };
    let st = shown(st);
    if st.is_empty() {
        ui_text(font, 22, 151, l1, LABEL);
    } else {
        draw_icon(20, 153, st.item, 128);
        let _ = name_line(font, 40, 151, st);
    }
    let x = if st.is_empty() { 22 } else { 40 };
    second_line(font, x, 162, if s.holding { "O PUTS IT BACK" } else { l2 });

    prompt_bar(font, 181, s, "TAB", "", "");

    // The hotbar row and the cursor.
    draw_hotbar(hud_tool(p, AIR));
    let at = i as i16 * SLOT;
    let (sx, sy) = match z {
        Z_ARMOR => (AX, AY + at),
        Z_OFF => (OFF_SX, OFF_SY),
        Z_WEAP => (WX + at, WY),
        Z_GRID => (GX + (i % 2) as i16 * SLOT, GY + (i / 2) as i16 * SLOT),
        Z_OUT => (OUT_X, OUT_Y),
        Z_STOCK => (SX0 + at, SY0),
        _ => (HOTBAR_X0 + at, HUD_HOTBAR_Y),
    };
    draw_cursor(sx, sy);
}

/// A pane of stacks, its name with the slots used, and its page.
#[inline(never)]
#[optimize(size)]
fn draw_pane(font: &FontAtlas, l: usize, chest: bool) -> usize {
    let mut list = [0u8; BLOCK_KINDS];
    let n = stacks(l, chest, &mut list);
    let page = unsafe { BOX_PAGE[chest as usize] };
    let (x0, name, slots): (i16, &str, &[ItemStack]) = unsafe {
        if chest {
            (BOX_X, "CHEST", &CHEST_INV[OPEN_IDX])
        } else {
            (YOU_X, "YOU", &STOCK.slots)
        }
    };
    ui_text(font, x0, 43, name, MC_INK);
    let np = pages_of(n, PANE_PAGE);
    if np > 1 {
        ratio(font, x0 + 126, 43, "PAGE", page as u16 + 1, np as u16);
    } else {
        ratio(font, x0 + 126, 43, "", used(slots), slots.len() as u16);
    }
    let mut k = 0;
    while k < PANE_PAGE {
        let x = x0 + (k % PANE_COLS) as i16 * SLOT;
        let y = PANE_Y + (k / PANE_COLS) as i16 * SLOT;
        slot(x, y);
        let i = page * PANE_PAGE + k;
        if i < n {
            draw_stack(x, y, slots[list[i] as usize]);
        }
        k += 1;
    }
    np
}

/// The panes' cursor cell on screen.
#[optimize(size)]
fn pane_xy() -> (i16, i16) {
    let (x, y) = unsafe { (CUR_X, CUR_Y) };
    let x0 = if x < PANE_COLS { YOU_X } else { BOX_X };
    (x0 + (x % PANE_COLS) as i16 * SLOT, PANE_Y + y as i16 * SLOT)
}

#[inline(never)]
#[optimize(size)]
pub fn draw_chest(font: &FontAtlas, idx: usize, player: &Player) {
    unsafe { OPEN_IDX = idx };
    let tab = unsafe { TAB };
    dim_screen();
    panel(8, 3, 304, 207);
    draw_centered(font, 8, "CHEST", MC_INK);
    tabs(font, 20, &PAGE_TILES[1..], tab);
    let np = draw_pane(font, tab, false).max(draw_pane(font, tab, true));
    ui_text(font, 154, 70, ">", MC_INK);
    ui_text(font, 154, 86, "<", MC_INK);

    mc_slot(16, 130, 288, 34);
    let (src, s, _) = chest_cursor();
    let st = shown(get_src(src));
    if !st.is_empty() {
        draw_icon(22, 135, st.item, 128);
        let _ = name_line(font, 42, 134, st);
    }
    second_line(
        font,
        text_x(st.item),
        148,
        if s.holding {
            "O PUTS IT BACK"
        } else if !st.is_empty() {
            purpose(st.item)
        } else if s.zone == Zone::Mine {
            "NOTHING OF YOURS HERE"
        } else {
            "NOTHING STORED HERE"
        },
    );
    prompt_bar(font, HINT_Y, s, "TAB", "L2R2", if np > 1 { "PAGE" } else { "" });
    draw_hotbar(hud_tool(player, AIR));
    let (x, y) = pane_xy();
    draw_cursor(x, y);
}

// Furnace pane geometry: input over fuel on the left, the arrow, the output.
const F_SLOT_X: i16 = 206;
const F_IN_Y: i16 = 53;
const F_FUEL_Y: i16 = 107;
const F_OUT_X: i16 = 270;
const F_OUT_Y: i16 = 80;

/// Draw a count of half smelts as smelts ("7" or "7.5"; coal is 8, a log
/// 1.5, as in Java). Fuel has been stored in halves since save version 7 and
/// the strip printed the halves, twice the real figure. Returns the end x.
#[optimize(size)]
fn draw_halves(font: &FontAtlas, x: i16, y: i16, halves: u16) -> i16 {
    let mut b = [0u8; 5];
    let whole = number(halves / FUEL_PER_SMELT, &mut b);
    let mut end = x + whole.len() as i16 * 8;
    ui_text(font, x, y, whole, GREY);
    if halves % FUEL_PER_SMELT != 0 {
        ui_text(font, end, y, ".5", GREY);
        end += 16;
    }
    end
}

#[inline(never)]
#[optimize(size)]
pub fn draw_furnace(font: &FontAtlas, idx: usize, player: &Player) {
    unsafe { OPEN_IDX = idx };
    let (fuel, kind, prog) = unsafe { (FURN_FUEL[idx], FURN_FUEL_KIND[idx], FURN_PROG[idx]) };
    dim_screen();
    panel(8, 3, 304, 207);
    draw_centered(font, 8, "FURNACE", MC_INK);
    let np = draw_pane(font, L_FURNACE, false);
    ui_text(font, 154, 78, ">", MC_INK);

    // Input, fuel with the whole smelts left on it, progress, output.
    ui_text(font, F_SLOT_X - 22, F_IN_Y + 5, "IN", MC_INK);
    slot(F_SLOT_X, F_IN_Y);
    draw_stack(F_SLOT_X, F_IN_Y, get_src(Src::FurnIn));
    ui_text(font, F_SLOT_X - 38, F_FUEL_Y + 5, "FUEL", MC_INK);
    slot(F_SLOT_X, F_FUEL_Y);
    if fuel > 0 {
        draw_icon(F_SLOT_X + 1, F_FUEL_Y + 1, kind, 128);
        draw_count(F_SLOT_X, F_FUEL_Y, fuel / FUEL_PER_SMELT);
    }
    // Flame between input and fuel: lit while there is fuel.
    let lit = if fuel > 0 { (240, 150, 40) } else { (90, 90, 96) };
    rect(F_SLOT_X + 5, F_IN_Y + 22, 8, 6, lit.0, lit.1, lit.2);
    rect(F_SLOT_X + 7, F_IN_Y + 20, 4, 2, lit.0, lit.1, lit.2);
    // Arrow: grey track filling orange with the smelt progress.
    let (ax, ay, aw) = (F_SLOT_X + 24, F_OUT_Y + 6, 38i16);
    rect(ax, ay, aw, 5, 0x8B, 0x8B, 0x8B);
    let w = prog as i16 * aw / SMELT_TIME as i16;
    if w > 0 {
        rect(ax, ay, w, 5, 230, 140, 40);
    }
    ui_text(font, F_OUT_X - 4, F_OUT_Y - 10, "OUT", MC_INK);
    slot(F_OUT_X, F_OUT_Y);
    draw_stack(F_OUT_X, F_OUT_Y, get_src(Src::FurnOut));

    // Info strip.
    mc_slot(16, 130, 288, 34);
    let (src, s, _) = furnace_cursor();
    let st = shown(get_src(src));
    if !st.is_empty() {
        draw_icon(22, 135, st.item, 128);
        let _ = name_line(font, 42, 134, st);
        let f = fuel_smelts(st.item);
        if s.holding {
            let l2 = match src {
                Src::FurnOut => "THE OUTPUT ONLY GIVES",
                Src::FurnFuel if f == 0 => "THAT WILL NOT BURN",
                Src::FurnFuel if !furn_fits(src, st.item) => "OTHER FUEL IS STILL IN IT",
                Src::FurnIn if !slot_takes(src, st.item) => "THAT WILL NOT SMELT",
                _ => "O PUTS IT BACK",
            };
            second_line(font, 42, 148, l2);
        } else if unsafe { NOTE_T } > 0 {
            second_line(font, 42, 148, "");
        } else if src == Src::FurnIn {
            second_line(font, 42, 148, "SMELTING");
        } else if src == Src::FurnOut {
            second_line(font, 42, 148, "READY");
        } else if f > 0 {
            ui_text(font, 42, 148, "FUEL: SMELTS", GREY);
            let end = draw_halves(font, 42 + 13 * 8, 148, f);
            ui_text(font, end + 8, 148, "EACH", GREY);
        } else {
            ui_text(font, 42, 148, "SMELTS INTO", GREY);
            ui_text(font, 42 + 12 * 8, 148, block_name(smelt_result(st.item)), GREY);
        }
    } else if src == Src::FurnFuel {
        ui_text(font, 22, 134, "FUEL", LABEL);
        let end = draw_halves(font, 22, 148, fuel);
        ui_text(font, end + 8, 148, "SMELTS LEFT", GREY);
    } else {
        second_line(
            font,
            22,
            148,
            if s.zone == Zone::MineFurnace {
                "NOTHING TO SMELT OR BURN"
            } else {
                "EMPTY"
            },
        );
    }
    prompt_bar(font, HINT_Y, s, "", "L2R2", if np > 1 { "PAGE" } else { "" });
    draw_hotbar(hud_tool(player, AIR));
    let (x, y) = match src {
        Src::FurnIn => (F_SLOT_X, F_IN_Y),
        Src::FurnOut => (F_OUT_X, F_OUT_Y),
        Src::FurnFuel => (F_SLOT_X, F_FUEL_Y),
        _ => pane_xy(),
    };
    draw_cursor(x, y);
}
