#!/usr/bin/env bash
# Provision the real Kamailio tree, wiki checkout and binary that the
# proof suite runs against.
#
# A skipped test is a failed test in this repo: the suite refuses to
# run without this environment rather than quietly reporting green
# while proving nothing.  This script is how you satisfy it, and CI
# runs this same script — the gate and its fixer derive from one rule,
# so a green CI means the proofs actually ran.
#
#   eval "$(scripts/proof-env.sh)"   # local shell
#   scripts/proof-env.sh             # in CI: appends to $GITHUB_ENV
#
# Everything lands under .proof/ (gitignored). A local run reuses the
# tagged trees and the build, so the build happens once. The wiki is
# not tagged, so it is pinned to one commit, $WIKI_COMMIT: the commit
# src/core_builtin.json is harvested from. A fresh clone and an
# existing checkout are both brought to exactly that commit, so a
# change upstream cannot move what the suite proves against; moving
# the pin is a change here, with the catalogue regenerated from it.
# CI reuses nothing: the only cache in the workflow is
# Swatinem/rust-cache, which caches Cargo artefacts and not this
# directory, so every CI run re-clones all
# three trees and rebuilds $TAG from scratch. Said the other way
# round, adding a release costs CI one shallow clone per run — which
# is affordable precisely because the older ones are never built.
set -euo pipefail

TAG="${KAMAILIO_TAG:-6.1.5}"
# The releases the versioned catalogue covers: the newest of each live
# line, oldest first. Only $TAG is ever BUILT — the older ones are
# harvested from source alone, which is all the catalogue needs, so
# adding a release costs a shallow clone rather than a compile.
OLDER_TAGS="${KAMAILIO_OLDER_TAGS:-5.8.8 6.0.8}"
ROOT="${PROOF_ROOT:-${PWD}/.proof}"
SRC="$ROOT/kamailio-$TAG"
WIKI="$ROOT/kamailio-wiki"
WIKI_URL="${KAMAILIO_WIKI_URL:-https://github.com/kamailio/kamailio-wiki.git}"
# kamailio-wiki main on 2026-11-25 (cookbooks/devel/core.md:
# sip_parser_log). A full commit id: a branch or tag would follow
# upstream, which is what the pin is for not doing.
WIKI_COMMIT="${KAMAILIO_WIKI_COMMIT:-67707b2cb01ddedde954bd70c1445be763bfaa0a}"
INST="$ROOT/inst-$TAG"

# The only modules any test loads.  Building the full set is minutes
# of compile for no extra coverage.
MODULES="sl tm pv htable"

log() { printf '%s\n' "$*" >&2; }

if ! printf '%s' "$WIKI_COMMIT" | grep -Eqx '[0-9a-f]{40}'; then
	log "KAMAILIO_WIKI_COMMIT must be a 40-hex commit id, not '$WIKI_COMMIT'"
	exit 1
fi

if [ "$(git -C "$WIKI" rev-parse -q --verify HEAD 2>/dev/null || true)" != "$WIKI_COMMIT" ]; then
	log "checking out kamailio-wiki $WIKI_COMMIT into $ROOT"
	if [ ! -d "$WIKI/.git" ]; then
		rm -rf "$WIKI"
		mkdir -p "$WIKI"
		git -C "$WIKI" init -q
	fi
	git -C "$WIKI" fetch -q --depth 1 "$WIKI_URL" "$WIKI_COMMIT"
	git -C "$WIKI" checkout -q --force --detach FETCH_HEAD
fi
if [ "$(git -C "$WIKI" rev-parse HEAD)" != "$WIKI_COMMIT" ]; then
	log "kamailio-wiki in $WIKI is not at $WIKI_COMMIT"
	exit 1
fi

if [ ! -x "$INST/sbin/kamailio" ]; then
	log "provisioning Kamailio $TAG into $ROOT"
	rm -rf "$SRC" "$INST"
	mkdir -p "$ROOT"
	git clone -q --depth 1 --branch "$TAG" \
		https://github.com/kamailio/kamailio.git "$SRC"

	# `skip_modules` is appended to the default exclusion list, so
	# listing everything we do not need leaves exactly the core plus
	# $MODULES
	skip=""
	for m in $(ls "$SRC/src/modules"); do
		case " $MODULES " in
		*" $m "*) ;;
		*) skip="$skip $m" ;;
		esac
	done

	make -C "$SRC" FLAVOUR=kamailio PREFIX="$INST" \
		skip_modules="$skip" cfg >/dev/null
	make -C "$SRC" -j"$(nproc)" all >/dev/null
	make -C "$SRC" install >/dev/null
	log "built $("$INST/sbin/kamailio" -V 2>&1 | head -1)"
fi

# lib vs lib64 varies by platform; ask the filesystem rather than guess
TM="$(find "$INST" -name tm.so -print -quit)"
[ -n "$TM" ] || {
	log "tm.so missing under $INST — the build did not install modules"
	exit 1
}
MPATH="$(dirname "$TM")/"

# Source-only checkouts of the older supported releases. The
# versioned catalogue is base-plus-deltas across these, and its
# round-trip proof needs every one of them present.
TREES=""
for t in $OLDER_TAGS; do
	d="$ROOT/kamailio-$t"
	if [ ! -d "$d/src/modules" ]; then
		log "cloning Kamailio $t (source only) into $ROOT"
		rm -rf "$d"
		git clone -q --depth 1 --branch "$t" \
			https://github.com/kamailio/kamailio.git "$d"
	fi
	TREES="${TREES:+$TREES,}$t=$d"
done
TREES="${TREES:+$TREES,}$TAG=$SRC"

emit() {
	printf 'KAMAILIO_LSP_TEST_TREES=%s\n' "$TREES"
	printf 'KAMAILIO_LSP_TEST_TREE=%s\n' "$SRC"
	printf 'KAMAILIO_LSP_TEST_WIKI=%s\n' "$WIKI"
	printf 'KAMAILIO_LSP_TEST_WIKI_COMMIT=%s\n' "$WIKI_COMMIT"
	printf 'KAMAILIO_LSP_TEST_BIN=%s\n' "$INST/sbin/kamailio"
	printf 'KAMAILIO_LSP_TEST_MPATH=%s\n' "$MPATH"
}

if [ -n "${GITHUB_ENV:-}" ]; then
	emit >>"$GITHUB_ENV"
	log "proof environment written to \$GITHUB_ENV"
else
	emit | sed 's/^/export /'
fi
