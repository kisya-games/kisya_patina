use super::{
    Checker,
    calls::CallSite,
    facts::{facts_and, facts_not, facts_or},
    specials::ArgNode,
    table::is_lua_table_type,
};
use crate::{
    Error,
    ast::{Fact, Kind, Node, Operator, TokenKind},
    lower::unquote,
    types::{TypeId, TypeKind, Where},
};

/// What `type_check_index` reads of the indexed and the key nodes.
struct IndexNodes {
    aw: Where,
    a_var: Option<String>,
    bw: Where,
    b_constnum: Option<f64>,
}

fn token_text(node: &Node) -> String {
    match &node.kind {
        Kind::Token(_, tk) => tk.clone(),
        _ => String::new(),
    }
}

fn var_name(node: &Node) -> Option<String> {
    match &node.kind {
        Kind::Token(TokenKind::Variable, tk) => Some(tk.clone()),
        _ => None,
    }
}

/// Value of a number literal, like `tonumber`.
fn constnum(node: &Node) -> Option<f64> {
    let Kind::Token(TokenKind::Integer | TokenKind::Number, tk) = &node.kind else { return None };
    if let Some(hex) = tk.strip_prefix("0x").or_else(|| tk.strip_prefix("0X")) {
        return u64::from_str_radix(hex, 16).ok().map(|n| n as f64);
    }
    tk.parse().ok()
}

