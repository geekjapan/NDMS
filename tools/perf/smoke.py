#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""Build the command-line renderer and check the engine against the reference audio."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools/package"))

from check_project import exercise


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--release", action="store_true")
    args = parser.parse_args()
    profile = ["--release"] if args.release else []
    build = subprocess.run(["cargo", "build", "--locked", "-p", "ndms-cli", *profile,
                            "--message-format=json-render-diagnostics"],
                           cwd=ROOT, check=True, stdout=subprocess.PIPE, text=True)
    programs = [message["executable"] for message in map(json.loads, build.stdout.splitlines())
                if message.get("executable")]
    cli, = programs
    with tempfile.TemporaryDirectory(prefix="ndms-smoke-") as scratch:
        report = exercise(Path(cli), Path(scratch).resolve())
    print(json.dumps({"program": os.path.relpath(cli, ROOT), **report}, indent=2))


if __name__ == "__main__":
    main()
