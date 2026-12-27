#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only

import argparse
import hashlib
import json
import plistlib
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys
import wave

sys.dont_write_bytecode = True

from native import version
from package import BUNDLE_ID, MANIFEST, file_inventory, layout, sha256


def equal(actual, expected):
    if actual != expected:
        raise AssertionError(f"Expected {expected!r}, got {actual!r}")


def run(work, executable, *args, error=None):
    result = subprocess.run(
        [executable, *args], cwd=work,
        env={"PATH": "/usr/bin:/bin:/usr/sbin:/sbin", "HOME": str(work), "TMPDIR": str(work),
             "NDMS_DESKTOP_STATE_DIR": str(work / "ndms")},
        capture_output=True, text=True, timeout=120,
    )
    if error is not None:
        if result.returncode != 1 or error not in result.stderr or result.stdout:
            raise AssertionError(result)
        print(result.stderr.strip())
        return
    result.check_returncode()
    return result.stdout.strip()


def manifest(bundle):
    return layout(bundle, "macos")[1] / MANIFEST


def snapshot(root):
    files = {}
    for path in sorted(root.rglob("*")):
        if path.is_symlink() or not (path.is_file() or path.is_dir()):
            raise AssertionError(f"Unexpected state entry: {path}")
        files[str(path.relative_to(root))] = path.read_bytes() if path.is_file() else None
    return files


