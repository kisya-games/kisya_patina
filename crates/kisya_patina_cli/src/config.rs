use std::{collections::BTreeMap, fs, path::PathBuf};

use clap::ValueEnum;
use kisya_patina::Target;

/// Warning kinds `tl` knows, sorted.
pub const WARNING_KINDS: [&str; 7] =
    ["branch", "debug", "hint", "redeclaration", "unknown", "unread", "unused"];

/// Values of `feat_arity`.
pub const FEAT_ARITY: [&str; 2] = ["off", "on"];

/// Values of `gen_compat`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Compat {
    /// `off`
    Off,
    /// `optional`, the default of `tl`
    Optional,
    /// `required`
    Required,
}

/// Contents of `tlconfig.lua`, with the defaults of `tl` filled in.
#[derive(Debug, Default)]
pub struct Config {
    /// `include_dir`
    pub include_dir: Vec<String>,
    /// `global_env_def`
    pub global_env_def: Option<String>,
    /// `quiet`
    pub quiet: bool,
    /// `feat_arity`
    pub feat_arity: Option<String>,
    /// `gen_compat`, or `off` when `skip_compat53` is set
    pub gen_compat: Option<Compat>,
    /// `gen_target`
    pub gen_target: Option<Target>,
    /// `disable_warnings`
    pub disable_warnings: Vec<String>,
    /// `warning_error`
    pub warning_error: Vec<String>,
}

/// Lua value of a `tlconfig.lua` entry, as far as validation cares.
#[derive(Debug)]
enum Value {
    Bool(bool),
    Str(String),
    /// Array part of a table, as `ipairs` sees it.
    Table(Vec<Value>),
    /// Any other value, by its Lua `type()`.
    Other(&'static str),
}

impl Value {
    fn type_name(&self) -> &'static str {
        match self {
            Value::Bool(_) => "boolean",
            Value::Str(_) => "string",
            Value::Table(_) => "table",
            Value::Other(name) => name,
        }
    }
}

/// Error loading `tlconfig.lua`, printed after `Error loading tlconfig.lua:`.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct ConfigError(String);

impl From<mlua::Error> for ConfigError {
    fn from(err: mlua::Error) -> Self { ConfigError(err.to_string()) }
}

/// Runs a config the way `tl` does, returning `ok, config_or_error`.
const RUN_CONFIG: &str = r#"
local text = ...
local conf, err = load(text)
if not conf then
   return false, err
end
local ok, user_config = pcall(conf)
if not ok then
   return false, tostring(user_config)
end
return true, user_config
"#;

/// Loads `tlconfig.lua` from the current directory or one of its parents.
///
/// Returns the config and the warnings `tl` prints about it.
pub fn load() -> Result<(Config, Vec<String>), ConfigError> {
    let Some(text) = find().and_then(|path| fs::read(path).ok()) else {
        return Ok((Config::default(), Vec::new()));
    };
    validate(evaluate(&text)?)
}

fn find() -> Option<PathBuf> {
    let mut path = PathBuf::from("tlconfig.lua");
    for _ in 0..20 {
        if path.is_file() {
            return Some(path);
        }
        path = PathBuf::from("..").join(path);
    }
    None
}

fn evaluate(text: &[u8]) -> Result<Vec<(String, Value)>, ConfigError> {
    let lua = mlua::Lua::new();
    let run = lua.load(RUN_CONFIG).set_name("=patina").into_function()?;
    let (ok, result): (bool, mlua::Value) = run.call(lua.create_string(text)?)?;
    if !ok {
        let msg = result.as_string().map(|s| s.to_string_lossy()).unwrap_or_default();
        return Err(ConfigError(msg));
    }
    let mut entries = Vec::new();
    if let mlua::Value::Table(table) = result {
        for pair in table.pairs::<mlua::Value, mlua::Value>() {
            let (key, value) = pair?;
            if let mlua::Value::String(key) = key {
                entries.push((key.to_string_lossy(), convert(value)?));
            }
        }
    }
    Ok(entries)
}

