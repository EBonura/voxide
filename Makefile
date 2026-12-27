# VoXide -- a tiny Minecraft-like voxel sandbox for PlayStation 1, built on the
# PSoXide Rust SDK (imported into .psoxide/ from components.lock.json).

ROOT     := $(CURDIR)
GAME     := $(ROOT)/game
# The locked PSoXide components are imported into .psoxide by
# psoxide-components (the SDK's tools/psoxide-link). The crate paths in
# game/Cargo.toml point there, so this builds from a clean clone with no
# sibling checkout: Cargo resolves path dependencies relative to the manifest
# and no variable could move them.
PSOXIDE  ?= $(ROOT)/.psoxide
MKISOPSX := $(PSOXIDE)/tools/mkisopsx
TARGET   := mipsel-sony-psx
DIST     := $(ROOT)/dist
CAPTURE_DIR ?= $(ROOT)/captures

GAMES_DIR ?= $(HOME)/Downloads/ps1 games
GAME_NAME ?= VoXide
EXE      := $(GAME)/target/$(TARGET)/release/voxide.exe
FRONTEND ?= frontend
PSOXIDE_LAUNCH = "$(FRONTEND)" launch
PSOXIDE_SMOKE_STEPS ?= 70000000
PSOXIDE_PROFILE_STEPS ?= 900000000
PSOXIDE_START_PULSE ?= 0x0008@700+60

.DEFAULT_GOAL := build
.PHONY: help psoxide build compile pack music music-check layout-check disc gate-disc gate-symbols install release run smoke profile \
	pgo-collect pgo-stamp pgo-order pgo-choose clean host-tests music-check layout-check

help:
	@echo "VoXide targets:"
	@echo "  make psoxide    - import the components.lock.json revisions into .psoxide"
	@echo "  make            - build + install into the PSoXide game library"
	@echo "  make compile    - build PSX-EXE only -> $(EXE) (PGO_VARIANT=off for no PGO)"
	@echo "  make music      - cook assets/music/tracks.txt (MUSIC_SRC=dir PSX_AUDIO_COOK=path)"
	@echo "  make layout-check - verify assets/layouts/LAYOUT*.DAT match their .txt sources"
	@echo "  make disc       - compile + pack dist/voxide.cue/.bin"
	@echo "  make gate-disc  - compile + pack build/gate/voxide.cue/.bin and exact journey symbols"
	@echo "  make install    - install into $(GAMES_DIR)"
	@echo "  make smoke      - boot the disc headlessly through PSoXide and capture PPM"
	@echo "  make profile    - telemetry build + per-frame stage-cycle CSV report"
	@echo "  make pgo-collect FRONTEND=x - regenerate the committed PGO profile"
	@echo "  make pgo-choose FRONTEND=x  - build and gate every PGO variant"
	@echo "  make clean      - remove build output"

# Which PSoXide this is built against. components.lock.json pins the SDK,
# editor/engine and emulator-library revisions separately, the same lock the
# rest of the game fleet uses, and psoxide-components imports them
# into .psoxide so the crate paths and the linker script resolve. An unchanged
# lock is verified against its receipt and not fetched again.
#
# PSOXIDE_FROM=/path/to/tree overrides the lock with a working tree, which is
# how the demo disc puts every program it presses on one SDK.
# psoxide-components is installed once per SDK revision, from the revision the
# lock pins, under target/.
SDK_REV    := $(shell sed -n '/"sdk": *{/,/"revision"/s/.*"revision": *"\([0-9a-f]*\)".*/\1/p' "$(ROOT)/components.lock.json")
SDK_REPO   := $(shell sed -n '/"sdk": *{/,/"repository"/s/.*"repository": *"\([^"]*\)".*/\1/p' "$(ROOT)/components.lock.json")
COMPONENTS := $(ROOT)/target/psoxide-components/$(SDK_REV)
# A sibling PSoXide working tree (the local optimization fork) overrides the
# pinned revision. It is re-hydrated only when its files are newer than the
# hydrated copy, so ordinary builds don't copy the SDK every time.
LOCAL_PSOXIDE := $(patsubst %/Cargo.toml,%,$(firstword $(wildcard $(ROOT)/../PSoXide-voxide/Cargo.toml)))
PSOXIDE_FROM ?= $(LOCAL_PSOXIDE)
psoxide:
	@if [ -n "$(PSOXIDE_FROM)" ] && [ -f "$(PSOXIDE)/.psoxide-source" ] && \
		[ "$$(cat "$(PSOXIDE)/.psoxide-source")" = "local:$$(cd "$(PSOXIDE_FROM)" && pwd)" ] && \
		[ -z "$$(find "$(PSOXIDE_FROM)" \( -name .git -o -name target -o -name build -o -name captures -o -name dist -o -name data \) -prune -o -type f -newer "$(PSOXIDE)/.psoxide-source" -print -quit)" ]; then \
		echo "psoxide-link: local fork already hydrated at $(PSOXIDE)"; \
	elif [ -n "$(PSOXIDE_FROM)" ]; then \
		cargo run -q --manifest-path "$(PSOXIDE_FROM)/tools/psoxide-link/Cargo.toml" --bin psoxide-link -- \
			--from "$(PSOXIDE_FROM)" --into "$(PSOXIDE)"; \
	else \
		[ -x "$(COMPONENTS)/bin/psoxide-components" ] || cargo install -q --locked \
			--git https://github.com/$(SDK_REPO) --rev $(SDK_REV) --root "$(COMPONENTS)" psoxide-link; \
		"$(COMPONENTS)/bin/psoxide-components" --root "$(PSOXIDE)" --lock "$(ROOT)/components.lock.json"; \
	fi

