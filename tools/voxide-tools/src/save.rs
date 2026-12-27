//! Host-side memory-card save inspector and edit-store vacuum.
//!
//! Reads raw 128 KiB PS1 memory-card images (`.mcd`/`.mcr`) through `psx-mc`,
//! walks the packed VOXS edit section (v16..=v26) the same way the console
//! does, and reports record/cell/header/block statistics. The vacuum repacks
//! the box cells with a global greedy pass (preserving line records and
//! protected chunks) and writes the result back into the card image only when
//! the record count strictly improves.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;

use psx_mc::{
    Block, Card, Error as McError, RamCard, CARD_SIZE, DATA_BLOCKS, FRAME_SIZE, MAX_NAME_LEN,
};

/// World card file name prefix (`BESLES-00000VOXIDE01`..`99`).
const WORLD_PREFIX: &[u8] = b"BESLES-00000VOXIDE";
/// File title written by the game.
const WORLD_TITLE: &str = "VOXIDE";
const MAGIC: &[u8; 4] = b"VOXS";
const REGION_MAGIC: &[u8; 4] = b"VOXR";
const REGION_HDR: usize = 12;
const MAX_VERSION: u16 = 26;
const BLOCK_KINDS: usize = 128;
const TAMED_CAP: usize = 4;
const MAX_CHESTS: usize = 24;
const MAX_FURNACES: usize = 8;
const CHUNK_REC: usize = 7;
const RUN: u16 = 0x8000;
const BOX: u16 = 0x4000;
const WBOX: u16 = RUN | BOX;
const PROTECTED: u16 = 0x8000;
const LINE_MARK: u32 = 0xF;
const RIBBON_MARK: u32 = 0x1;
const CHUNKS: usize = 256;
const FILES: usize = 6;
const REGIONS_MAX: usize = 4;
const REGION_NAMES: [[&str; 2]; FILES] = [
    ["BESLES-00000VOXR0A", "BESLES-00000VOXR0B"],
    ["BESLES-00000VOXR1A", "BESLES-00000VOXR1B"],
    ["BESLES-00000VOXR2A", "BESLES-00000VOXR2B"],
    ["BESLES-00000VOXR3A", "BESLES-00000VOXR3B"],
    ["BESLES-00000VOXNFA", "BESLES-00000VOXNFB"],
    ["BESLES-00000VOXVDA", "BESLES-00000VOXVDB"],
];
const LINE_DIRS: [(i32, i32, i32); 10] = [
    (1, 0, 1),
    (1, 0, -1),
    (1, 1, 0),
    (1, -1, 0),
    (1, 1, 1),
    (1, 1, -1),
    (1, -1, 1),
    (1, -1, -1),
    (0, 1, 1),
    (0, -1, 1),
];
const OFF_INV: usize = 52;
const OFF_EXTRA: usize = OFF_INV + BLOCK_KINDS * 2;
const OFF_WORLD: usize = OFF_EXTRA + 40;
const WOLF_REC: usize = 16;
const WORLD_BYTES: usize = 20 + TAMED_CAP * WOLF_REC;
const WEATHER_BYTES: usize = 20;
const EQUIP_BYTES: usize = 24;
const OFF_REGION: usize = OFF_WORLD + WORLD_BYTES + WEATHER_BYTES + EQUIP_BYTES;
const REGION_BYTES: usize = 8;
const OFF_NAME: usize = OFF_REGION + REGION_BYTES;
const NAME_BYTES: usize = 8;
const CHEST_BITS: usize = BLOCK_KINDS / 8;
/// v25/v26 slot records: one 27-slot chest is 27 four-byte stacks.
const SLOT_RECORD_BYTES: usize = 4;
const CHEST_SLOTS: usize = 27;
const CHEST_SLOTS_BYTES: usize = CHEST_SLOTS * SLOT_RECORD_BYTES;
const MAX_EXT: i32 = 127;

/// Which packed record shape a record uses.
#[derive(Copy, Clone, Debug)]
pub enum RecordKind {
    /// Single-cell local record (3 B).
    Single,
    /// Chunk-local x-run (4 B).
    Run,
    /// Chunk-local box (5 B).
    LocalBox,
    /// World-coordinate box (6 B).
    WorldBox,
    /// World-coordinate diagonal line (6 B).
    Line,
    /// World-coordinate diagonal ribbon (6 B, v24).
    Ribbon,
}

impl RecordKind {
    fn index(self) -> usize {
        match self {
            RecordKind::Single => 0,
            RecordKind::Run => 1,
            RecordKind::LocalBox => 2,
            RecordKind::WorldBox => 3,
            RecordKind::Line => 4,
            RecordKind::Ribbon => 5,
        }
    }
}

/// Statistics for one packed edit section.
#[derive(Clone, Debug, Default)]
pub struct EditStats {
    /// Payload version.
    pub version: u16,
    /// Total records.
    pub records: usize,
    /// Total cells reconstructed by the records.
    pub cells: usize,
    /// Card bytes used by the edit section.
    pub edit_bytes: usize,
    /// Chunk headers, including protected-only headers.
    pub headers: usize,
    /// Chunk headers that actually hold records.
    pub home_chunks: usize,
    /// Headers carrying the protected flag.
    pub protected: usize,
    /// Record counts by shape kind.
    pub by_kind: [usize; 6],
    /// Record counts per dimension.
    pub by_dim_records: [usize; 3],
    /// Cell counts per dimension.
    pub by_dim_cells: [usize; 3],
    /// Record counts per block id.
    pub by_block_records: BTreeMap<u8, usize>,
    /// Cell counts per block id.
    pub by_block_cells: BTreeMap<u8, usize>,
    /// Largest record count in one home chunk.
    pub max_chunk_records: usize,
    /// `(dimension, chunk x, chunk z)` of that chunk.
    pub max_chunk: (u8, i32, i32),
}

/// One line record decoded from a packed edit section.
#[derive(Copy, Clone, Debug)]
struct LineRec {
    dim: u8,
    x0: i32,
    y0: i32,
    z0: i32,
    dir: usize,
    len: i32,
    blk: u8,
    kind: u8,
}

/// One box record produced by the vacuum packer.
#[derive(Copy, Clone, Debug)]
struct OutBox {
    dim: u8,
    x0: i32,
    y0: i32,
    z0: i32,
    x1: i32,
    y1: i32,
    z1: i32,
    blk: u8,
}

