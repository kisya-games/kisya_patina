use std::sync::Arc;

use crate::types::{TypeId, Where};

/// Node of the syntax tree, shaped after the one produced by `tl.parse`.
#[derive(Debug, Clone)]
pub struct Node {
    /// Line of the token `tl` anchors this node to.
    pub y: i64,
    /// Column of that token.
    pub x: i64,
    /// Line of the closing token, for nodes that have one.
    pub yend: i64,
    /// Whether the statement was followed by `;`.
    pub semicolon: bool,
    /// Kind-specific payload.
    pub kind: Kind,
    /// What the type checker learns about the node.
    pub info: NodeInfo,
}

/// Annotations the type checker puts on a [`Node`].
#[derive(Debug, Clone, Default)]
pub struct NodeInfo {
    /// Type the context expects, for bidirectional inference.
    pub expected: Option<TypeId>,
    /// Declaration the expected type comes from, for error messages.
    pub expected_context: Option<ExpectedContext>,
    /// Type of the object of a `.` or `:` operator.
    pub receiver: Option<TypeId>,
    /// What evaluating the node to a true value tells about variables.
    pub known: Option<Fact>,
    /// Whether an `and` or `or` dropped the extra values of a call.
    pub discarded_tuple: bool,
    /// Whether a table literal gives a value to every key of its type.
    pub is_total: bool,
    /// Keys a table literal leaves out, for `<total>` errors.
    pub missing: Option<Vec<String>>,
    /// Whether the statement always returns.
    pub block_returns: bool,
}

/// Knowledge about variables from a condition, like `Fact` in `tl`.
#[derive(Debug, Clone)]
pub enum Fact {
    /// The expression is true or raises an error.
    Truthy,
    /// Negation.
    Not(Arc<Fact>),
    /// Conjunction, either side possibly unknown.
    And(Option<Arc<Fact>>, Option<Arc<Fact>>),
    /// Disjunction.
    Or(Arc<Fact>, Arc<Fact>),
    /// `var is typ`, or `var == value` of type `typ` when `eq`.
    Var {
        /// Whether the judgement is about a value rather than a type.
        eq: bool,
        /// Variable name.
        var: String,
        /// Type the variable has.
        typ: TypeId,
        /// Position of the condition.
        w: Where,
        /// Whether the narrowed type is not shown as inferred.
        no_infer: bool,
    },
}

/// Declaration an expected type comes from.
#[allow(dead_code, reason = "the checker is being ported")]
#[derive(Debug, Clone)]
pub struct ExpectedContext {
    /// What the declaration is, as in "in local declaration".
    pub kind: &'static str,
    /// Name of the declared variable.
    pub name: String,
}

/// Kind-specific payload of a [`Node`].
#[derive(Debug, Clone)]
pub enum Kind {
    /// Block of statements.
    Statements(Vec<Node>),
    /// `local a, b: T, U = ...`, `vars` holding [`Kind::DeclVar`]s.
    LocalDeclaration { vars: Box<Node>, decltuple: TypeId, exps: Option<Box<Node>> },
    /// `global a, b: T, U = ...`, `vars` holding [`Kind::DeclVar`]s.
    GlobalDeclaration { vars: Box<Node>, decltuple: TypeId, exps: Option<Box<Node>> },
    /// `a, b = ...`
    Assignment { vars: Box<Node>, exps: Box<Node> },
    /// `local type X = ...` or `local record X ... end`
    LocalType { var: Box<Node>, value: Box<Node> },
    /// `global type X = ...` or `global record X ... end`
    GlobalType { var: Box<Node>, value: Option<Box<Node>> },
    /// `if ... end`, holding [`Kind::IfBlock`]s.
    If(Vec<Node>),
    /// One `if`/`elseif`/`else` branch, `n` counting from 1.
    IfBlock { n: usize, exp: Option<Box<Node>>, body: Box<Node> },
    /// `while ... do ... end`
    While { exp: Box<Node>, body: Box<Node> },
    /// `repeat ... until ...`
    Repeat { body: Box<Node>, exp: Box<Node> },
    /// `do ... end`
    Do { body: Box<Node> },
    /// `for a, b in ... do ... end`
    ForIn { vars: Box<Node>, exps: Box<Node>, body: Box<Node> },
    /// `for i = a, b, c do ... end`
    ForNum {
        var: Box<Node>,
        from: Box<Node>,
        to: Box<Node>,
        step: Option<Box<Node>>,
        body: Box<Node>,
    },
    /// `return ...`
    Return { exps: Box<Node> },
    /// `break`
    Break,
    /// `goto label`
    Goto(String),
    /// `::label::`
    Label(String),
    /// `local function f() ... end`
    LocalFunction { name: Box<Node>, def: FunctionDef },
    /// `function f() ... end`, `implicit` when not annotated `global`.
    GlobalFunction { name: Box<Node>, def: FunctionDef, implicit: bool },
    /// `function a.b:c() ... end`
    RecordFunction { owner: Box<Node>, name: Box<Node>, is_method: bool, def: FunctionDef },
    /// `function() ... end`
    Function(FunctionDef),
    /// `local macroexp f() ... end`
    LocalMacroexp { name: Box<Node>, macrodef: Box<Node> },
    /// `--#pragma key value`
    Pragma { key: String, value: String },
    /// Signature and body of a `macroexp`.
    Macroexp(MacroexpDef),
    /// Comma separated list.
    List(ListKind, Vec<Node>),
    /// `{ ... }`
    LiteralTable(Vec<Node>),
    /// One entry of a table constructor.
    LiteralTableItem { key: TableKey, value: Box<Node>, itemtype: Option<TypeId> },
    /// `( ... )`
    Paren(Box<Node>),
    /// Operator application, including calls and indexing.
    Op { op: Operator, e1: Box<Node>, e2: Option<Box<Node>> },
    /// Right side of an `is` or `as` operator.
    Cast { casttype: TypeId, check: CastType },
    /// Value emitted for a type declaration.
    Newtype { newtype: TypeId, emit: Newtype },
    /// Variable of a `local` or `global` declaration.
    DeclVar { name: String, attribute: Option<String> },
    /// Function argument, `...` for varargs.
    Argument { name: String, argtype: Option<TypeId>, opt: bool },
    /// Single token, emitted verbatim.
    Token(TokenKind, String),
}

