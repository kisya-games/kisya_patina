//! `patina`: drop-in replacement for the `tl` command line.

mod check;
mod config;
mod doc;

use std::{
    fs,
    io::{self, Read, Write},
    process::ExitCode,
};

use clap::{
    CommandFactory, Parser, Subcommand,
    builder::{PossibleValuesParser, TypedValueParser},
};
use config::{Compat, Config, FEAT_ARITY, WARNING_KINDS};
use kisya_patina::{TEAL_VERSION, Target};

/// A minimalistic typed dialect of Lua.
#[derive(Debug, Parser)]
#[command(name = "patina", disable_version_flag = true)]
struct Cli {
    /// Predefined types from a custom global environment.
    #[arg(long, global = true, value_name = "dtlfilename")]
    global_env_def: Vec<String>,
    /// Prepend this directory to the module search path.
    #[arg(short = 'I', long, global = true, value_name = "directory")]
    include_dir: Vec<String>,
    /// Disable the given kind of warning.
    #[arg(long, global = true, value_name = "warning", value_parser = WARNING_KINDS)]
    wdisable: Vec<String>,
    /// Promote the given kind of warning to an error. Use '--werror all' to
    /// promote all warnings to errors
    #[arg(long, global = true, value_name = "warning", value_parser = werror_choices())]
    werror: Vec<String>,
    /// Define minimum arities for functions based on optional argument
    /// annotations.
    #[arg(long, global = true, value_parser = FEAT_ARITY)]
    feat_arity: Option<String>,
    /// Generate compatibility code for targeting different Lua VM versions.
    #[arg(long, global = true, num_args = 0..=1, default_missing_value = "optional")]
    gen_compat: Option<Compat>,
    /// Minimum targeted Lua version for generated code.
    #[arg(long, global = true, value_parser = target_parser())]
    gen_target: Option<Target>,
    /// Skip compat53 insertions.
    #[arg(long, global = true, hide = true)]
    skip_compat53: bool,
    /// Print version and exit
    #[arg(long)]
    version: bool,
    /// Do not print information messages to stdout. Errors may still be
    /// printed to stderr.
    #[arg(short, long, global = true)]
    quiet: bool,
    /// Do not write to any files, type check and output what files would be
    /// generated.
    #[arg(short, long, global = true)]
    pretend: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Type-check one or more Teal files.
    Check {
        /// The Teal source file.
        #[arg(required = true)]
        file: Vec<String>,
    },
    /// Generate a Lua file for one or more Teal files.
    Gen {
        /// The Teal source file.
        #[arg(required = true)]
        file: Vec<String>,
        /// Type check and fail on type errors.
        #[arg(short, long)]
        check: bool,
        /// Preserve hashbang line (#!) at the top of file if present.
        #[arg(long)]
        keep_hashbang: bool,
        /// Write to <filename> instead.
        #[arg(short, long, value_name = "filename")]
        output: Option<String>,
    },
    /// Run a Teal script.
    Run {
        /// The Teal script.
        #[arg(required = true, allow_hyphen_values = true, trailing_var_arg = true)]
        script: Vec<String>,
        /// Require module for execution.
        #[arg(short = 'l', long, value_name = "modulename")]
        require: Vec<String>,
    },
    /// List each kind of warning the compiler can produce.
    Warnings,
    /// Generate HTML documentation for one or more Teal files.
    Doc {
        /// The Teal source file.
        #[arg(required = true)]
        file: Vec<String>,
        /// Write the documentation into <directory>.
        #[arg(short, long, value_name = "directory", default_value = "doc")]
        output: String,
        /// Do not document the modules the files require.
        #[arg(long)]
        no_deps: bool,
        /// Title shown on every page, the name of the current directory by
        /// default.
        #[arg(long)]
        title: Option<String>,
        /// Do not add pages with the source of the files.
        #[arg(long)]
        no_sources: bool,
        /// Version shown next to the title.
        #[arg(long, value_name = "version")]
        project_version: Option<String>,
        /// Markdown file shown on the main page, like a README.
        #[arg(long, value_name = "file")]
        index_page: Option<String>,
    },
    /// Report all types found in one or more Teal files
    Types {
        /// The Teal source file.
        #[arg(required = true)]
        file: Vec<String>,
        /// Report values in scope in position line[:column]
        #[arg(short, long, value_name = "position")]
        position: Option<String>,
    },
}

