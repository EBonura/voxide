//! Chunked, streamed voxel world.
//!
//! A GRID x GRID ring of 16x16x64 chunks is kept loaded around the player and
//! recentred (toroidally) as they move, so the world is effectively infinite
//! while only ~25 chunks live in RAM. Terrain is seeded fixed-point value noise
//! -> biome -> height + caves + ores + lava + trees. Each chunk caches its
//! visible-face mesh (rebuilt on gen/edit, never per frame); the renderer walks
//! only chunks that pass a cheap distance + horizontal-frustum cull.

use crate::flame;
use crate::light;
use crate::{
    floor_div, Camera, AIR, BLOCK, CACTUS, CLAY, COAL_ORE, DIAMOND_ORE, DIRS, DIRT, FAR_SIDE_Z,
    FAR_TREE_SIDE_Z, FAR_Z, FLOWER_R, FLOWER_Y, GOLD_ORE, GRASS, IRON_ORE, LAVA, LEAVES, PROJ_H,
    SAND, SAPLING, SNOW, STONE, TALL_GRASS, WATER, WHEAT, WHEAT_RIPE, WOOD,
};
use crate::{
    is_flammable, CINDERSTONE, EMBER_CAP, FIRE, LUMISTONE, OBSIDIAN, PORTAL, SINK_SAND, SUGAR_CANE,
    TORCH, VOID_PORTAL, VOID_STONE,
};
use crate::{
    is_lava, is_small_block, is_water, lava_level, lava_of_level, water_level, water_of_level,
    COBBLE, GLASS, LAVA_MAX_RUN, WATER_MAX_RUN,
};
use psx_gte::math::Vec3I16;
use psx_gte::scene;
use psx_math::int32::isqrt_i32;
use psx_math::Mask64;

mod rle;
mod torchlight;
use rle::{rget, rset};

/// A cross-sprite plant (wheat/sapling/flower/tall grass): rendered as an
/// X-billboard, never as a meshed cube. `face_here` treats these as see-through
/// so they neither emit cube faces nor hide the block behind them; `commit_mesh`
/// records their cells into the chunk's plant list for the render pass.
/// Portal sheets ride the same list, walk-through and unmeshed, but draw as a
/// blended pane (main::emit_portal).
#[inline]
pub fn is_cross_plant(b: u8) -> bool {
    b == WHEAT
        || b == WHEAT_RIPE
        || b == SAPLING
        || b == FLOWER_R
        || b == FLOWER_Y
        || b == TALL_GRASS
        || b == FIRE
        || b == PORTAL
        || b == VOID_PORTAL
        || b == EMBER_CAP
        || b == SUGAR_CANE
}

pub const CW: i32 = 16;
pub const CH: i32 = 64;
const CWU: usize = 16;
const CHU: usize = 64;
const CHUNK_VOL: usize = CWU * CWU * CHU; // 16384
pub const GRID: i32 = 5; // 5x5 loaded ring (~80 blocks)
const GRIDU: usize = 5;
const NCHUNKS: usize = GRIDU * GRIDU; // 25  GRID fits RAM but boots slow -- needs a screen.
const MAX_FACES: usize = 3000; // headroom: meshing the sea floor (faces vs water) adds faces/chunk

// Blocks are stored as per-column runs (world/rle.rs). They were 7-bit packed,
// 14,337 bytes a chunk whatever it held.
#[allow(dead_code)]
const BLOCK_BITS: usize = 7;

// Unpacked u8 scratch for terrain gen (gen_column/maybe_tree fill it; finish_chunk
// packs it into the chunk). Only one chunk generates at a time, so one is enough.
static mut GEN_SCRATCH: [u8; CHUNK_VOL] = [AIR; CHUNK_VOL];
// Per-column height/biome cache for the in-progress chunk: gen_column fills it,
// finish_chunk's tree/decoration pass reuses it instead of recomputing height_at
// (3x vnoise) and biome_at a second and third time per column. Only one chunk
// generates at a time, so a single 256-entry cache is enough.
static mut GEN_H: [i16; CHUNK_AREA] = [0; CHUNK_AREA];
static mut GEN_BM: [u8; CHUNK_AREA] = [0; CHUNK_AREA];

// Unpacked u8 copy of the chunk currently being MESHED. Decoded once when a mesh
// starts, so the ~96K per-chunk block reads in greedy_plane hit a flat u8 array
// instead of paying the 5-bit unpack each time. Distinct from GEN_SCRATCH so a
// gen and a mesh (different chunks) can run the same frame.
static mut MESH_SCRATCH: [u8; CHUNK_VOL] = [AIR; CHUNK_VOL];
// The decoded block cache remains valid after a mesh commits. Block edits patch
// it in place, so repeated mining/placement in one chunk does not pay another
// 16K packed-block decode on every hit.
static mut MESH_SCRATCH_OWNER: usize = usize::MAX;

/// Unpack chunk `s`'s block runs into MESH_SCRATCH for fast meshing.
fn decode_to_mesh_scratch(s: usize) {
    unsafe {
        if MESH_SCRATCH_OWNER == s {
            return;
        }
        let mut top = 0usize;
        col_masks_reset();
        decode_blocks::<false>(s, 0, CHUNK_VOL, &mut top);
        // Highest ly holding anything but air. Nothing above it can emit a face
        // (a face needs a MESHABLE cell, and every cell up there is air), so the
        // mesher clips its y range to this -- see dir_dims.
        MESH_YHI = top / (CWU * CWU);
        MESH_SCRATCH_OWNER = s;
    }
}

// Highest non-air ly in MESH_SCRATCH, set by decode_to_mesh_scratch.
static mut MESH_YHI: usize = CHU as usize - 1;

const SEA: i32 = 28; // sea level (block y)
const CAVE_TOP: i32 = 40; // no cave sampling above this: cost scales with the band
const LAVA_Y: i32 = 9; // cave air below this fills with lava
const SEED: i32 = 0x5D2C;
// Extra seed entropy for "NEW WORLD" (title-screen timing); 0 = the classic
// default world, so headless captures stay deterministic.
static mut SEED_XTRA: i32 = 0;

#[inline]
fn seedx() -> i32 {
    SEED ^ unsafe { SEED_XTRA }
}

/// The NEW WORLD seed in use (0 = the default world), for the save.
pub fn seed_extra() -> i32 {
    unsafe { SEED_XTRA }
}

/// Rebuild the ring for `dim` around (bx, bz) on the seed `extra`, even when
/// the dimension and seed are the ones loaded: a load replaces the world, and
/// the old early return in set_dimension kept every chunk holding the
/// session's edits, so blocks placed after a save survived its load (an item
/// duplication), and a NEW WORLD save replayed onto the default terrain.
pub fn reload<F: FnMut(usize, usize)>(dim: u8, extra: i32, bx: i32, bz: i32, mut progress: F) {
    prepare_new_world(extra);
    unsafe { DIM = dim };
    sync_init(bx, bz, &mut progress);
}

/// Reset every chunk/pool/stream static so `init` can regenerate a fresh world
/// with `extra` mixed into the seed (the "NEW WORLD" path).
#[optimize(size)]
pub fn prepare_new_world(extra: i32) {
    fluid_reset();
    unsafe {
        SEED_XTRA = extra;
        let mut s = 0;
        while s < NCHUNKS {
            CHUNKS[s].loaded = false;
            CHUNKS[s].dirty = false;
            CHUNKS[s].face_slot = NO_SLOT;
            CHUNK_SRC_N[s] = 0;
            s += 1;
        }
        let mut p = 0;
        while p < POOL {
            POOL_OWNER[p] = usize::MAX;
            POOL_NFACE[p] = 0;
            POOL_NPLANT[p] = 0;
            p += 1;
        }
        GEN_S = usize::MAX;
        MESH_S = usize::MAX;
        EDIT_MESH_S = usize::MAX;
        MESH_SCRATCH_OWNER = usize::MAX;
        GRASS_CURSOR = 0;
    }
}

struct Chunk {
    cx: i32,
    cz: i32,
    loaded: bool,
    dirty: bool,    // mesh out of date (block edit or a neighbour appeared)
    face_slot: u16, // index into FACE_POOL, or NO_SLOT if this chunk has no mesh
    face_lod: u8,   // LOD level the current mesh was built at (0 near, 1 far)
                    // blocks: world/rle.rs, indexed by slot
}

const EMPTY_CHUNK: Chunk = Chunk {
    cx: 0,
    cz: 0,
    loaded: false,
    dirty: false,
    // 0, NOT the real NO_SLOT default: an all-zero initializer keeps the
    // 350 KiB CHUNKS array in .bss instead of shipping it as baked bytes in
    // the EXE. boot_prepare stamps NO_SLOT before anything reads it.
    face_slot: 0,
    face_lod: 0,
};

static mut CHUNKS: [Chunk; NCHUNKS] = [EMPTY_CHUNK; NCHUNKS];

// --- face pool ---
//
// The cached face mesh (8.8KB/chunk) lives here, NOT inline in every Chunk, so
// face RAM is bounded by how many chunks can be ON SCREEN at once, not by GRID^2.
// Only chunks within render range carry a slot; a chunk that leaves range frees
// its slot (and re-meshes if it comes back). This is what lets GRID grow large.
// Sized from RENDER_R rather than by hand: every in-range chunk owns one slot,
// plus the one a streaming commit reserves while the chunk's old mesh stays on
// screen (reserve_stream_slot). Slots only ever go to in-range chunks -- recenter
// frees the rest and alloc/reserve evict any stragglers -- so nothing beyond this
// is ever touched. It was 28, a leftover from the 5x5 mesh ring, which left 18
// slots (~350 KB) that only a RENDER_R of 2 could reach.
const POOL: usize = ((2 * RENDER_R + 1) * (2 * RENDER_R + 1) + 1) as usize;
const NO_SLOT: u16 = u16::MAX;
/// Face storage for every pool slot, shared. A slot's faces live contiguously
/// at ARENA_F[POOL_BASE[p]..][..POOL_CAP[p]], so RAM follows the faces meshes
/// actually have rather than POOL x MAX_FACES: a fixed 3000-face slot averaged
/// ~20% full (48-chunk survey: mean 643 faces, p90 993, max 1219).
///
/// ARENA_PER_SLOT is a budget, not a per-chunk cap: one chunk may still use up
/// to MAX_FACES as long as the ring's total fits. At 1224 a ring where every
/// chunk hit the survey maximum (and the streaming reserve slot is live too)
/// still fits. Past that, arena_alloc compacts and then truncates the mesh (the
/// same failure the fixed slots have at MAX_FACES).
const ARENA_PER_SLOT: usize = if cfg!(feature = "ram-stress") {
    500
} else {
    1224
};
const ARENA_FACES: usize = POOL * ARENA_PER_SLOT;
static mut ARENA_F: [u32; ARENA_FACES] = [0; ARENA_FACES];
/// Start and capacity of each slot's region in ARENA_F/ARENA_S. A region is
/// held while POOL_CAP > 0; one whose owner has gone (POOL_OWNER == MAX) is
/// dropped the next time anything allocates.
static mut POOL_BASE: [u16; POOL] = [0; POOL];
static mut POOL_CAP: [u16; POOL] = [0; POOL];
/// Meshes cut short because the arena was full even after compacting.
static mut ARENA_SHORT: u32 = 0;
/// Compactions run (arena_alloc found no gap).
static mut ARENA_COMPACTS: u32 = 0;
/// ram-stress builds only: invariant violations found after an allocation.
#[cfg(feature = "ram-stress")]
static mut ARENA_BAD: u32 = 0;
/// Per-face vertex ambient occlusion, ONE BYTE beside each packed face word:
/// two bits per corner in emit_face's v0..v3 order, 3 = fully lit, 0 = darkest.
/// It rides alongside rather than inside the face word because that word is
/// exactly full (4+6+4+3+7+4+3+1 = 32) and the only bits left to steal are the
/// greedy merge run caps, which measured 50% of the frame (see `pack`).
/// Per-face side-band, one entry per face, parallel to ARENA_F.
///   bits 0-7   ambient-occlusion, 2 bits per corner
///   bits 8-10  skylight level, 0..LIGHT_BUCKETS-1
/// Light lives here rather than in the packed face word because that word is
/// exactly full -- it had light in bit 31, so any value above 1 shifted off the
/// end and corrupted the face. This array is already read for every surviving
/// face to get AO, so carrying light in the spare byte is a 16-bit load instead
/// of an 8-bit one and costs no extra cache miss.
// Zero-initialized (.bss) rather than the AO_LIT fill it semantically wants:
// the fill shipped 164 KiB of repeated bytes in the EXE. boot_prepare stamps
// the real default.
static mut ARENA_S: [u16; ARENA_FACES] = [0; ARENA_FACES];
static mut POOL_DIR_START: [[u16; 7]; POOL] = [[0; 7]; POOL];
static mut POOL_NFACE: [u16; POOL] = [0; POOL];
// Optional per-plane rectangle bounds. The face start/end range remains the
// authority for emptiness; a zero bound falls back to per-face culling.
static mut POOL_PLANE_BOUNDS: [[u32; PL_TOTAL]; POOL] = [[0; PL_TOTAL]; POOL];
// Cross-sprite plant cells and small shaped blocks recorded per meshed chunk
// (see is_cross_plant/is_small_block). Each entry packs local coords + block:
// lx | ly<<4 | lz<<10 | blk<<14. Scanned once per mesh in commit_mesh,
// iterated by for_plants. Shapes are listed first so a dense farm cannot
// starve a fence or door. 192/chunk holds the Greenvale fields (104 ripe wheat
// plus ~26 fence/torch entries in the busiest chunk) with headroom; a player
// tiling a whole 16x16 chunk with 256 plants still hits the ceiling.
const MAX_PLANTS: usize = 192;
static mut POOL_PLANTS: [[u32; MAX_PLANTS]; POOL] = [[0; MAX_PLANTS]; POOL];
static mut POOL_NPLANT: [u16; POOL] = [0; POOL];
static mut MESH_PLANTS: [u32; MAX_PLANTS] = [0; MAX_PLANTS];
static mut MESH_NPLANT: usize = 0;

// Per-plane face ranges within each dir's span. greedy_plane meshes planes in
// ascending order, so a dir's faces are already plane-sorted; recording where
// each plane starts lets the renderer iterate ONLY the camera-facing plane
// sub-range (the per-face backface test depends only on the plane coordinate,
// so a range cut is exact) instead of testing every face. Layout per slot:
// dir0 planes at [0..=16], dir1 [17..=33], dir2 [34..=98], dir3 [99..=163],
// dir4 [164..=180], dir5 [181..=197] (each dir has plane_count+1 boundaries).
const PL_OFF: [usize; 6] = [0, 17, 34, 99, 164, 181];
const PL_N: [usize; 6] = [16, 16, 64, 64, 16, 16];
const PL_TOTAL: usize = 198;
/// Entries are ABSOLUTE arena indices (the slot's POOL_BASE already added), so
/// the renderer indexes ARENA_F directly and never needs the slot's base: a
/// per-slot base pointer cost chunk_faces a register it spilled around the
/// empty-plane skip. Moving a region (arena_alloc) rebases its table.
static mut POOL_PLANE_START: [[u16; PL_TOTAL]; POOL] = [[0; PL_TOTAL]; POOL];
const _: () = assert!(ARENA_FACES <= u16::MAX as usize);
static mut POOL_OWNER: [usize; POOL] = [usize::MAX; POOL]; // chunk slot owning each, or MAX

// Player chunk, refreshed by recenter() each frame; stream_tick uses it to mesh
// only chunks within render range.
static mut PLAYER_CX: i32 = 0;
static mut PLAYER_CZ: i32 = 0;
// The player's block column as of the last recenter: streaming priority and
// urgency are judged by how far a chunk is from where he stands.
static mut PLAYER_BX: i32 = 0;
static mut PLAYER_BZ: i32 = 0;
// Chunk-radius that gets meshed (covers the draw distance in any facing). POOL
// follows it.
// Mesh ring: 3x3 around the player up to a 16-block draw. A chunk entering it
// is 16+ blocks out -- past the far plane -- so it meshes before it can be
// seen. The old 5x5 ring meshed 25 chunks per boundary cross; that streaming
// load, not face count, was what kept walking frames off the 30fps quantum
// below ~17-block draws. A longer draw (main::DRAW_BLOCKS) needs the 5x5 ring,
// which is the whole loaded GRID: its outer chunks mesh as they load, inside
// the view.
const RENDER_R: i32 = if FAR_Z <= CW * crate::BLOCK { 1 } else { 2 };
const _: () = assert!(POOL >= ((2 * RENDER_R + 1) * (2 * RENDER_R + 1)) as usize);
const _: () = assert!(RENDER_R <= GRID / 2);

/// Find a free pool slot for chunk `s`, or reuse its current one. Evicts a slot
/// owned by an out-of-render-range chunk if the pool is full. Returns NO_SLOT if
/// every slot is held by an in-range chunk (POOL too small -- shouldn't happen).
fn alloc_slot(s: usize) -> u16 {
    unsafe {
        if CHUNKS[s].face_slot != NO_SLOT {
            return CHUNKS[s].face_slot;
        }
        let mut p = 0;
        while p < POOL {
            if POOL_OWNER[p] == usize::MAX {
                POOL_OWNER[p] = s;
                CHUNKS[s].face_slot = p as u16;
                return p as u16;
            }
            p += 1;
        }
        // Full: evict a slot whose owner is now out of render range.
        let mut p = 0;
        while p < POOL {
            let o = POOL_OWNER[p];
            if o != usize::MAX && !in_render_range(o) {
                CHUNKS[o].face_slot = NO_SLOT;
                CHUNKS[o].dirty = true; // re-mesh if it returns to view
                POOL_OWNER[p] = s;
                CHUNKS[s].face_slot = p as u16;
                return p as u16;
            }
            p += 1;
        }
        NO_SLOT
    }
}

/// Reserve a pool slot without publishing it through CHUNKS[s].face_slot.
/// Streaming copies into this hidden slot over several frames, then swaps it in
/// atomically so rendering never observes a partial mesh.
fn reserve_stream_slot(s: usize) -> u16 {
    unsafe {
        let old = CHUNKS[s].face_slot;
        let mut p = 0usize;
        while p < POOL {
            if POOL_OWNER[p] == usize::MAX {
                POOL_OWNER[p] = s;
                return p as u16;
            }
            p += 1;
        }
        p = 0;
        while p < POOL {
            if p as u16 != old {
                let o = POOL_OWNER[p];
                if o != usize::MAX && !in_render_range(o) {
                    CHUNKS[o].face_slot = NO_SLOT;
                    CHUNKS[o].dirty = true;
                    POOL_OWNER[p] = s;
                    return p as u16;
                }
            }
            p += 1;
        }
        NO_SLOT
    }
}

/// Is loaded chunk slot `s` within RENDER_R chunks of the player (in any facing)?
fn in_render_range(s: usize) -> bool {
    unsafe {
        if !CHUNKS[s].loaded {
            return false;
        }
        (CHUNKS[s].cx - PLAYER_CX).abs() <= RENDER_R && (CHUNKS[s].cz - PLAYER_CZ).abs() <= RENDER_R
    }
}

/// LOD level for chunk `s`: 0 (near, fine mesh) or 1 (far, coarse mesh).
fn chunk_lod(s: usize) -> u8 {
    unsafe {
        let d = (CHUNKS[s].cx - PLAYER_CX)
            .abs()
            .max((CHUNKS[s].cz - PLAYER_CZ).abs());
        if d > LOD_R {
            1
        } else {
            0
        }
    }
}

/// Set the merge cap + record the LOD for the chunk about to be meshed.
fn set_mesh_lod(s: usize) {
    let lod = chunk_lod(s);
    unsafe {
        MESH_CAP = if lod == 1 { MAX_MERGE_FAR } else { MAX_MERGE };
        CHUNKS[s].face_lod = lod;
    }
}

// Scratch face mask for 2D greedy meshing (largest plane is CHU*CWU = 1024).
// Face mask cells are u16, not u8: the low 7 bits are the block and the top
// bits are a SKYLIGHT bucket, so the greedy merge's single equality test also
// refuses to merge across a light step. That is the whole cost of block light
// in the mesher -- no second array, no second compare.
static mut FMASK: [u16; CHU as usize * CWU] = [0; CHU as usize * CWU];
/// Rows of FMASK (the plane's b axis) that hold at least one face cell after
/// `build_mask`; the greedy seed scan skips the others. All ones on the
/// dense border path.
static mut FMASK_ROWS: Mask64 = Mask64::EMPTY;
/// Per row of FMASK, one bit per cell that holds a face (bit a of row b).
/// The greedy seed scan jumps between set bits instead of reading every
/// cell of a non-empty row; the merge clears the bits of the cells it
/// consumes as it zeroes them.
static mut FMASK_BITS: [Mask64; CHU as usize] = [Mask64::EMPTY; CHU as usize];
/// The +Y or -Y candidate cells of every y-plane, bucketed by plane: bit lx
/// of `Y_COLS[ly][lz]` is set when column (lx, lz) has a meshable cell at ly
/// whose neighbour along the normal can be seen through. One pass over the
/// 256 column masks fills it for a direction, so a y-plane's mask build
/// visits its candidate cells instead of testing all 256 columns. `Y_ANY` is
/// the OR over columns (bit ly: plane ly has a candidate at all). Rebuilt
/// when the direction or the column masks change (decode or edit), tracked
/// by the key below.
static mut Y_COLS: [[u16; CWU]; CHU as usize] = [[0; CWU]; CHU as usize];
static mut Y_ANY: Mask64 = Mask64::EMPTY;
static mut Y_COLS_KEY: (usize, u32) = (usize::MAX, 0);
static mut COL_MASKS_EPOCH: u32 = 0;
/// Per-column occupancy of the chunk in MESH_SCRATCH, one bit per ly: which
/// cells are meshable (CLS_MESH) and which can be seen through (CLS_SEE).
/// Built alongside every scratch decode and kept in step by the edit
/// writers, so `build_mask` can find a plane's face cells with a few 64-bit
/// ANDs per column instead of visiting every cell. Index is lx + lz * CWU.
static mut COL_MESH: [Mask64; CWU * CWU] = [Mask64::EMPTY; CWU * CWU];
static mut COL_SEE: [Mask64; CWU * CWU] = [Mask64::EMPTY; CWU * CWU];
/// One bit per column of the chunk in MESH_SCRATCH: it holds (or once held,
/// after an edit) a light source. A superset is fine; build_sky_top walks the
/// flagged columns only.
static mut LIGHT_COLS: [u32; CWU * CWU / 32] = [0; CWU * CWU / 32];

#[inline(always)]
fn col_masks_reset() {
    unsafe {
        COL_MESH = [Mask64::EMPTY; CWU * CWU];
        COL_SEE = [Mask64::EMPTY; CWU * CWU];
        LIGHT_COLS = [0; CWU * CWU / 32];
        COL_MASKS_EPOCH = COL_MASKS_EPOCH.wrapping_add(1);
    }
}

/// Note block `b` at scratch index `i` during a decode (bits only ever set).
/// Decode blocks `i0..i1` (multiples of 256, i.e. whole layers) of a packed
/// store into MESH_SCRATCH, noting the column masks. `top` tracks the highest
/// non-air index. With FULL the stream mesher's extras are recorded as well:
/// per-column sky top, light sources and plants.
#[inline(always)]
fn decode_blocks<const FULL: bool>(s: usize, i0: usize, i1: usize, top: &mut usize) {
    // Batches stay in cell units (multiples of 4096) so the stream and edit
    // cursors are unchanged; one column is 64 cells.
    rle::decode_cols::<FULL>(s, i0 / CHU, i1 / CHU, top);
}

/// Rewrite the bits of scratch index `i` after an edit stored block `b`.
#[inline(always)]
fn col_masks_set(i: usize, b: u8) {
    let cls = unsafe { BCLASS[b as usize] };
    let col = i & (CWU * CWU - 1);
    let bit = Mask64::bit(i >> 8);
    unsafe {
        COL_MASKS_EPOCH = COL_MASKS_EPOCH.wrapping_add(1);
        if cls & CLS_SPECIAL != 0 {
            rle::SPEC[i >> 8][col >> 5] |= 1 << (col & 31);
            if is_light_source(b) {
                LIGHT_COLS[col >> 5] |= 1 << (col & 31);
            }
        }
        if cls & CLS_MESH != 0 {
            COL_MESH[col] = COL_MESH[col].or(bit);
        } else {
            COL_MESH[col] = COL_MESH[col].and_not(bit);
        }
        if cls & CLS_SEE != 0 {
            COL_SEE[col] = COL_SEE[col].or(bit);
        } else {
            COL_SEE[col] = COL_SEE[col].and_not(bit);
        }
    }
}
/// Height of the first sky-blocking block in each column of the chunk being
/// meshed, rebuilt per mesh. Skylight is derived from depth below it.
static mut SKY_TOP: [u8; CWU * CWU] = [0; CWU * CWU];
/// Two buckets, against Java's sixteen. This is the largest remaining visual
/// gap after the overworld's colour, and it is MEASURED rather than assumed --
/// I previously claimed more levels would cost too much in merge breaks, which
/// was reasoning, not a number, and the number turned out smaller than I said.
///
/// Two experiments, on the profile scene:
///   1. Raising this constant alone changes NOTHING (1,644,351 vs 1,644,332
///      cycles). sky_bucket only ever answers 0 or LIGHT_BUCKETS-1, so more
///      buckets create no intermediate values and therefore no new merge breaks.
///   2. Grading sky_bucket by depth -- one step per two blocks of cover, which is
///      what actually produces intermediate levels -- costs:
///         2 buckets   loop body 1,628,117   face loop 1,431,300
///         4 buckets   loop body 1,716,662   face loop 1,504,800   (+88,545, +5.4%)
///         8 buckets   loop body 1,783,148   face loop 1,570,999   (+155,031, +9.5%)
///
/// So 4-level smooth lighting costs about 5%. What blocks it is STORAGE, not
/// cost: `pack` puts light in bit 31, so any value above 1 shifts off the word
/// and corrupts it. The fix has a precedent already in the tree -- POOL_AO is a
/// parallel per-face byte array that is already read for every surviving face,
/// so widening it to u16 and carrying the light level in the spare byte costs a
/// 16-bit load instead of an 8-bit one and no extra cache miss. Then SKY_LEVELS
/// and SKY_SCALE in main.rs grow to match (the table is rebuilt once a frame, so
/// per-face cost stays one index).
/// Levels of skylight. FOUR, live since 2026-07-30: the graded sky_bucket
/// below, the u16 side-band that carries the value, and SKY_SCALE in main.rs
/// together. It shipped at TWO for a while because the ~90K (+5.4%) work cost
/// tipped the then-tree over a vsync quantum; the current tree absorbs it
/// (see the commit for the re-measurement). Change this constant with
/// SKY_LEVELS/SKY_SCALE together.
const LIGHT_BUCKETS: u16 = 4;
/// Blocks of cover before a cell counts as shadowed. Two, not more: a house
/// interior and a cave ceiling should both read as indoors, and at two buckets
/// the cutoff has to sit where cover starts rather than where it gets deep.
const LIGHT_DEPTH: i32 = 2;

/// The block-light tiers of the chunk being meshed (light.rs): lit by a torch, lava, fire or
/// lumistone. Rebuilt per mesh alongside SKY_TOP. This is what makes point lights affordable
/// without the 200KB per-block light array a real propagation needs: the sources are found in
/// one pass (the same pass that builds SKY_TOP), each floods three bitmaps a row at a time, and
/// the mask build pays three bit reads per face cell, or none while no source reached the chunk.
static mut LIGHT_MAPS: light::Cols = [[[0; 2]; light::COLS]; light::TIERS];
/// Something in LIGHT_MAPS is set (so a chunk without light costs no clear and no read).
static mut LIGHT_ANY: bool = false;
/// Emitters other than torches (lava, fire, lumistone) considered per chunk. A lava lake is
/// hundreds of cells and its glow looks the same from six of them.
const MAX_SOURCES: usize = 6;
/// Torches considered per chunk, those standing in it and those in the eight around it whose
/// light reaches in. A room of forty torches is lit by thirty-two (those found first, those in the chunk before those of its neighbours). Torches are kept apart from the
/// other emitters so a lava pocket in the same chunk cannot use up their places, which it used to
/// (the cap was six cells of any kind, and lava is found first).
const MAX_TORCHES: usize = 32;
/// Torches found for the chunk being meshed, chunk-local; x and z reach outside 0..=15 for a
/// torch in a neighbouring chunk.
static mut MESH_TORCH_SRC: [(i32, i32, i32); MAX_TORCHES] = [(0, 0, 0); MAX_TORCHES];
static mut MESH_NTORCH: usize = 0;

#[inline]
fn is_light_source(b: u8) -> bool {
    crate::kind_of(b) == TORCH || b == LUMISTONE || b == FIRE || is_lava(b)
}

/// Block-light tier (0..=3) of a chunk-local cell, in the two bits above the sky bucket.
#[inline]
fn light_tier(lx: i32, ly: i32, lz: i32) -> u16 {
    unsafe { light::tier(&*core::ptr::addr_of!(LIGHT_MAPS), lx, ly, lz) }
}

/// Light value for the face of the chunk-local cell (`lx`, `ly`, `lz`) looking along `d`: the sky
/// bucket of the cell (bits 0..=1) and the block-light tier of the cell in front of the face
/// (bits 2..=3), where the light is: a block is solid and holds none. The renderer lights the face
/// by the brighter of the two. `lit` is whether any tier is set (LIGHT_ANY): the mask build reads
/// it once for a plane and not once for each cell it asks about, where it costs a load from main
/// RAM on every face of every mesh.
#[inline]
fn sky_bucket(lit: bool, lx: usize, ly: usize, lz: usize, d: (i32, i32, i32)) -> u16 {
    let top = unsafe { SKY_TOP[lz * CWU + lx] } as i32;
    let depth = top - ly as i32;
    let tier = if lit {
        light_tier(lx as i32 + d.0, ly as i32 + d.1, lz as i32 + d.2) << 2
    } else {
        0
    };
    if depth < LIGHT_DEPTH {
        return (LIGHT_BUCKETS - 1) | tier;
    }
    // GRADED falloff under cover, one step per two blocks of depth, instead of a
    // cliff straight to black. This is what actually produces intermediate
    // levels: raising LIGHT_BUCKETS alone changed nothing measurable, because
    // this function only ever answered 0 or max.
    let steps = (LIGHT_BUCKETS - 1) as i32;
    let d = (depth - LIGHT_DEPTH) / 2;
    (steps - d.min(steps)).max(0) as u16 | tier
}

/// Forget the light of the last chunk meshed.
#[inline]
fn clear_light() {
    unsafe {
        if LIGHT_ANY {
            LIGHT_MAPS = [[[0; 2]; light::COLS]; light::TIERS];
            LIGHT_ANY = false;
        }
        MESH_NTORCH = 0;
    }
}

/// The chunk whose torches are being listed (set where the list is cleared).
static mut LIGHT_ORIGIN: (i32, i32) = (0, 0);

/// Add a torch at chunk-local (x, y, z) to the list for the mesh in flight. When the list is
/// full the torch farthest from the player (by horizontal taxicab distance) is the one left out,
/// so the torches beside the player are always lit.
#[inline]
fn add_torch(x: i32, y: i32, z: i32) {
    unsafe {
        if MESH_NTORCH < MAX_TORCHES {
            MESH_TORCH_SRC[MESH_NTORCH] = (x, y, z);
            MESH_NTORCH += 1;
            return;
        }
        let px = PLAYER_BX - LIGHT_ORIGIN.0 * CW;
        let pz = PLAYER_BZ - LIGHT_ORIGIN.1 * CW;
        let far = |t: (i32, i32, i32)| (t.0 - px).abs() + (t.2 - pz).abs();
        let mut worst = 0;
        let mut i = 1;
        while i < MAX_TORCHES {
            if far(MESH_TORCH_SRC[i]) > far(MESH_TORCH_SRC[worst]) {
                worst = i;
            }
            i += 1;
        }
        if far((x, y, z)) < far(MESH_TORCH_SRC[worst]) {
            MESH_TORCH_SRC[worst] = (x, y, z);
        }
    }
}

/// Add the torches the player placed in the eight chunks around (cx, cz) whose light reaches
/// into it. They are read from the edit store, which holds every placed torch (a chunk that is
/// not loaded, or not meshed yet, has no scratch to look in). Costs nothing while the world has
/// no torch.
fn collect_neighbour_torches(cx: i32, cz: i32) {
    if unsafe { crate::TORCH_N } == 0 {
        return;
    }
    let mut dz = -1;
    while dz <= 1 {
        let mut dx = -1;
        while dx <= 1 {
            if dx != 0 || dz != 0 {
                collect_torches_of(cx + dx, cz + dz, dx, dz);
            }
            dx += 1;
        }
        dz += 1;
    }
}

/// The torches of the chunk (`cx`, `cz`), `dx` and `dz` chunks from the one being meshed, whose
/// light reaches into it. One copy of the walk over the edit store, not eight.
#[inline(never)]
fn collect_torches_of(cx: i32, cz: i32, dx: i32, dz: i32) {
    // A chunk that is not loaded has no blocks for its torches' light to go through: it does not
    // light this one until it is (torchlight::chunk_loaded).
    if !column_loaded(cx * CW, cz * CW) {
        return;
    }
    unsafe {
        crate::EDITS.for_chunk(DIM, cx, cz, |lx, ly, lz, b| {
            if crate::kind_of(b) == TORCH {
                let x = lx as i32 + dx * CW;
                let z = lz as i32 + dz * CW;
                if light::reaches_chunk(x, z, &light::TORCH_REACH) {
                    add_torch(x, ly as i32, z);
                }
            }
        });
    }
}

/// Whether `light_step` may work a torch's light out when it has not been.
#[derive(Copy, Clone, PartialEq)]
enum Reflow {
    /// Work it out now (a mesh that reads the light the moment it is done).
    Now,
    /// Leave it: the entry is marked, and the frame's tick works it out and remeshes.
    Later,
}

