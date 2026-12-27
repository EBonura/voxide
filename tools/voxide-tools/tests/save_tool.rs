//! Host tests for the save inspector and vacuum over synthetic card images.

use psx_mc::{Card, RamCard};
use voxide_tools::edits::Edits;
use voxide_tools::save::{inspect_card, validate_payload, vacuum_card};

const WORLD: &str = "BESLES-00000VOXIDE01";
const OFF_INV: usize = 52;
const BLOCK_KINDS: usize = 128;
const OFF_EXTRA: usize = OFF_INV + BLOCK_KINDS * 2;
const OFF_WORLD: usize = OFF_EXTRA + 40;
const OFF_REGION: usize = OFF_WORLD + 20 + 4 * 16 + 20 + 24;
const OFF_NAME: usize = OFF_REGION + 8;
const COUNTS: usize = OFF_EXTRA + 8 + 8 + 24 + (20 + 4 * 16) + 20 + 24 + 8 + 8 + 1;
const HDR: usize = COUNTS + 4;

fn payload_with_edits(edits: &[u8], records: usize, regions: u8, table: [u8; 6]) -> Vec<u8> {
    let mut p = vec![0u8; HDR];
    p[..4].copy_from_slice(b"VOXS");
    p[4..6].copy_from_slice(&24u16.to_le_bytes());
    p[6] = 0;
    p[OFF_REGION] = regions;
    p[OFF_REGION + 1] = 0;
    p[OFF_REGION + 2..OFF_REGION + 8].copy_from_slice(&table);
    p[OFF_NAME..OFF_NAME + 8].copy_from_slice(b"TEST    ");
    p[COUNTS] = 0; // chests
    p[COUNTS + 1] = 0; // furnaces
    p[COUNTS + 2..COUNTS + 4].copy_from_slice(&(records as u16).to_le_bytes());
    p.extend_from_slice(edits);
    p.push(0); // empty sign section (v23 has signs)
    p
}

fn payload_with_edits_v25(edits: &[u8], records: usize) -> Vec<u8> {
    let mut p = payload_with_edits(edits, records, 0, [0; 6]);
    p[4..6].copy_from_slice(&25u16.to_le_bytes());
    p[COUNTS] = 1; // one chest
    // One chest: 8-byte position/dimension prefix + 27 four-byte slot records.
    let mut with_chest = Vec::with_capacity(p.len() + 116);
    with_chest.extend_from_slice(&p[..HDR]);
    with_chest.extend_from_slice(&[1, 0, 2, 0, 3, 0, 0, 0]);
    with_chest.extend_from_slice(&[0u8; 108]);
    with_chest.extend_from_slice(&p[HDR..]);
    with_chest
}

fn frag_edits() -> (Box<Edits>, Vec<u8>, usize) {
    let mut e = Box::new(Edits::new());
    // One large glass box, then punch scattered holes into it. Live overwrite
    // splits the glass into many box records; the vacuum greedy pass should
    // merge the surviving cells back into fewer boxes.
    assert!(e.record_box(0, 0, 0, 0, 9, 7, 9, 14));
    for &(x, y, z) in &[
        (1, 1, 1),
        (4, 2, 3),
        (7, 4, 1),
        (2, 5, 6),
        (6, 6, 7),
        (8, 3, 8),
        (3, 3, 8),
        (5, 1, 5),
    ] {
        assert!(e.record(0, x, y, z, 3));
    }
    for x in 10..15 {
        assert!(e.record(0, x, 20, 10, 3)); // stone slab
    }
    for y in 10..12 {
        for k in 0..8 {
            // Two parallel diagonal lines merge into one ribbon (v24 marker 0x1).
            assert!(e.record(0, 20 + k, y, 20 + k, 4));
        }
    }
    assert!(e.set_protected(0, 1, 1, true));
    let mut buf = vec![0u8; voxide_tools::edits::CARD_MAX];
    let n = e.write_packed(&mut buf);
    buf.truncate(n);
    let records = e.len();
    (e, buf, records)
}

