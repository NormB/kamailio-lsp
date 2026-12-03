//! The server's settings, read through one typed struct.
//!
//! `kamailio_lsp::settings::Settings` is the one place a setting's name
//! and type are written. The server reads `initializationOptions` with
//! it and `workspace/didChangeConfiguration` with its live half,
//! `LiveSettings`; the parity and documentation gates list settings
//! with `Settings::keys()` and `LiveSettings::keys()` instead of
//! scanning the server's source.

use kamailio_lsp::settings::{LiveSettings, Settings};

#[test]
fn every_setting_is_read_from_its_camel_case_name() {
    let s = Settings::from_json(&serde_json::json!({
        "kamailioPath": "/usr/sbin/kamailio",
        "kamailioSrc": "/src/kamailio",
        "kamailioWiki": "/src/wiki",
        "kamailioVersion": "6.0",
        "modulesPath": "/usr/lib/kamailio/modules",
        "cacheDir": "/tmp/cache",
        "versionInHints": true,
        "assistance": false,
        "snippetCompletions": false,
        "analyzerDiagnostics": false,
        "inlayHintParameterNames": false,
        "inlayHintDefineValues": false,
        "codeLensReferences": false,
        "maxDiagnostics": 7,
        "checkTimeoutMs": 2500
    }));
    assert_eq!(
        s.kamailio_path.as_deref(),
        Some("/usr/sbin/kamailio"),
        "kamailioPath"
    );
    assert_eq!(
        s.kamailio_src.as_deref(),
        Some("/src/kamailio"),
        "kamailioSrc"
    );
    assert_eq!(
        s.kamailio_wiki.as_deref(),
        Some("/src/wiki"),
        "kamailioWiki"
    );
    assert_eq!(
        s.kamailio_version.as_deref(),
        Some("6.0"),
        "kamailioVersion"
    );
    assert_eq!(
        s.modules_path.as_deref(),
        Some("/usr/lib/kamailio/modules"),
        "modulesPath"
    );
    assert_eq!(s.cache_dir.as_deref(), Some("/tmp/cache"), "cacheDir");
    assert_eq!(s.version_in_hints, Some(true), "versionInHints");
    assert_eq!(s.live.assistance, Some(false), "assistance");
    assert_eq!(
        s.live.snippet_completions,
        Some(false),
        "snippetCompletions"
    );
    assert_eq!(
        s.live.analyzer_diagnostics,
        Some(false),
        "analyzerDiagnostics"
    );
    assert_eq!(
        s.live.inlay_hint_parameter_names,
        Some(false),
        "inlayHintParameterNames"
    );
    assert_eq!(
        s.live.inlay_hint_define_values,
        Some(false),
        "inlayHintDefineValues"
    );
    assert_eq!(
        s.live.code_lens_references,
        Some(false),
        "codeLensReferences"
    );
    assert_eq!(s.live.max_diagnostics, Some(7), "maxDiagnostics");
    assert_eq!(s.live.check_timeout_ms, Some(2500), "checkTimeoutMs");
}

#[test]
fn an_absent_setting_is_none() {
    assert_eq!(
        Settings::from_json(&serde_json::json!({})),
        Settings::default(),
        "an empty object sets nothing"
    );
}

/// A value of the wrong type is ignored, and only that value: an
/// editor that sends one malformed setting must not lose the others.
#[test]
fn a_mistyped_setting_is_ignored_alone() {
    let s = Settings::from_json(&serde_json::json!({
        "maxDiagnostics": "many",
        "checkTimeoutMs": -1,
        "snippetCompletions": "yes",
        "kamailioPath": 3,
        "analyzerDiagnostics": false
    }));
    assert_eq!(s.live.max_diagnostics, None, "a string is not a count");
    assert_eq!(
        s.live.check_timeout_ms, None,
        "a negative timeout is not a u64"
    );
    assert_eq!(s.live.snippet_completions, None, "a string is not a bool");
    assert_eq!(s.kamailio_path, None, "a number is not a path");
    assert_eq!(
        s.live.analyzer_diagnostics,
        Some(false),
        "the good value survives"
    );
}

#[test]
fn settings_that_are_not_an_object_set_nothing() {
    for v in [
        serde_json::json!(null),
        serde_json::json!(3),
        serde_json::json!("x"),
        serde_json::json!([1]),
    ] {
        assert_eq!(Settings::from_json(&v), Settings::default(), "{v}");
        assert_eq!(LiveSettings::from_json(&v), LiveSettings::default(), "{v}");
    }
}

#[test]
fn unknown_keys_are_ignored() {
    let s = Settings::from_json(
        &serde_json::json!({"trace": {"server": "verbose"}, "assistance": true}),
    );
    assert_eq!(
        s.live.assistance,
        Some(true),
        "a known key next to an unknown one"
    );
}

#[test]
fn the_key_lists_name_every_field() {
    let keys = Settings::keys();
    let live = LiveSettings::keys();
    assert_eq!(keys.len(), 15, "Settings has fifteen settings: {keys:?}");
    assert_eq!(live.len(), 8, "LiveSettings has eight settings: {live:?}");
    assert!(
        live.iter().all(|k| keys.contains(k)),
        "every live setting is also a setting: {live:?} in {keys:?}"
    );
    for k in [
        "kamailioPath",
        "checkTimeoutMs",
        "inlayHintDefineValues",
        "assistance",
    ] {
        assert!(keys.iter().any(|x| x == k), "{k} is listed: {keys:?}");
    }
    assert!(
        !live.iter().any(|k| k == "kamailioSrc"),
        "a tree path applies at startup only: {live:?}"
    );
}

#[test]
fn live_settings_read_the_same_names() {
    let l = LiveSettings::from_json(&serde_json::json!({
        "analyzerDiagnostics": false,
        "kamailioSrc": "/ignored"
    }));
    assert_eq!(
        l.analyzer_diagnostics,
        Some(false),
        "a live setting is read"
    );
}
