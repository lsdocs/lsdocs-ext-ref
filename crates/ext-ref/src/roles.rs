//! The roles the plugin declares: a domain pattern (`py:*`) for each
//! domain its inventories hold, so any role of such a domain parses;
//! turning their role nodes into the `pending_reference` nodes
//! transform-links resolves; and Sphinx's role tables ([`SPHINX_ROLES`]),
//! which say what object types each role takes: the plugin writes the
//! rows of its inventories' domains to the `link-roles` collection (see
//! [`crate::targets::link_roles`]).

use std::collections::BTreeMap;

use lsdocs_plugin_sdk::doctree::{InlineCode, Node, PendingReference, Role, Text};

use crate::targets::Loaded;

/// Python's callables. `py:func` and `py:meth` both take any of them, as
/// apidoc-python's do: Sphinx itself finds a method through `py:func`.
const PY_CALLABLES: &[&str] = &["function", "method", "classmethod", "staticmethod"];

/// `(domain, role, kinds)`: the object types each role takes, from
/// Sphinx's domains (`py`, `c`, `cpp`, `js`, `rst`), except that `py:func`
/// and `py:meth` take every callable. C++ structs are stored as classes.
pub const SPHINX_ROLES: &[(&str, &str, &[&str])] = &[
    // Python
    ("py", "func", PY_CALLABLES),
    ("py", "meth", PY_CALLABLES),
    ("py", "class", &["class", "exception"]),
    ("py", "exc", &["exception", "class"]),
    ("py", "attr", &["attribute", "property", "method"]),
    ("py", "data", &["data"]),
    ("py", "const", &["data", "attribute"]),
    ("py", "mod", &["module"]),
    ("py", "type", &["type"]),
    (
        "py",
        "obj",
        &[
            "function",
            "data",
            "class",
            "exception",
            "method",
            "classmethod",
            "staticmethod",
            "attribute",
            "property",
            "module",
            "type",
        ],
    ),
    // C: every role of Sphinx's C domain, with the object types it takes
    ("c", "func", &["function"]),
    ("c", "member", &["member", "var", "functionParam"]),
    ("c", "var", &["member", "var", "functionParam"]),
    ("c", "data", &["member", "var", "functionParam"]),
    ("c", "macro", &["macro"]),
    ("c", "struct", &["struct"]),
    ("c", "union", &["union"]),
    ("c", "enum", &["enum"]),
    ("c", "enumerator", &["enumerator"]),
    (
        "c",
        "type",
        &["type", "function", "struct", "union", "enum"],
    ),
    // C++: every role of Sphinx's C++ domain but `any` (structs are
    // stored as classes; template parameters are reached as their kind of
    // name)
    ("cpp", "func", &["function"]),
    ("cpp", "class", &["class", "templateParam"]),
    ("cpp", "struct", &["class", "templateParam"]),
    ("cpp", "union", &["union", "templateParam"]),
    (
        "cpp",
        "member",
        &["member", "functionParam", "templateParam"],
    ),
    ("cpp", "var", &["member", "functionParam", "templateParam"]),
    ("cpp", "concept", &["concept"]),
    ("cpp", "enum", &["enum", "enum-struct", "enum-class"]),
    ("cpp", "enumerator", &["enumerator"]),
    (
        "cpp",
        "type",
        &[
            "type",
            "class",
            "union",
            "function",
            "enum",
            "enum-struct",
            "enum-class",
            "templateParam",
        ],
    ),
    // JavaScript
    ("js", "func", &["function", "class"]),
    ("js", "meth", &["method"]),
    ("js", "attr", &["attribute"]),
    ("js", "mod", &["module"]),
    // reStructuredText
    ("rst", "dir", &["directive", "directive:option"]),
];

