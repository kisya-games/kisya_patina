use std::collections::HashSet;

use crate::{
    ast::{FunctionDef, Kind, Node, TableKey},
    error::Error,
    stack,
    types::{TypeId, TypeKind, Types},
};

/// Lua version the generated code targets.
///
/// Converts from and to the version strings of `tl`, as in `--gen-target 5.4`:
///
/// ```
/// use kisya_patina::Target;
///
/// let target: Target = "5.4".parse()?;
/// assert_eq!(target, Target::Lua54);
/// assert_eq!(target.to_string(), "5.4");
/// assert_eq!(Target::default(), Target::Lua53);
/// assert!("5.2".parse::<Target>().is_err());
/// # Ok::<(), kisya_patina::Error>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Target {
    /// Lua 5.1 and LuaJIT.
    Lua51,
    /// Lua 5.3, the default of `tl`.
    #[default]
    Lua53,
    /// Lua 5.4.
    Lua54,
}

impl Target {
    /// Every target, in the order `tl` lists them.
    ///
    /// ```
    /// use kisya_patina::Target;
    ///
    /// let versions = Target::ALL.map(Target::as_str);
    /// assert_eq!(versions, ["5.1", "5.3", "5.4"]);
    /// ```
    pub const ALL: [Self; 3] = [Self::Lua51, Self::Lua53, Self::Lua54];

    /// Version string as `tl` spells it.
    ///
    /// ```
    /// assert_eq!(kisya_patina::Target::Lua51.as_str(), "5.1");
    /// ```
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Lua51 => "5.1",
            Self::Lua53 => "5.3",
            Self::Lua54 => "5.4",
        }
    }
}

impl std::fmt::Display for Target {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { f.write_str(self.as_str()) }
}

impl std::str::FromStr for Target {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self, Error> {
        Self::ALL
            .into_iter()
            .find(|t| t.as_str() == s)
            .ok_or_else(|| Error::UnknownTarget(s.to_string()))
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Part {
    Str(String),
    Out(Out),
}

#[derive(Debug, Clone, PartialEq)]
struct Out {
    y: i64,
    h: i64,
    parts: Vec<Part>,
}

struct Generator<'h> {
    types: &'h Types,
    elided: &'h HashSet<(i64, i64)>,
    target: Target,
    indent: i64,
    save_indent: Vec<i64>,
    err: Option<Error>,
    hashbang: Option<&'h str>,
}

/// Generates Lua code out of a tree, matching `tl.pretty_print_ast` byte for
/// byte.
///
/// Types decide how casts and type declarations print; the declarations
/// whose variable is at a position of `elided` are left out.
pub fn generate(
    ast: &Node,
    types: &Types,
    elided: &HashSet<(i64, i64)>,
    target: Target,
    hashbang: Option<&str>,
) -> Result<String, Error> {
    let mut generator = Generator {
        types,
        elided,
        target,
        indent: 0,
        save_indent: Vec::new(),
        err: None,
        hashbang,
    };
    let out = generator.node(ast)?;
    if let Some(err) = generator.err {
        return Err(err);
    }

    let mut code = Out::new(1);
    code.add_child(out, None, None);
    let mut flat = String::new();
    code.concat(&mut flat);
    Ok(strip_trailing_spaces(&flat))
}

impl Out {
    fn new(y: i64) -> Self { Self { y, h: 0, parts: Vec::new() } }

    fn with(y: i64, s: &str) -> Self {
        let mut out = Self::new(y);
        out.push(s);
        out
    }

    fn push(&mut self, s: impl Into<String>) { self.parts.push(Part::Str(s.into())); }

    fn add_string(&mut self, s: &str) {
        self.push(s);
        self.h += s.matches('\n').count() as i64;
    }

