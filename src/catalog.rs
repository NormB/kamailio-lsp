//! Module and core documentation catalog.
//!
//! Module docs are harvested from the generated plain-text `README`
//! that ships in every `src/modules/<name>/` directory of a Kamailio
//! source tree. Core-language docs (parameters, functions,
//! pseudo-variables) come from a kamailio-wiki checkout
//! (`docs/cookbooks/<version>/{core,pseudovariables}.md`).

use std::path::{Path, PathBuf};

/// Where a module catalogue came from.
///
/// What a module exports moves between releases, so a diagnostic that
/// does not say which version it judged against cannot be acted on:
/// the reader cannot tell a typo from a parameter their build has and
/// this catalogue does not.
///
/// This is about the MODULE catalogue only. Core docs come from a
/// `kamailioWiki` checkout and are a separate question — the modparam
/// check never consults them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CatalogOrigin {
    /// The vendored catalogue, at this upstream version.
    BuiltIn(String),
    /// A source tree the user pointed `kamailioSrc` at. It is exact
    /// for their build by construction, so it names no version.
    ConfiguredTree,
}

impl CatalogOrigin {
    /// How to name this catalogue inside a sentence.
    pub fn describe(&self) -> String {
        match self {
            Self::BuiltIn(v) => format!("Kamailio {v} (built in)"),
            Self::ConfiguredTree => "the configured source tree".to_string(),
        }
    }
}

/// One documented module symbol: a parameter or a function.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Item {
    /// Bare name (`fr_timer`, `t_relay`).
    pub name: String,
    /// Human detail: the param type (`integer`) or function signature.
    pub detail: String,
    /// What a hover shows under the detail. A harvest of a configured
    /// tree or wiki fills it with the first documentation paragraph,
    /// whitespace-collapsed, or with [`source_note`] for an entry no
    /// documentation describes. The vendored catalogues store none:
    /// the built-in loaders fill it with that note and a link to the
    /// upstream page ([`builtin_modules_at`], [`builtin_core`]).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub doc: String,
    /// The fragment id of the item's section on its upstream
    /// documentation page, or empty when that section has no stable
    /// one: a docbook `id` for a module item, a heading slug for a
    /// core item.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub anchor: String,
    /// Where the entry comes from when the documentation does not
    /// describe it.
    #[serde(default, skip_serializing_if = "Source::is_documented")]
    pub source: Source,
}

/// Where a catalogue entry comes from.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// A README heading or a cookbook section.
    #[default]
    Documented,
    /// A parameter a module's C `param_export_t` table exports and its
    /// README does not document.
    CTable,
    /// A function name a module's C export table gives the handler of
    /// a documented function, with the same parameter count.
    Alias {
        /// The documented function.
        of: String,
        /// The parameter count both entries export.
        params: String,
    },
    /// A name the core grammar accepts that the cookbook does not
    /// describe.
    Grammar,
}

impl Source {
    fn is_documented(&self) -> bool {
        *self == Self::Documented
    }
}

/// What can be said of an entry the documentation does not describe:
/// where it comes from. `module` names the module of a module entry.
/// The harvest and the built-in loaders both write it from here, so a
/// configured tree and the vendored catalogue say the same thing.
pub fn source_note(item: &Item, module: &str) -> Option<String> {
    match &item.source {
        Source::Documented => None,
        Source::CTable => Some(format!(
            "Exported by `{module}`; not documented in the module README."
        )),
        Source::Alias { of, params } => Some(format!(
            "Alias of `{of}`: the C sources export both names with the same handler \
             and {params} parameters."
        )),
        Source::Grammar => Some(format!(
            "The grammar accepts `{}`. The cookbook does not describe it.",
            item.name
        )),
    }
}

/// The harvested documentation of one Kamailio module.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ModuleDoc {
    /// Module name (directory name under `src/modules/`).
    pub name: String,
    /// Exported parameters (`modparam` targets).
    pub params: Vec<Item>,
    /// Exported script functions.
    pub functions: Vec<Item>,
}

/// Harvested documentation is untrusted input rendered as Markdown in
/// editor popups: strip raw HTML and neutralize links whose scheme is
/// not http(s) (`command:`, `javascript:`, ...) — the label survives.
fn sanitize_doc(text: &str) -> String {
    static HTML: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static LINK: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let html = HTML
        .get_or_init(|| regex::Regex::new(r"</?[A-Za-z][^>]*>").expect("a regex literal compiles"));
    let link = LINK.get_or_init(|| {
        regex::Regex::new(r"\[([^\]]*)\]\(([A-Za-z][A-Za-z0-9+.-]*):[^)]*\)")
            .expect("a regex literal compiles")
    });
    let no_html = html.replace_all(text, "");
    link.replace_all(&no_html, |c: &regex::Captures| {
        let scheme = c[2].to_ascii_lowercase();
        if scheme == "http" || scheme == "https" {
            c[0].to_string()
        } else {
            c[1].to_string()
        }
    })
    .into_owned()
}

/// The type spellings a parameter heading uses.
///
/// Kamailio normally parenthesises the type — `fr_timer (integer)` —
/// but `ims_qos` writes `terminate_dialog_on_rx_failure integer` with
/// no parentheses at all, and the type then ended up inside the name,
/// where no `modparam` could ever match it.  Only a word that really
/// is a type may be split off: `crl` and `script_counter` are real
/// parameters documented with no type, and `slack url` is an upstream
/// typo for `slack_url`, not a type annotation.  `integer` is the only
/// spelling 6.1.5 writes bare (`ims_qos` and `ims_qos_npn`, as in
/// 6.1.4); the rest are the spellings the same corpus uses inside the
/// parentheses.
const BARE_TYPE_WORDS: [&str; 8] = [
    "int", "integer", "string", "str", "float", "boolean", "bool", "flag",
];

/// `name` and `type` for a heading that annotates the type without
/// parentheses, or `None` when the title is not that shape.
fn split_bare_type(title: &str) -> Option<(&str, &str)> {
    let (name, ty) = title.rsplit_once(char::is_whitespace)?;
    let name = name.trim();
    if name.is_empty() || name.contains(char::is_whitespace) {
        return None;
    }
    let lowered = ty.to_ascii_lowercase();
    BARE_TYPE_WORDS
        .contains(&lowered.as_str())
        .then_some((name, ty))
}

/// Does this heading name an item, rather than a group of items?
///
/// `kazoo` groups its parameters — `4.1. amqp related` with the
/// parameters at `4.1.1.` — while `seas` documents `3.1.1. Return
/// value` under one of its functions.  The two are the same shape
/// upside down, and this is what tells them apart: an item carries a
/// signature or a type, a grouping or prose heading does not.
/// The script function a Functions-section heading names: the
/// identifier that starts it, followed by nothing, `(` or `)`.
///
/// What else sits in a Functions section is not a script function: a C
/// prototype (`int t_suspend(struct sip_msg *msg, ...)`, where a type
/// precedes the name), prose (`Common requirements`) and `db2_ops`'s
/// selects (`@db.query.query_id`). A `)` is accepted because `crypto`'s
/// 6.1.5 heading `crypto_netio_in)` lost its `(`; `crypto.c` exports
/// that name.
fn function_heading_name(title: &str) -> Option<&str> {
    let end = title
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(title.len());
    let name = &title[..end];
    if name.is_empty() || name.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let rest = title[end..].trim_start();
    (rest.is_empty() || rest.starts_with('(') || rest.starts_with(')')).then_some(name)
}

fn heading_is_item(title: &str) -> bool {
    title.contains('(') || split_bare_type(title).is_some()
}

/// The name and type a Parameters-section heading gives: `name
/// (type)`, `name(type)` (presence writes `db_url(str)` unspaced) and
/// `name type` (ims_qos writes no parentheses at all). The README
/// harvest and the docbook anchor match read headings through this
/// one rule, so a title names the same parameter in both.
fn param_heading(title: &str) -> (String, String) {
    match title.split_once('(') {
        Some((n, rest)) => (
            n.trim().to_string(),
            rest.trim_end_matches(')').trim().to_string(),
        ),
        None => match split_bare_type(title) {
            Some((n, ty)) => (n.to_string(), ty.to_string()),
            None => (title.to_string(), String::new()),
        },
    }
}

/// The README's lines, with each heading whose title lynx wrapped onto
/// the following lines joined back into one: a column-0 line holding
/// only a number (`6.11.`) and the column-0 lines after it, up to a
/// blank line. `rtpengine`'s 6.1.5 README writes
/// `rtpengine_subscribe_request(...)` that way, the only such heading
/// in the three pinned releases.
fn join_wrapped_headings(txt: &str) -> Vec<String> {
    static NUMBER: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let number = NUMBER.get_or_init(|| {
        regex::Regex::new(r"^(?:\d+\.)+\s*$").expect("the heading-number pattern is a valid regex")
    });
    let src: Vec<&str> = txt.lines().collect();
    let mut out = Vec::with_capacity(src.len());
    let mut i = 0;
    while i < src.len() {
        let line = src[i];
        i += 1;
        if number.is_match(line) {
            let mut title = String::new();
            while i < src.len() && !src[i].trim().is_empty() && !src[i].starts_with([' ', '\t']) {
                title.push_str(src[i].trim());
                i += 1;
            }
            if !title.is_empty() {
                out.push(format!("{} {title}", line.trim_end()));
                continue;
            }
        }
        out.push(line.to_string());
    }
    out
}

