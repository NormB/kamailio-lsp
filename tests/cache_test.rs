//! Catalog cache: harvest results are cached per (source tree, wiki)
//! pair and invalidated when either changes.

mod common;

use kamailio_lsp::catalog::{CoreDocs, Item, ModuleDoc, load_cached, save_cache, tree_fingerprint};

fn mk_tree(tag: &str) -> common::Scratch {
    let root = common::Scratch::new(&format!("kamlsp-cache-tree-{tag}"));
    std::fs::create_dir_all(root.join("src").join("modules").join("m"))
        .expect("the test can create its directory");
    root
}

fn mk_wiki(tag: &str) -> common::Scratch {
    let root = common::Scratch::new(&format!("kamlsp-cache-wiki-{tag}"));
    std::fs::create_dir_all(&root).expect("the test can create its directory");
    std::fs::write(root.join("core.md"), "# Core Cookbook\n").expect("the test can write its file");
    root
}

fn sample() -> (Vec<ModuleDoc>, CoreDocs) {
    (
        vec![ModuleDoc {
            name: "tm".into(),
            params: vec![Item {
                name: "fr_timer".into(),
                detail: "integer".into(),
                doc: "d".into(),
                anchor: String::new(),
                source: kamailio_lsp::catalog::Source::Documented,
            }],
            functions: vec![],
        }],
        CoreDocs {
            functions: vec![Item {
                name: "exit".into(),
                detail: "exit".into(),
                doc: "d".into(),
                anchor: String::new(),
                source: kamailio_lsp::catalog::Source::Documented,
            }],
            params: vec![],
            pvars: vec![],
            routes: vec![],
            statements: vec![],
            socket_attrs: vec![],
            listen_modifiers: vec![],
            log_levels: vec![],
        },
    )
}

#[test]
fn cache_roundtrips_and_invalidates_on_tree_change() {
    let tree = mk_tree("rt");
    let wiki = mk_wiki("rt");
    let scratch = common::Scratch::new("kamlsp-cache");
    let cache = scratch.path().to_path_buf();
    let (mods, core) = sample();

    // nothing cached yet
    assert!(load_cached(&tree, Some(&wiki), &cache).is_none());

    save_cache(&tree, Some(&wiki), &cache, &mods, &core).expect("save");
    let (m2, c2) = load_cached(&tree, Some(&wiki), &cache).expect("hit");
    assert_eq!(m2, mods);
    assert_eq!(c2.functions[0].name, "exit");

    // change the tree: new module directory => new fingerprint => miss
    std::thread::sleep(std::time::Duration::from_millis(1100));
    std::fs::create_dir_all(tree.join("src").join("modules").join("new_mod")).unwrap();
    assert!(
        load_cached(&tree, Some(&wiki), &cache).is_none(),
        "stale cache must miss after the tree changes"
    );
}

#[test]
fn wiki_identity_is_part_of_the_fingerprint() {
    let tree = mk_tree("wk");
    let wiki_a = mk_wiki("wka");
    let wiki_b = mk_wiki("wkb");
    assert_ne!(
        tree_fingerprint(&tree, Some(&wiki_a)),
        tree_fingerprint(&tree, Some(&wiki_b)),
        "different wikis must not share a cache entry"
    );
    assert_ne!(
        tree_fingerprint(&tree, Some(&wiki_a)),
        tree_fingerprint(&tree, None),
        "wiki-less harvest must not share a cache entry with a wiki'd one"
    );
}

#[test]
fn corrupt_cache_is_a_miss_not_a_panic() {
    let tree = mk_tree("corrupt");
    let scratch = common::Scratch::new("kamlsp-cache-c");
    let cache = scratch.path().to_path_buf();
    std::fs::create_dir_all(&cache).unwrap();
    let fp = tree_fingerprint(&tree, None);
    std::fs::write(cache.join(format!("{fp}.json")), b"{not json").unwrap();
    assert!(load_cached(&tree, None, &cache).is_none());
}

#[test]
fn distinct_trees_have_distinct_fingerprints() {
    let a = mk_tree("a");
    let b = mk_tree("b");
    assert_ne!(tree_fingerprint(&a, None), tree_fingerprint(&b, None));
}

