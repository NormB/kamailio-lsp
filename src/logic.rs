//! Editor-feature logic, pure and testable.

use crate::analyze::{self, Class, Lines, Located};
use crate::catalog::{self, ModuleDoc};
use crate::outline::{self, Span};

/// What a completion item is, mapped to an LSP `CompletionItemKind`.
#[derive(Debug, Clone, PartialEq)]
pub enum CompKind {
    /// A loadable module name.
    Module,
    /// A `modparam` parameter of a module.
    Param,
    /// An exported script function.
    Function,
    /// A `route[...]` name.
    Route,
    /// A core language keyword.
    Keyword,
    /// A `#!define`-family preprocessor symbol.
    Define,
    /// A configuration file an include can name.
    File,
    /// A directory on the way to one.
    Folder,
}

/// One completion candidate.
#[derive(Debug, Clone)]
pub struct Comp {
    /// The inserted/displayed label.
    pub label: String,
    /// Short detail (type, signature, or category).
    pub detail: String,
    /// Markdown documentation, empty if none.
    pub doc: String,
    /// Item category.
    pub kind: CompKind,
}

/// A small core-keyword seed; module functions dominate real usage.
/// Control-flow keywords that are STATEMENTS, not calls: they are
/// written `exit;`, never `exit()`.
///
/// The core documentation lists several of them among its functions,
/// so without this they complete as tabstop snippets and typing
/// `exit` yields `exit()` — wrong in a way the parser then rejects.
/// It only showed up once core docs were available by default; with a
/// configured tree it had been wrong all along.
const STATEMENT_KEYWORDS: &[&str] = &[
    "if", "else", "switch", "case", "default", "while", "for", "exit", "drop", "return", "break",
];

const CORE_KEYWORDS: &[&str] = &[
    "if",
    "else",
    "switch",
    "case",
    "break",
    "default",
    "while",
    "exit",
    "drop",
    "return",
    "route",
    "forward",
    "setflag",
    "resetflag",
    "isflagset",
];

macro_rules! static_regex {
    ($name:ident, $pat:expr) => {
        fn $name() -> &'static regex::Regex {
            static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
            RE.get_or_init(|| regex::Regex::new($pat).expect("a regex literal compiles"))
        }
    };
}

// an open argument string of either quote: cfg.lex makes a STRING of both
static_regex!(
    re_modparam_first_arg,
    r#"modparamx?\s*\(\s*(?:"[^"]*|'[^']*)$"#
);
static_regex!(
    re_loadmodule_arg,
    r#"loadmodulex?\s*\(?\s*(?:"[^"]*|'[^']*)$"#
);
static_regex!(
    re_route_call_arg,
    r#"(?:^|[^A-Za-z0-9_])route\s*\(\s*["']?[A-Za-z0-9_.:-]*$"#
);

// an `include_file` / `import_file` argument being typed. cfg.lex
// (6.1.5) matches the directive anywhere in code, bare or after `#!` /
// `!!` (lines 737-741), reads the name as one token up to a blank
// (`<INCLF>[^ \t\r\n]+`, line 1512), and `sr_push_yy_state` refuses
// one that is not in double quotes (line 1885)
static_regex!(
    re_include_path_arg,
    r#"(?:^|[^A-Za-z0-9_])(?:#!|!!)?(?:include_file|import_file)[ \t]*"([^"\s]*)$"#
);

/// The path typed so far, when the cursor is inside the quoted argument
/// of an `include_file` or `import_file` directive.
pub fn include_path_context(line_prefix: &str) -> Option<&str> {
    re_include_path_arg()
        .captures(line_prefix)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str())
}

/// Completion candidates for the include path `typed`, written in the
/// file at `current`: the directories, and the files the workspace scan
/// reads as configurations (`.cfg`, `.inc`, `.m4`), in every directory
/// Kamailio opens the path from ([`include_candidates`]: the main
/// config's directory `root_dir` first, then beside the including
/// file), merged.
///
/// `list` returns a directory's entries as (name, is_directory), so
/// this can be tested without a filesystem. Names starting with `.` are
/// left out, as the workspace scan leaves them out. The part after the
/// last `/` does not narrow the list; the editor filters on it.
pub fn include_path_completions(
    root_dir: Option<&std::path::Path>,
    current: &std::path::Path,
    typed: &str,
    list: &dyn Fn(&std::path::Path) -> Vec<(String, bool)>,
) -> Vec<Comp> {
    let dir_part = typed.rfind('/').map_or("", |i| &typed[..=i]);
    let dirs = if dir_part.is_empty() {
        // the directories themselves: `include_candidates` of "" would
        // name them through an empty path component
        let mut v: Vec<std::path::PathBuf> = Vec::new();
        if let Some(r) = root_dir {
            v.push(lexically_normal(r));
        }
        if let Some(p) = current.parent() {
            let p = lexically_normal(p);
            if !v.contains(&p) {
                v.push(p);
            }
        }
        v
    } else {
        include_candidates(root_dir, current, dir_part)
    };
    let mut out: Vec<Comp> = Vec::new();
    for dir in dirs {
        for (name, is_dir) in list(&dir) {
            if name.starts_with('.') {
                continue;
            }
            let c = if is_dir {
                Comp {
                    label: format!("{name}/"),
                    detail: "directory".into(),
                    doc: String::new(),
                    kind: CompKind::Folder,
                }
            } else if is_config_candidate(std::path::Path::new(&name)) {
                Comp {
                    label: name,
                    detail: "configuration file".into(),
                    doc: String::new(),
                    kind: CompKind::File,
                }
            } else {
                continue;
            };
            if !out.iter().any(|o| o.label == c.label) {
                out.push(c);
            }
        }
    }
    out.sort_by(|a, b| a.label.cmp(&b.label));
    out
}

/// Is the cursor inside the name argument of a `route(...)` call?
fn route_call_context(line_prefix: &str) -> bool {
    re_route_call_arg().is_match(line_prefix)
}

/// Context-sensitive completion candidates for a cursor whose line
/// starts with `line_prefix`: modparam values/modules, loadmodule
/// targets, or (in code) loaded modules' functions, routes, keywords.
pub fn completions(catalog: &[ModuleDoc], doc: &str, line_prefix: &str) -> Vec<Comp> {
    completions_with_core(
        catalog,
        &crate::catalog::CoreDocs::default(),
        doc,
        line_prefix,
    )
}

/// [`completions_with_core`] over an include closure (`files`: the
/// current document first, included files after).  `in_string` says
/// whether the document has a string open at the cursor, which its line
/// alone cannot: only what a string there can hold is offered then.
pub fn completions_with_core_files(
    catalog: &[ModuleDoc],
    core: &crate::catalog::CoreDocs,
    files: &[(std::path::PathBuf, String)],
    line_prefix: &str,
    in_string: bool,
) -> Vec<Comp> {
    // inside an include path only paths complete, and those need the
    // file system: see [`include_path_completions`]
    if include_path_context(line_prefix).is_some() {
        return Vec::new();
    }
    // "$" prefix → pseudo-variables, nothing else
    if pvar_tail(line_prefix).is_some() {
        return core
            .pvars
            .iter()
            .map(|v| Comp {
                label: v.name.clone(),
                detail: v.detail.clone(),
                doc: v.doc.clone(),
                kind: CompKind::Keyword,
            })
            .collect();
    }
    // modparam second argument → params of the named module
    // the tail of a `listen =` line takes three bare modifiers
    if !in_string && opens_a_listen_statement(line_prefix) && !core.listen_modifiers.is_empty() {
        return core
            .listen_modifiers
            .iter()
            .map(|m| Comp {
                label: m.name.clone(),
                detail: m.detail.clone(),
                doc: m.doc.clone(),
                kind: CompKind::Keyword,
            })
            .collect();
    }
    // an argument whose value is one of a fixed set the C fixup knows.
    // After the `$` branch on purpose: that same fixup takes a
    // pseudo-variable as the level (`s.s[0]==PV_MARKER`), so both are
    // legitimate there and the typed `$` is what says which is wanted.
    if let Some(levels) = enumerated_argument(core, line_prefix) {
        return levels;
    }
    if let Some(module) = analyze::modparam_context(line_prefix) {
        return catalog
            .iter()
            .filter(|m| m.name == module)
            .flat_map(|m| m.params.iter())
            .map(|p| Comp {
                label: p.name.clone(),
                detail: p.detail.clone(),
                doc: p.doc.clone(),
                kind: CompKind::Param,
            })
            .collect();
    }
    // modparam first argument → module names
    if re_modparam_first_arg().is_match(line_prefix) {
        return catalog
            .iter()
            .map(|m| Comp {
                label: m.name.clone(),
                detail: "module".into(),
                doc: String::new(),
                kind: CompKind::Module,
            })
            .collect();
    }
    // loadmodule argument → module .so names
    if re_loadmodule_arg().is_match(line_prefix) {
        return catalog
            .iter()
            .map(|m| Comp {
                label: format!("{}.so", m.name),
                detail: "module".into(),
                doc: String::new(),
                kind: CompKind::Module,
            })
            .collect();
    }

    let route_comp = |name: String| Comp {
        label: name,
        detail: "route".into(),
        doc: String::new(),
        kind: CompKind::Route,
    };
    let route_names = || {
        // only main-table names are route() targets
        route_blocks_multi(files)
            .into_iter()
            .filter(|(_, b)| b.kind == "route" && !b.name.is_empty())
            .map(|(_, b)| b.name)
    };
    // route(<cursor>) → route names only
    if route_call_context(line_prefix) {
        return route_names().map(route_comp).collect();
    }
    // the text of any other string is the author's
    if in_string {
        return Vec::new();
    }

    // plain code: functions of LOADED modules (anywhere in the
    // closure) + route names + keywords + core items
    let loaded = loaded_modules_multi(files);
    let mut out: Vec<Comp> = catalog
        .iter()
        .filter(|m| loaded.contains(&m.name))
        .flat_map(|m| m.functions.iter())
        .map(|f| Comp {
            label: f.name.clone(),
            detail: f.detail.clone(),
            doc: f.doc.clone(),
            kind: CompKind::Function,
        })
        .collect();
    out.extend(route_names().map(route_comp));
    for k in CORE_KEYWORDS {
        // the documented ones carry their text into the popup, so a
        // reader does not have to hover to find out what a keyword is
        let documented = core.statements.iter().find(|s| s.name == *k);
        out.push(Comp {
            label: (*k).into(),
            detail: documented.map_or_else(|| "keyword".into(), |s| s.detail.clone()),
            doc: documented.map(|s| s.doc.clone()).unwrap_or_default(),
            kind: CompKind::Keyword,
        });
    }
    // preprocessor symbols are substituted textually, so they are
    // legal anywhere code is; the closure carries the ones an
    // included file defines
    for (_, t) in files {
        for d in analyze::defines(t) {
            out.push(Comp {
                label: d.name,
                detail: format!("#!{}", d.directive),
                doc: if d.value.is_empty() {
                    String::new()
                } else {
                    format!("`{}`", d.value)
                },
                kind: CompKind::Define,
            });
        }
    }
    for f in &core.functions {
        out.push(Comp {
            label: f.name.clone(),
            detail: f.detail.clone(),
            doc: f.doc.clone(),
            kind: if STATEMENT_KEYWORDS.contains(&f.name.as_str()) {
                CompKind::Keyword
            } else {
                CompKind::Function
            },
        });
    }
    for p in &core.params {
        out.push(Comp {
            label: p.name.clone(),
            detail: p.detail.clone(),
            doc: p.doc.clone(),
            kind: CompKind::Param,
        });
    }
    dedup_completions(out)
}

/// The line ending `doc` is written with, by its first line.
fn line_ending(doc: &str) -> &'static str {
    match doc.find('\n') {
        Some(i) if doc[..i].ends_with('\r') => "\r\n",
        _ => "\n",
    }
}

/// What extracting a selection into its own route would do.
#[derive(Debug, Clone, PartialEq)]
pub struct ExtractPlan {
    /// The generated route name, guaranteed not to collide.
    pub name: String,
    /// First selected line (0-based, inclusive).
    pub start_line: u32,
    /// Last selected line (0-based, inclusive).
    pub end_line: u32,
    /// The line that replaces the selection, at its indentation.
    pub call_line: String,
    /// 0-based line the new block is inserted before.
    pub insert_line: u32,
    /// The new `route[NAME] { ... }` block, with the document's line
    /// endings.
    pub block: String,
}

/// Plan an extract-route refactoring for the lines `start..=end`, or
/// decline.
///
/// It declines far more than it accepts, and every refusal is a case
/// where accepting would change what the config does:
///
/// * outside a route block, or covering the block's own braces —
///   there is no body to lift, or lifting it would unbalance the file;
/// * unbalanced code braces or conditionals inside the selection —
///   the same;
/// * an end inside a string, a comment or a continued directive;
/// * part of a statement: what precedes the selection does not end one
///   (it is then the body of a braceless `if`, `else` or `while`), the
///   selection does not end one, or an `else` parts from its `if`;
/// * a `break`, `case` or `default` whose `while` or `switch` is
///   outside the selection.  The call absorbs a `break` (action.c
///   6.1.5:714), so the loop would go on;
/// * a `return` in the selection.  `return` leaves the route it is
///   written in; moved into a new route it returns to the CALLER, so
///   the statements after the extracted call would start running when
///   they did not before.  That is a behaviour change no editor should
///   make silently.
pub fn extract_route(doc: &str, start_line: u32, end_line: u32) -> Option<ExtractPlan> {
    if start_line > end_line || end_line as usize >= doc.lines().count() {
        return None;
    }
    let lines = Lines::new(doc);
    let blocks = analyze::route_blocks(doc);
    let enclosing = enclosing_block(&blocks, start_line)?;
    // the selection must sit strictly inside the block's braces
    if start_line <= enclosing.line
        || end_line >= enclosing.end_line
        || !(start_line..=end_line).all(|l| {
            enclosing_block(&blocks, l).is_some_and(|b| {
                b.line == enclosing.line && b.name == enclosing.name && b.kind == enclosing.kind
            })
        })
    {
        return None;
    }

    let start = lines.offset(start_line, 0);
    let end = lines.offset(end_line + 1, 0);
    let class = analyze::classify(doc);
    if !can_stand_alone(doc, &class, start..end) {
        return None;
    }
    // the block goes in where the enclosing one ends, which has to be
    // read whenever the call is
    if !analyze::Conditions::new(doc).implied(enclosing.end_line, start_line) {
        return None;
    }

    // a name nothing else uses
    let taken: std::collections::HashSet<String> = blocks.iter().map(|b| b.name.clone()).collect();
    let mut name = "EXTRACTED".to_string();
    let mut n = 2;
    while taken.contains(&name) {
        name = format!("EXTRACTED_{n}");
        n += 1;
    }

    let selected = &doc[start..end];
    let first = selected.lines().next().unwrap_or("");
    let indent = &first[..first.len() - first.trim_start().len()];
    let eol = line_ending(doc);
    // the enclosing block can end the text without a newline
    let lead = if lines.offset(enclosing.end_line + 1, 0) == doc.len() && !doc.ends_with('\n') {
        eol
    } else {
        ""
    };
    let block = format!("{lead}route[{name}] {{{eol}{selected}}}{eol}");

    Some(ExtractPlan {
        call_line: format!("{indent}route({name});"),
        name,
        start_line,
        end_line,
        insert_line: enclosing.end_line + 1,
        block,
    })
}

