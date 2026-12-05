//! The vendored catalogues ship names, types, arity and a link, and no
//! description text.
//!
//! `src/modules_builtin.json` and `src/core_builtin.json` are compiled
//! into the server. Their descriptions used to be the first paragraph
//! of each upstream module README and kamailio-wiki cookbook section.
//! The owner's decision (option (b) of CATALOG-DOC-TEXT-LICENSE) is
//! that the shipped catalogues carry the facts the code needs — the
//! name, the type or signature, where it is documented — and each
//! entry links to its upstream documentation page for the text.
//!
//! Three things hold that: the shipped files carry no `doc` field and
//! no prose in `detail`; the generator path cannot write the text
//! again (it is run here over fixture trees full of text); and every
//! built-in entry resolves to a link of the upstream sites' own form.

mod common;

use kamailio_lsp::catalog;
use std::path::Path;

/// The keys an item of either shipped catalogue may carry. `source`
/// is this server's own record of where an undocumented entry comes
/// from (a C table, a C alias, the grammar).
const ITEM_KEYS: [&str; 4] = ["name", "detail", "anchor", "source"];

/// A fragment id as both upstream sites write them: docbook ids
/// (`tm.p.fr_timer`, `record-route-id-dev`, and two with parentheses,
/// `siputils.f.has_totag()`) and Python-Markdown heading slugs
/// (`dns_cache_flags`, `zebra_fn_1`). No spaces, nothing longer than
/// an id: a sentence cannot pass for one.
fn is_fragment(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':' | '(' | ')'))
}

/// Every object in a JSON document that is a catalogue item: it has a
/// `name` and a `detail`.
fn items(v: &serde_json::Value, out: &mut Vec<serde_json::Map<String, serde_json::Value>>) {
    match v {
        serde_json::Value::Object(o) => {
            if o.contains_key("name") && o.contains_key("detail") {
                out.push(o.clone());
            }
            for x in o.values() {
                items(x, out);
            }
        }
        serde_json::Value::Array(a) => {
            for x in a {
                items(x, out);
            }
        }
        _ => {}
    }
}

/// Every key anywhere in a JSON document.
fn keys(v: &serde_json::Value, out: &mut std::collections::BTreeSet<String>) {
    match v {
        serde_json::Value::Object(o) => {
            for (k, x) in o {
                out.insert(k.clone());
                keys(x, out);
            }
        }
        serde_json::Value::Array(a) => {
            for x in a {
                keys(x, out);
            }
        }
        _ => {}
    }
}

fn shipped(text: &str) -> serde_json::Value {
    serde_json::from_str(text).expect("a shipped catalogue is valid JSON")
}

const MODULES_JSON: &str = include_str!("../src/modules_builtin.json");
const CORE_JSON: &str = include_str!("../src/core_builtin.json");

#[test]
fn no_shipped_catalogue_carries_a_doc_field() {
    for (file, text) in [
        ("modules_builtin.json", MODULES_JSON),
        ("core_builtin.json", CORE_JSON),
    ] {
        let v = shipped(text);
        let mut all = std::collections::BTreeSet::new();
        keys(&v, &mut all);
        assert!(
            !all.contains("doc"),
            "{file} carries a `doc` field: descriptions come from the upstream page the entry links to"
        );
        let mut found = Vec::new();
        items(&v, &mut found);
        // POSITIVE CONTROL: the walk reached the items
        assert!(
            found.len() > 300,
            "{file}: only {} items found",
            found.len()
        );
        for it in &found {
            for k in it.keys() {
                assert!(
                    ITEM_KEYS.contains(&k.as_str()),
                    "{file}: item {:?} carries the key {k:?}; an item ships only {ITEM_KEYS:?}",
                    it.get("name")
                );
            }
            if let Some(a) = it.get("anchor") {
                let a = a.as_str().expect("an anchor is a string");
                assert!(
                    is_fragment(a),
                    "{file}: item {:?} has the anchor {a:?}, which is not a fragment id",
                    it.get("name")
                );
            }
        }
    }
}

