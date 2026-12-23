//! Workspace symbols, code lenses, quick fixes, and semantic tokens
//! over stdio.

mod common;
use common::Server;
use std::process::{Command, Stdio};

const DOC: &str = "route[HELPER] {\n    exit;\n}\nroute[OTHER_THING] {\n    exit;\n}\nfailure_route[HELPER] {\n    drop;\n}\nrequest_route {\n    route(HELPER);\n    route(HELPER);\n}\n";

fn boot(
    tag: &str,
    opts: serde_json::Value,
    text: &str,
) -> (
    common::Scratch,
    Server,
    std::sync::mpsc::Receiver<serde_json::Value>,
    std::process::ChildStdin,
    String,
) {
    let scratch = common::Scratch::new(&format!("kamlsp-nav-{tag}"));
    let base = scratch.path().to_path_buf();
    std::fs::create_dir_all(&base).expect("the test can create its directory");
    let cfg = base.join("t.cfg");
    std::fs::write(&cfg, text).expect("the test can write its file");
    let uri = format!("file://{}", cfg.display());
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
        "capabilities":{}, "initializationOptions": opts}}),
    );
    let init = common::wait_for(&rx, |v| v["id"] == 1, "init");
    assert!(
        init["result"]["capabilities"]["workspaceSymbolProvider"]
            .as_bool()
            .unwrap_or(false),
        "workspaceSymbolProvider must be advertised"
    );
    assert!(
        !init["result"]["capabilities"]["codeLensProvider"].is_null(),
        "codeLensProvider must be advertised"
    );
    assert!(
        !init["result"]["capabilities"]["semanticTokensProvider"].is_null(),
        "semanticTokensProvider must be advertised"
    );
    assert!(
        !init["result"]["capabilities"]["codeActionProvider"].is_null(),
        "codeActionProvider must be advertised"
    );
    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
    );
    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
        "textDocument":{"uri":uri,"languageId":"kamailio-cfg","version":1,"text":text}}}),
    );
    (scratch, child, rx, stdin, uri)
}

#[test]
fn workspace_symbols_filter_across_open_docs() {
    let (_base, mut child, rx, mut stdin, _uri) =
        boot("ws", serde_json::json!({"kamailioPath":""}), DOC);
    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","id":2,"method":"workspace/symbol","params":{"query":"help"}}),
    );
    let v = common::wait_for(&rx, |v| v["id"] == 2, "wsym");
    let syms = v["result"].as_array().expect("symbols");
    // both the route and the failure_route carry the name
    assert_eq!(syms.len(), 2, "{syms:?}");
    assert!(syms.iter().any(|s| s["name"] == "route[HELPER]"));
    assert!(syms.iter().any(|s| s["name"] == "failure_route[HELPER]"));
    // case-insensitive
    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","id":3,"method":"workspace/symbol","params":{"query":"OTHER_TH"}}),
    );
    let v = common::wait_for(&rx, |v| v["id"] == 3, "wsym-ci");
    assert_eq!(v["result"].as_array().unwrap().len(), 1);
    // empty query returns everything named
    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","id":4,"method":"workspace/symbol","params":{"query":""}}),
    );
    let v = common::wait_for(&rx, |v| v["id"] == 4, "wsym-all");
    assert!(v["result"].as_array().unwrap().len() >= 3);
    child.kill().ok();
}

#[test]
fn code_lens_counts_route_references() {
    let (_base, mut child, rx, mut stdin, uri) =
        boot("cl", serde_json::json!({"kamailioPath":""}), DOC);
    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","id":2,"method":"textDocument/codeLens","params":{
        "textDocument":{"uri":uri}}}),
    );
    let v = common::wait_for(&rx, |v| v["id"] == 2, "codelens");
    let lenses = v["result"].as_array().expect("lenses");
    // only CALLABLE (kind "route") named blocks get a lens: not the
    // anonymous request_route, and NOT the failure_route[HELPER]
    assert_eq!(lenses.len(), 2, "{lenses:?}");
    let helper = lenses
        .iter()
        .find(|l| l["range"]["start"]["line"] == 0)
        .expect("lens on HELPER");
    assert_eq!(helper["command"]["title"], "2 references");
    let other = lenses
        .iter()
        .find(|l| l["range"]["start"]["line"] == 3)
        .expect("lens on OTHER_THING");
    assert_eq!(other["command"]["title"], "0 references");
    assert!(
        !lenses.iter().any(|l| l["range"]["start"]["line"] == 6),
        "failure_route must not carry a reference lens: {lenses:?}"
    );
    child.kill().ok();
}