/// Parsed packed edit section with enough state to repack it.
#[derive(Debug, Default)]
struct ParsedEdits {
    stats: EditStats,
    cells: HashMap<(u8, i32, i32, i32), u8>,
    line_cells: HashSet<(u8, i32, i32, i32)>,
    lines: Vec<LineRec>,
    protected: BTreeSet<(u8, i32, i32)>,
}

/// Report for one inspected world or region edit file.
#[derive(Clone, Debug)]
pub struct WorldReport {
    /// Card file name.
    pub file: String,
    /// Blocks occupied by the file on the card.
    pub blocks: u16,
    /// Payload byte length.
    pub payload_bytes: usize,
    /// VOXS version (0 for region files).
    pub version: u16,
    /// World display name, when present.
    pub name: String,
    /// Saved player dimension.
    pub dim: u8,
    /// Number of region files this world uses (0/1 = edits in main save).
    pub regions: u8,
    /// Edit statistics, when the file has a packed edit section.
    pub edits: Option<EditStats>,
    /// Region file index for `VOXR*` files.
    pub region_file: Option<u8>,
    /// Set when the tool could not decode the file.
    pub note: Option<String>,
}

/// Report for one edited card file after vacuum.
#[derive(Clone, Debug)]
pub struct VacuumReport {
    /// Card file name.
    pub file: String,
    /// Records before repacking.
    pub before_records: usize,
    /// Records after repacking (equal to before if kept).
    pub after_records: usize,
    /// Cells before/after (unchanged).
    pub cells: usize,
    /// Card bytes before/after for the edit section.
    pub before_bytes: usize,
    /// Card bytes after.
    pub after_bytes: usize,
    /// Headers before/after.
    pub before_headers: usize,
    /// Headers after.
    pub after_headers: usize,
    /// Whether the stored bytes were kept because the repack was not smaller.
    pub kept_stored: bool,
}

/// Thin borrowed card device so `Card` can run over a `RamCard` image.
struct CardRef<'a>(&'a mut RamCard);

impl Block for CardRef<'_> {
    fn read_frame(&mut self, frame: u16, out: &mut [u8; FRAME_SIZE]) -> psx_mc::Result<()> {
        self.0.read_frame(frame, out)
    }
    fn write_frame(&mut self, frame: u16, data: &[u8; FRAME_SIZE]) -> psx_mc::Result<()> {
        self.0.write_frame(frame, data)
    }
}

fn mc_err(e: McError) -> String {
    format!("{e:?}")
}

fn list_files(dev: &mut RamCard) -> Result<Vec<(String, u16)>, String> {
    let mut out = Vec::new();
    let mut entries = [psx_mc::Entry {
        name: [0; MAX_NAME_LEN + 1],
        name_len: 0,
        blocks: 0,
    }; DATA_BLOCKS];
    let n = Card::new(CardRef(dev))
        .list(&mut entries)
        .map_err(mc_err)?;
    for e in &entries[..n] {
        out.push((e.name().to_string(), e.blocks as u16));
    }
    Ok(out)
}

fn read_file(dev: &mut RamCard, name: &str) -> Result<Vec<u8>, String> {
    let mut buf = vec![0u8; 256];
    loop {
        match Card::new(CardRef(dev)).read(name, &mut buf) {
            Ok(n) => {
                buf.truncate(n);
                return Ok(buf);
            }
            Err(McError::BufferTooSmall) => buf.resize(buf.len() * 2, 0),
            Err(e) => return Err(format!("{name}: read failed: {}", mc_err(e))),
        }
    }
}

fn write_file(dev: &mut RamCard, name: &str, data: &[u8]) -> Result<(), String> {
    Card::new(CardRef(dev))
        .write_in_place(name, WORLD_TITLE, data)
        .map_err(|e| format!("{name}: write failed: {}", mc_err(e)))
}

fn is_world_name(name: &str) -> bool {
    let b = name.as_bytes();
    b.len() == MAX_NAME_LEN
        && &b[..18] == WORLD_PREFIX
        && b[18].is_ascii_digit()
        && b[19].is_ascii_digit()
        && &b[18..] != b"00"
}

fn get_u16(b: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes([*b.get(o)?, *b.get(o + 1)?]))
}

fn put_u16(b: &mut [u8], o: usize, v: u16) {
    b[o..o + 2].copy_from_slice(&v.to_le_bytes());
}

fn cell_idx(lx: usize, y: usize, lz: usize) -> u16 {
    ((y as u16) << 8) | ((lz as u16) << 4) | lx as u16
}

fn decode_cell(c: u16) -> (usize, usize, usize) {
    (
        (c & 15) as usize,
        (c >> 8) as usize,
        ((c >> 4) & 15) as usize,
    )
}

/// Where a VOXS version keeps its sections (mirrors game/src/save.rs).
struct Layout {
    counts: usize,
    hdr: usize,
    pos: usize,
    packed: bool,
    slots: bool,
}

fn layout(version: u16) -> Result<Layout, String> {
    if version < 16 || version > MAX_VERSION || version == 14 || version == 15 {
        return Err(format!(
            "unsupported VOXS version {version} (tool handles packed v16..=v{MAX_VERSION})"
        ));
    }
    let extras = version >= 3;
    let hunger = version >= 8;
    let durability = version >= 9;
    let world = version >= 10;
    let weather = version >= 11;
    let equip = version >= 12;
    let counts = OFF_EXTRA
        + if extras { 8 } else { 0 }
        + if hunger { 8 } else { 0 }
        + if durability { 24 } else { 0 }
        + if world { WORLD_BYTES } else { 0 }
        + if weather { WEATHER_BYTES } else { 0 }
        + if equip { EQUIP_BYTES } else { 0 }
        + if version >= 15 { REGION_BYTES } else { 0 }
        + if version >= 17 { NAME_BYTES } else { 0 }
        + if version >= 18 { 1 } else { 0 };
    let _ = (world, version >= 18, version >= 19);
    Ok(Layout {
        counts,
        hdr: counts + 4,
        pos: if version >= 4 { 8 } else { 6 },
        packed: version >= 15,
        slots: version >= 25,
    })
}

