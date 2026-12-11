use tree_sitter::Node as TsNode;
use type_sitter::{HasChildren, Node as _};

use crate::{
    ast::{CastType, Kind, LocalVar, Newtype, Node, Operator, RecordField, TableKey},
    error::{Error, unsupported},
    nodes as ts, stack,
};

/// Type names an alias to which `tl` emits as `{}`.
const SIMPLE_TYPES: [&str; 9] =
    ["nil", "any", "number", "string", "thread", "boolean", "integer", "self", "table"];

/// Converts a tree-sitter-teal tree into a `tl`-shaped [`Node`] tree.
pub struct Lowerer<'a> {
    src: &'a str,
    tokens: Vec<(usize, i64)>,
    eof_y: i64,
}

/// Element of a flattened operator expression, with the line of its token.
enum Item<'t> {
    Operand(ts::Expression<'t>),
    Unary(Operator, i64),
    Binary(Operator, i64),
    Postfix(Operator, i64, TsNode<'t>),
}

impl<'a> Lowerer<'a> {
    /// Prepares lowering of `root`, parsed from `src`.
    pub fn new(src: &'a str, root: TsNode) -> Self {
        let tokens = collect_tokens(root);
        let eof_y = src.matches('\n').count() as i64 + 1;
        Self { src, tokens, eof_y }
    }

    /// Lowers the whole program.
    pub fn program(&self, root: TsNode) -> Result<Node, Error> {
        let program = ts::Program::try_from_raw(root)?;
        let mut c = program.walk();
        let mut stmts = Vec::new();
        for item in program.children(&mut c) {
            if let Some(stmt) = item?.as_statement() {
                stmts.push(stmt);
            }
        }
        self.block(&stmts, 0)
    }

    fn text(&self, node: TsNode) -> &'a str { &self.src[node.byte_range()] }

    fn exact(&self, node: TsNode) -> Node {
        Node::new(y(node), Kind::Exact(self.text(node).into()))
    }

    fn token_y_from(&self, byte: usize) -> i64 {
        let idx = self.tokens.partition_point(|(start, _)| *start < byte);
        self.tokens.get(idx).map_or(self.eof_y, |(_, y)| *y)
    }

    fn last_token_y_before(&self, byte: usize) -> i64 {
        let idx = self.tokens.partition_point(|(start, _)| *start < byte);
        idx.checked_sub(1).and_then(|i| self.tokens.get(i)).map_or(self.eof_y, |(_, y)| *y)
    }

    fn block(&self, items: &[ts::Statement], start_byte: usize) -> Result<Node, Error> {
        stack::grow(|| {
            let mut stmts: Vec<Node> = Vec::new();
            let mut prev: Option<ts::Statement> = None;
            let mut returned = false;
            for &item in items {
                match item {
                    ts::Statement::EmptyStatement(empty) => {
                        // A virtual `;` (`tl` inserts one before a `(` on a new
                        // line) only shows when it ends an expression.
                        let is_virtual = is_virtual_semicolon(empty);
                        // `return` takes its `;` without printing it, and `tl`
                        // then only accepts the end of the file, not even an
                        // `end`.
                        if !is_virtual && matches!(prev, Some(ts::Statement::ReturnStatement(_))) {
                            let last_token = self.tokens.last().map_or(0, |(start, _)| *start);
                            if last_token >= empty.end_byte() {
                                return Err(syntax(empty.into_raw()));
                            }
                        } else if let Some(last) = stmts.last_mut()
                            && (!is_virtual || prev.is_some_and(ends_with_expression))
                        {
                            last.semicolon = true;
                        }
                    },
                    _ if returned => return Err(syntax(item.into_raw())),
                    _ => {
                        returned = matches!(item, ts::Statement::ReturnStatement(_));
                        stmts.push(self.statement(item)?);
                    },
                }
                prev = Some(item);
            }
            Ok(Node::new(self.token_y_from(start_byte), Kind::Statements(stmts)))
        })
    }

    fn statement(&self, stmt: ts::Statement) -> Result<Node, Error> {
        stack::grow(|| {
            let raw = stmt.into_raw();
            Ok(match stmt {
                ts::Statement::VarDeclaration(node) => self.var_declaration(node)?,
                ts::Statement::VarAssignment(node) => {
                    let mut c = node.walk();
                    let vars = node
                        .variables()?
                        .vars(&mut c)
                        .map(|var| {
                            let var = var?;
                            let inner = required(var.other(), var.into_raw())?;
                            self.expr(ts::Expression::try_from_raw(inner.into_raw())?)
                        })
                        .collect::<Result<_, Error>>()?;
                    let exps = self.exprs(node.expressions()?.expressions(&mut node.walk()))?;
                    let eq_y = y(token(raw, "=")?);
                    let vars_y = self.token_y_from(raw.start_byte());
                    Node::new(vars_y, Kind::Assignment {
                        vars: Node::new(vars_y, Kind::List(vars)).boxed(),
                        exps: Node::new(eq_y, Kind::List(exps)).boxed(),
                    })
                },
                ts::Statement::TypeDeclaration(node) => self.type_declaration(node)?,
                ts::Statement::RecordDeclaration(_)
                | ts::Statement::InterfaceDeclaration(_)
                | ts::Statement::EnumDeclaration(_) => self.type_constructor(raw)?,
                ts::Statement::ReturnStatement(node) => self.return_statement(node)?,
                ts::Statement::Break(_) => Node::new(y(raw), Kind::Break),
                ts::Statement::Goto(node) => {
                    let label = self.text(node.identifier()?.into_raw()).to_string();
                    Node::new(y(raw), Kind::Goto(label))
                },
                ts::Statement::DoStatement(node) => {
                    let (body, yend) = self.do_body(raw, node.statements(&mut node.walk()))?;
                    Node::new(y(raw), Kind::Do { body: body.boxed() }).with_yend(yend)
                },
                ts::Statement::WhileStatement(node) => {
                    let exp = self.expr(node.condition()?)?;
                    let body = node.while_body()?;
                    let (body, yend) =
                        self.do_body(body.into_raw(), body.statements(&mut body.walk()))?;
                    Node::new(y(raw), Kind::While { exp: exp.boxed(), body: body.boxed() })
                        .with_yend(yend)
                },
                ts::Statement::RepeatStatement(node) => {
                    let stmts = collect(node.statements(&mut node.walk()))?;
                    let body = self.block(&stmts, first_child(raw)?.end_byte())?;
                    let cond = node.condition()?;
                    let yend = self.last_token_y_before(cond.end_byte());
                    let exp = self.expr(cond)?;
                    Node::new(y(raw), Kind::Repeat { body: body.boxed(), exp: exp.boxed() })
                        .with_yend(yend)
                },
                ts::Statement::NumericForStatement(node) => {
                    let body = node.body()?;
                    let (body, yend) =
                        self.do_body(body.into_raw(), body.statements(&mut body.walk()))?;
                    Node::new(y(raw), Kind::ForNum {
                        var: self.exact(node.variable()?.into_raw()).boxed(),
                        from: self.expr(node.initializer()?)?.boxed(),
                        to: self.expr(node.target()?)?.boxed(),
                        step: node
                            .step()
                            .transpose()?
                            .map(|s| self.expr(s))
                            .transpose()?
                            .map(Node::boxed),
                        body: body.boxed(),
                    })
                    .with_yend(yend)
                },
                ts::Statement::GenericForStatement(node) => {
                    let vars = node
                        .variables(&mut node.walk())
                        .map(|v| Ok(self.exact(v?.into_raw())))
                        .collect::<Result<_, Error>>()?;
                    let exps = self.exprs(node.iterators(&mut node.walk()))?;
                    let body = node.body()?;
                    let (body, yend) =
                        self.do_body(body.into_raw(), body.statements(&mut body.walk()))?;
                    let vars_y = self.token_y_from(first_child(raw)?.end_byte());
                    let exps_y = self.token_y_from(token(raw, "in")?.end_byte());
                    Node::new(y(raw), Kind::ForIn {
                        vars: Node::new(vars_y, Kind::List(vars)).boxed(),
                        exps: Node::new(exps_y, Kind::List(exps)).boxed(),
                        body: body.boxed(),
                    })
                    .with_yend(yend)
                },
                ts::Statement::IfStatement(node) => self.if_statement(node)?,
                ts::Statement::FunctionCall(node) => {
                    self.expr(ts::Expression::FunctionCall(node))?
                },
                ts::Statement::FunctionStatement(node) => self.function_statement(node)?,
                ts::Statement::MacroexpStatement(_) => Node::new(y(raw), Kind::Nothing),
                ts::Statement::LabelStatement(node) => {
                    Node::new(y(raw), Kind::Label(self.text(node.name()?.into_raw()).to_string()))
                },
                ts::Statement::EmptyStatement(_) => return Err(unsupported(raw)),
            })
        })
    }

    fn var_declaration(&self, node: ts::VarDeclaration) -> Result<Node, Error> {
        let raw = node.into_raw();
        let vars = collect(node.declarators()?.vars(&mut node.walk()))?;
        let first_y = vars.first().map_or_else(|| y(raw), |v| y(v.into_raw()));
        let exps = match node.initializers().transpose()? {
            Some(init) => {
                let items = self.exprs(init.expressions(&mut init.walk()))?;
                Some(Node::new(y(token(raw, "=")?), Kind::List(items)).boxed())
            },
            None => None,
        };
        let kind = if node.scope()?.kind() == "local" {
            let vars = vars
                .iter()
                .map(|v| {
                    Ok(LocalVar {
                        name: self.text(required(v.name(), v.into_raw())?.into_raw()).to_string(),
                        attribute: v
                            .attribute()
                            .transpose()?
                            .map(|a| self.text(a.into_raw()).to_string()),
                    })
                })
                .collect::<Result<_, Error>>()?;
            Kind::LocalDeclaration { vars, exps }
        } else {
            let names = vars
                .iter()
                .map(|v| Ok(self.exact(required(v.name(), v.into_raw())?.into_raw())))
                .collect::<Result<_, Error>>()?;
            Kind::GlobalDeclaration { vars: Node::new(first_y, Kind::List(names)).boxed(), exps }
        };
        Ok(Node::new(first_y, kind))
    }

    fn type_declaration(&self, node: ts::TypeDeclaration) -> Result<Node, Error> {
        let raw = node.into_raw();
        if let Some(constructor) = node.other().transpose()? {
            return self.type_constructor(constructor.into_raw());
        }
        let name = required(node.name(), raw)?.into_raw();
        let var = self.exact(name).boxed();
        let generic = node.typeargs().is_some();
        let value = match node.value().transpose()? {
            Some(value) => match value.as_type_require() {
                Some(require) => Some(self.type_require(require)?.boxed()),
                None => {
                    let eq = token(raw, "=")?;
                    let newtype =
                        if generic { Newtype::Empty } else { self.newtype(value.into_raw())? };
                    Some(
                        Node::new(self.token_y_from(eq.end_byte()), Kind::Newtype(newtype)).boxed(),
                    )
                },
            },
            None => None,
        };
        let kind = match (first_child(raw)?.kind(), value) {
            ("local", Some(value)) => Kind::LocalType { var, value },
            ("local", None) => return Err(unsupported(raw)),
            (_, value) => Kind::GlobalType { var, value },
        };
        Ok(Node::new(y(name), kind))
    }

    fn type_require(&self, node: ts::TypeRequire) -> Result<Node, Error> {
        let callee = self.exact(node.function()?.into_raw());
        let mut e1 = self.call(callee, node.arguments()?)?;
        for key in node.keys(&mut node.walk()) {
            let key = key?.into_raw();
            let dot_tk = key.prev_sibling().ok_or_else(|| unsupported(key))?;
            e1 = dot(y(dot_tk), e1, self.exact(key));
        }
        Ok(e1)
    }

    fn type_constructor(&self, raw: TsNode) -> Result<Node, Error> {
        let scope = first_child(raw)?;
        let (name, newtype) = if let Ok(node) = ts::RecordDeclaration::try_from_raw(raw) {
            let body = node.record_body()?;
            let generic = node.typeargs().is_some();
            (node.name()?, self.record_newtype(generic, body.others(&mut body.walk()))?)
        } else if let Ok(node) = ts::InterfaceDeclaration::try_from_raw(raw) {
            let body = node.interface_body()?;
            let generic = node.typeargs().is_some();
            (node.name()?, self.record_newtype(generic, body.others(&mut body.walk()))?)
        } else {
            (ts::EnumDeclaration::try_from_raw(raw)?.name()?, Newtype::Empty)
        };
        let var = self.exact(name.into_raw()).boxed();
        let value = Node::new(y(scope), Kind::Newtype(newtype)).boxed();
        let kind = match scope.kind() {
            "local" => Kind::LocalType { var, value },
            _ => Kind::GlobalType { var, value: Some(value) },
        };
        Ok(Node::new(y(scope), kind))
    }

    fn newtype(&self, mut value: TsNode) -> Result<Newtype, Error> {
        while let Ok(paren) = ts::ParenthesizedType::try_from_raw(value) {
            value = paren.r#type()?.into_raw();
        }
        if let Ok(record) = ts::AnonRecord::try_from_raw(value) {
            let body = record.record_body()?;
            return self.record_newtype(record.typeargs().is_some(), body.others(&mut body.walk()));
        }
        if let Ok(interface) = ts::AnonInterface::try_from_raw(value) {
            let body = interface.interface_body()?;
            let generic = interface.typeargs().is_some();
            return self.record_newtype(generic, body.others(&mut body.walk()));
        }
        Ok(match ts::Type::try_from_raw(value) {
            Ok(ts::Type::SimpleType(simple)) => {
                let name = self.text(simple.name()?.into_raw());
                if SIMPLE_TYPES.contains(&name) {
                    Newtype::Empty
                } else {
                    Newtype::Nominal(vec![name.to_string()])
                }
            },
            Ok(ts::Type::TypeIndex(index)) => Newtype::Nominal(self.type_index_names(index)?),
            _ => Newtype::Empty,
        })
    }

    fn type_index_names(&self, node: ts::TypeIndex) -> Result<Vec<String>, Error> {
        let mut names = Vec::new();
        for child in node.children(&mut node.walk()) {
            let child = child?;
            if let Some(inner) = child.as_type_index() {
                names.extend(self.type_index_names(inner)?);
            } else if let Some(name) = child.as_identifier() {
                names.push(self.text(name.into_raw()).to_string());
            }
        }
        Ok(names)
    }

    /// Value of a record or interface type: `{}` when generic, otherwise the
    /// nested records `tl` declares along with it.
    fn record_newtype<'t, E: type_sitter::Node<'t>>(
        &self,
        generic: bool,
        entries: impl Iterator<Item = type_sitter::NodeResult<'t, E>>,
    ) -> Result<Newtype, Error> {
        Ok(if generic { Newtype::Empty } else { Newtype::Record(self.record_fields(entries)?) })
    }

    fn record_fields<'t, E: type_sitter::Node<'t>>(
        &self,
        entries: impl Iterator<Item = type_sitter::NodeResult<'t, E>>,
    ) -> Result<Vec<RecordField>, Error> {
        let mut fields = Vec::new();
        for entry in entries {
            let entry = entry?.into_raw();
            let (name, body) = if let Ok(record) = ts::RecordDeclaration::try_from_raw(entry) {
                (record.name()?, record.record_body()?)
            } else if let Ok(typedef) = ts::Typedef::try_from_raw(entry)
                && let Some(record) = typedef.value()?.as_anon_record()
            {
                (typedef.name()?, record.record_body()?)
            } else {
                continue;
            };
            fields.push(RecordField {
                name: self.text(name.into_raw()).to_string(),
                fields: self.record_fields(body.others(&mut body.walk()))?,
            });
        }
        Ok(fields)
    }

    fn return_statement(&self, node: ts::ReturnStatement) -> Result<Node, Error> {
        let raw = node.into_raw();
        let items = self.exprs(node.expressions(&mut node.walk()))?;
        let exps = Node::new(self.token_y_from(first_child(raw)?.end_byte()), Kind::List(items));
        Ok(Node::new(y(raw), Kind::Return { exps: exps.boxed() }))
    }

    fn do_body<'t>(
        &self,
        raw: TsNode<'t>,
        stmts: impl Iterator<Item = type_sitter::NodeResult<'t, ts::Statement<'t>>>,
    ) -> Result<(Node, i64), Error> {
        let body = self.block(&collect(stmts)?, first_child(raw)?.end_byte())?;
        Ok((body, y(last_child(raw)?)))
    }

    fn if_statement(&self, node: ts::IfStatement) -> Result<Node, Error> {
        let raw = node.into_raw();
        let then = token(raw, "then")?;
        let mut stmts = Vec::new();
        let mut rest = Vec::new();
        for item in node.others(&mut node.walk()) {
            let item = item?;
            match item.as_statement() {
                Some(stmt) => stmts.push(stmt),
                None => rest.push(item),
            }
        }
        let mut blocks = vec![Node::new(y(raw), Kind::IfBlock {
            first: true,
            exp: Some(self.expr(node.condition()?)?.boxed()),
            body: self.block(&stmts, then.end_byte())?.boxed(),
        })];
        for item in rest {
            let block = item.into_raw();
            let (exp, header, stmts) = if let Some(elseif) = item.as_elseif_block() {
                let exp = self.expr(elseif.condition()?)?.boxed();
                let stmts = collect(elseif.statements(&mut elseif.walk()))?;
                (Some(exp), token(block, "then")?, stmts)
            } else if let Some(other) = item.as_else_block() {
                (None, first_child(block)?, collect(other.statements(&mut other.walk()))?)
            } else {
                return Err(unsupported(block));
            };
            blocks.push(Node::new(y(block), Kind::IfBlock {
                first: false,
                exp,
                body: self.block(&stmts, header.end_byte())?.boxed(),
            }));
        }
        Ok(Node::new(y(raw), Kind::If(blocks)).with_yend(y(last_child(raw)?)))
    }

    fn function_statement(&self, node: ts::FunctionStatement) -> Result<Node, Error> {
        let raw = node.into_raw();
        let function_tk = token(raw, "function")?;
        let (mut args, body, yend) = self.function_parts(node.signature()?, node.body()?)?;
        let name = node.name()?;
        if let Some(scope) = node.scope().transpose()?
            && scope.kind() == "local"
        {
            return Ok(Node::new(y(scope.into_raw()), Kind::LocalFunction {
                name: self.exact(name.into_raw()).boxed(),
                args: args.boxed(),
                body: body.boxed(),
            })
            .with_yend(yend));
        }
        let Some(table_name) = name.as_table_function_name() else {
            return Ok(Node::new(y(function_tk), Kind::GlobalFunction {
                name: self.exact(name.into_raw()).boxed(),
                args: args.boxed(),
                body: body.boxed(),
            })
            .with_yend(yend));
        };

        let method = table_name.method().transpose()?;
        let mut parts = collect(table_name.entrys(&mut table_name.walk()))?;
        parts.extend(method);
        let Some((last, middle)) = parts.split_last() else {
            return Err(unsupported(table_name.into_raw()));
        };
        let mut owner = self.exact(table_name.base()?.into_raw());
        for entry in middle {
            owner = dot(y(entry.into_raw()), owner, self.exact(entry.into_raw()));
        }
        if method.is_some()
            && let Kind::List(items) = &mut args.kind
        {
            let self_y = self.token_y_from(table_name.end_byte());
            items.insert(0, Node::new(self_y, Kind::Exact("self".to_string())));
        }
        Ok(Node::new(y(function_tk), Kind::RecordFunction {
            owner: owner.boxed(),
            name: self.exact(last.into_raw()).boxed(),
            is_method: method.is_some(),
            args: args.boxed(),
            body: body.boxed(),
        })
        .with_yend(yend))
    }

    fn function_parts(
        &self,
        signature: ts::FunctionSignature,
        body: ts::FunctionBody,
    ) -> Result<(Node, Node, i64), Error> {
        let arguments = signature.arguments()?;
        let mut args = Vec::new();
        for arg in arguments.children(&mut arguments.walk()) {
            let arg = arg?;
            args.push(match arg.as_arg() {
                Some(arg) => self.exact(required(arg.name(), arg.into_raw())?.into_raw()),
                None => {
                    let varargs = ts::Varargs::try_from_raw(arg.into_raw())?.into_raw();
                    Node::new(y(varargs), Kind::Exact("...".to_string()))
                },
            });
        }
        let stmts = collect(body.statements(&mut body.walk()))?;
        let block = self.block(&stmts, signature.end_byte())?;
        let open = first_child(arguments.into_raw())?;
        Ok((Node::new(y(open), Kind::List(args)), block, y(last_child(body.into_raw())?)))
    }

    fn exprs<'t>(
        &self,
        list: impl Iterator<Item = type_sitter::NodeResult<'t, ts::Expression<'t>>>,
    ) -> Result<Vec<Node>, Error> {
        list.map(|e| self.expr(e?)).collect()
    }

    fn expr(&self, expr: ts::Expression) -> Result<Node, Error> {
        stack::grow(|| {
            let raw = expr.into_raw();
            Ok(match expr {
                ts::Expression::String(string) => {
                    self.check_escapes(string)?;
                    self.exact(raw)
                },
                ts::Expression::Identifier(_)
                | ts::Expression::Number(_)
                | ts::Expression::Boolean(_)
                | ts::Expression::Nil(_)
                | ts::Expression::Varargs(_) => self.exact(raw),
                ts::Expression::ParenthesizedExpression(node) => {
                    Node::new(y(raw), Kind::Paren(self.expr(node.expression()?)?.boxed()))
                },
                ts::Expression::TableConstructor(node) => self.table(node)?,
                ts::Expression::AnonFunction(node) => {
                    let (args, body, yend) =
                        self.function_parts(node.signature()?, node.body()?)?;
                    Node::new(y(raw), Kind::Function { args: args.boxed(), body: body.boxed() })
                        .with_yend(yend)
                },
                ts::Expression::FunctionCall(node) => {
                    let called = node.called_object()?;
                    let e1 = match called.as_method_index() {
                        Some(method) => {
                            let obj = ts::Expression::try_from_raw(method.other()?.into_raw())?;
                            let colon = y(token(method.into_raw(), ":")?);
                            Node::new(colon, Kind::Op {
                                op: Operator::suffix(":"),
                                e1: self.expr(obj)?.boxed(),
                                e2: Some(self.exact(method.key()?.into_raw()).boxed()),
                            })
                        },
                        None => self.expr(ts::Expression::try_from_raw(called.into_raw())?)?,
                    };
                    self.call(e1, node.arguments()?)?
                },
                ts::Expression::Index(node) => self.index(node)?,
                ts::Expression::BinOp(_)
                | ts::Expression::UnaryOp(_)
                | ts::Expression::TypeCast(_) => {
                    let mut items = Vec::new();
                    self.flatten(expr, &mut items)?;
                    let mut pos = 0;
                    let lhs = self.prefix(&items, &mut pos)?;
                    let result = self.climb(&items, &mut pos, lhs, 0)?;
                    if pos != items.len() {
                        return Err(unsupported(raw));
                    }
                    result
                },
            })
        })
    }

    /// Rejects decimal escapes above `\255`, which `tl` reports as malformed.
    fn check_escapes(&self, string: ts::String) -> Result<(), Error> {
        let Some(content) = string.content().transpose()? else { return Ok(()) };
        let raw = content.into_raw();
        let mut cursor = raw.walk();
        for escape in raw.children(&mut cursor) {
            if escape.kind() != <ts::EscapeSequence as type_sitter::Node>::KIND {
                continue;
            }
            let digits = &self.text(escape)[1..];
            if digits.bytes().all(|b| b.is_ascii_digit())
                && digits.parse::<u32>().is_ok_and(|n| n > 255)
            {
                return Err(syntax(escape));
            }
        }
        Ok(())
    }

    fn call(&self, e1: Node, arguments: ts::Arguments) -> Result<Node, Error> {
        let items = arguments
            .children(&mut arguments.walk())
            .map(|arg| {
                let arg = arg?;
                self.expr(arg.as_expression().ok_or_else(|| unsupported(arg.into_raw()))?)
            })
            .collect::<Result<_, Error>>()?;
        let args = Node::new(y(first_child(arguments.into_raw())?), Kind::List(items));
        Ok(Node::new(args.y, Kind::Op {
            op: Operator::suffix("@funcall"),
            e1: e1.boxed(),
            e2: Some(args.boxed()),
        }))
    }

    fn index(&self, node: ts::Index) -> Result<Node, Error> {
        let raw = node.into_raw();
        let obj = ts::Expression::try_from_raw(node.indexed_object()?.into_raw())?;
        let e1 = self.expr(obj)?.boxed();
        let (sep, op, e2) = match (node.key().transpose()?, node.expr_key().transpose()?) {
            (Some(key), _) => (y(token(raw, ".")?), ".", self.exact(key.into_raw())),
            (None, Some(key)) => (y(token(raw, "[")?), "@index", self.expr(key)?),
            (None, None) => return Err(unsupported(raw)),
        };
        Ok(Node::new(sep, Kind::Op { op: Operator::suffix(op), e1, e2: Some(e2.boxed()) }))
    }

    fn table(&self, node: ts::TableConstructor) -> Result<Node, Error> {
        let raw = node.into_raw();
        let mut items = Vec::new();
        for entry in node.table_entrys(&mut node.walk()) {
            let entry = entry?;
            let value = self.expr(entry.value()?)?.boxed();
            let item = if let Some(expr_key) = entry.expr_key().transpose()? {
                Node::new(y(first_child(entry.into_raw())?), Kind::LiteralTableItem {
                    key: TableKey::Long(self.expr(expr_key)?.boxed()),
                    value,
                })
            } else if let Some(key) = entry.key().transpose()? {
                Node::new(y(key.into_raw()), Kind::LiteralTableItem {
                    key: TableKey::Short(self.text(key.into_raw()).to_string()),
                    value,
                })
            } else {
                Node::new(self.token_y_from(entry.start_byte()), Kind::LiteralTableItem {
                    key: TableKey::Implicit,
                    value,
                })
            };
            items.push(item);
        }
        Ok(Node::new(y(raw), Kind::LiteralTable(items)).with_yend(y(last_child(raw)?)))
    }

    fn flatten<'t>(
        &self,
        expr: ts::Expression<'t>,
        items: &mut Vec<Item<'t>>,
    ) -> Result<(), Error> {
        stack::grow(|| {
            match expr {
                ts::Expression::BinOp(node) => {
                    let op_node = node.op()?.into_raw();
                    let op = binary_op(self.text(op_node)).ok_or_else(|| unsupported(op_node))?;
                    self.flatten(node.left()?, items)?;
                    let right = node.right()?;
                    if op.op == "is" {
                        items.push(Item::Postfix(op, y(op_node), right.into_raw()));
                    } else {
                        items.push(Item::Binary(op, y(op_node)));
                        self.flatten(ts::Expression::try_from_raw(right.into_raw())?, items)?;
                    }
                },
                ts::Expression::UnaryOp(node) => {
                    let op_node = node.op()?.into_raw();
                    let op = unary_op(self.text(op_node)).ok_or_else(|| unsupported(op_node))?;
                    items.push(Item::Unary(op, y(op_node)));
                    self.flatten(node.right()?, items)?;
                },
                ts::Expression::TypeCast(node) => {
                    let raw = node.into_raw();
                    let as_tk = token(raw, "as")?;
                    let typ = as_tk.next_named_sibling().ok_or_else(|| unsupported(raw))?;
                    self.flatten(ts::Expression::try_from_raw(first_child(raw)?)?, items)?;
                    items.push(Item::Postfix(AS, y(as_tk), typ));
                },
                _ => items.push(Item::Operand(expr)),
            }
            Ok(())
        })
    }

    fn prefix(&self, items: &[Item], pos: &mut usize) -> Result<Node, Error> {
        stack::grow(|| {
            let mut e1 = match items.get(*pos) {
                Some(Item::Unary(op, op_y)) => {
                    *pos += 1;
                    let e1 = self.prefix(items, pos)?;
                    Node::new(*op_y, Kind::Op { op: *op, e1: e1.boxed(), e2: None })
                },
                Some(Item::Operand(expr)) => {
                    *pos += 1;
                    self.expr(*expr)?
                },
                Some(Item::Binary(_, y) | Item::Postfix(_, y, _)) => {
                    return Err(Error::Syntax { line: *y as usize, column: 1 });
                },
                None => return Err(Error::Syntax { line: self.eof_y as usize, column: 1 }),
            };
            while let Some(Item::Postfix(op, op_y, typ)) = items.get(*pos) {
                *pos += 1;
                let cast = self.cast_type(*typ);
                e1 = Node::new(*op_y, Kind::Op {
                    op: *op,
                    e1: e1.boxed(),
                    e2: Some(
                        Node::new(self.token_y_from(typ.start_byte()), Kind::CastType(cast))
                            .boxed(),
                    ),
                });
            }
            Ok(e1)
        })
    }

    fn climb(
        &self,
        items: &[Item],
        pos: &mut usize,
        mut lhs: Node,
        min: i64,
    ) -> Result<Node, Error> {
        stack::grow(|| {
            let peek = |pos: usize| match items.get(pos) {
                Some(Item::Binary(op, op_y)) => Some((*op, *op_y)),
                _ => None,
            };
            while let Some((op, op_y)) = peek(*pos).filter(|(op, _)| op.prec >= min) {
                *pos += 1;
                let mut rhs = self.prefix(items, pos)?;
                while let Some((la, _)) = peek(*pos).filter(|(la, _)| {
                    la.prec > op.prec || (RIGHT_ASSOC.contains(&la.op) && la.prec == op.prec)
                }) {
                    rhs = self.climb(items, pos, rhs, la.prec)?;
                }
                lhs = Node::new(op_y, Kind::Op { op, e1: lhs.boxed(), e2: Some(rhs.boxed()) });
            }
            Ok(lhs)
        })
    }

    fn cast_type(&self, typ: TsNode) -> CastType {
        if typ.kind() == <ts::Nil as type_sitter::Node>::KIND {
            return CastType::Nil;
        }
        match ts::Type::try_from_raw(typ) {
            Ok(ts::Type::SimpleType(simple)) => {
                match simple.name().map_or("", |n| self.text(n.into_raw())) {
                    "integer" => CastType::Integer,
                    "nil" => CastType::Nil,
                    "string" => CastType::Lua("string"),
                    "number" => CastType::Lua("number"),
                    "boolean" => CastType::Lua("boolean"),
                    "thread" => CastType::Lua("thread"),
                    _ => CastType::Lua("table"),
                }
            },
            Ok(ts::Type::FunctionType(_)) => CastType::Lua("function"),
            _ => CastType::Lua("table"),
        }
    }
}

