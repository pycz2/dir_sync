#!/bin/sh
# Builds an AppImage for 64-bit Linux.
# Usage: packaging/linux.sh
set -eu
cd "$(dirname "$0")/.."

version=$(packaging/version.sh)
dir=dist/AppDir
image="dist/DirSync-$version-linux-x86_64.AppImage"
tools=target/appimage
releases=https://github.com/AppImage

fetch() { # URL FILE SHA256
    [ -f "$2" ] || curl --fail --silent --show-error --location --output "$2" "$1"
    echo "$3  $2" | sha256sum --check --quiet
}

cargo build --release --locked --package dir_sync

mkdir -p "$tools"
fetch "$releases/appimagetool/releases/download/1.9.1/appimagetool-x86_64.AppImage" \
    "$tools/appimagetool" ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0
fetch "$releases/type2-runtime/releases/download/20251108/runtime-x86_64" \
    "$tools/runtime" 2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d
chmod +x "$tools/appimagetool"

rm -rf "$dir" "$image"
mkdir -p "$dir/usr/bin"
cp target/release/dir_sync "$dir/usr/bin/"
cp packaging/dir_sync.desktop "$dir/"
cp crates/app/assets/icon.png "$dir/dir_sync.png"
cp crates/app/assets/icon.png "$dir/.DirIcon"
ln -s usr/bin/dir_sync "$dir/AppRun"

ARCH=x86_64 "$tools/appimagetool" --appimage-extract-and-run --no-appstream \
    --runtime-file "$tools/runtime" "$dir" "$image"
rm -rf "$dir"
echo "$image"
