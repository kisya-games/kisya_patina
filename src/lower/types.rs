use indexmap::IndexMap;
use tree_sitter::Node as TsNode;
use type_sitter::Node as _;

use super::{Lowerer, at, first_child, named_children, syntax, token};
use crate::{
    ast::{Kind, ListKind, MacroexpDef, Node},
    error::{Error, unsupported},
    nodes as ts, stack,
    types::{Function, RecordLike, TypeId, TypeKind, Typedecl, Where},
};

/// Type names `tl` parses as built-in types rather than nominal ones.
const BUILTIN_TYPES: [&str; 8] =
    ["nil", "any", "number", "string", "thread", "boolean", "integer", "self"];

/// Names a record may declare with `metamethod`.
const METAMETHODS: [&str; 27] = [
    "__add",
    "__sub",
    "__mul",
    "__div",
    "__mod",
    "__pow",
    "__unm",
    "__idiv",
    "__band",
    "__bor",
    "__bxor",
    "__bnot",
    "__shl",
    "__shr",
    "__concat",
    "__len",
    "__eq",
    "__lt",
    "__le",
    "__index",
    "__newindex",
    "__call",
    "__tostring",
    "__pairs",
    "__gc",
    "__close",
    "__is",
];

/// Return types of a function type that the types after it go to.
struct Slot {
    rets: TypeId,
    generics: Vec<TypeId>,
}

/// Argument of a function type, like `ArgumentInfo` in `tl`.
struct ArgumentType {
    typ: TypeId,
    is_va: bool,
    opt: bool,
}