/// What a [`Kind::List`] holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListKind {
    /// Expressions or call arguments.
    Expressions,
    /// Assigned or declared variables.
    Variables,
    /// Function arguments.
    Arguments,
}

/// What a [`Kind::Token`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    /// Name of something that is not a variable: a field, a function name.
    Identifier,
    /// Variable reference.
    Variable,
    /// First name of a record function, the record.
    TypeIdentifier,
    /// String literal.
    String,
    /// Number literal with a fraction or exponent.
    Number,
    /// Number literal without fraction nor exponent.
    Integer,
    /// `true` or `false`
    Boolean,
    /// `nil`
    Nil,
    /// `...`
    Varargs,
}

/// Signature and body shared by every kind of function.
#[derive(Debug, Clone)]
pub struct FunctionDef {
    /// `<T, U>`, each a type argument.
    pub typeargs: Vec<TypeId>,
    /// [`ListKind::Arguments`] list.
    pub args: Box<Node>,
    /// Number of required arguments.
    pub min_arity: usize,
    /// Return types, a tuple.
    pub rets: TypeId,
    /// Statements of the body.
    pub body: Box<Node>,
}

/// Signature and expression of a `macroexp`.
#[derive(Debug, Clone)]
pub struct MacroexpDef {
    /// `<T, U>`, each a type argument.
    pub typeargs: Vec<TypeId>,
    /// [`ListKind::Arguments`] list.
    pub args: Box<Node>,
    /// Number of required arguments.
    pub min_arity: usize,
    /// Return types, a tuple.
    pub rets: TypeId,
    /// Returned expression.
    pub exp: Box<Node>,
    /// Whether it is a `where` clause, which takes `self`.
    pub is_method: bool,
}

/// Key of a table constructor entry.
#[derive(Debug, Clone)]
pub enum TableKey {
    /// `value`, at position `n` among implicit keys.
    Implicit(i64),
    /// `name = value`
    Short(String),
    /// `[expression] = value`
    Long(Box<Node>),
}

/// Operator of a [`Kind::Op`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Operator {
    /// Operator token, or `@funcall` / `@index`.
    pub op: &'static str,
    /// 1 for unary operators, 2 for binary ones.
    pub arity: u8,
    /// Precedence as defined by `tl`.
    pub prec: i64,
}

impl Operator {
    /// Binary operator that binds like a suffix: `.`, `:`, `@funcall`,
    /// `@index`.
    pub const fn suffix(op: &'static str) -> Self { Self { op, arity: 2, prec: 100 } }
}

/// Lua-level check emitted for the type on the right of `is`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CastType {
    /// `math.type(x) == "integer"`
    Integer,
    /// `x == nil`
    Nil,
    /// `type(x) == "<name>"`
    Lua(&'static str),
}

/// Lua value a type declaration compiles to.
#[derive(Debug, Clone)]
pub enum Newtype {
    /// Record or interface with its nested record declarations.
    Record(Vec<RecordField>),
    /// Alias to another type, emitted as its dotted name.
    Nominal(Vec<String>),
    /// Anything else, emitted as `{}`.
    Empty,
}

/// Nested record declaration inside a record.
#[derive(Debug, Clone)]
pub struct RecordField {
    /// Field name.
    pub name: String,
    /// Nested records of the field's record.
    pub fields: Vec<RecordField>,
}

impl Node {
    /// Creates a node at `w` without a closing line.
    pub fn new(w: Where, kind: Kind) -> Self {
        Self { y: w.y, x: w.x, yend: w.y, semicolon: false, kind, info: NodeInfo::default() }
    }

    /// Position of the node.
    pub fn w(&self) -> Where { Where::new(self.y, self.x) }

    /// Sets the closing line.
    pub fn with_yend(mut self, yend: i64) -> Self {
        self.yend = yend;
        self
    }

    /// Wraps the node into a [`Box`].
    pub fn boxed(self) -> Box<Self> { Box::new(self) }
}

impl Drop for Node {
    fn drop(&mut self) {
        let kind = std::mem::replace(&mut self.kind, Kind::Break);
        crate::stack::grow(move || drop(kind));
    }
}

impl Drop for Fact {
    fn drop(&mut self) {
        let truthy = || Arc::new(Fact::Truthy);
        let children: Vec<Arc<Fact>> = match self {
            Fact::Not(a) => vec![std::mem::replace(a, truthy())],
            Fact::And(a, b) => [a.take(), b.take()].into_iter().flatten().collect(),
            Fact::Or(a, b) => vec![std::mem::replace(a, truthy()), std::mem::replace(b, truthy())],
            Fact::Truthy | Fact::Var { .. } => return,
        };
        crate::stack::grow(move || drop(children));
    }
}
