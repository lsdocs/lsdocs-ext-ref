//! The plugin's settings (`.config/lsdocs/<name>/settings.toml`).

use lsdocs_plugin_sdk::config::{self, Loaded, Ordered};
use lsdocs_plugin_sdk::protocol::ConfigInfo;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The plugin's settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// How many days a downloaded inventory is used before it is fetched
    /// again.
    pub refresh_days: u64,
    /// How many seconds one download may take.
    pub timeout_secs: u64,
    /// Whether to write this project's `objects.inv`.
    pub export: bool,
    /// The inventories, by name, in the order written.
    #[serde(rename = "sphinx-inventories")]
    pub sphinx_inventories: Ordered<Source>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            refresh_days: 5,
            timeout_secs: 10,
            export: true,
            sphinx_inventories: Ordered::default(),
        }
    }
}

/// Where one inventory comes from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    /// The base URL its entries' URIs are relative to.
    pub url: String,
    /// Where the inventory is, if not `<url>/objects.inv`: a URL, or a path
    /// relative to the project root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inventory: Option<String>,
}

impl Settings {
    /// Reads the settings [`loader`] handed the host (null for none).
    pub fn from_value(value: &Value) -> Result<Self, String> {
        if value.is_null() {
            return Ok(Self::default());
        }
        Self::deserialize(value).map_err(|e| e.to_string())
    }
}

/// The plugin's settings loader: `lsdocs/<name>/settings.toml`, checked,
/// with the inventories kept in the order written.
pub fn loader(config: &ConfigInfo) -> Result<Loaded, String> {
    config::settings_toml_ordered_as::<Settings>(config, &["sphinx-inventories"])
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    /// Loads `text` as the settings of an instance named `refs`.
    fn load(tag: &str, text: Option<&str>) -> Result<Settings, String> {
        let dir = std::env::temp_dir().join(format!(
            "lsdocs-ext-ref-settings-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join("lsdocs/refs/settings.toml");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        if let Some(text) = text {
            std::fs::write(&file, text).unwrap();
        }
        let config = ConfigInfo {
            dir: dir.to_string_lossy().into_owned(),
            name: "refs".into(),
        };
        let loaded = loader(&config);
        let _ = std::fs::remove_dir_all(&dir);
        let loaded = loaded?;
        assert_eq!(loaded.files, ["lsdocs/refs/settings.toml"]);
        // The value travels as JSON before the plugin reads it.
        let json = serde_json::to_string(&loaded.settings).unwrap();
        Settings::from_value(&serde_json::from_str(&json).unwrap())
    }

    fn names(s: &Settings) -> Vec<&str> {
        s.sphinx_inventories
            .0
            .iter()
            .map(|(n, _)| n.as_str())
            .collect()
    }

    #[test]
    fn defaults() {
        let s = load("defaults", None).unwrap();
        assert_eq!(s.refresh_days, 5);
        assert_eq!(s.timeout_secs, 10);
        assert!(s.export);
        assert!(s.sphinx_inventories.0.is_empty());
        assert_eq!(load("empty", Some("")).unwrap(), s);
    }

    #[test]
    fn settings_keep_inventory_order() {
        let s = load(
            "order",
            Some(
                r#"
refresh_days = 2

[sphinx-inventories.b]
url = "https://b.test/"

[sphinx-inventories.a]
url = "https://a.test/"
inventory = "inv/a.inv"

[sphinx-inventories.c]
url = "https://c.test/"
"#,
            ),
        )
        .unwrap();
        assert_eq!(s.refresh_days, 2);
        assert_eq!(names(&s), ["b", "a", "c"]);
        assert_eq!(
            s.sphinx_inventories.0[1].1,
            Source {
                url: "https://a.test/".into(),
                inventory: Some("inv/a.inv".into()),
            }
        );
    }

    #[test]
    fn inline_inventories_keep_their_order_too() {
        let s = load(
            "inline",
            Some(
                "sphinx-inventories = { z = { url = \"https://z.test/\" }, m = { url = \"https://m.test/\" } }\n",
            ),
        )
        .unwrap();
        assert_eq!(names(&s), ["z", "m"]);
    }

    #[test]
    fn unknown_keys_name_the_file() {
        let err = load("unknown", Some("refresh = 1\n")).unwrap_err();
        assert!(err.contains("settings.toml"), "{err}");
    }
}
