//! Doc comments as Markdown, with links to documented names.

use std::collections::HashMap;

use pulldown_cmark::{BrokenLink, CowStr, Event, Options, Parser, Tag, TagEnd, html};

/// URLs of the documented names, by dotted path, relative to the output
/// directory.
#[derive(Debug, Default)]
pub struct Links {
    by_path: HashMap<String, String>,
    by_last: HashMap<String, Vec<String>>,
}

impl Links {
    /// Makes `path` link to `url`, keeping an earlier URL of the same path.
    pub fn add(&mut self, path: String, url: String) {
        if self.by_path.contains_key(&path) {
            return;
        }
        let last = path.rsplit('.').next().unwrap_or(&path).to_string();
        self.by_last.entry(last).or_default().push(path.clone());
        self.by_path.insert(path, url);
    }

    /// URL of `name` seen from `scopes`, innermost last: a full path, a path
    /// relative to a scope, or else a name only one item has.
    pub fn resolve(&self, name: &str, scopes: &[String]) -> Option<&str> {
        for scope in scopes.iter().rev() {
            if let Some(url) = self.by_path.get(&format!("{scope}.{name}")) {
                return Some(url);
            }
        }
        if let Some(url) = self.by_path.get(name) {
            return Some(url);
        }
        match self.by_last.get(name).map(Vec::as_slice) {
            Some([only]) => self.by_path.get(only).map(String::as_str),
            _ => None,
        }
    }
}

fn options() -> Options {
    Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_SMART_PUNCTUATION
}

/// HTML of the Markdown `text`, with ``[`name`]`` links resolved by
/// `links` from `scopes`, and URLs prefixed by `root`.
pub fn render(text: &str, root: &str, links: &Links, scopes: &[String]) -> String {
    let mut callback = |link: BrokenLink| {
        let name = link.reference.trim().trim_matches('`');
        let url = links.resolve(name, scopes)?;
        Some((CowStr::from(format!("{root}{url}")), CowStr::from(String::new())))
    };
    let parser = Parser::new_with_broken_link_callback(text, options(), Some(&mut callback));
    let parser = parser.map(|event| match event {
        Event::Start(Tag::CodeBlock(pulldown_cmark::CodeBlockKind::Indented)) => {
            Event::Start(Tag::CodeBlock(pulldown_cmark::CodeBlockKind::Fenced("teal".into())))
        },
        Event::Start(Tag::Heading { level, id, classes, attrs }) => {
            let level = match level {
                pulldown_cmark::HeadingLevel::H1 => pulldown_cmark::HeadingLevel::H3,
                pulldown_cmark::HeadingLevel::H2 => pulldown_cmark::HeadingLevel::H4,
                _ => pulldown_cmark::HeadingLevel::H5,
            };
            Event::Start(Tag::Heading { level, id, classes, attrs })
        },
        Event::End(TagEnd::Heading(level)) => Event::End(TagEnd::Heading(match level {
            pulldown_cmark::HeadingLevel::H1 => pulldown_cmark::HeadingLevel::H3,
            pulldown_cmark::HeadingLevel::H2 => pulldown_cmark::HeadingLevel::H4,
            _ => pulldown_cmark::HeadingLevel::H5,
        })),
        e => e,
    });
    let mut out = String::new();
    html::push_html(&mut out, parser);
    out
}

/// Words of the Markdown `text` without its markup, on one line.
pub fn plain(text: &str) -> String {
    let mut callback = |_: BrokenLink| Some((CowStr::from(""), CowStr::from("")));
    let mut out = String::new();
    for event in Parser::new_with_broken_link_callback(text, options(), Some(&mut callback)) {
        match event {
            Event::Text(t) | Event::Code(t) => out.push_str(&t),
            Event::SoftBreak | Event::HardBreak => out.push(' '),
            _ => {},
        }
    }
    out
}

/// First paragraph of `text`.
pub fn summary(text: &str) -> String {
    let mut out = Vec::new();
    for line in text.lines() {
        if line.trim().is_empty() {
            if out.is_empty() {
                continue;
            }
            break;
        }
        out.push(line);
    }
    out.join("\n")
}
