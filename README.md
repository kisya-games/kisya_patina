<div align="center">

<img src="assets/logo.png" alt="logo" width="400">

# Kisya Patina

[![License](https://img.shields.io/badge/license-MIT%2FApache-blue.svg)](https://github.com/kisya-games/kisya_patina?tab=readme-ov-file#license)

</div>

Compiler from [Teal](https://github.com/teal-language/tl) to Lua, written in Rust on top of
[tree-sitter-teal](https://github.com/euclidianAce/tree-sitter-teal). No Lua VM is involved.

The generated Lua matches the output of `tl` byte for byte. Conformance is checked by
differential tests: every program of the corpus (the `tl` compiler itself, snippets from the `tl`
test suite) is compiled by both `tl.lua` and this crate, and the results are compared.

It comes in two parts:

- `kisya_patina`: the library, with a Rust API over what the `tl` Lua module does;
- `kisya_patina_cli`: the `patina` binary, a drop-in replacement for the `tl` command line.

> [!CAUTION]
> This package is in early development.

## Usage

As a library, type checking and generating like `tl gen`:

```rust
use kisya_patina::{CheckOptions, GenCompat, Target};

let options = CheckOptions { target: Target::Lua54, gen_compat: GenCompat::Off, ..CheckOptions::default() };
let (lua, report) = kisya_patina::compile_checked("local x: integer = 1", "main.tl", &options)?;
```

or only translating, like `tl.pretty_print_ast(tl.parse(...))`, with `kisya_patina::compile`.

As a binary, with the same commands and options as `tl`:

```sh
cargo install kisya_patina_cli
patina gen script.tl
```

## Versions

The version of kisya_patina is the version of `tl` it reproduces: kisya_patina 0.24.7 generates
exactly what `tl` 0.24.7 does. Until it is released, the version carries a `-dev` suffix.

## Feature parity

Compared to `tl` of the same version.

### Library

| tl | kisya_patina | Status |
|----|--------------|--------|
| `tl.parse` | `parse` | yes for valid programs (the whole `tl` test suite and `tl.tl`), including types and positions, which match the tree of `tl.parse`; 5 invalid programs of the `tl` test suite are still accepted, e.g. unknown `<attributes>` or keywords used as names |
| `tl.generate`, `tl.pretty_print_ast` | `Program::generate`, `compile` | yes, default mode only (no `preserve_indent = false` fast mode) |
| `tl.gen`, generating a checked tree | `compile_checked`, `Session::generate` | yes: the same code as `tl gen` on every program of the `tl` test suite and on `tl.tl`, for Lua 5.1 and 5.4: unused local types left out, macroexps expanded, compat-5.3 code |
| syntax error messages | `Error::Syntax` | no: position only, messages differ from `tl` |
| `tl.check`, type errors and warnings | `check`, `check_with`, `Session` | yes: the same errors and warnings as `tl` on every program of the `tl` test suite and on `tl.tl`; modules of `require` are found like `tl` does (`SearchPath`) or by any `ModuleResolver`; TODO: lax mode (`.lua` files) |
| `tl.process` | `Session::check`, `Session::generate` | yes |
| `tl.load` | | TODO: needs a Lua VM, which the library does not embed |
| `tl.get_types`, `tl.symbols_in_scope` | | TODO: type reports |

### Command line

| tl | patina | Status |
|----|--------|--------|
| `tl gen` | `patina gen` | yes, type checking first like `tl gen`; `.lua` inputs (lax mode) are TODO |
| `gen -o`, `gen --keep-hashbang`, `-p`, `-q` | same | yes |
| `--gen-target` | same | yes |
| `--gen-compat` | same | yes |
| `gen --check` | same | yes |
| `tl check` | `patina check` | yes, same output; `.lua` inputs (lax mode) are TODO |
| `tl types` | `patina types` | TODO: type reports |
| `tl warnings` | `patina warnings` | yes |
| `tl run` | `patina run` | TODO |
| `tlconfig.lua` | same | yes, executed with Lua 5.4 (only the binary embeds Lua, the library does not) |
| `--global-env-def`, `-I`, `--feat-arity`, `--wdisable`, `--werror` | same | yes |
| `--version` | same | yes, prints the `tl` version |

## Development

Commands live in the [justfile](justfile) (`just` is in the nix dev shell):

- `just test`: fetches the pinned `tl` release into `target/teal` and runs all tests;
- `just ci`: formatting, clippy and tests, what CI runs;
- `just grammar`: regenerates the parser and typed nodes after a change to `grammar.js`, with the
  `tree-sitter` and `type-sitter-cli` of the nix dev shell;
- `just grammar-diff`: shows our patches to tree-sitter-teal, for upstreaming.

The `tl` version is the crate version in [Cargo.toml](Cargo.toml), the sha256 of its archive and
the tree-sitter-teal revision are under `[workspace.metadata]` (`just sha256 <url>` computes a
hash). Bumping `tl` means bumping the crate version and that hash together.

Environment variables of the conformance test:

- `PATINA_TEAL_DIR`: `tl` source tree to use instead of `target/teal/tl-<version>`;
- `PATINA_REQUIRE_TEAL`: fail instead of skipping when the `tl` sources are missing;
- `PATINA_EXTRA_CORPUS`: directory of extra `.tl` files to compare.

## Vendored code

- `vendor/tree-sitter-teal`: grammar of tree-sitter-teal (MIT), patched to accept everything
  `tl` does (`just grammar-diff` shows the changes). The parser in `src/` and the typed node
  wrappers in `src/nodes.rs` (made with [type-sitter](https://github.com/Jakobeha/type-sitter))
  are generated from `grammar.js` by `just grammar` and committed, marked as generated in
  `.gitattributes`, so building the crate only needs a C compiler. CI checks they are up to date.

## License

Except where noted (below and/or in individual files), all code in this repository is
dual-licensed under either:

- MIT License ([LICENSE-MIT](LICENSE-MIT) or [http://opensource.org/licenses/MIT](http://opensource.org/licenses/MIT))
- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or [http://www.apache.org/licenses/LICENSE-2.0](http://www.apache.org/licenses/LICENSE-2.0))

at your option.