/// Skip the chest/furnace sections and return the edits offset, or None.
fn edits_offset(payload: &[u8], l: &Layout) -> Option<usize> {
    if payload.len() < l.hdr {
        return None;
    }
    let chests = *payload.get(l.counts)? as usize;
    let furnaces = *payload.get(l.counts + 1)? as usize;
    if chests > MAX_CHESTS || furnaces > MAX_FURNACES {
        return None;
    }
    let mut at = l.hdr;
    for _ in 0..chests {
        if l.slots {
            at += l.pos + CHEST_SLOTS_BYTES;
        } else if l.packed {
            let bits = payload.get(at + l.pos..at + l.pos + CHEST_BITS)?;
            let held: usize = bits.iter().map(|b| b.count_ones() as usize).sum();
            at += l.pos + CHEST_BITS + held * 2;
        } else {
            at += l.pos + BLOCK_KINDS * 2;
        }
        if at > payload.len() {
            return None;
        }
    }
    at += furnaces * (l.pos + 10);
    (at <= payload.len()).then_some(at)
}

fn add_cell(
    parsed: &mut ParsedEdits,
    dim: u8,
    x: i32,
    y: i32,
    z: i32,
    blk: u8,
    line: bool,
) -> Result<(), String> {
    if y < 0 || y >= 64 || !(0..=2).contains(&dim) {
        return Err(format!("cell out of range: d{dim} {x},{y},{z}"));
    }
    let key = (dim, x, y, z);
    if parsed.cells.insert(key, blk).is_some() {
        return Err(format!("overlapping edit records at d{dim} {x},{y},{z}"));
    }
    if line {
        parsed.line_cells.insert(key);
    }
    parsed.stats.cells += 1;
    parsed.stats.by_dim_cells[dim as usize] += 1;
    *parsed.stats.by_block_cells.entry(blk).or_insert(0) += 1;
    Ok(())
}

fn count_record(
    parsed: &mut ParsedEdits,
    dim: u8,
    blk: u8,
    kind: RecordKind,
    chunk_records: &mut usize,
) {
    let s = &mut parsed.stats;
    s.records += 1;
    s.by_kind[kind.index()] += 1;
    s.by_dim_records[dim as usize] += 1;
    *s.by_block_records.entry(blk).or_insert(0) += 1;
    *chunk_records += 1;
}

fn add_box_cells(
    parsed: &mut ParsedEdits,
    dim: u8,
    x0: i32,
    y0: i32,
    z0: i32,
    x1: i32,
    y1: i32,
    z1: i32,
    blk: u8,
) -> Result<(), String> {
    let mut y = y0;
    while y <= y1 {
        let mut z = z0;
        while z <= z1 {
            let mut x = x0;
            while x <= x1 {
                add_cell(parsed, dim, x, y, z, blk, false)?;
                x += 1;
            }
            z += 1;
        }
        y += 1;
    }
    Ok(())
}

fn parse_packed(src: &[u8]) -> Result<(ParsedEdits, usize), String> {
    let validated = crate::edits::Edits::validate_packed(src)
        .ok_or_else(|| "validate_packed rejected the edit section".to_string())?;
    let mut parsed = ParsedEdits::default();
    let chunks = get_u16(src, 0).ok_or("short edit section")? as usize;
    if chunks > CHUNKS {
        return Err(format!("{chunks} chunk headers (max {CHUNKS})"));
    }
    let mut at = 2usize;
    let mut c = 0usize;
    while c < chunks {
        let dim = *src.get(at).ok_or("short chunk header")?;
        let cx = get_u16(src, at + 1).ok_or("short chunk header")? as i16 as i32;
        let cz = get_u16(src, at + 3).ok_or("short chunk header")? as i16 as i32;
        let raw = get_u16(src, at + 5).ok_or("short chunk header")?;
        let records = (raw & !PROTECTED) as usize;
        let protected = raw & PROTECTED != 0;
        at += CHUNK_REC;
        if dim > 2 {
            return Err(format!("bad dimension {dim}"));
        }
        parsed.stats.headers += 1;
        if records > 0 {
            parsed.stats.home_chunks += 1;
        }
        if protected {
            parsed.stats.protected += 1;
            parsed.protected.insert((dim, cx, cz));
        }
        let mut chunk_records = 0usize;
        let mut r = 0usize;
        while r < records {
            let tag = get_u16(src, at).ok_or("short record tag")?;
            let blk = *src.get(at + 2).ok_or("short record block")?;
            if tag & WBOX == WBOX {
                let v = *src.get(at + 3).ok_or("short world record")? as u32
                    | ((*src.get(at + 4).ok_or("short world record")? as u32) << 8)
                    | ((*src.get(at + 5).ok_or("short world record")? as u32) << 16);
                at += 6;
                let lx = (tag & 15) as i32;
                let lz = ((tag >> 4) & 15) as i32;
                let y0 = ((tag >> 8) & 0x3F) as i32;
                let x0 = cx * 16 + lx;
                let z0 = cz * 16 + lz;
                let marker = v >> 20;
                if marker == LINE_MARK || marker == RIBBON_MARK {
                    let ribbon = marker == RIBBON_MARK;
                    let kind = if ribbon {
                        if v & 0x00F800 != 0 {
                            return Err("ribbon spare bits set".to_string());
                        }
                        let t = (((v >> 7) & 0xF) as u8) + 1;
                        if t < 2 {
                            return Err("ribbon thickness below 2".to_string());
                        }
                        t
                    } else {
                        if v & 0x00FF80 != 0 {
                            return Err("line spare bits set".to_string());
                        }
                        1
                    };
                    let dir = ((v >> 16) & 0xF) as usize;
                    if dir >= LINE_DIRS.len() || (ribbon && !(dir <= 3 || dir >= 8)) {
                        return Err(format!("bad line/ribbon direction {dir}"));
                    }
                    let len = ((v & 0x7F) as i32) + 2;
                    let (sx, sy, sz) = LINE_DIRS[dir];
                    let y1 = y0 + sy * (len - 1);
                    if y1 < 0 || y1 >= 64 {
                        return Err("line leaves height range".to_string());
                    }
                    count_record(
                        &mut parsed,
                        dim,
                        blk,
                        if ribbon { RecordKind::Ribbon } else { RecordKind::Line },
                        &mut chunk_records,
                    );
                    parsed.lines.push(LineRec {
                        dim,
                        x0,
                        y0,
                        z0,
                        dir,
                        len,
                        blk,
                        kind,
                    });
                    let axis = if sx == 0 { 0 } else if sy == 0 { 1 } else { 2 };
                    let base = match axis { 0 => x0, 1 => y0, _ => z0 };
                    let thick = if ribbon { kind as i32 } else { 1 };
                    let mut t = 0;
                    while t < len {
                        let bx = x0 + sx * t;
                        let by = y0 + sy * t;
                        let bz = z0 + sz * t;
                        let mut k = 0;
                        while k < thick {
                            let (x, y, z) = match axis {
                                0 => (bx + k, by, bz),
                                1 => (bx, by + k, bz),
                                _ => (bx, by, bz + k),
                            };
                            let _ = base;
                            add_cell(&mut parsed, dim, x, y, z, blk, true)?;
                            k += 1;
                        }
                        t += 1;
                    }
                } else if marker == 0 {
                    let ex = (v & 0x7F) as i32;
                    let ez = ((v >> 7) & 0x7F) as i32;
                    let y1 = ((v >> 14) & 0x3F) as i32;
                    if y1 < y0 {
                        return Err("world box ends above its start".to_string());
                    }
                    count_record(&mut parsed, dim, blk, RecordKind::WorldBox, &mut chunk_records);
                    add_box_cells(&mut parsed, dim, x0, y0, z0, x0 + ex, y1, z0 + ez, blk)?;
                } else {
                    return Err(format!("unknown world-record marker 0x{marker:X}"));
                }
            } else if tag & RUN != 0 {
                let len = 1 + *src.get(at + 3).ok_or("short run record")? as usize;
                let first = (tag & !RUN) as usize;
                at += 4;
                count_record(&mut parsed, dim, blk, RecordKind::Run, &mut chunk_records);
                let mut idx = first;
                let end = first + len;
                while idx < end {
                    let (lx, y, lz) = decode_cell(idx as u16);
                    add_cell(&mut parsed, dim, cx * 16 + lx as i32, y as i32, cz * 16 + lz as i32, blk, false)?;
                    idx += 1;
                }
            } else if tag & BOX != 0 {
                let lo = tag & !BOX;
                let hi = get_u16(src, at + 3).ok_or("short local box")?;
                at += 5;
                let (x0l, y0, z0l) = decode_cell(lo);
                let (x1l, y1, z1l) = decode_cell(hi);
                if x0l > x1l || y0 > y1 || z0l > z1l {
                    return Err("reversed local box".to_string());
                }
                count_record(&mut parsed, dim, blk, RecordKind::LocalBox, &mut chunk_records);
                add_box_cells(
                    &mut parsed,
                    dim,
                    cx * 16 + x0l as i32,
                    y0 as i32,
                    cz * 16 + z0l as i32,
                    cx * 16 + x1l as i32,
                    y1 as i32,
                    cz * 16 + z1l as i32,
                    blk,
                )?;
            } else {
                at += 3;
                let (lx, y, lz) = decode_cell(tag);
                count_record(&mut parsed, dim, blk, RecordKind::Single, &mut chunk_records);
                add_cell(&mut parsed, dim, cx * 16 + lx as i32, y as i32, cz * 16 + lz as i32, blk, false)?;
            }
            r += 1;
        }
        if chunk_records > parsed.stats.max_chunk_records {
            parsed.stats.max_chunk_records = chunk_records;
            parsed.stats.max_chunk = (dim, cx, cz);
        }
        c += 1;
    }
    if at != validated {
        return Err(format!(
            "walk consumed {at} bytes but validator expected {validated}"
        ));
    }
    parsed.stats.edit_bytes = validated;
    Ok((parsed, validated))
}

