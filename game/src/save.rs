//! Memory-card save: persist the player + edited-block deltas to a PS1 memory
//! card through `psx-mc` (SIO0 transport + the standard PS1 filesystem). The
//! save is a named file ("VOXIDE" in the console's card manager), so it lives
//! alongside retail saves instead of clobbering raw frames like the old
//! hand-rolled driver did. Old raw-frame dev saves are orphaned by the switch.
//!
//! Payload: a versioned header (player with its enchant levels and food
//! pouch, hotbar, 16-bit inventory counts),
//! then every chest and furnace, then 8-byte edit-delta records. Version 1
//! saves (one-byte counts, no containers or hotbar) still load.

mod load_error;
pub use load_error::LoadError;

use crate::bstate;
use crate::inventory::{
    self, ItemStack, SlotInventory, CHEST_SLOTS, CHEST_SLOTS_BYTES, PLAYER_SLOTS_BYTES,
};
use crate::{
    Player, AIR, BLOCK_KINDS, CHEST, CHEST_D, CHEST_INV, CHEST_USED, CHEST_X, CHEST_Y, CHEST_Z,
    COAL_ORE, EDITS, FURNACE, FURN_D, FURN_FUEL, FURN_FUEL_KIND, FURN_IN, FURN_IN_N, FURN_OUT,
    FURN_OUT_N, FURN_PROG, FURN_USED, FURN_X, FURN_Y, FURN_Z, MAX_CHESTS, MAX_EDITS,
    MAX_FURNACES, STOCK,
};
use psx_math::le::{read_i16 as get_i16, read_i32 as get_i32, read_u16 as get_u16};
use psx_mc::{
    queue_frames, Card, CardJob, Error as McError, HardwareCard, Slot, Staged, Step, FORMAT_FRAMES,
};

/// Payload magic. A new layout bumps VERSION and teaches `layout` where its
/// sections moved. Since 1.1.0 (VOXS v26) the reader keeps the current format
/// plus the previous two: v26 reads v25 and v24. v26 keeps the v25 layout and
/// adds the sloped-rail block states.
const MAGIC: [u8; 4] = *b"VOXS";
const VERSION: u16 = 26;
/// The world's display name: eight ASCII bytes, padded with spaces.
pub const NAME_BYTES: usize = 8;
static mut CUR_NAME: [u8; NAME_BYTES] = *b"WORLD   "; 
/// BIOS file names: region+product code + label, 20 ASCII chars max.
/// Worlds use `BESLES-00000VOXIDE01` .. `...99`; old builds used 01/02 as an
/// A/B pair, and both still read as ordinary worlds. A world is written as a
/// fresh copy before the old one is freed when the card has room for both,
/// and replaced in place only when it does not.
const MAX_WORLD_SLOTS: usize = 99;
#[optimize(size)]
fn world_name(slot: u8) -> [u8; psx_mc::MAX_NAME_LEN] {
    let mut out = *b"BESLES-00000VOXIDE00";
    let n = slot as usize + 1;
    out[18] = b'0' + (n / 10) as u8;
    out[19] = b'0' + (n % 10) as u8;
    out
}
#[optimize(size)]
fn world_slot_of(name: &str) -> Option<u8> {
    let b = name.as_bytes();
    if b.len() != psx_mc::MAX_NAME_LEN || &b[..18] != b"BESLES-00000VOXIDE" {
        return None;
    }
    let d0 = b[18].checked_sub(b'0')?;
    let d1 = b[19].checked_sub(b'0')?;
    if d0 > 9 || d1 > 9 {
        return None;
    }
    let n = d0 as u16 * 10 + d1 as u16;
    if n == 0 || n > MAX_WORLD_SLOTS as u16 {
        None
    } else {
        Some((n - 1) as u8)
    }
}
#[optimize(size)]
fn world_name_str(buf: &[u8; psx_mc::MAX_NAME_LEN]) -> &str {
    // SAFETY: world_name writes ASCII digits into an ASCII template.
    unsafe { core::str::from_utf8_unchecked(buf) }
}
const MAX_DEMO_SLOTS: usize = 99;
/// Demo files: `BESLES-00000VXDEMO01` .. `...99`, one hidden file each.
#[optimize(size)]
pub(crate) fn demo_name(slot: u8) -> [u8; psx_mc::MAX_NAME_LEN] {
    let mut out = *b"BESLES-00000VXDEMO00";
    let n = slot as usize + 1;
    out[18] = b'0' + (n / 10) as u8;
    out[19] = b'0' + (n % 10) as u8;
    out
}
#[optimize(size)]
pub fn demo_slot_of(name: &str) -> Option<u8> {
    let b = name.as_bytes();
    if b.len() != psx_mc::MAX_NAME_LEN || &b[..18] != b"BESLES-00000VXDEMO" {
        return None;
    }
    let d0 = b[18].checked_sub(b'0')?;
    let d1 = b[19].checked_sub(b'0')?;
    if d0 > 9 || d1 > 9 {
        return None;
    }
    let n = d0 as u16 * 10 + d1 as u16;
    if n == 0 || n > MAX_DEMO_SLOTS as u16 {
        None
    } else {
        Some((n - 1) as u8)
    }
}
#[optimize(size)]
pub(crate) fn demo_name_str(buf: &[u8; psx_mc::MAX_NAME_LEN]) -> &str {
    // SAFETY: demo_name writes ASCII digits into an ASCII template.
    unsafe { core::str::from_utf8_unchecked(buf) }
}
/// Human-readable label shown by the console's memory-card manager.
const FILE_TITLE: &str = "VOXIDE";
/// Demo files' memory-card title.
pub(crate) const DEMO_TITLE: &str = "VOXIDE DEMO";

// Version 2 layout, all little-endian:
//   0 magic, 4 version u16, 6 reserved u16
//   8 player: x y z i32, yaw u16, pick u8, selected u8, health i32, food i32,
//     armor u8, efficiency u8, xp i32, axe u8, shovel u8, sword u8
//  41 hotbar selection u8, 42 hotbar slots [u8; 9], 51 pad
//  52 inventory counts [u16; BLOCK_KINDS], full 16-bit
// 308 chest count u8, furnace count u8, edit count u16
// 312 chests (CHEST_REC each), then furnaces (FURN_REC), then edits (EDIT_STRIDE;
// grouped by chunk from version 13, see below)
//
// Version 3 inserts the player extras at 308 (sharpness u8, protection u8,
// pad u16, food_items i32), moving the counts to 316 and the records to 320.
// Version 4 adds the dimension to each chest and furnace record, as a byte
// (and a pad byte) after x y z; earlier saves' containers are overworld ones.
// Version 5 puts the player's dimension in byte 6 (was reserved, written 0),
// so a game saved in the Inferno loads there; earlier saves load overworld.
// Version 6 uses byte 7 (pad, written 0) for world flags: bit 0 = the void
// dragon is slain. No earlier version recorded the kill, so their dragon lives.
// Bit 1 (0.2.1 to 0.3.0, same layout version) marked a world the hidden cheat
// menu had been used in; it is written 0 and ignored now.
// Version 7 stores furnace fuel in half smelts (a log or plank burns 1.5
// items); older saves' fuel doubles on load.
// Version 8 appends the hunger state after the extras: saturation i32
// (hundredths) and exhaustion i32 (1/64,000ths). Older saves load with
// saturation 5.0 and no exhaustion, as a respawn does.
// Version 9 appends durability after that: tool uses left [u16; 4] (pick,
// axe, shovel, sword), armour pieces [u16; 4], bow / rod / flint and steel
// [u16; 3], pad u16. Older saves load with every owned tool and armour piece
// at full durability.
// Version 10 appends the world after that: the NEW WORLD seed i32, the
// respawn column (bx i32, bz i32), the day clock u32, then the tamed wolves:
// count u8, pad [u8; 3], and TAMED_CAP records of dimension u8, pad u8,
// health i16, x y z i32. Older saves load as the default world (seed 0) at
// its spawn point at sunrise, with no tamed wolves.
// Version 11 appends the weather and a save counter after the wolves:
// flags u8 (bit 0 raining, bit 1 thundering), pad [u8; 3], then the rain,
// thunder and clear-weather timers u32 in sim ticks (Java's rainTime,
// thunderTime and clearWeatherTime, three sim ticks to a game tick), then the
// save counter u32, which picks the newer file when both names are on the
// card. Older saves load in clear weather, as a level.dat without those
// fields does.
// Version 12 appends the equipment after the weather: the armour kind in each
// of the four slots [u8; 4], the off-hand kind u8, the weapon class u8, pad
// u16, and the worn uses of a taken-off armour piece per kind [u16; 8]. Byte
// 32 (the old whole-set armour tier) is written 0 from here on. A save from
// before it loads wearing the pieces of the tier it had, its wear kept, and
// swinging the sword if it owns one.
// Version 13 stores the edits grouped by chunk (edits.rs): a u16 chunk count,
// then per chunk its dimension u8, chunk x and z i16 and edit count u16, then
// per edit its cell in the chunk u16 and its block u8. That is 3 bytes an edit
// where the flat records took 8, and the store holds 4,096 of them. The edit
// count in the header is the total, for a glance. A block byte is a cell of
// the palette (bstate.rs), so a door's swing and a lever's switch are saved.
// Version 15 packs the two bulky sections. A chest is its position, a bit per
// kind it holds any of (CHEST_BITS bytes), then those counts alone. The edits
// are sorted and run-joined (edits.rs, write_packed).
// Version 19 appends the sign section after the edits: count u8, then each
// used sign as slot u8, length u8 and that many ASCII bytes.
// Version 20 stores each packed chunk's protected flag in the top bit of its
// edit-record count (edits.rs); older saves have that bit clear.
// Version 21 packs edit boxes into the packed edit section (edits.rs); old
// single-cell and run records from versions 15-20 still load.
// Version 22 stores world-coordinate edit boxes (edits.rs): chunk-local
// single/run/box records plus a 6-byte world box record. Version 21 local boxes
// still load, and old versions are rejected by their version field.
// Version 23 adds diagonal line records in the same 6-byte world record (a
// payload top nibble of 0xF marks start/direction/length; boxes stay as v22).
// Version 24 adds diagonal ribbon records in the same 6-byte world record (a
// payload top nibble of 0x1, length 2..128, direction in one of the 8 two-axis
// diagonals, and thickness 2..16 in payload bits 7..10).
// Version 25 stores the slot inventory and 27-slot chests.
// Version 26 keeps the v25 layout and adds the sloped-rail block-state palette
// ids (233..238). The reader keeps the current format plus the previous two:
// v26 reads v25 and v24; older saves go through docs/SAVE-CONVERSION.md.
const OFF_HOTBAR_SEL: usize = 41;
const OFF_HOTBAR: usize = 42;
const OFF_INV: usize = 52;
const OFF_EXTRA: usize = OFF_INV + BLOCK_KINDS * 2;

