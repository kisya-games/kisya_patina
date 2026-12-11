use std::collections::HashMap;

use super::{Checker, PendingError, VarUse};
use crate::{
    Error,
    types::{Nominal, Type, TypeId, TypeKind, Where},
};

/// What [`Checker::map_type`] replaces, like the `TypeFunctionMap`s of `tl`.
enum Mapper<'a> {
    /// Renames the type arguments `names` apart, like `fresh_typevar_fns`.
    Fresh { names: &'a [String], ctr: u64 },
    /// Replaces type variables by the types bound to them in scope, like
    /// `resolve_typevar_fns`.
    ResolveTypevars { resolved: HashMap<String, TypeId> },
    /// Replaces `self` by a nominal type naming the declaration `decl`, like
    /// the mapper of `TypeChecker:resolve_self`.
    ResolveSelf { name: Option<String>, decl: Option<TypeId> },
}

/// Kinds `map_type` never copies.
fn no_nested(kind: &TypeKind) -> bool {
    matches!(
        kind,
        TypeKind::String { .. }
            | TypeKind::Number
            | TypeKind::Integer
            | TypeKind::Boolean
            | TypeKind::Thread
            | TypeKind::Any
            | TypeKind::Enum { .. }
            | TypeKind::Nil
            | TypeKind::Unknown
    )
}

