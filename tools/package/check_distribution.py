# SPDX-License-Identifier: AGPL-3.0-only

import argparse
import configparser
import hashlib
import json
import mmap
from pathlib import Path
import re
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True

from inventory import RUST_LIBRARY, collect, collect_notices, release_documents, release_version, sha256, source
from native import glibc_symbols, text
from package import (
    BUNDLE_ID, LINUX_LAUNCH_ASSETS, MANIFEST, TARGETS, artifact_name, file_inventory, file_names, layout,
    signed_artifact_option, verify_package,
)
from update import check_manifest
from source_build import ARCHIVE, METHOD, inventory_source, verify_build


def skill_sources(repo):
    directory = repo / "crates/mcp/resources/skills"
    catalog = repo / "crates/mcp/src/tools/skills/catalog.rs"
    names = re.findall(r'skill!\("([a-z0-9-]+/[a-z0-9-]+)"\)', catalog.read_text(encoding="utf-8"))
    if not names or len(names) != len(set(names)):
        raise ValueError("Missing or duplicate bundled skill catalog entries")
    available = {path.relative_to(directory).as_posix() for path in directory.glob("*/*.md")}
    differences = available ^ {f"{name}.md" for name in names}
    if differences:
        raise ValueError(f"Bundled skill files differ from the catalog: {sorted(differences)}")
    return {
        **{f"{name}.md": directory / f"{name}.md" for name in sorted(names)},
        "aliases.json": directory / "aliases.json",
    }


def notice_problems(directory, names, inferred):
    issues = {name: "inferred_rust_source" for name in sorted(inferred)}
    for name in names:
        if not (directory / name).read_bytes().strip():
            issues[name] = "empty_notice"
    return issues


def source_targets(repo, cargo_options, version, selected, cargo, issues):
    results = {}
    for target in TARGETS:
        if target == selected:
            dependencies, problems = cargo, issues
        else:
            inferred = set()
            with tempfile.TemporaryDirectory(prefix="ndms-target-") as scratch:
                root = Path(scratch)
                dependencies = collect(repo, target, root, inferred_rust_sources=inferred, **cargo_options)
                names = {name for dep in dependencies for name in dep["notices"]}
                problems = notice_problems(root, names, inferred)
        results[target] = {
            "artifact": artifact_name(target, version),
            "cargo_dependencies": len(dependencies),
            "cargo_notices_missing": [f"{dep['name']} {dep['version']}" for dep in dependencies
                                      if not set(dep["notices"]) - problems.keys()],
            "declared_license_only": [f"{dep['name']} {dep['version']}" for dep in dependencies
                                      if "declared_license_source" in dep and "upstream_notice_source" not in dep],
            "notice_content_issues": problems,
        }
    return results


def check_local(report, stage, tag, documents):
    kind, _ = TARGETS[report["target"]]
    binaries, _ = layout(stage, kind)
    issues = [key for key in report["unresolved"]
              if key not in {"cargo_notices_requiring_review", "distribution_evidence_missing"}]
    issues.extend(key for key in report["unresolved"]["distribution_evidence_missing"]
                  if key not in {"published_update_destination", "corresponding_source_delivery"})
    build = report["source_checkout"]["binary_build_source"]
    if isinstance(build, dict) and build["method"] != METHOD:
        issues.append("locked_crate_sources")
    if any(not row["cargo_dependencies"] or row["cargo_notices_missing"] or row["notice_content_issues"]
           for row in report.get("source_targets", {}).values()):
        issues.append("source_targets")

    markers = {
        "update_api": "https://api.github.com/repos/geekjapan/NDMS/releases/latest",
        "release_link_prefix": "https://github.com/geekjapan/NDMS/releases/tag/",
    }
    if kind == "linux":
        entry = configparser.ConfigParser(interpolation=None)
        entry.optionxform = str
        try:
            entry.read_string((stage / f"{BUNDLE_ID}.desktop").read_text(encoding="utf-8"))
        except configparser.Error:
            issues.append("invalid_desktop_file")
        expected = {"Type": "Application", "Name": "NDMS", "Exec": "ndms-desktop", "Icon": "ndms",
                    "Terminal": "false", "StartupWMClass": "ndms.desktop"}
        if any(entry.get("Desktop Entry", key, fallback=None) != value for key, value in expected.items()):
            issues.append("linux_desktop_entry")
        markers["window_class"] = expected["StartupWMClass"]
    with (binaries / file_names(kind)[0]).open("rb") as desktop:
        with mmap.mmap(desktop.fileno(), 0, access=mmap.ACCESS_READ) as payload:
            issues.extend(name for name, value in markers.items() if payload.find(value.encode()) < 0)
            issues.extend(name for name, data in documents.items()
                          if not data or not data.strip() or payload.find(data) < 0)
    return {"status": "FAIL" if issues else "PASS", "issues": issues, "tag": tag,
            "expected_desktop_strings": markers, "release_documents": sorted(documents),
            "release_documents_sha256": {name: hashlib.sha256(data).hexdigest()
                                         for name, data in documents.items() if data}}


