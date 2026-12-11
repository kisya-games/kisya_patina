//! What the checked files export, with their doc comments, for
//! documentation generators.

use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    fmt,
};

use super::{CheckedFile, Checker, show::display_typevar};
use crate::{
    nodes as ts,
    types::{FileId, TypeId, TypeKind, Types, Where},
};

/// Public interface of the files of a [`Session`](super::Session): what each
/// module returns and declares globally, with the types they refer to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Outline {
    /// Checked files, in the order they were loaded.
    pub modules: Vec<OutlineModule>,
    /// Every type definition, indexed by [`ItemId`].
    pub items: Vec<Item>,
}

/// Exports of a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutlineModule {
    /// Name the file was required or checked as, if any.
    pub name: Option<String>,
    /// File name.
    pub filename: String,
    /// `---` block starting the file, or else the doc comment of what it
    /// returns.
    pub doc: Option<String>,
    /// Type definition the file returns, as in `local record M ... return M`.
    pub root: Option<ItemId>,
    /// Type of the returned value when it is not a type definition.
    pub value: Option<Signature>,
    /// Global variables and functions the file declares.
    pub globals: Vec<Field>,
    /// Global types the file declares.
    pub global_types: Vec<ItemId>,
    /// Types the exports use that are not reachable by name from them, like
    /// local records taken as arguments.
    pub private_types: Vec<ItemId>,
    /// Whether the file has syntax errors, in which case nothing else is
    /// known.
    pub syntax_error: bool,
}

/// Index of an [`Item`] in [`Outline::items`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ItemId(pub usize);

/// Type definition: a record, interface, enum or type alias.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// Name of the type.
    pub name: String,
    /// Names from the module down to the type, as in `M.Point`.
    pub path: Vec<String>,
    /// Index of its file in [`Outline::modules`].
    pub module: usize,
    /// 1-based line of the declaration.
    pub line: i64,
    /// Doc comment, `---` prefixes removed.
    pub doc: Option<String>,
    /// Type arguments, as in `<K, V is Comparable>`.
    pub typeargs: Vec<Signature>,
    /// Definition.
    pub kind: ItemKind,
}

/// What an [`Item`] defines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemKind {
    /// `record ... end`
    Record(Record),
    /// `interface ... end`
    Interface(Record),
    /// `enum ... end`, with its strings.
    Enum(Vec<String>),
    /// `type A = B`
    Alias(Signature),
}

/// Body of a record or interface.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Record {
    /// Whether it is declared `userdata`.
    pub is_userdata: bool,
    /// Element type of an array-like record, `{T}` after `is`.
    pub array: Option<Signature>,
    /// Interfaces after `is`.
    pub interfaces: Vec<Signature>,
    /// Nested type definitions.
    pub types: Vec<ItemId>,
    /// Fields, functions and methods, in declaration order.
    pub fields: Vec<Field>,
    /// Metamethods, in declaration order.
    pub metamethods: Vec<Field>,
}

/// Field of a record, or global variable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    /// Name.
    pub name: String,
    /// 1-based line of the declaration.
    pub line: i64,
    /// Doc comment, `---` prefixes removed.
    pub doc: Option<String>,
    /// What the field holds.
    pub kind: FieldKind,
    /// The type for a value; for functions, `<T>(a: T): R`, one per overload.
    pub signatures: Vec<Signature>,
}

/// Kind of a [`Field`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldKind {
    /// Value that is not a function.
    Value,
    /// Function called with `.`.
    Function,
    /// Method called with `:`, `self` left out of its signatures.
    Method,
}

/// Type written as Teal, with links to the definitions of the named types.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Signature(pub Vec<Piece>);

/// Part of a [`Signature`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Piece {
    /// Plain text.
    Text(String),
    /// Name of a type defined in the outline.
    Link(String, ItemId),
}

impl fmt::Display for Signature {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        for piece in &self.0 {
            match piece {
                Piece::Text(s) | Piece::Link(s, _) => f.write_str(s)?,
            }
        }
        Ok(())
    }
}