/// A detail that reads as a sentence, or is long enough to hold one.
fn prose(detail: &str) -> bool {
    detail.len() > 80 || detail.contains(". ") || detail.trim_end().ends_with('.')
}

#[test]
fn no_shipped_module_detail_is_prose() {
    let v: catalog::VersionedModules =
        serde_json::from_str(MODULES_JSON).expect("the shipped module catalogue parses");
    let mut checked = 0usize;
    for version in v.versions() {
        for m in v.at(version).expect("a listed release resolves") {
            for p in &m.params {
                checked += 1;
                assert!(
                    p.detail.len() <= 40 && !prose(&p.detail),
                    "{version} {}/{}: a parameter's detail is its type, not {:?}",
                    m.name,
                    p.name,
                    p.detail
                );
            }
            for f in &m.functions {
                checked += 1;
                assert!(
                    f.detail.starts_with(f.name.as_str()) && !prose(&f.detail),
                    "{version} {}/{}: a function's detail is its signature, not {:?}",
                    m.name,
                    f.name,
                    f.detail
                );
            }
        }
    }
    assert!(checked > 3000, "only {checked} module entries checked");
}

#[test]
fn no_shipped_core_detail_is_prose() {
    let b: catalog::BuiltinCore =
        serde_json::from_str(CORE_JSON).expect("the shipped core catalogue parses");
    let c = &b.core;
    let starts = |items: &[catalog::Item], what: &str, ok: &dyn Fn(&catalog::Item) -> bool| {
        assert!(!items.is_empty(), "{what} is empty");
        for it in items {
            assert!(
                ok(it) && !prose(&it.detail),
                "core {what}/{}: unexpected detail {:?}",
                it.name,
                it.detail
            );
        }
    };
    // the parameter sections name a family (`TCP Parameters`); the
    // grammar adds the rest as `core parameter`
    starts(&c.params, "params", &|i| {
        i.detail.starts_with("core parameter")
            || (i.detail.to_ascii_lowercase().ends_with(" parameters")
                && i.detail.split_whitespace().count() <= 2)
    });
    starts(&c.functions, "functions", &|i| {
        i.detail.starts_with(i.name.as_str()) || i.detail.starts_with("core function")
    });
    // the form a heading writes (`$branch(name)`), never its label
    starts(&c.pvars, "pvars", &|i| i.detail.starts_with('$'));
    starts(&c.routes, "routes", &|i| {
        i.detail.starts_with("routing block")
    });
    starts(&c.statements, "statements", &|i| {
        i.detail.starts_with("control statement")
    });
    starts(&c.socket_attrs, "socket_attrs", &|i| {
        i.detail == "socket attribute"
    });
    starts(&c.listen_modifiers, "listen_modifiers", &|i| {
        i.detail == "listen modifier"
    });
}

#[test]
fn the_link_forms_are_the_upstream_sites_own() {
    assert_eq!(
        catalog::module_doc_url("6.1.5", "tm", "tm.p.fr_timer"),
        "https://www.kamailio.org/docs/modules/6.1.x/modules/tm.html#tm.p.fr_timer"
    );
    // a section upstream gives no id has none to link to: the page
    assert_eq!(
        catalog::module_doc_url("5.8.8", "benchmark", ""),
        "https://www.kamailio.org/docs/modules/5.8.x/modules/benchmark.html"
    );
    // an id upstream writes with parentheses is encoded, so the `)`
    // cannot end the Markdown link it is put in
    assert_eq!(
        catalog::module_doc_url("6.1.5", "siputils", "siputils.f.has_totag()"),
        "https://www.kamailio.org/docs/modules/6.1.x/modules/siputils.html#siputils.f.has_totag%28%29"
    );
    assert_eq!(
        catalog::core_doc_url("6.1.x", catalog::CorePage::Core, "dns_cache_flags"),
        "https://www.kamailio.org/wikidocs/cookbooks/6.1.x/core/#dns_cache_flags"
    );
    assert_eq!(
        catalog::core_doc_url("6.1.x", catalog::CorePage::Pseudovariables, ""),
        "https://www.kamailio.org/wikidocs/cookbooks/6.1.x/pseudovariables/"
    );
    assert_eq!(
        catalog::doc_link("https://www.kamailio.org/x"),
        "[documentation](https://www.kamailio.org/x)"
    );
}