/// Start byte and line of every token in source order, with strings as single
/// tokens and comments left out, like the token list of `tl`.
fn collect_tokens(root: TsNode) -> Vec<(usize, i64)> {
    let mut tokens = Vec::new();
    let mut cursor = root.walk();
    loop {
        let node = cursor.node();
        let skip = node.kind() == <ts::Comment as type_sitter::Node>::KIND
            || node.kind() == <ts::ShebangComment as type_sitter::Node>::KIND
            || ts::EmptyStatement::try_from_raw(node).is_ok_and(is_virtual_semicolon);
        let leaf =
            node.kind() == <ts::String as type_sitter::Node>::KIND || node.child_count() == 0;
        if !skip && leaf && node.end_byte() > node.start_byte() {
            tokens.push((node.start_byte(), y(node)));
        }
        if !skip && !leaf && cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return tokens;
            }
        }
    }
}

fn y(node: TsNode) -> i64 { node.start_position().row as i64 + 1 }

/// Syntax error at `node`, for programs the grammar accepts but `tl` does not.
fn syntax(node: TsNode) -> Error {
    let pos = node.start_position();
    Error::Syntax { line: pos.row + 1, column: pos.column + 1 }
}

/// Whether `node` is the `;` the scanner inserts like `tl`, which has no token.
fn is_virtual_semicolon(node: ts::EmptyStatement) -> bool { node.child_count() == 0 }