/// One step of the light work of source `k` of the mesh in flight: the torch at index `k` of
/// MESH_TORCH_SRC (its remembered light is or-ed in; with `Reflow::Now` an entry that is not
/// worked out yet takes this step to be) or the emitter `k - MESH_NTORCH` of MESH_LIGHT_SOURCES.
/// Returns true when the source is done.
fn light_step(k: usize, reflow: Reflow) -> bool {
    unsafe {
        let maps = &mut *core::ptr::addr_of_mut!(LIGHT_MAPS);
        if k >= MESH_NTORCH {
            let e = MESH_LIGHT_SOURCES[k - MESH_NTORCH];
            if light::flood(maps, e.0 as i32, e.1 as i32, e.2 as i32, &light::BRIGHT_REACH) {
                LIGHT_ANY = true;
            }
            return true;
        }
        let t = MESH_TORCH_SRC[k];
        let (cx, cz) = LIGHT_ORIGIN;
        let Some(i) = torchlight::ensure(cx * CW + t.0, t.1, cz * CW + t.2) else {
            return true;
        };
        if !torchlight::ready(i) {
            if reflow == Reflow::Now {
                // False when the torch is not there (the entry is dropped): nothing to light.
                return !torchlight::reflow(i, LIGHT_ORIGIN);
            }
            return true;
        }
        #[cfg(feature = "torch-lab")]
        let probe = crate::torchlab::clock();
        if torchlight::apply(maps, i, cx, cz) {
            LIGHT_ANY = true;
        }
        #[cfg(feature = "torch-lab")]
        {
            crate::torchlab::APPLY_ACC += crate::torchlab::clock().wrapping_sub(probe) as u32;
        }
        true
    }
}

/// The tier (0 to 3) the placed torches' light gives a world cell, walls stopping it, for the
/// faces the greedy mesh does not carry.
pub fn torch_tier_at(x: i32, y: i32, z: i32) -> u16 {
    torchlight::tier_at(x, y, z)
}

/// Highest meshable (sky-blocking) y of a resident column, or 0 when the
/// column is not resident. Matches the mesh's SKY_TOP so close-range shell faces
/// get the same skylight bucket as the greedy mesh beside them.
#[inline(never)]
#[optimize(size)]
pub fn mesh_sky_top_at(wx: i32, wz: i32) -> u8 {
    let cx = floor_div(wx, CW);
    let cz = floor_div(wz, CW);
    let s = slot(cx, cz);
    unsafe {
        if CHUNKS[s].loaded && CHUNKS[s].cx == cx && CHUNKS[s].cz == cz {
            let col = (wz - cz * CW) as usize * CWU + (wx - cx * CW) as usize;
            rle::col_mesh_top(s, col)
        } else {
            0
        }
    }
}

/// Non-torch emitter tier (0..=3) at world cell (`fx`, `fy`, `fz`) from the
/// emitter list of the chunk owning block column (`bx`, `bz`), using the same
/// taxicab reach as light::flood and the mesh's cached source list. Returns 0
/// when the chunk has none.
#[inline(never)]
#[optimize(size)]
pub fn emitter_tier_at(
    at: &mut SlotCache,
    bx: i32,
    bz: i32,
    fx: i32,
    fy: i32,
    fz: i32,
) -> u16 {
    let (cx, cz) = (bx >> 4, bz >> 4);
    let s = at.slot(bx, bz);
    unsafe {
        if s == NCHUNKS {
            return 0;
        }
        let n = (CHUNK_SRC_N[s] as usize).min(MAX_SOURCES);
        // The nearest source decides the tier.
        let (lx, lz) = (fx - cx * CW, fz - cz * CW);
        let mut near = i32::MAX;
        let mut i = 0;
        while i < n {
            let v = CHUNK_SRC[s][i] as i32;
            let d = (fy - ((v >> 4) & 63)).abs();
            if d < near {
                let d = d + (lx - (v & 15)).abs() + (lz - ((v >> 10) & 15)).abs();
                if d < near {
                    near = d;
                }
            }
            i += 1;
        }
        if near <= light::BRIGHT_REACH[0] {
            3
        } else if near <= light::BRIGHT_REACH[1] {
            2
        } else if near <= light::BRIGHT_REACH[2] {
            1
        } else {
            0
        }
    }
}

/// Rebuild SKY_TOP and the light tiers from MESH_SCRATCH. The highest sky-blocking
/// block of a column is the highest set bit of its COL_MESH word (bit 0, the
/// floor layer, never counts), and only the columns LIGHT_COLS flags can hold a
/// light source, so the 16,000-cell scan the old version made per mesh is a
/// few hundred word reads plus a walk down the rare lit columns.
fn build_sky_top(s: usize, reflow: Reflow) {
    #[cfg(feature = "torch-lab")]
    let probe = {
        // SAFETY: one thread.
        unsafe { crate::torchlab::APPLY_ACC = 0 };
        crate::torchlab::clock()
    };
    build_sky_top_inner(s, reflow);
    #[cfg(feature = "torch-lab")]
    {
        crate::torchlab::note(0, probe);
        crate::torchlab::end_setup();
    }
}

fn build_sky_top_inner(s: usize, reflow: Reflow) {
    clear_light();
    unsafe { LIGHT_ORIGIN = (CHUNKS[s].cx, CHUNKS[s].cz) };
    unsafe { MESH_NLIGHT = 0 };
    let mut col = 0usize;
    while col < CWU * CWU {
        let m = unsafe { COL_MESH[col] }.and_not(Mask64::bit(0));
        let top = if m.is_empty() {
            0
        } else {
            63 - m.leading_zeros()
        };
        unsafe { SKY_TOP[col] = top as u8 };
        if unsafe { LIGHT_COLS[col >> 5] } & (1 << (col & 31)) != 0 {
            let (lx, lz) = (col & (CWU - 1), col >> 4);
            let mut ly = CHU - 1;
            while ly > 0 {
                let b = unsafe { MESH_SCRATCH[lidx(lx, ly, lz)] };
                if is_light_source(b) {
                    if crate::kind_of(b) == TORCH {
                        add_torch(lx as i32, ly as i32, lz as i32);
                    } else if unsafe { MESH_NLIGHT } < MAX_SOURCES {
                        unsafe {
                            MESH_LIGHT_SOURCES[MESH_NLIGHT] = (lx, ly, lz);
                            MESH_NLIGHT += 1;
                        }
                    }
                }
                ly -= 1;
            }
        }
        col += 1;
    }
    // Far-LOD faces are all skylit: no torch light to work out for them.
    if FAR_LOD && unsafe { CHUNKS[s].face_lod } == 1 {
        unsafe {
            MESH_NTORCH = 0;
            MESH_NLIGHT = 0;
            CHUNK_SRC_N[s] = 0;
        }
        return;
    }
    save_chunk_sources(s);
    let (cx, cz) = unsafe { (CHUNKS[s].cx, CHUNKS[s].cz) };
    collect_neighbour_torches(cx, cz);
    let mut k = 0;
    while k < unsafe { MESH_NTORCH + MESH_NLIGHT } {
        if light_step(k, reflow) {
            k += 1;
        }
    }
}

/// Refresh the one skylight column touched by an ordinary block edit. Emitted
/// face lighting only consults SKY_TOP for its own column, so rescanning all 256
/// columns here was pure edit-time cost.
fn build_sky_column(lx: usize, lz: usize) {
    let mut ly = CHU - 1;
    let mut top = 0u8;
    while ly > 0 {
        let b = unsafe { MESH_SCRATCH[lidx(lx, ly, lz)] };
        if unsafe { BCLASS[b as usize] } & CLS_MESH != 0 {
            top = ly as u8;
            break;
        }
        ly -= 1;
    }
    unsafe { SKY_TOP[lz * CWU + lx] = top };
}

// Meshing scratch: a chunk is meshed into MESH_FACES/MESH_DIR_START, then copied
// into the chunk in one shot. The amortized streaming path (stream_tick) fills it
// over a cell budget so no gameplay frame does a whole chunk's mesh; the
// synchronous mesh_chunk is reserved for boot/load transitions. Only one mesh
// is ever in flight, so a single shared scratch is safe.
static mut MESH_FACES: [u32; MAX_FACES] = [0; MAX_FACES];
static mut MESH_AO: [u16; MAX_FACES] = [0; MAX_FACES]; // stamped in boot_prepare
static mut MESH_DIR_START: [u16; 7] = [0; 7];
static mut MESH_PLANE_START: [u16; PL_TOTAL] = [0; PL_TOTAL];
static mut MESH_PLANE_BOUNDS: [u32; PL_TOTAL] = [0; PL_TOTAL];
static mut MESH_S: usize = usize::MAX; // chunk slot being amortized-meshed (MAX = none)
static mut MESH_DIR: usize = 0; // face-direction currently being meshed for MESH_S
static mut MESH_PLANE: usize = 0; // next plane index within MESH_DIR
static mut MESH_N: usize = 0; // faces written into the scratch so far
static mut MESH_PREP: u8 = 0; // 0 decode, 1 lighting, 2 plane meshing, 3 commit
static mut MESH_DECODE: usize = 0;
static mut MESH_DECODE_TOP: usize = 0;
static mut MESH_COMMIT_SLOT: u16 = NO_SLOT;
static mut MESH_COMMIT_I: usize = 0;
static mut MESH_LIGHT_SOURCES: [(usize, usize, usize); MAX_SOURCES] = [(0, 0, 0); MAX_SOURCES];
static mut MESH_NLIGHT: usize = 0;
static mut MESH_LIGHT_I: usize = 0;
/// Non-torch emitters (lava, fire, lumistone) of each chunk's last mesh:
/// packed local x(4) | y(6)<<4 | z(4)<<10. Kept so the close-range shell can
/// take the same emitter light as the greedy mesh (including its 6-source cap
/// and which sources won), and so its faces never come out darker than the
/// mesh beside them.
static mut CHUNK_SRC: [[u16; MAX_SOURCES]; NCHUNKS] = [[0; MAX_SOURCES]; NCHUNKS];
static mut CHUNK_SRC_N: [u8; NCHUNKS] = [0; NCHUNKS];

/// Remember the mesh-in-flight chunk's non-torch emitter list for slot `s`.
#[inline(never)]
#[optimize(size)]
fn save_chunk_sources(s: usize) {
    unsafe {
        let n = MESH_NLIGHT.min(MAX_SOURCES);
        let mut i = 0;
        while i < n {
            let (lx, ly, lz) = MESH_LIGHT_SOURCES[i];
            CHUNK_SRC[s][i] = (lx as u16) | ((ly as u16) << 4) | ((lz as u16) << 10);
            i += 1;
        }
        CHUNK_SRC_N[s] = n as u8;
    }
}
/// The neighbouring chunks' torches are in MESH_TORCH_SRC (stream path).
static mut MESH_NB_DONE: bool = false;
const STREAM_DECODE_BATCH: usize = 2048;
const STREAM_COMMIT_BATCH: usize = 512;

fn abort_stream_mesh() {
    unsafe {
        if MESH_S != usize::MAX {
            CHUNKS[MESH_S].dirty = true;
            // A decode cut short leaves the scratch half this chunk's and half
            // the last owner's: nobody may trust it as either.
            if MESH_PREP == 0 && MESH_DECODE > 0 {
                MESH_SCRATCH_OWNER = usize::MAX;
            }
        }
        if MESH_COMMIT_SLOT != NO_SLOT {
            POOL_OWNER[MESH_COMMIT_SLOT as usize] = usize::MAX;
            MESH_COMMIT_SLOT = NO_SLOT;
        }
        MESH_S = usize::MAX;
    }
}

// A player edit is rebuilt atomically into the same mesh scratch, but one
// direction per rendered frame. The committed pool remains visible until the
// replacement is complete, avoiding a CPU hitch without exposing half a mesh.
static mut EDIT_MESH_S: usize = usize::MAX;
static mut EDIT_MESH_LX: usize = 0;
static mut EDIT_MESH_LY: usize = 0;
static mut EDIT_MESH_LZ: usize = 0;
static mut EDIT_MESH_PHASE: u8 = 0; // 0 decode, 1 lighting/setup, 2 dirs, 3 commit
static mut EDIT_MESH_DECODE: usize = 0;
static mut EDIT_MESH_TOP: usize = 0;
static mut EDIT_MESH_DIR: usize = 0;
static mut EDIT_MESH_N: usize = 0;
static mut EDIT_MESH_POOL: usize = 0;
static mut EDIT_LIGHT_CHANGED: bool = false;
static mut EDIT_PLANTS_CHANGED: bool = false;
// The chunk already owed a full rebuild when this edit queued; the partial
// commit must re-set dirty instead of clearing it (see queue_mesh_edit).
static mut EDIT_PENDING_FULL: bool = false;
// The edit moved the column's skylight top, so light changed in cells far
// outside the ±1-plane rebuild window; a full remesh follows the partial.
static mut EDIT_SKY_CHANGED: bool = false;
const EDIT_DECODE_BATCH: usize = 4096;
// Plane-cells meshed per stream slice. Sized against movement speed, not just
// hitch avoidance: a full chunk mesh scans ~90K plane cells (~75 slices at the
// old 1280), a walk crosses a chunk boundary every ~76 frames and needs five
// fresh meshes inside it, so the budget must sustain ~6K cells/frame while the
// heavy-frame tier caps slices at 4 -- 1280 could not (5.1K), and the frontier
// slowly outran the mesher. 2048 puts the heavy tier at 8.2K cells/frame,
// covering a sprint (~7.9K) with the slice count unchanged. Decode, lighting
// and atomic pool publication are separately staged and batch-bounded, so the
// worst frame still cannot swallow a whole-chunk lump.
// 1024 since the frame clock gates streaming (main::advance_streaming): at 2048 a
// plane-meshing slice cost up to 340K cycles (30% of a frame, p90 228K), too
// coarse for a clock that decides slice by slice whether one more fits. The
// decode and pack batches below were halved for the same reason.
const MESH_CELL_BUDGET: usize = 1024;

// Amortized generation: a streamed-in chunk is filled GEN_BATCH columns per
// streaming tick (kept loaded=false -> reads as air, unrendered -- until
// complete) so a boundary cross never does a whole chunk's gen in one frame.
const CHUNK_AREA: usize = CWU * CWU; // 256 columns
                                     // Columns per streaming TICK. A chunk is 256 columns and main runs at most
                                     // STREAM_TICKS_MAX ticks a frame, so this sets how many FRAMES a chunk takes.
                                     // Crossing a chunk boundary needs five new chunks inside the ~57 frames it takes
                                     // to walk 16 blocks; much slower and generation cannot keep up in a straight
                                     // line, which is exactly what the too-fine publish split below caused.
const GEN_BATCH: usize = 8;
// The decorate + pack phases only ever totalled ~2 vblanks. Split them just
// finely enough that no single frame swallows the lump (2 and 4 ticks), NOT as
// finely as possible -- at 16 ticks each they doubled chunk latency.
const DECORATE_BATCH: usize = 128;
const PACK_BATCH: usize = 2048;
static mut GEN_S: usize = usize::MAX; // slot being incrementally generated (MAX = none)
static mut GEN_CX: i32 = 0;
static mut GEN_CZ: i32 = 0;
static mut GEN_COL: usize = 0; // progress cursor within the current GEN_PHASE
static mut GEN_PHASE: u8 = 0; // 0 = columns, 1 = decorate, 2 = pack

// Per-face camera-space view-frustum cull before the costly projection in
// emit(). Measured worth 1.78x render throughput (A/B at the shipped config:
// 15fps with it off, 30fps on).
const FRUSTUM_CULL: bool = true;

#[inline]
fn lidx(lx: usize, ly: usize, lz: usize) -> usize {
    (ly * CWU + lz) * CWU + lx
}

/// The chunk slot of the column asked about last, for reads that stay close
/// together: finding a slot takes two divides. Only good while no chunk is
/// loaded or dropped.
pub struct SlotCache {
    cx: i32,
    cz: i32,
    s: usize,
}

impl SlotCache {
    pub const NEW: Self = Self {
        cx: i32::MIN,
        cz: i32::MIN,
        s: NCHUNKS,
    };

    /// Slot of the chunk holding column (wx, wz), NCHUNKS when it isn't loaded.
    #[inline(always)]
    fn slot(&mut self, wx: i32, wz: i32) -> usize {
        let (cx, cz) = (wx >> 4, wz >> 4);
        if cx != self.cx || cz != self.cz {
            let s = slot(cx, cz);
            let here = unsafe { CHUNKS[s].loaded && CHUNKS[s].cx == cx && CHUNKS[s].cz == cz };
            *self = Self {
                cx,
                cz,
                s: if here { s } else { NCHUNKS },
            };
        }
        self.s
    }
}

#[inline]
fn slot(cx: i32, cz: i32) -> usize {
    let sx = cx.rem_euclid(GRID) as usize;
    let sz = cz.rem_euclid(GRID) as usize;
    sz * GRIDU + sx
}

// --- fixed-point value noise ---

#[inline]
fn hash2(x: i32, z: i32, seed: i32) -> i32 {
    let mut h = (x
        .wrapping_mul(73856093)
        .wrapping_add(z.wrapping_mul(19349663))
        .wrapping_add(seed.wrapping_mul(83492791))) as u32;
    h ^= h >> 13;
    h = h.wrapping_mul(1274126177);
    h ^= h >> 16;
    (h & 0xFF) as i32
}

/// Smoothstep on a 0..256 (q8) input, returns 0..256.
#[inline]
fn smooth(t: i32) -> i32 {
    (t * t * (768 - 2 * t)) / 65536
}

/// Bilinear value noise sampled on a `scale`-block lattice. Returns 0..255.
// `S` (the lattice spacing) is a const generic so every division by it -- in
// floor_div and the *256/S below -- folds to a multiply+shift at each call site.
// The R3000 has no hardware divide, and gen does thousands of these per chunk.
fn vnoise<const S: i32>(x: i32, z: i32, seed: i32) -> i32 {
    let gx = floor_div(x, S);
    let gz = floor_div(z, S);
    let fx = smooth((x - gx * S) * 256 / S);
    let fz = smooth((z - gz * S) * 256 / S);
    let h00 = hash2(gx, gz, seed);
    let h10 = hash2(gx + 1, gz, seed);
    let h01 = hash2(gx, gz + 1, seed);
    let h11 = hash2(gx + 1, gz + 1, seed);
    let a = h00 + (h10 - h00) * fx / 256;
    let b = h01 + (h11 - h01) * fx / 256;
    a + (b - a) * fz / 256
}

/// Nine lattice-corner hashes covering one chunk for spacing `S`.
///
/// Every shape noise uses S >= 44 and a chunk is 16 blocks wide, so a chunk
/// spans at most two lattice cells per axis: nine corners always suffice. The
/// old code re-hashed all four corners for EVERY column, i.e. 4 hashes x 256
/// columns x 5 noises per chunk, when 9 per noise is the whole truth.
#[derive(Clone, Copy)]
struct NoiseTile {
    gx0: i32,
    gz0: i32,
    h: [i32; 9],
}

fn tile<const S: i32>(ox: i32, oz: i32, seed: i32) -> NoiseTile {
    let gx0 = floor_div(ox, S);
    let gz0 = floor_div(oz, S);
    let mut h = [0i32; 9];
    let mut j = 0;
    while j < 3 {
        let mut i = 0;
        while i < 3 {
            h[j * 3 + i] = hash2(gx0 + i as i32, gz0 + j as i32, seed);
            i += 1;
        }
        j += 1;
    }
    NoiseTile { gx0, gz0, h }
}

/// Same bilinear value noise as `vnoise`, but reading corners from a prebuilt
/// tile instead of hashing them. Identical output.
#[inline]
fn tsample<const S: i32>(t: &NoiseTile, x: i32, z: i32) -> i32 {
    let gx = floor_div(x, S);
    let gz = floor_div(z, S);
    let ix = (gx - t.gx0) as usize;
    let iz = (gz - t.gz0) as usize;
    let fx = smooth((x - gx * S) * 256 / S);
    let fz = smooth((z - gz * S) * 256 / S);
    let r0 = iz * 3 + ix;
    let r1 = r0 + 3;
    let h00 = t.h[r0];
    let h10 = t.h[r0 + 1];
    let h01 = t.h[r1];
    let h11 = t.h[r1 + 1];
    let a = h00 + (h10 - h00) * fx / 256;
    let b = h01 + (h11 - h01) * fx / 256;
    a + (b - a) * fz / 256
}

/// The five per-column shape noises for one chunk, hashed once.
#[derive(Clone, Copy)]
struct ShapeTiles {
    cont: NoiseTile,
    ero: NoiseTile,
    hill: NoiseTile,
    mtn: NoiseTile,
    temp: NoiseTile,
}

fn shape_tiles(ox: i32, oz: i32) -> ShapeTiles {
    ShapeTiles {
        cont: tile::<192>(ox, oz, seedx()),
        ero: tile::<112>(ox, oz, seedx() + 31),
        hill: tile::<44>(ox, oz, seedx() + 11),
        mtn: tile::<170>(ox, oz, seedx() + 23),
        temp: tile::<96>(ox, oz, seedx() + 50),
    }
}

/// Cave lattice spacing and the chunk-wide corner table's extent.
///
/// The cave field is pseudo-3D noise: one 2D value noise sheared by y,
/// `vnoise::<13>(x + 7y, z - 5y + x, seed + 77)`, 0..255. gen_column samples
/// it at y = 4, 8, .. 40 of every column, and each sample hashed its four
/// lattice corners: about 9,000 `hash2` calls a chunk, each four multiplies. The shear keeps the whole chunk's samples
/// inside a small lattice window: x + 7y spans at most 23 corners and
/// z - 5y + x at most 19, so hashing that window once per chunk (480 calls)
/// and reading it back gives the same corners.
const CAVE_S: i32 = 13;
const CAVE_NX: usize = 24;
const CAVE_NZ: usize = 20;
/// Lowest and highest y gen_column samples the cave field at.
const CAVE_Y0: i32 = 4;
const CAVE_Y1: i32 = CAVE_TOP;

struct CaveTile {
    gx0: i32,
    gz0: i32,
    h: [u8; CAVE_NX * CAVE_NZ],
}

static mut CAVE_TILE: CaveTile = CaveTile {
    gx0: 0,
    gz0: 0,
    h: [0; CAVE_NX * CAVE_NZ],
};
/// Chunk origin and seed CAVE_TILE was hashed for; streaming generates a chunk
/// over many calls, so the table is built on its first.
static mut CAVE_TILE_KEY: (i32, i32, i32) = (i32::MIN, i32::MIN, 0);

/// Hash the cave lattice window covering the chunk at block origin (ox, oz).
fn cave_tile(ox: i32, oz: i32) -> &'static CaveTile {
    let seed = seedx() + 77;
    unsafe {
        if CAVE_TILE_KEY != (ox, oz, seed) {
            let gx0 = floor_div(ox + 7 * CAVE_Y0, CAVE_S);
            let gz0 = floor_div(oz + ox - 5 * CAVE_Y1, CAVE_S);
            // The window must hold the last sample's +1 corners.
            let gx1 = floor_div(ox + (CWU as i32 - 1) + 7 * CAVE_Y1, CAVE_S) + 1;
            let gz1 = floor_div(oz + ox + 2 * (CWU as i32 - 1) - 5 * CAVE_Y0, CAVE_S) + 1;
            assert!(gx1 - gx0 < CAVE_NX as i32 && gz1 - gz0 < CAVE_NZ as i32);
            let t = &mut *core::ptr::addr_of_mut!(CAVE_TILE);
            t.gx0 = gx0;
            t.gz0 = gz0;
            let mut j = 0;
            while j < CAVE_NZ {
                let mut i = 0;
                while i < CAVE_NX {
                    t.h[j * CAVE_NX + i] = hash2(gx0 + i as i32, gz0 + j as i32, seed) as u8;
                    i += 1;
                }
                j += 1;
            }
            CAVE_TILE_KEY = (ox, oz, seed);
        }
        &*core::ptr::addr_of!(CAVE_TILE)
    }
}

/// The cave field at (x, y, z) from the chunk's corner table: the same
/// arithmetic as `vnoise::<13>`, with the four hashes read instead of computed.
#[inline(always)]
fn cave_density_tiled(t: &CaveTile, x: i32, y: i32, z: i32) -> i32 {
    let xx = x + y * 7;
    let zz = z - y * 5 + x;
    let gx = floor_div(xx, CAVE_S);
    let gz = floor_div(zz, CAVE_S);
    let fx = smooth((xx - gx * CAVE_S) * 256 / CAVE_S);
    let fz = smooth((zz - gz * CAVE_S) * 256 / CAVE_S);
    let r0 = (gz - t.gz0) as usize * CAVE_NX + (gx - t.gx0) as usize;
    let h00 = t.h[r0] as i32;
    let h10 = t.h[r0 + 1] as i32;
    let h01 = t.h[r0 + CAVE_NX] as i32;
    let h11 = t.h[r0 + CAVE_NX + 1] as i32;
    let a = h00 + (h10 - h00) * fx / 256;
    let b = h01 + (h11 - h01) * fx / 256;
    a + (b - a) * fz / 256
}

// --- terrain shape ---

// Biomes.
pub const B_OCEAN: u8 = 0;
pub const B_PLAINS: u8 = 1;
pub const B_DESERT: u8 = 2;
pub const B_MOUNTAIN: u8 = 3;
pub const B_SNOW: u8 = 4;

/// Continentalness -> base height, as a piecewise-linear spline.
///
/// Minecraft maps continentalness through a spline rather than scaling it
/// linearly, which is what lets mid-range noise produce ocean basins and a
/// sharp coastline instead of relying on rare noise extremes. The old code
/// here was `SEA + 8 + (cont-128)/7 + (hill-128)*5/16`, so the 44-block hill
/// term (+-40) dominated the 128-block continent term (+-18): oceans came out
/// as hill-sized ponds and the world had no flat ground anywhere.
///
/// x is 0..255 (the raw noise), y is the block height. The steep run between
/// 72 and 92 is the coastline.
const CONT_SPLINE: [(i32, i32); 7] = [
    (0, 8),
    (42, 15),
    (72, 23),
    (92, 32),
    (128, 38),
    (190, 43),
    (255, 50),
];

fn spline(x: i32, pts: &[(i32, i32)]) -> i32 {
    if x <= pts[0].0 {
        return pts[0].1;
    }
    let mut i = 0;
    while i + 1 < pts.len() {
        let (x0, y0) = pts[i];
        let (x1, y1) = pts[i + 1];
        if x <= x1 {
            return y0 + (y1 - y0) * (x - x0) / (x1 - x0);
        }
        i += 1;
    }
    pts[pts.len() - 1].1
}

/// Turn the four shape noises into a block height. Shared by the general and
/// the tiled samplers so the terrain formula lives in exactly one place.
fn shape_from(cont: i32, ero: i32, hill: i32, mtn: i32) -> i32 {
    let base = spline(cont, &CONT_SPLINE);
    // Erosion, squared so most of the world lands at the flat end: this is what
    // turns "every step is a step up or down" into real plains.
    let e = ero * ero / 255;
    let mut amp = 2 + e * 18 / 255;
    if base < SEA {
        // Sea beds stay flat: relief down there is never seen through the water
        // and only costs faces.
        amp /= 3;
    }
    let mut h = base + (hill - 128) * amp / 64;
    // Peaks only on land, rarer but taller, so mountains are an event.
    if mtn > 180 && base >= SEA {
        let m = mtn - 180;
        h += m * m / 95;
    }
    h.clamp(2, CH - 4)
}

/// Sky Islands world type: a column returns `(surface y, bottom y)` for a
/// floating island, or None for open sky. Pure noise, so generation, spawn
/// search and unloaded-column queries agree.
const SKY_SALT: i32 = 0x3D42;
#[inline(never)]
#[optimize(size)]
fn sky_column(wx: i32, wz: i32) -> Option<(i32, i32)> {
    let s = seedx() + SKY_SALT;
    let cont = vnoise::<96>(wx, wz, s);
    let edge = vnoise::<24>(wx, wz, s + 17);
    let gap = vnoise::<96>(wx, wz, s + 71);
    let shape = cont + (edge - 128) / 2 + (gap - 128) / 4;
    if shape < 140 {
        return None;
    }
    let depth = (shape - 140) / 4;
    let alt = vnoise::<192>(wx, wz, s + 37);
    let top = (24 + alt * 24 / 255 + (edge - 128) / 24).clamp(18, 56);
    let thick = 3 + depth.min(8);
    let bottom = (top - thick).max(2);
    Some((top, bottom))
}

pub fn height_at(wx: i32, wz: i32) -> i32 {
    if crate::mode::flat() {
        return 3;
    }
    if crate::mode::sky() {
        return match sky_column(wx, wz) {
            Some((top, _)) => top,
            None => 1,
        };
    }
    shape_from(
        vnoise::<192>(wx, wz, seedx()),
        vnoise::<112>(wx, wz, seedx() + 31),
        vnoise::<44>(wx, wz, seedx() + 11),
        vnoise::<170>(wx, wz, seedx() + 23),
    )
}

#[inline]
fn height_at_tiled(t: &ShapeTiles, wx: i32, wz: i32) -> i32 {
    shape_from(
        tsample::<192>(&t.cont, wx, wz),
        tsample::<112>(&t.ero, wx, wz),
        tsample::<44>(&t.hill, wx, wz),
        tsample::<170>(&t.mtn, wx, wz),
    )
}

fn biome_from(temp: i32, h: i32) -> u8 {
    if h < SEA - 2 {
        return B_OCEAN;
    }
    if h > SEA + 16 {
        B_MOUNTAIN
    } else if temp < 74 {
        B_SNOW
    } else if temp > 190 {
        B_DESERT
    } else {
        B_PLAINS
    }
}

pub fn biome_at(wx: i32, wz: i32, h: i32) -> u8 {
    if crate::mode::flat() {
        return B_PLAINS;
    }
    if crate::mode::sky() {
        return if sky_column(wx, wz).is_some() { B_PLAINS } else { B_MOUNTAIN };
    }
    biome_from(vnoise::<96>(wx, wz, seedx() + 50), h)
}

/// What a column gets when it rains, Java's precipitation rule (minecraft.wiki
/// /w/Rain, /w/Snowfall): nothing in dry biomes (the desert), snow where it
/// is cold (the snowy biome, frozen ocean, and high ground above the
/// generator's snow line, Java's temperature falling with height), rain
/// elsewhere. Off the overworld nothing falls.
pub const PRECIP_NONE: u8 = 0;
pub const PRECIP_RAIN: u8 = 1;
pub const PRECIP_SNOW: u8 = 2;
#[inline(never)]
pub fn precipitation(wx: i32, wz: i32) -> u8 {
    if unsafe { DIM } != DIM_OVERWORLD {
        return PRECIP_NONE;
    }
    if crate::mode::flat() || crate::mode::sky() {
        return PRECIP_RAIN;
    }
    let h = height_at(wx, wz);
    let temp = vnoise::<96>(wx, wz, seedx() + 50);
    let b = biome_from(temp, h);
    if b == B_DESERT {
        PRECIP_NONE
    } else if b == B_SNOW || h > SEA + 22 || (b == B_OCEAN && temp < 74) {
        PRECIP_SNOW
    } else {
        PRECIP_RAIN
    }
}

/// Pick a world spawn on GRASS, the way Minecraft picks a spawn biome rather
/// than a coordinate.
///
/// The old spawn was the hardcoded block (8, 8), and for the shipping seed that
/// lands on temperature 211 -- desert starts at 191 -- with the whole
/// neighbourhood out to ~32 blocks between 180 and 211. So every screenshot ever
/// taken of this game was beige, and a visual audit called the world "a beige
/// staircase quarry". Measured over 184,041 samples of the real field, the world
/// is 65.2% plains, 19.0% snow and 15.8% desert: the fixed point simply landed
/// in one of the desert patches.
///
/// This runs BEFORE any chunk is generated, which it can because height and
/// temperature are both pure noise -- no terrain needed. It walks outward in
/// rings and takes the first cell that is plains at a sensible altitude, so it
/// follows a new seed instead of being re-tuned for one.
#[inline(never)]
#[optimize(size)]
fn sky_spawn_good(wx: i32, wz: i32) -> bool {
    let Some((top, _)) = sky_column(wx, wz) else {
        return false;
    };
    if !(30..=40).contains(&top) || vnoise::<24>(wx, wz, seedx() + 200) > 150 {
        return false;
    }
    let mut n = 0;
    let mut dz = -1;
    while dz <= 1 {
        let mut dx = -1;
        while dx <= 1 {
            if let Some((t, _)) = sky_column(wx + dx, wz + dz) {
                if (t - top).abs() <= 2 {
                    n += 1;
                }
            }
            dx += 1;
        }
        dz += 1;
    }
    n >= 8
}

