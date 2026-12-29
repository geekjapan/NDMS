#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-only
set -eu

if [ "$#" -lt 1 ] || [ "$#" -gt 2 ] || [ ! -d "$1" ] ||
    { [ "$#" -eq 2 ] && [ "$2" != "--instrument" ] && [ "$2" != "--editor" ] &&
        [ "$2" != "--vst2-instrument" ] && [ "$2" != "--au-instrument" ] && [ "$2" != "--au-editor" ] &&
        [ "$2" != "--vst2-editor" ] && [ "$2" != "--transport" ] &&
        [ "$2" != "--mode" ] && [ "$2" != "--mode-instrument" ]; }; then
    echo "usage: build-macos.sh <existing scratch directory> [--instrument | --vst2-instrument | --au-instrument | --au-editor | --editor | --vst2-editor | --transport | --mode | --mode-instrument]" >&2
    exit 2
fi

fixture_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
output_dir=$(CDPATH= cd -- "$1" && pwd)
export CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-2}
if [ "${2:-}" = "--au-instrument" ] || [ "${2:-}" = "--au-editor" ]; then
    bundle="$output_dir/NDMS Note.component"
    if [ "$2" = "--au-editor" ]; then
        bundle="$output_dir/NDMS Editor.component"
        set -- -DNDMS_COCOA_FIXTURE -framework AppKit "$fixture_dir/au/editor.m"
    else
        set --
    fi
    mkdir -p "$bundle/Contents/MacOS"
    cp "$fixture_dir/au/Info.plist" "$bundle/Contents/Info.plist"
    clang -bundle -O2 -framework AudioToolbox -framework CoreFoundation \
        "$fixture_dir/au/note.c" "$@" -o "$bundle/Contents/MacOS/NDMSNote"
    printf '%s\n' "$bundle"
    exit
fi
if [ "$#" -eq 2 ] && [ "$2" = "--vst2-editor" ]; then
    target="$output_dir/vst2-editor"
    for feature in editor invalid-editor; do
        cargo build --release --manifest-path "$fixture_dir/vst2/Cargo.toml" \
            --features "$feature" --target-dir "$target"
        artifact="$output_dir/ndms_fixture_vst2_$feature.dylib"
        cp "$target/release/libndms_fixture_vst2.dylib" "$artifact"
        printf '%s\n' "$artifact"
    done
    exit
fi
if [ "$#" -eq 2 ]; then
    features=instrument
    label=Note
    if [ "$2" = "--editor" ]; then
        features=instrument,editor
        label=Editor
    elif [ "$2" = "--mode" ]; then
        features=mode
        label=Mode
    elif [ "$2" = "--mode-instrument" ]; then
        features=instrument,mode
        label=ModeNote
    elif [ "$2" = "--transport" ] || [ "$2" = "--vst2-instrument" ]; then
        if [ "$2" = "--transport" ]; then
            features=transport
            label=Transport
        fi
        target="$output_dir/vst2-$label"
        cargo build --release --manifest-path "$fixture_dir/vst2/Cargo.toml" \
            --features "$features" --target-dir "$target"
        printf '%s\n' "$target/release/libndms_fixture_vst2.dylib"
        if [ "$2" = "--vst2-instrument" ]; then exit; fi
    fi
    target="$output_dir/vst3-$label"
    cargo build --release --manifest-path "$fixture_dir/vst3/Cargo.toml" \
        --features "$features" --target-dir "$target"
    bundle="$output_dir/NDMS $label.vst3"
    mkdir "$bundle"
    mkdir -p "$bundle/Contents/MacOS"
    sed "s/vst3.gain/vst3.$label/; s/NDMS Gain Fixture/NDMS $label Fixture/" \
        "$fixture_dir/vst3/Info.plist" > "$bundle/Contents/Info.plist"
    cp "$target/release/libndms_fixture_vst3.dylib" \
        "$bundle/Contents/MacOS/NDMSGain"
    printf '%s\n' "$bundle"
    exit
fi
cargo build --release --manifest-path "$fixture_dir/vst2/Cargo.toml" --target-dir "$output_dir/vst2"
cargo build --release --manifest-path "$fixture_dir/vst3/Cargo.toml" --target-dir "$output_dir/vst3"

bundle="$output_dir/NDMS ゲイン.vst3"
mkdir "$bundle"
mkdir -p "$bundle/Contents/MacOS"
cp "$fixture_dir/vst3/Info.plist" "$bundle/Contents/Info.plist"
cp "$output_dir/vst3/release/libndms_fixture_vst3.dylib" "$bundle/Contents/MacOS/NDMSGain"

printf '%s\n' "$output_dir/vst2/release/libndms_fixture_vst2.dylib" "$bundle"
