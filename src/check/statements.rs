use super::{
    Attribute, Checker, DeclNode, Specialization, VarUse,
    facts::{facts_and, facts_not},
};
use crate::{
    Error,
    ast::{ExpectedContext, Fact, Kind, Node, TokenKind},
    types::{TypeId, TypeKind, Where},
};

fn is_funcall(node: &Node) -> bool {
    matches!(&node.kind, Kind::Op { op, .. } if op.op == "@funcall")
}

impl Checker<'_> {
    /// `a, b = ...`, like the `assignment` callbacks.
    pub fn visit_assignment(&mut self, node: &mut Node) -> Result<TypeId, Error> {
        let w = node.w();
        let Kind::Assignment { vars, exps } = &mut node.kind else { return Ok(self.none) };
        let vars_w = vars.w();
        let Kind::List(_, var_nodes) = &mut vars.kind else { return Ok(self.none) };
        let mut children = Vec::new();
        let mut var_info: Vec<(Where, Option<String>, Option<Attribute>)> = Vec::new();
        for v in var_nodes.iter_mut() {
            match &v.kind {
                Kind::Token(TokenKind::Variable, tk) => {
                    let tk = tk.clone();
                    let vw = v.w();
                    let (t, attribute) = self.visit_variable_lvalue(vw, &tk)?;
                    children.push(t);
                    var_info.push((vw, Some(tk), attribute));
                },
                _ => {
                    children.push(self.visit(v)?);
                    var_info.push((v.w(), None, None));
                },
            }
        }
        let vartuple = self.flat_tuple(vars_w, &children);
        for (i, t) in self.tuple_items(vartuple).into_iter().enumerate() {
            if let Err(err) = self.ensure_not_abstract(t)
                && let Some(vi) = var_info.get(i)
            {
                self.error(vi.0, &err, &[]);
            }
        }
        let vartypes = self.tuple_items(vartuple);
        if let Kind::List(_, items) = &mut exps.kind {
            let nexps = items.len();
            for (i, exp) in items.iter_mut().enumerate() {
                let Some(&decl) = vartypes.get(i) else { continue };
                let mut typ = decl;
                if i + 1 == nexps && vartypes.len() > nexps && is_funcall(exp) {
                    let rest = vartypes[i..].to_vec();
                    typ = self.types.add(w, TypeKind::Tuple { tuple: rest, is_va: false });
                }
                exp.info.expected = Some(typ);
                exp.info.expected_context = Some(ExpectedContext {
                    kind: "in assignment",
                    name: var_info.get(i).and_then(|v| v.1.clone()).unwrap_or_default(),
                });
            }
        }
        let valtuple = self.visit(exps)?;
        let single_call =
            matches!(&exps.kind, Kind::List(_, items) if items.len() == 1 && is_funcall(&items[0]));
        let valtypes = self.get_assignment_values(w, Some(valtuple), vartypes.len());
        let vals = self.tuple_items(valtypes);
        let n_returned = self.tuple_items(valtuple).len();
        for (i, &vartype) in vartypes.iter().enumerate() {
            let (vw, name, attribute) = var_info.get(i).cloned().unwrap_or((w, None, None));
            let valtype = vals.get(i).copied();
            let (rvar, rval, missing) =
                self.check_assignment(vw, name.as_deref(), attribute, vartype, valtype)?;
            if missing && single_call {
                let msg = if n_returned == 1 {
                    "only 1 value is returned by the function".to_string()
                } else {
                    format!("only {n_returned} values are returned by the function")
                };
                self.warning("hint", vw, msg);
            }
            if let (Some(rvar), Some(rval)) = (rvar, rval) {
                if matches!(self.types[rval].kind, TypeKind::Function(_)) {
                    self.widen_all_unions(None)?;
                }
                if let Some(name) = &name
                    && matches!(
                        self.types[rvar].kind,
                        TypeKind::Union { .. } | TypeKind::Interface(_)
                    )
                    && let Some(valtype) = valtype
                {
                    self.add_var(
                        Some(DeclNode::var(vw, name)),
                        name,
                        valtype,
                        None,
                        Some(Specialization::Narrow),
                    )?;
                }
            }
        }
        Ok(self.none)
    }

    /// A variable being assigned, like the `variable` callback with
    /// `is_lvalue` set.
    fn visit_variable_lvalue(
        &mut self,
        w: Where,
        tk: &str,
    ) -> Result<(TypeId, Option<Attribute>), Error> {
        if tk == "_G" {
            return self.unsupported("_G", w);
        }
        match self.find_var_type(tk, VarUse::Lvalue) {
            Some((Some(t), attribute)) => {
                if matches!(self.types[t].kind, TypeKind::Typedecl(_)) {
                    return Ok((self.typedecl_to_nominal(w, tk, t, Some(t)), attribute));
                }
                Ok((t, attribute))
            },
            _ => {
                let msg = format!("unknown variable: {tk}");
                Ok((self.invalid_at(w, &msg, &[]), None))
            },
        }
    }

    /// Like `TypeChecker:check_assignment`: the structural types of the
    /// variable and the value, and whether the value is missing.
    fn check_assignment(
        &mut self,
        vw: Where,
        name: Option<&str>,
        mut attribute: Option<Attribute>,
        mut vartype: TypeId,
        valtype: Option<TypeId>,
    ) -> Result<(Option<TypeId>, Option<TypeId>, bool), Error> {
        if let Some(name) = name
            && self.widen_back_var(name)?
        {
            match self.find_var_type(name, VarUse::Use) {
                Some((Some(t), a)) => {
                    vartype = t;
                    attribute = a;
                },
                _ => {
                    self.error(vw, "unknown variable", &[]);
                    return Ok((None, None, false));
                },
            }
        }
        if let Some(a) = attribute {
            let msg = format!("cannot assign to <{}> variable", a.as_str());
            self.error(vw, &msg, &[]);
            return Ok((None, None, false));
        }
        let var = self.structural(vartype)?;
        if matches!(self.types[var].kind, TypeKind::Typedecl(_)) {
            self.error(vw, "cannot reassign a type", &[]);
            return Ok((None, None, false));
        }
        let Some(valtype) = valtype else {
            self.error(vw, "variable is not being assigned a value", &[]);
            return Ok((None, None, true));
        };
        self.assert_is_a(vw, valtype, vartype, Some("in assignment"), None)?;
        let val = self.structural(valtype)?;
        Ok((Some(var), Some(val), false))
    }

    /// Like `TypeChecker:collect_if_widens`.
    fn collect_if_widens(&mut self, widens: &mut Vec<String>) {
        let top = self.st.len() - 1;
        for k in std::mem::take(&mut self.st[top].widens) {
            if !widens.contains(&k) {
                widens.push(k);
            }
        }
    }

    /// Narrows by the negation of the conditions `knowns`, like
    /// `TypeChecker:infer_negation_of_if_blocks`.
    fn infer_negation_of_if_blocks(
        &mut self,
        w: Where,
        knowns: &[(bool, Option<Fact>)],
    ) -> Result<(), Error> {
        let Some((_, first)) = knowns.first() else { return Ok(()) };
        let mut f = facts_not(w, first.clone());
        for (has_exp, known) in &knowns[1..] {
            if *has_exp {
                f = facts_and(w, f, facts_not(w, known.clone()));
            }
        }
        self.apply_facts(w, f.as_ref())
    }

    /// `if ... end`, like the `if` and `if_block` callbacks.
    pub fn visit_if(&mut self, node: &mut Node) -> Result<TypeId, Error> {
        let w = node.w();
        let Kind::If(blocks) = &mut node.kind else { return Ok(self.none) };
        let mut if_widens: Vec<String> = Vec::new();
        let mut knowns: Vec<(bool, Option<Fact>)> = Vec::new();
        let mut all_return = true;
        for block in blocks.iter_mut() {
            let bw = block.w();
            let Kind::IfBlock { n, exp, body } = &mut block.kind else { continue };
            self.begin_scope();
            if *n > 1 {
                self.infer_negation_of_if_blocks(bw, &knowns)?;
            }
            if let Some(exp) = exp.as_deref_mut() {
                exp.info.expected = Some(self.types.add(bw, TypeKind::BooleanContext));
                self.visit(exp)?;
                let ew = exp.w();
                self.apply_facts(ew, exp.info.known.as_ref())?;
            }
            knowns.push((exp.is_some(), exp.as_deref().and_then(|e| e.info.known.clone())));
            self.visit(body)?;
            self.collect_if_widens(&mut if_widens);
            self.end_scope()?;
            let returns = matches!(&body.kind, Kind::Statements(s) if s.last().is_some_and(|l| l.info.block_returns));
            block.info.block_returns = returns;
            all_return &= returns;
        }
        for name in &if_widens {
            self.widen_back_var(name)?;
        }
        if all_return {
            node.info.block_returns = true;
            self.infer_negation_of_if_blocks(w, &knowns)?;
        }
        Ok(self.none)
    }

    /// `while ... do ... end`.
    pub fn visit_while(&mut self, node: &mut Node) -> Result<TypeId, Error> {
        let w = node.w();
        let widen = self.unions_to_widen(Some(node));
        self.widen_unions(widen)?;
        let Kind::While { exp, body } = &mut node.kind else { return Ok(self.none) };
        exp.info.expected = Some(self.types.add(w, TypeKind::BooleanContext));
        self.visit(exp)?;
        self.begin_scope();
        let ew = exp.w();
        self.apply_facts(ew, exp.info.known.as_ref())?;
        self.visit(body)?;
        self.end_scope()?;
        Ok(self.none)
    }

    /// `repeat ... until ...`, whose condition sees the body's variables.
    pub fn visit_repeat(&mut self, node: &mut Node) -> Result<TypeId, Error> {
        let w = node.w();
        let widen = self.unions_to_widen(Some(node));
        self.widen_unions(widen)?;
        let Kind::Repeat { body, exp } = &mut node.kind else { return Ok(self.none) };
        exp.info.expected = Some(self.types.add(w, TypeKind::BooleanContext));
        self.visit_statements(body, false)?;
        self.visit(exp)?;
        self.end_scope()?;
        Ok(self.none)
    }

    /// Block of statements, its scope left open when `end` is false, like
    /// the `statements` callbacks with `is_repeat`.
    pub fn visit_statements(&mut self, node: &mut Node, end: bool) -> Result<TypeId, Error> {
        let Kind::Statements(items) = &mut node.kind else { return Ok(self.none) };
        self.begin_scope();
        for item in items.iter_mut() {
            self.visit(item)?;
        }
        if self.st.len() == 2 {
            self.fail_unresolved_labels(1);
            self.fail_unresolved_nominals();
        }
        if end {
            self.end_scope()?;
        }
        Ok(self.none)
    }
}

