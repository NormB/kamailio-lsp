//! The structure a reader navigates a config by: the outline, folding
//! ranges and selection ranges.
//!
//! Route definitions cannot nest (`cfg.y` takes them only at the top
//! level), so the nesting in a config is the blocks inside a route
//! body: `if`, `else`, `switch`, `while`.  Those nest under their
//! route in the outline and fold on their own.  `loadmodule`,
//! `modparam`, top-level parameter assignments and `#!define`d names
//! are listed beside the route blocks rather than under one another: a
//! `modparam` need not sit next to its `loadmodule`, and an outline
//! parent has to contain its children.  Each branch of an `#!ifdef`,
//! `#!ifndef` or `#!ifexp` folds.
//!
//! Everything here is byte-based; the server converts to UTF-16.

use crate::analyze::{self, Class, Lines};

/// A text extent: 0-based lines, 0-based byte columns, end exclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    /// Line of the first byte.
    pub start_line: u32,
    /// Byte column of the first byte.
    pub start_col: u32,
    /// Line of the end.
    pub end_line: u32,
    /// Byte column just past the last byte.
    pub end_col: u32,
}

/// What an outline entry stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SymKind {
    /// A `loadmodule` statement.
    Module,
    /// A `modparam` statement.
    Property,
    /// A top-level `name = value` parameter assignment.
    Variable,
    /// A `#!define`d name.
    Constant,
    /// A route-family block.
    Route,
    /// A block inside a route body (`if`, `else`, `switch`, ...).
    Block,
}

/// One outline entry.
#[derive(Debug, Clone, PartialEq)]
pub struct Sym {
    /// What the outline shows.
    pub name: String,
    /// Shown beside the name: a `modparam`'s module, a define's
    /// directive and value.
    pub detail: Option<String>,
    /// What it stands for.
    pub kind: SymKind,
    /// The whole construct.
    pub span: Span,
    /// The part an editor highlights on navigation: a name, or the
    /// keyword when there is none.
    pub sel: Span,
    /// The entries inside it.
    pub children: Vec<Sym>,
}

/// Whether a fold hides code or a comment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FoldKind {
    /// A block.
    Region,
    /// A block comment, or a run of `#` or `//` comment lines.
    Comment,
}

/// One folding range, in whole lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fold {
    /// The line that stays visible.
    pub start_line: u32,
    /// The last line hidden.
    pub end_line: u32,
    /// Block or comment.
    pub kind: FoldKind,
}

/// The most levels an outline entry or a selection range nests.
///
/// JSON readers and writers recurse once per level, and so does
/// dropping the tree, so a text of a few hundred kilobytes that nests
/// a block per line would overflow the stack.  Common JSON readers
/// refuse 128 levels, and an outline level costs two.  Configurations
/// nest fewer than ten blocks.
pub const MAX_NESTING: usize = 50;

/// A block in byte offsets: its whole extent and its keyword.
struct Node {
    start: usize,
    /// Just past the closing brace.
    end: usize,
    /// Offset of the closing brace.
    close: usize,
    name: String,
    sel: std::ops::Range<usize>,
    route: bool,
}

/// The route blocks and the blocks inside them, outermost first.
/// `pairs` are the text's matched braces.
fn nodes(text: &str, classes: &[Class], lines: &Lines, pairs: &[(usize, usize)]) -> Vec<Node> {
    let b = text.as_bytes();
    let mut out: Vec<Node> = Vec::new();
    let mut route_closes = std::collections::HashSet::new();
    for r in analyze::route_blocks(text) {
        let start = lines.offset(r.line, r.col);
        let end = lines.offset(r.end_line, r.end_col);
        // an unterminated block runs to the end of the text
        let close = if b.get(end.wrapping_sub(1)) == Some(&b'}') {
            end - 1
        } else {
            end
        };
        route_closes.insert(close);
        let (name, sel) = if r.name.is_empty() {
            let name = if r.kind == "route" {
                // legacy alias of request_route
                "route (main)".to_string()
            } else {
                r.kind.clone()
            };
            (name, start..start + r.kind.len())
        } else {
            let ns = lines.offset(r.name_line, r.name_col);
            (format!("{}[{}]", r.kind, r.name), ns..ns + r.name.len())
        };
        out.push(Node {
            start,
            end,
            close,
            name,
            sel,
            route: true,
        });
    }
    // the top-level braces of a config are route blocks' (and a
    // socket definition's, which is not a route body: those pairs are
    // outside every route and left out)
    let mut inner = Vec::new();
    for &(open, close) in pairs {
        if route_closes.contains(&close) || !out.iter().any(|n| n.start <= open && open < n.end) {
            continue;
        }
        let (start, header) = header_before(b, classes, open);
        let word_end = (start..open)
            .find(|&i| !analyze::is_word_byte(b[i]))
            .unwrap_or(open);
        let sel = if word_end > start {
            start..word_end
        } else {
            open..open + 1
        };
        inner.push(Node {
            start,
            end: close + 1,
            close,
            name: if header.is_empty() {
                "{ }".to_string()
            } else {
                header
            },
            sel,
            route: false,
        });
    }
    out.extend(inner);
    out.sort_by_key(|n| (n.start, std::cmp::Reverse(n.end)));
    out
}

