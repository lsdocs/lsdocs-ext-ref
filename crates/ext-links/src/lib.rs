//! lsdocs-ext-links: a port of Sphinx's `extlinks`. Each link named in
//! the settings is a role: ``:issue:`12` `` links to the link's `url`
//! with `%s` replaced by `12`, showing its `caption` filled the same way
//! (or the URL without one); ``:issue:`this one <12>` `` shows `this one`.

use std::collections::BTreeMap;

use lsdocs_plugin_sdk::doctree::{Document, Link, Node, Role, Text};
use lsdocs_plugin_sdk::hooks::{
    DocumentOutput, InspectDocument, ProjectOutput, Rewrite, RewriteDocument, RunProject,
};
use lsdocs_plugin_sdk::protocol::{
    ConfigInfo, Data, Defines, Definition, HookDecl, RoleSyntax, Scope, Stage,
};
use lsdocs_plugin_sdk::{Context, Kind, Plugin, PluginResult, Setup, config};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The plugin's settings (`.config/lsdocs/<name>/settings.toml`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// The links, by role name.
    pub links: BTreeMap<String, LinkTemplate>,
}

/// One link: a role's URL and caption templates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinkTemplate {
    /// The URL, with `%s` where the role's target goes.
    pub url: String,
    /// The text shown, with `%s` where the target goes; the URL if unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
}

impl Settings {
    /// Reads the settings the loader handed the host (null for none).
    fn from_value(value: &Value) -> Settings {
        Settings::deserialize(value).unwrap_or_default()
    }
}

/// The settings loader: `lsdocs/<name>/settings.toml`, checked, and every
/// `url` holding `%s`.
fn loader(config: &ConfigInfo) -> Result<config::Loaded, String> {
    let loaded = config::settings_toml_as::<Settings>(config)?;
    for (role, link) in &Settings::from_value(&loaded.settings).links {
        if !link.url.contains("%s") {
            return Err(format!("link `{role}`: `url` has no `%s`"));
        }
    }
    Ok(loaded)
}

/// The plugin, as registered with the host.
pub fn plugin() -> Plugin {
    Plugin::new("ext-links", env!("CARGO_PKG_VERSION"))
        .settings(loader)
        // Each link is a role, none of them an override.
        .defines(|setup: &Setup| Defines {
            roles: Settings::from_value(&setup.settings)
                .links
                .into_iter()
                .map(|(name, link)| Definition {
                    syntax: RoleSyntax {
                        name,
                        description: Some(describe(&link)),
                    },
                    is_override: false,
                })
                .collect(),
            ..Defines::default()
        })
        .cacheable()
        .dynamic_hook(
            // A role node of a link becomes a link showing text.
            //
            // It reads every node (`{"node": "*"}`): its roles are named
            // by the settings, and hook declarations cannot depend on them
            // yet (lsdocs-plugin-sdk#47), so it cannot read them as
            // `role:<name>` items and is sent every document.
            //
            // At the default priority: after sphinx-addons' `apply`
            // (earlier in the stage), so a role sphinx-addons also declares
            // stays sphinx-addons', and before transform-links' `collect`
            // (late in the stage), which sees the links it writes.
            // The typed builder has no way to read every node, so the
            // declaration is written out (a dynamic hook).
            HookDecl {
                id: "apply".into(),
                scope: Scope::Document,
                stage: Stage::Edit,
                priority: lsdocs_plugin_sdk::Priority::NORMAL,
                reads: vec![Data::Node("*".into())],
                writes: [Kind::Link, Kind::Text]
                    .map(|k| Data::Node(k.name().into()))
                    .into(),
                formats: Vec::new(),
            },
            Apply,
        )
}

/// The description of a link's role, for editors.
fn describe(link: &LinkTemplate) -> String {
    format!(
        "Links to `{}`, with the target in place of `%s`.\n\n\
         Content: the target, or `title <target>`.",
        link.url
    )
}

/// The `apply` hook: replaces the role nodes of the links with links.
/// (A dynamic hook's handler serves every scope; only the document
/// rewrite is declared.)
struct Apply;

