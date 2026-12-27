//! Every text the inventory, chest, furnace and crafting screens can show fits
//! its box. The font is 8 pixels a letter, so this counts letters in the source.

const INV: &str = include_str!("../../../game/src/inv.rs");
const MAIN: &str = include_str!("../../../game/src/main.rs");
const RECIPES: [&str; 2] = [
    include_str!("../../../assets/layouts/LAYOUT0.txt"),
    include_str!("../../../assets/layouts/LAYOUT1.txt"),
];

/// The info strip is 260 pixels from the text's left edge to its border.
const STRIP: usize = 32;
/// "HOLDING 127 " or a stack's own numbers share the strip with the name.
const NAME: usize = 16;
/// The crafting screen's box for what a recipe makes.
const RECIPE: usize = 15;

/// The quoted strings of `src`, comments left out.
fn literals(src: &str) -> Vec<&str> {
    let mut out = Vec::new();
    for line in src.lines() {
        let line = line.trim_start();
        if line.starts_with("//") {
            continue;
        }
        let code = line.split(" // ").next().unwrap();
        out.extend(code.split('"').skip(1).step_by(2));
    }
    out
}

/// The body of function `name`, or of the table `name`.
fn body<'a>(src: &'a str, name: &str) -> &'a str {
    let from = src.find(name).expect(name);
    let rest = &src[from..];
    let end = rest.find("\n}\n").into_iter().chain(rest.find("\n];\n")).min().unwrap();
    &rest[..end]
}

#[test]
fn every_line_of_the_info_strip_fits() {
    let all = literals(INV);
    assert!(all.len() > 80);
    for s in all {
        assert!(s.len() <= STRIP, "{} letters: {s}", s.len());
    }
}

#[test]
fn every_item_name_leaves_room_for_its_numbers() {
    for part in ["fn block_name(", "WOOL_NAMES: [", "ARMOR_NAMES: ["] {
        let names = literals(body(MAIN, part));
        assert!(names.len() >= 8, "{part}");
        for s in names {
            assert!(s.len() <= NAME, "{} letters: {s}", s.len());
        }
    }
}

#[test]
fn every_recipe_name_fits_its_box() {
    for table in RECIPES {
        for line in table.lines().filter(|l| l.starts_with("recipe")) {
            let s = line.split('"').nth(1).unwrap();
            assert!(s.len() <= RECIPE, "{} letters: {s}", s.len());
        }
    }
}
