//! Formatter contract.
//!
//! The formatter is deliberately line-preserving: it rewrites the
//! leading and trailing whitespace of a line and nothing else.  It
//! never joins, splits or reorders lines, and it never touches a byte
//! inside a string literal or a comment.  That restraint is what makes
//! the safety proof cheap — a config that reformatted into a
//! different parse would be worse than no formatter at all.

mod common;

use kamailio_lsp::format::{Options, format, format_lines};

fn tabs() -> Options {
    Options {
        insert_spaces: false,
        tab_size: 4,
    }
}
fn spaces(n: u32) -> Options {
    Options {
        insert_spaces: true,
        tab_size: n,
    }
}

/// Every line, stripped of leading and trailing whitespace.  Two
/// documents agreeing on this agree on everything the parser can see
/// except indentation — the formatter must never change it.
fn skeleton(text: &str) -> Vec<String> {
    text.lines().map(|l| l.trim().to_string()).collect()
}

#[test]
fn indents_route_bodies_by_brace_depth() {
    let src = "route {\nxlog(\"hi\");\nif (1) {\nexit;\n}\n}\n";
    assert_eq!(
        format(src, &tabs()),
        "route {\n\txlog(\"hi\");\n\tif (1) {\n\t\texit;\n\t}\n}\n"
    );
}

#[test]
fn honours_the_clients_indent_settings() {
    let src = "route {\nexit;\n}\n";
    assert_eq!(format(src, &spaces(2)), "route {\n  exit;\n}\n");
    assert_eq!(format(src, &spaces(4)), "route {\n    exit;\n}\n");
    assert_eq!(format(src, &tabs()), "route {\n\texit;\n}\n");
}

#[test]
fn a_closing_brace_dedents_itself() {
    let src = "route {\nif (1) {\nexit;\n}\n}\n";
    let out = format(src, &spaces(2));
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines[3], "  }", "inner close dedents to its opener");
    assert_eq!(lines[4], "}", "outer close returns to column 0");
}

#[test]
fn strips_trailing_whitespace() {
    let src = "route {   \n\texit;\t\n}  \n";
    let out = format(src, &tabs());
    assert!(
        out.lines().all(|l| l == l.trim_end()),
        "trailing whitespace survived: {out:?}"
    );
}

#[test]
fn braces_inside_strings_and_comments_do_not_move_the_depth() {
    // a `{` that is not code must not indent everything after it
    let src = "route {\nxlog(\"a { b\");\n# a } here\nexit;\n}\n";
    let out = format(src, &spaces(2));
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines[1], "  xlog(\"a { b\");");
    assert_eq!(lines[2], "  # a } here");
    assert_eq!(lines[3], "  exit;", "depth survived the decorative braces");
    assert_eq!(lines[4], "}");
}

#[test]
fn string_interiors_are_never_reindented() {
    // a literal newline inside a string: the second line belongs to
    // the string's value, so its leading whitespace is data
    let src = "route {\nxlog(\"first\n    second\");\nexit;\n}\n";
    let out = format(src, &tabs());
    assert!(
        out.contains("\n    second\");"),
        "string interior was reindented: {out:?}"
    );
}

#[test]
fn block_comment_interiors_keep_their_own_alignment() {
    let src = "route {\n/* aligned\n   like this\n   and this */\nexit;\n}\n";
    let out = format(src, &spaces(2));
    assert!(
        out.contains("\n   like this\n   and this */"),
        "comment body was reindented: {out:?}"
    );
}

#[test]
fn is_idempotent() {
    let src = "route {\n   xlog(\"x\");\n\t\tif (1) {\nexit;\n   }\n}\n";
    for opts in [tabs(), spaces(2), spaces(8)] {
        let once = format(src, &opts);
        let twice = format(&once, &opts);
        assert_eq!(once, twice, "second pass changed the document");
    }
}