impl Lowerer<'_> {
    /// Type written at `node`, like `parse_type`.
    pub fn ty(&self, node: TsNode) -> Result<TypeId, Error> {
        stack::grow(|| match ts::Type::try_from_raw(node)? {
            ts::Type::ParenthesizedType(paren) => self.ty(paren.r#type()?.into_raw()),
            ts::Type::TypeUnion(_) => {
                let mut types = Vec::new();
                self.union_members(node, &mut types)?;
                Ok(self.add_type(at(node), TypeKind::Union { types }))
            },
            _ => self.base_type(node),
        })
    }

    fn union_members(&self, node: TsNode, types: &mut Vec<TypeId>) -> Result<(), Error> {
        stack::grow(|| {
            if ts::TypeUnion::try_from_raw(node).is_ok() {
                for member in named_children(node) {
                    self.union_members(member, types)?;
                }
                Ok(())
            } else if ts::ParenthesizedType::try_from_raw(node).is_ok() {
                Err(syntax(node))
            } else {
                types.push(self.base_type(node)?);
                Ok(())
            }
        })
    }

    /// Type without `|`, like `parse_base_type`.
    fn base_type(&self, node: TsNode) -> Result<TypeId, Error> {
        let w = at(node);
        match ts::Type::try_from_raw(node)? {
            ts::Type::SimpleType(simple) => {
                let name = self.text(simple.name()?.into_raw());
                let kind = match name {
                    "nil" => TypeKind::Nil,
                    "any" => TypeKind::Any,
                    "number" => TypeKind::Number,
                    "string" => TypeKind::string(),
                    "thread" => TypeKind::Thread,
                    "boolean" => TypeKind::Boolean,
                    "integer" => TypeKind::Integer,
                    "self" => TypeKind::SelfType { display_type: None },
                    "table" => {
                        let keys = self.add_type(w, TypeKind::Any);
                        let values = self.add_type(w, TypeKind::Any);
                        TypeKind::Map { keys, values }
                    },
                    _ => TypeKind::nominal(vec![name.to_string()], self.typevals(node)?),
                };
                Ok(self.add_type(w, kind))
            },
            ts::Type::TypeIndex(index) => {
                let names = self.type_index_names(index)?;
                let typevals = self.typevals(node)?;
                Ok(self.add_type(w, TypeKind::nominal(names, typevals)))
            },
            ts::Type::TableType(_) => {
                let key = node.child_by_field_name("key_type");
                let value = node.child_by_field_name("value_type");
                let mut cursor = node.walk();
                let tuple: Vec<TsNode> =
                    node.children_by_field_name("tuple_type", &mut cursor).collect();
                let kind = match (key, value) {
                    (Some(key), Some(value)) => {
                        TypeKind::Map { keys: self.ty(key)?, values: self.ty(value)? }
                    },
                    (None, Some(value)) => TypeKind::array(self.ty(value)?),
                    _ => match self.type_list(&tuple)? {
                        (types, false) if types.len() == 1 => TypeKind::array(types[0]),
                        (types, false) => TypeKind::Tupletable { types },
                        (_, true) => return Err(syntax(node)),
                    },
                };
                Ok(self.add_type(w, kind))
            },
            ts::Type::FunctionType(_) => self.function_type(node),
            ts::Type::TypeUnion(_) | ts::Type::ParenthesizedType(_) => Err(syntax(node)),
        }
    }

    /// `<A, B>` after a type name.
    fn typevals(&self, node: TsNode) -> Result<Option<Vec<TypeId>>, Error> {
        let mut cursor = node.walk();
        let params = node.named_children(&mut cursor).find(|c| c.kind() == "typeargs");
        params
            .map(|params| match self.type_list(&named_children(params))? {
                (types, false) => Ok(types),
                (_, true) => Err(syntax(params)),
            })
            .transpose()
    }

    /// Function type, like `parse_function_type`.
    fn function_type(&self, node: TsNode) -> Result<TypeId, Error> {
        let w = at(node);
        let typeargs =
            node.child_by_field_name("typeargs").map(|t| self.typeargs(t)).transpose()?;
        let after = self.token_from(node.end_byte());
        let function = match node.child_by_field_name("arguments") {
            Some(arguments) => {
                let mut list = Vec::new();
                let mut maybe_method = false;
                for (i, arg) in named_children(arguments).into_iter().enumerate() {
                    let unnamed = arg.child_by_field_name("name").is_none()
                        && arg.kind() != <ts::Varargs as type_sitter::Node>::KIND;
                    if unnamed
                        && let Some(slot) =
                            list.last().and_then(|a: &ArgumentType| self.open_slot(a.typ))
                    {
                        self.absorb(slot, arg)?;
                        continue;
                    }
                    if list.last().is_some_and(|a: &ArgumentType| a.is_va) {
                        return Err(syntax(arg));
                    }
                    let info = self.argument_type(arg)?;
                    if i == 0 {
                        // `tl` takes the first identifier as the name, even
                        // when it is the type, as in `function(self)`.
                        let rest = &self.src[arg.start_byte()..];
                        maybe_method = rest.strip_prefix("self").is_some_and(|r| {
                            !r.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
                        });
                    }
                    list.push(info);
                }
                let min_arity = list.iter().filter(|a| !a.opt).count();
                let is_va = list.last().is_some_and(|a| a.is_va);
                let tuple = list.into_iter().map(|a| a.typ).collect();
                let args = self.add_type(self.token_from(arguments.end_byte()), TypeKind::Tuple {
                    tuple,
                    is_va,
                });
                let rets = self.return_types(arguments, node.child_by_field_name("return_type"))?;
                Function { maybe_method, ..Function::new(args, rets, min_arity) }
            },
            None => {
                let any = self.add_type(after, TypeKind::Any);
                let args = self.add_type(after, TypeKind::Tuple { tuple: vec![any], is_va: true });
                let any = self.add_type(after, TypeKind::Any);
                let rets = self.add_type(after, TypeKind::Tuple { tuple: vec![any], is_va: true });
                Function::new(args, rets, 0)
            },
        };
        let t = self.add_type(w, TypeKind::Function(function));
        Ok(match typeargs {
            Some(typeargs) => self.add_type(after, TypeKind::generic(typeargs, t)),
            None => t,
        })
    }

    /// One argument of a function type, like `parse_argument_type`.
    fn argument_type(&self, arg: TsNode) -> Result<ArgumentType, Error> {
        if arg.kind() == <ts::VariadicType as type_sitter::Node>::KIND {
            let inner = arg.child_by_field_name("type").or_else(|| arg.named_child(0));
            let typ = self.ty(inner.ok_or_else(|| unsupported(arg))?)?;
            return Ok(ArgumentType { typ, is_va: true, opt: true });
        }
        let varargs = arg.kind() == <ts::Varargs as type_sitter::Node>::KIND;
        let typ = arg.child_by_field_name("type").ok_or_else(|| syntax(arg))?;
        let opt = varargs || arg.child_by_field_name("optional_marker").is_some();
        Ok(ArgumentType { typ: self.ty(typ)?, is_va: varargs, opt })
    }

    /// Return types after the argument list `arguments`, like
    /// `parse_return_types`.
    pub fn return_types(&self, arguments: TsNode, ret: Option<TsNode>) -> Result<TypeId, Error> {
        let (tuple, is_va) = match ret {
            Some(ret) => self.type_list(&named_children(ret))?,
            None => (Vec::new(), false),
        };
        let bare = ret.is_some_and(|r| r.child(0).is_some_and(|c| c.kind() != "("));
        let bare = bare && !is_va && !tuple.is_empty();
        let w = if tuple.is_empty() {
            self.token_before(arguments.end_byte())
        } else {
            self.token_from(arguments.end_byte())
        };
        let rets = self.add_type(w, TypeKind::Tuple { tuple, is_va });
        if bare {
            self.bare_rets.borrow_mut().insert(rets);
        }
        Ok(rets)
    }

    /// Types of a comma separated list, the last one maybe followed by `...`.
    ///
    /// The return types of a function type are read like `tl` does: they take
    /// every type that follows, so in `function(): A, B` both are returned.
    fn type_list(&self, items: &[TsNode]) -> Result<(Vec<TypeId>, bool), Error> {
        let mut list = Vec::new();
        let mut is_va = false;
        for &item in items {
            if let Some(slot) = list.last().and_then(|&t| self.open_slot(t)) {
                self.absorb(slot, item)?;
                continue;
            }
            if is_va {
                return Err(syntax(item));
            }
            let (t, va) = self.maybe_variadic(item)?;
            list.push(t);
            is_va = va;
        }
        Ok((list, is_va))
    }

    /// Type of `item`, and whether it is followed by `...`.
    fn maybe_variadic(&self, item: TsNode) -> Result<(TypeId, bool), Error> {
        if item.kind() == <ts::VariadicType as type_sitter::Node>::KIND {
            let inner = item.named_child(0).ok_or_else(|| unsupported(item))?;
            return Ok((self.ty(inner)?, true));
        }
        let typ = match item.kind() {
            "arg" => item.child_by_field_name("type").ok_or_else(|| syntax(item))?,
            _ => item,
        };
        Ok((self.ty(typ)?, false))
    }

    /// Return types of the innermost function type that ends `t` and still
    /// takes types, with the generic types around it.
    fn open_slot(&self, mut t: TypeId) -> Option<Slot> {
        let types = self.types.borrow();
        let bare = self.bare_rets.borrow();
        let mut generics = Vec::new();
        let mut slot = None;
        loop {
            match &types[t].kind {
                TypeKind::Generic { t: inner, .. } => {
                    generics.push(t);
                    t = *inner;
                },
                TypeKind::Union { types: members } => match members.last() {
                    Some(&last) => t = last,
                    None => break,
                },
                TypeKind::Function(f) if bare.contains(&f.rets) => {
                    slot = Some(Slot { rets: f.rets, generics: generics.clone() });
                    match &types[f.rets].kind {
                        TypeKind::Tuple { tuple, .. } if !tuple.is_empty() => {
                            t = tuple[tuple.len() - 1];
                        },
                        _ => break,
                    }
                },
                _ => break,
            }
        }
        slot
    }

    /// Adds the type at `item` to the return types of `slot`.
    fn absorb(&self, slot: Slot, item: TsNode) -> Result<(), Error> {
        let (t, va) = self.maybe_variadic(item)?;
        let after = self.token_from(item.end_byte());
        let mut types = self.types.borrow_mut();
        if let TypeKind::Tuple { tuple, is_va } = &mut types[slot.rets].kind {
            tuple.push(t);
            *is_va = va;
        }
        if va {
            self.bare_rets.borrow_mut().remove(&slot.rets);
        }
        for generic in slot.generics {
            types[generic].w = after;
        }
        Ok(())
    }

    /// Declared types of a `local` or `global` declaration whose variables
    /// end at `after`, like `parse_type_list(..., "decltuple")`.
    pub fn decltuple(&self, after: usize, annotation: Option<TsNode>) -> Result<TypeId, Error> {
        let tuple = match annotation {
            Some(annotation) => match self.type_list(&named_children(annotation))? {
                (types, false) => types,
                (_, true) => return Err(syntax(annotation)),
            },
            None => Vec::new(),
        };
        Ok(self.add_type(self.token_from(after), TypeKind::Tuple { tuple, is_va: false }))
    }

    /// Type on the right of `as` or `is`.
    pub fn cast_type(&self, typ: TsNode) -> Result<TypeId, Error> {
        if ts::TypeTuple::try_from_raw(typ).is_ok()
            || ts::ParenthesizedType::try_from_raw(typ).is_ok()
        {
            let (tuple, is_va) = self.type_list(&named_children(typ))?;
            if is_va {
                return Err(syntax(typ));
            }
            return Ok(self.add_type(at(typ), TypeKind::Tuple { tuple, is_va: false }));
        }
        self.ty(typ)
    }

    /// `<T, U is I>` declaring type arguments.
    pub fn typeargs(&self, node: TsNode) -> Result<Vec<TypeId>, Error> {
        named_children(node)
            .into_iter()
            .map(|typearg| {
                let name =
                    typearg.child_by_field_name("name").ok_or_else(|| unsupported(typearg))?;
                let constraint = typearg
                    .child_by_field_name("constraint")
                    .map(|c| self.interface_name(c))
                    .transpose()?;
                Ok(self.add_type(at(typearg), TypeKind::Typearg {
                    name: self.text(name).to_string(),
                    constraint,
                }))
            })
            .collect()
    }

    /// Type after `is` or in a constraint, which must be a name.
    fn interface_name(&self, node: TsNode) -> Result<TypeId, Error> {
        let named = match ts::Type::try_from_raw(node)? {
            ts::Type::SimpleType(simple) => {
                let name = self.text(simple.name()?.into_raw());
                !BUILTIN_TYPES.contains(&name) && name != "table"
            },
            ts::Type::TypeIndex(_) => true,
            _ => false,
        };
        if !named {
            return Err(syntax(node));
        }
        self.base_type(node)
    }

    /// Definition of `type X = value`, like `parse_newtype`.
    pub fn newtype_def(&self, value: TsNode) -> Result<TypeId, Error> {
        let start = at(value);
        let typeargs = named_children(value).into_iter().find(|c| c.kind() == "typeargs");
        if let Ok(record) = ts::AnonRecord::try_from_raw(value) {
            self.type_body(start, "record", typeargs, record.record_body()?.into_raw())
        } else if let Ok(interface) = ts::AnonInterface::try_from_raw(value) {
            self.type_body(start, "interface", typeargs, interface.interface_body()?.into_raw())
        } else if let Ok(anon) = ts::AnonEnum::try_from_raw(value) {
            self.type_body(start, "enum", None, anon.enum_body()?.into_raw())
        } else {
            self.ty(value)
        }
    }

    /// Whether a declaration of `def` is an alias.
    pub fn is_alias(&self, def: TypeId) -> bool {
        let types = self.types.borrow();
        let t = match types[def].kind {
            TypeKind::Generic { t, .. } => t,
            _ => def,
        };
        matches!(types[t].kind, TypeKind::Nominal(_))
    }

    /// `typedecl` type declaring `def`.
    pub fn typedecl(&self, w: Where, def: TypeId, is_alias: bool) -> TypeId {
        self.add_type(
            w,
            TypeKind::Typedecl(Typedecl { def, closed: false, is_alias, is_nested_alias: false }),
        )
    }

    /// Names a record, interface or enum after its declaration, like
    /// `set_declname`.
    pub fn set_declname(&self, def: TypeId, name: &str) {
        let mut types = self.types.borrow_mut();
        let def = match types[def].kind {
            TypeKind::Generic { t, .. } => t,
            _ => def,
        };
        match &mut types[def].kind {
            TypeKind::Record(r) | TypeKind::Interface(r) => {
                r.declname.get_or_insert_with(|| name.to_string());
            },
            TypeKind::Enum { declname, .. } => {
                declname.get_or_insert_with(|| name.to_string());
            },
            _ => {},
        }
    }

    /// Body of a record, interface or enum starting at `start`, generic when
    /// `typeargs` is given, like `parse_type_body`.
    pub fn type_body(
        &self,
        start: Where,
        tn: &str,
        typeargs: Option<TsNode>,
        body: TsNode,
    ) -> Result<TypeId, Error> {
        let typeargs = typeargs.map(|t| self.typeargs(t)).transpose()?;
        let def = match tn {
            "enum" => self.enum_body(start, body)?,
            _ => self.record_body(start, tn == "interface", body)?,
        };
        Ok(match typeargs {
            Some(typeargs) => self.add_type(start, TypeKind::generic(typeargs, def)),
            None => def,
        })
    }

    fn enum_body(&self, start: Where, body: TsNode) -> Result<TypeId, Error> {
        let enumset =
            named_children(body).into_iter().map(|s| unquote(self.text(s)).to_string()).collect();
        Ok(self.add_type(start, TypeKind::Enum { declname: None, enumset }))
    }

    fn record_body(&self, start: Where, interface: bool, body: TsNode) -> Result<TypeId, Error> {
        let kind = if interface {
            TypeKind::Interface(RecordLike::default())
        } else {
            TypeKind::Record(RecordLike::default())
        };
        let def = self.add_type(start, kind);
        let children = named_children(body);

        if let Some(array) = children.iter().find(|c| c.kind() == "record_array_type") {
            let open = array.prev_sibling().ok_or_else(|| unsupported(*array))?;
            let inner = array.named_child(0).ok_or_else(|| unsupported(*array))?;
            let elements = self.ty(inner)?;
            let atype = self.add_type(at(open), TypeKind::array(elements));
            let mut types = self.types.borrow_mut();
            let r = record_like(&mut types[def].kind);
            r.elements = Some(elements);
            r.interface_list = Some(vec![atype]);
        }

        let mut cursor = body.walk();
        let is_types: Vec<TsNode> = body
            .children_by_field_name("is_types", &mut cursor)
            .filter(|c| c.is_named() && !c.is_extra())
            .collect();
        if let Some((&first, rest)) = is_types.split_first() {
            let mut list = Vec::new();
            let names = if ts::TableType::try_from_raw(first).is_ok() {
                if self.record_like(def, |r| r.elements.is_some()) {
                    return Err(syntax(first));
                }
                let atype = self.base_type(first)?;
                let TypeKind::Array { elements, .. } = self.types.borrow()[atype].kind else {
                    return Err(syntax(first));
                };
                self.record_like_mut(def, |r| r.elements = Some(elements));
                list.push(atype);
                rest
            } else {
                &is_types[..]
            };
            for name in names {
                list.push(self.interface_name(*name)?);
            }
            let mut userdata = false;
            {
                let types = self.types.borrow();
                list.retain(|&t| {
                    let is =
                        matches!(&types[t].kind, TypeKind::Nominal(n) if n.names == ["userdata"]);
                    userdata |= is;
                    !is
                });
            }
            self.record_like_mut(def, |r| {
                r.interface_list = Some(list);
                r.is_userdata = userdata;
            });
        }

        let mut cursor = body.walk();
        let where_exp = body
            .children_by_field_name("where", &mut cursor)
            .find(|c| c.is_named() && !c.is_extra());
        if let Some(exp) = where_exp {
            let where_tk = token(body, "where")?;
            self.where_clause(def, at(where_tk), exp)?;
        }

        for entry in children {
            if is_types.contains(&entry) || Some(entry) == where_exp {
                continue;
            }
            match entry.kind() {
                "record_array_type" => {},
                "userdata" => {
                    if self.record_like(def, |r| r.is_userdata) {
                        return Err(syntax(entry));
                    }
                    self.record_like_mut(def, |r| r.is_userdata = true);
                },
                "field" | "metamethod" => self.record_field(def, entry)?,
                "typedef" => {
                    let name =
                        entry.child_by_field_name("name").ok_or_else(|| unsupported(entry))?;
                    let value =
                        entry.child_by_field_name("value").ok_or_else(|| unsupported(entry))?;
                    if value.kind() == "type_require" {
                        return Err(syntax(value));
                    }
                    let typeargs = entry.child_by_field_name("typeargs");
                    let node = self.type_def_value(typeargs, value, self.text(name))?;
                    let Kind::Newtype { newtype, .. } = node.kind else {
                        return Err(unsupported(entry));
                    };
                    if let TypeKind::Typedecl(decl) = &mut self.types.borrow_mut()[newtype].kind
                        && decl.is_alias
                    {
                        decl.is_nested_alias = true;
                    }
                    self.store_field(def, at(name), self.text(name), newtype, false)?;
                },
                "record_declaration" | "interface_declaration" | "enum_declaration" => {
                    let keyword = first_child(entry)?;
                    let tn = keyword.kind();
                    if interface && tn == "record" {
                        return Err(syntax(entry));
                    }
                    let name =
                        entry.child_by_field_name("name").ok_or_else(|| unsupported(entry))?;
                    let start = at(keyword);
                    let typeargs = entry.child_by_field_name("typeargs");
                    let body = named_children(entry)
                        .into_iter()
                        .find(|c| {
                            matches!(c.kind(), "record_body" | "interface_body" | "enum_body")
                        })
                        .ok_or_else(|| unsupported(entry))?;
                    let ndef = self.type_body(start, tn, typeargs, body)?;
                    self.set_declname(ndef, self.text(name));
                    let newtype = self.typedecl(start, ndef, false);
                    self.store_field(def, at(name), self.text(name), newtype, false)?;
                },
                _ => return Err(syntax(entry)),
            }
        }
        Ok(def)
    }

    /// `name: type` or `metamethod name: type`, maybe with a macroexp.
    fn record_field(&self, def: TypeId, entry: TsNode) -> Result<(), Error> {
        let meta = entry.kind() == "metamethod";
        let key = entry
            .child_by_field_name(if meta { "name" } else { "key" })
            .ok_or_else(|| unsupported(entry))?;
        let name = match key.kind() {
            "string" => unquote(self.text(key)),
            _ => self.text(key),
        };
        let colon = at(token(entry, ":")?);
        let typ = entry.child_by_field_name("type").ok_or_else(|| unsupported(entry))?;
        let t = self.ty(typ)?;
        if let TypeKind::Function(f) = &mut self.types.borrow_mut()[t].kind
            && f.maybe_method
        {
            f.is_method = true;
        }
        if meta && !METAMETHODS.contains(&name) {
            return Err(syntax(key));
        }
        if let Some(macroexp) = entry.child_by_field_name("macroexp") {
            let signature =
                macroexp.child_by_field_name("signature").ok_or_else(|| unsupported(macroexp))?;
            let body = macroexp.child_by_field_name("body").ok_or_else(|| unsupported(macroexp))?;
            let node = self.macroexp(at(macroexp), signature, body)?;
            let mut types = self.types.borrow_mut();
            let tt = match types[t].kind {
                TypeKind::Generic { t, .. } => t,
                _ => t,
            };
            let TypeKind::Function(f) = &mut types[tt].kind else {
                return Err(syntax(macroexp));
            };
            f.macroexp = Some(node.boxed());
        }
        if meta {
            self.record_like_mut(def, |r| {
                r.meta_fields.get_or_insert_with(IndexMap::new);
            });
        }
        self.store_field(def, colon, name, t, meta)
    }

    /// `where` clause of a record, stored as its `__is` metamethod.
    fn where_clause(&self, def: TypeId, wstart: Where, exp: TsNode) -> Result<(), Error> {
        let w = at(exp);
        let argtype = self.add_type(w, TypeKind::SelfType { display_type: Some(def) });
        let arg = Node::new(w, Kind::Argument {
            name: "self".into(),
            argtype: Some(argtype),
            opt: false,
        });
        let boolean = self.add_type(w, TypeKind::Boolean);
        let rets = self.add_type(w, TypeKind::Tuple { tuple: vec![boolean], is_va: false });
        let exp_node = self.expr(ts::Expression::try_from_raw(exp)?)?;
        let macroexp = Node::new(
            w,
            Kind::Macroexp(MacroexpDef {
                typeargs: Vec::new(),
                args: Node::new(w, Kind::List(ListKind::Arguments, vec![arg])).boxed(),
                min_arity: 1,
                rets,
                exp: exp_node.boxed(),
                is_method: true,
            }),
        );
        let self_type = self.add_type(w, TypeKind::SelfType { display_type: Some(def) });
        let args = self.add_type(wstart, TypeKind::Tuple { tuple: vec![self_type], is_va: false });
        let boolean = self.add_type(wstart, TypeKind::Boolean);
        let rets = self.add_type(wstart, TypeKind::Tuple { tuple: vec![boolean], is_va: false });
        let typ = self.add_type(
            wstart,
            TypeKind::Function(Function {
                is_method: true,
                macroexp: Some(macroexp.boxed()),
                ..Function::new(args, rets, 1)
            }),
        );
        self.record_like_mut(def, |r| r.meta_fields = Some(IndexMap::new()));
        let after = self.token_from(exp.end_byte());
        self.store_field(def, after, "__is", typ, true)
    }

    /// Adds a field to a record, turning repeated functions into overloads,
    /// like `store_field_in_record`.
    fn store_field(
        &self,
        def: TypeId,
        w: Where,
        name: &str,
        newt: TypeId,
        meta: bool,
    ) -> Result<(), Error> {
        let old = self.record_like(def, |r| {
            let fields = if meta { r.meta_fields.as_ref() } else { Some(&r.fields) };
            fields.and_then(|f| f.get(name).copied())
        });
        let Some(old) = old else {
            self.record_like_mut(def, |r| {
                let fields = if meta {
                    r.meta_fields.get_or_insert_with(IndexMap::new)
                } else {
                    &mut r.fields
                };
                fields.insert(name.to_string(), newt);
            });
            return Ok(());
        };
        let (new_is_fn, old_is_fn, old_is_poly) = {
            let types = self.types.borrow();
            let unwrap = |t: TypeId| match types[t].kind {
                TypeKind::Generic { t, .. } => t,
                _ => t,
            };
            (
                matches!(types[unwrap(newt)].kind, TypeKind::Function(_)),
                matches!(types[unwrap(old)].kind, TypeKind::Function(_)),
                matches!(types[old].kind, TypeKind::Poly { .. }),
            )
        };
        let replacement = match (new_is_fn, old_is_fn, old_is_poly) {
            (true, true, _) => self.add_type(w, TypeKind::Poly { types: vec![old, newt] }),
            (true, false, true) => {
                if let TypeKind::Poly { types } = &mut self.types.borrow_mut()[old].kind {
                    types.push(newt);
                }
                old
            },
            _ => return Err(Error::Syntax { line: w.y as usize, column: w.x as usize }),
        };
        self.record_like_mut(def, |r| {
            let fields =
                if meta { r.meta_fields.get_or_insert_with(IndexMap::new) } else { &mut r.fields };
            fields.insert(name.to_string(), replacement);
        });
        Ok(())
    }

    fn record_like<R>(&self, def: TypeId, f: impl FnOnce(&RecordLike) -> R) -> R {
        let mut types = self.types.borrow_mut();
        f(record_like(&mut types[def].kind))
    }

    fn record_like_mut(&self, def: TypeId, f: impl FnOnce(&mut RecordLike)) {
        let mut types = self.types.borrow_mut();
        f(record_like(&mut types[def].kind));
    }
}

fn record_like(kind: &mut TypeKind) -> &mut RecordLike {
    match kind {
        TypeKind::Record(r) | TypeKind::Interface(r) => r,
        _ => unreachable!("record_body only creates records and interfaces"),
    }
}

/// Contents of a string literal without its delimiters and with escapes kept,
/// like `unquote` in `tl`.
pub fn unquote(tk: &str) -> &str {
    if tk.starts_with('"') || tk.starts_with('\'') {
        return tk.get(1..tk.len().saturating_sub(1)).unwrap_or_default();
    }
    let level = tk.bytes().skip(1).take_while(|&b| b == b'=').count();
    let l = level + 2;
    tk.get(l..tk.len().saturating_sub(l)).unwrap_or_default()
}