fn parse_region(payload: &[u8], file: u8) -> Result<(ParsedEdits, usize), String> {
    if payload.len() < REGION_HDR || &payload[..4] != REGION_MAGIC {
        return Err("not a VOXR region file".to_string());
    }
    if payload[4] != file {
        return Err(format!("region file id {} (expected {file})", payload[4]));
    }
    let (parsed, n) = parse_packed(&payload[REGION_HDR..])?;
    Ok((parsed, REGION_HDR + n))
}

/// Parse a main VOXS payload and inspect its edits (and optional region files
/// are handled separately by the caller).
fn parse_world(payload: &[u8]) -> Result<(EditStats, Layout, u16, Option<(u8, [u8; FILES])>), String> {
    if payload.len() < 8 || &payload[..4] != MAGIC {
        return Err("not a VOXS world payload".to_string());
    }
    let version = get_u16(payload, 4).ok_or("short version")?;
    let l = layout(version)?;
    if payload.len() < l.hdr {
        return Err("truncated VOXS header".to_string());
    }
    let at = edits_offset(payload, &l).ok_or("malformed chest/furnace section")?;
    let (mut parsed, _edit_len) = parse_packed(&payload[at..])?;
    parsed.stats.version = version;
    // Main save split across region files: empty edits here, actual edits in
    // the referenced region files.
    let split = if version >= 16 && payload.len() > OFF_REGION {
        let regions = payload[OFF_REGION];
        if regions >= 2 {
            let mut table = [0u8; FILES];
            if payload.len() >= OFF_REGION + 2 + FILES {
                table.copy_from_slice(&payload[OFF_REGION + 2..OFF_REGION + 2 + FILES]);
            }
            Some((regions, table))
        } else {
            None
        }
    } else {
        None
    };
    Ok((parsed.stats, l, version, split))
}

/// Validate a standard VOXS world payload (packed v16..=v26) without a card.
/// Returns `(version, world name, dimension, regions)`.
pub fn validate_payload(payload: &[u8]) -> Result<(u16, String, u8, u8), String> {
    let (stats, _l, version, _split) = parse_world(payload)?;
    let (name, dim, regions) = payload_meta(payload);
    let _ = stats.version;
    Ok((version, name, dim, regions))
}

fn payload_meta(payload: &[u8]) -> (String, u8, u8) {
    let version = get_u16(payload, 4).unwrap_or(0);
    let dim = if version >= 5 { *payload.get(6).unwrap_or(&0) } else { 0 };
    let name = if version >= 17 && payload.len() >= OFF_NAME + NAME_BYTES {
        String::from_utf8_lossy(&payload[OFF_NAME..OFF_NAME + NAME_BYTES])
            .trim_end()
            .to_string()
    } else {
        String::new()
    };
    let regions = if version >= 16 && payload.len() > OFF_REGION {
        payload[OFF_REGION]
    } else {
        0
    };
    (name, dim, regions)
}