#[optimize(size)] // boot-time, once: its bytes are worth more than its cycles
pub fn pick_spawn(bx: i32, bz: i32) -> (i32, i32) {
    if crate::mode::flat() {
        return (bx, bz);
    }
    let sky = crate::mode::sky();
    /// Open plains at an altitude worth looking at: above the waterline, below
    /// the point where the surface turns to mountain snow and stone.
    fn open_plains(wx: i32, wz: i32) -> bool {
        let h = height_at(wx, wz);
        if !(SEA + 2..=SEA + 14).contains(&h) || biome_at(wx, wz, h) != B_PLAINS {
            return false;
        }
        // ...and OPEN, not deep forest. maybe_tree gates on this same field:
        // above 168 a column plants a tree 1 in 13, below it 1 in 48. Spawning
        // in a dense patch put the camera in wall-to-wall canopy at 15.8 fps
        // standing and 10.7 walking. Meadow at spawn, forest to walk into.
        if vnoise::<24>(wx, wz, seedx() + 200) > 150 {
            return false;
        }
        true
    }

    /// Local terrain relief over a 17-block cross. Face count tracks relief, and
    /// the old desert spawn was cheap mainly because it was FLAT (measured 3).
    /// A green spawn with more relief cost 30fps -> 20fps, and it was the relief
    /// doing that rather than the greenery.
    ///
    /// Deliberately NOT part of open_plains: that runs nine times per candidate
    /// for the neighbourhood test, and folding four extra height_at calls into
    /// it put ~180 noise evaluations on every candidate. Boot then ate the whole
    /// profiling budget -- 7 frames at 96,035,372 cycles each. Checked once, on
    /// a candidate that has already passed everything cheaper.
    fn relief(wx: i32, wz: i32) -> i32 {
        let h = height_at(wx, wz);
        let (mut lo, mut hi) = (h, h);
        let mut i = 0;
        while i < 4 {
            let (dx, dz) = match i {
                0 => (8, 0),
                1 => (-8, 0),
                2 => (0, 8),
                _ => (0, -8),
            };
            let n = height_at(wx + dx, wz + dz);
            if n < lo {
                lo = n;
            }
            if n > hi {
                hi = n;
            }
            i += 1;
        }
        hi - lo
    }
    // Sampling a candidate's NEIGHBOURHOOD, not just the cell. The first version
    // took the first plains cell it found and landed 12 blocks from the old
    // spawn, in a one-cell plains pocket inside the desert -- less than a chunk
    // away, so the view did not change at all. Eight of these nine must be
    // plains, which finds a plains REGION.
    const RING: [(i32, i32); 9] = [
        (0, 0),
        (24, 0),
        (-24, 0),
        (0, 24),
        (0, -24),
        (17, 17),
        (-17, 17),
        (17, -17),
        (-17, -17),
    ];
    let mut r: i32 = 0;
    let rmax = if sky { 512 } else { 256 };
    while r <= rmax {
        let step = if r > 64 { 8 } else { 4 };
        let mut dz = -r;
        while dz <= r {
            let mut dx = -r;
            while dx <= r {
                // Ring, not disc: only cells at exactly radius r are new.
                if dx.abs().max(dz.abs()) == r {
                    let (cx, cz) = (bx + dx, bz + dz);
                    if sky {
                        if sky_spawn_good(cx, cz) {
                            return (cx, cz);
                        }
                    } else if open_plains(cx, cz) {
                        let mut n = 0;
                        let mut i = 0;
                        while i < RING.len() {
                            if open_plains(cx + RING[i].0, cz + RING[i].1) {
                                n += 1;
                            }
                            i += 1;
                        }
                        if n >= 8 && relief(cx, cz) <= 3 {
                            return (cx, cz);
                        }
                    }
                }
                dx += step;
            }
            dz += step;
        }
        r += step;
    }
    (bx, bz) // nothing found: keep the caller's guess rather than hunt forever
}

#[inline]
fn biome_at_tiled(t: &ShapeTiles, wx: i32, wz: i32, h: i32) -> u8 {
    biome_from(tsample::<96>(&t.temp, wx, wz), h)
}

/// Ore blobs, scattered per chunk the way Minecraft does it: a fixed number of
/// attempts per ore type, each seeding a short random walk through stone.
///
/// This replaces a per-block roll that ran `hash2` on EVERY stone block --
/// roughly 30 hashes per column, about a third of the whole generator's cost --
/// and produced salt-and-pepper single blocks rather than veins you can follow.
/// Now it is ~34 walks per chunk in normal worlds.
///
/// (kind, tries per chunk, max y / max depth, walk length)
const ORE_VEINS: [(u8, i32, i32, i32); 4] = [
    (COAL_ORE, 18, 58, 9),
    (IRON_ORE, 8, 46, 7),
    (GOLD_ORE, 5, 26, 5),
    (DIAMOND_ORE, 3, 13, 4),
];

/// Sky islands are thin floating slabs around y=18..56 with stone only a few
/// layers thick, so the normal low-biased y bands miss them. Seed veins
/// relative to the island top instead: `span` is the number of stone layers
/// below the dirt cap a vein can start in (0 = top stone layer).
const SKY_ORE_VEINS: [(u8, i32, i32, i32); 4] = [
    (COAL_ORE, 12, 8, 9),
    (IRON_ORE, 6, 8, 7),
    (GOLD_ORE, 3, 8, 5),
    (DIAMOND_ORE, 2, 8, 4),
];

/// Deterministic per-chunk scatter: everything derives from (cx, cz) and the
/// seed, so a chunk that streams out and back generates identically.
fn scatter_ores(blk: &mut [u8; CHUNK_VOL], cx: i32, cz: i32) {
    let sky = crate::mode::sky();
    let veins = if sky { &SKY_ORE_VEINS } else { &ORE_VEINS };
    let mut t = 0usize;
    while t < veins.len() {
        let (kind, mut tries, span, walk) = veins[t];
        if t == 0 && crate::mode::old_land() {
            tries = 10; // the coal of 0.4.5; tries are seeded one by one
        }
        let mut i = 0;
        while i < tries {
            // Three independent hashes give the seed cell; salt by ore and try.
            let salt = seedx() + 91 + t as i32 * 17 + i * 131;
            let a = hash2(cx, cz, salt);
            let b = hash2(cx + 31, cz - 17, salt);
            let c = hash2(cx - 13, cz + 41, salt);
            let mut lx = (a as usize) & 15;
            let mut lz = (b as usize) & 15;
            let mut ly = (c * c / 255 * (span - 2) / 255 + 1) as usize;
            if sky {
                // Most of a sky chunk is open air; step to a land column.
                let mut n = 0;
                while n < 4 && unsafe { GEN_H[lz * CWU + lx] } == 0 {
                    lx = (lx + 1) & 15;
                    lz = (lz + 3) & 15;
                    n += 1;
                }
                let top = unsafe { GEN_H[lz * CWU + lx] } as i32;
                if top == 0 {
                    i += 1;
                    continue;
                }
                // Stone starts 3 blocks below the top (grass + 2 dirt);
                // spread the vein start down `span` stone layers.
                ly = (top - 3 - c * span / 255).max(1) as usize;
            }
            let mut step = 0;
            while step < walk {
                if ly < CHU && blk[lidx(lx, ly, lz)] == STONE {
                    blk[lidx(lx, ly, lz)] = kind;
                }
                // Wander one cell; the hash of the step keeps it deterministic.
                let d = hash2(step + i * 7, t as i32, salt);
                match d & 7 {
                    0 => lx = (lx + 1) & 15,
                    1 => lx = (lx + 15) & 15,
                    2 => lz = (lz + 1) & 15,
                    3 => lz = (lz + 15) & 15,
                    4 => ly = if ly + 1 < CHU { ly + 1 } else { ly },
                    5 => ly = if ly > 1 { ly - 1 } else { ly },
                    6 => lx = (lx + 1) & 15,
                    _ => lz = (lz + 1) & 15,
                }
                step += 1;
            }
            i += 1;
        }
        t += 1;
    }
}

fn gen_column(
    blk: &mut [u8; CHUNK_VOL],
    t: &ShapeTiles,
    caves: &CaveTile,
    lx: usize,
    lz: usize,
    wx: i32,
    wz: i32,
) {
    let h = height_at_tiled(t, wx, wz);
    let bm = biome_at_tiled(t, wx, wz, h);
    // Cache height+biome for finish_chunk's decoration pass (see GEN_H/GEN_BM).
    unsafe {
        GEN_H[lz * CWU + lx] = h as i16;
        GEN_BM[lz * CWU + lx] = bm;
    }

    // Fill the column as RUNS rather than deciding per block. A column is only
    // ever five bands -- bedrock, stone, subsoil, surface, then water or air --
    // and the old loop re-evaluated that whole if/else chain 64 times per column
    // at ~43 cycles a block, nearly all of it branching. `lidx` steps by
    // CWU*CWU per y, so each run is a strided store loop with no decisions in it.
    let sub = if bm == B_DESERT || bm == B_OCEAN {
        SAND
    } else {
        DIRT
    };
    let top = match bm {
        B_DESERT | B_OCEAN => SAND,
        B_SNOW => SNOW,
        B_MOUNTAIN if h > SEA + 22 => SNOW,
        _ => GRASS,
    };
    let base = lidx(lx, 0, lz);
    const STRIDE: usize = CWU * CWU;
    let mut put_run = |y0: i32, y1: i32, b: u8| {
        // half-open [y0, y1), clamped to the column
        let lo = if y0 < 0 { 0 } else { y0 };
        let hi = if y1 > CH { CH } else { y1 };
        let mut y = lo;
        let mut i = base + lo as usize * STRIDE;
        while y < hi {
            // i < base + CH*STRIDE = CHUNK_VOL for every clamped y.
            unsafe { *blk.get_unchecked_mut(i) = b };
            i += STRIDE;
            y += 1;
        }
    };
    put_run(0, 1, STONE); // bedrock (unbreakable: main guards by == 0)
    put_run(1, h - 4, STONE); // ore blobs are scattered later by scatter_ores
    put_run(if h - 4 < 1 { 1 } else { h - 4 }, h, sub);
    put_run(h, h + 1, top);
    put_run(h + 1, SEA + 1, WATER); // oceans and lakes
                                    // The air above is already there: gen_columns clears the scratch to AIR
                                    // once per chunk (one memset beats 256 strided store loops).

    // Carve caves through the stone band. Deep cave air becomes lava. Caves are
    // 42% of the generator, so the band is sampled every 4 blocks and stops at
    // CAVE_TOP: surface-level caves cost the most samples on tall terrain and
    // are the least interesting, real systems live well below. 4-block-tall
    // caves are more walkable than the old 2 anyway.
    {
        let hi = if h - 3 < CAVE_TOP + 1 {
            h - 3
        } else {
            CAVE_TOP + 1
        };
        let mut y = 3;
        let mut cave_air = false;
        let mut i = base + 3 * STRIDE;
        while y < hi {
            if y & 3 == 0 {
                let d = cave_density_tiled(caves, wx, y, wz);
                cave_air = d > 196 && d < 208;
            }
            if cave_air {
                unsafe { *blk.get_unchecked_mut(i) = if y < LAVA_Y { LAVA } else { AIR } };
            }
            i += STRIDE;
            y += 1;
        }
    }
}

fn maybe_tree(blk: &mut [u8; CHUNK_VOL], lx: usize, lz: usize, wx: i32, wz: i32, h: i32, bm: u8) {
    // Keep the 5x5 canopy inside the chunk to avoid cross-chunk writes.
    if lx < 2 || lx > 13 || lz < 2 || lz > 13 {
        return;
    }
    // h + bm arrive cached from gen_column (see GEN_H/GEN_BM), not recomputed.
    // Deserts sprout sparse cacti instead of trees (1-3 tall on sand).
    if bm == B_DESERT {
        if blk[lidx(lx, h as usize, lz)] == SAND
            && hash2(wx, wz, seedx() + 400) % 97 == 0
            && (h + 3) < CH as i32
        {
            let tall = 1 + (hash2(wx, wz, seedx() + 401) % 3) as i32;
            let mut t = 1;
            while t <= tall {
                blk[lidx(lx, (h + t) as usize, lz)] = CACTUS;
                t += 1;
            }
        }
        return;
    }
    // Shallow sea floor seeds clay patches (smelts into brick).
    if h < SEA - 1 && h >= SEA - 4 && hash2(wx, wz, seedx() + 402) % 11 == 0 {
        if blk[lidx(lx, h as usize, lz)] == SAND || blk[lidx(lx, h as usize, lz)] == DIRT {
            blk[lidx(lx, h as usize, lz)] = CLAY;
        }
        return;
    }
    if bm != B_PLAINS && bm != B_MOUNTAIN {
        return;
    }
    if blk[lidx(lx, h as usize, lz)] != GRASS {
        return;
    }
    // Forest density: a hash gate, denser where a low-freq field is high. Plains
    // are mostly OPEN grassland (so the meadow decorations read and the leaf
    // overdraw stays cheap); only the higher-density patches thicken into a
    // walkable forest -- never the wall-to-wall canopy the old 1/7 gate made.
    let dens = vnoise::<24>(wx, wz, seedx() + 200);
    let gate = if dens > 168 { 13 } else { 48 };
    if hash2(wx, wz, seedx() + 300) % gate != 0 {
        return;
    }
    let base = h + 1;
    if base + 6 >= CH {
        return;
    }
    let mut t = 0;
    while t < 4 {
        blk[lidx(lx, (base + t) as usize, lz)] = WOOD;
        t += 1;
    }
    let mut dz = -2i32;
    while dz <= 2 {
        let mut dx = -2i32;
        while dx <= 2 {
            let dist = dx * dx + dz * dz;
            let y0 = base + 3;
            let y1 = base + if dist <= 2 { 5 } else { 4 };
            let mut ly = y0;
            while ly <= y1 {
                if dist <= 4 && !(dx == 0 && dz == 0 && ly < base + 5) {
                    let cx = (lx as i32 + dx) as usize;
                    let cz = (lz as i32 + dz) as usize;
                    blk[lidx(cx, ly as usize, cz)] = LEAVES;
                }
                ly += 1;
            }
            dx += 1;
        }
        dz += 1;
    }
}

/// Scatter a decorative cross-sprite plant (tall grass or a flower) on a grass
/// surface. Runs for every column (no tree-canopy margin) but only where the
/// cell above the grass is still AIR, so it never buries a tree trunk. Common
/// tall grass, rarer flowers -- a meadow look with no per-frame cost (they mesh
/// into the plant list like any cross plant).
fn maybe_decoration(blk: &mut [u8; CHUNK_VOL], lx: usize, lz: usize, wx: i32, wz: i32, h: i32) {
    // h arrives cached from gen_column (see GEN_H), not recomputed.
    if h < 0 || h + 1 >= CH as i32 {
        return;
    }
    if blk[lidx(lx, h as usize, lz)] != GRASS {
        return; // grass only -> plains/mountain surfaces, never sand/snow/water
    }
    let top = (h + 1) as usize;
    if blk[lidx(lx, top, lz)] != AIR {
        return; // a tree trunk (or anything) already occupies this cell
    }
    // Keep meadows light: clearing ground breaks the foliage too, and every
    // popped plant is an AIR edit in the save. About one column in eight
    // (9% tall grass, 2% red flowers, 1% yellow) is plenty of decoration.
    // A world from 0.4.5 keeps the 32 in a hundred it had.
    let mut roll = hash2(wx, wz, seedx() + 500) % 100;
    if crate::mode::old_land() {
        roll = match roll {
            0..=23 => 0,
            24..=27 => 9,
            28..=31 => 11,
            _ => return,
        };
    }
    let plant = match roll {
        0..=8 => TALL_GRASS,
        9..=10 => FLOWER_R,
        11 => FLOWER_Y,
        _ => return,
    };
    blk[lidx(lx, top, lz)] = plant;
}

/// Generate columns [from, from+count) into the unpacked GEN_SCRATCH (origin
/// ox,oz). Columns are indexed col = lz*CWU + lx; finish_chunk packs the scratch
/// into the chunk's 5-bit store once all columns are done. Returns next column.
// ---- Dimensions -------------------------------------------------------------
//
// The Inferno was recorded as descoped on RAM, on the assumption it needed a
// second chunk ring. It does not: a dimension is a GENERATOR SWITCH over the
// same ring. Travelling regenerates the loaded chunks with the other generator,
// which costs the usual worldgen time and no extra memory at all.
pub const DIM_OVERWORLD: u8 = 0;
pub const DIM_INFERNO: u8 = 1;
pub const DIM_VOID: u8 = 2;
static mut DIM: u8 = DIM_OVERWORLD;

pub fn dimension() -> u8 {
    unsafe { DIM }
}

/// Switch dimensions and rebuild the ring around `(bx, bz)`. The caller moves
/// the player; this only owns the world.
///
/// It regenerates the ring SYNCHRONOUSLY, through the same path boot uses, and
/// reports progress so the caller can put a loading screen up. Streaming it in
/// instead would return with no chunks loaded, and everything the caller then
/// writes -- the return portal above all -- would land in an unloaded slot and
/// be silently dropped, leaving the player in the Inferno with no way home.
pub fn set_dimension<F: FnMut(usize, usize)>(dim: u8, bx: i32, bz: i32, mut progress: F) {
    unsafe {
        if DIM == dim {
            return;
        }
        DIM = dim;
    }
    fluid_reset();
    // Drop every chunk: they hold the OTHER dimension's terrain.
    unsafe {
        let mut s = 0;
        while s < NCHUNKS {
            CHUNKS[s].loaded = false;
            CHUNKS[s].dirty = false;
            CHUNKS[s].face_slot = NO_SLOT;
            CHUNK_SRC_N[s] = 0;
            s += 1;
        }
        let mut p = 0;
        while p < POOL {
            POOL_OWNER[p] = usize::MAX;
            p += 1;
        }
    }
    sync_init(bx, bz, &mut progress);
}

/// Synchronous gen + mesh of the whole ring, behind a progress bar. Only
/// DIMENSION TRAVEL uses this now (a loading screen there is what Minecraft
/// does too); boot goes through boot_prepare + the menu's amortized pump
/// instead.
///
/// The progress callback is `dyn` so every caller shares one copy of the
/// generator: a generic parameter linked a copy per closure type.
fn sync_init(wx: i32, wz: i32, progress: &mut dyn FnMut(usize, usize)) {
    init_block_class();
    let pcx = floor_div(wx, CW);
    let pcz = floor_div(wz, CW);
    unsafe {
        PLAYER_CX = pcx;
        PLAYER_CZ = pcz;
    }
    let total = (NCHUNKS * 2) as usize; // gen ticks + mesh ticks (upper bound)
    let mut done = 0usize;
    let boot_r = GRID / 2;
    let mut j = -boot_r;
    while j <= boot_r {
        let mut i = -boot_r;
        while i <= boot_r {
            let cx = pcx + i;
            let cz = pcz + j;
            gen_chunk(slot(cx, cz), cx, cz);
            done += 1;
            progress(done, total);
            i += 1;
        }
        j += 1;
    }
    let mut s = 0;
    while s < NCHUNKS {
        if unsafe { CHUNKS[s].loaded } && in_render_range(s) {
            mesh_chunk(s);
        }
        done += 1;
        progress(done, total);
        s += 1;
    }
}

/// Inferno column: a cinderstone shell with a lava sea in the floor, an open
/// middle, and a solid roof. Same five-run shape as the overworld generator, so
/// it costs the same per column.
fn gen_nether_column(blk: &mut [u8; CHUNK_VOL], lx: usize, lz: usize, wx: i32, wz: i32) {
    const LAVA_SEA: i32 = 10;
    const ROOF: i32 = CH - 6;
    // Rolling floor and roof from the same cheap hash noise the overworld uses.
    let f = (hash2(wx >> 2, wz >> 2, 0x5EA) & 7) + (hash2(wx >> 4, wz >> 4, 0x11) & 7);
    let floor = 6 + f; // 6..20
    let c = hash2(wx >> 3, wz >> 3, 0xC0FF) & 5;
    let roof = ROOF - c;
    unsafe {
        GEN_H[lz * CWU + lx] = floor as i16;
        GEN_BM[lz * CWU + lx] = B_MOUNTAIN; // unused down here; keeps the array valid
    }
    let base = lidx(lx, 0, lz);
    const STRIDE: usize = CWU * CWU;
    let mut put_run = |y0: i32, y1: i32, b: u8| {
        let lo = if y0 < 0 { 0 } else { y0 };
        let hi = if y1 > CH { CH } else { y1 };
        let mut y = lo;
        let mut i = base + lo as usize * STRIDE;
        while y < hi {
            blk[i] = b;
            i += STRIDE;
            y += 1;
        }
    };
    put_run(0, 1, STONE); // bedrock floor
    put_run(1, floor, CINDERSTONE);
    // Where the floor sits below sea level the hollow fills with lava, which is
    // what makes the Inferno's lava oceans.
    if floor <= LAVA_SEA {
        put_run(floor, LAVA_SEA + 1, LAVA);
        put_run(LAVA_SEA + 1, roof, AIR);
    } else {
        put_run(floor, roof, AIR);
    }
    put_run(roof, CH - 1, CINDERSTONE);
    put_run(CH - 1, CH, STONE); // bedrock roof
                                // Sink sand patches on dry floor, lumistone blotches under the roof.
    if floor > LAVA_SEA && (hash2(wx, wz, 0x503) & 15) < 3 {
        blk[base + (floor as usize - 1) * STRIDE] = SINK_SAND;
        // ember cap grows on sink sand. It is the base of every potion, so
        // without a source down here the whole brewing chain is unreachable.
        if (hash2(wx, wz, 0x7A27) & 7) < 2 {
            blk[base + floor as usize * STRIDE] = EMBER_CAP;
        }
    }
    if (hash2(wx, wz, 0x61A) & 31) < 2 {
        blk[base + roof as usize * STRIDE] = LUMISTONE;
    }
}

/// End column: one floating island of void stone over the void, with obsidian
/// pillars around the rim. Outside the island radius the column is pure air --
/// that emptiness IS the Void, and it is also why this generator is the cheapest
/// of the three.
fn gen_end_column(blk: &mut [u8; CHUNK_VOL], lx: usize, lz: usize, wx: i32, wz: i32) {
    const ISLAND_R: i32 = 44; // blocks from the origin
    const DECK: i32 = 32; // island surface height
    let d2 = wx * wx + wz * wz;
    let base = lidx(lx, 0, lz);
    const STRIDE: usize = CWU * CWU;
    let mut put_run = |y0: i32, y1: i32, b: u8| {
        let lo = if y0 < 0 { 0 } else { y0 };
        let hi = if y1 > CH { CH } else { y1 };
        let mut y = lo;
        let mut i = base + lo as usize * STRIDE;
        while y < hi {
            blk[i] = b;
            i += STRIDE;
            y += 1;
        }
    };
    unsafe {
        GEN_H[lz * CWU + lx] = DECK as i16;
        GEN_BM[lz * CWU + lx] = B_MOUNTAIN;
    }
    if d2 > ISLAND_R * ISLAND_R {
        put_run(0, CH, AIR); // the void
        return;
    }
    // The island thins toward the rim, as Java's does.
    let r = isqrt_i32(d2);
    let thick = 4 + (ISLAND_R - r) / 4;
    put_run(0, DECK - thick, AIR);
    put_run(DECK - thick, DECK + 1, VOID_STONE);
    put_run(DECK + 1, CH, AIR);
    // Obsidian pillars on a ring, the dragon's perches.
    if r > ISLAND_R / 2 && r < ISLAND_R - 6 {
        let a = (hash2(wx / 6, wz / 6, 0xE4D) & 15) as i32;
        if a == 0 {
            let top = DECK + 6 + (hash2(wx / 6, wz / 6, 0x91) & 7);
            put_run(DECK + 1, top, OBSIDIAN);
        }
    }
}

fn gen_columns(ox: i32, oz: i32, from: usize, count: usize) -> usize {
    let blk: &mut [u8; CHUNK_VOL] = unsafe { &mut GEN_SCRATCH };
    let end = (from + count).min(CHUNK_AREA);
    if unsafe { DIM } == DIM_VOID {
        let mut col = from;
        while col < end {
            let lx = col % CWU;
            let lz = col / CWU;
            gen_end_column(blk, lx, lz, ox + lx as i32, oz + lz as i32);
            col += 1;
        }
        return col;
    }
    if unsafe { DIM } == DIM_INFERNO {
        let mut col = from;
        while col < end {
            let lx = col % CWU;
            let lz = col / CWU;
            gen_nether_column(blk, lx, lz, ox + lx as i32, oz + lz as i32);
            col += 1;
        }
        return col;
    }
    // Hash each shape noise's lattice ONCE for the chunk (45 hashes) instead of
    // per column (5120). Streaming calls this several times per chunk with the
    // same origin, so the rebuild is amortised anyway.
    if crate::mode::flat() {
        if from == 0 {
            blk.fill(AIR);
        }
        let mut col = from;
        while col < end {
            let lx = col % CWU;
            let lz = col / CWU;
            gen_flat_column(blk, lx, lz);
            col += 1;
        }
        return col;
    }
    if crate::mode::sky() {
        if from == 0 {
            blk.fill(AIR);
        }
        let mut col = from;
        while col < end {
            let lx = col % CWU;
            let lz = col / CWU;
            let wx = ox + lx as i32;
            let wz = oz + lz as i32;
            if let Some((top, bottom)) = sky_column(wx, wz) {
                let base = lidx(lx, 0, lz);
                const STRIDE: usize = CWU * CWU;
                let mut y = bottom;
                while y <= top {
                    let b = if y == top {
                        GRASS
                    } else if y + 2 >= top {
                        DIRT
                    } else {
                        STONE
                    };
                    unsafe { *blk.get_unchecked_mut(base + y as usize * STRIDE) = b };
                    y += 1;
                }
                unsafe {
                    GEN_H[lz * CWU + lx] = top as i16;
                    GEN_BM[lz * CWU + lx] = B_PLAINS;
                }
            } else {
                unsafe {
                    GEN_H[lz * CWU + lx] = 0;
                    GEN_BM[lz * CWU + lx] = B_MOUNTAIN;
                }
            }
            col += 1;
        }
        return col;
    }
    let t = shape_tiles(ox, oz);
    let caves = cave_tile(ox, oz);
    if from == 0 {
        blk.fill(AIR);
    }
    let mut col = from;
    while col < end {
        let lx = col % CWU;
        let lz = col / CWU;
        gen_column(blk, &t, caves, lx, lz, ox + lx as i32, oz + lz as i32);
        col += 1;
    }
    col
}

/// A superflat overworld column: grass (y3) over two dirt layers over
/// unbreakable stone (y0), air above. Every column is identical.
fn gen_flat_column(blk: &mut [u8; CHUNK_VOL], lx: usize, lz: usize) {
    const STRIDE: usize = CWU * CWU;
    let base = lidx(lx, 0, lz);
    unsafe {
        GEN_H[lz * CWU + lx] = 3;
        GEN_BM[lz * CWU + lx] = B_PLAINS;
    }
    blk[base] = STONE;
    blk[base + STRIDE] = DIRT;
    blk[base + 2 * STRIDE] = DIRT;
    blk[base + 3 * STRIDE] = GRASS;
}

/// Scatter trees over the finished scratch, pack it into slot `s`'s 5-bit store,
/// then publish: mark loaded + dirty (so it meshes) and dirty its neighbours
/// (their border faces now resolve against real blocks instead of "air").
/// Decorate a range of columns (trees, flowers) into the gen scratch.
/// Sugar cane: on sand with water beside it, one to three tall (Java).
fn place_cane(blk: &mut [u8; CHUNK_VOL], lx: usize, lz: usize, wx: i32, wz: i32, h: i32) {
    if h < 1 || h + 3 >= CH {
        return;
    }
    let base = lidx(lx, 0, lz);
    const STRIDE: usize = CWU * CWU;
    if blk[base + h as usize * STRIDE] != SAND {
        return;
    }
    let wet = is_water(get(wx + 1, h, wz))
        || is_water(get(wx - 1, h, wz))
        || is_water(get(wx, h, wz + 1))
        || is_water(get(wx, h, wz - 1));
    if !wet || (hash2(wx, wz, 0x5CA9) & 7) != 0 {
        return;
    }
    let tall = 1 + (hash2(wx, wz, 0x11E) & 3).min(2);
    let mut k = 0;
    while k < tall {
        blk[base + (h + 1 + k) as usize * STRIDE] = SUGAR_CANE;
        k += 1;
    }
}

#[optimize(size)]
fn decorate_columns(cx: i32, cz: i32, from: usize, count: usize) -> usize {
    let ox = cx * CW;
    let oz = cz * CW;
    let blk: &mut [u8; CHUNK_VOL] = unsafe { &mut GEN_SCRATCH };
    let end = (from + count).min(CHUNK_AREA);
    if unsafe { DIM } != DIM_OVERWORLD {
        return end; // no trees, flowers or grass off-world
    }
    let mut col = from;
    while col < end {
        let lx = col % CWU;
        let lz = col / CWU;
        let (h, bm) = unsafe { (GEN_H[lz * CWU + lx] as i32, GEN_BM[lz * CWU + lx]) };
        maybe_tree(blk, lx, lz, ox + lx as i32, oz + lz as i32, h, bm);
        maybe_decoration(blk, lx, lz, ox + lx as i32, oz + lz as i32, h);
        place_cane(blk, lx, lz, ox + lx as i32, oz + lz as i32, h);
        col += 1;
    }
    end
}

/// Pack scratch blocks `from..from+count` (cell units, multiples of 4096 so
/// the gen cursor is unchanged: 64 cells are one column) into slot `s`'s
/// run store. Returns the new cursor, or usize::MAX if the block arena had no
/// room for the chunk (see rle::BLK_SHORT).
fn pack_blocks(s: usize, from: usize, count: usize) -> usize {
    let from = if from % CHU != 0 || from > CHUNK_VOL {
        psx_rt::tty::println("pack_blocks: misaligned cursor, realigned");
        (from & !(CHU - 1)).min(CHUNK_VOL)
    } else {
        from
    };
    let end = (from + count).min(CHUNK_VOL);
    if !rle::pack_cols(s, from / CHU, end / CHU) {
        return usize::MAX;
    }
    end
}

/// Publish a fully generated + packed chunk and queue its own mesh.
///
/// Existing neighbours may retain solid boundary faces that were built while
/// this chunk was absent. Once the new solid neighbour appears those faces are
/// internal and cannot be seen; rebuilding four complete neighbours merely to
/// delete them doubled streaming demand. A later edit/LOD transition naturally
/// refreshes those ranges.
#[optimize(size)]
fn publish_chunk(s: usize, cx: i32, cz: i32) {
    replay_edits(s, cx, cz);
    unsafe {
        CHUNKS[s].loaded = true;
        CHUNKS[s].dirty = true;
        CHUNK_SRC_N[s] = 0;
    }
    torchlight::chunk_loaded(cx, cz);
}

/// Stamp the player's block edits back onto a chunk that has just been
/// generated from the seed.
///
/// A chunk that leaves the 5x5 ring is thrown away, not stored, so coming back
/// re-derives it from noise -- and everything built there was gone. Walk far
/// enough that one side of a build leaves the ring, come back, and half of it
/// has reverted to terrain, which is exactly what an itch player reported
/// happening to their house. The edit store already existed for the memory
/// card; this makes it authoritative for streaming too.
///
/// Runs on the frame a chunk completes, which already carries the last gen
/// tick. It reads that chunk's edits only (edits.rs keeps them per chunk), not
/// the whole world's.
fn replay_edits(s: usize, cx: i32, cz: i32) {
    let dim = unsafe { DIM };
    let (x0, z0) = (cx * CW, cz * CW);
    unsafe {
        // Compare saved edits with the freshly generated chunk before applying
        // them: drop any that already match the terrain, and remember the base
        // block for the rest so editing it back can free the slot.
        crate::EDITS.sync_chunk(dim, cx, cz, |cell, b| {
            crate::bstate::migrate(b) != rget(s, cell as usize)
        });
        crate::EDITS.for_chunk(dim, cx, cz, |lx, ly, lz, b| {
            let b = crate::bstate::migrate(b);
            rset(s, lidx(lx, ly, lz), b);
            crate::redstone::note(x0 + lx as i32, ly as i32, z0 + lz as i32, b);
            if crate::kind_of(b) == crate::TORCH {
                crate::torch_note(x0 + lx as i32, ly as i32, z0 + lz as i32, dim);
            }
        });
    }
}

fn finish_chunk(s: usize, cx: i32, cz: i32) {
    let blk: &mut [u8; CHUNK_VOL] = unsafe { &mut GEN_SCRATCH };
    if unsafe { DIM } == DIM_OVERWORLD && !crate::mode::flat() {
        scatter_ores(blk, cx, cz); // no overworld ores down there
        decorate_columns(cx, cz, 0, CHUNK_AREA);
    }
    if pack_blocks(s, 0, CHUNK_VOL) == usize::MAX {
        return; // no block RAM: stays unloaded (rle::BLK_SHORT counts it)
    }
    publish_chunk(s, cx, cz);
}

/// Synchronous full chunk gen (boot/init only). Streaming uses the amortized
/// recenter + gen_tick path so it never gens a whole chunk in one frame.
fn gen_chunk(s: usize, cx: i32, cz: i32) {
    unsafe {
        if MESH_S == s {
            abort_stream_mesh();
        }
        if MESH_SCRATCH_OWNER == s {
            MESH_SCRATCH_OWNER = usize::MAX;
        }
        // This slot may be recycled from a different chunk -- drop its stale faces.
        if CHUNKS[s].face_slot != NO_SLOT {
            POOL_OWNER[CHUNKS[s].face_slot as usize] = usize::MAX;
            CHUNKS[s].face_slot = NO_SLOT;
        }
        CHUNKS[s].cx = cx;
        CHUNKS[s].cz = cz;
    }
    gen_columns(cx * CW, cz * CW, 0, CHUNK_AREA);
    finish_chunk(s, cx, cz);
}

#[inline(never)]
fn set_dirty(cx: i32, cz: i32) {
    let s = slot(cx, cz);
    unsafe {
        if CHUNKS[s].loaded && CHUNKS[s].cx == cx && CHUNKS[s].cz == cz {
            CHUNKS[s].dirty = true;
        }
    }
}

// --- public block access ---

/// Is the chunk containing this column resident?
///
/// Collision needs to tell "there is nothing here" apart from "we have not
/// generated here yet". `get` answers AIR for both, which is why walking off the
/// edge of the loaded ring dropped you through the floor: the ground under your
/// feet had simply not been generated, read as AIR, and nothing stopped the
/// fall.
pub fn column_loaded(wx: i32, wz: i32) -> bool {
    let cx = floor_div(wx, CW);
    let cz = floor_div(wz, CW);
    let s = slot(cx, cz);
    unsafe { CHUNKS[s].loaded && CHUNKS[s].cx == cx && CHUNKS[s].cz == cz }
}

pub fn get(wx: i32, wy: i32, wz: i32) -> u8 {
    if wy < 0 || wy >= CH {
        return AIR;
    }
    let cx = floor_div(wx, CW);
    let cz = floor_div(wz, CW);
    let s = slot(cx, cz);
    unsafe {
        if CHUNKS[s].loaded && CHUNKS[s].cx == cx && CHUNKS[s].cz == cz {
            let lx = (wx - cx * CW) as usize;
            let lz = (wz - cz * CW) as usize;
            rget(s, lidx(lx, wy as usize, lz))
        } else {
            AIR
        }
    }
}

