#[path = "../../../game/src/settings_menu.rs"]
mod settings_menu;

use psx_mc::{Card, RamCard};
use psx_pad::{ActionBinding, ActionMap};
use psx_settings::Profile;
use settings_menu::{save_to_card, CardSave};

const WORLD: &str = "BESLES-00000VOXIDE01";
const BACKUP: &str = "BESLES-00000VOXIDE02";

fn replacement_image() -> Vec<u8> {
    let mut card = Card::new(RamCard::new());
    card.format().unwrap();
    card.write(FILE, TITLE, b"other settings").unwrap();
    card.write(WORLD, "VoXide", b"other world").unwrap();
    card.write("BESLES-00000OTHER01", "Other game", b"keep me")
        .unwrap();
    card.validate_filesystem().unwrap();
    card.into_inner().image().to_vec()
}

#[test]
fn confirming_blank_settings_after_swapping_cards_preserves_every_byte() {
    let mut blank = Card::new(RamCard::new());
    assert_eq!(
        save_to_card(&mut blank, FILE, TITLE, &profile(), false),
        CardSave::BlankCard
    );
    let before = replacement_image();
    let mut card = Card::new(RamCard::from_image(&before).unwrap());
    let outcome = save_to_card(&mut card, FILE, TITLE, &profile(), true);
    card.validate_filesystem().unwrap();
    let changed = card
        .into_inner()
        .image()
        .iter()
        .zip(&before)
        .filter(|(a, b)| a != b)
        .count();
    assert_eq!((outcome, changed), (CardSave::CardChanged, 0));
    // The cancellation consumes the format prompt. A new request can save normally.
    let mut retry = Card::new(RamCard::from_image(&before).unwrap());
    assert_eq!(
        save_to_card(&mut retry, FILE, TITLE, &profile(), false),
        CardSave::Saved
    );
    assert_eq!(psx_settings::load(&mut retry, FILE).unwrap(), profile());
    let mut bytes = [0u8; 64];
    let len = retry.read(WORLD, &mut bytes).unwrap();
    assert_eq!(&bytes[..len], b"other world");
}

fn staged_save(dev: &mut RamCard, confirmed: bool) -> psx_mc::Result<()> {
    use psx_mc::{CardJob, Step};
    let mut job = CardJob::<{ psx_mc::FORMAT_FRAMES + psx_mc::queue_frames(64) }>::new();
    job.begin();
    for tick in 0..2000 {
        match job.step(dev, tick)? {
            Step::NeedsPlan => job.plan(|card| {
                settings_menu::prepare_card(card, confirmed)?;
                card.write(BACKUP, "VoXide", b"new world")?;
                // The fixture has one old world. A newly formatted card has none.
                match card.delete(WORLD) {
                    Err(psx_mc::Error::NotFound) => Ok(()),
                    result => result,
                }
            })?,
            Step::Done => return Ok(()),
            _ => {}
        }
    }
    panic!("world save timed out");
}

#[test]
fn confirming_blank_world_after_swapping_cards_aborts_before_staging() {
    let mut blank = RamCard::new();
    assert_eq!(
        staged_save(&mut blank, false),
        Err(psx_mc::Error::NotFormatted)
    );
    assert!(blank.image().iter().all(|b| *b == 0));
    let before = replacement_image();
    let mut dev = RamCard::from_image(&before).unwrap();
    let outcome = staged_save(&mut dev, true);
    let changed = dev
        .image()
        .iter()
        .zip(&before)
        .filter(|(a, b)| a != b)
        .count();
    assert_eq!((outcome, changed), (Err(psx_mc::Error::Exists), 0));
    staged_save(&mut dev, false).unwrap();
    let mut card = Card::new(dev);
    card.validate_filesystem().unwrap();
    let mut bytes = [0u8; 64];
    let len = card.read(FILE, &mut bytes).unwrap();
    assert_eq!(&bytes[..len], b"other settings");
}

#[test]
fn staged_world_can_still_format_a_blank_or_save_normally() {
    for confirm in [true, false] {
        let mut dev = if confirm {
            RamCard::new()
        } else {
            RamCard::from_image(&replacement_image()).unwrap()
        };
        staged_save(&mut dev, confirm).unwrap();
        let mut card = Card::new(dev);
        card.validate_filesystem().unwrap();
        let mut bytes = [0u8; 64];
        let len = card.read(BACKUP, &mut bytes).unwrap();
        assert_eq!(&bytes[..len], b"new world");
        assert_eq!(card.read(WORLD, &mut bytes), Err(psx_mc::Error::NotFound));
        if !confirm {
            let len = card.read("BESLES-00000OTHER01", &mut bytes).unwrap();
            assert_eq!(&bytes[..len], b"keep me");
        }
    }
}

const FILE: &str = "BESLES-00000VOXSET1";
const TITLE: &str = "VoXide Settings";

fn profile() -> Profile<5, 0> {
    Profile::new(ActionMap::new([ActionBinding::UNBOUND; 5]))
}

#[test]
fn first_press_on_a_blank_card_asks_and_leaves_it_alone() {
    let mut card = Card::new(RamCard::new());
    assert!(psx_settings::load::<_, 5, 0>(&mut card, FILE).is_err());
    assert_eq!(
        save_to_card(&mut card, FILE, TITLE, &profile(), false),
        CardSave::BlankCard
    );
    assert!(card.into_inner().image().iter().all(|b| *b == 0));
}

#[test]
fn second_press_formats_the_blank_card_and_saves() {
    let mut card = Card::new(RamCard::new());
    assert_eq!(
        save_to_card(&mut card, FILE, TITLE, &profile(), false),
        CardSave::BlankCard
    );
    assert_eq!(
        save_to_card(&mut card, FILE, TITLE, &profile(), true),
        CardSave::Saved
    );
    card.validate_filesystem().unwrap();
    assert_eq!(psx_settings::load(&mut card, FILE).unwrap(), profile());
    let mut bytes = [0u8; psx_settings::MAX_RECORD_LEN];
    let len = card.read(FILE, &mut bytes).unwrap();
    assert_eq!(Profile::<5, 0>::decode(&bytes[..len]).unwrap(), profile());
}

#[test]
fn a_formatted_card_saves_at_once_and_keeps_its_other_files() {
    let mut card = Card::new(RamCard::new());
    card.format().unwrap();
    card.write("BESLES-00000OTHER01", "OTHER", b"keep me")
        .unwrap();
    assert_eq!(
        save_to_card(&mut card, FILE, TITLE, &profile(), false),
        CardSave::Saved
    );
    let mut bytes = [0u8; 64];
    let len = card.read("BESLES-00000OTHER01", &mut bytes).unwrap();
    assert_eq!(&bytes[..len], b"keep me");
}
