//! Type checker, a port of the one of `tl`.
//!
//! The checker is ported part by part: a program that uses something not
//! ported yet fails with [`Error::Unsupported`] instead of being reported
//! wrongly.

mod calls;
mod facts;
mod functions;
mod macroexp;
mod modules;
mod ops;
mod outline;
mod relations;
mod resolve;
mod show;
mod specials;
mod statements;
mod stdlib;
mod table;
mod visit_node;
mod visit_type;

use std::collections::{HashMap, HashSet};

use indexmap::{IndexMap, IndexSet};
pub use modules::{Module, ModuleResolver, SearchPath};
pub use outline::{
    Field, FieldKind, Item, ItemId, ItemKind, Outline, OutlineModule, Piece, Record, Signature,
};

use crate::{
    Error, GenOptions, Target,
    ast::Node,
    types::{TypeId, TypeKind, Types, Where},
};

/// Options of [`check`], mirroring the ones of `tl.check`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckOptions {
    /// Lua version the code will run on, which decides what `<close>` and
    /// compat-5.3 need.
    pub target: Target,
    /// Whether calls must pass every non-optional argument, the
    /// `--feat-arity` option of `tl`.
    pub feat_arity: bool,
    /// How code generated after the check uses compat-5.3, the
    /// `--gen-compat` option of `tl`.
    pub gen_compat: GenCompat,
}

impl Default for CheckOptions {
    fn default() -> Self {
        Self { target: Target::default(), feat_arity: true, gen_compat: GenCompat::default() }
    }
}

/// Use of compat-5.3 by generated code, like `--gen-compat`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GenCompat {
    /// No compatibility code.
    Off,
    /// Loads compat-5.3 when it is installed, the default of `tl`.
    #[default]
    Optional,
    /// Requires compat-5.3 on Lua versions older than 5.3.
    Required,
}

/// Type error or warning, as `tl` reports them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    /// 1-based line.
    pub line: i64,
    /// 1-based byte column.
    pub column: i64,
    /// Message, without position.
    pub message: String,
    /// Kind of warning, as in `--wdisable`; `None` for errors.
    pub tag: Option<&'static str>,
}

/// Outcome of [`check`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CheckReport {
    /// Name of the file, as given or as found by the [`ModuleResolver`].
    pub filename: String,
    /// Syntax errors; when there are some, the file was not type checked.
    pub syntax_errors: Vec<Diagnostic>,
    /// Type errors, sorted by position.
    pub errors: Vec<Diagnostic>,
    /// Warnings, in the order `tl` produces them.
    pub warnings: Vec<Diagnostic>,
}

/// Type checks and generates Lua code, like `tl gen`: the code is generated
/// even when there are type errors, which the report has.
///
/// ```
/// use kisya_patina::{CheckOptions, GenCompat, Target, compile_checked};
///
/// let options =
///     CheckOptions { target: Target::Lua54, gen_compat: GenCompat::Off, ..Default::default() };
/// let source = "local type Id = integer\nlocal x: Id = 1\nprint(x)";
/// let (lua, report) = compile_checked(source, "main.tl", &options)?;
/// assert_eq!(lua, "\nlocal x = 1\nprint(x)");
/// assert!(report.errors.is_empty());
/// # Ok::<(), kisya_patina::Error>(())
/// ```
pub fn compile_checked(
    source: &str,
    filename: &str,
    options: &CheckOptions,
) -> Result<(String, CheckReport), Error> {
    let search = SearchPath::default();
    let mut session = Session::new(options, &search)?;
    let mut reports = session.check(source, filename)?;
    let gen_options = GenOptions { target: options.target, keep_hashbang: false };
    let code = session.generate(filename, &gen_options)?;
    Ok((code, reports.pop().ok_or(Error::Language)?))
}

/// Type checks Teal source, like `tl.check(tl.parse(source), filename)`.
///
/// ```
/// use kisya_patina::{CheckOptions, check};
///
/// let report = check("local x = 1", "main.tl", &CheckOptions::default())?;
/// assert!(report.errors.is_empty());
/// assert_eq!(report.warnings[0].message, "unused variable x: integer");
/// # Ok::<(), kisya_patina::Error>(())
/// ```
pub fn check(source: &str, filename: &str, options: &CheckOptions) -> Result<CheckReport, Error> {
    check_with(source, filename, options, &SearchPath::default())
}