/// Parse one generated plain-text module `README`.
///
/// Structure (a lynx dump of the module docbook): numbered headings
/// at column 0, body paragraphs indented.  The Parameters/Functions
/// chapter usually sits at the top level (`3. Parameters`, items
/// `3.1. fr_timer (integer)`), but some modules nest the whole admin
/// guide one level down (`2.3. Parameters`, items `2.3.1. brokers
/// (string)`) — so section matching is DEPTH-RELATIVE: items are the
/// headings exactly one component deeper that share the section's
/// number prefix.  Titles match case-insensitively (`Exported
/// parameters` is real), with an optional `Exported ` prefix.  The
/// table of contents repeats every heading indented, so column 0 is
/// the anchor; chapters restart numbering per guide (the developer
/// guide has its own `1. Available Functions`), and any heading at
/// the section's depth or shallower ends it.
pub fn parse_readme_txt(module: &str, txt: &str) -> Result<ModuleDoc, String> {
    if txt.contains('\0') {
        return Err("input contains NUL bytes".into());
    }
    if txt.trim().is_empty() {
        return Err("empty input".into());
    }
    static HEADING: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let heading = HEADING.get_or_init(|| {
        regex::Regex::new(r"^((?:\d+\.)+)\s+(\S.*)$").expect("a regex literal compiles")
    });

    #[derive(PartialEq, Clone, Copy)]
    enum Section {
        Params,
        Functions,
        Other,
    }
    let mut section = Section::Other;
    // number prefix + component depth of the active section heading
    let mut sec_prefix = String::new();
    let mut sec_depth = 0usize;
    let mut out = ModuleDoc {
        name: module.to_string(),
        ..Default::default()
    };
    // (is_param, name, detail, doc-lines, doc-finished)
    let mut cur: Option<(bool, String, String, Vec<String>, bool)> = None;
    // the heading `cur` came from: its number prefix, its depth, and
    // whether it looked like an item.  A grouping heading is only
    // recognised as one when a deeper heading under it turns out to
    // be the real item, which is a fact from the NEXT heading.
    let mut cur_nums = String::new();
    let mut cur_depth = 0usize;
    let mut cur_is_item = false;
    // a Developer Guide chapter documents the C API other modules
    // call (`textops`' `load_textops`, `xprint`'s `int xprint(...)`)
    let mut developer_chapter = false;
    // each heading's title by its number, within the current chapter:
    // `tm` documents its C API as "7. TM Module API" / "7.2. Functions"
    let mut titles: std::collections::HashMap<String, String> = std::collections::HashMap::new();

    let flush = |cur: &mut Option<(bool, String, String, Vec<String>, bool)>,
                 out: &mut ModuleDoc| {
        if let Some((is_param, name, detail, lines, _)) = cur.take() {
            if name.is_empty() {
                return;
            }
            let doc = sanitize_doc(
                &lines
                    .join(" ")
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" "),
            );
            let it = Item {
                name,
                detail,
                doc,
                anchor: String::new(),
                source: Source::Documented,
            };
            if is_param {
                out.params.push(it);
            } else {
                out.functions.push(it);
            }
        }
    };

    let lines = join_wrapped_headings(txt);
    for line in lines.iter().map(String::as_str) {
        // `Chapter N. <title>` is not a numbered heading, so a chapter
        // was invisible here — and `carrierroute` and `matrix` put
        // their database parameters in one of their own, items
        // restarting at `1.` at the top level.  Eleven parameters per
        // module went unharvested, and every configuration setting
        // one of them was warned about a parameter that exists.
        if let Some(rest) = line.strip_prefix("Chapter ")
            && rest.starts_with(|c: char| c.is_ascii_digit())
        {
            flush(&mut cur, &mut out);
            let title = rest.split_once(". ").map_or("", |(_, t)| t);
            developer_chapter = title.to_ascii_lowercase().contains("developer");
            titles.clear();
            if title.to_ascii_lowercase().contains("parameter") {
                section = Section::Params;
                sec_prefix = String::new();
                sec_depth = 0;
            } else {
                section = Section::Other;
            }
            continue;
        }
        if let Some(c) = heading.captures(line) {
            let nums = c[1].to_string();
            let depth = nums.bytes().filter(|b| *b == b'.').count();
            let title = c[2].trim();
            titles.insert(nums.clone(), title.to_string());
            let lowered = title.to_ascii_lowercase();
            let bare = lowered.strip_prefix("exported ").unwrap_or(&lowered);
            if bare == "parameters" || bare == "functions" {
                flush(&mut cur, &mut out);
                // the heading this section sits under: `7.` for `7.2.`
                let parent = nums
                    .trim_end_matches('.')
                    .rsplit_once('.')
                    .map(|(p, _)| format!("{p}."));
                let under_api = parent
                    .and_then(|p| titles.get(&p))
                    .is_some_and(|t| t.split_whitespace().any(|w| w == "API"));
                section = if bare == "parameters" {
                    Section::Params
                } else if developer_chapter || under_api {
                    // C functions for other modules, not script functions
                    Section::Other
                } else {
                    Section::Functions
                };
                sec_prefix = nums;
                sec_depth = depth;
                continue;
            }
            // `cur` came from a heading that was NOT item-shaped and
            // this one, underneath it, is: the outer heading grouped
            // the items rather than being one, so it is dropped
            // unflushed and the item level moves down to here.  The
            // reverse nesting — an item-shaped heading with prose
            // under it, `seas`'s `Return value` — does not match, and
            // falls through to be ignored.
            let deepens = cur.is_some()
                && !cur_is_item
                && depth > cur_depth
                && nums.starts_with(&cur_nums)
                && heading_is_item(title);
            // `rtpengine` in 6.1.4 documents 86 parameters as
            // `5.1.`…`5.86.` and then drops back to `6.`, `7.`, … for
            // the last nine.  A heading at the chapter's own depth
            // normally ENDS the chapter; what makes this safe is that a
            // renumbered item still carries its type and a chapter
            // title (`15. Functions`) does not — across the whole 6.1.4
            // tree the only nine headings this admits are rtpengine's
            // nine real parameters.  5.8.8, 6.0.8 and 6.1.5 number all
            // of rtpengine's parameters inside chapter 5 (6.1.5:
            // `5.1.`…`5.95.`), so none of the shipped releases needs
            // this; a configured 6.1.4 tree still does.
            let renumbered =
                section != Section::Other && depth <= sec_depth && heading_is_item(title);
            let in_section = section != Section::Other && nums.starts_with(&sec_prefix);
            let is_item = renumbered
                || (in_section
                    && (deepens
                        || depth == sec_depth + 1
                        || (cur.is_some() && depth == cur_depth && depth > sec_depth)));
            if is_item {
                if deepens {
                    cur = None; // a group heading is not an item
                } else {
                    flush(&mut cur, &mut out);
                }
                match section {
                    Section::Params => {
                        let (name, detail) = param_heading(title);
                        cur = Some((true, name, detail, Vec::new(), false));
                    }
                    Section::Functions => {
                        // a heading that names no script function is
                        // kept as an unnamed item, which flush drops,
                        // so the section's structure is unchanged
                        let name = function_heading_name(title).unwrap_or("").to_string();
                        // a heading that lost its `(` (`crypto_netio_in)`)
                        // gets it back in the signature
                        let detail = match title.strip_prefix(name.as_str()) {
                            Some(rest)
                                if !name.is_empty() && rest.trim_start().starts_with(')') =>
                            {
                                format!("{name}({}", rest.trim_start())
                            }
                            _ => title.to_string(),
                        };
                        cur = Some((false, name, detail, Vec::new(), false));
                    }
                    Section::Other => {}
                }
                cur_nums = nums;
                cur_depth = depth;
                // a prose heading at the item level is only PROVISIONALLY
                // an item: if an item-shaped heading turns up under it,
                // it was a group all along and is retracted above
                cur_is_item = heading_is_item(title);
                continue;
            }
            flush(&mut cur, &mut out);
            if depth <= sec_depth {
                // a sibling or shallower chapter ends the section
                section = Section::Other;
                continue;
            }
            // deeper than an item: either a grouping heading whose
            // own items come next, or a sub-subsection of the item
            // just closed.  Remember it either way — which one it was
            // is decided by the heading that follows.
            if section != Section::Other && nums.starts_with(&sec_prefix) {
                cur_nums = nums;
                cur_depth = depth;
                cur_is_item = false;
            }
            continue;
        }
        if let Some((_, _, _, lines, finished)) = cur.as_mut() {
            // body paragraphs are indented; anything at column 0
            // (example blocks, rules) ends the doc summary
            if !line.starts_with(' ') && !line.trim().is_empty() {
                *finished = true;
                continue;
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                if !lines.is_empty() {
                    *finished = true; // first paragraph complete
                }
            } else if !*finished {
                lines.push(trimmed.to_string());
            }
        }
    }
    flush(&mut cur, &mut out);
    Ok(out)
}

/// Where a tree keeps its modules, one directory each, by path under
/// the tree's root, in the order they are tried: `src/modules` (a
/// Kamailio source checkout), then `modules` (being pointed at `src/`
/// itself).
pub const MODULES_DIRS: &[&str] = &["src/modules", "modules"];
/// A module's documentation, by name under its directory.
pub const MODULE_README: &str = "README";
/// Where a tree keeps the shared library a module's table can splice
/// macros from, in the order they are tried: Kamailio keeps it at
/// `src/lib`; a tree rooted inside `src` has it alongside `modules`.
pub const LIB_DIRS: &[&str] = &["src/lib", "lib"];
/// The extension of the C sources the harvest reads.
pub const C_SOURCE_EXT: &str = "c";
/// The extension of the C headers the harvest reads.
pub const C_HEADER_EXT: &str = "h";

/// `rel`, a `/`-separated path, under `root`, one component at a time,
/// so the result uses the platform's separator throughout.
fn under(root: &Path, rel: &str) -> PathBuf {
    rel.split('/').fold(root.to_path_buf(), |p, c| p.join(c))
}

/// The modules directory of a tree: the first of [`MODULES_DIRS`] when
/// it is a directory, else the second.
fn modules_dir(tree_root: &Path) -> PathBuf {
    let nested = under(tree_root, MODULES_DIRS[0]);
    if nested.is_dir() {
        nested
    } else {
        under(tree_root, MODULES_DIRS[1])
    }
}

/// The outcome of reading one module's C parameter tables.
pub struct ModuleCParams {
    /// Every `modparam` name found, in declaration order.
    pub names: Vec<String>,
    /// Whether every table resolved fully. A table that splices in a
    /// macro we could not find leaves this false: the name set is then
    /// possibly short, so it must not be used to drop anything.
    pub complete: bool,
}

/// Skip ASCII whitespace in place.
fn skip_ws(b: &[u8], i: &mut usize) {
    while *i < b.len() && b[*i].is_ascii_whitespace() {
        *i += 1;
    }
}

