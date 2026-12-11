use super::{Attribute, Checker, DeclNode, Specialization, VarUse};
use crate::{
    Error,
    ast::{ExpectedContext, Kind, Node, TokenKind},
    lower::unquote,
    types::{TypeId, TypeKind, Where},
};

/// Position of an initializer, its totality when it is a table literal, and
/// the variable it names when it is one.
type ExpInfo = (Where, Option<(bool, Option<Vec<String>>)>, Option<String>);

/// Context named in errors about a declaration, like `context_name`.
fn context_name(kind: &Kind) -> Option<&'static str> {
    match kind {
        Kind::LocalDeclaration { .. } => Some("in local declaration"),
        Kind::GlobalDeclaration { .. } => Some("in global declaration"),
        Kind::Assignment { .. } => Some("in assignment"),
        Kind::LiteralTableItem { .. } => Some("in table item"),
        _ => None,
    }
}

fn is_funcall(node: &Node) -> bool {
    matches!(&node.kind, Kind::Op { op, .. } if op.op == "@funcall")
}

fn list_items(node: &Node) -> &[Node] {
    match &node.kind {
        Kind::List(_, items) => items,
        _ => &[],
    }
}

fn decl_var(node: &Node) -> (String, Option<Attribute>) {
    match &node.kind {
        Kind::DeclVar { name, attribute } => {
            (name.clone(), attribute.as_deref().and_then(Attribute::parse))
        },
        Kind::Token(_, tk) => (tk.clone(), None),
        _ => (String::new(), None),
    }
}

fn token_text(node: &Node) -> &str {
    match &node.kind {
        Kind::Token(_, tk) => tk,
        Kind::DeclVar { name, .. } => name,
        _ => "",
    }
}

