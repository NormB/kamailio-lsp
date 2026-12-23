//! Inlay hints over real LSP stdio.
//!
//! Hints come from the documentation catalogue, which is what keeps
//! keywords out without special-casing them: `if (...)` is not a
//! documented function, so it gets nothing.

mod common;
use common::Server;
use std::process::{Command, Stdio};

fn mk_tree(root: &std::path::Path) {
    let w = |p: std::path::PathBuf, c: &str| {
        std::fs::create_dir_all(p.parent().expect("the path has a parent directory"))
            .expect("the test can create its directory");
        std::fs::write(p, c).expect("the test can write its file");
    };
    w(
        root.join("src/modules/tm/README"),
        "TM Module\n\n2. Functions\n\n\
         2.1.  t_relay([flags],[outbound_proxy])\n\n   Relay it.\n\n\
         2.2.  t_newtran()\n\n   New transaction.\n",
    );
}

const CFG: &str = "\
loadmodule \"tm.so\"
request_route {
    t_relay(\"udp\", 1);
    t_newtran();
    if (1) {
        exit;
    }
}
";

fn boot(
    tag: &str,
    opts: serde_json::Value,
) -> (
    common::Scratch,
    Server,
    std::sync::mpsc::Receiver<serde_json::Value>,
    std::process::ChildStdin,
    String,
) {
    let scratch = common::Scratch::new(&format!("kamlsp-hint-{tag}"));
    let base = scratch.path().to_path_buf();
    let tree = base.join("tree");
    mk_tree(&tree);
    let cfg = base.join("t.cfg");
    std::fs::write(&cfg, CFG).expect("the test can write its file");
    let uri = format!("file://{}", cfg.display());

    let mut child = Server::new(
        Command::new(env!("CARGO_BIN_EXE_kamailio-lsp"))
            .env("KAMAILIO_LSP_BIN", "")
            .env("KAMAILIO_LSP_SRC", tree.display().to_string())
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
            "capabilities":{}, "initializationOptions": opts}}),
    );
    let init = common::wait_for(&rx, |v| v["id"] == 1, "initialize");
    assert_eq!(
        init["result"]["capabilities"]["inlayHintProvider"],
        serde_json::json!(true),
        "inlay hint capability not advertised"
    );
    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
    );
    common::wait_for(
        &rx,
        |v| {
            v["method"] == "window/logMessage"
                && v["params"]["message"]
                    .as_str()
                    .unwrap_or("")
                    .contains("ready (")
        },
        "harvest-ready",
    );
    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
            "textDocument":{"uri":uri,"languageId":"kamailio-cfg","version":1,"text":CFG}}}),
    );
    (scratch, child, rx, stdin, uri)
}

