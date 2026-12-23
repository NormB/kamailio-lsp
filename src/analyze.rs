//! Lightweight lexical analysis of kamailio.cfg documents.
//!
//! Not a grammar: a comment/string-aware scanner good enough for
//! completion, symbols and go-to-definition.  Full-fidelity semantic
//! validation is delegated to `kamailio -c` (see `diag`).

/// A named item found in a cfg document, with its position.
#[derive(Debug, Clone, PartialEq)]
pub struct Located {
    /// Item name (module base name, route name, ...).
    pub name: String,
    /// 0-based line of the item's name.
    pub line: u32,
    /// 0-based start column of the name.
    pub col: u32,
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Class {
    Code,
    Str,
    Comment,
    /// A `#!`/`!!` preprocessor directive, including backslash-
    /// continued lines (`#!define NAME value \`): directive text is
    /// never code, but it is not a comment either.
    Preproc,
    /// The inside of `$(...)` or `$name(...)`: cfg.lex reads it in
    /// state PVAR_P as part of one PVAR token, so a brace, `//`, `#`
    /// or quote in there is pseudo-variable text, never code, a
    /// comment or a string.
    Pvar,
}

/// The conditional directives cfg.lex still matches inside a region
/// an `#!ifdef` switched off (state IFDEF_SKIP); everything else there
/// is discarded unlexed.
const CONDITIONALS: &[&str] = &["ifdef", "ifndef", "ifexp", "else", "endif"];

/// The conditional directive keyword opening the line that starts at
/// byte `i`, if any: optional blanks, `#!` or `!!`, then one of
/// [`CONDITIONALS`] as a whole word.
fn conditional_at(b: &[u8], mut i: usize) -> Option<&'static str> {
    while i < b.len() && (b[i] == b' ' || b[i] == b'\t') {
        i += 1;
    }
    if i + 1 >= b.len() || !(b[i] == b'#' || b[i] == b'!') || b[i + 1] != b'!' {
        return None;
    }
    let rest = &b[i + 2..];
    CONDITIONALS
        .iter()
        .copied()
        .find(|k| rest.starts_with(k.as_bytes()) && rest.get(k.len()).is_none_or(|&c| !is_word(c)))
}

/// The directive keywords after PREP_START (`#!` or `!!`), with
/// what `cfg.lex` requires after each: `Some(true)` one or more of
/// space, tab, backspace or CR (`{EAT_ABLE}+`), `Some(false)` only
/// those up to the newline (`{EAT_ABLE}*{CR}`), `None` nothing.
/// Longer spellings come first so a prefix cannot shadow them.
const DIRECTIVES: [(&str, Option<bool>); 22] = [
    ("include_file", None),
    ("import_file", None),
    ("trydefenvs", None),
    ("trydefenv", None),
    ("trydefine", Some(true)),
    ("trydef", Some(true)),
    ("redefine", Some(true)),
    ("redef", Some(true)),
    ("substdefs", None),
    ("substdef", None),
    ("subst", None),
    ("defenvs", None),
    ("defenv", None),
    ("defexps", Some(true)),
    ("defexp", Some(true)),
    ("define", Some(true)),
    ("def", Some(true)),
    ("ifndef", Some(true)),
    ("ifdef", Some(true)),
    ("ifexp", Some(true)),
    ("endif", Some(false)),
    ("else", Some(false)),
];

/// Does a preprocessor directive start at `i`?  `cfg.lex` matches
/// `{PREP_START}{KEYWORD}...` wherever the lexer stands, so a
/// directive need not open its line; anything else that starts with
/// `#!` is a `#` comment, and `!!` is two `!` operators.
fn directive_at(b: &[u8], i: usize) -> bool {
    if i + 1 >= b.len() || !(b[i] == b'#' || b[i] == b'!') || b[i + 1] != b'!' {
        return false;
    }
    let rest = &b[i + 2..];
    let eat = |c: u8| matches!(c, b' ' | b'\t' | 0x08 | b'\r');
    DIRECTIVES.iter().any(|(k, tail)| {
        if !rest.starts_with(k.as_bytes()) {
            return false;
        }
        let after = &rest[k.len()..];
        match tail {
            None => true,
            Some(true) => after.first().is_some_and(|&c| eat(c)),
            Some(false) => {
                let n = after.iter().take_while(|&&c| eat(c)).count();
                after.get(n).is_none_or(|&c| c == b'\n')
            }
        }
    })
}

/// Every conditional directive line, in order: its 0-based line and
/// keyword (`ifdef`, `ifndef`, `ifexp`, `else`, `endif`).
pub(crate) fn conditional_lines(text: &str) -> Vec<(u32, &'static str)> {
    let class = classify(text);
    conditionals(text, &class)
        .map(|(line, _, k)| (line, k))
        .collect()
}