impl Checker<'_> {
    /// Operators, like the `op` callbacks of `visit_node`, applying the
    /// macroexp of the call or metamethod, like `visit_node.after`.
    pub fn visit_op(&mut self, node: &mut Node) -> Result<TypeId, Error> {
        self.last_expansion = None;
        let t = self.visit_op_inner(node)?;
        if let Some((w, m, is_method)) = self.last_expansion.take()
            && w == node.w()
            && let Kind::Op { op, e1, e2 } = &node.kind
        {
            let mut args = Vec::new();
            if op.op == "@funcall" {
                if is_method {
                    args.push(match &e1.kind {
                        Kind::Op { e1: obj, .. } => (**obj).clone(),
                        _ => (**e1).clone(),
                    });
                }
                if let Some(Kind::List(_, items)) = e2.as_deref().map(|e| &e.kind) {
                    args.extend(items.iter().cloned());
                }
            } else {
                let mut operands = vec![(**e1).clone()];
                if let Some(e2) = e2.as_deref()
                    && op.op != "is"
                    && op.arity == 2
                {
                    operands.push(e2.clone());
                }
                if matches!(op.op, ">" | ">=") {
                    operands.reverse();
                }
                if is_method {
                    args.push((**e1).clone());
                }
                args.extend(operands);
            }
            if let Some(expanded) = super::macroexp::expand(w, &args, &m) {
                let known = node.info.known.take();
                *node = expanded;
                node.info.known = known;
            }
        }
        Ok(t)
    }

    fn visit_op_inner(&mut self, node: &mut Node) -> Result<TypeId, Error> {
        let w = node.w();
        let expected = node.info.expected;
        let Node { kind, info, .. } = node;
        let Kind::Op { op, e1, e2 } = kind else { return Ok(self.none) };
        let op = *op;
        self.begin_scope();
        if let Some(expected) = expected {
            match op.op {
                "and" => {
                    if let Some(e2) = e2.as_deref_mut() {
                        e2.info.expected = Some(expected);
                    }
                },
                "or" => {
                    e1.info.expected = Some(expected);
                    if let Some(e2) = e2.as_deref_mut()
                        && !matches!(&e2.kind, Kind::LiteralTable(items) if items.is_empty())
                    {
                        e2.info.expected = Some(expected);
                    }
                },
                _ => {},
            }
        }
        if op.op == "not" {
            e1.info.expected = Some(self.types.add(w, TypeKind::BooleanContext));
        }
        let ga = self.visit(e1)?;
        let gb = match e2.as_deref_mut() {
            Some(e2) => {
                match op.op {
                    "@funcall" => self.funcall_before_args(ga, e1, e2, expected)?,
                    "@index" => {
                        if let TypeKind::Map { keys, .. } = self.types[ga].kind {
                            e2.info.expected = Some(keys);
                        }
                    },
                    "and" => self.apply_facts(w, e1.info.known.as_ref())?,
                    "or" => {
                        let not = facts_not(w, e1.info.known.clone());
                        self.apply_facts(w, not.as_ref())?;
                        if let Some(f) = self.or_is_pattern(w, e1) {
                            let not = facts_not(w, Some(f));
                            self.apply_facts(w, not.as_ref())?;
                        }
                    },
                    _ => {},
                }
                match &e2.kind {
                    Kind::Cast { casttype, .. } => {
                        let c = *casttype;
                        Some(self.visit_type(c)?)
                    },
                    _ => Some(self.visit(e2)?),
                }
            },
            None => None,
        };
        self.end_scope()?;
        let ua = self.resolve_tuple(ga);
        let mut ra = self.structural(ua)?;
        let circular = |c: &Self, t: TypeId| match &c.types[t].kind {
            TypeKind::CircularRequire => true,
            TypeKind::Typedecl(d) => matches!(c.types[d.def].kind, TypeKind::CircularRequire),
            _ => false,
        };
        if circular(self, ra) {
            return Ok(self.invalid_at(w, "cannot dereference a type from a circular require", &[]));
        }
        if op.op == "@funcall" {
            let Some(e2) = e2.as_deref() else { return Ok(self.none) };
            let (receiver, colon) = match &e1.kind {
                Kind::Op { op, .. } if op.op == ":" => (e1.info.receiver, true),
                Kind::Op { op, .. } if op.op == "." => (e1.info.receiver, false),
                _ => (None, false),
            };
            let args: Vec<ArgNode> = match &e2.kind {
                Kind::List(_, items) => items
                    .iter()
                    .map(|x| ArgNode {
                        w: x.w(),
                        var: var_name(x),
                        constnum: constnum(x),
                        string: match &x.kind {
                            Kind::Token(TokenKind::String, tk) => Some(unquote(tk).to_string()),
                            _ => None,
                        },
                        boolean: match &x.kind {
                            Kind::Token(TokenKind::Boolean, tk) => Some(tk == "true"),
                            _ => None,
                        },
                        known: x.info.known.clone(),
                    })
                    .collect(),
                _ => Vec::new(),
            };
            let wargs = args.iter().map(|a| a.w).collect();
            let mut site =
                CallSite { w, expected, receiver, colon, wargs, args, e2_w: e2.w(), known: None };
            let gb = gb.unwrap_or(self.none);
            let t = self.type_check_funcall(&mut site, ua, gb)?;
            info.known = site.known;
            return Ok(t);
        }
        if op.op == "as" {
            if let Err(err) = self.ensure_not_abstract(ra) {
                return Ok(self.invalid_at(e1.w(), &err, &[]));
            }
            return Ok(gb.unwrap_or(self.none));
        }
        if op.op == "is" && matches!(self.types[ra].kind, TypeKind::Typedecl(_)) {
            return Ok(self.invalid_at(w, "can only use 'is' on variables, not types", &[]));
        }
        if let Err(err) = self.ensure_not_abstract(ra) {
            return Ok(self.invalid_at(e1.w(), &err, &[]));
        }
        if let TypeKind::Typedecl(decl) = &self.types[ra].kind
            && matches!(self.types[decl.def].kind, TypeKind::Record(_))
        {
            ra = decl.def;
        }
        let mut ub = self.none;
        let mut rb = self.none;
        if let Some(gb) = gb {
            ub = self.resolve_tuple(gb);
            rb = self.structural(ub)?;
            if let Err(err) = self.ensure_not_abstract(rb) {
                let e2w = e2.as_deref().map_or(w, Node::w);
                return Ok(self.invalid_at(e2w, &err, &[]));
            }
            if let TypeKind::Typedecl(decl) = &self.types[rb].kind
                && matches!(self.types[decl.def].kind, TypeKind::Record(_))
            {
                rb = decl.def;
            }
        }
        let e1w = e1.w();
        let e2w = e2.as_deref().map(Node::w);
        match op.op {
            "." => {
                let Some(e2) = e2.as_deref() else { return Ok(self.none) };
                info.receiver = Some(ua);
                let key = token_text(e2);
                let ew = e2.w();
                let btype = self.types.add(ew, TypeKind::String { literal: Some(key) });
                let nodes = IndexNodes { aw: e1w, a_var: var_name(e1), bw: ew, b_constnum: None };
                let t = self.type_check_index(&nodes, ua, btype)?;
                if self.types[t].needs_compat
                    && self.gen_compat != super::GenCompat::Off
                    && let Some(v) = var_name(e1)
                    && let Kind::Token(TokenKind::Identifier, k) = &e2.kind
                {
                    let k = k.clone();
                    self.needs_compat.insert(format!("{v}.{k}"));
                    *kind = Kind::Token(TokenKind::Variable, format!("_tl_{v}_{k}"));
                }
                return Ok(t);
            },
            "@index" => {
                let Some(e2) = e2.as_deref() else { return Ok(self.none) };
                let nodes = IndexNodes {
                    aw: e1w,
                    a_var: var_name(e1),
                    bw: e2.w(),
                    b_constnum: constnum(e2),
                };
                return self.type_check_index(&nodes, ua, ub);
            },
            "is" => {
                let mut add_type = false;
                if matches!(self.types[rb].kind, TypeKind::Integer) {
                    self.needs_compat.insert("math".into());
                } else if !matches!(self.types[rb].kind, TypeKind::Nil) {
                    add_type = true;
                }
                if matches!(self.types[ra].kind, TypeKind::Typedecl(_)) {
                    self.error(w, "can only use 'is' on variables, not types", &[]);
                } else if let Some(var) = var_name(e1) {
                    let has_meta;
                    if let TypeKind::Union { types } = self.types[rb].kind.clone() {
                        let var_node = (**e1).clone();
                        let mut has_any = false;
                        let mut is_nodes = Vec::new();
                        for &t in &types {
                            let (node, has) = self.make_is_node(&var_node, &var, ra, t)?;
                            has_any |= has;
                            is_nodes.push(node);
                        }
                        let n = is_nodes.len();
                        if n >= 2 {
                            let facts: Vec<Option<Fact>> =
                                is_nodes.iter().map(|n| n.info.known.clone()).collect();
                            let or_op = Operator { op: "or", arity: 2, prec: 1 };
                            let mut rest = is_nodes.pop().map(Node::boxed);
                            while is_nodes.len() > 1 {
                                let left = is_nodes.pop().map(Node::boxed);
                                let mut or = Node::new(e1w, Kind::Op {
                                    op: or_op,
                                    e1: left.unwrap_or_else(|| Node::new(e1w, Kind::Break).boxed()),
                                    e2: rest,
                                });
                                or.y = e1w.y;
                                rest = Some(or.boxed());
                            }
                            let first = is_nodes.pop().map(Node::boxed);
                            if let (Some(Some(a)), Some(Some(b))) =
                                (facts.get(n - 2).cloned(), facts.get(n - 1).cloned())
                            {
                                info.known =
                                    Some(Fact::Or(std::sync::Arc::new(a), std::sync::Arc::new(b)));
                            }
                            if let Some(first) = first {
                                *kind = Kind::Op { op: or_op, e1: first, e2: rest };
                            }
                        }
                        has_meta = has_any;
                    } else {
                        let b = self.resolve_typedecl(rb);
                        let meta = self.check_metamethod(
                            w,
                            [Some(e1w), e2w],
                            "__is",
                            ra,
                            Some(b),
                            ua,
                            Some(ub),
                            false,
                        )?;
                        info.known =
                            Some(Fact::Var { eq: false, var, typ: ub, w, no_infer: false });
                        has_meta = meta.is_some();
                    }
                    if has_meta {
                        add_type = false;
                    }
                } else {
                    self.error(w, "can only use 'is' on variables", &[]);
                }
                if add_type {
                    self.needs_compat.insert("type".into());
                }
                return Ok(self.types.add(w, TypeKind::Boolean));
            },
            ":" => {
                let Some(e2) = e2.as_deref() else { return Ok(self.none) };
                info.receiver = Some(ua);
                let key = token_text(e2);
                return match self.match_record_key(ra, e1w, var_name(e1).as_deref(), &key)? {
                    Ok(t) => Ok(t),
                    Err(msg) => Ok(self.invalid_at(e2.w(), &msg, &[ua])),
                };
            },
            "not" => {
                info.known = facts_not(w, e1.info.known.clone());
                return Ok(self.types.add(w, TypeKind::Boolean));
            },
            "and" => {
                let e2_known = e2.as_deref().and_then(|e| e.info.known.clone());
                info.known = facts_and(w, e1.info.known.clone(), e2_known);
                return Ok(self.discard_tuple(info, ub, gb));
            },
            _ => {},
        }
        let e2_known = e2.as_deref().and_then(|e| e.info.known.clone());
        if op.op == "or" {
            let e2_empty_table = matches!(self.types[rb].kind, TypeKind::Emptytable { .. });
            let mut t = None;
            let exp_s = match expected {
                Some(e) => {
                    let e = self.resolve_tuple(e);
                    Some(self.structural(e)?)
                },
                None => None,
            };
            let ka = self.types[ra].kind.clone();
            let kb = self.types[rb].kind.clone();
            if matches!(self.types[ub].kind, TypeKind::Nil)
                || (is_lua_table_type(&ka) && e2_empty_table)
            {
                info.known = None;
                t = Some(ua);
            } else if (matches!(ka, TypeKind::Enum { .. })
                && matches!(kb, TypeKind::String { .. })
                && self.is_a(rb, ra)?.0)
                || (matches!(ka, TypeKind::String { .. })
                    && matches!(kb, TypeKind::Enum { .. })
                    && self.is_a(ra, rb)?.0)
            {
                info.known = None;
                t = Some(if matches!(ka, TypeKind::Enum { .. }) { ra } else { rb });
            } else if let Some(e) =
                exp_s.filter(|&e| matches!(self.types[e].kind, TypeKind::Union { .. }))
            {
                let _ = e;
                info.known = facts_or(w, e1.info.known.clone(), e2_known.clone());
                let mut u = self.unite(w, &[ra, rb], true);
                if matches!(self.types[u].kind, TypeKind::Union { .. })
                    && let Err(err) = self.is_valid_union(u)
                {
                    u = match err {
                        Some(msg) => self.invalid_at(w, msg, &[u]),
                        None => self.types.add(w, TypeKind::Invalid),
                    };
                }
                t = Some(u);
            } else if matches!(ka, TypeKind::Union { .. })
                && !matches!(kb, TypeKind::Union { .. })
                && self.is_a(rb, ra)?.0
            {
                t = Some(self.drop_constant_value(ra));
            } else if matches!(kb, TypeKind::Union { .. })
                && !matches!(ka, TypeKind::Union { .. })
                && self.is_a(ra, rb)?.0
            {
                t = Some(self.drop_constant_value(rb));
            } else {
                let a_ge_b = self.is_a(ub, ua)?.0;
                let b_ge_a = self.is_a(ua, ub)?.0;
                info.known = facts_or(w, e1.info.known.clone(), e2_known.clone());
                let is_same = self.same_type(ra, rb)?.0;
                let ambiguous = a_ge_b && b_ge_a && !is_same;
                if is_same {
                    t = Some(ua);
                } else if (a_ge_b || b_ge_a) && !ambiguous {
                    t = Some(if b_ge_a { ub } else { ua });
                } else if let Some(e) = expected
                    && self.is_a(ua, e)?.0
                    && self.is_a(ub, e)?.0
                {
                    t = Some(self.infer_at(w, e)?);
                }
                if ambiguous && t.is_none() {
                    t = Some(ub);
                }
                if let Some(x) = t {
                    t = Some(self.drop_constant_value(x));
                }
                if exp_s.is_some_and(|e| matches!(self.types[e].kind, TypeKind::BooleanContext)) {
                    t = Some(self.types.add(w, TypeKind::Boolean));
                }
            }
            if let Some(t) = t {
                return Ok(self.discard_tuple(info, t, gb));
            }
        }
        if op.op == "==" || op.op == "~=" {
            let ka = self.types[ra].kind.clone();
            let kb = self.types[rb].kind.clone();
            if is_lua_table_type(&ka) && is_lua_table_type(&kb) {
                self.check_metamethod(
                    w,
                    [Some(e1w), e2w],
                    "__eq",
                    ra,
                    Some(rb),
                    ua,
                    Some(ub),
                    false,
                )?;
            }
            if let (TypeKind::Enum { enumset, .. }, TypeKind::String { literal }) = (&ka, &kb) {
                if !literal.as_ref().is_some_and(|l| enumset.contains(l)) {
                    return Ok(self.invalid_at(w, "%s is not a member of %s", &[ub, ua]));
                }
            } else if let (TypeKind::Tupletable { types: ta }, TypeKind::Tupletable { types: tb }) =
                (&ka, &kb)
                && ta.len() != tb.len()
            {
                return Ok(self.invalid_at(w, "tuples are not the same size", &[]));
            } else if self.is_a(ub, ua)?.0
                || matches!(self.types[ua].kind, TypeKind::Typevar { .. })
            {
                if op.op == "=="
                    && let Some(var) = var_name(e1)
                {
                    info.known = Some(Fact::Var { eq: true, var, typ: ub, w, no_infer: false });
                }
            } else if self.is_a(ua, ub)?.0
                || matches!(self.types[ub].kind, TypeKind::Typevar { .. })
            {
                if op.op == "=="
                    && let Some(var) = e2.as_deref().and_then(var_name)
                {
                    info.known = Some(Fact::Var { eq: true, var, typ: ua, w, no_infer: false });
                }
            } else {
                return Ok(self.invalid_at(
                    w,
                    "types are not comparable for equality: %s and %s",
                    &[ua, ub],
                ));
            }
            return Ok(self.types.add(w, TypeKind::Boolean));
        }
        if op.arity == 1
            && let Some(table) = unop_table(op.op)
        {
            if let TypeKind::Union { types } = self.types[ra].kind.clone() {
                ra = self.unite(w, &types, true);
            }
            let rkind = self.types[ra].kind.clone();
            let mut tn = table(rkind.typename());
            if tn.is_none()
                && let Some(r) = rkind.record_like()
            {
                for &iface in r.interface_list.iter().flatten() {
                    if let Some(x) = table(self.types[iface].kind.typename()) {
                        tn = Some(x);
                        break;
                    }
                }
            }
            let mut t = tn.map(|k| self.types.add(w, k));
            let mut meta_on_operator = None;
            if t.is_none()
                && let Some(mt) = unop_metamethod(op.op)
            {
                let r =
                    self.check_metamethod(w, [Some(e1w), None], mt, ra, None, ua, None, false)?;
                t = r.map(|x| x.0);
                meta_on_operator = r.map(|x| x.1);
            }
            if let TypeKind::Map { keys, .. } = rkind {
                if matches!(self.types[keys].kind, TypeKind::Number | TypeKind::Integer) {
                    self.warning(
                        "hint",
                        w,
                        "using the '#' operator on a map with numeric key type may produce unexpected results"
                            .into(),
                    );
                } else {
                    self.error(w, "using the '#' operator on this map will always return 0", &[]);
                }
            }
            if op.op == "~" && self.gen_target == crate::Target::Lua51 {
                let a = (**e1).clone();
                *kind = match meta_on_operator {
                    Some(which) => {
                        self.needs_compat.insert("mt".into());
                        compat_mt_call(w, "__bnot", which, vec![a])
                    },
                    None => {
                        self.needs_compat.insert("bit32".into());
                        compat_call(w, "bit32", "bnot", vec![a])
                    },
                };
            }
            let Some(t) = t else {
                let msg = format!("cannot use operator '{}' on type %s", op.op.replace('%', "%%"));
                return Ok(self.invalid_at(w, &msg, &[ua]));
            };
            if !matches!(self.types[t].kind, TypeKind::Boolean | TypeKind::Unknown) {
                info.known = Some(Fact::Truthy);
            }
            return Ok(t);
        }
        if op.arity == 2
            && let Some(table) = binop_table(op.op)
        {
            if op.op == "or" {
                info.known = facts_or(w, e1.info.known.clone(), e2_known);
            }
            if let TypeKind::Union { types } = self.types[ra].kind.clone() {
                let rw = self.types[ra].w;
                ra = self.unite(rw, &types, true);
            }
            if let TypeKind::Union { types } = self.types[rb].kind.clone() {
                let rw = self.types[rb].w;
                rb = self.unite(rw, &types, true);
            }
            let (mut ra, mut rb, mut ua, mut ub) = (ra, rb, ua, ub);
            let tn = table(self.types[ra].kind.typename(), self.types[rb].kind.typename());
            let mut t = tn.map(|k| self.types.add(w, k));
            let mut meta_on_operator = None;
            if t.is_none() {
                let mut mt = binop_metamethod(op.op);
                let mut flipped = false;
                if mt.is_none() {
                    mt = match op.op {
                        ">" => Some("__lt"),
                        ">=" => Some("__le"),
                        _ => None,
                    };
                    if mt.is_some() {
                        flipped = true;
                        std::mem::swap(&mut ra, &mut rb);
                        std::mem::swap(&mut ua, &mut ub);
                    }
                }
                if let Some(mt) = mt {
                    let ws = [Some(e1w), e2w];
                    let r =
                        self.check_metamethod(w, ws, mt, ra, Some(rb), ua, Some(ub), flipped)?;
                    if let Some((rt, which)) = r {
                        t = Some(rt);
                        meta_on_operator = Some(which);
                    }
                    if flipped && meta_on_operator.is_none() {
                        std::mem::swap(&mut ua, &mut ub);
                    }
                }
            }
            if t.is_none()
                && meta_on_operator.is_none()
                && matches!(self.types[ua].kind, TypeKind::Nominal(_))
                && matches!(self.types[ub].kind, TypeKind::Nominal(_))
                && self.is_a(ua, ub)?.0
            {
                t = Some(ua);
            }
            if matches!(op.op, "+" | "-" | "*" | "%" | "//" | "..") {
                info.known = Some(Fact::Truthy);
            }
            if self.gen_target == crate::Target::Lua51
                && matches!(op.op, "//" | "&" | "|" | "~" | ">>" | "<<")
                && let Some(b) = e2.as_deref()
            {
                let (a, b) = ((**e1).clone(), b.clone());
                *kind = match meta_on_operator {
                    Some(which) => {
                        self.needs_compat.insert("mt".into());
                        compat_mt_call(w, binop_metamethod(op.op).unwrap_or(""), which, vec![a, b])
                    },
                    None if op.op == "//" => {
                        let div = Operator { op: "/", arity: 2, prec: 10 };
                        let div =
                            Node::new(w, Kind::Op { op: div, e1: a.boxed(), e2: Some(b.boxed()) });
                        compat_call(w, "math", "floor", vec![div])
                    },
                    None => {
                        self.needs_compat.insert("bit32".into());
                        let name = match op.op {
                            "&" => "band",
                            "|" => "bor",
                            "~" => "bxor",
                            ">>" => "rshift",
                            _ => "lshift",
                        };
                        compat_call(w, "bit32", name, vec![a, b])
                    },
                };
            }
            let Some(t) = t else {
                if op.op == "or" {
                    let u = self.unite(w, &[ua, ub], false);
                    if matches!(self.types[u].kind, TypeKind::Union { .. })
                        && self.is_valid_union(u).is_ok()
                    {
                        self.warning(
                            "hint",
                            w,
                            "if a union type was intended, consider declaring it explicitly".into(),
                        );
                    }
                }
                let msg = format!(
                    "cannot use operator '{}' for types %s and %s",
                    op.op.replace('%', "%%")
                );
                return Ok(self.invalid_at(w, &msg, &[ua, ub]));
            };
            return Ok(t);
        }
        self.unsupported(&format!("operator {}", op.op), w)
    }

    /// `node.e1` of `a is T and a or b`, for which `tl` also negates `a is T`.
    fn or_is_pattern(&self, w: Where, e1: &Node) -> Option<Fact> {
        let Kind::Op { op, e1: and_e1, e2: Some(and_e2) } = &e1.kind else { return None };
        if op.op != "and" {
            return None;
        }
        let Kind::Op { op: is_op, e1: is_e1, e2: Some(is_e2) } = &and_e1.kind else { return None };
        if is_op.op != "is" {
            return None;
        }
        let var = var_name(and_e2)?;
        if var_name(is_e1).as_deref() != Some(var.as_str()) {
            return None;
        }
        let Kind::Cast { casttype, .. } = &is_e2.kind else { return None };
        if matches!(self.types[*casttype].kind, TypeKind::Boolean | TypeKind::Nil) {
            return None;
        }
        Some(Fact::Var { eq: false, var, typ: *casttype, w, no_infer: false })
    }

    /// Like `discard_tuple`.
    fn discard_tuple(
        &mut self,
        info: &mut crate::ast::NodeInfo,
        t: TypeId,
        b: Option<TypeId>,
    ) -> TypeId {
        if b.is_some_and(|b| matches!(self.types[b].kind, TypeKind::Tuple { .. })) {
            info.discarded_tuple = true;
        }
        self.resolve_tuple(t)
    }

    /// `before_e2` of `@funcall`: argument types become the expected types of
    /// the argument expressions.
    fn funcall_before_args(
        &mut self,
        e1type: TypeId,
        e1: &Node,
        e2: &mut Node,
        expected: Option<TypeId>,
    ) -> Result<(), Error> {
        let mut f = e1type;
        if matches!(self.types[f].kind, TypeKind::Generic { .. }) {
            match self.apply_generic(e2.w(), f, None)? {
                Some(a) => f = a,
                None => return Ok(()),
            }
        }
        let TypeKind::Function(fun) = self.types[f].kind.clone() else { return Ok(()) };
        let colon = matches!(&e1.kind, Kind::Op { op, .. } if op.op == ":");
        if let Some(expected) = expected {
            self.is_a(fun.rets, expected)?;
        }
        let fargs = self.tuple_items(fun.args);
        let va = matches!(self.types[fun.args].kind, TypeKind::Tuple { is_va: true, .. });
        let Kind::List(_, items) = &mut e2.kind else { return Ok(()) };
        let mut at: i64 = if colon { -1 } else { 0 };
        for &typ in &fargs {
            at += 1;
            if at >= 1
                && let Some(item) = items.get_mut(at as usize - 1)
            {
                item.info.expected = Some(self.infer_at(item.w(), typ)?);
            }
        }
        if va && let Some(&typ) = fargs.last() {
            let start = at.max(0) as usize;
            for item in items.iter_mut().skip(start) {
                item.info.expected = Some(self.infer_at(item.w(), typ)?);
            }
        }
        Ok(())
    }

    /// `type_check_index` for the arguments of `rawget`.
    pub fn type_check_index_args(
        &mut self,
        x: &ArgNode,
        y: &ArgNode,
        a: TypeId,
        b: TypeId,
    ) -> Result<TypeId, Error> {
        let nodes = IndexNodes { aw: x.w, a_var: x.var.clone(), bw: y.w, b_constnum: y.constnum };
        self.type_check_index(&nodes, a, b)
    }

    /// Type of `a[b]`, like `TypeChecker:type_check_index`.
    fn type_check_index(&mut self, n: &IndexNodes, a: TypeId, b: TypeId) -> Result<TypeId, Error> {
        let sa = self.structural(a)?;
        let ra = self.resolve_typedecl(sa);
        let rb = self.structural(b)?;
        let mut errm = String::new();
        let mut errts: Vec<TypeId> = Vec::new();
        let rb_integer = matches!(self.types[rb].kind, TypeKind::Integer);
        let rkind = self.types[ra].kind.clone();
        let array_elements = match &rkind {
            TypeKind::Array { elements, .. } => Some(*elements),
            k => k.record_like().and_then(|r| r.elements),
        };
        if let TypeKind::Tupletable { types } = &rkind
            && rb_integer
        {
            match n.b_constnum {
                Some(c) => {
                    if c >= 1.0 && c <= types.len() as f64 && c.fract() == 0.0 {
                        return Ok(types[c as usize - 1]);
                    }
                    errm = format!("index {} out of range for tuple %s", lua_number(c));
                    errts = vec![ra];
                },
                None => {
                    if let Ok(arr) = self.arraytype_from_tuple(n.bw, ra)?
                        && let TypeKind::Array { elements, .. } = self.types[arr].kind
                    {
                        return Ok(elements);
                    }
                    errm = "cannot index this tuple with a variable because it would produce a union type that cannot be discriminated at runtime".into();
                },
            }
        } else if matches!(rkind, TypeKind::SelfType { .. }) {
            let s = self.type_of_self(n.aw);
            return self.type_check_index(n, s, b);
        } else if let Some(e) = array_elements.filter(|_| rb_integer) {
            return Ok(e);
        } else if let TypeKind::Emptytable { keys, .. } = rkind {
            let keys = match keys {
                Some(k) => k,
                None => {
                    let k = self.infer_at(n.bw, b)?;
                    if let TypeKind::Emptytable { keys, .. } = &mut self.types[ra].kind {
                        *keys = Some(k);
                    }
                    k
                },
            };
            if self.is_a(b, keys)?.0 {
                return Ok(self
                    .types
                    .add(n.aw, TypeKind::UnresolvedEmptytableValue { emptytable_type: ra }));
            }
            let iw = self.types[keys].inferred_at.unwrap_or(self.types[keys].w);
            errm = format!(
                "inconsistent index type: got %s, expected %s{}",
                super::show::inferred_msg(&self.types, iw, "type of keys ")
            );
            errts = vec![b, keys];
        } else if matches!(rkind, TypeKind::UnresolvedEmptytableValue { .. }) {
            let rw = self.types[ra].w;
            let et = self.types.add(rw, TypeKind::Emptytable {
                declared_at: None,
                declared_global: false,
                assigned_to: None,
                keys: Some(b),
            });
            let aw = self.types[a].w;
            self.infer_emptytable_from_unresolved_value_pub(aw, ra, et)?;
            return Ok(self
                .types
                .add(n.aw, TypeKind::UnresolvedEmptytableValue { emptytable_type: et }));
        } else if let TypeKind::Map { keys, values } = rkind {
            if self.is_a(b, keys)?.0 {
                return Ok(values);
            }
            errm = "wrong index type: got %s, expected %s".into();
            errts = vec![b, keys];
        } else if let TypeKind::String { literal: Some(lit) } = &self.types[rb].kind {
            let lit = lit.clone();
            match self.match_record_key(a, n.aw, n.a_var.as_deref(), &lit)? {
                Ok(t) => return Ok(self.method_as_value(t, a)),
                Err(e) => {
                    errm = e;
                    errts = vec![a];
                },
            }
        } else if rkind.record_like().is_some() {
            match &self.types[rb].kind {
                TypeKind::Enum { enumset, .. } => {
                    let names: Vec<String> = enumset.iter().cloned().collect();
                    let fields = rkind.record_like().map(|r| r.fields.clone()).unwrap_or_default();
                    for k in &names {
                        if !fields.contains_key(k) {
                            errm = format!(
                                "enum value '{}' is not a field in %s",
                                k.replace('%', "%%")
                            );
                            errts = vec![ra];
                            break;
                        }
                    }
                    if errm.is_empty() {
                        let msg = "cannot index, not all enum values map to record fields of the same type";
                        return self.match_all_record_field_names_pub(n.bw, ra, &names, msg);
                    }
                },
                TypeKind::String { .. } => {
                    errm = "cannot index object of type %s with a string, consider using an enum"
                        .into();
                    errts = vec![a];
                },
                _ => {
                    errm = "cannot index object of type %s with %s".into();
                    errts = vec![a, b];
                },
            }
        } else {
            errm = "cannot index object of type %s with %s".into();
            errts = vec![a, b];
        }
        if let Some((t, _)) = self.check_metamethod(
            n.aw,
            [Some(n.aw), Some(n.bw)],
            "__index",
            ra,
            Some(b),
            a,
            Some(b),
            false,
        )? {
            return Ok(t);
        }
        Ok(self.invalid_at(n.bw, &errm, &errts))
    }

    /// A method read as a field: `self` replaced by the receiver.
    fn method_as_value(&mut self, t: TypeId, a: TypeId) -> TypeId {
        let TypeKind::Function(f) = &self.types[t].kind else { return t };
        if !f.is_method {
            return t;
        }
        let args = f.args;
        let t2 = self.types.copy(t);
        let args2 = self.types.copy(args);
        let items = self.tuple_items(args2);
        let replaced: Vec<TypeId> = items
            .into_iter()
            .map(|p| if matches!(self.types[p].kind, TypeKind::SelfType { .. }) { a } else { p })
            .collect();
        if let TypeKind::Tuple { tuple, .. } = &mut self.types[args2].kind {
            *tuple = replaced;
        }
        if let TypeKind::Function(f) = &mut self.types[t2].kind {
            f.args = args2;
        }
        t2
    }

    pub fn match_all_record_field_names_pub(
        &mut self,
        w: Where,
        rec: TypeId,
        names: &[String],
        errmsg: &str,
    ) -> Result<TypeId, Error> {
        let fields =
            self.types[rec].kind.record_like().map(|r| r.fields.clone()).unwrap_or_default();
        let mut errmsg = errmsg.to_string();
        let mut t: Option<TypeId> = None;
        for k in names {
            let Some(&f) = fields.get(k) else { continue };
            match t {
                None => t = Some(f),
                Some(prev) => {
                    if !self.same_type(f, prev)?.0 {
                        errmsg.push_str(&format!(
                            " (types of fields '{}' and '{k}' do not match)",
                            names[0]
                        ));
                        t = None;
                        break;
                    }
                },
            }
        }
        match t {
            Some(t) => Ok(t),
            None => Ok(self.invalid_at(w, &errmsg, &[])),
        }
    }
}

