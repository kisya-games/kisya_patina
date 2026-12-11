#![warn(missing_docs)]
//! Teal to Lua compiler built on top of tree-sitter-teal.
//!
//! The generated Lua matches what `tl` produces byte for byte, as
//! `tl.pretty_print_ast(tl.parse(source), target)` does: types are erased, and
//! lines are kept where they were so that errors in Lua point at the right
//! line of the Teal source.
//!
//! ```
//! use kisya_patina::{GenOptions, Target};
//!
//! let source = "\
//! local record Point
//!    x: number
//!    y: number
//! end
//!
//! local function length(p: Point): number
//!    return math.sqrt(p.x ^ 2 + p.y ^ 2)
//! end";
//!
//! let options = GenOptions { target: Target::Lua54, ..GenOptions::default() };
//! let lua = kisya_patina::compile(source, &options)?;
//! assert_eq!(
//!     lua,
//!     "\
//! local Point = {}
//!
//!
//!
//!
//! local function length(p)
//!    return math.sqrt(p.x ^ 2 + p.y ^ 2)
//! end"
//! );
//! # Ok::<(), kisya_patina::Error>(())
//! ```
//!
//! There is no type checking yet: code with type errors compiles as long as it
//! parses.

mod ast;
mod check;
mod dump;
mod error;
mod generate;
mod lower;
#[allow(dead_code, missing_docs, clippy::all, clippy::pedantic)]
mod nodes;
mod stack;
mod types;

pub use check::{
    CheckOptions, CheckReport, Diagnostic, Field, FieldKind, GenCompat, Item, ItemId, ItemKind,
    Module, ModuleResolver, Outline, OutlineModule, Piece, Record, SearchPath, Session, Signature,
    check, check_with, compile_checked,
};
pub use error::Error;
pub use generate::Target;
use tree_sitter_language::LanguageFn;

/// Version of `tl` whose output this crate reproduces: the version of this
/// crate without its pre-release suffix, if any.
///
/// ```
/// println!("compiles Teal like tl {}", kisya_patina::TEAL_VERSION);
/// ```
pub const TEAL_VERSION: &str = concat!(
    env!("CARGO_PKG_VERSION_MAJOR"),
    ".",
    env!("CARGO_PKG_VERSION_MINOR"),
    ".",
    env!("CARGO_PKG_VERSION_PATCH"),
);

unsafe extern "C" {
    fn tree_sitter_teal() -> *const ();
}

const LANGUAGE: LanguageFn = unsafe { LanguageFn::from_raw(tree_sitter_teal) };

/// Options of code generation, mirroring the ones of `tl.generate`.
///
/// The defaults are the ones of `tl`: Lua 5.3, and the `#!` line dropped.
///
/// ```
/// use kisya_patina::{GenOptions, Target, compile};
///
/// let source = "#!/usr/bin/env lua\nprint(\"hi\")";
///
/// let options = GenOptions::default();
/// assert_eq!(options.target, Target::Lua53);
/// assert_eq!(compile(source, &options)?, "\nprint(\"hi\")");
///
/// let options = GenOptions { keep_hashbang: true, ..GenOptions::default() };
/// assert_eq!(compile(source, &options)?, "#!/usr/bin/env lua\nprint(\"hi\")");
/// # Ok::<(), kisya_patina::Error>(())
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GenOptions {
    /// Minimum Lua version the generated code runs on.
    pub target: Target,
    /// Keeps the `#!` line of the source at the top of the output.
    pub keep_hashbang: bool,
}

/// Parsed Teal program, the counterpart of the tree returned by `tl.parse`.
///
/// Parsing once and generating several times avoids parsing again for each
/// target:
///
/// ```
/// use kisya_patina::{GenOptions, Target};
///
/// let program = kisya_patina::parse(r#"local s = "\u{48}i""#)?;
///
/// let lua51 = GenOptions { target: Target::Lua51, ..GenOptions::default() };
/// assert_eq!(program.generate(&lua51)?, r#"local s = "\072i""#);
///
/// let lua54 = GenOptions { target: Target::Lua54, ..GenOptions::default() };
/// assert_eq!(program.generate(&lua54)?, r#"local s = "\u{48}i""#);
/// # Ok::<(), kisya_patina::Error>(())
/// ```
pub struct Program {
    ast: ast::Node,
    types: types::Types,
    hashbang: Option<String>,
}

