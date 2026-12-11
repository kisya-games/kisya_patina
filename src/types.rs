use std::collections::BTreeSet;

use indexmap::IndexMap;

use crate::ast::Node;

/// Position in the source, as `tl` records it on nodes and types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Where {
    /// 1-based line.
    pub y: i64,
    /// 1-based byte column.
    pub x: i64,
    /// File, [`FileId::Main`] standing for the file being parsed.
    pub f: FileId,
}

impl Where {
    /// Position in the file being parsed.
    pub fn new(y: i64, x: i64) -> Self { Where { y, x, f: FileId::Main } }
}

/// File a type was declared in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum FileId {
    /// The file being checked.
    #[default]
    Main,
    /// Definitions core to the language.
    Prelude,
    /// The standard library.
    Stdlib,
    /// A required module, indexing [`Types::files`].
    Module(u16),
}

/// Index of a [`Type`] in [`Types`]: the identity of the Lua table `tl` uses
/// for the type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TypeId(u32);

/// Type with the position it was written or inferred at.
#[derive(Debug, Clone)]
pub struct Type {
    /// Where the type comes from.
    pub w: Where,
    /// `typeid` of `tl`, which copies of a type may share.
    pub typeid: u32,
    /// Where the type was inferred, shown in error messages.
    pub inferred_at: Option<Where>,
    /// Whether using the type requires compat-5.3 on older Lua versions.
    pub needs_compat: bool,
    /// Kind-specific payload.
    pub kind: TypeKind,
}

/// Payload of a [`Type`], one variant per `typename` of `tl`.
#[allow(dead_code, reason = "the checker is being ported")]
#[derive(Debug, Clone)]
pub enum TypeKind {
    /// Declaration of a type: what a type name stands for.
    Typedecl(Typedecl),
    /// Type with type arguments, `t` being the body.
    Generic {
        /// `<T, U is I>`, each a [`TypeKind::Typearg`].
        typeargs: Vec<TypeId>,
        /// The generic type itself.
        t: TypeId,
        /// Whether its type arguments were renamed apart already.
        fresh: bool,
    },
    /// Type argument declaration.
    Typearg {
        /// Name of the argument.
        name: String,
        /// Interface the argument must implement.
        constraint: Option<TypeId>,
    },
    /// Use of a type argument inside the generic type.
    Typevar {
        /// Name of the argument.
        name: String,
        /// Interface the argument must implement.
        constraint: Option<TypeId>,
    },
    /// Type argument of a generic type used without type arguments.
    UnresolvedTypearg {
        /// Interface the argument must implement.
        constraint: Option<TypeId>,
    },
    /// Type argument that could not be inferred.
    UnresolvableTypearg {
        /// Name of the argument.
        name: String,
    },
    /// Function type.
    Function(Function),
    /// `{T}`
    Array {
        /// Element type.
        elements: TypeId,
        /// Types of the elements of the literal it was inferred from.
        consttypes: Option<Vec<TypeId>>,
        /// Length of that literal.
        inferred_len: Option<i64>,
    },
    /// `{K: V}`
    Map {
        /// Key type.
        keys: TypeId,
        /// Value type.
        values: TypeId,
    },
    /// `{A, B}`
    Tupletable {
        /// Type of each position.
        types: Vec<TypeId>,
    },
    /// `record ... end`
    Record(RecordLike),
    /// `interface ... end`
    Interface(RecordLike),
    /// `self` inside a record or interface.
    SelfType {
        /// The enclosing record, for error messages only.
        display_type: Option<TypeId>,
    },
    /// `enum ... end`
    Enum {
        /// Name the enum was declared with.
        declname: Option<String>,
        /// Accepted strings.
        enumset: BTreeSet<String>,
    },
    /// `boolean`
    Boolean,
    /// Expected type of a condition: like `boolean`, but type variables do
    /// not infer to it.
    BooleanContext,
    /// `string`, maybe with the value of the literal it comes from.
    String {
        /// Contents of the literal, escapes kept.
        literal: Option<String>,
    },
    /// `nil`
    Nil,
    /// `thread`
    Thread,
    /// `number`
    Number,
    /// `integer`
    Integer,
    /// `any`
    Any,
    /// Type of non-annotated values in lax mode.
    Unknown,
    /// Result of an expression that failed to type check.
    Invalid,
    /// Type of statements.
    None,
    /// `A | B`
    Union {
        /// Members of the union.
        types: Vec<TypeId>,
    },
    /// Reference to a type by name.
    Nominal(Nominal),
    /// `{}`, whose type is inferred from its first use.
    Emptytable {
        /// Position of the declaration that assigned it.
        declared_at: Option<Where>,
        /// Whether that declaration is a `global` one.
        declared_global: bool,
        /// Variable it was assigned to.
        assigned_to: Option<String>,
        /// Type of the keys it is indexed with.
        keys: Option<TypeId>,
    },
    /// Value read from an [`TypeKind::Emptytable`].
    UnresolvedEmptytableValue {
        /// The table.
        emptytable_type: TypeId,
    },
    /// Type of a module that is being required.
    CircularRequire,
    /// Entry of a table literal.
    LiteralTableItem {
        /// Name of a `name = value` key.
        kname: Option<String>,
        /// Type of the key.
        ktype: TypeId,
        /// Type of the value.
        vtype: TypeId,
    },
    /// List of types: arguments, returns, declared variables.
    Tuple {
        /// Types in order.
        tuple: Vec<TypeId>,
        /// Whether the last type repeats, as in `T...`.
        is_va: bool,
    },
    /// Overloaded function of a record.
    Poly {
        /// Each overload, in declaration order.
        types: Vec<TypeId>,
    },
}

