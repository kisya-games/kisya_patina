{
  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";
    utils.url = "github:numtide/flake-utils";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    {
      nixpkgs,
      utils,
      rust-overlay,
      ...
    }:
    utils.lib.eachSystem [ "aarch64-linux" "x86_64-linux" ] (
      system:
      let
        pkgs = import nixpkgs {
          inherit system;
          overlays = [ (import rust-overlay) ];
        };
        type-sitter-cli = pkgs.rustPlatform.buildRustPackage rec {
          pname = "type-sitter-cli";
          version = "0.10.1";
          src = pkgs.fetchCrate {
            inherit pname version;
            hash = "sha256-2sCD/2CLeun8qwDVwXXnfcrRcxql0I7nxcqM3RloujQ=";
          };
          cargoHash = "sha256-TCgRXrHHGGWDNkltz8r/FHKk/vu2vaT6yNXv4RgrDd8=";
          doCheck = false;
        };
      in
      {
        devShells.default = pkgs.mkShell {
          nativeBuildInputs = with pkgs; [
            (rust-bin.fromRustupToolchainFile ./rust-toolchain.toml)
            taplo
            just
            tree-sitter
            type-sitter-cli
            rust-analyzer-unwrapped
          ];
        };
      }
    );
}
