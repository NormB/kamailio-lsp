//! The analyzer against Kamailio's preprocessor.
//!
//! Every expectation here was checked against `kamailio -c` 6.1.5
//! (`-c --all-errors`); the parser source is `src/core/cfg.lex`.
//!
//! - In a region an `#!ifdef` switched off, the lexer is in state
//!   IFDEF_SKIP and discards every character (`<IFDEF_SKIP>.|{CR}`)
//!   EXCEPT the `#!ifdef`/`#!ifndef`/`#!ifexp`/`#!else`/`#!endif`
//!   directives, which it still matches there.  A quote or `/*` that
//!   never closes inside such a region therefore cannot swallow the
//!   rest of the file.  Kamailio's own `misc/examples/pkg/sipcapture.cfg`
//!   has such a string; `-c` accepts both fixtures below.
//! - `pp_define`: `#!trydef` of a name already defined is ignored
//!   (the first value stays), `#!redefine` replaces the value, and a
//!   second plain `#!define` is an error.  Measured with a
//!   `route[T1]` beside `route[MYROUTE]`: `-c` reports `duplicate
//!   route` exactly when T1 expands to MYROUTE.
//! - A quoted value names the same route as the bare word:
//!   `#!define R "MYROUTE"` plus `route[R]` and `route[MYROUTE]` is a
//!   `duplicate route`.
//! - Two definitions in the two branches of ONE `#!ifdef`/`#!else` can
//!   never both be read: `-c` accepts them.  The same name in two
//!   unrelated `#!ifdef`s can, when both symbols are defined.

use kamailio_lsp::analyze::{active_includes, route_blocks};
use kamailio_lsp::logic::{analyzer_diagnostics_in_closure, define_alias_occurrences};
use std::path::{Path, PathBuf};

fn warnings(text: &str) -> Vec<String> {
    let path = Path::new("/t/kamailio.cfg");
    let files = vec![(path.to_path_buf(), text.to_string())];
    analyzer_diagnostics_in_closure(&files, path, text)
        .into_iter()
        .map(|d| format!("{}: {}", d.line, d.message))
        .collect()
}

#[test]
fn an_unterminated_string_in_a_switched_off_region_ends_at_its_endif() {
    let cfg = "#!ifdef NEVER\n\
               request_route { xlog(\"cut off);\n\
               #!endif\n\
               route[STORE] { exit; }\n\
               request_route { route(STORE); }\n";
    assert!(
        route_blocks(cfg).iter().any(|b| b.name == "STORE"),
        "route[STORE] after the #!endif is code"
    );
    assert_eq!(warnings(cfg), Vec::<String>::new());
}

#[test]
fn an_unterminated_block_comment_in_a_switched_off_region_ends_at_its_endif() {
    let cfg = "#!ifdef NEVER\n\
               /* never closed\n\
               #!else\n\
               route[STORE] { exit; }\n\
               #!endif\n\
               request_route { route(STORE); }\n";
    assert!(route_blocks(cfg).iter().any(|b| b.name == "STORE"));
    assert_eq!(warnings(cfg), Vec::<String>::new());
}

#[test]
fn a_closed_string_that_spans_lines_is_still_a_string() {
    // only a conditional DIRECTIVE line ends it, not any newline
    let cfg = "request_route {\n    xlog(\"one\n    route(GHOST) two\");\n}\n";
    assert_eq!(warnings(cfg), Vec::<String>::new());
}

#[test]
fn the_two_branches_of_one_conditional_may_define_the_same_route() {
    let cfg = "#!ifdef X\n\
               route[AUTH] { exit; }\n\
               #!else\n\
               route[AUTH] { drop; }\n\
               #!endif\n\
               request_route { route(AUTH); }\n";
    assert_eq!(warnings(cfg), Vec::<String>::new());
}

