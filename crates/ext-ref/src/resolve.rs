//! Resolving references against inventories.

use std::collections::{BTreeMap, HashMap};

use lsdocs_plugin_sdk::doctree::{InlineCode, Link, Node, PendingReference, Text};
use serde_json::Value;

use crate::inventory::{Entry, Inventory};
use crate::roles;
use crate::settings::Source;

/// A loaded inventory: its name in the settings, where it is, and its
/// entries.
pub type Loaded = (String, Source, Inventory);

/// The loaded inventories, indexed by name, with the roles they declare.
#[derive(Debug, Default)]
pub struct Inventories {
    loaded: Vec<Loaded>,
    /// For each inventory: entry indices by name (lower-cased for labels
    /// and terms, which compare lower-cased).
    index: Vec<HashMap<String, Vec<usize>>>,
    declared: Vec<String>,
}

impl Inventories {
    /// Indexes `loaded` (in settings order).
    pub fn new(loaded: Vec<Loaded>) -> Self {
        let index = loaded
            .iter()
            .map(|(_, _, inv)| {
                let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
                for (i, e) in inv.entries.iter().enumerate() {
                    by_name.entry(key(e)).or_default().push(i);
                }
                by_name
            })
            .collect();
        let declared = roles::declared_roles(&loaded);
        Self {
            loaded,
            index,
            declared,
        }
    }

    /// The inventories, in settings order.
    pub fn loaded(&self) -> &[Loaded] {
        &self.loaded
    }

    /// The roles the plugin declares for them (see
    /// [`roles::declared_roles`]).
    pub fn declared(&self) -> &[String] {
        &self.declared
    }
}

/// An entry's name in the index.
fn key(e: &Entry) -> String {
    if lower_cased(e) {
        e.name.to_lowercase()
    } else {
        e.name.clone()
    }
}

/// A reference to look up.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ref {
    /// `py`, `cpp`, `std`, ...
    pub domain: String,
    /// `func`, `ref`, ..., or `any`.
    pub role: String,
    /// The target, as written (title split off, `~` and a leading `.`
    /// removed).
    pub target: String,
    /// The scope it was written in, innermost last.
    pub scope: Vec<String>,
}

/// Looks `r` up: the URL of the entry it names and the entry's display
/// name, if any. The first inventory (in settings order) with a match
/// wins; within one, the lowest priority number.
pub fn resolve(r: &Ref, inventories: &Inventories) -> Option<(String, Option<String>)> {
    let any = r.role == "any";
    let types = roles::objtypes(&r.domain, &r.role);
    let matches = |e: &Entry, name: &str| {
        (any || (e.domain == r.domain
            && types.is_none_or(|types| types.contains(&e.objtype.as_str()))))
            && if lower_cased(e) {
                e.name.to_lowercase() == name.to_lowercase()
            } else {
                e.name == name
            }
    };
    for name in candidates(r) {
        // The entries named `name`, as written or lower-cased.
        let lower = name.to_lowercase();
        let keys = if lower == name {
            vec![name.as_str()]
        } else {
            vec![name.as_str(), lower.as_str()]
        };
        for ((_, source, inv), index) in inventories.loaded.iter().zip(&inventories.index) {
            let best = keys
                .iter()
                .filter_map(|k| index.get(*k))
                .flatten()
                .filter_map(|&i| inv.entries.get(i))
                .filter(|e| matches(e, &name))
                .min_by_key(|e| e.priority);
            if let Some(e) = best
                && let Some(url) = join(&source.url, &e.uri)
            {
                return Some((url, e.dispname.clone()));
            }
        }
    }
    None
}

/// Labels and terms compare lower-cased, as Sphinx does.
fn lower_cased(e: &Entry) -> bool {
    e.domain == "std" && matches!(e.objtype.as_str(), "label" | "term")
}

