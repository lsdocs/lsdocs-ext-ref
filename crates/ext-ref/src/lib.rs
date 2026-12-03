//! lsdocs-ext-ref: links references to objects of other projects through
//! their Sphinx inventories (`objects.inv`), and writes this project's own
//! inventory.
//!
//! At `initialize`, the settings loader also reads every inventory (from
//! disk, the cache or the network: see [`fetch`]); the transformer
//! resolves pending references and role nodes against them (see
//! [`resolve`]). Exporting, its collect pass gathers each document's
//! objects, and `objects.inv` is written after rendering (see [`export`]).

pub mod export;
pub mod fetch;
pub mod inventory;
pub mod resolve;
pub mod roles;
pub mod settings;

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use lsdocs_plugin_sdk::protocol::{
    Diagnostic, OutputFile, ParseTransformAllResult, ParseTransformEachParams,
    ParseTransformEachResult, RenderTransformAllParams, RenderTransformAllResult,
    RenderTransformEachParams, RenderTransformEachResult, RoleSyntax, Severity, Syntax,
};
use lsdocs_plugin_sdk::{
    Context, OutputFiles, Plugin, PluginError, PluginResult, Setup, Transformer,
};
use serde_json::Value;

use crate::resolve::Inventories;
use crate::settings::Settings;

/// What a session loaded at `initialize`.
#[derive(Debug, Default)]
struct State {
    /// The inventories, in settings order.
    inventories: Arc<Inventories>,
    /// Warnings from loading them, not reported yet.
    warnings: Vec<String>,
    /// A digest of the settings and the inventories (the cache key).
    digest: String,
    /// Whether to write this project's `objects.inv`.
    export: bool,
    /// What the collect pass gathered (see [`export::collect`]).
    collected: Value,
}

/// The state the builder's closures and the transformer share.
type Shared = Arc<Mutex<State>>;

/// The plugin, as registered with the host.
pub fn plugin() -> Plugin {
    let state: Shared = Arc::default();
    let loader_state = state.clone();
    let key_state = state.clone();
    let syntax_state = state.clone();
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
        // The domains of the inventories (known by now: the settings
        // loader ran first).
        .syntax(move |_: &Setup| {
            let inventories = syntax_state
                .lock()
                .map(|s| s.inventories.clone())
                .unwrap_or_default();
            Syntax {
                roles: inventories
                    .declared()
                    .iter()
                    .map(|name| RoleSyntax { name: name.clone() })
                    .collect(),
                ..Syntax::default()
            }
        })
        // New inventory contents must not reuse cached results.
        .cache_key(move |_: &Setup| key_state.lock().ok().map(|s| s.digest.clone()))
        .transformer(ExtRef {
            state: state.clone(),
        })
        .output_files(Export { state })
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
    let digest = format!(
        "{:016x}",
        fnv1a(
            format!(
                "{settings:?}
{inventories:?}"
            )
            .as_bytes()
        )
    );
    State {
        inventories: Arc::new(Inventories::new(inventories)),
        warnings,
        digest,
        export: settings.export,
        collected: Value::Null,
    }
}