/// Strip C comments so a commented-out table entry cannot be read as
/// an export. String and character literals are copied through: a
/// `//` inside a literal is text, not a comment.
fn strip_c_comments(src: &str) -> String {
    let b = src.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0usize;
    while i < b.len() {
        match b[i] {
            q @ (b'"' | b'\'') => {
                let start = i;
                i += 1;
                while i < b.len() {
                    if b[i] == b'\\' {
                        i += 2;
                        continue;
                    }
                    if b[i] == q {
                        i += 1;
                        break;
                    }
                    i += 1;
                }
                out.extend_from_slice(&b[start..i.min(b.len())]);
            }
            b'/' if i + 1 < b.len() && b[i + 1] == b'/' => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if i + 1 < b.len() && b[i + 1] == b'*' => {
                i += 2;
                while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(b.len());
                out.push(b' ');
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Every `modparam` name declared by the `param_export_t` tables in
/// one C source file, in declaration order and de-duplicated.
///
/// This is the list `modparam()` is checked against when Kamailio
/// starts, so it decides which parameters exist; a module README only
/// says what they mean.
pub fn parse_param_export_tables(src: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut complete = true;
    scan_param_tables(
        src,
        &std::collections::BTreeMap::new(),
        &mut names,
        &mut complete,
    );
    names
}

/// Find every `param_export_t <ident>[] = { ... }` initialiser and
/// collect the names it declares.
fn scan_param_tables(
    src: &str,
    macros: &std::collections::BTreeMap<String, String>,
    out: &mut Vec<String>,
    complete: &mut bool,
) {
    const TY: &str = "param_export_t";
    let stripped = strip_c_comments(src);
    let b = stripped.as_bytes();
    let mut search = 0usize;

    while let Some(rel) = stripped[search..].find(TY) {
        let at = search + rel;
        search = at + TY.len();
        // a whole token, not the tail of some other identifier
        if at > 0 && (b[at - 1].is_ascii_alphanumeric() || b[at - 1] == b'_') {
            continue;
        }
        // only `<ident>[] = {` opens a table; a prototype or a
        // `param_export_t *` parameter does not
        let mut i = search;
        skip_ws(b, &mut i);
        let id = i;
        while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
            i += 1;
        }
        if i == id {
            continue;
        }
        let mut shaped = true;
        for expect in *b"[]=" {
            skip_ws(b, &mut i);
            if i >= b.len() || b[i] != expect {
                shaped = false;
                break;
            }
            i += 1;
        }
        if !shaped {
            continue;
        }
        skip_ws(b, &mut i);
        if i >= b.len() || b[i] != b'{' {
            continue;
        }
        search = collect_table_entries(&stripped, i, macros, out, complete, 8);
    }
}

/// Read one table initialiser, `start` at its opening brace, and
/// return the index just past its close.
///
/// Each entry opens a brace one level inside the table and its name is
/// the literal that opens it, so `{0, 0, 0}` terminators contribute
/// nothing and a literal deeper inside an entry's value is an argument
/// rather than a name.
fn collect_table_entries(
    src: &str,
    start: usize,
    macros: &std::collections::BTreeMap<String, String>,
    out: &mut Vec<String>,
    complete: &mut bool,
    budget: u8,
) -> usize {
    let b = src.as_bytes();
    let mut i = start;
    let mut depth = 0usize;

    while i < b.len() {
        match b[i] {
            b'{' => {
                depth += 1;
                if depth == 2 {
                    let mut j = i + 1;
                    skip_ws(b, &mut j);
                    if j < b.len() && b[j] == b'"' {
                        let s = j + 1;
                        let mut e = s;
                        while e < b.len() && b[e] != b'"' {
                            if b[e] == b'\\' {
                                e += 1;
                            }
                            e += 1;
                        }
                        let name = &src[s..e.min(src.len())];
                        if !name.is_empty() && !out.iter().any(|n| n == name) {
                            out.push(name.to_string());
                        }
                    }
                }
                i += 1;
            }
            b'}' => {
                if depth == 0 {
                    break;
                }
                depth -= 1;
                i += 1;
                if depth == 0 {
                    break;
                }
            }
            b'#' => {
                // A preprocessor directive brackets entries
                // conditionally — `tm` guards one behind
                // `USE_DNS_FAILOVER`, `tls` behind `KSR_SSL_ENGINE`. A
                // catalogue wants the union of both arms, so skip the
                // directive rather than reading `ifdef` as a macro
                // this parser cannot find.
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            c if depth == 1 && (c.is_ascii_alphabetic() || c == b'_') => {
                // A bare identifier between entries is a macro that
                // splices in more of them. `matrix` assembles its
                // WHOLE table this way — `matrix_DB_URL`,
                // `matrix_DB_TABLE`, `matrix_DB_COLS` from
                // `db_matrix.h` — so without expansion the module
                // reads as exporting nothing at all.
                let s = i;
                while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                    i += 1;
                }
                match macros.get(&src[s..i]) {
                    Some(body) if budget > 0 => {
                        let wrapped = format!("{{{body}}}");
                        collect_table_entries(&wrapped, 0, macros, out, complete, budget - 1);
                    }
                    _ => *complete = false,
                }
            }
            _ => i += 1,
        }
    }
    i
}

/// `#define <name> ...` bodies that look like table entries.
///
/// Only the ones containing a `{"` are kept: those are the ones a
/// parameter table can splice in.
fn collect_entry_macros(
    files: &[std::path::PathBuf],
) -> std::collections::BTreeMap<String, String> {
    let mut out = std::collections::BTreeMap::new();
    for f in files {
        let Some(text) = read_lossy(f) else {
            continue;
        };
        let stripped = strip_c_comments(&text);
        let mut lines = stripped.lines();
        while let Some(line) = lines.next() {
            let Some(rest) = line.trim_start().strip_prefix("#define") else {
                continue;
            };
            let rest = rest.trim_start();
            let end = rest
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .unwrap_or(rest.len());
            if end == 0 {
                continue;
            }
            let name = rest[..end].to_string();
            let mut body = rest[end..].to_string();
            while body.trim_end().ends_with('\\') {
                let Some(next) = lines.next() else { break };
                body.push(' ');
                body.push_str(next);
            }
            let body = body.replace('\\', " ");
            if body.contains("{\"") {
                out.insert(name, body);
            }
        }
    }
    out
}

/// Read a harvested file, decoding it lossily.
///
/// Upstream files are not all UTF-8: `auth_web3`'s 6.1.5 README spells
/// `©` as the Latin-1 byte 0xA9, and two `permissions` headers in 5.8.8
/// are not UTF-8 either. `read_to_string` refuses such a file whole,
/// which dropped the module from the catalogue; a replaced character in
/// prose or a comment changes nothing this harvester reads. The same
/// reasoning as `logic::read_config`.
fn read_lossy(path: &Path) -> Option<String> {
    std::fs::read(path)
        .ok()
        .map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// Every C source under `root`, plus its headers when asked.
fn c_sources(root: &Path, headers: bool) -> Vec<std::path::PathBuf> {
    let mut files = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in entries.flatten() {
            let path = e.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|x| x == C_SOURCE_EXT)
                || (headers && path.extension().is_some_and(|x| x == C_HEADER_EXT))
            {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}

/// The shared library tree a module's table can splice macros from:
/// the first of [`LIB_DIRS`] that is a directory.
fn lib_dir(tree_root: &Path) -> Option<std::path::PathBuf> {
    LIB_DIRS
        .iter()
        .map(|d| under(tree_root, d))
        .find(|candidate| candidate.is_dir())
}

/// Every `modparam` name a module exports, unioned across every
/// `param_export_t` table under its directory.
///
/// The union is deliberate. Over-collecting is permissive in both
/// directions this catalogue cares about — it drops fewer README
/// entries as phantoms and excuses fewer README examples — whereas
/// under-collecting warns at a configuration that is correct.
pub fn param_names_from_c(module_dir: &Path, tree_root: &Path) -> ModuleCParams {
    let mut macro_files = c_sources(module_dir, true);
    if let Some(lib) = lib_dir(tree_root) {
        macro_files.extend(c_sources(&lib, true));
    }
    let macros = collect_entry_macros(&macro_files);

    let mut names = Vec::new();
    let mut complete = true;
    for f in c_sources(module_dir, false) {
        let Some(src) = read_lossy(&f) else {
            continue;
        };
        scan_param_tables(&src, &macros, &mut names, &mut complete);
    }
    ModuleCParams { names, complete }
}

/// Functions a module's C sources export under a second name: an entry
/// of a `cmd_export_t` table whose handler and parameter count are a
/// documented function's, under a name the documentation does not use.
///
/// Kamailio writes an entry as `{"name", handler, nparams, fixup, ...}`,
/// the handler with or without a `(cmd_function)` cast, and may export
/// one name several times with different parameter counts and handlers
/// (`auth`'s `pv_www_authenticate`, 3 and 4 parameters), so the count
/// is part of the match. Comments are stripped first, so a
/// commented-out entry is not an export.
pub fn function_aliases_from_c(c_src: &str, documented: &[Item]) -> Vec<Item> {
    static TABLE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static ENTRY: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let table = TABLE.get_or_init(|| {
        regex::Regex::new(r"(?s)cmd_export_t\s+\w+\s*\[\s*\]\s*=\s*\{(.*?)\}\s*;")
            .expect("the cmd_export_t table pattern is a valid regex")
    });
    let entry = ENTRY.get_or_init(|| {
        regex::Regex::new(
            r#"\{\s*"([A-Za-z_][A-Za-z0-9_]*)"\s*,\s*(?:\(\s*cmd_function\s*\)\s*)?&?\s*([A-Za-z_][A-Za-z0-9_]*)\s*,\s*([0-9A-Za-z_]+)\s*,"#,
        )
        .expect("the cmd_export_t entry pattern is a valid regex")
    });
    let src = strip_c_comments(c_src);
    let exports: Vec<(&str, &str, &str)> = table
        .captures_iter(&src)
        .flat_map(|t| {
            let body = t.get(1).expect("the table pattern has one group").as_str();
            entry.captures_iter(body).map(|c| {
                (
                    c.get(1)
                        .expect("the entry pattern captures the name")
                        .as_str(),
                    c.get(2)
                        .expect("the entry pattern captures the handler")
                        .as_str(),
                    c.get(3)
                        .expect("the entry pattern captures the parameter count")
                        .as_str(),
                )
            })
        })
        .collect();
    let mut out: Vec<Item> = Vec::new();
    for (name, handler, count) in &exports {
        if documented.iter().any(|d| d.name == *name) || out.iter().any(|a| a.name == *name) {
            continue;
        }
        let Some(of) = exports
            .iter()
            .filter(|(n, h, k)| h == handler && k == count && n != name)
            .find_map(|(n, _, _)| documented.iter().find(|d| d.name == *n))
        else {
            continue;
        };
        let detail = match of.detail.strip_prefix(of.name.as_str()) {
            Some(rest) => format!("{name}{rest}"),
            None => name.to_string(),
        };
        let mut alias = Item {
            name: name.to_string(),
            detail,
            doc: String::new(),
            // an alias has no section of its own; it is documented in
            // the section of the function it shares a handler with
            anchor: of.anchor.clone(),
            source: Source::Alias {
                of: of.name.clone(),
                params: (*count).to_string(),
            },
        };
        // the note, then what the function it aliases says
        alias.doc = match source_note(&alias, "") {
            Some(note) if !of.doc.is_empty() => format!("{note} {}", of.doc),
            note => note.unwrap_or_default(),
        };
        out.push(alias);
    }
    out
}

/// Add the aliases a module's C sources define to its functions.
fn reconcile_function_aliases(doc: &mut ModuleDoc, module_dir: &Path) {
    let src: String = c_sources(module_dir, false)
        .iter()
        .filter_map(|p| read_lossy(p))
        .collect::<Vec<_>>()
        .join("\n");
    let aliases = function_aliases_from_c(&src, &doc.functions);
    doc.functions.extend(aliases);
}

/// Reconcile a README harvest against the module's C parameter tables.
///
/// The C table decides which parameters exist; the README decides what
/// they mean. Two conditions hold a module back to its README harvest
/// untouched: no table at all — `textops` and the other function-only
/// modules export none — and a table this parser could not fully
/// resolve. Either way a parser regression degrades to the previous
/// behaviour rather than deleting real parameters.
fn reconcile_params_with_c(doc: &mut ModuleDoc, module_dir: &Path, tree_root: &Path) {
    let found = param_names_from_c(module_dir, tree_root);
    if found.names.is_empty() {
        return;
    }
    let module = doc.name.clone();
    if found.complete {
        // a heading that misnames a parameter put an entry in the
        // catalogue for something the module never exported
        doc.params.retain(|p| found.names.contains(&p.name));
    }
    for name in found.names {
        if doc.params.iter().any(|p| p.name == name) {
            continue;
        }
        let mut item = Item {
            name,
            detail: String::new(),
            doc: String::new(),
            anchor: String::new(),
            source: Source::CTable,
        };
        item.doc = source_note(&item, &module).unwrap_or_default();
        doc.params.push(item);
    }
}

/// Harvest every module's `README` under a Kamailio source tree.
pub fn harvest_tree(tree_root: &Path) -> Vec<ModuleDoc> {
    harvest_modules(tree_root, false)
}

/// Harvest every module's `README`, and with `anchors` the id of each
/// item's section in the module's docbook sources (`doc/*.xml`).
///
/// Only the vendoring asks for anchors: a configured tree's hover
/// shows the README's own text, and the files read for anchors are
/// then not read at all, so the harvest cache keyed on what the
/// harvest reads is unaffected.
fn harvest_modules(tree_root: &Path, anchors: bool) -> Vec<ModuleDoc> {
    let mut out = Vec::new();
    let modules = modules_dir(tree_root);
    let Ok(entries) = std::fs::read_dir(&modules) else {
        return out;
    };
    for e in entries.flatten() {
        if !e.path().is_dir() {
            continue;
        }
        let name = e.file_name().to_string_lossy().into_owned();
        let readme = e.path().join(MODULE_README);
        if let Some(txt) = read_lossy(&readme)
            && let Ok(mut m) = parse_readme_txt(&name, &txt)
        {
            if anchors {
                // before the aliases, which take their function's anchor
                attach_docbook_anchors(&mut m, &e.path());
            }
            reconcile_params_with_c(&mut m, &e.path(), tree_root);
            reconcile_function_aliases(&mut m, &e.path());
            out.push(m);
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// One `<section>` of a module's docbook sources.
struct DocbookSection {
    /// Its `id`, or empty when it has none. Some modules put the id on
    /// the `<title>` instead; the published HTML does not render that
    /// one (measured: `mtree.f.mt_match` and `siputils.f.uri_param_any`
    /// appear on no 6.1.x page), so such a section links the page.
    id: String,
    /// The title's text: tags dropped, entities decoded, whitespace
    /// collapsed — the heading the README shows for it.
    title: String,
    /// Whether the nearest enclosing section titled `Parameters` or
    /// `Functions` (optionally `Exported ...`) is the parameters one
    /// (`Some(true)`), the functions one (`Some(false)`), or neither.
    in_params: Option<bool>,
}

/// The text of a docbook fragment as a reader sees it.
fn docbook_text(xml: &str) -> String {
    static TAG: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let tag = TAG.get_or_init(|| regex::Regex::new(r"<[^>]*>").expect("a regex literal compiles"));
    let text = tag
        .replace_all(xml, "")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&");
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Which item list a section title heads, by the README harvest's own
/// rule: `Parameters` or `Functions`, case-insensitive, with an
/// optional `Exported ` prefix.
fn chapter_kind(title: &str) -> Option<bool> {
    let lowered = title.to_ascii_lowercase();
    match lowered.strip_prefix("exported ").unwrap_or(&lowered) {
        "parameters" => Some(true),
        "functions" => Some(false),
        _ => None,
    }
}

/// Every titled `<section>` of one docbook file, in document order.
/// Commented-out sections are not sections.
fn docbook_sections(xml: &str) -> Vec<DocbookSection> {
    static TOKEN: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static ID: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let token = TOKEN.get_or_init(|| {
        regex::Regex::new(
            r"(?s)<!--.*?-->|<section\b([^>]*)>|</section\s*>|<title\b[^>]*>(.*?)</title\s*>",
        )
        .expect("a regex literal compiles")
    });
    let id_attr = ID.get_or_init(|| {
        regex::Regex::new(r#"\bid\s*=\s*"([^"]*)""#).expect("a regex literal compiles")
    });
    let id_of = |attrs: &str| {
        id_attr
            .captures(attrs)
            .map(|c| c[1].to_string())
            .unwrap_or_default()
    };
    // (id, title) of every open section, outermost first
    let mut open: Vec<(String, Option<String>)> = Vec::new();
    let mut out = Vec::new();
    for c in token.captures_iter(xml) {
        let whole = &c[0];
        if whole.starts_with("<!--") {
            continue;
        }
        if let Some(attrs) = c.get(1) {
            open.push((id_of(attrs.as_str()), None));
        } else if whole.starts_with("</section") {
            open.pop();
        } else if let Some((id, title)) = open.last_mut()
            && title.is_none()
        {
            let text = docbook_text(c.get(2).map_or("", |m| m.as_str()));
            *title = Some(text.clone());
            let id = id.clone();
            let in_params = open[..open.len() - 1]
                .iter()
                .rev()
                .find_map(|(_, t)| t.as_deref().and_then(chapter_kind));
            out.push(DocbookSection {
                id,
                title: text,
                in_params,
            });
        }
    }
    out
}

/// The anchor of one harvested item among its module's sections.
///
/// A function's README heading is its docbook title, so an exact title
/// match tells apart the signatures one name is documented under
/// (`path`'s `add_path()` and `add_path(user)`, each with its own id).
/// A section of the right list is preferred to one elsewhere with the
/// same title. The section found may have no id: the item then links
/// the page, not a neighbour's section.
fn docbook_anchor(sections: &[DocbookSection], item: &Item, is_param: bool) -> String {
    let names_it = |s: &&DocbookSection| {
        if is_param {
            param_heading(&s.title).0 == item.name
        } else {
            function_heading_name(&s.title) == Some(item.name.as_str())
        }
    };
    let in_list = |s: &DocbookSection| s.in_params == Some(is_param);
    let exact = |s: &DocbookSection| !is_param && s.title == item.detail;
    let candidates: Vec<&DocbookSection> = sections.iter().filter(names_it).collect();
    let first =
        |want: &dyn Fn(&DocbookSection) -> bool| candidates.iter().copied().find(|s| want(s));
    first(&|s| exact(s) && in_list(s))
        .or_else(|| first(&exact))
        .or_else(|| first(&in_list))
        .or_else(|| first(&|s| heading_is_item(&s.title)))
        .map(|s| s.id.clone())
        .unwrap_or_default()
}

/// Give each of a module's README items the id of its docbook section.
fn attach_docbook_anchors(doc: &mut ModuleDoc, module_dir: &Path) {
    let mut files: Vec<PathBuf> = std::fs::read_dir(module_dir.join("doc"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "xml"))
        .collect();
    files.sort();
    let sections: Vec<DocbookSection> = files
        .iter()
        .filter_map(|p| read_lossy(p))
        .flat_map(|xml| docbook_sections(&xml))
        .collect();
    for p in &mut doc.params {
        p.anchor = docbook_anchor(&sections, p, true);
    }
    for f in &mut doc.functions {
        f.anchor = docbook_anchor(&sections, f, false);
    }
}

/// The text of an ATX heading line (`### name`), as the renderer
/// reads it: up to six `#`, the closing `#` run dropped. Like
/// Python-Markdown, no space is required after the opening run.
fn atx_heading_text(line: &str) -> Option<&str> {
    static ATX: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let atx = ATX.get_or_init(|| {
        regex::Regex::new(r"^#{1,6}(.*?)#*\s*$").expect("a regex literal compiles")
    });
    atx.captures(line)
        .map(|c| c.get(1).map_or("", |m| m.as_str()).trim())
}

/// The id the published cookbook gives a heading: Python-Markdown's
/// `toc` slug — link targets and backslash escapes go, every character
/// that is not an ASCII word character, whitespace or `-` goes, the
/// rest is lower-cased and each run of `-` and whitespace becomes one
/// `-`. Measured against kamailio.org's 6.1.x pages: all 359 heading
/// ids of `core` and all 394 of `pseudovariables` match.
fn heading_slug(text: &str) -> String {
    static LINK: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let link = LINK.get_or_init(|| {
        regex::Regex::new(r"\[([^\]]*)\]\([^)]*\)").expect("a regex literal compiles")
    });
    let text = link.replace_all(text, "$1");
    let mut kept = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        // an escape keeps the character it escapes
        let c = if c == '\\' {
            chars.next().unwrap_or(c)
        } else {
            c
        };
        if c.is_ascii_alphanumeric() || c == '_' || c == '-' || c.is_ascii_whitespace() {
            kept.push(c.to_ascii_lowercase());
        }
    }
    let mut slug = String::with_capacity(kept.len());
    let mut sep = false;
    for c in kept.trim().chars() {
        if c == '-' || c.is_ascii_whitespace() {
            sep = true;
        } else {
            if sep {
                slug.push('-');
                sep = false;
            }
            slug.push(c);
        }
    }
    // a leading or trailing `-` survives the trim, as it does upstream
    if sep {
        slug.push('-');
    }
    slug
}

/// `slug`, made unique on its page the way Python-Markdown does it: a
/// repeat gets `_1`, and a slug already ending in `_N` counts on.
fn unique_slug(mut slug: String, used: &mut std::collections::HashSet<String>) -> String {
    while slug.is_empty() || used.contains(&slug) {
        slug = match slug.rsplit_once('_') {
            Some((stem, n)) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => {
                let next = n.parse::<u64>().map_or(1, |v| v + 1);
                format!("{stem}_{next}")
            }
            _ => format!("{slug}_1"),
        };
    }
    used.insert(slug.clone());
    slug
}

/// One section `md_walk` yields: its `##` heading, its `###` heading
/// (empty for an `##` that is itself an item), its first paragraph
/// and example, and its heading's id on the published page.
type MdSection = (String, String, String, String);

/// Shared heading-walker for the wiki cookbook markdown: yields
/// `(h2-section, h3-heading, first-paragraph, anchor)` entries,
/// skipping fenced code blocks. `h2`-level items are yielded with an
/// empty heading before their `###` children.
fn md_walk(md: &str) -> Result<Vec<MdSection>, String> {
    if md.contains('\0') {
        return Err("input contains NUL bytes".into());
    }
    if md.trim().is_empty() {
        return Err("empty input".into());
    }
    let mut out: Vec<MdSection> = Vec::new();
    let mut h2 = String::new();
    let mut cur: Option<(String, Vec<String>, bool)> = None;
    // every heading on the page takes an id, so every one counts
    // towards the numbering of a repeated slug
    let mut used: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut cur_anchor = String::new();
    // the first fenced block of the current section. The cookbook
    // documents 285 of its 330 sections with one, and it is where the
    // FORM is: a description of what a setting means does not say
    // what to type.
    let mut example: Vec<String> = Vec::new();
    let mut example_done = false;
    // an H2 that is itself an item is emitted the moment its heading
    // is read, so that it keeps its place in document order — its
    // body arrives afterwards and is written back by index
    let mut h2_body: Option<(usize, Vec<String>, bool)> = None;
    let mut in_fence = false;
    let finish_h2 = |h2_body: &mut Option<(usize, Vec<String>, bool)>, out: &mut Vec<MdSection>| {
        if let Some((idx, lines, _)) = h2_body.take() {
            out[idx].2 = sanitize_doc(
                &lines
                    .join(" ")
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" "),
            );
        }
    };
    /// Close a section: its first paragraph, then its example.
    fn close(
        h2: &str,
        cur: &mut Option<(String, Vec<String>, bool)>,
        anchor: &str,
        example: &mut Vec<String>,
        example_done: &mut bool,
        out: &mut Vec<MdSection>,
    ) {
        let taken = cur.take();
        let ex: Vec<String> = std::mem::take(example);
        *example_done = false;
        let Some((name, lines, _)) = taken else {
            return;
        };
        let mut doc = sanitize_doc(
            &lines
                .join(" ")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" "),
        );
        let ex: Vec<&String> = ex.iter().skip_while(|l| l.trim().is_empty()).collect();
        let body = ex.iter().map(|l| l.as_str()).collect::<Vec<_>>().join("\n");
        if !body.trim().is_empty() {
            if !doc.is_empty() {
                doc.push_str("\n\n");
            }
            doc.push_str(&format!("``` c\n{}\n```", body.trim_end()));
        }
        out.push((h2.to_string(), name, doc, anchor.to_string()));
    }

    for line in md.lines() {
        if line.trim_start().starts_with("```") {
            if in_fence {
                example_done = true;
            }
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            if !example_done {
                example.push(line.trim_end().to_string());
            }
            continue;
        }
        // the id this line takes on the page, when it is a heading
        let anchor = if line.starts_with('#') {
            atx_heading_text(line).map(|t| unique_slug(heading_slug(t), &mut used))
        } else {
            None
        };
        if let Some(h) = line.strip_prefix("## ") {
            close(
                &h2,
                &mut cur,
                &cur_anchor,
                &mut example,
                &mut example_done,
                &mut out,
            );
            finish_h2(&mut h2_body, &mut out);
            h2 = h.trim().to_string();
            // an H2 that is itself an item (pseudovariables.md mixes
            // levels): surface it with an empty h3 marker
            out.push((
                h2.clone(),
                String::new(),
                String::new(),
                anchor.unwrap_or_default(),
            ));
            h2_body = Some((out.len() - 1, Vec::new(), false));
            continue;
        }
        if let Some(h) = line.strip_prefix("### ") {
            close(
                &h2,
                &mut cur,
                &cur_anchor,
                &mut example,
                &mut example_done,
                &mut out,
            );
            finish_h2(&mut h2_body, &mut out);
            cur = Some((h.trim().to_string(), Vec::new(), false));
            cur_anchor = anchor.unwrap_or_default();
            continue;
        }
        if line.starts_with('#') {
            close(
                &h2,
                &mut cur,
                &cur_anchor,
                &mut example,
                &mut example_done,
                &mut out,
            );
            finish_h2(&mut h2_body, &mut out);
            continue;
        }
        // the H2's own body, until its first `###` entry or the next
        // heading: for `$avp` and `$var` that paragraph is the only
        // documentation the page has
        let sink = match cur.as_mut() {
            Some((_, lines, finished)) => Some((lines, finished)),
            None => h2_body.as_mut().map(|(_, l, f)| (l, f)),
        };
        if let Some((lines, finished)) = sink {
            let t = line.trim();
            if t.is_empty() {
                if !lines.is_empty() {
                    *finished = true;
                }
            } else if !*finished {
                lines.push(t.to_string());
            }
        }
    }
    close(
        &h2,
        &mut cur,
        &cur_anchor,
        &mut example,
        &mut example_done,
        &mut out,
    );
    finish_h2(&mut h2_body, &mut out);
    Ok(out)
}

/// Parse the wiki core cookbook (`core.md`): returns
/// `(parameters, functions)`. Parameters come from every `##
/// ... Parameters` section that documents cfg globals (Core, DNS,
/// TCP, TLS, SCTP, UDP, Blocklist, Real-Time); functions from `##
/// Core Functions`. Keywords, CLI parameters, and prose sections are
/// deliberately not symbols.
pub fn parse_core_cookbook_md(md: &str) -> Result<(Vec<Item>, Vec<Item>), String> {
    const PARAM_SECTIONS: &[&str] = &[
        "core parameters",
        "dns parameters",
        "tcp parameters",
        "tls parameters",
        "sctp parameters",
        "udp parameters",
        "blocklist parameters",
        "real-time parameters",
    ];
    let mut params = Vec::new();
    let mut functions = Vec::new();
    for (h2, h3, doc, anchor) in md_walk(md)? {
        if h3.is_empty() {
            continue;
        }
        let section = h2.to_ascii_lowercase();
        if PARAM_SECTIONS.contains(&section.as_str()) {
            // one heading may name a FAMILY:
            // `### tcp_source_ipv4, tcp_source_ipv6` documents two,
            // and taking the first word produced a parameter called
            // `tcp_source_ipv4,` — comma included, unhoverable — while
            // the rest vanished and looked undocumented ever after
            for name in h3.split(',') {
                let name = name.split_whitespace().next().unwrap_or("").to_string();
                if name.is_empty() || name.contains('(') || name.starts_with('$') {
                    continue;
                }
                params.push(Item {
                    name,
                    detail: h2.clone(),
                    doc: doc.clone(),
                    anchor: anchor.clone(),
                    source: Source::Documented,
                });
            }
        } else if section == "core functions" {
            let name = h3.split('(').next().unwrap_or("").trim().to_string();
            if name.is_empty() || name.contains(' ') {
                continue;
            }
            functions.push(Item {
                name,
                detail: h3.clone(),
                doc,
                anchor,
                source: Source::Documented,
            });
        }
    }
    Ok((params, functions))
}

/// Parse the routing blocks and control statements out of the core
/// cookbook (`core.md`).
///
/// Both live on the page the parameters and functions already come
/// from, under `## Routing Blocks` and `## Script Statements`, and
/// the harvester read past both — so hovering `request_route`
/// answered nothing and `if` completed as the word "keyword".
///
/// `### route block` is not an identifier: the name is its first
/// word and the heading survives in the detail, because "route
/// block" is what tells a reader which of the eight they are looking
/// at.
pub fn parse_core_blocks_md(md: &str) -> Result<(Vec<Item>, Vec<Item>), String> {
    /// Keywords with no section of their own, explained inside the
    /// statement they belong to.
    const EXPLAINED_UNDER: &[(&str, &str)] =
        &[("else", "if"), ("case", "switch"), ("default", "switch")];

    let mut routes = Vec::new();
    let mut statements = Vec::new();
    for (h2, h3, doc, anchor) in md_walk(md)? {
        if h3.is_empty() || doc.trim().is_empty() {
            continue;
        }
        let Some(name) = h3.split_whitespace().next() else {
            continue;
        };
        if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            continue;
        }
        let section = h2.to_ascii_lowercase();
        let (into, detail) = match section.as_str() {
            "routing blocks" => (&mut routes, "routing block"),
            "script statements" => (&mut statements, "control statement"),
            _ => continue,
        };
        into.push(Item {
            name: name.to_string(),
            // the heading as written when it says more than the name
            detail: if h3 == name {
                detail.to_string()
            } else {
                format!("{detail} — `{h3}`")
            },
            doc,
            anchor,
            source: Source::Documented,
        });
    }
    for (alias, parent) in EXPLAINED_UNDER {
        let Some(owner) = statements.iter().find(|s| &s.name == parent) else {
            continue;
        };
        let (doc, anchor) = (owner.doc.clone(), owner.anchor.clone());
        statements.push(Item {
            name: (*alias).to_string(),
            detail: format!("control statement — documented under `{parent}`"),
            doc,
            anchor,
            source: Source::Documented,
        });
    }
    Ok((routes, statements))
}

/// A grammar token name. It starts upper-case, and after that it may
/// hold anything identifier-shaped: `TCP_SOURCE_IPV4` carries digits,
/// and `SSLv23` carries a lower-case letter. Each narrowing of this
/// filter dropped tokens before their spelling was ever looked at,
/// and dropped them in silence — the same failure as `is_spelling`
/// had, one level up.
fn is_token(t: &str) -> bool {
    !t.is_empty()
        && t.starts_with(|c: char| c.is_ascii_uppercase())
        && t.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// A config-file spelling: lower-case, and it may contain DIGITS —
/// `tcp_source_ipv4`, `disable_503_translation`. Requiring letters
/// only dropped those silently, which is the shape of gap this whole
/// reconciliation exists to close.
fn is_spelling(w: &str) -> bool {
    !w.is_empty()
        && w.starts_with(|c: char| c.is_ascii_lowercase())
        && w.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

/// Every way this lexer lets you spell one token.
///
/// This dialect writes its alternatives UNQUOTED — `advertise|ADVERTISE`,
/// `workdir|wdir` — where the sibling server's lexer quotes them, so a
/// reader written for quoted alternatives returns nothing here.
///
/// Two shapes carry different meanings. Alternatives inside one group
/// (or one bare alternation) are ALIASES: `rewriteuri|seturi` is one
/// thing spelled two ways. Separate parenthesised groups are PARTS of
/// one spelling.
pub fn lexer_spellings(pattern: &str) -> Vec<String> {
    static GROUP: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let group =
        GROUP.get_or_init(|| regex::Regex::new(r"\(([^()]*)\)").expect("a regex literal compiles"));
    let words = |t: &str| -> Vec<String> {
        let quoted: Vec<String> = t
            .split('"')
            .filter(|w| is_spelling(w))
            .map(str::to_string)
            .collect();
        if !quoted.is_empty() {
            return quoted;
        }
        t.split('|')
            .map(str::trim)
            .filter(|w| is_spelling(w))
            .map(str::to_string)
            .collect()
    };
    let pattern = pattern.trim();
    let mut out = if pattern.contains('(') {
        let parts: Vec<String> = group
            .captures_iter(pattern)
            .filter_map(|c| words(&c[1]).into_iter().next())
            .collect();
        if parts.is_empty() {
            Vec::new()
        } else {
            vec![parts.join("_")]
        }
    } else {
        words(pattern)
    };
    let mut seen: Vec<String> = Vec::new();
    out.retain(|w| {
        if seen.contains(w) {
            return false;
        }
        seen.push(w.clone());
        true
    });
    out
}

/// Token to every spelling of it.
fn lexer_tokens(cfg_lex: &str) -> Vec<(String, Vec<String>)> {
    let mut out = Vec::new();
    for line in cfg_lex.split("\n%%").next().unwrap_or(cfg_lex).lines() {
        let mut it = line.splitn(2, [' ', '\t']);
        let (Some(tok), Some(pat)) = (it.next(), it.next()) else {
            continue;
        };
        if tok.is_empty() || !is_token(tok) {
            continue;
        }
        let ws = lexer_spellings(pat);
        if !ws.is_empty() {
            out.push((tok.to_string(), ws));
        }
    }
    out
}

/// The body of a named production.
fn production<'a>(cfg_y: &'a str, name: &str) -> Option<&'a str> {
    let start = cfg_y.find(&format!("\n{name}:"))? + 1;
    let rest = &cfg_y[start..];
    static NEXT: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let next =
        NEXT.get_or_init(|| regex::Regex::new(r"\n[a-z_]+:").expect("a regex literal compiles"));
    Some(match next.find(&rest[name.len() + 1..]) {
        Some(m) => &rest[..name.len() + 1 + m.start()],
        None => rest,
    })
}

/// Fill in what the grammar accepts and the cookbook never mentions.
///
/// The grammar decides what exists, the cookbook decides what it
/// says. A spelling the cookbook skips gets the documented
/// spelling's text and a pointer to it; a name documented under no
/// spelling gets a note, because offering nothing claims it does not
/// exist.
///
/// Globals are read from `assign_stm` alone. The `socket = { ... }`
/// attributes are assignable too — `bind = …;` — and reading every
/// `TOKEN EQUAL` in the file would turn all seven of them into core
/// parameters that no configuration can set at the top level.
fn reconcile_core_with_grammar(core: &mut CoreDocs, cfg_y: &str, cfg_lex: &str) {
    let Some(globals) = production(cfg_y, "assign_stm") else {
        return;
    };
    let assignable: Vec<&str> = globals
        .match_indices(" EQUAL")
        .filter_map(|(i, _)| globals[..i].rsplit(|c: char| c.is_whitespace()).next())
        .filter(|t| !t.is_empty() && is_token(t))
        .collect();
    // a call is a script FUNCTION only where its production builds an
    // action, which is what a route body executes
    let called: Vec<&str> = cfg_y
        .match_indices(" LPAREN")
        .filter(|(i, _)| {
            let rest = &cfg_y[*i..];
            let end = rest
                .find("\n\t|")
                .into_iter()
                .chain(rest.find("\n\t\t|"))
                .min()
                .unwrap_or(rest.len().min(400));
            rest[..end].contains("mk_action(")
        })
        .filter_map(|(i, _)| cfg_y[..i].rsplit(|c: char| c.is_whitespace()).next())
        .filter(|t| !t.is_empty() && is_token(t))
        .collect();

    let mut add_params: Vec<Item> = Vec::new();
    let mut add_functions: Vec<Item> = Vec::new();
    for (tok, spellings) in lexer_tokens(cfg_lex) {
        let is_global = assignable.contains(&tok.as_str());
        let is_called = called.contains(&tok.as_str());
        if !is_global && !is_called {
            continue;
        }
        // which LIST the documented spelling lives in matters: an
        // alias of a script function is a script function.
        // `rewriteuri` is a call and `seturi` is the same call, and
        // filing it under parameters offers it where a parameter
        // belongs and hides it where the call does.
        let documented = spellings.iter().find_map(|w| {
            core.params
                .iter()
                .find(|p| &p.name == w)
                .map(|d| (d, false))
                .or_else(|| {
                    core.functions
                        .iter()
                        .find(|f| &f.name == w)
                        .map(|d| (d, true))
                })
                .or_else(|| {
                    core.statements
                        .iter()
                        .find(|s| &s.name == w)
                        .map(|d| (d, false))
                })
        });
        let known = |core: &CoreDocs, w: &String| {
            core.params.iter().any(|p| &p.name == w)
                || core.functions.iter().any(|f| &f.name == w)
                || core.statements.iter().any(|s| &s.name == w)
        };
        match documented {
            Some((d, is_function)) => {
                let (doc, anchor, from) = (d.doc.clone(), d.anchor.clone(), d.name.clone());
                for w in spellings.iter().filter(|w| **w != from) {
                    if known(core, w)
                        || add_params.iter().any(|p| &p.name == w)
                        || add_functions.iter().any(|f| &f.name == w)
                    {
                        continue;
                    }
                    let kind = if is_function {
                        "core function"
                    } else {
                        "core parameter"
                    };
                    let item = Item {
                        name: w.clone(),
                        detail: format!("{kind} — the cookbook spells it `{from}`"),
                        doc: doc.clone(),
                        anchor: anchor.clone(),
                        source: Source::Documented,
                    };
                    if is_function {
                        add_functions.push(item);
                    } else {
                        add_params.push(item);
                    }
                }
            }
            None => {
                let Some(name) = spellings.first().cloned() else {
                    continue;
                };
                let mut item = Item {
                    detail: if is_called {
                        format!("core function — `{name}(...)`")
                    } else {
                        "core parameter".into()
                    },
                    name,
                    doc: String::new(),
                    anchor: String::new(),
                    source: Source::Grammar,
                };
                item.doc = source_note(&item, "").unwrap_or_default();
                if is_called {
                    add_functions.push(item);
                } else {
                    add_params.push(item);
                }
            }
        }
    }
    core.params.extend(add_params);
    core.functions.extend(add_functions);
}

/// Fill in the grammar's own names, given a source tree.
pub fn reconcile_with_tree(core: &mut CoreDocs, src_root: &Path) {
    let read = |p: &str| read_tree_file(src_root, p);
    reconcile_core_with_grammar(core, &read(GRAMMAR), &read(LEXER));
}

/// How this lexer spells a token.
///
/// This dialect writes its alternatives UNQUOTED — `advertise|ADVERTISE`,
/// `name|NAME` — where the sibling server's lexer quotes them. A
/// reader written for quoted alternatives finds nothing here.
fn lexer_spelling(cfg_lex: &str, token: &str) -> Option<String> {
    for line in cfg_lex.split("\n%%").next().unwrap_or(cfg_lex).lines() {
        let mut it = line.splitn(2, [' ', '\t']);
        let (Some(tok), Some(pat)) = (it.next(), it.next()) else {
            continue;
        };
        if tok != token {
            continue;
        }
        return lexer_spellings(pat).into_iter().next();
    }
    None
}

/// The attributes a `socket = { ... }` block accepts, from the
/// grammar production that parses them.
///
/// Membership is the grammar's, not the cookbook's — the rule that
/// makes `param_export_t` the authority for module parameters. The
/// two disagree here: `workers` is accepted and the cookbook's
/// attribute list does not mention it.
pub fn parse_socket_attrs_c(cfg_y: &str, cfg_lex: &str) -> Vec<String> {
    let Some(body) = cfg_y
        .split_once("socket_lattr:")
        .and_then(|(_, r)| r.split_once("socket_lattrs:"))
        .map(|(b, _)| b)
    else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    for alt in body.split('|') {
        let mut words = alt.split_whitespace();
        let (Some(tok), Some("EQUAL")) = (words.next(), words.next()) else {
            continue;
        };
        if !is_token(tok) {
            continue;
        }
        // the SHARED reader: a private copy drifted once already,
        // rejecting digits after the shared one was widened
        if let Some(w) = lexer_spelling(cfg_lex, tok)
            && !out.contains(&w)
        {
            out.push(w);
        }
    }
    out
}

/// The modifiers a `listen = <address>` line accepts after its
/// address, from the `LISTEN EQUAL id_lst ...` productions.
///
/// A different syntax from the brace form and a different set: three
/// bare words, in the order the grammar allows them.
pub fn parse_listen_modifiers_c(cfg_y: &str, cfg_lex: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in cfg_y.lines() {
        let Some((_, tail)) = line.split_once("LISTEN EQUAL id_lst") else {
            continue;
        };
        for tok in tail.split_whitespace() {
            if !is_token(tok) || tok.is_empty() {
                continue;
            }
            if let Some(w) = lexer_spelling(cfg_lex, tok)
                && !out.contains(&w)
            {
                out.push(w);
            }
        }
    }
    out
}

/// The cookbook's descriptions of the socket attributes: the
/// `- \`name\` - description` list in the `socket` section.
///
/// The separator is ` - `, not the `: ` the sibling server's manual
/// uses, and the list marker is `-` rather than `*`.
pub fn parse_socket_attrs_md(md: &str) -> Vec<Item> {
    let mut out = Vec::new();
    let mut in_socket = false;
    // every attribute is described in the one `socket` section
    let anchor = md_walk(md)
        .ok()
        .and_then(|s| s.into_iter().find(|(_, h3, _, _)| h3 == "socket"))
        .map(|(_, _, _, anchor)| anchor)
        .unwrap_or_default();
    for line in md.lines() {
        if let Some(h) = line.strip_prefix("### ") {
            in_socket = h.trim() == "socket";
            continue;
        }
        if line.starts_with("## ") {
            in_socket = false;
            continue;
        }
        if !in_socket {
            continue;
        }
        let t = line.trim();
        let Some(rest) = t.strip_prefix("- `").or_else(|| t.strip_prefix("* `")) else {
            continue;
        };
        let Some((name, desc)) = rest.split_once('`') else {
            continue;
        };
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            continue;
        }
        let desc = desc.trim_start().trim_start_matches('-').trim();
        out.push(Item {
            name: name.to_string(),
            detail: "socket attribute".into(),
            doc: sanitize_doc(desc),
            anchor: anchor.clone(),
            source: Source::Documented,
        });
    }
    out
}

/// The cookbook's `core.md` for a wiki checkout.
pub fn cookbook_core_md(wiki_root: &Path) -> Option<String> {
    read_lossy(&cookbook_dir(wiki_root)?.join(CORE_PAGE))
}

/// Reconcile one set of names against the cookbook's descriptions.
fn describe(accepted: Vec<String>, documented: &[Item], detail: &str) -> Vec<Item> {
    accepted
        .into_iter()
        .map(|name| match documented.iter().find(|d| d.name == name) {
            Some(d) => Item {
                name,
                detail: detail.to_string(),
                doc: d.doc.clone(),
                anchor: d.anchor.clone(),
                source: Source::Documented,
            },
            None => {
                let mut item = Item {
                    name,
                    detail: detail.to_string(),
                    doc: String::new(),
                    anchor: String::new(),
                    source: Source::Grammar,
                };
                item.doc = source_note(&item, "").unwrap_or_default();
                item
            }
        })
        .collect()
}

/// Both socket syntaxes a source tree accepts, described by the wiki.
pub fn harvest_socket_syntax(src_root: &Path, wiki_root: &Path) -> (Vec<Item>, Vec<Item>) {
    let read = |p: &str| read_tree_file(src_root, p);
    let y = read(GRAMMAR);
    let lex = read(LEXER);
    let documented = cookbook_core_md(wiki_root)
        .map(|md| parse_socket_attrs_md(&md))
        .unwrap_or_default();
    (
        describe(
            parse_socket_attrs_c(&y, &lex),
            &documented,
            "socket attribute",
        ),
        describe(
            parse_listen_modifiers_c(&y, &lex),
            &documented,
            "listen modifier",
        ),
    )
}

/// The log levels `xlog` accepts, read from the C `switch` that
/// parses them.
///
/// The set is not documentation anywhere a harvester can read it, it
/// differs between releases, and it differs from the set OpenSIPS
/// takes — so it comes from the source, like `param_export_t` does
/// for module parameters. The switch dispatches on the THIRD
/// character of the string, so a `case` letter that is not the third
/// character of the level it assigns means the shape has changed and
/// the pairing cannot be trusted; such a case is dropped rather than
/// guessed at.
///
/// Anchored on the `unknown log level` message in the default arm: it
/// is what distinguishes this switch from every other `case 'X':` in
/// a source tree.
pub fn parse_log_levels_c(src: &str) -> Vec<String> {
    static CASE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let case = CASE.get_or_init(|| {
        regex::Regex::new(r"case\s*'([A-Z])'\s*:[^;{}]*?(L_[A-Z][A-Z0-9_]*)")
            .expect("a regex literal compiles")
    });
    let Some(end) = src.find("unknown log level") else {
        return Vec::new();
    };
    // the switch body precedes its default arm; bound the window so a
    // switch far above the message cannot bleed into it
    let start = src[..end].rfind("switch").unwrap_or(0);
    let mut out: Vec<String> = Vec::new();
    for c in case.captures_iter(&src[start..end]) {
        let letter = c[1].chars().next().unwrap_or(' ');
        // `L_CRIT2` is the internal constant for the level a script
        // spells `L_CRIT`; the trailing digit is not part of the name
        let name = c[2].trim_end_matches(|ch: char| ch.is_ascii_digit());
        if name.chars().nth(2) != Some(letter) {
            continue;
        }
        if !out.iter().any(|n| n == name) {
            out.push(name.to_string());
        }
    }
    out
}

/// Where the level switch lives in a kamailio checkout. `xlog` is a
/// module here, not core, so the levels come from the module's own
/// source. A test holds this against the real tree, so a file moving
/// upstream fails rather than silently harvesting nothing.
const LEVEL_SOURCES: &[&str] = &["src/modules/xlog/xlog.c"];

/// The log levels a kamailio source tree accepts.
pub fn harvest_log_levels(src_root: &Path) -> Vec<String> {
    LEVEL_SOURCES
        .iter()
        .map(|f| read_tree_file(src_root, f))
        .map(|src| parse_log_levels_c(&src))
        .find(|v| !v.is_empty())
        .unwrap_or_default()
}

/// Parse the wiki pseudo-variables cookbook (`pseudovariables.md`):
/// every `##`/`###` heading naming a `$var` becomes an item. Names
/// are stored as `$` plus the leading word characters (`$avp`, not
/// `$avp(id)`); the heading's form (`$avp(id)`) is the detail.
pub fn parse_pvars_md(md: &str) -> Result<Vec<Item>, String> {
    static NAME: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let name_re = NAME.get_or_init(|| {
        regex::Regex::new(r"^\$([A-Za-z0-9_]+)").expect("a regex literal compiles")
    });
    let mut out: Vec<Item> = Vec::new();
    let push = |heading: &str, doc: String, out: &mut Vec<Item>| {
        // wiki markdown escapes some specials in headings: `$\_s(...)`
        let unescaped = heading.replace('\\', "");
        let Some(c) = name_re.captures(&unescaped) else {
            return;
        };
        let name = format!("${}", &c[1]);
        if out.iter().any(|i| i.name == name) {
            return; // the list section and per-var sections overlap
        }
        // the form the heading writes (`$branch(name)`), not the
        // label after ` - `, which is the page's description
        let detail = match unescaped.split_once(" - ") {
            Some((form, _)) => form.trim().to_string(),
            None => unescaped.trim().to_string(),
        };
        out.push(Item {
            name,
            detail,
            doc,
            // the page's id for this heading is a slug of the label,
            // so the vendored catalogue would carry the label in it;
            // the entry links the page instead
            anchor: String::new(),
            source: Source::Documented,
        });
    };
    for (h2, h3, doc, _) in md_walk(md)? {
        if h3.is_empty() {
            // an H2 that is itself a pvar section: `$avp`, `$var` and
            // the other containers are documented this way, and the
            // section's own paragraph is all the documentation there is
            if h2.starts_with('$') {
                push(&h2, doc, &mut out);
            }
            continue;
        }
        if h3.starts_with('$') {
            push(&h3, doc, &mut out);
        }
    }
    Ok(out)
}

/// Core-language documentation harvested from a kamailio-wiki
/// checkout.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct CoreDocs {
    /// Core script functions (`core.md`, "Core Functions").
    pub functions: Vec<Item>,
    /// Global core parameters (`core.md`, the parameter sections).
    pub params: Vec<Item>,
    /// Pseudo-variables (`pseudovariables.md`), names include the `$`.
    pub pvars: Vec<Item>,
    /// Routing blocks (`core.md`, "Routing Blocks"): the blocks a
    /// configuration is built out of.
    #[serde(default)]
    pub routes: Vec<Item>,
    /// Control statements (`core.md`, "Script Statements"): `if`,
    /// `switch`, `while`, plus the keywords those sections explain.
    #[serde(default)]
    pub statements: Vec<Item>,
    /// Attributes a `socket = { ... }` block accepts.
    #[serde(default)]
    pub socket_attrs: Vec<Item>,
    /// Modifiers a `listen = <address>` line accepts after its
    /// address — a different syntax and a different set.
    #[serde(default)]
    pub listen_modifiers: Vec<Item>,
    /// The log levels `xlog`'s level argument accepts, in the order
    /// the C switch lists them. Read from the source, not from prose,
    /// and not from the other server.
    #[serde(default)]
    pub log_levels: Vec<String>,
}

/// Where a wiki checkout keeps its cookbooks, one `<N.N.x>` directory
/// per stable release, by path under the checkout's root.
pub const COOKBOOKS_DIR: &str = "docs/cookbooks";

/// The cookbook directory inside a wiki checkout: either the given
/// path itself carries `core.md`, or the newest stable
/// `<N.N.x>` under [`COOKBOOKS_DIR`] is picked.
fn cookbook_dir(wiki_root: &Path) -> Option<PathBuf> {
    if wiki_root.join(CORE_PAGE).is_file() {
        return Some(wiki_root.to_path_buf());
    }
    let books = under(wiki_root, COOKBOOKS_DIR);
    let mut best: Option<((u32, u32), PathBuf)> = None;
    for e in std::fs::read_dir(&books).ok()?.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        // stable cookbooks are named N.N.x; ignore devel
        let Some(ver) = name.strip_suffix(".x") else {
            continue;
        };
        let Some((maj, min)) = ver.split_once('.') else {
            continue;
        };
        let (Ok(maj), Ok(min)) = (maj.parse::<u32>(), min.parse::<u32>()) else {
            continue;
        };
        if !e.path().join(CORE_PAGE).is_file() {
            continue;
        }
        if best.as_ref().is_none_or(|(v, _)| (maj, min) > *v) {
            best = Some(((maj, min), e.path()));
        }
    }
    best.map(|(_, p)| p)
}

/// The vendored core catalogue: what the core language looks like in
/// the version this release pins.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct BuiltinCore {
    /// The Kamailio version the docs were harvested from.
    pub version: String,
    /// The harvested core docs.
    pub core: CoreDocs,
}

impl CoreDocs {
    /// Every item list, with the cookbook page it is documented on.
    fn lists_mut(&mut self) -> [(CorePage, &mut Vec<Item>); 7] {
        [
            (CorePage::Core, &mut self.functions),
            (CorePage::Core, &mut self.params),
            (CorePage::Pseudovariables, &mut self.pvars),
            (CorePage::Core, &mut self.routes),
            (CorePage::Core, &mut self.statements),
            (CorePage::Core, &mut self.socket_attrs),
            (CorePage::Core, &mut self.listen_modifiers),
        ]
    }
}

/// The built-in core catalogue, used when no wiki checkout is
/// configured.
///
/// Core parameters, functions and pseudo-variables are the LANGUAGE,
/// not a module: requiring a wiki checkout before `log_level`
/// completes makes the extension useless out of the box.  A wiki checkout the
/// user configures still wins, because only that is exact for their
/// build — so every built-in entry says which version it came from.
///
/// The vendored file carries no description text; each entry's text
/// is a link to its section of the published cookbook.
pub fn builtin_core() -> &'static BuiltinCore {
    static B: std::sync::OnceLock<BuiltinCore> = std::sync::OnceLock::new();
    B.get_or_init(|| {
        let mut b: BuiltinCore = serde_json::from_str(include_str!("core_builtin.json"))
            .expect("the vendored core catalogue must parse");
        let version = b.version.clone();
        for (page, items) in b.core.lists_mut() {
            for it in items.iter_mut() {
                it.doc = linked_doc(it, "", &core_doc_url(&version, page, &it.anchor));
            }
        }
        b
    })
}

/// What one release changed from the release before it.
///
/// Adds and updates share `upserted` deliberately: applying either is
/// the same operation — replace the entry of that name, or insert it
/// if absent — and whether a given upsert is an addition or an edit is
/// a question about the previous release, not a fact worth storing
/// twice.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ModuleDelta {
    /// The release this delta produces.
    pub version: String,
    /// Modules this release introduces, in full.
    pub modules_added: Vec<ModuleDoc>,
    /// Modules this release drops.
    pub modules_removed: Vec<String>,
    /// What changed inside modules present in both releases.
    pub changes: Vec<ModuleChange>,
}

