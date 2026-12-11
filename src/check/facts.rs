use std::sync::Arc;

use indexmap::IndexMap;

use super::{Attribute, Checker, Specialization, VarUse};
use crate::{
    Error,
    ast::Fact,
    types::{TypeId, TypeKind, Where},
};

/// Facts about each variable, like the `{string:IsFact|EqFact}` tables.
type Facts = IndexMap<String, VarFact>;

/// `IsFact` or `EqFact` about one variable.
#[derive(Debug, Clone)]
struct VarFact {
    eq: bool,
    typ: TypeId,
    w: Where,
    no_infer: bool,
}

/// `facts_and`.
pub fn facts_and(_w: Where, f1: Option<Fact>, f2: Option<Fact>) -> Option<Fact> {
    if f1.is_none() && f2.is_none() {
        return None;
    }
    Some(Fact::And(f1.map(Arc::new), f2.map(Arc::new)))
}

/// `facts_or`.
pub fn facts_or(_w: Where, f1: Option<Fact>, f2: Option<Fact>) -> Option<Fact> {
    Some(Fact::Or(Arc::new(f1.unwrap_or(Fact::Truthy)), Arc::new(f2.unwrap_or(Fact::Truthy))))
}

/// `facts_not`.
pub fn facts_not(_w: Where, f1: Option<Fact>) -> Option<Fact> { f1.map(|f| Fact::Not(Arc::new(f))) }

fn is_truthy(f: &Option<Arc<Fact>>) -> bool { matches!(f.as_deref(), Some(Fact::Truthy)) }