/// `tostring` of a Lua number.
fn lua_number(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 1e15 { format!("{}", n as i64) } else { format!("{n}") }
}

type UnopTable = fn(&str) -> Option<TypeKind>;
type BinopTable = fn(&str, &str) -> Option<TypeKind>;

/// `unop_types[op]`.
fn unop_table(op: &str) -> Option<UnopTable> {
    Some(match op {
        "#" => |t| match t {
            "enum" | "string" | "array" | "tupletable" | "map" | "emptytable" => {
                Some(TypeKind::Integer)
            },
            _ => None,
        },
        "-" => |t| match t {
            "number" => Some(TypeKind::Number),
            "integer" => Some(TypeKind::Integer),
            _ => None,
        },
        "~" => |t| match t {
            "number" | "integer" => Some(TypeKind::Integer),
            _ => None,
        },
        "not" => |t| match t {
            "string" | "number" | "integer" | "boolean" | "record" | "array" | "tupletable"
            | "map" | "emptytable" | "thread" => Some(TypeKind::Boolean),
            _ => None,
        },
        _ => return None,
    })
}

/// `unop_to_metamethod[op]`.
fn unop_metamethod(op: &str) -> Option<&'static str> {
    match op {
        "#" => Some("__len"),
        "-" => Some("__unm"),
        "~" => Some("__bnot"),
        _ => None,
    }
}

