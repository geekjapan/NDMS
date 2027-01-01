# SPDX-License-Identifier: AGPL-3.0-only

import hashlib
import json
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

from check_rollup import COMMON, FORMATS, PLATFORM, ledger
from inventory import release_version, sha256
from native import command
from package import ARTIFACT_CONTENT_CHECKS, ROOT, TARGETS, container, file_names, layout
from source_build import cargo_args


class EvidenceRollupTest(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        self.version = release_version(ROOT)

    def command(self, category, path, report):
        path.write_text(json.dumps(report), encoding="utf-8")
        return [f"--{category}", str(path), sha256(path)]

    def run_rollup(self, args, code):
        result = subprocess.run([sys.executable, "-B", Path(__file__).with_name("check_rollup.py"), *args],
                                capture_output=True, text=True, check=False)
        self.assertEqual(result.returncode, code, result.stderr)
        return json.loads(result.stdout) if result.stdout else result.stderr

    @staticmethod
    def write_elf(path, arch):
        machine = 62 if arch == "x86_64" else 183
        ident = b"\x7fELF\x02\x01\x01".ljust(16, b"\0")
        header = struct.pack("<HHIQQQI6H", 3, machine, 1, 0x400078, 64, 0, 0, 64, 56, 1, 0, 0, 0)
        program = struct.pack("<II6Q", 1, 5, 0, 0x400000, 0, 128, 128, 4096)
        path.write_bytes(ident + header + program + bytes(8))

    def build_receipts(self, target):
        directory = self.root / target
        directory.mkdir()
        kind, arch = TARGETS[target]
        name = f"NDMS-{self.version}-{target}{FORMATS[kind][1]}"
        artifact = directory / name
        if kind == "linux":
            machine = 62 if arch == "x86_64" else 183
            artifact.write_bytes(b"\x7fELF\x02\x01\0\0AI\x02" + bytes(7) + machine.to_bytes(2, "little"))
        else:
            artifact.write_text(f"synthetic {name}", encoding="utf-8")
        capture = directory / "capture.txt"
        capture.write_text("synthetic exercise receipt", encoding="utf-8")
        common = {"target": target, "version": self.version, "manifest_sha256": "1" * 64}
        artifact_report = {**common, "artifact": name, "sha256": sha256(artifact),
                           "contents_check": ARTIFACT_CONTENT_CHECKS[kind]}
        project = {**common, "restored_parent": True, "original_unchanged": True, "frames_per_render": 8192,
                   "block_sizes": [128, 64, 512], "max_sample_error": 0.0, "first_cli_render_seconds": 0.2,
                   "cli_sha256": "2" * 64}
        distribution = {**common, "status": "UNRESOLVED", "verified": {
            "payload_files": 6,
            "native_dependencies": {name: {"architecture": arch, "linked_libraries": ["libstub"]}
                                    for name in file_names(kind)},
        }, "unresolved": {"distribution_evidence_missing": ["published_update_destination"]},
            "source_checkout": {"checkout_commit": "3" * 40, "cargo_lock_sha256": "4" * 64}}
        if kind == "macos":
            artifact_report.pop("manifest_sha256")
            artifact_report["macos_ad_hoc_signing"] = {
                "status": "PASS", "pre_sign_manifest_sha256": common["manifest_sha256"],
                "signed_files": {"Contents/MacOS/ndms": project["cli_sha256"],
                                 "Contents/Resources/package.json": common["manifest_sha256"]},
            }
        device = {**common, "artifact_sha256": sha256(artifact), "format": FORMATS[kind][0],
                  "environment": {"execution": "PHYSICAL_NATIVE", "os": kind, "cpu": arch, "model": "Test",
                                  "os_version": "1.0", "audio_driver": "Test", "midi_device": "Test",
                                  "plugins": {"Test": "1.0"}},
                  "evidence": {capture.name: sha256(capture)},
                  "checks": {name: {"status": "PASS", "evidence": capture.name} for name in (*COMMON, *PLATFORM[kind])}}
        if kind == "linux":
            for dep in distribution["verified"]["native_dependencies"].values():
                dep["maximum_glibc_symbol_version"] = "2.28"
            output = directory / ("a" * 32 + f"-ndms-{self.version}")
            binaries = output / "bin"
            resources = output / "share/ndms"
            binaries.mkdir(parents=True)
            resources.mkdir(parents=True)
            for name in file_names("linux"):
                self.write_elf(binaries / name, arch)
            lock = b"synthetic Cargo.lock"
            lock_hash = hashlib.sha256(lock).hexdigest()
            (resources / "Cargo.lock").write_bytes(lock)
            notice = "notices/fixture-1.0.0/LICENSE"
            (resources / notice).parent.mkdir(parents=True)
            for filename in ("LICENSE", "AUTHORS", notice, "notices/OFL.txt"):
                (resources / filename).write_text(f"synthetic {filename}")
            dependency = {"name": "fixture", "version": "1.0.0"}
            (resources / "notices.json").write_text(json.dumps({
                "target": target, "cargo_lock_sha256": lock_hash,
                "cargo_normal_and_build_dependencies": [{**dependency, "notices": [notice]}],
                "bundled_font_notices": ["notices/OFL.txt"],
            }))
            distribution["notice_inventory"] = {
                "cargo": [{**dependency, "notices_sha256": {notice: sha256(resources / notice)}}],
                "other_sha256": {name: sha256(resources / name) for name in ("LICENSE", "AUTHORS", "notices/OFL.txt")},
            }
            distribution["source_checkout"]["cargo_lock_sha256"] = lock_hash
            self.capture_nix(device, output, distribution)
        else:
            distribution["source_checkout"]["cargo_lock_sha256"] = hashlib.sha256(b"synthetic Cargo.lock").hexdigest()
        return artifact, {"artifact": artifact_report, "distribution": distribution, "project": project, "device": device}

    def capture_nix(self, device, output, distribution, **fields):
        capture = output.with_name("nix-launch.json")
        capture.write_text(json.dumps({"target": device["target"], "version": self.version, "directory": output.name,
                                       "checkout_commit": distribution["source_checkout"]["checkout_commit"],
                                       "executables_sha256": {path.name: sha256(path) for path in (output / "bin").iterdir()},
                                       **fields}))
        device["evidence"][capture.name] = sha256(capture)
        device["checks"]["nix_launch"] = {"status": "PASS", "evidence": capture.name, "nix_output": output.name}

    def arguments(self, artifact, reports):
        args = self.command("artifact", artifact.with_name("artifact.json"), reports["artifact"])
        if "macos_ad_hoc_signing" in reports["artifact"]:
            reports["project"]["signed_artifact_receipt_sha256"] = args[-1]
            reports["distribution"]["verified"]["signed_artifact_receipt_sha256"] = args[-1]
        for category in ("distribution", "project", "device"):
            args.extend(self.command(category, artifact.with_name(f"{category}.json"), reports[category]))
        return args

    def test_live_ledgers_leave_six_targets_unresolved(self):
        result = self.run_rollup([], 2)
        self.assertEqual(result["status"], "UNRESOLVED")
        self.assertEqual(result["operations"]["counts"],
                         {"PASS": 259, "FAIL": 11, "BLOCKED": 22, "NOT RUN": 8, "SKIP": 0})
        self.assertEqual(result["features"]["counts"],
                         {"PASS": 54, "FAIL": 63, "BLOCKED": 21, "NOT RUN": 155, "SKIP": 0})
        self.assertEqual(set(result["targets"]), {
            "aarch64-apple-darwin", "x86_64-apple-darwin", "x86_64-pc-windows-msvc",
            "aarch64-pc-windows-msvc", "x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu",
        })
        self.assertTrue(all("physical_native_device_run_missing" in evidence["gaps"]
                            for evidence in result["targets"].values()))

    def test_all_six_bound_receipts_complete_coverage(self):
        args = []
        for target in TARGETS:
            args.extend(self.arguments(*self.build_receipts(target)))
        result = self.run_rollup(args, 0)
        self.assertEqual(result["status"], "COMPLETE")
        for evidence in result["targets"].values():
            self.assertEqual(evidence["gaps"], [])
            self.assertEqual(evidence["distribution"]["status"], "UNRESOLVED")
        self.assertEqual(result["targets"]["x86_64-apple-darwin"]["ledger_status"], "NOT RUN")

    def test_local_builds_need_six_stages_matching_both_notes_and_one_source_archive(self):
        tag = "v" + self.version
        args = ["--check-builds", tag]
        plan = self.run_rollup(args, 2)
        self.assertEqual(set(plan["targets"]), set(TARGETS))
        self.assertTrue(all(row["status"] == "NOT RUN" for row in plan["targets"].values()))
        self.assertIn(tag, self.run_rollup(["--check-builds", tag + "-rc"], 1))
        head = command("git", "rev-parse", "HEAD", cwd=ROOT).decode().strip()
        documents = ["CHANGELOG.md", *(f"docs/release-notes/{self.version}.{lang}.md" for lang in ("en", "ja"))]
        hashes = {name: hashlib.sha256(command("git", "show", f"{head}:{name}", cwd=ROOT)).hexdigest()
                  for name in documents}
        for lang, name in zip(("en", "ja"), documents[1:], strict=True):
            self.assertEqual(plan["release_notes"][lang], (ROOT / name).read_text(encoding="utf-8"))
        for target in sorted(TARGETS, key=lambda key: TARGETS[key][0] == "linux"):
            artifact, reports = self.build_receipts(target)
            report = reports["distribution"]
            report["local_check"] = {"status": "PASS", "issues": [], "tag": tag, "release_documents_sha256": hashes}
            report["source_checkout"] = {
                "checkout_commit": head, "cargo_lock_sha256": sha256(ROOT / "Cargo.lock"),
                "binary_build_source": {
                    "method": "cargo-release-from-archive-v2", "archive_sha256": "8" * 64,
                    "command": cargo_args(target), "commit": head,
                    "executables": dict.fromkeys(file_names(TARGETS[target][0]), "e" * 64),
                },
            }
            path = artifact.with_name("stage.json")
            args.extend(self.command("distribution", path, report))
        self.assertEqual(self.run_rollup(args, 0)["status"], "PASS")
        self.assertEqual(self.run_rollup(args[:-3], 2)["status"], "INCOMPLETE")

        def issue():
            command_args = [*args[:-3], *self.command("distribution", path, report)]
            return self.run_rollup(command_args, 1)["targets"][target]["issues"]

        original = hashes[documents[-1]]
        hashes[documents[-1]] = "0" * 64
        self.assertIn("release_documents", issue())
        hashes[documents[-1]] = original
        build = report["source_checkout"]["binary_build_source"]
        build["archive_sha256"] = "9" * 64
        self.assertIn("source_archive", issue())
        build["archive_sha256"] = "8" * 64
        helper = report["verified"]["native_dependencies"]["ndms-script-host"]
        helper["maximum_glibc_symbol_version"] = "2.34"
        self.assertEqual(issue(), ["glibc_symbols"])
        helper["maximum_glibc_symbol_version"] = "2.28"
        report["local_check"]["status"] = "FAIL"
        self.assertIn("local_payload", issue())

    def test_preserves_notice_inventory_and_verifies_packaged_runtime(self):
        target = "x86_64-unknown-linux-gnu"
        artifact, reports = self.build_receipts(target)
        header = bytearray(64)
        header[:20] = artifact.read_bytes()
        names = b"\0.digest_md5\0.shstrtab\0"
        sections = 64 + 16 + len(names)
        struct.pack_into("<Q", header, 40, sections)
        struct.pack_into("<HHH", header, 58, 64, 3, 2)
        table = bytearray(3 * 64)
        struct.pack_into("<I", table, 64, 1)
        struct.pack_into("<QQ", table, 64 + 24, 64, 16)
        struct.pack_into("<QQ", table, 128 + 24, 80, len(names))
        runtime = bytes(header) + bytes(16) + names + table
        embedded = runtime[:64] + b"x" * 16 + runtime[80:]
        artifact.write_bytes(embedded + b"hsqs")
        runtime_receipt = {"file": "runtime-x86_64", "notice_review": "REQUIRED",
                           "sha256": hashlib.sha256(runtime).hexdigest()}
        reports["artifact"].update(appimage_runtime=runtime_receipt, sha256=sha256(artifact))
        reports["device"]["artifact_sha256"] = sha256(artifact)
        inventory = reports["distribution"]["notice_inventory"]
        inventory["cargo"][0].update(origin={"source": "registry+fixture"}, review_status="REQUIRED")
        result = self.run_rollup(self.arguments(artifact, reports), 2)["targets"][target]
        embedded_digest = hashlib.sha256(embedded).hexdigest()
        self.assertEqual(result["artifact"]["appimage_runtime"],
                         {**runtime_receipt, "embedded_sha256": embedded_digest, "payload_verified": True})
        self.assertEqual(result["distribution"]["notice_inventory"], inventory)
        self.assertEqual(result["distribution"]["status"], "UNRESOLVED")

        swapped = embedded[:65] + b"y" + embedded[66:]
        artifact.write_bytes(swapped + b"hsqs")
        reports["artifact"]["sha256"] = sha256(artifact)
        reports["device"]["artifact_sha256"] = sha256(artifact)
        runtime_receipt["embedded_sha256"] = embedded_digest
        self.assertIn("checksum differs from the artifact receipt", self.run_rollup(self.arguments(artifact, reports), 1))

        swapped = embedded[:16] + b"y" + embedded[17:]
        artifact.write_bytes(swapped + b"hsqs")
        reports["artifact"]["sha256"] = sha256(artifact)
        reports["device"]["artifact_sha256"] = sha256(artifact)
        self.assertIn("checksum differs from the recorded source", self.run_rollup(self.arguments(artifact, reports), 1))

        artifact.unlink()
        result = self.run_rollup(self.arguments(artifact, reports), 2)["targets"][target]
        self.assertEqual(result["artifact"]["appimage_runtime"], {**runtime_receipt, "payload_verified": False})
        self.assertIn("artifact_file_missing", result["gaps"])

    def test_skip_missing_artifact_nix_and_emulation_are_gaps(self):
        target = "x86_64-unknown-linux-gnu"
        artifact, reports = self.build_receipts(target)
        artifact.unlink()
        reports["artifact"].pop("manifest_sha256")
        device = reports["device"]
        device["checks"]["nix_launch"].pop("nix_output")
        device["environment"]["execution"] = "EMULATED"
        device["checks"].pop("record_midi")
        device["checks"]["record_audio"] = {"status": "SKIP", "reason": "device disconnected"}
        result = self.run_rollup(self.arguments(artifact, reports), 2)["targets"][target]
        self.assertCountEqual(result["gaps"], ["physical_native_device_run_missing", "artifact_file_missing",
                                              "artifact_manifest_binding_missing", "nix_output_identity_missing",
                                              "device:nix_launch:NOT RUN", "device:record_midi:NOT RUN",
                                              "device:record_audio:SKIP"])
        self.assertEqual(result["device"]["checks"]["record_audio"]["reason"], "device disconnected")

    def test_rejects_conflicting_target_version_and_integrity(self):
        target = "x86_64-unknown-linux-gnu"
        artifact, reports = self.build_receipts(target)
        args = self.arguments(artifact, reports)
        for case, error in (([args[0], args[1], "0" * 64], "checksum mismatch"),
                            (args[:3] * 2, "duplicate receipt")):
            self.assertIn(error, self.run_rollup(case, 1))
        for category, update, error in (
            ("artifact", {"target": "unknown"}, "unknown target"),
            ("project", {"version": "99.0.0"}, "version mismatch"),
            ("project", {"manifest_sha256": "5" * 64}, "checksums conflict"),
            ("device", {"artifact_sha256": "6" * 64}, "checksums conflict"),
            ("device", {"evidence": {}}, "without a verified evidence file"),
        ):
            with self.subTest(category=category, update=update):
                changed = {**reports, category: {**reports[category], **update}}
                self.assertIn(error, self.run_rollup(self.arguments(artifact, changed), 1))
        capture = artifact.with_name("capture.txt")
        original = capture.read_bytes()
        capture.write_bytes(b"altered capture")
        self.assertIn("checksum mismatch: capture.txt", self.run_rollup(self.arguments(artifact, reports), 1))
        capture.write_bytes(original)
        args = self.arguments(artifact, reports)
        artifact.write_bytes(b"different")
        self.assertIn("checksum mismatch", self.run_rollup(args, 1))

    def test_missing_declared_capture_and_nix_files_are_gaps(self):
        target = "x86_64-unknown-linux-gnu"
        artifact, reports = self.build_receipts(target)
        device = reports["device"]
        launch = device["checks"]["nix_launch"]
        artifact.with_name("capture.txt").unlink()
        missing = artifact.with_name(launch["nix_output"]) / "bin/ndms-plugin-scan"
        missing.unlink()
        result = self.run_rollup(self.arguments(artifact, reports), 2)["targets"][target]
        self.assertIn("device_evidence_missing:capture.txt", result["gaps"])
        self.assertIn(f"nix_output_file_missing:{missing.relative_to(artifact.parent)}", result["gaps"])
        for check in ("record_audio", "nix_launch"):
            self.assertEqual(result["device"]["checks"][check]["status"], "NOT RUN")
            self.assertEqual(result["device"]["checks"][check]["reported_status"], "PASS")
        self.assertNotIn("nix_output", result["device"])

    def test_nix_capture_must_match_package_source_and_native_executables(self):
        target = "aarch64-unknown-linux-gnu"
        artifact, reports = self.build_receipts(target)
        device = reports["device"]
        output = artifact.with_name(device["checks"]["nix_launch"]["nix_output"])
        self.capture_nix(device, output, reports["distribution"], checkout_commit="0" * 40)
        self.assertIn("different output or source", self.run_rollup(self.arguments(artifact, reports), 1))
        lock = output / "share/ndms/Cargo.lock"
        good_lock = lock.read_bytes()
        lock.write_bytes(b"different lock")
        self.capture_nix(device, output, reports["distribution"])
        self.assertIn("checksum mismatch: share/ndms/Cargo.lock", self.run_rollup(self.arguments(artifact, reports), 1))
        lock.write_bytes(good_lock)
        for data in (None, b"arbitrary bytes"):
            path = output / "bin/ndms-plugin-host"
            if data is None:
                self.write_elf(path, "x86_64")
            else:
                path.write_bytes(data)
            self.capture_nix(device, output, reports["distribution"])
            self.assertIn("not an ELF program for aarch64: ndms-plugin-host",
                          self.run_rollup(self.arguments(artifact, reports), 1))

    def test_nix_notices_must_match_reconciled_package(self):
        target = "x86_64-unknown-linux-gnu"
        artifact, reports = self.build_receipts(target)
        launch = reports["device"]["checks"]["nix_launch"]
        output = artifact.with_name(launch["nix_output"])
        resources = output / "share/ndms"
        args = self.arguments(artifact, reports)
        for name in ("LICENSE", "AUTHORS", "notices/fixture-1.0.0/LICENSE", "notices/OFL.txt"):
            with self.subTest(name=name):
                path = resources / name
                original = path.read_bytes()
                path.unlink()
                result = self.run_rollup(args, 2)["targets"][target]
                self.assertIn(f"nix_output_file_missing:{path.relative_to(artifact.parent)}", result["gaps"])
                path.write_bytes(b"substituted")
                self.assertIn("checksum mismatch", self.run_rollup(args, 1))
                path.write_bytes(original)
        index = resources / "notices.json"
        metadata = json.loads(index.read_bytes())
        for key in ("bundled_font_notices", "cargo_normal_and_build_dependencies"):
            index.write_text(json.dumps({**metadata, key: []}))
            self.assertIn("Nix notice", self.run_rollup(args, 1))
        index.write_text(json.dumps(metadata))
        del reports["distribution"]["notice_inventory"]
        result = self.run_rollup(self.arguments(artifact, reports), 2)["targets"][target]
        self.assertIn("nix_notice_metadata_missing", result["gaps"])

    def test_failed_local_payload_check_cannot_complete_target(self):
        target = "x86_64-pc-windows-msvc"
        artifact, reports = self.build_receipts(target)
        reports["distribution"]["local_check"] = {"status": "FAIL", "issues": ["cargo_notices_missing"]}
        result = self.run_rollup(self.arguments(artifact, reports), 2)["targets"][target]
        self.assertIn("local_payload_check_failed", result["gaps"])

    def test_legacy_nix_export_does_not_verify_a_launch(self):
        target = "x86_64-unknown-linux-gnu"
        artifact, reports = self.build_receipts(target)
        device = reports["device"]
        device["checks"]["nix_launch"].pop("nix_output")
        legacy = artifact.with_name("nix-export")
        legacy.write_bytes(b"some file")
        device["nix_export"] = {"file": legacy.name, "sha256": sha256(legacy)}
        result = self.run_rollup(self.arguments(artifact, reports), 2)["targets"][target]
        self.assertIn("nix_output_identity_missing", result["gaps"])
        self.assertIn("device:nix_launch:NOT RUN", result["gaps"])
        legacy.unlink()
        result = self.run_rollup(self.arguments(artifact, reports), 2)["targets"][target]
        self.assertIn("nix_export_missing", result["gaps"])

    def test_rollup_rejects_inconsistent_ledger_rows(self):
        operations = (ROOT / "docs/verification/operations.md").read_text(encoding="utf-8")
        features = (ROOT / "docs/verification/features.md").read_text(encoding="utf-8")
        row = next(line for line in operations.splitlines() if line.startswith("| P01.01"))
        for content, feature, reason in (
            (operations.replace(row + "\n", ""), False, "summary disagrees"),
            (operations.replace(row, f"{row}\n{row}"), False, "duplicate ID"),
            (operations.replace(row, row.replace("| PASS |", "| MAGIC |")), False, "unknown status"),
            (operations.replace(row, row.replace("| PASS |", "| SKIP |")), False, "summary disagrees"),
            (operations.replace(row, row.rsplit("|", 2)[0] + "| — |"), False, "without an evidence link"),
            (features.replace("[F0031 ", "[F0001 ").replace("FEATURES.md#L31)", "FEATURES.md#L1)"),
             True, "pinned feature inventory"),
        ):
            with self.subTest(reason=reason):
                path = self.root / "changed.md"
                path.write_text(content, encoding="utf-8")
                with self.assertRaisesRegex(ValueError, reason):
                    ledger(path, feature)

    def test_ledger_counts_explicit_skip_separately(self):
        path = self.root / "operations.md"
        lines = (ROOT / "docs/verification/operations.md").read_text(encoding="utf-8").splitlines()
        for i, line in enumerate(lines):
            if "PASS 259 件" in line:
                lines[i] = line.replace("PASS 259 件", "PASS 258 件、SKIP 1 件")
            elif line.startswith("| 工程 "):
                lines[i] = line + " SKIP |"
            elif line.startswith("| [P01"):
                lines[i] = line.replace("| 10 |", "| 9 |") + " 1 |"
            elif line.startswith("| [P"):
                lines[i] = line + " 0 |"
            elif line.startswith("| P01.01 "):
                lines[i] = line.replace("| PASS |", "| SKIP |")
        path.write_text("\n".join(lines), encoding="utf-8")
        result = ledger(path, False)
        self.assertEqual(result["items"]["P01.01"], "SKIP")
        self.assertEqual(result["counts"]["SKIP"], 1)
        self.assertEqual(result["counts"]["PASS"], 258)

    def test_saved_artifact_cannot_claim_manifest_from_different_stage(self):
        target = "x86_64-pc-windows-msvc"
        stage = self.root / "stage"
        _, resources = layout(stage, "windows")
        resources.mkdir(parents=True)
        (resources / "package.json").write_text("staged", encoding="utf-8")
        artifact = self.root / "setup.exe"

        def command(executable, *args):
            if executable == "makensis":
                artifact.write_bytes(b"synthetic installer")
            elif executable == "7z":
                extracted = Path(next(arg[2:] for arg in args if arg.startswith("-o")))
                (extracted / "licenses").mkdir()
                (extracted / "licenses/package.json").write_text("different", encoding="utf-8")
            else:
                self.fail(f"Unexpected command {executable}")

        with patch("package.command", side_effect=command), patch("package.verify_package") as verify:
            with self.assertRaisesRegex(ValueError, "manifest differs"):
                container(target, stage, artifact, None, {"version": self.version})
            verify.assert_not_called()