/// The roles the plugin declares as syntax: the pattern `std:*` (so a
/// project without `sphinx-addons` can write `std:ref`, `std:doc`,
/// `std:term`, ...), then `<domain>:*` for each other domain the
/// inventories hold, sorted. A role another plugin declares by name wins
/// over a pattern: sphinx-addons' `std:ref` and apidoc's `py:func` need no
/// override.
pub fn declared_roles(inventories: &[Loaded]) -> Vec<String> {
    let domains: std::collections::BTreeSet<&str> = inventories
        .iter()
        .flat_map(|(_, _, inv)| inv.entries.iter().map(|e| e.domain.as_str()))
        .filter(|d| *d != "std")
        .collect();
    std::iter::once("std:*".to_owned())
        .chain(domains.into_iter().map(|d| format!("{d}:*")))
        .collect()
}

/// The description of the declared role pattern `pattern` (`py:*`), for
/// editors: what it refers to, and which inventories hold that domain.
pub fn describe(pattern: &str, inventories: &[Loaded]) -> String {
    let domain = pattern.strip_suffix(":*").unwrap_or(pattern);
    let names: Vec<String> = inventories
        .iter()
        .filter(|(_, _, inv)| inv.entries.iter().any(|e| e.domain == domain))
        .map(|(name, _, _)| format!("`{name}`"))
        .collect();
    let what = if domain == "std" {
        "a `std` object (label, document, term, ...)".to_owned()
    } else {
        format!("a `{domain}` object")
    };
    let from = match names.len() {
        0 => String::new(),
        1 => format!(" here or in the inventory {}", names.join("")),
        _ => format!(" here or in the inventories {}", names.join(", ")),
    };
    format!("References {what}{from}.\n\nContent: the object's name, or `title <name>`.")
}

/// Whether the declarations cover the role `name`: by name, or by a
/// domain pattern.
pub fn covers(declared: &[String], name: &str) -> bool {
    declared.iter().any(|d| {
        d == name
            || d.strip_suffix(":*").is_some_and(|domain| {
                name.strip_prefix(domain)
                    .and_then(|rest| rest.strip_prefix(':'))
                    .is_some_and(|role| !role.is_empty())
            })
    })
}

/// Replaces the role nodes `declared` covers in `nodes` (and below) with
/// pending references. A role node another plugin turned into a pending
/// reference first is no longer a role node, so it is left alone.
pub fn rewrite(nodes: &mut [Node], declared: &[String]) {
    for node in nodes.iter_mut() {
        if let Node::Role(r) = node
            && let Some(pending) = pending(r, declared)
        {
            *node = Node::PendingReference(pending);
            continue;
        }
        if let Some(children) = node.children_mut() {
            rewrite(children, declared);
        }
    }
}

fn separator(domain: &str) -> &'static str {
    match domain {
        "c" | "cpp" | "rs" => "::",
        _ => ".",
    }
}