/// Grass/snow spreading: one pass over the 25 loaded chunk slots takes about a
/// minute (25 * 16,384 / 114 = 3,593 sim ticks at 60 Hz). Every dirt cell is
/// visited once per pass and rolls 5/20 to become grass when any of its six
/// neighbours is grass, or snow when one is snow. Leaves decay on the same pass.
const GRASS_CELLS_PER_TICK: u32 = 114;
const GRASS_SWEEP: u32 = (NCHUNKS * CHUNK_VOL) as u32;
static mut GRASS_CURSOR: u32 = 0;

#[inline(never)]
#[optimize(size)]
fn has_neighbour(wx: i32, wy: i32, wz: i32, kind: u8) -> bool {
    let mut dy = -1;
    while dy <= 1 {
        let mut dz = -1;
        while dz <= 1 {
            let mut dx = -1;
            while dx <= 1 {
                if (dx != 0 || dy != 0 || dz != 0)
                    && get(wx + dx, wy + dy, wz + dz) == kind
                {
                    return true;
                }
                dx += 1;
            }
            dz += 1;
        }
        dy += 1;
    }
    false
}

/// Does a leaf cell still belong to a tree? The trunk (WOOD) sits within two
/// blocks horizontally and a few cells below the canopy. A small scan only
/// runs on the rare decay roll, so it costs next to nothing.
#[inline(never)]
#[optimize(size)]
fn has_wood_nearby(wx: i32, wy: i32, wz: i32) -> bool {
    let mut dy = -5;
    while dy <= 1 {
        let mut dz = -2;
        while dz <= 2 {
            let mut dx = -2;
            while dx <= 2 {
                if get(wx + dx, wy + dy, wz + dz) == WOOD {
                    return true;
                }
                dx += 1;
            }
            dz += 1;
        }
        dy += 1;
    }
    false
}

/// Grass, snow and leaf decay: GRASS_CELLS_PER_TICK cells a tick, in sweep
/// order. A layer with nothing to act on is skipped whole (rle::grass_layer);
/// in the others rle::find_either finds the candidates (DIRT or LEAVES), and
/// each goes through `grass_cell` in the same order and with the same random
/// draws as a cell-by-cell loop. Buried dirt draws nothing and changes nothing.
#[inline(never)]
pub fn grass_tick() {
    unsafe {
        let mut left = GRASS_CELLS_PER_TICK as usize;
        while left > 0 {
            let pos = GRASS_CURSOR as usize;
            let s = pos / CHUNK_VOL;
            let idx = pos % CHUNK_VOL;
            // One layer at a time. GRASS_SWEEP is whole layers, so a layer's
            // end never passes the wrap.
            let rest = CWU * CWU - idx % (CWU * CWU);
            let n = if left < rest { left } else { rest };
            let k = if CHUNKS[s].loaded && rle::grass_layer(s, idx / (CWU * CWU)) {
                rle::find_either(s, idx, n, DIRT, LEAVES)
            } else {
                n
            };
            let step = if k < n { k + 1 } else { n };
            let next = (pos + step) as u32;
            GRASS_CURSOR = if next >= GRASS_SWEEP { 0 } else { next };
            left -= step;
            if k < n {
                grass_cell(s, idx + k);
            }
        }
    }
}

/// One DIRT or LEAVES cell of `grass_tick`.
#[inline(never)]
#[optimize(size)]
fn grass_cell(s: usize, idx: usize) {
    unsafe {
        let cur = rget(s, idx);
        let lx = (idx & 15) as i32;
        let lz = ((idx >> 4) & 15) as i32;
        let ly = (idx >> 8) as i32;
        let wx = CHUNKS[s].cx * CW + lx;
        let wz = CHUNKS[s].cz * CW + lz;
        if cur == LEAVES {
            // Leaves far from any trunk slowly decay once their tree is gone.
            // Never decide that from an unloaded chunk edge: its trunk is
            // there, just not resident, and decaying those leaves used to
            // fill the edit store with AIR edits as chunks streamed by.
            if crate::world_rand() % 20 == 0
                && column_loaded(wx - 2, wz - 2)
                && column_loaded(wx + 2, wz - 2)
                && column_loaded(wx - 2, wz + 2)
                && column_loaded(wx + 2, wz + 2)
                && !has_wood_nearby(wx, ly, wz)
            {
                if crate::record_edit(wx, ly, wz, AIR) {
                    set(wx, ly, wz, AIR);
                    // Decorating leaves drop a sapling 1 in 20 when they
                    // decay, like manually broken leaves (minecraft.wiki/w/Leaves).
                    if crate::world_rand() % 20 == 0 {
                        crate::give_drop(
                            wx * crate::BLOCK + crate::BLOCK / 2,
                            ly * crate::BLOCK + crate::BLOCK / 4,
                            wz * crate::BLOCK + crate::BLOCK / 2,
                            crate::SAPLING,
                            crate::world_rand(),
                        );
                    }
                }
            }
            return;
        }
        // Open ground only: buried dirt under solid blocks should not creep
        // through the terrain, but shade under leaves/overhangs is fine.
        let above = get(wx, ly + 1, wz);
        if above != AIR && !is_cross_plant(above) {
            return;
        }
        let to = if has_neighbour(wx, ly, wz, GRASS) {
            GRASS
        } else if has_neighbour(wx, ly, wz, SNOW) {
            SNOW
        } else {
            AIR
        };
        if to != AIR && crate::world_rand() % 20 < 5 {
            if crate::record_edit(wx, ly, wz, to) {
                set(wx, ly, wz, to);
            }
        }
    }
}

/// Is `hit` true for any block but AIR among the cells `y0..=y1` of one column?
/// It gets each block with its height, top down, off one walk of the column's
/// runs; cells `get` answers AIR for (outside 0..64, chunk not loaded) are AIR.
#[inline(always)]
pub fn column_any(
    at: &mut SlotCache,
    wx: i32,
    wz: i32,
    y0: i32,
    y1: i32,
    mut hit: impl FnMut(u8, i32) -> bool,
) -> bool {
    let s = at.slot(wx, wz);
    if s == NCHUNKS {
        return false;
    }
    let col = (wz & 15) as usize * CWU + (wx & 15) as usize;
    let mut p = rle::col_ptr(s, col);
    let floor = if y0 > 0 { y0 } else { 0 };
    let mut top = CH;
    while top > floor {
        // SAFETY: a resident column's runs add up to CH, so `top` reaches 0
        // before the walk leaves them.
        let (b, lo) = unsafe { (*p, top - *p.add(1) as i32) };
        if b != AIR && lo <= y1 {
            let mut y = if y1 < top - 1 { y1 } else { top - 1 };
            let end = if lo > floor { lo } else { floor };
            while y >= end {
                if hit(b, y) {
                    return true;
                }
                y -= 1;
            }
        }
        top = lo;
        p = unsafe { p.add(2) };
    }
    false
}

/// `get` for the cells `wy0..wy0 + out.len()` of one column, walking the
/// column's runs once instead of once per cell.
pub fn get_span(wx: i32, wy0: i32, wz: i32, out: &mut [u8]) {
    get_span_at(&mut SlotCache::NEW, wx, wy0, wz, out);
}

/// `get_span` for a caller that reads neighbouring columns.
pub fn get_span_at(at: &mut SlotCache, wx: i32, wy0: i32, wz: i32, out: &mut [u8]) {
    let s = at.slot(wx, wz);
    if s == NCHUNKS {
        out.fill(AIR);
        return;
    }
    let col = (wz & 15) as usize * CWU + (wx & 15) as usize;
    rle::col_span(s, col, wy0, out);
}

#[inline(never)]
pub fn set(wx: i32, wy: i32, wz: i32, b: u8) {
    if wy < 0 || wy >= CH {
        return;
    }
    let cx = floor_div(wx, CW);
    let cz = floor_div(wz, CW);
    let s = slot(cx, cz);
    let (old, sky_changed) = unsafe {
        if !(CHUNKS[s].loaded && CHUNKS[s].cx == cx && CHUNKS[s].cz == cz) {
            return;
        }
        let lx = (wx - cx * CW) as usize;
        let lz = (wz - cz * CW) as usize;
        let i = lidx(lx, wy as usize, lz);
        let old = rget(s, i);
        // Does this edit move the column's skylight top? Scan for the current
        // top BEFORE the write (first sky-blocking cell from above, the same
        // test build_sky_column uses). The top rises if a blocking block lands
        // above it, and falls if the top block itself stops blocking. Light in
        // the whole column below then changes, which reaches planes far outside
        // the edit's local rebuild -- the commit uses this to queue a full
        // remesh behind the fast partial one.
        let mut col_top = 0i32;
        let mut y = CHU - 1;
        while y > 0 {
            let cb = rget(s, lidx(lx, y, lz));
            if BCLASS[cb as usize] & CLS_MESH != 0 {
                col_top = y as i32;
                break;
            }
            y -= 1;
        }
        let old_blocks = BCLASS[old as usize] & CLS_MESH != 0;
        let new_blocks = BCLASS[b as usize] & CLS_MESH != 0;
        let sky_changed =
            (new_blocks && wy > col_top) || (old_blocks && !new_blocks && wy == col_top);
        rset(s, i, b);
        if MESH_SCRATCH_OWNER == s {
            MESH_SCRATCH[i] = b;
            col_masks_set(i, b);
            if b != AIR {
                MESH_YHI = MESH_YHI.max(wy as usize);
            }
        }
        if torchlight::active() {
            torchlight::block_changed(wx, wy, wz, old, b);
        }
        (old, sky_changed)
    };
    let lx = wx - cx * CW;
    let lz = wz - cz * CW;
    // A normal block break used to rebuild all ~198 mesh planes and cost about
    // 8.57M cycles (7.5 complete 30fps frame periods). Greedy merging never
    // crosses a plane, so only the planes touching the edited cell can change
    // topology or AO. Rebuild those and copy every unaffected plane from the
    // committed mesh; collision updates immediately and the mesh swaps in
    // atomically after its bounded rebuild.
    queue_mesh_edit(
        s,
        lx as usize,
        wy as usize,
        lz as usize,
        old,
        b,
        sky_changed,
    );
    if lx == 0 {
        set_dirty(cx - 1, cz);
    }
    if lx == CW - 1 {
        set_dirty(cx + 1, cz);
    }
    if lz == 0 {
        set_dirty(cx, cz - 1);
    }
    if lz == CW - 1 {
        set_dirty(cx, cz + 1);
    }
    // Only a torch's light crosses a chunk border (lava, fire and lumistone light their own chunk).
    if crate::kind_of(old) == TORCH || crate::kind_of(b) == TORCH {
        light_dirty_neighbours(cx, cz, lx, lz);
    }
}

/// A torch came or went at chunk-local (lx, lz): remesh each neighbouring chunk its light reaches
/// into (the edited chunk itself is remeshed by the edit).
#[inline(never)]
fn light_dirty_neighbours(cx: i32, cz: i32, lx: i32, lz: i32) {
    let reach = light::TORCH_REACH[light::TIERS - 1];
    // The chunks on each axis the reach crosses into: below 0, none, above 15.
    let (x0, x1) = (-((lx < reach) as i32), (lx > CW - 1 - reach) as i32);
    let (z0, z1) = (-((lz < reach) as i32), (lz > CW - 1 - reach) as i32);
    let mut dz = z0;
    while dz <= z1 {
        let mut dx = x0;
        while dx <= x1 {
            if (dx != 0 || dz != 0)
                && light::reaches_chunk(lx - dx * CW, lz - dz * CW, &light::TORCH_REACH)
            {
                set_dirty(cx + dx, cz + dz);
            }
            dx += 1;
        }
        dz += 1;
    }
}

fn remesh(cx: i32, cz: i32) {
    let s = slot(cx, cz);
    unsafe {
        if CHUNKS[s].loaded && CHUNKS[s].cx == cx && CHUNKS[s].cz == cz {
            if in_render_range(s) {
                mesh_chunk(s);
            } else {
                CHUNKS[s].dirty = true;
            }
        }
    }
}

// ---- Explosions ----------------------------------------------------------------
//
// Java's explosion (minecraft.wiki/w/Explosion), rules in blast.rs: 1,352 rays
// from the centre, each with a strength that blast resistance and distance wear
// down, every block a ray still has strength in breaks. A blast is a job, worked
// a little each frame so it is never a hitch: a queue of up to BLAST_Q centres,
// one worked at a time. The job copies the blocks around its centre (a
// snapshot, so every ray reads the world as it stood when the blast began, as
// Java's do), casts rays into a bit set of the cells to break, then breaks them a
// column at a time, each as far as the frame has spare time (slack.rs), then
// marks the chunks dirty so the remesh streams in. TNT the blast reaches is primed with Java's
// 10 to 29 game tick fuse instead of vanishing.
const BLAST_Q: usize = 8;
/// Rays cast between looks at the clock (about 12,000 cycles).
const BLAST_RAY_BATCH: u32 = 8;
/// Snapshot columns read between looks at the clock.
const BLAST_SNAP_BATCH: usize = 24;
/// Sim ticks the last step waits for a player-edit mesh to commit.
const BLAST_APPLY_WAIT: u16 = 120;

#[derive(Copy, Clone)]
struct BlastJob {
    cx: i32, // the centre's cell
    cy: i32,
    cz: i32,
    fx: i32, // where it sits in that cell, Q16 a block
    fy: i32,
    fz: i32,
    power: i32,
    seed: u32,
    /// Within the player's render range: the crater is on screen soon, so its
    /// work is urgent (slack.rs).
    near: bool,
}

const NO_BLAST: BlastJob = BlastJob {
    cx: 0,
    cy: 0,
    cz: 0,
    fx: 0,
    fy: 0,
    fz: 0,
    power: 0,
    seed: 0,
    near: false,
};
static mut BQ: [BlastJob; BLAST_Q] = [NO_BLAST; BLAST_Q];
static mut BQ_HEAD: usize = 0;
static mut BQ_LEN: usize = 0;
static mut BJ: BlastJob = NO_BLAST;
static mut BJ_LIVE: bool = false;
/// Completed block blast jobs in this world, including jobs with no breakable
/// cells. Reset with the queue on load or dimension travel.
static mut BLAST_DONE: u32 = 0;
/// The next column of the snapshot to read, 0..SIDE^2.
static mut BJ_SNAP: usize = 0;
/// The next ray to cast, 0..RAYS.
static mut BJ_K: u32 = 0;
/// The next cube column to break, 0..SIDE^2.
static mut BJ_COL: usize = 0;
static mut BJ_WAIT: u16 = 0;
/// The cells either side of the centre this blast can reach (blast::reach_of),
/// the most steps one of its rays takes, and the heights at which anything but
/// air stands within that reach (blast::column_layers, ORed over the snapshot).
/// A ray that stays in heights of air only marks nothing and is not walked.
static mut BJ_RC: i32 = 0;
static mut BJ_STEPS: i32 = 0;
static mut BJ_LAYERS: u32 = 0;
/// Cells broken so far (the hash that picks which drop), and the box of
/// columns touched, for the remesh.
static mut BJ_N: u32 = 0;
static mut BJ_LO: (i32, i32) = (0, 0);
static mut BJ_HI: (i32, i32) = (0, 0);
static mut BJ_LOG: bool = false;
/// Cells blasts have broken, cumulative (the TNT lab's words).
#[cfg(feature = "fire-lab")]
static mut LAB_BROKEN: u32 = 0;
static mut BCUBE: crate::blast::Cube = crate::blast::Cube::new();
/// The blocks around the centre, as they were when the blast began: a ray
/// reads this, a byte a cell, not the world, which costs a run walk a block.
static mut BSNAP: [u8; crate::blast::CELLS] = [AIR; crate::blast::CELLS];
/// Blast resistance in hundredths by block id, NO_BLOCK for air, built once.
static mut BRES: [i32; 256] = [0; 256];
static mut BRES_READY: bool = false;
/// Stands for the cells below the world's floor in the snapshot: nothing
/// breaks them.
const SNAP_FLOOR: u8 = 255;

/// Queue a blast of `power` at a point in world units. False when the queue is
/// full (a chain reaction deeper than eight pending blasts).
pub fn explode(x: i32, y: i32, z: i32, power: i32, seed: u32) -> bool {
    if power <= 0 || power > crate::blast::MAX_POWER {
        return false;
    }
    unsafe {
        if BQ_LEN >= BLAST_Q {
            return false;
        }
        let (cx, cy, cz) = (
            floor_div(x, BLOCK),
            floor_div(y, BLOCK),
            floor_div(z, BLOCK),
        );
        // 64 world units to the block: Q16 is 1,024 a unit.
        let i = (BQ_HEAD + BQ_LEN) % BLAST_Q;
        BQ[i] = BlastJob {
            cx,
            cy,
            cz,
            fx: (x - cx * BLOCK) << 10,
            fy: (y - cy * BLOCK) << 10,
            fz: (z - cz * BLOCK) << 10,
            power,
            seed,
            near: (floor_div(cx, CW) - PLAYER_CX)
                .abs()
                .max((floor_div(cz, CW) - PLAYER_CZ).abs())
                <= RENDER_R,
        };
        BQ_LEN += 1;
    }
    true
}

/// Drop every queued blast (a new world, a load, a teleport).
pub fn blast_reset() {
    unsafe {
        BQ_HEAD = 0;
        BQ_LEN = 0;
        BJ_LIVE = false;
        BLAST_DONE = 0;
        BLAST_REMESH = 0;
        BLAST_REMESH_AGE = 0;
        RUN_LEN = 0;
        RUN_LAST = 0;
        BURST_TICK = 0;
    }
}

/// Build the resistance table, the first time.
fn blast_res_table() {
    unsafe {
        if BRES_READY {
            return;
        }
        let mut b = 0;
        while b < 256 {
            BRES[b] = if b == AIR as usize {
                crate::blast::NO_BLOCK
            } else if b == SNAP_FLOOR as usize {
                1_000_000
            } else {
                crate::blast_resistance100(b as u8)
            };
            b += 1;
        }
        BRES_READY = true;
    }
}

/// Copy the next `count` columns of the blocks around the centre into BSNAP,
/// a column run walk each (529 of them in all, the ones inside the blast's
/// reach: no ray goes farther, so the rest are never read).
#[inline(never)]
#[optimize(size)]
fn blast_snapshot(job: &BlastJob, count: usize) {
    unsafe {
        let r = crate::blast::REACH_CELLS;
        let side = crate::blast::SIDE;
        let snap = &mut *(&raw mut BSNAP);
        let end = (BJ_SNAP + count).min(side * side);
        while BJ_SNAP < end {
            let col = BJ_SNAP;
            BJ_SNAP += 1;
            let (dz, dx) = ((col / side) as i32 - r, (col % side) as i32 - r);
            if dz.abs() > BJ_RC || dx.abs() > BJ_RC {
                continue;
            }
            let base = col * side;
            get_span(
                job.cx + dx,
                job.cy - r,
                job.cz + dz,
                &mut snap[base..base + side],
            );
            // Below the world's floor nothing breaks.
            let mut dy = -r;
            while dy < 1 - job.cy && dy <= r {
                snap[base + (dy + r) as usize] = SNAP_FLOOR;
                dy += 1;
            }
            BJ_LAYERS |= crate::blast::column_layers(&snap[base..base + side]);
        }
    }
}

/// One sim tick of the blast job: as much of it as the frame has time for
/// (slack.rs; the first unit of a frame always runs). A job is a snapshot of
/// the blocks around its centre, the rays, then breaking the cells they
/// reached a column at a time. A phase that finishes with time left hands over
/// to the next in the same call, and so does a finished blast to the next
/// queued one. Call it on the first tick of a frame; a catch-up frame's other
/// ticks have nothing to add.
#[inline(never)]
#[optimize(size)]
pub fn blast_tick() {
    unsafe {
        loop {
            if !BJ_LIVE {
                if BQ_LEN == 0 {
                    return;
                }
                BJ = BQ[BQ_HEAD];
                BQ_HEAD = (BQ_HEAD + 1) % BLAST_Q;
                BQ_LEN -= 1;
                BJ_LIVE = true;
                BJ_SNAP = 0;
                BJ_K = 0;
                BJ_COL = 0;
                BJ_WAIT = 0;
                BJ_N = 0;
                BJ_RC = crate::blast::reach_of(BJ.power);
                BJ_STEPS = crate::blast::max_steps(BJ.power);
                BJ_LAYERS = 0;
                BJ_LO = (i32::MAX, i32::MAX);
                BJ_HI = (i32::MIN, i32::MIN);
                BJ_LOG = false;
                (*(&raw mut BCUBE)).clear();
                blast_res_table();
            }
            let job = BJ;
            let side = crate::blast::SIDE;
            if BJ_SNAP < side * side {
                crate::telemetry::stage_begin(37);
                while BJ_SNAP < side * side && crate::slack::room() {
                    blast_snapshot(&job, BLAST_SNAP_BATCH);
                }
                crate::telemetry::stage_end(37);
                if BJ_SNAP < side * side {
                    return;
                }
            }
            if BJ_K < crate::blast::RAYS {
                let mut scene = crate::blast::Scene {
                    snap: &*(&raw const BSNAP),
                    res: &*(&raw const BRES),
                    cube: &mut *(&raw mut BCUBE),
                };
                crate::telemetry::stage_begin(36);
                while BJ_K < crate::blast::RAYS && crate::slack::room() {
                    let mut cast = 0;
                    while BJ_K < crate::blast::RAYS && cast < BLAST_RAY_BATCH {
                        let d = &crate::blast::RAY_DIRS[BJ_K as usize];
                        BJ_K += 1;
                        if crate::blast::band_is_air(BJ_LAYERS, job.fy, d.sy as i32, BJ_STEPS) {
                            continue;
                        }
                        cast += 1;
                        crate::blast::trace(
                            &mut scene,
                            (job.fx, job.fy, job.fz),
                            (d.sx as i32, d.sy as i32, d.sz as i32),
                            crate::blast::ray_power(job.power, job.seed, d.k as u32),
                        );
                    }
                }
                crate::telemetry::stage_end(36);
                if BJ_K < crate::blast::RAYS {
                    return;
                }
                // Log the holes only if all of them fit with room to spare: a
                // partly logged crater would come back half filled on a
                // reload, and a full log loses the player's own building.
                BJ_LOG = crate::edit_room() >= (*(&raw const BCUBE)).count() as usize + 128;
                if !BJ_LOG {
                    crate::edit_full_toast();
                }
            }
            crate::telemetry::stage_begin(38);
            let more = blast_break(&job);
            crate::telemetry::stage_end(38);
            if more {
                return;
            }
            // Every column is broken. A player-edit mesh in flight snapshots its
            // chunk and would clear the dirty flag we set, so wait for it
            // (briefly) before marking the chunks. Demo recording/playback have
            // deterministic streaming, so finish on the same frame in both.
            if !crate::demo_run::input_semantic()
                && edit_backlog()
                && BJ_WAIT < BLAST_APPLY_WAIT
            {
                BJ_WAIT += 1;
                return;
            }
            blast_finish();
            BLAST_DONE = BLAST_DONE.wrapping_add(1);
            // A run of blasts: each within RUN_GAP ticks of the last.
            let now = crate::SIM_TICK;
            if now.wrapping_sub(RUN_LAST) > RUN_GAP {
                RUN_LEN = 0;
            }
            RUN_LEN = RUN_LEN.saturating_add(1);
            RUN_LAST = now;
            BJ_LIVE = false;
            // The next queued blast goes on in this frame if it has time left.
            if BQ_LEN == 0 || !crate::slack::room() {
                return;
            }
        }
    }
}

/// Blasts finished in the current run (each within `RUN_GAP` sim ticks, 3 s, of
/// the one before), and when the last one finished.
static mut RUN_LEN: u32 = 0;
static mut RUN_LAST: u32 = 0;
const RUN_GAP: u32 = 180;
/// A run this long is a chain: its craters are worth meshing quickly once the
/// last blast is done (slack.rs counts the chunks waiting as backlog).
const CHAIN_RUN: u32 = 4;

/// Chunks of a chain's craters the player can see that wait for their mesh;
/// 0 when the blasts were not a chain.
pub fn chain_remesh_waiting() -> u32 {
    unsafe {
        if RUN_LEN >= CHAIN_RUN && crate::SIM_TICK.wrapping_sub(RUN_LAST) <= RUN_GAP {
            blast_remesh_view().count_ones()
        } else {
            0
        }
    }
}

/// A blast near the player is queued or being worked, or its chunks have not
/// been meshed yet: the frame spends its urgent share on it (slack.rs).
pub fn blast_busy() -> bool {
    unsafe {
        if blast_remesh_urgent(true) || (BJ_LIVE && BJ.near) {
            return true;
        }
        let mut i = 0;
        while i < BQ_LEN {
            if BQ[(BQ_HEAD + i) % BLAST_Q].near {
                return true;
            }
            i += 1;
        }
        false
    }
}

/// Break the next few columns of the cube. Fluids beside a hole are woken, TNT
/// is primed, containers lose their contents, a quarter of the blocks (1 /
/// power) drop themselves, and the holes are logged as edits. A column is
/// written once, whatever it loses (`rset_mask`), where a cell at a time cost
/// two to eight million cycles a blast. True while columns remain.
fn blast_break(job: &BlastJob) -> bool {
    let cube = unsafe { &*(&raw const BCUBE) };
    let r = crate::blast::REACH_CELLS;
    let side = crate::blast::SIDE;
    unsafe {
        while BJ_COL < side * side {
            let col = BJ_COL;
            let mask = cube.column_mask(col);
            if mask != 0 {
                if !crate::slack::room() {
                    break;
                }
                let (dz, dx) = ((col / side) as i32 - r, (col % side) as i32 - r);
                blast_column(job, job.cx + dx, job.cz + dz, mask);
            }
            BJ_COL += 1;
        }
        BJ_COL < side * side
    }
}

/// Break the cells of one column named by `mask` (bit k is height cy - 11 +
/// k).
fn blast_column(job: &BlastJob, x: i32, z: i32, mask: u32) {
    let r = crate::blast::REACH_CELLS;
    let y0 = job.cy - r;
    let mut col = [AIR; crate::blast::SIDE];
    get_span(x, y0, z, &mut col);
    let mut clear = 0u32;
    let mut m = mask;
    while m != 0 {
        let k = m.trailing_zeros() as usize;
        m &= m - 1;
        let y = y0 + k as i32;
        if y < 1 || y >= CH {
            continue;
        }
        let b = col[k];
        if b == AIR {
            continue;
        }
        let n = unsafe { BJ_N + 1 };
        if b == crate::TNT
            && !crate::tnt::spawn(
                x,
                y,
                z,
                crate::units::java_ticks(crate::blast::chain_fuse_ticks(job.seed, n)),
            )
        {
            // Keep this TNT block in the world. Holding this blast job here
            // would deadlock a full blast queue and full TNT pool: neither
            // could drain while this column waited for a slot.
            continue;
        }
        unsafe { BJ_N = n };
        clear |= 1 << k;
        if unsafe { BJ_LOG } {
            crate::record_edit(x, y, z, AIR);
        }
        if b == crate::TNT {
            // The blast lights TNT instead of breaking it, with a short fuse.
            continue;
        }
        if b == crate::CHEST {
            crate::chest_remove(x, y, z);
        } else if b == crate::FURNACE {
            crate::furn_remove(x, y, z);
        }
        if crate::blast::drops(job.seed, n, job.power) {
            crate::spawn_drop(
                x * BLOCK + BLOCK / 2,
                y * BLOCK + BLOCK / 4,
                z * BLOCK + BLOCK / 2,
                b,
                job.seed ^ n,
            );
        }
        // Water or lava beside the hole runs in. The cells above and below
        // are in the column read; the four sides are looked up only for a
        // hole that touches a fluid at all (a cheap test first).
        let fluid_above_below =
            (k > 0 && is_fluid(col[k - 1])) || (k + 1 < crate::blast::SIDE && is_fluid(col[k + 1]));
        if is_fluid(b)
            || fluid_above_below
            || is_fluid(get(x + 1, y, z))
            || is_fluid(get(x - 1, y, z))
            || is_fluid(get(x, y, z + 1))
            || is_fluid(get(x, y, z - 1))
        {
            wake_fluid(x, y, z);
        }
    }
    if clear == 0 {
        return;
    }
    #[cfg(feature = "fire-lab")]
    unsafe {
        LAB_BROKEN += clear.count_ones();
    }
    // Chunk-local column and the height mask (the chunk is the world's full
    // height, so a cell's height is its y).
    let (cx, cz) = (floor_div(x, CW), floor_div(z, CW));
    let s = slot(cx, cz);
    unsafe {
        if !(CHUNKS[s].loaded && CHUNKS[s].cx == cx && CHUNKS[s].cz == cz) {
            return;
        }
        let (lx, lz) = ((x - cx * CW) as usize, (z - cz * CW) as usize);
        let ymask = if y0 >= 0 {
            // psx-numeric-allow-next-line: 64-row mesher bit set; Mask64 has no variable shift
            (clear as u64) << y0
        } else {
            // psx-numeric-allow-next-line: 64-row mesher bit set; Mask64 has no variable shift
            (clear as u64) >> (-y0)
        };
        // The scratch keeps up when it holds this chunk's blocks. A mesh in
        // flight for another chunk is decoding into it (or already holds that
        // chunk), so it is left alone.
        if rle::rset_mask(s, lz * CWU + lx, ymask, AIR)
            && MESH_SCRATCH_OWNER == s
            && (MESH_S == usize::MAX || MESH_S == s)
        {
            let mut mm = ymask;
            while mm != 0 {
                let y = mm.trailing_zeros() as usize;
                mm &= mm - 1;
                let i = lidx(lx, y, lz);
                MESH_SCRATCH[i] = AIR;
                col_masks_set(i, AIR);
            }
        }
        BJ_LO = (BJ_LO.0.min(x), BJ_LO.1.min(z));
        BJ_HI = (BJ_HI.0.max(x), BJ_HI.1.max(z));
        if torchlight::active() {
            let (lo, hi) = (clear.trailing_zeros() as i32, 31 - clear.leading_zeros() as i32);
            torchlight::column_changed(x, z, y0 + lo, y0 + hi);
        }
    }
}

/// The chunks a blast has marked for a remesh and not yet seen meshed, a bit
/// per chunk slot. The remesh of these is what the player is waiting to see.
static mut BLAST_REMESH: u32 = 0;

/// Frames the marked chunks have waited (a chunk that cannot be meshed must
/// not hold the urgent share for good).
static mut BLAST_REMESH_AGE: u16 = 0;
/// The frames after which unmeshed chunks stop being urgent: 10 s at 30 fps.
const BLAST_REMESH_GIVE_UP: u16 = 300;
/// The camera, for the chunks of a crater the player can see.
static mut VIEW: (i32, i32, i32, i32) = (0, 0, 0, 4096);
/// While a mesh burst runs, the only chunks it may claim (a bit per slot).
static mut CLAIM_ONLY: u32 = 0;

/// Note where the camera is and which way it faces (world units, Q12 sine and
/// cosine of the yaw), once a frame before the streaming.
pub fn set_view(x: i32, z: i32, sy: i32, cy: i32) {
    unsafe { VIEW = (x, z, sy, cy) };
}

/// Could any of chunk (cx, cz) be on screen? The test the renderer applies to
/// a chunk before it walks its faces: in front of the camera or within a chunk
/// behind it, inside the draw distance, and not wholly past the side of the
/// view cone.
fn chunk_in_view(cx: i32, cz: i32) -> bool {
    let (vx, vz, sy, cy) = unsafe { VIEW };
    let chunk_r = 12 * BLOCK;
    let dx = (cx * CW + CW / 2) * BLOCK - vx;
    let dz = (cz * CW + CW / 2) * BLOCK - vz;
    let zc = (dx * sy + dz * cy) >> 12;
    let xc = (dx * cy - dz * sy) >> 12;
    zc >= -chunk_r
        && zc - chunk_r <= crate::FAR_Z
        && (zc <= 0 || (xc.abs() - chunk_r) <= zc * crate::proj_cx() as i32 / crate::PROJ_H)
}

/// The marked chunks the player can see and that still wait for a new mesh,
/// a bit per slot. Drops the marks of chunks that are meshed, or outside the
/// render range (they mesh when they return).
fn blast_remesh_view() -> u32 {
    let mut seen = 0;
    unsafe {
        let mut bits = BLAST_REMESH;
        while bits != 0 {
            let s = bits.trailing_zeros() as usize;
            bits &= bits - 1;
            if !(CHUNKS[s].loaded && in_render_range(s) && (CHUNKS[s].dirty || MESH_S == s)) {
                BLAST_REMESH &= !(1 << s);
            } else if chunk_in_view(CHUNKS[s].cx, CHUNKS[s].cz) {
                seen |= 1 << s;
            }
        }
    }
    seen
}

/// Does a crater the player can see wait for its mesh? `frame` counts the
/// look as a frame's, so that a chunk which cannot be meshed stops being
/// urgent after a while.
pub fn blast_remesh_urgent(frame: bool) -> bool {
    unsafe {
        if blast_remesh_view() == 0 {
            BLAST_REMESH_AGE = 0;
            return false;
        }
        if frame {
            BLAST_REMESH_AGE += 1;
            if BLAST_REMESH_AGE > BLAST_REMESH_GIVE_UP {
                BLAST_REMESH = 0;
                BLAST_REMESH_AGE = 0;
                return false;
            }
        }
        true
    }
}

/// The burst may claim only the craters in view; the rest of the marked
/// chunks mesh at the ordinary pace.
pub fn blast_remesh_begin() {
    unsafe { CLAIM_ONLY = blast_remesh_view() };
}

pub fn blast_remesh_end() {
    unsafe { CLAIM_ONLY = 0 };
}

/// The sim tick the last mesh burst began.
static mut BURST_TICK: u32 = 0;
/// How long a chain of blasts waits between mesh bursts, sim ticks (1 s): each
/// blast of a cluster dirties the same few chunks, and meshing them after
/// every one costs more than the blasts do.
const BURST_HOLD: u32 = 60;

/// May the marked chunks be meshed in a burst now? Yes when no blast is left
/// to work (its craters are all there is to show), and otherwise once a
/// second so a long chain shows its craters growing.
pub fn blast_remesh_due() -> bool {
    unsafe {
        let now = crate::SIM_TICK;
        if (!BJ_LIVE && BQ_LEN == 0 && crate::tnt::pending_count() == 0)
            || now.wrapping_sub(BURST_TICK) >= BURST_HOLD
        {
            BURST_TICK = now;
            return true;
        }
        false
    }
}