# Profile-guided optimisation through the SDK's shared driver
# ($(PSOXIDE)/tools/psoxide-pgo/README.md). pgo/voxide.prof is committed and
# portable (its names carry no checkout-path or feature hashes), so every build
# applies it with no emulator: `make compile`, `make disc`, the demo disc.
# PGO_VARIANT is the winner of `make pgo-choose`; PGO_VARIANT=off builds the
# plain image. Either way the driver runs the hazard patcher and scanner and
# stops on a failure, and the exe lands at $(EXE) as before.
#
# The host tools (psoxide-pgo, mkisopsx) build in .psoxide's Cargo workspace
# against the Cargo.lock imported from the editor pin. --locked keeps a host
# build from rewriting that imported file, which the next `make psoxide` would
# refuse as an edit.
FEATURES    ?=
GAME_CARGO   = build --release$(if $(strip $(FEATURES)), --features "$(FEATURES)")
PGO          = cargo run -q --release --locked --manifest-path "$(PSOXIDE)/tools/psoxide-pgo/Cargo.toml" --
# The SDK's size tool and dev tool, built in the same workspace.
PSOXIDE_SIZE = cargo run -q --release --locked --manifest-path "$(PSOXIDE)/tools/psoxide-size/Cargo.toml" --
PSOXIDE_DEV  = cargo run -q --release --locked --manifest-path "$(PSOXIDE)/tools/psoxide-dev/Cargo.toml" --
PGO_PROFILE  = $(ROOT)/pgo/voxide.prof
PGO_VARIANT ?= hot=500+order
# Layout profile for `+order` variants (make pgo-order); only they read it.
PGO_LAYOUT   = $(ROOT)/pgo/voxide.layout

# Guest code names no 64-bit integer and no float; the 27 u64 sites of the mesher's 64-row bit
# sets carry reviewed markers (see world.rs).
.PHONY: no64
no64: psoxide
	cd "$(ROOT)" && $(PSOXIDE_DEV) no64-scan game/src

compile: psoxide no64
	PSOXIDE="$(PSOXIDE)" $(PGO) apply --crate "$(GAME)" --profile "$(PGO_PROFILE)" \
		--variant "$(PGO_VARIANT)" $(if $(findstring +order,$(PGO_VARIANT)),--layout "$(PGO_LAYOUT)") -- $(GAME_CARGO)
	@echo "EXE -> $(EXE)"

# The ordering file the shipping link follows: the searched layout (pgo/voxide.layout) placed on the
# unordered profiled link (hot=500), which is what the layout was searched on. The harness checks
# the ship map against it (psoxide-test.toml `order`).
ORDER_OUT ?= $(ROOT)/build/order
PGO_MAPS  := $(GAME)/target/$(TARGET)/psoxide-pgo-maps
.PHONY: ship-order
ship-order: psoxide
	@mkdir -p "$(ORDER_OUT)"
	touch "$(GAME)/src/main.rs"
	$(MAKE) --no-print-directory compile PGO_VARIANT=hot=500
	cp "$(EXE)" "$(ORDER_OUT)/first.exe"
	cp "$$(/bin/ls -t "$(PGO_MAPS)"/*.map | head -1)" "$(ORDER_OUT)/first.map"