    fn add_child(&mut self, mut child: Out, space: Option<&str>, mut current_indent: Option<i64>) {
        if child.parts.is_empty() {
            return;
        }

        if child.y != -1 && child.y < self.y {
            self.y = child.y;
        }

        if child.y > self.y + self.h {
            let delta = child.y - (self.y + self.h);
            self.h += delta;
            self.push("\n".repeat(delta as usize));
        } else if let Some(space) = space {
            if !space.is_empty() {
                self.push(space);
            }
            current_indent = None;
        }
        if let Some(indent) = current_indent {
            self.push("   ".repeat(indent.max(0) as usize));
        }
        self.h += child.h;
        child.h = 0;
        self.parts.push(Part::Out(child));
    }

    fn wrap(&mut self, open: &str, close: &str) {
        self.parts.insert(0, Part::Str(open.to_string()));
        self.parts.push(Part::Str(close.to_string()));
    }

    fn starts_with_str(&self, s: &str) -> bool {
        matches!(self.parts.first(), Some(Part::Str(first)) if first == s)
    }

    fn concat(&self, buf: &mut String) {
        stack::grow(|| {
            for part in &self.parts {
                match part {
                    Part::Str(s) => buf.push_str(s),
                    Part::Out(out) => out.concat(buf),
                }
            }
        })
    }
}

impl Drop for Out {
    fn drop(&mut self) {
        let parts = std::mem::take(&mut self.parts);
        stack::grow(move || drop(parts));
    }
}

impl Generator<'_> {
    fn increment_indent(&mut self, node: &Node, child: Option<&Node>) {
        let Some(child) = child else { return };
        if child.y != node.y {
            if self.indent == 0
                && let Some(&saved) = self.save_indent.last()
            {
                self.indent = saved + 1;
            } else {
                self.indent += 1;
            }
        } else {
            self.save_indent.push(self.indent);
            self.indent = 0;
        }
    }

    fn decrement_indent(&mut self, node: &Node, child: &Node) {
        if child.y != node.y {
            self.indent -= 1;
        } else {
            self.indent = self.save_indent.pop().unwrap_or(0);
        }
    }

    fn indent_if(&self, child: &Out, node: &Node) -> Option<i64> {
        (child.y != node.y).then_some(self.indent)
    }

    fn end(&self, node: &Node, word: &str) -> Out { Out::with(node.yend, word) }