#[test]
fn code_lens_can_be_disabled() {
    let (_base, mut child, rx, mut stdin, uri) = boot(
        "cloff",
        serde_json::json!({"kamailioPath":"", "codeLensReferences": false}),
        DOC,
    );
    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","id":2,"method":"textDocument/codeLens","params":{
        "textDocument":{"uri":uri}}}),
    );
    let v = common::wait_for(&rx, |v| v["id"] == 2, "codelens-off");
    assert!(
        v["result"].is_null() || v["result"].as_array().unwrap().is_empty(),
        "no lenses when disabled: {v}"
    );
    child.kill().ok();
}

#[test]
fn quick_fix_creates_a_route_stub() {
    let broken = "request_route {\n    route(MISSING);\n}\n";
    let (_base, mut child, rx, mut stdin, uri) =
        boot("qf", serde_json::json!({"kamailioPath":""}), broken);
    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","id":2,"method":"textDocument/codeAction","params":{
        "textDocument":{"uri":uri},
        "range":{"start":{"line":1,"character":10},"end":{"line":1,"character":17}},
        "context":{"diagnostics":[{
            "range":{"start":{"line":1,"character":10},"end":{"line":1,"character":17}},
            "severity":2,"source":"kamailio-lsp",
            "message":"route 'MISSING' is not defined here or in included files"}]}}}),
    );
    let v = common::wait_for(&rx, |v| v["id"] == 2, "codeAction");
    let actions = v["result"].as_array().expect("actions");
    assert_eq!(actions.len(), 1, "{actions:?}");
    let a = &actions[0];
    assert_eq!(a["title"], "Create route[MISSING]");
    assert_eq!(a["kind"], "quickfix");
    let edits = a["edit"]["changes"][&uri].as_array().expect("edit");
    assert_eq!(edits[0]["range"]["start"]["line"], 3, "appended at EOF");
    let stub = edits[0]["newText"].as_str().unwrap();
    assert!(stub.contains("route[MISSING]"));
    assert!(stub.contains("exit;"), "kamailio stubs need a body: {stub}");
    child.kill().ok();
}

#[test]
fn quick_fix_loads_the_exporting_module() {
    // the diagnostic position points at the call's closing paren
    // (live 6.0.1 and 6.1.5 shape: "unknown command, missing
    // loadmodule?")
    let scratch = common::Scratch::new("kamlsp-qflm");
    let base = scratch.path().to_path_buf();
    let tree = base.join("tree");
    std::fs::create_dir_all(tree.join("src/modules/tm")).unwrap();
    std::fs::write(
        tree.join("src/modules/tm/README"),
        "TM Module\n\n2. Functions\n\n2.1.  t_relay([host, port])\n\n   Relays.\n",
    )
    .unwrap();
    let doc = "loadmodule \"sl.so\"\nrequest_route {\n    t_relay();\n}\n";
    let cfg = base.join("t.cfg");
    std::fs::write(&cfg, doc).unwrap();
    let uri = format!("file://{}", cfg.display());
    let mut child = Server::new(
        Command::new(env!("CARGO_BIN_EXE_kamailio-lsp"))
            .env_remove("KAMAILIO_LSP_BIN")
            .env_remove("KAMAILIO_LSP_SRC")
            .env_remove("KAMAILIO_LSP_WIKI")
            .env(
                "KAMAILIO_LSP_CACHE_DIR",
                base.join("cache").display().to_string(),
            )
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
        &serde_json::json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
        "capabilities":{},
        "initializationOptions":{"kamailioPath":"","kamailioSrc": tree.display().to_string()}}}),
    );
    common::wait_for(&rx, |v| v["id"] == 1, "init");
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
                    .contains("ready")
        },
        "ready",
    );
    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
        "textDocument":{"uri":uri,"languageId":"kamailio-cfg","version":1,"text":doc}}}),
    );
    // position = the `)` of t_relay() on line 2 (0-based col 12)
    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","id":2,"method":"textDocument/codeAction","params":{
        "textDocument":{"uri":uri},
        "range":{"start":{"line":2,"character":12},"end":{"line":2,"character":13}},
        "context":{"diagnostics":[{
            "range":{"start":{"line":2,"character":12},"end":{"line":2,"character":13}},
            "severity":1,"source":"kamailio -c",
            "message":"unknown command, missing loadmodule?"}]}}}),
    );
    let v = common::wait_for(&rx, |v| v["id"] == 2, "codeAction");
    let actions = v["result"].as_array().expect("actions");
    assert_eq!(actions.len(), 1, "{actions:?}");
    assert!(
        actions[0]["title"].as_str().unwrap().contains("tm"),
        "{actions:?}"
    );
    let edits = actions[0]["edit"]["changes"][&uri].as_array().unwrap();
    assert_eq!(edits[0]["range"]["start"]["line"], 1, "after loadmodule");
    assert_eq!(edits[0]["newText"], "loadmodule \"tm.so\"\n");
    child.kill().ok();
}