/// [`check`] finding the modules of `require` with `resolver` rather than
/// on the file system; see [`ModuleResolver`].
pub fn check_with(
    source: &str,
    filename: &str,
    options: &CheckOptions,
    resolver: &dyn ModuleResolver,
) -> Result<CheckReport, Error> {
    let mut session = Session::new(options, resolver)?;
    let mut reports = session.check(source, filename)?;
    reports.pop().ok_or(Error::Language)
}

/// Environment shared by the checks of several files, like the `env` of
/// `tl`: globals declared by one file and required modules are seen by the
/// next ones.
///
/// ```
/// use kisya_patina::{CheckOptions, SearchPath, Session};
///
/// let search = SearchPath::default();
/// let mut session = Session::new(&CheckOptions::default(), &search)?;
/// session.check("global answer: integer = 42", "a.tl")?;
/// let reports = session.check("local s: string = answer", "b.tl")?;
/// assert_eq!(
///     reports[0].errors[0].message,
///     "in local declaration: s: got integer, expected string"
/// );
/// # Ok::<(), kisya_patina::Error>(())
/// ```
pub struct Session<'r> {
    checker: Checker<'r>,
}

impl std::fmt::Debug for Session<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.debug_struct("Session").finish_non_exhaustive()
    }
}

impl<'r> Session<'r> {
    /// Environment with the standard library, finding modules with
    /// `resolver`.
    pub fn new(options: &CheckOptions, resolver: &'r dyn ModuleResolver) -> Result<Self, Error> {
        if options.target == Target::Lua54 && options.gen_compat != GenCompat::Off {
            return Err(Error::GenCompat54);
        }
        let env = stdlib::env()?.clone();
        let mut c = Checker::new(env.types, env.vars, env.globals, "", options);
        c.fresh_ctr = env.fresh_ctr;
        c.std_metatable = env.std_metatable;
        c.modules = env.std_modules;
        c.resolver = Some(resolver);
        Ok(Self { checker: c })
    }

    /// Checks `source`, returning the reports of the files it loaded: the
    /// modules it requires first, then its own, like `env.loaded_order`.
    pub fn check(&mut self, source: &str, filename: &str) -> Result<Vec<CheckReport>, Error> {
        self.check_as(source, filename, None)
    }

    /// [`Session::check`], then makes the file the module `module` for the
    /// `require`s of the next files, like `tl check` does with its inputs.
    pub fn check_as(
        &mut self,
        source: &str,
        filename: &str,
        module: Option<&str>,
    ) -> Result<Vec<CheckReport>, Error> {
        let start = self.checker.loaded.len();
        let t = self.checker.check_source(filename, source)?;
        if let Some(module) = module {
            self.checker.modules.insert(module.to_string(), t);
            self.checker.name_last_file(module);
        }
        Ok(self.checker.loaded[start..].to_vec())
    }

    /// Requires the module `name` ahead of the files, like the
    /// `predefined_modules` of `tl.new_env`; `None` when it has no type
    /// information.
    pub fn predefine(&mut self, name: &str) -> Result<Option<Vec<CheckReport>>, Error> {
        let start = self.checker.loaded.len();
        match self.checker.require_module(Where::new(1, 1), name)? {
            (Some(_), _) => Ok(Some(self.checker.loaded[start..].to_vec())),
            (None, _) => Ok(None),
        }
    }

    /// Lua code of a checked file, like `tl.generate` of the tree `tl.check`
    /// leaves: unused local types left out, macroexps expanded and
    /// compatibility code added.
    pub fn generate(&self, filename: &str, options: &GenOptions) -> Result<String, Error> {
        let index = self.checker.loaded.iter().rposition(|r| r.filename == filename);
        let Some(file) = index.and_then(|i| self.checker.files.get(i)) else {
            return Err(Error::NotLoaded(filename.to_string()));
        };
        let Some(ast) = &file.ast else {
            let first = self.checker.loaded[index.unwrap_or(0)].syntax_errors.first();
            let (line, column) = first.map_or((1, 1), |d| (d.line as usize, d.column as usize));
            return Err(Error::Syntax { line, column });
        };
        let hashbang = file.hashbang.as_deref().filter(|_| options.keep_hashbang);
        crate::generate::generate(ast, &self.checker.types, &file.elided, options.target, hashbang)
    }

    /// Names of the files checked so far, in order.
    pub fn loaded_files(&self) -> impl Iterator<Item = &str> {
        self.checker.loaded.iter().map(|r| r.filename.as_str())
    }

