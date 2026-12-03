//! Which inventory object types each role takes: Sphinx's tables (the
//! `object_types` of its domains, read the other way round), plus the
//! compatibility entries intersphinx adds.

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

/// The object types `domain:role` takes: Sphinx's table, else the role's
/// own name. `any` takes every type, so it is not listed here (see
/// [`crate::resolve::resolve`]).
pub fn objtypes<'a>(domain: &str, role: &'a str) -> Vec<&'a str> {
    TABLE
        .iter()
        .find(|(d, r, _)| *d == domain && *r == role)
        .map_or_else(|| vec![role], |(_, _, types)| types.to_vec())
}

/// The roles the plugin declares as syntax, `<domain>:<role>`: every role
/// of the table, except the `std` ones `sphinx-addons` owns. `std:ref`,
/// `std:doc` and `std:term` are declared, so a project without
/// `sphinx-addons` can still write them.
pub fn declared_roles() -> Vec<String> {
    TABLE
        .iter()
        .filter(|(d, r, _)| *d != "std" || matches!(*r, "ref" | "doc" | "term"))
        .map(|(d, r, _)| format!("{d}:{r}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_roles_take_their_own_name() {
        assert_eq!(objtypes("py", "func"), ["function"]);
        assert_eq!(objtypes("rust", "fn"), ["fn"]);
    }

    #[test]
    fn declared_roles_leave_sphinx_addons_its_std_roles() {
        let roles = declared_roles();
        for role in [
            "py:func",
            "cpp:class",
            "js:mod",
            "std:ref",
            "std:doc",
            "std:term",
        ] {
            assert!(roles.iter().any(|r| r == role), "{role} missing");
        }
        for role in ["std:option", "std:envvar", "std:numref"] {
            assert!(!roles.iter().any(|r| r == role), "{role} declared");
        }
    }
}
