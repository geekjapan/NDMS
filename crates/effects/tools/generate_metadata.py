#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""Print Rust metadata using a built checkout of the pinned Nota reference.

Pass the pristine Nota source directory and its CMake build directory.
Redirect stdout to crates/effects/src/metadata_data.rs.
"""

import csv
import io
import json
import math
import pathlib
import subprocess
import sys
import tempfile

REVISION = "ea4778c2d0b1048340542d955fdaec28642636e7"
PROBE = r"""
#include "nota/devices/DeviceIds.h"
#include "nota/devices/Register.h"
#include "nota/dsp/Device.h"
#include "nota/dsp/DeviceRegistry.h"
#include <iomanip>
#include <iostream>
#include <locale>

int main() {
    std::cout.imbue(std::locale::classic());
    std::cout << std::setprecision(9);
    nota::devices::registerBuiltinDevices();
    for (int kind = 0; !nota::devices::audioEffectSlug(kind).empty(); ++kind) {
        auto device = nota::dsp::DeviceRegistry::createAudioEffect(kind);
        if (!device) return 2;
        std::cout << kind << '\t' << nota::devices::audioEffectSlug(kind) << '\t'
                  << device->acceptsSidechain() << '\t' << device->paramCount() << '\n';
        for (int index = 0; index < device->paramCount(); ++index) {
            std::cout << std::quoted(device->paramName(index), '"', '"') << '\t'
                      << device->paramMin(index) << '\t' << device->paramMax(index) << '\t'
                      << device->getParam(index) << '\t' << device->paramFlags(index) << '\n';
        }
    }
}
"""


def literal(value):
    if not math.isfinite(float(value)):
        raise ValueError(f"native value is not finite: {value}")
    return value if "." in value or "e" in value else value + ".0"


def read_reference(source, build):
    revision = subprocess.check_output(
        ["git", "-C", source, "rev-parse", "HEAD"], text=True
    ).strip()
    if revision != REVISION:
        raise ValueError(f"expected Nota {REVISION}, got {revision}")
    subprocess.run(
        ["git", "-C", source, "diff", "--quiet", REVISION, "--", "src/native/nota.engine"],
        check=True,
    )
    modules = source / "src/native/nota.engine/modules"
    includes = [f"-I{path}" for path in sorted(modules.glob("*/include"))]
    with tempfile.TemporaryDirectory(prefix="ndms-effect-metadata-") as tmp:
        cpp = pathlib.Path(tmp) / "metadata.cpp"
        cpp.write_text(PROBE)
        probe = cpp.with_suffix("")
        subprocess.run(
            [
                "c++", "-std=c++20", *includes, f"-L{build}", f"-Wl,-rpath,{build}",
                cpp, "-lnota_devices", "-lnota_dsp", "-o", probe,
            ],
            check=True,
        )
        return subprocess.check_output([probe], encoding="utf-8")


def main():
    source, build = map(lambda arg: pathlib.Path(arg).resolve(), sys.argv[1:])
    rows = iter(csv.reader(io.StringIO(read_reference(source, build)), delimiter="\t"))
    print("// SPDX-License-Identifier: AGPL-3.0-only")
    print("// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.")
    print(f"// Generated from Nota {REVISION} by tools/generate_metadata.py.")
    print()
    print("use super::{DeviceInfo, parameter};")
    print()
    print("#[rustfmt::skip]")
    print("#[allow(clippy::excessive_precision)]")
    print("pub(super) const DEVICES: [DeviceInfo; 31] = [")
    for expected in range(31):
        kind, slug, sidechain, count = next(rows)
        if int(kind) != expected:
            raise ValueError(f"unexpected device ordinal: {kind}")
        print(f"    // {slug}")
        capability = {"0": "false", "1": "true"}[sidechain]
        print(f"    DeviceInfo {{ accepts_sidechain: {capability}, parameters: &[")
        for _ in range(int(count)):
            name, minimum, maximum, default, flags = next(rows)
            values = ", ".join(map(literal, (minimum, maximum, default)))
            print(f"        parameter({json.dumps(name, ensure_ascii=False)}, {values}, {int(flags)}),")
        print("    ] },")
    if next(rows, None) is not None:
        raise ValueError("unexpected additional device metadata")
    print("];")


if __name__ == "__main__":
    main()