/// The cfg fuzz target's minimized input (ClusterFuzzLite, 2026-11-03):
/// a string opened between two `#!endif` lines that end in a form feed.
#[test]
fn a_string_between_form_feed_endifs_formats_stably() {
    let src = "#!ifdef \n#!endif\x0c\nea\"\n#!endif\x0c\n\"h\n ";
    for opts in [tabs(), spaces(2)] {
        let once = format(src, &opts);
        let twice = format(&once, &opts);
        assert_eq!(once, twice, "second pass changed the document");
    }
}

/// cfg.lex reads `#!endif` as a directive only when nothing but
/// `EAT_ABLE` (space, tab, backspace, CR) follows it, so `#!endif` and a
/// form feed is a comment. Removing the form feed would make it a
/// directive and close a conditional the file never closed.
#[test]
fn a_form_feed_after_a_directive_keyword_is_kept() {
    for src in ["#!endif\x0c\n", "#!else\x0c\n", "  #!endif\x0c\n"] {
        let out = format(src, &tabs());
        assert!(
            out.contains("\x0c"),
            "the form feed was removed from {src:?}: {out:?}"
        );
    }
}

/// The formatter moves only what cfg.lex skips between tokens; a form
/// feed or a no-break space is a character to it, not layout.
#[test]
fn only_characters_the_lexer_skips_are_trimmed() {
    assert_eq!(
        format("route {\n x;\x0c\n}\n", &tabs()),
        "route {\n\tx;\x0c\n}\n"
    );
    assert_eq!(
        format("route {\n\u{a0}x;\n}\n", &tabs()),
        "route {\n\t\u{a0}x;\n}\n"
    );
    assert_eq!(
        format("route {\n \x08x; \t\x08\r\n}\n", &tabs()),
        "route {\n\tx;\r\n}\n"
    );
}

/// The indenter reads a form feed as cfg.lex does, as a character: a
/// line that starts with one does not start with its `}`, and a line
/// that ends with one did not end with its `;`.
#[test]
fn a_form_feed_is_content_to_the_indenter() {
    assert_eq!(
        format("route {\n\x0c}\n}\n", &tabs()),
        "route {\n\t\x0c}\n}\n",
        "a `}}` after a form feed is not a closer at the head of the line"
    );
    assert_eq!(
        format("route {\n\tx;\x0c\n   y;\n}\n", &tabs()),
        "route {\n\tx;\x0c\n   y;\n}\n",
        "a line ending in a form feed did not end its statement"
    );
}

#[test]
fn changes_nothing_but_leading_and_trailing_whitespace() {
    let src = "# comment\nloadmodule \"tm.so\"\nmodparam(\"tm\", \"fr_timeout\", 3)\n\
               route {\n  if ($rU == \"x\") {\n t_relay();\n}\n}\n";
    for opts in [tabs(), spaces(2)] {
        let out = format(src, &opts);
        assert_eq!(
            skeleton(&out),
            skeleton(src),
            "the formatter altered document content, not just indentation"
        );
    }
}

#[test]
fn blank_lines_survive_as_empty_lines() {
    let src = "route {\n\n\texit;\n\n}\n";
    let out = format(src, &tabs());
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines[1], "", "a blank line stays blank, never indented");
    assert_eq!(lines[3], "");
    assert_eq!(out.lines().count(), src.lines().count(), "line count moved");
}

#[test]
fn unbalanced_braces_never_produce_negative_indent() {
    let src = "}\n}\nroute {\nexit;\n";
    let out = format(src, &spaces(2));
    assert_eq!(out.lines().next().unwrap(), "}");
    assert!(!out.contains("  }"), "depth went negative: {out:?}");
}

#[test]
fn adversarial_input_does_not_panic() {
    for s in [
        "",
        "\n",
        "{",
        "}",
        "\"unterminated",
        "/* unterminated",
        "route {\n\u{1F600} = 1;\n}\n",
        "#",
        "\t\t\t",
    ] {
        let _ = format(s, &tabs());
        let _ = format(s, &spaces(2));
    }
}