/// Inspect every (or one named) world on a raw memory-card image.
pub fn inspect_card(image: &[u8], filter: Option<&str>) -> Result<Vec<WorldReport>, String> {
    if image.len() != CARD_SIZE {
        return Err(format!(
            "card image is {} bytes; expected {CARD_SIZE}",
            image.len()
        ));
    }
    let mut dev = RamCard::from_image(image).map_err(mc_err)?;
    let files = list_files(&mut dev)?;
    let mut reports = Vec::new();
    for (name, blocks) in files {
        if let Some(f) = filter {
            if name != f {
                continue;
            }
        }
        if is_world_name(&name) {
            let payload = match read_file(&mut dev, &name) {
                Ok(p) => p,
                Err(e) => {
                    reports.push(WorldReport {
                        file: name,
                        blocks,
                        payload_bytes: 0,
                        version: 0,
                        name: String::new(),
                        dim: 0,
                        regions: 0,
                        edits: None,
                        region_file: None,
                        note: Some(e),
                    });
                    continue;
                }
            };
            let (wname, dim, regions) = payload_meta(&payload);
            match parse_world(&payload) {
                Ok((stats, _l, version, split)) => {
                    reports.push(WorldReport {
                        file: name.clone(),
                        blocks,
                        payload_bytes: payload.len(),
                        version,
                        name: wname.clone(),
                        dim,
                        regions,
                        edits: Some(stats),
                        region_file: None,
                        note: None,
                    });
                    if let Some((regions, table)) = split {
                        for file in 0..FILES {
                            let slot = table[file];
                            if slot == 0 || slot > 2 || regions as usize > REGIONS_MAX {
                                continue;
                            }
                            let rname = REGION_NAMES[file][slot as usize - 1];
                            let rblocks = list_region_blocks(&mut dev, rname);
                            match read_file(&mut dev, rname).and_then(|p| {
                                let (e, _) = parse_region(&p, file as u8)?;
                                Ok((p, e))
                            }) {
                                Ok((p, e)) => reports.push(WorldReport {
                                    file: rname.to_string(),
                                    blocks: rblocks,
                                    payload_bytes: p.len(),
                                    version: 0,
                                    name: wname.clone(),
                                    dim: 0,
                                    regions,
                                    edits: Some(e.stats),
                                    region_file: Some(file as u8),
                                    note: Some(format!("region edits for {}", name)),
                                }),
                                Err(e) => reports.push(WorldReport {
                                    file: rname.to_string(),
                                    blocks: rblocks,
                                    payload_bytes: 0,
                                    version: 0,
                                    name: wname.clone(),
                                    dim: 0,
                                    regions,
                                    edits: None,
                                    region_file: Some(file as u8),
                                    note: Some(e),
                                }),
                            }
                        }
                    }
                }
                Err(e) => reports.push(WorldReport {
                    file: name,
                    blocks,
                    payload_bytes: payload.len(),
                    version: get_u16(&payload, 4).unwrap_or(0),
                    name: wname,
                    dim,
                    regions,
                    edits: None,
                    region_file: None,
                    note: Some(e),
                }),
            }
        } else if let Some(file) = region_file_index(&name) {
            // Region file listed directly (only when no world filter, or if
            // named by --world).
            if filter.is_none() {
                let blocks_for = blocks;
                match read_file(&mut dev, &name).and_then(|p| {
                    let (e, _) = parse_region(&p, file)?;
                    Ok((p, e))
                }) {
                    Ok((p, e)) => reports.push(WorldReport {
                        file: name,
                        blocks: blocks_for,
                        payload_bytes: p.len(),
                        version: 0,
                        name: String::new(),
                        dim: 0,
                        regions: 0,
                        edits: Some(e.stats),
                        region_file: Some(file),
                        note: None,
                    }),
                    Err(e) => reports.push(WorldReport {
                        file: name,
                        blocks: blocks_for,
                        payload_bytes: 0,
                        version: 0,
                        name: String::new(),
                        dim: 0,
                        regions: 0,
                        edits: None,
                        region_file: Some(file),
                        note: Some(e),
                    }),
                }
            }
        }
    }
    Ok(reports)
}

fn list_region_blocks(dev: &mut RamCard, name: &str) -> u16 {
    list_files(dev)
        .ok()
        .and_then(|f| f.into_iter().find(|(n, _)| n == name).map(|(_, b)| b))
        .unwrap_or(0)
}

fn region_file_index(name: &str) -> Option<u8> {
    for (i, pair) in REGION_NAMES.iter().enumerate() {
        if pair.iter().any(|n| *n == name) {
            return Some(i as u8);
        }
    }
    None
}

/// Format a world report for the `save-inspect` CLI.
pub fn format_report(r: &WorldReport) -> String {
    let mut s = String::new();
    let _ = write!(
        s,
        "=== {} ({} blocks, {} bytes",
        r.file, r.blocks, r.payload_bytes
    );
    if let Some(rf) = r.region_file {
        let _ = write!(s, ", region file {rf}");
    }
    s.push_str(") ===\n");
    if !r.name.is_empty() {
        let _ = writeln!(s, "  world \"{}\"  dim {}  regions {}", r.name, r.dim, r.regions);
    }
    if let Some(note) = &r.note {
        let _ = writeln!(s, "  note: {note}");
    }
    let Some(st) = &r.edits else {
        return s;
    };
    let _ = writeln!(
        s,
        "  VOXS v{}  edits: {} records, {} cells, {} B, {}/{} headers ({} protected)",
        st.version,
        st.records,
        st.cells,
        st.edit_bytes,
        st.headers,
        CHUNKS,
        st.protected
    );
    let _ = writeln!(
        s,
        "  kinds: single {}  run {}  local-box {}  world-box {}  line {}  ribbon {}",
        st.by_kind[0], st.by_kind[1], st.by_kind[2], st.by_kind[3], st.by_kind[4], st.by_kind[5]
    );
    let _ = writeln!(
        s,
        "  dims: d0 {}/{}  d1 {}/{}  d2 {}/{}  (records/cells)",
        st.by_dim_records[0],
        st.by_dim_cells[0],
        st.by_dim_records[1],
        st.by_dim_cells[1],
        st.by_dim_records[2],
        st.by_dim_cells[2]
    );
    if st.max_chunk_records > 0 {
        let _ = writeln!(
            s,
            "  max home chunk: {} records at d{} ({}, {})",
            st.max_chunk_records, st.max_chunk.0, st.max_chunk.1, st.max_chunk.2
        );
    }
    if st.records > 0 {
        let density = st.cells as f64 / st.records as f64;
        let _ = writeln!(
            s,
            "  cells/record: {:.1}  headers used: {:.0}%",
            density,
            st.headers as f64 * 100.0 / CHUNKS as f64
        );
        let mut blocks: Vec<(u8, usize, usize)> = st
            .by_block_records
            .iter()
            .map(|(&b, &n)| {
                (
                    b,
                    n,
                    *st.by_block_cells.get(&b).unwrap_or(&0),
                )
            })
            .collect();
        blocks.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        let _ = write!(s, "  top blocks (records/cells):");
        for (b, n, c) in blocks.iter().take(8) {
            let _ = write!(s, "  {b}:{n}/{c}");
        }
        s.push('\n');
    }
    s
}

