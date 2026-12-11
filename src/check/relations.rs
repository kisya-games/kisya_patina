use std::collections::HashSet;

use super::{Checker, PendingError, VarUse, Variable};
use crate::{
    Error,
    types::{Nominal, TypeId, TypeKind, Where},
};

/// Which relation [`Checker::compare_types`] checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rel {
    Subtype,
    Eqtype,
}

/// Outcome of a relation function: `None` errors means `tl` returned no
/// error list, which `compare_types` turns into a default message.
type RelResult = Result<(bool, Option<Vec<PendingError>>), Error>;

/// Entry of the relation tables of `tl`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum R {
    True,
    EqTypevarTypevar,
    EqTypevarAny,
    EmptytableNotUserdata,
    EqTupletable,
    InferEmptytable,
    InferEmptytableIfNotUserdata,
    EqArray,
    EqMap,
    EqUnion,
    SameNominals,
    EqNominalTypedecl,
    EqRecord,
    EqInterface,
    EqFunction,
    EqSelfAny,
    EqGeneric,
    EqAnySelf,
    EqAnyTypevar,
    SubTuple,
    SubTupleAny,
    SubTypevarTypevar,
    SubTypevarAny,
    SubUnionNominal,
    SubUnionUnion,
    ForallAreSubtypeOf,
    SubPolyAny,
    SubNominalNominal,
    SubNominalUnion,
    SubtypeNominal,
    SubStringEnum,
    SubInterfaceInterface,
    SubtypeArray,
    SubRecordTupletable,
    SubTupletableTupletable,
    SubTupletableRecord,
    SubTupletableArray,
    SubTupletableMap,
    SubtypeRecord,
    SubRecordInterface,
    SubRecordMap,
    SubArrayRecord,
    SubArrayMap,
    SubArrayTupletable,
    SubMapMap,
    SubMapArray,
    SubTypedeclAny,
    SubFunction,
    SubSelfAny,
    SubTypeargTypearg,
    SubTypeargAny,
    SubGenericAny,
    SubAnyEmptytable,
    SubAnyUnresolvedEmptytableValue,
    SubAnyGeneric,
    SubAnySelf,
    SubAnyTuple,
    SubAnyTypedecl,
    SubAnyTypevar,
    SubAnyTypearg,
    ExistsSupertypeIn,
    SubAnyPoly,
}

fn emptytable_relation(b: &str) -> Option<R> {
    match b {
        "emptytable" | "array" | "map" | "tupletable" => Some(R::True),
        "interface" | "record" => Some(R::EmptytableNotUserdata),
        _ => None,
    }
}

fn relation(rel: Rel, a: &str, b: &str) -> Option<R> {
    use R::*;
    match rel {
        Rel::Eqtype => match (a, b) {
            ("typevar", "typevar") => Some(EqTypevarTypevar),
            ("typevar", "*") => Some(EqTypevarAny),
            ("emptytable", b) => emptytable_relation(b),
            ("tupletable", "tupletable") => Some(EqTupletable),
            ("array", "array") => Some(EqArray),
            ("map", "map") => Some(EqMap),
            ("tupletable" | "array" | "map", "emptytable") => Some(InferEmptytable),
            ("union", "union") => Some(EqUnion),
            ("nominal", "nominal") => Some(SameNominals),
            ("nominal", "typedecl") => Some(EqNominalTypedecl),
            ("record", "record") => Some(EqRecord),
            ("interface", "interface") => Some(EqInterface),
            ("record" | "interface", "emptytable") => Some(InferEmptytableIfNotUserdata),
            ("function", "function") => Some(EqFunction),
            ("self", "self") => Some(True),
            ("self", "*") => Some(EqSelfAny),
            ("boolean_context", "boolean") => Some(True),
            ("generic", "generic") => Some(EqGeneric),
            ("*", "boolean_context") => Some(True),
            ("*", "self") => Some(EqAnySelf),
            ("*", "typevar") => Some(EqAnyTypevar),
            _ => None,
        },
        Rel::Subtype => match (a, b) {
            ("nil", "*") => Some(True),
            ("tuple", "tuple") => Some(SubTuple),
            ("tuple", "*") => Some(SubTupleAny),
            ("typevar", "typevar") => Some(SubTypevarTypevar),
            ("typevar", "*") => Some(SubTypevarAny),
            ("union", "nominal") => Some(SubUnionNominal),
            ("union", "union") => Some(SubUnionUnion),
            ("union", "*") => Some(ForallAreSubtypeOf),
            ("poly", "*") => Some(SubPolyAny),
            ("nominal", "nominal") => Some(SubNominalNominal),
            ("nominal", "union") => Some(SubNominalUnion),
            ("nominal", "*") => Some(SubtypeNominal),
            ("enum", "string") => Some(True),
            ("string", "enum") => Some(SubStringEnum),
            ("integer", "number") => Some(True),
            ("interface", "interface") => Some(SubInterfaceInterface),
            ("interface" | "record" | "array", "array") => Some(SubtypeArray),
            ("interface" | "record", "tupletable") => Some(SubRecordTupletable),
            ("interface" | "record", "emptytable") => Some(InferEmptytableIfNotUserdata),
            ("emptytable", b) => emptytable_relation(b),
            ("tupletable", "tupletable") => Some(SubTupletableTupletable),
            ("tupletable", "record") => Some(SubTupletableRecord),
            ("tupletable", "array") => Some(SubTupletableArray),
            ("tupletable", "map") => Some(SubTupletableMap),
            ("tupletable" | "array" | "map", "emptytable") => Some(InferEmptytable),
            ("record", "record") => Some(SubtypeRecord),
            ("record", "interface") => Some(SubRecordInterface),
            ("record", "map") => Some(SubRecordMap),
            ("array", "record") => Some(SubArrayRecord),
            ("array", "map") => Some(SubArrayMap),
            ("array", "tupletable") => Some(SubArrayTupletable),
            ("map", "map") => Some(SubMapMap),
            ("map", "array") => Some(SubMapArray),
            ("typedecl", "*") => Some(SubTypedeclAny),
            ("function", "function") => Some(SubFunction),
            ("self", "self") => Some(True),
            ("self", "*") => Some(SubSelfAny),
            ("typearg", "typearg") => Some(SubTypeargTypearg),
            ("typearg", "*") => Some(SubTypeargAny),
            ("boolean_context", "boolean") => Some(True),
            ("generic", "*") => Some(SubGenericAny),
            ("*", "any" | "boolean_context") => Some(True),
            ("*", "emptytable") => Some(SubAnyEmptytable),
            ("*", "unresolved_emptytable_value") => Some(SubAnyUnresolvedEmptytableValue),
            ("*", "generic") => Some(SubAnyGeneric),
            ("*", "self") => Some(SubAnySelf),
            ("*", "tuple") => Some(SubAnyTuple),
            ("*", "typedecl") => Some(SubAnyTypedecl),
            ("*", "typevar") => Some(SubAnyTypevar),
            ("*", "typearg") => Some(SubAnyTypearg),
            ("*", "union") => Some(ExistsSupertypeIn),
            ("*", "nominal") => Some(SubtypeNominal),
            ("*", "poly") => Some(SubAnyPoly),
            _ => None,
        },
    }
}

