//! The roles the plugin declares: a domain pattern (`py:*`) for each
//! domain its inventories hold, so any role of such a domain parses.
//! Turning them into `pending_reference` nodes, and which object types a
//! role takes, is up to the domain's plugin and transform-links.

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
}
