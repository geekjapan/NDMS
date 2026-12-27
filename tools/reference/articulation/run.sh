#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-only
set -eu

if [ "$#" -ne 1 ]; then
    printf 'Usage: %s /path/to/pinned-nota\n' "$0" >&2
    exit 2
fi

probe_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd -P)
nota=$(CDPATH= cd -- "$1" && pwd -P)
pin=ea4778c2d0b1048340542d955fdaec28642636e7
native=src/native/nota.engine
if [ "$(git -C "$nota" rev-parse HEAD)" != "$pin" ] ||
    ! git -C "$nota" diff --quiet --no-ext-diff "$pin" -- "$native" ||
    [ -n "$(git -C "$nota" ls-files --others -- "$native")" ]; then
    printf 'Expected unmodified Nota native source at %s\n' "$pin" >&2
    exit 1
fi

scratch=$(mktemp -d "${TMPDIR:-/tmp}/nota-articulation.XXXXXXXX")
trap 'rm -rf -- "$scratch"' EXIT
modules=$nota/$native/modules
engine=$modules/engine/src
set -- "-I$engine"
for path in "$modules"/*/include; do
    set -- "$@" "-I$path"
done

"${CXX:-clang++}" -std=c++20 -O2 "$@" "$probe_dir/probe.cpp" \
    "$engine/model/ArticulationSchedule.cpp" "$engine/model/ArticulationTable.cpp" \
    "$modules/dsp/src/Instrument.cpp" "$modules/dsp/src/rt/SilenceGate.cpp" -o "$scratch/probe"
"$scratch/probe" > "$scratch/reference.txt"
diff -u "$probe_dir/nota-ea4778c2.txt" "$scratch/reference.txt"
cd "$probe_dir/../../.."
cargo +1.95.0 test --offline --locked -p ndms-engine --lib \
    hosted_arrangement_matches_pinned_nota_articulation_trace
