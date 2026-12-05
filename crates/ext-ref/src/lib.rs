//! lsdocs-ext-ref: links references to objects of other projects through
//! their Sphinx inventories (`objects.inv`), and writes this project's own
//! inventory.
//!
//! At `initialize`, the settings loader also reads every inventory (from
//! disk, the cache or the network: see [`fetch`]); the hook `apply`
//! resolves pending references and role nodes against them (see
//! [`resolve`]). Exporting, the hooks `objects` and `titles` gather each
//! document's objects and title, and `objects.inv` is written after
//! rendering by the hook `files` (see [`export`]).

pub mod export;
pub mod fetch;
pub mod inventory;
pub mod resolve;
pub mod roles;
pub mod settings;

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use lsdocs_plugin_sdk::doctree::Document;
use lsdocs_plugin_sdk::hooks::{
    DocumentOutput, Hook, InspectDocument, PerDocument, ProjectOutput, Rewrite, RewriteDocument,
    RunProject, Whole,
};
use lsdocs_plugin_sdk::protocol::{
    Defines, Definition, Diagnostic, OutputFile, RenderedPage, RoleSyntax, Severity, Stage,
};
use lsdocs_plugin_sdk::{Context, Kind, Plugin, PluginError, PluginResult, Setup};

use crate::export::{Objects, Title};
use crate::resolve::Inventories;
use crate::settings::Settings;

/// Each document's objects and first heading, written by `objects`.
const OBJECTS: PerDocument<Objects> = PerDocument::new("ext-ref-objects");

/// Each document's `title` metadata, written by `titles`.
const TITLES: PerDocument<Title> = PerDocument::new("ext-ref-titles");

/// The rendered pages, the host's export to `assemble` hooks.
const PAGES: Whole<Vec<RenderedPage>> = Whole::new("pages");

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
        // The roles of the inventories' domains (known by now: the
        // settings loader ran first), none of them an override.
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
                        syntax: RoleSyntax { name: name.clone() },
                        is_override: false,
                    })
                    .collect(),
                ..Defines::default()
            }
        })
        // New inventory contents must not reuse cached results.
        .cache_key(move |_: &Setup| key_state.lock().ok().map(|s| s.digest.clone()))
        // Hook declarations cannot depend on the settings, so the export
        // hooks are declared even with `export = false` (they then export
        // nothing). Both read `documents`, so generated pages are listed.
        .hook(
            // A document with none of these kinds defines no object, and
            // its title is its `title` metadata, which `titles` records.
            // The heading's inline content (its text) counts as the
            // heading.
            Hook::document("objects", Stage::Resolve)
                .reads_nodes([Kind::ObjectTarget, Kind::Heading])
                .reads_documents()
                .writes_export(&OBJECTS),
            CollectObjects {
                state: state.clone(),
            },
        )
        .hook(
            // Reads no node kind, so it is sent every document: every page
            // is in the inventory.
            Hook::document("titles", Stage::Resolve)
                .reads_metadata(&["title"])
                .reads_documents()
                .writes_export(&TITLES),
            CollectTitles {
                state: state.clone(),
            },
        )
        .hook(
            // A document without these kinds has nothing to resolve. Role
            // nodes become pending references, and resolved ones links
            // (showing an inventory's display name as text, a role's
            // target as text or inline code).
            //
            // `after`: it runs after `objects`, as the legacy collect pass
            // ran before it: it rewrites the inline content of headings,
            // whose text `objects` reads. After sphinx-addons, as the
            // README asks: it must see only the role nodes sphinx-addons
            // left, and resolve the pending references sphinx-addons
            // makes. And after transform-links' `apply`, the order of the
            // usual configuration: local labels win over inventories, and
            // transform-links collects headings before this rewrites them.
            // Data flow alone would put it before both: sphinx-addons'
            // `collect` reads the role nodes this rewrites, and
            // transform-links' `collect` the links it writes.
            Hook::document("apply", Stage::Resolve)
                .reads_nodes([Kind::PendingReference])
                .reads_custom(&["role"])
                .reads_documents()
                .writes_nodes([
                    Kind::PendingReference,
                    Kind::Link,
                    Kind::Text,
                    Kind::InlineCode,
                ])
                .writes_custom(&["role"])
                .after("ext-ref/objects")
                .after("sphinx-addons/*")
                .after("transform-links/apply"),
            Apply {
                state: state.clone(),
            },
        )
        .hook(
            // Writes no export or document, only files.
            Hook::project("files", Stage::Assemble)
                .reads_export(&PAGES)
                .reads_export(&OBJECTS)
                .reads_export(&TITLES)
                .writes_nothing(),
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
    // The warnings too: the `files` hook reports them, and the host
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
        out.export(&OBJECTS, export::objects(doc))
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
        out.export(&TITLES, export::title(doc))
    }
}