// Version 16 (14 and 15 were unreleased proofs of concept and are not read)
// is legacy compatibility from the abandoned finite-region experiment. It
// appends, after the equipment, the number of regions (0 for an endless world),
// the one the player is in and a slot per edit file (0 none, 1 file A, 2 file
// B). Endless and one-region worlds keep their edits in this file. A world of
// more keeps the chests and furnaces of all of it here and the edits in files of
// their own, one per region and one each for the Inferno and the Void: "VOXR",
// file u8, 3 pad, seed i32, then the packed edits. This file is the commit: it
// is written after the edit file it names.
const REGIONS_MAX: usize = 4;
/// The Inferno's file, the Void's after it.
const FILE_INFERNO: usize = REGIONS_MAX;
const FILES: usize = REGIONS_MAX + 2;
/// The Inferno and the Void each fit one card block.
const OTHER_DIM_CAP: usize = 2000;
const REGION_NAMES: [[&str; 2]; FILES] = [
    ["BESLES-00000VOXR0A", "BESLES-00000VOXR0B"],
    ["BESLES-00000VOXR1A", "BESLES-00000VOXR1B"],
    ["BESLES-00000VOXR2A", "BESLES-00000VOXR2B"],
    ["BESLES-00000VOXR3A", "BESLES-00000VOXR3B"],
    ["BESLES-00000VOXNFA", "BESLES-00000VOXNFB"],
    ["BESLES-00000VOXVDA", "BESLES-00000VOXVDB"],
];
const REGION_MAGIC: [u8; 4] = *b"VOXR";
const REGION_HDR: usize = 12;
static mut REGIONS: u8 = 0;
static mut REGION: u8 = 0;
/// The slots the card's main save names, and those the save under way will.
static mut TABLE: [u8; FILES] = [0; FILES];
static mut NEXT: [u8; FILES] = [0; FILES];
/// This session has loaded or saved this world, so the card's files may be its.
static mut OWNED: bool = false;
/// Bytes of the region file in BUF behind the main save; 0 if not written.
static mut REGION_LEN: usize = 0;
/// The plan refused: the card lacks regions this world has saved.
static mut WRONG_CARD: bool = false;

#[optimize(size)]
pub fn world_regions() -> u8 {
    unsafe { REGIONS }
}
#[optimize(size)]
pub fn region() -> u8 {
    unsafe { REGION }
}
#[optimize(size)]
pub fn set_world(regions: u8) {
    unsafe {
        REGIONS = regions;
        REGION = 0;
        TABLE = [0; FILES];
        NEXT = [0; FILES];
        OWNED = false;
        EDITS.held_back = 0;
        CUR_SLOT = None;
        TARGET = 0;
        CUR_NAME = *b"WORLD   ";
    }
}
/// The edit file that holds `dim`'s edits while the player is in this region.
#[optimize(size)]
fn file_of(dim: u8) -> usize {
    if dim == crate::world::DIM_OVERWORLD {
        unsafe { REGION as usize }
    } else {
        FILE_INFERNO + dim as usize - 1
    }
}

/// Limit the store to what `file` may hold, before it is filled.
#[optimize(size)]
fn limit_store(regions: u8, file: usize) {
    let other = regions > 1 && file >= FILE_INFERNO;
    unsafe {
        EDITS.held_back = if other {
            crate::edits::CAP - OTHER_DIM_CAP
        } else {
            0
        };
    }
}

#[optimize(size)]
pub fn set_region(region: u8) {
    unsafe { REGION = region };
}

/// What the card's blocks hold, for the new world screen.
#[derive(Copy, Clone)]
pub struct Space {
    /// A card answers in slot 1.
    pub card: bool,
    /// Blocks of other games' files.
    pub other: usize,
    /// Blocks of this game's settings.
    pub settings: usize,
    /// Blocks of this game's saved world, which a new one replaces.
    pub world: usize,
    /// Blocks of this game's recorded demos (hidden from WORLDS).
    pub demos: usize,
}

#[optimize(size)]
fn is_world_file(name: &[u8]) -> bool {
    (name.len() == psx_mc::MAX_NAME_LEN
        && &name[..18] == b"BESLES-00000VOXIDE"
        && name[18].is_ascii_digit()
        && name[19].is_ascii_digit()
        && &name[18..] != b"00")
        || REGION_NAMES.iter().flatten().any(|n| n.as_bytes() == name)
}

#[optimize(size)]
pub(crate) fn is_demo_file(name: &[u8]) -> bool {
    name.len() == psx_mc::MAX_NAME_LEN
        && &name[..18] == b"BESLES-00000VXDEMO"
        && name[18].is_ascii_digit()
        && name[19].is_ascii_digit()
        && &name[18..] != b"00"
}

/// One saved world on the card.
#[derive(Copy, Clone)]
pub struct WorldEntry {
    pub slot: u8,
    pub blocks: u8,
    pub name: [u8; NAME_BYTES],
    /// Version 18 mode flags: bit 0 creative, bit 1 flat, bit 2 peaceful,
    /// bit 3 Sky Islands, bit 4 time-of-day lock, bit 5 materialised creative
    /// demo inventory (`FLAG_CREATIVE_INV`).
    pub flags: u8,
    /// World clock in sim ticks (0 before version 10).
    pub day: u32,
    /// Edit records in the header (0 before version 13).
    pub edits: u16,
    /// Saved dimension (0 before version 5).
    pub dim: u8,
}

#[optimize(size)]
pub fn current_slot() -> Option<u8> {
    unsafe { CUR_SLOT }
}

#[optimize(size)]
fn default_world_name(slot: u8) -> [u8; NAME_BYTES] {
    let n = slot as usize + 1;
    [
        b'W',
        b'O',
        b'R',
        b'L',
        b'D',
        b' ',
        b'0' + (n / 10) as u8,
        b'0' + (n % 10) as u8,
    ]
}

#[optimize(size)]
fn clean_name(mut name: [u8; NAME_BYTES]) -> [u8; NAME_BYTES] {
    let mut i = 0;
    while i < NAME_BYTES {
        if !(0x20..=0x7E).contains(&name[i]) {
            name[i] = b' ';
        }
        i += 1;
    }
    name
}

#[optimize(size)]
pub fn set_world_name(name: &[u8; NAME_BYTES]) {
    unsafe { CUR_NAME = clean_name(*name) };
}

#[inline(never)]
#[optimize(size)]
pub(crate) fn current_name() -> [u8; NAME_BYTES] {
    unsafe { CUR_NAME }
}

/// All saved worlds the card directory lists, plus its free block count.
pub const WORLD_CAP: usize = 15;
pub struct Worlds {
    pub card: bool,
    pub count: usize,
    pub entries: [WorldEntry; WORLD_CAP],
    pub free: usize,
}

/// Turn a version 13 payload (0.4.5) in BUF into version 24 in place and return
/// its new length; any other payload stays as it is. Version 24 added the
/// region, name and flag fields, packs each chest to the kinds it holds, and
/// ends in a sign count. The world keeps the land it was built on.
#[inline(never)]
#[optimize(size)]
fn upgrade_old(slot: u8, len: usize) -> usize {
    let buf = unsafe { &mut BUF[..] };
    let old = len > OFF_REGION + 4 && buf[..4] == MAGIC && get_u16(buf, 4) == 13;
    unsafe { OLD_WORLD = old };
    let grow = REGION_BYTES + NAME_BYTES + 1;
    if !old || len + grow >= buf.len() {
        return len;
    }
    buf.copy_within(OFF_REGION..len, OFF_REGION + grow);
    buf[OFF_REGION..OFF_NAME].fill(0);
    buf[OFF_NAME..OFF_FLAGS].copy_from_slice(&default_world_name(slot));
    buf[OFF_FLAGS] = crate::mode::FLAG_OLD_LAND;
    let end = len + grow;
    let l = layout(24);
    let mut from = l.hdr;
    let mut to = l.hdr;
    for _ in 0..buf[l.counts] {
        if from + l.pos + BLOCK_KINDS * 2 > end {
            return len; // cut short: still version 13, so it is refused
        }
        let mut counts = [0u8; BLOCK_KINDS * 2];
        counts.copy_from_slice(&buf[from + l.pos..from + l.pos + BLOCK_KINDS * 2]);
        let mut bits = [0u8; CHEST_BITS];
        let kinds = counts.chunks(2).filter(|c| c[0] | c[1] != 0).count();
        buf.copy_within(from..from + l.pos, to);
        from += l.pos + BLOCK_KINDS * 2;
        let mut at = to + l.pos + CHEST_BITS;
        if at + kinds * 2 > from {
            return len;
        }
        for (k, c) in counts.chunks(2).enumerate() {
            if c[0] | c[1] != 0 {
                bits[k / 8] |= 1 << (k % 8);
                buf[at..at + 2].copy_from_slice(c);
                at += 2;
            }
        }
        buf[to + l.pos..to + l.pos + CHEST_BITS].copy_from_slice(&bits);
        to = at;
    }
    buf.copy_within(from..end, to);
    let end = to + end - from;
    buf[end] = 0; // no signs
    put_u16(buf, 4, 24);
    end + 1
}

/// Put what the slots had no room for in chests beside the player: 0.4.5 kept
/// any number of a kind, 36 stacks do not. False if even that fails.
#[inline(never)]
#[optimize(size)]
fn spill(p: &Player, dim: u8, mut next: impl FnMut() -> ItemStack) -> bool {
    let (x, y, z) = (
        crate::world_to_block_x(p.x),
        crate::world_to_block_y(p.y),
        crate::world_to_block_z(p.z),
    );
    // Up to 0.4.5 the arrival spot was cleared without a trace in the save, so
    // the hill can be back where the player stands: free the body's two cells.
    if unsafe { OLD_WORLD } {
        for at in y..y + 2 {
            unsafe {
                if EDITS.get(dim, x, at, z).is_none() {
                    EDITS.record(dim, x, at, z, AIR);
                }
            }
        }
    }
    let mut n = 0; // chests set down so far, in a row from the player's side
    let mut at: Option<usize> = None;
    loop {
        let mut st = next();
        if st.is_empty() {
            return true;
        }
        while !st.is_empty() {
            if let Some(i) = at {
                st = inventory::add_stack_to_chest_slots(unsafe { &mut CHEST_INV[i][..] }, st);
                if st.is_empty() {
                    break;
                }
            }
            n += 1;
            // Never over a block the player set.
            while unsafe { EDITS.get(dim, x + n, y, z).is_some() } {
                n += 1;
            }
            let ok = unsafe { EDITS.record(dim, x + n, y, z, crate::CHEST) };
            crate::chest_register_in(x + n, y, z, dim);
            at = crate::chest_find_in(x + n, y, z, dim);
            if !ok || at.is_none() {
                return false;
            }
        }
    }
}

