# SPDX-License-Identifier: AGPL-3.0-only

"""Build both fixed Nota revisions from local Git objects in a private work directory."""

import hashlib
import io
import os
from pathlib import Path
import re
import shutil
import subprocess
import tarfile


HERE = Path(__file__).resolve().parent
HISTORICAL = "f556e2ad5ef309a31ab4ed259e1b585aee3d8b10"
PINNED = "ea4778c2d0b1048340542d955fdaec28642636e7"
NATIVE = "src/native/nota.engine"
MANAGED = "src/managed"
ASSEMBLIES = ("Nota.Engine", "Nota.Application", "Nota.Infrastructure")
MANUAL = "assets/manual/manual-index.json.gz"
SOURCE_PATHS = (NATIVE, *(f"{MANAGED}/{name}" for name in ASSEMBLIES),
                "VERSION", "Directory.Build.props", MANUAL)
MEDIA_SUFFIXES = {".wav", ".aiff", ".aif", ".flac", ".mp3", ".mp4", ".m4a", ".ogg",
                  ".opus", ".mid", ".midi", ".sf2", ".webm"}
CACHED_PACKAGES = ("nlohmann_json", "dr_libs", "miniaudio", "signalsmith_linear",
                   "signalsmith_stretch", "hiir", "flac", "rtmidi", "lame", "JUCE", "vst2sdk")


def sha256(path):
    with path.open("rb") as handle:
        return hashlib.file_digest(handle, "sha256").hexdigest()


def git(repo, *args):
    return subprocess.check_output(["git", "-C", repo, *args], env=git_environment())


def git_environment():
    return {**os.environ, "GIT_NO_LAZY_FETCH": "1", "GIT_OPTIONAL_LOCKS": "0",
            "GIT_NO_REPLACE_OBJECTS": "1", "GIT_TERMINAL_PROMPT": "0", "GIT_ALLOW_PROTOCOL": ""}


def checked(command, directory, log, env=None):
    with log.open("x") as handle:
        result = subprocess.run(command, cwd=directory, env=env, stdout=handle,
                                stderr=subprocess.STDOUT, check=False)
    if result.returncode:
        raise ValueError(f"{command[0]} exited {result.returncode}. See {log}")


def extract_sources(repo, commit, directory, source_paths=SOURCE_PATHS, suffixes=None):
    files = []
    for entry in git(repo, "ls-tree", "-rz", commit, "--", *source_paths).split(b"\0"):
        if not entry:
            continue
        metadata, raw_name = entry.split(b"\t", 1)
        mode, object_type, object_id = metadata.split()
        name = os.fsdecode(raw_name)
        path = Path(name)
        if path.suffix.lower() in MEDIA_SUFFIXES or name.startswith(f"{NATIVE}/tests/"):
            continue
        if suffixes is not None and name not in source_paths and path.suffix not in suffixes:
            continue
        if path.is_absolute() or ".." in path.parts or object_type != b"blob" or mode not in (b"100644", b"100755"):
            raise ValueError(f"Unexpected reference source entry: {name}")
        files.append((name, mode, object_id))
    # git archive may consult unrelated blobs in a partial checkout. Read only the selected object IDs.
    result = subprocess.run(["git", "-C", repo, "cat-file", "--batch"],
                            input=b"".join(object_id + b"\n" for _, _, object_id in files),
                            stdout=subprocess.PIPE, env=git_environment(), check=True)
    blobs = io.BytesIO(result.stdout)
    archive = directory.parent / "source.tar"
    directory.mkdir()
    with tarfile.open(archive, "x") as bundle:
        for name, mode, object_id in files:
            header = blobs.readline().split()
            if len(header) != 3 or header[:2] != [object_id, b"blob"]:
                raise ValueError(f"Missing local Git blob {name} at {commit}")
            size = int(header[2])
            content = blobs.read(size)
            if len(content) != size or blobs.read(1) != b"\n":
                raise ValueError(f"Truncated Git blob: {name}")
            item = tarfile.TarInfo(name)
            item.size = size
            item.mode = int(mode, 8) & 0o777
            bundle.addfile(item, io.BytesIO(content))
            path = directory / name
            path.parent.mkdir(exist_ok=True, parents=True)
            path.write_bytes(content)
            path.chmod(item.mode)
    return sha256(archive)


def dependency_manifest(source):
    path = source / NATIVE / "cmake/dependencies.cmake"
    declarations = "\n".join(line for line in path.read_text().splitlines()
                             if line.strip() and not line.lstrip().startswith("#"))
    return hashlib.sha256(declarations.encode()).hexdigest()


