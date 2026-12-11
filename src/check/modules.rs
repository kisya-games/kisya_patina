use std::{env, fs, path::Path};

use super::{Checker, Scope};
use crate::{
    Error,
    types::{FileId, TypeId, TypeKind, Typedecl, Where},
};

/// Source of a module found by a [`ModuleResolver`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Module {
    /// File name, as shown in messages; a module is only type checked when
    /// it ends with `tl`, like `.tl` and `.d.tl` files.
    pub filename: String,
    /// Contents of the file.
    pub source: String,
}

/// Finds the modules of `require("name")`, like `tl.search_module`.
///
/// ```
/// use kisya_patina::{CheckOptions, Module, ModuleResolver, check_with};
///
/// struct InMemory;
///
/// impl ModuleResolver for InMemory {
///     fn find(&self, name: &str) -> Option<Module> {
///         (name == "point").then(|| Module {
///             filename: "point.tl".into(),
///             source: "local record Point\n   x: number\nend\nreturn Point".into(),
///         })
///     }
/// }
///
/// let source = "local Point = require(\"point\")\nlocal p: Point = { x = \"a\" }\nprint(p)";
/// let report = check_with(source, "main.tl", &CheckOptions::default(), &InMemory)?;
/// assert_eq!(report.errors[0].message, "in record field: x: got string \"a\", expected number");
/// # Ok::<(), kisya_patina::Error>(())
/// ```
pub trait ModuleResolver {
    /// File of the module `name`, a dotted name as given to `require`.
    fn find(&self, name: &str) -> Option<Module>;
}

/// [`ModuleResolver`] searching the file system like `tl`: the `;`
/// separated templates of `TL_PATH`, or else of the Lua 5.4 `package.path`,
/// trying `.d.tl`, `.tl` and `.lua` in turn.
///
/// ```
/// use kisya_patina::SearchPath;
///
/// let search = SearchPath::new("./?.lua").with_include_dir("lib");
/// assert_eq!(search.path(), "lib/?.lua;lib/?/init.lua;./?.lua");
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchPath {
    tl_path: Option<String>,
    package_path: String,
}

/// `package.path` of Lua 5.4 when no environment variable sets it.
const LUA_PATH_DEFAULT: &str = "/usr/local/share/lua/5.4/?.lua;/usr/local/share/lua/5.4/?/init.lua;\
                                /usr/local/lib/lua/5.4/?.lua;/usr/local/lib/lua/5.4/?/init.lua;\
                                ./?.lua;./?/init.lua";

impl Default for SearchPath {
    fn default() -> Self { Self::from_env() }
}

impl SearchPath {
    /// Search path from `TL_PATH`, `LUA_PATH_5_4` or `LUA_PATH`, like `tl`
    /// running on Lua 5.4.
    pub fn from_env() -> Self {
        let package_path = env::var("LUA_PATH_5_4")
            .or_else(|_| env::var("LUA_PATH"))
            .map(|p| p.replace(";;", &format!(";{LUA_PATH_DEFAULT};")))
            .unwrap_or_else(|_| LUA_PATH_DEFAULT.to_string());
        Self { tl_path: env::var("TL_PATH").ok(), package_path }
    }

    /// Search path made of the given templates, ignoring the environment.
    pub fn new(path: impl Into<String>) -> Self {
        Self { tl_path: None, package_path: path.into() }
    }

    /// Searches `dir` first, like the `-I` option of `tl`.
    pub fn with_include_dir(mut self, dir: impl AsRef<str>) -> Self {
        let mut dir = dir.as_ref().to_string();
        if dir.ends_with('/') {
            dir.pop();
        }
        self.package_path = format!("{dir}/?.lua;{dir}/?/init.lua;{}", self.package_path);
        self
    }

    /// Templates searched, `TL_PATH` taking precedence.
    pub fn path(&self) -> &str { self.tl_path.as_deref().unwrap_or(&self.package_path) }

    fn search(&self, name: &str, suffix: &str) -> Option<Module> {
        let slash_name = name.replace('.', "/");
        for entry in self.path().split(';').filter(|e| !e.is_empty()) {
            let filename = entry.replace('?', &slash_name);
            let filename = match filename.strip_suffix(".lua") {
                Some(base) => format!("{base}{suffix}"),
                None => filename,
            };
            if let Ok(bytes) = fs::read(Path::new(&filename)) {
                let source = String::from_utf8_lossy(&bytes);
                let source = source.strip_prefix('\u{feff}').unwrap_or(&source).to_string();
                return Some(Module { filename, source });
            }
        }
        None
    }
}

