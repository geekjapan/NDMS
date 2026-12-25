#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-only
set -eu

if [ "$#" -ne 1 ] || [ ! -d "$1" ]; then
    echo "usage: build-macos.sh <existing scratch directory>" >&2
    exit 2
fi

fixture_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
output_dir=$(CDPATH= cd -- "$1" && pwd)
export CARGO_BUILD_JOBS=2
cargo build --release --manifest-path "$fixture_dir/vst2/Cargo.toml" --target-dir "$output_dir/vst2"
cargo build --release --manifest-path "$fixture_dir/vst3/Cargo.toml" --target-dir "$output_dir/vst3"

bundle="$output_dir/NDMS ゲイン.vst3"
mkdir "$bundle"
mkdir -p "$bundle/Contents/MacOS"
cp "$fixture_dir/vst3/Info.plist" "$bundle/Contents/Info.plist"
cp "$output_dir/vst3/release/libndms_fixture_vst3.dylib" "$bundle/Contents/MacOS/NDMSGain"

printf '%s\n' "$output_dir/vst2/release/libndms_fixture_vst2.dylib" "$bundle"
