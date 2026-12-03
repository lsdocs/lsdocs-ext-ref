//! This project's own inventory: what the collect pass gathers from each
//! document, and the `objects.inv` written from it after rendering.

use std::collections::HashMap;

use lsdocs_plugin_sdk::doctree::{Document, Node};
use lsdocs_plugin_sdk::protocol::RenderedPage;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::inventory::{Entry, Inventory};

/// What one document adds to the inventory.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Collected {
    /// The document's title ("" for none).
    title: String,
    /// The objects it defines.
    objects: Vec<Object>,
}

/// One `ObjectTarget`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Object {
    id: String,
    domain: String,
    kind: String,
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    display: Option<String>,
}

/// What one document adds to the inventory: its title and the objects it
/// defines (every `ObjectTarget`, at any depth).
pub fn collect(doc: &Document) -> Value {
    let objects = doc
        .children
        .iter()
        .flat_map(Node::descendants)
        .filter_map(|node| match node {
            Node::ObjectTarget(o) => Some(Object {
                id: o.id.clone(),
                domain: o.domain.clone(),
                kind: o.kind.clone(),
                name: o.name.clone(),
                display: o.display.clone(),
            }),
            _ => None,
        })
        .collect();
    let collected = Collected {
        title: doc.title().unwrap_or_default(),
        objects,
    };
    serde_json::to_value(collected).unwrap_or_default()
}

/// The inventory of the collected documents (a map from each document's
/// source to its [`collect`]ed data) that have a rendered page:
///
/// - each object, at `<page>#<id>`, priority 1 (`-1` for labels and terms,
///   whose names are lower-cased, as Sphinx writes them);
/// - each document as `std:doc`, named by its source without the
///   extension, at `<page>`, priority -1, shown as its title.
///
/// Entries follow the pages' order (sorted by source).
pub fn inventory(
    project: &str,
    version: &str,
    collected: &Value,
    pages: &[RenderedPage],
) -> Inventory {
    let by_source: HashMap<&str, Collected> = collected
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(source, data)| Some((source.as_str(), Collected::deserialize(data).ok()?)))
        .collect();
    let mut entries = Vec::new();
    for page in pages {
        let Some(doc) = by_source.get(page.source.as_str()) else {
            continue;
        };
        entries.push(Entry {
            name: without_extension(&page.source).to_owned(),
            domain: "std".into(),
            objtype: "doc".into(),
            priority: -1,
            uri: page.path.clone(),
            dispname: (!doc.title.is_empty()).then(|| doc.title.clone()),
        });
        for o in &doc.objects {
            let lower = o.domain == "std" && matches!(o.kind.as_str(), "label" | "term");
            entries.push(Entry {
                name: if lower {
                    o.name.to_lowercase()
                } else {
                    o.name.clone()
                },
                domain: o.domain.clone(),
                objtype: o.kind.clone(),
                priority: if lower { -1 } else { 1 },
                uri: format!("{}#{}", page.path, o.id),
                dispname: o.display.clone(),
            });
        }
    }
    Inventory {
        project: project.to_owned(),
        version: version.to_owned(),
        entries,
        skipped: 0,
    }
}

/// `guide/intro.md` -> `guide/intro`.
fn without_extension(source: &str) -> &str {
    let name_start = source.rfind('/').map_or(0, |i| i + 1);
    match source[name_start..].rfind('.') {
        Some(dot) if dot > 0 => &source[..name_start + dot],
        _ => source,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn document_names_drop_the_extension_only() {
        assert_eq!(without_extension("guide/intro.md"), "guide/intro");
        assert_eq!(without_extension("a.b/c"), "a.b/c");
        assert_eq!(without_extension(".hidden"), ".hidden");
        assert_eq!(without_extension("x.tar.rst"), "x.tar");
    }
}
