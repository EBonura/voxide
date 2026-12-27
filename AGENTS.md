# Agent guide — VoXide Deluxe

This file is for coding agents working in this repository. Read it before making
changes, then read the document that owns the area you are changing.

## Start here

- **What this is**: VoXide Deluxe, a Rust voxel survival sandbox for the
  PlayStation 1 built on the PSoXide SDK, plus an experimental native PC port
  with the same world generator, gameplay rules and PS1 memory-card save
  format.
- **`README.md`** — player-facing mechanics, controls, build instructions and
  release notes summary.
- **`pc/README.md`** — PC port commands, features, save format, map editor and
  current port status.
- **`docs/SHAPE-CULLING.md`** — shaped-block culling/draw-order fix (stair,
  door, bed and fence pool starvation; hidden/off-screen shape culling).
- **`LIMITS.md`** — PS1 fixed limits (no allocator, static tables, edit store,
  light, etc.). Read before adding state to the PS1 build.
- **`AUDIT.md`** — Java-parity tuning rules and deliberate PS1 deviations.
- **`docs/1.0-ROADMAP.md`** — 1.0 scope, Alpha 1.1.2_01 target, polish and
  release checklist.
- **`docs/SLOT-INVENTORY.md`** — proposed Minecraft-style slot inventory and
  VOXS v25 migration plan.
- **`docs/PC-PARITY.md`** — plan for the PC port to match PS1 1:1.
- **`docs/QUIT-TO-TITLE.md`** — every piece of state that must reset between
  worlds/sessions.
- **`NOTES.md`** — maintainer history and abandoned experiments (do not revive
  the finite multi-region world direction).
- **`SCENES.md`** — SDK scene-core / boot image layout history.

## Hard rules

1. **Never publish or commit licensed PlayStation content.**
   - `build/system-area.bin` (PS logo/license screen extracted from a retail
     disc) is local-only and gitignored. Public/release builds must come from a
     clean checkout with no `SYSTEM_AREA`; `./build.sh --logo <disc.cue>` is
     only for local builds.
   - `release/voxide.bin` and `release/voxide.cue` are generated, may contain
     local licensed data, and are gitignored. Never commit them.

2. **Keep the branch structure.**
   - `main` is the PlayStation 1 game only. `pc/` is not tracked there.
   - `pc-port` is the PS1 game **plus** the native PC port, map editor and PC
     tooling.
   - Shared changes go on `main` first, then `main` is merged into `pc-port`.
     PC-only changes (`pc/...`) are committed on `pc-port` only. Never merge
     PC-only code into `main`.
   - Remotes: `origin` = `BwahFox/voxide-deluxe`, `server` =
     `user@192.168.2.36:/home/user/git/voxide.git`, `upstream` =
     `EBonura/voxide` (read-only sync source; do not push there).
   - When on `main`, the working tree can show `?? pc/`; leave it alone and do
     not add it.

3. **Keep save format compatibility.**
   - Current world format on `main` is VOXS **v24** (`game/src/save.rs` and
     `pc/src/save.rs` must stay byte-compatible); 0.9.x still reads 1..=24
     except unreleased 14/15.
   - From **v25** onward (slot inventory), keep a rolling window of the current
     format plus the **previous two formats** only (v25 reads v24 and v23) and
     convert them on load; older saves go through `docs/SAVE-CONVERSION.md`
     (convert in an older build first). Old builds do not need to read newer
     saves. Drop pre-v23 reader code when v25 lands to save code/RAM rather
     than carrying every historical reader forever.
   - **v25 is the locked-in in-development format until 1.0 / the next stable
     release is done.** Do not name a v26 for big changes while v25 is still
     in development; fold them into v25 and bump the format only after the
     stable release freezes v25.
   - World files: `BESLES-00000VOXIDE01..99`, title `VOXIDE DELUXE`.
     Settings file: `BESLES-00000VOXSET1`, title `Voxide Deluxe`. Card image:
     raw 128 KiB `.mcd`/`.mcr` using the standard PS1 filesystem.
   - Shared saves/inventory must not use independently deletable card files
     (the BIOS may delete one and corrupt a linked world). The old
     shared-inventory prototype is parked on `wip/shared-inventory` and is not
     part of either release branch.
   - Saves must preflight exact card space before staging writes; a full card
     must leave the previous save intact and report `MEMORY CARD FULL`.

