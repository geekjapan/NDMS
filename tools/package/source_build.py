# SPDX-License-Identifier: AGPL-3.0-only

"""Build the release binaries from exactly the Git source archive shipped with them."""

import hashlib
import os
from pathlib import Path
import shutil
import tarfile

from inventory import PACKAGES, sha256, source
from native import command, text

ARCHIVE = "NDMS-source.tar.gz"
METHOD = "cargo-release-from-archive-v1"


def verify_archive(repo, commit, archive, destination=None, *, assets=None):
    tracked = {}
    for line in command("git", "ls-tree", "--full-tree", "-rlz", commit, cwd=repo).split(b"\0"):
        if not line:
            continue
        info, name = line.split(b"\t", 1)
        mode, kind, oid, size = info.split()
        name = name.decode("utf-8")
        path = Path(name)
        if (kind != b"blob" or mode not in {b"100644", b"100755"} or path.anchor
                or ".." in path.parts or path.as_posix() != name or "\\" in name or ":" in name):
            raise ValueError(f"Unsupported Git source entry: {name}")
        tracked[name] = (int(size), oid, mode == b"100755")
    count = len(tracked)
    if "Cargo.lock" not in tracked:
        raise ValueError("Missing tracked Cargo.lock")
    try:
        with tarfile.open(archive, "r:gz") as stream:
            for item in stream:
                if item.isdir() and not item.size:
                    continue
                if not item.isfile() or item.name not in tracked:
                    raise ValueError(f"Unexpected source archive entry: {item.name}")
                size, oid, executable = tracked.pop(item.name)
                if item.size != size or bool(item.mode & 0o111) != executable:
                    raise ValueError(f"Source entry metadata differs: {item.name}")
                data = stream.extractfile(item).read()
                # Git's object ID covers the blob type, byte length and contents.
                digest = hashlib.new("sha1" if len(oid) == 40 else "sha256", usedforsecurity=False)
                digest.update(f"blob {size}\0".encode())
                digest.update(data)
                if digest.hexdigest().encode() != oid:
                    raise ValueError(f"Source entry differs from Git: {item.name}")
                if assets is not None and item.name in assets:
                    assets[item.name] = data
                if destination is not None:
                    path = destination / item.name
                    path.parent.mkdir(parents=True, exist_ok=True)
                    with path.open("xb") as output:
                        output.write(data)
                    if executable:
                        path.chmod(0o755)
    except (tarfile.TarError, EOFError) as error:
        raise ValueError("Invalid source archive") from error
    if tracked:
        raise ValueError(f"Missing source entry: {next(iter(tracked))}")
    return count


def cargo_args(target):
    return ["cargo", "build", "--release", "--offline", "--locked", "--target", target,
            *(arg for package in PACKAGES for arg in ("-p", package))]


def compile_source(repo, target, work, names):
    checkout = source(repo)
    if checkout["checkout_dirty"]:
        raise ValueError("Commit local source changes before building from source")
    commit = checkout["checkout_commit"]
    archive = work / ARCHIVE
    command("git", "-c", "core.autocrlf=false", "-c", "core.eol=lf", "archive",
            "--format=tar.gz", "-o", archive, commit, cwd=repo)
    extracted = work / "source"
    count = verify_archive(repo, commit, archive, extracted)
    # The Cargo output lock is released before we hash and copy the executables.
    target_dir = work / "target"
    target_dir.mkdir()
    rustc = shutil.which(os.environ.get("RUSTC") or "rustc")
    if rustc is None:
        raise ValueError("Cannot locate Rust compiler")
    rustc = os.path.abspath(rustc)
    args = cargo_args(target)
    record = {
        "method": METHOD, "command": args, "commit": commit, "source_files": count,
        "archive_sha256": sha256(archive),
        "rustc": text(rustc, "--version", cwd=extracted).strip(),
        "cargo": text("cargo", "--version", cwd=extracted).strip(),
    }
    env = {**os.environ, "RUSTC": rustc, "CARGO_BUILD_BUILD_DIR": str(target_dir)}
    command(*args, "--target-dir", target_dir, cwd=extracted, env=env)
    if checkout != source(repo):
        raise ValueError("Source checkout changed during compilation")
    binaries = target_dir / target / "release"
    record["executables"] = {name: sha256(binaries / name) for name in names}
    return binaries, archive, record


def verify_build(repo, target, checkout, archive, binaries, names, *, assets=None):
    build = checkout["binary_build_source"]
    if build == "UNVERIFIED":
        return None
    if (not isinstance(build, dict) or build.get("method") != METHOD or checkout["checkout_dirty"]
            or build.get("commit") != checkout["checkout_commit"]
            or build.get("command") != cargo_args(target)
            or not all(isinstance(build.get(tool), str) and build[tool].startswith(tool + " ")
                       for tool in ("rustc", "cargo"))
            or build.get("archive_sha256") != sha256(archive)
            or build.get("executables") != {name: sha256(binaries / name) for name in names}):
        raise ValueError("Package differs from the recorded local Cargo build")
    if verify_archive(repo, checkout["checkout_commit"], archive, assets=assets) != build.get("source_files"):
        raise ValueError("Source archive file count differs")
    return build
