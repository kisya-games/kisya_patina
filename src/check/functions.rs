use super::{Checker, DeclNode, VarUse, Variable};
use crate::{
    Error,
    ast::{FunctionDef, Kind, Node, TokenKind},
    types::{Function, TypeId, TypeKind, Typedecl, Where},
};

/// Whether `name` is assigned anywhere in `root`, like `assigned_anywhere`.
pub fn assigned_anywhere(name: &str, root: &Node) -> bool {
    crate::stack::grow(|| {
        if let Kind::Assignment { vars, .. } = &root.kind
            && let Kind::List(_, vars) = &vars.kind
            && vars
                .iter()
                .any(|v| matches!(&v.kind, Kind::Token(TokenKind::Variable, tk) if tk == name))
        {
            return true;
        }
        let mut found = false;
        for_each_child(root, &mut |child| found = found || assigned_anywhere(name, child));
        found
    })
}

/// Calls `f` on the child nodes of `node` that `recurse_node` visits.
pub fn for_each_child(node: &Node, f: &mut dyn FnMut(&Node)) {
    let def = |d: &FunctionDef, f: &mut dyn FnMut(&Node)| {
        f(&d.args);
        f(&d.body);
    };
    match &node.kind {
        Kind::Statements(items)
        | Kind::If(items)
        | Kind::List(_, items)
        | Kind::LiteralTable(items) => items.iter().for_each(f),
        Kind::LocalDeclaration { vars, exps, .. } | Kind::GlobalDeclaration { vars, exps, .. } => {
            f(vars);
            if let Some(e) = exps {
                f(e);
            }
        },
        Kind::Assignment { vars, exps } => {
            f(vars);
            f(exps);
        },
        Kind::LocalType { var, value } => {
            f(var);
            f(value);
        },
        Kind::GlobalType { var, value } => {
            f(var);
            if let Some(v) = value {
                f(v);
            }
        },
        Kind::IfBlock { exp, body, .. } => {
            if let Some(e) = exp {
                f(e);
            }
            f(body);
        },
        Kind::While { exp, body } | Kind::Repeat { body, exp } => {
            f(exp);
            f(body);
        },
        Kind::Do { body } => f(body),
        Kind::ForIn { vars, exps, body } => {
            f(vars);
            f(exps);
            f(body);
        },
        Kind::ForNum { var, from, to, step, body } => {
            f(var);
            f(from);
            f(to);
            if let Some(s) = step {
                f(s);
            }
            f(body);
        },
        Kind::Return { exps } => f(exps),
        Kind::LocalFunction { name, def: d } | Kind::GlobalFunction { name, def: d, .. } => {
            f(name);
            def(d, f);
        },
        Kind::RecordFunction { owner, name, def: d, .. } => {
            f(owner);
            f(name);
            def(d, f);
        },
        Kind::Function(d) => def(d, f),
        Kind::LocalMacroexp { name, macrodef } => {
            f(name);
            if let Kind::Macroexp(m) = &macrodef.kind {
                f(&m.args);
                f(&m.exp);
            }
        },
        Kind::Macroexp(m) => {
            f(&m.args);
            f(&m.exp);
        },
        Kind::LiteralTableItem { key, value, .. } => {
            if let crate::ast::TableKey::Long(k) = key {
                f(k);
            }
            f(value);
        },
        Kind::Paren(e) => f(e),
        Kind::Op { e1, e2, .. } => {
            f(e1);
            if let Some(e) = e2 {
                f(e);
            }
        },
        _ => {},
    }
}

