#!/usr/bin/env bash
# SA Co-op one-shot installer (Linux + Steam).
#
#   ./install.sh                 install deps, downgrade the game, build, install mod
#   ./install.sh --game DIR      use a specific GTA San Andreas folder
#   ./install.sh --skip-deps     don't touch system packages
#   ./install.sh --skip-downgrade
#
# What it does:
#   1. Installs a C compiler + mingw (32-bit Windows cross compiler) + Rust.
#   2. Finds the Steam copy of GTA San Andreas.
#   3. Downgrades Steam "NewSteam R2" (global or German) to v1.0 US using the
#      gtasa-open-downgrader patch set: archive SHA-256 pinned, every output
#      file MD5-checked before anything is replaced, originals kept in
#      <game>/backups/. Steam "Verify integrity of game files" undoes it.
#   4. Builds SA Co-op and copies the client DLL + injector into <game>/sa-coop/.
set -euo pipefail
cd "$(dirname "$(readlink -f "$0")")"
ROOT=$(pwd)

PATCH_URL="https://files.xxanqw.me/s/ARC9NX3rm5"
PATCH_SHA256="bb974902ba4c8e188c38e25009112299b52ef63df5493c41ab6592971947e243"
CACHE="${XDG_CACHE_HOME:-$HOME/.cache}/sa-coop"

GAME=""
SKIP_DEPS=0
SKIP_DOWNGRADE=0
while [ $# -gt 0 ]; do
    case "$1" in
        --game) GAME="$2"; shift 2 ;;
        --skip-deps) SKIP_DEPS=1; shift ;;
        --skip-downgrade) SKIP_DOWNGRADE=1; shift ;;
        -h|--help) sed -n 2,18p "$0"; exit 0 ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
done

say()  { printf '\n\033[1;36m==> %s\033[0m\n' "$*"; }
warn() { printf '\033[1;33m!! %s\033[0m\n' "$*"; }
die()  { printf '\033[1;31mxx %s\033[0m\n' "$*" >&2; exit 1; }

# ---------------------------------------------------------------- 1. deps
if [ "$SKIP_DEPS" = 0 ]; then
    say "Installing build tools (compiler, mingw, Rust)"
    if ! command -v cc >/dev/null || ! command -v i686-w64-mingw32-gcc >/dev/null; then
        if command -v apt-get >/dev/null; then
            sudo apt-get update
            sudo apt-get install -y build-essential gcc-mingw-w64-i686 curl python3 pkg-config
        elif command -v dnf >/dev/null; then
            sudo dnf install -y gcc gcc-c++ make mingw32-gcc mingw32-winpthreads-static curl python3
        elif command -v pacman >/dev/null; then
            sudo pacman -S --needed --noconfirm base-devel mingw-w64-gcc curl python
        elif command -v zypper >/dev/null; then
            sudo zypper install -y gcc gcc-c++ make cross-i686-w64-mingw32-gcc curl python3
        else
            die "unknown package manager: install a C compiler and i686-w64-mingw32-gcc manually"
        fi
    else
        echo "compiler and mingw already installed"
    fi
    if ! command -v cargo >/dev/null && [ ! -x "$HOME/.cargo/bin/cargo" ]; then
        curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
    fi
fi
# shellcheck disable=SC1091
[ -f "$HOME/.cargo/env" ] && . "$HOME/.cargo/env"
command -v cargo >/dev/null || die "cargo not found (install Rust from https://rustup.rs)"
command -v python3 >/dev/null || die "python3 not found"

# ---------------------------------------------------------------- 2. game
say "Looking for GTA San Andreas"
if [ -z "$GAME" ]; then
    for lib in "$HOME/.steam/steam" "$HOME/.steam/debian-installation" "$HOME/.local/share/Steam" \
               "$HOME/.var/app/com.valvesoftware.Steam/.local/share/Steam"; do
        # Also look in extra Steam library folders listed in libraryfolders.vdf.
        for root in "$lib" $(grep -o '"path"[[:space:]]*"[^"]*"' "$lib/steamapps/libraryfolders.vdf" 2>/dev/null | sed 's/.*"\([^"]*\)"$/\1/'); do
            cand="$root/steamapps/common/Grand Theft Auto San Andreas"
            if [ -f "$cand/data/peds.ide" ]; then GAME="$cand"; break 2; fi
        done
    done