/// The names `r` may mean: its target in each enclosing scope, innermost
/// first, then the bare target.
fn candidates(r: &Ref) -> Vec<String> {
    let sep = separator(&r.domain);
    let mut names: Vec<String> = Vec::new();
    for i in (0..=r.scope.len()).rev() {
        let mut parts: Vec<&str> = r.scope[..i].iter().map(String::as_str).collect();
        parts.push(&r.target);
        let name = parts.join(sep);
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

fn separator(domain: &str) -> &'static str {
    match domain {
        "c" | "cpp" | "rs" => "::",
        _ => ".",
    }
}

/// An entry's URI against the inventory's base URL. An absolute URI is
/// kept as it is if it is a web URL (`http`, `https`); any other scheme
/// (`javascript:`) is refused.
fn join(base: &str, uri: &str) -> Option<String> {
    if uri.contains("://") {
        let lower = uri.to_ascii_lowercase();
        (lower.starts_with("http://") || lower.starts_with("https://")).then(|| uri.to_owned())
    } else {
        Some(format!("{}/{uri}", base.trim_end_matches('/')))
    }
}

/// Resolves the references in `nodes` (and below): pending references,
/// and role nodes of the roles the plugin declares.
pub fn rewrite(nodes: &mut [Node], inventories: &Inventories) {
    rewrite_in(nodes, inventories, inventories.declared());
}

fn rewrite_in(nodes: &mut [Node], inventories: &Inventories, declared: &[String]) {
    for node in nodes.iter_mut() {
        if let Some(pending) = role_node(node, declared) {
            *node = Node::PendingReference(pending);
        }
        if let Node::PendingReference(p) = node {
            match link(p, inventories) {
                Some(link) => *node = link,
                // Left for another resolver; what it holds may resolve.
                None => rewrite_in(&mut p.children, inventories, declared),
            }
            continue;
        }
        if let Some(children) = node.children_mut() {
            rewrite_in(children, inventories, declared);
        }
    }
}

/// The link a pending reference resolves to, if it does.
fn link(p: &PendingReference, inventories: &Inventories) -> Option<Node> {
    let r = Ref {
        domain: p.domain.clone(),
        role: p.role.clone(),
        target: p.target.clone(),
        scope: p.scope.clone(),
    };
    let (url, dispname) = resolve(&r, inventories)?;
    let children = match dispname {
        Some(d) if !p.explicit && matches!(p.role.as_str(), "ref" | "doc" | "term") => {
            vec![Node::Text(Text {
                span: None,
                value: d,
            })]
        }
        // Untitled, with no name to show: the target, not an empty link.
        _ if p.children.is_empty() => vec![Node::Text(Text {
            span: None,
            value: p.target.clone(),
        })],
        _ => p.children.clone(),
    };
    Some(Node::Link(Link {
        span: p.span,
        url,
        title: None,
        target: None,
        children,
    }))
}

/// A role node of a declared role, as the pending reference it stands
/// for: `title <target>` split, `~` showing the last name only, a leading
/// `.` trimmed.
fn role_node(node: &Node, declared: &[String]) -> Option<PendingReference> {
    let Node::Custom(c) = node else {
        return None;
    };
    if c.kind != "role" {
        return None;
    }
    let name = c.attrs.get("name")?.as_str()?;
    if !roles::covers(declared, name) {
        return None;
    }
    let (domain, role) = name.split_once(':')?;
    let raw = c
        .attrs
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let (title, target) = split_title(raw);
    let (short, target) = match target.strip_prefix('~') {
        Some(rest) => (true, rest),
        None => (false, target.as_str()),
    };
    let target = target.trim_start_matches('.').to_owned();
    let explicit = title.is_some();
    let std = domain == "std";
    let shown = title.unwrap_or_else(|| {
        let mut shown = if short {
            target
                .rsplit(separator(domain))
                .next()
                .unwrap_or_default()
                .to_owned()
        } else {
            target.clone()
        };
        if matches!(role, "func" | "meth") && !shown.ends_with(')') {
            shown.push_str("()");
        }
        shown
    });
    let shown = if std || shown.contains(' ') {
        Node::Text(Text {
            span: None,
            value: shown,
        })
    } else {
        Node::InlineCode(InlineCode {
            span: None,
            value: shown,
        })
    };
    Some(PendingReference {
        span: c.span,
        domain: domain.to_owned(),
        role: role.to_owned(),
        target,
        scope: Vec::new(),
        explicit,
        attrs: BTreeMap::new(),
        children: vec![shown],
    })
}

/// `title <target>`: the title (if any) and the target.
fn split_title(text: &str) -> (Option<String>, String) {
    let text = text.trim();
    if let Some(rest) = text.strip_suffix('>')
        && let Some(i) = rest.rfind('<')
        && i > 0
        && rest[..i].ends_with(char::is_whitespace)
    {
        return (
            Some(rest[..i].trim().to_owned()),
            rest[i + 1..].trim().to_owned(),
        );
    }
    (None, text.to_owned())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;
    use crate::inventory::Entry;
    use lsdocs_plugin_sdk::doctree::{
        Custom, InlineCode, Link, Paragraph, PendingReference, Span, text,
    };
    use serde_json::json;
    use std::collections::BTreeMap;

    fn entry(name: &str, kind: &str, priority: i32, uri: &str, disp: Option<&str>) -> Entry {
        let (domain, objtype) = kind.split_once(':').unwrap();
        Entry {
            name: name.into(),
            domain: domain.into(),
            objtype: objtype.into(),
            priority,
            uri: uri.into(),
            dispname: disp.map(Into::into),
        }
    }

    fn inv(name: &str, url: &str, entries: Vec<Entry>) -> Loaded {
        (
            name.into(),
            Source {
                url: url.into(),
                inventory: None,
            },
            Inventory {
                entries,
                ..Inventory::default()
            },
        )
    }

    fn python() -> Loaded {
        inv(
            "python",
            "https://docs.python.org/3/",
            vec![
                entry(
                    "os.path.join",
                    "py:function",
                    1,
                    "library/os.path.html#os.path.join",
                    None,
                ),
                entry(
                    "ValueError",
                    "py:exception",
                    1,
                    "library/exceptions.html#ValueError",
                    None,
                ),
                entry(
                    "str.join",
                    "py:method",
                    1,
                    "library/stdtypes.html#str.join",
                    None,
                ),
                entry(
                    "tut-intro",
                    "std:label",
                    -1,
                    "tutorial/index.html#tut-intro",
                    Some("Introduction"),
                ),
                entry(
                    "tutorial/index",
                    "std:doc",
                    -1,
                    "tutorial/index.html",
                    Some("The Tutorial"),
                ),
            ],
        )
    }

    fn r(domain: &str, role: &str, target: &str) -> Ref {
        Ref {
            domain: domain.into(),
            role: role.into(),
            target: target.into(),
            scope: Vec::new(),
        }
    }

    fn url(found: Option<(String, Option<String>)>) -> String {
        found.expect("no match").0
    }

    #[test]
    fn py_func_matches_function() {
        let invs = Inventories::new(vec![python()]);
        assert_eq!(
            url(resolve(&r("py", "func", "os.path.join"), &invs)),
            "https://docs.python.org/3/library/os.path.html#os.path.join"
        );
        // A role takes only its object types.
        assert_eq!(resolve(&r("py", "class", "os.path.join"), &invs), None);
        assert_eq!(resolve(&r("cpp", "func", "os.path.join"), &invs), None);
    }

    #[test]
    fn py_class_matches_exception() {
        let invs = Inventories::new(vec![python()]);
        assert!(resolve(&r("py", "class", "ValueError"), &invs).is_some());
        assert!(resolve(&r("py", "exc", "ValueError"), &invs).is_some());
    }

    #[test]
    fn scoped_lookup_prefers_the_innermost_scope() {
        let invs = Inventories::new(vec![inv(
            "p",
            "https://p.test/",
            vec![
                entry("f", "py:function", 1, "top.html#f", None),
                entry("a.f", "py:function", 1, "a.html#a.f", None),
                entry("a.b.f", "py:function", 1, "ab.html#a.b.f", None),
            ],
        )]);
        let mut scoped = r("py", "func", "f");
        scoped.scope = vec!["a".into(), "b".into()];
        assert_eq!(url(resolve(&scoped, &invs)), "https://p.test/ab.html#a.b.f");
        scoped.scope = vec!["a".into(), "c".into()];
        assert_eq!(url(resolve(&scoped, &invs)), "https://p.test/a.html#a.f");
        scoped.scope = vec!["z".into()];
        assert_eq!(url(resolve(&scoped, &invs)), "https://p.test/top.html#f");
    }

    #[test]
    fn cpp_scopes_join_with_double_colons() {
        let invs = Inventories::new(vec![inv(
            "c",
            "https://c.test/",
            vec![entry("ns::f", "cpp:function", 1, "f.html#$", None)],
        )]);
        let mut scoped = r("cpp", "func", "f");
        scoped.scope = vec!["ns".into()];
        assert_eq!(url(resolve(&scoped, &invs)), "https://c.test/f.html#$");
    }

    #[test]
    fn labels_compare_lower_cased() {
        let invs = Inventories::new(vec![python()]);
        assert!(resolve(&r("std", "ref", "Tut-Intro"), &invs).is_some());
        // Other names compare as they are.
        assert_eq!(resolve(&r("py", "func", "OS.path.join"), &invs), None);
    }

    #[test]
    fn first_inventory_wins() {
        let invs = Inventories::new(vec![
            inv(
                "one",
                "https://one.test/",
                vec![entry("f", "py:function", 1, "1.html#f", None)],
            ),
            inv(
                "two",
                "https://two.test/",
                vec![entry("f", "py:function", 0, "2.html#f", None)],
            ),
        ]);
        assert_eq!(
            url(resolve(&r("py", "func", "f"), &invs)),
            "https://one.test/1.html#f"
        );
    }

    #[test]
    fn lowest_priority_wins_within_one() {
        let invs = Inventories::new(vec![inv(
            "one",
            "https://one.test/",
            vec![
                entry("f", "py:function", 2, "low.html#f", None),
                entry("f", "py:function", 0, "high.html#f", None),
                entry("f", "py:function", 1, "mid.html#f", None),
            ],
        )]);
        assert_eq!(
            url(resolve(&r("py", "func", "f"), &invs)),
            "https://one.test/high.html#f"
        );
    }

    #[test]
    fn any_matches_every_domain_and_type() {
        let invs = Inventories::new(vec![python()]);
        assert!(resolve(&r("std", "any", "str.join"), &invs).is_some());
        assert!(resolve(&r("std", "any", "TUT-INTRO"), &invs).is_some());
    }

    fn rust() -> Loaded {
        inv(
            "rust",
            "https://rs.test/",
            vec![entry("mycrate::f", "rs:function", 1, "f.html#$", None)],
        )
    }

    #[test]
    fn role_unknown_to_the_table_matches_by_name() {
        // `rs:fn` is not Sphinx's: any `rs` entry of that name will do.
        let invs = Inventories::new(vec![rust()]);
        assert_eq!(
            url(resolve(&r("rs", "fn", "mycrate::f"), &invs)),
            "https://rs.test/f.html#$"
        );
        let mut scoped = r("rs", "fn", "f");
        scoped.scope = vec!["mycrate".into()];
        assert!(resolve(&scoped, &invs).is_some());
        assert_eq!(resolve(&r("py", "fn", "mycrate::f"), &invs), None);
    }

    #[test]
    fn relative_uri_joins_the_base_url() {
        // `$` was expanded when the inventory was read.
        let invs = Inventories::new(vec![inv(
            "python",
            "https://docs.python.org/3",
            vec![
                entry("os", "py:module", 0, "library/os.html#os", None),
                entry(
                    "ext",
                    "py:module",
                    0,
                    "https://elsewhere.test/ext.html",
                    None,
                ),
            ],
        )]);
        assert_eq!(
            url(resolve(&r("py", "mod", "os"), &invs)),
            "https://docs.python.org/3/library/os.html#os"
        );
        assert_eq!(
            url(resolve(&r("py", "mod", "ext"), &invs)),
            "https://elsewhere.test/ext.html"
        );
    }

    // The transform.

    fn pending(domain: &str, role: &str, target: &str, explicit: bool, shown: &str) -> Node {
        PendingReference {
            span: Some(Span::new(3, 9)),
            domain: domain.into(),
            role: role.into(),
            target: target.into(),
            explicit,
            children: vec![text(shown)],
            ..PendingReference::default()
        }
        .into()
    }

    fn role(name: &str, raw: &str) -> Node {
        Custom {
            kind: "role".into(),
            attrs: BTreeMap::from([("name".into(), json!(name)), ("text".into(), json!(raw))]),
            ..Custom::default()
        }
        .into()
    }

    /// `node` in a paragraph, rewritten; the paragraph's children.
    fn rewritten(node: Node) -> Vec<Node> {
        rewritten_with(node, &[python()])
    }

    #[test]
    fn lookups_do_not_scan_the_inventories() {
        // Python's, NumPy's and SciPy's inventories hold over 100k entries
        // together; a page set may hold thousands of references. Scanning
        // every entry per reference took seconds; an index takes
        // milliseconds. The bound is generous for slow machines.
        let entries = (0..100_000)
            .map(|i| entry(&format!("Label {i}"), "std:label", -1, "x.html", None))
            .collect();
        let invs = Inventories::new(vec![inv("big", "https://big.test/", entries)]);
        let start = std::time::Instant::now();
        for i in 0..2_000 {
            let found = resolve(&r("std", "ref", &format!("label {}", i * 50)), &invs);
            assert!(found.is_some(), "label {}", i * 50);
        }
        assert!(
            start.elapsed() < std::time::Duration::from_secs(2),
            "{:?}",
            start.elapsed()
        );
    }

    #[test]
    fn untitled_reference_to_an_entry_without_a_name_shows_its_target() {
        // An untitled `:ref:` from sphinx-addons has no children; the
        // entry has no display name (Sphinx writes `-` for a label
        // without a title). Not an empty link: the target is shown.
        let entries = vec![entry("anon", "std:label", -1, "a.html#anon", None)];
        let pending = PendingReference {
            domain: "std".into(),
            role: "ref".into(),
            target: "anon".into(),
            ..PendingReference::default()
        };
        assert_eq!(
            rewritten_with(pending.into(), &[inv("o", "https://o.test/", entries)]),
            [Node::Link(Link {
                url: "https://o.test/a.html#anon".into(),
                children: vec![text("anon")],
                ..Link::default()
            })]
        );
    }

    fn rewritten_with(node: Node, inventories: &[Loaded]) -> Vec<Node> {
        let mut nodes = vec![
            Paragraph {
                children: vec![node],
                ..Paragraph::default()
            }
            .into(),
        ];
        rewrite(&mut nodes, &Inventories::new(inventories.to_vec()));
        match nodes.remove(0) {
            Node::Paragraph(p) => p.children,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn only_web_urls_are_taken_as_they_are() {
        let invs = Inventories::new(vec![inv(
            "o",
            "https://o.test/",
            vec![
                entry("good", "py:function", 1, "https://cdn.test/g.html", None),
                entry("bad", "py:function", 1, "javascript:alert(1)//://x", None),
            ],
        )]);
        assert_eq!(
            url(resolve(&r("py", "func", "good"), &invs)),
            "https://cdn.test/g.html"
        );
        assert_eq!(resolve(&r("py", "func", "bad"), &invs), None);
    }

    #[test]
    fn references_inside_an_unresolved_one_are_resolved() {
        let outer = PendingReference {
            domain: "py".into(),
            role: "func".into(),
            target: "nowhere".into(),
            children: vec![role("py:func", "os.path.join")],
            ..PendingReference::default()
        };
        let got = rewritten_with(outer.into(), &[python()]);
        let Node::PendingReference(p) = &got[0] else {
            panic!("{got:?}")
        };
        assert!(matches!(p.children[0], Node::Link(_)), "{got:?}");
    }

    fn link(url: &str, children: Vec<Node>) -> Node {
        Link {
            span: Some(Span::new(3, 9)),
            url: url.into(),
            children,
            ..Link::default()
        }
        .into()
    }

    fn code(value: &str) -> Node {
        InlineCode {
            value: value.into(),
            ..InlineCode::default()
        }
        .into()
    }

    #[test]
    fn untitled_ref_gets_the_dispname() {
        assert_eq!(
            rewritten(pending("std", "ref", "tut-intro", false, "tut-intro")),
            [link(
                "https://docs.python.org/3/tutorial/index.html#tut-intro",
                vec![text("Introduction")]
            )]
        );
        assert_eq!(
            rewritten(pending(
                "std",
                "doc",
                "tutorial/index",
                false,
                "tutorial/index"
            )),
            [link(
                "https://docs.python.org/3/tutorial/index.html",
                vec![text("The Tutorial")]
            )]
        );
    }

    #[test]
    fn explicit_ref_keeps_its_children() {
        assert_eq!(
            rewritten(pending("std", "ref", "tut-intro", true, "the intro")),
            [link(
                "https://docs.python.org/3/tutorial/index.html#tut-intro",
                vec![text("the intro")]
            )]
        );
        // Other roles keep theirs too.
        assert_eq!(
            rewritten(pending("py", "func", "os.path.join", false, "join()")),
            [link(
                "https://docs.python.org/3/library/os.path.html#os.path.join",
                vec![text("join()")]
            )]
        );
    }

    #[test]
    fn leftover_role_node_resolves() {
        let got = rewritten(role("py:func", "~os.path.join"));
        assert_eq!(
            got,
            [Link {
                url: "https://docs.python.org/3/library/os.path.html#os.path.join".into(),
                children: vec![code("join()")],
                ..Link::default()
            }
            .into()]
        );
        // A title is shown as written; a leading `.` is trimmed.
        let got = rewritten(role("py:meth", "the join method <.str.join>"));
        assert_eq!(
            got,
            [Link {
                url: "https://docs.python.org/3/library/stdtypes.html#str.join".into(),
                children: vec![text("the join method")],
                ..Link::default()
            }
            .into()]
        );
    }

    #[test]
    fn role_node_of_a_covered_domain_resolves() {
        let got = rewritten_with(role("rs:fn", "~mycrate::f"), &[rust()]);
        assert_eq!(
            got,
            [Link {
                url: "https://rs.test/f.html#$".into(),
                children: vec![code("f")],
                ..Link::default()
            }
            .into()]
        );
    }

    #[test]
    fn unresolved_role_node_becomes_pending() {
        let got = rewritten(role("py:class", "nowhere.Thing"));
        assert_eq!(
            got,
            [PendingReference {
                domain: "py".into(),
                role: "class".into(),
                target: "nowhere.Thing".into(),
                children: vec![code("nowhere.Thing")],
                ..PendingReference::default()
            }
            .into()]
        );
        let got = rewritten(role("std:ref", "Some title <nowhere>"));
        assert_eq!(
            got,
            [PendingReference {
                domain: "std".into(),
                role: "ref".into(),
                target: "nowhere".into(),
                explicit: true,
                children: vec![text("Some title")],
                ..PendingReference::default()
            }
            .into()]
        );
    }

    #[test]
    fn miss_is_left_alone() {
        let node = pending("py", "func", "nowhere", false, "nowhere()");
        assert_eq!(rewritten(node.clone()), [node]);
        // Role nodes of roles not declared are not touched: other
        // plugins' roles, and domains no inventory holds.
        let other = role("kbd", "Ctrl+C");
        assert_eq!(rewritten(other.clone()), [other]);
        let other = role("cpp:func", "f");
        assert_eq!(rewritten(other.clone()), [other]);
    }
}
