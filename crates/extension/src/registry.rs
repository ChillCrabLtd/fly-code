//! What the extension registry says about an extension.

use std::collections::BTreeSet;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize};
use strum::EnumString;

#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
pub struct ExtensionApiManifest {
    pub name: String,
    pub version: Arc<str>,
    pub description: Option<String>,
    pub authors: Vec<String>,
    pub repository: String,
    pub schema_version: Option<i32>,
    pub wasm_api_version: Option<String>,
    #[serde(default, deserialize_with = "deserialize_provides")]
    pub provides: BTreeSet<ExtensionProvides>,
}

impl ExtensionApiManifest {
    /// Returns whether the extension adds support for a language.
    pub fn provides_language_support(&self) -> bool {
        !self.provides.is_empty()
    }
}

/// A kind of language support that an extension provides.
#[derive(
    Debug,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Clone,
    Copy,
    Serialize,
    Deserialize,
    EnumString,
    strum::Display,
)]
#[serde(rename_all = "kebab-case")]
#[strum(serialize_all = "kebab-case")]
pub enum ExtensionProvides {
    Languages,
    Grammars,
    LanguageServers,
}

/// Reads the features of a published extension, leaving out the ones Fly Code does not support.
fn deserialize_provides<'de, D>(deserializer: D) -> Result<BTreeSet<ExtensionProvides>, D::Error>
where
    D: Deserializer<'de>,
{
    let provides = Vec::<String>::deserialize(deserializer)?;
    Ok(provides
        .iter()
        .filter_map(|provides| provides.parse().ok())
        .collect())
}

#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
pub struct ExtensionMetadata {
    pub id: Arc<str>,
    #[serde(flatten)]
    pub manifest: ExtensionApiManifest,
    pub published_at: DateTime<Utc>,
    pub download_count: u64,
}

#[derive(Serialize, Deserialize)]
pub struct GetExtensionsResponse {
    pub data: Vec<ExtensionMetadata>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_unsupported_features_are_left_out() {
        let manifest = |provides: &[&str]| -> ExtensionApiManifest {
            serde_json::from_value(serde_json::json!({
                "name": "Test",
                "version": "1.0.0",
                "description": null,
                "authors": [],
                "repository": "https://example.com",
                "provides": provides,
            }))
            .unwrap()
        };

        let language = manifest(&["languages", "snippets", "debug-adapters"]);
        assert_eq!(
            language.provides,
            BTreeSet::from_iter([ExtensionProvides::Languages])
        );
        assert!(language.provides_language_support());
        assert!(!manifest(&["themes"]).provides_language_support());
    }
}
