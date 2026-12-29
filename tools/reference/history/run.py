#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only

"""Author synthetic v38 and v39 bundles and compare NDMS Save As with the pinned writer."""

import argparse
import json
import math
import os
from pathlib import Path
import platform
import shutil
import struct
import subprocess

from build import HISTORICAL, PINNED, build_references, git, sha256


FRAMES = 8192
RATE = 48000
TRACK_NAME = "Synthetic audio edited in Rust"


def require(condition, message):
    if not condition:
        raise ValueError(message)


def sample_input(path):
    values = [0.0] * (2048 * 2)
    values[2 * 257], values[2 * 513 + 1] = 0.5, -0.5
    pcm = struct.pack(f"<{len(values)}f", *values)
    fmt = struct.pack("<HHIIHH", 3, 2, RATE, RATE * 8, 8, 32)
    body = b"WAVEfmt " + struct.pack("<I", len(fmt)) + fmt + b"data" + struct.pack("<I", len(pcm)) + pcm
    path.write_bytes(b"RIFF" + struct.pack("<I", len(body)) + body)


def snapshot(directory):
    return {str(path.relative_to(directory)): sha256(path)
            for path in sorted(directory.rglob("*")) if path.is_file()}


def manifest(bundle):
    return json.loads((bundle / "project.json").read_text())


def assets(bundle, version, volume):
    source = manifest(bundle)
    uid = source.get("uid")
    require(source.get("formatVersion") == version and isinstance(uid, str) and uid,
            f"Unexpected version or missing UID: {bundle.name}")
    tracks = source.get("tracks", [])
    require(len(tracks) == 1 and tracks[0].get("volume") == volume,
            f"Expected one audio track and its exact saved gain: {bundle.name}")
    clips = tracks[0].get("audioClips", [])
    require([clip.get("startBeat") for clip in clips] == [0.0, 0.25],
            f"Unexpected clip placement: {bundle.name}")
    refs = {clip.get("sample") for clip in clips}
    require(len(refs) == 1, f"Audio placements do not share a bundle asset: {bundle.name}")
    ref, = refs
    require(isinstance(ref, str) and not Path(ref).is_absolute(), f"Nonlocal audio reference: {bundle.name}")
    asset = (bundle / ref).resolve(strict=True)
    require(asset.is_relative_to(bundle.resolve()) and asset.is_file(), f"Outside audio reference: {bundle.name}")
    return {"uid": uid, "sample": ref, "sample_sha256": sha256(asset)}


def pcm(path):
    data = path.read_bytes()
    require(len(data) == FRAMES * 2 * 4, f"Unexpected frame count: {path.name}")
    values = struct.unpack(f"<{FRAMES * 2}f", data)
    require(all(math.isfinite(value) for value in values), f"Nonfinite PCM: {path.name}")
    return data, values


def same_pcm(left, right):
    raw_left, samples_left = pcm(left)
    raw_right, samples_right = pcm(right)
    if raw_left != raw_right:
        delta = max(abs(a - b) for a, b in zip(samples_left, samples_right, strict=True))
        raise ValueError(f"PCM bytes differ between {left.name} and {right.name}. Max sample error {delta}")


def expected_gain(before, after):
    _, original = pcm(before)
    _, edited = pcm(after)
    difference = max(abs(before * 1.5 - after) for before, after in zip(original, edited, strict=True))
    require(max(map(abs, original)) > 0 and difference < 1e-7,
            f"Unexpected gain ratio or silent input: {after.name}, max sample error {difference}")
    return difference


def execute(out, environment, label, command):
    data = out / f"data-{label}"
    data.mkdir()
    env = {**environment, "NOTA_DATA_DIR": str(data)}
    log = out / f"{label}.log"
    with log.open("x") as handle:
        process = subprocess.run(command, cwd=out, env=env, stdout=handle, stderr=subprocess.STDOUT,
                                 timeout=60, check=False)
    text = log.read_text()
    if process.returncode:
        raise ValueError(f"{label} exited {process.returncode}. See {log}")
    return text