/// The last step of a blast: mark the chunks around the broken columns for a
/// remesh, which streams in over the next frames.
fn blast_finish() {
    unsafe {
        if BJ_LO.0 == i32::MAX {
            return;
        }
        // A chunk's mesh reads one cell into its neighbours (faces and AO), so
        // the chunks around the broken columns' box, one cell out, are redone.
        let (c0x, c1x) = (floor_div(BJ_LO.0 - 1, CW), floor_div(BJ_HI.0 + 1, CW));
        let (c0z, c1z) = (floor_div(BJ_LO.1 - 1, CW), floor_div(BJ_HI.1 + 1, CW));
        // A mesh in flight for one of these chunks is stale: start it over. One
        // for any other chunk goes on (a chain of blasts would otherwise
        // restart the mesh at every blast and never finish one).
        if MESH_S != usize::MAX {
            let (mx, mz) = (CHUNKS[MESH_S].cx, CHUNKS[MESH_S].cz);
            if mx >= c0x && mx <= c1x && mz >= c0z && mz <= c1z {
                abort_stream_mesh();
            }
        }
        let mut cz = c0z;
        while cz <= c1z {
            let mut cx = c0x;
            while cx <= c1x {
                set_dirty(cx, cz);
                let s = slot(cx, cz);
                if CHUNKS[s].loaded && CHUNKS[s].cx == cx && CHUNKS[s].cz == cz {
                    BLAST_REMESH |= 1 << s;
                }
                cx += 1;
            }
            cz += 1;
        }
    }
}

#[inline]
fn is_fluid(b: u8) -> bool {
    is_water(b) || is_lava(b)
}

// ---- Flowing water --------------------------------------------------------
//
// Java's rules, with Java's storage: a source is level 0, and each block a flow
// travels away from it costs one level until it runs out at 7. Water falls
// first and only spreads sideways when it cannot; a flow with nothing feeding
// it (no water above, no lower-level neighbour) dries up.
//
// It lives here rather than in main.rs because it MUST batch. `set` remeshes
// the chunk synchronously, so running a fluid through it would remesh a chunk
// per block placed and hitch for a second per bucket. This raw-sets, tracks the
// world rectangle it touched, and remeshes that once per tick -- the same trick
// `blast` uses.
//
// Nothing schedules itself: updates come only from player edits (`wake_fluid`)
// and from cells a flow just changed. That is also how Java behaves, and it is
// what keeps generated oceans inert -- otherwise every shoreline in the world
// would start draining into the nearest cave on the first frame.
const FLUID_Q: usize = 256;
static mut FQ_X: [i32; FLUID_Q] = [0; FLUID_Q];
static mut FQ_Y: [i32; FLUID_Q] = [0; FLUID_Q];
static mut FQ_Z: [i32; FLUID_Q] = [0; FLUID_Q];
static mut FQ_HEAD: usize = 0;
static mut FQ_LEN: usize = 0;
static mut FLUID_PHASE: u32 = 0;
/// Cells evaluated per fluid tick. Each one can set up to 4 blocks, so this is
/// also the frame's remesh footprint.
const FLUID_BUDGET: usize = 6;

fn fq_push(x: i32, y: i32, z: i32) {
    unsafe {
        if FQ_LEN >= FLUID_Q {
            return; // full: drop it. The flow stalls rather than the frame.
        }
        let i = (FQ_HEAD + FQ_LEN) % FLUID_Q;
        FQ_X[i] = x;
        FQ_Y[i] = y;
        FQ_Z[i] = z;
        FQ_LEN += 1;
    }
}

/// Schedule a cell and its six neighbours. Call after any player edit: placing
/// water, scooping it, or breaking the block that was holding it back.
pub fn wake_fluid(x: i32, y: i32, z: i32) {
    // A full flow queue can drop the neighbouring update. Check ignition at
    // the edit itself so lava placed beside TNT, or TNT placed beside lava,
    // does not wait for old flow work to drain.
    let b = get(x, y, z);
    if is_lava(b) {
        try_ignite(x + 1, y, z);
        try_ignite(x - 1, y, z);
        try_ignite(x, y + 1, z);
        try_ignite(x, y - 1, z);
        try_ignite(x, y, z + 1);
        try_ignite(x, y, z - 1);
    } else if is_flammable(b) {
        try_ignite(x, y, z);
    }
    fq_push(x, y, z);
    fq_push(x + 1, y, z);
    fq_push(x - 1, y, z);
    fq_push(x, y + 1, z);
    fq_push(x, y - 1, z);
    fq_push(x, y, z + 1);
    fq_push(x, y, z - 1);
}

/// Water washes these away rather than flowing around them (Java drops them as
/// items; we just delete them).
fn fluid_replaceable(b: u8) -> bool {
    b == AIR || is_cross_plant(b)
}

/// The lowest level among the four horizontal neighbours, i.e. how close the
/// nearest source is. `WATER_MAX_RUN + 1` means none of them is water.
fn lowest_neighbour_level(x: i32, y: i32, z: i32) -> u8 {
    let mut best = WATER_MAX_RUN + 1;
    let mut k = 0;
    while k < 4 {
        let (dx, dz) = [(1, 0), (-1, 0), (0, 1), (0, -1)][k];
        let l = water_level(get(x + dx, y, z + dz));
        if l < best {
            best = l;
        }
        k += 1;
    }
    best
}

/// How many of the four horizontal neighbours are full source blocks.
fn source_neighbours(x: i32, y: i32, z: i32) -> u8 {
    let mut n = 0;
    let mut k = 0;
    while k < 4 {
        let (dx, dz) = [(1, 0), (-1, 0), (0, 1), (0, -1)][k];
        if get(x + dx, y, z + dz) == WATER {
            n += 1;
        }
        k += 1;
    }
    n
}

/// The chunks changed this tick. Tracked as a deduped list rather than a
/// bounding rectangle: `remesh` re-meshes synchronously, so a rect plus the
/// customary one-chunk ring would pay NINE chunk remeshes per fluid tick where
/// placing a single block pays one, and flowing water would hitch harder than
/// anything else in the game.
const TOUCH_CAP: usize = 16;
struct Touched {
    n: usize,
    cx: [i32; TOUCH_CAP],
    cz: [i32; TOUCH_CAP],
}

impl Touched {
    fn mark(&mut self, cx: i32, cz: i32) {
        let mut i = 0;
        while i < self.n {
            if self.cx[i] == cx && self.cz[i] == cz {
                return;
            }
            i += 1;
        }
        if self.n < TOUCH_CAP {
            self.cx[self.n] = cx;
            self.cz[self.n] = cz;
            self.n += 1;
        }
        // Over capacity: that chunk keeps a stale mesh until the next edit
        // touches it. Cannot happen at the current budget (6 cells, each
        // setting at most 4 blocks, all on one flow front), and a missing
        // remesh is a cosmetic lag rather than a wrong world.
    }
}

fn fluid_put(_t: &mut Touched, x: i32, y: i32, z: i32, b: u8) {
    // Through `set`, the bounded partial rebuild a player edit gets: only the
    // planes touching the cell are re-meshed and the rest are copied from the
    // committed mesh. The whole-chunk remesh this used to queue per chunk per
    // fluid step cost ~8.6M cycles (see `set`), so a spreading flow held the
    // frame rate at 5 fps. `set` also dirties a neighbour chunk when the cell
    // sits on a border.
    set(x, y, z, b);
    // Only the cell that CHANGED wakes its neighbours; scheduling the whole
    // evaluated cell's surroundings every step floods the queue.
    wake_fluid(x, y, z);
}

fn fluid_step(t: &mut Touched, x: i32, y: i32, z: i32) {
    if y <= 0 || y >= CH {
        return;
    }
    let b = get(x, y, z);
    if is_water(b) {
        water_step(t, x, y, z, water_level(b));
    } else if is_lava(b) {
        lava_step(t, x, y, z, lava_level(b));
    }
}

fn water_step(t: &mut Touched, x: i32, y: i32, z: i32, level: u8) {
    if level > 0 {
        // Java: a flow with two or more SOURCE neighbours becomes a source
        // itself. That single rule is what makes a 2x2 hole an infinite water
        // supply, and it cannot run away -- a channel fed by one source never
        // has two source neighbours.
        if source_neighbours(x, y, z) >= 2 && !fluid_replaceable(get(x, y - 1, z)) {
            fluid_put(t, x, y, z, WATER);
            return;
        }
        // Flowing water needs a supply: water directly above, or a horizontal
        // neighbour nearer the source than it is.
        let fed = is_water(get(x, y + 1, z)) || lowest_neighbour_level(x, y, z) < level;
        if !fed {
            fluid_put(t, x, y, z, AIR);
            return;
        }
    }
    // Down first, and at full strength: a waterfall reaches the floor and only
    // then spreads out, which is what makes Java's fluids read as falling.
    let below = get(x, y - 1, z);
    if fluid_replaceable(below) {
        fluid_put(t, x, y - 1, z, water_of_level(1));
        return;
    }
    if is_lava(below) {
        let made = if below == LAVA { OBSIDIAN } else { COBBLE };
        fluid_put(t, x, y - 1, z, made);
        return;
    }
    if is_water(below) {
        return; // pooling, not spreading
    }
    let next = level + 1;
    if next > WATER_MAX_RUN {
        return; // out of reach of the source
    }
    let mut k = 0;
    while k < 4 {
        let (dx, dz) = [(1, 0), (-1, 0), (0, 1), (0, -1)][k];
        let (nx, nz) = (x + dx, z + dz);
        let nb = get(nx, y, nz);
        if is_lava(nb) {
            // Java: a lava SOURCE becomes obsidian, flowing lava becomes cobble.
            let made = if nb == LAVA { OBSIDIAN } else { COBBLE };
            fluid_put(t, nx, y, nz, made);
        } else {
            let nl = water_level(nb);
            if fluid_replaceable(nb) || (nl <= WATER_MAX_RUN && nl > next) {
                // Only air/plants or a weaker water flow can be fed; never a
                // solid block (water_level returns MAX+1 for those).
                fluid_put(t, nx, y, nz, water_of_level(next));
            }
        }
        k += 1;
    }
}

/// Same shape as `water_step`, three differences: the run is 3 blocks not 7,
/// there is no infinite-source rule (two lava sources never make a third), and
/// water in the path wins -- lava flowing into water becomes stone.
fn lava_step(t: &mut Touched, x: i32, y: i32, z: i32, level: u8) {
    if level > 0 {
        let fed = is_lava(get(x, y + 1, z)) || lowest_lava_level(x, y, z) < level;
        if !fed {
            fluid_put(t, x, y, z, AIR);
            return;
        }
    }
    let below = get(x, y - 1, z);
    if fluid_replaceable(below) {
        fluid_put(t, x, y - 1, z, lava_of_level(1));
        return;
    }
    if is_water(below) {
        fluid_put(t, x, y - 1, z, STONE); // Java: lava onto water makes stone
        return;
    }
    if is_lava(below) {
        return;
    }
    let next = level + 1;
    if next > LAVA_MAX_RUN {
        return;
    }
    let mut k = 0;
    while k < 4 {
        let (dx, dz) = [(1, 0), (-1, 0), (0, 1), (0, -1)][k];
        let (nx, nz) = (x + dx, z + dz);
        let nb = get(nx, y, nz);
        if is_water(nb) {
            fluid_put(t, nx, y, nz, COBBLE);
        } else {
            let nl = lava_level(nb);
            if fluid_replaceable(nb) || (nl <= LAVA_MAX_RUN && nl > next) {
                fluid_put(t, nx, y, nz, lava_of_level(next));
            }
        }
        k += 1;
    }
}

fn lowest_lava_level(x: i32, y: i32, z: i32) -> u8 {
    let mut best = LAVA_MAX_RUN + 1;
    let mut k = 0;
    while k < 4 {
        let (dx, dz) = [(1, 0), (-1, 0), (0, 1), (0, -1)][k];
        let l = lava_level(get(x + dx, y, z + dz));
        if l < best {
            best = l;
        }
        k += 1;
    }
    best
}

/// Advance the fluid queue by one budget's worth. Call on an interval, not
/// every frame.
///
/// inline(never) is load-bearing: the gameplay loop is one enormous function
/// and inlining this into it pushes a conditional branch past MIPS's +/-128KB
/// PC16 range, which fails at link time ("out of range PC16 fixup"). It runs
/// a few times a second (main's FLUID_PERIOD), so the call ABI is free.
#[inline(never)]
#[optimize(size)]
pub fn fluid_tick() {
    // Java runs lava six times slower than water in the overworld and three
    // times slower in the Nether. Rather than a second queue, lava cells only
    // step on their turn and get put back otherwise -- capped, so a queue full
    // of lava cannot spin.
    // Lava every 6th step (Java's 30 game ticks) in the overworld, every 2nd
    // (the Nether's 10) in the Inferno (minecraft.wiki/w/Lava).
    let lava_every = if unsafe { DIM } == DIM_INFERNO { 2 } else { 6 };
    let lava_turn = unsafe { FLUID_PHASE % lava_every == 0 };
    unsafe { FLUID_PHASE = FLUID_PHASE.wrapping_add(1) };
    let mut t = Touched {
        n: 0,
        cx: [0; TOUCH_CAP],
        cz: [0; TOUCH_CAP],
    };
    let mut n = 0usize;
    let mut deferred = 0usize;
    while n < FLUID_BUDGET {
        let have = unsafe { FQ_LEN } > 0;
        if !have {
            break;
        }
        let (x, y, z) = unsafe {
            let i = FQ_HEAD;
            FQ_HEAD = (FQ_HEAD + 1) % FLUID_Q;
            FQ_LEN -= 1;
            (FQ_X[i], FQ_Y[i], FQ_Z[i])
        };
        if !lava_turn && is_lava(get(x, y, z)) {
            fq_push(x, y, z);
            deferred += 1;
            if deferred > FLUID_BUDGET * 2 {
                break; // all lava this round; leave the rest for the lava tick
            }
            continue;
        }
        fluid_step(&mut t, x, y, z);
        try_ignite(x, y, z);
        n += 1;
    }
    // One remesh per chunk that actually changed, instead of one per block set.
    let mut i = 0;
    while i < t.n {
        remesh(t.cx[i], t.cz[i]);
        i += 1;
    }
}

// ---- Fire ------------------------------------------------------------------
//
// Java's fire (minecraft.wiki/w/Fire), rules in flame.rs, here the world side:
// a pool of live flames, each with its age and the sim ticks to its next
// scheduled tick (30 to 39 game ticks away, 90 to 117 here). A flame's tick
// can burn the blocks around it away, light flames beside fuel, prime TNT, and
// put itself out. The pool is the budget: spreading stops, and a flame is
// simply not lit, when it is full, and at most FIRE_PER_TICK flames tick in a
// sim tick however many fall due. The FIRE block is the picture; the age is
// only here, and flames are not saved.
const FIRE_CAP: usize = 48;
const FIRE_FREE: u8 = 0xFF;
/// Flame ticks run per sim tick at most. One costs a few hundred block reads.
const FIRE_PER_TICK: usize = 2;
/// What one flame's tick costs, system clocks, for the frame's spare time
/// (slack.rs). A flame that finds no room stays due and goes next tick.
const FLAME_COST: u32 = 40_000;
static mut FIRE_X: [i32; FIRE_CAP] = [0; FIRE_CAP];
static mut FIRE_Y: [i32; FIRE_CAP] = [0; FIRE_CAP];
static mut FIRE_Z: [i32; FIRE_CAP] = [0; FIRE_CAP];
static mut FIRE_AGE: [u8; FIRE_CAP] = [FIRE_FREE; FIRE_CAP];
/// Sim ticks until the flame's next tick.
static mut FIRE_DUE: [u16; FIRE_CAP] = [0; FIRE_CAP];
static mut FIRE_RNG: u32 = 0x2545_F491;
/// Live flames, so a mob's per-tick fire check is free when nothing burns.
static mut FIRE_N: u16 = 0;

/// Is any flame lit in the world?
pub fn fire_live() -> bool {
    unsafe { FIRE_N > 0 }
}

/// Flames lit right now, for the lab and the gates.
#[allow(dead_code)]
pub fn fire_count() -> i32 {
    unsafe { FIRE_N as i32 }
}

/// Cells waiting in the fluid queue, for the lab and the gates.
#[allow(dead_code)]
pub fn fluid_pending() -> i32 {
    unsafe { FQ_LEN as i32 }
}

/// Where the blast job in hand is: 0 none, 1 snapshot, 2 rays, 3 breaking,
/// 4 waiting to mark the chunks. The TNT lab's word.
#[cfg(feature = "fire-lab")]
pub fn lab_stage() -> i32 {
    unsafe {
        let side = crate::blast::SIDE;
        if !BJ_LIVE {
            0
        } else if BJ_SNAP < side * side {
            1
        } else if BJ_K < crate::blast::RAYS {
            2
        } else if BJ_COL < side * side {
            3
        } else {
            4
        }
    }
}

#[cfg(feature = "fire-lab")]
pub fn lab_broken() -> i32 {
    unsafe { LAB_BROKEN as i32 }
}

/// Resident in-range chunks whose mesh is out of date, plus one for a mesh in
/// flight and one for an edit mesh in flight.
#[cfg(feature = "fire-lab")]
pub fn lab_dirty() -> i32 {
    let mut n = 0;
    unsafe {
        let mut s = 0;
        while s < NCHUNKS {
            if CHUNKS[s].loaded && CHUNKS[s].dirty && in_render_range(s) {
                n += 1;
            }
            s += 1;
        }
        if MESH_S != usize::MAX {
            n += 1;
        }
        if EDIT_MESH_S != usize::MAX {
            n += 1;
        }
    }
    n
}

/// Does the chunk at (cx, cz) wait for a mesh, or is one being built? The TNT
/// lab asks it of the chunks in view.
#[cfg(feature = "fire-lab")]
pub fn lab_chunk_pending(cx: i32, cz: i32) -> bool {
    let s = slot(cx, cz);
    unsafe {
        CHUNKS[s].loaded
            && CHUNKS[s].cx == cx
            && CHUNKS[s].cz == cz
            && (CHUNKS[s].dirty || MESH_S == s || EDIT_MESH_S == s)
    }
}

/// Blasts being worked or waiting, for the lab and the gates.
#[allow(dead_code)]
pub fn blasts_pending() -> i32 {
    unsafe { (BQ_LEN + BJ_LIVE as usize) as i32 }
}

/// Jobs fully applied since the most recent world-entity reset.
pub fn blasts_completed() -> u32 {
    unsafe { BLAST_DONE }
}

fn fire_free(i: usize) {
    unsafe {
        if FIRE_AGE[i] != FIRE_FREE {
            FIRE_AGE[i] = FIRE_FREE;
            FIRE_N -= 1;
        }
    }
}

fn fire_rand(n: u32) -> u32 {
    unsafe {
        let mut x = FIRE_RNG;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        FIRE_RNG = x;
        (x >> 8) % n
    }
}

/// Sim ticks to a flame's next tick: Java's 30 + 0..9 game ticks.
fn fire_delay() -> u16 {
    (crate::units::java_ticks(flame::tick_delay(fire_rand(10)) as i32)) as u16
}

/// Put a flame of `age` in a cell: the block and a pool slot. False when the
/// pool is full, in which case nothing changed.
fn kindle(x: i32, y: i32, z: i32, age: u8) -> bool {
    let mut i = 0;
    while i < FIRE_CAP {
        if unsafe { FIRE_AGE[i] } == FIRE_FREE {
            unsafe {
                FIRE_X[i] = x;
                FIRE_Y[i] = y;
                FIRE_Z[i] = z;
                FIRE_AGE[i] = age;
                FIRE_DUE[i] = fire_delay();
                FIRE_N += 1;
            }
            // Through `set`, the bounded partial rebuild a player edit gets,
            // not a whole-chunk remesh.
            set(x, y, z, FIRE);
            return true;
        }
        i += 1;
    }
    false
}

/// The world as a flame sees it.
struct FireEnv;

impl flame::Env for FireEnv {
    fn cell(&self, x: i32, y: i32, z: i32) -> flame::Cell {
        crate::fire_cell(get(x, y, z))
    }
    fn rand(&mut self, n: u32) -> u32 {
        fire_rand(n)
    }
    fn raining(&self) -> bool {
        unsafe { RAINING }
    }
    fn near_rain(&self, x: i32, y: i32, z: i32) -> bool {
        near_rain(x, y, z)
    }
    fn rain_at(&self, x: i32, y: i32, z: i32) -> bool {
        rained_on(x, y, z)
    }
    fn spawn_fire(&mut self, x: i32, y: i32, z: i32, age: u8) {
        kindle(x, y, z, age);
    }
    fn burn_to_fire(&mut self, x: i32, y: i32, z: i32, age: u8) {
        // The burnt block is gone for good, flame or not: log it as air so a
        // reload does not bring it back (the flame itself is not saved).
        crate::record_edit(x, y, z, AIR);
        if !kindle(x, y, z, age) {
            // Pool full: it burnt away without catching.
            set(x, y, z, AIR);
        }
    }
    fn burn_away(&mut self, x: i32, y: i32, z: i32) {
        crate::record_edit(x, y, z, AIR);
        set(x, y, z, AIR);
    }
    fn prime(&mut self, x: i32, y: i32, z: i32) -> bool {
        crate::tnt::prime(x, y, z, crate::tnt::FUSE_FULL)
    }
}

/// One sim tick of every flame: age the countdowns, tick up to FIRE_PER_TICK
/// that are due. Cheap when nothing burns (48 byte compares).
#[inline(never)]
#[optimize(size)]
pub fn fire_tick() {
    if unsafe { FIRE_N } == 0 {
        return;
    }
    let mut ran = 0;
    let mut i = 0;
    while i < FIRE_CAP {
        if unsafe { FIRE_AGE[i] } != FIRE_FREE {
            if unsafe { FIRE_DUE[i] } > 0 {
                unsafe { FIRE_DUE[i] -= 1 };
            } else if ran < FIRE_PER_TICK && crate::slack::room_for(FLAME_COST) {
                ran += 1;
                flame_step(i);
            }
        }
        i += 1;
    }
}

fn flame_step(i: usize) {
    let (x, y, z, age) = unsafe { (FIRE_X[i], FIRE_Y[i], FIRE_Z[i], FIRE_AGE[i]) };
    if get(x, y, z) != FIRE {
        fire_free(i); // put out by an edit, a flood or a blast
        return;
    }
    match flame::tick(&mut FireEnv, x, y, z, age) {
        Some(a) => unsafe {
            // The flame may already have been replaced (burnt TNT primed, a
            // neighbour pass); keep it only if it still stands.
            if FIRE_AGE[i] != FIRE_FREE && FIRE_X[i] == x && FIRE_Y[i] == y && FIRE_Z[i] == z {
                FIRE_AGE[i] = a;
                FIRE_DUE[i] = fire_delay();
            }
        },
        None => {
            fire_free(i);
            if get(x, y, z) == FIRE {
                set(x, y, z, AIR);
            }
        }
    }
}

/// Java's isRaining, set by the weather every tick, for fire to read.
static mut RAINING: bool = false;
pub fn set_raining(on: bool) {
    unsafe { RAINING = on };
}

/// Rain falls on this cell: open sky above it (Java's isRainingAt also
/// wants rain, not snow, in the biome).
#[inline(never)]
#[optimize(size)] // lightning and rain on fire: rare
fn rained_on(x: i32, y: i32, z: i32) -> bool {
    let mut yy = y + 1;
    while yy < CH {
        let b = get(x, yy, z);
        if b != AIR && !is_cross_plant(b) {
            return false;
        }
        yy += 1;
    }
    precipitation(x, z) == PRECIP_RAIN
}

/// A fire the rain reaches: on the cell or any of its four sides
/// (FireBlock.isNearRain).
#[inline(never)]
#[optimize(size)] // lightning and rain on fire: rare
fn near_rain(x: i32, y: i32, z: i32) -> bool {
    rained_on(x, y, z)
        || rained_on(x + 1, y, z)
        || rained_on(x - 1, y, z)
        || rained_on(x, y, z + 1)
        || rained_on(x, y, z - 1)
}

/// Fire lit by lightning (LightningBolt.spawnFire): only into air, and only
/// where fire can stand, on a block with a solid top or beside something
/// that burns (BaseFireBlock.canSurvive).
#[inline(never)]
#[optimize(size)] // lightning and rain on fire: rare
pub fn lightning_fire(x: i32, y: i32, z: i32) {
    if y < 1 || y >= CH || get(x, y, z) != AIR {
        return;
    }
    light_fire_at(x, y, z);
}

/// Public ignition, for flint and steel: light a flame in the (empty) cell
/// `(x, y, z)`, which is where the struck face points. Java places fire only
/// into air and only where it can stand (BaseFireBlock.canBePlacedAt); true
/// when a flame was lit.
pub fn light_fire_at(x: i32, y: i32, z: i32) -> bool {
    let here = get(x, y, z);
    // Air, or the grass and flowers a flame simply replaces.
    if y < 1
        || y >= CH
        || !(here == AIR || here == TALL_GRASS || here == FLOWER_R || here == FLOWER_Y)
    {
        return false;
    }
    if !flame::can_survive(&FireEnv, x, y, z) {
        return false;
    }
    kindle(x, y, z, 0)
}

/// Fuel next to lava catches, as Java's lava lights what is beside it, and
/// TNT beside lava is primed. Fluid ticks check queued cells; an edit also
/// checks its immediate contact before joining that bounded queue.
#[optimize(size)]
fn try_ignite(x: i32, y: i32, z: i32) {
    let b = get(x, y, z);
    if !is_flammable(b) {
        return;
    }
    let lava = is_lava(get(x + 1, y, z))
        || is_lava(get(x - 1, y, z))
        || is_lava(get(x, y, z + 1))
        || is_lava(get(x, y, z - 1))
        || is_lava(get(x, y + 1, z))
        || is_lava(get(x, y - 1, z));
    if !lava {
        return;
    }
    if b == crate::TNT {
        crate::tnt::prime(x, y, z, crate::tnt::FUSE_FULL);
    } else if get(x, y + 1, z) == AIR {
        // Fire sits in the air ABOVE what burns, as in Java.
        light_fire_at(x, y + 1, z);
    }
}

/// Drop every pending fluid update (new world / teleport): the queue holds
/// absolute block coordinates that mean nothing once the world changes.
/// Everything the world carries besides its chunks (`prepare_new_world` drops
/// those): the fluid, fire and blast queues, the queued and half-done edit
/// remeshes, the fire generator and the rain flag, back to a cold boot's values.
/// Quitting to the title (main.rs `reset_session`).
pub fn reset_session() {
    fluid_reset();
    unsafe {
        EDIT_Q_LEN = 0;
        EDIT_MESH_S = usize::MAX;
        EDIT_LIGHT_CHANGED = false;
        EDIT_PLANTS_CHANGED = false;
        EDIT_PENDING_FULL = false;
        EDIT_SKY_CHANGED = false;
        FIRE_RNG = 0x2545_F491;
        RAINING = false;
        GRASS_CURSOR = 0;
    }
}

pub fn fluid_reset() {
    unsafe {
        FQ_HEAD = 0;
        FQ_LEN = 0;
        FLUID_PHASE = 0;
        FIRE_AGE = [FIRE_FREE; FIRE_CAP];
        FIRE_N = 0;
    }
    blast_reset();
    torchlight::reset();
    // The redstone net is rebuilt from the replayed edits.
    crate::redstone::reset();
}

/// Set a block without remeshing (for bulk apply, e.g. loading a save).
pub fn set_raw_pub(wx: i32, wy: i32, wz: i32, b: u8) {
    raw_set(wx, wy, wz, b);
}

/// Diagnostic: (loaded, meshed, faces-of-chunk-at-wx/wz) for the demo HUD.
pub fn world_stats(wx: i32, wz: i32) -> (u16, u16, u16) {
    let mut loaded = 0;
    let mut meshed = 0;
    let mut s = 0;
    while s < NCHUNKS {
        unsafe {
            if CHUNKS[s].loaded {
                loaded += 1;
                if CHUNKS[s].face_slot != NO_SLOT {
                    meshed += 1;
                }
            }
        }
        s += 1;
    }
    let _ = (wx, wz);
    let mut total: u32 = 0;
    let mut p = 0;
    while p < POOL {
        unsafe {
            if POOL_OWNER[p] != usize::MAX {
                total += POOL_NFACE[p] as u32;
            }
        }
        p += 1;
    }
    (loaded, meshed, (total / 10).min(999) as u16)
}

/// Grow a tree in place of a sapling at (wx, wy, wz): 4-block trunk + a leaf
/// blob, bulk raw-set then one remesh of the touched chunks (blast's pattern).
/// Every placed cell is also logged as an edit so the whole tree survives a
/// save/reload instead of coming back as a stump. False (nothing changed) when
/// the edit store cannot hold the tree.
pub fn grow_tree(wx: i32, wy: i32, wz: i32) -> bool {
    const TREE_EDIT_RESERVE: usize = 40;
    if crate::edit_room() < TREE_EDIT_RESERVE {
        return false;
    }
    let h = 4;
    let mut i = 0;
    while i < h {
        if !crate::record_edit(wx, wy + i, wz, WOOD) {
            return false;
        }
        raw_set(wx, wy + i, wz, WOOD);
        i += 1;
    }
    // Leaf blob: 3x3 at the two levels below the crown, plus a top cross.
    let mut ly = wy + h - 2;
    while ly < wy + h {
        let mut dz = -1;
        while dz <= 1 {
            let mut dx = -1;
            while dx <= 1 {
                if !(dx == 0 && dz == 0) && get(wx + dx, ly, wz + dz) == AIR {
                    if !crate::record_edit(wx + dx, ly, wz + dz, LEAVES) {
                        return false;
                    }
                    raw_set(wx + dx, ly, wz + dz, LEAVES);
                }
                dx += 1;
            }
            dz += 1;
        }
        ly += 1;
    }
    let mut top = [(0i32, 0i32); 5];
    top[0] = (0, 0);
    top[1] = (1, 0);
    top[2] = (-1, 0);
    top[3] = (0, 1);
    top[4] = (0, -1);
    let mut k = 0;
    while k < 5 {
        let (tx, tz) = top[k];
        if get(wx + tx, wy + h, wz + tz) == AIR {
            if !crate::record_edit(wx + tx, wy + h, wz + tz, LEAVES) {
                return false;
            }
            raw_set(wx + tx, wy + h, wz + tz, LEAVES);
        }
        k += 1;
    }
    let cx = floor_div(wx, CW);
    let cz = floor_div(wz, CW);
    let mut dz = -1;
    while dz <= 1 {
        let mut dx = -1;
        while dx <= 1 {
            remesh(cx + dx, cz + dz);
            dx += 1;
        }
        dz += 1;
    }
    true
}

/// Has the world caught up with what changed: every chunk in range meshed, no edit mesh in flight
/// and no torch light waiting to be worked out. For the headless labs, which wait on it.
/// Torch light entries in use, worked out, waiting (the torch lab shows them).
#[cfg(feature = "torch-lab")]
pub fn torch_census() -> (u32, u32, u32) {
    torchlight::census()
}

pub fn idle() -> bool {
    let (near, far) = stream_backlog();
    near == 0 && far == 0 && !torchlight::pending()
}

/// Re-mesh loaded chunks after a bulk edit (e.g. loading a save). In-range chunks
/// mesh now; the rest are flagged dirty so they mesh when the player nears them.
#[inline(never)]
pub fn remesh_loaded() {
    let mut s = 0;
    while s < NCHUNKS {
        unsafe {
            if CHUNKS[s].loaded {
                if in_render_range(s) {
                    mesh_chunk(s);
                } else {
                    CHUNKS[s].dirty = true;
                }
            }
        }
        s += 1;
    }
}

/// Top ground block (surface + 1) at a column, for spawning. Skips fluids and
/// vegetation so a tree trunk never reads as the surface.
pub fn surface_y(wx: i32, wz: i32) -> i32 {
    if unsafe { DIM } == DIM_INFERNO {
        // Scanning down from the roof would land you inside it. Walk UP from
        // the floor to the first open pair of blocks instead.
        let mut y = 1;
        while y < CH - 2 {
            if get(wx, y, wz) == AIR && get(wx, y + 1, wz) == AIR && get(wx, y - 1, wz) != AIR {
                return y;
            }
            y += 1;
        }
        return 1;
    }
    // An UNGENERATED column has no blocks, so the scan below would read AIR all
    // the way down and answer 1 -- the bottom of the world. That is the same
    // "AIR means two different things" bug that dropped the player through the
    // floor at the streaming edge, and here it is worse: surface_y feeds RESPAWN,
    // mob spawning and portal placement, so dying near an unloaded column put you
    // at bedrock or in the void. The noise field knows the terrain height without
    // needing the chunk, which is exactly what pick_spawn relies on.
    if !column_loaded(wx, wz) {
        return height_at(wx, wz) + 1;
    }
    let mut y = CH - 1;
    while y > 0 {
        let b = get(wx, y, wz);
        if b != AIR && !is_water(b) && b != LEAVES && b != WOOD {
            return y + 1;
        }
        y -= 1;
    }
    1
}

/// Write a block without remeshing (used during gen, before the mesh pass).
fn raw_set(wx: i32, wy: i32, wz: i32, b: u8) {
    if wy < 0 || wy >= CH {
        return;
    }
    let cx = floor_div(wx, CW);
    let cz = floor_div(wz, CW);
    let s = slot(cx, cz);
    unsafe {
        if CHUNKS[s].loaded && CHUNKS[s].cx == cx && CHUNKS[s].cz == cz {
            let lx = (wx - cx * CW) as usize;
            let lz = (wz - cz * CW) as usize;
            let i = lidx(lx, wy as usize, lz);
            if torchlight::active() {
                torchlight::block_changed(wx, wy, wz, rget(s, i), b);
            }
            rset(s, i, b);
            if MESH_SCRATCH_OWNER == s {
                MESH_SCRATCH[i] = b;
                col_masks_set(i, b);
                if b != AIR {
                    MESH_YHI = MESH_YHI.max(wy as usize);
                }
            }
        }
    }
}