/// [`conditional_lines`] of a classified text, each with the byte
/// offset its line starts at.
pub(crate) fn conditionals<'a>(
    text: &'a str,
    class: &'a [Class],
) -> impl Iterator<Item = (u32, usize, &'static str)> + 'a {
    let mut start = 0;
    text.split_inclusive('\n')
        .enumerate()
        .filter_map(move |(n, line)| {
            let at = start;
            start += line.len();
            directive_conditional_at(text.as_bytes(), class, at).map(|k| (n as u32, at, k))
        })
}

/// A stack that follows the branches of a conditional.
///
/// Only one branch is read, so what one opens or closes the other does
/// not see: `#!else` returns the stack to where the conditional began,
/// and `#!endif` goes on from where the first branch left it, or from
/// where the second did when the first changed nothing: the `}` that
/// follows is then the second's.  Every step takes constant time,
/// however deep the stack is.
pub(crate) struct BranchStack<T> {
    /// Every entry ever pushed, each with the one below it.
    cells: Vec<(T, Option<usize>)>,
    top: Option<usize>,
    /// The open conditionals.
    conds: Vec<Branch>,
}

struct Branch {
    /// The top where the conditional began.
    entry: Option<usize>,
    /// The top at the end of the first branch, once an `#!else` ended
    /// it.
    first: Option<Option<usize>>,
}

impl<T> BranchStack<T> {
    pub(crate) fn new() -> Self {
        BranchStack {
            cells: Vec::new(),
            top: None,
            conds: Vec::new(),
        }
    }

    pub(crate) fn push(&mut self, value: T) {
        self.cells.push((value, self.top));
        self.top = Some(self.cells.len() - 1);
    }

    pub(crate) fn pop(&mut self) -> Option<&T> {
        let (value, below) = &self.cells[self.top?];
        self.top = *below;
        Some(value)
    }

    /// The entry `n` below the top.
    pub(crate) fn peek(&self, n: usize) -> Option<&T> {
        let mut at = self.top?;
        for _ in 0..n {
            at = self.cells[at].1?;
        }
        Some(&self.cells[at].0)
    }

    pub(crate) fn top_mut(&mut self) -> Option<&mut T> {
        self.top.map(|at| &mut self.cells[at].0)
    }

    /// Follow a conditional directive.  One with no opener changes
    /// nothing.
    pub(crate) fn conditional(&mut self, keyword: &str) {
        match keyword {
            "else" => {
                if let Some(c) = self.conds.last_mut() {
                    c.first.get_or_insert(self.top);
                    self.top = c.entry;
                }
            }
            "endif" => {
                if let Some(c) = self.conds.pop()
                    && let Some(first) = c.first
                    && first != c.entry
                {
                    self.top = first;
                }
            }
            _ => self.conds.push(Branch {
                entry: self.top,
                first: None,
            }),
        }
    }
}

/// The braces of a text, matched with each branch of a conditional
/// read on its own.
pub(crate) struct Braces {
    /// Matched `{`/`}` pairs in code, as (open, close) offsets in the
    /// order of their opening brace.
    pub pairs: Vec<(usize, usize)>,
    /// Opening braces of an `#!else` branch that a `}` after the
    /// `#!endif` closes, which `pairs` gives to the first branch.
    shared: std::collections::HashMap<usize, usize>,
}

impl Braces {
    /// The offset of the brace that closes the one at `open`.
    fn close_of(&self, open: usize) -> Option<usize> {
        self.pairs
            .binary_search_by_key(&open, |p| p.0)
            .ok()
            .map(|i| self.pairs[i].1)
            .or_else(|| self.shared.get(&open).copied())
    }
}

/// Match the braces of a classified text.
///
/// A block closed in both branches of a conditional reaches the brace
/// in the last of them.
pub(crate) fn match_braces(text: &str, class: &[Class]) -> Braces {
    let mut stack: BranchStack<usize> = BranchStack::new();
    let mut closes = std::collections::BTreeMap::new();
    // the closes read in an `#!else` branch, and for each open
    // conditional where its `#!else` stands and its closes begin
    let mut later: Vec<(usize, usize)> = Vec::new();
    let mut elses: Vec<Option<(usize, usize)>> = Vec::new();
    // an `#!else` branch's open brace and the first branch's beside it
    let mut twins: Vec<(usize, usize)> = Vec::new();
    let mut conds = conditionals(text, class).peekable();
    for (i, c) in text.bytes().enumerate() {
        while let Some((_, at, k)) = conds.next_if(|c| c.1 <= i) {
            let ended = match k {
                "else" => {
                    if let Some(e) = elses.last_mut() {
                        e.get_or_insert((at, later.len()));
                    }
                    None
                }
                "endif" => elses.pop().flatten(),
                _ => {
                    elses.push(None);
                    None
                }
            };
            let other = stack.top;
            stack.conditional(k);
            let Some((from, mark)) = ended else { continue };
            if stack.top == other {
                // both branches leave the same blocks open
                if elses.iter().all(Option::is_none) {
                    closes.extend(later.drain(mark..));
                }
                continue;
            }
            let (mut a, mut b) = (other, stack.top);
            while let (Some(x), Some(y)) = (a, b) {
                let ((open, below), (first, first_below)) = (stack.cells[x], stack.cells[y]);
                if open < from || x == y {
                    break;
                }
                twins.push((open, first));
                (a, b) = (below, first_below);
            }
        }
        if class[i] != Class::Code {
            continue;
        }
        match c {
            b'{' => stack.push(i),
            b'}' => {
                if let Some(&open) = stack.pop() {
                    if elses.iter().any(Option::is_some) {
                        later.push((open, i));
                    } else {
                        closes.insert(open, i);
                    }
                }
            }
            _ => {}
        }
    }
    for (open, close) in later.into_iter().rev() {
        closes.entry(open).or_insert(close);
    }
    // an outer conditional's twins come last and are resolved first: an
    // inner one's can stand on them
    let mut shared = std::collections::HashMap::new();
    for (open, first) in twins.into_iter().rev() {
        if !closes.contains_key(&open)
            && let Some(&close) = closes.get(&first).or_else(|| shared.get(&first))
        {
            shared.insert(open, close);
        }
    }
    Braces {
        pairs: closes.into_iter().collect(),
        shared,
    }
}

/// Does the newline at `i` end a string or block comment?  Only when
/// the next line is a conditional directive: if the region was
/// switched off, the lexer never saw the opening quote or `/*`, and
/// the directive is where it starts listening again.  Kamailio's own
/// `misc/examples/pkg/sipcapture.cfg` cuts a string off that way.
///
/// Only for an opener that sat inside a conditional. Code outside every
/// conditional is always read, so there the lexer really is in its
/// comment or string state at the directive and does not match it:
/// `kamailio -c` 6.1.5 reads an `include_file` placed between a
/// commented-out `#!ifdef` and its `#!endif`.
fn breaks_at(b: &[u8], i: usize) -> bool {
    b[i] == b'\n' && conditional_at(b, i + 1).is_some()
}

/// [`conditional_at`] for a line the scanner reads as a directive: a
/// conditional keyword that [`classify`] places inside a comment or a
/// string is text there, not a level.
fn directive_conditional_at(b: &[u8], class: &[Class], start: usize) -> Option<&'static str> {
    let k = conditional_at(b, start)?;
    let first = (start..b.len()).find(|&j| b[j] != b' ' && b[j] != b'\t')?;
    (class.get(first) == Some(&Class::Preproc)).then_some(k)
}

/// For each line of `text`, the conditional branches it sits in: one
/// `(conditional, branch)` pair per enclosing `#!ifdef`, `#!ifndef` or
/// `#!ifexp`, outermost first, where `#!else` moves to branch 1.  A
/// directive line itself belongs to the level around it.
pub fn cond_paths(text: &str) -> Vec<Vec<(u32, u32)>> {
    let b = text.as_bytes();
    let class = classify(text);
    let mut out = Vec::new();
    let mut stack: Vec<(u32, u32)> = Vec::new();
    let mut next_id = 0u32;
    let mut start = 0usize;
    loop {
        out.push(stack.clone());
        match directive_conditional_at(b, &class, start) {
            Some("else") => {
                if let Some(top) = stack.last_mut() {
                    top.1 += 1;
                }
            }
            Some("endif") => {
                stack.pop();
            }
            Some(_) => {
                stack.push((next_id, 0));
                next_id += 1;
            }
            None => {}
        }
        match text[start..].find('\n') {
            Some(n) => start += n + 1,
            None => break,
        }
    }
    out
}

/// Which lines of a text the preprocessor can read together.
///
/// No directive removes a definition (cfg.lex has none), so a symbol
/// defined at one line is defined at every later one, and one not
/// defined at a line was defined at none before it.
pub struct Conditions {
    /// [`cond_paths`].
    paths: Vec<Vec<(u32, u32)>>,
    /// Per conditional, by its number in `paths`: its line, and the
    /// symbol it tests and whether it holds when that is defined.
    /// None for an `#!ifexp`.
    tests: Vec<(u32, Option<(String, bool)>)>,
    /// The lines that define a symbol; no name for an include, which
    /// can define any.
    binds: Vec<(u32, Option<String>)>,
}

