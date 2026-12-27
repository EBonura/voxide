//! Abandoned experiment: worlds of one to four 128x128 regions, one in RAM at
//! a time. We dropped finite regions in favour of the endless streaming world
//! plus OPTIONS > GAMEPLAY > RESET CHUNK... to reset edits in loaded chunks.
//! This module and its save compatibility remain only as legacy; do not build
//! new features on it. Originally: one region has walls all round; two or
//! three loop east to west; four make a 2x2 that loops both ways. With two or
//! more, each region, the Inferno and the Void keep edits in card files.

use crate::*;

/// Half a region's side, in blocks. Region 0 is centred on the world spawn.
const HALF: i32 = 64;
/// Frames a notice stays up.
const NOTICE_T: u32 = 360;

const FULL: [&str; 3] = [
    "The memory card is full. Please free",
    "some blocks and try again.",
    "",
];
const UNREADABLE: [&str; 3] = [
    "The memory card cannot be read. Please",
    "check your memory card is inserted",
    "correctly and try again.",
];
const BLANK: [&str; 3] = [
    "The memory card is blank. Use SAVE",
    "WORLD to format it, then try again.",
    "",
];
const NOT_SAVED: [&str; 3] = [
    "You have crossed, but the game could",
    "not be saved. Check the memory card",
    "and use SAVE WORLD.",
];
const WRONG_CARD: [&str; 3] = [
    "This memory card does not hold this",
    "world. Please insert the card it was",
    "saved on and try again.",
];
static mut NOTICE: [&str; 3] = [""; 3];
static mut NOTICE_LEFT: u32 = 0;
/// The last refused edit was past the region's edge, not a full store.
static mut OUTSIDE: bool = false;

#[optimize(size)]
fn split() -> bool {
    save::world_regions() != 0 && world::dimension() == world::DIM_OVERWORLD
}

/// Where region `r` sits, in regions east and north of region 0.
#[optimize(size)]
fn place(r: u8) -> (i32, i32) {
    if save::world_regions() == 4 {
        ((r & 1) as i32, (r >> 1) as i32)
    } else {
        (r as i32, 0)
    }
}

/// The first block column of region `r`, x and z.
#[optimize(size)]
fn origin_of(r: u8) -> (i32, i32) {
    let (bx, bz) = unsafe { (WORLD_BX, WORLD_BZ) };
    let (east, north) = place(r);
    // On chunk lines, so that whole chunks are in or out of the picture.
    (
        ((bx - HALF) & !15) + east * 2 * HALF,
        ((bz - HALF) & !15) + north * 2 * HALF,
    )
}

#[optimize(size)]
fn origin() -> (i32, i32) {
    origin_of(save::region())
}

/// The nearest column of the current region to (x, z): where a portal home
/// comes out.
#[optimize(size)]
pub fn keep_inside(x: i32, z: i32) -> (i32, i32) {
    if save::world_regions() == 0 {
        return (x, z);
    }
    let (ox, oz) = origin();
    (
        x.clamp(ox + 2, ox + 2 * HALF - 3),
        z.clamp(oz + 2, oz + 2 * HALF - 3),
    )
}

/// Is chunk (cx, cz) part of what may be drawn? Nothing past the region is.
#[optimize(size)]
pub fn chunk_shown(cx: i32, cz: i32) -> bool {
    column_shown(cx * 16, cz * 16)
}

/// The same for one block column.
#[optimize(size)]
pub fn column_shown(x: i32, z: i32) -> bool {
    if !split() {
        return true;
    }
    let (ox, oz) = origin();
    (ox..ox + 2 * HALF).contains(&x) && (oz..oz + 2 * HALF).contains(&z)
}

/// May the block column (x, z) be edited from here?
#[optimize(size)]
pub fn inside(x: i32, z: i32) -> bool {
    let (ox, oz) = origin();
    let ok = !split() || ((ox..ox + 2 * HALF).contains(&x) && (oz..oz + 2 * HALF).contains(&z));
    unsafe { OUTSIDE = !ok };
    ok
}

