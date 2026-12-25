# SPDX-License-Identifier: AGPL-3.0-only
{ pkgs ? import <nixpkgs> {} }:
pkgs.mkShell {
  inputsFrom = [ (import ./default.nix { inherit pkgs; }) ];
  packages = with pkgs; [ cargo rustc rustfmt clippy python3 binutils ];
}