impl Conditions {
    /// Read the conditionals of `text`.
    pub fn new(text: &str) -> Self {
        let class = classify(text);
        let tests = conditionals(text, &class)
            .filter(|(_, _, k)| !matches!(*k, "else" | "endif"))
            .map(|(line, at, k)| {
                let symbol = text[at..]
                    .trim_start_matches([' ', '\t'])
                    .get(2 + k.len()..)
                    .and_then(|rest| rest.lines().next())
                    .and_then(|rest| rest.split_whitespace().next());
                let test = symbol
                    .filter(|_| k != "ifexp")
                    .map(|s| (s.to_string(), k == "ifdef"));
                (line, test)
            })
            .collect();
        let binds = defines(text)
            .into_iter()
            .map(|d| (d.line, Some(d.name)))
            .chain(include_links(text).into_iter().map(|l| (l.dir_line, None)))
            .collect();
        Conditions {
            paths: cond_paths(text),
            tests,
            binds,
        }
    }

    fn path(&self, line: u32) -> &[(u32, u32)] {
        self.paths.get(line as usize).map_or(&[], Vec::as_slice)
    }

    /// Is `line` outside every conditional?
    pub fn always_read(&self, line: u32) -> bool {
        self.path(line).is_empty()
    }

    /// The line after the `#!endif` of the outermost conditional around
    /// `line`; `line` itself outside every one.
    pub fn after_conditional(&self, line: u32) -> u32 {
        let Some((id, _)) = self.path(line).first() else {
            return line;
        };
        (line + 1..self.paths.len() as u32)
            .find(|&l| self.path(l).first().is_none_or(|(i, _)| i != id))
            .unwrap_or(self.paths.len() as u32)
    }

    /// What a branch needs: the line of its test, the symbol, and
    /// whether that has to be defined.
    fn needs(&self, (id, branch): (u32, u32)) -> Option<(u32, &str, bool)> {
        let (line, test) = self.tests.get(id as usize)?;
        let (symbol, defined) = test.as_ref()?;
        Some((*line, symbol, *defined == (branch % 2 == 0)))
    }

    /// Can `symbol` become defined between two lines?  `elsewhere`
    /// says whether an included file defines it.
    fn bound_between(
        &self,
        symbol: &str,
        from: u32,
        to: u32,
        elsewhere: &dyn Fn(&str) -> bool,
    ) -> bool {
        self.binds.iter().any(|(line, name)| {
            from < *line
                && *line < to
                && match name {
                    Some(n) => n == symbol,
                    None => elsewhere(symbol),
                }
        })
    }

    /// Can lines `a` and `b` never both be read?  They cannot in two
    /// branches of one conditional, nor where one needs a symbol
    /// defined and the other needs it not defined, unless it becomes
    /// defined after the second test and before the first.
    /// `elsewhere` says whether an included file defines a symbol.
    pub fn exclusive(&self, a: u32, b: u32, elsewhere: &dyn Fn(&str) -> bool) -> bool {
        self.path(a).iter().any(|&x| {
            self.path(b).iter().any(|&y| {
                if x.0 == y.0 {
                    return x.1 != y.1;
                }
                let (Some(x), Some(y)) = (self.needs(x), self.needs(y)) else {
                    return false;
                };
                if x.1 != y.1 || x.2 == y.2 {
                    return false;
                }
                let (with, without) = if x.2 { (x, y) } else { (y, x) };
                with.0 < without.0 || !self.bound_between(x.1, without.0, with.0, elsewhere)
            })
        })
    }

    /// Is `earlier` read in every run that reads `later`?  Each
    /// condition around it has to be one around `later` too.
    pub fn implied(&self, earlier: u32, later: u32) -> bool {
        self.path(earlier).iter().all(|&x| {
            self.path(later).iter().any(|&y| {
                if x.0 == y.0 {
                    return x.1 == y.1;
                }
                let (Some(x), Some(y)) = (self.needs(x), self.needs(y)) else {
                    return false;
                };
                x.1 == y.1 && x.2 == y.2 && (!x.2 || !self.bound_between(x.1, x.0, y.0, &|_| true))
            })
        })
    }
}

/// Per-byte classification: code, string interior, comment, or
/// preprocessor directive.  Kamailio line comments are `#` and `//`
/// (cfg.lex COM_LINE); `#!` and `!!` start directives (PREP_START),
/// which extend across backslash-continued lines.  A string or block
/// comment still open at a conditional directive line ends there
/// (see [`breaks_at`]).
pub(crate) fn classify(text: &str) -> Vec<Class> {
    scan(text).0
}

/// Whether byte offset `at` (a cursor sitting before that byte) is
/// inside a comment: the text before it opens one it has not closed.
/// A `#` or `//` comment runs to its newline, so the end of that line
/// is still in it; a nested block comment ends only at the `*/` that
/// brings its depth back to zero.  A directive is not a comment.
pub fn in_comment(text: &str, at: usize) -> bool {
    let at = at.min(text.len());
    text.is_char_boundary(at) && scan(&text[..at]).1 == Class::Comment
}

/// Whether byte offset `at` (a cursor sitting before that byte) is
/// inside a quoted string.
pub fn in_string(text: &str, at: usize) -> bool {
    let at = at.min(text.len());
    text.is_char_boundary(at) && scan(&text[..at]).1 == Class::Str
}