fi
[ -n "$GAME" ] && [ -f "$GAME/data/peds.ide" ] || die "game not found. Pass --game \"/path/to/Grand Theft Auto San Andreas\""
echo "game: $GAME"

exe_md5() { [ -f "$1" ] && md5sum "$1" | cut -d' ' -f1 || echo none; }
case "$(exe_md5 "$GAME/gta_sa.exe")" in
    170b3a9108687b26da2d8901c6948a18|2b5066bd4097ac2944ce6a9cf8fe5677) ALREADY=1 ;;
    *) ALREADY=0 ;;
esac

# ------------------------------------------------------------ 3. downgrade
if [ "$SKIP_DOWNGRADE" = 1 ]; then
    warn "skipping downgrade"
elif [ "$ALREADY" = 1 ] && [ -d "$GAME/backups" ]; then
    echo "already downgraded to v1.0 US"
else
    case "$(exe_md5 "$GAME/gta-sa.exe")" in
        5bfd4dd83989a8264de4b8e771f237fd|d9cb35c898d3298ca904a63e10ee18d7|d9cb35c898d3298ca904a63e10ee18d9) ;;
        170b3a9108687b26da2d8901c6948a18) ;;  # partially done earlier: patcher skips finished files
        *) die "gta-sa.exe is not a supported Steam version (NewSteam R2). In Steam: Properties → Installed Files → Verify, then retry." ;;
    esac
    pgrep -fi 'gta[-_]sa.exe' >/dev/null && die "close GTA San Andreas first"

    say "Downloading downgrade patches (~840 MB, cached in $CACHE)"
    mkdir -p "$CACHE"
    ZIP="$CACHE/Patches_v2.1.zip"
    if [ ! -f "$ZIP" ] || [ "$(sha256sum "$ZIP" | cut -d' ' -f1)" != "$PATCH_SHA256" ]; then
        curl -fL --progress-bar -o "$ZIP.part" "$PATCH_URL"
        mv "$ZIP.part" "$ZIP"
    fi
    [ "$(sha256sum "$ZIP" | cut -d' ' -f1)" = "$PATCH_SHA256" ] || { rm -f "$ZIP"; die "patch archive checksum mismatch"; }
    echo "patch archive verified (SHA-256)"

    say "Downgrading to v1.0 US (takes a few minutes; originals go to backups/)"
    python3 -I -u "$ROOT/tools/downgrade.py" "$ZIP" "$GAME" --apply
fi

# --------------------------------------------------------------- 4. build
say "Building SA Co-op"
"$ROOT/build.sh"

say "Installing mod files into the game folder"
mkdir -p "$GAME/sa-coop"
cp "$ROOT/dist/sa_coop_client.dll" "$ROOT/dist/sa-coop-injector.exe" "$GAME/sa-coop/"

# Desktop launcher entry.
APPS="$HOME/.local/share/applications"
ICONS="$HOME/.local/share/icons/hicolor/256x256/apps"
mkdir -p "$APPS" "$ICONS"
cp "$ROOT/crates/launcher/assets/icon.png" "$ICONS/sa-coop.png"
cat > "$APPS/sa-coop.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=SA Co-op
Comment=GTA San Andreas co-op launcher
Exec=$ROOT/dist/sa-coop
Path=$ROOT/dist
Icon=$ICONS/sa-coop.png
StartupWMClass=sa-coop
Terminal=false
Categories=Game;
EOF

say "Done"
echo "Run:  $ROOT/dist/sa-coop   (or 'SA Co-op' in your app menu)"
echo "NOTE: saves made with the Steam version crash v1.0. Start a New Game (new saves work fine)."
echo "Undo the downgrade any time with Steam → Properties → Installed Files → Verify integrity."
