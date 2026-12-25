# sieve reference

The full behaviour of every command, moved here from the README front page.
Requirement and decision IDs (REQ-, DD-) point into `artifacts/` (rivet).

## Use

```sh
sieve classify --config sieve.toml --event pull_request --base "$BASE_SHA" --format github-output
sieve classify --config sieve.toml --paths-file changed.txt          # no git call
sieve graph --config sieve.toml                                      # sieve.graph.v1
sieve check-graph --config sieve.toml                                # controls on the real tree
sieve classify --config sieve.toml --paths src/x.rs --explain        # why each class was selected
sieve classify ... --format github-output --record "$RUNNER_TEMP/verdict.json"  # outputs + JSON verdict, one call
sieve --version                                                      # names the JSON schemas
```

The classify JSON carries `unresolved`: per class, each input sieve knows it
cannot see, as `{code, input}` (`include-unresolved`, `generate-path-not-literal`,
`symlink-outside`, `bazel-snapshot-stale`, ...); such a class always runs. With
`--explain` it also carries `explain`: per selected class, the changed path, the
claim that covers it and the edge it came from (`cargo`, `include`, `literal`,
`build-rs`, `wit`, `bazel`, `zephyr`, `symlink`, `c-include`, `hand`). git is read in-process
(gix): classify starts no `git` or other process.

Each release also ships `sieve-<tag>-wasm32-wasip2.wasm`, the WASI p2
component. It is the same build CI runs the corpus through under wasmtime,
byte for byte against the native binary. It covers paths mode only, because
git mode fails open under WASI. Its digest is in the signed `SHA256SUMS.txt`;
the component itself is unsigned until sigil#396. It is for tests as well, because
a path list must not decide whether a job runs (see "What sieve reads"). Run it with the tree
preopened and exit codes kept:
`wasmtime run -S cli-exit-with-code=y --dir .::. sieve-<tag>-wasm32-wasip2.wasm classify --config sieve.toml --paths <p>...`.

Wire a heavy job only through this `if:` form, so that a crashed, cancelled
or silent classifier still runs the job:

```yaml
if: ${{ !cancelled() && (needs.classify.result != 'success' || needs.classify.outputs.proofs != 'false') }}
```

Never put a workflow-level `paths:` filter on a workflow that hosts a required
check, on any trigger (`check-workflows` gate (a) refuses `push: paths:` too).

To keep the verdict for `sieve observe`, add `--record "$RUNNER_TEMP/verdict.json"`
to the one classify step and upload that file. A second classify step fails
gate (b). The record is written before the outputs; if it cannot be written,
no output is written and classify exits 2, so with the form above every gated job runs.

## This version never says skip

`run_all` and every class are `true` in all outputs, whatever changed (REQ-051,
DD-014). No setting changes that. Check each job condition: it must also run the
job when a sieve output is empty and when the classify job failed. The form in
"Use" does both. A condition with `== 'true'` skips the job if the output is
missing, and that can happen although sieve exits 0:

- the class the job asks for is not in the config sieve reads;
- `--format github-output` is missing;
- up to v0.6.0: an earlier command in the same step wrote to `$GITHUB_OUTPUT`
  without a line end, or the path in `$GITHUB_OUTPUT` is not UTF-8.

`sieve check-workflows` refuses another form, and an output that is not the
job's own, but only for the required checks in `.github/required-contexts.txt`.
After v0.6.0 it also names every other job that reads an output of sieve, and
warns if that job's condition has another form. A warning doesn't change the exit
code.

The reason is that sieve could skip a job although the change affected it, and the
last review before v0.6.0 still found such a case: cargo reads the manifests of
all members of a workspace, and sieve did not count them.

The JSON has a `report` object with `run_all`, `reason` and `classes`: what sieve
would have selected. Read it if you like, but never decide with it whether a job
runs. The sections below describe how `report` is calculated; where they
say that a class is skipped, read "left out of the report". `sieve equivalence`
compares your old detector with the report. `sieve observe` finds nothing to count,
because nothing is skipped.

## What runs everything

