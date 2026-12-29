# SPDX-License-Identifier: AGPL-3.0-only
"""Desktop adapter for a private tools/package/update.py installation."""

import json
from pathlib import Path
import shutil
import struct
import subprocess
import sys

# The desktop unpacks its own build-time copies of the distribution modules.
if __name__ == "__main__":
    sys.path.insert(0, sys.argv[1])
import package
import update


def unpack(image, target, digest):
    if (package.sha256(image) != update.digest_key(digest)
            or package.appimage_architecture(image) != package.TARGETS[target][1]):
        raise ValueError("Unexpected NDMS image")
    with image.open("rb") as stream:
        header = stream.read(64)
        offset = struct.unpack_from("<Q", header, 40)[0]
        stride, count = struct.unpack_from("<HH", header, 58)
        if offset < 64 or stride != 64 or not count:
            raise ValueError("Invalid NDMS image header")
        offset += stride * count
        stream.seek(offset)
        if stream.read(4) != b"hsqs":
            raise ValueError("Missing NDMS payload")
    stage = image.parent / "NDMS.AppDir"
    subprocess.run(["/usr/bin/unsquashfs", "-no-xattrs", "-o", str(offset), "-d", stage, image],
                   check=True, stdout=subprocess.DEVNULL, timeout=120)
    update.check_tree(stage)
    return stage, package.sha256(stage / "usr/share/ndms/package.json")


def signed_bundle(step, target, version, digest, source):
    receipt = source.parent / "artifact.json"
    if package.sha256(receipt) != update.digest_key(digest):
        raise ValueError("Untrusted update receipt")
    report = json.loads(receipt.read_bytes())
    if (report["target"] != target or report["version"] != version
            or report["artifact"] != package.artifact_name(target, version)):
        raise ValueError("Unexpected NDMS disk image")
    stage = source.parent / "NDMS.app"
    if step == "unpack":
        if package.sha256(source) != report["sha256"]:
            raise ValueError("The disk image has changed")
        mount = source.parent / "mount"
        mount.mkdir()
        image = "/usr/bin/hdiutil"
        package.command(image, "verify", source, timeout=120)
        package.command(image, "attach", source, "-mountpoint", mount,
                        "-readonly", "-nobrowse", "-noautoopen", timeout=120)
        try:
            update.check_tree(mount / "NDMS.app")
            shutil.copytree(mount / "NDMS.app", stage, symlinks=True)
        finally:
            package.command(image, "detach", mount, timeout=120)
    elif step != "apply":
        raise ValueError("Unknown signed update operation")
    update.check_tree(stage)
    document = package.verify_package(target, stage, signed_artifact=(receipt, digest))
    if document["version"] != version:
        raise ValueError("Wrong app version")


def handoff(step, root, target, active, current, version, digest, source):
    if update.version(version) <= update.version(current):
        raise ValueError("The update must be newer")
    if package.TARGETS[target][0] == "macos":
        info = root.lstat()
        if (not root.is_dir() or root.is_symlink() or root.name != "NDMS.app"
                or f"{info.st_dev}:{info.st_ino}" != active):
            raise ValueError("The installed bundle changed")
        package.verify_signatures(root)
        signed_bundle(step, target, version, digest, source)
        print(digest)
        return
    if step == "unpack":
        source, digest = unpack(source, target, digest)
        step = "prepare"
    if step not in ("prepare", "apply", "restore"):
        raise ValueError("Unknown operation")
    with update.transaction(root) as (db, versions, state):
        installed, running, pending, previous = state
        if installed != target or pending not in (None, digest):
            raise ValueError("A different update is pending")
        if update.release_version(db, active) != current:
            raise ValueError("The running release changed")
        if update.check_release(target, update.payload_path(versions, target, active), active) != current:
            raise ValueError("The running package changed")
        if step == "restore":
            if running != digest or previous != active or pending is not None:
                raise ValueError("Cannot restore a different update")
            db.execute("UPDATE state SET active = ?, previous = NULL", (active,))
            return
        if running != active or update.check_release(target, source, digest) != version:
            raise ValueError("The candidate or active version changed")
        if step == "prepare":
            print(digest)
            return

        # Keep the approved pair pinned under one write lock through the version
        # probes. A separate stage/apply pair could pick up another pending build.
        release = update.copy_release(versions, target, source, digest, current)
        candidate = update.payload_path(versions, target, digest)
        if release != version:
            raise ValueError("The staged version changed")
        package.smoke_versions(target, candidate, {"version": version})
        if update.check_release(target, candidate, digest) != version:
            raise ValueError("The probed build changed")
        db.execute("INSERT OR IGNORE INTO releases VALUES (?, ?)", (digest, version))
        if update.release_version(db, digest) != version:
            raise ValueError("Incorrect release record")
        db.execute("UPDATE state SET active = ?, pending = NULL, previous = ?", (digest, active))


if __name__ == "__main__":
    _, _, step, root, target, active, current, version, digest, source = sys.argv
    handoff(step, Path(root), target, active, current, version, digest, Path(source))