#[test]
fn only_changed_lines_are_edited() {
    // an already-correct line must not be rewritten: a whole-document
    // replace would collapse the client's folding and cursor state
    let src = "route {\n\texit;\n}\n";
    assert!(
        format_lines(src, &tabs()).is_empty(),
        "a correctly formatted document produced edits"
    );

    let src = "route {\nexit;\n}\n";
    let edits = format_lines(src, &tabs());
    assert_eq!(edits.len(), 1, "only the misindented line needs an edit");
    assert_eq!(edits[0].line, 1);
    assert_eq!(edits[0].text, "\texit;");
}

/// The safety proof, in the form the formatter can carry on every
/// run: reformatting must not move a single thing the analyzer can
/// see.  If indentation changed what counts as a route, a load or a
/// modparam, the formatter has rewritten the config's meaning.
#[test]
fn reformatting_preserves_everything_the_analyzer_sees() {
    use kamailio_lsp::analyze;
    let src = "# a config with messy indentation\n\
        loadmodule \"tm.so\"\n\
           loadmodule \"sl.so\"\n\
        modparam(\"tm\", \"fr_timeout\", 3)\n\
        \t\tmodparam(\"tm\", \"fr_timeout\", 3)\n\
        route {\n\
        xlog(\"a { brace } in a string\");\n\
        # a } comment brace\n\
        /* block { with\n\
           braces } inside */\n\
        if ($rU == \"x\") {\n\
        route(RELAY);\n\
        } else {\n\
        route(\"OTHER\");\n\
        }\n\
        }\n\
        route[RELAY] {\n\
        t_relay();\n\
        }\n\
        failure_route[RELAY] {\n\
        exit;\n\
        }\n";

    let before = (
        analyze::route_blocks(src),
        analyze::route_refs(src),
        analyze::loaded_modules(src),
        analyze::modparam_calls(src),
    );
    for opts in [tabs(), spaces(2), spaces(8)] {
        let out = format(src, &opts);
        let after = (
            analyze::route_blocks(&out),
            analyze::route_refs(&out),
            analyze::loaded_modules(&out),
            analyze::modparam_calls(&out),
        );
        assert_eq!(
            before.0.len(),
            after.0.len(),
            "route block count changed: {out}"
        );
        assert_eq!(
            before.0.iter().map(|b| &b.name).collect::<Vec<_>>(),
            after.0.iter().map(|b| &b.name).collect::<Vec<_>>(),
            "route block names changed"
        );
        assert_eq!(
            before.1.iter().map(|r| &r.name).collect::<Vec<_>>(),
            after.1.iter().map(|r| &r.name).collect::<Vec<_>>(),
            "route references changed"
        );
        assert_eq!(
            before.2.iter().map(|m| &m.name).collect::<Vec<_>>(),
            after.2.iter().map(|m| &m.name).collect::<Vec<_>>(),
            "loaded modules changed"
        );
        assert_eq!(before.3.len(), after.3.len(), "modparam call count changed");
    }
}

#[test]
fn range_formatting_touches_only_the_requested_lines() {
    use kamailio_lsp::format::format_range;
    let src = "route {\nexit;\n}\nroute[A] {\nexit;\n}\n";
    let edits = format_range(src, &tabs(), 3, 5);
    assert!(
        edits.iter().all(|e| (3..=5).contains(&e.line)),
        "edits escaped the range: {edits:?}"
    );
    assert!(
        edits.iter().any(|e| e.line == 4),
        "the misindented line in range was not edited"
    );
}

#[test]
fn preprocessor_directives_keep_their_own_column() {
    // `#!` and `!!` are read line-wise by the preprocessor, ahead of
    // the parser: the formatter must not move them
    let src = "#!KAMAILIO\nrequest_route {\n#!ifdef WITH_TLS\nexit;\n#!endif\n}\n";
    let out = format(src, &spaces(2));
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines[0], "#!KAMAILIO");
    assert_eq!(lines[2], "#!ifdef WITH_TLS", "directive was indented");
    assert_eq!(lines[3], "  exit;", "code inside the block still indents");
    assert_eq!(lines[4], "#!endif");
}

