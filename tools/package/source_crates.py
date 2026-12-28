# SPDX-License-Identifier: AGPL-3.0-only

"""Prepare Cargo's offline directory source from lock-checked .crate archives."""

import argparse
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import re
import tarfile
import tempfile
import tomllib

from inventory import sha256

CRATES = ".ndms-crates"
CONFIG = ".ndms-offline/config.toml"
CRATES_IO = "registry+https://github.com/rust-lang/crates.io-index"


def locked_crates(lock):
    crates = {}
    for package in tomllib.loads(lock.decode("utf-8")).get("package", []):
        if "source" not in package:
            continue
        if package["source"] != CRATES_IO:
            raise ValueError(f"Unsupported Cargo.lock source for {package['name']}")
        name, version = package["name"], package["version"]
        if not re.fullmatch(r"[a-zA-Z0-9_-]+", name) or not re.fullmatch(r"[a-zA-Z0-9.+-]+", version):
            raise ValueError("Invalid locked crate name or version")
        filename = f"{name}-{version}.crate"
        checksum = package.get("checksum", "")
        if filename in crates or not re.fullmatch(r"[0-9a-f]{64}", checksum):
            raise ValueError(f"Duplicate locked crate or invalid checksum: {filename}")
        crates[filename] = checksum
    return crates


def cache_crate(filename, checksum):
    cache = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo")) / "registry/cache"
    for pattern in ("index.crates.io-*", "github.com-*"):
        for directory in sorted(cache.glob(pattern)):
            path = directory / filename
            if path.is_file() and not path.is_symlink() and sha256(path) == checksum:
                return path
    raise ValueError(f"Missing or changed locked Cargo archive: {filename}")


def unpack_crate(archive, checksum, vendor):
    if archive.is_symlink() or not archive.is_file() or sha256(archive) != checksum:
        raise ValueError(f"Missing or changed locked Cargo archive: {archive.name}")
    root = vendor / archive.stem
    root.mkdir()
    files = {}
    try:
        with tarfile.open(archive, "r:gz") as stream:
            for item in stream:
                path = PurePosixPath(item.name)
                if (not path.parts or path.parts[0] != root.name or ".." in path.parts
                        or path.as_posix() != item.name or "\\" in item.name or ":" in item.name):
                    raise ValueError(f"Unexpected crate path in {archive.name}: {item.name}")
                if item.isdir() and not item.size:
                    continue
                relative = path.relative_to(root.name).as_posix()
                if not item.isfile() or relative in {".", ".cargo-checksum.json"}:
                    raise ValueError(f"Unexpected crate entry in {archive.name}: {item.name}")
                output = root / relative
                output.parent.mkdir(parents=True, exist_ok=True)
                with output.open("xb") as file:
                    data = stream.extractfile(item).read()
                    file.write(data)
                if item.mode & 0o111:
                    output.chmod(0o755)
                files[relative] = hashlib.sha256(data).hexdigest()
    except (tarfile.TarError, EOFError) as error:
        raise ValueError(f"Invalid locked Cargo archive: {archive.name}") from error
    if "Cargo.toml" not in files:
        raise ValueError(f"Missing Cargo.toml in locked Cargo archive: {archive.name}")
    (root / ".cargo-checksum.json").write_text(
        json.dumps({"package": checksum, "files": files}, sort_keys=True), encoding="utf-8"
    )


def prepare_offline(root):
    # Cargo also discovers paths and target-specific environment overrides above the build directory.
    root = root.resolve()
    for ancestor in (root, *root.parents):
        for name in ("config", "config.toml"):
            config = ancestor / ".cargo" / name
            if config.exists() or config.is_symlink():
                raise ValueError(f"External Cargo configuration found: .cargo/{name}. Use a clean temporary directory.")
    crates = locked_crates((root / "Cargo.lock").read_bytes())
    archived = root / CRATES
    if archived.is_symlink() or (archived.exists() and not archived.is_dir()):
        raise ValueError("Invalid bundled Cargo archive directory")
    entries = {path.name for path in archived.iterdir()} if archived.is_dir() else set()
    if entries != crates.keys():
        raise ValueError("Bundled Cargo archives differ from Cargo.lock")
    config = root / CONFIG
    if config.parent.exists() or config.parent.is_symlink():
        raise ValueError(f"Offline Cargo directory already exists: {config.parent.name}")
    with tempfile.TemporaryDirectory(prefix=".ndms-offline-", dir=root) as scratch:
        prepared = Path(scratch) / config.parent.name
        vendor = prepared / "vendor"
        vendor.mkdir(parents=True)
        for filename, checksum in crates.items():
            unpack_crate(archived / filename, checksum, vendor)
        (prepared / config.name).write_text(
            '[source.crates-io]\nreplace-with = "ndms-offline"\n'
            '[source.ndms-offline]\ndirectory = ".ndms-offline/vendor"\n'
            '[net]\noffline = true\n'
            '[env]\nAWS_LC_SYS_USE_SYSTEM = { value = "0", force = true }\n',
            encoding="utf-8",
        )
        prepared.rename(config.parent)
    return len(crates)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.parse_args()
    try:
        print(f"Prepared {prepare_offline(Path(__file__).resolve().parents[2])} crates. Use cargo --config {CONFIG}.")
    except (OSError, ValueError) as error:
        parser.exit(1, f"{error}\n")