impl Checker<'_> {
    /// Widens the narrowed variables, all of them or those assigned in
    /// `node`, like `TypeChecker:widen_all_unions`.
    pub fn widen_all_unions(&mut self, node: Option<&Node>) -> Result<(), Error> {
        let widen = self.unions_to_widen(node);
        self.widen_unions(widen)
    }

    /// Narrowed variables [`Checker::widen_all_unions`] widens, by scope.
    pub fn unions_to_widen(&self, node: Option<&Node>) -> Vec<(usize, String)> {
        let mut out = Vec::new();
        for i in (0..self.st.len()).rev() {
            for name in &self.st[i].narrows {
                if node.is_none_or(|n| assigned_anywhere(name, n)) {
                    out.push((i, name.clone()));
                }
            }
        }
        out
    }

    /// Widens variables found by [`Checker::unions_to_widen`].
    pub fn widen_unions(&mut self, widen: Vec<(usize, String)>) -> Result<(), Error> {
        for (i, name) in widen {
            if i < self.st.len() {
                self.widen_in_scope(i, &name)?;
            }
        }
        Ok(())
    }

    /// Like `TypeChecker:widen_in_scope`.
    pub fn widen_in_scope(&mut self, n: usize, name: &str) -> Result<bool, Error> {
        let Some(&id) = self.st[n].vars.get(name) else { return Ok(false) };
        let v = self.vars[id.0].clone();
        use super::Specialization as S;
        if !matches!(v.is_specialized, Some(S::Narrow | S::NarrowedDeclaration)) {
            return Ok(false);
        }
        if n != self.st.len() - 1 {
            let mut t = v.specialized_from;
            if t.is_none() {
                for i in (0..n).rev() {
                    if let Some(&old) = self.st[i].vars.get(name) {
                        let old = &self.vars[old.0];
                        if let Some(from) = old.specialized_from {
                            t = Some(from);
                            break;
                        } else if matches!(old.is_specialized, None | Some(S::Localizing)) {
                            t = Some(old.t);
                            break;
                        }
                    }
                }
            }
            let Some(t) = t else { return Ok(false) };
            self.add_var(None, name, t, None, Some(S::Widen))?;
            return Ok(true);
        }
        match v.specialized_from {
            Some(from) => {
                let var = &mut self.vars[id.0];
                var.t = from;
                var.specialized_from = None;
                var.is_specialized = None;
            },
            None => {
                self.st[n].vars.shift_remove(name);
            },
        }
        self.st[n].narrows.shift_remove(name);
        Ok(true)
    }

    /// Like `TypeChecker:widen_back_var`.
    pub fn widen_back_var(&mut self, name: &str) -> Result<bool, Error> {
        let mut widened = false;
        for i in (0..self.st.len()).rev() {
            if self.st[i].vars.contains_key(name) {
                if self.widen_in_scope(i, name)? {
                    widened = true;
                } else {
                    break;
                }
            }
        }
        Ok(widened)
    }

    /// `function` type of a function declaration at `w`, generic when it has
    /// type arguments.
    #[allow(clippy::too_many_arguments)]
    fn function_type(
        &mut self,
        w: Where,
        typeargs: &[TypeId],
        min_arity: usize,
        args: TypeId,
        rets: TypeId,
        is_method: bool,
        is_record_function: bool,
    ) -> TypeId {
        let min_arity = if self.feat_arity { min_arity } else { 0 };
        let f = Function { is_method, is_record_function, ..Function::new(args, rets, min_arity) };
        let t = self.types.add(w, TypeKind::Function(f));
        self.wrap_generic_if_typeargs(typeargs, t)
    }

    /// Like `wrap_generic_if_typeargs`.
    pub fn wrap_generic_if_typeargs(&mut self, typeargs: &[TypeId], t: TypeId) -> TypeId {
        if typeargs.is_empty() {
            return t;
        }
        let w = self.types[t].w;
        self.types.add(w, TypeKind::generic(typeargs.to_vec(), t))
    }

    /// Like `TypeChecker:add_internal_function_variables`.
    fn add_internal_function_variables(
        &mut self,
        w: Where,
        typeargs: &[TypeId],
        args: TypeId,
        rets: TypeId,
    ) -> Result<(), Error> {
        let is_va = matches!(self.types[args].kind, TypeKind::Tuple { is_va: true, .. });
        let va = self.types.add(w, if is_va { TypeKind::Any } else { TypeKind::Nil });
        self.add_var(None, "@is_va", va, None, None)?;
        self.add_var(None, "@return", rets, None, None)?;
        for &t in typeargs {
            let TypeKind::Typearg { name, .. } = &self.types[t].kind else { continue };
            let name = name.clone();
            let used = self
                .find_var(&name, VarUse::CheckOnly)
                .is_some_and(|(v, _)| self.vars[v.0].used_as_type);
            if !used {
                let tw = self.types[t].w;
                self.error(tw, "type argument '%s' is not used in function signature", &[t]);
            }
        }
        Ok(())
    }

    /// Leaves the scope of a function, like `TypeChecker:end_function_scope`.
    fn end_function_scope(&mut self) -> Result<(), Error> {
        let top = self.st.len() - 1;
        self.fail_unresolved_labels(top);
        self.end_scope()
    }

    /// Visits type arguments, arguments and return types of a function,
    /// returning the argument tuple.
    fn visit_signature(&mut self, def: &mut FunctionDef) -> Result<TypeId, Error> {
        for &ta in &def.typeargs {
            self.visit_type(ta)?;
        }
        let args = self.visit(&mut def.args)?;
        self.visit_type(def.rets)?;
        Ok(args)
    }

    /// `local function`.
    pub fn visit_local_function(&mut self, node: &mut Node) -> Result<TypeId, Error> {
        let w = node.w();
        let Kind::LocalFunction { name, def } = &mut node.kind else { return Ok(self.none) };
        let name = token(name);
        self.widen_all_unions(None)?;
        self.begin_scope();
        let args = self.visit_signature(def)?;
        self.add_internal_function_variables(w, &def.typeargs, args, def.rets)?;
        let rec = self.function_type(w, &def.typeargs, def.min_arity, args, def.rets, false, false);
        self.add_var(None, &name, rec, None, None)?;
        self.visit(&mut def.body)?;
        self.end_function_scope()?;
        let t = self.function_type(w, &def.typeargs, def.min_arity, args, def.rets, false, false);
        self.add_var(
            Some(DeclNode { w, name: name.clone(), is_function: true }),
            &name,
            t,
            None,
            None,
        )?;
        Ok(t)
    }

    /// `function f()` and `global function f()`.
    pub fn visit_global_function(&mut self, node: &mut Node) -> Result<TypeId, Error> {
        let w = node.w();
        let Kind::GlobalFunction { name, def, implicit } = &mut node.kind else {
            return Ok(self.none);
        };
        let name = token(name);
        self.widen_all_unions(None)?;
        self.begin_scope();
        let mut predeclared = false;
        if *implicit {
            match self.find_var_type(&name, VarUse::Use) {
                Some((Some(t), _)) => {
                    if matches!(self.types[t].kind, TypeKind::Function(_)) {
                        predeclared = true;
                    } else {
                        let msg = format!("cannot declare function: type of {name} is %s");
                        self.error(w, &msg, &[t]);
                    }
                },
                _ => {
                    self.error(w, "functions need an explicit 'local' or 'global' annotation", &[])
                },
            }
        }
        let args = self.visit_signature(def)?;
        self.add_internal_function_variables(w, &def.typeargs, args, def.rets)?;
        let rec = self.function_type(w, &def.typeargs, def.min_arity, args, def.rets, false, false);
        self.add_var(None, &name, rec, None, None)?;
        self.visit(&mut def.body)?;
        self.end_function_scope()?;
        if !predeclared {
            let t =
                self.function_type(w, &def.typeargs, def.min_arity, args, def.rets, false, false);
            self.add_global(&DeclNode::var(w, &name), &name, t, None, false)?;
        }
        Ok(self.none)
    }

    /// `function() ... end`.
    pub fn visit_function(&mut self, node: &mut Node) -> Result<TypeId, Error> {
        let w = node.w();
        let expected = node.info.expected;
        self.widen_all_unions(Some(node))?;
        let Kind::Function(def) = &mut node.kind else { return Ok(self.none) };
        self.begin_scope();
        if let Some(e) = expected
            && let TypeKind::Function(f) = &self.types[e].kind
        {
            let exp_args = self.tuple_items(f.args);
            if let Kind::List(_, args) = &mut def.args.kind {
                for (arg, t) in args.iter_mut().zip(exp_args) {
                    arg.info.expected = Some(t);
                }
            }
        }
        let args = self.visit_signature(def)?;
        self.add_internal_function_variables(w, &def.typeargs, args, def.rets)?;
        self.visit(&mut def.body)?;
        self.end_function_scope()?;
        Ok(self.function_type(w, &def.typeargs, def.min_arity, args, def.rets, false, false))
    }

    /// Function argument, like the `argument` callback.
    pub fn visit_argument(&mut self, node: &Node) -> Result<TypeId, Error> {
        let w = node.w();
        let Kind::Argument { name, argtype, .. } = &node.kind else { return Ok(self.none) };
        let mut t = match argtype {
            Some(a) => self.visit_type(*a)?,
            None => match node.info.expected {
                Some(e) if name == "self" => e,
                _ => self.types.add(w, TypeKind::Any),
            },
        };
        if name == "..." {
            t = self.types.add(w, TypeKind::Tuple { tuple: vec![t], is_va: true });
        }
        let id = self.add_var(Some(DeclNode::var(w, name)), name, t, None, None)?;
        self.vars[id.0].is_func_arg = true;
        Ok(t)
    }

    /// `function rec.f()` and `function rec:m()`.
    pub fn visit_record_function(&mut self, node: &mut Node) -> Result<TypeId, Error> {
        let w = node.w();
        let Kind::RecordFunction { owner, name, is_method, def } = &mut node.kind else {
            return Ok(self.none);
        };
        let is_method = *is_method;
        let fname = token(name);
        self.widen_all_unions(None)?;
        self.begin_scope();
        for &ta in &def.typeargs {
            self.visit_type(ta)?;
        }
        let owner_t = self.visit(owner)?;
        let rt = self.resolve_typedecl(owner_t);
        let rtype = self.structural(rt)?;
        if let TypeKind::Generic { typeargs, .. } = self.types[rtype].kind.clone() {
            for ta in typeargs {
                let TypeKind::Typearg { name, constraint } = self.types[ta].kind.clone() else {
                    continue;
                };
                let tw = self.types[ta].w;
                let t = self.types.add(tw, TypeKind::Typearg { name: name.clone(), constraint });
                self.add_var(None, &name, t, None, None)?;
            }
        }
        let args = self.visit(&mut def.args)?;
        self.visit_type(def.rets)?;
        self.record_function_before_statements(w, owner, &fname, is_method, def, owner_t, args)?;
        self.visit(&mut def.body)?;
        self.end_function_scope()?;
        Ok(self.none)
    }

    /// `before_statements` of `record_function`; `false` when it bailed out
    /// early, like the `return`s of `tl`.
    #[allow(clippy::too_many_arguments)]
    fn record_function_before_statements(
        &mut self,
        w: Where,
        owner: &Node,
        fname: &str,
        is_method: bool,
        def: &FunctionDef,
        owner_t: TypeId,
        args: TypeId,
    ) -> Result<bool, Error> {
        let rt = self.resolve_typedecl(owner_t);
        let mut rtype = self.structural(rt)?;
        if let TypeKind::Generic { t, .. } = &self.types[rtype].kind {
            rtype = *t;
        }
        if let Err(e) = self.ensure_not_abstract(owner_t) {
            self.error(w, &e, &[]);
        }
        if matches!(self.types[rtype].kind, TypeKind::Emptytable { .. }) {
            self.types[rtype].kind = TypeKind::Record(crate::types::RecordLike::default());
            self.types[rtype].typeid = self.types.new_typeid();
        }
        if self.types[rtype].kind.record_like().is_none() {
            self.error(w, "not a record: %s", &[rtype]);
            return Ok(false);
        }
        let selftype = self.get_self_type(owner)?;
        if is_method {
            let Some(selftype) = selftype else {
                self.error(w, "could not resolve type of self", &[]);
                return Ok(false);
            };
            let self_t = self.types.add(w, TypeKind::SelfType { display_type: Some(selftype) });
            if let TypeKind::Tuple { tuple, .. } = &mut self.types[args].kind
                && let Some(first) = tuple.first_mut()
            {
                *first = self_t;
            }
            self.add_var(None, "self", selftype, None, None)?;
            let decl = self.types.add(
                w,
                TypeKind::Typedecl(Typedecl {
                    def: selftype,
                    closed: false,
                    is_alias: false,
                    is_nested_alias: false,
                }),
            );
            self.add_var(None, "@self", decl, None, None)?;
        }
        let mut fn_type =
            self.function_type(w, &def.typeargs, def.min_arity, args, def.rets, is_method, true);
        let (open_t, open_v, owner_name) = self.find_record_to_extend(owner)?;
        let open_k = format!("{owner_name}.{fname}");
        let existing =
            self.types[rtype].kind.record_like().and_then(|r| r.fields.get(fname).copied());
        match existing {
            Some(rfield) => {
                let rfield = self.structural(rfield)?;
                if open_v.is_some_and(|v| self.vars[v.0].implemented.contains(&open_k)) {
                    self.redeclaration_warning(w, fname, "function", None);
                }
                if matches!(self.types[fn_type].kind, TypeKind::Generic { .. })
                    && !matches!(self.types[rfield].kind, TypeKind::Generic { .. })
                {
                    self.begin_scope();
                    if let Some(applied) = self.apply_generic(w, fn_type, None)? {
                        fn_type = applied;
                    }
                    self.end_scope()?;
                }
                let (ok, errs) = self.same_type(fn_type, rfield)?;
                if !ok {
                    if matches!(self.types[rfield].kind, TypeKind::Poly { .. }) {
                        self.add_prefixing(
                            Some(w),
                            errs,
                            "type signature does not match declaration: field has multiple function definitions (such polymorphic declarations are intended for Lua module interoperability): ",
                        );
                        return Ok(false);
                    }
                    let shortname = match selftype {
                        Some(s) => self.show(s),
                        None => owner_name.clone(),
                    };
                    let msg = format!(
                        "type signature of '{fname}' does not match its declaration in {shortname}: "
                    );
                    self.add_prefixing(Some(w), errs, &msg);
                    return Ok(false);
                }
            },
            None => {
                let open_t = open_t.map(|t| match &self.types[t].kind {
                    TypeKind::Generic { t, .. } => *t,
                    _ => t,
                });
                if Some(rtype) == open_t {
                    if let Some(r) = self.types[rtype].kind.record_like_mut() {
                        r.fields.insert(fname.to_string(), fn_type);
                    }
                } else {
                    let msg = format!(
                        "cannot add undeclared function '{fname}' outside of the scope where '{owner_name}' was originally declared"
                    );
                    self.error(w, &msg, &[]);
                    return Ok(false);
                }
            },
        }
        if let Some(v) = open_v {
            self.vars[v.0].implemented.insert(open_k);
        }
        self.add_internal_function_variables(w, &def.typeargs, args, def.rets)?;
        Ok(true)
    }

    /// Definition of a declaration type, like `resolve_typedecl`.
    pub fn resolve_typedecl(&self, t: TypeId) -> TypeId {
        match &self.types[t].kind {
            TypeKind::Typedecl(decl) => decl.def,
            _ => t,
        }
    }

    /// Like `TypeChecker:find_record_to_extend`.
    fn find_record_to_extend(
        &mut self,
        exp: &Node,
    ) -> Result<(Option<TypeId>, Option<super::VarId>, String), Error> {
        match &exp.kind {
            Kind::Token(TokenKind::TypeIdentifier, tk) => {
                let Some((v, _)) = self.find_var(tk, VarUse::Use) else {
                    return Ok((None, None, tk.clone()));
                };
                let t = self.vars[v.0].t;
                if let TypeKind::Typedecl(decl) = &self.types[t].kind {
                    if decl.closed {
                        return Ok((None, None, tk.clone()));
                    }
                    return Ok((Some(decl.def), Some(v), tk.clone()));
                }
                Ok((Some(t), Some(v), tk.clone()))
            },
            Kind::Op { e1, e2: Some(e2), .. } => {
                let (t, v, rname) = self.find_record_to_extend(e1)?;
                let fname = token(e2);
                let dname = format!("{rname}.{fname}");
                let Some(t) = t else { return Ok((None, None, dname)) };
                let Some(r) = self.types[t].kind.record_like() else {
                    return Ok((None, None, dname));
                };
                let mut ft = r.fields.get(&fname).copied();
                if let Some(f) = ft
                    && let TypeKind::Typedecl(decl) = &self.types[f].kind
                {
                    ft = match &self.types[decl.def].kind {
                        TypeKind::Nominal(n) => n.resolved,
                        _ => Some(decl.def),
                    };
                }
                Ok((ft, v, dname))
            },
            _ => Ok((None, None, String::new())),
        }
    }

    /// Like `TypeChecker:get_self_type`.
    fn get_self_type(&mut self, exp: &Node) -> Result<Option<TypeId>, Error> {
        match &exp.kind {
            Kind::Token(TokenKind::TypeIdentifier, tk) => {
                let Some((Some(t), _)) = self.find_var_type(tk, VarUse::Use) else {
                    return Ok(None);
                };
                if matches!(self.types[t].kind, TypeKind::Typedecl(_)) {
                    return Ok(Some(self.typedecl_to_nominal(exp.w(), tk, t, None)));
                }
                Ok(Some(t))
            },
            Kind::Op { e1, e2: Some(e2), .. } => {
                let Some(t) = self.get_self_type(e1)? else { return Ok(None) };
                let key = token(e2);
                if let TypeKind::Nominal(n) = &self.types[t].kind {
                    if let Some(found) = n.found
                        && let TypeKind::Typedecl(decl) = &self.types[found].kind
                        && let Some(&ft) =
                            self.types[decl.def].kind.record_like().and_then(|r| r.fields.get(&key))
                    {
                        let is_decl = matches!(self.types[ft].kind, TypeKind::Typedecl(_));
                        if let TypeKind::Nominal(n) = &mut self.types[t].kind {
                            n.names.push(key);
                            if is_decl {
                                n.found = Some(ft);
                            }
                        }
                        if !is_decl {
                            return Ok(None);
                        }
                    }
                    return Ok(Some(t));
                }
                if let Some(r) = self.types[t].kind.record_like() {
                    return Ok(r.fields.get(&key).copied());
                }
                Ok(Some(t))
            },
            _ => Ok(None),
        }
    }

    /// `return`, like the `return` callbacks.
    pub fn visit_return(&mut self, node: &mut Node) -> Result<TypeId, Error> {
        let w = node.w();
        node.info.block_returns = true;
        let Kind::Return { exps } = &mut node.kind else { return Ok(self.none) };
        if let Some((Some(rets), _)) = self.find_var_type("@return", VarUse::Use)
            && let TypeKind::Tuple { tuple, .. } = &self.types[rets].kind
        {
            let tuple = tuple.clone();
            if let Kind::List(_, items) = &mut exps.kind {
                for (exp, t) in items.iter_mut().zip(tuple) {
                    exp.info.expected = Some(t);
                }
            }
        }
        let got = self.visit(exps)?;
        let got_t = self.tuple_items(got);
        let expected = match self.find_var_type("@return", VarUse::Use) {
            Some((Some(t), _)) => t,
            _ => {
                let module_type = self.resolve_tuple(got);
                self.module_type = if matches!(self.types[module_type].kind, TypeKind::Nominal(_)) {
                    self.resolve_nominal(module_type)?;
                    match &self.types[module_type].kind {
                        TypeKind::Nominal(n) => n.resolved,
                        _ => None,
                    }
                } else {
                    Some(self.drop_constant_value(module_type))
                };
                let expected = self.infer_at(w, got)?;
                self.vars.push(Variable::new(expected, None, None));
                let id = super::VarId(self.vars.len() - 1);
                self.st[1].vars.insert("@return".to_string(), id);
                expected
            },
        };
        let expected_t = self.tuple_items(expected);
        let mut what = "in return value".to_string();
        if let Some(iw) = self.types[expected].inferred_at {
            what.push_str(&super::show::inferred_msg(&self.types, iw, ""));
        }
        let expected_va = matches!(self.types[expected].kind, TypeKind::Tuple { is_va: true, .. });
        let vatype = if expected_va { expected_t.last().copied() } else { None };
        if got_t.len() > expected_t.len() && vatype.is_none() {
            let msg = format!(
                "{what}: excess return values, expected {} %s, got {} %s",
                expected_t.len(),
                got_t.len()
            );
            self.error(w, &msg, &[expected, got]);
        }
        let items: Vec<(Where, Option<(&'static str, Where)>)> = match &exps.kind {
            Kind::List(_, items) => items
                .iter()
                .map(|e| {
                    let discarded = match &e.kind {
                        Kind::Op { op, e2: Some(e2), .. }
                            if (op.op == "and" || op.op == "or") && e.info.discarded_tuple =>
                        {
                            Some((op.op, e2.w()))
                        },
                        _ => None,
                    };
                    (e.w(), discarded)
                })
                .collect(),
            _ => Vec::new(),
        };
        if expected_t.len() > 1
            && items.len() == 1
            && let Some((op, e2w)) = items[0].1
        {
            let msg = format!(
                "additional return values are being discarded due to '{op}' expression; suggest parentheses if intentional"
            );
            self.warning("hint", e2w, msg);
        }
        let exps_w = exps.w();
        for (i, &g) in got_t.iter().enumerate() {
            let Some(e) = expected_t.get(i).copied().or(vatype) else { continue };
            let e = self.resolve_tuple(e);
            let at = items.get(i).map_or(exps_w, |x| x.0);
            self.assert_is_a(at, g, e, Some(&what), None)?;
        }
        Ok(self.none)
    }

    /// `for i = a, b, c do ... end`.
    pub fn visit_fornum(&mut self, node: &mut Node) -> Result<TypeId, Error> {
        let widen = self.unions_to_widen(Some(node));
        let Kind::ForNum { var, from, to, step, body } = &mut node.kind else {
            return Ok(self.none);
        };
        let from_t = self.visit(from)?;
        let to_t = self.visit(to)?;
        let step_t = match step {
            Some(s) => Some(self.visit(s)?),
            None => None,
        };
        self.widen_unions(widen)?;
        self.begin_scope();
        let ft = self.resolve_tuple(from_t);
        let ft = self.structural(ft)?;
        let tt = self.resolve_tuple(to_t);
        let tt = self.structural(tt)?;
        let st = match step_t {
            Some(s) => Some(self.structural(s)?),
            None => None,
        };
        let is_int = |c: &Self, t: TypeId| matches!(c.types[t].kind, TypeKind::Integer);
        let integer = is_int(self, ft) && is_int(self, tt) && st.is_none_or(|s| is_int(self, s));
        let vw = var.w();
        let name = token(var);
        let t = self.types.add(vw, if integer { TypeKind::Integer } else { TypeKind::Number });
        self.add_var(Some(DeclNode::var(vw, &name)), &name, t, None, None)?;
        self.visit(body)?;
        self.end_scope()?;
        Ok(self.none)
    }

    /// `::label::`
    pub fn visit_label(&mut self, node: &Node) -> Result<TypeId, Error> {
        let w = node.w();
        let Kind::Label(label) = &node.kind else { return Ok(self.none) };
        self.widen_all_unions(None)?;
        let top = self.st.len() - 1;
        if self.st[top].labels.contains_key(label) {
            let msg = format!("label '{label}' already defined");
            self.error(w, &msg, &[]);
        } else {
            self.st[top].labels.insert(label.clone(), (w, false));
        }
        if self.st[top].pending_labels.shift_remove(label).is_some()
            && let Some(l) = self.st[top].labels.get_mut(label)
        {
            l.1 = true;
        }
        Ok(self.none)
    }

    /// `goto label`
    pub fn visit_goto(&mut self, node: &Node) -> Result<TypeId, Error> {
        let w = node.w();
        let Kind::Goto(label) = &node.kind else { return Ok(self.none) };
        for i in (0..self.st.len()).rev() {
            if let Some(l) = self.st[i].labels.get_mut(label) {
                l.1 = true;
                return Ok(self.none);
            }
        }
        let top = self.st.len() - 1;
        self.st[top].pending_labels.entry(label.clone()).or_default().push(w);
        Ok(self.none)
    }

    /// Errors for the `goto`s of scope `i` without a label, like
    /// `Errors:fail_unresolved_labels`.
    pub fn fail_unresolved_labels(&mut self, i: usize) {
        let pending: Vec<(String, Vec<Where>)> =
            self.st[i].pending_labels.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        for (name, ws) in pending {
            for w in ws {
                let msg = format!("no visible label '{name}' for goto");
                self.error(w, &msg, &[]);
            }
        }
    }
}