/// How one surface — a module's parameters, or its functions —
/// changed between two releases.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum SurfaceChange {
    /// Item-level edits, keyed by name.
    Edits {
        /// Names the release no longer exports.
        removed: Vec<String>,
        /// Entries added or altered, applied by name.
        upserted: Vec<Item>,
    },
    /// The whole list, replacing what was there.
    ///
    /// Names are not unique on every surface: thirteen surfaces per
    /// release document one name more than once — `avp`, `ims_auth`
    /// and `kazoo` among their functions, `matrix` among its
    /// parameters — and keying by name would silently merge those
    /// entries into one. Everything else stays item-level, which is
    /// what keeps a delta far below the cost of whole lists.
    Whole(Vec<Item>),
}

/// What one release changed inside one surviving module.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ModuleChange {
    /// The module these changes apply to.
    pub module: String,
    /// How its parameters changed, if they did.
    pub params: Option<SurfaceChange>,
    /// How its functions changed, if they did.
    pub functions: Option<SurfaceChange>,
}

/// The vendored catalogue: one release in full, plus a forward delta
/// per later release.
///
/// Releases resemble each other far more than they differ, so
/// shipping each whole would be mostly duplicated bytes, and the
/// duplication would grow with every release added rather than
/// shrink.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct VersionedModules {
    /// The oldest supported release, in full.
    pub base: BuiltinModules,
    /// Later releases, oldest first, each relative to the one before.
    pub deltas: Vec<ModuleDelta>,
}