fn hints(
    stdin: &mut std::process::ChildStdin,
    rx: &std::sync::mpsc::Receiver<serde_json::Value>,
    uri: &str,
    id: i64,
    from: u32,
    to: u32,
) -> Vec<(u64, u64, String)> {
    common::write_msg(
        stdin,
        &serde_json::json!({"jsonrpc":"2.0","id":id,"method":"textDocument/inlayHint","params":{
            "textDocument":{"uri":uri},
            "range":{"start":{"line":from,"character":0},"end":{"line":to,"character":0}}}}),
    );
    let r = common::wait_for(rx, |v| v["id"] == id, "inlayHint");
    r["result"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .map(|h| {
            (
                h["position"]["line"].as_u64().unwrap_or(0),
                h["position"]["character"].as_u64().unwrap_or(0),
                h["label"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect()
}

#[test]
fn documented_call_arguments_get_their_parameter_names() {
    let (_scratch, mut child, rx, mut stdin, uri) = boot("basic", serde_json::json!({}));
    let got = hints(&mut stdin, &rx, &uri, 2, 0, 20);
    assert_eq!(
        got,
        vec![
            (2, 12, "flags:".to_string()),
            (2, 19, "outbound_proxy:".to_string()),
        ],
        "bracket markers must be stripped and both arguments hinted"
    );
    let _ = child.kill();
}

#[test]
fn undocumented_calls_and_keywords_get_nothing() {
    let (_scratch, mut child, rx, mut stdin, uri) = boot("keywords", serde_json::json!({}));
    let got = hints(&mut stdin, &rx, &uri, 2, 0, 20);
    assert!(
        got.iter().all(|(l, _, _)| *l == 2),
        "only the documented call on line 2 is hinted: {got:?}"
    );
    let _ = child.kill();
}

#[test]
fn a_call_with_no_arguments_is_not_hinted() {
    let (_scratch, mut child, rx, mut stdin, uri) = boot("noargs", serde_json::json!({}));
    let got = hints(&mut stdin, &rx, &uri, 2, 3, 3);
    assert!(got.is_empty(), "t_newtran() takes nothing: {got:?}");
    let _ = child.kill();
}

#[test]
fn hints_are_limited_to_the_requested_range() {
    let (_scratch, mut child, rx, mut stdin, uri) = boot("range", serde_json::json!({}));
    let got = hints(&mut stdin, &rx, &uri, 2, 4, 8);
    assert!(got.is_empty(), "line 2 is outside the viewport: {got:?}");
    let _ = child.kill();
}

#[test]
fn the_setting_turns_them_off() {
    let (_scratch, mut child, rx, mut stdin, uri) =
        boot("off", serde_json::json!({"inlayHintParameterNames": false}));
    let got = hints(&mut stdin, &rx, &uri, 2, 0, 20);
    assert!(got.is_empty(), "hints were disabled: {got:?}");
    let _ = child.kill();
}

#[test]
fn the_setting_applies_live() {
    let (_scratch, mut child, rx, mut stdin, uri) = boot(
        "live",
        serde_json::json!({"inlayHintParameterNames": false}),
    );
    assert!(hints(&mut stdin, &rx, &uri, 2, 0, 20).is_empty());
    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","method":"workspace/didChangeConfiguration","params":{
            "settings":{"kamailioLsp":{"inlayHintParameterNames": true}}}}),
    );
    assert!(
        !hints(&mut stdin, &rx, &uri, 3, 0, 20).is_empty(),
        "the toggle must apply without a restart"
    );
    let _ = child.kill();
}

/// Preprocessor symbols carry their expansion as a hint, so a config
/// full of `#!define`d constants reads without jumping around.  The
/// definition site is not hinted: `#!define PORT 5060` already says
/// what it binds.
#[test]
fn preprocessor_symbols_show_what_they_expand_to() {
    let scratch = common::Scratch::new("kamlsp-hint-def");
    let base = scratch.path().to_path_buf();
    std::fs::create_dir_all(&base).unwrap();
    let text = "#!KAMAILIO\n#!define PORT 5060\nrequest_route {\n#!ifdef PORT\n    xlog(\"PORT\");\n#!endif\n}\n";
    let cfg = base.join("t.cfg");
    std::fs::write(&cfg, text).unwrap();
    let uri = format!("file://{}", cfg.display());

    let mut child = Server::new(
        Command::new(env!("CARGO_BIN_EXE_kamailio-lsp"))
            .env("KAMAILIO_LSP_BIN", "")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
        &base,
    );
    let rx = common::spawn_reader(&mut child);
    let mut stdin = child.stdin.take().unwrap();
    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}),
    );
    common::wait_for(&rx, |v| v["id"] == 1, "initialize");
    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
    );
    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
            "textDocument":{"uri":uri,"languageId":"kamailio-cfg","version":1,"text":text}}}),
    );
    let got = hints(&mut stdin, &rx, &uri, 2, 0, 20);

    // the `#!ifdef PORT` operand is a use even though it is not code
    assert!(
        got.iter().any(|(l, _, lab)| *l == 3 && lab == "= 5060"),
        "the #!ifdef operand should be hinted: {got:?}"
    );
    // the definition itself is not hinted
    assert!(
        !got.iter().any(|(l, _, _)| *l == 1),
        "the #!define line hints itself: {got:?}"
    );
    // and a name inside a string is not a use.  Only DEFINE hints are
    // in question here — `xlog("PORT")` legitimately carries a
    // parameter-name hint now that xlog's signature is documented, and
    // asserting the line is bare would be asserting that it is not.
    assert!(
        !got.iter()
            .any(|(l, _, lab)| *l == 4 && lab.starts_with("= ")),
        "a name inside a string is not a use: {got:?}"
    );
    let _ = child.kill();
}