/// `e1.key`, with the `.` anchored at line `y`.
fn dot(y: i64, e1: Node, key: Node) -> Node {
    Node::new(y, Kind::Op { op: Operator::suffix("."), e1: e1.boxed(), e2: Some(key.boxed()) })
}

fn first_child(node: TsNode) -> Result<TsNode, Error> {
    let mut child = node.child(0);
    while let Some(c) = child.filter(|c| c.is_extra()) {
        child = c.next_sibling();
    }
    child.ok_or_else(|| unsupported(node))
}

fn last_child(node: TsNode) -> Result<TsNode, Error> {
    let mut child = node.child(node.child_count().saturating_sub(1) as u32);
    while let Some(c) = child.filter(|c| c.is_extra()) {
        child = c.prev_sibling();
    }
    child.ok_or_else(|| unsupported(node))
}

/// Anonymous token `kind` among the children of `node`.
fn token<'t>(node: TsNode<'t>, kind: &str) -> Result<TsNode<'t>, Error> {
    let mut cursor = node.walk();
    node.children(&mut cursor)
        .find(|c| !c.is_named() && c.kind() == kind)
        .ok_or_else(|| unsupported(node))
}

fn collect<'t, T>(
    items: impl Iterator<Item = type_sitter::NodeResult<'t, T>>,
) -> Result<Vec<T>, Error> {
    items.map(|item| item.map_err(Error::from)).collect()
}