impl Checker<'_> {
    /// Deep copy of `ty` with some types replaced, like `map_type`; copies
    /// that changed nothing keep the `typeid` of the original.
    fn map_type(
        &mut self,
        mapper: &mut Mapper,
        ty: TypeId,
    ) -> Result<(TypeId, Vec<PendingError>), Error> {
        let mut seen = HashMap::new();
        let mut errs = Vec::new();
        let (copy, _) = self.map_resolve(mapper, &mut seen, &mut errs, ty, true)?;
        if errs.is_empty() {
            Ok((copy, errs))
        } else {
            let w = self.types[ty].w;
            Ok((self.types.add(w, TypeKind::Invalid), errs))
        }
    }

    fn map_fn(&mut self, mapper: &mut Mapper, t: TypeId) -> Result<Option<(TypeId, bool)>, Error> {
        let w = self.types[t].w;
        match mapper {
            Mapper::Fresh { names, .. } => {
                let (name, constraint, is_var) = match &self.types[t].kind {
                    TypeKind::Typevar { name, constraint } => (name.clone(), *constraint, true),
                    TypeKind::Typearg { name, constraint } => (name.clone(), *constraint, false),
                    _ => return Ok(None),
                };
                if !names.contains(&name) {
                    return Ok(Some((t, false)));
                }
                let constraint = match constraint {
                    Some(c) => Some(self.map_resolve_simple(mapper, c)?),
                    None => None,
                };
                let ctr = match mapper {
                    Mapper::Fresh { ctr, .. } => *ctr,
                    Mapper::ResolveTypevars { .. } | Mapper::ResolveSelf { .. } => 0,
                };
                let name = format!("{}@{ctr}", super::show::display_typevar(&name));
                let kind = if is_var {
                    TypeKind::Typevar { name, constraint }
                } else {
                    TypeKind::Typearg { name, constraint }
                };
                Ok(Some((self.types.add(w, kind), true)))
            },
            Mapper::ResolveSelf { name, decl } => {
                if !matches!(self.types[t].kind, TypeKind::SelfType { .. }) {
                    return Ok(None);
                }
                let (name, decl) = (name.clone().unwrap_or_default(), *decl);
                let Some(decl) = decl else { return Ok(Some((t, false))) };
                Ok(Some((self.typedecl_to_nominal(w, &name, decl, None), false)))
            },
            Mapper::ResolveTypevars { .. } => {
                let TypeKind::Typevar { name, .. } = &self.types[t].kind else { return Ok(None) };
                let name = name.clone();
                let Some((Some(rt), _)) = self.find_var_type(&name, VarUse::Use) else {
                    return Ok(Some((t, false)));
                };
                let rt = self.drop_constant_value(rt);
                if let Mapper::ResolveTypevars { resolved } = mapper {
                    resolved.insert(name, rt);
                }
                Ok(Some((rt, true)))
            },
        }
    }

    /// `resolve(t, false)` inside a mapper callback, which `tl` runs with the
    /// `seen` table of the whole mapping; constraints are only names, so a
    /// fresh table gives the same result.
    fn map_resolve_simple(&mut self, mapper: &mut Mapper, t: TypeId) -> Result<TypeId, Error> {
        let mut seen = HashMap::new();
        let mut errs = Vec::new();
        Ok(self.map_resolve(mapper, &mut seen, &mut errs, t, false)?.0)
    }

    fn map_resolve(
        &mut self,
        mapper: &mut Mapper,
        seen: &mut HashMap<TypeId, TypeId>,
        errs: &mut Vec<PendingError>,
        t: TypeId,
        all_same: bool,
    ) -> Result<(TypeId, bool), Error> {
        crate::stack::grow(|| {
            let kind = &self.types[t].kind;
            if no_nested(kind) || matches!(kind, TypeKind::Nominal(n) if n.typevals.is_none()) {
                return Ok((t, all_same));
            }
            if let Some(&s) = seen.get(&t) {
                return Ok((s, all_same));
            }
            if let Some((rt, is_resolved)) = self.map_fn(mapper, t)?
                && rt != t
            {
                if is_resolved {
                    seen.insert(t, rt);
                    return Ok((rt, false));
                }
                return self.map_resolve(mapper, seen, errs, rt, false);
            }
            let orig = self.types[t].clone();
            let copy = self.types.push(Type {
                w: orig.w,
                typeid: 0,
                inferred_at: None,
                needs_compat: false,
                kind: TypeKind::None,
            });
            seen.insert(t, copy);
            let mut same = true;
            let mut go = |c: &mut Self, x: TypeId, same: &mut bool| -> Result<TypeId, Error> {
                let (r, s) = c.map_resolve(mapper, seen, errs, x, *same)?;
                *same = s;
                Ok(r)
            };
            let mut inferred_at = None;
            let kind = match orig.kind {
                TypeKind::Generic { typeargs, t: inner, fresh } => {
                    let mut ct = Vec::new();
                    for ta in typeargs {
                        ct.push(go(self, ta, &mut same)?);
                    }
                    let inner = go(self, inner, &mut same)?;
                    // `fresh` is not copied by `map_type`.
                    let _ = fresh;
                    TypeKind::Generic { typeargs: ct, t: inner, fresh: false }
                },
                TypeKind::Array { elements, .. } => TypeKind::array(go(self, elements, &mut same)?),
                TypeKind::Typearg { name, constraint } => TypeKind::Typearg {
                    name,
                    constraint: match constraint {
                        Some(c) => Some(go(self, c, &mut same)?),
                        None => None,
                    },
                },
                TypeKind::Typevar { name, constraint } => TypeKind::Typevar {
                    name,
                    constraint: match constraint {
                        Some(c) => Some(go(self, c, &mut same)?),
                        None => None,
                    },
                },
                TypeKind::Typedecl(mut decl) => {
                    decl.def = go(self, decl.def, &mut same)?;
                    decl.closed = false;
                    TypeKind::Typedecl(decl)
                },
                TypeKind::Nominal(n) => {
                    let mut typevals = Vec::new();
                    for tv in n.typevals.unwrap_or_default() {
                        typevals.push(go(self, tv, &mut same)?);
                    }
                    TypeKind::Nominal(Nominal {
                        names: n.names,
                        typevals: Some(typevals),
                        found: n.found,
                        resolved: None,
                    })
                },
                TypeKind::Function(mut f) => {
                    f.args = go(self, f.args, &mut same)?;
                    f.rets = go(self, f.rets, &mut same)?;
                    f.maybe_method = false;
                    TypeKind::Function(f)
                },
                TypeKind::Record(r) | TypeKind::Interface(r)
                    if matches!(
                        self.types[t].kind,
                        TypeKind::Record(_) | TypeKind::Interface(_)
                    ) =>
                {
                    let is_record = matches!(self.types[t].kind, TypeKind::Record(_));
                    let mut copy_r = r.clone();
                    copy_r.interfaces_expanded = false;
                    if let Some(e) = r.elements {
                        copy_r.elements = Some(go(self, e, &mut same)?);
                    }
                    if let Some(list) = r.interface_list {
                        let mut out = Vec::new();
                        for v in list {
                            out.push(go(self, v, &mut same)?);
                        }
                        copy_r.interface_list = Some(out);
                    }
                    for (k, v) in r.fields {
                        let v = go(self, v, &mut same)?;
                        copy_r.fields.insert(k, v);
                    }
                    if let Some(meta) = r.meta_fields {
                        let mut out = indexmap::IndexMap::new();
                        for (k, v) in meta {
                            out.insert(k, go(self, v, &mut same)?);
                        }
                        copy_r.meta_fields = Some(out);
                    }
                    if is_record { TypeKind::Record(copy_r) } else { TypeKind::Interface(copy_r) }
                },
                TypeKind::Map { keys, values } => {
                    let keys = go(self, keys, &mut same)?;
                    let values = go(self, values, &mut same)?;
                    TypeKind::Map { keys, values }
                },
                TypeKind::Union { types } => {
                    let mut out = Vec::new();
                    for x in types {
                        out.push(go(self, x, &mut same)?);
                    }
                    TypeKind::Union { types: out }
                },
                TypeKind::Poly { types } => {
                    let mut out = Vec::new();
                    for x in types {
                        out.push(go(self, x, &mut same)?);
                    }
                    TypeKind::Poly { types: out }
                },
                TypeKind::Tupletable { types } => {
                    inferred_at = orig.inferred_at;
                    let mut out = Vec::new();
                    for x in types {
                        out.push(go(self, x, &mut same)?);
                    }
                    TypeKind::Tupletable { types: out }
                },
                TypeKind::Tuple { tuple, is_va } => {
                    let mut out = Vec::new();
                    for x in tuple {
                        out.push(go(self, x, &mut same)?);
                    }
                    TypeKind::Tuple { tuple: out, is_va }
                },
                TypeKind::SelfType { display_type } => TypeKind::SelfType {
                    display_type: match display_type {
                        Some(d) => Some(go(self, d, &mut same)?),
                        None => None,
                    },
                },
                other => other,
            };
            let is_union = matches!(kind, TypeKind::Union { .. });
            self.types[copy].kind = kind;
            self.types[copy].inferred_at = inferred_at;
            self.types[copy].typeid =
                if same { self.types[t].typeid } else { self.types.new_typeid() };
            if is_union
                && let Err(Some(msg)) = self.is_valid_union(copy)
                && let Some(e) = self.pending(msg, &[copy])
            {
                errs.push(e);
            }
            Ok((copy, same && all_same))
        })
    }

    /// Copy of the generic `g` with its type arguments renamed apart, like
    /// `fresh_typeargs`.
    pub fn fresh_typeargs(&mut self, g: TypeId) -> TypeId {
        self.fresh_ctr += 1;
        let names: Vec<String> = match &self.types[g].kind {
            TypeKind::Generic { typeargs, .. } => typeargs
                .iter()
                .filter_map(|&ta| match &self.types[ta].kind {
                    TypeKind::Typearg { name, .. } => Some(name.clone()),
                    _ => None,
                })
                .collect(),
            _ => return g,
        };
        let mut mapper = Mapper::Fresh { names: &names, ctr: self.fresh_ctr };
        let Ok((newg, errs)) = self.map_type(&mut mapper, g) else { return g };
        if !errs.is_empty() {
            self.add_prefixing(None, errs, "");
            return g;
        }
        if let TypeKind::Generic { fresh, .. } = &mut self.types[newg].kind {
            *fresh = true;
        }
        newg
    }

    /// `t` with its type variables replaced by their bindings, like
    /// `resolve_typevars`.
    pub fn resolve_typevars(&mut self, t: TypeId) -> Result<(TypeId, Vec<PendingError>), Error> {
        let mut mapper = Mapper::ResolveTypevars { resolved: HashMap::new() };
        let (rt, errs) = self.map_type(&mut mapper, t)?;
        if !errs.is_empty() {
            return Ok((rt, errs));
        }
        let Mapper::ResolveTypevars { resolved } = mapper else { return Ok((rt, errs)) };
        if let TypeKind::Generic { typeargs, t: inner, .. } = &self.types[rt].kind {
            let inner = *inner;
            let kept: Vec<TypeId> = typeargs
                .iter()
                .copied()
                .filter(|&ta| match &self.types[ta].kind {
                    TypeKind::Typearg { name, .. } => !resolved.contains_key(name),
                    _ => true,
                })
                .collect();
            if kept.is_empty() {
                return Ok((inner, errs));
            }
            if let TypeKind::Generic { typeargs, .. } = &mut self.types[rt].kind {
                *typeargs = kept;
            }
        }
        Ok((rt, errs))
    }

    /// Like `TypeChecker:assert_resolved_typevars_at`.
    pub fn assert_resolved_typevars_at(&mut self, w: Where, t: TypeId) -> Result<TypeId, Error> {
        let (mut ret, errs) = self.resolve_typevars(t)?;
        if !errs.is_empty() {
            self.add_prefixing(Some(w), errs, "");
        }
        if self.types[ret].typeid != self.types[t].typeid {
            return self.assert_resolved_typevars_at(w, ret);
        }
        if ret == t || matches!(self.types[t].kind, TypeKind::Typevar { .. }) {
            ret = self.types.copy(ret);
        }
        let lw = self.types.localize(w);
        self.types[ret].w = lw;
        Ok(ret)
    }

    /// Like `TypeChecker:infer_at`.
    pub fn infer_at(&mut self, w: Where, t: TypeId) -> Result<TypeId, Error> {
        let mut ret = self.assert_resolved_typevars_at(w, t)?;
        if matches!(self.types[ret].kind, TypeKind::Invalid) {
            ret = t;
        }
        if ret == t || matches!(self.types[t].kind, TypeKind::Typevar { .. }) {
            ret = self.types.copy(ret);
        }
        let lw = self.types.localize(w);
        self.types[ret].inferred_at = Some(lw);
        Ok(ret)
    }

    /// Declaration a dotted type name refers to, or the type argument it
    /// names, like `TypeChecker:find_type`.
    pub fn find_type(&mut self, names: &[String]) -> (Option<TypeId>, Option<TypeId>) {
        let Some((Some(mut typ), _)) = self.find_var_type(&names[0], VarUse::UseType) else {
            if names.len() == 1 && names[0] == "metatable" {
                return self.find_type(&["_metatable".to_string()]);
            }
            if let Some((None, _)) = self.find_var_type(&names[0], VarUse::CheckOnly) {
                return (None, None);
            }
            return (None, None);
        };
        for name in &names[1..] {
            typ = self.unwrap_for_find_type(typ);
            let Some(r) = self.types[typ].kind.record_like() else { return (None, None) };
            match r.fields.get(name) {
                Some(&f) => typ = f,
                None => return (None, None),
            }
        }
        if let TypeKind::Nominal(n) = &self.types[typ].kind {
            match n.found {
                Some(f) => typ = f,
                None => return (None, None),
            }
        }
        match &self.types[typ].kind {
            TypeKind::Typedecl(_) => (Some(typ), None),
            TypeKind::Typearg { .. } => (None, Some(typ)),
            _ => (None, None),
        }
    }

    fn unwrap_for_find_type(&self, t: TypeId) -> TypeId {
        match &self.types[t].kind {
            TypeKind::Nominal(Nominal { found: Some(f), .. }) => self.unwrap_for_find_type(*f),
            TypeKind::Typedecl(decl) => self.unwrap_for_find_type(decl.def),
            TypeKind::Generic { t, .. } => self.unwrap_for_find_type(*t),
            _ => t,
        }
    }

    /// Structural type behind a name or a constrained type variable, like
    /// `TypeChecker:to_structural`.
    pub fn structural(&mut self, mut t: TypeId) -> Result<TypeId, Error> {
        if let TypeKind::Typevar { constraint: Some(c), .. } = &self.types[t].kind {
            t = *c;
        }
        if matches!(self.types[t].kind, TypeKind::Nominal(_)) {
            t = self.resolve_nominal(t)?;
        }
        Ok(t)
    }

    /// Like `find_nominal_type_decl`: either the final type right away, or
    /// the declaration found.
    fn find_nominal_type_decl(
        &mut self,
        t: TypeId,
    ) -> Result<(Option<TypeId>, Option<TypeId>), Error> {
        let TypeKind::Nominal(n) = &self.types[t].kind else { return Ok((Some(t), None)) };
        if let Some(r) = n.resolved {
            return Ok((Some(r), None));
        }
        let names = n.names.clone();
        let w = self.types[t].w;
        let mut found = match n.found {
            Some(f) => Some(f),
            None => self.find_type(&names).0,
        };
        let Some(mut f) = found else {
            return Ok((Some(self.invalid_at(w, "unknown type %s", &[t])), None));
        };
        if let TypeKind::Typedecl(decl) = &self.types[f].kind
            && decl.is_alias
            && let TypeKind::Nominal(dn) = &self.types[decl.def].kind
        {
            found = dn.found;
            match found {
                Some(x) => f = x,
                None => {
                    let msg = format!("{} is not a resolved type", names.join("."));
                    return Ok((Some(self.invalid_at(w, &msg, &[])), None));
                },
            }
        }
        let TypeKind::Typedecl(decl) = &self.types[f].kind else {
            let msg = format!("{} is not a type", names.join("."));
            return Ok((Some(self.invalid_at(w, &msg, &[])), None));
        };
        if matches!(self.types[decl.def].kind, TypeKind::CircularRequire) {
            return Ok((Some(decl.def), None));
        }
        if let TypeKind::Nominal(n) = &mut self.types[t].kind {
            n.found = Some(f);
        }
        Ok((None, Some(f)))
    }

    fn resolve_decl_in_nominal(&mut self, t: TypeId, found: TypeId) -> Result<TypeId, Error> {
        let TypeKind::Typedecl(decl) = &self.types[found].kind else { return Ok(found) };
        let def = decl.def;
        let w = self.types[t].w;
        let has_typevals =
            matches!(&self.types[t].kind, TypeKind::Nominal(n) if n.typevals.is_some());
        let resolved = if matches!(self.types[def].kind, TypeKind::Generic { .. }) {
            match self.match_typevals(t, def)? {
                Some(r) => r,
                None => self.types.add(w, TypeKind::Invalid),
            }
        } else if has_typevals {
            self.invalid_at(w, "unexpected type argument", &[])
        } else {
            def
        };
        if let TypeKind::Nominal(n) = &mut self.types[t].kind {
            n.resolved = Some(resolved);
        }
        Ok(resolved)
    }

    fn match_typevals(&mut self, t: TypeId, def: TypeId) -> Result<Option<TypeId>, Error> {
        let w = self.types[t].w;
        let TypeKind::Nominal(n) = &self.types[t].kind else { return Ok(None) };
        let typevals = n.typevals.clone();
        let TypeKind::Generic { typeargs, t: deft, .. } = &self.types[def].kind else {
            return Ok(None);
        };
        let (n_typeargs, deft) = (typeargs.len(), *deft);
        match &typevals {
            None => {
                if !matches!(self.types[deft].kind, TypeKind::Function(_) | TypeKind::Poly { .. }) {
                    self.error(w, "missing type arguments in %s", &[def]);
                    return Ok(None);
                }
            },
            Some(tv) if tv.len() != n_typeargs => {
                self.error(w, "mismatch in number of type arguments", &[]);
                return Ok(None);
            },
            Some(_) => {},
        }
        self.begin_scope();
        let ret = self.apply_generic(w, def, typevals.clone())?;
        if Some(def) == self.std_metatable
            && let (Some(ret), Some(&tv)) = (ret, typevals.iter().flatten().next())
        {
            self.check_metatable_contract(tv, ret)?;
        }
        self.end_scope()?;
        Ok(ret)
    }

    /// Copies the metamethods of the record `tv` into its metatable type
    /// `ret`, checking those it declares, like `check_metatable_contract`.
    fn check_metatable_contract(&mut self, tv: TypeId, ret: TypeId) -> Result<(), Error> {
        let TypeKind::Nominal(Nominal { found: Some(found), .. }) = &self.types[tv].kind else {
            return Ok(());
        };
        let TypeKind::Typedecl(decl) = &self.types[*found].kind else { return Ok(()) };
        let Some(meta) =
            self.types[decl.def].kind.record_like().and_then(|r| r.meta_fields.clone())
        else {
            return Ok(());
        };
        if self.types[ret].kind.record_like().is_none() {
            return Ok(());
        }
        for (fname, ftype) in meta {
            let existing =
                self.types[ret].kind.record_like().and_then(|r| r.fields.get(&fname).copied());
            if let Some(existing) = existing
                && !self.is_a(ftype, existing)?.0
            {
                let w = self.types[ftype].w;
                let msg =
                    format!("{fname} does not follow metatable contract: got %s, expected %s");
                self.error(w, &msg, &[ftype, existing]);
            }
            if let Some(r) = self.types[ret].kind.record_like_mut() {
                r.fields.insert(fname, ftype);
            }
        }
        Ok(())
    }

    /// Final type behind a nominal type, like `TypeChecker:resolve_nominal`.
    pub fn resolve_nominal(&mut self, t: TypeId) -> Result<TypeId, Error> {
        match self.find_nominal_type_decl(t)? {
            (Some(immediate), _) => Ok(immediate),
            (None, Some(found)) => self.resolve_decl_in_nominal(t, found),
            (None, None) => Ok(t),
        }
    }

    /// Declaration an alias stands for, like `TypeChecker:resolve_typealias`.
    pub fn resolve_typealias(&mut self, ta: TypeId) -> Result<TypeId, Error> {
        let TypeKind::Typedecl(decl) = &self.types[ta].kind else { return Ok(ta) };
        let def = decl.def;
        let (nom, generic_typeargs) = match &self.types[def].kind {
            TypeKind::Generic { t, typeargs, .. } => (*t, Some(typeargs.clone())),
            _ => (def, None),
        };
        let TypeKind::Nominal(n) = &self.types[nom].kind else { return Ok(ta) };
        let has_typevals = n.typevals.is_some();
        let (immediate, found) = self.find_nominal_type_decl(nom)?;
        if let Some(imm) = immediate
            && matches!(self.types[imm].kind, TypeKind::Invalid | TypeKind::Typedecl(_))
        {
            return Ok(imm);
        }
        if !has_typevals {
            if let TypeKind::Nominal(n) = &mut self.types[nom].kind {
                n.resolved = found;
            }
            return Ok(found.unwrap_or(nom));
        }
        let nfound = match found {
            Some(f) => f,
            None => match &self.types[nom].kind {
                TypeKind::Nominal(Nominal { found: Some(f), .. }) => *f,
                _ => return self.unsupported("unresolved alias", self.types[ta].w),
            },
        };
        let mut struc = self.resolve_decl_in_nominal(nom, nfound)?;
        if let Some(typeargs) = generic_typeargs {
            let w = self.types[struc].w;
            struc = self.types.add(w, TypeKind::generic(typeargs, struc));
        }
        let w = self.types[ta].w;
        let td = self.types.add(
            w,
            TypeKind::Typedecl(crate::types::Typedecl {
                def: struc,
                closed: false,
                is_alias: false,
                is_nested_alias: false,
            }),
        );
        if let TypeKind::Nominal(n) = &mut self.types[nom].kind {
            n.resolved = Some(td);
        }
        Ok(td)
    }

    /// Instance of the generic `g` with `typeargs` bound, like
    /// `TypeChecker:apply_generic`.
    pub fn apply_generic(
        &mut self,
        w: Where,
        g: TypeId,
        typeargs: Option<Vec<TypeId>>,
    ) -> Result<Option<TypeId>, Error> {
        Ok(self.apply_generic_full(w, g, typeargs)?.0)
    }

    /// [`Checker::apply_generic`], also returning the fresh type arguments.
    pub fn apply_generic_full(
        &mut self,
        w: Where,
        mut g: TypeId,
        typeargs: Option<Vec<TypeId>>,
    ) -> Result<(Option<TypeId>, Vec<TypeId>), Error> {
        if !matches!(self.types[g].kind, TypeKind::Generic { fresh: true, .. }) {
            g = self.fresh_typeargs(g);
        }
        let TypeKind::Generic { typeargs: gargs, .. } = &self.types[g].kind else {
            return Ok((None, Vec::new()));
        };
        let gargs = gargs.clone();
        let typeargs = match typeargs {
            Some(t) => t,
            None => gargs
                .iter()
                .map(|&ta| {
                    let constraint = match &self.types[ta].kind {
                        TypeKind::Typearg { constraint, .. } => *constraint,
                        _ => None,
                    };
                    let w = self.types[ta].w;
                    self.types.add(w, TypeKind::UnresolvedTypearg { constraint })
                })
                .collect(),
        };
        for (ta, &val) in gargs.iter().zip(&typeargs) {
            let TypeKind::Typearg { name, .. } = &self.types[*ta].kind else { continue };
            let name = name.clone();
            self.add_var(None, &name, val, None, None)?;
        }
        let (applied, errs) = self.resolve_typevars(g)?;
        if !errs.is_empty() {
            self.add_prefixing(Some(w), errs, "");
            return Ok((None, gargs));
        }
        let applied = match &self.types[applied].kind {
            TypeKind::Generic { t, .. } => *t,
            _ => applied,
        };
        Ok((Some(applied), gargs))
    }

    /// Nominal type naming the declaration `t`, like `typedecl_to_nominal`.
    pub fn typedecl_to_nominal(
        &mut self,
        w: Where,
        name: &str,
        t: TypeId,
        resolved: Option<TypeId>,
    ) -> TypeId {
        let TypeKind::Typedecl(decl) = &self.types[t].kind else { return t };
        let typevals = match &self.types[decl.def].kind {
            TypeKind::Generic { typeargs, .. } => {
                let typeargs = typeargs.clone();
                Some(
                    typeargs
                        .into_iter()
                        .map(|a| {
                            let (name, constraint) = match &self.types[a].kind {
                                TypeKind::Typearg { name, constraint } => {
                                    (name.clone(), *constraint)
                                },
                                _ => (String::new(), None),
                            };
                            let aw = self.types[a].w;
                            self.types.add(aw, TypeKind::Typevar { name, constraint })
                        })
                        .collect(),
                )
            },
            _ => None,
        };
        self.types.add(
            w,
            TypeKind::Nominal(Nominal {
                names: vec![name.to_string()],
                typevals,
                found: Some(t),
                resolved,
            }),
        )
    }

    /// Resolves the nominal types left pending for `name`, like
    /// `TypeChecker:dismiss_unresolved`.
    pub fn dismiss_unresolved(&mut self, name: &str) -> Result<(), Error> {
        for i in (0..self.st.len()).rev() {
            if let Some(uses) = self.st[i].pending_nominals.shift_remove(name) {
                for t in uses {
                    self.resolve_nominal(t)?;
                }
                return Ok(());
            }
        }
        Ok(())
    }

    /// Whether `t` is a union the runtime can discriminate, like
    /// `is_valid_union`; the error message takes the union as `%s`.
    pub fn is_valid_union(&self, t: TypeId) -> Result<(), Option<&'static str>> {
        let TypeKind::Union { types } = &self.types[t].kind else { return Ok(()) };
        let (mut n_table, mut n_table_is, mut n_function) = (0, 0, 0);
        let (mut n_userdata, mut n_userdata_is, mut n_string_enum) = (0, 0, 0);
        let mut has_primitive_string = false;
        for &m in types {
            let (ut, rt) = self.type_for_union(m);
            let has_is = rt
                .and_then(|r| self.types[r].kind.record_like())
                .is_some_and(|r| r.meta_fields.as_ref().is_some_and(|m| m.contains_key("__is")));
            match ut {
                "userdata" => {
                    if has_is {
                        n_userdata_is += 1;
                        if n_userdata > 0 {
                            return Err(Some(
                                "cannot mix userdata types with and without __is metamethod: %s",
                            ));
                        }
                    } else {
                        n_userdata += 1;
                        if n_userdata > 1 {
                            return Err(Some(
                                "cannot discriminate a union between multiple userdata types: %s",
                            ));
                        }
                        if n_userdata_is > 0 {
                            return Err(Some(
                                "cannot mix userdata types with and without __is metamethod: %s",
                            ));
                        }
                    }
                },
                "table" => {
                    if has_is {
                        n_table_is += 1;
                        if n_table > 0 {
                            return Err(Some(
                                "cannot mix table types with and without __is metamethod: %s",
                            ));
                        }
                    } else {
                        n_table += 1;
                        if n_table > 1 {
                            return Err(Some(
                                "cannot discriminate a union between multiple table types: %s",
                            ));
                        }
                        if n_table_is > 0 {
                            return Err(Some(
                                "cannot mix table types with and without __is metamethod: %s",
                            ));
                        }
                    }
                },
                "function" => {
                    n_function += 1;
                    if n_function > 1 {
                        return Err(Some(
                            "cannot discriminate a union between multiple function types: %s",
                        ));
                    }
                },
                "enum" | "string" if ut == "enum" || !has_primitive_string => {
                    n_string_enum += 1;
                    if n_string_enum > 1 {
                        return Err(Some(
                            "cannot discriminate a union between multiple string/enum types: %s",
                        ));
                    }
                    if ut == "string" {
                        has_primitive_string = true;
                    }
                },
                "invalid" => return Err(None),
                _ => {},
            }
        }
        Ok(())
    }

    fn type_for_union(&self, t: TypeId) -> (&'static str, Option<TypeId>) {
        match &self.types[t].kind {
            TypeKind::Typedecl(decl) => self.type_for_union(decl.def),
            TypeKind::Tuple { tuple, .. } => match tuple.first() {
                Some(&f) => (self.type_for_union(f).0, Some(f)),
                None => ("nil", None),
            },
            TypeKind::Nominal(n) => match n.found {
                Some(f) => self.type_for_union(f),
                None => ("invalid", None),
            },
            TypeKind::Record(r) | TypeKind::Interface(r) => {
                (if r.is_userdata { "userdata" } else { "table" }, Some(t))
            },
            TypeKind::Generic { t, .. } => self.type_for_union(*t),
            TypeKind::Array { .. }
            | TypeKind::Map { .. }
            | TypeKind::SelfType { .. }
            | TypeKind::Emptytable { .. }
            | TypeKind::Tupletable { .. } => ("table", Some(t)),
            kind => (kind.typename(), Some(t)),
        }
    }
}