/// Are the lines `range` of `doc` whole statements that mean the same
/// in a route of their own?  See [`extract_route`].
fn can_stand_alone(doc: &str, class: &[Class], range: std::ops::Range<usize>) -> bool {
    let b = doc.as_bytes();
    // a newline that is not code is inside what it does not end
    let cut = |at: usize| at.checked_sub(1).is_some_and(|i| class[i] != Class::Code);
    if cut(range.start) || cut(range.end) {
        return false;
    }
    let token = |i: &usize| class[*i] == Class::Code && !b[*i].is_ascii_whitespace();
    let before = (0..range.start).rev().find(&token);
    if !before.is_some_and(|i| matches!(b[i], b';' | b'{' | b'}' | b':')) {
        return false;
    }
    let last = range.clone().rev().find(&token);
    if !last.is_some_and(|i| matches!(b[i], b';' | b'}')) {
        return false;
    }
    let is_else = |i: usize| {
        b[i..].starts_with(b"else") && b.get(i + 4).is_none_or(|c| !analyze::is_word_byte(*c))
    };
    let next = (range.end..b.len()).find(&token);
    if next.is_some_and(is_else) || range.clone().find(&token).is_some_and(is_else) {
        return false;
    }

    let mut open = 0usize;
    for (_, at, keyword) in analyze::conditionals(doc, class) {
        if !range.contains(&at) {
            continue;
        }
        match keyword {
            "else" if open == 0 => return false,
            "else" => {}
            "endif" if open == 0 => return false,
            "endif" => open -= 1,
            _ => open += 1,
        }
    }
    if open != 0 {
        return false;
    }

    // per open brace, whether a `while` or `switch` opened it; `body`
    // is set from that keyword to the brace, or to the end of the one
    // statement a braceless `while` repeats
    let mut braces: Vec<bool> = Vec::new();
    let mut body = false;
    let mut i = range.start;
    while i < range.end {
        if class[i] != Class::Code {
            i += 1;
            continue;
        }
        match b[i] {
            b'{' => braces.push(std::mem::take(&mut body)),
            b'}' => {
                body = false;
                if braces.pop().is_none() {
                    return false;
                }
            }
            b';' => body = false,
            c if analyze::is_word_byte(c) => {
                let word = i;
                while i < range.end && analyze::is_word_byte(b[i]) {
                    i += 1;
                }
                // `$break` is a variable
                if word > 0 && b[word - 1] == b'$' {
                    continue;
                }
                match &doc[word..i] {
                    "return" => return false,
                    "while" | "switch" => body = true,
                    "break" | "case" | "default" if !body && !braces.contains(&true) => {
                        return false;
                    }
                    _ => {}
                }
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    braces.is_empty()
}

/// The `loadmodule` statements that load a module again: every one
/// after a first that is read whenever it is.
///
/// Loading a module twice is not a harmless tidy-up issue: the real
/// parser rejects the second load outright, so these are an error the
/// document can be repaired of.  Loads in different branches of a
/// conditional, or under tests of different symbols, can each be the
/// only one read.
///
/// Each span is what to delete: the statement with the `;` that ends
/// it, and its whole lines when nothing else is on them.
pub fn duplicate_loadmodules(doc: &str) -> Vec<Span> {
    let b = doc.as_bytes();
    let lines = Lines::new(doc);
    let conditions = analyze::Conditions::new(doc);
    let mut kept: std::collections::HashMap<String, Vec<u32>> = std::collections::HashMap::new();
    let mut out = Vec::new();
    for s in analyze::loadmodule_statements(doc) {
        let line = s.module.line;
        let earlier = kept.entry(s.module.name).or_default();
        if !earlier.iter().any(|&e| conditions.implied(e, line)) {
            earlier.push(line);
            continue;
        }
        let blank = |c: &u8| matches!(c, b' ' | b'\t' | b'\r');
        let after = |at: usize| at + b[at..].iter().take_while(|c| blank(c)).count();
        let (mut start, mut end) = (s.start, s.end);
        if b.get(after(end)) == Some(&b';') {
            end = after(end) + 1;
        }
        let rest = after(end);
        if b.get(rest).is_none_or(|&c| c == b'\n') {
            start -= b[..start].iter().rev().take_while(|c| blank(c)).count();
            if start == 0 || b[start - 1] == b'\n' {
                end = (rest + 1).min(b.len());
            }
        }
        out.push(outline::span(&lines, start..end));
    }
    out
}

/// One inlay hint: a label the editor draws at a position, without
/// changing the document.
#[derive(Debug, Clone, PartialEq)]
pub struct Hint {
    /// 0-based line.
    pub line: u32,
    /// 0-based byte column the label is drawn before.
    pub col: u32,
    /// The label as drawn, already punctuated.
    pub label: String,
}

/// The parameter name to draw for one signature parameter.
///
/// Signatures are written for humans — `[flags]`, `[outbound_proxy]`,
/// sometimes with a type in front — so the bracket markers and any
/// leading type are stripped down to the name itself.  A parameter
/// that reduces to nothing gets no hint at all rather than an empty
/// chip.
fn hint_name(param: &str) -> Option<String> {
    let p = param.trim().trim_matches(['[', ']']).trim();
    let p = p.split('=').next().unwrap_or(p).trim();
    let p = p.split_whitespace().last().unwrap_or(p);
    let p = p.trim_matches(['[', ']', '"', '\'']);
    (!p.is_empty() && p.chars().all(|c| c.is_alphanumeric() || c == '_')).then(|| p.to_string())
}

/// The signature of `name`, preferring the modules the document
/// actually loads, then the core functions, then any other module —
/// the same order hover resolves in.
fn signature_of(
    catalog: &[ModuleDoc],
    core: &crate::catalog::CoreDocs,
    loaded: &[String],
    name: &str,
) -> Option<String> {
    let sig = |m: &ModuleDoc| {
        m.functions
            .iter()
            .find(|f| f.name == name)
            .map(|f| f.detail.clone())
    };
    catalog
        .iter()
        .filter(|m| loaded.contains(&m.name))
        .find_map(sig)
        .or_else(|| {
            core.functions
                .iter()
                .find(|f| f.name == name)
                .map(|f| f.detail.clone())
        })
        .or_else(|| {
            catalog
                .iter()
                .filter(|m| !loaded.contains(&m.name))
                .find_map(sig)
        })
}

/// Parameter-name hints for every documented call in `doc`.
///
/// Only calls the catalogue knows get hints, which is what keeps
/// keywords (`if`, `while`, `route`) out without special-casing them.
/// A call with more arguments than the signature documents is hinted
/// as far as the signature goes and no further — guessing past the
/// end would be inventing names.
///
/// `loaded` names the modules the configuration loads, in any of its
/// files.  A call with fewer arguments than the signature has
/// parameters leaves out the most deeply bracketed ones first:
/// `xlog([[facility,] level,] format)` with two arguments has a level
/// and a format.
pub fn parameter_hints(
    catalog: &[ModuleDoc],
    core: &crate::catalog::CoreDocs,
    loaded: &[String],
    doc: &str,
) -> Vec<Hint> {
    let mut out = Vec::new();
    for call in analyze::calls(doc) {
        if call.args.is_empty() {
            continue;
        }
        let Some(sig) = signature_of(catalog, core, loaded, &call.name) else {
            continue;
        };
        let mut params: Vec<(usize, (&str, i32))> =
            bracketed_params(&sig).into_iter().enumerate().collect();
        params.sort_by_key(|(i, (_, depth))| (*depth, *i));
        params.truncate(call.args.len());
        params.sort_by_key(|(i, _)| *i);
        for ((_, (param, _)), (line, col)) in params.iter().zip(call.args.iter()) {
            if let Some(name) = hint_name(param) {
                out.push(Hint {
                    line: *line,
                    col: *col,
                    label: format!("{name}:"),
                });
            }
        }
    }
    out
}

/// Value hints for preprocessor symbols: what each use expands to.
///
/// The definition site is skipped — `#!define PORT 5060` already says
/// `5060`, and repeating it there would be noise.  A define with no
/// value has nothing to show and is skipped everywhere.
pub fn define_hints(files: &[(std::path::PathBuf, String)], doc: &str) -> Vec<Hint> {
    let table: std::collections::HashMap<String, String> = files
        .iter()
        .flat_map(|(_, t)| analyze::defines(t))
        .filter(|d| !d.value.is_empty())
        .map(|d| (d.name, d.value))
        .collect();
    if table.is_empty() {
        return Vec::new();
    }
    let own: std::collections::HashSet<(u32, u32)> = analyze::defines(doc)
        .into_iter()
        .map(|d| (d.line, d.col))
        .collect();
    analyze::code_words(doc)
        .into_iter()
        .filter(|w| !own.contains(&(w.line, w.col)))
        .filter_map(|w| {
            table.get(&w.name).map(|v| Hint {
                line: w.line,
                col: w.col + w.name.len() as u32,
                label: format!("= {v}"),
            })
        })
        .collect()
}

/// Markdown hover for a preprocessor symbol, if `word` names one
/// anywhere in the closure.
///
/// This is checked before the module catalogue: the preprocessor
/// substitutes the name textually before the parser sees it, so a
/// define shadowing a module symbol really does win.
pub fn define_hover(files: &[(std::path::PathBuf, String)], word: &str) -> Option<String> {
    let d = files
        .iter()
        .flat_map(|(_, t)| analyze::defines(t))
        .find(|d| d.name == word)?;
    Some(if d.directive.contains("defenv") {
        format!(
            "**{}** — `#!{}`, with a value from the environment",
            d.name, d.directive
        )
    } else if d.value.is_empty() {
        format!("**{}** — `#!{}` with no value", d.name, d.directive)
    } else {
        format!(
            "**{}** — `#!{}`\n\n```\n{}\n```",
            d.name, d.directive, d.value
        )
    })
}

/// The `#!define`-family directive binding `word` within the closure,
/// with the file it lives in.
pub fn define_definition<'a>(
    files: &'a [(std::path::PathBuf, String)],
    word: &str,
) -> Option<(&'a std::path::Path, analyze::Define)> {
    files.iter().find_map(|(p, t)| {
        analyze::defines(t)
            .into_iter()
            .find(|d| d.name == word)
            .map(|d| (p.as_path(), d))
    })
}

/// The modules `doc` loads, by name.
fn loaded_names(doc: &str) -> Vec<String> {
    analyze::loaded_modules(doc)
        .into_iter()
        .map(|m| m.name)
        .collect()
}

/// Hover text for `word` among the given modules, if one documents it.
fn hover_among<'a>(mods: impl Iterator<Item = &'a ModuleDoc>, word: &str) -> Option<String> {
    for m in mods {
        if let Some(f) = m.functions.iter().find(|f| f.name == word) {
            return Some(format!(
                "```\n{}\n```\n*module {}*\n\n{}",
                f.detail, m.name, f.doc
            ));
        }
        if let Some(p) = m.params.iter().find(|p| p.name == word) {
            return Some(format!(
                "**{}** ({}) — modparam of `{}`\n\n{}",
                p.name, p.detail, m.name, p.doc
            ));
        }
    }
    None
}

/// Markdown hover for `word`: loaded-module symbols win, then any
/// module's symbols, then module names themselves.
///
/// Core entries are not consulted here — [`hover_markdown_with_core`]
/// interleaves them, because a core global must outrank a same-named
/// parameter of a module the config never loads.
pub fn hover_markdown(catalog: &[ModuleDoc], doc: &str, word: &str) -> Option<String> {
    let loaded = loaded_names(doc);
    hover_among(catalog.iter().filter(|m| loaded.contains(&m.name)), word)
        .or_else(|| hover_among(catalog.iter().filter(|m| !loaded.contains(&m.name)), word))
        .or_else(|| hover_module_name(catalog, word))
}

/// Hover for a module name itself.
fn hover_module_name(catalog: &[ModuleDoc], word: &str) -> Option<String> {
    catalog.iter().find(|m| m.name == word).map(|m| {
        format!(
            "**module {}** — {} params, {} functions",
            m.name,
            m.params.len(),
            m.functions.len()
        )
    })
}

/// Is byte position (line, col) inside the name span starting at `l`?
fn in_span(l: &Located, name: &str, line: u32, col: u32) -> bool {
    l.line == line && col >= l.col && col < l.col + name.len() as u32
}

/// Go-to-definition: the route name at a position of the first of
/// `files` resolves to the block of its kind that defines it, as the
/// index of the file and the block's position.  The first file is
/// searched first.  Matching is span-based, so dotted or
/// colon-carrying names like `to.b` or `htable:mod-init` resolve
/// whole.
pub fn definition_of(
    files: &[(std::path::PathBuf, String)],
    line: u32,
    col: u32,
) -> Option<(usize, Located)> {
    let symbol = route_symbol(&files.first()?.1, line, col)?;
    let bindings = Bindings::new(files);
    let name = bindings.expand(&symbol.at.name, symbol.quoted);
    files.iter().enumerate().find_map(|(i, (_, text))| {
        analyze::route_blocks(text)
            .into_iter()
            .find(|b| b.kind == symbol.ns.kind() && bindings.defines(b, &name))
            .map(|b| {
                (
                    i,
                    Located {
                        name: b.name,
                        line: b.line,
                        col: b.col,
                    },
                )
            })
    })
}

/// The innermost route-family block whose extent covers `line`.
///
/// Route blocks do not nest in this language, so at most one can
/// match; the search is over `blocks` rather than the text so a
/// caller that already has them does not pay to re-scan.
pub fn enclosing_block(blocks: &[analyze::Block], line: u32) -> Option<&analyze::Block> {
    blocks.iter().find(|b| line >= b.line && line <= b.end_line)
}

/// Every `route(NAME)` call in `doc`, paired with the block it sits
/// in.  These are the edges of the route call graph.
///
/// The target of an edge is always a main-table `route[NAME]` block —
/// that is the route-namespace rule — but the source can be any
/// route-family block: a `failure_route` is not itself callable via
/// `route()`, yet it may call into the main table, and that is a real
/// edge.  A call outside every block carries `None`; the real parser
/// rejects such a config, but the analyzer must not assume it.
pub fn call_edges(doc: &str) -> Vec<(Option<analyze::Block>, Located)> {
    let blocks = analyze::route_blocks(doc);
    analyze::route_refs(doc)
        .into_iter()
        .map(|call| (enclosing_block(&blocks, call.line).cloned(), call))
        .collect()
}

/// The namespace a route-name symbol lives in.  Kamailio keeps one
/// route table per block kind: `route(NAME)` invokes only the main
/// table (`route[NAME]` blocks); `failure_route[NAME]` and friends
/// are armed through module functions and share nothing with the
/// main table (same-name cross-kind configs are legal).
#[derive(Debug, Clone, PartialEq)]
pub enum RouteNs {
    /// The main route table: `route[NAME]` defs + `route(NAME)` calls.
    Main,
    /// A per-kind table (`failure_route`, `event_route`, ...): just
    /// that kind's bracket names.
    Kind(String),
}

impl RouteNs {
    /// The keyword of the blocks that define names in it.
    fn kind(&self) -> &str {
        match self {
            RouteNs::Main => "route",
            RouteNs::Kind(k) => k,
        }
    }
}

/// A route name in a document: where it stands and the table it is
/// looked up in.
#[derive(Debug, Clone, PartialEq)]
pub struct RouteSymbol {
    /// The name as written.
    pub at: Located,
    /// Its table.
    pub ns: RouteNs,
    /// Written in quotes, where no `#!define` replaces it.
    pub quoted: bool,
}

/// The route-name symbol whose span covers byte position (line, col)
/// — at a `route(name)` call site, in a string that names a route, or
/// at the NAME inside any named block.  Unnamed blocks have no symbol.
pub fn route_symbol(doc: &str, line: u32, col: u32) -> Option<RouteSymbol> {
    let lines = Lines::new(doc);
    let symbol = |at: Located, ns: RouteNs| RouteSymbol {
        quoted: analyze::is_quoted(doc, &lines, at.line, at.col),
        at,
        ns,
    };
    let under = |at: &Located| in_span(at, &at.name, line, col);
    if let Some(r) = analyze::route_refs(doc).into_iter().find(under) {
        return Some(symbol(r, RouteNs::Main));
    }
    if let Some((r, kind)) = analyze::armed_route_refs(doc)
        .into_iter()
        .find(|(r, _)| under(r))
    {
        return Some(symbol(r, RouteNs::Kind(kind.to_string())));
    }
    if let Some(r) = route_strings(doc, save_takes_a_route(&loaded_names(doc)))
        .into_iter()
        .find(under)
    {
        return Some(symbol(r, RouteNs::Main));
    }
    analyze::route_blocks(doc)
        .into_iter()
        .filter(|b| !b.name.is_empty())
        .map(|b| {
            let ns = if b.kind == "route" {
                RouteNs::Main
            } else {
                RouteNs::Kind(b.kind)
            };
            let at = Located {
                name: b.name,
                line: b.name_line,
                col: b.name_col,
            };
            (at, ns)
        })
        .find(|(at, _)| under(at))
        .map(|(at, ns)| symbol(at, ns))
}

/// [`route_symbol`], name and namespace only.
pub fn route_symbol_ns_at(doc: &str, line: u32, col: u32) -> Option<(String, RouteNs)> {
    route_symbol(doc, line, col).map(|s| (s.at.name, s.ns))
}

/// What a `#!define` in the closure replaces the name at `symbol`
/// with, if one does.  Renaming that spelling alone would change which
/// route it means.
pub fn define_behind(
    files: &[(std::path::PathBuf, String)],
    symbol: &RouteSymbol,
) -> Option<String> {
    let bindings = Bindings::new(files);
    let expanded = bindings.expand(&symbol.at.name, symbol.quoted);
    (expanded != symbol.at.name).then_some(expanded)
}

/// Does a `#!define` in the closure replace the bare name `name`?
pub fn is_defined(files: &[(std::path::PathBuf, String)], name: &str) -> bool {
    Bindings::new(files).bare.contains_key(name)
}

/// The functions whose argument names a main-table route, and which
/// arguments do, counted from 0.  Their fixups look the string up in
/// `main_rt` when the configuration is read or when the call runs;
/// from the `cmd_export_t` tables of the 6.1.5 modules `async`,
/// `cfgutils`, `db2_ops`, `http_async_client`, `ims_auth`,
/// `ims_charging`, `ims_icscf`, `ims_qos`, `ims_qos_npn`,
/// `ims_registrar_scscf`, `jsonrpcc`, `siprepo`, `textopsx` and `tmx`.
const ROUTE_ARGUMENTS: &[(&str, &[usize])] = &[
    ("I_perform_location_information_request", &[0]),
    ("I_perform_user_authorization_request", &[0]),
    ("Ro_CCR", &[0]),
    ("Rx_AAR", &[0]),
    ("Rx_AAR_Register", &[0]),
    ("assign_server_unreg", &[0]),
    ("async_ms_route", &[0]),
    ("async_route", &[0]),
    ("async_task_data", &[0]),
    ("async_task_group_data", &[0]),
    ("async_task_group_route", &[0]),
    ("async_task_route", &[0]),
    ("check_route_exists", &[0]),
    ("db_foreach", &[1]),
    ("http_async_query", &[1]),
    ("ims_proxy_challenge", &[0]),
    ("ims_www_challenge", &[0]),
    ("ims_www_resync_auth", &[0]),
    ("jsonrpc_request", &[2, 3]),
    ("msg_changed_route", &[0]),
    ("route_if_exists", &[0]),
    ("sr_msg_async_pull", &[3]),
    ("sr_msg_pull", &[2]),
    ("t_continue", &[2]),
];

/// Is the first argument of `save` a route?  It is in
/// `ims_registrar_scscf` (save.c 6.1.5:1503), and a location table in
/// `registrar`.
fn save_takes_a_route(loaded: &[String]) -> bool {
    let has = |m: &str| loaded.iter().any(|l| l == m);
    has("ims_registrar_scscf") && !has("registrar")
}

/// Every string in `text` that is the whole of a [`ROUTE_ARGUMENTS`]
/// argument, at the name inside its quotes.
fn route_strings(text: &str, save: bool) -> Vec<Located> {
    let lines = Lines::new(text);
    let mut out = Vec::new();
    for call in analyze::calls(text) {
        let places = match ROUTE_ARGUMENTS.iter().find(|(f, _)| *f == call.name) {
            Some((_, places)) => *places,
            None if save && call.name == "save" && call.args.len() > 1 => &[0],
            None => continue,
        };
        for &(line, col) in places.iter().filter_map(|&n| call.args.get(n)) {
            let arg = &text[lines.offset(line, col)..];
            let Some(quote) = arg.chars().next().filter(|c| matches!(c, '"' | '\'')) else {
                continue;
            };
            let Some((name, rest)) = arg[1..].split_once(quote) else {
                continue;
            };
            let plain = |c: u8| analyze::is_word_byte(c) || matches!(c, b'.' | b':' | b'-');
            if !name.is_empty()
                && name.bytes().all(plain)
                && rest.trim_start().starts_with([',', ')'])
            {
                out.push(Located {
                    name: name.to_string(),
                    line,
                    col: col + 1,
                });
            }
        }
    }
    out
}

/// One use of a route name in an include closure.
#[derive(Debug, Clone, PartialEq)]
pub struct RouteUse {
    /// The index of the file it is in.
    pub file: usize,
    /// The name as written.
    pub at: Located,
    /// Does it define the route?
    pub is_def: bool,
}

/// Every place in `files` that means route `name` of `ns`: the
/// definitions and calls [`ns_occurrences`] finds, the strings that
/// name a main-table route to a module function, and the `#!define`
/// values that become the name.  A name a `#!define` replaces is
/// matched by what it becomes.
pub fn route_uses(
    files: &[(std::path::PathBuf, String)],
    name: &str,
    ns: &RouteNs,
) -> Vec<RouteUse> {
    let bindings = Bindings::new(files);
    let save = save_takes_a_route(&loaded_modules_multi(files));
    let aliases = alias_occurrences(files, name, ns);
    let mut out = Vec::new();
    for (file, (_, text)) in files.iter().enumerate() {
        let lines = Lines::new(text);
        let strings = if *ns == RouteNs::Main {
            route_strings(text, save)
        } else {
            Vec::new()
        };
        let written = ns_names(text, ns)
            .into_iter()
            .chain(strings.into_iter().map(|at| (at, false)))
            .filter(|(at, _)| {
                let quoted = analyze::is_quoted(text, &lines, at.line, at.col);
                bindings.expand(&at.name, quoted) == name
            });
        let here = aliases.iter().filter(|(f, _)| *f == file);
        out.extend(
            written
                .chain(here.map(|(_, at)| (at.clone(), false)))
                .map(|(at, is_def)| RouteUse { file, at, is_def }),
        );
    }
    out
}

/// The named main-table routes the first of `files` defines, each with
/// how often the closure calls it or names it in a string.  `index` is
/// that file's.
pub fn route_use_counts<'a>(
    files: &[(std::path::PathBuf, String)],
    index: &'a DocIndex,
) -> Vec<(&'a analyze::Block, usize)> {
    let bindings = Bindings::new(files);
    let save = save_takes_a_route(&loaded_modules_multi(files));
    let mut counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for (i, (_, text)) in files.iter().enumerate() {
        let lines = Lines::new(text);
        let refs = if i == 0 {
            std::borrow::Cow::Borrowed(index.refs.as_slice())
        } else {
            analyze::route_refs(text).into()
        };
        for r in refs.iter().chain(&route_strings(text, save)) {
            let quoted = analyze::is_quoted(text, &lines, r.line, r.col);
            *counts.entry(bindings.expand(&r.name, quoted)).or_insert(0) += 1;
        }
    }
    index
        .blocks
        .iter()
        // only main-table (kind "route") names are route()-callable
        .filter(|b| b.kind == "route" && !b.name.is_empty())
        .map(|b| (b, counts.get(&bindings.definition(b)).copied().unwrap_or(0)))
        .collect()
}