    /// What the files checked so far export, with their `---` doc comments,
    /// for documentation generators.
    ///
    /// ```
    /// use kisya_patina::{CheckOptions, ItemKind, SearchPath, Session};
    ///
    /// let search = SearchPath::default();
    /// let mut session = Session::new(&CheckOptions::default(), &search)?;
    /// let source = "\
    /// --- Points.
    /// local record geo
    ///    --- A point.
    ///    record Point
    ///       x: number
    ///    end
    ///    --- Distance to the origin.
    ///    length: function(p: Point): number
    /// end
    /// return geo";
    /// session.check_as(source, "geo.tl", Some("geo"))?;
    /// let outline = session.outline();
    /// let root = &outline.items[outline.modules[0].root.unwrap().0];
    /// assert_eq!(outline.modules[0].doc.as_deref(), Some("Points."));
    /// let ItemKind::Record(body) = &root.kind else { panic!() };
    /// assert_eq!(outline.items[body.types[0].0].path, ["geo", "Point"]);
    /// assert_eq!(body.fields[0].signatures[0].to_string(), "(p: Point): number");
    /// assert_eq!(body.fields[0].doc.as_deref(), Some("Distance to the origin."));
    /// # Ok::<(), kisya_patina::Error>(())
    /// ```
    pub fn outline(&self) -> Outline { outline::outline(&self.checker) }
}

/// Attribute of a variable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Attribute {
    Const,
    Close,
    Total,
}

impl Attribute {
    fn parse(s: &str) -> Option<Self> {
        match s {
            "const" => Some(Self::Const),
            "close" => Some(Self::Close),
            "total" => Some(Self::Total),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Const => "const",
            Self::Close => "close",
            Self::Total => "total",
        }
    }
}

/// Why a variable is a specialization of another one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Specialization {
    Narrow,
    NarrowedDeclaration,
    Localizing,
    Widen,
}

/// How a variable lookup uses the variable, like `VarUse`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VarUse {
    Use,
    Lvalue,
    UseType,
    CheckOnly,
}

/// Node a variable was declared at.
#[derive(Debug, Clone)]
struct Declared {
    w: Where,
}

/// Index of a [`Variable`] in [`Checker::vars`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct VarId(usize);

/// Variable in scope, like `Variable` in `tl`.
#[allow(dead_code, reason = "the checker is being ported")]
#[derive(Debug, Clone)]
struct Variable {
    t: TypeId,
    attribute: Option<Attribute>,
    needs_compat: bool,
    specialized_from: Option<TypeId>,
    is_specialized: Option<Specialization>,
    declared_at: Option<Declared>,
    is_func_arg: bool,
    used_as_type: bool,
    aliasing: Option<VarId>,
    has_been_read_from: bool,
    has_been_written_to: bool,
    implemented: HashSet<String>,
}

impl Variable {
    fn new(t: TypeId, attribute: Option<Attribute>, declared_at: Option<Declared>) -> Self {
        Self {
            t,
            attribute,
            needs_compat: false,
            specialized_from: None,
            is_specialized: None,
            declared_at,
            is_func_arg: false,
            used_as_type: false,
            aliasing: None,
            has_been_read_from: false,
            has_been_written_to: false,
            implemented: HashSet::new(),
        }
    }
}

/// Block scope, like `Scope` in `tl`.
#[derive(Debug, Clone, Default)]
struct Scope {
    vars: IndexMap<String, VarId>,
    pending_nominals: IndexMap<String, Vec<TypeId>>,
    pending_global_types: IndexSet<String>,
    narrows: IndexSet<String>,
    widens: IndexSet<String>,
    labels: IndexMap<String, (Where, bool)>,
    pending_labels: IndexMap<String, Vec<Where>>,
}

/// Error not attached to a position yet, as `Err` creates them.
#[derive(Debug, Clone)]
struct PendingError {
    /// Whether `at` is in another file than the checked one.
    foreign: bool,
    at: Option<Where>,
    msg: String,
}

/// Global state shared by every check: the types and variables of the
/// standard library.
#[derive(Debug, Clone)]
struct Env {
    types: Types,
    vars: Vec<Variable>,
    globals: IndexMap<String, VarId>,
    fresh_ctr: u64,
    std_metatable: Option<TypeId>,
    std_modules: HashMap<String, TypeId>,
}