/// [`classify`] plus what the scanner is still inside when the text
/// runs out: `Code` when everything it opened was closed.
fn scan(text: &str) -> (Vec<Class>, Class) {
    let b = text.as_bytes();
    let mut out = vec![Class::Code; b.len()];
    let mut open = Class::Code;
    // how many conditionals enclose the scan position: a comment or
    // string opened at depth 0 is always read (see [`breaks_at`])
    let mut depth = 0usize;
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'#' | b'!' if directive_at(b, i) => {
                let line_start = b[..i]
                    .iter()
                    .rposition(|&c| c == b'\n')
                    .map_or(0, |n| n + 1);
                match conditional_at(b, line_start)
                    .filter(|_| b[line_start..i].iter().all(|&c| c == b' ' || c == b'\t'))
                {
                    Some("endif") => depth = depth.saturating_sub(1),
                    Some("else") | None => {}
                    Some(_) => depth += 1,
                }
                // directive: to EOL, following backslash continuations
                loop {
                    while i < b.len() && b[i] != b'\n' {
                        out[i] = Class::Preproc;
                        i += 1;
                    }
                    // continued? the byte before the newline is a '\'
                    if i < b.len() && i > 0 && b[i - 1] == b'\\' {
                        out[i] = Class::Preproc; // the newline itself
                        i += 1;
                        continue;
                    }
                    break;
                }
            }
            b'#' => {
                while i < b.len() && b[i] != b'\n' {
                    out[i] = Class::Comment;
                    i += 1;
                }
                if i == b.len() {
                    open = Class::Comment;
                }
            }
            b'/' if i + 1 < b.len() && b[i + 1] == b'/' => {
                while i < b.len() && b[i] != b'\n' {
                    out[i] = Class::Comment;
                    i += 1;
                }
                if i == b.len() {
                    open = Class::Comment;
                }
            }
            // block comments NEST: cfg.lex counts `comment_nest` up on
            // every `/*` inside one and leaves only back at zero
            b'/' if i + 1 < b.len() && b[i + 1] == b'*' => {
                let breakable = depth > 0;
                let mut nest = 0usize;
                while i < b.len() && !(breakable && breaks_at(b, i)) {
                    if b[i] == b'/' && b.get(i + 1) == Some(&b'*') {
                        nest += 1;
                    } else if b[i] == b'*' && b.get(i + 1) == Some(&b'/') {
                        nest -= 1;
                    } else {
                        out[i] = Class::Comment;
                        i += 1;
                        continue;
                    }
                    out[i] = Class::Comment;
                    out[i + 1] = Class::Comment;
                    i += 2;
                    if nest == 0 {
                        break;
                    }
                }
                // a conditional directive line ends it as well
                if nest > 0 && i == b.len() {
                    open = Class::Comment;
                }
            }
            b'$' if pvar_open(b, i).is_some() => {
                // `$`, the name and `(` count as code, the interior as
                // pvar and the closing `)` as code again, as a quoted
                // string's quotes do.  cfg.lex counts parentheses
                // (`p_nest`) and nothing else until the one that
                // closes the first.  It has no PVAR_P rule for a
                // newline; this ends the pvar there, so a `$(` being
                // typed does not swallow the rest of the document.
                i = pvar_open(b, i).expect("this arm is taken only when pvar_open(b, i) is Some");
                let mut depth = 1usize;
                while i < b.len() && b[i] != b'\n' {
                    match b[i] {
                        b'(' => depth += 1,
                        b')' => depth -= 1,
                        _ => {}
                    }
                    if depth == 0 {
                        break;
                    }
                    out[i] = Class::Pvar;
                    i += 1;
                }
                if i < b.len() && b[i] == b')' {
                    i += 1; // the closing parenthesis
                } else if i == b.len() {
                    open = Class::Pvar;
                }
            }
            b'"' => {
                // opening quote counts as code; interior as string
                i += 1;
                let breakable = depth > 0;
                while i < b.len() && b[i] != b'"' && !(breakable && breaks_at(b, i)) {
                    out[i] = Class::Str;
                    if b[i] == b'\\' && i + 1 < b.len() && !(breakable && breaks_at(b, i + 1)) {
                        out[i + 1] = Class::Str;
                        i += 1;
                    }
                    i += 1;
                }
                if i < b.len() && b[i] == b'"' {
                    i += 1; // closing quote
                } else if i == b.len() {
                    open = Class::Str;
                }
            }
            b'\'' => {
                // single-quoted string (cfg.lex STRING2): no escape
                // processing, may span lines
                i += 1;
                let breakable = depth > 0;
                while i < b.len() && b[i] != b'\'' && !(breakable && breaks_at(b, i)) {
                    out[i] = Class::Str;
                    i += 1;
                }
                if i < b.len() && b[i] == b'\'' {
                    i += 1; // closing tick
                } else if i == b.len() {
                    open = Class::Str;
                }
            }
            _ => i += 1,
        }
    }
    (out, open)
}

/// Just past the `(` when the `$` at `i` opens a pvar that cfg.lex
/// reads in state PVAR_P: `$(` (`{VAR_MARK}{LPAREN}`) or `$name(`
/// (`{ID}{LPAREN}` after the mark, `ID` being `{LETTER_}{ALPHANUM}*`).
fn pvar_open(b: &[u8], i: usize) -> Option<usize> {
    let mut j = i + 1;
    if b.get(j)
        .is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_')
    {
        while b
            .get(j)
            .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
        {
            j += 1;
        }
    }
    (b.get(j) == Some(&b'(')).then_some(j + 1)
}

/// Line starts of a text, built once so each byte offset → (line,
/// col) lookup is a binary search instead of a rescan from the top.
/// Rescanning made every scanner quadratic in the size of the file.
pub(crate) struct Lines {
    starts: Vec<usize>,
    len: usize,
}

impl Lines {
    pub(crate) fn new(text: &str) -> Self {
        let mut starts = vec![0];
        starts.extend(
            text.bytes()
                .enumerate()
                .filter(|&(_, c)| c == b'\n')
                .map(|(i, _)| i + 1),
        );
        Lines {
            starts,
            len: text.len(),
        }
    }

    /// (0-based line, 0-based byte col) → byte offset; past the end
    /// clamps to the end.
    pub(crate) fn offset(&self, line: u32, col: u32) -> usize {
        self.starts
            .get(line as usize)
            .map_or(self.len, |s| (s + col as usize).min(self.len))
    }

    /// Byte offset → (0-based line, 0-based byte col); offsets past
    /// the end clamp to the end.
    pub(crate) fn line_col(&self, offset: usize) -> (u32, u32) {
        let offset = offset.min(self.len);
        // the last start that is <= offset
        let line = self.starts.partition_point(|&s| s <= offset) - 1;
        (line as u32, (offset - self.starts[line]) as u32)
    }
}

/// Word byte, for callers outside this module.
pub fn is_word_byte(c: u8) -> bool {
    is_word(c)
}

fn is_word(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

macro_rules! static_regex {
    ($name:ident, $pat:expr) => {
        fn $name() -> &'static regex::Regex {
            static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
            RE.get_or_init(|| regex::Regex::new($pat).expect("a regex literal compiles"))
        }
    };
}

static_regex!(re_loadmodule, r#"loadmodulex?\s*\(?\s*["']([^"'\n]+)["']"#);
static_regex!(
    re_route_def,
    r#"(?s)(request_route|reply_route|onreply_route|failure_route|branch_route|event_route|onsend_route|route)\s*(?:\[\s*["']?([A-Za-z0-9_.:-]+)["']?\s*\])?\s*\{"#
);
static_regex!(
    re_route_ref,
    r#"route\s*\(\s*["']?([A-Za-z0-9_.:-]+)["']?\s*[,)]"#
);
static_regex!(
    re_include,
    r#"(?:#!|!!)?(?:include_file|import_file)\s*["']([^"'\n]+)["']"#
);
static_regex!(
    re_modparam_ctx,
    r#"modparamx?\s*\(\s*(?:"([^"\n]+)"|'([^'\n]+)')\s*,\s*(?:"[^"\n]*|'[^'\n]*)?$"#
);

/// One `#!define`-family directive: the name it binds, the value it
/// binds it to, and where the NAME sits.
#[derive(Debug, Clone, PartialEq)]
pub struct Define {
    /// The bound name.
    pub name: String,
    /// The value as cfg.lex 6.1.5 collects it: it drops a backslash
    /// and the newline after it (line 1431) and keeps every other
    /// character (line 1439).  Empty for a bare `#!define NAME`, and
    /// for the `defenv` family, whose value the environment holds.
    pub value: String,
    /// The directive keyword as written (`define`, `substdef`, ...).
    pub directive: String,
    /// 0-based line of the NAME.
    pub line: u32,
    /// 0-based start column of the NAME.
    pub col: u32,
}

/// The directives that bind a bare identifier, per kamailio 6.1
/// `src/core/cfg.lex`.  Longest first: `def` is a prefix of `defexp`,
/// and matching in this order avoids binding the wrong keyword.
const DEFINING: &[&str] = &[
    "trydefenvs",
    "trydefenv",
    "trydefine",
    "redefine",
    "defexps",
    "defenvs",
    "trydef",
    "defexp",
    "defenv",
    "define",
    "redef",
    "def",
];

/// Every `#!define`-family directive in `text`.
///
/// Directives are read from the classifier's preprocessor runs, so a
/// `#!define` inside a string or a comment is not one, and a
/// backslash-continued directive is read whole — its continuation
/// lines are part of the value.
pub fn defines(text: &str) -> Vec<Define> {
    let class = classify(text);
    let lines = Lines::new(text);
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if class[i] != Class::Preproc {
            i += 1;
            continue;
        }
        let start = i;
        while i < b.len() && class[i] == Class::Preproc {
            i += 1;
        }
        if let Some(d) = parse_define(text, &lines, start, i) {
            out.push(d);
        }
    }
    out
}

