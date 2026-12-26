#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only

import argparse
from contextlib import contextmanager
import json
import os
from pathlib import Path
import re
import shutil
import sqlite3
import stat
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True

from package import BUNDLE_ID, MANIFEST, STAGE_NAMES, TARGETS, layout, sha256, smoke_versions, verify_package
from native import version


def ordinary(path, expected):
    metadata = path.lstat()
    if (not expected(metadata.st_mode)
            or getattr(metadata, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT):
        raise ValueError(f"Expected ordinary files and directories: {path}")


def check_tree(stage):
    def raise_error(error):
        raise error

    ordinary(stage, stat.S_ISDIR)
    for parent, directories, files in os.walk(stage, onerror=raise_error):
        for names, kind in ((directories, stat.S_ISDIR), (files, stat.S_ISREG)):
            for name in names:
                ordinary(Path(parent) / name, kind)


def digest_key(digest):
    if not isinstance(digest, str) or not re.fullmatch(r"[0-9a-f]{64}", digest):
        raise ValueError("Expected a 64-digit lowercase SHA-256 manifest checksum")
    return digest


def check_manifest(target, stage, digest):
    kind, _ = TARGETS[target]
    if stage.name != STAGE_NAMES[kind]:
        raise ValueError(f"Expected the NDMS stage directory {STAGE_NAMES[kind]}")
    check_tree(stage)
    _, resources = layout(stage, kind)
    if sha256(resources / MANIFEST) != digest_key(digest):
        raise ValueError("NDMS package manifest checksum differs from the trusted value")


def check_release(target, stage, digest):
    check_manifest(target, stage, digest)
    release = verify_package(target, stage)["version"]
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", release):
        raise ValueError("Expected a three-part numeric NDMS release version")
    return release


def payload_path(versions, target, digest):
    kind, _ = TARGETS[target]
    package_dir = versions / digest_key(digest)
    ordinary(package_dir, stat.S_ISDIR)
    return package_dir / STAGE_NAMES[kind]


def copy_release(versions, target, source, digest, active_version=None):
    check_manifest(target, source, digest)
    with tempfile.TemporaryDirectory(prefix=".staging-", dir=versions) as scratch:
        copy = Path(scratch) / source.name
        shutil.copytree(source, copy, symlinks=True)
        release = check_release(target, copy, digest)
        if active_version is not None and version(release) <= version(active_version):
            raise ValueError("NDMS update must be newer than the active release")
        destination = versions / digest
        if not os.path.lexists(destination):
            Path(scratch).rename(destination)
        else:
            check_release(target, payload_path(versions, target, digest), digest)
    return release


def initialize(root, target, source, digest):
    if root.resolve().is_relative_to(source.resolve()):
        raise ValueError("The update directory must be outside the source package")
    if os.path.lexists(root):
        raise FileExistsError(root)
    with tempfile.TemporaryDirectory(prefix=".ndms-", dir=root.parent) as scratch:
        namespace = Path(scratch)
        versions = namespace / "versions"
        versions.mkdir()
        release = copy_release(versions, target, source, digest)
        database = sqlite3.connect(namespace / "state.sqlite3")
        try:
            with database:
                database.execute("CREATE TABLE releases (digest TEXT PRIMARY KEY, version TEXT NOT NULL)")
                database.execute("CREATE TABLE state (target TEXT, active TEXT, pending TEXT, previous TEXT)")
                database.execute("INSERT INTO releases VALUES (?, ?)", (digest, release))
                database.execute("INSERT INTO state VALUES (?, ?, NULL, NULL)", (target, digest))
        finally:
            database.close()
        root.mkdir(mode=0o700)
        namespace.rename(root / BUNDLE_ID)
    return release


@contextmanager
def transaction(root):
    namespace = root / BUNDLE_ID
    versions = namespace / "versions"
    database_path = namespace / "state.sqlite3"
    for directory in (root, namespace, versions):
        ordinary(directory, stat.S_ISDIR)
    ordinary(database_path, stat.S_ISREG)
    # A writable connection without create protects against a missing or misplaced state file.
    database = sqlite3.connect(database_path.resolve().as_uri() + "?mode=rw", uri=True)
    try:
        with database:
            database.execute("BEGIN IMMEDIATE")
            rows = database.execute("SELECT target, active, pending, previous FROM state").fetchmany(2)
            if len(rows) != 1 or rows[0][0] not in TARGETS or rows[0][1] is None:
                raise ValueError("Invalid NDMS update state")
            yield database, versions, rows[0]
    finally:
        database.close()


def release_version(database, digest):
    if digest is None:
        return None
    row = database.execute("SELECT version FROM releases WHERE digest = ?", (digest_key(digest),)).fetchone()
    if not row or not isinstance(row[0], str) or not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", row[0]):
        raise ValueError("Invalid or missing NDMS release record")
    return row[0]


def status(root):
    with transaction(root) as (database, _, state):
        target, active, pending, previous = state
        return {"target": target, "active": release_version(database, active),
                "pending": release_version(database, pending), "previous": release_version(database, previous)}


def stage(root, source, digest):
    if root.resolve().is_relative_to(source.resolve()):
        raise ValueError("The update directory must be outside the source package")
    with transaction(root) as (database, versions, state):
        target, active, _, _ = state
        release = copy_release(versions, target, source, digest, release_version(database, active))
        database.execute("INSERT OR IGNORE INTO releases VALUES (?, ?)", (digest, release))
        database.execute("UPDATE state SET pending = ?", (digest,))
        return release


def activate(root, *, after_exit, check_versions=False):
    if not after_exit:
        raise ValueError("Confirm app exit before applying the staged NDMS update")
    with transaction(root) as (database, versions, state):
        target, active, pending, _ = state
        if pending is None:
            raise ValueError("No staged NDMS update")
        current = check_release(target, payload_path(versions, target, active), active)
        candidate = payload_path(versions, target, pending)
        release = check_release(target, candidate, pending)
        if version(release) <= version(current):
            raise ValueError("NDMS update must be newer than the active release")
        if current != release_version(database, active) or release != release_version(database, pending):
            raise ValueError("NDMS release records differ from the packages")
        database.execute("UPDATE state SET active = ?, pending = NULL, previous = ?", (pending, active))
        if check_versions:
            smoke_versions(target, candidate, {"version": release})
        return {"active": release, "versions_checked": check_versions}


def rollback(root):
    with transaction(root) as (database, versions, state):
        target, _, pending, previous = state
        if previous is None:
            raise ValueError("No previous NDMS release to restore")
        release = check_release(target, payload_path(versions, target, previous), previous)
        database.execute("UPDATE state SET active = ?, pending = ?, previous = NULL",
                         (previous, None if pending == previous else pending))
        return release


def main():
    parser = argparse.ArgumentParser(description="Exercise NDMS package updates in a new local scratch directory.")
    operations = parser.add_subparsers(dest="operation", required=True)
    for name in ("init", "status", "stage", "apply", "rollback"):
        command = operations.add_parser(name)
        command.add_argument("root", type=Path, help="private scratch directory created by init")
        if name == "init":
            command.add_argument("target", choices=TARGETS)
        if name in ("init", "stage"):
            command.add_argument("source", type=Path, help="local directory created by package.py stage")
            command.add_argument("manifest_sha256", help="SHA-256 of package.json from a trusted source")
        if name == "apply":
            command.add_argument("--after-exit", action="store_true", required=True,
                                 help="confirm the app has exited")
            command.add_argument("--check-versions", action="store_true",
                                 help="run the trusted desktop and CLI with --version before committing")
    args = parser.parse_args()
    try:
        if args.operation == "init":
            result = {"active": initialize(args.root, args.target, args.source, args.manifest_sha256)}
        elif args.operation == "status":
            result = status(args.root)
        elif args.operation == "stage":
            result = {"pending": stage(args.root, args.source, args.manifest_sha256)}
        elif args.operation == "apply":
            result = activate(args.root, after_exit=args.after_exit, check_versions=args.check_versions)
        else:
            result = {"active": rollback(args.root)}
    except (OSError, ValueError, KeyError, sqlite3.Error, subprocess.SubprocessError) as error:
        print(f"ndms update: {error}", file=sys.stderr)
        return 1
    print(json.dumps(result))
    return 0


if __name__ == "__main__":
    sys.exit(main())