- any event other than `pull_request`; no base sha; a failed or empty diff;
- a changed file of one of these names, in any upper and lower case:
  - `.github/**`, `.gitmodules`, `.bazelignore`, `varve.toml`, `varve-realms.toml`
    and the sieve config, at the top of the repository;
  - at any level: `.cargo/**`, `rust-toolchain*`, `BUILD`, `BUILD.bazel`, `*.bzl`,
    `MODULE.bazel*`, `WORKSPACE*`, `.bazelrc`, `.bazelversion`, `flake.nix`,
    `flake.lock`, `lean-toolchain` and `Cargo.lock` (a nested one only under some
    conditions, see "Nested workspace lockfiles").

  These are built in and can't be removed. `[run_all]` adds to them: `files` are
  whole paths, `prefixes` and `suffixes` the start and end of a path, `basenames`
  whole file names. Patterns with `*` are an error, here, in `[inert]`, in `hand` and
  in `not_read`;
- a path no class claims, unless it is on the `[inert]` list or on the
  `not_read` list of every class. A `.md` or `LICENSE*` file on every `not_read`
  list still runs everything when a non-markdown file names it. That does not
  hold for a file on `[inert]`, and files on `[docs] namer_exclude` are not
  searched for the name;
- a file that is on `[inert]` and claimed by a class;
- two commits sieve cannot read completely: see "What sieve reads" below;
- any internal failure: the reason starts with `internal:` and a GitHub
  `::warning::` is printed.

## When a class is skipped

A job is skipped only if ALL of this holds; everything else runs
(REQ-047, REQ-048, DD-012):

1. The event is a pull request (or a merge queue entry where that is switched
   on), and sieve could read the config and a diff that isn't empty.
2. The build graph of every class was derived within its limits, and this class
   has no input sieve can't resolve.
