use std::collections::BTreeMap;

use super::Checker;
use crate::{
    Error,
    ast::{Fact, Kind, Node, TableKey, TokenKind},
    lower::unquote,
    types::{RecordLike, TypeId, TypeKind, Typedecl, Where},
};

/// Key whose repetition is reported, like `CheckableKey`.
#[derive(Debug, Clone)]
pub enum Key {
    Str(String),
    Num(f64, bool),
    Bool(bool),
}

impl PartialEq for Key {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Key::Str(a), Key::Str(b)) => a == b,
            (Key::Num(a, _), Key::Num(b, _)) => a == b,
            (Key::Bool(a), Key::Bool(b)) => a == b,
            _ => false,
        }
    }
}

impl Key {
    /// `tostring(key)`.
    pub fn text(&self) -> String {
        match self {
            Key::Str(s) => s.clone(),
            Key::Num(n, true) => format!("{}", *n as i64),
            Key::Num(n, false) => lua_float(*n),
            Key::Bool(b) => b.to_string(),
        }
    }
}

/// `tostring` of a Lua float.
pub fn lua_float(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 1e16 {
        format!("{n:.1}")
    } else {
        let s = format!("{n}");
        s
    }
}

/// What the table checks read of an entry of a table literal.
struct Item {
    w: Where,
    key_w: Where,
    value_w: Where,
    implicit: bool,
    constnum: Option<(f64, bool)>,
    boolean: Option<bool>,
    kname: Option<String>,
    ktype: TypeId,
    vtype: TypeId,
}

/// `constnum` of a node: the value of a number literal.
fn constnum(node: &Node) -> Option<(f64, bool)> {
    let Kind::Token(kind @ (TokenKind::Integer | TokenKind::Number), tk) = &node.kind else {
        return None;
    };
    let is_int = *kind == TokenKind::Integer;
    if let Some(hex) = tk.strip_prefix("0x").or_else(|| tk.strip_prefix("0X")) {
        return u64::from_str_radix(hex, 16).ok().map(|n| (n as f64, is_int));
    }
    tk.parse().ok().map(|n| (n, is_int))
}

fn is_positive_int(n: Option<(f64, bool)>) -> bool {
    n.is_some_and(|(n, _)| n >= 1.0 && n.fract() == 0.0)
}