    fn node(&mut self, node: &Node) -> Result<Out, Error> {
        stack::grow(|| {
            let mut out = Out::new(node.y);
            match &node.kind {
                Kind::Statements(items) => {
                    if let Some(hashbang) = self.hashbang.take() {
                        out = Out::with(1, hashbang);
                    }
                    let children = self.nodes(items)?;
                    let mut space = None;
                    for (child, item) in children.into_iter().zip(items) {
                        out.add_child(child, space, Some(self.indent));
                        if item.semicolon {
                            out.push(";");
                            space = Some(" ");
                        } else {
                            space = Some("; ");
                        }
                    }
                },
                Kind::LocalDeclaration { vars, exps, .. } => {
                    let exps = exps.as_deref().map(|e| self.node(e)).transpose()?;
                    out.push("local ");
                    let vars = match &vars.kind {
                        Kind::List(_, vars) => &vars[..],
                        _ => &[],
                    };
                    for (i, var) in vars.iter().enumerate() {
                        let Kind::DeclVar { name, attribute } = &var.kind else { continue };
                        if i > 0 {
                            out.add_string(", ");
                        }
                        out.add_string(name);
                        if let Some(attribute) = attribute {
                            if self.target != Target::Lua54 && attribute == "close" {
                                self.err = Some(Error::CloseAttribute);
                            }
                            if self.target == Target::Lua54 {
                                out.add_string(match attribute.as_str() {
                                    "close" => " <close>",
                                    _ => " <const>",
                                });
                            }
                        }
                    }
                    if let Some(exps) = exps {
                        out.push(" =");
                        out.add_child(exps, Some(" "), None);
                    }
                },
                Kind::GlobalDeclaration { vars, exps, .. } => {
                    let vars = self.node(vars)?;
                    let exps = exps.as_deref().map(|e| self.node(e)).transpose()?;
                    if let Some(exps) = exps {
                        out.add_child(vars, None, None);
                        out.push(" =");
                        out.add_child(exps, Some(" "), None);
                    }
                },
                Kind::Assignment { vars, exps } => {
                    let vars = self.node(vars)?;
                    let exps = self.node(exps)?;
                    out.add_child(vars, None, None);
                    out.push(" =");
                    out.add_child(exps, Some(" "), None);
                },
                Kind::LocalType { var, value } => {
                    if self.elided.contains(&(var.y, var.x)) {
                        return Ok(out);
                    }
                    let var = self.node(var)?;
                    let value = self.node(value)?;
                    out.push("local");
                    out.add_child(var, Some(" "), None);
                    out.push(" =");
                    out.add_child(value, Some(" "), None);
                },
                Kind::GlobalType { var, value } => {
                    let var = self.node(var)?;
                    let value = value.as_deref().map(|v| self.node(v)).transpose()?;
                    if let Some(value) = value {
                        out.add_child(var, None, None);
                        out.push(" =");
                        out.add_child(value, Some(" "), None);
                    }
                },
                Kind::If(blocks) => {
                    let children = self.nodes(blocks)?;
                    for (i, child) in children.into_iter().enumerate() {
                        let indent = self.indent_if(&child, node);
                        out.add_child(child, (i > 0).then_some(" "), indent);
                    }
                    out.add_child(self.end(node, "end"), Some(" "), Some(self.indent));
                },
                Kind::IfBlock { n, exp, body } => {
                    self.increment_indent(node, Some(body));
                    let exp_out = exp.as_deref().map(|e| self.node(e)).transpose()?;
                    let body_out = self.node(body)?;
                    out.push(match (*n == 1, exp) {
                        (true, _) => "if",
                        (false, None) => "else",
                        (false, Some(_)) => "elseif",
                    });
                    if let Some(exp_out) = exp_out {
                        out.add_child(exp_out, Some(" "), None);
                        out.push(" then");
                    }
                    out.add_child(body_out, Some(" "), None);
                    self.decrement_indent(node, body);
                },
                Kind::While { exp, body } => {
                    self.increment_indent(node, Some(body));
                    let exp_out = self.node(exp)?;
                    let body_out = self.node(body)?;
                    out.push("while");
                    out.add_child(exp_out, Some(" "), None);
                    out.push(" do");
                    out.add_child(body_out, Some(" "), None);
                    self.decrement_indent(node, body);
                    out.add_child(self.end(node, "end"), Some(" "), Some(self.indent));
                },
                Kind::Repeat { body, exp } => {
                    self.increment_indent(node, Some(body));
                    let body_out = self.node(body)?;
                    let exp_out = self.node(exp)?;
                    out.push("repeat");
                    out.add_child(body_out, Some(" "), None);
                    self.decrement_indent(node, body);
                    out.add_child(self.end(node, "until "), Some(" "), Some(self.indent));
                    out.add_child(exp_out, None, None);
                },
                Kind::Do { body } => {
                    self.increment_indent(node, Some(body));
                    let body_out = self.node(body)?;
                    out.push("do");
                    out.add_child(body_out, Some(" "), None);
                    self.decrement_indent(node, body);
                    out.add_child(self.end(node, "end"), Some(" "), Some(self.indent));
                },
                Kind::ForIn { vars, exps, body } => {
                    self.increment_indent(node, Some(body));
                    let vars_out = self.node(vars)?;
                    let exps_out = self.node(exps)?;
                    let body_out = self.node(body)?;
                    out.push("for");
                    out.add_child(vars_out, Some(" "), None);
                    out.push(" in");
                    out.add_child(exps_out, Some(" "), None);
                    out.push(" do");
                    out.add_child(body_out, Some(" "), None);
                    self.decrement_indent(node, body);
                    out.add_child(self.end(node, "end"), Some(" "), Some(self.indent));
                },
                Kind::ForNum { var, from, to, step, body } => {
                    self.increment_indent(node, Some(body));
                    let var_out = self.node(var)?;
                    let from_out = self.node(from)?;
                    let to_out = self.node(to)?;
                    let step_out = step.as_deref().map(|s| self.node(s)).transpose()?;
                    let body_out = self.node(body)?;
                    out.push("for");
                    out.add_child(var_out, Some(" "), None);
                    out.push(" =");
                    out.add_child(from_out, Some(" "), None);
                    out.push(",");
                    out.add_child(to_out, Some(" "), None);
                    if let Some(step_out) = step_out {
                        out.push(",");
                        out.add_child(step_out, Some(" "), None);
                    }
                    out.push(" do");
                    out.add_child(body_out, Some(" "), None);
                    self.decrement_indent(node, body);
                    out.add_child(self.end(node, "end"), Some(" "), Some(self.indent));
                },
                Kind::Return { exps } => {
                    let exps_out = self.node(exps)?;
                    out.push("return");
                    if !exps_out.parts.is_empty() {
                        out.add_child(exps_out, Some(" "), None);
                    }
                },
                Kind::Break => out.push("break"),
                Kind::Goto(label) => {
                    out.push("goto ");
                    out.push(label.as_str());
                },
                Kind::Label(label) => {
                    out.push("::");
                    out.push(label.as_str());
                    out.push("::");
                },
                Kind::LocalFunction { name, def: FunctionDef { args, body, .. } }
                | Kind::GlobalFunction { name, def: FunctionDef { args, body, .. }, .. } => {
                    self.increment_indent(node, Some(body));
                    let name_out = self.node(name)?;
                    let args_out = self.node(args)?;
                    let body_out = self.node(body)?;
                    out.push(match node.kind {
                        Kind::LocalFunction { .. } => "local function",
                        _ => "function",
                    });
                    out.add_child(name_out, Some(" "), None);
                    out.push("(");
                    out.add_child(args_out, None, None);
                    out.push(")");
                    out.add_child(body_out, Some(" "), None);
                    self.decrement_indent(node, body);
                    out.add_child(self.end(node, "end"), Some(" "), Some(self.indent));
                },
                Kind::RecordFunction {
                    owner,
                    name,
                    is_method,
                    def: FunctionDef { args, body, .. },
                } => {
                    self.increment_indent(node, Some(body));
                    let owner_out = self.node(owner)?;
                    let name_out = self.node(name)?;
                    let mut args_out = self.node(args)?;
                    let body_out = self.node(body)?;
                    out.push("function");
                    out.add_child(owner_out, Some(" "), None);
                    out.push(if *is_method { ":" } else { "." });
                    out.add_child(name_out, None, None);
                    out.push("(");
                    if *is_method {
                        if !args_out.parts.is_empty() {
                            args_out.parts.remove(0);
                        }
                        if args_out.starts_with_str(",") {
                            args_out.parts.remove(0);
                            if args_out.starts_with_str(" ") {
                                args_out.parts.remove(0);
                            }
                        }
                    }
                    out.add_child(args_out, None, None);
                    out.push(")");
                    out.add_child(body_out, Some(" "), None);
                    self.decrement_indent(node, body);
                    out.add_child(self.end(node, "end"), Some(" "), Some(self.indent));
                },
                Kind::Function(FunctionDef { args, body, .. }) => {
                    self.increment_indent(node, Some(body));
                    let args_out = self.node(args)?;
                    let body_out = self.node(body)?;
                    out.push("function(");
                    out.add_child(args_out, None, None);
                    out.push(")");
                    out.add_child(body_out, Some(" "), None);
                    self.decrement_indent(node, body);
                    out.add_child(self.end(node, "end"), Some(" "), Some(self.indent));
                },
                Kind::List(_, items) => {
                    let children = self.nodes(items)?;
                    let mut space = None;
                    for (i, child) in children.into_iter().enumerate() {
                        if i > 0 {
                            out.push(",");
                            space = Some(" ");
                        }
                        let indent = self.indent_if(&child, node);
                        out.add_child(child, space, indent);
                    }
                },
                Kind::LiteralTable(items) => {
                    self.increment_indent(node, items.first());
                    let children = self.nodes(items)?;
                    if children.is_empty() {
                        out.push("{}");
                        return Ok(out);
                    }
                    out.push("{");
                    let n = children.len();
                    for (i, child) in children.into_iter().enumerate() {
                        let indent = self.indent_if(&child, node);
                        out.add_child(child, Some(" "), indent);
                        if i + 1 < n || node.yend != node.y {
                            out.push(",");
                        }
                    }
                    self.decrement_indent(node, &items[0]);
                    out.add_child(self.end(node, "}"), Some(" "), Some(self.indent));
                },
                Kind::LiteralTableItem { key, value, .. } => {
                    let key_out = match key {
                        TableKey::Long(key) => Some(self.node(key)?),
                        _ => None,
                    };
                    let value_out = self.node(value)?;
                    match key {
                        TableKey::Implicit(_) => {},
                        TableKey::Short(name) => {
                            out.add_child(Out::with(node.y, name), None, None);
                            out.push(" = ");
                        },
                        TableKey::Long(key) => {
                            let mut key_out = key_out.unwrap_or_else(|| Out::new(key.y));
                            out.push("[");
                            if is_longstring(key) {
                                key_out.wrap(" ", " ");
                            }
                            out.add_child(key_out, None, None);
                            out.push("] = ");
                        },
                    }
                    out.add_child(value_out, None, None);
                },
                Kind::Paren(e1) => {
                    let e1_out = self.node(e1)?;
                    out.push("(");
                    out.add_child(e1_out, Some(""), Some(self.indent));
                    out.push(")");
                },
                Kind::Op { op, e1, e2 } => {
                    let mut c1 = self.node(e1)?;
                    let p1 = op_prec(e1);
                    let mut c3 = e2.as_deref().map(|e| self.node(e)).transpose()?;
                    let p2 = e2.as_deref().and_then(op_prec);
                    let indent = Some(self.indent);
                    match op.op {
                        "@funcall" => {
                            out.add_child(c1, Some(""), indent);
                            out.push("(");
                            if let Some(c3) = c3 {
                                out.add_child(c3, Some(""), indent);
                            }
                            out.push(")");
                        },
                        "@index" => {
                            out.add_child(c1, Some(""), indent);
                            out.push("[");
                            if let Some(mut c3) = c3 {
                                if e2.as_deref().is_some_and(starts_with_longstring) {
                                    c3.wrap(" ", " ");
                                }
                                out.add_child(c3, Some(""), indent);
                            }
                            out.push("]");
                        },
                        "as" => out.add_child(c1, Some(""), indent),
                        "is" => match e2.as_deref().map(|e| &e.kind).map(|k| match k {
                            Kind::Cast { casttype } => self.types[*casttype].kind.typename(),
                            _ => "",
                        }) {
                            Some("integer") => {
                                out.push("math.type(");
                                out.add_child(c1, Some(""), indent);
                                out.push(") == \"integer\"");
                            },
                            Some("nil") => {
                                out.add_child(c1, Some(""), indent);
                                out.push(" == nil");
                            },
                            _ => {
                                out.push("type(");
                                out.add_child(c1, Some(""), indent);
                                out.push(") == \"");
                                if let Some(c3) = c3 {
                                    out.add_child(c3, Some(""), indent);
                                }
                                out.push("\"");
                            },
                        },
                        _ => {
                            let space = if is_spaced(op.op, op.arity) {
                                " "
                            } else if is_tight(op.op, op.arity) {
                                ""
                            } else {
                                return Err(Error::UnknownOperator(op.op));
                            };
                            if p1.is_some_and(|p1| op.prec > p1) {
                                c1.wrap("(", ")");
                            }
                            if op.arity == 1 {
                                out.push(op.op);
                                out.add_child(c1, Some(space), indent);
                            } else {
                                out.add_child(c1, Some(""), indent);
                                if space == " " {
                                    out.push(" ");
                                }
                                out.push(op.op);
                                if let Some(c3) = &mut c3
                                    && p2.is_some_and(|p2| op.prec > p2)
                                {
                                    c3.wrap("(", ")");
                                }
                                if let Some(c3) = c3 {
                                    out.add_child(c3, Some(space), indent);
                                }
                            }
                        },
                    }
                },
                Kind::Cast { casttype } => {
                    out = Out::new(self.types[*casttype].w.y);
                    out.push(lua_type(self.types, *casttype));
                },
                Kind::Newtype { newtype } => {
                    if let TypeKind::Typedecl(decl) = &self.types[*newtype].kind {
                        let text = match &self.types[decl.def].kind {
                            TypeKind::Record(_) | TypeKind::Interface(_) => {
                                print_record_def(self.types, decl.def)
                            },
                            TypeKind::Nominal(n) => n.names.join("."),
                            _ => "{}".to_string(),
                        };
                        out.push(text);
                    }
                },
                Kind::Token(_, tk) => match self.target {
                    Target::Lua51 if is_convertible_string(tk) => {
                        out.add_string(&convert_string_51(tk));
                    },
                    _ => out.add_string(tk),
                },
                Kind::DeclVar { name, .. } | Kind::Argument { name, .. } => out.add_string(name),
                Kind::LocalMacroexp { .. } | Kind::Macroexp(_) | Kind::Pragma { .. } => {},
            }
            Ok(out)
        })
    }

