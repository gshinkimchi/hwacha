#!/bin/sh
# Build build/Hwacha.app and build/release/Hwacha-VERSION-macos-ARCH.dmg from app/ (pure Rust, one binary).
# ARCH is this Mac's: arm64 on Apple Silicon, x86_64 on Intel.
# Usage: scripts/package-mac.sh [VERSION]
set -eu
ROOT=$(cd "$(dirname "$0")/.." && pwd)
VERSION=${1:-0.10.0}
APP="$ROOT/build/Hwacha.app"
ARCH=$(uname -m)
MACOSX_DEPLOYMENT_TARGET=14.0 cargo build --release --locked --manifest-path "$ROOT/app/Cargo.toml"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources" "$ROOT/build/release"
cp "$ROOT/app/target/release/hwacha" "$APP/Contents/MacOS/hwacha"
cp "$ROOT/packaging/macos/Info.plist" "$APP/Contents/Info.plist"
cp "$ROOT/packaging/macos/IridiumNitro.icns" "$APP/Contents/Resources/"
for key in CFBundleShortVersionString CFBundleVersion; do
  /usr/libexec/PlistBuddy -c "Set :$key ${VERSION%%-*}" "$APP/Contents/Info.plist"
done
codesign --force -s - "$APP"
STAGE=$(mktemp -d)
trap 'rm -rf "$STAGE"' EXIT
ditto "$APP" "$STAGE/Hwacha.app"
ln -s /Applications "$STAGE/Applications"
# explicit size: the -srcfolder estimate came out too small for the x86_64 app on CI (no space left on the volume)
SIZE=$(( $(du -sm "$STAGE" | cut -f1) * 3 / 2 + 20 ))
hdiutil create -ov -format UDZO -volname Hwacha -size "${SIZE}m" -srcfolder "$STAGE" "$ROOT/build/release/Hwacha-$VERSION-macos-$ARCH.dmg"
