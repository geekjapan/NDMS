# SPDX-License-Identifier: AGPL-3.0-only
{ pkgs ? import <nixpkgs> {} }:
let
  root = ../..;
  version = (builtins.fromTOML (builtins.readFile (root + "/apps/desktop/Cargo.toml"))).package.version;
  runtimeLibraries = with pkgs; [
    alsa-lib libGL libxkbcommon wayland
    xorg.libX11 xorg.libXcursor xorg.libXi xorg.libXrandr
  ];
in
pkgs.rustPlatform.buildRustPackage {
  pname = "ndms";
  inherit version;
  src = pkgs.lib.cleanSourceWith {
    src = pkgs.lib.cleanSource root;
    filter = path: type: !(type == "directory" && builtins.elem (baseNameOf path) [ "target" ".orca" ".serena" ]);
  };
  cargoLock.lockFile = root + "/Cargo.lock";
  nativeBuildInputs = with pkgs; [ pkg-config makeWrapper ];
  buildInputs = runtimeLibraries;
  cargoBuildFlags = [
    "-p" "ndms-cli"
    "-p" "ndms-desktop"
    "-p" "ndms-plugin-host"
    "-p" "ndms-script-host"
  ];
  doCheck = false;
  postInstall = ''
    for executable in ndms ndms-desktop ndms-plugin-host ndms-plugin-scan ndms-script-host; do
      test -x "$out/bin/$executable"
    done
    wrapProgram "$out/bin/ndms-desktop" --prefix LD_LIBRARY_PATH : "${pkgs.lib.makeLibraryPath runtimeLibraries}"
    mkdir -p "$out/share/ndms"
    cp LICENSE AUTHORS Cargo.lock "$out/share/ndms/"
    mkdir -p "$out/share/ndms/notices/signalsmith"
    (cd crates/clip/vendor && cp --parents README.md signalsmith-linear/LICENSE.txt \
      signalsmith-stretch/LICENSE.txt "$out/share/ndms/notices/signalsmith/")
    install -Dm644 packaging/linux/io.github.geekjapan.ndms.desktop \
      "$out/share/applications/io.github.geekjapan.ndms.desktop"
    install -Dm644 packaging/linux/ndms.svg "$out/share/icons/hicolor/scalable/apps/ndms.svg"
  '';
  meta = {
    description = "NDMS digital audio workstation";
    mainProgram = "ndms-desktop";
    license = pkgs.lib.licenses.agpl3Only;
    platforms = [ "x86_64-linux" "aarch64-linux" ];
  };
}