#[test]
fn the_same_route_under_two_unrelated_conditionals_is_still_a_duplicate() {
    let cfg = "#!ifdef X\n\
               route[AUTH] { exit; }\n\
               #!endif\n\
               #!ifdef Y\n\
               route[AUTH] { drop; }\n\
               #!endif\n\
               request_route { route(AUTH); }\n";
    assert_eq!(
        warnings(cfg),
        vec!["4: route 'AUTH' is defined more than once".to_string()]
    );
    let plain = "route[AUTH] { exit; }\nroute[AUTH] { drop; }\nrequest_route { route(AUTH); }\n";
    assert_eq!(
        warnings(plain),
        vec!["1: route 'AUTH' is defined more than once".to_string()]
    );
}

#[test]
fn a_quoted_define_value_names_the_bare_route() {
    let ok = "#!define R \"MYROUTE\"\nrequest_route { route(R); }\nroute[MYROUTE] { exit; }\n";
    assert_eq!(warnings(ok), Vec::<String>::new());
    let missing = "#!define R \"NOPE\"\nrequest_route { route(R); }\nroute[MYROUTE] { exit; }\n";
    assert_eq!(
        warnings(missing),
        vec![
            "1: route 'R' expands to 'NOPE', which is not defined here or in included files"
                .to_string()
        ]
    );
}

#[test]
fn trydef_keeps_the_first_value_and_redefine_takes_the_last() {
    let tried = "#!trydef T1 MYROUTE\n#!trydef T1 OTHER\nrequest_route { route(T1); }\n";
    assert_eq!(
        warnings(&format!("{tried}route[MYROUTE] {{ exit; }}\n")),
        Vec::<String>::new()
    );
    assert_eq!(
        warnings(&format!("{tried}route[OTHER] {{ exit; }}\n")),
        vec![
            "2: route 'T1' expands to 'MYROUTE', which is not defined here or in included files"
                .to_string()
        ]
    );
    let redefined = "#!define T1 MYROUTE\n#!redefine T1 OTHER\nrequest_route { route(T1); }\nroute[OTHER] { exit; }\n";
    assert_eq!(warnings(redefined), Vec::<String>::new());
    // the short spellings bind the same way (cfg.lex TRYDEF, REDEF)
    let short = "#!def T1 MYROUTE\n#!redef T1 OTHER\nrequest_route { route(T1); }\nroute[OTHER] { exit; }\n";
    assert_eq!(warnings(short), Vec::<String>::new());
}

#[test]
fn a_define_used_as_a_route_target_is_an_occurrence_of_that_route() {
    let root = PathBuf::from("/t/kamailio.cfg");
    let inc = PathBuf::from("/t/defs.cfg");
    let files = vec![
        (
            root.clone(),
            "include_file \"defs.cfg\"\nrequest_route { route(R); }\nroute[MYROUTE] { exit; }\n"
                .to_string(),
        ),
        (
            inc.clone(),
            "#!define R MYROUTE\n#!define Q \"MYROUTE\"\n#!define UNUSED MYROUTE\n".to_string(),
        ),
    ];
    // only R is used as a route target; Q and UNUSED merely hold the
    // same text
    let got: Vec<(PathBuf, u32, u32)> = define_alias_occurrences(&files, "MYROUTE")
        .into_iter()
        .map(|(p, l)| (p, l.line, l.col))
        .collect();
    assert_eq!(got, vec![(inc.clone(), 0, 11)]);
    // a quoted alias in use is found inside its quotes
    let quoted = vec![(
        root.clone(),
        "#!define Q \"MYROUTE\"\nrequest_route { route(Q); }\nroute[MYROUTE] { exit; }\n"
            .to_string(),
    )];
    let got: Vec<(u32, u32)> = define_alias_occurrences(&quoted, "MYROUTE")
        .into_iter()
        .map(|(_, l)| (l.line, l.col))
        .collect();
    assert_eq!(got, vec![(0, 12)]);
}

