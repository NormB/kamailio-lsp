//! Pull diagnostics: `textDocument/diagnostic` and
//! `workspace/diagnostic`.
//!
//! The workspace half carries the interesting decision. A config that
//! another config includes is a fragment, not a program: checking it
//! on its own would flag every route its parent defines as undefined.
//! Only roots — the files nothing else includes — are reported, and
//! their closures already cover the fragments.

mod common;
use common::Server;
use std::process::{Command, Stdio};

/// A client that pulls, as VS Code does.
fn caps(pull: bool) -> serde_json::Value {
    if pull {
        serde_json::json!({
            "textDocument": {"diagnostic": {"dynamicRegistration": false}},
            "workspace": {"diagnostics": {"refreshSupport": true}}
        })
    } else {
        serde_json::json!({})
    }
}

fn boot(
    tag: &str,
    pull: bool,
) -> (
    common::Scratch,
    Server,
    std::sync::mpsc::Receiver<serde_json::Value>,
    std::process::ChildStdin,
) {
    let scratch = common::Scratch::new(&format!("kamlsp-pull-{tag}"));
    let base = scratch.path().to_path_buf();
    std::fs::create_dir_all(&base).expect("the test can create its directory");

    let mut child = Server::new(
        Command::new(env!("CARGO_BIN_EXE_kamailio-lsp"))
            .env("KAMAILIO_LSP_BIN", "")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("the server binary starts"),
        &base,
    );
    let rx = common::spawn_reader(&mut child);
    let mut stdin = child
        .stdin
        .take()
        .expect("the server was spawned with a piped stdin");
    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
            "capabilities": caps(pull),
            "workspaceFolders":[{"uri": format!("file://{}", base.display()), "name":"w"}]}}),
    );
    let init = common::wait_for(&rx, |v| v["id"] == 1, "initialize");
    let provider = &init["result"]["capabilities"]["diagnosticProvider"];
    assert_eq!(provider["interFileDependencies"], serde_json::json!(true));
    assert_eq!(provider["workspaceDiagnostics"], serde_json::json!(true));
    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
    );
    (scratch, child, rx, stdin)
}

fn open(stdin: &mut std::process::ChildStdin, uri: &str, text: &str) {
    common::write_msg(
        stdin,
        &serde_json::json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
            "textDocument":{"uri":uri,"languageId":"kamailio-cfg","version":1,"text":text}}}),
    );
}

#[test]
fn a_document_report_carries_the_analyzer_findings() {
    let (base, mut child, rx, mut stdin) = boot("doc", true);
    let cfg = base.join("t.cfg");
    let text = "request_route {\n    route(MISSING);\n}\n";
    std::fs::write(&cfg, text).unwrap();
    let uri = format!("file://{}", cfg.display());
    open(&mut stdin, &uri, text);

    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","id":2,"method":"textDocument/diagnostic","params":{
            "textDocument":{"uri":uri}}}),
    );
    let r = common::wait_for(&rx, |v| v["id"] == 2, "diagnostic");
    assert_eq!(r["result"]["kind"], "full");
    let items = r["result"]["items"].as_array().expect("items");
    assert_eq!(items.len(), 1, "{}", r["result"]);
    assert!(
        items[0]["message"]
            .as_str()
            .unwrap_or("")
            .contains("MISSING")
    );
    assert!(
        r["result"]["resultId"].as_str().is_some(),
        "a report needs an identity for the unchanged case"
    );
    let _ = child.kill();
}

#[test]
fn an_unchanged_document_reports_unchanged() {
    let (base, mut child, rx, mut stdin) = boot("unchanged", true);
    let cfg = base.join("t.cfg");
    let text = "request_route {\n    route(MISSING);\n}\n";
    std::fs::write(&cfg, text).unwrap();
    let uri = format!("file://{}", cfg.display());
    open(&mut stdin, &uri, text);

    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","id":2,"method":"textDocument/diagnostic","params":{
            "textDocument":{"uri":uri}}}),
    );
    let first = common::wait_for(&rx, |v| v["id"] == 2, "diagnostic");
    let id = first["result"]["resultId"].as_str().unwrap().to_string();

    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","id":3,"method":"textDocument/diagnostic","params":{
            "textDocument":{"uri":uri},"previousResultId": id}}),
    );
    let again = common::wait_for(&rx, |v| v["id"] == 3, "diagnostic again");
    assert_eq!(
        again["result"]["kind"], "unchanged",
        "nothing moved, so the report must not resend: {}",
        again["result"]
    );
    let _ = child.kill();
}