4. **Respect PS1 constraints.**
   - `game` is `no_std`, has no heap/allocator, and uses fixed static tables.
     Check `LIMITS.md` and linker maps before adding buffers.
   - The PS1 image is tight: the profiled shipping image has modest headroom and
     the unprofiled twin is extremely tight. Avoid new static RAM/code unless
     necessary; verify with `make compile` (cache/inline gates and link checks)
     and, if the linker/layout complains, regenerate the PGO layout.
   - Guest code must not use floats or 64-bit integers except at reviewed
     `u64` sites; `make compile` runs the `no64` scan.
   - Do not add disc reads during gameplay. The XA player holds the drive after
     boot; if disc streaming fails, the game shows `REINSERT GAME DISC` and
     retries.

5. **Keep the PC port in sync.**
   - Shared source files (`bstate.rs`, `mode.rs`, `edits.rs`, `shape.rs`,
     `texdata.rs`, `tex.rs`, `units.rs`, `music_plan.rs`, `musicdata.rs`,
     `card_icon.rs`) and the host-compatible gameplay rules (`blast.rs`,
     `flame.rs`, `redstone.rs`, `mob.rs`, `sleep.rs`, `bow.rs`) are copied into
     the PC build by `pc/build.rs`; edits to them affect both builds. The build
     script strips MIPS `#[optimize]`, turns inner doc comments into ordinary
     comments, and appends host texel helpers. Shared modules reach the live
     world through `pc/src/shim.rs` (a single-threaded active-world facade plus
     queued sounds/particles/explosions), so keep calls inside a shim context
     and avoid holding direct `World`/`WorldSave` borrows across them.
   - If you change a shared module's API or a save field, rebuild and test both
     PS1 host tests and the PC crate.
   - PC port code may use `std`/`Vec`/`HashMap`, but preserve PS1 block/save
     semantics and coordinate conventions.

## Environment and common commands

The repo pins a nightly toolchain in `rust-toolchain.toml` and hydrates the
locked PSoXide/SDK tree into ignored `.psoxide/` from `components.lock.json`.
PSoXide fork: `BwahFox/PSoXide`, branch `voxide-opt`, pinned in
`components.lock.json`. Do not commit `.psoxide/` or hand-edit the lock without
updating the SDK pin intentionally.

If a local toolchain exists at `~/.cache/voxide-toolchain`, use it (as
`build.sh` does):

```bash
T=~/.cache/voxide-toolchain
export RUSTUP_HOME=$T/rustup CARGO_HOME=$T/cargo PATH=$T/cargo/bin:$PATH
```

Common targets from the repo root:

| Command | Purpose |
| --- | --- |
| `make psoxide` | Import/verify locked SDK components into `.psoxide/` |
| `make host-tests` | Host tests for shared game logic (`tools/host-tests`) and tools (`tools/voxide-tools`) |
| `make compile` | Build the PS1 PS-X EXE with PGO/layout, cache/inline gates and no64 scan |
| `make disc` | Compile + pack `dist/voxide.{bin,cue}` and install into `~/Downloads/ps1 games/` |
| `make pack PACK_OUT=...` | Pack an existing PS1 EXE into a disc image |
| `make smoke` | Boot the disc headlessly through the PSoXide frontend and write captures |
| `make gate-disc` / `make gate-labs` | Build receipt/lab discs for PS1 journey tests |
| `make pc` | Build native PC port -> `pc/target/release/voxide-pc` |
| `make pc-test` | Run PC port unit + CLI tests |
| `make pc-run [CARD=path]` | Build and launch the PC port |
| `make pc-map-editor` | Build GUI map editor -> `pc/target/release/voxide-map-editor` |
| `make music` | Re-cook music (requires WAV masters + built `psx-audio-cook`; not normally needed) |
| `make music-check` | Verify committed music matches the cook (requires masters) |
| `make layout-check` | Verify committed frozen UI layout revisions match their `.txt` descriptors |
| `./build.sh [--logo disc.cue]` | Local PS1 disc build/install, optionally injecting a retail logo area |

Run focused tests directly when iterating:

```bash
cd tools/host-tests && cargo test            # shared PS1 logic slices
cd tools/voxide-tools && cargo test          # asset/profile tools
cd pc && cargo test --locked                 # PC unit + CLI tests
```