/// The statement text in front of the `{` at `open`: everything after
/// the previous `;`, `{` or `}` in code, comments and directives
/// dropped and runs of whitespace collapsed.  Returns where it starts
/// and the text.
fn header_before(b: &[u8], classes: &[Class], open: usize) -> (usize, String) {
    let mut from = open;
    while from > 0 {
        let i = from - 1;
        if classes[i] == Class::Code && matches!(b[i], b';' | b'{' | b'}') {
            break;
        }
        from = i;
    }
    let noise = |c: Class| matches!(c, Class::Comment | Class::Preproc);
    let kept: Vec<u8> = (from..open)
        .filter(|&i| !noise(classes[i]))
        .map(|i| b[i])
        .collect();
    let text = String::from_utf8_lossy(&kept)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let start = (from..open)
        .find(|&i| !noise(classes[i]) && !b[i].is_ascii_whitespace())
        .unwrap_or(open);
    (start, text)
}

/// The [`Span`] of a byte range.
pub(crate) fn span(lines: &Lines, r: std::ops::Range<usize>) -> Span {
    let (start_line, start_col) = lines.line_col(r.start);
    let (end_line, end_col) = lines.line_col(r.end);
    Span {
        start_line,
        start_col,
        end_line,
        end_col,
    }
}

/// The outline: statements and route blocks in text order, with the
/// blocks of a route body nested under it, [`MAX_NESTING`] deep at
/// most.
pub fn outline(text: &str) -> Vec<Sym> {
    let classes = analyze::classify(text);
    let lines = Lines::new(text);
    let pairs = analyze::match_braces(text, &classes).pairs;
    let nodes = nodes(text, &classes, &lines, &pairs);

    let mut top: Vec<(usize, Sym)> = Vec::new();
    for s in analyze::loadmodule_statements(text) {
        top.push((
            s.start,
            Sym {
                name: s.module.name,
                detail: None,
                kind: SymKind::Module,
                span: span(&lines, s.start..s.end),
                sel: span(&lines, s.path),
                children: Vec::new(),
            },
        ));
    }
    for s in analyze::modparam_statements(text) {
        top.push((
            s.start,
            Sym {
                name: s.call.param,
                detail: Some(s.call.module),
                kind: SymKind::Property,
                span: span(&lines, s.start..s.end),
                sel: span(&lines, s.param),
                children: Vec::new(),
            },
        ));
    }
    for d in analyze::defines(text) {
        let at = lines.offset(d.line, d.col);
        let name_span = span(&lines, at..at + d.name.len());
        top.push((
            at,
            Sym {
                detail: Some(if d.value.is_empty() {
                    format!("#!{}", d.directive)
                } else {
                    format!("#!{} {}", d.directive, d.value)
                }),
                name: d.name,
                kind: SymKind::Constant,
                span: name_span,
                sel: name_span,
                children: Vec::new(),
            },
        ));
    }
    // a parameter is a statement at brace depth zero: inside a route
    // body or a `socket = { ... }` block, `name = value` is not one
    let in_a_block = |at: usize| pairs.iter().any(|(o, c)| *o < at && at < *c);
    for (name, r, stmt) in assignments(text, &classes, &pairs) {
        if in_a_block(r.start) {
            continue;
        }
        top.push((
            r.start,
            Sym {
                name,
                detail: None,
                kind: SymKind::Variable,
                span: span(&lines, stmt),
                sel: span(&lines, r),
                children: Vec::new(),
            },
        ));
    }

    // blocks, outermost first: each goes under the innermost block
    // already placed that contains it.  A route is in no other: two
    // branches of a conditional can open one each and share the end.
    let mut stack: Vec<(usize, Sym)> = Vec::new();
    let finish = |stack: &mut Vec<(usize, Sym)>, top: &mut Vec<(usize, Sym)>| {
        let (_, sym) = stack
            .pop()
            .expect("finish is called only while the stack is not empty");
        match stack.last_mut() {
            Some((_, parent)) => parent.children.push(sym),
            None => top.push((offset_of(&lines, sym.span), sym)),
        }
    };
    for n in &nodes {
        while stack
            .last()
            .is_some_and(|(end, _)| n.route || n.start >= *end)
        {
            finish(&mut stack, &mut top);
        }
        if stack.len() == MAX_NESTING {
            continue;
        }
        stack.push((
            n.end,
            Sym {
                name: n.name.clone(),
                detail: None,
                kind: if n.route {
                    SymKind::Route
                } else {
                    SymKind::Block
                },
                span: span(&lines, n.start..n.end),
                sel: span(&lines, n.sel.clone()),
                children: Vec::new(),
            },
        ));
    }
    while !stack.is_empty() {
        finish(&mut stack, &mut top);
    }
    top.sort_by_key(|(at, _)| *at);
    top.into_iter().map(|(_, s)| s).collect()
}