#[test]
fn semantic_tokens_over_stdio() {
    let (_base, mut child, rx, mut stdin, uri) = boot(
        "sem",
        serde_json::json!({"kamailioPath":""}),
        "route[AB] {\n    route(AB);\n}\n",
    );
    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","id":2,"method":"textDocument/semanticTokens/full","params":{
        "textDocument":{"uri":uri}}}),
    );
    let v = common::wait_for(&rx, |v| v["id"] == 2, "semanticTokens");
    let data = v["result"]["data"].as_array().expect("data");
    assert_eq!(data.len() % 5, 0);
    let first: Vec<u64> = data[..5].iter().map(|x| x.as_u64().unwrap()).collect();
    assert_eq!(first, vec![0, 6, 2, 0, 0], "route name at line 0 col 6");
    child.kill().ok();
}

/// Edits a rename produced, as (line, start, end, newText), sorted.
fn edits_of(v: &serde_json::Value, uri: &str) -> Vec<(u64, u64, u64, String)> {
    let mut out: Vec<_> = v["result"]["changes"][uri]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .map(|e| {
            (
                e["range"]["start"]["line"]
                    .as_u64()
                    .expect("an LSP position field is a number"),
                e["range"]["start"]["character"]
                    .as_u64()
                    .expect("an LSP position field is a number"),
                e["range"]["end"]["character"]
                    .as_u64()
                    .expect("an LSP position field is a number"),
                e["newText"]
                    .as_str()
                    .expect("a text edit carries its new text")
                    .to_string(),
            )
        })
        .collect();
    out.sort();
    out
}

fn request(
    stdin: &mut std::process::ChildStdin,
    rx: &std::sync::mpsc::Receiver<serde_json::Value>,
    id: i64,
    method: &str,
    params: serde_json::Value,
) -> serde_json::Value {
    common::write_msg(
        stdin,
        &serde_json::json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}),
    );
    common::wait_for(rx, |v| v["id"] == id, method)
}

const ARMED: &str = "request_route {\n    t_on_failure(\"FR\");\n    t_relay();\n}\nfailure_route[FR] {\n    exit;\n}\n";

#[test]
fn renaming_a_failure_route_rewrites_the_string_that_arms_it() {
    let (_base, mut child, rx, mut stdin, uri) = boot("rename-armed", serde_json::json!({}), ARMED);
    // F2 is allowed on the failure route's name
    let prep = request(
        &mut stdin,
        &rx,
        20,
        "textDocument/prepareRename",
        serde_json::json!({"textDocument":{"uri":uri},"position":{"line":4,"character":15}}),
    );
    assert_eq!(prep["result"]["placeholder"], "FR", "{prep}");
    let v = request(
        &mut stdin,
        &rx,
        21,
        "textDocument/rename",
        serde_json::json!({"textDocument":{"uri":uri},"position":{"line":4,"character":15},"newName":"ON_FAIL"}),
    );
    assert_eq!(
        edits_of(&v, &uri),
        vec![
            (1, 18, 20, "ON_FAIL".to_string()),
            (4, 14, 16, "ON_FAIL".to_string()),
        ],
        "the t_on_failure string must follow the definition: {v}"
    );
    // references from the definition include the arming string
    let refs = request(
        &mut stdin,
        &rx,
        22,
        "textDocument/references",
        serde_json::json!({"textDocument":{"uri":uri},"position":{"line":4,"character":15},
            "context":{"includeDeclaration":false}}),
    );
    let lines: Vec<u64> = refs["result"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["range"]["start"]["line"].as_u64().unwrap())
        .collect();
    assert_eq!(lines, vec![1], "{refs}");
    child.kill().ok();
}