fn token(node: &Node) -> String {
    match &node.kind {
        Kind::Token(_, tk) => tk.clone(),
        _ => String::new(),
    }
}

impl Checker<'_> {
    /// `local macroexp f(...) ... end`, like the `local_macroexp` callbacks.
    pub fn visit_local_macroexp(&mut self, node: &mut Node) -> Result<TypeId, Error> {
        let w = node.w();
        let Kind::LocalMacroexp { name, macrodef } = &mut node.kind else { return Ok(self.none) };
        let name = token(name);
        self.widen_all_unions(None)?;
        self.begin_scope();
        let Kind::Macroexp(def) = &mut macrodef.kind else { return Ok(self.none) };
        let args = self.visit(&mut def.args)?;
        self.visit_type(def.rets)?;
        self.visit(&mut def.exp)?;
        self.end_function_scope()?;
        self.check_macroexp_arg_use(macrodef);
        let Kind::Macroexp(def) = &macrodef.kind else { return Ok(self.none) };
        let min_arity = if self.feat_arity { def.min_arity } else { 0 };
        let f = Function {
            macroexp: Some(macrodef.clone()),
            ..Function::new(args, def.rets, min_arity)
        };
        let t = self.types.add(w, TypeKind::Function(f));
        self.add_var(
            Some(DeclNode { w, name: name.clone(), is_function: false }),
            &name,
            t,
            None,
            None,
        )?;
        Ok(t)
    }

    /// Body of a `macroexp` of a record, like the `macroexp` callbacks.
    pub fn visit_macroexp(&mut self, node: &mut Node) -> Result<TypeId, Error> {
        let w = node.w();
        self.widen_all_unions(Some(node))?;
        let Kind::Macroexp(def) = &mut node.kind else { return Ok(self.none) };
        self.begin_scope();
        for &ta in &def.typeargs {
            self.visit_type(ta)?;
        }
        let args = self.visit(&mut def.args)?;
        self.visit_type(def.rets)?;
        self.add_internal_function_variables(w, &def.typeargs, args, def.rets)?;
        self.visit(&mut def.exp)?;
        self.end_function_scope()?;
        let min_arity = if self.feat_arity { def.min_arity } else { 0 };
        let t = self.types.add(w, TypeKind::Function(Function::new(args, def.rets, min_arity)));
        Ok(self.wrap_generic_if_typeargs(&def.typeargs, t))
    }

    /// Errors for arguments used more than once in a macroexp, like
    /// `TypeChecker:check_macroexp_arg_use`.
    pub fn check_macroexp_arg_use(&mut self, macroexp: &Node) {
        let Kind::Macroexp(def) = &macroexp.kind else { return };
        let argnames: Vec<String> = match &def.args.kind {
            Kind::List(_, items) => items
                .iter()
                .filter_map(|a| match &a.kind {
                    Kind::Argument { name, .. } => Some(name.clone()),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        };
        let mut uses = Vec::new();
        collect_arg_uses(&def.exp, &argnames, &mut uses);
        let mut used: Vec<String> = Vec::new();
        for (w, name) in uses {
            if used.contains(&name) {
                let msg = format!("cannot use argument '{name}' multiple times in macroexp");
                self.error(w, &msg, &[]);
            } else {
                used.push(name);
            }
        }
    }
}

/// Uses of the macroexp arguments `argnames` in `node`, in source order.
fn collect_arg_uses(node: &Node, argnames: &[String], uses: &mut Vec<(Where, String)>) {
    crate::stack::grow(|| {
        if let Kind::Token(TokenKind::Variable | TokenKind::Varargs, tk) = &node.kind
            && argnames.contains(tk)
        {
            uses.push((node.w(), tk.clone()));
        }
        for_each_child(node, &mut |c| collect_arg_uses(c, argnames, uses));
    })
}