def verify(out, env, writer, probes, cli, wave):
    prefix = f"v{writer}"
    original = out / f"{prefix} native source.nota"
    renamed = out / f"{prefix} NDMS 音声 copy.nota"
    edited = out / f"{prefix} NDMS edited gain.nota"
    rendered = {name: out / f"{prefix}-{name}.f32le" for name in
                ("author", "original-pinned", "copy-pinned", "copy-rust", "edited-pinned", "edited-rust")}

    def native(label, version, *args):
        execute(out, env, prefix + "-" + label, ["dotnet", probes[version], *args])

    def rust(label, *args):
        return execute(out, env, prefix + "-" + label, [cli, *args])

    native("author", writer, "author", str(writer), wave, original, rendered["author"])
    before = snapshot(original)
    source = assets(original, writer, 0.5)
    inspect = json.loads(rust("inspect-original", "inspect", original))
    require(inspect["original_version"] == writer and inspect["format_version"] == 39 and inspect["warnings"] == [],
            f"Unexpected NDMS migration result: {prefix}")
    native("original-pinned", 39, "render", original, rendered["original-pinned"], "0.5")

    rust("save-name", "save-as", original, renamed, "--name", TRACK_NAME)
    require(manifest(renamed)["tracks"][0]["name"] == TRACK_NAME, "NDMS did not persist the explicit rename")
    native("copy-pinned", 39, "render", renamed, rendered["copy-pinned"], "0.5")
    rust("copy-rust", "render", renamed, rendered["copy-rust"], "--rate", str(RATE), "--frames", str(FRAMES),
         "--block-size", "128", "--format", "f32le")

    rust("save-gain", "save-as", original, edited, "--volume", "0.75")
    native("edited-pinned", 39, "render", edited, rendered["edited-pinned"], "0.75")
    rust("edited-rust", "render", edited, rendered["edited-rust"], "--rate", str(RATE), "--frames", str(FRAMES),
         "--block-size", "128", "--format", "f32le")

    copy = assets(renamed, 39, 0.5)
    gain = assets(edited, 39, 0.75)
    require(before == snapshot(original), f"Original bundle changed: {original.name}")
    require(source["uid"] == copy["uid"] == gain["uid"], f"Project UID changed: {prefix}")
    require(sha256(wave) == source["sample_sha256"] == copy["sample_sha256"] == gain["sample_sha256"],
            f"The saved WAV is no longer byte-identical: {prefix}")
    for left, right in (("author", "original-pinned"), ("original-pinned", "copy-pinned"),
                        ("copy-pinned", "copy-rust"), ("edited-pinned", "edited-rust")):
        same_pcm(rendered[left], rendered[right])
    print(f"PASS v{writer} writer → NDMS → pinned ProjectStore; {FRAMES} bit-identical stereo frames", flush=True)
    return {"source": source, "rename": copy, "gain": gain, "original_sha256": before,
            "original_unchanged": True, "version_written_by_nota": writer, "version_written_by_ndms": 39,
            "gain_max_abs_error": expected_gain(rendered["original-pinned"], rendered["edited-pinned"]),
            "pcm_sha256": {name: sha256(path) for name, path in rendered.items()}}


