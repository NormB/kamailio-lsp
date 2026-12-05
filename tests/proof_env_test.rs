//! `scripts/proof-env.sh` must prove against the wiki commit the core
//! catalogue was harvested from.
//!
//! The wiki is not tagged. The script used to clone its current HEAD
//! on every run, so the vendored core catalogue could not name the
//! input it came from, and a change upstream could fail CI on a
//! commit that changed nothing here. It now checks out one pinned
//! commit (`WIKI_COMMIT`, overridable as `KAMAILIO_WIKI_COMMIT`), from
//! a fresh clone and from an existing checkout alike, and reports the
//! pin as `KAMAILIO_LSP_TEST_WIKI_COMMIT`.
//!
//! Everything here is local: the "upstream" wiki is a repository made
//! by the test, and the Kamailio install and older trees are the
//! minimal stand-ins the script checks for, so it builds and clones
//! nothing else.

mod common;

use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=proof-env test",
            "-c",
            "user.email=proof-env@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn commit_cookbook(upstream: &Path, text: &str) -> String {
    let page = upstream.join("docs/cookbooks/6.1.x/core.md");
    std::fs::create_dir_all(page.parent().expect("the path has a parent directory"))
        .expect("the test can create its directory");
    std::fs::write(&page, text).expect("the test can write its file");
    git(upstream, &["add", "-A"]);
    git(upstream, &["commit", "-q", "-m", text]);
    git(upstream, &["rev-parse", "HEAD"])
}

/// Run the script with `pin` as the wiki commit; its output, or its
/// stderr as the error.
fn run_script(root: &Path, upstream: &Path, pin: &str) -> Result<String, String> {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/proof-env.sh");
    let out = Command::new("bash")
        .arg(&script)
        .env("PROOF_ROOT", root)
        .env("KAMAILIO_TAG", "9.9.9")
        .env("KAMAILIO_OLDER_TAGS", "9.9.8")
        .env(
            "KAMAILIO_WIKI_URL",
            format!("file://{}", upstream.display()),
        )
        .env("KAMAILIO_WIKI_COMMIT", pin)
        .env_remove("GITHUB_ENV")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .output()
        .expect("the script runs");
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).into_owned())
    }
}

/// A proof root holding what the script checks for before it would
/// build or clone Kamailio, and an empty upstream wiki repository.
fn stand_ins(scratch: &Path) -> (std::path::PathBuf, std::path::PathBuf) {
    let upstream = scratch.join("upstream-wiki");
    let root = scratch.join("proof");
    std::fs::create_dir_all(&upstream).expect("the test can create its directory");
    git(&upstream, &["init", "-q"]);
    let bin = root.join("inst-9.9.9/sbin/kamailio");
    std::fs::create_dir_all(bin.parent().expect("the path has a parent directory"))
        .expect("the test can create its directory");
    std::fs::write(&bin, "#!/bin/sh\n").expect("the test can write its file");
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755))
        .expect("the test can make its stand-in executable");
    let tm = root.join("inst-9.9.9/lib64/kamailio/modules/tm.so");
    std::fs::create_dir_all(tm.parent().expect("the path has a parent directory"))
        .expect("the test can create its directory");
    std::fs::write(&tm, "").expect("the test can write its file");
    std::fs::create_dir_all(root.join("kamailio-9.9.8/src/modules"))
        .expect("the test can create its directory");
    (root, upstream)
}

#[test]
fn the_wiki_checkout_is_the_pinned_commit_and_not_upstream_head() {
    let scratch = common::Scratch::new("kamlsp-proof-env-pin");
    let (root, upstream) = stand_ins(&scratch);
    let wiki = root.join("kamailio-wiki");

    let first = commit_cookbook(&upstream, "first");
    let second = commit_cookbook(&upstream, "second");
    // a fresh clone: upstream HEAD is `second`, the pin is `first`
    let env = run_script(&root, &upstream, &first).expect("the script provisions");
    assert_eq!(
        git(&wiki, &["rev-parse", "HEAD"]),
        first,
        "a fresh checkout must be the pinned commit, not upstream HEAD"
    );
    assert_eq!(
        std::fs::read_to_string(wiki.join("docs/cookbooks/6.1.x/core.md"))
            .expect("the checkout has the page"),
        "first"
    );
    assert!(
        env.contains(&format!("export KAMAILIO_LSP_TEST_WIKI_COMMIT={first}\n")),
        "the script reports its pin: {env}"
    );

    // an existing checkout moves to a new pin, and only to it
    commit_cookbook(&upstream, "third");
    run_script(&root, &upstream, &second).expect("the script provisions");
    assert_eq!(
        git(&wiki, &["rev-parse", "HEAD"]),
        second,
        "an existing checkout must move to the pin, not to upstream HEAD"
    );
    assert_eq!(
        std::fs::read_to_string(wiki.join("docs/cookbooks/6.1.x/core.md"))
            .expect("the checkout has the page"),
        "second"
    );
}

#[test]
fn a_wiki_pin_that_is_not_a_commit_id_is_refused() {
    let scratch = common::Scratch::new("kamlsp-proof-env-ref");
    let (root, upstream) = stand_ins(&scratch);
    commit_cookbook(&upstream, "first");
    // a ref would follow upstream, which is what the pin ends
    let err = run_script(&root, &upstream, "HEAD").expect_err("a ref is not a pin");
    assert!(err.contains("40-hex commit id"), "{err}");
    assert!(
        !root.join("kamailio-wiki/docs").exists(),
        "nothing is checked out for a refused pin"
    );
}

/// The checkout the suite proves against is the commit the script
/// pins: this is what ties the vendored core catalogue, which its
/// drift gate holds against this checkout, to one named input.
#[test]
fn the_provisioned_wiki_is_at_its_pin() {
    let wiki = common::required_env("KAMAILIO_LSP_TEST_WIKI");
    let pin = common::required_env("KAMAILIO_LSP_TEST_WIKI_COMMIT");
    assert_eq!(pin.len(), 40, "the pin is a full commit id: {pin:?}");
    assert_eq!(
        git(Path::new(&wiki), &["rev-parse", "HEAD"]),
        pin,
        "{wiki} is not at the pinned commit; run scripts/proof-env.sh"
    );
}
