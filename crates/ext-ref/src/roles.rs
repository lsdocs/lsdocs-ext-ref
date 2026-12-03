//! The roles the plugin declares, and which inventory object types a role
//! takes.
//!
//! The plugin declares a domain pattern (`py:*`) for each domain its
//! inventories hold, so any role of such a domain parses. Sphinx's tables
//! (the `object_types` of its domains, read the other way round, plus the
//! compatibility entries intersphinx adds) narrow what its roles match;
//! any other role matches an entry of its domain by name alone.

use crate::resolve::Loaded;

/// Every Python object type.
const PY_ALL: &[&str] = &[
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
];

/// `(domain, role, object types)`.
const TABLE: &[(&str, &str, &[&str])] = &[
    // Python
    ("py", "func", &["function"]),
    ("py", "meth", &["method", "classmethod", "staticmethod"]),
    ("py", "class", &["class", "exception"]),
    ("py", "exc", &["exception", "class"]),
    // Properties were stored as `py:method` before Sphinx 2.1.
    ("py", "attr", &["attribute", "property", "method"]),
    ("py", "data", &["data"]),
    ("py", "const", &["data", "attribute"]),
    ("py", "mod", &["module"]),
    ("py", "type", &["type"]),
    ("py", "obj", PY_ALL),
    // C
    ("c", "func", &["function"]),
    ("c", "member", &["member", "var", "functionParam"]),
    ("c", "var", &["member", "var", "functionParam"]),
    ("c", "macro", &["macro"]),
    ("c", "struct", &["struct"]),
    ("c", "union", &["union"]),
    ("c", "enum", &["enum"]),
    ("c", "enumerator", &["enumerator"]),
    ("c", "type", &["type", "struct", "union", "enum"]),
    // C++ (structs are stored as classes)
    ("cpp", "func", &["function"]),
    ("cpp", "member", &["member"]),
    ("cpp", "var", &["member"]),
    ("cpp", "class", &["class"]),
    ("cpp", "struct", &["class"]),
    ("cpp", "union", &["union"]),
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
        ],
    ),
    ("cpp", "concept", &["concept"]),
    // Not Sphinx's: lsdocs' apidoc documents namespaces.
    ("c", "namespace", &["namespace"]),
    ("cpp", "namespace", &["namespace"]),
    // JavaScript
    ("js", "func", &["function", "class"]),
    ("js", "meth", &["method"]),
    ("js", "class", &["class"]),
    ("js", "data", &["data"]),
    ("js", "attr", &["attribute"]),
    ("js", "mod", &["module"]),
    // reStructuredText
    ("rst", "dir", &["directive", "directive:option"]),
    ("rst", "role", &["role"]),
    // Standard
    ("std", "ref", &["label"]),
    ("std", "numref", &["label"]),
    ("std", "keyword", &["keyword", "label"]),
    ("std", "doc", &["doc"]),
    ("std", "term", &["term"]),
    // Options were stored as `std:option` before Sphinx 1.6.
    ("std", "option", &["cmdoption", "option"]),
    ("std", "envvar", &["envvar"]),
    ("std", "confval", &["confval"]),
    ("std", "token", &["token"]),
];

/// The object types `domain:role` takes, if Sphinx's table narrows them;
/// `None` takes any type of the domain. (`any` takes every domain too: see
/// [`crate::resolve::resolve`].)
pub fn objtypes(domain: &str, role: &str) -> Option<&'static [&'static str]> {
    TABLE
        .iter()
        .find(|(d, r, _)| *d == domain && *r == role)
        .map(|(_, _, types)| *types)
}

/// The roles the plugin declares as syntax: `std:ref`, `std:doc` and
/// `std:term` (so a project without `sphinx-addons` can write them), then
/// `<domain>:*` for each other domain the inventories hold, sorted. `std`
/// gets no pattern: its other roles are `sphinx-addons`'. A role another
/// plugin declares by name (apidoc's `py:func`) wins over a pattern.
pub fn declared_roles(inventories: &[Loaded]) -> Vec<String> {
    let domains: std::collections::BTreeSet<&str> = inventories
        .iter()
        .flat_map(|(_, _, inv)| inv.entries.iter().map(|e| e.domain.as_str()))
        .filter(|d| *d != "std")
        .collect();
    ["std:ref", "std:doc", "std:term"]
        .into_iter()
        .map(str::to_owned)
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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;
    use crate::inventory::{Entry, Inventory};
    use crate::settings::Source;

    #[test]
    fn known_roles_narrow_the_types() {
        assert_eq!(objtypes("py", "func"), Some(&["function"][..]));
        assert_eq!(objtypes("cpp", "namespace"), Some(&["namespace"][..]));
        assert_eq!(objtypes("c", "namespace"), Some(&["namespace"][..]));
    }

    #[test]
    fn other_roles_take_any_type() {
        assert_eq!(objtypes("rs", "fn"), None);
        assert_eq!(objtypes("py", "nonsense"), None);
    }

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
        assert_eq!(declared_roles(&[]), ["std:ref", "std:doc", "std:term"]);
        let invs = [loaded(&["py", "std", "py"]), loaded(&["rs"])];
        assert_eq!(
            declared_roles(&invs),
            ["std:ref", "std:doc", "std:term", "py:*", "rs:*"]
        );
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
}
