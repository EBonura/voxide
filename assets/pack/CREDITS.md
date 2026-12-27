# Asset sources

Everything shipped with VoXide is CC0 1.0 (public domain) or the project's own
work, except the four Mulula VGM Loops pieces (CC BY 4.0, below). No Mojang
assets, code or data are used anywhere in this project.

## Code and design

VoXide 0.4.6 includes BwahFox's fork VoXide Deluxe 1.1.3
(https://github.com/BwahFox/voxide-deluxe), GPL-2.0-or-later: the world list,
the slot inventory, signs, boats, minecarts, rails, wool colours, demos, new
mob models and many fixes.

## Block textures

The "16x16 Block Texture Set" from OpenGameArt, CC0 1.0.

* Source: https://opengameart.org/content/16x16-block-texture-set
* License: https://creativecommons.org/publicdomain/zero/1.0/

`convert-pack` (in `tools/voxide-tools`) quantises the pack into a 4bpp atlas with one CLUT per
block and writes `game/src/texdata.rs`. Tiles the pack doesn't cover are drawn
procedurally in `game/src/tex.rs`: the crafting table, chest, the four tool
icons, the crack overlays and every mob face.

## Sound effects

Recordings are trimmed and resampled with ffmpeg, then cooked to SPU-ADPCM by
`convert-sfx` (in `tools/voxide-tools`), which writes the sample bank to
`assets/sfx/pak/chunk_3000.bin` and the lookup table to `game/src/sfxdata.rs`.
The bank is packed into WORLD.PAK on the disc and streamed into SPU RAM at
boot, so it never occupies main memory.

From Kenney.nl (https://kenney.nl), CC0:

* Impact Sounds: footsteps on grass, concrete, snow and wood; mining and
  generic impacts; a plank crack; a punch. These become `step_*`, `dig_soft`,
  `dig_stone`, `break`, `place` and `hurt`.
* RPG Audio: `dig_wood` (chop), `door` (doorOpen_1), `chest` (metalLatch).
* Interface Sounds: `click`, `confirm`.

From freesound.org, all CC0:

| sound | source |
| --- | --- |
| `pig` | "Pig Oink" by qubodup, freesound.org/s/442906/ |
| `cow` | "z-moo01" by Zozzy, freesound.org/s/59245/ |
| `sheep` | "sqeeeek_sheep" by sqeeeek, freesound.org/s/237103/ |
| `chicken` | "Chicken clucking 3" by MBPL, freesound.org/s/668803/ |
| `zombie` | "Zombie Groan 0" by OwNathan, freesound.org/s/754438/ |
| `bones` | "bones" by Kneeling, freesound.org/s/473526/ (skeleton and spider) |
| `bark` | "Short Dog Bark" by qubodup, freesound.org/s/827323/ |
| `hiss` | "hiss" by Reitanna, freesound.org/s/241562/ (sapper fuse) |
| `splash` | "Splash" by swordofkings128, freesound.org/s/398032/ |
| `eat` | "Crunch" by qubodup, freesound.org/s/816237/ |
| `explode` | "Explosion, short" by qubodup, freesound.org/s/171971/ |

`bow` (the string let go) and `arrow_hit` (an arrow landing) are not recordings:
`synth-sfx` (in `tools/voxide-tools`) writes them from a plucked-string model and
a falling sine with a noise burst, deterministically, into `assets/sfx/`, and
`convert-sfx` cooks them with the rest. They are this project's own and need no
credit.

## Music

### Mulula VGM Loops (CC BY 4.0)

Mulula VGM Loops, Simple Piano Music Vol 1 (the loops Aranha, Melodia, Nulo,
Pianeta, Side Label and Talher), licensed CC BY 4.0
(https://creativecommons.org/licenses/by/4.0/), https://mululavgmloops.itch.io/.

Changes: the loops are arranged into four longer pieces (a sequence of whole
loops with 4 second equal-power crossfades, a fade in and a fade out),
resampled from 44.1 kHz to 37.8 kHz, turned down to -16 LUFS, dithered to 16
bits and encoded as XA-ADPCM, by `tools/loop-mixer` and `convert-music` (`assets/music/tracks.txt`
has the seed, the command and the sha256 of each loop).

### OpenGameArt tracks (CC0)

Seven finished tracks from OpenGameArt, used under CC0 1.0
(https://creativecommons.org/publicdomain/zero/1.0/). Some pages also offer
OGA-BY 3.0 or other licenses; CC0 is the license used here. They are credited
on the in-game credits card anyway.

| Track | Author | Source |
| --- | --- | --- |
| Cave Theme | Brandon75689 (submitted by HaeIDB) | https://opengameart.org/content/cave-theme (CC0, also OGA-BY 3.0) |
| Lost in the meadows | Augmentality (submitted by HaeIDB) | https://opengameart.org/content/lost-in-the-meadows (CC0, also OGA-BY 3.0) |
| Bleeding Out | Brandon Morris (submitted by HaeIDB) | https://opengameart.org/content/bleeding-out (CC0, also OGA-BY 3.0) |
| From Here to Where? | Écrivain | https://opengameart.org/content/from-here-to-where (CC0) |
| Crystal Cave (song18) | cynicmusic / The Cynic Project (pixelsphere.org) | https://opengameart.org/content/crystal-cave-song18 (CC0) |
| Dreams of a Silver Tower | Tsorthan Grove | https://opengameart.org/content/dreams-of-a-silver-tower (CC0) |
| Mysterious Ambience (song21) | cynicmusic / The Cynic Project (pixelsphere.org) | https://opengameart.org/content/mysterious-ambience-song21 (CC0; also CC-BY 3.0, CC-BY-SA 3.0, GPL 3.0) |

cynicmusic's pages ask users to credit pixelsphere.org / The Cynic Project and
link to https://pixelsphere.org/.

Changes: decoded to 24-bit PCM with ffmpeg; Crystal Cave and Mysterious
Ambience (both under a minute) are played twice; every track is resampled to
37.8 kHz, levelled to -16 LUFS (up or down) under a -1.7 dBTP true-peak limit,
dithered to 16 bits and encoded as XA-ADPCM by `loop-mixer --tracks` and
`convert-music` (`assets/music/tracks.txt` has the commands and the sha256 of
each download).