impl Checker<'_> {
    /// `{ ... }`, like the `literal_table` callbacks.
    pub fn visit_table(&mut self, node: &mut Node) -> Result<TypeId, Error> {
        let w = node.w();
        let mut expected = node.info.expected;
        let context = node.info.expected_context.as_ref().map(|c| (c.kind, c.name.clone()));
        let Kind::LiteralTable(entries) = &mut node.kind else { return Ok(self.none) };
        if let Some(e) = expected {
            let mut decltype = self.structural(e)?;
            if let TypeKind::Typevar { constraint: Some(c), .. } = self.types[decltype].kind {
                let rc = self.structural(c)?;
                decltype = self.resolve_typedecl(rc);
            }
            if matches!(self.types[decltype].kind, TypeKind::Generic { .. }) {
                decltype = self.apply_generic(w, decltype, None)?.unwrap_or(decltype);
            }
            self.set_item_expectations(entries, decltype);
        }
        let mut items = Vec::new();
        for (n_implicit, entry) in entries.iter_mut().enumerate() {
            let _ = n_implicit;
            items.push(self.visit_table_item(entry)?);
        }
        node.info.known = Some(Fact::Truthy);
        let Some(exp) = expected else { return self.infer_table_literal(w, &items) };
        let mut decltype = self.structural(exp)?;
        let mut constraint = None;
        if let TypeKind::Typevar { constraint: Some(c), .. } = self.types[decltype].kind {
            let rc = self.resolve_typedecl(c);
            constraint = Some(rc);
            decltype = self.structural(rc)?;
        }
        if matches!(self.types[decltype].kind, TypeKind::Generic { .. }) {
            decltype = self.apply_generic(w, decltype, None)?.unwrap_or(decltype);
        }
        if let TypeKind::Union { types } = self.types[decltype].kind.clone() {
            let mut single: Option<(TypeId, TypeId)> = None;
            let mut several = false;
            for t in types {
                let rt = self.structural(t)?;
                if is_lua_table_type(&self.types[rt].kind) {
                    if single.is_some() {
                        several = true;
                        break;
                    }
                    single = Some((t, rt));
                }
            }
            if !several && let Some((t, rt)) = single {
                expected = Some(t);
                node.info.expected = Some(t);
                decltype = rt;
            }
        }
        if !is_lua_table_type(&self.types[decltype].kind) {
            return self.infer_table_literal(w, &items);
        }
        if self.types[decltype].kind.record_like().is_some() {
            self.begin_scope();
            let decl = self.types.add(
                w,
                TypeKind::Typedecl(Typedecl {
                    def: decltype,
                    closed: false,
                    is_alias: false,
                    is_nested_alias: false,
                }),
            );
            self.add_var(None, "@self", decl, None, None)?;
            decltype = self.resolve_self(decltype, true)?;
            self.end_scope()?;
        }
        let ctx_prefix = |name: Option<&str>| {
            let mut p = String::new();
            if let Some((kind, vname)) = &context {
                if !kind.is_empty() {
                    p.push_str(kind);
                    p.push_str(": ");
                }
                p.push_str(vname);
                p.push_str(": ");
            }
            if let Some(n) = name {
                p.push_str(n);
                p.push_str(": ");
            }
            p
        };
        let mut force_array: Option<TypeId> = None;
        let mut seen: Vec<(Key, Where)> = Vec::new();
        let n_items = items.len();
        let dkind = self.types[decltype].kind.clone();
        for (i, it) in items.iter().enumerate() {
            let cvtype = self.resolve_tuple(it.vtype);
            let key =
                it.kname.clone().map(Key::Str).or(it.constnum.map(|(n, int)| Key::Num(n, int))).or(
                    it.boolean
                        .filter(|_| matches!(self.types[it.ktype].kind, TypeKind::Boolean))
                        .map(Key::Bool),
                );
            self.check_redeclared_key(it.w, &ctx_prefix(None), &mut seen, key);
            let numeric_key =
                matches!(self.types[it.ktype].kind, TypeKind::Number | TypeKind::Integer);
            let array_elements = match &dkind {
                TypeKind::Array { elements, .. } => Some(*elements),
                k => k.record_like().and_then(|r| r.elements),
            };
            if let (Some(r), Some(ck)) = (dkind.record_like(), &it.kname) {
                match r.fields.get(ck) {
                    None => {
                        let msg = format!("{}unknown field {ck}", ctx_prefix(None));
                        self.error(it.w, &msg, &[]);
                    },
                    Some(&df) if matches!(self.types[df].kind, TypeKind::Typedecl(_)) => {
                        let msg = format!("{}cannot reassign a type", ctx_prefix(None));
                        self.error(it.w, &msg, &[]);
                    },
                    Some(&df) => {
                        self.assert_is_a_prefixed(
                            it.w,
                            cvtype,
                            df,
                            &format!("in record field: {ck}: "),
                        )?;
                    },
                }
            } else if let TypeKind::Tupletable { types } = &dkind
                && numeric_key
            {
                match it.constnum {
                    None => {
                        let msg = format!("{}unknown index in tuple %s", ctx_prefix(None));
                        self.error(it.w, &msg, &[decltype]);
                    },
                    Some((n, int)) => {
                        let dt = if n >= 1.0 && n.fract() == 0.0 {
                            types.get(n as usize - 1).copied()
                        } else {
                            None
                        };
                        let ntext = Key::Num(n, int).text();
                        match dt {
                            None => {
                                let msg = format!(
                                    "{}unexpected index {ntext} in tuple %s",
                                    ctx_prefix(None)
                                );
                                self.error(it.w, &msg, &[decltype]);
                            },
                            Some(dt) => {
                                let p = ctx_prefix(Some(&format!("in tuple: at index {ntext}")));
                                self.assert_is_a_prefixed(it.w, cvtype, dt, &p)?;
                            },
                        }
                    },
                }
            } else if let Some(elements) = array_elements.filter(|_| numeric_key) {
                let tuple = match &self.types[it.vtype].kind {
                    TypeKind::Tuple { tuple, .. } if i + 1 == n_items && it.implicit => {
                        Some(tuple.clone())
                    },
                    _ => None,
                };
                match tuple {
                    Some(tuple) => {
                        for (ti, tt) in tuple.into_iter().enumerate() {
                            let p = ctx_prefix(Some(&format!(
                                "expected an array: at index {}",
                                i + ti + 1
                            )));
                            self.assert_is_a_prefixed(it.w, tt, elements, &p)?;
                        }
                    },
                    None => {
                        let n = it
                            .constnum
                            .map_or("nil".to_string(), |(n, int)| Key::Num(n, int).text());
                        let p = ctx_prefix(Some(&format!("expected an array: at index {n}")));
                        self.assert_is_a_prefixed(it.w, cvtype, elements, &p)?;
                    },
                }
            } else if it.implicit {
                if let TypeKind::Map { keys, values } = dkind {
                    let integer = self.types.add(it.key_w, TypeKind::Integer);
                    self.assert_is_a_prefixed(
                        it.key_w,
                        integer,
                        keys,
                        &ctx_prefix(Some("in map key")),
                    )?;
                    self.assert_is_a_prefixed(
                        it.value_w,
                        cvtype,
                        values,
                        &ctx_prefix(Some("in map value")),
                    )?;
                }
                force_array = Some(self.expand_type(it.w, force_array, it.vtype)?);
            } else if let TypeKind::Map { keys, values } = dkind {
                force_array = None;
                self.assert_is_a_prefixed(
                    it.key_w,
                    it.ktype,
                    keys,
                    &ctx_prefix(Some("in map key")),
                )?;
                self.assert_is_a_prefixed(
                    it.value_w,
                    cvtype,
                    values,
                    &ctx_prefix(Some("in map value")),
                )?;
            } else {
                let msg =
                    format!("{}unexpected key of type %s in table of type %s", ctx_prefix(None));
                self.error(it.w, &msg, &[it.ktype, decltype]);
            }
        }
        let t = match force_array {
            Some(fa) => self.types.add(w, TypeKind::array(fa)),
            None => expected.unwrap_or(exp),
        };
        let t = self.infer_at(w, t)?;
        if let TypeKind::Record(r) = &dkind {
            let rt = self.structural(t)?;
            if matches!(self.types[rt].kind, TypeKind::Record(_)) {
                let (total, missing) = self.total_record_check(r, &seen);
                node.info.is_total = total;
                node.info.missing = missing;
            }
        } else if matches!(dkind, TypeKind::Map { .. }) {
            let rt = self.structural(t)?;
            if let TypeKind::Map { keys, .. } = self.types[rt].kind {
                let rk = self.structural(keys)?;
                let (total, missing) = self.total_map_check(rk, &seen);
                node.info.is_total = total;
                node.info.missing = missing;
            }
        }
        Ok(constraint.unwrap_or(t))
    }

    /// Expected types of keys and values from the expected table type.
    fn set_item_expectations(&mut self, entries: &mut [Node], decltype: TypeId) {
        let dkind = self.types[decltype].kind.clone();
        for entry in entries.iter_mut() {
            let Kind::LiteralTableItem { key, value, .. } = &mut entry.kind else { continue };
            let (cn, cs) = match key {
                TableKey::Implicit(n) => (Some((*n as f64, true)), None),
                TableKey::Short(name) => (None, Some(name.clone())),
                TableKey::Long(k) => (constnum(k), match &k.kind {
                    Kind::Token(TokenKind::String, tk) => Some(unquote(tk).to_string()),
                    _ => None,
                }),
            };
            match &dkind {
                TypeKind::Tupletable { types } => {
                    if is_positive_int(cn) {
                        value.info.expected =
                            cn.and_then(|(n, _)| types.get(n as usize - 1).copied());
                    }
                },
                TypeKind::Map { keys, values } => {
                    match key {
                        TableKey::Long(k) => k.info.expected = Some(*keys),
                        _ => entry.info.expected = Some(*keys),
                    }
                    value.info.expected = Some(*values);
                },
                k => {
                    let elements = match k {
                        TypeKind::Array { elements, .. } => Some(*elements),
                        k => k.record_like().and_then(|r| r.elements),
                    };
                    if let Some(e) = elements
                        && cn.is_some()
                    {
                        value.info.expected = Some(e);
                    }
                },
            }
            if let Some(r) = dkind.record_like()
                && let Some(cs) = cs
            {
                value.info.expected = r.fields.get(&cs).copied();
            }
        }
    }

    /// One entry of a table literal, like the `literal_table_item` callback.
    fn visit_table_item(&mut self, entry: &mut Node) -> Result<Item, Error> {
        let w = entry.w();
        let key_expected = entry.info.expected;
        let Kind::LiteralTableItem { key, value, itemtype } = &mut entry.kind else {
            return self.unsupported("table entry", w);
        };
        let (ktype, key_w, constnum_v, conststr, boolean, implicit) = match key {
            TableKey::Implicit(n) => {
                (self.types.add(w, TypeKind::Integer), w, Some((*n as f64, true)), None, None, true)
            },
            TableKey::Short(name) => {
                let t = self.types.add(w, TypeKind::String { literal: Some(name.clone()) });
                let t = match key_expected {
                    Some(e) => {
                        let re = self.structural(e)?;
                        match &self.types[re].kind {
                            TypeKind::Enum { enumset, .. } if enumset.contains(name) => e,
                            _ => t,
                        }
                    },
                    None => t,
                };
                (t, w, None, Some(name.clone()), None, false)
            },
            TableKey::Long(k) => {
                let t = self.visit(k)?;
                let cs = match &k.kind {
                    Kind::Token(TokenKind::String, tk) => Some(unquote(tk).to_string()),
                    _ => None,
                };
                let b = match &k.kind {
                    Kind::Token(TokenKind::Boolean, tk) => Some(tk == "true"),
                    _ => None,
                };
                (t, k.w(), constnum(k), cs, b, false)
            },
        };
        let value_w = value.w();
        let mut vtype = self.visit(value)?;
        if let Some(it) = *itemtype {
            let it = self.visit_type(it)?;
            self.assert_is_a(value_w, vtype, it, Some("in table item"), None)?;
            vtype = it;
        }
        let vtype = self.ensure_not_method(vtype);
        Ok(Item {
            w,
            key_w,
            value_w,
            implicit,
            constnum: constnum_v,
            kname: conststr,
            boolean,
            ktype,
            vtype,
        })
    }

    /// Reports a key seen before, like `Errors:check_redeclared_key`.
    fn check_redeclared_key(
        &mut self,
        w: Where,
        prefix: &str,
        seen: &mut Vec<(Key, Where)>,
        key: Option<Key>,
    ) {
        let Some(key) = key else { return };
        if let Some((_, s)) = seen.iter().find(|(k, _)| *k == key) {
            let msg = format!(
                "{prefix}redeclared key {} (previously declared at {}:{}:{})",
                key.text(),
                self.filename,
                s.y,
                s.x
            );
            self.error(w, &msg, &[]);
        } else {
            seen.push((key, w));
        }
    }

    fn total_record_check(
        &self,
        r: &RecordLike,
        seen: &[(Key, Where)],
    ) -> (bool, Option<Vec<String>>) {
        let mut is_total = true;
        let mut missing: Option<Vec<String>> = None;
        for (k, &ftype) in &r.fields {
            let skip = match &self.types[ftype].kind {
                TypeKind::Typedecl(_) => true,
                TypeKind::Function(f) => f.is_record_function,
                _ => false,
            };
            if skip {
                continue;
            }
            if !seen.iter().any(|(s, _)| *s == Key::Str(k.clone())) {
                missing.get_or_insert_with(Vec::new).push(k.clone());
                is_total = false;
            }
        }
        (is_total, missing)
    }

    fn total_map_check(&self, keys: TypeId, seen: &[(Key, Where)]) -> (bool, Option<Vec<String>>) {
        let all: Vec<Key> = match &self.types[keys].kind {
            TypeKind::Enum { enumset, .. } => enumset.iter().cloned().map(Key::Str).collect(),
            TypeKind::Boolean => vec![Key::Bool(true), Key::Bool(false)],
            _ => return (false, None),
        };
        let mut is_total = true;
        let mut missing: Option<Vec<String>> = None;
        for k in all {
            if !seen.iter().any(|(s, _)| *s == k) {
                missing.get_or_insert_with(Vec::new).push(k.text());
                is_total = false;
            }
        }
        (is_total, missing)
    }

    /// Type of a table literal without an expected table type, like
    /// `infer_table_literal`.
    fn infer_table_literal(&mut self, w: Where, items: &[Item]) -> Result<TypeId, Error> {
        let (mut is_record, mut is_array, mut is_map) = (false, false, false);
        let (mut is_tuple, mut is_not_tuple) = (false, false);
        let mut last_array_idx: i64 = 1;
        let mut largest_array_idx: i64 = -1;
        let mut seen = Vec::new();
        let mut types: Option<BTreeMap<i64, TypeId>> = None;
        let mut fields: Option<indexmap::IndexMap<String, TypeId>> = None;
        let mut order: Vec<String> = Vec::new();
        let mut elements: Option<TypeId> = None;
        let (mut keys, mut values): (Option<TypeId>, Option<TypeId>) = (None, None);
        for (i, it) in items.iter().enumerate() {
            let key = match &it.kname {
                Some(k) => Some(Key::Str(k.clone())),
                None => it.constnum.map(|(n, int)| Key::Num(n, int)).or(it.boolean.map(Key::Bool)),
            };
            self.check_redeclared_key(it.w, "", &mut seen, key);
            let uvtype = self.resolve_tuple(it.vtype);
            if let Some(ck) = &it.kname {
                is_record = true;
                fields.get_or_insert_with(Default::default).insert(ck.clone(), uvtype);
                order.push(ck.clone());
            } else if matches!(self.types[it.ktype].kind, TypeKind::Number | TypeKind::Integer) {
                is_array = true;
                if !is_not_tuple {
                    is_tuple = true;
                }
                let ts = types.get_or_insert_with(BTreeMap::new);
                if it.implicit {
                    let tuple = match &self.types[it.vtype].kind {
                        TypeKind::Tuple { tuple, .. } if i + 1 == items.len() => {
                            Some(tuple.clone())
                        },
                        _ => None,
                    };
                    match tuple {
                        Some(tuple) => {
                            for c in tuple {
                                elements = Some(self.expand_type(w, elements, c)?);
                                let rc = self.resolve_tuple(c);
                                types.get_or_insert_with(BTreeMap::new).insert(last_array_idx, rc);
                                last_array_idx += 1;
                            }
                        },
                        None => {
                            ts.insert(last_array_idx, uvtype);
                            last_array_idx += 1;
                            elements = Some(self.expand_type(w, elements, uvtype)?);
                        },
                    }
                } else if !is_positive_int(it.constnum) {
                    elements = Some(self.expand_type(w, elements, uvtype)?);
                    is_not_tuple = true;
                } else if let Some((n, _)) = it.constnum {
                    ts.insert(n as i64, uvtype);
                    largest_array_idx = largest_array_idx.max(n as i64);
                    elements = Some(self.expand_type(w, elements, uvtype)?);
                }
                largest_array_idx = largest_array_idx.max(last_array_idx);
                if elements.is_none() {
                    is_array = false;
                }
            } else {
                is_map = true;
                let k = self.drop_constant_value(it.ktype);
                keys = Some(self.expand_type(w, keys, k)?);
                values = Some(self.expand_type(w, values, uvtype)?);
            }
        }
        let prefix = |ts: &Option<BTreeMap<i64, TypeId>>| -> Vec<TypeId> {
            let mut out = Vec::new();
            if let Some(ts) = ts {
                let mut i = 1;
                while let Some(&t) = ts.get(&i) {
                    out.push(t);
                    i += 1;
                }
            }
            out
        };
        let field_order = (order.len() != fields.as_ref().map_or(0, |f| f.len())).then_some(order);
        let t = if is_array && is_map {
            self.error(w, "cannot determine type of table literal", &[]);
            let integer = self.types.add(w, TypeKind::Integer);
            let k = self.expand_type(w, keys, integer)?;
            let v = match elements {
                Some(e) => self.expand_type(w, values, e)?,
                None => values.unwrap_or(self.none),
            };
            Some(self.types.add(w, TypeKind::Map { keys: k, values: v }))
        } else if is_record && is_array {
            let e = elements.unwrap_or(self.none);
            let arr = self.types.add(w, TypeKind::array(e));
            Some(self.types.add(
                w,
                TypeKind::Record(RecordLike {
                    fields: fields.unwrap_or_default(),
                    field_order: field_order.clone(),
                    elements,
                    interface_list: Some(vec![arr]),
                    ..RecordLike::default()
                }),
            ))
        } else if is_record && is_map {
            let k = keys.unwrap_or(self.none);
            if matches!(self.types[k].kind, TypeKind::String { .. }) {
                let mut v = values;
                let fs = fields.clone().unwrap_or_default();
                for k in field_order.clone().unwrap_or_else(|| fs.keys().cloned().collect()) {
                    v = Some(self.expand_type(w, v, fs[&k])?);
                }
                Some(self.types.add(w, TypeKind::Map { keys: k, values: v.unwrap_or(self.none) }))
            } else {
                self.error(w, "cannot determine type of table literal", &[]);
                None
            }
        } else if is_array {
            let mut pure_array = true;
            if !is_not_tuple {
                let all: Vec<TypeId> = types.iter().flatten().map(|(_, &t)| t).collect();
                let mut last: Option<TypeId> = None;
                for cur in all {
                    if let Some(l) = last
                        && !self.same_type(l, cur)?.0
                    {
                        pure_array = false;
                        break;
                    }
                    last = Some(cur);
                }
            }
            if pure_array {
                let e = elements.unwrap_or(self.none);
                Some(self.types.add(w, TypeKind::Array {
                    elements: e,
                    consttypes: Some(prefix(&types)),
                    inferred_len: Some(largest_array_idx - 1),
                }))
            } else {
                let t = self.types.add(w, TypeKind::Tupletable { types: prefix(&types) });
                let lw = self.types.localize(w);
                self.types[t].inferred_at = Some(lw);
                Some(t)
            }
        } else if is_record {
            Some(self.types.add(
                w,
                TypeKind::Record(RecordLike {
                    fields: fields.unwrap_or_default(),
                    field_order,
                    ..RecordLike::default()
                }),
            ))
        } else if is_map {
            let k = keys.unwrap_or(self.none);
            let v = values.unwrap_or(self.none);
            Some(self.types.add(w, TypeKind::Map { keys: k, values: v }))
        } else if is_tuple {
            let ts = prefix(&types);
            let empty = ts.is_empty();
            let t = self.types.add(w, TypeKind::Tupletable { types: ts });
            let lw = self.types.localize(w);
            self.types[t].inferred_at = Some(lw);
            if empty {
                self.error(w, "cannot determine type of tuple elements", &[]);
            }
            Some(t)
        } else {
            None
        };
        let t = match t {
            Some(t) => t,
            None => self.types.add(w, TypeKind::Emptytable {
                declared_at: None,
                declared_global: false,
                assigned_to: None,
                keys: None,
            }),
        };
        let lw = self.types.localize(w);
        self.types[t].w = lw;
        Ok(t)
    }

    /// Like `TypeChecker:expand_type`.
    pub fn expand_type(
        &mut self,
        w: Where,
        old: Option<TypeId>,
        new: TypeId,
    ) -> Result<TypeId, Error> {
        let Some(old) = old.filter(|&o| !matches!(self.types[o].kind, TypeKind::Nil)) else {
            return Ok(new);
        };
        if self.is_a(new, old)?.0 {
            return Ok(old);
        }
        if let Some(nr) = self.types[new].kind.record_like().cloned() {
            let mut keys = None;
            let mut values: Option<TypeId> = None;
            match self.types[old].kind.clone() {
                TypeKind::Map { keys: k, values: v } => {
                    if !matches!(self.types[k].kind, TypeKind::String { .. }) {
                        self.error(w, "cannot determine table literal type", &[]);
                        return Ok(old);
                    }
                    keys = Some(k);
                    values = Some(v);
                },
                k => {
                    if let Some(or) = k.record_like() {
                        keys = Some(self.types.add(w, TypeKind::string()));
                        for &f in or.fields.values() {
                            values = Some(self.expand_type(w, values, f)?);
                        }
                    }
                },
            }
            for &f in nr.fields.values() {
                values = Some(self.expand_type(w, values, f)?);
            }
            let (Some(keys), Some(values)) = (keys, values) else {
                return self.unsupported("expand_type without keys", w);
            };
            return Ok(self.types.add(w, TypeKind::Map { keys, values }));
        }
        Ok(self.unite(w, &[old, new], true))
    }
}

/// Like `is_lua_table_type`.
pub fn is_lua_table_type(kind: &TypeKind) -> bool {
    match kind {
        TypeKind::Array { .. } | TypeKind::Map { .. } | TypeKind::Tupletable { .. } => true,
        TypeKind::Record(r) | TypeKind::Interface(r) => !r.is_userdata,
        _ => false,
    }
}