#[test]
fn backslash_continued_directives_are_left_whole() {
    // a continued `#!define` carries its own layout across lines
    let src = "#!define LONG one \\\n    two \\\n    three\nrequest_route {\nexit;\n}\n";
    let out = format(src, &spaces(2));
    assert!(
        out.contains("#!define LONG one \\\n    two \\\n    three"),
        "a directive continuation was reindented: {out:?}"
    );
    assert!(out.contains("\n  exit;"), "code after it still indents");
}

#[test]
fn double_slash_comments_do_not_move_the_depth() {
    let src = "request_route {\n// a } comment\nexit;\n}\n";
    let out = format(src, &spaces(2));
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines[1], "  // a } comment");
    assert_eq!(lines[2], "  exit;", "the // brace changed the depth");
}

/// Brace depth is not the whole story about indentation, which real
/// configs demonstrate immediately: a call whose arguments span lines,
/// a condition broken across lines, and the body of a braceless `if`
/// are all positioned by the author to show what they belong to, and
/// none of it shows up in the brace count.
#[test]
fn a_line_continuing_the_previous_statement_keeps_its_own_indent() {
    // arguments spanning lines: the hanging indent is the author's
    let src = "request_route {\nnats_publish(\"topic\",\n        \"payload\");\nexit;\n}\n";
    let out = format(src, &spaces(4));
    assert!(
        out.contains("\n        \"payload\");"),
        "a hanging argument indent was flattened: {out:?}"
    );
    // and the statement after it is back under brace depth
    assert!(out.contains("\n    exit;"), "{out:?}");
}

#[test]
fn a_condition_broken_across_lines_keeps_its_own_indent() {
    let src = "request_route {\nif ($rU == \"a\"\n        || $rU == \"b\") {\nexit;\n}\n}\n";
    let out = format(src, &spaces(4));
    assert!(
        out.contains("\n        || $rU == \"b\") {"),
        "a continued condition was flattened: {out:?}"
    );
    // the body still indents from the brace that opened
    assert!(out.contains("\n        exit;"), "{out:?}");
}

/// The one that matters most: dedenting a braceless `if` body makes it
/// READ as though it runs unconditionally.  The parse would not change
/// — which is exactly why a formatter must not do it.
#[test]
fn a_braceless_if_body_is_not_dedented_into_a_lie() {
    let src = "request_route {\nif (!($rU =~ \"x\"))\n        return;\nexit;\n}\n";
    let out = format(src, &spaces(4));
    assert!(
        out.contains("\n        return;"),
        "the braceless if body was dedented, so it now reads as unconditional: {out:?}"
    );
}

#[test]
fn blank_and_comment_lines_do_not_end_a_statement() {
    // a comment between a call and its continuation must not make the
    // continuation look like a fresh statement
    let src = "request_route {\nf(\"a\",\n# why\n        \"b\");\nexit;\n}\n";
    let out = format(src, &spaces(4));
    assert!(out.contains("\n        \"b\");"), "{out:?}");
}

#[test]
fn a_statement_ending_line_still_reindents_the_next() {
    // each terminator, in a fixture where it makes sense
    let cases = [
        // after `;`
        ("request_route {\nx;\nexit;\n}\n", 2, "    exit;"),
        // after `{`
        (
            "request_route {\nif (1) {\nexit;\n}\n}\n",
            2,
            "        exit;",
        ),
        // after `}`
        ("request_route {\nif (1) {\n}\nexit;\n}\n", 3, "    exit;"),
    ];
    for (src, line, want) in cases {
        let out = format(src, &spaces(4));
        assert_eq!(
            out.lines().nth(line).unwrap(),
            want,
            "a line after a statement terminator must be re-indented: {out:?}"
        );
    }
}

