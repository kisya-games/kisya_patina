use std::sync::OnceLock;

use indexmap::IndexMap;

use super::{CheckOptions, Checker, Env, Variable};
use crate::{
    Error,
    types::{FileId, Special, TypeId, TypeKind, Types, Where},
};

/// Definitions core to the language, vendored from `tl.tl`.
const PRELUDE: &str = include_str!("../../vendor/teal/prelude.d.tl");

/// The Teal standard library, vendored from `tl.tl`.
const STDLIB: &str = include_str!("../../vendor/teal/stdlib.d.tl");

/// Globals of the standard library, checked once, like `tl.new_env`.
pub fn env() -> Result<&'static Env, Error> {
    static ENV: OnceLock<Result<Env, Error>> = OnceLock::new();
    ENV.get_or_init(load).as_ref().map_err(Clone::clone)
}

fn load() -> Result<Env, Error> {
    let mut c =
        Checker::new(Types::default(), Vec::new(), IndexMap::new(), "", &CheckOptions::default());
    for (filename, file, source) in
        [("@prelude", FileId::Prelude, PRELUDE), ("@stdlib", FileId::Stdlib, STDLIB)]
    {
        c.types.current_file = file;
        let (mut ast, _) = crate::parse_into(source, &mut c.types)?;
        c.filename = filename.to_string();
        c.st.truncate(1);
        c.st[0].pending_global_types.clear();
        c.check_file(&mut ast)?;
        if let Some((w, msg)) = c.errors.first() {
            return Err(Error::Unsupported {
                kind: format!("{filename} has type errors: {msg}"),
                line: w.y.max(0) as usize,
            });
        }
        c.warnings.clear();
        if filename == "@prelude" {
            c.std_metatable = c.global_typedecl_def("metatable");
        }
    }

    let math = c.global_typedecl_def("math");
    let table = c.global_typedecl_def("table");
    for (rec, field) in
        [(math, "maxinteger"), (math, "mininteger"), (table, "pack"), (table, "unpack")]
    {
        if let Some(t) = rec.and_then(|r| c.field(r, field)) {
            c.types[t].needs_compat = true;
        }
    }
    let string = c.global_typedecl_def("string");
    for (field, special) in [
        ("find", Special::StringFind),
        ("format", Special::StringFormat),
        ("gmatch", Special::StringGmatch),
        ("gsub", Special::StringGsub),
        ("match", Special::StringMatch),
        ("pack", Special::StringPack),
        ("unpack", Special::StringUnpack),
    ] {
        if let Some(t) = string.and_then(|s| c.field(s, field)) {
            c.set_special(t, special);
        }
    }
    for (name, special) in [
        ("assert", Special::Assert),
        ("ipairs", Special::Ipairs),
        ("pairs", Special::Pairs),
        ("pcall", Special::Pcall),
        ("xpcall", Special::Xpcall),
        ("rawget", Special::Rawget),
        ("require", Special::Require),
    ] {
        if let Some(&v) = c.st[0].vars.get(name) {
            let t = c.vars[v.0].t;
            c.set_special(t, special);
        }
    }
    let w = Where::new(1, 1);
    let string_t = c.types.add(w, TypeKind::string());
    let va = c.types.add(w, TypeKind::Tuple { tuple: vec![string_t], is_va: true });
    let any = c.types.add(w, TypeKind::Any);
    for (name, t) in [("...", va), ("@is_va", any)] {
        c.vars.push(Variable::new(t, None, None));
        let id = super::VarId(c.vars.len() - 1);
        c.st[0].vars.insert(name.to_string(), id);
    }
    for name in [
        "io",
        "math",
        "string",
        "table",
        "utf8",
        "coroutine",
        "os",
        "package",
        "debug",
        "load",
        "loadfile",
        "assert",
        "pairs",
        "ipairs",
        "pcall",
        "xpcall",
        "rawlen",
    ] {
        if let Some(&v) = c.st[0].vars.get(name) {
            c.vars[v.0].needs_compat = true;
        }
    }
    c.types.current_file = FileId::Main;
    let globals = c.st.swap_remove(0).vars;
    let std_modules = globals
        .iter()
        .map(|(k, v)| (k.clone(), c.vars[v.0].t))
        .filter(|(_, t)| matches!(c.types[*t].kind, TypeKind::Typedecl(_)))
        .collect();
    Ok(Env {
        types: c.types,
        vars: c.vars,
        globals,
        fresh_ctr: c.fresh_ctr,
        std_metatable: c.std_metatable,
        std_modules,
    })
}

impl Checker<'_> {
    /// Definition of the global type `name`.
    fn global_typedecl_def(&self, name: &str) -> Option<TypeId> {
        let &v = self.st[0].vars.get(name)?;
        match &self.types[self.vars[v.0].t].kind {
            TypeKind::Typedecl(decl) => Some(decl.def),
            _ => None,
        }
    }

    fn field(&self, rec: TypeId, name: &str) -> Option<TypeId> {
        self.types[rec].kind.record_like()?.fields.get(name).copied()
    }

    /// Marks a function for special checks, like `set_special_function`.
    fn set_special(&mut self, mut t: TypeId, special: Special) {
        if let TypeKind::Poly { types } = &self.types[t].kind {
            t = types[0];
        }
        if let TypeKind::Generic { t: inner, .. } = &self.types[t].kind {
            t = *inner;
        }
        if let TypeKind::Function(f) = &mut self.types[t].kind {
            f.special = Some(special);
        }
    }
}