/// `binop_to_metamethod[op]`.
fn binop_metamethod(op: &str) -> Option<&'static str> {
    Some(match op {
        "+" => "__add",
        "-" => "__sub",
        "*" => "__mul",
        "/" => "__div",
        "%" => "__mod",
        "^" => "__pow",
        "//" => "__idiv",
        "&" => "__band",
        "|" => "__bor",
        "~" => "__bxor",
        "<<" => "__shl",
        ">>" => "__shr",
        ".." => "__concat",
        "==" => "__eq",
        "<" => "__lt",
        "<=" => "__le",
        "@index" => "__index",
        "is" => "__is",
        _ => return None,
    })
}

fn is_numeric(t: &str) -> bool { t == "number" || t == "integer" }

/// `binop_types[op]`.
fn binop_table(op: &str) -> Option<BinopTable> {
    Some(match op {
        "+" | "-" | "*" | "%" | "//" => |a, b| {
            (is_numeric(a) && is_numeric(b)).then(|| {
                if a == "integer" && b == "integer" { TypeKind::Integer } else { TypeKind::Number }
            })
        },
        "/" | "^" => |a, b| (is_numeric(a) && is_numeric(b)).then_some(TypeKind::Number),
        "&" | "|" | "<<" | ">>" | "~" => {
            |a, b| (is_numeric(a) && is_numeric(b)).then_some(TypeKind::Integer)
        },
        "==" | "~=" => |a, b| {
            let ok = match a {
                "number" | "integer" => is_numeric(b) || b == "nil",
                "string" | "boolean" | "thread" => b == a || b == "nil",
                "record" | "array" | "map" => b == a || b == "emptytable" || b == "nil",
                _ => false,
            };
            ok.then_some(TypeKind::Boolean)
        },
        "<=" | ">=" | "<" | ">" => |a, b| {
            let ok = (is_numeric(a) && is_numeric(b))
                || (a == "string" && b == "string")
                || (a == "boolean" && b == "boolean");
            ok.then_some(TypeKind::Boolean)
        },
        "or" => |a, b| match (a, b) {
            ("boolean", "boolean") => Some(TypeKind::Boolean),
            ("number", "integer" | "number") | ("integer", "number") => Some(TypeKind::Number),
            ("integer", "integer") => Some(TypeKind::Integer),
            (
                "number" | "integer" | "string" | "function" | "array" | "record" | "map"
                | "thread",
                "boolean",
            ) => Some(TypeKind::Boolean),
            ("string", "string" | "enum") | ("enum", "string") => Some(TypeKind::string()),
            _ => None,
        },
        ".." => |a, b| {
            let ok = matches!(a, "string" | "enum" | "number" | "integer")
                && matches!(b, "string" | "enum" | "number" | "integer");
            ok.then(TypeKind::string)
        },
        _ => return None,
    })
}