/// The text a built-in entry shows: the note saying where an
/// undocumented entry comes from, if it is one, and the link.
fn expected_doc(it: &catalog::Item, module: &str, url: &str) -> String {
    match catalog::source_note(it, module) {
        Some(note) => format!("{note}\n\n{}", catalog::doc_link(url)),
        None => catalog::doc_link(url),
    }
}

#[test]
fn every_built_in_module_entry_links_its_upstream_page() {
    let mut checked = 0usize;
    let mut anchored = 0usize;
    let mut noted = 0usize;
    for version in catalog::builtin_versioned().versions() {
        let b = catalog::builtin_modules_at(version).expect("a listed release resolves");
        for m in &b.modules {
            for it in m.params.iter().chain(m.functions.iter()) {
                checked += 1;
                anchored += usize::from(!it.anchor.is_empty());
                noted += usize::from(it.source != catalog::Source::Documented);
                assert_eq!(
                    it.doc,
                    expected_doc(
                        it,
                        &m.name,
                        &catalog::module_doc_url(version, &m.name, &it.anchor)
                    ),
                    "{version} {}/{}",
                    m.name,
                    it.name
                );
            }
        }
    }
    assert!(checked > 9000, "only {checked} entries checked");
    // most sections carry an id upstream; a regression that dropped
    // every anchor would still pass the equality above
    assert!(
        anchored * 2 > checked,
        "{anchored} of {checked} entries have an anchor"
    );
    // and the C tables and aliases still say where they come from
    assert!(noted > 100, "only {noted} entries carry a source note");
}

#[test]
fn every_built_in_core_entry_links_its_upstream_page() {
    let b = catalog::builtin_core();
    let c = &b.core;
    let mut checked = 0usize;
    for (page, list) in [
        (catalog::CorePage::Core, &c.params),
        (catalog::CorePage::Core, &c.functions),
        (catalog::CorePage::Core, &c.routes),
        (catalog::CorePage::Core, &c.statements),
        (catalog::CorePage::Core, &c.socket_attrs),
        (catalog::CorePage::Core, &c.listen_modifiers),
        (catalog::CorePage::Pseudovariables, &c.pvars),
    ] {
        for it in list {
            checked += 1;
            assert_eq!(
                it.doc,
                expected_doc(it, "", &catalog::core_doc_url(&b.version, page, &it.anchor)),
                "core {}",
                it.name
            );
        }
    }
    assert!(checked > 600, "only {checked} entries checked");
    let debug = c
        .params
        .iter()
        .find(|p| p.name == "debug")
        .expect("debug is a core parameter");
    assert_eq!(
        debug.anchor, "debug",
        "a documented parameter links its own section"
    );
}

#[test]
fn a_hover_over_a_built_in_function_shows_its_signature_and_link() {
    let b = catalog::builtin_modules();
    let text = kamailio_lsp::logic::hover_markdown(
        &b.modules,
        "loadmodule \"tm.so\"\nrequest_route {\n    t_relay();\n}\n",
        "t_relay",
    )
    .expect("t_relay is documented");
    let series = format!(
        "{}.x",
        b.version.rsplit_once('.').expect("a release has a dot").0
    );
    assert!(
        text.contains(&format!(
            "[documentation](https://www.kamailio.org/docs/modules/{series}/modules/tm.html#tm.f.t_relay)"
        )),
        "{text}"
    );
    assert!(text.contains("t_relay("), "the signature: {text}");
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().expect("a fixture path has a parent"))
        .expect("the test can create its directory");
    std::fs::write(path, text).expect("the test can write its fixture");
}

