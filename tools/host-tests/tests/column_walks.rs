//! The grass sweep, the collision test and the emitter light lookup walk the packed columns
//! instead of asking for one block at a time. Each is run here against the cell-by-cell version
//! it replaced (verbatim from 1.1.3 of VoXide Deluxe) on random worlds that change under it:
//! same edits in the same order, same random draws, same answers.

mod common;

fn source_fn(source: &str, signature: &str) -> String {
    let start = source.find(signature).unwrap_or_else(|| panic!("game function {signature}"));
    let open = source[start..].find('{').expect("function body") + start;
    let mut depth = 0;
    for (offset, byte) in source.as_bytes()[open..].iter().enumerate() {
        match byte {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return source[start..=open + offset].to_owned();
                }
            }
            _ => {}
        }
    }
    panic!("unterminated game function {signature}");
}

const OLD: &str = r#"
pub fn old_grass_tick() {
    unsafe {
        let mut done = 0u32;
        while done < GRASS_CELLS_PER_TICK {
            let pos = GRASS_CURSOR;
            GRASS_CURSOR = if pos + 1 >= GRASS_SWEEP { 0 } else { pos + 1 };
            done += 1;
            let s = pos as usize / CHUNK_VOL;
            let idx = pos as usize % CHUNK_VOL;
            if !CHUNKS[s].loaded {
                continue;
            }
            let cur = rget(s, idx);
            if cur != DIRT && cur != LEAVES {
                continue;
            }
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
                continue;
            }
            // Open ground only: buried dirt under solid blocks should not creep
            // through the terrain, but shade under leaves/overhangs is fine.
            let above = get(wx, ly + 1, wz);
            if above != AIR && !is_cross_plant(above) {
                continue;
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
}
pub fn old_aabb(cx: i32, feet: i32, cz: i32, halfw: i32, height: i32) -> bool {
    let bx0 = world_to_block_x(cx - halfw);
    let bx1 = world_to_block_x(cx + halfw);
    let by0 = world_to_block_y(feet);
    let by1 = world_to_block_y(feet + height);
    let bz0 = world_to_block_z(cz - halfw);
    let bz1 = world_to_block_z(cz + halfw);
    let mut bx = bx0;
    while bx <= bx1 {
        // One extra layer below: a fence's collision column is 1.5 blocks tall
        // (here 2, so even the mobs' 1.5-block hop cannot clear it).
        let mut by = by0 - 1;
        while by <= by1 {
            let mut bz = bz0;
            while bz <= bz1 {
                let b = get_block_i32(bx, by, bz);
                if b != AIR {
                    if kind_of(b) == FENCE {
                        let top = (by + 2) * BLOCK;
                        if feet < top && feet + height > by * BLOCK {
                            return true;
                        }
                    } else if by >= by0 {
                        match shape::solid(b) {
                            shape::Solid::No => {}
                            // Slabs, stairs, doors and beds collide with their boxes
                            // only: you step onto a slab at half a block, walk under
                            // one placed overhead, and through an open door.
                            shape::Solid::Parts => {
                                if shape::body_hits(b, bx, by, bz, cx, feet, cz, halfw, height) {
                                    return true;
                                }
                            }
                            shape::Solid::Full => {
                                // Fluids and cross plants are walk-through.
                                if !is_water(b) && !is_lava(b) && !world::is_cross_plant(b) {
                                    return true;
                                }
                            }
                        }
                    }
                }
                bz += 1;
            }
            by += 1;
        }
        bx += 1;
    }
    false
}
pub fn old_emitter_tier(bx: i32, bz: i32, fx: i32, fy: i32, fz: i32) -> u16 {
    let cx = floor_div(bx, CW);
    let cz = floor_div(bz, CW);
    let s = slot(cx, cz);
    unsafe {
        if !(CHUNKS[s].loaded && CHUNKS[s].cx == cx && CHUNKS[s].cz == cz) {
            return 0;
        }
        let n = (CHUNK_SRC_N[s] as usize).min(MAX_SOURCES);
        let (ox, oz) = (cx * CW, cz * CW);
        let mut best = 0u16;
        let mut i = 0;
        while i < n {
            let v = CHUNK_SRC[s][i];
            let sx = ox + (v & 15) as i32;
            let sy = ((v >> 4) & 63) as i32;
            let sz = oz + ((v >> 10) & 15) as i32;
            let d = (fx - sx).abs() + (fy - sy).abs() + (fz - sz).abs();
            let tier = if d <= light::BRIGHT_REACH[0] {
                3u16
            } else if d <= light::BRIGHT_REACH[1] {
                2u16
            } else if d <= light::BRIGHT_REACH[2] {
                1u16
            } else {
                0u16
            };
            if tier > best {
                best = tier;
            }
            i += 1;
        }
        best
    }
}
"#;

const HARNESS: &str = r#"
#![feature(optimize_attribute)]
#![allow(static_mut_refs, dead_code, unused_unsafe)]
use psx_math::Mask64;
pub const AIR: u8 = 0;
pub const GRASS: u8 = 1;
pub const DIRT: u8 = 2;
pub const STONE: u8 = 3;
pub const LEAVES: u8 = 4;
pub const WOOD: u8 = 5;
pub const SNOW: u8 = 6;
pub const WHEAT: u8 = 7;
pub const WHEAT_RIPE: u8 = 8;
pub const SAPLING: u8 = 9;
pub const FLOWER_R: u8 = 10;
pub const FLOWER_Y: u8 = 11;
pub const TALL_GRASS: u8 = 12;
pub const FIRE: u8 = 13;
pub const PORTAL: u8 = 14;
pub const VOID_PORTAL: u8 = 15;
pub const EMBER_CAP: u8 = 16;
pub const SUGAR_CANE: u8 = 17;
pub const FENCE: u8 = 18;
pub const SLAB: u8 = 19;
pub const WATER: u8 = 20;
pub const LAVA: u8 = 21;
pub const SIGN: u8 = 22;
const KINDS: u32 = 23;
pub const BLOCK: i32 = 64;
pub const CW: i32 = 16;
pub const CH: i32 = 64;
const CWU: usize = 16;
const CHU: usize = 64;
const CHUNK_VOL: usize = CWU * CWU * CHU;
pub const GRID: i32 = 5;
const GRIDU: usize = 5;
const NCHUNKS: usize = GRIDU * GRIDU;
const GRASS_CELLS_PER_TICK: u32 = 114;
const GRASS_SWEEP: u32 = (NCHUNKS * CHUNK_VOL) as u32;
static mut GRASS_CURSOR: u32 = 0;
const MAX_SOURCES: usize = 24;
static mut CHUNK_SRC_N: [u8; NCHUNKS] = [0; NCHUNKS];
static mut CHUNK_SRC: [[u16; MAX_SOURCES]; NCHUNKS] = [[0; MAX_SOURCES]; NCHUNKS];
mod light { pub const BRIGHT_REACH: [i32; 3] = [4, 7, 10]; }
#[derive(Copy, Clone)]
struct Chunk { cx: i32, cz: i32, loaded: bool }
static mut CHUNKS: [Chunk; NCHUNKS] = [Chunk { cx: 0, cz: 0, loaded: false }; NCHUNKS];
static mut GEN_SCRATCH: [u8; CHUNK_VOL] = [0; CHUNK_VOL];

// What the sweep asks of the rest of the game, logged.
static mut WORLD_RAND: u32 = 1;
static mut TRACE: Vec<(i32, i32, i32, u8)> = Vec::new();
pub fn world_rand() -> u32 {
    unsafe {
        WORLD_RAND = WORLD_RAND.wrapping_mul(1664525).wrapping_add(1013904223);
        WORLD_RAND >> 8
    }
}
pub fn record_edit(x: i32, y: i32, z: i32, b: u8) -> bool {
    unsafe {
        TRACE.push((x, y, z, b));
        TRACE.len() % 7 != 0 // a full edit store refuses some
    }
}
pub fn give_drop(x: i32, y: i32, z: i32, b: u8, r: u32) {
    unsafe { TRACE.push((x ^ r as i32, y, z, b)) }
}
fn set(wx: i32, wy: i32, wz: i32, b: u8) {
    if wy < 0 || wy >= CH { return; }
    let (cx, cz) = (floor_div(wx, CW), floor_div(wz, CW));
    let s = slot(cx, cz);
    unsafe { if !(CHUNKS[s].loaded && CHUNKS[s].cx == cx && CHUNKS[s].cz == cz) { return; } }
    rset(s, lidx((wx - cx * CW) as usize, wy as usize, (wz - cz * CW) as usize), b);
}
fn floor_div(v: i32, d: i32) -> i32 { v.div_euclid(d) }
fn world_to_block_x(v: i32) -> i32 { floor_div(v, BLOCK) }
fn world_to_block_y(v: i32) -> i32 { floor_div(v, BLOCK) }
fn world_to_block_z(v: i32) -> i32 { floor_div(v, BLOCK) }
fn get_block_i32(x: i32, y: i32, z: i32) -> u8 { get(x, y, z) }
fn kind_of(b: u8) -> u8 { b }
fn is_water(b: u8) -> bool { b == WATER }
fn is_lava(b: u8) -> bool { b == LAVA }
mod world { pub use super::{column_any, is_cross_plant, SlotCache}; }
mod shape {
    #[derive(PartialEq)]
    pub enum Solid { No, Parts, Full }
    pub fn solid(b: u8) -> Solid {
        match b { super::SIGN => Solid::No, super::SLAB => Solid::Parts, _ => Solid::Full }
    }
    // Any pure answer will do: which cells are asked about is what is tested.
    pub fn body_hits(b: u8, x: i32, y: i32, z: i32, cx: i32, f: i32, cz: i32, w: i32, h: i32) -> bool {
        (b as i32 + x * 7 + y * 13 + z * 29 + cx + f + cz + w + h) % 3 == 0
    }
}

struct Rng(u32);
impl Rng {
    fn next(&mut self, n: u32) -> u32 {
        self.0 ^= self.0 << 13; self.0 ^= self.0 >> 17; self.0 ^= self.0 << 5;
        self.0 % n
    }
}

/// Fill slot `s` with hills, trees, plants, caves and litter, a few columns at a time as the
/// streamer does.
fn generate(s: usize, cx: i32, cz: i32, r: &mut Rng) {
    unsafe {
        CHUNKS[s] = Chunk { cx, cz, loaded: false };
        GEN_SCRATCH = [AIR; CHUNK_VOL];
        let base = 8 + r.next(35) as usize;
        for col in 0..256usize {
            let top = base + r.next(4) as usize;
            for y in 0..top {
                GEN_SCRATCH[y * 256 + col] = if y + 4 < top { STONE } else { DIRT };
            }
            GEN_SCRATCH[top * 256 + col] = [GRASS, DIRT, SNOW, GRASS, DIRT, WATER][r.next(6) as usize];
            if r.next(4) == 0 { GEN_SCRATCH[(top + 1) * 256 + col] = 7 + r.next(16) as u8; }
            if r.next(9) == 0 {
                let y = top + 3 + r.next(4) as usize;
                GEN_SCRATCH[y * 256 + col] = LEAVES;
                GEN_SCRATCH[(y + 1) * 256 + col] = LEAVES;
                if r.next(5) == 0 { for k in top + 1..y { GEN_SCRATCH[k * 256 + col] = WOOD; } }
            }
            for _ in 0..r.next(3) {
                GEN_SCRATCH[r.next(64) as usize * 256 + col] = r.next(KINDS) as u8;
            }
        }
        for step in 0..4 { assert!(rle::pack_cols(s, step * 64, step * 64 + 64)); }
        CHUNKS[s].loaded = r.next(12) != 0;
        CHUNK_SRC_N[s] = r.next(MAX_SOURCES as u32 + 1) as u8;
        for k in 0..MAX_SOURCES { CHUNK_SRC[s][k] = r.next(65536) as u16; }
    }
}

fn build(seed: u32) -> Rng {
    let mut r = Rng(seed);
    unsafe {
        rle::reset();
        GRASS_CURSOR = r.next(GRASS_SWEEP);
        WORLD_RAND = seed;
        TRACE = Vec::new();
    }
    for cz in -3..2 { for cx in -3..2 { generate(slot(cx, cz), cx, cz, &mut r); } }
    r
}

/// `ticks` ticks of `tick` with edits, whole-column edits and chunk reloads between them, half
/// of them in the chunk under the cursor. Returns the log, the cursor, the random state and
/// every cell.
fn sweep(seed: u32, ticks: usize, tick: fn()) -> (Vec<(i32, i32, i32, u8)>, u32, u32, Vec<u8>) {
    let mut r = build(seed);
    unsafe {
        for _ in 0..ticks {
            tick();
            TRACE.push((GRASS_CURSOR as i32, WORLD_RAND as i32, 0, 255));
            let s = if r.next(2) == 0 { GRASS_CURSOR as usize / CHUNK_VOL } else { r.next(25) as usize };
            let (cx, cz) = (CHUNKS[s].cx, CHUNKS[s].cz);
            match r.next(40) {
                0..=7 => {
                    let near = (GRASS_CURSOR as usize % CHUNK_VOL + r.next(900) as usize) % CHUNK_VOL;
                    if CHUNKS[s].loaded { rset(s, near, r.next(KINDS) as u8); }
                }
                8 => if CHUNKS[s].loaded {
                    let m = (r.next(1 << 16) as u64) << r.next(48);
                    rle::rset_mask(s, r.next(256) as usize, m, AIR);
                },
                9 if r.next(8) == 0 => generate(s, cx, cz, &mut r),
                10 if r.next(8) == 0 => CHUNKS[s].loaded = !CHUNKS[s].loaded,
                _ => {}
            }
        }
        let mut cells = Vec::new();
        for s in 0..NCHUNKS { for i in 0..CHUNK_VOL { cells.push(rget(s, i)); } }
        (core::mem::take(&mut TRACE), GRASS_CURSOR, WORLD_RAND, cells)
    }
}

fn main() {
    let mut edits = 0;
    for seed in 1..=12u32 {
        let old = sweep(seed * 7919, 9000, old_grass_tick);
        let new = sweep(seed * 7919, 9000, grass_tick);
        assert!(old.0 == new.0, "seed {seed}: edits, order or draws differ");
        assert!(old.1 == new.1 && old.2 == new.2 && old.3 == new.3, "seed {seed}: state differs");
        edits += old.0.iter().filter(|e| e.3 != 255).count();
    }
    assert!(edits > 1000, "the sweep did too little to prove anything: {edits}");
    let (mut hits, mut asks) = (0, 0);
    let mut tiers = [0; 4];
    for seed in 1..=6u32 {
        let mut r = build(seed * 104729);
        for _ in 0..200_000 {
            let mut at = || (r.next(5 * 16 * 64 + 400) as i32) - 3 * 16 * 64 - 200;
            let (x, z) = (at(), at());
            let y = r.next(70 * 64) as i32 - 3 * 64;
            let (w, h) = (8 + r.next(120) as i32, 8 + r.next(500) as i32);
            let old = old_aabb(x, y, z, w, h);
            assert_eq!(old, aabb_collides_dims(x, y, z, w, h), "box {x} {y} {z} {w} {h}");
            hits += old as u32;
            asks += 1;
            let (bx, by, bz) = (x >> 6, y >> 6, z >> 6);
            let (fx, fy, fz) = (bx + r.next(3) as i32 - 1, by + r.next(3) as i32 - 1, bz + r.next(3) as i32 - 1);
            let t = old_emitter_tier(bx, bz, fx, fy, fz);
            assert_eq!(t, emitter_tier_at(&mut SlotCache::NEW, bx, bz, fx, fy, fz));
            tiers[t as usize] += 1;
        }
    }
    assert!(hits > asks / 20 && hits < asks, "{hits} of {asks}");
    assert!(tiers.iter().all(|n| *n > 1000), "{tiers:?}");
    println!("equal: {edits} sweep edits, {hits}/{asks} boxes hit, tiers {tiers:?}");
}
"#;

#[test]
fn column_walks_answer_as_the_cell_by_cell_versions() {
    let root = common::root();
    let read = |p: &str| std::fs::read_to_string(root.join(p)).expect("game source");
    let (world, rle, main) = (read("game/src/world.rs"), read("game/src/world/rle.rs"), read("game/src/main.rs"));
    let mut program = String::from(HARNESS);
    for f in [
        "fn is_cross_plant(", "fn lidx(", "fn slot(cx: i32", "fn column_loaded(", "fn get(",
        "fn has_neighbour(", "fn has_wood_nearby(", "fn grass_tick(", "fn grass_cell(",
        "fn column_any(", "fn emitter_tier_at(",
    ] {
        program.push_str("\npub ");
        program.push_str(&source_fn(&world, f));
    }
    for part in ["pub struct SlotCache", "impl SlotCache"] {
        program.push_str(&source_fn(&world, part));
        program.push('\n');
    }
    program.push_str("\npub ");
    program.push_str(&source_fn(&main, "fn aabb_collides_dims("));
    program.push_str(OLD);
    // The column store as it is, up to its mesher half.
    let end = rle.find("/// The cells `y0..y1` (at most 32 of them)").expect("rle.rs split point");
    program.push_str("\nuse rle::{rget, rset};\nconst CLS_MESH: u8 = 1;\nstatic BCLASS: [u8; 256] = [0; 256];\nmod rle {\n");
    let store = &rle[rle.find("use super::*;").expect("rle.rs head")..end];
    program.push_str(store);
    program.push_str("\npub fn reset() { unsafe { RCAP = [0; NCHUNKS]; GRASS_SLOT = NO_GRASS_SLOT; } }\n}\n");
    let scratch = common::Scratch::new("vox-column-walks-");
    let out = common::compile_and_run(&scratch, &program, &["--edition", "2021", "-O", "-Cdebug-assertions=on"], &[], &root);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.starts_with("equal: "), "{text}");
    println!("{text}");
}
