mod types;

use std::{cell::RefCell, collections::HashSet};

use tree_sitter::Node as TsNode;
use type_sitter::{HasChildren, Node as _};
pub use types::unquote;

use crate::{
    ast::{
        CastType, FunctionDef, Kind, ListKind, MacroexpDef, Newtype, Node, Operator, RecordField,
        TableKey, TokenKind,
    },
    error::{Error, unsupported},
    nodes as ts, stack,
    types::{TypeId, TypeKind, Types, Where},
};

/// Type names an alias to which `tl` emits as `{}`.
const SIMPLE_TYPES: [&str; 9] =
    ["nil", "any", "number", "string", "thread", "boolean", "integer", "self", "table"];

/// Converts a tree-sitter-teal tree into a `tl`-shaped [`Node`] tree.
pub struct Lowerer<'a> {
    src: &'a str,
    tokens: Vec<(usize, Where)>,
    eof: Where,
    types: RefCell<Types>,
    /// Return type tuples written without parentheses, which take the types
    /// that follow them.
    bare_rets: RefCell<HashSet<TypeId>>,
    /// `--#pragma` comments in source order.
    pragmas: Vec<Pragma>,
}

/// `--#pragma key value` comment, which `tl` reads as a statement.
struct Pragma {
    start: usize,
    words: Result<Vec<(Where, String)>, Error>,
}