// --- meshing ---

const MAX_MERGE: usize = 12; // w-axis cap (4-bit field)
/// h-axis cap: 3-bit field, so the skylight bit fits in the same word.
const MAX_MERGE_H: usize = 8;
const MAX_MERGE_FAR: usize = 15; // LOD: distant chunks merge harder -> far fewer faces to
                                 // iterate/project. Coarser/blockier, but small on screen.
                                 // 15*16=240 keeps UV in a u8 and (w-1) in 4 bits.
                                 // Current merge cap for the chunk being meshed; mesh_chunk/stream_tick set it per LOD.
static mut MESH_CAP: usize = MAX_MERGE;
// Chunks at a chunk-distance > LOD_R from the player mesh at the coarse (far) LOD.
/// LOD off. Note what the "LOD" here actually IS before reviving it: it only
/// swaps the greedy merge cap from MAX_MERGE (12) to MAX_MERGE_FAR (15) on
/// distant chunks. That is a merge-cap tweak, not a resolution LOD -- it does
/// not resample the chunk coarsely, so it cannot collapse a hill into fewer
/// faces the way a real LOD would.
///
/// Measured on the green spawn, which is the scene that needs it:
///     LOD off (as shipped)      world faces   959,953   18.8 fps
///     LOD_R = 1, occlusion off  world faces 1,001,583   18.4 fps
/// Slightly WORSE -- 12 to 15 is barely more merging and the per-chunk LOD
/// bookkeeping is not free. Also beware that enabling it silently switches on
/// chunk_occluded, whose gate is chunk_lod(s) == 1: with both on the same scene
/// measured 1,575,128 faces and 13.9 fps. My first run of this experiment was
/// confounded exactly that way.
///
/// Getting a green overworld to 30fps needs a REAL LOD -- coarse resampled
/// meshes for distant chunks -- which is `mesh_lod_tops`: with a draw longer
/// than 16 blocks the outer ring of the 5x5 (chunk distance 2, 16 to 48
/// blocks out) meshes tops and skirts from the column heightfield at
/// two-block cells. At 16 blocks or less the ring is 3x3 and nothing is far.
const LOD_R: i32 = if RENDER_R >= 2 { RENDER_R - 1 } else { 99 };
/// Compile-time: no chunk can be far at a short draw, so its code drops out.
const FAR_LOD: bool = LOD_R < 99;

#[inline]
fn pack(
    lx: usize,
    ly: usize,
    lz: usize,
    dir: usize,
    block: u8,
    w: usize,
    h: usize,
    light: u16,
) -> u32 {
    (lx as u32)
        | ((ly as u32) << 4)
        | ((lz as u32) << 10)
        | ((dir as u32) << 14)
        | ((block as u32) << 17) // 7 bits, matching BLOCK_BITS (lava levels mesh)
        // w keeps 4 bits; h drops to 3 (cap 8) to buy the ONE bit skylight needs
        // to reach the renderer. Taking two bits -- capping BOTH axes at 8 --
        // measured 1,712,429 cycles against 1,141,820: more faces, and the face
        // loop is half the frame. One axis is the affordable half of that.
        | (((w - 1) as u32) << 24)
        | (((h - 1) as u32) << 28)
        | ((light as u32) << 31)
}

/// Per-block mesh classification, built once by `init`. Replaces the compare
/// chains that ran on every one of the ~98K plane-cells per chunk mesh
/// (`is_cross_plant` alone was six comparisons a cell).
///   bit 0 MESHABLE  -- this block emits faces at all
///   bit 1 SEE_THRU  -- a neighbour of this kind leaves the face behind it visible
static mut BCLASS: [u8; 256] = [0; 256];
const CLS_MESH: u8 = 1;
const CLS_SEE: u8 = 2;
/// Light source, cross plant or small block: the decode records these per
/// cell, so the compare chains only run on blocks that carry this bit.
const CLS_SPECIAL: u8 = 4;
/// Lets light through: what can be seen through, leaves and glass.
const CLS_LIGHT: u8 = 8;

fn init_block_class() {
    unsafe {
        let mut i = 0usize;
        while i < 256 {
            let b = i as u8;
            // A cell no palette entry names (a corrupt save) is air.
            let air = crate::kind_of(b) == AIR;
            // Cross-sprite plants and shaped blocks (doors, beds, slabs, torches)
            // render in the plant pass, never as cube faces.
            let meshable = !air && !is_cross_plant(b) && !is_small_block(b);
            // A face shows against a SEE-THROUGH neighbour, not just air, so the
            // sea floor under water gets meshed and the ground under a plant
            // still draws.
            let see = air || is_water(b) || is_cross_plant(b) || is_small_block(b);
            let special = is_light_source(b) || is_cross_plant(b) || is_small_block(b);
            let light_passes = see || crate::kind_of(b) == LEAVES || b == GLASS;
            BCLASS[i] = (meshable as u8)
                | ((see as u8) << 1)
                | ((special as u8) << 2)
                | ((light_passes as u8) << 3);
            i += 1;
        }
    }
}

// MESH_SCRATCH index deltas for the six face directions: lidx is
// ly*256 + lz*16 + lx, so each axis step is a constant stride.

/// Bucket every column's +Y (dir 2) or -Y (dir 3) candidate cells by plane
/// into Y_COLS: a cell is a candidate when it is meshable and its neighbour
/// along the normal can be seen through (the same 64-bit AND the per-plane
/// test did). Sets Y_ANY and the key.
#[inline(never)]
#[optimize(size)]
fn build_y_cols(dir: usize) {
    unsafe {
        // In place: a 2 KB temporary would not fit the scratchpad stack.
        core::ptr::write_bytes(core::ptr::addr_of_mut!(Y_COLS), 0, 1);
        let mut any = Mask64::EMPTY;
        let mut c = 0usize;
        while c < CWU * CWU {
            let see = COL_SEE[c];
            let m = COL_MESH[c].and(if dir == 2 {
                see.shr_by(1)
            } else {
                see.shl_by(1)
            });
            any = any.or(m);
            let bit = 1u16 << (c & (CWU - 1));
            let lz = c / CWU;
            let mut half = 0;
            while half < 2 {
                let mut w = if half == 0 { m.low() } else { m.high() };
                while w != 0 {
                    let ly = 32 * half + w.trailing_zeros() as usize;
                    w &= w - 1;
                    Y_COLS[ly][lz] |= bit;
                }
                half += 1;
            }
            c += 1;
        }
        Y_ANY = any;
        Y_COLS_KEY = (dir, COL_MASKS_EPOCH);
    }
}

/// Fill FMASK for one `dir`-plane: FMASK[cell] = the block whose face shows
/// there, or AIR.
///
/// The neighbour offset runs along the plane's own normal, so a plane is either
/// ENTIRELY interior or ENTIRELY on a chunk border -- never mixed. The interior
/// case (186 of the 192 planes) is then a flat walk of two constant strides with
/// no per-cell coordinate rebuild, no CHUNKS[s] indexing (that struct is ~12KB,
/// so `CHUNKS[s].cx` was a multiply by a big constant on every cell) and no
/// cross-chunk `get()` (which costs a rem_euclid division).
fn build_mask(s: usize, dir: usize, plane: usize, a_dim: usize, b_dim: usize) -> bool {
    // Fixed while a plane is masked: the tier maps are built before any plane is.
    let lit = unsafe { LIGHT_ANY };
    let d = DIRS[dir];
    let (base, sa, sb) = match dir {
        0 | 1 => (plane, CWU * CWU, CWU),
        2 | 3 => (plane * CWU * CWU, 1, CWU),
        _ => (plane * CWU, 1, CWU * CWU),
    };
    let border = match dir {
        0 | 4 => plane == CWU - 1,
        2 => plane == CHU - 1,
        _ => plane == 0,
    };
    let mut any = false;
    if border {
        // The neighbour lives in the next chunk. Every cell of a border plane
        // reads the same neighbour chunk, so resolve it once here (what `get`
        // did per cell: floor_div, the slot hash and the residency test) and
        // read its runs directly. Past the top or bottom of the world, or
        // with the neighbour not resident, the neighbour is AIR, as `get`
        // answered. The dense fill writes every cell and builds the row
        // bitmaps as it goes.
        let (cx, cz) = unsafe { (CHUNKS[s].cx, CHUNKS[s].cz) };
        let d = DIRS[dir];
        let (ncx, ncz) = (cx + d.0, cz + d.2);
        let ns = slot(ncx, ncz);
        let nblocks = unsafe {
            if d.1 == 0 && CHUNKS[ns].loaded && CHUNKS[ns].cx == ncx && CHUNKS[ns].cz == ncz {
                Some(ns)
            } else {
                None
            }
        };
        let mut rows = Mask64::EMPTY;
        let mut b = 0;
        while b < b_dim {
            let mut bits = Mask64::EMPTY;
            let mut a = 0;
            while a < a_dim {
                let (lx, ly, lz) = cell_to_local(dir, plane, a, b);
                let blk = unsafe { MESH_SCRATCH[lidx(lx, ly, lz)] };
                let mut f = AIR;
                if unsafe { BCLASS[blk as usize] } & CLS_MESH != 0 {
                    let nb = match nblocks {
                        Some(nbk) => rget(
                            nbk,
                            lidx(
                                ((lx as i32 + d.0) & (CW - 1)) as usize,
                                ly,
                                ((lz as i32 + d.2) & (CW - 1)) as usize,
                            ),
                        ),
                        None => AIR,
                    };
                    if unsafe { BCLASS[nb as usize] } & CLS_SEE != 0 && nb != blk {
                        f = blk;
                    }
                }
                let cell = if f == AIR {
                    0
                } else {
                    bits.set(a);
                    f as u16 | (sky_bucket(lit, lx, ly, lz, d) << 7)
                };
                unsafe { FMASK[b * a_dim + a] = cell };
                a += 1;
            }
            unsafe { FMASK_BITS[b] = bits };
            if !bits.is_empty() {
                rows.set(b);
            }
            b += 1;
        }
        unsafe { FMASK_ROWS = rows };
        return !rows.is_empty();
    }
    let _ = (base, sa, sb);
    // Interior planes: a face cell is a meshable block whose neighbour along
    // the face normal can be seen through and is a different block. The
    // first two are one 64-bit AND of the column masks (COL_MESH of this
    // column against COL_SEE of the neighbour column), so only the surviving
    // bits are visited; the old code read two blocks and up to two class
    // bytes for every one of the plane's cells (about 90K cells a chunk).
    // The cell values written are identical to that scan's. Only face cells
    // are written: the greedy merge zeroes every cell it consumes and it
    // consumes every non-zero cell, so FMASK is all zero between planes (the
    // border path still writes every cell of its plane).
    let mut rows = Mask64::EMPTY;
    // Row cell bitmaps start empty for an interior plane (the previous plane's
    // merge consumed every set bit).
    match dir {
        2 | 3 => {
            // a = lx, b = lz, both 16: FMASK index is the column index.
            let nplane = if dir == 2 { plane + 1 } else { plane - 1 };
            unsafe {
                if Y_COLS_KEY != (dir, COL_MASKS_EPOCH) {
                    build_y_cols(dir);
                }
                if !Y_ANY.test(plane) {
                    FMASK_ROWS = Mask64::EMPTY;
                    return false;
                }
            }
            let row_cols = unsafe { &*core::ptr::addr_of!(Y_COLS[plane]) };
            let mut lz = 0usize;
            while lz < CWU {
                let mut cand = row_cols[lz] as u32;
                while cand != 0 {
                    let lx = cand.trailing_zeros() as usize;
                    cand &= cand - 1;
                    let col = lz * CWU + lx;
                    let blk = unsafe { MESH_SCRATCH[col + plane * CWU * CWU] };
                    let nb = unsafe { MESH_SCRATCH[col + nplane * CWU * CWU] };
                    if blk != nb {
                        unsafe {
                            FMASK[col] = blk as u16 | (sky_bucket(lit, lx, plane, lz, d) << 7);
                            FMASK_BITS[lz].set(lx);
                        }
                        rows.set(lz);
                        any = true;
                    }
                }
                lz += 1;
            }
        }
        0 | 1 => {
            // plane = lx; a = ly (a_dim = hy), b = lz.
            let nlx = if dir == 0 { plane + 1 } else { plane - 1 };
            let mut lz = 0usize;
            while lz < CWU {
                let mut cand = unsafe { COL_MESH[lz * CWU + plane].and(COL_SEE[lz * CWU + nlx]) };
                while !cand.is_empty() {
                    let ly = cand.trailing_zeros() as usize;
                    cand.clear(ly);
                    if ly >= a_dim {
                        break;
                    }
                    let blk = unsafe { MESH_SCRATCH[lidx(plane, ly, lz)] };
                    let nb = unsafe { MESH_SCRATCH[lidx(nlx, ly, lz)] };
                    if blk != nb {
                        unsafe {
                            FMASK[lz * a_dim + ly] = blk as u16 | (sky_bucket(lit, plane, ly, lz, d) << 7);
                            FMASK_BITS[lz].set(ly);
                        }
                        rows.set(lz);
                        any = true;
                    }
                }
                lz += 1;
            }
        }
        _ => {
            // plane = lz; a = lx (16), b = ly (b_dim = hy).
            let nlz = if dir == 4 { plane + 1 } else { plane - 1 };
            let mut lx = 0usize;
            while lx < CWU {
                let mut cand = unsafe { COL_MESH[plane * CWU + lx].and(COL_SEE[nlz * CWU + lx]) };
                while !cand.is_empty() {
                    let ly = cand.trailing_zeros() as usize;
                    cand.clear(ly);
                    if ly >= b_dim {
                        break;
                    }
                    let blk = unsafe { MESH_SCRATCH[lidx(lx, ly, plane)] };
                    let nb = unsafe { MESH_SCRATCH[lidx(lx, ly, nlz)] };
                    if blk != nb {
                        unsafe {
                            FMASK[ly * a_dim + lx] = blk as u16 | (sky_bucket(lit, lx, ly, plane, d) << 7);
                            FMASK_BITS[ly].set(lx);
                        }
                        rows.set(ly);
                        any = true;
                    }
                }
                lx += 1;
            }
        }
    }
    unsafe { FMASK_ROWS = rows };
    any
}

#[inline]
fn push_face(
    n: usize,
    lx: usize,
    ly: usize,
    lz: usize,
    dir: usize,
    blk: u8,
    w: usize,
    h: usize,
    light: u16,
    ao: u8,
) -> usize {
    if n < MAX_FACES {
        unsafe {
            MESH_FACES[n] = pack(lx, ly, lz, dir, blk, w, h, 0);
            MESH_AO[n] = (ao as u16) | ((light & 15) << 8);
        }
        n + 1
    } else {
        n
    }
}

// ---------------------------------------------------------------- ambient occlusion
//
// Minecraft's classic vertex AO, computed HERE (mesh time) rather than per
// frame: chunk meshes are cached in the pool and only rebuilt on edit, so the
// cost amortizes to nothing, whereas a per-frame version would land in the face
// loop that is already half the frame.

/// All four corners fully lit -- the common case, and the renderer's fast path.
pub const AO_LIT: u8 = 0xFF;

/// Which (a, b) corner of the merged rectangle feeds each of emit_face's
/// v0..v3, per face direction. Corner index is `a_max as usize | (b_max as
/// usize) << 1`. Baking the permutation at mesh time keeps the renderer's
/// unpack to four shifts.
///
/// Derived from the `verts` table in main::emit_face together with the w/h axis
/// mapping there: for dir 0|1 (w -> y, h -> z) a is y and b is z; for dir 2|3
/// (w -> x, h -> z) a is x and b is z; for dir 4|5 (w -> x, h -> y) a is x and
/// b is y -- which is exactly cell_to_local's mapping.
const AO_VORDER: [[u8; 4]; 6] = [
    [1, 3, 0, 2], // +X: (a+,b-) (a+,b+) (a-,b-) (a-,b+)
    [3, 1, 2, 0], // -X
    [0, 1, 2, 3], // +Y
    [2, 3, 0, 1], // -Y
    [3, 2, 1, 0], // +Z
    [2, 3, 0, 1], // -Z
];

/// Vertex AO for one greedy-merged face rectangle.
///
/// `ob` is the MESH_SCRATCH index of cell (a=0, b=0) in the block plane JUST
/// OUTSIDE the face; `sa`/`sb` are that plane's a/b strides. For each of the
/// four corners of the MERGED rectangle we read the two edge-adjacent
/// neighbours and the diagonal one in that outside plane, then apply the
/// classic rule: two solid sides fully occlude the corner regardless of the
/// diagonal.
///
/// Cells outside the sampled plane's a/b range count as NON-occluding. Along
/// the y axis that is exact (the mesher clips a_dim/b_dim to MESH_YHI and
/// everything above it is air); along x/z it is a deliberate chunk-border
/// approximation, since reaching into the neighbour needs the rem_euclid
/// `get()` path on every corner. The seam it leaves is one vertex wide on a
/// chunk edge and reads as a very slight brightening.
#[inline]
fn face_ao(
    ob: usize,
    sa: usize,
    sb: usize,
    a_dim: usize,
    b_dim: usize,
    dir: usize,
    a0: usize,
    b0: usize,
    w: usize,
    h: usize,
) -> u8 {
    let occ = |a: i32, b: i32| -> u32 {
        if a < 0 || b < 0 || a as usize >= a_dim || b as usize >= b_dim {
            return 0;
        }
        let blk = unsafe { MESH_SCRATCH[ob + a as usize * sa + b as usize * sb] };
        // Same occlusion test the mesher uses: anything a face can be seen
        // THROUGH (air, water, plants, open doors) does not occlude.
        (unsafe { BCLASS[blk as usize] } & CLS_SEE == 0) as u32
    };
    let mut corner = [3u32; 4];
    let mut c = 0;
    while c < 4 {
        // Outward step and the rectangle-edge cell for this corner.
        let (ca, da) = if c & 1 != 0 {
            ((a0 + w - 1) as i32, 1)
        } else {
            (a0 as i32, -1)
        };
        let (cb, db) = if c & 2 != 0 {
            ((b0 + h - 1) as i32, 1)
        } else {
            (b0 as i32, -1)
        };
        let s1 = occ(ca + da, cb);
        let s2 = occ(ca, cb + db);
        corner[c] = if s1 != 0 && s2 != 0 {
            0
        } else {
            3 - (s1 + s2 + occ(ca + da, cb + db))
        };
        c += 1;
    }
    let o = &AO_VORDER[dir];
    (corner[o[0] as usize]
        | (corner[o[1] as usize] << 2)
        | (corner[o[2] as usize] << 4)
        | (corner[o[3] as usize] << 6)) as u8
}

/// Map a plane cell (a, b) to local block coords for the plane's direction.
#[inline]
fn cell_to_local(dir: usize, plane: usize, a: usize, b: usize) -> (usize, usize, usize) {
    match dir {
        0 | 1 => (plane, a, b), // x-plane: lx=plane, ly=a, lz=b
        2 | 3 => (a, plane, b), // y-plane: ly=plane, lx=a, lz=b
        _ => (a, b, plane),     // z-plane: lz=plane, lx=a, ly=b
    }
}

/// 2D greedy merge of one `dir`-plane into maximal rectangles (capped MAX_MERGE
/// per axis), appended to the MESH_FACES scratch. The packed (w,h) is
/// (a-extent, b-extent); cell_to_local + emit_face agree on the axis mapping.
fn greedy_plane(
    s: usize,
    dir: usize,
    plane: usize,
    a_dim: usize,
    b_dim: usize,
    mut n: usize,
) -> usize {
    // Record where this plane's faces start (both mesh paths call planes in
    // ascending order, so this single hook keeps the ranges sorted).
    let bound_i = PL_OFF[dir] + plane;
    unsafe {
        MESH_PLANE_START[bound_i] = n as u16;
        MESH_PLANE_BOUNDS[bound_i] = 0;
    }
    // dir 3 is -Y and plane 0 is the world floor: it can never show a face, and
    // skipping it outright saves a whole 16x16 mask build per chunk.
    if dir == 3 && plane == 0 {
        return n;
    }
    // Most planes are entirely interior or entirely open and carry no faces at
    // all; the merge would otherwise scan every cell of them looking for a seed.
    if !build_mask(s, dir, plane, a_dim, b_dim) {
        return n;
    }
    // AO samples the block plane one step along the face normal. Resolve that
    // plane's MESH_SCRATCH base + a/b strides once here; if it falls outside the
    // chunk (a face on the outer shell) every corner is fully lit.
    //   dir 0|1 x-planes: a=ly (stride 256) b=lz (16), plane=lx (1)
    //   dir 2|3 y-planes: a=lx (1)          b=lz (16), plane=ly (256)
    //   dir 4|5 z-planes: a=lx (1)          b=ly (256), plane=lz (16)
    let (sa, sb, pstride, pdim) = match dir {
        0 | 1 => (CWU * CWU, CWU, 1, CWU),
        2 | 3 => (1, CWU, CWU * CWU, unsafe { MESH_YHI } + 1),
        _ => (1, CWU * CWU, CWU, CWU),
    };
    let po = plane as i32 + if dir & 1 == 0 { 1 } else { -1 };
    let ob = if po >= 0 && (po as usize) < pdim {
        (po as usize) * pstride
    } else {
        usize::MAX
    };
    let mut amin = 127usize;
    let mut amax = 0usize;
    let mut bmin = 127usize;
    let mut bmax = 0usize;
    // Only rows build_mask found a face cell in are visited, in ascending
    // order. A merge only clears rows at or below its seed row, so a listed
    // row it emptied reads as zero here and is skipped.
    let mut pending_rows = unsafe { FMASK_ROWS };
    while !pending_rows.is_empty() {
        let b0 = pending_rows.trailing_zeros() as usize;
        pending_rows.clear(b0);
        // Seeds come from the row's cell bitmap: the next set bit is the next
        // unconsumed face cell, so empty cells are never read.
        let mut row_bits = unsafe { FMASK_BITS[b0] };
        while !row_bits.is_empty() {
            let a0 = row_bits.trailing_zeros() as usize;
            let cell = unsafe { FMASK[b0 * a_dim + a0] };
            if cell == 0 {
                // Cannot happen (bits and cells are cleared together); stay
                // safe rather than spin.
                row_bits.clear(a0);
                continue;
            }
            let cap = unsafe { MESH_CAP };
            let mut w = 1;
            while w < cap && a0 + w < a_dim && unsafe { FMASK[b0 * a_dim + a0 + w] } == cell {
                w += 1;
            }
            let mut h = 1;
            let cap_h = if cap < MAX_MERGE_H { cap } else { MAX_MERGE_H };
            'grow: while h < cap_h && b0 + h < b_dim {
                let mut aa = 0;
                while aa < w {
                    if unsafe { FMASK[(b0 + h) * a_dim + a0 + aa] } != cell {
                        break 'grow;
                    }
                    aa += 1;
                }
                h += 1;
            }
            let span = Mask64::range(a0, a0 + w);
            let mut bb = 0;
            while bb < h {
                let mut aa = 0;
                while aa < w {
                    unsafe { FMASK[(b0 + bb) * a_dim + a0 + aa] = 0 };
                    aa += 1;
                }
                unsafe { FMASK_BITS[b0 + bb] = FMASK_BITS[b0 + bb].and_not(span) };
                bb += 1;
            }
            row_bits = row_bits.and_not(span);
            let ao = if ob == usize::MAX {
                AO_LIT
            } else {
                face_ao(ob, sa, sb, a_dim, b_dim, dir, a0, b0, w, h)
            };
            let (lx, ly, lz) = cell_to_local(dir, plane, a0, b0);
            n = push_face(n, lx, ly, lz, dir, (cell & 0x7F) as u8, w, h, cell >> 7, ao);
            amin = amin.min(a0);
            amax = amax.max(a0 + w);
            bmin = bmin.min(b0);
            bmax = bmax.max(b0 + h);
        }
    }
    unsafe {
        MESH_PLANE_BOUNDS[bound_i] =
            amin as u32 | ((amax as u32) << 7) | ((bmin as u32) << 14) | ((bmax as u32) << 21);
    }
    n
}

/// (plane a-dim, plane b-dim, number of planes) for a face direction. A plane
/// covers a_dim*b_dim cells; greedy_plane meshes one plane.
#[inline]
fn dir_dims(dir: usize) -> (usize, usize, usize) {
    // The y extent is clipped to the chunk's highest non-air layer: terrain tops
    // out well below CHU=64, and scanning the empty air above it was pure cost in
    // BOTH the mask build and the greedy merge. Whichever of a/b/plane maps to ly
    // for this direction is the one that shrinks.
    let hy = unsafe { MESH_YHI } + 1;
    match dir {
        0 | 1 => (hy, CWU, CWU), // x-planes: a=ly b=lz(16), 16 of them (lx)
        2 | 3 => (CWU, CWU, hy), // y-planes: a=lx(16) b=lz(16), hy of them (ly)
        _ => (CWU, hy, CWU),     // z-planes: a=lx(16) b=ly, 16 of them (lz)
    }
}

/// Fill the plane-start table for the planes a clipped `dir` never visits, so
/// the renderer's `POOL_PLANE_START[off + lo ..= off + hi + 1]` slicing stays
/// valid (they are all empty ranges at `n`).
fn pad_plane_starts(dir: usize, from: usize, n: usize) {
    // A completed-direction sentinel has no planes to pad. Keep this guard as a
    // last line of defence against corrupting or indexing past the range table.
    if dir >= PL_N.len() {
        #[cfg(feature = "emulator-telemetry")]
        crate::telemetry::debug_log("voxide: invalid mesh direction");
        return;
    }
    let mut p = from;
    let end = PL_N[dir];
    while p <= end {
        unsafe {
            MESH_PLANE_START[PL_OFF[dir] + p] = n as u16;
            if p < end {
                MESH_PLANE_BOUNDS[PL_OFF[dir] + p] = 0;
            }
        }
        p += 1;
    }
}

/// Derive bounds from the completed face ranges themselves. This is the
/// authoritative pass: incremental mesh cursors can leave a zero cache entry
/// for a non-empty copied/padded range, and treating that as empty caused whole
/// strips of title/game terrain to disappear.
fn rebuild_plane_bounds() {
    let mut dir = 0usize;
    while dir < 6 {
        let off = PL_OFF[dir];
        let mut plane = 0usize;
        while plane < PL_N[dir] {
            let start = unsafe { MESH_PLANE_START[off + plane] } as usize;
            let end = unsafe { MESH_PLANE_START[off + plane + 1] } as usize;
            if start == end {
                unsafe { MESH_PLANE_BOUNDS[off + plane] = 0 };
                plane += 1;
                continue;
            }
            let mut amin = 127usize;
            let mut amax = 0usize;
            let mut bmin = 127usize;
            let mut bmax = 0usize;
            let mut k = start;
            while k < end {
                let f = unsafe { MESH_FACES[k] };
                let lx = (f & 15) as usize;
                let ly = ((f >> 4) & 63) as usize;
                let lz = ((f >> 10) & 15) as usize;
                let w = ((f >> 24) & 15) as usize + 1;
                let h = ((f >> 28) & 7) as usize + 1;
                let (a, b) = match dir {
                    0 | 1 => (ly, lz),
                    2 | 3 => (lx, lz),
                    _ => (lx, ly),
                };
                amin = amin.min(a);
                amax = amax.max(a + w);
                bmin = bmin.min(b);
                bmax = bmax.max(b + h);
                k += 1;
            }
            unsafe {
                MESH_PLANE_BOUNDS[off + plane] = amin as u32
                    | ((amax as u32) << 7)
                    | ((bmin as u32) << 14)
                    | ((bmax as u32) << 21);
            }
            plane += 1;
        }
        dir += 1;
    }
}

/// Far LOD mesh: top faces only, at two-block cells, from the decoded chunk's
/// column heightfield (SKY_TOP, the highest meshable block per column).
///
/// Each 2x2 group of columns becomes one cell at the height of its tallest
/// column, carrying that column's top block; runs of equal (height, block)
/// along x merge into one face up to the ordinary merge cap. Faces are written
/// plane by plane (y ascending) so the renderer's per-plane ranges hold, the
/// five other directions get empty ranges, and every face is skylit with no
/// ambient occlusion. The result is a plain face list: the renderer draws it
/// exactly as it draws a near chunk's top faces.
#[optimize(size)]
fn mesh_lod_tops() -> usize {
    const CELLS: usize = CWU / 2;
    let mut cell_h = [0u8; CELLS * CELLS];
    let mut cell_b = [AIR; CELLS * CELLS];
    let mut j = 0;
    while j < CELLS {
        let mut i = 0;
        while i < CELLS {
            let mut best_h = 0u8;
            let mut best_col = 0usize;
            let mut dz = 0;
            while dz < 2 {
                let mut dx = 0;
                while dx < 2 {
                    let col = (j * 2 + dz) * CWU + (i * 2 + dx);
                    // Ground, not canopy: a tree's top at two-block cells is
                    // an unsupported plate that reads as a shard floating in
                    // the sky (the near ring draws trees whole; beyond it
                    // they end, as they did at FAR_SIDE_Z before).
                    let mut h = unsafe { SKY_TOP[col] };
                    while h > 0 {
                        let b = unsafe { MESH_SCRATCH[lidx(col % CWU, h as usize, col / CWU)] };
                        if b == LEAVES || b == WOOD {
                            h -= 1;
                        } else if unsafe { BCLASS[b as usize] } & CLS_MESH != 0 {
                            break;
                        } else {
                            h -= 1;
                        }
                    }
                    if h >= best_h {
                        best_h = h;
                        best_col = col;
                    }
                    dx += 1;
                }
                dz += 1;
            }
            cell_h[j * CELLS + i] = best_h;
            cell_b[j * CELLS + i] =
                unsafe { MESH_SCRATCH[lidx(best_col % CWU, best_h as usize, best_col / CWU)] };
            i += 1;
        }
        j += 1;
    }
    let mut n = 0usize;
    let top_light = LIGHT_BUCKETS - 1;
    // Skirts: where a cell's neighbour is lower, the wall between them is
    // visible from the low side, and without it a terraced hill reads as
    // plates floating over haze. One face per height step per neighbour,
    // stored in the plane order the renderer expects (x-faces by lx, z-faces
    // by lz). Chunk borders have no neighbour data and stay open.
    let cell_at = |i: usize, j: usize| -> (usize, u8) {
        (cell_h[j * CELLS + i] as usize, cell_b[j * CELLS + i])
    };
    // dir 0: +x wall of cell (i, j) faces the lower cell (i+1, j); lives on
    // plane lx = 2i+1. dir 1: -x wall faces (i-1, j); plane lx = 2i.
    let mut dir = 0usize;
    while dir < 2 {
        unsafe { MESH_DIR_START[dir] = n as u16 };
        let mut plane = 0usize;
        while plane < CWU {
            unsafe { MESH_PLANE_START[PL_OFF[dir] + plane] = n as u16 };
            let (i, ni) = if dir == 0 {
                (plane / 2, plane / 2 + 1)
            } else {
                (plane / 2, plane / 2)
            };
            let on_plane = if dir == 0 {
                plane & 1 == 1 && ni < CELLS
            } else {
                plane & 1 == 0 && i > 0
            };
            if on_plane {
                let mut j = 0;
                while j < CELLS {
                    let (h, b) = cell_at(i, j);
                    let (nh, _) = if dir == 0 {
                        cell_at(ni, j)
                    } else {
                        cell_at(i - 1, j)
                    };
                    if h > nh && n < MAX_FACES {
                        let step = (h - nh).min(MAX_MERGE);
                        unsafe {
                            MESH_FACES[n] = pack(plane, nh + 1, j * 2, dir, b, step, 2, 0);
                            MESH_AO[n] = AO_LIT as u16 | (top_light << 8);
                        }
                        n += 1;
                    }
                    j += 1;
                }
            }
            plane += 1;
        }
        unsafe { MESH_PLANE_START[PL_OFF[dir] + CWU] = n as u16 };
        dir += 1;
    }
    unsafe { MESH_DIR_START[2] = n as u16 };
    // Tops: 2D greedy over the cell grid, one plane (height) at a time. A run
    // along x extends down z while the next row repeats it exactly.
    let mut used = [false; CELLS * CELLS];
    let mut plane = 0usize;
    while plane < CHU {
        unsafe { MESH_PLANE_START[PL_OFF[2] + plane] = n as u16 };
        let mut j = 0;
        while j < CELLS {
            let mut i = 0;
            while i < CELLS {
                let b = cell_b[j * CELLS + i];
                if used[j * CELLS + i]
                    || cell_h[j * CELLS + i] as usize != plane
                    || unsafe { BCLASS[b as usize] } & CLS_MESH == 0
                {
                    i += 1;
                    continue;
                }
                let mut run = 1;
                while i + run < CELLS
                    && !used[j * CELLS + i + run]
                    && cell_h[j * CELLS + i + run] as usize == plane
                    && cell_b[j * CELLS + i + run] == b
                    && run * 2 + 2 <= MAX_MERGE
                {
                    run += 1;
                }
                let mut rows = 1;
                'grow: while j + rows < CELLS && rows * 2 + 2 <= MAX_MERGE_H {
                    let mut k = 0;
                    while k < run {
                        let c = (j + rows) * CELLS + i + k;
                        if used[c] || cell_h[c] as usize != plane || cell_b[c] != b {
                            break 'grow;
                        }
                        k += 1;
                    }
                    rows += 1;
                }
                let mut r = 0;
                while r < rows {
                    let mut k = 0;
                    while k < run {
                        used[(j + r) * CELLS + i + k] = true;
                        k += 1;
                    }
                    r += 1;
                }
                if n < MAX_FACES {
                    unsafe {
                        // Skylight rides in the AO word, as push_face stores it.
                        MESH_FACES[n] = pack(i * 2, plane, j * 2, 2, b, run * 2, rows * 2, 0);
                        MESH_AO[n] = AO_LIT as u16 | (top_light << 8);
                    }
                    n += 1;
                }
                i += run;
            }
            j += 1;
        }
        plane += 1;
    }
    unsafe { MESH_PLANE_START[PL_OFF[2] + CHU] = n as u16 };
    unsafe { MESH_DIR_START[3] = n as u16 };
    pad_plane_starts(3, 0, n);
    // dir 4: +z wall of cell (i, j) faces the lower (i, j+1); plane lz = 2j+1.
    // dir 5: -z wall faces (i, j-1); plane lz = 2j.
    let mut dir = 4usize;
    while dir < 6 {
        unsafe { MESH_DIR_START[dir] = n as u16 };
        let mut plane = 0usize;
        while plane < CWU {
            unsafe { MESH_PLANE_START[PL_OFF[dir] + plane] = n as u16 };
            let j = plane / 2;
            let on_plane = if dir == 4 {
                plane & 1 == 1 && j + 1 < CELLS
            } else {
                plane & 1 == 0 && j > 0
            };
            if on_plane {
                let mut i = 0;
                while i < CELLS {
                    let (h, b) = cell_at(i, j);
                    let (nh, _) = if dir == 4 {
                        cell_at(i, j + 1)
                    } else {
                        cell_at(i, j - 1)
                    };
                    if h > nh && n < MAX_FACES {
                        let step = (h - nh).min(MAX_MERGE_H);
                        unsafe {
                            MESH_FACES[n] = pack(i * 2, nh + 1, plane, dir, b, 2, step, 0);
                            MESH_AO[n] = AO_LIT as u16 | (top_light << 8);
                        }
                        n += 1;
                    }
                    i += 1;
                }
            }
            plane += 1;
        }
        unsafe { MESH_PLANE_START[PL_OFF[dir] + CWU] = n as u16 };
        dir += 1;
    }
    unsafe { MESH_DIR_START[6] = n as u16 };
    rebuild_plane_bounds();
    n
}

