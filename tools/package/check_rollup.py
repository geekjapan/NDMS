#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""Recount the P30.10 ledgers and reconcile local QA receipts without running packages."""

import argparse
from collections import Counter
import hashlib
import json
import math
from pathlib import Path
import re
import stat
import struct
import subprocess
import sys

sys.dont_write_bytecode = True

from inventory import release_documents, release_version, sha256
from native import command, glibc_symbols
from package import (
    ARTIFACT_CONTENT_CHECKS, FORMATS, MANIFEST, ROOT, TARGETS, appimage_architecture, artifact_name, file_names, layout,
    verify_appimage_runtime,
)
from source_build import METHOD, cargo_args
from update import digest_key, ordinary

STATUSES = ("PASS", "FAIL", "BLOCKED", "NOT RUN", "SKIP")
FEATURE_SOURCE = "https://github.com/geekjapan/nota/blob/ea4778c2d0b1048340542d955fdaec28642636e7/FEATURES.md"
# The sorted IDs cover the pinned source lines, including non-bullet entries.
FEATURE_IDS_SHA256 = "e1d6b5ce51c096682393b6da863429f5c3aa2d8191de26761b99deb7eb78a326"

COMMON = (
    "clean_install", "launch", "open_legacy_project", "physical_playback", "record_midi", "record_audio",
    "edit_undo", "save_as", "restart", "reopen", "export_wav", "legacy_restore", "no_legacy_runtime",
)
PLATFORM = {
    "macos": ("coreaudio", "coremidi", "au", "vst3", "vst2", "plugin_parent_window", "minimum_os"),
    "windows": ("preserve_settings", "wasapi_shared", "wasapi_exclusive", "winmm", "asio",
                "asio_fallback", "vst3", "vst2"),
    "linux": ("glibc_symbols", "pulseaudio", "alsa", "alsa_midi", "wayland", "x11", "vst3", "vst2",
              "nix_launch"),
}


def counts(results):
    total = Counter(results)
    return {status: total[status] for status in STATUSES}