The PC port has a headless smoke path:

```bash
pc/target/release/voxide-pc --card /tmp/test.mcd --shot /tmp/shot.ppm \
    --new-world --seed 42 --frames 2
```

The PC port finds sound files from `$VOXIDE_ASSETS/sfx` or by walking up from
the current directory to `assets/sfx`; run from the repo root or set
`VOXIDE_ASSETS`.

## Architecture map

### PS1 game (`game/src`)

- `main.rs` — game loop, screens/menus, input, simulation orchestration, render
  orchestration, HUD, save/load UI, tutorial, cheats. Large; prefer adding
  focused modules over growing it.
- `world.rs` + `world/rle.rs` + `world/torchlight.rs` — streaming 16x16x64
  chunks, terrain generator, meshing/render pools, edits, fluids, fire,
  blast/TNT queues, dimension transitions, lighting hooks, chunk reset.
- `edits.rs` — world-coordinate edit store (4,096 disjoint axis-aligned boxes,
  straight diagonal lines and thickness-2..16 diagonal ribbons across 256 home
  chunks, 8 B records, up to 128 cells per horizontal axis; overwrite/split,
  cross-chunk clear/sync clipping and base-match sync; packed card format with
  chunk protection bit, save v24).
- `save.rs` — PS1 memory-card files, VOXS v24 serialization, exact block
  preflight, settings save, in-place updates.
- `mob.rs` — passive/hostile mobs, wolves, spawning, AI, combat, drops,
  dimensions.
- `redstone.rs`, `tnt.rs`, `blast.rs`, `flame.rs`, `firelab.rs` — redstone
  power, TNT fuses/queues, explosion jobs, fire spread.
- `weather.rs`, `sleep.rs` — rain/thunder/lightning and bed sleep.
- `bow.rs`, `inv.rs`, `craft.rs`, `equip.rs`, `grid.rs`, `sign.rs`,
  `jukebox.rs`, `music.rs`, `intro.rs` — player items/equipment, inventory/
  crafting UI, signs, jukebox/CD audio and soundtrack scheduling, boot intro.
- `layout.rs` + `layoutfile.rs` — frozen UI layout revisions (`LAYOUT<n>.DAT`):
  creative inventory tabs/item order, crafting recipe definitions/order/tabs
  and furnace item order. `layout.rs` selects the compiled-in current revision
  or loads a demo's revision from the disc into the idle `save::JOB` scratch;
  `layoutfile.rs` is the pure fixed-size format shared with host tools/tests.
- `bstate.rs`, `shape.rs`, `tex.rs`, `texdata.rs`, `blocks` metadata — shared
  block ids/palette, block state layouts, shapes/boxes and texture atlas.
- `units.rs` — simulation clock conversion (`java_ticks`: 20 TPS -> 60 Hz sim).
- `musicdata.rs` is generated by `tools/voxide-tools` (`convert-music`) from
  `assets/music/tracks.txt`; do not hand-edit it. The current UI layout is
  compiled in from `assets/layouts/LAYOUT0.DAT`; `assets/layouts/LAYOUT*.DAT`
  are packed into the disc root by `make pack`. Keep every old revision pair:
  demos name the revision byte they were recorded with.

### PC port (`pc/`)

- Standalone crate (`voxide-pc`) plus `voxide-map-editor` binary. Driven by a
  320x240 software renderer and SDL2/SDL2_mixer through hand-written FFI in
  `pc/src/sdl.rs`.
- `pc/build.rs` generates host-safe copies of shared `game/src` modules into
  `OUT_DIR`. Edit the PS1 originals, not copies.
- `pc/src/world.rs` — PC chunk storage/generation with the same terrain
  generator and edit replay semantics.
- `pc/src/game.rs` — PC screens, controls, inventory/crafting, saving/loading
  and simulation tick (60 Hz step). PC uses `f32` coordinates and `std`
  collections, while keeping block/world coordinate conversions in 1/64-block
  units (`BLOCK = 64`).
- `pc/src/save.rs` — byte-compatible VOXS v24 reader/writer and card operations
  using the shared `psx-mc` / `psx-settings` crates.