/// Parse one preprocessor run (`text[start..end]`) as a definition.
///
/// Two shapes bind a name: the plain `#!define NAME value` family, and
/// `#!substdef "!NAME!value!g"`, whose first character after the quote
/// is the delimiter — whatever it happens to be.
fn parse_define(text: &str, lines: &Lines, start: usize, end: usize) -> Option<Define> {
    let run = text.get(start..end)?;
    // PREP_START is "#!" or "!!"
    let rest = run.strip_prefix("#!").or_else(|| run.strip_prefix("!!"))?;
    let after_kw = |k: &str| {
        rest.strip_prefix(k)
            .filter(|r| r.starts_with([' ', '\t']))
            .map(|r| (k.len(), r))
    };

    if let Some((kw_len, r)) = after_kw("substdefs").or_else(|| after_kw("substdef")) {
        let q = r.find('"')?;
        let body = &r[q + 1..];
        let mut chars = body.char_indices();
        let (_, delim) = chars.next()?;
        let first = body[delim.len_utf8()..].find(delim)? + delim.len_utf8();
        let name = &body[delim.len_utf8()..first];
        if name.is_empty() {
            return None;
        }
        let value_start = first + delim.len_utf8();
        let value = body[value_start..]
            .find(delim)
            .map(|e| &body[value_start..value_start + e])
            .unwrap_or("");
        let name_off = 2 + kw_len + q + 1 + delim.len_utf8();
        let (line, col) = lines.line_col(start + name_off);
        return Some(Define {
            name: name.to_string(),
            value: value.to_string(),
            directive: if kw_len == 9 { "substdefs" } else { "substdef" }.to_string(),
            line,
            col,
        });
    }

    let (kw, r) = DEFINING
        .iter()
        .find_map(|k| after_kw(k).map(|(_, r)| (*k, r)))?;
    let name_off = r.len() - r.trim_start().len();
    let tail = &r[name_off..];
    let name_len = tail
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(tail.len());
    if name_len == 0 {
        return None;
    }
    // `NAME=VARIABLE` names an environment variable, whose value is
    // read when Kamailio starts (cfg.lex 6.1.5:2252 `pp_define_env`)
    let value = if kw.contains("defenv") {
        String::new()
    } else {
        tail[name_len..].replace("\\\n", "").trim().to_string()
    };
    let (line, col) = lines.line_col(start + 2 + kw.len() + name_off);
    Some(Define {
        name: tail[..name_len].to_string(),
        value,
        directive: kw.to_string(),
        line,
        col,
    })
}

/// Every identifier token in code or directive position.
///
/// Directive position counts because the preprocessor substitutes
/// textually: a name inside `#!ifdef` is a use of that name just as
/// much as one in a route body.
pub fn code_words(text: &str) -> Vec<Located> {
    let class = classify(text);
    let lines = Lines::new(text);
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if !is_word(b[i]) || !matches!(class[i], Class::Code | Class::Preproc) {
            i += 1;
            continue;
        }
        let start = i;
        while i < b.len() && is_word(b[i]) {
            i += 1;
        }
        // a bare number is not an identifier
        if b[start].is_ascii_digit() {
            continue;
        }
        let (line, col) = lines.line_col(start);
        out.push(Located {
            name: text[start..i].to_string(),
            line,
            col,
        });
    }
    out
}

/// A function call found in code position, with where each of its
/// top-level arguments begins.
#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    /// The called name as written.
    pub name: String,
    /// 0-based line of the name.
    pub line: u32,
    /// 0-based start column of the name.
    pub col: u32,
    /// 0-based (line, col) of the first real character of each
    /// top-level argument.  Empty for a call with no arguments.
    pub args: Vec<(u32, u32)>,
}

/// Every `name(...)` call in code position, with its argument
/// positions.
///
/// This is a scan, not a parse: it exists so inlay hints know where an
/// argument starts.  Commas inside strings or nested parentheses do
/// not split arguments, and a call written inside a string or a
/// comment is not a call.  Keywords like `if` and `route` come back
/// too — the catalogue lookup that consumes this simply will not know
/// them.
pub fn calls(text: &str) -> Vec<Call> {
    let class = classify(text);
    let lines = Lines::new(text);
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if !is_word(b[i]) || class[i] != Class::Code {
            i += 1;
            continue;
        }
        // a name is only a name when nothing wordy precedes it
        if i > 0 && is_word(b[i - 1]) {
            while i < b.len() && is_word(b[i]) {
                i += 1;
            }
            continue;
        }
        let name_start = i;
        while i < b.len() && is_word(b[i]) {
            i += 1;
        }
        let name_end = i;
        let mut j = i;
        while j < b.len() && (b[j] == b' ' || b[j] == b'\t') {
            j += 1;
        }
        if j >= b.len() || b[j] != b'(' || class[j] != Class::Code {
            continue;
        }
        // walk the argument list, tracking nesting and quotes so a
        // comma inside either is not a separator
        let mut depth = 0i32;
        let mut quote: Option<u8> = None;
        let mut seg_start = j + 1;
        let mut args: Vec<(u32, u32)> = Vec::new();
        let mut k = j;
        let mut closed = false;
        while k < b.len() {
            let c = b[k];
            match quote {
                Some(q) => {
                    if c == b'\\' {
                        k += 2;
                        continue;
                    }
                    if c == q {
                        quote = None;
                    }
                }
                None => match c {
                    b'"' | b'\'' => quote = Some(c),
                    b'(' => depth += 1,
                    b')' => {
                        depth -= 1;
                        if depth == 0 {
                            push_arg(text, &lines, seg_start, k, &mut args);
                            closed = true;
                            break;
                        }
                    }
                    b',' if depth == 1 => {
                        push_arg(text, &lines, seg_start, k, &mut args);
                        seg_start = k + 1;
                    }
                    _ => {}
                },
            }
            k += 1;
        }
        let (line, col) = lines.line_col(name_start);
        out.push(Call {
            name: text[name_start..name_end].to_string(),
            line,
            col,
            args: if closed { args } else { Vec::new() },
        });
        i = name_end;
    }
    out
}