def ledger(path, feature):
    data = path.read_bytes()
    text = data.decode("utf-8")
    anchor = r'<a id="(section-[0-9]{2})"></a>' if feature else r'<a name="(p[0-9]{2})"></a>'
    groups = {f"section-{n:02}" if feature else f"p{n:02}" for n in range(1, 17 if feature else 31)}
    header = "元版の項目" if feature else "番号"
    rows, summaries, items, totals = {}, {}, {}, {}
    group, table, columns = None, None, None
    for number, line in enumerate(text.splitlines(), 1):
        found = re.fullmatch(anchor, line)
        if found:
            group = found[1]
            if group not in groups or group in rows:
                raise ValueError(f"{path.name}:{number}: unexpected or duplicate group {group}")
            rows[group] = {}
        if not (line.startswith("|") and line.endswith("|")):
            table = None
            continue
        cells = [cell.strip() for cell in re.split(r"(?<!\\)\|", line)[1:-1]]
        if all(re.fullmatch(r":?-+:?", cell) for cell in cells):
            continue
        first = cells[0]
        if first == ("章" if feature else "工程"):
            columns = tuple(cells[2 if feature else 1:])
            if (len(set(columns)) != len(columns) or set(columns) not in (set(STATUSES), set(STATUSES[:-1]))
                    or (feature and cells[1] != "項目")):
                raise ValueError(f"{path.name}:{number}: invalid summary columns")
            table = "summary"
            continue
        if first == header:
            if group is None or cells[1 if feature else 2] != ("判定" if feature else "結果"):
                raise ValueError(f"{path.name}:{number}: invalid detail header")
            table = "detail"
            continue
        if table == "summary":
            link = re.fullmatch(r"\[.+\]\(#([a-z0-9-]+)\)", first)
            key = "total" if feature and first == "**合計**" else link[1] if link else None
            numeric = [cell.strip("*") for cell in cells[1:]]
            if ((key not in groups and key != "total") or key in summaries
                    or len(numeric) != len(columns) + int(feature)
                    or not all(re.fullmatch(r"[0-9]+", cell) for cell in numeric)):
                raise ValueError(f"{path.name}:{number}: invalid or duplicate summary row")
            if feature:
                totals[key] = int(numeric.pop(0))
            summaries[key] = {**counts(()), **dict(zip(columns, map(int, numeric)))}
        elif table == "detail":
            if len(cells) != 5:
                raise ValueError(f"{path.name}:{number}: malformed detail row")
            if feature:
                match = re.fullmatch(r"\[(F[0-9]{4}) .+\]\(" + re.escape(FEATURE_SOURCE) + r"#L([0-9]+)\)", first)
                if not match or int(match[1][1:]) != int(match[2]):
                    raise ValueError(f"{path.name}:{number}: unknown feature ID or wrong source link")
                key, result = match[1], cells[1]
            else:
                if not re.fullmatch(re.escape(group.upper()) + r"\.(?:0[1-9]|10)", first):
                    raise ValueError(f"{path.name}:{number}: unexpected operation ID")
                key, result = first, cells[2]
            if key in items or result not in STATUSES:
                raise ValueError(f"{path.name}:{number}: duplicate ID or unknown status: {key} {result}")
            if result == "PASS" and not re.search(r"\[[^]]+\]\([^)]+\)", cells[-1]):
                raise ValueError(f"{path.name}:{number}: PASS without an evidence link: {key}")
            if result == "SKIP" and (not cells[-2] or cells[-2] == "—"):
                raise ValueError(f"{path.name}:{number}: SKIP requires a reason: {key}")
            rows[group][key] = items[key] = result
        else:
            raise ValueError(f"{path.name}:{number}: unrecognized ledger table row")

    required_summaries = groups | ({"total"} if feature else set())
    if rows.keys() != groups or summaries.keys() != required_summaries:
        raise ValueError(f"{path.name}: missing detail or summary group")
    for key, group_rows in rows.items():
        if len(group_rows) != (totals[key] if feature else 10) or counts(group_rows.values()) != summaries[key]:
            raise ValueError(f"{path.name}: summary disagrees with detail rows in {key}")
    result = counts(items.values())
    if feature:
        digest = hashlib.sha256("\n".join(sorted(items)).encode()).hexdigest()
        if digest != FEATURE_IDS_SHA256:
            raise ValueError(f"{path.name}: IDs differ from the pinned feature inventory")
        if totals["total"] != len(items) or summaries["total"] != result:
            raise ValueError(f"{path.name}: total disagrees with detail rows")
    else:
        declared = re.findall(r"(PASS|FAIL|BLOCKED|NOT RUN|SKIP) ([0-9]+) 件", text.partition("\n| 工程")[0])
        if (len(declared) != len(dict(declared))
                or {**counts(()), **{key: int(value) for key, value in declared}} != result):
            raise ValueError(f"{path.name}: introduction disagrees with detail rows")
    return {"path": str(path), "sha256": hashlib.sha256(data).hexdigest(), "counts": result, "items": items}


def unique_object(pairs):
    result = dict(pairs)
    if len(result) != len(pairs):
        raise ValueError("duplicate JSON object key")
    return result


def receipt(path, digest):
    ordinary(path, stat.S_ISREG)
    data = path.read_bytes()
    if hashlib.sha256(data).hexdigest() != digest_key(digest):
        raise ValueError("receipt checksum mismatch")
    document = json.loads(data, object_pairs_hook=unique_object)
    if not isinstance(document, dict):
        raise ValueError("expected a JSON object")
    return document


def local_path(root, name, kind):
    path = Path(name)
    if not path.parts or any(part in ("..", ".") for part in path.parts) or path.anchor or "\\" in name:
        raise ValueError(f"expected a relative evidence file path: {name}")
    for part in path.parts[:-1]:
        root /= part
        ordinary(root, stat.S_ISDIR)
    path = root / path.name
    ordinary(path, kind)
    return path


def local_file(root, name, digest):
    digest = digest_key(digest)
    path = local_path(root, name, stat.S_ISREG)
    if not path.stat().st_size or sha256(path) != digest:
        raise ValueError(f"empty file or checksum mismatch: {name}")
    return path


