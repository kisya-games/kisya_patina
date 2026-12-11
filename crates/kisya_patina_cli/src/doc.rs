//! `patina doc`: HTML documentation of Teal modules, like `cargo doc`.

use std::{path::Path, process::ExitCode};

use crate::{
    Fatal, Settings,
    check::{load_files, report_all, search_path, session, template_matches},
};

/// Options of `patina doc`.
pub struct DocArgs<'a> {
    /// Files to document.
    pub files: &'a [String],
    /// Directory to write into.
    pub output: &'a str,
    /// Whether to leave out the modules the files require.
    pub no_deps: bool,
    /// Title of the documentation.
    pub title: Option<&'a str>,
    /// Whether to leave out the source pages.
    pub no_sources: bool,
    /// Version shown next to the title.
    pub version: Option<&'a str>,
    /// Markdown file shown on the main page.
    pub index_page: Option<&'a str>,
}

/// Type checks `files` and writes their documentation; type errors fail the
/// command without writing anything, like `cargo doc`.
pub fn doc_command(settings: &Settings, args: &DocArgs) -> Result<ExitCode, Fatal> {
    let search = search_path(settings);
    let mut session = session(settings, args.files, &search)?;
    let (mut reports, names) =
        load_files(settings, &mut session, args.files, &search, module_name)?;
    if !report_all(settings, &mut reports, false) {
        return Ok(ExitCode::FAILURE);
    }
    let outline = session.outline();
    let modules = args.no_deps.then(|| {
        (0..outline.modules.len())
            .filter(|&i| names.contains(&outline.modules[i].filename))
            .collect()
    });
    let title = match args.title {
        Some(title) => title.to_string(),
        None => std::env::current_dir()
            .ok()
            .and_then(|d| d.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "Teal documentation".to_string()),
    };
    let doc = match args.index_page {
        Some(file) => Some(
            std::fs::read_to_string(file)
                .map_err(|err| Fatal::Open { file: file.to_string(), err })?,
        ),
        None => None,
    };
    let options = kisya_patina_doc::Options {
        title,
        version: args.version.map(str::to_string),
        doc,
        modules,
        sources: !args.no_sources,
    };
    let dir = Path::new(args.output);
    if settings.pretend {
        println!("Would Write: {}", dir.join("index.html").display());
        return Ok(ExitCode::SUCCESS);
    }
    let index = kisya_patina_doc::write(&outline, &options, dir)
        .map_err(|err| Fatal::Write { file: args.output.to_string(), err })?;
    if !settings.quiet {
        println!("Generated {}", index.display());
    }
    Ok(ExitCode::SUCCESS)
}

/// Name `require` finds `filename` by on the search `path`, or else the file
/// name without extension, dots for slashes.
fn module_name(filename: &str, path: &str) -> String {
    let filename = filename.strip_prefix("./").unwrap_or(filename);
    for entry in path.split(';').filter(|e| !e.is_empty()) {
        let entry = entry.strip_prefix("./").unwrap_or(entry);
        let Some(base) = entry.strip_suffix(".lua") else { continue };
        for suffix in [".d.tl", ".tl"] {
            let pattern = format!("{base}{suffix}");
            if let Some((prefix, rest)) = pattern.split_once('?')
                && !rest.contains('?')
                && template_matches(&pattern, filename)
            {
                let name = &filename[prefix.len()..filename.len() - rest.len()];
                return name.replace(['/', '\\'], ".");
            }
        }
    }
    let name = filename.strip_suffix(".d.tl").or_else(|| filename.strip_suffix(".tl"));
    name.unwrap_or(filename).replace(['/', '\\'], ".")
}
