use std::fmt::Write as _;

use crate::{
    ast::{FunctionDef, Kind, ListKind, MacroexpDef, Node, TableKey, TokenKind},
    types::{TypeId, TypeKind, Types},
};

/// Text form of a tree and its types, matching what `tests/dump.lua` prints
/// for the tree of `tl.parse`.
pub fn dump(ast: &Node, types: &Types) -> String {
    let mut d = Dumper { types, out: String::new(), depth: 0 };
    d.node(ast);
    d.out
}

struct Dumper<'a> {
    types: &'a Types,
    out: String,
    depth: usize,
}

impl Dumper<'_> {
    fn line(&mut self, text: &str) {
        for _ in 0..self.depth {
            self.out.push_str("  ");
        }
        self.out.push_str(text);
        self.out.push('\n');
    }

    fn nested(&mut self, f: impl FnOnce(&mut Self)) {
        self.depth += 1;
        f(self);
        self.depth -= 1;
    }

    fn field_node(&mut self, name: &str, node: &Node) {
        self.line(&format!(".{name}"));
        self.nested(|d| d.node(node));
    }

    fn field_type(&mut self, name: &str, t: TypeId) {
        self.line(&format!(".{name}"));
        self.nested(|d| d.ty(t));
    }

    fn field_types(&mut self, name: &str, ts: &[TypeId]) {
        self.line(&format!(".{name}"));
        self.nested(|d| {
            for &t in ts {
                d.ty(t);
            }
        });
    }

    fn scalar(&mut self, name: &str, value: impl std::fmt::Display) {
        self.line(&format!(".{name} = {value}"));
    }

    fn flag(&mut self, name: &str, value: bool) {
        if value {
            self.scalar(name, "true");
        }
    }

    fn header(&mut self, kind: &str, node: &Node, tk: Option<&str>) {
        let mut text = format!("{kind} {}:{}", node.y, node.x);
        if let Some(tk) = tk {
            let _ = write!(text, " {}", quote(tk));
        }
        self.line(&text);
    }

    fn node(&mut self, node: &Node) { crate::stack::grow(|| self.node_inner(node)); }

    fn node_inner(&mut self, node: &Node) {
        match &node.kind {
            Kind::Statements(items) => {
                self.header("statements", node, None);
                self.nested(|d| items.iter().for_each(|n| d.node(n)));
            },
            Kind::LocalDeclaration { vars, decltuple, exps }
            | Kind::GlobalDeclaration { vars, decltuple, exps } => {
                let kind = match node.kind {
                    Kind::LocalDeclaration { .. } => "local_declaration",
                    _ => "global_declaration",
                };
                self.header(kind, node, None);
                self.nested(|d| {
                    d.field_node("vars", vars);
                    d.field_type("decltuple", *decltuple);
                    if let Some(exps) = exps {
                        d.field_node("exps", exps);
                    }
                });
            },
            Kind::Assignment { vars, exps } => {
                self.header("assignment", node, None);
                self.nested(|d| {
                    d.field_node("vars", vars);
                    d.field_node("exps", exps);
                });
            },
            Kind::LocalType { var, value } => {
                self.header("local_type", node, None);
                self.nested(|d| {
                    d.field_node("var", var);
                    d.field_node("value", value);
                });
            },
            Kind::GlobalType { var, value } => {
                self.header("global_type", node, None);
                self.nested(|d| {
                    d.field_node("var", var);
                    if let Some(value) = value {
                        d.field_node("value", value);
                    }
                });
            },
            Kind::If(blocks) => {
                self.header("if", node, None);
                self.nested(|d| {
                    d.line(".if_blocks");
                    d.nested(|d| blocks.iter().for_each(|b| d.node(b)));
                });
            },
            Kind::IfBlock { n, exp, body } => {
                self.header("if_block", node, None);
                self.nested(|d| {
                    d.scalar("if_block_n", n);
                    if let Some(exp) = exp {
                        d.field_node("exp", exp);
                    }
                    d.field_node("body", body);
                });
            },
            Kind::While { exp, body } => {
                self.header("while", node, None);
                self.nested(|d| {
                    d.field_node("exp", exp);
                    d.field_node("body", body);
                });
            },
            Kind::Repeat { body, exp } => {
                self.header("repeat", node, None);
                self.nested(|d| {
                    d.field_node("exp", exp);
                    d.field_node("body", body);
                });
            },
            Kind::Do { body } => {
                self.header("do", node, None);
                self.nested(|d| d.field_node("body", body));
            },
            Kind::ForIn { vars, exps, body } => {
                self.header("forin", node, None);
                self.nested(|d| {
                    d.field_node("vars", vars);
                    d.field_node("exps", exps);
                    d.field_node("body", body);
                });
            },
            Kind::ForNum { var, from, to, step, body } => {
                self.header("fornum", node, None);
                self.nested(|d| {
                    d.field_node("var", var);
                    d.field_node("from", from);
                    d.field_node("to", to);
                    if let Some(step) = step {
                        d.field_node("step", step);
                    }
                    d.field_node("body", body);
                });
            },
            Kind::Return { exps } => {
                self.header("return", node, None);
                self.nested(|d| d.field_node("exps", exps));
            },
            Kind::Break => self.header("break", node, None),
            Kind::Goto(label) => {
                self.header("goto", node, None);
                self.nested(|d| d.scalar("label", label));
            },
            Kind::Label(label) => {
                self.header("label", node, None);
                self.nested(|d| d.scalar("label", label));
            },
            Kind::LocalFunction { name, def } => {
                self.header("local_function", node, None);
                self.nested(|d| {
                    d.field_node("name", name);
                    d.function_def(def);
                });
            },
            Kind::GlobalFunction { name, def, implicit } => {
                self.header("global_function", node, None);
                self.nested(|d| {
                    d.field_node("name", name);
                    d.flag("implicit_global_function", *implicit);
                    d.function_def(def);
                });
            },
            Kind::RecordFunction { owner, name, is_method, def } => {
                self.header("record_function", node, None);
                self.nested(|d| {
                    d.field_node("fn_owner", owner);
                    d.field_node("name", name);
                    d.flag("is_method", *is_method);
                    d.function_def(def);
                });
            },
            Kind::Function(def) => {
                self.header("function", node, None);
                self.nested(|d| d.function_def(def));
            },
            Kind::LocalMacroexp { name, macrodef } => {
                self.header("local_macroexp", node, None);
                self.nested(|d| {
                    d.field_node("name", name);
                    d.field_node("macrodef", macrodef);
                });
            },
            Kind::Pragma { key, value } => {
                self.header("pragma", node, None);
                self.nested(|d| {
                    d.scalar("pkey", key);
                    d.scalar("pvalue", value);
                });
            },
            Kind::Macroexp(def) => {
                self.header("macroexp", node, None);
                self.nested(|d| d.macroexp_def(def));
            },
            Kind::List(kind, items) => {
                let kind = match kind {
                    ListKind::Expressions => "expression_list",
                    ListKind::Variables => "variable_list",
                    ListKind::Arguments => "argument_list",
                };
                self.header(kind, node, None);
                self.nested(|d| items.iter().for_each(|n| d.node(n)));
            },
            Kind::LiteralTable(items) => {
                self.header("literal_table", node, None);
                self.nested(|d| items.iter().for_each(|n| d.node(n)));
            },
            Kind::LiteralTableItem { key, value, itemtype } => {
                self.header("literal_table_item", node, None);
                self.nested(|d| {
                    match key {
                        TableKey::Implicit(n) => {
                            d.scalar("key_parsed", "implicit");
                            d.line(".key");
                            d.nested(|d| d.header("integer", node, Some(&n.to_string())));
                        },
                        TableKey::Short(name) => {
                            d.scalar("key_parsed", "short");
                            d.line(".key");
                            d.nested(|d| d.header("string", node, Some(&format!("\"{name}\""))));
                        },
                        TableKey::Long(key) => {
                            d.scalar("key_parsed", "long");
                            d.field_node("key", key);
                        },
                    }
                    d.field_node("value", value);
                    if let Some(itemtype) = itemtype {
                        d.field_type("itemtype", *itemtype);
                    }
                });
            },
            Kind::Paren(e1) => {
                self.header("paren", node, None);
                self.nested(|d| d.field_node("e1", e1));
            },
            Kind::Op { op, e1, e2 } => {
                self.header("op", node, None);
                self.nested(|d| {
                    d.scalar("op", format!("{} {}", op.op, op.arity));
                    d.field_node("e1", e1);
                    if let Some(e2) = e2 {
                        d.field_node("e2", e2);
                    }
                });
            },
            Kind::Cast { casttype, .. } => {
                self.header("cast", node, None);
                self.nested(|d| d.field_type("casttype", *casttype));
            },
            Kind::Newtype { newtype, .. } => {
                self.header("newtype", node, None);
                self.nested(|d| d.field_type("newtype", *newtype));
            },
            Kind::DeclVar { name, attribute } => {
                self.header("identifier", node, Some(name));
                if let Some(attribute) = attribute {
                    self.nested(|d| d.scalar("attribute", attribute));
                }
            },
            Kind::Argument { name, argtype, opt } => {
                self.header("argument", node, Some(name));
                self.nested(|d| {
                    d.flag("opt", *opt);
                    if let Some(argtype) = argtype {
                        d.field_type("argtype", *argtype);
                    }
                });
            },
            Kind::Token(kind, tk) => {
                let kind = match kind {
                    TokenKind::Identifier => "identifier",
                    TokenKind::Variable => "variable",
                    TokenKind::TypeIdentifier => "type_identifier",
                    TokenKind::String => "string",
                    TokenKind::Number => "number",
                    TokenKind::Integer => "integer",
                    TokenKind::Boolean => "boolean",
                    TokenKind::Nil => "nil",
                    TokenKind::Varargs => "...",
                };
                self.header(kind, node, Some(tk));
            },
        }
    }

    fn function_def(&mut self, def: &FunctionDef) {
        if !def.typeargs.is_empty() {
            self.field_types("typeargs", &def.typeargs);
        }
        self.field_node("args", &def.args);
        self.scalar("min_arity", def.min_arity);
        self.field_type("rets", def.rets);
        self.field_node("body", &def.body);
    }

    fn macroexp_def(&mut self, def: &MacroexpDef) {
        self.flag("is_method", def.is_method);
        if !def.typeargs.is_empty() {
            self.field_types("typeargs", &def.typeargs);
        }
        self.field_node("args", &def.args);
        self.scalar("min_arity", def.min_arity);
        self.field_type("rets", def.rets);
        self.field_node("exp", &def.exp);
    }

    fn ty(&mut self, id: TypeId) { crate::stack::grow(|| self.ty_inner(id)); }

    fn ty_inner(&mut self, id: TypeId) {
        let t = &self.types[id];
        let name = t.kind.typename();
        self.line(&format!("{name} {}:{}", t.w.y, t.w.x));
        self.nested(|d| match &t.kind {
            TypeKind::Typedecl(decl) => {
                d.flag("is_alias", decl.is_alias);
                d.flag("is_nested_alias", decl.is_nested_alias);
                d.field_type("def", decl.def);
            },
            TypeKind::Generic { typeargs, t, .. } => {
                d.field_types("typeargs", typeargs);
                d.field_type("t", *t);
            },
            TypeKind::Typearg { name, constraint } => {
                d.scalar("typearg", name);
                if let Some(constraint) = constraint {
                    d.field_type("constraint", *constraint);
                }
            },
            TypeKind::Function(f) => {
                d.flag("is_method", f.is_method);
                d.flag("maybe_method", f.maybe_method);
                d.scalar("min_arity", f.min_arity);
                d.field_type("args", f.args);
                d.field_type("rets", f.rets);
                if let Some(macroexp) = &f.macroexp {
                    d.field_node("macroexp", macroexp);
                }
            },
            TypeKind::Array { elements, .. } => d.field_type("elements", *elements),
            TypeKind::Map { keys, values } => {
                d.field_type("keys", *keys);
                d.field_type("values", *values);
            },
            TypeKind::Tupletable { types }
            | TypeKind::Union { types }
            | TypeKind::Poly { types } => {
                d.field_types("types", types);
            },
            TypeKind::Record(r) | TypeKind::Interface(r) => {
                if let Some(declname) = &r.declname {
                    d.scalar("declname", declname);
                }
                d.flag("is_userdata", r.is_userdata);
                if let Some(elements) = r.elements {
                    d.field_type("elements", elements);
                }
                if let Some(list) = &r.interface_list {
                    d.field_types("interface_list", list);
                }
                d.line(".fields");
                d.nested(|d| {
                    for (name, &t) in &r.fields {
                        d.field_type(name, t);
                    }
                });
                if let Some(meta) = &r.meta_fields {
                    d.line(".meta_fields");
                    d.nested(|d| {
                        for (name, &t) in meta {
                            d.field_type(name, t);
                        }
                    });
                }
            },
            TypeKind::SelfType { display_type: Some(display) } => {
                let declname = match &d.types[*display].kind {
                    TypeKind::Record(r) | TypeKind::Interface(r) => r.declname.clone(),
                    _ => None,
                };
                d.scalar("display_type", declname.unwrap_or_default());
            },
            TypeKind::Enum { declname, enumset } => {
                if let Some(declname) = declname {
                    d.scalar("declname", declname);
                }
                for value in enumset {
                    d.scalar("enum", quote(value));
                }
            },
            TypeKind::Nominal(n) => {
                d.scalar("names", n.names.join("."));
                if let Some(typevals) = &n.typevals {
                    d.field_types("typevals", typevals);
                }
            },
            TypeKind::Tuple { tuple, is_va } => {
                d.flag("is_va", *is_va);
                d.field_types("tuple", tuple);
            },
            _ => {},
        });
    }
}

/// `s` in double quotes, with backslashes, quotes and line breaks escaped.
fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}