#[test]
fn ifexp_opens_a_level_that_its_endif_closes() {
    let names =
        |t: &str| -> Vec<String> { active_includes(t).into_iter().map(|i| i.name).collect() };
    // the inner #!endif closes the #!ifexp, not the outer #!ifdef
    assert!(
        names("#!ifdef NEVER\n#!ifexp 1\n#!endif\ninclude_file \"frag.cfg\"\n#!endif\n").is_empty()
    );
    // the short and long define spellings make an #!ifdef hold
    for d in ["def", "trydefine", "redef"] {
        assert_eq!(
            names(&format!(
                "#!{d} ON\n#!ifdef ON\ninclude_file \"a.cfg\"\n#!endif\n"
            )),
            vec!["a.cfg"],
            "#!{d}"
        );
    }
}

#[test]
fn a_double_negation_is_code_not_a_directive() {
    // cfg.lex starts a directive only at PREP_START ("#!" or "!!")
    // followed by a directive keyword.  `kamailio -c` reads
    // `if (!!$var(x)) { route(R); }` as code: with a second
    // `route[R]` after it, it reports `duplicate route` at that
    // second definition.
    let cfg = "request_route {\n    $var(x) = 1;\n    if (!!$var(x)) { route(R); }\n}\nroute[R] {\n    exit;\n}\n";
    let refs: Vec<String> = kamailio_lsp::analyze::route_refs(cfg)
        .into_iter()
        .map(|r| r.name)
        .collect();
    assert_eq!(refs, vec!["R"]);
    assert_eq!(warnings(cfg), Vec::<String>::new());
}

#[test]
fn a_directive_needs_its_keyword_and_the_tail_its_rule_takes() {
    let defined = |t: &str| -> Vec<String> {
        kamailio_lsp::analyze::defines(t)
            .into_iter()
            .map(|d| d.name)
            .collect()
    };
    // `{PREP_START}{DEFINE}{EAT_ABLE}+`: a directive anywhere on a line
    assert_eq!(defined("exit; #!define A 1\n"), vec!["A"]);
    assert_eq!(defined("!!define B 1\n"), vec!["B"]);
    // without the whitespace the rule needs, `!!definitely` is two
    // `!` and a word, and `#!defineC` is a `#` comment
    let t = "request_route {\n    if (!!definitely) { route(R); }\n}\n#!defineC route(G)\nroute[R] {\n    exit;\n}\n";
    let refs: Vec<String> = kamailio_lsp::analyze::route_refs(t)
        .into_iter()
        .map(|r| r.name)
        .collect();
    assert_eq!(refs, vec!["R"]);
    // `{PREP_START}{ELSE}{EAT_ABLE}*{CR}`: `else` must end its line
    let t = "request_route {\n    if (!!else_set) { route(R); }\n}\nroute[R] {\n    exit;\n}\n";
    let refs: Vec<String> = kamailio_lsp::analyze::route_refs(t)
        .into_iter()
        .map(|r| r.name)
        .collect();
    assert_eq!(refs, vec!["R"]);
}