fn is_world_cell(cells: &HashSet<(i32, i32, i32)>, x: i32, y: i32, z: i32) -> bool {
    cells.contains(&(x, y, z))
}

fn box_full(cells: &HashSet<(i32, i32, i32)>, lo: [i32; 3], hi: [i32; 3]) -> bool {
    let mut x = lo[0];
    while x <= hi[0] {
        let mut y = lo[1];
        while y <= hi[1] {
            let mut z = lo[2];
            while z <= hi[2] {
                if !is_world_cell(cells, x, y, z) {
                    return false;
                }
                z += 1;
            }
            y += 1;
        }
        x += 1;
    }
    true
}

fn axis_limit(axis: usize, val: i32) -> bool {
    match axis {
        0 | 2 => (-16384..=16383).contains(&val),
        1 => (0..=63).contains(&val),
        _ => false,
    }
}

fn axis_coord(p: &[i32; 3], axis: usize) -> i32 {
    p[axis]
}

fn set_axis(p: &mut [i32; 3], axis: usize, v: i32) {
    p[axis] = v;
}

/// Extract one maximal box containing `seed` from `cells` by expanding along
/// the given axis order in both directions, respecting the 128-cell
/// horizontal extent cap and height 0..63. Removes the box from `cells` and
/// `remaining`.
fn take_box(
    cells: &mut HashSet<(i32, i32, i32)>,
    remaining: &mut BTreeSet<(i32, i32, i32)>,
    seed: (i32, i32, i32),
    order: [usize; 3],
) -> ([i32; 3], [i32; 3]) {
    let mut lo = [seed.0, seed.1, seed.2];
    let mut hi = lo;
    for axis in order {
        // Expand positive then negative; each candidate slab must be full
        // and must keep horizontal extents within MAX_EXT.
        loop {
            let mut next = hi;
            let v = axis_coord(&next, axis).saturating_add(1);
            if !axis_limit(axis, v) {
                break;
            }
            set_axis(&mut next, axis, v);
            if axis == 0 && next[0] - lo[0] > MAX_EXT {
                break;
            }
            if axis == 2 && next[2] - lo[2] > MAX_EXT {
                break;
            }
            if box_full(cells, lo, next) {
                hi = next;
            } else {
                break;
            }
        }
        loop {
            let mut next = lo;
            let v = axis_coord(&next, axis).saturating_sub(1);
            if !axis_limit(axis, v) {
                break;
            }
            set_axis(&mut next, axis, v);
            if axis == 0 && hi[0] - next[0] > MAX_EXT {
                break;
            }
            if axis == 2 && hi[2] - next[2] > MAX_EXT {
                break;
            }
            if box_full(cells, next, hi) {
                lo = next;
            } else {
                break;
            }
        }
    }
    // Remove the chosen box.
    let mut x = lo[0];
    while x <= hi[0] {
        let mut y = lo[1];
        while y <= hi[1] {
            let mut z = lo[2];
            while z <= hi[2] {
                cells.remove(&(x, y, z));
                remaining.remove(&(x, y, z));
                z += 1;
            }
            y += 1;
        }
        x += 1;
    }
    (lo, hi)
}

fn pack_boxes(
    group: &BTreeSet<(i32, i32, i32)>,
    order: [usize; 3],
) -> Vec<([i32; 3], [i32; 3])> {
    let mut present: HashSet<(i32, i32, i32)> = group.iter().copied().collect();
    let mut remaining = group.clone();
    let mut out = Vec::new();
    while let Some(&seed) = remaining.first() {
        let (lo, hi) = take_box(&mut present, &mut remaining, seed, order);
        out.push((lo, hi));
    }
    out
}

const ORDERS: [[usize; 3]; 6] = [
    [0, 1, 2],
    [0, 2, 1],
    [1, 0, 2],
    [1, 2, 0],
    [2, 0, 1],
    [2, 1, 0],
];

fn best_pack(group: &BTreeSet<(i32, i32, i32)>) -> Vec<([i32; 3], [i32; 3])> {
    let mut best: Option<Vec<([i32; 3], [i32; 3])>> = None;
    for order in ORDERS {
        let packed = pack_boxes(group, order);
        if best.as_ref().map_or(true, |b| packed.len() < b.len()) {
            best = Some(packed);
            if best.as_ref().is_some_and(|b| b.len() == 1) {
                break;
            }
        }
    }
    best.unwrap_or_default()
}

fn encode_record_count(parsed: &ParsedEdits, out_boxes: &[OutBox]) -> usize {
    parsed.lines.len() + out_boxes.len()
}

fn encode_packed(parsed: &ParsedEdits, boxes: &[OutBox]) -> Result<Vec<u8>, String> {
    // Group all output shapes by (dim, home chunk).
    let mut groups: BTreeMap<(u8, i32, i32), Vec<OutputShape>> = BTreeMap::new();
    for b in boxes {
        let key = (b.dim, b.x0 >> 4, b.z0 >> 4);
        groups.entry(key).or_default().push(OutputShape::Box(*b));
    }
    for l in &parsed.lines {
        let key = (l.dim, l.x0 >> 4, l.z0 >> 4);
        groups.entry(key).or_default().push(OutputShape::Line(*l));
    }
    for v in groups.values_mut() {
        v.sort_by_key(|s| match s {
            OutputShape::Box(b) => (b.x0, b.z0, b.y0),
            OutputShape::Line(l) => (l.x0, l.z0, l.y0),
        });
    }
    let protected_only: Vec<(u8, i32, i32)> = parsed
        .protected
        .iter()
        .copied()
        .filter(|p| !groups.contains_key(p))
        .collect();
    let headers = groups.len() + protected_only.len();
    if headers > CHUNKS {
        return Err(format!("repack needs {headers} headers (max {CHUNKS})"));
    }
    let mut out = vec![0u8; 2];
    out[0..2].copy_from_slice(&(headers as u16).to_le_bytes());
    for ((dim, hcx, hcz), recs) in &groups {
        out.push(*dim);
        out.extend_from_slice(&(*hcx as i16).to_le_bytes());
        out.extend_from_slice(&(*hcz as i16).to_le_bytes());
        let mut count = recs.len() as u16;
        if parsed.protected.contains(&(*dim, *hcx, *hcz)) {
            count |= PROTECTED;
        }
        out.extend_from_slice(&count.to_le_bytes());
        for rec in recs {
            match rec {
                OutputShape::Box(b) => encode_box(&mut out, *dim, *hcx, *hcz, b)?,
                OutputShape::Line(l) => encode_line(&mut out, *dim, *hcx, *hcz, l)?,
            }
        }
    }
    for (dim, cx, cz) in protected_only {
        out.push(dim);
        out.extend_from_slice(&(cx as i16).to_le_bytes());
        out.extend_from_slice(&(cz as i16).to_le_bytes());
        out.extend_from_slice(&PROTECTED.to_le_bytes());
    }
    Ok(out)
}