impl Checker<'_> {
    fn intersect_types(
        &mut self,
        w: Where,
        mut t1: TypeId,
        mut t2: TypeId,
    ) -> Result<TypeId, Error> {
        if matches!(self.types[t2].kind, TypeKind::Union { .. }) {
            std::mem::swap(&mut t1, &mut t2);
        }
        if let TypeKind::Union { types } = self.types[t1].kind.clone() {
            let mut out = Vec::new();
            for t in types {
                if self.is_a(t, t2)?.0 {
                    out.push(t);
                }
            }
            if !out.is_empty() {
                return Ok(self.unite(w, &out, false));
            }
        }
        if self.is_a(t1, t2)?.0 {
            Ok(t1)
        } else if self.is_a(t2, t1)?.0 {
            Ok(t2)
        } else {
            Ok(self.types.add(w, TypeKind::Nil))
        }
    }

    fn resolve_if_union(&mut self, t: TypeId) -> Result<TypeId, Error> {
        let rt = self.structural(t)?;
        Ok(if matches!(self.types[rt].kind, TypeKind::Union { .. }) { rt } else { t })
    }

    fn subtract_types(&mut self, w: Where, t1: TypeId, t2: TypeId) -> Result<TypeId, Error> {
        let t1 = self.resolve_if_union(t1)?;
        let TypeKind::Union { types: t1types } = self.types[t1].kind.clone() else {
            return Ok(t1);
        };
        let t2 = self.resolve_if_union(t2)?;
        let t2types = match &self.types[t2].kind {
            TypeKind::Union { types } => types.clone(),
            _ => vec![t2],
        };
        let mut types = Vec::new();
        for at in t1types {
            let mut present = false;
            for &bt in &t2types {
                if self.same_type(at, bt)?.0 {
                    present = true;
                    break;
                }
            }
            if !present {
                types.push(at);
            }
        }
        if types.is_empty() {
            return Ok(self.types.add(w, TypeKind::Nil));
        }
        Ok(self.unite(w, &types, false))
    }

    fn check_only_type(&mut self, var: &str) -> Option<TypeId> {
        self.find_var_type(var, VarUse::CheckOnly).and_then(|(t, _)| t)
    }

    fn not_facts(&mut self, fs: Facts) -> Result<Facts, Error> {
        let mut ret = Facts::new();
        for (var, f) in fs {
            let Some(typ) = self.check_only_type(&var) else {
                let invalid = self.types.add(f.w, TypeKind::Invalid);
                ret.insert(var, VarFact { eq: true, typ: invalid, w: f.w, no_infer: f.no_infer });
                continue;
            };
            if f.eq || matches!(self.types[typ].kind, TypeKind::Typevar { .. }) {
                ret.insert(var, VarFact { eq: true, typ, w: f.w, no_infer: true });
            } else if !self.is_a(f.typ, typ)?.0 {
                let msg = format!(
                    "{var} (of type {}) can never be a {}",
                    self.show(typ),
                    self.show(f.typ)
                );
                self.warning("branch", f.w, msg);
                let invalid = self.types.add(f.w, TypeKind::Invalid);
                ret.insert(var, VarFact { eq: true, typ: invalid, w: f.w, no_infer: f.no_infer });
            } else {
                let typ = self.subtract_types(f.w, typ, f.typ)?;
                ret.insert(var, VarFact { eq: false, typ, w: f.w, no_infer: f.no_infer });
            }
        }
        Ok(ret)
    }

    fn eval_not(&mut self, f: Option<&Fact>) -> Result<Facts, Error> {
        crate::stack::grow(|| match f {
            None => Ok(Facts::new()),
            Some(Fact::Var { eq: false, var, typ, w, no_infer }) => {
                let mut fs = Facts::new();
                fs.insert(var.clone(), VarFact {
                    eq: false,
                    typ: *typ,
                    w: *w,
                    no_infer: *no_infer,
                });
                self.not_facts(fs)
            },
            Some(Fact::Not(f1)) => self.eval_fact(Some(f1)),
            Some(Fact::And(f1, f2)) if is_truthy(f2) => self.eval_not(f1.as_deref()),
            Some(Fact::Or(f1, f2)) if matches!(**f2, Fact::Truthy) => self.eval_not(Some(f1)),
            Some(Fact::And(f1, f2)) => {
                let a = self.eval_not(f1.as_deref())?;
                let b = self.eval_not(f2.as_deref())?;
                Ok(self.or_facts(a, b))
            },
            Some(Fact::Or(f1, f2)) => {
                let a = self.eval_not(Some(f1))?;
                let b = self.eval_not(Some(f2))?;
                self.and_facts(a, b)
            },
            Some(f) => {
                let fs = self.eval_fact(Some(f))?;
                self.not_facts(fs)
            },
        })
    }

    fn or_facts(&mut self, fs1: Facts, fs2: Facts) -> Facts {
        let mut ret = Facts::new();
        for (var, f) in fs2 {
            if let Some(f1) = fs1.get(&var) {
                let united = self.unite(f.w, &[f1.typ, f.typ], false);
                let eq = !(!f1.eq && !f.eq);
                ret.insert(var, VarFact { eq, typ: united, w: f.w, no_infer: false });
            }
        }
        ret
    }

    fn and_facts(&mut self, fs1: Facts, fs2: Facts) -> Result<Facts, Error> {
        let mut ret = Facts::new();
        let (mut has_is, mut has_eq) = (false, false);
        for (var, f) in &fs1 {
            let (eq, rt) = match fs2.get(var) {
                Some(f2) => (!(!f2.eq && !f.eq), self.intersect_types(f.w, f.typ, f2.typ)?),
                None => (true, f.typ),
            };
            if eq {
                has_eq = true;
            } else {
                has_is = true;
            }
            ret.insert(var.clone(), VarFact { eq, typ: rt, w: f.w, no_infer: f.no_infer });
        }
        for (var, f) in fs2 {
            if !fs1.contains_key(&var) {
                ret.insert(var, VarFact { eq: true, typ: f.typ, w: f.w, no_infer: f.no_infer });
                has_eq = true;
            }
        }
        if has_is && has_eq {
            for f in ret.values_mut() {
                f.eq = true;
            }
        }
        Ok(ret)
    }

    fn eval_fact(&mut self, f: Option<&Fact>) -> Result<Facts, Error> {
        crate::stack::grow(|| match f {
            None | Some(Fact::Truthy) => Ok(Facts::new()),
            Some(Fact::Var { eq: false, var, typ: ftyp, w, no_infer }) => {
                let mut fs = Facts::new();
                let fact = VarFact { eq: false, typ: *ftyp, w: *w, no_infer: *no_infer };
                let Some(typ) = self.check_only_type(var) else {
                    let invalid = self.types.add(*w, TypeKind::Invalid);
                    fs.insert(var.clone(), VarFact {
                        eq: false,
                        typ: invalid,
                        w: *w,
                        no_infer: false,
                    });
                    return Ok(fs);
                };
                if !matches!(self.types[typ].kind, TypeKind::Typevar { .. }) {
                    if self.is_a(typ, *ftyp)?.0 {
                        fs.insert(var.clone(), fact);
                        return Ok(fs);
                    } else if !self.is_a(*ftyp, typ)?.0 {
                        let msg = format!("{var} (of type %s) can never be a %s");
                        self.error(*w, &msg, &[typ, *ftyp]);
                        let invalid = self.types.add(*w, TypeKind::Invalid);
                        fs.insert(var.clone(), VarFact {
                            eq: false,
                            typ: invalid,
                            w: *w,
                            no_infer: false,
                        });
                        return Ok(fs);
                    }
                }
                fs.insert(var.clone(), fact);
                Ok(fs)
            },
            Some(Fact::Var { eq: true, var, typ, w, no_infer }) => {
                let mut fs = Facts::new();
                fs.insert(var.clone(), VarFact { eq: true, typ: *typ, w: *w, no_infer: *no_infer });
                Ok(fs)
            },
            Some(Fact::Not(f1)) => self.eval_not(Some(f1)),
            Some(Fact::And(f1, f2)) if is_truthy(f2) => self.eval_fact(f1.as_deref()),
            Some(Fact::Or(f1, f2)) if matches!(**f2, Fact::Truthy) => self.eval_not(Some(f1)),
            Some(Fact::And(f1, f2)) => {
                let a = self.eval_fact(f1.as_deref())?;
                let b = self.eval_fact(f2.as_deref())?;
                self.and_facts(a, b)
            },
            Some(Fact::Or(f1, f2)) => {
                let a = self.eval_fact(Some(f1))?;
                let b = self.eval_fact(Some(f2))?;
                Ok(self.or_facts(a, b))
            },
        })
    }

    /// Narrows the variables `known` is about, like
    /// `TypeChecker:apply_facts`.
    pub fn apply_facts(&mut self, w: Where, known: Option<&Fact>) -> Result<(), Error> {
        let Some(known) = known else { return Ok(()) };
        let facts = self.eval_fact(Some(known))?;
        for (v, f) in facts {
            if matches!(self.types[f.typ].kind, TypeKind::Invalid) {
                let msg = format!("cannot resolve a type for {v} here");
                self.error(w, &msg, &[]);
            }
            let t = if f.no_infer {
                self.types[f.typ].inferred_at = None;
                f.typ
            } else {
                self.infer_at(w, f.typ)?
            };
            self.add_var(None, &v, t, Some(Attribute::Const), Some(Specialization::Narrow))?;
        }
        Ok(())
    }
}