#[inline(never)]
#[optimize(size)]
pub fn worlds() -> Worlds {
    let mut out = Worlds {
        card: false,
        count: 0,
        entries: [WorldEntry {
            slot: 0,
            blocks: 0,
            name: *b"WORLD   ",
            flags: 0,
            day: 0,
            edits: 0,
            dim: 0,
        }; WORLD_CAP],
        free: 0,
    };
    let mut c = card();
    match c.is_formatted() {
        Ok(true) => {}
        _ => return out,
    }
    out.card = true;
    let mut list = [EMPTY_ENTRY; psx_mc::DATA_BLOCKS];
    let Ok(n) = c.list(&mut list) else {
        out.card = false;
        return out;
    };
    let mut used = 0usize;
    let mut i = 0;
    while i < n {
        used += list[i].blocks as usize;
        if let Some(slot) = world_slot_of(list[i].name()) {
            if out.count < WORLD_CAP {
                let mut name = default_world_name(slot);
                let mut flags = 0u8;
                let mut day = 0u32;
                let mut edits = 0u16;
                let mut dim = 0u8;
                let buf = unsafe { &mut BUF[..] };
                if let Ok(len) = c.read(list[i].name(), buf) {
                    let len = upgrade_old(slot, len.min(buf.len()));
                    let buf = unsafe { &mut BUF[..] };
                    if readable_seq(len).is_some() {
                        let ver = get_u16(buf, 4);
                        if len >= OFF_NAME + NAME_BYTES {
                            name.copy_from_slice(&buf[OFF_NAME..OFF_NAME + NAME_BYTES]);
                            name = clean_name(name);
                        }
                        let l = layout(ver);
                        if len >= l.counts + 4 {
                            edits = get_u16(buf, l.counts + 2);
                        }
                        if len > 6 {
                            dim = buf[6].min(crate::world::DIM_VOID);
                        }
                        if len >= OFF_WORLD + 16 {
                            day = get_i32(buf, OFF_WORLD + 12) as u32;
                        }
                        if len > OFF_FLAGS {
                            flags = buf[OFF_FLAGS] & crate::mode::FLAG_MASK;
                        }
                    }
                }
                out.entries[out.count] = WorldEntry {
                    slot,
                    blocks: list[i].blocks,
                    name,
                    flags,
                    day,
                    edits,
                    dim,
                };
                out.count += 1;
            }
        }
        i += 1;
    }
    out.free = psx_mc::DATA_BLOCKS.saturating_sub(used);
    unsafe { OLD_WORLD = false };
    out
}

/// One hidden demo file on the card.
#[derive(Copy, Clone)]
pub struct DemoEntry {
    pub slot: u8,
    pub blocks: u8,
    pub name: [u8; NAME_BYTES],
    pub frames: u32,
    pub sim_ticks: u32,
    pub valid: bool,
}

/// All recorder demo files the card directory lists, plus free blocks.
pub const DEMO_CAP: usize = 15;
pub struct Demos {
    pub card: bool,
    pub count: usize,
    pub entries: [DemoEntry; DEMO_CAP],
    pub free: usize,
}

#[inline(never)]
#[optimize(size)]
pub fn demos() -> Demos {
    let mut out = Demos {
        card: false,
        count: 0,
        entries: [DemoEntry {
            slot: 0,
            blocks: 0,
            name: *b"BAD DEMO",
            frames: 0,
            sim_ticks: 0,
            valid: false,
        }; DEMO_CAP],
        free: 0,
    };
    let mut c = card();
    match c.is_formatted() {
        Ok(true) => {}
        _ => return out,
    }
    out.card = true;
    let mut list = [EMPTY_ENTRY; psx_mc::DATA_BLOCKS];
    let Ok(n) = c.list(&mut list) else {
        out.card = false;
        return out;
    };
    let mut used = 0usize;
    let mut i = 0;
    while i < n {
        used += list[i].blocks as usize;
        if let Some(slot) = demo_slot_of(list[i].name()) {
            if out.count < DEMO_CAP {
                let mut entry = DemoEntry {
                    slot,
                    blocks: list[i].blocks,
                    name: *b"BAD DEMO",
                    frames: 0,
                    sim_ticks: 0,
                    valid: false,
                };
                let buf = unsafe { &mut BUF[..] };
                if let Ok(len) = c.read(list[i].name(), buf) {
                    let len = len.min(buf.len());
                    if let Some(h) = crate::demo::parse_file(&buf[..len]) {
                        let at = crate::demo::HEADER_LEN
                            + h.input_len as usize
                            + h.sim_len as usize
                            + h.audio_len as usize;
                        let snap_end = at + h.snapshot_len as usize;
                        if h.slot == slot
                            && snap_end <= len
                            && payload_valid(&buf[at..snap_end])
                        {
                            entry.name = h.world_name;
                            entry.frames = h.frame_count;
                            entry.sim_ticks = h.sim_ticks;
                            entry.valid = true;
                        }
                    }
                }
                out.entries[out.count] = entry;
                out.count += 1;
            }
        }
        i += 1;
    }
    out.free = psx_mc::DATA_BLOCKS.saturating_sub(used);
    out
}

/// Delete one hidden demo file from the card.
#[inline(never)]
#[optimize(size)]
pub fn delete_demo(slot: u8) -> bool {
    if crate::demo_run::playing() || slot as usize >= MAX_DEMO_SLOTS {
        return false;
    }
    let mut c = card();
    match c.is_formatted() {
        Ok(true) => {}
        _ => return false,
    }
    let name = demo_name(slot);
    c.delete(demo_name_str(&name)).is_ok()
}

/// Delete one saved world from the card.
#[inline(never)]
#[optimize(size)]
pub fn delete_world(slot: u8) -> bool {
    if crate::demo_run::playing() {
        return false;
    }
    let mut c = card();
    match c.is_formatted() {
        Ok(true) => {}
        _ => return false,
    }
    let name = world_name(slot);
    c.delete(world_name_str(&name)).is_ok()
}

/// Statics for a copy in progress, sharing the save job and its staged writer.
static mut JOB_COPY: bool = false;
static mut COPY_DONE: bool = false;

/// Start copying a saved world into the first free slot. Returns None when
/// the card job has started, otherwise the message for the refusal. The source
/// save is only read, never modified. Split-region experimental worlds are
/// refused because their region files share global names.
#[inline(never)]
#[optimize(size)]
pub fn copy_world(slot: u8) -> Option<&'static str> {
    if crate::demo_run::playing() || busy() {
        return Some("COPY FAILED");
    }
    let src = world_name(slot);
    let buf = unsafe { &mut BUF[..] };
    let len = match card().read(world_name_str(&src), buf) {
        Ok(len) if len <= MAX_PAYLOAD => len,
        Err(McError::NoCard) => return Some("NO MEMORY CARD IN SLOT 1"),
        _ => return Some("COPY FAILED"),
    };
    if !payload_valid(&buf[..len]) {
        return Some("COPY FAILED");
    }
    if len >= OFF_REGION + REGION_BYTES && buf[OFF_REGION] > 1 {
        return Some("SPLIT WORLD");
    }
    unsafe {
        PAYLOAD = len;
        JOB_COPY = true;
        COPY_DONE = false;
        WRONG_CARD = false;
        WRITING = false;
        FORMAT_OK = false;
        JOB.begin();
    }
    None
}

/// One frame of a copy in progress. Some("") when it copied, Some(message)
/// when it failed, None while still running.
#[optimize(size)]
pub fn copy_poll() -> Option<&'static str> {
    let out = pump();
    unsafe {
        if COPY_DONE {
            COPY_DONE = false;
            return Some("");
        }
        match out {
            None => None,
            Some(Outcome::Full) => Some("MEMORY CARD FULL"),
            Some(Outcome::NoCard) | Some(Outcome::Removed) => Some("NO MEMORY CARD IN SLOT 1"),
            Some(_) => Some("COPY FAILED"),
        }
    }
}

#[inline(never)]
#[optimize(size)]
pub fn space(settings_file: &str) -> Space {
    let mut out = Space {
        card: true,
        other: 0,
        settings: 0,
        world: 0,
        demos: 0,
    };
    let mut c = card();
    match c.is_formatted() {
        Err(_) => {
            out.card = false;
            return out;
        }
        // The first save formats it.
        Ok(false) => return out,
        Ok(true) => {}
    }
    let mut list = [EMPTY_ENTRY; psx_mc::DATA_BLOCKS];
    let Ok(n) = c.list(&mut list) else {
        out.card = false;
        return out;
    };
    for e in &list[..n] {
        let blocks = e.blocks as usize;
        if e.name() == settings_file {
            out.settings += blocks;
        } else if is_world_file(e.name().as_bytes()) {
            out.world += blocks;
        } else if is_demo_file(e.name().as_bytes()) {
            out.demos += blocks;
        } else {
            out.other += blocks;
        }
    }
    out
}

const EMPTY_ENTRY: psx_mc::Entry = psx_mc::Entry {
    name: [0; psx_mc::MAX_NAME_LEN + 1],
    name_len: 0,
    blocks: 0,
};

/// Where a supported layout version keeps its sections. v23 and v24 share
/// the same packed header; v25 introduces the slot inventory/chest records
/// and v26 keeps that layout with the sloped-rail palette states.
#[derive(Copy, Clone)]
struct Layout {
    counts: usize,
    hdr: usize,
    /// Where x,y,z end in a container record (8 since v4).
    pos: usize,
    /// v25/v26 real slot inventory and 27-slot chests.
    slots: bool,
}

const fn layout(version: u16) -> Layout {
    let counts = OFF_EXTRA
        + 8     // extras
        + 8     // hunger
        + 24    // durability
        + WORLD_BYTES
        + WEATHER_BYTES
        + EQUIP_BYTES
        + REGION_BYTES
        + NAME_BYTES
        + 1;    // flags
    Layout {
        counts,
        hdr: counts + 4,
        pos: 8,
        slots: version >= 25,
    }
}

const OFF_WORLD: usize = OFF_EXTRA + 40;
const OFF_WOLVES: usize = OFF_WORLD + 20;
const WOLF_REC: usize = 16;
const WORLD_BYTES: usize = 20 + crate::mob::TAMED_CAP * WOLF_REC;
const OFF_WEATHER: usize = OFF_WORLD + WORLD_BYTES;
const WEATHER_BYTES: usize = 20;
const OFF_EQUIP: usize = OFF_WEATHER + WEATHER_BYTES;
const EQUIP_BYTES: usize = 24;
const OFF_REGION: usize = OFF_EQUIP + EQUIP_BYTES;
const REGION_BYTES: usize = 8;
const OFF_NAME: usize = OFF_REGION + REGION_BYTES;
/// Version 18: mode flags (bit 0 creative, bit 1 flat, bit 2 peaceful,
/// bit 3 Sky Islands, bit 4 time-of-day lock, bit 5 materialised creative
/// demo inventory).
const OFF_FLAGS: usize = OFF_NAME + NAME_BYTES;

/// What a save says about the world itself, for the caller to rebuild it.
pub struct WorldMeta {
    /// The NEW WORLD seed (0 = the default world).
    pub seed: i32,
    /// Respawn column; None (the world spawn) for saves before version 10.
    pub respawn: Option<(i32, i32)>,
    /// Day clock; 0 (sunrise, as a new world starts) before version 10.
    pub day: u32,
    /// Weather; None (clear) before version 11.
    pub weather: Option<crate::weather::Saved>,
    /// Version 18 mode flags; 0 (survival, normal terrain, normal difficulty)
    /// before. New bits (3 Sky Islands, 4 time lock, 5 materialised creative
    /// demo inventory) are masked on load.
    pub flags: u8,
}