/// Put a catalogue in canonical order: modules by name, and each
/// module's parameters and functions by name.
///
/// Order is not information here. Left alone it would be treated as
/// information by the delta: a README that merely reshuffled its
/// sections would produce a delta rewriting every entry it touched,
/// and a reconstructed release would differ from a fresh harvest over
/// nothing at all.
pub fn canonicalize(modules: &mut [ModuleDoc]) {
    modules.sort_by(|a, b| a.name.cmp(&b.name));
    for m in modules.iter_mut() {
        m.params.sort_by(|a, b| a.name.cmp(&b.name));
        m.functions.sort_by(|a, b| a.name.cmp(&b.name));
    }
}

/// Whether a surface documents one name more than once.
fn has_duplicate_names(items: &[Item]) -> bool {
    let mut seen: Vec<&str> = Vec::with_capacity(items.len());
    for it in items {
        if seen.contains(&it.name.as_str()) {
            return true;
        }
        seen.push(&it.name);
    }
    false
}

/// Apply one item list over another by name: replace what is there,
/// append what is not.
fn upsert_items(into: &mut Vec<Item>, items: &[Item]) {
    for it in items {
        match into.iter_mut().find(|x| x.name == it.name) {
            Some(slot) => *slot = it.clone(),
            None => into.push(it.clone()),
        }
    }
}