3. No changed file is one that runs everything (CI, toolchain, lockfiles,
   sieve's own config and so on; the list is above).
4. Every changed file is on the inert list or on this class's own `not_read`
   list.
5. This class's build graph claims none of the changed files.
6. Every changed file that isn't inert still exists after the change, in the
   same spelling, with a plain ASCII name. (Not needed for a class without a
   build graph.)

### What sieve reads

With `--base` sieve reads two commits and nothing else (REQ-050): the base and the
head (`--head`, default `HEAD`). The changed files are the differences between
their two trees. The config and all files the graph reads are the head's objects,
which sieve writes into a new folder of its own and removes afterwards. The
working folder, the index, line-end settings, filters, `.gitattributes`,
replacement objects and git's environment variables take no part.

On a pull request pass `github.event.pull_request.base.sha` as `--base` and leave
`--head` out: `actions/checkout` checks out the merge commit, and that is the head
sieve then judges. Both commits have to be in the clone: `fetch-depth: 2` is
enough for that, and `fetch-depth: 0` always is.

Everything runs when
- an object of one of the two commits is missing or damaged;
- the head's config is missing, invalid or not a plain file. `--config` names it by
  its path in the commit. The config on disk must be readable too; it names the
  classes only where the head's cannot be read;
- two names in the head differ only in upper and lower case;
- the head's files are larger than 1 GiB together, or the folder can't be written.

**A link or a submodule anywhere in the head** makes every class with a build graph
run, because sieve does not look behind it. A class with only `hand` entries runs
when one of them touches it. Whether submodules are fetched makes no difference.

**A `.gitattributes` in the head that sets a filter** (Git LFS, encryption) makes every
class with a build graph run: the commit then holds something else than the job
reads. sieve does not see a filter that only the runner's git settings define.

**Path lists are for tests.** `--paths`, `--paths-file` and `GATE_PROBE_FILES` (and
with them the WASI component) read the files on disk. sieve cannot tell whether
the list and the disk belong together, so never decide with them whether a job
runs. `check-workflows` refuses a classify step that uses one of them, or
`--head`. `GATE_PROBE_FILES` together with `--base` is an error. sieve only checks
against the index that no tracked file is missing and which files still exist.

Every output says what was looked at: `compared` is `commits`, `paths`, or `nothing`
when everything runs without a look (another event, no base). It is not a proof
that a skip is right: that rests on the six conditions and on `not_read`.

What sieve does not read from the commits, and what a job can still see: the
runner's own tools, environment and caches, and what an earlier step wrote.

A renamed file counts as one deleted and one added. A class without a build graph
has only `hand` entries. A job that reads several classes is skipped only when
all of them are.

That another class claims a file does not count. The graph can miss an input,
and it misses it silently, so it can only add runs. What remains to trust is
condition 4: a list written by hand. A wrong entry that the graph does not
notice skips a job wrongly.

```toml
[class.b]
cargo = ["b/Cargo.toml"]
not_read = ["a/", "docs/", "README.md"]
```

A class without `not_read` is skipped for inert files only.

### Before a class gets a `not_read` list

sieve can't check these three rules yet. They are duties of the repository:

1. **An entry needs its proof:** the job has passed in the copy that
   `sieve unread --copy` makes. Keep the commit, the date, the job and the result
   next to the entry. When the job's definition or its command changes, the
   proof no longer counts: take the entry out until the job has passed in a new
   copy. Without the entry the job runs.
2. **Everything runs once a night on main, without sieve.** A job that is red
   there and was skipped on the pull request is a wrong skip. Count it, report
   it, and turn skipping off in that repository until it is explained.
3. **The merge queue runs everything:** see "Merge queues" below.

Two commands help:

- `sieve check-graph` fails when an entry covers a file the graph shows the class
  reads, and when an entry matches no tracked file.
- Run the job without the files, for example every night on main:

  ```sh
  sieve unread --config sieve.toml --class b --copy ../without-b
  cd ../without-b   # then run the job as usual, with a build folder of its own
  ```

  `--class` is given once per classifier output the job's `if:` reads. Without
  `--copy` the command lists the files. With it, sieve writes the other files of
  HEAD into a new folder; it never removes a file and never changes your
  repository. It reads the git objects itself and starts no program, so no
  hook or filter runs. It refuses when tracked files differ from HEAD (also when
  a filter such as Git LFS or a line-end setting makes them differ), when the
  folder exists and when it lies inside any repository. Submodules are empty and
  the copy has no `.git`; if the job calls git, commit the copy first
  (`git init && git add -Af && git commit -m copy`; without `-f` git leaves out
  tracked files that `.gitignore` names).

  Don't share `CARGO_TARGET_DIR` or a build cache with the full checkout: cargo
  can then run the test programs it built there, and the result says nothing
  about the copy. sieve prints a warning when the environment or a cargo config
  file puts cargo's build folder for the copy outside it. It doesn't see a
  setting made later or a cache that a later step restores.

  sieve refuses the copy (exit 3) when a file left out can still be opened
  there: under another spelling of its name on a disk that ignores case, or
  through a link to the full tree, a place in it or a folder above it. A link
  to another worktree or another clone of the repository isn't recognized. A link to any other place outside the
  copy gives a warning.

  A job that fails now needs a file it says it doesn't read. A job that ignores a
  missing file stays green.

## Known limits

Read these before you rely on a skip or on a green check.

The build graph misses an input written in one of these forms. That leaves a class
out of the report wrongly only if `not_read` or `[inert]` also covers the file:
- the `Cargo.toml` of another member of the same workspace, or of a folder above
  the package. cargo reads them all: a version requirement or an edition there can
  break a package that did not change. The copy made by `sieve unread --copy` does
  not show it either;
- what a job reads besides files: the commit message, the author, tags, history;
- a job that walks the whole tree, such as a spelling or format check;
- a `bindgen!` or `migrate!` macro that names no folder and reads a default one;
- the forms listed under "The graph does not see everything" below;
- a macro that reads a path from any place but the package folder, its `src/`
  or the file itself;
- a build script that reads from a folder it finds with `.parent()`, or prints
  `rerun-if-changed` with a path that is not one literal;
- Cargo: a workspace member under a pattern with `[...]` or in a hidden folder, a
  dependency taken from the root of a workspace that excludes the package;
- Rust: `#[path]` in a module written inside a file under `tests/`, `examples/` or
  `src/bin/`; a source folder that is a link, when a path in it goes up with `..`;
- names built at run time: a format string with a width (`{:02}`), with a hole in
  place of a folder or for a hidden file, and a pattern given to a glob library;
- Zephyr: a `module.yml` without `cmake:` or with a comment on that line,
  `board_root` or `dts_root` set to `.`, a source name with a blank;
- Bazel: `local_path_override`, and a rule after a string that contains `load (`;
- C: `#include` continued on the next line or written with `<../..>`;
- a build folder named `target` with cargo's tag, in a tree without `.git`;
- a file whose name in the source text uses another Unicode spelling, when the
  changed file itself has a plain ASCII name (`ſ.txt` for `s.txt`).

`sieve check-graph`:
- it refuses a workspace that has no members;
- rustc's own `.d` file of a nested package names paths sieve can't place; give
  it cargo's file (`target/debug/lib<name>.d`).

`sieve unread --copy`:
- it does not recognize a link to another worktree or clone, or one whose target
  is made later;
- it warns about a build folder set in the home folder even if the repository's
  own config overrides it;
- a signal in the middle leaves an incomplete copy without a message;
- a repository with SHA-256 object names is refused, with a message that does
  not name the reason.

`sieve equivalence`:
- an old detector that prints an output only when it is `true` needs a wrapper
  that prints `false` as well;
- what a detector writes after it has ended is not read. One that leaves a
  background program with its output open costs the full time limit per commit;
- a detector that leaves its own process group can outlive the time limit;
- the old commits are judged with today's checkout. A file that is gone since then
  counts as deleted, so a narrowing for it does not show.

`sieve observe`:
- with every attempt of a run in the file (`filter=all`), a failed first attempt
  counts as a miss and the job counts twice; use the latest attempts;
- a job on the map that does not run on main makes every run exit 3.

`sieve review` decides from file names and text. It does not see a script without
`#!` under an unknown ending, a word split over two lines, a byte order mark in
front of `#!`, or what a submodule bump brings in.

A folder named `target` that cargo did not tag is read as source; a file in it
that sieve can't resolve makes the class always run.

## What check-workflows cannot see

`check-workflows` refuses a gated job whose cargo command builds a package its
classes leave out, and a cargo command it cannot read. It is a check for
mistakes, not a proof. It does not see:

- what a script, `make`, `bazel`, a Python step or a third-party action runs,
  or a local JavaScript or Docker action (that one is refused);
- a script that ends early by itself, or `cmd || true` in a required job;
- a command built in a way sieve does not read: `^` line ends in `cmd`, a list in a
  Python step, a program or folder taken from a YAML anchor, `default-members`;
- a required job or never-skip job that has no steps or only prints something, or
  a matrix or strategy that is one expression;
- a step of the classifier job that replaces the `sieve` program or the config;
- a job outside the required checks that gets an output of sieve through another
  job or a called workflow, not through `needs.<classify job>`;
- a step of the classify job itself whose `if:` reads `steps.<id>.outputs`, when
  that job is not a required check.

It prints `may not run` for a step whose `if:` depends on the event or the
matrix, and `never runs` for a constant false one. Read those lines. The test
that does not depend on reading workflows is the job run in the copy that
`sieve unread --copy` makes.

A script over 64 KiB or with more than 200 commands to check, a workflow file
over 1 MiB, a job of more than 1000 steps, a matrix of more than 256
rows and more than 1000 required contexts are refused.

## Merge queues

By default every merge queue run runs everything. Keep it that way unless the
repository's owners have decided otherwise for this repository.

With `[merge_group] classify = true`, sieve compares a queue entry with `merge_group.base_sha`, the entry
before it, so it sees only its own pull request. That is right only while
every entry must pass: keep "Only merge non-failing pull requests" on (grouping
strategy `ALLGREEN`). With `HEADGREEN` GitHub merges a whole group when its last
entry is green, and that entry may have skipped the job that failed for an
earlier one.

## Limits on what is read

sieve ends cargo after 120 seconds and the old change detector after 300, each
with its process group. A program one of them moved to a group of its own runs
on, and so does the detector when sieve itself is ended by a signal.

A YAML file nested more than 500 levels deep, aliases included, counts as
unreadable. For a workflow file that selects everything; for `sieve.yaml` it is
a config error, exit 2.

The config, the required-contexts file and the workflow files are never read
through a link: a linked config is a config error, exit 2. Any other file is
read through a link only when its target is a regular file inside the
repository and not in `.git`.

With `--paths`, `--paths-file` or `GATE_PROBE_FILES` sieve reads no commit.
When the tree is a git repository it still lists files from the index (read
in-process), so untracked residue (agent worktrees, build logs, bytecode) is
not read. Only when there is no `.git` does it walk the tree, and then the docs
rule also reads untracked files; that can only select more, never less.

A path with a control character, `..`, `.` or an empty component is malformed
and selects everything. In log lines sieve prints every character outside
printable ASCII, and `#` and `%`, as `?`, so a path cannot forge a workflow
command. The JSON carries the exact path, with `##[` written as `#\u0023[`,
which a JSON parser reads as the same text. The `--record` file uses the
same escape, so a parser reads the exact values but a plain text search does not
find `##[` in it. Do not print the file into a CI log.

Symlinks at or inside a claimed path are followed: a target inside the
repository is claimed too, a target outside makes the class always run.

A class with an input sieve cannot resolve (an `include!` built from an
unknown env var or renamed with `use ... as`, a non-literal `generate!` path,
a Bazel glob, a stale Bazel snapshot) always runs.

What a class's inputs are derived from:

- Cargo: path dependencies, workspace members, the workspace root's `[patch]`
  and `[replace]`, and `[patch]` and `paths` of every `.cargo/config.toml` at
  or above the package and of the files these include.
- Build scripts: string literals that name a path. One that watches the
  repository's top folder (`rerun-if-changed=..`) makes the class always run.
- Rust: modules, `#[path]`, `include!`, `include_str!`, `include_bytes!`,
  `include_dir!`, `generate!`, string literals that name an existing file, and
  the existing files a format string such as `../data/{n}.txt` can name.
- C, C++ and assembler: `#include "x.h"` relative to the including file.
- Bazel: every string of a BUILD file that names a file or a target of the
  repository, except `visibility` and `load`. A snapshot holds plain paths from
  the repository's top folder; a label or anything else in it is an error, and
  everything runs. One whose `fingerprint_files` names no file is stale.
- CMake under a Zephyr module: every word that names an existing path relative
  to its file, also behind `${CMAKE_CURRENT_SOURCE_DIR}`.

A name counts in any case, because macOS and Windows open `docs/x` as `Docs/x`.
A folder named `target` counts like any other unless cargo made it and git
tracks nothing in it.

The graph does not see everything. Examples: a literal that names only the
repository's top folder (`".."` in a test that then searches it), a build
script that puts such a path together (`.parent()`, `.join("..")`), a header found through an include path
(`-I`), a path put together at run time in another way, a Kconfig `source`, a
CMake path behind any other variable (`cmake_root_vars` names those that stand
for the module root), a Cargo
target without `path` when automatic targets are off, a module a macro
declares, a Cargo source replaced in `.cargo/config.toml`, files a runner or
linker argument names, `.incbin` in a `.S` file, `#embed`, a CMake `file(GLOB)`
with a name in front of the `*`, and a macro in a `.bzl` file. Never put such a
file on `not_read`. Modules nested more than 64 deep, or more than 1000
`#[path]` in one file or 1000 format strings with a path in one class, make the
class always run.

A graph that takes longer than 120 seconds is not used, and everything runs. A
file over 128 MiB counts as unreadable. When the names of all tracked files and
folders together exceed 64 MiB, every class with a graph always runs.

### Nested workspace lockfiles (REQ-027)

A `Cargo.lock` beside a manifest that declares its own `[workspace]` pins that
workspace's builds. sieve finds the workspace the way Cargo does: a root whose
`exclude` covers a package is skipped. The root walk of every class whose
package builds in that workspace claims the lockfile. A crate reached only as a
path dependency doesn't, because it builds with its dependant's lock. A change
to the lockfile selects those classes and every class with a claim inside the
workspace directory. It still selects everything when:
- no class's root walk reaches it;
- a member manifest under it is claimed by no class, or the member list
  reaches outside the directory;
- `[run_all]` lists it, or lists the basename `Cargo.lock`;
- a tracked Bazel or Nix file (`BUILD`, `MODULE.bazel*`, `WORKSPACE*`,
  `*.bazel`, `*.bzl`, `*.star`, `*.nix`) may name it, by any of:
  - its path;
  - a label from any package above it;
  - `Cargo.lock` together with its directory;
  - `.lock` in a BUILD or Nix file at or above it;
  - a relative path in a Nix file that resolves to it.

  A crate_universe lockfile feeds Bazel targets that sieve does not trace back
  to it (DD-009).

The repository-root `Cargo.lock` always selects everything.

### Workflow edits

Every change under `.github/` runs everything. Earlier versions could narrow this
with `[workflows] scope_leaf_edits`; v0.6.0 removed it (DD-013). `true` and
`false` are still accepted and do nothing; any other value is an error.

## sieve.toml and sieve.yaml

The config is `sieve.toml` or `sieve.yaml` (YAML 1.2), with the same keys.
When `--config` names `sieve.toml` and `sieve.yaml` sits next to it, sieve
reads `sieve.yaml` and prints a note naming the ignored file. The release
after the one that adds `sieve.yaml` drops `sieve.toml`. A change to either
file selects every class.

```toml
schema = "sieve.config.v1"

[merge_group]
classify = true                  # opt-in: classify a merge queue run from its base

[run_all]
prefixes = ["tools/"]            # added to the built-in list

[inert]                          # HAND-MAINTAINED: read by no heavy job
files = ["rivet.yaml"]
prefixes = ["artifacts/"]

[class.proofs]
cargo = ["Cargo.toml"]           # roots: path deps, targets, #[path], include!, ... followed
cargo_glob = ["proofs/*-thin/Cargo.toml"]
zephyr = ["zephyr/module.yml"]
bazel_build = ["proofs/BUILD.bazel"]   # literal lists only; a glob is refused
hand = ["proofs/"]               # HAND-MAINTAINED; `sieve graph` labels these "hand"
not_read = ["drivers/", "docs/"] # HAND-MAINTAINED: only these (and [inert]) skip the class
true_inputs = ["proofs/sem.v"]   # check-graph: each must select this class via the graph
```

## Switching a repository over

Before a repository's workflows read sieve instead of their current change
detector, compare the two on the repository's own history:

```sh
sieve equivalence --config sieve.toml --old python3 --old-arg tools/ci/classify-changes.py \
  --ref origin/main --commits 400 [--map old_output=class]...
```

For each of the last 400 first-parent commits it runs the old detector with
`GATE_PROBE_FILES` set to that commit's diff, classifies the same paths with
sieve, and compares class by class. Exit 0 means no commit selects less under
sieve and every commit with changed files was compared; an empty commit is
listed as skipped. Any narrowing exits 1, and so does a commit that could not
be compared: the old detector failed or left out an output that `--map` names,
or sieve could not derive its graph. Exit 3 means that no commit could be
compared, that the old detector never printed `true` or `false` for a class
(give it an output with `--map`), or that a shallow clone holds fewer commits
than asked for. A warning names each class the old detector never selected:
for that one the comparison shows nothing. On gale's history against its Python reference: 400/400
identical.

## Counting observed misses

On main (or every Nth merge-queue run), where every job runs anyway, keep
sieve's verdict for the commit's own diff and compare it with what failed:

```sh
sieve classify --config sieve.toml --event pull_request --base HEAD~1 --head HEAD --format json > verdict.json
# after the other jobs: their conclusions, e.g. from the API's
# /repos/{owner}/{repo}/actions/runs/{run_id}/jobs
sieve observe --config sieve.toml --verdict verdict.json --results jobs.json
```

Each job that failed while sieve selected none of its classes
(`[workflows.job_outputs]`) is an observed miss, and `observe` exits 1. It is
a field oracle beside plant's planted controls.

A results file is refused (exit 3) when it holds another number of jobs than
its `total_count`, the same job twice, or an entry without `name` or
`conclusion`, so fetch every page once. A job of `[workflows.job_outputs]` with
no result is listed in `jobs_without_result`; observe exits 3 when sieve would
have skipped that job, and when none of the jobs it would have skipped has
concluded. Every conclusion counts as a failure except `success` and those that
say nothing (`cancelled`, `skipped`, `neutral`, `stale`, `action_required`,
none yet). A failed job that is not on the map is only counted: sieve never
skips it.

Misses are reported as m of N. N (`compared_skipped_jobs`) counts the jobs
sieve would have skipped that concluded in the full run; a cancelled or
skipped one is listed in `uncompared_skipped_jobs`, never counted.

With `--costs costs.json` it also reports an estimated saving, the median
cost of each skipped job summed. It is an estimate by construction, never a
measurement:

```json
{"schema": "sieve.costs.v1", "merge_queue": false,
 "jobs": {"Zephyr Kernel Tests": 452, "Kani": 38}}
```

A skipped job with no cost entry is listed in `uncosted_skipped_jobs`, not
counted as zero. `merge_queue` decides `skipped_jobs_run_before_merge`.
Without a merge queue, a skipped job first runs after the merge, on push to
main.

## Merge on green or owner review (REQ-039)

`sieve review --base <sha> [--head <sha>]` says whether a change may merge
once its checks pass (`merge-on-green`) or needs the owner's review first
(`owner-review`), with each matching rule and the path or line that matched
(`sieve.review.v1`). Any error gives owner-review.

The rules ship inside sieve, so the fleet has one copy, delivered by the
signed release and the layer pin; `sieve review --print-rules` prints them:

| id | owner review for |
|---|---|
| R0 | the review gate and its rules |
| R1 | `release.yml`, `scripts/release-*`, and any workflow, action, script (`scripts/`, or by its ending: `.sh`, `.bash`, `.zsh`, `.py`, `.pl`, `.rb`, `.ps1`), makefile or justfile (also a file of any name that starts with `#!`, or one that such a name links to) that mentions cosign, attest, sigstore or `id-token: write` (any case, quotes or blanks) before or after the change |
| R2 | `.github/required-contexts.txt`, CODEOWNERS, `.github/rulesets/`, `.github/settings.y(a)ml`, `sieve.toml`, `sieve.yaml`, `sieve.yml` |
| R3 | `varve.toml`, `varve-realms.toml`, `rust-toolchain(.toml)` |
| R6 | every `.github/workflows/`, `.github/actions/` and `action.y(a)ml` edit, until a sandbox signal exists |
| R7 | `deny.toml`, `.deny.toml`, `audit.toml`, `.cargo/audit.toml`, and any added line naming a `RUSTSEC-` id (any case) in a workflow, action, script, makefile, justfile, `#!` or TOML file; a line counts as added when head has more copies of it than the merge-base |

A repository adds rules in `.github/sieve-review.toml`: `all = true` makes
every change owner-review (layer repositories, private configuration), and
`owner_paths = [...]` lists more paths. It cannot remove a fleet rule. The
file is read at merge-base, at head and at the base branch's tip, so
dropping a rule is still reviewed under the old one, a rule the base branch
gained after the pull request branched off applies to it, and editing the
file is itself R0. sieve's own file makes the classifier code (`src/review.rs`,
`src/gitrepo.rs`, `src/repo.rs`, `src/main.rs`) owner-review as well. A
changed path that is not UTF-8 gives owner-review.

