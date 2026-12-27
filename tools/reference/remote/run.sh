#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
set -euo pipefail
umask 077

if [[ $# -ne 1 ]]; then
    printf '%s\n' 'Usage: run.sh PINNED_NOTA_CHECKOUT' >&2
    exit 2
fi

tools_dir=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
repo=$(cd "$tools_dir/../../.." && pwd)
nota=$(cd "$1" && pwd)
pin=ea4778c2d0b1048340542d955fdaec28642636e7
scratch=$(mktemp -d "${TMPDIR:-/tmp}/ndms-remote-compat.XXXXXXXX")
trap 'rm -rf -- "$scratch"' EXIT

git -C "$nota" archive "$pin" src/web/remote src/managed/Nota.App/Theme/Themes | tar -xf - -C "$scratch"
web="$scratch/src/web/remote"
if [[ -n ${REMOTE_NPM_CACHE:-} ]]; then
    cp -R "$REMOTE_NPM_CACHE" "$scratch/npm-cache"
fi
(
    cd "$web"
    touch "$scratch/npm-user" "$scratch/npm-global"
    export npm_config_userconfig="$scratch/npm-user" npm_config_globalconfig="$scratch/npm-global"
    export npm_config_cache="$scratch/npm-cache" npm_config_registry=https://registry.npmjs.org/
    export npm_config_offline=true
    if [[ ${REMOTE_NPM_FETCH:-0} == 1 ]]; then
        export npm_config_offline=false
    fi
    unset NODE_AUTH_TOKEN NPM_TOKEN
    npm ci --no-audit --no-fund
    npm run build -- --outDir "$scratch/dist"
    npm test
) >&2

mkdir "$scratch/fixture"
cp "$tools_dir/fixture.rs" "$scratch/fixture/main.rs"
cp "$repo/apps/desktop/src/playback/remote/input.rs" "$scratch/fixture/input.rs"
cp "$repo/Cargo.lock" "$scratch/Cargo.lock"
mkdir "$scratch/crates"
cp -R "$repo/crates/remote" "$scratch/crates/remote"
for crate in "$repo"/crates/*; do
    name=${crate##*/}
    if [[ -d "$crate" && "$name" != remote ]]; then
        ln -s "$crate" "$scratch/crates/$name"
    fi
done
python3 - "$scratch" "$repo" <<'PY'
import json
from pathlib import Path
import sys
import tomllib

scratch = Path(sys.argv[1])
with (Path(sys.argv[2]) / "Cargo.toml").open("rb") as manifest:
    workspace = tomllib.load(manifest)["workspace"]
header = f"""[workspace]
resolver = {json.dumps(workspace["resolver"])}
exclude = {json.dumps(workspace.get("exclude", []))}

[workspace.package]
version = {json.dumps(workspace["package"]["version"])}

[package]
name = "ndms_remote_browser_fixture"
version = "0.0.0"
edition = "2024"

[[bin]]
name = "ndms_remote_browser_fixture"
path = "fixture/main.rs"

[dependencies]
serde_json = "1"
"""
dependencies = "".join(
    f'ndms-{name} = {{ path = {json.dumps(str(scratch / "crates" / name))} }}\n'
    for name in ("engine", "midi", "project", "realtime", "remote", "session", "transport")
)
(scratch / "Cargo.toml").write_text(header + dependencies)
PY
if [[ -n ${REMOTE_CARGO_CACHE:-} ]]; then
    cp -R "$REMOTE_CARGO_CACHE" "$scratch/target"
fi
build_fixture() {
    CARGO_BUILD_JOBS=1 CARGO_TARGET_DIR="$scratch/target" cargo build --offline --manifest-path "$scratch/Cargo.toml"
}
build_fixture
cp "$scratch/target/debug/ndms_remote_browser_fixture" "$scratch/embedded"
mv "$scratch/crates/remote/client" "$scratch/embedded-assets"
cp -R "$scratch/dist" "$scratch/crates/remote/client"
build_fixture
cp "$scratch/target/debug/ndms_remote_browser_fixture" "$scratch/pinned"

unset DEBUG PWDEBUG NODE_DEBUG PLAYWRIGHT_DEBUG
node "$tools_dir/probe.mjs" "$scratch/pinned" "$scratch/embedded"