/// A role node of a declared role, as the pending reference it stands
/// for: `title <target>` split, `~` showing the last name only, a leading
/// `.` trimmed. An untitled `std:ref`, `std:doc` or `std:term` has no
/// children, so the resolver shows the target's title.
pub fn pending(r: &Role, declared: &[String]) -> Option<PendingReference> {
    if !covers(declared, &r.name) {
        return None;
    }
    let (domain, role) = r.name.split_once(':')?;
    let (title, target) = split_title(&r.text);
    let (short, target) = match target.strip_prefix('~') {
        Some(rest) => (true, rest),
        None => (false, target.as_str()),
    };
    let target = target.trim_start_matches('.').to_owned();
    let explicit = title.is_some();
    let std = domain == "std";
    let children = match title {
        Some(title) => vec![Node::Text(Text {
            span: None,
            value: title,
        })],
        None if std && matches!(role, "ref" | "doc" | "term") => Vec::new(),
        None => {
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
            vec![if std || shown.contains(' ') {
                Node::Text(Text {
                    span: None,
                    value: shown,
                })
            } else {
                Node::InlineCode(InlineCode {
                    span: None,
                    value: shown,
                })
            }]
        }
    };
    Some(PendingReference {
        span: r.span,
        domain: domain.to_owned(),
        role: role.to_owned(),
        target,
        scope: Vec::new(),
        explicit,
        attrs: BTreeMap::new(),
        children,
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
    use crate::inventory::{Entry, Inventory};
    use crate::settings::Source;

    fn loaded(domains: &[&str]) -> Loaded {
        let entries = domains
            .iter()
            .map(|d| Entry {
                name: "x".into(),
                domain: (*d).into(),
                objtype: "function".into(),
                priority: 1,
                uri: "x.html".into(),
                dispname: None,
            })
            .collect();
        (
            "i".into(),
            Source {
                url: "https://i.test/".into(),
                inventory: None,
            },
            Inventory {
                entries,
                ..Inventory::default()
            },
        )
    }

    #[test]
    fn declared_roles_follow_the_inventories() {
        assert_eq!(declared_roles(&[]), ["std:*"]);
        let invs = [loaded(&["py", "std", "py"]), loaded(&["rs"])];
        assert_eq!(declared_roles(&invs), ["std:*", "py:*", "rs:*"]);
    }

    #[test]
    fn descriptions_name_the_inventories() {
        let invs = [loaded(&["py"])];
        assert_eq!(
            describe("py:*", &invs),
            "References a `py` object here or in the inventory `i`.\n\n\
             Content: the object's name, or `title <name>`."
        );
        assert!(describe("std:*", &invs).starts_with("References a `std` object (label"));
    }

    #[test]
    fn patterns_cover_their_domain() {
        let declared = ["std:ref".to_owned(), "py:*".to_owned()];
        assert!(covers(&declared, "std:ref"));
        assert!(covers(&declared, "py:func"));
        assert!(!covers(&declared, "std:doc"));
        assert!(!covers(&declared, "cpp:func"));
        assert!(!covers(&declared, "py:"));
        assert!(!covers(&declared, "kbd"));
    }

    fn role(name: &str, text: &str) -> Node {
        Role {
            name: name.into(),
            text: text.into(),
            ..Role::default()
        }
        .into()
    }

    fn code(value: &str) -> Node {
        InlineCode {
            span: None,
            value: value.into(),
        }
        .into()
    }

    fn rewritten(node: Node) -> Vec<Node> {
        let mut nodes = vec![node];
        rewrite(&mut nodes, &["std:*".to_owned(), "py:*".to_owned()]);
        nodes
    }

    fn reference(role: &str, target: &str, explicit: bool, children: Vec<Node>) -> Node {
        let (domain, role) = role.split_once(':').unwrap();
        PendingReference {
            domain: domain.into(),
            role: role.into(),
            target: target.into(),
            explicit,
            children,
            ..PendingReference::default()
        }
        .into()
    }

    #[test]
    fn declared_role_nodes_become_pending_references() {
        assert_eq!(
            rewritten(role("py:func", "~os.path.join")),
            [reference(
                "py:func",
                "os.path.join",
                false,
                vec![code("join()")]
            )]
        );
        // A title is shown as written; a leading `.` is trimmed.
        assert_eq!(
            rewritten(role("py:meth", "the join method <.str.join>")),
            [reference(
                "py:meth",
                "str.join",
                true,
                vec![lsdocs_plugin_sdk::doctree::text("the join method")]
            )]
        );
        // Untitled: the resolver shows the target's title.
        assert_eq!(
            rewritten(role("std:ref", "tut-intro")),
            [reference("std:ref", "tut-intro", false, Vec::new())]
        );
    }

    #[test]
    fn other_roles_and_references_are_left_alone() {
        for node in [
            role("cpp:func", "f"),
            role("kbd", "Ctrl"),
            reference("py:func", "f", false, vec![code("f()")]),
        ] {
            assert_eq!(rewritten(node.clone()), [node]);
        }
    }
}
