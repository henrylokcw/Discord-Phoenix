#!/bin/sh
# Installs Discord (Phoenix) from the .dmg as someone would and starts it twice:
# signed out (Discord's login page in the window) and in demo mode.
# Run on a Mac from the repository root, after package.sh.
set -eu

dmg=$(ls dist/DiscordPhoenix-*-macos-universal.dmg | head -n 1)
out=dist/smoke
mount=$(mktemp -d)
mkdir -p "$out"

plutil -lint packaging/macos/Info.plist
hdiutil attach "$dmg" -nobrowse -readonly -mountpoint "$mount" >/dev/null
rm -rf "/Applications/Discord (Phoenix).app"
cp -R "$mount/Discord (Phoenix).app" /Applications/
hdiutil detach "$mount" >/dev/null
codesign --verify --strict --verbose=1 "/Applications/Discord (Phoenix).app"
echo "architectures: $(lipo -archs "/Applications/Discord (Phoenix).app/Contents/MacOS/discord-phoenix")"

system_profiler SPDisplaysDataType | grep -E "Chipset Model|Metal|Resolution" || true

cpu_seconds() {
    ps -o time= -p "$1" | awk -F: '{ s = 0; for (i = 1; i <= NF; i++) s = s * 60 + $i; print s }'
}

start() {
    RUST_LOG="info,rustcord=debug,egui_glow::painter=debug" "/Applications/Discord (Phoenix).app/Contents/MacOS/discord-phoenix" ${2:-} >"$out/$1.log" 2>&1 &
    pid=$!
    sleep 20
    before=$(cpu_seconds "$pid")
    sleep 10
    after=$(cpu_seconds "$pid")
    screencapture -x "$out/$1.png" || echo "no screenshot for $1"
    if ! kill -0 "$pid" 2>/dev/null || grep -q "panicked" "$out/$1.log"; then
        echo "Discord (Phoenix) ($1) quit or panicked:"
        tail -n 60 "$out/$1.log"
        return 1
    fi
    cpu=$(echo "$before $after" | awk '{ printf "%.1f", ($2 - $1) * 10 }')
    ps -o rss= -p "$pid" | awk -v name="$1" -v cpu="$cpu" '{ printf "%s: %d MB resident, %s%% of a core over the last 10 s\n", name, $1 / 1024, cpu }'
    grep -E "opengl (version|renderer)" "$out/$1.log" || true
    kill "$pid"
    wait "$pid" || true
}

start login
start demo --demo