#[derive(Copy, Clone)]
enum OutputShape {
    Box(OutBox),
    Line(LineRec),
}

fn encode_box(
    out: &mut Vec<u8>,
    _dim: u8,
    hcx: i32,
    hcz: i32,
    b: &OutBox,
) -> Result<(), String> {
    let lx = (b.x0 - hcx * 16) as usize;
    let lz = (b.z0 - hcz * 16) as usize;
    if lx > 15 || lz > 15 {
        return Err("box start outside its home chunk".to_string());
    }
    let y0 = b.y0 as usize;
    let idx = cell_idx(lx, y0, lz);
    let same_cx = (b.x1 >> 4) == hcx;
    let same_cz = (b.z1 >> 4) == hcz;
    if b.x0 == b.x1 && b.y0 == b.y1 && b.z0 == b.z1 {
        out.extend_from_slice(&idx.to_le_bytes());
        out.push(b.blk);
    } else if b.y0 == b.y1 && b.z0 == b.z1 && same_cx {
        let ext = (b.x1 - b.x0) as u8;
        out.extend_from_slice(&(idx | RUN).to_le_bytes());
        out.push(b.blk);
        out.push(ext);
    } else if same_cx && same_cz {
        let hlx = (b.x1 - hcx * 16) as usize;
        let hlz = (b.z1 - hcz * 16) as usize;
        let hi = cell_idx(hlx, b.y1 as usize, hlz);
        out.extend_from_slice(&(idx | BOX).to_le_bytes());
        out.push(b.blk);
        out.extend_from_slice(&hi.to_le_bytes());
    } else {
        let ex = (b.x1 - b.x0) as u32;
        let ez = (b.z1 - b.z0) as u32;
        let y1 = b.y1 as u32;
        if ex > MAX_EXT as u32 || ez > MAX_EXT as u32 || y1 > 63 {
            return Err("box out of encoding range".to_string());
        }
        let v = ex | (ez << 7) | (y1 << 14);
        out.extend_from_slice(&(idx | WBOX).to_le_bytes());
        out.push(b.blk);
        out.push(v as u8);
        out.push((v >> 8) as u8);
        out.push((v >> 16) as u8);
    }
    Ok(())
}

fn encode_line(
    out: &mut Vec<u8>,
    _dim: u8,
    hcx: i32,
    hcz: i32,
    l: &LineRec,
) -> Result<(), String> {
    let lx = (l.x0 - hcx * 16) as usize;
    let lz = (l.z0 - hcz * 16) as usize;
    if lx > 15 || lz > 15 {
        return Err("line start outside its home chunk".to_string());
    }
    let idx = cell_idx(lx, l.y0 as usize, lz);
    let mark = if l.kind >= 2 { RIBBON_MARK } else { LINE_MARK };
    let thick = if l.kind >= 2 {
        ((l.kind as u32 - 1) & 0xF) << 7
    } else {
        0
    };
    let v = (mark << 20)
        | thick
        | ((l.dir as u32 & 0xF) << 16)
        | (((l.len - 2) as u32) & 0x7F);
    out.extend_from_slice(&(idx | WBOX).to_le_bytes());
    out.push(l.blk);
    out.push(v as u8);
    out.push((v >> 8) as u8);
    out.push((v >> 16) as u8);
    Ok(())
}

fn repack(parsed: &ParsedEdits) -> Result<Option<Vec<u8>>, String> {
    // Collect non-line cells per (dimension, block).
    let mut groups: BTreeMap<(u8, u8), BTreeSet<(i32, i32, i32)>> = BTreeMap::new();
    for (&(dim, x, y, z), &blk) in &parsed.cells {
        if parsed.line_cells.contains(&(dim, x, y, z)) {
            continue;
        }
        groups
            .entry((dim, blk))
            .or_default()
            .insert((x, y, z));
    }
    let mut boxes = Vec::new();
    for ((dim, blk), group) in &groups {
        let packed = best_pack(group);
        for (lo, hi) in packed {
            boxes.push(OutBox {
                dim: *dim,
                x0: lo[0],
                y0: lo[1],
                z0: lo[2],
                x1: hi[0],
                y1: hi[1],
                z1: hi[2],
                blk: *blk,
            });
        }
    }
    let new_records = encode_record_count(parsed, &boxes);
    if new_records >= parsed.stats.records {
        return Ok(None);
    }
    let bytes = encode_packed(parsed, &boxes)?;
    if crate::edits::Edits::validate_packed(&bytes) != Some(bytes.len()) {
        return Err("repacked edit section did not validate".to_string());
    }
    // Verify the repacked records reconstruct exactly the same cell map.
    let (check, _) = parse_packed(&bytes)?;
    if check.cells.len() != parsed.cells.len() {
        return Err("repacked cell count differs".to_string());
    }
    for (k, v) in &parsed.cells {
        if check.cells.get(k) != Some(v) {
            return Err("repacked cell map differs".to_string());
        }
    }
    Ok(Some(bytes))
}

fn replace_main_edits(
    payload: &[u8],
    l: &Layout,
    at: usize,
    old_len: usize,
    new_edits: &[u8],
    new_records: usize,
) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(payload.len() - old_len + new_edits.len());
    out.extend_from_slice(&payload[..at]);
    out.extend_from_slice(new_edits);
    out.extend_from_slice(&payload[at + old_len..]);
    if l.counts + 4 <= out.len() {
        put_u16(&mut out, l.counts + 2, new_records as u16);
    }
    Ok(out)
}