fn convert(value: mlua::Value) -> mlua::Result<Value> {
    Ok(match value {
        mlua::Value::Boolean(b) => Value::Bool(b),
        mlua::Value::String(s) => Value::Str(s.to_string_lossy()),
        mlua::Value::Table(table) => Value::Table(
            table
                .sequence_values::<mlua::Value>()
                .map(|v| convert(v?))
                .collect::<Result<_, _>>()?,
        ),
        mlua::Value::Integer(_) | mlua::Value::Number(_) => Value::Other("number"),
        mlua::Value::LightUserData(_) => Value::Other("userdata"),
        other => Value::Other(other.type_name()),
    })
}

fn validate(entries: Vec<(String, Value)>) -> Result<(Config, Vec<String>), ConfigError> {
    let mut errs = Vec::new();
    let mut config = Config::default();
    let mut skip_compat53 = false;

    let entries: BTreeMap<_, _> = entries.into_iter().collect();
    for (key, value) in entries {
        let mut fail = |msg: String| errs.push(format!("* in key \"{key}\": {msg}"));
        let type_name = value.type_name();
        let expect = |want: &str| format!("expected a {want}, got {type_name}");
        match (key.as_str(), value) {
            ("preload_modules", _) => fail(
                "this key is no longer supported. To load a definition globally into the \
                 environment, use global_env_def."
                    .to_string(),
            ),
            ("include_dir", value) => config.include_dir = string_list(value, &mut fail),
            ("disable_warnings", value) => config.disable_warnings = string_list(value, &mut fail),
            ("warning_error", value) => config.warning_error = string_list(value, &mut fail),
            ("global_env_def", Value::Str(s)) => config.global_env_def = Some(s),
            ("global_env_def", _) => fail(expect("string")),
            ("quiet", Value::Bool(b)) => config.quiet = b,
            ("skip_compat53", Value::Bool(b)) => skip_compat53 = b,
            ("quiet" | "skip_compat53", _) => fail(expect("boolean")),
            ("feat_arity", value) => {
                let parse = |s: &str| FEAT_ARITY.contains(&s).then(|| s.to_string());
                config.feat_arity = choice(value, &FEAT_ARITY.join(", "), parse, &mut fail);
            },
            ("gen_compat", value) => {
                let names: Vec<_> = Compat::value_variants()
                    .iter()
                    .filter_map(|c| Some(c.to_possible_value()?.get_name().to_string()))
                    .collect();
                let parse = |s: &str| Compat::from_str(s, false).ok();
                config.gen_compat = choice(value, &names.join(", "), parse, &mut fail);
            },
            ("gen_target", value) => {
                let names = Target::ALL.map(Target::as_str).join(", ");
                config.gen_target = choice(value, &names, |s| s.parse().ok(), &mut fail);
            },
            _ => {},
        }
    }

    if skip_compat53 {
        config.gen_compat = Some(Compat::Off);
    }
    let mut warnings = Vec::new();
    for (key, list) in
        [("disable_warnings", &config.disable_warnings), ("warning_error", &config.warning_error)]
    {
        let unknown: Vec<_> = list
            .iter()
            .filter(|w| !WARNING_KINDS.contains(&w.as_str()))
            .map(|w| format!("\"{w}\""))
            .collect();
        if !unknown.is_empty() {
            let plural = if unknown.len() > 1 { "s" } else { "" };
            warnings.push(format!(
                "* in key \"{key}\": Unknown warning{plural} in config: {}",
                unknown.join(", ")
            ));
        }
    }

    if errs.is_empty() { Ok((config, warnings)) } else { Err(ConfigError(errs.join("\n"))) }
}

/// A `{string}` entry; reports every element of another type.
fn string_list(value: Value, fail: &mut impl FnMut(String)) -> Vec<String> {
    let Value::Table(items) = value else {
        fail(format!("expected a {{string}}, got {}", value.type_name()));
        return Vec::new();
    };
    let mut list = Vec::new();
    for (i, item) in items.into_iter().enumerate() {
        match item {
            Value::Str(s) => list.push(s),
            other => fail(format!(
                "expected a {{string}}, got {} in position {}",
                other.type_name(),
                i + 1
            )),
        }
    }
    list
}

/// A string entry restricted to `choices`, listed for the error message.
fn choice<T>(
    value: Value,
    choices: &str,
    parse: impl Fn(&str) -> Option<T>,
    fail: &mut impl FnMut(String),
) -> Option<T> {
    let parsed = match &value {
        Value::Str(s) => parse(s),
        _ => None,
    };
    if parsed.is_none() {
        fail(format!("expected one of: {choices}"));
    }
    parsed
}
