#!/bin/bash
# SPDX-License-Identifier: AGPL-3.0-only
set -euo pipefail
umask 077
export LC_ALL=C

fail() {
    printf '%s\n' "$*" >&2
    exit 1
}

if [[ $# != 2 && ( $# != 4 || ${3:-} != --check-save-as ) ]]; then
    fail 'Usage: bash tools/reference/capture.sh PATH_TO_NOTA EMPTY_OUTPUT_DIR [--check-save-as SYNTHETIC_BUNDLE]'
fi
[[ $(uname -sm) == 'Darwin arm64' ]] || fail 'macOS arm64 is required.'
[[ -d $1 ]] || fail 'PATH_TO_NOTA must be a local checkout.'
[[ -d $2 && ! -L $2 ]] || fail 'EMPTY_OUTPUT_DIR must be an existing directory, not a symlink.'
source_tree=$(cd -- "$1" && pwd -P)
output=$(cd -- "$2" && pwd -P)
here=$(cd -- "$(dirname -- "$0")" && pwd -P)
fixture="$here/../../tests/reference/offline128.f32le"
rev=ea4778c2d0b1048340542d955fdaec28642636e7
[[ $(git -C "$source_tree" rev-parse --verify "$rev^{commit}") == "$rev" ]] || fail "Local Nota commit $rev is required."
case "$output/" in
    "$source_tree/"*) fail 'Choose an output directory outside the Nota checkout.' ;;
esac
[[ -z $(find "$output" -mindepth 1 -maxdepth 1 -print -quit) ]] || fail 'EMPTY_OUTPUT_DIR must be empty.'
for tool in cmake dotnet python3 rustc xcrun lipo; do
    command -v "$tool" >/dev/null || fail "Required tool: $tool"
done
save_as=${4:-}
if [[ $# == 4 ]]; then
    [[ -d $save_as && ! -L $save_as ]] || fail 'Save As input must be a synthetic bundle directory.'
    save_as=$(cd -- "$save_as" && pwd -P)
fi

# mkdir makes the empty-directory check exclusive across capture processes.
lock="$output/.capture"
mkdir -- "$lock" || fail 'Could not claim the output directory.'
trap 'rmdir -- "$lock"' EXIT
work=$(mktemp -d "${TMPDIR:-/tmp}/ndms-reference.XXXXXXXX")
cd -- "$work"
work=$(pwd -P)
printf 'Work directory and build logs: %s\n' "$work" >&2
mkdir -p baseline probe results data/net data/rust data/save-as
python3 "$here/capture_data.py" impulse results/impulse.wav

git -C "$source_tree" archive "$rev" src/native/nota.engine src/managed/Nota.Engine \
    src/managed/Nota.Application src/managed/Nota.Infrastructure VERSION Directory.Build.props \
    assets/manual/manual-index.json.gz | tar -xf - -C baseline
cp "$here/Format.csproj" "$here/Program.cs" "$here/abi.rs" probe/
export DOTNET_CLI_HOME="$work/dotnet" DOTNET_CLI_TELEMETRY_OPTOUT=1 DOTNET_NOLOGO=1
export NUGET_PACKAGES="$work/packages" DOTNET_GENERATE_ASPNET_CERTIFICATE=false
export NUGET_HTTP_CACHE_PATH="$work/nuget-http"
cat > NuGet.Config <<'CONFIG'
<?xml version="1.0" encoding="utf-8"?>
<configuration>
  <packageSources>
    <clear />
    <add key="nuget.org" value="https://api.nuget.org/v3/index.json" />
  </packageSources>
</configuration>
CONFIG

printf 'Configure and build the pinned native library.\n' >&2
cmake -S baseline/src/native/nota.engine -B build -G 'Unix Makefiles' \
    -DCMAKE_BUILD_TYPE=Release -DCMAKE_OSX_ARCHITECTURES=arm64 \
    -DNOTA_UNIVERSAL_BINARY=OFF -DNOTA_ENABLE_LTO=OFF -DNOTA_BUILD_TESTS=OFF >configure.log 2>&1 \
    || fail 'Native configure failed. See configure.log in the work directory.'
cmake --build build --parallel 4 --target nota_engine >native-build.log 2>&1 \
    || fail 'Native build failed. See native-build.log in the work directory.'
[[ $(lipo -archs build/libnota_engine.dylib) == arm64 ]] || fail 'Expected an arm64 native library.'

dotnet restore probe/Format.csproj --configfile "$work/NuGet.Config" >managed-build.log 2>&1 \
    || fail '.NET restore failed. See managed-build.log in the work directory.'
dotnet build probe/Format.csproj --no-restore -c Release >>managed-build.log 2>&1 \
    || fail '.NET build failed. See managed-build.log in the work directory.'
managed=probe/bin/Release/net10.0
for lib in "$work"/build/libnota*.dylib; do
    ln -s "$lib" "$managed/"
done
rustc --edition 2024 -L "native=$work/build" -C "link-arg=-Wl,-rpath,$work/build" \
    -o probe/abi probe/abi.rs >rust-build.log 2>&1 \
    || fail 'Rust build failed. See rust-build.log in the work directory.'

NOTA_DATA_DIR="$work/data/net" dotnet "$managed/Format.dll" "$work/results/impulse.wav" "$work/results" 2>&1 \
    | tee project.log
NOTA_DATA_DIR="$work/data/rust" ./probe/abi "$work/results/impulse.wav" "$work/results/reference.pcm" 2>&1 \
    | tee audio.log
cp project.log audio.log results/
cmp results/reference.pcm results/source.nota.pcm
cmp results/reference.pcm results/copy.nota.pcm

fixture_check=not_run
if [[ -f $fixture ]]; then
    cmp results/reference.pcm "$fixture"
    fixture_check=pass
fi
save_as_check=not_run
if [[ -n $save_as ]]; then
    python3 "$here/capture_data.py" copy-save-as "$save_as" "$work/save-as.nota" results/source.nota/project.json
    NOTA_DATA_DIR="$work/data/save-as" dotnet "$managed/Format.dll" --check-save-as "$work/save-as.nota" \
        "$work/save-as.pcm" 2>&1 | tee save-as.log
    cmp results/reference.pcm save-as.pcm
    save_as_check=pass
fi

python3 "$here/capture_data.py" receipt "$rev" "$fixture_check" "$save_as_check"
[[ -z $(find "$output" -mindepth 1 -maxdepth 1 ! -name .capture -print -quit) ]] \
    || fail 'Output directory changed during capture.'
for artifact in results/*; do
    if [[ $artifact != results/capture.json ]]; then
        cp -nR "$artifact" "$output/"
    fi
done
cp -n results/capture.json "$output/"
cmp results/capture.json "$output/capture.json"
printf 'PASS capture: %s\n' "$output"