impl WorldMeta {
    /// What a save that predates a field gets for it: the default world at
    /// its spawn point at sunrise in clear weather, which is what Java gives
    /// a level.dat missing SpawnX/Z, DayTime and the weather tags.
    const DEFAULT: WorldMeta = WorldMeta {
        seed: 0,
        respawn: None,
        day: 0,
        weather: None,
        flags: 0,
    };
}

/// An id read off the card, kept inside the item tables: a corrupt byte used
/// to index INV out of range and hang the game.
#[inline]
#[optimize(size)]
fn kind(b: u8) -> u8 {
    if (b as usize) < BLOCK_KINDS {
        b
    } else {
        AIR
    }
}

const CUR: Layout = layout(VERSION);
/// x y z i16 (and, from version 4, dimension u8 + pad), then every kind's
/// count as u16. Stored whole rather than sparse: it keeps the buffer bound
/// simple, and 16 full chests still fit two blocks.
const fn chest_rec(l: Layout) -> usize {
    l.pos + BLOCK_KINDS * 2
}
const CHEST_BITS: usize = BLOCK_KINDS / 8;

/// The length of the chest record at `at`, or None if the file ends inside it.
#[inline(never)]
#[optimize(size)]
fn chest_len(buf: &[u8], at: usize, l: Layout) -> Option<usize> {
    let len = if l.slots {
        l.pos + CHEST_SLOTS_BYTES
    } else {
        let bits = buf.get(at + l.pos..at + l.pos + CHEST_BITS)?;
        let held: u32 = bits.iter().map(|b| b.count_ones()).sum();
        l.pos + CHEST_BITS + held as usize * 2
    };
    (at + len <= buf.len()).then_some(len)
}
/// Position as above, then input u8, output u8, input count, fuel, output
/// count, progress u16.
const fn furn_rec(l: Layout) -> usize {
    l.pos + 10
}
// Slot chests are fixed 116-byte records (position + 27 stacks); the v24
// compatibility window can still read a 16-chest packed save of up to 280 B
// each. Budget the larger of the two so doubling MAX_CHESTS does not grow BUF
// or the card-job queue while old saves still fit.
const LEGACY_MAX_CHESTS: usize = 16;
const SLOT_CHEST_BYTES: usize =
    MAX_CHESTS * (CUR.pos + CHEST_SLOTS_BYTES);
const LEGACY_CHEST_BYTES: usize =
    LEGACY_MAX_CHESTS * (chest_rec(CUR) + CHEST_BITS);
const MAX_PAYLOAD: usize =
    CUR.hdr
        + if SLOT_CHEST_BYTES > LEGACY_CHEST_BYTES {
            SLOT_CHEST_BYTES
        } else {
            LEGACY_CHEST_BYTES
        }
        + MAX_FURNACES * furn_rec(CUR)
        + crate::edits::CARD_MAX
        + crate::sign::SAVE_MAX;

// Serialization scratch (BSS, not stack: the payload is ~12.5 KiB at most).
static mut BUF: [u8; MAX_PAYLOAD + REGION_HDR] = [0; MAX_PAYLOAD + REGION_HDR];

/// Use one card type for worlds and settings so the guest links one filesystem reader.
pub(super) fn card() -> Card<HardwareCard> {
    Card::new(HardwareCard::new(Slot::One))
}

#[inline]
#[optimize(size)]
fn put_i32(b: &mut [u8], o: usize, v: i32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes());
}
#[inline]
#[optimize(size)]
fn put_u16(b: &mut [u8], o: usize, v: u16) {
    b[o..o + 2].copy_from_slice(&v.to_le_bytes());
}
#[inline]
#[optimize(size)]
fn put_i16(b: &mut [u8], o: usize, v: i16) {
    b[o..o + 2].copy_from_slice(&v.to_le_bytes());
}

/// What the card holds for the title screen's LOAD WORLD row.
#[derive(Copy, Clone, PartialEq, Eq)]
pub enum Probe {
    /// A save file is on the card (one that may still not read back).
    Save,
    /// No card answers in slot 1.
    NoCard,
    /// A card, formatted or not, with none of this game's world files.
    NoSave,
}

/// Look at the card's directory for a world file, reading none of it: the
/// title screen decides from this whether LOAD WORLD can be chosen.
#[inline(never)]
#[optimize(size)] // card I/O dominates; keep the bytes
pub fn probe() -> Probe {
    let mut c = card();
    match c.is_formatted() {
        Err(_) => return Probe::NoCard,
        Ok(false) => return Probe::NoSave,
        Ok(true) => {}
    }
    let mut list = [psx_mc::Entry {
        name: [0; psx_mc::MAX_NAME_LEN + 1],
        name_len: 0,
        blocks: 0,
    }; psx_mc::DATA_BLOCKS];
    let n = match c.list(&mut list) {
        Ok(n) => n,
        Err(McError::NoCard) => return Probe::NoCard,
        Err(_) => return Probe::NoSave,
    };
    let mut i = 0;
    while i < n {
        if world_slot_of(list[i].name()).is_some() {
            return Probe::Save;
        }
        i += 1;
    }
    Probe::NoSave
}

/// Lay player, inventory, hotbar, world, weather, chests, furnaces and edit
/// deltas into any slice as one save payload; returns its length.
#[inline(never)]
#[optimize(size)] // card I/O dominates; keep the bytes
pub(crate) fn serialize_into(buf: &mut [u8], p: &Player, day: u32) -> usize {
    // Coalesce fragmented edits (AIR leaf decay and remodelled blocks) before
    // the save snapshot packs the table.
    unsafe { EDITS.compact_blocks() };
    buf[..4].copy_from_slice(&MAGIC);
    put_u16(buf, 4, VERSION);
    buf[6] = crate::world::dimension();
    // Bit 1 marked a world the cheats had touched (0.2.1 to 0.3.0); Java keeps
    // no such mark, so it is written 0 and ignored.
    buf[7] = crate::mob::dragon_slain() as u8;
    put_i32(buf, 8, p.x);
    put_i32(buf, 12, p.y);
    put_i32(buf, 16, p.z);
    put_u16(buf, 20, p.yaw);
    buf[22] = 0;
    buf[23] = 0;
    put_i32(buf, 24, p.health);
    put_i32(buf, 28, p.food);
    buf[32] = 0;
    buf[33] = p.efficiency;
    put_i32(buf, 34, p.xp);
    buf[38] = 0;
    buf[39] = 0;
    buf[40] = 0;
    unsafe {
        let write_inv = STOCK;
        buf[OFF_HOTBAR_SEL] = write_inv.selected;
        buf[OFF_HOTBAR..OFF_INV].fill(0);
        let _ = inventory::write_player_slots(&write_inv, &mut buf[OFF_INV..]);
        buf[OFF_INV + PLAYER_SLOTS_BYTES..OFF_EXTRA].fill(0);
    }
    buf[OFF_EXTRA] = p.sharpness;
    buf[OFF_EXTRA + 1] = p.protection;
    put_u16(buf, OFF_EXTRA + 2, 0);
    put_i32(buf, OFF_EXTRA + 4, p.food_items);
    put_i32(buf, OFF_EXTRA + 8, p.saturation);
    put_i32(buf, OFF_EXTRA + 12, p.exhaustion);
    // v25/v26 carry durability on the slot stacks; the legacy durability block
    // stays reserved as zeroes so the later header offsets do not move.
    let mut k = 0;
    while k < 4 {
        put_u16(buf, OFF_EXTRA + 16 + k * 2, 0);
        put_u16(buf, OFF_EXTRA + 24 + k * 2, 0);
        k += 1;
    }
    k = 0;
    while k < 3 {
        put_u16(buf, OFF_EXTRA + 32 + k * 2, 0);
        k += 1;
    }
    put_u16(buf, OFF_EXTRA + 38, 0);
    put_i32(buf, OFF_WORLD, crate::world::seed_extra());
    unsafe {
        put_i32(buf, OFF_WORLD + 4, crate::RESPAWN_BX);
        put_i32(buf, OFF_WORLD + 8, crate::RESPAWN_BZ);
    }
    put_i32(buf, OFF_WORLD + 12, day as i32);
    let mut wolves = [crate::mob::NO_PARKED; crate::mob::TAMED_CAP];
    let nw = crate::mob::tamed_list(&mut wolves);
    buf[OFF_WORLD + 16] = nw as u8;
    buf[OFF_WORLD + 17..OFF_WORLD + 20].fill(0);
    let mut w = 0;
    while w < crate::mob::TAMED_CAP {
        let o = OFF_WOLVES + w * WOLF_REC;
        let r = wolves[w];
        buf[o] = r.dim;
        buf[o + 1] = r.sit as u8;
        put_i16(buf, o + 2, r.hp);
        put_i32(buf, o + 4, r.x);
        put_i32(buf, o + 8, r.y);
        put_i32(buf, o + 12, r.z);
        w += 1;
    }
    let ws = crate::weather::saved();
    buf[OFF_WEATHER] = ws.raining as u8 | (ws.thundering as u8) << 1;
    buf[OFF_WEATHER + 1..OFF_WEATHER + 4].fill(0);
    put_i32(buf, OFF_WEATHER + 4, ws.rain_t as i32);
    put_i32(buf, OFF_WEATHER + 8, ws.thunder_t as i32);
    put_i32(buf, OFF_WEATHER + 12, ws.clear_t as i32);
    put_i32(
        buf,
        OFF_WEATHER + 16,
        unsafe { SAVE_SEQ }.wrapping_add(1) as i32,
    );
    // The v25/v26 equipment lives in the slot section; keep the old equip block
    // reserved/zeroed.
    buf[OFF_EQUIP..OFF_EQUIP + EQUIP_BYTES].fill(0);

    unsafe {
        buf[OFF_REGION] = REGIONS;
        buf[OFF_REGION + 1] = REGION;
        buf[OFF_REGION + 2..OFF_REGION + 2 + FILES].copy_from_slice(&*core::ptr::addr_of!(TABLE));
        buf[OFF_NAME..OFF_NAME + NAME_BYTES].copy_from_slice(&*core::ptr::addr_of!(CUR_NAME));
    }
    buf[OFF_FLAGS] = crate::mode::flags();

    let mut off = CUR.hdr;
    let mut chests = 0u8;
    let mut i = 0;
    while i < MAX_CHESTS {
        unsafe {
            if CHEST_USED[i] {
                put_i16(buf, off, CHEST_X[i] as i16);
                put_i16(buf, off + 2, CHEST_Y[i] as i16);
                put_i16(buf, off + 4, CHEST_Z[i] as i16);
                buf[off + 6] = CHEST_D[i];
                buf[off + 7] = 0;
                let slots = CHEST_INV[i];
                let _ = inventory::write_chest_slots(&slots, &mut buf[off + CUR.pos..]);
                off += CUR.pos + CHEST_SLOTS_BYTES;
                chests += 1;
            }
        }
        i += 1;
    }
    let mut furnaces = 0u8;
    let mut i = 0;
    while i < MAX_FURNACES {
        unsafe {
            if FURN_USED[i] {
                put_i16(buf, off, FURN_X[i] as i16);
                put_i16(buf, off + 2, FURN_Y[i] as i16);
                put_i16(buf, off + 4, FURN_Z[i] as i16);
                buf[off + 6] = FURN_D[i];
                // Reserved pad byte now carries the fuel item (0 in older
                // saves reads back as coal); the record size/layout is unchanged.
                buf[off + 7] = FURN_FUEL_KIND[i];
                let o = off + CUR.pos;
                buf[o] = FURN_IN[i];
                buf[o + 1] = FURN_OUT[i];
                put_u16(buf, o + 2, FURN_IN_N[i]);
                put_u16(buf, o + 4, FURN_FUEL[i]);
                put_u16(buf, o + 6, FURN_OUT_N[i]);
                put_u16(buf, o + 8, FURN_PROG[i]);
                off += furn_rec(CUR);
                furnaces += 1;
            }
        }
        i += 1;
    }
    let n = crate::edit_count().min(MAX_EDITS);
    buf[CUR.counts] = chests;
    buf[CUR.counts + 1] = furnaces;
    put_u16(buf, CUR.counts + 2, n as u16);
    // A world of regions keeps its edits in their own files.
    if unsafe { REGIONS } < 2 {
        off += unsafe { EDITS.write_packed(&mut buf[off..]) };
    } else {
        put_u16(buf, off, 0);
        off += 2;
    }
    off += crate::sign::save(&mut buf[off..]);
    off += crate::vehicle::save(&mut buf[off..]);

    off
}