impl Checker<'_> {
    /// Visits a node, like `recurse_node` with the `visit_node` callbacks of
    /// the checker, returning its type.
    pub fn visit(&mut self, node: &mut Node) -> Result<TypeId, Error> {
        crate::stack::grow(|| self.visit_inner(node))
    }

    fn visit_inner(&mut self, node: &mut Node) -> Result<TypeId, Error> {
        let w = node.w();
        match &mut node.kind {
            Kind::Statements(_) => self.visit_statements(node, true),
            Kind::Assignment { .. } => self.visit_assignment(node),
            Kind::If(_) => self.visit_if(node),
            Kind::While { .. } => self.visit_while(node),
            Kind::Repeat { .. } => self.visit_repeat(node),
            Kind::ForIn { .. } => self.visit_forin(node),
            Kind::Do { body } => {
                self.visit(body)?;
                Ok(self.none)
            },
            Kind::Break => Ok(self.none),
            Kind::LocalType { var, value } => {
                let name = token_text(var).to_string();
                let (resolved, aliasing) = self.get_typedecl(value)?;
                let id =
                    self.add_var(Some(DeclNode::var(var.w(), &name)), &name, resolved, None, None)?;
                if aliasing.is_some() {
                    self.vars[id.0].aliasing = aliasing;
                }
                self.visit_type_decl_value(value)?;
                self.dismiss_unresolved(&name)?;
                Ok(self.none)
            },
            Kind::GlobalType { var, value } => {
                let name = token_text(var).to_string();
                match value {
                    Some(value) => {
                        let (resolved, aliasing) = self.get_typedecl(value)?;
                        let added = self.add_global(
                            &DeclNode::var(var.w(), &name),
                            &name,
                            resolved,
                            None,
                            false,
                        )?;
                        if !matches!(self.types[resolved].kind, TypeKind::Invalid) {
                            if let Kind::Newtype { newtype, .. } = &mut value.kind {
                                *newtype = resolved;
                            }
                            if let Some(added) = added
                                && aliasing.is_some()
                            {
                                self.vars[added.0].aliasing = aliasing;
                            }
                            self.st[0].pending_global_types.shift_remove(&name);
                        }
                        self.visit_type_decl_value(value)?;
                    },
                    None => {
                        if !self.st[0].vars.contains_key(&name) {
                            self.st[0].pending_global_types.insert(name.clone());
                        }
                    },
                }
                self.dismiss_unresolved(&name)?;
                Ok(self.none)
            },
            Kind::LocalDeclaration { .. } | Kind::GlobalDeclaration { .. } => {
                self.visit_declaration(node)
            },
            Kind::Pragma { key, value } => {
                if key == "arity" {
                    match value.as_str() {
                        "on" => self.feat_arity = true,
                        "off" => self.feat_arity = false,
                        _ => {
                            let msg = format!("invalid value for pragma 'arity': {value}");
                            return Ok(self.invalid_at(w, &msg, &[]));
                        },
                    }
                    Ok(self.none)
                } else {
                    let msg = format!("invalid pragma: {key}");
                    Ok(self.invalid_at(w, &msg, &[]))
                }
            },
            Kind::List(kind, items) => {
                let kind = *kind;
                let mut children = Vec::new();
                for item in items.iter_mut() {
                    children.push(self.visit(item)?);
                }
                let tuple = self.flat_tuple(w, &children);
                let _ = kind;
                let flat = self.tuple_items(tuple);
                for (i, t) in flat.into_iter().enumerate() {
                    let is_require = items.get(i).is_some_and(is_require_call);
                    if let Err(err) = self.ensure_not_abstract_from(t, is_require)
                        && let Some(item) = items.get(i)
                    {
                        let iw = item.w();
                        self.error(iw, &err, &[]);
                    }
                }
                Ok(tuple)
            },
            Kind::DeclVar { .. } | Kind::Token(TokenKind::Identifier, _) => Ok(self.none),
            Kind::Token(TokenKind::Variable | TokenKind::Varargs, tk) => {
                let tk = tk.clone();
                self.visit_variable(w, &tk)
            },
            Kind::Token(TokenKind::String, tk) => {
                let literal = unquote(tk).to_string();
                node.info.known = Some(crate::ast::Fact::Truthy);
                let t = self.types.add(w, TypeKind::String { literal: Some(literal.clone()) });
                if let Some(expected) = node.info.expected {
                    let rexp = self.structural(expected)?;
                    if let TypeKind::Enum { enumset, .. } = &self.types[rexp].kind
                        && enumset.contains(&literal)
                    {
                        return Ok(expected);
                    }
                }
                Ok(t)
            },
            Kind::Token(TokenKind::Number, _) => {
                node.info.known = Some(crate::ast::Fact::Truthy);
                Ok(self.types.add(w, TypeKind::Number))
            },
            Kind::Token(TokenKind::Integer, _) => {
                node.info.known = Some(crate::ast::Fact::Truthy);
                Ok(self.types.add(w, TypeKind::Integer))
            },
            Kind::Token(TokenKind::Boolean, tk) => {
                if tk == "true" {
                    node.info.known = Some(crate::ast::Fact::Truthy);
                }
                Ok(self.types.add(w, TypeKind::Boolean))
            },
            Kind::Token(TokenKind::Nil, _) => Ok(self.types.add(w, TypeKind::Nil)),
            Kind::Newtype { newtype, .. } => {
                let newtype = *newtype;
                self.visit_type(newtype)?;
                Ok(newtype)
            },
            Kind::Paren(e1) => {
                e1.info.expected = node.info.expected;
                let t = self.visit(e1)?;
                node.info.known = e1.info.known.clone();
                Ok(self.resolve_tuple(t))
            },
            Kind::Op { .. } => self.visit_op(node),
            Kind::LiteralTable(_) => self.visit_table(node),
            Kind::LocalMacroexp { .. } => self.visit_local_macroexp(node),
            Kind::Macroexp(_) => self.visit_macroexp(node),
            Kind::LocalFunction { .. } => self.visit_local_function(node),
            Kind::GlobalFunction { .. } => self.visit_global_function(node),
            Kind::RecordFunction { .. } => self.visit_record_function(node),
            Kind::Function(_) => self.visit_function(node),
            Kind::Argument { .. } => self.visit_argument(node),
            Kind::Return { .. } => self.visit_return(node),
            Kind::ForNum { .. } => self.visit_fornum(node),
            Kind::Label(_) => self.visit_label(node),
            Kind::Goto(_) => self.visit_goto(node),
            Kind::Token(TokenKind::TypeIdentifier, tk) => {
                let tk = tk.clone();
                match self.find_var_type(&tk, VarUse::Use) {
                    Some((Some(t), _)) => Ok(t),
                    _ => {
                        let msg = format!("unknown variable: {tk}");
                        Ok(self.invalid_at(w, &msg, &[]))
                    },
                }
            },
            _ => self.unsupported(node_kind_name(&node.kind), w),
        }
    }

    fn visit_type_decl_value(&mut self, value: &mut Node) -> Result<(), Error> {
        match &value.kind {
            Kind::Newtype { newtype, .. } => {
                let t = *newtype;
                self.visit_type(t)?;
                Ok(())
            },
            _ => {
                self.visit(value)?;
                Ok(())
            },
        }
    }

    pub fn fail_unresolved_nominals(&mut self) {
        let pending: Vec<(String, Vec<TypeId>)> =
            self.st[1].pending_nominals.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        for (name, ts) in pending {
            if self.st[0].pending_global_types.contains(&name) {
                continue;
            }
            for t in ts {
                let tw = self.types[t].w;
                self.error(tw, "unknown type %s", &[t]);
            }
        }
    }

    fn visit_variable(&mut self, w: Where, tk: &str) -> Result<TypeId, Error> {
        if tk == "..." {
            let sentinel = self.find_var_type("@is_va", VarUse::Use).and_then(|(t, _)| t);
            if sentinel.is_none_or(|t| matches!(self.types[t].kind, TypeKind::Nil)) {
                return Ok(self.invalid_at(w, "cannot use '...' outside a vararg function", &[]));
            }
        }
        if tk == "_G" {
            return self.unsupported("_G", w);
        }
        let Some((Some(t), _)) = self.find_var_type(tk, VarUse::Use) else {
            let msg = format!("unknown variable: {tk}");
            return Ok(self.invalid_at(w, &msg, &[]));
        };
        if matches!(self.types[t].kind, TypeKind::Typedecl(_)) {
            return Ok(self.typedecl_to_nominal(w, tk, t, Some(t)));
        }
        Ok(t)
    }

    /// `local` and `global` declarations.
    fn visit_declaration(&mut self, node: &mut Node) -> Result<TypeId, Error> {
        let w = node.w();
        let is_local = matches!(node.kind, Kind::LocalDeclaration { .. });
        let context = context_name(&node.kind);
        let (Kind::LocalDeclaration { vars, decltuple, exps }
        | Kind::GlobalDeclaration { vars, decltuple, exps }) = &mut node.kind
        else {
            return Ok(self.none);
        };
        let decltuple = *decltuple;
        self.visit(vars)?;
        self.visit_type(decltuple)?;

        let var_nodes: Vec<(Where, String, Option<Attribute>)> = list_items(vars)
            .iter()
            .map(|v| {
                let (name, attr) = decl_var(v);
                (v.w(), name, attr)
            })
            .collect();
        let decls = self.tuple_items(decltuple);
        if let Some(exps) = exps.as_deref_mut()
            && let Kind::List(_, items) = &mut exps.kind
        {
            let nexps = items.len();
            for (i, exp) in items.iter_mut().enumerate() {
                let Some(&decl) = decls.get(i) else { continue };
                let mut typ = decl;
                if i + 1 == nexps && decls.len() > nexps && is_funcall(exp) {
                    let rest = decls[i..].to_vec();
                    typ = self.types.add(w, TypeKind::Tuple { tuple: rest, is_va: false });
                }
                exp.info.expected = Some(typ);
                exp.info.expected_context = Some(ExpectedContext {
                    kind: context.unwrap_or(""),
                    name: var_nodes.get(i).map(|v| v.1.clone()).unwrap_or_default(),
                });
            }
        }
        if decls.len() > var_nodes.len() {
            let tw = self.types[decls[var_nodes.len()]].w;
            self.error(tw, "number of types exceeds number of variables", &[]);
        }
        let valtuple = match exps.as_deref_mut() {
            Some(e) => Some(self.visit(e)?),
            None => None,
        };
        let exp_info: Vec<ExpInfo> = exps
            .as_deref()
            .map(|e| {
                list_items(e)
                    .iter()
                    .map(|x| {
                        let var = match &x.kind {
                            Kind::Token(TokenKind::Variable, tk) => Some(tk.clone()),
                            _ => None,
                        };
                        let table = matches!(x.kind, Kind::LiteralTable(_))
                            .then(|| (x.info.is_total, x.info.missing.clone()));
                        (x.w(), table, var)
                    })
                    .collect()
            })
            .unwrap_or_default();
        let exps_w = exps.as_deref().map(Node::w);
        let not_closable: Vec<bool> = exps
            .as_deref()
            .map(|e| {
                list_items(e)
                    .iter()
                    .map(|x| {
                        matches!(
                            x.kind,
                            Kind::Token(
                                TokenKind::String
                                    | TokenKind::Number
                                    | TokenKind::Integer
                                    | TokenKind::Boolean,
                                _
                            ) | Kind::LiteralTable(_)
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        let infertypes = self.get_assignment_values(w, valtuple, var_nodes.len());
        let infer = self.tuple_items(infertypes);

        let mut encountered_close = false;
        for (i, (vw, name, attribute)) in var_nodes.iter().enumerate() {
            if is_local && *attribute == Some(Attribute::Close) {
                if self.gen_target == crate::Target::Lua54 {
                    if encountered_close {
                        self.error(*vw, "only one <close> per declaration is allowed", &[]);
                    } else {
                        encountered_close = true;
                    }
                } else {
                    let msg = format!(
                        "<close> attribute is only valid for Lua 5.4 (current target is {})",
                        self.gen_target
                    );
                    self.error(*vw, &msg, &[]);
                }
            }
            let (ok, t, is_inferred) = self.determine_declaration_type(
                *vw,
                name,
                *attribute,
                decltuple,
                &infer,
                i,
                exp_info.get(i).map(|e| e.0),
                exps_w.is_some(),
                context,
                exp_info.get(i).map(|e| e.1.clone()),
                w,
                !is_local,
            )?;
            if !is_local {
                if *attribute == Some(Attribute::Close) {
                    self.error(*vw, "globals may not be <close>", &[]);
                }
                self.add_global(&DeclNode::var(*vw, name), name, t, *attribute, is_inferred)?;
                if self.elided.contains(vw) {
                    self.warning("hint", w, "hint: consider using 'global type' instead".into());
                }
                self.dismiss_unresolved(name)?;
                continue;
            }
            if *attribute == Some(Attribute::Close) {
                let closable = match &self.types[t].kind {
                    TypeKind::Invalid => false,
                    TypeKind::Nil => true,
                    _ => {
                        let r = match &self.types[t].kind {
                            TypeKind::Nominal(n) => n.resolved.unwrap_or(t),
                            _ => t,
                        };
                        self.types[r].kind.record_like().is_some_and(|r| {
                            r.meta_fields.as_ref().is_some_and(|m| m.contains_key("__close"))
                        })
                    },
                };
                if !closable {
                    let msg = format!("to-be-closed variable {name} has a non-closable type %s");
                    self.error(*vw, &msg, &[t]);
                } else if not_closable.get(i).copied().unwrap_or(false) {
                    let msg = format!("to-be-closed variable {name} assigned a non-closable value");
                    self.error(*vw, &msg, &[]);
                }
            }
            let localizing = exp_info.get(i).is_some_and(|e| e.2.as_deref() == Some(name));
            self.add_var(
                Some(DeclNode::var(*vw, name)),
                name,
                t,
                *attribute,
                localizing.then_some(Specialization::Localizing),
            )?;
            if self.elided.contains(vw) {
                self.warning("hint", w, "hint: consider using 'local type' instead".into());
            }
            if ok && let Some(&infertype) = infer.get(i) {
                let ew = exp_info.get(i).map(|e| e.0).or(exps_w).unwrap_or(w);
                let rt = self.structural(t)?;
                let is_enum = matches!(self.types[rt].kind, TypeKind::Enum { .. });
                let is_nominal = matches!(self.types[t].kind, TypeKind::Nominal(_));
                let is_union = matches!(self.types[rt].kind, TypeKind::Union { .. });
                if !is_enum && (!is_nominal || is_union) && !self.same_type(t, infertype)?.0 {
                    let t = self.infer_at(ew, infertype)?;
                    self.add_var(
                        Some(DeclNode::var(ew, name)),
                        name,
                        t,
                        Some(Attribute::Const),
                        Some(Specialization::NarrowedDeclaration),
                    )?;
                }
            }
            self.dismiss_unresolved(name)?;
        }
        Ok(self.none)
    }

    /// Type of the `i`th declared variable, like
    /// `TypeChecker:determine_declaration_type`.
    #[allow(clippy::too_many_arguments)]
    fn determine_declaration_type(
        &mut self,
        vw: Where,
        name: &str,
        attribute: Option<Attribute>,
        decltuple: TypeId,
        infer: &[TypeId],
        i: usize,
        exp_w: Option<Where>,
        has_exps: bool,
        context: Option<&str>,
        valnode: Option<Option<(bool, Option<Vec<String>>)>>,
        decl_w: Where,
        is_global: bool,
    ) -> Result<(bool, TypeId, bool), Error> {
        let mut ok = true;
        let mut infertype = infer.get(i).copied();
        let mut decltype = self.tuple_items(decltuple).get(i).copied();
        if let Some(d) = decltype {
            let rd = self.structural(d)?;
            if matches!(self.types[rd].kind, TypeKind::Invalid) {
                decltype = Some(rd);
            }
            if let (Some(inf), Some(d)) = (infertype, decltype) {
                let at = exp_w.unwrap_or(vw);
                ok = self.assert_is_a(at, inf, d, context, Some(name))?;
            }
        } else if let Some(inf) = infertype {
            if matches!(self.types[inf].kind, TypeKind::UnresolvableTypearg { .. }) {
                ok = false;
                infertype = Some(self.invalid_at(
                    vw,
                    "cannot infer declaration type; an explicit type annotation is necessary",
                    &[],
                ));
            } else {
                infertype = Some(self.ensure_not_method(inf));
            }
        }
        if attribute == Some(Attribute::Total) {
            let rd = match decltype {
                Some(d) => Some(self.structural(d)?),
                None => None,
            };
            let map_or_record = |c: &Self, t: TypeId| {
                matches!(c.types[t].kind, TypeKind::Map { .. } | TypeKind::Record(_))
            };
            if let Some(rd) = rd.filter(|&rd| !map_or_record(self, rd)) {
                let _ = rd;
                self.error(vw, "attribute <total> only applies to maps and records", &[]);
                ok = false;
            } else if infertype.is_none() {
                self.error(
                    vw,
                    "variable declared <total> does not declare an initialization value",
                    &[],
                );
                ok = false;
            } else if let Some(Some((is_total, missing))) = valnode {
                if !is_total {
                    let missing = match missing {
                        Some(m) => format!(" (missing: {})", m.join(", ")),
                        None => String::new(),
                    };
                    let ri = self.structural(infertype.unwrap_or(self.none))?;
                    match self.types[ri].kind {
                        TypeKind::Map { .. } => {
                            let msg = format!(
                                "map variable declared <total> does not declare values for all possible keys{missing}"
                            );
                            self.error(vw, &msg, &[]);
                            ok = false;
                        },
                        TypeKind::Record(_) => {
                            let msg = format!(
                                "record variable declared <total> does not declare values for all fields{missing}"
                            );
                            self.error(vw, &msg, &[]);
                            ok = false;
                        },
                        _ => {},
                    }
                }
            } else {
                self.error(vw, "attribute <total> only applies to literal tables", &[]);
                ok = false;
            }
        }
        let t = match decltype.or(infertype) {
            None => {
                let msg = if has_exps {
                    format!(
                        "assignment in declaration did not produce an initial value for variable '{name}'"
                    )
                } else {
                    format!("variable '{name}' has no type or initial value")
                };
                self.invalid_at(vw, &msg, &[])
            },
            Some(t) => {
                match &mut self.types[t].kind {
                    TypeKind::Emptytable { declared_at, declared_global, assigned_to, .. } => {
                        *declared_at = Some(decl_w);
                        *declared_global = is_global;
                        *assigned_to = Some(name.to_string());
                    },
                    TypeKind::Array { inferred_len, .. } => *inferred_len = None,
                    TypeKind::Nominal(_) => {
                        self.resolve_nominal(t)?;
                        if let TypeKind::Nominal(n) = &self.types[t].kind
                            && let Some(r) = n.resolved
                            && let TypeKind::Typedecl(decl) = &self.types[r].kind
                        {
                            let def = decl.def;
                            if let TypeKind::Nominal(n) = &mut self.types[t].kind {
                                n.resolved = Some(def);
                            }
                        }
                    },
                    _ => {},
                }
                t
            },
        };
        Ok((ok, t, infertype.is_some()))
    }

    /// Like `ensure_not_method`.
    pub fn ensure_not_method(&mut self, t: TypeId) -> TypeId {
        match self.types[t].kind.clone() {
            TypeKind::Generic { t: inner, .. } => {
                let tt = self.ensure_not_method(inner);
                if tt != inner {
                    let gg = self.types.copy(t);
                    if let TypeKind::Generic { t, .. } = &mut self.types[gg].kind {
                        *t = tt;
                    }
                    return gg;
                }
                t
            },
            TypeKind::Function(f) if f.is_method => {
                let copy = self.types.copy(t);
                if let TypeKind::Function(f) = &mut self.types[copy].kind {
                    f.is_method = false;
                }
                copy
            },
            _ => t,
        }
    }

    /// Like `TypeChecker:assert_is_a`.
    pub fn assert_is_a(
        &mut self,
        w: Where,
        t1: TypeId,
        t2: TypeId,
        context: Option<&str>,
        name: Option<&str>,
    ) -> Result<bool, Error> {
        let mut prefix = String::new();
        if let Some(c) = context {
            prefix.push_str(c);
            prefix.push_str(": ");
        }
        if let Some(n) = name {
            prefix.push_str(n);
            prefix.push_str(": ");
        }
        self.assert_is_a_prefixed(w, t1, t2, &prefix)
    }

    /// [`Checker::assert_is_a`] with the context prefix of messages given.
    pub fn assert_is_a_prefixed(
        &mut self,
        w: Where,
        t1: TypeId,
        t2: TypeId,
        prefix: &str,
    ) -> Result<bool, Error> {
        let t1 = self.resolve_tuple(t1);
        let t2 = self.resolve_tuple(t2);
        if matches!(self.types[t2].kind, TypeKind::Emptytable { .. }) {
            let lw = self.types.localize(w);
            self.types[t2].w = lw;
        }
        let (ok, errs) = self.is_a(t1, t2)?;
        if !ok {
            self.add_prefixing(Some(w), errs, prefix);
        }
        Ok(ok)
    }

    /// First type of a tuple, like `resolve_tuple`.
    pub fn resolve_tuple(&mut self, t: TypeId) -> TypeId {
        match &self.types[t].kind {
            TypeKind::Tuple { tuple, .. } => match tuple.first() {
                Some(&f) => f,
                None => {
                    let w = self.types[t].w;
                    self.types.add(w, TypeKind::Nil)
                },
            },
            _ => t,
        }
    }

    /// Tuple of the values of a list, the last one expanded, like
    /// `flat_tuple`.
    pub fn flat_tuple(&mut self, w: Where, vt: &[TypeId]) -> TypeId {
        let mut out = Vec::new();
        let mut is_va = false;
        if let Some((&last, rest)) = vt.split_last() {
            for &t in rest {
                out.push(self.resolve_tuple(t));
            }
            match &self.types[last].kind {
                TypeKind::Tuple { tuple, is_va: va } => {
                    out.extend(tuple.iter().copied());
                    is_va = *va;
                },
                _ => out.push(last),
            }
        }
        self.types.add(w, TypeKind::Tuple { tuple: out, is_va })
    }

    /// Like `get_assignment_values`.
    pub fn get_assignment_values(
        &mut self,
        w: Where,
        vals: Option<TypeId>,
        wanted: usize,
    ) -> TypeId {
        let Some(vals) = vals else {
            return self.types.add(w, TypeKind::Tuple { tuple: Vec::new(), is_va: false });
        };
        if let TypeKind::Tuple { tuple, is_va: true } = &self.types[vals].kind
            && !tuple.is_empty()
            && tuple.len() < wanted
        {
            let mut out = tuple.clone();
            let last = out[out.len() - 1];
            out.resize(wanted, last);
            return self.types.add(w, TypeKind::Tuple { tuple: out, is_va: false });
        }
        vals
    }

    /// Declaration named by the value of a type declaration, and the
    /// variable an alias refers to, like `TypeChecker:get_typedecl`.
    fn get_typedecl(&mut self, value: &Node) -> Result<(TypeId, Option<super::VarId>), Error> {
        let (resolved, aliasing) = self.recurse_type_declaration(value)?;
        if let Kind::Newtype { newtype: nt, .. } = &value.kind
            && let TypeKind::Typedecl(decl) = &self.types[*nt].kind
            && decl.is_alias
            && let TypeKind::Typedecl(rdecl) = &self.types[resolved].kind
            && let TypeKind::Generic { typeargs, .. } = &self.types[rdecl.def].kind
        {
            let typeargs = typeargs.clone();
            let ntdef = decl.def;
            if let TypeKind::Generic { typeargs: t, .. } = &mut self.types[ntdef].kind {
                *t = typeargs;
            }
        }
        Ok((resolved, aliasing))
    }

    fn recurse_type_declaration(
        &mut self,
        n: &Node,
    ) -> Result<(TypeId, Option<super::VarId>), Error> {
        match &n.kind {
            Kind::Op { op, e1, e2: Some(e2) } if op.op == "." => {
                let (ty, _) = self.recurse_type_declaration(e1)?;
                let TypeKind::Typedecl(decl) = &self.types[ty].kind else { return Ok((ty, None)) };
                let Some(r) = self.types[decl.def]
                    .kind
                    .record_like()
                    .filter(|_| matches!(self.types[decl.def].kind, TypeKind::Record(_)))
                else {
                    return Ok((self.invalid_at(e1.w(), "type is not a record", &[]), None));
                };
                let key = token_text(e2);
                if let Some(&t) = r.fields.get(key)
                    && matches!(self.types[t].kind, TypeKind::Typedecl(_))
                {
                    return Ok((t, None));
                }
                let msg = format!("nested type '{key}' not found in record");
                Ok((self.invalid_at(e2.w(), &msg, &[]), None))
            },
            Kind::Op { op, e1, e2: Some(e2) }
                if op.op == "@funcall"
                    && matches!(&e1.kind, Kind::Token(TokenKind::Variable, tk) if tk == "require") =>
            {
                let w = n.w();
                let name = list_items(e2).first().and_then(|a| match &a.kind {
                    Kind::Token(TokenKind::String, tk) => Some(unquote(tk).to_string()),
                    _ => None,
                });
                self.find_var_type("require", VarUse::Use);
                let t = self.require_call(w, name, 1)?;
                let ty = self.resolve_tuple(t);
                let TypeKind::Typedecl(decl) = &self.types[ty].kind else {
                    return Ok((
                        self.invalid_at(e1.w(), "'require' did not return a type, got %s", &[ty]),
                        None,
                    ));
                };
                if decl.is_alias {
                    return Ok((self.resolve_typealias(ty)?, None));
                }
                Ok((ty, None))
            },
            Kind::Op { .. } => self.unsupported("type require", n.w()),
            Kind::Newtype { newtype, .. } => {
                let newtype = *newtype;
                let TypeKind::Typedecl(decl) = &self.types[newtype].kind else {
                    return Ok((newtype, None));
                };
                if !decl.is_alias {
                    return Ok((newtype, None));
                }
                let def = decl.def;
                let resolved = self.resolve_typealias(newtype)?;
                let nom = match &self.types[def].kind {
                    TypeKind::Generic { t, .. } => *t,
                    _ => def,
                };
                let aliasing = match &self.types[nom].kind {
                    TypeKind::Nominal(n) => {
                        let first = n.names[0].clone();
                        self.find_var(&first, VarUse::UseType).map(|(v, _)| v)
                    },
                    _ => None,
                };
                Ok((resolved, aliasing))
            },
            _ => self.unsupported("type declaration value", n.w()),
        }
    }

    /// The type of field `key` when it is the same in every member of a
    /// union, like `same_in_all_union_entries` with `match_record_key`.
    fn same_key_in_all_union_entries(
        &mut self,
        types: &[TypeId],
        rw: Where,
        rec_name: Option<&str>,
        key: &str,
    ) -> Result<Option<TypeId>, Error> {
        let Some((&first, rest)) = types.split_first() else { return Ok(None) };
        let Ok(t1) = self.match_record_key(first, rw, rec_name, key)? else { return Ok(None) };
        for &t in rest {
            let Ok(t2) = self.match_record_key(t, rw, rec_name, key)? else { return Ok(None) };
            if !self.same_type(t1, t2)?.0 {
                return Ok(None);
            }
        }
        Ok(Some(t1))
    }

    /// Type of field `key` of `t`, or the error message with `%s` for the
    /// type, like `TypeChecker:match_record_key`.
    pub fn match_record_key(
        &mut self,
        t: TypeId,
        rw: Where,
        rec_name: Option<&str>,
        key: &str,
    ) -> Result<Result<TypeId, String>, Error> {
        let mut t = self.structural(t)?;
        match &self.types[t].kind {
            TypeKind::SelfType { .. } => t = self.type_of_self(rw),
            TypeKind::String { .. } | TypeKind::Enum { .. } => {
                match self.modules.get("string") {
                    Some(&s) => t = s,
                    None => return self.unsupported("string methods", rw),
                }
                self.needs_compat.insert("string".into());
            },
            _ => {},
        }
        if let TypeKind::Typedecl(decl) = &self.types[t].kind {
            if decl.is_nested_alias {
                return Ok(Err("cannot use a nested type alias as a concrete value".into()));
            }
            let def = decl.def;
            t = if matches!(self.types[def].kind, TypeKind::Nominal(_)) {
                self.resolve_nominal(def)?
            } else {
                def
            };
        }
        if matches!(self.types[t].kind, TypeKind::Generic { .. }) {
            match self.apply_generic(rw, t, None)? {
                Some(a) => t = a,
                None => return self.unsupported("failed generic application", rw),
            }
        }
        match &self.types[t].kind {
            TypeKind::Union { types } => {
                let types = types.clone();
                if let Some(t) = self.same_key_in_all_union_entries(&types, rw, rec_name, key)? {
                    return Ok(Ok(t));
                }
            },
            TypeKind::Typevar { constraint: Some(c), .. }
            | TypeKind::Typearg { constraint: Some(c), .. } => {
                let c = *c;
                if let Ok(ty) = self.match_record_key(c, rw, rec_name, key)? {
                    return Ok(Ok(ty));
                }
            },
            _ => {},
        }
        let keyg = key.replace('%', "%%");
        match &self.types[t].kind {
            TypeKind::Record(r) | TypeKind::Interface(r) => {
                if let Some(&f) = r.fields.get(key) {
                    return Ok(Ok(f));
                }
                let has_index = r.meta_fields.as_ref().is_some_and(|m| m.contains_key("__index"));
                if has_index {
                    let str_t = self.types.add(rw, TypeKind::string());
                    if let Some((mt, _)) = self.check_metamethod(
                        rw,
                        [None, None],
                        "__index",
                        t,
                        Some(str_t),
                        t,
                        Some(str_t),
                        false,
                    )? {
                        return Ok(Ok(mt));
                    }
                }
                let is_interface = matches!(self.types[t].kind, TypeKind::Interface(_));
                Ok(Err(match rec_name {
                    Some(name) if is_interface => {
                        format!("invalid key '{keyg}' in '{name}' of interface type %s")
                    },
                    Some(name) => format!("invalid key '{keyg}' in record '{name}' of type %s"),
                    None => format!("invalid key '{keyg}' in type %s"),
                }))
            },
            TypeKind::Emptytable { .. }
            | TypeKind::Unknown
            | TypeKind::UnresolvedEmptytableValue { .. } => {
                Ok(Err("cannot index a value of unknown type".into()))
            },
            _ => Ok(Err(match rec_name {
                Some(name) => format!("cannot index key '{keyg}' in variable '{name}' of type %s"),
                None => format!("cannot index key '{keyg}' in type %s"),
            })),
        }
    }
}

fn node_kind_name(kind: &Kind) -> &'static str {
    match kind {
        Kind::Assignment { .. } => "assignment",
        Kind::If(_) => "if",
        Kind::While { .. } => "while",
        Kind::Repeat { .. } => "repeat",
        Kind::ForIn { .. } => "forin",
        Kind::ForNum { .. } => "fornum",
        Kind::Return { .. } => "return",
        Kind::Goto(_) => "goto",
        Kind::Label(_) => "label",
        Kind::LocalFunction { .. } => "local_function",
        Kind::GlobalFunction { .. } => "global_function",
        Kind::RecordFunction { .. } => "record_function",
        Kind::Function(_) => "function",
        Kind::LocalMacroexp { .. } => "local_macroexp",
        Kind::Macroexp(_) => "macroexp",
        Kind::LiteralTable(_) => "literal_table",
        Kind::LiteralTableItem { .. } => "literal_table_item",
        Kind::Argument { .. } => "argument",
        Kind::Token(TokenKind::TypeIdentifier, _) => "type_identifier",
        _ => "node",
    }
}

/// Whether `n` is `require("name")`, maybe indexed, like
/// `node_is_require_call`.
fn is_require_call(n: &Node) -> bool {
    let Kind::Op { op, e1, e2: Some(e2) } = &n.kind else { return false };
    if op.op == "." {
        return is_require_call(e1);
    }
    matches!(&e1.kind, Kind::Token(TokenKind::Variable, tk) if tk == "require")
        && matches!(&e2.kind, Kind::List(_, items)
            if items.len() == 1 && matches!(items[0].kind, Kind::Token(TokenKind::String, _)))
}