/// A module README in the generated plain-text shape, every
/// description a sentence that appears nowhere else.
const DEMO_README: &str = "Demo Module

1. Admin Guide

1. Overview

   Overview paragraph of the demo fixture.

2. Parameters

2.1. zebra_timer (integer)

   Zebra crossing timer sentence of the demo fixture.

2.2. hidden_value (string)

   Quokka sentence documenting a section with no id.

3. Functions

3.1.  zebra_call(target)

   Zebra call sentence of the demo fixture.

3.2.  zebra_call(target, flags)

   Second zebra call signature sentence.
";

/// The docbook those headings come from. The overview holds a decoy
/// section with the parameter's title, which the parameters chapter
/// must win over; one parameter's section has no id; and one
/// function's id sits on its title, as some modules write it — the
/// published HTML does not render that id, so the entry links the
/// page, and not the other signature's section either.
const DEMO_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<chapter>
  <section id="demo.overview">
    <title>Overview</title>
    <section id="demo.overview.decoy">
      <title><varname>zebra_timer</varname> (integer)</title>
    </section>
  </section>
  <!-- <section id="demo.p.commented"><title>zebra_timer (integer)</title></section> -->
  <section id="demo.parameters">
    <title>Parameters</title>
    <section id="demo.p.zebra_timer">
      <title><varname>zebra_timer</varname> (integer)</title>
      <para>Zebra crossing timer sentence of the demo fixture.</para>
    </section>
    <section>
      <title><varname>hidden_value</varname> (string)</title>
    </section>
  </section>
  <section id="demo.functions">
    <title>Functions</title>
    <section id="demo.f.zebra_call">
      <title><function moreinfo="none">zebra_call(target)</function></title>
    </section>
    <section>
      <title id="demo.f.zebra_call2"><function>zebra_call(target, flags)</function></title>
    </section>
  </section>
</chapter>
"#;

const OKAPI_README: &str = "Okapi Module

1. Admin Guide

2. Parameters

2.1. okapi_mode (string)

   Okapi sentence of a module that only the newer release has.
";

/// Sentences of the fixtures that must not survive into a vendored
/// catalogue.
const FIXTURE_TEXT: [&str; 5] = [
    "Zebra crossing timer sentence",
    "Quokka sentence",
    "Zebra call sentence",
    "Second zebra call signature sentence",
    "Okapi sentence",
];

#[test]
fn the_module_generator_emits_no_harvested_text() {
    let scratch = common::Scratch::new("kamlsp-vendor-modules");
    let older = scratch.join("older");
    let newer = scratch.join("newer");
    for tree in [&older, &newer] {
        write(&tree.join("src/modules/demo/README"), DEMO_README);
        write(&tree.join("src/modules/demo/doc/demo_admin.xml"), DEMO_XML);
    }
    write(&newer.join("src/modules/okapi/README"), OKAPI_README);

    // POSITIVE CONTROL: the runtime harvest of a configured tree still
    // reads the text, so its absence below is the vendoring's doing
    let harvested = catalog::harvest_tree(&older);
    assert!(
        harvested[0]
            .params
            .iter()
            .any(|p| p.doc.contains("Zebra crossing")),
        "{harvested:?}"
    );

    let v = catalog::vendor_versioned(&[
        ("6.0.8".to_string(), older.clone()),
        ("6.1.5".to_string(), newer.clone()),
    ])
    .expect("two fixture trees vendor");
    let json = serde_json::to_string(&v).expect("the catalogue serializes");
    for text in FIXTURE_TEXT {
        assert!(!json.contains(text), "{text:?} was vendored: {json}");
    }
    assert!(
        !json.contains("\"doc\""),
        "a doc field was vendored: {json}"
    );

    let demo = v
        .at("6.1.5")
        .expect("the newer release resolves")
        .into_iter()
        .find(|m| m.name == "demo")
        .expect("demo is vendored");
    let anchor = |items: &[catalog::Item], name: &str, detail: &str| -> String {
        items
            .iter()
            .find(|i| i.name == name && i.detail == detail)
            .unwrap_or_else(|| panic!("{name} {detail} missing: {items:?}"))
            .anchor
            .clone()
    };
    assert_eq!(
        anchor(&demo.params, "zebra_timer", "integer"),
        "demo.p.zebra_timer"
    );
    assert_eq!(anchor(&demo.params, "hidden_value", "string"), "");
    assert_eq!(
        anchor(&demo.functions, "zebra_call", "zebra_call(target)"),
        "demo.f.zebra_call"
    );
    assert_eq!(
        anchor(&demo.functions, "zebra_call", "zebra_call(target, flags)"),
        ""
    );
}

