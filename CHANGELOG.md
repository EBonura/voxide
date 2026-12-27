# Changelog

## 0.4.6 | 2026-12-27

- Brings in BwahFox's fork, [VoXide Deluxe](https://github.com/BwahFox/voxide-deluxe) 1.1.3 (GPL-2.0-or-later): the world list with up to 99 named worlds, 36-slot inventory, signs, boats, minecarts and rails, wool colours, new mob models, demos and more. The "VoXide Deluxe" entries below are BwahFox's own changelog of that work, under the fork's version numbers.
- World saves and demos keep the old copy until the new one is whole when the card has room.
- Worlds saved by 0.4.5 load, with their land, builds and items. What does not fit in the 36 slots waits in chests beside you. Saving makes a new world, so the old file stays as it was.
- The inventory, chest, furnace and crafting screens have 0.4.5's look and buttons again, now over 36 real stacks: tabs that list what you own, what each item is for, how much of the pack is used, and wear on every tool. Circle puts a held stack back.
- Items are no longer lost when you die with a stack in hand or armour on, when a chest or furnace closes, or when dropped stacks join.
- Signs show their text on the board, stand on the floor or hang on a wall, and face you. Rails have two iron rails on ties, and the minecart is an open tub.
- Boats and carts wait where you left them, and you get off when you die or change dimension.
- Chickens, spiders and the other animals keep their shape seen from the side.
- The chunk count shows only with coordinates on.
- Grass spreading, collision checks, the blocks right around the camera and the hotbar cost less processor time.
- Creating a world loads about 3 seconds longer than in 0.4.5: the title menu is up first, and the world loads after you create it.
- Tested in the PSoXide emulator, not yet on a real PS1.

## VoXide Deluxe 1.1.3 | 2026-12-25

