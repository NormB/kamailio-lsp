//! Refactorings over real LSP stdio, and the proof that the edits are
//! applicable: each one is applied to the buffer here and the result
//! checked, because a `WorkspaceEdit` that looks right in JSON and
//! corrupts the file is the failure that matters.

mod common;
use common::Server;
use std::process::{Command, Stdio};

fn boot(
    tag: &str,
    text: &str,
) -> (
    common::Scratch,
    Server,
    std::sync::mpsc::Receiver<serde_json::Value>,
    std::process::ChildStdin,
    String,
) {
    let scratch = common::Scratch::new(&format!("kamlsp-rf-{tag}"));
    let dir = scratch.path().to_path_buf();
    std::fs::create_dir_all(&dir).expect("the test can create its directory");
    let cfg = dir.join("t.cfg");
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
        &dir,
    );
    let rx = common::spawn_reader(&mut child);
    let mut stdin = child
        .stdin
        .take()
        .expect("the server was spawned with a piped stdin");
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
    (scratch, child, rx, stdin, uri)
}

fn actions(
    stdin: &mut std::process::ChildStdin,
    rx: &std::sync::mpsc::Receiver<serde_json::Value>,
    uri: &str,
    id: i64,
    from: u32,
    to: u32,
) -> Vec<serde_json::Value> {
    common::write_msg(
        stdin,
        &serde_json::json!({"jsonrpc":"2.0","id":id,"method":"textDocument/codeAction","params":{
            "textDocument":{"uri":uri},
            "range":{"start":{"line":from,"character":0},"end":{"line":to,"character":0}},
            "context":{"diagnostics":[]}}}),
    );
    common::wait_for(rx, |v| v["id"] == id, "codeAction")["result"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

/// Apply a `WorkspaceEdit` to `text` as a client does: every range is
/// read against the original text, and a position past the end is the
/// end.  The texts here are ASCII, so a column is a byte.
fn apply(text: &str, action: &serde_json::Value, uri: &str) -> String {
    let starts: Vec<usize> = std::iter::once(0)
        .chain(text.match_indices('\n').map(|(i, _)| i + 1))
        .collect();
    let offset = |p: &serde_json::Value| {
        let at = |k: &str| p[k].as_u64().expect("an LSP position field is a number") as usize;
        starts
            .get(at("line"))
            .map_or(text.len(), |s| (s + at("character")).min(text.len()))
    };
    let mut edits: Vec<(usize, usize, &str)> = action["edit"]["changes"][uri]
        .as_array()
        .expect("edits")
        .iter()
        .map(|e| {
            (
                offset(&e["range"]["start"]),
                offset(&e["range"]["end"]),
                e["newText"]
                    .as_str()
                    .expect("a text edit carries its new text"),
            )
        })
        .collect();
    edits.sort();
    let mut out = String::new();
    let mut from = 0;
    for (start, end, new) in edits {
        assert!(start >= from, "edits of one document must not overlap");
        out.push_str(&text[from..start]);
        out.push_str(new);
        from = end;
    }
    out + &text[from..]
}

#[test]
fn extracting_a_selection_produces_an_applicable_edit() {
    let src = "loadmodule \"sl.so\"\nrequest_route {\n    xlog(\"one\");\n    xlog(\"two\");\n    exit;\n}\n";
    let (_scratch, mut child, rx, mut stdin, uri) = boot("extract", src);
    let acts = actions(&mut stdin, &rx, &uri, 2, 2, 4);
    let extract = acts
        .iter()
        .find(|a| a["kind"] == "refactor.extract")
        .expect("an extract action");
    assert_eq!(extract["title"], "Extract into route[EXTRACTED]");

    let out = apply(src, extract, &uri);
    assert_eq!(
        out,
        "loadmodule \"sl.so\"\nrequest_route {\n    route(EXTRACTED);\n    exit;\n}\n\
         route[EXTRACTED] {\n    xlog(\"one\");\n    xlog(\"two\");\n}\n",
        "applied result:\n{out}"
    );
    let _ = child.kill();
}

#[test]
fn a_selection_that_would_change_behaviour_offers_no_extraction() {
    let src = "request_route {\n    xlog(\"x\");\n    return;\n}\n";
    let (_scratch, mut child, rx, mut stdin, uri) = boot("return", src);
    let acts = actions(&mut stdin, &rx, &uri, 2, 1, 3);
    assert!(
        !acts.iter().any(|a| a["kind"] == "refactor.extract"),
        "a selection containing `return` must not be extractable: {acts:?}"
    );
    let _ = child.kill();
}

#[test]
fn duplicate_loadmodules_can_be_removed_and_the_result_is_clean() {
    let src = "loadmodule \"sl.so\"\nloadmodule \"tm.so\"\nloadmodule \"sl.so\"\nrequest_route {\n    exit;\n}\n";
    let (_scratch, mut child, rx, mut stdin, uri) = boot("dupes", src);
    let acts = actions(&mut stdin, &rx, &uri, 2, 0, 0);
    let organize = acts
        .iter()
        .find(|a| a["kind"] == "source.organizeImports")
        .expect("an organize action");
    assert_eq!(organize["title"], "Remove 1 duplicate loadmodule");

    let out = apply(src, organize, &uri);
    assert_eq!(
        out, "loadmodule \"sl.so\"\nloadmodule \"tm.so\"\nrequest_route {\n    exit;\n}\n",
        "applied result:\n{out}"
    );
    // the surviving order is the original order: nothing was sorted
    assert!(
        out.find("sl.so").unwrap() < out.find("tm.so").unwrap(),
        "load order must not change"
    );
    let _ = child.kill();
}

#[test]
fn a_document_without_duplicates_offers_no_removal() {
    let src = "loadmodule \"sl.so\"\nrequest_route {\n    exit;\n}\n";
    let (_scratch, mut child, rx, mut stdin, uri) = boot("nodupes", src);
    let acts = actions(&mut stdin, &rx, &uri, 2, 0, 0);
    assert!(
        !acts.iter().any(|a| a["kind"] == "source.organizeImports"),
        "{acts:?}"
    );
    let _ = child.kill();
}

/// The text after the duplicate-loadmodule action, or `None` when the
/// server offers none.
fn deduplicated(tag: &str, src: &str) -> Option<String> {
    let (_scratch, _child, rx, mut stdin, uri) = boot(tag, src);
    actions(&mut stdin, &rx, &uri, 2, 0, 0)
        .iter()
        .find(|a| a["kind"] == "source.organizeImports")
        .map(|a| apply(src, a, &uri))
}

#[test]
fn a_load_is_a_duplicate_only_where_the_first_is_read_too() {
    let tail = "request_route {\n    exit;\n}\n";
    // the other branch, another symbol, the opposite test, and an
    // earlier load that only some runs read
    for (i, head) in [
        "#!ifdef X\nloadmodule \"sl.so\"\n#!else\nloadmodule \"sl.so\"\n#!endif\n",
        "#!ifdef X\nloadmodule \"sl.so\"\n#!endif\n#!ifdef Y\nloadmodule \"sl.so\"\n#!endif\n",
        "#!ifdef X\nloadmodule \"sl.so\"\n#!endif\n#!ifndef X\nloadmodule \"sl.so\"\n#!endif\n",
        "#!ifdef X\nloadmodule \"sl.so\"\n#!endif\nloadmodule \"sl.so\"\n",
        "#!ifdef X\nloadmodule \"sl.so\"\n#!endif\n#!define X\n#!ifdef X\nloadmodule \"sl.so\"\n#!endif\n",
    ]
    .iter()
    .enumerate()
    {
        assert_eq!(
            deduplicated(&format!("cond{i}"), &format!("{head}{tail}")),
            None,
            "{head}"
        );
    }
    // read whenever the first is: a duplicate
    for (i, (head, want)) in [
        (
            "loadmodule \"sl.so\"\n#!ifdef X\nloadmodule \"sl.so\"\n#!endif\n",
            "loadmodule \"sl.so\"\n#!ifdef X\n#!endif\n",
        ),
        (
            "#!ifdef X\nloadmodule \"sl.so\"\n#!endif\n#!ifdef X\nloadmodule \"sl.so\"\n#!endif\n",
            "#!ifdef X\nloadmodule \"sl.so\"\n#!endif\n#!ifdef X\n#!endif\n",
        ),
    ]
    .iter()
    .enumerate()
    {
        assert_eq!(
            deduplicated(&format!("dup{i}"), &format!("{head}{tail}")),
            Some(format!("{want}{tail}")),
            "{head}"
        );
    }
}

#[test]
fn removing_a_duplicate_leaves_the_rest_of_its_line() {
    let tail = "\nrequest_route {\n    exit;\n}\n";
    for (i, (head, want)) in [
        (
            "loadmodule \"sl.so\"; loadmodule \"tm.so\"; loadmodule \"sl.so\"",
            "loadmodule \"sl.so\"; loadmodule \"tm.so\";",
        ),
        (
            "loadmodule \"sl.so\"\nloadmodule \"sl.so\"; loadmodule \"tm.so\"",
            "loadmodule \"sl.so\"\n loadmodule \"tm.so\"",
        ),
        (
            "loadmodule \"sl.so\"\nloadmodule \"sl.so\" # why",
            "loadmodule \"sl.so\"\n # why",
        ),
        (
            "loadmodule \"sl.so\"\nloadmodule(\n  \"sl.so\"\n);\ndebug=2",
            "loadmodule \"sl.so\"\ndebug=2",
        ),
    ]
    .iter()
    .enumerate()
    {
        assert_eq!(
            deduplicated(&format!("line{i}"), &format!("{head}{tail}")),
            Some(format!("{want}{tail}")),
            "{head}"
        );
    }
}

/// Upstream's websocket example loads `xhttp.so` under WITH_JSONRPC,
/// which it does not define, and again under WITH_WEBSOCKET, which it
/// does.  Neither load may go.
#[test]
fn upstreams_websocket_example_keeps_its_loads() {
    let tree = common::required_env("KAMAILIO_LSP_TEST_TREE");
    let src = std::fs::read_to_string(
        std::path::Path::new(&tree).join("misc/examples/webrtc/kamailio-default-websocket.cfg"),
    )
    .expect("the pinned tree ships the example");
    assert_eq!(src.matches("loadmodule \"xhttp.so\"").count(), 2);
    assert_eq!(deduplicated("websocket", &src), None);
}

#[test]
fn an_extraction_keeps_a_crlf_document_crlf() {
    let src = "request_route {\r\n    xlog(\"one\");\r\n    xlog(\"two\");\r\n    exit;\r\n}\r\n";
    let (_scratch, _child, rx, mut stdin, uri) = boot("crlf", src);
    let acts = actions(&mut stdin, &rx, &uri, 2, 1, 3);
    let extract = acts
        .iter()
        .find(|a| a["kind"] == "refactor.extract")
        .expect("an extract action");
    assert_eq!(
        apply(src, extract, &uri),
        "request_route {\r\n    route(EXTRACTED);\r\n    exit;\r\n}\r\nroute[EXTRACTED] {\r\n    xlog(\"one\");\r\n    xlog(\"two\");\r\n}\r\n"
    );
}

/// Clicking a line number selects from its first column to the first
/// column of the next line.
#[test]
fn one_whole_line_can_be_extracted_and_a_cursor_cannot() {
    let src = "loadmodule \"sl.so\"\nrequest_route {\n    xlog(\"one\");\n    exit;\n}\n";
    let (_scratch, mut child, rx, mut stdin, uri) = boot("extract-line", src);
    let mut offered = |id, from, to| {
        actions(&mut stdin, &rx, &uri, id, from, to)
            .into_iter()
            .find(|a| a["kind"] == "refactor.extract")
    };
    let extract = offered(2, 2, 3).expect("an extract action for one line");
    assert_eq!(
        apply(src, &extract, &uri),
        "loadmodule \"sl.so\"\nrequest_route {\n    route(EXTRACTED);\n    exit;\n}\n\
         route[EXTRACTED] {\n    xlog(\"one\");\n}\n",
        "only the selected line moves"
    );
    assert!(offered(3, 2, 2).is_none(), "a cursor selects nothing");
    let _ = child.kill();
}
