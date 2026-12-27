#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-only
set -eu

feature=
case ${1:-} in
    --editor|--transport) feature=${1#--}; shift ;;
esac
if [ "$#" -ne 1 ] || [ ! -d "$1" ]; then
    echo 'usage: build-linux.sh [--editor | --transport] <existing empty scratch directory>' >&2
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
for kind in vst2 vst3; do
    cargo generate-lockfile --offline --manifest-path "$output_dir/$kind/Cargo.toml"
done
build "$output_dir/vst2/Cargo.toml" "$output_dir/target" --features "$feature"
build "$output_dir/vst3/Cargo.toml" "$output_dir/target" --features "$feature"
name="NDMS ゲイン"
if [ "$feature" = transport ]; then
    name="NDMS Transport"
fi
gain="$output_dir/$name.vst3"
mkdir -p "$gain/Contents/$architecture-linux"
cp "$output_dir/target/release/libndms_fixture_vst3.so" "$gain/Contents/$architecture-linux/$name.so"
if [ "$feature" = transport ]; then
    printf '%s\n' "$output_dir/target/release/libndms_fixture_vst2.so" "$gain"
    exit
fi
build "$output_dir/vst3/Cargo.toml" "$output_dir/target" --features "${feature:+editor,}instrument"
note="$output_dir/NDMS Note.vst3"
mkdir -p "$note/Contents/$architecture-linux"
cp "$output_dir/target/release/libndms_fixture_vst3.so" "$note/Contents/$architecture-linux/NDMS Note.so"
printf '%s\n' "$output_dir/target/release/libndms_fixture_vst2.so" "$gain" "$note"