def artifact_evidence(path, report, target, version):
    kind, arch = TARGETS[target]
    name = artifact_name(target, version)
    if report["artifact"] != name or report["contents_check"] != ARTIFACT_CONTENT_CHECKS[kind]:
        raise ValueError("artifact name or container inspection differs")
    result = {"digest": digest_key(report["sha256"]), "file": str(path.parent / name),
              "contents_check": report["contents_check"], "manifest": None, "file_valid": False}
    if "manifest_sha256" in report:
        result["manifest"] = digest_key(report["manifest_sha256"])
    if kind == "macos":
        signing = report["macos_ad_hoc_signing"]
        signed_digest = digest_key(signing["pre_sign_manifest_sha256"])
        if signing["status"] != "PASS" or result["manifest"] not in (None, signed_digest):
            raise ValueError("macOS signing inventory differs from the artifact receipt")
        binaries, resources = layout(Path(), kind)
        signed_files = signing["signed_files"]
        if signed_files[(resources / MANIFEST).as_posix()] != signed_digest:
            raise ValueError("signed payload has a different package manifest digest")
        result.update(manifest=signed_digest, signed_cli=digest_key(signed_files[(binaries / file_names(kind)[1]).as_posix()]))
    runtime = report.get("appimage_runtime")
    if runtime is not None:
        filename = runtime["file"]
        if (kind != "linux" or not filename.strip() or filename in (".", "..") or "/" in filename
                or "\\" in filename or runtime["notice_review"] != "REQUIRED"):
            raise ValueError("invalid AppImage runtime identity or notice review status")
        identity = {
            "file": filename, "sha256": digest_key(runtime["sha256"]),
            "notice_review": runtime["notice_review"], "payload_verified": False,
        }
        if "embedded_sha256" in runtime:
            identity["embedded_sha256"] = digest_key(runtime["embedded_sha256"])
        result["appimage_runtime"] = identity
    try:
        artifact = local_file(path.parent, name, result["digest"])
    except FileNotFoundError:
        return result
    if runtime is not None:
        embedded = verify_appimage_runtime(artifact, arch, identity["sha256"])
        if identity.get("embedded_sha256", embedded) != embedded:
            raise ValueError("AppImage embedded runtime checksum differs from the artifact receipt")
        identity.update(embedded_sha256=embedded, payload_verified=True)
    elif kind == "linux" and appimage_architecture(artifact) != arch:
        raise ValueError("AppImage architecture differs from its receipt target")
    result["file_valid"] = True
    return result


def project_evidence(report):
    if (report["restored_parent"] is not True or report["original_unchanged"] is not True
            or report["frames_per_render"] != 8192 or report["block_sizes"] != [128, 64, 512]
            or not 0 <= report["max_sample_error"] <= 1e-6
            or not math.isfinite(report["first_cli_render_seconds"]) or report["first_cli_render_seconds"] < 0):
        raise ValueError("v39 project receipt does not meet check_project.py's comparison")
    return {"manifest": digest_key(report["manifest_sha256"]), "cli": digest_key(report["cli_sha256"]),
            "max_sample_error": report["max_sample_error"]}


def distribution_evidence(report, target):
    kind, arch = TARGETS[target]
    verified = report["verified"]
    deps = verified["native_dependencies"]
    checkout = report["source_checkout"]
    if (report["status"] != "UNRESOLVED" or not isinstance(report["unresolved"], dict) or not report["unresolved"]
            or verified["payload_files"] < 1 or deps.keys() != set(file_names(kind))
            or any(item["architecture"] != arch or not item["linked_libraries"] for item in deps.values())
            or not re.fullmatch(r"[0-9a-f]{40}", checkout["checkout_commit"])):
        raise ValueError("distribution receipt differs from check_distribution.py's inventory")
    return {"manifest": digest_key(report["manifest_sha256"]), "status": report["status"],
            "unresolved": report["unresolved"],
            "local_check": report.get("local_check"),
            "binary_build_source": checkout.get("binary_build_source"),
            "glibc_symbols": glibc_symbols(deps) if kind == "linux" else None,
            "notice_inventory": report.get("notice_inventory"),
            "checkout_commit": checkout["checkout_commit"],
            "cargo_lock_sha256": digest_key(checkout["cargo_lock_sha256"])}


