use std::collections::HashMap;

use crate::types::{TypeId, TypeKind, Types};

/// Text of a type in messages, like `show_type` in `tl`.
pub fn show_type(types: &Types, t: TypeId) -> String { Shower::new(types, false).show(t) }

struct Shower<'a> {
    types: &'a Types,
    short: bool,
    seen: HashMap<TypeId, String>,
}

impl<'a> Shower<'a> {
    fn new(types: &'a Types, short: bool) -> Self { Self { types, short, seen: HashMap::new() } }

    fn show(&mut self, t: TypeId) -> String {
        if let Some(s) = self.seen.get(&t) {
            return s.clone();
        }
        let mut ret = self.base(t);
        if let Some(w) = self.types[t].inferred_at {
            ret.push_str(&inferred_msg(self.types, w, ""));
        }
        self.seen.insert(t, ret.clone());
        ret
    }

    fn list(&mut self, ts: &[TypeId], sep: &str) -> String {
        ts.iter().map(|&t| self.show(t)).collect::<Vec<_>>().join(sep)
    }

    fn base(&mut self, t: TypeId) -> String {
        crate::stack::grow(|| {
            if let Some(s) = self.seen.get(&t) {
                return s.clone();
            }
            self.seen.insert(t, "...".to_string());
            let types = self.types;
            match &types[t].kind {
                TypeKind::Nominal(n) => {
                    let name = n.names.join(".");
                    match &n.typevals {
                        Some(vals) => format!("{name}<{}>", self.list(vals, ", ")),
                        None => name,
                    }
                },
                TypeKind::SelfType { display_type: Some(d) } => self.base(*d),
                TypeKind::SelfType { display_type: None } => "self".to_string(),
                TypeKind::Tuple { tuple, is_va } => {
                    let mut list = self.list(tuple, ", ");
                    if *is_va {
                        list.push_str("...");
                    }
                    if self.short { list } else { format!("({list})") }
                },
                TypeKind::Tupletable { types: ts } => format!("{{{}}}", self.list(ts, ", ")),
                TypeKind::Poly { types: ts } => {
                    format!("polymorphic function (with types {})", self.list(ts, " and "))
                },
                TypeKind::Union { types: ts } => self.list(ts, " | "),
                TypeKind::Emptytable { .. } => "{}".to_string(),
                TypeKind::Map { keys, values } => {
                    format!("{{{} : {}}}", self.show(*keys), self.show(*values))
                },
                TypeKind::Array { elements, .. } => format!("{{{}}}", self.show(*elements)),
                TypeKind::Enum { declname, .. } => {
                    declname.clone().unwrap_or_else(|| "enum".to_string())
                },
                TypeKind::Record(r) | TypeKind::Interface(r) => {
                    let typename = types[t].kind.typename();
                    if self.short {
                        return r.declname.clone().unwrap_or_else(|| typename.to_string());
                    }
                    if let Some(declname) = &r.declname {
                        return format!("{typename} {declname}");
                    }
                    let mut out = format!("{typename} (");
                    if let Some(elements) = r.elements {
                        out.push_str(&format!("{{{}}}", self.show(elements)));
                    }
                    let fields: Vec<String> = r
                        .field_order()
                        .iter()
                        .map(|k| format!("{k}: {}", self.show(r.fields[k])))
                        .collect();
                    out.push_str(&fields.join("; "));
                    out.push(')');
                    out
                },
                TypeKind::Function(f) => {
                    let (args, args_va) = tuple_of(types, f.args);
                    let mut out = String::from("function(");
                    let shown: Vec<String> = args
                        .iter()
                        .enumerate()
                        .map(|(i, &v)| {
                            let prefix = if i + 1 == args.len() && args_va {
                                "...: "
                            } else if i + 1 > f.min_arity {
                                "? "
                            } else {
                                ""
                            };
                            format!("{prefix}{}", self.show(v))
                        })
                        .collect();
                    out.push_str(&shown.join(", "));
                    out.push(')');
                    let (rets, rets_va) = tuple_of(types, f.rets);
                    if !rets.is_empty() {
                        out.push_str(": ");
                        if rets.len() > 1 {
                            out.push('(');
                        }
                        let shown: Vec<String> = rets
                            .iter()
                            .enumerate()
                            .map(|(i, &v)| {
                                let va = if i + 1 == rets.len() && rets_va { "..." } else { "" };
                                format!("{}{va}", self.show(v))
                            })
                            .collect();
                        out.push_str(&shown.join(", "));
                        if rets.len() > 1 {
                            out.push(')');
                        }
                    }
                    out
                },
                TypeKind::Generic { typeargs, t: tt, .. } => {
                    let shown = self.show(*tt);
                    let (name, rest) = match &types[*tt].kind {
                        TypeKind::Record(_) | TypeKind::Interface(_) | TypeKind::Function(_) => {
                            let end = shown
                                .find(|c: char| !c.is_ascii_alphabetic())
                                .unwrap_or(shown.len());
                            (shown[..end].to_string(), shown[end..].to_string())
                        },
                        _ => ("generic".to_string(), format!(" {shown}")),
                    };
                    format!("{name}<{}>{rest}", self.list(typeargs, ", "))
                },
                TypeKind::Number => "number".to_string(),
                TypeKind::Integer => "integer".to_string(),
                TypeKind::Boolean | TypeKind::BooleanContext => "boolean".to_string(),
                TypeKind::Thread => "thread".to_string(),
                TypeKind::String { literal } => match (self.short, literal) {
                    (false, Some(lit)) => format!("string {}", lua_quote(lit)),
                    _ => "string".to_string(),
                },
                TypeKind::Typevar { name, .. } => display_typevar(name).to_string(),
                TypeKind::Typearg { name, constraint } => {
                    let mut out = display_typevar(name).to_string();
                    if let Some(c) = constraint {
                        out.push_str(" is ");
                        out.push_str(&self.show(*c));
                    }
                    out
                },
                TypeKind::UnresolvedTypearg { .. } => "<unresolved_typearg>".to_string(),
                TypeKind::UnresolvableTypearg { name } => {
                    format!("{} (unresolved generic)", display_typevar(name))
                },
                TypeKind::Unknown | TypeKind::UnresolvedEmptytableValue { .. } => {
                    "<unknown type>".to_string()
                },
                TypeKind::Invalid => "<invalid type>".to_string(),
                TypeKind::Any => "<any type>".to_string(),
                TypeKind::Nil => "nil".to_string(),
                TypeKind::None => String::new(),
                TypeKind::Typedecl(decl) => {
                    let prefix = if decl.is_alias { "type alias to " } else { "type " };
                    format!("{prefix}{}", self.show(decl.def))
                },
                TypeKind::CircularRequire => "<circular_require>".to_string(),
                TypeKind::LiteralTableItem { .. } => "<literal_table_item>".to_string(),
            }
        })
    }
}

fn tuple_of(types: &Types, t: TypeId) -> (Vec<TypeId>, bool) {
    match &types[t].kind {
        TypeKind::Tuple { tuple, is_va } => (tuple.clone(), *is_va),
        _ => (Vec::new(), false),
    }
}

/// Name of a type variable without the suffix that makes it unique.
pub fn display_typevar(name: &str) -> &str { name.split('@').next().unwrap_or(name) }

/// ` (inferred at f:y:x)`, with an optional prefix before `inferred`.
pub fn inferred_msg(types: &Types, w: crate::types::Where, prefix: &str) -> String {
    format!(" ({prefix}inferred at {}:{}:{})", types.file_name(w.f), w.y, w.x)
}

/// `string.format("%q", s)` of Lua 5.4.
pub fn lua_quote(s: &str) -> String {
    let mut out = String::from("\"");
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        let digit_next = chars.peek().is_some_and(char::is_ascii_digit);
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\\n"),
            '\r' => out.push_str("\\r"),
            '\0' if !digit_next => out.push_str("\\0"),
            c if (c as u32) < 32 || c as u32 == 127 => {
                if digit_next {
                    out.push_str(&format!("\\{:03}", c as u32));
                } else {
                    out.push_str(&format!("\\{}", c as u32));
                }
            },
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
