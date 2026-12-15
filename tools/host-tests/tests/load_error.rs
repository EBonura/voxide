#[path = "../../../game/src/save/load_error.rs"]
mod load_error;
use load_error::LoadError;
use psx_mc::{Card, Error, RamCard};

const NAMES: [&str; 2] = ["BESLES-00000VOXIDE02", "BESLES-00000VOXIDE01"];

#[test]
fn neither_world_name_is_present() {
    for formatted in [false, true] {
        let mut card = Card::new(RamCard::new());
        if formatted {
            card.format().unwrap();
        }
        let mut status = LoadError::Missing;
        for name in NAMES {
            assert!(status.observe(card.read(name, &mut [0; 64])).is_none());
        }
        assert_eq!(status.message(), "NO SAVE ON THIS CARD");
    }
}

#[test]
fn present_but_unusable_world_is_not_reported_missing() {
    for slot in NAMES {
        let mut card = Card::new(RamCard::new());
        card.format().unwrap();
        // A valid SDK container, shorter than even the oldest world header.
        card.write(slot, "VoXide", b"VOXS").unwrap();
        let mut status = LoadError::Missing;
        let mut found = 0;
        for name in NAMES {
            if let Some(n) = status.observe(card.read(name, &mut [0; 64])) {
                assert_eq!(n, 4);
                found += 1;
            }
        }
        assert_eq!(found, 1);
        assert_eq!(status.message(), "SAVE CANNOT BE READ");
    }
}

#[test]
fn damaged_or_oversized_world_is_not_reported_missing() {
    for error in [
        Error::Corrupt,
        Error::BadContainer,
        Error::BufferTooSmall,
        Error::BadChecksum,
    ] {
        let mut status = LoadError::Missing;
        assert!(status.observe(Err(error)).is_none());
        assert!(status.observe(Err(Error::NotFound)).is_none());
        assert_eq!(status.message(), "SAVE CANNOT BE READ");
        // An earlier failed slot must not suppress the usable slot.
        assert_eq!(status.observe(Ok(256)), Some(256));
    }
}

#[test]
fn card_removal_during_load() {
    for reads in [
        [Ok(64), Err(Error::NoCard)],
        [Err(Error::NoCard), Err(Error::NotFound)],
    ] {
        let mut status = LoadError::Missing;
        for result in reads {
            let _ = status.observe(result);
        }
        assert_eq!(status.message(), "NO MEMORY CARD IN SLOT 1");
    }
}

#[test]
fn pause_load_fixture_has_a_valid_directory_and_a_short_world() {
    let mut card = Card::new(RamCard::new());
    card.format().unwrap();
    card.write(NAMES[1], "VoXide", b"VOXS").unwrap();
    card.validate_filesystem().unwrap();
    assert_eq!(
        card.into_inner().image().as_slice(),
        include_bytes!("../../../tests/cards/truncated-world.mcd").as_slice()
    );
}
