# VoXide

**[Download the latest version on itch.io](https://bonnie-studios.itch.io/voxide)**

> **Largely written with agentic coding.** I direct the agents and test their work in two places: PSoXide's emulator, which profiles every cycle, and a real PlayStation, which shows me where the emulator is wrong. Working between them is where the accuracy and the speed come from. [How PSoXide is built](https://ebonura.github.io/PSoXide/how-its-built/)

It's also on the [PSoXide Demo Disc](https://bonnie-studios.itch.io/psoxide-demo-disc) with the other Bonnie Studios PlayStation games, and you can [play it in your browser](https://bonnie-studios.itch.io/psoxide).

A Minecraft-style survival sandbox for the PlayStation 1 by Bonnie Studios, built
on the PSoXide SDK. Version 0.4.6 brings in the work of
[BwahFox](https://github.com/BwahFox)'s fork,
[VoXide Deluxe](https://github.com/BwahFox/voxide-deluxe) 1.1.3, together with
the 0.4.5 inventory screens and a round of fixes. It has been tested in the
PSoXide emulator and not yet on a real PS1.

## Goal

BwahFox's fork focused on save-file longevity. The main
constraint of Minecraft-style games on the PS1 is that there is not enough RAM
to hold the whole world, so the best you can do is store the active chunks plus
the edits on top of them.

VoXide aims to get the most out of the limited number of edits that fit
in RAM and on the memory card. Most changes here are related to that goal, with
the occasional new feature or two.

The 4,096-record edit budget stores shapes rather than single blocks: a wall,
floor, fence line or filled cuboid of one block becomes one axis-aligned box
(up to 128 blocks per horizontal axis, even across chunk borders), so a
realistic build can hold tens of thousands of placed cells. Remember to reset
chunks once you are done with any builds in them.

## Technical details

The world is chunked and streamed. Chunks are 16x16x64 and recentre on the
player as you walk, so it never runs out. Terrain comes from seeded fixed-point
noise, which gives biomes, caves, ore banded by depth, lava pockets and a sea
level, with trees scattered on top of that.

From there it is most of the survival loop: mining and placing, crafting,
furnace smelting, hunger and health, farming, fluids that flow, fire that
spreads, animals you can breed and hostiles that come out at night, XP and
enchanting, and two other dimensions, the Inferno and the Void, if you build
the portals. Tall grass, flowers and saplings growing on grass pop off when
the block underneath them is broken (tall grass rolls its seed drop), and
generated meadow foliage is kept sparse so clearing land does not spend many
of the world's edits on plants.

Some things work differently to Java, deliberately. Crafting is a tabbed recipe
book, with a 2x2 grid on the player page that R2 fills in for a recipe, rather
than a 3x3 grid at the table, because placing items into a grid with a d-pad is
worse than picking what you want to make; Minecraft's own console editions made
the same call. You choose the weapon you swing at mobs, and the game still
picks the tool that suits the block you are aiming at. Doors, beds, levers,
redstone dust and torches, pistons and ladders are real shaped blocks (a door
is two blocks that face and swing, a bed is a foot and a head, dust carries
power 15 blocks and fades), and a block can carry state. Structures, falling
sand and hoppers are not in yet; boats, minecarts and flat/sloped rails are included.

Detailed terrain draws 20 blocks ahead (the outermost ring as coarse two-block
tops), projected on the GTE, using 2D greedy meshing over cached per-chunk face
pools that only rebuild the planes an edit actually touches.

The measured rate is **30fps** in the grassy, tree-and-flower terrain the game
spawns you into. The same renderer holds a locked **30fps** in sparse terrain
too: the sandier spawn it used to ship measures exactly that on the same route.
Trees and ground plants take a large share of the frame budget, but vegetation
won that trade on purpose, because a green world looks like the game it is
nodding to and a beige one does not.

What limits draw distance is the cost of projecting faces, not memory. I tried
imposters for the far ring and pulled them back out after measuring that they
drew no visible pixels.

Block art is the "16x16 Block Texture Set" from OpenGameArt, quantised to
per-block CLUTs by `tools/voxide-tools` (`convert-pack`); tiles the pack does
not cover are drawn in code. Sources are credited in `assets/pack/CREDITS.md`
and on the in-game credits screen. No Mojang assets, code or data are used.

## Worlds and options

- **Up to 99 named worlds** are kept on the memory card (`BESLES-00000VOXIDE01`
  through `...99`), each with its own name, seed and save. Saves are replaced in
  place; the loading screen shows the card icon where supported.
- **CREATE NEW WORLD** lets you set the world name, seed and options:
  **ENDLESS** (the normal streaming world) or a legacy **128×128** walled world;
  **SURVIVAL** or **CREATIVE**; **NORMAL** or **PEACEFUL**; and **NORMAL**,
  **FLAT** or **SKY ISLANDS** terrain. Sky Islands generates a deterministic
  archipelago of floating grass-topped stone islands with open sky between
  them; falling off the edge drops you into the void and respawns you at the
  island spawn point.
- Creative mode keeps the classic virtual catalogue: every catalogue item is
  available with unlimited placement/crafting/copying without filling your saved
  inventory first, gives a fresh pick a full stack, and copies stacks into
  chests without emptying your own. Switching to creative from the cheats menu
  does not stock your inventory. Peaceful worlds stop hostile mobs spawning or
  hurting the player.
- **Colored wool**: all 16 wool colors are placeable and appear in the BLOCKS
  inventory tab (after the sign) and in the creative catalogue. Survival
  dyes one white wool with an existing colored material at a crafting table:
  orange = magma paste, magenta = regen potion, light blue = glass, yellow =
  wheat, lime = sapling, pink = raw meat, gray = stone, light gray = iron
  ingot, cyan = diamond ore, purple = obsidian, blue = clay, brown = dirt,
  green = cactus, red = brick, black = coal ore. White wool itself is `WOOL`.
- **OPTIONS > GAMEPLAY > RESET CHUNK...** lists the loaded chunks in the 5x5
  ring around you that hold edits or are protected, with their coordinates and
  edit counts. Square marks or unmarks chunks (the footer shows `MARKED: n`),
  and Cross confirms the marked set (or just the highlighted chunk if none are
  marked). Triangle toggles the chunk's protection flag (`[P]`): protected
  chunks are skipped when marking and resetting, so a valued build cannot be
  erased by accident, and the flag is saved on the memory card until Triangle
  clears it. Chunks holding a portal you travel through or arrive in are
  protected automatically; Triangle can clear that flag like any other. The
  chosen chunks' edits, chests and furnaces are cleared and the world reloads
  once, keeping edits in every other chunk.
- When a chunk is generated again, any saved edit that matches the generated
  terrain is dropped automatically, so undoing a change back to the natural
  block does not leave an edit behind once the chunk reloads.
- Dropped items render as bobbing camera-facing icon sprites and are collected with a soft pop, with full stacks merging into matching slots and overflow staying on the ground.
- **SAVE AND QUIT TO TITLE** saves the world and returns to the title screen.
  PLAY GAME there opens the worlds list; LOAD WORLD there brings a saved world
  back through PLAY GAME's worlds list.
- Press **Select** on a saved world in the WORLDS list to copy it into the
  first free world slot as a backup. The source save is only read; the copy
  shows the memory-card progress screen and reports `COPIED` or the reason it
  could not finish (including `MEMORY CARD FULL` before any write). Split-region
  experimental worlds cannot be copied because their region files share names.
- **DEMOS** are hidden from WORLDS; press **Triangle** on the worlds list to
  list them, play one with Cross or delete it with Square. Recorded demos use
  one hidden card file each (`BESLES-00000VXDEMO01..99`, title `VOXIDE DEMO`).

## Build

VoXide uses the [PSoXide SDK](https://github.com/EBonura/PSoXide) as Cargo path
dependencies. `make` imports the exact SDK, editor/engine and emulator-library
revisions in `components.lock.json` into ignored `.psoxide/`; a sibling checkout
is not required. The SDK revision is on PSoXide's `release/voxide` branch: the
December SDK plus two memory-card writes, BwahFox's in-place write for a full
card and one that keeps the old save until the new one is whole.

```bash
git clone https://github.com/EBonura/voxide.git
cd voxide
make disc
```

BwahFox's fork also has a native PC port and a map editor, on its
[`pc-port` branch](https://github.com/BwahFox/voxide-deluxe/tree/pc-port). They
are not part of this repository.

```bash
make psoxide      # import the revisions in components.lock.json
make compile      # PSX-EXE only
make disc         # dist/voxide.cue + dist/voxide.bin
make install      # copy the disc into the local game library
make smoke        # boot through PSoXide headless and write captures/
make host-tests   # run the host test suite
```

The build needs a nightly Rust toolchain (pinned by `rust-toolchain.toml`,
which also pulls `rust-src` for the `mipsel-sony-psx` target) and Make. Host
Rust tools require a C/C++ linker. The asset converters, the benchmark tape
generator and the profile report are Rust crates in `tools/voxide-tools`, so
recooking source assets needs nothing else installed.

`make disc` writes `dist/voxide.{bin,cue}` and installs a copy under
`~/Downloads/ps1 games/VoXide/`; override that library with `GAMES_DIR`.
Keep each BIN/CUE pair together. For smoke tests, build the separate
[PSoXide emulator](https://github.com/EBonura/PSoXide-emulator) and pass
`make smoke FRONTEND=/absolute/path/to/frontend`. `PSOXIDE_FROM` is an
explicit source override for SDK development and demo-disc integration.

Release builds from GitHub use no `SYSTEM_AREA`, so downloadable builds ship
**without the Sony PlayStation license/splash screen**.
For a local build with the PS license screen, pass a retail disc to
`./build.sh --logo path/to/disc.cue`. Local `build/system-area.bin` copies are
ignored by git and never committed.

## Controls

The layout follows Minecraft Bedrock's PS4/PS5 defaults.

- Left stick: move (forward/back + strafe); D-pad works as a fallback
  (up/down walk, left/right strafe)
- Right stick: turn and look (a full push turns 117 degrees a second and
  pitches 98 at LOOK SPEED 100%)
- Cross: jump; hold it in water to swim up; in creative fly Cross rises and
  Circle sinks
- Circle: hold to sneak (slow, and you will not walk off a ledge); backs
  out of any menu
- Square: pocket crafting (planks, sticks, torches, the crafting table);
  everything else needs a placed crafting table, opened with L2, as in the
  original. L1/R1 page the category tabs (blocks, gear, items, food), D-pad
  selects, Cross crafts (hold for more), Triangle crafts as many as the
  ingredients allow, Select hides what you lack materials for, R2 lays a
  small recipe in the 2x2 grid
- Triangle: inventory, opened on the player page (armour, off hand, the 2x2
  grid). L1/R1 page to the item tabs, which list the real stacks you carry: 36,
  nine of them on the hotbar. Select shows the full catalogue instead of what
  you own, and L2/R2 page a long list
- In every inventory screen (item tabs and hotbar, the player page and its 2x2
  grid, chests, furnaces) the four face buttons mean the same thing, and a
  prompt bar at the bottom shows what each does for the slot under the cursor:
  Cross takes a stack, then places it (swapping with what is there); Square
  takes half, then places one; Triangle quick-moves the stack under the cursor
  (to the hotbar, back to the pack, across to the chest or furnace, wears
  armour, crafts all); Circle puts the stack in hand back, or closes the screen
  when the hand is empty
- Chests hold 27 slots of up to 127 items each (double stacks) and up to 24
  chests can stand in a world. Taking from a double stack fills the hand with
  a normal 64 stack and leaves the rest in the chest slot. Craft a furnace
  from 8 cobblestone; its fuel slot shows the fuel item and the number of
  smelts left (8 on coal, 7 after one item), Cross takes it back, Square takes
  half, and wood or planks are valid fuel too. Smelting takes 5 s a item.
- Tools are real inventory items with durability on each stack: crafting a
  replacement keeps the old tool in your pack/hotbar, and the tool you are
  holding decides mining speed/attack damage. The off-hand holds a real stack
  and L1+R1 swaps hands
- L2: use -- interact with the targeted mob or block (chest, furnace, bed,
  enchant table, door, lever), otherwise place/use the held block or item
  (bucket, wheat, ...); sneak + L2 force-places. With a food item in hand
  (bread, raw/cooked meat, raw fish), hold L2 to eat it; food is never eaten
  automatically. With the bow in hand L2 is held to draw and let go to shoot.
  A bone on a wild wolf tames it; L2 on a tamed wolf with a non-food item
  toggles sit/follow (meat still heals). Use a boat item (5 planks) on water
  to place a boat, L2 near a boat or minecart to ride it and L2 again to step
  off; while riding, the left stick steers (boats turn with the camera and
  reach 1.5x sprinting speed; minecarts follow connected rails, climb slopes
  and roll downhill under gravity up to 1.5x their normal top speed). R2
  breaks a boat or minecart back into its item. Rails craft from 6 iron ingots
  + 1 stick (16 rails) and minecarts from 5 iron ingots; place a minecart on a
  rail and drive it along the track. A rail placed beside a rail one block
  higher (or placed on the step next to a lower rail) auto-shapes into a
  sloped rail; removing the higher rail or a supporting block reshapes it
  back. Old flat-only rail builds still load and drive as before. On the
  on-screen keyboard (world names, seeds and signs), L3 toggles uppercase
  shift, R3 switches the symbol page, Square backspaces, Triangle inserts a
  space and Start confirms the field.
- Select: drop one item from the held stack; hold briefly to drop the whole
  stack. With SHOW COORDINATES on, the current
  chunk is shown too, matching the RESET CHUNK list
- R3: pick the block under the crosshair onto the hotbar (the item is selected
  if already on the bar; survival needs it in the pack, creative stocks it)
- R2: tap to attack the mob under the crosshair, hold to mine the targeted
  block (time scales with hardness and tool). As in Java, a mob in front of
  a block takes the crosshair: no block outline or cracks show behind it
- L1 / R1: hotbar previous/next (9 slots, wraps; an empty slot is an empty
  hand)
- L3 or double-tap forward: sprint (drops when forward stops; TOGGLE SPRINT
  turns L3 into a toggle)
- Start: the game menu -- BACK TO GAME, OPTIONS..., CONTROLS (every button on
  a two-page card), SAVE WORLD, RECORD DEMO, LOAD WORLD and SAVE AND QUIT TO
  TITLE.
  OPTIONS... opens VIDEO SETTINGS (brightness, screen position, UI safe area,
  view bobbing, show coordinates), MUSIC & SOUNDS (music and SFX volumes),
  STICK SETTINGS (look speed X/Y, invert look Y, look deadzone, move deadzone;
  each play session also calibrates a DualShock's resting stick centre from
  its first near-centre poll so a worn or off-centre pad reads neutral)
  and GAMEPLAY (tutorial, TOGGLE SPRINT, TOGGLE SNEAK, CHEATS and RESET
  CHUNK...), then SAVE SETTINGS to keep what you changed. The death screen
  shows where you died; loading a different world with unsaved changes asks
  for a second Cross press. Cross enters a page or does the row, left/right changes a value,
  Circle goes up one page (and closes the menu from the first), Start closes it
  from anywhere. Each page remembers its row
- Main menu: up/down moves between PLAY GAME, CONTROLS, SETTINGS, CREDITS and
  ATTRACT MODE; Cross confirms. PLAY GAME opens the worlds list, where you can
  load a named save or create a new world; CONTROLS and CREDITS open their
  cards; SETTINGS opens the same OPTIONS pages as the game menu, minus CHEATS;
  ATTRACT MODE chains demos directly until any controller input

Settings are never written on their own. Changes to the sticks, volumes,
brightness, screen position, UI safe area, view bobbing and the tutorial switch
last until you power off, unless you choose SAVE SETTINGS on the OPTIONS page
(SETTINGS on the main menu). That writes them to the memory card. On a blank
card, the first SAVE SETTINGS asks and the second formats it.

Earlier builds showed the controls card on the first PLAY and kept a "seen" mark
for it in the settings record. Nothing reads or writes that mark now; cards
with it set or not load as before.

A first run walks you through the basics with a chain of hint toasts: look,
move, jump, chop a tree, craft planks, craft a table, place it, open it, then
make a pickaxe. The tutorial starts off on a fresh settings record; OPTIONS >
GAMEPLAY > TUTORIAL turns it on.

Fresh settings also start UI SAFE AREA at 90% for TV overscan; existing saved
settings keep their stored values.

There are four tool classes, a pickaxe, axe, shovel and sword, each crafted
per tier from wood up to diamond and stored as real items with durability on
each stack. The held tool determines mining speed and combat damage; the wrong
tool works at bare-hand pace, and only a pickaxe of the right tier yields ore.
Old tools stay in your inventory instead of being replaced. The off-hand holds a
real stack: L1+R1 swaps hands, an off-hand torch lights the area, and while
holding a tool L2 places the off-hand block/torch without switching slots.
Incoming items top up an existing matching non-empty off-hand stack before the
hotbar/storage; an empty off-hand is not filled automatically.
Death keeps your inventory, hotbar and off-hand; worn armor is taken off into
the pack, and any piece that does not fit is dropped at the death spot. Any
item that would enter a full pack (crafting output, picked-up ground item,
furnace quick-take, broken chest contents, armor taken off) is dropped on the
ground instead of vanishing.

Holding up or down in any menu autorepeats after a beat.

### Jukebox

Craft a JUKEBOX at a crafting table from 8 planks and a diamond (8 planks and
one diamond ore here). L2 on a placed jukebox opens its picker: the eleven
in-game SOUNDTRACK pieces are listed first, followed by the tracks of an audio
CD in the drive. Square cycles the play mode (ONCE / LOOP / ALL; ONCE plays a
track and stops), Cross plays the highlighted track, Triangle stops playback,
and Circle closes the picker while playback continues. Normal background music
waits while the jukebox is active and resumes after it stops.

The console has one disc drive: to play a real music CD, open the lid and swap
the game disc for the CD when the picker says `AUDIO CD: INSERT DISC`; the game
keeps running from RAM and swaps back the same way for the soundtrack or a
restart. Audio CDs show numbered tracks, not song names. The soundtrack list
is hidden unless the game disc is in the drive (with an audio CD inserted only
its tracks are listed, and with no disc the picker says `INSERT DISC`).

### Demos

Press Start and choose RECORD DEMO to record a deterministic input replay. The
game requires the game disc and a formatted card, then asks how many card
blocks (1 to 4) the demo may use; Cross starts from a clean reload of the
current world (behind `PREPARING DEMO`) and shows a small `REC` label. Active
cheats such as HIDE HUD, GOD MODE and flight are captured with the recording
and restored during playback; the CHEATS menu and settings/difficulty rows are
locked while recording so mid-take changes cannot desync the replay, and the
input stream stores compact semantic stick direction/speed states plus a
separate run-length sim-tick stream. Normally creative mode keeps the live
virtual catalogue; recording a creative demo materialises the actual inventory
snapshot (64 of every creative catalogue item, marked by VOXS flag bit 5) only
for the demo while creative placement/crafting still gives unlimited items;
materialised snapshots use their real saved inventory, and normal creative play
keeps virtual mode. Each demo header also carries a frozen UI-layout revision
byte; current games use revision 1 (boats, minecarts and rails added to the
crafting/creative tables) while revision 0 stays frozen for older demos, and
the game packs the revision tables (`LAYOUT0.DAT`, `LAYOUT1.DAT`, ...) on
the game disc, reads only the revision a recording/demo names, and keeps old
revisions so future changes to creative inventory/crafting layout never shift
an existing demo's grid or recipe positions. While
recording, Start opens the menu with the take suspended and the row changes to
STOP RECORDING..., which offers resume, save or discard. Saving prunes the
starting snapshot to the chunks the take visited and writes one hidden
`BESLES-00000VXDEMO01..99` card file. If the game disc is removed, recording
pauses with `GAME DISC REMOVED` until the disc returns or the take is saved or
discarded. The jukebox only offers built-in soundtrack pieces during recording
and replays the chosen play/stop actions; audio CDs are blocked.

Triangles on the WORLDS screen opens the hidden DEMOS list: Cross plays a
demo, Square deletes it after confirmation, Circle backs out. The title
screen's `ATTRACT MODE` button starts continuous attract playback: when one
demo ends naturally the game loads the next demo directly (never returning to
the title between demos) until any real controller input returns to the title.
The game disc must be inserted for all demo playback (both card and CD demos;
the layout tables live on the disc). If it is removed during playback the demo
stops with a reinsert warning; title attract only offers demos while the game
disc is in the drive. Playback shows a small `DEMO` label, disables all card writes/saves,
formatting and pause/exit menus, and ends normally or on any real controller
input by returning to the title without saving. Sign reading and the sign editor replay their recorded
modal input frames (so the popup/typing UI and text play back automatically),
but sign edits stay in RAM and nothing is written to the memory card. When the title song ends naturally, the game checks
the memory card and picks one demo at random from every valid recorded card
demo plus the disc's `DEMO1.VXD` through `DEMO8.VXD` files in the root; CD
demos load behind `Loading world from CD...` and `Do not remove the CD from
the drive!`.

### Signs

Craft signs at a crafting table from 6 planks and a stick (three signs per
craft). Place a sign to open the keyboard and write a message of up to four
16-character lines; OK saves it and Circle leaves it blank. L2 on a placed sign
opens its message, and Circle or Cross closes it. Up to 16 signs can stand in a
world at once.

### Cheats

Press Start, then OPTIONS..., GAMEPLAY... and CHEATS.... Up/down picks a row,
left/right changes TIME, WEATHER and SPAWN, Cross acts, Circle goes back to
GAMEPLAY.

- FLY (NO CLIP): flight, which passes through blocks (the only flight switch)
- GOD MODE: health, hunger and breath stay full
- HIDE HUD: hide the whole gameplay HUD stack (crosshair, hotbar, hearts,
  tutorial prompts, held item and readouts) for clean screenshots or builds;
  menus still open normally
- GIVE EVERYTHING: 64 of every block and item, diamond tools and armour
- TIME: jump to sunrise, noon, sunset or midnight
- LOCK TIME: freeze the world clock at its current time of day (saved with the
  world, and respected by sleeping and the normal day/night cycle)
- WEATHER: clear, rain or a thunderstorm (as Java's /weather sets them),
  or LIGHTNING, a bolt four blocks in front of you
- SPAWN: any mob, dragon included, three blocks in front of you
- TO SPAWN POINT: back to the world spawn (or the bed you last slept in)
- TO INFERNO / TO VOID / TO OVERWORLD: cross as a portal would, with a
  return portal built where you land

Like Java's commands, they leave no mark on the world or its save, except
LOCK TIME, which is a persistent world flag.

The HUD carries hearts, hunger, air bubbles, armour pips, the XP bar and the
hotbar. Mining draws crack stages on the block itself rather than a progress
bar.

## Credits

The credited texture and sound assets are CC0 (public domain); the music is
seven CC0 OpenGameArt tracks plus four CC BY 4.0 Mulula VGM Loops pieces; game
code is [GPL-2.0-or-later](LICENSE). `assets/pack/CREDITS.md` has the full
breakdown and links; the short version:

- **Music** is from Mulula VGM Loops, Simple Piano Music Vol 1 (Aranha, Melodia,
  Nulo, Pianeta, Side Label, Talher), [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/),
  <https://mululavgmloops.itch.io/>, arranged into four pieces with crossfades,
  plus seven CC0 OpenGameArt tracks by Brandon75689, Augmentality, Brandon
  Morris, Écrivain, cynicmusic / The Cynic Project, and Tsorthan Grove; all are
  converted to XA-ADPCM and credited on the credits card. See "Music" below.
- **Block textures** are the "16x16 Block Texture Set" from OpenGameArt.
- **Sound effects** come from [Kenney](https://kenney.nl) (Impact Sounds, RPG
  Audio, Interface Sounds) and from freesound.org, where the recordings are by
  qubodup, Zozzy, sqeeeek, MBPL, OwNathan, Kneeling, Reitanna and
  swordofkings128.
- **The SDK** is [PSoXide](https://github.com/EBonura/PSoXide), which provides
  the GPU, GTE, SPU, pad, memory-card and CD layers this game is built on. The
  Voxide fork (`BwahFox/PSoXide`) adds the in-place memory-card write path used
  for space-constrained saves.
- **BwahFox** wrote most of what 0.4.6 adds, in the fork
  [VoXide Deluxe](https://github.com/BwahFox/voxide-deluxe) (GPL-2.0-or-later).

Tiles the texture pack doesn't cover (the crafting table, chest, tool icons,
crack overlays and mob faces) are drawn procedurally in `game/src/tex.rs`, and
the sound bank is cooked to SPU-ADPCM by `tools/voxide-tools` (`convert-sfx`).

## Music

The disc carries eleven pieces (about 25 minutes) streamed as XA-ADPCM (37.8
kHz stereo, about 92 MB in three `MUSIC<n>.XA` files): four Mulula VGM Loops
pieces and seven OpenGameArt tracks, some under two minutes and two under a
minute played twice. They follow Java except on the title screen: the title
starts a piece immediately, the music stops when a world loads, and in a world
every piece is followed by 10 to 20 minutes of silence, the first one included.
The pause menu does not stop it. MUSIC VOLUME sits next to SFX VOLUME in MUSIC
& SOUNDS and, like the other settings, reaches the memory card only with SAVE
SETTINGS; at 0 nothing plays.

The four Mulula pieces are made offline from six seamless loops by
`tools/loop-mixer`: a seeded sequence of whole loops, each played one or two
times, joined by 4 second equal-power crossfades, resampled to 37.8 kHz, turned
down to -16 LUFS and dithered to 16 bits. The seven OpenGameArt pieces are
finished tracks decoded with ffmpeg and levelled by `loop-mixer --tracks`;
tracks shorter than a minute are repeated twice, and quiet tracks are turned up
as well as loud ones down to -16 LUFS under a -1.7 dBTP true-peak limit. The
PS1 drive decodes one XA stream at a time, so overlapping loops is done offline.
`assets/music/tracks.txt` lists all the pieces, the credits card lines, the
exact render commands, source hashes and licenses; `make music MUSIC_SRC=<dir
of pieces> PSX_AUDIO_COOK=<built psx-audio-cook>` cooks them into
`assets/music/MUSIC<n>.XA` and `game/src/musicdata.rs`, which are committed (a
fresh clone and CI build the disc from them, with no WAV). The source masters
are not in the repo; `make music-check` with the same arguments cooks again and
fails if a single committed byte changes. Swapping the music is a change to
`tracks.txt`.

## Provenance

VoXide is developed with substantial AI assistance, with a human directing the
architecture, debugging and hardware verification. This is disclosed openly and
is **not** a clean-room claim. The same holds for the SDK underneath it; see
PSoXide's own provenance note.

## Trademark

VoXide is an original implementation inspired by Minecraft. It ships no Mojang
assets, code or data, and it is not affiliated with, endorsed by or associated
with Mojang Studios or Microsoft. Minecraft is a trademark of Mojang Studios.

## Recent changes

**0.4.6**: BwahFox's VoXide Deluxe 1.1.3 joins the game: up to 99 named worlds,
36 real item stacks, signs, boats, minecarts and rails, coloured wool and
recorded demos. The 0.4.5 inventory screens are back over the new slots. Worlds
saved by 0.4.5 load, and saving one makes a new world, so the old file stays.
Creating a world loads about 3 seconds longer than in 0.4.5.

The numbers below are BwahFox's VoXide Deluxe versions; all of them are in
VoXide 0.4.6.

**1.1.3**: furnace fuel is visible and removable (the fuel slot shows its item and smelts left; Cross takes it back, Square takes half; fuel kind is kept in the existing furnace pad byte, read as coal in older saves), smelting is 5 s an item again, Square places one item into an empty chest/furnace slot and the prompt says `PLACE/ONE`, chests store double stacks (up to 127 items per slot) and up to 24 chests can stand in a world (about 3x the old total chest capacity with the same VOXS v26 record layout), Triangle quick move tops up chest double stacks to 127 and fills a furnace input/fuel slot (or moves fuel back to the pack), placed furnaces use the furnace hotbar art on their side faces, a full movement-stick throw reaches D-pad sprint speed (outer saturation at 100 counts), and demo recording skips all simulation/streaming on pause frames and no longer latches Circle/Cross/Square pause-close tails out of gameplay only on the recording pass, so pausing during a take no longer desyncs playback.

**1.1.2**: demo and PC-port polish. Demo playback now keeps a 60 Hz take's real duration on slower PS1/PC frames using a VBlank-paced clock (skipping intermediate renders while preserving simulation and deterministic streaming), replays recorded START presses that close crafting/inventory/container menus without opening pause, and stops the confirm button still held from the start prompt from being recorded as a jump. The diagnostics/gate disc builds with `hot=250` so its receipts state fits again; the shipping link leaves 2,728 B free RAM. The native PC port adds the PC OpenGL renderer default (window-sized framebuffer, ultrawide FOV, perspective-correct textures, smooth pre-seal float vertices, optional PS1 renderer), F2 settings, title screen and title-menu mouse UI, direct keyboard typing for signs and world name/seed fields (demos keep the pad OSK), fast PS1-compatible memory-card I/O, and the demo playback/START/jump fixes above.

**1.1.1**: shaped-block visibility culling and two small fixes. Stairs, doors, beds, fences and wire now pass a whole-cell frustum test before projecting, nearby shapes draw first, and off-screen world quads are rejected; dense builds no longer starve the 256-quad plant/shape pool, fixing missing/flickering shapes and raising the dense-build replay from 9.8 to 15.6 fps without changing the pool budget. The sign read/edit modal now settles the in-flight gameplay frame before swapping buffers, removing the one-frame flash when opening a sign. Minecarts coast much longer (drag 252/256 instead of 244/256, settling below 32 Q8), so downhill and flat momentum lasts several seconds. The native PC port is included in the 1.1.1 release with VXDM demo recording/playback/attract mode, per-demo layout revisions, textured mob bodies, held-item/sky rendering and the 1.1 UI screens. Shipping link passes the cache/inline gates with 6,024 B free RAM.

**1.1.0**: sloped rails and minecarts. Rails now have flat NS/EW and four ascending slope states (`+Z/+X/-Z/-X`, palette ids 233..238 after the reserved tool-item range) and auto-shape into slopes from neighbouring rail heights when placed, broken or unsupported; rails with no height step orient along their line, and legacy state-0 rails keep their 1.0 four-way connections so existing saves still drive. Minecarts follow port-matched flat and sloped rails, climb with rider power, roll downhill under gravity up to 1.5x their normal top speed, carry momentum onto flat track, drop their item if a supporting rail pops, and still turn at corners. Saves bump to VOXS v26 (same layout as v25, adding the sloped-rail palette states) with a rolling window of v25/v24; 1.0 saves load unchanged and v23/older use `docs/SAVE-CONVERSION.md`. Host save tools accept v26. Cancelling the RECORD DEMO size prompt now resets the card-job scratch in place instead of building a ~45 KB `CardJob` temporary on the PS1 stack, fixing the freeze if you leave the menu without recording. The on-screen keyboard gains controller shortcuts: L3 toggles Shift, R3 switches symbols, Square backspaces, Triangle inserts a space and Start confirms, with the shortcuts shown on the panel. The PGO layout was refreshed and the shipping link leaves 15,464 B free RAM and 5,384 B boot-overlay headroom.

**1.0.0**: the slot-inventory 1.0 release. VOXS v25 stores 36 real item stacks plus the 9-slot hotbar, 4 armor stacks and an off-hand stack (reading and migrating v24/v23), with per-stack tool/armor durability, held-tool mining/combat, 27-slot chests and the rebuilt STORAGE/PLAYER/container inventory screens. Adds boats, minecarts and rails (layout revision 1, dedicated vehicle icons, water steering and rail following, saved in the v25 tail), PS1 world copy/backup from WORLDS with preflight/recovery messages, textured bobbing/spinning dropped items with pickup pop, species-specific mob silhouettes with creeper swell and dragon wing animation, calibrated DualShock resting centres, manual food eating and `RAW_FISH` fishing, lighter meadow foliage with automatic foliage pop-off, adaptive dense-crop plant draw distance (shrink fast, grow back slowly with hysteresis), manual colored-wool dyeing recipes, and DEMO1..6/8 refreshed to v25/layout 1 (DEMO7 Greenvale remains the legacy v24/layout 0 recording). The PS1 shipping link leaves 17,416 B free RAM and 7,336 B boot-overlay headroom; all gate journeys and the refreshed goldens pass.

**0.9.1**: PS1 demo/attract playback now calibrates each DualShock's resting stick centre when a demo starts and uses a 60-count stick-cancel deadzone, so a worn or off-centre pad at rest no longer exits playback while buttons and deliberate stick pushes still do; garbled pad polls are ignored for cancel and the calibration resets with the session. Receipt/gate builds keep the boot-only intro helpers compact enough for the boot overlay region. Shipping link: 14,376 B free RAM.

**0.9.0**: demo recording and playback -- record from the pause menu with a
1..4 block card budget, hidden `BESLES-00000VXDEMO01..99` single files with
semantic direction/speed sticks, event + sim-tick RLE input, optional audio and
a pruned VOXS snapshot, Triangle DEMOS list with play/delete, CD `DEMO*.VXD`
title attract with CD loading/removal warnings, and full playback sandboxing;
existing demos were converted to VXDM v2 (all example-card demos now fit 2
blocks each); the CD attract set holds one recorded demo per original example
world (`DEMO1..DEMO8`). Mobs, arrows, drops, particles, TNT, lightning and fire replay
deterministically from the same cold start (mob fights and explosions stay in
sync with the recording), dense wheat/crop fields render completely again (the
per-frame plant quad pool and per-chunk plant/shape list were raised for the
Greenvale farm), legacy v1 demos convert with exact signed axes so long takes
do not drift (Sun Pyramid demo 2 fixed), title attract avoids repeating the
last demo when another exists, and locked setting rows only beep on an attempted
change, not on highlight. The title's `ATTRACT MODE` button chains demos
directly until real controller input; title-song-end attract still starts after
a song ends, and both work with MUSIC at 0% (a silent title piece runs out its
nominal length before handing over), while muting a playing title piece
schedules that timer for the remaining duration. All 16 wool colors are now placeable (15 new colored
wool kinds, extra per-color CLUT rows, creative catalogue and crafting-table dye
recipes using existing colored materials), and placing a block over a dropped
item pushes the drop up onto the block's top surface instead of burying it.
Normal creative stays virtual (switching from the cheats menu no longer fills
the inventory with 64 of everything); only demo snapshots materialise the
catalogue and mark VOXS flag bit 5, so old saves without it load virtual and
the save layout stays v24. Demo headers now also freeze the creative/crafting
UI layout revision (`LAYOUT<n>.DAT` on the disc; `convert-layout` builds them
from `LAYOUT<n>.txt`), so a future randomised inventory or recipe layout keeps
old demos on their original grid and recipe positions; all demo playback and
recording require the game disc, and only the relevant revision is loaded into
`save::JOB` scratch. The boot intro is now adapted from `PCSLOGO2001.sb3`:
the white Purring Cat Studios logo fades in and out with a slight zoom on black
over 4.07 s, with the project's own non-copyrighted 3.24 s soundtrack baked to
the tracked `assets/intro/INTRO.XA` (the old cat-face/Petscop intro is gone and
the soundtrack now ships in public builds). Snow now spreads to open dirt like grass; closing a
menu no longer leaks the closing button into the world (closing a chest no
longer sneaks); and looking straight up keeps a clean sky dome instead of
painting ground haze across the lower half and clipping the sun/moon. PS1 release uses
`opt-level = 2`; shipping link: **13,992 B free RAM** (updated after the entity-sync,
menu, plant-render, demo-fix, colored-wool, drop-push, virtual-creative and frozen-layout changes;
see the changelog for details).

**0.8.1**: fixed the loading screen backdrop fading to white (or black) on
real hardware when a non-default BRIGHTNESS setting was active, across boot,
save, load and portal loading screens, and gave chunk resets their own
`RESETTING CHUNK` loading screen instead of the memory-card load screen. PS1
link: 9,560 B free RAM, 2,980 B boot-overlay headroom. See the changelog for
details.

**0.8.0**: Sky Islands world type -- a deterministic archipelago of floating
grass/dirt/stone islands with open sky between them, a void fall/respawn, ore
veins placed relative to each island's stone band, and a tuned default seed;
coal is also more common in normal worlds. New cheats: LOCK TIME (persistent
world clock freeze) and HIDE HUD on PS1; PC adds F1 HUD hide and L time lock.
Save format is now VOXS v24 with diagonal ribbon edit records (thickness
2..16) while v1..v23 still load; save/load compaction re-boxes fragmented
records of every block kind, packed-save validation rejects undefined line bits
and out-of-order records, grown trees reserve 40 slots, and streaming base-match
sync scans only the local home-chunk window. Host tools `save-inspect` and
`save-vacuum` inspect/repack worlds on raw `.mcd`/`.mcr` images. Players
now walk up slabs and stairs automatically on PS1 and PC. PS1 link:
9,656 B free RAM, 3,076 B boot-overlay headroom. See the changelog for details.

**0.7.3**: tamed wolves can sit and stand with L2 / right-click
(use a non-food item; meat still heals), stay put while sitting, and keep their
sitting state across save/load. Wild wolves are tamed by using a bone on them.
Decorating leaves that decay now roll the same 1-in-20 sapling drop as leaves
broken by hand, and trees grown from saplings now record every trunk and leaf
cell so they survive reloading. VOXS stays v23 (the sitting flag uses the old
unused wolf-record pad byte). See the changelog for details.

**0.7.2**: fragmented AIR edits (such as random leaf decay after chopping a
tree) are re-boxed into maximal cuboids on save/load; the WORLDS menu shows a
card-reading notice instead of freezing while it scans slot 1; fresh settings
start with the tutorial OFF and UI safe area at 90%. See the changelog for
details.

**0.7.1**: diagonal lines of one block are one edit record (horizontal and 3D),
saved in VOXS v23 with older saves still loading; adjacent doors pair as real
double doors (coplanar closed, outward-opening mirrored leaves); large saves
load through a direct packed-record path instead of a quadratic scan and no
longer remesh twice; leaves stop decaying at unloaded chunk edges and filling
the edit reserve; fixed a false edit limit when overwriting inside a box or
line. See the changelog for details.

**0.7.0**: R3 pick-block, death coordinates and cheat return,
world-list metadata and last-world selection, unsaved-change guard, coordinates
option outside cheats, vertical look speed, toggle sprint/sneak, hold Select
to drop a stack, hold Triangle to quick-move a whole chest/furnace pane, L3
hotbar sort, durability warnings, clearer furnace status, slow leaf decay and
fences that entities cannot jump over. See the changelog for details.

**0.6.2**: open dirt touching grass (including diagonally across slopes and
steps) slowly spreads grass at 5/20 per minute, with no sunlight requirement;
the legacy 5x5x6 spawn/arrival block-carving pocket was removed so spawning,
loading and portal arrivals no longer delete nearby terrain.

**0.6.1**: edit boxes now use world coordinates, so a wall, floor, roof or line
that crosses chunk borders is still one record (up to 128 cells per horizontal
axis). Loading an older v21 save merges adjacent chunk-local boxes; a full
4,096-box city save loaded as 2,299 boxes with 1,797 slots free. Saves now use
VOXS v22 (older saves still load); `MAX_AO_QUADS` trims 640 -> 384 to make room.

**0.6.0**: edits are stored as axis-aligned boxes, so walls, floors, fences and
strip mines compress from many cells to one or a few records within the same
4,096-record budget; saves now use VOXS v21 (older saves still load), and the
loading screen appears before a saved world is read from the card.

**0.5.2**: PS1 free RAM raised from 10,856 B to 30,200 B by trimming the shared
face arena and AO packet pool; gameplay limits, save format and behaviour are
unchanged.

**0.5.1**: chunk protection in `RESET CHUNK...` (`Triangle` toggles `[P]`),
exact memory-card space preflight with `MEMORY CARD FULL` feedback, a
`REINSERT GAME DISC` failsafe when soundtrack streaming fails, and a
disc-aware jukebox; saves now use format v20 (older saves still load).

**0.5.0**: eleven-piece soundtrack with seven CC0 OpenGameArt tracks and random
title splashes with a travelling wave; title music starts immediately; the
first world piece waits the standard 10–20 minutes; saved edits that match
regenerated terrain are pruned when chunks reload; fluids no longer overwrite
solid blocks sideways; both stick deadzones default to 60 for older controllers.

See the [changelog](CHANGELOG.md) for the full history.