    fn nodes(&mut self, nodes: &[Node]) -> Result<Vec<Out>, Error> {
        nodes.iter().map(|n| self.node(n)).collect()
    }
}

fn op_prec(node: &Node) -> Option<i64> {
    match &node.kind {
        Kind::Op { op, .. } => Some(op.prec),
        _ => None,
    }
}

fn is_longstring(node: &Node) -> bool {
    matches!(&node.kind, Kind::Token(_, tk) if tk.starts_with('['))
}

/// Follows `e1` down like `tl` does, through operators and parentheses.
fn starts_with_longstring(mut node: &Node) -> bool {
    while let Kind::Op { e1, .. } | Kind::Paren(e1) = &node.kind {
        node = e1;
    }
    is_longstring(node)
}

fn is_spaced(op: &str, arity: u8) -> bool {
    match arity {
        1 => op == "not",
        _ => matches!(
            op,
            "or" | "and"
                | "<"
                | ">"
                | "<="
                | ">="
                | "~="
                | "=="
                | "|"
                | "~"
                | "&"
                | "<<"
                | ">>"
                | ".."
                | "+"
                | "-"
                | "*"
                | "/"
                | "//"
                | "%"
                | "^"
        ),
    }
}

fn is_tight(op: &str, arity: u8) -> bool {
    match arity {
        1 => matches!(op, "-" | "~" | "#"),
        _ => matches!(op, "." | ":"),
    }
}

