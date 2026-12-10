//! The roles the plugin declares: a domain pattern (`py:*`) for each
//! domain its inventories hold, so any role of such a domain parses; and
//! turning their role nodes into the `pending_reference` nodes
//! transform-links resolves (which object types a role takes is
//! transform-links' table).

use std::collections::BTreeMap;

use lsdocs_plugin_sdk::doctree::{InlineCode, Node, PendingReference, Role, Text};

use crate::targets::Loaded;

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