fn required<'t, T>(
    child: Option<type_sitter::NodeResult<'t, T>>,
    parent: TsNode,
) -> Result<T, Error> {
    Ok(child.ok_or_else(|| unsupported(parent))??)
}

/// Unary operators of `tl`, all with the same precedence.
const UNARY: [&str; 4] = ["not", "#", "-", "~"];

/// Binary operators of `tl` with their precedence.
const BINARY: [(&str, i64); 22] = [
    ("or", 1),
    ("and", 2),
    ("is", 3),
    ("<", 3),
    (">", 3),
    ("<=", 3),
    (">=", 3),
    ("~=", 3),
    ("==", 3),
    ("|", 4),
    ("~", 5),
    ("&", 6),
    ("<<", 7),
    (">>", 7),
    ("..", 8),
    ("+", 9),
    ("-", 9),
    ("*", 10),
    ("/", 10),
    ("//", 10),
    ("%", 10),
    ("^", 12),
];

const RIGHT_ASSOC: [&str; 2] = ["^", ".."];

const AS: Operator = Operator { op: "as", arity: 2, prec: 50 };

fn unary_op(text: &str) -> Option<Operator> {
    UNARY.into_iter().find(|op| *op == text).map(|op| Operator { op, arity: 1, prec: 11 })
}

fn binary_op(text: &str) -> Option<Operator> {
    BINARY.into_iter().find(|(op, _)| *op == text).map(|(op, prec)| Operator { op, arity: 2, prec })
}

/// Whether statement `stmt` ends with an expression, after which `tl` would
/// keep parsing suffixes such as call arguments.
fn ends_with_expression(stmt: ts::Statement) -> bool {
    match stmt {
        ts::Statement::VarAssignment(_)
        | ts::Statement::FunctionCall(_)
        | ts::Statement::RepeatStatement(_) => true,
        ts::Statement::VarDeclaration(node) => node.initializers().is_some(),
        ts::Statement::ReturnStatement(node) => node.expressions(&mut node.walk()).next().is_some(),
        ts::Statement::TypeDeclaration(node) => {
            node.value().is_some_and(|v| v.is_ok_and(|v| v.as_type_require().is_some()))
        },
        _ => false,
    }
}