impl Signature {
    fn text(&mut self, s: &str) {
        match self.0.last_mut() {
            Some(Piece::Text(t)) => t.push_str(s),
            _ => self.0.push(Piece::Text(s.to_string())),
        }
    }

    fn append(&mut self, other: Signature) {
        for piece in other.0 {
            match piece {
                Piece::Text(s) => self.text(&s),
                link => self.0.push(link),
            }
        }
    }
}

/// Doc comments and argument names of a file.
#[derive(Default)]
struct FileDocs {
    /// `---` blocks by the line after them.
    above: BTreeMap<i64, String>,
    /// `---` comments after code, by line.
    trailing: HashMap<i64, String>,
    /// Block at the top of the file followed by an empty line.
    header: Option<String>,
    /// Names of function arguments by the position of their type.
    args: HashMap<(i64, i64), String>,
}

impl FileDocs {
    fn doc(&self, line: i64) -> Option<String> {
        self.above.get(&line).or_else(|| self.trailing.get(&line)).cloned()
    }
}

/// Builds the [`Outline`] of everything `checker` loaded.
pub fn outline(checker: &Checker) -> Outline {
    let mut b = Builder {
        types: &checker.types,
        files: &checker.files,
        docs: checker.files.iter().map(|f| file_docs(&f.source)).collect(),
        file_index: checker.files.iter().enumerate().map(|(i, f)| (f.file, i)).collect(),
        items: Vec::new(),
        by_type: HashMap::new(),
        pending: VecDeque::new(),
        private: Vec::new(),
    };
    let mut modules = Vec::new();
    for (i, file) in checker.files.iter().enumerate() {
        let filename = checker.types.file_name(file.file).to_string();
        let mut module = OutlineModule {
            name: file.module.clone(),
            filename,
            doc: b.docs[i].header.clone(),
            root: None,
            value: None,
            globals: Vec::new(),
            global_types: Vec::new(),
            private_types: Vec::new(),
            syntax_error: file.ast.is_none(),
        };
        if file.ast.is_some() {
            let t = file.module_type;
            let path = vec![file.module.clone().unwrap_or_else(|| module.filename.clone())];
            match &checker.types[t].kind {
                TypeKind::Typedecl(_) => module.root = Some(b.declare(t, path, i)),
                TypeKind::Record(_) | TypeKind::Interface(_) => {
                    module.root = Some(b.declare(t, path, i));
                },
                TypeKind::Boolean if file.ast.as_ref().is_some_and(|a| a.w() == b.types[t].w) => {},
                _ => module.value = Some(Signature::default()),
            }
        }
        modules.push(module);
    }
    let mut globals: Vec<(usize, String, TypeId, Where)> = Vec::new();
    for (name, var) in &checker.st[0].vars {
        let v = &checker.vars[var.0];
        let tw = checker.types[v.t].w;
        let mut w = v.declared_at.as_ref().map_or(tw, |d| d.w);
        w.f = tw.f;
        if let Some(&i) = b.file_index.get(&w.f) {
            globals.push((i, name.clone(), v.t, w));
        }
    }
    for (i, name, t, _) in &globals {
        if matches!(checker.types[*t].kind, TypeKind::Typedecl(_)) {
            let id = b.declare(*t, vec![name.clone()], *i);
            modules[*i].global_types.push(id);
        }
    }
    for (i, module) in modules.iter_mut().enumerate() {
        if module.value.is_some() {
            module.value = Some(b.sig(checker.files[i].module_type));
        }
        if let Some(root) = module.root {
            let doc = b.items[root.0].doc.clone();
            module.doc = module.doc.take().or(doc);
        }
    }
    for (i, name, t, w) in globals {
        if !matches!(checker.types[t].kind, TypeKind::Typedecl(_)) {
            let field = b.field(&name, t, Some(w));
            modules[i].globals.push(field);
        }
    }
    b.finish();
    for id in std::mem::take(&mut b.private) {
        modules[b.items[id.0].module].private_types.push(id);
    }
    Outline { modules, items: b.items }
}