/// `inlayHintDefineValues` turns the define hints off at startup, and
/// back on without a restart. The server applies its live settings in
/// one place for both paths, so this covers the startup read and the
/// live one.
#[test]
fn the_define_value_setting_applies_at_startup_and_live() {
    let scratch = common::Scratch::new("kamlsp-hint-def-toggle");
    let base = scratch.path().to_path_buf();
    std::fs::create_dir_all(&base).expect("the scratch directory");
    let text =
        "#!KAMAILIO\n#!define PORT 5060\nrequest_route {\n#!ifdef PORT\n    exit;\n#!endif\n}\n";
    let cfg = base.join("t.cfg");
    std::fs::write(&cfg, text).expect("the test writes its config");
    let uri = format!("file://{}", cfg.display());
    let mut child = Server::new(
        Command::new(env!("CARGO_BIN_EXE_kamailio-lsp"))
            .env("KAMAILIO_LSP_BIN", "")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("the server starts"),
        &base,
    );
    let rx = common::spawn_reader(&mut child);
    let mut stdin = child.stdin.take().expect("the server's stdin");
    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
            "capabilities":{}, "initializationOptions": {"inlayHintDefineValues": false}}}),
    );
    common::wait_for(&rx, |v| v["id"] == 1, "initialize");
    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
    );
    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
            "textDocument":{"uri":uri,"languageId":"kamailio-cfg","version":1,"text":text}}}),
    );
    let define_hints =
        |got: &[(u64, u64, String)]| got.iter().filter(|(_, _, l)| l.starts_with("= ")).count();
    let off = hints(&mut stdin, &rx, &uri, 2, 0, 20);
    assert_eq!(
        define_hints(&off),
        0,
        "the setting is off at startup: {off:?}"
    );
    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","method":"workspace/didChangeConfiguration","params":{
            "settings":{"kamailioLsp":{"inlayHintDefineValues": true}}}}),
    );
    let on = hints(&mut stdin, &rx, &uri, 3, 0, 20);
    assert_eq!(define_hints(&on), 1, "turned on without a restart: {on:?}");
    let _ = child.kill();
}

/// Two modules export `save` with different parameters.  The one a
/// file of the closure loads is the one the call means.
#[test]
fn a_module_loaded_by_an_included_file_names_the_signature() {
    let (base, _child, rx, mut stdin, _uri) = boot("closure", serde_json::json!({}));
    for (module, sig) in [
        ("aaa_other", "save(route, domain)"),
        ("registrar", "save(domain, flags)"),
    ] {
        let readme = base.join(format!("tree/src/modules/{module}/README"));
        std::fs::create_dir_all(readme.parent().expect("the path has a parent directory"))
            .expect("the test can create its directory");
        std::fs::write(
            readme,
            format!("{module} Module\n\n2. Functions\n\n2.1.  {sig}\n\n   Saves.\n"),
        )
        .expect("the test can write its file");
    }
    // the tree changed: have the server read it again
    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","method":"workspace/didChangeWatchedFiles","params":{
            "changes":[{"uri": format!("file://{}/tree/src/modules/registrar/README", base.display()), "type": 1}]}}),
    );
    std::fs::write(base.join("modules.cfg"), "loadmodule \"registrar.so\"\n")
        .expect("the test can write its file");
    let text =
        "include_file \"modules.cfg\"\nrequest_route {\n    save(\"location\", \"0x04\");\n}\n";
    let uri = format!("file://{}", base.join("root.cfg").display());
    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
            "textDocument":{"uri":uri,"languageId":"kamailio-cfg","version":1,"text":text}}}),
    );
    // the harvest runs beside the requests: ask until it has landed
    let mut id = 60;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    let labels = loop {
        id += 1;
        let got: Vec<String> = hints(&mut stdin, &rx, &uri, id, 2, 3)
            .into_iter()
            .map(|(_, _, l)| l)
            .collect();
        if !got.is_empty() {
            break got;
        }
        assert!(std::time::Instant::now() < deadline, "no hint appeared");
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    assert_eq!(labels, vec!["domain:", "flags:"]);
    let mut ask = |method: &str| {
        id += 1;
        common::write_msg(
            &mut stdin,
            &serde_json::json!({"jsonrpc":"2.0","id":id,"method":method,"params":{
                "textDocument":{"uri":uri},"position":{"line":2,"character":if method.ends_with("hover") { 5 } else { 9 }}}}),
        );
        common::wait_for(&rx, |v| v["id"] == id, method)["result"].to_string()
    };
    for method in ["textDocument/hover", "textDocument/signatureHelp"] {
        let got = ask(method);
        assert!(got.contains("save(domain, flags)"), "{method}: {got}");
    }
}
