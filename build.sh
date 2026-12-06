#!/usr/bin/env bash
# Builds everything into ./dist:
#   dist/sa-coop              launcher GUI (Linux)
#   dist/sa-coop-server       headless dedicated server (Linux)
#   dist/sa_coop_client.dll   in-game client (Windows x86, injected into gta_sa.exe)
#   dist/sa-coop-injector.exe starts the game with the DLL (run via Proton on Linux)
set -euo pipefail
cd "$(dirname "$0")"

need() { command -v "$1" >/dev/null || { echo "missing '$1': $2" >&2; exit 1; }; }
need cargo "install Rust from https://rustup.rs"
need cc "sudo apt install build-essential"
need i686-w64-mingw32-gcc "sudo apt install gcc-mingw-w64-i686"
rustup target list --installed | grep -q i686-pc-windows-gnu || rustup target add i686-pc-windows-gnu

cargo build --release -p server -p launcher
cargo build --release -p client-hook -p injector --target i686-pc-windows-gnu

mkdir -p dist
# Copy then rename, so running binaries (server, launcher) can be replaced.
for f in target/release/sa-coop target/release/sa-coop-server \
         target/i686-pc-windows-gnu/release/sa_coop_client.dll target/i686-pc-windows-gnu/release/sa-coop-injector.exe; do
    b=$(basename "$f")
    cp "$f" "dist/.$b.new" && mv -f "dist/.$b.new" "dist/$b"
done
echo "Built into $(pwd)/dist. Run ./dist/sa-coop"
