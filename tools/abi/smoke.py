# SPDX-License-Identifier: AGPL-3.0-only

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys

HERE = Path(__file__).resolve().parent
REPO = HERE.parent.parent
HEADER = "src/native/nota.engine/modules/c_abi/include/nota/nota_engine.h"
COMMIT = "ea4778c2d0b1048340542d955fdaec28642636e7"


def sha256(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def checked_process(command, log, env, *, timeout=None):
    with log.open("wb") as stream:
        subprocess.run(
            command, env=env, stdout=stream, stderr=subprocess.STDOUT, check=True, timeout=timeout
        )


def dotnet_host(env):
    runtimes = subprocess.check_output(
        ["dotnet", "--list-runtimes"], env=env, text=True
    )
    for runtime in runtimes.splitlines():
        match = re.fullmatch(r"Microsoft\.NETCore\.App 10\S* \[(.+)\]", runtime)
        if match:
            host = Path(match[1]).parents[1] / "dotnet"
            if host.is_file():
                return host
    raise ValueError("Could not locate the native .NET 10 host for dyld tracing.")


def compile_c(source, binary, out, library, env, *, timeout=None):
    checked_process(
        [
            "clang",
            "-std=c11",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-I",
            out / "include",
            source,
            library,
            *(("-lm", "-ldl") if sys.platform == "linux" else ()),
            f"-Wl,-rpath,{library.parent}",
            "-o",
            binary,
        ],
        out / f"{binary.name}-build.log",
        env,
        timeout=timeout,
    )


def verify_loader(log, library):
    lines = log.read_text(errors="replace").splitlines()
    loaded = [
        line.partition("> ")[2]
        for line in lines
        if line.startswith("dyld[") and "libnota_engine.dylib" in line
    ]
    if not loaded or any(not Path(path).samefile(library) for path in loaded):
        raise ValueError(f"Could not verify the loaded Nota library from {log}")
    return sorted(set(loaded))


def run(source, library, managed, out):
    if not out.is_dir() or any(out.iterdir()):
        raise ValueError("Expected an existing empty output directory.")
    if os.uname().sysname != "Darwin" or os.uname().machine != "arm64":
        raise ValueError("This runtime smoke command requires macOS arm64.")
    if managed.name != "Nota.Engine.dll" or library.name != "libnota_engine.dylib":
        raise ValueError(
            "Expected the original Nota.Engine.dll and the Rust libnota_engine.dylib."
        )
    library_sha = sha256(library)

    header = out / "include/nota/nota_engine.h"
    header.parent.mkdir(parents=True)
    header.write_bytes(
        subprocess.check_output(["git", "-C", source, "show", f"{COMMIT}:{HEADER}"])
    )
    env = {
        key: value for key, value in os.environ.items() if not key.startswith("DYLD_")
    }
    env.update(
        NOTA_DATA_DIR=str(out / "synthetic-data"),
        DOTNET_CLI_HOME=str(out / "dotnet-home"),
        DOTNET_CLI_TELEMETRY_OPTOUT="1",
        DOTNET_GENERATE_ASPNET_CERTIFICATE="false",
        DOTNET_NOLOGO="1",
        NUGET_PACKAGES=str(out / "packages"),
    )
    build = out / "managed"
    build.mkdir()
    for filename in ("Client.csproj", "Client.cs"):
        shutil.copyfile(HERE / filename, build / filename)
    project = build / "Client.csproj"
    config = build / "NuGet.Config"
    config.write_text(
        "<configuration><packageSources><clear /></packageSources></configuration>\n"
    )
    checked_process(
        ["dotnet", "restore", project, "--configfile", config], out / "restore.log", env
    )
    checked_process(
        [
            "dotnet",
            "build",
            project,
            "--no-restore",
            "-c",
            "Release",
            f"-p:NotaManagedAssembly={managed}",
        ],
        out / "managed-build.log",
        env,
    )
    managed_bin = build / "bin/Release/net10.0"
    if sha256(managed_bin / "Nota.Engine.dll") != sha256(managed):
        raise ValueError(
            "Managed build did not use the supplied original Nota.Engine.dll."
        )
    alias = managed_bin / library.name
    alias.symlink_to(library)

    record = run_clients(
        library, library_sha, sha256(managed), out,
        [dotnet_host(env), managed_bin / "Client.dll"], env, verify_loader,
    )
    (out / "tested.json").write_text(json.dumps(record, indent=2) + "\n")
    print(
        f"PASS C and unchanged Nota.Engine.dll, {len(record['symbols'])} real symbols and exact PCM: {out / 'tested.json'}"
    )


def run_clients(library, library_sha, managed_sha, out, managed_command, env, loader, *, timeout=None):
    wav = out / "日本語の波形.wav"
    shutil.copyfile(REPO / "tests/reference/impulse.wav", wav)
    reference = (REPO / "tests/reference/offline128.f32le").read_bytes()
    client = out / "c-smoke"
    audition = out / "c-audition"
    compile_c(HERE / "smoke.c", client, out, library, env, timeout=timeout)
    compile_c(HERE / "audition.c", audition, out, library, env, timeout=timeout)
    trace_env = dict(env, **({"LD_DEBUG": "libs"} if sys.platform == "linux" else {"DYLD_PRINT_LIBRARIES": "1"}))
    c_pcm = out / "c.pcm"
    dotnet_pcm = out / "dotnet.pcm"
    checked_process(
        [
            client,
            wav,
            c_pcm,
            out / "データ C",
            out / "c.flac",
            out / "c.mp3",
            out / "c-partial.flac",
        ],
        out / "c.log",
        trace_env,
        timeout=timeout,
    )
    checked_process(
        [
            *managed_command,
            wav,
            dotnet_pcm,
            out / "データ CSharp",
            out,
        ],
        out / "dotnet.log",
        trace_env,
        timeout=timeout,
    )
    bundle = REPO / "tests/reference/source.nota"
    sample_name = json.loads((bundle / "project.json").read_text())["tracks"][0][
        "audioClips"
    ][0]["sample"]
    audition_wav = out / "プレビュー素材.wav"
    shutil.copyfile(bundle / sample_name, audition_wav)
    checked_process([audition, audition_wav], out / "audition.log", trace_env, timeout=timeout)
    loaded = {
        "c": loader(out / "c.log", library),
        "c_audition": loader(out / "audition.log", library),
        "dotnet": loader(out / "dotnet.log", library),
    }
    for pcm in (c_pcm, dotnet_pcm):
        if pcm.read_bytes() != reference:
            raise ValueError(f"PCM differs from the fixed original reference: {pcm}")
    for prefix in ("c", "dotnet"):
        flac = (out / f"{prefix}.flac").read_bytes()
        mp3 = (out / f"{prefix}.mp3").read_bytes()
        if len(flac) < 42 or flac[:4] != b"fLaC" or len(mp3) < 400:
            raise ValueError("Encoder output does not contain completed audio.")

    calls = re.compile(r"\bnota_[a-z_0-9]+(?=\()")
    core = set(calls.findall((HERE / "smoke.c").read_text()))
    c = core | set(calls.findall((HERE / "audition.c").read_text()))
    dotnet = core - {
        "nota_track_get_clip_info",
        "nota_engine_render_device_block",
        "nota_engine_render_device_block_cue",
    }
    layouts = {
        "NotaTrackInfo": {
            "size": 36,
            "align": 4,
            "fields": dict(
                zip(
                    (
                        "id",
                        "type",
                        "clip_count",
                        "muted",
                        "soloed",
                        "armed",
                        "volume",
                        "pan",
                        "group_id",
                    ),
                    range(0, 36, 4),
                )
            ),
        },
        "NotaClipInfo": {
            "size": 24,
            "align": 8,
            "fields": {"start_beat": 0, "length_beats": 8, "kind": 16, "active": 20},
        },
        "NotaAuditionNote": {
            "size": 24,
            "align": 8,
            "fields": {"start_beat": 0, "length_beats": 8, "pitch": 16, "velocity": 20},
        },
        "NotaMixTarget": {
            "size": 16,
            "align": 4,
            "fields": {"kind": 0, "track_id": 4, "device_index": 8, "param_index": 12},
        },
    }
    timings = re.search(r"track_info_10000_ns=(\d+)", (out / "c.log").read_text())
    if timings is None:
        raise ValueError("Expected C state-query timing in the smoke output.")
    if sha256(library) != library_sha:
        raise ValueError("The Rust library changed during client verification.")
    return {
        "target": subprocess.check_output(["clang", "-dumpmachine"], text=True).strip(),
        "library_sha256": library_sha,
        "original_managed_sha256": managed_sha,
        "original_commit": COMMIT,
        "clients": {"c": sorted(c), "dotnet": sorted(dotnet)},
        "symbols": {symbol: "pass" for symbol in sorted(c | dotnet)},
        "layouts": layouts,
        "loader_paths": loaded,
        "pcm_sha256": sha256(c_pcm),
        "track_info_10000_ns": int(timings.group(1)),
    }


def main():
    parser = argparse.ArgumentParser(
        description="Verify a Rust Nota ABI subset using the pinned C and C# contracts."
    )
    parser.add_argument("source", type=Path)
    parser.add_argument("library", type=Path)
    parser.add_argument("managed", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    run(
        *(
            path.resolve(strict=True)
            for path in (args.source, args.library, args.managed, args.output)
        )
    )


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(str(error))