/// Record `text[from..to]` as an argument, unless it is blank.
fn push_arg(text: &str, lines: &Lines, from: usize, to: usize, out: &mut Vec<(u32, u32)>) {
    let seg = &text[from..to.min(text.len())];
    let Some(off) = seg.find(|c: char| !c.is_whitespace()) else {
        return;
    };
    out.push(lines.line_col(from + off));
}

/// Every `loadmodule "x.so"` in code position, as bare module names.
pub fn loaded_modules(text: &str) -> Vec<Located> {
    loadmodule_statements(text)
        .into_iter()
        .map(|s| s.module)
        .collect()
}

/// One `loadmodule` statement and its byte extent.
pub(crate) struct LoadStatement {
    /// The module's bare name, at the `loadmodule` keyword.
    pub module: Located,
    /// Byte offset of the `loadmodule` keyword.
    pub start: usize,
    /// Byte extent of the path inside the quotes.
    pub path: std::ops::Range<usize>,
    /// Byte offset just past the statement: past the closing
    /// parenthesis of `loadmodule("x.so", ...)`, past the closing
    /// quote otherwise.
    pub end: usize,
}

/// Every `loadmodule`/`loadmodulex` statement in code position.
pub(crate) fn loadmodule_statements(text: &str) -> Vec<LoadStatement> {
    let classes = classify(text);
    let lines = Lines::new(text);
    let mut out = Vec::new();
    for c in re_loadmodule().captures_iter(text) {
        let whole = c.get(0).expect("capture group 0 is the whole match");
        if classes.get(whole.start()) != Some(&Class::Code) {
            continue; // inside a comment, string, or directive
        }
        // reject matches that are a tail of a longer identifier
        if whole.start() > 0 && is_word(text.as_bytes()[whole.start() - 1]) {
            continue;
        }
        let path = c.get(1).expect("group 1, the path, is not optional");
        let base = path
            .as_str()
            .rsplit('/')
            .next()
            .unwrap_or("")
            .trim_end_matches(".so");
        if base.is_empty() || base.contains('\0') {
            continue;
        }
        let (line, col) = lines.line_col(whole.start());
        let end = if whole.as_str().contains('(') {
            close_paren(text, &classes, whole.end(), 1).unwrap_or(whole.end())
        } else {
            whole.end()
        };
        out.push(LoadStatement {
            module: Located {
                name: base.to_string(),
                line,
                col,
            },
            start: whole.start(),
            path: path.range(),
            end,
        });
    }
    out
}

/// Just past the `)` that brings the parenthesis depth from `depth`
/// to zero, scanning code from `from`.
fn close_paren(text: &str, classes: &[Class], from: usize, mut depth: usize) -> Option<usize> {
    let b = text.as_bytes();
    for i in from..b.len() {
        if classes[i] != Class::Code {
            continue;
        }
        match b[i] {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            _ => {}
        }
    }
    None
}

/// Every `include_file "x"` / `import_file "x"` — bare in code
/// position or `#!`/`!!`-prefixed as a directive (both are legal per
/// cfg.lex); `name` is the quoted path verbatim.
pub fn includes(text: &str) -> Vec<Located> {
    include_links(text)
        .into_iter()
        .map(|l| Located {
            name: l.path,
            line: l.dir_line,
            col: l.dir_col,
        })
        .collect()
}

/// One include directive with the exact span of its quoted path (for
/// documentLink) alongside the directive's own position.
#[derive(Debug, Clone, PartialEq)]
pub struct IncludeLink {
    /// The quoted path, verbatim.
    pub path: String,
    /// 0-based line of the PATH (inside the quotes).
    pub line: u32,
    /// 0-based start byte column of the path.
    pub col: u32,
    /// Byte length of the path.
    pub len: u32,
    /// 0-based line of the directive keyword.
    pub dir_line: u32,
    /// 0-based start column of the directive keyword.
    pub dir_col: u32,
}

/// [`includes`] with the path spans preserved.
pub fn include_links(text: &str) -> Vec<IncludeLink> {
    let classes = classify(text);
    let lines = Lines::new(text);
    let b = text.as_bytes();
    let mut out = Vec::new();
    for c in re_include().captures_iter(text) {
        let whole = c.get(0).expect("capture group 0 is the whole match");
        let start = whole.start();
        let prefixed = whole.as_str().starts_with("#!") || whole.as_str().starts_with("!!");
        if prefixed {
            // must be the directive OPENER, not text inside another
            // directive's continued body
            if classes.get(start) != Some(&Class::Preproc)
                || (start > 0 && classes.get(start - 1) == Some(&Class::Preproc))
            {
                continue;
            }
        } else {
            if classes.get(start) != Some(&Class::Code) {
                continue;
            }
            // reject matches that are a tail of a longer identifier
            if start > 0 && is_word(b[start - 1]) {
                continue;
            }
        }
        let path = c.get(1).expect("group 1, the path, is not optional");
        if path.as_str().is_empty() || path.as_str().contains('\0') {
            continue;
        }
        let (dir_line, dir_col) = lines.line_col(start);
        let (line, col) = lines.line_col(path.start());
        out.push(IncludeLink {
            path: path.as_str().to_string(),
            line,
            col,
            len: (path.end() - path.start()) as u32,
            dir_line,
            dir_col,
        });
    }
    out
}

/// One `modparam("module", "param", ...)` call site.
#[derive(Debug, Clone, PartialEq)]
pub struct ModparamCall {
    /// First argument: the module name.
    pub module: String,
    /// Second argument: the parameter name.
    pub param: String,
    /// 0-based line of the PARAM name.
    pub line: u32,
    /// 0-based start column of the PARAM name (inside its quotes).
    pub col: u32,
}

static_regex!(
    re_modparam_call,
    r#"modparamx?\s*\(\s*["']([^"'\n]+)["']\s*,\s*["']([^"'\n]+)["']"#
);

/// Every `modparam("m", "p", ...)` / `modparamx(...)` in code
/// position, with the position of the parameter name.
pub fn modparam_calls(text: &str) -> Vec<ModparamCall> {
    modparam_statements(text)
        .into_iter()
        .map(|s| s.call)
        .collect()
}

/// One `modparam(...)` statement and its byte extent.
pub(crate) struct ModparamStatement {
    /// The module and parameter it names.
    pub call: ModparamCall,
    /// Byte offset of the `modparam` keyword.
    pub start: usize,
    /// Byte extent of the parameter name inside its quotes.
    pub param: std::ops::Range<usize>,
    /// Byte offset just past the closing parenthesis, or past the
    /// parameter name when the call is never closed.
    pub end: usize,
}

