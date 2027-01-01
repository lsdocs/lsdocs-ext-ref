//! lsdocs-ext-ref: links references to objects of other projects through
//! their Sphinx inventories (`objects.inv`), and writes this project's own
//! inventory.
//!
//! At `initialize`, the settings loader also reads every inventory (from
//! disk, the cache or the network: see [`fetch`]); the hook `targets`
//! writes their objects to the `link-targets` collection, against which
//! transform-links resolves pending references, and Sphinx's roles for
//! their domains to the `link-roles` collection, which says what object
//! types each role takes (see [`targets`] and [`roles`]).
//! Exporting, the hooks `objects` and `titles` gather each document's
//! objects and title, and the hook `files` writes `objects.inv` to the
//! host's `files` collection after rendering (see [`export`]).

pub mod export;
pub mod fetch;
pub mod inventory;
pub mod roles;
pub mod settings;
pub mod targets;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use lsdocs_plugin_sdk::doctree::Document;
use lsdocs_plugin_sdk::hooks::{
    Collection, DocumentOutput, Hook, InspectDocument, Priority, ProjectOutput, Rewrite,
    RewriteDocument, RunProject,
};
use lsdocs_plugin_sdk::protocol::{
    Data, Defines, Definition, Diagnostic, FileContent, FileEntry, HookDecl, RoleSyntax, Scope,
    Severity, Stage,
};
use lsdocs_plugin_sdk::{Context, FILES, Kind, PAGES, Plugin, PluginError, PluginResult, Setup};

use crate::export::{Objects, Title};
use crate::settings::Settings;
use crate::targets::{Inventories, LINK_ROLES, LINK_TARGETS};

/// Each document's objects and first heading, written by `objects`.
const OBJECTS: Collection<Objects> = Collection::new("ext-ref-objects");

/// Each document's `title` metadata, written by `titles`.
const TITLES: Collection<Title> = Collection::new("ext-ref-titles");

/// What a session loaded at `initialize`.
#[derive(Debug, Default)]
struct State {
    /// The inventories, in settings order.
    inventories: Arc<Inventories>,
    /// Warnings from loading them, not reported yet.
    warnings: Vec<String>,
    /// A digest of the settings, the inventories and the warnings (the
    /// cache key).
    digest: String,
    /// Whether to write this project's `objects.inv`.
    export: bool,
}

/// The state the builder's closures and the hooks share.
type Shared = Arc<Mutex<State>>;

/// The plugin, as registered with the host.
pub fn plugin() -> Plugin {
    let state: Shared = Arc::default();
    let loader_state = state.clone();
    let key_state = state.clone();
    let defines_state = state.clone();
    Plugin::new("ext-ref", env!("CARGO_PKG_VERSION"))
        .settings(move |config| {
            let loaded = settings::loader(config)?;
            let settings = Settings::from_value(&loaded.settings)?;
            // `.config/` sits next to `lsdocs.toml`, in the project root.
            let root = Path::new(&config.dir)
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .to_path_buf();
            let loaded_state = load(&settings, &root, &fetch::http_fetch);
            if let Ok(mut s) = loader_state.lock() {
                *s = loaded_state;
            }
            Ok(loaded)
        })
        // Domain patterns for `std` and the inventories' domains (known
        // by now: the settings loader ran first), none of them an
        // override: a role another plugin declares by name wins.
        .defines(move |_: &Setup| {
            let inventories = defines_state
                .lock()
                .map(|s| s.inventories.clone())
                .unwrap_or_default();
            Defines {
                roles: inventories
                    .declared()
                    .iter()
                    .map(|name| Definition {
                        syntax: RoleSyntax {
                            name: name.clone(),
                            description: Some(roles::describe(name, inventories.loaded())),
                        },
                        is_override: false,
                    })
                    .collect(),
                ..Defines::default()
            }
        })
        // New inventory contents must not reuse cached results.
        .cache_key(move |_: &Setup| key_state.lock().ok().map(|s| s.digest.clone()))
        .hook(
            // The inventories' objects and Sphinx's roles for their
            // domains, once per build: transform-links resolves pending
            // references against them at a higher priority, after the
            // site's own targets.
            Hook::project("targets", Stage::Edit)
                .writes(&LINK_TARGETS)
                .writes(&LINK_ROLES),
            Targets {
                state: state.clone(),
            },
        )
        .dynamic_hook(
            // Role nodes of the roles declared above become the pending
            // references transform-links resolves (at a higher priority).
            // Early in the stage; a role a plugin converts first
            // (sphinx-addons, apidoc: at the same priority, earlier in
            // the config) is no longer a role node, so it is left alone.
            //
            // It reads every node (`{"node": "*"}`): the domains come from
            // the inventories, and hook declarations cannot depend on the
            // settings yet (lsdocs-plugin-sdk#47), so it cannot read them
            // as `role:<domain>:*` items and is sent every document. The
            // typed builder cannot read every node, hence a dynamic hook.
            HookDecl {
                id: "roles".into(),
                scope: Scope::Document,
                stage: Stage::Edit,
                priority: Priority::EARLY,
                reads: vec![Data::Node("*".into())],
                writes: [Kind::PendingReference, Kind::Text, Kind::InlineCode]
                    .map(|k| Data::Node(k.name().into()))
                    .into(),
                formats: Vec::new(),
            },
            Roles {
                state: state.clone(),
            },
        )
        // Hook declarations cannot depend on the settings, so the export
        // hooks are declared even with `export = false` (they then write
        // nothing). Every page is sent to them, generated ones included.
        // Only for HTML: an inventory says where a website's objects are.
        .hook(
            // A document with none of these kinds defines no object, and
            // its title is its `title` metadata, which `titles` records.
            // The heading's inline content (its text) counts as the
            // heading. Late in the stage, so heading text is final.
            Hook::document("objects", Stage::Edit)
                .formats(&["html"])
                .priority(Priority::LATE)
                .reads_nodes([Kind::ObjectTarget, Kind::Heading])
                .writes(&OBJECTS),
            CollectObjects {
                state: state.clone(),
            },
        )
        .hook(
            // Reads no node kind, so it is sent every document: every page
            // is in the inventory.
            Hook::document("titles", Stage::Edit)
                .formats(&["html"])
                .priority(Priority::LATE)
                .reads_metadata(&["title"])
                .writes(&TITLES),
            CollectTitles {
                state: state.clone(),
            },
        )
        .hook(
            Hook::project("files", Stage::Index)
                .formats(&["html"])
                .reads(&PAGES)
                .reads(&OBJECTS)
                .reads(&TITLES)
                .writes(&FILES),
            Files { state },
        )
}

