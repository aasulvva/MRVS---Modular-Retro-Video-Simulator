#!/usr/bin/env bash
# Builds the Linux release artifacts into OUT_DIR:
#   mrvs-<version>-linux-x86_64.tar.gz  mrvs and mrvs-gui for a system FFmpeg 8.x (none bundled)
#   MRVS-<version>-x86_64.AppImage       the same with the BtbN GPL FFmpeg bundled; it opens the
#                                        GUI, `MRVS-….AppImage mrvs ARGS…` runs the CLI
#
# Usage: packaging/package-linux.sh OUT_DIR
# Needs: FFMPEG_DIR (an extracted BtbN linux64 gpl-shared build, which the build links against),
# FFMPEG_RELEASE and FFMPEG_BUILD (its release tag and build name), all set by
# .github/actions/install-ffmpeg; cargo, cargo-about, python3, curl.
# Build tools are cached in target/dist/tools; the build itself goes to target/dist (its own
# RUSTFLAGS would otherwise rebuild target/release).
set -euo pipefail

out_dir=${1:?usage: packaging/package-linux.sh OUT_DIR}
: "${FFMPEG_DIR:?set FFMPEG_DIR to the BtbN FFmpeg build}"
: "${FFMPEG_RELEASE:?set FFMPEG_RELEASE (BtbN release tag)}"
: "${FFMPEG_BUILD:?set FFMPEG_BUILD (BtbN build name)}"

# Pinned AppImage tooling: appimagetool 1.9.1 and the static type2 runtime (no libfuse2 needed).
APPIMAGETOOL_URL=https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-x86_64.AppImage
APPIMAGETOOL_SHA256=ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0
RUNTIME_URL=https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64
RUNTIME_SHA256=2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d

root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"
mkdir -p "$out_dir"
out_dir=$(cd "$out_dir" && pwd)
target=$root/target/dist
work=$target/stage
tools=$target/tools
rm -rf "$work"
mkdir -p "$work" "$tools"

version=$(cargo metadata --no-deps --format-version 1 --locked |
    python3 -I -c 'import json, sys; print(next(p["version"] for p in json.load(sys.stdin)["packages"] if p["name"] == "mrvs-cli"))')
echo "MRVS $version"

fetch() { # URL SHA256 FILE
    if [ ! -f "$3" ] || ! echo "$2  $3" | sha256sum -c --status; then
        curl -fsSL -o "$3" "$1"
        echo "$2  $3" | sha256sum -c --quiet
    fi
}
fetch "$APPIMAGETOOL_URL" "$APPIMAGETOOL_SHA256" "$tools/appimagetool"
fetch "$RUNTIME_URL" "$RUNTIME_SHA256" "$tools/runtime-x86_64"
chmod +x "$tools/appimagetool"

# Look for FFmpeg in ../lib beside the binary first: the AppImage's usr/lib. DT_RPATH (not
# RUNPATH) so it also applies to the FFmpeg libraries' own dependencies on each other. The tarball
# has no lib/, so its binaries use the system's FFmpeg.
RUSTFLAGS='-C link-arg=-Wl,-rpath,$ORIGIN/../lib -C link-arg=-Wl,--disable-new-dtags' \
    cargo build --release --locked --target-dir "$target" -p mrvs-cli -p mrvs-gui

cargo about generate --workspace --locked -c about.toml packaging/about.hbs \
    -o "$work/THIRD-PARTY-LICENSES.html"
python3 -I packaging/ffmpeg_notice.py --none "$work/FFMPEG-none.md"
python3 -I packaging/ffmpeg_notice.py --ffmpeg-dir "$FFMPEG_DIR" --release "$FFMPEG_RELEASE" \
    --build "$FFMPEG_BUILD" "$work/FFMPEG.md"

docs() { # DIR FFMPEG_NOTICE
    mkdir -p "$1"
    cp LICENSE README.md "$work/THIRD-PARTY-LICENSES.html" "$1/"
    cp "$2" "$1/FFMPEG.md"
    cp -r examples "$1/examples"
}

# Plain tarball.
name=mrvs-$version-linux-x86_64
tree=$work/$name
mkdir -p "$tree/bin"
install -m755 "$target/release/mrvs" "$target/release/mrvs-gui" "$tree/bin/"
docs "$tree" "$work/FFMPEG-none.md"
tar -C "$work" -czf "$out_dir/$name.tar.gz" "$name"

# AppImage.
app=$work/AppDir
mkdir -p "$app/usr/bin" "$app/usr/lib" "$app/usr/share/applications" \
    "$app/usr/share/icons/hicolor/256x256/apps"
install -m755 "$target/release/mrvs" "$target/release/mrvs-gui" "$app/usr/bin/"
cp -a "$FFMPEG_DIR"/lib/*.so.* "$app/usr/lib/"
docs "$app/usr/share/doc/mrvs" "$work/FFMPEG.md"
cp "$FFMPEG_DIR/LICENSE.txt" "$app/usr/share/doc/mrvs/FFMPEG-LICENSE.txt"
install -m755 packaging/linux/AppRun "$app/AppRun"
cp packaging/linux/mrvs-gui.desktop "$app/"
cp packaging/linux/mrvs-gui.desktop "$app/usr/share/applications/"
cp packaging/icons/mrvs.png "$app/mrvs-gui.png"
cp packaging/icons/mrvs.png "$app/usr/share/icons/hicolor/256x256/apps/mrvs-gui.png"
ln -s mrvs-gui.png "$app/.DirIcon"
APPIMAGE_EXTRACT_AND_RUN=1 ARCH=x86_64 "$tools/appimagetool" --no-appstream \
    --runtime-file "$tools/runtime-x86_64" "$app" "$out_dir/MRVS-$version-x86_64.AppImage"

ls -l "$out_dir"