def verify_branches(out, env, probe, cli, source, reference_pcm):
    out.mkdir()
    sidecar = "history-probe.json"
    volumes = {"A": 0.5, "B": 0.75, "C": 0.25, "D": 1.0}
    expected = {}

    def native(label, *args):
        return execute(out, env, label, ["dotnet", probe, *args])

    def rust(label, *args):
        return execute(out, env, label, [cli, *args])

    def save(label, parent):
        bundle = out / f"{label}.nota"
        (parent / sidecar).write_text(json.dumps({"branch": label}) + "\n")
        rust(f"save-{label}", "save-as", parent, bundle, "--volume", str(volumes[label]),
             "--version-note", label)
        state = json.loads(rust(f"list-{label}", "history", bundle))
        node = state["versions"][-1]
        require(node["note"] == label and state["head"] == node["id"], f"Missing version {label}")
        expected[label] = node["id"]
        return bundle

    def graph(state, head, parents):
        require(state["head"] == expected[head], f"Wrong HEAD for {head}")
        ids = [(node["id"], node["note"], node.get("parent")) for node in state["versions"]]
        require(ids == [(expected[child], child, expected.get(parent)) for child, parent in parents],
                f"Wrong history parents for {head}: {ids}")

    def render(label, bundle, native_pcm):
        rust_pcm = out / f"rust-{label}.f32le"
        rust(f"render-{label}", "render", bundle, rust_pcm, "--rate", str(RATE),
             "--frames", str(FRAMES), "--block-size", "128", "--format", "f32le")
        same_pcm(native_pcm, rust_pcm)
        _, baseline = pcm(reference_pcm)
        _, restored = pcm(native_pcm)
        ratio = volumes[label] / volumes["A"]
        require(max(abs(a * ratio - b) for a, b in zip(baseline, restored, strict=True)) < 1e-7,
                f"Wrong gain or sample alignment after checkout of {label}")
        return sha256(native_pcm)

    def restored(label, bundle, saved):
        require((bundle / sidecar).read_bytes() == (saved / sidecar).read_bytes()
                == (json.dumps({"branch": label}) + "\n").encode(), f"Wrong sidecar for {label}")
        require((bundle / "project.json").read_bytes() == (saved / "project.json").read_bytes(),
                f"Wrong project manifest for {label}")
        require(not (bundle / "working-only.json").exists(), f"Stale sidecar after checkout of {label}")
        expected_asset = assets(saved, 39, volumes[label])
        require(assets(bundle, 39, volumes[label]) == expected_asset, f"Wrong asset or UID for {label}")
        require(expected_asset["sample_sha256"] == assets(source, 39, 0.5)["sample_sha256"],
                f"Synthetic sample bytes changed for {label}")
        return {**expected_asset, "manifest_sha256": sha256(bundle / "project.json"),
                "sidecar_sha256": sha256(bundle / sidecar)}

    seed = out / "seed.nota"
    shutil.copytree(source, seed)
    a = save("A", seed)
    b_base = out / "b-base.nota"
    shutil.copytree(a, b_base)
    b = save("B", b_base)
    c_base = out / "c-base.nota"
    rust("branch-from-A", "checkout", b, expected["A"], c_base)
    c = save("C", c_base)
    c_before = snapshot(c)
    parents = [("A", None), ("B", "A"), ("C", "A")]

    listed = out / "listed.nota"
    shutil.copytree(c, listed)
    listed_state = json.loads(native("nota-list", "history-read", listed))
    graph(listed_state, "C", parents)
    require(all(node["canOpen"] and node["projectFormat"] == 39 and node["changes"] is not None
                for node in listed_state["versions"]), "Nota could not read all history objects")
    listed_after = snapshot(listed)
    list_changed_files = sorted(name for name in c_before.keys() | listed_after.keys()
                                if c_before.get(name) != listed_after.get(name))
    require(set(list_changed_files) <= {".history/versions.json"}, "Nota listing changed bundle content")

    pcm_hashes = {}
    restored_assets = {}
    for label, saved in (("B", b), ("C", c)):
        bundle = out / f"nota-checkout-{label}.nota"
        shutil.copytree(c, bundle)
        if label == "C":
            native("nota-start-C-from-A", "history-checkout", bundle, expected["A"], out / "nota-A.f32le", "0.5")
        (bundle / "working-only.json").write_text("{}\n")
        native_pcm = out / f"nota-{label}.f32le"
        native(f"nota-checkout-{label}", "history-checkout", bundle, expected[label], native_pcm, str(volumes[label]))
        graph(json.loads(native(f"nota-list-{label}", "history-read", bundle)), label, parents)
        restored_assets[label] = restored(label, bundle, saved)
        pcm_hashes[label] = render(label, bundle, native_pcm)

    nota_branch = out / "nota-branch.nota"
    shutil.copytree(out / "nota-checkout-B.nota", nota_branch)
    (nota_branch / sidecar).write_text(json.dumps({"branch": "D"}) + "\n")
    native("nota-commit-D", "history-commit", nota_branch, "D", str(volumes["D"]))
    d = out / "D.nota"
    shutil.copytree(nota_branch, d)
    d_graph = json.loads(native("nota-list-D", "history-read", d))
    expected["D"] = d_graph["head"]
    parents.append(("D", "B"))
    graph(d_graph, "D", parents)
    native("nota-switch-off-D", "history-checkout", nota_branch, expected["C"],
           out / "nota-reverse-source.f32le", str(volumes["C"]))
    graph(json.loads(rust("rust-list-nota-D", "history", nota_branch)), "C", parents)
    reverse_before = snapshot(nota_branch)
    reverse = out / "rust-checkout-D.nota"
    rust("rust-checkout-D", "checkout", nota_branch, expected["D"], reverse)
    graph(json.loads(rust("rust-list-D", "history", reverse)), "D", parents)
    restored_assets["D"] = restored("D", reverse, d)
    d_pcm = out / "nota-D.f32le"
    native("nota-render-D", "render", d, d_pcm, str(volumes["D"]))
    pcm_hashes["D"] = render("D", reverse, d_pcm)

    require(c_before == snapshot(c) and reverse_before == snapshot(nota_branch),
            "History source was modified during cross-client checkout")
    print(f"PASS NDMS A → B, A → C checked out in Nota, Nota B → D checked out in NDMS; "
          f"{FRAMES} bit-identical stereo frames per checkout", flush=True)
    return {"versions": expected, "parents": dict(parents), "nota_list_head": expected["C"],
            "nota_list_changed_files": list_changed_files, "inputs_unchanged": True,
            "assets": restored_assets, "pcm_sha256": pcm_hashes}