# An unordered link (psoxide-test layout's first link sets PGO_VARIANT without +order) writes
# no ordering file: there is no layout to place.
ifneq (,$(findstring +order,$(PGO_VARIANT)))
	PSOXIDE="$(PSOXIDE)" $(PGO) place "$(PGO_LAYOUT)" "$(ORDER_OUT)/first.map" "$(ORDER_OUT)/first.exe" \
		"$(PSOXIDE)/sdk/psoxide.ld" "$(ORDER_OUT)/voxide.order"
endif

# `make pack PACK_EXE=x PACK_OUT=y.bin` wraps any exe in the game's disc image.
PACK_EXE ?= $(EXE)
PACK_OUT ?= $(DIST)/voxide.bin
# Optional local PS1 system-area source (first 16 sectors: PS logo + license
# screen), e.g. your own PS1 disc image or an extracted 16-sector file. It is
# read at pack time and never committed; empty builds the unlicensed disc.
SYSTEM_AREA ?=
# `--diag` for the gate disc: its executable carries the result receipts (a diagnostic build).
PACK_FLAGS ?=
pack:
	@mkdir -p "$$(dirname "$(PACK_OUT)")"
	cd "$(MKISOPSX)" && cargo run -q --release --locked -- \
		--exe "$(PACK_EXE)" \
		--out "$(PACK_OUT)" \
		--volume VOXIDE \
		--scenes "$(ROOT)/scenes.manifest" \
		--core-image "$(PSOXIDE)/sdk/crates/psx-core/prebuilt/psx-core.bin" \
		$(if $(strip $(SYSTEM_AREA)),--system-area "$(strip $(SYSTEM_AREA))") \
		$(PACK_FLAGS) \
		--world-pack-extra-dir "$(ROOT)/assets/sfx/pak" \
		$(foreach demo,$(sort $(wildcard $(ROOT)/assets/demos/DEMO*.VXD)),--file "$(demo)") \
		$(foreach lay,$(sort $(wildcard $(ROOT)/assets/layouts/LAYOUT*.DAT)),--file "$(lay)") \
		$(foreach xa,$(sort $(wildcard $(ROOT)/assets/music/MUSIC*.XA)),--xa-file "$(xa)")

# The songs: assets/music/tracks.txt lists them (file, pools, loops, credit).
# This cooks them into assets/music/MUSIC<n>.XA and game/src/musicdata.rs, which
# are committed; the WAV masters are not in the repo. MUSIC_SRC is the directory
# holding them, PSX_AUDIO_COOK a built psx-audio-cook (the SDK's host tool,
# crates/psx-audio-cook in the PSoXide editor workspace).
MUSIC_SRC ?=
PSX_AUDIO_COOK ?=
music:
	cd tools/voxide-tools && cargo run -q --release --locked --bin convert-music -- \
		--src "$(MUSIC_SRC)" --cook "$(PSX_AUDIO_COOK)"

# Maintainer check: cook again and fail if the committed files change, i.e.
# prove assets/music and game/src/musicdata.rs are what the pieces cook to.
music-check: music
	@git diff --exit-code -- assets/music game/src/musicdata.rs && echo "music-check: the cook is byte-identical to the committed music"

# Frozen UI layout revisions (`LAYOUT<n>.DAT`) are packed from `LAYOUT<n>.txt`
# by tools/voxide-tools convert-layout; check every committed pair.
layout-check:
	@for src in "$(ROOT)"/assets/layouts/LAYOUT*.txt; do \
		out="$${src%.txt}.DAT"; \
		(cd "$(ROOT)/tools/voxide-tools" && cargo run -q --release --locked --bin convert-layout -- --src "$$src" --out "$$out" --check) || exit 1; \
	done

