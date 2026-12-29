# SPDX-License-Identifier: AGPL-3.0-only

import io
import os
import shutil
from pathlib import Path
import subprocess
import tarfile
import tempfile
import unittest
from unittest.mock import patch

from inventory import sha256, source
from source_build import ARCHIVE, compile_source, linux_toolchain, verify_build
from source_crates import CRATES, CRATES_IO, prepare_offline


def add_file(archive, name, data):
    item = tarfile.TarInfo(name)
    item.size = len(data)
    archive.addfile(item, io.BytesIO(data))


class SourceBuildTest(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory(prefix="ndms-source-build-")
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name).resolve()
        self.repo = self.root / "repo"
        self.repo.mkdir()
        cache = self.root / "cargo-home/registry/cache/index.crates.io-fixture"
        cache.mkdir(parents=True)
        self.crate = cache / "fixture-dep-1.0.0.crate"
        manifest = b'[package]\nname = "fixture-dep"\nversion = "1.0.0"\nedition = "2024"\n'
        with tarfile.open(self.crate, "w:gz") as archive:
            add_file(archive, "fixture-dep-1.0.0/Cargo.toml", manifest)
            add_file(archive, "fixture-dep-1.0.0/src/lib.rs", b"pub fn value() -> u8 { 42 }")
        (self.repo / "Cargo.toml").write_text(
            '[workspace]\n'
            '[package]\nname = "fixture-app"\nversion = "1.0.0"\nedition = "2024"\n'
            '[dependencies]\nfixture-dep = "=1.0.0"\n', encoding="utf-8"
        )
        (self.repo / "Cargo.lock").write_text(
            f'version = 4\n[[package]]\nname = "fixture-app"\nversion = "1.0.0"\n'
            f'dependencies = ["fixture-dep"]\n[[package]]\nname = "fixture-dep"\nversion = "1.0.0"\n'
            f'source = "{CRATES_IO}"\nchecksum = "{sha256(self.crate)}"\n',
            encoding="utf-8",
        )
        (self.repo / "src").mkdir()
        (self.repo / "src/main.rs").write_text(
            'fn main() { assert_eq!(env!("AWS_LC_SYS_USE_SYSTEM"), "0"); '
            'println!("{}", fixture_dep::value()); }', encoding="utf-8"
        )
        settings = patch.dict(os.environ, {
            "CARGO_HOME": str(self.root / "cargo-home"), "CARGO_NET_OFFLINE": "true",
            "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull,
        })
        settings.start()
        self.addCleanup(settings.stop)
        packages = patch("source_build.PACKAGES", ("fixture-app",))
        packages.start()
        self.addCleanup(packages.stop)
        git = ["git", "-c", f"core.hooksPath={os.devnull}", "-c", "commit.gpgSign=false"]
        subprocess.run([*git, "init", "-q", "--template="], cwd=self.repo, check=True)
        subprocess.run([*git, "add", "."], cwd=self.repo, check=True)
        subprocess.run([
            *git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "Fixture",
        ], cwd=self.repo, check=True)
        (self.repo / "untracked-local-data").write_bytes(b"must not ship")
        version = subprocess.check_output(["rustc", "-vV"], cwd=self.repo, text=True)
        self.target = next(line.removeprefix("host: ") for line in version.splitlines() if line.startswith("host: "))
        self.names = ["fixture-app.exe" if os.name == "nt" else "fixture-app"]

    def build(self, name, **options):
        work = self.root / name
        work.mkdir()
        return compile_source(self.repo, self.target, work, self.names, **options)

    def verify(self, binaries, archive, record):
        return verify_build(self.repo, self.target, {**source(self.repo), "binary_build_source": record},
                            archive, {name: sha256(binaries / name) for name in self.names})

    def test_builds_from_bundled_dependency_and_detects_tampering(self):
        binaries, archive, record = self.build("first")
        executable = binaries / self.names[0]
        self.assertEqual(subprocess.check_output([executable], cwd=self.root).strip(), b"42")
        self.assertEqual(self.verify(binaries, archive, record)["locked_crates"], 1)
        self.assertEqual(self.build("second")[2]["archive_sha256"], record["archive_sha256"])
        name = f"{CRATES}/{self.crate.name}"
        tampered = self.root / "tampered.tar.gz"
        with tarfile.open(archive) as original, tarfile.open(tampered, "w:gz") as replaced:
            self.assertNotIn("untracked-local-data", original.getnames())
            self.assertEqual(original.extractfile(name).read(), self.crate.read_bytes())
            for member in original:
                if member.name == name:
                    add_file(replaced, name, b"replaced dependency bytes")
                else:
                    replaced.addfile(member, original.extractfile(member) if member.isfile() else None)
        with self.assertRaisesRegex(ValueError, "Archived Cargo source differs from Cargo.lock"):
            self.verify(binaries, tampered, {**record, "archive_sha256": sha256(tampered)})

    def test_rebuild_uses_supplied_archive_without_cache_and_rechecks_every_crate(self):
        _, archive, first = self.build("first")
        self.crate.unlink()
        binaries, copied, record = self.build("offline", source_archive=archive)
        self.assertEqual(self.verify(binaries, copied, record)["archive_sha256"], first["archive_sha256"])
        self.assertEqual(subprocess.check_output([binaries / self.names[0]]).strip(), b"42")
        altered = self.root / "altered.tar.gz"
        with tarfile.open(archive) as original, tarfile.open(altered, "w:gz") as replaced:
            for member in original:
                if member.name.endswith(".crate"):
                    add_file(replaced, member.name, b"changed archive")
                else:
                    replaced.addfile(member, original.extractfile(member) if member.isfile() else None)
        with self.assertRaisesRegex(ValueError, "differs from Cargo.lock"):
            self.build("reject", source_archive=altered)

    def test_linux_sysroot_is_used_by_the_build_and_cannot_fall_back_to_host_libc(self):
        if self.target not in ("x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu"):
            self.skipTest("requires Linux GNU")
        gnu = self.target.replace("-unknown", "")
        if not shutil.which(gnu + "-gcc") or not shutil.which(gnu + "-g++"):
            self.skipTest("requires GNU target compilers")
        lib = Path("/usr/lib") / gnu
        if not (lib / "libc.so.6").is_file():
            self.skipTest("requires a multiarch sysroot")
        root = self.root / "empty"
        root.mkdir()
        with self.assertRaisesRegex(ValueError, "sysroot"):
            self.build("reject", sysroot=root)
        binaries, archive, record = self.build("native", sysroot=Path("/"))
        build = self.verify(binaries, archive, record)
        self.assertEqual(build["linux_sysroot"]["libc_sha256"], sha256(lib / "libc.so.6"))
        self.assertEqual(subprocess.check_output([binaries / self.names[0]]).strip(), b"42")

    def test_linux_sysroot_uses_the_requested_target_cxx_compiler(self):
        if self.target != "x86_64-unknown-linux-gnu" or not shutil.which("clang++"):
            self.skipTest("requires Linux x86_64 and Clang")
        if not shutil.which("x86_64-linux-gnu-gcc") or not shutil.which("x86_64-linux-gnu-ar"):
            self.skipTest("requires the GNU toolchain")
        key = "CXX_x86_64_unknown_linux_gnu"
        with patch.dict(os.environ, {key: "clang++"}):
            env, record = linux_toolchain(self.target, Path("/"), self.root)
        output = subprocess.check_output([env[key], "-P", "-E", "-x", "c++", "-"], input=b"__clang__\n")
        self.assertEqual(output.strip(), b"1")
        self.assertIn("clang", record["cxx"].lower())
        with patch.dict(os.environ, {key: "missing-cxx"}), self.assertRaisesRegex(ValueError, "missing-cxx"):
            linux_toolchain(self.target, Path("/"), self.root)

    def test_source_build_does_not_inherit_ancestor_cargo_overrides(self):
        config = self.root / ".cargo"
        config.mkdir()
        key = "AWS_LC_SYS_USE_SYSTEM_" + self.target.replace("-", "_")
        for name, override in (("config.toml", f'[env]\n{key} = "1"\n'),
                               ("config", 'paths = ["alternate"]\n')):
            with self.subTest(name=name):
                path = config / name
                path.write_text(override, encoding="utf-8")
                try:
                    with self.assertRaisesRegex(ValueError, "Cargo configuration"):
                        self.build(f"ancestor-{name}")
                finally:
                    path.unlink()

    def test_source_build_refuses_external_aws_lc(self):
        for index, key in enumerate(("SYSTEM_DIR", "SYSTEM_BINDINGS", "USE_SYSTEM",
                                     "USE_SYSTEM_" + self.target.replace("-", "_"))):
            with self.subTest(key=key), patch.dict(os.environ, {"AWS_LC_SYS_" + key: "1"}):
                with self.assertRaisesRegex(ValueError, "bundled AWS-LC"):
                    self.build(f"external-{index}")

    def test_cache_must_contain_exact_locked_bytes(self):
        self.crate.unlink()
        with self.assertRaisesRegex(ValueError, "Missing or changed locked Cargo archive"):
            self.build("missing")
        self.crate.write_bytes(b"wrong version or altered cache entry")
        with self.assertRaisesRegex(ValueError, "Missing or changed locked Cargo archive"):
            self.build("corrupt")
        for name in ("missing", "corrupt"):
            self.assertFalse((self.root / name / ARCHIVE).exists())

    def test_rejects_path_traversal_even_if_the_lock_matches(self):
        bundle = self.root / "bundle"
        (bundle / CRATES).mkdir(parents=True)
        crate = bundle / CRATES / self.crate.name
        with tarfile.open(crate, "w:gz") as archive:
            add_file(archive, "fixture-dep-1.0.0/../../escaped", b"outside")
        (bundle / "Cargo.lock").write_text(
            (self.repo / "Cargo.lock").read_text().replace(sha256(self.crate), sha256(crate)), encoding="utf-8"
        )
        with self.assertRaisesRegex(ValueError, "Unexpected crate path"):
            prepare_offline(bundle)
        self.assertFalse((bundle / "escaped").exists())
        self.assertFalse((bundle / ".ndms-offline").exists())


if __name__ == "__main__":
    unittest.main()
