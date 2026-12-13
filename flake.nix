{
  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";
    utils.url = "github:numtide/flake-utils";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    crane.url = "github:ipetkov/crane";
  };

  outputs =
    {
      nixpkgs,
      utils,
      rust-overlay,
      crane,
      ...
    }:
    utils.lib.eachSystem [ "aarch64-linux" "x86_64-linux" ] (
      system:
      let
        pkgs = import nixpkgs {
          inherit system;
          overlays = [ (import rust-overlay) ];
        };
        craneLib = (crane.mkLib pkgs).overrideToolchain (p: p.rust-bin.fromRustupToolchainFile ./rust-toolchain.toml);
        type-sitter-cli = craneLib.buildPackage rec {
          pname = "type-sitter-cli";
          version = "0.10.1";
          src = pkgs.fetchCrate {
            inherit pname version;
            hash = "sha256-2sCD/2CLeun8qwDVwXXnfcrRcxql0I7nxcqM3RloujQ=";
          };
          strictDeps = true;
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

        packages.default =
          let
            # Cargo sources plus the files patina embeds (tree-sitter grammar, Teal stdlib, doc templates and styles)
            src = pkgs.lib.fileset.toSource {
              root = ./.;
              fileset = pkgs.lib.fileset.unions [
                (craneLib.fileset.commonCargoSources ./.)
                ./vendor
                ./tests
                ./crates/kisya_patina_doc/static
                ./crates/kisya_patina_doc/templates
                ./crates/kisya_patina_doc/vendor
              ];
            };
            common = {
              inherit src;
              pname = "kisya_patina_cli";
              version = (fromTOML (builtins.readFile ./Cargo.toml)).workspace.package.version;
              strictDeps = true;
              cargoExtraArgs = "--locked -p kisya_patina_cli";
              doCheck = false;
            };
          in
          craneLib.buildPackage (common // {
            cargoArtifacts = craneLib.buildDepsOnly common;
            meta.mainProgram = "patina";
          });
      }
    );
}
