# SPDX-License-Identifier: AGPL-3.0-only

import os
import re
import subprocess
import sys


def command(*args, cwd=None, env=None, timeout=None):
    return subprocess.run(args, cwd=cwd, env=env, check=True, stdout=subprocess.PIPE, timeout=timeout).stdout


def text(*args, cwd=None, env=None, timeout=None):
    return command(*args, cwd=cwd, timeout=timeout, env={**(env or os.environ), "LC_ALL": "C"}).decode("utf-8")


def inspect(executable, target):
    kind, arch = target
    if kind == "macos":
        if sys.platform != "darwin":
            raise ValueError("Mach-O validation requires macOS")
        architectures = text("/usr/bin/lipo", "-archs", executable).split()
        libraries = re.findall(r"^\s*(.+?) \(compatibility version", text("/usr/bin/otool", "-L", executable), re.M)
        if any(not path.startswith(("/System/Library/", "/usr/lib/")) for path in libraries):
            raise ValueError(f"{executable.name} has a non-system Mach-O dependency: {libraries}")
        build = text("/usr/bin/otool", "-l", executable)
        minimums = re.findall(
            r"^\s*cmd (?:LC_VERSION_MIN_MACOSX\s+cmdsize \d+\s+version"
            r"|LC_BUILD_VERSION\s+cmdsize \d+\s+platform (?:1|MACOS)\s+minos)"
            r"\s+(\d+(?:\.\d+){1,2})[ \t]*$", build, re.M | re.I,
        )
        metadata = {"minimum_macos": max(minimums, key=version) if minimums else None}
    elif kind == "windows":
        report = text("llvm-objdump", "--file-headers", "--private-headers", executable)
        machine = re.search(r"file format coff-(\S+)", report)
        architectures = [{"arm64": "aarch64", "x86-64": "x86_64"}.get(machine[1], machine[1])] if machine else []
        libraries = re.findall(r"DLL Name:\s*([^\r\n]+)", report)
        metadata = {}
    else:
        report = text("readelf", "--file-header", "--dynamic", "--version-info", executable)
        machine = re.search(r"^\s*Machine:\s*(.+)$", report, re.M)
        architectures = [
            {"AArch64": "aarch64", "Advanced Micro Devices X86-64": "x86_64"}.get(machine[1], machine[1])
        ] if machine else []
        libraries = re.findall(r"\(NEEDED\).*\[([^\]]+)\]", report)
        metadata = {"maximum_glibc_symbol_version": None}
        for namespace in ("GLIBC", "GLIBCXX", "CXXABI"):
            versions = re.findall(rf"\b{namespace}_(\d+(?:\.\d+)+)", report)
            if versions:
                metadata[f"maximum_{namespace.lower()}_symbol_version"] = max(versions, key=version)

    if architectures != [arch]:
        raise ValueError(f"{executable.name} must be single-architecture {arch}; found {architectures}")
    if not libraries:
        raise ValueError(f"No dynamic dependencies could be inspected for {executable.name}")
    for library in libraries:
        name = library.lower().replace("-", "_")
        if "nota_engine" in name or "coreclr" in name or "hostfxr" in name:
            raise ValueError(f"Legacy runtime dependency in {executable.name}: {library}")
    return {"architecture": arch, "linked_libraries": sorted(set(libraries)), **metadata}


def version(value):
    return tuple(int(part) for part in value.split("."))
