#!/bin/sh
# Builds target/BandwidthGoblin Rust.app, a double-clickable macOS app. With `--dmg` also a disk
# image to hand out. TARGET=aarch64-apple-darwin builds for Apple silicon, x86_64-apple-darwin for
# Intel; without it, for this Mac.
# Not signed with a paid certificate: macOS asks before the first start on other Macs.
set -eu
cd "$(dirname "$0")/.."
target=${TARGET:-$(rustc -vV | sed -n 's/^host: //p')}
cargo build --release -p bandwidthgoblin ${TARGET:+--target "$TARGET"}
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
app="target/BandwidthGoblin Rust.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
# Cargo may be set up to build somewhere other than target/.
cp "${CARGO_TARGET_DIR:-target}/${TARGET:+$TARGET/}release/bandwidthgoblin" "$app/Contents/MacOS/BandwidthGoblin"
cp assets/icon/icon.icns "$app/Contents/Resources/icon.icns"
# The licence of the font inside the app has to travel with it.
cp crates/bg-desktop/fonts/Inter-OFL.txt "$app/Contents/Resources/Inter-OFL.txt"
cp LICENSE THIRD-PARTY-LICENSES.txt "$app/Contents/Resources/"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>BandwidthGoblin Rust</string>
  <key>CFBundleDisplayName</key><string>BandwidthGoblin Rust</string>
  <key>CFBundleIdentifier</key><string>app.bandwidthgoblin.rust</string>
  <key>CFBundleExecutable</key><string>BandwidthGoblin</string>
  <key>CFBundleIconFile</key><string>icon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
# Apple silicon only starts apps with a signature; this one names nobody.
codesign --force --sign - "$app"
echo "Built $app"

if [ "${1:-}" = "--dmg" ]; then
  case $target in aarch64*) arch=apple-silicon ;; *) arch=intel ;; esac
  dmg="target/BandwidthGoblin-Rust-$version-mac-$arch.dmg"
  room=$(mktemp -d)
  cp -R "$app" "$room/"
  ln -s /Applications "$room/Applications"
  rm -f "$dmg"
  hdiutil create -quiet -volname "BandwidthGoblin Rust" -srcfolder "$room" -format UDZO "$dmg"
  rm -rf "$room"
  echo "Built $dmg"
fi
