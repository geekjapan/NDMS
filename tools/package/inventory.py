# SPDX-License-Identifier: AGPL-3.0-only

import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import tempfile
import tomllib
from urllib.parse import urlsplit

from native import text

PACKAGES = ("ndms-cli", "ndms-desktop", "ndms-plugin-host", "ndms-script-host")
DESKTOP_FONTS = ("Geist-Regular.ttf", "Geist-Medium.ttf", "GeistMono-Regular.ttf", "GeistMono-SemiBold.ttf")
SIGNALSMITH_NOTICES = ("README.md", "signalsmith-linear/LICENSE.txt", "signalsmith-stretch/LICENSE.txt")
RUST_LIBRARY = "packaging/rust-library"
# The desktop embeds this file, so Help and the packaged notices come from one collection.
REGISTER = "packaging/third-party-notices.json"
BUNDLED = (
    ("Geist and Geist Mono", "OFL-1.1", ("notices/geist/OFL.txt",)),
    ("Production skills", "CC-BY-4.0", ("notices/skills/NOTICE.md", "notices/skills/CC-BY-4.0.txt")),
    ("Rust standard library", "MIT OR Apache-2.0", ("notices/rust-library/NOTICE.txt",)),
    ("Signalsmith Linear", "MIT", ("notices/signalsmith/signalsmith-linear/LICENSE.txt",)),
    ("Signalsmith Stretch", "MIT", ("notices/signalsmith/signalsmith-stretch/LICENSE.txt",)),
)
NOTICE_NAME = re.compile(
    r"(?:^|[-_.])(?:licen[cs]es?|copying|notices?|authors|copyright|ofl|ufl|unlicense)(?:$|[-_.])", re.I
)