/// State of a check, like `TypeChecker` in `tl`.
struct Checker<'r> {
    types: Types,
    vars: Vec<Variable>,
    st: Vec<Scope>,
    errors: Vec<(Where, String)>,
    warnings: Vec<Diagnostic>,
    filename: String,
    feat_arity: bool,
    gen_target: Target,
    fresh_ctr: u64,
    std_metatable: Option<TypeId>,
    /// Types of the modules `require` returns, like `env.modules`.
    modules: HashMap<String, TypeId>,
    /// Files the modules were found in.
    module_filenames: HashMap<String, String>,
    /// Finds the files of required modules.
    resolver: Option<&'r dyn ModuleResolver>,
    /// Type the file returns.
    module_type: Option<TypeId>,
    none: TypeId,
    /// Declarations that code generation leaves out, like `elide_type`.
    elided: HashSet<Where>,
    /// Reports of the files checked, like `env.loaded_order`.
    loaded: Vec<CheckReport>,
    /// Trees of the files checked, in the same order.
    files: Vec<CheckedFile>,
    /// Names compat-5.3 provides that the file uses, like `all_needs_compat`.
    needs_compat: std::collections::BTreeSet<String>,
    gen_compat: GenCompat,
    /// Macroexp the last call used, with the position of the call and
    /// whether it took its receiver as an argument.
    last_expansion: Option<(Where, Box<Node>, bool)>,
}

/// Tree of a checked file, ready for code generation.
struct CheckedFile {
    ast: Option<Node>,
    /// Source text, for [`Session::outline`].
    source: String,
    /// File its types are positioned in.
    file: crate::types::FileId,
    /// Type the file returns.
    module_type: TypeId,
    /// Name the file was required or checked as.
    module: Option<String>,
    hashbang: Option<String>,
    elided: HashSet<(i64, i64)>,
}

