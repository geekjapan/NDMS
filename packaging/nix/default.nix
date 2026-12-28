# SPDX-License-Identifier: AGPL-3.0-only
{ pkgs ? import <nixpkgs> {} }:
let
  root = ../..;
  version = (builtins.fromTOML (builtins.readFile (root + "/Cargo.toml"))).workspace.package.version;
  x11 = with pkgs; [ libx11 libxcursor libxi libxrandr libxcb libxkbcommon ];
  runtimeLibraries = with pkgs; [ alsa-lib libGL wayland ] ++ x11;
in
pkgs.rustPlatform.buildRustPackage {
  pname = "ndms";
  inherit version;
  src = pkgs.lib.cleanSourceWith {
    src = pkgs.lib.cleanSource root;
    filter = path: type: !(type == "directory" && builtins.elem (baseNameOf path) [ "target" ".orca" ".serena" ]);
  };
  cargoLock.lockFile = root + "/Cargo.lock";
  nativeBuildInputs = with pkgs; [ pkg-config patchelf python3 ];
  buildInputs = runtimeLibraries;
  # cargoSetupHook selects a system AWS-LC. Use the source pinned by Cargo.lock for this build.
  preBuild = ''export AWS_LC_SYS_USE_SYSTEM=0'';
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
    mkdir -p "$out/share/ndms"
    cp LICENSE AUTHORS Cargo.lock "$out/share/ndms/"
    python3 -B tools/package/inventory.py "${pkgs.stdenv.hostPlatform.rust.rustcTarget}" "$out/share/ndms"
    install -Dm644 packaging/linux/io.github.geekjapan.ndms.desktop \
      "$out/share/applications/io.github.geekjapan.ndms.desktop"
    install -Dm644 packaging/linux/ndms.svg "$out/share/icons/hicolor/scalable/apps/ndms.svg"
  '';
  # Plug-ins loaded by the isolated workers also need an inherited X11 search path.
  postFixup = ''
    patchelf --add-rpath "${pkgs.lib.makeLibraryPath runtimeLibraries}" "$out/bin/ndms-desktop"
    for worker in ndms-plugin-host ndms-plugin-scan; do
      patchelf --force-rpath --add-rpath "${pkgs.lib.makeLibraryPath x11}" "$out/bin/$worker"
    done
  '';
  meta = {
    description = "NDMS digital audio workstation";
    mainProgram = "ndms-desktop";
    license = pkgs.lib.licenses.agpl3Only;
    platforms = [ "x86_64-linux" "aarch64-linux" ];
  };
}