/// Where `new_name` is already defined in namespace `ns` across
/// `files`, if anywhere.
///
/// Renaming onto such a name would leave two definitions of it, which
/// `kamailio -c` rejects (`duplicate route`).  A name that is only
/// called, never defined, is free.
pub fn rename_conflict(
    files: &[(std::path::PathBuf, String)],
    new_name: &str,
    ns: &RouteNs,
) -> Option<(std::path::PathBuf, Located)> {
    let bindings = Bindings::new(files);
    files.iter().find_map(|(p, t)| {
        analyze::route_blocks(t)
            .into_iter()
            .find(|b| b.kind == ns.kind() && bindings.defines(b, new_name))
            .map(|b| {
                (
                    p.clone(),
                    Located {
                        name: b.name,
                        line: b.name_line,
                        col: b.name_col,
                    },
                )
            })
    })
}

/// Can a name in `ns` be renamed everywhere it is used?  Main-table
/// routes can, and so can failure, onreply and branch routes, whose
/// arming strings [`ns_occurrences`] finds.  Event route names belong
/// to the module that raises the event.
pub fn renamable(ns: &RouteNs) -> bool {
    match ns {
        RouteNs::Main => true,
        RouteNs::Kind(k) => matches!(
            k.as_str(),
            "failure_route" | "onreply_route" | "branch_route"
        ),
    }
}

/// [`route_symbol_ns_at`], name only.
pub fn route_symbol_at(doc: &str, line: u32, col: u32) -> Option<String> {
    route_symbol_ns_at(doc, line, col).map(|(n, _)| n)
}

/// Every occurrence of `name` within its namespace in `doc`.  The
/// bool is `true` for definitions.  Main-namespace occurrences are
/// `route(NAME)` call sites plus `route[NAME]` definitions; a per-kind
/// namespace has its definition name spans plus, for failure, onreply
/// and branch routes, the strings `t_on_failure`, `t_on_reply` and
/// `t_on_branch` arm them with ([`analyze::armed_route_refs`]).
pub fn ns_occurrences(doc: &str, name: &str, ns: &RouteNs) -> Vec<(Located, bool)> {
    let mut out = ns_names(doc, ns);
    out.retain(|(l, _)| l.name == name);
    out
}

/// Every route name of `ns` in `doc`; see [`ns_occurrences`].
fn ns_names(doc: &str, ns: &RouteNs) -> Vec<(Located, bool)> {
    let mut out: Vec<(Located, bool)> = match ns {
        RouteNs::Main => analyze::route_refs(doc)
            .into_iter()
            .map(|r| (r, false))
            .collect(),
        RouteNs::Kind(k) => analyze::armed_route_refs(doc)
            .into_iter()
            .filter(|(_, kind)| kind == k)
            .map(|(r, _)| (r, false))
            .collect(),
    };
    for b in analyze::route_blocks(doc) {
        if !b.name.is_empty() && b.kind == ns.kind() {
            out.push((
                Located {
                    name: b.name,
                    line: b.name_line,
                    col: b.name_col,
                },
                true,
            ));
        }
    }
    out
}

