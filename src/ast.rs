/// Node of the syntax tree, shaped after the one produced by `tl.parse`.
#[derive(Debug, Clone)]
pub struct Node {
    /// Line of the token `tl` anchors this node to.
    pub y: i64,
    /// Line of the closing token, for nodes that have one.
    pub yend: i64,
    /// Whether the statement was followed by `;`.
    pub semicolon: bool,
    /// Kind-specific payload.
    pub kind: Kind,
}

/// Kind-specific payload of a [`Node`].
#[derive(Debug, Clone)]
pub enum Kind {
    /// Block of statements.
    Statements(Vec<Node>),
    /// `local a, b = ...`
    LocalDeclaration { vars: Vec<LocalVar>, exps: Option<Box<Node>> },
    /// `global a, b = ...`
    GlobalDeclaration { vars: Box<Node>, exps: Option<Box<Node>> },
    /// `a, b = ...`
    Assignment { vars: Box<Node>, exps: Box<Node> },
    /// `local type X = ...` or `local record X ... end`
    LocalType { var: Box<Node>, value: Box<Node> },
    /// `global type X = ...` or `global record X ... end`
    GlobalType { var: Box<Node>, value: Option<Box<Node>> },
    /// `if ... end`, holding [`Kind::IfBlock`]s.
    If(Vec<Node>),
    /// One `if`/`elseif`/`else` branch.
    IfBlock { first: bool, exp: Option<Box<Node>>, body: Box<Node> },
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
    LocalFunction { name: Box<Node>, args: Box<Node>, body: Box<Node> },
    /// `function f() ... end`
    GlobalFunction { name: Box<Node>, args: Box<Node>, body: Box<Node> },
    /// `function a.b:c() ... end`
    RecordFunction {
        owner: Box<Node>,
        name: Box<Node>,
        is_method: bool,
        args: Box<Node>,
        body: Box<Node>,
    },
    /// `function() ... end`
    Function { args: Box<Node>, body: Box<Node> },
    /// Comma separated list: variables, expressions or arguments.
    List(Vec<Node>),
    /// `{ ... }`
    LiteralTable(Vec<Node>),
    /// One entry of a table constructor.
    LiteralTableItem { key: TableKey, value: Box<Node> },
    /// `( ... )`
    Paren(Box<Node>),
    /// Operator application, including calls and indexing.
    Op { op: Operator, e1: Box<Node>, e2: Option<Box<Node>> },
    /// Right side of an `is` or `as` operator.
    CastType(CastType),
    /// Value emitted for a type declaration.
    Newtype(Newtype),
    /// Token emitted verbatim.
    Exact(String),
    /// Node that emits nothing.
    Nothing,
}

/// Variable of a `local` declaration.
#[derive(Debug, Clone)]
pub struct LocalVar {
    /// Variable name.
    pub name: String,
    /// `<const>`, `<close>` or `<total>`.
    pub attribute: Option<String>,
}

/// Key of a table constructor entry.
#[derive(Debug, Clone)]
pub enum TableKey {
    /// `value`
    Implicit,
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
    /// Creates a node without a closing line.
    pub fn new(y: i64, kind: Kind) -> Self { Self { y, yend: y, semicolon: false, kind } }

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
        let kind = std::mem::replace(&mut self.kind, Kind::Exact(String::new()));
        crate::stack::grow(move || drop(kind));
    }
}
