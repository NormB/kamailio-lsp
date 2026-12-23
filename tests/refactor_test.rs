//! Extract-route and duplicate-loadmodule removal.
//!
//! Both refuse more than they accept, on purpose. A refactoring that
//! silently changes what a config does is worse than one that declines.

mod common;
use kamailio_lsp::logic::{duplicate_loadmodules, extract_route};

const CFG: &str = "\
loadmodule \"tm.so\"
request_route {
    xlog(\"one\");
    xlog(\"two\");
    exit;
}
route[EXTRACTED] {
    exit;
}
";

#[test]
fn a_selection_becomes_a_new_route_and_a_call_in_its_place() {
    // lines 2..3 are the two xlog calls
    let plan = extract_route(CFG, 2, 3).expect("extractable");
    assert_eq!(
        plan.name, "EXTRACTED_2",
        "the obvious name is taken, so the next free one is used"
    );
    assert_eq!(plan.start_line, 2);
    assert_eq!(plan.end_line, 3);
    assert_eq!(
        plan.call_line, "    route(EXTRACTED_2);",
        "the call keeps the indentation of what it replaces"
    );
    assert!(
        plan.block.starts_with("route[EXTRACTED_2] {"),
        "{:?}",
        plan.block
    );
    assert!(plan.block.contains("xlog(\"one\");"));
    assert!(plan.block.contains("xlog(\"two\");"));
    // the new block goes after the enclosing one, never inside it
    assert_eq!(plan.insert_line, 6);
}

#[test]
fn a_selection_outside_any_route_block_is_not_extractable() {
    assert!(extract_route(CFG, 0, 0).is_none(), "loadmodule line");
}

#[test]
fn a_selection_covering_the_blocks_own_braces_is_refused() {
    // line 1 opens the block, line 5 closes it
    assert!(extract_route(CFG, 1, 3).is_none(), "includes the opener");
    assert!(extract_route(CFG, 3, 5).is_none(), "includes the closer");
}

#[test]
fn an_unbalanced_selection_is_refused() {
    let text = "request_route {\n    if (1) {\n        exit;\n    }\n}\n";
    // just the `if (1) {` line: taking it alone would strand its brace
    assert!(extract_route(text, 1, 1).is_none());
    // the whole balanced if-block is fine
    assert!(extract_route(text, 1, 3).is_some());
}

/// `return` leaves the route it is written in.  Move it into a new
/// route and it returns to the caller instead — the flow after the
/// extracted call now runs when it did not before.  That is a
/// behaviour change no editor should make silently.
#[test]
fn a_selection_containing_return_is_refused() {
    let text = "request_route {\n    xlog(\"x\");\n    return;\n    exit;\n}\n";
    assert!(extract_route(text, 1, 2).is_none(), "contains return");
    assert!(
        extract_route(text, 1, 1).is_some(),
        "the same selection without return is fine"
    );
    // a `return` inside a string or comment is not a return
    let text = "request_route {\n    xlog(\"return\");\n    # return\n    exit;\n}\n";
    assert!(extract_route(text, 1, 2).is_some(), "decorative returns");
}

#[test]
fn a_blank_selection_is_refused() {
    let text = "request_route {\n\n\n    exit;\n}\n";
    assert!(extract_route(text, 1, 2).is_none());
}

#[test]
fn duplicate_loadmodules_are_found_after_the_first() {
    let text = "loadmodule \"tm.so\"\nloadmodule \"sl.so\"\nloadmodule \"tm.so\"\n\
                # loadmodule \"tm.so\"\nloadmodule \"sl.so\"\nroute { exit; }\n";
    assert_eq!(
        duplicate_loadmodules(text)
            .iter()
            .map(|s| (s.start_line, s.start_col, s.end_line, s.end_col))
            .collect::<Vec<_>>(),
        vec![(2, 0, 3, 0), (4, 0, 5, 0)],
        "the first occurrence stays; a commented one is not a load"
    );
}

#[test]
fn a_document_without_duplicates_reports_none() {
    assert!(duplicate_loadmodules(CFG).is_empty());
}

#[test]
fn adversarial_input_does_not_panic() {
    for s in ["", "route {", "}", "route {\n\n}", "loadmodule"] {
        let _ = extract_route(s, 0, 0);
        let _ = extract_route(s, 0, 99);
        let _ = duplicate_loadmodules(s);
    }
}

/// Lines `from..=to` of `body`, put inside `request_route`, extracted.
/// `from` and `to` count the lines of `body` from 0.
fn extract_in_route(body: &str, from: u32, to: u32) -> Option<kamailio_lsp::logic::ExtractPlan> {
    extract_route(
        &format!("request_route {{\n{body}\n    exit;\n}}\n"),
        from + 1,
        to + 1,
    )
}

#[test]
fn a_return_is_seen_in_a_crlf_file() {
    // enough lines above the selection that a byte lost per line moves
    // the lookup off the keyword and into the string
    let lf = format!(
        "request_route {{\n{}    if (1) {{\n        xlog(\"L_INFO\", \"a long enough line\");\n        return;\n    }}\n    exit;\n}}\n",
        "    xlog(\"x\");\n".repeat(12)
    );
    assert!(extract_route(&lf, 14, 15).is_none(), "LF");
    let crlf = lf.replace('\n', "\r\n");
    assert!(extract_route(&crlf, 14, 15).is_none(), "CRLF");
}

#[test]
fn the_extracted_block_uses_the_documents_line_ending() {
    let crlf = CFG.replace('\n', "\r\n");
    let plan = extract_route(&crlf, 2, 3).expect("extractable");
    assert_eq!(
        plan.block,
        "route[EXTRACTED_2] {\r\n    xlog(\"one\");\r\n    xlog(\"two\");\r\n}\r\n"
    );
    assert_eq!(plan.call_line, "    route(EXTRACTED_2);");
}

#[test]
fn a_jump_out_of_the_selection_is_refused() {
    // action.c 6.1.5:714 absorbs `break` at the route() call, and
    // `case`/`default` stand only in a switch body (cfg.y `case_stms`)
    for (what, body, from, to) in [
        (
            "break of an outer loop",
            "    while ($var(i) < 3) {\n        if ($var(i) == 2) { break; }\n        $var(i) = 3;\n    }",
            1,
            1,
        ),
        (
            "break of an outer switch",
            "    switch ($var(i)) {\n        case 1:\n            xlog(\"a\");\n            break;\n    }",
            2,
            3,
        ),
        (
            "a case label",
            "    switch ($var(i)) {\n        case 1:\n            xlog(\"a\");\n        case 2:\n            xlog(\"b\");\n    }",
            1,
            4,
        ),
        (
            "a default label",
            "    switch ($var(i)) {\n        default:\n            xlog(\"a\");\n    }",
            1,
            2,
        ),
    ] {
        assert!(extract_in_route(body, from, to).is_none(), "{what}");
    }
}

#[test]
fn a_whole_loop_or_switch_keeps_its_own_breaks() {
    for body in [
        "    while ($var(i) < 3) {\n        if ($var(i) == 2) { break; }\n    }",
        "    switch ($var(i)) {\n        case 1:\n            break;\n        default:\n            xlog(\"b\");\n    }",
    ] {
        let last = body.lines().count() as u32 - 1;
        assert!(extract_in_route(body, 0, last).is_some(), "{body}");
    }
}

#[test]
fn part_of_a_statement_is_refused() {
    for (what, body, from, to) in [
        (
            "the body of a braceless if",
            "    if ($var(i) == 1)\n        xlog(\"a\");",
            1,
            1,
        ),
        (
            "the body of a braceless else",
            "    if ($var(i) == 1)\n        xlog(\"a\");\n    else\n        xlog(\"b\");",
            3,
            3,
        ),
        (
            "an else",
            "    if ($var(i) == 1) {\n        xlog(\"a\");\n    }\n    else {\n        xlog(\"b\");\n    }",
            3,
            5,
        ),
        (
            "an if whose else stays behind",
            "    if ($var(i) == 1) {\n        xlog(\"a\");\n    }\n    # c\n    else {\n        xlog(\"b\");\n    }",
            0,
            2,
        ),
        (
            "a statement that goes on",
            "    xlog(\"a\",\n        \"b\");",
            0,
            0,
        ),
        (
            "a start inside a string",
            "    xlog(\"a;\n    b\");\n    xlog(\"c\");",
            1,
            2,
        ),
        (
            "an end inside a comment",
            "    xlog(\"a\"); /* one\n    two */",
            0,
            0,
        ),
        (
            "half a conditional",
            "#!ifdef A\n    xlog(\"a\");\n#!endif",
            0,
            1,
        ),
    ] {
        assert!(extract_in_route(body, from, to).is_none(), "{what}");
    }
    // after a label, and with a whole conditional inside, it is offered
    let label = "    switch ($var(i)) {\n        case 1:\n            xlog(\"a\");\n    }";
    assert!(extract_in_route(label, 2, 2).is_some(), "after a label");
    let cond = "#!ifdef A\n    xlog(\"a\");\n#!endif";
    assert!(extract_in_route(cond, 0, 2).is_some(), "whole conditional");
}
