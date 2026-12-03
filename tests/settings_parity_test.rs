//! The three places a setting has to exist, held against each other.
//!
//! A setting lives in the server (read from `initializationOptions`),
//! in the extension manifest (so it can be set at all), and in the
//! client's restart list (so changing it takes effect). Existing gates
//! check each is DOCUMENTED. None checked they agree with each other,
//! and `versionInHints` shipped read-but-undocumented until a docs
//! gate caught it at test time — with nothing at all standing between
//! "the server reads it" and "the user can set it".

use std::collections::BTreeSet;

fn read(rel: &str) -> String {
    std::fs::read_to_string(format!("{}/{}", env!("CARGO_MANIFEST_DIR"), rel))
        .unwrap_or_else(|e| panic!("{rel}: {e}"))
}

/// Init options the server reads: every field of the typed settings
/// struct the server reads `initializationOptions` with.
fn server_options() -> BTreeSet<String> {
    kamailio_lsp::settings::Settings::keys()
        .into_iter()
        .collect()
}

/// How the client renames a manifest setting on its way to the
/// server: `analyzerDiagnostics: cfg.get('diagnostics.analyzer')`.
///
/// The two names differ on purpose — the manifest groups settings for
/// the settings UI — so comparing them directly is meaningless. This
/// reads the translation the client actually performs.
fn client_renames() -> Vec<(String, String)> {
    let ext = read("client/src/extension.ts");
    let mut out = Vec::new();
    for (i, _) in ext.match_indices(": cfg.get") {
        // the server-side name is the identifier before the colon
        let server = ext[..i]
            .rsplit(|c: char| c.is_whitespace() || c == '{' || c == ',')
            .next()
            .unwrap_or("")
            .to_string();
        // and the manifest name is the first quoted string after it,
        // which may be on a LATER LINE: this client wraps its long
        // calls, and a line-at-a-time reader saw 13 of 20 of them
        let rest = &ext[i..];
        let Some(q) = rest.find('\'') else { continue };
        let Some((manifest, _)) = rest[q + 1..].split_once('\'') else {
            continue;
        };
        if server.is_empty() || manifest.is_empty() {
            continue;
        }
        out.push((manifest.to_string(), server));
    }
    out
}

/// Settings the extension manifest contributes, without the namespace.
fn manifest_settings() -> BTreeSet<String> {
    let pkg: serde_json::Value =
        serde_json::from_str(&read("client/package.json")).expect("the file holds valid JSON");
    pkg["contributes"]["configuration"]["properties"]
        .as_object()
        .expect("contributes.configuration.properties")
        .keys()
        .filter_map(|k| k.split_once('.').map(|(_, rest)| rest.to_string()))
        .collect()
}

/// Settings the client rebuilds the server for.
fn restart_settings() -> BTreeSet<String> {
    let ext = read("client/src/extension.ts");
    let block = ext
        .split_once("const restartSettings")
        .and_then(|(_, r)| r.split_once("];"))
        .map(|(b, _)| b)
        .expect("restartSettings exists");
    block
        .split('\'')
        .filter(|t| t.contains('.') && !t.contains('\n'))
        .filter_map(|t| t.split_once('.').map(|(_, rest)| rest.to_string()))
        .collect()
}

/// Settings whose VALUE the server reads at initialize only — as
/// opposed to the runtime toggles pushed by `didChangeConfiguration`.
fn initialize_only() -> BTreeSet<String> {
    let live: BTreeSet<String> = kamailio_lsp::settings::LiveSettings::keys()
        .into_iter()
        .collect();
    server_options().difference(&live).cloned().collect()
}

#[test]
fn every_option_the_server_reads_can_be_set_in_the_editor() {
    let server = server_options();
    let manifest = manifest_settings();
    // POSITIVE CONTROL: scans that stopped matching would agree
    // trivially.
    assert!(
        server.len() >= 8,
        "only {} option(s) scanned: {server:?}",
        server.len()
    );
    assert!(
        manifest.len() >= 8,
        "only {} setting(s) in the manifest",
        manifest.len()
    );

    let renames = client_renames();
    assert!(
        renames.len() >= 4,
        "only {} rename(s) read from the client: {renames:?}",
        renames.len()
    );
    let reachable: BTreeSet<String> = manifest
        .iter()
        .cloned()
        .chain(renames.iter().map(|(_, server)| server.clone()))
        .collect();
    let unreachable: Vec<&String> = server.difference(&reachable).collect();
    assert!(
        unreachable.is_empty(),
        "the server reads these, and the extension offers no way to set them: {unreachable:?}"
    );
}

#[test]
fn the_manifest_offers_nothing_the_server_ignores() {
    let server = server_options();
    let manifest = manifest_settings();
    assert!(server.len() >= 8 && manifest.len() >= 8, "control");

    // `enable`, `serverPath` and `trace.server` are the client's own:
    // it acts on them before the server exists, so the server never
    // reads them. Every other manifest entry must reach the server.
    // The client acts on these itself and the server never sees them:
    // `enable` and `serverPath` decide whether and what to launch,
    // `trace.server` is the language-client's own tracing, and
    // `associateIncludedFiles` gates a decision the extension makes
    // about document languages. Each is verified as read in
    // `client/src/extension.ts` rather than assumed client-side
    // because the server does not read it — which is exactly what an
    // orphaned setting would look like.
    const CLIENT_ONLY: &[&str] = &[
        "enable",
        "serverPath",
        "trace.server",
        "diagnostics.enable",
        "associateIncludedFiles",
    ];
    let ext = read("client/src/extension.ts");
    for c in CLIENT_ONLY {
        if *c == "trace.server" {
            continue; // consumed by vscode-languageclient, not our code
        }
        assert!(
            ext.contains(&format!("'{c}'")),
            "{c} is excused as client-only but the client does not read it either — \
             that is an orphan, not an exception"
        );
    }
    let renamed: BTreeSet<String> = client_renames()
        .into_iter()
        .map(|(manifest, _)| manifest)
        .collect();
    let ignored: Vec<&String> = manifest
        .difference(&server)
        .filter(|s| !CLIENT_ONLY.contains(&s.as_str()) && !renamed.contains(*s))
        .collect();
    assert!(
        ignored.is_empty(),
        "the manifest offers these and nothing reads them: {ignored:?}"
    );
}