impl Checker<'_> {
    /// `for a, b in ... do ... end`, like the `forin` callbacks.
    pub fn visit_forin(&mut self, node: &mut Node) -> Result<TypeId, Error> {
        let w = node.w();
        let widen = self.unions_to_widen(Some(node));
        let Kind::ForIn { vars, exps, body } = &mut node.kind else { return Ok(self.none) };
        self.begin_scope();
        self.visit(vars)?;
        let exptuple = self.visit(exps)?;
        let exps_w = exps.w();
        let exp_nodes: Vec<(Where, Option<TypeId>)> = match &exps.kind {
            Kind::List(_, items) => items.iter().map(|e| (e.w(), e.info.receiver)).collect(),
            _ => Vec::new(),
        };
        let var_nodes: Vec<(Where, String)> = match &vars.kind {
            Kind::List(_, items) => items
                .iter()
                .map(|v| match &v.kind {
                    Kind::Token(_, tk) => (v.w(), tk.clone()),
                    _ => (v.w(), String::new()),
                })
                .collect(),
            _ => Vec::new(),
        };
        let exptypes = self.tuple_items(exptuple);
        let exp1w = exp_nodes.first().map_or(exps_w, |e| e.0);
        if exptypes.is_empty() {
            self.invalid_at(exp1w, "expression in 'for' statement does not return any values", &[]);
        } else {
            self.widen_unions(widen)?;
            let mut args = Vec::new();
            for i in 1..3 {
                match (exp_nodes.get(i), exptypes.get(i)) {
                    (Some(_), Some(&t)) => args.push(t),
                    _ => break,
                }
            }
            let args = self.types.add(exps_w, TypeKind::Tuple { tuple: args, is_va: false });
            let (mut exp1type, _) = self.resolve_for_call(exptypes[0], args, false)?;
            if matches!(self.types[exp1type].kind, TypeKind::Poly { .. }) {
                let wargs: Vec<Where> = exp_nodes.iter().skip(1).take(2).map(|e| e.0).collect();
                let site = super::calls::CallSite {
                    w: exp1w,
                    expected: None,
                    receiver: exp_nodes.first().and_then(|e| e.1),
                    colon: false,
                    wargs,
                    args: Vec::new(),
                    e2_w: exp1w,
                    known: None,
                };
                match self.type_check_function_call(&site, exp1type, args, 0, None, None)?.1 {
                    Some(f) => exp1type = f,
                    None => {
                        self.error(exp1w, "cannot resolve polymorphic function given arguments", &[
                        ])
                    },
                }
            }
            if let TypeKind::Function(f) = self.types[exp1type].kind.clone() {
                let rets = self.tuple_items(f.rets);
                let rets_va =
                    matches!(self.types[f.rets].kind, TypeKind::Tuple { is_va: true, .. });
                let mut last = None;
                for (i, (vw, name)) in var_nodes.iter().enumerate() {
                    let r = match rets.get(i) {
                        Some(&r) => r,
                        None if rets_va && last.is_some() => last.unwrap_or(self.none),
                        None => self.types.add(*vw, TypeKind::Invalid),
                    };
                    self.add_var(Some(DeclNode::var(*vw, name)), name, r, None, None)?;
                    last = Some(r);
                }
                if !rets_va && var_nodes.len() > rets.len() {
                    let at = var_nodes[rets.len()].0;
                    let n = if rets.len() == 1 {
                        "1 value".to_string()
                    } else {
                        format!("{} values", rets.len())
                    };
                    let msg = format!("too many variables for this iterator; it produces {n}");
                    self.error(at, &msg, &[]);
                }
            } else {
                self.error(exp1w, "expression in for loop does not return an iterator", &[]);
            }
        }
        let _ = w;
        self.visit(body)?;
        self.end_scope()?;
        Ok(self.none)
    }
}
