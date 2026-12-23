//! `kamailio-lsp check` — the analyzer (plus the real `kamailio -c`
//! when a binary is configured) as a CLI for CI pipelines and git
//! hooks.  Exit codes: 0 clean (warnings allowed), 1 findings
//! (errors, or warnings under `--strict`), 2 usage/read failures.

use crate::{catalog, diag, logic};

fn disk_loader(p: &std::path::Path) -> Option<String> {
    logic::read_config(p)
}

/// The absolute path of a file as given on the command line, with `.`
/// and `..` folded as the include graph folds them.
fn one_name(file: &str) -> std::path::PathBuf {
    let path = std::path::Path::new(file);
    logic::lexically_normal(&std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf()))
}

/// The checker to run: `--bin`, else `KAMAILIO_LSP_BIN`, else none.
///
/// The checker runs in the config's directory, so a relative path is
/// made absolute from where `check` was run; a bare name is looked up on
/// PATH and stays as it is.
fn checker(flag: Option<String>, env: Option<String>) -> Option<std::path::PathBuf> {
    let bin = flag.or(env).filter(|b| !b.is_empty())?;
    if bin.contains(std::path::is_separator) {
        std::path::absolute(&bin).ok()
    } else {
        Some(bin.into())
    }
}

/// The include graph the given files sit in.
///
/// `check` is what a git hook and a CI job run, and it has to reach
/// the same conclusion the editor does about which file is part of
/// which — otherwise a configuration is green in one and red in the
/// other.  The server scans the workspace folders; here the workspace
/// is the directory holding the files that were named, so passing a
/// fragment alone still finds the root sitting beside it.
///
/// The paths are absolute, so that a file has one name however it was
/// spelled, and so has the directory above the one `check` ran in.
fn graph_for(files: &[String]) -> logic::IncludeGraph {
    let mut roots: Vec<std::path::PathBuf> = Vec::new();
    for f in files {
        if let Some(dir) = one_name(f).parent()
            && !roots.iter().any(|r| r == dir)
        {
            roots.push(dir.to_path_buf());
        }
    }
    let (mut configs, _) = logic::scan_configs(&roots, logic::MAX_CONFIG_FILES);
    // and the directories above, without recursing into them: the
    // root that includes `inc/routes.cfg` is almost always the config
    // sitting one level up, and a hook is often handed the fragment
    // alone because that is the file that changed
    for dir in &roots {
        let mut up = dir.parent();
        for _ in 0..3 {
            let Some(parent) = up else { break };
            for c in logic::configs_in_dir(parent) {
                if !configs.contains(&c) {
                    configs.push(c);
                }
            }
            up = parent.parent();
        }
    }
    let scanned: Vec<(std::path::PathBuf, String)> = configs
        .into_iter()
        .filter_map(|p| logic::read_config(&p).map(|t| (p, t)))
        .collect();
    logic::IncludeGraph::build(&scanned)
}

