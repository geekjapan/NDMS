# SPDX-License-Identifier: AGPL-3.0-only

"""Run the 29-case offline P18 component comparison on native macOS arm64."""

import argparse
from pathlib import Path
import platform
import subprocess

from bench import (
    FIXTURE, HERE, REPO, binary_deps, digest, isolated_env, read_json, run_tool, write_json,
)


def original_modules(library):
    pending = [library.parent / f"libnota_{module}.dylib" for module in ("devices", "dsp")]
    hashes = {}
    while pending:
        path = pending.pop()
        if path.name in hashes:
            continue
        if path.resolve(strict=True).parent != library.parent:
            raise ValueError(f"module {path.name} is outside the capture's build directory")
        subprocess.run(["codesign", "--verify", "--strict", path], check=True)
        if subprocess.check_output(["lipo", "-archs", path], text=True).strip() != "arm64":
            raise ValueError(f"expected a native arm64 module: {path.name}")
        hashes[path.name] = digest(path)
        for entry in binary_deps(path):
            dependency = entry.strip().split(" (", 1)[0]
            if dependency.startswith("@rpath/libnota_") and "/" not in dependency[len("@rpath/"):]:
                pending.append(path.parent / Path(dependency).name)
            elif not dependency.startswith(("/usr/lib/", "/System/Library/")):
                raise ValueError(f"unexpected original dependency: {dependency}")
    return hashes


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("capture", type=Path)
    parser.add_argument("nota_source", type=Path)
    parser.add_argument("work", type=Path, help="existing empty directory outside the checkout")
    args = parser.parse_args()
    work = args.work.resolve(strict=True)
    if not work.is_dir() or any(work.iterdir()) or work.is_relative_to(REPO):
        parser.error("work must be an existing empty directory outside the checkout")
    if (platform.system(), platform.machine()) != ("Darwin", "arm64"):
        parser.error("native macOS arm64 is required")

    fixture = read_json(FIXTURE / "reference.json")
    receipt = read_json(args.capture)
    commit = fixture["original_commit"]
    if receipt["original_commit"] != commit or receipt["audio"] != fixture["audio"]:
        parser.error("capture does not use the pinned original commit and audio format")
    library = Path(receipt["library"]["path"])
    if not library.is_absolute() or digest(library) != receipt["library"]["sha256"]:
        parser.error("captured engine library path or hash differs")
    library = library.resolve(strict=True)
    subprocess.run(["codesign", "--verify", "--strict", library], check=True)

    source = args.nota_source.resolve(strict=True)
    git = ["git", "--no-optional-locks", "-C", source]
    modules = source / "src/native/nota.engine/modules"
    includes = [modules / module / "include" for module in ("devices", "dsp", "math")]
    if subprocess.check_output([*git, "rev-parse", "HEAD"], text=True).strip() != commit:
        parser.error("original headers must be checked out at the pinned commit")
    if subprocess.check_output([*git, "status", "--porcelain", "--untracked-files=all", "--", *includes]):
        parser.error("original headers must match the pinned commit")
    hashes = original_modules(library)

    probe = work / "original-effects"
    run_tool(
        ["xcrun", "clang++", "-std=c++20", "-O3", "-Wall", "-Wextra", "-Werror",
         *(f"-I{path}" for path in includes),
         HERE / "effects.cpp", f"-L{library.parent}", f"-Wl,-rpath,{library.parent}",
         "-lnota_devices", "-lnota_dsp", "-o", probe],
        work / "original-build.log",
    )
    linked = binary_deps(probe)
    if not all(any(f"@rpath/libnota_{name}.dylib (" in entry for entry in linked)
               for name in ("devices", "dsp")):
        raise ValueError("probe must link directly to the captured devices and DSP modules")
    sources = [
        "Cargo.lock",
        "crates/engine/tests/process_benchmark/p18.rs",
        "crates/engine/tests/process_benchmark/p18_component.rs",
        "tools/rt-check/p18_cases.rs",
        "tools/rt-check/effects.cpp",
        "tools/rt-check/effects.py",
    ]
    sources.extend(
        str(path.relative_to(REPO))
        for path in sorted((REPO / "crates/effects/src").rglob("*.rs"))
    )
    write_json(work / "setup.json", {
        "original_commit": commit,
        "capture_sha256": digest(args.capture),
        "library": receipt["library"],
        "modules_sha256": hashes,
        "probe_sha256": digest(probe),
        "source_sha256": {path: digest(REPO / path) for path in sources},
        "rustc": subprocess.check_output(["rustc", "+1.95.0", "--version"], text=True).strip(),
        "capture_audio": receipt["audio"],
        "sample_rate_hz": 48000,
        "warmup_blocks": 512,
        "timed_blocks": 2048,
        "block_frames": 128,
        "pcm_peak_tolerance": 1e-6,
    })

    data = work / "nota-data"
    data.mkdir()
    env = isolated_env()
    env.pop("RUSTFLAGS", None)
    env.pop("CARGO_ENCODED_RUSTFLAGS", None)
    env.update(NOTA_DATA_DIR=str(data), NDMS_P18_COMPONENT_WORK=str(work), CARGO_NET_OFFLINE="true")
    command = [
        "cargo", "+1.95.0", "test", "--release", "--offline", "--locked", "-p", "ndms-engine",
        "--test", "process_benchmark", "p18::component::p18_original_components",
        "--", "--exact", "--ignored", "--nocapture", "--test-threads=1",
    ]
    with (work / "comparison.log").open("xb") as log:
        result = subprocess.run(command, cwd=REPO, env=env, stdout=log, stderr=subprocess.STDOUT)
    print(work / "comparison.log")
    if result.returncode == 0 and not (work / "results.json").is_file():
        raise ValueError("P18 comparison did not run")
    return result.returncode


if __name__ == "__main__":
    raise SystemExit(main())