# The release journey locates its small state block in the exact PS-X EXE
# packed below. This route never installs into the user's game library.
GATE_EXE ?= $(if $(CARGO_TARGET_DIR),$(CARGO_TARGET_DIR)/$(TARGET)/release/voxide.exe,$(EXE))
# The block-lab journeys (tests/blocklab*.toml) boot a lab disc beside it:
#   make gate-disc FEATURES=block-lab GATE_DIR=$PWD/build/gate-blocks GATE_SYMBOLS=$PWD/build/gate-blocks-symbols.txt
GATE_DIR ?= $(ROOT)/build/gate
GATE_SYMBOLS ?= $(ROOT)/build/gate-symbols.txt
# The diagnostic receipts code adds enough text to overflow the image with the
# shipping hot=500 profile; a lower inlining threshold leaves ample RAM and
# changes no simulation behavior the journeys check.
GATE_PGO_VARIANT ?= hot=250
gate-symbols: psoxide
	@mkdir -p "$(ROOT)/build"
	$(PSOXIDE_SIZE) block "$(GATE_EXE)" VOXG:3:92:VOXIDE_GATE_STATE VSET:3:84:VOXIDE_SETTINGS_STATE \
		VMUS:1:64:VOXIDE_MUSIC_STATE > "$(GATE_SYMBOLS)"
	@# The pack and the stack in hand, for the slot journeys. Read from the map of
	@# this very exe (the one that agrees with the blocks above): nothing on the disc.
	@awk 'NR==FNR { want[$$2]=substr($$1,3); n++; next } \
		FNR==1 { hit=0; carry=""; stock="" } \
		{ s=$$NF; sub(/.*::/,"",s); if (NF==5 && (s in want) && $$1==want[s]) hit++ } \
		$$5=="voxide::inv::CARRY" { carry=$$1 } $$5=="voxide::STOCK" { stock=$$1 } \
		hit>=n && carry!="" && stock!="" { print "0x" carry " INV_CARRY"; print "0x" stock " STOCK"; ok=1; exit } \
		END { if (!ok) { print "gate-symbols: no map agrees with this exe" > "/dev/stderr"; exit 1 } }' \
		"$(GATE_SYMBOLS)" $$(ls -t "$(dir $(GATE_EXE))../psoxide-pgo-maps"/*.map) >> "$(GATE_SYMBOLS)"

gate-disc:
	@$(MAKE) --no-print-directory compile PGO_VARIANT="$(GATE_PGO_VARIANT)" FEATURES="$(strip $(FEATURES) receipts)"
	@$(MAKE) --no-print-directory gate-symbols
	@$(MAKE) --no-print-directory pack PACK_FLAGS=--diag PACK_EXE="$(GATE_EXE)" PACK_OUT="$(GATE_DIR)/voxide.bin"

# The three lab discs the other journeys boot: tests/blocklab*.toml (block-lab),
# tests/music-lab.toml (music-lab) and tests/settings-menu-quit-removed.toml
# (save-pull). They are built without the profile (PGO_VARIANT=off: the lab code
# overflows .bss with the profile-ordered layout), are never shipped, and the last
# build leaves the save-pull exe in game/target, so run `make gate-disc` again
# before packing a shipping disc.
gate-labs:
	@$(MAKE) --no-print-directory gate-disc FEATURES=block-lab GATE_PGO_VARIANT=off \
		GATE_DIR="$(ROOT)/build/gate-blocks" GATE_SYMBOLS="$(ROOT)/build/gate-blocks-symbols.txt"
	@$(MAKE) --no-print-directory gate-disc FEATURES=music-lab GATE_PGO_VARIANT=off \
		GATE_DIR="$(ROOT)/build/gate-lab" GATE_SYMBOLS="$(ROOT)/build/gate-lab-symbols.txt"
	@$(MAKE) --no-print-directory gate-disc FEATURES=save-pull GATE_PGO_VARIANT=off \
		GATE_DIR="$(ROOT)/build/gate-pull" GATE_SYMBOLS="$(ROOT)/build/gate-pull-symbols.txt"

# disc always installs into the game library too, so EVERY build (disc, smoke,
# install, default) lands in $(GAMES_DIR) and the latest is always testable there.
disc: compile
	@$(MAKE) --no-print-directory pack PACK_EXE="$(EXE)" PACK_OUT="$(DIST)/voxide.bin"
	@echo "DISC -> $(DIST)/voxide.cue"
	@mkdir -p "$(GAMES_DIR)/$(GAME_NAME)"
	@cp "$(DIST)/voxide.bin" "$(GAMES_DIR)/$(GAME_NAME)/$(GAME_NAME).bin"
	@printf 'FILE "%s.bin" BINARY\n  TRACK 01 MODE2/2352\n    INDEX 01 00:00:00\n' \
		"$(GAME_NAME)" > "$(GAMES_DIR)/$(GAME_NAME)/$(GAME_NAME).cue"
	@echo "INSTALLED -> $(GAMES_DIR)/$(GAME_NAME)/"

install: disc

run: install

# Build with PSoXide guest telemetry and write per-frame profile CSVs.
#
# NOTE the --pad-pulses: telemetry::frame_begin only runs in the GAMEPLAY loop,
# so without pressing START the game sits on the title screen and the profiler
# records ZERO frames (silently -- you get a CSV with only a header). 0x0008 is
# START; the tick is after world gen finishes.
profile:
	@$(MAKE) --no-print-directory compile FEATURES=emulator-telemetry
	@$(MAKE) --no-print-directory pack PACK_EXE="$(EXE)" PACK_OUT="$(DIST)/voxide.bin"
	@mkdir -p "$(CAPTURE_DIR)"
	$(PSOXIDE_LAUNCH) \
		--path "$(DIST)/voxide.cue" \
		--embedded-playtest \
		--steps $(PSOXIDE_PROFILE_STEPS) \
		--pad-pulses '$(PSOXIDE_START_PULSE)' \
		--profile-log "$(CAPTURE_DIR)/voxide-profile.csv" \
		--counter-log "$(CAPTURE_DIR)/voxide-counter.csv" \
		--dump-guest-profile \
		--dump-hw "$(CAPTURE_DIR)/voxide-profile.ppm"
	@echo "PROFILE -> $(CAPTURE_DIR)/voxide-profile.csv (per-frame stage cycles)"
	@cargo run -q --locked --manifest-path tools/voxide-tools/Cargo.toml --bin profile-report -- "$(CAPTURE_DIR)/voxide-profile.csv"

# Host tests. tools/host-tests compiles slices of the game source with rustc (the
# clip adapter against its frozen oracle, the unit conversions, the near-face grid
# steps) and needs the imported SDK. tools/voxide-tools tests the asset converters,
# the benchmark tape generator and the profile report.
host-tests:
	cd tools/host-tests && cargo test
	cd tools/voxide-tools && cargo test

# Regenerating the profile and picking the variant need the emulator:
#   make pgo-collect FRONTEND=/path/to/frontend   (after gameplay code changes or an SDK repin)
#   make pgo-choose  FRONTEND=/path/to/frontend   (then commit the winner as PGO_VARIANT)
# PGO_LAUNCH_ARGS adds frontend arguments (--launch-arg X per word). Both tapes
# press PLAY at the same point; polls 252..1200 are gameplay on both (the
# world load ends near poll 154 and the first ~100 polls stream in chunks).
# The profile trains on the shipping build and the recorded tape alone, so the
# unseen tape (a different walk, on the sticks) stays a holdout for the gate.
TRAIN_TAPE   = $(ROOT)/pgo/train.pxtape
TRAIN_POLLS  = 252..1200
UNSEEN_TAPE  = $(ROOT)/pgo/unseen.pxtape
UNSEEN_POLLS = 252..1200
PGO_LAUNCH_ARGS ?=
PGO_PACK = '$(MAKE) --no-print-directory -C "$(ROOT)" pack PACK_EXE="$$PSOXIDE_PGO_EXE" PACK_OUT="$$PSOXIDE_PGO_DISC"'
pgo-collect: psoxide
	PSOXIDE="$(PSOXIDE)" $(PGO) collect --crate "$(GAME)" --frontend "$(FRONTEND)" \
		--tape "$(TRAIN_TAPE)" --polls $(TRAIN_POLLS) \
		--pack $(PGO_PACK) --launch-arg --embedded-playtest $(PGO_LAUNCH_ARGS) \
		--out "$(PGO_PROFILE)" -- build --release --features training
	@$(MAKE) --no-print-directory compile

# The layout profile an `+order` variant places functions from, collected on
# PGO_BASE_VARIANT with the training tape. Rerun after code, SDK, profile or
# variant changes: apply refuses a stale layout rather than guess. Not in
# PGO_VARIANTS: choose builds with --features lockstep, which a layout taken
# on the shipping build does not bind to, and on the shipping build
# hot=500+order measured the same as hot=500 (2026-09-24, 16/8 trajectory
# samples of unseen/train), while any code change would fail the build until
# the layout was retaken. pgo/voxide.layout is not committed for that reason.
PGO_BASE_VARIANT ?= hot=500
pgo-order: psoxide
	PSOXIDE="$(PSOXIDE)" $(PGO) order --crate "$(GAME)" --frontend "$(FRONTEND)" \
		--tape "$(TRAIN_TAPE)" --polls $(TRAIN_POLLS) \
		--pack $(PGO_PACK) --launch-arg --embedded-playtest $(PGO_LAUNCH_ARGS) \
		--profile "$(PGO_PROFILE)" --variant "$(PGO_BASE_VARIANT)" --out "$(PGO_LAYOUT)" -- $(GAME_CARGO)

# Record the source of a committed profile that has none (once; the README of
# psoxide-pgo, "Edits move the profile"). pgo-collect stamps what it collects.
pgo-stamp: psoxide
	PSOXIDE="$(PSOXIDE)" $(PGO) stamp --crate "$(GAME)" --profile "$(PGO_PROFILE)" -- $(GAME_CARGO)

# Every variant is built with --features lockstep (one sim step per pad poll),
# so all of them reach the same state at every poll: a display hash that
# differs from the `off` row is a miscompile, and ticks over the gameplay
# window compare state for state. The vram hash can differ by which of the two
# framebuffers holds the frame (loading screens flip on wall time). The last
# build is a lockstep exe, so this rebuilds the shipping one at the end.
PGO_VARIANTS = off default hot=500 hot=500+profi accurate+hot=500
PGO_MEASURE  = "$$PSOXIDE_PGO" measure --frontend "$(FRONTEND)" --image "$$PSOXIDE_PGO_IMAGE" \
	--launch-arg --embedded-playtest $(PGO_LAUNCH_ARGS)
# The floor is the free RAM of the shipping variant linked with the arguments below
# (hot=500, --features lockstep: 92,876 B on SDK 9bb3045bd): a variant that
# links under it is refused, not gated. Retake it from the committed build
# (`psoxide-pgo ram MAP`) when the shipped variant or the SDK pin changes.
PGO_RAM_FLOOR ?= 92876
pgo-choose: psoxide
	PSOXIDE="$(PSOXIDE)" $(PGO) choose --crate "$(GAME)" --profile "$(PGO_PROFILE)" \
		$(foreach v,$(PGO_VARIANTS),--variant $(v)) --ram-floor $(PGO_RAM_FLOOR) --pack $(PGO_PACK) \
		--gate '$(PGO_MEASURE) --tape "$(TRAIN_TAPE)" --polls $(TRAIN_POLLS) --name train \
			&& $(PGO_MEASURE) --tape "$(UNSEEN_TAPE)" --polls $(UNSEEN_POLLS) --name unseen' \
		-- build --release --features lockstep
	@$(MAKE) --no-print-directory compile

smoke: disc
	@mkdir -p "$(CAPTURE_DIR)"
	$(PSOXIDE_LAUNCH) \
		--path "$(DIST)/voxide.cue" \
		--embedded-playtest \
		--steps $(PSOXIDE_SMOKE_STEPS) \
		--dump-hw "$(CAPTURE_DIR)/voxide-hw.ppm" \
		--dump-display "$(CAPTURE_DIR)/voxide-display.ppm" \
		--dump-hash
	@echo "SMOKE -> $(CAPTURE_DIR)/voxide-display.ppm"

# clean leaves $(CAPTURE_DIR) alone: captures/ is local run history, not build output.
model-viewer:
	python3 tools/model-viewer/viewer.py

clean:
	rm -rf "$(DIST)" "$(GAME)/target"

# Stage the itch.io payload. CI (deploy.yml) pushes release/ via butler
# whenever it changes on main, versioned from the VERSION file.
release: disc
	@mkdir -p "$(ROOT)/release"
	cp "$(DIST)/voxide.bin" "$(DIST)/voxide.cue" "$(ROOT)/release/"
	@echo "RELEASE -> $(ROOT)/release (commit + push to deploy)"
