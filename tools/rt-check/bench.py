# SPDX-License-Identifier: AGPL-3.0-only

import argparse
import csv
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import statistics
import subprocess
import sys
import tempfile

import cases

HERE = Path(__file__).resolve().parent
REPO = HERE.parent.parent
FIXTURE = REPO / "tests/reference"
RATE = 48_000
BLOCK = 128
CYCLE_BLOCKS = 8192 // BLOCK
BUDGET_NS = 2_130_000
ORDER = ("original", "rust", "rust", "original")
MACH_POLICY = "mach-time-constraint"
NATIVE_COMPONENT = {"p13": "velocity", "p18-utility": "utility"}
COMPONENTS = {
    "velocity": (250_000, {"blocks": 2048, "events": 32_768, "velocity": 91}),
    "assignment": (500_000, {"blocks": 2048, "events_per_block": 1024}),
    "utility": (1_500_000, {"blocks": 2048, "samples_per_block": 256, "latency_frames": 0}),
}


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def read_json(path):
    return json.loads(path.read_text())


def write_json(path, value):
    temporary = path.with_suffix(".writing")
    temporary.write_text(json.dumps(value, indent=2, allow_nan=False) + "\n")
    temporary.replace(path)


def isolated_env():
    return {
        key: value
        for key, value in os.environ.items()
        if not key.startswith("DYLD_") and key not in {"NOTA_DATA_DIR", "NDMS_RT_PROBE"}
    }


def binary_deps(path):
    return subprocess.check_output(["otool", "-L", path], text=True).splitlines()[1:]


def run_tool(command, log_path):
    with log_path.open("xb") as log:
        subprocess.run(command, env=isolated_env(), stdout=log, stderr=subprocess.STDOUT, check=True)


