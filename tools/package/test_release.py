# SPDX-License-Identifier: AGPL-3.0-only

import contextlib
import hashlib
import io
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

import release
from inventory import release_documents, release_version
from native import command
from package import (
    ARTIFACT_CONTENT_CHECKS, FORMATS, MANIFEST, ROOT, STAGE_NAMES, TARGETS, artifact_name, file_names, layout, sha256,
)
from source_build import ARCHIVE, METHOD, cargo_args


class ReleaseTest(unittest.TestCase):
    """Synthetic packages stand in for the builds, and the real rollup judges them."""

    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        self.output = self.root / "release"
        self.version = release_version(ROOT)
        self.tag = f"v{self.version}"
        self.head = command("git", "rev-parse", "HEAD", cwd=ROOT).decode().strip()
        self.built, self.broken, self.unavailable = [], set(), {}

    def tool(self, _log, name, *args, stdout=None):
        args = [str(arg) for arg in args]
        if args[0] == "source":
            Path(args[1]).mkdir()
            (Path(args[1]) / ARCHIVE).write_bytes(b"synthetic source")
        elif name == "package.py":
            self.assertEqual(args[:4], ["build", "--from-source", "--source-archive",
                                        str(self.output / "source" / ARCHIVE)])
            target, folder = args[-2], Path(args[-1])
            self.built.append(args)
            folder.mkdir()
            if target in self.broken:
                raise subprocess.CalledProcessError(1, name)
            self.package(target, folder)
        else:
            self.assertEqual(name, "check_distribution.py")
            self.assertEqual(args[-2:], ["--check-local", self.tag])
            target, stage, digest = args[0], Path(args[1]), args[2]
            stdout.write(json.dumps(self.distribution(target, stage, digest)).encode())

    def package(self, target, folder):
        kind, arch = TARGETS[target]
        _, resources = layout(folder / STAGE_NAMES[kind], kind)
        resources.mkdir(parents=True)
        (resources / MANIFEST).write_text(f"synthetic {target}")
        manifest = sha256(resources / MANIFEST)
        artifact = folder / artifact_name(target, self.version)
        artifact.write_bytes(b"\x7fELF\x02\x01\x01\x00AI\x02" + bytes(7)
                             + {"x86_64": 62, "aarch64": 183}.get(arch, 0).to_bytes(2, "little") + target.encode())
        receipt = {"artifact": artifact.name, "target": target, "version": self.version, "manifest_sha256": manifest,
                   "contents_check": ARTIFACT_CONTENT_CHECKS[kind], "sha256": sha256(artifact)}
        if kind == "macos":
            receipt["macos_ad_hoc_signing"] = {
                "status": "PASS", "pre_sign_manifest_sha256": manifest,
                "signed_files": {"Contents/MacOS/ndms": "2" * 64, "Contents/Resources/package.json": manifest}}
        (folder / "artifact.json").write_text(json.dumps(receipt))

    def distribution(self, target, stage, manifest):
        kind, arch = TARGETS[target]
        documents = {name: hashlib.sha256(command("git", "show", f"{self.head}:{name}", cwd=ROOT)).hexdigest()
                     for name in release_documents(self.version)}
        native = {"architecture": arch, "linked_libraries": ["libstub"]}
        if kind == "linux":
            native["maximum_glibc_symbol_version"] = "2.28"
        return {
            "target": target, "version": self.version, "manifest_sha256": manifest, "status": "UNRESOLVED",
            "verified": {"payload_files": 6, "native_dependencies": dict.fromkeys(file_names(kind), native)},
            "unresolved": {"distribution_evidence_missing": ["published_update_destination"]},
            "local_check": {"status": "PASS", "issues": [], "tag": self.tag, "release_documents_sha256": documents},
            "source_checkout": {
                "checkout_commit": self.head, "cargo_lock_sha256": sha256(ROOT / "Cargo.lock"),
                "binary_build_source": {
                    "method": METHOD, "commit": self.head, "command": cargo_args(target),
                    "archive_sha256": hashlib.sha256(b"synthetic source").hexdigest(),
                    "executables": dict.fromkeys(file_names(kind), "e" * 64)},
            },
        }

    def run_release(self, *options, tag=None):
        printed = io.StringIO()
        with (patch.object(sys, "argv", ["release.py", tag or self.tag, str(self.output), *options]),
              patch.object(release, "tool", self.tool),
              patch.object(release, "missing", lambda target, *_: self.unavailable.get(target, [])),
              contextlib.redirect_stdout(printed), contextlib.redirect_stderr(printed)):
            return release.main(), printed.getvalue()

    def report(self):
        return json.loads((self.output / "report.json").read_text())

    def test_one_run_builds_six_packages_and_drafts_the_release_from_the_english_note(self):
        code, printed = self.run_release()
        self.assertEqual(code, 0, printed)
        self.assertEqual([args[-2] for args in self.built], list(TARGETS))
        folder = self.output / "draft"
        draft = json.loads((folder / "release.json").read_text())
        note = (ROOT / f"docs/release-notes/{self.version}.en.md").read_text(encoding="utf-8")
        body = (folder / draft["body_file"]).read_text(encoding="utf-8")
        self.assertIn("](docs/workspace.md)", note)
        self.assertEqual(re.sub(rf"\]\(https://github\.com/geekjapan/NDMS/blob/{self.tag}/", "](", body), note)
        self.assertNotRegex(body, r"\]\((?!https:)")
        self.assertEqual((draft["tag_name"], draft["target_commitish"], draft["draft"], draft["publication_status"]),
                         (self.tag, self.head, True, "LOCAL ONLY"))

        names = [asset["name"] for asset in draft["assets"]]
        packages = [artifact_name(target, self.version) for target in TARGETS]
        receipts = [f"NDMS-{self.version}-{target}.artifact.json" for target in TARGETS if target.endswith("darwin")]
        self.assertEqual(sorted(names), sorted(packages + receipts))
        self.assertEqual({path.name for path in folder.iterdir()}, {*names, "SHA256SUMS", "body.md", "release.json"})
        for asset in draft["assets"]:
            path = folder / asset["name"]
            self.assertEqual((asset["sha256"], asset["size"]), (sha256(path), path.stat().st_size))
        self.assertEqual((folder / "SHA256SUMS").read_text().splitlines(),
                         [f"{asset['sha256']}  {asset['name']}" for asset in draft["assets"]])
        self.assertEqual({FORMATS[kind][1] for kind, _ in TARGETS.values()}, {".dmg", "-Setup.exe", ".AppImage"})
        self.assertEqual(self.run_release()[0], 1)

    def test_targets_from_several_machines_join_in_one_folder(self):
        mac = [target for target in TARGETS if target.endswith("darwin")]
        self.unavailable = {target: ["needs macOS"] for target in mac}
        code, printed = self.run_release()
        self.assertEqual(code, 2)
        self.assertIn("needs macOS", printed)
        self.assertFalse((self.output / "draft").exists())
        rows = self.report()["targets"]
        self.assertEqual({target for target, row in rows.items() if row["status"] == "NOT RUN"}, set(mac))
        self.built.clear()
        self.unavailable = {}
        self.assertEqual(self.run_release()[0], 0)
        self.assertEqual([args[-2] for args in self.built], mac)

    def test_a_failed_or_changed_package_gives_no_draft(self):
        broken = "x86_64-pc-windows-msvc"
        self.broken = {broken}
        code, printed = self.run_release()
        self.assertEqual(code, 1)
        self.assertIn(f"{broken}.log", printed)
        self.assertEqual({target for target, row in self.report()["targets"].items() if row["status"] == "FAIL"}, {broken})
        self.broken = set()
        # The unfinished folder is left for a look.
        self.assertEqual(self.run_release()[0], 1)
        (self.output / broken).rmdir()
        artifact = self.output / "x86_64-apple-darwin" / artifact_name("x86_64-apple-darwin", self.version)
        original = artifact.read_bytes()
        artifact.write_bytes(original + b"changed")
        self.assertEqual(self.run_release()[0], 1)
        artifact.write_bytes(original)
        archive = self.output / "source" / ARCHIVE
        archive.write_bytes(b"another source")
        self.assertEqual(self.run_release()[0], 1)
        self.assertIn("source_archive", self.report()["targets"]["x86_64-apple-darwin"]["issues"])
        self.assertFalse((self.output / "draft").exists())
        archive.write_bytes(b"synthetic source")
        self.assertEqual(self.run_release()[0], 0)

    def test_options_reach_only_their_target_and_wrong_tags_stop(self):
        self.assertEqual(self.run_release(tag=self.tag + "-rc")[0], 1)
        self.assertFalse(self.output.exists())
        self.assertEqual(self.run_release("--sysroot", "riscv64", "/x")[0], 1)
        linux = "aarch64-unknown-linux-gnu"
        code, _ = self.run_release("--target", linux, "--sysroot", linux, "/sysroot", "--appimage-runtime", linux, "/runtime")
        self.assertEqual(code, 2)
        self.assertEqual(self.built, [["build", "--from-source", "--source-archive", str(self.output / "source" / ARCHIVE),
                                       "--sysroot", "/sysroot", "--appimage-runtime", "/runtime", linux,
                                       str(self.output / linux)]])

    def test_this_machine_says_what_it_lacks(self):
        with patch("release.shutil.which", return_value=None):
            for target, (kind, _) in TARGETS.items():
                reasons = release.missing(target, {}, {})
                self.assertEqual([reason for reason in reasons if reason.startswith("missing tool")],
                                 [f"missing tool: {name}" for name in release.HOST_TOOLS[kind]])
        self.assertIn("needs macOS" if sys.platform != "darwin" else "missing Rust target: ",
                      "".join(release.missing("aarch64-apple-darwin", {}, {})) + "missing Rust target: ")

    def test_the_template_is_not_active_and_neither_tags_nor_publishes(self):
        template = (ROOT / "tools/package/release.yml").read_text(encoding="utf-8")
        commands = "\n".join(line for line in template.splitlines() if not line.lstrip().startswith("#"))
        self.assertIn("workflow_dispatch", commands)
        self.assertIn("tools/package/release.py", commands)
        for word in ("push:", "tags:", "gh release", "contents: write", "secrets."):
            self.assertNotIn(word, commands)
        self.assertFalse((ROOT / ".github/workflows/release.yml").exists())


if __name__ == "__main__":
    unittest.main()