fn vacuum_file(dev: &mut RamCard, name: &str, blocks: u16) -> Result<Option<VacuumReport>, String> {
    let payload = read_file(dev, name)?;
    if &payload[..4.min(payload.len())] == MAGIC {
        let version = get_u16(&payload, 4).ok_or("short version")?;
        let l = layout(version)?;
        let at = edits_offset(&payload, &l).ok_or("malformed chest/furnace section")?;
        let (parsed, old_len) = parse_packed(&payload[at..])?;
        let new_edits = match repack(&parsed)? {
            Some(b) => b,
            None => {
                return Ok(Some(VacuumReport {
                    file: name.to_string(),
                    before_records: parsed.stats.records,
                    after_records: parsed.stats.records,
                    cells: parsed.stats.cells,
                    before_bytes: old_len,
                    after_bytes: old_len,
                    before_headers: parsed.stats.headers,
                    after_headers: parsed.stats.headers,
                    kept_stored: true,
                }))
            }
        };
        let (new_parsed, new_len) = parse_packed(&new_edits)?;
        let new_payload = replace_main_edits(
            &payload,
            &l,
            at,
            old_len,
            &new_edits,
            new_parsed.stats.records,
        )?;
        let want_blocks = (new_payload.len() + 16 + 8191) / 8192;
        let _ = blocks;
        if want_blocks > DATA_BLOCKS {
            return Err(format!("repacked {name} needs {want_blocks} card blocks"));
        }
        write_file(dev, name, &new_payload)?;
        Ok(Some(VacuumReport {
            file: name.to_string(),
            before_records: parsed.stats.records,
            after_records: new_parsed.stats.records,
            cells: parsed.stats.cells,
            before_bytes: old_len,
            after_bytes: new_len,
            before_headers: parsed.stats.headers,
            after_headers: new_parsed.stats.headers,
            kept_stored: false,
        }))
    } else if payload.len() >= REGION_HDR && &payload[..4] == REGION_MAGIC {
        let file = payload[4];
        let (parsed, old_total) = parse_region(&payload, file)?;
        let old_len = old_total - REGION_HDR;
        let new_edits = match repack(&parsed)? {
            Some(b) => b,
            None => {
                return Ok(Some(VacuumReport {
                    file: name.to_string(),
                    before_records: parsed.stats.records,
                    after_records: parsed.stats.records,
                    cells: parsed.stats.cells,
                    before_bytes: old_len,
                    after_bytes: old_len,
                    before_headers: parsed.stats.headers,
                    after_headers: parsed.stats.headers,
                    kept_stored: true,
                }))
            }
        };
        let (new_parsed, new_len) = parse_region(
            &{
                let mut p = payload[..REGION_HDR].to_vec();
                p.extend_from_slice(&new_edits);
                p
            },
            file,
        )?;
        let mut new_payload = payload[..REGION_HDR].to_vec();
        new_payload.extend_from_slice(&new_edits);
        write_file(dev, name, &new_payload)?;
        Ok(Some(VacuumReport {
            file: name.to_string(),
            before_records: parsed.stats.records,
            after_records: new_parsed.stats.records,
            cells: parsed.stats.cells,
            before_bytes: old_len,
            after_bytes: new_len,
            before_headers: parsed.stats.headers,
            after_headers: new_parsed.stats.headers,
            kept_stored: false,
        }))
    } else {
        Ok(None)
    }
}

/// Vacuum every (or one named) world's edit section in a raw card image,
/// keeping the stored bytes unless the repack is strictly smaller. Returns
/// the new card image and per-file reports.
pub fn vacuum_card(
    image: &[u8],
    filter: Option<&str>,
) -> Result<(Vec<u8>, Vec<VacuumReport>), String> {
    if image.len() != CARD_SIZE {
        return Err(format!(
            "card image is {} bytes; expected {CARD_SIZE}",
            image.len()
        ));
    }
    let mut dev = RamCard::from_image(image).map_err(mc_err)?;
    let files = list_files(&mut dev)?;
    let mut reports = Vec::new();
    let mut targets: Vec<(String, u16, Option<(u8, [u8; FILES])>)> = Vec::new();
    for (name, blocks) in &files {
        if is_world_name(name) && filter.map_or(true, |f| f == name) {
            let payload = read_file(&mut dev, name)?;
            let split = parse_world(&payload)
                .map(|(_, _, _, split)| split)
                .map_err(|e| format!("{name}: {e}"))?;
            targets.push((name.clone(), *blocks, split));
        }
    }
    if let Some(f) = filter {
        if region_file_index(f).is_some() && !targets.iter().any(|(n, _, _)| n == f) {
            let blocks = files
                .iter()
                .find(|(n, _)| n == f)
                .map(|(_, b)| *b)
                .unwrap_or(0);
            targets.push((f.to_string(), blocks, None));
        }
    }
    let mut seen = HashSet::new();
    for (name, blocks, split) in &targets {
        if seen.insert(name.clone()) {
            if let Some(r) = vacuum_file(&mut dev, name, *blocks)? {
                reports.push(r);
            }
        }
        if let Some((_regions, table)) = split {
            for file in 0..FILES {
                let slot = table[file];
                if slot == 0 || slot > 2 {
                    continue;
                }
                let rname = REGION_NAMES[file][slot as usize - 1];
                if seen.insert(rname.to_string()) {
                    let blocks = list_region_blocks(&mut dev, rname);
                    if let Some(r) = vacuum_file(&mut dev, rname, blocks)? {
                        reports.push(r);
                    }
                }
            }
        }
    }
    Card::new(CardRef(&mut dev))
        .validate_filesystem()
        .map_err(|e| format!("card validation failed: {}", mc_err(e)))?;
    let out = dev.image().to_vec();
    Ok((out, reports))
}

/// Format a vacuum report for the `save-vacuum` CLI.
pub fn format_vacuum_report(r: &VacuumReport) -> String {
    if r.kept_stored {
        format!(
            "{}: kept stored form ({} records, {} cells, {} B, {} headers)",
            r.file, r.before_records, r.cells, r.before_bytes, r.before_headers
        )
    } else {
        format!(
            "{}: {} -> {} records, {} -> {} B, {} -> {} headers ({} cells)",
            r.file,
            r.before_records,
            r.after_records,
            r.before_bytes,
            r.after_bytes,
            r.before_headers,
            r.after_headers,
            r.cells
        )
    }
}