#[test]
fn a_pulling_client_is_not_also_pushed_to() {
    let (base, mut child, rx, mut stdin) = boot("nopush", true);
    let cfg = base.join("t.cfg");
    let text = "request_route {\n    route(MISSING);\n}\n";
    std::fs::write(&cfg, text).unwrap();
    let uri = format!("file://{}", cfg.display());
    open(&mut stdin, &uri, text);
    // an edit would normally trigger the debounced analyzer publish
    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
            "textDocument":{"uri":uri,"version":2},
            "contentChanges":[{"text":"route {\n    route(STILL_MISSING);\n}\n"}]}}),
    );
    // give the debounce time to fire, then prove nothing was pushed by
    // asking for something else and seeing that answer arrive first
    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","id":9,"method":"textDocument/diagnostic","params":{
            "textDocument":{"uri":uri}}}),
    );
    let mut pushed = false;
    loop {
        let v = common::wait_for(
            &rx,
            |v| v["id"] == 9 || v["method"] == "textDocument/publishDiagnostics",
            "pull answer or a push",
        );
        if v["method"] == "textDocument/publishDiagnostics" {
            pushed = true;
            continue;
        }
        break;
    }
    assert!(
        !pushed,
        "a pulling client must not also receive pushed diagnostics"
    );
    let _ = child.kill();
}

#[test]
fn a_pushing_client_still_gets_pushed_diagnostics() {
    let (base, mut child, rx, mut stdin) = boot("push", false);
    let cfg = base.join("t.cfg");
    let text = "request_route {\n    route(MISSING);\n}\n";
    std::fs::write(&cfg, text).unwrap();
    let uri = format!("file://{}", cfg.display());
    open(&mut stdin, &uri, text);
    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
            "textDocument":{"uri":uri,"version":2},
            "contentChanges":[{"text":"route {\n    route(STILL_MISSING);\n}\n"}]}}),
    );
    let d = common::wait_for(
        &rx,
        |v| v["method"] == "textDocument/publishDiagnostics",
        "push for a non-pulling client",
    );
    assert!(
        !d["params"]["diagnostics"]
            .as_array()
            .unwrap_or(&vec![])
            .is_empty()
    );
    let _ = child.kill();
}

/// The decision that makes workspace diagnostics honest.
#[test]
fn only_root_configs_are_reported_never_the_fragments_they_include() {
    let (base, mut child, rx, mut stdin) = boot("workspace", true);
    // kamailio.cfg defines HELPER and includes the fragment that calls it;
    // the fragment on its own would look broken
    std::fs::write(
        base.join("kamailio-frag.cfg"),
        "route[CALLER] {\n    route(HELPER);\n}\n",
    )
    .unwrap();
    std::fs::write(
        base.join("kamailio.cfg"),
        "include_file \"kamailio-frag.cfg\"\nroute[HELPER] {\n    exit;\n}\nroute {\n    route(GHOST);\n}\n",
    )
    .unwrap();

    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","id":5,"method":"workspace/diagnostic","params":{
            "previousResultIds":[]}}),
    );
    let r = common::wait_for(&rx, |v| v["id"] == 5, "workspace/diagnostic");
    let items = r["result"]["items"].as_array().expect("items");
    let reported: Vec<&str> = items
        .iter()
        .map(|i| i["uri"].as_str().unwrap_or(""))
        .collect();

    assert!(
        reported.iter().any(|u| u.ends_with("kamailio.cfg")),
        "the root must be reported: {reported:?}"
    );
    assert!(
        !reported.iter().any(|u| u.ends_with("kamailio-frag.cfg")),
        "an included fragment is not a program and must not be reported: {reported:?}"
    );
    // and the root's own real problem is there
    let main = items
        .iter()
        .find(|i| i["uri"].as_str().unwrap_or("").ends_with("kamailio.cfg"))
        .unwrap();
    let msgs: Vec<&str> = main["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["message"].as_str().unwrap_or(""))
        .collect();
    assert!(
        msgs.iter().any(|m| m.contains("GHOST")),
        "the root's undefined route should show: {msgs:?}"
    );
    assert!(
        !msgs.iter().any(|m| m.contains("HELPER")),
        "HELPER is defined in the root, so the fragment's call is fine: {msgs:?}"
    );
    let _ = child.kill();
}

