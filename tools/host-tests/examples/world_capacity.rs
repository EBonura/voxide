//! Stress a v13 virtual world card through the game. See world_capacity.md.
//! Record offsets match game/src/save.rs. The SDK follows the active directory
//! chain, so a deleted save still present in unused sectors cannot pass.
#[allow(dead_code)]
#[path = "../../../game/src/edits.rs"]
mod edits;
use edits::{Edits, CAP, CHUNKS};
use psx_mc::{Card, RamCard};
use std::io::Write;

const A: &str = "BESLES-00000VOXIDE01";
const B: &str = "BESLES-00000VOXIDE02";
const HEADER: usize = 480;
const CHESTS: usize = 16;
const FURNACES: usize = 8;
const FURN: usize = HEADER + CHESTS * 264;
const CELLS: usize = FURN + FURNACES * 18;

fn read(card: &mut Card<RamCard>, name: &str) -> Vec<u8> {
    card.validate_filesystem().unwrap();
    let mut bytes = vec![0; CELLS + edits::CARD_MAX];
    let n = card.read(name, &mut bytes).unwrap();
    bytes.truncate(n);
    assert_eq!(&bytes[..6], b"VOXS\x0d\0");
    bytes
}

fn cells(src: &[u8]) -> Edits {
    let mut e = Edits::new();
    assert_eq!(Edits::validate_card(src), Some(src.len()));
    assert_eq!(e.read_card(src, |v| v), Some(src.len()));
    e
}

fn expand(mut card: Card<RamCard>) -> RamCard {
    let mut p = read(&mut card, A);
    assert_eq!(&p[476..478], &[0, 0], "use the crater journey snapshot");
    assert_eq!(&p[24..28], &17i32.to_le_bytes());
    let mut e = cells(&p[HEADER..]);
    assert!((130..=150).contains(&e.len()));
    assert_eq!(e.len(), u16::from_le_bytes([p[478], p[479]]) as usize);
    let chunks = CHUNKS - e.chunks();
    let extra = CAP - e.len();
    assert!(chunks >= CHESTS + FURNACES && extra.div_ceil(chunks) <= 256);
    p.truncate(HEADER);
    p[476] = CHESTS as u8;
    p[477] = FURNACES as u8;
    p[478..480].copy_from_slice(&(CAP as u16).to_le_bytes());
    // Spread faraway edits across all dimensions, away from the player's crater.
    for i in 0..chunks {
        let dim = (i % 3) as u8;
        let x = -4096 + (i as i32) * 16;
        let z = -64;
        let y = 32;
        let block = if i < CHESTS {
            15
        } else if i < CHESTS + FURNACES {
            18
        } else {
            40
        };
        assert!(e.record(dim, x, y, z, block));
        if i < CHESTS + FURNACES {
            for coord in [x, y, z] {
                p.extend((coord as i16).to_le_bytes());
            }
            p.extend([dim, 0]);
            if i < CHESTS {
                for k in 0..128 {
                    let n = match k {
                        9 => i + 1,
                        19 => 2 * i + 1,
                        40 => 64 - i,
                        _ => 0,
                    };
                    p.extend((n as u16).to_le_bytes());
                }
            } else {
                // Exactly one tick left. Only one ore and an odd fuel balance.
                p.extend([9, 19]);
                for n in [1, 3, (i - CHESTS) as u16, 599] {
                    p.extend(n.to_le_bytes());
                }
            }
        }
        // Blast size depends on pacing. Keep all of the original edits.
        let count = extra / chunks + usize::from(i < extra % chunks);
        for k in 1..count as i32 {
            assert!(e.record(dim, x + k % 16, y, z + k / 16, 40));
        }
    }
    assert_eq!((e.len(), e.chunks(), p.len()), (CAP, CHUNKS, CELLS));
    p.resize(CELLS + edits::CARD_MAX, 0);
    assert_eq!(e.write_card(&mut p[CELLS..]), edits::CARD_MAX);
    card.delete(A).unwrap();
    card.write(A, "VOXIDE", &p).unwrap();
    assert!(read(&mut card, A) == p);
    card.into_inner()
}

