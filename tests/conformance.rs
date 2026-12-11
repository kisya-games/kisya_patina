//! Differential test against the reference `tl` compiler.
//!
//! The pinned `tl` release is fetched by `just fetch-teal`. Every long string
//! of its test suite, `tl.tl` itself and the files of `PATINA_EXTRA_CORPUS`
//! are compiled by both `tl.lua` and this crate, and the outputs compared.

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::ExitCode,
};

use full_moon::{
    tokenizer::{StringLiteralQuoteType, Token, TokenType},
    visitors::Visitor,
};
use kisya_patina::{
    CheckOptions, CheckReport, Error, GenCompat, GenOptions, SearchPath, Session, TEAL_VERSION,
    Target, compile, parse,
};
use libtest_mimic::{Arguments, Failed, Trial};
use mlua::{Function, Lua, Table};
use similar::TextDiff;

struct Case {
    name: String,
    source: String,
    target: Target,
    /// Whether `patina` must also reject the case when `tl` does.
    strict: bool,
}

impl Case {
    fn new(name: impl Into<String>, source: impl Into<String>, target: Target) -> Self {
        Self { name: name.into(), source: source.into(), target, strict: false }
    }

    fn strict(mut self) -> Self {
        self.strict = true;
        self
    }
}

fn main() -> ExitCode {
    let args = Arguments::from_args();
    let Some(teal_dir) = teal_dir() else {
        return ExitCode::SUCCESS;
    };

    let lua = Lua::new();
    let tl = Oracle::load(&lua, &teal_dir);
    let package: Table = lua.globals().get("package").expect("package exists");
    let modules = write_modules();
    let path = format!(
        "{}/?.lua;{}",
        modules.display(),
        package.get::<String>("path").expect("package.path is a string")
    );
    package.set("path", path.as_str()).expect("package.path is settable");
    let search = SearchPath::new(path);

    let cases = corpus(&teal_dir);
    let ast_trials: Vec<Trial> = cases
        .iter()
        .filter(|case| case.target == Target::Lua54)
        .filter_map(|case| {
            let name = format!("ast/{}", case.name);
            if args.is_filtered_out(&Trial::test(name.clone(), || Ok(()))) {
                return None;
            }
            let expected = tl.dump(&case.source)?;
            let source = case.source.clone();
            Some(Trial::test(name, move || check_ast(&source, expected?)))
        })
        .collect();
    let check_trials: Vec<Trial> = cases
        .iter()
        .filter(|case| case.target == Target::Lua54)
        .filter_map(|case| {
            let name = format!("check/{}", case.name);
            if args.is_filtered_out(&Trial::test(name.clone(), || Ok(()))) {
                return None;
            }
            let expected = tl.check(&case.source)?;
            Some(check_trial(name, &case.source, expected, &search))
        })
        .chain(std::iter::once(vendored_stdlib_trial(&teal_dir)))
        .chain(cases.iter().filter_map(|case| {
            let name = format!("gen/{}", case.name);
            if args.is_filtered_out(&Trial::test(name.clone(), || Ok(()))) {
                return None;
            }
            let expected = tl.tl_gen(&case.source, case.target)?;
            Some(gen_trial(name, &case.source, case.target, expected, &search))
        }))
        .collect();
    let trials = cases
        .into_iter()
        .filter(|case| !args.is_filtered_out(&Trial::test(case.name.clone(), || Ok(()))))
        .map(|case| match tl.generate(&case.source, case.target) {
            Some(expected) => {
                Trial::test(case.name, move || check(&case.source, case.target, &expected))
            },
            None => Trial::test(format!("{} (rejected by tl)", case.name), move || {
                check_rejected(&case.source, case.target)
            })
            .with_ignored_flag(!case.strict),
        })
        .chain(ast_trials)
        .chain(check_trials)
        .collect();
    libtest_mimic::run(&args, trials).exit_code()
}

fn teal_dir() -> Option<PathBuf> {
    let dir = env::var_os("PATINA_TEAL_DIR").map(PathBuf::from).unwrap_or_else(|| {
        Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("target/teal/tl-{TEAL_VERSION}"))
    });
    if dir.join("tl.lua").is_file() {
        return Some(dir);
    }
    let hint = format!("tl {TEAL_VERSION} not found in {}, run `just fetch-teal`", dir.display());
    assert!(env::var_os("PATINA_REQUIRE_TEAL").is_none(), "{hint}");
    eprintln!("skipping conformance: {hint}");
    None
}

fn check_rejected(source: &str, target: Target) -> Result<(), Failed> {
    match compile(source, &GenOptions { target, ..GenOptions::default() }) {
        Ok(actual) => Err(format!("tl rejects this, patina accepts it as:\n{actual}").into()),
        Err(_) => Ok(()),
    }
}