/// The `#!define` values across `files` that name main-table route
/// `name` and are used as a route name somewhere in the closure, in a
/// call or a definition.
///
/// Rename rewrites these along with `route[NAME]` and `route(NAME)`:
/// without them, `route(R)` under `#!define R NAME` would expand to a
/// route that no longer exists.  A define that merely holds the same
/// text and is never a route name is left alone.  The span is the
/// value itself, inside its quotes when it has them.
pub fn define_alias_occurrences(
    files: &[(std::path::PathBuf, String)],
    name: &str,
) -> Vec<(std::path::PathBuf, Located)> {
    alias_occurrences(files, name, &RouteNs::Main)
        .into_iter()
        .map(|(i, l)| (files[i].0.clone(), l))
        .collect()
}

/// [`define_alias_occurrences`] for any namespace, by file index.
fn alias_occurrences(
    files: &[(std::path::PathBuf, String)],
    name: &str,
    ns: &RouteNs,
) -> Vec<(usize, Located)> {
    // the names written as routes, and whether in quotes
    let targets: std::collections::HashSet<(String, bool)> = files
        .iter()
        .flat_map(|(_, t)| {
            let lines = Lines::new(t);
            ns_names(t, ns).into_iter().map(move |(l, _)| {
                let quoted = analyze::is_quoted(t, &lines, l.line, l.col);
                (l.name, quoted)
            })
        })
        .collect();
    let mut out = Vec::new();
    for (i, (_, t)) in files.iter().enumerate() {
        for d in analyze::defines(t) {
            if unquote(&d.value) != name {
                continue;
            }
            let quoted_too = replaces_strings(&d);
            if !targets.contains(&(d.name.clone(), false))
                && !(quoted_too && targets.contains(&(d.name.clone(), true)))
            {
                continue;
            }
            let Some(line) = t.lines().nth(d.line as usize) else {
                continue;
            };
            let after = d.col as usize + d.name.len();
            let Some(tail) = line.get(after..) else {
                continue;
            };
            let mut col = after + (tail.len() - tail.trim_start().len());
            if line[col..].starts_with(['"', '\'']) {
                col += 1;
            }
            // a value continued across lines is not one token here
            if !line[col..].starts_with(name) {
                continue;
            }
            out.push((
                i,
                Located {
                    name: name.to_string(),
                    line: d.line,
                    col: col as u32,
                },
            ));
        }
    }
    out
}

/// Main-namespace occurrences of route `name` in `doc`.
pub fn route_occurrences(doc: &str, name: &str) -> Vec<(Located, bool)> {
    ns_occurrences(doc, name, &RouteNs::Main)
}

/// Is `s` legal as an UNQUOTED route name?  Kamailio's `route_name`
/// accepts a NUMBER, an ID (`[A-Za-z_][A-Za-z0-9_]*`, cfg.lex), or a
/// quoted string; dotted/dashed/colon names parse only when quoted
/// (verified against the 6.0.1 and 6.1.5 binaries).  Rename must only ever
/// produce names that survive unquoted definitions, so it gates on
/// the ID charset.
pub fn valid_route_name(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && (b[0].is_ascii_alphabetic() || b[0] == b'_')
        && b[1..]
            .iter()
            .all(|c| c.is_ascii_alphanumeric() || *c == b'_')
}

/// Canonicalise a path when it exists, take it as written otherwise.
fn norm_path(p: &std::path::Path) -> std::path::PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

/// The paths one checker diagnostic's file spelling could name: as
/// written, relative to the CHECKED file's directory (the subprocess
/// runs there), and relative to our own cwd.  A spelling that names
/// nothing usable — empty, or NUL-bearing — resolves to no candidate
/// at all rather than to a path that happens to compare equal.
fn diag_candidates(checked: &std::path::Path, diag_file: &str) -> Vec<std::path::PathBuf> {
    if diag_file.is_empty() || diag_file.contains('\0') {
        return Vec::new();
    }
    let diag_path = std::path::Path::new(diag_file);
    let mut cands: Vec<std::path::PathBuf> = vec![norm_path(diag_path)];
    if diag_path.is_relative() {
        let dir = checked.parent().unwrap_or_else(|| std::path::Path::new(""));
        cands.push(norm_path(&dir.join(diag_path)));
        if let Ok(cwd) = std::env::current_dir() {
            cands.push(norm_path(&cwd.join(diag_path)));
        }
    }
    cands
}

/// The one line a document carries when a `kamailio -c` run FAILED but
/// nothing it reported belongs to that document.
///
/// The parser does not always position an error — a module it cannot
/// load, a bad module path — and a note built from a diagnostic that
/// carries no file renders as `check failed in , line 1: ...`, which
/// names an empty file and sends the reader to a line the parser
/// never mentioned.  Say only what is known.
pub fn check_failure_note(first: Option<&crate::diag::Diag>, rc: i32) -> String {
    match first {
        Some(d) if !d.file.is_empty() => format!(
            "check failed in {}, line {}: {}",
            d.file,
            d.line + 1,
            d.message
        ),
        Some(d) => format!("check failed: {}", d.message),
        None => format!("check failed (rc={rc})"),
    }
}

/// Route one `kamailio -c` diagnostic to an open FRAGMENT.
///
/// The checker only accepts a whole program, so a fragment on screen
/// is checked through its root ([`IncludeGraph::analysis_root`]) and
/// `checked` is that root.  A diagnostic naming the fragment is the
/// one the fragment's buffer should carry, at its own line — not
/// folded onto an `include_file` directive the fragment does not
/// contain.  Everything else belongs to the root or to a sibling
/// fragment and is dropped, because a buffer must not be decorated
/// with another file's errors.
pub fn fragment_check_diag(
    checked: &std::path::Path,
    reported: &std::path::Path,
    d: &crate::diag::Diag,
) -> Option<crate::diag::Diag> {
    diag_candidates(checked, &d.file)
        .contains(&norm_path(reported))
        .then(|| crate::diag::Diag {
            file: reported.display().to_string(),
            ..d.clone()
        })
}

/// Put a missing-include error on the directive that names the file.
///
/// `kamailio -c` reports the file it could not open and the line the
/// lexer was reading — with the file being read, except for the main
/// config, which it calls `cfg` and the parser leaves blank.  The
/// closure decides the rest: the file holding an
/// `include_file`/`import_file` of that name on that line.  When the
/// report carries the path it tried last, that path must be where the
/// directive resolves against its own directory, which is the second
/// place `sr_push_yy_state` looks.  Any other diagnostic, or one no
/// closure file accounts for, comes back as it was.
pub fn place_missing_include(
    files: &[(std::path::PathBuf, String)],
    d: crate::diag::Diag,
) -> crate::diag::Diag {
    let Some(rest) = d.message.strip_prefix("cannot open included file: ") else {
        return d;
    };
    // `NAME (TRIED PATH)` or, from the first two failures, `"NAME"`
    let (name, tried) = match rest.strip_suffix(')').and_then(|r| r.rsplit_once(" (")) {
        Some((n, p)) => (n, Some(lexically_normal(std::path::Path::new(p)))),
        None => (rest, None),
    };
    let name = name.trim_matches('"');
    let in_file = |f: &std::path::Path| {
        d.file.is_empty() || lexically_normal(std::path::Path::new(&d.file)) == lexically_normal(f)
    };
    for (file, text) in files {
        if !in_file(file) {
            continue;
        }
        for l in analyze::include_links(text) {
            let beside = file
                .parent()
                .map(|dir| lexically_normal(&dir.join(&l.path)));
            if l.path == name
                && l.dir_line == d.line
                && tried.as_ref().is_none_or(|t| beside.as_ref() == Some(t))
            {
                return crate::diag::Diag {
                    file: file.display().to_string(),
                    col_start: l.dir_col,
                    // through the closing quote when it is on this line
                    col_end: if l.line == l.dir_line {
                        l.col + l.len + 1
                    } else {
                        l.dir_col + 1
                    },
                    ..d
                };
            }
        }
    }
    d
}

/// Remap one `kamailio -c` diagnostic onto the checked root file.
///
/// Kamailio attributes errors inside included files to the include
/// path AS WRITTEN — often relative to ITS cwd, which is not the
/// editor's.  A diagnostic for the checked file passes through; one
/// for a resolvable `include_file`/`import_file` target attaches to
/// the include directive in the root (context preserved in the
/// message); anything else is dropped (the caller falls back on
/// rc != 0).
pub fn remap_include_diag(
    checked: &std::path::Path,
    root_text: &str,
    d: &crate::diag::Diag,
) -> Option<crate::diag::Diag> {
    if diag_matches_file(&d.file, checked) {
        return Some(d.clone());
    }
    let cands = diag_candidates(checked, &d.file);
    for inc in analyze::includes(root_text) {
        let target = norm_path(&resolve_include(checked, &inc.name));
        if cands.contains(&target) {
            return Some(crate::diag::Diag {
                file: checked.display().to_string(),
                line: inc.line,
                end_line: inc.line,
                col_start: inc.col,
                // span the directive keyword; the range mapper clamps
                col_end: inc.col + 12,
                severity: d.severity,
                message: format!(
                    "in included file {}, line {}: {}",
                    inc.name,
                    d.line + 1,
                    d.message
                ),
            });
        }
    }
    None
}

/// The most configuration files one analysis reads: the workspace
/// sweep that builds the include graph, and the include closure of a
/// single file.
///
/// Kamailio has no file-count limit (`src/core/cfg.lex` counts no
/// files; `kamailio -c` 6.1.5 accepts a root including 600), so this
/// bound is the editor's own: a hostile tree must stay cheap. One bound
/// for both readers, because a closure larger than the sweep would see
/// what the include graph cannot.
pub const MAX_CONFIG_FILES: usize = 500;

/// Kamailio's `MAX_INCLUDE_DEPTH` (`src/core/cfg.lex` line 102 at tag
/// 6.1.5): included files nested below the main one, which is not on
/// the include stack. `sr_push_yy_state` refuses one more with "too many
/// includes"; measured with `kamailio -c` 6.1.5, a file 10 levels down
/// is read and the 11th fails.
const INCLUDE_MAX_DEPTH: usize = 10;

/// Fold `.` and `..` components textually.
///
/// A split-by-site layout reaches shared routing as
/// `../common/routing.cfg`, which resolves to
/// `<ws>/sites/../common/routing.cfg` — the same file the editor
/// opens as `<ws>/common/routing.cfg`, under a different name.  Two
/// names for one file mean a fragment with no root and an include
/// closure that visits it twice, so every route it defines reads as
/// defined more than once.
///
/// Folded textually rather than through `canonicalize`, because an
/// include may name a file that does not exist yet (document links
/// are produced for those) and because canonicalising would replace
/// the path the user sees with the target of any symlink on it.  The
/// cost is the one case where the two differ: if `sites` is itself a
/// symlink, the OS reads `sites/../common` relative to the LINK's
/// target and this does not.
pub(crate) fn lexically_normal(p: &std::path::Path) -> std::path::PathBuf {
    use std::path::Component;
    let mut out = std::path::PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => match out.components().next_back() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                // `/..` is `/` on POSIX; anything else (nothing yet, or
                // a `..` already kept) has nothing to fold into
                Some(Component::RootDir) => {}
                _ => out.push(c.as_os_str()),
            },
            _ => out.push(c.as_os_str()),
        }
    }
    out
}

/// Resolve an `include_file`/`import_file` path: absolute paths as
/// written, relative paths against the INCLUDING file's directory.
/// `.` and `..` are folded so one file has one name — see
/// [`lexically_normal`].
fn resolve_include(from: &std::path::Path, inc: &str) -> std::path::PathBuf {
    let p = std::path::Path::new(inc);
    let joined = if p.is_absolute() {
        p.to_path_buf()
    } else {
        from.parent()
            .unwrap_or_else(|| std::path::Path::new(""))
            .join(p)
    };
    lexically_normal(&joined)
}

/// Where a relative `include_file`/`import_file` may open, in the
/// order Kamailio tries them; the caller takes the first that exists,
/// and when none does Kamailio reports the one beside the including
/// file.
///
/// `sr_push_yy_state` (`src/core/cfg.lex`) opens the path as written
/// first, which resolves against the process's working directory, and
/// only then tries it beside the file being read.  This server and
/// `check` run `kamailio -c` in the main config's directory, so with
/// the main config known (`root_dir`) that directory comes first.
/// Without it — the include graph is how the main config is found —
/// the including file's own directory leads and the three above it
/// follow, nearest first: the main config's directory is one of them
/// in every layout where a root-relative include exists.  An absolute
/// path is the only candidate.
pub fn include_candidates(
    root_dir: Option<&std::path::Path>,
    from: &std::path::Path,
    inc: &str,
) -> Vec<std::path::PathBuf> {
    let p = std::path::Path::new(inc);
    if p.is_absolute() {
        return vec![lexically_normal(p)];
    }
    let beside = resolve_include(from, inc);
    let mut out = Vec::new();
    match root_dir {
        Some(dir) => {
            out.push(lexically_normal(&dir.join(p)));
            out.push(beside);
        }
        None => {
            out.push(beside);
            let mut up = from.parent().and_then(|d| d.parent());
            for _ in 0..3 {
                let Some(dir) = up else { break };
                out.push(lexically_normal(&dir.join(p)));
                up = dir.parent();
            }
        }
    }
    out.dedup();
    out
}

/// Extensions the sweep will open looking for a configuration.
///
/// A split Kamailio tree names its fragments whatever its author felt
/// like — `.inc` is the common one, `.m4` is what a templated tree
/// uses — and the root of such a tree need not be a `.cfg` at all.
/// Restricted to `.cfg` the sweep could not see those trees, so no
/// fragment in them ever resolved a root.  This is deliberately a
/// short list rather than "every file": the sweep walks a whole
/// workspace folder, and reading all of it is not a search, it is a
/// scan of the user's disk.
const CONFIG_EXTENSIONS: [&str; 3] = ["cfg", "inc", "m4"];