impl InspectDocument for Apply {
    async fn run(&self, _: &Document, _: &mut DocumentOutput, _: &Context) -> PluginResult<()> {
        Ok(())
    }
}

impl RunProject for Apply {
    async fn run(&self, _: &mut ProjectOutput, _: &Context) -> PluginResult<()> {
        Ok(())
    }
}

impl RewriteDocument for Apply {
    async fn run(
        &self,
        doc: &mut Document,
        _out: &mut DocumentOutput<Rewrite>,
        ctx: &Context,
    ) -> PluginResult<()> {
        let settings = Settings::from_value(ctx.settings());
        rewrite(&mut doc.children, &settings.links);
        Ok(())
    }
}

/// Replaces the role nodes of `links` in `nodes` (and below) with links.
fn rewrite(nodes: &mut [Node], links: &BTreeMap<String, LinkTemplate>) {
    for node in nodes.iter_mut() {
        if let Node::Role(r) = node
            && let Some(link) = link(r, links)
        {
            *node = link;
            continue;
        }
        if let Some(children) = node.children_mut() {
            rewrite(children, links);
        }
    }
}

/// The link a role node of `links` stands for.
fn link(r: &Role, links: &BTreeMap<String, LinkTemplate>) -> Option<Node> {
    let template = links.get(&r.name)?;
    let (title, target) = split_title(&r.text);
    let url = template.url.replace("%s", &target);
    let shown = title.unwrap_or_else(|| match &template.caption {
        Some(caption) => caption.replace("%s", &target),
        None => url.clone(),
    });
    Some(Node::Link(Link {
        span: r.span,
        url,
        title: None,
        target: None,
        children: vec![Node::Text(Text {
            span: None,
            value: shown,
        })],
    }))
}