impl std::fmt::Debug for Program {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.debug_struct("Program").finish_non_exhaustive()
    }
}

impl Program {
    /// Generates Lua code, like `tl.generate(ast, target, opts)`.
    ///
    /// Fails when the program cannot be expressed for the target, like a
    /// `<close>` variable for anything older than Lua 5.4:
    ///
    /// ```
    /// use kisya_patina::{Error, GenOptions, Target};
    ///
    /// let program = kisya_patina::parse("local f <close> = io.open(\"log\")")?;
    ///
    /// let lua53 = GenOptions { target: Target::Lua53, ..GenOptions::default() };
    /// assert_eq!(program.generate(&lua53), Err(Error::CloseAttribute));
    ///
    /// let lua54 = GenOptions { target: Target::Lua54, ..GenOptions::default() };
    /// assert_eq!(program.generate(&lua54)?, "local f <close> = io.open(\"log\")");
    /// # Ok::<(), kisya_patina::Error>(())
    /// ```
    pub fn generate(&self, options: &GenOptions) -> Result<String, Error> {
        let hashbang = self.hashbang.as_deref().filter(|_| options.keep_hashbang);
        generate::generate(&self.ast, &self.types, &Default::default(), options.target, hashbang)
    }

    /// Text form of the syntax tree and its types, for tests against the
    /// tree of `tl.parse`.
    #[doc(hidden)]
    pub fn dump(&self) -> String { dump::dump(&self.ast, &self.types) }
}

/// Parses Teal source, like `tl.parse`.
///
/// Rejects what `tl` rejects, reporting where:
///
/// ```
/// use kisya_patina::Error;
///
/// let err = kisya_patina::parse("local x = 1\nlocal = 2").unwrap_err();
/// assert_eq!(err, Error::Syntax { line: 2, column: 6 });
/// ```
pub fn parse(source: &str) -> Result<Program, Error> {
    let mut types = types::Types::default();
    let (ast, hashbang) = parse_into(source, &mut types)?;
    Ok(Program { ast, types, hashbang })
}

/// Parses `source`, adding its types to `types`.
fn parse_into(
    source: &str,
    types: &mut types::Types,
) -> Result<(ast::Node, Option<String>), Error> {
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&LANGUAGE.into()).map_err(|_| Error::Language)?;
    let tree = parser.parse(source, None).ok_or(Error::Language)?;
    let root = tree.root_node();
    if root.has_error() {
        let node = first_error(root).unwrap_or(root);
        let pos = node.start_position();
        return Err(Error::Syntax { line: pos.row + 1, column: pos.column + 1 });
    }
    let lowerer = lower::Lowerer::new(source, root).with_types(std::mem::take(types));
    let (ast, back) = lowerer.program(root);
    *types = back;
    let hashbang =
        source.starts_with("#!").then(|| source.split('\n').next().unwrap_or_default().to_string());
    Ok((ast?, hashbang))
}

/// Parses and generates in one go, without type checking.
///
/// Matches `tl.pretty_print_ast(tl.parse(source), target)` byte for byte.
/// Casts disappear and `is` checks become `type()` comparisons:
///
/// ```
/// use kisya_patina::GenOptions;
///
/// let source = "local n = x as integer\nlocal ok = y is string";
/// let lua = kisya_patina::compile(source, &GenOptions::default())?;
/// assert_eq!(lua, "local n = x\nlocal ok = type(y) == \"string\"");
/// # Ok::<(), kisya_patina::Error>(())
/// ```
pub fn compile(source: &str, options: &GenOptions) -> Result<String, Error> {
    parse(source)?.generate(options)
}

fn first_error(node: tree_sitter::Node) -> Option<tree_sitter::Node> {
    stack::grow(|| {
        if node.is_error() || node.is_missing() {
            return Some(node);
        }
        let mut cursor = node.walk();
        node.children(&mut cursor).filter(|c| c.has_error()).find_map(first_error)
    })
}