/// The file-watcher glob for every file the sweep reads as a
/// configuration, built from the same list so the two cannot drift.
pub fn config_watch_glob() -> String {
    format!("**/*.{{{}}}", CONFIG_EXTENSIONS.join(","))
}

/// The file names `client/package.json` gives the Kamailio language.
pub const FILE_NAMES: [&str; 1] = ["kamailio.cfg"];

/// The file name patterns it gives it: one `*` each, for any run of
/// characters.
pub const FILE_NAME_PATTERNS: [&str; 2] = ["kamailio*.cfg", "*.kamailio.cfg"];

/// Is `path` named as a main Kamailio configuration?  Every other
/// `.cfg` in a folder can belong to another program.
pub fn named_as_config(path: &std::path::Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    FILE_NAMES.contains(&name)
        || FILE_NAME_PATTERNS.iter().any(|p| {
            p.split_once('*').is_some_and(|(head, tail)| {
                name.len() >= head.len() + tail.len()
                    && name.starts_with(head)
                    && name.ends_with(tail)
            })
        })
}

/// Whether the sweep should treat `path` as a possible configuration.
fn is_config_candidate(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|x| x.to_str())
        .is_some_and(|x| CONFIG_EXTENSIONS.contains(&x))
}

/// The configuration files sitting DIRECTLY in `dir` — no recursion.
///
/// For looking one level up: a fragment in `inc/` is usually included
/// by a config in the directory above it, and reading that directory's
/// own files is cheap, while walking it recursively could be a scan of
/// `/etc` or worse.
pub fn configs_in_dir(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && is_config_candidate(p))
        .take(200)
        .collect()
}

/// Every configuration file under `roots`, bounded.
///
/// The server scans the client's workspace folders; the CLI scans the
/// directory holding the files it was given.  Same walk, so the two
/// cannot come to different conclusions about which file is part of
/// which — the bound is announced by the caller rather than applied
/// silently.
pub fn scan_configs(roots: &[std::path::PathBuf], limit: usize) -> (Vec<std::path::PathBuf>, bool) {
    let mut out = Vec::new();
    let mut stack: Vec<std::path::PathBuf> = roots.to_vec();
    let mut seen: std::collections::HashSet<std::path::PathBuf> = std::collections::HashSet::new();
    while let Some(dir) = stack.pop() {
        // a directory symlink can point back up the tree
        if !seen.insert(std::fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone())) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in entries.flatten() {
            let path = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            if path.is_dir() {
                stack.push(path);
            } else if is_config_candidate(&path) {
                if out.len() >= limit {
                    return (out, true);
                }
                out.push(path);
            }
        }
    }
    (out, false)
}

/// The most a single config may contribute to an analysis.
///
/// Documented as the per-file include bound, so it belongs to the
/// reading, not to one caller of it.
pub const MAX_CONFIG_BYTES: u64 = 1_048_576;

/// Read a config for analysis: one definition, used by the workspace
/// scan and the include loader alike.
///
/// Two definitions are a disagreement, and this one disagreed twice.
/// The scan read any size and demanded valid UTF-8; the loader capped
/// at 1 MiB and demanded the same.  So an oversized root was FOUND by
/// the scan and then could not be loaded — its routes silently left
/// scope while its fragments still claimed it — and one byte that is
/// not UTF-8, a latin-1 accent in a comment, erased a config from the
/// graph along with every fragment it includes.
///
/// Bytes are decoded lossily on purpose.  A comment nobody will parse
/// is not a reason to lose the file, and the text whose columns are
/// ever REPORTED comes from the editor's own buffer, never from here.
pub fn read_config(path: &std::path::Path) -> Option<String> {
    let md = std::fs::metadata(path).ok()?;
    if !md.is_file() || md.len() > MAX_CONFIG_BYTES {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// The files one config includes DIRECTLY, resolved against it.
///
/// Callers use this to notice that an edit added or removed an
/// include: which file is a fragment of which is the only thing an
/// edit can change about the graph, and it is far cheaper to compare
/// two of these than to rebuild it.
pub fn resolved_includes(path: &std::path::Path, text: &str) -> Vec<std::path::PathBuf> {
    analyze::includes(text)
        .into_iter()
        .map(|inc| graph_target(path, &inc.name, &|p| p.is_file()))
        .collect()
}

/// Where the include graph says a directive in `from` opens; see
/// [`include_target`] with no main config known.
fn graph_target(
    from: &std::path::Path,
    inc: &str,
    exists: &dyn Fn(&std::path::Path) -> bool,
) -> std::path::PathBuf {
    include_target(None, from, inc, exists)
}

/// The file an include directive in `from` opens: the first of
/// [`include_candidates`] that `exists`, else the path beside `from`
/// that Kamailio names when nothing opens.
pub fn include_target(
    root_dir: Option<&std::path::Path>,
    from: &std::path::Path,
    inc: &str,
    exists: &dyn Fn(&std::path::Path) -> bool,
) -> std::path::PathBuf {
    include_candidates(root_dir, from, inc)
        .into_iter()
        .find(|c| exists(c))
        .unwrap_or_else(|| resolve_include(from, inc))
}

/// The workspace's include graph, inverted: for each config, the
/// configs that name it in an `include_file`/`import_file` directive.
///
/// Transitivity needs no traversal to record: every config in the
/// scan contributes its own directives, so a fragment three levels
/// down has the fragment above it as a parent and
/// [`Self::analysis_root`] climbs one edge at a time.
#[derive(Debug, Default, Clone)]
pub struct IncludeGraph {
    parents: std::collections::BTreeMap<std::path::PathBuf, Vec<std::path::PathBuf>>,
}

impl IncludeGraph {
    /// Build from a workspace scan: one `(path, text)` per config.
    pub fn build(configs: &[(std::path::PathBuf, String)]) -> Self {
        let mut parents: std::collections::BTreeMap<std::path::PathBuf, Vec<std::path::PathBuf>> =
            std::collections::BTreeMap::new();
        let scanned: std::collections::HashSet<&std::path::Path> =
            configs.iter().map(|(p, _)| p.as_path()).collect();
        let exists = |p: &std::path::Path| scanned.contains(p) || p.is_file();
        for (path, text) in configs {
            // Only the includes this config demonstrably READS: a
            // conditional the preprocessor may compile out must not
            // make its target look like part of this program.  The
            // closure stays lenient — extra routes in scope is a much
            // smaller wrong than a file claimed by a root that never
            // opens it.
            for inc in analyze::active_includes(text) {
                let entry = parents
                    .entry(graph_target(path, &inc.name, &exists))
                    .or_default();
                if !entry.contains(path) {
                    entry.push(path.clone());
                }
            }
        }
        // sorted so the pick below cannot depend on scan order
        for v in parents.values_mut() {
            v.sort();
        }
        Self { parents }
    }

    /// Whether any scanned config includes `path`: then it is a
    /// fragment, not a program in its own right.
    pub fn is_included(&self, path: &std::path::Path) -> bool {
        self.parents.contains_key(&lexically_normal(path))
    }

    /// The config `path` should be analysed as part of: the top of the
    /// include chain that reaches it, or `None` when nothing includes
    /// it — it is a program in its own right, or the scan never saw
    /// it.
    ///
    /// A fragment reached from more than one root has no single true
    /// answer; the lexicographically first parent is taken at every
    /// step, so the context a fragment is analysed in cannot flicker
    /// as the scan order changes.  A cycle stops the climb at the last
    /// config not already visited.
    pub fn analysis_root(&self, path: &std::path::Path) -> Option<std::path::PathBuf> {
        let mut seen: std::collections::HashSet<std::path::PathBuf> =
            std::collections::HashSet::new();
        // the keys were folded when the graph was built; a caller's
        // path has to be folded the same way or it cannot match
        let path = lexically_normal(path);
        seen.insert(path.clone());
        let mut best: Option<std::path::PathBuf> = None;
        let mut cur = path;
        loop {
            let Some(next) = self.parents.get(&cur).and_then(|v| v.first()) else {
                return best;
            };
            if !seen.insert(next.clone()) {
                return best;
            }
            cur = next.clone();
            best = Some(next.clone());
        }
    }
}

/// The root document plus every transitively included file, loaded via
/// `loader` (which lets callers prefer open editor buffers over disk).
/// Cycle-safe, depth- and count-capped; unloadable files are skipped.
pub fn include_closure(
    root_path: &std::path::Path,
    root_text: &str,
    loader: &dyn Fn(&std::path::Path) -> Option<String>,
) -> Vec<(std::path::PathBuf, String)> {
    include_closure_bounded(root_path, root_text, loader).0
}

/// [`include_closure`], and whether [`MAX_CONFIG_FILES`] left out a
/// file it would otherwise have read: one that exists in a place
/// Kamailio opens it from ([`include_candidates`]). An include past the
/// bound that names no existing file leaves nothing out.
pub fn include_closure_bounded(
    root_path: &std::path::Path,
    root_text: &str,
    loader: &dyn Fn(&std::path::Path) -> Option<String>,
) -> (Vec<(std::path::PathBuf, String)>, bool) {
    let mut out: Vec<(std::path::PathBuf, String)> = Vec::new();
    let mut seen: std::collections::HashSet<std::path::PathBuf> = std::collections::HashSet::new();
    let root_dir = root_path.parent();
    let mut queue: Vec<(std::path::PathBuf, String, usize)> =
        vec![(root_path.to_path_buf(), root_text.to_string(), 0)];
    seen.insert(root_path.to_path_buf());
    let mut truncated = false;
    while let Some((path, text, depth)) = queue.pop() {
        if depth < INCLUDE_MAX_DEPTH {
            for inc in analyze::includes(&text) {
                let full = out.len() + queue.len() + 1 >= MAX_CONFIG_FILES;
                if full && truncated {
                    // already known to be cut short: reading more
                    // files would only say so again
                    continue;
                }
                // the first candidate that opens is the file Kamailio
                // reads, even when it was already visited
                let found = include_candidates(root_dir, &path, &inc.name)
                    .into_iter()
                    .find_map(|c| loader(&c).map(|t| (c, t)));
                let Some((target, t)) = found else {
                    continue;
                };
                if seen.contains(&target) {
                    continue;
                }
                if full {
                    // this file exists and is not read
                    truncated = true;
                    continue;
                }
                seen.insert(target.clone());
                queue.push((target, t, depth + 1));
            }
        }
        out.push((path, text));
    }
    // root first, includes after, in a stable order
    out.sort_by(|a, b| {
        (a.0 != *root_path)
            .cmp(&(b.0 != *root_path))
            .then(a.0.cmp(&b.0))
    });
    (out, truncated)
}

/// The warning a document carries when its include closure stopped at
/// [`MAX_CONFIG_FILES`]: what was not read cannot be checked, and a
/// route defined only there reads as undefined.
pub fn closure_bound_diagnostic() -> AnalyzerDiag {
    AnalyzerDiag {
        line: 0,
        col_start: 0,
        col_end: 0,
        message: format!(
            "the include closure stopped at {MAX_CONFIG_FILES} files: files it includes \
             past that bound are not read, and a route defined only in them is \
             reported as undefined"
        ),
    }
}

/// Can opening `path` change what one of `files` includes?  True when
/// an include in them could name it, whether or not it exists: a file
/// that is gone is in no closure any more.  `root_dir` is the main
/// config's directory.
pub fn could_include(
    root_dir: Option<&std::path::Path>,
    files: &[(std::path::PathBuf, String)],
    path: &std::path::Path,
) -> bool {
    files.iter().any(|(from, text)| {
        analyze::includes(text).iter().any(|inc| {
            include_candidates(root_dir, from, &inc.name)
                .iter()
                .any(|c| c == path)
        })
    })
}

/// Module names loaded anywhere in the closure, deduplicated.
pub fn loaded_modules_multi(files: &[(std::path::PathBuf, String)]) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for (_, text) in files {
        for m in analyze::loaded_modules(text) {
            if seen.insert(m.name.clone()) {
                out.push(m.name);
            }
        }
    }
    out
}

/// Route blocks (with kinds) across the closure, tagged with their
/// file.
pub fn route_blocks_multi(
    files: &[(std::path::PathBuf, String)],
) -> Vec<(std::path::PathBuf, analyze::Block)> {
    files
        .iter()
        .flat_map(|(p, text)| {
            analyze::route_blocks(text)
                .into_iter()
                .map(move |b| (p.clone(), b))
        })
        .collect()
}

/// Route definitions across the closure, tagged with their file.
pub fn route_defs_multi(
    files: &[(std::path::PathBuf, String)],
) -> Vec<(std::path::PathBuf, Located)> {
    files
        .iter()
        .flat_map(|(p, text)| {
            analyze::route_defs(text)
                .into_iter()
                .map(move |l| (p.clone(), l))
        })
        .collect()
}

/// A fast analyzer-side diagnostic (no `kamailio -c` involved).
#[derive(Debug, Clone, PartialEq)]
pub struct AnalyzerDiag {
    /// 0-based line in the CURRENT file.
    pub line: u32,
    /// 0-based start byte column.
    pub col_start: u32,
    /// 0-based end byte column (exclusive).
    pub col_end: u32,
    /// Human-readable message.
    pub message: String,
}

/// How an edit moved the lines of a document: the lines before the
/// first difference stay, those after the last one shift.
pub struct LineShift {
    /// Lines the two texts share from the top.
    same: u32,
    /// The first line of the old text after the last difference.
    resume: u32,
    /// What the shift adds to a line number.
    by: i64,
}

impl LineShift {
    /// Compare a document before and after an edit.
    pub fn between(old: &str, new: &str) -> Self {
        let (o, n): (Vec<&str>, Vec<&str>) = (old.split('\n').collect(), new.split('\n').collect());
        let shorter = o.len().min(n.len());
        let same = (0..shorter).take_while(|&i| o[i] == n[i]).count();
        let tail = (0..shorter - same)
            .take_while(|&i| o[o.len() - 1 - i] == n[n.len() - 1 - i])
            .count();
        LineShift {
            same: same as u32,
            resume: (o.len() - tail) as u32,
            by: n.len() as i64 - o.len() as i64,
        }
    }

    /// Where the lines `start..=end` of the old text are now, or None
    /// when the edit touched them.
    pub fn apply(&self, start: u32, end: u32) -> Option<(u32, u32)> {
        if end < self.same {
            return Some((start, end));
        }
        let moved = |line: u32| u32::try_from(i64::from(line) + self.by).ok();
        (start >= self.resume)
            .then(|| moved(start).zip(moved(end)))
            .flatten()
    }
}

/// Does this define replace text inside quotes too?  A `#!substdef` is
/// also a `#!subst`, which cfg.lex applies to strings (6.1.5:1332 and
/// 1362, `pp_subst_run`); any other define replaces only an ID token.
fn replaces_strings(d: &analyze::Define) -> bool {
    d.directive.starts_with("substdef")
}

/// The `#!define`s of a closure, as they apply to route names.
struct Bindings {
    /// What replaces a bare name.
    bare: std::collections::HashMap<String, String>,
    /// What replaces a name in quotes.
    quoted: std::collections::HashMap<String, String>,
}

impl Bindings {
    fn new(files: &[(std::path::PathBuf, String)]) -> Self {
        Bindings {
            bare: define_map(files, &|_| true),
            quoted: define_map(files, &replaces_strings),
        }
    }

    /// The name after `#!define`s; empty for a define with no value.
    fn expand(&self, name: &str, quoted: bool) -> String {
        expand_define(name, if quoted { &self.quoted } else { &self.bare })
    }

    /// The name of the route a block defines; as written when a define
    /// leaves nothing of it.
    fn definition(&self, b: &analyze::Block) -> String {
        let name = self.expand(&b.name, b.quoted);
        if name.is_empty() {
            b.name.clone()
        } else {
            name
        }
    }

    /// Does the block define route `name`?
    fn defines(&self, b: &analyze::Block, name: &str) -> bool {
        !b.name.is_empty() && self.definition(b) == name
    }
}

/// The `#!define` bindings of a closure, applied in reading order the
/// way `pp_define` in cfg.lex applies them: `#!trydef` keeps a value
/// already there, `#!redefine` replaces it, and a plain `#!define` of
/// a bound name is an error the checker reports, so the first value
/// stands.  A value wrapped in one pair of quotes is the text inside
/// them: `#!define R "MYROUTE"` makes `route(R)` call `route[MYROUTE]`.
/// Only the defines `counts` accepts are read.
fn define_map(
    files: &[(std::path::PathBuf, String)],
    counts: &dyn Fn(&analyze::Define) -> bool,
) -> std::collections::HashMap<String, String> {
    let mut map = std::collections::HashMap::new();
    let all = files.iter().flat_map(|(_, t)| analyze::defines(t));
    for d in all.filter(|d| counts(d)) {
        let value = unquote(&d.value).to_string();
        if matches!(d.directive.as_str(), "redefine" | "redef") {
            map.insert(d.name, value);
        } else {
            map.entry(d.name).or_insert(value);
        }
    }
    map
}

/// `s` without one pair of matching surrounding quotes, if it has them.
fn unquote(s: &str) -> &str {
    for q in ['"', '\''] {
        if s.len() >= 2 && s.starts_with(q) && s.ends_with(q) {
            return &s[1..s.len() - 1];
        }
    }
    s
}

/// Expand a name through the `#!define` table.
///
/// The preprocessor substitutes textually and a definition may name
/// another definition, so the chain is followed — but only so far: a
/// circular pair (`#!define A B` / `#!define B A`) is legal text and
/// must terminate rather than spin.
fn expand_define(name: &str, defines: &std::collections::HashMap<String, String>) -> String {
    let mut cur = name.to_string();
    for _ in 0..8 {
        match defines.get(&cur) {
            Some(v) => cur = v.clone(),
            None => break,
        }
    }
    cur
}

/// Which lines of a closure's files can be read in one run.  Built as
/// far as it is asked: most closures have no name defined twice.
struct ReadTogether<'a> {
    files: &'a [(std::path::PathBuf, String)],
    conditions: Vec<std::cell::OnceCell<analyze::Conditions>>,
    /// Per file, the directives that include it: file and line.
    sites: std::cell::OnceCell<Vec<Vec<(usize, u32)>>>,
    /// Per file, the names it `#!define`s.
    defined: std::cell::OnceCell<Vec<std::collections::HashSet<String>>>,
}

