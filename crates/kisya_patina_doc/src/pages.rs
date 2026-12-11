//! Pages of the documentation and their templates.
//!
//! Fields named `doc`, `decl`, `sigs` and `summary` hold ready HTML; `href`s
//! are relative to the output directory, URLs inside ready HTML already
//! start with the `root` of their page.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use askama::Template;
use kisya_patina::{Field, FieldKind, Item, ItemId, ItemKind, Outline, Piece, Record, Signature};

use crate::{
    Options,
    markdown::{self, Links},
};

const CSS: &str = include_str!("../static/patina.css");

/// Parts shared by every page.
struct Layout {
    title: String,
    krate: String,
    version: String,
    root: &'static str,
    sidebar: Vec<SideModule>,
}

/// Module in the sidebar tree.
struct SideModule {
    name: String,
    href: String,
    current: bool,
    items: Vec<SideItem>,
}

/// Type in the sidebar tree.
struct SideItem {
    name: String,
    href: String,
    current: bool,
}

/// Hyperlink.
struct Link {
    name: String,
    href: String,
}

/// Row of an item list: module index, "Used by".
struct ListItem {
    name: String,
    kind: &'static str,
    href: String,
    summary: String,
}

/// Group of rows of the same kind.
struct Group {
    id: &'static str,
    title: &'static str,
    items: Vec<ListItem>,
}

/// Fields, functions or metamethods.
struct Section {
    id: &'static str,
    title: &'static str,
    members: Vec<Member>,
}

/// Field, function or global with its documentation.
struct Member {
    id: String,
    sigs: Vec<String>,
    doc: String,
}

#[derive(Template)]
#[template(path = "index.html")]
struct IndexPage {
    layout: Layout,
    doc: String,
    modules: Vec<ListItem>,
}

#[derive(Template)]
#[template(path = "module.html")]
struct ModulePage {
    layout: Layout,
    name: String,
    src_file: String,
    src_href: Option<String>,
    decl: Option<String>,
    doc: String,
    deps: Vec<Link>,
    used_by: Vec<Link>,
    groups: Vec<Group>,
    sections: Vec<Section>,
}

#[derive(Template)]
#[template(path = "item.html")]
struct ItemPage {
    layout: Layout,
    what: &'static str,
    kind: &'static str,
    path: Vec<Link>,
    name: String,
    src_file: String,
    src_href: Option<String>,
    decl: String,
    doc: String,
    groups: Vec<Group>,
    sections: Vec<Section>,
    used_by: Vec<ListItem>,
}

#[derive(Template)]
#[template(path = "source.html")]
struct SourcePage {
    layout: Layout,
    filename: String,
    lines: Vec<String>,
}

/// Where a type is referred to from: a type, or else the globals of a
/// module.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum User {
    Item(ItemId),
    Module(usize),
}

/// Documentation of an outline being rendered.
pub struct Site<'a> {
    outline: &'a Outline,
    options: &'a Options,
    modules: Vec<usize>,
    documented: HashSet<usize>,
    dirs: Vec<String>,
    item_urls: HashMap<ItemId, String>,
    links: Links,
    sources: HashMap<usize, String>,
    used_by: HashMap<ItemId, BTreeSet<User>>,
}

impl<'a> Site<'a> {
    /// Prepares the URLs and cross references of everything documented in
    /// `outline`.
    pub fn new(outline: &'a Outline, options: &'a Options) -> Self {
        let documented: HashSet<usize> = match &options.modules {
            Some(list) => list.iter().copied().filter(|&i| i < outline.modules.len()).collect(),
            None => {
                (0..outline.modules.len()).filter(|&i| !outline.modules[i].syntax_error).collect()
            },
        };
        let name = |i: usize| {
            let m = &outline.modules[i];
            m.name.clone().unwrap_or_else(|| m.filename.clone())
        };
        let mut modules: Vec<usize> = documented.iter().copied().collect();
        modules.sort_by_key(|&i| (name(i), i));
        let mut dirs = Vec::new();
        let mut used = HashSet::new();
        for i in 0..outline.modules.len() {
            let base = sanitize(&name(i));
            let mut dir = base.clone();
            let mut n = 1;
            while !used.insert(dir.clone()) || dir == "src" || dir == "static" {
                n += 1;
                dir = format!("{base}-{n}");
            }
            dirs.push(dir);
        }
        let sources = match options.sources {
            true => documented
                .iter()
                .filter_map(|&i| {
                    let text = std::fs::read_to_string(&outline.modules[i].filename).ok()?;
                    Some((i, text))
                })
                .collect(),
            false => HashMap::new(),
        };
        let mut site = Site {
            outline,
            options,
            modules,
            documented,
            dirs,
            item_urls: HashMap::new(),
            links: Links::default(),
            sources,
            used_by: HashMap::new(),
        };
        site.assign_urls();
        site.find_uses();
        site
    }

