//! The server's settings, as one typed struct.
//!
//! Each setting's name and type are written once, here. The server
//! reads `initializationOptions` into [`Settings`](crate::settings::Settings) and a
//! `workspace/didChangeConfiguration` payload into [`LiveSettings`](crate::settings::LiveSettings),
//! the settings that apply without a restart. [`Settings::keys`](crate::settings::Settings::keys) and
//! [`LiveSettings::keys`](crate::settings::LiveSettings::keys) list them for the gates that hold the client
//! manifest and the documentation against the server.
//!
//! A value of the wrong type is ignored on its own, so one malformed
//! setting does not discard the rest; an absent value is `None`, which
//! the server reads as "unchanged".

use serde::de::{DeserializeOwned, Deserializer};
use serde::{Deserialize, Serialize};

/// Deserializes a field as `Some(value)`, or `None` when the value is
/// not of the field's type.
fn lenient<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).ok())
}

/// The top-level keys a settings struct serializes to.
fn keys_of<T: Serialize + Default>() -> Vec<String> {
    match serde_json::to_value(T::default()) {
        Ok(serde_json::Value::Object(map)) => map.keys().cloned().collect(),
        _ => Vec::new(),
    }
}

/// Reads `value` into `T`, or `T::default()` when it is not an object.
fn from_object<T: DeserializeOwned + Default>(value: &serde_json::Value) -> T {
    if value.is_object() {
        serde_json::from_value(value.clone()).unwrap_or_default()
    } else {
        T::default()
    }
}

/// The settings that apply to a running server, from
/// `initializationOptions` and from `workspace/didChangeConfiguration`.
#[derive(Debug, Default, Clone, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveSettings {
    /// Answer hovers and completion.
    #[serde(default, deserialize_with = "lenient")]
    pub assistance: Option<bool>,
    /// Offer function completions as tabstop snippets.
    #[serde(default, deserialize_with = "lenient")]
    pub snippet_completions: Option<bool>,
    /// Run the fast analyzer between saves.
    #[serde(default, deserialize_with = "lenient")]
    pub analyzer_diagnostics: Option<bool>,
    /// Draw parameter names at documented call sites.
    #[serde(default, deserialize_with = "lenient")]
    pub inlay_hint_parameter_names: Option<bool>,
    /// Draw a `#!define`'s value at its uses.
    #[serde(default, deserialize_with = "lenient")]
    pub inlay_hint_define_values: Option<bool>,
    /// Reference-count code lenses on route definitions.
    #[serde(default, deserialize_with = "lenient")]
    pub code_lens_references: Option<bool>,
    /// The bound on published diagnostics per file.
    #[serde(default, deserialize_with = "lenient")]
    pub max_diagnostics: Option<u64>,
    /// How long one `kamailio -c` run may take, in milliseconds.
    #[serde(default, deserialize_with = "lenient")]
    pub check_timeout_ms: Option<u64>,
}

impl LiveSettings {
    /// Reads a settings object; anything else sets nothing.
    pub fn from_json(value: &serde_json::Value) -> Self {
        from_object(value)
    }

    /// The camelCase name of every live setting.
    pub fn keys() -> Vec<String> {
        keys_of::<Self>()
    }
}

/// Every setting the server reads from `initializationOptions`.
#[derive(Debug, Default, Clone, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    /// The settings that also apply live.
    #[serde(flatten)]
    pub live: LiveSettings,
    /// The `kamailio` binary diagnostics run.
    #[serde(default, deserialize_with = "lenient")]
    pub kamailio_path: Option<String>,
    /// A Kamailio source tree to harvest documentation from.
    #[serde(default, deserialize_with = "lenient")]
    pub kamailio_src: Option<String>,
    /// A kamailio-wiki checkout to harvest the core docs from.
    #[serde(default, deserialize_with = "lenient")]
    pub kamailio_wiki: Option<String>,
    /// The built-in release to check against.
    #[serde(default, deserialize_with = "lenient")]
    pub kamailio_version: Option<String>,
    /// The module directory `kamailio -c` loads modules from.
    #[serde(default, deserialize_with = "lenient")]
    pub modules_path: Option<String>,
    /// Where the documentation-catalog cache lives.
    #[serde(default, deserialize_with = "lenient")]
    pub cache_dir: Option<String>,
    /// Repeat the release under every hover and completion item.
    #[serde(default, deserialize_with = "lenient")]
    pub version_in_hints: Option<bool>,
}

impl Settings {
    /// Reads a settings object; anything else sets nothing.
    pub fn from_json(value: &serde_json::Value) -> Self {
        from_object(value)
    }

    /// The camelCase name of every setting.
    pub fn keys() -> Vec<String> {
        keys_of::<Self>()
    }
}
