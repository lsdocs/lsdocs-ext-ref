//! lsdocs-ext-ref: links references to objects of other projects through
//! their Sphinx inventories (`objects.inv`), and writes this project's own
//! inventory.
//!
//! At `initialize`, the settings loader also reads every inventory (from
//! disk, the cache or the network: see [`fetch`]); the transformer
//! resolves pending references and role nodes against them (see
//! [`resolve`]).

pub mod fetch;
pub mod inventory;
pub mod resolve;
pub mod roles;
pub mod settings;

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use lsdocs_plugin_sdk::protocol::{
    RenderTransformEachParams, RenderTransformEachResult, RoleSyntax, Syntax,
};
use lsdocs_plugin_sdk::{Context, Plugin, PluginError, PluginResult, Setup, Transformer};

use crate::resolve::Loaded;
use crate::settings::Settings;

/// What a session loaded at `initialize`.
#[derive(Debug, Default)]
struct State {
    /// The inventories, in settings order.
    inventories: Arc<Vec<Loaded>>,
    /// Warnings from loading them, not reported yet.
    warnings: Vec<String>,
    /// A digest of the settings and the inventories (the cache key).
    digest: String,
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
                roles: roles::declared_roles(&inventories)
                    .into_iter()
                    .map(|name| RoleSyntax { name })
                    .collect(),
                ..Syntax::default()
            }
        })
        // New inventory contents must not reuse cached results.
        .cache_key(move |_: &Setup| key_state.lock().ok().map(|s| s.digest.clone()))
        .transformer(ExtRef { state })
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
        inventories: Arc::new(inventories),
        warnings,
        digest,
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

impl Transformer for ExtRef {
    fn nodes(&self) -> Vec<String> {
        vec!["pending_reference".into(), "custom:role".into()]
    }

    async fn apply(
        &self,
        params: RenderTransformEachParams,
        ctx: &Context,
    ) -> PluginResult<RenderTransformEachResult> {
        // The loading warnings, once per session.
        let (inventories, warnings) = {
            let mut state = self
                .state
                .lock()
                .map_err(|_| PluginError::new("ext-ref: the inventories were lost"))?;
            (
                state.inventories.clone(),
                std::mem::take(&mut state.warnings),
            )
        };
        for warning in warnings {
            ctx.warn(warning).await;
        }
        let mut document = params.document;
        resolve::rewrite(&mut document.children, &inventories);
        Ok(RenderTransformEachResult {
            document,
            ..RenderTransformEachResult::default()
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;
    use crate::inventory::{Entry, Inventory};
    use lsdocs_plugin_sdk::doctree::{Document, Link, Node, PendingReference, text};
    use lsdocs_plugin_sdk::protocol::{ConfigInfo, InitializeParams, LogLevel};
    use lsdocs_plugin_sdk::{BoxFuture, Event, EventSink, testing};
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
    async fn loading_warnings_are_logged_once() {
        let root = project(
            "warn",
            "[sphinx-inventories.gone]\nurl = \"https://gone.test/\"\ninventory = \"missing.inv\"\n",
        );
        let plugin = plugin();
        let setup = setup(&plugin, &root);
        let recorder = Arc::new(Recorder::default());
        let ctx = Context::new(recorder.clone(), &setup);
        let docs = vec![doc_with(pending("a")), Document::new("b.md")];
        testing::run_transform_in(&plugin, &ctx, docs.clone())
            .await
            .unwrap();
        testing::run_transform_in(&plugin, &ctx, docs)
            .await
            .unwrap();
        let _ = std::fs::remove_dir_all(&root);
        let lines = recorder.0.lock().unwrap().clone();
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(lines[0].0, LogLevel::Warn);
        assert!(
            lines[0]
                .1
                .starts_with("inventory `gone`: cannot read missing.inv"),
            "{lines:?}"
        );
    }
}
