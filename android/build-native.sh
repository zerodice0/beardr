#!/usr/bin/env bash
set -euo pipefail
cd -- "$(dirname -- "$0")"
[[ $# -le 1 && ( $# -eq 0 || $1 == --ghostty-only ) ]]
: "${ANDROID_NDK_HOME:?Set ANDROID_NDK_HOME to Android NDK 28.2.13676358}"
zig=${ZIG:-zig}
root="$PWD/build/native"
commit=83fb95624b0439ee660c2679b43b38c8b63769cd
source="$root/ghostty"
mkdir -p "$root"
if [[ ! -e "$source/.git" ]]; then
    git init -q "$source"
fi
if [[ "$(git -C "$source" rev-parse HEAD 2>/dev/null || true)" != "$commit" ]]; then
    git -C "$source" fetch --depth=1 https://github.com/ghostty-org/ghostty.git "$commit"
    git -C "$source" checkout --detach FETCH_HEAD
fi
[[ "$(git -C "$source" rev-parse HEAD)" == "$commit" ]]
git -C "$source" diff --quiet HEAD --
# Android's APK loader needs an unversioned SONAME and filename. Leave the
# fetched checkout clean after applying this one Android packaging change.
vt_build=src/build/GhosttyLibVt.zig
trap 'git -C "$source" restore -- "$vt_build"' EXIT
sed -e '/\.root_module = zig.vt_c,/{n;s/\.version = zig.version,/\.version = if (target.result.abi.isAndroid()) null else zig.version,/;}' \
    "$source/$vt_build" > "$root/GhosttyLibVt.zig"
cp "$root/GhosttyLibVt.zig" "$source/$vt_build"
export ANDROID_NDK_HOME
export BEARDR_NATIVE_DIR="$root"
for abi in arm64-v8a x86_64; do
    case "$abi" in arm64-v8a) arch=aarch64 ;; x86_64) arch=x86_64 ;; esac
    out="$root/jniLibs/$abi"
    mkdir -p "$out"
    if [[ ! -s "$out/libghostty-vt.so" || ! -f "$root/ghostty-$abi-$commit" || "$0" -nt "$root/ghostty-$abi-$commit" ]]; then
        (cd "$source" && "$zig" build -Demit-lib-vt -Dtarget="$arch-linux-android" -Doptimize=ReleaseFast --prefix "$root/zig-$abi")
        # Keep the file at the SONAME on Android; APKs can only ship names ending in .so.
        cp -L "$root/zig-$abi/lib/libghostty-vt.so" "$out/libghostty-vt.so"
        touch "$root/ghostty-$abi-$commit"
    fi
done
if [[ $# -eq 0 ]]; then
    # Cargo's unit separator preserves spaces in checkout and toolchain paths.
    rustflags=(-C link-arg=-Wl,-z,max-page-size=16384)
    for prefix in "${HOME:?}" "${CARGO_HOME:-$HOME/.cargo}" "$PWD"; do
        rustflags+=("--remap-path-prefix=$prefix=/beardr-src")
    done
    export CARGO_ENCODED_RUSTFLAGS
    CARGO_ENCODED_RUSTFLAGS=$(IFS=$'\x1f'; printf '%s' "${rustflags[*]}")
    cargo ndk -t arm64-v8a -t x86_64 -P 26 -o "$root/jniLibs" build --release --locked --manifest-path native/Cargo.toml
fi
