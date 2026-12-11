//! `patina check`, like `tl check`.

use std::{
    path::{Component, Path, PathBuf},
    process::ExitCode,
};

use kisya_patina::{CheckOptions, CheckReport, Diagnostic, SearchPath, Session, Target};

use crate::{Fatal, Settings, config::Compat, output_filename, read_input};

/// Type checks `files` in one environment and reports every loaded file.
pub fn check_command(settings: &Settings, files: &[String]) -> Result<ExitCode, Fatal> {
    if files.first().is_some_and(|f| f.ends_with(".lua")) {
        return Err(Fatal::Todo("checking Lua files (lax mode)"));
    }
    if settings.target == Target::Lua54 && settings.compat != Compat::Off {
        return Err(Fatal::Message(
            "gen-compat must be explicitly 'off' when gen-target is '5.4'".to_string(),
        ));
    }
    let mut search = SearchPath::from_env();
    for dir in &settings.config.include_dir {
        search = search.with_include_dir(dir);
    }
    let options = CheckOptions {
        target: settings.target,
        feat_arity: settings.config.feat_arity.as_deref() != Some("off"),
    };
    let mut session = Session::new(&options, &search)?;
    let mut reports = Vec::new();
    if let Some(def) = &settings.config.global_env_def {
        match session.predefine(def)? {
            Some(r) => reports.extend(r),
            None => {
                return Err(Fatal::Message(format!("Error: could not predefine module '{def}'")));
            },
        }
    }
    for file in files {
        if file != "-" && session.loaded_files().any(|f| normalize(f) == normalize(file)) {
            continue;
        }
        let (name, source) = read_input(file)?;
        let module = if file == "-" {
            "stdin".to_string()
        } else {
            filename_to_module_name(file, search.path())
        };
        reports.extend(session.check_as(&source, &name, Some(&module))?);
    }

    let ok = report_all(settings, &mut reports);
    if ok && !settings.quiet && files.len() == 1 {
        let file = &files[0];
        let output = output_filename(file).unwrap_or_default();
        println!("========================================");
        println!("Type checked {file}");
        println!("0 errors detected -- you can use:");
        println!();
        println!("   tl run {file}");
        println!();
        println!("       to run {file} as a program");
        println!();
        println!("   tl gen {file}");
        println!();
        println!("       to generate {output}");
    }
    Ok(if ok { ExitCode::SUCCESS } else { ExitCode::FAILURE })
}

/// Prints the diagnostics of every file, like `report_all_errors`; `false`
/// when there are errors.
fn report_all(settings: &Settings, reports: &mut [CheckReport]) -> bool {
    let mut ok = true;
    for report in reports {
        if report_errors("syntax error", &report.filename, &report.syntax_errors) {
            ok = false;
            continue;
        }
        filter_warnings(settings, report);
        report_errors("warning", &report.filename, &report.warnings);
        if report_errors("error", &report.filename, &report.errors) {
            ok = false;
        }
    }
    ok
}

/// Drops disabled warnings and makes errors of promoted ones, like
/// `filter_warnings`.
fn filter_warnings(settings: &Settings, report: &mut CheckReport) {
    let listed = |list: &[String], tag: &str| list.iter().any(|w| w == "all" || w == tag);
    for i in (0..report.warnings.len()).rev() {
        let tag = report.warnings[i].tag.unwrap_or_default();
        if listed(&settings.config.disable_warnings, tag) {
            report.warnings.remove(i);
        } else if listed(&settings.config.warning_error, tag) {
            let warning = report.warnings.remove(i);
            report.errors.push(warning);
        }
    }
}

fn report_errors(category: &str, filename: &str, errors: &[Diagnostic]) -> bool {
    if errors.is_empty() {
        return false;
    }
    let n = errors.len();
    let s = if n == 1 { "" } else { "s" };
    eprintln!("========================================");
    eprintln!("{n} {category}{s}:");
    for err in errors {
        eprintln!("{filename}:{}:{}: {}", err.line, err.column, err.message);
    }
    eprintln!("----------------------------------------");
    eprintln!("{n} {category}{s}");
    true
}

/// Module name of an input file, like `filename_to_module_name`.
fn filename_to_module_name(filename: &str, path: &str) -> String {
    for entry in path.split(';').filter(|e| !e.is_empty()) {
        let lua = entry.to_string();
        let swap = |suffix: &str| entry.strip_suffix(".lua").map(|base| format!("{base}{suffix}"));
        let candidates = [swap(".tl"), swap(".d.tl"), Some(lua)];
        for pat in candidates.into_iter().flatten() {
            if template_matches(&pat, filename) {
                return filename.replace(['/', '\\'], ".");
            }
        }
    }
    let name = filename.strip_suffix(".lua").unwrap_or(filename);
    let name = name.strip_suffix(".d.tl").unwrap_or(name);
    let name = name.strip_suffix(".tl").unwrap_or(name);
    name.replace(['/', '\\'], ".")
}

/// Whether `s` matches `template`, each `?` standing for one character or
/// more.
fn template_matches(template: &str, s: &str) -> bool {
    let parts: Vec<&str> = template.split('?').collect();
    let (Some(first), Some(last)) = (parts.first(), parts.last()) else { return false };
    if parts.len() == 1 {
        return template == s;
    }
    let Some(mut rest) = s.strip_prefix(first) else { return false };
    for part in &parts[1..parts.len() - 1] {
        let Some(found) = rest.get(1..).and_then(|r| r.find(part)) else { return false };
        rest = &rest[found + 1 + part.len()..];
    }
    rest.len() > last.len() && rest.ends_with(last)
}

/// Absolute path without `.` and `..`, like `normalize`.
fn normalize(file: &str) -> PathBuf {
    let path = std::path::absolute(Path::new(file)).unwrap_or_else(|_| PathBuf::from(file));
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {},
            Component::ParentDir => {
                out.pop();
            },
            c => out.push(c),
        }
    }
    out
}
