# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- `kisya_patina`, a library that compiles Teal to Lua without a Lua VM. Its output is the same as
  `tl.pretty_print_ast(tl.parse(...))` of tl 0.24.7, byte for byte.
  - `parse`, `Program::generate` and `compile`, for Lua 5.1, 5.3 and 5.4 targets, optionally
    keeping the `#!` line.
  - Parses everything tl 0.24.7 accepts, including its rule that a `(` on a new line starts a
    new statement, and rejects code that would not load as Lua.
  - Handles arbitrarily deep nesting without overflowing the stack.
  - A type checker reporting the same errors and warnings as `tl.check` of tl 0.24.7: `check`,
    `check_with` and `Session` for several files sharing their globals and modules.
  - Modules of `require` are found like tl does with `SearchPath`, or by any `ModuleResolver`.
  - `compile_checked` and `Session::generate` generate the same code as `tl gen` from the
    checked tree: unused local types left out, macroexps expanded and compat-5.3 code added.
- `patina`, a replacement for the `tl` command line with the same commands, options, output and
  `tlconfig.lua` handling. `gen`, `check` and `warnings` work, the other commands report that
  they are not implemented yet.
- `patina doc` and `kisya_patina_doc`: HTML documentation of Teal modules from `---` doc comments
  in Markdown, with the checked types, links across modules, "Used by" lists and source pages,
  members inherited from interfaces, implementors of interfaces, a rustdoc-style sidebar, an
  "All items" page and search. Styled with the Ayu theme on Luxa CSS.
  `Session::outline` gives what the checked files export, for other documentation tools.
- The crate version is the version of tl it reproduces.
