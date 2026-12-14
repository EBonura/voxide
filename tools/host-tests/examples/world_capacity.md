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
