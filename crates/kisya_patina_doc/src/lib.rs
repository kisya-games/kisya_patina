#![warn(missing_docs)]
//! HTML documentation of Teal modules, like rustdoc does for Rust crates.
//!
//! The documented items come from [`Session::outline`]: what each checked
//! file returns and declares globally, with the real types the checker
//! resolved. Doc comments are `---` comments above a declaration (or after
//! it on the same line) written in Markdown, where ``[`Name`]`` links to the
//! type or field `Name`.
//!
//! ```
//! use kisya_patina::{CheckOptions, SearchPath, Session};
//!
//! let search = SearchPath::default();
//! let mut session = Session::new(&CheckOptions::default(), &search)?;
//! let source = "\
//! --- A counter.
//! local record counter
//!    --- Current value, see [`counter.bump`].
//!    value: integer
//! end
//! --- Adds one.
//! function counter.bump() counter.value = counter.value + 1 end
//! return counter";
//! session.check_as(source, "counter.tl", Some("counter"))?;
//!
//! let files = kisya_patina_doc::render(&session.outline(), &kisya_patina_doc::Options::default());
//! let page = &files["counter/index.html"];
//! assert!(page.contains("Adds one."));
//! assert!(page.contains(r##"<a href="../counter/index.html#field.bump">"##));
//! # Ok::<(), kisya_patina::Error>(())
//! ```
//!
//! [`Session::outline`]: kisya_patina::Session::outline

mod markdown;
mod pages;

use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};

use kisya_patina::Outline;

/// What to document and how.
#[derive(Debug, Clone)]
pub struct Options {
    /// Name shown at the top of every page.
    pub title: String,
    /// Indices in [`Outline::modules`] of the modules to document; all of
    /// them when `None`. Links to the others are left as plain text.
    pub modules: Option<Vec<usize>>,
    /// Version shown next to the title, if any.
    pub version: Option<String>,
    /// Markdown shown on the main page.
    pub doc: Option<String>,
    /// Whether to add pages with the source of the modules, which are read
    /// from their file names.
    pub sources: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            title: "Teal documentation".to_string(),
            version: None,
            doc: None,
            modules: None,
            sources: true,
        }
    }
}

/// Renders the documentation, as file contents by path relative to the
/// output directory.
pub fn render(outline: &Outline, options: &Options) -> BTreeMap<String, String> {
    pages::Site::new(outline, options).render()
}

/// Renders the documentation into `dir`, returning the path of its main
/// page.
pub fn write(outline: &Outline, options: &Options, dir: &Path) -> io::Result<PathBuf> {
    for (path, contents) in render(outline, options) {
        let path = dir.join(path);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, contents)?;
    }
    Ok(dir.join("index.html"))
}