/// Payload of [`TypeKind::Typedecl`].
#[derive(Debug, Clone)]
pub struct Typedecl {
    /// Declared type.
    pub def: TypeId,
    /// Whether nested record declarations were closed.
    pub closed: bool,
    /// Whether the declaration is `type A = B` with `B` a name.
    pub is_alias: bool,
    /// Whether it is such an alias nested in a record.
    pub is_nested_alias: bool,
}

/// Payload of [`TypeKind::Nominal`].
#[derive(Debug, Clone)]
pub struct Nominal {
    /// Dotted name.
    pub names: Vec<String>,
    /// Type arguments, as in `Foo<integer>`.
    pub typevals: Option<Vec<TypeId>>,
    /// Declaration the name refers to, type arguments not applied.
    pub found: Option<TypeId>,
    /// Type with the type arguments applied.
    pub resolved: Option<TypeId>,
}

/// Functions the checker handles specially, like `special_function_handler`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Special {
    /// `assert`
    Assert,
    /// `ipairs`
    Ipairs,
    /// `pairs`
    Pairs,
    /// `pcall`
    Pcall,
    /// `xpcall`
    Xpcall,
    /// `rawget`
    Rawget,
    /// `require`
    Require,
    /// `string.find`
    StringFind,
    /// `string.format`
    StringFormat,
    /// `string.gmatch`
    StringGmatch,
    /// `string.gsub`
    StringGsub,
    /// `string.match`
    StringMatch,
    /// `string.pack`
    StringPack,
    /// `string.unpack`
    StringUnpack,
}

/// Payload of [`TypeKind::Function`].
#[allow(dead_code, reason = "the checker is being ported")]
#[derive(Debug, Clone)]
pub struct Function {
    /// Whether the function takes `self` as a method.
    pub is_method: bool,
    /// Whether its first argument is named `self`.
    pub maybe_method: bool,
    /// Whether it was declared with `function rec.f()`.
    pub is_record_function: bool,
    /// Number of required arguments.
    pub min_arity: usize,
    /// Argument types, a [`TypeKind::Tuple`].
    pub args: TypeId,
    /// Return types, a [`TypeKind::Tuple`].
    pub rets: TypeId,
    /// Body of a `macroexp`, or of a `where` clause.
    pub macroexp: Option<Box<Node>>,
    /// Special checks for calls of the function.
    pub special: Option<Special>,
}

/// Payload of [`TypeKind::Record`] and [`TypeKind::Interface`].
#[derive(Debug, Clone, Default)]
pub struct RecordLike {
    /// Name the type was declared with.
    pub declname: Option<String>,
    /// Interfaces after `is`, starting with the array type if any.
    pub interface_list: Option<Vec<TypeId>>,
    /// Whether the interfaces were merged into the fields.
    pub interfaces_expanded: bool,
    /// Element type of an array-like record.
    pub elements: Option<TypeId>,
    /// Fields in declaration order.
    pub fields: IndexMap<String, TypeId>,
    /// Field names in order with repeats, when a table literal repeats keys.
    pub field_order: Option<Vec<String>>,
    /// Metamethods in declaration order.
    pub meta_fields: Option<IndexMap<String, TypeId>>,
    /// Whether the record is declared `userdata`.
    pub is_userdata: bool,
}

impl RecordLike {
    /// Field names in order, repeated ones included, like `field_order`.
    pub fn field_order(&self) -> Vec<String> {
        match &self.field_order {
            Some(order) => order.clone(),
            None => self.fields.keys().cloned().collect(),
        }
    }
}

