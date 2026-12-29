# SPDX-License-Identifier: AGPL-3.0-only

"""Build release binaries from the Git and locked Cargo sources shipped with them."""

import gzip
import hashlib
import os
from pathlib import Path
import shlex
import shutil
import tarfile

from inventory import PACKAGES, sha256, source
from native import command, text
from source_crates import CONFIG, CRATES, cache_crate, locked_crates, prepare_offline

ARCHIVE = "NDMS-source.tar.gz"
LEGACY_METHOD = "cargo-release-from-archive-v1"
METHOD = "cargo-release-from-archive-v2"


def dependency_archives(repo, commit):
    return locked_crates(command("git", "cat-file", "blob", f"{commit}:Cargo.lock", cwd=repo))


def verify_archive(repo, commit, archive, destination=None, *, assets=None, crates=None):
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
    bundled = {f"{CRATES}/{name}": checksum for name, checksum in (crates or {}).items()}
    if crates is not None and any(Path(name).parts[0] in {CRATES, Path(CONFIG).parts[0]} for name in tracked):
        raise ValueError("Tracked source conflicts with the archived Cargo sources")
    directories = {parent.as_posix() for name in tracked.keys() | bundled.keys() for parent in Path(name).parents}
    directories.discard(".")
    count = len(tracked)
    if "Cargo.lock" not in tracked:
        raise ValueError("Missing tracked Cargo.lock")
    try:
        with tarfile.open(archive, "r:gz") as stream:
            for item in stream:
                if item.isdir() and not item.size and item.name in directories:
                    continue
                if not item.isfile() or (item.name not in tracked and item.name not in bundled):
                    raise ValueError(f"Unexpected source archive entry: {item.name}")
                if item.name in bundled:
                    executable = False
                    data = stream.extractfile(item).read()
                    if item.mode & 0o111 or hashlib.sha256(data).hexdigest() != bundled.pop(item.name):
                        raise ValueError(f"Archived Cargo source differs from Cargo.lock: {item.name}")
                else:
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
    if bundled:
        raise ValueError(f"Missing locked Cargo archive: {next(iter(bundled))}")
    return count


def cargo_args(target, *, bundled=True):
    return ["cargo", "build", "--release", "--offline", "--locked", "--target", target,
            *(arg for package in PACKAGES for arg in ("-p", package)),
            *(("--config", CONFIG) if bundled else ())]


def create_archive(repo, commit, archive, crates):
    git_tar = archive.with_suffix(".tmp")
    command("git", "-c", "core.autocrlf=false", "-c", "core.eol=lf", "-c", "tar.umask=0022",
            "archive", "--format=tar", "-o", git_tar, commit, cwd=repo)
    if crates:
        with tarfile.open(git_tar, "a") as stream:
            for name, checksum in sorted(crates.items()):
                path = cache_crate(name, checksum)
                item = tarfile.TarInfo(f"{CRATES}/{name}")
                with path.open("rb") as data:
                    item.size = os.fstat(data.fileno()).st_size
                    stream.addfile(item, data)
    with git_tar.open("rb") as data, archive.open("xb") as output:
        with gzip.GzipFile(filename="", fileobj=output, mode="wb", mtime=0) as compressed:
            shutil.copyfileobj(data, compressed)
    git_tar.unlink()


def prepare_source(repo, archive, *, source_archive=None, destination=None):
    checkout = source(repo)
    if checkout["checkout_dirty"]:
        raise ValueError("Commit local source changes before building from source")
    commit = checkout["checkout_commit"]
    crates = dependency_archives(repo, commit)
    if source_archive is None:
        create_archive(repo, commit, archive, crates)
    else:
        shutil.copyfile(source_archive, archive)
    count = verify_archive(repo, commit, archive, destination, crates=crates)
    return checkout, count, len(crates)