/// Lay the current world out in BUF as one save payload; returns its length.
#[inline(never)]
#[optimize(size)] // card I/O dominates; keep the bytes
fn serialize(p: &Player, day: u32) -> usize {
    let buf = unsafe { &mut *core::ptr::addr_of_mut!(BUF) };
    serialize_into(buf, p, day)
}

/// Demo recording's full starting snapshot lives in the idle card-job scratch
/// (`JOB`), not in BUF: the input stream and final assembled file use BUF.
/// The first 32 bytes of `CardJob` (its idle phase/cursor fields) stay
/// untouched so `save::busy()` remains false while recording; the job is
/// reset with `reset_demo_scratch` before any card write starts.
const JOB_SCRATCH_GUARD: usize = 32;
const _: () = assert!(
    core::mem::size_of::<CardJob<JOB_FRAMES>>() >= MAX_PAYLOAD + JOB_SCRATCH_GUARD
);

#[inline(never)]
#[optimize(size)]
pub(crate) fn demo_snapshot_scratch() -> &'static mut [u8] {
    unsafe {
        let p = core::ptr::addr_of_mut!(JOB) as *mut u8;
        let total = core::mem::size_of::<CardJob<JOB_FRAMES>>();
        core::slice::from_raw_parts_mut(p.add(JOB_SCRATCH_GUARD), total - JOB_SCRATCH_GUARD)
    }
}

/// Zero the whole card job in place. Assigning `JOB = CardJob::new()` made
/// LLVM build the ~45 KB value on the 32 KB PS1 stack first (crashing after
/// cancelling the record-demo prompt); write the all-zero idle job directly.
#[inline(never)]
#[optimize(size)]
fn clear_job() {
    unsafe {
        let p = core::ptr::addr_of_mut!(JOB) as *mut u8;
        core::ptr::write_bytes(p, 0, core::mem::size_of::<CardJob<JOB_FRAMES>>());
    }
}

#[inline(never)]
#[optimize(size)]
pub(crate) fn reset_demo_scratch() {
    clear_job();
}

#[inline(never)]
#[optimize(size)]
pub(crate) fn card_buf() -> &'static mut [u8] {
    unsafe { &mut *core::ptr::addr_of_mut!(BUF) }
}

// ---- Saving without stopping the frame ------------------------------------
//
// A card frame write is about 4 ms of transfer and then the time the card
// needs to commit it, and a save is tens of frames: written in one call,
// 0.3.0 held the screen still for 44 vblanks on a fresh world and a few
// seconds on a big one. So the save runs as a psx-mc CardJob: it reads the
// card's directory a frame per game frame, then `plan` runs the format, write
// and delete against the staged copy in RAM, then one planned frame goes to
// the card per game frame, with the commit waits counted in vblanks (not
// spun) between them. The memory-card saving screen (the loading cube and
// warning box) draws and animates its progress bar throughout.

/// A format leaves no old entries to delete. On an already formatted
/// card the same allowance covers every old directory entry, even if
/// a previous interruption left both names present.
const _: () = assert!(FORMAT_FRAMES >= psx_mc::DATA_BLOCKS);
const JOB_FRAMES: usize = FORMAT_FRAMES + queue_frames(MAX_PAYLOAD) + 4;

static mut JOB: CardJob<JOB_FRAMES> = CardJob::new();
static mut PAYLOAD: usize = 0;
/// The job is writing the assembled demo file in BUF, not a world save.
static mut JOB_DEMO: bool = false;
/// Demo slot picked by the current write plan (0xFF = none yet).
static mut DEMO_SLOT: u8 = 0xFF;
/// Slot of the demo just written, for the caller's result UI.
static mut DEMO_SAVED_SLOT: u8 = 0xFF;
/// The plan is made and its frames are going to the card: a card that stops
/// answering now was pulled mid-save, not missing.
static mut WRITING: bool = false;
/// The save counter of the newest save this session wrote or loaded.
static mut SAVE_SEQ: u32 = 0;
/// The world slot this session's save lives in (0..98), once loaded, saved,
/// or picked from a free slot when a new world is first saved.
static mut CUR_SLOT: Option<u8> = None;
/// The payload being read is a 0.4.5 world (version 13), its edits unsorted.
static mut OLD_WORLD: bool = false;
static mut TARGET: u8 = 0;
/// A blank-card prompt is waiting for the next press on this save row.
static mut FORMAT_OK: bool = false;

pub(super) fn cancel_format() {
    unsafe { FORMAT_OK = false };
}

/// What a finished save reports.
pub enum Outcome {
    Saved,
    /// The card has no directory: the next save, asked again, formats it.
    NeedFormat,
    CardChanged,
    NoCard,
    Full,
    /// The card does not hold this world's other regions.
    WrongCard,
    Removed,
    Failed,
    /// One demo file was written (never touches world slots/save counter).
    DemoSaved,
}

/// Slot of the demo file written by the last demo job, if any.
pub(crate) fn demo_saved_slot() -> Option<u8> {
    unsafe {
        if DEMO_SAVED_SLOT == 0xFF {
            None
        } else {
            Some(DEMO_SAVED_SLOT)
        }
    }
}

/// Start writing the assembled demo in `BUF[..payload_len]` to the first free
/// demo slot behind a CardJob. Caller must have copied the snapshot out of
/// the JOB scratch already; JOB is reset for the card job here.
#[inline(never)]
#[optimize(size)]
pub(crate) fn begin_demo_write(payload_len: usize) -> bool {
    if busy() || crate::demo_run::playing() {
        return false;
    }
    unsafe {
        PAYLOAD = payload_len;
        JOB_DEMO = true;
        DEMO_SLOT = 0xFF;
        DEMO_SAVED_SLOT = 0xFF;
        NEXT = TABLE;
        REGION_LEN = 0;
        WRONG_CARD = false;
        WRITING = false;
        FORMAT_OK = false;
        clear_job();
        JOB.begin();
    }
    true
}

/// Start a save: lay the payload out now (it is a snapshot; the world may
/// change while it is written) and begin reading the card's directory.
#[optimize(size)]
pub fn begin(p: &Player, day: u32) {
    if crate::demo_run::playing() {
        return;
    }
    start(p, day, true);
}

/// Save the player, chests and furnaces alone: on arriving in a region, whose
/// file on the card is already what is in memory.
#[optimize(size)]
pub fn begin_arrival(p: &Player, day: u32) {
    if crate::demo_run::playing() {
        return;
    }
    start(p, day, false);
}

#[inline(never)]
#[optimize(size)]
fn start(p: &Player, day: u32, with_region: bool) {
    unsafe {
        JOB_DEMO = false;
        DEMO_SLOT = 0xFF;
        DEMO_SAVED_SLOT = 0xFF;
        PAYLOAD = serialize(p, day);
        NEXT = TABLE;
        REGION_LEN = 0;
        if REGIONS > 1 && with_region {
            let r = file_of(crate::world::dimension());
            let buf = &mut BUF[PAYLOAD..];
            buf[..4].copy_from_slice(&REGION_MAGIC);
            buf[4..8].copy_from_slice(&[r as u8, 0, 0, 0]);
            put_i32(buf, 8, crate::world::seed_extra());
            REGION_LEN = REGION_HDR + EDITS.write_packed(&mut buf[REGION_HDR..]);
            // Keep the file's current name/slot and replace it in place; only
            // a file never saved before takes the first slot.
            NEXT[r] = if TABLE[r] == 0 { 1 } else { TABLE[r] };
            BUF[OFF_REGION + 2 + r] = NEXT[r];
        }
        WRONG_CARD = false;
        WRITING = false;
        JOB.begin();
    }
}

/// Are these the bytes of a whole region file of this world?
#[inline(never)]
#[optimize(size)]
fn check_region(buf: &[u8], region: u8) -> bool {
    buf.len() >= REGION_HDR
        && buf[..4] == REGION_MAGIC
        && buf[4] == region
        && get_i32(buf, 8) == crate::world::seed_extra()
        && crate::edits::Edits::validate_packed(&buf[REGION_HDR..]).is_some()
}

/// Replace the edits with a checked region file's.
#[inline(never)]
#[optimize(size)]
fn read_region(buf: &[u8]) {
    unsafe {
        EDITS.clear();
        if EDITS.read_packed_direct(&buf[REGION_HDR..], bstate::migrate).is_none() {
            EDITS.clear();
        } else {
            EDITS.compact_blocks();
        }
    }
    note_torches();
}

/// Swap into memory the edits of `dim` in region `region`; none if that file
/// was never saved. False, changing nothing, if the card will not give them.
#[inline(never)]
#[optimize(size)]
pub fn load_edits(dim: u8, region: u8) -> bool {
    let file = if dim == crate::world::DIM_OVERWORLD {
        region as usize
    } else {
        FILE_INFERNO + dim as usize - 1
    };
    let slot = unsafe { TABLE[file] };
    if slot == 0 {
        unsafe { EDITS.clear() };
        limit_store(unsafe { REGIONS }, file);
        crate::torch_forget();
        return true;
    }
    let buf = unsafe { &mut BUF[..] };
    let Ok(len) = card().read(REGION_NAMES[file][slot as usize - 1], buf) else {
        return false;
    };
    let len = len.min(buf.len());
    if !check_region(&buf[..len], file as u8) {
        return false;
    }
    limit_store(unsafe { REGIONS }, file);
    read_region(&buf[..len]);
    true
}

#[optimize(size)]
pub fn busy() -> bool {
    unsafe { JOB.is_busy() }
}

/// Progress of the save in progress, 0..=256.
#[optimize(size)]
pub fn progress() -> i32 {
    unsafe { JOB.progress_q8() as i32 }
}

