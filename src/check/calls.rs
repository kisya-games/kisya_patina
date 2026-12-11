use super::{Checker, PendingError, Scope, VarUse, relations::Variance};
use crate::{
    Error,
    types::{TypeId, TypeKind, Typedecl, Where},
};

/// What a call looks like at its call site, the parts of the `@funcall`
/// node `type_check_function_call` reads.
#[derive(Debug, Clone)]
pub struct CallSite {
    /// Position of the call.
    pub w: Where,
    /// Type the context expects of the call.
    pub expected: Option<TypeId>,
    /// Receiver of the callee when it is `a.f` or `a:f`.
    pub receiver: Option<TypeId>,
    /// Whether the callee is `a:f`.
    pub colon: bool,
    /// Positions of the argument expressions.
    pub wargs: Vec<Where>,
    /// The argument expressions.
    pub args: Vec<super::specials::ArgNode>,
    /// Position of the argument list.
    pub e2_w: Where,
    /// What the call being true tells, set by `assert`.
    pub known: Option<crate::ast::Fact>,
}

/// How a function is called, like `CallMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CallMode {
    Method,
    Plain,
    TypeDot,
}

impl Checker<'_> {
    pub fn begin_scope_transaction(&mut self) { self.st.push(Scope::default()); }

    pub fn rollback_scope_transaction(&mut self) {
        if let Some(scope) = self.st.last_mut() {
            scope.vars.clear();
        }
    }

    pub fn commit_scope_transaction(&mut self) {
        let Some(scope) = self.st.pop() else { return };
        if let Some(next) = self.st.last_mut() {
            for (name, var) in scope.vars {
                next.vars.insert(name, var);
            }
        }
    }

    /// Like `TypeChecker:type_check_funcall`.
    pub fn type_check_funcall(
        &mut self,
        site: &mut CallSite,
        a: TypeId,
        b: TypeId,
    ) -> Result<TypeId, Error> {
        self.type_check_funcall_delta(site, a, b, 0)
    }

    /// [`Checker::type_check_funcall`] with an argument shift.
    pub fn type_check_funcall_delta(
        &mut self,
        site: &mut CallSite,
        a: TypeId,
        b: TypeId,
        mut argdelta: i64,
    ) -> Result<TypeId, Error> {
        if site.colon {
            if let (Some(r), TypeKind::Tuple { tuple, .. }) =
                (site.receiver, &mut self.types[b].kind)
            {
                tuple.insert(0, r);
            }
            argdelta = -1;
        }
        if let Some(special) = self.special_of(a) {
            return self.special_call(special, site, a, b, argdelta);
        }
        Ok(self.type_check_function_call(site, a, b, argdelta, None, None)?.0)
    }

    fn special_of(&self, mut t: TypeId) -> Option<crate::types::Special> {
        if let TypeKind::Poly { types } = &self.types[t].kind {
            t = types[0];
        }
        if let TypeKind::Generic { t: inner, .. } = &self.types[t].kind {
            t = *inner;
        }
        match &self.types[t].kind {
            TypeKind::Function(f) => f.special,
            _ => None,
        }
    }

    /// Like `TypeChecker:type_check_function_call`: the return types and the
    /// function that matched.
    pub fn type_check_function_call(
        &mut self,
        site: &CallSite,
        mut func: TypeId,
        args: TypeId,
        mut argdelta: i64,
        or_args: Option<TypeId>,
        or_rets: Option<TypeId>,
    ) -> Result<(TypeId, Option<TypeId>), Error> {
        let w = site.w;
        let expected_rets = match site.expected {
            Some(e) if matches!(self.types[e].kind, TypeKind::Tuple { .. }) => e,
            e => {
                self.types.add(w, TypeKind::Tuple { tuple: e.into_iter().collect(), is_va: false })
            },
        };
        self.begin_scope_transaction();
        let mut generic_typeargs = None;
        if matches!(self.types[func].kind, TypeKind::Generic { .. }) {
            let (applied, typeargs) = self.apply_generic_full(w, func, None)?;
            match applied {
                Some(f) => func = f,
                None => return self.unsupported("failed generic application", w),
            }
            generic_typeargs = Some(typeargs);
        }
        let mut is_method = argdelta == -1;
        if !matches!(self.types[func].kind, TypeKind::Function(_) | TypeKind::Poly { .. }) {
            (func, is_method) = self.resolve_for_call(func, args, is_method)?;
            if is_method {
                argdelta = -1;
            }
        }
        let cm = self.call_mode(site, is_method);
        let (f, ret, errs) = match &self.types[func].kind {
            TypeKind::Poly { .. } => {
                let (f, ret, errs) = self.check_poly_call(
                    site,
                    func,
                    args,
                    expected_rets,
                    cm,
                    argdelta,
                    or_args,
                    or_rets,
                )?;
                (f, ret, errs)
            },
            TypeKind::Function(fun) => {
                let rets = or_rets.unwrap_or(fun.rets);
                let (_, errs) = self.check_call(
                    site,
                    func,
                    args,
                    Some(expected_rets),
                    cm,
                    argdelta,
                    or_args,
                    or_rets,
                )?;
                (Some(func), rets, errs)
            },
            _ => {
                let ret = self.invalid_at(w, "not a function: %s", &[func]);
                (None, ret, Vec::new())
            },
        };
        for e in errs {
            self.errors.push((e.at.unwrap_or(w), e.msg));
        }
        if let Some(typeargs) = generic_typeargs {
            self.mark_invalid_typeargs(&typeargs)?;
        }
        self.commit_scope_transaction();
        let ret = self.assert_resolved_typevars_at(w, ret)?;
        if let Some(f) = f
            && let TypeKind::Function(fun) = &self.types[f].kind
            && let Some(m) = &fun.macroexp
        {
            self.last_expansion = Some((w, m.clone(), is_method));
        }
        Ok((ret, f))
    }

    fn call_mode(&self, site: &CallSite, is_method: bool) -> CallMode {
        if is_method {
            return CallMode::Method;
        }
        if let Some(r) = site.receiver
            && let TypeKind::Nominal(n) = &self.types[r].kind
            && let Some(res) = n.resolved
            && matches!(self.types[res].kind, TypeKind::Typedecl(_))
        {
            return CallMode::TypeDot;
        }
        CallMode::Plain
    }

    fn mark_invalid_typeargs(&mut self, typeargs: &[TypeId]) -> Result<(), Error> {
        for &a in typeargs {
            let TypeKind::Typearg { name, constraint } = self.types[a].kind.clone() else {
                continue;
            };
            if matches!(self.find_var_type(&name, VarUse::Use), Some((Some(_), _))) {
                continue;
            }
            let t = match constraint {
                Some(c) => c,
                None => {
                    let w = self.types[a].w;
                    self.types.add(w, TypeKind::UnresolvableTypearg { name: name.clone() })
                },
            };
            self.add_var(None, &name, t, None, None)?;
        }
        Ok(())
    }

    /// Like `TypeChecker:resolve_for_call`; may add the callee to `args`
    /// when calling through `__call`.
    pub fn resolve_for_call(
        &mut self,
        func: TypeId,
        args: TypeId,
        mut is_method: bool,
    ) -> Result<(TypeId, bool), Error> {
        let mut func = self.structural(func)?;
        if matches!(self.types[func].kind, TypeKind::Generic { .. }) {
            let w = self.types[func].w;
            match self.apply_generic(w, func, None)? {
                Some(f) => func = f,
                None => return self.unsupported("failed generic application", w),
            }
        }
        match self.types[func].kind.clone() {
            TypeKind::Function(_) | TypeKind::Poly { .. } => return Ok((func, is_method)),
            TypeKind::Union { types } => {
                if let Some(call) = self.same_call_mt_in_all_union_entries(func, &types)? {
                    if let TypeKind::Tuple { tuple, .. } = &mut self.types[args].kind {
                        tuple.insert(0, types[0]);
                    }
                    return Ok((call, true));
                }
            },
            TypeKind::Typedecl(decl) => return self.resolve_for_call(decl.def, args, is_method),
            k => {
                if let Some(call) =
                    k.record_like().and_then(|r| r.meta_fields.as_ref()?.get("__call").copied())
                {
                    if let TypeKind::Tuple { tuple, .. } = &mut self.types[args].kind {
                        tuple.insert(0, func);
                    }
                    func = self.structural(call)?;
                    is_method = true;
                }
            },
        }
        if matches!(self.types[func].kind, TypeKind::Generic { .. }) {
            let w = self.types[func].w;
            match self.apply_generic(w, func, None)? {
                Some(f) => func = f,
                None => return self.unsupported("failed generic application", w),
            }
        }
        Ok((func, is_method))
    }

    /// Like `check_call`.
    #[allow(clippy::too_many_arguments)]
    fn check_call(
        &mut self,
        site: &CallSite,
        f: TypeId,
        args: TypeId,
        expected_rets: Option<TypeId>,
        cm: CallMode,
        argdelta: i64,
        or_args: Option<TypeId>,
        or_rets: Option<TypeId>,
    ) -> Result<(bool, Vec<PendingError>), Error> {
        let w = site.w;
        let TypeKind::Function(fun) = self.types[f].kind.clone() else {
            return Ok((false, Vec::new()));
        };
        let arg_items = self.tuple_items(args);
        let arg1 = arg_items.first().copied();
        if cm == CallMode::Method
            && let Some(arg1) = arg1
        {
            let selftype = match self.types[arg1].kind {
                TypeKind::SelfType { .. } => self.type_of_self(self.types[arg1].w),
                _ => arg1,
            };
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
        let fargs_t = or_args.unwrap_or(fun.args);
        let fargs = self.tuple_items(fargs_t);
        if fun.is_method && self.is_method_mismatch(w, arg1, fargs.first().copied(), cm)? {
            return Ok((false, Vec::new()));
        }
        let given = arg_items.len();
        let wanted = fargs.len();
        let min_arity = if self.feat_arity { fun.min_arity } else { 0 };
        let fargs_va = matches!(self.types[fargs_t].kind, TypeKind::Tuple { is_va: true, .. });
        if given < min_arity || (given > wanted && !fargs_va) {
            let msg = format!(
                "wrong number of arguments (given {given}, expects {})",
                self.show_arity(f)
            );
            return Ok((false, vec![PendingError { foreign: false, at: Some(w), msg }]));
        }
        self.check_args_rets(site, f, args, expected_rets, argdelta, or_args, or_rets)
    }

    fn is_method_mismatch(
        &mut self,
        w: Where,
        arg1: Option<TypeId>,
        farg1: Option<TypeId>,
        cm: CallMode,
    ) -> Result<bool, Error> {
        let Some(farg1) = farg1 else { return Ok(false) };
        if cm == CallMode::Method {
            return Ok(false);
        }
        let ok = match arg1 {
            Some(a) => self.is_a(a, farg1)?.0,
            None => false,
        };
        if !ok {
            self.error(w, "invoked method as a regular function: use ':' instead of '.'", &[]);
            return Ok(true);
        }
        if cm == CallMode::Plain {
            self.warning(
                "hint",
                w,
                "invoked method as a regular function: consider using ':' instead of '.'".into(),
            );
        }
        Ok(false)
    }

    /// Like `check_args_rets`.
    #[allow(clippy::too_many_arguments)]
    fn check_args_rets(
        &mut self,
        site: &CallSite,
        f: TypeId,
        args: TypeId,
        expected_rets: Option<TypeId>,
        argdelta: i64,
        or_args: Option<TypeId>,
        or_rets: Option<TypeId>,
    ) -> Result<(bool, Vec<PendingError>), Error> {
        let w = site.w;
        let TypeKind::Function(fun) = self.types[f].kind.clone() else {
            return Ok((false, Vec::new()));
        };
        let fargs = or_args.unwrap_or(fun.args);
        let frets = or_rets.unwrap_or(fun.rets);
        let mut from = 1;
        if argdelta == -1 {
            from = 2;
            let mut errs = Vec::new();
            let first = self.tuple_items(fargs).first().copied();
            let arg1 = self.tuple_items(args).first().copied();
            if let (Some(first), Some(arg1)) = (first, arg1)
                && !matches!(self.types[first].kind, TypeKind::SelfType { .. })
                && !self.arg_check(
                    Some(w),
                    &mut errs,
                    first,
                    arg1,
                    Variance::Contravariant,
                    "self",
                    None,
                )?
            {
                return Ok((false, errs));
            }
        }
        let mut rets_ok = true;
        if let Some(er) = expected_rets {
            let er = self.infer_at(w, er)?;
            self.infer_emptytables(w, &[], er, frets, 0)?;
            rets_ok = self
                .check_func_type_list(w, &[], frets, er, 1, 0, Variance::Covariant, "return")?
                .0;
        }
        let (args_ok, args_errs) = self.check_func_type_list(
            w,
            &site.wargs,
            fargs,
            args,
            from,
            argdelta,
            Variance::Contravariant,
            "argument",
        )?;
        if !args_ok || !rets_ok {
            return Ok((false, args_errs));
        }
        self.infer_emptytables(w, &site.wargs, args, fargs, argdelta)?;
        Ok((true, Vec::new()))
    }

    /// Like `check_func_type_list`; positions are looked up in `wheres`
    /// counting from 1.
    #[allow(clippy::too_many_arguments)]
    fn check_func_type_list(
        &mut self,
        w: Where,
        wheres: &[Where],
        xs: TypeId,
        ys: TypeId,
        from: usize,
        delta: i64,
        v: Variance,
        mode: &str,
    ) -> Result<(bool, Vec<PendingError>), Error> {
        let mut errs = Vec::new();
        let xt = self.tuple_items(xs);
        let yt = self.tuple_items(ys);
        let xs_va = matches!(self.types[xs].kind, TypeKind::Tuple { is_va: true, .. });
        let ys_va = matches!(self.types[ys].kind, TypeKind::Tuple { is_va: true, .. });
        for i in from..=xt.len().max(yt.len()) {
            let pos = i as i64 + delta;
            let x = match xt.get(i - 1) {
                Some(&x) => x,
                None if xs_va && !xt.is_empty() => xt[xt.len() - 1],
                None => self.types.add(w, TypeKind::Nil),
            };
            let y = match yt.get(i - 1) {
                Some(&y) => Some(y),
                None if ys_va && !yt.is_empty() => Some(yt[yt.len() - 1]),
                None => None,
            };
            if let Some(y) = y {
                let iw = usize::try_from(pos)
                    .ok()
                    .and_then(|p| p.checked_sub(1))
                    .and_then(|p| wheres.get(p).copied())
                    .unwrap_or(w);
                if !self.arg_check(Some(iw), &mut errs, x, y, v, mode, Some(pos))? {
                    return Ok((false, errs));
                }
            }
        }
        Ok((true, Vec::new()))
    }

    /// Like `infer_emptytables`.
    fn infer_emptytables(
        &mut self,
        w: Where,
        wheres: &[Where],
        xs: TypeId,
        ys: TypeId,
        delta: i64,
    ) -> Result<(), Error> {
        let xt = self.tuple_items(xs);
        let yt = self.tuple_items(ys);
        let ys_va = matches!(self.types[ys].kind, TypeKind::Tuple { is_va: true, .. });
        for (i, &x) in xt.iter().enumerate() {
            if !matches!(self.types[x].kind, TypeKind::Emptytable { .. }) {
                continue;
            }
            let y = yt.get(i).copied().or(if ys_va { yt.last().copied() } else { None });
            let Some(y) = y else { continue };
            let iw = usize::try_from(i as i64 + delta)
                .ok()
                .and_then(|p| wheres.get(p).copied())
                .unwrap_or(w);
            let inferred = self.infer_at(iw, y)?;
            self.infer_emptytable(x, inferred);
            if let TypeKind::Tuple { tuple, .. } = &mut self.types[xs].kind {
                tuple[i] = inferred;
            }
        }
        Ok(())
    }

    /// The function types of a polymorphic function, generic ones applied,
    /// like `TypeChecker:iterate_poly`.
    fn poly_members(&mut self, p: TypeId) -> Result<Vec<TypeId>, Error> {
        let TypeKind::Poly { types } = self.types[p].kind.clone() else { return Ok(Vec::new()) };
        let w = self.types[p].w;
        let mut out = Vec::new();
        for fg in types {
            match self.types[fg].kind {
                TypeKind::Function(_) => out.push(fg),
                TypeKind::Generic { .. } => match self.apply_generic(w, fg, None)? {
                    Some(f) => out.push(f),
                    None => return self.unsupported("failed generic application", w),
                },
                _ => break,
            }
        }
        Ok(out)
    }

    /// Like `check_poly_call`.
    #[allow(clippy::too_many_arguments)]
    fn check_poly_call(
        &mut self,
        site: &CallSite,
        p: TypeId,
        args: TypeId,
        expected_rets: TypeId,
        cm: CallMode,
        argdelta: i64,
        or_args: Option<TypeId>,
        or_rets: Option<TypeId>,
    ) -> Result<(Option<TypeId>, TypeId, Vec<PendingError>), Error> {
        let w = site.w;
        let given = self.tuple_items(args).len();
        let mut tried = Vec::new();
        let mut first_rets = None;
        let mut first_errs: Option<Vec<PendingError>> = None;
        for pass in 1..=3 {
            let members = self.poly_members(p)?;
            for (i, f) in members.into_iter().enumerate() {
                let TypeKind::Function(fun) = self.types[f].kind.clone() else { continue };
                first_rets = first_rets.or(or_rets).or(Some(fun.rets));
                let wanted = self.tuple_items(fun.args).len();
                let min_arity = if self.feat_arity { fun.min_arity } else { 0 };
                let va = matches!(self.types[fun.args].kind, TypeKind::Tuple { is_va: true, .. });
                let fits = match pass {
                    1 => given == wanted,
                    2 => given < wanted && given >= min_arity,
                    _ => va && given > wanted,
                };
                if tried.contains(&i) || !fits {
                    continue;
                }
                let (ok, errs) = self.check_call(
                    site,
                    f,
                    args,
                    Some(expected_rets),
                    cm,
                    argdelta,
                    or_args,
                    or_rets,
                )?;
                if ok {
                    return Ok((Some(f), or_rets.unwrap_or(fun.rets), Vec::new()));
                }
                let rets = or_rets.unwrap_or(fun.rets);
                self.infer_emptytables(w, &site.wargs, rets, rets, argdelta)?;
                self.rollback_scope_transaction();
                first_errs.get_or_insert(errs);
                tried.push(i);
            }
        }
        let first_rets = match first_rets {
            Some(r) => r,
            None => self.types.add(w, TypeKind::Tuple { tuple: Vec::new(), is_va: false }),
        };
        match first_errs {
            Some(errs) => Ok((None, first_rets, errs)),
            None => {
                let mut expects: Vec<String> =
                    self.poly_members(p)?.into_iter().map(|f| self.show_arity(f)).collect();
                expects.sort();
                expects.dedup();
                let msg = format!(
                    "wrong number of arguments (given {given}, expects {})",
                    expects.join(" or ")
                );
                Ok((None, first_rets, vec![PendingError { foreign: false, at: Some(w), msg }]))
            },
        }
    }

    /// Like `TypeChecker:check_metamethod`: the result type of using the
    /// metamethod `method` of `a` or `b`, and which operand has it.
    #[allow(clippy::too_many_arguments)]
    pub fn check_metamethod(
        &mut self,
        w: Where,
        operand_ws: [Option<Where>; 2],
        method: &str,
        a: TypeId,
        b: Option<TypeId>,
        orig_a: TypeId,
        orig_b: Option<TypeId>,
        flipped: bool,
    ) -> Result<Option<(TypeId, usize)>, Error> {
        let meta_of = |c: &Self, t: TypeId, name: &str| {
            c.types[t].kind.record_like().and_then(|r| r.meta_fields.as_ref()?.get(name).copied())
        };
        let has_meta = |c: &Self, t: TypeId| {
            c.types[t].kind.record_like().is_some_and(|r| r.meta_fields.is_some())
        };
        if !has_meta(self, a) && !b.is_some_and(|b| has_meta(self, b)) {
            return Ok(None);
        }
        let mut which = 1;
        let mut metamethod = if method != "__is" { meta_of(self, a, method) } else { None };
        if metamethod.is_none()
            && let Some(b) = b
            && method != "__index"
        {
            metamethod = meta_of(self, b, method);
            which = 2;
        }
        let Some(mm) = metamethod else { return Ok(None) };
        let mut wargs: Vec<Where> = vec![operand_ws[0].unwrap_or(w)];
        let mut tuple = vec![orig_a];
        if let Some(ob) = orig_b
            && method != "__is"
        {
            wargs.push(operand_ws[1].unwrap_or(w));
            tuple.push(ob);
        }
        if flipped && wargs.len() == 2 {
            wargs.swap(0, 1);
        }
        let args = self.types.add(w, TypeKind::Tuple { tuple, is_va: false });
        let mtdelta = match &self.types[mm].kind {
            TypeKind::Function(f) if f.is_method => -1,
            _ => 0,
        };
        let site = CallSite {
            w,
            expected: None,
            receiver: None,
            colon: false,
            wargs,
            args: Vec::new(),
            e2_w: w,
            known: None,
        };
        let (ret, _) = self.type_check_function_call(&site, mm, args, mtdelta, None, None)?;
        let ret = self.resolve_tuple(ret);
        let ret = self.structural(ret)?;
        Ok(Some((ret, which)))
    }
}

