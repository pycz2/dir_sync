#!/bin/sh
# Builds "Dir Sync.app" for Apple and Intel processors and a disk image with it.
# Usage: packaging/macos.sh
set -eu
cd "$(dirname "$0")/.."

version=$(packaging/version.sh)
app="dist/Dir Sync.app"
image="dist/DirSync-$version-macos.dmg"

export MACOSX_DEPLOYMENT_TARGET=11.0
cargo build --release --locked --package dir_sync \
    --target aarch64-apple-darwin --target x86_64-apple-darwin

rm -rf "$app" "$image" dist/image
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" dist/image
lipo -create -output "$app/Contents/MacOS/dir_sync" \
    target/aarch64-apple-darwin/release/dir_sync \
    target/x86_64-apple-darwin/release/dir_sync
cp packaging/icon.icns "$app/Contents/Resources/icon.icns"
sed "s/@VERSION@/$version/" packaging/Info.plist > "$app/Contents/Info.plist"
plutil -lint "$app/Contents/Info.plist"

# This is not a paid signature, but Apple processors refuse programs without any.
codesign --force --sign - "$app"
codesign --verify --strict "$app"

cp -R "$app" dist/image/
ln -s /Applications dist/image/Applications
hdiutil create -quiet -volname "Dir Sync" -srcfolder dist/image -format UDZO "$image"
rm -rf dist/image
echo "$image"
