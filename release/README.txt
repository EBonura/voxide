VoXide Deluxe (PSX)  -  v1.1.3
===============================

A Minecraft-style survival sandbox for the PlayStation 1, written in Rust on
top of the PSoXide SDK.

This public release is built from the repository without the Sony PlayStation
license/splash screen. This package is the PS1 disc; the
native PC port is also included in the 1.1.3 release downloads as a separate
Linux x86_64 zip with the map editor and PC README, now at 1:1 parity with the
PS1 build (PC OpenGL renderer, F2 settings, title mouse UI, keyboard text
entry, demo fixes and PS1-compatible saves; only the PS1 license screen and
audio-CD drive are absent).

New in v1.1.3 (playtest fixes):
- Furnace fuel is visible and removable: the fuel slot shows the fuel item
  (coal, wood or planks) and whole smelts left, Cross takes the remaining fuel
  back (partial fuel rounds up to one item), Square takes half or deposits one,
  and the fuel kind is stored in the existing furnace pad byte (older saves
  read as coal; VOXS v26 layout unchanged).
- Smelting is 5 s an item again (half Java's 10 s), and Square places one item
  into an empty chest/furnace slot with the `PLACE/ONE` prompt.
- Chests hold double stacks of up to 127 items per slot and up to 24 chests can
  stand in a world (~3x the old total capacity, same v26 record layout); taking
  fills a normal 64 stack and leaves the remainder, and Triangle quick move
  tops up matching chest stacks to 127 and fills a furnace input/fuel slot.
- Placed furnaces use the furnace hotbar art on their side faces (stone top and
  bottom) instead of plain stone.
- Full movement-stick throw now saturates at 100 centred counts so joystick
  walking/sprinting matches D-pad speed; recorded demos encode the same radius.
- Demo recording pause determinism: pause frames and pause open/close frames no
  longer advance simulation, streaming, world ticks, tutorial/swing, actions or
  bow reset, and pause-close Circle/Cross/Square tails now reach world input in
  recording as in playback (only START stays latched so a held close press
  cannot reopen pause). Existing pre-1.1.3 demos can still desync.
- Shipping PS1 link leaves 2,760 B free RAM with 872 B boot-overlay
  headroom; version bumped to 1.1.3 (`VERSION`, crate manifest/lock, release
  docs) and PS1/PC stay in sync.

Includes the v1.1.2 release (demo and PC polish):
- Demo playback keeps a 60 Hz take's real duration on slower PS1/PC frames
  using a VBlank-paced tick clock (skipping intermediate renders while
  preserving simulation and deterministic streaming), replays recorded START
  presses that close crafting/inventory/container menus, and no longer records
  the held start-prompt confirm as a jump.
- PC port: modern OpenGL renderer by default at the window's framebuffer
  resolution with dynamic ultrawide FOV, perspective-correct textures, smooth
  float vertices and the faithful PS1 software renderer option; F2 settings
  overlay; title screen/title-menu mouse UI; direct keyboard typing for signs
  and world name/seed fields (demo recording/playback keeps the pad OSK);
  faster PS1-compatible memory-card I/O.
- Diagnostic/gate disc builds use `hot=250` inlining so receipts fit in RAM;
  shipping link leaves 2,728 B free RAM.

Includes the v1.1.1 release (performance and polish):
- Shaped-block rendering fix: stairs, doors, beds, fences and wire now use a
  whole-cell frustum test, nearby shapes draw first, and off-screen world quads
  are rejected. Dense builds no longer starve the 256-quad plant/shape pool,
  fixing missing/flickering shapes and lifting the dense-build replay from
  9.8 to 15.6 fps without changing the budget.
- Sign read/edit cards settle the in-flight gameplay frame before swapping,
  fixing the one-frame screen flash when opening a sign.
- Minecarts keep momentum several seconds longer (rolling drag 252/256, with
  low-speed settle), so downhill and flat coasting feels right.
- PC port parity release: VXDM demo recording/playback, DEMOS list, CD
  DEMO*.VXD attract + ATTRACT MODE chaining, frozen LAYOUT0/1 demo revisions,
  textured mob faces/bodies + LOD, first-person held item models, PS1 sun/moon/
  stars/clouds/lighting and PS1-style title/world/pause/controls/options/UI.

Includes the v1.1.0 release (sloped rails and VOXS v26):
- Sloped rails: place a rail beside a higher rail (or on a step below one)
  and it auto-shapes into a ramp; flat rails orient along straight runs and
  corners stay four-way. Rails with heights render as stepped slopes, while
  old 1.0 rails keep loading and driving unchanged.
- Minecarts climb and descend sloped rails with gravity, carry downhill
  momentum up to 1.5x their normal top speed, still corner and turn the
  rider, and drop back as items when their supporting rail pops.
- On-screen keyboard shortcuts: L3 toggles Shift, R3 switches symbols,
  Square backspaces, Triangle inserts a space and Start confirms the field.
- Fixed freeze after backing out of RECORD DEMO without recording (the
  card-job scratch reset overflowed the PS1 stack); cancelling returns to the
  pause menu and the world resumes normally.
- VOXS v26: same layout as v25 with the new rail palette states (ids 233..238;
  all old ids unchanged). Reads v25 and v24 saves; v23 and older convert via
  docs/SAVE-CONVERSION.md. Host save tools accept v26.
- PS1 shipping link leaves 15,464 B free RAM and 5,384 B boot-overlay
  headroom; PGO layout refreshed.

Includes the v1.0.0 release (1.0 / 0.10 slot inventory):
- Slot inventory overhaul and VOXS v25: 36 real stacks plus the 9-slot hotbar,
  4 armor stacks and a real off-hand stack; per-stack tool/armor durability,
  held-item tools, 27-slot chests, rebuilt STORAGE/PLAYER/container screens,
  and v24/v23 migration. Saves remain byte-compatible with the PC port.
- Boats, minecarts and rails: crafting recipes and creative catalogue entries
  in layout revision 1, dedicated inventory/hotbar icons, water steering with
  drag and wake particles (boats reach 1.5x sprinting speed), connected-rail
  minecart driving with automatic cornering, and a compact v25 vehicle tail
  in saves.
- World copy/backup from the WORLDS screen (Select), with free-space preflight,
  source-save protection and MEMORY CARD FULL/COPY FAILED feedback.
- PS1 feedback polish: species-specific mob models, creeper swell and
  dragon wing animation, textured spinning/bobbing dropped items and pickup
  pop, calibrated DualShock resting-stick centres, manual food eating, RAW_FISH
  fishing, colored-wool dyeing recipes, lighter meadow foliage with foliage
  pop-off, and improved title/menu/inventory/recipe screens.
- Refreshed attract demos: DEMO1..6 and DEMO8 use VOXS v25/layout revision 1;
  DEMO7 Greenvale remains the original v24/layout 0 recording for legacy
  playback. All demo playback and recording still require the game disc.
- Host tools save-inspect and save-vacuum understand v25 saves (chests and
  vehicle tail); the PS1 shipping link leaves 17,416 B free RAM and 7,336 B
  boot-overlay headroom, and the full no-hardware gate suite passes.
- Also includes the v0.9.1 DualShock demo-cancel calibration and boot-intro
  helper size work below.

Includes the v0.9.1 release:
- PS1 demo/attract playback calibrates the DualShock's resting stick centre
  at each demo start and uses a 60-count stick-cancel deadzone, so an
  off-centre or worn pad at rest no longer cancels demos; buttons and
  deliberate stick pushes still exit immediately.
- Boot-only intro helpers are size-optimised so receipt builds fit the boot
  overlay region.

Includes the v0.9.0 release:
- Demo recording and playback: Start > RECORD DEMO records a deterministic
  input replay with a 1..4 memory-card block budget, saves one hidden
  BESLES-00000VXDEMO01..99 file with a pruned VOXS snapshot, and plays from
  Triangle on the WORLDS screen (with delete). The game disc must be inserted
  for recording and all playback; frozen UI layout revisions (LAYOUT0.DAT,
  LAYOUT1.DAT, ...) live on the disc so future creative/crafting layout changes
  do not shift old demos, and only the demo's revision is loaded. Playback is
  sandboxed from all card/save/exit actions and ends normally or on a real
  Start/Cross/Circle.
- CD demo attract mode: DEMO1.VXD..DEMO8.VXD in the disc root carry one
  recorded demo per original example world (Castle Town, Metropolis, Grand
  Cathedral, Sun Pyramid, Sky Citadel, Harbor Lighthouse, Greenvale Farm,
  Dwarven Deep Mine) and share the title-song-end random pool with recorded
  card demos. The title's ATTRACT MODE button chains demos directly from one to
  the next, skipping the title until any real controller input.
- Title attract works with MUSIC at 0%: a muted title piece times out after its
  nominal duration instead of leaving the title screen permanently idle.
- Long title-screen error banners (such as `DEMO STOPPED: REINSERT GAME DISC`)
  are centered under the menu instead of running off the right edge.
- Recording captures active HIDE HUD / GOD MODE / flight cheats and restores
  them on playback; cheats are locked while a take is recording.
- Entities stay synced in demos: mobs, arrows, drops, particles, TNT, lightning
  and fire replay deterministically from the same cold start for recording and
  playback (mob fights and explosions stay identical), with locked setting rows
  only beeping when a change is actually attempted.
- Snow now spreads to open dirt the same way grass does.
- Closing a menu no longer leaks its closing button into the world (closing a
  chest no longer triggers sneak).
- Looking straight up keeps a clean sky dome (no horizon/ground haze across
  the lower screen and no clipped sun/moon).
- Wheat/crop fields render completely (larger per-frame plant quad pool and per-chunk plant/shape list).
- Legacy v1 demo conversion now uses exact signed stick axes, fixing drift/desync on long converted takes (Sun Pyramid demo 2 reconverted); title attract avoids repeating the last demo when another is available.
- New Purring Cat Studios boot intro from PCSLOGO2001: the white logo fades in with a slight zoom on black, holds, and fades out over 4.07 s, with the project's own non-copyrighted 3.24 s soundtrack included on the disc (`assets/intro/INTRO.XA`). Skip still works with Cross/Circle/Start.
- Colored wool: all 16 wool colors are placeable, appear in the BLOCKS inventory tab and creative catalogue, and can be dyed at a crafting table from one white wool plus a colored material (see the changelog/docs for the recipe list). The 15 colored kinds reuse the wool tile with per-color CLUT rows, so the 128-tile atlas and save format are unchanged.
- Normal creative play keeps the classic virtual catalogue; switching to creative from the cheats menu no longer fills the inventory with 64 of everything. Only creative demo recordings materialise the catalogue into their snapshot and mark VOXS flag bit 5, so existing demos stay stable while normal saves remain virtual.
- Placing a block over a dropped item pushes the drop up onto the placed block's surface instead of burying it; doors and beds check both cells they place.
- PS1 size pass: release opt-level 2; shipping link has 14,376 B free RAM.

Includes the v0.8.1 additions:
- Fixed the loading screen backdrop fading to white (or black) on real
  hardware when BRIGHTNESS was not DEFAULT, across boot, save, load and portal
  loading screens.
- RESET CHUNK now shows its own RESETTING CHUNK loading screen instead of the
  memory-card loading warning.
- PS1 shipping link: 9,560 B free RAM, 2,980 B boot-overlay headroom.

Includes the v0.8.0 additions:
- Sky Islands world type: a deterministic archipelago of floating grass,
  dirt and stone islands with open sky between them, selectable on the create
  screen (Normal / Flat / Sky Islands). Spawn picks an open flat-topped island,
  falling into the void respawns you, and all four ores (coal, iron, gold,
  diamond) generate relative to each island's stone band. Default seed 0 gives
  a compact showcase archipelago. Coal is also more common in normal worlds.
- Time-of-day lock: LOCK TIME on the PS1 CHEATS page freezes the world clock at
  the current time; saved with the world, respected by sleeping and the
  day/night cycle. PC toggles it with L.
- HUD-hide cheat: HIDE HUD on PS1 hides the gameplay HUD (crosshair, hotbar,
  health/hunger/XP, held item, prompts and readouts) while menus still draw;
  PC toggles it with F1.
- VOXS v24: diagonal ribbon edit records (thickness 2..16) for sloped walls,
  ramps, roads and bridges, while v1..v23 saves still load. Save/load
  compaction now re-boxes fragmented records of every block kind, packed-save
  validation rejects spare/undefined bits and non-canonical record order,
  streaming sync scans only the local home-chunk window, and grown trees
  reserve 40 edit slots instead of 128. Host tools save-inspect and
  save-vacuum inspect or conservatively repack raw card images (including
  ribbons and split-world region files).
- Triangle-button UI badges now show `/\` instead of `T`/`TRI`.
- PC port: Options adds a persistent 30 FPS CAP (off by default), and the
  port is synced with Sky Islands, time lock, HUD hide and v24 saves.
- Auto step-up: walking players climb slabs and stairs without jumping (PS1 and PC).
- PS1 shipping link: 9,656 B free RAM, 3,076 B boot-overlay headroom.

Includes the v0.7.3 additions:
- Tamed wolves can sit: L2 on PS1 / right-click on PC with a non-food item
  toggles sit/follow (meat still heals). Sitting wolves stay put, do not
  follow, teleport, chase or bite, and render as a low loaf. Wild wolves are
  tamed by using a bone on them; tame/sit show a brief message. The sit flag
  uses the old unused wolf-record pad byte, so saves stay VOXS v23 and older
  clients still read them (standing).
- Saplings grown into trees now log every trunk and leaf cell as edits, so
  reloading keeps the full tree instead of just the base stump.
- Decorating leaves that decay now roll the same 1-in-20 sapling drop as
  leaves broken by hand.
- Refreshed PGO layout leaves 8,248 B free in the shipping PS1 link.

Includes the v0.7.2 additions:
- AIR edit coalescing on save/load: leaf decay and breaking placed leaves in
  random order left dozens of fragmented AIR boxes; saving or loading now
  re-boxes AIR overrides into maximal cuboids (never increasing the record
  count). One standard tree settles to its optimal 8 AIR edits instead of
  around 17 fragmented ones.
- The WORLDS menu shows READING THE MEMORY CARD IN SLOT 1... before scanning
  the card (and when refreshing after a delete), instead of looking frozen.
- Fresh settings default to TUTORIAL OFF and UI SAFE AREA 90% for TV overscan;
  existing saved settings keep their values. The PC port's fresh UI safe area
  default is also 90%.
- Refreshed PGO layout leaves 8,248 B free in the shipping PS1 link.

Includes the v0.7.1 additions:
- Diagonal lines of one block (horizontal and 3D stair-step runs) are now one
  edit record, just like a box, within the fixed 4,096-record limit.
- Saves use VOXS v23: diagonal lines share the 6-byte world record with a 0xF
  marker; older saves v1-v22 still load and old diagonal single-cell saves
  compress into line records. PS1 and PC stay byte-compatible.
- Double doors: two same-wall door leaves keep their closed panels coplanar and
  get mirrored hinges so either leaf opens outward independently. New door
  hinge states live after every old palette id, so old saves decode unchanged.
- Loading large saves no longer freezes: v22+ packed records load through a
  direct canonical append instead of quadratic overlap/merge scans, and load/
  reset no longer applies the edit log and remeshes the whole ring twice.
- Leaves at loaded-chunk edges no longer decay just because the trunk sits in
  an unloaded neighbour; that passive leak had been filling the edit reserve
  with AIR edits while walking around. Genuine trunkless leaves still decay.
- Fixed a false WORLD EDIT LIMIT when overwriting a cell inside an existing box
  or line.
- Refreshed PGO profile/layout leaves 14,376 B free in the shipping PS1 link.

Includes the v0.7.0 additions:
- R3 picks the block under the crosshair onto the hotbar (survival requires
  owning it; creative stocks it). Hold Select to drop a whole stack, and hold
  Triangle in a chest or furnace to quick-move every stack in that pane; L3
  sorts the hotbar by name.
- The death screen shows where you died, respawn repeats the coordinates, and
  CHEATS adds TO DEATH POINT. Loading, respawning or arriving in a portal lifts
  you out of solid blocks if needed.
- The worlds list shows the highlighted save's mode, world type, difficulty,
  day, edits, dimension, blocks and free card space, and opens on the last world
  loaded or saved. Loading over unsaved changes asks for a second Cross press.
- SHOW COORDINATES moved from CHEATS to Video Settings. STICK SETTINGS adds
  LOOK SPEED Y; GAMEPLAY adds TOGGLE SPRINT and TOGGLE SNEAK.
- Survival polish: durability warnings, clearer furnace status (smelting item,
  fuel in smelts, progress percent), slowly decaying leaves when no trunk is
  nearby, and two-block-tall fence collision so entities cannot jump fences.
- VOXS v22 remains the save format; older saves v1-v21 still load. The refreshed
  PGO profile/layout leaves 34,088 B free in the shipping PS1 link.

Includes the v0.6.2 additions:
- Grass spreads to open dirt next to grass, including diagonally across slopes
  and steps, at a 5/20 chance once per minute. It does not need sunlight and
  respects the edit store like any other world change.
- Removed the legacy 5x5x6 spawn/arrival pocket carve that deleted blocks around
  spawn points and load or portal arrival positions. Terrain around arrivals
  is preserved.

Includes the v0.6.1 additions:
- Edit boxes now use world coordinates instead of being cut at every chunk
  border. A wall, floor, roof, line or filled cuboid of one block is one record
  even when it spans chunks (up to 128 blocks per horizontal axis). The 4,096
  record limit is unchanged, but older saves compress immediately on load.
- Saving uses VOXS v22 with a compact world-box record; older saves still load
  and adjacent chunk-local boxes merge into one world box on load.
- Chunk reset and terrain-match cleanup clip a cross-chunk box around the
  target chunk, keeping edits elsewhere intact.
- PS1 RAM is trimmed by lowering the AO quad pool to 384 so the larger world
  box table and save buffer fit with 17,960 B free; faces past the budget draw
  flat. `MAX_FACES` stays 3000.

Includes the v0.6.0 additions:
- Edits are stored as axis-aligned boxes: walls, floors, roofs, fence lines,
  pillars and filled cuboids of one block compress into one record. The same
  4,096-record budget can now hold tens of thousands of placed blocks.
- Saving uses VOXS v21 with packed box records; older saves still load.
  Overwriting a block inside a box splits it cleanly, and chunks regenerate
  with matching edit cells still pruned.
- The loading screen now appears before a saved world is read from the memory
  card and before dimension changes rebuild the chunk ring.

Includes the v0.5.2 additions:
- PS1 free RAM raised by trimming the shared face arena and AO packet pool;
  gameplay limits and save compatibility unchanged.

Includes the v0.5.1 additions:
- RESET CHUNK... can protect chunks with Triangle (`[P]`); protected chunks
  are skipped when marking or resetting, and saves now use format v20.
- Saves check the exact free memory-card space first: a full card leaves the
  old save intact and SAVE SETTINGS reports MEMORY CARD FULL.
- A failed or stalled soundtrack stream shows REINSERT GAME DISC in the HUD,
  title and jukebox and retries until the game disc is back.
- The jukebox lists the soundtrack only when the game disc is inserted, shows
  only audio-CD tracks for an audio CD, and shows INSERT DISC for an empty tray.
- Fixed GitHub release packaging so the downloads publish.

Includes the v0.5.0 additions:
- Eleven-piece soundtrack: the four Mulula VGM Loops pieces plus seven CC0
  OpenGameArt tracks (Crystal Cave and Mysterious Ambience play twice).
  The title screen starts music immediately; in a world every piece waits the
  same 10 to 20 minutes, including the first. The credits card lists every
  track and artist.
- Random title splashes that ripple letter by letter, with 23 new lines.
- Saved edits that match regenerated terrain are pruned when a chunk reloads.
- Flowing water and lava no longer overwrite solid blocks sideways.
- MOVE and LOOK DEADZONE settings can be raised to 60 for older controllers.
- Synced with upstream VoXide 0.4.5's December PSoXide SDK and project checks.

To run:
  - Boot voxide.cue in a PS1 emulator (PSoXide, DuckStation, PCSX-Redux), or
  - burn voxide.cue/voxide.bin to a CD-R and run on a modchipped console.
  - Keep voxide.bin and voxide.cue together.

Music: Mulula VGM Loops, Simple Piano Music Vol 1, CC BY 4.0,
https://mululavgmloops.itch.io/, plus CC0 OpenGameArt tracks by Brandon75689,
Augmentality, Brandon Morris, Écrivain, cynicmusic / The Cynic Project, and
Tsorthan Grove.
Full credits and licenses: assets/pack/CREDITS.md in the repo.

Game code is GPL-2.0-or-later. VoXide is an original implementation inspired by
Minecraft; it ships no Mojang assets and is not affiliated with Mojang or
Microsoft.
