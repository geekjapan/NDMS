# SPDX-License-Identifier: AGPL-3.0-only
{
  description = "NDMS digital audio workstation";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/ff8c1669a92f2e940794464130164ea73ed8c9a6";

  outputs = { self, nixpkgs }:
    let
      systems = nixpkgs.lib.genAttrs [ "aarch64-linux" "x86_64-linux" ];
    in {
      packages = systems (system: {
        default = import ./packaging/nix { pkgs = nixpkgs.legacyPackages.${system}; };
      });

      apps = systems (system:
        let
          package = self.packages.${system}.default;
          app = name: {
            type = "app";
            program = "${package}/bin/${name}";
            meta = { inherit (package.meta) description; };
          };
        in {
          default = app "ndms-desktop";
          cli = app "ndms";
        });

      checks = systems (system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
          package = self.packages.${system}.default;
        in {
          project = pkgs.runCommand "ndms-project-check" { nativeBuildInputs = [ pkgs.python3 ]; } ''
            export HOME="$TMPDIR"
            ${package}/bin/ndms-desktop --version
            cd ${self}/tools/package
            python3 -B - <<'PY' > "$out"
            import json, os
            from pathlib import Path
            from check_project import exercise

            print(json.dumps(exercise(Path("${package}/bin/ndms"), Path(os.environ["TMPDIR"]))))
            PY
          '';
        });

      devShells = systems (system: {
        default = import ./packaging/nix/shell.nix { pkgs = nixpkgs.legacyPackages.${system}; };
      });
    };
}