def device_evidence(path, report, target):
    kind, arch = TARGETS[target]
    environment = report["environment"]
    if environment["cpu"] != arch or environment["os"] != kind:
        raise ValueError("device OS or CPU differs from receipt target")
    if environment["execution"] not in ("PHYSICAL_NATIVE", "EMULATED", "VIRTUAL", "SYNTHETIC"):
        raise ValueError("unknown execution environment")
    for key in ("model", "os_version", "audio_driver", "midi_device"):
        if not environment[key].strip():
            raise ValueError(f"missing device environment field: {key}")
    plugins = environment["plugins"]
    if not isinstance(plugins, dict) or any(not name.strip() or not value.strip() for name, value in plugins.items()):
        raise ValueError("expected plugin names and versions")
    if report["format"] != FORMATS[kind][0]:
        raise ValueError("wrong primary package format")
    checks = {check: {"status": "NOT RUN"} for check in (*COMMON, *PLATFORM[kind])}
    evidence = report["evidence"]
    missing = []
    gaps = []
    for name, digest in evidence.items():
        try:
            local_file(path.parent, name, digest)
        except FileNotFoundError:
            missing.append(name)
            gaps.append(f"device_evidence_missing:{name}")
    for check, record in report["checks"].items():
        if check not in checks or record["status"] not in STATUSES:
            raise ValueError(f"unknown device check or status: {check}")
        if record["status"] == "PASS" and record.get("evidence") not in evidence:
            raise ValueError(f"device PASS without a verified evidence file: {check}")
        if record["status"] == "SKIP" and not record.get("reason", "").strip():
            raise ValueError(f"device SKIP without a reason: {check}")
        if record["status"] == "PASS" and record["evidence"] in missing:
            record = {**record, "status": "NOT RUN", "reported_status": "PASS"}
        checks[check] = record
    if not plugins and any(checks.get(fmt, {}).get("status") == "PASS" for fmt in ("au", "vst3", "vst2")):
        raise ValueError("plug-in PASS without plugin names and versions")
    nix = report.get("nix_export")
    if nix is not None:
        if kind != "linux":
            raise ValueError("Nix export is only expected on Linux")
        if nix["sha256"] == report["artifact_sha256"]:
            raise ValueError("Nix export is the same file content as the AppImage")
        try:
            local_file(path.parent, nix["file"], nix["sha256"])
        except FileNotFoundError:
            gaps.append("nix_export_missing")
    return {"manifest": digest_key(report["manifest_sha256"]), "artifact": digest_key(report["artifact_sha256"]),
            "environment": environment, "checks": checks, "evidence": evidence, "gaps": gaps}


def elf_executable(path, arch):
    machine = {"x86_64": 62, "aarch64": 183}[arch]
    size = path.stat().st_size
    with path.open("rb") as source:
        header = source.read(64)
        if len(header) != 64 or not header.startswith(b"\x7fELF\x02\x01\x01"):
            return False
        kind, cpu, revision, entry, offset, _, _, header_size, ph_size, ph_count, *_ = struct.unpack_from(
            "<HHIQQQI6H", header, 16
        )
        if (kind not in (2, 3) or cpu != machine or revision != 1 or header_size != 64
                or ph_size != 56 or offset < 64 or not ph_count or offset + ph_count * ph_size > size):
            return False
        source.seek(offset)
        for _ in range(ph_count):
            segment, flags, start, address, _, disk_size, memory_size, _ = struct.unpack("<II6Q", source.read(ph_size))
            if (segment == 1 and flags & 1 and address <= entry < address + disk_size
                    and memory_size >= disk_size and start + disk_size <= size):
                return True
    return False


def check_nix_notices(output, inventory, expected):
    dependencies = sorted((dep["name"], dep["version"], sorted(dep["notices"]))
                          for dep in inventory["cargo_normal_and_build_dependencies"])
    reconciled = sorted((dep["name"], dep["version"], sorted(dep["notices_sha256"]))
                        for dep in expected["cargo"])
    bundled = ["LICENSE", "AUTHORS"]
    for key in ("vendored_native_notices", "bundled_skill_notices", "bundled_font_notices", "rust_library_notices"):
        bundled.extend(inventory.get(key, []))
    if not reconciled or dependencies != reconciled or sorted(bundled) != sorted(expected["other_sha256"]):
        raise ValueError("Nix notice list differs from the reconciled distribution")
    for group in [expected["other_sha256"], *(dep["notices_sha256"] for dep in expected["cargo"])]:
        for name, digest in group.items():
            local_file(output, f"share/ndms/{name}", digest)