/// `title <target>`: the title (if any) and the target.
fn split_title(text: &str) -> (Option<String>, String) {
    let text = text.trim();
    if let Some(rest) = text.strip_suffix('>')
        && let Some(i) = rest.rfind('<')
        && i > 0
        && rest[..i].ends_with(char::is_whitespace)
    {
        return (
            Some(rest[..i].trim().to_owned()),
            rest[i + 1..].trim().to_owned(),
        );
    }
    (None, text.to_owned())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;
    use lsdocs_plugin_sdk::doctree::{Document, Paragraph, Span, text};
    use lsdocs_plugin_sdk::protocol::InitializeParams;
    use lsdocs_plugin_sdk::testing;
    use serde_json::json;
    use std::path::PathBuf;

    const ISSUE: &str = "[links.issue]\nurl = \"https://x.test/issues/%s\"\ncaption = \"#%s\"\n";

    /// A project in a fresh directory, with an `ext-links` instance named
    /// `links` whose settings are `settings`.
    fn project(tag: &str, settings: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("lsdocs-ext-links-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let file = root.join(".config/lsdocs/links/settings.toml");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, settings).unwrap();
        root
    }

    fn params(root: &std::path::Path) -> InitializeParams {
        InitializeParams {
            config: ConfigInfo {
                dir: root.join(".config").to_string_lossy().into_owned(),
                name: "links".into(),
            },
            ..InitializeParams::default()
        }
    }

    /// The plugin set up with `settings`.
    fn set_up(tag: &str, settings: &str) -> (Plugin, Setup) {
        let root = project(tag, settings);
        let plugin = plugin();
        let setup = testing::setup(&plugin, params(&root));
        let _ = std::fs::remove_dir_all(&root);
        (plugin, setup)
    }

    fn role(name: &str, raw: &str) -> Node {
        Role {
            span: Some(Span::new(3, 9)),
            name: name.into(),
            text: raw.into(),
            ..Role::default()
        }
        .into()
    }

    /// `node`, in a paragraph, after the transform.
    async fn transformed(tag: &str, settings: &str, node: Node) -> Node {
        let (plugin, setup) = set_up(tag, settings);
        let mut doc = Document::new("index.md");
        doc.children.push(
            Paragraph {
                children: vec![node],
                ..Paragraph::default()
            }
            .into(),
        );
        let mut out = testing::run_hooks_in(&plugin, &testing::context(&setup), vec![doc])
            .await
            .unwrap();
        let Node::Paragraph(p) = out.remove(0).0.children.remove(0) else {
            panic!("not a paragraph")
        };
        p.children.into_iter().next().unwrap()
    }

    fn link(url: &str, shown: &str) -> Node {
        Link {
            span: Some(Span::new(3, 9)),
            url: url.into(),
            children: vec![text(shown)],
            ..Link::default()
        }
        .into()
    }

    #[tokio::test]
    async fn caption_template_fills_the_text() {
        let node = transformed("caption", ISSUE, role("issue", "12")).await;
        assert_eq!(node, link("https://x.test/issues/12", "#12"));
    }

    #[tokio::test]
    async fn title_overrides_the_caption() {
        let node = transformed("title", ISSUE, role("issue", "this one <13>")).await;
        assert_eq!(node, link("https://x.test/issues/13", "this one"));
    }

    #[tokio::test]
    async fn no_caption_shows_the_url() {
        let settings = "[links.pep]\nurl = \"https://peps.test/pep-%s/\"\n";
        let node = transformed("no-caption", settings, role("pep", "8")).await;
        assert_eq!(
            node,
            link("https://peps.test/pep-8/", "https://peps.test/pep-8/")
        );
    }

    #[test]
    fn url_without_placeholder_fails_initialize() {
        let root = project(
            "no-placeholder",
            "[links.home]\nurl = \"https://x.test/\"\n",
        );
        let err = plugin().setup(&params(&root)).unwrap_err();
        let _ = std::fs::remove_dir_all(&root);
        assert!(err.contains("link `home`: `url` has no `%s`"), "{err}");
    }

    #[test]
    fn roles_are_declared_from_settings() {
        let settings = format!("{ISSUE}[links.pep]\nurl = \"https://peps.test/pep-%s/\"\n");
        let (plugin, setup) = set_up("declared", &settings);
        let caps = plugin.capabilities_for(&setup);
        let roles: Vec<_> = caps
            .defines
            .roles
            .iter()
            .map(|r| r.syntax.name.as_str())
            .collect();
        assert_eq!(roles, ["issue", "pep"]);
        assert_eq!(caps.hooks.len(), 1);
        assert_eq!(caps.hooks[0].reads[0], Data::Node("*".into()));
        assert!(caps.cache.is_some());
    }

    #[test]
    fn declarations_have_descriptions() {
        let settings = format!("{ISSUE}[links.pep]\nurl = \"https://peps.test/pep-%s/\"\n");
        let (plugin, setup) = set_up("descriptions", &settings);
        let defines = plugin.capabilities_for(&setup).defines;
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
    fn role_descriptions_name_the_url() {
        let (plugin, setup) = set_up("description-url", ISSUE);
        let defines = plugin.capabilities_for(&setup).defines;
        let description = defines.roles[0].syntax.description.clone().unwrap();
        assert!(
            description.contains("https://x.test/issues/%s"),
            "{description}"
        );
    }

    #[tokio::test]
    async fn other_roles_are_left_alone() {
        let node = role("kbd", "Ctrl");
        assert_eq!(transformed("other", ISSUE, node.clone()).await, node);
    }

    #[test]
    fn declares_hooks() {
        let (plugin, setup) = set_up("declares", ISSUE);
        let caps = plugin.capabilities_for(&setup);
        assert_eq!(
            serde_json::to_value(&caps.hooks).unwrap(),
            json!([
                {
                    "id": "apply",
                    "scope": "document",
                    "stage": "edit",
                    "reads": [{ "node": "*" }],
                    "writes": [{ "node": "link" }, { "node": "text" }],
                },
            ])
        );
        assert_eq!(
            serde_json::to_value(&caps.defines).unwrap(),
            json!({ "roles": [{
                "name": "issue",
                "description": "Links to `https://x.test/issues/%s`, with the target in place of `%s`.\n\nContent: the target, or `title <target>`.",
            }] })
        );
    }
}