#[test]
fn a_rename_onto_an_existing_route_is_refused() {
    let (_base, mut child, rx, mut stdin, uri) = boot("rename-taken", serde_json::json!({}), DOC);
    // route[OTHER_THING] renamed to HELPER, which already exists
    let v = request(
        &mut stdin,
        &rx,
        23,
        "textDocument/rename",
        serde_json::json!({"textDocument":{"uri":uri},"position":{"line":3,"character":8},"newName":"HELPER"}),
    );
    assert!(v["result"].is_null(), "no edit may be offered: {v}");
    let msg = v["error"]["message"].as_str().unwrap_or("");
    assert!(
        msg.contains("'HELPER'") && msg.contains("already defined"),
        "the refusal must say why: {v}"
    );
    child.kill().ok();
}

const ALIASED: &str = "#!define R MYROUTE\nrequest_route {\n    route(R);\n    route(MYROUTE);\n}\nroute[MYROUTE] {\n    exit;\n}\n";

#[test]
fn renaming_a_route_rewrites_the_define_that_aliases_it() {
    let (_base, mut child, rx, mut stdin, uri) =
        boot("rename-alias", serde_json::json!({}), ALIASED);
    let v = request(
        &mut stdin,
        &rx,
        24,
        "textDocument/rename",
        serde_json::json!({"textDocument":{"uri":uri},"position":{"line":5,"character":8},"newName":"RENAMED"}),
    );
    assert_eq!(
        edits_of(&v, &uri),
        vec![
            (0, 11, 18, "RENAMED".to_string()),
            (3, 10, 17, "RENAMED".to_string()),
            (5, 6, 13, "RENAMED".to_string()),
        ],
        "route(R) must still reach the route after the rename: {v}"
    );
    let refs = request(
        &mut stdin,
        &rx,
        25,
        "textDocument/references",
        serde_json::json!({"textDocument":{"uri":uri},"position":{"line":5,"character":8},
            "context":{"includeDeclaration":false}}),
    );
    let mut lines: Vec<u64> = refs["result"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["range"]["start"]["line"].as_u64().unwrap())
        .collect();
    lines.sort();
    assert_eq!(
        lines,
        vec![0, 2, 3],
        "the alias and the call through it are references: {refs}"
    );
    child.kill().ok();
}

#[test]
fn a_define_name_at_a_route_call_is_not_renamed() {
    // with `#!define R MYROUTE` the name `R` in `route(R)` is expanded
    // before the parser reads it (cfg.lex 6.1.5:1492), so an edit of
    // the call alone would send it to a route that does not exist
    let text = "#!define R MYROUTE\n#!define D MYDEF\nrequest_route {\n    route(R);\n    route(\"R\");\n}\nroute[MYROUTE] { exit; }\nroute[D] { exit; }\nroute[\"R\"] { exit; }\n";
    let (_base, _child, rx, mut stdin, uri) = boot("rename-define", serde_json::json!({}), text);
    let mut id = 30;
    let mut ask = |line: u32, character: u32| {
        id += 2;
        let at = serde_json::json!({"line":line,"character":character});
        let prepared = request(
            &mut stdin,
            &rx,
            id,
            "textDocument/prepareRename",
            serde_json::json!({"textDocument":{"uri":uri},"position":at}),
        );
        let renamed = request(
            &mut stdin,
            &rx,
            id + 1,
            "textDocument/rename",
            serde_json::json!({"textDocument":{"uri":uri},"position":at,"newName":"NEWNAME"}),
        );
        (prepared, renamed)
    };
    for (line, col, name) in [(3, 10, "R"), (7, 6, "D")] {
        let (prepared, renamed) = ask(line, col);
        for v in [prepared, renamed] {
            assert!(v["result"].is_null(), "{v}");
            let msg = v["error"]["message"].as_str().unwrap_or("");
            assert!(
                msg.contains(&format!("'{name}'")) && msg.contains("#!define"),
                "the refusal must say why: {v}"
            );
        }
    }
    // a quoted name is a string: no define reaches it
    let (prepared, renamed) = ask(4, 11);
    assert_eq!(prepared["result"]["placeholder"], "R", "{prepared}");
    assert_eq!(
        edits_of(&renamed, &uri),
        vec![
            (4, 11, 12, "NEWNAME".to_string()),
            (8, 7, 8, "NEWNAME".to_string()),
        ],
        "{renamed}"
    );
    // nor is a route given a name that a define replaces
    let onto = request(
        &mut stdin,
        &rx,
        90,
        "textDocument/rename",
        serde_json::json!({"textDocument":{"uri":uri},"position":{"line":6,"character":8},"newName":"D"}),
    );
    let msg = onto["error"]["message"].as_str().unwrap_or("");
    assert!(
        msg.contains("'D'") && msg.contains("#!define"),
        "the refusal must say why: {onto}"
    );
}

