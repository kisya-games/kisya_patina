use super::{Checker, VarUse};
use crate::{
    Error,
    types::{TypeId, TypeKind},
};

/// Metamethods that take `self`, like `metamethod_is_method`.
const METAMETHOD_IS_METHOD: [&str; 11] = [
    "__bnot",
    "__call",
    "__close",
    "__gc",
    "__index",
    "__is",
    "__len",
    "__newindex",
    "__pairs",
    "__tostring",
    "__unm",
];

impl Checker<'_> {
    /// Visits a type, like `recurse_type` with the `visit_type` callbacks of
    /// the checker, returning the type that replaces it.
    pub fn visit_type(&mut self, t: TypeId) -> Result<TypeId, Error> {
        crate::stack::grow(|| self.visit_type_inner(t))
    }

    fn visit_type_inner(&mut self, t: TypeId) -> Result<TypeId, Error> {
        match self.types[t].kind.clone() {
            TypeKind::Generic { typeargs, t: inner, .. } => {
                self.begin_scope();
                self.add_var(None, "@generic", t, None, None)?;
                for ta in typeargs {
                    self.visit_type(ta)?;
                }
                self.visit_type(inner)?;
                self.end_scope()?;
                Ok(self.fresh_typeargs(t))
            },
            TypeKind::Function(f) => {
                for x in self.tuple_items(f.args) {
                    self.visit_type(x)?;
                }
                for x in self.tuple_items(f.rets) {
                    self.visit_type(x)?;
                }
                if !self.feat_arity
                    && let TypeKind::Function(f) = &mut self.types[t].kind
                {
                    f.min_arity = 0;
                }
                Ok(t)
            },
            TypeKind::Record(_) | TypeKind::Interface(_) => self.visit_record(t),
            TypeKind::Typearg { name, constraint } => {
                if let Some(c) = constraint {
                    self.visit_type(c)?;
                }
                let w = self.types[t].w;
                if let Some((old, _)) = self.find_var(&name, VarUse::CheckOnly) {
                    self.redeclaration_warning(w, &name, "type argument", Some(old));
                }
                if super::SIMPLE_TYPES.contains(&name.as_str()) {
                    let msg = format!("cannot use base type name '{name}' as a type variable");
                    self.error(w, &msg, &[]);
                }
                let var_t = self.types.add(w, TypeKind::Typearg { name: name.clone(), constraint });
                self.add_var(None, &name, var_t, None, None)?;
                Ok(t)
            },
            TypeKind::Typevar { name, .. } => {
                if !matches!(self.find_var_type(&name, VarUse::Use), Some((Some(_), _))) {
                    let w = self.types[t].w;
                    self.error(w, &format!("undefined type variable {name}"), &[]);
                }
                Ok(t)
            },
            TypeKind::Nominal(n) => {
                for tv in n.typevals.clone().unwrap_or_default() {
                    self.visit_type(tv)?;
                }
                self.visit_nominal(t)?;
                Ok(t)
            },
            TypeKind::Union { types } => {
                for m in types {
                    self.visit_type(m)?;
                }
                match self.is_valid_union(t) {
                    Err(Some(msg)) => {
                        let w = self.types[t].w;
                        Ok(self.invalid_at(w, msg, &[t]))
                    },
                    _ => Ok(t),
                }
            },
            TypeKind::Typedecl(decl) => {
                self.visit_type(decl.def)?;
                Ok(t)
            },
            TypeKind::Tuple { tuple, .. } => {
                for x in tuple {
                    self.visit_type(x)?;
                }
                Ok(t)
            },
            TypeKind::Tupletable { types } | TypeKind::Poly { types } => {
                for x in types {
                    self.visit_type(x)?;
                }
                Ok(t)
            },
            TypeKind::Map { keys, values } => {
                self.visit_type(keys)?;
                self.visit_type(values)?;
                Ok(t)
            },
            TypeKind::Array { elements, .. } => {
                self.visit_type(elements)?;
                Ok(t)
            },
            TypeKind::LiteralTableItem { ktype, vtype, .. } => {
                self.visit_type(ktype)?;
                self.visit_type(vtype)?;
                Ok(t)
            },
            _ => Ok(t),
        }
    }

    pub fn tuple_items(&self, t: TypeId) -> Vec<TypeId> {
        match &self.types[t].kind {
            TypeKind::Tuple { tuple, .. } => tuple.clone(),
            _ => Vec::new(),
        }
    }

    fn visit_nominal(&mut self, t: TypeId) -> Result<(), Error> {
        let TypeKind::Nominal(n) = &self.types[t].kind else { return Ok(()) };
        if n.found.is_some() {
            return Ok(());
        }
        let names = n.names.clone();
        match self.find_type(&names) {
            (Some(found), _) => {
                let TypeKind::Typedecl(decl) = &self.types[found].kind else { return Ok(()) };
                let mut def = decl.def;
                let new_found = if decl.is_alias {
                    if let TypeKind::Generic { t, .. } = &self.types[def].kind {
                        def = *t;
                    }
                    match &self.types[def].kind {
                        TypeKind::Nominal(dn) => Some(dn.found),
                        _ => None,
                    }
                } else if !matches!(self.types[def].kind, TypeKind::CircularRequire) {
                    Some(Some(found))
                } else {
                    None
                };
                if let Some(f) = new_found
                    && let TypeKind::Nominal(n) = &mut self.types[t].kind
                {
                    n.found = f;
                }
            },
            (None, Some(typearg)) => {
                let TypeKind::Typearg { name, constraint } = &self.types[typearg].kind else {
                    return Ok(());
                };
                self.types[t].kind =
                    TypeKind::Typevar { name: name.clone(), constraint: *constraint };
                self.types[t].typeid = self.types.new_typeid();
            },
            (None, None) => {
                let top = self.st.len() - 1;
                self.st[top].pending_nominals.entry(names[0].clone()).or_default().push(t);
            },
        }
        Ok(())
    }

    /// `record` and `interface` callbacks of `visit_type`.
    fn visit_record(&mut self, t: TypeId) -> Result<TypeId, Error> {
        let Some(r) = self.types[t].kind.record_like().cloned() else { return Ok(t) };
        self.begin_scope();
        self.begin_temporary_record_types(t)?;

        let mut list_children = Vec::new();
        for &iface in r.interface_list.iter().flatten() {
            list_children.push(self.visit_type(iface)?);
        }
        let elements = match r.elements {
            Some(e) => Some(self.visit_type(e)?),
            None => None,
        };
        let mut field_children = Vec::new();
        for &f in r.fields.values() {
            field_children.push(self.visit_type(f)?);
        }
        let mut meta_children = Vec::new();
        for &f in r.meta_fields.iter().flat_map(|m| m.values()) {
            meta_children.push(self.visit_type(f)?);
        }

        let is_record = matches!(self.types[t].kind, TypeKind::Record(_));
        if r.interface_list.is_some() {
            for (j, iface) in list_children.into_iter().enumerate() {
                match self.types[iface].kind {
                    TypeKind::Array { .. } => self.set_interface(t, j, iface),
                    TypeKind::Nominal(_) => {
                        let ri = self.resolve_nominal(iface)?;
                        if matches!(self.types[ri].kind, TypeKind::Interface(_)) {
                            self.set_interface(t, j, iface);
                        } else {
                            let w = self.types[iface].w;
                            self.error(w, "%s is not an interface", &[iface]);
                        }
                    },
                    _ => {},
                }
            }
        }
        if let Some(e) = elements
            && let Some(r) = self.types[t].kind.record_like_mut()
        {
            r.elements = Some(e);
        }
        let mut generic = None;
        let mut fmacros = Vec::new();
        for ((name, _), ftype) in r.fields.iter().zip(field_children) {
            match self.types[ftype].kind.clone() {
                TypeKind::Function(f) => {
                    if f.macroexp.is_some() {
                        fmacros.push(ftype);
                    }
                    if f.is_method
                        && let Some(&first) = self.tuple_items(f.args).first()
                    {
                        if generic.is_none() {
                            generic = Some(
                                self.find_var("@generic", VarUse::Use)
                                    .map(|(v, _)| self.vars[v.0].t),
                            );
                        }
                        let g = generic.flatten();
                        let is_method = self.ensure_is_method_self(t, first, g);
                        if is_method {
                            let w = self.types[first].w;
                            let self_t =
                                self.types.add(w, TypeKind::SelfType { display_type: Some(t) });
                            if let TypeKind::Tuple { tuple, .. } = &mut self.types[f.args].kind {
                                tuple[0] = self_t;
                            }
                        }
                        if let TypeKind::Function(f) = &mut self.types[ftype].kind {
                            f.is_method = is_method;
                        }
                    }
                },
                TypeKind::Typedecl(decl) if decl.is_alias => {
                    self.resolve_typealias(ftype)?;
                },
                _ => {},
            }
            if let Some(r) = self.types[t].kind.record_like_mut() {
                r.fields.insert(name.clone(), ftype);
            }
        }
        let meta_names: Vec<String> =
            r.meta_fields.iter().flat_map(|m| m.keys().cloned()).collect();
        for (name, ftype) in meta_names.into_iter().zip(meta_children) {
            if let TypeKind::Function(f) = &mut self.types[ftype].kind {
                if f.macroexp.is_some() {
                    fmacros.push(ftype);
                }
                f.is_method = METAMETHOD_IS_METHOD.contains(&name.as_str());
            }
            if let Some(m) =
                self.types[t].kind.record_like_mut().and_then(|r| r.meta_fields.as_mut())
            {
                m.insert(name, ftype);
            }
        }
        if r.interface_list.is_some() {
            self.expand_interfaces(t)?;
        }
        for f in fmacros {
            let TypeKind::Function(fun) = &mut self.types[f].kind else { continue };
            let Some(mut node) = fun.macroexp.take() else { continue };
            let mt = self.visit(&mut node);
            self.check_macroexp_arg_use(&node);
            if let TypeKind::Function(fun) = &mut self.types[f].kind {
                fun.macroexp = Some(node);
            }
            let mt = mt?;
            if !self.is_a(mt, f)?.0 {
                let w = self.types[mt].w;
                self.error(w, "macroexp type does not match declaration", &[]);
            }
        }
        let _ = is_record;
        self.end_temporary_record_types(t);
        self.end_scope()?;
        Ok(t)
    }

    fn set_interface(&mut self, t: TypeId, j: usize, iface: TypeId) {
        if let Some(list) =
            self.types[t].kind.record_like_mut().and_then(|r| r.interface_list.as_mut())
            && let Some(slot) = list.get_mut(j)
        {
            *slot = iface;
        }
    }

    fn ensure_is_method_self(&self, rec: TypeId, selfarg: TypeId, g: Option<TypeId>) -> bool {
        match &self.types[selfarg].kind {
            TypeKind::SelfType { .. } => true,
            TypeKind::Nominal(n) => {
                let declname = self.types[rec].kind.record_like().and_then(|r| r.declname.as_ref());
                if n.names.len() != 1 || Some(&n.names[0]) != declname {
                    return false;
                }
                let Some(g) = g else { return true };
                let TypeKind::Generic { typeargs, t: gt, .. } = &self.types[g].kind else {
                    return true;
                };
                let Some(typevals) = &n.typevals else { return false };
                if self.types[*gt].typeid != self.types[rec].typeid {
                    return false;
                }
                typeargs.iter().enumerate().all(|(j, &ta)| {
                    let ta_name = match &self.types[ta].kind {
                        TypeKind::Typearg { name, .. } => name,
                        _ => return false,
                    };
                    typevals.get(j).is_some_and(
                        |&tv| matches!(&self.types[tv].kind, TypeKind::Typevar { name, .. } if name == ta_name),
                    )
                })
            },
            _ => false,
        }
    }

    fn begin_temporary_record_types(&mut self, t: TypeId) -> Result<(), Error> {
        let w = self.types[t].w;
        let decl = self.types.add(
            w,
            TypeKind::Typedecl(crate::types::Typedecl {
                def: t,
                closed: false,
                is_alias: false,
                is_nested_alias: false,
            }),
        );
        self.add_var(None, "@self", decl, None, None)?;
        let fields: Vec<(String, TypeId)> = self.types[t]
            .kind
            .record_like()
            .map(|r| r.fields.iter().map(|(k, &v)| (k.clone(), v)).collect())
            .unwrap_or_default();
        for (name, ftype) in fields {
            if let TypeKind::Typedecl(decl) = &self.types[ftype].kind {
                if matches!(self.types[decl.def].kind, TypeKind::Nominal(_)) {
                    let def = decl.def;
                    self.resolve_nominal(def)?;
                }
                self.add_var(None, &name, ftype, None, None)?;
            }
        }
        Ok(())
    }

    fn end_temporary_record_types(&mut self, t: TypeId) {
        let top = self.st.len() - 1;
        self.st[top].vars.shift_remove("@self");
        let fields: Vec<(String, TypeId)> = self.types[t]
            .kind
            .record_like()
            .map(|r| r.fields.iter().map(|(k, &v)| (k.clone(), v)).collect())
            .unwrap_or_default();
        for (name, ftype) in fields {
            if matches!(self.types[ftype].kind, TypeKind::Typedecl(_)) {
                self.st[top].vars.shift_remove(&name);
            }
        }
    }

    /// Merges the fields of the interfaces of `t` into it, like
    /// `TypeChecker:expand_interfaces`.
    fn expand_interfaces(&mut self, t: TypeId) -> Result<(), Error> {
        let Some(r) = self.types[t].kind.record_like() else { return Ok(()) };
        if r.interfaces_expanded {
            return Ok(());
        }
        if let Some(r) = self.types[t].kind.record_like_mut() {
            r.interfaces_expanded = true;
        }
        let mut list = Vec::new();
        let mut seen = Vec::new();
        self.collect_interfaces(&mut list, t, &mut seen)?;
        if let Some(r) = self.types[t].kind.record_like_mut() {
            r.interface_list = Some(list.clone());
        }
        for iface in list {
            if matches!(self.types[iface].kind, TypeKind::Nominal(_)) {
                let ri = self.resolve_nominal(iface)?;
                self.add_interface_fields(t, ri, iface, false)?;
                if self.types[ri].kind.record_like().is_some_and(|r| r.meta_fields.is_some()) {
                    if let Some(r) = self.types[t].kind.record_like_mut() {
                        r.meta_fields.get_or_insert_with(Default::default);
                    }
                    self.add_interface_fields(t, ri, iface, true)?;
                }
            } else {
                let TypeKind::Array { elements: ie, .. } = self.types[iface].kind else { continue };
                let current = self.types[t].kind.record_like().and_then(|r| r.elements);
                match current {
                    None => {
                        if let Some(r) = self.types[t].kind.record_like_mut() {
                            r.elements = Some(iface);
                        }
                    },
                    Some(e) => {
                        if !self.same_type(ie, e)?.0 {
                            let w = self.types[t].w;
                            self.error(w, "incompatible array interfaces", &[]);
                        }
                    },
                }
            }
        }
        Ok(())
    }

    fn collect_interfaces(
        &mut self,
        list: &mut Vec<TypeId>,
        t: TypeId,
        seen: &mut Vec<TypeId>,
    ) -> Result<(), Error> {
        let ifaces = self.types[t].kind.record_like().and_then(|r| r.interface_list.clone());
        for iface in ifaces.into_iter().flatten() {
            if matches!(self.types[iface].kind, TypeKind::Nominal(_)) {
                let ri = self.resolve_nominal(iface)?;
                if let TypeKind::Interface(r) = &self.types[ri].kind {
                    list.push(iface);
                    if r.interfaces_expanded && !seen.contains(&ri) {
                        seen.push(ri);
                        self.collect_interfaces(list, ri, seen)?;
                    }
                } else {
                    let w = self.types[iface].w;
                    self.error(w, "attempted to use %s as interface, but its type is %s", &[
                        iface, ri,
                    ]);
                }
            } else if !seen.contains(&iface) {
                seen.push(iface);
                list.push(iface);
            }
        }
        Ok(())
    }

    fn add_interface_fields(
        &mut self,
        t: TypeId,
        resolved: TypeId,
        named: TypeId,
        meta: bool,
    ) -> Result<(), Error> {
        let Some(r) = self.types[resolved].kind.record_like() else { return Ok(()) };
        let src: Vec<(String, TypeId)> = if meta {
            r.meta_fields.iter().flatten().map(|(k, &v)| (k.clone(), v)).collect()
        } else {
            r.fields.iter().map(|(k, &v)| (k.clone(), v)).collect()
        };
        for (fname, ftype) in src {
            let existing = self.types[t].kind.record_like().and_then(|r| {
                let fields = if meta { r.meta_fields.as_ref()? } else { &r.fields };
                fields.get(&fname).copied()
            });
            match existing {
                Some(existing) => {
                    if !self.is_a(existing, ftype)?.0 {
                        let what = if meta { "metamethod" } else { "field" };
                        let w = self.types[existing].w;
                        let msg =
                            format!("{what} '{fname}' does not match definition in interface %s");
                        self.error(w, &msg, &[named]);
                    }
                },
                None => {
                    let value = if matches!(self.types[ftype].kind, TypeKind::Typedecl(_)) {
                        ftype
                    } else {
                        self.resolve_self(ftype, false)?
                    };
                    if let Some(r) = self.types[t].kind.record_like_mut() {
                        let fields = if meta {
                            r.meta_fields.get_or_insert_with(Default::default)
                        } else {
                            &mut r.fields
                        };
                        fields.insert(fname, value);
                    }
                },
            }
        }
        Ok(())
    }
}