def nix_evidence(device, distribution, target, version):
    launch = device["checks"]["nix_launch"]
    if "nix_output" not in launch:
        return "nix_output_identity_missing"
    name = launch["nix_output"]
    if not re.fullmatch(r"[0123456789abcdfghijklmnpqrsvwxyz]{32}-ndms-" + re.escape(version), name):
        raise ValueError("invalid Nix output directory for this version")
    if launch["status"] != "PASS":
        return "nix_launch_evidence_unavailable"
    if not distribution:
        return "nix_checkout_reconciliation_missing"
    root = Path(device["receipt"]).parent
    _, arch = TARGETS[target]
    evidence_name = launch["evidence"]
    try:
        capture = receipt(local_path(root, evidence_name, stat.S_ISREG), device["evidence"][evidence_name])
        if not {"target", "version", "directory", "checkout_commit", "executables_sha256"} <= capture.keys():
            return "nix_launch_metadata_missing"
        if (capture["target"] != target or capture["version"] != version or capture["directory"] != name
                or capture["checkout_commit"] != distribution["checkout_commit"]):
            raise ValueError("Nix launch capture describes a different output or source")
        output = local_path(root, name, stat.S_ISDIR)
        resources = "share/ndms"
        local_file(output, f"{resources}/Cargo.lock", distribution["cargo_lock_sha256"])
        notices = local_path(output, f"{resources}/notices.json", stat.S_ISREG)
        inventory = json.loads(notices.read_bytes(), object_pairs_hook=unique_object)
        if not {"target", "cargo_lock_sha256"} <= inventory.keys():
            return "nix_notice_metadata_missing"
        if inventory["target"] != target or inventory["cargo_lock_sha256"] != distribution["cargo_lock_sha256"]:
            raise ValueError("Nix notices inventory differs from the reconciled target and Cargo.lock")
        if not distribution["notice_inventory"] or "cargo_normal_and_build_dependencies" not in inventory:
            return "nix_notice_metadata_missing"
        check_nix_notices(output, inventory, distribution["notice_inventory"])
        hashes = capture["executables_sha256"]
        names = set(file_names("linux"))
        if hashes.keys() - names:
            raise ValueError("unknown executable in the Nix launch capture")
        if names - hashes.keys():
            return "nix_launch_executable_hashes_missing"
        for binary, digest in hashes.items():
            path = local_file(output, f"bin/{binary}", digest)
            if not elf_executable(path, arch):
                raise ValueError(f"Nix executable is not an ELF program for {arch}: {binary}")
    except FileNotFoundError as error:
        return f"nix_output_file_missing:{Path(error.filename).relative_to(root)}"
    device["nix_output"] = {"directory": name, "executables_sha256": hashes,
                            "cargo_lock_sha256": distribution["cargo_lock_sha256"],
                            "checkout_commit": capture["checkout_commit"]}
    return None