/// How `new` differs from `old`, or `None` if it does not.
fn diff_surface(old: &[Item], new: &[Item]) -> Option<SurfaceChange> {
    if old == new {
        return None;
    }
    if has_duplicate_names(old) || has_duplicate_names(new) {
        return Some(SurfaceChange::Whole(new.to_vec()));
    }
    let removed = old
        .iter()
        .filter(|o| !new.iter().any(|n| n.name == o.name))
        .map(|o| o.name.clone())
        .collect();
    let upserted = new
        .iter()
        .filter(|n| old.iter().find(|o| o.name == n.name) != Some(n))
        .cloned()
        .collect();
    Some(SurfaceChange::Edits { removed, upserted })
}

/// Apply one surface change in place.
fn apply_surface(into: &mut Vec<Item>, change: &SurfaceChange) {
    match change {
        SurfaceChange::Whole(items) => *into = items.clone(),
        SurfaceChange::Edits { removed, upserted } => {
            into.retain(|i| !removed.contains(&i.name));
            upsert_items(into, upserted);
        }
    }
}

/// Compute what `newer` changed from `older`.
///
/// Both must already be in canonical order. Kept beside the type it
/// produces so the two cannot drift, and so a round-trip test can
/// state its property directly: applying this delta to `older` must
/// yield `newer`.
pub fn diff_catalogues(older: &[ModuleDoc], newer: &[ModuleDoc], version: &str) -> ModuleDelta {
    let mut delta = ModuleDelta {
        version: version.to_string(),
        ..Default::default()
    };
    for m in newer {
        if !older.iter().any(|o| o.name == m.name) {
            delta.modules_added.push(m.clone());
        }
    }
    for o in older {
        let Some(n) = newer.iter().find(|n| n.name == o.name) else {
            delta.modules_removed.push(o.name.clone());
            continue;
        };
        let change = ModuleChange {
            module: o.name.clone(),
            params: diff_surface(&o.params, &n.params),
            functions: diff_surface(&o.functions, &n.functions),
        };
        if change.params.is_some() || change.functions.is_some() {
            delta.changes.push(change);
        }
    }
    delta
}