/// Element of a flattened operator expression, with the position of its
/// token.
enum Item<'t> {
    Operand(ts::Expression<'t>),
    Unary(Operator, Where),
    Binary(Operator, Where),
    Postfix(Operator, Where, TsNode<'t>),
}

impl<'a> Lowerer<'a> {
    /// Prepares lowering of `root`, parsed from `src`.
    pub fn new(src: &'a str, root: TsNode) -> Self {
        let (tokens, pragmas) = collect_tokens(root, src);
        let last_line = src.rsplit('\n').next().unwrap_or_default();
        let eof = Where::new(src.matches('\n').count() as i64 + 1, last_line.len() as i64 + 1);
        Self { src, tokens, eof, types: RefCell::default(), bare_rets: RefCell::default(), pragmas }
    }

    /// Adds the types of the program to `types` rather than to a new store.
    pub fn with_types(self, types: Types) -> Self { Self { types: RefCell::new(types), ..self } }

    /// Lowers the whole program, returning it with its types.
    pub fn program(self, root: TsNode) -> (Result<Node, Error>, Types) {
        let ast = self.lower_program(root);
        (ast, self.types.into_inner())
    }

    fn lower_program(&self, root: TsNode) -> Result<Node, Error> {
        let program = ts::Program::try_from_raw(root)?;
        let mut c = program.walk();
        let mut stmts = Vec::new();
        for item in program.children(&mut c) {
            if let Some(stmt) = item?.as_statement() {
                stmts.push(stmt);
            }
        }
        self.block(&stmts, 0, self.src.len())
    }

    fn text(&self, node: TsNode) -> &'a str { &self.src[node.byte_range()] }

    fn token(&self, node: TsNode, kind: TokenKind) -> Node {
        Node::new(at(node), Kind::Token(kind, self.text(node).into()))
    }

    fn add_type(&self, w: Where, kind: TypeKind) -> TypeId { self.types.borrow_mut().add(w, kind) }

    /// Position of the first token at or after `byte`.
    fn token_from(&self, byte: usize) -> Where {
        let idx = self.tokens.partition_point(|(start, _)| *start < byte);
        self.tokens.get(idx).map_or(self.eof, |(_, w)| *w)
    }

    /// Position of the last token before `byte`.
    fn token_before(&self, byte: usize) -> Where {
        let idx = self.tokens.partition_point(|(start, _)| *start < byte);
        idx.checked_sub(1).and_then(|i| self.tokens.get(i)).map_or(self.eof, |(_, w)| *w)
    }

    /// Statements `items` of the block between `start_byte` and `end_byte`,
    /// with the pragmas between them.
    fn block(
        &self,
        items: &[ts::Statement],
        start_byte: usize,
        end_byte: usize,
    ) -> Result<Node, Error> {
        stack::grow(|| {
            let mut stmts: Vec<Node> = Vec::new();
            let mut prev: Option<ts::Statement> = None;
            let mut returned = false;
            let mut pragmas = self
                .pragmas
                .iter()
                .filter(|p| p.start >= start_byte && p.start < end_byte)
                .peekable();
            for &item in items {
                while let Some(pragma) = pragmas.next_if(|p| p.start < item.start_byte()) {
                    stmts.push(pragma_node(pragma)?);
                }
                while pragmas.next_if(|p| p.start < item.end_byte()).is_some() {}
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
            for pragma in pragmas {
                stmts.push(pragma_node(pragma)?);
            }
            Ok(Node::new(self.token_from(start_byte), Kind::Statements(stmts)))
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
                    let eq = at(token(raw, "=")?);
                    let start = self.token_from(raw.start_byte());
                    Node::new(start, Kind::Assignment {
                        vars: Node::new(start, Kind::List(ListKind::Variables, vars)).boxed(),
                        exps: Node::new(eq, Kind::List(ListKind::Expressions, exps)).boxed(),
                    })
                },
                ts::Statement::TypeDeclaration(node) => self.type_declaration(node)?,
                ts::Statement::RecordDeclaration(_)
                | ts::Statement::InterfaceDeclaration(_)
                | ts::Statement::EnumDeclaration(_) => self.type_constructor(raw)?,
                ts::Statement::ReturnStatement(node) => self.return_statement(node)?,
                ts::Statement::Break(_) => Node::new(at(raw), Kind::Break),
                ts::Statement::Goto(node) => {
                    let label = self.text(node.identifier()?.into_raw()).to_string();
                    Node::new(at(raw), Kind::Goto(label))
                },
                ts::Statement::DoStatement(node) => {
                    let (body, yend) = self.do_body(raw, node.statements(&mut node.walk()))?;
                    Node::new(at(raw), Kind::Do { body: body.boxed() }).with_yend(yend)
                },
                ts::Statement::WhileStatement(node) => {
                    let exp = self.expr(node.condition()?)?;
                    let body = node.while_body()?;
                    let (body, yend) =
                        self.do_body(body.into_raw(), body.statements(&mut body.walk()))?;
                    Node::new(at(raw), Kind::While { exp: exp.boxed(), body: body.boxed() })
                        .with_yend(yend)
                },
                ts::Statement::RepeatStatement(node) => {
                    let stmts = collect(node.statements(&mut node.walk()))?;
                    let until = token(raw, "until")?.start_byte();
                    let body = self.block(&stmts, first_child(raw)?.end_byte(), until)?;
                    let cond = node.condition()?;
                    let yend = self.token_before(cond.end_byte()).y;
                    let exp = self.expr(cond)?;
                    Node::new(at(raw), Kind::Repeat { body: body.boxed(), exp: exp.boxed() })
                        .with_yend(yend)
                },
                ts::Statement::NumericForStatement(node) => {
                    let body = node.body()?;
                    let (body, yend) =
                        self.do_body(body.into_raw(), body.statements(&mut body.walk()))?;
                    Node::new(at(raw), Kind::ForNum {
                        var: self.token(node.variable()?.into_raw(), TokenKind::Identifier).boxed(),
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
                        .map(|v| Ok(self.token(v?.into_raw(), TokenKind::Identifier)))
                        .collect::<Result<_, Error>>()?;
                    let exps = self.exprs(node.iterators(&mut node.walk()))?;
                    let body = node.body()?;
                    let (body, yend) =
                        self.do_body(body.into_raw(), body.statements(&mut body.walk()))?;
                    let vars_at = self.token_from(first_child(raw)?.end_byte());
                    let exps_at = self.token_from(token(raw, "in")?.end_byte());
                    Node::new(at(raw), Kind::ForIn {
                        vars: Node::new(vars_at, Kind::List(ListKind::Variables, vars)).boxed(),
                        exps: Node::new(exps_at, Kind::List(ListKind::Expressions, exps)).boxed(),
                        body: body.boxed(),
                    })
                    .with_yend(yend)
                },
                ts::Statement::IfStatement(node) => self.if_statement(node)?,
                ts::Statement::FunctionCall(node) => {
                    self.expr(ts::Expression::FunctionCall(node))?
                },
                ts::Statement::FunctionStatement(node) => self.function_statement(node)?,
                ts::Statement::MacroexpStatement(node) => {
                    let name = node.name()?.into_raw();
                    let macrodef = self.macroexp(
                        at(raw),
                        node.signature()?.into_raw(),
                        node.body()?.into_raw(),
                    )?;
                    Node::new(at(name), Kind::LocalMacroexp {
                        name: self.token(name, TokenKind::Identifier).boxed(),
                        macrodef: macrodef.boxed(),
                    })
                },
                ts::Statement::LabelStatement(node) => {
                    Node::new(at(raw), Kind::Label(self.text(node.name()?.into_raw()).to_string()))
                },
                ts::Statement::EmptyStatement(_) => return Err(unsupported(raw)),
            })
        })
    }

    fn var_declaration(&self, node: ts::VarDeclaration) -> Result<Node, Error> {
        let raw = node.into_raw();
        let declarators = node.declarators()?;
        let vars = collect(declarators.vars(&mut node.walk()))?;
        let first = vars.first().map_or_else(|| at(raw), |v| at(v.into_raw()));
        let exps = match node.initializers().transpose()? {
            Some(init) => {
                let items = self.exprs(init.expressions(&mut init.walk()))?;
                Some(
                    Node::new(at(token(raw, "=")?), Kind::List(ListKind::Expressions, items))
                        .boxed(),
                )
            },
            None => None,
        };
        let decls = vars
            .iter()
            .map(|v| {
                let name = required(v.name(), v.into_raw())?.into_raw();
                Ok(Node::new(at(name), Kind::DeclVar {
                    name: self.text(name).to_string(),
                    attribute: v
                        .attribute()
                        .transpose()?
                        .map(|a| self.text(a.into_raw()).to_string()),
                }))
            })
            .collect::<Result<_, Error>>()?;
        let vars = Node::new(first, Kind::List(ListKind::Variables, decls)).boxed();
        let annotation = node.type_annotation().transpose()?.map(|a| a.into_raw());
        let decltuple = self.decltuple(declarators.end_byte(), annotation)?;
        let kind = if node.scope()?.kind() == "local" {
            Kind::LocalDeclaration { vars, decltuple, exps }
        } else {
            Kind::GlobalDeclaration { vars, decltuple, exps }
        };
        Ok(Node::new(first, kind))
    }

    fn type_declaration(&self, node: ts::TypeDeclaration) -> Result<Node, Error> {
        let raw = node.into_raw();
        if let Some(constructor) = node.other().transpose()? {
            return self.type_constructor(constructor.into_raw());
        }
        let name = required(node.name(), raw)?.into_raw();
        let typeargs = node.typeargs().transpose()?.map(|t| t.into_raw());
        let value = match node.value().transpose()? {
            Some(value) => Some(match value.as_type_require() {
                Some(require) => self.type_require(require)?.boxed(),
                None => self.type_def_value(typeargs, value.into_raw(), self.text(name))?.boxed(),
            }),
            None => None,
        };
        let var = self.token(name, TokenKind::Identifier).boxed();
        let kind = match (first_child(raw)?.kind(), value) {
            ("local", Some(value)) => Kind::LocalType { var, value },
            ("local", None) => return Err(unsupported(raw)),
            (_, value) => Kind::GlobalType { var, value },
        };
        Ok(Node::new(at(name), kind))
    }

    /// Value of `type Name<typeargs> = value`, like `parse_newtype`.
    fn type_def_value(
        &self,
        typeargs: Option<TsNode>,
        value: TsNode,
        name: &str,
    ) -> Result<Node, Error> {
        let start = at(value);
        let generic = typeargs.is_some();
        let emit = if generic { Newtype::Empty } else { self.newtype(value)? };
        let mut def = self.newtype_def(value)?;
        let is_alias = self.is_alias(def);
        if let Some(typeargs) = typeargs {
            if matches!(self.types.borrow()[def].kind, TypeKind::Generic { .. }) {
                return Err(syntax(typeargs));
            }
            let typeargs = self.typeargs(typeargs)?;
            def = self.add_type(start, TypeKind::generic(typeargs, def));
        }
        self.set_declname(def, name);
        let newtype = self.typedecl(start, def, is_alias);
        Ok(Node::new(start, Kind::Newtype { newtype, emit }))
    }

    fn type_require(&self, node: ts::TypeRequire) -> Result<Node, Error> {
        let callee = self.token(node.function()?.into_raw(), TokenKind::Variable);
        let mut e1 = self.call(callee, node.arguments()?)?;
        for key in node.keys(&mut node.walk()) {
            let key = key?.into_raw();
            let dot_tk = key.prev_sibling().ok_or_else(|| unsupported(key))?;
            e1 = dot(at(dot_tk), e1, self.token(key, TokenKind::Identifier));
        }
        Ok(e1)
    }

    fn type_constructor(&self, raw: TsNode) -> Result<Node, Error> {
        let scope = first_child(raw)?;
        let start = at(scope);
        let (name, def, emit) = if let Ok(node) = ts::RecordDeclaration::try_from_raw(raw) {
            let body = node.record_body()?;
            let generic = node.typeargs().is_some();
            let emit = self.record_newtype(generic, body.others(&mut body.walk()))?;
            let typeargs = node.typeargs().transpose()?.map(|t| t.into_raw());
            (node.name()?, self.type_body(start, "record", typeargs, body.into_raw())?, emit)
        } else if let Ok(node) = ts::InterfaceDeclaration::try_from_raw(raw) {
            let body = node.interface_body()?;
            let generic = node.typeargs().is_some();
            let emit = self.record_newtype(generic, body.others(&mut body.walk()))?;
            let typeargs = node.typeargs().transpose()?.map(|t| t.into_raw());
            (node.name()?, self.type_body(start, "interface", typeargs, body.into_raw())?, emit)
        } else {
            let node = ts::EnumDeclaration::try_from_raw(raw)?;
            let def = self.type_body(start, "enum", None, node.enum_body()?.into_raw())?;
            (node.name()?, def, Newtype::Empty)
        };
        self.set_declname(def, self.text(name.into_raw()));
        let newtype = self.typedecl(start, def, false);
        let var = self.token(name.into_raw(), TokenKind::Identifier).boxed();
        let value = Node::new(start, Kind::Newtype { newtype, emit }).boxed();
        let kind = match scope.kind() {
            "local" => Kind::LocalType { var, value },
            _ => Kind::GlobalType { var, value: Some(value) },
        };
        Ok(Node::new(start, kind))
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
        let exps_at = self.token_from(first_child(raw)?.end_byte());
        let exps = Node::new(exps_at, Kind::List(ListKind::Expressions, items));
        Ok(Node::new(at(raw), Kind::Return { exps: exps.boxed() }))
    }

    fn do_body<'t>(
        &self,
        raw: TsNode<'t>,
        stmts: impl Iterator<Item = type_sitter::NodeResult<'t, ts::Statement<'t>>>,
    ) -> Result<(Node, i64), Error> {
        let end = last_child(raw)?.start_byte();
        let body = self.block(&collect(stmts)?, first_child(raw)?.end_byte(), end)?;
        Ok((body, at(last_child(raw)?).y))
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
        let then_end = match rest.first() {
            Some(block) => block.start_byte(),
            None => last_child(raw)?.start_byte(),
        };
        let mut blocks = vec![Node::new(at(raw), Kind::IfBlock {
            n: 1,
            exp: Some(self.expr(node.condition()?)?.boxed()),
            body: self.block(&stmts, then.end_byte(), then_end)?.boxed(),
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
            blocks.push(Node::new(at(block), Kind::IfBlock {
                n: blocks.len() + 1,
                exp,
                body: self.block(&stmts, header.end_byte(), block.end_byte())?.boxed(),
            }));
        }
        Ok(Node::new(at(raw), Kind::If(blocks)).with_yend(at(last_child(raw)?).y))
    }

    fn function_statement(&self, node: ts::FunctionStatement) -> Result<Node, Error> {
        let raw = node.into_raw();
        let function_tk = token(raw, "function")?;
        let signature = node.signature()?;
        let (mut def, yend) = self.function_def(signature, node.body()?)?;
        let name = node.name()?;
        let scope = node.scope().transpose()?.map(|s| s.into_raw());
        if let Some(scope) = scope
            && scope.kind() == "local"
        {
            return Ok(Node::new(at(scope), Kind::LocalFunction {
                name: self.token(name.into_raw(), TokenKind::Identifier).boxed(),
                def,
            })
            .with_yend(yend));
        }
        let Some(table_name) = name.as_table_function_name() else {
            return Ok(Node::new(at(function_tk), Kind::GlobalFunction {
                name: self.token(name.into_raw(), TokenKind::Identifier).boxed(),
                def,
                implicit: scope.is_none(),
            })
            .with_yend(yend));
        };
        if scope.is_some() {
            return Err(syntax(raw));
        }

        let method = table_name.method().transpose()?;
        let mut parts = collect(table_name.entrys(&mut table_name.walk()))?;
        parts.extend(method);
        let Some((last, middle)) = parts.split_last() else {
            return Err(unsupported(table_name.into_raw()));
        };
        let mut owner = self.token(table_name.base()?.into_raw(), TokenKind::TypeIdentifier);
        for entry in middle {
            let entry = entry.into_raw();
            owner = dot(at(entry), owner, self.token(entry, TokenKind::Identifier));
        }
        if method.is_some()
            && let Kind::List(_, items) = &mut def.args.kind
        {
            let self_at = self.token_from(table_name.end_byte());
            items.insert(0, Node::new(self_at, Kind::Token(TokenKind::Identifier, "self".into())));
            def.min_arity += 1;
        }
        Ok(Node::new(at(function_tk), Kind::RecordFunction {
            owner: owner.boxed(),
            name: self.token(last.into_raw(), TokenKind::Identifier).boxed(),
            is_method: method.is_some(),
            def,
        })
        .with_yend(yend))
    }

    fn function_def(
        &self,
        signature: ts::FunctionSignature,
        body: ts::FunctionBody,
    ) -> Result<(FunctionDef, i64), Error> {
        let sig = signature.into_raw();
        let (typeargs, args, min_arity, rets) = self.signature(sig)?;
        let stmts = collect(body.statements(&mut body.walk()))?;
        let end = last_child(body.into_raw())?.start_byte();
        let body_node = self.block(&stmts, signature.end_byte(), end)?;
        let yend = at(last_child(body.into_raw())?).y;
        Ok((
            FunctionDef { typeargs, args: args.boxed(), min_arity, rets, body: body_node.boxed() },
            yend,
        ))
    }

    /// Type arguments, arguments, minimum arity and return types of a
    /// function or macroexp signature.
    fn signature(&self, sig: TsNode) -> Result<(Vec<TypeId>, Node, usize, TypeId), Error> {
        let typeargs = match sig.child_by_field_name("typeargs") {
            Some(t) => self.typeargs(t)?,
            None => Vec::new(),
        };
        let arguments = sig.child_by_field_name("arguments").ok_or_else(|| unsupported(sig))?;
        let mut args = Vec::new();
        let mut min_arity = 0;
        let mut opts = false;
        let mut cursor = arguments.walk();
        for arg in arguments.named_children(&mut cursor) {
            if arg.is_extra() {
                continue;
            }
            let varargs = arg.kind() == <ts::Varargs as type_sitter::Node>::KIND;
            let name = match arg.child_by_field_name("name") {
                Some(name) => self.text(name),
                None if varargs => "...",
                None => return Err(unsupported(arg)),
            };
            let opt = varargs || arg.child_by_field_name("optional_marker").is_some();
            let argtype = arg.child_by_field_name("type").map(|t| self.ty(t)).transpose()?;
            if !varargs {
                if opt {
                    opts = true;
                } else if opts {
                    return Err(syntax(arg));
                } else {
                    min_arity += 1;
                }
            }
            args.push(Node::new(at(arg), Kind::Argument { name: name.to_string(), argtype, opt }));
        }
        let args = Node::new(at(arguments), Kind::List(ListKind::Arguments, args));
        let rets = self.return_types(arguments, sig.child_by_field_name("return_type"))?;
        Ok((typeargs, args, min_arity, rets))
    }

    /// Signature and body of a `macroexp` starting at `start`.
    fn macroexp(&self, start: Where, signature: TsNode, body: TsNode) -> Result<Node, Error> {
        let (typeargs, args, min_arity, rets) = self.signature(signature)?;
        let ret = ts::MacroexpBody::try_from_raw(body)?.return_statement()?;
        let mut cursor = ret.walk();
        let mut exps = ret.expressions(&mut cursor);
        let exp = match (exps.next(), exps.next()) {
            (Some(exp), None) => self.expr(exp?)?,
            _ => return Err(syntax(ret.into_raw())),
        };
        let yend = at(last_child(body)?).y;
        Ok(Node::new(
            start,
            Kind::Macroexp(MacroexpDef {
                typeargs,
                args: args.boxed(),
                min_arity,
                rets,
                exp: exp.boxed(),
                is_method: false,
            }),
        )
        .with_yend(yend))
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
                    self.token(raw, TokenKind::String)
                },
                ts::Expression::Identifier(_) => self.token(raw, TokenKind::Variable),
                ts::Expression::Number(_) => {
                    let kind = if is_integer(self.text(raw)) {
                        TokenKind::Integer
                    } else {
                        TokenKind::Number
                    };
                    self.token(raw, kind)
                },
                ts::Expression::Boolean(_) => self.token(raw, TokenKind::Boolean),
                ts::Expression::Nil(_) => self.token(raw, TokenKind::Nil),
                ts::Expression::Varargs(_) => self.token(raw, TokenKind::Varargs),
                ts::Expression::ParenthesizedExpression(node) => {
                    Node::new(at(raw), Kind::Paren(self.expr(node.expression()?)?.boxed()))
                },
                ts::Expression::TableConstructor(node) => self.table(node)?,
                ts::Expression::AnonFunction(node) => {
                    let (def, yend) = self.function_def(node.signature()?, node.body()?)?;
                    Node::new(at(raw), Kind::Function(def)).with_yend(yend)
                },
                ts::Expression::FunctionCall(node) => {
                    let called = node.called_object()?;
                    let e1 = match called.as_method_index() {
                        Some(method) => {
                            let obj = ts::Expression::try_from_raw(method.other()?.into_raw())?;
                            let colon = at(token(method.into_raw(), ":")?);
                            Node::new(colon, Kind::Op {
                                op: Operator::suffix(":"),
                                e1: self.expr(obj)?.boxed(),
                                e2: Some(
                                    self.token(method.key()?.into_raw(), TokenKind::Identifier)
                                        .boxed(),
                                ),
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
        let args = Node::new(
            at(first_child(arguments.into_raw())?),
            Kind::List(ListKind::Expressions, items),
        );
        Ok(Node::new(args.w(), Kind::Op {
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
            (Some(key), _) => {
                (at(token(raw, ".")?), ".", self.token(key.into_raw(), TokenKind::Identifier))
            },
            (None, Some(key)) => (at(token(raw, "[")?), "@index", self.expr(key)?),
            (None, None) => return Err(unsupported(raw)),
        };
        Ok(Node::new(sep, Kind::Op { op: Operator::suffix(op), e1, e2: Some(e2.boxed()) }))
    }

    fn table(&self, node: ts::TableConstructor) -> Result<Node, Error> {
        let raw = node.into_raw();
        let mut items = Vec::new();
        let mut n = 0;
        for entry in node.table_entrys(&mut node.walk()) {
            let entry = entry?;
            let value = self.expr(entry.value()?)?.boxed();
            let entry_raw = entry.into_raw();
            let item = if let Some(expr_key) = entry.expr_key().transpose()? {
                Node::new(at(first_child(entry_raw)?), Kind::LiteralTableItem {
                    key: TableKey::Long(self.expr(expr_key)?.boxed()),
                    value,
                    itemtype: None,
                })
            } else if let Some(key) = entry.key().transpose()? {
                let itemtype = named_children(entry_raw)
                    .into_iter()
                    .find(|c| ts::Type::try_from_raw(*c).is_ok())
                    .map(|t| self.ty(t))
                    .transpose()?;
                Node::new(at(key.into_raw()), Kind::LiteralTableItem {
                    key: TableKey::Short(self.text(key.into_raw()).to_string()),
                    value,
                    itemtype,
                })
            } else {
                n += 1;
                Node::new(self.token_from(entry.start_byte()), Kind::LiteralTableItem {
                    key: TableKey::Implicit(n),
                    value,
                    itemtype: None,
                })
            };
            items.push(item);
        }
        Ok(Node::new(at(raw), Kind::LiteralTable(items)).with_yend(at(last_child(raw)?).y))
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
                        items.push(Item::Postfix(op, at(op_node), right.into_raw()));
                    } else {
                        items.push(Item::Binary(op, at(op_node)));
                        self.flatten(ts::Expression::try_from_raw(right.into_raw())?, items)?;
                    }
                },
                ts::Expression::UnaryOp(node) => {
                    let op_node = node.op()?.into_raw();
                    let op = unary_op(self.text(op_node)).ok_or_else(|| unsupported(op_node))?;
                    items.push(Item::Unary(op, at(op_node)));
                    self.flatten(node.right()?, items)?;
                },
                ts::Expression::TypeCast(node) => {
                    let raw = node.into_raw();
                    let as_tk = token(raw, "as")?;
                    let typ = as_tk.next_named_sibling().ok_or_else(|| unsupported(raw))?;
                    self.flatten(ts::Expression::try_from_raw(first_child(raw)?)?, items)?;
                    items.push(Item::Postfix(AS, at(as_tk), typ));
                },
                _ => items.push(Item::Operand(expr)),
            }
            Ok(())
        })
    }

    fn prefix(&self, items: &[Item], pos: &mut usize) -> Result<Node, Error> {
        stack::grow(|| {
            let mut e1 = match items.get(*pos) {
                Some(Item::Unary(op, op_at)) => {
                    *pos += 1;
                    let e1 = self.prefix(items, pos)?;
                    Node::new(*op_at, Kind::Op { op: *op, e1: e1.boxed(), e2: None })
                },
                Some(Item::Operand(expr)) => {
                    *pos += 1;
                    self.expr(*expr)?
                },
                Some(Item::Binary(_, w) | Item::Postfix(_, w, _)) => {
                    return Err(Error::Syntax { line: w.y as usize, column: w.x as usize });
                },
                None => {
                    let w = self.eof;
                    return Err(Error::Syntax { line: w.y as usize, column: w.x as usize });
                },
            };
            while let Some(Item::Postfix(op, op_at, typ)) = items.get(*pos) {
                *pos += 1;
                let cast = Node::new(at(*typ), Kind::Cast {
                    casttype: self.cast_type(*typ)?,
                    check: self.cast_check(*typ),
                });
                e1 =
                    Node::new(*op_at, Kind::Op { op: *op, e1: e1.boxed(), e2: Some(cast.boxed()) });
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
                Some(Item::Binary(op, op_at)) => Some((*op, *op_at)),
                _ => None,
            };
            while let Some((op, op_at)) = peek(*pos).filter(|(op, _)| op.prec >= min) {
                *pos += 1;
                let mut rhs = self.prefix(items, pos)?;
                while let Some((la, _)) = peek(*pos).filter(|(la, _)| {
                    la.prec > op.prec || (RIGHT_ASSOC.contains(&la.op) && la.prec == op.prec)
                }) {
                    rhs = self.climb(items, pos, rhs, la.prec)?;
                }
                lhs = Node::new(op_at, Kind::Op { op, e1: lhs.boxed(), e2: Some(rhs.boxed()) });
            }
            Ok(lhs)
        })
    }

    fn cast_check(&self, typ: TsNode) -> CastType {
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

/// Start byte and position of every token in source order, with strings as
/// single tokens and comments left out, like the token list of `tl`, and the
/// pragmas, which `tl` reads as tokens.
fn collect_tokens(root: TsNode, src: &str) -> (Vec<(usize, Where)>, Vec<Pragma>) {
    let mut tokens = Vec::new();
    let mut pragmas = Vec::new();
    let mut cursor = root.walk();
    loop {
        let node = cursor.node();
        let skip = node.kind() == <ts::Comment as type_sitter::Node>::KIND
            || node.kind() == <ts::ShebangComment as type_sitter::Node>::KIND
            || ts::EmptyStatement::try_from_raw(node).is_ok_and(is_virtual_semicolon);
        let leaf =
            node.kind() == <ts::String as type_sitter::Node>::KIND || node.child_count() == 0;
        if node.kind() == <ts::Comment as type_sitter::Node>::KIND
            && let Some(words) = pragma_words(&src[node.byte_range()], at(node))
        {
            tokens.push((node.start_byte(), at(node)));
            if let Ok(words) = &words {
                tokens.extend(
                    words
                        .iter()
                        .map(|(w, _)| (node.start_byte() + (w.x - at(node).x) as usize, *w)),
                );
            }
            pragmas.push(Pragma { start: node.start_byte(), words });
        }
        if !skip && leaf && node.end_byte() > node.start_byte() {
            tokens.push((node.start_byte(), at(node)));
        }
        if !skip && !leaf && cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return (tokens, pragmas);
            }
        }
    }
}

/// Words after `--#pragma` in the comment `text` at `w`, or `None` if the
/// comment is not a pragma.
fn pragma_words(text: &str, w: Where) -> Option<Result<Vec<(Where, String)>, Error>> {
    const PREFIX: &str = "--#pragma";
    let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let rest = text.strip_prefix(PREFIX)?;
    if rest.starts_with(is_word) {
        return None;
    }
    let mut words: Vec<(Where, String)> = Vec::new();
    let mut in_word = false;
    for (i, c) in rest.char_indices() {
        let x = w.x + (PREFIX.len() + i) as i64;
        if is_word(c) {
            match words.last_mut() {
                Some((_, word)) if in_word => word.push(c),
                _ => words.push((Where::new(w.y, x), c.to_string())),
            }
            in_word = true;
        } else if matches!(c, ' ' | '\t' | '\r' | '\x0b' | '\x0c') {
            in_word = false;
        } else {
            return Some(Err(Error::Syntax { line: w.y as usize, column: x as usize }));
        }
    }
    Some(Ok(words))
}

/// Statement of a pragma, which takes a name and a value.
fn pragma_node(pragma: &Pragma) -> Result<Node, Error> {
    let words = pragma.words.as_ref().map_err(Clone::clone)?;
    match &words[..] {
        [(w, key), (_, value)] => {
            Ok(Node::new(*w, Kind::Pragma { key: key.clone(), value: value.clone() }))
        },
        _ => {
            let w = words.first().map_or(Where::default(), |(w, _)| *w);
            Err(Error::Syntax { line: w.y as usize, column: w.x as usize })
        },
    }
}

/// Position of the first token of `node`.
fn at(node: TsNode) -> Where {
    let pos = node.start_position();
    Where::new(pos.row as i64 + 1, pos.column as i64 + 1)
}

/// Syntax error at `node`, for programs the grammar accepts but `tl` does not.
fn syntax(node: TsNode) -> Error {
    let pos = node.start_position();
    Error::Syntax { line: pos.row + 1, column: pos.column + 1 }
}

/// Whether `node` is the `;` the scanner inserts like `tl`, which has no token.
fn is_virtual_semicolon(node: ts::EmptyStatement) -> bool { node.child_count() == 0 }

/// Whether a number literal is what the lexer of `tl` calls an integer: no
/// fraction and no exponent.
fn is_integer(tk: &str) -> bool {
    match tk.strip_prefix("0x").or_else(|| tk.strip_prefix("0X")) {
        Some(hex) => hex.bytes().all(|b| b.is_ascii_hexdigit()),
        None => tk.bytes().all(|b| b.is_ascii_digit()),
    }
}

/// `e1.key`, with the `.` at `w`.
fn dot(w: Where, e1: Node, key: Node) -> Node {
    Node::new(w, Kind::Op { op: Operator::suffix("."), e1: e1.boxed(), e2: Some(key.boxed()) })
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

/// Named children of `node`, comments left out.
fn named_children(node: TsNode) -> Vec<TsNode> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).filter(|c| !c.is_extra()).collect()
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