def evaluate(reports, version):
    targets = {target: {} for target in TARGETS}
    checkout = set()
    for category, path, digest in reports:
        try:
            report = receipt(path, digest)
            target = report["target"]
            if target not in targets or report["version"] != version or category in targets[target]:
                raise ValueError("unknown target, version mismatch or duplicate receipt")
            if category == "artifact":
                evidence = artifact_evidence(path, report, target, version)
            elif category == "project":
                evidence = project_evidence(report)
            elif category == "distribution":
                evidence = distribution_evidence(report, target)
                checkout.add((evidence["checkout_commit"], evidence["cargo_lock_sha256"]))
            else:
                evidence = device_evidence(path, report, target)
            if category in ("distribution", "project"):
                fields = report["verified"] if category == "distribution" else report
                if "signed_artifact_receipt_sha256" in fields:
                    evidence["signed_receipt"] = digest_key(fields["signed_artifact_receipt_sha256"])
            targets[target][category] = {**evidence, "receipt": str(path), "receipt_sha256": digest}
        except (OSError, ValueError, KeyError, TypeError, AttributeError) as error:
            raise ValueError(f"{category} {path}: {error}") from error
    if len(checkout) > 1:
        raise ValueError("distribution receipts describe different source checkouts")

    for target, evidence in targets.items():
        kind, _ = TARGETS[target]
        artifact = evidence.get("artifact", {})
        device = evidence.get("device", {})
        expected = {item["manifest"] for item in evidence.values() if item["manifest"] is not None}
        if len(expected) > 1 or (artifact and device and device["artifact"] != artifact["digest"]):
            raise ValueError(f"{target}: manifest or artifact checksums conflict")
        gaps = [f"missing_{category}_receipt" for category in ("artifact", "distribution", "project", "device")
                if category not in evidence]
        local = evidence.get("distribution", {}).get("local_check")
        if local is not None and (not isinstance(local, dict) or local.get("status") != "PASS"
                                  or local.get("issues") != []):
            gaps.append("local_payload_check_failed")
        symbols = evidence.get("distribution", {}).get("glibc_symbols")
        if symbols and symbols["issues"]:
            gaps.append("glibc_2_28_symbol_check_failed")
        for category in ("distribution", "project"):
            item = evidence.get(category, {})
            if "signed_receipt" not in item:
                continue
            if not artifact:
                gaps.append(f"{category}_signed_receipt_unavailable")
            elif kind != "macos" or item["signed_receipt"] != artifact["receipt_sha256"]:
                raise ValueError(f"{target}: {category} signed artifact receipt checksum differs")
            elif category == "project" and item["cli"] != artifact["signed_cli"]:
                raise ValueError(f"{target}: checked CLI checksum differs from signed payload")
        if artifact and not artifact["file_valid"]:
            gaps.append("artifact_file_missing")
        if artifact and not artifact["manifest"]:
            gaps.append("artifact_manifest_binding_missing")
        if device:
            if device["environment"]["execution"] != "PHYSICAL_NATIVE":
                gaps.append("physical_native_device_run_missing")
            gaps.extend(device["gaps"])
            if kind == "linux":
                try:
                    missing_nix = nix_evidence(device, evidence.get("distribution"), target, version)
                except (OSError, ValueError, KeyError, TypeError, AttributeError, struct.error) as error:
                    raise ValueError(f"{target}: Nix evidence: {error}") from error
                if missing_nix:
                    gaps.append(missing_nix)
                    launch = device["checks"]["nix_launch"]
                    if launch["status"] == "PASS":
                        launch.update(status="NOT RUN", reported_status="PASS")
            gaps.extend(f"device:{check}:{record['status']}" for check, record in device["checks"].items()
                        if record["status"] != "PASS")
        else:
            gaps.append("physical_native_device_run_missing")
            if kind == "linux":
                gaps.append("nix_output_identity_missing")
        evidence["status"] = "UNRESOLVED" if gaps else "COMPLETE"
        evidence["gaps"] = gaps
    return targets


def check_builds(targets, version, tag):
    if tag != f"v{version}":
        raise ValueError(f"Expected the proposed tag v{version}")
    commit = command("git", "rev-parse", "HEAD", cwd=ROOT).decode().strip()
    documents = {name: command("git", "cat-file", "blob", f"{commit}:{name}", cwd=ROOT)
                 for name in release_documents(version)}
    hashes = {name: hashlib.sha256(data).hexdigest() for name, data in documents.items()}
    notes = {}
    for name, data in documents.items():
        body = data.decode("utf-8")
        if not re.sub(r"<!--.*?-->", "", body, flags=re.S).strip():
            raise ValueError(f"Empty release document: {name}")
        if name != "CHANGELOG.md":
            notes[name.split(".")[-2]] = body
    lock = sha256(ROOT / "Cargo.lock")
    archives = set()
    rows = {}
    for target, evidence in targets.items():
        row = {"artifact": artifact_name(target, version), "status": "NOT RUN", "issues": []}
        rows[target] = row
        dist = evidence.get("distribution")
        if not dist:
            continue
        issues = row["issues"]
        row["manifest_sha256"] = dist["manifest"]
        if dist["checkout_commit"] != commit or dist["cargo_lock_sha256"] != lock:
            issues.append("source_checkout")
        build = dist["binary_build_source"]
        if (not isinstance(build, dict) or build.get("method") != METHOD or build.get("commit") != commit
                or build.get("command") != cargo_args(target)
                or not isinstance(build.get("executables"), dict)
                or build["executables"].keys() != set(file_names(TARGETS[target][0]))):
            issues.append("source_archive")
        else:
            for digest in build["executables"].values():
                digest_key(digest)
            row["archive_sha256"] = digest_key(build["archive_sha256"])
            archives.add(row["archive_sha256"])
        local = dist["local_check"] or {}
        if local.get("status") != "PASS" or local.get("issues") != [] or local.get("tag") != tag:
            issues.append("local_payload")
        if local.get("release_documents_sha256") != hashes:
            issues.append("release_documents")
        if dist["glibc_symbols"]:
            row["glibc_symbols"] = dist["glibc_symbols"]
            if row["glibc_symbols"]["issues"]:
                issues.append("glibc_symbols")
        row["status"] = "FAIL" if issues else "PASS"
    if len(archives) > 1:
        for row in rows.values():
            if row["status"] != "NOT RUN" and "source_archive" not in row["issues"]:
                row["status"] = "FAIL"
                row["issues"].append("source_archive")
    statuses = {row["status"] for row in rows.values()}
    status = "FAIL" if "FAIL" in statuses else "INCOMPLETE" if "NOT RUN" in statuses else "PASS"
    return {"status": status, "tag": tag, "checkout_commit": commit, "cargo_lock_sha256": lock,
            "release_notes": notes, "release_documents_sha256": hashes, "targets": rows,
            "scope": "Local source-built stages and embedded notes only", "publication_status": "UNRESOLVED"}


