#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-only
set -eu

feature=
case ${1:-} in
    --editor|--transport|--mode|--sidechain|--mono|--shell) feature=${1#--}; shift ;;
esac
if [ "$#" -ne 1 ] || [ ! -d "$1" ]; then
    echo 'usage: build-linux.sh [--editor | --transport | --mode | --sidechain | --mono | --shell] <existing empty scratch directory>' >&2
    exit 2
fi

architecture=$(uname -m)
case "$architecture" in x86_64|aarch64) ;; *) exit 2 ;; esac
fixture_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
output_dir=$(CDPATH='' cd -- "$1" && pwd)
if [ -n "$(ls -A "$output_dir")" ]; then
    echo 'the fixture output directory must be empty' >&2
    exit 2
fi
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-1}"
cp -R "$fixture_dir/vst2" "$fixture_dir/vst3" "$output_dir/"
build() {
    manifest=$1
    target=$2
    shift 2
    cargo build --release --offline --locked --manifest-path "$manifest" --target-dir "$target" "$@"
}
if [ "$feature" = shell ]; then
    cp -R "$fixture_dir/vst2-shell" "$output_dir/"
    manifest="$output_dir/vst2-shell/Cargo.toml"
    cargo generate-lockfile --offline --manifest-path "$manifest"
    for variant in shell empty slow; do
        features=
        if [ "$variant" != shell ]; then features=$variant; fi
        build "$manifest" "$output_dir/target" --features "$features"
        library="$output_dir/libndms_fixture_vst2_$variant.so"
        cp "$output_dir/target/release/libndms_fixture_vst2_shell.so" "$library"
        printf '%s\n' "$library"
    done
    exit
fi
for kind in vst2 vst3; do
    cargo generate-lockfile --offline --manifest-path "$output_dir/$kind/Cargo.toml"
done
if [ "$feature" != mode ]; then
    build "$output_dir/vst2/Cargo.toml" "$output_dir/target" --features "$feature"
fi
vst3_feature=$feature
if [ "$feature" = sidechain ] || [ "$feature" = mono ]; then
    vst3_feature="$feature,mode"
fi
build "$output_dir/vst3/Cargo.toml" "$output_dir/target" --features "$vst3_feature"
name="NDMS ゲイン"
if [ "$feature" = transport ]; then
    name="NDMS Transport"
elif [ "$feature" = mode ]; then
    name="NDMS Mode"
fi
gain="$output_dir/$name.vst3"
mkdir -p "$gain/Contents/$architecture-linux"
cp "$output_dir/target/release/libndms_fixture_vst3.so" "$gain/Contents/$architecture-linux/$name.so"
if [ "$feature" = transport ] || [ "$feature" = sidechain ] || [ "$feature" = mono ]; then
    printf '%s\n' "$output_dir/target/release/libndms_fixture_vst2.so" "$gain"
    exit
fi
build "$output_dir/vst3/Cargo.toml" "$output_dir/target" --features "${feature:+$feature,}instrument"
label=Note
if [ "$feature" = mode ]; then label=ModeNote; fi
note="$output_dir/NDMS $label.vst3"
mkdir -p "$note/Contents/$architecture-linux"
cp "$output_dir/target/release/libndms_fixture_vst3.so" "$note/Contents/$architecture-linux/NDMS $label.so"
if [ "$feature" != mode ]; then
    printf '%s\n' "$output_dir/target/release/libndms_fixture_vst2.so"
fi
printf '%s\n' "$gain" "$note"