/// Failure that ends the program with exit code 1 after printing a message.
#[derive(Debug, thiserror::Error)]
pub enum Fatal {
    #[error("Error loading tlconfig.lua:\n{0}")]
    Config(#[from] config::ConfigError),
    #[error("Error: --global-env-def can be used only once.")]
    GlobalEnvDefTwice,
    #[error("Error: --output can only be used to map one input to one output")]
    OutputForMany,
    #[error("could not open {file}: {err}")]
    Open { file: String, err: io::Error },
    #[error("cannot write {file}: {err}")]
    Write { file: String, err: io::Error },
    #[error("patina: {0} is not implemented yet")]
    Todo(&'static str),
    #[error("{0}")]
    Message(String),
    #[error("patina: {0}")]
    Check(#[from] kisya_patina::Error),
}

/// Settings of a command, from `tlconfig.lua` and the command line.
pub struct Settings {
    config: Config,
    quiet: bool,
    pretend: bool,
    target: Target,
    compat: Compat,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    if cli.version {
        println!("{TEAL_VERSION}");
        return ExitCode::SUCCESS;
    }
    match run(cli) {
        Ok(code) => code,
        Err(err @ Fatal::OutputForMany) => {
            println!("{err}");
            ExitCode::FAILURE
        },
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        },
    }
}

fn run(cli: Cli) -> Result<ExitCode, Fatal> {
    let Some(command) = cli.command else {
        println!("{}\n", Cli::command().render_usage());
        println!("Error: a command is required");
        return Ok(ExitCode::FAILURE);
    };

    let (mut config, warnings) = config::load()?;
    if !cli.quiet {
        for warning in &warnings {
            eprintln!("{warning}");
        }
    }
    if cli.global_env_def.len() > 1 {
        return Err(Fatal::GlobalEnvDefTwice);
    }
    if let Some(def) = cli.global_env_def.into_iter().next() {
        config.global_env_def = Some(def);
    }
    for dir in cli.include_dir {
        if !config.include_dir.contains(&dir) {
            config.include_dir.push(dir);
        }
    }
    config.disable_warnings.extend(cli.wdisable);
    config.warning_error.extend(cli.werror);
    config.feat_arity = cli.feat_arity.or(config.feat_arity);

    let compat = match cli.skip_compat53 {
        true => Compat::Off,
        false => cli.gen_compat.or(config.gen_compat).unwrap_or(Compat::Optional),
    };
    let settings = Settings {
        quiet: cli.quiet || config.quiet,
        pretend: cli.pretend,
        target: cli.gen_target.or(config.gen_target).unwrap_or_default(),
        compat,
        config,
    };

    match command {
        Command::Gen { file, check, keep_hashbang, output } => {
            check::gen_command(&settings, &file, check, keep_hashbang, output.as_deref())
        },
        Command::Warnings => Ok(warnings_command(&settings.config)),
        Command::Doc { file, output, no_deps, title, no_sources, project_version, index_page } => {
            let args = doc::DocArgs {
                files: &file,
                output: &output,
                no_deps,
                title: title.as_deref(),
                no_sources,
                version: project_version.as_deref(),
                index_page: index_page.as_deref(),
            };
            doc::doc_command(&settings, &args)
        },
        Command::Check { file } => check::check_command(&settings, &file),
        Command::Types { .. } => Err(Fatal::Todo("`types` (type checking)")),
        Command::Run { .. } => Err(Fatal::Todo("`run`")),
    }
}

pub fn read_input(file: &str) -> Result<(String, String), Fatal> {
    let open_err = |err| Fatal::Open { file: file.to_string(), err };
    if file == "-" {
        let mut source = String::new();
        io::stdin().read_to_string(&mut source).map_err(open_err)?;
        return Ok(("<stdin>".to_string(), source));
    }
    Ok((file.to_string(), fs::read_to_string(file).map_err(open_err)?))
}

pub fn output_filename(file: &str) -> Option<String> {
    if file == "-" {
        return Some("-".to_string());
    }
    let tail = file.rsplit(std::path::MAIN_SEPARATOR).next().filter(|t| !t.is_empty())?;
    let (name, ext) = match tail.rsplit_once('.') {
        Some((name, ext))
            if !name.is_empty()
                && !ext.is_empty()
                && ext.bytes().all(|b| b.is_ascii_alphabetic()) =>
        {
            (name, Some(ext))
        },
        _ => (tail, None),
    };
    Some(if ext == Some("lua") { format!("{name}.out.lua") } else { format!("{name}.lua") })
}

pub fn write_out(settings: &Settings, file: &str, mut code: String) -> Result<(), Fatal> {
    let pretty = if file == "-" { "<stdout>" } else { file };
    if settings.pretend {
        println!("Would Write: {pretty}");
        return Ok(());
    }
    let write_err = |err| Fatal::Write { file: pretty.to_string(), err };
    code.push('\n');
    if file == "-" {
        io::stdout().write_all(code.as_bytes()).map_err(write_err)?;
    } else {
        fs::write(file, code).map_err(write_err)?;
    }
    if !settings.quiet {
        println!("Wrote: {pretty}");
    }
    Ok(())
}

fn warnings_command(config: &Config) -> ExitCode {
    let all = |list: &[String], w: &str| list.iter().any(|l| l == "all" || l == w);
    let longest = WARNING_KINDS.iter().map(|w| w.len()).max().unwrap_or(0);
    println!("Compiler warnings:");
    for warning in WARNING_KINDS {
        let state = if all(&config.disable_warnings, warning) {
            "disabled"
        } else if all(&config.warning_error, warning) {
            "promoted to error"
        } else {
            "enabled"
        };
        println!(" {warning:>longest$} : {state}");
    }
    ExitCode::SUCCESS
}

/// `--gen-target` values, listed from [`Target::ALL`].
fn target_parser() -> impl TypedValueParser<Value = Target> {
    PossibleValuesParser::new(Target::ALL.map(Target::as_str)).try_map(|s| s.parse::<Target>())
}

fn werror_choices() -> [&'static str; 8] {
    let mut choices = ["all"; 8];
    choices[1..].copy_from_slice(&WARNING_KINDS);
    choices
}