/// The sweep must read the workspace the way the include graph does,
/// or a document's analysis and the workspace report disagree about
/// which file is a program.  Two ways they used to: a `..` in the
/// include path, and a config with one byte that is not UTF-8.
#[test]
fn the_sweep_agrees_with_the_include_graph() {
    let (base, mut child, rx, mut stdin) = boot("sweep-graph", true);
    std::fs::create_dir_all(base.join("sub")).unwrap();
    std::fs::write(
        base.join("frag.inc"),
        "route[CALLER] {\n    route(HELPER);\n}\n",
    )
    .unwrap();
    std::fs::write(
        base.join("kamailio.cfg"),
        "include_file \"sub/../frag.inc\"\nroute[HELPER] {\n    exit;\n}\n",
    )
    .unwrap();
    // latin-1 `é` in a comment: a root all the same
    std::fs::write(
        base.join("kamailio-latin1.cfg"),
        b"# caf\xe9\nrequest_route {\n    route(GHOST);\n}\n",
    )
    .unwrap();
    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","id":5,"method":"workspace/diagnostic","params":{
            "previousResultIds":[]}}),
    );
    let r = common::wait_for(&rx, |v| v["id"] == 5, "workspace/diagnostic");
    let items = r["result"]["items"].as_array().expect("items");
    let mut reported: Vec<String> = items
        .iter()
        .map(|i| {
            let u = i["uri"].as_str().unwrap_or("");
            u.rsplit('/').next().unwrap_or("").to_string()
        })
        .collect();
    reported.sort();
    assert_eq!(reported, vec!["kamailio-latin1.cfg", "kamailio.cfg"]);
    let latin = items
        .iter()
        .find(|i| {
            i["uri"]
                .as_str()
                .unwrap_or("")
                .ends_with("kamailio-latin1.cfg")
        })
        .unwrap();
    assert!(
        latin["items"].to_string().contains("GHOST"),
        "the latin-1 root is analysed: {latin}"
    );
    let _ = child.kill();
}

/// The extension claims configs by name, so the sweep does too: a file
/// another tool owns is reported only once it is open as a Kamailio
/// config.
#[test]
fn the_sweep_reports_files_named_as_configs_or_open() {
    let (base, _child, rx, mut stdin) = boot("foreign", true);
    let broken = "request_route {\n    route(GHOST);\n}\n";
    for name in [
        "kamailio.cfg",
        "kamailio-edge.cfg",
        "edge.kamailio.cfg",
        "haproxy.cfg",
        "template.m4",
        "opened.cfg",
    ] {
        std::fs::write(base.join(name), broken).expect("the test can write its file");
    }
    open(
        &mut stdin,
        &format!("file://{}", base.join("opened.cfg").display()),
        broken,
    );
    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","id":5,"method":"workspace/diagnostic","params":{
            "previousResultIds":[]}}),
    );
    let r = common::wait_for(&rx, |v| v["id"] == 5, "workspace/diagnostic");
    let mut reported: Vec<&str> = r["result"]["items"]
        .as_array()
        .expect("items")
        .iter()
        .filter_map(|i| i["uri"].as_str()?.rsplit('/').next())
        .collect();
    reported.sort_unstable();
    assert_eq!(
        reported,
        vec![
            "edge.kamailio.cfg",
            "kamailio-edge.cfg",
            "kamailio.cfg",
            "opened.cfg"
        ]
    );
}

#[test]
fn a_live_setting_asks_a_pulling_client_to_pull_again() {
    let (base, _child, rx, mut stdin) = boot("live", true);
    let text = "request_route {\n    route(MISSING);\n}\n";
    let uri = format!("file://{}", base.join("t.cfg").display());
    open(&mut stdin, &uri, text);
    let refresh = |stdin: &mut std::process::ChildStdin, what: &str| {
        let r = common::wait_for(&rx, |v| v["method"] == "workspace/diagnostic/refresh", what);
        common::write_msg(
            stdin,
            &serde_json::json!({"jsonrpc":"2.0","id":r["id"].clone(),"result":null}),
        );
    };
    refresh(&mut stdin, "the refresh after opening");
    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","method":"workspace/didChangeConfiguration","params":{
            "settings":{"kamailioLsp":{"analyzerDiagnostics":false}}}}),
    );
    refresh(&mut stdin, "the refresh after the setting changed");
    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","id":7,"method":"textDocument/diagnostic","params":{
            "textDocument":{"uri":uri}}}),
    );
    let r = common::wait_for(&rx, |v| v["id"] == 7, "diagnostic");
    assert_eq!(r["result"]["items"], serde_json::json!([]));
}