/// Type definitions waiting for their body.
struct Pending {
    id: ItemId,
    decl: TypeId,
}

struct Builder<'a> {
    types: &'a Types,
    files: &'a [CheckedFile],
    docs: Vec<FileDocs>,
    file_index: HashMap<FileId, usize>,
    items: Vec<Item>,
    by_type: HashMap<TypeId, ItemId>,
    pending: VecDeque<Pending>,
    private: Vec<ItemId>,
}

impl Builder<'_> {
    /// Registers the definition `decl` and the types nested in it, leaving
    /// their bodies for [`Builder::finish`].
    fn declare(&mut self, decl: TypeId, path: Vec<String>, module: usize) -> ItemId {
        if let Some(&id) = self.by_type.get(&decl) {
            return id;
        }
        let id = ItemId(self.items.len());
        let (_, def) = self.unwrap_decl(decl);
        let w = self.types[decl].w;
        let line = w.y;
        let doc = self.doc_at(w).or_else(|| self.doc_at(self.types[def].w));
        self.items.push(Item {
            name: path.last().cloned().unwrap_or_default(),
            path: path.clone(),
            module,
            line,
            doc,
            typeargs: Vec::new(),
            kind: ItemKind::Enum(Vec::new()),
        });
        self.by_type.insert(decl, id);
        self.by_type.entry(def).or_insert(id);
        if let TypeKind::Typedecl(d) = &self.types[decl].kind {
            self.by_type.entry(d.def).or_insert(id);
        }
        self.pending.push_back(Pending { id, decl });
        if let Some(r) = self.types[def].kind.record_like() {
            for (name, &ft) in &r.fields {
                if matches!(self.types[ft].kind, TypeKind::Typedecl(_))
                    && !self.is_alias_of_other(ft)
                {
                    let mut sub = path.clone();
                    sub.push(name.clone());
                    self.declare(ft, sub, module);
                }
            }
        }
        id
    }

    /// Whether `decl` only names a definition made elsewhere, as in
    /// `type Point = geometry.Point`.
    fn is_alias_of_other(&self, decl: TypeId) -> bool {
        match &self.types[decl].kind {
            TypeKind::Typedecl(d) => d.is_nested_alias,
            _ => false,
        }
    }

    /// Type arguments and body of a definition.
    fn unwrap_decl(&self, decl: TypeId) -> (Vec<TypeId>, TypeId) {
        let def = match &self.types[decl].kind {
            TypeKind::Typedecl(d) => d.def,
            _ => decl,
        };
        match &self.types[def].kind {
            TypeKind::Generic { typeargs, t, .. } => (typeargs.clone(), *t),
            _ => (Vec::new(), def),
        }
    }

    /// Fills the bodies of the declared items, declaring the private types
    /// they use.
    fn finish(&mut self) {
        while let Some(Pending { id, decl }) = self.pending.pop_front() {
            let (typeargs, def) = self.unwrap_decl(decl);
            let typeargs = typeargs.iter().map(|&t| self.sig(t)).collect();
            let is_alias = matches!(&self.types[decl].kind, TypeKind::Typedecl(d) if d.is_alias);
            let kind = match &self.types[def].kind {
                TypeKind::Record(r) | TypeKind::Interface(r) if !is_alias => {
                    let is_interface = matches!(self.types[def].kind, TypeKind::Interface(_));
                    let mut body = Record { is_userdata: r.is_userdata, ..Record::default() };
                    body.array = r.elements.map(|e| self.sig(e));
                    let mut interfaces = r.interface_list.clone().unwrap_or_default();
                    if let Some(&first) = interfaces.first()
                        && matches!(self.types[first].kind, TypeKind::Array { .. })
                    {
                        interfaces.remove(0);
                    }
                    body.interfaces = interfaces.iter().map(|&t| self.sig(t)).collect();
                    for name in r.field_order() {
                        let ft = r.fields[&name];
                        if let Some(&sub) = self.by_type.get(&ft)
                            && self.items[sub.0].path.len() > self.items[id.0].path.len()
                            && self.items[sub.0].path[..self.items[id.0].path.len()]
                                == self.items[id.0].path[..]
                        {
                            body.types.push(sub);
                        } else if self.inherited(&r.interface_list, &name, ft) {
                            continue;
                        } else {
                            body.fields.push(self.field(&name, ft, None));
                        }
                    }
                    for (name, &ft) in r.meta_fields.iter().flatten() {
                        body.metamethods.push(self.field(name, ft, None));
                    }
                    if is_interface { ItemKind::Interface(body) } else { ItemKind::Record(body) }
                },
                TypeKind::Enum { enumset, .. } if !is_alias => {
                    ItemKind::Enum(enumset.iter().cloned().collect())
                },
                _ => ItemKind::Alias(self.sig(def)),
            };
            let item = &mut self.items[id.0];
            item.typeargs = typeargs;
            item.kind = kind;
        }
    }

    /// Whether the field `name` of type `t` comes from one of `interfaces`
    /// rather than from the record itself.
    fn inherited(&self, interfaces: &Option<Vec<TypeId>>, name: &str, t: TypeId) -> bool {
        interfaces.iter().flatten().any(|&i| {
            let target = match &self.types[i].kind {
                TypeKind::Nominal(n) => n.resolved.or(n.found),
                _ => Some(i),
            };
            let Some(target) = target else { return false };
            let (_, def) = self.unwrap_decl(target);
            let w = self.at(t);
            self.types[def]
                .kind
                .record_like()
                .is_some_and(|r| r.fields.get(name).is_some_and(|&f| self.at(f) == w))
        })
    }

    /// Where `t` was written: its first overload, or the function under its
    /// type arguments.
    fn at(&self, t: TypeId) -> Where {
        match &self.types[t].kind {
            TypeKind::Poly { types } if !types.is_empty() => self.at(types[0]),
            TypeKind::Generic { t, .. } => self.at(*t),
            _ => self.types[t].w,
        }
    }

    /// Field `name` of type `t`, declared at `at` or else where its type is.
    fn field(&mut self, name: &str, t: TypeId, at: Option<Where>) -> Field {
        let w = at.unwrap_or(self.at(t));
        let doc = self.doc_at(w).or_else(|| self.doc_at(self.at(t)));
        let (kind, signatures) = match &self.types[t].kind {
            TypeKind::Poly { types } => {
                let types = types.clone();
                let kind = self.function_kind(types[0]);
                (kind, types.iter().map(|&f| self.function_sig(f, kind)).collect())
            },
            _ => match self.function_kind(t) {
                FieldKind::Value => (FieldKind::Value, vec![self.sig(t)]),
                kind => (kind, vec![self.function_sig(t, kind)]),
            },
        };
        Field { name: name.to_string(), line: w.y, doc, kind, signatures }
    }

    fn function_kind(&self, t: TypeId) -> FieldKind {
        let f = match &self.types[t].kind {
            TypeKind::Generic { t, .. } => *t,
            _ => t,
        };
        match &self.types[f].kind {
            TypeKind::Function(func) if func.is_method => FieldKind::Method,
            TypeKind::Function(_) => FieldKind::Function,
            _ => FieldKind::Value,
        }
    }

    fn doc_at(&self, w: Where) -> Option<String> {
        let &i = self.file_index.get(&w.f)?;
        self.docs[i].doc(w.y)
    }

    /// `<T>(a: T): R` of the function `t`, without `self` for a method.
    fn function_sig(&mut self, t: TypeId, kind: FieldKind) -> Signature {
        let mut out = Signature::default();
        let mut f = t;
        if let TypeKind::Generic { typeargs, t, .. } = &self.types[t].kind {
            f = *t;
            out.text("<");
            for (i, &a) in typeargs.clone().iter().enumerate() {
                if i > 0 {
                    out.text(", ");
                }
                let s = self.sig(a);
                out.append(s);
            }
            out.text(">");
        }
        let TypeKind::Function(func) = &self.types[f].kind else { return self.sig(t) };
        let (args, args_va) = self.tuple(func.args);
        let (rets, rets_va) = self.tuple(func.rets);
        let min_arity = func.min_arity;
        let skip = usize::from(kind == FieldKind::Method && !args.is_empty());
        out.text("(");
        for (i, &a) in args.iter().enumerate().skip(skip) {
            if i > skip {
                out.text(", ");
            }
            let last_va = i + 1 == args.len() && args_va;
            let name = if last_va { Some("...".to_string()) } else { self.arg_name(a) };
            let optional = !last_va && i + 1 > min_arity;
            match name {
                Some(name) => {
                    out.text(&name);
                    if optional {
                        out.text("?");
                    }
                    out.text(": ");
                },
                None if optional => out.text("? "),
                None => {},
            }
            let s = self.sig(a);
            out.append(s);
        }
        out.text(")");
        self.returns(&mut out, &rets, rets_va);
        out
    }

    fn returns(&mut self, out: &mut Signature, rets: &[TypeId], va: bool) {
        if rets.is_empty() {
            return;
        }
        out.text(": ");
        for (i, &r) in rets.iter().enumerate() {
            if i > 0 {
                out.text(", ");
            }
            let s = self.sig(r);
            out.append(s);
            if va && i + 1 == rets.len() {
                out.text("...");
            }
        }
    }

    fn arg_name(&self, t: TypeId) -> Option<String> {
        let w = self.types[t].w;
        let &i = self.file_index.get(&w.f)?;
        self.docs[i].args.get(&(w.y, w.x)).cloned()
    }

    fn tuple(&self, t: TypeId) -> (Vec<TypeId>, bool) {
        match &self.types[t].kind {
            TypeKind::Tuple { tuple, is_va } => (tuple.clone(), *is_va),
            _ => (vec![t], false),
        }
    }

    /// Link to the definition `decl` named `name`, declaring it if it is in
    /// a checked file.
    fn link(&mut self, decl: Option<TypeId>, name: &str) -> Piece {
        let Some(decl) = decl else { return Piece::Text(name.to_string()) };
        if let Some(&id) = self.by_type.get(&decl) {
            return Piece::Link(name.to_string(), id);
        }
        let w = self.types[decl].w;
        let is_def = matches!(
            self.types[decl].kind,
            TypeKind::Typedecl(_)
                | TypeKind::Record(_)
                | TypeKind::Interface(_)
                | TypeKind::Enum { .. }
        );
        match self.file_index.get(&w.f) {
            Some(&module) if is_def && self.files[module].ast.is_some() => {
                let short = name.rsplit('.').next().unwrap_or(name).to_string();
                let path = vec![self.module_name(module), short];
                let id = self.declare(decl, path, module);
                self.private.push(id);
                Piece::Link(name.to_string(), id)
            },
            _ => Piece::Text(name.to_string()),
        }
    }

    fn module_name(&self, module: usize) -> String {
        let file = &self.files[module];
        file.module.clone().unwrap_or_else(|| self.types.file_name(file.file).to_string())
    }

    /// Teal text of the type `t`.
    fn sig(&mut self, t: TypeId) -> Signature {
        crate::stack::grow(|| {
            let mut out = Signature::default();
            self.write(&mut out, t, 0);
            out
        })
    }

    fn list(&mut self, out: &mut Signature, ts: &[TypeId], sep: &str, depth: usize) {
        for (i, &t) in ts.iter().enumerate() {
            if i > 0 {
                out.text(sep);
            }
            self.write(out, t, depth);
        }
    }

    fn write(&mut self, out: &mut Signature, t: TypeId, depth: usize) {
        if depth > 32 {
            out.text("...");
            return;
        }
        let depth = depth + 1;
        let types = self.types;
        match &types[t].kind {
            TypeKind::Nominal(n) => {
                let name = n.names.join(".");
                let piece = self.link(n.found, &name);
                out.0.push(piece);
                if let Some(vals) = &n.typevals {
                    out.text("<");
                    self.list(out, vals, ", ", depth);
                    out.text(">");
                }
            },
            TypeKind::SelfType { display_type: Some(d) } => self.write(out, *d, depth),
            TypeKind::SelfType { display_type: None } => out.text("self"),
            TypeKind::Tuple { tuple, is_va } => {
                out.text("(");
                self.list(out, tuple, ", ", depth);
                if *is_va {
                    out.text("...");
                }
                out.text(")");
            },
            TypeKind::Tupletable { types: ts } => {
                out.text("{");
                self.list(out, ts, ", ", depth);
                out.text("}");
            },
            TypeKind::Poly { types: ts } => self.list(out, ts, " & ", depth),
            TypeKind::Union { types: ts } => self.list(out, ts, " | ", depth),
            TypeKind::Emptytable { .. } => out.text("{}"),
            TypeKind::Map { keys, values } => {
                out.text("{");
                self.write(out, *keys, depth);
                out.text(" : ");
                self.write(out, *values, depth);
                out.text("}");
            },
            TypeKind::Array { elements, .. } => {
                out.text("{");
                self.write(out, *elements, depth);
                out.text("}");
            },
            TypeKind::Enum { declname, .. } => {
                let name = declname.clone().unwrap_or_else(|| "enum".to_string());
                let piece = self.link(Some(t), &name);
                out.0.push(piece);
            },
            TypeKind::Record(r) | TypeKind::Interface(r) => match &r.declname {
                Some(name) => {
                    let piece = self.link(Some(t), name);
                    out.0.push(piece);
                },
                None => {
                    out.text("{");
                    let order = r.field_order();
                    for (i, k) in order.iter().enumerate() {
                        if i > 0 {
                            out.text(", ");
                        }
                        out.text(k);
                        out.text(": ");
                        self.write(out, r.fields[k], depth);
                    }
                    out.text("}");
                },
            },
            TypeKind::Function(f) => {
                let (args, args_va) = self.tuple(f.args);
                let (rets, rets_va) = self.tuple(f.rets);
                let min_arity = f.min_arity;
                out.text("function(");
                for (i, &a) in args.iter().enumerate() {
                    if i > 0 {
                        out.text(", ");
                    }
                    let last_va = i + 1 == args.len() && args_va;
                    let name = if last_va { Some("...".to_string()) } else { self.arg_name(a) };
                    let optional = !last_va && i + 1 > min_arity;
                    match name {
                        Some(name) => {
                            out.text(&name);
                            out.text(if optional { "?: " } else { ": " });
                        },
                        None if optional => out.text("? "),
                        None => {},
                    }
                    self.write(out, a, depth);
                }
                out.text(")");
                self.returns(out, &rets, rets_va);
            },
            TypeKind::Generic { typeargs, t: tt, .. } => match &types[*tt].kind {
                TypeKind::Function(_) => {
                    out.text("function<");
                    self.list(out, typeargs, ", ", depth);
                    out.text(">");
                    let mut inner = Signature::default();
                    self.write(&mut inner, *tt, depth);
                    if let Some(Piece::Text(s)) = inner.0.first_mut() {
                        *s = s.trim_start_matches("function").to_string();
                    }
                    out.append(inner);
                },
                _ => self.write(out, *tt, depth),
            },
            TypeKind::Number => out.text("number"),
            TypeKind::Integer => out.text("integer"),
            TypeKind::Boolean | TypeKind::BooleanContext => out.text("boolean"),
            TypeKind::Thread => out.text("thread"),
            TypeKind::String { .. } => out.text("string"),
            TypeKind::Typevar { name, .. } => out.text(display_typevar(name)),
            TypeKind::Typearg { name, constraint } => {
                out.text(display_typevar(name));
                if let Some(c) = constraint {
                    out.text(" is ");
                    self.write(out, *c, depth);
                }
            },
            TypeKind::UnresolvableTypearg { name } => out.text(display_typevar(name)),
            TypeKind::Nil => out.text("nil"),
            TypeKind::Typedecl(d) => {
                let name = match &types[d.def].kind {
                    TypeKind::Record(r) | TypeKind::Interface(r) => r.declname.clone(),
                    TypeKind::Enum { declname, .. } => declname.clone(),
                    _ => None,
                };
                out.text("type ");
                match name {
                    Some(name) => {
                        let piece = self.link(Some(t), &name);
                        out.0.push(piece);
                    },
                    None => self.write(out, d.def, depth),
                }
            },
            TypeKind::None => {},
            TypeKind::Any
            | TypeKind::Unknown
            | TypeKind::Invalid
            | TypeKind::UnresolvedTypearg { .. }
            | TypeKind::UnresolvedEmptytableValue { .. }
            | TypeKind::CircularRequire
            | TypeKind::LiteralTableItem { .. } => out.text("any"),
        }
    }
}