impl Checker<'_> {
    /// `t` with `self` replaced by the record it is declared in, like
    /// `TypeChecker:resolve_self`.
    pub fn resolve_self(&mut self, t: TypeId, resolve_interface: bool) -> Result<TypeId, Error> {
        let w = self.types[t].w;
        let (selftype, selfdecl) = match self.find_var_type("@self", VarUse::Use) {
            Some((Some(d), _)) => match &self.types[d].kind {
                TypeKind::Typedecl(decl) => (decl.def, Some(d)),
                _ => (d, None),
            },
            _ => (self.types.add(w, TypeKind::Invalid), None),
        };
        let checktype = match &self.types[selftype].kind {
            TypeKind::Generic { t, .. } => *t,
            _ => selftype,
        };
        let kind = &self.types[checktype].kind;
        let applies = matches!(kind, TypeKind::Record(_))
            || (resolve_interface && matches!(kind, TypeKind::Interface(_)));
        if !applies {
            return Ok(t);
        }
        let name = kind.record_like().and_then(|r| r.declname.clone());
        let mut mapper = Mapper::ResolveSelf { name, decl: selfdecl };
        let (rt, errs) = self.map_type(&mut mapper, t)?;
        if !errs.is_empty() {
            self.add_prefixing(None, errs, "");
        }
        Ok(rt)
    }
}
