# SPDX-License-Identifier: AGPL-3.0-only
"""Exercise the desktop handoff with a private update.py store and synthetic executables."""

import json
import platform
from pathlib import Path
import subprocess
import time
import sys
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
TOOLS = HERE.parents[4] / "tools/package"
sys.path.insert(0, str(TOOLS))
import package
import update

TARGET = f"{platform.machine()}-unknown-linux-gnu"


@unittest.skipUnless(sys.platform == "linux" and TARGET in package.TARGETS, "Linux update sandbox")
class DesktopUpdate(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.base = Path(scratch.name)
        self.root = self.base / "sandbox"
        self.old, self.active = self.package("0.1.0")
        update.initialize(self.root, TARGET, self.old, self.active)
        self.new, self.digest = self.package("0.2.0")
        self.snapshot = self.base / "project.nota"
        self.snapshot.write_bytes(b"untouched project")
        self.addCleanup(lambda: self.assertEqual(self.snapshot.read_bytes(), b"untouched project"))

    def package(self, version, reported=None, probe=""):
        stage = self.base / version / "NDMS.AppDir"
        binaries, resources = package.layout(stage, "linux")
        binaries.mkdir(parents=True)
        resources.mkdir(parents=True)
        names = package.file_names("linux")
        for name in names:
            label = "ndms-cli" if name == "ndms" else name
            program = f"""
                #include <stdio.h>
                #include <string.h>
                #include <unistd.h>
                int main(int argc, char **argv) {{
                    if (argc == 2 && !strcmp(argv[1], "--version")) {{
                        {probe}
                        puts("{label} {reported or version}");
                        return 0;
                    }}
                    FILE *out = fopen({json.dumps(str(self.base / "restarted"))}, "w");
                    if (!out) return 1;
                    fprintf(out, "%s\\n", "{version}");
                    for (int i = 1; i < argc; ++i) fprintf(out, "%s\\n", argv[i]);
                    return fclose(out);
                }}
            """
            subprocess.run(["cc", "-x", "c", "-", "-o", binaries / name],
                           input=program, text=True, check=True)
        for name in ("LICENSE", "AUTHORS", "Cargo.lock"):
            (resources / name).write_text("synthetic")
        for name in package.LINUX_LAUNCH_ASSETS:
            (stage / name).write_text("fixture")
        (stage / "AppRun").chmod(0o755)
        manifest = resources / "package.json"
        document = {
            "schema_version": 1, "target": TARGET, "version": version,
            "dependencies": {name: package.inspect(binaries / name, package.TARGETS[TARGET]) for name in names},
            "source": {"cargo_lock_sha256": package.sha256(resources / "Cargo.lock")},
            "files": package.file_inventory(stage, manifest),
        }
        manifest.write_text(json.dumps(document))
        return stage, package.sha256(manifest)

    def command(self, step, digest=None, version="0.2.0", source=None):
        return [sys.executable, "-I", "-B", "-c", (HERE / "managed.py").read_text(), TOOLS,
                step, self.root, TARGET, self.active, "0.1.0", version, digest or self.digest, source or self.new]

    def run_step(self, step, expected=0, **kwargs):
        result = subprocess.run(self.command(step, **kwargs), capture_output=True, text=True, timeout=15)
        self.assertEqual(result.returncode, expected, result.stderr)
        return result.stdout.strip()

    def test_only_an_approved_exit_activates_the_checked_version(self):
        self.run_step("prepare")
        self.assertEqual(update.status(self.root)["active"], "0.1.0")
        self.assertIsNone(update.status(self.root)["pending"])
        self.run_step("apply")
        self.assertEqual(update.status(self.root)["active"], "0.2.0")
        self.assertEqual(update.status(self.root)["previous"], "0.1.0")
        self.run_step("apply", expected=1)
        self.assertEqual(update.rollback(self.root), "0.1.0")

    def test_restore_after_failed_restart_requires_the_same_pair(self):
        self.run_step("apply")
        self.run_step("restore", digest="d" * 64, expected=1)
        self.assertEqual(update.status(self.root)["active"], "0.2.0")
        self.run_step("restore")
        self.assertEqual(update.status(self.root)["active"], "0.1.0")

    def test_interruption_during_probe_leaves_active_intact_and_allows_retry(self):
        marker = self.base / "probe"
        probe = f'if (!access({json.dumps(str(marker))}, F_OK)) usleep(300000); ' \
                f'else {{fclose(fopen({json.dumps(str(marker))}, "w")); usleep(500000);}}'
        self.new, self.digest = self.package("0.3.0", probe=probe)
        with subprocess.Popen(self.command("apply", version="0.3.0")) as process:
            deadline = time.monotonic() + 10
            while not marker.exists() and process.poll() is None and time.monotonic() < deadline:
                time.sleep(0.01)
            process.kill()
            process.wait()
            self.assertTrue(marker.exists())
        self.assertEqual(update.status(self.root)["active"], "0.1.0")
        self.run_step("apply", version="0.3.0")
        self.assertEqual(update.status(self.root)["active"], "0.3.0")

    def image(self, current=None):
        stage = current or self.new
        payload = stage.parent / "payload"
        subprocess.run(["/usr/bin/mksquashfs", stage, payload, "-processors", "1", "-quiet",
                        "-no-progress", "-noappend"], check=True)
        header = bytearray((stage / "usr/bin/ndms-desktop").read_bytes())
        header[8:11] = b"AI\x02"
        image = self.base / ("current.AppImage" if current else "fixture.AppImage")
        image.write_bytes(header + payload.read_bytes())
        image.chmod(0o755)
        return image

    def test_standalone_requires_a_matching_mounted_image_and_rechecks_the_download(self):
        current = self.image(self.old)
        info = current.stat()
        self.root = current
        self.active = f"{info.st_dev}:{info.st_ino}"
        image = self.image()
        digest = package.sha256(image)
        original = package.sha256(current)

        def run(step, mount, expected):
            result = subprocess.run([*self.command(step, source=image, digest=digest), mount],
                                    text=True, capture_output=True, timeout=15)
            self.assertEqual(result.returncode, expected, result.stderr)
            self.assertEqual(package.sha256(current), original)
            return result.stdout.strip()

        run("unpack", self.new, 1)
        self.assertEqual(run("unpack", self.old, 0), digest)
        run("apply", self.old, 0)
        with image.open("ab") as stream:
            stream.write(b"changed")
        run("apply", self.old, 1)

    def test_unpack_only_the_approved_image_and_reject_truncation(self):
        image = self.image()
        self.run_step("unpack", digest="1" * 64, source=image, expected=1)
        complete = image.read_bytes()
        image.write_bytes(complete[:191])
        self.run_step("unpack", digest=package.sha256(image), source=image, expected=1)
        image.write_bytes(complete)
        manifest = self.run_step("unpack", digest=package.sha256(image), source=image)
        self.assertEqual(manifest, self.digest)
        self.assertEqual(update.status(self.root)["active"], "0.1.0")

    def test_bad_hash_wrong_version_and_replaced_payload_keep_the_current_app(self):
        self.run_step("prepare", digest="0" * 64, expected=1)
        self.run_step("prepare", version="0.3.0", expected=1)
        self.run_step("prepare")
        (self.new / "usr/bin/ndms").write_bytes(b"truncated")
        self.run_step("apply", expected=1)
        self.assertIsNone(update.status(self.root)["pending"])
        self.assertEqual(update.status(self.root)["active"], "0.1.0")

    def test_a_different_pending_update_is_never_overwritten(self):
        self.run_step("prepare")
        other, digest = self.package("0.3.0")
        update.stage(self.root, other, digest)
        self.run_step("apply", expected=1)
        self.assertEqual(update.status(self.root)["pending"], "0.3.0")
        self.assertEqual(update.status(self.root)["active"], "0.1.0")

    def test_version_probe_failure_does_not_activate_the_candidate(self):
        self.new, self.digest = self.package("0.3.0", reported="0.1.0")
        self.run_step("apply", version="0.3.0", expected=1)
        self.assertEqual(update.status(self.root)["active"], "0.1.0")
        self.assertIsNone(update.status(self.root)["pending"])


def make_fixture(directory, current, *, standalone=False):
    case = DesktopUpdate()
    case.base = Path(directory)
    old, active = case.package(current)
    if standalone:
        case.image(old)
    else:
        update.initialize(case.base / "sandbox", TARGET, old, active)
    case.new, _ = case.package("2.1.0")
    image = case.image()
    print(active, package.sha256(image))


if __name__ == "__main__":
    unittest.main()
