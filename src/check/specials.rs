use super::{Checker, calls::CallSite};
use crate::{
    Error,
    ast::Fact,
    types::{Function, Special, TypeId, TypeKind, Where},
};

/// What special functions read of an argument expression.
#[derive(Debug, Clone, Default)]
pub struct ArgNode {
    /// Position of the expression.
    pub w: Where,
    /// Name, when the expression is a variable.
    pub var: Option<String>,
    /// Value, when it is a number literal.
    pub constnum: Option<f64>,
    /// Contents, when it is a string literal.
    pub string: Option<String>,
    /// Value, when it is `true` or `false`.
    pub boolean: Option<bool>,
    /// What the expression being true tells.
    pub known: Option<Fact>,
}

/// Lua's `string.sub(s, i, i)` on bytes, `""` past the end.
fn at(s: &[u8], i: usize) -> Option<u8> { if i == 0 { None } else { s.get(i - 1).copied() } }

/// Like `pattern_findclassend` with `strict` off.
fn pattern_findclassend(pat: &[u8], mut i: usize) -> Result<(usize, bool), String> {
    match at(pat, i) {
        Some(b'%') => match at(pat, i + 1) {
            Some(b'f') => {
                if at(pat, i + 2) != Some(b'[') {
                    return Err("malformed pattern: missing '[' after %f".into());
                }
                let (e, _) = pattern_findclassend(pat, i + 2)?;
                Ok((e, false))
            },
            Some(b'b') => {
                if at(pat, i + 3).is_none() {
                    return Err("malformed pattern: need balanced characters".into());
                }
                Ok((i + 3, false))
            },
            None => Err("malformed pattern: expected class".into()),
            Some(c) if (b'1'..=b'9').contains(&c) => Ok((i + 1, false)),
            Some(_) => Ok((i + 1, true)),
        },
        Some(b'[') => {
            i += if at(pat, i + 1) == Some(b'^') { 2 } else { 1 };
            loop {
                match at(pat, i) {
                    None => return Err("malformed pattern: missing ']'".into()),
                    Some(b'%') => i += 2,
                    Some(_) => {
                        if at(pat, i + 1) == Some(b'-') {
                            i += 2;
                        } else {
                            i += 1;
                        }
                    },
                }
                if at(pat, i) == Some(b']') {
                    return Ok((i, true));
                }
            }
        },
        _ => Ok((i, true)),
    }
}

/// Kinds of the captures of a pattern, like `parse_pattern_string`.
fn parse_pattern_string(pat: &str, inclempty: bool) -> Result<Vec<TypeKind>, String> {
    let p = pat.as_bytes();
    let mut results = Vec::new();
    let mut i = if at(p, 1) == Some(b'^') { 2 } else { 1 };
    let mut unclosed: i64 = 0;
    while i <= p.len() {
        let c = at(p, i);
        if i == p.len() && c == Some(b'$') {
            break;
        }
        let (classend, canhavemul) = pattern_findclassend(p, i)?;
        let peek = at(p, classend + 1);
        if c == Some(b'(') && peek == Some(b')') {
            results.push(TypeKind::Integer);
            i += 2;
        } else if c == Some(b'(') {
            results.push(TypeKind::string());
            unclosed += 1;
            i += 1;
        } else if c == Some(b')') {
            unclosed -= 1;
            if unclosed < 0 {
                return Err("malformed pattern: unexpected ')'".into());
            }
            i += 1;
        } else if matches!(peek, Some(b'?' | b'+' | b'-' | b'*')) && canhavemul {
            i = classend + 2;
        } else {
            i = classend + 1;
        }
    }
    if inclempty && results.is_empty() {
        results.push(TypeKind::string());
    }
    if unclosed != 0 {
        let s = if unclosed == 1 { "" } else { "s" };
        return Err(format!("malformed pattern: {unclosed} capture{s} not closed"));
    }
    Ok(results)
}