#[test]
fn cache_writes_are_atomic_and_leave_no_temp_files() {
    let tree = mk_tree("atomic");
    let scratch = common::Scratch::new("kamlsp-cache-a");
    let cache = scratch.path().to_path_buf();
    let (mods, core) = sample();

    // hammer: concurrent writers and readers; a torn write would make
    // a reader parse a partial file (load must be Some(valid) or None,
    // and must never panic)
    let tree2 = tree.path().to_path_buf();
    let cache2 = cache.clone();
    let writer = std::thread::spawn(move || {
        for _ in 0..200 {
            save_cache(&tree2, None, &cache2, &mods, &core).unwrap();
        }
    });
    for _ in 0..200 {
        if let Some((m, _)) = load_cached(&tree, None, &cache) {
            assert_eq!(m[0].name, "tm");
        }
    }
    writer.join().unwrap();

    // after the dust settles: exactly the final artifact, no temp litter
    let leftovers: Vec<String> = std::fs::read_dir(&cache)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| !n.ends_with(".json"))
        .collect();
    assert!(leftovers.is_empty(), "temp files leaked: {leftovers:?}");

    // a stray temp file from a crashed writer must be ignored by load
    std::fs::write(cache.join("deadbeef.json.tmp"), b"{torn").unwrap();
    assert!(load_cached(&tree, None, &cache).is_some());
}

#[test]
fn editing_a_harvested_readme_invalidates_the_cache() {
    // directory mtimes do not move when a FILE's content changes —
    // the manifest must watch the harvested files themselves
    let tree = mk_tree("edit");
    let readme = tree.join("src/modules/m/README");
    std::fs::write(
        &readme,
        "M Module\n\n2. Parameters\n\n2.1. p (int)\n\n   Doc A.\n",
    )
    .unwrap();
    let scratch = common::Scratch::new("kamlsp-cache-e");
    let cache = scratch.path().to_path_buf();
    let (mods, core) = sample();
    save_cache(&tree, None, &cache, &mods, &core).expect("save");
    assert!(load_cached(&tree, None, &cache).is_some(), "warm hit");

    let modules_dir = tree.join("src/modules");
    let dir_mtime_before = std::fs::metadata(&modules_dir).unwrap().modified().unwrap();
    // different content, different size: no sleep needed
    std::fs::write(
        &readme,
        "M Module\n\n2. Parameters\n\n2.1. p (int)\n\n   Doc B, now longer than before.\n",
    )
    .unwrap();
    let dir_mtime_after = std::fs::metadata(&modules_dir).unwrap().modified().unwrap();
    assert_eq!(
        dir_mtime_before, dir_mtime_after,
        "precondition: editing the file must not touch the directory mtime"
    );
    assert!(
        load_cached(&tree, None, &cache).is_none(),
        "edited README content must invalidate the cache"
    );
}

#[test]
fn same_size_readme_edit_invalidates_via_mtime() {
    let tree = mk_tree("mt");
    let readme = tree.join("src/modules/m/README");
    std::fs::write(&readme, "M Module\n\n2. Functions\n\n2.1. f()\n\n   AAA.\n").unwrap();
    let scratch = common::Scratch::new("kamlsp-cache-mt");
    let cache = scratch.path().to_path_buf();
    let (mods, core) = sample();
    save_cache(&tree, None, &cache, &mods, &core).expect("save");
    // same byte count, different bytes; the mtime tick is the signal
    std::thread::sleep(std::time::Duration::from_millis(1100));
    std::fs::write(&readme, "M Module\n\n2. Functions\n\n2.1. f()\n\n   BBB.\n").unwrap();
    assert!(
        load_cached(&tree, None, &cache).is_none(),
        "same-size edit must invalidate via the file mtime"
    );
}

#[test]
fn editing_a_wiki_cookbook_page_invalidates_the_cache() {
    let tree = mk_tree("wedit");
    let wiki = mk_wiki("wedit");
    let scratch = common::Scratch::new("kamlsp-cache-we");
    let cache = scratch.path().to_path_buf();
    let (mods, core) = sample();
    save_cache(&tree, Some(&wiki), &cache, &mods, &core).expect("save");
    assert!(load_cached(&tree, Some(&wiki), &cache).is_some());
    std::fs::write(
        wiki.join("core.md"),
        "# Core Cookbook\n\n## Core Functions\n\n### newfn()\n\nNew.\n",
    )
    .unwrap();
    assert!(
        load_cached(&tree, Some(&wiki), &cache).is_none(),
        "edited core.md must invalidate the cache"
    );
}