/// 2D greedy-mesh ONE face direction of chunk `s` into the scratch, from index n.
fn mesh_dir(s: usize, dir: usize, mut n: usize) -> usize {
    let (a_dim, b_dim, num_planes) = dir_dims(dir);
    if dir < 2 {
        // x-planes: a=ly, b=lz (CWU)
        let mut lx = 0;
        while lx < num_planes {
            n = greedy_plane(s, dir, lx, a_dim, b_dim, n);
            lx += 1;
        }
    } else if dir < 4 {
        // y-planes: a=lx (CWU), b=lz (CWU)
        let mut ly = 0;
        while ly < num_planes {
            n = greedy_plane(s, dir, ly, a_dim, b_dim, n);
            ly += 1;
        }
    } else {
        // z-planes: a=lx (CWU), b=ly
        let mut lz = 0;
        while lz < num_planes {
            n = greedy_plane(s, dir, lz, a_dim, b_dim, n);
            lz += 1;
        }
    }
    n
}

/// Give slot `p` an arena region of at least `n` faces and return how many
/// faces it can hold (`n`, unless the arena is full even after compacting).
///
/// A region that already fits is kept, so an edit that changes a few faces
/// rewrites in place. Otherwise the slot's old region is dropped (its faces
/// were already copied into the mesh scratch) and a new one is found: first
/// the lowest gap between live regions, then, failing that, the live regions
/// are slid down to the bottom of the arena and the space above them is used.
/// Regions are only ever read through POOL_BASE, so moving one is invisible
/// to the renderer and to a streaming commit already part-way through its copy.
#[inline(never)]
fn arena_alloc(p: usize, n: usize) -> usize {
    let got = arena_alloc_inner(p, n);
    #[cfg(feature = "ram-stress")]
    arena_check(p, got);
    got
}

/// Every held region inside the arena and disjoint from the others, and every
/// published slot's plane table inside its own region.
#[cfg(feature = "ram-stress")]
fn arena_check(p: usize, got: usize) {
    unsafe {
        let mut bad = 0u32;
        if (POOL_CAP[p] as usize) < got {
            bad += 1;
        }
        let mut a = 0;
        while a < POOL {
            let (ba, ca) = (POOL_BASE[a] as usize, POOL_CAP[a] as usize);
            if ca != 0 {
                if ba + ca > ARENA_FACES {
                    bad += 1;
                }
                let mut b = a + 1;
                while b < POOL {
                    let (bb, cb) = (POOL_BASE[b] as usize, POOL_CAP[b] as usize);
                    if cb != 0 && ba < bb + cb && bb < ba + ca {
                        bad += 1;
                    }
                    b += 1;
                }
            }
            a += 1;
        }
        let mut s = 0;
        while s < NCHUNKS {
            let q = CHUNKS[s].face_slot;
            if CHUNKS[s].loaded && q != NO_SLOT && q as usize != p {
                let q = q as usize;
                let (b0, c0) = (POOL_BASE[q] as usize, POOL_CAP[q] as usize);
                let mut e = 0;
                while e < PL_TOTAL {
                    let v = POOL_PLANE_START[q][e] as usize;
                    if v < b0 || v > b0 + c0 {
                        bad += 1;
                        break;
                    }
                    e += 1;
                }
            }
            s += 1;
        }
        ARENA_BAD += bad;
    }
}

#[inline(always)]
fn arena_alloc_inner(p: usize, n: usize) -> usize {
    unsafe {
        if POOL_CAP[p] as usize >= n {
            return n;
        }
        POOL_CAP[p] = 0;
        // Regions still held by released slots are free space now.
        let mut q = 0;
        while q < POOL {
            if POOL_OWNER[q] == usize::MAX {
                POOL_CAP[q] = 0;
            }
            q += 1;
        }
        // Small slack so the next edit of this chunk usually fits in place.
        let want = ((n + 32) & !15).min(ARENA_FACES);
        // Live regions in address order (at most POOL of them).
        let mut order = [0usize; POOL];
        let mut nl = 0;
        let mut q = 0;
        while q < POOL {
            if POOL_CAP[q] != 0 {
                let mut k = nl;
                while k > 0 && POOL_BASE[order[k - 1]] > POOL_BASE[q] {
                    order[k] = order[k - 1];
                    k -= 1;
                }
                order[k] = q;
                nl += 1;
            }
            q += 1;
        }
        // First fit.
        let mut cur = 0usize;
        let mut k = 0;
        while k <= nl {
            let next = if k < nl {
                POOL_BASE[order[k]] as usize
            } else {
                ARENA_FACES
            };
            if next - cur >= want {
                POOL_BASE[p] = cur as u16;
                POOL_CAP[p] = want as u16;
                return n;
            }
            if k < nl {
                cur = next + POOL_CAP[order[k]] as usize;
            }
            k += 1;
        }
        // Compact: slide every live region down, in address order, so the
        // copies never overwrite a region that has not moved yet.
        ARENA_COMPACTS += 1;
        let mut cur = 0usize;
        let mut k = 0;
        while k < nl {
            let q = order[k];
            let b = POOL_BASE[q] as usize;
            let c = POOL_CAP[q] as usize;
            if b != cur {
                let mut i = 0;
                while i < c {
                    ARENA_F[cur + i] = ARENA_F[b + i];
                    ARENA_S[cur + i] = ARENA_S[b + i];
                    i += 1;
                }
                POOL_BASE[q] = cur as u16;
                let delta = (b - cur) as u16;
                let mut e = 0;
                while e < PL_TOTAL {
                    POOL_PLANE_START[q][e] = POOL_PLANE_START[q][e].wrapping_sub(delta);
                    e += 1;
                }
            }
            cur += c;
            k += 1;
        }
        let room = ARENA_FACES - cur;
        POOL_BASE[p] = cur as u16;
        if room >= want {
            POOL_CAP[p] = want as u16;
            return n;
        }
        POOL_CAP[p] = room as u16;
        ARENA_SHORT += 1;
        room.min(n)
    }
}

/// Clamp the scratch plane table to the `n` faces the arena could take (only
/// reached when arena_alloc had to cut a mesh short).
fn clamp_plane_starts(n: usize) {
    unsafe {
        let mut q = 0;
        while q < PL_TOTAL {
            if MESH_PLANE_START[q] as usize > n {
                MESH_PLANE_START[q] = n as u16;
            }
            q += 1;
        }
        let mut d = 0;
        while d < 7 {
            if MESH_DIR_START[d] as usize > n {
                MESH_DIR_START[d] = n as u16;
            }
            d += 1;
        }
    }
}

/// Copy the finished scratch mesh into chunk `s`'s pool slot (allocating one).
#[inline(never)]
fn commit_mesh_inner(s: usize, n: usize, scan_plants: bool) {
    rebuild_plane_bounds();
    unsafe {
        let slot = alloc_slot(s);
        if slot == NO_SLOT {
            // No pool room (POOL >= the render window, so this shouldn't happen).
            // Re-dirty before bailing: stream_tick clears `dirty` when it STARTS a
            // mesh, so dropping out here silently would leave the chunk loaded,
            // in range, unmeshed and unqueued -- invisible forever, with collision
            // still working off its blocks.
            CHUNKS[s].dirty = true;
            return;
        }
        let p = slot as usize;
        let got = arena_alloc(p, n);
        if got < n {
            clamp_plane_starts(got);
        }
        let n = got;
        let base = POOL_BASE[p] as usize;
        let mut i = 0;
        while i < n {
            ARENA_F[base + i] = MESH_FACES[i];
            ARENA_S[base + i] = MESH_AO[i];
            i += 1;
        }
        let mut d = 0;
        while d < 7 {
            POOL_DIR_START[p][d] = MESH_DIR_START[d];
            d += 1;
        }
        let mut q = 0;
        while q < PL_TOTAL {
            POOL_PLANE_START[p][q] = MESH_PLANE_START[q] + base as u16;
            POOL_PLANE_BOUNDS[p][q] = MESH_PLANE_BOUNDS[q];
            q += 1;
        }
        POOL_NFACE[p] = n as u16;
        if FAR_LOD && CHUNKS[s].face_lod == 1 {
            POOL_NPLANT[p] = 0;
        } else if scan_plants {
            // Record cross-sprite plant cells from the decoded scratch. Ordinary
            // cube edits leave this list untouched; only plant/small-block edits
            // need the full scan.
            let mut np = 0usize;
            // The SPEC bitmap (layer-major, columns ascending) lists every
            // light, plant and small-block cell, kept in step by decodes and
            // edits, in the order the full cell scan found them. Shaped blocks
            // go in first, then plants, so a full list drops tufts, not doors.
            let mut pass = 0;
            while pass < 2 {
                let mut ly = 0usize;
                while ly < CHU && np < MAX_PLANTS {
                    let mut w = 0usize;
                    while w < 8 && np < MAX_PLANTS {
                        let mut m = rle::SPEC[ly][w];
                        while m != 0 && np < MAX_PLANTS {
                            let col = w * 32 + m.trailing_zeros() as usize;
                            m &= m - 1;
                            let b = MESH_SCRATCH[ly * CWU * CWU + col];
                            if if pass == 0 {
                                is_small_block(b)
                            } else {
                                is_cross_plant(b)
                            } {
                                let (lx, lz) = (col & (CWU - 1), col >> 4);
                                POOL_PLANTS[p][np] = (lx as u32)
                                    | ((ly as u32) << 4)
                                    | ((lz as u32) << 10)
                                    | ((b as u32) << 14);
                                np += 1;
                            }
                        }
                        w += 1;
                    }
                    ly += 1;
                }
                pass += 1;
            }
            POOL_NPLANT[p] = np as u16;
        }
    }
}

fn commit_mesh(s: usize, n: usize) {
    commit_mesh_inner(s, n, true);
}

fn begin_stream_commit(s: usize) -> bool {
    rebuild_plane_bounds();
    let slot = reserve_stream_slot(s);
    if slot == NO_SLOT {
        unsafe { CHUNKS[s].dirty = true };
        return false;
    }
    unsafe {
        let got = arena_alloc(slot as usize, MESH_N);
        if got < MESH_N {
            clamp_plane_starts(got);
            MESH_N = got;
        }
        MESH_COMMIT_SLOT = slot;
        MESH_COMMIT_I = 0;
        MESH_PREP = 3;
    }
    true
}

fn stream_commit_tick(s: usize, n: usize) {
    unsafe {
        if MESH_COMMIT_SLOT == NO_SLOT
            || POOL_OWNER[MESH_COMMIT_SLOT as usize] != s
            || !in_render_range(s)
        {
            CHUNKS[s].dirty = in_render_range(s);
            abort_stream_mesh();
            return;
        }
        let p = MESH_COMMIT_SLOT as usize;
        let base = POOL_BASE[p] as usize;
        let end = (MESH_COMMIT_I + STREAM_COMMIT_BATCH).min(n);
        let mut i = MESH_COMMIT_I;
        while i < end {
            ARENA_F[base + i] = MESH_FACES[i];
            ARENA_S[base + i] = MESH_AO[i];
            i += 1;
        }
        MESH_COMMIT_I = end;
        if end < n {
            return;
        }

        let mut d = 0usize;
        while d < 7 {
            POOL_DIR_START[p][d] = MESH_DIR_START[d];
            d += 1;
        }
        let mut q = 0usize;
        while q < PL_TOTAL {
            POOL_PLANE_START[p][q] = MESH_PLANE_START[q] + base as u16;
            POOL_PLANE_BOUNDS[p][q] = MESH_PLANE_BOUNDS[q];
            q += 1;
        }
        POOL_NFACE[p] = n as u16;
        let mut np = 0usize;
        while np < MESH_NPLANT {
            POOL_PLANTS[p][np] = MESH_PLANTS[np];
            np += 1;
        }
        // Sprites past the near ring are a few pixels each; the far LOD
        // carries none.
        POOL_NPLANT[p] = if FAR_LOD && CHUNKS[s].face_lod == 1 {
            0
        } else {
            MESH_NPLANT as u16
        };

        let old = CHUNKS[s].face_slot;
        CHUNKS[s].face_slot = MESH_COMMIT_SLOT;
        POOL_OWNER[p] = s;
        if old != NO_SLOT && old != MESH_COMMIT_SLOT {
            POOL_OWNER[old as usize] = usize::MAX;
        }
        MESH_COMMIT_SLOT = NO_SLOT;
        MESH_S = usize::MAX;
    }
}

/// Synchronous full remesh of chunk `s` (edits + boot). Streaming uses the
/// amortized per-direction path in `stream_tick`. Aborts any in-flight amortized
/// mesh first (it shares the scratch) and re-queues that chunk.
fn mesh_chunk(s: usize) {
    if unsafe { MESH_S != usize::MAX } {
        abort_stream_mesh();
    }
    set_mesh_lod(s);
    decode_to_mesh_scratch(s);
    build_sky_top(s, Reflow::Now); // skylight depends on the whole column, so it precedes meshing
    if FAR_LOD && unsafe { CHUNKS[s].face_lod } == 1 {
        let n = mesh_lod_tops();
        commit_mesh(s, n);
        unsafe { CHUNKS[s].dirty = false };
        return;
    }
    let mut n = 0usize;
    let mut dir = 0;
    while dir < 6 {
        unsafe { MESH_DIR_START[dir] = n as u16 };
        n = mesh_dir(s, dir, n);
        pad_plane_starts(dir, dir_dims(dir).2, n);
        dir += 1;
    }
    unsafe {
        MESH_DIR_START[6] = n as u16;
    }
    commit_mesh(s, n);
    unsafe { CHUNKS[s].dirty = false };
}

/// Queue a fast edit remesh. The block/collision state changes immediately,
/// while `mesh_edit_tick` builds the replacement mesh over several frames.
// Player edits waiting behind the one being meshed: a short FIFO so rapid
// mining gets one fast partial rebuild per block. Each queued edit starts
// only after the previous commit, so its plane-local copy always reads a
// committed mesh that already contains the earlier edits -- the correctness
// problem that used to force a slow full-rebuild fallback. Overflow (five
// edits inside ~2 frames) still falls back.
const EDIT_QN: usize = 4;
static mut EDIT_Q: [(usize, usize, usize, usize, u8, u8, bool); EDIT_QN] =
    [(0, 0, 0, 0, 0, 0, false); EDIT_QN];
static mut EDIT_Q_LEN: usize = 0;

/// True while any player-edit mesh work is outstanding; the main loop runs
/// burst streaming slices until it drains, so an edit never idles at the
/// one-slice tier with a stale mesh on screen.
pub fn edit_backlog() -> bool {
    unsafe { EDIT_MESH_S != usize::MAX || EDIT_Q_LEN > 0 }
}

#[inline(never)]
fn queue_mesh_edit(s: usize, lx: usize, ly: usize, lz: usize, old: u8, new: u8, sky_changed: bool) {
    unsafe {
        // The edit owns the shared scratch until its atomic commit. Resume any
        // interrupted streaming chunk from its dirty flag afterwards.
        if MESH_S != usize::MAX {
            abort_stream_mesh();
        }
        if EDIT_MESH_S != usize::MAX {
            // One partial is in flight: queue this edit behind it.
            if EDIT_Q_LEN < EDIT_QN {
                EDIT_Q[EDIT_Q_LEN] = (s, lx, ly, lz, old, new, sky_changed);
                EDIT_Q_LEN += 1;
            } else {
                // Queue full: the old fallback, one amortized full rebuild.
                CHUNKS[s].dirty = true;
            }
            return;
        }
        begin_mesh_edit(s, lx, ly, lz, old, new, sky_changed);
    }
}

#[inline(never)]
fn begin_mesh_edit(s: usize, lx: usize, ly: usize, lz: usize, old: u8, new: u8, sky_changed: bool) {
    unsafe {
        // A far-LOD mesh has no planes to patch: rebuild it whole.
        if CHUNKS[s].face_slot == NO_SLOT || (FAR_LOD && CHUNKS[s].face_lod == 1) {
            CHUNKS[s].dirty = true;
            EDIT_MESH_S = usize::MAX;
            return;
        }
        // Snapshot a full rebuild already owed to this chunk (an earlier
        // rapid-edit fallback, an aborted stream mesh). The partial rebuild
        // below copies unaffected plane ranges from the committed pool, which
        // predates that owed work -- so its commit must put the dirty flag
        // BACK rather than clear it, or those edits stay invisible until some
        // unrelated event re-dirties the chunk.
        EDIT_PENDING_FULL = CHUNKS[s].dirty;
        EDIT_SKY_CHANGED = sky_changed;
        EDIT_MESH_S = s;
        EDIT_MESH_LX = lx;
        EDIT_MESH_LY = ly;
        EDIT_MESH_LZ = lz;
        EDIT_MESH_PHASE = 0;
        EDIT_MESH_DECODE = 0;
        EDIT_MESH_TOP = 0;
        EDIT_LIGHT_CHANGED |= is_light_source(old) || is_light_source(new);
        EDIT_PLANTS_CHANGED |= is_cross_plant(old)
            || is_small_block(old)
            || is_cross_plant(new)
            || is_small_block(new);
    }
}

/// Advance a queued player edit by one bounded step. Greedy merging never
/// crosses a plane, so only the planes touching the edited cell can change
/// topology or AO. The other plane ranges are copied from the committed mesh.
#[inline(never)]
fn mesh_edit_tick() {
    unsafe {
        let s = EDIT_MESH_S;
        if s == usize::MAX {
            return;
        }

        if EDIT_MESH_PHASE == 0 {
            if MESH_SCRATCH_OWNER != s {
                let end = (EDIT_MESH_DECODE + EDIT_DECODE_BATCH).min(CHUNK_VOL);
                if EDIT_MESH_DECODE == 0 {
                    col_masks_reset();
                }
                let mut top = EDIT_MESH_TOP;
                decode_blocks::<false>(s, EDIT_MESH_DECODE, end, &mut top);
                EDIT_MESH_TOP = top;
                EDIT_MESH_DECODE = end;
                if end < CHUNK_VOL {
                    return;
                }
                MESH_YHI = EDIT_MESH_TOP / (CWU * CWU);
                MESH_SCRATCH_OWNER = s;
            }
            EDIT_MESH_PHASE = 1;
        }

        if EDIT_MESH_PHASE == 1 {
            set_mesh_lod(s);
            // If phase 0 re-decoded the scratch (another chunk owned it),
            // SKY_TOP and LIGHT_ROWS still describe THAT chunk -- shading the
            // rebuilt planes from a stranger's skylight heights is what made
            // whole sections go dark on an ordinary block edit. Rebuild them
            // for this chunk. Only when the scratch was already ours (and no
            // light source moved) is the single-column refresh enough.
            if EDIT_MESH_DECODE != 0 || EDIT_LIGHT_CHANGED {
                build_sky_top(s, Reflow::Later);
            } else {
                build_sky_column(EDIT_MESH_LX, EDIT_MESH_LZ);
            }
            EDIT_MESH_POOL = CHUNKS[s].face_slot as usize;
            EDIT_MESH_DIR = 0;
            EDIT_MESH_N = 0;
            EDIT_MESH_PHASE = 2;
            return;
        }

        if EDIT_MESH_PHASE == 2 {
            let dir = EDIT_MESH_DIR;
            let coords = [
                EDIT_MESH_LX,
                EDIT_MESH_LX,
                EDIT_MESH_LY,
                EDIT_MESH_LY,
                EDIT_MESH_LZ,
                EDIT_MESH_LZ,
            ];
            let mut n = EDIT_MESH_N;
            MESH_DIR_START[dir] = n as u16;
            let (a_dim, b_dim, num_planes) = dir_dims(dir);
            let off = PL_OFF[dir];
            let mut plane = 0usize;
            while plane < PL_N[dir] {
                MESH_PLANE_START[off + plane] = n as u16;
                MESH_PLANE_BOUNDS[off + plane] = 0;
                if plane < num_planes {
                    if plane.abs_diff(coords[dir]) <= 1 {
                        n = greedy_plane(s, dir, plane, a_dim, b_dim, n);
                    } else {
                        MESH_PLANE_BOUNDS[off + plane] =
                            POOL_PLANE_BOUNDS[EDIT_MESH_POOL][off + plane];
                        let old_start = POOL_PLANE_START[EDIT_MESH_POOL][off + plane] as usize;
                        let old_end = POOL_PLANE_START[EDIT_MESH_POOL][off + plane + 1] as usize;
                        let mut i = old_start;
                        while i < old_end && n < MAX_FACES {
                            MESH_FACES[n] = ARENA_F[i];
                            MESH_AO[n] = ARENA_S[i];
                            n += 1;
                            i += 1;
                        }
                    }
                }
                plane += 1;
            }
            MESH_PLANE_START[off + PL_N[dir]] = n as u16;
            EDIT_MESH_N = n;
            EDIT_MESH_DIR += 1;
            if EDIT_MESH_DIR >= 6 {
                MESH_DIR_START[6] = n as u16;
                EDIT_MESH_PHASE = 3;
            }
            return;
        }

        commit_mesh_inner(s, EDIT_MESH_N, EDIT_PLANTS_CHANGED);
        // Leave the chunk dirty -- queueing an amortized full remesh behind
        // this fast partial one -- when (a) a full rebuild was already owed
        // (the pool ranges we copied predate it), (b) the skylight column
        // moved (light changed below the edit, outside the rebuilt planes), or
        // (c) a light source changed (its radius spans many planes). The
        // partial gives instant feedback; the follow-up makes light exact.
        CHUNKS[s].dirty = EDIT_PENDING_FULL || EDIT_SKY_CHANGED || EDIT_LIGHT_CHANGED;
        EDIT_MESH_S = usize::MAX;
        EDIT_LIGHT_CHANGED = false;
        EDIT_PLANTS_CHANGED = false;
        EDIT_PENDING_FULL = false;
        EDIT_SKY_CHANGED = false;
        // Chain the next queued edit; its plane copy reads the mesh this
        // commit just published.
        if EDIT_Q_LEN > 0 {
            let (qs, qlx, qly, qlz, qold, qnew, qsky) = EDIT_Q[0];
            let mut i = 1;
            while i < EDIT_Q_LEN {
                EDIT_Q[i - 1] = EDIT_Q[i];
                i += 1;
            }
            EDIT_Q_LEN -= 1;
            begin_mesh_edit(qs, qlx, qly, qlz, qold, qnew, qsky);
        }
    }
}

// --- streaming ---

/// Generate the initial grid centred on the chunk containing (wx, wz), then
/// mesh everything (neighbours are loaded so border faces are correct).
/// Generate + mesh the boot ring around (wx, wz). `progress(done, total)` is
/// called after every generated/meshed chunk so the caller can draw a loading
/// bar (boot was ~10 seconds of black screen without one).
/// Boot prep for the menu-driven world load: block classes + centre the
/// streaming ring on the spawn. There is NO synchronous boot gen pass any
/// more -- the main menu pumps the ordinary recenter/gen_tick/stream_tick
/// machinery every frame, so the world assembles behind the menu instead of
/// behind a blocking loading bar.
#[inline(never)]
pub fn boot_prepare(wx: i32, wz: i32) {
    init_block_class();
    unsafe {
        // Stamp the non-zero defaults the statics above gave up so their
        // initializers could be all-zero (.bss) -- see EMPTY_CHUNK/ARENA_S.
        let mut i = 0;
        while i < CHUNKS.len() {
            CHUNKS[i].face_slot = NO_SLOT;
            i += 1;
        }
        let mut f = 0;
        while f < ARENA_FACES {
            ARENA_S[f] = AO_LIT as u16;
            f += 1;
        }
        let mut f = 0;
        while f < MAX_FACES {
            MESH_AO[f] = AO_LIT as u16;
            f += 1;
        }
        PLAYER_CX = floor_div(wx, CW);
        PLAYER_CZ = floor_div(wz, CW);
    }
}

/// Ensure the grid is centred on the player's chunk; (re)generate + mesh any
/// slot now holding a different chunk. Cheap when the player hasn't crossed a
/// boundary (every slot already matches its target).
/// Release pool slots whose owner chunk has left render range (re-meshes if it
/// returns). This is what keeps face RAM at POOL slots, not GRID^2.
fn free_far_slots() {
    unsafe {
        let mut p = 0;
        while p < POOL {
            let o = POOL_OWNER[p];
            if o != usize::MAX {
                if !in_render_range(o) {
                    CHUNKS[o].face_slot = NO_SLOT;
                    CHUNKS[o].dirty = true; // re-mesh on return to range
                    POOL_OWNER[p] = usize::MAX;
                } else if chunk_lod(o) != CHUNKS[o].face_lod {
                    CHUNKS[o].dirty = true; // crossed the near/far band -> re-mesh at new LOD
                }
            }
            p += 1;
        }
    }
}

/// COMPILER BARRIER: every public entry point of the streaming state
/// machines is #[inline(never)]. Twice now, fat LTO has inlined one of these
/// into a caller's hot loop and cached the static-mut state in registers
/// across iterations -- the menu pump froze the gen state machine on
/// 2026-07-30, and the shipped build packed chunks from a garbage GEN_COL
/// (an out-of-bounds panic that froze the console seconds after boot). A
/// real call boundary forces the state to memory around every entry.
#[inline(never)]
pub fn recenter(wx: i32, wz: i32) {
    let pcx = floor_div(wx, CW);
    let pcz = floor_div(wz, CW);
    unsafe {
        PLAYER_CX = pcx;
        PLAYER_CZ = pcz;
        PLAYER_BX = wx;
        PLAYER_BZ = wz;
    }
    free_far_slots(); // give back slots of chunks now out of view
                      // Start the amortized gen of at most ONE missing chunk (gen_tick fills it over
                      // ~8 frames, then it meshes; all beyond the far plane, so it loads before it's
                      // seen). Only one gen runs at a time. Cheap when nothing is missing.
    unsafe {
        if GEN_S != usize::MAX {
            return; // a gen is already in flight; finish it first
        }
    }
    // Pick the NEAREST missing chunk so the chunks the player is about to see are
    // generated before the ones at the far edge of the ring.
    let half = GRID / 2;
    let mut best_d = i32::MAX;
    let (mut best_cx, mut best_cz) = (0, 0);
    let mut j = -half;
    while j <= half {
        let mut i = -half;
        while i <= half {
            let cx = pcx + i;
            let cz = pcz + j;
            let s = slot(cx, cz);
            let ok = unsafe { CHUNKS[s].loaded && CHUNKS[s].cx == cx && CHUNKS[s].cz == cz };
            if !ok {
                let d = chunk_gap(cx, cz);
                if d < best_d {
                    best_d = d;
                    best_cx = cx;
                    best_cz = cz;
                }
            }
            i += 1;
        }
        j += 1;
    }
    if best_d != i32::MAX {
        // Start amortized gen of the nearest missing chunk (gen_tick fills it a
        // column-batch per frame). With RENDER_R one ring wider than the draw
        // distance, this chunk is beyond the far plane and finishes (gen + mesh)
        // before the player can see it -- smooth AND complete.
        let s = slot(best_cx, best_cz);
        unsafe {
            if MESH_S == s {
                abort_stream_mesh();
            }
            if MESH_SCRATCH_OWNER == s {
                MESH_SCRATCH_OWNER = usize::MAX;
            }
            if CHUNKS[s].face_slot != NO_SLOT {
                POOL_OWNER[CHUNKS[s].face_slot as usize] = usize::MAX;
                CHUNKS[s].face_slot = NO_SLOT;
            }
            CHUNKS[s].loaded = false; // air / unrendered until gen completes
            CHUNKS[s].cx = best_cx;
            CHUNKS[s].cz = best_cz;
            CHUNK_SRC_N[s] = 0;
            GEN_S = s;
            GEN_CX = best_cx;
            GEN_CZ = best_cz;
            GEN_COL = 0;
            GEN_PHASE = 0;
        }
    }
    // Last, so no line above moves: the PGO profile is keyed by line offsets.
    #[cfg(feature = "ram-stress-blk")]
    rle::self_test_once();
}

/// Recentre on (bx, bz) and finish the chunk under it before returning.
///
/// `recenter` only STARTS one amortized gen, so anything that TELEPORTS the
/// player -- respawning at a bed on the far side of the ring -- returns with
/// the destination column still ungenerated. Everything that then reads the
/// terrain there gets AIR: `surface_y` falls back to the noise height, gravity
/// finds no floor, and the chunk finally generates around a player who has
/// been falling for a second. Blocking here costs the frame a normal chunk gen
/// (~38 ticks) and only ever happens on a teleport.
#[inline(never)]
pub fn ensure_loaded(bx: i32, bz: i32) {
    // Generous: a chunk is ~38 gen ticks, and the centre chunk is the nearest
    // missing one so recenter always picks it first.
    let mut guard = 0;
    while !column_loaded(bx, bz) && guard < 4096 {
        recenter(bx, bz);
        gen_tick();
        guard += 1;
    }
}

/// Advance the in-flight chunk gen by GEN_BATCH columns; finish + publish it when
/// all columns are done. Paired with recenter, this streams terrain in without
/// ever doing a whole chunk's gen in a single frame.
#[inline(never)]
pub fn gen_tick() {
    unsafe {
        if GEN_S == usize::MAX {
            return;
        }
        let s = GEN_S;
        // Three phases, each resumable, so a chunk never lands as one lump in a
        // single frame. Publishing used to do the decoration pass AND pack all
        // 16K blocks in one go, measured at 2 vblanks -- a visible share of the
        // hitch when a chunk completed while you were walking.
        match GEN_PHASE {
            0 => {
                let (ox, oz, from) = (GEN_CX * CW, GEN_CZ * CW, GEN_COL);
                GEN_COL = StreamStack::run(|| gen_columns(ox, oz, from, GEN_BATCH));
                if GEN_COL >= CHUNK_AREA {
                    if DIM == DIM_OVERWORLD && !crate::mode::flat() {
                        scatter_ores(&mut GEN_SCRATCH, GEN_CX, GEN_CZ);
                    }
                    GEN_PHASE = 1;
                    GEN_COL = 0;
                }
            }
            1 => {
                let (cx, cz, from) = (GEN_CX, GEN_CZ, GEN_COL);
                if crate::mode::flat() && DIM == DIM_OVERWORLD {
                    GEN_COL = CHUNK_AREA;
                } else {
                    GEN_COL = StreamStack::run(|| decorate_columns(cx, cz, from, DECORATE_BATCH));
                }
                if GEN_COL >= CHUNK_AREA {
                    GEN_PHASE = 2;
                    GEN_COL = 0;
                }
            }
            _ => {
                // Multiple of 4 blocks: see pack_blocks.
                GEN_COL = pack_blocks(s, GEN_COL, PACK_BATCH);
                if GEN_COL == usize::MAX {
                    // No block RAM (rle::BLK_SHORT): drop the chunk; recenter
                    // starts it again.
                    GEN_S = usize::MAX;
                    GEN_PHASE = 0;
                    GEN_COL = 0;
                } else if GEN_COL >= CHUNK_VOL {
                    publish_chunk(s, GEN_CX, GEN_CZ);
                    GEN_S = usize::MAX;
                    GEN_PHASE = 0;
                    GEN_COL = 0;
                }
            }
        }
    }
}

/// Amortized streaming mesh: advance the in-flight chunk's mesh by a cell budget
/// per call, or claim the next dirty in-RANGE chunk. RENDER_R covers a ring 1
/// chunk WIDER than the draw distance, so a chunk meshes while it's still beyond
/// the far plane (lead time) -- the player never sees it half-built, and the cost
/// spreads over frames instead of freezing on a boundary cross.
/// `allow_claim` gates the costlier decode/light/commit stages to the first
/// slice of a frame. Plane meshing may use a second slice when the renderer's
/// measured quad load leaves room.
#[inline(never)]
pub fn stream_tick_claim(allow_claim: bool) {
    unsafe {
        ALLOW_CLAIM = allow_claim;
        StreamStack::run(stream_tick);
    }
}

/// The stack the generator and mesher run on: the whole scratchpad.
///
/// Streaming runs from the main loop after the frame's world pass and from the
/// title's world pump, never inside a render pass, so the scratchpad's other
/// users (the near clipper's polygon buffers and the face batch, see
/// main.rs) are dead while it runs. Their loops spill heavily, and a
/// scratchpad reload is one cycle where a main-RAM one stalls for about six.
/// The pack phase stays on the RAM stack: its misaligned-cursor guard prints
/// through the BIOS, which pushes onto whatever stack it is called on.
/// tools/stack_guard.py proves each call tree fits after every link.
type StreamStack = psx_rt::scratchpad::ScratchpadStack<0, 1024>;