fn check_ast(source: &str, expected: String) -> Result<(), Failed> {
    let actual = parse(source).map_err(|err| format!("patina rejects it: {err:?}"))?.dump();
    if actual == expected {
        return Ok(());
    }
    let diff = TextDiff::from_lines(&expected, &actual);
    Err(format!("tree differs from tl (-tl +patina):\n{}", diff.unified_diff().context_radius(4))
        .into())
}

fn check(source: &str, target: Target, expected: &str) -> Result<(), Failed> {
    let options = GenOptions { target, ..GenOptions::default() };
    let actual = compile(source, &options).map_err(|err| {
        let (y, x) = err.position();
        let line = source.lines().nth(y.saturating_sub(1)).unwrap_or_default();
        format!("{y}:{x}: {err}\n  > {}", line.trim())
    })?;
    if actual == expected {
        return Ok(());
    }
    let diff = TextDiff::from_lines(expected, &actual);
    Err(format!("output differs from tl (-tl +patina):\n{}", diff.unified_diff().context_radius(2))
        .into())
}

/// The reference compiler, `tl.lua` of the pinned release.
struct Oracle {
    parse: Function,
    pretty_print_ast: Function,
    dump: Function,
    check: Function,
    tl_gen: Function,
}

impl Oracle {
    fn load(lua: &Lua, teal_dir: &Path) -> Self {
        let source = fs::read_to_string(teal_dir.join("tl.lua")).expect("tl.lua is readable");
        let tl: Table = lua.load(source).set_name("@tl.lua").call(()).expect("tl.lua loads");
        Self {
            parse: tl.get("parse").expect("tl.parse exists"),
            pretty_print_ast: tl.get("pretty_print_ast").expect("tl.pretty_print_ast exists"),
            dump: lua
                .load(include_str!("dump.lua"))
                .set_name("@dump.lua")
                .call(())
                .expect("dump.lua loads"),
            check: lua
                .load(include_str!("check.lua"))
                .set_name("@check.lua")
                .call(tl.clone())
                .expect("check.lua loads"),
            tl_gen: lua
                .load(include_str!("gen.lua"))
                .set_name("@gen.lua")
                .call(tl)
                .expect("gen.lua loads"),
        }
    }

    /// What `tl gen` writes for `target`, or `None` if `tl` does not parse
    /// the source.
    fn tl_gen(&self, source: &str, target: Target) -> Option<Result<String, Failed>> {
        let compat = if target == Target::Lua54 { "off" } else { "optional" };
        match self.tl_gen.call::<Option<String>>((source, target.as_str(), compat)) {
            Ok(code) => code.map(Ok),
            Err(_) => None,
        }
    }

    /// Type errors and warnings of `tl.check`, or `None` if `tl` does not
    /// parse the source.
    fn check(&self, source: &str) -> Option<Result<String, Failed>> {
        match self.check.call::<Option<String>>(source) {
            Ok(text) => text.map(Ok),
            Err(err) => Some(Err(format!("check.lua failed: {err}").into())),
        }
    }

    /// Text form of `tl.parse(source)`, or `None` if `tl` rejects the source.
    fn dump(&self, source: &str) -> Option<Result<String, Failed>> {
        let (ast, errs): (mlua::Value, Table) = self.parse.call((source, "corpus.tl")).ok()?;
        if errs.raw_len() > 0 {
            return None;
        }
        Some(self.dump.call(ast).map_err(|err| format!("dump.lua failed: {err}").into()))
    }

    /// `tl.pretty_print_ast(tl.parse(source), target)`, or `None` if `tl`
    /// rejects the source.
    fn generate(&self, source: &str, target: Target) -> Option<String> {
        let (ast, errs): (mlua::Value, Table) = self.parse.call((source, "corpus.tl")).ok()?;
        if errs.raw_len() > 0 {
            return None;
        }
        let (code, _err): (Option<String>, Option<String>) =
            self.pretty_print_ast.call((ast, target.as_str())).ok()?;
        code
    }
}