impl VersionedModules {
    /// Every supported release, oldest first.
    pub fn versions(&self) -> Vec<&str> {
        std::iter::once(self.base.version.as_str())
            .chain(self.deltas.iter().map(|d| d.version.as_str()))
            .collect()
    }

    /// The newest supported release.
    pub fn newest(&self) -> &str {
        self.deltas
            .last()
            .map(|d| d.version.as_str())
            .unwrap_or(self.base.version.as_str())
    }

    /// The catalogue as it stood at `version`, or `None` if that
    /// release is not one of the supported ones.
    pub fn at(&self, version: &str) -> Option<Vec<ModuleDoc>> {
        if version == self.base.version {
            return Some(self.base.modules.clone());
        }
        if !self.deltas.iter().any(|d| d.version == version) {
            return None;
        }
        let mut modules = self.base.modules.clone();
        for delta in &self.deltas {
            modules.retain(|m| !delta.modules_removed.contains(&m.name));
            for change in &delta.changes {
                let Some(m) = modules.iter_mut().find(|m| m.name == change.module) else {
                    continue;
                };
                if let Some(c) = &change.params {
                    apply_surface(&mut m.params, c);
                }
                if let Some(c) = &change.functions {
                    apply_surface(&mut m.functions, c);
                }
            }
            modules.extend(delta.modules_added.iter().cloned());
            if delta.version == version {
                break;
            }
        }
        canonicalize(&mut modules);
        Some(modules)
    }

    /// Which supported releases export `param` from `module`.
    ///
    /// This is what turns "unknown parameter" into a version
    /// mismatch: a name absent from the release in use but present in
    /// another is almost never a typo.
    pub fn versions_with_param(&self, module: &str, param: &str) -> Vec<String> {
        self.versions()
            .into_iter()
            .filter(|v| {
                self.at(v).is_some_and(|mods| {
                    mods.iter()
                        .any(|m| m.name == module && m.params.iter().any(|p| p.name == param))
                })
            })
            .map(|v| v.to_string())
            .collect()
    }
}

/// The vendored module catalogue: every module the pinned release
/// documents, with its exported functions and parameters.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct BuiltinModules {
    /// The Kamailio version the docs were harvested from.
    pub version: String,
    /// One entry per documented module.
    pub modules: Vec<ModuleDoc>,
}

/// The built-in module catalogue, used when no source tree is
/// configured.
///
/// `is_method` is a `textops` function, not core, so the core
/// catalogue alone still left every module call undocumented and
/// `loadmodule "` offering nothing at all.  What a module exports does
/// move between releases — which is exactly why a configured tree
/// REPLACES this wholesale rather than merging with it: two versions
/// blended together would be wrong in a way neither is on its own.
/// Every built-in entry says which version it came from.
pub fn builtin_modules() -> &'static BuiltinModules {
    static B: std::sync::OnceLock<BuiltinModules> = std::sync::OnceLock::new();
    B.get_or_init(|| {
        let newest = builtin_versioned().newest();
        builtin_modules_at(newest).expect("the newest supported release must resolve")
    })
}

/// The vendored catalogue in full: the base release and every delta.
pub fn builtin_versioned() -> &'static VersionedModules {
    static V: std::sync::OnceLock<VersionedModules> = std::sync::OnceLock::new();
    V.get_or_init(|| {
        serde_json::from_str(include_str!("modules_builtin.json"))
            .expect("the vendored module catalogue must parse")
    })
}

/// The catalogue as it stood at one supported release, `None` when
/// that release is not one of them.
///
/// Reconstructing costs applying the deltas, so callers that need it
/// repeatedly should hold on to the result rather than ask again.
pub fn builtin_modules_at(version: &str) -> Option<BuiltinModules> {
    let mut modules = builtin_versioned().at(version)?;
    // the vendored file carries no description text; each entry's text
    // is a link to its section of the module's page at this release
    for m in &mut modules {
        for it in m.params.iter_mut().chain(m.functions.iter_mut()) {
            it.doc = linked_doc(it, &m.name, &module_doc_url(version, &m.name, &it.anchor));
        }
    }
    Some(BuiltinModules {
        version: version.to_string(),
        modules,
    })
}

/// Where kamailio.org publishes the module documentation, one
/// directory per release series (`6.1.x`), one page per module.
const MODULE_DOCS: &str = "https://www.kamailio.org/docs/modules";

/// Where kamailio.org publishes the kamailio-wiki cookbooks, one
/// directory per release series, one directory per page.
const COOKBOOK_DOCS: &str = "https://www.kamailio.org/wikidocs/cookbooks";

/// The release series a release belongs to: `6.1.x` for `6.1.5`, the
/// form both documentation sites name their directories in. A series
/// is returned as it is.
fn release_series(version: &str) -> String {
    let mut parts = version.split('.');
    match (parts.next(), parts.next()) {
        (Some(major), Some(minor)) => format!("{major}.{minor}.x"),
        _ => version.to_string(),
    }
}

/// `url` with `#anchor` appended, when there is an anchor. Upstream
/// ids are not all URL-safe (`siputils.f.has_totag()`), and a raw `)`
/// would end the Markdown link the URL is put in, so every byte
/// outside the unreserved set and `:` is percent-encoded; a browser
/// decodes it again when it looks the id up.
fn with_fragment(url: String, anchor: &str) -> String {
    if anchor.is_empty() {
        return url;
    }
    use std::fmt::Write as _;
    let mut out = url;
    out.push('#');
    for b in anchor.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b':') {
            out.push(char::from(b));
        } else {
            write!(out, "%{b:02X}").expect("writing to a String cannot fail");
        }
    }
    out
}

/// The upstream page of one module at one release, with the item's
/// section when it has an anchor.
pub fn module_doc_url(version: &str, module: &str, anchor: &str) -> String {
    let page = format!(
        "{MODULE_DOCS}/{}/modules/{module}.html",
        release_series(version)
    );
    with_fragment(page, anchor)
}

/// The two cookbook pages the core catalogue comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CorePage {
    /// `core.md`: parameters, functions, routing blocks, statements,
    /// and the socket syntax.
    Core,
    /// `pseudovariables.md`.
    Pseudovariables,
}

impl CorePage {
    /// The page's file in a cookbook directory.
    fn file(self) -> &'static str {
        match self {
            Self::Core => CORE_PAGE,
            Self::Pseudovariables => PVARS_PAGE,
        }
    }
}