impl<'a> ReadTogether<'a> {
    /// The most ways to reach one file that are compared; past it the
    /// rest are taken to be like these.
    const MAX_CHAINS: usize = 16;

    fn new(files: &'a [(std::path::PathBuf, String)]) -> Self {
        ReadTogether {
            files,
            conditions: files.iter().map(|_| Default::default()).collect(),
            sites: Default::default(),
            defined: Default::default(),
        }
    }

    fn sites(&self) -> &[Vec<(usize, u32)>] {
        self.sites.get_or_init(|| {
            let index: std::collections::HashMap<&std::path::Path, usize> = self
                .files
                .iter()
                .enumerate()
                .map(|(i, (p, _))| (p.as_path(), i))
                .collect();
            let mut sites = vec![Vec::new(); self.files.len()];
            for (from, (path, text)) in self.files.iter().enumerate() {
                for l in analyze::include_links(text) {
                    let target = include_candidates(None, path, &l.path)
                        .iter()
                        .find_map(|c| index.get(c.as_path()).copied());
                    if let Some(target) = target {
                        sites[target].push((from, l.dir_line));
                    }
                }
            }
            sites
        })
    }

    /// Every way to `at`: the place, the directive that includes its
    /// file, the one that includes that file, and so on.
    fn chains(&self, at: (usize, u32)) -> Vec<Vec<(usize, u32)>> {
        let mut done = Vec::new();
        let mut open = vec![vec![at]];
        while let Some(chain) = open.pop() {
            if done.len() == Self::MAX_CHAINS {
                break;
            }
            let (file, _) = chain[chain.len() - 1];
            let before = open.len();
            for site in &self.sites()[file] {
                if !chain.iter().any(|(f, _)| *f == site.0) {
                    let mut longer = chain.clone();
                    longer.push(*site);
                    open.push(longer);
                }
            }
            if open.len() == before {
                done.push(chain);
            }
        }
        done
    }

    /// Can two lines of file `file` never both be read?
    fn exclusive_in(&self, file: usize, a: u32, b: u32) -> bool {
        let elsewhere = |symbol: &str| {
            let defined = self.defined.get_or_init(|| {
                self.files
                    .iter()
                    .map(|(_, t)| analyze::defines(t).into_iter().map(|d| d.name).collect())
                    .collect()
            });
            defined
                .iter()
                .enumerate()
                .any(|(i, names)| i != file && names.contains(symbol))
        };
        self.conditions[file]
            .get_or_init(|| analyze::Conditions::new(&self.files[file].1))
            .exclusive(a, b, &elsewhere)
    }

    /// Can two places, each a file and a line, never both be read?
    /// Every way to the one has to part from every way to the other in
    /// a conditional of some file they share.
    fn exclusive(&self, a: (usize, u32), b: (usize, u32)) -> bool {
        if a.0 == b.0 {
            return self.exclusive_in(a.0, a.1, b.1);
        }
        let others = self.chains(b);
        self.chains(a).iter().all(|x| {
            others.iter().all(|y| {
                x.iter()
                    .any(|&(f, l)| y.iter().any(|&(g, m)| f == g && self.exclusive_in(f, l, m)))
            })
        })
    }
}

/// Analyzer diagnostics for `text` (the file at `path`): `route(x)`
/// calls whose target is defined nowhere in the include closure, and
/// duplicate route definitions (every occurrence in the file after the
/// first, and any that another file repeats).  Only positions in the
/// current file are reported.
pub fn analyzer_diagnostics(
    path: &std::path::Path,
    text: &str,
    loader: &dyn Fn(&std::path::Path) -> Option<String>,
) -> Vec<AnalyzerDiag> {
    let files = include_closure(path, text, loader);
    analyzer_diagnostics_in_closure(&files, path, text)
}

/// [`analyzer_diagnostics`] against a closure the caller already has.
///
/// The closure is the unit of truth and it need not be rooted at
/// `path`: an included FRAGMENT is analysed in the closure of its
/// root, which is the only context in which the routes its parent
/// defines exist.  Reported positions still come from `text` and
/// belong to `path` alone.
pub fn analyzer_diagnostics_in_closure(
    files: &[(std::path::PathBuf, String)],
    path: &std::path::Path,
    text: &str,
) -> Vec<AnalyzerDiag> {
    // `#!define` bindings from the whole closure: the preprocessor
    // expands a bare route name before the parser ever sees it, in a
    // definition as in a call
    let bindings = Bindings::new(files);
    // where each name is defined, PER KIND (cross-kind same-name
    // configs are legal), as file index and line
    let mut defined: std::collections::HashMap<(String, String), Vec<(usize, u32)>> =
        std::collections::HashMap::new();
    let mut own: Vec<(usize, analyze::Block)> = Vec::new();
    for (i, (p, t)) in files.iter().enumerate() {
        for b in analyze::route_blocks(t) {
            if b.name.is_empty() {
                continue;
            }
            defined
                .entry((b.kind.clone(), bindings.definition(&b)))
                .or_default()
                .push((i, b.line));
            if p == path {
                own.push((i, b));
            }
        }
    }
    let lines = Lines::new(text);
    let mut out = Vec::new();
    for r in analyze::route_refs(text) {
        // route(N) is a runtime rval expression (index/name dispatch):
        // purely numeric refs never warn
        if r.name.is_empty() || r.name.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let quoted = analyze::is_quoted(text, &lines, r.line, r.col);
        let expanded = bindings.expand(&r.name, quoted);
        let via_define = expanded != r.name;
        // a bare `#!define NAME` expands to nothing: the result is
        // `route()`, which the real parser rejects — not ours to call
        if expanded.is_empty() || expanded.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        // route(x) invokes only the MAIN table: route[x] blocks
        // (kamailio keeps per-kind tables; failure_route[x] does not
        // satisfy it)
        let key = ("route".to_string(), expanded);
        if !defined.contains_key(&key) {
            let expanded = key.1;
            out.push(AnalyzerDiag {
                line: r.line,
                col_start: r.col,
                col_end: r.col + r.name.len() as u32,
                message: if via_define {
                    format!(
                        "route '{}' expands to '{expanded}', which is not defined here or in included files",
                        r.name
                    )
                } else {
                    format!(
                        "route '{}' is not defined here or in included files",
                        r.name
                    )
                },
            });
        }
    }
    // Definitions the run can read both of are a `duplicate route`.  In
    // one file the first is not flagged; which of two files is read
    // first the other file decides, so each flags its own.
    let together = ReadTogether::new(files);
    for (at, b) in own {
        let here = (at, b.line);
        let clash = defined[&(b.kind.clone(), bindings.definition(&b))]
            .iter()
            .filter(|(file, line)| *file != at || *line < b.line)
            .find(|&&other| !together.exclusive(here, other));
        if let Some(&(file, _)) = clash {
            let mut message = format!("{} '{}' is defined more than once", b.kind, b.name);
            if file != at {
                message.push_str(&format!(", also in {}", files[file].0.display()));
            }
            out.push(AnalyzerDiag {
                line: b.line,
                col_start: b.col,
                col_end: b.col + 1,
                message,
            });
        }
    }
    out.sort_by_key(|d| (d.line, d.col_start));
    out
}

/// The clause naming other supported releases that export this
/// parameter, or nothing when there are none.
///
/// Only meaningful for the built-in catalogue: a configured source
/// tree is one release by construction, and this server knows no
/// others to compare it against.
fn elsewhere(origin: &catalog::CatalogOrigin, module: &str, param: &str) -> String {
    let catalog::CatalogOrigin::BuiltIn(current) = origin else {
        return String::new();
    };
    let others: Vec<String> = catalog::builtin_versioned()
        .versions_with_param(module, param)
        .into_iter()
        .filter(|v| v != current)
        .collect();
    if others.is_empty() {
        return String::new();
    }
    format!(" — it exists in {}", others.join(", "))
}

/// Catalog-pinned validation: flag `modparam("m", "p", ...)` where
/// the configured source tree documents module `m` but no parameter
/// `p`.  Version-exact by construction — the catalog IS the user's
/// pinned tree; unknown modules, and modules whose documentation was
/// never harvested, stay silent (the catalog may simply not cover
/// them).  Doc-derived, so kept separate from the
/// grammar-derived [`analyzer_diagnostics`] (and from the G1
/// differential gate, which proves the GRAMMAR model only).
pub fn catalog_diagnostics(
    catalog: &[ModuleDoc],
    origin: &catalog::CatalogOrigin,
    text: &str,
) -> Vec<AnalyzerDiag> {
    if catalog.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for call in analyze::modparam_calls(text) {
        let Some(m) = catalog.iter().find(|m| m.name == call.module) else {
            continue;
        };
        // A module the harvester read NOTHING from documents
        // nothing, and an empty list is then no evidence that a
        // parameter does not exist.  A module with functions but no
        // parameters WAS read, and really exports none — `textops` is
        // that, and setting one of its parameters is an error.
        if m.params.is_empty() && m.functions.is_empty() {
            continue;
        }
        if m.params.iter().any(|p| p.name == call.param) {
            continue;
        }
        out.push(AnalyzerDiag {
            line: call.line,
            col_start: call.col,
            col_end: call.col + call.param.len() as u32,
            // Name the catalogue, and say when the name exists in
            // another supported release. A parameter absent from the
            // release in use but present in a neighbouring one is
            // almost never a typo — it is a version mismatch, and
            // that is a different thing for the reader to go and do.
            message: format!(
                "parameter '{}' is not exported by module '{}' in {}{}",
                call.param,
                call.module,
                origin.describe(),
                elsewhere(origin, &call.module, &call.param)
            ),
        });
    }
    out
}

/// Semantic-token categories the server emits.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SemKind {
    /// A route name at a definition or call site (legend index 0).
    RouteName,
    /// A pseudo-variable (legend index 1).
    Pvar,
}

/// One semantic span, in BYTE columns on its line.
#[derive(Debug, Clone, PartialEq)]
pub struct SemSpan {
    /// 0-based line.
    pub line: u32,
    /// 0-based start byte column.
    pub col: u32,
    /// Byte length.
    pub len: u32,
    /// Category.
    pub kind: SemKind,
}