- `pc/src/audio.rs` / `pc/src/sdl.rs` — SFX and streaming music through
  SDL2_mixer. `pc/src/music.rs` schedules the shared soundtrack table and
  jukebox; `pc/src/xa.rs` decodes the committed `assets/music/MUSIC<n>.XA` files
  to temporary WAVs on demand. PC has no audio-CD drive support.
- `pc/src/sim.rs` — host world simulation: fluids, fire, redstone, crops/
  saplings, weather/lightning, particles, drops, blast application. It drives
  the shared `mob`/`tnt` rules through the shim facade.
- `pc/src/tnt.rs`, `pc/src/weather.rs`, `pc/src/shim.rs` — primed TNT, host
  weather state, and the shared-module compatibility layer.
- `pc/src/bin/map_editor.rs` — top-down GUI map editor.

The PC port is experimental and remains secondary to the PS1 build, but now
covers the PS1 gameplay loop (mobs/combat/bows, drops/particles, fluids/fire/
TNT/blasts, redstone/pistons, crops/trees/fishing, sleep, weather/lightning,
dimensions/portals, enchant/potions, jukebox/soundtrack). The PS1 system-area
logo and the PS1 boot intro are intentionally absent on PC.

### Shared simulation conventions

- Coordinates: block cell = 64 world units (`BLOCK`); player eye height 104;
  chunks are 16x16 wide and 64 tall; world columns stream in a radius around
  the player. Negative division uses floor division (`floor_div`).
- Simulation runs at 60 Hz (`tick_world`); Java game ticks are converted with
  `units::java_ticks(n)` (20 -> 60). Day length is `DAY_LEN = 24,000` game
  ticks = 72,000 sim ticks.
- Block ids 0..127 are kinds; ids >=128 are stateful block states via
  `bstate`. Always use `kind_of` when matching a cell's kind.
- Modes (`creative`, `flat`, `peaceful`) live in shared `mode.rs` static flags;
  reset them when starting/loading a world. Tests that mutate them must hold
  `crate::TEST_MODE_LOCK`.
- World save format and block semantics are shared across PS1 and PC. Keep
  `game/src/save.rs` and `pc/src/save.rs` layout constants identical. Current
  edit shapes (boxes, diagonal lines and ribbons) are world-coordinate records
  stored in both builds via the shared `edits.rs` (VOXS v24).
- `docs/QUIT-TO-TITLE.md` lists every static that must be reset when leaving a
  world/session on PS1; follow its pattern for new state.

### Audio / disc behavior

- Soundtrack pieces live in committed `assets/music/MUSIC*.XA` (XA-ADPCM,
  streamed and hardware-decoded on PS1; ~92 MB total). The WAV masters are not
  in the repo. Do not edit `MUSIC*.XA` or `musicdata.rs` by hand.
- On PS1, all disc data reads happen at boot before music starts; gameplay does
  not stream game data from disc. The jukebox only offers the built-in
  soundtrack when the game disc is in the drive, only audio-CD tracks for an
  audio CD, and `INSERT DISC` when empty.
- PC sound effects play from `assets/sfx` via SDL2_mixer.

## Workflows and checklists

### Before finishing any change

1. Keep the working tree clean of generated/licensed artifacts (check
   `git status --short`, `git diff --check`).
2. Run the tests relevant to the area:
   - Shared logic / save / edits / shapes: `make host-tests`
   - PC port: `make pc-test` (and a headless `--shot` smoke test for gameplay
     or rendering changes)
   - PS1 build / RAM / linker: `make compile` (and `make disc` if packing or
     boot behavior matters; `make smoke FRONTEND=...` when a frontend is
     available)
3. If you changed PS1 gameplay code and the ordered layout check refuses a
   stale layout, regenerate `pgo/voxide.layout` with `make pgo-order
   FRONTEND=/path/to/frontend` (needs the PSoXide frontend) and include it.
   Do not hand-merge conflicts in `pgo/voxide.layout`; regenerate it.
4. Update docs that own the behavior you changed (`README.md`, `pc/README.md`,
   `LIMITS.md`, `AUDIT.md`, `CHANGELOG.md` as appropriate).

### Frozen UI layout revisions

- Every VXDM demo header carries a layout revision byte (offset 42; `0` is
  the historical 0.9.0 tables). A revision freezes the creative inventory
  catalogue, furnace UI list and crafting recipe definitions/order/tabs in
  `assets/layouts/LAYOUT<n>.DAT`; the matching `.txt` descriptor is the source
  and `make layout-check` verifies every committed pair.
