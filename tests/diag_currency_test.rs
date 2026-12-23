//! Diagnostics currency contract:
//!  - a failed or timed-out check CLEARS previously published
//!    diagnostics instead of leaving them pinned
//!  - every publish carries the document version of the buffer the
//!    mapping used
//!  - a check whose buffer changed mid-flight publishes nothing

mod common;
use common::Server;
use std::process::{Command, Stdio};

/// Stub kamailio: behavior keyed by a mode file next to the cfg; the
/// cfg path is the LAST argument of the -c invocation.
///   error -> one positioned error;  hang -> sleep past the timeout;
///   slow -> take three seconds, inside the timeout
const STUB: &str = r#"#!/bin/sh
cfg=""
for a in "$@"; do cfg="$a"; done
mode=$(cat "$(dirname "$cfg")/mode")
if [ "$mode" = hang ]; then sleep 30; fi
if [ "$mode" = slow ]; then sleep 3; fi
echo " 0(1) CRITICAL: <core> [core/cfg.y:1]: yyerror_at(): parse error in config file $cfg, line 1, column 2-3: planted" >&2
exit 255
"#;

fn setup(tag: &str) -> (common::Scratch, std::path::PathBuf, String) {
    let scratch = common::Scratch::new(&format!("kamlsp-cur-{tag}"));
    let dir = scratch.path().to_path_buf();
    std::fs::create_dir_all(&dir).expect("the test can create its directory");
    let stub = dir.join("stub.sh");
    std::fs::write(&stub, STUB).expect("the test can write its file");
    use std::os::unix::fs::PermissionsExt;
    let mut p = std::fs::metadata(&stub)
        .expect("the stub was just written")
        .permissions();
    p.set_mode(0o755);
    std::fs::set_permissions(&stub, p).expect("the test can make its stub executable");
    let cfg = dir.join("t.cfg");
    std::fs::write(&cfg, "request_route { exit; }\n").expect("the test can write its file");
    let uri = format!("file://{}", cfg.display());
    (scratch, stub, uri)
}

#[test]
fn failed_checks_clear_stale_diagnostics_and_publishes_carry_versions() {
    let (dir, stub, uri) = setup("clear");
    std::fs::write(dir.join("mode"), "error").unwrap();

    let mut child = Server::new(
        Command::new(env!("CARGO_BIN_EXE_kamailio-lsp"))
            .env("KAMAILIO_LSP_BIN", stub.display().to_string())
            .env("KAMAILIO_LSP_CHECK_TIMEOUT_MS", "400")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
        &dir,
    );
    let rx = common::spawn_reader(&mut child);
    let mut stdin = child.stdin.take().unwrap();
    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}),
    );
    common::wait_for(&rx, |v| v["id"] == 1, "init");
    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
    );

    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
        "textDocument":{"uri":uri,"languageId":"kamailio-cfg","version":7,"text":"request_route { exit; }\n"}}}),
    );
    let d = common::wait_for(
        &rx,
        |v| v["method"] == "textDocument/publishDiagnostics",
        "first publish",
    );
    assert_eq!(d["params"]["diagnostics"].as_array().unwrap().len(), 1);
    // the publish must carry the version of the buffer used for mapping
    assert_eq!(d["params"]["version"], 7, "publish must be versioned: {d}");

    // now the checker hangs: the timeout must CLEAR the old diagnostic
    std::fs::write(dir.join("mode"), "hang").unwrap();
    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","method":"textDocument/didSave","params":{
        "textDocument":{"uri":uri}}}),
    );
    let d2 = common::wait_for(
        &rx,
        |v| v["method"] == "textDocument/publishDiagnostics",
        "clearing publish",
    );
    assert_eq!(
        d2["params"]["diagnostics"].as_array().unwrap().len(),
        0,
        "timeout must clear stale diagnostics: {d2}"
    );

    child.kill().ok();
}