/// Lua value of a record type: its nested record declarations, like
/// `print_record_def`.
fn print_record_def(types: &Types, rec: TypeId) -> String {
    let mut out = String::from("{");
    let mut i = 0;
    if let Some(r) = types[rec].kind.record_like() {
        for name in r.field_order() {
            let TypeKind::Typedecl(decl) = &types[r.fields[&name]].kind else { continue };
            let def = match &types[decl.def].kind {
                TypeKind::Generic { t, .. } => *t,
                _ => decl.def,
            };
            if !matches!(types[def].kind, TypeKind::Record(_)) {
                continue;
            }
            if i > 0 {
                out.push(',');
            }
            i += 1;
            out.push(' ');
            out.push_str(&name);
            out.push_str(" = ");
            out.push_str(&print_record_def(types, def));
        }
    }
    if i > 0 {
        out.push(' ');
    }
    out.push('}');
    out
}

/// Name `type()` gives the values of `t`, as `tl.generate` prints the type
/// of an `is`.
fn lua_type(types: &Types, t: TypeId) -> &'static str {
    let r = match &types[t].kind {
        TypeKind::Nominal(n) => n.resolved.unwrap_or(t),
        _ => t,
    };
    match &types[r].kind {
        TypeKind::Function(_) => "function",
        TypeKind::Enum { .. } | TypeKind::String { .. } => "string",
        TypeKind::Boolean => "boolean",
        TypeKind::Nil => "nil",
        TypeKind::Number | TypeKind::Integer => "number",
        TypeKind::Thread => "thread",
        TypeKind::Record(rec) | TypeKind::Interface(rec) if rec.is_userdata => "userdata",
        _ => "table",
    }
}

