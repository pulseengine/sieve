# sieve

sieve finds required checks that could be skipped or would never report, and
sorts a pull request into "may merge when green" or "the owner reviews first".

sieve does not skip jobs.

## What it does

- **`check-workflows`** reads your workflow files and the list of required
  checks. It fails when a required check could be skipped or would never
  report: a path filter, a branch filter, a missing `merge_group` trigger, an
  `if:` or `needs:` that can skip the job, `continue-on-error`, or a name no
  job produces. It reads the files and does not run them; [what it cannot
  see](docs/reference.md#what-check-workflows-cannot-see) is listed.
- **`review`** compares two commits and answers `merge-on-green` or
  `owner-review`, with the rule and the path that matched. Workflows,
  signing, release files, toolchain pins and audit exceptions go to the owner.
  Any error means `owner-review`.
- **`review-gate`** turns that answer and the pull request's API data into pass
  or blocked. It is a prototype and advisory; it runs only on this repository.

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

List your required checks, one per line, in `.github/required-contexts.txt`.
Then:

```sh
printf 'schema = "sieve.config.v1"\n\n[class.all]\nhand = [".github/"]\n' > sieve.toml
git add sieve.toml .github/required-contexts.txt
./sieve check-workflows --config sieve.toml
./sieve review --base origin/main --format text
```

`check-workflows` needs a `sieve.toml` with at least one class. If no job uses
sieve's outputs, the class above is enough.

## Status

| part | state |
|---|---|
| `check-workflows` | works; gale runs it on its pull requests |
| `review`, `review-gate` | prototype, advisory, this repository only |
| `classify`, `graph`, `check-graph`, `equivalence`, `observe`, `unread` | kept, security fixes only; `classify` says run for every job ([reference](docs/reference.md#this-version-never-says-skip)) |
| Windows | not supported |

## Where to find more

- [Reference](docs/reference.md): every command, the config, the rules.
- [Plan](docs/plan.md) and `artifacts/`: requirements, safety analysis and
  design decisions, validated by [rivet](https://github.com/pulseengine/rivet).

## Contributing

Issues and pull requests are welcome. Licence: Apache-2.0.
