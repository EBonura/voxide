//! PlayStation memory-card save icon built from the shared block atlas.
//!
//! The 16x16 4bpp icon uses the grass block side tile, remapped so palette
//! index 0 stays transparent (the card manager's background) and the tile's
//! colours occupy indices 1..=10.

use psx_mc::{Block, Card, SaveIcon, FRAMES_PER_BLOCK, FRAME_SIZE};

use crate::tex;

const T_CLUT: usize = 0x60;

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

/// Replace the icon frames of an existing file on `card` (after a write).
#[optimize(size)]
pub fn patch_icon<B: Block>(
    card: &mut Card<B>,
    name: &[u8],
    icon: &SaveIcon,
) -> psx_mc::Result<()> {
    let first = card.find(name)?.ok_or(psx_mc::Error::NotFound)?;
    let base = ((first + 1) as u16) * FRAMES_PER_BLOCK as u16;
    let mut hdr = [0u8; FRAME_SIZE];
    card.device().read_frame(base, &mut hdr)?;
    hdr[2] = 0x11; // one icon frame
    let mut i = 0;
    while i < 16 {
        hdr[T_CLUT + i * 2] = icon.palette[i] as u8;
        hdr[T_CLUT + i * 2 + 1] = (icon.palette[i] >> 8) as u8;
        i += 1;
    }
    card.device().write_frame(base, &hdr)?;
    card.device().write_frame(base + 1, &icon.pixels)?;
    Ok(())
}

/// In-place write that also sets the file's icon frames.
#[optimize(size)]
pub fn write_in_place_with_icon<B: Block>(
    card: &mut Card<B>,
    name: &str,
    title: &str,
    data: &[u8],
    icon: &SaveIcon,
) -> psx_mc::Result<()> {
    card.write_in_place(name, title, data)?;
    patch_icon(card, name.as_bytes(), icon)
}

/// Write that also sets the file's icon frames. `safe` keeps the old file
/// until the new copy is whole (needs room for both); otherwise the file's
/// own blocks are overwritten in place.
#[optimize(size)]
pub fn write_with_icon<B: Block>(
    card: &mut Card<B>,
    name: &str,
    title: &str,
    data: &[u8],
    icon: &SaveIcon,
    safe: bool,
) -> psx_mc::Result<()> {
    if safe {
        // The icon goes in with the new chain, so the old file is freed
        // only after the new one is whole, icon included.
        card.write_with_icon(name, title, data, icon)
    } else {
        card.write_in_place(name, title, data)?;
        patch_icon(card, name.as_bytes(), icon)
    }
}