/// The published cookbook page for `series` (`6.1.x`), with the
/// item's section when it has an anchor.
pub fn core_doc_url(series: &str, page: CorePage, anchor: &str) -> String {
    let name = page.file().trim_end_matches(".md");
    let url = format!("{COOKBOOK_DOCS}/{}/{name}/", release_series(series));
    with_fragment(url, anchor)
}

/// The link a built-in entry shows in place of a description.
pub fn doc_link(url: &str) -> String {
    format!("[documentation]({url})")
}

/// A built-in entry's text: where it comes from when no documentation
/// describes it ([`source_note`]), then the link to its upstream page.
fn linked_doc(item: &Item, module: &str, url: &str) -> String {
    match source_note(item, module) {
        Some(note) => format!("{note}\n\n{}", doc_link(url)),
        None => doc_link(url),
    }
}

/// The vendored module catalogue for releases given oldest first as
/// `(version, tree)`: the first in full, each later one as a delta
/// against the one before. `examples/gen_versioned_catalog.rs` prints
/// this, and the drift gate holds `src/modules_builtin.json` to it.
///
/// It carries each item's name, type or signature and the anchor of
/// its docbook section, and no description text: the harvested text
/// is cleared before anything is diffed or written.
pub fn vendor_versioned(trees: &[(String, PathBuf)]) -> Result<VersionedModules, String> {
    let mut harvests: Vec<(String, Vec<ModuleDoc>)> = Vec::new();
    for (version, tree) in trees {
        let mut modules = harvest_modules(tree, true);
        if modules.is_empty() {
            return Err(format!(
                "'{}' yields no module documentation",
                tree.display()
            ));
        }
        for m in &mut modules {
            for it in m.params.iter_mut().chain(m.functions.iter_mut()) {
                it.doc.clear();
            }
        }
        // the delta is only meaningful over a canonical order
        canonicalize(&mut modules);
        harvests.push((version.clone(), modules));
    }
    let Some((base_version, base)) = harvests.first() else {
        return Err("no release given".into());
    };
    let deltas = harvests
        .windows(2)
        .map(|pair| diff_catalogues(&pair[0].1, &pair[1].1, &pair[1].0))
        .collect();
    Ok(VersionedModules {
        base: BuiltinModules {
            version: base_version.clone(),
            modules: base.clone(),
        },
        deltas,
    })
}

/// The vendored core catalogue: the cookbook of `wiki_root`, recorded
/// as `version`, reconciled with the grammar and the log levels of
/// `src_root` when one is given. `examples/gen_core_catalog.rs` prints
/// this, and the drift gate holds `src/core_builtin.json` to it.
///
/// Like [`vendor_versioned`], it keeps names, details and anchors and
/// clears the harvested text.
pub fn vendor_core(wiki_root: &Path, version: &str, src_root: Option<&Path>) -> BuiltinCore {
    let mut core = harvest_core(wiki_root);
    // the levels are a switch in the xlog module's source, which is a
    // different checkout from the wiki the rest of core comes from
    if let Some(src) = src_root {
        core.log_levels = harvest_log_levels(src);
        let (attrs, mods) = harvest_socket_syntax(src, wiki_root);
        core.socket_attrs = attrs;
        core.listen_modifiers = mods;
        reconcile_with_tree(&mut core, src);
    }
    for (_, items) in core.lists_mut() {
        for it in items.iter_mut() {
            it.doc.clear();
        }
    }
    BuiltinCore {
        version: version.to_string(),
        core,
    }
}

/// The provenance note for built-in documentation, when the user asks
/// to see it.
///
/// `kind` distinguishes the two catalogues, because they are pinned
/// differently: the module catalogue carries several releases and
/// follows the user's choice, while the core catalogue is one
/// vendored artefact at a single release. Naming the chosen release
/// over a core entry would be a lie about where those docs came from.
///
/// (original note follows)
/// The provenance note for built-in documentation, when the user asks
/// to see it.
///
/// It is off by default: the release is on the status bar the whole
/// time a config is open, and every warning that turns on the release
/// names it, so repeating it under every hover and every completion
/// item was the same fact a third time. Some users want it anyway —
/// reading a hover in isolation, or pasting one into a ticket — so it
/// is a setting rather than a decision made for them.
pub fn version_note(kind: &str, version: &str) -> String {
    format!(
        "\n\n*Built-in {kind} documentation from Kamailio {version} — set \
         `kamailioSrc` to your own source tree for version-exact docs.*"
    )
}

/// Append `note` to every core entry.
pub fn note_core(core: &mut CoreDocs, note: &str) {
    for it in core
        .functions
        .iter_mut()
        .chain(core.params.iter_mut())
        .chain(core.pvars.iter_mut())
    {
        it.doc.push_str(note);
    }
}

/// Append `note` to every entry of a module catalogue.
pub fn note_modules(modules: &mut [ModuleDoc], note: &str) {
    for m in modules.iter_mut() {
        for it in m.functions.iter_mut().chain(m.params.iter_mut()) {
            it.doc.push_str(note);
        }
    }
}

/// Harvest the core-language docs from a kamailio-wiki checkout;
/// missing or unparsable pages simply yield empty sections.
pub fn harvest_core(wiki_root: &Path) -> CoreDocs {
    let Some(dir) = cookbook_dir(wiki_root) else {
        return CoreDocs::default();
    };
    let read = |f: &str| read_wiki_page(&dir, f);
    let (params, functions) = parse_core_cookbook_md(&read(CORE_PAGE)).unwrap_or_default();
    let pvars = parse_pvars_md(&read(PVARS_PAGE)).unwrap_or_default();
    let (routes, statements) = parse_core_blocks_md(&read(CORE_PAGE)).unwrap_or_default();
    CoreDocs {
        functions,
        params,
        pvars,
        routes,
        statements,
        socket_attrs: Vec::new(),
        listen_modifiers: Vec::new(),
        log_levels: Vec::new(),
    }
}

/// The cookbook pages the core harvest reads.
const CORE_PAGE: &str = "core.md";
const PVARS_PAGE: &str = "pseudovariables.md";

/// Every cookbook page under a wiki checkout's cookbook directory that
/// the harvest reads. [`tree_fingerprint`] stats each one, and the
/// harvest reads them only through `read_wiki_page`, which refuses,
/// in a debug build, a page this list does not hold.
pub const WIKI_PAGES: &[&str] = &[CORE_PAGE, PVARS_PAGE];

/// The grammar and lexer the socket syntax and the core names are
/// read from.
const GRAMMAR: &str = "src/core/cfg.y";
const LEXER: &str = "src/core/cfg.lex";

/// Every file under a source tree's root that the harvest reads by
/// name, besides the module READMEs. [`tree_fingerprint`] stats
/// each one, and the harvest reads them only through
/// `read_tree_file`, which refuses, in a debug build, a file this
/// list does not hold.
pub const TREE_FILES: &[&str] = &[GRAMMAR, LEXER, LEVEL_SOURCES[0]];

/// The text of one of [`TREE_FILES`], or `""` when the tree lacks it.
fn read_tree_file(src_root: &Path, rel: &str) -> String {
    debug_assert!(
        TREE_FILES.contains(&rel),
        "{rel} is harvested but not in TREE_FILES, so the cache would not see it change"
    );
    read_lossy(&src_root.join(rel)).unwrap_or_default()
}

/// The text of one of [`WIKI_PAGES`] in `cookbook`, or `""`.
fn read_wiki_page(cookbook: &Path, page: &str) -> String {
    debug_assert!(
        WIKI_PAGES.contains(&page),
        "{page} is harvested but not in WIKI_PAGES, so the cache would not see it change"
    );
    read_lossy(&cookbook.join(page)).unwrap_or_default()
}

/// Cache format/keying version: fold into the fingerprint so any
/// future change to what the harvest reads (or how it is keyed or
/// serialized) auto-invalidates every older cache entry.
pub const CACHE_SCHEMA_VERSION: u32 = 2;

/// `(size, mtime-in-millis)` of one file; `(0, 0)` when unreadable.
fn file_stamp(p: &Path) -> (u64, u128) {
    use std::time::UNIX_EPOCH;
    let Ok(md) = std::fs::metadata(p) else {
        return (0, 0);
    };
    let mtime = md
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis())
        .unwrap_or(0);
    (md.len(), mtime)
}

/// A change-detector for a harvest: a manifest of every file the
/// harvest reads — each module's [`MODULE_README`] (size + mtime;
/// module directories without one still contribute an entry, so
/// additions and removals register), each module's C sources and
/// headers, the C sources and headers under the tree's library
/// directory ([`LIB_DIRS`]), [`TREE_FILES`] and the [`WIKI_PAGES`] —
/// plus the canonical roots and
/// [`CACHE_SCHEMA_VERSION`], hashed. Editing a harvested file's
/// CONTENT invalidates even though no directory mtime moves.
pub fn tree_fingerprint(tree_root: &Path, wiki_root: Option<&Path>) -> String {
    let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let tree = canon(tree_root);
    let mods = modules_dir(&tree);
    // sorted (name, size, mtime) per module directory and per source
    // file; names are length-prefixed so hostile names (separators,
    // backslashes, quotes) cannot forge manifest boundaries
    let stamp = |name: &str, p: &Path| {
        let (size, mtime) = file_stamp(p);
        format!("{}:{name}|{size}|{mtime}", name.len())
    };
    let mut entries: Vec<String> = Vec::new();
    let mut sources: Vec<PathBuf> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&mods) {
        for e in rd.flatten() {
            if !e.path().is_dir() {
                continue;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            entries.push(stamp(&name, &e.path().join(MODULE_README)));
            // the parameter tables and function aliases come from here
            sources.extend(c_sources(&e.path(), true));
        }
    }
    // the parameter-table macros some modules use are defined here
    if let Some(lib) = lib_dir(&tree) {
        sources.extend(c_sources(&lib, true));
    }
    sources.extend(TREE_FILES.iter().map(|f| tree.join(f)));
    for p in &sources {
        entries.push(stamp(&p.display().to_string(), p));
    }
    entries.sort();
    let wiki_part = match wiki_root {
        Some(w) => {
            let w = canon(w);
            let book = cookbook_dir(&w).unwrap_or_else(|| w.clone());
            let pages: Vec<String> = WIKI_PAGES
                .iter()
                .map(|f| {
                    let (size, mtime) = file_stamp(&book.join(f));
                    format!("{f}|{size}|{mtime}")
                })
                .collect();
            format!("{}|{}", w.display(), pages.join("|"))
        }
        None => "none".to_string(),
    };
    let raw = format!(
        "v{CACHE_SCHEMA_VERSION}|{}|{}|{wiki_part}",
        tree.display(),
        entries.join("|")
    );
    // stable, filesystem-safe name
    let mut h: u64 = 0xcbf29ce484222325;
    for b in raw.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

#[derive(serde::Serialize, serde::Deserialize)]
struct CacheFile {
    modules: Vec<ModuleDoc>,
    core: CoreDocs,
}

/// Load a cached harvest for `(tree_root, wiki_root)`, if the cache
/// is present, parseable, and matches the current fingerprint.
pub fn load_cached(
    tree_root: &Path,
    wiki_root: Option<&Path>,
    cache_dir: &Path,
) -> Option<(Vec<ModuleDoc>, CoreDocs)> {
    let f = cache_dir.join(format!("{}.json", tree_fingerprint(tree_root, wiki_root)));
    let bytes = std::fs::read(f).ok()?;
    let c: CacheFile = serde_json::from_slice(&bytes).ok()?;
    Some((c.modules, c.core))
}

/// Persist a harvest under the current fingerprint.
pub fn save_cache(
    tree_root: &Path,
    wiki_root: Option<&Path>,
    cache_dir: &Path,
    modules: &[ModuleDoc],
    core: &CoreDocs,
) -> Result<(), String> {
    std::fs::create_dir_all(cache_dir).map_err(|e| e.to_string())?;
    let fp = tree_fingerprint(tree_root, wiki_root);
    let f = cache_dir.join(format!("{fp}.json"));
    let c = CacheFile {
        modules: modules.to_vec(),
        core: core.clone(),
    };
    let bytes = serde_json::to_vec(&c).map_err(|e| e.to_string())?;
    // atomic publish: concurrent servers may write the same file, and
    // readers must never see a torn cache — write-then-rename
    let tmp = cache_dir.join(format!(".{fp}.{}.tmp", std::process::id()));
    std::fs::write(&tmp, &bytes).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &f).map_err(|e| e.to_string())
}