impl TypeKind {
    /// Name of the kind, as `typename` in `tl`.
    pub fn typename(&self) -> &'static str {
        match self {
            TypeKind::Typedecl(_) => "typedecl",
            TypeKind::Generic { .. } => "generic",
            TypeKind::Typearg { .. } => "typearg",
            TypeKind::Typevar { .. } => "typevar",
            TypeKind::UnresolvedTypearg { .. } => "unresolved_typearg",
            TypeKind::UnresolvableTypearg { .. } => "unresolvable_typearg",
            TypeKind::Function(_) => "function",
            TypeKind::Array { .. } => "array",
            TypeKind::Map { .. } => "map",
            TypeKind::Tupletable { .. } => "tupletable",
            TypeKind::Record(_) => "record",
            TypeKind::Interface(_) => "interface",
            TypeKind::SelfType { .. } => "self",
            TypeKind::Enum { .. } => "enum",
            TypeKind::Boolean => "boolean",
            TypeKind::BooleanContext => "boolean_context",
            TypeKind::String { .. } => "string",
            TypeKind::Nil => "nil",
            TypeKind::Thread => "thread",
            TypeKind::Number => "number",
            TypeKind::Integer => "integer",
            TypeKind::Any => "any",
            TypeKind::Unknown => "unknown",
            TypeKind::Invalid => "invalid",
            TypeKind::None => "none",
            TypeKind::Union { .. } => "union",
            TypeKind::Nominal(_) => "nominal",
            TypeKind::Emptytable { .. } => "emptytable",
            TypeKind::UnresolvedEmptytableValue { .. } => "unresolved_emptytable_value",
            TypeKind::CircularRequire => "circular_require",
            TypeKind::LiteralTableItem { .. } => "literal_table_item",
            TypeKind::Tuple { .. } => "tuple",
            TypeKind::Poly { .. } => "poly",
        }
    }

    /// Fields of a record or interface.
    pub fn record_like(&self) -> Option<&RecordLike> {
        match self {
            TypeKind::Record(r) | TypeKind::Interface(r) => Some(r),
            _ => None,
        }
    }

    /// Fields of a record or interface, mutably.
    pub fn record_like_mut(&mut self) -> Option<&mut RecordLike> {
        match self {
            TypeKind::Record(r) | TypeKind::Interface(r) => Some(r),
            _ => None,
        }
    }
}

/// Store of every type of a program.
#[derive(Debug, Default, Clone)]
pub struct Types {
    types: Vec<Type>,
    last_typeid: u32,
    /// Name of the file being checked, shown in `inferred at` messages.
    pub filename: String,
    /// File new types are added for.
    pub current_file: FileId,
    /// Names of the required modules.
    pub files: Vec<String>,
}

impl Types {
    /// Adds a type at `w` with a new `typeid`, like `a_type`.
    pub fn add(&mut self, mut w: Where, kind: TypeKind) -> TypeId {
        self.last_typeid += 1;
        let typeid = self.last_typeid;
        if w.f == FileId::Main {
            w.f = self.current_file;
        }
        self.push(Type { w, typeid, inferred_at: None, needs_compat: false, kind })
    }

    /// Adds a copy of `t` with a new `typeid`, like `shallow_copy_new_type`.
    pub fn copy(&mut self, t: TypeId) -> TypeId {
        let mut copy = self[t].clone();
        self.last_typeid += 1;
        copy.typeid = self.last_typeid;
        self.push(copy)
    }

    /// Adds `t` as it is, keeping its `typeid`.
    pub fn push(&mut self, t: Type) -> TypeId {
        let id = TypeId(u32::try_from(self.types.len()).unwrap_or(u32::MAX));
        self.types.push(t);
        id
    }

    /// Name `tl` gives the file `f`.
    pub fn file_name(&self, f: FileId) -> &str {
        match f {
            FileId::Main => &self.filename,
            FileId::Prelude => "prelude.d.tl",
            FileId::Stdlib => "stdlib.d.tl",
            FileId::Module(i) => self.files.get(usize::from(i)).map_or("", String::as_str),
        }
    }

    /// A `typeid` no type has yet.
    pub fn new_typeid(&mut self) -> u32 {
        self.last_typeid += 1;
        self.last_typeid
    }
}

impl std::ops::Index<TypeId> for Types {
    type Output = Type;

    fn index(&self, id: TypeId) -> &Type { &self.types[id.0 as usize] }
}

impl std::ops::IndexMut<TypeId> for Types {
    fn index_mut(&mut self, id: TypeId) -> &mut Type { &mut self.types[id.0 as usize] }
}

impl TypeKind {
    /// `{elements}`
    pub fn array(elements: TypeId) -> Self {
        TypeKind::Array { elements, consttypes: None, inferred_len: None }
    }

    /// Generic type `t` with type arguments `typeargs`.
    pub fn generic(typeargs: Vec<TypeId>, t: TypeId) -> Self {
        TypeKind::Generic { typeargs, t, fresh: false }
    }

    /// Reference to the type named `names`.
    pub fn nominal(names: Vec<String>, typevals: Option<Vec<TypeId>>) -> Self {
        TypeKind::Nominal(Nominal { names, typevals, found: None, resolved: None })
    }

    /// `string` without a known value.
    pub fn string() -> Self { TypeKind::String { literal: None } }
}

impl Function {
    /// Function type taking `args` and returning `rets`.
    pub fn new(args: TypeId, rets: TypeId, min_arity: usize) -> Self {
        Function {
            is_method: false,
            maybe_method: false,
            is_record_function: false,
            min_arity,
            args,
            rets,
            macroexp: None,
            special: None,
        }
    }
}

impl Types {
    /// `w` with a position in the file being parsed made one in
    /// [`Types::current_file`].
    pub fn localize(&self, mut w: Where) -> Where {
        if w.f == FileId::Main {
            w.f = self.current_file;
        }
        w
    }
}