/// A CRLF document's carriage returns belong to the line endings, and
/// a `LineEdit` carries the line WITHOUT its ending (see its docs): an
/// edit whose text ended in `\r` doubled every reformatted line's
/// carriage return once the server applied it up to, not over, the
/// existing one.
#[test]
fn crlf_edits_carry_no_line_ending() {
    let src = "request_route {\r\nexit;\r\n}\r\n";
    let edits = format_lines(src, &tabs());
    assert_eq!(edits.len(), 1, "{edits:?}");
    assert_eq!(edits[0].line, 1);
    assert_eq!(edits[0].text, "\texit;");
    assert_eq!(format(src, &tabs()), "request_route {\r\n\texit;\r\n}\r\n");
}

/// `case` and `default` labels sit one level inside the switch and
/// what they guard one level further, as upstream's own
/// `etc/kamailio.cfg` lays out its `switch ($var(rc))`.
#[test]
fn a_case_body_is_indented_under_its_label() {
    let src = "request_route {\nswitch ($rU) {\ncase \"1\":\ncase \"2\":\nexit;\ndefault:\nif ($rd) {\ndrop;\n}\n}\nexit;\n}\n";
    assert_eq!(
        format(src, &tabs()),
        "request_route {\n\tswitch ($rU) {\n\t\tcase \"1\":\n\t\tcase \"2\":\n\t\t\texit;\n\t\tdefault:\n\t\t\tif ($rd) {\n\t\t\t\tdrop;\n\t\t\t}\n\t}\n\texit;\n}\n"
    );
    // a switch inside a case nests the same way, and an opening brace
    // on the next line still opens the switch body (that line itself
    // continues the header, so it keeps the indent it was given)
    let nested = "request_route {\nswitch ($rU) {\ncase 1:\nswitch ($rd)\n\t\t\t{\ndefault:\nexit;\n}\nbreak;\n}\n}\n";
    assert_eq!(
        format(nested, &tabs()),
        "request_route {\n\tswitch ($rU) {\n\t\tcase 1:\n\t\t\tswitch ($rd)\n\t\t\t{\n\t\t\t\tdefault:\n\t\t\t\t\texit;\n\t\t\t}\n\t\t\tbreak;\n\t}\n}\n"
    );
    // `default` and `case` as parts of other words are not labels
    let words = "request_route {\n$var(default_x) = 1;\ncase_x();\ncasex();\nexit;\n}\n";
    assert_eq!(
        format(words, &tabs()),
        "request_route {\n\t$var(default_x) = 1;\n\tcase_x();\n\tcasex();\n\texit;\n}\n"
    );
}

/// The upstream config is already laid out this way: formatting it
/// moves nothing inside its switch.
#[test]
fn upstreams_switch_is_left_as_it_is() {
    let tree = common::required_env("KAMAILIO_LSP_TEST_TREE");
    let text =
        std::fs::read_to_string(std::path::Path::new(&tree).join("etc/kamailio.cfg")).unwrap();
    let at = text
        .lines()
        .position(|l| l.trim() == "switch ($var(rc)) {")
        .expect("upstream has its switch");
    let moved: Vec<u32> = format_lines(&text, &tabs())
        .into_iter()
        .map(|e| e.line)
        .filter(|&l| l as usize >= at && (l as usize) < at + 12)
        .collect();
    assert_eq!(moved, Vec::<u32>::new());
}

/// Formatting is a fixed point: a formatted document formats to itself.
/// Found by the `cfg` fuzz target, minimized to ` #!def `: the first pass
/// and the second read the same directive line differently.
#[test]
fn formatting_a_formatted_document_changes_nothing() {
    for text in [
        " #!def ",
        " #!def",
        "\t#!define X 1\n",
        " #!ifdef A\n#!endif\n",
    ] {
        for opts in [tabs(), spaces(2)] {
            let once = format(text, &opts);
            let twice = format(&once, &opts);
            assert_eq!(twice, once, "{text:?} -> {once:?} -> {twice:?}");
        }
    }
}

