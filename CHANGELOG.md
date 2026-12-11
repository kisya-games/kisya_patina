# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- `kisya_patina`, a library that compiles Teal to Lua without a Lua VM. Its output is the same as
  `tl.pretty_print_ast(tl.parse(...))` of tl 0.24.7, byte for byte. There is no type checking
  yet.
  - `parse`, `Program::generate` and `compile`, for Lua 5.1, 5.3 and 5.4 targets, optionally
    keeping the `#!` line.
  - Parses everything tl 0.24.7 accepts, including its rule that a `(` on a new line starts a
    new statement, and rejects code that would not load as Lua.
  - Handles arbitrarily deep nesting without overflowing the stack.
- `patina`, a replacement for the `tl` command line with the same commands, options, output and
  `tlconfig.lua` handling. `gen` (with `--gen-compat off`) and `warnings` work, the commands that
  need the type checker report that they are not implemented yet.
- The crate version is the version of tl it reproduces.
