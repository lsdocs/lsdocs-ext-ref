//! The inventories' objects as `link-targets` entries: transform-links
//! resolves `pending_reference` nodes against them (local targets first,
//! then external ones like these, by priority); and Sphinx's roles for
//! the inventories' domains as `link-roles` entries, which say what
//! object types each role takes.

use lsdocs_plugin_sdk::Shape;
use lsdocs_plugin_sdk::doctree::{LinkTarget, text};
use lsdocs_plugin_sdk::hooks::Collection;
use lsdocs_plugin_sdk::shape::{Inline, Target};
use serde::{Deserialize, Serialize};

use crate::inventory::Inventory;
use crate::roles;
use crate::settings::Source;

/// A loaded inventory: its name in the settings, where it is, and its
/// entries.
pub type Loaded = (String, Source, Inventory);

/// The loaded inventories, with the roles they declare.
#[derive(Debug, Default)]
pub struct Inventories {
    loaded: Vec<Loaded>,
    declared: Vec<String>,
}

impl Inventories {
    /// Takes `loaded` (in settings order).
    pub fn new(loaded: Vec<Loaded>) -> Self {
        let declared = roles::declared_roles(&loaded);
        Self { loaded, declared }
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

/// The `link-targets` collection, defined by transform-links (which reads
/// it); this plugin writes the inventories' objects to it.
pub const LINK_TARGETS: Collection<LinkTargetEntry> = Collection::new("link-targets");

/// One entry of [`LINK_TARGETS`], in the shape transform-links reads.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Shape)]
pub struct LinkTargetEntry {
    /// The domain: `py`, `cpp`, ..., `std`.
    pub domain: String,
    /// The object type within the domain: `function`, `label`, ...
    pub kind: String,
    /// The name references use.
    pub name: String,
    /// Where it is: always an external URL (`url`).
    pub target: Target,
    /// What an untitled reference to it shows: the entry's display name,
    /// if it has one.
    pub title: Option<Inline>,
    /// The inventory's priority (the lowest number wins).
    pub priority: Option<i64>,
}

/// The `link-roles` collection, defined by transform-links (which reads
/// it); this plugin writes Sphinx's roles for its inventories' domains to
/// it. Entries for one domain and role are united, so a language plugin's
/// entry for the same role widens Sphinx's instead of hiding it.
pub const LINK_ROLES: Collection<LinkRoleEntry> = Collection::new("link-roles");

/// One entry of [`LINK_ROLES`], in the shape transform-links reads: one
/// role of one domain.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Shape)]
pub struct LinkRoleEntry {
    /// The domain the role is written with: `py`, `js`, ...
    pub domain: String,
    /// The role without its domain: `func`.
    pub role: String,
    /// The object types (`link-targets` entry `kind`s) it takes; empty
    /// takes any.
    pub kinds: Vec<String>,
    /// The domains it searches, in order.
    pub domains: Vec<String>,
}

/// The `link-roles` entries of the inventories: each row of
/// [`roles::SPHINX_ROLES`] whose domain some inventory holds, in the
/// table's order, searching its own domain.
pub fn link_roles(inventories: &Inventories) -> Vec<LinkRoleEntry> {
    let held = |domain: &str| {
        inventories
            .loaded
            .iter()
            .any(|(_, _, inv)| inv.entries.iter().any(|e| e.domain == domain))
    };
    roles::SPHINX_ROLES
        .iter()
        .filter(|(domain, _, _)| held(domain))
        .map(|(domain, role, kinds)| LinkRoleEntry {
            domain: (*domain).to_owned(),
            role: (*role).to_owned(),
            kinds: kinds.iter().map(|k| (*k).to_owned()).collect(),
            domains: vec![(*domain).to_owned()],
        })
        .collect()
}

/// The `link-targets` entries of the inventories, in settings order then
/// inventory order. An entry whose URI is refused (an absolute one that is
/// not an `http` or `https` URL) is left out.
pub fn targets(inventories: &Inventories) -> Vec<LinkTargetEntry> {
    inventories
        .loaded
        .iter()
        .flat_map(|(_, source, inv)| {
            inv.entries.iter().filter_map(|e| {
                Some(LinkTargetEntry {
                    domain: e.domain.clone(),
                    kind: e.objtype.clone(),
                    name: e.name.clone(),
                    target: Target(LinkTarget {
                        url: Some(join(&source.url, &e.uri)?),
                        ..LinkTarget::default()
                    }),
                    title: e.dispname.as_deref().map(|d| Inline(vec![text(d)])),
                    priority: Some(i64::from(e.priority)),
                })
            })
        })
        .collect()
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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;
    use crate::inventory::Entry;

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

    fn url(e: &LinkTargetEntry) -> &str {
        e.target.0.url.as_deref().unwrap()
    }

    #[test]
    fn entries_are_external_targets() {
        let invs = Inventories::new(vec![inv(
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
                    "tut-intro",
                    "std:label",
                    -1,
                    "tutorial/index.html#tut-intro",
                    Some("Introduction"),
                ),
            ],
        )]);
        assert_eq!(
            targets(&invs),
            [
                LinkTargetEntry {
                    domain: "py".into(),
                    kind: "function".into(),
                    name: "os.path.join".into(),
                    target: Target(LinkTarget {
                        url: Some(
                            "https://docs.python.org/3/library/os.path.html#os.path.join".into()
                        ),
                        ..LinkTarget::default()
                    }),
                    title: None,
                    priority: Some(1),
                },
                LinkTargetEntry {
                    domain: "std".into(),
                    kind: "label".into(),
                    name: "tut-intro".into(),
                    target: Target(LinkTarget {
                        url: Some("https://docs.python.org/3/tutorial/index.html#tut-intro".into()),
                        ..LinkTarget::default()
                    }),
                    title: Some(Inline(vec![text("Introduction")])),
                    priority: Some(-1),
                },
            ]
        );
    }

    #[test]
    fn inventories_keep_settings_order() {
        let invs = Inventories::new(vec![
            inv(
                "a",
                "https://a.test",
                vec![entry("f", "py:function", 1, "f.html", None)],
            ),
            inv(
                "b",
                "https://b.test",
                vec![entry("f", "py:function", 1, "f.html", None)],
            ),
        ]);
        let urls: Vec<_> = targets(&invs).iter().map(|e| url(e).to_owned()).collect();
        assert_eq!(urls, ["https://a.test/f.html", "https://b.test/f.html"]);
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
        let found = targets(&invs);
        assert_eq!(
            url(&found[0]),
            "https://docs.python.org/3/library/os.html#os"
        );
        assert_eq!(url(&found[1]), "https://elsewhere.test/ext.html");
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
        let found = targets(&invs);
        assert_eq!(found.len(), 1);
        assert_eq!(
            (found[0].name.as_str(), url(&found[0])),
            ("good", "https://cdn.test/g.html")
        );
    }
}