/// Kinds of the arguments of a format string, like `parse_format_string`;
/// `Q` stands for the union `%q` takes.
fn parse_format_string(pat: &str) -> Result<Vec<char>, String> {
    let p = pat.as_bytes();
    let mut pos = 0;
    let mut results = Vec::new();
    while pos < p.len() {
        let Some(off) = p[pos..].iter().position(|&b| b == b'%') else { return Ok(results) };
        let mut endc = pos + off + 1;
        while endc < p.len() && b"-+#0123456789. ".contains(&p[endc]) {
            endc += 1;
        }
        let Some(&c) = p.get(endc) else {
            return Err("missing pattern specifier at end".into());
        };
        match c {
            b'A' | b'a' | b'E' | b'e' | b'f' | b'G' | b'g' => results.push('n'),
            b'c' | b'd' | b'i' | b'o' | b'u' | b'X' | b'x' => results.push('i'),
            b'q' => results.push('Q'),
            b'p' | b's' => results.push('a'),
            b'%' => {},
            _ => {
                let c = String::from_utf8_lossy(&p[endc..=endc]).into_owned();
                return Err(format!("invalid pattern specifier: '{c}'"));
            },
        }
        pos = endc + 1;
    }
    Ok(results)
}

fn skipnum(pos: usize, p: &[u8]) -> usize {
    let mut pos = pos;
    while pos < p.len() && p[pos].is_ascii_digit() {
        pos += 1;
    }
    pos
}

/// Kinds of the values of a `string.pack` format, like `parse_pack_string`.
fn parse_pack_string(pat: &str) -> Result<Vec<TypeKind>, String> {
    let p = pat.as_bytes();
    let mut pos = 0;
    let mut results = Vec::new();
    let mut skip_next = false;
    let expected_x = || Err("expected argument for 'X'".to_string());
    while pos < p.len() {
        let c = p[pos];
        let to_add = match c {
            b'<' | b'>' | b' ' | b'=' | b'x' => {
                if skip_next {
                    return expected_x();
                }
                pos += 1;
                None
            },
            b'X' => {
                if skip_next {
                    return expected_x();
                }
                skip_next = true;
                pos += 1;
                None
            },
            b'!' => {
                if skip_next {
                    return expected_x();
                }
                pos = skipnum(pos + 1, p);
                None
            },
            b'I' | b'i' => {
                pos = skipnum(pos + 1, p);
                Some(TypeKind::Integer)
            },
            b'b' | b'B' | b'h' | b'H' | b'l' | b'L' | b'j' | b'J' | b'T' => {
                pos += 1;
                Some(TypeKind::Integer)
            },
            b'f' | b'd' | b'n' => {
                pos += 1;
                Some(TypeKind::Number)
            },
            b'z' => {
                pos += 1;
                Some(TypeKind::string())
            },
            b's' | b'c' => {
                pos = skipnum(pos + 1, p);
                Some(TypeKind::string())
            },
            _ => {
                let c = String::from_utf8_lossy(&p[pos..=pos]).into_owned();
                return Err(format!("invalid format option: '{c}'"));
            },
        };
        if let Some(t) = to_add {
            if skip_next {
                skip_next = false;
            } else {
                results.push(t);
            }
        }
    }
    if skip_next {
        return expected_x();
    }
    Ok(results)
}

