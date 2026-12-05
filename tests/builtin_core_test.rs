//! The vendored core catalogue.
//!
//! Core parameters, functions and pseudo-variables are the language,
//! not a module — requiring a source checkout before `log_level`
//! completes makes the extension useless out of the box. The vendored
//! copy fills that in, and must not drift from the version it claims.

mod common;
use kamailio_lsp::catalog;

#[test]
fn the_vendored_catalogue_has_the_core_language_in_it() {
    let b = catalog::builtin_core();
    assert!(!b.version.is_empty(), "it must say which version it is");
    let params: Vec<&str> = b.core.params.iter().map(|p| p.name.as_str()).collect();
    // Kamailio's own spellings — it kept `children` and `listen`
    // where OpenSIPS renamed them, and uses `debug` rather than
    // `log_level`
    for want in ["debug", "children", "listen", "log_facility", "log_name"] {
        assert!(
            params.contains(&want),
            "{want} missing from the built-in params"
        );
    }
    assert!(b.core.functions.len() > 20, "{}", b.core.functions.len());
    assert!(b.core.pvars.len() > 50, "{}", b.core.pvars.len());
}

/// Every entry says where it came from, so nobody mistakes the pinned
/// The catalogue carries no provenance note of its own.
///
/// It used to: the note was baked into every entry as the catalogue
/// loaded, so it could not be turned off and it named a release the
/// user might not be using. It is applied by the server now, only
/// when `versionInHints` asks for it, which is also what lets it name
/// the right release. A note baked in here would be shown regardless
/// of the setting and would defeat both.
#[test]
fn the_catalogue_carries_no_baked_in_provenance_note() {
    let b = catalog::builtin_core();
    let mut checked = 0usize;
    for it in b
        .core
        .params
        .iter()
        .chain(b.core.functions.iter())
        .chain(b.core.pvars.iter())
    {
        checked += 1;
        assert!(
            !it.doc.contains("Built-in"),
            "{} carries a baked-in note: {:?}",
            it.name,
            it.doc
        );
        assert!(
            !it.doc.contains("kamailioSrc"),
            "{} carries a baked-in escape hatch: {:?}",
            it.name,
            it.doc
        );
    }
    // POSITIVE CONTROL: an empty catalogue would satisfy every
    // absence above.
    assert!(checked > 100, "only {checked} entries examined");
}

/// And the note the server applies says what it should.
#[test]
fn the_provenance_note_names_its_catalogue_and_release() {
    let note = catalog::version_note("core", "9.9.9");
    assert!(note.contains("Kamailio 9.9.9"), "{note:?}");
    assert!(note.contains("core documentation"), "{note:?}");
    assert!(note.contains("kamailioSrc"), "{note:?}");
}

/// The shipped file as it is stored, before the server gives each
/// entry its link.
fn shipped() -> catalog::BuiltinCore {
    serde_json::from_str(include_str!("../src/core_builtin.json"))
        .expect("the vendored core catalogue parses")
}

/// What the generator makes of the pinned inputs: the wiki checkout
/// and the source tree, whose grammar says what core accepts.
fn fresh() -> catalog::BuiltinCore {
    let wiki = common::required_env("KAMAILIO_LSP_TEST_WIKI");
    let src = common::required_env("KAMAILIO_LSP_TEST_TREE");
    catalog::vendor_core(
        std::path::Path::new(&wiki),
        &shipped().version,
        Some(std::path::Path::new(&src)),
    )
}

/// The freshness gate: the vendored file must still equal what the
/// generator makes of the pinned wiki checkout and source tree.
/// Regenerate with
/// `cargo run --example gen_core_catalog -- "$KAMAILIO_LSP_TEST_WIKI" 6.1.x "$KAMAILIO_LSP_TEST_TREE" > src/core_builtin.json`.
#[test]
fn the_vendored_catalogue_matches_a_fresh_harvest_of_the_pinned_tree() {
    // The vendored catalogue is built from BOTH pinned inputs — the
    // wiki for the headings and the source tree for what the grammar
    // accepts — so a fresh harvest for comparison must use both, in
    // the same order the generator does. Comparing against the wiki
    // alone reports every grammar-derived name as drift.
    let fresh = fresh();
    let b = shipped();
    let names = |v: &[catalog::Item]| -> Vec<String> { v.iter().map(|i| i.name.clone()).collect() };
    assert_eq!(
        names(&b.core.params),
        names(&fresh.core.params),
        "vendored core params differ from the pinned tree — regenerate"
    );
    assert_eq!(
        names(&b.core.functions),
        names(&fresh.core.functions),
        "vendored core functions differ from the pinned tree — regenerate"
    );
    assert_eq!(
        names(&b.core.pvars),
        names(&fresh.core.pvars),
        "vendored core pvars differ from the pinned tree — regenerate"
    );
}

