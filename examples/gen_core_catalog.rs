//! Regenerate the built-in core catalogue from the pinned wiki and tree.
//!
//!     cargo run --example gen_core_catalog -- <wiki> <version> [src-tree] > src/core_builtin.json
//!
//! The result is vendored so core-language completion works before the
//! user has configured anything. What it prints is
//! `catalog::vendor_core`: names, details and the anchor of each item's
//! cookbook section, and no description text. A test asserts the
//! vendored file still equals that output for the pinned inputs
//! (`scripts/proof-env.sh` pins the wiki commit), so it cannot drift.

fn main() {
    let mut args = std::env::args().skip(1);
    let wiki = args
        .next()
        .expect("usage: gen_core_catalog <wiki> <version> [src-tree]");
    let version = args
        .next()
        .expect("usage: gen_core_catalog <wiki> <version> [src-tree]");
    let src = args.next();
    let out = kamailio_lsp::catalog::vendor_core(
        std::path::Path::new(&wiki),
        &version,
        src.as_deref().map(std::path::Path::new),
    );
    println!(
        "{}",
        serde_json::to_string_pretty(&out)
            .expect("derived Serialize on structs, strings and lists cannot fail")
    );
}