def linux_toolchain(target, root, work):
    root = root.resolve()
    work = work.resolve()
    gnu = target.replace("-unknown", "")
    libraries = [root / name for name in (f"usr/lib/{gnu}", f"lib/{gnu}", "usr/lib64", "lib64", "usr/lib", "lib")]
    libraries = [path for path in libraries if path.is_dir() and path.resolve().is_relative_to(root)]
    if not libraries or not (root / "usr/include").is_dir() or not (root / "usr/include").resolve().is_relative_to(root):
        raise ValueError("Linux sysroot needs target libraries and usr/include")
    tools = {}
    suffix = target.replace("-", "_")
    flags = [f"--sysroot={root}", *(f"-B{path}/" for path in libraries)]
    for tool in ("gcc", "g++", "ar"):
        name = f"{gnu}-{tool}"
        requested = name
        if tool == "g++":
            requested = os.environ.get(f"CXX_{target}") or os.environ.get(f"CXX_{suffix}") or name
        compiler = shutil.which(requested)
        if not compiler:
            raise ValueError(f"Missing tool for the Linux sysroot: {requested}")
        if tool == "ar":
            tools[tool] = compiler
            continue
        wrapper = work / name
        wrapper.write_text("#!/bin/sh\nexec " + shlex.join([compiler, *flags]) + ' "$@"\n', encoding="utf-8")
        wrapper.chmod(0o755)
        tools[tool] = str(wrapper)

    # Native GCC can prefer the host multiarch directory even with --sysroot.
    probe = work / "sysroot.c"
    probe.write_text("int main(void) { return 0; }\n", encoding="ascii")
    linked = text(tools["gcc"], "-Wl,-t", probe, "-o", work / "sysroot-probe")
    libc = {Path(line).resolve() for line in linked.splitlines() if line.endswith("/libc.so.6")}
    if len(libc) != 1 or not all(path.is_relative_to(root) for path in libc):
        raise ValueError("Compiler did not link libc.so.6 from the requested sysroot")
    pkg_dirs = [path / "pkgconfig" for path in libraries] + [root / "usr/share/pkgconfig"]
    settings = {
        "CC": tools["gcc"], "CXX": tools["g++"], "AR": tools["ar"],
        "PKG_CONFIG_SYSROOT_DIR": str(root), "PKG_CONFIG_PATH": "",
        "PKG_CONFIG_LIBDIR": os.pathsep.join(str(path) for path in pkg_dirs),
    }
    env = {f"{key}_{form}": value for key, value in settings.items() for form in (target, suffix)}
    env[f"CARGO_TARGET_{suffix.upper()}_LINKER"] = tools["gcc"]
    return env, {"gnu_target": gnu, "gcc": text(tools["gcc"], "-dumpfullversion").strip(),
                 "cxx": text(tools["g++"], "--version").splitlines()[0],
                 "libc_sha256": sha256(libc.pop())}


def compile_source(repo, target, work, names, *, source_archive=None, sysroot=None):
    # A target-specific AWS-LC override takes precedence over Cargo's generic setting.
    for suffix in ("", "_" + target.replace("-", "_").lower()):
        if (any("AWS_LC_SYS_" + name + suffix in os.environ for name in ("SYSTEM_DIR", "SYSTEM_BINDINGS"))
                or os.environ.get("AWS_LC_SYS_USE_SYSTEM" + suffix, "0").lower() not in ("0", "false", "no")):
            raise ValueError("Source builds require the bundled AWS-LC library")
    toolchain = linux_toolchain(target, sysroot, work) if sysroot is not None else None
    archive = work / ARCHIVE
    extracted = work / "source"
    checkout, count, locked = prepare_source(repo, archive, source_archive=source_archive, destination=extracted)
    prepare_offline(extracted)
    # The Cargo output lock is released before we hash and copy the executables.
    target_dir = work / "target"
    target_dir.mkdir()
    rustc = shutil.which(os.environ.get("RUSTC") or "rustc")
    if rustc is None:
        raise ValueError("Cannot locate Rust compiler")
    rustc = os.path.abspath(rustc)
    args = cargo_args(target)
    record = {
        "method": METHOD, "command": args, "commit": checkout["checkout_commit"], "source_files": count,
        "archive_sha256": sha256(archive), "locked_crates": locked,
        "rustc": text(rustc, "--version", cwd=extracted).strip(),
        "cargo": text("cargo", "--version", cwd=extracted).strip(),
    }
    env = {**os.environ, "RUSTC": rustc, "CARGO_BUILD_BUILD_DIR": str(target_dir),
           "CARGO_HOME": str(work / "cargo-home")}
    if toolchain:
        overrides, record["linux_sysroot"] = toolchain
        env.update(overrides)
    command(*args, "--target-dir", target_dir, cwd=extracted, env=env)
    if checkout != source(repo):
        raise ValueError("Source checkout changed during compilation")
    binaries = target_dir / target / "release"
    record["executables"] = {name: sha256(binaries / name) for name in names}
    return binaries, archive, record


def verify_build(repo, target, checkout, archive, executable_hashes, *, assets=None, destination=None):
    build = checkout["binary_build_source"]
    if build == "UNVERIFIED":
        return None
    bundled = isinstance(build, dict) and build.get("method") == METHOD
    if (not isinstance(build, dict) or build.get("method") not in {LEGACY_METHOD, METHOD} or checkout["checkout_dirty"]
            or build.get("commit") != checkout["checkout_commit"]
            or build.get("command") != cargo_args(target, bundled=bundled)
            or not all(isinstance(build.get(tool), str) and build[tool].startswith(tool + " ")
                       for tool in ("rustc", "cargo"))
            or build.get("archive_sha256") != sha256(archive)
            or build.get("executables") != executable_hashes):
        raise ValueError("Package differs from the recorded local Cargo build")
    crates = dependency_archives(repo, checkout["checkout_commit"]) if bundled else None
    if bundled and build.get("locked_crates") != len(crates):
        raise ValueError("Archived Cargo source count differs from Cargo.lock")
    if not bundled:
        destination = None
    if verify_archive(repo, checkout["checkout_commit"], archive, destination, assets=assets,
                      crates=crates) != build.get("source_files"):
        raise ValueError("Source archive file count differs")
    if destination is not None:
        prepare_offline(destination)
    return build


def inventory_source(repo, build, extracted):
    if build is not None and build["method"] == METHOD:
        return extracted, {"cargo_config": CONFIG}
    return repo, {}