def prepare(capture, work, case="p09", archive_revision=None, nota_source=None, archive_tree=None):
    if not work.is_dir() or work.is_symlink() or any(work.iterdir()):
        raise ValueError("prepare needs an existing empty work directory")
    work = work.resolve()
    if work.resolve().is_relative_to(REPO):
        raise ValueError("prepare needs a work directory outside the checkout")
    lock = work / ".prepare"
    lock.mkdir()

    fixture = read_json(FIXTURE / "reference.json")
    receipt = read_json(capture)
    if receipt["original_commit"] != fixture["original_commit"]:
        raise ValueError("capture must use the pinned original commit")
    if receipt["audio"] != fixture["audio"]:
        raise ValueError("capture audio format differs from the synthetic fixture")
    library = Path(receipt["library"]["path"])
    if not library.is_absolute() or digest(library) != receipt["library"]["sha256"]:
        raise ValueError("captured original library path or hash differs")
    if subprocess.check_output(["lipo", "-archs", library], text=True).strip() != "arm64":
        raise ValueError("expected a native arm64 original library")
    header_hashes = {}
    native_component = NATIVE_COMPONENT.get(case)
    if native_component:
        if nota_source is None:
            raise ValueError(f"{case} requires --nota-source at the pinned original commit")
        nota_source = nota_source.resolve()
        if subprocess.check_output(["git", "-C", nota_source, "rev-parse", "HEAD"], text=True).strip() != receipt["original_commit"]:
            raise ValueError("--nota-source differs from the pinned original commit")
        includes = [
            nota_source / f"src/native/nota.engine/modules/{module}/include"
            for module in ("devices", "dsp", "math")
        ]
        changes = subprocess.check_output(
            ["git", "-C", nota_source, "status", "--porcelain", "--untracked-files=all",
             "--", *includes], text=True
        )
        if changes:
            raise ValueError("--nota-source headers differ from the pinned original commit")
        header_hashes = {
            str(path.relative_to(nota_source)): digest(path)
            for include in includes for path in sorted(include.rglob("*.h"))
        }
        run_tool(
            ["xcrun", "clang++", "-std=c++20", "-O3", "-Wall", "-Wextra", "-Werror",
             *(f"-I{include}" for include in includes), HERE / f"{native_component}.cpp",
             f"-L{library.parent}", f"-Wl,-rpath,{library.parent}", "-lnota_devices", "-lnota_dsp",
             "-o", work / f"original-{native_component}"], work / f"original-{native_component}-build.log",
        )
        linked = binary_deps(work / f"original-{native_component}")
        if not all(any(f"libnota_{name}.dylib" in item for item in linked) for name in ("devices", "dsp")):
            raise ValueError(f"{native_component} probe does not link to captured native modules")

    paths = {
        "reference": capture.parent / "reference.pcm",
        "impulse": capture.parent / "impulse.wav",
    }
    for name, source in paths.items():
        actual = digest(source)
        if actual != receipt[name]["sha256"] or actual != fixture[name]["sha256"]:
            raise ValueError(f"{name} differs from the pinned synthetic fixture")
        shutil.copyfile(source, work / source.name)
    bundle = FIXTURE / "source.nota"
    bundle_files = list(bundle.rglob("*"))
    samples = [path for path in bundle_files if path.is_file() and path.suffix == ".wav"]
    if any(path.is_symlink() for path in bundle_files) or len(samples) != 1:
        raise ValueError("expected one synthetic WAV in the reference project")
    captured_sample = capture.parent / "source.nota" / samples[0].relative_to(bundle)
    if digest(samples[0]) != digest(captured_sample):
        raise ValueError("the reference project's normalized WAV differs from the captured WAV")
    shutil.copytree(bundle, work / "source.nota")
    shutil.copyfile(HERE / "probe.c", work / "probe.c")
    if case != "p09":
        manifest = read_json(work / "source.nota/project.json")
        manifest["tracks"] = cases.prepare(
            case, work, REPO / "crates/instruments/tests/reference/synth.bin", manifest
        )
        write_json(work / "source.nota/project.json", manifest)

    original = work / "original"
    run_tool(
        [
            "rustc", "--edition=2024", "-C", "opt-level=3", "-C", "debuginfo=line-tables-only",
            "-L", f"native={library.parent}", "-C", f"link-arg=-Wl,-rpath,{library.parent}",
            "-o", original, HERE / "original.rs",
        ],
        work / "original-build.log",
    )
    rust_project = work / "rust-build"
    rust_project.mkdir()
    for source in ("assignment.rs", "native.rs", "paced.rs", "p18_cases.rs", "policy.rs", "utility.rs", "velocity.rs"):
        shutil.copyfile(HERE / source, rust_project / source)
    shutil.copyfile(REPO / "tools/abi/groups/custom/scope_gain.ncdp", rust_project / "scope_gain.ncdp")
    dependencies = "\n".join(
        f"ndms-{name} = {{ path = {json.dumps(str(REPO / 'crates' / name))} }}"
        for name in ("custom", "effects", "engine", "instruments", "midi", "midi-effects", "mixer",
                     "project", "realtime", "transport")
    )
    (rust_project / "Cargo.toml").write_text(
        '[package]\nname = "ndms-rt-check"\nversion = "0.1.0"\nedition = "2024"\n'
        '\n[[bin]]\nname = "ndms-rt-check"\npath = "native.rs"\n'
        f'\n[dependencies]\nlibc = "0.2"\n{dependencies}\n'
        '\n[profile.release]\ndebug = "line-tables-only"\n'
    )
    shutil.copyfile(REPO / "Cargo.lock", rust_project / "Cargo.lock")
    rust_target = Path(os.environ.get("CARGO_TARGET_DIR", str(rust_project / "target"))).resolve()
    if rust_target.is_relative_to(REPO):
        raise ValueError("prepare needs a Cargo target directory outside the checkout")
    run_tool(
        [
            "cargo", "build", "--offline", "--release", "--manifest-path",
            rust_project / "Cargo.toml", "--target-dir", rust_target,
        ],
        work / "rust-build.log",
    )
    rust = work / "rust"
    shutil.copyfile(rust_target / "release/ndms-rt-check", rust)
    rust.chmod(0o700)
    if any("libnota" in item for item in binary_deps(rust)):
        raise ValueError("Rust process links to the original engine")
    if not any("libnota_engine.dylib" in item for item in binary_deps(original)):
        raise ValueError("original process does not link to the captured engine")

    case_receipt = {}
    if case != "p09":
        captures = work / "captures"
        captures.mkdir()
        variants = ("", "bypass", "fewer") if case == "p13" else (
            ("", "fewer") if case == "p12" or case in cases.P17 else ("",)
        )
        if case in {"p18-utility", "p25"} or case in cases.P18:
            variants = ("", "bypass")
        pcm = {}
        latency = {}
        for variant in variants:
            for side in ("original", "rust"):
                key = f"{side}-{variant or 'full'}"
                pcm[key] = captures / f"{key}.f32le"
                env = isolated_env()
                if side == "original":
                    data = captures / f"{key}-nota-data"
                    data.mkdir()
                    env["NOTA_DATA_DIR"] = str(data)
                command = [work / side, work / "source.nota", work / "reference.pcm",
                           captures / "unused.csv", "1", "--case", case, "--capture-pcm", pcm[key]]
                if variant:
                    command.extend(["--variant", variant])
                with (captures / f"{key}.log").open("xb") as log:
                    subprocess.run(command, cwd=captures, env=env, stdout=log, stderr=subprocess.STDOUT,
                                   timeout=45, check=True)
                if case in cases.P18:
                    latency[key] = json.loads((captures / f"{key}.log").read_text().splitlines()[-1])["latency_frames"]
        if case in cases.P18:
            case_receipt = cases.compare_p18(case, pcm, latency)
        else:
            case_receipt = cases.compare_capture(
                case, pcm["original-full"], pcm["rust-full"],
                pcm.get("original-bypass"), pcm.get("rust-bypass"),
                pcm.get("original-fewer"), pcm.get("rust-fewer"),
            )
        write_json(captures / "validation.json", case_receipt)

    original_modules = {
        str(module): digest(module) for module in sorted(library.parent.glob("libnota*.dylib"))
    }
    artifacts = {
        "original": digest(original),
        "rust": digest(rust),
        "reference.pcm": digest(work / "reference.pcm"),
        "impulse.wav": digest(work / "impulse.wav"),
        "probe.c": digest(work / "probe.c"),
        **{
            str(path.relative_to(work)): digest(path)
            for path in sorted((work / "source.nota").rglob("*"))
            if path.is_file()
        },
    }
    if case != "p09":
        artifacts.update({
            str(path.relative_to(work)): digest(path)
            for path in sorted(captures.iterdir()) if path.is_file()
        })
    if native_component:
        filename = f"original-{native_component}"
        artifacts[filename] = digest(work / filename)
    git_head = subprocess.run(
        ["git", "-C", REPO, "rev-parse", "HEAD"], capture_output=True, text=True
    )
    if git_head.returncode == 0:
        ndms_revision = git_head.stdout.strip()
        if archive_revision is not None and ndms_revision != archive_revision:
            raise ValueError("archive revision differs from checkout HEAD")
    elif archive_revision is not None and len(archive_revision) == 40 and all(
        digit in "0123456789abcdef" for digit in archive_revision
    ):
        ndms_revision = archive_revision
    else:
        raise ValueError("prepare from an archive requires --ndms-archive-revision with the full SHA")
    if archive_tree is not None and (
        archive_revision is None or len(archive_tree) != 40
        or any(digit not in "0123456789abcdef" for digit in archive_tree)
    ):
        raise ValueError("--ndms-archive-tree needs an archive revision and a full tree SHA")
    write_json(
        work / "setup.json",
        {
            "original_commit": receipt["original_commit"],
            "capture_sha256": digest(capture),
            "library": receipt["library"],
            "original_modules": original_modules,
            "artifacts": artifacts,
            "capture_tools": receipt["tools"],
            "ndms_git_head": ndms_revision,
            **({"case": case, "case_pcm_validation": case_receipt} if case != "p09" else {}),
            **({"ndms_archive_revision": archive_revision} if archive_revision else {}),
            **({"ndms_archive_tree": archive_tree} if archive_tree else {}),
            **({"nota_header_hashes": header_hashes} if header_hashes else {}),
            "ndms_sources": {
                str(path.relative_to(REPO)): digest(path)
                for path in sorted(
                    [
                        *HERE.glob("*.rs"),
                        HERE / "bench.py",
                        HERE / "cases.py",
                        HERE / "probe.c",
                        *HERE.glob("*.cpp"),
                        REPO / "tools/reference/abi.rs",
                        REPO / "tools/abi/groups/custom/scope_gain.ncdp",
                        *(
                            path for crate in ("custom", "effects", "engine", "instruments", "media",
                                               "midi", "midi-effects", "mixer", "project", "realtime", "transport")
                            for path in (REPO / "crates" / crate).rglob("*.rs")
                            if "target" not in path.parts
                        ),
                    ]
                )
            },
            "rust_cargo_lock_sha256": digest(rust_project / "Cargo.lock"),
            "rustc": subprocess.check_output(["rustc", "--version"], text=True).strip(),
            "os": platform.platform(),
        },
    )
    lock.rmdir()
    if case in cases.P18 and case_receipt["status"] != "PASS":
        print(f"P18 preflight failed: {work / 'captures/validation.json'}", flush=True)
        return False
    print(f"prepared {work}", flush=True)
    return True