fn card_with(files: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut card = Card::new(RamCard::new());
    card.format().unwrap();
    for (name, data) in files {
        card.write(name, "VOXIDE", data).unwrap();
    }
    card.validate_filesystem().unwrap();
    card.into_inner().image().to_vec()
}

fn read_payload(image: &[u8], name: &str) -> Vec<u8> {
    let mut card = Card::new(RamCard::from_image(image).unwrap());
    let mut buf = vec![0u8; 32768];
    let n = card.read(name, &mut buf).unwrap();
    buf.truncate(n);
    buf
}

#[test]
fn inspector_reports_records_cells_kinds_and_protection() {
    let (e, edits, records) = frag_edits();
    let payload = payload_with_edits(&edits, records, 0, [0; 6]);
    let image = card_with(&[(WORLD, payload)]);
    let reports = inspect_card(&image, None).unwrap();
    assert_eq!(reports.len(), 1);
    let st = reports[0].edits.as_ref().unwrap();
    assert_eq!(st.version, 24);
    assert_eq!(st.records, records);
    assert_eq!(st.by_kind[4], 0);
    assert_eq!(st.by_kind[5], 1);
    assert_eq!(st.protected, 1);
    assert!(st.headers <= 256);
    let mut cells = 0usize;
    e.for_each(|_, _, _, _, _| cells += 1);
    assert_eq!(st.cells, cells);
    assert!(!reports[0].name.is_empty());
}

#[test]
fn vacuum_repacks_and_round_trips_the_cell_map() {
    let (e, edits, records) = frag_edits();
    let payload = payload_with_edits(&edits, records, 0, [0; 6]);
    let image = card_with(&[(WORLD, payload)]);
    let (out, reports) = vacuum_card(&image, None).unwrap();
    assert_eq!(reports.len(), 1);
    let r = &reports[0];
    assert!(!r.kept_stored);
    assert!(r.after_records < r.before_records);
    assert_eq!(r.cells as usize, { let mut c = 0usize; e.for_each(|_, _, _, _, _| c += 1); c });
    // The console reader accepts the vacuumed edit section and sees the same
    // cells, with the line and protected chunk intact.
    let new_payload = read_payload(&out, WORLD);
    let counts_at = COUNTS;
    let at = HDR;
    let _ = counts_at;
    let n = Edits::validate_packed(&new_payload[at..]).unwrap();
    let mut back = Box::new(Edits::new());
    assert_eq!(
        back.read_packed_direct(&new_payload[at..at + n], |b| b),
        Some(n)
    );
    let mut got = std::collections::HashMap::new();
    back.for_each(|d, x, y, z, b| {
        got.insert((d, x, y, z), b);
    });
    let mut want = std::collections::HashMap::new();
    e.for_each(|d, x, y, z, b| {
        want.insert((d, x, y, z), b);
    });
    assert_eq!(got, want);
    assert!(back.is_protected(0, 1, 1));
    let reports2 = inspect_card(&out, None).unwrap();
    let st = reports2[0].edits.as_ref().unwrap();
    assert_eq!(st.records, r.after_records);
    assert_eq!(st.by_kind[4], 0);
    assert_eq!(st.by_kind[5], 1);
    assert_eq!(st.protected, 1);
}

#[test]
fn vacuum_keeps_stored_form_when_not_strictly_smaller() {
    let mut e = Box::new(Edits::new());
    for y in 0..4 {
        for z in 0..4 {
            for x in 0..4 {
                assert!(e.record(0, x, y, z, 3));
            }
        }
    }
    let mut edits = vec![0u8; voxide_tools::edits::CARD_MAX];
    let n = e.write_packed(&mut edits);
    edits.truncate(n);
    let payload = payload_with_edits(&edits, e.len(), 0, [0; 6]);
    let image = card_with(&[(WORLD, payload)]);
    let (out, reports) = vacuum_card(&image, None).unwrap();
    assert_eq!(reports.len(), 1);
    assert!(reports[0].kept_stored);
    assert_eq!(out, image);
}