The verdict alone enforces nothing. `sieve review-gate` (REQ-040) decides
from the verdict and the pull request's API data whether it may merge:

```sh
sieve review-gate --verdict review.json --pr pr.json --reviews reviews.json \
  --activity activity.json --owner <login> [--rulesets rulesets.json]
```

merge-on-green passes. owner-review passes only when the owner's latest
deciding review (APPROVED, CHANGES_REQUESTED or DISMISSED; a comment does not
decide) is APPROVED on the head commit, the author is not the owner's
account, and no push that produced the head (a push, force push or branch
creation in the repository's activity, on any branch) was the owner's. Approvals
by anyone else, the agents' App included, are never counted. With `--rulesets`, any bypass actor blocks. A verdict for
another commit, or missing data, blocks. Exit 0 pass, 1 blocked, 2 usage,
3 refused.

`.github/workflows/review-gate.yml` runs it on sieve's pull requests:
- **Advisory, not required.** It posts as GitHub Actions, so a pull request
  could add its own workflow with a job of the same name. It becomes
  enforceable once a dedicated App posts the check from a main-only
  environment and the ruleset binds the context to that App, and only after
  no agent host can act as the owner's account.
- **Safe by construction.** Its only trigger is `pull_request_target` on
  `branches: [main]`, so it runs the default branch's definition. It runs on
  a hosted runner, builds sieve from main's tip (`github.sha`), and reads
  the pull request only as git objects and API data. The read-only token
  reaches only the steps that call the API, and a step checks on every run
  that the token cannot write. `tests/workflows.rs` fails on any other trigger, branch,
  permission or step, a head checkout, a cache, a write to the runner's env
  or path files, or `${{ }}` inside a script.
- **After a review.** A review does not start a run; re-run the check
  (`gh run rerun <id>`) to pick up the owner's approval. A re-run replays the
  original run's definition and sieve build.
- **Owner login.** It comes from the repository variable `REVIEW_GATE_OWNER`;
  unset, the gate blocks.

## Drift under churn (REQ-037)

A sieve.toml drifts two ways as the tree changes. Too narrow: a path moves
or a job starts reading a path its class does not claim, and a job can be
skipped. Too wide: every PR fails open to run_all, nothing goes red, and the
saving disappears unseen. Three pieces of adopter wiring catch both; none
needs new sieve logic. They assume `sieve` is on PATH (the varve layer or a
verified release archive).

1. A weekly `check-graph` on the default branch. It fails on any refusal,
   including a claim that no longer matches a tracked file and a manifest
   that is gone, so moving a claimed directory without updating sieve.toml
   turns it red within one run (control:
   `moving_a_claimed_directory_turns_the_scheduled_check_graph_red`).

   ```yaml
   on:
     schedule: [{cron: "17 5 * * 1"}]
     workflow_dispatch:
   permissions: {contents: read}
   jobs:
     drift:
       runs-on: ubuntu-latest
       steps:
         - uses: actions/checkout@v4
         - run: sieve check-graph --config sieve.toml
   ```

   It is not a required check: a schedule has no PR to gate, so a red run is
   read from the Actions tab or a notification, not from a merge block.

2. `sieve observe` on the full runs on main (and in the merge queue, where
   there is one), as in [Counting observed misses](#counting-observed-misses).
   A rising m of N is the too-narrow signal in the field.

3. A weekly replay of the last N merged PRs, which reports how many would
   have skipped anything and why the rest ran everything:

   ```sh
   gh pr list --state merged --limit 50 --json number,baseRefOid,mergeCommit \
     -q '.[]|"\(.number) \(.baseRefOid) \(.mergeCommit.oid)"' |
   while read -r n base head; do
     sieve classify --config sieve.toml --event pull_request \
       --base "$base" --head "$head" --format json --explain > "pr-$n.json"
   done
   jq -s 'map(select(.run_all)) | length' pr-*.json        # PRs that ran everything
   jq -s '[.[] | select(.run_all) | .reason // "none" | split(":")[0]] | group_by(.) | map({reason: .[0], n: length})' pr-*.json
   ```

   The fraction that ran everything is the too-wide signal; a drift towards
   all of them shows up as a number instead of as nothing. The base must be
   in the clone (fetch with enough depth). Otherwise classify fails open, which the
   replay counts as run_all.

## Verification

`tests/corpus/` is the language-neutral classifier corpus from gale
(`reference/l7-ci-classifier` at 4050000f, 74 cases). `cargo test` runs every
case against the built binary and requires the exact expected set in both
directions. Safety analysis, requirements and design decisions are in
`artifacts/` (rivet).


## Workflow gates

`sieve check-workflows --config sieve.toml` checks a consumer's workflows
against `.github/required-contexts.txt` (exit 0 pass, 1 fail, 2 usage,
3 refused). The file lists one context per line. A line starting with `#`
is a comment, such as a header noting that the file mirrors branch
protection. A file with no context left is refused. The gates are:

- (a) every workflow hosting a required context runs on `pull_request`
  (no `paths:`/`paths-ignore:` key, even empty; no branch or `types:`
  restriction) and on `merge_group`;
- (b) a required job is skipped only through the classifier: its `if:` is
  absent, exactly `always()`/`!cancelled()`, or exactly the form above, wired to a real `sieve classify` step
  with no env override, no step-level `if:` on outputs, no unobserved
  `continue-on-error`, no skip inherited through `needs:`. The
  `[workflows.job_outputs]` map (job to classes) is HAND-MAINTAINED;
  a required name built from `${{ matrix.<key> }}` is expanded per matrix
  row (list keys and `include:`), and the map takes the job under its
  base name (`Test` for `Test (${{ matrix.label }})`);
  a job with `if: always()` or `!cancelled()` that needs a non-required
  job passes only if a step reads that need's result (`needs.<x>.result`
  or `toJSON(needs)`);
- (c) the classifier selects everything on push, no base, a bad base and an
  empty diff, and on merge_group unless `[merge_group] classify = true`;
  with the opt-in, the classifier step may set
  `BASE_SHA: ${{ github.event.pull_request.base.sha || github.event.merge_group.base_sha }}`;
- (d) cross-class builds (REQ-026): a gated job whose run step names a Cargo
  package (`cargo build|run|test|... -p X`, `--package X`,
  `--manifest-path P`) must have classes that claim everything that package
  builds (its closure as a Cargo root, dev-dependencies included); an
  unknown package or an expression fails closed;
- never-skip guard jobs: `[workflows] never_skip_jobs` names jobs a guard
  requires on every pull request (hardware runs, the evidence verifier's
  negative control, proof checks, equivalence jobs); each must have no `if:`
  beyond `always()`/`!cancelled()`, no skippable `needs:`, and a trigger gate
  (a) accepts.