/// Which `#!define`s make a later `#!ifdef` hold, for the include
/// graph: the ones the preprocessor actually reads.
///
/// Each case is a root of the shape `<directive>`, `#!ifdef FOO`,
/// `include_file "broken.cfg"`, `#!endif`, with a syntax error in
/// `broken.cfg`, run through `kamailio -c --all-errors` 6.1.5. Where
/// `-c` reported the error in `broken.cfg` (rc 255) the file is read
/// and must be claimed; where it accepted the root (rc 0) the file is
/// never opened and claiming it would check the fragment through a
/// root that hides its errors.
///
/// - A `#!define` in a region an `#!ifdef` switched off is discarded
///   with the rest of the region (state IFDEF_SKIP), and so is one in
///   the dead `#!else` of a satisfied `#!ifdef`.
/// - A `#!define` inside a `/* */`, `#` or `//` comment is comment text.
/// - `#!defexp`, `#!defexps`, `#!defenv`, `#!defenvs`, `#!substdef`,
///   `#!substdefs` and `#!trydef` all define the name. `#!defenv` of an
///   unset variable is fatal (`pp_define_env(): env variable not
///   defined`), so any configuration that runs has the name defined;
///   `#!defenv HOME` binds `HOME` and `#!defenv FOO=HOME` binds `FOO`.
/// - `#!trydefenv` of an unset variable defines nothing, and whether a
///   variable is set is not knowable from the file: never claimed.
#[test]
fn a_define_makes_an_include_live_only_where_the_preprocessor_reads_it() {
    let names =
        |t: &str| -> Vec<String> { active_includes(t).into_iter().map(|i| i.name).collect() };
    let guarded = |pre: &str, sym: &str| {
        format!("{pre}\n#!ifdef {sym}\ninclude_file \"broken.cfg\"\n#!endif\n")
    };
    let read = vec!["broken.cfg".to_string()];
    let never: Vec<String> = Vec::new();
    let mut wrong = Vec::new();

    for (pre, sym, want, why) in [
        (
            "#!ifdef NEVER\n#!define FOO\n#!endif",
            "FOO",
            &never,
            "a define in a switched-off region",
        ),
        (
            "#!define ON\n#!ifdef ON\n#!else\n#!define FOO\n#!endif",
            "FOO",
            &never,
            "a define in the dead #!else of a satisfied #!ifdef",
        ),
        (
            "/*\n#!define FOO\n*/",
            "FOO",
            &never,
            "a define in a block comment",
        ),
        ("# #!define FOO", "FOO", &never, "a define in a # comment"),
        ("// #!define FOO", "FOO", &never, "a define in a // comment"),
        ("#!defexp FOO 1+1", "FOO", &read, "#!defexp"),
        ("#!defexps FOO \"a\" + \"b\"", "FOO", &read, "#!defexps"),
        ("#!defenv FOO=HOME", "FOO", &read, "#!defenv NAME=VAR"),
        ("#!defenv HOME", "HOME", &read, "#!defenv VAR"),
        ("#!defenvs FOO=HOME", "FOO", &read, "#!defenvs"),
        ("#!substdef \"!FOO!bar!g\"", "FOO", &read, "#!substdef"),
        ("#!substdefs \"/FOO/bar/g\"", "FOO", &read, "#!substdefs"),
        ("#!trydef FOO", "FOO", &read, "#!trydef"),
        ("#!define FOO", "FOO", &read, "#!define"),
        (
            "#!trydefenv FOO=KLSP_UNSET",
            "FOO",
            &never,
            "#!trydefenv: set only when the variable is",
        ),
        (
            "#!trydefenvs FOO=KLSP_UNSET",
            "FOO",
            &never,
            "#!trydefenvs: set only when the variable is",
        ),
    ] {
        let got = names(&guarded(pre, sym));
        if &got != want {
            wrong.push(format!("{why}: got {got:?}, want {want:?}"));
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

/// A conditional directive inside a block comment or a string that
/// opened outside every conditional is text, not a directive.
///
/// Code outside every conditional is always read, so cfg.lex is in its
/// COMMENT or STRING state when it reaches the `#!ifdef` line and never
/// matches it there. Measured with `kamailio -c --all-errors` 6.1.5:
///
/// - `dup` below is accepted with and without `-A X`: the second
///   `route[R]` is commented out, so it is not a duplicate.
/// - in `ghost`, `route[GHOST]` is commented out (`-c` accepts the file
///   either way, since an undefined route is not a parse error), so the
///   call names a route nothing defines.
/// - an `include_file` between two commented-out conditionals is read:
///   the syntax error in the included file is reported (rc 255).
/// - a multi-line string holding `#!ifdef X` is accepted (rc 0), with no
///   `#!endif` anywhere in the file, in double and in single quotes.
///
/// The tree-sitter grammar agrees: it parses each `/* ... */` above as
/// one `block_comment`. A comment or string opened INSIDE a conditional
/// still ends at the next conditional line, since that region may be
/// switched off and its opener never seen
/// (`an_unterminated_block_comment_in_a_switched_off_region_ends_at_its_endif`).
#[test]
fn a_conditional_in_a_comment_or_string_that_is_always_read_is_text() {
    let mut wrong: Vec<String> = Vec::new();
    let mut check = |ok: bool, what: String| {
        if !ok {
            wrong.push(what);
        }
    };

    let dup = "route[R] {\n    exit;\n}\n/*\n#!ifdef X\nroute[R] {\n    exit;\n}\n#!endif\n*/\nrequest_route {\n    route(R);\n}\n";
    let w = warnings(dup);
    check(w.is_empty(), format!("dup warns: {w:?}"));
    let f: Vec<(u32, u32)> = kamailio_lsp::outline::folds(dup)
        .iter()
        .map(|f| (f.start_line, f.end_line))
        .collect();
    check(
        !f.iter().any(|(s, _)| *s == 4),
        format!("a fold for the commented-out #!ifdef: {f:?}"),
    );

    let ghost = "/*\n#!ifdef X\nroute[GHOST] {\n    exit;\n}\n#!endif\n*/\nrequest_route {\n    route(GHOST);\n}\n";
    check(
        !route_blocks(ghost).iter().any(|b| b.name == "GHOST"),
        "route[GHOST] inside the comment read as a definition".to_string(),
    );
    let w = warnings(ghost);
    check(
        w == vec!["8: route 'GHOST' is not defined here or in included files"],
        format!("ghost warnings: {w:?}"),
    );

    let inc: Vec<String> =
        active_includes("/*\n#!ifdef NEVER\n*/\ninclude_file \"broken.cfg\"\n/*\n#!endif\n*/\n")
            .into_iter()
            .map(|i| i.name)
            .collect();
    check(inc == vec!["broken.cfg"], format!("includes: {inc:?}"));

    let s = "request_route {\n    $var(s) = \"a\n#!ifdef X\nb\";\n    exit;\n}\n";
    let paths = kamailio_lsp::analyze::cond_paths(s);
    check(
        paths.iter().all(|p| p.is_empty()),
        format!("a conditional level inside a string: {paths:?}"),
    );
    let s = "request_route {\n    $var(s) = 'a\n#!ifdef X\nb';\n    exit;\n}\n";
    let paths = kamailio_lsp::analyze::cond_paths(s);
    check(
        paths.iter().all(|p| p.is_empty()),
        format!("a conditional level inside a single-quoted string: {paths:?}"),
    );

    // negative control: opened inside a conditional, the comment still
    // ends at the conditional line, and the #!else branch is code
    let inside = "#!ifdef NEVER\n/* never closed\n#!else\nroute[STORE] { exit; }\n#!endif\nrequest_route { route(STORE); }\n";
    check(
        route_blocks(inside).iter().any(|b| b.name == "STORE"),
        "control: route[STORE] after #!else".to_string(),
    );
    let w = warnings(inside);
    check(w.is_empty(), format!("control warns: {w:?}"));

    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
fn an_ifdef_and_an_ifndef_of_one_symbol_are_exclusive() {
    // `kamailio -c` 6.1.5 accepts the first text
    let pair = |first: &str, between: &str, second: &str| {
        format!(
            "#!{first}\nroute[X] {{ exit; }}\n#!endif\n{between}#!{second}\nroute[X] {{ drop; }}\n#!endif\nrequest_route {{ route(X); }}\n"
        )
    };
    let none = Vec::<String>::new();
    assert_eq!(warnings(&pair("ifdef A", "", "ifndef A")), none);
    assert_eq!(warnings(&pair("ifndef A", "", "ifdef A")), none);
    // an #!else turns the test round
    assert_eq!(
        warnings(
            "#!ifdef A\n#!else\nroute[X] { exit; }\n#!endif\n#!ifdef A\nroute[X] { drop; }\n#!endif\nrequest_route { route(X); }\n"
        ),
        none
    );
    // both can be read: another symbol, the same test, or a definition
    // between the two tests
    for text in [
        pair("ifdef A", "", "ifndef B"),
        pair("ifdef A", "", "ifdef A"),
        pair("ifndef A", "#!define A\n", "ifdef A"),
    ] {
        assert_eq!(warnings(&text).len(), 1, "{text}");
    }
}

/// The analyzer's messages for the file `at` of a closure.
fn warnings_in(files: &[(&str, &str)], at: usize) -> Vec<String> {
    let files: Vec<(PathBuf, String)> = files
        .iter()
        .map(|(p, t)| (PathBuf::from(p), t.to_string()))
        .collect();
    let mut own_first = files.clone();
    let own = own_first.remove(at);
    own_first.insert(0, own);
    analyzer_diagnostics_in_closure(&own_first, &files[at].0, &files[at].1)
        .into_iter()
        .map(|d| format!("{}: {}", d.line, d.message))
        .collect()
}

#[test]
fn a_route_defined_in_two_files_is_flagged_in_both() {
    // `kamailio -c` 6.1.5: `duplicate route`
    let root = "include_file \"inc.cfg\"\nroute[X] { exit; }\nrequest_route { route(X); }\n";
    let files = [("/t/k.cfg", root), ("/t/inc.cfg", "\nroute[X] { drop; }\n")];
    assert_eq!(
        warnings_in(&files, 0),
        vec!["1: route 'X' is defined more than once, also in /t/inc.cfg"]
    );
    assert_eq!(
        warnings_in(&files, 1),
        vec!["1: route 'X' is defined more than once, also in /t/k.cfg"]
    );
    // the include and the definition in two branches: never both read
    let root = "#!ifdef A\ninclude_file \"inc.cfg\"\n#!else\nroute[X] { exit; }\n#!endif\nrequest_route { route(X); }\n";
    let files = [("/t/k.cfg", root), files[1]];
    assert_eq!(warnings_in(&files, 0), Vec::<String>::new());
    assert_eq!(warnings_in(&files, 1), Vec::<String>::new());
    // nor when each is under one test of the symbol; a definition of
    // that symbol in a file included between them undoes that
    let root = "#!ifndef A\nroute[X] { exit; }\n#!endif\ninclude_file \"d.cfg\"\n#!ifdef A\ninclude_file \"inc.cfg\"\n#!endif\nrequest_route { route(X); }\n";
    let without = [("/t/k.cfg", root), files[1], ("/t/d.cfg", "debug=2\n")];
    assert_eq!(warnings_in(&without, 0), Vec::<String>::new());
    let with = [without[0], without[1], ("/t/d.cfg", "#!define A\n")];
    assert_eq!(warnings_in(&with, 0).len(), 1);
}

#[test]
fn a_define_names_the_route_a_definition_makes() {
    // cfg.lex 6.1.5:1492 expands an ID token, so `route[RT]` defines
    // MAIN_RT: `kamailio -c` calls a `route[MAIN_RT]` beside it a
    // `duplicate route`.  A quoted name is a STRING and stays as it is.
    let none = Vec::<String>::new();
    let text = "#!define RT MAIN_RT\nroute[RT] { exit; }\nrequest_route { route(MAIN_RT); }\n";
    assert_eq!(warnings(text), none);
    let text = "#!define RT MAIN_RT\nroute[RT] { exit; }\nroute[MAIN_RT] { exit; }\nrequest_route { route(RT); }\n";
    assert_eq!(warnings(text).len(), 1, "{:?}", warnings(text));
    let text = "#!define RT MAIN_RT\nroute[\"RT\"] { exit; }\nroute[MAIN_RT] { exit; }\nrequest_route { route(\"RT\"); }\n";
    assert_eq!(warnings(text), none);
    // renaming MAIN_RT has to follow the define, though only a
    // definition uses it
    let files = vec![(
        PathBuf::from("/t/k.cfg"),
        "#!define RT MAIN_RT\nroute[RT] { exit; }\nrequest_route { route(MAIN_RT); }\n".to_string(),
    )];
    assert_eq!(define_alias_occurrences(&files, "MAIN_RT").len(), 1);
}