const CORE_MD: &str = "# Core Cookbook

## Core Keywords

### zebra_fn

Keyword prose about zebras, a heading the function below shares.

## Core parameters

### zebra_param

Zebra param prose sentence.

``` c
# zebra_param is set like this
zebra_param = 1
```

### zebra_two, zebra_three

Zebra family prose sentence.

## Core Functions

### zebra_fn()

Zebra function prose sentence.

## Routing Blocks

### request_route

Zebra route prose sentence.

## Script Statements

### if

Zebra condition prose sentence.
";

const PVARS_MD: &str = "# Pseudo-Variables

## The list of pseudo-variables

### $zz - Zebra stripe label

Zebra stripe prose sentence.

### $zb(name) - Zebra branch label

Zebra branch prose sentence.
";

#[test]
fn the_core_generator_emits_no_harvested_text() {
    let scratch = common::Scratch::new("kamlsp-vendor-core");
    let book = scratch.join("docs/cookbooks/6.1.x");
    write(&book.join("core.md"), CORE_MD);
    write(&book.join("pseudovariables.md"), PVARS_MD);

    // POSITIVE CONTROL: the harvest of a configured wiki reads the text
    let harvested = catalog::harvest_core(&scratch);
    assert!(
        harvested
            .params
            .iter()
            .any(|p| p.doc.contains("Zebra param prose")),
        "{harvested:?}"
    );

    let b = catalog::vendor_core(&scratch, "6.1.x", None);
    let json = serde_json::to_string_pretty(&b).expect("the catalogue serializes");
    for text in [
        "prose",
        "Zebra stripe label",
        "Zebra branch label",
        "zebra_param is set",
    ] {
        assert!(!json.contains(text), "{text:?} was vendored: {json}");
    }
    assert!(
        !json.contains("\"doc\""),
        "a doc field was vendored: {json}"
    );

    let c = &b.core;
    let anchor = |items: &[catalog::Item], name: &str| -> String {
        items
            .iter()
            .find(|i| i.name == name)
            .unwrap_or_else(|| panic!("{name} missing: {items:?}"))
            .anchor
            .clone()
    };
    assert_eq!(anchor(&c.params, "zebra_param"), "zebra_param");
    // one heading names a family, and the slug is the heading's
    assert_eq!(anchor(&c.params, "zebra_two"), "zebra_two-zebra_three");
    assert_eq!(anchor(&c.params, "zebra_three"), "zebra_two-zebra_three");
    // the keyword heading came first, so this one is numbered — and the
    // `#` line inside the fence is not a heading
    assert_eq!(anchor(&c.functions, "zebra_fn"), "zebra_fn_1");
    assert_eq!(anchor(&c.routes, "request_route"), "request_route");
    assert_eq!(anchor(&c.statements, "if"), "if");
    // `else` is explained under `if`, so it links there
    assert_eq!(anchor(&c.statements, "else"), "if");
    // a pseudo-variable's slug is made of its label: it links the page
    assert_eq!(anchor(&c.pvars, "$zz"), "");
    let detail = |name: &str| {
        c.pvars
            .iter()
            .find(|p| p.name == name)
            .unwrap_or_else(|| panic!("{name} missing"))
            .detail
            .clone()
    };
    assert_eq!(detail("$zz"), "$zz");
    assert_eq!(detail("$zb"), "$zb(name)");
}