def sha256(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def is_release_version(value):
    return isinstance(value, str) and re.fullmatch(r"(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2}", value) is not None


def release_version(repo):
    version = tomllib.loads((repo / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]["package"]["version"]
    if not is_release_version(version):
        raise ValueError(f"Expected a three-part numeric release version, got {version}")
    for name in ("cli", "desktop", "plugin-host", "script-host"):
        manifest = repo / "apps" / name / "Cargo.toml"
        package = tomllib.loads(manifest.read_text(encoding="utf-8"))["package"]
        if package.get("version") != {"workspace": True}:
            raise ValueError(f"Release executable {name} must inherit the workspace version")
    return version


def release_documents(version):
    return ["CHANGELOG.md", *(f"docs/release-notes/{version}.{lang}.md" for lang in ("en", "ja"))]


def source(repo):
    paths = ("apps", "crates", "packaging", "tools/package", "AUTHORS", "LICENSE", "Cargo.toml", "Cargo.lock",
             "CHANGELOG.md", "docs/release-notes", "flake.nix", "flake.lock")
    return {
        "repository": "https://github.com/geekjapan/NDMS",
        "checkout_commit": text("git", "rev-parse", "HEAD", cwd=repo).strip(),
        "checkout_dirty": bool(text(
            "git", "status", "--porcelain", "--", *paths, cwd=repo,
            env={**os.environ, "GIT_OPTIONAL_LOCKS": "0"},
        )),
        "cargo_lock_sha256": sha256(repo / "Cargo.lock"),
        "binary_build_source": "UNVERIFIED",
    }


def collect_notices(repo, resources, *, include_desktop_fonts=True, include_rust_library=True):
    def stage(source, directory, names):
        target = resources / "notices" / directory
        target.mkdir(parents=True, exist_ok=True)
        for name in names:
            (target / name).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(repo / source / name, target / name)
        return [(target / name).relative_to(resources).as_posix() for name in names]

    notices = {
        "vendored_native_notices": stage("crates/clip/vendor", "signalsmith", SIGNALSMITH_NOTICES),
        "bundled_skill_notices": stage(
            "crates/mcp/resources/skills", "skills", ("NOTICE.md", "CC-BY-4.0.txt")
        ),
    }
    if include_desktop_fonts:
        notices["bundled_font_notices"] = stage("apps/desktop/fonts", "geist", ("OFL.txt",))
        notices["bundled_desktop_fonts"] = {
            f"apps/desktop/fonts/{name}": sha256(repo / "apps/desktop/fonts" / name)
            for name in DESKTOP_FONTS
        }
    if include_rust_library:
        notices["rust_library_notices"] = stage(RUST_LIBRARY, "rust-library", ("NOTICE.txt",))
    return notices


def register_rows(resources, dependencies, bundled, texts):
    """Rows shown in Help for one target. Notice texts are stored once, by checksum."""
    def notice(name):
        text = "\n".join((resources / name).read_text(encoding="utf-8", errors="replace").splitlines()).strip()
        key = hashlib.sha256(text.encode()).hexdigest()[:16]
        if texts.setdefault(key, text) != text:
            raise ValueError(f"Notice checksum prefix collision: {name}")
        return [Path(name).name, key]

    listed = {name for _, _, names in BUNDLED for name in names} | {"notices/signalsmith/README.md"}
    staged = {name for key, names in bundled.items() if key.endswith("_notices") for name in names}
    if staged - listed:
        raise ValueError(f"Bundled notices missing from the register: {sorted(staged - listed)}")
    rows = [{"name": name, "license": license, "notices": [notice(n) for n in names]}
            for name, license, names in BUNDLED if set(names) <= staged]
    for package in dependencies:
        rows.append({
            "name": package["name"], "version": package["version"], "license": package["license"],
            "url": package["repository"], "notices": [notice(n) for n in package["notices"]],
        })
    return rows


def build_register(repo, targets):
    texts, rows = {}, {}
    for target in targets:
        with tempfile.TemporaryDirectory(prefix="ndms-register-") as scratch:
            resources = Path(scratch)
            found = register_rows(resources, collect(repo, target, resources), collect_notices(repo, resources), texts)
        for row in found:
            key = json.dumps(row, sort_keys=True)
            rows.setdefault(key, {**row, "targets": []})["targets"].append(target)
    components = sorted(rows.values(), key=lambda row: ("version" in row, row["name"].lower(), row.get("version", "")))
    used = {(row["name"], row.get("version")) for row in components}
    lock = tomllib.loads((repo / "Cargo.lock").read_text(encoding="utf-8"))["package"]
    return {
        "generated_by": "python3 tools/package/inventory.py --register",
        "components": components,
        # Locked crates that no release target links or builds with, such as test tools.
        "not_distributed": sorted(f"{p['name']} {p['version']}" for p in lock
                                  if p.get("source") and (p["name"], p["version"]) not in used),
        "texts": dict(sorted(texts.items())),
    }


def check_register(repo, target, resources, dependencies, bundled):
    """Refuse a package whose Help window would list other notices than its notices.json."""
    register = json.loads((repo / REGISTER).read_bytes())
    texts = {}
    expected = register_rows(resources, dependencies, bundled, texts)
    shown = [row for row in register["components"] if target in row["targets"]]
    plain = [{key: value for key, value in row.items() if key != "targets"} for row in shown]
    order = lambda row: json.dumps(row, sort_keys=True)
    if sorted(plain, key=order) != sorted(expected, key=order) or any(
            register["texts"].get(key) != text for key, text in texts.items()):
        raise ValueError(f"{REGISTER} is out of date. Run {register['generated_by']}")


def collect(repo, triple, resources, *, font_sources=None, inferred_rust_sources=None, cargo_config=None):
    cargo_options = {}
    config_args = []
    if cargo_config is not None:
        config_args = ["--config", cargo_config]
        cargo_options["env"] = {**os.environ, "CARGO_HOME": str(repo.parent / "cargo-home")}
    metadata_args = ["cargo", "metadata", "--format-version=1", "--locked", "--offline", *config_args]
    metadata = json.loads(text(*metadata_args, "--filter-platform", triple, cwd=repo, **cargo_options))
    args = [part for name in PACKAGES for part in ("-p", name)]
    tree = text(
        "cargo", "tree", "--locked", "--offline", "--target", triple,
        "--edges", "normal,build", "--prefix", "none", "--format", "{p}", *args, *config_args,
        cwd=repo, **cargo_options
    )
    resolved = set()
    for line in tree.splitlines():
        if not line:
            continue
        package = re.match(r"(\S+) v(\S+)(?:\s|$)", line)
        if not package:
            raise ValueError(f"Unrecognized cargo tree package: {line}")
        resolved.add(package.groups())
    # The target filter can omit host build dependencies shown by cargo tree.
    if resolved - {(p["name"], p["version"]) for p in metadata["packages"]}:
        metadata = json.loads(text(*metadata_args, cwd=repo, **cargo_options))
    packages = {}
    for package in metadata["packages"]:
        key = (package["name"], package["version"])
        if key not in resolved:
            continue
        if key in packages:
            raise ValueError(f"Ambiguous package origin: {key}")
        packages[key] = package
    if resolved != packages.keys():
        raise ValueError(f"Missing Cargo package metadata: {sorted(resolved - packages.keys())}")
    notice_store = repo / "packaging/cargo-notices"
    supplement = json.loads((notice_store / "index.json").read_bytes())
    exact_sources = {
        (entry["name"], entry["version"]): (group, entry)
        for group in supplement for entry in group["packages"]
    }
    declared = declared_licenses(repo, notice_store)
    dependencies = []
    if cargo_config is not None:
        vendor = repo.resolve() / Path(cargo_config).parent / "vendor"
    for key in sorted(packages):
        package = packages[key]
        if cargo_config is not None:
            manifest_path = Path(package["manifest_path"]).resolve()
            if package["source"] is None:
                if not manifest_path.is_relative_to(repo.resolve()):
                    raise ValueError(f"Local dependency is outside the verified source: {key}")
            elif manifest_path != vendor / f"{key[0]}-{key[1]}" / "Cargo.toml":
                raise ValueError(f"Cargo dependency is outside the verified source: {key}")
        local_dispatch = package["source"] is None and package["name"] == "dispatch"
        if local_dispatch:
            manifest = Path("crates/dispatch-main/Cargo.toml")
            if key[1] != "0.2.0+ndms.1" or Path(package["manifest_path"]).resolve() != repo.resolve() / manifest:
                raise ValueError("Unexpected local dispatch source")
        elif package["source"] is None and package["name"] != "plughost-formats-winarm":
            continue
        inferred = set()
        record = dependency_files(package, resources, inferred_rust_sources=inferred)
        if local_dispatch:
            record["local_manifest"] = manifest.as_posix()
        if key in exact_sources and not set(record["notices"]) - inferred:
            group, entry = exact_sources[key]
            pinned = supplement_notices(package, group, entry, notice_store, resources)
            if pinned:
                for name in inferred:
                    (resources / name).unlink()
                record.update(pinned)
                inferred.clear()
        declaration = declared.get((*key, package["source"], package["license"]))
        if declaration and (not record["notices"] or "upstream_notice_source" in record):
            label, path, checksum = declaration
            name = f"notices/declared/LICENSE-{label}.txt"
            (resources / name).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(path, resources / name)
            record["notices"].append(name)
            record["declared_license_source"] = {
                "text": label, "crate_sha256": checksum,
                "authors": [author.partition("<")[0].strip() for author in package["authors"]],
            }
            if "upstream_notice_source" not in record:
                record["notice_review"] = "DECLARED LICENSE ONLY, REVIEW REQUIRED"
        if inferred_rust_sources is not None:
            inferred_rust_sources.update(inferred)
        dependencies.append(record)
        if font_sources is not None:
            for asset in record["embedded_font_candidates"]:
                label = f"{key[0]} {key[1]}: {asset['path']}"
                path = Path(package["manifest_path"]).parent / asset["path"]
                font_sources[label] = (path, asset["sha256"])
    return dependencies


def declared_licenses(repo, store):
    path = store / "declared/index.json"
    if not path.is_file():
        return {}
    declared = json.loads(path.read_bytes())
    records = {}
    for package in tomllib.loads((repo / "Cargo.lock").read_text(encoding="utf-8"))["package"]:
        entry = declared["packages"].get(package["name"])
        if (not entry or package.get("source") != "registry+https://github.com/rust-lang/crates.io-index"
                or entry["version"] != package["version"] or entry["checksum"] != package["checksum"]):
            continue
        label = entry["text"]
        spec = declared["texts"][label]
        original = (store / spec["file"]).resolve()
        if (label not in entry["license"].split(" OR ") or not original.is_relative_to(store.resolve())
                or sha256(original) != spec["sha256"]):
            raise ValueError(f"Invalid declared license text: {label}")
        key = (package["name"], package["version"], package["source"], entry["license"])
        records[key] = (label, original, entry["checksum"])
    return records


def supplement_notices(package, group, entry, store, resources):
    if package["source"] != "registry+https://github.com/rust-lang/crates.io-index":
        return {}
    origin = urlsplit(package["repository"] or "")
    repository = "/".join(origin.path.strip("/").split("/")[:2]).removesuffix(".git")
    if origin.hostname != "github.com" or repository.lower() != group["repository"].lower():
        return {}
    crate = Path(package["manifest_path"]).parent
    vcs_path = crate / ".cargo_vcs_info.json"
    if not vcs_path.is_file():
        return {}
    vcs = json.loads(vcs_path.read_bytes())
    git = vcs["git"]
    if git.get("dirty") or git["sha1"] != group["commit"]:
        return {}
    if "path_in_vcs" in vcs and (Path(vcs["path_in_vcs"]) / "Cargo.toml").as_posix() != entry["manifest"]:
        return {}
    revision = Path(group["repository"]) / group["commit"]
    notices = []
    for name, expected_sha in group["files"].items():
        original = (store / revision / name).resolve()
        relative = Path("notices/cargo-upstream") / revision / name
        output = (resources / relative).resolve()
        if not original.is_relative_to(store.resolve()) or not output.is_relative_to(resources.resolve()):
            raise ValueError(f"Invalid upstream notice path: {name}")
        if sha256(original) != expected_sha:
            raise ValueError(f"Upstream notice checksum changed: {revision / name}")
        output.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(original, output)
        notices.append(relative.as_posix())
    return {
        "notices": notices,
        "notice_review": "REVIEW REQUIRED",
        "upstream_notice_source": {
            "repository": f"https://github.com/{group['repository']}",
            "commit": group["commit"],
            "cargo_manifest": entry["manifest"],
        },
    }


def dependency_files(package, resources, *, inferred_rust_sources=None):
    directory = Path(package["manifest_path"]).parent.resolve()
    destination = resources / "notices" / f"{package['name']}-{package['version']}"
    files = {
        path for path in directory.rglob("*")
        if path.is_file() and not path.is_symlink() and NOTICE_NAME.search(path.name)
    }
    declared_license = None
    license_file = package.get("license_file")
    if license_file:
        declared_license = (directory / license_file).resolve(strict=True)
        if not declared_license.is_relative_to(directory) or not declared_license.is_file():
            raise ValueError(f"Invalid license file for {package['name']}")
        files.add(declared_license)
    font_directory = directory / "fonts"
    assets = []
    if font_directory.is_dir():
        files.update(path for path in font_directory.glob("*.txt") if path.is_file() and not path.is_symlink())
        assets = [
            {"path": str(path.relative_to(directory)), "sha256": sha256(path)}
            for path in sorted(font_directory.iterdir())
            if path.is_file() and not path.is_symlink() and path.suffix.lower() in {".otf", ".ttf", ".woff", ".woff2"}
        ]
    notices = []
    for path in sorted(files):
        relative = path.relative_to(directory)
        copied = destination / relative
        copied.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(path, copied)
        name = copied.relative_to(resources).as_posix()
        notices.append(name)
        # Preserve old package inventories while exposing source files matched by name.
        if inferred_rust_sources is not None and path != declared_license and path.suffix.lower() == ".rs":
            inferred_rust_sources.add(name)
    return {
        "name": package["name"],
        "version": package["version"],
        "license": package["license"],
        "repository": package["repository"],
        "source": package["source"],
        "notices": notices,
        "embedded_font_candidates": assets,
        "notice_review": "REVIEW REQUIRED" if files else "NO NOTICE FILE IN CARGO SOURCE",
    }


if __name__ == "__main__":
    import argparse

    from package import TARGETS

    parser = argparse.ArgumentParser(description="Collect notices for a local package build")
    parser.add_argument("--register", action="store_true", help=f"rewrite {REGISTER} for every release target")
    parser.add_argument("target", nargs="?", choices=TARGETS)
    parser.add_argument("resources", nargs="?", type=Path)
    args = parser.parse_args()
    if args.register == bool(args.target) or bool(args.target) != bool(args.resources):
        parser.error("give a target and a resources folder, or --register alone")
    repo = Path(__file__).resolve().parents[2]
    if args.register:
        document = json.dumps(build_register(repo, TARGETS), ensure_ascii=False, indent=1) + "\n"
        (repo / REGISTER).write_text(document, encoding="utf-8")
        raise SystemExit
    manifest = {
        "target": args.target,
        "cargo_lock_sha256": sha256(repo / "Cargo.lock"),
        "cargo_normal_and_build_dependencies": collect(repo, args.target, args.resources),
        **collect_notices(repo, args.resources),
    }
    (args.resources / "notices.json").write_text(
        json.dumps(manifest, indent=2, sort_keys=True) + "\n", encoding="utf-8"
    )
