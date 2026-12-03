//! The plugin's settings (`.config/lsdocs/<name>/settings.toml`).
//!
//! The inventories keep the order they are written in, which the SDK's own
//! loader would lose (it goes through sorted maps), so the plugin reads its
//! file with [`loader`] and hands the host the inventories as a list.

use lsdocs_plugin_sdk::config::Loaded;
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
    #[serde(rename = "sphinx-inventories", with = "ordered")]
    pub sphinx_inventories: Vec<(String, Source)>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            refresh_days: 5,
            timeout_secs: 10,
            export: true,
            sphinx_inventories: Vec::new(),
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
    /// Reads `settings.toml`'s text.
    pub fn from_toml(text: &str) -> Result<Self, String> {
        let mut settings: Self = toml::from_str(text).map_err(|e| e.to_string())?;
        // `toml` hands over a table's keys sorted; their places in the text
        // give the order they were written in.
        #[derive(Deserialize)]
        struct Places {
            #[serde(rename = "sphinx-inventories", default)]
            inventories: std::collections::BTreeMap<String, toml::Spanned<toml::Value>>,
        }
        let places: Places = toml::from_str(text).map_err(|e| e.to_string())?;
        settings.sphinx_inventories.sort_by_key(|(name, _)| {
            places
                .inventories
                .get(name)
                .map_or(usize::MAX, |v| v.span().start)
        });
        Ok(settings)
    }

    /// Reads the settings [`loader`] handed the host (null for none).
    pub fn from_value(value: &Value) -> Result<Self, String> {
        if value.is_null() {
            return Ok(Self::default());
        }
        Self::deserialize(value).map_err(|e| e.to_string())
    }
}

/// The plugin's settings loader: `lsdocs/<name>/settings.toml`, checked,
/// with the inventories kept in order.
pub fn loader(config: &ConfigInfo) -> Result<Loaded, String> {
    let relative = lsdocs_plugin_sdk::config::recommended(config, "settings.toml");
    let path = std::path::Path::new(&config.dir).join(&relative);
    let settings = match std::fs::read_to_string(&path) {
        Ok(text) => {
            let settings =
                Settings::from_toml(&text).map_err(|e| format!("{}: {e}", path.display()))?;
            serde_json::to_value(settings).map_err(|e| format!("{}: {e}", path.display()))?
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Value::Null,
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    Ok(Loaded {
        settings,
        files: vec![relative],
    })
}

/// (De)serializes the inventories: from a TOML table in the order its keys
/// are written, or from the list [`loader`] writes; to that list.
mod ordered {
    use super::Source;
    use serde::de::{MapAccess, SeqAccess, Visitor};
    use serde::{Deserializer, Serialize, Serializer};

    pub(super) fn serialize<S: Serializer>(
        list: &[(String, Source)],
        s: S,
    ) -> Result<S::Ok, S::Error> {
        list.serialize(s)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> Result<Vec<(String, Source)>, D::Error> {
        d.deserialize_any(Ordered)
    }

    struct Ordered;

    impl<'de> Visitor<'de> for Ordered {
        type Value = Vec<(String, Source)>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a table of inventories")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut list = Vec::new();
            while let Some(entry) = map.next_entry::<String, Source>()? {
                list.push(entry);
            }
            Ok(list)
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut list = Vec::new();
            while let Some(entry) = seq.next_element::<(String, Source)>()? {
                list.push(entry);
            }
            Ok(list)
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    const THREE: &str = r#"
refresh_days = 2

[sphinx-inventories.b]
url = "https://b.test/"

[sphinx-inventories.a]
url = "https://a.test/"
inventory = "inv/a.inv"

[sphinx-inventories.c]
url = "https://c.test/"
"#;

    #[test]
    fn defaults() {
        let s = Settings::from_toml("").unwrap();
        assert_eq!(s.refresh_days, 5);
        assert_eq!(s.timeout_secs, 10);
        assert!(s.export);
        assert!(s.sphinx_inventories.is_empty());
        assert_eq!(Settings::from_value(&Value::Null).unwrap(), s);
    }

    #[test]
    fn settings_keep_inventory_order() {
        let s = Settings::from_toml(THREE).unwrap();
        assert_eq!(s.refresh_days, 2);
        let names: Vec<_> = s
            .sphinx_inventories
            .iter()
            .map(|(n, _)| n.as_str())
            .collect();
        assert_eq!(names, ["b", "a", "c"]);
        assert_eq!(
            s.sphinx_inventories[1].1,
            Source {
                url: "https://a.test/".into(),
                inventory: Some("inv/a.inv".into()),
            }
        );
    }

    #[test]
    fn inline_inventories_keep_their_order_too() {
        let s = Settings::from_toml(
            "sphinx-inventories = { z = { url = \"https://z.test/\" }, m = { url = \"https://m.test/\" } }
",
        )
        .unwrap();
        let names: Vec<_> = s
            .sphinx_inventories
            .iter()
            .map(|(n, _)| n.as_str())
            .collect();
        assert_eq!(names, ["z", "m"]);
    }

    #[test]
    fn loader_hands_the_host_the_inventories_in_order() {
        let dir =
            std::env::temp_dir().join(format!("lsdocs-ext-ref-settings-{}", std::process::id()));
        let file = dir.join("lsdocs/refs/settings.toml");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, THREE).unwrap();
        let config = ConfigInfo {
            dir: dir.to_string_lossy().into_owned(),
            name: "refs".into(),
        };
        let loaded = loader(&config).unwrap();
        assert_eq!(loaded.files, ["lsdocs/refs/settings.toml"]);
        // The value is plain JSON, as it reaches the plugin again.
        let json = serde_json::to_string(&loaded.settings).unwrap();
        let back = Settings::from_value(&serde_json::from_str(&json).unwrap()).unwrap();
        assert_eq!(back, Settings::from_toml(THREE).unwrap());

        // Unknown keys are an error naming the file.
        std::fs::write(&file, "refresh = 1\n").unwrap();
        let err = loader(&config).unwrap_err();
        assert!(err.contains("settings.toml"), "{err}");
        // A missing file is no settings.
        std::fs::remove_file(&file).unwrap();
        assert_eq!(loader(&config).unwrap().settings, Value::Null);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