#[inline(never)]
#[optimize(size)]
fn fail(o: Outcome) -> Option<Outcome> {
    unsafe {
        let demo = JOB_DEMO;
        let was_writing = WRITING;
        let slot = DEMO_SLOT;
        JOB.abort();
        WRITING = false;
        JOB_DEMO = false;
        JOB_COPY = false;
        COPY_DONE = false;
        DEMO_SLOT = 0xFF;
        // A partial demo file is never left behind on a card that is still
        // answering; the demos menu also ignores/cleans invalid leftovers.
        if demo && was_writing && slot != 0xFF {
            let name = demo_name(slot);
            let _ = card().delete(demo_name_str(&name));
        }
        // Removal or any other error replaces the format prompt too.
        FORMAT_OK = matches!(o, Outcome::NeedFormat) && !demo;
    }
    Some(o)
}

/// One step of the save, once a game frame: at most one card frame read or
/// written. Some(outcome) when it has finished. On the PC host the whole
/// card job drains in this one call (fast host card storage, no per-frame
/// flash-settle wait); PS1 keeps the one-card-frame-per-game-frame pacing.
#[inline(never)]
#[optimize(size)] // card I/O dominates; keep the bytes
pub fn pump() -> Option<Outcome> {
    let job = unsafe { &mut *core::ptr::addr_of_mut!(JOB) };
    let mut card = HardwareCard::new(Slot::One);
    let mut now = psx_rt::interrupts::vblank_count();
    #[cfg(not(target_arch = "mips"))]
    let fast = psx_io::ui::fast_card();
    #[cfg(target_arch = "mips")]
    let fast = false;
    let mut guard = 0u32;
    loop {
        match job.step(&mut card, now) {
            Ok(Step::NeedsPlan) => match job.plan(plan) {
                Ok(()) => {
                    unsafe { WRITING = true };
                }
                Err(McError::NoSpace) => return fail(Outcome::Full),
                Err(_) if unsafe { WRONG_CARD } => return fail(Outcome::WrongCard),
                Err(McError::NotFormatted) => return fail(Outcome::NeedFormat),
                Err(McError::Exists) if unsafe { FORMAT_OK } => return fail(Outcome::CardChanged),
                Err(_) => return fail(Outcome::Failed),
            },
            Ok(Step::Done) => unsafe {
                WRITING = false;
                FORMAT_OK = false;
                if JOB_COPY {
                    JOB_COPY = false;
                    COPY_DONE = true;
                    return None;
                }
                if JOB_DEMO {
                    JOB_DEMO = false;
                    DEMO_SAVED_SLOT = DEMO_SLOT;
                    DEMO_SLOT = 0xFF;
                    return Some(Outcome::DemoSaved);
                }
                SAVE_SEQ = SAVE_SEQ.wrapping_add(1);
                CUR_SLOT = Some(TARGET);
                TABLE = NEXT;
                OWNED = true;
                return Some(Outcome::Saved);
            },
            Ok(_) => {
                #[cfg(feature = "save-pull")]
                {
                    static mut PULLED: bool = false;
                    if unsafe { WRITING && !PULLED && job.progress_q8() > 40 } {
                        unsafe { PULLED = true };
                        return fail(Outcome::Removed);
                    }
                }
            }
            Err(McError::NoCard) if unsafe { WRITING } => return fail(Outcome::Removed),
            Err(McError::NoCard) => return fail(Outcome::NoCard),
            Err(_) => return fail(Outcome::Failed),
        }
        if !fast {
            return None;
        }
        guard += 1;
        if guard > 100_000 {
            return fail(Outcome::Failed);
        }
        // Advance the synthetic card clock past the flash commit wait so the
        // job immediately proceeds to the next queued frame.
        now = now.wrapping_add(psx_mc::SETTLE_VBLANKS.max(1));
    }
}

#[optimize(size)]
fn listed_blocks(list: &[psx_mc::Entry; psx_mc::DATA_BLOCKS], n: usize, name: &str) -> usize {
    let mut i = 0;
    while i < n {
        if list[i].name() == name {
            return list[i].blocks as usize;
        }
        i += 1;
    }
    0
}

#[optimize(size)]
fn listed_name(list: &[psx_mc::Entry; psx_mc::DATA_BLOCKS], n: usize, slot: u8) -> bool {
    let name = world_name(slot);
    listed_blocks(list, n, world_name_str(&name)) != 0
}

#[optimize(size)]
fn listed_region(list: &[psx_mc::Entry; psx_mc::DATA_BLOCKS], n: usize, file: usize, s: usize) -> bool {
    listed_blocks(list, n, REGION_NAMES[file][s]) != 0
}

/// Keep the previous save until the alternate copy is complete. The SDK
/// needs fresh blocks even for same-name replacement. Report NoSpace
/// without retrying or freeing the player's only copy.
#[inline(never)]
#[optimize(size)]
fn plan(card: &mut Card<Staged<'_, JOB_FRAMES>>) -> psx_mc::Result<()> {
    if unsafe { JOB_DEMO } {
        return plan_demo(card);
    }
    let copy = unsafe { JOB_COPY };
    crate::settings_menu::prepare_card(card, if copy { false } else { unsafe { FORMAT_OK } })?;
    let mut list = [EMPTY_ENTRY; psx_mc::DATA_BLOCKS];
    let n = card.list(&mut list)?;
    let mut used = 0;
    for e in &list[..n] {
        used += e.blocks as usize;
    }
    let (regions, table, next, owned) = unsafe { (REGIONS, TABLE, NEXT, OWNED) };
    let region = file_of(crate::world::dimension());
    let main = unsafe { &BUF[..PAYLOAD] };
    let part: &[u8] = if copy { &[] } else { unsafe { &BUF[PAYLOAD..PAYLOAD + REGION_LEN] } };
    // Saving a world onto a card that lacks its other regions would lose them.
    if !copy && owned && regions > 1 {
        for r in 0..FILES {
            let rewritten = r == region && !part.is_empty();
            if !rewritten
                && table[r] != 0
                && !listed_region(&list, n, r, table[r] as usize - 1)
            {
                unsafe { WRONG_CARD = true };
                return Err(McError::NotFound);
            }
        }
    }
    let cur = if copy { None } else { unsafe { CUR_SLOT } };
    let target = match cur {
        Some(slot) => {
            if owned && !listed_name(&list, n, slot) {
                unsafe { WRONG_CARD = true };
                return Err(McError::NotFound);
            }
            slot
        }
        None => {
            // A new world takes the first free world slot; it never erases
            // another save just because the card is crowded.
            let mut slot = 0u8;
            let mut found = None;
            while (slot as usize) < MAX_WORLD_SLOTS {
                if !listed_name(&list, n, slot) {
                    found = Some(slot);
                    break;
                }
                slot += 1;
            }
            match found {
                Some(slot) => slot,
                None => return Err(McError::NoSpace),
            }
        }
    };
    let target_name = world_name(target);
    let target_name = world_name_str(&target_name);
    let blocks = |len: usize| (len + 256).div_ceil(8192);
    // Check before staging anything: replacing a world reuses its old chain,
    // so only the blocks beyond what each file already owns are new.
    let mut need = blocks(main.len()).saturating_sub(listed_blocks(&list, n, target_name));
    if !part.is_empty() {
        let s = next[region] as usize - 1;
        need += blocks(part.len()).saturating_sub(listed_blocks(&list, n, REGION_NAMES[region][s]));
    }
    if psx_mc::DATA_BLOCKS - used < need {
        return Err(McError::NoSpace);
    }
    // Free blocks first: with room for a whole fresh copy the old save stays
    // readable until the new one is complete, so a pulled card or a power cut
    // loses nothing. Only a card too full for that reuses the old blocks.
    let icon = crate::card_icon::grass_block();
    if !part.is_empty() {
        let s = next[region] as usize - 1;
        crate::card_icon::write_with_icon(card, REGION_NAMES[region][s], FILE_TITLE, part, &icon)?;
    }
    crate::card_icon::write_with_icon(card, target_name, FILE_TITLE, main, &icon)?;
    unsafe { TARGET = target };
    Ok(())
}

/// Demo write plan: first free demo slot, exact block preflight, one file,
/// and never a world file, slot table or save counter.
#[inline(never)]
#[optimize(size)]
fn plan_demo(card: &mut Card<Staged<'_, JOB_FRAMES>>) -> psx_mc::Result<()> {
    if !card.is_formatted()? {
        return Err(McError::NotFormatted);
    }
    let mut list = [EMPTY_ENTRY; psx_mc::DATA_BLOCKS];
    let n = card.list(&mut list)?;
    let mut used = 0usize;
    let mut i = 0;
    while i < n {
        used += list[i].blocks as usize;
        i += 1;
    }
    let mut target = None;
    let mut slot = 0u8;
    while (slot as usize) < MAX_DEMO_SLOTS {
        let name = demo_name(slot);
        if listed_blocks(&list, n, demo_name_str(&name)) == 0 {
            target = Some(slot);
            break;
        }
        slot += 1;
    }
    let Some(slot) = target else {
        return Err(McError::NoSpace);
    };
    let len = unsafe { PAYLOAD };
    if len > MAX_PAYLOAD || crate::demo::blocks_for_len(len) > psx_mc::DATA_BLOCKS - used {
        return Err(McError::NoSpace);
    }
    let buf = unsafe { &mut BUF[..len] };
    if !crate::demo::patch_slot(buf, slot) {
        return Err(McError::Protocol);
    }
    let icon = crate::card_icon::grass_block();
    let name = demo_name(slot);
    crate::card_icon::write_with_icon(card, demo_name_str(&name), DEMO_TITLE, buf, &icon)?;
    unsafe { DEMO_SLOT = slot };
    Ok(())
}

/// The save counter of a payload in BUF, if it is a save this build reads
/// (0 for versions before 11, which had none).
#[inline(never)]
#[optimize(size)] // card I/O dominates; keep the bytes
fn readable_seq(len: usize) -> Option<u32> {
    let buf = unsafe { &BUF[..len] };
    if len < 6 || buf[..4] != MAGIC || !(24..=VERSION).contains(&get_u16(buf, 4)) {
        return None;
    }
    let l = layout(get_u16(buf, 4));
    if len < l.hdr {
        return None;
    }
    Some(get_i32(buf, OFF_WEATHER + 16) as u32)
}

/// Whether a VOXS payload slice is a save this build can read, without
/// changing the live world or the edit store.
#[inline(never)]
#[optimize(size)]
pub(crate) fn payload_valid(buf: &[u8]) -> bool {
    let len = buf.len();
    if len < 6 || buf[..4] != MAGIC {
        return false;
    }
    let ver = get_u16(buf, 4);
    if !(24..=VERSION).contains(&ver) {
        return false;
    }
    let l = layout(ver);
    len >= l.hdr && check_contents(buf, l)
}