fn offset_of(lines: &Lines, s: Span) -> usize {
    lines.offset(s.start_line, s.start_col)
}

/// Top-level `name = value` statements: the name's extent and the
/// statement's, which ends with its line (a trailing comment and
/// whitespace left out).  A name may be dotted: `group.var = value`
/// sets a configuration variable.
fn assignments(
    text: &str,
    classes: &[Class],
    pairs: &[(usize, usize)],
) -> Vec<(String, std::ops::Range<usize>, std::ops::Range<usize>)> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut line_start = 0;
    for line in text.split_inclusive('\n') {
        let at = line_start;
        line_start += line.len();
        // indentation is cfg.lex's EAT_ABLE (` `, tab, backspace, CR);
        // `trim_start` would also eat the `\n` of a blank line and land
        // on the next line, reading its statement twice
        let lead = line.len() - line.trim_start_matches([' ', '\t', '\x08', '\r']).len();
        let s = at + lead;
        if classes.get(s) != Some(&Class::Code) || !b[s].is_ascii_alphabetic() {
            continue;
        }
        let mut e = s;
        while e < b.len() && (analyze::is_word_byte(b[e]) || b[e] == b'.') {
            e += 1;
        }
        let mut k = e;
        while k < b.len() && (b[k] == b' ' || b[k] == b'\t') {
            k += 1;
        }
        if b.get(k) != Some(&b'=') {
            continue;
        }
        let mut stmt_end = at + line.trim_end_matches(['\n', '\r']).len();
        if let Some(c) = (s..stmt_end).find(|&i| classes[i] == Class::Comment) {
            stmt_end = c;
        }
        // `socket = { ... }`: the value is a block, and so is the
        // statement
        let v = (k + 1..stmt_end).find(|&i| !b[i].is_ascii_whitespace());
        if let Some(v) = v
            && b[v] == b'{'
            && let Ok(i) = pairs.binary_search_by_key(&v, |p| p.0)
        {
            stmt_end = pairs[i].1 + 1;
        }
        while stmt_end > s && b[stmt_end - 1].is_ascii_whitespace() {
            stmt_end -= 1;
        }
        out.push((text[s..e].to_string(), s..e, s..stmt_end));
    }
    out
}