fn corpus(teal_dir: &Path) -> Vec<Case> {
    let spec_dir = teal_dir.join("spec");
    let mut cases = Vec::new();
    let mut files = Vec::new();
    collect_files(&spec_dir, "lua", &mut files);
    for path in files {
        let rel = path.strip_prefix(&spec_dir).expect("spec file is under spec/");
        let rel = rel.to_string_lossy().replace('\\', "/");
        let name =
            rel.strip_suffix("_spec.lua").or_else(|| rel.strip_suffix(".lua")).unwrap_or(&rel);
        let text = fs::read_to_string(&path).expect("spec file is readable");
        for (i, source) in long_strings(&text).into_iter().enumerate() {
            let name = format!("spec/{name}#{}", i + 1);
            cases.push(Case::new(format!("{name}@5.1"), source.clone(), Target::Lua51));
            cases.push(Case::new(name, source, Target::Lua54));
        }
    }

    let tl_tl = fs::read_to_string(teal_dir.join("tl.tl")).expect("tl.tl is readable");
    cases.push(Case::new("tl.tl", tl_tl, Target::Lua54));
    cases.extend(synthetic());

    if let Some(extra) = env::var_os("PATINA_EXTRA_CORPUS") {
        let extra = PathBuf::from(extra);
        let mut files = Vec::new();
        collect_files(&extra, "tl", &mut files);
        for path in files {
            let source = fs::read_to_string(&path).expect("corpus file is readable");
            cases.push(Case::new(format!("extra/{}", path.display()), source, Target::Lua54));
        }
    }
    cases
}

/// Programs that stress what the test suite of `tl` does not: deep nesting and
/// escapes that only matter for Lua 5.1.
/// Modules the `synthetic/require_*` cases require, written under `target`
/// and searched first by both compilers.
const MODULES: [(&str, &str); 6] = [
    ("point.tl", "local record Point\n   x: number\nend\nreturn Point\n"),
    (
        "shapes.tl",
        "local record shapes\n   record Circle\n      r: number\n   end\n   type Alias = Circle\nend\nreturn shapes\n",
    ),
    ("plain.lua", "return {}\n"),
    ("cycle_a.tl", "local b = require(\"cycle_b\")\nreturn { b = b }\n"),
    ("cycle_b.tl", "local a = require(\"cycle_a\")\nreturn { a = a }\n"),
    ("broken.tl", "local x: integer = \"no\"\nglobal shared_value: string = \"s\"\nreturn x\n"),
];

fn write_modules() -> PathBuf {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/patina-modules");
    fs::create_dir_all(&dir).expect("module directory is writable");
    for (name, source) in MODULES {
        fs::write(dir.join(name), source).expect("module file is writable");
    }
    dir
}