impl Checker<'_> {
    /// The `__call` metamethod of the members of a union, when they all take
    /// the same arguments, like
    /// `TypeChecker:same_call_mt_in_all_union_entries`.
    fn same_call_mt_in_all_union_entries(
        &mut self,
        u: TypeId,
        types: &[TypeId],
    ) -> Result<Option<TypeId>, Error> {
        let mut first: Option<(TypeId, TypeId)> = None;
        for &t in types {
            let Some((args, call)) = self.call_mt_args(u, t)? else { return Ok(None) };
            match first {
                None => first = Some((args, call)),
                Some((a1, _)) => {
                    if !self.same_type(a1, args)?.0 {
                        return Ok(None);
                    }
                },
            }
        }
        Ok(first.map(|(_, call)| call))
    }

    /// Arguments after `self` of the `__call` metamethod of `t`.
    fn call_mt_args(&mut self, u: TypeId, t: TypeId) -> Result<Option<(TypeId, TypeId)>, Error> {
        let t = self.structural(t)?;
        let call = self.types[t]
            .kind
            .record_like()
            .and_then(|r| r.meta_fields.as_ref()?.get("__call").copied());
        let Some(call) = call else { return Ok(None) };
        let TypeKind::Function(f) = &self.types[call].kind else { return Ok(None) };
        let rest: Vec<TypeId> = self.tuple_items(f.args).into_iter().skip(1).collect();
        let w = self.types[u].w;
        let args = self.types.add(w, TypeKind::Tuple { tuple: rest, is_va: false });
        Ok(Some((args, call)))
    }
}