/// The message for an edit just refused, if the edge was the reason.
#[optimize(size)]
pub fn refusal() -> Option<&'static str> {
    unsafe { OUTSIDE.then_some("REGION EDGE") }
}

#[optimize(size)]
fn notice(lines: [&'static str; 3]) {
    unsafe {
        NOTICE = lines;
        NOTICE_LEFT = NOTICE_T;
    }
    sfx::blip();
}

/// Over the HUD; the game carries on under it.
#[optimize(size)]
pub fn draw_notice(font: &FontAtlas) {
    unsafe {
        if NOTICE_LEFT == 0 {
            return;
        }
        if !crate::render_only_frame() {
            NOTICE_LEFT -= 1;
        }
        for (i, line) in NOTICE.iter().enumerate() {
            let x = (SCREEN_W as i16 - line.len() as i16 * 8) / 2;
            crate::text_now(font, x, 40 + i as i16 * 10, line, (0xFF, 0xD0, 0x60));
        }
    }
}

/// Once a frame in the world: hold the player inside the region, and at the
/// shared edge offer the crossing.
#[inline(never)]
#[optimize(size)]
pub fn step(
    player: &mut Player,
    cross_pressed: bool,
    day: u32,
    fb: &mut screen::Screen,
    font: &FontAtlas,
) {
    if !split() || save::busy() {
        return;
    }
    let (ox, oz) = origin();
    let margin = BLOCK / 2;
    let x_min = ox * BLOCK + margin;
    let x_max = (ox + 2 * HALF) * BLOCK - margin;
    player.x = player.x.clamp(x_min, x_max);
    player.z = player.z.clamp(oz * BLOCK + margin, (oz + 2 * HALF) * BLOCK - margin);
    // The region past whichever edge the player is at, and which edge: east
    // and north are 1, west and south -1.
    let n = save::world_regions();
    let here = save::region();
    let z_min = oz * BLOCK + margin;
    let z_max = (oz + 2 * HALF) * BLOCK - margin;
    let east = if player.x > x_max - BLOCK {
        1
    } else if player.x < x_min + BLOCK {
        -1
    } else {
        0
    };
    let north = if player.z > z_max - BLOCK {
        1
    } else if player.z < z_min + BLOCK {
        -1
    } else {
        0
    };
    let (to, east, north) = if n == 4 && east != 0 {
        (here ^ 1, east, 0)
    } else if n == 4 && north != 0 {
        (here ^ 2, 0, north)
    } else if (n == 2 || n == 3) && east != 0 {
        (((here as i32 + east + n as i32) % n as i32) as u8, east, 0)
    } else {
        return;
    };
    unsafe {
        EQUIP_MSG = "SELECT: CROSS TO NEXT REGION";
        EQUIP_T = 2;
    }
    if cross_pressed {
        cross(player, to, (east, north), day, fb, font);
    }
}

#[optimize(size)]
fn screen_frame(fb: &mut screen::Screen, font: &FontAtlas, done: usize) {
    loading::draw(
        font,
        unsafe { &BLOCK_TEX },
        done,
        256,
        world::load_stage(),
        interrupts::vblank_count(),
    );
    draw_brightness_now();
    gpu::draw_sync();
    fb.swap();
}

/// Run the card job just begun to its end behind the save screen.
#[optimize(size)]
fn write_behind_screen(fb: &mut screen::Screen, font: &FontAtlas) -> save::Outcome {
    loading::set_kind(loading::Kind::Save);
    loop {
        screen_frame(fb, font, save::progress() as usize);
        if let Some(o) = save::pump() {
            return o;
        }
    }
}

#[optimize(size)]
fn why(o: &save::Outcome) -> [&'static str; 3] {
    match o {
        save::Outcome::Full => FULL,
        save::Outcome::NeedFormat => BLANK,
        save::Outcome::WrongCard => WRONG_CARD,
        _ => UNREADABLE,
    }
}

/// Save this region, swap the other one in, save again with the player there.
/// Nothing leaves memory before it is on the card.
#[inline(never)]
#[optimize(size)]
fn cross(
    player: &mut Player,
    to: u8,
    edge: (i32, i32),
    day: u32,
    fb: &mut screen::Screen,
    font: &FontAtlas,
) {
    settle_gpu();
    let from = save::region();
    save::begin(player, day);
    let kept = write_behind_screen(fb, font);
    if !matches!(kept, save::Outcome::Saved) {
        notice(why(&kept));
        return;
    }
    loading::set_kind(loading::Kind::Load);
    screen_frame(fb, font, 0);
    if !save::load_edits(world::DIM_OVERWORLD, to) {
        notice(UNREADABLE);
        return;
    }
    let (x, z) = (player.x, player.z);
    let respawn = unsafe { (RESPAWN_BX, RESPAWN_BZ) };
    // Two blocks inside the far side of the new region, however the two sit:
    // walking off one side always arrives at the other.
    let ((ox, oz), (nx, nz)) = (origin_of(from), origin_of(to));
    let span = 2 * HALF * BLOCK;
    let arrive = |at: i32, old: i32, new: i32, side: i32| match side {
        1 => new * BLOCK + 2 * BLOCK,
        -1 => new * BLOCK + span - 2 * BLOCK,
        _ => at - old * BLOCK + new * BLOCK,
    };
    player.x = arrive(x, ox, nx, edge.0);
    player.z = arrive(z, oz, nz, edge.1);
    unsafe {
        RESPAWN_BX = world_to_block_x(player.x);
        RESPAWN_BZ = world_to_block_z(player.z);
    }
    save::set_region(to);
    save::begin_arrival(player, day);
    let saved = write_behind_screen(fb, font);
    if !matches!(saved, save::Outcome::Saved) {
        // Go back if the old region still reads; if not, stay in the new one:
        // the old one is safe on the card either way.
        if save::load_edits(world::DIM_OVERWORLD, from) {
            save::set_region(from);
            player.x = x;
            player.z = z;
            unsafe {
                RESPAWN_BX = respawn.0;
                RESPAWN_BZ = respawn.1;
            }
            notice(why(&saved));
            return;
        }
        notice(NOT_SAVED);
    }
    let (bx, bz) = (world_to_block_x(player.x), world_to_block_z(player.z));
    mob::reset();
    clear_world_entities();
    // Paint the card message off both buffers.
    loading::set_kind(loading::Kind::Load);
    world::reload(world::DIM_OVERWORLD, world::seed_extra(), bx, bz, |done, total| {
        draw_loading(fb, font, done, total)
    });
    finish_loading(fb, font);
    save::apply_edits();
    regrow_from_edits();
    world::recenter(bx, bz);
    // Climb out of anything built where the player arrives.
    while aabb_collides(player.x, player.y, player.z) && player.y < world::CH * BLOCK {
        player.y += BLOCK;
    }
    player.vy = 0;
    player.fall_peak = player.y;
}

/// Before a change of dimension: save this one's edits and swap in `to`'s.
/// False leaves everything as it was, and the player where they are. A death
/// (`must`) goes on without the save if the other file can still be read.
#[inline(never)]
#[optimize(size)]
pub fn leave_for(
    player: &Player,
    to: u8,
    must: bool,
    day: u32,
    fb: &mut screen::Screen,
    font: &FontAtlas,
) -> bool {
    if save::world_regions() < 2 {
        return true;
    }
    settle_gpu();
    save::begin(player, day);
    let kept = write_behind_screen(fb, font);
    if !matches!(kept, save::Outcome::Saved) {
        notice(why(&kept));
        if !must {
            return false;
        }
    }
    loading::set_kind(loading::Kind::Load);
    screen_frame(fb, font, 0);
    if !save::load_edits(to, save::region()) {
        notice(UNREADABLE);
        return false;
    }
    true
}

/// After the change of dimension: save the player on the far side.
#[inline(never)]
#[optimize(size)]
pub fn arrived(player: &Player, day: u32, fb: &mut screen::Screen, font: &FontAtlas) {
    if save::world_regions() < 2 {
        return;
    }
    settle_gpu();
    save::begin_arrival(player, day);
    if !matches!(write_behind_screen(fb, font), save::Outcome::Saved) {
        notice(NOT_SAVED);
    }
}