impl Checker<'_> {
    /// `var is t` built for a member `t` of a union, with whether `t` has an
    /// `__is` metamethod, like `make_is_node`.
    fn make_is_node(
        &mut self,
        var_node: &Node,
        var: &str,
        v: TypeId,
        t: TypeId,
    ) -> Result<(Node, bool), Error> {
        let w = var_node.w();
        let casttype = self.infer_at(w, t)?;
        let cast = Node::new(w, Kind::Cast { casttype });
        let op = crate::ast::Operator { op: "is", arity: 2, prec: 3 };
        let mut node =
            Node::new(w, Kind::Op { op, e1: var_node.clone().boxed(), e2: Some(cast.boxed()) });
        let sv = self.structural(v)?;
        let st = self.structural(t)?;
        self.last_expansion = None;
        let has =
            self.check_metamethod(w, [Some(w), Some(w)], "__is", sv, Some(st), v, Some(t), false)?;
        if let Some((_, m, is_method)) = self.last_expansion.take() {
            let mut args = vec![var_node.clone()];
            if is_method {
                args.push(var_node.clone());
            }
            if let Some(expanded) = super::macroexp::expand(w, &args, &m) {
                node = expanded;
            }
        }
        node.info.known =
            Some(Fact::Var { eq: false, var: var.to_string(), typ: t, w, no_infer: false });
        Ok((node, has.is_some()))
    }
}

