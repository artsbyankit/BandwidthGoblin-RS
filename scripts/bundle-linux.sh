#!/bin/sh
# Builds target/bandwidthgoblin-<version>-linux-<arch>.tar.gz (and a .deb where dpkg-deb is there): the app, its menu entry and icon,
# laid out so that unpacking it over ~/.local installs it for you alone:
#   tar xzf bandwidthgoblin-*.tar.gz -C ~/.local --strip-components=1
set -eu
cd "$(dirname "$0")/.."
# The font library is looked up when the app runs, so its development package isn't needed.
export RUST_FONTCONFIG_DLOPEN=1
cargo build --release -p bandwidthgoblin
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
name="bandwidthgoblin-$version-linux-$(uname -m)"
dir="target/$name"
rm -rf "$dir"
mkdir -p "$dir/bin" "$dir/share/applications" "$dir/share/icons/hicolor/512x512/apps" "$dir/share/doc/bandwidthgoblin"
# Cargo may be set up to build somewhere other than target/.
cp "${CARGO_TARGET_DIR:-target}/release/bandwidthgoblin" "$dir/bin/bandwidthgoblin"
cp assets/icon/icon.png "$dir/share/icons/hicolor/512x512/apps/bandwidthgoblin.png"
cp LICENSE THIRD-PARTY-LICENSES.txt "$dir/share/doc/bandwidthgoblin/"
cp crates/bg-desktop/fonts/Inter-OFL.txt "$dir/share/doc/bandwidthgoblin/Inter-OFL.txt"
# The file's name is the window's app id: Wayland finds the icon by it.
cat > "$dir/share/applications/bandwidthgoblin.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=BandwidthGoblin
Comment=Download over every network at once
Exec=bandwidthgoblin %u
Icon=bandwidthgoblin
Terminal=false
Categories=Network;FileTransfer;
StartupWMClass=bandwidthgoblin
DESKTOP
tar czf "target/$name.tar.gz" -C target "$name"
echo "Built target/$name.tar.gz"

if command -v dpkg-deb >/dev/null; then
  arch=$(dpkg --print-architecture)
  root="target/deb-root"
  rm -rf "$root"
  mkdir -p "$root/DEBIAN" "$root/usr"
  cp -R "$dir/bin" "$dir/share" "$root/usr/"
  cat > "$root/DEBIAN/control" <<CONTROL
Package: bandwidthgoblin-rust
Version: $version
Architecture: $arch
Maintainer: BandwidthGoblin contributors <noreply@github.com>
Depends: libc6, libgcc-s1
Recommends: libgl1, libegl1, libxkbcommon0, libxkbcommon-x11-0, libwayland-client0, libfontconfig1, xdg-desktop-portal
Section: net
Priority: optional
Description: Download manager that uses every network at once
 Based on Plexo by Anmol Kapil (MIT).
CONTROL
  dpkg-deb --root-owner-group --build "$root" "target/bandwidthgoblin-rust_${version}_$arch.deb"
  echo "Built target/bandwidthgoblin-rust_${version}_$arch.deb"
fi