fn is_convertible_string(tk: &str) -> bool {
    (tk.starts_with('"') || tk.starts_with('\'')) && tk.contains('\\')
}

fn convert_string_51(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    let mut start = 0;
    while let Some(off) = bytes[i..].iter().position(|&b| b == b'\\') {
        let slash = i + off;
        match bytes.get(slash + 1) {
            Some(b'z') => {
                out.extend_from_slice(&bytes[start..slash]);
                let rest = slash + 2;
                start = bytes[rest..]
                    .iter()
                    .position(|&b| !is_lua_space(b))
                    .map_or(bytes.len(), |p| rest + p);
                i = start;
            },
            Some(b'x') => {
                out.extend_from_slice(&bytes[start..slash]);
                let digits = bytes.get(slash + 2..slash + 4).unwrap_or_default();
                let digits = std::str::from_utf8(digits).unwrap_or("0");
                let byte = u8::from_str_radix(digits, 16).unwrap_or(0);
                out.extend_from_slice(format!("\\{byte:03}").as_bytes());
                start = slash + 4;
                i = start;
            },
            Some(b'u') => {
                out.extend_from_slice(&bytes[start..slash]);
                let open = slash + 2;
                let close =
                    bytes[open..].iter().position(|&b| b == b'}').map_or(open, |p| open + p);
                let hex = bytes.get(open + 1..close).unwrap_or_default();
                let hex = std::str::from_utf8(hex).unwrap_or("0");
                let codepoint = u32::from_str_radix(hex, 16).unwrap_or(0);
                for b in lua_utf8(codepoint) {
                    out.extend_from_slice(format!("\\{b:03}").as_bytes());
                }
                start = close + 1;
                i = start;
            },
            _ => i = slash + 2,
        }
        if i >= bytes.len() {
            break;
        }
    }
    if start < bytes.len() {
        out.extend_from_slice(&bytes[start..]);
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Bytes of `utf8.char(x)` in Lua 5.4, which also encodes surrogates and code
/// points up to `0x7FFFFFFF`.
fn lua_utf8(mut x: u32) -> Vec<u8> {
    if x < 0x80 {
        return vec![x as u8];
    }
    let mut out = Vec::with_capacity(6);
    let mut max_first = 0x3f;
    loop {
        out.push(0x80 | (x & 0x3f) as u8);
        x >>= 6;
        max_first >>= 1;
        if x <= max_first {
            break;
        }
    }
    out.push(((!max_first << 1) | x) as u8);
    out.reverse();
    out
}

fn is_lua_space(b: u8) -> bool { matches!(b, b' ' | b'\t'..=b'\r') }

/// `s:gsub(" *\n", "\n")`: drops the spaces that end a line, but not the file.
fn strip_trailing_spaces(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut lines = s.split('\n');
    let last = lines.next_back().unwrap_or_default();
    for line in lines {
        out.push_str(line.trim_end_matches(' '));
        out.push('\n');
    }
    out.push_str(last);
    out
}