/// FNV-1a: a digest that stays the same across builds of the plugin.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, &b| {
        (hash ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// The transformer.
struct ExtRef {
    state: Shared,
}

impl ExtRef {
    fn exporting(&self) -> bool {
        self.state.lock().is_ok_and(|s| s.export)
    }
}

impl Transformer for ExtRef {
    const READS: bool = true;

    fn nodes(&self) -> Vec<String> {
        if self.exporting() {
            // Every document has a page, so an entry.
            Vec::new()
        } else {
            vec!["pending_reference".into(), "custom:role".into()]
        }
    }

    async fn read(
        &self,
        params: ParseTransformEachParams,
        _ctx: &Context,
    ) -> PluginResult<ParseTransformEachResult> {
        let data = if self.exporting() {
            export::collect(&params.document)
        } else {
            Value::Null
        };
        Ok(ParseTransformEachResult {
            data,
            ..ParseTransformEachResult::default()
        })
    }

    async fn conclude(
        &self,
        collected: &Value,
        _ctx: &Context,
    ) -> PluginResult<ParseTransformAllResult> {
        if let Ok(mut state) = self.state.lock() {
            state.collected = collected.clone();
        }
        Ok(ParseTransformAllResult::default())
    }

    async fn apply(
        &self,
        params: RenderTransformEachParams,
        _ctx: &Context,
    ) -> PluginResult<RenderTransformEachResult> {
        let inventories = self
            .state
            .lock()
            .map_err(|_| PluginError::new("ext-ref: the inventories were lost"))?
            .inventories
            .clone();
        let mut document = params.document;
        resolve::rewrite(&mut document.children, &inventories);
        Ok(RenderTransformEachResult {
            document,
            ..RenderTransformEachResult::default()
        })
    }
}

/// Writes `objects.inv` after rendering.
struct Export {
    state: Shared,
}

impl OutputFiles for Export {
    async fn files(
        &self,
        params: RenderTransformAllParams,
        ctx: &Context,
    ) -> PluginResult<RenderTransformAllResult> {
        let (export, collected, warnings) = {
            let state = self
                .state
                .lock()
                .map_err(|_| PluginError::new("ext-ref: the collected objects were lost"))?;
            (
                state.export,
                state.collected.clone(),
                state.warnings.clone(),
            )
        };
        // The loading warnings, every build: this runs on every build,
        // uncached, so `-W` counts them and cached builds show them.
        let diagnostics = warnings
            .into_iter()
            .map(|message| Diagnostic {
                severity: Severity::Warning,
                message,
                code: Some("inventory".into()),
                ..Diagnostic::default()
            })
            .collect();
        if !export {
            return Ok(RenderTransformAllResult {
                diagnostics,
                ..RenderTransformAllResult::default()
            });
        }
        let project = ctx.project();
        let inv = export::inventory(
            project.name.as_deref().unwrap_or_default(),
            project.version.as_deref().unwrap_or_default(),
            &collected,
            &params.pages,
        );
        Ok(RenderTransformAllResult {
            files: vec![OutputFile {
                path: "objects.inv".into(),
                output: inventory::write(&inv),
            }],
            diagnostics,
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;
    use crate::inventory::{Entry, Inventory};
    use lsdocs_plugin_sdk::doctree::{
        Document, Link, Node, ObjectTarget, Paragraph, PendingReference, text,
    };
    use lsdocs_plugin_sdk::protocol::{
        ConfigInfo, InitializeParams, LogLevel, OutputFile, RenderCapability,
        RenderTransformAllParams, RenderedPage, Severity,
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
        let out = testing::run_transform(&plugin, &setup, vec![doc_with(pending("other.f"))])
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
        let roles: Vec<_> = caps.syntax.roles.iter().map(|r| r.name.as_str()).collect();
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
        let transform = caps.transform.unwrap();
        assert_eq!(transform.nodes, ["pending_reference", "custom:role"]);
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

    /// Runs a build of [`two_documents`] with `settings`; the files the
    /// plugin writes after rendering.
    async fn export(tag: &str, settings: &str) -> Vec<OutputFile> {
        let root = project(tag, settings);
        let plugin = plugin();
        let setup = with_project(setup(&plugin, &root));
        let ctx = testing::context(&setup);
        testing::run_transform_in(&plugin, &ctx, two_documents())
            .await
            .unwrap();
        let params = RenderTransformAllParams {
            format: "html".into(),
            pages: vec![
                page("guide.md", "guide.html"),
                page("index.md", "index.html"),
            ],
        };
        let result = plugin.render_all(params, &ctx).await.unwrap();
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
    fn capabilities_ask_for_render_all() {
        let root = project("render-all", "");
        let plugin = plugin();
        let caps = plugin.capabilities_for(&setup(&plugin, &root));
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(
            caps.render,
            Some(RenderCapability {
                formats: Vec::new(),
                all: true
            })
        );
        // Exporting, it collects from every document: each has a page.
        let transform = caps.transform.unwrap();
        assert!(transform.each);
        assert!(transform.nodes.is_empty(), "{:?}", transform.nodes);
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
        testing::run_transform_in(&plugin, &ctx, docs)
            .await
            .unwrap();
        for _ in 0..2 {
            let result = plugin
                .render_all(
                    RenderTransformAllParams {
                        format: "html".into(),
                        pages: Vec::new(),
                    },
                    &ctx,
                )
                .await
                .unwrap();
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
}