fn synthetic() -> Vec<Case> {
    let chain = |op: &str, n: usize| vec!["1"; n].join(op);
    let deep = [
        ("concat", format!("local x = {}", vec!["\"a\""; 5000].join(" .. "))),
        ("add", format!("local x = {}", chain(" + ", 5000))),
        ("pow", format!("local x = {}", chain(" ^ ", 5000))),
        ("parens", format!("local x = {}1{}", "(".repeat(2000), ")".repeat(2000))),
        ("not", format!("local x = {}true", "not ".repeat(2000))),
        ("tables", format!("local x = {}{}", "{".repeat(2000), "}".repeat(2000))),
        ("calls", format!("local x = f{}", "(1)".repeat(2000))),
        ("index", format!("local x = a{}", ".b".repeat(2000))),
        ("blocks", format!("{}local x = 1\n{}", "do\n".repeat(1000), "end\n".repeat(1000))),
        (
            "functions",
            format!("{}return 1\n{}", "return function()\n".repeat(1000), "end\n".repeat(1000)),
        ),
    ];
    let mut cases: Vec<_> = deep
        .into_iter()
        .map(|(name, source)| Case::new(format!("synthetic/deep_{name}"), source, Target::Lua54))
        .collect();
    let escapes = [
        r#"local a = "\u{0}\u{7F}\u{80}\u{7FF}\u{800}\u{FFFF}\u{10000}\u{10FFFF}""#,
        r#"local b = "\u{D800}\u{DFFF}\u{110000}\u{3FFFFFF}\u{4000000}\u{7FFFFFFF}""#,
        r#"local c = "\x00\xff\xAB""#,
        "local d = \"a\\z \t\x0b\x0c  b\"",
        "local e = \"a\\z\n   b\\\nc\\\r\nd\"",
    ];
    cases.push(Case::new("synthetic/escapes@5.1", escapes.join("\n"), Target::Lua51));

    let before_paren = [
        ("name", "x = a"),
        ("number", "x = 1"),
        ("string", "x = \"s\""),
        ("table", "x = {}"),
        ("function", "x = function() end"),
        ("call", "f()"),
        ("method", "o:m()"),
        ("string_call", "f \"s\""),
        ("index", "x = a.b"),
        ("bracket", "x = a[1]"),
        ("paren", "x = (a)"),
        ("binary", "x = a + b"),
        ("unary", "x = -a"),
        ("cast", "x = a as T"),
        ("is", "x = a is T"),
        ("comment", "x = a -- c"),
        ("block_comment", "x = a --[[ c ]]"),
        ("do", "do end"),
        ("attribute", "local a <const> = b"),
        ("typed", "local a: T"),
        ("goto", "::l:: goto l"),
        ("repeat", "repeat until a"),
        ("return", "do return a end"),
        ("type_require", "local type T = require(\"t\")"),
        ("local_function", "local function g() end"),
        ("varargs", "local function f(...) x = ...\n(g)() end"),
        ("same_line", "x = a (f)()"),
    ];
    let empty = [
        ("alone", ";"),
        ("double", "local a = 1;;"),
        ("leading", ";;x = 1"),
        ("block", "do ; end"),
    ];
    cases.extend(empty.into_iter().map(|(name, source)| {
        Case::new(format!("synthetic/empty_statement_{name}"), source, Target::Lua54)
    }));
    cases.extend(before_paren.into_iter().map(|(name, stmt)| {
        let source = format!("{stmt}\n(f)()\n");
        Case::new(format!("synthetic/newline_paren_after_{name}"), source, Target::Lua54)
    }));
    let regressions = [
        ("paren_type", "local type A = (R)\nlocal type B = (M.R)\nlocal type C = ((R))"),
        (
            "paren_longstring_key",
            "local x = a[([[x]])]\nlocal y = a[(([[x]]))]\nlocal z = a[([[x]]):upper()]",
        ),
        ("comment_then_paren", "x = a\n--[[c]] (f)()"),
        ("multiline_comment_then_paren", "x = a --[[\n]] (f)()"),
        ("comments_then_paren", "x = a -- c\n-- d\n(f)()"),
        ("call_comment_then_paren", "f()\n--c\n(g)()"),
        ("same_line_comment_paren", "x = a --[[c]] (f)()"),
        ("table_newline_paren", "local x = {a\n(b)}\nlocal y = {a --c\n(b), c}"),
        ("decimal_escapes", "local s = \"\\255\\0\\00\\000\\1a\""),
        ("return_semicolon", "do return end\nreturn;"),
        ("return_semicolon_in_block", "do return; end"),
        ("return_double_semicolon", "return;;"),
        ("return_after_return", "return 1\nx = 2"),
        ("statement_after_return", "local function f() return; print(1) end"),
        ("paren_after_return", "return a\n(f)()"),
        ("decimal_escape_too_large", "local s = \"\\300\""),
        ("newline_paren_in_declaration", "local a = f\n(g)"),
    ];
    let requires = [
        ("record", "local Point = require(\"point\")\nlocal p: Point = { x = \"a\" }\nprint(p)"),
        ("type", "local type Point = require(\"point\")\nlocal p: Point = { x = 1 }\nprint(p.y)"),
        (
            "nested_type",
            "local type Circle = require(\"shapes\").Circle\nlocal c: Circle = { r = true }\nprint(c)",
        ),
        ("nested_missing", "local type Square = require(\"shapes\").Square\nprint(1)"),
        ("lua_module", "local p = require(\"plain\")\nprint(p)"),
        ("not_found", "local m = require(\"no.such.module\")\nprint(m)"),
        ("cycle", "local a = require(\"cycle_a\")\nprint(a)"),
        (
            "module_errors",
            "local x = require(\"broken\")\nlocal s: integer = shared_value\nprint(x, s)",
        ),
        (
            "twice",
            "local a = require(\"point\")\nlocal b = require(\"point\")\nlocal p: a = {}\nlocal q: b = p\nprint(q)",
        ),
    ];
    cases.extend(requires.into_iter().map(|(name, source)| {
        Case::new(format!("synthetic/require_{name}"), source, Target::Lua54)
    }));
    cases.extend(regressions.into_iter().map(|(name, source)| {
        Case::new(format!("synthetic/{name}"), source, Target::Lua54).strict()
    }));
    cases
}

/// Contents of the `[[...]]` strings of a Lua file, as Lua would read them.
fn long_strings(lua: &str) -> Vec<String> {
    #[derive(Default)]
    struct Collect(Vec<String>);

    impl Visitor for Collect {
        fn visit_string_literal(&mut self, token: &Token) {
            if let TokenType::StringLiteral {
                literal,
                quote_type: StringLiteralQuoteType::Brackets,
                ..
            } = token.token_type()
            {
                let text = literal.as_str();
                let text = text.strip_prefix("\r\n").or_else(|| text.strip_prefix('\n'));
                self.0.push(text.unwrap_or(literal.as_str()).to_string());
            }
        }
    }

    let ast = full_moon::parse(lua).expect("spec file parses as Lua");
    let mut collect = Collect::default();
    collect.visit_ast(&ast);
    collect.0
}