    fn module_name(&self, i: usize) -> String {
        let m = &self.outline.modules[i];
        m.name.clone().unwrap_or_else(|| m.filename.clone())
    }

    fn module_href(&self, i: usize) -> String { format!("{}/index.html", self.dirs[i]) }

    fn assign_urls(&mut self) {
        let mut used = HashSet::new();
        for (index, item) in self.outline.items.iter().enumerate() {
            if !self.documented.contains(&item.module) {
                continue;
            }
            let id = ItemId(index);
            let url = match self.outline.modules[item.module].root == Some(id) {
                true => self.module_href(item.module),
                false => {
                    let base =
                        format!("{}/{}.{}", self.dirs[item.module], kind_class(&item.kind), {
                            self.local_path(item)
                        });
                    let mut url = format!("{base}.html");
                    let mut n = 1;
                    while !used.insert(url.clone()) {
                        n += 1;
                        url = format!("{base}-{n}.html");
                    }
                    url
                },
            };
            self.item_urls.insert(id, url.clone());
            self.links.add(item.path.join("."), url.clone());
            if let ItemKind::Record(r) | ItemKind::Interface(r) = &item.kind {
                for f in r.fields.iter().chain(&r.metamethods) {
                    let path = format!("{}.{}", item.path.join("."), f.name);
                    self.links.add(path, format!("{url}#field.{}", f.name));
                }
            }
        }
        for &i in &self.modules {
            let url = self.module_href(i);
            self.links.add(self.module_name(i), url.clone());
            for g in &self.outline.modules[i].globals {
                self.links.add(g.name.clone(), format!("{url}#global.{}", g.name));
            }
        }
    }

    /// Path of `item` below its module, as in `Point.Inner`.
    fn local_path(&self, item: &Item) -> String {
        let module = self.module_name(item.module);
        match item.path.split_first() {
            Some((first, rest)) if *first == module && !rest.is_empty() => rest.join("."),
            _ => item.path.join("."),
        }
    }

    /// Records which types and modules refer to each type.
    fn find_uses(&mut self) {
        let mut uses: Vec<(User, ItemId)> = Vec::new();
        let mut add = |user: User, sigs: &mut dyn Iterator<Item = &Signature>| {
            for sig in sigs {
                for piece in &sig.0 {
                    if let Piece::Link(_, to) = piece {
                        uses.push((user, *to));
                    }
                }
            }
        };
        for (index, item) in self.outline.items.iter().enumerate() {
            let user = User::Item(ItemId(index));
            add(user, &mut item.typeargs.iter());
            match &item.kind {
                ItemKind::Record(r) | ItemKind::Interface(r) => {
                    add(user, &mut r.array.iter().chain(&r.interfaces));
                    for f in r.fields.iter().chain(&r.metamethods) {
                        add(user, &mut f.signatures.iter());
                    }
                },
                ItemKind::Alias(sig) => add(user, &mut std::iter::once(sig)),
                ItemKind::Enum(_) => {},
            }
        }
        for (i, m) in self.outline.modules.iter().enumerate() {
            for g in &m.globals {
                add(User::Module(i), &mut g.signatures.iter());
            }
            add(User::Module(i), &mut m.value.iter());
        }
        for (user, to) in uses {
            if user != User::Item(to) {
                self.used_by.entry(to).or_default().insert(user);
            }
        }
    }

    fn user_module(&self, user: User) -> usize {
        match user {
            User::Item(id) => self.outline.items[id.0].module,
            User::Module(i) => i,
        }
    }

