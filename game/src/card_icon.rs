//! PlayStation memory-card save icon built from the shared block atlas.
//!
//! The 16x16 4bpp icon uses the grass block side tile, remapped so palette
//! index 0 stays transparent (the card manager's background) and the tile's
//! colours occupy indices 1..=10.

use psx_mc::{Block, Card, SaveIcon, FRAME_SIZE};

use crate::tex;


fn bgr555(r: u8, g: u8, b: u8) -> u16 {
    ((r as u16 >> 3) | ((g as u16 >> 3) << 5) | ((b as u16 >> 3) << 10)) & 0x7fff
}

/// The grass-block-side save icon for this game's memory-card files.
#[optimize(size)]
pub fn grass_block() -> SaveIcon {
    let tile = tex::T_GRASS_SIDE;
    let pal = tex::tile_palette(tile);
    let mut palette = [0u16; 16];
    let mut i = 0;
    while i < 15 {
        let (r, g, b) = pal[i];
        palette[i + 1] = bgr555(r, g, b);
        i += 1;
    }
    let mut pixels = [0u8; FRAME_SIZE];
    let mut y = 0;
    while y < 16 {
        let mut x = 0;
        while x < 16 {
            let src = (tex::tile_texel(tile, x, y) & 0x0f) as usize;
            let dst = if src < 15 { (src + 1) as u8 } else { 15 };
            let byte = (y * 16 + x) / 2;
            if x & 1 == 0 {
                pixels[byte] = (pixels[byte] & 0xf0) | dst;
            } else {
                pixels[byte] = (pixels[byte] & 0x0f) | (dst << 4);
            }
            x += 1;
        }
        y += 1;
    }
    SaveIcon::new(palette, pixels)
}

/// Write with the icon, keeping the old file until the new copy is whole
/// when the card has room for both; a card too full for that reuses the old
/// file's blocks for the part that does not fit.
#[optimize(size)]
pub fn write_with_icon<B: Block>(
    card: &mut Card<B>,
    name: &str,
    title: &str,
    data: &[u8],
    icon: &SaveIcon,
) -> psx_mc::Result<()> {
    card.write_fresh_first(name, title, data, Some(icon))
}
