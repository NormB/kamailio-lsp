# Security Policy

## Reporting a Vulnerability

**Do not open a public issue for security vulnerabilities.**

Report privately via GitHub's private vulnerability reporting:
<https://github.com/NormB/kamailio-lsp/security/advisories/new>

Include a description, steps to reproduce or proof of concept, an
impact assessment, and (optionally) your name/handle for credit.

## Response Timeline

| Stage | Target |
|-------|--------|
| Acknowledgment | 48 hours |
| Initial assessment | 7 days |
| Fix for critical issues | 30 days |
| Public disclosure | After fix is released |

## Scope

- **The `-c` execution model** — the server runs `kamailio -c` on the
  opened file, which dlopens the modules that file loads. Bypasses of
  the documented opt-out (`kamailioPath` empty), or ways to make the
  server run `-c` on files/paths the user did not open, are in scope.
- **The no-network property** — the server links no HTTP client and
  opens no sockets; it speaks to the editor over stdin/stdout. Any
  path by which configuration content, file paths, or environment
  values reach the network is a vulnerability, not a feature request.
- **Parser robustness** — crafted cfg text, README/markdown module
  docs, or `kamailio -c` output that crashes the server or corrupts
  its responses (all three parsers are fuzz-adjacent surfaces; they
  must fail closed).
- **Subprocess handling** — argument injection into the `kamailio`
  invocation, or resource exhaustion that survives the timeout and
  serialization bounds.

## Out of scope

- Vulnerabilities in Kamailio itself (report to the Kamailio project).
- Code execution caused by opening an untrusted cfg *with diagnostics
  deliberately enabled* — that is the documented trust model; see the
  Security section of `docs/ADMIN.md`.

## Advisories recorded as not affecting kamailio-lsp

CI's npm-audit job and the push hook run osv-scanner over every
tracked JavaScript lockfile (`scripts/gate.sh npm-audit`). They fail on
any advisory in [osv.dev](https://osv.dev/) that covers a locked
version. A dependency advisory with no usable fixed version can be
recorded as not affecting the project in an `osv-scanner.toml` next to
the lockfile, with the reason and an `effectiveUntil` date. OSV-Scanner
and the OpenSSF Scorecard honor the record. The record stops applying
on its date, and the gate fails when a record matches nothing.
`tests/osv_scanner_config_test.rs` fails when a record has no reason
or no date. `CONTRIBUTING.md` shows a record.

No advisory is recorded at present.

[GHSA-g3hv-75wg-m249](https://osv.dev/GHSA-g3hv-75wg-m249) was recorded
here while the VS Code client resolved minimatch 10.2.6 through
vscode-languageclient 11.0.1. The client now uses vscode-languageclient
12.0.0, which resolves minimatch 11.0.10. Neither that advisory nor
[GHSA-c859-jr93-m5j4](https://osv.dev/GHSA-c859-jr93-m5j4)
(`minimatch.escape()`, fixed in 11.0.8) covers that version, so the
record and `client/osv-scanner.toml` are gone.

## Verifying a release

Releases after v0.22.0 attach three files that prove where every asset
came from. The `publish` job in `.github/workflows/release.yml` makes
them from its own short-lived OpenID Connect identity. No signing key
is stored anywhere.

| File | What it is |
|---|---|
| `SHA256SUMS.txt` | The SHA-256 of every archive and `.vsix` in the release |
| `SHA256SUMS.txt.sigstore.json` | A keyless Sigstore signature over `SHA256SUMS.txt` |
| `kamailio-lsp-<tag>.intoto.jsonl` | The SLSA build provenance for every asset, as a Sigstore bundle |

Check the signature with [cosign](https://docs.sigstore.dev/cosign/system_config/installation/),
then check your download against the signed list:

```sh
cosign verify-blob SHA256SUMS.txt \
    --bundle SHA256SUMS.txt.sigstore.json \
    --certificate-identity-regexp '^https://github\.com/NormB/kamailio-lsp/\.github/workflows/release\.yml@refs/tags/v' \
    --certificate-oidc-issuer https://token.actions.githubusercontent.com
sha256sum -c SHA256SUMS.txt --ignore-missing
```

Or check the provenance of one asset with the
[GitHub CLI](https://cli.github.com/) 2.49 or newer:

```sh
gh attestation verify kamailio-lsp-<tag>-x86_64-linux-gnu.tar.gz \
    --bundle kamailio-lsp-<tag>.intoto.jsonl --repo NormB/kamailio-lsp
```

The `publish` job runs both checks before it creates the release, so a
release whose files do not verify is never published.

## Data handling

No configuration content leaves the machine. There is no telemetry,
no analytics, no crash reporting, no update check, and no model in the
product — hover and completion text is parsed from Kamailio's own
documentation on disk. The server reads the cfg and its include
closure plus the source tree and wiki checkout you configure, writes a
documentation cache under `cacheDir`, and executes exactly one
external program: your `kamailio` binary, for `-c` diagnostics. The
Data handling section of `README.md` has the full account, including
the `trace.server` caveat.
