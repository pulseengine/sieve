# Replay: gale, last 50 merged pull requests (2026-12-04)

What sieve would have selected on gale's 50 most recently merged pull
requests (#515 to #578), using gale's own `sieve.toml`.

## Result

| verdict | pull requests |
|---|---|
| ran everything (`run_all`) | 43 |
| selected some classes | 4 (`code` 1, `code,cross_arch` 2, `code,v_closure` 1) |
| selected no class | 3 |

7 of 50 could have skipped at least one of gale's three classes (`code`,
`cross_arch`, `v_closure`). The 43 that ran everything break down as:

- 20 touched `.github/`: 8 run-all paths, 12 workflow edits that leaf-workflow
  scoping refused (an `if:` that is not the classifier form, a change outside
  `jobs:`, a step gated on another context);
- 9 touched `tools/` or `bzl/`, which gale's config lists in `[run_all]`;
- 3 changed a nested `drivers/*/Cargo.lock`, which gale's config runs
  everything on by choice;
- 2 changed a built-in run-all file (`MODULE.bazel`, `.bazelrc`);
- 9 touched a path no class claims (`docs/` 3, `README.md` 2, `drivers/`,
  `targets/`, `benches/`, `binaries.toml` 1 each).

Read this as the too-wide signal from the drift recipe in
[reference.md](reference.md#drift-under-churn-req-037): on this window most of
gale's merged work was CI and tooling, where sieve fails open by design. It is
not a false-skip measurement; plant's planted controls and `sieve observe`
cover that.

## How it was produced

- sieve v0.4.6, the signed release binary (`aarch64-apple-darwin`), checked
  with `cosign verify-blob` against `SHA256SUMS.txt`.
- gale at `538b06114da9` (2026-12-04), `sieve.toml` sha256 `30c039d50473…`.
  Every pull request is classified against today's config and tree, not the
  config as it stood when the pull request merged.
- The recipe in [reference.md](reference.md#drift-under-churn-req-037), step 3:

```sh
gh pr list -R pulseengine/gale --state merged --limit 50 \
  --json number,baseRefOid,mergeCommit \
  -q '.[]|"\(.number) \(.baseRefOid) \(.mergeCommit.oid)"' |
while read -r n base head; do
  sieve classify --config sieve.toml --event pull_request \
    --base "$base" --head "$head" --format json --explain > "pr-$n.json"
done
```

All 50 classify calls exited 0.

## Per pull request

The reason is cut at 110 characters.

| PR | base | merge | selected | reason |
|---|---|---|---|---|
| [#578](https://github.com/pulseengine/gale/pull/578) | `ecbb9df889a2` | `538b06114da9` | all | run-all path: .github/workflows/gustos-publish.yml is CI and not a scoped leaf-workflow edit: .github/workflow |
| [#575](https://github.com/pulseengine/gale/pull/575) | `8b1f923d2423` | `64af8eeb9296` | code,v_closure |  |
| [#570](https://github.com/pulseengine/gale/pull/570) | `445fcfdf7be7` | `8b1f923d2423` | all | run-all path: drivers/emit-wcet.sh is claimed by no class |
| [#569](https://github.com/pulseengine/gale/pull/569) | `0388921aecd8` | `445fcfdf7be7` | all | run-all path: docs/architecture/three-modes-two-axes.md is claimed by no class |
| [#567](https://github.com/pulseengine/gale/pull/567) | `64af8eeb9296` | `ecbb9df889a2` | all | run-all path: .github/workflows/pages.yml is CI and not a scoped leaf-workflow edit: .github/workflows/pages.y |
| [#565](https://github.com/pulseengine/gale/pull/565) | `bb0480f1ad57` | `0388921aecd8` | all | run-all path: .github/actions/setup-sieve/action.yml is CI, toolchain, build-system or sieve config |
| [#564](https://github.com/pulseengine/gale/pull/564) | `4a5c9055f4ad` | `bb0480f1ad57` | code |  |
| [#562](https://github.com/pulseengine/gale/pull/562) | `f956b82a8b42` | `4a5c9055f4ad` | all | run-all path: benches/engine_control/silicon/boards/nucleo_g474re/NOTES-llvm-lto-crash.md is claimed by no cla |
| [#561](https://github.com/pulseengine/gale/pull/561) | `1e28b4d7110d` | `f956b82a8b42` | all | run-all path: tools/gust-target-gen/README.md is CI, toolchain, build-system or sieve config |
| [#560](https://github.com/pulseengine/gale/pull/560) | `6d5e5ca929f0` | `1e28b4d7110d` | all | run-all path: .github/required-contexts.txt is CI, toolchain, build-system or sieve config |
| [#559](https://github.com/pulseengine/gale/pull/559) | `7cc0f0d72e5f` | `28fe0d46b954` | all | run-all path: MODULE.bazel is CI, toolchain, build-system or sieve config |
| [#558](https://github.com/pulseengine/gale/pull/558) | `83ab8b201d8c` | `7cc0f0d72e5f` | all | run-all path: bzl/defs.bzl is CI, toolchain, build-system or sieve config |
| [#557](https://github.com/pulseengine/gale/pull/557) | `83eb04a69356` | `d46bda973aa3` | all | run-all path: tools/xtask/src/gates/gust_target_gen_wasm.rs is CI, toolchain, build-system or sieve config |
| [#556](https://github.com/pulseengine/gale/pull/556) | `ae6ac262bab2` | `83eb04a69356` | all | run-all path: tools/xtask/src/gates/mod.rs is CI, toolchain, build-system or sieve config |
| [#555](https://github.com/pulseengine/gale/pull/555) | `89acbe5ffd04` | `ae6ac262bab2` | all | run-all path: docs/ci/sieve-observe.md is claimed by no class |
| [#554](https://github.com/pulseengine/gale/pull/554) | `67042baf8f9c` | `89acbe5ffd04` | all | run-all path: tools/xtask/src/cargo_locked.rs is CI, toolchain, build-system or sieve config |
| [#553](https://github.com/pulseengine/gale/pull/553) | `98be21474af1` | `67042baf8f9c` | all | run-all path: README.md is claimed by no class |
| [#552](https://github.com/pulseengine/gale/pull/552) | `28fe0d46b954` | `6d5e5ca929f0` | (none) |  |
| [#551](https://github.com/pulseengine/gale/pull/551) | `d46bda973aa3` | `83ab8b201d8c` | all | run-all path: .github/required-contexts.txt is CI, toolchain, build-system or sieve config |
| [#550](https://github.com/pulseengine/gale/pull/550) | `bcb822628d8a` | `98be21474af1` | (none) |  |
| [#549](https://github.com/pulseengine/gale/pull/549) | `385f243b70aa` | `bcb822628d8a` | all | run-all path: README.md is claimed by no class |
| [#548](https://github.com/pulseengine/gale/pull/548) | `7e0e6963b4b9` | `385f243b70aa` | all | run-all path: .github/actions/setup-sieve/action.yml is CI, toolchain, build-system or sieve config |
| [#547](https://github.com/pulseengine/gale/pull/547) | `f0ac6e3e937e` | `39f73d695d50` | all | run-all path: .github/workflows/gustos-publish.yml is CI and not a scoped leaf-workflow edit: .github/workflow |
| [#546](https://github.com/pulseengine/gale/pull/546) | `39f73d695d50` | `75feba10079b` | all | run-all path: .github/required-contexts.txt is CI, toolchain, build-system or sieve config |
| [#545](https://github.com/pulseengine/gale/pull/545) | `75feba10079b` | `81376ebda025` | all | run-all path: tools/xtask/src/gates/kani_coverage.rs is CI, toolchain, build-system or sieve config |
| [#543](https://github.com/pulseengine/gale/pull/543) | `351100d5545a` | `f0ac6e3e937e` | all | run-all path: .github/actions/setup-sieve/action.yml is CI, toolchain, build-system or sieve config |
| [#542](https://github.com/pulseengine/gale/pull/542) | `a0e9d47c8c35` | `351100d5545a` | all | run-all path: .github/workflows/formal-verification.yml is CI and not a scoped leaf-workflow edit: .github/wor |
| [#541](https://github.com/pulseengine/gale/pull/541) | `340b14f88067` | `a0e9d47c8c35` | all | run-all path: .github/workflows/bazel-tests.yml is CI and not a scoped leaf-workflow edit: .github/workflows/b |
| [#540](https://github.com/pulseengine/gale/pull/540) | `7cb012018c5e` | `340b14f88067` | all | run-all path: .github/actions/setup-renode/action.yml is CI, toolchain, build-system or sieve config |
| [#539](https://github.com/pulseengine/gale/pull/539) | `3c12b6165539` | `7cb012018c5e` | all | run-all path: .github/required-contexts.txt is CI, toolchain, build-system or sieve config |
| [#538](https://github.com/pulseengine/gale/pull/538) | `8a38c0aa3dbd` | `3c12b6165539` | all | run-all path: .bazelrc is CI, toolchain, build-system or sieve config |
| [#537](https://github.com/pulseengine/gale/pull/537) | `dc88901d837c` | `8a38c0aa3dbd` | (none) |  |
| [#536](https://github.com/pulseengine/gale/pull/536) | `81376ebda025` | `7e0e6963b4b9` | all | run-all path: .github/workflows/coverage.yml is CI and not a scoped leaf-workflow edit: .github/workflows/cove |
| [#535](https://github.com/pulseengine/gale/pull/535) | `a9825c7472b9` | `dc88901d837c` | all | run-all path: drivers/gustos-hostrun/Cargo.lock is CI, toolchain, build-system or sieve config |
| [#533](https://github.com/pulseengine/gale/pull/533) | `8c9f644005f7` | `a9825c7472b9` | all | run-all path: .github/workflows/bazel-tests.yml is CI and not a scoped leaf-workflow edit: .github/workflows/b |
| [#532](https://github.com/pulseengine/gale/pull/532) | `6e084aec77a7` | `8c9f644005f7` | all | run-all path: .github/workflows/drv-cross-arch.yml is CI and not a scoped leaf-workflow edit: .github/workflow |
| [#531](https://github.com/pulseengine/gale/pull/531) | `3cd6be9b30a2` | `3bc99265d8ba` | all | run-all path: docs/releases/v0.11.0-plan.md is claimed by no class |
| [#529](https://github.com/pulseengine/gale/pull/529) | `3bc99265d8ba` | `6e084aec77a7` | all | run-all path: binaries.toml is claimed by no class |
| [#528](https://github.com/pulseengine/gale/pull/528) | `e85b76209d26` | `3cd6be9b30a2` | all | run-all path: .github/workflows/drv-cross-arch.yml is CI and not a scoped leaf-workflow edit: .github/workflow |
| [#526](https://github.com/pulseengine/gale/pull/526) | `b3d0d50eb0e2` | `bfa119cfe1d4` | all | run-all path: tools/verus-strip/Cargo.lock is CI, toolchain, build-system or sieve config |
| [#525](https://github.com/pulseengine/gale/pull/525) | `fcfbb792d5ee` | `e85b76209d26` | all | run-all path: tools/xtask/armv6m-isa.ledger is CI, toolchain, build-system or sieve config |
| [#524](https://github.com/pulseengine/gale/pull/524) | `bfa119cfe1d4` | `fcfbb792d5ee` | all | run-all path: targets/reference/SHA256SUMS is claimed by no class |
| [#523](https://github.com/pulseengine/gale/pull/523) | `4f1632894720` | `b3d0d50eb0e2` | all | run-all path: tools/xtask/src/main.rs is CI, toolchain, build-system or sieve config |
| [#522](https://github.com/pulseengine/gale/pull/522) | `35f65b8a51b2` | `4f1632894720` | all | run-all path: .github/workflows/coverage.yml is CI and not a scoped leaf-workflow edit: .github/workflows/cove |
| [#521](https://github.com/pulseengine/gale/pull/521) | `f0411664d5b0` | `35f65b8a51b2` | all | run-all path: .github/workflows/pages.yml is CI and not a scoped leaf-workflow edit: .github/workflows/pages.y |
| [#520](https://github.com/pulseengine/gale/pull/520) | `b24c1d9d047e` | `c2ccc2796a3e` | code,cross_arch |  |
| [#519](https://github.com/pulseengine/gale/pull/519) | `c2ccc2796a3e` | `f0411664d5b0` | code,cross_arch |  |
| [#518](https://github.com/pulseengine/gale/pull/518) | `fb222ea8373e` | `b24c1d9d047e` | all | run-all path: .github/workflows/coverage.yml is CI and not a scoped leaf-workflow edit: .github/workflows/cove |
| [#517](https://github.com/pulseengine/gale/pull/517) | `168dba4ad604` | `fb222ea8373e` | all | run-all path: drivers/sen66-thin/Cargo.lock is CI, toolchain, build-system or sieve config |
| [#515](https://github.com/pulseengine/gale/pull/515) | `24ffcc1dd249` | `168dba4ad604` | all | run-all path: drivers/i2c-v2-thin/Cargo.lock is CI, toolchain, build-system or sieve config |