/// Reserve unrelated files on a copy of the capacity fixture. Each file
/// consumes one block, with distinct payloads to detect collateral damage.
fn reserve(mut card: Card<RamCard>, free: usize) -> RamCard {
    assert_eq!(read(&mut card, A).len(), CELLS + edits::CARD_MAX);
    let available = card.free_blocks().unwrap();
    assert_eq!(available, psx_mc::DATA_BLOCKS - 3);
    for n in free..available {
        card.write(
            &format!("BESLES-00000TEST{n:02}"),
            "OTHER GAME",
            &[n as u8; 128],
        )
        .unwrap();
    }
    card.validate_filesystem().unwrap();
    assert_eq!(card.free_blocks().unwrap(), free);
    card.into_inner()
}

fn check(mut initial: Card<RamCard>, mut rewritten: Card<RamCard>) {
    let before = read(&mut initial, A);
    let free = initial.free_blocks().unwrap();
    if free < 3 {
        assert_eq!(before.len(), CELLS + edits::CARD_MAX);
        assert!(
            initial.into_inner().image() == rewritten.into_inner().image(),
            "a refused save changed the virtual card"
        );
        println!("Save refused with {free} blocks free. Entire card unchanged.");
        return;
    }
    let after = read(&mut rewritten, B);
    assert_eq!(rewritten.free_blocks().unwrap(), free);
    assert_eq!(rewritten.read(A, &mut []), Err(psx_mc::Error::NotFound));
    for n in free..psx_mc::DATA_BLOCKS - 3 {
        let name = format!("BESLES-00000TEST{n:02}");
        for card in [&mut initial, &mut rewritten] {
            let mut payload = [0; 128];
            assert_eq!(card.read(&name, &mut payload).unwrap(), payload.len());
            assert_eq!(payload, [n as u8; 128], "unrelated file {name}");
        }
    }
    assert_eq!(before.len(), CELLS + edits::CARD_MAX);
    assert_eq!(after.len(), before.len());
    // Position, health, inventory, seed and respawn. Day and weather advance.
    assert_eq!(&before[..360], &after[..360]);
    let seq = |p: &[u8]| u32::from_le_bytes(p[448..452].try_into().unwrap());
    assert_eq!(seq(&after), seq(&before).wrapping_add(1));
    assert_eq!(&before[452..476], &after[452..476]);
    assert_eq!(&after[476..FURN], &before[476..FURN]);
    for i in 0..FURNACES {
        let off = FURN + 18 * i;
        assert_eq!(&before[off..off + 8], &after[off..off + 8]);
        assert_eq!(
            &after[off + 8..off + 18],
            &[0, 19, 0, 0, 1, 0, (i + 1) as u8, 0, 0, 0],
            "furnace {i}"
        );
    }
    let a = cells(&before[CELLS..]);
    let b = cells(&after[CELLS..]);
    for e in [&a, &b] {
        assert_eq!((e.len(), e.chunks()), (CAP, CHUNKS));
    }
    a.for_each(|d, x, y, z, v| assert_eq!(b.get(d, x, y, z), Some(v), "at {d} {x} {y} {z}"));
    println!("All {CAP} edits in {CHUNKS} chunks, {CHESTS} chest inventories and {FURNACES} completed smelts matched.");
}

fn main() {
    let args: Vec<_> = std::env::args().collect();
    assert_eq!(
        args.len(),
        4,
        "expand|exact|short|full INPUT.mcd NEW.mcd or check LARGE.mcd REWRITTEN.mcd"
    );
    let card =
        |i: usize| Card::new(RamCard::from_image(&std::fs::read(&args[i]).unwrap()).unwrap());
    match args[1].as_str() {
        "expand" | "exact" | "short" | "full" => {
            let expanded = match args[1].as_str() {
                "exact" => reserve(card(2), 3),
                "short" => reserve(card(2), 2),
                "full" => reserve(card(2), 0),
                _ => expand(card(2)),
            };
            let mut file = std::fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&args[3])
                .unwrap();
            file.write_all(expanded.image()).unwrap();
        }
        "check" => check(card(2), card(3)),
        _ => panic!("unknown capacity operation"),
    }
}