- The current build's revision lives in `game/src/layout.rs`: `CURRENT_ID`
  and the `include_bytes!` path for `LAYOUT<current>.DAT`. Normal gameplay and
  new recordings use it. On demo playback the game requires the game disc,
  reads the demo's `LAYOUT<n>.DAT` into `save::JOB` scratch (so only that one
  revision is in RAM) and restores the current revision when leaving the demo.
- When changing creative inventory tabs/order, furnace order, or crafting
  recipes/order/tabs, freeze the old revision unchanged, bump `CURRENT_ID`,
  create `assets/layouts/LAYOUT<new>.txt` + `.DAT` (copy the previous file or
  regenerate from `convert-layout`), update `layout.rs`'s include/ID and run
  `make layout-check`, `make host-tests`, `make compile` and `make disc`.
  Never edit or delete an existing revision. Format limits: 128 catalogue
  entries, 16 furnace items, 96 recipes; bump `layoutfile::FORMAT`/loader if a
  future layout needs more.
- Both demo recording and all demo playback (card, CD and title attract)
  require the game disc inserted; removing it ends playback with the reinsert
  warning. `assets/layouts/LAYOUT*.DAT` are normal non-licensed assets.

### Save-format changes

- Change PS1 (`game/src/save.rs`) and PC (`pc/src/save.rs`) serializers
  together; bump `VERSION` only when the layout changes and keep the rolling
  previous-two-formats window readable (from v25 onward; see `docs/SAVE-CONVERSION.md`).
- Add/extend host tests (`tools/host-tests/tests/...`) and PC tests
  (`pc/src/save.rs`), including round-trips and fixtures for every format in
  the supported window.
- Remember card-space preflight and chunk protection flags.

### PC port feature work

- Compare against the PS1 implementation in `game/src`; port/adapt the rules,
  not just the visuals. Keep shared helper modules shared where possible.
- Add focused unit/integration tests in `pc/src` or `pc/tests/cli.rs`, and
  update `pc/README.md` status/controls when a feature becomes player-visible.
- Prefer small, compiling commits with tests; commit shared changes on `main`
  and merge into `pc-port` before committing PC-only changes.

### Release checklist

1. Sync versions: `VERSION`, `game/Cargo.toml`, root `Cargo.lock`,
   `pc/Cargo.toml`, `pc/Cargo.lock`.
2. Update `CHANGELOG.md`, `README.md` “Recent changes”, and
   `release/README.txt` (title/version and notes).
3. Make sure `main` is merged into `pc-port` and both branches are clean.
4. Run `make host-tests`, `make pc-test`, and `make compile` (plus a clean
   release-format check).
5. Push `main`, `pc-port`, and the tag `v<VERSION>` to `origin` and `server`.
   Tagging triggers `.github/workflows/release.yml`, which builds from a clean
   checkout (no `SYSTEM_AREA`), packages the PS1 zip, PC zip, license, READMEs,
   credits and `SHA256SUMS`, and publishes the GitHub release. Watch the workflow to completion and verify assets.
6. Never reuse a published tag silently; bump the version for a new release.

## Gotchas

- `game/src/main.rs` is huge and line references in old docs/tests may drift;
  search by function/constant name.
- `pc/build.rs` requires `.psoxide` to be hydrated (`make psoxide`) before
  building/testing the PC crate.
- `make gate-labs` leaves a lab EXE in `game/target`; rebuild a shipping disc
  before packing/installing.
- `assets/layouts/LAYOUT*.DAT` are referenced by demo headers; do not rewrite
  or reorder an existing revision. New UI tables need a new revision id and
  the old file kept on the disc.
- `make disc`/`make install` writes into the user's game library; use
  `GAMES_DIR` to avoid overwriting another local build.
- Tests that touch block modes or global settings must serialize access
  (`TEST_MODE_LOCK`) and restore state.
- Do not access tcrf.net from any tool/subagent/script; it is blocked by the
  maintainer's rules. Ask the user if something is only documented there.
- Hardware testing currently uses the lower-quality CD-R spindle; only burn or
  test major milestones unless the user explicitly asks for the latest build.
