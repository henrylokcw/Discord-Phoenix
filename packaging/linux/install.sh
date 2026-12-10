#!/bin/sh
# Installs Discord (Phoenix) for the current user (no root needed): binary in
# ~/.local/bin, plus desktop entry, icon, and discord:// URI handler.
# Run again to update; `./install.sh --uninstall` removes it.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
bin="${XDG_BIN_HOME:-$HOME/.local/bin}"
data="${XDG_DATA_HOME:-$HOME/.local/share}"
icon="$data/icons/hicolor/256x256/apps/discord-phoenix.png"
entry="$data/applications/discord-phoenix.desktop"

if [ "${1:-}" = "--uninstall" ]; then
    rm -f "$bin/discord-phoenix" "$entry" "$icon"
    command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database -q "$(dirname "$entry")" || true
    echo "Discord (Phoenix) is uninstalled. Your settings and login stay in ~/.config/DiscordPhoenix,"
    echo "~/.cache/DiscordPhoenix and your keyring until you delete them."
    exit 0
fi

mkdir -p "$bin" "$(dirname "$icon")" "$(dirname "$entry")"
install -m 755 "$here/discord-phoenix" "$bin/discord-phoenix"
install -m 644 "$here/discord-phoenix.png" "$icon"
sed "s|^Exec=.*|Exec=\"$bin/discord-phoenix\" %u|" "$here/discord-phoenix.desktop" > "$entry"
chmod 644 "$entry"
command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database -q "$(dirname "$entry")" || true
command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -q -t -f "$data/icons/hicolor" || true
command -v xdg-mime >/dev/null 2>&1 && xdg-mime default discord-phoenix.desktop x-scheme-handler/discord || true

echo "Discord (Phoenix) is installed: find it in your app menu, or run $bin/discord-phoenix"
