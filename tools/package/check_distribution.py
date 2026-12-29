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
from package import (
    BUNDLE_ID, LINUX_LAUNCH_ASSETS, MANIFEST, TARGETS, file_inventory, file_names, layout, signed_artifact_option,
    verify_package,
)
from update import check_manifest
from source_build import ARCHIVE, inventory_source, verify_build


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


def reconcile(target, stage, manifest_digest, repo, *, signed_artifact=None):
    check_manifest(target, stage, manifest_digest)
    document = verify_package(target, stage, signed_artifact=signed_artifact)
    recorded_source = document["source"]
    checkout = source(repo)
    for key in ("repository", "checkout_commit", "checkout_dirty", "cargo_lock_sha256"):
        if recorded_source[key] != checkout[key]:
            raise ValueError(f"Package source inventory differs from checkout: {key}")
    if release_version(repo) != document["version"]:
        raise ValueError("Package version differs from source checkout")

    kind, _ = TARGETS[target]
    binaries, resources = layout(stage, kind)
    project_notices = ("LICENSE", "AUTHORS")
    for name in (*project_notices, "Cargo.lock"):
        if sha256(resources / name) != sha256(repo / name):
            raise ValueError(f"Packaged {name} differs from source checkout")
    skills = skill_sources(repo)
    # include_str! sees the archived bytes, even on a checkout with Git CRLF conversion.
    archived = dict.fromkeys(path.relative_to(repo).as_posix() for path in skills.values())
    launch_assets = LINUX_LAUNCH_ASSETS if kind == "linux" else {}
    archived.update(dict.fromkeys(launch_assets.values()))
    fonts = {}
    inferred_rust_sources = set()
    with tempfile.TemporaryDirectory(prefix="ndms-distribution-") as scratch:
        reference = Path(scratch) / "notices"
        extracted = Path(scratch) / "source"
        # The verified manifest records Cargo outputs before codesign seals the app.
        hashes = {name: document["files"][(binaries / name).relative_to(stage).as_posix()]
                  for name in file_names(kind)}
        build = verify_build(repo, target, recorded_source, resources / ARCHIVE, hashes,
                             assets=archived, destination=extracted)
        for name, relative in launch_assets.items():
            expected = archived[relative] if build is not None else (repo / relative).read_bytes()
            with (stage / name).open("rb") as asset:
                if expected is None or asset.read(len(expected) + 1) != expected:
                    raise ValueError(f"Linux launch asset differs from source: {name}")
        notice_repo, cargo_options = inventory_source(repo, build, extracted)
        cargo = collect(notice_repo, target, reference, font_sources=fonts,
                        inferred_rust_sources=inferred_rust_sources, **cargo_options)
        if cargo != document["cargo_normal_and_build_dependencies"]:
            raise ValueError("Packaged Cargo dependency and notice inventory differs from source checkout")
        # Older schema-1 builds predate the bundled faces. Decide from the verified checkout,
        # never from keys the manifest could omit.
        has_fonts = (notice_repo / "apps/desktop/fonts").exists() or bool(text(
            "git", "ls-tree", "--name-only", checkout["checkout_commit"], "--", "apps/desktop/fonts",
            cwd=repo,
        ).strip())
        bundled = collect_notices(notice_repo, reference, include_desktop_fonts=has_fonts)
        if not has_fonts and ("bundled_font_notices" in document or "bundled_desktop_fonts" in document):
            raise ValueError("Unexpected desktop font inventory for this source checkout")
        for key, expected in bundled.items():
            if expected != document[key]:
                raise ValueError(f"Packaged notice inventory differs from source checkout: {key}")
        for name, digest in bundled.get("bundled_desktop_fonts", {}).items():
            fonts[name] = (notice_repo / name, digest)
        notices = file_inventory(reference, reference / MANIFEST)
        for name, digest in notices.items():
            path = (resources / name).relative_to(stage).as_posix()
            if document["files"].get(path) != digest:
                raise ValueError(f"Missing or changed notice: {name}")

        notice_issues = {name: "inferred_rust_source" for name in sorted(inferred_rust_sources)}
        for name in notices:
            if not (reference / name).read_bytes().strip():
                notice_issues[name] = "empty_notice"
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
    for name in project_notices:
        if not (resources / name).read_bytes().strip():
            notice_issues[name] = "empty_notice"

    resource_names = set(notices) | {*project_notices, "Cargo.lock"}
    if build is not None:
        resource_names.add(ARCHIVE)
    classified = {(resources / name).relative_to(stage).as_posix() for name in resource_names}
    classified.update((binaries / name).relative_to(stage).as_posix() for name in file_names(kind))
    classified.update({
        "macos": ("Contents/Info.plist", "Contents/_CodeSignature/CodeResources"),
        "linux": launch_assets,
        "windows": (),
    }[kind])
    unclassified = sorted(document["files"].keys() - classified)

    missing_notices, notice_review, cargo_inventory = [], [], []
    other_notices = {**notices, **{name: sha256(resources / name) for name in project_notices}}
    for dep in cargo:
        has_notice = bool(set(dep["notices"]) - notice_issues.keys())
        category = notice_review if has_notice else missing_notices
        category.append(f"{dep['name']} {dep['version']}")
        cargo_inventory.append({
            "name": dep["name"], "version": dep["version"],
            "origin": {key: dep[key] for key in ("source", "repository", "local_manifest", "upstream_notice_source")
                       if dep.get(key)},
            "review_status": "REQUIRED" if has_notice else "MISSING",
            "notices_sha256": {name: notices[name] for name in dep["notices"]},
        })
        for name in dep["notices"]:
            other_notices.pop(name, None)
    unresolved = {
        "cargo_notices_missing": missing_notices,
        "cargo_notices_requiring_review": notice_review,
        "notice_content_issues": notice_issues,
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
        "notice_inventory": {"cargo": cargo_inventory, "other_sha256": other_notices},
        "verified": {
            "payload_files": len(document["files"]) + int(bool(signed_artifact)),
            **({"signed_artifact_receipt_sha256": signed_artifact[1]} if signed_artifact else {}),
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
    signed_artifact_option(parser)
    args = parser.parse_args()
    try:
        report = reconcile(args.target, args.stage, args.manifest_sha256, args.source.resolve(),
                           signed_artifact=args.signed_artifact)
    except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError) as error:
        print(f"ndms distribution: {error}", file=sys.stderr)
        return 1
    print(json.dumps(report, indent=2, sort_keys=True))
    return 2


if __name__ == "__main__":
    sys.exit(main())