def copy_dependencies(cache, out, sources):
    if cache is None:
        return [], "upstream-pinned"
    if len({dependency_manifest(source) for source in sources}) != 1:
        raise ValueError("Native dependency declarations differ between the fixed revisions")
    opts = []
    deps = out / "dependencies"
    deps.mkdir()
    for name in CACHED_PACKAGES:
        lower = name.lower()
        target = deps / lower
        shutil.copytree(cache / "_deps" / f"{lower}-src", target, symlinks=True)
        opts.append(f"-DCPM_{name}_SOURCE={target}")
    return opts, "caller-supplied-source-cache"


def build_native(directory, source, options, cache, env, jobs):
    target = directory / "native"
    if cache is not None:
        cpm = cache / "_cpm/CPM.cmake"
        expected = re.search(r'set\(CPM_SHA256 "([a-f0-9]{64})"\)',
                             (source / NATIVE / "CMakeLists.txt").read_text())
        if not expected or sha256(cpm) != expected[1]:
            raise ValueError("Cached CPM script does not match the fixed revision")
        (target / "_cpm").mkdir(parents=True)
        shutil.copyfile(cpm, target / "_cpm/CPM.cmake")
    checked(["cmake", "-S", source / NATIVE, "-B", target, "-G", "Unix Makefiles",
             "-DCMAKE_BUILD_TYPE=Release", "-DCMAKE_OSX_ARCHITECTURES=arm64",
             "-DNOTA_UNIVERSAL_BINARY=OFF", "-DNOTA_ENABLE_LTO=OFF", "-DNOTA_BUILD_TESTS=OFF",
             "-DNOTA_BUILD_RENDER_PROBE=OFF", *options], directory, directory / "configure.log", env)
    checked(["cmake", "--build", target, "--parallel", str(jobs), "--target", "nota_engine"],
            directory, directory / "native-build.log", env)
    library = target / "libnota_engine.dylib"
    if subprocess.check_output(["lipo", "-archs", library], text=True).strip() != "arm64":
        raise ValueError(f"Expected an arm64 library: {library}")
    return library


def build_managed(directory, config, env):
    probe = directory / "probe"
    probe.mkdir()
    for name in ("Program.cs", "Probe.csproj"):
        shutil.copyfile(HERE / name, probe / name)
    checked(["dotnet", "restore", "Probe.csproj", "--configfile", config, "--disable-parallel"],
            probe, directory / "managed-restore.log", env)
    checked(["dotnet", "build", "Probe.csproj", "--no-restore", "-c", "Release", "-m:1"],
            probe, directory / "managed-build.log", env)
    binaries = probe / "bin/Release/net10.0"
    for library in sorted((directory / "native").glob("libnota*.dylib")):
        (binaries / library.name).symlink_to(library)
    return binaries / "Probe.dll"


def build_references(args, out, env):
    revisions = [(38, args.historical_source, HISTORICAL), (39, args.pinned_source, PINNED)]
    records = {}
    sources = []
    for version, repo, commit in revisions:
        if git(repo, "rev-parse", "HEAD").decode().strip() != commit:
            raise ValueError(f"A local checkout at the exact Nota commit {commit} is required")
        directory = out / f"reference-v{version}"
        directory.mkdir()
        source = directory / "source"
        records[version] = {"commit": commit, "source_archive_sha256": extract_sources(repo, commit, source),
                            "version": (source / "VERSION").read_text().strip(),
                            "dependency_declarations_sha256": dependency_manifest(source),
                            "project_store_sha256": sha256(source / MANAGED / "Nota.Infrastructure/Persistence/ProjectStore.cs")}
        sources.append(source)

    options, cache_mode = copy_dependencies(args.native_cache, out, sources)
    config = out / "NuGet.Config"
    cache_source = ""
    if args.nuget_cache is not None:
        shutil.copytree(args.nuget_cache, env["NUGET_PACKAGES"], symlinks=True)
    else:
        cache_source = '<add key="nuget.org" value="https://api.nuget.org/v3/index.json" />'
    config.write_text(f"<configuration><packageSources><clear />{cache_source}</packageSources></configuration>\n")

    probes = {}
    for (version, _, _), source in zip(revisions, sources, strict=True):
        print(f"Building Nota v{version}. Logs: {source.parent}", flush=True)
        library = build_native(source.parent, source, options, args.native_cache, env, args.jobs)
        probe = build_managed(source.parent, config, env)
        records[version]["native_cache"] = cache_mode
        records[version]["native_sha256"] = sha256(library)
        records[version]["managed_sha256"] = {name: sha256(probe.parent / f"{name}.dll") for name in ASSEMBLIES}
        probes[version] = probe
    records[38]["public_tag"] = "v0.63.1"
    return probes, records