/// Reads every inventory of `settings`.
fn load(settings: &Settings, root: &Path, fetch: &fetch::Fetch) -> State {
    let now = SystemTime::now();
    let mut inventories = Vec::new();
    let mut warnings = Vec::new();
    for (name, source) in &settings.sphinx_inventories.0 {
        let (inv, mut w) = fetch::load(name, source, root, settings, fetch, now);
        warnings.append(&mut w);
        inventories.push((name.clone(), source.clone(), inv));
    }
    // The warnings too: the `targets` hook reports them, and the host
    // replays a cached result's diagnostics.
    let digest = format!(
        "{:016x}",
        fnv1a(
            format!(
                "{settings:?}
{inventories:?}
{warnings:?}"
            )
            .as_bytes()
        )
    );
    State {
        inventories: Arc::new(Inventories::new(inventories)),
        warnings,
        digest,
        export: settings.export,
    }
}

/// FNV-1a: a digest that stays the same across builds of the plugin.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, &b| {
        (hash ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Whether the session writes `objects.inv`.
fn exporting(state: &Shared) -> bool {
    state.lock().is_ok_and(|s| s.export)
}

/// The `targets` hook: the inventories' objects as `link-targets`
/// entries, and Sphinx's roles for their domains as `link-roles` entries.
/// It reports the loading warnings, as it runs in every build.
struct Targets {
    state: Shared,
}

impl RunProject for Targets {
    async fn run(&self, out: &mut ProjectOutput, ctx: &Context) -> PluginResult<()> {
        let (inventories, warnings) = {
            let state = self
                .state
                .lock()
                .map_err(|_| PluginError::new("ext-ref: the inventories were lost"))?;
            (state.inventories.clone(), state.warnings.clone())
        };
        // As diagnostics of this hook, `-W` counts them and cached builds
        // show them.
        for message in warnings {
            out.diagnostic(Diagnostic {
                severity: Severity::Warning,
                message,
                code: Some("inventory".into()),
                ..Diagnostic::default()
            });
        }
        if !ctx.is_unread(&LINK_TARGETS) {
            for entry in targets::targets(&inventories) {
                out.add(&LINK_TARGETS, entry)?;
            }
        }
        if !ctx.is_unread(&LINK_ROLES) {
            for entry in targets::link_roles(&inventories) {
                out.add(&LINK_ROLES, entry)?;
            }
        }
        Ok(())
    }
}

/// The `roles` hook: declared role nodes become pending references. (A
/// dynamic hook's handler serves every scope; only the document rewrite
/// is declared.)
struct Roles {
    state: Shared,
}

impl RewriteDocument for Roles {
    async fn run(
        &self,
        doc: &mut Document,
        _out: &mut DocumentOutput<Rewrite>,
        _ctx: &Context,
    ) -> PluginResult<()> {
        let inventories = self
            .state
            .lock()
            .map_err(|_| PluginError::new("ext-ref: the inventories were lost"))?
            .inventories
            .clone();
        roles::rewrite(&mut doc.children, inventories.declared());
        Ok(())
    }
}

impl InspectDocument for Roles {
    async fn run(&self, _: &Document, _: &mut DocumentOutput, _: &Context) -> PluginResult<()> {
        Ok(())
    }
}

impl RunProject for Roles {
    async fn run(&self, _: &mut ProjectOutput, _: &Context) -> PluginResult<()> {
        Ok(())
    }
}

/// The `objects` hook: each document's objects and first heading.
struct CollectObjects {
    state: Shared,
}

impl InspectDocument for CollectObjects {
    async fn run(
        &self,
        doc: &Document,
        out: &mut DocumentOutput,
        _ctx: &Context,
    ) -> PluginResult<()> {
        if !exporting(&self.state) {
            return Ok(());
        }
        out.add(&OBJECTS, export::objects(doc))
    }
}

/// The `titles` hook: each document's `title` metadata.
struct CollectTitles {
    state: Shared,
}

impl InspectDocument for CollectTitles {
    async fn run(
        &self,
        doc: &Document,
        out: &mut DocumentOutput,
        _ctx: &Context,
    ) -> PluginResult<()> {
        if !exporting(&self.state) {
            return Ok(());
        }
        out.add(&TITLES, export::title(doc))
    }
}

/// Each entry's value by the document it was written for.
fn by_source<T: Clone>(entries: &[lsdocs_plugin_sdk::EntryOf<T>]) -> BTreeMap<String, T> {
    entries
        .iter()
        .filter_map(|e| Some((e.source.clone()?, e.value.clone())))
        .collect()
}

/// The `files` hook: writes `objects.inv` to the `files` collection after
/// rendering (through the stash, if the session has one).
struct Files {
    state: Shared,
}

impl RunProject for Files {
    async fn run(&self, out: &mut ProjectOutput, ctx: &Context) -> PluginResult<()> {
        if !exporting(&self.state) {
            return Ok(());
        }
        let pages: Vec<_> = ctx
            .entries(&PAGES)?
            .iter()
            .map(|e| e.value.clone())
            .collect();
        let titles = by_source(&ctx.entries(&TITLES)?);
        let objects = by_source(&ctx.entries(&OBJECTS)?);
        let project = ctx.project();
        let inv = export::inventory(
            project.name.as_deref().unwrap_or_default(),
            project.version.as_deref().unwrap_or_default(),
            &titles,
            &objects,
            &pages,
        );
        let bytes = inventory::write(&inv);
        let content = if ctx.stash().dir().is_some() {
            ctx.stash().write("objects.inv", &bytes)?.0
        } else {
            FileContent::Bytes(bytes)
        };
        out.add(&FILES, FileEntry::new("objects.inv", content))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;
    use crate::inventory::{Entry, Inventory};
    use lsdocs_plugin_sdk::doctree::{
        Document, Heading, InlineCode, Node, ObjectTarget, Paragraph, PendingReference, text,
    };
    use lsdocs_plugin_sdk::protocol::{
        CollectionParams, ConfigInfo, FormatInfo, HookDecl, HookProjectParams, HookProjectResult,
        InitializeParams, LogLevel, RenderedPage, Scope,
    };
    use lsdocs_plugin_sdk::{BoxFuture, Event, EventSink, testing};
    use serde_json::json;
    use std::path::PathBuf;

    /// A project in a fresh directory, with an `ext-ref` instance named
    /// `refs` whose settings are `settings`.
    fn project(tag: &str, settings: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "lsdocs-ext-ref-plugin-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let file = root.join(".config/lsdocs/refs/settings.toml");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, settings).unwrap();
        root
    }

    /// Writes an inventory with one `py:function` named `name`.
    fn write_inventory(path: &Path, name: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let inv = Inventory {
            project: "Other".into(),
            version: "1".into(),
            entries: vec![Entry {
                name: name.into(),
                domain: "py".into(),
                objtype: "function".into(),
                priority: 1,
                uri: format!("api.html#{name}"),
                dispname: None,
            }],
            skipped: 0,
        };
        std::fs::write(path, inventory::write(&inv)).unwrap();
    }

    const LOCAL: &str = "[sphinx-inventories.other]\nurl = \"https://other.test/\"\ninventory = \"inv/other.inv\"\n";

    fn setup(plugin: &Plugin, root: &Path) -> Setup {
        testing::setup(
            plugin,
            InitializeParams {
                config: ConfigInfo {
                    dir: root.join(".config").to_string_lossy().into_owned(),
                    name: "refs".into(),
                },
                ..InitializeParams::default()
            },
        )
    }

    fn doc_with(node: Node) -> Document {
        let mut doc = Document::new("index.md");
        doc.children.push(node);
        doc
    }

    fn pending(target: &str) -> Node {
        PendingReference {
            domain: "py".into(),
            role: "func".into(),
            target: target.into(),
            children: vec![text(target)],
            ..PendingReference::default()
        }
        .into()
    }

    #[tokio::test]
    async fn writes_link_targets_from_a_local_inventory() {
        let root = project("local", LOCAL);
        write_inventory(&root.join("inv/other.inv"), "other.f");
        let plugin = plugin();
        let setup = setup(&plugin, &root);
        let run = testing::run(
            &plugin,
            &testing::context(&setup),
            vec![doc_with(pending("other.f"))],
        )
        .await
        .unwrap();
        let _ = std::fs::remove_dir_all(&root);
        // Written once per build (a project hook), not per document; the
        // document itself is left to transform-links.
        let entries = run.entries("link-targets");
        assert_eq!(entries.len(), 1, "{entries:?}");
        assert_eq!(entries[0].source, None);
        assert_eq!(
            entries[0].value,
            json!({
                "domain": "py",
                "kind": "function",
                "name": "other.f",
                "target": { "url": "https://other.test/api.html#other.f" },
                "title": null,
                "priority": 1,
            })
        );
        assert_eq!(run.documents[0].0.children, [pending("other.f")]);
    }

    #[tokio::test]
    async fn role_nodes_of_inventory_domains_become_pending_references() {
        let root = project("roles", LOCAL);
        write_inventory(&root.join("inv/other.inv"), "other.f");
        let plugin = plugin();
        let setup = setup(&plugin, &root);
        let role = |name: &str| -> Node {
            lsdocs_plugin_sdk::doctree::Role {
                name: name.into(),
                text: "other.f".into(),
                ..Default::default()
            }
            .into()
        };
        let mut doc = Document::new("index.md");
        doc.children = vec![role("py:func"), role("cpp:func")];
        let out = testing::run_hooks_in(&plugin, &testing::context(&setup), vec![doc])
            .await
            .unwrap();
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(
            out[0].0.children,
            [
                PendingReference {
                    domain: "py".into(),
                    role: "func".into(),
                    target: "other.f".into(),
                    children: vec![
                        InlineCode {
                            value: "other.f()".into(),
                            ..InlineCode::default()
                        }
                        .into()
                    ],
                    ..PendingReference::default()
                }
                .into(),
                // No inventory holds `cpp`: not declared, left alone.
                role("cpp:func"),
            ]
        );
    }

    /// Writes an inventory holding `entries` (`domain:objtype`, name),
    /// each at `api.html#<name>`.
    fn write_entries(path: &Path, entries: &[(&str, &str)]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let inv = Inventory {
            project: "Other".into(),
            version: "1".into(),
            entries: entries
                .iter()
                .map(|(kind, name)| {
                    let (domain, objtype) = kind.split_once(':').unwrap();
                    Entry {
                        name: (*name).into(),
                        domain: domain.into(),
                        objtype: objtype.into(),
                        priority: 1,
                        uri: format!("api.html#{name}"),
                        dispname: None,
                    }
                })
                .collect(),
            skipped: 0,
        };
        std::fs::write(path, inventory::write(&inv)).unwrap();
    }

    /// A `link-roles` entry as JSON.
    fn link_role(domain: &str, role: &str, kinds: &[&str], domains: &[&str]) -> serde_json::Value {
        json!({ "domain": domain, "role": role, "kinds": kinds, "domains": domains })
    }

    #[tokio::test]
    async fn writes_sphinx_roles_for_inventory_domains() {
        let root = project("link-roles", LOCAL);
        write_inventory(&root.join("inv/other.inv"), "other.f");
        let plugin = plugin();
        let setup = setup(&plugin, &root);
        let run = testing::run(&plugin, &testing::context(&setup), Vec::new())
            .await
            .unwrap();
        let _ = std::fs::remove_dir_all(&root);
        // Every `py` row of Sphinx's tables, once per build; no `c` row:
        // no inventory holds `c`.
        let entries = run.entries("link-roles");
        assert!(entries.iter().all(|e| e.source.is_none()), "{entries:?}");
        let values: Vec<_> = entries.into_iter().map(|e| e.value).collect();
        let py = |role: &str, kinds: &[&str]| link_role("py", role, kinds, &["py"]);
        assert_eq!(
            values,
            [
                py(
                    "func",
                    &["function", "method", "classmethod", "staticmethod"]
                ),
                py(
                    "meth",
                    &["function", "method", "classmethod", "staticmethod"]
                ),
                py("class", &["class", "exception"]),
                py("exc", &["exception", "class"]),
                py("attr", &["attribute", "property", "method"]),
                py("data", &["data"]),
                py("const", &["data", "attribute"]),
                py("mod", &["module"]),
                py("type", &["type"]),
                py(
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
                    ]
                ),
            ]
        );
    }

    /// Where transform-links' resolver links `reference`, in a project
    /// with an inventory holding `inventory`, the link targets
    /// `targets` of other plugins and the `link-roles` entries `roles`
    /// (written by a language plugin, before ext-ref's).
    async fn resolved(
        tag: &str,
        inventory: &[(&str, &str)],
        targets: Vec<serde_json::Value>,
        roles: Vec<serde_json::Value>,
        reference: PendingReference,
    ) -> Option<String> {
        use lsdocs_plugin_sdk::protocol::{Entry as Delivered, HookDocumentParams};
        let root = project(tag, LOCAL);
        write_entries(&root.join("inv/other.inv"), inventory);
        let ext_ref = plugin();
        let setup = setup(&ext_ref, &root);
        let run = testing::run(&ext_ref, &testing::context(&setup), Vec::new())
            .await
            .unwrap();
        let _ = std::fs::remove_dir_all(&root);
        let other = |value| Delivered {
            from: "apidoc".into(),
            source: None,
            value,
        };
        let links = lsdocs_transform_links::plugin();
        let setup = Setup::with_settings(InitializeParams::default(), json!({}));
        let ctx = testing::context(&setup);
        for (name, mut entries) in [("link-targets", targets), ("link-roles", roles)] {
            let mut entries: Vec<_> = entries.drain(..).map(other).collect();
            entries.extend(run.entries(name));
            links
                .collection(
                    CollectionParams {
                        name: name.into(),
                        entries,
                        format: FormatInfo::default(),
                    },
                    &ctx,
                )
                .await
                .unwrap();
        }
        let result = links
            .hook_document(
                HookDocumentParams {
                    hook: "resolve".into(),
                    document: doc_with(reference.into()),
                    format: FormatInfo::default(),
                },
                &ctx,
            )
            .await
            .unwrap();
        match &result.document?.children[..] {
            [Node::Link(link)] => Some(link.url.clone()),
            _ => None,
        }
    }

    fn reference(domain: &str, role: &str, target: &str) -> PendingReference {
        PendingReference {
            domain: domain.into(),
            role: role.into(),
            target: target.into(),
            children: vec![text(target)],
            ..PendingReference::default()
        }
    }

    #[tokio::test]
    async fn py_func_reaches_an_inventory_method_with_python_configured() {
        // The `link-roles` entries apidoc-python writes for these roles.
        let python = || {
            vec![
                link_role(
                    "py",
                    "func",
                    &["function", "method", "classmethod", "staticmethod"],
                    &["py"],
                ),
                link_role("py", "attr", &["attribute", "property"], &["py"]),
            ]
        };
        let inventory = [("py:method", "other.C.m")];
        let at = |tag, role| async move {
            resolved(
                tag,
                &inventory,
                Vec::new(),
                python(),
                reference("py", role, "other.C.m"),
            )
            .await
        };
        // apidoc-python's `func` and the inventory's both take any
        // callable: united, they reach the inventory's methods.
        assert_eq!(
            at("py-func", "func").await.as_deref(),
            Some("https://other.test/api.html#other.C.m")
        );
        // The other way round: Sphinx's `py:attr` takes methods, which
        // apidoc-python's does not; the union keeps them.
        assert_eq!(
            at("py-attr", "attr").await.as_deref(),
            Some("https://other.test/api.html#other.C.m")
        );
    }

    #[tokio::test]
    async fn py_func_and_meth_reach_inventory_callables_alone() {
        // Without apidoc-python, `func` and `meth` are one role taking any
        // callable, as the Python plugin's are.
        let inventory = [
            ("py:function", "other.f"),
            ("py:method", "other.C.m"),
            ("py:classmethod", "other.C.c"),
            ("py:staticmethod", "other.C.s"),
        ];
        for role in ["func", "meth"] {
            for (_, name) in inventory {
                let tag = format!("alone-{role}-{}", name.replace('.', "-"));
                assert_eq!(
                    resolved(
                        &tag,
                        &inventory,
                        Vec::new(),
                        Vec::new(),
                        reference("py", role, name)
                    )
                    .await,
                    Some(format!("https://other.test/api.html#{name}")),
                    "{role} {name}"
                );
            }
        }
    }

    #[tokio::test]
    async fn c_and_cpp_roles_reach_what_sphinx_lets_them() {
        // Each (inventory object type, role): Sphinx's C and C++ domains
        // let the role reach the object; none is the role's own name.
        let cases = [
            ("c:var", "c", "data"),
            ("c:member", "c", "data"),
            ("c:function", "c", "type"),
            ("cpp:functionParam", "cpp", "var"),
            ("cpp:templateParam", "cpp", "class"),
            ("cpp:templateParam", "cpp", "type"),
            ("cpp:class", "cpp", "struct"),
        ];
        for (kind, domain, role) in cases {
            let tag = format!("{domain}-{role}-{}", kind.replace(':', "-"));
            assert_eq!(
                resolved(
                    &tag,
                    &[(kind, "x")],
                    Vec::new(),
                    Vec::new(),
                    reference(domain, role, "x")
                )
                .await
                .as_deref(),
                Some("https://other.test/api.html#x"),
                "{domain}:{role} to {kind}"
            );
        }
    }

    #[tokio::test]
    async fn js_func_reaches_a_js_inventory_with_ts_configured() {
        // apidoc-typescript's `js:func` searches `ts`, then `js`; a name
        // only a Sphinx JavaScript inventory holds is still reached.
        let ts = vec![link_role(
            "js",
            "func",
            &["function", "class"],
            &["ts", "js"],
        )];
        let ts_target = json!({
            "domain": "ts",
            "kind": "function",
            "name": "mine",
            "target": { "document": "api/ts.md", "anchor": "ts.mine" },
        });
        assert_eq!(
            resolved(
                "js-func",
                &[("js:function", "theirs")],
                vec![ts_target],
                ts,
                reference("js", "func", "theirs"),
            )
            .await
            .as_deref(),
            Some("https://other.test/api.html#theirs")
        );
        // Without the TypeScript plugin, Sphinx's `js:func` takes it.
        assert_eq!(
            resolved(
                "js-func-alone",
                &[("js:function", "theirs")],
                Vec::new(),
                Vec::new(),
                reference("js", "func", "theirs"),
            )
            .await
            .as_deref(),
            Some("https://other.test/api.html#theirs")
        );
    }

    #[test]
    fn declares_the_domains_of_its_inventories() {
        let root = project("syntax", LOCAL);
        write_inventory(&root.join("inv/other.inv"), "other.f");
        let plugin = plugin();
        let caps = plugin.capabilities_for(&setup(&plugin, &root));
        let _ = std::fs::remove_dir_all(&root);
        let roles: Vec<_> = caps
            .defines
            .roles
            .iter()
            .map(|r| r.syntax.name.as_str())
            .collect();
        assert_eq!(roles, ["std:*", "py:*"]);
    }

    #[test]
    fn declarations_have_descriptions() {
        let root = project("descriptions", LOCAL);
        write_inventory(&root.join("inv/other.inv"), "other.f");
        let plugin = plugin();
        let defines = plugin.capabilities_for(&setup(&plugin, &root)).defines;
        let _ = std::fs::remove_dir_all(&root);
        assert!(!defines.roles.is_empty(), "no roles declared");
        let missing: Vec<String> = defines
            .roles
            .iter()
            .filter(|r| r.syntax.description.as_deref().is_none_or(str::is_empty))
            .map(|r| format!("role `{}`", r.syntax.name))
            .collect();
        assert!(missing.is_empty(), "no description: {}", missing.join(", "));
    }

    #[test]
    fn cache_key_follows_the_inventory_contents() {
        let root = project("key", LOCAL);
        let key = |name: &str| {
            write_inventory(&root.join("inv/other.inv"), name);
            let plugin = plugin();
            let setup = setup(&plugin, &root);
            plugin.capabilities_for(&setup).cache.expect("cacheable")
        };
        let (a, a_again, b) = (key("a.f"), key("a.f"), key("b.f"));
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(a, a_again);
        assert_ne!(a, b);
    }

    fn with_project(mut setup: Setup) -> Setup {
        setup.params.project.name = Some("My Project".into());
        setup.params.project.version = Some("2.1".into());
        // Not the project's name.
        setup.params.site.title = Some("My Docs".into());
        setup
    }

    /// Two documents: `index.md` (title "Home", a label `Intro` shown as
    /// "Introduction") and `guide.md` (title "Guide", `pkg.f`).
    fn two_documents() -> Vec<Document> {
        let mut index = Document::new("index.md");
        index.metadata.insert("title".into(), json!("Home"));
        index.children.push(
            ObjectTarget {
                id: "intro".into(),
                domain: "std".into(),
                kind: "label".into(),
                name: "Intro".into(),
                display: Some("Introduction".into()),
                ..ObjectTarget::default()
            }
            .into(),
        );
        let mut guide = Document::new("guide.md");
        guide.metadata.insert("title".into(), json!("Guide"));
        guide.children.push(
            Paragraph {
                children: vec![
                    ObjectTarget {
                        id: "pkg-f".into(),
                        domain: "py".into(),
                        kind: "function".into(),
                        name: "pkg.f".into(),
                        ..ObjectTarget::default()
                    }
                    .into(),
                ],
                ..Paragraph::default()
            }
            .into(),
        );
        // No page is rendered for this one.
        let mut draft = Document::new("draft.md");
        draft.children.push(
            ObjectTarget {
                id: "g".into(),
                domain: "py".into(),
                kind: "function".into(),
                name: "pkg.g".into(),
                ..ObjectTarget::default()
            }
            .into(),
        );
        vec![index, guide, draft]
    }

    fn page(source: &str, path: &str) -> RenderedPage {
        RenderedPage {
            source: source.into(),
            path: path.into(),
            ..RenderedPage::default()
        }
    }

    /// The hook `id` in `hooks`.
    fn hook<'a>(hooks: &'a [HookDecl], id: &str) -> &'a HookDecl {
        hooks.iter().find(|h| h.id == id).unwrap()
    }

    /// Runs the hook `files` after rendering `pages`, as the host does:
    /// the `pages` collection first.
    async fn files(plugin: &Plugin, ctx: &Context, pages: Vec<RenderedPage>) -> HookProjectResult {
        let entries = pages
            .iter()
            .map(|p| lsdocs_plugin_sdk::protocol::Entry {
                from: "lsdocs".into(),
                source: Some(p.source.clone()),
                value: serde_json::to_value(p).unwrap(),
            })
            .collect();
        plugin
            .collection(
                CollectionParams {
                    name: "pages".into(),
                    entries,
                    format: FormatInfo::default(),
                },
                ctx,
            )
            .await
            .unwrap();
        plugin
            .hook_project(
                HookProjectParams {
                    hook: "files".into(),
                    ..HookProjectParams::default()
                },
                ctx,
            )
            .await
            .unwrap()
    }

    /// The `files` entries of `result`, with their contents (read from
    /// the stash of `ctx`).
    fn written(result: &HookProjectResult, ctx: &Context) -> Vec<(String, Vec<u8>)> {
        result
            .entries
            .get("files")
            .into_iter()
            .flatten()
            .map(|v| {
                let f: FileEntry = serde_json::from_value(v.clone()).unwrap();
                let bytes = ctx
                    .stash()
                    .read(&lsdocs_plugin_sdk::shape::File(f.content))
                    .unwrap();
                (f.path, bytes)
            })
            .collect()
    }

    /// Runs a build of [`two_documents`] with `settings`; the files the
    /// plugin writes after rendering, with their contents.
    async fn export(tag: &str, settings: &str) -> Vec<(String, Vec<u8>)> {
        let root = project(tag, settings);
        let plugin = plugin();
        let mut setup = with_project(setup(&plugin, &root));
        setup.params.stash = root.join("stash").to_string_lossy().into_owned();
        let ctx = testing::context(&setup);
        testing::run_hooks_in(&plugin, &ctx, two_documents())
            .await
            .unwrap();
        let pages = vec![
            page("guide.md", "guide.html"),
            page("index.md", "index.html"),
        ];
        let result = files(&plugin, &ctx, pages).await;
        let written = written(&result, &ctx);
        // Through the stash.
        assert!(
            result
                .entries
                .get("files")
                .is_none_or(|f| f.iter().all(|v| v["content"].get("stash").is_some())),
            "{:?}",
            result.entries
        );
        let _ = std::fs::remove_dir_all(&root);
        written
    }

    #[tokio::test]
    async fn export_writes_objects_and_documents() {
        let files = export("export", "").await;
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].0, "objects.inv");
        let inv = inventory::parse(&files[0].1).unwrap();
        assert_eq!(inv.project, "My Project");
        assert_eq!(inv.version, "2.1");
        let found = |domain: &str, objtype: &str, name: &str| {
            inv.entries
                .iter()
                .find(|e| e.domain == domain && e.objtype == objtype && e.name == name)
                .unwrap_or_else(|| panic!("no {domain}:{objtype} {name} in {:#?}", inv.entries))
                .clone()
        };
        let f = found("py", "function", "pkg.f");
        assert_eq!(
            (f.uri.as_str(), f.priority, f.dispname),
            ("guide.html#pkg-f", 1, None)
        );
        // Labels are lower-cased, as Sphinx writes them.
        let label = found("std", "label", "intro");
        assert_eq!(label.uri, "index.html#intro");
        assert_eq!(label.priority, -1);
        assert_eq!(label.dispname.as_deref(), Some("Introduction"));
        let doc = found("std", "doc", "guide");
        assert_eq!((doc.uri.as_str(), doc.priority), ("guide.html", -1));
        assert_eq!(doc.dispname.as_deref(), Some("Guide"));
        assert_eq!(
            found("std", "doc", "index").dispname.as_deref(),
            Some("Home")
        );
        // A document with no page adds nothing.
        assert!(
            !inv.entries
                .iter()
                .any(|e| e.name.contains("draft") || e.name == "pkg.g")
        );
        assert_eq!(inv.entries.len(), 4, "{:#?}", inv.entries);
    }

    #[tokio::test]
    async fn export_false_writes_nothing() {
        assert!(export("no-export", "export = false\n").await.is_empty());
    }

    #[test]
    fn capabilities_ask_for_the_pages() {
        let root = project("render-all", "");
        let plugin = plugin();
        let caps = plugin.capabilities_for(&setup(&plugin, &root));
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(caps.render, None);
        let files = hook(&caps.hooks, "files");
        assert_eq!((files.scope, files.stage), (Scope::Project, Stage::Index));
        assert!(files.reads.contains(&PAGES.data()));
        assert!(files.writes.contains(&FILES.data()));
        // Exporting, it collects from every document: each has a page.
        let titles = hook(&caps.hooks, "titles");
        assert_eq!(titles.scope, Scope::Document);
        assert!(
            titles.node_filter().is_empty(),
            "{:?}",
            titles.node_filter()
        );
    }

    /// Records the log lines a plugin sends.
    #[derive(Default)]
    struct Recorder(Mutex<Vec<(LogLevel, String)>>);

    impl EventSink for Recorder {
        fn send(&self, event: Event) -> BoxFuture<'_, ()> {
            if let Event::Log(log) = event {
                self.0.lock().unwrap().push((log.level, log.message));
            }
            Box::pin(async {})
        }
    }

    #[tokio::test]
    async fn a_bad_inventory_is_told_in_every_format() {
        // As diagnostics, `-W` counts them and a fully cached build still
        // shows them; with `export = false` and no references too.
        let root = project(
            "warn",
            "export = false
[sphinx-inventories.gone]
url = \"https://gone.test/\"
inventory = \"missing.inv\"
",
        );
        let plugin = plugin();
        let setup = setup(&plugin, &root);
        let recorder = Arc::new(Recorder::default());
        let ctx = Context::new(recorder.clone(), &setup);
        let docs = vec![doc_with(pending("a")), Document::new("b.md")];
        testing::run_hooks_in(&plugin, &ctx, docs).await.unwrap();
        for name in ["html", "pdf"] {
            let params = HookProjectParams {
                hook: "targets".into(),
                format: FormatInfo {
                    name: name.into(),
                    ..FormatInfo::default()
                },
            };
            let result = plugin.hook_project(params, &ctx).await.unwrap();
            assert_eq!(result.diagnostics.len(), 1, "{:?}", result.diagnostics);
            let d = &result.diagnostics[0];
            assert_eq!(d.severity, Severity::Warning);
            assert!(
                d.message
                    .starts_with("inventory `gone`: cannot read missing.inv"),
                "{d:?}"
            );
        }
        // Once: not with the files too.
        let result = files(&plugin, &ctx, Vec::new()).await;
        assert!(written(&result, &ctx).is_empty());
        assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
        let _ = std::fs::remove_dir_all(&root);
        // Not logged as well.
        let lines = recorder.0.lock().unwrap().clone();
        assert!(lines.is_empty(), "{lines:?}");
    }

    #[test]
    fn objects_reads_heading_text_after_rewriters() {
        // Hooks that rewrite heading text run at the default priority or
        // lower, so `objects` records the final text.
        let root = project("late", LOCAL);
        let plugin = plugin();
        let caps = plugin.capabilities_for(&setup(&plugin, &root));
        let _ = std::fs::remove_dir_all(&root);
        let objects = caps.hooks.iter().find(|h| h.id == "objects").unwrap();
        assert!(objects.priority >= lsdocs_plugin_sdk::Priority::LATE);
        assert!(caps.hooks.iter().all(|h| {
            !serde_json::to_string(&h.reads)
                .unwrap()
                .contains("documents")
        }),);
    }

    #[test]
    fn declares_hooks() {
        let root = project("declares", LOCAL);
        write_inventory(&root.join("inv/other.inv"), "other.f");
        let plugin = plugin();
        let caps = plugin.capabilities_for(&setup(&plugin, &root));
        let _ = std::fs::remove_dir_all(&root);
        let objects = json!({ "record": {
            "heading": { "optional": "string" },
            "objects": { "list": { "record": {
                "id": "string",
                "domain": "string",
                "kind": "string",
                "name": "string",
                "display": { "optional": "string" },
            } } },
        } });
        let titles = json!({ "record": { "title": { "optional": "string" } } });
        assert_eq!(
            serde_json::to_value(&caps.hooks).unwrap(),
            json!([
                {
                    "id": "targets",
                    "scope": "project",
                    "stage": "edit",
                    "reads": [],
                    "writes": [{ "collection": { "name": "link-targets", "shape": { "record": {
                        "domain": "string",
                        "kind": "string",
                        "name": "string",
                        "target": "target",
                        "title": { "optional": "inline" },
                        "priority": { "optional": "integer" },
                    } } } }, { "collection": { "name": "link-roles", "shape": { "record": {
                        "domain": "string",
                        "role": "string",
                        "kinds": { "list": "string" },
                        "domains": { "list": "string" },
                    } } } }],
                },
                {
                    "id": "roles",
                    "scope": "document",
                    "stage": "edit",
                    "priority": 300,
                    "reads": [{ "node": "*" }],
                    "writes": [
                        { "node": "pending_reference" },
                        { "node": "text" },
                        { "node": "inline_code" },
                    ],
                },
                {
                    "id": "objects",
                    "scope": "document",
                    "stage": "edit",
                    "reads": [
                        { "node": "object_target" },
                        { "node": "heading" },
                    ],
                    "priority": 700,
                    "writes": [{ "collection": { "name": "ext-ref-objects", "shape": objects } }],
                    "formats": ["html"],
                },
                {
                    "id": "titles",
                    "scope": "document",
                    "stage": "edit",
                    "priority": 700,
                    "reads": [{ "metadata": "title" }],
                    "writes": [{ "collection": { "name": "ext-ref-titles", "shape": titles } }],
                    "formats": ["html"],
                },
                {
                    "id": "files",
                    "scope": "project",
                    "stage": "index",
                    "reads": [
                        { "collection": { "name": "pages", "shape": { "record": {
                            "source": "source",
                            "path": "output-path",
                            "metadata": { "map": "any" },
                        } } } },
                        { "collection": { "name": "ext-ref-objects", "shape": objects } },
                        { "collection": { "name": "ext-ref-titles", "shape": titles } },
                    ],
                    "writes": [{ "collection": { "name": "files", "shape": { "record": {
                        "path": "output-path",
                        "content": "file",
                        "base": { "optional": { "enum": ["outside"] } },
                    } } } }],
                    "formats": ["html"],
                },
            ])
        );
        assert_eq!(
            serde_json::to_value(&caps.defines).unwrap(),
            json!({
                "roles": [
                    {
                        "name": "std:*",
                        "description": "References a `std` object (label, document, \
                            term, ...).\n\nContent: the object's name, or `title <name>`.",
                    },
                    {
                        "name": "py:*",
                        "description": "References a `py` object here or in the inventory \
                            `other`.\n\nContent: the object's name, or `title <name>`.",
                    },
                ],
            })
        );
    }

    #[tokio::test]
    async fn pages_objects_is_not_sent_still_count() {
        // `plain.md` has no object and no heading, so only `titles` is
        // sent it; `headed.md` is titled by its first heading.
        let root = project("unsent", "");
        let plugin = plugin();
        let setup = with_project(setup(&plugin, &root));
        let ctx = testing::context(&setup);
        let mut plain = Document::new("plain.md");
        plain.metadata.insert("title".into(), json!("Plain"));
        plain.children.push(
            Paragraph {
                children: vec![text("Just text.")],
                ..Paragraph::default()
            }
            .into(),
        );
        let mut headed = Document::new("headed.md");
        headed.children.push(
            Heading {
                level: 1,
                children: vec![
                    text("Headed "),
                    InlineCode {
                        value: "x".into(),
                        ..InlineCode::default()
                    }
                    .into(),
                ],
                ..Heading::default()
            }
            .into(),
        );
        let bare = Document::new("bare.md");
        testing::run_hooks_in(&plugin, &ctx, vec![plain, headed, bare])
            .await
            .unwrap();
        let pages = vec![
            page("bare.md", "bare.html"),
            page("headed.md", "headed.html"),
            page("plain.md", "plain.html"),
        ];
        let result = files(&plugin, &ctx, pages).await;
        let _ = std::fs::remove_dir_all(&root);
        let inv = inventory::parse(&written(&result, &ctx)[0].1).unwrap();
        let docs: Vec<_> = inv
            .entries
            .iter()
            .map(|e| {
                (
                    e.domain.as_str(),
                    e.objtype.as_str(),
                    e.name.as_str(),
                    e.uri.as_str(),
                    e.dispname.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            docs,
            [
                ("std", "doc", "bare", "bare.html", None),
                ("std", "doc", "headed", "headed.html", Some("Headed x")),
                ("std", "doc", "plain", "plain.html", Some("Plain")),
            ]
        );
    }
}