def percentile99(values):
    return sorted(values)[(len(values) * 99 + 99) // 100 - 1]


def summarize(rows, summary, seconds, traced, case_receipt=None, ordered_reference=False):
    expected_blocks = seconds * RATE // BLOCK
    expected_impulses = sum(
        (expected_blocks + CYCLE_BLOCKS - 1 - peak // BLOCK) // CYCLE_BLOCKS
        for peak in (257, 513)
    )
    if case_receipt is not None and not ordered_reference:
        counts = case_receipt["nonzero_samples_per_block"]
        cycles, partial = divmod(expected_blocks, CYCLE_BLOCKS)
        expected_impulses = cycles * sum(counts) + sum(counts[:partial])
    if any(
        (
            len(rows) != expected_blocks,
            summary["blocks"] != expected_blocks,
            summary["pcm_samples"] != expected_blocks * BLOCK * 2,
            (not 0 < summary["impulses"] <= expected_blocks * BLOCK * 2 if ordered_reference
             else summary["impulses"] != expected_impulses),
            summary["probe_enabled"] != traced,
            any(int(row["block"]) != index for index, row in enumerate(rows)),
        )
    ):
        raise ValueError("block, sample, impulse, sequence or probe receipt differs")
    render = [int(row["process_ns"]) for row in rows]
    wake = [int(row["wake_late_ns"]) for row in rows]
    late = [int(row["finished_late_ns"]) for row in rows]
    started_late = [int(row["started_after_deadline"]) != 0 for row in rows]
    entered_wait_late = [int(row["ready_after_deadline"]) != 0 for row in rows]
    cycle_blocks = (case_receipt or {}).get("cycle_blocks", CYCLE_BLOCKS)
    rewind = [int(row["rewind_ns"]) for row in rows[::cycle_blocks]]
    stats = {
        **summary,
        "process_p99_ns": percentile99(render),
        "process_max_ns": max(render),
        "process_budget_overruns": sum(sample > BUDGET_NS for sample in render),
        "scheduler_wake_p99_ns": percentile99(wake),
        "scheduler_wake_max_ns": max(wake),
        "scheduler_missed_start_deadlines": sum(
            started and not ready for started, ready in zip(started_late, entered_wait_late)
        ),
        "harness_already_late_before_wait": sum(entered_wait_late),
        "finish_deadline_misses": sum(sample > 0 for sample in late),
        "finish_late_max_ns": max(late),
        "on_time_starts_with_late_finish": sum(
            elapsed > 0 and not started for elapsed, started in zip(late, started_late)
        ),
        "rewind_max_ns": max(rewind),
        "process_errors": sum(int(row["status"]) != 0 for row in rows),
        "probe_wait_calls": sum(int(row["probe_waits"]) for row in rows) if traced else None,
        "probe_file_calls": sum(int(row["probe_file_ops"]) for row in rows) if traced else None,
    }
    stats["pcm_status"] = "PASS" if stats["pcm_mismatches"] == 0 else "FAIL"
    stats["process_status"] = "PASS" if all(
        stats[key] == 0
        for key in ("process_errors", "rewind_errors", "process_budget_overruns")
    ) else "FAIL"
    stats["schedule_status"] = "PASS" if all(
        stats[key] == 0 for key in ("scheduler_wait_errors", "finish_deadline_misses")
    ) else "FAIL"
    stats["trace_status"] = (
        "PASS" if stats["probe_wait_calls"] == stats["probe_file_calls"] == 0 else "FAIL"
    ) if traced else "NOT RUN"
    return stats


def validate_policy(receipt):
    numerator = receipt["timebase_numerator"]
    denominator = receipt["timebase_denominator"]
    if type(numerator) is not int or type(denominator) is not int or min(numerator, denominator) <= 0:
        raise ValueError("invalid Mach timebase receipt")
    period = BLOCK * 1_000_000_000 // RATE
    computation, constraint = 1_000_000, 2_000_000
    requested = {
        "period_ticks": BLOCK * 1_000_000_000 * denominator // (RATE * numerator),
        "computation_ticks": computation * denominator // numerator,
        "constraint_ticks": constraint * denominator // numerator,
        "preemptible": True,
    }
    if not (
        receipt["mode"] == MACH_POLICY
        and receipt["initial_timeshare"] is True
        and receipt["restored_timeshare"] is True
        and (receipt["period_ns"], receipt["computation_ns"], receipt["constraint_ns"])
        == (period, computation, constraint)
        and receipt["requested"] == receipt["active_before"] == receipt["active_after"] == requested
    ):
        raise ValueError("Mach time-constraint readback or restoration differs")


def component_phase(work, dest, side, env, component):
    budget, expected = COMPONENTS[component]
    command = [work / f"original-{component}"] if side == "original" else [
        work / "rust", f"--{component}", work / "source.nota",
    ]
    stdout = dest / f"{component}.json"
    stderr = dest / f"{component}.stderr"
    with stdout.open("xb") as out, stderr.open("xb") as err:
        subprocess.run(command, cwd=dest, env=env, stdout=out, stderr=err, timeout=45, check=True)
    result = read_json(stdout)
    if any(result[field] != count for field, count in expected.items()):
        raise ValueError(f"{component} work or output receipt differs")
    p99, maximum = result["process_p99_ns"], result["process_max_ns"]
    if type(p99) is not int or type(maximum) is not int or not 0 < p99 <= maximum:
        raise ValueError(f"{component} timing receipt differs")
    result.update(status="PASS" if p99 <= budget else "FAIL", budget_ns=budget)
    return result


def phase(work, dest, side, seconds, trace=None, scheduler=None, case="p09", case_receipt=None,
          sequence_reference=None):
    dest.mkdir()
    rows_path = dest / "blocks.csv"
    stdout = dest / "stdout.log"
    stderr = dest / "stderr.log"
    env = isolated_env()
    if side == "original":
        data = dest / "nota-data"
        data.mkdir()
        env["NOTA_DATA_DIR"] = str(data)
    if trace is not None:
        env.update(DYLD_INSERT_LIBRARIES=str(trace), NDMS_RT_PROBE="1")
    source = work / ("source.nota" if side == "rust" else "impulse.wav")
    reference = work / "reference.pcm"
    if case != "p09":
        source = work / "source.nota"
        reference = work / "captures/original-full.f32le"
    command = [work / side, source, reference, rows_path, str(seconds)]
    if case != "p09":
        command.extend(["--case", case])
    if sequence_reference is not None:
        command.extend(["--sequence-reference", sequence_reference])
    result = {
        "side": side, "seconds": seconds, "path": dest.name,
        "traced": trace is not None, "status": "FAIL",
        "start_utc": datetime.now(timezone.utc).isoformat(),
        "host_load_before": os.getloadavg(),
    }
    if scheduler == MACH_POLICY:
        policy_path = dest / "policy.json"
        command.extend(["--mach-time-constraint", policy_path])
        result.update(scheduler_profile=scheduler, policy_receipt=policy_path.name)
    try:
        if trace is None:
            component = "assignment" if case == "p12" else NATIVE_COMPONENT.get(case)
            if component == "assignment" and side == "original":
                result[component] = {
                    "status": "NOT RUN", "scope": "Nota does not expose the isolated Session MIDI assignment",
                }
            elif component:
                result[component] = component_phase(work, dest, side, env, component)
        with stdout.open("xb") as out, stderr.open("xb") as err:
            completed = subprocess.run(
                command,
                cwd=dest, env=env, stdout=out, stderr=err, timeout=seconds + 45,
            )
        result["returncode"] = completed.returncode
        completed.check_returncode()
        output = stdout.read_text().splitlines()
        summary = json.loads(output[-1])
        with rows_path.open(newline="") as stream:
            result.update(summarize(list(csv.DictReader(stream)), summary, seconds, trace is not None,
                                    case_receipt, sequence_reference is not None))
        keys = ["pcm_status", "process_status", "trace_status" if trace is not None else "schedule_status"]
        if case in cases.P18:
            receipt = json.loads(output[0])
            latency = receipt["latency_frames"]
            result.update(latency_frames=latency, latency_status=(
                "PASS" if latency == case_receipt[side]["latency_frames"] else "FAIL"
            ))
            keys.append("latency_status")
        if case != "p09" and trace is not None:
            probe = json.loads(output[-2])
            allocations, frees = probe["callback_allocations"], probe["callback_frees"]
            result.update(probe_allocations=allocations, probe_frees=frees)
            result["allocation_status"] = "PASS" if allocations == frees == 0 else "FAIL"
            keys.append("allocation_status")
        if case == "p11":
            routing = json.loads(output[-3])["routing_prepare_ns"]
            result.update(
                routing_prepare_ns=routing,
                routing_prepare_scope=("final Main route edit and graph publication" if side == "original"
                                       else "Mixer::prepare_inserts on the completed routing manifest"),
                routing_prepare_status="PASS" if 0 < routing <= 20_000_000 else "FAIL",
            )
            keys.append("routing_prepare_status")
        if case in cases.P17:
            restore = json.loads(output[-3])["preset_restore_ns"]
            result.update(
                preset_restore_ns=restore,
                preset_restore_scope=("native built-in selection and state application" if side == "original"
                                      else "Instrument::prepare with saved state"),
                preset_restore_status="PASS" if 0 < restore <= 2_000_000_000 else "FAIL",
            )
            keys.append("preset_restore_status")
        if (all(result[key] == "PASS" for key in keys)
                and all(result.get(component, {}).get("status", "PASS") in {"PASS", "NOT RUN"}
                        for component in COMPONENTS)):
            result["status"] = "PASS"
    except (OSError, ValueError, KeyError, IndexError, subprocess.SubprocessError) as error:
        result["error"] = str(error)
        if trace is not None:
            probe_started = stderr.is_file() and "callback probe positive control:" in stderr.read_text(
                errors="replace"
            )
            result["trace_status"] = "FAIL" if probe_started else "BLOCKED"
    if scheduler == MACH_POLICY:
        try:
            policy = read_json(policy_path)
            if not isinstance(policy, dict):
                raise ValueError("invalid Mach policy receipt")
            if policy.get("failed_stage"):
                raise ValueError(f"child could not {policy['failed_stage']} the policy")
            validate_policy(policy)
            result["policy_status"] = "PASS"
        except (OSError, TypeError, ValueError, KeyError) as error:
            result.update(policy_status="FAIL", policy_error=str(error), status="FAIL")
    result["end_utc"] = datetime.now(timezone.utc).isoformat()
    result["host_load_after"] = os.getloadavg()
    print(json.dumps(result, ensure_ascii=False), flush=True)
    return result


def capture_sequence(work, dest, case, seconds, case_receipt):
    stage = dest / "ordered-reference"
    stage.mkdir()
    data = stage / "nota-data"
    data.mkdir()
    reference = work / "captures/original-full.f32le"
    output = stage / "original.f32le"
    command = [work / "original", work / "source.nota", reference, stage / "unused.csv", str(seconds),
               "--case", case, "--capture-sequence", output]
    env = isolated_env()
    env["NOTA_DATA_DIR"] = str(data)
    with (stage / "stdout.log").open("xb") as out, (stage / "stderr.log").open("xb") as err:
        subprocess.run(command, cwd=stage, env=env, stdout=out, stderr=err, timeout=seconds + 45,
                       check=True)
    blocks = seconds * RATE // BLOCK
    size = blocks * BLOCK * 2 * 4
    prefix = (work / "captures/original-full.repeat.f32le").read_bytes()
    if case in cases.P18:
        latency = json.loads((stage / "stdout.log").read_text().splitlines()[0])["latency_frames"]
        if latency != case_receipt["original"]["latency_frames"]:
            raise ValueError("original latency changed for the ordered PCM sequence")
    with output.open("rb") as stream:
        if output.stat().st_size != size or stream.read(len(prefix)) != prefix:
            raise ValueError("ordered PCM size or independently captured second cycle differs")
    cycle_blocks = cases.P18_BLOCKS if case in cases.P18 else CYCLE_BLOCKS
    return output, {
        "path": str(output.relative_to(dest)), "sha256": digest(output), "bytes": size,
        "seconds": seconds, "blocks": blocks, "discarded_warmup_blocks": cycle_blocks,
        "rewind_every_blocks": None if case in cases.P18 else cycle_blocks, "independent_second_cycle_exact": True,
    }


def run(work, seconds, trace_seconds, scheduler=None):
    setup = read_json(work / "setup.json")
    case = setup.get("case", "p09")
    case_receipt = setup.get("case_pcm_validation")
    if case in cases.P17 and "cross_engine_status" not in (case_receipt or {}).get("repeated_cycle", {}):
        raise ValueError("prepare a new P17 work directory for the ordered PCM oracle")
    if scheduler == MACH_POLICY and "tools/rt-check/policy.rs" not in setup["ndms_sources"]:
        raise ValueError("prepare new child binaries for the Mach time-constraint profile")
    inputs = {
        **{work / name: expected for name, expected in setup["artifacts"].items()},
        **{Path(path): expected for path, expected in setup["original_modules"].items()},
    }
    if any(digest(path) != expected for path, expected in inputs.items()):
        raise ValueError("a prepared binary or synthetic input changed")
    dest = Path(tempfile.mkdtemp(prefix="run-", dir=work))
    report_file = dest / "report.json"
    report = {
        "status": "RUNNING",
        "sample_rate_hz": RATE,
        "block_frames": BLOCK,
        "process_budget_ns": BUDGET_NS,
        "order": ORDER,
        "phase_seconds": seconds,
        "full_schedule": seconds == 600,
        "host_logical_cpus": os.cpu_count(),
        "setup_sha256": digest(work / "setup.json"),
        "phases": [],
        "trace": {"status": "NOT RUN"},
    }
    if case != "p09":
        report.update(case=case, case_pcm_validation=case_receipt)
    if case == "p12":
        report["isolated_assignment_comparison_status"] = "NOT RUN"
    if case in cases.P18:
        report["isolated_increment_status"] = "NOT RUN"
    if case == "p25":
        report["editor_cancellation_status"] = "NOT RUN"
    if scheduler is not None:
        report["scheduler_profile"] = scheduler
    if case in cases.P18 and (case_receipt or {}).get("status") != "PASS":
        report.update(status="FAIL", blocked_before_timing="P18 callback PCM, activity or latency differs",
                      allocation_status="NOT RUN")
        write_json(report_file, report)
        print(f"report {report_file}", flush=True)
        return False
    if case in cases.P17 and case_receipt["repeated_cycle"]["cross_engine_status"] != "PASS":
        report.update(status="FAIL", blocked_before_timing="original and Rust disagree on second-cycle PCM",
                      allocation_status="NOT RUN")
        write_json(report_file, report)
        print(f"report {report_file}", flush=True)
        return False
    write_json(report_file, report)
    print(f"report {report_file}", flush=True)
    sequence_reference = None
    if case in cases.ORDERED:
        try:
            sequence_reference, report["ordered_pcm_reference"] = capture_sequence(
                work, dest, case, max(seconds, trace_seconds or 0), case_receipt
            )
        except (OSError, ValueError, subprocess.SubprocessError) as error:
            report.update(status="FAIL", blocked_before_timing=str(error), allocation_status="NOT RUN")
            write_json(report_file, report)
            return False
        write_json(report_file, report)
    for index, side in enumerate(ORDER, 1):
        report["phases"].append(phase(work, dest / f"{index:02}-{side}", side, seconds, scheduler=scheduler,
                                      case=case, case_receipt=case_receipt, sequence_reference=sequence_reference))
        write_json(report_file, report)
    if trace_seconds:
        trace = dest / "probe.dylib"
        try:
            run_tool(
                ["xcrun", "clang", "-std=c11", "-O2", "-dynamiclib", "-Wall", "-Wextra", "-Werror",
                 *(["-DNDMS_RT_ALLOCATOR", "-fno-builtin"] if case != "p09" else []),
                 work / "probe.c", "-o", trace],
                dest / "probe-build.log",
            )
            report["trace"] = phase(
                work, dest / "05-rust-probe", "rust", trace_seconds, trace=trace, scheduler=scheduler,
                case=case, case_receipt=case_receipt, sequence_reference=sequence_reference,
            )
        except (OSError, subprocess.SubprocessError) as error:
            report["trace"] = {"status": "BLOCKED", "error": str(error)}
        else:
            if case != "p09":
                report["original_trace"] = phase(
                    work, dest / "06-original-probe", "original", trace_seconds, trace=trace,
                    scheduler=scheduler, case=case, case_receipt=case_receipt, sequence_reference=sequence_reference,
                )
    if case != "p09":
        report["allocation_status"] = (
            "PASS" if all(report.get(kind, {}).get("allocation_status") == "PASS"
                          for kind in ("trace", "original_trace"))
            else "FAIL" if trace_seconds else "NOT RUN"
        )
        report["process_p99_by_side_ns"] = {}
        for side in ("original", "rust"):
            values = [item["process_p99_ns"] for item in report["phases"]
                      if item["side"] == side and "process_p99_ns" in item]
            if values:
                report["process_p99_by_side_ns"][side] = {
                    "runs": len(values), "median": statistics.median(values),
                    "min": min(values), "max": max(values),
                }
    sequence_intact = True
    if sequence_reference is not None:
        ordered = report["ordered_pcm_reference"]
        try:
            sequence_intact = digest(sequence_reference) == ordered["sha256"]
        except OSError as error:
            ordered["integrity_error"] = str(error)
            sequence_intact = False
        ordered["integrity_status"] = "PASS" if sequence_intact else "FAIL"
    report["status"] = "PASS" if (
        sequence_intact and all(item["status"] == "PASS" for item in report["phases"])
        and report["trace"]["status"] in {"PASS", "NOT RUN"}
        and (case == "p09" or (report["allocation_status"] == "PASS"
                              and report["original_trace"]["status"] == "PASS"))
    ) else "FAIL"
    write_json(report_file, report)
    return report["status"] == "PASS"


def seconds(value):
    number = int(value)
    if not 1 <= number <= 600:
        raise argparse.ArgumentTypeError("duration must be between 1 and 600 seconds")
    return number


def main():
    os.umask(0o077)
    if (platform.system(), platform.machine()) != ("Darwin", "arm64"):
        raise ValueError("native macOS arm64 is required")
    parser = argparse.ArgumentParser(description="Paced synthetic callback comparison")
    subcommands = parser.add_subparsers(dest="command", required=True)
    prep = subcommands.add_parser("prepare")
    prep.add_argument("capture", type=Path)
    prep.add_argument("work", type=Path)
    prep.add_argument("--case", choices=cases.CASES, default="p09")
    prep.add_argument("--ndms-archive-revision", help="full commit SHA of a source-only git archive")
    prep.add_argument("--ndms-archive-tree", help="full archived tree SHA when it differs from the base commit")
    prep.add_argument("--nota-source", type=Path, help="pinned Nota header checkout for P13 and P18 Utility")
    compare = subcommands.add_parser("run")
    compare.add_argument("work", type=Path)
    compare.add_argument("--seconds", type=seconds, default=600, help="seconds per phase (default 600)")
    compare.add_argument("--trace-seconds", type=seconds, help="additional Rust-only interposer run")
    compare.add_argument("--scheduler", choices=(MACH_POLICY,), help="opt in to per-thread Mach scheduling")
    args = parser.parse_args()
    if args.command == "prepare":
        return 0 if prepare(args.capture, args.work.absolute(), args.case, args.ndms_archive_revision,
                            args.nota_source, args.ndms_archive_tree) else 1
    return 0 if run(args.work.resolve(), args.seconds, args.trace_seconds, args.scheduler) else 1


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, ValueError, KeyError, subprocess.SubprocessError) as error:
        sys.exit(f"rt-check: {error}")