def run(args):
    require(platform.system() == "Darwin" and platform.machine() == "arm64", "macOS arm64 is required")
    for tool in ("git", "cmake", "dotnet", "lipo", "xcrun"):
        require(shutil.which(tool) is not None, f"Required tool: {tool}")
    require(1 <= args.jobs <= 16, "Use 1 to 16 build jobs")
    require(args.output.is_dir() and not args.output.is_symlink() and not any(args.output.iterdir()),
            "Output must be an existing empty directory, not a symlink")
    out = args.output.resolve()
    require(all(not out.is_relative_to(repo.resolve()) for repo in
                (args.historical_source, args.pinned_source, args.ndms_source)),
            "Output must be outside the source checkouts")
    ndms_commit = git(args.ndms_source, "rev-parse", "--verify", "--end-of-options",
                      f"{args.ndms_ref}^{{commit}}").decode().strip()
    cli = args.rust_cli.resolve(strict=True)
    cli_sha = sha256(cli)
    # The successful mkdir also claims the empty output against a concurrent runner.
    build = out / "work"
    build.mkdir(mode=0o700)
    home = build / "home"
    temp = build / "tmp"
    home.mkdir()
    temp.mkdir()
    env = {**os.environ, "HOME": str(home), "TMPDIR": str(temp),
           "DOTNET_CLI_HOME": str(build / "dotnet-home"), "DOTNET_CLI_TELEMETRY_OPTOUT": "1",
           "DOTNET_NOLOGO": "1", "DOTNET_GENERATE_ASPNET_CERTIFICATE": "false", "NUGET_PACKAGES": str(build / "packages"),
           "NUGET_HTTP_CACHE_PATH": str(build / "nuget-http"), "CMAKE_BUILD_PARALLEL_LEVEL": str(args.jobs)}
    env.pop("CPM_SOURCE_CACHE", None)
    executors, references = build_references(args, build, env)
    cli_version = execute(out, env, "ndms-version", [cli, "--version"]).strip()
    wave = out / "synthetic-impulses.wav"
    sample_input(wave)
    results = {f"v{version}": verify(out, env, version, executors, cli, wave) for version in (38, 39)}
    history = verify_branches(out / "branch-history", env, executors[39], cli,
                              out / "v39 native source.nota", out / "v39-original-pinned.f32le")
    require(cli_sha == sha256(cli), "NDMS CLI binary changed during the probe")
    require(git(args.historical_source, "rev-parse", "HEAD").decode().strip() == HISTORICAL
            and git(args.pinned_source, "rev-parse", "HEAD").decode().strip() == PINNED,
            "A reference checkout changed revision during the probe")
    receipt = out / "result.json"
    receipt.write_text(json.dumps({"status": "PASS", "references": references,
                                   "ndms_source_commit_declared_by_caller": ndms_commit,
                                   "ndms_cli_sha256": cli_sha, "ndms_cli_version": cli_version,
                                   "synthetic_wav_sha256": sha256(wave), "sample_rate": RATE,
                                   "stereo_frames": FRAMES, "results": results, "branch_history": history}, indent=2) + "\n")
    return receipt


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ("historical-source", "pinned-source", "ndms-source", "rust-cli", "output"):
        parser.add_argument(f"--{option}", type=Path, required=True)
    parser.add_argument("--ndms-ref", required=True, help="Caller-declared source revision used to build the CLI")
    parser.add_argument("--native-cache", type=Path, help="Optional trusted native build cache, copied before use")
    parser.add_argument("--nuget-cache", type=Path, help="Optional pre-restored NuGet package directory, copied before use")
    parser.add_argument("--jobs", type=int, default=4)
    args = parser.parse_args()
    for option in ("historical_source", "pinned_source", "ndms_source", "native_cache", "nuget_cache"):
        if (path := getattr(args, option)) is not None:
            setattr(args, option, path.resolve())
    try:
        print(run(args))
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        parser.exit(1, f"Historical reference probe: {error}\n")


if __name__ == "__main__":
    main()