def reconcile(target, stage, manifest_digest, repo, *, signed_artifact=None, local_tag=None, all_targets=False):
    check_manifest(target, stage, manifest_digest)
    document = verify_package(target, stage, signed_artifact=signed_artifact)
    recorded_source = document["source"]
    checkout = source(repo)
    for key in ("repository", "checkout_commit", "checkout_dirty", "cargo_lock_sha256"):
        if recorded_source[key] != checkout[key]:
            raise ValueError(f"Package source inventory differs from checkout: {key}")
    if release_version(repo) != document["version"]:
        raise ValueError("Package version differs from source checkout")
    if local_tag is not None and local_tag != f"v{document['version']}":
        raise ValueError("Expected v followed by the exact workspace version")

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
    documents = []
    if local_tag is not None:
        documents = release_documents(document["version"])
        archived.update(dict.fromkeys(documents))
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
        if all_targets and (local_tag is None or not build or build["method"] != METHOD):
            raise ValueError("--all-targets requires --check-local and an archive with locked Cargo sources")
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
        # Older schema-1 builds predate the bundled faces and the Rust library notice.
        # Decide from the verified checkout, never from keys the manifest could omit.
        def in_source(path):
            return (notice_repo / path).exists() or bool(text(
                "git", "ls-tree", "--name-only", checkout["checkout_commit"], "--", path, cwd=repo,
            ).strip())

        has_fonts, has_library = in_source("apps/desktop/fonts"), in_source(RUST_LIBRARY)
        bundled = collect_notices(notice_repo, reference, include_desktop_fonts=has_fonts,
                                  include_rust_library=has_library)
        if not has_fonts and ("bundled_font_notices" in document or "bundled_desktop_fonts" in document):
            raise ValueError("Unexpected desktop font inventory for this source checkout")
        if not has_library and "rust_library_notices" in document:
            raise ValueError("Unexpected Rust library notice for this source checkout")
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

        notice_issues = notice_problems(reference, notices, inferred_rust_sources)
        if all_targets:
            targets = source_targets(notice_repo, cargo_options, document["version"], target, cargo, notice_issues)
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
            "origin": {key: dep[key] for key in ("source", "repository", "local_manifest", "upstream_notice_source",
                                              "declared_license_source")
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

    report = {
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
    if kind == "linux":
        report["verified"]["glibc_symbols"] = glibc_symbols(document["dependencies"])
    if all_targets:
        report["source_targets"] = targets
    if local_tag is not None:
        report["local_check"] = check_local(report, stage, local_tag, {name: archived[name] for name in documents})
    return report


def main():
    parser = argparse.ArgumentParser(description="Reconcile an NDMS stage with the recorded local source checkout.")
    parser.add_argument("target", choices=TARGETS)
    parser.add_argument("stage", type=Path)
    parser.add_argument("manifest_sha256", help="expected SHA-256 of package.json")
    parser.add_argument("source", type=Path, help="Git checkout recorded in package.json")
    parser.add_argument("--check-local", metavar="vX.Y.Z",
                        help="check the proposed tag and source-built payload, leaving publication unresolved")
    parser.add_argument("--all-targets", action="store_true",
                        help="with --check-local, resolve Cargo notices for all targets from the bundled archive")
    signed_artifact_option(parser)
    args = parser.parse_args()
    try:
        report = reconcile(args.target, args.stage, args.manifest_sha256, args.source.resolve(),
                           signed_artifact=args.signed_artifact, local_tag=args.check_local, all_targets=args.all_targets)
    except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError) as error:
        print(f"ndms distribution: {error}", file=sys.stderr)
        return 1
    print(json.dumps(report, indent=2, sort_keys=True))
    if args.check_local is not None:
        return 0 if report["local_check"]["status"] == "PASS" else 1
    return 2


if __name__ == "__main__":
    sys.exit(main())