/// Every `modparam`/`modparamx` statement in code position.
pub(crate) fn modparam_statements(text: &str) -> Vec<ModparamStatement> {
    let classes = classify(text);
    let lines = Lines::new(text);
    let b = text.as_bytes();
    let mut out = Vec::new();
    for c in re_modparam_call().captures_iter(text) {
        let whole = c.get(0).expect("capture group 0 is the whole match");
        let start = whole.start();
        if classes.get(start) != Some(&Class::Code) {
            continue;
        }
        if start > 0 && is_word(b[start - 1]) {
            continue;
        }
        let (module, param) = (&c[1], &c[2]);
        if module.contains('\0') || param.contains('\0') {
            continue;
        }
        let pm = c.get(2).expect("group 2, the parameter, is not optional");
        let (line, col) = lines.line_col(pm.start());
        out.push(ModparamStatement {
            call: ModparamCall {
                module: module.to_string(),
                param: param.to_string(),
                line,
                col,
            },
            start,
            param: pm.range(),
            // the value argument can hold parentheses of its own
            end: close_paren(text, &classes, whole.end(), 1).unwrap_or(whole.end()),
        });
    }
    out
}

static_regex!(
    re_pvar_tok,
    r"\$[A-Za-z][A-Za-z0-9_.]*(?:\([A-Za-z0-9_.:>=-]*\))?"
);

/// Every pseudo-variable occurrence as (line, col, byte length).
/// Pvars inside strings COUNT — both quote styles produce the same
/// STRING token (cfg.lex STRING1/STRING2) and module fixups
/// interpolate the value afterwards; comments and `#!` directives
/// never contribute.
pub fn pvars(text: &str) -> Vec<(u32, u32, u32)> {
    let classes = classify(text);
    let lines = Lines::new(text);
    let mut out = Vec::new();
    for m in re_pvar_tok().find_iter(text) {
        match classes.get(m.start()) {
            Some(&Class::Code) | Some(&Class::Str) | Some(&Class::Pvar) => {}
            _ => continue,
        }
        let (line, col) = lines.line_col(m.start());
        out.push((line, col, (m.end() - m.start()) as u32));
    }
    out
}

/// Every route-family block definition (`request_route`,
/// `failure_route[x]`, `event_route[mod:event]`, ...).  Unnamed
/// blocks have an empty name: `request_route`/`reply_route` never
/// carry one, `onsend_route` only optionally (cfg.y accepts
/// `onsend_route[NAME]`).
pub fn route_defs(text: &str) -> Vec<Located> {
    route_blocks(text)
        .into_iter()
        .map(|b| Located {
            name: b.name,
            line: b.line,
            col: b.col,
        })
        .collect()
}

/// A route-family block definition with its full brace extent.
#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    /// Route name; empty for unnamed blocks (`request_route`, ...).
    pub name: String,
    /// Block keyword (`request_route`, `failure_route`, ...).
    pub kind: String,
    /// 0-based line of the keyword.
    pub line: u32,
    /// 0-based start column of the keyword.
    pub col: u32,
    /// 0-based line of the closing brace (last line if unterminated).
    pub end_line: u32,
    /// 0-based column just past the closing brace.
    pub end_col: u32,
    /// 0-based line of the route NAME (keyword line if unnamed).
    pub name_line: u32,
    /// 0-based start column of the route NAME (keyword col if unnamed).
    pub name_col: u32,
    /// The name is written in quotes, where no `#!define` replaces it.
    pub quoted: bool,
}

/// `text` with every comment blanked out, byte for byte.
fn without_comments<'a>(text: &'a str, classes: &[Class]) -> std::borrow::Cow<'a, str> {
    if !classes.contains(&Class::Comment) {
        return text.into();
    }
    let blanked = text
        .bytes()
        .zip(classes)
        .map(|(c, class)| if *class == Class::Comment { b' ' } else { c })
        .collect();
    String::from_utf8(blanked)
        .expect("a comment starts and ends between characters")
        .into()
}

/// Whether the name at a position stands in quotes, which makes it a
/// STRING token: no `#!define` replaces it (cfg.lex expands an ID).
pub(crate) fn is_quoted(text: &str, lines: &Lines, line: u32, col: u32) -> bool {
    lines
        .offset(line, col)
        .checked_sub(1)
        .is_some_and(|i| matches!(text.as_bytes()[i], b'"' | b'\''))
}

/// [`route_defs`] with block extents: braces are matched through the
/// comment/string classifier, so a `}` in a string or comment does not
/// close a block; an unterminated block extends to end of text.  A
/// comment can stand between any two tokens of the header.
pub fn route_blocks(text: &str) -> Vec<Block> {
    let classes = classify(text);
    let lines = Lines::new(text);
    let braces = match_braces(text, &classes);
    let b = text.as_bytes();
    let mut out = Vec::new();
    for c in re_route_def().captures_iter(&without_comments(text, &classes)) {
        let whole = c.get(0).expect("capture group 0 is the whole match");
        let start = whole.start();
        if classes.get(start) != Some(&Class::Code) {
            continue;
        }
        // reject matches that are a tail of a longer identifier
        if start > 0 && is_word(b[start - 1]) {
            continue;
        }
        let (line, col) = lines.line_col(start);
        // the match ends just past the opening brace
        let (end_line, end_col) = match braces.close_of(whole.end() - 1) {
            Some(p) => {
                let (l, c2) = lines.line_col(p);
                (l, c2 + 1)
            }
            None => lines.line_col(text.len()),
        };
        let (name_line, name_col) = c
            .get(2)
            .map(|m| lines.line_col(m.start()))
            .unwrap_or((line, col));
        out.push(Block {
            name: c.get(2).map(|m| m.as_str().to_string()).unwrap_or_default(),
            kind: c
                .get(1)
                .expect("group 1, the route kind, is not optional")
                .as_str()
                .to_string(),
            line,
            col,
            end_line,
            end_col,
            name_line,
            name_col,
            quoted: is_quoted(text, &lines, name_line, name_col),
        });
    }
    out
}

static_regex!(
    re_armed_route,
    r#"(t_on_failure|t_on_reply|t_on_branch)\s*\(\s*(?:"([A-Za-z0-9_.:-]+)"|'([A-Za-z0-9_.:-]+)')\s*\)"#
);

/// Every route name passed to `t_on_failure`, `t_on_reply` or
/// `t_on_branch`, with the block kind it names.
///
/// tm's `fixup_routes` looks each one up in its own list
/// (`src/modules/tm/tm.c`: `failure_rt`, `onreply_rt`, `branch_rt`).
/// `kamailio -c` accepts the name double- or single-quoted and rejects
/// it bare.  `t_on_branch_failure` names an `event_route` and is not
/// matched: event route names are not renamed.
pub fn armed_route_refs(text: &str) -> Vec<(Located, &'static str)> {
    let classes = classify(text);
    let lines = Lines::new(text);
    let b = text.as_bytes();
    let mut out = Vec::new();
    for c in re_armed_route().captures_iter(text) {
        let whole = c.get(0).expect("capture group 0 is the whole match");
        let start = whole.start();
        if classes.get(start) != Some(&Class::Code) || (start > 0 && is_word(b[start - 1])) {
            continue;
        }
        let kind = match &c[1] {
            "t_on_failure" => "failure_route",
            "t_on_reply" => "onreply_route",
            _ => "branch_route",
        };
        let name = c
            .get(2)
            .or_else(|| c.get(3))
            .expect("one quote style of the name always matches");
        let (line, col) = lines.line_col(name.start());
        out.push((
            Located {
                name: name.as_str().to_string(),
                line,
                col,
            },
            kind,
        ));
    }
    out
}

