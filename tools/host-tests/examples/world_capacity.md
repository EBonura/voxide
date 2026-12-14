# Three-block world save on a virtual card

From the VoXide root, use the diagnostic journey to seed a normal crater save.
The example copies the v13 world into memory and fills the remaining edit
capacity using the guest edit codec. The 16 chests have distinct inventories.
Each of the eight furnaces is one tick short of smelting its last ore.
Containers and edits span the three dimensions.

Use a fresh output directory for each run. Supply the shipping CUE for the
second run. The example refuses to overwrite a card image.

```sh
set -eu
out=$(mktemp -d)
examples=tools/host-tests/examples
cargo build --locked --manifest-path tools/host-tests/Cargo.toml --example world_capacity
tool=tools/host-tests/target/debug/examples/world_capacity
awk -v root="$PWD" '
    /^(symbols|disc) = / { sub(/build\//, root "/build/") }
    { print }
    /^name = / { print "card_observe = true" }
' tests/save-repin.toml > "$out/source.toml"
psoxide-gate run "$out/source.toml" --no-hw --hardware real --jobs 1 \
    --golden-dir "$PWD/tests/golden/voxide" --out "$out/source"
"$tool" expand "$out/source/voxide/cards/card-step-070.mcd" "$out/large.mcd"
hash=$(shasum -a 256 "$out/large.mcd" | cut -d' ' -f1)
sed "s/@CARD_SHA256@/$hash/" "$examples/world_capacity.toml.in" > "$out/full.toml"
psoxide-gate run "$out/full.toml" --no-hw --hardware real --jobs 1 \
    --disc "$PWD/build/ship/voxide.cue" --out "$out/roundtrip"
"$tool" check "$out/large.mcd" "$out/roundtrip/voxide-restore/cards/card-step-011.mcd"
```

The checker follows the active SDK file chain for slot B. It checks the
save counter, player, inventory, seed, respawn, equipment, each chest,
each furnace result and remaining fuel, and every cell by position. It
allows chunk ordering, time and weather to change. The visible load and
reboot checks alone cannot establish that all records survived. This
exercise tests serialization at capacity, not in-game container placement.

## Free space boundary

The SDK writes a fresh chain before retiring the previous one. A three-block
world needs three free blocks even when replacing a save. The following
commands continue the example above. They reserve the rest of the virtual
card with distinct one-block files. Use one case per run.

```sh
scenario=exact # or short (two free), full (none free)
dir="$out/$scenario"
mkdir "$dir"
"$tool" "$scenario" "$out/large.mcd" "$dir/large.mcd"
hash=$(shasum -a 256 "$dir/large.mcd" | cut -d' ' -f1)
awk -v sha="$hash" -v scenario="$scenario" '
    { sub(/@CARD_SHA256@/, sha) }
    scenario != "exact" && /^kind = "card_writes"/ {
        print "kind = \"card_unchanged\""
        getline
        next
    }
    { print }
' "$examples/world_capacity.toml.in" > "$dir/pressure.toml"
psoxide-gate run "$dir/pressure.toml" --no-hw --hardware real --jobs 1 \
    --disc "$PWD/build/ship/voxide.cue" --out "$dir/report"
"$tool" check "$dir/large.mcd" "$dir/report/voxide-restore/cards/card-step-011.mcd"
```

Inspect the rewritten checkpoint. The exact case should show SAVED and
the checker verifies the active B save, retirement of A, the original
free-block count and all nine unrelated files. Both refusal cases should
show MEMORY CARD FULL. An unchanged image alone could also mean the player
missed the save button. Check the message and the rebooted world as well.