/// Prune a packed VOXS snapshot in place to edits whose bounding box touches
/// a kept chunk, moving the sign section and updating the header edit count.
/// Returns the new payload length; None leaves the caller to use the full
/// snapshot. Only the current packed format (v21+) is pruned.
#[inline(never)]
#[optimize(size)]
pub(crate) fn prune_payload_in_place(
    buf: &mut [u8],
    keep: impl FnMut(u8, i32, i32) -> bool,
) -> Option<usize> {
    let len = buf.len();
    if len < 6 || buf[..4] != MAGIC {
        return None;
    }
    let ver = get_u16(buf, 4);
    if !(24..=VERSION).contains(&ver) {
        return None;
    }
    let l = layout(ver);
    if len < l.hdr {
        return None;
    }
    let chests = buf[l.counts] as usize;
    let furnaces = buf[l.counts + 1] as usize;
    let mut at = l.hdr;
    let mut ci = 0;
    while ci < chests {
        at += chest_len(buf, at, l)?;
        ci += 1;
    }
    at += furnaces * furn_rec(l);
    let edit_off = at;
    let edit_len = crate::edits::Edits::validate_packed(&buf[edit_off..])?;
    let sign_off = edit_off + edit_len;
    let sign_len = crate::sign::validate(&buf[sign_off..])?;
    if sign_off > len || sign_off + sign_len > len {
        return None;
    }
    let tail_off = sign_off + sign_len;
    let tail_len = (len - tail_off).min(1 + 6 * 16);
    let pr = crate::edits::Edits::prune_packed_in_place(
        &mut buf[edit_off..edit_off + edit_len],
        keep,
    )?;
    let new_sign_off = edit_off + pr.len;
    if new_sign_off != sign_off && sign_len != 0 {
        buf.copy_within(sign_off..sign_off + sign_len, new_sign_off);
    }
    let new_tail = new_sign_off + sign_len;
    if tail_len > 0 && new_tail != tail_off {
        buf.copy_within(tail_off..tail_off + tail_len, new_tail);
    }
    put_u16(buf, l.counts + 2, pr.records as u16);
    Some(new_tail + tail_len)
}

/// Parse a VOXS payload slice into the session's player/item/container/edit
/// state (the same parser a card load uses). Does not touch CUR_SLOT or
/// SAVE_SEQ; demo playback starts from a snapshot slice this way.
#[inline(never)]
#[optimize(size)]
pub(crate) fn load_payload(p: &mut Player, buf: &[u8]) -> Option<(u8, WorldMeta)> {
    let len = buf.len();
    if len < 6 || buf[..4] != MAGIC {
        return None;
    }
    let ver = get_u16(buf, 4);
    if !(24..=VERSION).contains(&ver) {
        return None;
    }
    let l = layout(ver);
    if len < l.hdr {
        return None;
    }
    unsafe { EDITS.held_back = 0 };
    if !load_versioned(p, buf, l) {
        return None;
    }
    if ver < 25 && crate::legacy::loading() {
        crate::legacy::load_v24(buf);
    }
    crate::mob::set_dragon_slain(buf[7] & 1 != 0);
    let d = buf[6];
    let dim = if d <= crate::world::DIM_VOID {
        d
    } else {
        crate::world::DIM_OVERWORLD
    };
    let mut meta = WorldMeta::DEFAULT;
    {
        let mut wolves = [crate::mob::NO_PARKED; crate::mob::TAMED_CAP];
        let nw = (buf[OFF_WORLD + 16] as usize).min(crate::mob::TAMED_CAP);
        let mut w = 0;
        while w < nw {
            let o = OFF_WOLVES + w * WOLF_REC;
            wolves[w] = crate::mob::Parked {
                used: true,
                dim: buf[o].min(crate::world::DIM_VOID),
                hp: get_i16(buf, o + 2).max(1),
                x: get_i32(buf, o + 4),
                y: get_i32(buf, o + 8),
                z: get_i32(buf, o + 12),
                sit: buf[o + 1] & 1 != 0,
            };
            w += 1;
        }
        crate::mob::set_tamed(&wolves[..nw]);
        meta.seed = get_i32(buf, OFF_WORLD);
        meta.respawn = Some((get_i32(buf, OFF_WORLD + 4), get_i32(buf, OFF_WORLD + 8)));
        meta.day = get_i32(buf, OFF_WORLD + 12) as u32;
    }
    {
        let f = buf[OFF_WEATHER];
        meta.weather = Some(crate::weather::Saved {
            raining: f & 1 != 0,
            thundering: f & 2 != 0,
            rain_t: get_i32(buf, OFF_WEATHER + 4) as u32,
            thunder_t: get_i32(buf, OFF_WEATHER + 8) as u32,
            clear_t: get_i32(buf, OFF_WEATHER + 12) as u32,
        });
    }
    if len > OFF_FLAGS {
        meta.flags = buf[OFF_FLAGS] & crate::mode::FLAG_MASK;
        // Pre-v25 creative demo snapshots materialised the whole catalogue
        // into the old per-kind count pool (FLAG_CREATIVE_INV). The slot
        // inventory cannot hold every kind in 36 slots, and the frozen
        // LAYOUT<n>.DAT revision now keeps the catalogue fixed anyway, so
        // clear the legacy materialised flag on migration: old creative
        // worlds/demos keep their real migrated hotbar/storage stacks and
        // fall back to the normal virtual creative catalogue.
        if ver < 25
            && meta.flags & crate::mode::FLAG_CREATIVE_INV != 0
            && !crate::legacy::loading()
        {
            meta.flags &= !crate::mode::FLAG_CREATIVE_INV;
        }
    }
    if len >= OFF_NAME + NAME_BYTES {
        let mut n = [b' '; NAME_BYTES];
        n.copy_from_slice(&buf[OFF_NAME..OFF_NAME + NAME_BYTES]);
        unsafe { CUR_NAME = clean_name(n) };
    }
    unsafe {
        if len >= OFF_REGION + REGION_BYTES {
            let reg = buf[OFF_REGION];
            REGIONS = if reg as usize <= REGIONS_MAX { reg } else { 0 };
            REGION = if REGIONS == 0 {
                0
            } else {
                buf[OFF_REGION + 1].min(REGIONS - 1)
            };
            TABLE.copy_from_slice(&buf[OFF_REGION + 2..OFF_REGION + 2 + FILES]);
        } else {
            REGIONS = 0;
            REGION = 0;
            TABLE = [0; FILES];
        }
        // A demo playback starts from the title with no world slot; a recording
        // start keeps the loaded world's card ownership so a later SAVE WORLD
        // still validates the card it came from.
        OWNED = CUR_SLOT.is_some();
    }
    Some((dim, meta))
}

/// Load one saved world from the card: the dimension the player saved in, or
/// None, touching nothing, if there is no save it understands. Edits land in
/// the EDIT log; the caller enters that dimension, then calls [`apply_edits`]
/// to replay them into the world (raw sets, then one remesh).
///
/// Saves before version 5 load in the overworld. A version 1 save's edit log
/// does know each edit's dimension, but not where the player stood, so it
/// cannot say which dimension the player was in without guessing.
#[inline(never)]
#[optimize(size)] // card I/O dominates; keep the bytes
pub fn load(p: &mut Player, failure: &mut LoadError, slot: u8) -> Option<(u8, WorldMeta)> {
    let name_bytes = world_name(slot);
    let name = world_name_str(&name_bytes);
    let buf = unsafe { &mut BUF[..] };
    let len = failure.observe(card().read(name, buf))?.min(buf.len());
    let len = upgrade_old(slot, len);
    let Some(seq) = readable_seq(len) else {
        *failure = LoadError::Unreadable;
        return None;
    };
    // A world of regions also needs the file of the one the player is in. Read
    // it behind the main save, before anything changes.
    let (mut regions, mut at, mut table) = (0u8, 0u8, [0u8; FILES]);
    let mut file = 0;
    let mut part = 0;
    {
        let buf = unsafe { &mut BUF[..] };
        let split = len >= OFF_REGION + REGION_BYTES && buf[..4] == MAGIC && get_u16(buf, 4) >= 16;
        if split && buf[OFF_REGION] as usize <= REGIONS_MAX && buf[OFF_REGION] != 0 {
            regions = buf[OFF_REGION];
            at = buf[OFF_REGION + 1].min(regions - 1);
            table.copy_from_slice(&buf[OFF_REGION + 2..OFF_REGION + 2 + FILES]);
            let seed = get_i32(buf, OFF_WORLD);
            let dim = buf[6].min(crate::world::DIM_VOID);
            file = if dim == crate::world::DIM_OVERWORLD {
                at as usize
            } else {
                FILE_INFERNO + dim as usize - 1
            };
            let held = table[file];
            if regions > 1 && (held == 1 || held == 2) {
                let name = REGION_NAMES[file][held as usize - 1];
                part = failure.observe(card().read(name, &mut buf[len..]))?;
                part = part.min(buf.len() - len);
                let r = &buf[len..len + part];
                if part < REGION_HDR
                    || r[..4] != REGION_MAGIC
                    || r[4] != file as u8
                    || get_i32(r, 8) != seed
                    || crate::edits::Edits::validate_packed(&r[REGION_HDR..]).is_none()
                {
                    *failure = LoadError::Unreadable;
                    return None;
                }
            }
        }
    }
    let buf = unsafe { &mut BUF[..] };
    let old_name = unsafe { CUR_NAME };
    unsafe { CUR_NAME = default_world_name(slot) };
    let out = load_payload(p, &buf[..len]);
    if out.is_none() {
        unsafe { CUR_NAME = old_name };
    }
    unsafe {
        SAVE_SEQ = seq;
        CUR_SLOT = Some(slot);
    }
    if out.is_some() {
        unsafe {
            REGIONS = regions;
            REGION = at;
            TABLE = table;
            OWNED = true;
            if OLD_WORLD {
                // Saving it makes a new world; the 0.4.5 file stays as it was.
                CUR_SLOT = None;
                OWNED = false;
                OLD_WORLD = false;
            }
        }
        limit_store(regions, file);
        if part != 0 {
            read_region(&buf[len..len + part]);
        }
    }
    out
}

/// Version 25/26: decode real slot stacks, then temporarily flatten them into
/// the old runtime model while gameplay/UI are migrated. Once the runtime uses
/// SlotInventory directly this downgrade disappears.
#[inline(never)]
#[optimize(size)] // card I/O dominates; keep the bytes
fn load_v25(p: &mut Player, buf: &[u8], l: Layout) -> bool {
    if !check_contents(buf, l) {
        return false;
    }
    p.x = get_i32(buf, 8);
    p.y = get_i32(buf, 12);
    p.z = get_i32(buf, 16);
    p.yaw = get_u16(buf, 20);
    p.health = get_i32(buf, 24);
    p.food = get_i32(buf, 28).clamp(0, crate::MAX_FOOD);
    p.efficiency = buf[33];
    p.xp = get_i32(buf, 34);
    p.sharpness = buf[OFF_EXTRA];
    p.protection = buf[OFF_EXTRA + 1];
    p.food_items = get_i32(buf, OFF_EXTRA + 4);
    p.saturation = get_i32(buf, OFF_EXTRA + 8).clamp(0, p.food * 100);
    p.exhaustion = get_i32(buf, OFF_EXTRA + 12).max(0);
    let selected = buf[OFF_HOTBAR_SEL];
    let slot_bytes = buf.get(OFF_INV..OFF_INV + PLAYER_SLOTS_BYTES);
    let Some(inv) = slot_bytes.and_then(|b| inventory::read_player_slots(b, selected)) else {
        return false;
    };
    unsafe { STOCK = inv };
    p.selected = unsafe { STOCK.selected_stack().item };
    read_contents(buf, l, &mut [0; BLOCK_KINDS]);
    true
}