#[test]
fn renaming_a_route_rewrites_the_strings_that_name_it() {
    let text = "loadmodule \"ims_registrar_scscf.so\"\nrequest_route {\n    async_route(\"RESUME\", \"4\");\n    t_continue(\"$var(i)\", \"$var(l)\", 'RESUME');\n    jsonrpc_request(\"m\", \"RESUME\", \"RESUME\", \"RESUME\", \"$var(x)\");\n    http_async_query(\"RESUME\", \"RESUME\");\n    save(\"RESUME\", \"location\");\n    xlog(\"RESUME\");\n    async_route(\"RESUME$var(n)\", \"4\");\n    async_route(\"RESUME\" + \"2\", \"4\");\n}\nroute[RESUME] { exit; }\n";
    let new = |l: u64, c: u64| (l, c, c + 6, "NEXT".to_string());
    let rename = |tag: &str, text: &str| {
        let (_base, _child, rx, mut stdin, uri) = boot(tag, serde_json::json!({}), text);
        let v = request(
            &mut stdin,
            &rx,
            40,
            "textDocument/rename",
            serde_json::json!({"textDocument":{"uri":uri},"position":{"line":11,"character":7},"newName":"NEXT"}),
        );
        let refs = request(
            &mut stdin,
            &rx,
            41,
            "textDocument/references",
            serde_json::json!({"textDocument":{"uri":uri},"position":{"line":11,"character":7},
                "context":{"includeDeclaration":true}}),
        );
        (
            edits_of(&v, &uri),
            refs["result"].as_array().map_or(0, Vec::len),
        )
    };
    let want = vec![
        new(2, 17),
        new(3, 38),
        new(4, 36),
        new(4, 46),
        new(5, 32),
        new(6, 10),
        new(11, 6),
    ];
    assert_eq!(rename("rename-strings", text), (want.clone(), want.len()));
    // registrar's `save` takes a location table first, not a route
    let text = text.replace("ims_registrar_scscf", "registrar");
    let without_save: Vec<_> = want.into_iter().filter(|e| e.0 != 6).collect();
    let n = without_save.len();
    assert_eq!(rename("rename-save", &text), (without_save, n));
}

#[test]
fn definition_stays_in_the_namespace_of_the_name() {
    let text = "include_file \"inc.cfg\"\nrequest_route {\n    t_on_failure(\"fwd\");\n    t_on_reply(\"gone\");\n    route(fwd);\n}\nfailure_route[fwd] { exit; }\n";
    let (base, _child, rx, mut stdin, uri) = boot("def-kind", serde_json::json!({}), text);
    let inc = base.join("inc.cfg");
    std::fs::write(&inc, "\nroute[fwd] { exit; }\nroute[gone] { exit; }\n")
        .expect("the test can write its file");
    let mut id = 50;
    let mut target = |line: u32, character: u32| {
        id += 1;
        let v = request(
            &mut stdin,
            &rx,
            id,
            "textDocument/definition",
            serde_json::json!({"textDocument":{"uri":uri},"position":{"line":line,"character":character}}),
        );
        (
            v["result"]["uri"].as_str().unwrap_or("").to_string(),
            v["result"]["range"]["start"]["line"].as_u64(),
        )
    };
    let inc_uri = format!("file://{}", inc.display());
    assert_eq!(target(2, 19), (uri.clone(), Some(6)), "t_on_failure");
    assert_eq!(
        target(6, 15),
        (uri.clone(), Some(6)),
        "the block's own name"
    );
    assert_eq!(target(3, 17), (String::new(), None), "no onreply_route");
    assert_eq!(target(4, 11), (inc_uri, Some(1)), "route()");
}
