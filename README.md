# sieve

sieve works out, per pull request, which heavy CI jobs a change can affect.

**From v0.6.0 on it never says skip.** Earlier versions could skip
a job although the change affected it. What sieve would have selected is in the
JSON output under `report`, for reading only ([why](docs/reference.md#this-version-never-says-skip)).

## Vision

Expensive checks (proofs, hardware runs, cross-architecture builds) should run
on every change that can affect them and on no other. The goal is one
classifier the whole fleet shares, whose inputs come from the build graph
rather than hand-kept path lists, and whose skips are checked by tools that live
outside it.

## Why use it

These points describe the calculation behind `report`; no job is skipped by it.

- **It fails open.** An unknown path, a CI or toolchain file, a failed diff, an
  input it cannot resolve or any internal error selects every job. The
  [corpus](tests/corpus/) of 74 cases runs on every CI run against the native
  binary, requiring the exact expected set in both directions ([what runs everything](docs/reference.md#what-runs-everything)).
- **A class is left out only for files it says it doesn't read.** The
  `not_read` list is yours, and `sieve unread --copy` makes a copy without those
  files, where the job can show it ([when a class is skipped](docs/reference.md#when-a-class-is-skipped)).
- **The build graph checks the config.** sieve follows Cargo manifests,
  path dependencies, `include!`, `build.rs`, WIT, Zephyr modules and literal
  Bazel sources. `sieve check-graph` checks the config against the real tree
  and fails when a claimed directory moves or a manifest is gone ([config](docs/reference.md#sievetoml)).
- **You can measure it before switching.** `sieve equivalence` replays your
  current change detector and sieve over your own history and exits 1 if any
  commit would select less. When gale switched, it reported all of its last 400
  commits identical ([switching over](docs/reference.md#switching-a-repository-over)).
  A [replay of gale's last 50 merged pull requests](docs/replay-gale-2026-12-04.md)
  shows how often a real repository could skip anything: 7 of 50.

## Quick start

Install a signed release (Linux x86_64 and aarch64 musl, macOS arm64; a WASI
component is attached too):

```sh
V=v0.6.0 T=x86_64-unknown-linux-musl   # or aarch64-unknown-linux-musl, aarch64-apple-darwin
gh release download $V -R pulseengine/sieve -p "sieve-$V-$T.tar.gz" -p 'SHA256SUMS.txt*'
cosign verify-blob --bundle SHA256SUMS.txt.cosign.bundle \
  --certificate-identity-regexp '^https://github.com/pulseengine/sieve/.github/workflows/release.yml@refs/tags/v.*$' \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com SHA256SUMS.txt
grep "sieve-$V-$T.tar.gz" SHA256SUMS.txt | shasum -a 256 -c && tar xzf "sieve-$V-$T.tar.gz"
```

Then, in a Rust repository:

```sh
printf 'schema = "sieve.config.v1"\n\n[class.rust]\ncargo = ["Cargo.toml"]\n' > sieve.toml
./sieve classify --config sieve.toml --paths src/main.rs --explain   # the report, and why
./sieve check-graph --config sieve.toml                              # controls on the real tree
```

In CI, run `sieve classify --event pull_request --base "$BASE_SHA" --format
github-output` once and gate each heavy job with the exact `if:` form in
[the reference](docs/reference.md#use), so a crashed classifier still runs it.

## Status

| part | state |
|---|---|
| `classify`, `graph`, `check-graph` (git and paths mode) | works; gale gates its CI on it ([config](https://github.com/pulseengine/gale/blob/main/sieve.toml)) |
| `check-workflows` (required checks cannot be skipped by a filter) | works |
| `equivalence`, `observe` (switch-over and field miss counts) | works |
| WASI p2 component | works for paths mode only; git mode fails open; digest signed, component itself not yet signed |
| `review`, `review-gate` (merge on green or owner review) | prototype; the gate runs as an advisory check on this repository only |
| bit-identical builds | Linux hosts reproduce the component; macOS differs (#56) |

## Where to find more

- [Reference](docs/reference.md): every command, the config, what runs
  everything, workflow gates, drift detection, the review rules.
- [Planted defects](docs/planted-defects.md) and
  [plant](https://github.com/pulseengine/plant): the independent false-skip
  controls. The decider and its check live in separate repositories.
- [Plan](docs/plan.md) and `artifacts/` (requirements, safety analysis and
  design decisions, validated by [rivet](https://github.com/pulseengine/rivet)).
- Release verification: the commands above, plus `gh attestation verify
  <asset> --repo pulseengine/sieve` for build provenance.

## Contributing

Issues and pull requests are welcome, including a replay of sieve on your own
repository. Licence: Apache-2.0.