/// Owed 1/2: the vendored catalogue must match in what it says of
/// each entry, not just its names.
///
/// The drift gate above compares names. A regression that changed
/// every detail or every link would change no name at all, so that
/// gate would pass it without a murmur.
#[test]
fn the_vendored_catalogue_matches_a_fresh_harvest_in_its_text_too() {
    let fresh = fresh();
    let b = shipped();

    let mut differ: Vec<String> = Vec::new();
    let mut compared = 0usize;
    for (what, shipped, harvested) in [
        ("params", &b.core.params, &fresh.core.params),
        ("functions", &b.core.functions, &fresh.core.functions),
        ("pvars", &b.core.pvars, &fresh.core.pvars),
        ("routes", &b.core.routes, &fresh.core.routes),
        ("statements", &b.core.statements, &fresh.core.statements),
        (
            "socket_attrs",
            &b.core.socket_attrs,
            &fresh.core.socket_attrs,
        ),
        (
            "listen_modifiers",
            &b.core.listen_modifiers,
            &fresh.core.listen_modifiers,
        ),
    ] {
        compared += shipped
            .iter()
            .filter(|s| harvested.iter().any(|h| h.name == s.name))
            .count();
        differ.extend(text_differences(what, shipped, harvested));
    }
    // POSITIVE CONTROL: both sides were read.
    assert!(compared > 400, "only {compared} entries compared");
    assert!(
        differ.is_empty(),
        "vendored entries differ from the pinned inputs — regenerate. This is the \
         half the name comparison cannot see: {differ:?}"
    );
}

/// The entries whose detail, text or anchor differs between the
/// shipped and the harvested list, as `what/name`, paired by name: an
/// entry on one side only is reported once, and does not shift the
/// others.
fn text_differences(
    what: &str,
    shipped: &[catalog::Item],
    harvested: &[catalog::Item],
) -> Vec<String> {
    type Said = (String, String, String);
    let by_name = |items: &[catalog::Item]| -> std::collections::BTreeMap<String, Said> {
        items
            .iter()
            .map(|i| {
                (
                    i.name.clone(),
                    (i.detail.clone(), i.doc.clone(), i.anchor.clone()),
                )
            })
            .collect()
    };
    let (s, h) = (by_name(shipped), by_name(harvested));
    let names: std::collections::BTreeSet<&String> = s.keys().chain(h.keys()).collect();
    names
        .into_iter()
        .filter(|n| s.get(*n) != h.get(*n))
        .map(|n| format!("{what}/{n}"))
        .collect()
}

/// One release adding one entry must be reported as that one entry.
///
/// Pairing the two lists by position made every entry after an
/// insertion look changed: 6.1.5 added `dns_cache_mode` and the gate
/// named 44 parameters, of which only that one had changed.
#[test]
fn an_inserted_entry_is_the_only_difference_reported() {
    let item = |name: &str, anchor: &str| catalog::Item {
        name: name.to_string(),
        detail: "core parameter".to_string(),
        doc: String::new(),
        anchor: anchor.to_string(),
        source: kamailio_lsp::catalog::Source::Documented,
    };
    let shipped = vec![item("a", "a"), item("c", "c"), item("d", "d")];
    let harvested = vec![
        item("a", "a"),
        item("b", "b"),
        item("c", "c"),
        item("d", "d"),
    ];
    assert_eq!(
        text_differences("params", &shipped, &harvested),
        vec!["params/b"]
    );

    // and a real change is still reported, by name
    let changed = vec![item("a", "a"), item("c", "c_1"), item("d", "d")];
    assert_eq!(
        text_differences("params", &shipped, &changed),
        vec!["params/c"]
    );
}

/// Owed 2/2: the gate must cover every field it ships, and the file
/// must be exactly what the generator writes.
///
/// It compared three of the eight. Routes, statements, the two socket
/// syntaxes and the log levels were vendored and never held against
/// anything, so any of them could go stale — or empty — and no test
/// in the suite would notice.
#[test]
fn the_drift_gate_covers_every_field_of_the_catalogue() {
    let fresh = fresh();
    let b = shipped();

    let names = |v: &[catalog::Item]| -> Vec<String> { v.iter().map(|i| i.name.clone()).collect() };
    for (what, shipped, harvested) in [
        ("routes", &b.core.routes, &fresh.core.routes),
        ("statements", &b.core.statements, &fresh.core.statements),
        (
            "socket_attrs",
            &b.core.socket_attrs,
            &fresh.core.socket_attrs,
        ),
        (
            "listen_modifiers",
            &b.core.listen_modifiers,
            &fresh.core.listen_modifiers,
        ),
    ] {
        // POSITIVE CONTROL: a field that harvests empty would make
        // the comparison below trivially true.
        assert!(!harvested.is_empty(), "{what} harvested empty");
        assert_eq!(
            names(shipped),
            names(harvested),
            "vendored {what} differ from the pinned inputs — regenerate"
        );
    }
    assert!(
        !fresh.core.log_levels.is_empty(),
        "log_levels harvested empty"
    );
    assert_eq!(
        b.core.log_levels, fresh.core.log_levels,
        "vendored log levels differ from the pinned tree — regenerate"
    );
    let pretty = serde_json::to_string_pretty(&fresh).expect("the catalogue serializes");
    assert_eq!(
        include_str!("../src/core_builtin.json").trim_end(),
        pretty,
        "src/core_builtin.json is not what the generator writes — regenerate"
    );
}