#[test]
fn keeps_the_trailing_whitespace_of_a_directive_after_code() {
    // `\` then a tab ends the directive; stripping the tab would make
    // it continue onto the `}` and change what the next line is.
    let src = "route {\nx #!ifdef A \\\t\n}\n;\n";
    let once = format(src, &tabs());
    assert_eq!(once, "route {\n\tx #!ifdef A \\\t\n}\n;\n");
    assert_eq!(format(&once, &tabs()), once);
}

/// A directive after code also keeps trailing whitespace that is not
/// after a tab, and that is not after a `\`. A define continues only
/// on `\` and then the newline (cfg.lex:1431, `<DEFINE_DATA>\\{CR}`),
/// and `#!define` is a directive only when whitespace follows it
/// (cfg.lex:1390, `{PREP_START}{DEFINE}{EAT_ABLE}+`); without it, the
/// `#` starts a comment. Kamailio 6.1.5 `-c`, 2026-12-13, with each
/// line inside `request_route`: `x; #!define FOO 1 \` then a space is
/// accepted and a parse error once the space is removed; `x;
/// #!define` then a tab is a parse error and accepted once the tab is
/// removed.
#[test]
fn keeps_whitespace_the_preprocessor_reads_after_code() {
    for line in [
        "x; #!define FOO 1 \\ ",
        "x; #!define FOO 1 \\ \t ",
        "x; #!define\t",
        "x; #!trydef ",
    ] {
        for eol in ["\n", "\r\n"] {
            let src = format!("route {{{eol}{line}{eol}}}{eol}");
            for opts in [tabs(), spaces(2)] {
                let once = format(&src, &opts);
                let kept = once.split(eol).nth(1).unwrap_or_default();
                assert!(kept.ends_with(line), "{src:?} -> {once:?}");
                assert_eq!(format(&once, &opts), once, "{src:?} is not stable");
            }
        }
    }
}

#[test]
fn trailing_whitespace_inside_a_string_or_comment_is_kept() {
    // cfg.lex 6.1.5:1337 (STRING2) and 1352 (STRING1) take blanks and
    // newlines of a string as part of its value
    for text in [
        "request_route {\n\tsql_query(\"ca\", \"select a,   \n  b from t\");\n}\n",
        "request_route {\n\t$var(x) = 'one  \n two';\n}\n",
        "request_route {\n\t/* one  \n\t two */\n\texit;\n}\n",
        "request_route {\r\n\txlog(\"one  \r\n two\");\r\n}\r\n",
    ] {
        assert_eq!(format(text, &tabs()), text, "{text:?}");
    }
    // a string that ends on its line keeps nothing after the statement
    assert_eq!(
        format("request_route {\n\txlog(\"a \");  \n}\n", &tabs()),
        "request_route {\n\txlog(\"a \");\n}\n"
    );
}

#[test]
fn the_branches_of_a_conditional_open_one_brace_between_them() {
    // `kamailio -c` 6.1.5 accepts this text
    let text = "request_route {\n#!ifdef WITH_TLS\n\tif (proto == TLS) {\n#!else\n\tif (proto == TCP) {\n#!endif\n\t\txlog(\"a\");\n\t}\n\texit;\n}\nroute[X] {\n\texit;\n}\n";
    assert_eq!(format(text, &tabs()), text);
    // a block that only the second branch opens is open after it
    let text = "request_route {\n#!ifdef A\n#!else\n\tif (proto == TCP) {\n#!endif\n\t\txlog(\"a\");\n\t}\n\texit;\n}\n";
    assert_eq!(format(text, &tabs()), text);
    // a closing brace in each branch closes one block too
    let text = "request_route {\n\tif (proto == TLS) {\n#!ifdef A\n\t\txlog(\"a\");\n\t}\n#!else\n\t\txlog(\"b\");\n\t}\n#!endif\n\texit;\n}\n";
    assert_eq!(format(text, &tabs()), text);
}