#[test]
fn midflight_buffer_change_suppresses_the_stale_result() {
    let (dir, stub, uri) = setup("race");
    std::fs::write(dir.join("mode"), "error").unwrap();

    let mut child = Server::new(
        Command::new(env!("CARGO_BIN_EXE_kamailio-lsp"))
            .env("KAMAILIO_LSP_BIN", stub.display().to_string())
            .env("KAMAILIO_LSP_CHECK_TIMEOUT_MS", "5000")
            // make every check slow enough to race
            .env("KAMAILIO_LSP_TEST_CHECK_DELAY_MS", "700")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
        &dir,
    );
    let rx = common::spawn_reader(&mut child);
    let mut stdin = child.stdin.take().unwrap();
    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}),
    );
    common::wait_for(&rx, |v| v["id"] == 1, "init");
    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
    );

    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
        "textDocument":{"uri":uri,"languageId":"kamailio-cfg","version":1,"text":"request_route { exit; }\n"}}}),
    );
    // edit while the check sleeps: its result must be suppressed
    std::thread::sleep(std::time::Duration::from_millis(150));
    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
        "textDocument":{"uri":uri,"version":2},
        "contentChanges":[{"text":"# changed\nrequest_route { exit; }\n"}]}}),
    );

    // drain: give the delayed check time to finish, then fence with a request
    std::thread::sleep(std::time::Duration::from_millis(1500));
    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","id":9,"method":"textDocument/hover","params":{
        "textDocument":{"uri":uri},"position":{"line":0,"character":1}}}),
    );
    let mut saw_v1_publish = false;
    loop {
        let v = common::wait_for(&rx, |_| true, "fence");
        if v["method"] == "textDocument/publishDiagnostics" && v["params"]["version"] == 1 {
            saw_v1_publish = true;
        }
        if v["id"] == 9 {
            break;
        }
    }
    assert!(
        !saw_v1_publish,
        "a check raced by an edit must not publish for the old version"
    );

    child.kill().ok();
}

#[test]
fn output_flood_is_capped_and_clears_diagnostics() {
    let scratch = common::Scratch::new("kamlsp-flood");
    let dir = scratch.path().to_path_buf();
    std::fs::create_dir_all(&dir).unwrap();
    let stub = dir.join("flood.sh");
    // ~8 MiB of noise, then a "valid" error line that must never be seen
    std::fs::write(
        &stub,
        "#!/bin/sh\ncfg=\"\"\nfor a in \"$@\"; do cfg=\"$a\"; done\nhead -c 8388608 /dev/zero | tr '\\0' 'A' >&2\necho \" 0(1) CRITICAL: <core> [core/cfg.y:1]: yyerror_at(): parse error in config file $cfg, line 1, column 1-2: after flood\" >&2\nexit 255\n",
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    let mut p = std::fs::metadata(&stub).unwrap().permissions();
    p.set_mode(0o755);
    std::fs::set_permissions(&stub, p).unwrap();
    let cfg = dir.join("t.cfg");
    std::fs::write(&cfg, "request_route { exit; }\n").unwrap();
    let uri = format!("file://{}", cfg.display());

    let mut child = Server::new(
        Command::new(env!("CARGO_BIN_EXE_kamailio-lsp"))
            .env("KAMAILIO_LSP_BIN", stub.display().to_string())
            .env("KAMAILIO_LSP_OUTPUT_CAP_BYTES", "65536")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
        &dir,
    );
    let rx = common::spawn_reader(&mut child);
    let mut stdin = child.stdin.take().unwrap();
    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}),
    );
    common::wait_for(&rx, |v| v["id"] == 1, "init");
    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
    );
    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
        "textDocument":{"uri":uri,"languageId":"kamailio-cfg","version":1,"text":"request_route { exit; }\n"}}}),
    );

    // the flood must be reported via logMessage and the publish must be EMPTY
    let log = common::wait_for(
        &rx,
        |v| {
            v["method"] == "window/logMessage"
                && v["params"]["message"]
                    .as_str()
                    .unwrap_or("")
                    .contains("output cap")
        },
        "cap logMessage",
    );
    assert!(
        log["params"]["message"]
            .as_str()
            .unwrap()
            .contains("output cap")
    );
    let d = common::wait_for(
        &rx,
        |v| v["method"] == "textDocument/publishDiagnostics",
        "publish",
    );
    assert_eq!(
        d["params"]["diagnostics"].as_array().unwrap().len(),
        0,
        "capped run must clear, not publish flood-derived results: {d}"
    );
    child.kill().ok();
}