def check_update(old, new, work):
    target = "aarch64-apple-darwin"
    tools = Path(__file__).resolve().parent
    update_root = work / "update"
    namespace = update_root / BUNDLE_ID
    database_path = namespace / "state.sqlite3"
    work.mkdir(mode=0o700)

    def update(operation, *args, error=None):
        result = run(work, sys.executable, tools / "update.py", operation, update_root, *args, error=error)
        return json.loads(result) if error is None else None

    def verify(bundle, *, error=None):
        return run(work, sys.executable, tools / "package.py", "verify", target, bundle, "--smoke", error=error)

    def active_bundle(expected_digest):
        with sqlite3.connect(database_path.as_uri() + "?mode=ro", uri=True) as database:
            equal(database.execute("SELECT active FROM state").fetchall(), [(expected_digest,)])
        return namespace / "versions" / expected_digest / old.name

    print(verify(old))
    print(verify(new))
    old_manifest, new_manifest = manifest(old), manifest(new)
    old_digest, new_digest = sha256(old_manifest), sha256(new_manifest)
    old_inventory, new_inventory = [json.loads(path.read_bytes()) for path in (old_manifest, new_manifest)]
    old_version, new_version = old_inventory["version"], new_inventory["version"]
    print(f"Manifest SHA-256. Old {old_digest}. Candidate {new_digest}.")
    equal(update("init", target, old, old_digest), {"active": old_version})
    old_cli = layout(active_bundle(old_digest), "macos")[0] / "ndms"

    data = work / "data"
    for app in ("NDMS", "Nota"):
        directory = data / app
        directory.mkdir(parents=True)
        (directory / "settings.json").write_text(json.dumps({"fixture": app}) + "\n")
    fixture = work / "silence.wav"
    with wave.open(str(fixture), "wb") as audio:
        audio.setparams((1, 2, 48000, 0, "NONE", "not compressed"))
        audio.writeframes(bytes(960))
    original = work / "import.nota"
    saved = data / "saved.nota"
    run(work, old_cli, "new", original, "--audio", fixture)
    run(work, old_cli, "save-as", original, saved, "--name", "Rollback track", "--bpm", "137",
        "--version-note", "Before update")
    project = json.loads(run(work, old_cli, "inspect", saved, "--manifest"))
    equal(project["bpm"], 137)
    equal(project["warnings"], [])
    equal([(track["name"], track["audio_clips"]) for track in project["tracks"]], [("Rollback track", 1)])
    history = json.loads(run(work, old_cli, "history", saved))
    equal([(record["id"], record["note"]) for record in history["versions"]], [(history["head"], "Before update")])
    original_data = snapshot(data)
    inventory = {path: None if content is None else hashlib.sha256(content).hexdigest()
                 for path, content in original_data.items()}
    print(f"Protected state inventory SHA-256. "
          f"{hashlib.sha256(json.dumps(inventory, sort_keys=True).encode()).hexdigest()}.")

    def check_data():
        if snapshot(data) != original_data:
            raise AssertionError("Protected state paths or bytes changed")

    def check_state(active, pending=None, previous=None):
        equal(update("status"), {"target": target, "active": active, "pending": pending, "previous": previous})
        check_data()

    def check_old():
        print(verify(active_bundle(old_digest)))
        equal(json.loads(run(work, old_cli, "inspect", saved, "--manifest")), project)
        equal(json.loads(run(work, old_cli, "history", saved)), history)
        check_data()

    update("stage", new, old_digest, error="manifest checksum differs")
    check_state(old_version)
    print("PASS bad manifest rejected before staging and preserved state")

    fault = work / "mixed" / new.name
    shutil.copytree(new, fault)
    old_binary = layout(old, "macos")[0] / "ndms"
    mixed_binary = layout(fault, "macos")[0] / "ndms"
    shutil.copyfile(old_binary, mixed_binary)
    new_inventory["dependencies"]["ndms"] = old_inventory["dependencies"]["ndms"]
    plist_path = fault / "Contents/Info.plist"
    plist = plistlib.loads(plist_path.read_bytes())
    plist["LSMinimumSystemVersion"] = max(
        (entry["minimum_macos"] for entry in new_inventory["dependencies"].values()), key=version
    )
    plist_path.write_bytes(plistlib.dumps(plist))
    fault_manifest = manifest(fault)
    new_inventory["files"] = file_inventory(fault, fault_manifest)
    fault_manifest.write_text(json.dumps(new_inventory))
    fault_digest = sha256(fault_manifest)
    print(f"Mixed version manifest SHA-256. {fault_digest}.")
    equal(update("stage", fault, fault_digest), {"pending": new_version})
    check_state(old_version, pending=new_version)
    database_before = sha256(database_path)
    mismatch = f"ndms version differs: expected ndms-cli {new_version}, got 'ndms-cli {old_version}'"
    update("apply", "--after-exit", "--check-versions", error=mismatch)
    equal(sha256(database_path), database_before)
    check_state(old_version, pending=new_version)
    check_old()
    print("PASS launch version failure aborted activation and kept the old executable and project usable")

    equal(update("apply", "--after-exit"), {"active": new_version, "versions_checked": False})
    check_state(new_version, previous=old_version)
    verify(active_bundle(fault_digest), error=mismatch)
    equal(update("rollback"), {"active": old_version})
    check_state(old_version)
    check_old()
    print("PASS rollback after committed version failure restored the old executable and project")

    equal(update("stage", new, new_digest), {"pending": new_version})
    equal(update("apply", "--after-exit", "--check-versions"), {"active": new_version, "versions_checked": True})
    check_state(new_version, previous=old_version)
    print(verify(active_bundle(new_digest)))
    equal(update("rollback"), {"active": old_version})
    check_state(old_version)
    check_old()
    print("PASS valid candidate applied with version checks and rolled back with identical state bytes")


def main():
    parser = argparse.ArgumentParser(description="Rehearse failed local updates with trusted macOS arm64 stages.")
    parser.add_argument("old", type=Path, help="NDMS.app made by package.py stage")
    parser.add_argument("new", type=Path, help="newer NDMS.app made by package.py stage")
    parser.add_argument("work", type=Path, help="new private directory for the rehearsal")
    args = parser.parse_args()
    check_update(args.old.resolve(), args.new.resolve(), args.work.resolve())


if __name__ == "__main__":
    main()
