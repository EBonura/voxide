//! voxide -- a Minecraft-like survival sandbox for PlayStation 1.
//!
//! No heap, fixed-point math, GTE (COP2) hardware projection, ordering-table
//! painter's depth.
//! The world is chunked and streamed (see `world`); this file owns rendering,
//! the player, input, HUD, and the survival loop.

#![no_std]
#![no_main]
#![allow(static_mut_refs)]
#![feature(asm_experimental_arch)]
#![feature(core_intrinsics)]
#![feature(optimize_attribute)] // menu code is built for size (inv.rs) // psx_gte::mtc2!/mfc2! expand to MIPS asm

extern crate psx_rt;
// The scene core's program side (`__core_boot`, the header's entry): linked though no code names it.
extern crate psx_core;

mod blast;
#[cfg(feature = "block-lab")]
mod blocklab;
#[cfg(feature = "torch-lab")]
mod torchlab;
mod blocks;
mod bow;
mod bstate;
mod card_icon;
mod cheat;
mod controls;
mod craft;
mod demo;
mod demo_run;
#[cfg(feature = "edit-lab")]
mod edit_lab;
mod edits;
mod equip;
#[cfg(feature = "fire-lab")]
mod firelab;
#[cfg(feature = "ui-fixture")]
mod fixture;
mod flame;
mod grid;
mod hand;
#[cfg(feature = "hwtest")]
mod hwtest;
mod inv;
mod inventory;
mod jukebox;
#[cfg(not(any(
    feature = "block-lab",
    feature = "music-lab",
    feature = "save-lab",
    feature = "torch-lab"
)))]
#[cfg(not(any(
    feature = "block-lab",
    feature = "music-lab",
    feature = "save-lab",
    feature = "torch-lab"
)))]
mod layout;
mod legacy;
mod layoutfile;
mod light;
mod loading;
mod menu_tree;
mod menus;
mod mob;
mod mode;
mod music;
mod music_plan;
mod musicdata;
mod osk;
mod redstone;
mod save;
mod screen;
mod seal;
mod newworld;
mod regions;
mod settings_menu;
mod sfx;
mod sfxdata;
mod shape;
mod slack;
mod sign;
mod sleep;
mod telemetry;
mod tex;
mod texdata;
mod tnt;
mod vehicle;
#[cfg(feature = "tool-lab")]
mod toollab;
#[cfg(feature = "tune-lab")]
mod tunelab;
mod units;

#[cfg(any(feature = "pick-lab", feature = "look-lab"))]
mod picklab;
mod weather;
mod world;
mod worldlist;

// Profiler stage IDs (PSoXide --profile-log). Arbitrary distinct numbers; the
// CSV reports cycles per id per frame. Mapping: sim / gen / mesh / render.
const ST_SIM: u16 = telemetry::stage::UPDATE; // 1
const ST_GEN: u16 = telemetry::stage::CD_WORLD_PACK_STREAM; // 25
const ST_MESH: u16 = telemetry::stage::ROOM_SURFACE_CACHE; // 21
const ST_RENDER: u16 = telemetry::stage::RENDER; // 3
                                                 // TEMP render sub-stages for the GTE-vs-software profile (arbitrary distinct ids).
const ST_R_SKY: u16 = 40;
const ST_R_WORLD: u16 = 42;
const ST_R_MOBS: u16 = 43;
const ST_R_TAIL: u16 = 44; // particles + pick + held item + HUD + rain
const ST_OTCLEAR: u16 = 46; // TEMP: OT.clear span

use core::cmp::{max, min};

use psx_font::FontAtlas;
use psx_gpu::{
    self as gpu,
    display::{DisplayConfig, DoubleBuffer, Resolution, VideoMode},
    material::{BlendMode, TextureMaterial, TextureWindow},
    ot::OrderingTable,
    prim::{
        LineMono, QuadFlat, QuadTexturedGouraud, QuadTexturedMaterial, Sprite, TriGouraud,
        TriTexturedGouraud,
    },
    Gpu,
};
use psx_gte::math::{Mat3I16, Vec3I16, Vec3I32};
use psx_gte::scene;
use psx_hw::gpu::packet;
use psx_io::periph::{ControllerPort, GpuDma};
use psx_math::attributed_clip::{clip_convex_plane, AttributedClipPlane, ClipTraversal};
use psx_math::fmt::u32_dec_padded;
use psx_math::sincos;
use psx_pad::{
    button, ActionBinding, ActionMap, ButtonState, Controllers, Deadzone, PadState, Port,
};
// The tuning lab (never shipped) scripts the pad through its own poll.
#[cfg(not(feature = "tune-lab"))]
use self::read_pad as poll_pad;
use psx_rt::{interrupts, tty};
use psx_settings::Profile;
use psx_vram::{Clut, TextureDepth, TexturePage};
#[cfg(feature = "tune-lab")]
use tunelab::poll_pad;

use tex::BlockTex;
use units::{ms, secs};

const SCREEN_W: u16 = 320;
const SCREEN_H: u16 = 240;
const CX: i16 = 160;
const CY: i16 = 120;
const PROJ_H: i32 = 178;
const NEAR_Z: i32 = 18;

/// Physical framebuffer width in native pixels. PS1 and 4:3 PC use 320; the
/// PC widescreen mode uses a 426-wide buffer with a matching wider FOV and
/// centred 320x240 UI, so nothing is stretched.
#[cfg(not(target_arch = "mips"))]
static mut SCREEN_W_CUR: i16 = SCREEN_W as i16;

#[inline(always)]
pub(crate) fn screen_w() -> i16 {
    #[cfg(not(target_arch = "mips"))]
    unsafe {
        SCREEN_W_CUR
    }
    #[cfg(target_arch = "mips")]
    {
        SCREEN_W as i16
    }
}

/// Screen-space centre used by the 3D projection/clipper (not the logical UI
/// centre, which stays 160 and is offset to the centre of the framebuffer).
#[inline(always)]
pub(crate) fn proj_cx() -> i16 {
    screen_w() / 2
}

/// Horizontal offset that centres the 320x240 logical UI in a wide frame.
#[inline(always)]
fn ui_offset_x() -> i16 {
    (screen_w() - SCREEN_W as i16) / 2
}

#[cfg(not(target_arch = "mips"))]
fn sync_screen_mode() {
    static mut LAST_W: u16 = 0;
    let w = psx_io::ui::screen_width() as u16;
    psx_io::gpu::sync_enhanced_config();
    unsafe {
        SCREEN_W_CUR = w as i16;
        if LAST_W != w {
            LAST_W = w;
            gpu::set_draw_area(0, 0, w - 1, SCREEN_H - 1);
            gpu::set_draw_offset(0, 0);
        }
    }
}
// TWELVE blocks. The 30fps mandate set this, measured on the demo route
// (worst case: walking into terrain, then digging nose-first):
//     FAR_Z 1792  15.2 fps mean         (the 28-block ring era)
//     FAR_Z 1216  19.1                  (19 blocks, the old "GTE pass 3" mark)
//     FAR_Z 1024  21.1
//     FAR_Z  896  25.4 / walk 99% at 30 (with RENDER_R 1)
//     FAR_Z  768  29.0 mean, 93% of ALL frames at 30; walking, placing and
//                 idling LOCKED at 30; residual dips only on block-break
//                 frames (particles + remesh) and heavy vista turns.
// Past ~17 blocks the route stops being face-bound and streaming bursts
// dominate -- RENDER_R (world.rs) falling to 1 was worth more than any
// distance step. The 4-level lighting measured FREE at this range (the
// merge-break inflation scales with far-face area). Distance fog reaches
// full ground-haze by the last band, so the short horizon reads as weather.
//
// The distance is one knob: DRAW_BLOCKS (20 ships since 0.4.1: past 16 the outer
// ring of chunks meshes as coarse two-block tops, world::mesh_lod_tops, and
// frames below 30 fps rise on a heavy scene; 16 shipped in 0.3.2). Build with
// VOXIDE_DRAW_BLOCKS=<8..32> to sweep it; it moves the far plane, the side
// cut, the fog ramp and the meshed ring (world::RENDER_R) together.
const DRAW_BLOCKS: i32 = match option_env!("VOXIDE_DRAW_BLOCKS") {
    Some(s) => parse_const_i32(s),
    None => 20,
};
const _: () = assert!(
    DRAW_BLOCKS >= 8 && DRAW_BLOCKS <= 32,
    "draw distance is 8..32 blocks"
);
const FAR_Z: i32 = DRAW_BLOCKS * BLOCK;
// Side/bottom faces of terrain stop two bands before the tops (FAR_Z - 2 * BLOCK):
// the fog was meant to be solid by then, so only the silhouette, a heightfield's
// top faces, was kept. It is not solid: the fog multiplies the texel, it cannot
// lighten it past the haze, so a dark leaf stays green. That band left every
// distant tree as a floating canopy of top plates with its trunk and sides cut
// away (a recorded walk, 2026-10-15: "the rendering of far objects is very
// weird"). Trees (leaves and logs) now keep their sides out to the far plane;
// terrain sides stop here, which costs a terrace end a spike in the haze instead
// of about 4% of the frame (all sides to the far plane is commit dbd9a42).
const FAR_SIDE_Z: i32 = FAR_Z - 2 * BLOCK;
/// Where a tree's side faces stop.
const FAR_TREE_SIDE_Z: i32 = FAR_Z;

/// Decimal digits to an i32, for build-time knobs read with `option_env!`.
const fn parse_const_i32(s: &str) -> i32 {
    let b = s.as_bytes();
    let mut v = 0i32;
    let mut i = 0;
    while i < b.len() {
        assert!(b[i].is_ascii_digit(), "expected decimal digits");
        v = v * 10 + (b[i] - b'0') as i32;
        i += 1;
    }
    v
}

const BLOCK: i32 = 64;

/// Shown on the main menu; bump the patch digit with every released change.
/// Drawn bottom-left on the title screen, and read by the demo disc for its
/// carousel. Taken from Cargo rather than written out again: the manifest said
/// 0.1.0 while this said V0.1.9 and the tag said v0.1.9, so the disc believed
/// the one source nobody had been maintaining.
const VERSION: &str = concat!("V", env!("CARGO_PKG_VERSION"));

const AIR: u8 = 0;
const GRASS: u8 = 1;
const DIRT: u8 = 2;
const STONE: u8 = 3;
const WOOD: u8 = 4;
const LEAVES: u8 = 5;
const SAND: u8 = 6;
const WATER: u8 = 7;
const COAL_ORE: u8 = 8;
const IRON_ORE: u8 = 9;
const GOLD_ORE: u8 = 10;
const DIAMOND_ORE: u8 = 11;
const LAVA: u8 = 12;
const SNOW: u8 = 13;
const GLASS: u8 = 14; // transparent, smelted from sand
const CHEST: u8 = 15; // placed interactable storage block
const CRAFT_TABLE: u8 = 93; // placed crafting station: use (L2) opens the full recipe menu
                            // Crafted items live above the block ids in the same INV array.
const PLANK: u8 = 16;
const STICK: u8 = 17;
const FURNACE: u8 = 18; // placed interactable smelter block
const IRON_INGOT: u8 = 19; // smelted from iron ore; used for iron tools
const BED: u8 = 20; // sleep through the night
const WIRE: u8 = 21; // redstone wire (carries power)
const TORCH: u8 = 22; // redstone torch (power source)
const PISTON: u8 = 23; // pushes the block above it when powered
const TNT: u8 = 24; // ignites when redstone-powered, then explodes
const WHEAT: u8 = 25; // growing crop (planted from seeds, matures over time)
const WHEAT_RIPE: u8 = 26; // mature crop, harvest for wheat + seeds
const SEEDS: u8 = 27; // item: plant on dirt/grass to grow wheat
const WHEAT_ITEM: u8 = 28; // item: harvested wheat (3 -> bread)
const BREAD: u8 = 29; // item: food, hold L2 to eat
const BOW: u8 = 30; // item: select + L2 to fire an arrow
const ARROW: u8 = 31; // item: ammo for the bow
const WOOL: u8 = 32; // placeable block, dropped by sheep (needs 6-bit packing)
const LADDER: u8 = 33; // placeable, climbable
const BUCKET: u8 = 34; // item: scoop water/lava, or empty into the world
const WATER_BUCKET: u8 = 35; // item: filled bucket (places WATER)
const LAVA_BUCKET: u8 = 36; // item: filled bucket (places LAVA)
const BONE: u8 = 37; // item: dropped by skeletons; crafts into bonemeal
const BONEMEAL: u8 = 38; // item: L2 on a crop to instantly grow it
const FISHING_ROD: u8 = 39; // item: L2 on water to cast and catch RAW_FISH
const COBBLE: u8 = 40; // placeable block: what mining stone yields; smelts back to stone
const ENCHANT: u8 = 41; // placeable: R3 spends XP levels for a mining-efficiency boost
const SAPLING: u8 = 42; // placeable on soil; grows into a tree (renewable wood)
const RAW_MEAT: u8 = 43; // item: dropped by passive mobs; furnace-cooks; hold L2 to eat
const COOKED_MEAT: u8 = 44; // item: best food; smelted from raw meat; hold L2 to eat
const RAW_FISH: u8 = 122; // item: caught with the fishing rod; eaten with L2
const BOAT: u8 = 123; // item: place on water, ride and break
const MINECART: u8 = 124; // item: place on rails and ride
const RAIL: u8 = 125; // placeable block: minecart track
const GUNPOWDER: u8 = 45; // item: dropped by slain sappers; crafts TNT
const DOOR_C: u8 = 46; // placeable door; the cell carries its half, facing and swing (bstate.rs)
/// The one-block open door of saves from before doors were doors: an id nothing
/// places any more, turned into a lower open door by `bstate::migrate`.
#[allow(dead_code)]
const DOOR_O: u8 = 47;
const CACTUS: u8 = 48; // desert plant; hurts on contact
const CLAY: u8 = 49; // found under shallow water; smelts into brick
const BRICK: u8 = 50; // placeable brick block (smelted clay)
                      // Decorative cross-sprite plants scattered on grass at gen time. Walk-through,
                      // never in the inventory -- purely to make the world feel alive.
const FLOWER_R: u8 = 51; // red flower
const FLOWER_Y: u8 = 52; // yellow flower
const TALL_GRASS: u8 = 53; // tuft of grass blades
                           // Non-full-block shapes. The greedy mesher only speaks in whole cubes, so these
                           // are excluded from it and drawn by the same per-block pass the cross-sprite
                           // plants use. ponytail: no stairs -- those need four ids for the four facings
                           // and the 6-bit block field has no room left; widening BLOCK_BITS to 7 is the
                           // documented way out if it ever matters.
const SLAB: u8 = 61; // half-height cobble; you stand on it at half a block
const FENCE: u8 = 62; // thin wood post; blocks movement, does not block sight
                      // Stairs, one id per facing -- the direction the HIGH step faces away from,
                      // i.e. the side you walk up from. The inventory carries STAIRS_N; placement
                      // picks the facing from where you are standing and `drop_of` maps them all back.
const STAIRS_N: u8 = 63; // high half on +Z
const STAIRS_E: u8 = 64; // high half on +X
const STAIRS_S: u8 = 65; // high half on -Z
const STAIRS_W: u8 = 66; // high half on -X

// Flowing lava. Java's overworld lava reaches 3 blocks, not water's 7, and
// oozes several times slower.
const LAVA_F1: u8 = 67;
const LAVA_F3: u8 = LAVA_F1 + 2;
pub const LAVA_MAX_RUN: u8 = 3;

/// Fire. Drawn as a cross-sprite like the plants, walk-through, and burns out.
/// Lava lights flammable neighbours; the fire then eats what it stands on.
/// Java's Inferno fog, and the ambient light level down there: dim, but never
/// pitch black, because there is no day/night cycle to lift it.
const INFERNO_FOG: (u8, u8, u8) = (58, 18, 16);
const INFERNO_LIGHT: u8 = 88;
/// The End's void: near-black with a violet cast, and a flat dim light with no
/// day to it.
const VOID_FOG: (u8, u8, u8) = (16, 10, 26);
const VOID_LIGHT: u8 = 76;
/// Standing in portal sheet 80 game ticks (4 s) takes you through, as in
/// Survival (minecraft.wiki/w/Nether Portal).
const PORTAL_DWELL: u16 = units::java_ticks(80) as u16;
/// Sentinel: standing in the portal you just arrived in, so it will not fire.
const PORTAL_IMMUNE: u16 = u16::MAX;
const FIRE: u8 = 70;
/// Obsidian: what water makes of a lava SOURCE (Java), and the only thing that
/// survives a blast. Diamond-tier to mine, and slow.
const OBSIDIAN: u8 = 71;
// The Inferno. It reuses the SAME chunk ring as the overworld -- the dimension
// is a generator switch, not a second world in RAM, which is what makes it fit
// on the machine at all.
const CINDERSTONE: u8 = 72;
const SINK_SAND: u8 = 73; // walks slow, as in Java
const LUMISTONE: u8 = 74;
const PORTAL: u8 = 75; // the sheet inside an obsidian frame; walk in to travel
const FLINT_STEEL: u8 = 76; // item: lights a portal frame, or sets a fire
                            // Brewing. Java's chain is bottle -> awkward (ember cap) -> effect
                            // (ingredient); ours is the same shape, brewed through the recipe book the way
                            // this port already adapts the crafting grid.
const EMBER_CAP: u8 = 77; // grows on sink sand down there; the base ingredient
const BOTTLE: u8 = 78;
const POTION_AWKWARD: u8 = 79; // no effect on its own, as in Java
const POTION_SPEED: u8 = 80;
const POTION_STRENGTH: u8 = 81;
const POTION_REGEN: u8 = 82;
const POTION_FIRE: u8 = 83;
// The End. Same trick as the Inferno -- a generator over the same chunk ring.
const VOID_STONE: u8 = 84;
const VOID_PORTAL: u8 = 85; // sheet inside an obsidian frame, lit with an eye
const VOID_EYE: u8 = 86; // item: lights an obsidian frame for the End instead
const STRING: u8 = 87; // item: spiders drop it; the bow's actual cord
const SUGAR_CANE: u8 = 88; // plant: grows on sand beside water, brews into speed
const VOID_PEARL: u8 = 89; // item: wraiths drop it; 4 + coal = a void eye
                           // Brewing ingredients, now with the Java sources rather than stand-ins.
const EMBER_ROD: u8 = 90;
const WAILER_TEAR: u8 = 91;
const MAGMA_PASTE: u8 = 92;
/// The eight armour pieces, items only: kind ARMOR0 + 4 x tier + slot, tier 0
/// iron and 1 diamond, slot 0 helmet, 1 chestplate, 2 leggings, 3 boots.
const ARMOR0: u8 = 94;
const ARMOR_KINDS: u8 = 8;
/// Redstone torch: a power source that inverts (a torch is only light now).
const RSTORCH: u8 = 102;
/// A lever: a switch you throw, on a wall or the floor.
const LEVER: u8 = 103;
/// The arm of an extended piston: a block in the world, never an item.
const PISTON_HEAD: u8 = 104;
/// Crafted music player: plays the soundtrack or an inserted audio CD.
const JUKEBOX: u8 = 105;
/// Wooden sign: L2 reads its message; placing one opens the keyboard.
const SIGN: u8 = 106;
/// Colored wool blocks. White is WOOL (32); these 15 complete the standard
/// color set and use the same wool tile with one extra CLUT each (tex.rs).
/// Order matches `tex::WOOL_COLOR_RGB` (orange .. black).
const ORANGE_WOOL: u8 = 107;
const MAGENTA_WOOL: u8 = 108;
const LIGHT_BLUE_WOOL: u8 = 109;
const YELLOW_WOOL: u8 = 110;
const LIME_WOOL: u8 = 111;
const PINK_WOOL: u8 = 112;
const GRAY_WOOL: u8 = 113;
const LIGHT_GRAY_WOOL: u8 = 114;
const CYAN_WOOL: u8 = 115;
const PURPLE_WOOL: u8 = 116;
const BLUE_WOOL: u8 = 117;
const BROWN_WOOL: u8 = 118;
const GREEN_WOOL: u8 = 119;
const RED_WOOL: u8 = 120;
const BLACK_WOOL: u8 = 121;

#[inline]
fn is_portal(b: u8) -> bool {
    b == PORTAL || b == VOID_PORTAL
}

#[inline]
fn is_potion(b: u8) -> bool {
    b >= POTION_AWKWARD && b <= POTION_FIRE
}

/// Brewed (not extended) potion durations, Java's (minecraft.wiki/w/Potion):
/// Swiftness, Strength and Fire Resistance 3:00, Regeneration 0:45.
const POTION_TIME: u16 = secs(180) as u16;
const POTION_REGEN_TIME: u16 = secs(45) as u16;

/// Fill a 2x3 obsidian frame with portal sheet. `(bx, by, bz)` is the block the
/// player struck; we look for the frame around and above it. Returns true if a
/// portal lit.
///
/// ponytail: only the minimum 2-wide, 3-tall frame Java allows, and only on the
/// two axes -- no larger frames. That is the shape everybody builds anyway, and
/// scanning for arbitrary rectangles is a lot of code for a portal.
#[inline(never)]
fn light_portal(bx: i32, by: i32, bz: i32) -> bool {
    light_frame(bx, by, bz, PORTAL)
}

#[inline(never)]
fn light_frame(bx: i32, by: i32, bz: i32, sheet: u8) -> bool {
    // Try the frame running along X, then along Z.
    let axes: [(i32, i32); 2] = [(1, 0), (0, 1)];
    let mut a = 0;
    while a < 2 {
        let (ax, az) = axes[a];
        // The struck block is the bottom-left interior cell, or one to its right.
        let mut off = 0;
        while off < 2 {
            let (ix, iz) = (bx - ax * off, bz - az * off);
            if portal_frame_ok(ix, by, iz, ax, az) {
                let mut w = 0;
                while w < 2 {
                    let mut h = 0;
                    while h < 3 {
                        let (px, pz) = (ix + ax * w, iz + az * w);
                        set_block_i32(px, by + h, pz, sheet);
                        record_edit(px, by + h, pz, sheet);
                        h += 1;
                    }
                    w += 1;
                }
                return true;
            }
            off += 1;
        }
        a += 1;
    }
    false
}

/// A 2x3 interior of air, ringed by obsidian on the frame's own plane.
#[inline(never)]
#[optimize(size)]
fn portal_frame_ok(ix: i32, iy: i32, iz: i32, ax: i32, az: i32) -> bool {
    // Interior must be clear.
    let mut w = 0;
    while w < 2 {
        let mut h = 0;
        while h < 3 {
            if get_block_i32(ix + ax * w, iy + h, iz + az * w) != AIR {
                return false;
            }
            h += 1;
        }
        w += 1;
    }
    // Sill and lintel.
    let mut w = 0;
    while w < 2 {
        let (px, pz) = (ix + ax * w, iz + az * w);
        if get_block_i32(px, iy - 1, pz) != OBSIDIAN || get_block_i32(px, iy + 3, pz) != OBSIDIAN {
            return false;
        }
        w += 1;
    }
    // Jambs.
    let mut h = 0;
    while h < 3 {
        if get_block_i32(ix - ax, iy + h, iz - az) != OBSIDIAN
            || get_block_i32(ix + ax * 2, iy + h, iz + az * 2) != OBSIDIAN
        {
            return false;
        }
        h += 1;
    }
    true
}

/// Breaking an obsidian block in a portal frame extinguishes the portal sheet
/// touching it. Walk the connected sheet (a 2x3 portal is at most six cells)
/// and clear it, logging each cell as an edit like any other block change.
#[inline(never)]
#[optimize(size)]
pub(crate) fn break_portals_around_obsidian(x: i32, y: i32, z: i32) {
    let mut d = 0;
    while d < 6 {
        let (dx, dy, dz) = DIRS[d];
        let (nx, ny, nz) = (x + dx, y + dy, z + dz);
        let b = get_block_i32(nx, ny, nz);
        if is_portal(b) {
            let mut seen = [(0i32, 0i32, 0i32); 24];
            let mut n = 1usize;
            seen[0] = (nx, ny, nz);
            let mut at = 0usize;
            while at < n {
                let (cx, cy, cz) = seen[at];
                at += 1;
                let mut k = 0;
                while k < 6 {
                    let (ex, ey, ez) = DIRS[k];
                    let (qx, qy, qz) = (cx + ex, cy + ey, cz + ez);
                    if get_block_i32(qx, qy, qz) == b {
                        let mut dup = false;
                        let mut j = 0;
                        while j < n {
                            if seen[j] == (qx, qy, qz) {
                                dup = true;
                                break;
                            }
                            j += 1;
                        }
                        if !dup && n < seen.len() {
                            seen[n] = (qx, qy, qz);
                            n += 1;
                        }
                    }
                    k += 1;
                }
            }
            let mut i = 0;
            while i < n {
                let (px, py, pz) = seen[i];
                set_block_i32(px, py, pz, AIR);
                record_edit(px, py, pz, AIR);
                i += 1;
            }
        }
        d += 1;
    }
}

/// Java's fire odds for a block, (encouragement, flammability), from the wiki's
/// table (minecraft.wiki/w/Fire#Spread): planks, fences and wood (here the
/// crafting table) 5 and 20, logs 5 and 5, leaves and wool 30 and 60, TNT
/// 15 and 100, grass and flowers 60 and 100.
fn fire_odds(b: u8) -> (u8, u8) {
    match kind_of(b) {
        WOOD => (5, 5),
        PLANK | FENCE | CRAFT_TABLE => (5, 20),
        LEAVES | WOOL | ORANGE_WOOL..=BLACK_WOOL => (30, 60),
        TNT => (15, 100),
        TALL_GRASS | FLOWER_R | FLOWER_Y => (60, 100),
        _ => (0, 0),
    }
}

#[inline]
fn is_flammable(b: u8) -> bool {
    fire_odds(b).1 > 0
}

/// What a block is to a flame (flame::Cell).
pub(crate) fn fire_cell(b: u8) -> flame::Cell {
    let (ignite, burn) = fire_odds(b);
    flame::Cell {
        empty: b == AIR,
        ignite,
        burn,
        // A full solid top: not air, a fluid, a plant, a part-block, leaves or
        // the thin things that only look like blocks.
        sturdy: b != AIR
            && !is_water(b)
            && !is_lava(b)
            && !world::is_cross_plant(b)
            && !is_small_block(b)
            && !matches!(b, LEAVES | CACTUS),
        infinite: b == CINDERSTONE,
        tnt: b == TNT,
    }
}

#[inline]
fn is_lava(b: u8) -> bool {
    b == LAVA || (b >= LAVA_F1 && b <= LAVA_F3)
}

#[inline]
fn lava_level(b: u8) -> u8 {
    if b == LAVA {
        0
    } else if b >= LAVA_F1 && b <= LAVA_F3 {
        b - LAVA_F1 + 1
    } else {
        LAVA_MAX_RUN + 1
    }
}

#[inline]
fn lava_of_level(level: u8) -> u8 {
    LAVA_F1 + level - 1
}

#[inline]
fn is_stairs(b: u8) -> bool {
    b >= STAIRS_N && b <= STAIRS_W
}

/// Drawn per-block instead of meshed, and see-through to the mesher so the
/// blocks behind them still emit their faces.
#[inline]
fn is_small_block(b: u8) -> bool {
    shape::is_shape(b)
}

/// The block id of a cell without its state: what the inventory, recipes,
/// hardness and drops talk about (bstate.rs).
#[inline(always)]
fn kind_of(b: u8) -> u8 {
    bstate::kind_of(b)
}

/// True for white or any colored wool kind.
#[inline]
fn is_wool(b: u8) -> bool {
    let k = kind_of(b);
    k == WOOL || (k >= ORANGE_WOOL && k <= BLACK_WOOL)
}

/// Wool color index (0 white .. 15 black), matching `tex::WOOL_COLOR_RGB`.
#[inline]
fn wool_color(b: u8) -> u8 {
    let k = kind_of(b);
    if k == WOOL {
        0
    } else if k >= ORANGE_WOOL && k <= BLACK_WOOL {
        k - ORANGE_WOOL + 1
    } else {
        0
    }
}

/// Material row for a wool kind: white uses the existing wool tile CLUT;
/// colored wools use the extra rows past the atlas tiles.
#[inline]
fn wool_material(b: u8) -> u8 {
    let k = kind_of(b);
    if k == WOOL {
        tex::T_WOOL
    } else if k >= ORANGE_WOOL && k <= BLACK_WOOL {
        tex::WOOL_MATERIAL_BASE + (k - ORANGE_WOOL)
    } else {
        tex::T_WOOL
    }
}

/// Which stair id to place, given the yaw the player is facing. The high step
/// goes on the far side, so you always approach the low step.
fn stairs_for_yaw(yaw: u16) -> u8 {
    // Yaw is a Q12 angle; quarter turns at the diagonals so each facing owns 90
    // degrees. Yaw 0 looks along +Z.
    let q = (((yaw as i32 & 0x0FFF) + 512) >> 10) & 3;
    match q {
        0 => STAIRS_N,
        1 => STAIRS_E,
        2 => STAIRS_S,
        _ => STAIRS_W,
    }
}

// Flowing water. `WATER` (id 7) is a source, level 0; these seven are levels
// 1..7, one per block of distance travelled, exactly as Java stores them. They
// live above BLOCK_KINDS because they are never inventory items -- the 6-bit
// block field holds 0..63, so ids 54..60 were free.
const WATER_F1: u8 = 54;
const WATER_F7: u8 = WATER_F1 + 6;
/// Furthest a flow travels from its source before it runs out (Java: 7).
const WATER_MAX_RUN: u8 = 7;

/// Source or flow. Most of the engine wants "is this wet", not "which level".
#[inline]
fn is_water(b: u8) -> bool {
    b == WATER || (b >= WATER_F1 && b <= WATER_F7)
}

/// 0 for a source, 1..7 for flowing water, `WATER_MAX_RUN + 1` for anything
/// else so a non-water neighbour never reads as "closer to the source".
#[inline]
fn water_level(b: u8) -> u8 {
    if b == WATER {
        0
    } else if b >= WATER_F1 && b <= WATER_F7 {
        b - WATER_F1 + 1
    } else {
        WATER_MAX_RUN + 1
    }
}

#[inline]
fn water_of_level(level: u8) -> u8 {
    WATER_F1 + level - 1
}

// Recipe output sentinels: raise one tool's tier rather than granting an item.
const CRAFT_PICK: u8 = 255;
const CRAFT_AXE: u8 = 253;
const CRAFT_SHOVEL: u8 = 252;
const CRAFT_SWORD: u8 = 251;
// Recipe output sentinels for the armour pieces: out_qty is the tier (1 iron,
// 2 diamond), and the piece is an ordinary item (armor_item), worn from the
// inventory screen.
const CRAFT_HELMET: u8 = 247;
const CRAFT_CHEST: u8 = 248;
const CRAFT_LEGS: u8 = 249;
const CRAFT_BOOTS: u8 = 250;

/// The armour slot a recipe output sentinel makes a piece for.
fn armor_recipe_slot(out: u8) -> Option<usize> {
    if (CRAFT_HELMET..=CRAFT_BOOTS).contains(&out) {
        Some((out - CRAFT_HELMET) as usize)
    } else {
        None
    }
}
/// Inventory slots. INV and CHEST_INV are indexed BY BLOCK ID, so this must
/// cover the whole id space, not just the ids that happen to be items today --
/// it was 54 while ids ran to 53, and every id added since (slab 61, obsidian
/// 71, the potions at 80+) indexed past the end. Rust bounds-checks, so that is
/// a runtime panic the moment you select one, not silent corruption; the
/// compiler only caught it when a CONSTANT index finally went out of range.
///
/// 128 = the full 7-bit block field. Costs 148 bytes on INV and 2.4KB across
/// the 16 chest inventories.
const BLOCK_KINDS: usize = 128;

const _: () = assert!(
    inventory::TOOL_ITEM_BASE as usize + inventory::TOOL_ITEM_COUNT as usize
        <= bstate::RAIL_EXT_FIRST as usize
);
const _: () = assert!(
    inventory::TOOL_ITEM_BASE as usize + inventory::TOOL_ITEM_COUNT as usize
        <= CRAFT_HELMET as usize
);

// Worn-armour tier (0 none, 1 iron, 2 diamond) scales incoming combat damage.
/// Per piece (helmet, chestplate, leggings, boots) for iron and diamond, from
/// minecraft.wiki/w/Armor: defense points, toughness, durability.
const ARMOR_POINTS: [[i32; 4]; 2] = [[2, 6, 5, 2], [3, 8, 6, 3]];
const ARMOR_TOUGH: [i32; 2] = [0, 2];
const ARMOR_DUR: [[u16; 4]; 2] = [[165, 240, 225, 195], [363, 528, 495, 429]];
/// Tool durability by tier, wood / stone / iron / diamond
/// (minecraft.wiki/w/Sword#Statistics, Pickaxe).
const TOOL_DUR: [u16; 5] = [0, 59, 131, 250, 1561];
/// Bow 384, fishing rod 64, flint and steel 64 (minecraft.wiki/w/Bow,
/// Fishing_Rod, Flint_and_Steel).
const ITEM_DUR: [(u8, u16); 3] = [(BOW, 384), (FISHING_ROD, 64), (FLINT_STEEL, 64)];

/// The tier (0 iron, 1 diamond) and slot (0 helmet .. 3 boots) of an armour
/// piece kind, None for anything else.
fn armor_piece(item: u8) -> Option<(usize, usize)> {
    if item >= ARMOR0 && item < ARMOR0 + ARMOR_KINDS {
        let k = (item - ARMOR0) as usize;
        Some((k / 4, k % 4))
    } else {
        None
    }
}

/// The kind of the armour piece of `tier` (0 iron, 1 diamond) for `slot`.
fn armor_item(tier: usize, slot: usize) -> u8 {
    ARMOR0 + (tier * 4 + slot) as u8
}

/// The atlas tile of the armour piece for `slot`, drawn in neutral greys.
fn armor_tile(slot: usize) -> u8 {
    match slot {
        0 => tex::T_I_HELMET,
        1 => tex::T_I_ARMOR,
        2 => tex::T_I_LEGGINGS,
        _ => tex::T_I_BOOTS,
    }
}

/// The tint of a tier's armour, iron grey or diamond cyan.
fn armor_tint(tier: usize) -> (u8, u8, u8) {
    if tier == 0 {
        (146, 146, 152)
    } else {
        (90, 220, 220)
    }
}

/// Defense points and toughness of the pieces still worn.
fn armor_points(_p: &Player) -> (i32, i32) {
    let (mut pts, mut tough) = (0, 0);
    let mut k = 0;
    while k < 4 {
        let st = unsafe { STOCK.armor[k] };
        if !st.is_empty() && st.durability > 0 {
            if let Some((t, _)) = armor_piece(st.item) {
                pts += ARMOR_POINTS[t][k];
                tough += ARMOR_TOUGH[t];
            }
        }
        k += 1;
    }
    (pts, tough)
}

/// Armour takes a hit of `raw` damage: each worn piece loses max(1, raw / 4)
/// uses (minecraft.wiki/w/Durability#Armor durability). A piece at 0 breaks
/// and is gone.
fn wear_armor(_p: &mut Player, raw: i32) {
    if raw <= 0 || crate::mode::creative() {
        return;
    }
    let loss = (raw / 4).max(1) as u16;
    let mut k = 0;
    while k < 4 {
        unsafe {
            let st = STOCK.armor[k];
            if !st.is_empty() && st.durability > 0 {
                let mut s = st;
                if s.damage(loss) {
                    STOCK.armor[k] = inventory::ItemStack::EMPTY;
                    sfx::break_block();
                } else {
                    STOCK.armor[k] = s;
                }
            }
        }
        k += 1;
    }
}

/// A tool of `class` is used `uses` times (minecraft.wiki/w/Durability: 1 for
/// a block that does not break instantly, 1 for a sword hit). Durability is
/// on the held item stack; at 0 the stack breaks and is gone.
fn wear_tool(_p: &mut Player, class: u8, uses: u16) {
    if crate::mode::creative() || class == TOOL_NONE {
        return;
    }
    if legacy::active() {
        legacy::wear_tool(class, uses);
        return;
    }
    let item = held_item();
    let Some((c, _tier)) = inventory::tool_item_info(item) else {
        return;
    };
    if c != class {
        return;
    }
    let before = held_stack();
    let max = inventory::item_max_durability(item);
    let mut s = before;
    if s.durability == 0 || s.durability > max {
        s.durability = max;
    }
    let d0 = s.durability;
    if s.damage(uses) {
        unsafe { *STOCK.selected_stack_mut() = inventory::ItemStack::EMPTY };
        sfx::break_block();
        unsafe {
            EQUIP_MSG = "TOOL BROKE";
            EQUIP_T = 100;
        }
        hotbar_sync_sync_kind();
    } else {
        unsafe { *STOCK.selected_stack_mut() = s };
        let warn = (max / 10).max(4);
        if d0 > warn && s.durability <= warn {
            unsafe {
                EQUIP_MSG = "TOOL ALMOST BROKEN";
                EQUIP_T = 100;
            }
        }
    }
}

/// One use of the current bow, rod or flint and steel; durability lives on
/// the held stack and the stack breaks at zero.
fn wear_item(_p: &mut Player, item: u8) {
    if crate::mode::creative() {
        return;
    }
    if held_item() != item {
        return;
    }
    let max = inventory::item_max_durability(item);
    if max == 0 {
        return;
    }
    let mut s = held_stack();
    if s.durability == 0 || s.durability > max {
        s.durability = max;
    }
    s.durability -= 1;
    if s.durability == 0 {
        unsafe { *STOCK.selected_stack_mut() = inventory::ItemStack::EMPTY };
        sfx::break_block();
        hotbar_sync_sync_kind();
    } else {
        unsafe { *STOCK.selected_stack_mut() = s };
        if s.durability <= 2 {
            unsafe {
                EQUIP_MSG = "ITEM ALMOST BROKEN";
                EQUIP_T = 100;
            }
        }
    }
}

/// Kept for the old save bridge / callers; stack durability is per item now.
pub(crate) fn full_durability(_p: &mut Player) {}

/// Kept for the recipe screen; tiered recipes can always be crafted again.
pub(crate) fn tier_full(_p: &Player, _out: u8, _tier: u8) -> bool {
    false
}

// Blocks the hotbar lets you select and place (building set; ores/fluids excluded).
// SEEDS is selectable but plants a crop instead of placing a block (see place path).
const PLACEABLE: [u8; 68] = [
    GRASS,
    DIRT,
    STONE,
    COBBLE,
    SLAB,
    STAIRS_N,
    BRICK,
    OBSIDIAN,
    CINDERSTONE,
    SINK_SAND,
    LUMISTONE,
    VOID_STONE,
    WOOD,
    PLANK,
    FENCE,
    LEAVES,
    SAND,
    SNOW,
    GLASS,
    WOOL,
    FLINT_STEEL,
    VOID_EYE,
    BOTTLE,
    POTION_SPEED,
    POTION_STRENGTH,
    POTION_REGEN,
    POTION_FIRE,
    LADDER,
    DOOR_C,
    CRAFT_TABLE,
    CHEST,
    FURNACE,
    JUKEBOX,
    SIGN,
    ENCHANT,
    BED,
    WIRE,
    TORCH,
    RSTORCH,
    LEVER,
    PISTON,
    TNT,
    CACTUS,
    SEEDS,
    SAPLING,
    WHEAT_ITEM,
    BONEMEAL,
    BOW,
    FISHING_ROD,
    BUCKET,
    WATER_BUCKET,
    LAVA_BUCKET,
    ORANGE_WOOL,
    MAGENTA_WOOL,
    LIGHT_BLUE_WOOL,
    YELLOW_WOOL,
    LIME_WOOL,
    PINK_WOOL,
    GRAY_WOOL,
    LIGHT_GRAY_WOOL,
    CYAN_WOOL,
    PURPLE_WOOL,
    BLUE_WOOL,
    BROWN_WOOL,
    GREEN_WOOL,
    RED_WOOL,
    BLACK_WOOL,
    RAIL,
];

// Spawn column, in world block coords.
/// Spawn on GRASS instead of in the desert.
///
/// The hardcoded spawn sits at temperature 211 and desert starts at 191, so
/// every screenshot this project has ever produced was beige, and a visual
/// audit called the world "a beige staircase quarry". Measured over 184,041
/// samples of the real noise field the world is 65.2% plains, 19.0% snow and
/// 15.8% desert -- the fixed point simply landed in one of the desert patches.
/// world::pick_spawn hunts outward from SPAWN_BX/BZ for an open, flat plains
/// REGION, entirely from noise, before a single chunk is generated.
///
/// It is OFF, and that is a measured budget decision rather than a taste one:
///     desert                         world pass 592,246   29.7 fps
///     green, no vegetation          world pass 495,577   29.6 fps
///     green, trees only             world pass 770,215   23.5 fps
///     green, decorations only       world pass 676,862   24.6 fps
///     green, trees + decorations    world pass 959,953   18.8 fps
///
/// The green terrain itself is NOT expensive; it is slightly cheaper than the
/// desert on this route. An earlier four-build decomposition claimed a 205K
/// GRASS-over-DIRT terrace cost. That test was confounded: changing the surface
/// to DIRT made maybe_decoration return early, silently removing every plant.
/// Remapping only grass SIDE faces to dirt then changed essentially nothing
/// (959,953 -> 961,601), proving there was no terrace cost to merge away.
///
/// Trees add ~275K cycles in isolation and decorative plants ~181K. The costs
/// are not additive because trees replace some decorations and change what is
/// visible. Density can trade appearance for speed: tree gates 90/340 plus 5%
/// decorations reached 26.7 fps, but looked nearly empty. Keep the shipped
/// desert until that visual/performance choice is made deliberately.
///
/// Made deliberately 2026-08-01: green. Standing at the green spawn facing
/// the near tree measures 20 fps; open views keep the 30 lock. The cost is
/// being near trees, not the spawn -- any play session heads for the trees
/// anyway, so the desert only deferred the same bill and added a walk.
const SPAWN_GREEN: bool = true;
/// Where the spawn HUNT starts, not the spawn itself.
const SPAWN_BX: i32 = 8;
const SPAWN_BZ: i32 = 8;
// Respawn point in world block coords; defaults to spawn, moved by sleeping in a bed.
/// The resolved world spawn, filled in by world::pick_spawn at boot.
static mut WORLD_BX: i32 = SPAWN_BX;
static mut WORLD_BZ: i32 = SPAWN_BZ;
static mut RESPAWN_BX: i32 = SPAWN_BX;
static mut RESPAWN_BZ: i32 = SPAWN_BZ;

const OT_LEN: usize = 1024;
const MAX_QUADS: usize = 1536;
const RECIP_LEN: usize = (FAR_Z + 1) as usize; // 1/z table for the perspective divide
                                               // Profiling toggles (ship = all false; const-folded, zero runtime cost). Flip one
                                               // to true and read `cmd_log fills=N` from `make smoke` as a CPU dynamometer:
                                               // the fill count is a continuous metric, where the vsync-quantised fps readout
                                               // only moves in 60/N steps and hides real gains.
const PROFILE_SKIP_WORLD: bool = false; // skip world face render (isolate world cost)
const PROFILE_SKIP_SUBMIT: bool = false; // build OT but skip GPU draw (isolate fill cost)
const PROFILE_SKIP_TITLE: bool = false; // TEMP: bypass the title screen for headless in-game captures
const FORCE_TIME: i32 = -1;
const SHOW_FPS: bool = false;
const VISTA_VIEW: bool = false;
const VISTA_YAW: u16 = 0x0500;
// TEMP capture knob: when >= 0 the spawn search also requires this biome id
// (world::B_*) so headless captures can inspect grass/leaves/water/snow. -1 = off.
const CAPTURE_BIOME: i32 = -1;
// TEMP capture knob: force one of each mob kind in a row facing the camera.
const MOB_LINEUP: bool = false;
// TEMP capture knob: on an early frame, place a row of the once-corrupted
// placeable blocks (wool/ladder/cobble/enchant + bed/tnt) in front of spawn to
// verify the 6-bit face-word fix renders them as themselves.
const PLACE_TEST: bool = false;
// TEMP capture knob: grow a small field of young/ripe wheat + saplings ahead of
// spawn (and aim the camera at it) to verify the cross-sprite plant billboards.
const PLANT_TEST: bool = false;
// TEMP capture knob: (on, tab, filter). Stocks a few planks and sticks, then
// forces the crafting menu open on the given tab with the affordability filter
// as given, so headless captures can verify the tabbed menu. Use with
// PROFILE_SKIP_TITLE.
const CRAFT_TEST: (bool, usize, bool) = (false, 0, false);
// Fixed-pose render harness (ship = false). Bypasses the menu, pins the
// player at the spawn surface with an exact yaw/pitch, places a two-block
// tower with two ordinary edits, then freezes all input. The scene is STATIC
// after ~frame 50, so a capture at ANY later step count shows the same image
// -- which makes A/B comparisons between builds trustworthy (demo-script
// captures are not: input is per frame, sim per vblank, so build speed shifts
// what scene a given step count lands on). Built for the steep-pitch
// ground-coverage bug: POSE_PITCH -1024 reproduces it, -512 is the control.
const POSE_TEST: bool = false;
const POSE_PITCH: i16 = -1024;
const POSE_YAW: u16 = 0;
// Block-face direction vectors, shared by mesh build and render.
const DIRS: [(i32, i32, i32); 6] = [
    (1, 0, 0),
    (-1, 0, 0),
    (0, 1, 0),
    (0, -1, 0),
    (0, 0, 1),
    (0, 0, -1),
];
const PICK_RANGE: i32 = BLOCK * 9 / 2; // 4.5-block block reach (Java survival)
/// Melee and feeding reach: 3 blocks, Java's entity_interaction_range
/// (minecraft.wiki/w/Attribute).
const ENTITY_REACH: i32 = 3 * BLOCK;
const MOVE_DEADZONE: i16 = 60;
const LOOK_DEADZONE: i16 = 60;
// Live settings, tweakable from either SETTINGS card and persisted in their
// own normal memory-card file (separate from the world save).
static mut SET_MOVE_DZ: i16 = MOVE_DEADZONE;
static mut SET_LOOK_DZ: i16 = LOOK_DEADZONE;
static mut SET_LOOK_PCT: i32 = 100; // horizontal look-speed scale, percent
static mut SET_LOOK_PCT_Y: i32 = 100; // vertical look-speed scale, percent
static mut SET_INVERT_Y: bool = false;
static mut SET_BOBBING: bool = false; // walk camera sway/roll, off by default
static mut SET_COORDS: bool = false; // always show the XYZ/FPS readout
static mut SET_SPRINT_TOGGLE: bool = false; // L3 toggles sprint instead of auto-clearing
static mut SET_SNEAK_TOGGLE: bool = false; // Circle toggles sneak instead of holding it
/// Latched sneak state for the toggle option (session only).
static mut SNEAK_LATCH: bool = false;
const SETTINGS_FILE: &str = "BESLES-00000VOXSET1";
const SETTINGS_TITLE: &str = "VoXide Settings";
const ACT_FORWARD: usize = 0;
const ACT_BACK: usize = 1;
const ACT_LEFT: usize = 2;
const ACT_RIGHT: usize = 3;
const ACT_SNEAK: usize = 4;
const VOXIDE_ACTIONS: ActionMap<5> = ActionMap::new([
    ActionBinding::new(button::UP, 0),
    ActionBinding::new(button::DOWN, 0),
    ActionBinding::new(button::LEFT, 0),
    ActionBinding::new(button::RIGHT, 0),
    ActionBinding::new(button::CIRCLE, 0),
]);
static mut SETTINGS_PROFILE: Profile<5, 0> = Profile::new(VOXIDE_ACTIONS);
static mut SETTINGS_DIRTY: bool = false;
/// Game flag: the tutorial is switched off. Clear means on, so older records
/// keep it. Bit 1 is taken: earlier builds marked "controls seen" with it.
const TUTORIAL_OFF: u8 = 1 << 2;
/// Default UI SAFE AREA level for a fresh profile: 1 = 90%.
const UI_SAFE_DEFAULT: u8 = 1;
/// Game flag: walk view-bobbing is enabled. Clear means off, so older records
/// default to level camera.
const BOBBING_ON: u8 = 1 << 3;
/// Game flag: the normal XYZ + FPS readout is shown.
const COORDS_ON: u8 = 1 << 4;
/// Game flag: L3 toggles sprint.
const SPRINT_TOGGLE_ON: u8 = 1 << 5;
/// Game flag: Circle toggles sneak.
const SNEAK_TOGGLE_ON: u8 = 1 << 6;
static mut SETTINGS_SAVE_STATUS: &str = "";
/// The player has been told the card is blank and pressed SAVE SETTINGS again.
static mut SETTINGS_FORMAT_OK: bool = false;
/// SETTINGS_SAVE_STATUS after a blank card was refused.
const SETTINGS_BLANK_CARD: &str = "BLANK CARD";
const CARD_CHANGED: &str = "CARD CHANGED - NOT SAVED";

psx_telemetry::receipts! {
/// Read-only settings receipt: magic, version, size, menu context, selected
/// row, dirty, save result, move deadzone, 0 (once the controls-seen flag) and menu page.
/// Context is world=0, title=1, title settings tree=2, controls card=3, pause
/// tree=4, other=5. Page is the open page of the options tree (menus.rs `Page`:
/// pause=0, options=1, video=2, sound=3, sticks=4, gameplay=5, cheats=6) and 0
/// outside it; selected is the cursor row within that page. Save result is
/// none=0, saved=1, failed=2, blank card refused=3. Then the line under the menu
/// (`msg_code`), and a summary of the world the journeys check while the game
/// is paused (refreshed each paused frame, held while playing): item count,
/// hotbar slot 1, mobs alive, the world clock, flags (rain 1, thunder 2, fly 4,
/// god mode 8, coordinates 16, any armour worn 32), experience, live particles,
/// live drops and the sim tick. Gameplay never reads this block.
#[used]
#[no_mangle]
pub static mut VOXIDE_SETTINGS_STATE: [u32; 21] =
    [u32::from_le_bytes(*b"VSET"), 3, 84, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
}

/// A saved world was picked from the title's PLAY GAME list: `main` loads the
/// card's save once the world around the player is set up, by the same
/// `load_game` the game menu's LOAD WORLD runs.
static mut TITLE_LOAD: bool = false;
static mut TITLE_LOAD_SLOT: u8 = 0;
/// What the title last found on the card, for the telemetry receipt.
static mut TITLE_PROBE: save::Probe = save::Probe::NoCard;
/// The save the title offered could not be read back: shown under the buttons
/// until the player opens the world list again.
static mut TITLE_UNREADABLE: bool = false;
/// A demo picked from the title (Triangle DEMOS list or title-song-end CD
/// attract mode) starts in the gameplay pass below instead of a world.
static mut TITLE_DEMO: bool = false;
static mut TITLE_DEMO_SLOT: u8 = 0;
static mut TITLE_DEMO_CD: bool = false;
static mut TITLE_DEMO_INDEX: usize = 0;
/// The title's ATTRACT MODE button asked for a continuous demo loop: natural
/// demo ends chain straight into the next demo until real pad input.
static mut TITLE_ATTRACT: bool = false;
/// Short warning banner on the title after a stopped/removed-disc demo.
static mut TITLE_NOTICE: &str = "";
static mut TITLE_NOTICE_T: u16 = 0;

#[inline(never)]
#[optimize(size)]
fn set_title_notice(msg: &'static str) {
    unsafe {
        TITLE_NOTICE = msg;
        TITLE_NOTICE_T = 180;
    }
}

/// Map a demo load failure to the title warning banner.
#[inline(never)]
#[optimize(size)]
fn set_demo_load_notice(e: demo_run::LoadFailure) {
    match e {
        demo_run::LoadFailure::DiscRemoved => set_title_notice("DEMO STOPPED: INSERT GAME DISC"),
        demo_run::LoadFailure::NoCard => set_title_notice("NO MEMORY CARD IN SLOT 1"),
        demo_run::LoadFailure::BadDemo => set_title_notice("BAD DEMO"),
    }
}

/// Record a picked demo in the title request globals for the next gameplay
/// pass. `attract` keeps it chaining after each natural demo end.
#[inline(never)]
#[optimize(size)]
fn request_demo(choice: demo_run::AttractDemo, attract: bool) {
    unsafe {
        TITLE_DEMO = true;
        TITLE_ATTRACT = attract;
        match choice {
            demo_run::AttractDemo::Cd(index) => {
                TITLE_DEMO_CD = true;
                TITLE_DEMO_INDEX = index;
            }
            demo_run::AttractDemo::Card(slot) => {
                TITLE_DEMO_CD = false;
                TITLE_DEMO_SLOT = slot;
            }
        }
    }
}

/// Pick a demo for the title button or continuous attract loop and report
/// whether one was available (setting the warning notice when not).
#[inline(never)]
#[optimize(size)]
fn request_attract(seed: u32, attract: bool, missing_disc_msg: &'static str) -> bool {
    if let Some(choice) = demo_run::pick_title_attract(seed) {
        request_demo(choice, attract);
        return true;
    }
    if !music::disc_is_game() {
        set_title_notice(missing_disc_msg);
    } else {
        set_title_notice("NO DEMOS AVAILABLE");
    }
    false
}

/// Natural end of a continuous-attract demo: pick the next demo unless real
/// pad input arrived on this frame. Returns true when the next demo is queued.
#[inline(never)]
#[optimize(size)]
fn attract_next_demo(frame: u32, real_prev: ButtonState) -> bool {
    let state = poll_pad();
    if demo_run::real_input(&state, real_prev) {
        return false;
    }
    let seed = frame.wrapping_mul(2_654_435_761) ^ interrupts::vblank_count();
    request_attract(seed, true, "DEMO STOPPED: REINSERT GAME DISC")
}

psx_telemetry::receipts! {
/// The title row's state as a number for the gate receipt: none 0 (not on the
/// title), a save 1, no card 2, no save 3; 16 added when the save did not read.
fn title_load_code() -> u32 {
    let base = match unsafe { TITLE_PROBE } {
        save::Probe::Save => 1,
        save::Probe::NoCard => 2,
        save::Probe::NoSave => 3,
    };
    base | (unsafe { TITLE_UNREADABLE } as u32) << 4
}
}

psx_telemetry::receipts! {
/// What the line under the menu says, as a number: none 0, saving 1, saved 2,
/// blank card 3, no card 4, card full 5, card removed 6, save failed 7, loaded 8,
/// no save on the card 9, other 10, changed card 11, unreadable save 12.
fn msg_code(m: &str) -> u32 {
    match m {
        "" => 0,
        "SAVING - DO NOT REMOVE THE CARD" => 1,
        "SAVED" => 2,
        "BLANK CARD: SAVE AGAIN TO FORMAT" | "BLANK CARD: X AGAIN TO FORMAT" => 3,
        "NO MEMORY CARD IN SLOT 1" => 4,
        "MEMORY CARD FULL" => 5,
        "CARD REMOVED - NOT SAVED" => 6,
        "SAVE FAILED - CHECK THE CARD" => 7,
        CARD_CHANGED => 11,
        "LOADED" => 8,
        "NO SAVE ON THIS CARD" => 9,
        "SAVE CANNOT BE READ" => 12,
        _ => 10,
    }
}
}

psx_telemetry::receipts! {
/// `world` is the player and the world clock when a world is up and paused.
#[optimize(size)]
#[inline(never)]
fn publish_settings(context: u32, selected: usize, page: u32, world: Option<(&Player, u32)>) {
    unsafe {
        let mut state = core::ptr::read_volatile(core::ptr::addr_of!(VOXIDE_SETTINGS_STATE));
        state[1] = 3;
        state[2] = 84;
        state[3] = context;
        state[4] = selected as u32;
        state[5] = SETTINGS_DIRTY as u32;
        state[6] = match SETTINGS_SAVE_STATUS { "SAVED" => 1, "FAILED" => 2, SETTINGS_BLANK_CARD => 3, "CANCELLED" => 4, _ => 0 };
        state[7] = SET_MOVE_DZ as u32;
        state[8] = 0; // was the controls-seen flag; no longer read or written
        state[9] = page;
        state[10] = msg_code(OPT_MSG);
        state[20] = if context == 1 { title_load_code() } else { 0 };
        if let Some((p, day)) = world {
            let mut items = 0u32;
            let mut i = 0;
            while i < inventory::INV_SLOTS {
                items += STOCK.slots[i].count as u32;
                i += 1;
            }
            let mut live = 0u32;
            i = 0;
            while i < MAX_PARTICLES {
                live += (PART_LIFE[i] != 0) as u32;
                i += 1;
            }
            let mut drops = 0u32;
            i = 0;
            while i < MAX_DROPS {
                drops += (DROP_ITEM[i] != AIR) as u32;
                i += 1;
            }
            state[11] = items;
            state[12] = STOCK.slots[0].item as u32;
            state[13] = mob::alive_count();
            state[14] = day;
            state[15] = weather::raining() as u32
                | (weather::thundering() as u32) << 1
                | (p.fly as u32) << 2
                | (cheat::god() as u32) << 3
                | (cheat::hud() as u32) << 4
                | (STOCK.armor.iter().any(|s| !s.is_empty()) as u32) << 5;
            state[16] = p.xp as u32;
            state[17] = live;
            state[18] = drops;
            state[19] = SIM_TICK;
        }
        core::ptr::write_volatile(core::ptr::addr_of_mut!(VOXIDE_SETTINGS_STATE), state);
    }
}
}
// Sim ticks the first forward push stays "armed"; a second push inside it
// latches sprint. 0.4 s: the 12 frames it was written as at 30 Hz, now that a
// tick is 1/60 s (Java's double-tap window is 7 game ticks, 0.35 s).
const DOUBLE_TAP_FRAMES: u8 = ms(400) as u8;

// Player physics, in world units (BLOCK = 64). Dimensions match Java Edition
// (1 block = 64 units): eye 1.62, height 1.8, width 0.6. Gravity/jump/speed are
// felt, but tuned to Java's real numbers where those are measurable.
const EYE_HEIGHT: i32 = 104; // 1.62 blocks (Java standing eye)
const PLAYER_HALF_W: i32 = 19; // 0.6-block-wide collision box (Java 0.6)
const PLAYER_HEIGHT: i32 = 115; // 1.8 blocks tall (Java)
/// Auto-step height: a grounded player walks up slabs and the half-block
/// levels of stairs. Full blocks (64 units) still stop the player.
const PLAYER_STEP_UP: i32 = BLOCK / 2;
                                // Movement follows Java Edition's measured speeds, converted to sim ticks by
                                // units.rs. Horizontal speeds are Q8 world units a tick with the remainder
                                // carried in x_frac/z_frac; vertical velocity is Q8 too (VY_SHIFT), so every
                                // value below is exact to 1/256 of a unit a tick.
const VY_SHIFT: u32 = 8;
/// Walking: 4.317 blocks/s (minecraft.wiki/w/Walking#Speed).
const WALK_Q8: i32 = units::cbps_q8(432);
/// Sprinting is 1.3x, 5.612 blocks/s (minecraft.wiki/w/Sprinting#Usage).
const SPRINT_PCT: i32 = 130;
/// Sneaking is 0.3x (minecraft.wiki/w/Attribute, sneaking_speed 0.3).
const SNEAK_PCT: i32 = 30;
/// In water: 1.97 blocks/s partly submerged, 3.918 sprint-swimming
/// (minecraft.wiki/w/Swimming).
const SWIM_Q8: i32 = units::cbps_q8(197);
const SPRINT_SWIM_Q8: i32 = units::cbps_q8(392);
/// Creative flight: 10.92 blocks/s, 21.6 sprinting (minecraft.wiki/w/Flying).
const FLY_Q8: i32 = units::cbps_q8(1092);
const SPRINT_FLY_Q8: i32 = units::cbps_q8(2160);
/// Creative fly, vertical: 7.49 blocks/s (minecraft.wiki/w/Transportation,
/// vertical transportation table), 8 units a tick.
const FLY_SPEED: i32 = (units::cbps_q8(749) + 128) >> 8;
/// Gravity and air drag, Java's 0.08 blocks/tick^2 and 0.98 a tick
/// (minecraft.wiki/w/Entity#Motion) spread over three sim ticks: 0.98^(1/3)
/// = 1 - 55/8192 of the velocity kept each tick, and the pull that gives the
/// same terminal velocity, 78 blocks/s (Java 78.4).
const GRAVITY: i32 = 145;
const DRAG_8192: i32 = 55;
/// Jump impulse: 9.5 blocks/s, which peaks at 1.25 blocks under the gravity
/// above (Java 1.2522, minecraft.wiki/w/Jumping) and lands 0.57 s later
/// (Java's discrete 20 Hz arc lands after 12 ticks, 0.6 s).
const JUMP_VY: i32 = 2606;
/// Ladders: 2.35 blocks/s up, at most 3.0 down (minecraft.wiki/w/Ladder#Climbing).
const LADDER_UP: i32 = units::cbps_q8(235);
const LADDER_DOWN: i32 = units::cbps_q8(300);
/// Swimming up while holding jump: 2.23 blocks/s (minecraft.wiki/w/Transportation,
/// "ascending by holding jump" in a water column, Java). The stroke reaches it
/// in 0.04 s; the sink when not stroking is uncited and kept at 2.8 blocks/s.
const SWIM_UP: i32 = units::cbps_q8(223);
const SWIM_ACCEL: i32 = units::cbps2_q8(5625);
const SWIM_DRAG: i32 = units::cbps2_q8(1406);
const SWIM_SINK: i32 = units::cbps_q8(281);
/// Stick look: full push turns 117 deg/s yaw and 98 deg/s pitch at LOOK
/// SPEED 100%, which scales both. Java has no controller and no Bedrock or
/// Legacy Console default turn rate is documented; these are 30% over the
/// 90 / 75 deg/s the code was first written for, Manny's call after playing
/// 0.2.0 on a console (it felt slow to turn).
const LOOK_YAW_Q8: i32 = units::dps_q8(117);
const LOOK_PITCH_Q8: i32 = units::dps_q8(98);


// Day/night: a full cycle is DAY_LEN sim ticks, Java's 20 minutes (24,000
// game ticks, minecraft.wiki/w/Daylight cycle). LIGHT (0..128) scales the
// global sky light; NIGHT_LIGHT keeps night dim but not pitch black. Sky colour
// lerps between night and day by brightness.
const DAY_LEN: u32 = units::java_ticks(24_000) as u32;
const NIGHT_LIGHT: i32 = 38;
// Java's plains biome sky_color is 0x78A7FF. The old (82,130,190) was a dull,
// slightly green-leaning blue that read as late afternoon at altitude.
const SKY_DAY: (i32, i32, i32) = (120, 167, 255);
/// The ZENITH is tracked separately from the horizon rather than derived from
/// it. Deriving it meant a warm sunset horizon dragged the whole dome brown.
const SKY_DAY_ZENITH: (i32, i32, i32) = (58, 110, 214);
const SKY_NIGHT_ZENITH: (i32, i32, i32) = (4, 6, 28);
const SKY_NIGHT: (i32, i32, i32) = (12, 18, 58);
const OVERCAST: (i32, i32, i32) = (118, 122, 126); // flat neutral grey a rainy sky washes toward

const EMPTY_QUAD: QuadTexturedMaterial = QuadTexturedMaterial {
    tag: 0,
    tex_window: 0,
    color_cmd: 0,
    v0: 0,
    uv0_clut: 0,
    v1: 0,
    uv1_tpage: 0,
    v2: 0,
    uv2: 0,
    v3: 0,
    uv3: 0,
};

const EMPTY_FLAT: QuadFlat = QuadFlat {
    tag: 0,
    color_cmd: 0,
    v0: 0,
    v1: 0,
    v2: 0,
    v3: 0,
};
const MAX_MOB_QUADS: usize = mob::CAP * 30 + mob::arrow_cap() * 6; // multi-box mob models

const RENDER_ARENAS: usize = 2;
/// Arena the CPU is currently building. The GPU may still be rasterising the
/// other arena, so every packet address reachable from an OT is double-buffered.
static mut RENDER_ARENA: usize = 0;
static mut OT: [OrderingTable<OT_LEN>; RENDER_ARENAS] =
    [OrderingTable::new(), OrderingTable::new()];
/// The sky keeps a chain of its own so it is queued ahead of the world chain.
/// Both are submitted only after the previous frame has finished: while the GPU
/// rasterises them, the CPU builds the next frame in the other arena.
static mut SKY_OT: [OrderingTable<2>; RENDER_ARENAS] = [OrderingTable::new(), OrderingTable::new()];
static mut QUADS: [[QuadTexturedMaterial; MAX_QUADS]; RENDER_ARENAS] =
    [[EMPTY_QUAD; MAX_QUADS], [EMPTY_QUAD; MAX_QUADS]];
static mut MOB_QUADS: [[QuadFlat; MAX_MOB_QUADS]; RENDER_ARENAS] =
    [[EMPTY_FLAT; MAX_MOB_QUADS], [EMPTY_FLAT; MAX_MOB_QUADS]];

const EMPTY_GOURAUD_TRI: TriTexturedGouraud = TriTexturedGouraud {
    tag: 0,
    tex_window: 0,
    color0_cmd: 0,
    v0: 0,
    uv0_clut: 0,
    color1: 0,
    v1: 0,
    uv1_tpage: 0,
    color2: 0,
    v2: 0,
    uv2: 0,
};
/// Close greedy faces are expanded into block-sized, clipped triangle cells.
/// Four maximum-size visible faces can all take the slow path without dropping
/// geometry; in normal play the high-water mark is far below this.
const MAX_NEAR_TRIS: usize = 1536;
static mut NEAR_TRIS: [[TriTexturedGouraud; MAX_NEAR_TRIS]; RENDER_ARENAS] = [
    [EMPTY_GOURAUD_TRI; MAX_NEAR_TRIS],
    [EMPTY_GOURAUD_TRI; MAX_NEAR_TRIS],
];
static mut NEAR_TRI_N: usize = 0;

/// Master switch for ambient occlusion. ON.
///
/// It shipped OFF, because measured vsync-locked it looked like this:
///   AO_ON=false                 1,209,154 cyc  2.14 vbl  28.0 fps
///   AO_ON=true                  1,712,599 cyc  3.03 vbl  19.8 fps
/// That was never AO's own weight. The loop body grew 1,134,651 -> 1,168,227,
/// about +34K or +3%; the rest was the vsync quantum, because the frame was
/// already at ~100% of its 2-vblank budget, so +3% tipped it to three vblanks
/// and the sim_n catch-up feedback locked it there.
///
/// Nor was +34K tunable. With AO_BAND=0 the compiler deletes the branch and the
/// profile is byte-identical to AO_ON=false, which pins the cost on the second
/// packet builder EXISTING inside emit_face -- inline(always) into a loop at the
/// edge of the R3000's 4KB instruction cache -- rather than on how often it runs.
///
/// What unblocked it was finding the headroom elsewhere: the far cull was
/// testing the bounding sphere's NEAREST point against FAR_Z while emit_face
/// discards on the average corner depth, so faces in that band paid a full GTE
/// projection to be thrown away. Culling on the centre reclaimed ~92K, nearly
/// three times what AO costs. Now:
///   AO_ON=false, after the cull fix   loop body 1,042,905   2.02 vbl  29.7 fps
///   AO_ON=true,  after the cull fix   loop body 1,060,124   2.02 vbl  29.7 fps
///
/// Honest limitation: greedy_plane computes AO at the four corners of the
/// MERGED rectangle and the merge is not AO-aware, so a 12x8 plate with one
/// occluded corner smears its gradient over twelve blocks where Minecraft
/// confines the contact shadow to one. Folding AO into the merge key would fix
/// it and multiply face count in a loop that is already 40% of the frame.
const AO_ON: bool = true;
/// Fog band past which faces stop paying for AO (bands are depth >> FOG_SHIFT,
/// so 4 is ~512 units, about a third of FAR_Z).
const AO_BAND: usize = 4;
/// Separate packet pool for the AO faces: a Gouraud textured quad is 13 data
/// words against the flat one's 9, so the two cannot share an array. Faces past
/// this cap draw flat rather than not at all.
const MAX_AO_QUADS: usize = 384; // 1024 -> 896 signs -> 768 -> 640 boxed edits -> 384 world boxes; overflow draws flat
static mut AO_QUADS: [[QuadTexturedGouraud; MAX_AO_QUADS]; RENDER_ARENAS] = [
    [QuadTexturedGouraud::EMPTY; MAX_AO_QUADS],
    [QuadTexturedGouraud::EMPTY; MAX_AO_QUADS],
];
static mut AO_N: usize = 0;
/// Scale a packed 24-bit GP0 colour by one corner's 2-bit AO level.
///
/// Each channel sits on its own byte, so a masked shift of the WHOLE word is a
/// per-channel shift -- a couple of ALU ops instead of three R3000 multiplies,
/// on a CPU with a slow `mult` and no divider. The factors are 100 / 81.25 /
/// 62.5 / 50 percent, the nearest cheap-shift fit to Minecraft's ramp.
///
/// Level 2 (exactly one occluder) is much the most common, so its factor is
/// what sets the scene's overall brightness. At 75% the terrain averaged 14%
/// darker than with AO off, which reads as gloom rather than as shading; 81.25%
/// keeps the contact shadows and costs two extra shifts on that one level.
#[inline(always)]
fn ao_shade(rgb: u32, level: u32) -> u32 {
    let half = (rgb >> 1) & 0x007F_7F7F;
    let eighth = (rgb >> 3) & 0x001F_1F1F;
    let sixteenth = (rgb >> 4) & 0x000F_0F0F;
    let hi = opaque(0u32.wrapping_sub((level >> 1) & 1)); // levels 2 and 3
    let lo = opaque(0u32.wrapping_sub(level & 1)); // levels 1 and 3
    let base = (rgb & hi) | (half & !hi);
    base.wrapping_add(eighth & lo & !hi)
        .wrapping_sub(eighth.wrapping_add(sixteenth) & hi & !lo)
}

/// Hide a value from LLVM so a mask or 0/1 flag built from a comparison stays
/// arithmetic. The R3000 has no conditional move, so LLVM lowers every
/// `select` it recognises to a branch and then duplicates the tails around
/// it. Keeping `ao_shade` and the former corner seal arithmetic took emit_faces from
/// 4,580 to 3,800 bytes of a 4 KB instruction cache. Emits no instruction.
#[inline(always)]
fn opaque(mut x: u32) -> u32 {
    // SAFETY: an empty asm body; `x` passes through unchanged.
    unsafe { core::arch::asm!("/* {0} */", inout(reg) x, options(pure, nomem, nostack)) };
    x
}

// Prepacked per-tile material words (borrowed idea: psx-gpu's
// TexturedPacketMaterial, built for hl-psx's hot paths). Window/CLUT/tpage
// words are LIGHT-independent -> built once at boot ([0]=opaque, [1]=blended);
// the tint-bearing colour command varies only by dir+LIGHT -> 12 words
// refreshed per frame. emit_face then just stores raw words.
static mut MAT_WIN: [[u32; tex::MATERIAL_COUNT]; 2] = [[0; tex::MATERIAL_COUNT]; 2];
static mut MAT_CLUT_HI: [[u32; tex::MATERIAL_COUNT]; 2] = [[0; tex::MATERIAL_COUNT]; 2];
static mut MAT_TPAGE_HI: [[u32; tex::MATERIAL_COUNT]; 2] = [[0; tex::MATERIAL_COUNT]; 2];
// Face colour command per (see-through, direction, DEPTH BAND). The depth axis
// is distance fog: without it the world just stops at FAR_Z against open sky,
// which the imposter cards used to paper over badly and nothing has since.
// Prebuilt per frame, so a face costs one extra index and no arithmetic.
// 16 bands of 128 depth units: FAR_Z is 1792, so bands 0..14 are in use and the
// index is a SHIFT. `depth * N / FAR_Z` would be a real division, and the R3000
// has no divider -- that was ~35 cycles on every face.
const FOG_BANDS: usize = 16;
const FOG_SHIFT: u32 = 7;
#[inline(never)]
fn advance_streaming(budgeted: bool) {
    // A crater the player can see: mesh its chunks now, as far as the frame's
    // spare time goes, instead of three slices a frame. One chunk is a few
    // dozen slices of a few tens of thousands of cycles each; at the ordinary
    // pace four of them were most of a second.
    if budgeted && world::blast_remesh_urgent(false) && world::blast_remesh_due() {
        world::blast_remesh_begin();
        let budget = slack::mesh_budget();
        let mut watch = slack::Stopwatch::start();
        world::gen_tick();
        let mut n = 0;
        while n < 64 {
            world::stream_tick_claim(true);
            n += 1;
            if watch.elapsed() >= budget || !world::blast_remesh_urgent(false) {
                break;
            }
        }
        world::blast_remesh_end();
        slack::mesh_done(watch.elapsed());
    }
    // Slices scale with the streaming BACKLOG and nothing else. Render-headroom
    // thresholds have been wrong here twice: the original tiers (240 quads /
    // 1000 faces / dt==1) are exceeded on every normal terrain frame, which
    // starved streaming to literal zero, and a softer 160/600 gate re-created
    // the same failure as a feedback loop -- meshing more terrain raises the
    // quad count, which trips the gate, which throttles meshing at exactly the
    // moment the frontier needs it. Backlog urgency is the honest signal.
    //
    // Demand arithmetic: a chunk is ~38 gen ticks (~40K cycles each) + ~60 mesh
    // ticks (~144K at MESH_CELL_BUDGET 2048), a boundary cross needs five fresh
    // chunks, and a sprint crosses every ~57 frames -- low-4s of sustained
    // slices. The split: NEAR work (a missing chunk within world::SEE_BLOCKS of the
    // player, or a player edit) would be visible pop-in, so it gets up to 6
    // slices. FAR-only work (the ring's outer band, in the fog) gets 3 -- slightly
    // under sprint demand on purpose, because a flat-out sprint promotes the
    // shortfall to near work within half a crossing and the burst absorbs it.
    // Idle: one cheap slice.
    //
    // On top of the tiers the frame clock holds slices back (see below): a
    // recorded walk had 78 of its 79 frames over the 30 fps quantum carry a
    // streaming burst, 200K to 800K cycles on top of a 600K render.
    let (near, far) = world::stream_backlog();
    // Slices a frame may take whatever the clock says: a hole the player could
    // see (a chunk within SEE_BLOCKS), then a player's edit, then nothing.
    let guaranteed = if near > 0 {
        STREAM_NEAR_SLICES
    } else if budgeted && world::blast_remesh_urgent(false) {
        // A crater the player can see that the burst above has not finished:
        // the slices it always had, whatever the clock says. The burst spends
        // the explosion's share of the frame's spare time; these keep the crater
        // coming in the frames where that share is spent.
        STREAM_CRATER_SLICES
    } else if world::edit_backlog() {
        STREAM_EDIT_SLICES
    } else {
        0
    };
    let urgent = guaranteed > 0;
    let stream_slices = if urgent {
        6
    } else if far > 0 {
        3
    } else {
        1
    };
    let mut sk = 0;
    while sk < stream_slices {
        // Past its guaranteed slices a frame only streams while the clock says
        // another slice fits before the 30 fps quantum. The ring's new row used to
        // arrive in one 6-slice burst at the far plane, where the fog is solid;
        // spread over the next frames, nearest chunk first, it is in before the
        // player is within SEE_BLOCKS of it. The title's world pump is not held
        // back.
        if budgeted && sk >= guaranteed && unsafe { slack::used() + STREAM_EST > STREAM_END } {
            if sk > 0 {
                break;
            }
            // A frame that cannot spare a slice still lets one through every
            // few frames, so a saturated scene does not starve the ring.
            let starved = unsafe {
                STREAM_STARVED += 1;
                STREAM_STARVED
            };
            if starved < STREAM_FORCE_AFTER {
                break;
            }
            // The forced slice is for a ring that would otherwise starve, not
            // for a frame already near its limit: on a saturated frame it
            // is the slice that tips it over the quantum (one late frame in
            // six in a heavy scene). So it waits for a frame with room for it
            // before the true frame limit (the tail still has to follow), and
            // goes anyway once STREAM_FORCE_HARD frames have starved.
            if starved < STREAM_FORCE_HARD
                && unsafe { slack::used() + STREAM_EST > FRAME_TICKS - STREAM_TAIL }
            {
                break;
            }
        }
        unsafe { STREAM_STARVED = 0 };
        let t0 = if budgeted { slack::used() } else { 0 };
        telemetry::stage_begin(ST_GEN);
        world::gen_tick();
        telemetry::stage_end(ST_GEN);
        world::stream_tick_claim(true);
        if budgeted {
            // The dearest slice of the last few frames: an 8th of it drains per
            // slice, so a lone heavy mesh slice is remembered a while.
            let dt = slack::used() - t0;
            unsafe { STREAM_EST = dt.max(STREAM_EST - STREAM_EST / 8) };
        }
        sk += 1;
    }
}

/// Counter ticks (system clock over 8) of the two-vblank frame the game holds
/// 30 fps with, and the last tick streaming may still be running at: the tail
/// that follows it (particles, the held item, the HUD, the present) and the
/// slice that overshoots its estimate take the rest. 14K ticks left 38 of a
/// recorded walk's frames over; 24K leaves 15.
const FRAME_TICKS: u32 = 141_000;
const STREAM_END: u32 = FRAME_TICKS - 24_000;
/// What a streaming slice is expected to cost, ticks; follows the measured
/// dearest of the recent ones.
static mut STREAM_EST: u32 = 18_000;
/// Consecutive frames whose first slice was held back.
static mut STREAM_STARVED: u8 = 0;
const STREAM_FORCE_AFTER: u8 = 6;
/// Starved frames after which a slice is forced whatever the frame holds, and
/// the ticks the tail (HUD, held item, particles, the present) needs after
/// streaming: about 60,000 cycles at its worst, 7,500 ticks, with margin.
const STREAM_FORCE_HARD: u8 = 24;
const STREAM_TAIL: u32 = 10_000;
/// Slices a frame with a visible hole, or with a player's edit in flight, may
/// take whatever the clock says. An edit's partial rebuild used to finish in two
/// frames and now takes about five (see world::edit_backlog).
const STREAM_NEAR_SLICES: usize = 3;
const STREAM_EDIT_SLICES: usize = 2;
/// The same for a visible crater still waiting for its mesh (world::blast_remesh_urgent).
const STREAM_CRATER_SLICES: usize = 3;

/// Precomputed GP0 colour words, now indexed by SKYLIGHT bucket as well as
/// blend mode, face direction and fog band. Four buckets multiplies the table
/// by four (768 words, 3KB) and keeps the per-face cost at one array read --
/// which is the only reason block light is affordable here at all.
static mut MAT_CCMD: [[[[u32; FOG_BANDS]; SHADES]; 2]; LIGHT_LEVELS] =
    [[[[0; FOG_BANDS]; SHADES]; 2]; LIGHT_LEVELS];
/// Face shades: Java shades a block's top, bottom, the two faces of one horizontal axis and the
/// two of the other, so six face directions take four rows of the table. `shade_of` maps one to
/// the other.
const SHADES: usize = 4;
/// The row of face direction `dir`: 0 and 1 share row 0, 2 (top) is row 1, 3 (bottom) row 2, 4 and
/// 5 row 3. Two bits a direction in a constant, so no table is read.
#[inline(always)]
const fn shade_of(dir: usize) -> usize {
    ((0xF90u32 >> (dir * 2)) & 3) as usize
}
/// A face direction of each row, for building it.
const SHADE_DIR: [usize; SHADES] = [0, 2, 3, 4];
const SKY_LEVELS: usize = 4;
/// A face's light is its sky bucket (the low two bits) and its block-light tier (the next two,
/// light.rs): the row is `sky | tier << 2`, and the renderer shows the brighter of the two.
const LIGHT_LEVELS: usize = SKY_LEVELS * 4;
/// Fraction of full brightness (out of 128) at each block-light tier, none first. Java levels
/// 11, 8 and 5 and up, so the nearest block of a torch is as bright as day and the last tier is
/// as dim as the darkest sky bucket at noon.
const TORCH_SCALE: [u32; 4] = [0, 56, 88, 116];
/// Fraction of full brightness at each bucket: fully shadowed cells keep a
/// floor, because pitch black on a PS1 palette just reads as a hole.
/// Skylight multiplier per bucket. Four steps now rather than two: the old pair
/// meant a cell was either fully lit or 44% lit with a hard boundary between
/// them, which a visual audit repeatedly flagged as the reason caves and house
/// interiors read as two flat tones instead of falling off.
const SKY_SCALE: [u32; SKY_LEVELS] = [56, 80, 104, 128];
// Horizon colour the far bands fade into; set from the sky each frame.
static mut FOG_RGB: (u8, u8, u8) = (82, 130, 190);
/// How enclosed the camera is: 0 under open sky, 255 deep underground. The fog
/// ramp and the backdrop both fade to cave black by this.
///
/// The fog was calibrated for daylight and applied at every depth, so a cave
/// dissolved into the same warm sand-grey the horizon uses -- terrain a few
/// blocks away sat against what looked like a lit void, with the far wall of
/// the cave simply absent. That is the screenshot behind the itch report of
/// caves "generating very strangely", and behind the ask for fog: there was
/// fog, it was just the wrong colour to read as depth underground.
static mut CAVE: u8 = 0;
/// What fully-fogged terrain fades to underground. Not pure black: at 15-bit
/// colour a true zero reads as a hole punched in the frame.
const CAVE_FOG: (u8, u8, u8) = (10, 11, 16);
/// Past this, the sky dome is replaced by a flat cave wall. The dome's zenith
/// is computed from the time of day rather than from the horizon colour, so
/// darkening the horizon alone would leave blue sky showing through a cave
/// roof.
const CAVE_SOLID: u8 = 128;

/// Blocks of cover before the fog starts going dark, and how many more until
/// it is fully cave. A house roof is one or two blocks of cover and has to
/// stay daylight; a mine ten blocks down is a cave.
fn cave_amount(py: i32, bx: i32, bz: i32) -> u8 {
    if world::dimension() != world::DIM_OVERWORLD {
        return 0; // both off-world dims already draw their own flat fog wall
    }
    let depth = world::surface_y(bx, bz) - world_to_block_y(py);
    (((depth - 3).max(0) * 255) / 8).min(255) as u8
}

/// Build the boot-time material word tables (after tex::upload).
fn init_mat_tables() {
    let bt = unsafe { &BLOCK_TEX };
    let mut t = 0;
    while t < tex::MATERIAL_COUNT {
        let (tux, tuy) = tex::tile_uv(tex::material_tile(t as u8));
        let win = TextureWindow::power_of_two_tile(tux, tuy, 16, 16);
        let o = TextureMaterial::opaque(bt.clut[t], bt.tpage, (128, 128, 128))
            .with_texture_window(win)
            .textured_packet_material();
        let a = TextureMaterial::blended(
            bt.clut_alpha[t],
            bt.tpage,
            (128, 128, 128),
            BlendMode::Average,
        )
        .with_texture_window(win)
        .textured_packet_material();
        unsafe {
            MAT_WIN[0][t] = o.tex_window_word;
            MAT_CLUT_HI[0][t] = o.clut_high_word;
            MAT_TPAGE_HI[0][t] = o.tpage_high_word;
            MAT_WIN[1][t] = a.tex_window_word;
            MAT_CLUT_HI[1][t] = a.clut_high_word;
            MAT_TPAGE_HI[1][t] = a.tpage_high_word;
        }
        t += 1;
    }
    let mut b = 0;
    while b < 128 {
        let mut dir = 0;
        while dir < 6 {
            let mat = face_material(b as u8, dir);
            unsafe { FACE_MAT[b][dir] = mat };
            dir += 1;
        }
        b += 1;
    }
}

/// Refresh the 12 tint-bearing colour-command words for the current LIGHT.
/// NB: TexturedPacketMaterial::from_texture bakes the TRIANGLE header
/// (quad=false); these packets are QUADS -- build the header directly.
/// The tone fully fogged GROUND renders at: warm sand-grey, skylight-scaled.
/// Shared by the fog ramp's far bands and the sky's below-horizon fill, which
/// is what makes the end of the far ring meet the sky with no visible seam.
fn ground_haze(light: u8) -> (u8, u8, u8) {
    let mut h = (
        (light as i32 * 205 / 128).min(255),
        (light as i32 * 192 / 128).min(255),
        (light as i32 * 152 / 128).min(255),
    );
    // Weather greys and darkens it with the sky. Java's fog in rain is the
    // sky's, greyed as the sky is (three quarters of the way to its grey at
    // full rain), then dimmed by 1 - 0.5 rain in red and green and 1 - 0.4
    // rain in blue, and by 1 - 0.5 thunder in all three (FogRenderer). The
    // warm sand tone stayed lit under a storm sky. Clear weather is untouched.
    let (rain, thunder) = (rain_amount(), thunder_amount());
    if rain > 0 {
        let g = (h.0 * 30 + h.1 * 59 + h.2 * 11) / 100;
        let k = rain * 3 / 4;
        h = (
            (h.0 + (g - h.0) * k / 255) * (510 - rain) / 510,
            (h.1 + (g - h.1) * k / 255) * (510 - rain) / 510,
            (h.2 + (g - h.2) * k / 255) * (1275 - 2 * rain) / 1275,
        );
        h = (
            h.0 * (510 - thunder) / 510,
            h.1 * (510 - thunder) / 510,
            h.2 * (510 - thunder) / 510,
        );
    }
    (h.0 as u8, h.1 as u8, h.2 as u8)
}

/// The inputs the tint table depends on. `refresh_mat_ccmd` ran every frame
/// (4% of a spawn-meadow frame) while LIGHT, FOG_RGB and CAVE only move a
/// few times a minute; rebuild only when one of them has.
static mut MAT_CCMD_KEY: (u8, (u8, u8, u8), u8, i32) = (0xFF, (0, 0, 0), 0xFF, -1);

/// The fog bands of the tint table: `FULL` is the band FAR_Z lands in, `CLEAR` a quarter of it.
/// Bands up to `CLEAR` show the tint as it is, the last bands the fog colour, and `RAMP` bands
/// between them mix the two.
const FULL: usize = (FAR_Z >> FOG_SHIFT) as usize;
const CLEAR: usize = FULL / 4;
const NEAR: usize = CLEAR + 1;
const FAR_FROM: usize = FULL - 1;
const RAMP: usize = FAR_FROM - NEAR;

/// The tint of a face lit by `scale` out of 128 of `src`, as the GPU's modulation word.
#[inline(never)]
fn tint_of(src: (u8, u8, u8), scale: u32) -> (u8, u8, u8) {
    (
        (src.0 as u32 * scale / 128) as u8,
        (src.1 as u32 * scale / 128) as u8,
        (src.2 as u32 * scale / 128) as u8,
    )
}

/// A tint ramped into the fog over the ramp bands. Out of line: the table build calls it for
/// every sky level and every block-light tier of every shade.
#[inline(never)]
fn ramp_row(tint: (u8, u8, u8), ramp_t: &[i32; RAMP], ramp_f: &[(i32, i32, i32); RAMP]) -> [u32; RAMP] {
    let mut out = [0u32; RAMP];
    let mut i = 0;
    while i < RAMP {
        let (t, f) = (ramp_t[i], ramp_f[i]);
        out[i] = light::mix_fog(tint.0, f.0, t)
            | light::mix_fog(tint.1, f.1, t) << 8
            | light::mix_fog(tint.2, f.2, t) << 16;
        i += 1;
    }
    out
}

fn refresh_mat_ccmd() {
    let fog = unsafe { FOG_RGB }; // already faded toward CAVE_FOG by the caller
                                  // The weather too: it tints the ground haze the far bands meet.
    let key = unsafe { (LIGHT, fog, CAVE, rain_amount() << 8 | thunder_amount()) };
    if unsafe { MAT_CCMD_KEY } == key {
        return;
    }
    unsafe { MAT_CCMD_KEY = key };
    let cave = unsafe { CAVE } as i32;
    let h = ground_haze(unsafe { LIGHT });
    // The far bands converge on ground haze, which is a daylight colour. Fade
    // it with the near bands or the end of a cave sightline stays sand-grey.
    let haze = (
        lerp_u8(h.0 as i32, CAVE_FOG.0 as i32, cave, 255),
        lerp_u8(h.1 as i32, CAVE_FOG.1 as i32, cave, 255),
        lerp_u8(h.2 as i32, CAVE_FOG.2 as i32, cave, 255),
    );
    // The table is 16 light levels x 2 materials x 4 shades x FOG_BANDS words, rebuilt whenever the
    // sky or the fog moves, and every load from main RAM costs several cycles (there is no data
    // cache), so the work is laid out to do few: what is the same for many rows is worked out once
    // and stored to all of them.
    //
    // The ramp is laid out against the far plane: `full` is the band FAR_Z lands in (8 at 16
    // blocks) and `clear` a quarter of that. Bands up to `clear` show the tint as it is, the last
    // bands the fog colour whatever the tint is, and `RAMP` bands between them mix the two.
    let mut ramp_t = [0i32; RAMP];
    let mut ramp_f = [(0i32, 0i32, 0i32); RAMP];
    let mut far = [0u32; FOG_BANDS];
    let mut b = 0;
    while b < FOG_BANDS {
        // Clear near the eye, then ramp to the far plane, so close
        // terrain keeps full contrast and only the band where the hard edge
        // against the sky used to be gets blended.
        let t = if b <= CLEAR {
            0
        } else if b + 3 <= FULL {
            // At 16 blocks: clear to ~5 blocks, ramp through mid
            // distance, full ground-haze in the last band so the
            // horizon dissolves into the below-horizon sky fill.
            ((b - CLEAR) as i32) * 255 / ((FULL - CLEAR) as i32)
        } else if b + 2 == FULL {
            200
        } else {
            255
        };
        // ...and the far bands converge on GROUND HAZE rather than sky
        // blue: those bands exist to give crest sightlines something to
        // hit, and they only work if the ring's silhouettes are the same
        // colour as the below-horizon sky behind them (ground_haze on
        // both sides). Sky-blue full fog would repaint the old void
        // sliver ON the terrain.
        let target = if b <= FULL / 2 {
            fog
        } else if b + 2 <= FULL {
            (
                ((fog.0 as u16 + haze.0 as u16) / 2) as u8,
                ((fog.1 as u16 + haze.1 as u16) / 2) as u8,
                ((fog.2 as u16 + haze.2 as u16) / 2) as u8,
            )
        } else {
            haze
        };
        // The tint is a MODULATION word: the GPU computes texel * cmd / 128.
        // Lerping it toward the raw fog colour therefore does not converge
        // distant terrain ON the fog colour, it multiplies the fog by the
        // texel -- so a bright sand texel (~230) against a fog tint of
        // (82,130,190) landed near (147,234,255), lighter and cooler than
        // both the near ground AND the sky. The first sky audit measured
        // exactly that and called the far dunes "a wall of ice". Pre-divide
        // by the mean terrain texel so the product lands on the fog colour.
        const MEAN_TEXEL: u32 = 176;
        let fm = |f: u8| ((f as u32 * 128 / MEAN_TEXEL).min(255)) as i32;
        let f = (fm(target.0), fm(target.1), fm(target.2));
        far[b] = f.0 as u32 | (f.1 as u32) << 8 | (f.2 as u32) << 16;
        if (NEAR..FAR_FROM).contains(&b) {
            ramp_t[b - NEAR] = t;
            ramp_f[b - NEAR] = f;
        }
        b += 1;
    }
    // A header is the opcode with the colour or-ed in; only the opcode differs between the two.
    let op_o = TextureMaterial::opaque(0, 0, (0, 0, 0)).flat_textured_polygon_header(true);
    let op_a = TextureMaterial::blended(0, 0, (0, 0, 0), BlendMode::Average)
        .flat_textured_polygon_header(true);
    // SAFETY: the table is only touched from the one thread of the game.
    let table = unsafe { &mut *core::ptr::addr_of_mut!(MAT_CCMD) };
    // A row is the near bands, the ramp and the far bands, which are the fog for every row, a shade
    // at a time (the faces of dirs 0 and 1, and of 4 and 5, are
    // shaded alike by face_tint and torch_tint, so a shade is one row).
    let mut shade = 0;
    while shade < SHADES {
        let dir = SHADE_DIR[shade];
        let lit = face_tint(dir);
        let glow = torch_tint(dir);
        // Block light does not follow the sun: a torch is as bright at midnight as at noon. A face
        // shows whichever of the sky and the torch is brighter, a channel at a time. Ramping into
        // the fog keeps the order of two colours, so the ramp of the brighter is the brighter of
        // the two ramps: the rows with block light are made of the sky's ramp and the torch's,
        // and only those are ramped.
        let mut sky_tint = [(0u8, 0u8, 0u8); SKY_LEVELS];
        let mut sky_ramp = [[0u32; RAMP]; SKY_LEVELS];
        let mut torch_tint = [(0u8, 0u8, 0u8); 4];
        let mut torch_ramp = [[0u32; RAMP]; 4];
        let mut i = 0;
        while i < SKY_LEVELS {
            sky_tint[i] = tint_of(lit, SKY_SCALE[i]);
            sky_ramp[i] = ramp_row(sky_tint[i], &ramp_t, &ramp_f);
            i += 1;
        }
        let mut i = 1;
        while i < 4 {
            torch_tint[i] = tint_of(glow, TORCH_SCALE[i]);
            torch_ramp[i] = ramp_row(torch_tint[i], &ramp_t, &ramp_f);
            i += 1;
        }
        let mut level = 0;
        while level < LIGHT_LEVELS {
            let (sky, tier) = (level & 3, level >> 2);
            let (st, tt) = (sky_tint[sky], torch_tint[tier]);
            let tint = (st.0.max(tt.0), st.1.max(tt.1), st.2.max(tt.2));
            let near = tint.0 as u32 | (tint.1 as u32) << 8 | (tint.2 as u32) << 16;
            let mut ramp = sky_ramp[sky];
            if tier != 0 {
                let mut i = 0;
                while i < RAMP {
                    ramp[i] = max_colour(ramp[i], torch_ramp[tier][i]);
                    i += 1;
                }
            }
            fill_row(&mut table[level][0][shade], op_o, near, &ramp, &far);
            fill_row(&mut table[level][1][shade], op_a, near, &ramp, &far);
            level += 1;
        }
        shade += 1;
    }
}

/// One row of the table, the opcode with the colour of each band or-ed in: `near` for the clear
/// bands, `ramp` for the bands that mix into the fog, `far` (the fog, per band) for the rest.
#[inline(never)]
fn fill_row(
    row: &mut [u32; FOG_BANDS],
    op: u32,
    near: u32,
    ramp: &[u32; RAMP],
    far: &[u32; FOG_BANDS],
) {
    let mut b = 0;
    while b < FOG_BANDS {
        row[b] = op
            | if b < NEAR {
                near
            } else if b < FAR_FROM {
                ramp[b - NEAR]
            } else {
                far[b]
            };
        b += 1;
    }
}

/// The brighter of two packed colours (red in bits 0..8, green 8..16, blue 16..24), a channel at
/// a time. Bits 24.. of either are ignored.
#[inline(always)]
fn max_colour(a: u32, b: u32) -> u32 {
    let r = (a & 0xFF).max(b & 0xFF);
    let g = ((a >> 8) & 0xFF).max((b >> 8) & 0xFF);
    let bl = ((a >> 16) & 0xFF).max((b >> 16) & 0xFF);
    r | g << 8 | bl << 16
}

/// Depth -> fog band, by shift (see FOG_SHIFT).
#[inline]
fn fog_band(depth: i32) -> usize {
    let b = (depth >> FOG_SHIFT).max(0) as usize;
    if b >= FOG_BANDS {
        FOG_BANDS - 1
    } else {
        b
    }
}
static mut BLOCK_TEX: BlockTex = BlockTex::EMPTY;
static mut LIGHT: u8 = 128;
/// 0 at noon .. 90 at midnight, weather-independent. Drives face_tint's cool
/// night cast, which LIGHT cannot because it carries the rain dimming.
static mut NIGHT_BIAS: u8 = 0;
/// 0..255 sunset strength, so the TERRAIN warms with the sky rather than
/// drifting cold while the horizon burns orange.
static mut SUN_WARMTH: u8 = 0; // global sky light, set each frame from time-of-day
/// Real player slot inventory: 0..9 hotbar, 9..36 main storage, 4 armor
/// slots, off-hand stack and selected hotbar index. Shared with save v25 and
/// the new slot UI.
pub(crate) static mut STOCK: inventory::SlotInventory = inventory::SlotInventory::new();

// Edited-block deltas vs the seeded terrain. This is not just the memory-card
// payload: world::publish_chunk replays a chunk's edits into it as it is
// generated, which is what makes a build survive leaving the loaded ring (a
// chunk that leaves it is thrown away, so this is the only record a build has).
//
// edits.rs holds 4,096 world-coordinate boxes. It used to be one flat log of
// 1,024 that dropped every edit past the cap in silence, and a TNT chain's
// craters reached it. Now a full store refuses the edit and says so.
pub const MAX_EDITS: usize = edits::CAP;
pub static mut EDITS: edits::Edits = edits::Edits::new();

/// Edits held.
pub fn edit_count() -> usize {
    unsafe { EDITS.len() }
}

/// Edits that still fit.
pub fn edit_room() -> usize {
    unsafe { EDITS.room() }
}

/// Forget every edit.
pub fn edit_log_clear() {
    unsafe { EDITS.clear() };
    sign::clear();
    torch_forget();
}

/// Would an edit of the cell at (x, y, z) be lost for want of room? A cell
/// already edited always fits.
pub fn edit_blocked(x: i32, y: i32, z: i32) -> bool {
    !regions::inside(x, z)
        || unsafe { !EDITS.has_room_for(world::dimension(), x, y, z) }
}

/// `edit_blocked` turned around, with the toast: may the player edit this cell?
fn edit_ok(x: i32, y: i32, z: i32) -> bool {
    if y >= world::CH {
        sfx::blip();
        false
    } else if edit_blocked(x, y, z) {
        edit_full_toast();
        false
    } else {
        true
    }
}

/// The toast a full store puts up when it refuses an edit.
pub(crate) fn edit_full_toast() {
    unsafe {
        EQUIP_MSG = regions::refusal().unwrap_or("WORLD EDIT LIMIT - OPTIONS > GAMEPLAY");
        EQUIP_T = 100;
    }
    sfx::blip();
}

/// Torches placed by the player, for mob-spawn light: the world is only read
/// near the player, so the light of a torch farther off is found here. A ring:
/// the oldest are forgotten past TORCHES, and only mob spawning notices.
const TORCHES: usize = 64;
static mut TORCH_POS: [(i16, i16, i16, u8); TORCHES] = [(0, 0, 0, 0); TORCHES];
static mut TORCH_N: usize = 0;

fn torch_forget() {
    unsafe { TORCH_N = 0 };
}

fn torch_note(x: i32, y: i32, z: i32, d: u8) {
    let t = (x as i16, y as i16, z as i16, d);
    unsafe {
        let mut i = 0;
        while i < TORCH_N.min(TORCHES) {
            if TORCH_POS[i] == t {
                return;
            }
            i += 1;
        }
        TORCH_POS[TORCH_N % TORCHES] = t;
        TORCH_N += 1;
    }
}

/// Record a player block edit (last write wins per position). False when the
/// store has no room for it.
fn record_edit(wx: i32, wy: i32, wz: i32, b: u8) -> bool {
    let d = world::dimension();
    let old = unsafe { EDITS.get(d, wx, wy, wz) };
    let ok = unsafe { EDITS.record(d, wx, wy, wz, b) };
    if let Some(ob) = old {
        if bstate::is_sign(ob) && (!bstate::is_sign(b) || bstate::sign_slot(ob) != bstate::sign_slot(b)) {
            sign::free_slot(bstate::sign_slot(ob));
        }
    }
    if kind_of(b) == TORCH {
        torch_note(wx, wy, wz, d);
    }
    redstone::note(wx, wy, wz, b);
    if ok {
        mark_world_dirty();
    }
    ok
}
// RECIP[z] = (PROJ_H << 16) / z, so projection multiplies by 1/z instead of
// dividing (R3000 div stalls ~36 cycles; projection is the render hot loop).
static mut RECIP: [i32; RECIP_LEN] = [0; RECIP_LEN];

// Per-chest storage, keyed by the chest block's world position. 24 chests
// (up from 16) times 27 double-stack slots (CHEST_STACK = 127) stores about
// three times the old 16 x 27 x 64 capacity in the same VOXS v26 record shape.
const MAX_CHESTS: usize = 24;
static mut CHEST_X: [i32; MAX_CHESTS] = [0; MAX_CHESTS];
static mut CHEST_Y: [i32; MAX_CHESTS] = [0; MAX_CHESTS];
static mut CHEST_Z: [i32; MAX_CHESTS] = [0; MAX_CHESTS];
static mut CHEST_INV: [[inventory::ItemStack; inventory::CHEST_SLOTS]; MAX_CHESTS] =
    [[inventory::ItemStack::EMPTY; inventory::CHEST_SLOTS]; MAX_CHESTS];
static mut CHEST_USED: [bool; MAX_CHESTS] = [false; MAX_CHESTS];
/// The dimension each chest stands in. The three dimensions share one
/// coordinate space, so x,y,z alone let an Inferno chest open an overworld
/// chest's contents at the same spot.
static mut CHEST_D: [u8; MAX_CHESTS] = [0; MAX_CHESTS];

// Per-furnace state, keyed by the furnace block's world position.
const MAX_FURNACES: usize = 8;
// Deliberate VoXide pace: 5 s an item (half Java's 10 s); the old compressed
// clock value, restored because 10 s felt slow in playtesting.
const SMELT_TIME: u16 = units::secs(5) as u16;
/// FURN_FUEL counts half item-smelts: one coal smelts 8 items, a log or a
/// plank 1.5 (minecraft.wiki/w/Smelting#Fuel).
const COAL_SMELTS: u16 = 8;
const FUEL_PER_SMELT: u16 = 2;
static mut FURN_X: [i32; MAX_FURNACES] = [0; MAX_FURNACES];
static mut FURN_Y: [i32; MAX_FURNACES] = [0; MAX_FURNACES];
static mut FURN_Z: [i32; MAX_FURNACES] = [0; MAX_FURNACES];
static mut FURN_USED: [bool; MAX_FURNACES] = [false; MAX_FURNACES];
static mut FURN_D: [u8; MAX_FURNACES] = [0; MAX_FURNACES]; // dimension, as CHEST_D
static mut FURN_IN: [u8; MAX_FURNACES] = [AIR; MAX_FURNACES]; // input ore (AIR = empty)
static mut FURN_IN_N: [u16; MAX_FURNACES] = [0; MAX_FURNACES];
static mut FURN_FUEL: [u16; MAX_FURNACES] = [0; MAX_FURNACES]; // half-smelts
/// The fuel item FURN_FUEL was loaded with (coal, wood or planks), so the
/// furnace can show it and give the right item back. Older saves' reserved
/// pad byte is 0 and reads as coal; new saves store it in that pad byte, which
/// does not change the VOXS v25/v26 layout.
static mut FURN_FUEL_KIND: [u8; MAX_FURNACES] = [COAL_ORE; MAX_FURNACES];
static mut FURN_OUT: [u8; MAX_FURNACES] = [AIR; MAX_FURNACES];
static mut FURN_OUT_N: [u16; MAX_FURNACES] = [0; MAX_FURNACES];
static mut FURN_PROG: [u16; MAX_FURNACES] = [0; MAX_FURNACES];

/// Fuel value in item-smelts (0 = not a fuel). Coal 8 (Java), wood/planks 2.
fn fuel_smelts(item: u8) -> u16 {
    match item {
        COAL_ORE => COAL_SMELTS * FUEL_PER_SMELT,
        WOOD | PLANK => 3,
        _ => 0,
    }
}

/// What a furnace input smelts into (AIR = not smeltable).
fn smelt_result(item: u8) -> u8 {
    match item {
        IRON_ORE => IRON_INGOT,
        SAND => GLASS,
        COBBLE => STONE, // smelt cobblestone back into smooth stone (Java)
        RAW_MEAT => COOKED_MEAT,
        CLAY => BRICK,
        _ => AIR,
    }
}

#[derive(Copy, Clone)]
struct Player {
    x: i32, // feet centre (world units)
    y: i32, // feet bottom (world units)
    z: i32,
    vy: i32,      // vertical velocity, quarter units per sim tick (VY_SHIFT)
    vy_frac: i32, // sub-unit remainder of the vertical move (Q8)
    x_frac: i32,  // sub-unit remainders of the horizontal moves (Q8)
    z_frac: i32,
    yaw_frac: i32, // sub-unit remainders of the look (Q8 angle units)
    pitch_frac: i32,
    yaw: u16,
    pitch: i16,
    on_ground: bool,
    fly: bool,
    health: i32,     // 0..MAX_HEALTH (2 hp per heart)
    fall_peak: i32,  // highest y since last on ground, for fall damage
    air: i32,        // breath remaining underwater
    burn: i32,       // burning timer (set by lava/fire), damages over time
    hurt_cd: i32,    // sim ticks of hit invulnerability left (take_hit)
    last_hurt: i32,  // raw damage of the hit those i-frames belong to
    hazard_t: i32,   // sim ticks until lava, fire, cactus, drowning or burning bite again
    regen_tick: i32, // sim ticks toward the next regen/starve point (Java's foodTickTimer)
    heal_frac: i32,  // saturation-boost healing not yet a whole hp, hundredths
    food: i32,       // hunger, 0..MAX_FOOD
    food_items: i32, // legacy fish pouch field kept for save layout; unused
    exhaustion: i32, // Java's exhaustion, EXH_POINT to a point; 4 points cost a hunger point
    saturation: i32, // Java's saturation, hundredths, never above food
    /// Cached item kind of the selected hotbar stack (kept in sync by
    /// hotbar_sync so render/use code can read it without touching STOCK).
    selected: u8,
    xp: i32,         // total experience points (xp_level for the level)
    efficiency: u8,  // mining-speed enchant level (0..3), bought with XP at a table
    sharpness: u8,   // melee-damage enchant level (0..3)
    protection: u8,  // damage-reduction enchant level (0..3)
    sprinting: bool, // latched by L3 or double-tap-forward: 1.3x speed
    sneaking: bool,  // CIRCLE held: slow, and will not walk off a ledge
    eff_speed: u16,  // potion effect timers, in frames
    eff_strength: u16,
    eff_regen: u16,
    eff_fire: u16,
    /// Accumulated horizontal distance, in world units. Drives the view bob, so
    /// the bob stops dead when the player does -- a timer-driven bob sways while
    /// you stand still, which reads as an idle screensaver rather than walking.
    bob: u32,
    /// Bob strength, 0..256: ramps up while walking and eases back to level when
    /// stopped, so the camera never freezes mid-swagger at a permanent tilt.
    bob_amp: u16,
    /// Frames of hurt-tilt left, and which way to lean. Java rotates the view
    /// toward the damage source and decays it over ~10 ticks.
    hurt_tilt: u8,
    sprint_tap: u8,     // frames left in the double-tap-forward window (sprint start)
    fly_tap: u8,        // creative: frames left in the double-tap-jump window (fly toggle)
    attack_t: u16,      // sim ticks since the last swing or item switch (attack cooldown)
    sprint_latch: bool, // sprint engaged (L3 or double-tap); drops when forward stops
    was_fwd: bool,      // forward-input edge detector for the sprint double-tap
}

/// Levels spent per enchantment at the table.
const ENCHANT_LEVELS: i32 = 3;

/// Total experience to reach level `l`, Java's curve (minecraft.wiki/w/
/// Experience#Leveling up): 2l + 7 points per level to 16, 5l - 38 to 31,
/// 9l - 158 after.
fn xp_total(l: i32) -> i32 {
    if l <= 16 {
        l * l + 6 * l
    } else if l <= 31 {
        (5 * l * l - 81 * l) / 2 + 360
    } else {
        (9 * l * l - 325 * l) / 2 + 2220
    }
}

/// The level a total of `xp` points reaches.
fn xp_level(xp: i32) -> i32 {
    let mut l = 0;
    while xp_total(l + 1) <= xp {
        l += 1;
    }
    l
}

/// Smelting experience per item taken out, in hundredths (minecraft.wiki/w/
/// Smelting): iron ingot 0.7, steak 0.35, brick 0.3, glass and stone 0.1.
fn smelt_xp100(out: u8) -> i32 {
    match out {
        IRON_INGOT => 70,
        COOKED_MEAT => 35,
        BRICK => 30,
        GLASS | STONE => 10,
        _ => 0,
    }
}

/// Smelting experience earned but not yet given to the player (whole points),
/// and each furnace's leftover fraction, which stays with it as in Java.
static mut XP_PENDING: i32 = 0;
static mut FURN_XP_FRAC: [i32; MAX_FURNACES] = [0; MAX_FURNACES];

/// Take `n` items out of furnace `i`'s output: pay their experience.
pub(crate) fn furnace_took(i: usize, out: u8, n: u16) {
    unsafe {
        let x = FURN_XP_FRAC[i] + n as i32 * smelt_xp100(out);
        XP_PENDING += x / 100;
        FURN_XP_FRAC[i] = x % 100;
    }
}
const MAX_EFFICIENCY: u8 = 3;

/// Attack charge, Q8 (256 = full): Java's attack cooldown (minecraft.wiki/w/
/// Damage#Attack cooldown) runs T = 20 / attack_speed game ticks, 1.6 for a
/// sword and the default 4 bare-handed (minecraft.wiki/w/Attribute), and
/// this is (t + 0.5) / T with t the game ticks since the last swing or item
/// switch, capped at 1.
fn attack_charge(p: &Player) -> i32 {
    // 6T in sim ticks, T the cooldown in game ticks: 20 / the weapon's attack
    // speed (equip.rs); t + 0.5 game ticks is (2 x attack_t + 3) / 6 of them.
    ((2 * p.attack_t as i32 + 3) * 256 / equip::six_t(p)).min(256)
}

/// Melee damage now, Java's formula (minecraft.wiki/w/Damage): the weapon's
/// base (fist 1, swords 4 to 7, axes 7 to 9, pickaxes 2 to 5, shovels 2.5 to
/// 5.5, equip.rs) plus Strength (+3, Strength) times the cooldown multiplier
/// 0.2 + 0.8 x charge^2; x 1.5 rounded down for a critical hit (falling,
/// charge 0.9 or more); plus Sharpness (0.5 x level + 0.5, Sharpness) times
/// the unsquared 0.2 + 0.8 x charge. Health is whole points, so the total
/// rounds to the nearest; a weak hit can round to 0.
fn melee_damage(p: &Player) -> i16 {
    let base100 = equip::damage100(p) + if p.eff_strength > 0 { 300 } else { 0 };
    let r = attack_charge(p);
    let mut d100 = base100 * (5120 + 20480 * r * r / 65536) / 25600; // hundredths
    let falling = !p.on_ground && p.vy < 0 && !p.fly;
    if falling && r >= 230 {
        d100 = d100 * 3 / 2 / 100 * 100; // critical, rounded down to whole hp
    }
    if p.sharpness > 0 {
        let sharp = 50 * p.sharpness as i32 + 50;
        d100 += sharp * (51 + 205 * r / 256) / 256;
    }
    ((d100 + 50) / 100) as i16
}

/// Reduce damage by the worn armour and the protection enchant. Armour is
/// Java's formula (minecraft.wiki/w/Armor#Damage formulas): full iron is 15
/// defense points, full diamond 20 with 8 toughness, and the damage taken is
/// raw x (1 - min(20, max(points/5, points - 4 x raw / (toughness + 8))) / 25),
/// so iron takes 60% off and diamond up to 80%. Protection then takes 12% a
/// level off what is left. Health is whole points here, so a hit that armour
/// brings under one still costs one.
fn armored(raw: i32, p: &Player) -> i32 {
    if raw <= 0 {
        return 0;
    }
    let protection = p.protection;
    let (points, tough) = armor_points(p);
    // Reduction in hundredths of a point.
    let r = (points * 20)
        .max(points * 100 - 400 * raw / (tough + 8))
        .min(2000);
    let after_armor = (raw * (2500 - r) + 1250) / 2500;
    let p = (protection.min(MAX_EFFICIENCY)) as i32;
    (after_armor * (100 - p * 12) / 100).max(1)
}

/// Every hit on the player goes through Java's invulnerability rule
/// (minecraft.wiki/w/Damage#Invulnerability timer): a hit starts 10 game
/// ticks of invulnerability, a weaker or equal hit inside them does nothing,
/// and a stronger one deals only the difference. `raw` is before armour, as in
/// Java; `armoured` routes it through `armored`. Returns the health taken.
#[inline(never)]
#[optimize(size)]
fn take_hit(p: &mut Player, raw: i32, armoured: bool) -> i32 {
    if raw <= 0 || crate::mode::creative() {
        return 0;
    }
    let fresh = if p.hurt_cd == 0 {
        p.hurt_cd = PLAYER_HURT_CD;
        raw
    } else if raw > p.last_hurt {
        raw - p.last_hurt
    } else {
        return 0;
    };
    p.last_hurt = raw;
    let dmg = if armoured {
        // Armour-protected damage wears the armour and costs exhaustion
        // (minecraft.wiki/w/Durability#Armor durability, Hunger#Exhaustion).
        let d = armored(fresh, p);
        wear_armor(p, fresh);
        p.exhaustion += EXH_DAMAGE;
        d
    } else {
        fresh
    };
    p.health -= dmg;
    dmg
}

// Survival clocks count sim ticks (update_survival runs once per tick);
// each is written in seconds through units.rs.
const MAX_HEALTH: i32 = 20;
const SAFE_FALL_BLOCKS: i32 = 3; // first 3 blocks of a fall do no damage (Java)
const MAX_AIR: i32 = secs(15); // 15s underwater before drowning (Java: 300 ticks)
                               // Hunger, Java's (minecraft.wiki/w/Food): actions add exhaustion; every 4.0
                               // points of it cost a point of saturation, or of hunger once saturation is
                               // gone. At hunger 18+ the player heals 1 hp every 80 game ticks for 6.0
                               // exhaustion; at a full 20 with saturation left, every 10 ticks, healing
                               // min(saturation, 6) / 6 hp for that much exhaustion (the saturation boost).
                               // At 0 the player starves 1 hp every 80 ticks, down to 1 on Normal.
                               // Exhaustion is kept in 1/64,000ths of a point so that a sprint's 0.1 a block
                               // is a whole number per world unit.
const EXH_POINT: i32 = 64_000;
const EXH_SPRINT_PER_UNIT: i32 = EXH_POINT / 10 / BLOCK; // 0.1 a block sprinted
const EXH_SWIM_PER_UNIT: i32 = EXH_POINT / 100 / BLOCK; // 0.01 a block swum
const EXH_JUMP: i32 = EXH_POINT / 20; // 0.05
const EXH_SPRINT_JUMP: i32 = EXH_POINT / 5; // 0.2
const EXH_BREAK: i32 = EXH_POINT / 200; // 0.005 a block broken
const EXH_ATTACK: i32 = EXH_POINT / 10; // 0.1 an attack landed
const EXH_DAMAGE: i32 = EXH_POINT / 10; // 0.1 a hit of armour-protected damage
const EXH_REGEN: i32 = 6 * EXH_POINT; // per hp healed
/// Saturation on a new world or a respawn: 5.0 (Food, foodSaturationLevel).
const SPAWN_SATURATION: i32 = 500;
const REGEN_PERIOD: i32 = units::java_ticks(80); // hunger 18+: 1 hp / 4 s
const REGEN_FAST: i32 = units::java_ticks(10); // full, saturated: every 0.5 s
/// Burning after lava: 15 s, reset every tick in lava (minecraft.wiki/w/Lava).
const FIRE_DURATION: i32 = secs(15);
/// Burning after a fire block: 160 game ticks, 8 s (minecraft.wiki/w/Fire#Burning).
const FIRE_BLOCK_BURN: i32 = units::java_ticks(160);
const MAX_FOOD: i32 = 20;
const STARVE_PERIOD: i32 = units::java_ticks(80); // lose 1 hp per 4 s while starving
/// Hazard cadences: lava, fire and cactus hurt every half second, drowning
/// and burning every second, as in Java.
const HAZARD_FAST_CD: i32 = ms(500);
const HAZARD_SLOW_CD: i32 = secs(1);
/// Regeneration potion: +1 hp every 50 game ticks, 2.5 s (Java's
/// Regeneration I, minecraft.wiki/w/Regeneration).
const REGEN_POTION_PERIOD: u16 = units::java_ticks(50) as u16;
const REGEN_FOOD_MIN: i32 = 18; // need food >= 18 to regen (Java threshold)

#[derive(Copy, Clone)]
struct Camera {
    x: i32,
    y: i32,
    z: i32,
    sy: i32,
    cy: i32,
    sp: i32,
    cp: i32,
    /// Camera roll in Q12 angle units: view bob sway plus the hurt tilt. Java
    /// rolls +/-3 degrees on the bob and up to 14 degrees when you take a hit.
    roll: i32,
}

#[derive(Copy, Clone)]
struct Proj {
    x: i16,
    y: i16,
    z: i32,
}

#[derive(Copy, Clone)]
struct Pick {
    hit: bool,
    /// World units from the eye to where the ray enters the hit block
    /// (PICK_RANGE when nothing is hit): an entity nearer than this takes the
    /// crosshair instead.
    dist: i32,
    bx: i32,
    by: i32,
    bz: i32,
    px: i32,
    py: i32,
    pz: i32,
}

const NO_PICK: Pick = Pick {
    hit: false,
    dist: PICK_RANGE,
    bx: 0,
    by: 0,
    bz: 0,
    px: 0,
    py: 0,
    pz: 0,
};

// Category tabs, the console-edition answer to a long flat recipe list: the
// legacy console UI grouped recipes into L1/R1-switched tabs and Bedrock's
// PS4 UI keeps the same category tabs, so L1/R1 pages these. TRIANGLE hides
// recipes the inventory cannot pay for.
const CRAFT_TABS: usize = 4;
static mut CRAFT_TAB: usize = 0;
static mut CRAFT_HIDE: bool = false;
/// True while the crafting menu was opened at a placed crafting table; the
/// handheld (SQUARE) menu is the 2x2 pocket grid and only offers what that
/// grid can shape.
static mut AT_BENCH: bool = false;

// Menu hold-to-scroll: frames each nav direction has been held.
static mut NAV_UP_T: u16 = 0;
static mut NAV_DOWN_T: u16 = 0;
/// Sim ticks L2 has been held since the last use. Java repeats a held use
/// every 4 game ticks (rightClickDelay), which is what builds a row or a
/// pillar with the button held.
static mut USE_HELD_T: u32 = 0;
/// Hold SELECT to drop the whole held stack after a short deliberate hold.
static mut SELECT_HOLD_T: u8 = 0;
static mut SELECT_DROPPED: bool = false;
/// Sim ticks until a held jump may hop again.
static mut JUMP_DELAY: u32 = JUMP_REPEAT;
const JUMP_REPEAT: u32 = units::java_ticks(10) as u32;
const USE_REPEAT: u32 = units::java_ticks(4) as u32;

/// Blocks a held L2 keeps placing: everything but the items with a use of
/// their own (bow, seeds, buckets, potions, flint, bone meal, rod, eyes).
fn repeats_when_held(sel: u8) -> bool {
    !matches!(
        sel,
        BOW | WHEAT_ITEM
            | SEEDS
            | SAPLING
            | FISHING_ROD
            | VOID_EYE
            | FLINT_STEEL
            | BONEMEAL
            | BUCKET
            | WATER_BUCKET
            | LAVA_BUCKET
    ) && !is_potion(sel)
}

/// Step-once-then-autorepeat: fires on the first held frame, then every 4
/// frames once past an 18-frame delay.
fn nav_repeat(held: bool, t: &mut u16) -> bool {
    if !held {
        *t = 0;
        return false;
    }
    *t = t.saturating_add(1);
    *t == 1 || (*t > 18 && (*t - 18) % 4 == 0)
}

// One-shot golden toast over the hotbar: what a craft just equipped.
static mut EQUIP_MSG: &str = "";
static mut EQUIP_T: u16 = 0;

/// Last death point (block coordinates and dimension), in this session.
static mut LAST_DEATH: [i32; 3] = [0; 3];
static mut LAST_DEATH_DIM: u8 = 0;
static mut HAS_DEATH: bool = false;
static mut DEATH_TOAST_T: u16 = 0;
/// The world has changes not yet written to the memory card.
static mut WORLD_DIRTY: bool = false;

pub(crate) fn coords_enabled() -> bool {
    unsafe { SET_COORDS }
}

/// Format "<prefix>x y z" into `buf`, returning the byte length.
#[inline(never)]
#[optimize(size)]
fn death_line(buf: &mut [u8], prefix: &[u8]) -> usize {
    let mut n = 0usize;
    push_bytes(buf, &mut n, prefix);
    unsafe {
        if HAS_DEATH {
            push_i32(buf, &mut n, LAST_DEATH[0]);
            push_bytes(buf, &mut n, b" ");
            push_i32(buf, &mut n, LAST_DEATH[1]);
            push_bytes(buf, &mut n, b" ");
            push_i32(buf, &mut n, LAST_DEATH[2]);
        }
    }
    n
}

pub(crate) fn last_death() -> Option<(u8, i32, i32, i32)> {
    unsafe {
        if HAS_DEATH {
            Some((LAST_DEATH_DIM, LAST_DEATH[0], LAST_DEATH[1], LAST_DEATH[2]))
        } else {
            None
        }
    }
}

pub fn world_dirty() -> bool {
    unsafe { WORLD_DIRTY }
}

pub(crate) fn mark_world_dirty() {
    unsafe { WORLD_DIRTY = true };
}

#[inline(never)]
#[optimize(size)]
pub(crate) fn note_death(x: i32, y: i32, z: i32, dim: u8) {
    unsafe {
        LAST_DEATH = [x, y, z];
        LAST_DEATH_DIM = dim;
        HAS_DEATH = true;
        DEATH_TOAST_T = 0;
    }
}

#[inline(never)]
#[optimize(size)]
pub(crate) fn clear_last_death() {
    unsafe {
        HAS_DEATH = false;
        DEATH_TOAST_T = 0;
    }
}

/// After a load, arrival or respawn: if the feet are inside solid blocks, lift
/// the player one block at a time to the first free two-block space.
pub(crate) fn unstuck_player(player: &mut Player) {
    let mut guard = 0;
    while aabb_collides(player.x, player.y, player.z) && player.y < world::CH * BLOCK && guard < world::CH {
        player.y += BLOCK;
        guard += 1;
    }
    if guard > 0 {
        player.vy = 0;
        player.fall_peak = player.y;
    }
}

/// Recipes the 2x2 pocket grid cannot make -- everything beyond planks,
/// sticks, torches and the table itself wants the 3x3 bench, as in Java.
fn needs_bench(i: usize) -> bool {
    !matches!(
        crate::layout::recipe(i).out,
        PLANK | STICK | TORCH | CRAFT_TABLE | BONEMEAL
    )
}

/// A recipe the menu should show as makeable right now.
fn craftable_here(i: usize) -> bool {
    can_craft(i) && (unsafe { AT_BENCH } || !needs_bench(i))
}

// --- contextual tutorial ---------------------------------------------------
// Java-style hint chain: one small toast at the top-right watches the live
// game state and walks a fixed order -- look, move, jump, chop, craft, bench,
// tool. No scripting: each step is a badge, a line, and a done-predicate over
// state the game already tracks. The box hides while a menu is open and the
// chain retires for the session once it finishes (OPTIONS can turn it off).
static mut TUT_STEP: usize = 0;
static mut TUT_ENABLED: bool = false;
static mut TUT_TIMER: u32 = 0; // frames on the current step (paces the box)
static mut TUT_LOOK: i32 = 0;
static mut TUT_WALK: i32 = 0;
static mut TUT_PREV: (u16, i16, i32, i32) = (0, 0, 0, 0); // yaw, pitch, x, z
static mut TUT_JUMPED: bool = false;
static mut TUT_TABLE_PLACED: bool = false;
static mut TUT_BENCHED: bool = false;
const TUT_DONE: usize = 11;
const TUT_STEPS: [(&str, &str); TUT_DONE] = [
    ("", "RIGHT STICK: LOOK AROUND"),
    ("", "LEFT STICK: WALK"),
    ("X", "JUMP"),
    ("R2", "HOLD: CHOP A TREE"),
    ("[]", "OPEN CRAFTING. X: PLANKS"),
    ("[]", "X CRAFTS A CRAFTING TABLE"),
    ("L2", "PLACE THE CRAFTING TABLE"),
    ("L2", "AIM AT THE TABLE TO OPEN"),
    ("X", "CRAFT STICKS + A PICKAXE"),
    ("", "TOOLS SUIT WHAT YOU AIM AT"),
    ("START", "PAUSE MENU: CONTROLS"),
];

fn tut_reset() {
    unsafe {
        TUT_STEP = 0;
        TUT_TIMER = 0;
        TUT_LOOK = 0;
        TUT_WALK = 0;
        TUT_JUMPED = false;
        TUT_TABLE_PLACED = false;
        TUT_BENCHED = false;
    }
}

/// Advance the chain from the live game state. Runs every frame, menus
/// included -- crafting steps complete while their menu is open.
fn tut_tick(player: &Player) {
    unsafe {
        if !TUT_ENABLED || TUT_STEP >= TUT_DONE {
            return;
        }
        TUT_TIMER += 1;
        let (py, pp, px, pz) = TUT_PREV;
        TUT_PREV = (player.yaw, player.pitch, player.x, player.z);
        if TUT_TIMER > 1 {
            // Progress meters for the first two steps (wrap-aware yaw).
            if TUT_STEP == 0 {
                let dy = (((player.yaw as i32 - py as i32) + 2048) & 4095) - 2048;
                TUT_LOOK += dy.abs() + (player.pitch - pp).abs() as i32;
            } else if TUT_STEP == 1 {
                TUT_WALK += (player.x - px).abs() + (player.z - pz).abs();
            }
        }
        let done = match TUT_STEP {
            0 => TUT_LOOK > 1024, // ~90 degrees of accumulated look
            1 => TUT_WALK > 8 * BLOCK,
            2 => TUT_JUMPED,
            3 => inv_count(WOOD) > 0,
            4 => inv_count(PLANK) > 0,
            5 => inv_count(CRAFT_TABLE) > 0 || TUT_TABLE_PLACED,
            6 => TUT_TABLE_PLACED,
            7 => TUT_BENCHED,
            8 => has_tool(TOOL_PICK),
            9 => TUT_TIMER > 120, // point at the new tool slot for ~4s
            _ => TUT_TIMER > 150, // the sign-off lingers ~5s, then retires
        };
        if done {
            TUT_STEP += 1;
            TUT_TIMER = 0;
            if TUT_STEP < TUT_DONE {
                sfx::blip();
            }
        }
    }
}

fn badge_tint(key: &str) -> (u8, u8, u8) {
    match key.as_bytes() {
        b"X" => PS_CROSS,
        b"O" => PS_CIRCLE,
        b"/\\" => PS_TRIANGLE,
        b"[]" => PS_SQUARE,
        _ => PS_KEY,
    }
}

/// The hint toast, console-edition style: panel chrome, badge, dark ink.
fn draw_tutorial(font: &FontAtlas) {
    let (step, t, on) = unsafe { (TUT_STEP, TUT_TIMER, TUT_ENABLED) };
    if !on || step >= TUT_DONE {
        return;
    }
    // A short breath before each new hint, so an advance reads as such.
    if t < 40 && step != 0 {
        return;
    }
    let (key, text) = TUT_STEPS[step];
    let bw = if key.is_empty() {
        0
    } else {
        key.len() as i16 * 8 + 10
    };
    let w = bw + text.len() as i16 * 8 + 12;
    let x = SCREEN_W as i16 - 6 - w;
    // Below the dragon's boss bar (text at 4, bar to 21) when there is one.
    let y = if mob::dragon_status().is_some() {
        26i16
    } else {
        6i16
    };
    rect(x - 2, y - 2, w + 4, 18, 0, 0, 0);
    rect(x, y, w, 14, 0xC6, 0xC6, 0xC6);
    let mut tx = x + 6;
    if !key.is_empty() {
        tx = ui_badge(font, tx, y + 3, key, badge_tint(key)) + 3;
    }
    ui_text(font, tx, y + 3, text, MC_INK);
}

// Sleep prompt: set each frame from the pick, drawn with the HUD.
static mut PROMPT_SLEEP: bool = false;

fn draw_sleep_prompt(font: &FontAtlas) {
    if !unsafe { PROMPT_SLEEP } {
        return;
    }
    let w = 23 + 3 + 5 * 8;
    let x = (SCREEN_W as i16 - w) / 2;
    let y = HUD_ROW_Y - 18;
    let nx = ui_badge(font, x, y, "L2", PS_KEY) + 3;
    ui_text(font, nx + 1, y + 1, "SLEEP", (0, 0, 0));
    ui_text(font, nx, y, "SLEEP", (0xF0, 0xF0, 0xF0));
}

/// Which tab a recipe lives on, from the active frozen layout revision.
#[inline]
fn recipe_tab(i: usize) -> usize {
    crate::layout::recipe_tab(i)
}

#[inline(never)]
fn can_craft(i: usize) -> bool {
    let r = crate::layout::recipe(i);
    if crate::mode::virtual_creative() {
        return true;
    }
    let mut k = 0;
    while k < r.n_in as usize {
        if inv_count(r.in_item[k]) < r.in_qty[k] {
            return false;
        }
        k += 1;
    }
    true
}

/// Consume a recipe's inputs and grant its output (item to INV, or tool upgrade).
#[inline(never)]
#[optimize(size)]
fn craft(i: usize, player: &mut Player) {
    if !can_craft(i) {
        return;
    }
    mark_world_dirty();
    let r = crate::layout::recipe(i);
    if !crate::mode::creative() {
        let mut k = 0;
        while k < r.n_in as usize {
            unsafe { STOCK.remove_item(r.in_item[k], r.in_qty[k]) };
            k += 1;
        }
    }
    if is_tool_recipe(r.out) {
        let class = match r.out {
            CRAFT_AXE => TOOL_AXE,
            CRAFT_SHOVEL => TOOL_SHOVEL,
            CRAFT_SWORD => TOOL_SWORD,
            _ => TOOL_PICK,
        };
        let tier = r.out_qty as u8;
        let item = inventory::tool_item(class, tier);
        inv_give(item, 1);
        unsafe {
            EQUIP_MSG = match r.out {
                CRAFT_AXE => "AXE CRAFTED",
                CRAFT_SHOVEL => "SHOVEL CRAFTED",
                CRAFT_SWORD => "SWORD CRAFTED",
                _ => "PICKAXE CRAFTED",
            };
            EQUIP_T = 100;
        }
        let _ = player;
    } else if let Some(slot) = armor_recipe_slot(r.out) {
        // A piece goes to the inventory; the inventory screen wears it.
        inv_give(armor_item(r.out_qty as usize - 1, slot), 1);
    } else {
        inv_give(r.out, r.out_qty);
    }
}

#[cfg_attr(target_arch = "mips", no_mangle)]
pub fn main() {
    tty::println("voxide: boot");

    gpu::init(VideoMode::Ntsc, Resolution::R320X240);
    #[cfg(not(target_arch = "mips"))]
    sync_screen_mode();
    #[cfg(target_arch = "mips")]
    {
        gpu::set_draw_area(0, 0, SCREEN_W - 1, SCREEN_H - 1);
        gpu::set_draw_offset(0, 0);
    }

    unsafe {
        BLOCK_TEX = tex::upload();
    }
    init_mat_tables();
    refresh_mat_ccmd();
    // ORDER MATTERS: enable analog BEFORE turning on interrupts. The DualShock
    // analog-enable is a tight one-shot SIO config dance (0x43/0x44) with no
    // retry; a VBlank ISR firing mid-dance desyncs it on real hardware, leaving
    // the pad in digital mode (stick dead) for the whole session while the
    // retrying poll keeps the buttons alive. install_vblank_counter() flips on
    // CPU interrupts, so it must run AFTER the handshake. (Latent until psx-rt
    // 2aceef5c fixed an MFC0 hazard that had kept interrupt-enable from actually
    // taking effect -- which is why analog "used to work".)
    let _ = poll_pad();
    interrupts::install_vblank_counter();
    load_shared_settings();
    sfx::init();
    let mut fb = screen::Screen::new();
    // The splash runs from boot-only memory (.boot, build.rs) and hands back its font, which stays in
    // VRAM at FONT_TPAGE / FONT_CLUT (what every later draw uses).
    let font = show_intro(&mut fb);
    // After the intro, not before: it reads the disc twice, which would shift
    // the splash's timing, and the splash is checked at a fixed tick.
    music::init();
    #[cfg(feature = "hwtest")]
    {
        hwtest::run(&mut fb, &font);
        return;
    }

    unsafe {
        let mut z = 1usize;
        while z < RECIP_LEN {
            RECIP[z] = (PROJ_H << 16) / z as i32;
            z += 1;
        }
    }

    let (spawn_bx, spawn_bz) = if SPAWN_GREEN {
        world::pick_spawn(SPAWN_BX, SPAWN_BZ)
    } else {
        (SPAWN_BX, SPAWN_BZ)
    };
    unsafe {
        WORLD_BX = spawn_bx;
        WORLD_BZ = spawn_bz;
        RESPAWN_BX = spawn_bx;
        RESPAWN_BZ = spawn_bz;
    }
    // No synchronous boot gen: the main menu appears immediately and pumps the
    // streaming machinery while it is up, so the world assembles behind the
    // buttons. PLAY finishes any remainder behind the plain progress bar
    // (usually nothing is left by the time a human has picked an option).
    world::boot_prepare(spawn_bx, spawn_bz);
    // One pass of this loop is one visit to the title screen and the world
    // after it; SAVE AND QUIT TO TITLE ends the pass. Continuous attract mode
    // skips the title for its next pass and reuses the TITLE_DEMO loader.
    // (The body is not indented a level: the gameplay loop's source is left as
    // it was.)
    let mut skip_title = false;
    // Host launch shortcuts: the native port's CLI can enter a world, load a
    // save slot or start a CD demo directly instead of walking the title menu.
    #[cfg(not(target_arch = "mips"))]
    {
        if let Some(slot) = psx_rt::host_start_load_slot() {
            unsafe {
                TITLE_LOAD = true;
                TITLE_LOAD_SLOT = slot;
            }
            skip_title = true;
        } else if let Some((seed, flat, sky)) = psx_rt::host_start_new_world() {
            clear_world_entities();
            save::set_world(1);
            save::set_world_name(b"WORLD   ");
            let mut flags = 0u8;
            if flat {
                flags |= mode::FLAG_FLAT;
            } else if sky {
                flags |= mode::FLAG_SKY;
            }
            mode::apply_flags(flags);
            world::prepare_new_world(seed);
            let (bx, bz) = if SPAWN_GREEN {
                world::pick_spawn(SPAWN_BX, SPAWN_BZ)
            } else {
                (SPAWN_BX, SPAWN_BZ)
            };
            unsafe {
                WORLD_BX = bx;
                WORLD_BZ = bz;
                RESPAWN_BX = bx;
                RESPAWN_BZ = bz;
            }
            finish_world_gen(&mut fb, &font);
            skip_title = true;
        } else if let Some(index) = psx_rt::host_start_demo_cd() {
            unsafe {
                TITLE_DEMO = true;
                TITLE_DEMO_CD = true;
                TITLE_DEMO_INDEX = index;
                TITLE_ATTRACT = false;
            }
            skip_title = true;
        }
    }
    loop {
        if !skip_title {
            main_menu(&mut fb, &font);
        }
        #[cfg(not(target_arch = "mips"))]
        ui_poll_mouse(false);
        skip_title = false;
        music::enter_world();
        tty::println("voxide: world ready");
        // The starter kit for both a fresh boot and however many NEW WORLD
        // reseeds happened in the menu.
        reset_game_state();
        let mut player = spawn_player();
        #[cfg(feature = "ui-fixture")]
        fixture::spawn_pitch(&mut player);
        #[cfg(feature = "block-lab")]
        {
            player.pitch = -240;
        }
        mob::populate(player.x, player.z);
        // Prime the edge detector with whatever is ACTUALLY held right now, not
        // NONE. The title screen exits on START, world generation then runs for
        // several seconds without polling, and the player is usually still holding
        // the button when the gameplay loop starts. Against a NONE baseline that
        // reads as a fresh press and drops you into the world with the options menu
        // already open.
        let mut previous = poll_pad().buttons;
        #[cfg(not(target_arch = "mips"))]
        {
            let _ = psx_io::ui::take_mouse_look();
        }
        // Real pad edge state for demo playback cancel (kept separate from the
        // recorded pad fed to gameplay).
        let mut real_prev = previous;
        // Frames since the world opened. Monotonic: it counts loop iterations and
        // nothing else moves it.
        let mut frame: u32 = 0;
        // The world clock, in frames: `frame` plus however much sleeping has
        // skipped.
        //
        // Separate because sleeping jumps it to dawn, and this used to be `frame`
        // itself. Everything reading a frame count for another reason was dragged
        // forward with it -- the telemetry frame boundary, the demo's scripted
        // timings, the `% 8` and `% 7` periodic work, and the particle and mob RNG
        // seeds all skipped a few hundred frames on every night slept through. One
        // counter cannot be both monotonic and skippable.
        let mut day: u32 = 0;
        let mut prev_vbl = interrupts::vblank_count();
        // Game time runs on the shared psx-tick clock: one sim tick per VBlank,
        // and a frame catches up every tick owed since the last one, up to
        // MAX_CATCHUP (half a second). Longer stalls -- the loading screen behind
        // a dimension change -- drop the excess, counted in the clock's stats.
        let mut game_clock = psx_tick::FixedClock::new(
            psx_tick::TickConfig::new(psx_tick::TickRate::HZ60).with_cap(MAX_CATCHUP as u16),
            prev_vbl.wrapping_add(1),
        );
        // Demo playback wall-clock pacing: recorded frames carry sim_n ticks
        // each; consume them at one recorded tick per VBlank so a demo plays at
        // real-time speed even on a host/console whose render rate is below
        // the recording's frame rate. Frames behind schedule skip rendering
        // (still stepping sim + deterministic streaming); frames ahead of
        // schedule hold the previous picture instead of advancing early.
        let mut play_clock_on = false;
        let mut play_start_vbl = 0u32;
        let mut play_ticks = 0u32;
        let mut cast_t: u16 = 0; // fishing: frames until a bite while the rod is cast
        let mut swing: u32 = 0; // held-item swing countdown in sim ticks (mine/place/attack)
        let mut dig_t: u32 = 0; // sim ticks since the last dig sound
        let mut mine_active = false;
        // Frames spent standing in portal sheet. Java makes you wait ~4s in
        // survival; a shorter dwell here, but a dwell all the same, so brushing
        // past a portal does not fling you into the Inferno.
        let mut portal_dwell: u16 = 0;
        let (mut mine_x, mut mine_y, mut mine_z) = (0i32, 0i32, 0i32);
        let mut mine_progress: u32 = 0;
        let mut mine_den: u32 = 0;
        let mut mine_cool: u32 = 0; // sim ticks before the next block starts to break
        #[cfg(not(target_arch = "mips"))]
        let mut cam_prev: Option<CamSnap> = None;
        #[cfg(not(target_arch = "mips"))]
        let mut cam_cur: Option<CamSnap> = None;
        let mut menu: u8 = 0; // 0 none, 1 crafting, 2 chest, 3 furnace
        let mut menu_sel = 0usize;
        let mut chest_idx = 0usize;
        // Continuous attract mode (title ATTRACT MODE button): natural demo
        // ends chain into the next demo; real pad input still exits to title.
        let mut attract_loop = false;
        let mut chain_next = false;

        // A saved world picked from the title's PLAY GAME list: the same load
        // the game menu runs. A save that will not read back sends the player
        // back to a title that says so, rather than into a new world.
        if unsafe { TITLE_LOAD } {
            unsafe { TITLE_LOAD = false };
            let slot = unsafe { TITLE_LOAD_SLOT };
            if load_game(&mut player, &mut day, &mut fb, &font, slot).is_ok() {
                portal_dwell = PORTAL_IMMUNE;
                previous = poll_pad().buttons;
                real_prev = previous;
            } else {
                unsafe { TITLE_UNREADABLE = true };
                quit_to_title(&mut fb, &font, frame);
                continue;
            }
        }

        // A title-picked card demo or title-song-end CD demo: load the single
        // demo file and its snapshot, then enter playback with fresh clocks.
        if unsafe { TITLE_DEMO } {
            let cd = unsafe { TITLE_DEMO_CD };
            let slot = unsafe { TITLE_DEMO_SLOT };
            let index = unsafe { TITLE_DEMO_INDEX };
            let attract = unsafe { TITLE_ATTRACT };
            unsafe {
                TITLE_DEMO = false;
                TITLE_DEMO_CD = false;
                TITLE_ATTRACT = false;
            }
            let loaded = if cd {
                demo_run::load_cd_demo(index, &mut player, &mut day, &mut fb, &font)
            } else {
                demo_run::load_card_demo(slot, &mut player, &mut day, &mut fb, &font)
            };
            if loaded.is_ok() {
                attract_loop = attract;
                frame = 0;
                unsafe { SIM_TICK = 0 };
                menu = 0;
                portal_dwell = 0;
                let pad_state = poll_pad();
                previous = ButtonState::NONE;
                real_prev = pad_state.buttons;
                demo_run::reset_real_input(&pad_state);
                prev_vbl = interrupts::vblank_count();
                game_clock = psx_tick::FixedClock::new(
                    psx_tick::TickConfig::new(psx_tick::TickRate::HZ60)
                        .with_cap(MAX_CATCHUP as u16),
                    prev_vbl.wrapping_add(1),
                );
            } else {
                if let Err(e) = loaded {
                    set_demo_load_notice(e);
                }
                quit_to_title(&mut fb, &font, frame);
                continue;
            }
        }

        // PLAY GAME or the world list may still be held after the title exits.
        let mut menu_held = menu_tree::latch_buttons(previous);
        #[cfg(not(target_arch = "mips"))]
        {
            let mut id = 0u16;
            while id < 128 {
                psx_io::agent::set_item_name(id as u8, block_name(id as u8));
                id += 1;
            }
            psx_io::agent::set_ready();
        }
        loop {
            #[cfg(not(target_arch = "mips"))]
            sync_screen_mode();
            // Stop any SFX voice whose sample has ended. Ahead of everything that
            // might start one, so a sound keyed this frame is not cut by the
            // deadline of the one it replaced.
            sfx::tick();
            music::tick();
            telemetry::frame_begin(frame); // profiler frame boundary (no-op without the feature)
            telemetry::stage_begin(50); // TEMP: whole loop body minus vsync
                                        // Honest frame cost: VBlank IRQs elapsed since the last loop top.
                                        // 1 vbl = 60 fps, 2 = 30, 3 = 20 (NTSC). Read before doing work.
            let now_vbl = interrupts::vblank_count();
            let dt = now_vbl.wrapping_sub(prev_vbl).max(1);
            prev_vbl = now_vbl;
            let fps = (60 / dt).min(99);
            // Demo playback: recorded frames drive simulation/input; a playback
            // tick clock keeps their wall duration at one sim tick per VBlank so
            // a PC-recorded 60 Hz demo plays correctly on slower PS1 frames.
            let mut play_hold = false;
            let mut play_skip_render = false;
            let play_frame = if demo_run::playing() {
                if !play_clock_on {
                    play_clock_on = true;
                    play_start_vbl = interrupts::vblank_count();
                    play_ticks = 0;
                }
                let elapsed = interrupts::vblank_count().wrapping_sub(play_start_vbl);
                if elapsed < play_ticks {
                    play_hold = true;
                    None
                } else {
                    let f = demo_run::next_playback_frame();
                    if let Some(st) = f {
                        if elapsed > play_ticks {
                            play_skip_render = true;
                        }
                        play_ticks = play_ticks.wrapping_add(st.sim_n as u32);
                    }
                    f
                }
            } else {
                play_clock_on = false;
                None
            };
            if play_hold {
                // Hold the displayed frame until the recorded clock advances.
                interrupts::wait_vblank();
                continue;
            }
            if demo_run::playing() && play_frame.is_none() {
                if attract_loop {
                    // Natural end of a continuous-attract demo: queue the next
                    // demo for the next pass's TITLE_DEMO loader, skipping the
                    // title menu. Real pad input leaves chain_next false.
                    chain_next = attract_next_demo(frame, real_prev);
                }
                break;
            }
            let rec_paused = demo_run::recording()
                && (menu == MENU_OPTIONS || menu == MENU_CHEAT || menu == MENU_CONTROLS);
            #[cfg(not(target_arch = "mips"))]
            let frame_unlocked = {
                let allow = menu == 0
                    && !sleep::active()
                    && !demo_run::playing()
                    && !demo_run::recording()
                    && !save::busy();
                psx_io::ui::set_render_pacing(allow);
                allow && psx_io::ui::frame_rate_unlocked()
            };
            #[cfg(target_arch = "mips")]
            let frame_unlocked = false;
            // Fixed-timestep count: every game-time system (player, mobs,
            // survival, world timers, fluids, particles, drops) advances this many
            // sim ticks this frame, one per elapsed vblank, so game time runs at
            // units::SIM_HZ whatever the frame rate. `lockstep` (A/B validation
            // builds only) runs one sim tick per poll, so two builds of different
            // speed reach identical state at every poll.
            let sim_n = if let Some(st) = play_frame {
                st.sim_n as u32
            } else if rec_paused {
                // Recording is suspended while a pause page is open: the frame
                // clock and input stream stay frozen and no catch-up accrues.
                let now = interrupts::vblank_count();
                game_clock.realign(now.wrapping_add(1));
                game_clock.end_frame();
                0
            } else if cfg!(feature = "lockstep") {
                1
            } else {
                // Wait for a tick rather than invent one: a frame shorter than a
                // VBlank must not advance game time.
                let mut n = 0u32;
                loop {
                    let now = interrupts::vblank_count();
                    while game_clock.due(now) {
                        n += 1;
                    }
                    if n != 0 || frame_unlocked {
                        break;
                    }
                }
                game_clock.end_frame();
                n
            };
            let render_only = sim_n == 0 && frame_unlocked;
            #[cfg(not(target_arch = "mips"))]
            unsafe {
                RENDER_ONLY_FRAME = render_only;
            }

            telemetry::stage_begin(49); // TEMP: pad poll (SIO exchange)
            let state = poll_pad();
            telemetry::stage_end(49);
            let mut pad = if render_only { ButtonState::NONE } else { state.buttons };
            let (live_l, live_r) = if render_only {
                ((0, 0), (0, 0))
            } else {
                live_sticks(&state)
            };
            let mut lstick = live_l;
            let mut rstick = live_r;
            let mut rec_state: Option<demo::FrameState> = None;
            if demo_run::playing() {
                // Any real pad input instantly cancels playback; gameplay
                // receives the recorded buttons/sticks and sim_n.
                if demo_run::real_input(&state, real_prev) {
                    break;
                }
                real_prev = state.buttons;
                if demo_run::playing() && frame % 20 == 0 && !music::disc_is_game() {
                    set_title_notice("DEMO STOPPED: REINSERT GAME DISC");
                    break;
                }
                if let Some(st) = play_frame {
                    pad = ButtonState::from_bits(st.buttons);
                    let (lv, rv) = if demo_run::raw_axes() {
                        st.raw_axis_vectors()
                    } else {
                        st.stick_vectors()
                    };
                    lstick = lv;
                    rstick = rv;
                    demo_run::apply_audio_at(frame);
                    if frame == 0 {
                        // The first recorded frame is the baseline: a confirm
                        // button still held as playback starts is not a fresh
                        // gameplay press (and the reset jump delay suppresses
                        // its held-jump repeat).
                        previous = pad;
                        menu_held = menu_tree::latch_buttons(pad);
                    }
                }
            } else if demo_run::recording() {
                // Map live sticks through the deadzones into the canonical
                // direction/speed codec, then feed gameplay the decoded
                // result so recording and playback see identical input.
                let l = lstick;
                let r = rstick;
                let st = demo::FrameState::from_raw_sticks_outer(
                    pad.bits(),
                    l.0,
                    l.1,
                    r.0,
                    r.1,
                    unsafe { SET_MOVE_DZ },
                    live_move_outer(),
                    unsafe { SET_LOOK_DZ },
                    sim_n,
                );
                let (lv, rv) = st.stick_vectors();
                lstick = lv;
                rstick = rv;
                rec_state = Some(st);
            }
            #[cfg(not(target_arch = "mips"))]
            let mouse_look = {
                let direct = !demo_run::recording() && !demo_run::playing();
                psx_io::ui::set_mouse_look_direct(direct);
                if render_only {
                    (0, 0)
                } else {
                    let d = psx_io::ui::take_mouse_look();
                    if direct { d } else { (0, 0) }
                }
            };
            if save::busy() {
                save_step(&mut pad, previous);
                if menus::quit_ready() {
                    break;
                }
                if save::busy() {
                    present_saving(&mut fb, &font);
                    previous = pad;
                    frame = frame.wrapping_add(1);
                    continue;
                }
            }
            if demo_run::recording()
                && menu == 0
                && frame != 0
                && frame % 30 == 0
                && !music::disc_is_game()
            {
                menu = MENU_OPTIONS;
                menu_sel = 0;
                menus::open_pause();
                unsafe { OPT_MSG = "GAME DISC REMOVED" };
            }
            let go = menu == 0 && pad.pressed_since(previous, button::SELECT);
            if !render_only {
                regions::step(&mut player, go, day, &mut fb, &font);
            }
            if menus::quit_ready() {
                break;
            }
            #[cfg(feature = "pick-lab")]
            picklab::frame(frame, &mut player, &mut lstick, &mut rstick);
            #[cfg(feature = "tool-lab")]
            toollab::frame(frame, &mut player, &mut lstick, &mut rstick);
            if POSE_TEST {
                // Freeze all input and pin the exact pose; two ordinary edits
                // build the trigger tower ahead of the player, then nothing else
                // ever changes -- the scene is static from here on.
                pad = ButtonState::NONE;
                lstick = (0, 0);
                rstick = (0, 0);
                player.yaw = POSE_YAW;
                player.pitch = POSE_PITCH;
                if frame == 30 || frame == 40 {
                    // Two ordinary edits, ten frames apart, exercising the edit
                    // remesh chain; surface_y is re-read so the second lands on
                    // the first (the first raises the surface by one).
                    let bx = world_to_block_x(player.x);
                    let bz = world_to_block_z(player.z);
                    let sy = world::surface_y(bx, bz + 2);
                    let b = if frame == 30 { DIRT } else { STONE };
                    set_block_i32(bx, sy, bz + 2, b);
                }
            }

            #[cfg(not(target_arch = "mips"))]
            {
                // PC mouse UI is a host-only convenience, not part of the pad
                // stream; keep it out of demo recording/playback so a take
                // recorded on PC replays identically on PlayStation.
                ui_poll_mouse(menu != 0 && !demo_run::recording() && !demo_run::playing());
            }
            let was_in_menu = menu != 0;
            // Capture menu/modal ownership before a confirmation, menu close or
            // modal button can leak into the world on the same or next poll.
            let world_pad = menu_tree::world_pad(pad, was_in_menu || menu != 0, &mut menu_held);
            // Recording suspends in the pause pages (those frames are not in
            // the demo stream), so only START stays latched across the pause
            // to stop a still-held close press reopening the menu; other menu
            // buttons must keep the same edge as playback, which skips the
            // pause frames altogether.
            if demo_run::recording()
                && matches!(menu, MENU_OPTIONS | MENU_CHEAT | MENU_CONTROLS)
            {
                menu_held = ButtonState::from_bits(menu_held.bits() & button::START);
            }
            // Bedrock PS layout: SQUARE toggles crafting, TRIANGLE the inventory.
            // Each opener only acts from the world or its own menu -- SQUARE means
            // "withdraw" inside the chest/furnace panels. Only the pause menu
            // (START) stops the world; see `paused` below.
            if (menu == 0 || menu == 1) && pad.pressed_since(previous, button::SQUARE) {
                menu = if menu == 1 { 0 } else { 1 };
                menu_sel = 0;
                unsafe { AT_BENCH = false }; // the handheld menu is the pocket grid
                craft::craft_open(&player);
                sfx::blip();
            }
            // Inside the inventory TRIANGLE is Quick Move; CIRCLE or START close.
            if menu == 0 && pad.pressed_since(previous, button::TRIANGLE) {
                menu = MENU_INV;
                inv::inventory_open(player.selected);
                sfx::blip();
            }
            // START opens the options menu, and closes whatever menu is open
            // (the death screen excepted -- only respawn leaves it). From the
            // world use the menu-owned latch so closing a modal with Start
            // cannot reopen pause; inside a menu Start still closes it.
            // Playback blocks the pause tree from gameplay (a world Start frame
            // is never recorded: it suspends the take), but must still honor a
            // recorded START that closes a crafting/inventory/container menu;
            // recording captures those frames in the input stream.
            let start_pad = if menu == 0 { world_pad } else { pad };
            let start_allowed = !demo_run::playing() || menu != 0;
            if menu != MENU_DEAD
                && start_allowed
                && start_pad.pressed_since(previous, button::START)
            {
                if menu != 0
                    && matches!(menu, MENU_OPTIONS | MENU_CHEAT | MENU_CONTROLS)
                    && demo_run::recording()
                    && !music::disc_is_game()
                {
                    unsafe { OPT_MSG = "GAME DISC REMOVED" };
                } else {
                    menu = if menu == 0 { MENU_OPTIONS } else { 0 };
                    menu_sel = 0;
                    if menu == MENU_OPTIONS {
                        if !demo_run::recording() {
                            // Level the frozen view behind the pause menu; a demo
                            // pauses without replaying that visual state change.
                            player.bob_amp = 0;
                        }
                        menus::open_pause();
                    }
                }
            }

            if menu != 0 {
                #[cfg(not(target_arch = "mips"))]
                {
                    let ui = ui_mouse();
                    if ui.right && matches!(menu, MENU_OPTIONS | MENU_CHEAT | MENU_CONTROLS | 1) {
                        pad = ButtonState::from_bits(pad.bits() | button::CIRCLE);
                    }
                }
                let n = match menu {
                    1 => 0,        // the crafting strip navigates itself (craft.rs)
                    2 => 0,        // the container panes navigate themselves (inv.rs)
                    MENU_INV => 0, // the grid navigates itself (inv.rs)
                    MENU_CHEAT => cheat::ROWS.len(),
                    MENU_OPTIONS => 0, // the options tree keeps its own cursors (menus.rs)
                    MENU_DEAD => 1,
                    _ => 0,
                };
                // Crafting can shrink under the cursor (tab switch, filter, the
                // last affordable recipe crafted); keep the selection in the list.
                if menu_sel >= n {
                    menu_sel = n.saturating_sub(1);
                }
                // Hold-to-scroll: the first press steps once; keep holding and
                // after a short delay it repeats fast, the console list feel.
                let nav_up = nav_repeat(pad.is_held(button::UP), unsafe { &mut NAV_UP_T });
                let nav_down = nav_repeat(pad.is_held(button::DOWN), unsafe { &mut NAV_DOWN_T });
                if n > 0 && nav_up {
                    menu_sel = (menu_sel + n - 1) % n;
                    sfx::blip();
                }
                if n > 0 && nav_down {
                    menu_sel = (menu_sel + 1) % n;
                    sfx::blip();
                }
                // CIRCLE backs out of any menu, the PS convention -- except the
                // death screen, which only CROSS (respawn) leaves.
                if menu == MENU_DEAD {
                    if pad.pressed_since(previous, button::CROSS) {
                        // Java's world carries on through a death: the mobs stay
                        // where they are (they used to be wiped, tamed wolves too).
                        // A death in the Inferno or the Void respawns in the
                        // overworld, as Java's does, not at the overworld spawn's
                        // coordinates inside the other dimension.
                        let away = world::dimension() != world::DIM_OVERWORLD;
                        // Without the overworld's file there is nowhere to wake
                        // up: the death screen waits for the card.
                        if away
                            && !regions::leave_for(
                                &player,
                                world::DIM_OVERWORLD,
                                true,
                                day,
                                &mut fb,
                                &font,
                            )
                        {
                            previous = pad;
                            continue;
                        }
                        if away {
                            let (rbx, rbz) = unsafe { (RESPAWN_BX, RESPAWN_BZ) };
                            mob::leave_dimension();
                            enter_dimension(world::DIM_OVERWORLD, rbx, rbz, &mut fb, &font);
                            save::apply_edits();
                            mob::settle_dragon(false, 0, 0);
                        }
                        // The inventory survives a death, so the armour on your
                        // back goes into it, and the off hand stays.
                        player = spawn_player();
                        unstuck_player(&mut player);
                        // After the move: a piece the pack has no room for
                        // drops beside the player, not where they died.
                        equip::take_all_off(&mut player);
                        unsafe {
                            SNEAK_LATCH = false;
                            if HAS_DEATH {
                                DEATH_TOAST_T = 160;
                            }
                        }
                        if away {
                            regions::arrived(&player, day, &mut fb, &font);
                        }
                        menu = 0;
                    }
                } else if menu == MENU_INV || menu == MENU_CONTROLS {
                    if menu_card_input(menu, pad, previous, &mut player) {
                        menu = if menu == MENU_CONTROLS {
                            MENU_OPTIONS
                        } else {
                            0
                        };
                    }
                } else if pad.pressed_since(previous, button::CIRCLE) && !inv::put_back(menu, &player) {
                    if menu == MENU_CHEAT {
                        // Back on GAMEPLAY, where CHEATS was opened.
                        menu = MENU_OPTIONS;
                    } else if menu == MENU_OPTIONS {
                        // Up one level; from the first page, out of the menu.
                        if menus::back() {
                            if demo_run::recording() && !music::disc_is_game() {
                                unsafe { OPT_MSG = "GAME DISC REMOVED" };
                            } else {
                                menu = 0;
                            }
                        }
                    } else {
                        menu = 0;
                    }
                } else if menu == MENU_OPTIONS {
                    match menus::input(
                        pad,
                        previous,
                        nav_up,
                        nav_down,
                        Some((&mut player, &mut day)),
                        &mut fb,
                        &font,
                    ) {
                        menus::Out::None => {}
                        menus::Out::Close => {
                            if demo_run::recording() && !music::disc_is_game() {
                                unsafe { OPT_MSG = "GAME DISC REMOVED" };
                            } else {
                                menu = 0;
                            }
                        }
                        menus::Out::Controls => menu = MENU_CONTROLS,
                        menus::Out::Cheats => {
                            menu = MENU_CHEAT;
                            menu_sel = menus::cheat_cursor();
                        }
                        menus::Out::ResetChunk => {
                            if reset_chunk_select(&mut player, &font, &mut fb) {
                                menu = 0;
                                if demo_run::recording() {
                                    previous = demo_run::prev_buttons();
                                } else {
                                    let now = poll_pad().buttons;
                                    previous = now;
                                    menu_held = menu_tree::latch_buttons(now);
                                }
                            }
                        }
                        // A save made at the Void arrival point loads standing in
                        // the rebuilt return portal: be immune until you step
                        // out, as on arrival.
                        menus::Out::Loaded => portal_dwell = PORTAL_IMMUNE,
                        menus::Out::RecordDemo => {
                            if demo_run::start_recording_flow(
                                &mut player,
                                &mut day,
                                &mut fb,
                                &font,
                            ) {
                                menu = 0;
                                menu_sel = 0;
                                portal_dwell = 0;
                                cast_t = 0;
                                swing = 0;
                                dig_t = 0;
                                mine_active = false;
                                mine_progress = 0;
                                mine_cool = 0;
                                frame = 0;
                                unsafe { SIM_TICK = 0 };
                                // Baseline the edge detector on the confirm
                                // button still held after the start prompt so
                                // Space/Cross does not become a recorded jump.
                                let pad_state = poll_pad();
                                previous = pad_state.buttons;
                                menu_held = menu_tree::latch_buttons(pad_state.buttons);
                                real_prev = pad_state.buttons;
                                prev_vbl = interrupts::vblank_count();
                                game_clock = psx_tick::FixedClock::new(
                                    psx_tick::TickConfig::new(psx_tick::TickRate::HZ60)
                                        .with_cap(MAX_CATCHUP as u16),
                                    prev_vbl.wrapping_add(1),
                                );
                                continue;
                            }
                        }
                        menus::Out::StopRecording => {
                            if !demo_run::stop_screen(false, &mut fb, &font) {
                                menu = 0;
                                previous = poll_pad().buttons;
                                real_prev = previous;
                                menu_held = menu_tree::latch_buttons(previous);
                            }
                            // The stop/save modal can block for seconds; do not
                            // turn that elapsed time into a sim catch-up burst.
                            prev_vbl = interrupts::vblank_count();
                            game_clock.realign(prev_vbl.wrapping_add(1));
                            game_clock.end_frame();
                        }
                        menus::Out::Save => {
                            if demo_run::recording()
                                && !demo_run::end_recording_for_card_action(&mut fb, &font)
                            {
                                previous = pad;
                            } else {
                                // Put the saving screen up before the synchronous
                                // edit compaction / payload pack can block the CPU.
                                present_saving(&mut fb, &font);
                                save::begin(&player, day);
                                previous = pad;
                                frame = frame.wrapping_add(1);
                                continue;
                            }
                        }
                    }
                } else if menu == MENU_CHEAT {
                    #[cfg(not(target_arch = "mips"))]
                    {
                        let (ns, click) = cheat::mouse_hover(menu_sel);
                        menu_sel = ns;
                        if click {
                            pad = ButtonState::from_bits(pad.bits() | button::CROSS);
                        }
                    }
                    match cheat::input(pad, previous, menu_sel, &mut player) {
                        cheat::Act::None => {}
                        cheat::Act::Time(t) => {
                            // Forward to that point of the day, as sleeping does.
                            let target = t as u32 * DAY_LEN / 24_000; // fits u32: 18,000 x DAY_LEN
                            day += (target + DAY_LEN - day % DAY_LEN) % DAY_LEN;
                        }
                        cheat::Act::Travel(to) => {
                            travel_to(&mut player, to, day, &mut fb, &font);
                            portal_dwell = PORTAL_IMMUNE;
                            menu = 0;
                        }
                        cheat::Act::Home => {
                            if world::dimension() != world::DIM_OVERWORLD {
                                travel_to(&mut player, world::DIM_OVERWORLD, day, &mut fb, &font);
                            }
                            let sp = spawn_player();
                            player.x = sp.x;
                            player.y = sp.y;
                            player.z = sp.z;
                            unstuck_player(&mut player);
                            player.vy = 0;
                            player.fall_peak = player.y;
                            world::recenter(world_to_block_x(player.x), world_to_block_z(player.z));
                            portal_dwell = PORTAL_IMMUNE;
                            menu = 0;
                        }
                        cheat::Act::Death => {
                            if let Some((dim, dx, dy, dz)) = last_death() {
                                if regions::leave_for(
                                    &player,
                                    dim,
                                    false,
                                    day,
                                    &mut fb,
                                    &font,
                                ) {
                                    mob::leave_dimension();
                                    clear_world_entities();
                                    enter_dimension(dim, dx, dz, &mut fb, &font);
                                    save::apply_edits();
                                    player.x = block_to_world_x(dx) + BLOCK / 2;
                                    player.z = block_to_world_z(dz) + BLOCK / 2;
                                    player.y = dy * BLOCK;
                                    unstuck_player(&mut player);
                                    player.vy = 0;
                                    player.fall_peak = player.y;
                                    world::recenter(dx, dz);
                                    mob::settle_dragon(dim == world::DIM_VOID, player.x, player.z);
                                    portal_dwell = PORTAL_IMMUNE;
                                    menu = 0;
                                }
                            }
                        }
                    }
                } else if menu == 1 {
                    craft::craft_input(pad, previous, &mut player);
                    player.selected = held_item();
                    if craft::take_to_grid() {
                        menu = MENU_INV;
                        inv::inventory_open_grid();
                    }
                } else if menu == 2 {
                    inv::chest_input(chest_idx, pad, previous);
                    player.selected = held_item();
                } else {
                    inv::furnace_input(chest_idx, pad, previous);
                    player.selected = held_item();
                }
            } else if !render_only && !rec_paused {
                // Hotbar select: L1/R1 step the 9 real slots (Bedrock's shoulder
                // scroll), wrapping, empty slots included -- an empty slot is an
                // empty hand, as in the original. TRIANGLE's inventory panel jumps
                // straight to an item. Tools are not cycled: crafting a tier
                // equips it and better never hurts (no durability here).
                hotbar_sync(&mut player);
                equip::sync(&mut player);
                inv::settle_hand(&player); // before the grid: the stack may go back into it
                grid::return_all(); // whatever the 2x2 grid held goes back when its screen closes
                if pad.pressed_since(previous, button::R1)
                    || pad.pressed_since(previous, button::L1)
                {
                    player.attack_t = 0; // switching items restarts the attack cooldown
                }
                if pad.pressed_since(previous, button::R1) {
                    if legacy::active() {
                        legacy::step_hotbar(1);
                        legacy::sync_stock();
                        legacy::sync_player(&mut player);
                    } else {
                        let next = (unsafe { STOCK.selected } as usize + 1) % HOTBAR_VIS;
                        unsafe { STOCK.set_selected(next) };
                        player.selected = held_item();
                    }
                    sfx::blip();
                }
                if pad.pressed_since(previous, button::L1) {
                    if legacy::active() {
                        legacy::step_hotbar(-1);
                        legacy::sync_stock();
                        legacy::sync_player(&mut player);
                    } else {
                        let prev = (unsafe { STOCK.selected } as usize + HOTBAR_VIS - 1) % HOTBAR_VIS;
                        unsafe { STOCK.set_selected(prev) };
                        player.selected = held_item();
                    }
                    sfx::blip();
                }
                // L1 and R1 together (one pressed with the other held) swap the
                // hands, Java's swap-hands key. The two steps above cancel, so the
                // selection is back where it was.
                let (l, r) = (button::L1, button::R1);
                if (pad.pressed_since(previous, l) && pad.is_held(r))
                    || (pad.pressed_since(previous, r) && pad.is_held(l))
                {
                    if legacy::active() {
                        legacy::swap_hands(&mut player);
                    } else {
                        equip::swap_hands(&mut player);
                    }
                }
            }
            // Java pauses a single-player world only for the pause menu (OPTIONS
            // here, and the cheat menu behind it). Inventory, crafting and the
            // container screens leave it running: mobs move and hit, you fall and
            // burn, you just cannot steer (minecraft.wiki/w/Pause_menu). The
            // death screen does not pause either.
            if menu == MENU_CHEAT {
                menus::set_cheat_cursor(menu_sel);
            }
            psx_telemetry::receipts! {
                publish_settings(
                    match menu { 0 => 0, MENU_OPTIONS | MENU_CHEAT => 4, MENU_CONTROLS => 3, _ => 5 },
                    if menu == MENU_OPTIONS { menus::cursor() } else { menu_sel },
                    match menu { MENU_OPTIONS => menus::page_id(), MENU_CHEAT => menus::CHEATS_PAGE, _ => 0 },
                    if menu != 0 { Some((&player, day)) } else { None },
                );
            }
            let paused = menu == MENU_OPTIONS || menu == MENU_CHEAT || menu == MENU_CONTROLS;
            // Record only gameplay frames: pause pages stay out of the input
            // stream and freeze the frame clock (sim_n == 0).
            let record_this_frame = demo_run::recording() && !paused && sim_n > 0;
            // A recording frame that is not part of the take (pause pages, the
            // unrecorded frame that opens or closes one) must not advance any
            // simulation/streaming state either: playback skips those frames,
            // so running one here desyncs the take.
            let recording_frame = !demo_run::recording() || record_this_frame;
            if record_this_frame {
                let full = demo_run::input_near_full()
                    || match rec_state {
                        Some(st) => !demo_run::record_frame(st),
                        None => true,
                    };
                if full {
                    let _ = demo_run::stop_screen(true, &mut fb, &font);
                    previous = poll_pad().buttons;
                    real_prev = previous;
                    menu_held = menu_tree::latch_buttons(previous);
                    // Saving/discarding a full take blocks through the loading
                    // screen; don't catch up the elapsed save time afterwards.
                    prev_vbl = interrupts::vblank_count();
                    game_clock.realign(prev_vbl.wrapping_add(1));
                    game_clock.end_frame();
                    continue;
                }
            }
            if !render_only && !paused && menu != MENU_DEAD && recording_frame {
                // In a GUI the pad drives the GUI, not the player.
                let (spad, sprev, sl, sr) = if menu == 0 && !sleep::active() {
                    (world_pad, previous, lstick, rstick)
                } else {
                    (ButtonState::NONE, ButtonState::NONE, (0, 0), (0, 0))
                };
                // Fixed timestep: advance movement / physics / mobs / survival sim_n times
                // (== capped fps delta) so pace is fps-independent. Edge actions inside
                // update_player (jump, fly toggle) fire only on the first sub-tick (prev_i).
                telemetry::stage_begin(ST_SIM);
                #[cfg(not(target_arch = "mips"))]
                if menu == 0 && !sleep::active() {
                    apply_mouse_look(&mut player, mouse_look.0, mouse_look.1);
                }
                let mut st = 0;
                while st < sim_n {
                    let prev_i = if st == 0 { sprev } else { spad };
                    // Before update_player, so a fall's damage also plays the hurt sound.
                    let hp_before = player.health;
                    // SAFETY: nothing else is live in the scratchpad during the
                    // simulation step (see FullStack).
                    unsafe { FullStack::run(|| update_player(&mut player, spad, prev_i, sl, sr)) };
                    update_survival(&mut player);
                    mob::set_lure(player.selected); // animals follow their held food
                    mob::update(
                        player.x,
                        player.y,
                        player.z,
                        spawn_sky(day),
                        undead_burn_time(day),
                    );
                    let raw_hit =
                        mob::contact_damage(player.x, player.y, player.z) + mob::hazard_damage();
                    // Mob contact, arrows and sapper blasts, through Java's
                    // invulnerability rule (take_hit): a stronger hit inside the
                    // i-frames deals the difference instead of nothing.
                    if take_hit(&mut player, raw_hit, true) > 0 {
                        player.hurt_tilt = HURT_TILT_FRAMES;
                    }
                    if cheat::god() {
                        cheat::hold_god(&mut player);
                    }
                    if player.health < hp_before {
                        sfx::hurt();
                        sleep::cancel();
                    }
                    if player.health <= 0 {
                        // Death: hold on the YOU DIED screen; CROSS respawns.
                        // Inventory and hotbar are statics, so they persist.
                        note_death(
                            world_to_block_x(player.x),
                            world_to_block_y(player.y),
                            world_to_block_z(player.z),
                            world::dimension(),
                        );
                        vehicle::leave();
                        menu = MENU_DEAD;
                        menu_sel = 0;
                        break;
                    }
                    // Keep the chunk grid centred on the player (cheap unless a boundary
                    // was crossed).
                    world::recenter(world_to_block_x(player.x), world_to_block_z(player.z));
                    st += 1;
                }
                telemetry::stage_end(ST_SIM);
            } else if menu == MENU_DEAD {
                // Java's death screen leaves the world running: mobs keep moving
                // (and arrows flying) around where you fell; nothing can hurt you
                // until you respawn.
                let mut st = 0;
                while st < sim_n {
                    mob::update(
                        player.x,
                        player.y,
                        player.z,
                        spawn_sky(day),
                        undead_burn_time(day),
                    );
                    let _ =
                        mob::contact_damage(player.x, player.y, player.z) + mob::hazard_damage();
                    st += 1;
                }
            }
            // The world's own timers run on the same sim ticks, in any menu but
            // the pause menu (furnaces smelt while you browse); mining, fishing
            // and the day below take sim_n as well.
            if !render_only && recording_frame {
                if world_tick(
                    &mut player,
                    &mut portal_dwell,
                    if paused { 0 } else { sim_n },
                ) {
                    portal_travel(&mut player, day, &mut fb, &font);
                }
                sleep::tick(sim_n);
                if sleep::take_skip() {
                    // In the dark, the night is over: Java resets the weather cycle
                    // when a night is slept through in rain (ServerLevel.resetWeatherCycle),
                    // and only the world clock skips (`frame` keeps counting the
                    // frames that actually happened).
                    if weather::raining() {
                        weather::sleep_clear();
                    }
                    if !mode::time_locked() {
                        day += DAY_LEN - day % DAY_LEN;
                    }
                }
            }
            if record_this_frame && demo_run::recording() {
                demo_run::note_position(player.x, player.z, world::dimension());
            }

            if VISTA_VIEW {
                player.yaw = VISTA_YAW; // FIXED yaw: A/B captures must not drift with fps
                player.pitch = (-140i32 & 0x0FFF) as i16; // eye-level, slight down: the real gameplay view
            }
            #[cfg(not(target_arch = "mips"))]
            let cam = if frame_unlocked {
                let live = snap_camera(&camera_from_player(player));
                if sim_n > 0 || cam_cur.is_none() {
                    cam_prev = cam_cur;
                    cam_cur = Some(live);
                }
                let a = cam_prev.unwrap_or(live);
                let b = cam_cur.unwrap_or(live);
                interp_camera(&a, &b, psx_io::ui::frame_alpha())
            } else {
                camera_from_player(player)
            };
            #[cfg(target_arch = "mips")]
            let cam = camera_from_player(player);
            // Java's crosshair: the block ray out to 4.5 blocks, then any mob
            // whose box the ray enters first, out to the 3-block entity reach.
            // A targeted mob takes the crosshair from the block behind it: no
            // outline, no cracks, no mining or placing there.
            let (pick, target) = if menu != 0 {
                (NO_PICK, None)
            } else {
                // Java's crosshair ray passes through water and lava; only the
                // empty bucket (and here the rod's cast) aims at a fluid.
                let p = trace_pick(&cam, matches!(player.selected, BUCKET | FISHING_ROD | BOAT), false);
                let t = mob::ray_pick(
                    cam.x,
                    cam.y,
                    cam.z,
                    (cam.sy * cam.cp) >> 12,
                    cam.sp,
                    (cam.cy * cam.cp) >> 12,
                    p.dist.min(ENTITY_REACH),
                );
                (if t.is_some() { NO_PICK } else { p }, t)
            };
            // The block under the crosshair decides which tool the HUD and the hand
            // show, so the set reads as one tool that changes to suit the job.
            let aimed_block = if pick.hit {
                get_block_i32(pick.bx, pick.by, pick.bz)
            } else {
                AIR
            };
            psx_telemetry::receipts! {
                gate_probe(&pick);
                unsafe { VOXIDE_GATE_STATE[19] = day };
            }
            unsafe {
                // "Press L2 to sleep": aiming at a bed at (or near) nightfall --
                // the same window the bed interaction itself accepts.
                PROMPT_SLEEP = pick.hit
                    && bstate::is_bed(get_block_i32(pick.bx, pick.by, pick.bz))
                    && bed_time(day);
            }

            if menu != 0 && !paused {
                bow::reset();
            }
            if !render_only && menu == 0 && !sleep::active() && recording_frame {
                // "Use" is ONE button, L2, as on Bedrock: a mob in front takes it
                // first (bone tames a wolf, wheat trades with a villager), then the
                // block under the crosshair (chest, furnace, bed, enchant table,
                // door), then the held item's own action (place, bow, seeds...).
                // Sneak+L2 skips the block interaction and force-places against it,
                // the Java/Bedrock rule.
                #[cfg(feature = "ui-fixture")]
                if pad.pressed_since(previous, button::SELECT) {
                    // The fixture aims at portal sheet itself (stepping out of one,
                    // opening one underfoot), which the crosshair passes through.
                    let fixture_pick = if target.is_none() {
                        trace_pick(&cam, matches!(player.selected, BUCKET | FISHING_ROD | BOAT), true)
                    } else {
                        pick
                    };
                    fixture::select(&fixture_pick, &mut player);
                }
                #[cfg(feature = "block-lab")]
                if pad.pressed_since(previous, button::SELECT) {
                    blocklab::select(&mut player);
                }
                #[cfg(feature = "torch-lab")]
                if pad.pressed_since(previous, button::SELECT) {
                    torchlab::select(&mut player, &mut day);
                }
                #[cfg(not(any(
                    feature = "ui-fixture",
                    feature = "block-lab",
                    feature = "torch-lab"
                )))]
                unsafe {
                    if pad.pressed_since(previous, button::SELECT) {
                        SELECT_HOLD_T = 0;
                        SELECT_DROPPED = false;
                        drop_held(&mut player, frame);
                    } else if pad.is_held(button::SELECT) {
                        if !SELECT_DROPPED {
                            SELECT_HOLD_T = SELECT_HOLD_T.saturating_add(1);
                            if SELECT_HOLD_T >= 24 {
                                drop_held_stack(&mut player, frame);
                                SELECT_DROPPED = true;
                            }
                        }
                    } else {
                        SELECT_HOLD_T = 0;
                        SELECT_DROPPED = false;
                    }
                }
                // R3 picks the block under the crosshair onto the hotbar.
                if pad.pressed_since(previous, button::R3) && pick.hit {
                    pick_block_action(get_block_i32(pick.bx, pick.by, pick.bz), &mut player);
                }
                let use_pressed = pad.pressed_since(previous, button::L2);
                // Held L2 repeats a block placement every USE_REPEAT sim ticks.
                let use_repeat = unsafe {
                    if pad.is_held(button::L2) && !use_pressed {
                        USE_HELD_T += sim_n;
                        if USE_HELD_T >= USE_REPEAT {
                            USE_HELD_T = 0;
                            true
                        } else {
                            false
                        }
                    } else {
                        USE_HELD_T = 0;
                        false
                    }
                } && repeats_when_held(player.selected);
                let mut used = false;
                if use_pressed {
                    used = mob_interact(target, player.selected);
                }
                // Vehicles: use dismounts / boards; boat and minecart items
                // place a new one on water or on a rail.
                if !used && use_pressed && vehicle::riding() >= 0 {
                    vehicle::dismount(&mut player);
                    sfx::blip();
                    used = true;
                }
                if !used && use_pressed && vehicle::riding() < 0 {
                    let veh = vehicle::ray_pick(
                        cam.x,
                        cam.y,
                        cam.z,
                        (cam.sy * cam.cp) >> 12,
                        cam.sp,
                        (cam.cy * cam.cp) >> 12,
                        PICK_RANGE,
                    )
                    .or_else(|| {
                        if pick.hit {
                            vehicle::near_pick(&pick, world::dimension())
                        } else {
                            None
                        }
                    });
                    if let Some(vi) = veh {
                        vehicle::mount(vi, &mut player);
                        sfx::blip();
                        used = true;
                    }
                }
                if !used && use_pressed && vehicle::riding() < 0 && pick.hit {
                    if player.selected == BOAT {
                        let mut at = None;
                        if is_water(get_block_i32(pick.bx, pick.by, pick.bz)) {
                            at = Some((pick.bx, pick.by, pick.bz));
                        } else if is_water(get_block_i32(pick.px, pick.py, pick.pz)) {
                            at = Some((pick.px, pick.py, pick.pz));
                        }
                        if let Some((bx, by, bz)) = at {
                            if let Some(vi) = vehicle::spawn_boat_at(bx, by, bz, player.yaw) {
                                if inv_take(BOAT) {
                                    sfx::splash();
                                    used = true;
                                } else {
                                    let _ = vehicle::break_vehicle(vi);
                                }
                            }
                        }
                    } else if player.selected == MINECART
                        && bstate::is_rail(get_block_i32(pick.bx, pick.by, pick.bz))
                    {
                        if let Some(vi) = vehicle::spawn_cart_at(pick.bx, pick.by, pick.bz, player.yaw)
                        {
                            if inv_take(MINECART) {
                                sfx::place();
                                used = true;
                            } else {
                                let _ = vehicle::break_vehicle(vi);
                            }
                        }
                    }
                }
                if !used && use_pressed && pick.hit && !player.sneaking {
                    let tb = get_block_i32(pick.bx, pick.by, pick.bz);
                    if tb == CRAFT_TABLE {
                        used = true;
                        menu = 1;
                        menu_sel = 0;
                        unsafe {
                            AT_BENCH = true;
                            TUT_BENCHED = true;
                        }
                        craft::craft_open(&player);
                        sfx::confirm();
                    } else if tb == CHEST {
                        used = true;
                        if let Some(ci) = chest_find(pick.bx, pick.by, pick.bz) {
                            menu = 2;
                            chest_idx = ci;
                            menu_sel = 0;
                            inv::container_open(ci);
                            sfx::chest_open();
                        }
                    } else if tb == FURNACE {
                        used = true;
                        if let Some(fi) = furn_find(pick.bx, pick.by, pick.bz) {
                            menu = 3;
                            chest_idx = fi;
                            menu_sel = 0;
                            inv::container_open(fi);
                            sfx::chest_open();
                        }
                    } else if tb == JUKEBOX {
                        used = true;
                        // Playback suppresses the modal picker; recorded
                        // jukebox commands were applied for this frame already.
                        if !demo_run::playing() {
                            jukebox::open(&font, &mut fb, frame);
                            if demo_run::recording() {
                                previous = demo_run::prev_buttons();
                            } else {
                                let now = poll_pad().buttons;
                                previous = now;
                                menu_held = menu_tree::latch_buttons(now);
                            }
                            if demo_run::recording() && !music::disc_is_game() {
                                menu = MENU_OPTIONS;
                                menu_sel = 0;
                                menus::open_pause();
                                unsafe { OPT_MSG = "GAME DISC REMOVED" };
                            }
                        }
                    } else if bstate::is_sign(tb) {
                        used = true;
                        // Sign UI is part of the recorded modal input stream;
                        // it edits RAM only and never writes the memory card.
                        // A real pad press during playback exits the demo.
                        if !sign::read(&font, &mut fb, bstate::sign_slot(tb), pad) {
                            break;
                        }
                        let now = poll_pad().buttons;
                        if demo_run::playing() {
                            let last = demo_run::prev_buttons();
                            previous = last;
                            menu_held = menu_tree::latch_buttons(last);
                            real_prev = now;
                        } else if demo_run::recording() {
                            let last = demo_run::prev_buttons();
                            previous = last;
                            menu_held = menu_tree::latch_buttons(last);
                        } else {
                            previous = now;
                            menu_held = menu_tree::latch_buttons(now);
                        }
                        // Modal time must not become a catch-up burst in the
                        // recorded/world clock.
                        prev_vbl = interrupts::vblank_count();
                        game_clock.realign(prev_vbl.wrapping_add(1));
                        game_clock.end_frame();
                    } else if bstate::is_bed(tb) {
                        used = true;
                        use_bed(pick.bx, pick.by, pick.bz, day);
                    } else if tb == ENCHANT {
                        used = true;
                        // Spend XP levels at the table. Java rolls a random
                        // enchantment from the ones the item can take; here the
                        // table cycles efficiency -> sharpness -> protection, so
                        // three visits gets you one of each rather than a lottery.
                        let lvl = xp_level(player.xp);
                        if lvl >= ENCHANT_LEVELS && enchant_next(&player) != 0 {
                            player.xp -= xp_total(lvl) - xp_total(lvl - ENCHANT_LEVELS);
                            match enchant_next(&player) {
                                1 => player.efficiency += 1,
                                2 => player.sharpness += 1,
                                _ => player.protection += 1,
                            }
                            sfx::confirm();
                            spawn_particles(
                                block_to_world_x(pick.bx) + BLOCK / 2,
                                pick.by * BLOCK + BLOCK,
                                block_to_world_z(pick.bz) + BLOCK / 2,
                                (150, 110, 230),
                                12,
                                frame,
                                18,
                            );
                        } else {
                            sfx::blip();
                        }
                    } else if bstate::is_door(tb) {
                        used = true;
                        blocks::use_door(pick.bx, pick.by, pick.bz);
                    } else if kind_of(tb) == LEVER {
                        used = true;
                        blocks::use_lever(pick.bx, pick.by, pick.bz);
                    }
                }

                // Any R2/L2 action swings the arm.
                if pad.pressed_since(previous, button::R2) || use_pressed {
                    swing = SWING_TICKS;
                }

                // Melee: tap R2 to strike the mob under the crosshair (one hit a
                // press, as Java's attack key: holding it only mines). Every
                // swing restarts Java's attack cooldown, which scales the damage
                // (melee_damage).
                let swung = pad.pressed_since(previous, button::R2);
                let mut vehicle_hit = false;
                if swung && vehicle::riding() < 0 {
                    let veh = vehicle::ray_pick(
                        cam.x,
                        cam.y,
                        cam.z,
                        (cam.sy * cam.cp) >> 12,
                        cam.sp,
                        (cam.cy * cam.cp) >> 12,
                        PICK_RANGE,
                    )
                    .or_else(|| {
                        if pick.hit {
                            vehicle::near_pick(&pick, world::dimension())
                        } else {
                            None
                        }
                    });
                    if let Some(vi) = veh {
                        if let Some((item, vx, vy, vz)) = vehicle::break_vehicle(vi) {
                            give_drop(vx, vy, vz, item, frame);
                            sfx::break_block();
                            vehicle_hit = true;
                        }
                    }
                }
                let dmg = melee_damage(&player); // on the charge before this swing
                                                 // Only a swing at a mob restarts the cooldown. Java also restarts
                                                 // it on a swing that finds nothing, but a press on a block beyond
                                                 // the 4.5-block reach finds nothing, and the bar flashing under
                                                 // the crosshair for every try at a distant block read as a
                                                 // loading bar. Starting to break a block never restarted it.
                if swung && target.is_some() {
                    player.attack_t = 0;
                }
                if let (true, Some(t)) = (swung, target) {
                    if dmg > 0 && mob::strike(t, cam.x, cam.z, dmg) {
                        player.sprint_latch = false; // a hit ends a sprint (Sprinting)
                        sfx::hit_mob();
                        player.exhaustion += EXH_ATTACK;
                        let (wc, _) = equip::weapon_of(&player);
                        wear_tool(&mut player, wc, equip::wear_per_hit(wc));
                    }
                }

                // Mine: hold R2 to break the targeted block over time (by hardness).
                if pick.hit && pad.is_held(button::R2) && !vehicle_hit {
                    let tb = get_block_i32(pick.bx, pick.by, pick.bz);
                    let hard = block_hardness100(tb);
                    if hard >= 0 && pick.by != 0 && edit_blocked(pick.bx, pick.by, pick.bz) {
                        // The store is full: nothing may be broken that it cannot
                        // remember. Said once per press, not every frame.
                        if pad.pressed_since(previous, button::R2) {
                            edit_full_toast();
                        }
                    } else if hard >= 0 && pick.by != 0 {
                        let head = get_block_i32(
                            world_to_block_x(player.x),
                            world_to_block_y(player.y + EYE_HEIGHT),
                            world_to_block_z(player.z),
                        );
                        let creative = crate::mode::creative();
                        let ticks = if creative {
                            0
                        } else {
                            break_ticks(&player, tb, hard, is_water(head), player.on_ground)
                        };
                        let step = if mine_cool > 0 {
                            // Java's 6 game ticks between one block and the next.
                            let used = mine_cool.min(sim_n);
                            mine_cool -= used;
                            sim_n - used
                        } else {
                            sim_n
                        };
                        if mine_active
                            && mine_x == pick.bx
                            && mine_y == pick.by
                            && mine_z == pick.bz
                        {
                            mine_progress += step;
                        } else {
                            mine_active = true;
                            mine_x = pick.bx;
                            mine_y = pick.by;
                            mine_z = pick.bz;
                            mine_progress = step;
                        }
                        mine_den = ticks;
                        dig_t += sim_n;
                        if dig_t >= DIG_PERIOD {
                            dig_t = 0;
                            sfx::dig(step_mat(tb), frame); // hit voiced by the block
                            swing = SWING_TICKS; // arm-swing each hit
                        }
                        if mine_progress >= mine_den && step > 0 {
                            sfx::break_block();
                            if !creative {
                                player.exhaustion += EXH_BREAK;
                                if hard > 0 {
                                    wear_tool(&mut player, tool_for(tb), 1);
                                }
                            }
                            if mine_den > 0 || creative {
                                mine_cool = units::java_ticks(6) as u32;
                            }
                            let harvest = can_harvest(&player, tb);
                            // Ore XP, Java's ranges (minecraft.wiki/w/Experience):
                            // coal 0 to 2, diamond 3 to 7, and none for iron and
                            // gold ore, which pay on smelting instead.
                            let roll = frame.wrapping_mul(2_654_435_761) >> 16;
                            if harvest && !creative {
                                player.xp += match tb {
                                    COAL_ORE => (roll % 3) as i32,
                                    DIAMOND_ORE => 3 + (roll % 5) as i32,
                                    _ => 0,
                                };
                            }
                            spawn_particles(
                                block_to_world_x(pick.bx) + BLOCK / 2,
                                pick.by * BLOCK + BLOCK / 2,
                                block_to_world_z(pick.bz) + BLOCK / 2,
                                block_particle_color(tb),
                                10,
                                frame,
                                18,
                            );
                            // Everything a broken block yields now falls as an item
                            // entity from the centre of the block, instead of
                            // teleporting into the inventory.
                            let (dx, dy, dz) = (
                                block_to_world_x(pick.bx) + BLOCK / 2,
                                pick.by * BLOCK + BLOCK / 4,
                                block_to_world_z(pick.bz) + BLOCK / 2,
                            );
                            if !creative {
                                if tb == WHEAT_RIPE {
                                    give_drop(dx, dy, dz, WHEAT_ITEM, frame); // mature: wheat + a seed back
                                    give_drop(dx, dy, dz, SEEDS, frame ^ 0x9E37);
                                } else if tb == WHEAT {
                                    give_drop(dx, dy, dz, SEEDS, frame); // immature: just the seed
                                } else if tb == LEAVES {
                                    // A sapling 1 time in 20 (minecraft.wiki/w/Leaves).
                                    if roll % 20 == 0 {
                                        give_drop(dx, dy, dz, SAPLING, frame);
                                    }
                                } else if tb == TALL_GRASS {
                                    // Wheat seeds 12.5% of the time (minecraft.wiki/w/Short_Grass).
                                    if roll % 8 == 0 {
                                        give_drop(dx, dy, dz, SEEDS, frame);
                                    }
                                } else if tb == GLASS {
                                    // Glass drops nothing without Silk Touch
                                    // (minecraft.wiki/w/Glass).
                                } else if harvest {
                                    spawn_drop(dx, dy, dz, tb, frame); // wrong tool: breaks, drops nothing
                                }
                            }
                            if tb == CHEST {
                                chest_remove(pick.bx, pick.by, pick.bz);
                            } else if tb == FURNACE {
                                furn_remove(pick.bx, pick.by, pick.bz);
                            } else if tb == JUKEBOX {
                                music::jukebox_stop();
                            }
                            set_block_i32(pick.bx, pick.by, pick.bz, AIR);
                            record_edit(pick.bx, pick.by, pick.bz, AIR);
                            world::wake_fluid(pick.bx, pick.by, pick.bz);
                            blocks::after_break(pick.bx, pick.by, pick.bz, tb);
                            mine_active = false;
                            mine_progress = 0;
                            mine_den = 0;
                        }
                    }
                } else {
                    mine_active = false;
                    mine_progress = 0;
                }

                // Bow: hold L2 to draw, let go to loose the arrow along the look
                // direction (needs no block target; bow.rs has Java's rules).
                // Player arrows damage mobs, not the player.
                bow_use(
                    &mut player,
                    &cam,
                    used,
                    use_pressed,
                    pad.is_held(button::L2),
                    sim_n,
                );

                // Feed: L2 on the animal under the crosshair with its food puts it
                // in love mode (two fed animals breed); meat heals a tamed wolf.
                if let (false, true, Some(t)) = (used, use_pressed, target) {
                    let item = player.selected;
                    if inv_count(item) > 0 && mob::feed(t, item) {
                        inv_take(item);
                        sfx::eat();
                        used = true;
                    }
                }

                // Eat: hold L2 while holding food (repeats while held). No
                // automatic eating when hungry.
                if !used && (use_pressed || use_repeat) {
                    if let Some((food, sat)) = food_values(player.selected) {
                        if player.food < MAX_FOOD && inv_take(player.selected) {
                            eat(&mut player, food, sat);
                            used = true;
                        }
                    }
                }

                // Place: tap L2. Seeds plant a crop on soil; everything else places
                // the selected block, consuming one from the inventory.
                let mut offhand_used = false;
                {
                    let off = unsafe { STOCK.offhand };
                    let main = player.selected;
                    let can_offhand = !off.is_empty()
                        && in_placeable(off.item)
                        && (main == AIR || inventory::is_tool_item(main));
                    if !used
                        && can_offhand
                        && pick.hit
                        && (use_pressed || use_repeat)
                    {
                        let sel = unsafe { STOCK.selected } as usize;
                        let held = unsafe { STOCK.slots[sel] };
                        unsafe {
                            STOCK.slots[sel] = off;
                            STOCK.offhand = held;
                            player.selected = held_item();
                        }
                        offhand_used = true;
                    }
                }
                if !used
                    && player.selected != BOW
                    && player.selected != WHEAT_ITEM
                    && pick.hit
                    && (use_pressed || use_repeat)
                {
                    if player.selected == SEEDS {
                        let below = get_block_i32(pick.px, pick.py - 1, pick.pz);
                        if (below == GRASS || below == DIRT)
                            && get_block_i32(pick.px, pick.py, pick.pz) == AIR
                            && edit_ok(pick.px, pick.py, pick.pz)
                            && inv_take(SEEDS)
                        {
                            set_block_i32(pick.px, pick.py, pick.pz, WHEAT);
                            record_edit(pick.px, pick.py, pick.pz, WHEAT);
                            plant_crop(pick.px, pick.py, pick.pz);
                            sfx::place();
                        }
                    } else if player.selected == SAPLING {
                        // Plant on soil like seeds; grows into a tree (see sap_tick).
                        let below = get_block_i32(pick.px, pick.py - 1, pick.pz);
                        if (below == GRASS || below == DIRT)
                            && get_block_i32(pick.px, pick.py, pick.pz) == AIR
                            && edit_ok(pick.px, pick.py, pick.pz)
                            && inv_take(SAPLING)
                        {
                            set_block_i32(pick.px, pick.py, pick.pz, SAPLING);
                            record_edit(pick.px, pick.py, pick.pz, SAPLING);
                            plant_sapling(pick.px, pick.py, pick.pz);
                            sfx::place();
                        }
                    } else if player.selected == FISHING_ROD {
                        // Cast onto water; a bite arrives after cast_t frames (below).
                        if cast_t == 0 && is_water(get_block_i32(pick.bx, pick.by, pick.bz)) {
                            // A bite in 5 to 30 s, Java's 100 to 600 game ticks
                            // (minecraft.wiki/w/Fishing).
                            let r = (frame.wrapping_mul(2_654_435_761) >> 16) % 501;
                            cast_t = units::java_ticks(100 + r as i32) as u16;
                            sfx::splash();
                        }
                    } else if is_potion(player.selected) {
                        let kind = player.selected;
                        if inv_take(kind) {
                            drink_potion(&mut player, kind);
                            sfx::eat();
                        }
                    } else if player.selected == VOID_EYE {
                        if light_frame(pick.px, pick.py, pick.pz, VOID_PORTAL) && inv_take(VOID_EYE)
                        {
                            sfx::place();
                        }
                    } else if player.selected == FLINT_STEEL {
                        // Light a portal frame if we struck one, otherwise start a
                        // fire on top of whatever we hit, as in Java.
                        // Flint and steel is use_flint's: TNT first, then a portal
                        // frame, then a fire where one can stand. This branch keeps
                        // the nine lines it had before so the line offsets inside
                        // main() that the PGO profile is keyed on do not move.
                        use_flint(&mut player, &pick);
                        //
                        //
                    } else if player.selected == BONEMEAL {
                        // Bone meal grows a crop 2 to 5 stages (minecraft.wiki/w/Bone_Meal).
                        if get_block_i32(pick.bx, pick.by, pick.bz) == WHEAT && inv_take(BONEMEAL) {
                            crop_grow(pick.bx, pick.by, pick.bz, 2 + (world_rand() % 4) as u16);
                            spawn_particles(
                                block_to_world_x(pick.bx) + BLOCK / 2,
                                pick.by * BLOCK + BLOCK,
                                block_to_world_z(pick.bz) + BLOCK / 2,
                                (220, 230, 180),
                                8,
                                frame,
                                16,
                            );
                            sfx::place();
                        }
                    } else if player.selected == BUCKET {
                        // Scoop the looked-at fluid into a filled bucket.
                        let tb = get_block_i32(pick.bx, pick.by, pick.bz);
                        let filled = if tb == WATER {
                            WATER_BUCKET
                        } else if tb == LAVA {
                            LAVA_BUCKET
                        } else {
                            AIR
                        };
                        if filled != AIR && edit_ok(pick.bx, pick.by, pick.bz) && inv_take(BUCKET) {
                            set_block_i32(pick.bx, pick.by, pick.bz, AIR);
                            record_edit(pick.bx, pick.by, pick.bz, AIR);
                            world::wake_fluid(pick.bx, pick.by, pick.bz);
                            inv_add(filled);
                            sfx::splash();
                        }
                    } else if player.selected == WATER_BUCKET || player.selected == LAVA_BUCKET {
                        // Empty the bucket into the adjacent cell.
                        let fluid = if player.selected == WATER_BUCKET {
                            WATER
                        } else {
                            LAVA
                        };
                        if get_block_i32(pick.px, pick.py, pick.pz) == AIR
                            && edit_ok(pick.px, pick.py, pick.pz)
                            && inv_take(player.selected)
                        {
                            set_block_i32(pick.px, pick.py, pick.pz, fluid);
                            record_edit(pick.px, pick.py, pick.pz, fluid);
                            world::wake_fluid(pick.px, pick.py, pick.pz);
                            inv_add(BUCKET);
                            sfx::splash();
                        }
                    } else if in_placeable(player.selected) {
                        if let Some((px, py, pz)) = blocks::place_item(&player, &pick) {
                            sfx::place();
                            if player.selected == CHEST {
                                chest_register(px, py, pz);
                            } else if player.selected == FURNACE {
                                furn_register(px, py, pz);
                            } else if player.selected == CRAFT_TABLE {
                                unsafe { TUT_TABLE_PLACED = true };
                            } else if player.selected == SIGN {
                                // Editor frames are recorded/replayed like the
                                // read popup; the in-RAM sign only, no card write.
                                let b = get_block_i32(px, py, pz);
                                if !sign::edit(&font, &mut fb, bstate::sign_slot(b), pad) {
                                    break;
                                }
                                let now = poll_pad().buttons;
                                if demo_run::playing() {
                                    let last = demo_run::prev_buttons();
                                    previous = last;
                                    menu_held = menu_tree::latch_buttons(last);
                                    real_prev = now;
                                } else if demo_run::recording() {
                                    let last = demo_run::prev_buttons();
                                    previous = last;
                                    menu_held = menu_tree::latch_buttons(last);
                                } else {
                                    previous = now;
                                    menu_held = menu_tree::latch_buttons(now);
                                }
                                prev_vbl = interrupts::vblank_count();
                                game_clock.realign(prev_vbl.wrapping_add(1));
                                game_clock.end_frame();
                            }
                        } else {
                            sfx::blip(); // nothing placed (empty stack or blocked cell)
                        }
                    } else {
                        sfx::blip(); // nothing placed (empty stack or blocked cell)
                    }
                }

                if offhand_used {
                    let sel = unsafe { STOCK.selected } as usize;
                    unsafe {
                        let placed = STOCK.slots[sel];
                        let main_hand = STOCK.offhand;
                        STOCK.slots[sel] = main_hand;
                        STOCK.offhand = placed;
                    }
                    player.selected = held_item();
                }

                // Fishing: a cast line counts down to a bite, then lands a fish.
                // Switching off the rod reels in (cancels the cast).
                if player.selected == FISHING_ROD {
                    if cast_t > 0 {
                        cast_t = cast_t.saturating_sub(sim_n as u16);
                        if cast_t == 0 {
                            inv_give(RAW_FISH, 1);
                            wear_item(&mut player, FISHING_ROD);
                            sfx::splash();
                        }
                    }
                } else {
                    cast_t = 0;
                }

                // Loot from mobs killed this frame, dropped where they died rather
                // than teleported into the pack. Passives yield RAW MEAT (cookable
                // in a furnace); fishing gives a RAW FISH item.
                let deaths = mob::death_count();
                let mut d = 0usize;
                while d < deaths {
                    let (mx, my, mz, kind) = mob::death_at(d);
                    let seed = frame.wrapping_add(d as u32 * 977);
                    // Meat per kind (minecraft.wiki/w/Pig, /w/Cow, /w/Sheep,
                    // /w/Chicken): pig and cow 1-3, sheep 1-2, chicken 1, all as
                    // the one raw meat here. Wolves and villagers drop nothing.
                    let meat = match kind {
                        mob::PIG | mob::COW => 1 + seed % 3,
                        mob::SHEEP => 1 + seed % 2,
                        mob::CHICKEN => 1,
                        _ => 0,
                    };
                    let mut k = 0;
                    while k < meat {
                        give_drop(mx, my + BLOCK / 2, mz, RAW_MEAT, seed ^ (k * 0x51ED));
                        k += 1;
                    }
                    let extra = match kind {
                        mob::SHEEP => WOOL,
                        mob::SKELETON => BONE,
                        mob::SAPPER => GUNPOWDER, // slain (not exploded) sappers
                        mob::SPIDER => STRING,    // the bow's cord, as in Java
                        mob::WRAITH => VOID_PEARL,
                        mob::EMBER => EMBER_ROD,
                        mob::WAILER => WAILER_TEAR,
                        mob::CHARRED_SK => BONE,
                        _ => AIR,
                    };
                    if extra != AIR {
                        give_drop(mx, my + BLOCK / 2, mz, extra, seed ^ 0x2C1B);
                    }
                    d += 1;
                }
                mob::clear_deaths();
                player.xp += mob::take_xp() as i32;
                unsafe {
                    player.xp += XP_PENDING;
                    XP_PENDING = 0;
                }
            }

            // Weather: rain in one of every three ~40s windows. Phase 2, not 0, so a
            // fresh world always opens dry -- `% 3 == 0` meant frame 0 was rain and
            // every session started in a downpour.
            let (tod, rain, light, sky) = world_lighting(day);
            let raining = rain > 0;
            // Underground the horizon colour is nonsense: fade it (and, in
            // refresh_mat_ccmd, the far-band haze it meets) to cave black by how
            // deep the camera has gone.
            let cave = cave_amount(
                player.y,
                world_to_block_x(player.x),
                world_to_block_z(player.z),
            );
            let sky = (
                lerp_u8(sky.0 as i32, CAVE_FOG.0 as i32, cave as i32, 255),
                lerp_u8(sky.1 as i32, CAVE_FOG.1 as i32, cave as i32, 255),
                lerp_u8(sky.2 as i32, CAVE_FOG.2 as i32, cave as i32, 255),
            );
            unsafe {
                LIGHT = light;
                FOG_RGB = sky;
                CAVE = cave;
            }
            if music::pick_due() {
                music::start(false);
            }
            refresh_mat_ccmd(); // tint words follow LIGHT and the horizon colour
            if MOB_LINEUP {
                mob::debug_lineup(player.x, player.y, player.z);
                player.yaw = 0x800; // face -Z so the lineup's +Z faces point at us
                player.pitch = -180; // slight down at the row
            }
            if CRAFT_TEST.0 && frame == 20 {
                // Enough for some recipes on each tab, not all: the capture should
                // show bright, greyed, and (with the filter) hidden rows at once.
                inv_give(PLANK, 6);
                inv_give(STICK, 2);
                unsafe {
                    CRAFT_TAB = CRAFT_TEST.1;
                    CRAFT_HIDE = CRAFT_TEST.2;
                }
                menu = 1;
                menu_sel = 0;
            }
            #[cfg(feature = "edit-lab")]
            edit_lab::tick(&mut player, frame);
            if PLACE_TEST && frame == 5 {
                // A row of the once-corrupted placeables 5 blocks ahead (+Z).
                let bx = world_to_block_x(player.x);
                let bz = world_to_block_z(player.z) + 5;
                let row = [SAPLING, DOOR_C, CACTUS, CLAY, BRICK, TNT];
                let mut i = 0;
                while i < row.len() {
                    let x = bx - 2 + i as i32;
                    let y = world::surface_y(x, bz);
                    world::set(x, y, bz, row[i]);
                    i += 1;
                }
            }
            if PLANT_TEST {
                // Plant a small field of crops + flowers + tall grass just ahead and
                // aim at it, to verify the cross-sprite billboards.
                let bx = world_to_block_x(player.x);
                let bz0 = world_to_block_z(player.z) + 2;
                let mut dz = 0;
                while dz < 3 {
                    let mut i = 0;
                    while i < 5 {
                        let x = bx - 2 + i;
                        let z = bz0 + dz;
                        let y = world::surface_y(x, z) + 1;
                        let b = [WHEAT_RIPE, FLOWER_R, TALL_GRASS, FLOWER_Y, SAPLING][i as usize];
                        world::set(x, y, z, b);
                        i += 1;
                    }
                    dz += 1;
                }
                player.yaw = 0; // face +Z toward the field
                player.pitch = -240; // slight look-down: see the sprites standing up
            }
            if play_skip_render {
                // This recorded frame is behind the playback clock: advance its
                // deterministic streaming budget and state, then run the next
                // recorded frame without spending a present/render on it.
                world::set_view(cam.x, cam.z, cam.sy, cam.cy);
                advance_streaming(!demo_run::input_semantic());
                telemetry::stage_end(50);
                previous = pad;
                frame = frame.wrapping_add(1);
                if !mode::time_locked()
                    && !(menu == MENU_OPTIONS || menu == MENU_CHEAT || menu == MENU_CONTROLS)
                {
                    day = day.wrapping_add(sim_n);
                }
                continue;
            }
            // No fb.clear: draw_sky's two gouraud triangles cover every pixel of
            // the frame, so the clear was 76.8K pixels of pure GPU overdraw --
            // roughly 0.15 vblank of fill, the difference between 30 and 60fps at
            // short draw distances.
            telemetry::stage_begin(ST_R_SKY);
            // Build only: the GPU is still rasterising the previous arena. Even GPU
            // register state such as dithering belongs in this frame's list.
            slack::idle_begin(); // the wait for the frame two back is spare time
            psx_rt::present::wait_arena_free();
            slack::idle_mark();
            ui_frame_begin();
            // SAFETY: slot 0 is empty right after the clear; the chain ends on the draw-done
            // node the presenter needs (it shows the frame once its GP0(1Fh) has run).
            unsafe { OT[RENDER_ARENA].end_with_draw_done() };
            queue_dither();
            // SAFETY: nothing else is live in the scratchpad between phases, and
            // the SDK's stack-guard proves each tree fits (see FullStack).
            unsafe { FullStack::run(|| draw_frame_sky(&cam, day, tod, light, sky, rain > 128)) };
            ui_finish_sky(false);
            telemetry::stage_end(ST_R_SKY);
            telemetry::stage_begin(ST_RENDER);
            gte_load_camera(&cam);
            telemetry::stage_begin(ST_R_WORLD);
            let held_torch = player.selected == TORCH
                || unsafe { STOCK.offhand.item == TORCH && !STOCK.offhand.is_empty() };
            let (_world_quads, _face_work) = render_world(&cam, held_torch);
            // Cross-sprite plants, depth-sorted into the same OT; on a scratchpad
            // stack for the same reason as the face pass (see world::FaceStack).
            unsafe { FullStack::run(|| render_plants(&cam, SIM_TICK)) };
            draw_sign_text(&cam, &font);
            if !render_only {
                plant_adaptive_update(unsafe { PLANT_CROSS_N });
            }
            telemetry::stage_end(ST_R_WORLD);
            telemetry::stage_begin(ST_R_MOBS);
            unsafe { FullStack::run(|| render_mobs(&cam)) };
            telemetry::stage_end(ST_R_MOBS);
            // Spend streaming work only from the headroom left by the current world
            // pass. Heavy terrain gets no extra work this frame; moderate terrain
            // gets one slice; cheap views get two. This breaks the old feedback loop
            // where a slow frame performed more streaming and became slower still.
            telemetry::stage_begin(ST_MESH);
            world::set_view(cam.x, cam.z, cam.sy, cam.cy);
            // Demo recording and playback use a deterministic streaming budget
            // (and recording-pause frames do not stream at all), so chunk
            // residency advances identically on both passes regardless of frame
            // pacing. Live gameplay keeps the clock-aware throttling.
            if !render_only && recording_frame {
                advance_streaming(!demo_run::input_semantic());
            }
            telemetry::stage_end(ST_MESH);
            telemetry::stage_end(ST_RENDER);
            telemetry::stage_begin(ST_R_TAIL);
            unsafe { FullStack::run(|| render_particles(&cam)) };
            #[cfg(feature = "look-lab")]
            picklab::look(&player);
            #[cfg(feature = "pick-lab")]
            picklab::record(frame, &pick, target.map_or(-1, |t| t as i32), mine_progress);
            // A boat or cart in the way is what the buttons would act on.
            if vehicle::near_pick(&pick, world::dimension()).is_none() {
                draw_pick_outline(&cam, pick);
            }
            // Minecraft puts the destroy stage ON the block you are hitting. Ours
            // only had an 18px bar under the crosshair, which is nearly subliminal at
            // 320x240 and keeps your eye off the block.
            unsafe { FullStack::run(|| draw_break_overlay(&cam, pick, mine_progress, mine_den)) };
            swing = swing.saturating_sub(sim_n);
            if menu == 0 && !cheat::hud_hidden() {
                draw_held_item(
                    player.selected,
                    hud_tool(&player, aimed_block),
                    unsafe { SIM_TICK },
                    (swing * 8 / SWING_TICKS) as i32,
                );
            }
            if raining && under_open_sky(&player) {
                // Over the world, UNDER the HUD (it used to fall in front of the
                // hotbar, hearts and every open menu), and only where sky reaches.
                draw_rain(unsafe { SIM_TICK }, &cam, rain);
            }
            // Full-screen tints. The GPU is measured at 17% busy with ZERO fill
            // cost, so a 320x240 blend is about 77K GPU cycles against ~940K of
            // headroom -- the one place left to buy feel without spending CPU.
            screen_tint(&player);
            if !render_only && recording_frame {
                tut_tick(&player);
            }
            let hud_tool_now = hud_tool(&player, aimed_block);
            unsafe { FullStack::run(|| draw_all_hud(&font, player, menu, hud_tool_now)) };
            if SHOW_FPS && !cheat::hud_hidden() {
                let mut digits = [0u8; 3];
                let fps = u32_dec_padded(&mut digits, u32::from((fps as u16).min(999)), 3);
                ui_text(&font, 276, 6, fps, (0xE0, 0xE0, 0x60));
            }
            if cheat::hud() && menu == 0 && !cheat::hud_hidden() {
                cheat::draw_hud(&font, &player, fps);
            }
            draw_menu(&font, menu, menu_sel, chest_idx, player);
            demo_run::draw_overlay(&font);
            ui_brightness();
            // Particles, the pick outline, the held item, rain, tints, the HUD and
            // any open menu all live in OT slot 0 -- the slot the DMA walker
            // reaches last, so they paint over the world.
            ui_submit_tail();
            telemetry::stage_end(ST_R_TAIL);
            #[cfg(not(target_arch = "mips"))]
            if !render_only {
                agent_publish_frame(&player, frame, day, menu, menu_sel);
            }
            frame_present(&mut fb);
            if !render_only {
                previous = pad;
            }
            // Recording-pause frames neither advance the frame clock nor enter
            // the input stream; playback always advances one recorded frame.
            if !render_only && !(demo_run::recording() && !record_this_frame) {
                frame = frame.wrapping_add(1);
            } else if demo_run::recording() && menu == 0 {
                previous = demo_run::prev_buttons();
            }
            if !mode::time_locked()
                && !(menu == MENU_OPTIONS || menu == MENU_CHEAT || menu == MENU_CONTROLS)
            {
                day = day.wrapping_add(sim_n); // the pause menu stops the clock too
            }
        }
        // SAVE AND QUIT TO TITLE: let the frame the GPU is still drawing finish,
        // then back to a fresh title screen and the next pass. Continuous
        // attract mode resets the session and skips the title for its next demo.
        screen::Screen::resume();
        if chain_next {
            reset_session();
            skip_title = true;
        } else {
            quit_to_title(&mut fb, &font, frame);
        }
    }
}

/// Leave a world for the title screen. The title shows a freshly seeded
/// vista; PLAY GAME opens the world list to load or create one.
#[inline(never)]
#[optimize(size)] // a menu transition: its bytes are worth more than its cycles
fn quit_to_title(fb: &mut screen::Screen, font: &FontAtlas, entropy: u32) {
    if world::dimension() != world::DIM_OVERWORLD {
        mob::leave_dimension();
        enter_dimension(world::DIM_OVERWORLD, 0, 0, fb, font);
    }
    reset_session();
    world::prepare_new_world(entropy as i32 | 1);
    let (bx, bz) = if SPAWN_GREEN {
        world::pick_spawn(SPAWN_BX, SPAWN_BZ)
    } else {
        (SPAWN_BX, SPAWN_BZ)
    };
    unsafe {
        WORLD_BX = bx;
        WORLD_BZ = bz;
        RESPAWN_BX = bx;
        RESPAWN_BZ = bz;
    }
}

/// Put everything a world and its player leave behind back to a cold boot's
/// values, so the title (and the world after it) cannot tell it from one.
/// What stays on purpose: the settings and the card state (a player's, not a
/// world's), the tutorial switch (a preference), and what boot builds once
/// (textures, tables, the sound bank, the music player and its loaded
/// pieces). Per-frame render state is rebuilt every frame. The world's chunks
/// are `world::prepare_new_world`'s. docs/QUIT-TO-TITLE.md lists every item.
#[inline(never)]
#[optimize(size)] // a menu transition: its bytes are worth more than its cycles
fn reset_session() {
    unsafe {
        LIVE_STICK_CENTER = [128; 4];
        LIVE_STICK_CENTER_VALID = false;
    }
    crate::vehicle::reset_session();
    demo_run::reset_session();
    save::set_world(newworld::DEFAULT_REGIONS);
    mode::reset();
    clear_world_entities(); // drops, blast kick, TNT, blast queue
    reset_game_state(); // inventory, hotbar, edits, chests, furnaces, crops, saplings, tutorial, weather, mobs, cheats
    mob::reset_session();
    tnt::reset_session();
    world::reset_session();
    equip::reset();
    grid::reset();
    menus::reset_session();
    unsafe { SAVING_SCREEN = false };
    // The screens re-initialise themselves when opened; run those so nothing
    // is carried over in them either (the carried stack, the crafting output).
    inv::inventory_open_grid();
    inv::inventory_open(AIR);
    inv::container_open(0);
    inv::reset();
    reset_runtime_state();
}

/// Simulation state that is not in the VOXS snapshot: entity pools, world and
/// weather RNG seeds, timers, tutorial progress and menu transients. Reset to
/// one cold value for a new world AND for every demo snapshot restore, so a
/// recording and its playback start from identical entity/world simulation
/// state and stay in lockstep without recording entity streams.
#[inline(never)]
#[optimize(size)]
pub(crate) fn reset_runtime_state() {
    plant_adaptive_reset();
    legacy::reset();
    unsafe {
        WORLD_RAND = 0x2545_F491;
        PART_LIFE = [0; MAX_PARTICLES];
        DROP_ITEM = [AIR; MAX_DROPS];
        DROP_FLY = [0; MAX_DROPS];
        DROP_AGE = [0; MAX_DROPS];
        DROP_DELAY = [0; MAX_DROPS];
        DROP_REST = [false; MAX_DROPS];
        DROP_N = [0; MAX_DROPS];
        XP_PENDING = 0;
        FURN_XP_FRAC = [0; MAX_FURNACES];
        CRAFT_TAB = 0;
        CRAFT_HIDE = false;
        AT_BENCH = false;
        NAV_UP_T = 0;
        NAV_DOWN_T = 0;
        USE_HELD_T = 0;
        SELECT_HOLD_T = 0;
        SELECT_DROPPED = false;
        // A menu-confirm CROSS (Space on PC) can still be held when a
        // recording/playback or fresh world starts; wait out the hold delay
        // before treating held CROSS as a jump, as after any landing.
        JUMP_DELAY = JUMP_REPEAT;
        EQUIP_MSG = "";
        EQUIP_T = 0;
        TUT_PREV = (0, 0, 0, 0);
        PROMPT_SLEEP = false;
        STEP_ACC = 0;
        STEP_N = 0;
        STEP_PX = 0;
        STEP_PZ = 0;
        WAS_WET = false;
        HUD_NAME_T = 0;
        HUD_NAME_LAST = 0xFF;
        SNEAK_LATCH = false;
        SIM_TICK = 0; // the clock blast seeds and animations read, 0 at a cold boot
    }
    tut_reset();
    craft::reset();
    sfx::reset_weather();
}

/// Title screen: a slow camera orbit over the spawn world with the logo and a
/// blinking prompt. Returns once the player presses Start.
/// Returns Some(entropy) when the player asked for a NEW WORLD (SQUARE+START:
/// the title frame counter is honest player-timing entropy on hardware with no
/// RTC), or None for plain START into the default world.
/// One step of bar-time world building: recentre the ring on the spawn,
/// then a burst of gen/mesh slices. Returns the remaining backlog.
fn menu_world_pump() -> u32 {
    let (sbx, sbz) = unsafe { (WORLD_BX, WORLD_BZ) };
    world::recenter(sbx, sbz);
    // Two bursts of the game's own streaming entry point, NOT a hand-rolled
    // gen_tick/stream_tick loop: a constant-bound loop over those calls was
    // MISCOMPILED under fat LTO (the optimizer cached the static-mut gen state
    // across the inlined iterations and the writes never landed -- the state
    // machine froze while ticking). advance_streaming is #[inline(never)], so
    // it is immune, and its backlog tiers give the menu 12 slices while the
    // ring is missing and next to nothing once it is complete.
    advance_streaming(false);
    advance_streaming(false);
    let (n, f) = world::stream_backlog();
    n + f
}

/// The Minecraft-style main menu: the VOXIDE mark and widgets.png-bevel
/// buttons over the live spawn vista, which is GENERATING while you look at
/// it -- boot reaches this screen with no world at all, the pump assembles
/// terrain behind the buttons over the first few seconds, and PLAY finishes
/// whatever is left behind the plain progress bar. NEW WORLD reseeds and the
/// vista dissolves into the fresh terrain without leaving the menu.
#[optimize(size)] // boot-time, once: its bytes are worth more than its cycles
#[inline(never)] // once, at boot: kept out of main() so the size attribute holds
fn main_menu(fb: &mut screen::Screen, font: &FontAtlas) {
    // The world loads FIRST, behind the plain bar, and the menu appears over a
    // COMPLETE vista. The previous design assembled the world behind the live
    // menu, which read nicely in still captures -- and made every menu frame
    // pay burst-tier streaming on real hardware, where it crawled. First
    // pad-in-hand test caught it in seconds; the bar takes a moment and then
    // the menu is one cheap static scene.
    finish_world_gen(fb, font);
    if PROFILE_SKIP_TITLE || POSE_TEST {
        return;
    }
    music::enter_title();
    unsafe {
        TITLE_LOAD = false;
        TITLE_DEMO = false;
        TITLE_DEMO_CD = false;
        TITLE_ATTRACT = false;
        TITLE_PROBE = save::probe();
    }
    let mut prev = poll_pad().buttons;
    // The splash picks a new random line each cycle, seeded by this visit to
    // the title so two sessions do not show the same order.
    let splash_seed = interrupts::vblank_count();
    // 0 = play game (the worlds list), 1 = controls, 2 = settings, 3 = credits,
    // 4 = attract mode (continuous demos until pad input).
    // Back from a save that would not read, the cursor waits on PLAY GAME.
    let mut sel = 0usize;
    let mut credits = 0u8; // the credits card is up, and its page (1 music, 2 the rest)
    let mut controls = false; // the controls card is up
    let mut settings = false; // the settings card is up (menus.rs holds its cursors)
    let mut t: u32 = 0;
    loop {
        #[cfg(not(target_arch = "mips"))]
        {
            sync_screen_mode();
            ui_poll_mouse(true);
        }
        sfx::tick();
        music::tick();
        if music::pick_due() {
            music::start(true);
        }
        let mut pad = poll_pad().buttons;
        #[cfg(not(target_arch = "mips"))]
        {
            let ui = ui_mouse();
            if controls || credits != 0 || settings {
                if ui.left {
                    pad = ButtonState::from_bits(pad.bits() | button::CROSS);
                }
                if ui.right {
                    pad = ButtonState::from_bits(pad.bits() | button::CIRCLE);
                }
            }
        }
        // Only a poll that begins on the title can activate a title row.
        // Otherwise Cross or Start closing a card would immediately reopen it.
        let mut go = false;
        // The ring is complete; one idle-tier tick keeps it centred and
        // services stragglers without costing the menu anything.
        world::recenter(unsafe { WORLD_BX }, unsafe { WORLD_BZ });
        advance_streaming(false);
        if controls {
            if controls::input(pad, prev) {
                controls = false;
                sfx::blip();
            }
        } else if credits != 0 {
            // CROSS turns the first page; CIRCLE or START closes the card, and
            // CROSS on the last page does too.
            let back =
                pad.pressed_since(prev, button::CIRCLE) || pad.pressed_since(prev, button::START);
            if !back && credits == 1 && pad.pressed_since(prev, button::CROSS) {
                credits = 2;
                sfx::blip();
            } else if back || pad.pressed_since(prev, button::CROSS) {
                credits = 0;
                sfx::blip();
            }
        } else if settings {
            // O goes up a page; START, and O on the first page, back to the
            // title. A confirm that lands with O is the O.
            let leave = if pad.pressed_since(prev, button::START) {
                true
            } else if pad.pressed_since(prev, button::CIRCLE) {
                menus::back()
            } else {
                menus::input(
                    pad,
                    prev,
                    pad.pressed_since(prev, button::UP),
                    pad.pressed_since(prev, button::DOWN),
                    None,
                    fb,
                    font,
                ) == menus::Out::Close
            };
            if leave {
                settings = false;
                sfx::blip();
            }
        } else {
            let up = pad.pressed_since(prev, button::UP);
            let down = pad.pressed_since(prev, button::DOWN);
            if up {
                sel = (sel + 4) % 5;
                sfx::blip();
            }
            if down {
                sel = (sel + 1) % 5;
                sfx::blip();
            }
            #[cfg(not(target_arch = "mips"))]
            let mouse_go = {
                let ui = ui_mouse();
                let mut hover = None;
                if let Some((mx, my)) = ui.logical() {
                    let mut r = 0usize;
                    while r < 5 {
                        let y = 108 + r as i16 * 20;
                        if mx >= 100 && mx < 220 && my >= y && my < y + 18 {
                            hover = Some(r);
                            break;
                        }
                        r += 1;
                    }
                }
                let mut click = false;
                if let Some(r) = hover {
                    if (ui.moved || ui.left) && sel != r {
                        sel = r;
                        sfx::blip();
                    }
                    if ui.left {
                        click = true;
                    }
                }
                if ui.wheel > 0 {
                    sel = (sel + 4) % 5;
                    sfx::blip();
                } else if ui.wheel < 0 {
                    sel = (sel + 1) % 5;
                    sfx::blip();
                }
                click
            };
            #[cfg(target_arch = "mips")]
            let mouse_go = false;
            go = !up
                && !down
                && (pad.pressed_since(prev, button::CROSS)
                    || pad.pressed_since(prev, button::START)
                    || mouse_go);
        }
        let cross = pad.pressed_since(prev, button::CROSS);
        prev = pad;
        // Title attract: when the title-selected song ends naturally, no card
        // is open and nobody is pressing anything, pick from the CD demos and
        // the valid recorded demos on the memory card (checked at choice time).
        let title_ended = music::take_title_ended();
        if title_ended
            && !controls
            && credits == 0
            && !settings
            && pad.bits() == 0
        {
            let seed = t.wrapping_mul(2_654_435_761) ^ interrupts::vblank_count();
            if let Some(choice) = demo_run::pick_title_attract(seed) {
                request_demo(choice, false);
                sfx::confirm();
                return;
            }
        }
        if go && sel == 0 {
            unsafe {
                TITLE_UNREADABLE = false;
                TITLE_PROBE = save::probe();
            }
            sfx::confirm();
            match worldlist::menu(font, fb, t as i32 | 1, true) {
                worldlist::Action::Load(slot) => {
                    unsafe {
                        TITLE_LOAD_SLOT = slot;
                        TITLE_LOAD = true;
                    }
                    sfx::confirm();
                    return;
                }
                worldlist::Action::PlayDemo(slot) => {
                    unsafe {
                        TITLE_DEMO_SLOT = slot;
                        TITLE_DEMO_CD = false;
                        TITLE_DEMO = true;
                    }
                    sfx::confirm();
                    return;
                }
                worldlist::Action::Create(w) => {
                    clear_world_entities();
                    save::set_world(w.regions);
                    save::set_world_name(&w.name);
                    mode::apply_flags(w.flags);
                    world::prepare_new_world(w.seed);
                    let (bx, bz) = if SPAWN_GREEN {
                        world::pick_spawn(SPAWN_BX, SPAWN_BZ)
                    } else {
                        (SPAWN_BX, SPAWN_BZ)
                    };
                    unsafe {
                        WORLD_BX = bx;
                        WORLD_BZ = bz;
                        RESPAWN_BX = bx;
                        RESPAWN_BZ = bz;
                    }
                    finish_world_gen(fb, font);
                    sfx::confirm();
                    return;
                }
                worldlist::Action::None => {
                    prev = poll_pad().buttons;
                    continue;
                }
            }
        } else if go && sel == 1 {
            controls = true;
            controls::open();
            sfx::confirm();
        } else if go && sel == 2 {
            settings = true;
            menus::open_title();
            sfx::confirm();
        } else if go && sel == 3 {
            credits = 1;
            sfx::confirm();
        } else if go && sel == 4 {
            let seed = t.wrapping_mul(2_654_435_761) ^ interrupts::vblank_count();
            if request_attract(seed, true, "INSERT GAME DISC") {
                sfx::confirm();
                return;
            }
            sfx::blip();
        }

        psx_telemetry::receipts! {
            publish_settings(
                if settings { 2 } else if controls { 3 } else { 1 },
                if settings { menus::cursor() } else { sel },
                if settings { menus::page_id() } else { 0 },
                None,
            );
        }

        // The vista: a slow orbit over the spawn surface, exactly the game's
        // sky + world pass. surface_y answers from the noise field before the
        // chunk exists, so the camera height is right even at frame zero.
        let (sbx, sbz) = unsafe { (WORLD_BX, WORLD_BZ) };
        let yaw = (t.wrapping_mul(5) & 0x0FFF) as u16; // slow orbit
        let pitch = ((-340i32) & 0x0FFF) as u16; // tilt down ~30deg over the terrain
        let cam = Camera {
            x: block_to_world_x(sbx) + BLOCK / 2,
            y: world::surface_y(sbx, sbz) * BLOCK + 4 * BLOCK,
            z: block_to_world_z(sbz) + BLOCK / 2,
            sy: sincos::sin_q12(yaw),
            cy: sincos::cos_q12(yaw),
            sp: sincos::sin_q12(pitch),
            cp: sincos::cos_q12(pitch),
            roll: 0, // the menu orbit does not bob
        };
        let light = day_light(t % DAY_LEN, 0, 0);
        unsafe {
            LIGHT = light;
        }
        let lf = light as i32 - NIGHT_LIGHT;
        let ld = 128 - NIGHT_LIGHT;
        let sky = (
            lerp_u8(SKY_NIGHT.0, SKY_DAY.0, lf, ld),
            lerp_u8(SKY_NIGHT.1, SKY_DAY.1, lf, ld),
            lerp_u8(SKY_NIGHT.2, SKY_DAY.2, lf, ld),
        );
        let sky = apply_sunset(sky, t % DAY_LEN, false);
        unsafe { FOG_RGB = sky };
        refresh_mat_ccmd(); // tint words follow LIGHT and the horizon colour
                            // No fb.clear: draw_sky covers every pixel (same as the game loop).
        ui_frame_begin();
        draw_sky(&cam, t, t % DAY_LEN, light, sky, false); // menu is always fair weather
        ui_finish_sky(true);
        gte_load_camera(&cam);
        render_world(&cam, false);
        // SAFETY: the title frame's packets live in the static render arena
        // and are not rebuilt until this blocking walk returns.
        unsafe {
            gpu::submit_linked_list_raw(OT[RENDER_ARENA].submit_head());
        }
        draw_fade_now();
        // Drop shadow first: the mark must read over a bright sky and pale
        // terrain alike, the job the Minecraft logo's dark outline does.
        draw_mark_text(91, 43, "VoXide", 3, (0x20, 0x20, 0x28));
        draw_mark_text(88, 40, "VoXide", 3, (0xF4, 0xF4, 0xF4));
        if controls {
            controls::draw(&controls::Now, font);
        } else if credits != 0 {
            draw_credits_now(font, credits);
        } else if settings {
            menus::draw(&controls::Now, font);
        } else {
            menu_button_now(font, 108, "PLAY GAME", sel == 0, true);
            menu_button_now(font, 128, "CONTROLS", sel == 1, true);
            menu_button_now(font, 148, "SETTINGS", sel == 2, true);
            menu_button_now(font, 168, "CREDITS", sel == 3, true);
            menu_button_now(font, 188, "ATTRACT MODE", sel == 4, true);
            let notice = if unsafe { TITLE_NOTICE_T > 0 } {
                unsafe { TITLE_NOTICE }
            } else if sel == 0 && unsafe { TITLE_UNREADABLE } {
                "SAVE CANNOT BE READ"
            } else {
                ""
            };
            if !notice.is_empty() {
                let x = ((SCREEN_W as i16 - notice.len() as i16 * 8) / 2).max(0);
                text_now(font, x, 210, notice, (0xFF, 0xB8, 0x68));
            }
            music::draw_disc_notice(font, 220);
            draw_splash_now(font, t, splash_seed);
            text_now(font, 6, SCREEN_H as i16 - 12, VERSION, (0xC8, 0xC8, 0xD0));
        }
        draw_brightness_now();
        gpu::draw_sync();
        fb.swap();
        unsafe {
            if TITLE_NOTICE_T > 0 {
                TITLE_NOTICE_T -= 1;
            }
        }
        t = t.wrapping_add(1);
    }
}

/// Finish whatever generation and meshing the menu pump has not covered yet,
/// behind the plain progress bar. Usually over in a blink; at worst (PLAY
/// mashed at frame zero) it is the old boot bar.
#[optimize(size)] // boot-time, once: its bytes are worth more than its cycles
#[inline(never)] // once, at boot: kept out of main() so the size attribute holds
fn finish_world_gen(fb: &mut screen::Screen, font: &FontAtlas) {
    loading::set_kind(loading::Kind::Generate);
    let total = menu_world_pump() as usize;
    // A defensive ceiling: the full boot is ~150 pump steps, so thousands of
    // steps with no progress means the streaming machine is wedged -- show
    // the world as-is rather than freezing on the bar forever.
    let mut stalled = 0u32;
    let mut last_left = usize::MAX;
    loop {
        let left = menu_world_pump() as usize;
        if left == 0 {
            finish_loading(fb, font);
            return;
        }
        if left == last_left {
            stalled += 1;
            if stalled > 4000 {
                finish_loading(fb, font);
                return;
            }
        } else {
            stalled = 0;
            last_left = left;
        }
        draw_loading(fb, font, total.saturating_sub(left), total.max(1));
    }
}

/// A widgets.png button in immediate mode -- the menu runs outside the game
/// frame's UI display list, so it cannot use `mc_button`/`rect`. Same colours.
// The yellow splash line -- in-house PS1 jokes where Mojang keeps theirs.
// Cycles every ~10s so an idle menu shows a few.
const SPLASHES: [&str; 35] = [
    "NOW WITH 2MB OF RAM!",
    "ALSO TRY CELESTE!",
    "RUNS ON REAL HARDWARE!",
    "AFFINE TEXTURES FOREVER!",
    "GTE GO BRRR!",
    "FITS ON ONE CD!",
    "SAVES TO MEMORY CARD!",
    "WOBBLY VERTICES INSIDE!",
    "MADE WITH RUST!",
    "NO DISC 2 REQUIRED!",
    "PRESS X TO CRAFT!",
    "NOT AN N64 GAME!",
    "LOADS IN ONE BAR!",
    "MARIO WHO?",
    "NO WEENIES ALLOWED!",
    "A Z-BUFFER? WHAT'S THAT?",
    "TOTALLY WONT EAT YOUR MEMORY CARD!",
    "PROBABLY WORKS ON PS2!",
    "PRO PLUS ULTRA MAX",
    "WHAT'S THIS? A GAME FOR ANTS?",
    "WORLD EDIT LIMIT- NEVERMIND.",
    "PROBABLY PLAYABLE!",
    "99% BUG!",
    "TEMPORARY MODELS, THEY SAID...",
    "FEATURING MEOWZIE FROM THE\nMEOWZIE'S ADVENTURE SERIES!",
    "OUT OF MEMORY!",
    "BANNED IN 6421 COUNTRIES!",
    "OR IS IT?",
    "THE CPU IS MELTING!",
    "DOOR STUCK DOOOR STUCCKKKK!",
    "DO NOT REDEEEMM!!!!",
    "MEOW MA MEOW MEOW!",
    "PS1 FOREVER!",
    "LEGALLY DISTINCT!",
    "HERE TO CONTACT YOU ABOUT YOUR\nCAR'S EXTENDED WARRANTY!",
];

/// The splash, tilted and pulsing like the original, with each letter riding
/// a travelling sine wave (the Sonic 3D Blast level-select bounce). The font
/// cannot rotate, so the line still climbs a stair that reads as the slant at
/// 320x240, and the tint pulses between two yellows.
#[inline(never)]
#[optimize(size)]
fn draw_splash_now(font: &FontAtlas, t: u32, seed: u32) {
    let cycle = t / 300;
    let mut h = seed.wrapping_add(cycle.wrapping_mul(0x9E37_79B1));
    h ^= h >> 16;
    h = h.wrapping_mul(0x85EB_CA6B);
    h ^= h >> 13;
    let sp = SPLASHES[(h as usize) % SPLASHES.len()];
    let col = if (t / 10) % 2 == 0 {
        (0xFF, 0xFF, 0x40)
    } else {
        (0xD8, 0xD8, 0x20)
    };
    let bytes = sp.as_bytes();
    let mut line_start = 0usize;
    let mut y0 = if bytes.contains(&b'\n') { 82i16 } else { 92i16 };
    while line_start <= bytes.len() {
        let mut line_end = line_start;
        while line_end < bytes.len() && bytes[line_end] != b'\n' {
            line_end += 1;
        }
        let n = (line_end - line_start) as i16;
        let x0 = SCREEN_W as i16 - 14 - n * 8;
        let mut i = 0i16;
        let mut idx = line_start;
        while idx < line_end {
            let ch = &sp[idx..idx + 1];
            let x = x0 + i * 8;
            let phase = (t.wrapping_mul(64).wrapping_add(idx as u32 * 300) & 0x0FFF) as u16;
            let wave = ((sincos::sin_q12(phase) * 3) >> 12) as i16;
            let y = y0 - (i * 2) / 3 + wave;
            text_now(font, x + 1, y + 1, ch, (0x30, 0x30, 0x08));
            text_now(font, x, y, ch, col);
            idx += 1;
            i += 1;
        }
        line_start = line_end + 1;
        y0 += 10;
    }
}

/// One frame of the screens that take no part in the gameplay loop's own
/// dispatch (kept out of it: its profile is keyed to its line layout): the
/// inventory, and the controls card, which returns true when it closes.
#[inline(never)]
fn menu_card_input(menu: u8, pad: ButtonState, previous: ButtonState, player: &mut Player) -> bool {
    if menu == MENU_CONTROLS {
        controls::input(pad, previous)
    } else {
        inv::inventory_input(pad, previous, player)
    }
}

/// Move the picture on the television to the saved SCREEN X / Y. A video
/// signal change (GP1 08h/06h/07h), nothing per frame; `gpu::init` already
/// left it centred, so a centred profile skips the write at boot.
fn apply_screen_offset() {
    let display = unsafe { SETTINGS_PROFILE.screen_offset }
        .apply_to(DisplayConfig::new(VideoMode::Ntsc, Resolution::R320X240));
    // SAFETY: a token is a logic guard, not a memory-safety one (see
    // `psx_io::periph`); nothing else drives the display setters while the
    // options page is open.
    let mut dma = unsafe { GpuDma::steal() };
    Gpu::from_dma_mut(&mut dma).set_display(display);
}

/// Whether the BRIGHTNESS packet will be drawn over this immediate-mode frame.
pub(crate) fn brightness_overlay_active() -> bool {
    unsafe { !SETTINGS_PROFILE.brightness.is_default() }
}

/// The BRIGHTNESS packet drawn over the finished immediate-mode frame (the
/// main menu). None at DEFAULT, so DEFAULT draws exactly what it always did.
fn draw_brightness_now() {
    if let Some(overlay) = unsafe { SETTINGS_PROFILE.brightness }.overlay(Resolution::R320X240) {
        // SAFETY: as in `apply_screen_offset`.
        let mut dma = unsafe { GpuDma::steal() };
        Gpu::from_dma_mut(&mut dma).draw(&overlay);
    }
}

/// The fade-in after a load, drawn over the vista alone: the title's mark and buttons are drawn
/// after it, at full strength, so they are there the moment the load is over.
fn draw_fade_now() {
    if let Some(fade) = loading::fade_packet(interrupts::vblank_count()) {
        // SAFETY: as in `draw_brightness_now`.
        let mut dma = unsafe { GpuDma::steal() };
        Gpu::from_dma_mut(&mut dma).draw(&fade);
    }
}

/// The BRIGHTNESS packet appended to the frame's UI list. It is the last
/// packet built, so the tail flush (which keeps build order) walks it last,
/// over the HUD and any open menu. No packet at DEFAULT.
#[inline(never)]
fn ui_brightness() {
    if let Some(overlay) = unsafe { SETTINGS_PROFILE.brightness }.overlay(Resolution::R320X240) {
        ui_packet(&overlay.words());
    }
    if let Some(fade) = loading::fade_packet(interrupts::vblank_count()) {
        ui_packet(&fade.words());
    }
}

#[optimize(size)]
fn load_shared_settings() {
    if let Ok(loaded) = psx_settings::load(&mut save::card(), SETTINGS_FILE) {
        unsafe { SETTINGS_PROFILE = loaded };
    } else {
        // Fresh card / no settings record: 0.7.2 defaults (tutorial off,
        // 90% UI safe area). Existing saved profiles keep their own values.
        unsafe {
            SETTINGS_PROFILE.game_bytes[0] = UI_SAFE_DEFAULT;
            SETTINGS_PROFILE.set_game_flag(TUTORIAL_OFF, true);
            SETTINGS_PROFILE.move_deadzone = MOVE_DEADZONE as u8;
            SETTINGS_PROFILE.look_deadzone = LOOK_DEADZONE as u8;
        }
    }
    unsafe {
        SET_MOVE_DZ = SETTINGS_PROFILE.move_deadzone as i16;
        SET_LOOK_DZ = SETTINGS_PROFILE.look_deadzone as i16;
        SET_LOOK_PCT = SETTINGS_PROFILE.look_speed_percent as i32;
        SET_LOOK_PCT_Y = if SETTINGS_PROFILE.game_bytes[1] == 0 {
            100
        } else {
            SETTINGS_PROFILE.game_bytes[1] as i32
        };
        SET_INVERT_Y = SETTINGS_PROFILE.invert_y();
        TUT_ENABLED = SETTINGS_PROFILE.game_flags() & TUTORIAL_OFF == 0;
        SET_BOBBING = SETTINGS_PROFILE.game_flags() & BOBBING_ON != 0;
        SET_COORDS = SETTINGS_PROFILE.game_flags() & COORDS_ON != 0;
        SET_SPRINT_TOGGLE = SETTINGS_PROFILE.game_flags() & SPRINT_TOGGLE_ON != 0;
        SET_SNEAK_TOGGLE = SETTINGS_PROFILE.game_flags() & SNEAK_TOGGLE_ON != 0;
        sfx::set_volume_pct(SETTINGS_PROFILE.sfx_volume as i32);
        music::set_volume_pct(SETTINGS_PROFILE.music_volume as i32);
    }
    apply_ui_safe(unsafe { SETTINGS_PROFILE.game_bytes[0] });
    if unsafe { !SETTINGS_PROFILE.screen_offset.is_centre() } {
        apply_screen_offset();
    }
}

fn save_shared_settings(fb: &mut screen::Screen, font: &FontAtlas) {
    if demo_run::playing() {
        return;
    }
    unsafe {
        SETTINGS_PROFILE.move_deadzone = SET_MOVE_DZ as u8;
        SETTINGS_PROFILE.look_deadzone = SET_LOOK_DZ as u8;
        SETTINGS_PROFILE.look_speed_percent = SET_LOOK_PCT as u8;
        SETTINGS_PROFILE.game_bytes[1] = SET_LOOK_PCT_Y as u8;
        SETTINGS_PROFILE.set_invert_y(SET_INVERT_Y);
        SETTINGS_PROFILE.set_game_flag(TUTORIAL_OFF, !TUT_ENABLED);
        SETTINGS_PROFILE.set_game_flag(BOBBING_ON, SET_BOBBING);
        SETTINGS_PROFILE.set_game_flag(COORDS_ON, SET_COORDS);
        SETTINGS_PROFILE.set_game_flag(SPRINT_TOGGLE_ON, SET_SPRINT_TOGGLE);
        SETTINGS_PROFILE.set_game_flag(SNEAK_TOGGLE_ON, SET_SNEAK_TOGGLE);
        SETTINGS_PROFILE.sfx_volume = sfx::volume_pct() as u8;
        SETTINGS_PROFILE.music_volume = music::volume_pct() as u8;
        let mut card = save::card();
        // Formatting writes 64 card frames in this one call and holds the
        // screen for seconds, so say so first, as the world save does. Saving
        // the record to a formatted card is a few frames, too short to show,
        // and a blank card that is only being asked about writes nothing.
        if SETTINGS_FORMAT_OK && !card.is_formatted().unwrap_or(true) {
            present_formatting(fb, font);
        }
        let outcome = settings_menu::save_to_card(
            &mut card,
            SETTINGS_FILE,
            SETTINGS_TITLE,
            &SETTINGS_PROFILE,
            SETTINGS_FORMAT_OK,
        );
        SETTINGS_FORMAT_OK = outcome == settings_menu::CardSave::BlankCard;
        OPT_MSG = match outcome {
            settings_menu::CardSave::BlankCard => "BLANK CARD: X AGAIN TO FORMAT",
            settings_menu::CardSave::CardChanged => CARD_CHANGED,
            settings_menu::CardSave::Full => "MEMORY CARD FULL",
            _ => "",
        };
        SETTINGS_SAVE_STATUS = match outcome {
            settings_menu::CardSave::Saved => {
                SETTINGS_DIRTY = false;
                "SAVED"
            }
            settings_menu::CardSave::BlankCard => SETTINGS_BLANK_CARD,
            settings_menu::CardSave::CardChanged => "CANCELLED",
            settings_menu::CardSave::Full => "FAILED",
            settings_menu::CardSave::Failed => "FAILED",
        };
    }
}

/// The screen shown while SAVE SETTINGS formats a blank card in one blocking
/// call. Immediate-mode, like `present_loading`: no display list is in flight.
fn present_formatting(fb: &mut screen::Screen, font: &FontAtlas) {
    gpu::draw_rect_flat(0, 0, screen_w() as u16, 240, 14, 14, 22);
    let head = "FORMATTING THE CARD";
    text_now(
        font,
        (320 - head.len() as i16 * 8) / 2,
        100,
        head,
        (0xF0, 0xE0, 0x80),
    );
    let warn = "DO NOT REMOVE THE CARD";
    text_now(
        font,
        (320 - warn.len() as i16 * 8) / 2,
        118,
        warn,
        (0xD0, 0xD0, 0xD0),
    );
    draw_brightness_now();
    gpu::draw_sync();
    fb.swap();
}

/// Step one setting (a `menu_tree::S_*` row) up or down, clamped to its range.
fn setting_adjust(row: usize, dir: i32) {
    use menu_tree::*;
    unsafe {
        match row {
            S_MOVE_DEADZONE => SET_MOVE_DZ = (SET_MOVE_DZ + dir as i16 * 2).clamp(4, 60),
            S_LOOK_DEADZONE => SET_LOOK_DZ = (SET_LOOK_DZ + dir as i16 * 2).clamp(4, 60),
            S_LOOK_SPEED => SET_LOOK_PCT = (SET_LOOK_PCT + dir * 20).clamp(60, 160),
            S_LOOK_SPEED_Y => SET_LOOK_PCT_Y = (SET_LOOK_PCT_Y + dir * 20).clamp(60, 160),
            S_INVERT_Y => SET_INVERT_Y = !SET_INVERT_Y,
            S_BOBBING => SET_BOBBING = !SET_BOBBING,
            S_COORDS => SET_COORDS = !SET_COORDS,
            S_SPRINT_TOGGLE => SET_SPRINT_TOGGLE = !SET_SPRINT_TOGGLE,
            S_SNEAK_TOGGLE => SET_SNEAK_TOGGLE = !SET_SNEAK_TOGGLE,
            S_SFX => sfx::set_volume_pct(sfx::volume_pct() + dir * 25),
            S_MUSIC => music::set_volume_pct(music::volume_pct() + dir * 25),
            S_BRIGHTNESS => {
                SETTINGS_PROFILE.brightness = SETTINGS_PROFILE.brightness.stepped(dir as i8)
            }
            S_SCREEN_X => {
                SETTINGS_PROFILE.screen_offset =
                    SETTINGS_PROFILE.screen_offset.stepped_x(dir as i8);
                apply_screen_offset();
            }
            S_UI_SAFE => {
                let cur = SETTINGS_PROFILE.game_bytes[0] as i32;
                let next = (cur + dir).clamp(0, 3) as u8;
                SETTINGS_PROFILE.game_bytes[0] = next;
                apply_ui_safe(next);
            }
            _ => {
                SETTINGS_PROFILE.screen_offset =
                    SETTINGS_PROFILE.screen_offset.stepped_y(dir as i8);
                apply_screen_offset();
            }
        }
        SETTINGS_DIRTY = true;
        SETTINGS_SAVE_STATUS = "";
        SETTINGS_FORMAT_OK = false;
    }
}

/// A setting's display value into a small buffer ("18", "120%", "ON",
/// "BRIGHTER 3"); the buffer is the longest label psx-display writes.
fn setting_value(row: usize, buf: &mut [u8; 12]) -> usize {
    use menu_tree::*;
    let (v, pct) = unsafe {
        match row {
            S_SAVE => {
                let status = if SETTINGS_SAVE_STATUS.is_empty() && SETTINGS_DIRTY {
                    "UNSAVED"
                } else {
                    SETTINGS_SAVE_STATUS
                };
                buf[..status.len()].copy_from_slice(status.as_bytes());
                return status.len();
            }
            S_BRIGHTNESS => return SETTINGS_PROFILE.brightness.label().copy_into(buf),
            S_SCREEN_X => return SETTINGS_PROFILE.screen_offset.label_x().copy_into(buf),
            S_SCREEN_Y => return SETTINGS_PROFILE.screen_offset.label_y().copy_into(buf),
            S_UI_SAFE => {
                let labels = [b"100%".as_slice(), b"90%".as_slice(), b"80%".as_slice(), b"75%".as_slice()];
                let l = labels[(SETTINGS_PROFILE.game_bytes[0] as usize).min(3)];
                buf[..l.len()].copy_from_slice(l);
                return l.len();
            }
            S_MOVE_DEADZONE => (SET_MOVE_DZ as i32, false),
            S_LOOK_DEADZONE => (SET_LOOK_DZ as i32, false),
            S_LOOK_SPEED => (SET_LOOK_PCT, true),
            S_LOOK_SPEED_Y => (SET_LOOK_PCT_Y, true),
            S_INVERT_Y | S_BOBBING | S_COORDS | S_SPRINT_TOGGLE | S_SNEAK_TOGGLE => {
                let on = match row {
                    S_INVERT_Y => SET_INVERT_Y,
                    S_BOBBING => SET_BOBBING,
                    S_COORDS => SET_COORDS,
                    S_SPRINT_TOGGLE => SET_SPRINT_TOGGLE,
                    _ => SET_SNEAK_TOGGLE,
                };
                return if on {
                    buf[..2].copy_from_slice(b"ON");
                    2
                } else {
                    buf[..3].copy_from_slice(b"OFF");
                    3
                };
            }
            S_MUSIC => (music::volume_pct(), true),
            _ => (sfx::volume_pct(), true),
        }
    };
    let mut digits = [0u8; psx_math::fmt::I32_DEC_MAX];
    let s = psx_math::fmt::i32_dec(&mut digits, v).as_bytes();
    buf[..s.len()].copy_from_slice(s);
    let mut n = s.len();
    if pct {
        buf[n] = b'%';
        n += 1;
    }
    n
}

/// Immediate-mode twin of the in-game dialog chrome (menu_panel), for the
/// main-menu cards, which draw after the OT has already gone out.
fn panel_now(x: i16, y: i16, w: i16, h: i16) {
    rect_now(x - 2, y - 2, w + 4, h + 4, 0, 0, 0);
    rect_now(x, y, w, h, 0xC6, 0xC6, 0xC6);
    rect_now(x, y, w, 1, 0xFF, 0xFF, 0xFF);
    rect_now(x, y, 1, h, 0xFF, 0xFF, 0xFF);
    rect_now(x, y + h - 1, w, 1, 0x55, 0x55, 0x55);
    rect_now(x + w - 1, y, 1, h, 0x55, 0x55, 0x55);
}

/// Immediate twin of ui_badge: the rounded dark pill with a PlayStation
/// glyph tint. Returns the x just past the pill.
fn badge_now(font: &FontAtlas, x: i16, y: i16, key: &str, tint: (u8, u8, u8)) -> i16 {
    let w = key.len() as i16 * 8 + 7;
    rect_now(x + 1, y - 2, w - 2, 12, 0x22, 0x22, 0x22);
    rect_now(x, y - 1, w, 10, 0x22, 0x22, 0x22);
    text_now(font, x + 4, y, key, tint);
    x + w
}

/// Immediate twin of mc_button at the in-game row geometry.
fn row_button_now(y: i16, sel: bool) {
    let (x, w, h) = (MENU_BTN_X, MENU_BTN_W, MENU_BTN_H);
    rect_now(x, y, w, h, 0, 0, 0);
    let (top, bot) = if sel { (0xA6, 0x8B) } else { (0x8B, 0x6E) };
    let half = h / 2;
    rect_now(x + 1, y + 1, w - 2, half - 1, top, top, top);
    rect_now(x + 1, y + half, w - 2, h - half - 1, bot, bot, bot);
    let hi = if sel { 0xFF } else { 0xC6 };
    rect_now(x + 1, y + 1, w - 2, 1, hi, hi, hi);
    rect_now(x + 1, y + 1, 1, h - 2, hi, hi, hi);
    rect_now(x + 1, y + h - 2, w - 2, 1, 0x37, 0x37, 0x37);
    rect_now(x + w - 2, y + 1, 1, h - 2, 0x37, 0x37, 0x37);
}

/// The credits card, two pages in the same panel dress as every other menu:
/// the music (its lines are assets/music/tracks.txt), then the textures,
/// sounds and contributors. The full list with URLs lives in assets/pack/CREDITS.md.
fn draw_credits_now(font: &FontAtlas, page: u8) {
    panel_now(14, 4, SCREEN_W as i16 - 28, SCREEN_H as i16 - 8);
    // (indent px, text, style: 1 heading, 2 body)
    const ASSETS: [(i16, &str, u8); 17] = [
        (0, "BLOCK TEXTURES  (CC0)", 1),
        (10, "16X16 BLOCK TEXTURE SET", 2),
        (10, "FROM OPENGAMEART.ORG", 2),
        (0, "", 2),
        (0, "SOUNDS  (ALL CC0)", 1),
        (10, "KENNEY.NL: IMPACT SOUNDS,", 2),
        (10, "RPG AUDIO, INTERFACE SOUNDS", 2),
        (10, "FREESOUND.ORG:", 2),
        (18, "QUBODUP: PIG BARK EAT BOOM", 2),
        (18, "ZOZZY: COW  SQEEEEK: SHEEP", 2),
        (18, "MBPL: CHICKEN  OWNATHAN: ZOMBIE", 2),
        (18, "KNEELING: BONES  REITANNA: HISS", 2),
        (18, "SWORDOFKINGS128: SPLASH", 2),
        (0, "0.4.6 ADDITIONS, MOST BY BWAHFOX", 1),
        (10, "FROM VOXIDE DELUXE 1.1.3 (GPL-2.0+)", 2),
        (0, "", 2),
        (0, "FULL LINKS: CREDITS.MD IN THE REPO", 2),
    ];
    const HEAD: (u8, u8, u8) = (0x10, 0x10, 0x16);
    const BODY: (u8, u8, u8) = (0x2C, 0x2C, 0x34);
    let title = "CREDITS";
    text_now(
        font,
        (SCREEN_W as i16 - title.len() as i16 * 8) / 2,
        10,
        title,
        (0x14, 0x14, 0x1A),
    );
    let mut y = 24i16;
    if page == 1 {
        for line in musicdata::CREDITS {
            text_now(font, 24, y, line, HEAD);
            y += 10;
        }
        y += 10;
        text_now(font, 24, y, "NOT AFFILIATED WITH MOJANG STUDIOS", BODY);
        y += 10;
        text_now(font, 24, y, "BUILT WITH PSOXIDE", HEAD);
    } else {
        for (indent, text, style) in ASSETS {
            if !text.is_empty() {
                text_now(font, 24 + indent, y, text, if style == 1 { HEAD } else { BODY });
            }
            y += 11;
        }
    }
    let hint = if page == 1 {
        "X: MORE   O: BACK"
    } else {
        "O: BACK"
    };
    text_now(font, 24, SCREEN_H as i16 - 20, hint, BODY);
}

#[optimize(size)]
fn menu_button_now(font: &FontAtlas, y: i16, label: &str, sel: bool, enabled: bool) {
    let (x, w, h) = (100i16, 120i16, 18i16);
    rect_now(x, y, w, h, 0, 0, 0);
    // A row that cannot be chosen is flat and dim whatever the cursor does.
    let (top, bot) = if !enabled {
        (0x5C, 0x4E)
    } else if sel {
        (0xA6, 0x8B)
    } else {
        (0x8B, 0x6E)
    };
    let half = h / 2;
    rect_now(x + 1, y + 1, w - 2, half - 1, top, top, top);
    rect_now(x + 1, y + half, w - 2, h - half - 1, bot, bot, bot);
    let hi = if !enabled {
        0x80
    } else if sel {
        0xFF
    } else {
        0xC6
    };
    rect_now(x + 1, y + 1, w - 2, 1, hi, hi, hi);
    rect_now(x + 1, y + 1, 1, h - 2, hi, hi, hi);
    rect_now(x + 1, y + h - 2, w - 2, 1, 0x37, 0x37, 0x37);
    rect_now(x + w - 2, y + 1, 1, h - 2, 0x37, 0x37, 0x37);
    let tx = x + (w - (label.len() as i16) * 8) / 2;
    let color = if !enabled {
        (0x98, 0x98, 0x98)
    } else if sel {
        (0xFF, 0xFF, 0xA0)
    } else {
        (0xE0, 0xE0, 0xE0)
    };
    text_now(font, tx, y + (h - 8) / 2, label, color);
}

/// Reset every gameplay registry for the "NEW WORLD" path: inventory back to
/// the starter kit, edit log, chests/furnaces/crops/saplings, respawn point,
/// mobs + arrows. World-side state is world::prepare_new_world's job.
#[optimize(size)] // boot-time, once: its bytes are worth more than its cycles
#[inline(never)] // once, at boot: kept out of main() so the size attribute holds
fn reset_game_state() {
    tut_reset();
    weather::reset();
    sleep::cancel();
    bow::reset();
    unsafe {
        crate::vehicle::reset();
        STOCK.clear();
        STOCK.set_selected(0);
        let starter = [
            (DIRT, 16u8),
            (SEEDS, 6),
            (BOW, 1),
            (ARROW, 8),
            (BUCKET, 1),
        ];
        let mut i = 0;
        while i < starter.len() {
            STOCK.add_stack(inventory::ItemStack::new(starter[i].0, starter[i].1));
            i += 1;
        }
        #[cfg(feature = "ui-fixture")]
        fixture::seed();
        #[cfg(feature = "block-lab")]
        blocklab::seed();
        edit_log_clear();
        let mut c = 0;
        while c < MAX_CHESTS {
            CHEST_USED[c] = false;
            c += 1;
        }
        let mut f = 0;
        while f < MAX_FURNACES {
            FURN_USED[f] = false;
            f += 1;
        }
        let mut k = 0;
        while k < MAX_CROPS {
            CROP_T[k] = 0;
            k += 1;
        }
        let mut s = 0;
        while s < MAX_SAPS {
            SAP_T[s] = 0;
            s += 1;
        }
        RESPAWN_BX = WORLD_BX;
        RESPAWN_BZ = WORLD_BZ;
        SNEAK_LATCH = false;
        WORLD_DIRTY = false;
        HAS_DEATH = false;
        DEATH_TOAST_T = 0;
    }
    mob::clear();
    cheat::reset();
}

/// The pads, read the one way every game reads them.
static mut PADS: Controllers = Controllers::new();

/// Poll port 1 once. The first poll of a pad runs the analog handshake, so the boot
/// calls it once before interrupts are on.
/// Live gameplay resting-stick centre, captured once per session from the
/// first near-centre DualShock poll. A worn pad that rests off-centre then
/// reads as neutral before the deadzone, without changing old demo playback.
static mut LIVE_STICK_CENTER: [u8; 4] = [128; 4];
static mut LIVE_STICK_CENTER_VALID: bool = false;
/// Movement-stick full-speed radius (centred counts). The old 127-count
/// endpoint left a full throw short of D-pad speed on worn pads; saturate at
/// 100 instead so a full push matches D-pad walking/sprinting.
const MOVE_OUTER: i16 = 100;

/// Outer full-scale radius for the live movement stick, kept above the
/// configured radial deadzone.
#[inline]
fn live_move_outer() -> i16 {
    unsafe { MOVE_OUTER.max(SET_MOVE_DZ + 1).min(127) }
}

/// Left/right stick as signed counts from the session's captured rest centre.
#[inline(never)]
#[optimize(size)]
fn live_sticks(state: &PadState) -> ((i16, i16), (i16, i16)) {
    if !state.mode.has_sticks() {
        return ((0, 0), (0, 0));
    }
    let s = state.sticks;
    unsafe {
        if !LIVE_STICK_CENTER_VALID {
            // Wait for a near-rest sample so a stick held at boot is not
            // baked in as the centre; 96 counts covers worn pads.
            let rest = |v: u8| (v as i32 - 128).abs() <= 96;
            if rest(s.left_x) && rest(s.left_y) && rest(s.right_x) && rest(s.right_y) {
                LIVE_STICK_CENTER = [s.left_x, s.left_y, s.right_x, s.right_y];
                LIVE_STICK_CENTER_VALID = true;
            } else {
                return ((0, 0), (0, 0));
            }
        }
        let c = LIVE_STICK_CENTER;
        (
            (
                s.left_x as i16 - c[0] as i16,
                s.left_y as i16 - c[1] as i16,
            ),
            (
                s.right_x as i16 - c[2] as i16,
                s.right_y as i16 - c[3] as i16,
            ),
        )
    }
}

fn read_pad() -> PadState {
    // SAFETY: the one reader of the controller port, as the one GPU owner below.
    let mut port = unsafe { ControllerPort::steal() };
    *unsafe { (*core::ptr::addr_of_mut!(PADS)).poll(&mut port, Port::One) }
}

/// Wait for the next VBlank IRQ (the SDK's fixed version of the old
/// gpu::vsync() timer-reset bug; see psx_rt::interrupts::wait_vblank docs).
#[inline]
fn wait_vblank() {
    interrupts::wait_vblank();
}

/// Boot intro: the SDK's splash. Any face button skips it. It runs from `.boot` (build.rs).
#[cfg(not(any(
    feature = "block-lab",
    feature = "music-lab",
    feature = "save-lab",
    feature = "torch-lab",
    feature = "training"
)))]
#[inline(never)]
fn show_intro(fb: &mut screen::Screen) -> FontAtlas {
    #[cfg(not(target_arch = "mips"))]
    if psx_rt::host_skip_intro() {
        return FontAtlas::upload(
            &psx_font::fonts::BASIC,
            TexturePage::new(320, 0, TextureDepth::Bit4),
            Clut::new(320, 256),
        );
    }
    // SAFETY: the one GPU owner, as in `apply_screen_offset`.
    let mut dma = unsafe { GpuDma::steal() };
    let gpu = Gpu::from_dma_mut(&mut dma);
    let mut buffers = DoubleBuffer::new(Resolution::R320X240);
    let brightness = unsafe { SETTINGS_PROFILE.brightness };
    // `show` (not `show_keeping_font`): discard the splash's font and upload
    // ours here, after the splash has unwound, which keeps the boot stack
    // inside build.rs's BOOT_STACK_OVERRIDE.
    psx_splash::show(
        gpu,
        &mut buffers,
        "Built with PSoXide",
        brightness,
        || poll_pad().buttons,
    );
    // The game's own buffer tracking follows the splash's last swap.
    fb.follow(buffers);
    FontAtlas::upload(
        &psx_font::fonts::BASIC,
        TexturePage::new(320, 0, TextureDepth::Bit4),
        Clut::new(320, 256),
    )
}

/// The lab discs (never shipped) play no splash: they upload the font themselves and leave no
/// boot-only code to store, which their unprofiled, feature-laden image has no room for.
#[cfg(any(
    feature = "block-lab",
    feature = "music-lab",
    feature = "save-lab",
    feature = "torch-lab",
    feature = "training"
))]
#[inline(never)]
fn show_intro(_fb: &mut screen::Screen) -> FontAtlas {
    // The training tape counts pad polls, so read the pad as often as the splash does: once
    // before it and once in each of its 150 frames, until a press ends it.
    #[cfg(feature = "training")]
    {
        let skips = |b: ButtonState| b.is_held(button::CROSS | button::CIRCLE | button::START);
        let mut previous = poll_pad().buttons;
        for frame in 0..150 {
            let now = poll_pad().buttons;
            if frame > 8 && skips(now) && !skips(previous) {
                break;
            }
            previous = now;
            wait_vblank();
        }
    }
    FontAtlas::upload(
        &psx_font::fonts::BASIC,
        TexturePage::new(320, 0, TextureDepth::Bit4),
        Clut::new(320, 256),
    )
}

/// Boot/regen loading screen: dark backdrop, logo, and a progress bar. Drawn
/// (and swapped) once per generated/meshed chunk, ~50 frames over the ~9s
/// boot -- replaces what used to be a long black screen.
/// The world-generation bar: just the text and the progress, Minecraft's own
/// spartan style -- the logo lives on the main menu now, nowhere else.
fn draw_loading(fb: &mut screen::Screen, font: &FontAtlas, done: usize, total: usize) {
    // At most one flip per display period. Generation reports progress several
    // times a vblank, and waiting out a whole period for each report stretched
    // the load; an update that arrives before the next vblank is only noted,
    // and the next one to land on a new vblank (or finish_loading) shows it.
    if interrupts::vblank_count() == unsafe { LOADING_FLIP_VBL } {
        unsafe { LOADING_SKIPPED = Some((done, total)) };
        return;
    }
    present_loading(fb, font, done, total);
}

/// Show the progress `draw_loading` last skipped, if any, so a stage never
/// ends with its final state unshown.
fn finish_loading(fb: &mut screen::Screen, font: &FontAtlas) {
    if let Some((done, total)) = unsafe { LOADING_SKIPPED } {
        present_loading(fb, font, done, total);
    }
    loading::begin_fade();
}

/// VBlank count at the last loading-screen flip.
static mut LOADING_FLIP_VBL: u32 = 0;
/// Progress `draw_loading` skipped since that flip, as (done, total).
static mut LOADING_SKIPPED: Option<(usize, usize)> = None;

#[optimize(size)] // a load, not a gameplay frame: its bytes are worth more than its cycles
#[inline(never)]
fn present_loading(fb: &mut screen::Screen, font: &FontAtlas, done: usize, total: usize) {
    // Immediate-mode: this runs during world generation, with no ordering table
    // in flight, so it cannot use the UI display list (`rect`). loading.rs draws
    // the dirt backdrop, the turning block, the two status lines and the bar.
    loading::draw(
        font,
        unsafe { &BLOCK_TEX },
        done,
        total,
        world::load_stage(),
        interrupts::vblank_count(),
    );
    draw_brightness_now();
    gpu::draw_sync();
    // Flip on a true vblank edge like every other screen (the presenter applies it there): a
    // swap mid-scanout shows a stable tear line on silicon, which emulators do not reproduce.
    fb.swap();
    unsafe {
        LOADING_FLIP_VBL = interrupts::vblank_count();
        LOADING_SKIPPED = None;
    }
}

/// Whether the memory-card save screen owns the display for the current save.
static mut SAVING_SCREEN: bool = false;

/// One frame of a world save in progress: the loading screen's dirt backdrop
/// and turning grass block, with the memory-card warning box and save progress.
/// Immediate-mode, like `present_loading`, so it takes the display over from
/// the pause menu until `save::pump` reports the outcome.
#[optimize(size)]
#[inline(never)]
pub(crate) fn present_saving(fb: &mut screen::Screen, font: &FontAtlas) {
    if !unsafe { SAVING_SCREEN } {
        settle_gpu();
        loading::set_kind(loading::Kind::Save);
        unsafe { SAVING_SCREEN = true };
    }
    loading::draw(
        font,
        unsafe { &BLOCK_TEX },
        save::progress() as usize,
        256,
        world::load_stage(),
        interrupts::vblank_count(),
    );
    draw_brightness_now();
    gpu::draw_sync();
    fb.swap();
}

/// Leave the memory-card screen after a world copy finishes.
#[optimize(size)]
pub(crate) fn clear_saving_screen() {
    unsafe { SAVING_SCREEN = false };
}

/// Draw the front-end mark from flat pixel runs instead of textured quads.
///
/// A scaled 8x8 atlas glyph is one large PS1 polygon. On silicon-accurate
/// rasterisation its two internal triangles do not necessarily choose the
/// same texel on their shared edge, which made narrow columns in the enlarged
/// `i` and `d` appear broken. Flat runs have no UV interpolation at all: every
/// source pixel becomes an exact screen-aligned square on emulator and console.
/// Eight-pixel cells, matching the original chunky BASIC mark.
///
/// These hand-audited rows deliberately replace the malformed lowercase `d`
/// in the legacy BASIC atlas as well as bypassing scaled-quad sampling. Bits
/// are left-to-right in 0x80..0x01.
fn mark_glyph(ch: u8) -> [u8; 8] {
    match ch {
        b'V' => [0xC3, 0xC3, 0xC3, 0xC3, 0xC3, 0x66, 0x3C, 0x00],
        b'o' => [0x00, 0x00, 0x3C, 0xC3, 0xC3, 0xC3, 0x3C, 0x00],
        b'X' => [0xC3, 0xC3, 0x66, 0x3C, 0x3C, 0x66, 0xC3, 0x00],
        b'i' => [0x18, 0x00, 0x38, 0x18, 0x18, 0x18, 0x3C, 0x00],
        b'd' => [0x03, 0x03, 0x03, 0x3F, 0xC3, 0xC3, 0xC3, 0x3F],
        b'e' => [0x00, 0x00, 0x3C, 0xC3, 0xFF, 0xC0, 0x3F, 0x00],
        b'D' => [0xFC, 0xC6, 0xC3, 0xC3, 0xC3, 0xC6, 0xFC, 0x00],
        b'E' => [0xFF, 0xC0, 0xC0, 0xFC, 0xC0, 0xC0, 0xFF, 0x00],
        b'L' => [0xC0, 0xC0, 0xC0, 0xC0, 0xC0, 0xC0, 0xFF, 0x00],
        b'U' => [0xC3, 0xC3, 0xC3, 0xC3, 0xC3, 0xC3, 0x7E, 0x00],
        b'P' => [0xFC, 0xC3, 0xC3, 0xFC, 0xC0, 0xC0, 0xC0, 0x00],
        b'S' => [0x3F, 0xC0, 0xC0, 0x3C, 0x03, 0x03, 0x7E, 0x00],
        _ => [0; 8],
    }
}

#[inline(never)]
#[optimize(size)]
fn draw_mark_text(x: i16, y: i16, text: &str, scale: i16, color: (u8, u8, u8)) {
    for (glyph_index, ch) in text.bytes().enumerate() {
        let rows = mark_glyph(ch);
        let mut row = 0usize;
        while row < rows.len() {
            let bits = rows[row];
            let mut column = 0i16;
            while column < 8 {
                if bits & (0x80 >> column) == 0 {
                    column += 1;
                    continue;
                }
                let start = column;
                while column < 8 && bits & (0x80 >> column) != 0 {
                    column += 1;
                }
                rect_now(
                    x + (glyph_index as i16 * 8 + start) * scale,
                    y + row as i16 * scale,
                    (column - start) * scale,
                    scale,
                    color.0,
                    color.1,
                    color.2,
                );
            }
            row += 1;
        }
    }
}

#[inline(never)]
#[optimize(size)]
fn spawn_player() -> Player {
    let (mut sx, mut sz) = unsafe { (RESPAWN_BX, RESPAWN_BZ) }; // bed if slept, else world spawn
                                                                // At the default spawn, search outward for open lowland (not a peak/ocean) so
                                                                // the first thing you see is a proper landscape, not a mountainside.
    let (wbx, wbz) = unsafe { (WORLD_BX, WORLD_BZ) };
    if sx == wbx && sz == wbz && !mode::flat() {
        // Biome-hunting captures may search wider, but stay inside the
        // boot-generated GRID (surface_y reads AIR beyond it).
        let rmax = if CAPTURE_BIOME >= 0 { 35 } else { 22 };
        let mut r: i32 = 0;
        'search: while r <= rmax {
            let mut dz: i32 = -r;
            while dz <= r {
                let mut dx: i32 = -r;
                while dx <= r {
                    if dx.abs().max(dz.abs()) == r {
                        let h = world::surface_y(wbx + dx, wbz + dz);
                        let biome_ok = CAPTURE_BIOME < 0
                            || world::biome_at(wbx + dx, wbz + dz, h) == CAPTURE_BIOME as u8;
                        // The surface must be actual GROUND: surface_y counts
                        // a tree canopy as the surface, and spawning there
                        // embeds the camera in leaves (see-through "void") and
                        // wedges the player -- the freeze-on-moving bug on
                        // regenerated worlds.
                        let top = world::get(wbx + dx, h - 1, wbz + dz);
                        let ground_ok = top == GRASS
                            || top == DIRT
                            || top == SAND
                            || top == SNOW
                            || top == STONE;
                        // ...and the two blocks of body room above must be
                        // clear (an overhanging canopy would embed the head).
                        let room_ok = world::get(wbx + dx, h, wbz + dz) == AIR
                            && world::get(wbx + dx, h + 1, wbz + dz) == AIR;
                        if (30..=40).contains(&h) && biome_ok && ground_ok && room_ok {
                            sx = wbx + dx;
                            sz = wbz + dz;
                            break 'search;
                        }
                    }
                    dx += 1;
                }
                dz += 1;
            }
            r += 1;
        }
        unsafe {
            RESPAWN_BX = sx;
            RESPAWN_BZ = sz;
        }
    }
    // The bed may be a long way from wherever you died, so the ring is still
    // centred there and this column has no terrain yet. Generate it before
    // asking it how tall it is.
    world::ensure_loaded(sx, sz);
    let h = world::surface_y(sx, sz);
    Player {
        x: block_to_world_x(sx) + BLOCK / 2,
        y: h * BLOCK, // feet on the ground surface
        z: block_to_world_z(sz) + BLOCK / 2,
        vy: 0,
        vy_frac: 0,
        x_frac: 0,
        z_frac: 0,
        yaw_frac: 0,
        pitch_frac: 0,
        yaw: 0,
        pitch: 0,
        on_ground: true,
        fly: false,
        health: MAX_HEALTH,
        fall_peak: h * BLOCK,
        air: MAX_AIR,
        burn: 0,
        hurt_cd: 0,
        last_hurt: 0,
        hazard_t: 0,
        regen_tick: 0,
        heal_frac: 0,
        food: MAX_FOOD,
        food_items: 0,
        exhaustion: 0,
        saturation: SPAWN_SATURATION,
        sprinting: false,
        sneaking: false,
        eff_speed: 0,
        eff_strength: 0,
        eff_regen: 0,
        eff_fire: 0,
        bob: 0,
        bob_amp: 0,
        hurt_tilt: 0,
        selected: DIRT,
        xp: 0,
        efficiency: 0,
        sharpness: 0,
        protection: 0,
        sprint_tap: 0,
        fly_tap: 0,
        attack_t: 0,
        sprint_latch: false,
        was_fwd: false,
    }
}

/// A random number for world timers (weather, crops, saplings, lightning).
static mut WORLD_RAND: u32 = 0x2545_F491;
fn world_rand() -> u32 {
    unsafe {
        WORLD_RAND = psx_fx::LcgRng::step(WORLD_RAND);
        WORLD_RAND >> 8
    }
}

/// Thunderstorm strength, 0 to 255: Java's thunder level, which carries the
/// rain level in it (weather.rs).
fn thunder_amount() -> i32 {
    if FORCE_TIME >= 0 {
        return 0;
    }
    weather::thunder()
}

/// Rain strength, 0 (clear) to 255 (full shower).
fn rain_amount() -> i32 {
    if FORCE_TIME >= 0 {
        return 0; // deterministic captures stay dry
    }
    weather::rain()
}

/// Java's Level.isRaining (the rain level above 0.2), what rain-dependent
/// rules read: wet farmland, doused fire, undead kept from burning.
fn is_raining() -> bool {
    FORCE_TIME < 0 && weather::raining()
}

/// Rain falling on a column: raining, and the column's biome gets rain, not
/// snow or nothing (Java's Level.isRainingAt, world::precipitation).
fn rain_falls_on(bx: i32, bz: i32) -> bool {
    is_raining() && world::precipitation(bx, bz) == world::PRECIP_RAIN
}

/// Java's Level.isThundering (the thunder level above 0.9).
fn is_thundering() -> bool {
    FORCE_TIME < 0 && weather::thundering()
}

/// Time of day, weather, terrain light and horizon colour for this frame.
///
/// Pulled out of the gameplay loop rather than left inline: the loop is one
/// enormous function and MIPS branches only reach +/-128KB, so every block that
/// can live behind a call has to.
#[inline(never)]
/// Time of day, rain, terrain light and sky colour from the world clock.
///
/// `day`, not a frame count: sleeping skips this forward, and the weather and
/// the sun are meant to move with it.
fn world_lighting(day: u32) -> (u32, i32, u8, (u8, u8, u8)) {
    #[cfg(feature = "save-lab")]
    unsafe {
        #[no_mangle]
        static mut VOXIDE_LAB_DAY: u32 = 0;
        static mut LAB_BED: bool = false;
        VOXIDE_LAB_DAY = day;
        if !LAB_BED {
            LAB_BED = true;
            RESPAWN_BX = WORLD_BX + 7;
            RESPAWN_BZ = WORLD_BZ - 5;
        }
    }
    let tod = if FORCE_TIME >= 0 {
        FORCE_TIME as u32
    } else {
        day % DAY_LEN
    };
    let rain = rain_amount();
    let thunder = thunder_amount();
    // Java's darkening: rain takes 5/16 off the sky's brightness and a
    // thunderstorm another 5/16, both following the shower's fade.
    let clear = day_light(tod, 0, 0);
    let mut light = day_light(tod, rain, thunder);
    let lf = light as i32 - NIGHT_LIGHT;
    let ld = 128 - NIGHT_LIGHT;
    let mut sky = (
        lerp_u8(SKY_NIGHT.0, SKY_DAY.0, lf, ld),
        lerp_u8(SKY_NIGHT.1, SKY_DAY.1, lf, ld),
        lerp_u8(SKY_NIGHT.2, SKY_DAY.2, lf, ld),
    );
    if rain > 0 {
        // Rain reads as OVERCAST, not as night. The old code dimmed twice
        // (light x0.7 AND sky x0.6), so a midday shower came out darker than
        // real dusk. Scale the cloud deck by the TIME OF DAY, not by `light`:
        // `light` already carries the rain dimming (which belongs on the
        // terrain), while an overcast deck stays bright at noon. The deck
        // then blends in over the ramp, so cloud cover rolls in.
        let d = clear as i32;
        sky = (
            lerp_u8(sky.0 as i32, (OVERCAST.0 * d / 128) as i32, rain, 255),
            lerp_u8(sky.1 as i32, (OVERCAST.1 * d / 128) as i32, rain, 255),
            lerp_u8(sky.2 as i32, (OVERCAST.2 * d / 128) as i32, rain, 255),
        );
    }
    if thunder > 0 {
        // Java's storm sky: three quarters of the way to a fifth of its own
        // grey (its sky colour under thunder).
        let g = (sky.0 as i32 * 30 + sky.1 as i32 * 59 + sky.2 as i32 * 11) / 500;
        let k = thunder * 3 / 4;
        sky = (
            lerp_u8(sky.0 as i32, g, k, 255),
            lerp_u8(sky.1 as i32, g, k, 255),
            lerp_u8(sky.2 as i32, g, k, 255),
        );
    }
    sky = apply_sunset(sky, tod, rain > 128);
    // A lightning flash. Java blends the sky 45% toward (0.8, 0.8, 1.0)
    // while skyFlashTime is up (Level.getSkyColor), and lights the world as
    // full daylight (LightTexture takes a sky brightness of 1), which the
    // wiki puts as "slightly greater than full daylight". Where no sky light
    // reaches, underground, the flash fades with the cave amount.
    let f = weather::flash();
    if f > 0 {
        sky = (
            lerp_u8(sky.0 as i32, 204, f, 255),
            lerp_u8(sky.1 as i32, 204, f, 255),
            lerp_u8(sky.2 as i32, 255, f, 255),
        );
        if weather::flashing() {
            let open = 255 - unsafe { CAVE } as i32;
            light = (light as i32 + (128 - light as i32) * open / 255) as u8;
        }
    }
    // The Inferno has no sky: it is a closed cavern lit by its own lava and
    // lumistone. Java fogs it dark red, and without this the roof reads as an
    // overcast afternoon.
    if world::dimension() == world::DIM_INFERNO {
        sky = INFERNO_FOG;
        light = INFERNO_LIGHT;
    } else if world::dimension() == world::DIM_VOID {
        sky = VOID_FOG;
        light = VOID_LIGHT;
    }
    unsafe {
        NIGHT_BIAS = (128 - clear as i32).clamp(0, 90) as u8;
        SUN_WARMTH = sunset_warmth(tod, rain > 128).clamp(0, 255) as u8;
    }
    (tod, rain, light, sky)
}

/// Start a potion's effect. Java refreshes the timer rather than stacking, so
/// drinking a second speed potion just tops it back up.
fn drink_potion(player: &mut Player, kind: u8) {
    match kind {
        POTION_SPEED => player.eff_speed = POTION_TIME,
        POTION_STRENGTH => player.eff_strength = POTION_TIME,
        POTION_REGEN => player.eff_regen = POTION_REGEN_TIME,
        POTION_FIRE => player.eff_fire = POTION_TIME,
        _ => {} // awkward: no effect, exactly as in Java
    }
}

/// Which enchant the table would grant next: 1 efficiency, 2 sharpness,
/// 3 protection, 0 when all three are maxed. Round-robin so the levels spread
/// instead of pouring into whichever one the player asks for first.
fn enchant_next(p: &Player) -> u8 {
    let (e, s, pr) = (p.efficiency, p.sharpness, p.protection);
    if e <= s && e <= pr && e < MAX_EFFICIENCY {
        1
    } else if s <= pr && s < MAX_EFFICIENCY {
        2
    } else if pr < MAX_EFFICIENCY {
        3
    } else {
        0
    }
}

/// One frame of a save in progress (save.rs writes a card frame a game frame
/// so the menu keeps drawing). The menu takes no new presses until it ends,
/// so it cannot be closed, or a load started, under a half-written card.
#[inline(never)]
#[optimize(size)]
fn save_step(pad: &mut ButtonState, previous: ButtonState) {
    *pad = menu_tree::during_save(previous);
    if let Some(o) = save::pump() {
        unsafe {
            SAVING_SCREEN = false;
            if matches!(o, save::Outcome::Saved) {
                if let Some(slot) = save::current_slot() {
                    worldlist::note_world(slot);
                }
                WORLD_DIRTY = false;
            }
            OPT_MSG = match &o {
                save::Outcome::Saved => "SAVED",
                save::Outcome::DemoSaved => "DEMO SAVED",
                save::Outcome::NeedFormat => "BLANK CARD: SAVE AGAIN TO FORMAT",
                save::Outcome::NoCard => "NO MEMORY CARD IN SLOT 1",
                save::Outcome::CardChanged => CARD_CHANGED,
                save::Outcome::Full => "MEMORY CARD FULL",
                save::Outcome::WrongCard => "WRONG CARD FOR THIS WORLD",
                save::Outcome::Removed => "CARD REMOVED - NOT SAVED",
                save::Outcome::Failed => "SAVE FAILED - CHECK THE CARD",
            };
        }
        menus::quit_after(&o);
    }
}

/// Let the frame the gameplay loop still has in flight finish rasterising before a loading screen
/// draws. The loading screen repaints only what changes after its first two frames, so a frame
/// still being drawn into the same buffer would show through it.
#[inline(never)]
#[optimize(size)] // a load, not a gameplay frame: its bytes are worth more than its cycles
fn settle_gpu() {
    screen::Screen::resume();
}

fn immediate_text(font: &FontAtlas, y: i16, line: &str, color: (u8, u8, u8)) {
    let x = (SCREEN_W as i16 - line.len() as i16 * 8) / 2;
    text_now(font, x, y, line, color);
}

#[inline(never)]
#[optimize(size)]
pub(crate) fn push_bytes(buf: &mut [u8], at: &mut usize, bytes: &[u8]) {
    let mut i = 0;
    while i < bytes.len() {
        unsafe {
            *buf.get_unchecked_mut(*at) = *bytes.get_unchecked(i);
        }
        *at += 1;
        i += 1;
    }
}

#[inline(never)]
#[optimize(size)]
pub(crate) fn push_i32(buf: &mut [u8], at: &mut usize, v: i32) {
    let mut digits = [0u8; psx_math::fmt::I32_DEC_MAX];
    let bytes = psx_math::fmt::i32_dec(&mut digits, v).as_bytes();
    push_bytes(buf, at, bytes);
}

/// Pick one or more loaded chunks with edits to reset, then confirm them.
/// Loaded chunks are the 5x5 ring around the player; the list shows the ones
/// holding edits in grid order with the player's chunk preselected. Square
/// marks chunks, Cross confirms the marked chunks (or the highlighted one when
/// none are marked), and Circle goes back to the list or the menu.
#[inline(never)]
#[optimize(size)]
fn reset_chunk_select(
    player: &mut Player,
    font: &FontAtlas,
    fb: &mut screen::Screen,
) -> bool {
    settle_gpu();
    let dim = world::dimension();
    let pcx = world_to_block_x(player.x) >> 4;
    let pcz = world_to_block_z(player.z) >> 4;
    let half = world::GRID / 2;
    const LIST_MAX: usize = (world::GRID * world::GRID) as usize;
    let mut list: [(i32, i32, usize); LIST_MAX] = [(0, 0, 0); LIST_MAX];
    let mut n = 0usize;
    let mut cur_idx = usize::MAX;
    let mut dz = -half;
    while dz <= half {
        let mut dx = -half;
        while dx <= half {
            let cx = pcx + dx;
            let cz = pcz + dz;
            if world::column_loaded(cx * 16, cz * 16) && n < LIST_MAX {
                let count = unsafe { EDITS.count_chunk(dim, cx, cz) };
                if count > 0 {
                    if cx == pcx && cz == pcz {
                        cur_idx = n;
                    }
                    unsafe { *list.get_unchecked_mut(n) = (cx, cz, count) };
                    n += 1;
                }
            }
            dx += 1;
        }
        dz += 1;
    }
    if n == 0 {
        unsafe { OPT_MSG = "NO EDITS IN LOADED CHUNKS" };
        sfx::blip();
        return false;
    }
    const ROWS: usize = 12;
    let mut sel = if cur_idx < n { cur_idx } else { 0 };
    let mut top = if sel >= ROWS { sel + 1 - ROWS } else { 0 };
    let mut confirm = false;
    let mut mask: u32 = 0;
    let mut prev = poll_pad().buttons;
    let mut row_buf = [0u8; 64];
    loop {
        sfx::tick();
        music::tick();
        let pad = poll_pad().buttons;
        let (sel_cx, sel_cz, _) = unsafe { *list.get_unchecked(sel) };
        let sel_protected = unsafe { EDITS.is_protected(dim, sel_cx, sel_cz) };
        if confirm {
            if pad.pressed_since(prev, button::CIRCLE) {
                confirm = false;
                sfx::blip();
            } else if pad.pressed_since(prev, button::CROSS) {
                let chosen = if mask != 0 { mask } else { 1u32 << sel };
                sfx::confirm();
                reset_chunks_now(player, fb, font, dim, &list, n, chosen);
                return true;
            }
        } else if pad.pressed_since(prev, button::CIRCLE) {
            sfx::blip();
            return false;
        } else if pad.pressed_since(prev, button::UP) {
            sel = if sel == 0 { n - 1 } else { sel - 1 };
            sfx::blip();
        } else if pad.pressed_since(prev, button::DOWN) {
            sel = (sel + 1) % n;
            sfx::blip();
        } else if pad.pressed_since(prev, button::TRIANGLE) {
            unsafe { EDITS.set_protected(dim, sel_cx, sel_cz, !sel_protected) };
            mask &= !(1u32 << sel);
            sfx::blip();
        } else if pad.pressed_since(prev, button::SQUARE) {
            if !sel_protected {
                mask ^= 1u32 << sel;
            }
            sfx::blip();
        } else if pad.pressed_since(prev, button::CROSS) {
            if !sel_protected {
                confirm = true;
            }
            sfx::blip();
        }
        prev = pad;
        if sel < top {
            top = sel;
        } else if sel >= top + ROWS {
            top = sel + 1 - ROWS;
        }

        let white = (0xF0, 0xF0, 0xF0);
        let grey = (0x90, 0x90, 0x98);
        let amber = (0xFF, 0xD0, 0x60);
        gpu::draw_rect_flat(0, 0, screen_w() as u16, 240, 0x18, 0x14, 0x10);
        if confirm {
            let chosen = if mask != 0 { mask } else { 1u32 << sel };
            let mut count = 0u32;
            let mut edits = 0usize;
            let (mut scx, mut scz) = (0i32, 0i32);
            let mut k = 0usize;
            while k < n {
                if chosen & (1u32 << k) != 0 {
                    let (x, z, c) = unsafe { *list.get_unchecked(k) };
                    scx = x;
                    scz = z;
                    count += 1;
                    edits += c;
                }
                k += 1;
            }
            let single = count == 1;
            let mut ln = 0usize;
            if single {
                push_bytes(&mut row_buf, &mut ln, b"RESET CHUNK ");
                push_i32(&mut row_buf, &mut ln, scx);
                push_bytes(&mut row_buf, &mut ln, b",");
                push_i32(&mut row_buf, &mut ln, scz);
                push_bytes(&mut row_buf, &mut ln, b"?");
            } else {
                push_bytes(&mut row_buf, &mut ln, b"RESET ");
                push_i32(&mut row_buf, &mut ln, count as i32);
                push_bytes(&mut row_buf, &mut ln, b" CHUNKS?");
            }
            let title = unsafe {
                core::str::from_utf8_unchecked(core::slice::from_raw_parts(row_buf.as_ptr(), ln))
            };
            let tx = (SCREEN_W as i16 - ln as i16 * 8) / 2;
            text_now(font, tx, 48, title, white);
            if single {
                immediate_text(font, 80, "Builds and mining in this", grey);
                immediate_text(font, 92, "16 X 16 chunk will be erased.", grey);
            } else {
                immediate_text(font, 80, "Builds and mining in these", grey);
                immediate_text(font, 92, "chunks will be erased.", grey);
            }
            let mut fn_ = 0usize;
            push_bytes(&mut row_buf, &mut fn_, b"EDITS FREED: ");
            push_i32(&mut row_buf, &mut fn_, edits as i32);
            let freed = unsafe {
                core::str::from_utf8_unchecked(core::slice::from_raw_parts(row_buf.as_ptr(), fn_))
            };
            immediate_text(font, 108, freed, white);
            immediate_text(font, 128, "THIS CANNOT BE UNDONE.", amber);
            immediate_text(
                font,
                190,
                if single { "X: RESET CHUNK" } else { "X: RESET CHUNKS" },
                white,
            );
            immediate_text(font, 202, "O: BACK", white);
        } else {
            immediate_text(font, 12, "RESET CHUNK", white);
            immediate_text(font, 26, "LOADED CHUNKS WITH EDITS", grey);
            let mut i = 0usize;
            while i < ROWS && top + i < n {
                let idx = top + i;
                let y = 44 + i as i16 * 12;
                let (cx, cz, count) = unsafe { *list.get_unchecked(idx) };
                if idx == sel {
                    rect_now(24, y - 2, 272, 11, 0x40, 0x70, 0xE0);
                }
                let mut ln = 0usize;
                let prefix: &[u8] = if unsafe { EDITS.is_protected(dim, cx, cz) } {
                    b"[P] "
                } else if mask & (1u32 << idx) != 0 {
                    b"[X] "
                } else {
                    b"[ ] "
                };
                push_bytes(&mut row_buf, &mut ln, prefix);
                push_bytes(&mut row_buf, &mut ln, b"CHUNK ");
                push_i32(&mut row_buf, &mut ln, cx);
                push_bytes(&mut row_buf, &mut ln, b",");
                push_i32(&mut row_buf, &mut ln, cz);
                if cx == pcx && cz == pcz {
                    push_bytes(&mut row_buf, &mut ln, b" HERE");
                }
                push_bytes(&mut row_buf, &mut ln, b"  ");
                push_i32(&mut row_buf, &mut ln, count as i32);
                push_bytes(&mut row_buf, &mut ln, b" EDITS");
                let row = unsafe {
                    core::str::from_utf8_unchecked(core::slice::from_raw_parts(
                        row_buf.as_ptr(),
                        ln,
                    ))
                };
                text_now(font, 28, y, row, if idx == sel { white } else { grey });
                i += 1;
            }
            if mask != 0 {
                let marked = mask.count_ones() as i32;
                let mut ln = 0usize;
                push_bytes(&mut row_buf, &mut ln, b"MARKED: ");
                push_i32(&mut row_buf, &mut ln, marked);
                let label = unsafe {
                    core::str::from_utf8_unchecked(core::slice::from_raw_parts(
                        row_buf.as_ptr(),
                        ln,
                    ))
                };
                let lx = (SCREEN_W as i16 - ln as i16 * 8) / 2;
                text_now(font, lx, 188, label, amber);
            } else if n > ROWS {
                immediate_text(font, 188, "UP/DOWN: SCROLL", grey);
            }
            immediate_text(font, 204, "[]:MARK X:RESET /\\:PROTECT O:BACK", white);
        }
        draw_brightness_now();
        gpu::draw_sync();
        fb.swap();
    }
}

/// Remove chests and furnaces standing in the chunk being reset, returning
/// their contents to the player like breaking them would.
fn remove_chunk_containers(dim: u8, cx: i32, cz: i32) {
    let mut i = 0;
    while i < MAX_CHESTS {
        let hit = unsafe {
            CHEST_USED[i]
                && CHEST_D[i] == dim
                && CHEST_X[i] >> 4 == cx
                && CHEST_Z[i] >> 4 == cz
        };
        if hit {
            let (x, y, z) = unsafe { (CHEST_X[i], CHEST_Y[i], CHEST_Z[i]) };
            chest_remove(x, y, z);
        }
        i += 1;
    }
    let mut i = 0;
    while i < MAX_FURNACES {
        let hit = unsafe {
            FURN_USED[i]
                && FURN_D[i] == dim
                && FURN_X[i] >> 4 == cx
                && FURN_Z[i] >> 4 == cz
        };
        if hit {
            let (x, y, z) = unsafe { (FURN_X[i], FURN_Y[i], FURN_Z[i]) };
            furn_remove(x, y, z);
        }
        i += 1;
    }
}

/// Drop every edit in the masked chunks and rebuild the world from the seed,
/// keeping edits everywhere else.
#[inline(never)]
#[optimize(size)]
fn reset_chunks_now(
    player: &mut Player,
    fb: &mut screen::Screen,
    font: &FontAtlas,
    dim: u8,
    list: &[(i32, i32, usize)],
    n: usize,
    mask: u32,
) {
    let bx = world_to_block_x(player.x);
    let bz = world_to_block_z(player.z);
    let mut chunks = 0usize;
    let mut i = 0usize;
    while i < n {
        if mask & (1u32 << i) != 0 {
            let (cx, cz, _) = unsafe { *list.get_unchecked(i) };
            if !unsafe { EDITS.is_protected(dim, cx, cz) } {
                unsafe {
                    EDITS.for_chunk(dim, cx, cz, |_, _, _, b| {
                        if bstate::is_sign(b) {
                            sign::free_slot(bstate::sign_slot(b));
                        }
                    });
                }
                if unsafe { EDITS.clear_chunk(dim, cx, cz) } > 0 {
                    remove_chunk_containers(dim, cx, cz);
                    chunks += 1;
                }
            }
        }
        i += 1;
    }
    if chunks == 0 {
        return;
    }
    settle_gpu();
    music::jukebox_stop();
    mob::reset();
    clear_world_entities();
    torch_forget();
    loading::set_kind(loading::Kind::Reset);
    present_loading(fb, font, 0, 1);
    world::reload(dim, world::seed_extra(), bx, bz, |done, total| {
        draw_loading(fb, font, done, total)
    });
    finish_loading(fb, font);
    unsafe { redstone::reset() };
    // world::reload replays the edit log into every generated chunk already
    // (publish_chunk -> replay_edits); applying it again here just re-ran the
    // raw sets and remeshed the whole loading ring a second time.
    regrow_from_edits();
    torch_forget();
    unsafe {
        EDITS.for_each(|d, x, y, z, b| {
            if kind_of(b) == TORCH {
                torch_note(x, y, z, d);
            }
        });
    }
    world::recenter(bx, bz);
    unstuck_player(player);
    player.vy = 0;
    player.fall_peak = player.y;
    unsafe {
        EQUIP_MSG = if chunks > 1 { "CHUNKS RESET" } else { "CHUNK RESET" };
        EQUIP_T = 100;
    }
}

/// Rebuild the live world from an already-parsed save payload (card load or
/// demo snapshot restore): reload the ring on the seed, restore clocks,
/// weather, containers/edits already parsed into the globals, and recentre.
#[inline(never)]
#[optimize(size)]
fn restore_world_state(
    player: &mut Player,
    day: &mut u32,
    fb: &mut screen::Screen,
    font: &FontAtlas,
    dim: u8,
    meta: &save::WorldMeta,
) {
    if !legacy::loading() {
        legacy::reset();
    }
    mode::apply_flags(meta.flags);
    player.fly = false;
    player.fly_tap = 0;
    // Transient player fields not in the VOXS snapshot: deterministic cold
    // values for both recording start and playback.
    player.pitch = 0;
    player.pitch_frac = 0;
    player.yaw_frac = 0;
    player.x_frac = 0;
    player.z_frac = 0;
    player.vy = 0;
    player.vy_frac = 0;
    player.on_ground = true;
    player.fall_peak = player.y;
    player.air = MAX_AIR;
    player.burn = 0;
    player.hurt_cd = 0;
    player.last_hurt = 0;
    player.hazard_t = 0;
    player.regen_tick = 0;
    player.heal_frac = 0;
    player.sprinting = false;
    player.sneaking = false;
    player.sprint_latch = false;
    player.was_fwd = false;
    player.sprint_tap = 0;
    player.attack_t = 0;
    player.bob = 0;
    player.bob_amp = 0;
    player.hurt_tilt = 0;
    player.eff_speed = 0;
    player.eff_strength = 0;
    player.eff_regen = 0;
    player.eff_fire = 0;
    let (bx, bz) = (world_to_block_x(player.x), world_to_block_z(player.z));
    mob::reset();
    clear_world_entities();
    world::reload(dim, meta.seed, bx, bz, |done, total| {
        draw_loading(fb, font, done, total)
    });
    finish_loading(fb, font);
    let (wbx, wbz) = if SPAWN_GREEN {
        world::pick_spawn(SPAWN_BX, SPAWN_BZ)
    } else {
        (SPAWN_BX, SPAWN_BZ)
    };
    let (rx, rz) = meta.respawn.unwrap_or((wbx, wbz));
    unsafe {
        WORLD_BX = wbx;
        WORLD_BZ = wbz;
        RESPAWN_BX = rx;
        RESPAWN_BZ = rz;
    }
    *day = meta.day;
    weather::restore(meta.weather);
    regrow_from_edits();
    world::recenter(bx, bz);
    if dim == world::DIM_VOID {
        build_return_portal(0, world::surface_y(0, 0), 0);
    } else if dim == world::DIM_INFERNO {
        let by = world_to_block_y(player.y);
        if !portal_near(bx, by, bz) {
            build_return_portal(bx, by, bz);
        }
    }
    mob::settle_dragon(dim == world::DIM_VOID, player.x, player.z);
    clear_last_death();
    unsafe {
        SNEAK_LATCH = false;
        WORLD_DIRTY = false;
    }
    unstuck_player(player);
    player.vy = 0;
    player.fall_peak = player.y;
}

/// Load the card save and put the world in the state it describes: the
/// dimension it was saved in (a loading screen when that differs from this
/// one), then its edits, raw-set with the touched chunks remeshed, then the
/// streaming ring recentred on the player, who may have landed in a
/// different chunk. An error leaves the game running.
#[inline(never)]
#[optimize(size)] // a load, not a gameplay frame: its bytes are worth more than its cycles
fn load_game(
    player: &mut Player,
    day: &mut u32,
    fb: &mut screen::Screen,
    font: &FontAtlas,
    slot: u8,
) -> Result<(), save::LoadError> {
    settle_gpu();
    music::jukebox_stop();
    loading::set_kind(loading::Kind::Load);
    present_loading(fb, font, 0, 1);
    let mut failure = save::LoadError::Missing;
    let Some((dim, meta)) = save::load(player, &mut failure, slot) else {
        return Err(failure);
    };
    restore_world_state(player, day, fb, font, dim, &meta);
    worldlist::note_world(slot);
    Ok(())
}

/// Switch the chunk ring to `dim` around (bx, bz) behind the loading bar,
/// for portals and loads alike.
#[inline(never)]
#[optimize(size)] // a load, not a gameplay frame: its bytes are worth more than its cycles
fn enter_dimension(dim: u8, bx: i32, bz: i32, fb: &mut screen::Screen, font: &FontAtlas) {
    settle_gpu();
    music::jukebox_stop();
    vehicle::leave(); // it stays behind in its own dimension
    loading::set_kind(match dim {
        world::DIM_INFERNO => loading::Kind::Inferno,
        world::DIM_VOID => loading::Kind::Void,
        _ => loading::Kind::Overworld,
    });
    present_loading(fb, font, 0, 1);
    world::set_dimension(dim, bx, bz, |done, total| {
        draw_loading(fb, font, done, total)
    });
    finish_loading(fb, font);
}

/// Sim ticks since the world opened: the one game clock (see units.rs).
/// Advanced only by world_tick; animations read it instead of a frame count.
static mut SIM_TICK: u32 = 0;
/// A versioned, initialized block the journey locates in the exact PS-X EXE.
/// Layout (version 3, 88 bytes): magic, version, byte length, sim tick, live
/// TNT, block edits, pending blasts, player health and completed block blasts,
/// then what the shaped blocks and the bow report, as cell ids (bstate.rs):
///   9 the cell the player last placed, 10 its second cell (a door's upper
///   half, a bed's head; 0 for one cell), 11 the cell last used (a door or a
///   lever), after the use; 12 redstone emitters registered; 13 the bow's draw
///   in sim ticks; 14 player arrows in flight; 15 arrows in the pack; 16 how
///   dark the sleep fade is (0..4); 17 the power of the dust under the
///   crosshair (0..15); 18 doors, pistons and TNT redstone has worked; 19 the
///   world clock in sim ticks (the day, DAY_LEN to a turn); 20 the camera
///   yaw (0..4095, 4096 to the turn); 21 the camera pitch (signed, 1024 is 90
///   degrees down), so a journey turns until the view is where it wants it
///   instead of for a number of ticks, whatever the frame pacing.
/// It only mirrors gameplay state.
psx_telemetry::receipts! {
#[used]
#[no_mangle]
pub static mut VOXIDE_GATE_STATE: [u32; 23] = [
    u32::from_le_bytes(*b"VOXG"),
    3,
    92,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];
static mut GATE_LAST_PICK_BY: i32 = -1;
static mut GATE_DESCENTS: u32 = 0;

/// What is under the crosshair, for the gate (once a frame).
#[optimize(size)]
#[inline(never)]
fn gate_probe(pick: &Pick) {
    unsafe {
        VOXIDE_GATE_STATE[17] = if pick.hit {
            redstone::wire_power(pick.bx, pick.by, pick.bz) as u32
        } else {
            0
        };
        let by = if pick.hit { pick.by } else { -1 };
        if by >= 0 {
            if GATE_LAST_PICK_BY >= 0 && by < GATE_LAST_PICK_BY {
                GATE_DESCENTS += 1;
            }
            GATE_LAST_PICK_BY = by;
        }
        VOXIDE_GATE_STATE[22] = GATE_DESCENTS;
    }
}

#[optimize(size)]
#[inline(never)]
fn gate_snapshot(player: &Player) {
    unsafe {
        VOXIDE_GATE_STATE[3] = SIM_TICK;
        VOXIDE_GATE_STATE[4] = tnt::live_count();

        VOXIDE_GATE_STATE[5] = edit_count() as u32;
        VOXIDE_GATE_STATE[6] = world::blasts_pending() as u32;
        VOXIDE_GATE_STATE[7] = player.health as u32;
        VOXIDE_GATE_STATE[8] = world::blasts_completed();
        let (placed, second, used) = blocks::last();
        VOXIDE_GATE_STATE[9] = placed as u32;
        VOXIDE_GATE_STATE[10] = second as u32;
        VOXIDE_GATE_STATE[11] = used as u32;
        VOXIDE_GATE_STATE[12] = redstone::emitters() as u32;
        VOXIDE_GATE_STATE[13] = bow::held_ticks();
        VOXIDE_GATE_STATE[14] = mob::player_arrows() as u32;
        VOXIDE_GATE_STATE[15] = inv_count(ARROW) as u32;
        VOXIDE_GATE_STATE[16] = sleep::darkness() as u32;
        VOXIDE_GATE_STATE[18] = redstone::worked();
        VOXIDE_GATE_STATE[20] = player.yaw as u32;
        VOXIDE_GATE_STATE[21] = player.pitch as i32 as u32;
        // The torch lab has no TNT, no arrows and no redstone: these words say its stage, whether
        // the world has settled, and the cycle probes.
        #[cfg(feature = "torch-lab")]
        {
            torchlab::publish(&mut *core::ptr::addr_of_mut!(VOXIDE_GATE_STATE));
            VOXIDE_GATE_STATE[4] = torchlab::gate_word();
        }
    }
}
}
/// Frames that took longer than this are not caught up in full: a portal's
/// loading screen should not fast-forward the world. Half a second covers the
/// longest in-game hitch measured (a TNT blast's remesh, 21 vblanks), which the
/// old cap of 4 turned into 17 lost ticks of game time.
const MAX_CATCHUP: u32 = ms(500) as u32;
/// A redstone tick is two game ticks, 0.1 s: a torch re-reads its block once
/// a tick (redstone.rs).
const REDSTONE_PERIOD: u32 = units::java_ticks(2) as u32;
/// Fluids step every 5 game ticks, 0.25 s: Java's water rate (minecraft.wiki
/// /w/Water#Spreading). Lava steps every 6th of these, Java's 30 ticks, or
/// every 2nd in the Inferno, the Nether's 10 (world::fluid_tick). Budgeted:
/// only cells a player edit woke.
const FLUID_PERIOD: u32 = units::java_ticks(5) as u32;

/// Advance the world's own timers `n` sim ticks: furnaces, the portal dwell,
/// TNT fuses, crops, saplings, redstone, fluids, particles and item drops.
/// True when the player has stood in portal sheet long enough to travel. A
/// call rather than a loop in main: the gameplay loop is one enormous function
/// (see update_player).
#[inline(never)]
fn world_tick(player: &mut Player, dwell: &mut u16, n: u32) -> bool {
    telemetry::stage_begin(telemetry::stage::GAME_LOGIC);
    // A blast in progress, or primed TNT waiting for the queue, is what the
    // player is watching: the frame spends nearly all its spare time on it.
    slack::set_urgent(world::blast_busy() || tnt::pending_count() > 0);
    slack::set_backlog(
        world::blasts_pending() as u32 + tnt::pending_count() + world::chain_remesh_waiting(),
    );
    slack::frame_begin(); // this frame's spare time, for blasts and flames
    let mut travel = false;
    let mut w = 0;
    while w < n {
        let t = unsafe { SIM_TICK };
        furn_tick(); // furnaces smelt whether or not a menu is open
        travel |= portal_tick(player, dwell);
        unsafe { tnt::PLAYER_POS = (player.x, player.y, player.z) };
        telemetry::stage_begin(39);
        tnt::tick(); // primed TNT: fall, burn the fuse, explode on zero
        telemetry::stage_end(39);
        // The explosion in flight, as far as the frame has time for (once a
        // frame: a catch-up frame's later ticks add nothing).
        if w == 0 {
            world::blast_tick();
            slack::job_done();
        }
        telemetry::stage_begin(41);
        world::fire_tick(); // flames age, spread and burn
        telemetry::stage_end(41);
        apply_blast_kick(player);
        crop_tick(); // age planted crops; ripen the mature ones
        sap_tick(); // grow planted saplings into trees
        world::grass_tick(); // dirt next to grass slowly turns to grass
        weather::tick();
        weather::lightning_tick(player);
        if t % REDSTONE_PERIOD == 0 {
            redstone::tick(); // free until something redstone was disturbed
        }
        if t % FLUID_PERIOD == 0 {
            world::fluid_tick(); // budgeted: only cells woken by a player edit
        }
        tick_particles();
        tick_drops(player);
        unsafe { SIM_TICK = t.wrapping_add(1) };
        psx_telemetry::receipts! { gate_snapshot(player); }
        w += 1;
    }
    telemetry::stage_end(telemetry::stage::GAME_LOGIC);
    travel
}

/// Standing in portal sheet for long enough swaps dimensions. The world side is
/// a generator switch over the same chunk ring (world::set_dimension); this side
/// owns moving the player and giving them somewhere to stand.
/// True when the player has stood in portal sheet long enough to travel.
#[inline(never)]
#[optimize(size)]
fn portal_tick(player: &Player, dwell: &mut u16) -> bool {
    let bx = world_to_block_x(player.x);
    let bz = world_to_block_z(player.z);
    let inside = is_portal(get_block_i32(bx, world_to_block_y(player.y + 8), bz))
        || is_portal(get_block_i32(
            bx,
            world_to_block_y(player.y + PLAYER_HEIGHT / 2),
            bz,
        ));
    if !inside {
        *dwell = 0;
        return false;
    }
    // You ARRIVE standing in the return portal, so without this you bounce
    // straight back and ping-pong between dimensions forever. Java does the
    // same: immune until you step out of the sheet.
    if *dwell == PORTAL_IMMUNE {
        return false;
    }
    *dwell += 1;
    if *dwell < PORTAL_DWELL {
        return false;
    }
    *dwell = PORTAL_IMMUNE;
    true
}

/// Do the crossing. Separate from the dwell check because regenerating the ring
/// needs the framebuffer and font for a loading screen.
#[inline(never)]
#[optimize(size)] // a load, not a gameplay frame: its bytes are worth more than its cycles
fn portal_travel(player: &mut Player, day: u32, fb: &mut screen::Screen, font: &FontAtlas) {
    let bx = world_to_block_x(player.x);
    let bz = world_to_block_z(player.z);
    // Which sheet you are standing in decides where you go; from anywhere but
    // the overworld, any portal is the way home.
    let sheet = {
        let a = get_block_i32(bx, world_to_block_y(player.y + 8), bz);
        if is_portal(a) {
            a
        } else {
            get_block_i32(bx, world_to_block_y(player.y + PLAYER_HEIGHT / 2), bz)
        }
    };
    let here = world::dimension();
    // Auto-protect the chunk the portal you are leaving from lives in; a
    // chunk holding a portal is easy to reset by accident and strands the
    // player. Triangle in RESET CHUNK still clears it.
    let _ = unsafe { EDITS.set_protected(here, bx >> 4, bz >> 4, true) };
    let to = if here != world::DIM_OVERWORLD {
        world::DIM_OVERWORLD
    } else if sheet == VOID_PORTAL {
        world::DIM_VOID
    } else {
        world::DIM_INFERNO
    };
    travel_to(player, to, day, fb, font);
}

/// Cross to dimension `to` from wherever the player stands, as a portal
/// does: the ring regenerated behind a loading screen, the player on the
/// ground at the scaled position, a return portal built there.
#[inline(never)]
#[optimize(size)] // a load, not a gameplay frame: its bytes are worth more than its cycles
fn travel_to(player: &mut Player, to: u8, day: u32, fb: &mut screen::Screen, font: &FontAtlas) {
    let bx = world_to_block_x(player.x);
    let bz = world_to_block_z(player.z);
    let here = world::dimension();
    // Java's 8:1 scaling: the Inferno is eight times smaller, so a long
    // overworld haul is a short walk down there and back. The End always drops
    // you on its island, near the origin, whatever you came from.
    let (nx, nz) = if to == world::DIM_VOID {
        (0, 0)
    } else if to == world::DIM_INFERNO {
        (bx / 8, bz / 8)
    } else if here == world::DIM_VOID {
        (bx, bz) // the End has no scaling to undo
    } else {
        (bx * 8, bz * 8)
    };
    let (nx, nz) = if to == world::DIM_OVERWORLD {
        regions::keep_inside(nx, nz)
    } else {
        (nx, nz)
    };
    if !regions::leave_for(player, to, false, day, fb, font) {
        return;
    }
    // The mobs belong to the dimension being left; tamed wolves are parked
    // there and come back when you do.
    mob::leave_dimension();
    clear_world_entities();
    enter_dimension(to, nx, nz, fb, font);
    // The regenerated ring starts from terrain; put the edit log back over it
    // so whatever the player built at the destination (the linked portal you
    // came back to included) survives, as a load does.
    save::apply_edits();
    // Land on solid ground, and carve out a return portal so you are never
    // stranded: Java builds one for you too.
    let sy = world::surface_y(nx, nz);
    build_return_portal(nx, sy, nz);
    player.x = block_to_world_x(nx) + BLOCK / 2;
    player.z = block_to_world_z(nz) + BLOCK / 2;
    player.y = sy * BLOCK;
    unstuck_player(player);
    player.vy = 0;
    player.fall_peak = player.y;
    unsafe { SNEAK_LATCH = false };
    mob::settle_dragon(to == world::DIM_VOID, player.x, player.z);
    sfx::splash();
    regions::arrived(player, day, fb, font);
}

/// Obsidian frame + sheet at the arrival point, with the ground under it made
/// solid. Without this you can arrive inside a lava sea or in mid-air.
///
/// Its blocks go in the edit log, like blocks the player placed: raw-set
/// alone, the portal was not in the save and vanished when its chunk
/// regenerated, which left no way home from the Inferno. Only real changes
/// are logged, so an arrival costs only the portal and walk-in cells; the
/// surrounding terrain is left alone instead of carving an arrival pocket.
#[inline(never)]
#[optimize(size)] // a load, not a gameplay frame: its bytes are worth more than its cycles
fn build_return_portal(bx: i32, by: i32, bz: i32) {
    let put = |x: i32, y: i32, z: i32, b: u8, always: bool| {
        if always || get_block_i32(x, y, z) != b {
            world::set_raw_pub(x, y, z, b);
            record_edit(x, y, z, b);
        }
    };
    let mut dx = -2i32;
    while dx <= 3 {
        let mut dz = -2i32;
        while dz <= 2 {
            put(bx + dx, by - 1, bz + dz, OBSIDIAN, false); // standing pad
            let walk_in = (0..=1).contains(&dx) && dz != 0;
            if walk_in {
                let mut h = 0;
                while h < 3 {
                    put(bx + dx, by + h, bz + dz, AIR, true);
                    h += 1;
                }
            }
            dz += 1;
        }
        dx += 1;
    }
    // 2x3 frame along X, sheet inside.
    let mut w = -1i32;
    while w <= 2 {
        put(bx + w, by + 3, bz, OBSIDIAN, false);
        w += 1;
    }
    let mut h = 0i32;
    while h < 3 {
        put(bx - 1, by + h, bz, OBSIDIAN, false);
        put(bx + 2, by + h, bz, OBSIDIAN, false);
        put(bx, by + h, bz, PORTAL, false);
        put(bx + 1, by + h, bz, PORTAL, false);
        h += 1;
    }
    world::remesh_loaded();
    // Protect the chunk the arrival portal starts in by default. The player
    // can still clear the flag from RESET CHUNK with Triangle.
    let _ = unsafe {
        EDITS.set_protected(world::dimension(), bx >> 4, bz >> 4, true)
    };
}

/// True when portal sheet stands within a few blocks of (bx, by, bz).
#[optimize(size)] // load-time only
fn portal_near(bx: i32, by: i32, bz: i32) -> bool {
    const R: i32 = 12;
    let mut dx = -R;
    while dx <= R {
        let mut dz = -R;
        while dz <= R {
            let mut dy = -8;
            while dy <= 8 {
                if is_portal(get_block_i32(bx + dx, by + dy, bz + dz)) {
                    return true;
                }
                dy += 1;
            }
            dz += 1;
        }
        dx += 1;
    }
    false
}

/// Flint and steel (L2 with it selected): TNT lights (TntBlock.useItemOn), else
/// a portal frame lights, else a flame goes where one can stand, on a solid top
/// or beside something that burns (BaseFireBlock.canBePlacedAt). It wears only
/// when it did something.
fn use_flint(player: &mut Player, pick: &Pick) {
    if get_block_i32(pick.bx, pick.by, pick.bz) == TNT {
        ignite_tnt(pick.bx, pick.by, pick.bz);
    } else if !light_portal(pick.px, pick.py, pick.pz)
        && !world::light_fire_at(pick.px, pick.py, pick.pz)
    {
        return;
    }
    sfx::place();
    wear_item(player, FLINT_STEEL);
}

/// The sideways shove a blast gave the player, Q8 world units a sim tick,
/// folded into his walk in update_player and decaying by an eighth a tick.
static mut BLAST_KICK_X: i32 = 0;
static mut BLAST_KICK_Z: i32 = 0;

/// Fold the knockback the blasts of this tick gave the player into his motion
/// (Java adds the blast's push to his velocity): sideways into the decaying
/// shove, up into his vertical speed.
fn apply_blast_kick(player: &mut Player) {
    let (kx, ky, kz) = tnt::take_kick();
    if kx == 0 && ky == 0 && kz == 0 {
        return;
    }
    // Q8 blocks a Java tick to Q8 units a sim tick: x 64 / 3.
    unsafe {
        BLAST_KICK_X = (BLAST_KICK_X + kx * 64 / 3).clamp(-9000, 9000);
        BLAST_KICK_Z = (BLAST_KICK_Z + kz * 64 / 3).clamp(-9000, 9000);
    }
    if !player.fly {
        // The same push in the player's quarter units a tick.
        player.vy = (player.vy + ky / 3).clamp(-160, 160);
        player.on_ground = false;
    }
}

/// Environmental survival: lava + drowning damage (with i-frames via
/// Java's food timer), and health regen by hunger and saturation.
/// Eat: `food` hunger points and `sat` hundredths of saturation, which never
/// exceeds the hunger level (minecraft.wiki/w/Food#Saturation).
/// Hunger and saturation restored by a held food item (Java's values:
/// steak 8/12.8, bread 5/6, raw beef 3/1.8, raw fish 2/0.4).
fn food_values(item: u8) -> Option<(i32, i32)> {
    match item {
        COOKED_MEAT => Some((8, 1280)),
        BREAD => Some((5, 600)),
        RAW_MEAT => Some((3, 180)),
        RAW_FISH => Some((2, 40)),
        _ => None,
    }
}

fn eat(player: &mut Player, food: i32, sat: i32) {
    player.food = (player.food + food).min(MAX_FOOD);
    player.saturation = (player.saturation + sat).min(player.food * 100);
    sfx::eat();
}

#[inline(never)]
fn update_survival(player: &mut Player) {
    // Falling past the bottom of the world kills, as the Void expects: its
    // island floats over open air, so the bedrock that stops a fall in the
    // other dimensions is not there. (update_player clamps y at -2 blocks as
    // a runaway guard; reaching negative y is still the kill plane.)
    if player.y < 0 {
        player.health = 0;
        return;
    }
    if crate::mode::creative() {
        player.health = MAX_HEALTH;
        player.food = MAX_FOOD;
        player.air = MAX_AIR;
        player.burn = 0;
        player.hurt_cd = 0;
        player.hazard_t = 0;
        player.exhaustion = 0;
        player.saturation = SPAWN_SATURATION;
        return;
    }
    let bx = world_to_block_x(player.x);
    let bz = world_to_block_z(player.z);
    let feet = world::get(bx, world_to_block_y(player.y + 8), bz);
    let mid = world::get(bx, world_to_block_y(player.y + PLAYER_HEIGHT / 2), bz);
    let head = world::get(bx, world_to_block_y(player.y + EYE_HEIGHT), bz);

    if player.hurt_cd > 0 {
        player.hurt_cd -= 1;
    }
    if player.hazard_t > 0 {
        player.hazard_t -= 1;
    }

    // Per-hazard damage + cadence in sim ticks, matching Java rates. The
    // cadence is the hazard's own clock, not the hit invulnerability: sharing
    // hurt_cd let a burn or a drowning tick re-arm 0.5-1 s of i-frames every
    // time, so a burning, drowning or cactus-pricked player took no mob, arrow
    // or blast damage at all.
    let mut hurt = 0;
    let mut cd = HAZARD_FAST_CD;
    let mut fiery = false;
    let mut armoured = false; // lava, fire and cactus are armour-protected damage
    if is_lava(feet) || is_lava(mid) {
        hurt = 4; // Java: 4 hp per 0.5s in lava
        cd = HAZARD_FAST_CD;
        player.burn = FIRE_DURATION; // and catch fire
        fiery = true;
        armoured = true;
    } else if feet == FIRE || mid == FIRE {
        hurt = 1; // Java: 1 hp per 0.5s in a fire block (Damage#Fire)
        cd = HAZARD_FAST_CD;
        player.burn = player.burn.max(FIRE_BLOCK_BURN);
        fiery = true;
        armoured = true;
    }
    // Cactus pricks: standing against one (any cardinal neighbour at feet or
    // mid height) costs 1 hp per half second, like Java contact damage.
    if hurt == 0 {
        let fy = world_to_block_y(player.y + 8);
        let my = world_to_block_y(player.y + PLAYER_HEIGHT / 2);
        if world::get(bx + 1, fy, bz) == CACTUS
            || world::get(bx - 1, fy, bz) == CACTUS
            || world::get(bx, fy, bz + 1) == CACTUS
            || world::get(bx, fy, bz - 1) == CACTUS
            || world::get(bx + 1, my, bz) == CACTUS
            || world::get(bx - 1, my, bz) == CACTUS
            || world::get(bx, my, bz + 1) == CACTUS
            || world::get(bx, my, bz - 1) == CACTUS
        {
            hurt = 1;
            cd = HAZARD_FAST_CD;
            armoured = true;
        }
    }
    if is_water(head) {
        if player.air > 0 {
            player.air -= 1;
            if player.air == 0 {
                // Java's first drowning hit lands a second after the air
                // runs out, at 16 s (minecraft.wiki/w/Damage#Drowning).
                player.hazard_t = player.hazard_t.max(HAZARD_SLOW_CD);
            }
        } else if hurt < 2 {
            hurt = 2; // out of air -> drown 2 hp per 1s
            cd = HAZARD_SLOW_CD;
            armoured = false;
        }
        player.burn = 0; // water douses fire
    } else {
        player.air = MAX_AIR;
        // Rain puts out a burning player under the open sky
        // (minecraft.wiki/w/Fire).
        if player.burn > 0 && rain_falls_on(bx, bz) && under_open_sky(player) {
            player.burn = 0;
        }
    }
    // Potion timers run down here, once a sim tick like every other survival clock.
    if player.eff_speed > 0 {
        player.eff_speed -= 1;
    }
    if player.eff_strength > 0 {
        player.eff_strength -= 1;
    }
    if player.eff_regen > 0 {
        player.eff_regen -= 1;
    }
    if player.eff_fire > 0 {
        player.eff_fire -= 1;
        // Fire resistance: no lava/fire damage, and nothing keeps burning.
        player.burn = 0;
        if fiery {
            hurt = 0;
        }
    }
    if player.burn > 0 {
        player.burn -= 1;
        if hurt == 0 {
            hurt = 1; // burning: 1 hp per 1s even after leaving lava
            cd = HAZARD_SLOW_CD;
            armoured = false;
        }
    }

    if hurt > 0 && player.hazard_t == 0 {
        player.hazard_t = cd;
        // Lava, fire and cactus are armour-protected damage in Java
        // (minecraft.wiki/w/Durability#Armor durability).
        take_hit(player, hurt, armoured);
    }

    // Exhaustion spends saturation, then hunger.
    if player.exhaustion >= 4 * EXH_POINT {
        player.exhaustion -= 4 * EXH_POINT;
        if player.saturation > 0 {
            player.saturation = (player.saturation - 100).max(0);
        } else if player.food > 0 {
            player.food -= 1;
        }
    }
    // Regeneration potion heals regardless of food or recent damage, which is
    // the whole point of carrying one into a fight.
    if player.eff_regen > 0
        && player.health < MAX_HEALTH
        && player.eff_regen % REGEN_POTION_PERIOD == 0
    {
        player.health += 1;
    }
    // Java's food timer: the saturation boost at a full bar, natural regen at
    // 18+, starving at 0 (down to 1 hp, Normal difficulty).
    let hurt_now = player.health < MAX_HEALTH;
    if player.food >= MAX_FOOD && player.saturation > 0 && hurt_now {
        player.regen_tick += 1;
        if player.regen_tick >= REGEN_FAST {
            let f = player.saturation.min(600); // hundredths of a point
            player.heal_frac += f / 6; // hundredths of an hp
            if player.heal_frac >= 100 {
                player.heal_frac -= 100;
                player.health += 1;
            }
            player.exhaustion += f * EXH_POINT / 100;
            player.regen_tick = 0;
        }
    } else if player.food >= REGEN_FOOD_MIN && hurt_now {
        player.regen_tick += 1;
        if player.regen_tick >= REGEN_PERIOD {
            player.health += 1;
            player.exhaustion += EXH_REGEN;
            player.regen_tick = 0;
        }
    } else if player.food == 0 {
        player.regen_tick += 1;
        if player.regen_tick >= STARVE_PERIOD {
            if player.health > 1 {
                player.health -= 1;
            }
            player.regen_tick = 0;
        }
    } else {
        player.regen_tick = 0;
    }
    // Tuning lab (never shipped): script the next step, mirror the player.
    #[cfg(feature = "tune-lab")]
    tunelab::step(player);
    #[cfg(feature = "fire-lab")]
    firelab::step(player);
}

#[inline(never)]
fn camera_from_player(p: Player) -> Camera {
    let pitch_angle = (p.pitch as i32 & 0x0FFF) as u16;
    // Two peaks per stride: the vertical bob runs at twice the sway's rate, as
    // in Java. 26 world units of travel is roughly one step.
    let ph = ((p.bob / 3) & 0x0FFF) as u16;
    let bob_on = if demo_run::input_semantic() {
        demo_run::bobbing()
    } else {
        unsafe { SET_BOBBING }
    };
    let amp = if bob_on {
        p.bob_amp.min(256) as i32
    } else {
        0
    };
    let sway = (sincos::sin_q12(ph) * amp) >> 8; // Q12, -4096..4096
    let lift = (sincos::sin_q12(ph.wrapping_mul(2) & 0x0FFF) * amp) >> 8;
    // 3 degrees of roll is 34 Q12 units; the vertical throw is ~3 world units.
    let roll = (sway * 34) >> 12;
    let bob_y = (lift * 3) >> 12;
    // Hurt tilt decays over its countdown and leans much harder than the bob.
    let hurt = (p.hurt_tilt as i32 * 160) / HURT_TILT_FRAMES as i32;
    Camera {
        x: p.x,
        // Sneaking drops the eye, the way Java does. Without it there is no
        // on-screen sign that sneak is engaged at all.
        y: p.y
            + if p.sneaking {
                EYE_HEIGHT - 8
            } else {
                EYE_HEIGHT
            }
            + bob_y,
        z: p.z,
        sy: sincos::sin_q12(p.yaw),
        cy: sincos::cos_q12(p.yaw),
        sp: sincos::sin_q12(pitch_angle),
        cp: sincos::cos_q12(pitch_angle),
        roll: roll + hurt,
    }
}

#[cfg(not(target_arch = "mips"))]
#[derive(Copy, Clone)]
struct CamSnap {
    x: i32,
    y: i32,
    z: i32,
    sy: i32,
    cy: i32,
    sp: i32,
    cp: i32,
    roll: i32,
}

#[cfg(not(target_arch = "mips"))]
fn snap_camera(c: &Camera) -> CamSnap {
    CamSnap {
        x: c.x,
        y: c.y,
        z: c.z,
        sy: c.sy,
        cy: c.cy,
        sp: c.sp,
        cp: c.cp,
        roll: c.roll,
    }
}

#[cfg(not(target_arch = "mips"))]
fn interp_camera(a: &CamSnap, b: &CamSnap, alpha: i32) -> Camera {
    let lerp = |p: i32, q: i32| -> i32 { p + (((q - p) * alpha) >> 8) };
    Camera {
        x: lerp(a.x, b.x),
        y: lerp(a.y, b.y),
        z: lerp(a.z, b.z),
        sy: lerp(a.sy, b.sy),
        cy: lerp(a.cy, b.cy),
        sp: lerp(a.sp, b.sp),
        cp: lerp(a.cp, b.cp),
        roll: lerp(a.roll, b.roll),
    }
}

/// The held item's swing animation, in sim ticks (0.27 s).
const SWING_TICKS: u32 = ms(267) as u32;
/// A dig sound and arm swing every 0.23 s while mining.
const DIG_PERIOD: u32 = ms(233) as u32;

/// How long a hurt tilt takes to decay: 10 game ticks, 0.5 s, as long as Java
/// shows the hurt effect (minecraft.wiki/w/Damage#Effects).
const HURT_TILT_FRAMES: u8 = units::java_ticks(10) as u8;
/// The red flash over the first 0.13 s of it.
const HURT_FLASH_TICKS: u8 = ms(133) as u8;
/// Invulnerability after a mob, arrow or blast hit: 10 game ticks, 0.5 s
/// (minecraft.wiki/w/Damage#Invulnerability timer).
const PLAYER_HURT_CD: i32 = units::java_ticks(10);

#[cfg(not(target_arch = "mips"))]
fn agent_publish_frame(player: &Player, frame: u32, day: u32, menu: u8, menu_sel: usize) {
    let mut s = voxide_agent::Snapshot::new();
    s.frame = frame;
    s.in_world = true;
    s.menu = menu;
    s.menu_sel = menu_sel as u32;
    s.px = player.x;
    s.py = player.y;
    s.pz = player.z;
    s.bx = world_to_block_x(player.x);
    s.by = world_to_block_y(player.y);
    s.bz = world_to_block_z(player.z);
    s.yaw = player.yaw;
    s.pitch = player.pitch;
    s.health = player.health;
    s.food = player.food;
    s.air = player.air;
    let mut flags = 0u32;
    if player.on_ground { flags |= 1; }
    if player.fly { flags |= 2; }
    if player.sneaking { flags |= 4; }
    if player.sprinting { flags |= 8; }
    if mode::creative() { flags |= 16; }
    if mode::peaceful() { flags |= 32; }
    s.flags = flags;
    s.selected = player.selected;
    s.xp = player.xp;
    s.day = day;
    s.dimension = world::dimension();
    unsafe {
        let n = inventory::INV_SLOTS.min(voxide_agent::INV_SLOTS);
        let mut i = 0;
        while i < n {
            let it = STOCK.slots[i];
            s.slots[i] = voxide_agent::Item {
                item: it.item,
                count: it.count,
                durability: it.durability,
            };
            i += 1;
        }
        let (page, cx, cy, carry) = inv::agent_ui_state();
        s.page = page;
        s.cur_x = cx;
        s.cur_y = cy;
        s.carry = voxide_agent::Item {
            item: carry.item,
            count: carry.count,
            durability: carry.durability,
        };
    }
    let (col, tier) = craft::agent_state();
    s.craft_col = col;
    s.craft_tier = tier;
    let (op, oc) = menus::agent_state();
    s.opt_page = op;
    s.opt_cursor = oc;
    psx_io::agent::publish(&s);
}

#[cfg(not(target_arch = "mips"))]
static mut RENDER_ONLY_FRAME: bool = false;

/// True on host high-FPS interpolation frames that render between simulation
/// ticks (false on PS1 and on normal simulation frames).
#[inline]
pub(crate) fn render_only_frame() -> bool {
    #[cfg(not(target_arch = "mips"))]
    unsafe {
        RENDER_ONLY_FRAME
    }
    #[cfg(target_arch = "mips")]
    false
}

/// PC-only direct mouse look: apply the frame's uncapped mouse delta once,
/// bypassing the right stick's maximum turn rate so fast flicks work. Demo
/// recording/playback keeps the PS1 stick path so takes remain reproducible.
#[cfg(not(target_arch = "mips"))]
fn apply_mouse_look(player: &mut Player, yaw_q8: i32, pitch_q8: i32) {
    if yaw_q8 == 0 && pitch_q8 == 0 {
        return;
    }
    let lp = unsafe { SET_LOOK_PCT };
    let lpy = unsafe { SET_LOOK_PCT_Y };
    let yaw_q8 = yaw_q8 * lp / 100;
    let mut pitch_q8 = pitch_q8 * lpy / 100;
    if unsafe { SET_INVERT_Y } {
        pitch_q8 = -pitch_q8;
    }
    let yq = yaw_q8 + player.yaw_frac;
    player.yaw_frac = yq & 255;
    player.yaw = ((player.yaw as i32 + (yq >> 8)) & 0x0FFF) as u16;
    let pq = pitch_q8 + player.pitch_frac;
    player.pitch_frac = pq & 255;
    player.pitch = (player.pitch as i32 + (pq >> 8)).clamp(-1024, 1024) as i16;
}

/// inline(never) across the gameplay loop's big callees is load-bearing, not
/// taste: the loop is one enormous function and MIPS conditional branches only
/// reach +/-128KB. Letting these inline into it overflows that and the LINK
/// fails with "out of range PC16 fixup" -- which is what happens the moment
/// anything new is added to the loop. Each runs once a frame, so the call ABI
/// is free.
#[inline(never)]
fn update_player(
    player: &mut Player,
    pad: ButtonState,
    previous: ButtonState,
    left: (i16, i16),
    right: (i16, i16),
) {
    let action_map = unsafe { SETTINGS_PROFILE.actions };
    let current = PadState {
        buttons: pad,
        ..PadState::NONE
    };
    let prior = PadState {
        buttons: previous,
        ..PadState::NONE
    };
    let actions = action_map.input(current, prior);
    player.attack_t = player.attack_t.saturating_add(1);

    // --- look: RIGHT stick = camera (yaw + pitch), proportional analog ---
    //
    // Radial, through psx-pad. This used to gate each axis on its own, which
    // makes the dead region a square: a stick pushed gently along a diagonal
    // clears the threshold on one axis and not the other, so the look snapped
    // to a cardinal instead of going where it was pushed. A stick's centre
    // drift is radial, so the region that ignores it has to be a circle.
    let semantic = demo_run::input_semantic();
    let (rx, ry) = if semantic {
        (right.0 as i32, right.1 as i32)
    } else {
        Deadzone::new(unsafe { SET_LOOK_DZ })
            .scaled(right.0, right.1)
            .map_or((0, 0), |(x, y)| (x as i32, y as i32))
    };
    // Response CURVE, not a flat divisor: half linear, half quadratic, so aim
    // stays precise near centre (placing blocks with a stick) and a full push
    // turns at LOOK_YAW_Q8 / LOOK_PITCH_Q8 (117 / 98 deg/s at LOOK SPEED 100%).
    // Turning is EXCLUSIVELY on the right stick -- the left stick and d-pad only
    // ever move/strafe, never yaw.
    let lp = if semantic {
        demo_run::look_speed_x()
    } else {
        unsafe { SET_LOOK_PCT }
    };
    let lpy = if semantic {
        demo_run::look_speed_y()
    } else {
        unsafe { SET_LOOK_PCT_Y }
    };
    let curve = |v: i32| v * (127 + v.abs()) / 254; // -127..127, same sign
    let yaw_q8 = LOOK_YAW_Q8 * curve(rx) / 127 * lp / 100;
    let mut pitch_q8 = -(LOOK_PITCH_Q8 * curve(ry) / 127 * lpy / 100);
    if if semantic {
        demo_run::invert_y()
    } else {
        unsafe { SET_INVERT_Y }
    } {
        pitch_q8 = -pitch_q8;
    }
    let yq = yaw_q8 + player.yaw_frac;
    player.yaw_frac = yq & 255;
    player.yaw = ((player.yaw as i32 + (yq >> 8)) & 0x0FFF) as u16;
    let pq = pitch_q8 + player.pitch_frac;
    player.pitch_frac = pq & 255;
    // Clamp to +-90 degrees (1024 = 90 deg in the 4096 = 360 deg system) so you
    // can look straight up/down like Java -- was +-760 (~67 deg), which stopped
    // short of your own feet.
    player.pitch = (player.pitch as i32 + (pq >> 8)).clamp(-1024, 1024) as i16;

    // Creative fly: double-tap CROSS (jump), like Minecraft creative. First
    // CROSS arms a short window; a second CROSS inside it flips fly. Held
    // CROSS (ascend) never re-triggers because `pressed` is edge-only. The
    // menu close mask keeps a confirming press out of this window.
    let jump_tap = crate::mode::creative() && pad.pressed_since(previous, button::CROSS);
    if jump_tap && player.fly_tap > 0 {
        player.fly = !player.fly;
        player.fly_tap = 0;
        player.vy = 0;
        if player.fly {
            player.fall_peak = player.y;
        }
    } else if jump_tap {
        player.fly_tap = DOUBLE_TAP_FRAMES;
    } else if player.fly_tap > 0 {
        player.fly_tap -= 1;
    }

    // --- move: LEFT stick = character (forward/back + strafe), camera-relative analog ---
    let (lx, ly) = if semantic {
        (left.0 as i32, left.1 as i32)
    } else {
        let dz = unsafe { SET_MOVE_DZ };
        Deadzone::new(dz)
            .with_outer(live_move_outer())
            .scaled(left.0, left.1)
            .map_or((0, 0), |(x, y)| (x as i32, y as i32))
    };
    // Input as a fraction of full speed, -127..127 an axis. The stick's radial
    // deadzone already caps its length at 127; the D-pad's diagonal is scaled
    // by 1/sqrt(2) the same way, as Java normalises WASD.
    let mut strafe = lx;
    let mut forward = -ly;
    if lx == 0 && ly == 0 {
        // D-pad as a movement fallback when the stick is idle: UP/DOWN walk,
        // LEFT/RIGHT strafe (turning stays on the right stick only).
        if actions.is_held(ACT_FORWARD) {
            forward += 127;
        }
        if actions.is_held(ACT_BACK) {
            forward -= 127;
        }
        if actions.is_held(ACT_LEFT) {
            strafe -= 127;
        }
        if actions.is_held(ACT_RIGHT) {
            strafe += 127;
        }
        if forward != 0 && strafe != 0 {
            forward = forward * 181 / 256;
            strafe = strafe * 181 / 256;
        }
    }

    // Sneak: hold CIRCLE (the Bedrock PS4/PS5 default; it doubles as fly-down
    // while flying, exactly as on console), or toggle it with the accessibility
    // option. Java walks you at ~30% speed and refuses to step off a ledge; it
    // beats sprint, so you cannot sprint-sneak.
    let sneak_toggle = if semantic {
        demo_run::sneak_toggle()
    } else {
        unsafe { SET_SNEAK_TOGGLE }
    };
    let sneak_held = unsafe {
        if sneak_toggle {
            if pad.pressed_since(previous, button::CIRCLE) {
                SNEAK_LATCH = !SNEAK_LATCH;
            }
            SNEAK_LATCH
        } else {
            SNEAK_LATCH = false;
            actions.is_held(ACT_SNEAK)
        }
    };
    let sneaking = sneak_held && !player.fly;
    player.sneaking = sneaking;
    // Sneaking (Circle) leaves a boat or minecart, as in Java.
    if crate::vehicle::riding() >= 0 && pad.pressed_since(previous, button::CIRCLE) {
        crate::vehicle::dismount(player);
        sfx::blip();
    }
    // Boats and minecarts: tick every vehicle each sim tick; a ridden one
    // carries the player and skips normal walking/gravity.
    crate::vehicle::tick(player, forward, strafe);
    if crate::vehicle::riding() >= 0 {
        player.sprint_latch = false;
        player.sprinting = false;
        return;
    }
    // Sprint (Bedrock): press L3, or push the stick forward twice inside the
    // double-tap window. The latch drops the moment forward input stops, so a
    // sprint is one gesture and then just steering -- no held button fighting
    // the look stick. 1.3x speed (Java 5.612 vs 4.317 b/s), extra hunger
    // (0.1 exhaustion a block, see EXH_SPRINT_PER_UNIT).
    let fwd_now = forward > 0;
    if fwd_now && !player.was_fwd {
        if player.sprint_tap > 0 {
            player.sprint_latch = true;
        }
        player.sprint_tap = DOUBLE_TAP_FRAMES;
    } else {
        player.sprint_tap = player.sprint_tap.saturating_sub(1);
    }
    player.was_fwd = fwd_now;
    let sprint_toggle = if semantic {
        demo_run::sprint_toggle()
    } else {
        unsafe { SET_SPRINT_TOGGLE }
    };
    if pad.pressed_since(previous, button::L3) {
        player.sprint_latch = if sprint_toggle {
            !player.sprint_latch
        } else {
            true
        };
    }
    // Java: no sprinting with 6 food or less, and a sprint ends there
    // (minecraft.wiki/w/Sprinting). Flight is creative's and needs no food.
    // With toggle sprint on, stopping forward keeps the latch until L3 flips
    // it off (food or sneak still ends it).
    if (!fwd_now && !sprint_toggle) || (player.food <= 6 && !player.fly) {
        player.sprint_latch = false;
    }
    let sprinting = !sneaking && player.sprint_latch && fwd_now && !bow::drawing();
    // Full speed for the medium, Q8 units a tick.
    let wet_now = in_water_body(player.x, player.y, player.z);
    let mut speed = if player.fly {
        if sprinting {
            SPRINT_FLY_Q8
        } else {
            FLY_Q8
        }
    } else if wet_now {
        if sprinting {
            SPRINT_SWIM_Q8
        } else {
            SWIM_Q8
        }
    } else if sprinting {
        WALK_Q8 * SPRINT_PCT / 100
    } else if sneaking {
        WALK_Q8 * SNEAK_PCT / 100
    } else {
        WALK_Q8
    };
    if player.eff_speed > 0 {
        speed += speed / 5; // Speed I: +20% (minecraft.wiki/w/Speed)
    }
    // Sink sand is Java's soul sand: movement on it is about 41.91% slower
    // (minecraft.wiki/w/Soul_Sand). The comment on SINK_SAND promised this;
    // nothing read it.
    if !player.fly
        && get_block_i32(
            world_to_block_x(player.x),
            world_to_block_y(player.y - 1),
            world_to_block_z(player.z),
        ) == SINK_SAND
    {
        speed = speed * 5809 / 10000;
    }
    player.sprinting = sprinting;
    // Q8 units a tick along each axis.
    // Drawing a bow slows you to a fifth, as using any item does in Java.
    let slow = if bow::drawing() { 5 } else { 1 };
    let forward = forward * speed / 127 / slow;
    let strafe = strafe * speed / 127 / slow;

    let sy = sincos::sin_q12(player.yaw);
    let cy = sincos::cos_q12(player.yaw);
    // Whole units this tick, the Q8 remainder carried to the next.
    // A blast's shove rides on top of the walk and dies away (apply_blast_kick).
    let (kick_x, kick_z) = unsafe { (BLAST_KICK_X, BLAST_KICK_Z) };
    unsafe {
        BLAST_KICK_X -= BLAST_KICK_X >> 3;
        BLAST_KICK_Z -= BLAST_KICK_Z >> 3;
    }
    let qx = (((sy * forward) + (cy * strafe)) >> 12) + player.x_frac + kick_x;
    let qz = (((cy * forward) - (sy * strafe)) >> 12) + player.z_frac + kick_z;
    player.x_frac = qx & 255;
    player.z_frac = qz & 255;
    let dx = qx >> 8;
    let dz = qz >> 8;

    // The hurt tilt decays in flight too; it used to freeze while flying.
    if player.hurt_tilt > 0 {
        player.hurt_tilt -= 1;
    }
    if player.fly {
        // Fly along the FULL look vector, pitch included. dx/dz above are built
        // from yaw only, which is right for walking but made flying feel like
        // walking in the air: looking up and pushing forward just moved you
        // horizontally. This is the same forward vector trace_pick uses for the
        // pick ray, so where you aim is now where you travel.
        let pa = (player.pitch as i32 & 0x0FFF) as u16;
        let sp = sincos::sin_q12(pa);
        let cp = sincos::cos_q12(pa);
        let fx = (sy * cp) >> 12;
        let fz = (cy * cp) >> 12;
        // Forward takes the pitched vector; strafe stays horizontal, as it should.
        let qx = ((fx * forward) >> 12) + ((cy * strafe) >> 12) + player.x_frac;
        let qz = ((fz * forward) >> 12) - ((sy * strafe) >> 12) + player.z_frac;
        player.x_frac = qx & 255;
        player.z_frac = qz & 255;
        player.x += qx >> 8;
        player.z += qz >> 8;
        // The pitched part carries its remainder like x and z; floored on its
        // own, any downward look sank you a unit a tick.
        let qy = ((sp * forward) >> 12) + player.vy_frac;
        player.vy_frac = qy & 255;
        player.y += qy >> 8;
        if pad.is_held(button::CROSS) {
            player.y += FLY_SPEED;
        }
        if pad.is_held(button::CIRCLE) {
            player.y -= FLY_SPEED;
        }
        // Keep it inside the world column rather than letting it drift out of
        // the chunk's y range, where every lookup reads AIR.
        player.y = player.y.clamp(BLOCK, (world::CH - 2) * BLOCK);
        player.bob_amp = player.bob_amp.saturating_sub(24);
        player.on_ground = false;
        // Flying cancels the fall, as in Java: switching flight off counts a
        // fall from there, not from wherever you last stood.
        player.fall_peak = player.y;
    } else {
        let was_ground = player.on_ground;
        // Bob phase advances with GROUND distance covered; its strength ramps
        // up while moving and eases back to level when stopped.
        let moved = (dx.abs() + dz.abs()) as u32;
        if was_ground && moved > 0 {
            player.bob = player.bob.wrapping_add(moved);
            player.bob_amp = (player.bob_amp + 32).min(256);
        } else {
            player.bob_amp = player.bob_amp.saturating_sub(24);
        }
        // Collide-and-slide, axis-separated: undo whichever axis hits a wall so
        // the other still moves (lets the player slide along faces).
        //
        // Each axis also refuses to leave the GENERATED region. world::get answers
        // AIR both for "this is empty" and for "this is not streamed in yet", so
        // walking past the edge of the loaded ring used to drop you through ground
        // that did not exist yet -- you fell to the bottom of the world. Now you
        // stop at the boundary and streaming catches up.
        //
        // Checked HERE, once per axis, and deliberately not inside
        // aabb_collides_dims: mob physics calls that dozens of times a frame, and
        // putting the same test there took the frame from 760K to 1,570K cycles
        // and two thirds of the frame rate.
        // column_loaded takes BLOCK coords; player.x/z are world units (64 per
        // block). Passing them raw computed a chunk coord 64x too large, the
        // lookup missed for every real position, and both axes rolled back every
        // step -- the player could not walk at all (fly skips this branch, which
        // is why flying still worked).
        let mut blocked = false;
        let mut stepped = false;
        let (x0, z0) = (player.x, player.z);
        player.x += dx;
        let loaded_x =
            world::column_loaded(world_to_block_x(player.x), world_to_block_z(player.z));
        let mut hit_x = !loaded_x
            || aabb_collides(player.x, player.y, player.z)
            || (sneaking && was_ground && !supported(player.x, player.y, player.z));
        if hit_x
            && dx != 0
            && was_ground
            && !stepped
            && loaded_x
            && can_step_up(player.x, player.y, player.z)
        {
            player.y += PLAYER_STEP_UP;
            player.on_ground = true;
            stepped = true;
            hit_x = false;
        }
        if hit_x {
            player.x -= dx;
            player.x_frac = 0;
            unsafe { BLAST_KICK_X = 0 };
            blocked = dx != 0;
        }
        player.z += dz;
        let loaded_z =
            world::column_loaded(world_to_block_x(player.x), world_to_block_z(player.z));
        let mut hit_z = !loaded_z
            || aabb_collides(player.x, player.y, player.z)
            || (sneaking && was_ground && !supported(player.x, player.y, player.z));
        if hit_z
            && dz != 0
            && was_ground
            && !stepped
            && loaded_z
            && can_step_up(player.x, player.y, player.z)
        {
            player.y += PLAYER_STEP_UP;
            player.on_ground = true;
            stepped = true;
            hit_z = false;
        }
        if hit_z {
            player.z -= dz;
            player.z_frac = 0;
            unsafe { BLAST_KICK_Z = 0 };
            blocked |= dz != 0;
        }
        // Running into a wall ends a sprint (minecraft.wiki/w/Sprinting).
        if blocked && sprinting {
            player.sprint_latch = false;
        }
        // Exhaustion from distance actually covered: 0.01 a block in water,
        // 0.1 a block sprinting on land; walking costs nothing (Food#Exhaustion).
        let (mx, mz) = ((player.x - x0).abs(), (player.z - z0).abs());
        let moved = (mx.max(mz) * 123 + mx.min(mz) * 51) >> 7; // ~Euclidean
        if in_water_body(player.x, player.y, player.z) {
            player.exhaustion += moved * EXH_SWIM_PER_UNIT;
        } else if sprinting {
            player.exhaustion += moved * EXH_SPRINT_PER_UNIT;
        }

        // Ladders, as in Java (minecraft.wiki/w/Ladder): pushing against the
        // wall, or holding jump, climbs at 2.35 blocks/s, sneaking holds on,
        // and otherwise you slide down no faster than 3 blocks/s. Any stick
        // input used to climb, backing away from the ladder included.
        if at_ladder(player.x, player.y, player.z) {
            // A ladder resets the fall, as Java's climbable blocks do: no fall
            // damage on or after one (minecraft.wiki/w/Ladder). Without this,
            // climbing raised fall_peak and sliding back down hurt on landing.
            player.fall_peak = player.y;
            player.vy = if sneaking {
                0
            } else if blocked || pad.is_held(button::CROSS) {
                LADDER_UP
            } else {
                (player.vy - GRAVITY).max(-LADDER_DOWN)
            };
        } else if in_water_body(player.x, player.y, player.z) && player.vy <= SWIM_UP {
            // Swimming: buoyancy fights gravity. Hold CROSS to stroke upward,
            // otherwise a slow sink; both clamped well under air speeds so
            // water feels thick and a dive decelerates on entry. The vy gate
            // above lets a jump OUT of the water stay ballistic instead of
            // being clamped back to stroke speed on its first frame.
            player.vy = if pad.is_held(button::CROSS) {
                (player.vy + SWIM_ACCEL).clamp(-SWIM_SINK, SWIM_UP)
            } else {
                (player.vy - SWIM_DRAG).clamp(-SWIM_SINK, SWIM_UP)
            };
            player.fall_peak = player.y; // water breaks the fall, as in Java
        } else {
            // Java's per-tick order: gravity, then drag.
            let v = player.vy - GRAVITY;
            player.vy = v - ((v * DRAG_8192) >> 13);
        }
        // The horizontal guard above stops you WALKING off the generated ring,
        // but nothing stopped you falling through it. A teleport puts you
        // there without walking -- respawning at a bed the ring has not reached
        // yet -- and world::get answers AIR for those columns, so there was no
        // floor to land on and the terrain generated on top of you a second
        // later. That is the "appeared underground when respawned" report.
        if !world::column_loaded(world_to_block_x(player.x), world_to_block_z(player.z)) {
            player.vy = 0;
            player.fall_peak = player.y;
        }
        let dy = player.vy + player.vy_frac;
        player.vy_frac = dy & ((1 << VY_SHIFT) - 1);
        let dyu = dy >> VY_SHIFT;
        // Falls reach 1.3 blocks a tick, so the move is tested in steps of
        // at most 48 units: a whole-tick jump could pass through a floor.
        let steps = (dyu.abs() + 47) / 48;
        let mut ny = player.y;
        let mut k = 1;
        while k <= steps {
            let cand = player.y + dyu * k / steps;
            if aabb_collides(player.x, cand, player.z) {
                ny = cand;
                break;
            }
            ny = cand;
            k += 1;
        }
        if dyu != 0 && aabb_collides(player.x, ny, player.z) {
            player.vy_frac = 0;
            if player.vy < 0 {
                // Landed: snap feet to the highest top surface under the
                // player's footprint at this layer. Looking up only the centre
                // column read AIR when a slab or stair edge supported the AABB
                // from a neighbouring cell, and snapped the player to the top
                // of an air cell -- an endless upward bounce on stair edges.
                player.y = landing_top(player.x, ny, player.z);
                player.on_ground = true;
            } else {
                // Head bonk: snap so the head sits just under the block above.
                let by = world_to_block_y(ny + PLAYER_HEIGHT);
                player.y = by * BLOCK - PLAYER_HEIGHT;
            }
            player.vy = 0;
        } else if dyu == 0 {
            // Under a unit this tick: stay put, standing if something is
            // underfoot.
            player.on_ground = player.vy <= 0 && aabb_collides(player.x, player.y - 1, player.z);
            if player.on_ground {
                player.vy = 0;
                player.vy_frac = 0;
            }
        } else {
            player.y = ny;
            player.on_ground = false;
        }

        // Fall damage: on landing, hurt for blocks fallen past the safe margin.
        if player.on_ground {
            if !was_ground {
                let blocks = (player.fall_peak - player.y) / BLOCK;
                if !crate::mode::creative() && blocks > SAFE_FALL_BLOCKS {
                    player.health -= blocks - SAFE_FALL_BLOCKS;
                }
            }
            player.fall_peak = player.y;
        } else if player.y > player.fall_peak {
            player.fall_peak = player.y;
        }

        // Jumping works from the ground, or from the water while swimming into
        // a wall, so you can hop a shore instead of bobbing against it (Java
        // lifts a swimmer who pushes against a block). In open water CROSS
        // only strokes up.
        let shore = blocked && in_water_body(player.x, player.y, player.z);
        // A held jump hops again on landing, 10 game ticks after the last
        // jump, as Java's does (noJumpDelay); a fresh press always jumps.
        let held_jump = unsafe {
            JUMP_DELAY = JUMP_DELAY.saturating_sub(1);
            JUMP_DELAY == 0 && pad.is_held(button::CROSS)
        };
        if (player.on_ground || shore) && (pad.pressed_since(previous, button::CROSS) || held_jump)
        {
            player.exhaustion += if sprinting { EXH_SPRINT_JUMP } else { EXH_JUMP };
            player.vy = JUMP_VY;
            player.on_ground = false;
            unsafe {
                TUT_JUMPED = true;
                JUMP_DELAY = JUMP_REPEAT;
            }
        }
    }

    // Water-entry splash and footsteps, both from the frame's FINAL position
    // (attempted deltas lie when a wall eats the move).
    unsafe {
        let wet = in_water_body(player.x, player.y, player.z);
        if wet && !WAS_WET && player.vy <= -units::cbps_q8(188) {
            sfx::splash();
        }
        WAS_WET = wet;
        let moved = (player.x - STEP_PX).abs() + (player.z - STEP_PZ).abs();
        STEP_PX = player.x;
        STEP_PZ = player.z;
        if player.on_ground && !wet && moved > 0 {
            STEP_ACC += moved;
            if STEP_ACC > 52 {
                // ~0.8 blocks per step, voiced by the block underfoot.
                STEP_ACC = 0;
                STEP_N = STEP_N.wrapping_add(1);
                let under = get_block_i32(
                    world_to_block_x(player.x),
                    world_to_block_y(player.y - 2),
                    world_to_block_z(player.z),
                );
                sfx::step_on(step_mat(under), STEP_N);
            }
        }
    }

    // Infinite world: no horizontal bounds. Bedrock at y=0 stops the fall; this
    // is just a guard against runaway values.
    player.y = player.y.clamp(-2 * BLOCK, (world::CH + 6) * BLOCK);
}

// Footstep state: cadence accumulator and last position, plus the wet edge
// detector for the entry splash.
static mut STEP_ACC: i32 = 0;
static mut STEP_N: u32 = 0;
static mut STEP_PX: i32 = 0;
static mut STEP_PZ: i32 = 0;
static mut WAS_WET: bool = false;

/// Which footstep voice a block underfoot gets.
fn step_mat(b: u8) -> u32 {
    match kind_of(b) {
        STONE | COBBLE | BRICK | OBSIDIAN | FURNACE | CINDERSTONE | VOID_STONE | SLAB => 1,
        SAND | SINK_SAND | SNOW => 2,
        WOOD | PLANK | FENCE | CHEST | CRAFT_TABLE | DOOR_C | LADDER | PISTON_HEAD | SIGN => 3,
        _ => 0,
    }
}

/// True if the player's AABB overlaps any solid block.
fn aabb_collides(cx: i32, feet: i32, cz: i32) -> bool {
    aabb_collides_dims(cx, feet, cz, PLAYER_HALF_W, PLAYER_HEIGHT)
}

/// Java refuses to place a block that would occupy your own body, and so do
/// we now. Without this, looking straight down (exactly what hold-to-dig
/// does) puts the pick on the block underfoot, so the place cell is YOUR OWN
/// feet -- and a second place is your head. Two taps entombed the camera
/// inside solid blocks, where backface culling opens the world into a
/// see-through of caves and sky that a long investigation chased as terrain
/// corruption. Walk-through blocks stay placeable at your feet, as in Java.
fn place_intersects_player(player: &Player, bx: i32, by: i32, bz: i32, b: u8) -> bool {
    let passable = shape::solid(b) == shape::Solid::No
        || world::is_cross_plant(b)
        || is_water(b)
        || is_lava(b);
    if passable {
        return false;
    }
    let x0 = block_to_world_x(bx);
    let z0 = block_to_world_z(bz);
    let y0 = by * BLOCK;
    player.x + PLAYER_HALF_W > x0
        && player.x - PLAYER_HALF_W < x0 + BLOCK
        && player.y + PLAYER_HEIGHT > y0
        && player.y < y0 + BLOCK
        && player.z + PLAYER_HALF_W > z0
        && player.z - PLAYER_HALF_W < z0 + BLOCK
}

/// True if there is ground immediately under the player's box. Sneak uses this
/// to refuse a step that would walk you off a ledge: the box dropped two units
/// still overlaps whatever you are standing on, including a slab or a stair's
/// lower half, but finds nothing over a drop.
fn supported(cx: i32, feet: i32, cz: i32) -> bool {
    aabb_collides(cx, feet - 2, cz)
}

/// Can a grounded body at (cx, feet, cz) step onto a half-block (slab or a
/// stair's low/high level)? The raised body must have headroom and something
/// solid must be right under the new feet.
#[inline(never)]
#[optimize(size)]
fn can_step_up(cx: i32, feet: i32, cz: i32) -> bool {
    let ny = feet + PLAYER_STEP_UP;
    !aabb_collides(cx, ny, cz) && supported(cx, ny, cz)
}

/// Top surface (world y) supporting a falling body whose feet are at `ny`:
/// the highest solid top in the footprint at that block layer. A slab or stair
/// can support the AABB with its edge while the centre column is air.
#[inline(never)]
#[optimize(size)]
fn landing_top(cx: i32, ny: i32, cz: i32) -> i32 {
    let by = world_to_block_y(ny);
    let bx0 = world_to_block_x(cx - PLAYER_HALF_W);
    let bx1 = world_to_block_x(cx + PLAYER_HALF_W);
    let bz0 = world_to_block_z(cz - PLAYER_HALF_W);
    let bz1 = world_to_block_z(cz + PLAYER_HALF_W);
    let mut best: Option<i32> = None;
    let mut bx = bx0;
    while bx <= bx1 {
        let mut bz = bz0;
        while bz <= bz1 {
            let b = get_block_i32(bx, by, bz);
            let top = match shape::solid(b) {
                shape::Solid::Parts => {
                    shape::top_under(b, bx, by, bz, cx, cz, PLAYER_HALF_W)
                }
                shape::Solid::Full
                    if b != AIR
                        && !is_water(b)
                        && !is_lava(b)
                        && !world::is_cross_plant(b) =>
                {
                    Some((by + 1) * BLOCK)
                }
                _ => None,
            };
            if let Some(t) = top {
                if best.is_none_or(|v| t > v) {
                    best = Some(t);
                }
            }
            bz += 1;
        }
        bx += 1;
    }
    best.unwrap_or((by + 1) * BLOCK)
}

/// True if the player's body (waist or chest) is immersed in water -- feet
/// alone in a shallow film do not count, so beaches stay walkable.
fn in_water_body(cx: i32, feet: i32, cz: i32) -> bool {
    let bx = world_to_block_x(cx);
    let bz = world_to_block_z(cz);
    // EITHER feet or chest, not both. Requiring both meant you settled with
    // your chest under the surface, which parks your feet a full block BELOW
    // the waterline -- under the lip of any shore you were trying to reach,
    // so you could never climb out. Floating by the feet puts them level with
    // the water top, which is also the top of the adjacent land block.
    is_water(get_block_i32(bx, world_to_block_y(feet + 8), bz))
        || is_water(get_block_i32(
            bx,
            world_to_block_y(feet + PLAYER_HEIGHT / 2),
            bz,
        ))
}

/// True if the player is standing in a ladder block (enables climbing).
fn at_ladder(cx: i32, feet: i32, cz: i32) -> bool {
    let bx = world_to_block_x(cx);
    let bz = world_to_block_z(cz);
    kind_of(get_block_i32(bx, world_to_block_y(feet + 8), bz)) == LADDER
        || kind_of(get_block_i32(
            bx,
            world_to_block_y(feet + PLAYER_HEIGHT - 8),
            bz,
        )) == LADDER
}

/// True if an AABB at (centre x, feet y, centre z) with the given half-width and
/// height overlaps any solid block. Water and lava are non-solid (you sink).
pub fn aabb_collides_dims(cx: i32, feet: i32, cz: i32, halfw: i32, height: i32) -> bool {
    let bx0 = world_to_block_x(cx - halfw);
    let bx1 = world_to_block_x(cx + halfw);
    let by0 = world_to_block_y(feet);
    let by1 = world_to_block_y(feet + height);
    let bz0 = world_to_block_z(cz - halfw);
    let bz1 = world_to_block_z(cz + halfw);
    let mut at = world::SlotCache::NEW;
    let mut bx = bx0;
    while bx <= bx1 {
        let mut bz = bz0;
        while bz <= bz1 {
            // One extra layer below: a fence's collision column is 1.5 blocks tall
            // (here 2, so even the mobs' 1.5-block hop cannot clear it).
            let hit = world::column_any(&mut at, bx, bz, by0 - 1, by1, |b, by| {
                if kind_of(b) == FENCE {
                    let top = (by + 2) * BLOCK;
                    feet < top && feet + height > by * BLOCK
                } else if by >= by0 {
                    match shape::solid(b) {
                        shape::Solid::No => false,
                        // Slabs, stairs, doors and beds collide with their boxes
                        // only: you step onto a slab at half a block, walk under
                        // one placed overhead, and through an open door.
                        shape::Solid::Parts => {
                            shape::body_hits(b, bx, by, bz, cx, feet, cz, halfw, height)
                        }
                        // Fluids and cross plants are walk-through.
                        shape::Solid::Full => {
                            !is_water(b) && !is_lava(b) && !world::is_cross_plant(b)
                        }
                    }
                } else {
                    false
                }
            });
            if hit {
                return true;
            }
            bz += 1;
        }
        bx += 1;
    }
    false
}

/// Caller must have run `ui_frame_begin` (which clears the table) first.
#[inline(never)]
#[optimize(size)]
fn render_world(cam: &Camera, held_torch: bool) -> (usize, usize) {
    let mut count = 0usize;
    if PROFILE_SKIP_WORLD {
        return (0, 0);
    }
    // world::for_visible_faces does the distance + backface + frustum cull and
    // hands only faces that will project to emit_faces.
    unsafe {
        AO_N = 0;
        NEAR_TRI_N = 0;
    }
    telemetry::stage_begin(ST_OTCLEAR); // TEMP: whole face-loop span
    let face_work = world::for_visible_faces(cam, &mut count);
    // SAFETY: the face batch is dead once the face pass returns (see FullStack).
    unsafe { FullStack::run(|| render_near_block_shell(cam, held_torch)) };
    telemetry::stage_end(ST_OTCLEAR);
    let near_tris = unsafe { NEAR_TRI_N };
    (count + near_tris, face_work)
}

/// Mob colour by kind (modulated per-face + by day/night in emit_box).
fn mob_color(kind: u8) -> (u8, u8, u8) {
    match kind {
        mob::PIG => (236, 150, 160),
        mob::COW => (96, 64, 42),
        mob::SHEEP => (220, 220, 214),
        mob::CHICKEN => (236, 232, 200),
        mob::ZOMBIE => (66, 132, 74),
        mob::SKELETON => (200, 200, 204),
        mob::SAPPER => (54, 168, 64),
        mob::WRAITH => (18, 18, 24), // near-black, with the purple eyes below
        mob::EMBER => (240, 176, 40),
        mob::WAILER => (222, 222, 218),
        mob::CHARRED_SK => (44, 46, 42),
        mob::WOLF => (206, 202, 196),
        mob::VILLAGER => (140, 106, 78),
        _ => (44, 44, 50), // spider
    }
}

/// Emit the visible faces of an axis-aligned box as flat-shaded quads into the OT.
fn emit_box(
    cam: &Camera,
    x0: i32,
    y0: i32,
    z0: i32,
    x1: i32,
    y1: i32,
    z1: i32,
    base: (u8, u8, u8),
    count: &mut usize,
) {
    emit_box_masked(cam, x0, y0, z0, x1, y1, z1, base, count, 0x3F);
}

/// Units nearer the flat boxes sort than they are: a cart's, over its rails.
static mut BOX_BIAS: i32 = 0;

/// emit_box with a direction bitmask (bit d = draw dir d); mob heads mask out
/// the +Z front (bit 4) because it wears a textured FACE quad instead.
#[allow(clippy::too_many_arguments)]
fn emit_box_masked(
    cam: &Camera,
    x0: i32,
    y0: i32,
    z0: i32,
    x1: i32,
    y1: i32,
    z1: i32,
    base: (u8, u8, u8),
    count: &mut usize,
    mask: u8,
) {
    // Sphere-vs-frustum on the box centre before any face is projected: a
    // herd behind the player cost six projections a box, and a box straddling
    // the eye fell to the software clipper per face. Conservative radius: the
    // half-diagonal bound the face cull uses (long + 27/64 short) on the
    // three half-extents.
    {
        let hx = (x1 - x0) / 2;
        let hy = (y1 - y0) / 2;
        let hz = (z1 - z0) / 2;
        let long = hx.max(hy).max(hz);
        let short = (hx + hy + hz - long) / 2;
        let r = long + (short * 27 + 63) / 64 + (short * 27 + 63) / 64;
        let c = scene::transform_vertex_scheduled(Vec3I16::new(
            ((x0 + x1) / 2 - cam.x).clamp(-32000, 32000) as i16,
            ((y0 + y1) / 2 - cam.y).clamp(-32000, 32000) as i16,
            ((z0 + z1) / 2 - cam.z).clamp(-32000, 32000) as i16,
        ));
        if c.z + r < 0 {
            return;
        }
        let zs = c.z + r;
        if (c.y.abs() - r) * PROJ_H > zs * 200 || (c.x.abs() - r) * PROJ_H > zs * proj_cx() as i32 {
            return;
        }
    }
    let mut dir = 0;
    while dir < 6 {
        if mask & (1 << dir) == 0 {
            dir += 1;
            continue;
        }
        let facing = match dir {
            0 => cam.x > x1 - 8,
            1 => cam.x < x0 + 8,
            2 => cam.y > y1 - 8,
            3 => cam.y < y0 + 8,
            4 => cam.z > z1 - 8,
            _ => cam.z < z0 + 8,
        };
        if facing && *count < MAX_MOB_QUADS {
            let verts = match dir {
                0 => [(x1, y1, z0), (x1, y1, z1), (x1, y0, z0), (x1, y0, z1)],
                1 => [(x0, y1, z1), (x0, y1, z0), (x0, y0, z1), (x0, y0, z0)],
                2 => [(x0, y1, z0), (x1, y1, z0), (x0, y1, z1), (x1, y1, z1)],
                3 => [(x0, y0, z1), (x1, y0, z1), (x0, y0, z0), (x1, y0, z0)],
                4 => [(x1, y1, z1), (x0, y1, z1), (x1, y0, z1), (x0, y0, z1)],
                _ => [(x0, y1, z0), (x1, y1, z0), (x0, y0, z0), (x1, y0, z0)],
            };
            let Some([p0, p1, p2, p3]) = project_quad_gte(cam, &verts) else {
                dir += 1;
                continue;
            };
            // Mobs beyond the far plane don't draw (matches the old per-vertex cull).
            if (p0.z + p1.z + p2.z + p3.z) >> 2 < FAR_Z {
                let (sr, _, _) = face_tint(dir); // shade scalar (incl. day/night)
                let s = sr as u32;
                let col = (
                    (base.0 as u32 * s / 128) as u8,
                    (base.1 as u32 * s / 128) as u8,
                    (base.2 as u32 * s / 128) as u8,
                );
                let depth = ((p0.z + p1.z + p2.z + p3.z) >> 2) - unsafe { BOX_BIAS };
                let slot = depth_slot(depth.max(NEAR_Z));
                let packet = QuadFlat::new(
                    [(p0.x, p0.y), (p1.x, p1.y), (p2.x, p2.y), (p3.x, p3.y)],
                    col.0,
                    col.1,
                    col.2,
                );
                unsafe {
                    MOB_QUADS[RENDER_ARENA][*count] = packet;
                    OT[RENDER_ARENA].insert(
                        slot,
                        &mut MOB_QUADS[RENDER_ARENA][*count] as *mut QuadFlat as *mut u32,
                        QuadFlat::WORDS,
                    );
                }
                *count += 1;
            }
        }
        dir += 1;
    }
}

/// First-person held item in the bottom-right: the arm, then the item as Java
/// holds it (a flat icon, or the block's 3D model in its real tiles), with an
/// idle bob and a downward dip while swinging (mining/placing).
#[inline(never)]
/// Horizontal shift from the 320-wide UI origin to the actual screen edge.
/// The held item/arm is a right-edge first-person overlay, not part of the
/// centred 320px HUD; in widescreen/PC mode it must stay at the right edge.
#[inline]
pub(crate) fn hand_dx() -> i16 {
    screen_w() - SCREEN_W as i16
}

fn draw_held_item(selected: u8, tool: (u8, u8), tick: u32, swing: i32) {
    let bob = (sincos::sin_q12(((tick * 18) & 0x0FFF) as u16) >> 9) as i16; // ~-8..8, 1.9 s cycle
    let dip = (swing * 3) as i16; // dips down + nudges right on a swing
    let cx = 272i16 + hand_dx() + (swing / 2) as i16;
    let cyt = 176i16 + bob + dip; // centre of the top face
    let r = 22i16;
    let h = 22i16;
    // The ARM holding the block (classic first-person look): a blocky
    // skin-tone forearm slanting in from the bottom-right screen corner to a
    // lit fist under the block; drawn first so the block sits on the hand.
    let (wx, wy) = (cx + 6, cyt + h - 2); // wrist, tucked behind the block
    let al = unsafe { LIGHT } as u32;
    if selected == BOW {
        // The bow first, so the fist closes over its grip. It is a small 3D
        // model with a string and an arrow, not a flat icon (bow.rs).
        bow::draw_held(al * 2, tick, unsafe { BOW_KICK }, i32::from(hand_dx()));
    }
    let arm = |c: u32| ((c * (48 + al * 80 / 128)) / 128).clamp(20, 255) as u8;
    // The arm used to be two flat skin quads meeting at a hard diagonal with no
    // sleeve and no outline, which a blind comparison called "a flat untextured
    // skin wedge". It is now a sleeve, a forearm with a lit top edge, and a fist
    // with a knuckle break -- still flat-shaded, but it reads as an arm.
    // Sleeve first, so the forearm overlaps it at the cuff.
    ui_quad_flat(
        [
            (wx + 16, wy + 30),
            (wx + 50, wy + 20),
            (wx + 54, wy + 78),
            (wx + 88, wy + 58),
        ],
        arm(96),
        arm(126),
        arm(178),
    ); // sleeve (a blue-grey shirt, so the limb has a silhouette break)
    ui_quad_flat(
        [
            (wx + 14, wy + 31),
            (wx + 34, wy + 25),
            (wx + 36, wy + 55),
            (wx + 56, wy + 49),
        ],
        arm(70),
        arm(94),
        arm(136),
    ); // cuff shadow, sells the sleeve edge
    ui_quad_flat(
        [
            (wx - 8, wy + 8),
            (wx + 26, wy - 2),
            (wx + 26, wy + 66),
            (wx + 60, wy + 44),
        ],
        arm(186),
        arm(138),
        arm(106),
    ); // forearm (shaded skin)
    ui_quad_flat(
        [
            (wx - 8, wy + 8),
            (wx + 26, wy - 2),
            (wx + 22, wy + 22),
            (wx + 56, wy + 12),
        ],
        arm(214),
        arm(164),
        arm(128),
    ); // lit upper edge of the forearm, so it is not one flat plane
    ui_quad_flat(
        [
            (wx - 12, wy - 10),
            (wx + 22, wy - 18),
            (wx - 4, wy + 12),
            (wx + 30, wy + 2),
        ],
        arm(212),
        arm(160),
        arm(124),
    ); // fist (lit skin)
    ui_quad_flat(
        [
            (wx - 10, wy - 2),
            (wx + 20, wy - 9),
            (wx - 8, wy + 3),
            (wx + 22, wy - 4),
        ],
        arm(150),
        arm(108),
        arm(84),
    ); // knuckle break across the fist
    if selected == AIR {
        // Empty hand: the equipped tool rides in the fist. Mirrored so the
        // handle meets the hand and the head points up-left, tier-tinted like
        // the HUD slot, lit like the arm.
        if tool.1 > 0 {
            let base = tool_tint(tool.1);
            let (tr, tg, tb2) = (base.0 as u32, base.1 as u32, base.2 as u32);
            let l = unsafe { LIGHT } as u32;
            let f = 48 + l * 80 / 128;
            let tint = (
                ((tr * f) / 128).clamp(16, 255) as u8,
                ((tg * f) / 128).clamp(16, 255) as u8,
                ((tb2 * f) / 128).clamp(16, 255) as u8,
            );
            let tile = tool_tile(tool.0);
            let (u, v) = tex::tile_uv(tile);
            let win = TextureWindow::power_of_two_tile(u, v, 16, 16);
            let btx = unsafe { &BLOCK_TEX };
            let mat = TextureMaterial::opaque(btx.clut[tile as usize], btx.tpage, tint)
                .with_texture_window(win);
            ui_quad_textured(
                [
                    (wx - 58, wy - 66),
                    (wx + 8, wy - 52),
                    (wx - 44, wy - 4),
                    (wx + 22, wy + 10),
                ],
                [(16, 0), (0, 0), (16, 16), (0, 16)],
                mat,
            );
        }
        return; // otherwise: just the arm, like the original
    }
    let l = unsafe { LIGHT } as u32;
    if selected == BOW {
        return; // drawn under the arm, above
    }
    if let Some((class, tier)) = inventory::tool_item_info(selected) {
        let base = tool_tint(tier);
        let f = (48 + l * 80 / 128).clamp(16, 255) as u32;
        let tint = (
            ((base.0 as u32 * f) / 128).clamp(16, 255) as u8,
            ((base.1 as u32 * f) / 128).clamp(16, 255) as u8,
            ((base.2 as u32 * f) / 128).clamp(16, 255) as u8,
        );
        let tile = tool_tile(class);
        let (u, v) = tex::tile_uv(tile);
        let win = TextureWindow::power_of_two_tile(u, v, 16, 16);
        let btx = unsafe { &BLOCK_TEX };
        let mat = TextureMaterial::opaque(btx.clut[tile as usize], btx.tpage, tint)
            .with_texture_window(win);
        ui_quad_textured(
            [
                (wx - 58, wy - 66),
                (wx + 8, wy - 52),
                (wx - 44, wy - 4),
                (wx + 22, wy + 10),
            ],
            [(16, 0), (0, 0), (16, 16), (0, 16)],
            mat,
        );
        return;
    }
    if held_flat(selected) {
        // Java holds items, and the blocks whose item form is a sprite
        // (torch, ladder, door, plants, dust, sugar cane), as a flat icon in
        // the fist. Mirrored like the held tool, so a handle drawn at the
        // icon's bottom-left (bow, rod, torch) meets the hand.
        let icon = icon_tile(selected);
        let f = (48 + l * 80 / 128).clamp(16, 255) as u8;
        let (u, v) = tex::tile_uv(icon);
        let win = TextureWindow::power_of_two_tile(u, v, 16, 16);
        let btx = unsafe { &BLOCK_TEX };
        let mat = TextureMaterial::opaque(btx.clut[icon as usize], btx.tpage, (f, f, f))
            .with_texture_window(win);
        ui_quad_textured(
            [
                (wx - 58, wy - 66),
                (wx + 8, wy - 52),
                (wx - 44, wy - 4),
                (wx + 22, wy + 10),
            ],
            [(16, 0), (0, 0), (16, 16), (0, 16)],
            mat,
        );
        return;
    }
    // Every other block is held as its placed model (Java renders a block
    // item with its block model): a cube, or the slab, stairs, fence, bed
    // and enchanting-table shapes, wearing the world faces.
    let bt = unsafe { &BLOCK_TEX };
    // Take the world's light, like every other surface. Held items sit in the
    // player's own hand so Java keeps them a little brighter than ambient; a
    // floor under the skylight rather than a full multiply.
    let lit = |base: u32| (base * (48 + l * 80 / 128) / 128).clamp(16, 255) as u8;
    let shades = (lit(128), lit(98), lit(72));
    // The furnace, glass and piston wear another block's tiles in the world
    // (stone, frost, planks), which held up close reads as that block; their
    // sides take the item's icon instead, the face Java shows.
    let side = match selected {
        FURNACE | GLASS | PISTON => icon_tile(selected),
        _ => face_material(selected, 4),
    };
    let tiles = (
        face_material(selected, 2),
        side,
        if side == face_material(selected, 4) {
            face_material(selected, 0)
        } else {
            side
        },
    );
    let cybase = cyt - r / 2 + h;
    let boxes = held_model(selected);
    for bx in boxes.iter() {
        if bx.1 > bx.0 {
            held_box(cx, cybase, r, h, *bx, tiles, shades, bt);
        }
    }
}

/// True when Java holds `item` as a flat sprite rather than a 3D block.
fn held_flat(item: u8) -> bool {
    match item {
        FURNACE | BED | PISTON | ENCHANT | FENCE | GLASS | SLAB => false,
        STAIRS_N | STAIRS_E | STAIRS_S | STAIRS_W => false,
        TORCH | RSTORCH | LEVER | LADDER | DOOR_C | WIRE | SUGAR_CANE => true,
        _ => world::is_cross_plant(item) || icon_tile(item) != face_tile(item, 0),
    }
}

/// A held block's model as up to five boxes, in sixteenths: (x0, x1, y0, y1,
/// z0, z1), x to the right, y up, z toward the viewer, drawn in this order
/// (back to front). Unused entries are empty (x1 <= x0).
type HeldBox = (i16, i16, i16, i16, i16, i16);
fn held_model(item: u8) -> [HeldBox; 5] {
    const E: HeldBox = (0, 0, 0, 0, 0, 0);
    match item {
        SLAB => [(0, 16, 0, 8, 0, 16), E, E, E, E],
        // A bottom slab and the raised back half.
        STAIRS_N | STAIRS_E | STAIRS_S | STAIRS_W => {
            [(0, 16, 0, 8, 0, 16), (0, 16, 8, 16, 0, 8), E, E, E]
        }
        // Post and two rails, the rails split around the post for draw order.
        FENCE => [
            (0, 6, 6, 9, 7, 9),
            (0, 6, 12, 15, 7, 9),
            (6, 10, 0, 16, 6, 10),
            (10, 16, 6, 9, 7, 9),
            (10, 16, 12, 15, 7, 9),
        ],
        BED => [(0, 16, 0, 9, 0, 16), E, E, E, E],
        ENCHANT => [(0, 16, 0, 12, 0, 16), E, E, E, E],
        _ => [(0, 16, 0, 16, 0, 16), E, E, E, E],
    }
}

/// One box of a held model: its top, front-left (+z) and front-right (+x)
/// faces in the held cube's projection, UVs cut to the box so a slab shows
/// half a texture, not a squashed whole one.
#[allow(clippy::too_many_arguments)]
fn held_box(
    cx: i16,
    cybase: i16,
    r: i16,
    h: i16,
    b: HeldBox,
    tiles: (u8, u8, u8),
    shades: (u8, u8, u8),
    bt: &BlockTex,
) {
    let (x0, x1, y0, y1, z0, z1) = b;
    let p = |x: i16, y: i16, z: i16| {
        (
            cx + (x - z) * r / 16,
            cybase - y * h / 16 + (x + z) * r / 32,
        )
    };
    let uv = |u: i16, v: i16| (u as u8, v as u8);
    let face = |verts: [(i16, i16); 4], uvs: [(u8, u8); 4], material: u8, shade: u8| {
        let (u, v) = tex::tile_uv(tex::material_tile(material));
        let win = TextureWindow::power_of_two_tile(u, v, 16, 16);
        let mat = TextureMaterial::opaque(
            bt.clut[material as usize],
            bt.tpage,
            (shade, shade, shade),
        )
        .with_texture_window(win);
        ui_quad_textured(verts, uvs, mat);
    };
    face(
        [p(x0, y1, z0), p(x1, y1, z0), p(x0, y1, z1), p(x1, y1, z1)],
        [uv(x0, z0), uv(x1, z0), uv(x0, z1), uv(x1, z1)],
        tiles.0,
        shades.0,
    );
    face(
        [p(x0, y1, z1), p(x1, y1, z1), p(x0, y0, z1), p(x1, y0, z1)],
        [
            uv(x0, 16 - y1),
            uv(x1, 16 - y1),
            uv(x0, 16 - y0),
            uv(x1, 16 - y0),
        ],
        tiles.1,
        shades.1,
    );
    face(
        [p(x1, y1, z1), p(x1, y1, z0), p(x1, y0, z1), p(x1, y0, z0)],
        [
            uv(16 - z1, 16 - y1),
            uv(16 - z0, 16 - y1),
            uv(16 - z1, 16 - y0),
            uv(16 - z0, 16 - y0),
        ],
        tiles.2,
        shades.2,
    );
}

/// Render a mob as a small set of cuboids (body + head + legs) -- recognizable
/// but cheap. Quadrupeds (pig/cow/sheep/chicken/spider) carry the body on four
/// legs with the head out front (+Z); the rest are bipeds.
/// The 16x16 face tile a mob kind wears on its head's front (+Z) face.
fn mob_face_tile(kind: u8) -> u8 {
    match kind {
        mob::PIG => tex::T_FACE_PIG,
        mob::COW => tex::T_FACE_COW,
        mob::SHEEP => tex::T_FACE_SHEEP,
        mob::CHICKEN => tex::T_FACE_CHICKEN,
        mob::ZOMBIE => tex::T_FACE_ZOMBIE,
        mob::SKELETON => tex::T_FACE_SKELETON,
        mob::SAPPER => tex::T_FACE_SAPPER,
        mob::WRAITH => tex::T_FACE_WRAITH,
        mob::EMBER => tex::T_FACE_EMBER,
        mob::WAILER => tex::T_FACE_WAILER,
        mob::CHARRED_SK => tex::T_FACE_CHARRED,
        mob::VILLAGER => tex::T_FACE_VILLAGER,
        mob::WOLF => tex::T_FACE_WOLF,
        _ => tex::T_FACE_SPIDER,
    }
}

/// True when a kind's body may be drawn with the hide texture.
///
/// emit_body_box draws T_HIDE through the CLUT of the kind's FACE tile, so a
/// kind borrowing another kind's face inherited that kind's COLOURS too -- the
/// wraith had a zombie-green torso, the villager was pink, the wolf was a
/// small sheep. All three have their own face tiles now (the atlas holds 64 and
/// had stopped at 50), so all three are textured again and this is every kind.
fn mob_body_textured(_kind: u8) -> bool {
    true
}

// Textured mob-head front faces (one per live mob; matches mob cap).
static mut HEAD_QUADS: [[QuadTexturedMaterial; 16]; RENDER_ARENAS] =
    [[EMPTY_QUAD; 16], [EMPTY_QUAD; 16]];
static mut HEAD_N: usize = 0;

// Textured mob-body faces (up to 4 visible faces x 8 mobs).
static mut BODY_QUADS: [[QuadTexturedMaterial; 24]; RENDER_ARENAS] =
    [[EMPTY_QUAD; 24], [EMPTY_QUAD; 24]];
static mut BODY_N: usize = 0;

/// Textured box for a mob BODY: every visible face wears the shared T_HIDE
/// mottle tile through the mob's own face-tile CLUT (indices 0..3 are that
/// palette's skin ramp), so bodies read as kind-coloured hide -- one tile,
/// zero extra CLUTs.
#[allow(clippy::too_many_arguments)]
#[optimize(size)]
fn emit_body_box(
    cam: &Camera,
    x0: i32,
    y0: i32,
    z0: i32,
    x1: i32,
    y1: i32,
    z1: i32,
    face_tile_of_kind: u8,
    count: &mut usize,
) {
    let hide = tex::T_HIDE as usize;
    let ft = face_tile_of_kind as usize;
    let mut dir = 0;
    while dir < 6 {
        let facing = match dir {
            0 => cam.x > x1 - 8,
            1 => cam.x < x0 + 8,
            2 => cam.y > y1 - 8,
            3 => cam.y < y0 + 8,
            4 => cam.z > z1 - 8,
            _ => cam.z < z0 + 8,
        };
        if facing && unsafe { BODY_N } < 24 {
            let verts = match dir {
                0 => [(x1, y1, z0), (x1, y1, z1), (x1, y0, z0), (x1, y0, z1)],
                1 => [(x0, y1, z1), (x0, y1, z0), (x0, y0, z1), (x0, y0, z0)],
                2 => [(x0, y1, z0), (x1, y1, z0), (x0, y1, z1), (x1, y1, z1)],
                3 => [(x0, y0, z1), (x1, y0, z1), (x0, y0, z0), (x1, y0, z0)],
                4 => [(x1, y1, z1), (x0, y1, z1), (x1, y0, z1), (x0, y0, z1)],
                _ => [(x0, y1, z0), (x1, y1, z0), (x0, y0, z0), (x1, y0, z0)],
            };
            let Some(p) = project_quad_gte(cam, &verts) else {
                dir += 1;
                continue;
            };
            let depth = (p[0].z + p[1].z + p[2].z + p[3].z) >> 2;
            if depth < FAR_Z && !quad_exploded(&p) {
                let slot = depth_slot(depth);
                unsafe {
                    let n = BODY_N;
                    let q = &mut BODY_QUADS[RENDER_ARENA][n];
                    q.tex_window = MAT_WIN[0][hide];
                    // Mobs take the full-sky row: they light by day/night, not
                    // by the block they happen to stand on.
                    q.color_cmd = MAT_CCMD[SKY_LEVELS - 1][0][shade_of(dir)][fog_band(depth)];
                    q.v0 = (p[0].x as u16 as u32) | ((p[0].y as u16 as u32) << 16);
                    q.uv0_clut = MAT_CLUT_HI[0][ft]; // the mob's face palette
                    q.v1 = (p[1].x as u16 as u32) | ((p[1].y as u16 as u32) << 16);
                    q.uv1_tpage = MAT_TPAGE_HI[0][hide] | 16;
                    q.v2 = (p[2].x as u16 as u32) | ((p[2].y as u16 as u32) << 16);
                    q.uv2 = 16 << 8;
                    q.v3 = (p[3].x as u16 as u32) | ((p[3].y as u16 as u32) << 16);
                    q.uv3 = (16 << 8) | 16;
                    OT[RENDER_ARENA].insert(
                        slot,
                        q as *mut QuadTexturedMaterial as *mut u32,
                        QuadTexturedMaterial::WORDS,
                    );
                    BODY_N = n + 1;
                }
                *count += 1;
            }
        }
        dir += 1;
    }
}

/// emit_box, except the +Z (front) face wears the mob's FACE tile -- the face
/// is what makes a Minecraft mob read as itself. Other five faces stay flat.
/// Pack a 16x16 face-tile UV crop into one argument (keeps the render stack small).
const fn uv4(u0: u8, v0: u8, u1: u8, v1: u8) -> u32 {
    u0 as u32 | (v0 as u32) << 8 | (u1 as u32) << 16 | (v1 as u32) << 24
}

/// The textured face of a head box. Its own function, so its projection and
/// packet are off the scratchpad stack before the box's other sides draw.
#[allow(clippy::too_many_arguments)]
#[inline(never)]
#[optimize(size)]
fn emit_head_face(
    cam: &Camera,
    x0: i32,
    y0: i32,
    z0: i32,
    x1: i32,
    y1: i32,
    z1: i32,
    tile: u8,
    dir: usize,
    uv: u32,
) {
    let (u0, v0) = (uv as u8, (uv >> 8) as u8);
    let (u1, v1) = ((uv >> 16) as u8, (uv >> 24) as u8);
    // Only bother with the sticker when that side actually faces the camera.
    let facing = match dir {
        0 => cam.x > x1 - 8,
        1 => cam.x < x0 + 8,
        4 => cam.z > z1 - 8,
        _ => cam.z < z0 + 8,
    };
    if facing && unsafe { HEAD_N } < 16 {
        let verts = match dir {
            0 => [(x1, y1, z0), (x1, y1, z1), (x1, y0, z0), (x1, y0, z1)],
            1 => [(x0, y1, z1), (x0, y1, z0), (x0, y0, z1), (x0, y0, z0)],
            4 => [(x1, y1, z1), (x0, y1, z1), (x1, y0, z1), (x0, y0, z1)],
            _ => [(x0, y1, z0), (x1, y1, z0), (x0, y0, z0), (x1, y0, z0)],
        };
        if let Some(p) = project_quad_gte(cam, &verts) {
            let depth = (p[0].z + p[1].z + p[2].z + p[3].z) >> 2;
            if depth < FAR_Z && !quad_exploded(&p) {
                let slot = depth_slot(depth);
                let tint = face_tint(dir);
                let bt = unsafe { &BLOCK_TEX };
                let (tux, tuy) = tex::tile_uv(tile);
                let win = TextureWindow::power_of_two_tile(tux, tuy, 16, 16);
                let mat = TextureMaterial::opaque(bt.clut[tile as usize], bt.tpage, tint)
                    .with_texture_window(win);
                let packet = QuadTexturedMaterial::with_material(
                    [
                        (p[0].x, p[0].y),
                        (p[1].x, p[1].y),
                        (p[2].x, p[2].y),
                        (p[3].x, p[3].y),
                    ],
                    [(u0, v0), (u1, v0), (u0, v1), (u1, v1)],
                    mat,
                );
                unsafe {
                    let n = HEAD_N;
                    HEAD_QUADS[RENDER_ARENA][n] = packet;
                    OT[RENDER_ARENA].insert(
                        slot,
                        &mut HEAD_QUADS[RENDER_ARENA][n] as *mut QuadTexturedMaterial as *mut u32,
                        QuadTexturedMaterial::WORDS,
                    );
                    HEAD_N = n + 1;
                }
            }
        }
    }
}

/// Head box with the textured face on an arbitrary side. `dir` is a face index
/// (0 +X, 1 -X, 4 +Z, 5 -Z); the remaining five sides draw flat.
#[allow(clippy::too_many_arguments)]
#[inline(never)]
#[optimize(size)]
fn emit_head_box_dir(
    cam: &Camera,
    x0: i32,
    y0: i32,
    z0: i32,
    x1: i32,
    y1: i32,
    z1: i32,
    base: (u8, u8, u8),
    tile: u8,
    dir: usize,
    uv: u32,
    count: &mut usize,
) {
    emit_head_face(cam, x0, y0, z0, x1, y1, z1, tile, dir, uv);
    // Every side but the one wearing the face.
    let mask = 0x3F & !(1 << dir);
    emit_box_masked(cam, x0, y0, z0, x1, y1, z1, base, count, mask as u8);
}

/// Where a mob's face sits, and which way its long axis runs, from the 2-bit
/// facing. Returns (face-normal dir, unit step along the facing axis) so the
/// caller can place the head and swing the legs on the correct axis without a
/// rotation matrix -- the boxes are axis-aligned and stay that way.
#[inline]
fn facing_axis(facing: u8) -> (usize, i32, i32) {
    match facing {
        0 => (4, 0, 1),  // +Z
        1 => (0, 1, 0),  // +X
        2 => (5, 0, -1), // -Z
        _ => (1, -1, 0), // -X
    }
}

/// Fore/aft offset of a leg at gait phase `walk`, scaled by `amp`. Two legs in
/// antiphase gives a walk; four legs in diagonal pairs gives a trot, which is
/// what Java's quadrupeds do.
#[inline]
fn gait(walk: u8, amp: i32, antiphase: bool) -> i32 {
    let a = ((walk as u16) << 4) + if antiphase { 2048 } else { 0 };
    (sincos::sin_q12(a & 0x0FFF) * amp) >> 12
}

/// A small half-black ground decal under a mob. The first attempt drew these
/// immediately and terrain later painted over them; this version allocates the
/// blend packet in the UI arena, then flushes it into the world OT at the
/// ground's depth. One flat quad is enough at 320x240, and costs no texture or
/// CLUT space.
const MOB_SHADOWS: bool = true; // A/B knob; false removes the shadow packets

#[optimize(size)]
fn render_mob_shadow(cam: &Camera, m: mob::MobView, hw: i32) {
    if !MOB_SHADOWS || mob::is_flyer(m.kind) {
        return;
    }
    let r = (hw * 3 / 2).clamp(18, 42);
    let y = m.y + 2; // just above the floor: avoid coplanar raster disagreement
    let verts = [
        (m.x - r, y, m.z - r),
        (m.x + r, y, m.z - r),
        (m.x - r, y, m.z + r),
        (m.x + r, y, m.z + r),
    ];
    let Some(p) = project_quad_gte(cam, &verts) else {
        return;
    };
    let depth = (p[0].z + p[1].z + p[2].z + p[3].z) >> 2;
    if depth <= NEAR_Z || depth >= FAR_Z || quad_exploded(&p) {
        return;
    }
    // One slot nearer than the floor makes the painter draw the decal after
    // the ground, while genuinely nearer terrain still occludes it.
    let slot = depth_slot(depth).saturating_sub(1).max(1);
    ui_quad_blend_depth(
        [
            (p[0].x, p[0].y),
            (p[1].x, p[1].y),
            (p[2].x, p[2].y),
            (p[3].x, p[3].y),
        ],
        0,
        0,
        0,
        slot,
    );
}

#[inline]
fn facing_point(x: i32, z: i32, fx: i32, fz: i32, fwd: i32, side: i32) -> (i32, i32) {
    (x + fx * fwd - fz * side, z + fz * fwd + fx * side)
}

/// Half extents along world X and Z of a box whose half extents are `hf`
/// along the facing axis and `hs` across it. Facing is axis-aligned.
#[inline]
fn facing_span(fx: i32, fz: i32, hf: i32, hs: i32) -> (i32, i32) {
    let ax = fx.abs();
    let az = fz.abs();
    (ax * hf + az * hs, az * hf + ax * hs)
}

#[inline]
fn mob_accent(c: (u8, u8, u8), base: (u8, u8, u8), flash: bool) -> (u8, u8, u8) {
    if flash {
        base
    } else {
        c
    }
}

/// One species-specific detail box, in 1/1024 units of the mob's half-width
/// (`fwd`/`side`/`hf`/`hs`) and height (`y0`/`y1`). A nonzero `pct` shades
/// the mob's base hide by that percentage; bit 7 marks a hide-textured part
/// (the snout); otherwise `rgb` is an accent that falls back to the hit flash.
#[derive(Copy, Clone)]
struct MobPart {
    fwd: i16,
    side: i16,
    hf: i16,
    hs: i16,
    y0: i16,
    y1: i16,
    rgb: (u8, u8, u8),
    pct: u8,
}

/// Build a `MobPart` from readable thousandths of the mob's width/height.
const fn mp_scale(v: i16) -> i16 {
    (v as i32 * 1024 / 1000) as i16
}

const fn mp(
    fwd: i16,
    side: i16,
    hf: i16,
    hs: i16,
    y0: i16,
    y1: i16,
    rgb: (u8, u8, u8),
    pct: u8,
) -> MobPart {
    MobPart {
        fwd: mp_scale(fwd),
        side: mp_scale(side),
        hf: mp_scale(hf),
        hs: mp_scale(hs),
        y0: mp_scale(y0),
        y1: mp_scale(y1),
        rgb,
        pct,
    }
}

const QUAD_SNOUT: MobPart = mp(3000, 0, 315, 315, 630, 770, (0, 0, 0), 0x80);
const QUAD_PIG: [MobPart; 0] = [];
const QUAD_COW: [MobPart; 2] = [
    mp(2250, -581, 150, 131, 910, 1030, (224, 214, 190), 0),
    mp(2250, 581, 150, 131, 910, 1030, (224, 214, 190), 0),
];
const QUAD_SHEEP: [MobPart; 1] = [
    mp(0, 0, 1425, 950, 980, 1070, (236, 236, 230), 0),
];
const QUAD_WOLF: [MobPart; 4] = [
    QUAD_SNOUT,
    mp(2250, -413, 187, 169, 1000, 1140, (0, 0, 0), 68),
    mp(2250, 413, 187, 169, 1000, 1140, (0, 0, 0), 68),
    mp(-1950, 0, 280, 280, 750, 1000, (0, 0, 0), 68),
];
const CHICKEN_PARTS: [MobPart; 4] = [
    mp(0, -1175, 750, 175, 450, 650, (0, 0, 0), 86),
    mp(0, 1175, 750, 175, 450, 650, (0, 0, 0), 86),
    mp(1970, 0, 133, 133, 600, 780, (230, 180, 40), 0),
    mp(1570, 0, 60, 60, 500, 620, (200, 40, 40), 0),
];

/// One flat-shaded box positioned in mob-facing coordinates: `fwd` forward of
/// the mob's center, `side` across it, with half extents `hf`/`hs`. Lets every
/// species model work in all four axis-aligned facings without rotations.
#[allow(clippy::too_many_arguments)]
#[inline(never)]
#[optimize(size)]
fn emit_facing_box(
    cam: &Camera,
    x: i32,
    z: i32,
    fx: i32,
    fz: i32,
    fwd: i32,
    side: i32,
    hf: i32,
    hs: i32,
    y0: i32,
    y1: i32,
    base: (u8, u8, u8),
    count: &mut usize,
) {
    let (px, pz) = facing_point(x, z, fx, fz, fwd, side);
    let (hx, hz) = facing_span(fx, fz, hf, hs);
    emit_box(cam, px - hx, y0, pz - hz, px + hx, y1, pz + hz, base, count);
}

/// A species body box in facing coordinates, textured with the kind's hide
/// palette and falling back to flat `base` on hit/charge/fuse flashes.
#[allow(clippy::too_many_arguments)]
#[inline(never)]
#[optimize(size)]
fn emit_facing_body(
    cam: &Camera,
    x: i32,
    z: i32,
    fx: i32,
    fz: i32,
    fwd: i32,
    side: i32,
    hf: i32,
    hs: i32,
    y0: i32,
    y1: i32,
    base: (u8, u8, u8),
    face: u8,
    flash: bool,
    count: &mut usize,
) {
    let (px, pz) = facing_point(x, z, fx, fz, fwd, side);
    let (hx, hz) = facing_span(fx, fz, hf, hs);
    if flash {
        emit_box(cam, px - hx, y0, pz - hz, px + hx, y1, pz + hz, base, count);
    } else {
        emit_body_box(cam, px - hx, y0, pz - hz, px + hx, y1, pz + hz, face, count);
    }
}

/// A kind's textured face box in facing coordinates.
#[allow(clippy::too_many_arguments)]
#[inline(never)]
#[optimize(size)]
fn emit_facing_head(
    cam: &Camera,
    x: i32,
    z: i32,
    fx: i32,
    fz: i32,
    fwd: i32,
    side: i32,
    hf: i32,
    hs: i32,
    y0: i32,
    y1: i32,
    base: (u8, u8, u8),
    face: u8,
    fdir: usize,
    m: mob::MobView,
    count: &mut usize,
) {
    let (px, pz) = facing_point(x, z, fx, fz, fwd, side);
    let (hx, hz) = facing_span(fx, fz, hf, hs);
    emit_face_box(
        cam,
        px - hx,
        y0,
        pz - hz,
        px + hx,
        y1,
        pz + hz,
        base,
        face,
        fdir,
        m,
        count,
    );
}

/// Emit a table of species-detail boxes in one shared loop. `y_shift` moves
/// the whole set (a sitting wolf's lower head/ears/tail).
#[allow(clippy::too_many_arguments)]
#[inline(never)]
#[optimize(size)]
fn emit_mob_parts(
    cam: &Camera,
    x: i32,
    z: i32,
    fx: i32,
    fz: i32,
    hw: i32,
    h: i32,
    y_shift: i32,
    parts: &[MobPart],
    base: (u8, u8, u8),
    face: u8,
    fdir: usize,
    uv: u32,
    flash: bool,
    count: &mut usize,
) {
    let mut i = 0;
    while i < parts.len() {
        let p = parts[i];
        let fwd = (p.fwd as i32 * hw + 512) >> 10;
        let side = (p.side as i32 * hw + 512) >> 10;
        let hf = (p.hf as i32 * hw + 512) >> 10;
        let hs = (p.hs as i32 * hw + 512) >> 10;
        let y0 = y_shift + ((p.y0 as i32 * h + 512) >> 10);
        let y1 = y_shift + ((p.y1 as i32 * h + 512) >> 10);
        if p.pct & 0x80 != 0 {
            // The snout face shows the muzzle part of the species' face tile;
            // its other sides are flat base colour like a head.
            let (px, pz) = facing_point(x, z, fx, fz, fwd, side);
            let (hx, hz) = facing_span(fx, fz, hf, hs);
            emit_head_box_dir(
                cam, px - hx, y0, pz - hz, px + hx, y1, pz + hz,
                base, face, fdir, uv, count,
            );
        } else {
            let col = if p.pct != 0 {
                psx_math::color::scale_rgb(base, p.pct as i32, 100)
            } else {
                mob_accent(p.rgb, base, flash)
            };
            emit_facing_box(
                cam, x, z, fx, fz, fwd, side, hf, hs, y0, y1, col, count,
            );
        }
        i += 1;
    }
}

#[inline(never)]
#[optimize(size)]
fn render_mob(cam: &Camera, m: mob::MobView, count: &mut usize) {
    let (mut hw, mut h) = mob::dims(m.kind);
    if m.kind == mob::SAPPER && m.swell != 0 {
        let g = (m.swell as i32 * hw) >> 10;
        hw += g;
        h += g * 2;
    }
    if m.kind == mob::DRAGON {
        render_dragon(cam, m, hw, h, count);
        return;
    }
    render_mob_shadow(cam, m, hw);
    // A priming sapper flashes bright white; a mob struck in the last few
    // frames flashes red. hurt_cd was already being tracked and read by nothing.
    let base = if m.priming {
        (250, 250, 250)
    } else if m.hurt {
        let c = mob_color(m.kind);
        ((c.0 / 2).saturating_add(128), c.1 / 2, c.2 / 2)
    } else if m.charged {
        // Java's charged creeper wears a shimmering blue aura; this blinks
        // the body to it.
        (110, 190, 255)
    } else {
        mob_color(m.kind)
    };
    let legc = psx_math::color::scale_rgb(base, 72, 100);
    let flash = m.priming || m.hurt || m.charged;
    // Sapper, chicken, spider, flyers and quadrupeds have their own silhouettes
    // below; these remain the upright humanoid template.
    let biped = m.kind == mob::ZOMBIE
        || m.kind == mob::SKELETON
        || m.kind == mob::WRAITH
        || m.kind == mob::VILLAGER
        || m.kind == mob::CHARRED_SK;
    let (x, y, z) = (m.x, m.y, m.z);
    let face = mob_face_tile(m.kind);
    let (fdir, fx, fz) = facing_axis(m.facing);
    // Leg LOD: the old Manhattan test at 8 blocks dropped legs on a mob only 6
    // ahead and 6 to the side, and the body then stretched to the ground as a
    // legless slab at very ordinary range. True squared distance, twice as far.
    let (ddx, ddz) = (x - cam.x, z - cam.z);
    let legs = ddx * ddx + ddz * ddz < (16 * BLOCK) * (16 * BLOCK);
    // Flyers have no business standing on legs.
    let legs = legs && !mob::is_flyer(m.kind);
    if biped {
        let leg_h = h * 3 / 8; // Java bipeds are 0.375 legs, not 0.45
        let lw = hw / 2;
        let sw = if legs { gait(m.walk, hw, false) } else { 0 };
        let body_y0 = if legs { y + leg_h } else { y };
        let body_y1 = y + h * 13 / 16;
        // Arms. A zombie holds them straight out forward, which IS the zombie
        // read; everyone else hangs them at the sides and swings them against
        // the legs. Six quads a mob at 215 primitives a frame is nothing.
        let aw = hw / 3;
        let arm_y1 = body_y1 - h / 16;
        let arm_y0 = arm_y1 - h * 5 / 16;
        let zom = m.kind == mob::ZOMBIE;
        let mut s = -1;
        while s <= 1 {
            if legs {
                // Swing along the facing axis, the two legs in antiphase.
                emit_facing_box(
                    cam, x, z, fx, fz,
                    -s * sw, s * lw,
                    lw, lw,
                    y, y + leg_h,
                    legc, count,
                );
            }
            emit_facing_box(
                cam, x, z, fx, fz,
                if zom { hw } else { s * sw }, s * (hw + aw),
                aw, aw,
                arm_y0, arm_y1,
                legc, count,
            );
            s += 2;
        }
        // The body is wide across the way it faces, not along the map.
        emit_facing_body(
            cam, x, z, fx, fz,
            0, 0,
            lw, hw,
            body_y0, body_y1,
            base, face,
            flash || !mob_body_textured(m.kind),
            count,
        );
        let hh = hw * 3 / 4;
        emit_facing_head(
            cam, x, z, fx, fz,
            0, 0,
            hh, hh,
            body_y1, y + h,
            base, face, fdir, m, count,
        );
    } else if m.kind == mob::SAPPER {
        // Creeper silhouette: four short corner legs, a tall trunk and a big
        // head rather than the two-legged humanoid template. Its fuse swells
        // the body and head up to 1.5x just before detonation.
        let leg_h = h / 4;
        let lw = hw / 3;
        let f = hw - lw;
        if legs {
            let s1 = gait(m.walk, hw / 3, false);
            let s2 = gait(m.walk, hw / 3, true);
            let mut k = 0;
            while k < 4 {
                let front = if k < 2 { 1 } else { -1 };
                let right = if k & 1 == 0 { 1 } else { -1 };
                let sw2 = if (front > 0) == (right > 0) { s1 } else { s2 };
                emit_facing_box(
                    cam, x, z, fx, fz,
                    front * f + sw2, right * f,
                    lw, lw,
                    y, y + leg_h,
                    legc, count,
                );
                k += 1;
            }
        }
        let body_y0 = if legs { y + leg_h } else { y };
        let body_y1 = y + h * 2 / 3;
        emit_facing_body(
            cam, x, z, fx, fz,
            0, 0, hw, hw,
            body_y0, body_y1,
            base, face, flash, count,
        );
        let hh = hw * 3 / 4;
        emit_facing_head(
            cam, x, z, fx, fz,
            0, 0, hh, hh,
            body_y1, y + h,
            base, face, fdir, m, count,
        );
    } else if m.kind == mob::CHICKEN {
        // Two legs, small body, side wings, beak and a red wattle.
        let leg_h = h * 7 / 20;
        let lw = hw / 4;
        let leg_col = mob_accent((226, 190, 50), base, flash);
        if legs {
            let s = gait(m.walk, hw / 4, false);
            let side = hw * 2 / 5;
            let mut k = -1;
            while k <= 1 {
                let sw = if k < 0 { s } else { -s };
                emit_facing_box(
                    cam, x, z, fx, fz,
                    sw, k * side, lw, lw,
                    y, y + leg_h,
                    leg_col, count,
                );
                k += 2;
            }
        }
        let body_y0 = if legs { y + leg_h } else { y };
        let body_y1 = y + h * 3 / 4;
        let hf = hw + hw / 4;
        emit_facing_body(
            cam, x, z, fx, fz,
            0, 0, hf, hw,
            body_y0, body_y1,
            base, face, flash, count,
        );
        let hh = hw * 2 / 5;
        let hy0 = body_y1 - h / 4;
        emit_facing_head(
            cam, x, z, fx, fz,
            hf + hh * 4 / 5, 0, hh, hh,
            hy0, hy0 + h * 2 / 5,
            base, face, fdir, m, count,
        );
        emit_mob_parts(
            cam, x, z, fx, fz, hw, h, y,
            &CHICKEN_PARTS, base, face, fdir, uv4(0, 0, 16, 16), flash, count,
        );
    } else if m.kind == mob::SPIDER {
        // Two body segments and eight splayed legs.
        let body_col = mob_accent((44, 36, 42), base, flash);
        let leg_col = mob_accent((30, 26, 30), base, flash);
        emit_facing_box(
            cam, x, z, fx, fz,
            -hw * 9 / 20, 0, hw * 13 / 20, hw * 11 / 20,
            y + h / 6, y + h * 5 / 12,
            body_col, count,
        );
        emit_facing_head(
            cam, x, z, fx, fz,
            hw * 2 / 5, 0, hw * 2 / 5, hw * 2 / 5,
            y + h / 7, y + h / 3,
            base, face, fdir, m, count,
        );
        if legs {
            let mut k = 0;
            while k < 4 {
                let along = (k as i32 * 2 - 3) * hw / 6;
                let reach = hw * 19 / 20 + if k == 1 || k == 2 { hw / 4 } else { 0 };
                let inner = hw * 2 / 5;
                let side_c = inner + reach / 2;
                let half = reach / 2;
                let mut s = -1;
                while s <= 1 {
                    emit_facing_box(
                        cam, x, z, fx, fz,
                        along, s * side_c, hw / 10, half,
                        y + h / 8, y + h / 3,
                        leg_col, count,
                    );
                    s += 2;
                }
                k += 1;
            }
        }
    } else if mob::is_flyer(m.kind) {
        // Hovering flyers bob and spread wings; the Wailer is much wider.
        let bob = gait(m.walk, h / 12, false);
        let body_y0 = y + h / 4 + bob;
        let body_y1 = y + h * 3 / 4 + bob;
        emit_facing_body(
            cam, x, z, fx, fz,
            0, 0, hw * 9 / 10, hw * 7 / 10,
            body_y0, body_y1,
            base, face, flash, count,
        );
        let wing = psx_math::color::scale_rgb(base, 78, 100);
        let flare = if m.kind == mob::WAILER { 21 } else { 17 };
        let inner = hw * 6 / 10;
        let outer = hw * flare / 10;
        let side_c = (inner + outer) / 2;
        let half = (outer - inner) / 2;
        let wing_y0 = y + h * 42 / 100 + bob;
        let wing_y1 = y + h * 60 / 100 + bob;
        let mut s = -1;
        while s <= 1 {
            emit_facing_box(
                cam, x, z, fx, fz,
                0, s * side_c, hw * 55 / 100, half,
                wing_y0, wing_y1,
                wing, count,
            );
            s += 2;
        }
        let hh = hw * 9 / 20;
        emit_facing_head(
            cam, x, z, fx, fz,
            hw, 0, hh, hh,
            y + h * 40 / 100 + bob,
            y + h * 86 / 100 + bob,
            base, face, fdir, m, count,
        );
    } else {
        // Quadruped (pig, cow, sheep, wolf): long low body, four trotting legs,
        // head on the facing side, plus a species detail pass (snout, ears/tail,
        // horns, wool cap, pig nose).
        let leg_h = h * 2 / 5;
        let lw = hw / 3;
        let body_hf = hw + hw / 2;
        let body_hs = hw;
        let sitting = m.sit;
        if legs && !sitting {
            let s1 = gait(m.walk, hw / 2, false);
            let s2 = gait(m.walk, hw / 2, true);
            let f = body_hf - lw;
            let sd = hw - lw;
            let mut k = 0;
            while k < 4 {
                let front = if k < 2 { 1 } else { -1 };
                let right = if k & 1 == 0 { 1 } else { -1 };
                let sw = if (front > 0) == (right > 0) { s1 } else { s2 };
                emit_facing_box(
                    cam, x, z, fx, fz,
                    front * f + sw, right * sd,
                    lw, lw,
                    y, y + leg_h,
                    legc, count,
                );
                k += 1;
            }
        }
        let body_y0 = if legs && !sitting { y + leg_h } else { y };
        let body_y1 = if sitting { y + h * 3 / 4 } else { y + h };
        emit_facing_body(
            cam, x, z, fx, fz,
            0, 0, body_hf, body_hs,
            body_y0, body_y1,
            base, face, flash, count,
        );
        if sitting {
            // A sitting wolf's tail lies flat behind its loaf body.
            emit_facing_box(
                cam, x, z, fx, fz,
                -(body_hf + hw * 3 / 5), 0, hw * 3 / 10, hw * 3 / 10,
                y, y + hw * 2 / 5,
                base, count,
            );
        }
        let hh = hw * 3 / 4;
        let hy0 = body_y1 - h * 2 / 5;
        let hy1 = hy0 + h * 2 / 5;
        let head_fwd = body_hf + hh;
        emit_facing_head(
            cam, x, z, fx, fz,
            head_fwd, 0, hh, hh,
            hy0, hy1,
            base, face, fdir, m, count,
        );
        let parts: &[MobPart] = match m.kind {
            mob::COW => &QUAD_COW,
            mob::SHEEP => &QUAD_SHEEP,
            mob::WOLF => &QUAD_WOLF,
            _ => &QUAD_PIG,
        };
        let uv = match m.kind {
            mob::COW => uv4(3, 9, 13, 16),
            mob::WOLF => uv4(5, 9, 11, 15),
            _ => uv4(4, 8, 12, 14),
        };
        emit_mob_parts(
            cam, x, z, fx, fz, hw, h,
            y - if sitting { h / 4 } else { 0 },
            parts, base, face, fdir, uv, flash, count,
        );
    }
}

/// Head box whose textured face goes on the side the mob is FACING, instead of
/// always on +Z. Walking behind a pig used to show an anonymous pink box.
#[allow(clippy::too_many_arguments)]
#[optimize(size)]
fn emit_face_box(
    cam: &Camera,
    x0: i32,
    y0: i32,
    z0: i32,
    x1: i32,
    y1: i32,
    z1: i32,
    base: (u8, u8, u8),
    tile: u8,
    dir: usize,
    m: mob::MobView,
    count: &mut usize,
) {
    if m.priming || m.hurt || m.charged {
        emit_box(cam, x0, y0, z0, x1, y1, z1, base, count);
        return;
    }
    emit_head_box_dir(cam, x0, y0, z0, x1, y1, z1, base, tile, dir, uv4(0, 0, 16, 16), count);
}

/// An arrow in flight: a shaft along its velocity with a grey head, a thin
/// strip on the screen between where its tail and its tip project.
#[inline(never)]
#[optimize(size)]
fn emit_arrow(cam: &Camera, at: (i32, i32, i32), v: (i32, i32, i32), count: &mut usize) {
    let (vx, vy, vz) = (v.0 >> 8, v.1 >> 8, v.2 >> 8);
    let len = psx_math::int32::isqrt_i32(vx * vx + vy * vy + vz * vz).max(1);
    // A shaft 22 units long, the point at the arrow's own position.
    let (dx, dy, dz) = (vx * 22 / len, vy * 22 / len, vz * 22 / len);
    let Some(t) = project_world(cam, (at.0 - dx, at.1 - dy, at.2 - dz)) else {
        return;
    };
    let Some(h) = project_world(cam, at) else {
        return;
    };
    let (sx, sy) = ((h.x - t.x) as i32, (h.y - t.y) as i32);
    let n = (sx.abs() + sy.abs()).max(1);
    // A pixel and a half either side, two when it is close.
    let w = if h.z < 6 * BLOCK { 2 } else { 1 };
    let (px, py) = (-sy * w / n, sx * w / n);
    let depth = (t.z + h.z) >> 1;
    if depth <= 0 || depth >= FAR_Z || *count + 2 > MAX_MOB_QUADS {
        return;
    }
    let (sr, _, _) = face_tint(2);
    let s = sr as u32;
    let shade = |c: (u32, u32, u32)| {
        (
            (c.0 * s / 128) as u8,
            (c.1 * s / 128) as u8,
            (c.2 * s / 128) as u8,
        )
    };
    // The head is the last fifth of the shaft.
    let (mx, my) = (h.x as i32 - sx / 5, h.y as i32 - sy / 5);
    let mut k = 0;
    while k < 2 {
        let (ax, ay, bx, by, col) = if k == 0 {
            (t.x as i32, t.y as i32, mx, my, shade((150, 112, 66)))
        } else {
            (mx, my, h.x as i32, h.y as i32, shade((196, 196, 204)))
        };
        let e = if k == 0 { 0 } else { 1 };
        let pk = [
            ((ax + px) as i16, (ay + py) as i16),
            ((bx + px * (1 + e)) as i16, (by + py * (1 + e)) as i16),
            ((ax - px) as i16, (ay - py) as i16),
            ((bx - px * (1 + e)) as i16, (by - py * (1 + e)) as i16),
        ];
        let packet = QuadFlat::new(pk, col.0, col.1, col.2);
        unsafe {
            MOB_QUADS[RENDER_ARENA][*count] = packet;
            OT[RENDER_ARENA].insert(
                depth_slot(depth - k),
                &mut MOB_QUADS[RENDER_ARENA][*count] as *mut QuadFlat as *mut u32,
                QuadFlat::WORDS,
            );
        }
        *count += 1;
        k += 1;
    }
}

/// Render all live mobs as cuboid models into the OT./// Render all live mobs as cuboid models into the OT.
#[inline(never)]
#[optimize(size)]
fn render_mobs(cam: &Camera) {
    let mut count = 0usize;
    // The world pass leaves the GTE translation on its last CHUNK's origin;
    // mob/particle/pick projection is camera-relative and needs TR = 0.
    scene::load_translation(Vec3I32::new(0, 0, 0));
    unsafe {
        HEAD_N = 0;
        BODY_N = 0;
    }
    // The lab discs never test mob rendering, and their unprofiled layout
    // gives render_mob a deeper scratchpad stack than the 1 KiB region.
    #[cfg(not(any(
        feature = "block-lab",
        feature = "music-lab",
        feature = "save-lab",
        feature = "torch-lab"
    )))]
    {
        let mut i = 0;
        while i < mob::CAP {
            let m = mob::get(i);
            if m.alive {
                let dx = (m.x - cam.x).abs();
                let dz = (m.z - cam.z).abs();
                if dx + dz <= FAR_Z + 4 * BLOCK
                    && regions::column_shown(world_to_block_x(m.x), world_to_block_z(m.z))
                {
                    render_mob(cam, m, &mut count);
                }
            }
            i += 1;
        }
    }
    render_arrows(cam, &mut count);
    crate::vehicle::render(cam, &mut count);
    tnt::render(cam, &mut count);
}

/// Arrows as small dark boxes.
#[inline(never)]
#[optimize(size)]
fn render_arrows(cam: &Camera, count: &mut usize) {
    let mut j = 0;
    while j < mob::arrow_cap() {
        let (alive, ax, ay, az) = mob::arrow_view(j);
        if alive {
            let dx = (ax - cam.x).abs();
            let dz = (az - cam.z).abs();
            if dx + dz <= FAR_Z + 4 * BLOCK {
                emit_arrow(cam, (ax, ay, az), mob::arrow_vel(j), count);
            }
        }
        j += 1;
    }
}

// ---- Cross-sprite plants: wheat + saplings as X-billboards ----
const CROSS_PLANTS: bool = true; // false = old cube rendering (A/B knob)
/// Inside this squared distance a plant draws both diagonals; past it, one.
/// 8 blocks -- beyond that a cross sprite is a few pixels wide.
const PLANT_SINGLE_D2: i32 = (8 * BLOCK) * (8 * BLOCK);
const MAX_PLANT_QUADS: usize = 256; // quads a frame across plants, shapes and dust
/// Quads kept back from the cross-sprite plants for shaped blocks and dust: a
/// meadow's tufts, drawn first in chunk order, must not starve a door. Leaves
/// 192 for cross plants.
const SHAPE_RESERVE: usize = 64;
/// Cross-sprite plants get their own 192-quad budget; the other 64 stay
/// available for shaped blocks and drops even when they were emitted first.
const CROSS_PLANT_QUADS: usize = MAX_PLANT_QUADS - SHAPE_RESERVE;
/// Adaptive cross-sprite distance: when the cross-plant quads get near their
/// budget (shaped blocks and drops do not count), shrink the far plant radius
/// quickly; only grow it back after staying well under the budget for a while,
/// so distance changes do not flicker while walking through a dense field. The
/// scale is a Q8 factor of the linear far radius (256 = full PLANT_SPRITE_FAR).
const PLANT_SCALE_MAX: u16 = 256;
const PLANT_SCALE_MIN: u16 = 64;
const PLANT_HIGH_WATER: usize = 188; // ~98% of the 192 cross-plant budget
const PLANT_LOW_WATER: usize = 120; // ~62% -- a wide hysteresis band
const PLANT_RELAX_FRAMES: u16 = 60; // grow one step only after ~2 s below low
static mut PLANT_SCALE: u16 = PLANT_SCALE_MAX;
static mut PLANT_RELAX: u16 = 0;
static mut PLANT_CROSS_N: usize = 0;
static mut PLANT_QUADS: [[QuadTexturedMaterial; MAX_PLANT_QUADS]; RENDER_ARENAS] =
    [[EMPTY_QUAD; MAX_PLANT_QUADS], [EMPTY_QUAD; MAX_PLANT_QUADS]];
static mut PLANT_N: usize = 0;

#[inline(always)]
fn plant_scaled_far(base_far: i32, scale_q8: u16) -> i32 {
    (base_far * scale_q8 as i32) >> 8
}

/// Update the adaptive cross-plant distance after a frame. Kept out of line so
/// the hot plant-render frame keeps its old scratchpad stack and code size.
#[inline(never)]
#[optimize(size)]
fn plant_adaptive_update(used: usize) {
    unsafe {
        if used >= PLANT_HIGH_WATER {
            PLANT_RELAX = 0;
            let next = (PLANT_SCALE as i32 * 7 / 8).max(PLANT_SCALE_MIN as i32);
            PLANT_SCALE = next as u16;
        } else if used < PLANT_LOW_WATER {
            if PLANT_SCALE < PLANT_SCALE_MAX {
                if PLANT_RELAX >= PLANT_RELAX_FRAMES {
                    PLANT_SCALE = (PLANT_SCALE + 16).min(PLANT_SCALE_MAX);
                    PLANT_RELAX = 0;
                } else {
                    PLANT_RELAX += 1;
                }
            } else {
                PLANT_RELAX = 0;
            }
        } else {
            PLANT_RELAX = 0;
        }
        world::PLANT_SPRITE_FAR_LIMIT = plant_scaled_far(PLANT_SPRITE_FAR, PLANT_SCALE);
    }
}

fn plant_adaptive_reset() {
    unsafe {
        PLANT_SCALE = PLANT_SCALE_MAX;
        PLANT_RELAX = 0;
        PLANT_CROSS_N = 0;
        world::PLANT_SPRITE_FAR_LIMIT = PLANT_SPRITE_FAR;
    }
}

fn plant_tile(blk: u8) -> u8 {
    match blk {
        WHEAT => tex::T_CROP_YOUNG,
        WHEAT_RIPE => tex::T_CROP_RIPE,
        FLOWER_R => tex::T_FLOWER_R,
        FLOWER_Y => tex::T_FLOWER_Y,
        TALL_GRASS => tex::T_TALLGRASS,
        SUGAR_CANE => tex::T_CROP_YOUNG,
        FIRE => tex::T_FIRE,
        PORTAL | VOID_PORTAL => tex::T_PORTAL,
        EMBER_CAP => tex::T_CROP_RIPE,
        _ => tex::T_SAPLING_CROSS, // SAPLING
    }
}

/// The cross plants' sphere-vs-frustum test, for a whole shaped cell.
#[inline(never)]
fn cell_in_view(cam: &Camera, wx: i32, wy: i32, wz: i32) -> bool {
    let c = scene::transform_vertex_scheduled(Vec3I16::new(
        (wx + BLOCK / 2 - cam.x) as i16,
        (wy + BLOCK / 2 - cam.y) as i16,
        (wz + BLOCK / 2 - cam.z) as i16,
    ));
    let zs = c.z + BLOCK;
    zs >= 0
        && (c.y.abs() - BLOCK) * PROJ_H <= zs * 200
        && (c.x.abs() - BLOCK) * PROJ_H <= zs * proj_cx() as i32
}

/// Shaped blocks this close (in all three axes) get the quad budget first.
const NEAR_SHAPE: i32 = 6 * BLOCK;

#[inline]
fn near_shape(cam: &Camera, wx: i32, wy: i32, wz: i32) -> bool {
    (wx + BLOCK / 2 - cam.x).abs() < NEAR_SHAPE
        && (wy + BLOCK / 2 - cam.y).abs() < NEAR_SHAPE
        && (wz + BLOCK / 2 - cam.z).abs() < NEAR_SHAPE
}

/// Draw cross-sprite plants as depth-sorted X-billboards: two diagonal textured
/// quads per cell with a transparent (texel-0) background. Runs after the world
/// pass (so it resets TR = 0) and before OT.submit, so terrain occludes plants.
#[inline(never)]
#[optimize(speed)]
fn render_plants(cam: &Camera, tick: u32) {
    if !CROSS_PLANTS {
        return;
    }
    scene::load_translation(Vec3I32::new(0, 0, 0)); // camera-relative, like mobs
    unsafe { PLANT_N = 0 };
    render_drops(cam, tick);
    let bt = unsafe { &BLOCK_TEX };
    let tint = face_tint(2); // top-face shade -> plants track day/night light
    let mut cross_n = 0usize;
    // Pass 0: nearby shapes only. Pass 1: everything else.
    let mut pass = 0;
    while pass < 2 {
    world::for_plants(cam, PLANT_SPRITE_FAR, |blk, wx, wy, wz| {
        if pass == 0 && !(is_small_block(blk) && near_shape(cam, wx, wy, wz)) {
            return;
        }
        let cdx = wx + BLOCK / 2 - cam.x;
        let cdz = wz + BLOCK / 2 - cam.z;
        if is_small_block(blk) {
            // Solid shapes, not billboards: no near-cull (you can stand on one)
            // and they draw as far as the terrain does.
            if pass == 1 && near_shape(cam, wx, wy, wz) {
                return;
            }
            if !cell_in_view(cam, wx, wy, wz) {
                return;
            }
            if kind_of(blk) == WIRE {
                emit_wire(cam, wx, wy, wz);
            } else {
                emit_shape(cam, blk, wx, wy, wz);
            }
            return;
        }
        if blk == PORTAL || blk == VOID_PORTAL {
            emit_portal(cam, blk, wx, wy, wz);
            return;
        }
        // Cull a plant you're standing on: its near billboard edge blows up to
        // fill the screen, and a meadow of them overlaps into a coloured mess.
        let plant_d2 = cdx * cdx + cdz * cdz;
        if plant_d2 < NEAR_PLANT_D2 {
            return;
        }
        // The chunk gate now reaches 20 blocks for built shapes; a cross sprite
        // that far out is a couple of pixels, so drop it here.
        if plant_d2 > PLANT_SPRITE_FAR_D2 {
            return;
        }
        // ONE quad past PLANT_SINGLE_D2, two inside it. A cross sprite is two
        // vertical quads on the cell diagonals, which is what Java does and what
        // makes a plant read from any angle -- but at 320x240 a distant plant is
        // a handful of pixels and the second diagonal adds nothing you can see.
        //
        // Kept, but do not expect much: measured on the green spawn this moved
        // the world pass 971,303 -> 959,953 and the frame 18.6 -> 18.8 fps.
        // Controlled builds later showed decorations as a whole add ~181K
        // cycles; the second diagonal is simply a small share of their cost.
        // Improving plants means reducing the per-plant projection work, not
        // shaving the already-tiny distant half of each cross.
        let near_enough = plant_d2 < PLANT_SINGLE_D2;
        let ncross = if near_enough { 2 } else { 1 };
        if cross_n + 2 > CROSS_PLANT_QUADS || unsafe { PLANT_N } + 2 > MAX_PLANT_QUADS {
            return;
        }
        // Sphere-vs-frustum on the cell centre, one GTE MVMVA (the rotation is
        // loaded, TR is zero). A plant behind the camera or off to the side
        // used to be projected corner by corner and, if a corner sat inside
        // the GTE near band, handed to the software clipper; in a meadow that
        // is most of the plants around you. Same bounds as the face cull.
        {
            let c = scene::transform_vertex_scheduled(Vec3I16::new(
                cdx as i16,
                (wy + BLOCK / 2 - cam.y) as i16,
                cdz as i16,
            ));
            let r = BLOCK;
            if c.z + r < 0 {
                return;
            }
            let zs = c.z + r;
            if (c.y.abs() - r) * PROJ_H > zs * 200 || (c.x.abs() - r) * PROJ_H > zs * proj_cx() as i32 {
                return;
            }
        }
        let tile = plant_tile(blk);
        let (tux, tuy) = tex::tile_uv(tile);
        let win = TextureWindow::power_of_two_tile(tux, tuy, 16, 16);
        let mat = TextureMaterial::opaque(bt.clut[tile as usize], bt.tpage, tint)
            .with_texture_window(win);
        let (x0, x1) = (wx, wx + BLOCK);
        let (y0, y1) = (wy, wy + BLOCK);
        let (z0, z1) = (wz, wz + BLOCK);
        // Two vertical quads on the cell diagonals. Corner order
        // (top-left, top-right, bottom-left, bottom-right) matches the UVs.
        let mut c = 0;
        while c < ncross {
            let verts = if c == 0 {
                [(x0, y1, z0), (x1, y1, z1), (x0, y0, z0), (x1, y0, z1)]
            } else {
                [(x0, y1, z1), (x1, y1, z0), (x0, y0, z1), (x1, y0, z0)]
            };
            let Some(p) = project_quad_gte(cam, &verts) else {
                c += 1;
                continue;
            };
            let depth = (p[0].z + p[1].z + p[2].z + p[3].z) >> 2;
            // Backstop the near-cull: skip any quad still spanning far more than
            // a sane close billboard (would draw as a full-screen explosion).
            if depth < FAR_Z && !quad_exploded(&p) {
                let slot = depth_slot(depth);
                let packet = QuadTexturedMaterial::with_material(
                    [
                        (p[0].x, p[0].y),
                        (p[1].x, p[1].y),
                        (p[2].x, p[2].y),
                        (p[3].x, p[3].y),
                    ],
                    [(0, 0), (16, 0), (0, 16), (16, 16)],
                    mat,
                );
                unsafe {
                    let n = PLANT_N;
                    PLANT_QUADS[RENDER_ARENA][n] = packet;
                    OT[RENDER_ARENA].insert(
                        slot,
                        &mut PLANT_QUADS[RENDER_ARENA][n] as *mut QuadTexturedMaterial as *mut u32,
                        QuadTexturedMaterial::WORDS,
                    );
                    PLANT_N = n + 1;
                }
                cross_n += 1;
            }
            c += 1;
        }
    });
        pass += 1;
    }
    unsafe { PLANT_CROSS_N = cross_n };
}

/// Where the sheet's two faces sit across the frame's cell, in world units.
/// Java's portal block model is a slab from 6/16 to 10/16 of the cell with
/// only its two broad faces drawn (models/block/nether_portal_ns.json and
/// _ew.json in the vanilla jar), so you look through two layers of swirl.
const PORTAL_FACES: [i32; 2] = [BLOCK * 6 / 16, BLOCK * 10 / 16];
/// Sim ticks per swirl step: a turn of tex::PORTAL_FRAMES steps takes 1.5 s.
const PORTAL_STEP_TICKS: u32 = ms(100) as u32;
/// How far in front of the sheet's nearest corner it sorts, in depth units.
/// The frame's inner faces meet the sheet along its edges, so their OT depth
/// is never nearer than that corner; sorting the sheet just ahead of it puts
/// it over the frame's far half, as a depth buffer would.
const PORTAL_SORT_BIAS: i32 = 4;

/// A whole portal sheet, emitted from its lower-left cell (the other cells
/// return at once): two blended faces through the middle of the frame, each
/// clipped to what the frame lets you see and cut at block lines so the swirl
/// stays square on every cell.
///
/// Clipping is what keeps the sheet inside the obsidian. Seen from in front,
/// a point on a face is visible exactly when the ray to it passes through the
/// frame's near opening, so each face is cut to that opening projected from
/// the eye onto the face's plane. The frame's inner faces then never overlap
/// the clipped sheet except where they lie behind it, so the sheet sorts in
/// front of them all. A camera inside the frame's slab sees the sheet only
/// from within the opening; anywhere else in the slab the frame hides it.
///
/// Built for size, with the lookups and the projection out of line: speed
/// tuned and inlined it came to 6.9 KB, more than the 4 KB I-cache, for a
/// function that runs a few hundred instructions a frame. Measured on the
/// portal-views route the 2 KB build is no slower.
#[inline(never)]
#[optimize(size)]
fn emit_portal(cam: &Camera, blk: u8, wx: i32, wy: i32, wz: i32) {
    let (bx, by, bz) = (
        world_to_block_x(wx),
        world_to_block_y(wy),
        world_to_block_z(wz),
    );
    // Cheapest rejections first: every block lookup walks a column's runs,
    // and only one cell of the sheet draws.
    if sheet_at(bx, by - 1, bz, blk)
        || sheet_at(bx - 1, by, bz, blk)
        || sheet_at(bx, by, bz - 1, blk)
    {
        return;
    }
    let along_x = sheet_at(bx + 1, by, bz, blk);
    let (ax, az) = if along_x { (1, 0) } else { (0, 1) };
    let mut w = 1;
    while w < 8 && sheet_at(bx + ax * w, by, bz + az * w, blk) {
        w += 1;
    }
    let mut h = 1;
    while h < 8 && sheet_at(bx, by + h, bz, blk) {
        h += 1;
    }
    // Portal space relative to the eye: u along the sheet, y up, n through it.
    let (eu, en) = if along_x {
        (cam.x, cam.z)
    } else {
        (cam.z, cam.x)
    };
    let u0 = if along_x { wx } else { wz } - eu;
    let n0 = if along_x { wz } else { wx } - en;
    let y0 = wy - cam.y;
    let (u1, y1, n1) = (u0 + w * BLOCK, y0 + h * BLOCK, n0 + BLOCK);
    let inside = n0 <= 0 && n1 >= 0;
    if inside && !(u0 < 0 && u1 > 0 && y0 < 0 && y1 > 0) {
        return;
    }
    let near = if n0 > 0 { n0 } else { n1 };
    let bt = unsafe { &BLOCK_TEX }; // by reference: this runs on the 1 KB plant stack
    let (tux, tuy) = tex::tile_uv(tex::T_PORTAL);
    let mat = TextureMaterial::blended(
        tex::portal_clut(bt, unsafe { SIM_TICK } / PORTAL_STEP_TICKS),
        bt.tpage,
        (128, 128, 128),
        BlendMode::Average,
    )
    .with_texture_window(TextureWindow::power_of_two_tile(tux, tuy, 16, 16));
    let first = unsafe { PLANT_N };
    let mut min_z = i32::MAX;
    // Nearer face first: the OT prepends, so it draws last, over the other.
    let mut f = 0;
    while f < 2 {
        let np = n0 + PORTAL_FACES[if n0 > 0 { f } else { 1 - f }];
        let (mut cu0, mut cu1, mut cy0, mut cy1) = (u0, u1, y0, y1);
        if !inside {
            // np / near >= 1: the opening seen from the eye, on this plane.
            cu0 = cu0.max(u0 * np / near);
            cu1 = cu1.min(u1 * np / near);
            cy0 = cy0.max(y0 * np / near);
            cy1 = cy1.min(y1 * np / near);
        }
        let mut col = 0;
        while col < w {
            let pu0 = cu0.max(u0 + col * BLOCK);
            let pu1 = cu1.min(u0 + (col + 1) * BLOCK);
            let mut row = 0;
            while pu0 < pu1 && row < h {
                let py0 = cy0.max(y0 + row * BLOCK);
                let py1 = cy1.min(y0 + (row + 1) * BLOCK);
                if py0 < py1 && unsafe { PLANT_N } < MAX_PLANT_QUADS {
                    // The piece's texels within its cell, v down from the top.
                    let (cu, cy) = (u0 + col * BLOCK, y0 + (row + 1) * BLOCK);
                    let uv = (
                        ((pu0 - cu) / 4) as u8,
                        ((pu1 - cu) / 4) as u8,
                        ((cy - py1) / 4) as u8,
                        ((cy - py0) / 4) as u8,
                    );
                    let rect = (pu0, pu1, py0, py1);
                    if let Some(z) = portal_piece(cam, along_x, eu, en + np, rect, uv, mat) {
                        min_z = min_z.min(z);
                    }
                }
                row += 1;
            }
            col += 1;
        }
        f += 1;
    }
    if min_z == i32::MAX {
        return;
    }
    let slot = depth_slot(min_z - PORTAL_SORT_BIAS);
    let mut i = first;
    while i < unsafe { PLANT_N } {
        unsafe {
            OT[RENDER_ARENA].insert(
                slot,
                &mut PLANT_QUADS[RENDER_ARENA][i] as *mut QuadTexturedMaterial as *mut u32,
                QuadTexturedMaterial::WORDS,
            );
        }
        i += 1;
    }
}

/// True when cell (x, y, z) holds `blk`. Out of line: inlined, each world
/// lookup in emit_portal is a whole column walk of code.
#[inline(never)]
fn sheet_at(x: i32, y: i32, z: i32, blk: u8) -> bool {
    get_block_i32(x, y, z) == blk
}

/// Project one clipped piece of a portal face into the plant pool: `rect` is
/// its u and y extent relative to the eye, `n` the face's world n. Returns
/// its nearest corner's depth, or None when it did not project. The caller
/// links it into the OT.
///
/// Out of line, like `sheet_at`, to keep emit_portal small.
#[inline(never)]
#[optimize(size)]
fn portal_piece(
    cam: &Camera,
    along_x: bool,
    eu: i32,
    n: i32,
    (pu0, pu1, py0, py1): (i32, i32, i32, i32),
    (tu0, tu1, tv0, tv1): (u8, u8, u8, u8),
    mat: TextureMaterial,
) -> Option<i32> {
    let corner = |u: i32, y: i32| {
        if along_x {
            (eu + u, cam.y + y, n)
        } else {
            (n, cam.y + y, eu + u)
        }
    };
    let verts = [
        corner(pu0, py1),
        corner(pu1, py1),
        corner(pu0, py0),
        corner(pu1, py0),
    ];
    let p = project_quad_gte(cam, &verts)?;
    let z = p[0].z.min(p[1].z).min(p[2].z).min(p[3].z);
    // Past FAR_SIDE_Z the terrain draws no side faces, so the frame round
    // the sheet is gone; a sheet hanging there alone reads as a glitch.
    if z >= FAR_SIDE_Z || quad_exploded(&p) {
        return None;
    }
    let packet = QuadTexturedMaterial::with_material(
        [
            (p[0].x, p[0].y),
            (p[1].x, p[1].y),
            (p[2].x, p[2].y),
            (p[3].x, p[3].y),
        ],
        [(tu0, tv0), (tu1, tv0), (tu0, tv1), (tu1, tv1)],
        mat,
    );
    unsafe {
        PLANT_QUADS[RENDER_ARENA][PLANT_N] = packet;
        PLANT_N += 1;
    }
    Some(z)
}

/// The parts of the shape being drawn (one at a time: out of the stack, which
/// is the 1 KB scratchpad under render_plants).
static mut SHAPE_PARTS: [shape::Part; shape::MAX_PARTS] = [shape::EMPTY; shape::MAX_PARTS];

/// A shaped block (shape.rs: slab, stairs, fence, door, bed, torch, lever,
/// ladder), drawn part by part into the same OT and quad pool as the plants.
/// Not `emit_box`: that one is flat-shaded (it draws mobs), and a grey cuboid
/// sitting in textured terrain reads as a placeholder.
#[inline(never)]
fn emit_shape(cam: &Camera, blk: u8, wx: i32, wy: i32, wz: i32) {
    let ps = unsafe { &mut *(&raw mut SHAPE_PARTS) };
    let n = shape::parts(blk, ps);
    // A redstone torch that has been turned off wears the dark head.
    let off = kind_of(blk) == RSTORCH
        && !redstone::torch_lit(
            world_to_block_x(wx),
            world_to_block_y(wy),
            world_to_block_z(wz),
        );
    let mut i = 0;
    while i < n {
        if off {
            let mut d = 0;
            while d < 6 {
                if ps[i].tile[d] == tex::T_RSTORCH {
                    ps[i].tile[d] = tex::T_RSTORCH_OFF;
                }
                d += 1;
            }
        }
        // A rail lies on the ground like dust does, so it sorts in front of
        // it; its two iron rails go over the wooden ties.
        let bias = match kind_of(blk) {
            RAIL if ps[i].tile[2] == tex::T_COBBLE => 48,
            RAIL => 40,
            _ => 0,
        };
        emit_part(cam, &ps[i], wx, wy, wz, bias);
        i += 1;
    }
    if bstate::is_sign(blk) {
        let (dx, dz) = (cam.x - wx - BLOCK / 2, cam.z - wz - BLOCK / 2);
        let d = dx * dx + dz * dz;
        unsafe {
            if d < SIGN_NEAR.0 {
                SIGN_NEAR = (d, wx, wy, wz, bstate::sign_slot(blk));
            }
        }
    }
}

/// How far off a sign's words are drawn, squared: past this they are smears.
const SIGN_READ: i32 = (6 * BLOCK) * (6 * BLOCK);
/// The nearest sign drawn this frame: distance squared, cell corner, slot.
static mut SIGN_NEAR: (i32, i32, i32, i32, u8) = (SIGN_READ, 0, 0, 0, 0);

/// The words on the nearest sign, on its board and sorted with the world. One
/// sign a frame: 64 letters are as much as the packet pool should give it.
#[inline(never)]
#[optimize(size)]
fn draw_sign_text(cam: &Camera, font: &FontAtlas) {
    let (d, wx, wy, wz, slot) =
        unsafe { core::mem::replace(&mut *(&raw mut SIGN_NEAR), (SIGN_READ, 0, 0, 0, 0)) };
    if d >= SIGN_READ {
        return;
    }
    let face = sign::face(slot);
    let f = (face & 3) as usize;
    let (fx, fz) = (bstate::FDX[f], bstate::FDZ[f]);
    // The board's front, from the middle of the cell (shape.rs), and its top.
    let (out, top) = if face & sign::WALL != 0 { (-23, 46) } else { (5, 58) };
    let (cx, cz) = (wx + BLOCK / 2 + fx * out, wz + BLOCK / 2 + fz * out);
    if (cam.x - cx) * fx + (cam.z - cz) * fz <= 0 {
        return; // seen from behind
    }
    // Letters as large as the text leaves room for on the 56 by 28 units of
    // the board: `wide` in quarter units, the lines used centred on it.
    let (mut rows, mut long) = (1, 1);
    let mut line = 0;
    while line < sign::LINES {
        let n = sign::line(slot, line).len() as i32;
        if n > 0 {
            rows = line as i32 + 1;
            long = long.max(n);
        }
        line += 1;
    }
    let pitch = (28 / rows).min(14);
    let wide = (224 / long).min(pitch * 3);
    let high = (pitch - 1).min(wide / 2);
    let mut line = 0;
    while line < sign::LINES {
        let text = sign::line(slot, line);
        let n = text.len() as i32;
        let y1 = wy + top - 14 + rows * pitch / 2 - line as i32 * pitch;
        line += 1;
        if n == 0 {
            continue;
        }
        let (hx, hz) = (-fz * n * wide / 8, fx * n * wide / 8);
        let Some(q) = project_quad_gte(
            cam,
            &[
                (cx - hx, y1, cz - hz),
                (cx + hx, y1, cz + hz),
                (cx - hx, y1 - high, cz - hz),
                (cx + hx, y1 - high, cz + hz),
            ],
        ) else {
            continue;
        };
        if quad_exploded(&q) || off_screen(&q) {
            continue;
        }
        let depth = (q[0].z + q[1].z + q[2].z + q[3].z) >> 2;
        text_run(font, 0, 0, text, (24, 20, 16), Some(&q));
        unsafe {
            let arena = RENDER_ARENA;
            ui_flush(
                &mut (*core::ptr::addr_of_mut!(OT))[arena],
                depth_slot((depth - 24).max(NEAR_Z)),
            );
        }
    }
}

/// The texture corners (TL, TR, BL, BR) of a top or bottom face turned `t`
/// quarter turns: what a rotated block's top wears.
fn turned_uv(u: (u8, u8), v: (u8, u8), t: u8) -> [(u8, u8); 4] {
    let tex = [(u.0, v.0), (u.1, v.0), (u.0, v.1), (u.1, v.1)];
    let order: [usize; 4] = match t & 3 {
        0 => [0, 1, 2, 3],
        1 => [1, 3, 0, 2],
        2 => [3, 2, 1, 0],
        _ => [2, 0, 3, 1],
    };
    [tex[order[0]], tex[order[1]], tex[order[2]], tex[order[3]]]
}

/// One box of a shape: each face that points at the camera.
#[inline(never)]
fn emit_part(cam: &Camera, p: &shape::Part, wx: i32, wy: i32, wz: i32, bias: i32) {
    let mut dir = 0usize;
    while dir < 6 {
        let tile = p.tile[dir];
        if tile != shape::NO_TILE {
            emit_part_face(cam, p, dir, wx, wy, wz, bias);
        }
        dir += 1;
    }
}

/// One face of a box, if the camera is on its side of it, cut from its tile.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn emit_part_face(
    cam: &Camera,
    p: &shape::Part,
    dir: usize,
    wx: i32,
    wy: i32,
    wz: i32,
    bias: i32,
) {
    let [bx0, by0, bz0, bx1, by1, bz1] = p.b;
    let (x0, y0, z0) = (
        wx + bx0 as i32 * 4,
        wy + by0 as i32 * 4,
        wz + bz0 as i32 * 4,
    );
    let (x1, y1, z1) = (
        wx + bx1 as i32 * 4,
        wy + by1 as i32 * 4,
        wz + bz1 as i32 * 4,
    );
    // Same backface test the cube pass uses: keep only the faces pointing at us.
    let facing = match dir {
        0 => cam.x > x1 - 8,
        1 => cam.x < x0 + 8,
        2 => cam.y > y1 - 8,
        3 => cam.y < y0 + 8,
        4 => cam.z > z1 - 8,
        _ => cam.z < z0 + 8,
    };
    if !facing {
        return;
    }
    let verts = match dir {
        0 => [(x1, y1, z1), (x1, y1, z0), (x1, y0, z1), (x1, y0, z0)],
        1 => [(x0, y1, z0), (x0, y1, z1), (x0, y0, z0), (x0, y0, z1)],
        2 => [(x0, y1, z0), (x1, y1, z0), (x0, y1, z1), (x1, y1, z1)],
        3 => [(x0, y0, z1), (x1, y0, z1), (x0, y0, z0), (x1, y0, z0)],
        4 => [(x0, y1, z1), (x1, y1, z1), (x0, y0, z1), (x1, y0, z1)],
        _ => [(x1, y1, z0), (x0, y1, z0), (x1, y0, z0), (x0, y0, z0)],
    };
    // Texels: the face's own extent, or a narrow strip.
    let (uu, vv): ((u8, u8), (u8, u8)) = match p.uv {
        shape::Uv::Auto => match dir {
            0 => ((16 - bz1, 16 - bz0), (16 - by1, 16 - by0)),
            1 => ((bz0, bz1), (16 - by1, 16 - by0)),
            2 => ((bx0, bx1), (bz0, bz1)),
            3 => ((bx0, bx1), (16 - bz1, 16 - bz0)),
            4 => ((bx0, bx1), (16 - by1, 16 - by0)),
            _ => ((16 - bx1, 16 - bx0), (16 - by1, 16 - by0)),
        },
        shape::Uv::Strip { u0, u1, top_v } => {
            if dir < 2 || dir > 3 {
                ((u0, u1), (16 - (by1 - by0), 16))
            } else {
                ((u0, u1), (top_v, top_v + (u1 - u0)))
            }
        }
    };
    let uvs = if dir == 2 || dir == 3 {
        turned_uv(uu, vv, p.turn)
    } else {
        [(uu.0, vv.0), (uu.1, vv.0), (uu.0, vv.1), (uu.1, vv.1)]
    };
    let tile = p.tile[dir];
    // A flame is its own light.
    let tint = if tile == tex::T_TORCH || tile == tex::T_RSTORCH {
        (128, 128, 128)
    } else {
        face_tint(dir)
    };
    push_world_quad(cam, &verts, uvs, tile, tint, bias);
}

/// One textured world quad into the plant pool and the OT, `bias` units nearer
/// than its own depth (decals lie on a surface that sorts about as deep).
#[inline(never)]
#[optimize(speed)]
fn push_world_quad(
    cam: &Camera,
    verts: &[(i32, i32, i32); 4],
    uvs: [(u8, u8); 4],
    tile: u8,
    tint: (u8, u8, u8),
    bias: i32,
) {
    if unsafe { PLANT_N } >= MAX_PLANT_QUADS {
        return;
    }
    let Some(q) = project_quad_gte(cam, verts) else {
        return;
    };
    let depth = (q[0].z + q[1].z + q[2].z + q[3].z) >> 2;
    if depth <= 0 || depth >= FAR_Z {
        return;
    }
    if off_screen(&q) {
        return;
    }
    let (tux, tuy) = tex::tile_uv(tile);
    let mat = {
        let bt = unsafe { &BLOCK_TEX };
        TextureMaterial::opaque(bt.clut[tile as usize], bt.tpage, tint).with_texture_window(
            TextureWindow::power_of_two_tile(tux, tuy, 16, 16),
        )
    };
    let packet = QuadTexturedMaterial::with_material(
        [
            (q[0].x, q[0].y),
            (q[1].x, q[1].y),
            (q[2].x, q[2].y),
            (q[3].x, q[3].y),
        ],
        uvs,
        mat,
    );
    unsafe {
        let n = PLANT_N;
        PLANT_QUADS[RENDER_ARENA][n] = packet;
        OT[RENDER_ARENA].insert(
            depth_slot((depth - bias).max(NEAR_Z)),
            &mut PLANT_QUADS[RENDER_ARENA][n] as *mut QuadTexturedMaterial as *mut u32,
            QuadTexturedMaterial::WORDS,
        );
        PLANT_N = n + 1;
    }
}

/// True when all four corners are past the same screen edge.
#[inline]
fn off_screen(q: &[Proj; 4]) -> bool {
    let (w, h) = (screen_w(), SCREEN_H as i16);
    (q[0].x < 0 && q[1].x < 0 && q[2].x < 0 && q[3].x < 0)
        || (q[0].x >= w && q[1].x >= w && q[2].x >= w && q[3].x >= w)
        || (q[0].y < 0 && q[1].y < 0 && q[2].y < 0 && q[3].y < 0)
        || (q[0].y >= h && q[1].y >= h && q[2].y >= h && q[3].y >= h)
}

/// Redstone dust: a dot and an arm to each side it joins, lying on the floor,
/// tinted from dark red (no power) to bright red (15) as Java does; a step up
/// climbs the side of the block it stands against.
#[inline(never)]
#[optimize(size)]
fn emit_wire(cam: &Camera, wx: i32, wy: i32, wz: i32) {
    let (bx, by, bz) = (
        world_to_block_x(wx),
        world_to_block_y(wy),
        world_to_block_z(wz),
    );
    let power = redstone::wire_power(bx, by, bz) as i32;
    let links = redstone::wire_links(bx, by, bz);
    // Java: r 0.4 + 0.6 p/15, g (p/15)^2 0.7 - 0.5, b (p/15)^2 0.6 - 0.7.
    let k = power * 256 / 15;
    let r = 102 + (154 * k >> 8);
    let g = ((k * k >> 8) * 179 >> 8) - 128;
    let b = ((k * k >> 8) * 154 >> 8) - 179;
    let day = face_tint(2);
    let lit = |c: i32, d: u8| -> u8 { (c.clamp(0, 255) * d as i32 / 255).min(255) as u8 };
    let tint = (lit(r, day.0), lit(g, day.1), lit(b, day.2));
    let y = wy + 1;
    let (x0, x1, z0, z1) = (wx, wx + BLOCK, wz, wz + BLOCK);
    let (mx, mz) = (wx + BLOCK / 2, wz + BLOCK / 2);
    push_world_quad(
        cam,
        &[(x0, y, z0), (x1, y, z0), (x0, y, z1), (x1, y, z1)],
        [(0, 0), (16, 0), (0, 16), (16, 16)],
        tex::T_WIRE_DOT,
        tint,
        40,
    );
    let mut d = 0;
    while d < 4 {
        if links[d] != 0 {
            // The arm: the half cell on that side, the band running along it.
            let along_x = d == 1 || d == 3;
            let (ax0, ax1, az0, az1) = match d {
                0 => (x0, x1, mz, z1), // +Z
                1 => (mx, x1, z0, z1), // +X
                2 => (x0, x1, z0, mz), // -Z
                _ => (x0, mx, z0, z1), // -X
            };
            let verts = [(ax0, y, az0), (ax1, y, az0), (ax0, y, az1), (ax1, y, az1)];
            let uvs = if along_x {
                // u along x: the near half of the tile for -X, the far half for +X.
                let (ua, ub) = if d == 1 { (8, 16) } else { (0, 8) };
                [(ua, 0), (ub, 0), (ua, 16), (ub, 16)]
            } else {
                // u along z.
                let (ua, ub) = if d == 0 { (8, 16) } else { (0, 8) };
                [(ua, 0), (ua, 16), (ub, 0), (ub, 16)]
            };
            push_world_quad(cam, &verts, uvs, tex::T_WIRE_LINE, tint, 40);
            if links[d] == 2 {
                // Up the side of the block it leans on, one unit off the face.
                let e = 1;
                let (vx0, vz0, vx1, vz1) = match d {
                    0 => (x0, z1 + e, x1, z1 + e),
                    1 => (x1 + e, z0, x1 + e, z1),
                    2 => (x0, z0 - e, x1, z0 - e),
                    _ => (x0 - e, z0, x0 - e, z1),
                };
                let verts = [
                    (vx0, wy + BLOCK, vz0),
                    (vx1, wy + BLOCK, vz1),
                    (vx0, wy, vz0),
                    (vx1, wy, vz1),
                ];
                // The line runs up: rows are the tile's u axis.
                push_world_quad(
                    cam,
                    &verts,
                    [(0, 0), (0, 16), (16, 0), (16, 16)],
                    tex::T_WIRE_LINE,
                    tint,
                    40,
                );
            }
        }
        d += 1;
    }
}

// ---- Particles: short-lived debris on block break and explosions ----
// ponytail: a fixed pool, no block collision (they just fall and fade), drawn
// immediate over the world (tiny + brief, so depth errors are unnoticeable).
// Positions and velocities are in quarter units, stepped once per sim tick.
// `spread` is still given in whole units per 30th of a second, the scale the
// call sites were written in.
const MAX_PARTICLES: usize = 40;
/// Particle gravity and air drag per sim tick: 42 blocks/s^2, and 15/16 of the
/// horizontal speed kept each tick.
const PART_GRAVITY: i32 = units::cbps2_q2(4219);
static mut PART_X: [i32; MAX_PARTICLES] = [0; MAX_PARTICLES];
static mut PART_Y: [i32; MAX_PARTICLES] = [0; MAX_PARTICLES];
static mut PART_Z: [i32; MAX_PARTICLES] = [0; MAX_PARTICLES];
static mut PART_VX: [i32; MAX_PARTICLES] = [0; MAX_PARTICLES];
static mut PART_VY: [i32; MAX_PARTICLES] = [0; MAX_PARTICLES];
static mut PART_VZ: [i32; MAX_PARTICLES] = [0; MAX_PARTICLES];
static mut PART_LIFE: [u8; MAX_PARTICLES] = [0; MAX_PARTICLES]; // 0 = dead
static mut PART_COL: [(u8, u8, u8); MAX_PARTICLES] = [(0, 0, 0); MAX_PARTICLES];

#[inline(never)]
fn spawn_particles(wx: i32, wy: i32, wz: i32, col: (u8, u8, u8), n: u32, seed: u32, spread: i32) {
    let mut spawned = 0u32;
    let mut i = 0usize;
    while i < MAX_PARTICLES && spawned < n {
        if unsafe { PART_LIFE[i] } == 0 {
            let h = seed.wrapping_add(spawned).wrapping_mul(2_654_435_761);
            unsafe {
                PART_X[i] = (wx + ((h & 0x1F) as i32 - 16)) << 2;
                PART_Y[i] = (wy + (((h >> 5) & 0x1F) as i32 - 16)) << 2;
                PART_Z[i] = (wz + (((h >> 10) & 0x1F) as i32 - 16)) << 2;
                // Units per 30th of a second are twice as many quarter units
                // per sim tick.
                PART_VX[i] = (((h >> 15) & 0x1F) as i32 - 16) * spread / 8;
                PART_VY[i] = ((((h >> 20) & 0x1F) as i32) * spread / 16 + 6) * 2;
                PART_VZ[i] = (((h >> 25) & 0x1F) as i32 - 16) * spread / 8;
                // 0.53 to 1.03 s.
                PART_LIFE[i] = (ms(533) + 2 * ((h >> 3) & 0xF) as i32) as u8;
                PART_COL[i] = col;
            }
            spawned += 1;
        }
        i += 1;
    }
}

fn tick_particles() {
    let mut i = 0usize;
    while i < MAX_PARTICLES {
        unsafe {
            if PART_LIFE[i] > 0 {
                PART_VY[i] -= PART_GRAVITY;
                PART_X[i] += PART_VX[i];
                PART_Y[i] += PART_VY[i];
                PART_Z[i] += PART_VZ[i];
                PART_VX[i] = PART_VX[i] * 15 / 16; // air drag
                PART_VZ[i] = PART_VZ[i] * 15 / 16;
                PART_LIFE[i] -= 1;
            }
        }
        i += 1;
    }
}

// ---- Item entities: mined blocks fall as pickups ----
// Breaking a block used to teleport it straight into the inventory, which
// skipped the most recognisable beat of Minecraft's core loop. Drops now pop
// out, fall, settle, and get collected when you walk over them.
//
// ponytail: a fixed pool, no stack merging, and a `rest` flag that drops a
// settled item to an age + pickup check per tick. Horizontal collision only
// runs while an item is still moving, so the steady-state cost of a floor
// covered in drops is a few compares.
const MAX_DROPS: usize = 24;
const DROP_HALF_W: i32 = 5;
const DROP_H: i32 = 10;
/// Horizontal reach of a pickup. Vanilla is one block; matching that means you
/// sweep up what you mined without having to stand on it.
// Java's pickup rule (minecraft.wiki, Item (entity)): the player's hitbox
// inflated by 1 block horizontally and 0.5 vertically collects any item whose
// own hitbox it touches -- there is NO magnet; the fly-to-player is a purely
// cosmetic animation after the item is already collected. The generous box is
// what makes vanilla pickup feel like attraction, so ours matches it:
// half-width 19 + 64 + the item's 6 = 89 units (~1.4 blocks) from centre.
const DROP_PICKUP_R: i32 = PLAYER_HALF_W + BLOCK + DROP_HALF_W;
/// The cosmetic zoom-to-player after collection, 0.27 s (Java animates
/// roughly this long; the item entity there never actually moves).
const DROP_FLY_FRAMES: u8 = ms(267) as u8;
/// 40 s. Vanilla is 5 minutes, but the pool is 24 and a player who
/// strip-mines would otherwise fill it and silently lose later drops.
const DROP_TTL: u16 = secs(40) as u16;
/// Java's 10 game ticks (half a second) before a dropped item can be
/// collected (minecraft.wiki/w/Item_(entity)).
const DROP_PICKUP_DELAY: u8 = units::java_ticks(10) as u8;
/// Drop gravity: the particles' pull, in quarter units a tick per tick.
const DROP_GRAVITY: i32 = PART_GRAVITY;

static mut DROP_ITEM: [u8; MAX_DROPS] = [AIR; MAX_DROPS]; // AIR = free slot
static mut DROP_N: [u16; MAX_DROPS] = [0; MAX_DROPS]; // stack size carried by the drop
static mut DROP_DUR: [u16; MAX_DROPS] = [0; MAX_DROPS]; // durability carried by tool drops
static mut DROP_FLY: [u8; MAX_DROPS] = [0; MAX_DROPS]; // >0: cosmetic zoom, frames left
static mut DROP_X: [i32; MAX_DROPS] = [0; MAX_DROPS];
static mut DROP_Y: [i32; MAX_DROPS] = [0; MAX_DROPS];
static mut DROP_Z: [i32; MAX_DROPS] = [0; MAX_DROPS];
static mut DROP_VX: [i32; MAX_DROPS] = [0; MAX_DROPS];
static mut DROP_VY: [i32; MAX_DROPS] = [0; MAX_DROPS];
static mut DROP_VZ: [i32; MAX_DROPS] = [0; MAX_DROPS];
static mut DROP_AGE: [u16; MAX_DROPS] = [0; MAX_DROPS];
static mut DROP_DELAY: [u8; MAX_DROPS] = [0; MAX_DROPS];
static mut DROP_REST: [bool; MAX_DROPS] = [false; MAX_DROPS];

/// Live item drops and particles, for the TNT lab's words.
#[cfg(feature = "fire-lab")]
pub fn lab_live_drops() -> i32 {
    let mut n = 0;
    let mut i = 0;
    while i < MAX_DROPS {
        if unsafe { DROP_ITEM[i] } != AIR {
            n += 1;
        }
        i += 1;
    }
    n
}

#[cfg(feature = "fire-lab")]
pub fn lab_live_particles() -> i32 {
    let mut n = 0;
    let mut i = 0;
    while i < MAX_PARTICLES {
        if unsafe { PART_LIFE[i] } != 0 {
            n += 1;
        }
        i += 1;
    }
    n
}

/// Spawn the drop for `block` at a world point, scattered by `seed`. Silently
/// does nothing for blocks that yield nothing (leaves, fluids, flowers) or when
/// the pool is full -- the same outcome the old direct-to-inventory path had for
/// a full stack.
fn spawn_drop(wx: i32, wy: i32, wz: i32, block: u8, seed: u32) {
    let item = drop_of(block);
    if item == AIR {
        return;
    }
    give_drop(wx, wy, wz, item, seed);
}

/// Spawn an already-resolved item (mob loot, sapling rolls) rather than a block
/// to run through `drop_of`. Returns the slot, or MAX_DROPS when the pool is full.
#[inline(never)]
#[optimize(size)]
fn give_drop(wx: i32, wy: i32, wz: i32, item: u8, seed: u32) -> usize {
    let item = normalize_item(item);
    if item == AIR || !inventory::is_valid_item(item) {
        return MAX_DROPS;
    }
    let mut i = 0usize;
    while i < MAX_DROPS {
        if unsafe { DROP_ITEM[i] } == AIR {
            let h = seed.wrapping_mul(2_654_435_761);
            unsafe {
                DROP_ITEM[i] = item;
                DROP_N[i] = 1;
                DROP_DUR[i] = 0;
                DROP_X[i] = wx << 2;
                DROP_Y[i] = wy << 2;
                DROP_Z[i] = wz << 2;
                // A small sideways pop, so a vein of ore does not stack every
                // drop in one column (quarter units a tick: up to 2.8 blocks/s
                // sideways, 5.6 up).
                DROP_VX[i] = (((h & 0x7) as i32) - 3) * 2;
                DROP_VY[i] = 12;
                DROP_VZ[i] = ((((h >> 3) & 0x7) as i32) - 3) * 2;
                DROP_AGE[i] = 0;
                DROP_DELAY[i] = DROP_PICKUP_DELAY;
                DROP_REST[i] = false;
                DROP_FLY[i] = 0;
            }
            return i;
        }
        i += 1;
    }
    MAX_DROPS
}

/// Lift any dropped item touching the block just placed at (bx, by, bz) up
/// onto its top (and on past any blocks above) so placing a block over a drop
/// never buries it. Settles the drop there.
#[inline(never)]
#[optimize(size)]
pub(crate) fn push_drops_up(bx: i32, by: i32, bz: i32) {
    let x0 = block_to_world_x(bx);
    let x1 = x0 + BLOCK;
    let y0 = by * BLOCK;
    let y1 = y0 + BLOCK;
    let z0 = block_to_world_z(bz);
    let z1 = z0 + BLOCK;
    let mut i = 0usize;
    while i < MAX_DROPS {
        unsafe {
            if DROP_ITEM[i] != AIR && DROP_FLY[i] == 0 {
                let dx = DROP_X[i] >> 2;
                let dy = DROP_Y[i] >> 2;
                let dz = DROP_Z[i] >> 2;
                if dx + DROP_HALF_W > x0
                    && dx - DROP_HALF_W < x1
                    && dz + DROP_HALF_W > z0
                    && dz - DROP_HALF_W < z1
                    && dy + DROP_H > y0
                    && dy < y1
                {
                    let mut top = y1;
                    let mut guard = 0;
                    while guard < world::CH + 4
                        && aabb_collides_dims(dx, top, dz, DROP_HALF_W, DROP_H)
                    {
                        top += BLOCK;
                        guard += 1;
                    }
                    DROP_Y[i] = top << 2;
                    DROP_VX[i] = 0;
                    DROP_VY[i] = 0;
                    DROP_VZ[i] = 0;
                    DROP_REST[i] = true;
                }
            }
        }
        i += 1;
    }
}

/// Spawn one dropped item entity at a world point with an explicit velocity.
/// Returns false only if the drop pool is full.
pub(crate) fn spawn_stack_drop(
    wx: i32,
    wy: i32,
    wz: i32,
    drop: inventory::ItemStack,
    seed: u32,
    vx: i32,
    vy: i32,
    vz: i32,
) -> bool {
    if drop.is_empty() {
        return false;
    }
    let spawned = give_drop(wx, wy, wz, drop.item, seed);
    if spawned >= MAX_DROPS {
        return false;
    }
    unsafe {
        DROP_N[spawned] = drop.count as u16;
        DROP_DUR[spawned] = drop.durability;
        DROP_VX[spawned] = vx;
        DROP_VY[spawned] = vy;
        DROP_VZ[spawned] = vz;
    }
    true
}

/// Spawn a whole stack as a dropped item entity in front of the player. Used
/// by inventory/container screens when CIRCLE is pressed with a carried stack.
#[optimize(size)]
pub(crate) fn spawn_player_drop(player: &Player, drop: inventory::ItemStack, seed: u32) -> bool {
    let sy = sincos::sin_q12(player.yaw) as i32;
    let cy = sincos::cos_q12(player.yaw) as i32;
    let wx = player.x + ((sy * 24) >> 12);
    let wz = player.z + ((cy * 24) >> 12);
    let wy = player.y + EYE_HEIGHT - 8;
    spawn_stack_drop(
        wx,
        wy,
        wz,
        drop,
        seed,
        (sy * 40) >> 12,
        18,
        (cy * 40) >> 12,
    )
}

/// Every drop slot is taken: add `st` to a lying stack of the same item and
/// bring that stack to (wx, wy, wz), so nothing is lost.
#[inline(never)]
#[optimize(size)]
fn join_drop(st: inventory::ItemStack, wx: i32, wy: i32, wz: i32) -> bool {
    let mut i = 0usize;
    while i < MAX_DROPS {
        unsafe {
            if DROP_ITEM[i] == st.item && DROP_DUR[i] == 0 && DROP_FLY[i] == 0 && st.durability == 0
            {
                DROP_N[i] = DROP_N[i].saturating_add(st.count as u16);
                DROP_X[i] = wx << 2;
                DROP_Y[i] = wy << 2;
                DROP_Z[i] = wz << 2;
                DROP_AGE[i] = 0;
                DROP_REST[i] = false;
                return true;
            }
        }
        i += 1;
    }
    false
}

/// Drop overflow from a full player inventory on the ground at the player's
/// current position (split into normal max-size stacks).
#[optimize(size)]
pub(crate) fn drop_overflow_item(item: u8, n: u16, durability: u16) {
    let item = normalize_item(item);
    if item == AIR || !inventory::is_valid_item(item) || n == 0 {
        return;
    }
    let max = inventory::item_max_stack(item) as u16;
    if max == 0 {
        return;
    }
    let (px, py, pz) = unsafe { tnt::PLAYER_POS };
    let mut left = n;
    let mut seed = item as u32
        ^ ((n as u32) << 8)
        ^ ((durability as u32) << 16);
    while left > 0 {
        let take = if left > max { max } else { left } as u8;
        let st = if durability > 0 {
            inventory::ItemStack::with_durability(item, take, durability)
        } else {
            inventory::ItemStack::new(item, take)
        };
        if !spawn_stack_drop(px, py + EYE_HEIGHT - 8, pz, st, seed, 0, 12, 0)
            && !join_drop(st, px, py + EYE_HEIGHT - 8, pz)
        {
            break;
        }
        left -= take as u16;
        seed = seed.wrapping_add(37);
    }
    mark_world_dirty();
}

/// SELECT: toss one of the held stack forward as a drop. Creative keeps the
/// stack; survival spends one and clears the slot when that was the last.
#[inline(never)]
#[optimize(size)]
fn drop_held(player: &mut Player, seed: u32) {
    let creative = crate::mode::creative();
    let held = held_stack();
    if held.is_empty() {
        return;
    }
    let mut slot = 0usize;
    while slot < MAX_DROPS && unsafe { DROP_ITEM[slot] } != AIR {
        slot += 1;
    }
    if slot >= MAX_DROPS {
        return;
    }
    let drop = if creative {
        inventory::ItemStack { item: held.item, count: 1, durability: held.durability }
    } else {
        unsafe { STOCK.selected_stack_mut().split(1) }
    };
    let sy = sincos::sin_q12(player.yaw) as i32;
    let cy = sincos::cos_q12(player.yaw) as i32;
    let wx = player.x + ((sy * 24) >> 12);
    let wz = player.z + ((cy * 24) >> 12);
    let wy = player.y + EYE_HEIGHT - 8;
    let spawned = give_drop(wx, wy, wz, drop.item, seed);
    if spawned < MAX_DROPS {
        unsafe {
            DROP_N[spawned] = drop.count as u16;
            DROP_DUR[spawned] = drop.durability;
            DROP_VX[spawned] = (sy * 40) >> 12;
            DROP_VZ[spawned] = (cy * 40) >> 12;
            DROP_VY[spawned] = 18;
        }
    }
    hotbar_sync(player);
    sfx::blip();
}

/// Hold SELECT: toss the rest of the held stack as one drop (survival only;
/// creative keeps its infinite stack and treats this as a single-item drop).
#[inline(never)]
#[optimize(size)]
fn drop_held_stack(player: &mut Player, seed: u32) {
    if held_stack().is_empty() || crate::mode::creative() {
        return;
    }
    let mut slot = 0usize;
    while slot < MAX_DROPS && unsafe { DROP_ITEM[slot] } != AIR {
        slot += 1;
    }
    if slot >= MAX_DROPS {
        return;
    }
    let drop = unsafe {
        let s = STOCK.selected_stack_mut();
        let taken = *s;
        *s = inventory::ItemStack::EMPTY;
        taken
    };
    let sy = sincos::sin_q12(player.yaw) as i32;
    let cy = sincos::cos_q12(player.yaw) as i32;
    let wx = player.x + ((sy * 24) >> 12);
    let wz = player.z + ((cy * 24) >> 12);
    let wy = player.y + EYE_HEIGHT - 8;
    let spawned = give_drop(wx, wy, wz, drop.item, seed);
    if spawned < MAX_DROPS {
        unsafe {
            DROP_N[spawned] = drop.count as u16;
            DROP_DUR[spawned] = drop.durability;
            DROP_VX[spawned] = (sy * 40) >> 12;
            DROP_VZ[spawned] = (cy * 40) >> 12;
            DROP_VY[spawned] = 18;
        }
    }
    hotbar_sync(player);
    sfx::blip();
}

/// Lightning burns up dropped items in its strike box, 3 blocks around the
/// bolt and from 3 below to 9 above (an item entity has 5 health and the bolt
/// deals 5). Items already flying to the player are in the inventory.
fn burn_drops(x: i32, y: i32, z: i32) {
    let r = 3 * BLOCK;
    let mut i = 0usize;
    while i < MAX_DROPS {
        unsafe {
            if DROP_ITEM[i] != AIR && DROP_FLY[i] == 0 {
                let (dx, dy, dz) = (
                    (DROP_X[i] >> 2) - x,
                    (DROP_Y[i] >> 2) - y,
                    (DROP_Z[i] >> 2) - z,
                );
                if dx.abs() <= r && dz.abs() <= r && dy >= -r && dy <= 9 * BLOCK {
                    spawn_particles(x + dx, y + dy, z + dz, (60, 60, 60), 4, i as u32, 12);
                    DROP_ITEM[i] = AIR;
                }
            }
        }
        i += 1;
    }
}

fn tick_drops(player: &Player) {
    let mut i = 0usize;
    while i < MAX_DROPS {
        let item = unsafe { DROP_ITEM[i] };
        if item == AIR {
            i += 1;
            continue;
        }
        unsafe {
            // Collected: the cosmetic zoom to the player's chest, as in Java
            // (where the entity never moves and the fly-in is client-side
            // animation). The item is already in the inventory; each frame
            // closes 1/n of the remaining gap, converging exactly.
            if DROP_FLY[i] > 0 {
                let n = DROP_FLY[i] as i32;
                DROP_X[i] += ((player.x << 2) - DROP_X[i]) / n;
                DROP_Y[i] += (((player.y + 60) << 2) - DROP_Y[i]) / n;
                DROP_Z[i] += ((player.z << 2) - DROP_Z[i]) / n;
                DROP_FLY[i] -= 1;
                if DROP_FLY[i] == 0 {
                    DROP_ITEM[i] = AIR;
                }
                i += 1;
                continue;
            }
            DROP_AGE[i] += 1;
            if DROP_AGE[i] >= DROP_TTL {
                DROP_ITEM[i] = AIR;
                i += 1;
                continue;
            }
            if DROP_DELAY[i] > 0 {
                DROP_DELAY[i] -= 1;
            }
            // No magnet: Java's item entity never moves toward the player
            // (minecraft.wiki/w/Item_(entity)); the pickup box below reaches it.
            if !DROP_REST[i] {
                // Axis at a time, reverting the axis that hits, so an item
                // sliding into a wall keeps the rest of its motion.
                // Quarter units; collision tests the whole-unit position.
                let (x, y, z) = (DROP_X[i], DROP_Y[i], DROP_Z[i]);
                DROP_VY[i] -= DROP_GRAVITY;
                let nx = x + DROP_VX[i];
                if aabb_collides_dims(nx >> 2, y >> 2, z >> 2, DROP_HALF_W, DROP_H) {
                    DROP_VX[i] = 0;
                } else {
                    DROP_X[i] = nx;
                }
                let nz = DROP_Z[i] + DROP_VZ[i];
                if aabb_collides_dims(DROP_X[i] >> 2, y >> 2, nz >> 2, DROP_HALF_W, DROP_H) {
                    DROP_VZ[i] = 0;
                } else {
                    DROP_Z[i] = nz;
                }
                let ny = y + DROP_VY[i];
                if aabb_collides_dims(DROP_X[i] >> 2, ny >> 2, DROP_Z[i] >> 2, DROP_HALF_W, DROP_H)
                {
                    // Landed (or bumped a ceiling). Only a downward stop counts
                    // as settled.
                    if DROP_VY[i] < 0 {
                        DROP_REST[i] = true;
                    }
                    DROP_VY[i] = 0;
                } else {
                    DROP_Y[i] = ny;
                }
                DROP_VX[i] = DROP_VX[i] * 15 / 16; // ground/air drag
                DROP_VZ[i] = DROP_VZ[i] * 15 / 16;
            }
            if DROP_DELAY[i] == 0 {
                let dx = ((DROP_X[i] >> 2) - player.x).abs();
                let dz = ((DROP_Z[i] >> 2) - player.z).abs();
                let dy = (DROP_Y[i] >> 2) - player.y;
                // Java's pickup box: the player's, half a block taller at
                // each end (minecraft.wiki/w/Item_(entity)).
                if dx <= DROP_PICKUP_R
                    && dz <= DROP_PICKUP_R
                    && dy > -BLOCK / 2 - DROP_H
                    && dy < PLAYER_HEIGHT + BLOCK / 2
                {
                    let n = unsafe { DROP_N[i] }.max(1);
                    let dur = unsafe { DROP_DUR[i] };
                    let left = inv_give_drop(item, n, dur);
                    if left == 0 {
                        DROP_FLY[i] = DROP_FLY_FRAMES;
                        sfx::pickup();
                    } else {
                        DROP_N[i] = left;
                    }
                }
            }
        }
        i += 1;
    }
}

/// Draw one dropped stack as a camera-facing item sprite in the shared plant
/// quad pool (drops render before plants, so they can never be starved by a
/// meadow). Icons carry the same tile, wool CLUT and tool/armour tint as the
/// inventory, lit by the current sky colour.
#[inline(never)]
#[optimize(size)]
fn emit_drop_sprite(cam: &Camera, item: u8, x: i32, y: i32, z: i32, tick: u32, i: usize) {
    let (cdx, cdz) = (x - cam.x, z - cam.z);
    if cdx * cdx + cdz * cdz < 16 * 16 || unsafe { PLANT_N } >= MAX_PLANT_QUADS {
        return;
    }
    let phase = ((tick >> 3).wrapping_add(i as u32 * 3) & 7) as i32;
    let bob = if phase < 4 { phase } else { 7 - phase };
    let yb = y + bob;
    let half = 8i32;
    let spin = sincos::cos_q12(((tick.wrapping_mul(45).wrapping_add(i as u32 * 700)) & 0x0FFF) as u16);
    if spin > -128 && spin < 128 {
        return;
    }
    let hx = (half * spin) >> 12;
    let rx = (cam.cy * hx) >> 12;
    let rz = (-cam.sy * hx) >> 12;
    let verts = [
        (x - rx, yb + half * 2, z - rz),
        (x + rx, yb + half * 2, z + rz),
        (x - rx, yb, z - rz),
        (x + rx, yb, z + rz),
    ];
    let Some(p) = project_quad_gte(cam, &verts) else {
        return;
    };
    let depth = (p[0].z + p[1].z + p[2].z + p[3].z) >> 2;
    if depth <= NEAR_Z || depth >= FAR_Z || quad_exploded(&p) {
        return;
    }
    let mat_id = icon_material(item);
    let tile = tex::material_tile(mat_id);
    let (tux, tuy) = tex::tile_uv(tile);
    let light = face_tint(2);
    let mut tint = light;
    let colour = if let Some((_, tier)) = inventory::tool_item_info(item) {
        Some(tool_tint(tier))
    } else {
        armor_piece(item).map(|(t, _)| armor_tint(t))
    };
    if let Some(c) = colour {
        let m = |base: u8, l: u8| (base as u16 * l as u16 / 128).min(255) as u8;
        tint = (m(c.0, light.0), m(c.1, light.1), m(c.2, light.2));
    }
    let mat = {
        let bt = unsafe { &BLOCK_TEX };
        TextureMaterial::opaque(bt.clut[mat_id as usize], bt.tpage, tint)
            .with_texture_window(TextureWindow::power_of_two_tile(tux, tuy, 16, 16))
    };
    let packet = QuadTexturedMaterial::with_material(
        [
            (p[0].x, p[0].y),
            (p[1].x, p[1].y),
            (p[2].x, p[2].y),
            (p[3].x, p[3].y),
        ],
        [(0, 0), (16, 0), (0, 16), (16, 16)],
        mat,
    );
    unsafe {
        let n = PLANT_N;
        PLANT_QUADS[RENDER_ARENA][n] = packet;
        OT[RENDER_ARENA].insert(
            depth_slot(depth),
            &mut PLANT_QUADS[RENDER_ARENA][n] as *mut QuadTexturedMaterial as *mut u32,
            QuadTexturedMaterial::WORDS,
        );
        PLANT_N = n + 1;
    }
}

/// Dropped item sprites, sorted into the world with the plants they share
/// their quad pool with. Vanilla bobs them; a 4-step triangle wave off the
/// frame counter is enough to read as alive.
#[inline(never)]
#[optimize(size)]
fn render_drops(cam: &Camera, tick: u32) {
    let mut i = 0usize;
    while i < MAX_DROPS {
        let item = unsafe { DROP_ITEM[i] };
        if item != AIR {
            let (x, y, z) = unsafe { (DROP_X[i] >> 2, DROP_Y[i] >> 2, DROP_Z[i] >> 2) };
            if (x - cam.x).abs() + (z - cam.z).abs() <= FAR_Z + 4 * BLOCK {
                emit_drop_sprite(cam, item, x, y, z, tick, i);
            }
        }
        i += 1;
    }
}

/// Project one camera-relative world point on the GTE (one RTPS; TR must be 0).
#[inline(always)]
fn project_point_gte(cam: &Camera, p: (i32, i32, i32)) -> Proj {
    let v = Vec3I16::new(
        (p.0 - cam.x) as i16,
        (p.1 - cam.y) as i16,
        (p.2 - cam.z) as i16,
    );
    let pr = scene::project_vertex_scheduled(v);
    Proj {
        x: pr.sx,
        y: pr.sy.clamp(-511, 511),
        z: pr.sz as i32,
    }
}

#[inline(never)]
fn render_particles(cam: &Camera) {
    // Lightning first: its ribbons link straight into world depth slots, so
    // no tail packet may be pending yet.
    weather::render_bolts(cam);
    // Runs after render_mobs, so the GTE translation is already 0
    // (camera-relative); each particle is one hardware RTPS.
    let mut i = 0usize;
    while i < MAX_PARTICLES {
        unsafe {
            if PART_LIFE[i] > 0 {
                let p = project_point_gte(cam, (PART_X[i] >> 2, PART_Y[i] >> 2, PART_Z[i] >> 2));
                if p.z >= GTE_NEAR as i32 && p.z <= FAR_Z {
                    let r = if p.z < 3 * BLOCK { 2 } else { 1 };
                    billboard(p.x, p.y, r, r, PART_COL[i]);
                }
            }
        }
        i += 1;
    }
}

fn block_particle_color(b: u8) -> (u8, u8, u8) {
    if is_wool(b) {
        return tex::WOOL_COLOR_RGB[wool_color(b) as usize];
    }
    match kind_of(b) {
        GRASS => (96, 150, 72),
        DIRT => (122, 86, 56),
        SAND => (204, 192, 142),
        WOOD => (140, 112, 72),
        SIGN => (178, 132, 76),
        LEAVES => (74, 120, 60),
        WATER | WATER_F1..=WATER_F7 => (70, 110, 200),
        SNOW => (232, 234, 244),
        LAVA | LAVA_F1..=LAVA_F3 | FIRE => (220, 110, 40),
        STONE | COAL_ORE | IRON_ORE | GOLD_ORE | DIAMOND_ORE => (132, 132, 132),
        _ => (140, 122, 102),
    }
}

/// Camera-space vertex used by the close-terrain clipper. UVs are Q8 so an
/// edge intersection does not snap to an integer texel until packet emission.
#[derive(Copy, Clone)]
struct ClipVert {
    x: i32,
    y: i32,
    z: i32,
    u: i32,
    v: i32,
    r: i32,
    g: i32,
    b: i32,
}

const EMPTY_CLIP_VERT: ClipVert = ClipVert {
    x: 0,
    y: 0,
    z: 0,
    u: 0,
    v: 0,
    r: 0,
    g: 0,
    b: 0,
};
const CLIP_VERT_CAP: usize = 12;
/// The near-cell clipper's two polygon buffers (384 bytes each) and its
/// projected polygon (144 bytes). They lived in the scratchpad, which made the
/// clipper's loads single-cycle; the face pass's STACK is worth more there
/// (its spill reloads were about 110K cycles of main-RAM stalls a frame
/// against roughly 24K for these buffers), so they are ordinary RAM now and
/// the scratchpad holds the face pass's stack (see world::FaceStack).
const CLIP_BYTES: usize = 2 * CLIP_VERT_CAP * core::mem::size_of::<ClipVert>()
    + CLIP_VERT_CAP * core::mem::size_of::<Proj>();
const _: () = assert!(CLIP_BYTES % 4 == 0 && core::mem::align_of::<ClipVert>() <= 4);
static mut CLIP_BUF: [u32; CLIP_BYTES / 4] = [0; CLIP_BYTES / 4];
/// The stack of every render phase that runs after the face pass, whose batch
/// and stack are dead by then: the whole scratchpad. The plant, mob, particle,
/// sky and HUD passes keep more live values than there are callee-saved
/// registers, and a spill reload from main RAM stalls about six cycles where
/// the scratchpad answers in one.
type FullStack = psx_rt::scratchpad::ScratchpadStack<0, 1024>;
#[inline(always)]
fn clip_a() -> usize {
    unsafe { core::ptr::addr_of_mut!(CLIP_BUF) as usize }
}
#[inline(always)]
fn clip_b() -> usize {
    clip_a() + CLIP_VERT_CAP * core::mem::size_of::<ClipVert>()
}
#[inline(always)]
fn clip_p() -> usize {
    clip_b() + CLIP_VERT_CAP * core::mem::size_of::<ClipVert>()
}
/// `clip_distance` with the plane known at compile time. The runtime-`plane`
/// form below compiled to a jump table inside the clipper's per-vertex loop
/// (an indirect branch plus the plane arithmetic per vertex per plane, about
/// 750 instructions of scanning per near cell); the six-way unroll in
/// `emit_clipped_cell` folds all of it.
#[inline(always)]
fn clip_distance_c<const P: usize>(p: &ClipVert) -> i32 {
    match P {
        0 => p.z - NEAR_Z,
        1 => FAR_Z - p.z,
        2 => PROJ_H * p.x + proj_cx() as i32 * p.z,
        3 => (screen_w() as i32 - proj_cx() as i32) * p.z - PROJ_H * p.x,
        4 => PROJ_H * p.y + CY as i32 * p.z,
        _ => (SCREEN_H as i32 - CY as i32) * p.z - PROJ_H * p.y,
    }
}

/// Sutherland-Hodgman against one compile-time plane; same arithmetic as
/// `clip_polygon_plane`.
#[inline(always)]
fn clip_polygon_plane_c<const P: usize>(
    src: &[ClipVert; CLIP_VERT_CAP],
    src_n: usize,
    dst: &mut [ClipVert; CLIP_VERT_CAP],
) -> usize {
    // The buffers are disjoint scratchpad regions. Capacity checks retain the
    // old clipper's bounded output policy; interpolation remains Q8.
    unsafe {
        clip_convex_plane::<_, _, true>(
            // SAFETY: src_n <= CLIP_VERT_CAP.
            core::slice::from_raw_parts(src.as_ptr(), src_n),
            dst,
            &CellPlane::<P>,
            ClipTraversal::PreviousToCurrent,
        )
    }
}

struct CellPlane<const P: usize>;
impl<const P: usize> AttributedClipPlane<ClipVert> for CellPlane<P> {
    type Distance = i32;
    #[inline(always)]
    fn distance(&self, _: usize, vertex: &ClipVert) -> i32 {
        clip_distance_c::<P>(vertex)
    }
    #[inline(always)]
    fn inside(&self, distance: i32) -> bool {
        distance >= 0
    }
    #[inline(always)]
    fn intersection(
        &self,
        _: usize,
        a: &ClipVert,
        da: i32,
        _: usize,
        b: &ClipVert,
        db: i32,
    ) -> ClipVert {
        clip_intersection(*a, *b, da, db)
    }
}

/// One plane of `emit_clipped_cell`: scan, and clip only when the polygon
/// straddles the plane, which `straddles` says is already known. Returns the
/// new vertex count, 0 when nothing is left.
#[inline(always)]
fn clip_cell_plane_c<'s, const P: usize>(
    a: &mut &'s mut [ClipVert; CLIP_VERT_CAP],
    b: &mut &'s mut [ClipVert; CLIP_VERT_CAP],
    n: usize,
    straddles: bool,
) -> usize {
    if !straddles {
        let mut any_inside = false;
        let mut any_outside = false;
        let mut scan = 0usize;
        while scan < n {
            // SAFETY: scan < n <= CLIP_VERT_CAP.
            if clip_distance_c::<P>(unsafe { a.get_unchecked(scan) }) >= 0 {
                any_inside = true;
            } else {
                any_outside = true;
            }
            scan += 1;
        }
        if !any_inside {
            return 0;
        }
        if !any_outside {
            return n;
        }
    }
    let out = clip_polygon_plane_c::<P>(a, n, b);
    if out < 3 {
        return 0;
    }
    core::mem::swap(a, b);
    out
}

#[inline]
fn clip_distance(p: &ClipVert, plane: usize) -> i32 {
    match plane {
        // Real camera plane. Software division is valid below the GTE's H/2
        // saturation point, so only actual eye-crossing geometry is removed.
        0 => p.z - NEAR_Z,
        1 => FAR_Z - p.z,
        // Screen x = CX + H*x/z, screen y = CY + H*y/z. Clipping in camera
        // space before the divide keeps every emitted coordinate inside the
        // GPU's signed 11-bit rails without distorting an endpoint.
        2 => PROJ_H * p.x + proj_cx() as i32 * p.z,
        3 => (screen_w() as i32 - proj_cx() as i32) * p.z - PROJ_H * p.x,
        4 => PROJ_H * p.y + CY as i32 * p.z,
        _ => (SCREEN_H as i32 - CY as i32) * p.z - PROJ_H * p.y,
    }
}

#[inline]
fn clip_intersection(a: ClipVert, b: ClipVert, da: i32, db: i32) -> ClipVert {
    let den = da - db;
    let t_q8 = (da << 8) / den;
    let lerp = |av: i32, bv: i32| -> i32 { av + (((bv - av) * t_q8) >> 8) };
    ClipVert {
        x: lerp(a.x, b.x),
        y: lerp(a.y, b.y),
        z: lerp(a.z, b.z),
        u: lerp(a.u, b.u),
        v: lerp(a.v, b.v),
        r: lerp(a.r, b.r),
        g: lerp(a.g, b.g),
        b: lerp(a.b, b.b),
    }
}

/// Clip a camera-space line segment against the same six planes as terrain.
///
/// Selection-box edges used to project their endpoints independently. If one
/// endpoint crossed the eye, the surviving endpoint could leave a long edge in
/// an unrelated screen position. Clipping the segment itself preserves the box
/// silhouette and never feeds a camera-plane endpoint to the divider.
fn clip_line_segment(mut a: ClipVert, mut b: ClipVert) -> Option<(ClipVert, ClipVert)> {
    let mut plane = 0usize;
    while plane < 6 {
        let da = clip_distance(&a, plane);
        let db = clip_distance(&b, plane);
        if da < 0 && db < 0 {
            return None;
        }
        if da < 0 {
            a = clip_intersection(a, b, da, db);
        } else if db < 0 {
            b = clip_intersection(a, b, da, db);
        }
        plane += 1;
    }
    Some((a, b))
}

/// PC-only: publish a software-projected world vertex's float screen position
/// and camera depth so geometry correction can draw clipped/near faces from
/// floating-point vertices with perspective-correct texturing.
#[inline]
fn pgxp_world_vertex(x: i16, y: i16, cam_x: i32, cam_y: i32, cam_z: i32) {
    #[cfg(not(target_arch = "mips"))]
    psx_io::ui::pgxp_record_world(x, y, cam_x, cam_y, cam_z, proj_cx(), CY, PROJ_H);
    #[cfg(target_arch = "mips")]
    {
        let _ = (x, y, cam_x, cam_y, cam_z);
    }
}

#[inline]
fn clip_quantized(p: &ClipVert) -> (i16, i16) {
    // Clipping guarantees NEAR_Z <= z <= FAR_Z, so use the renderer's 1/z
    // table just like project_world/clip_quad_near. The former two integer
    // divides per emitted vertex dominated the tessellated close-face path.
    // SAFETY: clipping keeps NEAR_Z <= z <= FAR_Z and RECIP_LEN = FAR_Z + 1.
    let r = unsafe { *(core::ptr::addr_of!(RECIP) as *const i32).add(p.z as usize) };
    let x = (proj_cx() as i32 + ((p.x * r) >> 16)).clamp(0, screen_w() as i32) as i16;
    let y = (CY as i32 + ((p.y * r) >> 16)).clamp(0, SCREEN_H as i32) as i16;
    (x, y)
}

#[inline]
fn clip_project(p: &ClipVert) -> Proj {
    let (x, y) = clip_quantized(p);
    pgxp_world_vertex(x, y, p.x, p.y, p.z);
    Proj { x, y, z: p.z }
}

#[inline]
fn pack_clip_color(p: &ClipVert) -> u32 {
    p.r.clamp(0, 255) as u32
        | ((p.g.clamp(0, 255) as u32) << 8)
        | ((p.b.clamp(0, 255) as u32) << 16)
}

#[inline]
fn pack_clip_uv(p: &ClipVert) -> u32 {
    ((p.u + 128) >> 8).clamp(0, 255) as u32 | ((((p.v + 128) >> 8).clamp(0, 255) as u32) << 8)
}

/// Clipper-buffer slots of a cell's corners: perimeter order (see set_clip_cell).
const CELL_TL: usize = 0;
const CELL_TR: usize = 1;
const CELL_BR: usize = 2;
const CELL_BL: usize = 3;

/// What an emit_near_face grid vertex depends on: the face's exact q12
/// camera-space planes (base + du*u + dv*v), its four AO corner weights and
/// the tint row of its light, dir and blend.
struct NearGrid {
    base: [i32; 3],
    du: [i32; 3],
    dv: [i32; 3],
    ao: [i32; 4],
    ao_flat: bool,
    uc: i32,
    vc: i32,
    denom: i32,
    row: &'static [u32; FOG_BANDS],
}

/// `near_pos` before its shift, so a step along the grid is an addition.
#[inline(always)]
fn near_raw(g: &NearGrid, u: usize, v: usize) -> [i32; 3] {
    let (ui, vi) = (u as i32, v as i32);
    [
        g.base[0] + g.du[0] * ui + g.dv[0] * vi,
        g.base[1] + g.du[1] * ui + g.dv[1] * vi,
        g.base[2] + g.du[2] * ui + g.dv[2] * vi,
    ]
}

#[inline(always)]
fn near_step(p: [i32; 3], d: [i32; 3]) -> [i32; 3] {
    [p[0] + d[0], p[1] + d[1], p[2] + d[2]]
}

#[inline(always)]
fn near_down(p: [i32; 3]) -> (i32, i32, i32) {
    (p[0] >> 12, p[1] >> 12, p[2] >> 12)
}

/// No clip codes worked out yet for a cell's edge.
const CODES_UNKNOWN: u32 = u32::MAX;

/// Camera-space position of grid point (u, v) of a near face.
#[inline(always)]
fn near_pos(g: &NearGrid, u: usize, v: usize) -> (i32, i32, i32) {
    let (ui, vi) = (u as i32, v as i32);
    (
        (g.base[0] + g.du[0] * ui + g.dv[0] * vi) >> 12,
        (g.base[1] + g.du[1] * ui + g.dv[1] * vi) >> 12,
        (g.base[2] + g.du[2] * ui + g.dv[2] * vi) >> 12,
    )
}

/// Which of the clipper's six planes (bit k = plane k, the order of
/// `clip_distance_c`) a camera-space point is inside of: the distance is not
/// negative. The same expressions as `clip_distance_c`, the screen terms
/// shared.
#[inline(always)]
fn clip_code(x: i32, y: i32, z: i32) -> u32 {
    let px = PROJ_H * x;
    let py = PROJ_H * y;
    ((z - NEAR_Z >= 0) as u32)
        | (((FAR_Z - z >= 0) as u32) << 1)
        | (((px + proj_cx() as i32 * z >= 0) as u32) << 2)
        | ((((screen_w() as i32 - proj_cx() as i32) * z - px >= 0) as u32) << 3)
        | (((py + CY as i32 * z >= 0) as u32) << 4)
        | ((((SCREEN_H as i32 - CY as i32) * z - py >= 0) as u32) << 5)
}

/// What the clipper will do with a cell whose four corners have these
/// `clip_code`s (and nothing else is known): `all` is the planes every corner
/// is inside of, `any` the planes at least one is inside of.
///
/// `emit_clipped_cell` scans the planes in order and leaves the polygon alone
/// while every corner is inside. So when no plane has a corner outside the
/// cell passes untouched (`CELL_INSIDE`), and when the first plane that has one
/// has every corner outside the cell is dropped there (`CELL_DROP`), before
/// any of it was shaded. Anything else needs the full clip.
const CELL_CLIP: u32 = 0;
const CELL_INSIDE: u32 = 1;
const CELL_DROP: u32 = 2;
#[inline(always)]
fn cell_verdict(all: u32, any: u32) -> u32 {
    let not_all = !all & 63;
    if not_all == 0 {
        return CELL_INSIDE;
    }
    let first = not_all & not_all.wrapping_neg();
    if any & first == 0 {
        CELL_DROP
    } else {
        CELL_CLIP
    }
}

/// Shade grid point (u, v) of a near face, at camera-space (x, y, z), and
/// write it to clipper slot `slot`.
/// inline(never): inlined at its call sites it made emit_near_face 8 KB,
/// twice the instruction cache, so the patch loop evicted itself.
#[inline(never)]
fn near_vertex(
    g: &NearGrid,
    u: usize,
    v: usize,
    x: i32,
    y: i32,
    z: i32,
    tu: i32,
    tv: i32,
    slot: usize,
) {
    let (ui, vi) = (u as i32, v as i32);
    let rgb = g.row[fog_band(z)] & 0x00FF_FFFF;
    // Equal corners skip the bilinear divide and its eight multiplies (most
    // near plates are unoccluded ground), and a fully lit level (256) leaves
    // the tint unchanged, so it skips those three multiplies too.
    let f = if g.ao_flat {
        g.ao[0]
    } else {
        let u0 = g.uc - ui;
        let v0 = g.vc - vi;
        (g.ao[0] * u0 * v0 + g.ao[1] * ui * v0 + g.ao[2] * u0 * vi + g.ao[3] * ui * vi) / g.denom
    };
    let (r, gg, b) = if f == 256 {
        (
            (rgb & 0xFF) as i32,
            ((rgb >> 8) & 0xFF) as i32,
            ((rgb >> 16) & 0xFF) as i32,
        )
    } else {
        tint_factor(rgb, f)
    };
    // SAFETY: slot < 4 <= CLIP_VERT_CAP; see set_clip_cell.
    unsafe {
        (clip_a() as *mut ClipVert).add(slot).write(ClipVert {
            x,
            y,
            z,
            u: tu << 8,
            v: tv << 8,
            r,
            g: gg,
            b,
        })
    };
}

/// Write a cell's corners (TL, TR, BL, BR, the PS1 quad order) straight into
/// the clipper's input buffer in perimeter order (TL, TR, BR, BL), ready for
/// emit_clipped_cell. Passing them by value copied 128 bytes per cell into the
/// callee and another 128 from there into the buffer; a profiled build turned
/// those copies into memcpy calls.
#[inline(always)]
fn set_clip_cell(tl: ClipVert, tr: ClipVert, bl: ClipVert, br: ClipVert) {
    let a = clip_a() as *mut ClipVert;
    // SAFETY: scratchpad buffer A holds CLIP_VERT_CAP >= 4 vertices and no
    // reference to it is alive outside emit_clipped_cell.
    unsafe {
        a.write(tl);
        a.add(1).write(tr);
        a.add(2).write(br);
        a.add(3).write(bl);
    }
}

/// Clip one block-sized terrain cell against the near/far and display planes,
/// then fan-triangulate the surviving convex polygon. The fan pivot is the
/// vertex whose depth is closest to the rest, matching the diagonal choice
/// that measured best on real PS1 affine texture interpolation.
fn emit_clipped_cell(
    win: u32,
    cl_hi: u32,
    tp_hi: u32,
    blended: bool,
    depth_bias: i32,
    within: u32,
) {
    // The two polygon buffers are static scratch, not locals: as locals the
    // compiler zeroed 768 bytes per call (memset was 3% of a spawn-meadow
    // frame, all from here) and `swap` copied both arrays every clipped
    // plane. The renderer is single-threaded and this never recurses, so the
    // buffers are only ever alive for one call; swapping the references
    // replaces the copies. The caller has already written the cell's corners
    // into the first one with set_clip_cell.
    // SAFETY: single-threaded guest; the buffers are used only inside this
    // call and every element read is one written earlier in the same call.
    let (mut a, mut b): (
        &mut [ClipVert; CLIP_VERT_CAP],
        &mut [ClipVert; CLIP_VERT_CAP],
    ) = unsafe {
        (
            &mut *(clip_a() as *mut [ClipVert; CLIP_VERT_CAP]),
            &mut *(clip_b() as *mut [ClipVert; CLIP_VERT_CAP]),
        )
    };
    let mut n = 4usize;
    // Most close block cells are wholly inside five of the six planes: scan
    // first and clip only a straddled plane, so an identity clip never copies
    // the polygon. The planes are unrolled at compile time (see
    // `clip_distance_c`); the same six in the same order as before.
    // `within` has bit k set when the caller found all four corners inside plane
    // k (clip_code). Up to the first plane with its bit clear the polygon is
    // still those corners, so a scan would return it untouched; that plane is
    // the first to cut it (the caller dropped the cell if it held no corner,
    // see cell_verdict). From there on the corners are new and get scanned.
    let mut whole = true;
    macro_rules! plane {
        ($p:literal) => {
            if !whole || within & (1 << $p) == 0 {
                n = clip_cell_plane_c::<$p>(&mut a, &mut b, n, whole);
                whole = false;
                if n == 0 {
                    return;
                }
            }
        };
    }
    if within != 63 {
        plane!(0);
        plane!(1);
        plane!(2);
        plane!(3);
        plane!(4);
        plane!(5);
    }

    // The farthest depth from any candidate is one of the two extrema.
    // Keep the first minimum exactly as the former all-pairs search did.
    // Every index below is under n <= CLIP_VERT_CAP, which no clip raises
    // (a convex polygon gains one corner per plane at most, from four), so the
    // reads are unchecked: a panic path under this function costs the face
    // pass's scratchpad stack 64 bytes it does not have.
    let az = |i: usize| unsafe { a.get_unchecked(i).z };
    let mut min_z = az(0);
    let mut max_z = min_z;
    let mut j = 1usize;
    while j < n {
        min_z = min_z.min(az(j));
        max_z = max_z.max(az(j));
        j += 1;
    }
    let mut pivot = 0usize;
    let mut best = i32::MAX;
    let mut candidate = 0usize;
    while candidate < n {
        let worst = (az(candidate) - min_z).max(max_z - az(candidate));
        if worst < best {
            best = worst;
            pivot = candidate;
        }
        candidate += 1;
    }

    // Project the polygon ONCE, then grow it outward (the T-junction seal
    // emit_face applies to distant plates, see seal.rs). The near band is FULL
    // of independently truncated boundaries -- refined 1-block cells beside
    // 4-block coarse patches, the plate/shell handoff, shell cubes against
    // clipped plate continuations -- and each showed as dashed sky-coloured
    // hairlines right in front of the camera. Same-texture overlap is
    // invisible; transparent cells keep exact edges because overlapping two
    // Average-blended quads double-blends.
    // Scratchpad too; only the first `n` entries are ever read.
    let pp: &mut [Proj; CLIP_VERT_CAP] = unsafe { &mut *(clip_p() as *mut [Proj; CLIP_VERT_CAP]) };
    let mut i = 0usize;
    while i < n {
        unsafe { *pp.get_unchecked_mut(i) = clip_project(a.get_unchecked(i)) };
        i += 1;
    }
    if !blended {
        let base = pp.as_mut_ptr();
        // SAFETY: the first n entries were just written; grow_polygon reads
        // each corner's original position before it writes that corner.
        seal::grow_polygon(
            n,
            |i| unsafe { ((*base.add(i)).x as i32, (*base.add(i)).y as i32) },
            |i, x, y| unsafe {
                (*base.add(i)).x = x as i16;
                (*base.add(i)).y = y as i16;
            },
        );
    }

    let command = if blended {
        packet::SHADED_TEXTURED_TRIANGLE | packet::SEMI_TRANSPARENT
    } else {
        packet::SHADED_TEXTURED_TRIANGLE
    };
    let mut fan = 1usize;
    while fan + 1 < n {
        let tri_n = unsafe { NEAR_TRI_N };
        if tri_n >= MAX_NEAR_TRIS {
            return;
        }
        // pivot < n and fan + 1 < n, so one subtraction wraps an index (the
        // runtime `% n` was three divides per triangle).
        let i1 = if pivot + fan >= n {
            pivot + fan - n
        } else {
            pivot + fan
        };
        let i2 = if pivot + fan + 1 >= n {
            pivot + fan + 1 - n
        } else {
            pivot + fan + 1
        };
        // SAFETY: pivot, i1, i2 < n.
        let (c0, c1, c2, p0, p1, p2) = unsafe {
            (
                a.get_unchecked(pivot),
                a.get_unchecked(i1),
                a.get_unchecked(i2),
                *pp.get_unchecked(pivot),
                *pp.get_unchecked(i1),
                *pp.get_unchecked(i2),
            )
        };
        let area = (p1.x as i32 - p0.x as i32) * (p2.y as i32 - p0.y as i32)
            - (p1.y as i32 - p0.y as i32) * (p2.x as i32 - p0.x as i32);
        if area != 0 {
            #[cfg(not(target_arch = "mips"))]
            {
                // Publish the exact post-seal triangle vertex group for
                // matching, with the true unsealed float projection for the
                // PC renderer's smooth vertices + depths (no per-vertex key
                // lookup, and no whole-pixel seal snapping in PC mode).
                psx_io::ui::pgxp_record_tri(
                    [(p0.x, p0.y), (p1.x, p1.y), (p2.x, p2.y)],
                    [
                        (c0.x, c0.y, c0.z),
                        (c1.x, c1.y, c1.z),
                        (c2.x, c2.y, c2.z),
                    ],
                    proj_cx(),
                    CY,
                    PROJ_H,
                );
            }
            let slot = depth_slot(((p0.z + p1.z + p2.z) / 3 - depth_bias).max(NEAR_Z));
            unsafe {
                // SAFETY: tri_n < MAX_NEAR_TRIS (checked above), RENDER_ARENA < 2.
                let q = &mut *(core::ptr::addr_of_mut!(NEAR_TRIS) as *mut TriTexturedGouraud)
                    .add(RENDER_ARENA * MAX_NEAR_TRIS + tri_n);
                q.tex_window = win;
                q.color0_cmd = command | pack_clip_color(c0);
                q.v0 = p0.x as u16 as u32 | ((p0.y as u16 as u32) << 16);
                q.uv0_clut = pack_clip_uv(c0) | cl_hi;
                q.color1 = pack_clip_color(c1);
                q.v1 = p1.x as u16 as u32 | ((p1.y as u16 as u32) << 16);
                q.uv1_tpage = pack_clip_uv(c1) | tp_hi;
                q.color2 = pack_clip_color(c2);
                q.v2 = p2.x as u16 as u32 | ((p2.y as u16 as u32) << 16);
                q.uv2 = pack_clip_uv(c2);
                // depth_slot is 1..=OT_LEN-1.
                OT[RENDER_ARENA].insert_unchecked(
                    slot,
                    q as *mut TriTexturedGouraud as *mut u32,
                    TriTexturedGouraud::WORDS,
                );
                NEAR_TRI_N = tri_n + 1;
            }
        }
        fan += 1;
    }
}

#[inline]
fn ao_factor(level: u8) -> i32 {
    match level & 3 {
        3 => 256,
        2 => 208,
        1 => 160,
        _ => 128,
    }
}

#[inline]
fn tint_factor(rgb: u32, factor: i32) -> (i32, i32, i32) {
    (
        ((rgb & 0xFF) as i32 * factor) >> 8,
        (((rgb >> 8) & 0xFF) as i32 * factor) >> 8,
        (((rgb >> 16) & 0xFF) as i32 * factor) >> 8,
    )
}

#[inline]
fn camera_space_world(cam: &Camera, p: (i32, i32, i32)) -> (i32, i32, i32) {
    let rows = unsafe { CAM_ROWS };
    let d = (p.0 - cam.x, p.1 - cam.y, p.2 - cam.z);
    let dot = |row: [i32; 3]| -> i32 { (row[0] * d.0 + row[1] * d.1 + row[2] * d.2) >> 12 };
    (dot(rows[0]), dot(rows[1]), dot(rows[2]))
}

#[inline]
fn near_shell_meshable(b: u8) -> bool {
    b != AIR && !world::is_cross_plant(b) && !is_small_block(b)
}

#[inline]
fn near_shell_see_through(b: u8) -> bool {
    b == AIR || is_water(b) || world::is_cross_plant(b) || is_small_block(b)
}

/// Close-range block shell, independent of the greedy mesh.
///
/// The fast mesh can merge a top face across the eye and later reject the
/// rectangle as a unit, leaving sky under the player. This bounded 3x3x4 pass
/// guarantees that every exposed face nearest the view exists as two clipped
/// triangles, even while a chunk remesh is pending or a large merged plate
/// straddles the view plane. Close cells outside this footprint remain owned
/// by emit_near_face, so the bounded pass never opens a handoff gap.
#[optimize(size)]
fn render_near_block_shell(cam: &Camera, held_torch: bool) {
    let cbx = world_to_block_x(cam.x);
    let cby = world_to_block_y(cam.y);
    let cbz = world_to_block_z(cam.z);
    let (shell_x0, shell_z0) = (cbx - 1, cbz - 1);
    // One packed-world read per cell, including a one-cell neighbour border.
    // Looking up six neighbours independently made this bounded pass 3x more
    // expensive than its triangle work on the R3000.
    let mut at = world::SlotCache::NEW;
    let mut cells = [[[AIR; 6]; 5]; 5];
    let mut iz = 0usize;
    while iz < 5 {
        let mut ix = 0usize;
        while ix < 5 {
            // One run walk per column. The four corner columns are nobody's
            // neighbour.
            let corner = (ix == 0 || ix == 4) && (iz == 0 || iz == 4);
            let (x, z) = (shell_x0 + ix as i32 - 1, shell_z0 + iz as i32 - 1);
            if !corner && regions::column_shown(x, z) {
                world::get_span_at(&mut at, x, cby - 3, z, &mut cells[iz][ix]);
            }
            ix += 1;
        }
        iz += 1;
    }
    // Sky top of the inner columns, looked up at a column's first drawn face.
    const SKY_TOP_UNSET: u8 = 0xFF;
    let mut sky_top = [[SKY_TOP_UNSET; 5]; 5];

    let mut iy = 1usize;
    while iy < 5 {
        let by = cby + iy as i32 - 3;
        let mut iz = 1usize;
        while iz < 4 {
            let bz = shell_z0 + iz as i32 - 1;
            let mut ix = 1usize;
            while ix < 4 {
                let bx = shell_x0 + ix as i32 - 1;
                let block = cells[iz][ix][iy];
                if near_shell_meshable(block) && !is_transparent(block) {
                    let x0 = bx * BLOCK;
                    let x1 = x0 + BLOCK;
                    let y0 = by * BLOCK;
                    let y1 = y0 + BLOCK;
                    let z0 = bz * BLOCK;
                    let z1 = z0 + BLOCK;
                    let mut dir = 0usize;
                    while dir < 6 {
                        let neighbour = match dir {
                            0 => cells[iz][ix + 1][iy],
                            1 => cells[iz][ix - 1][iy],
                            2 => cells[iz][ix][iy + 1],
                            3 => cells[iz][ix][iy - 1],
                            4 => cells[iz + 1][ix][iy],
                            _ => cells[iz - 1][ix][iy],
                        };
                        let facing = match dir {
                            0 => cam.x > x1,
                            1 => cam.x < x0,
                            2 => cam.y > y1,
                            3 => cam.y < y0,
                            4 => cam.z > z1,
                            _ => cam.z < z0,
                        };
                        if facing && neighbour != block && near_shell_see_through(neighbour) {
                            let world = match dir {
                                0 => [(x1, y1, z0), (x1, y1, z1), (x1, y0, z0), (x1, y0, z1)],
                                1 => [(x0, y1, z1), (x0, y1, z0), (x0, y0, z1), (x0, y0, z0)],
                                2 => [(x0, y1, z0), (x1, y1, z0), (x0, y1, z1), (x1, y1, z1)],
                                3 => [(x0, y0, z1), (x1, y0, z1), (x0, y0, z0), (x1, y0, z0)],
                                4 => [(x1, y1, z1), (x0, y1, z1), (x1, y0, z1), (x0, y0, z1)],
                                _ => [(x0, y1, z0), (x1, y1, z0), (x0, y0, z0), (x1, y0, z0)],
                            };
                            let camera = [
                                camera_space_world(cam, world[0]),
                                camera_space_world(cam, world[1]),
                                camera_space_world(cam, world[2]),
                                camera_space_world(cam, world[3]),
                            ];
                            let min_z = camera[0]
                                .2
                                .min(camera[1].2)
                                .min(camera[2].2)
                                .min(camera[3].2);
                            // Keep the replacement shell through two block
                            // depths. A large greedy plate can be rejected as a
                            // unit before its nearest constituent cell reaches
                            // the GTE saturation band; limiting this to GTE_NEAR
                            // reopened a narrow underfoot gap on the real camera
                            // path.
                            if min_z >= NEAR_BLOCK_Z {
                                dir += 1;
                                continue;
                            }
                            let code = |i: usize| clip_code(camera[i].0, camera[i].1, camera[i].2);
                            let (k0, k1, k2, k3) = (code(0), code(1), code(2), code(3));
                            let within = k0 & k1 & k2 & k3;
                            if cell_verdict(within, k0 | k1 | k2 | k3) == CELL_DROP {
                                dir += 1;
                                continue;
                            }
                            let mat = face_material(block, dir) as usize;
                            let win = unsafe { MAT_WIN[0][mat] };
                            let cl_hi = unsafe { MAT_CLUT_HI[0][mat] };
                            let tp_hi = unsafe { MAT_TPAGE_HI[0][mat] };
                            // Same light as the greedy mesh: exact column sky top,
                            // placed-torch tier, and the owning chunk's non-torch
                            // emitters (lava/fire/lumistone). The table takes
                            // max(sky, torch), so matching the mesh can never darken
                            // the shell; holding a torch adds the brightest tier.
                            let (fx, fy, fz) = (bx + DIRS[dir].0, by + DIRS[dir].1, bz + DIRS[dir].2);
                            if sky_top[iz][ix] == SKY_TOP_UNSET {
                                sky_top[iz][ix] = world::mesh_sky_top_at(bx, bz);
                            }
                            let depth = sky_top[iz][ix] as i32 - by;
                            let sky = if depth < 2 {
                                3usize
                            } else {
                                let d = (depth - 2) / 2;
                                (3 - d.min(3)) as usize
                            };
                            let tier = if held_torch {
                                3
                            } else {
                                torch_tier_at(fx, fy, fz)
                                    .max(world::emitter_tier_at(&mut at, bx, bz, fx, fy, fz) as usize)
                            };
                            let row = unsafe {
                                &MAT_CCMD[sky | tier << 2][0][shade_of(dir)]
                            };
                            let make = |index: usize, u: i32, v: i32| -> ClipVert {
                                let (x, y, z) = camera[index];
                                let rgb = row[fog_band(z)] & 0x00FF_FFFF;
                                ClipVert {
                                    x,
                                    y,
                                    z,
                                    u: u << 8,
                                    v: v << 8,
                                    r: (rgb & 0xFF) as i32,
                                    g: ((rgb >> 8) & 0xFF) as i32,
                                    b: ((rgb >> 16) & 0xFF) as i32,
                                }
                            };
                            set_clip_cell(
                                make(0, 0, 0),
                                make(1, 16, 0),
                                make(2, 0, 16),
                                make(3, 16, 16),
                            );
                            emit_clipped_cell(
                                win,
                                cl_hi,
                                tp_hi,
                                false,
                                BLOCK / 2,
                                within,
                            );
                        }
                        dir += 1;
                    }
                }
                ix += 1;
            }
            iz += 1;
        }
        iy += 1;
    }
}

/// Replace one close greedy rectangle with block-sized cells and two triangles
/// per cell. Geometry that crosses the eye is clipped into a convex polygon
/// before projection; it is never represented by moving arbitrary quad
/// corners to the near plane.
/// Takes the packed face and side-band words and re-derives the corners and
/// material itself, so the common path never materialises them in memory.
#[inline(never)] // Keep tessellation temporaries out of the common face loop.
fn emit_near_face(f: u32, side: u16, dir: usize) {
    let (lx, by, lz, w, h, block) = face_fields(f);
    let ao = (side & 0xFF) as u8;
    let light = ((side >> 8) & 15) as usize;
    let verts = face_verts(lx, by, lz, dir, w, h);
    let (bl, mi) = face_mat(block, dir);
    let ccmd_row: &'static [u32; FOG_BANDS] = unsafe { &MAT_CCMD[light][bl][shade_of(dir)] };
    let (win, cl_hi, tp_hi) = mat_words(mi);
    let blended = bl != 0;
    let (uc, vc) = if dir < 2 { (h, w) } else { (w, h) };
    let ao_corner = [
        ao_factor(ao as u8),
        ao_factor((ao >> 2) as u8),
        ao_factor((ao >> 4) as u8),
        ao_factor((ao >> 6) as u8),
    ];
    let denom = (uc * vc) as i32;
    // The greedy rectangle is an exact block grid, so compute its two grid
    // steps once. The former point() divided all three coordinates for every
    // emitted corner -- hundreds of integer divisions for a close 16x8 plate.
    // Each tessellation step is one block along a signed world axis.
    // Select that axis directly instead of dividing the merged spans by
    // uc/vc for all six coordinates on every near face.
    let (du, dv) = match dir {
        0 => ((0, 0, BLOCK), (0, -BLOCK, 0)),
        1 => ((0, 0, -BLOCK), (0, -BLOCK, 0)),
        2 => ((BLOCK, 0, 0), (0, 0, BLOCK)),
        3 => ((BLOCK, 0, 0), (0, 0, -BLOCK)),
        4 => ((-BLOCK, 0, 0), (0, -BLOCK, 0)),
        _ => ((BLOCK, 0, 0), (0, -BLOCK, 0)),
    };
    // Exact q12 camera-space planes for the whole block grid. Camera position
    // is affine across this face, so transforming every emitted corner with
    // nine fresh multiplies is redundant; base + du*u + dv*v is byte-identical
    // to camera_space_local(point(u,v)).
    let (rows, chdx, chdy, chdz) = unsafe { (CAM_ROWS, CH_DX, CH_DY, CH_DZ) };
    let local_base = (verts[0].0 + chdx, verts[0].1 + chdy, verts[0].2 + chdz);
    let plane_base = |row: [i32; 3]| -> i32 {
        row[0] * local_base.0 + row[1] * local_base.1 + row[2] * local_base.2
    };
    let plane_du = |row: [i32; 3]| -> i32 {
        match dir {
            0 => row[2] * BLOCK,
            1 => -row[2] * BLOCK,
            4 => -row[0] * BLOCK,
            _ => row[0] * BLOCK,
        }
    };
    let plane_dv = |row: [i32; 3]| -> i32 {
        match dir {
            2 => row[2] * BLOCK,
            3 => -row[2] * BLOCK,
            _ => -row[1] * BLOCK,
        }
    };
    let camera_base = [
        plane_base(rows[0]),
        plane_base(rows[1]),
        plane_base(rows[2]),
    ];
    let camera_du = [plane_du(rows[0]), plane_du(rows[1]), plane_du(rows[2])];
    let camera_dv = [plane_dv(rows[0]), plane_dv(rows[1]), plane_dv(rows[2])];
    let point = |u: usize, v: usize| -> (i32, i32, i32) {
        let u = u as i32;
        let v = v as i32;
        (
            verts[0].0 + du.0 * u + dv.0 * v,
            verts[0].1 + du.1 * u + dv.1 * v,
            verts[0].2 + du.2 * u + dv.2 * v,
        )
    };
    // Map a tessellated face cell back to its source block. The near shell is
    // deliberately bounded, so a depth test alone is not enough to hand it
    // ownership: at a diagonal screen edge a close cell can be outside the
    // shell footprint. Such a cell must remain on this clipped greedy path or
    // neither renderer emits it.
    let near_shell_owns = |u: usize, v: usize| -> bool {
        let p = point(u, v);
        let mut center = (
            p.0 + (du.0 + dv.0) / 2,
            p.1 + (du.1 + dv.1) / 2,
            p.2 + (du.2 + dv.2) / 2,
        );
        match dir {
            0 => center.0 -= BLOCK / 2,
            1 => center.0 += BLOCK / 2,
            2 => center.1 -= BLOCK / 2,
            3 => center.1 += BLOCK / 2,
            4 => center.2 -= BLOCK / 2,
            _ => center.2 += BLOCK / 2,
        }
        let (cbx, cby, cbz, chbx, chbz) = unsafe { (CAM_BX, CAM_BY, CAM_BZ, CH_BX, CH_BZ) };
        let bx = chbx + center.0 / BLOCK;
        let by = center.1 / BLOCK;
        let bz = chbz + center.2 / BLOCK;
        bx >= cbx - 1
            && bx <= cbx + 1
            && by >= cby - 2
            && by <= cby + 1
            && bz >= cbz - 1
            && bz <= cbz + 1
    };
    let grid = NearGrid {
        base: camera_base,
        du: camera_du,
        dv: camera_dv,
        ao: ao_corner,
        // Four equal corners make the bilinear weight that one level
        // everywhere: a*(u0+u)*(v0+v) / (uc*vc) == a exactly.
        ao_flat: ao_corner[0] == ao_corner[1]
            && ao_corner[0] == ao_corner[2]
            && ao_corner[0] == ao_corner[3],
        uc: uc as i32,
        vc: vc as i32,
        denom,
        row: ccmd_row,
    };

    // Start from the old, inexpensive 4x4-cell fallback, then refine only the
    // local patches that actually enter the GTE divide-saturation band. This
    // avoids turning the far end of one 16x8 greedy plate into 128 cells merely
    // because its nearest corner crosses the eye.
    const COARSE_PATCH: usize = 4;
    let mut v = 0usize;
    while v < vc {
        let v1 = (v + COARSE_PATCH).min(vc);
        let mut u = 0usize;
        while u < uc {
            let u1 = (u + COARSE_PATCH).min(uc);
            // The patch corners' camera-space positions only: shading them
            // (fog, AO, tint) is wasted on a patch that is dropped or refined
            // into cells of its own, which is most of them.
            let (px0, py0, pz0) = near_pos(&grid, u, v);
            let (px1, py1, pz1) = near_pos(&grid, u1, v);
            let (px2, py2, pz2) = near_pos(&grid, u, v1);
            let (px3, py3, pz3) = near_pos(&grid, u1, v1);
            let coarse_min_z = pz0.min(pz1).min(pz2).min(pz3);
            let (k0, k1, k2, k3) = (
                clip_code(px0, py0, pz0),
                clip_code(px1, py1, pz1),
                clip_code(px2, py2, pz2),
                clip_code(px3, py3, pz3),
            );
            // Reject the coarse patch before refining it. Close walls and
            // floors often have most of their merged plate behind the eye or
            // beyond one display edge; expanding those invisible regions into
            // sixteen cells was pure CPU work. (Some plane has all four
            // corners outside.)
            if (k0 | k1 | k2 | k3) & 63 != 63 {
                u = u1;
                continue;
            }
            if coarse_min_z < NEAR_BLOCK_Z {
                let mut cv = v;
                while cv < v1 {
                    let mut cu = u;
                    // A cell's right corners are the next one's left corners,
                    // and one step along the row is one addition per axis.
                    let mut at = near_raw(&grid, u, cv);
                    let (mut cx0, mut cy0, mut cz0) = near_down(at);
                    let (mut cx2, mut cy2, mut cz2) = near_down(near_step(at, grid.dv));
                    let mut left = CODES_UNKNOWN;
                    while cu < u1 {
                        at = near_step(at, grid.du);
                        let (cx1, cy1, cz1) = near_down(at);
                        let (cx3, cy3, cz3) = near_down(near_step(at, grid.dv));
                        let mut right = CODES_UNKNOWN;
                        let cell_min_z = cz0.min(cz1).min(cz2).min(cz3);
                        // The bounded near shell emits these opaque source
                        // cubes authoritatively as individual faces after the
                        // greedy pass. Reject them before constructing four
                        // fully shaded vertices. Transparent terrain is not
                        // part of that shell and must still be emitted here.
                        if blended || cell_min_z >= NEAR_BLOCK_Z || !near_shell_owns(cu, cv) {
                            // Two corners' codes to a word, the lower one high.
                            if left == CODES_UNKNOWN {
                                left = clip_code(cx0, cy0, cz0) | clip_code(cx2, cy2, cz2) << 6;
                            }
                            right = clip_code(cx1, cy1, cz1) | clip_code(cx3, cy3, cz3) << 6;
                            let (all, any) = (left & right, left | right);
                            let within = all & (all >> 6) & 63;
                            if cell_verdict(within, any | any >> 6) != CELL_DROP {
                                near_vertex(&grid, cu, cv, cx0, cy0, cz0, 0, 0, CELL_TL);
                                near_vertex(&grid, cu + 1, cv, cx1, cy1, cz1, 16, 0, CELL_TR);
                                near_vertex(&grid, cu, cv + 1, cx2, cy2, cz2, 0, 16, CELL_BL);
                                near_vertex(&grid, cu + 1, cv + 1, cx3, cy3, cz3, 16, 16, CELL_BR);
                                emit_clipped_cell(win, cl_hi, tp_hi, blended, 0, within);
                            }
                        }
                        (cx0, cy0, cz0) = (cx1, cy1, cz1);
                        (cx2, cy2, cz2) = (cx3, cy3, cz3);
                        left = right;
                        cu += 1;
                    }
                    cv += 1;
                }
            } else {
                // The patch goes straight into the clipper's input buffer, in
                // its perimeter order (see emit_clipped_cell).
                let (su, sv) = (((u1 - u) * 16) as i32, ((v1 - v) * 16) as i32);
                near_vertex(&grid, u, v, px0, py0, pz0, 0, 0, CELL_TL);
                near_vertex(&grid, u1, v, px1, py1, pz1, su, 0, CELL_TR);
                near_vertex(&grid, u, v1, px2, py2, pz2, 0, sv, CELL_BL);
                near_vertex(&grid, u1, v1, px3, py3, pz3, su, sv, CELL_BR);
                emit_clipped_cell(win, cl_hi, tp_hi, blended, 0, k0 & k1 & k2 & k3);
            }
            u = u1;
        }
        v = v1;
    }
}

/// One culled batch of faces from world::for_visible_faces, each with its dir.
/// inline(never): the packet builder gets a frame of its own instead of
/// sharing registers with the cull loop, which used to spill its state around
/// every iterated face and made the pair twice the size of the I-cache.
#[inline(never)]
#[export_name = "voxide_emit_faces"] // placed by game/hot-text.order
pub(crate) fn emit_faces(faces: *const u32, sides: *const u16, n: usize, count: &mut usize) {
    // What every face of the call shares, read once: the statics live in main
    // RAM (a six-cycle load each, and the packet stores keep the compiler from
    // trusting a register copy), the locals spill to the scratchpad stack.
    let chunk = unsafe {
        FaceChunk {
            dx: CH_DX,
            dy: CH_DY,
            dz: CH_DZ,
            arena: RENDER_ARENA,
        }
    };
    let mut ao_n = unsafe { AO_N };
    let mut quads = *count;
    let mut i = 0;
    while i < n {
        // SAFETY: for_visible_faces hands over n valid words in each array.
        let (f, side) = unsafe { (*faces.add(i), *sides.add(i)) };
        // The side word carries the face's direction above its AO and light.
        let dir = ((side >> world::SURV_DIR_SHIFT) & 7) as usize;
        emit_face(f, side, dir, &mut quads, &mut ao_n, &chunk);
        i += 1;
    }
    unsafe { AO_N = ao_n };
    *count = quads;
}

/// The per-chunk values `emit_face` reads from statics (see emit_faces).
struct FaceChunk {
    dx: i32,
    dy: i32,
    dz: i32,
    arena: usize,
}

/// A packed face word's fields (see world::pack): chunk-local anchor cell,
/// greedy extent, block. `side` is its AO + light side-band word.
#[inline(always)]
fn face_fields(f: u32) -> (i32, i32, i32, usize, usize, u8) {
    (
        (f & 15) as i32,
        ((f >> 4) & 63) as i32,
        ((f >> 10) & 15) as i32,
        ((f >> 24) & 15) as usize + 1,
        ((f >> 28) & 7) as usize + 1,
        ((f >> 17) & 127) as u8,
    )
}

/// Corners of a greedy-merged face in emit order (v0 v1 v2 v3), CHUNK-LOCAL.
/// A greedy-merged face spans w x h blocks. Which world axes (w,h) cover
/// depends on the face plane (matches world::cell_to_local):
///   x-face (0,1): w->y, h->z ; y-face (2,3): w->x, h->z ; z-face (4,5): w->x, h->y
#[inline(always)]
fn face_verts(lx: i32, by: i32, lz: i32, dir: usize, w: usize, h: usize) -> [(i32, i32, i32); 4] {
    let (ex, ey, ez) = match dir {
        0 | 1 => (1, w as i32, h as i32),
        2 | 3 => (w as i32, 1, h as i32),
        _ => (w as i32, h as i32, 1),
    };
    // CHUNK-LOCAL corner coordinates (gte_begin_chunk pointed the GTE's TR at
    // this chunk's origin): all values fit i16 raw, no per-corner subtraction.
    let x0 = lx * BLOCK;
    let x1 = x0 + ex * BLOCK;
    let y0 = by * BLOCK;
    let y1 = y0 + ey * BLOCK;
    let z0 = lz * BLOCK;
    let z1 = z0 + ez * BLOCK;
    match dir {
        0 => [(x1, y1, z0), (x1, y1, z1), (x1, y0, z0), (x1, y0, z1)],
        1 => [(x0, y1, z1), (x0, y1, z0), (x0, y0, z1), (x0, y0, z0)],
        2 => [(x0, y1, z0), (x1, y1, z0), (x0, y1, z1), (x1, y1, z1)],
        3 => [(x0, y0, z1), (x1, y0, z1), (x0, y0, z0), (x1, y0, z0)],
        4 => [(x1, y1, z1), (x0, y1, z1), (x1, y0, z1), (x0, y0, z1)],
        _ => [(x0, y1, z0), (x1, y1, z0), (x0, y0, z0), (x1, y0, z0)],
    }
}

/// Packet material for a face: whether it blends (0 opaque, 1 blended) and
/// its row in the flattened [blend][material] MAT_* tables. The material is
/// precomputed per (block, dir); blend is only water and glass.
#[inline(always)]
fn face_mat(block: u8, dir: usize) -> (usize, usize) {
    // SAFETY: block < 128 (a 7-bit field), dir < 6.
    let mi = unsafe { *(FACE_MAT.as_ptr() as *const u8).add(block as usize * 6 + dir) } as usize;
    let bl = is_transparent(block) as usize;
    (bl, bl * tex::MATERIAL_COUNT + mi)
}

/// [block][dir] -> material row (0..tex::MATERIAL_COUNT); built at boot.
/// Colored wool reaches rows past the atlas tile indices (own CLUT, same tile).
static mut FACE_MAT: [[u8; 6]; 128] = [[0; 6]; 128];

/// Flat [blend][material] reads of the MAT_* word tables (index from face_mat).
#[inline(always)]
fn mat_words(mi: usize) -> (u32, u32, u32) {
    // SAFETY: mi < 2 * MATERIAL_COUNT by construction of face_mat.
    unsafe {
        (
            *(MAT_WIN.as_ptr() as *const u32).add(mi),
            *(MAT_CLUT_HI.as_ptr() as *const u32).add(mi),
            *(MAT_TPAGE_HI.as_ptr() as *const u32).add(mi),
        )
    }
}

/// A GPU vertex word from screen coordinates already inside the i16 range.
#[inline(always)]
fn screen_xy(x: i32, y: i32) -> u32 {
    (x as u32 & 0xFFFF) | ((y as u32) << 16)
}

/// inline(always) into emit_faces, whose loop is the only caller.
#[inline(always)]
fn emit_face(
    f: u32,
    side: u16,
    dir: usize,
    count: &mut usize,
    ao_n: &mut usize,
    chunk: &FaceChunk,
) {
    if *count >= MAX_QUADS {
        return;
    }
    let (lx, by, lz, w, h, block) = face_fields(f);
    let ao = (side & 0xFF) as u8;
    let light = ((side >> 8) & 15) as usize; // sky bucket | block-light tier << 2
    let verts = face_verts(lx, by, lz, dir, w, h);

    // Kick RTPT for corners 0..2, then do the material lookups WHILE the GTE
    // grinds through its 23-cycle flight -- overlapped work is free.
    // Corners go to COP2 CAMERA-RELATIVE (local + chunk-origin-minus-camera):
    // shared border corners get byte-identical values in both chunks, so no
    // cracks (the per-chunk-TR variant rounded differently per chunk).
    let (chdx, chdy, chdz) = (chunk.dx, chunk.dy, chunk.dz);
    let arena = chunk.arena;
    let lv = |p: (i32, i32, i32)| {
        Vec3I16::new(
            (p.0 + chdx) as i16,
            (p.1 + chdy) as i16,
            (p.2 + chdz) as i16,
        )
    };
    let inflight = scene::start_project_triple(lv(verts[0]), lv(verts[1]), lv(verts[2]));
    let (su, sv) = match dir {
        0 | 1 => ((h * 16) as u32, (w * 16) as u32),
        _ => ((w * 16) as u32, (h * 16) as u32),
    };
    let (bl, mi) = face_mat(block, dir);
    // Row now, band later: the depth is not known until the corners project,
    // and this lookup is deliberately here to overlap the GTE's flight time.
    // SAFETY: light < LIGHT_LEVELS (4 bits), bl < 2, dir < 6 (a face dir).
    let ccmd_row = unsafe {
        MAT_CCMD
            .get_unchecked(light)
            .get_unchecked(bl)
            .get_unchecked(shade_of(dir))
    };
    let (win, cl_hi, tp_hi) = mat_words(mi);
    let t = inflight.read();
    // Kick RTPS for corner 3 and assemble corners 0..2 while its 15-cycle
    // divide grinds -- the read below lands after the op has settled.
    let v3 = lv(verts[3]);
    psx_gte::write_data!(0, v3.xy_packed());
    psx_gte::write_data!(1, v3.z_packed());
    // SAFETY: V0 just loaded; RT/TR/H/OFX/OFY set by gte_load_camera/begin_chunk.
    unsafe { psx_gte::ops::project_single() };
    let min_sz012 = t[0].sz.min(t[1].sz).min(t[2].sz);
    // Screen corners as plain i32 locals (the values Proj's i16 fields held),
    // sign-extended once here rather than at every use.
    let (mut x0, mut y0, z0) = (
        t[0].sx as i32,
        (t[0].sy as i32).clamp(-511, 511),
        t[0].sz as i32,
    );
    let (mut x1, mut y1, z1) = (
        t[1].sx as i32,
        (t[1].sy as i32).clamp(-511, 511),
        t[1].sz as i32,
    );
    let (mut x2, mut y2, z2) = (
        t[2].sx as i32,
        (t[2].sy as i32).clamp(-511, 511),
        t[2].sz as i32,
    );
    let sxy3 = psx_gte::read_data!(14);
    let sz3 = psx_gte::read_data!(19) as u16;
    let min_sz = min_sz012.min(sz3);
    // PS1 textures are affine inside each primitive. Hand the entire two-block
    // foreground band to the per-block shell before a large greedy plate can
    // overlay and deform those individual faces. The fallback retains only the
    // plate's farther continuation, clipped and locally tessellated.
    // Opaque long plates get the same treatment through the mid band (see
    // MID_SUBDIV_Z): blended terrain is excluded because water's near-uniform
    // texture doesn't show affine bend, and its plates are the biggest.
    // A leaves exclusion was tried on the same "noisy texture" argument and
    // measured NO win at the standing spawn profile (1,500K vs 1,486K loop
    // body, inside codegen noise) -- the close-plate cost there is not
    // canopy-dominated, so the branch was dropped.
    if min_sz < NEAR_BLOCK_Z as u16
        || (bl == 0
            && min_sz < MID_SUBDIV_Z as u16
            && w.max(h) >= MID_SUBDIV_SPAN
            && unsafe { NEAR_TRI_N } < MID_SUBDIV_TRI_CAP)
    {
        emit_near_face(f, side, dir);
        return;
    }
    let mut x3 = sxy3 as i16 as i32;
    let mut y3 = ((sxy3 >> 16) as i16 as i32).clamp(-511, 511);
    let z3 = sz3 as i32;

    // Wholly off the screen, even once the seal has pushed every corner out by
    // GROW pixels: nothing of this face can reach the drawing area, so skip the
    // seal, the fog bands and the packet. A face passes the sphere cull when
    // only its bounding sphere meets the view, and a wide plate's real corners
    // are often well clear of it (about one emitted face in five on a recorded
    // walk). The wide-margin test further down stays for what the clamps need.
    let (pre_min_x, pre_max_x) = (min(min(x0, x1), min(x2, x3)), max(max(x0, x1), max(x2, x3)));
    let (pre_min_y, pre_max_y) = (min(min(y0, y1), min(y2, y3)), max(max(y0, y1), max(y2, y3)));
    if pre_max_x < -seal::GROW
        || pre_min_x >= screen_w() as i32 + seal::GROW
        || pre_max_y < -seal::GROW
        || pre_min_y >= SCREEN_H as i32 + seal::GROW
    {
        return;
    }

    // Seal T-junction hairlines: grow the quad outward so neighbours overlap
    // instead of leaving a gap (see seal.rs for the geometry, and for why
    // moving each corner away from the quad's centre was not enough: a thin
    // sliver at a slant just slid along its own edges).
    //
    // Opaque faces only. The transparent materials draw with
    // BlendMode::Average, and overlapping two blended quads double-blends into
    // a seam that reads worse than the hairline does.
    if bl == 0 {
        let (gx, gy) = seal::grow_quad([x0, x1, x2, x3], [y0, y1, y2, y3]);
        x0 = gx[0];
        x1 = gx[1];
        x2 = gx[2];
        x3 = gx[3];
        y0 = gy[0];
        y1 = gy[1];
        y2 = gy[2];
        y3 = gy[3];
    }

    // The seal moves a corner by at most GROW on an axis, so the grown box
    // lies within GROW of the one tested above, which already passed the
    // screen (+- GROW): the wide-margin box test that used to follow here
    // (-80..400, -80..320) can never reject, and is gone.
    //
    // The seal can carry a corner the GTE left at the screen's edge past the
    // GPU's 11-bit vertex range, where it would wrap to the far side. Rare, so
    // the corners are only clamped when the bounding box says one is out; the
    // box before the seal says whether the one after it can be.
    if pre_max_x > 1023 - seal::GROW || pre_min_x < -1024 + seal::GROW {
        let min_x = min(min(x0, x1), min(x2, x3));
        let max_x = max(max(x0, x1), max(x2, x3));
        if max_x > 1023 || min_x < -1024 {
            x0 = x0.clamp(-1024, 1023);
            x1 = x1.clamp(-1024, 1023);
            x2 = x2.clamp(-1024, 1023);
            x3 = x3.clamp(-1024, 1023);
        }
    }

    let depth = (z0 + z1 + z2 + z3) >> 2;
    // The GTE has no far plane; match the old projector's far cull on the
    // face average (depth_slot clamps stragglers to the back OT slot).
    if depth >= FAR_Z {
        return;
    }
    let slot = depth_slot(depth);
    let band = fog_band(depth);
    let ccmd = ccmd_row[band];
    // Per-vertex fog bands. Fog was picked once from the face's AVERAGE depth
    // and applied flat, so a quad receding from the camera got ONE haze value
    // and its neighbour got another: an audit measured the ground jumping from
    // (198,198,181) hazy to (231,214,165) unfogged across two pixels, with
    // adjacent blocks in a terrace row in different bands, "a chequerboard of
    // hazy and clear cubes". Sampling each corner lets the GPU interpolate the
    // haze across the quad instead.
    let (b0, b1) = (fog_band(z0), fog_band(z1));
    let (b2, b3) = (fog_band(z2), fog_band(z3));
    let spans_fog = b0 != b1 || b0 != b2 || b0 != b3;
    // AO faces take the 13-word Gouraud packet; everything else keeps the
    // 9-data-word flat one.
    //
    // Past AO_BAND the face is small and fog is already washing it toward the
    // horizon colour, so the shading is not readable and it draws flat.
    if (AO_ON && ao != world::AO_LIT && band < AO_BAND) || spans_fog {
        let n = *ao_n;
        if n < MAX_AO_QUADS {
            unsafe {
                *ao_n = n + 1;
                let q = &mut AO_QUADS[arena][n];
                q.tex_window = win;
                // ccmd is a prepacked FLAT textured-quad header (0x2C/0x2E) with
                // the face tint in its low 24 bits. Bit 28 promotes it to
                // Gouraud (0x3C/0x3E); the tint becomes v0's colour and the
                // other three corners get words of their own.
                // Each corner takes its OWN fog band, then its own AO step.
                let rgb0 = ccmd_row[b0] & 0x00FF_FFFF;
                let rgb1 = ccmd_row[b1] & 0x00FF_FFFF;
                let rgb2 = ccmd_row[b2] & 0x00FF_FFFF;
                let rgb3 = ccmd_row[b3] & 0x00FF_FFFF;
                q.color0_cmd = (ccmd & 0xFF00_0000) | packet::SHADED | ao_shade(rgb0, ao as u32);
                q.v0 = screen_xy(x0, y0);
                q.uv0_clut = cl_hi;
                q.color1 = ao_shade(rgb1, (ao >> 2) as u32);
                q.v1 = screen_xy(x1, y1);
                q.uv1_tpage = tp_hi | su;
                q.color2 = ao_shade(rgb2, (ao >> 4) as u32);
                q.v2 = screen_xy(x2, y2);
                q.uv2 = sv << 8;
                q.color3 = ao_shade(rgb3, (ao >> 6) as u32);
                q.v3 = screen_xy(x3, y3);
                q.uv3 = (sv << 8) | su;
                // depth_slot is 1..=OT_LEN-1.
                OT[arena].insert_unchecked(
                    slot,
                    q as *mut QuadTexturedGouraud as *mut u32,
                    QuadTexturedGouraud::WORDS,
                );
            }
            *count += 1;
            return;
        }
        // Pool full: fall through and draw it flat rather than dropping it.
    }
    // Raw in-place packet stores from the prepacked tables: the builder path
    // (window + material + with_material + copy) measured ~600 cyc/face.
    unsafe {
        let q = &mut QUADS[arena][*count];
        q.tex_window = win;
        q.color_cmd = ccmd;
        q.v0 = screen_xy(x0, y0);
        q.uv0_clut = cl_hi;
        q.v1 = screen_xy(x1, y1);
        q.uv1_tpage = tp_hi | su;
        q.v2 = screen_xy(x2, y2);
        q.uv2 = sv << 8;
        q.v3 = screen_xy(x3, y3);
        q.uv3 = (sv << 8) | su;
        OT[arena].insert_unchecked(
            slot,
            q as *mut QuadTexturedMaterial as *mut u32,
            QuadTexturedMaterial::WORDS,
        );
    }
    *count += 1;
}

/// Software projection for a quad straddling the eye, from CAMERA-RELATIVE
/// corner deltas. A corner at or behind the near plane is slid ALONG THE
/// SEGMENT to a corner that is in front until it reaches the near plane.
///
/// The old path clamped instead: it kept the corner's camera-space x/y and
/// pinned z to NEAR_Z. A corner BEHIND the eye therefore came back mirrored
/// onto the opposite side of the screen at the nearest possible depth, which
/// both sheared the quad across the display AND dragged the face's average
/// depth into OT slot 0, the frontmost layer. That is the "something behind me
/// is covering the screen" artifact: stand in a tree and the trunk's top face
/// paints over the whole canopy.
///
/// Sliding along the segment preserves direction, so a corner can never wrap to
/// the far side, and the quad stays inside the silhouette it should have. It is
/// not a true near-plane clip (that turns a quad into a pentagon, which this GPU
/// cannot take), but it is bounded and it leaves no hole -- unlike dropping the
/// whole face, which punches a gap in terrain you are standing against.
///
/// `None` when every corner is at/behind the eye: there is nothing to draw.
fn clip_quad_near(cam: &Camera, verts: &[(i32, i32, i32); 4]) -> Option<[Proj; 4]> {
    let mut cx4 = [0i32; 4];
    let mut cy4 = [0i32; 4];
    let mut cz4 = [0i32; 4];
    let mut front: Option<usize> = None;
    let mut i = 0;
    while i < 4 {
        let (dx, dy, dz) = (
            verts[i].0 - cam.x,
            verts[i].1 - cam.y,
            verts[i].2 - cam.z,
        );
        let x1 = ((dx * cam.cy) - (dz * cam.sy)) >> 12;
        let z1 = ((dx * cam.sy) + (dz * cam.cy)) >> 12;
        cx4[i] = x1;
        cy4[i] = ((dy * cam.cp) - (z1 * cam.sp)) >> 12;
        cz4[i] = ((dy * cam.sp) + (z1 * cam.cp)) >> 12;
        if cz4[i] >= NEAR_Z && front.is_none() {
            front = Some(i);
        }
        i += 1;
    }
    let f = front?;
    let mut out = [Proj { x: 0, y: 0, z: 0 }; 4];
    let mut i = 0;
    while i < 4 {
        let (mut x, mut y, mut z) = (cx4[i], cy4[i], cz4[i]);
        if z < NEAR_Z {
            let num = NEAR_Z - z;
            let den = cz4[f] - z; // > 0: cz4[f] >= NEAR_Z > z
            // SAFETY: den > 0 and the numerator difference stays in range.
            x += (cx4[f] - x) * unsafe { core::intrinsics::unchecked_div(num, den) };
            y += (cy4[f] - y) * unsafe { core::intrinsics::unchecked_div(num, den) };
            z = NEAR_Z;
        }
        let zc = if z > FAR_Z { FAR_Z } else { z };
        let r = unsafe { RECIP[zc as usize] };
        let px = (proj_cx() as i32 + ((x * r) >> 16)).clamp(-1023, 1023) as i16;
        let py = (CY as i32 - ((y * r) >> 16)).clamp(-511, 511) as i16;
        pgxp_world_vertex(px, py, x, y, zc);
        out[i] = Proj {
            x: px,
            y: py,
            z: zc,
        };
        i += 1;
    }
    Some(out)
}

/// Load the camera into the GTE (COP2) once per frame: rotation = pitch*yaw
/// with the Y row negated (GTE computes `OFY + IR2*n`; our screen Y grows
/// downward, `CY - y2*r`), translation zero (vertices are camera-relative),
/// screen offset at centre, projection plane H = PROJ_H. After this every
/// projected vertex is one hardware RTPS instead of ~10 CPU multiplies.
fn gte_load_camera(cam: &Camera) {
    let (sy, cy, sp, cp) = (cam.sy, cam.cy, cam.sp, cam.cp);
    let r = [
        [cy, 0, -sy],
        [(sp * sy) >> 12, -cp, (sp * cy) >> 12],
        [(cp * sy) >> 12, sp, (cp * cy) >> 12],
    ];
    // Roll about the view axis: the walk bob's sway and the hurt tilt. Applied
    // as a post-rotation of the first two rows, which is 8 multiplies once per
    // frame -- the camera used to be a rigid tripod with no roll term at all.
    let r = if cam.roll != 0 {
        let a = (cam.roll & 0x0FFF) as u16;
        let (sr, cr) = (sincos::sin_q12(a), sincos::cos_q12(a));
        [
            [
                (cr * r[0][0] - sr * r[1][0]) >> 12,
                (cr * r[0][1] - sr * r[1][1]) >> 12,
                (cr * r[0][2] - sr * r[1][2]) >> 12,
            ],
            [
                (sr * r[0][0] + cr * r[1][0]) >> 12,
                (sr * r[0][1] + cr * r[1][1]) >> 12,
                (sr * r[0][2] + cr * r[1][2]) >> 12,
            ],
            r[2],
        ]
    } else {
        r
    };
    let m = Mat3I16 {
        m: [
            [r[0][0] as i16, 0, r[0][2] as i16],
            [r[1][0] as i16, r[1][1] as i16, r[1][2] as i16],
            [r[2][0] as i16, r[2][1] as i16, r[2][2] as i16],
        ],
    };
    unsafe {
        CAM_ROWS = r; // reused by gte_begin_chunk for per-chunk translations
        CAM_BX = world_to_block_x(cam.x);
        CAM_BY = world_to_block_y(cam.y);
        CAM_BZ = world_to_block_z(cam.z);
    }
    scene::load_rotation(&m);
    scene::load_translation(Vec3I32::new(0, 0, 0));
    scene::set_screen_offset((proj_cx() as i32) << 16, (CY as i32) << 16);
    scene::set_projection_plane(PROJ_H as u16);
}

// Rotation rows (q12 i32) mirrored from gte_load_camera, plus the current
// chunk's camera-relative origin (set by gte_begin_chunk; the software
// near-fallback reconstructs camera-relative corners from it).
static mut CAM_ROWS: [[i32; 3]; 3] = [[0; 3]; 3];
static mut CAM_BX: i32 = 0;
static mut CAM_BY: i32 = 0;
static mut CAM_BZ: i32 = 0;
static mut CH_DX: i32 = 0;
static mut CH_DY: i32 = 0;
static mut CH_DZ: i32 = 0;
static mut CH_BX: i32 = 0;
static mut CH_BZ: i32 = 0;

/// Note a chunk's camera-relative origin for emit_face's corner math. The GTE
/// translation stays ZERO and corners are made camera-relative on the CPU:
/// a per-chunk TR = R*(origin-cam) was tried and REVERTED -- its pre-floored
/// rounding differed per chunk by up to 1 world unit, so shared edges across
/// chunk borders projected 1px apart (visible cracks all over the terrain).
/// Camera-relative corners give byte-identical values on both sides of a
/// border, so shared edges project identically.
pub(crate) fn gte_begin_chunk(cam: &Camera, oxw: i32, ozw: i32) {
    unsafe {
        CH_DX = oxw - cam.x;
        CH_DY = -cam.y;
        CH_DZ = ozw - cam.z;
        CH_BX = oxw / BLOCK;
        CH_BZ = ozw / BLOCK;
    }
}

/// Below this camera-space Z the GTE's H/SZ3 divide saturates (SZ3 <= H/2) and
/// the projection warps toward the screen centre; behind-the-eye corners clamp
/// SZ to 0. Quads with such a corner re-project on the software path, which
/// near-clamps like the pre-GTE renderer did. Only geometry touching the
/// camera lands here (a handful of faces per frame).
const GTE_NEAR: u16 = 96;
/// Through this full two-block band, opaque terrain ownership belongs to the
/// per-block shell: one independently clipped face per cube.
const NEAR_BLOCK_Z: i32 = 2 * BLOCK;

/// One-level mid-band subdivision for large greedy plates (the camera-space
/// subdivided affine technique from the Quake work, expressed in this
/// renderer's own tessellator). A merged plate drawn as ONE affine quad
/// interpolates UVs linearly in screen space, so a long floor or wall whose
/// depth varies a lot across the primitive bends and swims its texture. The
/// near band already fixes the worst of it; this extends the fix outward:
/// a plate at least MID_SUBDIV_SPAN blocks long whose nearest projected
/// corner is inside MID_SUBDIV_Z routes through emit_near_face, whose 4x4
/// coarse patches interpolate position/UV/tint in camera space BEFORE the
/// perspective divide (per-block refinement still only happens inside
/// NEAR_BLOCK_Z, so the mid band costs 4x4 patches, not cells).
/// Small faces stay on the one-quad path: their depth variation is bounded
/// by their size, so the affine error is already below notice.
///
/// Threshold measured at the fixed meadow vista (make profile, VISTA knobs),
/// loop-body cycles/frame vs baseline 1,573,431: 4 blocks +36,770 (+2.3%),
/// 6 blocks +102,464 (+6.5%). Frame-diff at the same vista: 4 blocks covers
/// ~75% of the pixels 6 blocks changes; the remainder is a thin far strip
/// where plates are already small on screen. 4 blocks is the keep.
const MID_SUBDIV_Z: i32 = 4 * BLOCK;
const MID_SUBDIV_SPAN: usize = 4;
/// Graceful degrade: leave headroom in the shared NEAR_TRIS pool so mid-band
/// subdivision cannot exhaust the near band packet budget. Past
/// this watermark a mid-band plate draws as the plain single quad again.
const MID_SUBDIV_TRI_CAP: usize = MAX_NEAR_TRIS - 256;

/// TEMP A/B toggle: route project_quad_gte through the software projector
/// instead of COP2, for profiler comparisons. Ship = true.
const USE_GTE: bool = true;

// "Vertex explosion" guard. A billboard the camera is inside/against projects
// with its near edge blown up to span most of the screen; a fistful of them (a
// meadow of grass + flowers) overlaps into a coloured mess -- the "vertex
// explosion". Two defences: render_plants distance-culls plants you're standing
// on (NEAR_PLANT_D2), and this SPAN test rejects any quad still spanning far
// more than one sane close billboard could (backstop, borrowed from hl-psx's
// guard-band idea as a resolution-independent span check).
const MAX_QUAD_SPAN: i16 = 460;
// Horizontal distance (squared, world units) below which a plant is culled --
// you're standing on it and its billboard would blow up. ~1.6 blocks.
const NEAR_PLANT_D2: i32 = 104 * 104;
/// Past this a cross sprite is a couple of pixels. The chunk-level gate in
/// world::for_plants reaches further now, for slabs and fences.
const PLANT_SPRITE_FAR: i32 = 11 * BLOCK;
const PLANT_SPRITE_FAR_D2: i32 = PLANT_SPRITE_FAR * PLANT_SPRITE_FAR;

#[inline]
fn quad_exploded(p: &[Proj; 4]) -> bool {
    let (mut lo_x, mut hi_x, mut lo_y, mut hi_y) = (i16::MAX, i16::MIN, i16::MAX, i16::MIN);
    let mut i = 0;
    while i < 4 {
        lo_x = lo_x.min(p[i].x);
        hi_x = hi_x.max(p[i].x);
        lo_y = lo_y.min(p[i].y);
        hi_y = hi_y.max(p[i].y);
        i += 1;
    }
    (hi_x - lo_x) > MAX_QUAD_SPAN || (hi_y - lo_y) > MAX_QUAD_SPAN
}

/// Project a quad's 4 corners on the GTE: one RTPT (3 vertices) + one RTPS.
/// Corners are made camera-relative on the CPU because world coordinates
/// exceed the GTE's i16 vertex range; relative ones stay well inside it
/// (detailed terrain <= ~3K units, imposters <= ~10K; i16 caps IMP_R at ~30).
/// inline(always): outlined, the 20-register ABI save/restore cost ~1000
/// cycles per call -- 25x the 38-cycle GTE work (2026-07-02 profile).
#[inline(always)]
fn project_quad_gte(cam: &Camera, verts: &[(i32, i32, i32); 4]) -> Option<[Proj; 4]> {
    if !USE_GTE {
        return project_quad_sw(cam, verts);
    }
    let rel = |p: (i32, i32, i32)| {
        Vec3I16::new(
            (p.0 - cam.x) as i16,
            (p.1 - cam.y) as i16,
            (p.2 - cam.z) as i16,
        )
    };
    let t = scene::project_triangle_scheduled(rel(verts[0]), rel(verts[1]), rel(verts[2]));
    let p3 = scene::project_vertex_scheduled(rel(verts[3]));
    let min_sz = t[0].sz.min(t[1].sz).min(t[2].sz).min(p3.sz);
    if min_sz < GTE_NEAR {
        return project_quad_sw(cam, verts);
    }
    // Clamp Y like the software path: the GPU drops primitives taller than
    // 511, and GTE saturation alone allows +-1023.
    Some([
        Proj {
            x: t[0].sx,
            y: t[0].sy.clamp(-511, 511),
            z: t[0].sz as i32,
        },
        Proj {
            x: t[1].sx,
            y: t[1].sy.clamp(-511, 511),
            z: t[1].sz as i32,
        },
        Proj {
            x: t[2].sx,
            y: t[2].sy.clamp(-511, 511),
            z: t[2].sz as i32,
        },
        Proj {
            x: p3.sx,
            y: p3.sy.clamp(-511, 511),
            z: p3.sz as i32,
        },
    ])
}

/// Cold software path: quads with a corner inside GTE_NEAR (straddling the
/// eye) and the USE_GTE=false A/B route. Deliberately NOT inlined so the hot
/// GTE path stays small enough to live inside emit_face.
#[inline(never)]
#[optimize(speed)]
fn project_quad_sw(cam: &Camera, verts: &[(i32, i32, i32); 4]) -> Option<[Proj; 4]> {
    #[cfg(feature = "emulator-telemetry")]
    telemetry::counter(62, 1);
    clip_quad_near(cam, verts)
}

fn project_world(cam: &Camera, p: (i32, i32, i32)) -> Option<Proj> {
    let dx = p.0 - cam.x;
    let dy = p.1 - cam.y;
    let dz = p.2 - cam.z;

    let x1 = ((dx * cam.cy) - (dz * cam.sy)) >> 12;
    let z1 = ((dx * cam.sy) + (dz * cam.cy)) >> 12;
    let y2 = ((dy * cam.cp) - (z1 * cam.sp)) >> 12;
    let z2 = ((dy * cam.sp) + (z1 * cam.cp)) >> 12;
    // Match gte_load_camera's post-rotation around the view axis. The pick and
    // break overlays use this software projection while terrain uses the GTE;
    // omitting roll made their cube visibly drift off the selected block during
    // walk bob and hurt tilt.
    let (xr, yr) = if cam.roll != 0 {
        let a = (cam.roll & 0x0FFF) as u16;
        let (sr, cr) = (sincos::sin_q12(a), sincos::cos_q12(a));
        (((cr * x1) + (sr * y2)) >> 12, ((cr * y2) - (sr * x1)) >> 12)
    } else {
        (x1, y2)
    };

    // Cull only past the far plane. A vertex nearer than the near plane -- INCLUDING
    // one BEHIND the eye (z2 <= 0) -- is clamped to the near plane and still drawn,
    // never culled. A greedy-merged floor/wall face straddles the eye when you stand
    // on/next to it; culling on one behind corner drops the whole face and punches a
    // hole in the close terrain. Faces ENTIRELY behind are already removed upstream by
    // the frustum cull (`zf + fr < 0`), so clamping here can't draw behind-you garbage.
    if z2 > FAR_Z {
        return None;
    }
    let zc = if z2 < NEAR_Z { NEAR_Z } else { z2 };

    // 1/z from the table -> two multiplies + shifts instead of two divides.
    let r = unsafe { RECIP[zc as usize] };
    let px = (proj_cx() as i32 + ((xr * r) >> 16)).clamp(-1023, 1023) as i16;
    let py = (CY as i32 - ((yr * r) >> 16)).clamp(-511, 511) as i16;
    pgxp_world_vertex(px, py, xr, yr, zc);
    Some(Proj {
        x: px,
        y: py,
        z: zc,
    })
}

// ---- Sky: gradient backdrop + sun/moon billboards + night stars + clouds ----

/// Project a sky DIRECTION (Q12 unit-ish vector) to the screen, ignoring the
/// world FAR_Z clamp. `None` if behind the camera or far off-axis.
/// Returns the screen position and the camera-space depth `z2`. Callers that
/// draw something with real extent (clouds) need z2 to size it in perspective;
/// point-like billboards (sun, moon, stars) ignore it.
fn project_dir(cam: &Camera, dx: i32, dy: i32, dz: i32) -> Option<(i16, i16, i32)> {
    let x1 = (dx * cam.cy - dz * cam.sy) >> 12;
    let z1 = (dx * cam.sy + dz * cam.cy) >> 12;
    let y2 = (dy * cam.cp - z1 * cam.sp) >> 12;
    let z2 = (dy * cam.sp + z1 * cam.cp) >> 12;
    if z2 <= 0 {
        return None; // behind the eye
    }
    let sx = proj_cx() as i32 + x1 * PROJ_H / z2;
    let sy = CY as i32 - y2 * PROJ_H / z2;
    let xmax = screen_w() as i32 + 90;
    if sx < -90 || sx > xmax || !(-90..=330).contains(&sy) {
        return None;
    }
    Some((sx as i16, sy as i16, z2))
}

/// A camera-facing flat square drawn with 50% blending -- the sun's horizon
/// glow, which has to sit ON the sky rather than punch a hole in it.
#[allow(dead_code)] // no caller: see the sun-glow note in draw_sky
fn billboard_blend(cx: i16, cy: i16, hw: i16, hh: i16, col: (u8, u8, u8)) {
    // An octagon, not a rectangle. Nesting rectangles nests BOXES: an audit
    // measured the result as a three-step luminance staircase with three
    // traceable vertical edges, every step far above the 15-bit quantum. A
    // fan of eight triangles costs four more primitives on a GPU measured at
    // 17-35% busy and has no long straight edge to trace, so the same stack of
    // Average blends reads as a disc falling off instead of cards stacked up.
    // Octagon corner offset: 0.4142 (tan 22.5 deg), i.e. 53/128.
    let (ox, oy) = ((hw as i32 * 53 / 128) as i16, (hh as i32 * 53 / 128) as i16);
    let pts: [(i16, i16); 8] = [
        (cx - ox, cy - hh),
        (cx + ox, cy - hh),
        (cx + hw, cy - oy),
        (cx + hw, cy + oy),
        (cx + ox, cy + hh),
        (cx - ox, cy + hh),
        (cx - hw, cy + oy),
        (cx - hw, cy - oy),
    ];
    let mut i = 0usize;
    while i < 6 {
        ui_tri_blend([pts[0], pts[i + 1], pts[i + 2]], col.0, col.1, col.2);
        i += 1;
    }
}

/// Java's sun and moon sizes (its sky renderer: a 30-unit half-size quad for
/// the sun and 20 for the moon, 100 units away), in screen pixels at
/// PROJ_H: tan 16.7 deg and tan 11.3 deg. In the sun texture the bright
/// square is the middle half and a faint glow fills the rest, fading out by
/// about 15 deg from the centre: that is when the wiki has the sun vanish,
/// its centre 15 deg under the horizon at 13,702 and again at 22,300
/// (minecraft.wiki/w/Daylight_cycle). The moon texture is the disc on black,
/// so only its middle half shows.
const SUN_CORE_PX: i16 = (PROJ_H * 15 / 100) as i16;
const SUN_HALO_PX: i16 = (PROJ_H * 268 / 1000) as i16; // tan 15 deg
const MOON_CORE_PX: i16 = (PROJ_H * 10 / 100) as i16;

/// A Gouraud triangle cut at the horizon line `ymax`: only the part above
/// it is drawn, colours interpolated along the cut. The sun and moon set
/// BEHIND the horizon; drawn whole, a low sun showed through the ground
/// haze below the skyline wherever no terrain covered it.
fn tri_above(v: [(i16, i16); 3], c: [(u8, u8, u8); 3], ymax: i32, add: bool) {
    let mut pv: [(i32, i32); 4] = [(0, 0); 4];
    let mut pc: [(i32, i32, i32); 4] = [(0, 0, 0); 4];
    let mut n = 0;
    let mut i = 0;
    while i < 3 {
        let j = (i + 1) % 3;
        let (a, b) = (v[i], v[j]);
        let (ca, cb) = (c[i], c[j]);
        let ain = (a.1 as i32) <= ymax;
        let bin = (b.1 as i32) <= ymax;
        if ain {
            pv[n] = (a.0 as i32, a.1 as i32);
            pc[n] = (ca.0 as i32, ca.1 as i32, ca.2 as i32);
            n += 1;
        }
        if ain != bin {
            let (ay, by) = (a.1 as i32, b.1 as i32);
            let num = ymax - ay;
            let den = by - ay;
            let l = |p: i32, q: i32| p + (q - p) * num / den;
            pv[n] = (l(a.0 as i32, b.0 as i32), ymax);
            pc[n] = (
                l(ca.0 as i32, cb.0 as i32),
                l(ca.1 as i32, cb.1 as i32),
                l(ca.2 as i32, cb.2 as i32),
            );
            n += 1;
        }
        i += 1;
    }
    let mut k = 1;
    while k + 1 < n {
        let t = [pv[0], pv[k], pv[k + 1]];
        let tc = [pc[0], pc[k], pc[k + 1]];
        let vv = [
            (t[0].0 as i16, t[0].1 as i16),
            (t[1].0 as i16, t[1].1 as i16),
            (t[2].0 as i16, t[2].1 as i16),
        ];
        let cc = [
            (tc[0].0 as u8, tc[0].1 as u8, tc[0].2 as u8),
            (tc[1].0 as u8, tc[1].1 as u8, tc[1].2 as u8),
            (tc[2].0 as u8, tc[2].1 as u8, tc[2].2 as u8),
        ];
        if add {
            ui_tri_add_gouraud(vv, cc);
        } else {
            ui_tri_gouraud(vv, cc);
        }
        k += 1;
    }
}

/// A flat square cut at the horizon line `ymax`.
fn square_above(x: i16, y: i16, hw: i16, ymax: i32, col: (u8, u8, u8)) {
    let top = y as i32 - hw as i32;
    let bot = (y as i32 + hw as i32).min(ymax);
    if bot <= top {
        return;
    }
    ui_quad_flat(
        [
            (x - hw, top as i16),
            (x + hw, top as i16),
            (x - hw, bot as i16),
            (x + hw, bot as i16),
        ],
        col.0,
        col.1,
        col.2,
    );
}

/// The sun: an opaque core square and an additive square halo around it,
/// both cut at the horizon line.
fn draw_sun(x: i16, y: i16, hy: i32) {
    let (c, h) = (SUN_CORE_PX, SUN_HALO_PX);
    let warm = (96, 88, 52);
    let off = (0, 0, 0);
    let inner = [
        (x - c, y - c),
        (x + c, y - c),
        (x + c, y + c),
        (x - c, y + c),
    ];
    let outer = [
        (x - h, y - h),
        (x + h, y - h),
        (x + h, y + h),
        (x - h, y + h),
    ];
    let mut k = 0;
    while k < 4 {
        let n = (k + 1) % 4;
        tri_above([inner[k], outer[k], outer[n]], [warm, off, off], hy, true);
        tri_above([inner[k], outer[n], inner[n]], [warm, off, warm], hy, true);
        k += 1;
    }
    square_above(x, y, c, hy, (0xFF, 0xF4, 0xC8));
}

/// A camera-facing flat square (sun, moon, star).
fn billboard(cx: i16, cy: i16, hw: i16, hh: i16, col: (u8, u8, u8)) {
    ui_quad_flat(
        [
            (cx - hw, cy - hh),
            (cx + hw, cy - hh),
            (cx - hw, cy + hh),
            (cx + hw, cy + hh),
        ],
        col.0,
        col.1,
        col.2,
    );
}

/// A direction on the celestial sphere from azimuth/elevation (Q12 angles).
fn sky_dir(az: u16, el: u16) -> (i32, i32, i32) {
    let ce = sincos::cos_q12(el);
    (
        (ce * sincos::sin_q12(az)) >> 12,
        sincos::sin_q12(el),
        (ce * sincos::cos_q12(az)) >> 12,
    )
}

/// Horizontal half-angle of the view, in Q12 units (4096 = full turn). The
/// screen is 320 wide with the projection plane at PROJ_H, so the edge of the
/// screen is atan(160/PROJ_H) off-axis -- about 42 degrees.
const SKY_HALF_FOV: i32 = 478;

#[inline]
fn sky_half_fov() -> i32 {
    // atan(proj_cx / PROJ_H) in Q12 units: 478 at 320x240, 571 at 426x240,
    // and the exact wider half-angle for arbitrary PC window aspects.
    #[cfg(not(target_arch = "mips"))]
    {
        sincos::atan2_q12_fine(proj_cx() as i32, PROJ_H) as i32
    }
    #[cfg(target_arch = "mips")]
    {
        SKY_HALF_FOV
    }
}
/// Columns and rows in the sky mesh. 4x3 quads replaces the old 2 triangles at
/// the same total fill, and buys per-azimuth colour, which is what makes a
/// sunset a BAND IN THE SUN'S DIRECTION rather than a global orange wash.
const SKY_COLS: usize = 4;

/// Draw the sky behind the world: a gouraud dome, the sun and moon arcing over
/// the day, night stars, and a drifting cloud band. Must run before the world
/// OT is submitted so terrain paints over it.
#[inline(never)]
/// `day` is the world clock, not a frame count: the moon phase below counts
/// days off it, and sleeping has to advance the moon.
fn draw_sky(cam: &Camera, day: u32, tod: u32, light: u8, horizon: (u8, u8, u8), raining: bool) {
    let h = SCREEN_H as i16;
    // Zenith is tracked in its own right, not derived from the horizon. The old
    // code scaled the horizon down by fixed ratios, so a warm sunset horizon
    // dragged the entire dome to brown and dawn came out mauve.
    let lf = light as i32 - NIGHT_LIGHT;
    let ld = 128 - NIGHT_LIGHT;
    let zenith = if raining {
        (
            (horizon.0 as u32 * 88 / 100) as u8,
            (horizon.1 as u32 * 90 / 100) as u8,
            (horizon.2 as u32 * 94 / 100) as u8,
        )
    } else {
        (
            lerp_u8(SKY_NIGHT_ZENITH.0, SKY_DAY_ZENITH.0, lf, ld),
            lerp_u8(SKY_NIGHT_ZENITH.1, SKY_DAY_ZENITH.1, lf, ld),
            lerp_u8(SKY_NIGHT_ZENITH.2, SKY_DAY_ZENITH.2, lf, ld),
        )
    };

    // Anchor the pale haze to the REAL horizon line instead of the bottom of the
    // screen. Looking level, the old gradient spent three quarters of its range
    // on rows the terrain covers, so the visible skyline was nearly pure zenith
    // and met the ground with no haze at all. Looking straight up or down has
    // no horizon on screen: send the line off past the view (the old fallback
    // pinned it at mid-screen, painting ground haze below it and cutting the
    // sun and moon in half).
    let hy = if cam.cp > 32 {
        (CY as i32 + cam.sp * PROJ_H / cam.cp).clamp(-2048, 2048)
    } else if cam.sp > 0 {
        2048
    } else {
        -2048
    };

    // Sun azimuth: the disc always sits in the x=0 plane, so its horizontal
    // direction is simply the sign of `c` below. Warmth at a given screen column
    // is the sunset strength scaled by how much that column faces the sun.
    let phi = 1024 + celestial_q12(java_time(tod));
    let sun_c = sincos::cos_q12((phi & 0x0FFF) as u16);
    let warmth = sunset_warmth(tod, raining);

    let mut col: [(u8, u8, u8); SKY_COLS + 1] = [horizon; SKY_COLS + 1];
    let mut i = 0usize;
    while i <= SKY_COLS {
        let off = (i as i32 - SKY_COLS as i32 / 2) * 2 * sky_half_fov() / SKY_COLS as i32;
        // cos(yaw + off), Q12: how much this column looks along +Z.
        let cs = sincos::cos_q12((off & 0x0FFF) as u16);
        let sn = sincos::sin_q12((off & 0x0FFF) as u16);
        let caz = (cam.cy * cs - cam.sy * sn) >> 12;
        // Dot with the sun's horizontal unit, which is +Z or -Z.
        let facing = if sun_c >= 0 { caz } else { -caz };
        let k = (warmth * facing.max(0)) >> 12;
        col[i] = (
            lerp_u8(horizon.0 as i32, SUNSET.0, k, 255),
            lerp_u8(horizon.1 as i32, SUNSET.1, k, 255),
            lerp_u8(horizon.2 as i32, SUNSET.2, k, 255),
        );
        i += 1;
    }

    // Three bands: zenith to a midway blend, midway to the haze at the horizon,
    // then haze continuing below (terrain covers most of it, but not when you
    // look up over a valley).
    let mid = |a: (u8, u8, u8), b: (u8, u8, u8)| {
        (
            ((a.0 as u16 + b.0 as u16) / 2) as u8,
            ((a.1 as u16 + b.1 as u16) / 2) as u8,
            ((a.2 as u16 + b.2 as u16) / 2) as u8,
        )
    };
    // BELOW the horizon line the sky is GROUND HAZE, not more horizon blue.
    // Terrain covers most of that region, but not all of it: a sightline
    // grazing a dune crest onto ground beyond FAR_Z reveals whatever is
    // painted here as a sliver between two terrain faces. Horizon blue read
    // as a glitch line; a fade to dark shadow still read as a line against
    // pale sand. What a sightline past a crest WOULD hit is more distant
    // fogged ground, so paint that: the tone far terrain actually renders at
    // through the fog ramp (~(205,192,152) by day, skylight-scaled). The
    // blend from horizon colour completes within ~40px of the skyline --
    // slivers sit in that range or below, so they land on the haze itself,
    // which is within a few percent of the sunlit sand beside them.
    let haze = ground_haze(light);
    // Colour of the sky gradient at screen row `y` for one horizon column.
    // Evaluated at the clipped band edges (not just at the clamped stops), so
    // when the true horizon is off-screen the visible rows stay on the proper
    // zenith→mid or col→haze slope instead of jumping to the clamped stop.
    let sky_at = |y: i32, c: (u8, u8, u8)| -> (u8, u8, u8) {
        let m = mid(zenith, c);
        if y >= hy + 14 {
            haze
        } else if y >= hy {
            let t = (y - hy).clamp(0, 14);
            (
                lerp_u8(c.0 as i32, haze.0 as i32, t, 14),
                lerp_u8(c.1 as i32, haze.1 as i32, t, 14),
                lerp_u8(c.2 as i32, haze.2 as i32, t, 14),
            )
        } else if y >= hy / 2 {
            let den = (hy - hy / 2).max(1);
            let t = (y - hy / 2).clamp(0, den);
            (
                lerp_u8(m.0 as i32, c.0 as i32, t, den),
                lerp_u8(m.1 as i32, c.1 as i32, t, den),
                lerp_u8(m.2 as i32, c.2 as i32, t, den),
            )
        } else {
            let den = (hy / 2).max(1);
            let t = y.clamp(0, den);
            (
                lerp_u8(zenith.0 as i32, m.0 as i32, t, den),
                lerp_u8(zenith.1 as i32, m.1 as i32, t, den),
                lerp_u8(zenith.2 as i32, m.2 as i32, t, den),
            )
        }
    };
    let rows: [i16; 5] = [
        0,
        (hy / 2).clamp(0, h as i32) as i16,
        hy.clamp(0, h as i32) as i16,
        (hy + 14).clamp(0, h as i32) as i16,
        h,
    ];
    // Colours along a band's two edges; a band's lower edge is the next one's
    // upper edge, and every column but the ends serves two quads.
    let edge_at = |y: i16| -> [(u8, u8, u8); SKY_COLS + 1] {
        let mut e = col;
        let mut c = 0usize;
        while c <= SKY_COLS {
            e[c] = sky_at(y as i32, col[c]);
            c += 1;
        }
        e
    };
    let mut upper = edge_at(rows[0]);
    let mut r = 0usize;
    while r < 4 {
        let (y0, y1) = (rows[r], rows[r + 1]);
        if y1 <= y0 {
            r += 1;
            continue;
        }
        let lower = edge_at(y1);
        let mut c = 0usize;
        while c < SKY_COLS {
            let x0 = (c as i32 * screen_w() as i32 / SKY_COLS as i32) as i16;
            let x1 = ((c + 1) as i32 * screen_w() as i32 / SKY_COLS as i32) as i16;
            let (top, topr, bot, botr) = (upper[c], upper[c + 1], lower[c], lower[c + 1]);
            ui_tri_gouraud([(x0, y0), (x1, y0), (x0, y1)], [top, topr, bot]);
            ui_tri_gouraud([(x1, y0), (x0, y1), (x1, y1)], [topr, bot, botr]);
            c += 1;
        }
        upper = lower;
        r += 1;
    }

    // Sun and (opposite) moon arc through the north-south vertical plane, one
    // full turn per day; phi = 90deg (zenith) at noon.
    // phi = 90 degrees (zenith) at noon, along Java's eased celestial angle.
    let phi = 1024 + celestial_q12(java_time(tod));
    let s = sincos::sin_q12((phi & 0x0FFF) as u16); // elevation, Q12
    let c = sincos::cos_q12((phi & 0x0FFF) as u16);
    // Overcast hides both: a sun disc burning through a grey rain sky was the
    // single most wrong-looking thing on screen. Sun/moon also track the
    // skylight now, so they dim into dusk instead of staying full-bright in an
    // almost-black sky.
    if !raining {
        // Drawn until its halo, 15 deg from the centre, has set: sin 15.5.
        if s > -1094 {
            if let Some((x, y, _)) = project_dir(cam, 0, s, c) {
                // Java's sun stays a near-white pale disc right down to the
                // horizon; it does not dim with skylight. Around sunrise and
                // sunset it sits inside a warm glow, which is a real quad in
                // Java too, not an invention.
                // Warm glow around the low sun: a GOURAUD FAN, ten triangles
                // from a pale core vertex out to rim vertices carrying the sky's
                // own colour, so the hardware interpolates the falloff and the
                // rim is invisible against what it sits on. No blend mode in the
                // path at all.
                //
                // Worth recording how long this took. I "fixed" this five times
                // and each time measured no halo at any radius, so I blamed the
                // blend arithmetic, then the shape, then the packet pool, and
                // eventually deleted the feature as unfixable. All five
                // verifications were worthless: this whole block sits inside
                // `if let Some(..) = project_dir(..)`, the spawn faces yaw 0, and
                // the dusk sun is at azimuth 2048 -- directly BEHIND the camera.
                // Every capture I took was of the opposite half of the sky. A
                // magenta probe triangle at a fixed screen position read 0 pixels
                // facing away and 1,280 facing the sun, which is the test that
                // should have come first.
                if warmth > 0 {
                    let rim = col[SKY_COLS / 2];
                    let core = (
                        lerp_u8(rim.0 as i32, 255, warmth, 255),
                        lerp_u8(rim.1 as i32, 246, warmth, 255),
                        lerp_u8(rim.2 as i32, 205, warmth, 255),
                    );
                    const SEG: usize = 10;
                    let rr = 44i32 + (warmth * 28 / 255);
                    let mut k = 0usize;
                    while k < SEG {
                        let a0 = (k as i32 * 4096 / SEG as i32) as u16 & 0x0FFF;
                        let a1 = ((k + 1) as i32 * 4096 / SEG as i32) as u16 & 0x0FFF;
                        let p0 = (
                            x + ((sincos::cos_q12(a0) * rr) >> 12) as i16,
                            y + ((sincos::sin_q12(a0) * rr * 2 / 3) >> 12) as i16,
                        );
                        let p1 = (
                            x + ((sincos::cos_q12(a1) * rr) >> 12) as i16,
                            y + ((sincos::sin_q12(a1) * rr * 2 / 3) >> 12) as i16,
                        );
                        tri_above([(x, y), p0, p1], [core, rim, rim], hy, false);
                        k += 1;
                    }
                }
                draw_sun(x, y, hy);
            }
        }
        // The moon's visible disc is 5.7 deg from its centre: sin 6.
        if -s > -428 {
            if let Some((x, y, _)) = project_dir(cam, 0, -s, -c) {
                // The moon used to be scaled by `light` too, which at night is
                // 38/128 -- it rendered DARKER than the cloud slabs and was
                // genuinely hard to find in the sky. It is the brightest thing
                // up there in Java.
                square_above(x, y, MOON_CORE_PX, hy, (0xE8, 0xEA, 0xF4));
                // Phase: a sky-coloured occluder slid across the disc. Eight
                // phases over eight days, as in Java.
                let ph = ((day / DAY_LEN) % 8) as i32; // Java's moon phase: days % 8
                if ph != 0 {
                    let shift = ((ph - 4) as i16) * MOON_CORE_PX / 2;
                    square_above(x + shift, y, MOON_CORE_PX, hy, zenith);
                }
            }
        }
    }

    // Stars fade in as the sky darkens. Fixed directions, pan with the camera.
    // ponytail: a hash spread, not a real star catalogue. 36 stars: 72 cost
    // ~23K cyc/frame (2 divides each in project_dir) -- the whole night-vs-day
    // delta that tipped frames past the 2-vblank 30fps line.
    // Gate on the TIME OF DAY, not on `light`: `light` carries the rain dimming,
    // so the old test lit up the whole star field during a midday shower.
    let nightness = 128i32 - day_light(tod, 0, 0) as i32;
    if !raining && nightness > 16 {
        let a = (nightness.min(96) * 255 / 96) as u8;
        let star = (a, a, a);
        let mut i = 0u32;
        while i < 36 {
            let hsh = i.wrapping_mul(2654435761);
            let (dx, dy, dz) = sky_dir((hsh & 0x0FFF) as u16, (170 + ((hsh >> 13) & 0x3FF)) as u16);
            if let Some((x, y, _)) = project_dir(cam, dx, dy, dz) {
                billboard(x, y, 1, 1, star);
            }
            i += 1;
        }
    }

    // A drifting band of white puffs high in the sky, dimmed by skylight. Drawn
    // OPAQUE (Java clouds read as solid white) -- the old Average blend washed
    // them to pale sky-blue. Widths vary a little for a fluffier band.
    let cloud = cloud_color(tod, light);
    // Clouds sit on a flat layer overhead, so their screen size has to fall off
    // with distance: half-width scales with sin(elevation) over camera depth.
    // The old code drew a FIXED 22..40px half-width in every direction, which is
    // why they read as grey slabs pasted onto the sky rather than a receding
    // band. Clamped at the top so one drifting out past the edge of view cannot
    // blow up into a screen-filler.
    // Clouds live on a FLAT PLANE at a fixed altitude, as Java's do, and the
    // band drifts by translating that plane. The old code added the drift to
    // each puff's AZIMUTH, which orbited them around the camera like a carousel
    // -- they never crossed overhead, never sank toward the horizon and never
    // left the sky, and elevation was pinned to a narrow 13-23 degree band so
    // the whole lower sky was empty. Offsetting in world XZ instead makes them
    // converge toward the horizon for free, because project_dir is doing real
    // perspective on the offset vector.
    const CLOUD_H: i32 = 300; // altitude of the deck above the eye
    const CLOUD_SPAN: i32 = 4096; // how far the deck extends before it wraps
    let drift = (day as i32 * 3) % CLOUD_SPAN;
    let mut i = 0i32;
    while i < 34 {
        // A scattered but stable grid: two coprime strides so the cells do not
        // line up into rows.
        let ox = ((i * 617) % CLOUD_SPAN) - CLOUD_SPAN / 2;
        let oz = (((i * 971) + drift) % CLOUD_SPAN) - CLOUD_SPAN / 2;
        if let Some((x, y, z2)) = project_dir(cam, ox, CLOUD_H, oz) {
            // Screen size falls off with depth on its own now.
            let hw = ((22000 / z2.max(1)) + (i & 3) * 3).clamp(4, 110) as i16;
            let hh = (hw / 3).max(2);
            let step = if i & 1 == 0 { hw / 2 } else { -(hw / 2) };
            ui_quad_flat(
                [
                    (x - hw, y - hh),
                    (x + hw, y - hh),
                    (x - hw, y + hh),
                    (x + hw, y + hh),
                ],
                cloud.0,
                cloud.1,
                cloud.2,
            );
            let (a, b) = (x + step - hw / 2, x + step + hw / 2);
            ui_quad_flat(
                [(a, y - hh * 2), (b, y - hh * 2), (a, y), (b, y)],
                cloud.0,
                cloud.1,
                cloud.2,
            );
        }
        i += 1;
    }
}

/// Cloud colour. In clear weather the deck is white dimmed by the skylight,
/// as before. Weather greys it Java's way (ClientLevel.getCloudColor): rain
/// blends it 95% toward 0.6 of its own grey and thunder a further 95% toward
/// 0.2 of it, both by their levels, under the time of day's brightness. Under
/// a full thunderstorm the deck goes from white to a dark slate.
#[inline(never)]
fn cloud_color(tod: u32, light: u8) -> (u8, u8, u8) {
    let rain = rain_amount();
    let thunder = thunder_amount();
    let lit = light as i32;
    let mut c = (
        (0xF0 * lit / 128).min(255),
        (0xF2 * lit / 128).min(255),
        (0xF8 * lit / 128).min(255),
    );
    if rain > 0 || thunder > 0 {
        // Java's base is white scaled by the clear-sky brightness; take it
        // from the weather-free curve so the rain is not dimmed twice.
        let day = day_light(tod, 0, 0) as i32;
        c = (0xF0 * day / 128, 0xF2 * day / 128, 0xF8 * day / 128);
        let grey = |c: (i32, i32, i32), k: i32, lvl: i32| {
            let g = (c.0 * 30 + c.1 * 59 + c.2 * 11) / 100 * k / 10;
            let w = lvl * 95 / 100; // 0..242 of 255
            (
                c.0 + (g - c.0) * w / 255,
                c.1 + (g - c.1) * w / 255,
                c.2 + (g - c.2) * w / 255,
            )
        };
        c = grey(c, 6, rain);
        c = grey(c, 2, thunder);
    }
    (c.0 as u8, c.1 as u8, c.2 as u8)
}

/// Depth-to-OT-slot for world geometry. Slot 0 is reserved for the HUD -- it
/// is the slot the DMA walker reaches last, so anything in it paints over
/// everything else -- which confines terrain to `1..=OT_LEN - 1`.
fn depth_slot(depth: i32) -> usize {
    if depth <= NEAR_Z {
        return 1;
    }
    if depth >= FAR_Z {
        return OT_LEN - 1;
    }
    1 + ((depth - NEAR_Z) as usize * (OT_LEN - 2)) / (FAR_Z - NEAR_Z) as usize
}

/// Voxel ray march for the crosshair target, Amanatides-Woo style: step to
/// whichever cell WALL the ray reaches next, so every cell the ray actually
/// passes through gets tested, in order.
///
/// This replaces a fixed 16-unit sample march. Sampling every quarter block
/// cannot skip a whole block along an axis, but it can cut a CORNER: where two
/// solid blocks meet diagonally, consecutive samples land in the two empty
/// diagonal cells and the ray slips between them into whatever is behind. That
/// needs a particular yaw and pitch to line up, which is exactly the itch
/// report of digging "through textures in specific positions of right analog
/// stick", and jagged mined-out cave walls are full of those diagonals.
///
/// It is also CHEAPER than the march it replaces -- at most 19 cell tests over
/// the 4.5-block reach against 18 fixed samples, and usually far fewer -- and
/// the reported place cell is now always face-adjacent to the hit, where the
/// sampler could hand back a diagonal neighbour.
///
/// Portal sheet is not a target, as in Java: the ray goes on through it to
/// whatever is behind, so no outline sits on the sheet and nothing is mined
/// or placed there (`portals` is for the headless fixture only).
#[inline(never)]
fn trace_pick(cam: &Camera, fluids: bool, portals: bool) -> Pick {
    let dir = [(cam.sy * cam.cp) >> 12, cam.sp, (cam.cy * cam.cp) >> 12];
    let pos = [cam.x, cam.y, cam.z];
    let mut cell = [
        world_to_block_x(cam.x),
        world_to_block_y(cam.y),
        world_to_block_z(cam.z),
    ];
    // An axis the ray does not travel along never crosses a wall: park its
    // next-wall distance past the reach so the min-pick below ignores it.
    const NEVER: i32 = i32::MAX / 4;
    // Fractional bits on those distances. Whole world units are NOT enough
    // resolution: two walls a hundredth of a unit apart truncate to the same
    // integer, the tie-break then crosses them in the wrong order, and the ray
    // steps diagonally past the corner they share -- the exact tunnel this
    // rewrite exists to close, just 200x rarer. Ten bits costs nothing (the
    // divisions happen once, at setup) and keeps the worst accumulated value
    // near 2^28, well inside i32 and below NEVER.
    const T_FRAC: u32 = 10;
    let mut step = [0i32; 3];
    let mut t_wall = [NEVER; 3]; // distance to this axis' next cell wall
    let mut t_cell = [NEVER; 3]; // distance between walls on this axis
    let mut a = 0;
    while a < 3 {
        if dir[a] != 0 {
            let mag = dir[a].abs();
            let local = pos[a] - cell[a] * BLOCK; // 0..BLOCK-1 inside the cell
            let to_wall = if dir[a] > 0 { BLOCK - local } else { local };
            step[a] = if dir[a] > 0 { 1 } else { -1 };
            // dir is a Q12 unit vector, so <<12 puts these in world units.
            t_wall[a] = (to_wall << (12 + T_FRAC)) / mag;
            t_cell[a] = (BLOCK << (12 + T_FRAC)) / mag;
        }
        a += 1;
    }
    let reach = PICK_RANGE << T_FRAC;
    let mut place = cell;
    let mut t_in = 0; // where the ray entered `cell`
                      // A ray this long crosses at most ceil(reach)+1 walls per axis.
    let mut guard = 0;
    while guard <= 3 * (PICK_RANGE / BLOCK + 2) {
        let b = get_block_i32(cell[0], cell[1], cell[2]);
        if b != AIR && (fluids || !(is_water(b) || is_lava(b))) && (portals || !is_portal(b)) {
            // A shaped block is only hit where the ray touches one of its
            // boxes: the empty half of a slab cell, the gap beside a door
            // panel or a torch lets the ray go on to what is behind.
            let mut dist = t_in >> T_FRAC;
            let mut hit = true;
            if is_small_block(b) && kind_of(b) != RAIL {
                match shape::ray_hit(b, cell[0], cell[1], cell[2], pos, dir, PICK_RANGE) {
                    Some(t) => dist = t,
                    None => hit = false,
                }
            }
            if hit {
                return Pick {
                    hit: true,
                    dist,
                    bx: cell[0],
                    by: cell[1],
                    bz: cell[2],
                    px: place[0],
                    py: place[1],
                    pz: place[2],
                };
            }
        }
        let a = if t_wall[0] <= t_wall[1] && t_wall[0] <= t_wall[2] {
            0
        } else if t_wall[1] <= t_wall[2] {
            1
        } else {
            2
        };
        if t_wall[a] > reach {
            break;
        }
        place = cell;
        cell[a] += step[a];
        t_in = t_wall[a];
        t_wall[a] += t_cell[a];
        guard += 1;
    }
    NO_PICK
}

/// The destroy-stage crack, drawn over the face of the block being mined.
///
/// The pick ray reports the block AND the empty cell in front of it (px/py/pz),
/// so their difference is the face normal -- no extra ray work. Blended, and one
/// quad, on a GPU measured at 17-35% busy.
#[inline(never)]
fn draw_break_overlay(cam: &Camera, pick: Pick, progress: u32, den: u32) {
    if !pick.hit || den == 0 || progress == 0 {
        return;
    }
    let stage = ((progress * 4) / den).min(3) as u8;
    let tile = tex::T_CRACK0 + stage;
    let (bx, by, bz) = (pick.bx, pick.by, pick.bz);
    let x0 = block_to_world_x(bx);
    let x1 = x0 + BLOCK;
    let y0 = by * BLOCK;
    let y1 = y0 + BLOCK;
    let z0 = block_to_world_z(bz);
    let z1 = z0 + BLOCK;
    // Vanilla paints the destroy stage on the whole block, not one face; draw
    // every camera-facing face (up to three are visible on a cube).
    let mut dir = 0usize;
    while dir < 6 {
        let facing = match dir {
            0 => cam.x > x1,
            1 => cam.x < x0,
            2 => cam.y > y1,
            3 => cam.y < y0,
            4 => cam.z > z1,
            _ => cam.z < z0,
        };
        if facing {
            draw_break_face(cam, dir, x0, x1, y0, y1, z0, z1, tile);
        }
        dir += 1;
    }
}

/// One face of the destroy-stage overlay, lifted a unit off the surface so it
/// does not z-fight the block.
#[allow(clippy::too_many_arguments)]
#[inline(never)]
#[optimize(size)]
fn draw_break_face(
    cam: &Camera,
    dir: usize,
    x0: i32,
    x1: i32,
    y0: i32,
    y1: i32,
    z0: i32,
    z1: i32,
    tile: u8,
) {
    const E: i32 = 1;
    let v = match dir {
        0 => [
            (x1 + E, y1, z0),
            (x1 + E, y1, z1),
            (x1 + E, y0, z0),
            (x1 + E, y0, z1),
        ],
        1 => [
            (x0 - E, y1, z1),
            (x0 - E, y1, z0),
            (x0 - E, y0, z1),
            (x0 - E, y0, z0),
        ],
        2 => [
            (x0, y1 + E, z0),
            (x1, y1 + E, z0),
            (x0, y1 + E, z1),
            (x1, y1 + E, z1),
        ],
        3 => [
            (x0, y0 - E, z1),
            (x1, y0 - E, z1),
            (x0, y0 - E, z0),
            (x1, y0 - E, z0),
        ],
        4 => [
            (x1, y1, z1 + E),
            (x0, y1, z1 + E),
            (x1, y0, z1 + E),
            (x0, y0, z1 + E),
        ],
        _ => [
            (x0, y1, z0 - E),
            (x1, y1, z0 - E),
            (x0, y0, z0 - E),
            (x1, y0, z0 - E),
        ],
    };
    let mut pp = [(0i16, 0i16); 4];
    let mut i = 0;
    while i < 4 {
        let Some(p) = project_world(cam, v[i]) else {
            return;
        };
        if p.z <= NEAR_Z {
            return;
        }
        pp[i] = (p.x, p.y);
        i += 1;
    }
    let bt = unsafe { &BLOCK_TEX };
    let (u, vv) = tex::tile_uv(tile);
    let win = TextureWindow::power_of_two_tile(u, vv, 16, 16);
    // OPAQUE, plain CLUT: index 0 is texel 0x0000, which the GPU never paints
    // even for opaque prims, so the block shows through between the fracture
    // lines while the lines themselves land full-strength. (An Average blend
    // here halved the contrast and the cracks vanished at 320x240; clut_alpha
    // is worse still -- its index 0 is semi-transparent black, a uniform
    // darken.)
    let mat = TextureMaterial::opaque(bt.clut[tile as usize], bt.tpage, (128, 128, 128))
        .with_texture_window(win);
    ui_quad_textured(pp, [(0, 0), (16, 0), (0, 16), (16, 16)], mat);
}

fn draw_pick_outline(cam: &Camera, pick: Pick) {
    if !pick.hit {
        return;
    }
    let b = get_block_i32(pick.bx, pick.by, pick.bz);
    if is_small_block(b) {
        // The outline follows the boxes of the shape, as Java's does.
        let mut ps = [shape::EMPTY; shape::MAX_PARTS];
        let n = shape::parts(b, &mut ps);
        let mut i = 0;
        while i < n {
            let (x0, y0, z0, x1, y1, z1) = shape::world_box(&ps[i], pick.bx, pick.by, pick.bz);
            draw_box_outline(cam, x0, y0, z0, x1, y1, z1);
            i += 1;
        }
        return;
    }
    let x0 = block_to_world_x(pick.bx);
    let y0 = pick.by * BLOCK;
    let z0 = block_to_world_z(pick.bz);
    draw_box_outline(cam, x0, y0, z0, x0 + BLOCK, y0 + BLOCK, z0 + BLOCK);
}

/// The twelve edges of a world-unit box, as thin lines.
#[optimize(size)]
fn draw_box_outline(cam: &Camera, x0: i32, y0: i32, z0: i32, x1: i32, y1: i32, z1: i32) {
    let pts = [
        (x0, y0, z0),
        (x1, y0, z0),
        (x1, y1, z0),
        (x0, y1, z0),
        (x0, y0, z1),
        (x1, y0, z1),
        (x1, y1, z1),
        (x0, y1, z1),
    ];
    let edges: [(usize, usize); 12] = [
        (0, 1),
        (1, 2),
        (2, 3),
        (3, 0),
        (4, 5),
        (5, 6),
        (6, 7),
        (7, 4),
        (0, 4),
        (1, 5),
        (2, 6),
        (3, 7),
    ];
    for &(a, b) in &edges {
        let av = camera_space_world(cam, pts[a]);
        let bv = camera_space_world(cam, pts[b]);
        let va = ClipVert {
            x: av.0,
            y: av.1,
            z: av.2,
            ..EMPTY_CLIP_VERT
        };
        let vb = ClipVert {
            x: bv.0,
            y: bv.1,
            z: bv.2,
            ..EMPTY_CLIP_VERT
        };
        if let Some((ca, cb)) = clip_line_segment(va, vb) {
            let pa = clip_project(&ca);
            let pb = clip_project(&cb);
            ui_line_raw(pa.x, pa.y, pb.x, pb.y, 12, 12, 14);
        }
    }
}

/// Bottom-centre hotbar: one slot per placeable block, the selected one framed.
/// Icons are the block's side tile drawn as a 16x16 sprite from the atlas.
const HOTBAR_VIS: usize = 9; // the 9 real hotbar slots, vanilla-style

// Bottom-HUD rows, stacked upward from the hotbar. The hotbar tray spans
// HUD_HOTBAR_Y-2 .. +22 and the selected slot's frame overhangs it by another
// 2px, so nothing may sit below HUD_XP_Y. These used to be open-coded as
// `SCREEN_H - 18 - 4 - n` in five places, which is how the XP bar ended up
// drawing into the tray.
const HUD_HOTBAR_Y: i16 = SCREEN_H as i16 - 22; // slot top row
const HUD_XP_Y: i16 = HUD_HOTBAR_Y - 6; // XP bar (2px tall)
const HUD_ROW_Y: i16 = HUD_XP_Y - 10; // hearts + hunger (7px)
const HUD_ROW2_Y: i16 = HUD_ROW_Y - 9; // armour (7px)
const HUD_ROW3_Y: i16 = HUD_ROW2_Y - 9; // air bubbles (5px)
const HUD_NAME_Y: i16 = HUD_ROW3_Y - 12; // item-name popup, clear of every pip row
const HUD_CHUNK_Y: i16 = 4; // top-centre, out of the hearts/hunger/XP stack
                                         // Hotbar tray geometry, shared so the XP bar can line up with it.
const HOTBAR_SLOT: i16 = 18;
const HOTBAR_W: i16 = HOTBAR_VIS as i16 * HOTBAR_SLOT;
const HOTBAR_X0: i16 = (SCREEN_W as i16 - HOTBAR_W) / 2;

/// Scroll window over a list of `n` items showing `vis` rows, kept so `sel`
/// stays visible. Shared by the hotbar and all three menus -- every menu used to
/// draw its whole list from a fixed origin, so crafting ran 24 rows down to
/// y=476 and the chest 32 rows to y=554 on a 240px screen.
fn list_window(n: usize, vis: usize, sel: usize) -> usize {
    if n <= vis {
        0
    } else {
        sel.saturating_sub(vis / 2).min(n - vis)
    }
}

/// The picture an item shows in a slot: its own icon where it has one, else
/// its block face. Materials used to fall through to the stone tile.
fn icon_tile(item: u8) -> u8 {
    match item {
        COAL_ORE => tex::T_I_COAL,
        IRON_INGOT => tex::T_I_INGOT,
        STICK => tex::T_I_STICK,
        STRING => tex::T_I_STRING,
        BONE => tex::T_I_BONE,
        GUNPOWDER => tex::T_I_POWDER,
        ARROW => tex::T_I_ARROW,
        RAW_MEAT => tex::T_I_RAW_MEAT,
        COOKED_MEAT => tex::T_I_STEAK,
        BREAD => tex::T_I_BREAD,
        RAW_FISH => tex::T_I_RAW_MEAT,
        BOAT => tex::T_I_BOAT,
        MINECART => tex::T_I_MINECART,
        RAIL => tex::T_I_RAIL,
        SEEDS => tex::T_I_SEEDS,
        BOW => tex::T_I_BOW,
        BUCKET => tex::T_I_BUCKET,
        WATER_BUCKET => tex::T_I_WATER_BUCKET,
        LAVA_BUCKET => tex::T_I_LAVA_BUCKET,
        TORCH => tex::T_I_TORCH,
        RSTORCH => tex::T_I_RSTORCH,
        LEVER => tex::T_I_LEVER,
        FLINT_STEEL => tex::T_I_FLINT,
        BOTTLE => tex::T_I_BOTTLE,
        POTION_AWKWARD => tex::T_I_POT_AWKWARD,
        POTION_SPEED => tex::T_I_POT_SPEED,
        POTION_STRENGTH => tex::T_I_POT_STRENGTH,
        POTION_REGEN => tex::T_I_POT_REGEN,
        POTION_FIRE => tex::T_I_POT_FIRE,
        BONEMEAL => tex::T_I_BONEMEAL,
        WIRE => tex::T_I_WIRE,
        SUGAR_CANE => tex::T_I_SUGAR_CANE,
        WHEAT_ITEM => tex::T_I_WHEAT,
        FISHING_ROD => tex::T_I_FISHING_ROD,
        EMBER_CAP => tex::T_I_EMBER_CAP,
        EMBER_ROD => tex::T_I_EMBER_ROD,
        WAILER_TEAR => tex::T_I_WAILER_TEAR,
        MAGMA_PASTE => tex::T_I_MAGMA_PASTE,
        VOID_PEARL => tex::T_I_VOID_PEARL,
        VOID_EYE => tex::T_I_VOID_EYE,
        FURNACE => tex::T_I_FURNACE,
        BED => tex::T_I_BED,
        PISTON => tex::T_I_PISTON,
        ENCHANT => tex::T_I_ENCHANT,
        FENCE => tex::T_I_FENCE,
        GLASS => tex::T_I_GLASS,
        SLAB => tex::T_I_SLAB,
        STAIRS_N => tex::T_I_STAIRS,
        SAPLING => tex::T_SAPLING_CROSS,
        _ if inventory::tool_item_info(item).is_some() => {
            tool_tile(inventory::tool_item_info(item).unwrap().0)
        }
        _ if armor_piece(item).is_some() => armor_tile(armor_piece(item).map_or(1, |a| a.1)),
        _ => face_tile(item, 0),
    }
}

/// A 16x16 atlas tile as a UI sprite, tinted (128 = as authored). Tile
/// indices below TILE_COUNT are also their material row.
#[inline(never)]
fn draw_material(x: i16, y: i16, material: u8, tint: (u8, u8, u8)) {
    let bt = unsafe { &BLOCK_TEX };
    // SAFETY: material is a tile or a colored-wool material row below
    // tex::MATERIAL_COUNT; callers only pass those.
    let clut = unsafe { *bt.clut.get_unchecked(material as usize) };
    let mat = TextureMaterial::opaque(clut, bt.tpage, tint);
    ui_sprite(
        x,
        y,
        16,
        16,
        tex::tile_uv(tex::material_tile(material)),
        mat,
    );
}

#[inline(never)]
fn draw_tile(x: i16, y: i16, tile: u8, tint: (u8, u8, u8)) {
    draw_material(x, y, tile, tint);
}

/// The material row an item's inventory icon draws with (colored wool needs
/// its own CLUT; every other icon tile is an ordinary row).
#[inline]
fn icon_material(item: u8) -> u8 {
    if is_wool(item) {
        wool_material(item)
    } else {
        icon_tile(item)
    }
}

#[inline(never)]
#[optimize(size)]
fn draw_icon(x: i16, y: i16, item: u8, lum: u8) {
    let mut tint = (lum, lum, lum);
    if let Some((t, _)) = armor_piece(item) {
        let c = armor_tint(t);
        let s = |v: u8| (v as u16 * lum as u16 / 128).min(255) as u8;
        tint = (s(c.0), s(c.1), s(c.2));
    } else if let Some((_, tier)) = inventory::tool_item_info(item) {
        let c = tool_tint(tier);
        let s = |v: u8| (v as u16 * lum as u16 / 128).min(255) as u8;
        tint = (s(c.0), s(c.1), s(c.2));
    }
    draw_material(x, y, icon_material(item), tint);
}

#[inline(never)]
#[optimize(size)]
fn draw_item_icon(x: i16, y: i16, stack: inventory::ItemStack, lum: u8) {
    if stack.is_empty() {
        return;
    }
    draw_icon(x, y, stack.item, lum);
}

/// Stack count in the bottom-right of the 17px slot at (x, y), in the 3x5
/// digits (one sprite each, shadow baked in). Capped at 999.
#[inline(never)]
#[optimize(size)]
fn draw_count(x: i16, y: i16, n: u16) {
    let bt = unsafe { &BLOCK_TEX };
    let n = if n > 999 { 999 } else { n };
    let len: i16 = if n >= 100 {
        3
    } else if n >= 10 {
        2
    } else {
        1
    };
    let mut v = n;
    let mut i = len - 1;
    loop {
        let (tile, uv) = tex::digit_uv((v % 10) as u8);
        let mat = TextureMaterial::opaque(bt.clut[tile as usize], bt.tpage, (128, 128, 128));
        ui_sprite(x + 17 - len * 4 + i * 4, y + 11, 4, 6, uv, mat);
        v /= 10;
        if i == 0 {
            break;
        }
        i -= 1;
    }
}

#[inline(never)]
#[optimize(size)]
fn draw_hotbar(_tool: (u8, u8)) {
    let bt = unsafe { &BLOCK_TEX };
    let slot = HOTBAR_SLOT;
    let x0 = (SCREEN_W as i16 - HOTBAR_VIS as i16 * slot) / 2;
    let y0 = HUD_HOTBAR_Y;
    rect(
        x0 - 2,
        y0 - 2,
        HOTBAR_VIS as i16 * slot + 4,
        slot + 4,
        24,
        24,
        30,
    );
    let mut j = 0usize;
    while j < HOTBAR_VIS {
        let st = unsafe { STOCK.slots[j] };
        let sx = x0 + j as i16 * slot;
        rect(sx, y0, 17, 17, 54, 54, 62);
        ui_lines4(sx, y0, &SLOT_EDGES);
        if !st.is_empty() {
            draw_item_icon(sx + 1, y0 + 1, st, 128);
            if st.count != 1 && !crate::mode::creative() {
                draw_count(sx, y0, st.count as u16);
            }
            // Durability bar on any worn durable stack (tools, armor, bow...).
            let max = inventory::item_max_durability(st.item);
            if max > 0 && st.durability > 0 && st.durability < max && !crate::mode::creative() {
                let left = st.durability as i32;
                let m = max as i32;
                let w = (14 * left / m).max(1) as i16;
                let g = (255 * left / m) as u8;
                rect(sx + 2, y0 + 13, 14, 2, 0, 0, 0);
                rect(sx + 2, y0 + 13, w, 1, 255 - g, g, 0);
            }
        }
        if j == unsafe { STOCK.selected } as usize {
            ui_lines4(sx - 2, y0 - 2, &MARK_ROWS);
            ui_lines4(sx - 2, y0 - 2, &MARK_COLS);
        }
        j += 1;
    }
    // Off-hand slot left of the bar, only while it holds a real stack.
    let off = unsafe { STOCK.offhand };
    if !off.is_empty() {
        let ox = x0 - 24;
        rect(ox - 2, y0 - 2, 21, 21, 24, 24, 30);
        rect(ox, y0, 17, 17, 54, 54, 62);
        ui_lines4(ox, y0, &SLOT_EDGES);
        draw_item_icon(ox + 1, y0 + 1, off, 128);
        if off.count != 1 && !crate::mode::creative() {
            draw_count(ox, y0, off.count as u16);
        }
    }
    let _ = bt;
}

/// Ten heart pips, left of the hotbar (2 hp each, rounded up).
/// Experience bar (green) just above the hotbar, filling toward the next level.
#[inline(never)]
#[optimize(size)]
fn draw_xp(xp: i32) {
    let l = xp_level(xp);
    let prog = xp - xp_total(l);
    let span = xp_total(l + 1) - xp_total(l);
    let bx = HOTBAR_X0;
    let bw = HOTBAR_W;
    let by = HUD_XP_Y;
    rect(bx, by, bw, 2, 28, 54, 28);
    let fill = (prog * bw as i32 / span) as i16;
    if fill > 0 {
        rect(bx, by, fill, 2, 110, 235, 70);
    }
}

/// Armour pips one row above the hearts, Java's bar: ten pips of two defense
/// points each (minecraft.wiki/w/Armor), a half pip for an odd point, so a full
/// diamond set fills it and a lone helmet is one pip. Grey for iron, cyan once
/// a diamond piece is worn; hidden when bare.
#[inline(never)]
#[optimize(size)]
fn draw_armor(p: &Player) {
    let (points, _) = armor_points(p);
    if points == 0 {
        return;
    }
    let mut diamond = false;
    let mut k = 0;
    while k < 4 {
        if let Some((1, _)) = armor_piece(unsafe { STOCK.armor[k] }.item) {
            diamond = true;
        }
        k += 1;
    }
    let col = if diamond {
        (120, 200, 220)
    } else {
        (184, 184, 196)
    };
    let x0 = HOTBAR_X0;
    let y = HUD_ROW2_Y;
    let mut i = 0i16;
    while i < 10 {
        let full = (i as i32 + 1) * 2 <= points;
        let half = !full && (i as i32) * 2 < points;
        if full || half {
            rect(
                x0 + i * 8,
                y,
                if full { 7 } else { 3 },
                7,
                col.0,
                col.1,
                col.2,
            );
        }
        i += 1;
    }
}

#[inline(never)]
#[optimize(size)]
fn draw_hearts(health: i32) {
    let total = (MAX_HEALTH / 2) as i16;
    let hearts = ((health + 1) / 2).clamp(0, MAX_HEALTH / 2) as i16;
    let x0 = HOTBAR_X0;
    let y = HUD_ROW_Y;
    let mut i = 0i16;
    while i < total {
        let on = i < hearts;
        let (r, g, b) = if on { (208, 36, 36) } else { (46, 24, 24) };
        let x = x0 + i * 8;
        // Pixel heart: two 3-wide lobes, a full middle row, a tapering tip.
        rect(x, y, 3, 2, r, g, b);
        rect(x + 4, y, 3, 2, r, g, b);
        rect(x, y + 2, 7, 2, r, g, b);
        rect(x + 1, y + 4, 5, 1, r, g, b);
        rect(x + 2, y + 5, 3, 1, r, g, b);
        rect(x + 3, y + 6, 1, 1, r, g, b);
        i += 1;
    }
}

/// Ten hunger pips, right of the hotbar (2 food each, rounded up).
#[inline(never)]
#[optimize(size)]
fn draw_food(food: i32) {
    let total = (MAX_FOOD / 2) as i16;
    let pips = ((food + 1) / 2).clamp(0, MAX_FOOD / 2) as i16;
    let x0 = HOTBAR_X0 + HOTBAR_W - (total * 8 - 1);
    let y = HUD_ROW_Y;
    let mut i = 0i16;
    while i < total {
        let on = i < pips;
        let c = if on { (190, 130, 50) } else { (50, 38, 22) };
        rect(x0 + i * 8, y, 7, 7, c.0, c.1, c.2);
        i += 1;
    }
}

/// Whichever overlay is open, if any. Outlined out of the gameplay loop: MIPS
/// branches only reach +/-128KB and the loop is at that edge.
#[inline(never)]
#[optimize(size)] // menus pause the sim: its bytes are worth more than its cycles
fn draw_menu(font: &FontAtlas, menu: u8, sel: usize, chest_idx: usize, player: Player) {
    if menu == 1 {
        craft::draw_crafting(font, &player);
    } else if menu == 2 {
        inv::draw_chest(font, chest_idx, &player);
    } else if menu == 3 {
        inv::draw_furnace(font, chest_idx, &player);
    } else if menu == MENU_OPTIONS {
        draw_options(font);
    } else if menu == MENU_INV {
        inv::draw_inventory(font, &player);
    } else if menu == MENU_DEAD {
        draw_death(font);
    } else if menu == MENU_CHEAT {
        cheat::draw(font, sel, &player);
    } else if menu == MENU_CONTROLS {
        controls::draw(&controls::Listed, font);
    }
}

/// Vanilla's death pall: the dimmed world under a red wash, YOU DIED, and the
/// one control that leaves it.
fn draw_death(font: &FontAtlas) {
    dim_screen();
    let (w, h) = (screen_w(), SCREEN_H as i16);
    ui_tri_blend([(0, 0), (w, 0), (0, h)], 96, 8, 8);
    ui_tri_blend([(w, 0), (0, h), (w, h)], 96, 8, 8);
    draw_centered(font, 96, "YOU DIED", (0xFF, 0x58, 0x48));
    ui_text(
        font,
        (SCREEN_W as i16 - 64) / 2 + 1,
        96,
        "YOU DIED",
        (0xFF, 0x58, 0x48),
    );
    if last_death().is_some() {
        let mut buf = [0u8; 40];
        let n = death_line(&mut buf, b"DIED AT ");
        let s = unsafe { core::str::from_utf8_unchecked(&buf[..n]) };
        draw_centered(font, 112, s, (0xF0, 0xD0, 0x90));
    }
    let bx = (SCREEN_W as i16 - 92) / 2;
    let nx = ui_badge(font, bx, 140, "X", PS_CROSS) + 3;
    ui_text(font, nx, 140, "RESPAWN", (0xE0, 0xE0, 0xE0));
}

/// Scroll marker at the panel's right edge, level with the first row, when the
/// list runs past the window -- so a menu never silently hides two thirds of
/// itself. Beside the ROWS, not in the header: the chest and furnace header
/// strings reach x=288 and would have run straight into it.
fn menu_scroll_hint(font: &FontAtlas, n: usize, vis: usize, start: usize, x: i16, y: i16) {
    if n <= vis {
        return;
    }
    let above = start > 0;
    let below = start + vis < n;
    let mark = match (above, below) {
        (true, true) => "^v",
        (true, false) => "^",
        _ => "v",
    };
    ui_text(font, x, y, mark, (0x55, 0x55, 0x55));
}

// -- UI display list --------------------------------------------------------
//
// The sky and the whole HUD used to write GP0 directly. Anything that writes
// GP0 after an ordering table's DMA has been kicked pays for the GPU backlog:
// a profiling pass measured ~258K cycles/frame of pure stall, all of it
// absorbed by whichever tail draw happened to touch GP0 first. So the UI does
// not draw immediately any more -- every primitive is built as an OT packet in
// this arena and linked into a chain that goes out by DMA.
//
// Each arena has two chains:
//   SKY_OT  draw-mode state + sky
//   OT      world + plants + mobs + the whole tail
// Frame N's chains rasterise while the CPU builds frame N+1 in the other arena.
// No gameplay renderer writes GP0 directly during that build.
//
// `OrderingTable::clear` chains [N-1] -> ... -> [0] and submission starts at
// [N-1], so slot 0 draws LAST. That is the HUD's slot; `depth_slot` keeps
// world geometry in 1..=OT_LEN-1 so terrain can never interleave with it.
//
// Insertion prepends within a slot, so a flush walks its batch BACKWARDS: the
// first packet built ends up first in the chain, which is the painter order
// the immediate-mode code had.
// 7168, was 8192: the tail of each arena was headroom, and the RAM ceiling
// wanted it back when the settings card landed. ui_alloc drops a primitive,
// not the frame, if this ever binds.
const UI_WORDS: usize = 7168;
const UI_MAX_PACKETS: usize = 1536;
static mut UI_POOL: [[u32; UI_WORDS]; RENDER_ARENAS] = [[0; UI_WORDS]; RENDER_ARENAS];
static mut UI_POOL_N: usize = 0;
static mut UI_OFF: [u16; UI_MAX_PACKETS] = [0; UI_MAX_PACKETS];
static mut UI_WC: [u8; UI_MAX_PACKETS] = [0; UI_MAX_PACKETS];
static mut UI_N: usize = 0;
static mut UI_FLUSHED: usize = 0;

/// Start a fresh frame's UI list. Must run before the first sky primitive.
fn ui_reset() {
    unsafe {
        if UI_POOL_N > BARS_AT {
            // The last frame needed the memory the kept bars are in.
            BARS_FOR = [[0; BARS_KEY]; RENDER_ARENAS];
        }
        UI_POOL_N = 0;
        UI_N = 0;
        UI_FLUSHED = 0;
    }
}

/// Reserve one packet with `words` data words after its tag, returning the tag
/// pointer. Null when the arena is full: the primitive is then dropped, which
/// is a missing HUD pip rather than a corrupted DMA chain.
#[inline]
fn ui_alloc(words: usize) -> *mut u32 {
    unsafe {
        let off = UI_POOL_N;
        if off + words + 1 > UI_WORDS || UI_N >= UI_MAX_PACKETS {
            return core::ptr::null_mut();
        }
        UI_POOL_N = off + words + 1;
        UI_OFF[UI_N] = off as u16;
        UI_WC[UI_N] = words as u8;
        UI_N += 1;
        UI_POOL[RENDER_ARENA].as_mut_ptr().add(off)
    }
}

/// Copy SDK-generated GP0 words into the arena retained until its DMA fence.
fn ui_packet(words: &[u32]) -> bool {
    let packet = ui_alloc(words.len());
    if packet.is_null() {
        return false;
    }
    unsafe { core::ptr::copy_nonoverlapping(words.as_ptr(), packet.add(1), words.len()) };
    true
}

/// Link every packet built since the last flush into `ot`'s `slot`, build
/// order first.
///
/// `inline(never)` here and on the two wrappers below is not a hint: the
/// gameplay loop already sits at the edge of the MIPS +/-128KB branch range,
/// and the telemetry build fails to link ("out of range PC16 fixup") the
/// moment any of this is inlined into it.
#[inline(never)]
fn ui_flush<const N: usize>(ot: &mut OrderingTable<N>, slot: usize) {
    unsafe {
        let mut i = UI_N;
        while i > UI_FLUSHED {
            i -= 1;
            let pool = UI_POOL[RENDER_ARENA].as_mut_ptr();
            let p = pool.add(UI_OFF[i] as usize);
            if UI_WC[i] == BARS_WC {
                // An empty node takes the slot; then it leads to the first of
                // the bars, and the last of them to what the slot held.
                ot.insert(slot, p, 0);
                let (last, words) = BARS_LAST[RENDER_ARENA];
                *pool.add(last as usize) = (words as u32) << 24 | (*p & 0x00FF_FFFF);
                *p = p.add(1) as u32 & 0x00FF_FFFF;
                continue;
            }
            ot.insert(slot, p, UI_WC[i]);
        }
        UI_FLUSHED = UI_N;
    }
}

/// Reset both ordering tables and the UI arena for a new frame.
#[inline(never)]
fn ui_frame_begin() {
    unsafe {
        OT[RENDER_ARENA].clear();
        SKY_OT[RENDER_ARENA].clear();
    }
    ui_reset();
}

/// One empty DMA node per arena that ends the gameplay sky chain by jumping
/// to the head of that arena's world/tail OT, so a frame goes out as a single
/// linked-list walk (see frame_present).
static mut SKY_TO_OT: [u32; RENDER_ARENAS] = [0; RENDER_ARENAS];

/// Link the sky batch. The title screen may submit it immediately because it
/// uses a synchronous renderer; gameplay leaves it queued until frame_present,
/// with the sky chain continuing straight into the world/tail OT.
#[inline(never)]
fn ui_finish_sky(submit_now: bool) {
    unsafe {
        let arena = RENDER_ARENA;
        if !submit_now {
            // Linked into slot 0 before the sky packets, so it is walked
            // after all of them (insertion prepends within a slot).
            let link = core::ptr::addr_of_mut!(SKY_TO_OT[arena]) as *mut u32;
            (*core::ptr::addr_of_mut!(SKY_OT))[arena].insert(0, link, 0);
            *link = OT[arena].submit_head() as u32 & 0x00FF_FFFF;
        }
        ui_flush(&mut (*core::ptr::addr_of_mut!(SKY_OT))[arena], 0);
        if submit_now && !PROFILE_SKIP_SUBMIT {
            // SAFETY: the sky packets live in the static render arena and are
            // not rebuilt until this blocking walk returns.
            gpu::submit_linked_list_raw(SKY_OT[arena].submit_head());
        }
    }
}

/// Link the tail batch (particles, held item, rain, HUD, menus) into the slot
/// the DMA walker reaches last.
#[inline(never)]
fn ui_submit_tail() {
    unsafe {
        let arena = RENDER_ARENA;
        ui_flush(&mut (*core::ptr::addr_of_mut!(OT))[arena], 0);
    }
}

/// Hand the arena the CPU just built to the presenter, which walks it and shows it at the first
/// VBlank after the GPU is done; CPU frame N+1 overlaps GPU frame N. Packet RAM is reusable as
/// soon as its DMA walk finishes (`present::wait_arena_free` before the next build).
#[inline(never)]
fn frame_present(fb: &mut screen::Screen) {
    telemetry::stage_end(50);
    slack::idle_resume(); // the slot wait in submit is spare time too
    telemetry::stage_begin(48);
    // SAFETY: this arena's sky chain, world OT and packets stay untouched while it is walked:
    // CPU building switches to the other arena below, and the build waits (`wait_arena_free`)
    // before it comes back to this one. The chain ends on the draw-done node.
    unsafe { fb.submit_chain(SKY_OT[RENDER_ARENA].submit_head()) };
    unsafe { RENDER_ARENA ^= 1 };
    telemetry::stage_end(48);
    slack::idle_end();
}

#[inline(always)]
fn xy(x: i16, y: i16) -> u32 {
    (x as u16 as u32) | ((y as u16 as u32) << 16)
}

#[inline(always)]
fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

/// Flat-shaded quad (GP0 0x28).
fn ui_quad_flat(v: [(i16, i16); 4], r: u8, g: u8, b: u8) {
    let p = ui_alloc(QuadFlat::WORDS as usize);
    if p.is_null() {
        return;
    }
    let q = QuadFlat::new(v, r, g, b);
    unsafe {
        *p.add(1) = q.color_cmd;
        *p.add(2) = q.v0;
        *p.add(3) = q.v1;
        *p.add(4) = q.v2;
        *p.add(5) = q.v3;
    }
}

/// Gouraud triangle (GP0 0x30).
fn ui_tri_gouraud(v: [(i16, i16); 3], c: [(u8, u8, u8); 3]) {
    let t = TriGouraud::new(v, c);
    ui_packet(&[t.color0_cmd, t.v0, t.color1, t.v1, t.color2, t.v2]);
}

/// Half-blended flat triangle (GP0 0x22). Carries its own E1 draw-mode and E2
/// texture-window words, because the blend bits live in draw-mode state and an
/// OT chain has no "current material" the caller can set up beforehand.
fn ui_tri_blend(v: [(i16, i16); 3], r: u8, g: u8, b: u8) {
    let p = ui_alloc(6);
    if p.is_null() {
        return;
    }
    let mat = TextureMaterial::blended(0, 0, (r, g, b), BlendMode::Average);
    unsafe {
        *p.add(1) = mat.draw_mode_word();
        *p.add(2) = mat.texture_window_word();
        *p.add(3) = packet::FLAT_TRIANGLE | packet::SEMI_TRANSPARENT | rgb(r, g, b);
        *p.add(4) = xy(v[0].0, v[0].1);
        *p.add(5) = xy(v[1].0, v[1].1);
        *p.add(6) = xy(v[2].0, v[2].1);
    }
}

/// Additive Gouraud triangle (GP0 0x32 with the Add blend): black adds
/// nothing, so a fan from a bright edge out to black fades into the sky
/// with no visible rim. Java draws its sun texture additively too.
fn ui_tri_add_gouraud(v: [(i16, i16); 3], c: [(u8, u8, u8); 3]) {
    let p = ui_alloc(8);
    if p.is_null() {
        return;
    }
    let mat = TextureMaterial::blended(0, 0, c[0], BlendMode::Add);
    unsafe {
        *p.add(1) = mat.draw_mode_word();
        *p.add(2) = mat.texture_window_word();
        *p.add(3) =
            packet::SHADED_TRIANGLE | packet::SEMI_TRANSPARENT | rgb(c[0].0, c[0].1, c[0].2);
        *p.add(4) = xy(v[0].0, v[0].1);
        *p.add(5) = rgb(c[1].0, c[1].1, c[1].2);
        *p.add(6) = xy(v[1].0, v[1].1);
        *p.add(7) = rgb(c[2].0, c[2].1, c[2].2);
        *p.add(8) = xy(v[2].0, v[2].1);
    }
}

/// Half-blended flat quad (GP0 0x2A), linked immediately into a world-depth
/// slot instead of joining the HUD batch at slot 0.
fn ui_quad_blend_depth(v: [(i16, i16); 4], r: u8, g: u8, b: u8, slot: usize) {
    let p = ui_alloc(7);
    if p.is_null() {
        return;
    }
    let mat = TextureMaterial::blended(0, 0, (r, g, b), BlendMode::Average);
    unsafe {
        *p.add(1) = mat.draw_mode_word();
        *p.add(2) = mat.texture_window_word();
        *p.add(3) = packet::FLAT_QUAD | packet::SEMI_TRANSPARENT | rgb(r, g, b);
        *p.add(4) = xy(v[0].0, v[0].1);
        *p.add(5) = xy(v[1].0, v[1].1);
        *p.add(6) = xy(v[2].0, v[2].1);
        *p.add(7) = xy(v[3].0, v[3].1);
        let arena = RENDER_ARENA;
        ui_flush(&mut (*core::ptr::addr_of_mut!(OT))[arena], slot);
    }
}

/// Additive flat quad (GP0 0x2A with the Add blend), linked into a world
/// depth slot: lightning, which Java blends additively too.
fn ui_quad_add_depth(v: [(i16, i16); 4], c: (u8, u8, u8), slot: usize) {
    let p = ui_alloc(7);
    if p.is_null() {
        return;
    }
    let mat = TextureMaterial::blended(0, 0, c, BlendMode::Add);
    unsafe {
        *p.add(1) = mat.draw_mode_word();
        *p.add(2) = mat.texture_window_word();
        *p.add(3) = packet::FLAT_QUAD | packet::SEMI_TRANSPARENT | rgb(c.0, c.1, c.2);
        *p.add(4) = xy(v[0].0, v[0].1);
        *p.add(5) = xy(v[1].0, v[1].1);
        *p.add(6) = xy(v[2].0, v[2].1);
        *p.add(7) = xy(v[3].0, v[3].1);
        let arena = RENDER_ARENA;
        ui_flush(&mut (*core::ptr::addr_of_mut!(OT))[arena], slot);
    }
}

/// Monochrome line (GP0 0x40).
/// UI safe-area scale, Q8: 256 is the full 320x240 UI, the smaller steps
/// shrink the HUD and menus toward the centre for televisions that overscan.
static mut UI_SCALE_Q8: u16 = 230;
const UI_SAFE_SCALES: [u16; 4] = [256, 230, 205, 192];

// -- PC-only mouse cursor navigation for menus/inventory --------------------
#[cfg(not(target_arch = "mips"))]
#[derive(Clone, Copy, Default)]
pub(crate) struct UiMouse {
    /// Position in raw 320x240 screen pixels.
    pub pos: Option<(i16, i16)>,
    pub moved: bool,
    pub left: bool,
    pub right: bool,
    pub wheel: i32,
}

#[cfg(not(target_arch = "mips"))]
static mut UI_MOUSE: UiMouse = UiMouse {
    pos: None,
    moved: false,
    left: false,
    right: false,
    wheel: 0,
};

#[cfg(not(target_arch = "mips"))]
pub(crate) fn ui_poll_mouse(active: bool) {
    let (pos, moved, left, right, wheel) = psx_io::ui::poll_mouse(active);
    unsafe {
        UI_MOUSE = UiMouse {
            pos,
            moved,
            left,
            right,
            wheel,
        };
    }
}

#[cfg(not(target_arch = "mips"))]
pub(crate) fn ui_mouse() -> UiMouse {
    unsafe { UI_MOUSE }
}

#[cfg(not(target_arch = "mips"))]
impl UiMouse {
    /// Mouse position mapped back through the UI safe-area transform, i.e.
    /// into the same 320x240 logical coordinates the menu layout uses.
    pub(crate) fn logical(self) -> Option<(i16, i16)> {
        let (mx, my) = self.pos?;
        let s = unsafe { UI_SCALE_Q8 } as i32;
        let inv = |v: i16, center: i16, logical_center: i16| -> i16 {
            let d = (i32::from(v) - i32::from(center)) * 256;
            let r = if d >= 0 { (d + s / 2) / s } else { (d - s / 2) / s };
            (i32::from(logical_center) + r).clamp(-2048, 4095) as i16
        };
        let off = ui_offset_x();
        Some((inv(mx, 160 + off, 160), inv(my, 120, 120)))
    }
}

fn apply_ui_safe(level: u8) {
    unsafe {
        UI_SCALE_Q8 = UI_SAFE_SCALES[(level as usize).min(UI_SAFE_SCALES.len() - 1)];
    }
}

#[inline]
pub(crate) fn ui_map_x(x: i16) -> i16 {
    let off = ui_offset_x() as i32;
    let s = unsafe { UI_SCALE_Q8 } as i32;
    if s == 256 {
        (x as i32 + off) as i16
    } else {
        (160 + off + (((x as i32 - 160) * s + 128) >> 8)) as i16
    }
}

#[inline]
pub(crate) fn ui_map_y(y: i16) -> i16 {
    let s = unsafe { UI_SCALE_Q8 } as i32;
    if s == 256 {
        y
    } else {
        (120 + (((y as i32 - 120) * s + 128) >> 8)) as i16
    }
}

/// Immediate-mode rectangle with the UI safe-area transform (main-menu and
/// word-list screens draw straight to the GPU, not through the display list).
pub(crate) fn rect_now(x: i16, y: i16, w: i16, h: i16, r: u8, g: u8, b: u8) {
    if w <= 0 || h <= 0 {
        return;
    }
    if unsafe { UI_SCALE_Q8 } == 256 && ui_offset_x() == 0 {
        gpu::draw_rect_flat(x, y, w as u16, h as u16, r, g, b);
        return;
    }
    let x0 = ui_map_x(x);
    let y0 = ui_map_y(y);
    let w1 = (ui_map_x(x + w) - x0).max(1) as u16;
    let h1 = (ui_map_y(y + h) - y0).max(1) as u16;
    gpu::draw_rect_flat(x0, y0, w1, h1, r, g, b);
}

/// Immediate-mode text with the UI safe-area transform; fractional scaling
/// keeps the 8px atlas crisp enough at the 90/80/75% steps.
pub(crate) fn text_now(font: &FontAtlas, x: i16, y: i16, text: &str, tint: (u8, u8, u8)) {
    let s = unsafe { UI_SCALE_Q8 };
    if s == 256 {
        font.draw_text(x.wrapping_add(ui_offset_x()), y, text, tint);
    } else {
        font.draw_text_scaled_q8(ui_map_x(x), ui_map_y(y), text, s, s, tint);
    }
}

/// Raw line, for world-space wireframes and the held bow; UI lines go through
/// `ui_line` below and get the safe-area transform.
pub(crate) fn ui_line_raw(x0: i16, y0: i16, x1: i16, y1: i16, r: u8, g: u8, b: u8) {
    let line = LineMono::new(x0, y0, x1, y1, r, g, b);
    ui_packet(&[line.color_cmd, line.v0, line.v1]);
}

fn ui_line(x0: i16, y0: i16, x1: i16, y1: i16, r: u8, g: u8, b: u8) {
    if unsafe { UI_SCALE_Q8 } == 256 && ui_offset_x() == 0 {
        ui_line_raw(x0, y0, x1, y1, r, g, b);
        return;
    }
    let mut ax = ui_map_x(x0);
    let mut ay = ui_map_y(y0);
    let mut bx = ui_map_x(x1);
    let mut by = ui_map_y(y1);
    if ax == bx && x0 != x1 {
        bx = ax + 1;
    }
    if ay == by && y0 != y1 {
        by = ay + 1;
    }
    ui_line_raw(ax, ay, bx, by, r, g, b);
}

/// Four lines around a HUD slot, for `ui_lines4`: the few offsets from the
/// slot's corner they use, and per line its colour word and which offsets its
/// two ends take (x, y, x, y).
struct SlotLines {
    at: [i16; 4],
    lines: [(u32, [u8; 4]); 4],
}

/// Four lines in one packet, drawn in order. Same pixels as four `ui_line`s,
/// but each coordinate goes through the safe-area scale once, not per line.
/// (`ui_line` also keeps a line from shrinking to a point; these are too long.)
#[inline(never)]
#[optimize(size)]
fn ui_lines4(x: i16, y: i16, set: &'static SlotLines) {
    let mut p = ui_alloc(4 * LineMono::WORDS as usize);
    if p.is_null() {
        return;
    }
    let mut px = [0u32; 4];
    let mut py = [0u32; 4];
    let mut i = 0;
    while i < 4 {
        px[i] = ui_map_x(x + set.at[i]) as u16 as u32;
        py[i] = (ui_map_y(y + set.at[i]) as u16 as u32) << 16;
        i += 1;
    }
    i = 0;
    while i < 4 {
        let (c, e) = &set.lines[i];
        unsafe {
            *p.add(1) = *c;
            *p.add(2) = px[(e[0] & 3) as usize] | py[(e[1] & 3) as usize];
            *p.add(3) = px[(e[2] & 3) as usize] | py[(e[3] & 3) as usize];
            p = p.add(3);
        }
        i += 1;
    }
}

const fn line_word(r: u32, g: u32, b: u32) -> u32 {
    0x4000_0000 | b << 16 | g << 8 | r
}

/// The sunken bevel of a 17 pixel hotbar slot.
static SLOT_EDGES: SlotLines = SlotLines {
    at: [0, 16, 0, 0],
    lines: [
        (line_word(30, 30, 36), [0, 0, 1, 0]),
        (line_word(30, 30, 36), [0, 0, 0, 1]),
        (line_word(96, 96, 106), [0, 1, 1, 1]),
        (line_word(96, 96, 106), [1, 0, 1, 1]),
    ],
};

/// The two pixel frame around the chosen slot, from two pixels up and left of
/// it: rows, then columns.
const MARK: u32 = line_word(245, 245, 245);
static MARK_ROWS: SlotLines = SlotLines {
    at: [0, 1, 20, 21],
    lines: [
        (MARK, [1, 1, 2, 1]),
        (MARK, [1, 0, 2, 0]),
        (MARK, [1, 2, 2, 2]),
        (MARK, [1, 3, 2, 3]),
    ],
};
static MARK_COLS: SlotLines = SlotLines {
    at: [0, 1, 20, 21],
    lines: [
        (MARK, [1, 1, 1, 2]),
        (MARK, [0, 1, 0, 2]),
        (MARK, [2, 1, 2, 2]),
        (MARK, [3, 1, 3, 2]),
    ],
};

/// Variable-size textured sprite (GP0 0x64). Rect primitives read their tpage
/// from draw-mode state, so the packet leads with the material's E1 + E2 --
/// exactly what `gpu::draw_sprite_material` writes immediately.
fn ui_sprite(x: i16, y: i16, w: u16, h: u16, uv: (u8, u8), mat: TextureMaterial) {
    let (x, y, w, h) = if unsafe { UI_SCALE_Q8 } == 256 && ui_offset_x() == 0 {
        (x, y, w, h)
    } else {
        let x0 = ui_map_x(x);
        let y0 = ui_map_y(y);
        let w1 = (ui_map_x(x + w as i16) - x0).max(1) as u16;
        let h1 = (ui_map_y(y + h as i16) - y0).max(1) as u16;
        (x0, y0, w1, h1)
    };
    let sprite = Sprite::with_material(x, y, w, h, uv, mat);
    ui_packet(&[
        mat.draw_mode_word(),
        mat.texture_window_word(),
        sprite.color_cmd,
        sprite.xy,
        sprite.uv_clut,
        sprite.wh,
    ]);
}

/// Textured quad with its own texture window (GP0 E2 + 0x2C).
fn ui_quad_textured(v: [(i16, i16); 4], uvs: [(u8, u8); 4], mat: TextureMaterial) {
    let p = ui_alloc(QuadTexturedMaterial::WORDS as usize);
    if p.is_null() {
        return;
    }
    let q = QuadTexturedMaterial::with_material(v, uvs, mat);
    let src = &q as *const QuadTexturedMaterial as *const u32;
    unsafe {
        let mut i = 1usize;
        while i <= QuadTexturedMaterial::WORDS as usize {
            *p.add(i) = *src.add(i);
            i += 1;
        }
    }
}

/// Text, as one GP0 0x64 sprite per glyph out of the font atlas.
fn ui_text(font: &FontAtlas, x: i16, y: i16, text: &str, tint: (u8, u8, u8)) {
    text_run(font, x, y, text, tint, None);
}

/// One run of text: on the screen, scaled as the UI is, or with `board` over
/// that quad (a line of a sign), an equal share of its width to each letter.
///
/// The SDK owns atlas padding, packed origins and glyph advances. This sink
/// only copies its packets into the deferred UI arena.
#[inline(never)]
fn text_run(
    font: &FontAtlas,
    x: i16,
    y: i16,
    text: &str,
    tint: (u8, u8, u8),
    board: Option<&[Proj; 4]>,
) {
    let plain = unsafe { UI_SCALE_Q8 } == 256 && ui_offset_x() == 0;
    let n = text.len() as i32;
    let mut mode = 0;
    let _ = font.emit_text_packets(x, y, text, tint, |w: &[u32]| {
        if w.len() != 4 {
            mode = w[0] & 0x9FF;
            return ui_packet(w);
        }
        if let Some(q) = board {
            // The run's x is 8 pixels a letter: which letter this is.
            let i = (w[1] & 0xFFFF) as i32 / 8;
            let at = |a: usize, i: i32| {
                let (p, r) = (&q[a], &q[a + 1]);
                xy(
                    (p.x as i32 + (r.x as i32 - p.x as i32) * i / n) as i16,
                    (p.y as i32 + (r.y as i32 - p.y as i32) * i / n) as i16,
                )
            };
            let (uv, clut) = (w[2] & 0xFFFF, w[2] & 0xFFFF_0000);
            return ui_packet(&[
                packet::FLAT_TEXTURED_QUAD | (w[0] & 0xFF_FFFF),
                at(0, i),
                uv | clut,
                at(0, i + 1),
                (uv + 8) | (mode << 16),
                at(2, i),
                uv + 0x800,
                at(2, i + 1),
                uv + 0x808,
            ]);
        }
        if plain {
            return ui_packet(w);
        }
        let px = (w[1] & 0xFFFF) as u16 as i16;
        let py = (w[1] >> 16) as u16 as i16;
        let pw = (w[3] & 0xFFFF) as u16 as i16;
        let ph = (w[3] >> 16) as u16 as i16;
        let mx = ui_map_x(px);
        let my = ui_map_y(py);
        let mw = (ui_map_x(px.wrapping_add(pw)) - mx).max(1);
        let mh = (ui_map_y(py.wrapping_add(ph)) - my).max(1);
        ui_packet(&[w[0], xy(mx, my), w[2], xy(mw, mh)])
    });
}

/// A full-screen clear/fill that ignores the UI safe-area scale: backgrounds
/// cover the whole framebuffer, never just the HUD's scaled centre.
fn screen_fill(r: u8, g: u8, b: u8) {
    let w = screen_w();
    ui_quad_flat(
        [
            (0, 0),
            (w, 0),
            (0, SCREEN_H as i16),
            (w, SCREEN_H as i16),
        ],
        r,
        g,
        b,
    );
}

/// Filled rectangle via a flat quad (polygon path). HUD must use this, not
/// `gpu::fill_rect`: GP0(0x02) fill ignores the draw offset and lands in the
/// wrong double-buffer half (flicker). The polygon path respects the offset.
fn rect(x: i16, y: i16, w: i16, h: i16, r: u8, g: u8, b: u8) {
    if w <= 0 || h <= 0 {
        return;
    }
    if unsafe { UI_SCALE_Q8 } == 256 && ui_offset_x() == 0 {
        ui_quad_flat([(x, y), (x + w, y), (x, y + h), (x + w, y + h)], r, g, b);
        return;
    }
    let x0 = ui_map_x(x);
    let y0 = ui_map_y(y);
    let w1 = (ui_map_x(x + w) - x0).max(1);
    let h1 = (ui_map_y(y + h) - y0).max(1);
    ui_quad_flat(
        [(x0, y0), (x0 + w1, y0), (x0, y0 + h1), (x0 + w1, y0 + h1)],
        r,
        g,
        b,
    );
}

// -- Minecraft GUI chrome ---------------------------------------------------
// The menus used to be flat blue-grey boxes, which looked nothing like the
// game they are imitating. Vanilla dims the world behind a GUI and draws its
// widgets from `widgets.png`: a black outline, a light top/left bevel, a dark
// bottom/right bevel, and a two-tone grey face that goes lighter on hover.

/// Row geometry shared by every menu. 8px glyphs on a 13px button with a 14px
/// pitch leaves 1px of air while fitting the eight-row pause page.
const MENU_ROW_H: usize = 14;
const MENU_ROWS_Y: i16 = 44;
const MENU_BTN_X: i16 = 34;
const MENU_BTN_W: i16 = 252;
const MENU_BTN_H: i16 = 13;
/// Text inset: past the outline and bevel, with room to breathe.
const MENU_TEXT_X: i16 = MENU_BTN_X + 8;
/// Scroll marker, clear of the button's right edge.
const MENU_HINT_X: i16 = MENU_BTN_X + MENU_BTN_W + 4;

const MC_LABEL: (u8, u8, u8) = (0xE0, 0xE0, 0xE0);
const MC_LABEL_SEL: (u8, u8, u8) = (0xFF, 0xFF, 0xA0);
const MC_LABEL_OFF: (u8, u8, u8) = (0x9E, 0x9E, 0x9E);

/// Half-blend black over the whole frame. Vanilla darkens the world rather than
/// hiding it behind an opaque panel, and the frozen world is still legible
/// through it.
/// The screen going dark and light again around a night's sleep (sleep.rs):
/// half, three quarters, seven eighths, black, by stacking the half blend.
fn sleep_fade() {
    let d = sleep::darkness();
    if d == 0 {
        return;
    }
    if d >= 4 {
        screen_fill(0, 0, 0);
        return;
    }
    let mut k = 0;
    while k < d {
        dim_screen();
        k += 1;
    }
}

fn dim_screen() {
    let (w, h) = (screen_w(), SCREEN_H as i16);
    ui_tri_blend([(0, 0), (w, 0), (0, h)], 0, 0, 0);
    ui_tri_blend([(w, 0), (0, h), (w, h)], 0, 0, 0);
}

fn draw_centered(font: &FontAtlas, y: i16, s: &str, c: (u8, u8, u8)) {
    ui_text(font, (SCREEN_W as i16 - s.len() as i16 * 8) / 2, y, s, c);
}

// The dialog panel every menu sits on: vanilla's light-grey box with a black
// outline and an inset bevel, so text never floats over the raw world.
const MENU_PANEL_X: i16 = 24;
const MENU_PANEL_Y: i16 = 6;
const MENU_PANEL_W: i16 = 272;
const MENU_PANEL_H: i16 = 176;
/// Dark ink for text that sits on the panel face rather than on a button.
const MC_INK: (u8, u8, u8) = (0x3A, 0x3A, 0x3A);
// PlayStation glyph tints for the button badges.
const PS_CROSS: (u8, u8, u8) = (0x6E, 0x96, 0xF0);
const PS_CIRCLE: (u8, u8, u8) = (0xF0, 0x64, 0x5A);
const PS_TRIANGLE: (u8, u8, u8) = (0x46, 0xC8, 0x6E);
const PS_SQUARE: (u8, u8, u8) = (0xE8, 0x7E, 0xC8);
const PS_KEY: (u8, u8, u8) = (0xF0, 0xF0, 0xF0);

fn menu_panel() {
    let (x, y, w, h) = (MENU_PANEL_X, MENU_PANEL_Y, MENU_PANEL_W, MENU_PANEL_H);
    rect(x - 2, y - 2, w + 4, h + 4, 0, 0, 0); // outline
    rect(x, y, w, h, 0xC6, 0xC6, 0xC6);
    ui_line(x, y, x + w - 1, y, 0xFF, 0xFF, 0xFF);
    ui_line(x, y, x, y + h - 1, 0xFF, 0xFF, 0xFF);
    ui_line(x, y + h - 1, x + w - 1, y + h - 1, 0x55, 0x55, 0x55);
    ui_line(x + w - 1, y, x + w - 1, y + h - 1, 0x55, 0x55, 0x55);
}

/// A rounded dark pill with a button glyph in its PlayStation tint, the
/// console-edition control-hint look. Returns the x just past the pill.
fn ui_badge(font: &FontAtlas, x: i16, y: i16, key: &str, tint: (u8, u8, u8)) -> i16 {
    // The shapes the font has no letter for, as corners in the pill.
    let shape: &[(i16, i16)] = match key {
        "/\\" => &[(7, 0), (11, 7), (3, 7), (7, 0)],
        "[]" => &[(4, 0), (10, 0), (10, 7), (4, 7), (4, 0)],
        _ => &[],
    };
    let cells = if shape.is_empty() { key.len() as i16 } else { 1 };
    let w = cells * 8 + 7;
    // Two stacked rects, each 1px shy of the other's corners: rounded enough
    // at 8px glyph scale.
    rect(x + 1, y - 2, w - 2, 12, 0x22, 0x22, 0x22);
    rect(x, y - 1, w, 10, 0x22, 0x22, 0x22);
    for l in shape.windows(2) {
        let (a, b) = (l[0], l[1]);
        ui_line(x + a.0, y + a.1, x + b.0, y + b.1, tint.0, tint.1, tint.2);
    }
    if shape.is_empty() {
        ui_text(font, x + 4, y, key, tint);
    }
    x + w
}

/// One control hint: badge + dark action label. Returns the next free x.
fn hint_item(font: &FontAtlas, x: i16, y: i16, key: &str, tint: (u8, u8, u8), action: &str) -> i16 {
    let nx = ui_badge(font, x, y, key, tint) + 3;
    ui_text(font, nx, y, action, MC_INK);
    nx + action.len() as i16 * 8 + 8
}

const MENU_HINT_Y: i16 = 26;

/// Dim + panel + centred title. Every menu opens with this, then lays its own
/// badge hints at MENU_HINT_Y.
#[inline(never)]
#[optimize(size)]
fn menu_frame(font: &FontAtlas, title: &str) {
    dim_screen();
    menu_panel();
    draw_centered(font, 12, title, MC_INK);
}

/// A `widgets.png` button. `sel` is vanilla's hover state: lighter face, white
/// highlight instead of grey.
fn mc_button(y: i16, sel: bool) {
    let (x, w, h) = (MENU_BTN_X, MENU_BTN_W, MENU_BTN_H);
    rect(x, y, w, h, 0, 0, 0); // outline
    let (top, bot) = if sel { (0xA6, 0x8B) } else { (0x8B, 0x6E) };
    let half = h / 2;
    rect(x + 1, y + 1, w - 2, half - 1, top, top, top);
    rect(x + 1, y + half, w - 2, h - half - 1, bot, bot, bot);
    let hi = if sel { 0xFF } else { 0xC6 };
    ui_line(x + 1, y + 1, x + w - 2, y + 1, hi, hi, hi);
    ui_line(x + 1, y + 1, x + 1, y + h - 2, hi, hi, hi);
    ui_line(x + 1, y + h - 2, x + w - 2, y + h - 2, 0x37, 0x37, 0x37);
    ui_line(x + w - 2, y + 1, x + w - 2, y + h - 2, 0x37, 0x37, 0x37);
}

/// An item slot: the button bevel inverted (dark top/left, light bottom/right)
/// over a dark face, so it reads as a recess rather than something to press.
fn mc_slot(x: i16, y: i16, w: i16, h: i16) {
    rect(x, y, w, h, 0x37, 0x37, 0x37);
    ui_line(x, y, x + w - 1, y, 0x1E, 0x1E, 0x1E);
    ui_line(x, y, x, y + h - 1, 0x1E, 0x1E, 0x1E);
    ui_line(x, y + h - 1, x + w - 1, y + h - 1, 0xC6, 0xC6, 0xC6);
    ui_line(x + w - 1, y, x + w - 1, y + h - 1, 0xC6, 0xC6, 0xC6);
}

/// Top-left corner of row `j`'s text, with the button drawn under it. Text sits
/// 3px into a 14px button so the 8px glyphs land centred.
fn menu_row(j: usize, sel: bool) -> i16 {
    let y = MENU_ROWS_Y + (j * MENU_ROW_H) as i16;
    mc_button(y - 3, sel);
    y
}

/// The pause menu (START): the options tree of menus.rs, one page at a time.
const MENU_OPTIONS: u8 = 4;
const MENU_DEAD: u8 = 6;
/// TRIANGLE's inventory panel (Bedrock PS layout): pick any placeable directly
/// instead of R1-cycling the whole hotbar one item at a time.
const MENU_INV: u8 = 5;
/// The cheats page (cheat.rs), reached from OPTIONS > GAMEPLAY.
const MENU_CHEAT: u8 = 7;
/// The controls card (controls.rs), reached from the pause menu.
const MENU_CONTROLS: u8 = 8;

/// Result of the last card operation, shown under the list.
static mut OPT_MSG: &str = "";

#[optimize(size)] // menus pause the sim: its bytes are worth more than its cycles
fn draw_options(font: &FontAtlas) {
    menus::draw(&controls::Listed, font);
}

/// Rain streaks: short vertical lines at fixed columns, animated downward.
/// Rain. Two layers so it has depth: a dense, short, dim far layer and a
/// sparse, long, bright near one that falls faster. Leans with the camera yaw,
/// because 48 dead-vertical hairlines of identical length and brightness read
/// as static rather than weather.
#[inline(never)]
fn draw_rain(tick: u32, cam: &Camera, rain: i32) {
    // Java falls rain, snow or nothing by the biome under it
    // (world::precipitation): dry deserts stay dry under a storm sky, cold
    // and high ground gets snow.
    let p = world::precipitation(world_to_block_x(cam.x), world_to_block_z(cam.z));
    if p == world::PRECIP_NONE {
        return;
    }
    if p == world::PRECIP_SNOW {
        draw_snow(tick, cam, rain);
        return;
    }
    // Shear the streaks with the view direction so turning sells the wind.
    let lean = (cam.sy * 5) >> 12;
    // Streak count follows the ramp: a shower thickens as it arrives and
    // thins as it leaves, instead of 190 lines appearing at once.
    let n = (190 * rain / 255).clamp(0, 190) as u32;
    let mut i = 0u32;
    while i < n {
        let h = i.wrapping_mul(2654435761) ^ (i << 7);
        let near = i & 3 == 0;
        let (len, speed, c) = if near {
            (14i16, 29u32, (185, 205, 240))
        } else {
            (7i16, 17u32, (120, 140, 180))
        };
        let x = (h % screen_w() as u32) as i16;
        // Streaks fall `speed` pixels per 30th of a second (two sim ticks).
        let y = ((h >> 8).wrapping_add(tick.wrapping_mul(speed) >> 1) % 248) as i16 - 8;
        ui_line_raw(x, y, x + lean as i16, y + len, c.0, c.1, c.2);
        i += 1;
    }
}

/// Snowfall: white flakes, as many as the rain has streaks, drifting down at
/// about a quarter of its speed and swaying side to side, as Java's snow
/// falls slower and wanders.
#[inline(never)]
#[optimize(size)]
fn draw_snow(tick: u32, cam: &Camera, rain: i32) {
    let lean = (cam.sy * 3) >> 12;
    let n = (190 * rain / 255).clamp(0, 190) as u32;
    let mut i = 0u32;
    while i < n {
        let h = i.wrapping_mul(2654435761) ^ (i << 7);
        let near = i & 3 == 0;
        let (speed, c) = if near {
            (7u32, (250, 250, 255))
        } else {
            (4u32, (200, 204, 214))
        };
        let y = ((h >> 8).wrapping_add(tick.wrapping_mul(speed) >> 2) % 248) as i32 - 8;
        let phase = ((tick.wrapping_mul(9) + (h >> 3)) & 0x0FFF) as u16;
        let sway = (sincos::sin_q12(phase) * 3) >> 12;
        let x = ((h % screen_w() as u32) as i32 + sway + lean * y / 240) as i16;
        let y = y as i16;
        if near {
            ui_line_raw(x, y, x + 1, y + 1, c.0, c.1, c.2);
        } else {
            ui_line_raw(x, y, x, y, c.0, c.1, c.2);
        }
        i += 1;
    }
}

/// True if open sky sits directly above the player. Rain used to fall inside
/// caves and under roofs because the draw was gated on the weather alone.
#[inline(never)]
fn under_open_sky(player: &Player) -> bool {
    let bx = world_to_block_x(player.x);
    let bz = world_to_block_z(player.z);
    let mut y = world_to_block_y(player.y) + 2;
    while y < world::CH {
        let b = get_block_i32(bx, y, bz);
        if b != AIR && !world::is_cross_plant(b) {
            return false;
        }
        y += 1;
    }
    true
}

/// Underwater blue, lava orange, and the red flash of taking a hit. Java tints
/// the screen underwater and fills it with orange in lava; the damage flash is
/// Bedrock's rather than Java's, but it reads on a CRT and the fill is free.
#[inline(never)]
fn screen_tint(player: &Player) {
    let bx = world_to_block_x(player.x);
    let bz = world_to_block_z(player.z);
    let head = get_block_i32(bx, world_to_block_y(player.y + EYE_HEIGHT), bz);
    let tint = if is_lava(head) {
        Some((220, 90, 20))
    } else if is_water(head) {
        Some((30, 80, 190))
    } else if is_portal(head) {
        // Java lays the swirl over the screen while you stand in the sheet,
        // which is right at your eye and so mostly cut away by the near plane.
        Some((120, 40, 190))
    } else if player.hurt_tilt > HURT_TILT_FRAMES - HURT_FLASH_TICKS {
        Some((190, 30, 30))
    } else {
        None
    };
    if let Some(c) = tint {
        let (w, h) = (screen_w(), SCREEN_H as i16);
        ui_tri_blend([(0, 0), (w, 0), (0, h)], c.0, c.1, c.2);
        ui_tri_blend([(w, 0), (0, h), (w, h)], c.0, c.1, c.2);
    }
}

// The hotbar and the bars above it are over a hundred packets that change a few
// times a minute. Each arena keeps the ones it last built, chained in draw
// order, in the last BARS_WORDS of its UI pool behind an empty node, and links
// them in as one entry while everything they show is the same.
const BARS_WORDS: usize = 1280;
const BARS_AT: usize = UI_WORDS - BARS_WORDS;
/// Pool words left below the bars for what `draw_all_hud` draws after them.
const BARS_TAIL: usize = 512;
/// `UI_WC` of that entry; a real packet is never this long.
const BARS_WC: u8 = 0xFF;
const BARS_KEY: usize = HOTBAR_VIS + 9;
/// What each arena's kept bars show. All zero: none kept (the scale is in it).
static mut BARS_FOR: [[u32; BARS_KEY]; RENDER_ARENAS] = [[0; BARS_KEY]; RENDER_ARENAS];
/// Pool offset and data words of the last kept packet.
static mut BARS_LAST: [(u16, u8); RENDER_ARENAS] = [(0, 0); RENDER_ARENAS];

/// Everything `bars_build` reads that can change.
#[inline(always)]
fn bars_key(p: &Player) -> [u32; BARS_KEY] {
    let word = |s: inventory::ItemStack| {
        s.item as u32 | (s.count as u32) << 8 | (s.durability as u32) << 16
    };
    let mut key = [0u32; BARS_KEY];
    let mut i = 0;
    unsafe {
        while i < HOTBAR_VIS {
            key[i] = word(STOCK.slots[i]);
            i += 1;
        }
        let mut k = 0;
        while k < 4 {
            key[i + k] = word(STOCK.armor[k]);
            k += 1;
        }
        key[i + 4] = word(STOCK.offhand);
        key[i + 5] = UI_SCALE_Q8 as u32 | (ui_offset_x() as u16 as u32) << 16;
        key[i + 6] = STOCK.selected as u32 | (crate::mode::creative() as u32) << 8;
    }
    key[i + 7] = p.xp as u32;
    key[i + 8] = p.health as u16 as u32 | (p.food as u16 as u32) << 16;
    key
}

#[inline(never)]
#[optimize(size)] // while playing, only when something on them changes
fn bars_build(p: &Player, tool: (u8, u8), hotbar: bool) {
    if hotbar {
        draw_hotbar(tool);
    }
    if !crate::mode::creative() {
        draw_xp(p.xp);
        draw_armor(p);
        draw_hearts(p.health);
        draw_food(p.food);
    }
}

/// Queue the kept bars, building them first if they show something else. With
/// the pool too full to keep them, draw them like everything else.
#[inline(never)]
fn bars_link(p: &Player, tool: (u8, u8)) {
    unsafe {
        let arena = RENDER_ARENA;
        let (words, n) = (UI_POOL_N, UI_N);
        if words + BARS_TAIL > BARS_AT || n >= UI_MAX_PACKETS {
            return bars_build(p, tool, true);
        }
        let key = bars_key(p);
        if key != BARS_FOR[arena] {
            BARS_FOR[arena] = [0; BARS_KEY];
            UI_POOL_N = BARS_AT + 1;
            bars_build(p, tool, true);
            let (end, count) = (UI_POOL_N, UI_N);
            UI_POOL_N = words;
            UI_N = n;
            // Close to either limit a packet may have been dropped.
            if end + 32 > UI_WORDS || count == n || count == UI_MAX_PACKETS {
                return bars_build(p, tool, true);
            }
            let pool = UI_POOL[arena].as_mut_ptr();
            let mut i = n;
            while i + 1 < count {
                let next = pool.add(UI_OFF[i + 1] as usize) as u32 & 0x00FF_FFFF;
                *pool.add(UI_OFF[i] as usize) = (UI_WC[i] as u32) << 24 | next;
                i += 1;
            }
            BARS_LAST[arena] = (UI_OFF[i], UI_WC[i]);
            BARS_FOR[arena] = key;
        }
        UI_OFF[n] = BARS_AT as u16;
        UI_WC[n] = BARS_WC;
        UI_N = n + 1;
    }
}

/// The whole HUD stack in one call. Pulled out of the gameplay loop for the
/// same reason as everything else here: MIPS branches reach +/-128KB and the
/// loop is at the edge -- the telemetry build, which adds instrumentation to it,
/// tipped over first.
#[inline(never)]
fn draw_all_hud(font: &FontAtlas, player: Player, menu: u8, tool: (u8, u8)) {
    sleep_fade();
    regions::draw_notice(font);
    music::draw_disc_notice(font, 40);
    if cheat::hud_hidden() {
        return;
    }
    if menu == 0 {
        // Vanilla drops the crosshair whenever a GUI is up; ours used to sit in
        // the middle of every menu.
        draw_crosshair();
        // Java's attack indicator: a bar under the crosshair while charging.
        let r = attack_charge(&player);
        if r < 256 {
            rect(CX - 8, CY + 8, 16, 2, 40, 40, 40);
            rect(CX - 8, CY + 8, (16 * r / 256) as i16, 2, 235, 235, 220);
        }
        draw_tutorial(font);
        draw_sleep_prompt(font);
    }
    if menu == 0 {
        bars_link(&player, tool);
    } else {
        // These menus draw the hotbar over their dimming.
        bars_build(&player, tool, menu != MENU_INV && !(1..=3).contains(&menu));
    }
    draw_hud(font, player);
    if menu == 0 && coords_enabled() {
        draw_chunk_label(font, &player);
    }
}

/// What R3 pick-block should put on the hotbar for a targeted world block.
#[optimize(size)]
fn pick_block_item(block: u8) -> u8 {
    match kind_of(block) {
        WHEAT | WHEAT_RIPE | TALL_GRASS => SEEDS,
        PISTON_HEAD => PISTON,
        k => k,
    }
}

/// Java's pick-block: R3 selects the block's item if it is already on the
/// hotbar, or puts it into the current slot (survival only when owned; creative
/// stocks a full stack). The old occupant stays in the pack.
#[inline(never)]
#[optimize(size)]
fn pick_block_action(block: u8, player: &mut Player) {
    let item = pick_block_item(block);
    if item == AIR || !holdable(item) {
        return;
    }
    let creative = crate::mode::creative();
    if !creative && inv_count(item) == 0 {
        sfx::blip();
        return;
    }
    if let Some(j) = inv::hotbar_slot_of(item) {
        unsafe { STOCK.set_selected(j) };
        player.selected = held_item();
    } else if creative {
        unsafe {
            let sel = STOCK.selected as usize;
            STOCK.slots[sel] = inventory::ItemStack::new(item, 64);
            player.selected = held_item();
        }
    } else if let Some(j) = {
        let mut found = None;
        unsafe {
            let mut k = 0;
            while k < inventory::INV_SLOTS {
                if STOCK.slots[k].is_empty() {
                    found = Some(k);
                    break;
                }
                k += 1;
            }
        }
        found
    } {
        // Pick-block in survival moves the matching stack onto the hotbar if
        // possible; if the item only lives in main storage, swap with the
        // selected hotbar slot so no items are lost.
        unsafe {
            let sel = STOCK.selected as usize;
            STOCK.slots.swap(sel, j);
            player.selected = held_item();
        }
    }
    player.attack_t = 0;
    sfx::blip();
}

/// L2 on a mob: feed a wolf a bone to tame it, toggle sit/stand on a tamed
/// wolf with a non-food item, or trade 8 wheat with a villager for an iron
/// ingot (this port's stand-in for emeralds).
#[inline(never)]
/// True if the mob under the crosshair took the interaction (so a shared
/// "use" button doesn't also place a block through it). Java interacts with
/// the targeted entity only; this used to take any wolf or villager within
/// three blocks, behind you included, before the chest or bed you aimed at.
#[inline(never)]
#[optimize(size)]
fn mob_interact(target: Option<usize>, held: u8) -> bool {
    let Some(t) = target else {
        return false;
    };
    let wheat = inv_count(WHEAT_ITEM);
    match mob::interact(t, held, wheat) {
        mob::Interact::Tamed => {
            inv_take(BONE);
            unsafe {
                EQUIP_MSG = "WOLF TAMED";
                EQUIP_T = 100;
            }
            sfx::confirm();
            true
        }
        mob::Interact::Sat(sitting) => {
            unsafe {
                EQUIP_MSG = if sitting { "WOLF SITTING" } else { "WOLF FOLLOWING" };
                EQUIP_T = 100;
            }
            sfx::confirm();
            true
        }
        mob::Interact::Traded => {
            let mut k = 0;
            while k < 8 {
                inv_take(WHEAT_ITEM);
                k += 1;
            }
            inv_give(IRON_ORE, 1);
            sfx::confirm();
            true
        }
        mob::Interact::None => false,
    }
}

fn draw_crosshair() {
    // Vanilla's crosshair is a small SOLID plus (it colour-inverts on PC,
    // which the PS1 can't do cheaply -- pale grey reads on both sky and
    // terrain here).
    ui_line(CX - 5, CY, CX + 5, CY, 235, 235, 220);
    ui_line(CX, CY - 5, CX, CY + 5, 235, 235, 220);
}

/// Frames the item-name popup stays up after a switch, and how many of those
/// it spends fading. Vanilla holds it about two seconds, then fades.
const HUD_NAME_HOLD: u32 = 70;
const HUD_NAME_FADE: u32 = 25;
static mut HUD_NAME_T: u32 = 0;
static mut HUD_NAME_LAST: u8 = 0xFF;

/// The dragon: a long dark body, a wedge head out front, and two wings. Boxes,
/// like every other mob here -- but seven of them instead of four, because a
/// silhouette is the only thing that makes it read as a dragon rather than a
/// large cow.
#[inline(never)]
#[optimize(size)]
fn render_dragon(cam: &Camera, m: mob::MobView, hw: i32, h: i32, count: &mut usize) {
    let (x, y, z) = (m.x, m.y, m.z);
    let body = (34, 26, 44);
    let dark = (22, 16, 30);
    let wing = (30, 22, 40);
    // Body along Z, tapering to a tail.
    emit_box(
        cam,
        x - hw / 2,
        y,
        z - hw,
        x + hw / 2,
        y + h * 2 / 3,
        z + hw / 2,
        body,
        count,
    );
    emit_box(
        cam,
        x - hw / 4,
        y + h / 6,
        z + hw / 2,
        x + hw / 4,
        y + h / 2,
        z + hw * 3 / 2,
        dark,
        count,
    );
    // Head and snout out front.
    emit_box(
        cam,
        x - hw / 3,
        y + h / 3,
        z - hw * 3 / 2,
        x + hw / 3,
        y + h,
        z - hw,
        body,
        count,
    );
    emit_box(
        cam,
        x - hw / 5,
        y + h / 3,
        z - hw * 2,
        x + hw / 5,
        y + h * 2 / 3,
        z - hw * 3 / 2,
        dark,
        count,
    );
    // Wings, swept out to the sides and beating with the gait phase.
    let flap = gait(m.walk, h / 8, false);
    let wy0 = y + h / 2 + flap;
    let wy1 = y + h * 2 / 3 + flap;
    emit_box(
        cam,
        x - hw * 2,
        wy0,
        z - hw / 2,
        x - hw / 2,
        wy1,
        z + hw / 2,
        wing,
        count,
    );
    emit_box(
        cam,
        x + hw / 2,
        wy0,
        z - hw / 2,
        x + hw * 2,
        wy1,
        z + hw / 2,
        wing,
        count,
    );
    // Two purple eyes, the one bright thing on it.
    emit_box(
        cam,
        x - hw / 4,
        y + h * 3 / 4,
        z - hw * 3 / 2 - 2,
        x - hw / 8,
        y + h * 7 / 8,
        z - hw * 3 / 2,
        (200, 90, 240),
        count,
    );
    emit_box(
        cam,
        x + hw / 8,
        y + h * 3 / 4,
        z - hw * 3 / 2 - 2,
        x + hw / 4,
        y + h * 7 / 8,
        z - hw * 3 / 2,
        (200, 90, 240),
        count,
    );
}

/// Boss bar across the top, Java-style, whenever the dragon is alive. It is the
/// only feedback that a 200 hp fight is going anywhere.
#[inline(never)]
#[optimize(size)]
fn draw_boss_bar(font: &FontAtlas) {
    let (hp, max) = match mob::dragon_status() {
        Some(v) => v,
        None => return,
    };
    let w = 200i16;
    let x = (SCREEN_W as i16 - w) / 2;
    draw_centered(font, 4, "VOID DRAGON", (0xE0, 0xC0, 0xF0));
    rect(x, 16, w, 5, 40, 20, 50);
    let fill = (hp.max(0) as i32 * w as i32 / max as i32) as i16;
    if fill > 0 {
        rect(x, 16, fill, 5, 190, 80, 220);
    }
}

/// The current chunk coordinate, matching the RESET CHUNK list's "CHUNK x,z"
/// rows, above the HUD stack and hotbar.
#[inline(never)]
#[optimize(size)]
fn draw_chunk_label(font: &FontAtlas, player: &Player) {
    let cx = world_to_block_x(player.x) >> 4;
    let cz = world_to_block_z(player.z) >> 4;
    let mut buf = [0u8; 32];
    let mut ln = 0usize;
    push_bytes(&mut buf, &mut ln, b"CHUNK ");
    push_i32(&mut buf, &mut ln, cx);
    push_bytes(&mut buf, &mut ln, b",");
    push_i32(&mut buf, &mut ln, cz);
    let s = unsafe {
        core::str::from_utf8_unchecked(core::slice::from_raw_parts(buf.as_ptr(), ln))
    };
    let w = ln as i16 * 8;
    let x = (SCREEN_W as i16 - w) / 2;
    let y = if mob::dragon_status().is_some() {
        HUD_CHUNK_Y + 22
    } else {
        HUD_CHUNK_Y
    };
    rect(x - 4, y - 2, w + 8, 11, 20, 20, 26);
    ui_text(font, x, y, s, (0xF0, 0xE0, 0xA0));
}

fn draw_hud(font: &FontAtlas, player: Player) {
    draw_boss_bar(font);
    // Vanilla has no permanent readout in the corner; it flashes the item's name
    // above the hotbar when you switch and lets it fade. This used to sit at
    // (6,6) for the whole session, which is the one bit of chrome that never
    // looked like the game.
    unsafe {
        if DEATH_TOAST_T > 0 {
            if !render_only_frame() {
                DEATH_TOAST_T -= 1;
            }
            if HAS_DEATH {
                let mut buf = [0u8; 40];
                let n = death_line(&mut buf, b"LAST DEATH ");
                let s = unsafe { core::str::from_utf8_unchecked(&buf[..n]) };
                let x = (SCREEN_W as i16 - s.len() as i16 * 8) / 2;
                let lit = if DEATH_TOAST_T >= 30 {
                    255
                } else {
                    (DEATH_TOAST_T as u32 * 255 / 30) as u8
                };
                let g = |c: u8| ((c as u32 * lit as u32) >> 8) as u8;
                ui_text(font, x, HUD_NAME_Y - 12, s, (g(0xFF), g(0xE0), g(0x60)));
            }
        }
        if EQUIP_T > 0 {
            if !render_only_frame() {
                EQUIP_T -= 1;
            }
            let w = EQUIP_MSG.len() as i16 * 8;
            let x = (SCREEN_W as i16 - w) / 2;
            let lit = if EQUIP_T >= 30 {
                255
            } else {
                (EQUIP_T as u32 * 255 / 30) as u8
            };
            let g = |c: u8| ((c as u32 * lit as u32) >> 8) as u8;
            ui_text(
                font,
                x,
                HUD_NAME_Y - 12,
                EQUIP_MSG,
                (g(0xFF), g(0xE0), g(0x60)),
            );
        }
        if player.selected != HUD_NAME_LAST {
            HUD_NAME_LAST = player.selected;
            HUD_NAME_T = if player.selected == AIR {
                0
            } else {
                HUD_NAME_HOLD
            };
        }
        if HUD_NAME_T > 0 {
            if !render_only_frame() {
                HUD_NAME_T -= 1;
            }
            let name = block_name(player.selected);
            // Fade out over the last stretch rather than blinking off.
            let lit = if HUD_NAME_T >= HUD_NAME_FADE {
                255
            } else {
                (HUD_NAME_T * 255 / HUD_NAME_FADE) as u8
            };
            let dim = |c: u8| ((c as u32 * lit as u32) >> 8) as u8;
            if crate::mode::creative() {
                let x = (SCREEN_W as i16 - name.len() as i16 * 8) / 2;
                ui_text(font, x, HUD_NAME_Y, name, (dim(0xF0), dim(0xF0), dim(0xF0)));
            } else {
                let mut digits = [0u8; 3];
                let cnt = u32_dec_padded(
                    &mut digits,
                    u32::from(held_stack().count.min(255) as u32 % 1000),
                    3,
                );
                // Name and count centred as one unit, with a space between.
                let w = (name.len() + 1 + cnt.len()) as i16 * 8;
                let x = (SCREEN_W as i16 - w) / 2;
                ui_text(font, x, HUD_NAME_Y, name, (dim(0xF0), dim(0xF0), dim(0xF0)));
                ui_text(
                    font,
                    x + (name.len() as i16 + 1) * 8,
                    HUD_NAME_Y,
                    &cnt,
                    (dim(0xC8), dim(0xC8), dim(0x88)),
                );
            }
        }
    }

    // Air bubbles (blue pips) above the hearts only while submerged.
    if player.air < MAX_AIR {
        let bubbles = (player.air * 10 / MAX_AIR).clamp(0, 10) as i16;
        let x0 = HOTBAR_X0 + (HOTBAR_W - 79) / 2;
        let y = HUD_ROW3_Y;
        let mut i = 0i16;
        while i < bubbles {
            rect(x0 + i * 8, y, 7, 5, 80, 150, 230);
            i += 1;
        }
    }
}

/// L2 on a bed: the respawn point is set beside it, and at night, with no
/// monster near, the player goes to sleep (sleep.rs).
#[inline(never)]
#[optimize(size)]
fn use_bed(bx: i32, by: i32, bz: i32, day: u32) {
    let (rx, rz) = sleep::respawn_beside(bx, by, bz);
    unsafe {
        RESPAWN_BX = rx;
        RESPAWN_BZ = rz;
    }
    let msg = if !bed_time(day % DAY_LEN) {
        "RESPAWN POINT SET"
    } else if sleep::monsters_near(bx, by, bz) {
        "NOT NOW, MONSTERS NEARBY"
    } else {
        sleep::begin();
        "RESPAWN POINT SET"
    };
    unsafe {
        EQUIP_MSG = msg;
        EQUIP_T = 100;
    }
    sfx::confirm();
}

/// The bow, once a frame: draw, hold, loose (bow.rs). Out of line: the gameplay
/// loop cannot take more.
#[inline(never)]
#[optimize(size)]
fn bow_use(player: &mut Player, cam: &Camera, used: bool, pressed: bool, held: bool, ticks: u32) {
    let usable = !used && inv_count(ARROW) > 0;
    match bow::update(player.selected == BOW, usable, pressed, held, ticks) {
        bow::Event::Loose(power) => {
            if inv_take(ARROW) {
                let fx = (cam.sy * cam.cp) >> 12;
                let fy = cam.sp;
                let fz = (cam.cy * cam.cp) >> 12;
                mob::player_shoot(cam.x, cam.y, cam.z, fx, fy, fz, power);
                wear_item(player, BOW);
                sfx::bow_shoot(power);
                // The shot jolts the arm like a swing.
                unsafe { BOW_KICK = 6 };
            }
        }
        bow::Event::Drew | bow::Event::Cancel | bow::Event::None => {}
    }
    unsafe { BOW_KICK = (BOW_KICK - 1).max(0) };
}

/// Frames of recoil left on the held bow after a shot.
static mut BOW_KICK: i32 = 0;

/// Can a piston move this block? Not another piston, not the things that
/// hold state in the world outside the cell (chests, furnaces), not fluids.
fn is_pushable(b: u8) -> bool {
    let k = kind_of(b);
    b != AIR
        && !is_water(b)
        && !is_lava(b)
        && !bstate::piston_extended(b)
        && !matches!(
            k,
            PISTON_HEAD | CHEST | FURNACE | JUKEBOX | SIGN | OBSIDIAN | ENCHANT | PORTAL | VOID_PORTAL
        )
}

// ---- TNT: a block lit becomes an entity (tnt.rs); the blast's block side is
// a job of rays in world.rs, its hit on the creatures is tnt::hit_on.

/// Java's blast resistance in hundredths (minecraft.wiki/w/Explosion#Blast
/// resistance). Fluids, obsidian, the enchanting table and portals' frames
/// hold against anything a TNT block or sapper can do.
pub(crate) fn blast_resistance100(b: u8) -> i32 {
    match kind_of(b) {
        GRASS | CLAY => 60,
        DIRT | SAND | SINK_SAND => 50,
        STONE | COBBLE | BRICK | SLAB | STAIRS_N | STAIRS_E | STAIRS_S | STAIRS_W => 600,
        WOOD => 200,
        LEAVES | SNOW | BED => 20,
        COAL_ORE | IRON_ORE | GOLD_ORE | DIAMOND_ORE => 300,
        GLASS | LUMISTONE => 30,
        CHEST | CRAFT_TABLE | JUKEBOX => 250,
        PLANK | FENCE | DOOR_C | SIGN => 300,
        FURNACE => 350,
        PISTON | PISTON_HEAD => 150,
        LEVER => 50,
        WOOL | ORANGE_WOOL..=BLACK_WOOL => 80,
        LADDER | RAIL | CACTUS | CINDERSTONE => 40,
        VOID_STONE => 900,
        ENCHANT | OBSIDIAN => 120_000,
        WIRE | TORCH | RSTORCH | TNT | WHEAT | WHEAT_RIPE | SAPLING | FLOWER_R | FLOWER_Y
        | TALL_GRASS | SUGAR_CANE | FIRE | PORTAL | EMBER_CAP => 0,
        VOID_PORTAL => 360_000_000,
        _ if is_water(b) || is_lava(b) => 10_000,
        _ => 300,
    }
}

/// Item drops on the ground and lit TNT belong to the world being replaced
/// by a load: left in place, the drops were free items on top of the save.
#[inline(never)]
#[optimize(size)]
fn clear_world_entities() {
    unsafe {
        DROP_ITEM = [AIR; MAX_DROPS];
        BLAST_KICK_X = 0;
        BLAST_KICK_Z = 0;
    }
    tnt::reset();
    world::blast_reset();
}

/// Light the TNT block at a cell: flint and steel, redstone, and the lab's
/// scripted ignition all come through here.
fn ignite_tnt(x: i32, y: i32, z: i32) {
    tnt::prime(x, y, z, tnt::FUSE_FULL);
}

/// A blast destroys the dropped items it deals 5 damage to (an item entity has
/// 5 health).
fn destroy_drops(x: i32, y: i32, z: i32, power: i32) {
    let mut i = 0usize;
    while i < MAX_DROPS {
        unsafe {
            if DROP_ITEM[i] != AIR && DROP_FLY[i] == 0 {
                let pos = (DROP_X[i] >> 2, DROP_Y[i] >> 2, DROP_Z[i] >> 2);
                if let Some(h) = tnt::hit_on(power, (x, y, z), pos, DROP_HALF_W, DROP_H, 0, false) {
                    if h.dmg >= 5 {
                        spawn_particles(pos.0, pos.1, pos.2, (60, 60, 60), 2, i as u32, 10);
                        DROP_ITEM[i] = AIR;
                    }
                }
            }
        }
        i += 1;
    }
}

// ---- Crops: plant seeds on dirt/grass, grow over time, harvest wheat + seeds.
const MAX_CROPS: usize = 24;
// Growth by Java's random ticks (minecraft.wiki/w/Tick#Random tick: 3 blocks
// in each 4,096-block subchunk a game tick, so a block gets one every 68.27 s
// on average, here 1 in 4,096 each sim tick). Wheat has 8 stages, 7 steps to
// ripe (minecraft.wiki/w/Tutorial:Crop farming).
const RANDOM_TICK_ODDS: u32 = 4096;
const CROP_RIPE_STAGE: u16 = 8; // CROP_T runs 1 (planted) .. 8 (ripe)
static mut CROP_X: [i32; MAX_CROPS] = [0; MAX_CROPS];
static mut CROP_Y: [i32; MAX_CROPS] = [0; MAX_CROPS];
static mut CROP_Z: [i32; MAX_CROPS] = [0; MAX_CROPS];
static mut CROP_T: [u16; MAX_CROPS] = [0; MAX_CROPS]; // 0 = free slot, else stage 1..CROP_RIPE_STAGE
static mut CROP_D: [u8; MAX_CROPS] = [0; MAX_CROPS]; // the dimension it was planted in

fn plant_crop(x: i32, y: i32, z: i32) {
    plant_crop_in(x, y, z, world::dimension());
}

#[inline(never)]
#[optimize(size)]
fn plant_crop_in(x: i32, y: i32, z: i32, d: u8) {
    unsafe {
        let mut i = 0;
        while i < MAX_CROPS {
            if CROP_T[i] == 0 {
                CROP_X[i] = x;
                CROP_Y[i] = y;
                CROP_Z[i] = z;
                CROP_T[i] = 1;
                CROP_D[i] = d;
                return;
            }
            i += 1;
        }
        // ponytail: pool full -> this crop stays young (never auto-matures);
        // bump MAX_CROPS if players farm more than 24 plots at once.
    }
}

/// Farmland hydration, Java's rule (minecraft.wiki/w/Farmland#Hydration):
/// water up to 4 blocks away horizontally, diagonals included, at the soil's
/// level or one above. Rain on an open crop counts too. Dirt and grass stand
/// in for farmland here. 162 block reads, only on a random tick.
fn hydrated(x: i32, y: i32, z: i32) -> bool {
    let sy = y - 1; // soil block under the crop
    if rain_falls_on(x, z) && y >= world::surface_y(x, z) {
        return true;
    }
    let mut dz = -4;
    while dz <= 4 {
        let mut dx = -4;
        while dx <= 4 {
            if is_water(get_block_i32(x + dx, sy, z + dz))
                || is_water(get_block_i32(x + dx, sy + 1, z + dz))
            {
                return true;
            }
            dx += 1;
        }
        dz += 1;
    }
    false
}

fn is_crop(b: u8) -> bool {
    b == WHEAT || b == WHEAT_RIPE
}

/// Light at a plant for growth: 15 under open sky (Java checks raw light, so
/// crops grow on clear nights too), else the block light.
#[inline(never)]
#[optimize(size)]
fn plant_light(x: i32, y: i32, z: i32) -> i32 {
    if y >= world::surface_y(x, z) {
        15
    } else {
        block_light(x, y, z)
    }
}

/// A crop's chance to grow on a random tick, Java's rule (minecraft.wiki/w/
/// Tutorial:Crop farming#Growth rate): 1 / (floor(25 / speed) + 1), speed 4 on
/// hydrated farmland or 2 on dry, plus 0.75 (hydrated) or 0.25 (dry) for each
/// of the 8 neighbours that is farmland, halved when the same crop grows on a
/// diagonal or along both axes. Neighbouring crops stand in for neighbouring
/// farmland. Returns the 1-in-N N.
#[inline(never)]
#[optimize(size)]
fn crop_odds(x: i32, y: i32, z: i32) -> u32 {
    let wet = hydrated(x, y, z);
    let mut speed4 = if wet { 16 } else { 8 }; // speed x 4
    let c = |dx: i32, dz: i32| is_crop(get_block_i32(x + dx, y, z + dz));
    let (n, s_, e, w) = (c(0, -1), c(0, 1), c(1, 0), c(-1, 0));
    let diag = c(1, 1) || c(1, -1) || c(-1, 1) || c(-1, -1);
    let around = [n, s_, e, w, c(1, 1), c(1, -1), c(-1, 1), c(-1, -1)];
    let mut k = 0;
    while k < 8 {
        if around[k] {
            speed4 += if wet { 3 } else { 1 };
        }
        k += 1;
    }
    if diag || ((n || s_) && (e || w)) {
        speed4 /= 2;
    }
    (100 / speed4.max(1)) as u32 + 1
}

/// Advance a crop (x, y, z) `stages` steps; true once it is ripe.
#[inline(never)]
#[optimize(size)]
fn crop_grow(x: i32, y: i32, z: i32, stages: u16) -> bool {
    unsafe {
        let mut i = 0;
        while i < MAX_CROPS {
            if CROP_T[i] > 0 && CROP_X[i] == x && CROP_Y[i] == y && CROP_Z[i] == z {
                CROP_T[i] = (CROP_T[i] + stages).min(CROP_RIPE_STAGE);
                if CROP_T[i] >= CROP_RIPE_STAGE {
                    set_block_i32(x, y, z, WHEAT_RIPE);
                    record_edit(x, y, z, WHEAT_RIPE);
                    CROP_T[i] = 0;
                    return true;
                }
                return false;
            }
            i += 1;
        }
    }
    false
}

/// Re-register every planted crop and sapling in the loaded edit log. The
/// pools are not saved, so after a load nothing planted ever grew; they
/// restart young (their age is not saved either).
#[inline(never)]
#[optimize(size)]
fn regrow_from_edits() {
    unsafe {
        let mut k = 0;
        while k < MAX_CROPS {
            CROP_T[k] = 0;
            k += 1;
        }
        let mut k = 0;
        while k < MAX_SAPS {
            SAP_T[k] = 0;
            k += 1;
        }
        EDITS.for_each(|d, x, y, z, b| {
            if b == WHEAT {
                plant_crop_in(x, y, z, d);
            } else if b == SAPLING {
                plant_sapling_in(x, y, z, d);
            }
        });
    }
}

/// One sim tick of crop growth: each crop gets Java's random tick, and on one
/// it grows a stage with crop_odds' chance if the light is 9 or more.
#[inline(never)]
#[optimize(size)]
fn crop_tick() {
    let mut i = 0usize;
    while i < MAX_CROPS {
        unsafe {
            let (x, y, z) = (CROP_X[i], CROP_Y[i], CROP_Z[i]);
            // A crop whose chunk is not loaded, or which belongs to another
            // dimension, waits: get() answers AIR (or the other dimension's
            // block) there, which used to free the slot, so walking away or
            // taking a portal left the farm never growing again.
            if CROP_T[i] > 0 && CROP_D[i] == world::dimension() && world::column_loaded(x, z) {
                if get_block_i32(x, y, z) != WHEAT {
                    CROP_T[i] = 0; // harvested or blown up: free the slot
                } else if world_rand() % RANDOM_TICK_ODDS == 0
                    && plant_light(x, y, z) >= 9
                    && world_rand() % crop_odds(x, y, z) == 0
                {
                    crop_grow(x, y, z, 1);
                }
            }
        }
        i += 1;
    }
}

// ---- Saplings: plant on soil, grow into a tree (renewable wood).
const MAX_SAPS: usize = 8;
/// Saplings grow two stages, then into a tree, on random ticks with light 9
/// or more above them (minecraft.wiki/w/Sapling). The wiki gives no chance a
/// random tick advances a stage, so every one does here: a tree comes after
/// two random ticks, about 2.3 minutes on average. SAP_T runs 1..3.
const SAP_TREE_STAGE: u16 = 3;
static mut SAP_X: [i32; MAX_SAPS] = [0; MAX_SAPS];
static mut SAP_Y: [i32; MAX_SAPS] = [0; MAX_SAPS];
static mut SAP_Z: [i32; MAX_SAPS] = [0; MAX_SAPS];
static mut SAP_T: [u16; MAX_SAPS] = [0; MAX_SAPS]; // 0 = free slot
static mut SAP_D: [u8; MAX_SAPS] = [0; MAX_SAPS]; // the dimension it was planted in

fn plant_sapling(x: i32, y: i32, z: i32) {
    plant_sapling_in(x, y, z, world::dimension());
}

fn plant_sapling_in(x: i32, y: i32, z: i32, d: u8) {
    unsafe {
        let mut i = 0;
        while i < MAX_SAPS {
            if SAP_T[i] == 0 {
                SAP_X[i] = x;
                SAP_Y[i] = y;
                SAP_Z[i] = z;
                SAP_T[i] = 1;
                SAP_D[i] = d;
                return;
            }
            i += 1;
        }
        // ponytail: pool full -> extra saplings stay bushes; bump MAX_SAPS if needed.
    }
}

#[inline(never)]
#[optimize(size)]
fn sap_tick() {
    let mut i = 0usize;
    while i < MAX_SAPS {
        unsafe {
            let (x, y, z) = (SAP_X[i], SAP_Y[i], SAP_Z[i]);
            // Unloaded or in another dimension: wait, as crop_tick does.
            if SAP_T[i] > 0 && SAP_D[i] == world::dimension() && world::column_loaded(x, z) {
                if get_block_i32(x, y, z) != SAPLING {
                    SAP_T[i] = 0; // broken or blown up
                } else if world_rand() % RANDOM_TICK_ODDS == 0 && plant_light(x, y + 1, z) >= 9 {
                    SAP_T[i] += 1;
                    if SAP_T[i] >= SAP_TREE_STAGE {
                        if world::grow_tree(x, y, z) {
                            SAP_T[i] = 0;
                            sfx::place();
                        }
                    }
                }
            }
        }
        i += 1;
    }
}

/// Blocks drawn semi-transparent (water, glass) -- after opaques via OT depth.
fn is_transparent(block: u8) -> bool {
    // Leaves are OPAQUE (solid canopy); only water and glass are see-through. Water
    // shows the meshed sea floor through it; its deeper-than-sky blue stays legible.
    is_water(block) || block == GLASS
}

/// The material row a face draws with: ordinary faces are their tile, while
/// colored wool uses an extra row (same wool tile, its own CLUT).
#[inline]
fn face_material(block: u8, dir: usize) -> u8 {
    if is_wool(block) {
        wool_material(block)
    } else {
        face_tile(block, dir)
    }
}

fn face_tile(block: u8, dir: usize) -> u8 {
    if bstate::is_sign(block) {
        return tex::T_SIGN;
    }
    match block {
        GRASS => match dir {
            2 => tex::T_GRASS_TOP,
            3 => tex::T_DIRT,
            _ => tex::T_GRASS_SIDE,
        },
        DIRT => tex::T_DIRT,
        STONE => tex::T_STONE,
        WOOD => match dir {
            2 | 3 => tex::T_WOOD_TOP,
            _ => tex::T_WOOD_SIDE,
        },
        LEAVES => tex::T_LEAVES,
        SAPLING => tex::T_LEAVES, // young bush look
        DOOR_C => tex::T_DOOR,
        CACTUS => tex::T_CACTUS,
        CLAY => tex::T_CLAY,
        BRICK => tex::T_BRICK,
        SAND => tex::T_SAND,
        WATER | WATER_F1..=WATER_F7 => tex::T_WATER,
        SLAB | STAIRS_N | STAIRS_E | STAIRS_S | STAIRS_W => tex::T_COBBLE, // hotbar icon
        FLINT_STEEL => tex::T_FIRE,                                        // hotbar icon only
        EMBER_CAP => tex::T_CROP_RIPE, // hotbar icons only; never placed
        VOID_STONE => tex::T_VOID_STONE,
        VOID_EYE | VOID_PEARL => tex::T_PORTAL,
        STRING => tex::T_WOOL,
        EMBER_ROD => tex::T_FACE_EMBER,
        WAILER_TEAR => tex::T_FACE_WAILER,
        MAGMA_PASTE => tex::T_LAVA,
        SUGAR_CANE => tex::T_CROP_YOUNG,
        BOTTLE => tex::T_SNOW_TOP,
        POTION_AWKWARD | POTION_SPEED | POTION_STRENGTH | POTION_REGEN | POTION_FIRE => {
            tex::T_PORTAL
        }
        FENCE => tex::T_WOOD_SIDE,
        COAL_ORE => tex::T_COAL,
        IRON_ORE => tex::T_IRON,
        GOLD_ORE => tex::T_GOLD,
        DIAMOND_ORE => tex::T_DIAMOND,
        LAVA | LAVA_F1..=LAVA_F3 => tex::T_LAVA,
        FIRE => tex::T_FIRE,
        OBSIDIAN => tex::T_OBSIDIAN,
        CINDERSTONE => tex::T_CINDERSTONE,
        SINK_SAND => tex::T_SINK_SAND,
        LUMISTONE => tex::T_LUMISTONE,
        SNOW => match dir {
            2 => tex::T_SNOW_TOP,
            3 => tex::T_DIRT,
            _ => tex::T_SNOW_SIDE,
        },
        GLASS => tex::T_SNOW_TOP, // frosted (white) tile, drawn translucent
        CHEST => match dir {
            2 | 3 => tex::T_WOOD_TOP,
            _ => tex::T_CHEST,
        },
        CRAFT_TABLE => match dir {
            2 | 3 => tex::T_CRAFT_TOP,
            _ => tex::T_CRAFT_SIDE,
        },
        FURNACE => match dir {
            2 | 3 => tex::T_STONE,
            _ => tex::T_FURNACE,
        },
        JUKEBOX => match dir {
            2 | 3 => tex::T_PLANK,
            _ => tex::T_JUKEBOX,
        },
        BED => match dir {
            2 => tex::T_BED_FOOT,
            3 => tex::T_PLANK,
            _ => tex::T_BED_SIDE,
        },
        WIRE => tex::T_COAL,             // never meshed; the icon is T_I_WIRE
        TORCH | RSTORCH => tex::T_TORCH, // never meshed; the icons are their own
        LEVER => tex::T_COBBLE,
        PISTON => tex::T_WOOD_TOP,
        TNT => tex::T_TNT,               // red body with a white band
        WHEAT => tex::T_LEAVES,          // young crop: green
        WHEAT_RIPE => tex::T_WHEAT_RIPE, // golden stalks
        SEEDS => tex::T_GRASS_TOP,       // hotbar icon only (planting places WHEAT)
        WHEAT_ITEM => tex::T_WHEAT_RIPE, // hotbar icon only (feeds animals)
        BONEMEAL => tex::T_WOOL,         // hotbar icon only (white powder)
        FISHING_ROD => tex::T_WOOD_SIDE, // hotbar icon only
        BOW => tex::T_WOOD_SIDE,         // hotbar icon only (never placed)
        BUCKET => tex::T_IRON,           // empty bucket icon (iron)
        WATER_BUCKET => tex::T_WATER,    // filled-bucket icons (never placed as ids)
        LAVA_BUCKET => tex::T_LAVA,
        PLANK => tex::T_PLANK,       // horizontal boards
        WOOL | ORANGE_WOOL..=BLACK_WOOL => tex::T_WOOL, // wool tile; color comes from CLUT
        LADDER | RAIL => tex::T_LADDER, // rails + rungs
        BOAT => tex::T_PLANK,
        MINECART => tex::T_IRON,
        COBBLE => tex::T_COBBLE,     // mortar-grid cobblestone
        ENCHANT => tex::T_DIAMOND,   // mystical blue (reuses the diamond tile)
        FLOWER_R => tex::T_FLOWER_R, // cross-sprite tiles (only reached if selected)
        FLOWER_Y => tex::T_FLOWER_Y,
        TALL_GRASS => tex::T_TALLGRASS,
        _ => tex::T_STONE,
    }
}

/// Per-face directional shade that modulates the texture (128 = unchanged),
/// further scaled by the global day/night sky light. Top brightest, bottom
/// darkest -- cheap fake AO with no extra geometry.
fn face_tint(dir: usize) -> (u8, u8, u8) {
    // Java Edition's face shading is 1.0 / 0.8 / 0.6 / 0.5 (top / N-S / E-W /
    // bottom). Ours was 1.0 / 0.875 / 0.75 / 0.5625 -- side faces about 25% too
    // bright, which at 15-bit colour left a barely-visible step between a top
    // face and a side and flattened every cube edge in the frame. Two separate
    // visual audits landed on this independently as the reason the dunes read
    // as one mush instead of a floor made of metre cubes.
    let s = match dir {
        2 => 128u32,
        4 | 5 => 102,
        0 | 1 => 77,
        _ => 64,
    };
    let light = unsafe { LIGHT } as u32;
    let v = (s * light / 128) as u32;
    // Night is BLUE, not a darkened copy of noon. A flat achromatic multiply
    // turned the whole world olive-brown after dusk; Java's night light source
    // is cool, so grass, sand and stone all shift toward slate. Lerp the bias
    // from neutral at full light to cool at night -- baked into MAT_CCMD once a
    // frame, so it costs nothing per face.
    // Keyed off the TIME OF DAY, not `LIGHT`: `LIGHT` carries the rain dimming,
    // so keying on it painted a midday shower with night's cool cast and turned
    // the sand grey. Exactly the trap the star field fell into.
    let night = unsafe { NIGHT_BIAS } as i32;
    // The SUN'S OWN COLOUR warms the ground at dawn and dusk. Without this the
    // two halves of the frame disagreed about where the light was coming from:
    // an audit measured the sky at (236,122,60) hot orange while the ground had
    // gone (114,107,91) cold grey-green, because the cool night bias was already
    // ramping in during the sunset window. Sunlight reddens as it goes down; the
    // ground has to redden with it.
    let warm = unsafe { SUN_WARMTH } as i32;
    let cool = |num: i32| 128 * (90 - night) + num * night;
    let (mut br, mut bg, mut bb) = (cool(100), cool(110), cool(147));
    if warm > 0 {
        // Lerp the whole bias toward a warm low-sun tint: red HIGHEST, blue
        // lowest. The first version had red at 34 -- almost certainly a slip for
        // 134 -- which suppressed red harder than either other channel, so
        // instead of warming, the terrain went green. An audit caught the desert
        // turning into a golf course twice per in-game day, with the fog band
        // (which takes its colour from the sky, not from here) still orange
        // beside it. Strictly worse than the cold grey it replaced.
        let d = 128 * 90;
        br = br + (d * 147 / 128 - br) * warm / 255;
        bg = bg + (d * 112 / 128 - bg) * warm / 255;
        bb = bb + (d * 78 / 128 - bb) * warm / 255;
    }
    let bias = |num: i32| ((v as i32 * num) / (128 * 90)) as u8;
    (bias(br), bias(bg), bias(bb))
}

/// The face colour block light gives at full strength: the same Java face shading as the sky
/// (top, sides, bottom), neutral, as Java's block light is (it only raises the brightness of the texture's own colours). Independent of the time of day.
fn torch_tint(dir: usize) -> (u8, u8, u8) {
    let s = match dir {
        2 => 128u32,
        4 | 5 => 102,
        0 | 1 => 77,
        _ => 64,
    };
    (s as u8, s as u8, s as u8)
}

/// Queue the GPU's ordered-dither draw mode at the head of the sky list.
///
/// This was previously attempted with `TextureMaterial::with_dither(true)` on
/// the per-face materials, and an audit proved it did NOTHING -- a build with
/// with_dither(false) was pixel-identical. The reason is that with_dither sets
/// bit 9 of the POLYGON's embedded texpage attribute word, and dither is not
/// there: it is bit 9 of the GP0(E1h) draw-mode REGISTER. Real hardware copies
/// only bits 0-8 and 11 of a polygon's texpage attribute into GPUSTAT, so the
/// dither bit in that word is ignored on console exactly as it was in the
/// emulator. It has to be an E1 write, and nothing in the game was making one.
///
/// This must be a packet, not an immediate GP0 write: gameplay builds the next
/// arena while the GPU rasterises the previous one. At 15-bit colour the sky
/// gradient otherwise steps in 8-unit bands across the whole dome.
#[inline(never)]
fn queue_dither() {
    let bt = unsafe { &BLOCK_TEX };
    let p = ui_alloc(1);
    if p.is_null() {
        return;
    }
    unsafe {
        *p.add(1) = TextureMaterial::opaque(0, bt.tpage, (128, 128, 128))
            .with_dither(true)
            .draw_mode_word();
    }
}

/// Sky for whichever dimension we are in. Off-world there is none: the Inferno
/// is a closed cavern and the Void is open blackness, so both get a flat fog wall
/// instead of the gradient/sun/moon/stars/cloud stack.
#[inline(never)]
fn draw_frame_sky(cam: &Camera, day: u32, tod: u32, light: u8, sky: (u8, u8, u8), raining: bool) {
    // Deep underground gets the same treatment for the same reason: the dome's
    // zenith comes from the time of day, not from `sky`, so a darkened horizon
    // alone still left daylight blue showing through the cave roof.
    if world::dimension() != world::DIM_OVERWORLD || unsafe { CAVE } >= CAVE_SOLID {
        screen_fill(sky.0, sky.1, sky.2);
    } else {
        draw_sky(cam, day, tod, light, sky, raining);
    }
}

/// Java's internal sky light under open sky (minecraft.wiki/w/Light#Internal
/// sky light), computed the way Java computes it rather than read off the
/// wiki's tables: skyDarken = (int)((1 - b x (1 - 5/16 rain) x (1 - 5/16
/// thunder)) x 11), b the clear-sky brightness of sky_bright_q12, and the
/// light is 15 less that. The rain and thunder terms take the weather's
/// current levels, so a shower still arriving darkens by as much as has
/// arrived. The tables it replaces switched from clear to rain all at once
/// halfway through the fade. At full clear, rain and thunder this lands on
/// the wiki's clear, rain and thunderstorm charts to within 10 game ticks of
/// each step (121, 88 and 69 of the 24,000 ticks a step late or early, from
/// the Q12 sun curve).
fn sky_level(t: u32) -> i32 {
    let b = sky_bright_q12(java_time(t), rain_amount(), thunder_amount());
    15 - (((4096 - b) * 11) >> 12)
}

/// Java's celestial angle (minecraft.wiki/w/Daylight_cycle#Sky angle), a
/// Q12 turn with 0 at noon: (2d + 0.5 - cos(pi d) / 2) / 3 with
/// d = frac(t / 24,000 - 0.25). The sky moves fast at noon and midnight and
/// slowly through sunrise and sunset. It was linear, which put the sun on
/// the horizon at 12,000 and 0 instead of Java's 12,786 and 23,216.
fn celestial_q12(j: i32) -> i32 {
    let d = ((j + 18_000) % 24_000) * 4096 / 24_000;
    let e = 2048 - (sincos::cos_q12((d / 2) as u16) >> 1);
    (2 * d + e) / 3
}

/// The sun's elevation, Q12 (sine of its angle above the horizon).
fn sun_height_q12(j: i32) -> i32 {
    sincos::cos_q12((celestial_q12(j) & 0x0FFF) as u16)
}

/// Java's continuous sky brightness, Q12 0..4096, the curve the stepped
/// internal sky light is cut from: clamp(2 x sun elevation + 0.5, 0, 1),
/// times 1 - 5/16 x rain and 1 - 5/16 x thunder (each 0..255 here).
fn sky_bright_q12(j: i32, rain: i32, thunder: i32) -> i32 {
    let mut b = (2 * sun_height_q12(j) + 2048).clamp(0, 4096);
    b = b * (4096 - rain * 1280 / 255) / 4096;
    b * (4096 - thunder * 1280 / 255) / 4096
}

/// Rendered sky light (0..128) for a point in the day: the same curve as the
/// internal sky light, but continuous, so the screen fades rather than
/// stepping (Java renders from the continuous darkening too). Level 4 maps
/// to NIGHT_LIGHT and level 15 to full.
fn day_light(t: u32, rain: i32, thunder: i32) -> u8 {
    let b = sky_bright_q12(java_time(t), rain, thunder);
    (NIGHT_LIGHT + (128 - NIGHT_LIGHT) * b / 4096) as u8
}

/// Block light at a cell for mob spawning, Java's rule: an emitter's level
/// less its taxicab distance (minecraft.wiki/w/Light#Block light), torches 14
/// and lava, fire and lumistone (glowstone) 15. Player-placed torches are
/// found in a short list wherever they are; the other emitters only within
/// 3 blocks, because scanning Java's full 15-block reach is 29^3 block reads
/// per attempt. Walls do not stop the light here.
pub(crate) fn block_light(x: i32, y: i32, z: i32) -> i32 {
    let d = world::dimension();
    let mut best = 0;
    unsafe {
        let mut i = 0;
        while i < TORCH_N.min(TORCHES) {
            let (tx, ty, tz, td) = TORCH_POS[i];
            if td == d {
                let t = (tx as i32 - x).abs() + (ty as i32 - y).abs() + (tz as i32 - z).abs();
                // Only a torch near enough to matter is worth looking up, and
                // it may have been broken since.
                if t < 14 && kind_of(get_block_i32(tx as i32, ty as i32, tz as i32)) == TORCH {
                    best = best.max(14 - t);
                }
            }
            i += 1;
        }
    }
    let mut dy = -3;
    while dy <= 3 {
        let mut dz = -3;
        while dz <= 3 {
            let mut dx = -3;
            while dx <= 3 {
                let b = get_block_i32(x + dx, y + dy, z + dz);
                if is_lava(b) || b == FIRE || b == LUMISTONE {
                    best = best.max(15 - dx.abs() - dy.abs() - dz.abs());
                } else if kind_of(b) == TORCH {
                    best = best.max(14 - dx.abs() - dy.abs() - dz.abs());
                }
                dx += 1;
            }
            dz += 1;
        }
        dy += 1;
    }
    best.max(0)
}

/// Block-light tier (0..=3, light.rs) of a cell from the torches the player placed, stopped by
/// solid blocks (world::torch_tier_at). For the faces the greedy mesh does not carry (the
/// close-range shell); the mesh itself gets its tiers from the same remembered light. Free while
/// no torch is placed: the near shell asks for every face it draws.
#[inline(always)]
fn torch_tier_at(x: i32, y: i32, z: i32) -> usize {
    if unsafe { TORCH_N } == 0 {
        return 0;
    }
    world::torch_tier_at(x, y, z) as usize
}

/// A point in the day on Java's 24,000-tick clock: 0 sunrise, 6,000 noon,
/// 12,000 sunset, 18,000 midnight (minecraft.wiki/w/Daylight cycle).
fn java_time(t: u32) -> i32 {
    (t as i32 % DAY_LEN as i32) * 24_000 / DAY_LEN as i32
}

/// Java lets you sleep when it is not day, that is when the internal sky
/// light is 11 or less, or in a thunderstorm: 12,542 to 23,459 in clear
/// weather, 12,010 to 23,991 in rain (minecraft.wiki/w/Daylight_cycle,
/// /w/Light#Internal sky light).
fn bed_time(t: u32) -> bool {
    sky_level(t) <= 11 || is_thundering()
}

/// The internal sky light mob spawning reads: the sky light, except that in a
/// thunderstorm hostile mobs spawn as if it were 5 (minecraft.wiki/w/Light).
fn spawn_sky(t: u32) -> i32 {
    let l = sky_level(t);
    if is_thundering() {
        l.min(5)
    } else {
        l
    }
}

/// Undead burn while it is day: internal sky light 12 or more (from 23,460
/// to 12,541 in clear weather, minecraft.wiki/w/Daylight_cycle). Rain wets
/// them only where it falls (mob.rs sun_burn): in a desert they burn on.
fn undead_burn_time(t: u32) -> bool {
    sky_level(t) >= 12
}

#[inline]
fn lerp_u8(a: i32, b: i32, num: i32, den: i32) -> u8 {
    (a + (b - a) * num / den).clamp(0, 255) as u8
}

/// Warm orange glow colour at the horizon around sunrise/sunset.
const SUNSET: (i32, i32, i32) = (236, 122, 60);

/// How warm the horizon is right now, 0..255: Java's sunrise colour band
/// (its sky renderer's sunrise colour), which glows while the sun is within
/// an elevation of 0.4 of the horizon, peaks as it crosses (12,786 and
/// 23,216) and fades as (1 - 0.99 (1 - sin(pi f)))^2. It used to ramp on the
/// light windows 12,000-13,000 and 23,000-24,000, a sunset before sundown.
/// Split out of `apply_sunset` so `draw_sky` can apply it PER AZIMUTH: Java's
/// sunset is a band in the sun's direction only.
fn sunset_warmth(tod: u32, raining: bool) -> i32 {
    if raining {
        return 0;
    }
    let h = sun_height_q12(java_time(tod)); // Q12 elevation
    let band = 4096 * 4 / 10;
    if h < -band || h > band {
        return 0;
    }
    // f = h / 0.4 * 0.5 + 0.5, Q12; sin(pi f) is a half turn of f.
    let f = (h * 2048 / band + 2048).clamp(0, 4096);
    let sn = sincos::sin_q12((f / 2) as u16);
    let a = 4096 - (4096 - sn) * 99 / 100;
    (a * a / 4096) * 255 / 4096
}

fn apply_sunset(sky: (u8, u8, u8), tod: u32, raining: bool) -> (u8, u8, u8) {
    if raining {
        return sky;
    }
    let warmth = sunset_warmth(tod, raining);
    if warmth == 0 {
        return sky;
    }
    (
        lerp_u8(sky.0 as i32, SUNSET.0, warmth, 255),
        lerp_u8(sky.1 as i32, SUNSET.1, warmth, 255),
        lerp_u8(sky.2 as i32, SUNSET.2, warmth, 255),
    )
}

const ARMOR_NAMES: [&str; 8] = [
    "IRON HELMET",
    "IRON CHEST",
    "IRON LEGGINGS",
    "IRON BOOTS",
    "DIAMOND HELMET",
    "DIAMOND CHEST",
    "DIAMOND LEGGINGS",
    "DIAMOND BOOTS",
];

const WOOL_NAMES: [&str; 16] = [
    "WOOL",
    "ORANGE WOOL",
    "MAGENTA WOOL",
    "LIGHT BLUE WOOL",
    "YELLOW WOOL",
    "LIME WOOL",
    "PINK WOOL",
    "GRAY WOOL",
    "LIGHT GRAY WOOL",
    "CYAN WOOL",
    "PURPLE WOOL",
    "BLUE WOOL",
    "BROWN WOOL",
    "GREEN WOOL",
    "RED WOOL",
    "BLACK WOOL",
];

#[inline(never)]
#[optimize(size)]
fn block_name(block: u8) -> &'static str {
    if is_wool(block) {
        return WOOL_NAMES[wool_color(block) as usize];
    }
    match kind_of(block) {
        GRASS => "GRASS",
        DIRT => "DIRT",
        STONE => "STONE",
        WOOD => "WOOD",
        LEAVES => "LEAVES",
        SAND => "SAND",
        WATER | WATER_F1..=WATER_F7 => "WATER",
        SLAB => "SLAB",
        FIRE => "FIRE",
        OBSIDIAN => "OBSIDIAN",
        CINDERSTONE => "CINDER",
        SINK_SAND => "SINK SAND",
        LUMISTONE => "LUMISTONE",
        PORTAL => "PORTAL",
        FLINT_STEEL => "FLINT AND STEEL",
        EMBER_CAP => "EMBER CAP",
        BOTTLE => "BOTTLE",
        POTION_AWKWARD => "AWKWARD POTION",
        POTION_SPEED => "SPEED POTION",
        POTION_STRENGTH => "STRENGTH POTION",
        POTION_REGEN => "HEALING POTION",
        POTION_FIRE => "FIREPROOF POTION",
        VOID_STONE => "VOID ROCK",
        VOID_PORTAL => "VOIDPORT",
        VOID_EYE => "VOID EYE",
        STRING => "STRING",
        SUGAR_CANE => "SUGAR CANE",
        VOID_PEARL => "VOID PEARL",
        EMBER_ROD => "EMBER ROD",
        WAILER_TEAR => "WAILER TEAR",
        MAGMA_PASTE => "MAGMA PASTE",
        STAIRS_N | STAIRS_E | STAIRS_S | STAIRS_W => "STAIRS",
        FENCE => "FENCE",
        COAL_ORE => "COAL",
        IRON_ORE => "IRON",
        GOLD_ORE => "GOLD",
        DIAMOND_ORE => "DIAMOND",
        LAVA | LAVA_F1..=LAVA_F3 => "LAVA",
        SNOW => "SNOW",
        GLASS => "GLASS",
        CHEST => "CHEST",
        JUKEBOX => "JUKEBOX",
        SIGN => "SIGN",
        CRAFT_TABLE => "CRAFT TABLE",
        FURNACE => "FURNACE",
        BED => "BED",
        WIRE => "REDSTONE",
        TORCH => "TORCH",
        PISTON | PISTON_HEAD => "PISTON",
        TNT => "TNT",
        WHEAT | WHEAT_RIPE | WHEAT_ITEM => "WHEAT",
        SEEDS => "SEEDS",
        BREAD => "BREAD",
        BOW => "BOW",
        ARROW => "ARROW",
        LADDER => "LADDER",
        BUCKET => "BUCKET",
        WATER_BUCKET => "WATER BUCKET",
        LAVA_BUCKET => "LAVA BUCKET",
        BONE => "BONE",
        BONEMEAL => "BONEMEAL",
        FISHING_ROD => "FISHING ROD",
        COBBLE => "COBBLE",
        ENCHANT => "ENCHANT",
        IRON_INGOT => "IRON INGOT",
        PLANK => "PLANK",
        STICK => "STICK",
        SAPLING => "SAPLING",
        RAW_MEAT => "RAW MEAT",
        COOKED_MEAT => "STEAK",
        RAW_FISH => "RAW FISH",
        BOAT => "BOAT",
        MINECART => "MINECART",
        RAIL => "RAIL",
        GUNPOWDER => "POWDER",
        DOOR_C => "DOOR",
        RSTORCH => "REDSTONE TORCH",
        LEVER => "LEVER",
        CACTUS => "CACTUS",
        CLAY => "CLAY",
        BRICK => "BRICK",
        FLOWER_R | FLOWER_Y => "FLOWER",
        TALL_GRASS => "TALLGRASS",
        94..=101 => ARMOR_NAMES[(block - ARMOR0) as usize],
        _ if inventory::tool_item_info(block).is_some() => match inventory::tool_item_info(block).unwrap().0 {
            TOOL_AXE => "AXE",
            TOOL_SHOVEL => "SHOVEL",
            TOOL_SWORD => "SWORD",
            _ => "PICKAXE",
        },
        _ => "BLOCK",
    }
}

/// What a mined block yields. Grass gives dirt; leaves/fluids give nothing.
fn drop_of(block: u8) -> u8 {
    match kind_of(block) {
        GRASS => DIRT,
        STONE => COBBLE, // mining smooth stone yields cobblestone (Java)
        STAIRS_E | STAIRS_S | STAIRS_W => STAIRS_N, // all four facings are one item
        TALL_GRASS => SEEDS, // harvesting grass gives seeds (Java), feeding farming
        PISTON_HEAD
        | LEAVES
        | WATER
        | WATER_F1..=WATER_F7
        | LAVA
        | LAVA_F1..=LAVA_F3
        | FIRE
        | FLOWER_R
        | FLOWER_Y => AIR, // flowers are decor only
        SIGN => SIGN,
        // Stateful blocks (doors, beds, wall torches, levers, ladders, ...)
        // live in cells at ids >= 128. Their item is the base kind, never the
        // cell byte: indexing INV with an ext id was an out-of-bounds crash
        // when a facing door dropped (and broke the door recipe too).
        _ => kind_of(block),
    }
}

fn inv_add(block: u8) {
    let d = drop_of(block);
    if d != AIR {
        inv_give(d, 1);
    }
}

/// Normalise a block-state cell id to its item kind, while keeping real tool
/// item ids (which live above the block-state palette).
pub(crate) fn normalize_item(item: u8) -> u8 {
    if (item as usize) < BLOCK_KINDS {
        kind_of(item)
    } else if inventory::is_tool_item(item) {
        item
    } else {
        AIR
    }
}

pub(crate) fn held_stack() -> inventory::ItemStack {
    unsafe { STOCK.selected_stack() }
}

pub(crate) fn held_item() -> u8 {
    if legacy::active() {
        return legacy::held_item();
    }
    held_stack().item
}

pub(crate) fn held_tool() -> (u8, u8) {
    inventory::tool_item_info(held_item()).unwrap_or((TOOL_NONE, 0))
}

pub(crate) fn inv_count(item: u8) -> u16 {
    if legacy::active() {
        return legacy::inv_count(item);
    }
    unsafe { STOCK.count_item(item) }
}

pub(crate) fn has_tool(class: u8) -> bool {
    unsafe {
        let mut i = 0usize;
        while i < inventory::INV_SLOTS {
            if let Some((c, _)) = inventory::tool_item_info(STOCK.slots[i].item) {
                if c == class && !STOCK.slots[i].is_empty() {
                    return true;
                }
            }
            i += 1;
        }
    }
    false
}

/// Central inventory gain: every acquisition adds real stacks, filling
/// matching stacks then empty hotbar/storage slots. Anything that does not fit
/// in a full pack is dropped on the ground at the player instead of vanishing.
#[inline(never)]
#[optimize(size)]
fn inv_give(item: u8, n: u16) {
    if legacy::active() {
        legacy::inv_give(item, n);
        return;
    }
    if n == 0 {
        return;
    }
    let item = normalize_item(item);
    if item == AIR || !inventory::is_valid_item(item) {
        return;
    }
    let max = inventory::item_max_stack(item) as u16;
    if max == 0 {
        return;
    }
    let mut left = n;
    while left > 0 {
        let take = if left > max { max } else { left } as u8;
        let stack = inventory::ItemStack::new(item, take);
        let rem = unsafe { STOCK.add_stack_with_offhand(stack) };
        let placed = take as u16 - rem.count as u16;
        left -= placed;
        if !rem.is_empty() || placed == 0 {
            break;
        }
    }
    if left > 0 {
        drop_overflow_item(item, left, 0);
    }
    mark_world_dirty();
}

/// Add a dropped stack (with durability) to the inventory; returns leftover.
fn inv_give_drop(item: u8, n: u16, durability: u16) -> u16 {
    if legacy::active() {
        legacy::inv_give(item, n);
        return 0;
    }
    let item = normalize_item(item);
    if item == AIR || !inventory::is_valid_item(item) {
        return n;
    }
    let max = inventory::item_max_stack(item) as u16;
    if max == 0 {
        return n;
    }
    let mut left = n;
    while left > 0 {
        let take = if left > max { max } else { left } as u8;
        let st = if durability > 0 {
            inventory::ItemStack::with_durability(item, take, durability)
        } else {
            inventory::ItemStack::new(item, take)
        };
        let rem = unsafe { STOCK.add_stack_with_offhand(st) };
        let placed = take as u16 - rem.count as u16;
        left -= placed;
        if placed == 0 || !rem.is_empty() {
            break;
        }
    }
    mark_world_dirty();
    left
}

fn in_placeable(item: u8) -> bool {
    let mut i = 0;
    while i < PLACEABLE.len() {
        if PLACEABLE[i] == item {
            return true;
        }
        i += 1;
    }
    false
}

/// What a hotbar slot may hold: anything Java would, which is every item you
/// own. Kept for compatibility with old hotbar auto-add callers; new gains use
/// STOCK.add_stack, which fills the first free slot itself.
fn holdable(item: u8) -> bool {
    in_placeable(item) || inv::is_material(item) || armor_piece(item).is_some() || inventory::is_tool_item(item)
}

fn hotbar_add(_item: u8) {}

/// Once per frame: keep the cached selected item kind in sync with the real
/// selected hotbar stack.
fn hotbar_sync(player: &mut Player) {
    if legacy::active() {
        legacy::sync_stock();
        legacy::sync_player(player);
        return;
    }
    player.selected = held_item();
}

fn hotbar_sync_sync_kind() {}

fn inv_take(block: u8) -> bool {
    if legacy::active() {
        return legacy::inv_take(block);
    }
    if crate::mode::creative() {
        return true;
    }
    if unsafe { STOCK.remove_item(block, 1) } > 0 {
        mark_world_dirty();
        true
    } else {
        false
    }
}

/// The chest at x,y,z in the current dimension.
fn chest_find(x: i32, y: i32, z: i32) -> Option<usize> {
    chest_find_in(x, y, z, world::dimension())
}

fn chest_find_in(x: i32, y: i32, z: i32, d: u8) -> Option<usize> {
    let mut i = 0;
    while i < MAX_CHESTS {
        unsafe {
            if CHEST_USED[i]
                && CHEST_X[i] == x
                && CHEST_Y[i] == y
                && CHEST_Z[i] == z
                && CHEST_D[i] == d
            {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

/// A cell a placed block may take: air, or water and lava, which Java's
/// blocks replace. The crosshair now aims through fluids, so this is what
/// lets you build underwater.
fn replaceable(b: u8) -> bool {
    b == AIR || is_water(b) || is_lava(b) || b == TALL_GRASS
}

/// Room for one more chest or furnace. The registries are fixed (16 chests,
/// 8 furnaces: RAM); Java has no limit. A full one used to place a block
/// that could never be opened; now nothing is placed and a note says why.
fn container_room(item: u8) -> bool {
    if item == SIGN {
        if crate::sign::room() {
            return true;
        }
        unsafe {
            EQUIP_MSG = "TOO MANY SIGNS";
            EQUIP_T = 100;
        }
        return false;
    }
    let cap = match item {
        CHEST => MAX_CHESTS,
        FURNACE => MAX_FURNACES,
        _ => return true,
    };
    let mut used = 0;
    let mut i = 0;
    while i < cap {
        used += unsafe {
            if item == CHEST {
                CHEST_USED[i]
            } else {
                FURN_USED[i]
            }
        } as usize;
        i += 1;
    }
    let full = used == cap;
    if full {
        unsafe {
            EQUIP_MSG = if item == CHEST {
                "TOO MANY CHESTS"
            } else {
                "TOO MANY FURNACES"
            };
            EQUIP_T = 100;
        }
    }
    !full
}

fn chest_register(x: i32, y: i32, z: i32) {
    chest_register_in(x, y, z, world::dimension());
}

#[inline(never)]
#[optimize(size)]
fn chest_register_in(x: i32, y: i32, z: i32, d: u8) {
    if chest_find_in(x, y, z, d).is_some() {
        return;
    }
    let mut i = 0;
    while i < MAX_CHESTS {
        unsafe {
            if !CHEST_USED[i] {
                CHEST_USED[i] = true;
                CHEST_X[i] = x;
                CHEST_Y[i] = y;
                CHEST_Z[i] = z;
                CHEST_D[i] = d;
                CHEST_INV[i] = [inventory::ItemStack::EMPTY; inventory::CHEST_SLOTS];
                return;
            }
        }
        i += 1;
    }
}

/// Remove a chest, spilling its contents into the player inventory; overflow
/// from a full pack drops at the chest's position.
fn chest_remove(x: i32, y: i32, z: i32) {
    if let Some(i) = chest_find(x, y, z) {
        let mut k = 0;
        while k < inventory::CHEST_SLOTS {
            unsafe {
                let st = CHEST_INV[i][k];
                if !st.is_empty() {
                    let left = STOCK.add_stack(st);
                    CHEST_INV[i][k] = inventory::ItemStack::EMPTY;
                    if !left.is_empty() {
                        spawn_stack_drop(
                            block_to_world_x(x) + BLOCK / 2,
                            y * BLOCK + BLOCK / 4,
                            block_to_world_z(z) + BLOCK / 2,
                            left,
                            (x ^ y ^ z) as u32 ^ k as u32,
                            0,
                            12,
                            0,
                        );
                    }
                }
            }
            k += 1;
        }
        unsafe {
            CHEST_USED[i] = false;
        }
    }
}

/// The furnace at x,y,z in the current dimension.
fn furn_find(x: i32, y: i32, z: i32) -> Option<usize> {
    furn_find_in(x, y, z, world::dimension())
}

#[optimize(size)]
fn furn_find_in(x: i32, y: i32, z: i32, d: u8) -> Option<usize> {
    let mut i = 0;
    while i < MAX_FURNACES {
        unsafe {
            if FURN_USED[i] && FURN_X[i] == x && FURN_Y[i] == y && FURN_Z[i] == z && FURN_D[i] == d
            {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

#[optimize(size)]
fn furn_register(x: i32, y: i32, z: i32) {
    furn_register_in(x, y, z, world::dimension());
}

fn furn_register_in(x: i32, y: i32, z: i32, d: u8) {
    if furn_find_in(x, y, z, d).is_some() {
        return;
    }
    let mut i = 0;
    while i < MAX_FURNACES {
        unsafe {
            if !FURN_USED[i] {
                FURN_USED[i] = true;
                FURN_X[i] = x;
                FURN_Y[i] = y;
                FURN_Z[i] = z;
                FURN_D[i] = d;
                FURN_IN[i] = AIR;
                FURN_IN_N[i] = 0;
                FURN_FUEL[i] = 0;
                FURN_FUEL_KIND[i] = COAL_ORE;
                FURN_OUT[i] = AIR;
                FURN_OUT_N[i] = 0;
                FURN_PROG[i] = 0;
                return;
            }
        }
        i += 1;
    }
}

/// Remove a furnace, spilling its slots back into the player inventory.
#[optimize(size)]
fn furn_remove(x: i32, y: i32, z: i32) {
    if let Some(i) = furn_find(x, y, z) {
        unsafe {
            if FURN_IN[i] != AIR {
                inv_give(FURN_IN[i], FURN_IN_N[i]);
            }
            // Return the remaining fuel as its own item; a partial burn rounds
            // up to one item (less than one item gained, never lost).
            let kind = FURN_FUEL_KIND[i];
            let unit = fuel_smelts(kind);
            if FURN_FUEL[i] > 0 && unit > 0 {
                inv_give(kind, (FURN_FUEL[i] + unit - 1) / unit);
            }
            if FURN_OUT[i] != AIR {
                inv_give(FURN_OUT[i], FURN_OUT_N[i]);
            }
            FURN_USED[i] = false;
        }
    }
}

fn furn_deposit(i: usize, item: u8) {
    unsafe {
        let creative = crate::mode::creative();
        let have = inv_count(item) > 0 || crate::mode::virtual_creative();
        let f = fuel_smelts(item);
        if f > 0 {
            if have && (FURN_FUEL[i] == 0 || FURN_FUEL_KIND[i] == item) {
                if !creative {
                    let _ = inv_take(item);
                }
                if FURN_FUEL[i] == 0 {
                    FURN_FUEL_KIND[i] = item;
                }
                FURN_FUEL[i] = FURN_FUEL[i].saturating_add(f); // coal 8 smelts, wood/planks 1.5
            }
        } else if smelt_result(item) != AIR
            && have
            && (FURN_IN[i] == AIR || FURN_IN[i] == item)
        {
            if !creative {
                let _ = inv_take(item);
            }
            FURN_IN[i] = item;
            FURN_IN_N[i] = FURN_IN_N[i].saturating_add(1);
        }
    }
}

/// Advance all furnaces by one frame: smelt when input + fuel are present.
#[inline(never)]
fn furn_tick() {
    let mut i = 0;
    while i < MAX_FURNACES {
        unsafe {
            if FURN_USED[i] && FURN_IN_N[i] > 0 && FURN_FUEL[i] >= FUEL_PER_SMELT {
                let r = smelt_result(FURN_IN[i]);
                // A full output slot stops the furnace, as in Java (old demos ran without a limit).
                let room = FURN_OUT_N[i] < inventory::MAX_STACK as u16 || legacy::active();
                if r != AIR && (FURN_OUT[i] == AIR || (FURN_OUT[i] == r && room)) {
                    FURN_PROG[i] += 1;
                    if FURN_PROG[i] >= SMELT_TIME {
                        FURN_PROG[i] = 0;
                        FURN_IN_N[i] -= 1;
                        FURN_FUEL[i] -= FUEL_PER_SMELT;
                        FURN_OUT[i] = r;
                        FURN_OUT_N[i] = FURN_OUT_N[i].saturating_add(1);
                        if FURN_IN_N[i] == 0 {
                            FURN_IN[i] = AIR;
                        }
                        mark_world_dirty();
                    }
                } else {
                    FURN_PROG[i] = 0;
                }
            } else if FURN_USED[i] {
                FURN_PROG[i] = 0;
            }
        }
        i += 1;
    }
}

/// Java hardness x 100 (minecraft.wiki/w/Breaking; Module:Hardness values):
/// 0 breaks at once, -1 cannot be mined here (fluids, air, portals; bedrock
/// is refused by layer). Flowers, crops, torches, fire and redstone are 0.
fn block_hardness100(block: u8) -> i32 {
    match kind_of(block) {
        WIRE | TORCH | RSTORCH | WHEAT | WHEAT_RIPE | SAPLING | FLOWER_R | FLOWER_Y
        | TALL_GRASS | FIRE | SUGAR_CANE | TNT | EMBER_CAP => 0,
        LEAVES | SNOW | BED => 20,
        GLASS | LUMISTONE => 30,
        LADDER | RAIL | CACTUS | CINDERSTONE => 40,
        LEVER => 50,
        DIRT | SAND | SINK_SAND => 50,
        GRASS | CLAY => 60,
        WOOL | ORANGE_WOOL..=BLACK_WOOL => 80,
        STONE | PISTON | PISTON_HEAD => 150,
        WOOD | PLANK | COBBLE | BRICK | FENCE | JUKEBOX | SIGN => 200,
        SLAB | STAIRS_N | STAIRS_E | STAIRS_S | STAIRS_W => 200, // cobblestone slab and stairs
        CHEST | CRAFT_TABLE => 250,
        COAL_ORE | IRON_ORE | GOLD_ORE | DIAMOND_ORE | VOID_STONE | DOOR_C => 300,
        FURNACE => 350,
        ENCHANT => 500,
        OBSIDIAN => 5000,
        _ => -1,
    }
}

/// Java's tool speed by tier: none 1, wood 2, stone 4, iron 6, diamond 8
/// (minecraft.wiki/w/Breaking, speed multipliers).
const TOOL_SPEED: [i32; 5] = [1, 2, 4, 6, 8];

/// Whether the player's tools harvest `block` (it drops, and breaks at the
/// faster rate). Stone-type blocks need a pickaxe of the tier on their page
/// (minecraft.wiki: stone, cobblestone, bricks, furnace, netherrack, end stone
/// and the enchanting table wood; iron ore stone; gold and diamond ore iron;
/// obsidian diamond); a snow block needs a shovel. Everything else harvests
/// by hand.
fn can_harvest(_p: &Player, block: u8) -> bool {
    if legacy::active() {
        return legacy::can_harvest(block);
    }
    let (class, tier) = held_tool();
    match kind_of(block) {
        STONE | COBBLE | BRICK | SLAB | STAIRS_N | STAIRS_E | STAIRS_S | STAIRS_W | FURNACE
        | ENCHANT | CINDERSTONE | VOID_STONE | COAL_ORE | IRON_ORE | GOLD_ORE | DIAMOND_ORE
        | OBSIDIAN => class == TOOL_PICK && tier >= mine_min_tier(block).max(1),
        SNOW => class == TOOL_SHOVEL && tier >= 1,
        _ => true,
    }
}

/// Sim ticks to break `block` (hardness x 100 `h100`), Java's rule
/// (minecraft.wiki/w/Breaking): the tool does its speed in damage a game
/// tick, and the block breaks at hardness x 30 when the tool can harvest it,
/// x 100 when it cannot. The right tool class multiplies speed by its tier;
/// Efficiency adds level^2 + 1. A head underwater and feet off the ground
/// each make it 5x slower. 0 means it breaks at once (inside one game tick).
fn break_ticks(p: &Player, block: u8, h100: i32, wet_head: bool, grounded: bool) -> u32 {
    if h100 == 0 {
        return 0;
    }
    let tier = tool_tier(p, tool_for(block)).min(4) as usize;
    let mut speed = TOOL_SPEED[tier];
    if tier > 0 && p.efficiency > 0 {
        let e = p.efficiency as i32;
        speed += e * e + 1;
    }
    let f = if can_harvest(p, block) { 30 } else { 100 };
    let mut game = (h100 * f + speed * 100 - 1) / (speed * 100); // ceil
    if wet_head {
        game *= 5;
    }
    if !grounded {
        game *= 5;
    }
    if game <= 1 {
        0
    } else {
        units::java_ticks(game) as u32
    }
}

/// Minimum tool tier (0 hand .. 4 diamond) to actually DROP a block, mirroring
/// Java's pickaxe gating: stone/coal need wood-pick (1), iron ore stone (2),
/// gold/diamond ore iron (3). Below tier, the block still breaks but drops
/// nothing. ponytail: one generic tool, so tier stands in for tool class.
fn mine_min_tier(block: u8) -> u8 {
    match kind_of(block) {
        STONE | COBBLE | PISTON | PISTON_HEAD | FURNACE | COAL_ORE | ENCHANT => 1,
        IRON_ORE => 2,
        GOLD_ORE | DIAMOND_ORE => 3,
        OBSIDIAN => 4, // diamond only, as in Java
        _ => 0,
    }
}

/// The tool the HUD and the hand should show: whatever suits the block under
/// the crosshair, falling back to the equipped weapon (what you would swing at a mob)
/// and finally to the best tool owned, so the slot is never blank for nothing.
fn hud_tool(_p: &Player, _target: u8) -> (u8, u8) {
    held_tool()
}

/// Tier colour: wood, stone, iron, diamond.
fn tool_tint(tier: u8) -> (u8, u8, u8) {
    match tier {
        1 => (140, 100, 55),
        2 => (115, 115, 120),
        3 => (205, 205, 210),
        _ => (90, 220, 220),
    }
}

/// The atlas tile for a tool class.
fn tool_tile(class: u8) -> u8 {
    match class {
        TOOL_AXE => tex::T_AXE,
        TOOL_SHOVEL => tex::T_SHOVEL,
        TOOL_SWORD => tex::T_SWORD,
        _ => tex::T_PICK,
    }
}

/// True for the recipe outputs that raise a tool tier instead of granting an item.
fn is_tool_recipe(out: u8) -> bool {
    matches!(out, CRAFT_PICK | CRAFT_AXE | CRAFT_SHOVEL | CRAFT_SWORD)
}

// Which tool a block yields to. 0 = none (bare hands are as good as anything).
const TOOL_NONE: u8 = 0;
const TOOL_PICK: u8 = 1;
const TOOL_AXE: u8 = 2;
const TOOL_SHOVEL: u8 = 3;
const TOOL_SWORD: u8 = 4;

/// The tool class a block is worked with, following Java's material families.
///
/// The four STAIRS were missing from the pickaxe family while `block_hardness`
/// put them at 30, "as cobble". Same material, same hardness, but a pickaxe did
/// not help, and they were the only block in either table where the two
/// disagreed. Nobody noticed because the old bare-hands rule in `mine_speed`
/// handed tool-less blocks a speed bonus that took stairs most of the way back.
fn tool_for(block: u8) -> u8 {
    match kind_of(block) {
        STONE | COBBLE | BRICK | OBSIDIAN | FURNACE | ENCHANT | SLAB | STAIRS_N | STAIRS_E
        | STAIRS_S | STAIRS_W | PISTON | PISTON_HEAD | CINDERSTONE | VOID_STONE | COAL_ORE
        | IRON_ORE | GOLD_ORE | DIAMOND_ORE => TOOL_PICK,
        WOOD | PLANK | FENCE | CHEST | CRAFT_TABLE | JUKEBOX | SIGN | DOOR_C | LADDER | BED => TOOL_AXE,
        GRASS | DIRT | SAND | SINK_SAND | SNOW | CLAY => TOOL_SHOVEL,
        _ => TOOL_NONE,
    }
}

/// The player's tier in one tool class.
fn tool_tier(_p: &Player, class: u8) -> u8 {
    if legacy::active() {
        return legacy::tool_tier(class);
    }
    let (c, tier) = held_tool();
    if c == class {
        tier
    } else {
        0
    }
}

fn get_block_i32(x: i32, y: i32, z: i32) -> u8 {
    world::get(x, y, z)
}

fn set_block_i32(x: i32, y: i32, z: i32, b: u8) {
    world::set(x, y, z, b);
}

fn block_to_world_x(x: i32) -> i32 {
    x * BLOCK
}

fn block_to_world_z(z: i32) -> i32 {
    z * BLOCK
}

fn world_to_block_x(x: i32) -> i32 {
    floor_div(x, BLOCK)
}

fn world_to_block_y(y: i32) -> i32 {
    floor_div(y, BLOCK)
}

fn world_to_block_z(z: i32) -> i32 {
    floor_div(z, BLOCK)
}

#[inline]
fn floor_div(v: i32, d: i32) -> i32 {
    if v >= 0 {
        v / d
    } else {
        -((-v + d - 1) / d)
    }
}