DEVICE_HELP = """Device receipt JSON fields:
  target, version, format (dmg/setup/appimage), manifest_sha256, artifact_sha256
  environment: execution (PHYSICAL_NATIVE/EMULATED/VIRTUAL/SYNTHETIC), os,
    cpu (package architecture), model, os_version, audio_driver, midi_device,
    plugins (name -> version)
  checks: check name -> {status, evidence (one file name for PASS), reason (for SKIP)}
  evidence: file name -> SHA-256 of a nonempty local recording, log or other capture
  For Linux nix_launch, set nix_output on the check to the copied output
    directory beside the receipt (<store hash>-ndms-<version>). The evidence
    file for this check is JSON containing directory, target, version,
    checkout_commit, and executables_sha256 (bin file name -> SHA-256).
    Keep the original bin and share/ndms trees in the copied output. Use the
    checkout reconciled by check_distribution.py. Legacy nix_export receipts
    cannot establish the Nix output identity.
All evidence file names are relative to their receipt. Missing checks are NOT RUN.
The operator supplies trusted receipt hashes and confirms the hardware assertions.
"""


def main():
    parser = argparse.ArgumentParser(description=__doc__, epilog=DEVICE_HELP + "\nChecks by format:\n  common: "
                                     + ", ".join(COMMON) + "\n" + "\n".join(
                                         f"  {kind}: {', '.join(checks)}" for kind, checks in PLATFORM.items()),
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    for category, help_text in (
        ("artifact", "package.py artifact.json, with artifact beside the receipt"),
        ("distribution", "stdout from check_distribution.py"),
        ("project", "stdout from check_project.py"),
        ("device", "hardware QA receipt with local evidence files"),
    ):
        parser.add_argument(f"--{category}", nargs=2, action="append", default=[],
                            metavar=("RECEIPT", "SHA256"), help=help_text + " (repeat by target)")
    parser.add_argument("--check-builds", metavar="vX.Y.Z",
                        help="compare the six --distribution stage reports and preview both notes at HEAD")
    args = parser.parse_args()
    try:
        if args.check_builds is not None and (args.artifact or args.project or args.device):
            raise ValueError("--check-builds accepts only --distribution receipts")
        version = release_version(ROOT)
        reports = [(category, Path(path), digest) for category in ("artifact", "distribution", "project", "device")
                   for path, digest in getattr(args, category)]
        targets = evaluate(reports, version)
        if args.check_builds is not None:
            report = check_builds(targets, version, args.check_builds)
            print(json.dumps(report, indent=2, sort_keys=True))
            return {"PASS": 0, "FAIL": 1, "INCOMPLETE": 2}[report["status"]]
        operations = ledger(ROOT / "docs/verification/operations.md", False)
        features = ledger(ROOT / "docs/verification/features.md", True)
    except (OSError, ValueError, KeyError, AttributeError, TypeError, subprocess.SubprocessError) as error:
        print(f"ndms evidence rollup: {error}", file=sys.stderr)
        return 1
    complete = all(not evidence["gaps"] for evidence in targets.values())
    for number, evidence in enumerate(targets.values(), 1):
        evidence["operation"] = f"P30.{number:02}"
        evidence["ledger_status"] = operations["items"][evidence["operation"]]
    report = {
        "status": "COMPLETE" if complete else "UNRESOLVED",
        "scope": "P30.10 receipt coverage and integrity with P30.09 notice evidence; physical observations are recorded by the QA operator",
        "version": version, "operations": operations, "features": features, "targets": targets,
    }
    print(json.dumps(report, indent=2, sort_keys=True))
    return 0 if complete else 2


if __name__ == "__main__":
    sys.exit(main())
