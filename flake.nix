{
  description = "nixos-info: check installed NixOS packages against their upstream sources";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-26.05";
    flake-utils.url = "github:numtide/flake-utils";
  };

  outputs =
    { self, nixpkgs, flake-utils }:
    flake-utils.lib.eachDefaultSystem (
      system:
      let
        pkgs = nixpkgs.legacyPackages.${system};
      in
      {
        packages.default = pkgs.rustPlatform.buildRustPackage {
          pname = "nixos-info";
          version = "0.1.0";
          src = self;
          cargoLock = {
            lockFile = ./Cargo.lock;
          };
          nativeBuildInputs = [ pkgs.pkg-config ];
          buildInputs = [ pkgs.openssl ];
          doCheck = true;
        };

        devShells.default = pkgs.mkShell {
          packages = with pkgs; [
            rustc
            cargo
            rustfmt
            clippy
            gcc
            pkg-config
            openssl
            nixfmt-rfc-style
          ];

          shellHook = ''
            export RUST_BACKTRACE=1
            export CARGO_TERM_COLOR=always
            echo "nixos-info dev shell: cargo $(cargo --version)"
          '';
        };

        checks.default = self.packages.${system}.default;
      }
    );
}
