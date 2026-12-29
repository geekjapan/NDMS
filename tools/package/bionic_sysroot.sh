#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
set -euo pipefail

cd "$(dirname -- "$0")/../.."
if [[ $PWD == *[\"\\[:space:]]* ]]; then
    echo 'Use a checkout path without spaces, double quotes or backslashes for APT and CXXFLAGS.' >&2
    exit 1
fi
mkdir -p target
work=$(mktemp -d "$PWD/target/bionic-amd64.XXXXXXXX")
cd "$work"
mkdir -p etc/{apt.conf.d,sources.list.d,trusted.gpg.d,preferences.d,auth.conf.d} \
    state/lists/partial cache/archives/partial log tmp deb root
export HOME="$work" TMPDIR="$work/tmp" APT_CONFIG="$work/apt.conf"
touch state/status
printf '%s\n' "Dir::Etc \"$work/etc\";" "Dir::State \"$work/state\";" \
    "Dir::State::status \"$work/state/status\";" "Dir::Cache \"$work/cache\";" \
    "Dir::Log \"$work/log\";" 'Acquire::Languages "none";' \
    'Acquire::https::AllowRedirect "false";' > "$APT_CONFIG"
echo 'deb [arch=amd64 signed-by=/usr/share/keyrings/ubuntu-archive-keyring.gpg] https://archive.ubuntu.com/ubuntu bionic main' > etc/sources.list
apt-get --error-on=any update >&2
cd deb
apt-get download libc6=2.27-3ubuntu1 libc6-dev=2.27-3ubuntu1 linux-libc-dev=4.15.0-20.21 \
    libasound2=1.1.3-5 libasound2-dev=1.1.3-5 libgcc1=1:8-20180414-1ubuntu2 \
    libstdc++6=8-20180414-1ubuntu2 libgcc-7-dev=7.3.0-16ubuntu3 libstdc++-7-dev=7.3.0-16ubuntu3 >&2
sha256sum ./*.deb > SHA256SUMS
for package in ./*.deb; do
    dpkg-deb -x "$package" "$work/root"
done

cd "$work/root"
# The .deb files assume /lib belongs to the target.
find . -type l -lname '/*' -print0 | while IFS= read -r -d '' link; do
    destination="$PWD$(readlink "$link")"
    test -f "$destination"
    ln -srf "$destination" "$link"
done

# Keep GCC's linker script. Rust's -nodefaultlibs still needs libgcc.a for __cpu_model.
for name in libgcc.a libgcc_s.so libstdc++.so; do
    ln -sr "usr/lib/gcc/x86_64-linux-gnu/7/$name" usr/lib/x86_64-linux-gnu/
done
printf '%s\n' "$PWD"
