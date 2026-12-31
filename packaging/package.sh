#!/usr/bin/env bash
# Assembles a distributable archive from an already built release binary.
#
# Usage: packaging/package.sh <linux|windows|macos> <label>
#
#   <label> goes into the archive name, for example "0.1.0" for a release or
#   "0.1.0-dev.0123456789ab" for a development build.
#
# Expects to be run from the repository root after:
#   cargo build --release --locked
#   cargo about generate ... -o target/THIRD-PARTY-LICENSES.html
#
# Writes the archive and its SHA-256 checksum to dist/.

set -euo pipefail

if [ "$#" -ne 2 ]; then
    echo "usage: $0 <linux|windows|macos> <label>" >&2
    exit 2
fi

platform="$1"
label="$2"
binary="ekagencycling"
release_dir="target/release"
licenses_html="target/THIRD-PARTY-LICENSES.html"
dist="dist"

version="$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)"
if [ -z "$version" ]; then
    echo "could not read the version from Cargo.toml" >&2
    exit 1
fi
if [ ! -f "$licenses_html" ]; then
    echo "missing $licenses_html: run cargo about first" >&2
    exit 1
fi

rm -rf "$dist"
mkdir -p "$dist"

# Copies the documents every distribution must carry (spec 13.4).
copy_documents() {
    cp LICENSE-MIT LICENSE-APACHE README.md docs/CREDITS.md "$licenses_html" "$1/"
}

sha256() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1"
    else
        shasum -a 256 "$1"
    fi
}

case "$platform" in
linux)
    name="$binary-$label-linux-x86_64"
    stage="$dist/$name"
    mkdir -p "$stage"
    cp "$release_dir/$binary" "$stage/"
    cp -R assets "$stage/assets"
    copy_documents "$stage"
    tar -C "$dist" -czf "$dist/$name.tar.gz" "$name"
    rm -rf "$stage"
    archive="$name.tar.gz"
    ;;
windows)
    name="$binary-$label-windows-x86_64"
    stage="$dist/$name"
    mkdir -p "$stage"
    cp "$release_dir/$binary.exe" "$stage/"
    cp -R assets "$stage/assets"
    copy_documents "$stage"
    (cd "$dist" && 7z a -tzip "$name.zip" "$name" >/dev/null)
    rm -rf "$stage"
    archive="$name.zip"
    ;;
macos)
    name="$binary-$label-macos-arm64"
    stage="$dist/$name"
    app="$stage/Ekagen Cycling.app"
    mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
    cp "$release_dir/$binary" "$app/Contents/MacOS/"
    cp -R assets "$app/Contents/Resources/assets"
    sed "s/@VERSION@/$version/g" packaging/macos/Info.plist >"$app/Contents/Info.plist"
    copy_documents "$stage"
    # Apple silicon refuses to run unsigned code. An ad-hoc signature (no
    # developer certificate) is the minimum that lets the app start; it does
    # not satisfy Gatekeeper (spec D-17, 13.4). Sign after the bundle is
    # complete, because the signature covers its contents.
    codesign --force --deep --sign - "$app"
    codesign --verify --deep --strict "$app"
    hdiutil create -quiet -fs HFS+ -volname "Ekagen Cycling" \
        -srcfolder "$stage" "$dist/$name.dmg"
    rm -rf "$stage"
    archive="$name.dmg"
    ;;
*)
    echo "unknown platform: $platform" >&2
    exit 2
    ;;
esac

(cd "$dist" && sha256 "$archive" >"$archive.sha256")
echo "created $dist/$archive"