/// Folding ranges: every block that spans lines, every block comment
/// that does, every run of two or more `#` or `//` comment lines, and
/// each branch of a conditional: from its `#!ifdef` (or `#!else`) to
/// the line before the directive that ends it.
///
/// A block whose closing brace shares its line with more code
/// (`} else {`) stops folding above that line, so the code after the
/// brace stays visible when it is folded.
pub fn folds(text: &str) -> Vec<Fold> {
    let classes = analyze::classify(text);
    let lines = Lines::new(text);
    let b = text.as_bytes();
    let pairs = analyze::match_braces(text, &classes).pairs;
    let mut out = Vec::new();
    for n in nodes(text, &classes, &lines, &pairs) {
        let (start_line, _) = lines.line_col(n.start);
        let (close_line, _) = lines.line_col(n.close);
        let mut end_line = close_line;
        let mut i = n.close + 1;
        while i < b.len() && b[i] != b'\n' {
            if classes[i] == Class::Comment {
                break;
            }
            if !b[i].is_ascii_whitespace() {
                end_line = close_line.saturating_sub(1);
                break;
            }
            i += 1;
        }
        if end_line > start_line {
            out.push(Fold {
                start_line,
                end_line,
                kind: FoldKind::Region,
            });
        }
    }
    // a top-level block that is not a route: `socket = { ... }`
    let routes: Vec<(usize, usize)> = analyze::route_blocks(text)
        .into_iter()
        .map(|r| {
            (
                lines.offset(r.line, r.col),
                lines.offset(r.end_line, r.end_col),
            )
        })
        .collect();
    for (open, close) in pairs {
        if routes.iter().any(|(s, e)| *s <= open && open < *e) {
            continue;
        }
        let (sl, _) = lines.line_col(open);
        let (el, _) = lines.line_col(close);
        if el > sl {
            out.push(Fold {
                start_line: sl,
                end_line: el,
                kind: FoldKind::Region,
            });
        }
    }
    // conditional branches, paired the way the preprocessor nests them
    let mut open_branch: Vec<u32> = Vec::new();
    for (line, kind) in analyze::conditional_lines(text) {
        let close = |out: &mut Vec<Fold>, stack: &mut Vec<u32>| {
            if let Some(s) = stack.pop()
                && line > s + 1
            {
                out.push(Fold {
                    start_line: s,
                    end_line: line - 1,
                    kind: FoldKind::Region,
                });
            }
        };
        match kind {
            "else" => {
                close(&mut out, &mut open_branch);
                open_branch.push(line);
            }
            "endif" => close(&mut out, &mut open_branch),
            _ => open_branch.push(line),
        }
    }
    // comments: a block comment is one run of comment bytes that
    // starts with `/*`; a `#` or `//` comment ends at its newline,
    // which is code, so consecutive comment lines are separate runs to
    // be joined
    let mut i = 0;
    let mut hash_run: Option<(u32, u32)> = None;
    let flush = |run: &mut Option<(u32, u32)>, out: &mut Vec<Fold>| {
        if let Some((s, e)) = run.take()
            && e > s
        {
            out.push(Fold {
                start_line: s,
                end_line: e,
                kind: FoldKind::Comment,
            });
        }
    };
    while i < b.len() {
        if classes[i] != Class::Comment {
            i += 1;
            continue;
        }
        let start = i;
        while i < b.len() && classes[i] == Class::Comment {
            i += 1;
        }
        let (sl, _) = lines.line_col(start);
        let (el, _) = lines.line_col(i.saturating_sub(1));
        let alone = text[..start]
            .rsplit('\n')
            .next()
            .is_some_and(|before| before.trim().is_empty());
        let line_comment = b[start] == b'#' || b.get(start + 1) == Some(&b'/');
        if line_comment && alone {
            match &mut hash_run {
                Some((_, e)) if *e + 1 == sl => *e = sl,
                _ => {
                    flush(&mut hash_run, &mut out);
                    hash_run = Some((sl, sl));
                }
            }
        } else {
            flush(&mut hash_run, &mut out);
            if !line_comment && el > sl {
                out.push(Fold {
                    start_line: sl,
                    end_line: el,
                    kind: FoldKind::Comment,
                });
            }
        }
    }
    flush(&mut hash_run, &mut out);
    out.sort_by_key(|f| (f.start_line, std::cmp::Reverse(f.end_line)));
    // an editor keeps one fold per start line: the widest
    out.dedup_by_key(|f| f.start_line);
    out
}

/// The ranges a selection grows through from byte offset `at`,
/// innermost first: the word under it, each enclosing block statement,
/// the route block, the whole document.  At most [`MAX_NESTING`]: past
/// that the outer blocks are left out.
pub fn selection_chain(text: &str, at: usize) -> Vec<Span> {
    let classes = analyze::classify(text);
    let lines = Lines::new(text);
    let b = text.as_bytes();
    let at = at.min(b.len());
    let mut ranges: Vec<std::ops::Range<usize>> = Vec::new();
    let mut s = at;
    while s > 0 && analyze::is_word_byte(b[s - 1]) {
        s -= 1;
    }
    let mut e = at;
    while e < b.len() && analyze::is_word_byte(b[e]) {
        e += 1;
    }
    if e > s {
        ranges.push(s..e);
    }
    let pairs = analyze::match_braces(text, &classes).pairs;
    let mut around: Vec<std::ops::Range<usize>> = nodes(text, &classes, &lines, &pairs)
        .into_iter()
        .filter(|n| n.start <= at && at < n.end)
        .map(|n| n.start..n.end)
        .collect();
    around.sort_by_key(|r| r.end - r.start);
    ranges.extend(around);
    ranges.truncate(MAX_NESTING - 1);
    ranges.push(0..b.len());
    ranges.dedup();
    ranges.into_iter().map(|r| span(&lines, r)).collect()
}