#[test]
fn a_setting_read_only_at_startup_restarts_the_server() {
    let init_only = initialize_only();
    let restarts = restart_settings();
    assert!(
        init_only.len() >= 4,
        "only {} initialize-only option(s): {init_only:?}",
        init_only.len()
    );

    let silent: Vec<&String> = init_only.difference(&restarts).collect();
    assert!(
        silent.is_empty(),
        "read once at initialize and NOT in the client's restart list, so changing them \
         is pushed to a server that never looks again — the setting appears to do nothing: \
         {silent:?}"
    );
}

#[test]
fn the_restart_list_names_no_setting_that_does_not_exist() {
    let restarts = restart_settings();
    let manifest = manifest_settings();
    assert!(
        restarts.len() >= 5,
        "only {} restart entry(s): {restarts:?}",
        restarts.len()
    );

    let ghosts: Vec<&String> = restarts
        .iter()
        .filter(|r| !r.is_empty() && !manifest.contains(*r))
        .collect();
    assert!(
        ghosts.is_empty(),
        "the restart list names settings the manifest does not offer — a rename that \
         missed one leaves the real setting silently non-restarting: {ghosts:?}"
    );
}

/// The server reads a setting only through `settings::Settings`.
///
/// The gates above list settings with `Settings::keys()`. A setting
/// read some other way, with `opts.get("name")` on the raw JSON, would
/// be invisible to all of them, so the server holds no such read: the
/// two `.get("...")` calls it keeps are not settings (`route` indexes a
/// JSON body, `kamailioLsp` unwraps the namespace a client may send).
#[test]
fn the_server_reads_settings_only_through_the_typed_struct() {
    const NOT_SETTINGS: &[&str] = &["route", "kamailioLsp"];
    let src = read("src/server.rs");
    let mut raw: Vec<String> = Vec::new();
    let mut sites = 0usize;
    for (i, _) in src.match_indices(".get(\"") {
        let Some((name, _)) = src[i + 6..].split_once('"') else {
            continue;
        };
        sites += 1;
        if !NOT_SETTINGS.contains(&name) {
            raw.push(name.to_string());
        }
    }
    // POSITIVE CONTROL: the two known non-setting reads are found, so
    // an empty `raw` is a measurement and not an empty scan.
    assert_eq!(
        sites, 2,
        "expected the two non-setting reads, found {sites}"
    );
    assert!(
        raw.is_empty(),
        "read from the raw JSON instead of settings::Settings, so no gate lists them: {raw:?}"
    );
}

/// The rename map must be read from the client, not assumed.
#[test]
fn the_rename_map_covers_every_pushed_setting() {
    let ext = read("client/src/extension.ts");
    let pushed = ext.matches(": cfg.get").count();
    let mapped = client_renames().len();
    assert!(pushed >= 4, "control: {pushed} pushed setting(s)");
    assert_eq!(
        mapped, pushed,
        "the rename map reads {mapped} of {pushed} pushed settings — a setting it \
         misses looks like one the manifest offers and nothing reads"
    );
}

/// Every setting the docs describe must exist.
///
/// The existing gate runs the other way: settings the server reads
/// must be documented. A row for a setting that was renamed or
/// removed passes that gate and sends the reader to a setting that
/// does nothing.
#[test]
fn every_documented_setting_still_exists() {
    let features = read("docs/FEATURES.md");
    let manifest = manifest_settings();
    let mut ghosts: Vec<String> = Vec::new();
    for line in features
        .lines()
        .filter(|l| l.trim_start().starts_with("| `kamailioLsp."))
    {
        let Some(name) = line.split('`').nth(1) else {
            continue;
        };
        let Some((_, bare)) = name.split_once('.') else {
            continue;
        };
        if !manifest.contains(bare) {
            ghosts.push(name.to_string());
        }
    }
    assert!(
        ghosts.is_empty(),
        "documented settings that the extension no longer offers: {ghosts:?}"
    );
}

/// Every offered setting has a default and a description.
///
/// A setting with no default renders as an empty box the reader has
/// to guess at; one with no description is a name with nothing
/// explaining it — the same defect the keywords had.
#[test]
fn every_offered_setting_has_a_default_and_a_description() {
    let pkg: serde_json::Value = serde_json::from_str(&read("client/package.json")).unwrap();
    let props = pkg["contributes"]["configuration"]["properties"]
        .as_object()
        .expect("properties");
    assert!(props.len() >= 8, "control: {} setting(s)", props.len());

    let mut bad: Vec<String> = Vec::new();
    for (name, spec) in props {
        if spec.get("default").is_none() {
            bad.push(format!("{name}: no default"));
        }
        if spec
            .get("description")
            .and_then(|d| d.as_str())
            .is_none_or(|d| d.trim().is_empty())
        {
            bad.push(format!("{name}: no description"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n  "));
}