/// Pending streaming work, split by urgency: `near` is work within one chunk of
/// the player (inside the ~21-block fog radius, so its absence is visible pop-in)
/// plus any in-flight player-edit remesh; `far` is the rest of the ring. Main
/// scales its per-frame slice count by these, so the machine spends peak budget
/// only when missing terrain could actually be seen, fills the outer ring at a
/// cheaper tier, and idles when caught up.
#[inline(never)]
pub fn stream_backlog() -> (u32, u32) {
    let mut near = 0u32;
    let mut far = 0u32;
    unsafe {
        // An in-flight edit rebuild rides the CHEAP tier: its chunk still
        // displays the pre-edit mesh, so nothing is visibly missing while the
        // partial completes -- at three slices that is ~4 frames from break to
        // visible hole, hidden behind the break animation. Charging the
        // 6-slice tier here was what pushed mining frames over the 30fps
        // quantum.
        if EDIT_MESH_S != usize::MAX {
            far += 1;
        }
        let mesh_s = MESH_S;
        let half = GRID / 2;
        let mut j = -half;
        while j <= half {
            let mut i = -half;
            while i <= half {
                let cx = PLAYER_CX + i;
                let cz = PLAYER_CZ + j;
                let s = slot(cx, cz);
                let resident = CHUNKS[s].loaded && CHUNKS[s].cx == cx && CHUNKS[s].cz == cz;
                // A re-mesh in flight (MESH_S) keeps its old face_slot visible
                // and clears dirty at claim; count it so it cannot stall at the
                // idle tier mid-build.
                let pending = !resident
                    || mesh_s == s
                    || (in_render_range(s) && (CHUNKS[s].dirty || CHUNKS[s].face_slot == NO_SLOT));
                if pending {
                    // URGENT means a hole the player could see: no mesh at all
                    // within one chunk. A re-dirty that still displays its old
                    // mesh (an edit's follow-up rebuild, an LOD flip) shows
                    // nothing wrong on screen while it waits, so it rides the
                    // cheap tier -- this is what keeps the 6-slice burst out of
                    // mining frames that are already paying for the edit.
                    let holed = !resident || CHUNKS[s].face_slot == NO_SLOT;
                    if holed && i.abs().max(j.abs()) <= 1 && chunk_gap(cx, cz) < SEE_BLOCKS {
                        near += 1;
                    } else {
                        far += 1;
                    }
                }
                i += 1;
            }
            j += 1;
        }
    }
    (near, far)
}

/// What a world that is loading is waiting on, for the loading screen.
#[derive(Copy, Clone, PartialEq, Eq)]
pub enum LoadStage {
    /// Some chunk of the ring is not generated yet.
    Terrain,
    /// Every chunk exists; the meshes are still being built.
    Meshes,
}

/// The stage of the ring around the player, from its real state: terrain until
/// every chunk of the ring is resident, meshes after that.
#[inline(never)]
#[optimize(size)] // a load, not a gameplay frame: its bytes are worth more than its cycles
pub fn load_stage() -> LoadStage {
    unsafe {
        let half = GRID / 2;
        let mut j = -half;
        while j <= half {
            let mut i = -half;
            while i <= half {
                let (cx, cz) = (PLAYER_CX + i, PLAYER_CZ + j);
                let s = slot(cx, cz);
                if !(CHUNKS[s].loaded && CHUNKS[s].cx == cx && CHUNKS[s].cz == cz) {
                    return LoadStage::Terrain;
                }
                i += 1;
            }
            j += 1;
        }
    }
    LoadStage::Meshes
}

/// How near to the player a missing chunk has to start before it is a hole he
/// could see, in blocks. The draw ends at DRAW_BLOCKS and its last two blocks are
/// solid fog, so terrain that appears there arrives as haze. The ring's new row
/// meets the player at exactly the far plane on every chunk crossing: on a
/// recorded walk 58 of the 65 frames with a hole open had it 14 to 16 blocks out,
/// and none had it nearer than 12.
const SEE_BLOCKS: i32 = crate::DRAW_BLOCKS - 2;

/// Distance in blocks from the player's column to the nearest block of chunk
/// (cx, cz), by the larger of the two axes.
#[inline(always)]
fn chunk_gap(cx: i32, cz: i32) -> i32 {
    let (bx, bz) = unsafe { (PLAYER_BX, PLAYER_BZ) };
    let dx = (cx * CW - bx).max(bx - (cx * CW + CW - 1)).max(0);
    let dz = (cz * CW - bz).max(bz - (cz * CW + CW - 1)).max(0);
    dx.max(dz)
}

static mut ALLOW_CLAIM: bool = true;

#[inline(never)]
pub fn stream_tick() {
    unsafe {
        // A torch's light that a block change has made stale is worked out first, one a frame: the
        // picture is wrong for as short a time as the frame allows.
        if ALLOW_CLAIM && torchlight::pending() && torchlight::tick() {
            return;
        }
        if EDIT_MESH_S != usize::MAX {
            // Main can call stream_tick once per simulation catch-up tick.
            // Advance player-visible edit work only on the first call so a slow
            // frame cannot multiply its own mesh cost.
            if ALLOW_CLAIM {
                mesh_edit_tick();
            }
            return;
        }
        if MESH_S == usize::MAX {
            if !ALLOW_CLAIM {
                return;
            }
            // Claim the NEAREST dirty chunk, not the first in slot order: `slot`
            // is a toroidal hash of the chunk coords, so scan order has nothing
            // to do with distance and the chunk behind you could be meshed ahead
            // of the one you are walking into.
            let mut best = usize::MAX;
            let mut best_d = i32::MAX;
            let mut s = 0;
            while s < NCHUNKS {
                if CHUNKS[s].loaded
                    && CHUNKS[s].dirty
                    && in_render_range(s)
                    && (CLAIM_ONLY == 0 || CLAIM_ONLY >> s & 1 != 0)
                {
                    let d = chunk_gap(CHUNKS[s].cx, CHUNKS[s].cz);
                    if d < best_d {
                        best_d = d;
                        best = s;
                    }
                }
                s += 1;
            }
            if best == usize::MAX {
                return;
            }
            MESH_S = best;
            MESH_DIR = 0;
            MESH_PLANE = 0;
            MESH_N = 0;
            MESH_PREP = 0;
            MESH_DECODE = 0;
            MESH_DECODE_TOP = 0;
            MESH_COMMIT_SLOT = NO_SLOT;
            MESH_COMMIT_I = 0;
            MESH_NPLANT = 0;
            MESH_NLIGHT = 0;
            MESH_LIGHT_I = 0;
            SKY_TOP = [0; CWU * CWU];
            clear_light();
            LIGHT_ORIGIN = (CHUNKS[best].cx, CHUNKS[best].cz);
            MESH_NB_DONE = false;
            MESH_DIR_START[0] = 0;
            CHUNKS[best].dirty = false;
            set_mesh_lod(best);
        }
        let s = MESH_S;
        if MESH_PREP == 0 {
            if !ALLOW_CLAIM {
                return;
            }
            let end = (MESH_DECODE + STREAM_DECODE_BATCH).min(CHUNK_VOL);
            if MESH_DECODE == 0 {
                col_masks_reset();
            }
            let mut top = MESH_DECODE_TOP;
            decode_blocks::<true>(s, MESH_DECODE, end, &mut top);
            MESH_DECODE_TOP = top;
            MESH_DECODE = end;
            if end < CHUNK_VOL {
                return;
            }
            MESH_YHI = MESH_DECODE_TOP / (CWU * CWU);
            MESH_SCRATCH_OWNER = s;
            MESH_PREP = 1;
            return;
        }
        if MESH_PREP == 1 {
            if !ALLOW_CLAIM {
                return;
            }
            if !MESH_NB_DONE {
                if FAR_LOD && CHUNKS[s].face_lod == 1 {
                    CHUNK_SRC_N[s] = 0;
                } else {
                    save_chunk_sources(s);
                }
            }
            // Far-LOD faces are all skylit: no torch light to flood.
            if !(FAR_LOD && CHUNKS[s].face_lod == 1) {
                if !MESH_NB_DONE {
                    MESH_NB_DONE = true;
                    collect_neighbour_torches(CHUNKS[s].cx, CHUNKS[s].cz);
                    return;
                }
                if MESH_LIGHT_I < MESH_NTORCH + MESH_NLIGHT {
                    if light_step(MESH_LIGHT_I, Reflow::Now) {
                        MESH_LIGHT_I += 1;
                    }
                    return;
                }
            }
            MESH_PREP = 2;
            return;
        }
        if MESH_PREP == 3 {
            if ALLOW_CLAIM {
                stream_commit_tick(s, MESH_N);
            }
            return;
        }
        // Work on local cursors and publish them once. Mutating the static
        // cursors throughout the loop let the completed-direction sentinel (6)
        // leak into the next padding call on MIPS after direction 5 finished,
        // indexing PL_N[6] and panicking the guest during traversal.
        let mut mesh_dir = MESH_DIR;
        let mut mesh_plane = MESH_PLANE;
        let mut mesh_n = MESH_N;
        let mut budget = MESH_CELL_BUDGET as i32;
        if FAR_LOD && CHUNKS[s].face_lod == 1 && mesh_dir == 0 && mesh_plane == 0 {
            // The far LOD is one 64-cell pass: finish it in this slice.
            mesh_n = mesh_lod_tops();
            mesh_dir = 6;
        }
        while mesh_dir < 6 && budget > 0 {
            let (a_dim, b_dim, num_planes) = dir_dims(mesh_dir);
            mesh_n = greedy_plane(s, mesh_dir, mesh_plane, a_dim, b_dim, mesh_n);
            budget -= (a_dim * b_dim) as i32;
            mesh_plane += 1;
            if mesh_plane >= num_planes {
                pad_plane_starts(mesh_dir, num_planes, mesh_n);
                mesh_dir += 1;
                mesh_plane = 0;
                if mesh_dir < 6 {
                    MESH_DIR_START[mesh_dir] = mesh_n as u16;
                }
            }
        }
        MESH_DIR = mesh_dir;
        MESH_PLANE = mesh_plane;
        MESH_N = mesh_n;
        if mesh_dir >= 6 {
            MESH_DIR_START[6] = mesh_n as u16;
            if !begin_stream_commit(s) {
                MESH_S = usize::MAX;
            }
        }
    }
}

// --- occlusion culling ---

/// Skip far chunks hidden behind nearer terrain.
///
/// NOTE this is currently DEAD: the call site gates on `chunk_lod(s) == 1`, and
/// LOD_R is 99, so chunk_lod never returns 1 and chunk_occluded never runs.
///
/// Do not "fix" that by widening the gate. Measured on the green spawn, which is
/// the heaviest scene we have: running chunk_occluded on every ring took world
/// faces from 971,303 to 1,807,009 and the frame from 18.6 fps to 12.7. It casts
/// five rays per chunk through surface_y, and at this draw distance that costs
/// far more than the chunks it manages to reject. It would need a much cheaper
/// occluder (a horizon/height-span test rather than ray casts) to pay for
/// itself.
// Off: it wakes with the far LOD (chunk_lod == 1) and was measured harmful.
const OCCLUSION_CULL: bool = false;

/// Solid enough to hide what's behind it. Air/water/lava/leaves see through.
#[inline]
fn occluder(b: u8) -> bool {
    b != AIR && !is_water(b) && b != LAVA && b != LEAVES
}

/// March the voxel grid from world-unit point (sx,sy,sz) toward (tx,ty,tz); true
/// if an opaque block sits between them (so the target is hidden). Skips the ends
/// (the eye's own block and the target chunk itself).
fn ray_hits_solid(sx: i32, sy: i32, sz: i32, tx: i32, ty: i32, tz: i32) -> bool {
    let dx = tx - sx;
    let dy = ty - sy;
    let dz = tz - sz;
    let span = dx.abs().max(dy.abs()).max(dz.abs());
    let steps = span / 48; // ~0.75-block sample spacing
    if steps < 3 {
        return false;
    }
    let mut i = 2;
    let lim = steps - 2;
    while i < lim {
        let x = sx + dx * i / steps;
        let y = sy + dy * i / steps;
        let z = sz + dz * i / steps;
        if occluder(get(
            floor_div(x, BLOCK),
            floor_div(y, BLOCK),
            floor_div(z, BLOCK),
        )) {
            return true;
        }
        i += 1;
    }
    false
}

/// Is chunk (cx,cz) fully hidden behind nearer terrain? Casts a ray from the eye
/// to the chunk surface at its centre + 4 corners; occluded only if EVERY ray is
/// blocked (conservative -- a single poking-out corner keeps the chunk drawn).
fn chunk_occluded(cam: &Camera, cx: i32, cz: i32) -> bool {
    let ox = cx * CW;
    let oz = cz * CW;
    let cols = [
        (ox + CW / 2, oz + CW / 2),
        (ox + 1, oz + 1),
        (ox + CW - 2, oz + 1),
        (ox + 1, oz + CW - 2),
        (ox + CW - 2, oz + CW - 2),
    ];
    let mut k = 0;
    while k < cols.len() {
        let (bx, bz) = cols[k];
        let sy = surface_y(bx, bz);
        let tx = bx * BLOCK + BLOCK / 2;
        let ty = sy * BLOCK + BLOCK / 2;
        let tz = bz * BLOCK + BLOCK / 2;
        if !ray_hits_solid(cam.x, cam.y, cam.z, tx, ty, tz) {
            return false; // this point is visible
        }
        k += 1;
    }
    true
}

// --- culled face iteration for the renderer ---

#[inline(never)]
#[export_name = "voxide_plane_in_frustum"] // placed by game/hot-text.order
fn plane_in_frustum(
    bx0: i32,
    by0: i32,
    bz0: i32,
    dir: usize,
    plane: usize,
    bounds: u32,
    far_lim: i32,
) -> u8 {
    let amin = (bounds & 127) as i32;
    let amax = ((bounds >> 7) & 127) as i32;
    let bmin = ((bounds >> 14) & 127) as i32;
    let bmax = ((bounds >> 21) & 127) as i32;
    let ac = (amin + amax) * (BLOCK / 2);
    let bc = (bmin + bmax) * (BLOCK / 2);
    let normal = (plane as i32 + ((dir & 1 == 0) as i32)) * BLOCK;
    let (x, y, z) = match dir {
        0 | 1 => (normal, ac, bc),
        2 | 3 => (ac, normal, bc),
        _ => (ac, bc, normal),
    };
    let ha = (amax - amin) * (BLOCK / 2);
    let hb = (bmax - bmin) * (BLOCK / 2);
    let long = ha.max(hb);
    let short = ha.min(hb);
    let r = long + (short * 27 + 63) / 64;
    let c = scene::transform_vertex_scheduled(Vec3I16::new(
        (bx0 + x) as i16,
        (by0 + y) as i16,
        (bz0 + z) as i16,
    ));
    if c.z + r < 0 || c.z - r > far_lim {
        return 0;
    }
    // Wholly OUTSIDE the screen cone: the same conservative sphere-vs-cone
    // test the per-face cull applies, lifted to the plane's bounding sphere
    // (nearest possible lateral offset |c|-r against the farthest possible
    // depth c.z+r). An earlier aggregate test was disabled after it rejected
    // planes with visible faces; it used a different construction. This is
    // BYTE-FOR-BYTE the per-face form, so a plane it rejects could not have
    // yielded a surviving face -- and it turns the dominant cost of the face
    // loop (iterating faces the per-face cull then discards, ~85% of all
    // iterated faces at a 28-block draw) into one MVMVA per plane.
    let zf = c.z + r;
    if (c.y.abs() - r) * PROJ_H > zf * 200 {
        return 0;
    }
    if (c.x.abs() - r) * PROJ_H > zf * crate::proj_cx() as i32 {
        return 0;
    }
    let zn = c.z - r;
    if zn > 0
        && c.z + r <= far_lim
        && (c.y.abs() + r) * PROJ_H <= zn * 200
        && (c.x.abs() + r) * PROJ_H <= zn * crate::proj_cx() as i32
    {
        2
    } else {
        1
    }
}

/// Survivors of the per-face cull wait here, in main RAM, across planes and
/// directions, and `crate::emit_faces` takes them in one call per SURV_CAP
/// faces. A call per plane meant a call per
/// 1.7 survivors on a recorded walk, and the cull loop (with plane_in_frustum)
/// and the packet builder together are bigger than the instruction cache, so
/// every call refilled both. Each entry's side word carries the face's
/// direction in bits SURV_DIR_SHIFT.. (the AO and light bits are below it: AO in
/// bits 0..=7, sky bucket and block-light tier in bits 8..=11).
const SURV_CAP: usize = MAX_FACES;
pub const SURV_DIR_SHIFT: u32 = 12;
static mut SURV_F: [u32; SURV_CAP] = [0; SURV_CAP];
static mut SURV_S: [u16; SURV_CAP] = [0; SURV_CAP];

/// The stack the per-chunk face pass (chunk_faces, emit_faces and the
/// near-cell clipper under it) and the plant pass run on: the whole
/// scratchpad (the survivors list is in main RAM, see SURV_CAP). Those loops
/// are register-starved; their spill reloads were the largest main-RAM stall
/// in the frame (about 110K cycles on the train route). The stack guard proves
/// each tree fits after every link.
pub type FaceStack = psx_rt::scratchpad::ScratchpadStack<0, 1024>;

/// Emit every cached face of every loaded chunk that passes a cheap distance
/// + frustum cull, in mesh order, through `crate::emit_faces` (see
/// chunk_faces). Returns the number of faces iterated.
pub fn for_visible_faces(cam: &Camera, count: &mut usize) -> usize {
    let mut face_work = 0usize;
    let chunk_r = 12 * BLOCK; // horizontal half-extent of a chunk, world units
    let mut s = 0;
    while s < NCHUNKS {
        let fslot = unsafe { CHUNKS[s].face_slot };
        // Only chunks with a meshed pool slot can draw (loaded-but-unmeshed and
        // out-of-range chunks have none).
        if unsafe { CHUNKS[s].loaded } && fslot != NO_SLOT {
            let p = fslot as usize;
            let cx = unsafe { CHUNKS[s].cx };
            let cz = unsafe { CHUNKS[s].cz };
            if !crate::regions::chunk_shown(cx, cz) {
                s += 1;
                continue;
            }
            let ccx = (cx * CW + CW / 2) * BLOCK;
            let ccz = (cz * CW + CW / 2) * BLOCK;
            let dxb = ccx - cam.x;
            let dzb = ccz - cam.z;
            let zc = ((dxb * cam.sy) + (dzb * cam.cy)) >> 12; // forward
            let xc = ((dxb * cam.cy) - (dzb * cam.sy)) >> 12; // right
            let visible = zc >= -chunk_r
                && zc - chunk_r <= FAR_Z
                && (zc <= 0 || (xc.abs() - chunk_r) <= zc * crate::proj_cx() as i32 / PROJ_H);
            // A far-LOD chunk holds only its top plates and the skirts between
            // height steps: few faces, and the skirts ARE its silhouette, so
            // they draw to the far plane. A near chunk's terrain sides stop at
            // FAR_SIDE_Z, its trees' sides at FAR_TREE_SIDE_Z.
            let far_lod = FAR_LOD && unsafe { CHUNKS[s].face_lod } == 1;
            let plain_lim = if far_lod { FAR_Z } else { FAR_SIDE_Z };
            let side_lim = if far_lod { FAR_Z } else { FAR_TREE_SIDE_Z };
            // Far-ring chunks: skip entirely if a ray to their surface is blocked
            // by nearer terrain (don't iterate/project a hill that's hidden behind
            // another hill). Near chunks always draw -- the ray would be too short.
            let occluded = OCCLUSION_CULL && chunk_lod(s) == 1 && chunk_occluded(cam, cx, cz);
            if visible && !occluded {
                // Keep the frame clock inside its 16-bit counter's range.
                crate::slack::mark();
                let oxw = cx * CW * BLOCK;
                let ozw = cz * CW * BLOCK;
                let (work, survivors) = unsafe {
                    FaceStack::run(|| chunk_faces(cam, p, oxw, ozw, plain_lim, side_lim))
                };
                face_work += work;
                // The cull's stack frame is gone before the packet builder
                // runs: the two together overflowed the scratchpad.
                if survivors != 0 {
                    unsafe {
                        FaceStack::run(|| {
                            crate::emit_faces(
                                core::ptr::addr_of!(SURV_F) as *const u32,
                                core::ptr::addr_of!(SURV_S) as *const u16,
                                survivors,
                                count,
                            )
                        })
                    };
                }
            }
        }
        s += 1;
    }
    face_work
}

/// One visible chunk's faces: the plane-range and per-face frustum cull, with
/// the survivors handed to `crate::emit_faces` a batch at a time. Face
/// coordinates are CHUNK-LOCAL: gte_begin_chunk notes the chunk's
/// camera-relative origin so emit_face feeds corners to COP2 as tiny i16s.
/// The per-face frustum cull runs ON THE GTE: one MVMVA of the face's bounding
/// sphere centre returns camera-space (x, -y, z) in MAC1..3.
///
/// This, plane_in_frustum and emit_faces are the per-frame hot path.
/// game/hot-text.order links them first and adjacent (hence the stable export
/// names), so their I-cache sets no longer depend on where the rest of the
/// link happens to put them.
#[inline(never)]
#[export_name = "voxide_chunk_faces"]
fn chunk_faces(
    cam: &Camera,
    p: usize,
    oxw: i32,
    ozw: i32,
    plain_lim: i32,
    side_lim: i32,
) -> (usize, usize) {
    let mut face_work = 0usize;
    // Survivors waiting for emit_faces (see SURV_CAP).
    let mut n = 0usize;
    let (surv_f, surv_s) = unsafe {
        (
            core::ptr::addr_of_mut!(SURV_F) as *mut u32,
            core::ptr::addr_of_mut!(SURV_S) as *mut u16,
        )
    };
    // Note this chunk's camera-relative origin for emit_face.
    crate::gte_begin_chunk(cam, oxw, ozw);
    // Camera-relative anchor-centre base for the MVMVA cull (the GTE
    // translation is zero; see gte_begin_chunk's crack note).
    let ccx0 = oxw + BLOCK / 2 - cam.x;
    let ccy0 = BLOCK / 2 - cam.y;
    let ccz0 = ozw + BLOCK / 2 - cam.z;
    // SAFETY: p < POOL (a meshed slot); plane ranges are absolute arena
    // indices inside this slot's region (see POOL_PLANE_START).
    let (starts, bounds_row, fp, sp) = unsafe {
        (
            POOL_PLANE_START[p].as_ptr(),
            POOL_PLANE_BOUNDS[p].as_ptr(),
            ARENA_F.as_ptr(),
            ARENA_S.as_ptr(),
        )
    };
    let mut dir = 0;
    while dir < 6 {
        // Sides and bottoms stop at `side_lim` (a tree's, or the far plane for a
        // far-LOD chunk), and past `plain_lim` only trees keep them; tops carry
        // the silhouette out to FAR_Z.
        let far_lim = if dir == 2 { FAR_Z } else { side_lim };
        let plain_lim = if dir == 2 { far_lim } else { plain_lim };
        // Visible plane sub-range for this dir: the old per-face
        // backface test compared the camera to the face's PLANE
        // coordinate only, so cutting the (plane-sorted) range is
        // exact -- and skips iterating back-facing faces at all.
        let rel = match dir {
            0 | 1 => cam.x - oxw,
            2 | 3 => cam.y,
            _ => cam.z - ozw,
        };
        let npl = PL_N[dir] as i32;
        // dir even (+axis): planes 0..=hi with hi from `cam > plane_centre`;
        // dir odd (-axis): planes lo..=npl-1 with lo from `cam < plane_centre`.
        let (lo, hi) = if dir & 1 == 0 {
            (0, floor_div(rel - BLOCK / 2 - 1, BLOCK).min(npl - 1))
        } else {
            ((floor_div(rel - BLOCK / 2, BLOCK) + 1).max(0), npl - 1)
        };
        if lo > hi {
            dir += 1;
            continue;
        }
        // Per-dir pieces of the cull sphere's centre, hoisted out of
        // the face loop: the normal axis takes +-BLOCK/2, and the
        // face's w / h half-extents land on the axes the greedy merge
        // spans (x-faces: w->y, h->z; y-faces: w->x, h->z; z-faces:
        // w->x, h->y). Masks instead of a per-face match on dir.
        let (nx, ny, nz) = match dir {
            0 => (BLOCK / 2, 0, 0),
            1 => (-BLOCK / 2, 0, 0),
            2 => (0, BLOCK / 2, 0),
            3 => (0, -BLOCK / 2, 0),
            4 => (0, 0, BLOCK / 2),
            _ => (0, 0, -BLOCK / 2),
        };
        let bx = ccx0 + nx;
        let by = ccy0 + ny;
        let bz = ccz0 + nz;
        // Opaque to LLVM, which would otherwise turn each `hw & mask` below
        // into a branch on `dir` per face (the R3000 has no conditional move).
        let x_w = crate::opaque(if dir >= 2 { !0u32 } else { 0 }) as i32;
        let y_w = !x_w;
        let y_h = crate::opaque(if dir >= 4 { !0u32 } else { 0 }) as i32;
        let z_h = !y_h;
        let off = PL_OFF[dir];
        let mut plane = lo as usize;
        while plane <= hi as usize {
            let (start, end, bounds) = unsafe {
                (
                    *starts.add(off + plane) as usize,
                    *starts.add(off + plane + 1) as usize,
                    *bounds_row.add(off + plane),
                )
            };
            if start == end {
                plane += 1;
                continue;
            }
            let mut plane_vis = if bounds == 0 {
                // The face range, not this optional cache, decides
                // whether a plane is empty.
                1
            } else {
                plane_in_frustum(
                    oxw - cam.x,
                    -cam.y,
                    ozw - cam.z,
                    dir,
                    plane,
                    bounds,
                    far_lim,
                )
            };
            // A plane that lies wholly inside the far limit but reaches past the
            // plain one still has faces to test: only its trees go on.
            if plane_vis == 2
                && plain_lim < far_lim
                && plane_in_frustum(
                    oxw - cam.x,
                    -cam.y,
                    ozw - cam.z,
                    dir,
                    plane,
                    bounds,
                    plain_lim,
                ) != 2
            {
                plane_vis = 1;
            }
            if plane_vis == 0 {
                plane += 1;
                continue;
            }
            face_work += end - start;
            // Light and AO come from the side-band word beside the
            // face. Bit 31 of the packed word used to hold light,
            // which capped it at ONE bit.
            if !FRUSTUM_CULL || plane_vis == 2 {
                // The whole plane is inside the view: every face
                // survives, straight from the pool.
                let mut k = start;
                while k < end {
                    unsafe {
                        *surv_f.add(n) = *fp.add(k);
                        *surv_s.add(n) = *sp.add(k) | ((dir as u16) << SURV_DIR_SHIFT);
                    }
                    n += 1;
                    k += 1;
                }
                plane += 1;
                continue;
            }
            let mut k = start;
            while k < end {
                let f = unsafe { *fp.add(k) };
                // View-frustum cull in camera space, BEFORE the costly
                // 4-corner perspective projection in crate::emit_faces(): drop faces
                // behind the camera, beyond far, above/below, or outside
                // the FOV cone.
                //
                // Bounding sphere of the whole merged plate, NOT its
                // min corner: a greedy face spans up to 12x12 blocks,
                // so sampling the anchor and comparing it against an
                // anchor-depth cone dropped plates whose corner sat
                // behind/beside the eye while most of the plate was
                // dead ahead -- the ground vanished from under the
                // player in terraced terrain.
                //   centre = anchor + half the face extent
                //   r      = conservative half-diagonal. For
                //            0<=short<=long, long+27/64*short bounds
                //            sqrt(long²+short²), closely following the
                //            chord to sqrt(2) without a runtime sqrt.
                let lx = (f & 15) as i32;
                let wy = ((f >> 4) & 63) as i32;
                let lz = ((f >> 10) & 15) as i32;
                let hw = ((f >> 24) & 15) as i32 * (BLOCK / 2);
                let hh = ((f >> 28) & 7) as i32 * (BLOCK / 2);
                let rw = hw + BLOCK / 2;
                let rh = hh + BLOCK / 2;
                let long = rw.max(rh);
                let short = rw.min(rh);
                let r = long + (short * 27 + 63) / 64;
                // ONE GTE MVMVA gives the sphere centre in camera
                // space exactly: c.x = screen-right, c.y = negated
                // height (the loaded Y row is negated), c.z = true
                // pitch-tilted depth.
                let c = scene::transform_vertex_scheduled(Vec3I16::new(
                    (bx + lx * BLOCK + (hw & x_w)) as i16,
                    (by + wy * BLOCK + (hw & y_w) + (hh & y_h)) as i16,
                    (bz + lz * BLOCK + (hh & z_h)) as i16,
                ));
                k += 1;
                let z2 = c.z;
                // Far cull on the sphere CENTRE, not its near point.
                // emit_face throws a face away after full GTE
                // projection when the average of its four projected
                // corner depths reaches FAR_Z -- and that average is
                // this same centre depth. Culling on `z2 - r` was
                // looser than the test the face would face anyway, so
                // every face in that band paid a full projection to be
                // discarded. A profiling pass counted 77 of 393 faces
                // a frame dying exactly there.
                if z2 + r < 0 || z2 > far_lim {
                    continue;
                }
                // Past the plain limit only a tree's sides are drawn.
                if z2 > plain_lim {
                    let block = ((f >> 17) & 127) as u8;
                    if block != LEAVES && block != WOOD {
                        continue;
                    }
                }
                // Cone tests against the sphere: compare the nearest
                // possible screen offset (|c| - r) with the FARTHEST
                // possible depth (z2 + r). Half-height 120 + the emit
                // bbox's +-80 margin = 200; half-width 160.
                // No near-exemption needed: the sphere bound is exact
                // enough that close off-axis plates survive on their
                // own (the old +-3-block escape hatch existed only to
                // paper over the min-corner sampling above).
                let zs = z2 + r;
                if zs > 0 {
                    if (c.y.abs() - r) * PROJ_H > zs * 200 {
                        continue;
                    }
                    if (c.x.abs() - r) * PROJ_H > zs * crate::proj_cx() as i32 {
                        continue;
                    }
                }
                // The side-band word is read only for faces that
                // SURVIVED the cull: it is a second uncached array,
                // so paying it per iterated face would cost on the
                // ones we throw away.
                unsafe {
                    *surv_f.add(n) = f;
                    *surv_s.add(n) = *sp.add(k - 1) | ((dir as u16) << SURV_DIR_SHIFT);
                }
                n += 1;
            }
            plane += 1;
        }
        dir += 1;
    }
    (face_work, n)
}

/// Current adaptive far radius for cross-sprite plants (main updates it when
/// the shared quad pool nears the cross-plant budget). Built shapes ignore it.
pub(crate) static mut PLANT_SPRITE_FAR_LIMIT: i32 = 11 * BLOCK;

/// Iterate visible cross-sprite plants near the camera, calling
/// `emit(block, world_x, world_y, world_z)` at each cell's min corner. Plants
/// are tiny on screen, so only chunks whose centre is within PLANT_FAR are
/// considered; the caller (render_plants) builds the X-billboard and depth-sorts
/// it into the OT. Reuses the per-chunk plant list recorded at mesh time.
pub fn for_plants<F: FnMut(u8, i32, i32, i32)>(cam: &Camera, _sprite_far: i32, mut emit: F) {
    let sprite_far = unsafe { PLANT_SPRITE_FAR_LIMIT };
    // Built shapes (slabs, fences) have to survive as far as the terrain does;
    // cross sprites do not, and main drops those per block past PLANT_SPRITE_FAR.
    const PLANT_FAR: i32 = 20 * BLOCK;
    let chunk_r = 12 * BLOCK;
    let mut s = 0;
    while s < NCHUNKS {
        let fslot = unsafe { CHUNKS[s].face_slot };
        if unsafe { CHUNKS[s].loaded } && fslot != NO_SLOT {
            let p = fslot as usize;
            let npl = unsafe { POOL_NPLANT[p] } as usize;
            if npl != 0 {
                let cx = unsafe { CHUNKS[s].cx };
                let cz = unsafe { CHUNKS[s].cz };
                if !crate::regions::chunk_shown(cx, cz) {
                    s += 1;
                    continue;
                }
                let ccx = (cx * CW + CW / 2) * BLOCK;
                let ccz = (cz * CW + CW / 2) * BLOCK;
                let dxb = ccx - cam.x;
                let dzb = ccz - cam.z;
                let zc = ((dxb * cam.sy) + (dzb * cam.cy)) >> 12; // forward depth
                let xc = ((dxb * cam.cy) - (dzb * cam.sy)) >> 12; // right
                                                                  // Near, ahead, and within the horizontal FOV cone (+ chunk half-extent).
                if zc >= -chunk_r
                    && zc - chunk_r <= PLANT_FAR
                    && (zc <= 0 || (xc.abs() - chunk_r) <= zc * crate::proj_cx() as i32 / PROJ_H)
                {
                    let ox = cx * CW * BLOCK;
                    let oz = cz * CW * BLOCK;
                    let mut k = 0;
                    while k < npl {
                        let e = unsafe { POOL_PLANTS[p][k] };
                        let lx = (e & 15) as i32;
                        let ly = ((e >> 4) & 63) as i32;
                        let lz = ((e >> 10) & 15) as i32;
                        let b = ((e >> 14) & 255) as u8;
                        let (wx, wz) = (ox + lx * BLOCK, oz + lz * BLOCK);
                        k += 1;
                        // A cross sprite farther than `sprite_far` on either axis is
                        // farther than that on the plane, and the caller drops it
                        // (its distance test is the circle); only built shapes and
                        // portals draw that far. Most of the ring's entries die
                        // here, without the caller's multiplies.
                        if !is_small_block(b)
                            && b != PORTAL
                            && b != VOID_PORTAL
                            && ((wx + BLOCK / 2 - cam.x).abs() > sprite_far
                                || (wz + BLOCK / 2 - cam.z).abs() > sprite_far)
                        {
                            continue;
                        }
                        emit(b, wx, ly * BLOCK, wz);
                    }
                }
            }
        }
        s += 1;
    }
}