/// `module.func(args)` at `w`, like `convert_node_to_compat_call`.
fn compat_call(w: Where, module: &str, func: &str, args: Vec<Node>) -> Kind {
    let dot = Operator { op: ".", arity: 2, prec: 100 };
    let callee = Node::new(w, Kind::Op {
        op: dot,
        e1: Node::new(w, Kind::Token(TokenKind::Identifier, module.into())).boxed(),
        e2: Some(Node::new(w, Kind::Token(TokenKind::Identifier, func.into())).boxed()),
    });
    let args = Node::new(w, Kind::List(crate::ast::ListKind::Expressions, args));
    Kind::Op { op: Operator::suffix("@funcall"), e1: callee.boxed(), e2: Some(args.boxed()) }
}

/// `_tl_mt("name", which, args)` at `w`, like
/// `convert_node_to_compat_mt_call`.
fn compat_mt_call(w: Where, mt_name: &str, which: usize, args: Vec<Node>) -> Kind {
    let mut list = vec![
        Node::new(w, Kind::Token(TokenKind::String, format!("\"{mt_name}\""))),
        Node::new(w, Kind::Token(TokenKind::Integer, which.to_string())),
    ];
    list.extend(args);
    let callee = Node::new(w, Kind::Token(TokenKind::Identifier, "_tl_mt".into()));
    let args = Node::new(w, Kind::List(crate::ast::ListKind::Expressions, list));
    Kind::Op { op: Operator::suffix("@funcall"), e1: callee.boxed(), e2: Some(args.boxed()) }
}