/// Every `route(name)` call site (excluding `*_route(...)` look-alikes).
pub fn route_refs(text: &str) -> Vec<Located> {
    let classes = classify(text);
    let lines = Lines::new(text);
    let re = re_route_ref();
    let mut out = Vec::new();
    for c in re.captures_iter(text) {
        let whole = c.get(0).expect("capture group 0 is the whole match");
        let start = whole.start();
        if classes.get(start) != Some(&Class::Code) {
            continue;
        }
        // exclude failure_route(...), onreply_route(...) etc.
        if start > 0 && is_word(text.as_bytes()[start - 1]) {
            continue;
        }
        let name = c.get(1).expect("group 1, the route name, is not optional");
        let (line, col) = lines.line_col(name.start());
        out.push(Located {
            name: name.as_str().to_string(),
            line,
            col,
        });
    }
    out
}

/// If the cursor (end of `line_prefix`) sits inside the *second*
/// string argument of a `modparam(...)`, return the module name from
/// the first argument.
pub fn modparam_context(line_prefix: &str) -> Option<String> {
    let re = re_modparam_ctx();
    re.captures(line_prefix)
        .and_then(|c| c.get(1).or_else(|| c.get(2)))
        .map(|m| m.as_str().to_string())
}

/// The `[A-Za-z0-9_]+` identifier covering byte column `col`, if any.
pub fn word_at(line: &str, col: usize) -> Option<String> {
    let b = line.as_bytes();
    if col >= b.len() || !is_word(b[col]) {
        return None;
    }
    let mut s = col;
    while s > 0 && is_word(b[s - 1]) {
        s -= 1;
    }
    let mut e = col;
    while e < b.len() && is_word(b[e]) {
        e += 1;
    }
    std::str::from_utf8(&b[s..e]).ok().map(|w| w.to_string())
}

/// Convert an LSP UTF-16 code-unit column to a byte offset in `line`,
/// clamping past-end positions to the line length and positions
/// inside a surrogate pair to the character's start.
pub fn utf16_to_byte(line: &str, utf16_col: u32) -> usize {
    let mut units = 0u32;
    for (byte_idx, ch) in line.char_indices() {
        if units >= utf16_col {
            return byte_idx;
        }
        let w = ch.len_utf16() as u32;
        if units + w > utf16_col {
            // inside a surrogate pair: clamp to the char start
            return byte_idx;
        }
        units += w;
    }
    line.len()
}

/// Convert a byte offset in `line` to an LSP UTF-16 code-unit column,
/// clamping past-end offsets to the line's length in units.
pub fn byte_to_utf16(line: &str, byte_col: usize) -> u32 {
    let mut units = 0u32;
    for (byte_idx, ch) in line.char_indices() {
        if byte_idx >= byte_col {
            return units;
        }
        units += ch.len_utf16() as u32;
    }
    units
}

/// The includes a config DEMONSTRABLY reads, skipping any whose
/// `#!ifdef` cannot be shown to hold.
///
/// The preprocessor decides whether an `include_file` is read at all.
/// A file inside a `#!ifdef` for a symbol nobody defined is never
/// opened — the real parser does not even report syntax errors in it
/// — and claiming such a file as part of that configuration is worse
/// than claiming nothing: it is analysed against a program it is not
/// part of, and the checker is run on a root that never reads it, so
/// its own errors go unreported and it looks clean when it is not.
///
/// Deliberately one-sided.  A conditional counts as HOLDING only when
/// the symbol is defined earlier in the same file; a symbol that
/// might arrive from an earlier include or the command line is
/// unknown, and an unknown conditional yields nothing.  Wrong that
/// way costs this feature for that file — the behaviour before it
/// existed.  Wrong the other way hides real errors.
pub fn active_includes(text: &str) -> Vec<Located> {
    // The names each line binds, read by [`defines`]: the same reader
    // hover and go-to-definition use, so a `#!define` inside a comment
    // or a string is not one, and every defining spelling cfg.lex has
    // is seen (`defexp`, `defenv NAME=VAR`, `substdef`, ...). A
    // `#!trydefenv[s]` binds only when its variable is set, which the
    // file cannot tell, so it never makes a conditional hold.
    let mut binds: std::collections::HashMap<u32, Vec<String>> = std::collections::HashMap::new();
    for d in defines(text) {
        if !d.directive.starts_with("trydefenv") {
            binds.entry(d.line).or_default().push(d.name);
        }
    }
    let mut defined: std::collections::HashSet<String> = std::collections::HashSet::new();
    // (this level holds, this level is knowable)
    let mut holds: Vec<bool> = Vec::new();
    let mut known: Vec<bool> = Vec::new();
    let mut live: std::collections::HashSet<u32> = std::collections::HashSet::new();
    // the conditional lines the scanner reads as directives: one inside
    // a comment or string opened in always-read code is text
    let conds: std::collections::HashMap<u32, &str> = conditional_lines(text).into_iter().collect();
    for (n, line) in text.lines().enumerate() {
        let n = n as u32;
        if let Some(&word) = conds.get(&n) {
            // `#!` or `!!`, the keyword, then its argument
            let arg = line
                .trim_start()
                .get(2 + word.len()..)
                .unwrap_or("")
                .split_whitespace()
                .next()
                .unwrap_or("");
            match word {
                "ifdef" => {
                    // only a SATISFIED ifdef is knowable: an unmet one
                    // may be met by something this file cannot see
                    let seen = defined.contains(arg);
                    holds.push(seen);
                    known.push(seen);
                    continue;
                }
                // an #!ifexp is evaluated from values this scan does not
                // track: unknown, like an #!ifndef — but it IS a level,
                // and its #!endif must not close the one around it
                "ifndef" | "ifexp" => {
                    holds.push(false);
                    known.push(false);
                    continue;
                }
                "else" => {
                    if let (Some(h), Some(k)) = (holds.last_mut(), known.last_mut()) {
                        *h = *k && !*h;
                        *k = false;
                    }
                    continue;
                }
                "endif" => {
                    holds.pop();
                    known.pop();
                    continue;
                }
                _ => {}
            }
        }
        if holds.iter().all(|h| *h) {
            // a definition in a region the preprocessor discards
            // (state IFDEF_SKIP) binds nothing
            if let Some(names) = binds.get(&n) {
                defined.extend(names.iter().cloned());
            }
            live.insert(n);
        }
    }
    includes(text)
        .into_iter()
        .filter(|inc| live.contains(&inc.line))
        .collect()
}