impl Checker<'_> {
    fn tuple_of(&mut self, w: Where, kinds: Vec<TypeKind>) -> Vec<TypeId> {
        kinds.into_iter().map(|k| self.types.add(w, k)).collect()
    }

    fn literal(&self, t: TypeId) -> Option<String> {
        match &self.types[t].kind {
            TypeKind::String { literal } => literal.clone(),
            _ => None,
        }
    }

    fn tuple(&mut self, w: Where, tuple: Vec<TypeId>) -> TypeId {
        self.types.add(w, TypeKind::Tuple { tuple, is_va: false })
    }

    /// Calls of the functions `tl` checks specially, like
    /// `special_functions`.
    pub fn special_call(
        &mut self,
        special: Special,
        site: &mut CallSite,
        a: TypeId,
        b: TypeId,
        argdelta: i64,
    ) -> Result<TypeId, Error> {
        let w = site.w;
        let bt = self.tuple_items(b);
        match special {
            Special::Pairs => {
                let Some(&first) = bt.first() else {
                    return Ok(self.invalid_at(w, "pairs requires an argument", &[]));
                };
                let t = self.structural(first)?;
                let kind = self.types[t].kind.clone();
                let arraylike = match &kind {
                    TypeKind::Array { .. } => true,
                    k => k.record_like().is_some_and(|r| r.elements.is_some()),
                };
                if arraylike {
                    self.warning(
                        "hint",
                        w,
                        "hint: applying pairs on an array: did you intend to apply ipairs?".into(),
                    );
                }
                if !matches!(kind, TypeKind::Map { .. }) {
                    let e2w = site.e2_w;
                    if let Some(r) = kind.record_like() {
                        let names = r.field_order();
                        self.match_all_record_field_names_pub(
                            e2w,
                            t,
                            &names,
                            "attempting pairs on a record with attributes of different types",
                        )?;
                        let ct = if matches!(kind, TypeKind::Record(_)) {
                            "{string:any}"
                        } else {
                            "{any:any}"
                        };
                        let msg = format!(
                            "hint: if you want to iterate over fields of a record, cast it to {ct}"
                        );
                        self.warning("hint", e2w, msg);
                    } else {
                        self.error(e2w, "cannot apply pairs on values of type: %s", &[t]);
                    }
                }
                Ok(self.type_check_function_call(site, a, b, argdelta, None, None)?.0)
            },
            Special::Ipairs => {
                let Some(&orig) = bt.first() else {
                    return Ok(self.invalid_at(w, "ipairs requires an argument", &[]));
                };
                let t = self.structural(orig)?;
                let e2w = site.e2_w;
                let kind = self.types[t].kind.clone();
                if matches!(kind, TypeKind::Tupletable { .. }) {
                    if self.arraytype_from_tuple(e2w, t)?.is_err() {
                        let msg = "attempting ipairs on tuple that's not a valid array: %s";
                        return Ok(self.invalid_at(e2w, msg, &[orig]));
                    }
                } else {
                    let arraylike = match &kind {
                        TypeKind::Array { .. } => true,
                        k => k.record_like().is_some_and(|r| r.elements.is_some()),
                    };
                    if !arraylike {
                        let msg = "attempting ipairs on something that's not an array: %s";
                        return Ok(self.invalid_at(e2w, msg, &[orig]));
                    }
                }
                Ok(self.type_check_function_call(site, a, b, argdelta, None, None)?.0)
            },
            Special::Rawget => {
                if bt.len() != 2 {
                    return Ok(self.invalid_at(w, "rawget expects two arguments", &[]));
                }
                let (Some(x), Some(y)) = (site.args.first().cloned(), site.args.get(1).cloned())
                else {
                    return self.unsupported("rawget arguments", w);
                };
                let t = self.type_check_index_args(&x, &y, bt[0], bt[1])?;
                Ok(self.tuple(w, vec![t]))
            },
            Special::Require => {
                let name = site.args.first().and_then(|a| a.string.clone());
                self.require_call(w, name, bt.len())
            },
            Special::Pcall | Special::Xpcall => {
                self.special_pcall_xpcall(special, site, a, b, argdelta)
            },
            _ => self.special_string_call(special, site, a, b, argdelta),
        }
    }

    /// `require(name)` with `nargs` arguments, `name` being the literal
    /// argument, like the `require` special function.
    pub fn require_call(
        &mut self,
        w: Where,
        name: Option<String>,
        nargs: usize,
    ) -> Result<TypeId, Error> {
        if nargs != 1 {
            return Ok(self.invalid_at(w, "require expects one literal argument", &[]));
        }
        let Some(name) = name else {
            let any = self.types.add(w, TypeKind::Any);
            return Ok(self.tuple(w, vec![any]));
        };
        match self.require_module(w, &name)? {
            (Some(t), _) => Ok(self.tuple(w, vec![t])),
            (None, None) => {
                let msg = format!("module not found: '{name}'");
                Ok(self.invalid_at(w, &msg, &[]))
            },
            (None, Some(_)) => {
                let msg = format!("no type information for required module: '{name}'");
                Ok(self.invalid_at(w, &msg, &[]))
            },
        }
    }

    /// The special functions other than `require`, `pcall` and `xpcall`.
    fn special_string_call(
        &mut self,
        special: Special,
        site: &mut CallSite,
        a: TypeId,
        b: TypeId,
        argdelta: i64,
    ) -> Result<TypeId, Error> {
        let w = site.w;
        let bt = self.tuple_items(b);
        let is_function = matches!(self.types[a].kind, TypeKind::Function(_));
        match special {
            Special::Pairs
            | Special::Ipairs
            | Special::Rawget
            | Special::Require
            | Special::Pcall
            | Special::Xpcall => self.unsupported("special function dispatch", w),
            Special::Assert => {
                site.known = Some(Fact::Truthy);
                let r = self.type_check_function_call(site, a, b, argdelta, None, None)?.0;
                let known = site.args.first().and_then(|x| x.known.clone());
                self.apply_facts(w, known.as_ref())?;
                Ok(r)
            },
            Special::StringPack => {
                if bt.is_empty() {
                    return Ok(self.invalid_at(
                        w,
                        "wrong number of arguments (given 0, expects at least 1)",
                        &[],
                    ));
                }
                let packstr = bt[0];
                if let Some(st) = self.literal(packstr).filter(|_| is_function) {
                    let items = match parse_pack_string(&st) {
                        Ok(i) => i,
                        Err(e) => {
                            let pw = self.types[packstr].w;
                            return Ok(self.invalid_at(pw, &e, &[]));
                        },
                    };
                    let mut items = self.tuple_of(w, items);
                    items.insert(0, self.types.add(w, TypeKind::string()));
                    if items.len() != bt.len() {
                        let msg = format!(
                            "wrong number of arguments (given {}, expects {})",
                            bt.len(),
                            items.len()
                        );
                        return Ok(self.invalid_at(w, &msg, &[]));
                    }
                    let or_args = self.tuple(w, items);
                    return Ok(self
                        .type_check_function_call(site, a, b, argdelta, Some(or_args), None)?
                        .0);
                }
                Ok(self.type_check_function_call(site, a, b, argdelta, None, None)?.0)
            },
            Special::StringUnpack => {
                if bt.len() < 2 || bt.len() > 3 {
                    let msg =
                        format!("wrong number of arguments (given {}, expects 2 or 3)", bt.len());
                    return Ok(self.invalid_at(w, &msg, &[]));
                }
                let packstr = bt[0];
                let mut rets = None;
                if let Some(st) = self.literal(packstr) {
                    let items = match parse_pack_string(&st) {
                        Ok(i) => i,
                        Err(e) => {
                            let pw = self.types[packstr].w;
                            return Ok(self.invalid_at(pw, &e, &[]));
                        },
                    };
                    let mut items = self.tuple_of(w, items);
                    items.push(self.types.add(w, TypeKind::Integer));
                    rets = Some(self.tuple(w, items));
                }
                Ok(self.type_check_function_call(site, a, b, argdelta, None, rets)?.0)
            },
            Special::StringFormat => {
                if bt.is_empty() {
                    return Ok(self.invalid_at(
                        w,
                        "wrong number of arguments (given 0, expects at least 1)",
                        &[],
                    ));
                }
                let fstr = bt[0];
                if let Some(st) = self.literal(fstr).filter(|_| is_function) {
                    let kinds = match parse_format_string(&st) {
                        Ok(k) => k,
                        Err(e) => {
                            let fw = self.types[fstr].w;
                            return Ok(self.invalid_at(fw, &e, &[]));
                        },
                    };
                    let mut items = vec![self.types.add(w, TypeKind::string())];
                    for k in kinds {
                        let t = match k {
                            'n' => self.types.add(w, TypeKind::Number),
                            'i' => self.types.add(w, TypeKind::Integer),
                            'a' => self.types.add(w, TypeKind::Any),
                            _ => {
                                let members = vec![
                                    self.types.add(w, TypeKind::string()),
                                    self.types.add(w, TypeKind::Number),
                                    self.types.add(w, TypeKind::Integer),
                                    self.types.add(w, TypeKind::Boolean),
                                    self.types.add(w, TypeKind::Nil),
                                ];
                                self.types.add(w, TypeKind::Union { types: members })
                            },
                        };
                        items.push(t);
                    }
                    if items.len() != bt.len() {
                        let msg = format!(
                            "wrong number of arguments (given {}, expects {})",
                            bt.len(),
                            items.len()
                        );
                        return Ok(self.invalid_at(w, &msg, &[]));
                    }
                    let or_args = self.tuple(w, items);
                    return Ok(self
                        .type_check_function_call(site, a, b, argdelta, Some(or_args), None)?
                        .0);
                }
                Ok(self.type_check_function_call(site, a, b, argdelta, None, None)?.0)
            },
            Special::StringMatch | Special::StringGmatch => {
                if bt.len() < 2 || bt.len() > 3 {
                    let msg =
                        format!("wrong number of arguments (given {}, expects 2 or 3)", bt.len());
                    return Ok(self.invalid_at(w, &msg, &[]));
                }
                let pat = bt[1];
                let mut rets = None;
                if let Some(st) = self.literal(pat) {
                    let items = match parse_pattern_string(&st, true) {
                        Ok(i) => i,
                        Err(e) => {
                            let pw = self.types[pat].w;
                            return Ok(self.invalid_at(pw, &e, &[]));
                        },
                    };
                    let items = self.tuple_of(w, items);
                    let caps = self.tuple(w, items);
                    rets = Some(if special == Special::StringGmatch {
                        let args = self.tuple(w, Vec::new());
                        let f = self.types.add(w, TypeKind::Function(Function::new(args, caps, 0)));
                        self.tuple(w, vec![f])
                    } else {
                        caps
                    });
                }
                Ok(self.type_check_function_call(site, a, b, argdelta, None, rets)?.0)
            },
            Special::StringFind => {
                if bt.len() < 2 || bt.len() > 4 {
                    let msg = format!(
                        "wrong number of arguments (given {}, expects at least 2 and at most 4)",
                        bt.len()
                    );
                    return Ok(self.invalid_at(w, &msg, &[]));
                }
                let plain_index = 4 + argdelta;
                let plainarg = usize::try_from(plain_index - 1).ok().and_then(|i| site.args.get(i));
                let plain_ok = plainarg.is_none_or(|p| p.boolean == Some(false));
                let pat = bt[1];
                let mut rets = None;
                if let Some(st) = self.literal(pat).filter(|_| plain_ok) {
                    let items = match parse_pattern_string(&st, false) {
                        Ok(i) => i,
                        Err(e) => {
                            let pw = self.types[pat].w;
                            return Ok(self.invalid_at(pw, &e, &[]));
                        },
                    };
                    let mut items = self.tuple_of(w, items);
                    let pw = self.types[pat].w;
                    items.insert(0, self.types.add(pw, TypeKind::Integer));
                    items.insert(0, self.types.add(pw, TypeKind::Integer));
                    rets = Some(self.tuple(w, items));
                }
                Ok(self.type_check_function_call(site, a, b, argdelta, None, rets)?.0)
            },
            Special::StringGsub => {
                if bt.len() < 3 || bt.len() > 4 {
                    let msg =
                        format!("wrong number of arguments (given {}, expects 3 or 4)", bt.len());
                    return Ok(self.invalid_at(w, &msg, &[]));
                }
                let pat = bt[1];
                let trepl = self.structural(bt[2])?;
                let has_fourth = bt.len() > 3;
                let mut args = None;
                if let Some(st) = self.literal(pat) {
                    let kinds = match parse_pattern_string(&st, true) {
                        Ok(i) => i,
                        Err(e) => {
                            let pw = self.types[pat].w;
                            return Ok(self.invalid_at(pw, &e, &[]));
                        },
                    };
                    let items = self.tuple_of(w, kinds);
                    let i1 = items[0];
                    let members = vec![
                        self.types.add(w, TypeKind::string()),
                        self.types.add(w, TypeKind::Integer),
                        self.types.add(w, TypeKind::Number),
                    ];
                    let expected_ret = self.types.add(w, TypeKind::Union { types: members });
                    let kind = self.types[trepl].kind.clone();
                    let replarg = if self.is_a(trepl, expected_ret)?.0 {
                        Some(expected_ret)
                    } else if matches!(kind, TypeKind::Map { .. }) {
                        Some(self.types.add(w, TypeKind::Map { keys: i1, values: expected_ret }))
                    } else if kind.record_like().is_some() {
                        if !matches!(self.types[i1].kind, TypeKind::String { .. }) {
                            let tw = self.types[trepl].w;
                            self.invalid_at(tw, "expected a table with integers as keys", &[]);
                        }
                        Some(self.types.add(w, TypeKind::Map { keys: i1, values: expected_ret }))
                    } else if matches!(kind, TypeKind::Array { .. }) {
                        if !matches!(self.types[i1].kind, TypeKind::Integer) {
                            let tw = self.types[trepl].w;
                            self.invalid_at(tw, "expected a table with strings as keys", &[]);
                        }
                        Some(self.types.add(w, TypeKind::array(expected_ret)))
                    } else if matches!(kind, TypeKind::Function(_)) {
                        let n = items.len();
                        let fargs = self.tuple(w, items);
                        let frets = self
                            .types
                            .add(w, TypeKind::Tuple { tuple: vec![expected_ret], is_va: true });
                        let min = if self.feat_arity { n } else { 0 };
                        Some(
                            self.types.add(w, TypeKind::Function(Function::new(fargs, frets, min))),
                        )
                    } else {
                        None
                    };
                    if let Some(replarg) = replarg {
                        let mut list = vec![
                            self.types.add(w, TypeKind::string()),
                            self.types.add(w, TypeKind::string()),
                            replarg,
                        ];
                        if has_fourth {
                            list.push(self.types.add(w, TypeKind::Integer));
                        }
                        args = Some(self.tuple(w, list));
                    }
                }
                Ok(self.type_check_function_call(site, a, b, argdelta, args, None)?.0)
            },
        }
    }

    fn special_pcall_xpcall(
        &mut self,
        special: Special,
        site: &mut CallSite,
        _a: TypeId,
        b: TypeId,
        argdelta: i64,
    ) -> Result<TypeId, Error> {
        let w = site.w;
        let isx = special == Special::Xpcall;
        let base_nargs = if isx { 2 } else { 1 };
        let boolean = self.types.add(w, TypeKind::Boolean);
        if site.args.len() < base_nargs {
            let msg = format!(
                "wrong number of arguments (given {}, expects at least {base_nargs})",
                site.args.len()
            );
            self.error(w, &msg, &[]);
            return Ok(self.tuple(w, vec![boolean]));
        }
        let mut bt = self.tuple_items(b);
        let ftype = bt.remove(0);
        let ftype = self.ensure_not_method(ftype);
        if isx {
            let arg2w = site.args[1].w;
            let msgh = bt.remove(0);
            let any = self.types.add(arg2w, TypeKind::Any);
            let margs = self.tuple(arg2w, vec![any]);
            let mrets = self.tuple(arg2w, Vec::new());
            let min = if self.feat_arity { 1 } else { 0 };
            let msgh_type =
                self.types.add(arg2w, TypeKind::Function(Function::new(margs, mrets, min)));
            self.assert_is_a(arg2w, msgh, msgh_type, Some("in message handler"), None)?;
        }
        if let TypeKind::Tuple { tuple, .. } = &mut self.types[b].kind {
            *tuple = bt;
        }
        let rest: Vec<_> = site.args[base_nargs..].to_vec();
        let mut fsite = CallSite {
            w,
            expected: None,
            receiver: None,
            colon: false,
            wargs: rest.iter().map(|x| x.w).collect(),
            args: rest,
            e2_w: site.e2_w,
            known: None,
        };
        let rets =
            self.type_check_funcall_delta(&mut fsite, ftype, b, argdelta + base_nargs as i64)?;
        self.last_expansion = None;
        if matches!(self.types[rets].kind, TypeKind::Invalid) {
            return Ok(rets);
        }
        if let TypeKind::Tuple { tuple, .. } = &mut self.types[rets].kind {
            tuple.insert(0, boolean);
        }
        Ok(rets)
    }
}