- Furnace fuel is now a visible, removable stack-like slot: the slot draws the fuel item (coal, wood or planks) with the number of whole smelts left (8 on coal, 7 after one item), Cross on an empty hand takes the remaining fuel back (partial fuel rounds up to one item, half via Square), and Cross/Square with a fuel stack in hand deposit it (no mixing a second fuel kind into a loaded slot). The fuel kind rides in the furnace record's reserved pad byte; older saves (pad 0) read as coal, keeping the VOXS v25/v26 layout and byte compatibility unchanged.
- Smelting time restored to 5 s an item (half Java's 10 s, the pre-clock-pass VoXide pace) after playtesting found 10 s too slow.
- Fixed Square placing one item when carrying a stack: it now works on empty chest/furnace/inventory slots too (it used the empty slot's item, max stack 0, instead of the carried item), and the slot prompt switches to `X PLACE [] ONE` while carrying.
- Triangle quick move now tops up matching chest double stacks to 127 instead of treating a 64-item chest slot as full, and quick-moving a player stack in the furnace screen fills the input slot (smeltable items) or fuel slot (fuel) rather than only swapping hotbar/storage; Triangle on fuel moves it back to the pack. Partial-fit quick moves from furnace input or the off-hand no longer duplicate the portion that did not fit. The furnace screen also no longer draws the six dead top-row slot boxes around IN/FUEL/OUT.
- Chests store more: each of the 27 slots holds a double stack of up to 127 stackable items, and worlds can register up to 24 chests (were 16); taking from a double stack fills the hand with a normal 64 stack and leaves the remainder. That roughly triples total chest capacity using the existing v26 chest records and stack-count byte. The block-run storage budget trims 6,144 -> 6,016 B/chunk (~50% over the largest measured chunk) to pay for the extra registry, leaving the shipping link at 2,760 B free RAM with 872 B boot-overlay headroom.
- Movement joystick saturation now uses an outer radius of 100 centred counts (kept above the configured deadzone), so a full stick throw walks/sprints at D-pad speed instead of stopping short at the old 127-count endpoint; recorded demos encode the same outer radius.
- Demo recording pause determinism: pause pages and the unrecorded frame that opens/closes them no longer advance streaming, world ticks, tutorial/swing state, actions or the bow reset, so they match playback (which skips those frames). Menu-owned buttons other than START are no longer latched out of gameplay only on the recording pass: a pause closed with Circle/Cross/Square could leave that button held into the first recorded frame, which playback then replayed as a fresh gameplay press (in the 1.1.2 playtest demo, Circle toggled sneak on playback and shifted the player onto a lava pocket). Only START stays latched so a still-held close press cannot reopen the menu; recording also locks RESET CHUNK in the pause menu. Smelting while paused stays frozen as before. Existing demos recorded before this fix may still desync.
- Furnace progress bar now spans the full 5 s smelt time instead of filling at 200/300 ticks and hanging full for the last third of the smelt, and it draws below the slot row clear of the fuel slot.
- Placed furnaces now draw the furnace face from the hotbar icon on their side faces (stone top and bottom) instead of plain stone; the extra 16x16 atlas tile uses the free row-8 slot and CLUT column.
- Version bumped to 1.1.3 (`VERSION`, crate manifest/lock, release docs). PS1 and PC stay in sync (24-chest PC save limit, furnace fuel-kind pad byte, shared chest-stack codecs).

## VoXide Deluxe 1.1.2 | 2026-12-25

- Demo playback now runs on a VBlank-paced tick clock so a take recorded at 60 Hz keeps its real duration on a console/host that renders slower than the recording: when recorded ticks are behind elapsed VBlanks the frame skips rendering while still stepping its input, simulation, actions and deterministic streaming budget, and frames with recorded `sim_n > 1` hold the displayed picture until due. Recorded START presses that close crafting/inventory/container menus are replayed while the pause tree stays blocked from gameplay.
- Starting a recording or playback no longer registers the confirm button still held from the start prompt as a jump: the first frame's held buttons baseline the edge detector and the held-jump delay is reset for both passes.
- Fixed the diagnostic receipts/gate disc link: gate builds now use `GATE_PGO_VARIANT=hot=250` (less inlining than shipping's `hot=500`) so the extra receipts code fits in RAM again; shipping keeps `hot=500+order`, passes the cache/inline gates and leaves 2,728 B free RAM.
- Version bumped to 1.1.2 (`VERSION`, crate manifest/lock, release docs). The native PC port is included in the 1.1.2 release alongside the PS1 disc.

## VoXide Deluxe 1.1.1 | 2026-12-25

- Shaped-block rendering no longer starves the per-frame 256-quad plant/shape pool: shaped blocks and wire now pass a whole-cell frustum test before projecting, nearby shapes (within 6 blocks on every axis) draw first, and world quads wholly past a screen edge no longer take a packet. This fixes flickering/missing stairs, doors, beds and fences in dense builds (817 shaped blocks: 9.8 -> 15.6 fps in the headless PSoXide replay) without changing the pool budget.
- Sign read/edit modal cards now settle the asynchronous gameplay frame before drawing and swapping (the same `settle_gpu` guard used by loading/jukebox screens), fixing the one-frame screen flash when opening a sign.
- Minecarts keep their momentum much longer: rolling drag is now 252/256 per tick (was 244/256, which bled speed out in roughly a third of a second), and an unpowered cart below 32 Q8 settles to rest instead of creeping. Downhill momentum carried onto flat track now coast for several seconds.
- Version bumped to 1.1.1 (`VERSION`, crate manifest/lock, release docs). Shipping link passes the cache/inline gates with 6,024 B free RAM reported by `psoxide-pgo ram`; the native PC port is included in the 1.1.1 release alongside the PS1 disc.

## VoXide Deluxe 1.1.0 | 2026-12-25

- Sloped rails and minecart travel: rails now carry seven block states (legacy state 0 unoriented flat, flat NS, flat EW, and four ascending slopes toward +Z/+X/-Z/-X). Placing, breaking or losing the support under a rail re-evaluates the rail and its same-level/lower neighbours, so a rail beside a rail at `y+1` becomes a slope toward it, corners/crossings keep a four-way flat cell, and straight flat runs orient along their line. The extra states use palette ids 233..238 after the reserved tool item ids 217..232, leaving every old cell id unchanged; 1.0 flat-only saves load and behave as before. Sloped rails render as five-part stepped ramps (flat rails still three parts).
- Minecarts now connect through matching rail ports and follow flat and sloped rails: they climb with rider acceleration, roll downhill under slope gravity with downhill speed allowed up to 1.5x the normal powered cap, carry excess momentum onto flat track where drag bleeds it off, start downhill from rest on a slope, keep automatic cornering and smooth rider turning, and drop their item when a rail pops after losing its support. Riders stay on the interpolated track height through ramps.
- On-screen keyboard shortcuts: L3 toggles Shift, R3 switches between letters and symbols, Square backspaces, Triangle inserts a space and Start commits the field; the keyboard panel shows the shortcut legend. Works in both the sign editor and the world name/seed fields.
- Fixed leaving RECORD DEMO without recording (Circle on the recording-size prompt): resetting the card-job scratch and starting a demo write built a ~45 KB `CardJob` temporary on the 32 KB PS1 stack, overflowing into game state and freezing after the prompt closed. The idle job is now cleared in place; cancelling the prompt returns to the pause menu and closing it resumes the world, and stop/save recording still completes.
- Save format is VOXS v26: identical layout to v25 with the sloped-rail palette states, and a rolling two-format window reading v25 and v24 (v23/older convert through `docs/SAVE-CONVERSION.md`). Host `save-inspect`/`save-vacuum` validation handles v26.
- Version bumped to 1.1.0 (`VERSION`, crate manifest/lock, release docs). PGO layout refreshed; shipping link leaves 15,464 B free RAM and 5,384 B boot-overlay headroom.

## VoXide Deluxe 1.0.0 | 2026-12-24

- Gate suite refreshed for the 1.0 UI: journeys now create worlds through PLAY GAME's world list, cover the slot inventory and current pause/options tree, use the Purring Cat/Bonnie boot intro, and carry re-blessed splash, main-menu, controls, inventory, crafting and inventory-player goldens. Lab discs also build against the slot inventory (block-lab bow hand selection) and skip mob rendering so their unprofiled stack guard fits; receipts-only torch-cave telemetry tracks vertical descents, and the full no-hardware gate suite passes.
- Dense crop fields adapt the cross-plant far draw distance instead of silently dropping plants at the 256-quad shared pool cap: cross-sprite plants get their own 192-quad budget (the 64-quad shape/dust reserve is no longer stolen by fences or drops), the far plant radius shrinks by 7/8 per frame only when cross plants near that budget, and grows back slowly only after staying well under it for about two seconds (hysteresis avoids flicker); shaped blocks and drops do not trigger plant shrinking, and the render distance and two-quad distance are unchanged.
- Picking up or receiving an item now tops up an existing matching non-empty off-hand stack before the hotbar/storage (an empty off-hand is still never auto-filled), matching the off-hand stack behavior; old legacy demo playback keeps its original path.
- Saving or discarding a demo (or resolving a full recording buffer) realigns the fixed game clock after the blocking stop/save modal, so the seconds spent at the card-save screen no longer replay as a long simulation catch-up hitch once the card write has finished.
- PS1 boats can move in negative world coordinates again (removed the stale non-negative destination-cell guard in `vehicle.rs`); BOAT, MINECART and RAIL now have dedicated inventory/hotbar icons in the tile atlas instead of borrowing planks, the bucket and ladder art. Boat top speed is now 1.5x player sprinting speed (8.424 blocks/s) with matching acceleration so drag does not cap it lower.
- PS1 world copy/backup: pressing SELECT on a saved world in the WORLDS screen copies its card save and icon into the first free world slot without modifying the source save, using the existing staged memory-card job behind the saving screen. The card is listed and free space checked before any write; a full card reports `MEMORY CARD FULL` and leaves both saves intact, unreadable saves report `COPY FAILED`, and split-region experimental worlds are refused because their region files share names. Cold craft/furnace/drop/legacy-tab helpers are size-optimised to keep the shipping link inside the RAM/boot-overlay gates (7,336 B boot-overlay headroom in 1.0.0).
- Attract demos refreshed for the slot inventory: DEMO1..6 and DEMO8 now use VOXS v25 snapshots and layout revision 1 with matching input edits for the slot hotbar/inventory (pickaxe/L1-R1 mining, quick-move inventory sessions, R3 pick fixes), while DEMO7 Greenvale remains the original v24/layout 0 recording and plays through `legacy.rs` until a new farm tour is recorded.
- Host save tools (`save-inspect`, `save-vacuum` and `make-demo` payload validation) now understand VOXS v25 slot saves, skipping the fixed 27-slot chest records to reach and repack the edit section; existing v16..v24 support is unchanged.
- Cold helpers on the music boot/start, settings load, lightning rendering, arrow/portal/vehicle/TNT rendering, break overlay, mob interaction and boss-bar paths are size-optimised so both the shipping and diagnostic `receipts` builds fit the RAM/boot gates; slot save/interact/chest/furnace gate journeys pass against the refreshed gate disc.
- Mob animation pass: a primed sapper swells its body and head up to 1.5x over the fuse, the Void dragon beats its wings with its gait phase, and dropped items bob and spin; the cold boat/new-world/edit-clip/dragon helpers are size-optimised to keep the shipping link inside the gates.
- Dropped items are now camera-facing textured item sprites (block tiles, tool/wool/armour icons with the inventory tint and day/night lighting) in the shared world quad pool, bob and turn around the vertical axis, and still sort with terrain; picking one up plays a soft pitched pop instead of the generic UI blip.
- PS1 mob models now use species-specific box silhouettes on top of the existing textured faces/bodies and gait: creepers get four short corner legs and a tall trunk/head, chickens two legs with wings, beak and wattle, spiders two body segments with eight splayed legs, flyers bob with spread wings (the Wailer's much wider), and wolves add a face-textured muzzle with ears/tail and sitting tail, cows horns and sheep a wool cap (pigs, sheep and cows keep their face-tile snouts). Flash states (hurt, charged sapper, priming fuse), shadows, arm swings and walk/trot cycles still apply; the chicken's crosshair pick box is widened to cover its wing span; the shared facing helpers and detail tables are size-optimised and the shipping link still passes the RAM/boot-overlay gates.
- Slot inventory overhaul on `exp/slot-inventory`: 36 real stacks (+ hotbar), 4 armor slots, real off-hand stack with torch light and L2 fallback placement, per-stack tool/armor durability, held-item tools, 27-slot chests, slot UI, VOXS v25 with v23/v24 migration, and shared `inventory.rs` model. Old creative demo snapshots migrate to the virtual catalogue with their hotbar/stacks preserved up to the 36-slot cap.
- Boats and minecarts/rails (PS1): new recipe layout revision 1 adds BOAT (5 planks), MINECART (5 iron ingots) and RAIL (6 iron + 1 stick -> 16), with icons, names, creative catalogue entries and rail block shape. Boats place on water and carry a rider with left-stick steering and float physics; minecarts place on rails, follow connected rails, take a rider and drop their item when broken with R2. Sneaking (Circle) leaves a boat or minecart. Rails render as two opaque side rails plus a cross-tie (not a cutout ladder plate), pick as a whole cell, and have their hardness entry (40) so they actually break and drop. Minecarts automatically turn at rail corners and smoothly rotate the rider's view to face the new direction; starting from rest now picks the connected rail direction closest to the stick and keeps a launch impulse past drag so carts actually roll, and the cart top speed is 2x player sprint speed (11.224 blocks/s) with matching acceleration so drag does not cap it lower. Vehicle state is saved in a small VOXS v25 tail section after signs (old v25 saves without it load empty) and cleared/reset with the world. LAYOUT0 stays frozen for old demos while current builds use LAYOUT1; the inventory/creative catalogue screens also show the highlighted item's name in the open space below the grid.
- PS1 live gameplay now calibrates each play session's DualShock resting stick centre from the first near-centre analog poll (worn/off-centre pads read neutral before the deadzone; a stick held at boot waits for a rest sample), and the calibration resets on quit-to-title like the other session state.
- Food is now eaten only on purpose: hold L2 (PS1) or right click / left trigger (PC) while holding bread, raw/cooked meat or a raw fish; the automatic hunger eating was removed. Fishing now catches a real `RAW_FISH` inventory item (2 hunger / 0.4 saturation) instead of a hidden food pouch, and old `food_items` fields remain readable for save compatibility.
- Foliage on top of a broken block (tall grass, flowers, saplings) now pops off automatically; tall grass still rolls its 1-in-8 seed drop. Generated meadow foliage density was reduced from 32% to about 12% of grass columns so clearing land leaves fewer AIR edits.
- Old pre-v25 demos replay through the `legacy.rs` compatibility path (old count inventory, global tools and old tabbed inventory screen) so the 0.9.x attract/card demos stay in sync; new recordings use the slot inventory. Circle drops the carried stack in the inventory, death unequips armor with overflow dropped, and any full-inventory overflow drops on the ground instead of vanishing. Default stick deadzones are now 60 for both move and look.
- PC save format follows VOXS v25 (byte-compatible layout, v24/v23 migration, shared slot records), PC matches the lighter meadow foliage, foliage pop-off behavior and default deadzones, and the PC runtime/UI now uses the real slot model: 36-slot storage/hotbar grid, 4 armor slots, off-hand stack with torch light and placement fallback, real tool items with held-tool mining/combat and per-stack durability, 27-slot chests, furnace slot moves, recipe-book page, sorted creative catalogue tabs, overflow drops and armor take-off on death. PC recipes and creative tabs now read the shared `layoutfile.rs` format and `LAYOUT0.DAT` revision instead of a PC copy. The PC port boots through the same Purring Cat Studios intro timeline, logo mask (`introdata.rs`) and `INTRO.XA` soundtrack, with skip on a fresh key/click and `--skip-intro` for headless/automated runs. PC also polls an SDL gamepad: calibrated resting stick centre, settings deadzones on both sticks, and PS1-style triggers/buttons for movement, look, mining/use, hotbar/hand swap, inventory and menus. PC display scaling: auto-fit integer window scale on the monitor, `--scale N`, `--fullscreen`/`--windowed`, F11 fullscreen toggle and OPTIONS WINDOW SCALE/FULLSCREEN rows, with aspect-preserving 4:3 pillarboxing on ultrawide displays. PC mob rendering now uses species-specific box silhouettes instead of one generic body+head template: bipeds with swinging arms (zombies reach), quadrupeds with four trotting legs and snouts/horns/wool/fluff, sitting wolves with ears and tail, two-legged chickens with wings and beaks, two-segment eight-legged spiders, flapping flyers, the Void dragon, ground shadows, and priming/charged/hurt flashes.

## VoXide Deluxe 0.9.1 | 2026-12-23

- PS1 demo/attract playback no longer cancels from a DualShock that rests off-centre: each demo start captures the pad's resting stick centre, stick cancel uses a 60-count deadzone (the top gameplay setting), garbled/unknown pad polls are ignored for cancel, and the calibration clears on session reset. Buttons still cancel immediately and deliberate stick movement still returns to the title. Verified in the gate with a DualShock held 52 counts off-centre (stays in the demo) and a 120-count stick push (returns to title). Shipping link has 14,376 B free RAM.
- Boot-only intro helpers use size-optimised codegen so receipts/gate builds keep fitting the boot overlay region.

## VoXide Deluxe 0.9.0 | 2026-12-23

- Demo recording and playback (PS1): record from `Start > RECORD DEMO` with a 1..4 block card budget chosen at start, clean-reload the starting snapshot first, and save one hidden `BESLES-00000VXDEMO01..99` card file (`VOXIDE DEMO`). Active session cheats not in the VOXS snapshot (HIDE HUD, GOD MODE, player flight) carry into the demo via `VXDM` header flags and are restored for both recording start and playback; mode flags already ride in the snapshot, and the CHEATS page refuses state changes while recording so it cannot change simulation outside the input stream. The single `VXDM` v2 file holds the semantic direction/speed stick codec and packed event-RLE stream (256 direction sectors x 127 speed levels per stick; live gameplay still uses raw sticks and its settings unchanged), a separate run-length `sim_n` stream, an optional jukebox command table and a pruned standard VOXS v24 snapshot. Recording feeds gameplay the same decoded semantic input it stores, locks setting/difficulty rows and the whole CHEATS page (including GAME MODE) while recording, and captures look-speed/invert/toggle/bobbing profile bits in the header for playback. Normal creative play keeps the live virtual catalogue (all catalogue entries listed, unlimited placement/crafting/containers, and only an item taken from the catalogue materialises a stack in `INV`; switching from the cheat menu no longer gives 64 of everything). Recording a demo in a creative world materialises the creative catalogue (64 of every listed item) only into the demo snapshot and marks it with VOXS flag bit 5 (`FLAG_CREATIVE_INV`); a materialised snapshot (flag set, including old creative demo snapshots that were stocked and marked) lists and uses its real saved inventory, and when such a recording ends the live session returns to virtual creative with its original `INV`. The VOXS layout stays v24; flag bit 5, rather than a format bump, distinguishes materialised demo snapshots from normal saves, and old saves without it load with virtual creative. `demo-convert` rewrites legacy v1 `.VXD` files and card demos in place; converted demos store exact deadzone-scaled signed axes under profile flag `PROFILE_RAW_AXES` (rather than round-tripping through the lossy semantic direction/speed codec), so long v1 takes such as Sun Pyramid demo 2 no longer drift and desync; the Castle Town, Sun Pyramid and combined v1 demos were reconverted from the originals and the CD `DEMO1.VXD`/`DEMO4.VXD` copies refreshed (all example-card demos still fit 2 blocks each). The title-song-end attract picker now remembers the last demo played and excludes it from the next random draw while another demo exists, so consecutive attract runs show different demos; manual plays update the memory too. The old flat-world `DEMO1.VXD` test demo was removed and the packaged CD attract set was replaced with one recorded demo per original example world: `DEMO1.VXD` Castle Town, `DEMO2.VXD` Metropolis, `DEMO3.VXD` Grand Cathedral, `DEMO4.VXD` Sun Pyramid, `DEMO5.VXD` Sky Citadel, `DEMO6.VXD` Harbor Lighthouse, `DEMO7.VXD` Greenvale Farm and `DEMO8.VXD` Dwarven Deep Mine (The Hallway stays card-only, and the combined save demo is a test and is not packaged). Packed edit records outside the visited 5x5 chunk ring are dropped at stop, keeping cross-chunk shapes and protected visited chunks. `save::BUF` and the idle `save::JOB` scratch are reused, so no new large buffer is added and the save format/layout is unchanged.
- Demo guards and UI: playback disables card writes/format/delete/save, settings saves and pause/exit paths, shows a `DEMO` overlay and replays jukebox commands; real Start/Cross/Circle (or normal end) returns to the title without saving. Sign read/editor UI frames are recorded as modal input frames (`sim_n = 0`) and replayed automatically during playback, editing RAM only (nothing is written to the card); older demos without the modal-frames header flag skip the sign UI instead of stalling. Any real controller input (buttons or stick movement) immediately exits a demo, including inside a sign modal. Sign/menu close buttons stay latched through release, so closing sign read/edit no longer leaks Circle/Cross/Start into the world or reopens pause. Recording requires the game disc, suspends while pause/options are open, auto-pauses on disc removal, blocks audio CDs in the jukebox and records built-in jukebox actions. `SAVE WORLD`, `SAVE AND QUIT TO TITLE` and `LOAD WORLD` ask whether to save or discard the take first; card writes use the staged `CardJob` path with exact block preflight and partial-file cleanup. Recording stop/full-buffer screens offer save or discard, and the pause row becomes `STOP RECORDING...` while recording.
- Card demo list: `Triangle` on the WORLDS screen opens the hidden `DEMOS` list with stored name, duration, blocks, play (`Cross`) and confirmed delete (`Square`); invalid files show `BAD DEMO`. CD demos `DEMO1.VXD..DEMO8.VXD` in the disc root are scanned at boot and share the title-song-end random pool with valid demos recorded on the memory card; the memory card is checked when the demo is chosen. CD demos load behind `Loading world from CD...` / `Do not remove the CD from the drive!`, and return to the title with a warning if the disc is removed. Added `tools/voxide-tools` `make-demo` (snapshot + tape -> `.VXD`, optionally card image), packaged `assets/demos/DEMO1.VXD`..`DEMO8.VXD` (one recorded demo per original example world), and made `make pack` include `assets/demos/DEMO*.VXD` in the disc root.
- Snow now spreads to open dirt the same way grass does: a dirt cell touching snow rolls the same 5/20 per sweep as grass (grass wins when both are neighbours; RNG call order is unchanged). Menu-close buttons no longer leak into the world on the closing poll: Circle/Cross/Start/Square are latched by the menu through release, fixing closing a chest or inventory triggering sneak/jump/etc. Looking straight up no longer pins the sky horizon at mid-screen (painting ground haze over the lower half and clipping the sun/moon): the horizon line goes off-view at vertical pitch, the gradient is evaluated at clipped band edges, and `project_dir` no longer culls overhead clouds by a fixed near-depth threshold.
- Demo entity sync: mobs, arrows, item drops, particles, TNT, lightning, fire, crops/saplings, weather/world RNGs and menu/simulation transients all start from one cold state for both recording and playback. `world_rand`, the weather lightning sub-step and rain-probe seed, fire/TNT/blast queues and blast-run counters, redstone worked count, bow state, tutorial progress, crafting menu state, drops/particles/XP, and `reset_runtime_state` now reset identically on snapshot restore; demo recording/playback use a fixed deterministic slack work budget for TNT/fire/blasts and deterministic chunk streaming (recording-pause frames do not stream), so a mob fight or explosion cannot desync from frame pacing. Verified with an emulator gate recording/playback of a night zombie attack: player health matched at every shared sim tick. Locked setting rows in the pause menu now only blip when a change is actually attempted, not when merely highlighted while recording.
- Dense crop/wheat fields now render fully: the per-frame plant/shape/dust quad pool grows 192 -> 256 (64 reserved for shapes, leaving 192 for cross plants) and the per-chunk plant+shaped-block entry list grows 128 -> 192. Greenvale Farm's 104-wheat-plus-fences chunks previously overflowed the 128-entry list and the ~132-quad dense-field view overflowed the 128-quad plant budget, so some wheat cells vanished or popped; both now fit with headroom. PGO layout refreshed.
- Colored wool: all 16 wool colors are now placeable blocks. White `WOOL` is unchanged; the 15 new colored wool kinds (`107..121`, orange through black) reuse the existing `T_WOOL` tile with one extra CLUT per color, stored in the free VRAM band right of the 4x4bpp texture page (`x=640..655`, `y=256..270`), and use 15 extra material rows past the 128-tile atlas so the atlas still holds 128 tiles. World faces, the near shell, held block, inventory icons and dropped-item colors all use the color; colored wool burns, breaks and drops like white wool. They are appended to the BLOCKS inventory tab after `SIGN` so existing catalogue positions and creative demo inventory navigation do not shift. Survival dyes one white wool with an existing colored material at a crafting table (the palette has no separate dye items): orange = magma paste, magenta = regen potion, light blue = glass, yellow = wheat, lime = sapling, pink = raw meat, gray = stone, light gray = iron ingot, cyan = diamond ore, purple = obsidian, blue = clay, brown = dirt, green = cactus, red = brick, black = coal ore. Creative demo snapshots stock all 16 colors (64 each) in their materialised `INV`; normal creative play shows them through the virtual catalogue.
- Placing a block in a cell occupied by a dropped item now pushes the drop up onto the placed block's top surface (and on past any solid blocks above it) instead of burying it: the drop's vertical velocity is cleared and it is settled on top. Doors and beds check both cells they place. Drop pickup/despawn timers are unchanged.
- Boot intro replaced with an adaptation of `PCSLOGO2001.sb3`: the white "PURRING CAT STUDIOS" vector logo fades in from transparent while zooming from 100% to about 103.8% on black, holds, then fades out over 4.07 s total (25-step fade in, 0.4 s post-sound wait, 2 s hold, 25-step fade out at 30 Hz), synced to the project's own 3.239 s non-copyrighted `Purring Cat Studios` MP3. The soundtrack is cooked to the tracked `assets/intro/INTRO.XA` (260 sectors, manifest `assets/intro/INTRO.json`) and is now included in public/release builds; the old 9.53 s cat-face/Petscop-soundtrack intro and its extra cat texture/data are removed. Skip with Cross/Circle/Start is unchanged, and the intro code/texture remain boot-only.
- Boot intro logo texture data is now stored as a 1-bit mask per row with RLE (734 B + 51 row lengths instead of 1797 B of 4bpp RLE + lengths) and expanded to 4bpp on upload; the logo renders identically and saves ~1 KB of boot-only data, keeping the boot-only region clear for receipt/gate builds.
- Added a title-screen `ATTRACT MODE` button (fifth row below CREDITS): it enters a continuous demo loop where each natural demo end immediately resets the session and loads the next demo from the same card/CD pool (excluding the just-played demo when another exists), without showing the title between demos; any real controller input or a disc/load failure exits to the title. Title-song-end attract remains the existing one-demo trigger. `TITLE_ATTRACT` carries the button's request into the demo pass; `TITLE_DEMO`/load reset and failure notices are shared with the single-demo path. Title notice banners moved down to clear the fifth button.
- Title warning banners (`DEMO STOPPED: REINSERT GAME DISC`, `DEMO STOPPED: INSERT GAME DISC`, `NO MEMORY CARD IN SLOT 1`, `BAD DEMO`, `SAVE CANNOT BE READ`) are now horizontally centered and sit just below the CREDITS button instead of starting at x=108 and running off the right edge.
- Title attract now works with MUSIC at 0%: a muted title pick runs out the chosen piece's nominal duration before firing the title-song-end attract event (the world's volume-0 scheduler still waits the normal game delay immediately), and changing MUSIC to 0% while a title piece is playing schedules the attract timer for the piece's remaining duration; raising it again while that silent timer is pending starts a real title piece. Existing music receipts/journeys are unchanged.
- Frozen UI layout revisions for demos: VXDM header byte 42 now names the layout revision a recording used (existing v2 demos with reserved zero map to revision 0; VOXS stays v24). `game/src/layoutfile.rs` defines a fixed `LAYOUT<n>.DAT` (2672 bytes: creative inventory tabs/item order + tab metadata, furnace list, and crafting recipe definitions/order/tabs/labels), `game/src/layout.rs` uses the compiled-in current `LAYOUT0.DAT` for normal play/new recordings and loads only a demo's named `LAYOUT<n>.DAT` from the game disc into idle `save::JOB` scratch for playback; old revisions are kept in `assets/layouts/` and packed into the disc root. `make layout-check` verifies each `.txt` descriptor against its `.DAT`, `tools/voxide-tools convert-layout` packs/checks them, and `make-demo --layout N` can stamp a revision. The game disc is now required for card demo playback as well as CD playback and recording (removal stops playback; title attract excludes demos without the disc), and normal gameplay/inventory/crafting/furnace code reads the active revision instead of hard-coded tables, so future layout randomisation cannot shift old demos.
- PS1 size pass: release codegen is now `opt-level = 2`; with the demo/menu code, colored wool, drop push, the virtual-creative fix, frozen UI layout revisions and the new intro the refreshed PGO layout leaves **13,992 B free RAM** in the shipping link. `make compile` (profiled and unprofiled layouts), stack/cache/inline gates and host tests pass.

## VoXide Deluxe 0.8.1 | 2026-12-23

- Loading screen backdrop no longer fades to white (or black) on real hardware when BRIGHTNESS is set away from DEFAULT: the dirty-rectangle repaint reused untouched pixels while the brightness overlay was applied every frame, so the overlay accumulated outside the block and text rectangles; the loading screen now repaints the full backdrop whenever a brightness overlay is active. This affected boot, save, load and portal loading screens.
- Resetting chunks now uses its own `RESETTING CHUNK` loading screen instead of reusing the memory-card `LOADING WORLD` screen, and presents the loading screen before the rebuild starts.
- PS1 shipping link: 9,560 B free RAM, 2,980 B boot-overlay headroom.

## VoXide Deluxe 0.8.0 | 2026-12-22

- Sky Islands world type: a deterministic archipelago of floating grass/dirt/stone islands with open sky between them, selectable on PS1 and PC create-world screens (uses a new v18+ mode flag bit; older saves read as Normal and v24 format layout is unchanged). Spawn search picks an open, flat-topped island; falling below the world voids the player and respawns them, and island generation matches byte-for-byte between PS1 and PC. The layout salt was tuned so default seed 0 gives a compact archipelago with a flat main island and a close neighbour; `pc/examples/sky_citadel.rs` builds the new Sky Citadel showcase save (seed 0, 349 edits / 11,357 cells / 1 card block) on it.
- Ore distribution: Sky Islands now places coal, iron, gold and diamond veins relative to each island's stone band instead of the overworld y-bands, so all four ores appear in the thin floating islands; coal veins are also more common overall (18 tries per chunk in normal worlds, up from 10), shared PS1/PC.
- Time-of-day lock cheat: LOCK TIME on the PS1 CHEATS page freezes the world clock at the current time (saved with the world as a flag bit, respected by sleeping and by the day/night cycle); PC toggles it with L, shows the lock in the F3 debug readout, and respects the saved flag.
- HUD-hide cheat: HIDE HUD on the PS1 CHEATS page hides the gameplay HUD stack (crosshair, hotbar, health/hunger/XP, tutorial prompts, held item and readouts) while menus still draw; PC toggles it with F1.
- Save/load edit coalescing now re-boxes fragmented records of every block kind, not just AIR (glass/window bands, stone/plank remodels and backfilled holes), still bounded to overlapping 16x16x16 chunk windows and still only when it strictly reduces the record count. AIR keeps its 2-record gate; other kinds need at least 3 wholly-contained records in a window. VOXS v24 adds diagonal ribbon records (see below).
- Packed-save validation now rejects line payload bits 7..15 (previously only 7..11 were checked), and the direct v22+ reader refuses records that are not in canonical key order instead of trusting a crafted/out-of-order card.
- Sapling tree growth now reserves 40 edit slots instead of 128 (worst-case grown tree is ~12 records), so forests can grow in nearly-full worlds.
- Diagonal ribbon edit records (VOXS v24): two parallel diagonal lines, or column-built thickness runs (2..16 cells along the zero-step axis), merge into one record holding a line × thickness strip. Stair walls, ramps, sloped roads and bridges that used to take one record per step row are one record; overwrites split to at most four records, chunk sync/clear clip cleanly, save/load compaction recognises existing box strips as ribbons, and v1..v23 saves keep loading. Packed card marker `0x1` plus thickness-1 in payload bits 7..10 (bits 11..15 zero); `CARD_MAX` unchanged.
- Triangle-button UI badges now show `/\` instead of `T`/`TRI` (controls card, inventory/craft prompts, reset-chunks footer).
- Size optimisations are kept off hot edit/save loops (record lookup, splitting, card read/write and per-window cell scanning stay at default codegen speed); only cold UI/menu helpers and the periodic fluid/fire tick entry points are size-optimised. Compaction now iterates only the block kinds actually present in each 16x16x16 window instead of all 256, and the ribbon-recognition pass no longer scans the 9x9 lookup window for every box run (it uses exact sorted-key lookups), cutting host load/save time on the showcase town from ~58 ms to ~5 ms. Shipping link: 9,656 B free RAM, 3,076 B boot-overlay headroom.
- PC port: Options adds a persistent 30 FPS CAP (off by default, stored in settings game byte 2); when on, the render/present loop sleeps to a 33.3 ms frame slot while the 60 Hz simulation accumulator catches up two ticks per frame.
- Streaming chunk edit sync now scans only the chunk's 9×9 home-chunk window rather than every record in the dimension. (A trial of batching the edit apply over several frames was reverted: holding the generation slot open delayed dense chunks and lowered streaming throughput.)
- Added host-side `save-inspect` and `save-vacuum` tools in `tools/voxide-tools` over raw `.mcd`/`.mcr` images: the inspector reports per-world record/cell/header/block stats, and the vacuum globally greedy-packs box cells while preserving lines/ribbons and protected chunks, keeping the stored bytes unless the repack is strictly smaller. Handles split-world `VOXR` region files and v24 ribbons too.
- Close-range block-shell lighting now matches the greedy mesh: exact per-column sky top, placed torches, and the owning chunk's non-torch emitters (lava, fire, lumistone), so the near 3x3 shell no longer darkens around lumistone lamps or under cover. Holding TORCH dynamically adds the brightest block-light tier and only ever brightens; releasing it returns to local mesh light.
- Auto step-up on PS1 and PC: a grounded walking player automatically climbs half-block levels of slabs and stairs (one step per tick, never full blocks), so staircases are walkable without jumping. PS1 landing resolves the supporting top across the whole player footprint, so standing on the edge of a stair or slab no longer bounces the player upward.

## VoXide Deluxe 0.7.3 | 2026-12-22

- Tamed wolves can sit. Using L2 (PS1) / right-click (PC) on a tamed wolf with a non-food item toggles sit/stand; holding raw meat or cooked meat still heals a hurt wolf instead. A sitting wolf stays put (no following, teleporting, chasing or biting), renders as a low legless loaf, and plays nicely with the existing pack AI once told to follow again. Wild wolves are still tamed by using a bone on them, and both tame and sit/stand now show a brief message on PS1 and PC.
- Sitting is saved in the old unused byte of the 16-byte wolf save record, so VOXS stays v23 and existing v1-v23 saves still load (old saves read as standing). Older 0.7.2/0.7.1 clients still read these saves, simply ignoring the sit bit.
- Decaying leaves now roll the same 1-in-20 sapling drop as leaves broken by hand (decorating leaves only), on PS1 and PC.
- Saplings growing into trees now log every WOOD and LEAVES cell they place as edits (refusing to grow if fewer than 128 edit slots remain), so a reloaded world keeps the full tree instead of only the trunk base stump; previously only the base WOOD cell was recorded.
- PC port synced with the same wolf sitting rules, leaf-decay sapling drop and full grown-tree edits.
- PS1: refreshed PGO layout; shipping link has 8,248 B free.

## VoXide Deluxe 0.7.2 | 2026-12-22

- AIR edit coalescing on save/load: random-order leaf decay (and breaking placed leaves) could leave dozens of AIR boxes where a few boxes cover the same cells. Loading and saving now run a bounded 16x16x16 overlapping chunk-window greedy re-boxing pass over fragmented AIR records, accepting it only when it strictly reduces the record count; trunk AIR and non-AIR shapes are untouched. This also helps older saves when loaded.
- The WORLDS menu now draws `READING THE MEMORY CARD IN SLOT 1...` before the synchronous card scan (and when refreshing the list after deleting a save) instead of appearing frozen.
- PC port synced with the same save/load AIR coalescing.
- PS1: refreshed PGO layout; shipping link has 8,248 B free.

## VoXide Deluxe 0.7.1 | 2026-12-22

- First-class diagonal line edits: a straight stair-step line of one block (horizontal or 3D) is now one edit record, like an axis-aligned box, with the same fixed 4,096-record limit. Overwrites split lines, chunk sync/reset clip them to line pieces, and lookups/merges handle both shapes.
- Save format is now VOXS v23: diagonal lines use the same 6-byte world record as a box (payload top nibble 0xF marks direction/length); v15-v22 saves still load and old diagonal single-cell saves compress into lines on load. `CARD_MAX` is unchanged.
- Double doors: a door placed beside an existing door along the same wall now shares its facing (closed panels stay coplanar) and gets the opposite hinge side, with the existing leaf mirrored if needed. Each leaf opens outward from its own outer hinge, independently, and old door cells keep their original palette ids (new hinge states live past all existing ext ids).
- Fixed a false `WORLD EDIT LIMIT` when overwriting a cell inside an existing box or diagonal line whose start x differed from its start z (`has_room_for` built the replacement cell with the wrong z).
- Loading large saves is fast again: VOXS v22+ packed records are already disjoint and sorted, so they load through a direct append path instead of the quadratic overlap/merge scans, and loading no longer applies the edit log and remeshes the whole ring a second time after `world::reload` already replayed it. The 4-minute loading freeze on a full castle-town save was these two paths.
- Leaves no longer decay just because their trunk is in an adjacent unloaded chunk during streaming; edge leaves were recording AIR edits and slowly consuming the edit reserve while idle. Genuine trunkless leaves still decay.
- PC port and PS1 stay byte-compatible on VOXS v23.
- PS1: refreshed PGO profile/layout; shipping link has 14,376 B free.

## VoXide Deluxe 0.7.0 | 2026-12-21

- Pick-block on R3 (PS1) / middle click (PC): selects the aimed block if it is already on the hotbar, otherwise puts it in the current slot (survival requires owning it; creative stocks it).
- Death point: the death screen (PS1 and PC) shows where you died and respawn repeats the coordinates briefly. PS1 adds a cheat-row TO DEATH POINT. Unstuck lifts the player out of solid blocks after load, respawn and portal arrival.
- Worlds list shows a highlighted save's mode, world type, difficulty, day, edits, dimension, blocks and free card space, and opens on the last world loaded or saved.
- Unsaved-change guard: loading another world (PS1/PC) or quitting to desktop (PC) over unsaved progress asks for a second confirmation. Saves clear the flag; world edits, inventory/container changes, crafting and smelting set it.
- Options: SHOW COORDINATES moved out of cheats to Video Settings (PS1), separate LOOK SPEED X/Y (PS1/PC), TOGGLE SPRINT and TOGGLE SNEAK (PS1/PC), and view bobbing/UI scale remain. Settings share the existing card record via game flags and game byte 1.
- Containers: holding Triangle in a chest/furnace repeats quick-move through every stack in that pane; L3 (PS1) / R (PC) sorts the hotbar by name while keeping the selected item. PC adds Shift+Enter to transfer the whole chest pane or insert a whole matching furnace stack.
- Survival niceties: durability warnings at ~10% for tools and 2 uses for bow/rod/flint-and-steel; furnace headings show what is smelting and fuel as smelts (not half-units) with progress percent; leaves decay slowly when no wood trunk remains nearby.
- Fence collision columns are two blocks tall for entity physics (player, mobs, drops), so jumping entities cannot clear a fence.
- PS1: refreshed PGO profile/layout; shipping link has 34,088 B free.

## VoXide Deluxe 0.6.2 | 2026-12-21

- Grass growth: open dirt touching grass on a face, edge or corner (full 3x3x3 neighbourhood, so slopes and steps work) has a 5/20 chance once per minute to turn into grass. No sunlight requirement; conversions are logged as normal edits and stop quietly when the edit store is full. Synced to the PC port.
- Removed the legacy 5x5x6 spawn/arrival pocket carve that deleted blocks around the spawn point and load/dimension arrival positions. Spawning still searches for open ground, and return portals now only clear and log their own portal and walk-in cells.
- PS1 RAM: removing the pocket carve and adding the grass sweep leaves 19,752 B free in the shipping link, with `MAX_AO_QUADS` still 384 and the v22 world-box store.

## VoXide Deluxe 0.6.1 | 2026-12-21

- PS1: edits are now stored as world-coordinate boxes instead of chunk-local ones. A wall, floor, roof, line or cuboid that crosses chunk borders stays one record: a line across 5 chunks is one edit, one box can cover up to 128 cells (8 chunks) per horizontal axis, and boxes merge across chunk borders when loaded from older saves. The fixed limit remains 4,096 records.
- Save format is now VOXS v22: packed edits keep single-cell (3 B), x-run (4 B) and chunk-local box (5 B) records and add a 6 B world-box record. Older saves v1-v21 still load; v21 chunk-local boxes that are adjacent merge into one world box on load (a full old max-city save dropped from 4,096 to 2,299 records, freeing 1,797 slots). Chunk reset and terrain-match sync clip cross-chunk boxes around the target chunk.
- PS1 RAM trim: `MAX_AO_QUADS` is 384 (down from 640; faces past the budget draw flat), offsetting the larger 8 B edit records and v22 card buffer and leaving 17,960 B free in the shipping link. `MAX_FACES` stays 3000 and `ARENA_PER_SLOT` stays 1224.
- PC port: experimental v22 save read/write support (byte-compatible with PS1); the map editor and generators use the shared world-box edit store.

## VoXide Deluxe 0.6.0 | 2026-12-21

- PS1: edits are stored as disjoint axis-aligned boxes of one block per chunk instead of one record per cell. Walls, floors, roofs, fences, pillars and filled cuboids of the same block compress into one record; the 4,096-record budget now stretches to tens of thousands of placed cells. Overwriting a block inside a box splits it around that cell, and an edit that would need more room is refused with the usual WORLD EDIT LIMIT.
- Save format is now VOXS v21: packed edits carry single-cell (3 B), x-run (4 B) and box (5 B) records, with v1-v20 saves still loading. Regenerating a chunk drops matching cells out of boxes while room allows; chunk protection and reset work on boxes too.
- The loading screen now appears before the memory card save is read and unpacked, and before a dimension change rebuilds the chunk ring.
- PS1 RAM trim: the shared face arena is 1,224 faces per pool slot and the AO packet pool is 640 (overflow faces still draw flat), leaving 17,416 B free in the shipping link with the boxed edit store and room for the receipts/gate build. `MAX_FACES` stays 3000.
- PC port: experimental v21 save support and synthetic city/worst-case save generators.

## VoXide Deluxe 0.5.2 | 2026-12-21

- PS1: trimmed the shared face arena (1280 -> 1248 faces per pool slot) and the AO packet pool (896 -> 768), raising free RAM in the shipping link from 10,856 B to 30,200 B without changing the gameplay limits; AO faces past the budget still draw flat. `MAX_FACES` stays 3000 so per-chunk truncation cannot start closer to the camera than before. Save format and gameplay are unchanged.

## VoXide Deluxe 0.5.1 | 2026-12-21

- OPTIONS > GAMEPLAY > RESET CHUNK... can now protect loaded chunks: Triangle toggles `[P]` on a chunk, and protected chunks are skipped when marking or resetting. Save format is now v20; older saves load with nothing protected.
- Saving preflights the exact extra memory-card blocks needed (including growth of an existing world save and its region parts) before staging any writes. A full card leaves the old save intact, and SAVE SETTINGS reports `MEMORY CARD FULL` instead of a generic failure.
- If soundtrack XA streaming fails to start or the drive head stalls, the game shows `REINSERT GAME DISC` in the HUD, title screen and jukebox and retries; the prompt clears on a successful stream, stop, or title/world transition.
- The jukebox picker checks the disc in the drive: the built-in soundtrack is listed only with the game disc inserted, only audio-CD tracks are shown for an audio CD, and an empty tray shows `INSERT DISC`.
- The PC port reads and writes v20 saves, and a world save that would grow past a full card reports `Full` without touching the existing save.
- Fixed GitHub release packaging so the PS1 and PC archives publish correctly.

## VoXide Deluxe 0.5.0 | 2026-12-21

- The title screen starts its music immediately instead of waiting 1 to 30 seconds.
- Synced with upstream VoXide 0.4.5 (December PSoXide SDK and project checks).
- The title-screen splash text now ripples letter by letter in a travelling wave, Sonic 3D Blast level-select style, and has 23 more splashes in random order (long ones wrap onto two lines).
- Flowing water and lava no longer overwrite solid blocks sideways; they only spread into air/plants or replace a weaker flow of the same fluid. Water/lava contact reactions still make stone, cobble and obsidian.
- Saved edits that match the seeded terrain again are dropped when their chunk is generated, freeing edit slots and shrinking the save. A placed/removed block that returns a cell to its original terrain no longer keeps a redundant edit after the chunk reloads.
- Music now has eleven pieces: the four Mulula VGM Loops pieces are joined by seven CC0 OpenGameArt tracks (Cave Theme, Lost in the meadows, Bleeding Out, From Here to Where?, Crystal Cave, Dreams of a Silver Tower and Mysterious Ambience). Crystal Cave and Mysterious Ambience are both under a minute and play twice. The credits card now lists every track and artist alongside the Mulula credit.
- The first piece in a world now waits the same 10 to 20 minutes as the gap between pieces, instead of starting five seconds after joining. The title screen now starts its piece immediately instead of waiting 1 to 30 seconds.
- Abandoned the finite multi-region world experiment in favour of the endless streaming world. OPTIONS > GAMEPLAY > RESET CHUNK... now lists loaded edited chunks, lets you mark several with Square, and resets the chosen chunks' edits and containers after confirmation.
- Added a craftable JUKEBOX block (8 planks and a diamond at a crafting table) that plays the in-game soundtrack pieces or tracks from an inserted audio CD, with ONCE / LOOP / ALL modes and Triangle to stop.
- Creative mode now puts a short cooldown between broken blocks, gives fresh catalogue picks a full stack, and lets stacks be copied into chests without emptying your own stack.
- Added craftable signs (6 planks + 1 stick makes 3): placing one opens the keyboard for a four-line, 16-character message, and L2 reads it back. Up to 16 signs persist per world.
- Pressing SELECT drops one item from the held stack, and the current chunk (`CHUNK cx,cz`) is shown above the hotbar/HUD.

## 0.4.5 | 2026-12-21

- Rebuilt the PS1 disc with PSoXide be8e3f736. No new gameplay features in this maintenance release.

## 0.4.4 | Release candidate

- If you insert a formatted card at a blank-card warning, confirming cancels the save and shows “CARD CHANGED - NOT SAVED” in Settings and the Game Menu. Choose Save again to use the new card.
- Holding Up or Down while confirming a world save no longer moves the cursor during saving or dismisses the blank-card warning.
- Selecting an empty hotbar slot now clears the caption instead of showing “BLOCK 000”.
- Cross and Start now close the title screen’s Controls and Credits pages without reopening them.
- Moving the highlight and pressing Cross together now only moves the highlight. Press Cross again to save, load or quit.
- Leaving a memory card format warning cancels the request. Returning to the row requires a fresh confirmation.
- Pressing Cross and a horizontal direction together now toggles Invert Look Y or Tutorial once.

## 0.4.3 | 2026-12-14

- Share one memory card reader between settings and world loads.
- Remove a redundant save retry on full cards and reclaim 528 bytes of save queue storage.
- Check large saves with containers, interrupted saves and preservation of unrelated files.

## 0.4.2 | 2026-11-25

VoXide now runs on the PSoXide scene core (one resident core, the same as every game on the demo disc; the
boot splash plays from boot-only memory). Blocks that carry state and have shapes: real doors, beds, levers, redstone
dust and torches, pistons and ladders, a bow that is drawn and let go, and an
edit store that no longer forgets a build.

- Torches light the world. A placed torch (and lava, fire and lumistone) throws three tiers of light
  that lights the ground and walls around it by the brighter of that and the sky, so a torch lights a
  cave or a field at night; before, a chunk with lava in it never lit its torches (the six light
  sources went to the lava cells found first), and a lit face was still dimmed by the night. Torch
  light crosses chunk borders, and placing or breaking a torch remeshes the neighbours it reaches
  (`game/src/light.rs`, `LIMITS.md`).
- A block can carry state. A cell is still one byte; ids below 128 are what the
  inventory and recipes talk about, and a kind that needs state (a door's swing
  and facing, a bed's head or foot, a torch's wall, a lever's switch, a ladder's
  facing, a piston's direction and arm) takes the ids from 128 up
  (`game/src/bstate.rs`). The state travels with the cell through the world, the
  edit store, the save, a piston and a blast. What is derived (the power of a
  wire, whether a redstone torch is lit) is worked out again, never saved.
- Blocks that are not whole cubes have one table of boxes (`game/src/shape.rs`).
  What the player sees, what the crosshair ray hits, what the body collides with
  and where it lands come from the same boxes, so a door cannot look open and
  block like a closed one. Slabs, stairs and fences moved onto it, and the
  crosshair now passes through the empty half of a slab's cell and the gap beside
  a door.
- Doors are two blocks tall, a thin panel on the edge of the cell facing the way
  you placed them, and swing to the hinge edge when opened (L2, or power). Shutting
  and opening have their own pitch. Breaking either half takes both.
- Beds are two blocks, a foot and a head, with their own models and textures. L2
  on one sets the respawn point beside it (any time of day); at night with no
  monster within 8 blocks it puts you to sleep: the screen fades to black, the
  clock runs on to morning (and a storm blows over), and it fades back in. A hit
  wakes you.
- Redstone works as it does in Java, cut down to what is in the game. A lever and
  a lit redstone torch give power 15; dust carries it and loses 1 a block, steps
  up and down blocks, connects to its neighbours and shows its power from dark red
  to bright red; a redstone torch is lit unless the block it stands on or is fixed
  to is powered and re-reads that every 0.1 s, so a ring of them is a clock; doors,
  pistons and TNT react when the power beside them changes. The torch (light) and
  the redstone torch are separate blocks; the lever and the redstone torch are new
  items with recipes.
- Pistons face the player who placed them, push up to 12 blocks, stop at
  something that cannot move (obsidian, chests, furnaces, another extended
  piston) and are drawn with their arm.
- Torches, levers and ladders hang on the side of a block or stand on one, and drop
  as items when it goes. Dust needs a solid block under it, a door needs a floor.
  A block placed onto tall grass replaces it, as in Java.
- The bow is held as a bow, not an icon: hold L2 to draw (the string comes back, the
  limbs bend, an arrow is nocked), let go to shoot (the string rings out and the
  bow kicks). The draw is Java's: f = (t^2 + 2t) / 3 over a second, nothing under
  0.1, the arrow leaves at 3 blocks a tick times f and does ceil(2 x speed), with
  a critical on a full draw. You walk at a fifth of the speed while you draw. Arrows
  are drawn along their flight. The bow's twang and an arrow landing are new
  sounds.
- The world edits are stored per chunk, 4,096 of them, and saved grouped by chunk
  at 3 bytes an edit (the flat log held 1,024 and dropped every edit after the
  1,024th without a word, so a big build or a TNT chain was forgotten when its
  chunks left the loaded ring: 1,500 placed blocks came back as 1,024). When the
  store is full an edit is refused and a toast says so. Saves are format 13; every
  older save still loads. A save from before this one has its one-block open doors
  turned into open doors.
- The cheat menu has a BUILDING KIT row that lays the hotbar out for these blocks.
- Journeys: `tests/blocks.toml` places a door, a bed, a lever, dust, a redstone
  torch and a piston and shoots the bow with the controller;
  `tests/blocklab.toml` (a lab disc, `--features block-lab`) throws a lever that
  opens a door and extends a piston down a line of dust, and sleeps a night;
  `tests/blocklab-save.toml` saves and loads that world.
- A new loading screen for every world build (boot, NEW WORLD, LOAD WORLD, a
  portal, the way back to the title): the block atlas's dirt tile tiled over the
  screen at a fraction of its brightness, a grass block turning on it, a title
  line (GENERATING WORLD, LOADING WORLD, ENTERING THE INFERNO, ENTERING THE VOID,
  RETURNING TO THE OVERWORLD), a stage line from the ring's real state (SHAPING
  TERRAIN until every chunk exists, BUILDING TERRAIN while the meshes finish) and a
  thin green bar from the real backlog. After the first two frames only the
  rectangles that change are repainted, so the load takes the same number of
  vblanks as with the old bar. The title and the world then come up out of black
  over 0.4 s (`game/src/loading.rs`, `world::load_stage`).
  In-game loads now wait for the frame still being rasterised before drawing.
  `tests/loading-screen.toml` checks the screen by colour counts.
- The thunder and the rain are encoded to SPU-ADPCM through `psx_hw::adpcm` (the SDK kernel) instead of a private copy. The old encoder predicted with one `>> 6` of the sum of the two products where the SPU shifts each product, so its history drifted from what the SPU plays back. The thunder stream therefore changes (1530 of its 1575 blocks, since one different block moves every later history), toward what the SPU reconstructs: against the synthesised source its decode error falls from a mean of 34.9 to 15.9 (units of a 16-bit sample) with the same peak of 1019. The rain stream is byte for byte what it was. `tools/host-tests/tests/adpcm_error.rs` builds both inputs from the game source and checks that the new encoder is not worse in mean and peak. On a synthetic sweep the two forms disagree on 0.85 percent of blocks. Ship text -996 B (`adpcm_block` 2,116 to 1,120 B).

## 0.4.1 | TBD

Equipment, fire and TNT, a controls card, and settings that save only when you
say so, with LOAD WORLD on the title screen, long TNT chains that finish in under
half the time, a 20 block view distance and a rendering pass.

- LOAD WORLD on the title screen, second row, loads the world saved on the
  memory card in slot 1, as Java's Singleplayer list does for a saved world.
  After SAVE AND QUIT TO TITLE it is one press instead of PLAY GAME, Start,
  LOAD WORLD. With no card in the slot, or no saved world on it, the row is
  dim and says which when the cursor is on it; X on it looks at the card again,
  so a card put in later works. A save that will not read back returns to the
  title with that reason. The six title buttons are a little shorter to fit.
- A chain of TNT settles in under half the time. Sixteen, lit by one, is done
  3.0 s after the first goes off on flat ground and 3.3 s on the spawn meadow
  (it was 7.3 s and 12.9 s); four is done in 1.5 to 2.2 s (it was 2.3 to 4 s).
  Java's is done in about 1.5 s. The blasts break exactly the blocks they did:
  a ray that can only cross air is not walked, a blast reads only the columns it
  can reach, the log of broken blocks is looked up instead of scanned, and while
  blasts wait the game takes up to two extra vblanks a frame (15 to 20 fps) for
  as long as the chain lasts. Sixteen runs 54 of 478 frames long, in one stretch
  of about 2.7 s; a single TNT is unchanged.
- The view distance is 20 blocks, up from 16. The outermost ring of chunks is
  drawn as coarse two-block tops with skirts (it already existed for distances
  above 16). On the recorded walk 38 of 1,734 frames (2.2 percent) run below 30
  fps (it was 1.2 percent at 16); the train and unseen walks 1 and 0 of 947.
  Behind that: faces wholly off the screen and far plants are dropped before the
  seal and the projection; the close-range tessellation classifies its patches
  and cells on their positions before shading them; the face cull hands its
  survivors to the packet builder once a chunk instead of once a plane (the two
  together are bigger than the instruction cache, so every hand-over refilled
  both); and a ring that is starved of streaming slices forces one only on a
  frame with room for it. Every one of these but the last draws the same
  picture as before, frame for frame.
- The dashed sky-coloured lines between terrain faces are gone. A distant floor
  plate or a terrace edge near the side of the screen is a thin slanted sliver,
  and the old seal grew it along its own length instead of sideways, so
  neighbouring faces still left a one pixel gap. Every opaque polygon now grows
  outward on its edges (by 3 pixels, 1 at the sharp end of a sliver), which
  closes the cracks the recorded walk showed on the title fly-over, on floor
  tiles and on terrace edges. About 2% of the frame.
- Distant trees are whole again. The last two blocks of the draw carried only
  the tops of faces, so a tree at the edge of the view showed as a floating
  canopy of thin leaf slivers with its trunk and sides cut away, and terraces
  ended in spikes. Sides now reach the far plane with the tops. About 4% of the
  frame.
- The PGO profile is re-collected for the new code.
- The pause menu and the settings are nested, as in Java. Start opens the GAME
  MENU (BACK TO GAME, OPTIONS..., CONTROLS, SAVE WORLD, LOAD WORLD, SAVE AND
  QUIT TO TITLE). OPTIONS... holds VIDEO SETTINGS (brightness, screen position), MUSIC & SOUNDS, STICK
  SETTINGS (look speed, invert, deadzones), GAMEPLAY (the tutorial and
  CHEATS...) and SAVE SETTINGS. The main menu's SETTINGS opens the same pages.
  Cross enters a page, left/right changes a value, Circle goes up one page,
  Start leaves, and each page remembers its row. Before, OPTIONS was one
  16-row list that scrolled, with FLIGHT in it and again on the CHEATS page;
  flight is now only FLY (NO CLIP) on CHEATS. Nothing else about saving
  changed: values still reach the card only through SAVE SETTINGS.
  SAVE AND QUIT TO TITLE is new: it saves the world, then returns to the title
  screen. A blank card asks first, and a save that fails (no card, card full,
  card removed) shows why and stays in the menu, as Java's does. PLAY GAME
  from there starts a new world; LOAD WORLD brings the saved one back.
- Music, at last (GitHub issue 1): four pieces of two and a half to three
  minutes from Mulula VGM Loops, Simple Piano Music Vol 1 (Aranha, Melodia, Nulo,
  Pianeta, Side Label, Talher), CC BY 4.0, https://mululavgmloops.itch.io/,
  arranged into pieces with crossfades. It follows Java: a piece on the title
  screen, silence while a world loads, the first piece five seconds after you
  join, then 10 to 20 minutes of silence after each piece; the pause menu does
  not stop it. The disc grows by about 29 MB. MUSIC VOLUME is a new setting
  beside SFX VOLUME (0 plays nothing) and is saved with SAVE SETTINGS like the
  rest; settings saved earlier load with it at 100. The credits card has a
  second page.
- The inventory opens on a player page, as Java's survival screen does: the
  four armour slots down the left, the player in the middle wearing what you
  put on, the off hand, your armour and defense, the weapon you swing, the
  armour you carry and the hotbar. L1 and R1 page between it and the item tabs.
- Armour is made a piece at a time at a crafting table (helmet, chestplate,
  leggings, boots, in iron or diamond) for Java's 5, 8, 7 and 4 ingots, and
  worn from the player page. Each piece keeps its own wear and takes it off
  with you, a worn piece that runs out is gone, and defense, toughness and the
  armour bar are Java's. Before, one recipe equipped a whole set at once.
- The player page has Java's 2x2 crafting grid and an output slot. Lift a
  stack with X, put it down with X, put one down or lift half with SQUARE,
  send a cell back with TRIANGLE; X on the output crafts once, TRIANGLE crafts
  as many as the cells allow. Shapes are matched wherever they sit: planks from
  a log, sticks from two planks one above the other, a crafting table from four
  planks, torches from coal over a stick, bone meal from a bone. What is in the
  grid goes back to your inventory when the screen closes.
- The SQUARE crafting list away from a table still crafts with X. It is also
  the recipe book: R2 on planks, sticks, a table, torches or bone meal lays the
  shape in the grid for you and takes you to the output. At a crafting table
  nothing changes.
- Pick the weapon you swing at mobs: fist, sword, axe, pickaxe or shovel, each
  with Java's damage and attack speed, and each wearing as Java's does (a
  sword loses one use a hit, the other tools two).
- L1 and R1 together swap the item in your hand with the off hand, as Java's
  swap-hands key does. Put an item in the off hand from the player page.
- Coal, iron, gold, diamond, sticks and the rest of what you collect now go
  on the hotbar like any other item, so a mined ore shows up where you look.
  Nothing is placed from them. Ore still drops only to the pickaxe Java asks
  for: nothing from coal by hand, nothing from iron below stone, nothing from
  gold or diamond below iron.
- The short bar under the crosshair when you started mining a block was the
  attack cooldown. Java only restarts it when a swing hits a mob or finds
  nothing, so mining no longer shows it.
- Glowstone breaks at the same speed with any tool, as in Java.
- Saves are version 12 and keep what you wear, the off hand and the weapon.
  Saves from before load wearing the armour tier they had.
- BRIGHTNESS and SCREEN X / SCREEN Y join the settings, on the main menu's
  SETTINGS page and in OPTIONS. BRIGHTNESS runs from DARKER 5 through DEFAULT to
  BRIGHTER 5 and covers the intro, the loading bars, the HUD and menus; DEFAULT
  draws exactly what it did before. SCREEN X / Y move the picture up to 16
  pixels for a television that crops the edge. All three are saved with the
  stick and volume settings; settings saved by an earlier version load with
  them at their defaults.
- Fire and TNT use Java-inspired ignition and blast rules. Flint and steel,
  adjacent fire or lava, redstone and another explosion can light TNT. Lit TNT
  becomes an entity with a four second fuse that blinks white, gets a small
  kick up, falls with gravity and explodes with power 4: rays of strength that
  blast resistance and distance wear down break the blocks they reach, a
  quarter of them drop, creatures and the player take blast damage and
  knockback (less behind cover), other lit TNT is pushed, and TNT in reach is
  lit with a fuse of half a second to a second and a half, so a stack goes off
  in a chain. Before, a lit block only vanished into a hole, and nothing but
  redstone lit it.
- Fire ages, spreads and burns out under Java-inspired rules: a flame ticks
  every 1.5 to 2 seconds, burns planks, logs, leaves, wool, grass and TNT away,
  lights flames in empty cells beside fuel, goes out in rain, dies young on
  bare ground and lives forever on netherrack. Flint and steel puts a flame
  only where one can stand. Mobs standing in fire burn.
- Explosions and flames use bounded queues and spare frame time. A blast near
  you now gets most of the frame's spare time instead of a third of it, takes
  its phases one after another in the same frame, casts its rays from a table
  and meshes the crater you can see first. One TNT's blocks are gone in about
  a tenth of a second and the crater is on screen in 0.3 to 0.6 s (it was 2 to
  3 s). A chain of four is done in 1.5 to 2.2 s and sixteen in 3 to 3.3 s (see
  the first entries above). The first frames of an explosion can run at 12
  to 20 fps. If all 32 primed TNT slots are full, TNT that cannot be lit stays in the
  world, including blocks reached by a chain blast.
- A CONTROLS card lists every button on two pages, in the world and in menus.
  It is on the main menu and in the pause menu (CONTROLS). Nothing shows it by
  itself: PLAY GAME and NEW WORLD go straight into the game. (An earlier
  0.4.0 build showed it once on the first PLAY and kept a "seen" mark in the
  settings record; that mark is no longer read or written, and cards that
  have it set or not load unchanged.)
- The inventory, the 2x2 grid, chests and furnaces share one pad grammar, the
  one Minecraft's PlayStation editions use. X takes a stack, then places it
  and swaps with what is there. SQUARE takes half, then places one. TRIANGLE
  quick-moves the stack under the cursor: to the hotbar, back to the pack,
  across to the chest or furnace, wears armour, crafts all. CIRCLE puts the
  stack in hand back, or closes when the hand is empty. A prompt bar at the
  bottom shows what each button does for the slot under the cursor and hides
  the ones that do nothing there. X used to both put a stack on a hotbar slot
  and put it back in the grid; it no longer puts anything back, CIRCLE does,
  and a hotbar slot is cleared with TRIANGLE.
- Chests and furnaces work with a stack in hand, like the inventory: X takes
  the stack, move to the other side and X places it, SQUARE takes half and
  places one (hold it to keep placing one at a time in a chest). They used
  to move one item per X, with a held X repeating.
- The crafting list's TRIANGLE crafts as many as the ingredients allow, and
  SELECT now hides what you cannot make (it was TRIANGLE), as SELECT does in
  the inventory.
- The first tutorial steps name the buttons (X crafts in the crafting list)
  and the last one points at CONTROLS.
- Settings are saved only by SAVE SETTINGS, a new last row on the main menu's
  SETTINGS page and in OPTIONS. Adjusting a setting, leaving the page and
  change the game until you power off and write nothing to the memory card.
  SAVE SETTINGS keeps the stick, volume, brightness and screen position
  settings. Before, closing the page or the first PLAY wrote the card on its
  own. On a blank
  card the first SAVE SETTINGS asks and the second formats it, as the world's
  SAVE WORLD does.
- A zombie, spider or other melee mob in reach now hits once a second, as in
  Java. Before, it hit every half second, as soon as your own half second of
  invulnerability ended, so one zombie took 3 hearts a second instead of 1.5.
  Skeleton arrows, sapper blasts and every damage value are
  unchanged. Hunger already matched Java and is unchanged. See AUDIT.md.
- The hint line under the SETTINGS list is drawn in dark ink. It was nearly
  invisible on the grey panel.
- Saves written by 0.4.0 are version 12 and do not load in 0.3.2 or earlier.
  Saves from 0.3.2 and earlier load in 0.4.0.

## 0.3.2 | 2026-10-08

Portals, controls and world speed fixes, on top of 0.3.1.

- Dying in the Inferno or the Void now sends you back to the overworld, as in
  Java. Before, you came back at the overworld spawn's coordinates inside the
  dimension you died in.
- Holding L2 keeps placing blocks, one every four game ticks, so a row or a
  pillar goes up with the button held, as with Java's use button.
- Holding Cross jumps again as soon as you land, ten game ticks apart, as in
  Java. Before, each jump needed a fresh press.
- Saving to a memory card with no directory asks first: the first save says
  the card will be formatted and the second does it. Before, it erased
  whatever the card held at once.
- The tutorial hint box in the Void is drawn below the dragon's boss bar
  instead of over its title.
- Portals: each sheet is drawn as the two blended faces of Java's portal model,
  cut to the frame and animated, instead of two opaque quads that poked
  through the obsidian and vanished up close and far away. The Void portal is
  a sheet you can walk through, like the Nether portal. Standing in a portal
  tints the screen purple, and the crosshair reaches the block behind a sheet.
- Faster world: meshing a chunk no longer scans every cell for skylight,
  lights and plants, and a spreading fluid rebuilds only the planes it
  touches, so a flowing lake or lava stream no longer drags the frame rate
  down.
- Newer PSoXide SDK, engine and emulator components, with the build profile
  collected again for them.

## 0.3.1 | 2026-10-02

Standalone disc published on itch.io.

Thunderstorms, saves and the cheats page.

- Java's thunderstorms: lightning bolts drawn Java's way, a flash on the
  sky and the world, thunder heard everywhere, the crack within 32 blocks,
  darker storm clouds. Strikes come at Java's rate (about 2.4 a minute
  within 128 blocks), land on the highest block or on a creature that sees
  the sky, set fire around them, deal 5 damage, burn up dropped items and
  charge sappers (twice the blast).
- Rain and thunder levels and the sky light follow Java's formulas, so a
  shower darkens the world as it rolls in; rain puts fires out.
- Rain, snow or nothing by biome as in Java: deserts stay dry under a
  storm sky, cold and high ground gets snow. Rain has a sound (muffled
  under a roof); thunder comes from the strike's side. The distant haze
  darkens with the storm instead of staying sand-coloured.
- Saves keep the weather (format 11). A save writes one card frame per
  game frame with a progress bar instead of freezing the screen, and is
  written beside the previous save, so pulling the card mid-save keeps
  the old one. Older saves still load.
- The cheats are a CHEATS page in OPTIONS (the hidden combo is gone),
  with WEATHER: clear, rain, thunder or a lightning bolt. Using them no
  longer marks the world, as in Java.

## 0.3.0 | 2026-10-01

Standalone disc published on itch.io.

Java Edition parity, round two, and a review round.

- The world runs on Java's clocks: a 20-minute day, Java's weather (now
  with thunderstorms), crops and saplings on random ticks, 10 s smelting,
  a 4 s TNT fuse and portal.
- Java's day and night: sky light steps down at dusk and up at dawn by
  Java's table (darker in rain, darker still in a storm) while the screen
  fades smoothly; the sun and moon follow Java's eased arc, crossing the
  horizon at 12,786 and 23,216, with the sunset glow centred there.
  Monsters spawn outdoors from 13,188 to 22,812 in clear weather and by
  day in a thunderstorm; beds work and the undead burn on Java's ticks.
- Java's hunger (exhaustion and saturation), 1.9 attack cooldown, crits,
  and durability for tools, armour, the bow, the rod and flint and steel.
- Only the pause menu pauses the world; inventory and containers do not.
- Mobs see before they hunt and stop at touching distance; skeletons keep
  their range and shoot to 15 blocks; creepers (sappers) fuse within 3
  blocks; tamed wolves follow, fight for you, persist and are saved.
- Blocks are held as their 3D models, items as flat icons in the fist.
- The sun and moon are Java's size; the sun has its halo and sets behind
  the horizon.
- Sprinting needs food above 6; sink sand slows you; ladders climb when
  you push against them; you can attack and build underwater.
- Saves keep the world's seed, respawn point, day and tamed wolves, and a
  load rebuilds the world (it kept blocks placed after the save).
- Fixes: ladders no longer cause fall damage; burning or drowning no
  longer makes you immune to mobs; embers and wailers hover instead of
  rising forever; farms keep growing; held buttons in the furnace and
  crafting no longer roll onto the next item; L2 acts on the mob under
  the crosshair; an exploding sapper drops nothing; a sapper blast stalls
  the game half as long.

## 0.2.1 | 2026-09-26

Standalone disc published on itch.io.


- The right stick turns 30% faster: a full push is 117 degrees a second of
  yaw and 98 of pitch at LOOK SPEED 100% (was 90 and 75).
- Mobs take the crosshair. A mob between you and a block is targeted, as in
  Java: the block outline and break cracks no longer land on the block
  behind or under it, R2 strikes that mob (damage and knockback), and
  holding R2 no longer mines through it. Hitboxes use Java's widths (pig,
  cow and sheep 0.9 blocks, chicken 0.4, spider 1.4) and reach up to each
  model's drawn height.
- A hidden cheat menu for testing: from OPTIONS, hold L1 + R1 and press
  Select. Flight, god mode, a coordinates and FPS readout, a full
  inventory, time of day, spawning any mob, back to spawn, and travel to the
  Inferno, the Void or the overworld. Using one marks the world's save;
  saves from worlds that never do are unchanged.

## 0.2.0 | 2026-09-26

Standalone disc published on itch.io.


- Gameplay follows Minecraft Java Edition's numbers: walking, sprinting, sneaking,
  jumping and swimming, block break times, combat and explosions, burning, healing
  and hunger, mob spawning by light level, day length, fluids, fishing, experience,
  breeding and taming. All game time runs on one 60 Hz clock.
- The inventory is an icon grid with the hotbar as its last row; chests and
  furnaces open as two panes and move whole stacks.
- Saves keep chests, furnaces, the hotbar, enchant levels, the food pouch, the
  current dimension, return portals and the Void's dragon. Older saves load.

## Source 2026.09.05

This source snapshot is tagged `source-2026.09.05`. Download versions are
listed separately below; source cleanup does not replace an already published disc.

- Switched standalone builds to the extracted SDK and separate emulator.
- Removed unused terrain helpers and formatted Rust sources.

## 0.1.11-split.20260905 | 2026-09-05

Standalone disc published on itch.io.

- Published the SDK split build of VoXide 0.1.11.

