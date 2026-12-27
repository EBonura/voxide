//! Per-world options stored in the save and chosen on the create screen:
//! game mode (survival or creative), difficulty (normal or peaceful), world
//! type (normal terrain, flat or Sky Islands) and the locked time of day.

/// Save flag bits (version 18's one-byte flags field, later bits added).
pub const FLAG_CREATIVE: u8 = 1;
pub const FLAG_FLAT: u8 = 2;
pub const FLAG_PEACEFUL: u8 = 4;
pub const FLAG_SKY: u8 = 8;
pub const FLAG_TIME_LOCK: u8 = 16;
/// The creative catalogue has been materialised into the actual inventory
/// (VOXS snapshot); later versions must not re-stock it from a changed
/// creative layout.
pub const FLAG_CREATIVE_INV: u8 = 32;
/// The land of 0.4.5 and before: fewer coal veins, more grass and flowers.
pub const FLAG_OLD_LAND: u8 = 64;
/// All flags this build understands (older loaders masked with 7).
pub const FLAG_MASK: u8 = FLAG_CREATIVE | FLAG_FLAT | FLAG_PEACEFUL | FLAG_SKY | FLAG_TIME_LOCK | FLAG_CREATIVE_INV | FLAG_OLD_LAND;

static mut CREATIVE: bool = false;
static mut FLAT: bool = false;
static mut PEACEFUL: bool = false;
static mut SKY: bool = false;
static mut TIME_LOCK: bool = false;
static mut CREATIVE_INV: bool = false;
static mut OLD_LAND: bool = false;

/// Whether this world came from 0.4.5, whose land its edits were made in.
#[inline]
pub fn old_land() -> bool {
    unsafe { OLD_LAND }
}

/// Creative mode: flight, no damage or hunger, instant mining, unlimited
/// blocks and the whole item catalogue in the inventory.
#[inline]
pub fn creative() -> bool {
    unsafe { CREATIVE }
}

/// Whether this save's creative inventory has already been stocked into the
/// real INV array (and must not be re-stocked from a newer catalogue).
#[inline]
pub fn creative_inv() -> bool {
    unsafe { CREATIVE_INV }
}

/// True when creative play is using the live catalogue (normal gameplay):
/// the creative screen lists every catalogue entry even with no saved count,
/// and nothing is materialised into `INV` until the player takes an item.
/// Demo snapshots set `FLAG_CREATIVE_INV` and use their real saved inventory.
#[inline]
pub fn virtual_creative() -> bool {
    creative() && !creative_inv()
}

pub fn set_creative_inv(on: bool) {
    unsafe { CREATIVE_INV = on };
}

/// The flat world generator (an overworld of grass over dirt over bedrock).
#[inline]
pub fn flat() -> bool {
    unsafe { FLAT }
}

/// Peaceful difficulty: no hostile mobs spawn or hurt the player.
#[inline]
pub fn peaceful() -> bool {
    unsafe { PEACEFUL }
}

/// Sky Islands overworld generator (floating islands instead of terrain).
#[inline]
pub fn sky() -> bool {
    unsafe { SKY }
}

/// Time-of-day lock: the world clock does not advance on its own.
#[inline]
pub fn time_locked() -> bool {
    unsafe { TIME_LOCK }
}

pub fn set_creative(on: bool) {
    unsafe { CREATIVE = on };
}

pub fn set_peaceful(on: bool) {
    unsafe { PEACEFUL = on };
}

pub fn set_flat(on: bool) {
    unsafe {
        FLAT = on;
        if on {
            SKY = false;
        }
    };
}

pub fn set_sky(on: bool) {
    unsafe {
        SKY = on;
        if on {
            FLAT = false;
        }
    };
}

pub fn set_time_locked(on: bool) {
    unsafe { TIME_LOCK = on };
}

pub fn flags() -> u8 {
    (creative() as u8) * FLAG_CREATIVE
        | (flat() as u8) * FLAG_FLAT
        | (peaceful() as u8) * FLAG_PEACEFUL
        | (sky() as u8) * FLAG_SKY
        | (time_locked() as u8) * FLAG_TIME_LOCK
        | (creative_inv() as u8) * FLAG_CREATIVE_INV
        | (old_land() as u8) * FLAG_OLD_LAND
}

pub fn apply_flags(flags: u8) {
    unsafe {
        CREATIVE = flags & FLAG_CREATIVE != 0;
        PEACEFUL = flags & FLAG_PEACEFUL != 0;
        FLAT = flags & FLAG_FLAT != 0;
        SKY = flags & FLAG_SKY != 0;
        if FLAT {
            SKY = false;
        }
        TIME_LOCK = flags & FLAG_TIME_LOCK != 0;
        CREATIVE_INV = flags & FLAG_CREATIVE_INV != 0;
        OLD_LAND = flags & FLAG_OLD_LAND != 0;
    }
}

/// Back to a plain survival world at the title screen.
pub fn reset() {
    apply_flags(0);
}