impl ModuleResolver for SearchPath {
    fn find(&self, name: &str) -> Option<Module> {
        [".d.tl", ".tl", ".lua"].into_iter().find_map(|suffix| self.search(name, suffix))
    }
}

impl Checker<'_> {
    /// Type of the module `name` and the file it was found in, `None` as
    /// type when it has no type information, like `require_module`.
    pub fn require_module(
        &mut self,
        w: Where,
        name: &str,
    ) -> Result<(Option<TypeId>, Option<String>), Error> {
        if let Some(&t) = self.modules.get(name) {
            return Ok((Some(t), self.module_filenames.get(name).cloned()));
        }
        let Some(module) = self.resolver.and_then(|r| r.find(name)) else {
            return Ok((None, None));
        };
        if !module.filename.ends_with("tl") {
            return Ok((None, Some(module.filename)));
        }
        self.module_filenames.insert(name.to_string(), module.filename.clone());
        let circular = self.types.add(w, TypeKind::CircularRequire);
        let decl = self.types.add(
            w,
            TypeKind::Typedecl(Typedecl {
                def: circular,
                closed: false,
                is_alias: false,
                is_nested_alias: false,
            }),
        );
        self.modules.insert(name.to_string(), decl);
        let t = self.check_source(&module.filename, &module.source)?;
        self.modules.insert(name.to_string(), t);
        Ok((Some(t), Some(module.filename)))
    }

    /// Checks a file in the environment of the check, recording its report,
    /// and returns the type of its module, like `tl.check_string`.
    pub fn check_source(&mut self, filename: &str, source: &str) -> Result<TypeId, Error> {
        self.types.files.push(filename.to_string());
        let file = FileId::Module(u16::try_from(self.types.files.len() - 1).unwrap_or(u16::MAX));
        let saved_file = std::mem::replace(&mut self.types.current_file, file);
        let mut ast = match crate::parse_into(source, &mut self.types) {
            Ok((ast, _)) => ast,
            Err(Error::Syntax { line, column }) => {
                let t = self.types.add(Where::new(1, 1), TypeKind::Boolean);
                self.types.current_file = saved_file;
                let message = "syntax error".to_string();
                let diag = super::Diagnostic {
                    line: line as i64,
                    column: column as i64,
                    message,
                    tag: None,
                };
                self.loaded.push(super::CheckReport {
                    filename: filename.to_string(),
                    syntax_errors: vec![diag],
                    errors: Vec::new(),
                    warnings: Vec::new(),
                });
                return Ok(t);
            },
            Err(e) => {
                self.types.current_file = saved_file;
                return Err(e);
            },
        };
        let globals = std::mem::take(&mut self.st[0].vars);
        let saved_st =
            std::mem::replace(&mut self.st, vec![Scope { vars: globals, ..Scope::default() }]);
        let saved_errors = std::mem::take(&mut self.errors);
        let saved_warnings = std::mem::take(&mut self.warnings);
        let saved_filename = std::mem::replace(&mut self.filename, filename.to_string());
        let saved_module_type = self.module_type.take();
        let saved_elided = std::mem::take(&mut self.elided);
        let result = self.check_file(&mut ast);
        let module_type = match self.module_type.take() {
            Some(t) => t,
            None => self.types.add(ast.w(), TypeKind::Boolean),
        };
        if result.is_ok() {
            let errors = std::mem::take(&mut self.errors)
                .into_iter()
                .map(|(w, message)| super::Diagnostic {
                    line: w.y,
                    column: w.x,
                    message,
                    tag: None,
                })
                .collect();
            let warnings = std::mem::take(&mut self.warnings);
            self.loaded.push(super::CheckReport {
                filename: filename.to_string(),
                syntax_errors: Vec::new(),
                errors,
                warnings,
            });
        }
        let globals = std::mem::take(&mut self.st[0].vars);
        self.st = saved_st;
        self.st[0].vars = globals;
        self.errors = saved_errors;
        self.warnings = saved_warnings;
        self.filename = saved_filename;
        self.module_type = saved_module_type;
        self.elided = saved_elided;
        self.types.current_file = saved_file;
        result?;
        Ok(module_type)
    }
}
