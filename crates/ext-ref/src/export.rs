//! This project's own inventory: what the `objects` and `titles` hooks
//! gather from each document, and the `objects.inv` written from it after
//! rendering.

use std::collections::BTreeMap;

use lsdocs_plugin_sdk::Shape;
use lsdocs_plugin_sdk::doctree::{Document, Node, plain_text};
use lsdocs_plugin_sdk::protocol::RenderedPage;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::inventory::{Entry, Inventory};

/// What one document adds to the inventory besides its page and title:
/// the objects it defines, and the text of its first heading (its title
/// when it has no `title` metadata). Written by the `objects` hook.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Shape)]
#[serde(default)]
pub struct Objects {
    /// The plain text of the document's first heading, if it has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    heading: Option<String>,
    /// The objects it defines.
    objects: Vec<Object>,
}

/// One document's `title` metadata, if it is a string. Written by the
/// `titles` hook, for every document: so it also lists the documents.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Shape)]
#[serde(default)]
pub struct Title {
    /// The `title` metadata.
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<String>,
}

/// One `ObjectTarget`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Shape)]
#[serde(default)]
struct Object {
    id: String,
    domain: String,
    kind: String,
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    display: Option<String>,
}

/// What `doc` defines (every `ObjectTarget`, at any depth) and the text
/// of its first heading.
pub fn objects(doc: &Document) -> Objects {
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
    // As `Document::title` finds it when there is no `title` metadata.
    let heading = doc.descendants().find_map(|n| match n {
        Node::Heading(h) => Some(plain_text(&h.children)),
        _ => None,
    });
    Objects { heading, objects }
}

/// `doc`'s `title` metadata, if it is a string.
pub fn title(doc: &Document) -> Title {
    Title {
        title: doc
            .metadata
            .get("title")
            .and_then(Value::as_str)
            .map(str::to_owned),
    }
}

/// The inventory of the documents that have a rendered page, from every
/// document's [`Title`] (the documents) and the [`Objects`] of those that
/// have any (maps from each document's source to its value):
///
/// - each object, at `<page>#<id>`, priority 1 (`-1` for labels and terms,
///   whose names are lower-cased, as Sphinx writes them);
/// - each document as `std:doc`, named by its source without the
///   extension, at `<page>`, priority -1, shown as its title (its `title`
///   metadata, else its first heading's text).
///
/// Entries follow the pages' order (sorted by source).
pub fn inventory(
    project: &str,
    version: &str,
    titles: &BTreeMap<String, Title>,
    objects: &BTreeMap<String, Objects>,
    pages: &[RenderedPage],
) -> Inventory {
    let none = Objects::default();
    let mut entries = Vec::new();
    for page in pages {
        let source = page.source.as_str();
        // A document that neither hook saw was not collected (every
        // document is sent to `titles`, so this is only defensive).
        let (title, doc) = match (titles.get(source), objects.get(source)) {
            (None, None) => continue,
            (title, doc) => (title, doc.unwrap_or(&none)),
        };
        let title = title
            .and_then(|t| t.title.clone())
            .or_else(|| doc.heading.clone())
            .unwrap_or_default();
        entries.push(Entry {
            name: without_extension(&page.source).to_owned(),
            domain: "std".into(),
            objtype: "doc".into(),
            priority: -1,
            uri: page.path.clone(),
            dispname: (!title.is_empty()).then_some(title),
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