/// A check runs a subprocess and can take seconds; opening a document
/// must not hold up the requests that come after it.  The transport
/// runs at most four messages at once, so a `didOpen` that waited for
/// its check would occupy a slot for the check's whole run, and five
/// files opened together would leave a request queued behind them.
#[test]
fn requests_are_answered_while_checks_run() {
    let (dir, stub, _) = setup("busy");
    std::fs::write(dir.join("mode"), "slow").unwrap();
    let mut child = Server::new(
        Command::new(env!("CARGO_BIN_EXE_kamailio-lsp"))
            .env("KAMAILIO_LSP_BIN", stub.display().to_string())
            .env("KAMAILIO_LSP_CHECK_TIMEOUT_MS", "20000")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
        &dir,
    );
    let rx = common::spawn_reader(&mut child);
    let mut stdin = child.stdin.take().unwrap();
    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}),
    );
    common::wait_for(&rx, |v| v["id"] == 1, "init");
    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
    );
    let mut uris = Vec::new();
    for i in 0..5 {
        let cfg = dir.join(format!("f{i}.cfg"));
        let text = "route[R] {\n    exit;\n}\n";
        std::fs::write(&cfg, text).unwrap();
        let uri = format!("file://{}", cfg.display());
        common::write_msg(
            &mut stdin,
            &serde_json::json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
                "textDocument":{"uri":uri,"languageId":"kamailio-cfg","version":1,"text":text}}}),
        );
        uris.push(uri);
    }
    let t = std::time::Instant::now();
    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","id":2,"method":"textDocument/documentSymbol",
            "params":{"textDocument":{"uri":uris[0]}}}),
    );
    let r = common::wait_for(&rx, |v| v["id"] == 2, "documentSymbol");
    let took = t.elapsed();
    assert!(r["result"].is_array(), "{r}");
    assert!(
        took < std::time::Duration::from_millis(1500),
        "documentSymbol waited {took:?} behind the checks"
    );
    child.kill().ok();
}

/// The checker's diagnostic belongs to a line, so an edit above it
/// moves it, and an edit of its own line drops it until the next check.
#[test]
fn a_checker_diagnostic_moves_with_its_line() {
    let (dir, stub, uri) = setup("shift");
    std::fs::write(dir.join("mode"), "error").expect("the test can write its file");
    let mut child = Server::new(
        Command::new(env!("CARGO_BIN_EXE_kamailio-lsp"))
            .env("KAMAILIO_LSP_BIN", stub.display().to_string())
            .env("KAMAILIO_LSP_ANALYZER_DEBOUNCE_MS", "10")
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
    common::wait_for(&rx, |v| v["id"] == 1, "init");
    common::write_msg(
        &mut stdin,
        &serde_json::json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
        "textDocument":{"uri":uri,"languageId":"kamailio-cfg","version":1,"text":"request_route { exit; }\n# end\n"}}}),
    );
    let lines_at = |version: i64| -> Vec<u64> {
        let d = common::wait_for(
            &rx,
            |v| {
                v["method"] == "textDocument/publishDiagnostics"
                    && v["params"]["version"] == version
            },
            "publish",
        );
        d["params"]["diagnostics"]
            .as_array()
            .expect("the field is a JSON array")
            .iter()
            .map(|d| {
                d["range"]["start"]["line"]
                    .as_u64()
                    .expect("an LSP position field is a number")
            })
            .collect()
    };
    // the stub reports line 1 of the file, 0 here
    assert_eq!(lines_at(1), vec![0]);
    for (version, text, want) in [
        // three lines above it
        (2, "#\n#\n#\nrequest_route { exit; }\n# end\n", vec![3]),
        // one of them gone
        (3, "#\n#\nrequest_route { exit; }\n# end\n", vec![2]),
        // an edit below it
        (4, "#\n#\nrequest_route { exit; }\n# END\n", vec![2]),
        // its own line edited
        (5, "#\n#\nrequest_route { drop; }\n# END\n", vec![]),
        // nothing brings it back but a new check
        (6, "#\n#\nrequest_route { exit; }\n# END\n", vec![]),
    ] {
        common::write_msg(
            &mut stdin,
            &serde_json::json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
            "textDocument":{"uri":uri,"version":version},
            "contentChanges":[{"text":text}]}}),
        );
        assert_eq!(lines_at(version), want, "version {version}");
    }
}