#[inline(never)]
#[optimize(size)] // card I/O dominates; keep the bytes
fn load_versioned(p: &mut Player, buf: &[u8], l: Layout) -> bool {
    if l.slots {
        return load_v25(p, buf, l);
    }
    // Refuse a truncated or out-of-range file before changing any state.
    if !check_contents(buf, l) {
        return false;
    }
    p.x = get_i32(buf, 8);
    p.y = get_i32(buf, 12);
    p.z = get_i32(buf, 16);
    p.yaw = get_u16(buf, 20);
    p.health = get_i32(buf, 24);
    p.food = get_i32(buf, 28).clamp(0, crate::MAX_FOOD);
    p.efficiency = buf[33];
    p.xp = get_i32(buf, 34);
    p.sharpness = buf[OFF_EXTRA];
    p.protection = buf[OFF_EXTRA + 1];
    p.food_items = get_i32(buf, OFF_EXTRA + 4);
    p.saturation = get_i32(buf, OFF_EXTRA + 8).clamp(0, p.food * 100);
    p.exhaustion = get_i32(buf, OFF_EXTRA + 12).max(0);
    let mut legacy = inventory::LegacyPlayer {
        counts: [0; BLOCK_KINDS],
        hotbar: [AIR; inventory::HOTBAR_SLOTS],
        selected: (buf[OFF_HOTBAR_SEL] as usize % inventory::HOTBAR_SLOTS) as u8,
        tool_tiers: [buf[22], buf[38], buf[39], buf[40]],
        tool_dur: [0; 4],
        worn: [AIR; inventory::ARMOR_SLOTS],
        armor_dur: [0; inventory::ARMOR_SLOTS],
        offhand: kind(buf[OFF_EQUIP + 4]),
        item_dur: [0; 3],
    };
    let mut k = 0usize;
    while k < 4 {
        legacy.tool_dur[k] = get_u16(buf, OFF_EXTRA + 16 + k * 2);
        legacy.armor_dur[k] = get_u16(buf, OFF_EXTRA + 24 + k * 2);
        k += 1;
    }
    k = 0;
    while k < 3 {
        legacy.item_dur[k] = get_u16(buf, OFF_EXTRA + 32 + k * 2);
        k += 1;
    }
    k = 0;
    while k < inventory::HOTBAR_SLOTS {
        legacy.hotbar[k] = kind(buf[OFF_HOTBAR + k]);
        k += 1;
    }
    k = 0;
    while k < BLOCK_KINDS {
        legacy.counts[k] = get_u16(buf, OFF_INV + k * 2);
        k += 1;
    }
    k = 0;
    while k < 4 {
        let w = buf[OFF_EQUIP + k];
        legacy.worn[k] = match crate::armor_piece(w) {
            Some((_, slot)) if slot == k => w,
            _ => AIR,
        };
        if legacy.worn[k] == AIR || legacy.armor_dur[k] == 0 {
            legacy.worn[k] = AIR;
            legacy.armor_dur[k] = 0;
        }
        k += 1;
    }
    let (inv, mut over) = inventory::migrate_legacy(&legacy);
    unsafe { STOCK = inv };
    // Old spare armor durability (taken-off armor in counts): restore onto a
    // matching inventory stack when present.
    let mut si = 0usize;
    while si < inventory::INV_SLOTS {
        unsafe {
            let st = STOCK.slots[si];
            if let Some((tier, slot)) = crate::armor_piece(st.item) {
                let idx = (st.item - crate::ARMOR0) as usize;
                let sp = get_u16(buf, OFF_EQUIP + 8 + idx * 2);
                if sp > 0 && sp < crate::ARMOR_DUR[tier][slot] {
                    STOCK.slots[si].durability = sp;
                }
            }
        }
        si += 1;
    }
    p.selected = unsafe { STOCK.selected_stack().item };
    read_contents(buf, l, &mut over);
    if crate::legacy::loading() {
        return true; // a demo plays on what it was recorded with
    }
    let mut k = 0;
    let mut t = 0;
    spill(p, buf[6].min(crate::world::DIM_VOID), || {
        while t < 4 {
            let tool = inventory::tool_item(t as u8 + crate::TOOL_PICK, legacy.tool_tiers[t]);
            let owned = (1..=4).contains(&legacy.tool_tiers[t]);
            let dur = legacy.tool_dur[t];
            t += 1;
            if owned && !unsafe { STOCK.slots.iter().any(|s| s.item == tool) } {
                let full = inventory::item_max_durability(tool);
                let dur = if dur == 0 || dur > full { full } else { dur };
                return ItemStack::with_durability(tool, 1, dur);
            }
        }
        while k < BLOCK_KINDS {
            let max = inventory::item_max_stack(k as u8) as u16;
            let n = over[k].min(max);
            if k != 0 && n > 0 {
                over[k] -= n;
                let st = ItemStack::new(k as u8, n as u8);
                if !st.is_empty() {
                    return st;
                }
            }
            k += 1;
        }
        ItemStack::EMPTY
    })
}

/// Are the chests, furnaces and edits of this payload whole and in range?
#[inline(never)]
#[optimize(size)]
fn check_contents(buf: &[u8], l: Layout) -> bool {
    let chests = buf[l.counts] as usize;
    let furnaces = buf[l.counts + 1] as usize;
    let edits = get_u16(buf, l.counts + 2) as usize;
    if chests > MAX_CHESTS || furnaces > MAX_FURNACES {
        return false;
    }
    let mut at = l.hdr;
    for _ in 0..chests {
        let Some(len) = chest_len(buf, at, l) else {
            return false;
        };
        at += len;
    }
    at += furnaces * furn_rec(l);
    let Some(edit_len) = crate::edits::Edits::validate_packed(buf.get(at..).unwrap_or(&[])) else {
        return false;
    };
    let at = at + edit_len;
    if crate::sign::validate(buf.get(at..).unwrap_or(&[])).is_none() {
        return false;
    }
    let _ = edits;
    true
}

/// Replace the chests, furnaces and edits with a checked payload's.
#[inline(never)]
#[optimize(size)]
fn read_contents(buf: &[u8], l: Layout, over: &mut [u16; BLOCK_KINDS]) {
    let chests = buf[l.counts] as usize;
    let furnaces = buf[l.counts + 1] as usize;
    let edits = get_u16(buf, l.counts + 2) as usize;
    clear_containers();
    let mut off = l.hdr;
    let mut i = 0;
    while i < chests {
        unsafe {
            CHEST_USED[i] = true;
            CHEST_X[i] = get_i16(buf, off) as i32;
            CHEST_Y[i] = get_i16(buf, off + 2) as i32;
            CHEST_Z[i] = get_i16(buf, off + 4) as i32;
            CHEST_D[i] = buf[off + 6];
            if l.slots {
                let slots = inventory::read_chest_slots(&buf[off + l.pos..])
                    .unwrap_or([ItemStack::EMPTY; CHEST_SLOTS]);
                CHEST_INV[i] = slots;
            } else {
                let mut counts = [0u16; BLOCK_KINDS];
                let mut held = off + l.pos + CHEST_BITS;
                let mut k = 0;
                while k < BLOCK_KINDS {
                    counts[k] = if buf[off + l.pos + k / 8] & (1 << (k % 8)) != 0 {
                        held += 2;
                        get_u16(buf, held - 2)
                    } else {
                        0
                    };
                    k += 1;
                }
                let (slots, left) = inventory::migrate_legacy_chest(&counts);
                for (a, b) in over.iter_mut().zip(left) {
                    *a = a.saturating_add(b);
                }
                CHEST_INV[i] = slots;
            }
        }
        // The whole list was measured before anything changed.
        off += chest_len(buf, off, l).unwrap_or(0);
        i += 1;
    }
    let mut i = 0;
    while i < furnaces {
        unsafe {
            FURN_USED[i] = true;
            FURN_X[i] = get_i16(buf, off) as i32;
            FURN_Y[i] = get_i16(buf, off + 2) as i32;
            FURN_Z[i] = get_i16(buf, off + 4) as i32;
            FURN_D[i] = buf[off + 6];
            let o = off + l.pos;
            FURN_IN[i] = kind(buf[o]);
            FURN_OUT[i] = kind(buf[o + 1]);
            FURN_IN_N[i] = get_u16(buf, o + 2);
            FURN_FUEL[i] = get_u16(buf, o + 4);
            let fk = buf[off + 7];
            FURN_FUEL_KIND[i] = if fk == crate::WOOD || fk == crate::PLANK {
                fk
            } else {
                COAL_ORE
            };
            FURN_OUT_N[i] = get_u16(buf, o + 6);
            FURN_PROG[i] = get_u16(buf, o + 8);
        }
        off += furn_rec(l);
        i += 1;
    }
    unsafe {
        EDITS.clear();
        // Checked whole above, so this fills the store or something is badly wrong.
        let read = if OLD_WORLD {
            EDITS.read_packed(&buf[off..], bstate::migrate)
        } else {
            EDITS.read_packed_direct(&buf[off..], bstate::migrate)
        };
        if let Some(n) = read {
            let sign_len = crate::sign::load(&buf[off + n..]);
            crate::vehicle::load(&buf[off + n + sign_len..]);
            EDITS.compact_blocks();
        } else {
            EDITS.clear();
        }
    }
    note_torches();
    let _ = edits;
}

/// Tell the mob spawner where the loaded edits put torches.
#[inline(never)]
#[optimize(size)]
fn note_torches() {
    crate::torch_forget();
    unsafe {
        EDITS.for_each(|d, x, y, z, b| {
            if crate::kind_of(b) == crate::TORCH {
                crate::torch_note(x, y, z, d);
            }
        });
    }
}

/// Forget every chest and furnace. Loading replaces the session's containers
/// rather than merging with them: the old code kept them, so a chest placed
/// before a load stayed registered at a spot the loaded world may not have.
#[inline(never)]
#[optimize(size)] // card I/O dominates; keep the bytes
fn clear_containers() {
    unsafe {
        CHEST_USED = [false; MAX_CHESTS];
        FURN_USED = [false; MAX_FURNACES];
    }
    crate::sign::clear();
}

/// Apply the loaded edits to the world (raw sets + one remesh per chunk).
#[inline(never)]
#[optimize(size)] // a load, not a gameplay frame: its bytes are worth more than its cycles
pub fn apply_edits() {
    let dim = crate::world::dimension();
    unsafe {
        EDITS.for_each(|d, x, y, z, b| {
            if d == dim {
                crate::world::set_raw_pub(x, y, z, b);
                crate::redstone::note(x, y, z, b);
            }
        });
    }
    crate::world::remesh_loaded();
}