#[test]
fn vacuum_handles_split_world_region_files() {
    let (e, edits, records) = frag_edits();
    let table = [1u8, 0, 0, 0, 0, 0];
    let main = payload_with_edits(&[0, 0], 0, 2, table);
    let mut region = b"VOXR".to_vec();
    region.extend_from_slice(&[0, 0, 0, 0]);
    region.extend_from_slice(&0i32.to_le_bytes());
    region.extend_from_slice(&edits);
    let image = card_with(&[
        (WORLD, main),
        ("BESLES-00000VOXR0A", region),
    ]);
    let reports = inspect_card(&image, None).unwrap();
    assert!(reports.iter().any(|r| r.region_file == Some(0)));
    let (out, vrep) = vacuum_card(&image, None).unwrap();
    let region_rep = vrep
        .iter()
        .find(|r| r.file == "BESLES-00000VOXR0A")
        .expect("region file vacuumed");
    assert!(!region_rep.kept_stored);
    assert!(region_rep.after_records < records);
    assert_eq!(region_rep.cells as usize, { let mut c = 0usize; e.for_each(|_, _, _, _, _| c += 1); c });
    let new_region = read_payload(&out, "BESLES-00000VOXR0A");
    let n = Edits::validate_packed(&new_region[12..]).unwrap();
    let mut back = Box::new(Edits::new());
    assert_eq!(back.read_packed_direct(&new_region[12..12 + n], |b| b), Some(n));
    let (mut bc, mut ec) = (0usize, 0usize);
    back.for_each(|_, _, _, _, _| bc += 1);
    e.for_each(|_, _, _, _, _| ec += 1);
    assert_eq!(bc, ec);
}

#[test]
fn inspector_and_vacuum_handle_v25_slot_saves() {
    let (_e, edits, records) = frag_edits();
    let payload = payload_with_edits_v25(&edits, records);
    assert_eq!(
        validate_payload(&payload).unwrap().0,
        25,
        "v25 payload must validate"
    );
    let image = card_with(&[(WORLD, payload.clone())]);
    let reports = inspect_card(&image, None).unwrap();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].version, 25);
    let st = reports[0].edits.as_ref().unwrap();
    assert_eq!(st.version, 25);
    assert_eq!(st.records, records);
    assert_eq!(st.by_kind[5], 1);
    let (out, vrep) = vacuum_card(&image, None).unwrap();
    assert_eq!(vrep.len(), 1);
    assert!(!vrep[0].kept_stored);
    assert!(vrep[0].after_records < vrep[0].before_records);
    let new_payload = read_payload(&out, WORLD);
    assert_eq!(&new_payload[..6], &payload[..6]);
    assert_eq!(&new_payload[HDR..HDR + 116], &payload[HDR..HDR + 116]);
    assert_eq!(validate_payload(&new_payload).unwrap().0, 25);
    let reports2 = inspect_card(&out, None).unwrap();
    let st2 = reports2[0].edits.as_ref().unwrap();
    assert_eq!(st2.version, 25);
    assert_eq!(st2.records, vrep[0].after_records);
}

#[test]
fn inspector_and_vacuum_handle_v26_sloped_rail_saves() {
    let (_e, edits, records) = frag_edits();
    let mut payload = payload_with_edits_v25(&edits, records);
    payload[4..6].copy_from_slice(&26u16.to_le_bytes());
    assert_eq!(validate_payload(&payload).unwrap().0, 26);
    let image = card_with(&[(WORLD, payload)]);
    let reports = inspect_card(&image, None).unwrap();
    let st = reports[0].edits.as_ref().unwrap();
    assert_eq!(st.version, 26);
    assert_eq!(st.records, records);
    let (out, vrep) = vacuum_card(&image, None).unwrap();
    assert_eq!(vrep.len(), 1);
    let new_payload = read_payload(&out, WORLD);
    assert_eq!(validate_payload(&new_payload).unwrap().0, 26);
}