/// Run the `check` subcommand over `args` (everything after `check`).
/// Prints findings as `file:line:col: severity: message` (1-based).
pub fn run_check(args: &[String]) -> i32 {
    let mut strict = false;
    let mut bin_flag: Option<String> = None;
    let mut modules_path: Option<String> = None;
    let mut files: Vec<String> = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--strict" => strict = true,
            "--bin" => match it.next() {
                Some(b) => bin_flag = Some(b.clone()),
                None => {
                    eprintln!("--bin needs a path");
                    return 2;
                }
            },
            // the `modulesPath` setting: handed to the checker as `-L`
            "--modules-path" => match it.next() {
                Some(m) => modules_path = Some(m.clone()),
                None => {
                    eprintln!("--modules-path needs a directory");
                    return 2;
                }
            },
            _ if a.starts_with("--") => {
                eprintln!("unknown flag {a}");
                return 2;
            }
            _ => files.push(a.clone()),
        }
    }
    if files.is_empty() {
        eprintln!(
            "usage: kamailio-lsp check [--strict] [--bin <kamailio>] [--modules-path <dir>] <file>..."
        );
        return 2;
    }
    let bin = checker(bin_flag, std::env::var("KAMAILIO_LSP_BIN").ok());

    let graph = graph_for(&files);

    // The editor checks `modparam` against a catalogue; a CI job and a
    // git hook running `check` were not, so the same configuration was
    // green here and warned about in the editor. `KAMAILIO_LSP_SRC` is
    // the same fallback the server reads, so both resolve one source.
    // The wiki is not consulted: it carries core docs, and this check
    // is about what a MODULE exports.
    let (modules, origin) = match std::env::var("KAMAILIO_LSP_SRC")
        .ok()
        .filter(|s| !s.trim().is_empty())
    {
        Some(src) => {
            let harvested = catalog::harvest_tree(std::path::Path::new(&src));
            if harvested.is_empty() {
                eprintln!(
                    "kamailio-lsp: '{src}' yields no module documentation — \
                     falling back to the built-in catalogue"
                );
                (
                    catalog::builtin_modules().modules.clone(),
                    catalog::CatalogOrigin::BuiltIn(catalog::builtin_modules().version.clone()),
                )
            } else {
                (harvested, catalog::CatalogOrigin::ConfiguredTree)
            }
        }
        // no tree: the built-in catalogue, at the release the user
        // named if they named a supported one
        None => {
            let wanted = std::env::var("KAMAILIO_LSP_VERSION")
                .ok()
                .filter(|v| !v.trim().is_empty());
            let chosen = match &wanted {
                Some(v) => catalog::builtin_modules_at(v).unwrap_or_else(|| {
                    // silently using a different release would have
                    // the run report on something nobody asked about
                    eprintln!(
                        "kamailio-lsp: no built-in catalogue for Kamailio {v} — \
                         supported: {}; using {}",
                        catalog::builtin_versioned().versions().join(", "),
                        catalog::builtin_versioned().newest()
                    );
                    catalog::builtin_modules().clone()
                }),
                None => catalog::builtin_modules().clone(),
            };
            let version = chosen.version.clone();
            (chosen.modules, catalog::CatalogOrigin::BuiltIn(version))
        }
    };
    // Findings go to stdout as `file:line:col: sev: msg` and are
    // parsed by other tools; a header among them would break that, so
    // what the run judged against goes to stderr.
    eprintln!(
        "kamailio-lsp: modparam checks against {}",
        origin.describe()
    );

    let mut errors = 0usize;
    let mut warnings = 0usize;
    for f in &files {
        let path = &*one_name(f);
        // the editor's and the include graph's reader, so the three
        // agree about what a file says
        let Some(text) = disk_loader(path) else {
            eprintln!(
                "{f}: cannot read (missing, not a regular file, or over {} bytes)",
                logic::MAX_CONFIG_BYTES
            );
            return 2;
        };
        let mut findings: Vec<(u32, u32, bool, String)> = Vec::new();
        // A file another config includes is a fragment, not a
        // program: analysed on its own it reports every route its
        // parent defines as undefined, and under `--strict` that
        // fails the build for a configuration that is correct.
        let root = graph.analysis_root(path);
        let (closure, truncated) = match root.as_ref().and_then(|r| disk_loader(r).map(|t| (r, t)))
        {
            Some((r, rt)) => {
                let (mut files, cut) = logic::include_closure_bounded(r, &rt, &disk_loader);
                match files.iter().position(|(p, _)| p == path) {
                    Some(i) => {
                        files[i].1 = text.clone();
                        let own = files.remove(i);
                        files.insert(0, own);
                        (files, cut)
                    }
                    // past the closure's bounds: its own context still
                    // counts, the root's is added to it
                    None => {
                        let (mut merged, own_cut) =
                            logic::include_closure_bounded(path, &text, &disk_loader);
                        for (p, t) in files {
                            if !merged.iter().any(|(q, _)| *q == p) {
                                merged.push((p, t));
                            }
                        }
                        (merged, cut || own_cut)
                    }
                }
            }
            None => logic::include_closure_bounded(path, &text, &disk_loader),
        };
        // a route defined only in a file that was not read reads as
        // undefined: say why, once, on the first line
        if truncated {
            let d = logic::closure_bound_diagnostic();
            findings.push((d.line, d.col_start, false, d.message));
        }
        // fast analyzer pass (warnings)
        for d in logic::analyzer_diagnostics_in_closure(&closure, path, &text) {
            findings.push((d.line, d.col_start, false, d.message));
        }
        // the same catalogue check the editor runs
        for d in logic::catalog_diagnostics(&modules, &origin, &text) {
            findings.push((d.line, d.col_start, false, d.message));
        }
        // the real parser, when configured: the same invocation the
        // server uses (-c needs a writable runtime dir even to check)
        if let Some(bin) = &bin {
            let mut cmd = std::process::Command::new(bin);
            cmd.args(["-c", "--all-errors", "-Y"])
                .arg(std::env::temp_dir());
            // relative to where `check` was run, not to the config's
            // directory the checker runs in
            if let Some(mp) = &modules_path {
                cmd.arg("-L")
                    .arg(std::path::absolute(mp).unwrap_or_else(|_| mp.into()));
            }
            let out = cmd
                .arg("-f")
                .arg(path)
                .current_dir(path.parent().unwrap_or(std::path::Path::new("/")))
                .output();
            match out {
                Ok(out) => {
                    let rc = out.status.code().unwrap_or(-1);
                    let all = format!(
                        "{}{}",
                        String::from_utf8_lossy(&out.stdout),
                        String::from_utf8_lossy(&out.stderr)
                    );
                    let parsed = diag::parse_check_output(&all, rc);
                    let mut attached = 0usize;
                    for d in &parsed {
                        let is_err = d.severity == diag::Severity::Error;
                        let d = &logic::place_missing_include(&closure, d.clone());
                        if let Some(m) = logic::remap_include_diag(path, &text, d) {
                            findings.push((m.line, m.col_start, is_err, m.message));
                            attached += 1;
                        }
                    }
                    if attached == 0 && rc != 0 {
                        // everything pointed elsewhere: never silent
                        findings.push((0, 0, true, logic::check_failure_note(parsed.first(), rc)));
                    }
                }
                Err(e) => {
                    eprintln!("{f}: cannot run '{} -c': {e}", bin.display());
                    return 2;
                }
            }
        }
        findings.sort_by_key(|(l, c, _, _)| (*l, *c));
        for (line, col, is_err, msg) in findings {
            let sev = if is_err { "error" } else { "warning" };
            println!("{f}:{}:{}: {sev}: {msg}", line + 1, col + 1);
            if is_err {
                errors += 1;
            } else {
                warnings += 1;
            }
        }
    }
    if errors > 0 || (strict && warnings > 0) {
        1
    } else {
        0
    }
}