/// Semantic spans for a document: route names (definitions and call
/// sites) and pseudo-variables.  Pvars inside strings count — both
/// quote styles yield the same STRING token (cfg.lex STRING1/STRING2,
/// lines 1299-1316) and modules interpolate the value at fixup;
/// comments and `#!`/`!!` directives never contribute.
pub fn semantic_spans(text: &str) -> Vec<SemSpan> {
    let mut out = Vec::new();
    for b in analyze::route_blocks(text) {
        if !b.name.is_empty() {
            out.push(SemSpan {
                line: b.name_line,
                col: b.name_col,
                len: b.name.len() as u32,
                kind: SemKind::RouteName,
            });
        }
    }
    for r in analyze::route_refs(text) {
        out.push(SemSpan {
            line: r.line,
            col: r.col,
            len: r.name.len() as u32,
            kind: SemKind::RouteName,
        });
    }
    for (line, col, len) in analyze::pvars(text) {
        out.push(SemSpan {
            line,
            col,
            len,
            kind: SemKind::Pvar,
        });
    }
    out.sort_by_key(|s| (s.line, s.col));
    out.dedup_by_key(|s| (s.line, s.col));
    out
}

/// LSP semanticTokens/full data: delta-encoded quintuples with
/// UTF-16 columns and lengths.
pub fn encode_semantic_tokens(text: &str) -> Vec<u32> {
    encode_spans(text, &semantic_spans(text))
}

/// LSP semanticTokens/range data: the document's spans whose START
/// position falls inside `[start, end)` (positions as LSP UTF-16
/// (line, character) pairs), delta-encoded from a fresh origin — per
/// the LSP spec the first token's deltas are document-absolute, so a
/// range result stands alone.
pub fn encode_semantic_tokens_range(text: &str, start: (u32, u32), end: (u32, u32)) -> Vec<u32> {
    encode_semantic_tokens_range_from(text, &semantic_spans(text), start, end)
}

/// [`encode_semantic_tokens_range`] over prebuilt spans (the
/// memoized path).
pub fn encode_semantic_tokens_range_from(
    text: &str,
    spans: &[SemSpan],
    start: (u32, u32),
    end: (u32, u32),
) -> Vec<u32> {
    let lines: Vec<&str> = text.lines().collect();
    let spans: Vec<SemSpan> = spans
        .iter()
        .filter(|s| {
            let Some(line) = lines.get(s.line as usize) else {
                return false;
            };
            let col = analyze::byte_to_utf16(line, s.col as usize);
            (s.line, col) >= start && (s.line, col) < end
        })
        .cloned()
        .collect();
    encode_spans(text, &spans)
}

/// Delta-encode `spans` (sorted) against `text`.
pub fn encode_spans(text: &str, spans: &[SemSpan]) -> Vec<u32> {
    let lines: Vec<&str> = text.lines().collect();
    let mut data = Vec::new();
    let (mut prev_line, mut prev_start) = (0u32, 0u32);
    for s in spans {
        let Some(line) = lines.get(s.line as usize) else {
            continue;
        };
        let start = analyze::byte_to_utf16(line, s.col as usize);
        let end = analyze::byte_to_utf16(line, (s.col + s.len) as usize);
        let delta_line = s.line - prev_line;
        let delta_start = if delta_line == 0 {
            start - prev_start
        } else {
            start
        };
        data.extend_from_slice(&[
            delta_line,
            delta_start,
            end - start,
            match s.kind {
                SemKind::RouteName => 0,
                SemKind::Pvar => 1,
            },
            0,
        ]);
        prev_line = s.line;
        prev_start = start;
    }
    data
}

/// One quick-fix: a single text insertion with a title.
#[derive(Debug, Clone, PartialEq)]
pub struct QuickFix {
    /// Human-readable action title.
    pub title: String,
    /// 0-based insertion line.
    pub line: u32,
    /// 0-based insertion column.
    pub col: u32,
    /// Text to insert.
    pub insert: String,
}

static_regex!(re_call_ident, r"([A-Za-z_][A-Za-z0-9_]*)\s*\(");
static_regex!(
    re_undefined_route,
    r"route '([A-Za-z0-9_.:-]+)' is not defined"
);

/// The function name called at/near byte column `col` on `line_text`:
/// kamailio's "unknown command, missing loadmodule?" names no
/// function and positions at the call's CLOSING paren (captured live,
/// 2026-08-20), so the identifier is recovered from the line — the
/// last `ident(` starting before the column, else the last on the
/// line.
fn called_function_at(line_text: &str, col: u32) -> Option<String> {
    let mut best: Option<String> = None;
    for c in re_call_ident().captures_iter(line_text) {
        let m = c.get(1).expect("group 1, the name, is not optional");
        if m.start() <= col as usize || best.is_none() {
            best = Some(m.as_str().to_string());
        }
    }
    best
}

/// Quick fixes for a diagnostic `message` positioned at 0-based
/// (`line`, `col`) in `doc`:
/// - `unknown command, missing loadmodule?` → load the module that
///   exports the function called at that position (one action per
///   exporting module, skipped when already loaded), after the last
///   `loadmodule` outside every conditional;
/// - `route 'x' is not defined` → append a `route[x]` stub (with an
///   `exit;` body — empty route bodies are not valid kamailio).
pub fn quick_fixes(
    catalog: &[ModuleDoc],
    doc: &str,
    message: &str,
    line: u32,
    col: u32,
) -> Vec<QuickFix> {
    let mut out = Vec::new();
    let eol = line_ending(doc);
    if message.contains("unknown command") {
        let line_text = doc.lines().nth(line as usize).unwrap_or("");
        if let Some(f) = called_function_at(line_text, col) {
            let loaded: Vec<String> = analyze::loaded_modules(doc)
                .into_iter()
                .map(|m| m.name)
                .collect();
            let insert_line = load_insertion_line(doc);
            for m in catalog {
                if loaded.contains(&m.name) || !m.functions.iter().any(|x| x.name == f) {
                    continue;
                }
                out.push(QuickFix {
                    title: format!("Load module '{}' (exports {f})", m.name),
                    line: insert_line,
                    col: 0,
                    insert: format!("loadmodule \"{}.so\"{eol}", m.name),
                });
            }
        }
    }
    if let Some(c) = re_undefined_route().captures(message) {
        let name = &c[1];
        out.push(QuickFix {
            title: format!("Create route[{name}]"),
            line: doc.lines().count() as u32,
            col: 0,
            insert: format!("{eol}route[{name}] {{{eol}\texit;{eol}}}{eol}"),
        });
    }
    out
}

/// The line a new `loadmodule` goes on: after the last one that every
/// run reads, else after the conditional the last one is in, else the
/// first line.
fn load_insertion_line(doc: &str) -> u32 {
    let conditions = analyze::Conditions::new(doc);
    let loads = analyze::loadmodule_statements(doc);
    let always = loads
        .iter()
        .rev()
        .find(|s| conditions.always_read(s.module.line));
    match (always, loads.last()) {
        (Some(s), _) => Lines::new(doc).line_col(s.end).0 + 1,
        (None, Some(s)) => conditions.after_conditional(s.module.line),
        (None, None) => 0,
    }
}

/// Resolve the kamailio binary used for `-c` diagnostics.
///
/// Order: explicit initializationOption, then environment, then a
/// bare PATH lookup.  An EXPLICIT empty string (option or env)
/// disables diagnostics entirely — required so a user can opt out of
/// running `kamailio -c` (which dlopens the cfg's modules) on files
/// they do not trust.
pub fn resolve_bin(option: Option<&str>, env: Option<String>) -> Option<String> {
    match option {
        Some("") => None,
        Some(s) => Some(s.to_string()),
        None => match env {
            Some(e) if e.is_empty() => None,
            Some(e) => Some(e),
            None => Some("kamailio".to_string()),
        },
    }
}

