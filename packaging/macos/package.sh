#!/bin/bash
# Make ROMFetcher.app from a release build and put it in a zip.
#
#   packaging/macos/package.sh <target> <version> <out dir>
#
# When SIGN_IDENTITY and NOTARY_PROFILE are set, the script also signs the
# app with the hardened runtime, notarizes it, staples the ticket and checks
# the result as Gatekeeper does.
set -euo pipefail
target="$1"
version="$2"
out="$3"
case "$target" in
  aarch64-apple-darwin) arch=arm64 ;;
  x86_64-apple-darwin) arch=x64 ;;
  *) echo "unknown target $target" >&2; exit 1 ;;
esac
id=com.apotenza.romfetcher
bin="target/$target/release"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
app="$work/ROMFetcher.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$out"
cp "$bin/romfetcher" "$bin/romfetcher-cli" "$app/Contents/MacOS/"
sed "s/@VERSION@/$version/g" packaging/macos/Info.plist > "$app/Contents/Info.plist"
plutil -lint "$app/Contents/Info.plist"

# The icon, from the 1024 px PNG.
set="$work/icon.iconset"
mkdir "$set"
for size in 16 32 128 256 512; do
  sips -z "$size" "$size" assets/icon.png --out "$set/icon_${size}x${size}.png" > /dev/null
  double=$((size * 2))
  sips -z "$double" "$double" assets/icon.png --out "$set/icon_${size}x${size}@2x.png" > /dev/null
done
iconutil -c icns "$set" -o "$app/Contents/Resources/icon.icns"

# macOS 26 shrinks an icon.icns onto a grey tile. It fills its icon shape only
# from a compiled Icon Composer icon (Assets.car, CFBundleIconName "Icon").
# Earlier macOS versions use icon.icns. actool comes with Xcode 26.
if ! xcrun --find actool > /dev/null 2>&1; then
  echo "actool not found: install Xcode 26 or later" >&2
  exit 1
fi
cp -R packaging/macos/ROMFetcher.icon "$work/Icon.icon"
mkdir "$work/icon-catalog"
xcrun actool "$work/Icon.icon" --compile "$work/icon-catalog" \
  --output-format human-readable-text \
  --output-partial-info-plist "$work/icon-partial.plist" \
  --app-icon Icon --include-all-app-icons --target-device mac \
  --minimum-deployment-target 26.0 --platform macosx > /dev/null
if ! grep -q "<key>CFBundleIconName</key>" "$work/icon-partial.plist"; then
  echo "actool did not compile the app icon" >&2
  exit 1
fi
cp "$work/icon-catalog/Assets.car" "$app/Contents/Resources/Assets.car"

if [[ -n "${SIGN_IDENTITY:-}" ]]; then
  : "${NOTARY_PROFILE:?NOTARY_PROFILE must be set with SIGN_IDENTITY}"
  entitlements="$work/plain.entitlements"
  cat > "$entitlements" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict/>
</plist>
PLIST
  sign() {
    codesign --force --options runtime --timestamp --sign "$SIGN_IDENTITY" \
      --identifier "$1" --entitlements "$entitlements" "$2"
  }
  # Embedded code first, then the bundle (which signs the main program).
  sign "$id.cli" "$app/Contents/MacOS/romfetcher-cli"
  sign "$id" "$app"

  ditto -c -k --keepParent "$app" "$work/notary.zip"
  xcrun notarytool submit "$work/notary.zip" --keychain-profile "$NOTARY_PROFILE" \
    --wait --output-format json > "$work/notary.json" || true
  cat "$work/notary.json"
  if ! grep -q '"status" *: *"Accepted"' "$work/notary.json"; then
    submission="$(sed -n 's/.*"id" *: *"\([^"]*\)".*/\1/p' "$work/notary.json" | head -1)"
    if [[ -n "$submission" ]]; then
      xcrun notarytool log "$submission" --keychain-profile "$NOTARY_PROFILE" || true
    fi
    echo "notarization was not accepted" >&2
    exit 1
  fi
  xcrun stapler staple "$app"
  codesign --verify --deep --strict --verbose=2 \
    -R "=identifier \"$id\" and anchor apple generic and certificate leaf[subject.OU] = \"${APPLE_TEAM_ID:?}\"" "$app"
  spctl --assess --type execute --verbose=2 "$app"
  xcrun stapler validate "$app"
fi

ditto -c -k --keepParent "$app" "$out/ROMFetcher-$version-macos-$arch.zip"