impl Checker<'_> {
    fn new(
        mut types: Types,
        vars: Vec<Variable>,
        globals: IndexMap<String, VarId>,
        filename: &str,
        options: &CheckOptions,
    ) -> Self {
        let none = types.add(Where::new(-1, -1), TypeKind::None);
        Self {
            types,
            vars,
            st: vec![Scope { vars: globals, ..Scope::default() }],
            errors: Vec::new(),
            warnings: Vec::new(),
            filename: filename.to_string(),
            feat_arity: options.feat_arity,
            gen_target: options.target,
            fresh_ctr: 1,
            std_metatable: None,
            modules: HashMap::new(),
            module_filenames: HashMap::new(),
            resolver: None,
            module_type: None,
            none,
            elided: HashSet::new(),
            loaded: Vec::new(),
            files: Vec::new(),
            needs_compat: Default::default(),
            gen_compat: options.gen_compat,
            last_expansion: None,
        }
    }

    /// Checks a whole file, like the body of `tl.check`.
    fn check_file(&mut self, ast: &mut Node) -> Result<(), Error> {
        self.visit(ast)?;
        self.close_types(0);
        self.check_var_usage(0, true);
        self.clear_redundant_errors();
        Ok(())
    }

    /// Error for something the port does not handle yet.
    fn unsupported<T>(&self, what: &str, w: Where) -> Result<T, Error> {
        Err(Error::Unsupported { kind: format!("type checker: {what}"), line: w.y.max(0) as usize })
    }

    fn show(&self, t: TypeId) -> String { show::show_type(&self.types, t) }

    /// Message with `%s` replaced by the given types, or `None` when one of
    /// them is invalid, like `Err`.
    fn format(&self, msg: &str, ts: &[TypeId]) -> Option<String> {
        if ts.is_empty() {
            return Some(msg.to_string());
        }
        if ts.iter().any(|&t| matches!(self.types[t].kind, TypeKind::Invalid)) {
            return None;
        }
        let shown: Vec<String> = ts.iter().map(|&t| self.show(t)).collect();
        Some(lua_format(msg, &shown))
    }

    /// Adds an error at `w`, like `Errors:add`.
    fn error(&mut self, w: Where, msg: &str, ts: &[TypeId]) {
        if let Some(msg) = self.format(msg, ts) {
            self.errors.push((w, msg));
        }
    }

    /// Adds an error and returns an invalid type, like `Errors:invalid_at`.
    fn invalid_at(&mut self, w: Where, msg: &str, ts: &[TypeId]) -> TypeId {
        self.error(w, msg, ts);
        self.types.add(w, TypeKind::Invalid)
    }

    /// Adds a warning, like `Errors:add_warning`.
    fn warning(&mut self, tag: &'static str, w: Where, msg: String) {
        self.warnings.push(Diagnostic { line: w.y, column: w.x, message: msg, tag: Some(tag) });
    }

    /// Error made from types, positioned at the first one, like `Err`.
    fn pending(&self, msg: &str, ts: &[TypeId]) -> Option<PendingError> {
        let msg = self.format(msg, ts)?;
        Some(PendingError {
            foreign: ts.first().is_some_and(|&t| self.types[t].w.f != self.types.current_file),
            at: ts.first().map(|&t| self.types[t].w),
            msg,
        })
    }

    /// Adds errors with a prefix, moved to `w` when they are before it, like
    /// `Errors:add_prefixing`.
    fn add_prefixing(&mut self, w: Option<Where>, errs: Vec<PendingError>, prefix: &str) {
        for err in errs {
            let mut at = err.at;
            if let Some(w) = w
                && (err.foreign || at.is_none_or(|at| (w.y, w.x) > (at.y, at.x)))
            {
                at = Some(w);
            }
            let at = at.unwrap_or_default();
            self.errors.push((at, format!("{prefix}{}", err.msg)));
        }
    }

    /// Sorts errors by position and keeps the first of each, like
    /// `clear_redundant_errors`.
    fn clear_redundant_errors(&mut self) {
        self.errors.sort_by_key(|(w, _)| (w.y, w.x));
        self.errors.dedup_by_key(|(w, _)| *w);
    }

    fn redeclaration_warning(&mut self, at: Where, name: &str, kind: &str, old: Option<VarId>) {
        if name.starts_with('_') {
            return;
        }
        let short = format!("{kind} shadows previous declaration of '{name}'");
        let old_at = old.and_then(|v| self.vars[v.0].declared_at.as_ref()).map(|d| d.w);
        let msg = match old_at {
            Some(o) => format!("{short} (originally declared at {}:{})", o.y, o.x),
            None => short,
        };
        self.warning("redeclaration", at, msg);
    }

    fn var_ignored_for_warnings(&self, name: &str, var: &Variable) -> bool {
        var.declared_at.is_none()
            || var.is_specialized == Some(Specialization::Narrow)
            || name.starts_with('_')
            || name.starts_with('@')
    }

    fn describe_var(&self, var: &Variable) -> &'static str {
        if var.is_func_arg {
            "argument"
        } else {
            match self.types[var.t].kind {
                TypeKind::Function(_) => "function",
                TypeKind::Typedecl(_) => "type",
                _ => "variable",
            }
        }
    }

    fn unused_warning(&mut self, name: &str, var: VarId) {
        let v = &self.vars[var.0];
        if self.var_ignored_for_warnings(name, v) {
            return;
        }
        let Some(at) = v.declared_at.as_ref().map(|d| d.w) else { return };
        let msg = format!("unused {} {name}: {}", self.describe_var(v), self.show(v.t));
        self.warning("unused", at, msg);
    }

    /// Warnings for the unused variables of scope `i`, like
    /// `Errors:check_var_usage`.
    fn check_var_usage(&mut self, i: usize, is_global: bool) {
        let entries: Vec<(String, VarId)> =
            self.st[i].vars.iter().map(|(k, &v)| (k.clone(), v)).collect();
        let mut usage = Vec::new();
        for (name, id) in entries {
            let var = self.vars[id.0].clone();
            let used = var.has_been_read_from || var.has_been_written_to;
            if !self.var_ignored_for_warnings(&name, &var)
                && var.has_been_written_to
                && !var.has_been_read_from
            {
                let at = var.declared_at.as_ref().map(|d| d.w).unwrap_or_default();
                usage.push((at, name.clone(), id, false));
            }
            let is_typedecl = matches!(self.types[var.t].kind, TypeKind::Typedecl(_));
            if let Some(decl) = &var.declared_at
                && !used
            {
                if var.used_as_type {
                    self.elided.insert(decl.w);
                } else {
                    if is_typedecl && !is_global {
                        self.elided.insert(decl.w);
                    }
                    usage.push((decl.w, name, id, true));
                }
            } else if used
                && is_typedecl
                && let Some(alias) = var.aliasing
            {
                self.vars[alias.0].has_been_written_to = var.has_been_written_to;
                self.vars[alias.0].has_been_read_from = var.has_been_read_from;
                if self.ensure_not_abstract(var.t).is_ok()
                    && let Some(d) = &self.vars[alias.0].declared_at
                {
                    self.elided.remove(&d.w);
                }
            }
        }
        usage.sort_by_key(|(w, ..)| (w.y, w.x));
        for (at, name, id, unused) in usage {
            if unused {
                self.unused_warning(&name, id);
            } else {
                let var = &self.vars[id.0];
                let msg = format!(
                    "{} {name} (of type {}) is never read",
                    self.describe_var(var),
                    self.show(var.t)
                );
                self.warning("unread", at, msg);
            }
        }
        let labels: Vec<(String, Where)> =
            self.st[i].labels.iter().filter(|(_, l)| !l.1).map(|(k, l)| (k.clone(), l.0)).collect();
        for (name, w) in labels {
            self.warning("unused", w, format!("unused label ::{name}::"));
        }
    }

    /// Closes the record declarations of scope `i`, like `close_types`.
    fn close_types(&mut self, i: usize) {
        let ts: Vec<TypeId> = self.st[i].vars.values().map(|v| self.vars[v.0].t).collect();
        for t in ts {
            self.close_nested_records(t);
        }
    }

    fn close_nested_records(&mut self, t: TypeId) {
        let TypeKind::Typedecl(decl) = &self.types[t].kind else { return };
        if decl.closed {
            return;
        }
        let def = decl.def;
        let Some(r) = self.types[def].kind.record_like() else { return };
        let fields: Vec<TypeId> = r.fields.values().copied().collect();
        if let TypeKind::Typedecl(decl) = &mut self.types[t].kind {
            decl.closed = true;
        }
        for f in fields {
            self.close_nested_records(f);
        }
    }

    /// Whether `t` can be a value, like `ensure_not_abstract`.
    fn ensure_not_abstract(&self, t: TypeId) -> Result<(), String> {
        self.ensure_not_abstract_from(t, false)
    }

    /// [`Checker::ensure_not_abstract`] for the value of an expression that is
    /// a `require` call when `is_require`.
    fn ensure_not_abstract_from(&self, t: TypeId, is_require: bool) -> Result<(), String> {
        match &self.types[t].kind {
            TypeKind::Function(f) if f.macroexp.is_some() => {
                Err("macroexps are abstract; consider using a concrete function".into())
            },
            TypeKind::Generic { t, .. } => self.ensure_not_abstract_from(*t, is_require),
            TypeKind::Typedecl(decl) => self.ensure_not_abstract_type(decl.def, is_require),
            _ => Ok(()),
        }
    }

    fn ensure_not_abstract_type(&self, def: TypeId, is_require: bool) -> Result<(), String> {
        match &self.types[def].kind {
            TypeKind::Record(_) => Ok(()),
            TypeKind::Generic { t, .. } => self.ensure_not_abstract_type(*t, false),
            _ if is_require => Err(format!("module type is abstract: {}", self.show(def))),
            TypeKind::Interface(_) => {
                Err("interfaces are abstract; consider using a concrete record".into())
            },
            _ => Err("cannot use a type definition as a concrete value".into()),
        }
    }

    fn begin_scope(&mut self) { self.st.push(Scope::default()); }

    /// Leaves the innermost scope, like `TypeChecker:end_scope`.
    fn end_scope(&mut self) -> Result<(), Error> {
        let i = self.st.len() - 1;
        let widens: Vec<String> = self.st[i].widens.iter().cloned().collect();
        let mut widen_types = Vec::new();
        for name in &widens {
            let t = self.find_var(name, VarUse::CheckOnly).map(|(v, _)| self.vars[v.0].t);
            widen_types.push(t);
        }
        self.close_types(i);
        self.check_var_usage(i, false);
        let Some(scope) = self.st.pop() else { return Ok(()) };
        for (name, prev) in widens.iter().zip(widen_types) {
            let curr = self.find_var(name, VarUse::CheckOnly).map(|(v, _)| self.vars[v.0].t);
            let changed = match (curr, prev) {
                (_, None) => true,
                (Some(c), Some(p)) => !self.same_type(c, p)?.0,
                (None, Some(_)) => false,
            };
            if changed {
                self.widen_back_var(name)?;
            }
        }
        if let Some(next) = self.st.last_mut() {
            for (name, ts) in scope.pending_nominals {
                next.pending_nominals.entry(name).or_default().extend(ts);
            }
            for (name, ws) in scope.pending_labels {
                next.pending_labels.entry(name).or_default().extend(ws);
            }
        }
        Ok(())
    }

    /// Looks a variable up, recording how it is used, like
    /// `TypeChecker:find_var`.
    fn find_var(&mut self, name: &str, use_: VarUse) -> Option<(VarId, usize)> {
        for i in (0..self.st.len()).rev() {
            let Some(&id) = self.st[i].vars.get(name) else { continue };
            let var = &self.vars[id.0];
            if use_ == VarUse::Lvalue
                && var.is_specialized.is_some_and(|s| s != Specialization::Localizing)
            {
                if let Some(from) = var.specialized_from {
                    let attribute = var.attribute;
                    self.vars[id.0].has_been_written_to = true;
                    self.vars.push(Variable::new(from, attribute, None));
                    return Some((VarId(self.vars.len() - 1), i));
                }
                continue;
            }
            let mut real = id;
            if var.is_specialized.is_some_and(|s| s != Specialization::Localizing)
                && let Some(lower) = self.real_var_from_lower_scope(i, name)
            {
                real = lower;
            }
            if i == 0 && self.vars[id.0].needs_compat {
                self.needs_compat.insert(name.to_string());
            }
            let real = &mut self.vars[real.0];
            match use_ {
                VarUse::UseType => real.used_as_type = true,
                VarUse::CheckOnly => {},
                VarUse::Lvalue => real.has_been_written_to = true,
                VarUse::Use => real.has_been_read_from = true,
            }
            return Some((id, i));
        }
        None
    }

    fn real_var_from_lower_scope(&self, i: usize, name: &str) -> Option<VarId> {
        (0..i).rev().find_map(|j| {
            let &id = self.st[j].vars.get(name)?;
            let v = &self.vars[id.0];
            (v.is_specialized.is_none() || v.specialized_from.is_some()).then_some(id)
        })
    }

    /// Type of a variable, with fresh type variables for generics, like
    /// `TypeChecker:find_var_type`; the second value is the attribute, the
    /// third the constraint of an unresolved type argument.
    fn find_var_type(
        &mut self,
        name: &str,
        use_: VarUse,
    ) -> Option<(Option<TypeId>, Option<Attribute>)> {
        self.find_var_type_full(name, use_).map(|(t, a, _)| (t, a))
    }

    /// [`Checker::find_var_type`] with the constraint of an unresolved type
    /// argument.
    fn find_var_type_full(
        &mut self,
        name: &str,
        use_: VarUse,
    ) -> Option<(Option<TypeId>, Option<Attribute>, Option<TypeId>)> {
        let (id, _) = self.find_var(name, use_)?;
        let var = &self.vars[id.0];
        let (t, attribute) = (var.t, var.attribute);
        match &self.types[t].kind {
            TypeKind::UnresolvedTypearg { constraint } => Some((None, None, *constraint)),
            TypeKind::Generic { .. } => Some((Some(self.fresh_typeargs(t)), attribute, None)),
            _ => Some((Some(t), attribute, None)),
        }
    }

    /// Declares a variable in the innermost scope, like
    /// `TypeChecker:add_var`.
    fn add_var(
        &mut self,
        node: Option<DeclNode>,
        name: &str,
        mut t: TypeId,
        attribute: Option<Attribute>,
        specialization: Option<Specialization>,
    ) -> Result<VarId, Error> {
        if attribute.is_none() {
            t = self.drop_constant_value(t);
        }
        if let Some(s) = specialization {
            return self.specialize_var(node, name, t, attribute, s);
        }
        if let Some(node) = &node {
            if name != "self" && name != "..." && !name.starts_with('@') {
                self.check_if_redeclaration(name, node, t);
            }
            if self.ensure_not_abstract(t).is_err() {
                self.elided.insert(node.w);
            }
        }
        let top = self.st.len() - 1;
        if let Some(&old) = self.st[top].vars.get(name) {
            let v = &self.vars[old.0];
            if !(v.has_been_read_from || v.has_been_written_to) {
                self.unused_warning(name, old);
            }
        }
        let declared_at = node.map(|n| Declared { w: n.w });
        self.vars.push(Variable::new(t, attribute, declared_at));
        let id = VarId(self.vars.len() - 1);
        self.st[top].vars.insert(name.to_string(), id);
        Ok(id)
    }

    fn specialize_var(
        &mut self,
        node: Option<DeclNode>,
        name: &str,
        t: TypeId,
        attribute: Option<Attribute>,
        s: Specialization,
    ) -> Result<VarId, Error> {
        let top = self.st.len() - 1;
        let id = match self.st[top].vars.get(name) {
            Some(&id) => {
                let var = &mut self.vars[id.0];
                if var.is_specialized.is_some() {
                    var.t = t;
                    return Ok(id);
                }
                var.is_specialized = Some(s);
                var.specialized_from = Some(var.t);
                var.t = t;
                id
            },
            None => {
                let mut var = Variable::new(t, attribute, node.map(|n| Declared { w: n.w }));
                var.is_specialized = Some(s);
                self.vars.push(var);
                let id = VarId(self.vars.len() - 1);
                self.st[top].vars.insert(name.to_string(), id);
                id
            },
        };
        if s == Specialization::Widen {
            self.st[top].widens.insert(name.to_string());
        } else {
            self.st[top].narrows.insert(name.to_string());
        }
        Ok(id)
    }

    fn check_if_redeclaration(&mut self, name: &str, node: &DeclNode, t: TypeId) {
        let old = if SIMPLE_TYPES.contains(&name) {
            if !matches!(self.types[t].kind, TypeKind::Typedecl(_)) {
                return;
            }
            None
        } else {
            match self.find_var(name, VarUse::CheckOnly) {
                Some((id, _)) => Some(id),
                None => return,
            }
        };
        let kind = if node.is_function { "function" } else { "variable" };
        self.redeclaration_warning(node.w, &node.name, kind, old);
    }

    /// Declares a global, like `TypeChecker:add_global`.
    fn add_global(
        &mut self,
        node: &DeclNode,
        name: &str,
        t: TypeId,
        attribute: Option<Attribute>,
        is_assigning: bool,
    ) -> Result<Option<VarId>, Error> {
        let is_const = attribute.is_some();
        if let Some((existing, scope)) = self.find_var(name, VarUse::Use) {
            let existing_attr = self.vars[existing.0].attribute;
            let existing_t = self.vars[existing.0].t;
            if scope > 0 {
                self.error(
                    node.w,
                    "cannot define a global when a local with the same name is in scope",
                    &[],
                );
            } else if is_assigning && let Some(a) = existing_attr {
                let msg = format!("cannot reassign to <{}> global: {name}", a.as_str());
                self.error(node.w, &msg, &[]);
            } else if let Some(a) = existing_attr.filter(|_| !is_const) {
                let msg = format!("global was previously declared as <{}>: {name}", a.as_str());
                self.error(node.w, &msg, &[]);
            } else if existing_attr.is_none() && is_const {
                let a = attribute.map_or("", Attribute::as_str);
                let msg = format!("global was previously declared as not <{a}>: {name}");
                self.error(node.w, &msg, &[]);
            } else if !self.same_type(existing_t, t)?.0 {
                let msg = format!(
                    "cannot redeclare global with a different type: previous type of {name} is %s"
                );
                self.error(node.w, &msg, &[existing_t]);
            }
            return Ok(None);
        }
        let attribute = is_const.then_some(Attribute::Const);
        self.vars.push(Variable::new(t, attribute, None));
        let id = VarId(self.vars.len() - 1);
        self.st[0].vars.insert(name.to_string(), id);
        Ok(Some(id))
    }

    /// `t` without the value of a string literal or the compat mark, like
    /// `drop_constant_value`.
    fn drop_constant_value(&mut self, t: TypeId) -> TypeId {
        let ty = &self.types[t];
        if matches!(&ty.kind, TypeKind::String { literal: Some(_) }) {
            let copy = self.types.copy(t);
            self.types[copy].kind = TypeKind::string();
            return copy;
        }
        if ty.needs_compat {
            let copy = self.types.copy(t);
            self.types[copy].needs_compat = false;
            return copy;
        }
        t
    }
}

/// Declaration site passed to [`Checker::add_var`].
#[derive(Debug, Clone)]
struct DeclNode {
    w: Where,
    name: String,
    is_function: bool,
}

impl DeclNode {
    fn var(w: Where, name: &str) -> Self { Self { w, name: name.to_string(), is_function: false } }
}

/// Type names that cannot be used for variables.
const SIMPLE_TYPES: [&str; 8] =
    ["nil", "any", "number", "string", "thread", "boolean", "integer", "self"];

/// `string.format(msg, ...)` for messages that only use `%s`.
fn lua_format(msg: &str, args: &[String]) -> String {
    let mut out = String::with_capacity(msg.len());
    let mut args = args.iter();
    let mut chars = msg.chars();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.push_str(args.next().map_or("nil", String::as_str)),
            Some('%') => out.push('%'),
            Some(other) => {
                out.push('%');
                out.push(other);
            },
            None => out.push('%'),
        }
    }
    out
}