    /// Every file of the documentation.
    pub fn render(self) -> BTreeMap<String, String> {
        let mut files = BTreeMap::new();
        files.insert("static/patina.css".to_string(), CSS.to_string());
        files.insert("index.html".to_string(), self.index_page());
        for &i in &self.modules {
            files.insert(self.module_href(i), self.module_page(i));
            for (index, item) in self.outline.items.iter().enumerate() {
                let id = ItemId(index);
                if item.module == i && self.outline.modules[i].root != Some(id) {
                    files.insert(self.item_urls[&id].clone(), self.item_page(id));
                }
            }
            if let Some(source) = self.sources.get(&i) {
                files.insert(self.source_href(i), self.source_page(i, source));
            }
        }
        files
    }

    fn source_href(&self, i: usize) -> String { format!("src/{}.html", self.dirs[i]) }

    fn src_href(&self, module: usize, line: i64) -> Option<String> {
        self.sources.contains_key(&module).then(|| format!("{}#L{line}", self.source_href(module)))
    }

    /// Layout of a page at `root`, in module `current_module` and about
    /// `current_item`.
    fn layout(
        &self,
        title: String,
        root: &'static str,
        current_module: Option<usize>,
        current_item: Option<ItemId>,
    ) -> Layout {
        let sidebar = self
            .modules
            .iter()
            .map(|&i| {
                let mut items: Vec<SideItem> = self
                    .outline
                    .items
                    .iter()
                    .enumerate()
                    .filter(|(index, item)| {
                        item.module == i && self.outline.modules[i].root != Some(ItemId(*index))
                    })
                    .map(|(index, item)| SideItem {
                        name: self.local_path(item),
                        href: self.item_urls[&ItemId(index)].clone(),
                        current: current_item == Some(ItemId(index)),
                    })
                    .collect();
                items.sort_by(|a, b| a.name.cmp(&b.name));
                SideModule {
                    name: self.module_name(i),
                    href: self.module_href(i),
                    current: current_module == Some(i) && current_item.is_none(),
                    items,
                }
            })
            .collect();
        Layout {
            title,
            krate: self.options.title.clone(),
            version: self.options.version.clone().unwrap_or_default(),
            root,
            sidebar,
        }
    }

    fn summary(&self, doc: Option<&str>, root: &str, scopes: &[String]) -> String {
        let Some(doc) = doc else { return String::new() };
        markdown::render(&markdown::summary(doc), root, &self.links, scopes)
    }

    fn doc(&self, doc: Option<&str>, root: &str, scopes: &[String]) -> String {
        doc.map(|d| markdown::render(d, root, &self.links, scopes)).unwrap_or_default()
    }

    fn index_page(&self) -> String {
        let modules = self
            .modules
            .iter()
            .map(|&i| {
                let name = self.module_name(i);
                let doc = self.outline.modules[i].doc.as_deref();
                ListItem {
                    summary: self.summary(doc, "", std::slice::from_ref(&name)),
                    kind: "mod",
                    href: self.module_href(i),
                    name,
                }
            })
            .collect();
        let layout = self.layout(self.options.title.clone(), "", None, None);
        let doc = self.doc(self.options.doc.as_deref(), "", &[]);
        render_template(&IndexPage { layout, doc, modules })
    }