/// `type_priorities` of `tl`.
fn priority(typename: &str) -> i32 {
    match typename {
        "generic" => -1,
        "nil" => 0,
        "unresolved_emptytable_value" => 1,
        "emptytable" => 2,
        "self" => 3,
        "tuple" => 4,
        "typevar" => 5,
        "typedecl" => 6,
        "any" => 7,
        "boolean_context" => 8,
        "union" => 9,
        "poly" => 10,
        "typearg" => 11,
        "nominal" => 12,
        "enum" | "string" | "integer" | "boolean" => 13,
        "interface" => 14,
        "tupletable" | "record" | "array" | "map" | "function" => 15,
        _ => 999,
    }
}

/// How [`Checker::arg_check`] compares, like `VarianceMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code, reason = "the checker is being ported")]
pub enum Variance {
    Covariant,
    Contravariant,
    Bivariant,
    Invariant,
}

fn err(msg: impl Into<String>) -> PendingError {
    PendingError { foreign: false, at: None, msg: msg.into() }
}

impl Checker<'_> {
    /// Subtyping, like `TypeChecker:is_a`.
    pub fn is_a(&mut self, t1: TypeId, t2: TypeId) -> Result<(bool, Vec<PendingError>), Error> {
        self.compare_types(Rel::Subtype, t1, t2)
    }

    /// Type equality, like `TypeChecker:same_type`.
    pub fn same_type(
        &mut self,
        t1: TypeId,
        t2: TypeId,
    ) -> Result<(bool, Vec<PendingError>), Error> {
        self.compare_types(Rel::Eqtype, t1, t2)
    }

    fn is(&mut self, t1: TypeId, t2: TypeId) -> Result<bool, Error> { Ok(self.is_a(t1, t2)?.0) }

    fn same(&mut self, t1: TypeId, t2: TypeId) -> Result<bool, Error> {
        Ok(self.same_type(t1, t2)?.0)
    }

    fn cmp(&mut self, rel: Rel, t1: TypeId, t2: TypeId) -> RelResult {
        let (ok, errs) = self.compare_types(rel, t1, t2)?;
        Ok((ok, Some(errs)))
    }

    /// Error made of a message with `%s` types, like `Err`.
    fn errt(&self, msg: &str, ts: &[TypeId]) -> Vec<PendingError> {
        self.pending(msg, ts).into_iter().collect()
    }

    /// Like `compare_types`.
    fn compare_types(
        &mut self,
        rel: Rel,
        t1: TypeId,
        t2: TypeId,
    ) -> Result<(bool, Vec<PendingError>), Error> {
        crate::stack::grow(|| {
            if self.types[t1].typeid == self.types[t2].typeid {
                return Ok((true, Vec::new()));
            }
            let n1 = self.types[t1].kind.typename();
            let n2 = self.types[t2].kind.typename();
            let mut f = relation(rel, n1, n2);
            if f.is_none() {
                let (p1, p2) = (priority(n1), priority(n2));
                let own = if p1 < p2 { relation(rel, n1, "*") } else { None };
                f = own.or_else(|| relation(rel, "*", n2));
            }
            let (ok, errs) = match f {
                Some(R::True) => return Ok((true, Vec::new())),
                Some(f) => self.apply_relation(rel, f, t1, t2)?,
                None => (n1 == n2, None),
            };
            match (ok, errs) {
                (true, errs) => Ok((true, errs.unwrap_or_default())),
                (false, Some(errs)) => Ok((false, errs)),
                (false, None) => {
                    if matches!(self.types[t1].kind, TypeKind::Invalid)
                        || matches!(self.types[t2].kind, TypeKind::Invalid)
                    {
                        return Ok((false, Vec::new()));
                    }
                    let (s1, s2) = (self.show(t1), self.show(t2));
                    let msg = if s1 == s2 {
                        "types are incompatible".to_string()
                    } else {
                        format!("got {s1}, expected {s2}")
                    };
                    Ok((false, vec![PendingError {
                        foreign: self.types[t1].w.f != self.types.current_file,
                        at: Some(self.types[t1].w),
                        msg,
                    }]))
                },
            }
        })
    }

    fn apply_relation(&mut self, rel: Rel, f: R, a: TypeId, b: TypeId) -> RelResult {
        let ka = self.types[a].kind.clone();
        let kb = self.types[b].kind.clone();
        let none = Ok((false, None));
        match f {
            R::True => Ok((true, None)),
            R::EqTypevarTypevar | R::SubTypevarTypevar => {
                let (TypeKind::Typevar { name: na, .. }, TypeKind::Typevar { name: nb, .. }) =
                    (&ka, &kb)
                else {
                    return none;
                };
                if na == nb {
                    return Ok((true, None));
                }
                self.compare_or_infer_typevar(nb, Some(a), None, rel)
            },
            R::EqTypevarAny | R::SubTypevarAny => {
                let TypeKind::Typevar { name, .. } = &ka else { return none };
                self.compare_or_infer_typevar(name, None, Some(b), rel)
            },
            R::EqAnyTypevar | R::SubAnyTypevar => {
                let TypeKind::Typevar { name, .. } = &kb else { return none };
                self.compare_or_infer_typevar(name, Some(a), None, rel)
            },
            R::EmptytableNotUserdata => {
                Ok((!kb.record_like().is_some_and(|r| r.is_userdata), None))
            },
            R::InferEmptytable => {
                let inferred = self.infer_at(self.types[b].w, a)?;
                self.infer_emptytable(b, inferred);
                Ok((true, None))
            },
            R::InferEmptytableIfNotUserdata => {
                if ka.record_like().is_some_and(|r| r.is_userdata) {
                    return Ok((
                        false,
                        Some(self.errt("{} cannot be used with userdata type %s", &[a])),
                    ));
                }
                let inferred = self.infer_at(self.types[b].w, a)?;
                self.infer_emptytable(b, inferred);
                Ok((true, None))
            },
            R::EqTupletable | R::SubTupletableTupletable => {
                let (TypeKind::Tupletable { types: ta }, TypeKind::Tupletable { types: tb }) =
                    (&ka, &kb)
                else {
                    return none;
                };
                for i in 0..ta.len().min(tb.len()) {
                    let ok = match rel {
                        Rel::Eqtype => self.same(ta[i], tb[i])?,
                        Rel::Subtype => self.is(ta[i], tb[i])?,
                    };
                    if !ok {
                        let msg = format!("in tuple entry {}: got %s, expected %s", i + 1);
                        return Ok((false, Some(self.errt(&msg, &[ta[i], tb[i]]))));
                    }
                }
                match rel {
                    Rel::Eqtype if ta.len() != tb.len() => {
                        Ok((false, Some(self.errt("tuples have different size", &[a, b]))))
                    },
                    Rel::Subtype if ta.len() > tb.len() => {
                        Ok((false, Some(self.errt("tuple %s is too big for tuple %s", &[a, b]))))
                    },
                    _ => Ok((true, None)),
                }
            },
            R::EqArray => {
                let (TypeKind::Array { elements: ea, .. }, TypeKind::Array { elements: eb, .. }) =
                    (&ka, &kb)
                else {
                    return none;
                };
                self.cmp(Rel::Eqtype, *ea, *eb)
            },
            R::EqMap | R::SubMapMap => {
                let (
                    TypeKind::Map { keys: ak, values: av },
                    TypeKind::Map { keys: bk, values: bv },
                ) = (&ka, &kb)
                else {
                    return none;
                };
                self.compare_map(*ak, *bk, *av, *bv, rel == Rel::Eqtype)
            },
            R::EqUnion => {
                let (TypeKind::Union { types: ta }, TypeKind::Union { types: tb }) = (&ka, &kb)
                else {
                    return none;
                };
                let ok = self.has_all_types_of(ta, tb)? && self.has_all_types_of(tb, ta)?;
                Ok((ok, None))
            },
            R::SameNominals => self.are_same_nominals(a, b),
            R::EqNominalTypedecl => {
                let ra = self.resolve_nominal(a)?;
                let TypeKind::Typedecl(decl) = &kb else { return none };
                self.cmp(Rel::Eqtype, ra, decl.def)
            },
            R::EqRecord => self.eqtype_record(a, b),
            R::EqInterface => Ok((self.types[a].typeid == self.types[b].typeid, None)),
            R::EqFunction => self.eqtype_function(a, b),
            R::EqSelfAny => {
                let s = self.type_of_self(self.types[a].w);
                self.cmp(Rel::Eqtype, s, b)
            },
            R::EqAnySelf => {
                let s = self.type_of_self(self.types[b].w);
                self.cmp(Rel::Eqtype, a, s)
            },
            R::EqGeneric => {
                let (
                    TypeKind::Generic { typeargs: ta, t: inner_a, .. },
                    TypeKind::Generic { typeargs: tb, t: inner_b, .. },
                ) = (&ka, &kb)
                else {
                    return none;
                };
                if ta.len() != tb.len() {
                    return none;
                }
                for (&x, &y) in ta.iter().zip(tb) {
                    if !self.same(x, y)? {
                        return none;
                    }
                }
                self.cmp(Rel::Eqtype, *inner_a, *inner_b)
            },
            R::SubTuple => {
                let at = self.tuple_items(a);
                let bt = self.tuple_items(b);
                if at.len() != bt.len() {
                    return none;
                }
                for (&x, &y) in at.iter().zip(&bt) {
                    if !self.is(x, y)? {
                        return none;
                    }
                }
                Ok((true, None))
            },
            R::SubTupleAny => {
                let ra = self.resolve_tuple(a);
                self.cmp(Rel::Subtype, ra, b)
            },
            R::SubUnionNominal => {
                let rb = self.resolve_nominal(b)?;
                if matches!(self.types[rb].kind, TypeKind::Union { .. }) {
                    return self.cmp(Rel::Subtype, a, rb);
                }
                Ok((self.forall_are_subtype_of(a, b)?, None))
            },
            R::SubUnionUnion => {
                let (TypeKind::Union { types: ta }, TypeKind::Union { types: tb }) = (&ka, &kb)
                else {
                    return none;
                };
                let mut used: Vec<(TypeId, TypeId)> = Vec::new();
                for &t in ta {
                    self.begin_scope();
                    let u = self.exists_supertype_in(t, tb)?;
                    self.end_scope()?;
                    let Some(u) = u else { return none };
                    if !used.iter().any(|(x, _)| *x == u) {
                        used.push((u, t));
                    }
                }
                for (u, t) in used {
                    self.is_a(t, u)?;
                }
                Ok((true, None))
            },
            R::ForallAreSubtypeOf => Ok((self.forall_are_subtype_of(a, b)?, None)),
            R::SubPolyAny => {
                let TypeKind::Poly { types } = &ka else { return none };
                if self.exists_supertype_in(b, types)?.is_some() {
                    return Ok((true, None));
                }
                Ok((
                    false,
                    Some(vec![err(
                        "cannot match against any alternatives of the polymorphic type",
                    )]),
                ))
            },
            R::SubNominalNominal => {
                let (ok, errs) = self.are_same_nominals(a, b)?;
                if ok {
                    return Ok((true, None));
                }
                let ra = self.resolve_nominal(a)?;
                let rb = self.resolve_nominal(b)?;
                let union_a = matches!(self.types[ra].kind, TypeKind::Union { .. });
                let union_b = matches!(self.types[rb].kind, TypeKind::Union { .. });
                if union_a || union_b {
                    return self.cmp(
                        Rel::Subtype,
                        if union_a { ra } else { a },
                        if union_b { rb } else { b },
                    );
                }
                if matches!(self.types[rb].kind, TypeKind::Interface(_)) {
                    return self.a_is_interface_b(a, b);
                }
                Ok((ok, errs))
            },
            R::SubNominalUnion => {
                let ra = self.resolve_nominal(a)?;
                if matches!(self.types[ra].kind, TypeKind::Union { .. }) {
                    return self.cmp(Rel::Subtype, ra, b);
                }
                let TypeKind::Union { types } = &kb else { return none };
                Ok((self.exists_supertype_in(a, types)?.is_some(), None))
            },
            R::SubtypeNominal => self.subtype_nominal(a, b),
            R::SubStringEnum => {
                let (TypeKind::String { literal }, TypeKind::Enum { enumset, .. }) = (&ka, &kb)
                else {
                    return none;
                };
                match literal {
                    None => Ok((false, Some(self.errt("%s is not a %s", &[a, b])))),
                    Some(l) if enumset.contains(l) => Ok((true, None)),
                    Some(_) => Ok((false, Some(self.errt("%s is not a member of %s", &[a, b])))),
                }
            },
            R::SubInterfaceInterface => {
                if self.in_interface_list(a, b)? {
                    return Ok((true, None));
                }
                self.cmp(Rel::Eqtype, a, b)
            },
            R::SubtypeArray => self.subtype_array(a, b),
            R::SubRecordTupletable => {
                if ka.record_like().is_some_and(|r| r.elements.is_some()) {
                    return self.apply_relation(rel, R::SubArrayTupletable, a, b);
                }
                none
            },
            R::SubTupletableRecord => {
                if kb.record_like().is_some_and(|r| r.elements.is_some()) {
                    return self.apply_relation(rel, R::SubTupletableArray, a, b);
                }
                none
            },
            R::SubTupletableArray => {
                let TypeKind::Tupletable { types } = &ka else { return none };
                let blen = match &kb {
                    TypeKind::Array { inferred_len, .. } => *inferred_len,
                    _ => None,
                };
                if let Some(blen) = blen
                    && blen > types.len() as i64
                {
                    let msg = format!(
                        "incompatible length, expected maximum length of {}, got {blen}",
                        types.len()
                    );
                    return Ok((false, Some(vec![err(msg)])));
                }
                let w = self.types[a].inferred_at.unwrap_or(self.types[a].w);
                let aa = match self.arraytype_from_tuple(w, a)? {
                    Ok(aa) => aa,
                    Err(errs) => return Ok((false, Some(errs))),
                };
                if !self.is(aa, b)? {
                    return Ok((
                        false,
                        Some(self.errt("got %s (from %s), expected %s", &[aa, a, b])),
                    ));
                }
                Ok((true, None))
            },
            R::SubTupletableMap => {
                let w = self.types[a].inferred_at.unwrap_or(self.types[a].w);
                let aa = match self.arraytype_from_tuple(w, a)? {
                    Ok(aa) => aa,
                    Err(_) => {
                        return Ok((
                            false,
                            Some(self.errt("Unable to convert tuple %s to map", &[a])),
                        ));
                    },
                };
                let TypeKind::Array { elements, .. } = self.types[aa].kind else { return none };
                let TypeKind::Map { keys, values } = kb else { return none };
                let integer = self.types.add(self.types[a].w, TypeKind::Integer);
                self.compare_map(integer, keys, elements, values, false)
            },
            R::SubtypeRecord => self.subtype_record(a, b),
            R::SubRecordInterface => {
                if self.in_interface_list(a, b)? {
                    return Ok((true, None));
                }
                if ka.record_like().is_some_and(|r| r.declname.is_none()) {
                    return self.subtype_record(a, b);
                }
                none
            },
            R::SubRecordMap => {
                let TypeKind::Map { keys, values } = kb else { return none };
                let string = self.types.add(self.types[b].w, TypeKind::string());
                if !self.is(keys, string)? {
                    return Ok((
                        false,
                        Some(vec![err("can't match a record to a map with non-string keys")]),
                    ));
                }
                let fields: Vec<(String, TypeId)> = ka
                    .record_like()
                    .map(|r| r.fields.iter().map(|(k, &v)| (k.clone(), v)).collect())
                    .unwrap_or_default();
                for (k, f) in fields {
                    if let TypeKind::Enum { enumset, .. } = &self.types[keys].kind
                        && !enumset.contains(&k)
                    {
                        return Ok((
                            false,
                            Some(vec![err(format!("key is not an enum value: {k}"))]),
                        ));
                    }
                    if !self.is(f, values)? {
                        return Ok((
                            false,
                            Some(vec![err(
                                "record is not a valid map; not all fields have the same type",
                            )]),
                        ));
                    }
                }
                Ok((true, None))
            },
            R::SubArrayRecord => {
                if kb.record_like().is_some_and(|r| r.elements.is_some()) {
                    return self.subtype_array(a, b);
                }
                none
            },
            R::SubArrayMap => {
                let TypeKind::Array { elements, .. } = ka else { return none };
                let TypeKind::Map { keys, values } = kb else { return none };
                let integer = self.types.add(self.types[a].w, TypeKind::Integer);
                self.compare_map(integer, keys, elements, values, false)
            },
            R::SubArrayTupletable => {
                let (elements, alen) = match &ka {
                    TypeKind::Array { elements, inferred_len, .. } => {
                        (*elements, inferred_len.unwrap_or(0))
                    },
                    k => match k.record_like().and_then(|r| r.elements) {
                        Some(e) => (e, 0),
                        None => return none,
                    },
                };
                let TypeKind::Tupletable { types } = &kb else { return none };
                if alen > types.len() as i64 {
                    let msg = format!(
                        "incompatible length, expected maximum length of {}, got {alen}",
                        types.len()
                    );
                    return Ok((false, Some(vec![err(msg)])));
                }
                let n = if alen > 0 { alen as usize } else { types.len() };
                for (i, &bt) in types.iter().enumerate().take(n) {
                    if !self.is(elements, bt)? {
                        let msg = format!(
                            "tuple entry {} of type %s does not match type of array elements, which is %s",
                            i + 1
                        );
                        return Ok((false, Some(self.errt(&msg, &[bt, elements]))));
                    }
                }
                Ok((true, None))
            },
            R::SubMapArray => {
                let TypeKind::Map { keys, values } = ka else { return none };
                let TypeKind::Array { elements, .. } = kb else { return none };
                let integer = self.types.add(self.types[b].w, TypeKind::Integer);
                self.compare_map(keys, integer, values, elements, false)
            },
            R::SubTypedeclAny => {
                let TypeKind::Typedecl(decl) = &ka else { return none };
                self.cmp(Rel::Subtype, decl.def, b)
            },
            R::SubFunction => self.subtype_function(a, b),
            R::SubSelfAny => {
                let s = self.type_of_self(self.types[a].w);
                self.cmp(Rel::Subtype, s, b)
            },
            R::SubTypeargTypearg => {
                let (TypeKind::Typearg { name: na, .. }, TypeKind::Typearg { name: nb, .. }) =
                    (&ka, &kb)
                else {
                    return none;
                };
                Ok((na == nb, None))
            },
            R::SubTypeargAny => match ka {
                TypeKind::Typearg { constraint: Some(c), .. } => self.cmp(Rel::Subtype, c, b),
                _ => none,
            },
            R::SubGenericAny => {
                let w = self.types[a].w;
                let Some(aa) = self.apply_generic(w, a, None)? else {
                    return none;
                };
                self.cmp(Rel::Subtype, aa, b)
            },
            R::SubAnyEmptytable => {
                Ok((false, Some(self.errt("assigning %s to a variable declared with {}", &[a]))))
            },
            R::SubAnyUnresolvedEmptytableValue => {
                let w = self.types[b].w;
                self.infer_emptytable_from_unresolved_value_pub(w, b, a)?;
                Ok((true, None))
            },
            R::SubAnyGeneric => {
                let w = self.types[b].w;
                let Some(bb) = self.apply_generic(w, b, None)? else {
                    return none;
                };
                self.cmp(Rel::Subtype, a, bb)
            },
            R::SubAnySelf => {
                let s = self.type_of_self(self.types[b].w);
                self.cmp(Rel::Subtype, a, s)
            },
            R::SubAnyTuple => {
                let w = self.types[a].w;
                let tuple = self.types.add(w, TypeKind::Tuple { tuple: vec![a], is_va: false });
                self.cmp(Rel::Subtype, tuple, b)
            },
            R::SubAnyTypedecl => {
                let TypeKind::Typedecl(decl) = &kb else { return none };
                self.cmp(Rel::Subtype, a, decl.def)
            },
            R::SubAnyTypearg => match kb {
                TypeKind::Typearg { constraint: Some(c), .. } => self.cmp(Rel::Subtype, a, c),
                _ => none,
            },
            R::ExistsSupertypeIn => {
                let TypeKind::Union { types } = &kb else { return none };
                Ok((self.exists_supertype_in(a, types)?.is_some(), None))
            },
            R::SubAnyPoly => {
                let TypeKind::Poly { types } = &kb else { return none };
                for &t in types {
                    if !self.is(a, t)? {
                        return Ok((
                            false,
                            Some(vec![err(
                                "cannot match against all alternatives of the polymorphic type",
                            )]),
                        ));
                    }
                }
                Ok((true, None))
            },
        }
    }

    fn has_all_types_of(&mut self, t1s: &[TypeId], t2s: &[TypeId]) -> Result<bool, Error> {
        for &t1 in t1s {
            let mut found = false;
            for &t2 in t2s {
                if self.same(t2, t1)? {
                    found = true;
                    break;
                }
            }
            if !found {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// First member of `xs` that `t` is a subtype of, like
    /// `TypeChecker:exists_supertype_in`.
    pub fn exists_supertype_in(
        &mut self,
        t: TypeId,
        xs: &[TypeId],
    ) -> Result<Option<TypeId>, Error> {
        for &x in xs {
            if self.is(t, x)? {
                return Ok(Some(x));
            }
        }
        Ok(None)
    }

    fn forall_are_subtype_of(&mut self, a: TypeId, t: TypeId) -> Result<bool, Error> {
        let TypeKind::Union { types } = self.types[a].kind.clone() else { return Ok(false) };
        for x in types {
            if !self.is(x, t)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn compare_map(
        &mut self,
        ak: TypeId,
        bk: TypeId,
        av: TypeId,
        bv: TypeId,
        no_hack: bool,
    ) -> RelResult {
        let (mut ok1, mut errs_k) = self.is_a(bk, ak)?;
        let (mut ok2, mut errs_v) = self.is_a(av, bv)?;
        if matches!(self.types[bk].kind, TypeKind::Any) && !no_hack {
            (ok1, errs_k) = (true, Vec::new());
        }
        if matches!(self.types[bv].kind, TypeKind::Any) && !no_hack {
            (ok2, errs_v) = (true, Vec::new());
        }
        if ok1 && ok2 {
            return Ok((true, None));
        }
        for e in &mut errs_k {
            e.msg = format!("in map key: {}", e.msg);
        }
        for e in &mut errs_v {
            e.msg = format!("in map value: {}", e.msg);
        }
        errs_k.extend(errs_v);
        Ok((false, Some(errs_k)))
    }

    /// Like `TypeChecker:compare_or_infer_typevar`.
    fn compare_or_infer_typevar(
        &mut self,
        typevar: &str,
        a: Option<TypeId>,
        b: Option<TypeId>,
        rel: Rel,
    ) -> RelResult {
        let (vt, constraint) = match self.find_var_type_full(typevar, VarUse::Use) {
            Some((t, _, c)) => (t, c),
            None => (None, None),
        };
        if let Some(vt) = vt {
            return self.cmp(rel, a.unwrap_or(vt), b.unwrap_or(vt));
        }
        let Some(other) = a.or(b) else { return Ok((false, None)) };
        if let Some(c) = constraint {
            if !self.is(other, c)? {
                let msg = format!(
                    "given type %s does not satisfy %s constraint in type variable {}",
                    super::show::display_typevar(typevar)
                );
                return Ok((false, Some(self.errt(&msg, &[other, c]))));
            }
            if self.same(other, c)? {
                return Ok((true, None));
            }
        }
        let (r, errs) = self.resolve_typevars(other)?;
        if !errs.is_empty() {
            return Ok((false, Some(errs)));
        }
        match &self.types[r].kind {
            TypeKind::BooleanContext => return Ok((true, None)),
            TypeKind::Typevar { name, .. } if name == typevar => return Ok((true, None)),
            _ => {},
        }
        self.add_var(None, typevar, r, None, None)?;
        Ok((true, None))
    }

    /// The record `self` refers to, like `TypeChecker:type_of_self`.
    pub fn type_of_self(&mut self, w: Where) -> TypeId {
        match self.find_var_type("@self", VarUse::Use) {
            Some((Some(t), _)) => match &self.types[t].kind {
                TypeKind::Typedecl(decl) => decl.def,
                _ => t,
            },
            _ => self.types.add(w, TypeKind::Invalid),
        }
    }

    fn in_interface_list(&mut self, r: TypeId, iface: TypeId) -> Result<bool, Error> {
        let list = self.types[r].kind.record_like().and_then(|r| r.interface_list.clone());
        for t in list.into_iter().flatten() {
            if self.is(t, iface)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn a_is_interface_b(&mut self, a: TypeId, b: TypeId) -> RelResult {
        let (TypeKind::Nominal(na), TypeKind::Nominal(nb)) =
            (self.types[a].kind.clone(), self.types[b].kind.clone())
        else {
            return Ok((false, None));
        };
        let (Some(af), Some(_)) = (na.found, nb.found) else { return Ok((false, None)) };
        let TypeKind::Typedecl(decl) = &self.types[af].kind else { return Ok((false, None)) };
        let mut def = decl.def;
        if matches!(self.types[def].kind, TypeKind::Generic { .. }) {
            let w = self.types[a].w;
            match self.apply_generic(w, def, na.typevals.clone())? {
                Some(d) => def = d,
                None => return self.unsupported("failed generic application", w),
            }
        }
        if self.types[def].kind.record_like().is_some() && self.in_interface_list(def, b)? {
            return Ok((true, None));
        }
        let rb = self.resolve_nominal(b)?;
        self.cmp(Rel::Subtype, a, rb)
    }

    fn subtype_nominal(&mut self, a: TypeId, b: TypeId) -> RelResult {
        let ra = if matches!(self.types[a].kind, TypeKind::Nominal(_)) {
            self.resolve_nominal(a)?
        } else {
            a
        };
        let rb = if matches!(self.types[b].kind, TypeKind::Nominal(_)) {
            self.resolve_nominal(b)?
        } else {
            b
        };
        let (ok, errs) = self.is_a(ra, rb)?;
        if errs.len() == 1 && errs[0].msg.starts_with("got ") {
            return Ok((false, None));
        }
        Ok((ok, Some(errs)))
    }

    fn subtype_array(&mut self, a: TypeId, b: TypeId) -> RelResult {
        let elements_of = |k: &TypeKind| match k {
            TypeKind::Array { elements, consttypes, .. } => (Some(*elements), consttypes.clone()),
            k => (k.record_like().and_then(|r| r.elements), None),
        };
        let (ea, consttypes) = elements_of(&self.types[a].kind);
        let (eb, _) = elements_of(&self.types[b].kind);
        let (Some(ea), Some(eb)) = (ea, eb) else { return Ok((false, None)) };
        if !self.is(ea, eb)? {
            return Ok((false, None));
        }
        if let Some(cts) = consttypes
            && cts.len() > 1
        {
            for e in cts {
                if !self.is(e, eb)? {
                    return Ok((false, Some(self.errt("%s is not a member of %s", &[e, eb]))));
                }
            }
        }
        Ok((true, None))
    }

    fn subtype_record(&mut self, a: TypeId, b: TypeId) -> RelResult {
        let (Some(ra), Some(rb)) =
            (self.types[a].kind.record_like().cloned(), self.types[b].kind.record_like().cloned())
        else {
            return Ok((false, None));
        };
        if let (Some(ea), Some(eb)) = (ra.elements, rb.elements)
            && !self.is(ea, eb)?
        {
            return Ok((false, Some(vec![err("array parts have incompatible element types")])));
        }
        if ra.is_userdata != rb.is_userdata {
            let msg = if ra.is_userdata {
                "userdata is not a record"
            } else {
                "record is not a userdata"
            };
            return Ok((false, Some(vec![err(msg)])));
        }
        let mut errs = Vec::new();
        for k in &ra.field_order() {
            let ak = ra.fields[k];
            if let Some(&bk) = rb.fields.get(k) {
                let (ok, field_errs) = self.is_a(ak, bk)?;
                if !ok {
                    for e in field_errs {
                        errs.push(PendingError {
                            foreign: e.foreign,
                            at: e.at,
                            msg: format!("record field doesn't match: {k}: {}", e.msg),
                        });
                    }
                }
            }
        }
        if !errs.is_empty() {
            let prefix = format!("{} is not a {}: ", self.show(a), self.show(b));
            for e in &mut errs {
                e.msg = format!("{prefix}{}", e.msg);
            }
            return Ok((false, Some(errs)));
        }
        Ok((true, None))
    }

    fn eqtype_record(&mut self, a: TypeId, b: TypeId) -> RelResult {
        let ea = self.types[a].kind.record_like().and_then(|r| r.elements);
        let eb = self.types[b].kind.record_like().and_then(|r| r.elements);
        if ea.is_some() != eb.is_some() {
            return Ok((false, Some(vec![err("types do not have the same array interface")])));
        }
        if let (Some(ea), Some(eb)) = (ea, eb) {
            let (ok, errs) = self.same_type(ea, eb)?;
            if !ok {
                return Ok((false, Some(errs)));
            }
        }
        let (ok, errs) = self.subtype_record(a, b)?;
        if !ok {
            return Ok((false, errs));
        }
        let (ok, errs) = self.subtype_record(b, a)?;
        if !ok {
            return Ok((false, errs));
        }
        Ok((true, None))
    }

    fn eqtype_function(&mut self, a: TypeId, b: TypeId) -> RelResult {
        let (TypeKind::Function(fa), TypeKind::Function(fb)) =
            (self.types[a].kind.clone(), self.types[b].kind.clone())
        else {
            return Ok((false, None));
        };
        let argdelta = usize::from(fa.is_method);
        let (aargs, bargs) = (self.tuple_items(fa.args), self.tuple_items(fb.args));
        if aargs.len() != bargs.len() {
            if fa.is_method != fb.is_method {
                return Ok((
                    false,
                    Some(vec![err(
                        "different number of input arguments: method and non-method are not the same type",
                    )]),
                ));
            }
            let msg = format!(
                "different number of input arguments: got {}, expected {}",
                aargs.len() as i64 - argdelta as i64,
                bargs.len() as i64 - argdelta as i64
            );
            return Ok((false, Some(vec![err(msg)])));
        }
        let (arets, brets) = (self.tuple_items(fa.rets), self.tuple_items(fb.rets));
        if arets.len() != brets.len() {
            let msg = format!(
                "different number of return values: got {}, expected {}",
                arets.len(),
                brets.len()
            );
            return Ok((false, Some(vec![err(msg)])));
        }
        let mut errs = Vec::new();
        let w = self.types[a].w;
        for i in 0..aargs.len() {
            let n = i as i64 + 1 - argdelta as i64;
            self.arg_check(
                Some(w),
                &mut errs,
                aargs[i],
                bargs[i],
                Variance::Invariant,
                "argument",
                Some(n),
            )?;
        }
        for i in 0..arets.len() {
            self.arg_check(
                Some(w),
                &mut errs,
                arets[i],
                brets[i],
                Variance::Invariant,
                "return",
                Some(i as i64 + 1),
            )?;
        }
        Ok((errs.is_empty(), Some(errs)))
    }

    fn subtype_function(&mut self, a: TypeId, b: TypeId) -> RelResult {
        let (TypeKind::Function(fa), TypeKind::Function(fb)) =
            (self.types[a].kind.clone(), self.types[b].kind.clone())
        else {
            return Ok((false, None));
        };
        let mut errs = Vec::new();
        let (aa, ba) = (self.tuple_items(fa.args), self.tuple_items(fb.args));
        let b_va = matches!(self.types[fb.args].kind, TypeKind::Tuple { is_va: true, .. });
        if !b_va && self.feat_arity && aa.len() > ba.len() && fa.min_arity > fb.min_arity {
            let msg = format!(
                "incompatible number of arguments: got {} %s, expected {} %s",
                self.show_arity(a),
                self.show_arity(b)
            );
            errs.extend(self.errt(&msg, &[fa.args, fb.args]));
        } else {
            let start = if fa.is_method || fb.is_method { 1 } else { 0 };
            for (i, &ai) in aa.iter().enumerate().skip(start) {
                let bi = ba.get(i).copied().or(if b_va { ba.last().copied() } else { None });
                if let Some(bi) = bi {
                    self.arg_check(
                        None,
                        &mut errs,
                        ai,
                        bi,
                        Variance::Bivariant,
                        "argument",
                        Some(i as i64 + 1),
                    )?;
                }
            }
        }
        let (ar, br) = (self.tuple_items(fa.rets), self.tuple_items(fb.rets));
        let b_rets_va = matches!(self.types[fb.rets].kind, TypeKind::Tuple { is_va: true, .. });
        let diff_by_va = br.len() as i64 - ar.len() as i64 == 1 && b_rets_va;
        if ar.len() < br.len() && !diff_by_va {
            let msg = format!(
                "incompatible number of returns: got {} %s, expected {} %s",
                ar.len(),
                br.len()
            );
            errs.extend(self.errt(&msg, &[fa.rets, fb.rets]));
        } else {
            let nrets = if diff_by_va { br.len() - 1 } else { br.len() };
            for i in 0..nrets {
                self.arg_check(
                    None,
                    &mut errs,
                    ar[i],
                    br[i],
                    Variance::Bivariant,
                    "return",
                    Some(i as i64 + 1),
                )?;
            }
        }
        Ok((errs.is_empty(), Some(errs)))
    }

    /// Like `show_arity`.
    pub fn show_arity(&self, f: TypeId) -> String {
        let TypeKind::Function(f) = &self.types[f].kind else { return String::new() };
        let nfargs = self.tuple_items(f.args).len();
        let va = matches!(self.types[f.args].kind, TypeKind::Tuple { is_va: true, .. });
        if f.min_arity < nfargs {
            if f.min_arity > 0 {
                let most = if va { String::new() } else { format!(" and at most {nfargs}") };
                format!("at least {}{most}", f.min_arity)
            } else if va {
                "any number".to_string()
            } else {
                format!("at most {nfargs}")
            }
        } else {
            nfargs.to_string()
        }
    }

    /// Compares an argument or return type, collecting the errors into
    /// `all_errs`, like `TypeChecker:arg_check`.
    #[allow(clippy::too_many_arguments)]
    pub fn arg_check(
        &mut self,
        w: Option<Where>,
        all_errs: &mut Vec<PendingError>,
        a: TypeId,
        b: TypeId,
        v: Variance,
        mode: &str,
        n: Option<i64>,
    ) -> Result<bool, Error> {
        let (mut ok, mut errs) = match v {
            Variance::Covariant => self.is_a(a, b)?,
            Variance::Contravariant => self.is_a(b, a)?,
            Variance::Bivariant => {
                let (ok, errs) = self.is_a(a, b)?;
                if ok || self.is(b, a)? {
                    return Ok(true);
                }
                (ok, errs)
            },
            Variance::Invariant => self.same_type(a, b)?,
        };
        if ok && matches!(self.types[b].kind, TypeKind::Nominal(_)) {
            let rb = self.resolve_nominal(b)?;
            if let Err(e) = self.ensure_not_abstract(rb) {
                ok = false;
                errs = vec![PendingError { foreign: false, at: w, msg: e }];
            }
        }
        if !ok {
            let prefix = match n {
                Some(n) => format!("{mode} {n}: "),
                None => format!("{mode}: "),
            };
            for e in errs {
                let mut at = e.at;
                if let Some(w) = w
                    && (e.foreign || at.is_none_or(|at| (w.y, w.x) > (at.y, at.x)))
                {
                    at = Some(w);
                }
                let foreign = e.foreign && at == e.at;
                all_errs.push(PendingError { foreign, at, msg: format!("{prefix}{}", e.msg) });
            }
            return Ok(false);
        }
        Ok(true)
    }

    /// Like `TypeChecker:are_same_nominals`.
    fn are_same_nominals(&mut self, t1: TypeId, t2: TypeId) -> RelResult {
        let t1f = self.nominal_found_type(t1);
        let t2f = self.nominal_found_type(t2);
        let (Some(t1f), Some(t2f)) = (t1f, t2f) else {
            let (TypeKind::Nominal(n1), TypeKind::Nominal(n2)) =
                (&self.types[t1].kind, &self.types[t2].kind)
            else {
                return Ok((false, Some(Vec::new())));
            };
            if n1.names[0] == n2.names[0] && self.st[0].pending_global_types.contains(&n1.names[0])
            {
                return Ok((true, None));
            }
            if t1f.is_none() {
                let w = self.types[t1].w;
                self.error(w, "unknown type %s", &[t1]);
            }
            if t2f.is_none() {
                let w = self.types[t2].w;
                self.error(w, "unknown type %s", &[t2]);
            }
            return Ok((false, Some(Vec::new())));
        };
        if self.types[t1f].typeid != self.types[t2f].typeid {
            return self.fail_nominals(t1, t2);
        }
        let (TypeKind::Nominal(n1), TypeKind::Nominal(n2)) =
            (self.types[t1].kind.clone(), self.types[t2].kind.clone())
        else {
            return Ok((true, None));
        };
        match (n1.typevals, n2.typevals) {
            (None, None) => Ok((true, None)),
            (Some(v1), Some(v2)) if v1.len() == v2.len() => {
                let mut errs = Vec::new();
                for (&x, &y) in v1.iter().zip(&v2) {
                    let (_, typeval_errs) = self.same_type(x, y)?;
                    let prefix = format!("type parameter <{}>: ", self.show(y));
                    for e in typeval_errs {
                        errs.push(PendingError {
                            foreign: e.foreign,
                            at: e.at,
                            msg: format!("{prefix}{}", e.msg),
                        });
                    }
                }
                Ok((errs.is_empty(), Some(errs)))
            },
            _ => Ok((true, None)),
        }
    }

    fn nominal_found_type(&mut self, nom: TypeId) -> Option<TypeId> {
        let TypeKind::Nominal(n) = &self.types[nom].kind else { return None };
        let typedecl = match n.found {
            Some(f) => f,
            None => {
                let names = n.names.clone();
                self.find_type(&names).0?
            },
        };
        let TypeKind::Typedecl(decl) = &self.types[typedecl].kind else { return None };
        Some(match &self.types[decl.def].kind {
            TypeKind::Generic { t, .. } => *t,
            _ => decl.def,
        })
    }

    fn fail_nominals(&mut self, t1: TypeId, t2: TypeId) -> RelResult {
        let mut t1name = self.show(t1);
        let mut t2name = self.show(t2);
        if t1name == t2name {
            self.resolve_nominal(t1)?;
            if let Some(f) = self.nominal_found(t1) {
                let ft = &self.types[f];
                t1name =
                    format!("{t1name} (defined in {}:{})", self.types.file_name(ft.w.f), ft.w.y);
            }
            self.resolve_nominal(t2)?;
            if let Some(f) = self.nominal_found(t2) {
                let ft = &self.types[f];
                t2name =
                    format!("{t2name} (defined in {}:{})", self.types.file_name(ft.w.f), ft.w.y);
            }
        }
        Ok((false, Some(vec![err(format!("{t1name} is not a {t2name}"))])))
    }

    fn nominal_found(&self, t: TypeId) -> Option<TypeId> {
        match &self.types[t].kind {
            TypeKind::Nominal(Nominal { found, .. }) => *found,
            _ => None,
        }
    }

    /// Replaces the variable an empty table was assigned to by one of the
    /// inferred type, like `TypeChecker:infer_emptytable`.
    pub fn infer_emptytable(&mut self, emptytable: TypeId, fresh_t: TypeId) {
        let TypeKind::Emptytable { declared_global, assigned_to: Some(name), .. } =
            &self.types[emptytable].kind
        else {
            return;
        };
        let name = name.clone();
        let nst = if *declared_global { 1 } else { self.st.len() };
        for i in (0..nst).rev() {
            if self.st[i].vars.contains_key(&name) {
                self.vars.push(Variable::new(fresh_t, None, None));
                let id = super::VarId(self.vars.len() - 1);
                self.st[i].vars.insert(name.clone(), id);
            }
        }
    }

    /// Like `infer_emptytable_from_unresolved_value`.
    pub fn infer_emptytable_from_unresolved_value_pub(
        &mut self,
        w: Where,
        u: TypeId,
        values: TypeId,
    ) -> Result<(), Error> {
        let TypeKind::UnresolvedEmptytableValue { emptytable_type: et } = self.types[u].kind else {
            return Ok(());
        };
        let TypeKind::Emptytable { keys, .. } = &self.types[et].kind else { return Ok(()) };
        let keys = *keys;
        if matches!(
            self.types[values].kind,
            TypeKind::Emptytable { .. } | TypeKind::UnresolvedEmptytableValue { .. }
        ) {
            return Ok(());
        }
        let numeric = keys
            .is_some_and(|k| matches!(self.types[k].kind, TypeKind::Number | TypeKind::Integer));
        let infer_to = match keys {
            Some(_) if numeric => self.types.add(w, TypeKind::array(values)),
            Some(k) => self.types.add(w, TypeKind::Map { keys: k, values }),
            None => return self.unsupported("empty table without key type", w),
        };
        let inferred = self.infer_at(w, infer_to)?;
        self.infer_emptytable(et, inferred);
        Ok(())
    }

    /// Union of types, flattened and without repeats, like `unite`.
    pub fn unite(&mut self, w: Where, types: &[TypeId], flatten_constants: bool) -> TypeId {
        if types.len() == 1 {
            return types[0];
        }
        let mut ts = Vec::new();
        let mut stack: Vec<TypeId> = Vec::new();
        let mut seen_names: HashSet<&'static str> = HashSet::from(["nil"]);
        let mut seen_ids: HashSet<u32> = HashSet::new();
        let mut i = 0;
        while i < types.len() || !stack.is_empty() {
            let t = match stack.pop() {
                Some(t) => t,
                None => {
                    i += 1;
                    types[i - 1]
                },
            };
            let t = self.resolve_tuple(t);
            if let TypeKind::Union { types: members } = &self.types[t].kind {
                stack.extend(members.iter().copied());
                continue;
            }
            let kind = &self.types[t].kind;
            let primitive = matches!(
                kind,
                TypeKind::Function(_)
                    | TypeKind::Enum { .. }
                    | TypeKind::Boolean
                    | TypeKind::String { .. }
                    | TypeKind::Nil
                    | TypeKind::Number
                    | TypeKind::Integer
                    | TypeKind::Thread
            );
            if primitive
                && (flatten_constants || matches!(kind, TypeKind::String { literal: None }))
            {
                if seen_names.insert(kind.typename()) {
                    ts.push(t);
                }
            } else {
                let typeid = match kind {
                    TypeKind::Nominal(Nominal { found: Some(f), .. }) => self.types[*f].typeid,
                    _ => self.types[t].typeid,
                };
                if seen_ids.insert(typeid) {
                    ts.push(t);
                }
            }
        }
        if ts.len() == 1 {
            return ts[0];
        }
        self.types.add(w, TypeKind::Union { types: ts })
    }

    /// Array type of the elements of a tuple table, like
    /// `TypeChecker:arraytype_from_tuple`.
    pub fn arraytype_from_tuple(
        &mut self,
        w: Where,
        tupletype: TypeId,
    ) -> Result<Result<TypeId, Vec<PendingError>>, Error> {
        let TypeKind::Tupletable { types } = self.types[tupletype].kind.clone() else {
            return Ok(Err(Vec::new()));
        };
        let element = self.unite(w, &types, true);
        let valid = !matches!(self.types[element].kind, TypeKind::Union { .. })
            || self.is_valid_union(element).is_ok();
        if valid {
            return Ok(Ok(self.types.add(w, TypeKind::array(element))));
        }
        let mut arr = self.types.add(w, TypeKind::array(types[0]));
        for &t in &types[1..] {
            let next = self.types.add(w, TypeKind::array(t));
            let expanded = self.expand_type(w, Some(arr), next)?;
            if !matches!(self.types[expanded].kind, TypeKind::Array { .. }) {
                return Ok(Err(self.errt("unable to convert tuple %s to array", &[tupletype])));
            }
            arr = expanded;
        }
        Ok(Ok(arr))
    }
}