/// Doc comments and argument names of `source`.
fn file_docs(source: &str) -> FileDocs {
    let mut docs = FileDocs::default();
    let mut parser = tree_sitter::Parser::new();
    if parser.set_language(&crate::LANGUAGE.into()).is_err() {
        return docs;
    }
    let Some(tree) = parser.parse(source, None) else { return docs };
    let comment_kind = <ts::Comment as type_sitter::Node>::KIND;
    let lines: Vec<&str> = source.split('\n').collect();
    let mut leading: BTreeMap<i64, String> = BTreeMap::new();
    let mut cursor = tree.root_node().walk();
    loop {
        let node = cursor.node();
        if node.kind() == comment_kind {
            let text = &source[node.byte_range()];
            if let Some(doc) = doc_text(text) {
                let pos = node.start_position();
                let y = pos.row as i64 + 1;
                let before = lines.get(pos.row).map_or("", |l| &l[..pos.column.min(l.len())]);
                if before.trim().is_empty() {
                    leading.insert(y, doc);
                } else {
                    docs.trailing.insert(y, doc);
                }
            }
        } else if node.kind() == "arg"
            && let Some(name) = node.child_by_field_name("name")
        {
            let at = node.child_by_field_name("type").unwrap_or(name);
            let pos = at.start_position();
            let key = (pos.row as i64 + 1, pos.column as i64 + 1);
            docs.args.insert(key, source[name.byte_range()].to_string());
        }
        if cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                break;
            }
        }
        if cursor.node() == tree.root_node() {
            break;
        }
    }
    let first_code_line = if source.starts_with("#!") { 2 } else { 1 };
    let mut block: Vec<String> = Vec::new();
    let mut start = 0;
    let mut prev = -1;
    let mut flush = |block: &mut Vec<String>, start: i64, end: i64| {
        if block.is_empty() {
            return;
        }
        let text = block.join("\n");
        block.clear();
        let next_blank = lines.get(end as usize).is_none_or(|l| l.trim().is_empty());
        if start == first_code_line {
            docs.header = Some(text.clone());
        }
        if !next_blank {
            docs.above.insert(end + 1, text);
        }
    };
    for (&y, doc) in &leading {
        if y != prev + 1 {
            flush(&mut block, start, prev);
            start = y;
        }
        block.push(doc.clone());
        prev = y;
    }
    flush(&mut block, start, prev);
    docs
}

/// Text of a `---` comment, or `None` for other comments and `----` rules.
fn doc_text(comment: &str) -> Option<String> {
    let rest = comment.strip_prefix("---")?;
    if rest.starts_with('-') || rest.starts_with("[[") || rest.starts_with("[=") {
        return None;
    }
    let rest = rest.trim_end_matches('\r');
    Some(rest.strip_prefix(' ').unwrap_or(rest).to_string())
}