/// The `apply` hook: resolves references against the inventories.
struct Apply {
    state: Shared,
}

impl RewriteDocument for Apply {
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
        resolve::rewrite(&mut doc.children, &inventories);
        Ok(())
    }
}

/// The `files` hook: writes `objects.inv` after rendering, and reports
/// the loading warnings.
struct Files {
    state: Shared,
}

impl RunProject for Files {
    async fn run(&self, out: &mut ProjectOutput, ctx: &Context) -> PluginResult<()> {
        let (export, warnings) = {
            let state = self
                .state
                .lock()
                .map_err(|_| PluginError::new("ext-ref: the collected objects were lost"))?;
            (state.export, state.warnings.clone())
        };
        // The loading warnings, every build: as diagnostics of this hook,
        // `-W` counts them and cached builds show them.
        for message in warnings {
            out.diagnostic(Diagnostic {
                severity: Severity::Warning,
                message,
                code: Some("inventory".into()),
                ..Diagnostic::default()
            });
        }
        if !export {
            return Ok(());
        }
        let pages = ctx.read(&PAGES)?;
        let titles = ctx.read(&TITLES)?;
        let objects = ctx.read(&OBJECTS)?;
        let project = ctx.project();
        let inv = export::inventory(
            project.name.as_deref().unwrap_or_default(),
            project.version.as_deref().unwrap_or_default(),
            &titles,
            &objects,
            &pages,
        );
        out.file(OutputFile {
            path: "objects.inv".into(),
            output: inventory::write(&inv),
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;
    use crate::inventory::{Entry, Inventory};
    use lsdocs_plugin_sdk::doctree::{
        Document, Heading, InlineCode, Link, Node, ObjectTarget, Paragraph, PendingReference, text,
    };
    use lsdocs_plugin_sdk::protocol::{
        ConfigInfo, Data, ExportParams, HookDecl, HookProjectParams, HookProjectResult,
        InitializeParams, LogLevel, Scope,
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
    async fn resolves_against_a_local_inventory() {
        let root = project("local", LOCAL);
        write_inventory(&root.join("inv/other.inv"), "other.f");
        let plugin = plugin();
        let setup = setup(&plugin, &root);
        let out = testing::run_hooks_in(
            &plugin,
            &testing::context(&setup),
            vec![doc_with(pending("other.f"))],
        )
        .await
        .unwrap();
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(
            out[0].0.children,
            [Node::Link(Link {
                url: "https://other.test/api.html#other.f".into(),
                children: vec![text("other.f")],
                ..Link::default()
            })]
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
        assert_eq!(roles, ["std:ref", "std:doc", "std:term", "py:*"]);
    }

    #[test]
    fn without_export_only_references_are_transformed() {
        let root = project(
            "no-export-nodes",
            "export = false
",
        );
        let plugin = plugin();
        let caps = plugin.capabilities_for(&setup(&plugin, &root));
        let _ = std::fs::remove_dir_all(&root);
        let apply = hook(&caps.hooks, "apply");
        assert_eq!(apply.node_filter(), ["pending_reference", "custom:role"]);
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
    /// the `pages` export first.
    async fn files(plugin: &Plugin, ctx: &Context, pages: Vec<RenderedPage>) -> HookProjectResult {
        let value = serde_json::to_value(&pages).unwrap();
        plugin
            .export(
                ExportParams {
                    name: "pages".into(),
                    value,
                },
                ctx,
            )
            .await
            .unwrap();
        plugin
            .hook_project(
                HookProjectParams {
                    hook: "files".into(),
                },
                ctx,
            )
            .await
            .unwrap()
    }

    /// Runs a build of [`two_documents`] with `settings`; the files the
    /// plugin writes after rendering.
    async fn export(tag: &str, settings: &str) -> Vec<OutputFile> {
        let root = project(tag, settings);
        let plugin = plugin();
        let setup = with_project(setup(&plugin, &root));
        let ctx = testing::context(&setup);
        testing::run_hooks_in(&plugin, &ctx, two_documents())
            .await
            .unwrap();
        let pages = vec![
            page("guide.md", "guide.html"),
            page("index.md", "index.html"),
        ];
        let result = files(&plugin, &ctx, pages).await;
        let _ = std::fs::remove_dir_all(&root);
        result.files
    }

    #[tokio::test]
    async fn export_writes_objects_and_documents() {
        let files = export("export", "").await;
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, "objects.inv");
        let inv = inventory::parse(&files[0].output).unwrap();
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
        assert_eq!(
            (files.scope, files.stage),
            (Scope::Project, Stage::Assemble)
        );
        assert!(files.reads().contains(&Data::Export("pages".into())));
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
    async fn loading_warnings_are_diagnostics_of_every_build() {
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
        for _ in 0..2 {
            let result = files(&plugin, &ctx, Vec::new()).await;
            assert!(result.files.is_empty());
            assert_eq!(result.diagnostics.len(), 1, "{:?}", result.diagnostics);
            let d = &result.diagnostics[0];
            assert_eq!(d.severity, Severity::Warning);
            assert!(
                d.message
                    .starts_with("inventory `gone`: cannot read missing.inv"),
                "{d:?}"
            );
        }
        let _ = std::fs::remove_dir_all(&root);
        // Not logged as well.
        let lines = recorder.0.lock().unwrap().clone();
        assert!(lines.is_empty(), "{lines:?}");
    }

    #[test]
    fn declares_hooks() {
        let root = project("declares", LOCAL);
        write_inventory(&root.join("inv/other.inv"), "other.f");
        let plugin = plugin();
        let caps = plugin.capabilities_for(&setup(&plugin, &root));
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(
            serde_json::to_value(&caps.hooks).unwrap(),
            json!([
                {
                    "id": "objects",
                    "scope": "document",
                    "stage": "resolve",
                    "reads": [
                        { "node": "object_target" },
                        { "node": "heading" },
                        { "documents": {} },
                    ],
                    "writes": [{ "export": "ext-ref-objects" }],
                },
                {
                    "id": "titles",
                    "scope": "document",
                    "stage": "resolve",
                    "reads": [{ "metadata": "title" }, { "documents": {} }],
                    "writes": [{ "export": "ext-ref-titles" }],
                },
                {
                    "id": "apply",
                    "scope": "document",
                    "stage": "resolve",
                    "reads": [
                        { "node": "pending_reference" },
                        { "node": "custom:role" },
                        { "documents": {} },
                    ],
                    "writes": [
                        { "node": "pending_reference" },
                        { "node": "link" },
                        { "node": "text" },
                        { "node": "inline_code" },
                        { "node": "custom:role" },
                    ],
                    "after": [
                        "ext-ref/objects",
                        "sphinx-addons/*",
                        "transform-links/apply",
                    ],
                },
                {
                    "id": "files",
                    "scope": "project",
                    "stage": "assemble",
                    "reads": [
                        { "export": "pages" },
                        { "export": "ext-ref-objects" },
                        { "export": "ext-ref-titles" },
                    ],
                    "writes": [],
                },
            ])
        );
        assert_eq!(
            serde_json::to_value(&caps.defines).unwrap(),
            json!({
                "roles": [
                    { "name": "std:ref" },
                    { "name": "std:doc" },
                    { "name": "std:term" },
                    { "name": "py:*" },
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
        let inv = inventory::parse(&result.files[0].output).unwrap();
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