fn collect_files(dir: &Path, ext: &str, files: &mut Vec<PathBuf>) {
    let mut entries: Vec<_> = fs::read_dir(dir).into_iter().flatten().flatten().collect();
    entries.sort_by_key(|e| e.path());
    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            collect_files(&path, ext, files);
        } else if path.extension().is_some_and(|e| e == ext) {
            files.push(path);
        }
    }
}

/// Trial comparing the diagnostics of `check` with the ones of `tl.check`,
/// ignored when the checker does not handle the program yet.
fn check_trial(
    name: String,
    source: &str,
    expected: Result<String, Failed>,
    search: &SearchPath,
) -> Trial {
    let reports =
        Session::new(&CheckOptions::default(), search).and_then(|mut s| s.check(source, "foo.tl"));
    match reports {
        Err(Error::Unsupported { kind, .. }) => {
            Trial::test(format!("{name} ({kind})"), || Ok(())).with_ignored_flag(true)
        },
        result => Trial::test(name, move || {
            let expected = expected?;
            let actual = match result {
                Ok(reports) => reports
                    .iter()
                    .map(check_text)
                    .filter(|t| !t.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n"),
                Err(err) => return Err(format!("patina fails: {err:?}").into()),
            };
            if actual == expected {
                return Ok(());
            }
            let diff = TextDiff::from_lines(&expected, &actual);
            Err(format!(
                "diagnostics differ from tl (-tl +patina):\n{}",
                diff.unified_diff().context_radius(3)
            )
            .into())
        }),
    }
}

/// Diagnostics in the format of `tests/check.lua`.
fn check_text(report: &CheckReport) -> String {
    let name = &report.filename;
    if !report.syntax_errors.is_empty() {
        return format!("{name}: syntax error");
    }
    let errors =
        report.errors.iter().map(|e| format!("{name}:{}:{}: {}", e.line, e.column, e.message));
    let warnings = report.warnings.iter().map(|w| {
        format!("{name}:{}:{}: [{}] {}", w.line, w.column, w.tag.unwrap_or_default(), w.message)
    });
    errors.chain(warnings).collect::<Vec<_>>().join("\n")
}

/// Trial checking that `vendor/teal` holds the prelude and standard library
/// of the pinned `tl.tl`.
fn vendored_stdlib_trial(teal_dir: &Path) -> Trial {
    let tl_tl = fs::read_to_string(teal_dir.join("tl.tl")).expect("tl.tl is readable");
    Trial::test("vendor/teal is up to date", move || {
        let vendor = Path::new(env!("CARGO_MANIFEST_DIR")).join("vendor/teal");
        for name in ["prelude", "stdlib"] {
            let open = format!("local {name} = [=====[\n");
            let start = tl_tl.find(&open).ok_or("no definition in tl.tl")? + open.len();
            let len = tl_tl[start..].find("]=====]").ok_or("unterminated definition")?;
            let file = vendor.join(format!("{name}.d.tl"));
            let vendored = fs::read_to_string(&file).map_err(|e| e.to_string())?;
            if vendored != tl_tl[start..start + len] {
                return Err(format!("{} is out of date, run `just stdlib`", file.display()).into());
            }
        }
        Ok(())
    })
}

/// Trial comparing what `patina gen` writes with what `tl gen` does, ignored
/// when the checker does not handle the program yet.
fn gen_trial(
    name: String,
    source: &str,
    target: Target,
    expected: Result<String, Failed>,
    search: &SearchPath,
) -> Trial {
    let compat = if target == Target::Lua54 { GenCompat::Off } else { GenCompat::Optional };
    let options = CheckOptions { target, gen_compat: compat, ..CheckOptions::default() };
    let result = Session::new(&options, search).and_then(|mut s| {
        s.check(source, "foo.tl")?;
        s.generate("foo.tl", &GenOptions { target, keep_hashbang: false })
    });
    match result {
        Err(Error::Unsupported { kind, .. }) => {
            Trial::test(format!("{name} ({kind})"), || Ok(())).with_ignored_flag(true)
        },
        result => Trial::test(name, move || {
            let expected = expected?;
            let actual = result.map_err(|err| format!("patina fails: {err:?}"))?;
            if actual == expected {
                return Ok(());
            }
            let diff = TextDiff::from_lines(&expected, &actual);
            Err(format!(
                "output differs from tl gen (-tl +patina):\n{}",
                diff.unified_diff().context_radius(3)
            )
            .into())
        }),
    }
}