/// Does a diagnostic reported for `diag_file` belong to the file we
/// checked?  Exact path match, or same basename (tolerates symlinked
/// spellings like /tmp vs /private/tmp); an empty `diag_file` is the
/// parser's global fallback and always attaches.
pub fn diag_matches_file(diag_file: &str, checked: &std::path::Path) -> bool {
    if diag_file.is_empty() {
        return true;
    }
    let diag_path = std::path::Path::new(diag_file);
    if diag_path == checked {
        return true;
    }
    // when both paths exist, canonical identity DECIDES: symlinked
    // spellings of one file match, and an included file that merely
    // shares the basename does not cross-attach
    if let (Ok(a), Ok(b)) = (
        std::fs::canonicalize(diag_path),
        std::fs::canonicalize(checked),
    ) {
        return a == b;
    }
    // otherwise (path gone, e.g. parser echoing a deleted temp file):
    // basename is the best remaining signal
    match (diag_path.file_name(), checked.file_name()) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

/// Resolve the `kamailio -c` run timeout: explicit option (ms) wins,
/// then `KAMAILIO_LSP_CHECK_TIMEOUT_MS`, then 10 seconds.  Clamped to
/// at least 1ms.
pub fn resolve_timeout(option_ms: Option<u64>, env: Option<String>) -> std::time::Duration {
    let ms = option_ms
        .or_else(|| env.and_then(|v| v.parse::<u64>().ok()))
        .unwrap_or(10_000);
    std::time::Duration::from_millis(ms.max(1))
}

/// [`completions`] plus core-language items: core functions and core
/// parameters in code position, and pseudo-variables when the cursor
/// follows a `$`.
pub fn completions_with_core(
    catalog: &[ModuleDoc],
    core: &crate::catalog::CoreDocs,
    doc: &str,
    line_prefix: &str,
) -> Vec<Comp> {
    let files = [(std::path::PathBuf::new(), doc.to_string())];
    let in_string = analyze::in_string(line_prefix, line_prefix.len());
    completions_with_core_files(catalog, core, &files, line_prefix, in_string)
}

/// If the cursor sits in a pseudo-variable context (`$` plus an
/// alphanumeric/`.`/`_` tail reaching the cursor), the byte length of
/// the `$`-prefixed token to replace.
pub fn pvar_tail(line_prefix: &str) -> Option<usize> {
    let (_, tail) = line_prefix.rsplit_once('$')?;
    tail.chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_')
        .then_some(1 + tail.len())
}

/// Collapse duplicate labels, keeping the most informative kind
/// (Define > Function > Param > Route > Module > Keyword); ties keep
/// the first occurrence (loaded-module items precede core items).
///
/// A preprocessor symbol outranks everything: the substitution
/// happens before the parser sees the name, so if a define shadows a
/// module symbol the define is what the config actually means.
fn dedup_completions(items: Vec<Comp>) -> Vec<Comp> {
    fn rank(k: &CompKind) -> u8 {
        match k {
            CompKind::Define => 5,
            CompKind::Function => 4,
            CompKind::Param => 3,
            CompKind::Route => 2,
            CompKind::Module => 1,
            // paths are never mixed with code items
            CompKind::Keyword | CompKind::File | CompKind::Folder => 0,
        }
    }
    let mut best: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut out: Vec<Option<Comp>> = Vec::with_capacity(items.len());
    for c in items {
        match best.get(&c.label) {
            Some(&i) => {
                let kept = out[i]
                    .as_ref()
                    .expect("best names only slots that hold a completion");
                // On equal rank the documented one wins.  `exit` is
                // offered twice — once as a bare keyword, once from
                // the core docs — and both are keywords, so without
                // this the doc-less one survives purely by arriving
                // first and hover comes back empty.
                let better = rank(&c.kind) > rank(&kept.kind)
                    || (rank(&c.kind) == rank(&kept.kind)
                        && kept.doc.is_empty()
                        && !c.doc.is_empty());
                if better {
                    out[i] = Some(c);
                }
            }
            None => {
                best.insert(c.label.clone(), out.len());
                out.push(Some(c));
            }
        }
    }
    out.into_iter().flatten().collect()
}

/// Whether `text` opens a `listen =` statement — the space-separated
/// form, which takes `advertise`, `name` and `virtual`.
fn opens_a_listen_statement(text: &str) -> bool {
    let t = text.trim_start();
    t.strip_prefix("listen")
        .is_some_and(|r| r.trim_start().starts_with('='))
}

/// Whether line `line` of `doc` sits inside a `socket = { ... }`
/// block — the structured form, a different set of names in
/// `attr = value;` shape.
fn inside_a_socket_block(doc: &str, line: u32) -> bool {
    let opens_here = |l: &str| {
        l.trim_start()
            .strip_prefix("socket")
            .is_some_and(|r| r.trim_start().starts_with('='))
            && l.contains('{')
    };
    let mut depth = 0usize;
    for (n, l) in doc.lines().enumerate() {
        if n as u32 == line {
            // the opener's own line counts: `socket = { bind = …`
            // puts an attribute on the same line as the brace, and
            // asking only about the state BEFORE the line answered
            // nothing for it
            return depth > 0 || opens_here(l);
        }
        if depth == 0 {
            if opens_here(l) {
                // count the opener's OWN braces: written on one line,
                // `socket = { bind = …; }` opens and closes here, and
                // treating it as open left every later line in the
                // file reading as socket syntax
                depth = l
                    .matches('{')
                    .count()
                    .saturating_sub(l.matches('}').count());
            }
            continue;
        }
        depth += l.matches('{').count();
        depth = depth.saturating_sub(l.matches('}').count());
    }
    false
}

/// The call the cursor sits in: the function named before the open
/// parenthesis, which argument the cursor is in, and whether it is
/// inside a string literal.
///
/// Both signature help and the enumerated-argument offers need this
/// walk, and they must agree about what argument the cursor is in —
/// two walks would be two answers.
pub struct CallSite {
    /// The identifier before the open parenthesis.
    pub name: String,
    /// Zero-based argument index: the commas seen at this depth.
    pub arg: u32,
    /// The cursor is inside a string literal.
    pub in_string: bool,
}

/// The innermost call the cursor sits in, or `None` outside one.
///
/// Strings follow `cfg.lex`: `"` opens STRING1, where a backslash
/// escapes the next character, and `'` opens STRING2, which ends at
/// the next `'` and has no escapes.
pub fn call_site(line_prefix: &str) -> Option<CallSite> {
    let b = line_prefix.as_bytes();
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let mut stack: Vec<(String, u32)> = Vec::new();
    let mut quote: Option<u8> = None;
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if let Some(q) = quote {
            if q == b'"' && c == b'\\' {
                i += 2;
                continue;
            }
            if c == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match c {
            b'"' | b'\'' => quote = Some(c),
            b'#' => break,
            b'(' => {
                let mut e = i;
                while e > 0 && (b[e - 1] as char).is_whitespace() {
                    e -= 1;
                }
                let mut st = e;
                while st > 0 && word(b[st - 1]) {
                    st -= 1;
                }
                let ident = std::str::from_utf8(&b[st..e]).unwrap_or("").to_string();
                stack.push((ident, 0));
            }
            b')' => {
                stack.pop();
            }
            b',' => {
                if let Some(top) = stack.last_mut() {
                    top.1 += 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    let (name, arg) = stack.pop()?;
    Some(CallSite {
        name,
        arg,
        in_string: quote.is_some(),
    })
}

/// The offers for an argument whose value is one of a fixed set the
/// server's own C fixup recognises.
///
/// The parameter is fixed up as a string, so `xlog(L_INFO, ...)` does
/// not reach the level parser: the quotes belong to the completion.
/// When the reader has already typed the opening quote, adding
/// another pair would give `""L_INFO"`, so the bare form is offered
/// there instead.
fn enumerated_argument(core: &crate::catalog::CoreDocs, line_prefix: &str) -> Option<Vec<Comp>> {
    let site = call_site(line_prefix)?;
    if !LEVEL_ARGUMENTS
        .iter()
        .any(|(f, a)| *f == site.name && *a == site.arg)
    {
        return None;
    }
    Some(
        core.log_levels
            .iter()
            .map(|l| Comp {
                label: if site.in_string {
                    l.clone()
                } else {
                    format!("\"{l}\"")
                },
                detail: "log level".into(),
                doc: String::new(),
                kind: CompKind::Keyword,
            })
            .collect(),
    )
}

/// Which argument of which call is a log level, from the xlog
/// module's `cmd_export_t` table: the rows whose fixup reaches the
/// level parser at parameter 1. `xdbg`, `xinfo`, `xerr` and the rest
/// carry their level in their NAME and take a format alone.
///
/// The three-argument `xlog(facility, level, format)` form puts the
/// level second; it is not offered there, because at completion time
/// the arity is not yet decided and the two-argument form is what a
/// configuration is written with.
const LEVEL_ARGUMENTS: &[(&str, u32)] = &[("xlog", 0), ("xlogl", 0), ("xlogm", 0)];

/// The signature under the cursor: the innermost UNCLOSED call in
/// `line_prefix` resolved against the functions of the `loaded` modules
/// first, then any module's, then core functions.  Returns (signature,
/// doc, active-parameter index); commas inside strings do not advance
/// the index and a `#` comment ends the scan.
pub fn signature_at(
    catalog: &[ModuleDoc],
    core: &crate::catalog::CoreDocs,
    loaded: &[String],
    line_prefix: &str,
) -> Option<(String, String, u32)> {
    let CallSite {
        name, arg: commas, ..
    } = call_site(line_prefix)?;
    if name.is_empty() {
        return None;
    }
    let ordered = catalog
        .iter()
        .filter(|m| loaded.contains(&m.name))
        .chain(catalog.iter().filter(|m| !loaded.contains(&m.name)));
    for m in ordered {
        if let Some(f) = m.functions.iter().find(|f| f.name == name) {
            return Some((f.detail.clone(), f.doc.clone(), commas));
        }
    }
    core.functions
        .iter()
        .find(|f| f.name == name)
        .map(|f| (f.detail.clone(), f.doc.clone(), commas))
}

/// Split a signature's parameter list on its commas; those inside
/// nested parentheses or quoted strings (double or single) do not
/// split.  Square brackets mark optional parameters and are not part of
/// them: `save(domain, [, flags [, uri]])` has three.  Empty pieces are
/// dropped.
pub fn split_params(sig: &str) -> Vec<String> {
    bracketed_params(sig)
        .into_iter()
        .map(|(p, _)| p.to_string())
        .collect()
}

/// [`split_params`], each with how many square brackets it is in.
fn bracketed_params(sig: &str) -> Vec<(&str, i32)> {
    let Some(open) = sig.find('(') else {
        return Vec::new();
    };
    let Some(close) = sig.rfind(')') else {
        return Vec::new();
    };
    if open + 1 >= close {
        return Vec::new();
    }
    let inner = &sig[open + 1..close];
    let mut out = Vec::new();
    let mut parens = 0i32;
    let mut brackets = 0i32;
    let mut in_str: Option<u8> = None;
    let mut start = 0usize;
    // the bracket depth at the first character of the piece's name
    let mut depth = None;
    let mut push = |piece: &'_ std::ops::Range<usize>, depth: Option<i32>| {
        let p = inner[piece.clone()]
            .trim_start_matches(|c: char| matches!(c, '[' | ']') || c.is_whitespace());
        let mut p = p.trim_end_matches(|c: char| c == '[' || c.is_whitespace());
        // a `]` that closes a bracket opened before the piece
        while p.ends_with(']') && p.matches(']').count() > p.matches('[').count() {
            p = p[..p.len() - 1].trim_end();
        }
        if let Some(depth) = depth.filter(|_| !p.is_empty()) {
            out.push((p, depth));
        }
    };
    let b = inner.as_bytes();
    for (i, &c) in b.iter().enumerate() {
        if !matches!(c, b'[' | b']' | b',') && !c.is_ascii_whitespace() {
            depth.get_or_insert(brackets);
        }
        match in_str {
            Some(q) => {
                if c == q {
                    in_str = None;
                }
            }
            None => match c {
                b'"' | b'\'' => in_str = Some(c),
                b'(' => parens += 1,
                b')' => parens -= 1,
                b'[' => brackets += 1,
                b']' => brackets -= 1,
                b',' if parens == 0 => {
                    push(&(start..i), depth.take());
                    start = i + 1;
                }
                _ => {}
            },
        }
    }
    push(&(start..inner.len()), depth);
    out
}

/// Where the hovered word sits, when the syntax decides the answer on
/// its own rather than leaving it to precedence.
///
/// A global `log_level=2` and `modparam("acc", "log_level",
/// 2)` are two different things that share a name, and the config says
/// which one you are looking at.  Resolving by precedence answers the
/// question the text already answered: with acc loaded, the
/// global assignment hovered as the module's parameter.
enum HoverSite {
    /// The parameter-name argument of `modparam("m", "p", ...)`: the
    /// module named in the call decides, not the loaded set.
    Modparam(String),
    /// A bare `name = value` statement — a core global.  Inside a
    /// route, assignment targets are pseudo-variables, which are not
    /// bare words, so this form is unambiguous.
    Global,
    /// Anywhere else: a call, an operand, a module name.
    Other,
}

fn hover_site(doc: &str, word: &str, line: u32, col: u32) -> HoverSite {
    if let Some(c) = analyze::modparam_calls(doc).into_iter().find(|c| {
        c.line == line && c.param == word && col >= c.col && col < c.col + c.param.len() as u32
    }) {
        return HoverSite::Modparam(c.module);
    }
    let Some(text) = doc.lines().nth(line as usize) else {
        return HoverSite::Other;
    };
    let lead = (text.len() - text.trim_start().len()) as u32;
    let rest = text.trim_start();
    let starts_here = col >= lead && col < lead + word.len() as u32;
    if starts_here && rest.starts_with(word) && rest[word.len()..].trim_start().starts_with('=') {
        return HoverSite::Global;
    }
    HoverSite::Other
}

/// [`hover_markdown_with_core`], with the syntax consulted first.
pub fn hover_markdown_at(
    catalog: &[ModuleDoc],
    core: &crate::catalog::CoreDocs,
    loaded: &[String],
    doc: &str,
    word: &str,
    line: u32,
    col: u32,
) -> Option<String> {
    // A socket attribute or a listen modifier. Both are scoped to
    // where their syntax applies: `name`, `virtual` and `advertise`
    // are ordinary words, and answering for every `name` in a
    // configuration is worse than answering for none.
    if inside_a_socket_block(doc, line)
        && let Some(a) = core.socket_attrs.iter().find(|a| a.name == word)
    {
        return Some(format!("**{}** — {}\n\n{}", a.name, a.detail, a.doc));
    }
    if doc
        .lines()
        .nth(line as usize)
        .is_some_and(opens_a_listen_statement)
        && let Some(m) = core.listen_modifiers.iter().find(|m| m.name == word)
    {
        return Some(format!("**{}** — {}\n\n{}", m.name, m.detail, m.doc));
    }
    // A control statement. These are keywords rather than calls, so
    // nothing else in the lookup below would ever answer for them:
    // they completed with `detail: "keyword"` and no text at all, and
    // hovered nothing.
    if let Some(st) = core.statements.iter().find(|s| s.name == word) {
        return Some(format!("**{}** — {}\n\n{}", st.name, st.detail, st.doc));
    }
    // A routing block: the kind of block a configuration is built out
    // of. `route` is the one that is also a core function — at a
    // definition the block is what the reader is looking at, at a
    // call site the function is. The others have no second meaning,
    // so they answer wherever they appear.
    if let Some(r) = core.routes.iter().find(|r| r.name == word) {
        let also_a_function = core.functions.iter().any(|f| f.name == word);
        let at_a_definition = analyze::route_defs(doc).iter().any(|d| d.line == line);
        if !also_a_function || at_a_definition {
            return Some(format!("**{}** — {}\n\n{}", r.name, r.detail, r.doc));
        }
    }
    match hover_site(doc, word, line, col) {
        HoverSite::Modparam(module) => {
            // the module the call names, and only it
            if let Some(h) = hover_among(catalog.iter().filter(|m| m.name == module), word) {
                return Some(h);
            }
            // an undocumented module, or a parameter it does not
            // declare: fall through rather than answer nothing
        }
        HoverSite::Global => {
            if let Some(p) = core.params.iter().find(|p| p.name == word) {
                return Some(format!("**{}** — core parameter\n\n{}", p.name, p.doc));
            }
        }
        HoverSite::Other => {}
    }
    hover_markdown_with_core(catalog, core, loaded, word)
}

/// [`hover_markdown`] plus core functions, core parameters, and
/// pseudo-variables (`word` may be given without the `$`), for a
/// configuration that loads the modules `loaded`.
pub fn hover_markdown_with_core(
    catalog: &[ModuleDoc],
    core: &crate::catalog::CoreDocs,
    loaded: &[String],
    word: &str,
) -> Option<String> {
    // A module the config never loads must not shadow the language.
    // Before the module catalogue shipped built in this was
    // unreachable without a source tree; with 254 modules always
    // present, hovering the core global `log_facility` resolved to
    // the `acc` modparam of the same name.
    if let Some(h) = hover_among(catalog.iter().filter(|m| loaded.contains(&m.name)), word) {
        return Some(h);
    }
    if let Some(f) = core.functions.iter().find(|f| f.name == word) {
        return Some(format!(
            "```\n{}\n```\n*core function*\n\n{}",
            f.detail, f.doc
        ));
    }
    if let Some(p) = core.params.iter().find(|p| p.name == word) {
        return Some(format!("**{}** — core parameter\n\n{}", p.name, p.doc));
    }
    let dollar = format!("${word}");
    if let Some(v) = core
        .pvars
        .iter()
        .find(|v| v.name == word || v.name == dollar)
    {
        return Some(format!("**{}** — {}\n\n{}", v.name, v.detail, v.doc));
    }
    // last: a module the config does not load, and module names
    hover_among(catalog.iter().filter(|m| !loaded.contains(&m.name)), word)
        .or_else(|| hover_module_name(catalog, word))
}

/// The per-document computations the hot request handlers share
/// (semantic tokens, code lens, document symbols, references,
/// folding): computed once per (document, version).
pub struct DocIndex {
    /// [`analyze::route_blocks`] of the document.
    pub blocks: Vec<analyze::Block>,
    /// [`analyze::route_refs`] of the document.
    pub refs: Vec<Located>,
    /// [`semantic_spans`] of the document.
    pub spans: Vec<SemSpan>,
}

/// Total [`DocIndex`] builds in this process — an instrumentation
/// seam for the memoization tests (and cheap enough to always keep).
static DOC_INDEX_BUILDS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// How many [`DocIndex`] builds have run in this process.
pub fn doc_index_builds() -> usize {
    DOC_INDEX_BUILDS.load(std::sync::atomic::Ordering::Relaxed)
}

impl DocIndex {
    fn build(text: &str) -> Self {
        DOC_INDEX_BUILDS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Self {
            blocks: analyze::route_blocks(text),
            refs: analyze::route_refs(text),
            spans: semantic_spans(text),
        }
    }
}

/// A get-or-compute cache of [`DocIndex`] keyed by document, valid
/// for exactly one version at a time: asking for a different version
/// rebuilds and replaces (stale versions evict on the spot).  The
/// shard lock held across the entry guarantees concurrent requests
/// for the same (key, version) race safely to a single build.
pub struct DocCache<K: std::hash::Hash + Eq>(dashmap::DashMap<K, (i32, std::sync::Arc<DocIndex>)>);

impl<K: std::hash::Hash + Eq> Default for DocCache<K> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K: std::hash::Hash + Eq> DocCache<K> {
    /// An empty cache.
    pub fn new() -> Self {
        Self(dashmap::DashMap::new())
    }

    /// The index for (`key`, `version`): reused when cached, built
    /// (and cached, replacing any other version) otherwise.
    pub fn get_or_index(&self, key: K, version: i32, text: &str) -> std::sync::Arc<DocIndex> {
        let mut entry = self
            .0
            .entry(key)
            .or_insert_with(|| (version, std::sync::Arc::new(DocIndex::build(text))));
        if entry.0 != version {
            *entry = (version, std::sync::Arc::new(DocIndex::build(text)));
        }
        entry.1.clone()
    }

    /// Drop a document's entry (e.g. on didClose).
    pub fn evict(&self, key: &K) {
        self.0.remove(key);
    }
}
