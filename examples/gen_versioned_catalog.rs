//! Regenerate the built-in module catalogue from several pinned trees.
//!
//!     cargo run --example gen_versioned_catalog -- \
//!         5.8.8=/path/to/5.8.8 6.0.8=/path/to/6.0.8 6.1.5=/path/to/6.1.5 \
//!         > src/modules_builtin.json
//!
//! Releases must be given oldest first: the first becomes the base and
//! each later one becomes a delta against the release before it. The
//! trees need only to be checked out — nothing is built, because the
//! catalogue is harvested from source files alone.
//!
//! What it prints is `catalog::vendor_versioned`: names, types,
//! signatures and the anchor of each item's upstream section, and no
//! description text.
//!
//! `scripts/proof-env.sh` provisions exactly these trees and exports
//! them as `KAMAILIO_LSP_TEST_TREES` in this same `<version>=<path>`
//! form, so the vendored file and the suite that checks it derive from
//! one list.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 2 {
        eprintln!(
            "usage: gen_versioned_catalog <version>=<tree> <version>=<tree> [...]  (oldest first)"
        );
        std::process::exit(2);
    }
    let mut trees = Vec::new();
    for arg in &args {
        let Some((version, tree)) = arg.split_once('=') else {
            eprintln!("expected <version>=<tree>, got '{arg}'");
            std::process::exit(2);
        };
        trees.push((version.to_string(), std::path::PathBuf::from(tree)));
    }
    let out = match kamailio_lsp::catalog::vendor_versioned(&trees) {
        Ok(out) => out,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    println!(
        "{}",
        serde_json::to_string(&out)
            .expect("derived Serialize on structs, strings and lists cannot fail")
    );
}
