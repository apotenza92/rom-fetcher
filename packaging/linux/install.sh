#!/bin/sh
# Install ROMFetcher for the current user: the programs go to ~/.local/bin,
# the bundled libraries go to ~/.local/lib/romfetcher, and the menu entry and
# the icon go to ~/.local/share.
set -eu
here="$(cd "$(dirname "$0")" && pwd)"
bin="$HOME/.local/bin"
apps="$HOME/.local/share/applications"
icons="$HOME/.local/share/icons/hicolor/256x256/apps"
libs="$HOME/.local/lib/romfetcher"
mkdir -p "$bin" "$apps" "$icons" "$libs"
install -m 755 "$here/romfetcher" "$here/romfetcher-cli" "$bin/"
install -m 644 "$here"/lib/*.so.* "$libs/"
install -m 644 "$here/romfetcher.png" "$icons/romfetcher.png"
sed "s|^Exec=.*|Exec=$bin/romfetcher|" "$here/romfetcher.desktop" > "$apps/romfetcher.desktop"
command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$apps" || true
echo "ROMFetcher is installed. Open it from the application menu, or run $bin/romfetcher."