#[test]
fn adversarial_module_names_are_fingerprint_distinct_and_safe() {
    // backslashes, quotes, pipes (the manifest separator), and
    // spaces in module directory names must neither panic nor
    // collide two different trees
    let a = mk_tree("advA");
    let b = mk_tree("advB");
    for (tree, name) in [(&a, "we\"ird\\mod"), (&b, "we\"ird|mod")] {
        let d = tree.join("src/modules").join(name);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("README"), "X Module\n").unwrap();
    }
    let fa = tree_fingerprint(&a, None);
    let fb = tree_fingerprint(&b, None);
    assert!(!fa.is_empty() && !fb.is_empty());
    // identical except for the weird dir name: must not collide
    // (note: the trees also differ by root path; the real assertion
    // is per-tree stability + no panic on hostile names)
    assert_eq!(fa, tree_fingerprint(&a, None), "fingerprint is stable");
    assert_ne!(fa, fb);
}

/// Whether a change to `rel` (under the tree, or under the wiki when
/// `in_wiki`) changes the fingerprint. The second write has another
/// length, so the size in the manifest differs whatever the clock's
/// granularity.
fn edit_changes_fingerprint(tag: &str, rel: &str, in_wiki: bool) -> bool {
    let tree = mk_tree(&format!("edit-{tag}"));
    let wiki = mk_wiki(&format!("edit-{tag}"));
    let path = if in_wiki {
        wiki.join(rel)
    } else {
        tree.join(rel)
    };
    std::fs::create_dir_all(path.parent().expect("a file under a root")).expect("its directory");
    std::fs::write(&path, "a").expect("the first write");
    let before = tree_fingerprint(&tree, Some(&wiki));
    std::fs::write(&path, "ab").expect("the second write");
    before != tree_fingerprint(&tree, Some(&wiki))
}

/// The harvest reads more than the module READMEs and the two wiki
/// pages: the grammar and lexer (socket syntax and the reconciled core
/// names), `xlog.c` (the log levels), every module's C sources and
/// headers (parameter tables, function aliases) and the macros under
/// `src/lib`. An edit to any of them must reach the reader, so each
/// must change the fingerprint.
#[test]
fn every_source_the_harvest_reads_is_fingerprinted() {
    let mut missed = Vec::new();
    for (i, (rel, in_wiki)) in [
        ("src/core/cfg.y", false),
        ("src/core/cfg.lex", false),
        ("src/modules/xlog/xlog.c", false),
        ("src/modules/m/m.c", false),
        ("src/modules/m/m.h", false),
        ("src/lib/reg.h", false),
        ("core.md", true),
        ("pseudovariables.md", true),
    ]
    .iter()
    .enumerate()
    {
        if !edit_changes_fingerprint(&i.to_string(), rel, *in_wiki) {
            missed.push(*rel);
        }
    }
    assert!(
        missed.is_empty(),
        "an edit to these left the fingerprint unchanged, so a stale cache would be served: {missed:?}"
    );
}

/// A file no harvest reads leaves the fingerprint alone.
#[test]
fn an_unharvested_file_leaves_the_fingerprint_alone() {
    assert!(
        !edit_changes_fingerprint("unread", "src/modules/m/notes.txt", false),
        "a file no harvest reads changed the fingerprint"
    );
}

/// Every file the core harvest reads outside the module directories,
/// and every wiki page it reads, is in the fingerprint. The harvest
/// reads them only through `TREE_FILES` and `WIKI_PAGES` (a debug build
/// refuses any other read, and the harvest tests run one), so a file
/// added to the harvest cannot be left out of the fingerprint.
#[test]
fn every_listed_file_is_fingerprinted() {
    let tree_files = kamailio_lsp::catalog::TREE_FILES;
    let pages = kamailio_lsp::catalog::WIKI_PAGES;
    assert!(
        tree_files.len() >= 3 && pages.len() >= 2,
        "{tree_files:?} {pages:?}"
    );
    let mut missed: Vec<&str> = Vec::new();
    for (i, rel) in tree_files.iter().enumerate() {
        if !edit_changes_fingerprint(&format!("tree-{i}"), rel, false) {
            missed.push(rel);
        }
    }
    for (i, rel) in pages.iter().enumerate() {
        if !edit_changes_fingerprint(&format!("page-{i}"), rel, true) {
            missed.push(rel);
        }
    }
    assert!(missed.is_empty(), "not fingerprinted: {missed:?}");
}
