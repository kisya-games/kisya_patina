/// Error produced while compiling Teal code.
///
/// Its message leaves out the position, which [`Error::position`] gives, so
/// that callers can format it like `tl` does:
///
/// ```
/// let source = "local x = 1\nlocal = 2";
/// let err = kisya_patina::parse(source).unwrap_err();
/// let (line, column) = err.position();
/// assert_eq!(format!("script.tl:{line}:{column}: {err}"), "script.tl:2:6: syntax error");
/// ```
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// Source does not parse.
    #[error("syntax error")]
    Syntax {
        /// 1-based line.
        line: usize,
        /// 1-based column.
        column: usize,
    },
    /// Construct the compiler does not handle yet.
    #[error("unsupported construct '{kind}'")]
    Unsupported {
        /// Tree-sitter node kind.
        kind: String,
        /// 1-based line.
        line: usize,
    },
    /// `<close>` used with a target older than Lua 5.4.
    #[error("attempt to emit a <close> attribute for a non 5.4 target")]
    CloseAttribute,
    /// Tree-sitter rejected the bundled grammar.
    #[error("tree-sitter-teal grammar failed to load")]
    Language,
    /// Lua version string that is not one of `5.1`, `5.3`, `5.4`.
    #[error("unknown target '{0}'")]
    UnknownTarget(String),
    /// `--gen-target 5.4` with compat-5.3 code, which `tl` refuses.
    #[error("gen-compat must be explicitly 'off' when gen-target is '5.4'")]
    GenCompat54,
    /// File asked for that the session did not check.
    #[error("{0} was not checked")]
    NotLoaded(String),
    /// Operator the generator does not know.
    #[error("unknown node op {0}")]
    UnknownOperator(&'static str),
}

impl Error {
    /// Whether `tl` reports the error as a syntax error rather than a
    /// code generation one.
    ///
    /// ```
    /// use kisya_patina::{Error, parse};
    ///
    /// assert!(parse("local = 1").unwrap_err().is_syntax());
    /// assert!(!Error::CloseAttribute.is_syntax());
    /// ```
    pub fn is_syntax(&self) -> bool {
        matches!(self, Error::Syntax { .. } | Error::Unsupported { .. })
    }

    /// Line and column `tl` reports the error at, both 1-based.
    ///
    /// ```
    /// let err = kisya_patina::parse("x = = 1").unwrap_err();
    /// assert_eq!(err.position(), (1, 5));
    /// ```
    pub fn position(&self) -> (usize, usize) {
        match self {
            Error::Syntax { line, column } => (*line, *column),
            Error::Unsupported { line, .. } => (*line, 1),
            _ => (1, 1),
        }
    }
}

/// Error for a tree-sitter node the lowering does not expect.
pub fn unsupported(node: tree_sitter::Node) -> Error {
    Error::Unsupported { kind: node.kind().to_string(), line: node.start_position().row + 1 }
}

#[doc(hidden)]
impl From<type_sitter::IncorrectKind<'_>> for Error {
    fn from(err: type_sitter::IncorrectKind<'_>) -> Self {
        unsupported(type_sitter::Node::into_raw(err.node))
    }
}