    /// Page of the module `i`: what it returns, its globals and local types.
    fn module_page(&self, i: usize) -> String {
        let m = &self.outline.modules[i];
        let root = "../";
        let name = self.module_name(i);
        let scopes = vec![name.clone()];
        let mut sections = Vec::new();
        let mut decl = None;
        let mut nested = Vec::new();
        if let Some(root_id) = m.root {
            let item = &self.outline.items[root_id.0];
            match &item.kind {
                ItemKind::Record(r) | ItemKind::Interface(r) => {
                    nested.extend(&r.types);
                    sections.extend(self.record_sections(item, r, root, &scopes));
                },
                _ => decl = Some(self.declaration(item, root)),
            }
        }
        if let Some(value) = &m.value {
            decl = Some(format!(r#"<span class="kw">return</span> {}"#, self.sig(value, root)));
        }
        if !m.globals.is_empty() {
            let members =
                m.globals.iter().map(|g| self.member(g, Owner::Global, root, &scopes)).collect();
            sections.push(Section { id: "globals", title: "Globals", members });
        }
        let mut groups: Vec<Group> = Vec::new();
        for &id in nested.iter().chain(&m.global_types) {
            self.push_row(&mut groups, id, root, &scopes);
        }
        let mut local = Vec::new();
        for &id in &m.private_types {
            local.push(self.row(id, root, &scopes));
        }
        if !local.is_empty() {
            groups.push(Group { id: "local-types", title: "Local types", items: local });
        }
        let mut deps = BTreeSet::new();
        let mut used_by = BTreeSet::new();
        for (to, users) in &self.used_by {
            let to_module = self.outline.items[to.0].module;
            for &user in users {
                let from = self.user_module(user);
                if from == to_module {
                    continue;
                }
                if from == i && self.documented.contains(&to_module) {
                    deps.insert(to_module);
                }
                if to_module == i && self.documented.contains(&from) {
                    used_by.insert(from);
                }
            }
        }
        let link = |j: usize| Link { name: self.module_name(j), href: self.module_href(j) };
        let page = ModulePage {
            layout: self.layout(name.clone(), root, Some(i), None),
            src_file: m.filename.clone(),
            src_href: self.src_href(i, 1),
            decl,
            doc: self.doc(m.doc.as_deref(), root, &scopes),
            deps: deps.into_iter().map(link).collect(),
            used_by: used_by.into_iter().map(link).collect(),
            groups,
            sections,
            name,
        };
        render_template(&page)
    }

    fn push_row(&self, groups: &mut Vec<Group>, id: ItemId, root: &str, scopes: &[String]) {
        let (order, gid, title) = kind_group(&self.outline.items[id.0].kind);
        let row = self.row(id, root, scopes);
        match groups.iter_mut().find(|g| g.id == gid) {
            Some(g) => g.items.push(row),
            None => {
                let at =
                    groups.iter().position(|g| group_order(g.id) > order).unwrap_or(groups.len());
                groups.insert(at, Group { id: gid, title, items: vec![row] });
            },
        }
    }

    fn row(&self, id: ItemId, root: &str, scopes: &[String]) -> ListItem {
        let item = &self.outline.items[id.0];
        ListItem {
            name: item.name.clone(),
            kind: kind_class(&item.kind),
            href: self.item_urls.get(&id).cloned().unwrap_or_default(),
            summary: self.summary(item.doc.as_deref(), root, scopes),
        }
    }

    fn item_page(&self, id: ItemId) -> String {
        let item = &self.outline.items[id.0];
        let root = "../";
        let module_name = self.module_name(item.module);
        let mut scopes = vec![module_name];
        for n in 1..=item.path.len() {
            scopes.push(item.path[..n].join("."));
        }
        let mut path = Vec::new();
        for n in 1..item.path.len() {
            let href = self.links.resolve(&item.path[..n].join("."), &[]).unwrap_or_default();
            path.push(Link { name: item.path[n - 1].clone(), href: href.to_string() });
        }
        let mut sections = Vec::new();
        let mut groups = Vec::new();
        if let ItemKind::Record(r) | ItemKind::Interface(r) = &item.kind {
            for &t in &r.types {
                self.push_row(&mut groups, t, root, &scopes);
            }
            sections = self.record_sections(item, r, root, &scopes);
        }
        let used_by = self
            .used_by
            .get(&id)
            .into_iter()
            .flatten()
            .filter(|&&u| self.documented.contains(&self.user_module(u)))
            .map(|&u| match u {
                User::Item(user) => {
                    let it = &self.outline.items[user.0];
                    let is_root = self.outline.modules[it.module].root == Some(user);
                    ListItem {
                        name: it.path.join("."),
                        kind: if is_root { "mod" } else { kind_class(&it.kind) },
                        href: self.item_urls[&user].clone(),
                        summary: escape(&self.module_name(it.module)),
                    }
                },
                User::Module(m) => ListItem {
                    name: self.module_name(m),
                    kind: "mod",
                    href: format!("{}#globals", self.module_href(m)),
                    summary: "globals".to_string(),
                },
            })
            .collect();
        let title = item.path.join(".");
        let page = ItemPage {
            layout: self.layout(title, root, Some(item.module), Some(id)),
            what: kind_label(&item.kind),
            kind: kind_class(&item.kind),
            path,
            name: item.name.clone(),
            src_file: self.outline.modules[item.module].filename.clone(),
            src_href: self.src_href(item.module, item.line),
            decl: self.declaration(item, root),
            doc: self.doc(item.doc.as_deref(), root, &scopes),
            groups,
            sections,
            used_by,
        };
        render_template(&page)
    }

    fn source_page(&self, i: usize, source: &str) -> String {
        let filename = self.outline.modules[i].filename.clone();
        let page = SourcePage {
            layout: self.layout(filename.clone(), "../", Some(i), None),
            filename,
            lines: source.split('\n').map(|l| l.trim_end_matches('\r').to_string()).collect(),
        };
        render_template(&page)
    }

    fn record_sections(
        &self,
        item: &Item,
        r: &Record,
        root: &str,
        scopes: &[String],
    ) -> Vec<Section> {
        let mut sections = Vec::new();
        let owner = Owner::Record(&item.name);
        for (id, title, kinds) in [
            ("fields", "Fields", &[FieldKind::Value][..]),
            ("functions", "Functions", &[FieldKind::Function, FieldKind::Method][..]),
        ] {
            let members: Vec<Member> = r
                .fields
                .iter()
                .filter(|f| kinds.contains(&f.kind))
                .map(|f| self.member(f, owner, root, scopes))
                .collect();
            if !members.is_empty() {
                sections.push(Section { id, title, members });
            }
        }
        if !r.metamethods.is_empty() {
            let members =
                r.metamethods.iter().map(|f| self.member(f, Owner::Meta, root, scopes)).collect();
            sections.push(Section { id: "metamethods", title: "Metamethods", members });
        }
        sections
    }

    fn member(&self, f: &Field, owner: Owner, root: &str, scopes: &[String]) -> Member {
        let name = escape(&f.name);
        let kw = |s: &str| format!(r#"<span class="kw">{s}</span>"#);
        let sigs = f
            .signatures
            .iter()
            .map(|s| {
                let sig = self.sig(s, root);
                let fname = format!(r#"<span class="fn">{name}</span>"#);
                match (owner, f.kind) {
                    (Owner::Meta, FieldKind::Value) => {
                        format!("{} {fname}: {sig}", kw("metamethod"))
                    },
                    (Owner::Meta, _) => {
                        format!("{} {fname}: {}{sig}", kw("metamethod"), kw("function"))
                    },
                    (Owner::Global, FieldKind::Value) => format!("{} {fname}: {sig}", kw("global")),
                    (Owner::Global, _) => {
                        format!("{} {} {fname}{sig}", kw("global"), kw("function"))
                    },
                    (Owner::Record(_), FieldKind::Value) => format!("{name}: {sig}"),
                    (Owner::Record(rec), kind) => {
                        let sep = if kind == FieldKind::Method { ":" } else { "." };
                        format!("{} {}{sep}{fname}{sig}", kw("function"), escape(rec))
                    },
                }
            })
            .collect();
        let prefix = if matches!(owner, Owner::Global) { "global" } else { "field" };
        Member {
            id: format!("{prefix}.{}", f.name),
            sigs,
            doc: self.doc(f.doc.as_deref(), root, scopes),
        }
    }

    /// Teal declaration of `item`, without its fields.
    fn declaration(&self, item: &Item, root: &str) -> String {
        let kw = |s: &str| format!(r#"<span class="kw">{s}</span>"#);
        let typeargs = match item.typeargs.is_empty() {
            true => String::new(),
            false => {
                let list: Vec<String> = item.typeargs.iter().map(|t| self.sig(t, root)).collect();
                format!("&lt;{}&gt;", list.join(", "))
            },
        };
        let name = format!(
            r#"<span class="{}">{}</span>{typeargs}"#,
            kind_class(&item.kind),
            escape(&item.name)
        );
        match &item.kind {
            ItemKind::Record(r) | ItemKind::Interface(r) => {
                let mut out = String::new();
                if r.is_userdata {
                    out.push_str(&kw("userdata"));
                    out.push(' ');
                }
                let word = match item.kind {
                    ItemKind::Record(_) => "record",
                    _ => "interface",
                };
                out.push_str(&format!("{} {name}", kw(word)));
                let mut is: Vec<String> = Vec::new();
                if let Some(a) = &r.array {
                    is.push(format!("{{{}}}", self.sig(a, root)));
                }
                is.extend(r.interfaces.iter().map(|i| self.sig(i, root)));
                if !is.is_empty() {
                    out.push_str(&format!(" {} {}", kw("is"), is.join(", ")));
                }
                out
            },
            ItemKind::Enum(values) => {
                let mut out = format!("{} {name}\n", kw("enum"));
                for v in values {
                    let quoted = escape(&lua_quote(v));
                    out.push_str(&format!("   <span class=\"str\">{quoted}</span>\n"));
                }
                out.push_str(&kw("end"));
                out
            },
            ItemKind::Alias(sig) => format!("{} {name} = {}", kw("type"), self.sig(sig, root)),
        }
    }

    /// HTML of a signature, linking the types that have pages.
    fn sig(&self, sig: &Signature, root: &str) -> String {
        let mut out = String::new();
        for piece in &sig.0 {
            match piece {
                Piece::Text(s) => out.push_str(&highlight(s)),
                Piece::Link(s, id) => match self.item_urls.get(id) {
                    Some(url) => out.push_str(&format!(
                        r#"<a class="ty" href="{root}{url}">{}</a>"#,
                        escape(s)
                    )),
                    None => out.push_str(&format!(r#"<span class="ty">{}</span>"#, escape(s))),
                },
            }
        }
        out
    }
}

/// What a member belongs to, which decides how its signature reads.
#[derive(Clone, Copy)]
enum Owner<'a> {
    Record(&'a str),
    Meta,
    Global,
}

/// Keywords and built-in types of plain signature text as spans.
fn highlight(text: &str) -> String {
    const KEYWORDS: &[&str] = &["function", "is", "nil"];
    const BUILTINS: &[&str] =
        &["any", "boolean", "integer", "number", "string", "thread", "userdata"];
    let mut out = String::new();
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut String| {
        if word.is_empty() {
            return;
        }
        if KEYWORDS.contains(&word.as_str()) {
            out.push_str(&format!(r#"<span class="kw">{word}</span>"#));
        } else if BUILTINS.contains(&word.as_str()) {
            out.push_str(&format!(r#"<span class="ty">{word}</span>"#));
        } else {
            out.push_str(word);
        }
        word.clear();
    };
    for c in text.chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            word.push(c);
        } else {
            flush(&mut word, &mut out);
            out.push_str(&escape(&c.to_string()));
        }
    }
    flush(&mut word, &mut out);
    out
}

fn render_template(t: &impl Template) -> String {
    t.render().unwrap_or_else(|e| {
        format!("<!doctype html><p>template error: {}</p>", escape(&e.to_string()))
    })
}

fn kind_class(kind: &ItemKind) -> &'static str {
    match kind {
        ItemKind::Record(_) => "record",
        ItemKind::Interface(_) => "interface",
        ItemKind::Enum(_) => "enum",
        ItemKind::Alias(_) => "type",
    }
}

fn kind_label(kind: &ItemKind) -> &'static str {
    match kind {
        ItemKind::Record(_) => "Record",
        ItemKind::Interface(_) => "Interface",
        ItemKind::Enum(_) => "Enum",
        ItemKind::Alias(_) => "Type alias",
    }
}

fn kind_group(kind: &ItemKind) -> (u8, &'static str, &'static str) {
    match kind {
        ItemKind::Record(_) => (0, "records", "Records"),
        ItemKind::Interface(_) => (1, "interfaces", "Interfaces"),
        ItemKind::Enum(_) => (2, "enums", "Enums"),
        ItemKind::Alias(_) => (3, "type-aliases", "Type aliases"),
    }
}

fn group_order(id: &str) -> u8 {
    match id {
        "records" => 0,
        "interfaces" => 1,
        "enums" => 2,
        "type-aliases" => 3,
        _ => 4,
    }
}

/// Name usable as a directory.
fn sanitize(name: &str) -> String {
    let name = name.trim_end_matches(".d.tl").trim_end_matches(".tl");
    let s: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.') { c } else { '_' })
        .collect();
    let s = s.trim_start_matches('.').to_string();
    if s.is_empty() { "module".to_string() } else { s }
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// Teal string literal of `s`.
fn lua_quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if (c as u32) < 32 => out.push_str(&format!("\\{}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
