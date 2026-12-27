#!/usr/bin/env bash
# Build the VoXide PS1 disc, optionally with the PS logo / license screen from
# your own PS1 disc injected as the disc's system area (first 16 sectors).
#
# The system-area data is extracted into build/system-area.bin (gitignored) and
# only goes into the locally built disc. Nothing from it is committed.

set -euo pipefail

INVOKE_DIR=$PWD
ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
cd "$ROOT"

usage() {
    cat <<'EOF'
Usage: ./build.sh [options] [make arguments...]

Builds the PS1 disc with `make disc` and installs it into
~/Downloads/ps1 games/<GAME_NAME>/.

Options:
  -l, --logo PATH       Use the PS logo / license screen from PATH. PATH may be
                        a raw .bin or cooked .iso PS1 disc image, a .cue file
                        (its first track's image is used), or an already
                        extracted 16-sector system-area file.
  -g, --game-name NAME  Install under NAME in the game library (default: VoXide).
  -h, --help            Show this help.

Any other arguments are passed to make, e.g. GAMES_DIR=/somewhere or
PGO_VARIANT=off. If no --logo is given, the disc is built without a system area.

Examples:
  ./build.sh
  ./build.sh --logo ~/rips/MyOldGame.cue --game-name VoXide-logo
EOF
}

die() {
    echo "build.sh: $*" >&2
    exit 1
}

abs_path() {
    if command -v realpath >/dev/null 2>&1; then
        realpath -- "$1"
    else
        case "$1" in
            /*) printf '%s\n' "$1" ;;
            *) printf '%s/%s\n' "$INVOKE_DIR" "$1" ;;
        esac
    fi
}

logo=
game_name=
make_args=()

while [ "$#" -gt 0 ]; do
    case "$1" in
        -h|--help)
            usage
            exit 0
            ;;
        -l|--logo|--system-area)
            [ "$#" -ge 2 ] || die "$1 needs a path"
            logo=$2
            shift 2
            ;;
        --logo=*|--system-area=*)
            logo=${1#*=}
            shift
            ;;
        -g|--game-name)
            [ "$#" -ge 2 ] || die "$1 needs a name"
            game_name=$2
            shift 2
            ;;
        --game-name=*)
            game_name=${1#*=}
            shift
            ;;
        --)
            shift
            make_args+=("$@")
            break
            ;;
        -*)
            die "unknown option: $1"
            ;;
        *)
            make_args+=("$1")
            shift
            ;;
    esac
done

# Use the toolchain NOTES.md points at when it is present; otherwise keep the
# caller's Rust setup.
TOOLCHAIN=${VOXIDE_TOOLCHAIN:-"$HOME/.cache/voxide-toolchain"}
if [ -d "$TOOLCHAIN/rustup" ]; then
    export RUSTUP_HOME="$TOOLCHAIN/rustup"
    export CARGO_HOME="$TOOLCHAIN/cargo"
    export PATH="$TOOLCHAIN/cargo/bin:$PATH"
fi

area=
if [ -n "$logo" ]; then
    logo=$(abs_path "$logo")
    [ -f "$logo" ] || die "logo source not found: $logo"

    case "${logo,,}" in
        *.cue)
            cue_dir=$(dirname "$logo")
            track=$(awk '
                /^[[:space:]]*FILE[[:space:]]+/ {
                    line = $0
                    sub(/^[[:space:]]*FILE[[:space:]]+/, "", line)
                    if (substr(line, 1, 1) == "\"") {
                        line = substr(line, 2)
                        sub(/".*/, "", line)
                    } else {
                        sub(/[[:space:]].*/, "", line)
                    }
                    print line
                    exit
                }
            ' "$logo")
            [ -n "$track" ] || die "no FILE line found in $logo"
            case "$track" in
                /*) logo=$track ;;
                *) logo="$cue_dir/$track" ;;
            esac
            [ -f "$logo" ] || die "CUE track image not found: $logo"
            ;;
    esac

    size=$(wc -c < "$logo")
    raw=0
    if [ "$size" -ge $((16 * 2352)) ]; then
        read -r -a hdr < <(od -An -v -tu1 -N12 "$logo")
        if [ "${#hdr[@]}" -eq 12 ] && [ "${hdr[0]}" -eq 0 ] && [ "${hdr[11]}" -eq 0 ]; then
            raw=1
            for i in 1 2 3 4 5 6 7 8 9 10; do
                [ "${hdr[$i]}" -eq 255 ] || raw=0
            done
        fi
    fi

    if [ "$raw" -eq 1 ]; then
        area="$ROOT/build/system-area.bin"
        mkdir -p "$ROOT/build"
        : > "$area"
        for i in $(seq 0 15); do
            dd if="$logo" bs=2352 skip="$i" count=1 iflag=fullblock status=none \
                | dd bs=1 skip=24 count=2048 status=none >> "$area"
        done
    elif [ "$size" -ge $((16 * 2048)) ]; then
        area="$ROOT/build/system-area.bin"
        mkdir -p "$ROOT/build"
        dd if="$logo" bs=2048 count=16 status=none > "$area"
    else
        die "logo source is too small (need 16 raw sectors or 16 cooked sectors): $logo"
    fi

    [ "$(wc -c < "$area")" -eq $((16 * 2048)) ] \
        || die "failed to extract 16 sectors from $logo"
    echo "SYSTEM AREA -> $area (from $logo)"
fi

targets=(disc)
if [ -n "$game_name" ]; then
    targets+=("GAME_NAME=$game_name")
fi
if [ -n "$area" ]; then
    targets+=("SYSTEM_AREA=$area")
fi

exec make "${targets[@]}" "${make_args[@]}"
