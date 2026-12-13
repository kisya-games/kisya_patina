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
- `kisya_patina_doc`: HTML documentation of Teal modules, like rustdoc, behind `patina doc`.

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

Compared to `tl` of the same version: ✅ done, 🟡 partial, ⏳ not yet.

### Library

| | tl | kisya_patina | Notes |
|:-:|----|--------------|-------|
| ✅ | `tl.parse` | `parse` | same tree, types and positions |
| ✅ | `tl.generate` | `Program::generate`, `compile` | default mode only, no `preserve_indent = false` |
| ✅ | `tl.check` | `check`, `check_with`, `Session` | same errors and warnings; modules via `SearchPath` or any `ModuleResolver` |
| ✅ | `tl.process` | `Session::check`, `Session::generate` | |
| ✅ | `tl gen` output | `compile_checked` | Lua 5.1 and 5.4, compat-5.3 code, macroexps |
| 🟡 | syntax errors | `Error::Syntax` | position only; 5 invalid test programs still accepted |
| ⏳ | lax mode | | checking `.lua` files |
| ⏳ | `tl.get_types`, `tl.symbols_in_scope` | | type reports |
| ⏳ | `tl.load` | | needs a Lua VM, the library has none |

### Command line

| | tl | patina | Notes |
|:-:|----|--------|-------|
| ✅ | `tl gen` | `patina gen` | with `-o`, `--check`, `--keep-hashbang` |
| ✅ | `tl check` | `patina check` | same output |
| ✅ | `tl warnings` | `patina warnings` | |
| ✅ | `tlconfig.lua` | same | run by the embedded Lua 5.4 |
| ✅ | global options | same | `--gen-target`, `--gen-compat`, `-I`, `--global-env-def`, `--feat-arity`, `--wdisable`, `--werror`, `-p`, `-q`, `--version` |
| ⏳ | `.lua` inputs | | lax mode |
| ⏳ | `tl types` | `patina types` | type reports |
| ⏳ | `tl run` | `patina run` | |

`patina doc` has no `tl` counterpart, see [Documentation](#documentation).

## Documentation

`patina doc` type checks its files like `patina check` and writes HTML documentation into `doc/`
(`-o` to change), like `cargo doc`. It documents what each module returns and declares globally,
with the types the checker resolved, links between modules, and "Used by" lists. Records and
interfaces also show what they inherit from the interfaces after `is`, and interfaces list their
implementors. Pages have a rustdoc-style sidebar (the page and its sections, then its siblings),
an "All items" page and a search box (`S` to focus):

```sh
patina doc --title mygame --project-version 1.0.0 --index-page README.md src/*.tl types/*.d.tl
```

Doc comments are `---` lines above a declaration, or after it on the same line, in Markdown.
``[`Name`]`` links to a type or field. A `---` block starting the file documents the module.
`--no-deps` leaves out the modules the files require, `--no-sources` the source pages.

```teal
--- Sprites and drawing.
local record gfx
   --- Image drawn at a position, see [`gfx.draw`].
   record Sprite
      x: number --- left edge, in pixels
   end
end

--- Draws `s` on the screen.
function gfx.draw(s: gfx.Sprite) end

return gfx
```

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
- `crates/kisya_patina_doc/vendor/luxa`: [Luxa CSS](https://luxacss.com) 2.0.4 (MIT), the base
  stylesheet of `patina doc` pages, as in the `luxacss` npm package.

## License

Except where noted (below and/or in individual files), all code in this repository is
dual-licensed under either:

- MIT License ([LICENSE-MIT](LICENSE-MIT) or [http://opensource.org/licenses/MIT](http://opensource.org/licenses/MIT))
- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or [http://www.apache.org/licenses/LICENSE-2.0](http://www.apache.org/licenses/LICENSE-2.0))

at your option.
