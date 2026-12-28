# SPDX-License-Identifier: AGPL-3.0-only

import argparse
import hashlib
import json
import mmap
from pathlib import Path
import re
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True

from inventory import collect, collect_notices, release_version, sha256, source
from native import text
from package import BUNDLE_ID, MANIFEST, TARGETS, file_inventory, file_names, layout, verify_package
from update import check_manifest
from source_build import ARCHIVE, verify_build


def skill_sources(repo):
    directory = repo / "crates/mcp/resources/skills"
    catalog = repo / "crates/mcp/src/tools/skills/catalog.rs"
    names = re.findall(r'skill!\("((?:device|genre|workflow)/[a-z0-9-]+)"\)', catalog.read_text(encoding="utf-8"))
    if not names or len(names) != len(set(names)):
        raise ValueError("Missing or duplicate bundled skill catalog entries")
    return {
        **{f"{name}.md": directory / f"{name}.md" for name in sorted(names)},
        "aliases.json": directory / "aliases.json",
    }


def reconcile(target, stage, manifest_digest, repo):
    check_manifest(target, stage, manifest_digest)
    document = verify_package(target, stage)
    recorded_source = document["source"]
    checkout = source(repo)
    for key in ("repository", "checkout_commit", "checkout_dirty", "cargo_lock_sha256"):
        if recorded_source[key] != checkout[key]:
            raise ValueError(f"Package source inventory differs from checkout: {key}")
    if release_version(repo) != document["version"]:
        raise ValueError("Package version differs from source checkout")

    kind, _ = TARGETS[target]
    binaries, resources = layout(stage, kind)
    for name in ("LICENSE", "AUTHORS", "Cargo.lock"):
        if sha256(resources / name) != sha256(repo / name):
            raise ValueError(f"Packaged {name} differs from source checkout")
    fonts = {}
    with tempfile.TemporaryDirectory(prefix="ndms-distribution-") as scratch:
        reference = Path(scratch)
        cargo = collect(repo, target, reference, font_sources=fonts)
        if cargo != document["cargo_normal_and_build_dependencies"]:
            raise ValueError("Packaged Cargo dependency and notice inventory differs from source checkout")
        # Older schema-1 builds predate the bundled faces. Decide from the verified checkout,
        # never from keys the manifest could omit.
        has_fonts = (repo / "apps/desktop/fonts").exists() or bool(text(
            "git", "ls-tree", "--name-only", checkout["checkout_commit"], "--", "apps/desktop/fonts",
            cwd=repo,
        ).strip())
        bundled = collect_notices(repo, reference, include_desktop_fonts=has_fonts)
        if not has_fonts and ("bundled_font_notices" in document or "bundled_desktop_fonts" in document):
            raise ValueError("Unexpected desktop font inventory for this source checkout")
        for key, expected in bundled.items():
            if expected != document[key]:
                raise ValueError(f"Packaged notice inventory differs from source checkout: {key}")
        for name, digest in bundled.get("bundled_desktop_fonts", {}).items():
            fonts[name] = (repo / name, digest)
        notices = file_inventory(reference, reference / MANIFEST)
        for name, digest in notices.items():
            path = (resources / name).relative_to(stage).as_posix()
            if document["files"].get(path) != digest:
                raise ValueError(f"Missing or changed notice: {name}")

    allowed = set(notices) | {"LICENSE", "AUTHORS", "Cargo.lock"}
    skills = skill_sources(repo)
    # include_str! sees the archived bytes, even on a checkout with Git CRLF conversion.
    archived = dict.fromkeys(path.relative_to(repo).as_posix() for path in skills.values())
    build = verify_build(repo, target, recorded_source, resources / ARCHIVE, binaries, file_names(kind),
                         assets=archived)
    if build is not None:
        allowed.add(ARCHIVE)
    resources_prefix = resources.relative_to(stage).as_posix() + "/"
    unclassified = [
        name for name in document["files"]
        if name.startswith(resources_prefix) and name.removeprefix(resources_prefix) not in allowed
    ]
    with (binaries / file_names(kind)[0]).open("rb") as desktop:
        with mmap.mmap(desktop.fileno(), 0, access=mmap.ACCESS_READ) as payload:
            font_results = {}
            for name, (path, digest) in fonts.items():
                data = path.read_bytes()
                if hashlib.sha256(data).hexdigest() != digest:
                    raise ValueError(f"Font source changed during reconciliation: {name}")
                font_results[name] = bool(data) and payload.find(data) >= 0
            skill_results = {}
            for name, path in skills.items():
                data = archived[path.relative_to(repo).as_posix()] if build else path.read_bytes()
                skill_results[name] = bool(data) and payload.find(data) >= 0

    unresolved = {
        "cargo_notices_missing": [f"{d['name']} {d['version']}" for d in cargo if not d["notices"]],
        "cargo_notices_requiring_review": [f"{d['name']} {d['version']}" for d in cargo if d["notices"]],
        "font_candidates_absent_from_desktop": [name for name, present in font_results.items() if not present],
        "bundled_skill_assets_absent_from_desktop": [name for name, present in skill_results.items() if not present],
        "unclassified_resources": unclassified,
        "distribution_evidence_missing": ["published_update_destination", "corresponding_source_delivery"],
    }
    if build is None:
        unresolved["distribution_evidence_missing"].append("binary_build_source")
    else:
        checkout["binary_build_source"] = build
    if not fonts:
        unresolved["distribution_evidence_missing"].append("embedded_font_inventory")
    if checkout["checkout_dirty"]:
        unresolved["distribution_evidence_missing"].append("clean_source_checkout")

    return {
        "status": "UNRESOLVED",
        "manifest_sha256": manifest_digest,
        "target": target,
        "version": document["version"],
        "source_checkout": checkout,
        "verified": {
            "payload_files": len(document["files"]),
            "native_dependencies": document["dependencies"],
            "cargo_dependencies": len(cargo),
            "notice_files": len(notices),
            "font_assets_in_desktop": sorted(name for name, present in font_results.items() if present),
            "bundled_skill_assets_in_desktop": sum(skill_results.values()),
            "local_update_target": {"namespace": BUNDLE_ID, "target": target},
        },
        "unresolved": {key: value for key, value in unresolved.items() if value},
    }


def main():
    parser = argparse.ArgumentParser(description="Reconcile an NDMS stage with the recorded local source checkout.")
    parser.add_argument("target", choices=TARGETS)
    parser.add_argument("stage", type=Path)
    parser.add_argument("manifest_sha256", help="expected SHA-256 of package.json")
    parser.add_argument("source", type=Path, help="Git checkout recorded in package.json")
    args = parser.parse_args()
    try:
        report = reconcile(args.target, args.stage, args.manifest_sha256, args.source.resolve())
    except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError) as error:
        print(f"ndms distribution: {error}", file=sys.stderr)
        return 1
    print(json.dumps(report, indent=2, sort_keys=True))
    return 2


if __name__ == "__main__":
    sys.exit(main())
