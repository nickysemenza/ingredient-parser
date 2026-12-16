# Contributing

Thanks for helping improve the ingredient parser! This guide covers the
day-to-day workflow. The crate's parsing philosophy (how size words, modifiers,
multiple units, etc. are handled) lives in the **"Design Decisions"** section of
[`crates/ingredient/src/lib.rs`](crates/ingredient/src/lib.rs) — read that first
when deciding what a line *should* parse to.

## Backlog and issue workflow

[GitHub Issues](https://github.com/nickysemenza/ingredient-parser/issues) is the
canonical backlog. The [Ingredient parser Project](https://github.com/users/nickysemenza/projects/3)
tracks **Todo**, **In progress**, and **Done**. Keep durable task context,
constraints, links, and acceptance criteria in the issue body. Small changes
can proceed without creating an issue.

Before implementation, briefly search for existing issues covering the requested
outcome and read plausible matches, for example:

```sh
gh issue list --repo nickysemenza/ingredient-parser --state all --search 'outcome keywords'
gh issue view ISSUE_NUMBER --repo nickysemenza/ingredient-parser
```

Reuse an issue when it covers the same outcome. Keep discovery bounded to the
requested work; finding related issues does not expand scope. When a new issue
is useful, give each independently finishable task its own issue and add it to
the Project. Set it to In progress when implementation starts.

Before opening a PR, compare the actual work and validation with the matched
issues' acceptance criteria. Put `Fixes #123` in the PR body only when the PR
fully satisfies that issue. Use `Related to #123` for partial or supporting work,
and state the remaining acceptance criteria.

The Project's native workflows automatically add new or updated open issues
from this repository (`is:issue is:open`), set added items to Todo, move closed
items to Done, and reset reopened items to Todo. Existing issues can also be
added explicitly:

```sh
gh project item-add 3 --owner nickysemenza --url ISSUE_URL
```

Verify Project membership after adding an issue. Keep issue closure and Project
Done aligned.

## Workspace layout

| Directory | Responsibility |
| --- | --- |
| `crates/ingredient` | Published parser, quantities and yield types |
| `crates/recipe` | Recipe sections, metadata and parsing for any input source |
| `crates/recipe-scraper` | HTML extraction and optional native HTTP fetching |
| `crates/cookbook` | Cookbook extraction and saved runs |
| `apps/cli` | The `food-cli` binary |
| `apps/workbench` | React frontend, shared Rust commands in `core`, browser worker bindings in `wasm` and [desktop app](apps/workbench/src-tauri/README.md) in `src-tauri` |
| `support/ingredient-corpus` | Corpus loader and scoring for tests, CLI and workbench |
| `support/cookbook-fixtures` | Synthetic EPUBs for offline tests |

## Downstream consumers

Cubby pins `ingredient`, `recipe`, `recipe-scraper` and `cookbook` to one Git revision.
Coordinate breaking API changes with a Cubby PR. Only `ingredient` is published
to crates.io. Keep native HTTP fetching out of browser builds.

## Quick commands

```bash
# Fast parallel test run (preferred)
cargo nextest run

# Doctests (nextest doesn't run these)
cargo test -p ingredient --doc

# Lint + format (CI denies warnings; the workspace denies unwrap/expect/panic)
cargo clippy --all-targets
cargo fmt --all -- --check

# Parse a single line while iterating
cargo run -p food-cli --quiet -- ingredient parse "1 cup flour, sifted"

# Benchmarks (need the `bench` feature) and fuzzing (need nightly)
cargo bench -p ingredient --features bench
cd crates/ingredient/fuzz && cargo +nightly fuzz run from_str

# Dependency audit; unmaintained-crate advisories are informational (deny.toml)
cargo deny check -A unmaintained

# Frontend (apps/workbench/): build the WASM package, then serve or build the site
pnpm --dir apps/workbench install --frozen-lockfile
pnpm --dir apps/workbench dev
pnpm --dir apps/workbench build
```

## The accuracy corpus (most important)

[`crates/ingredient/tests/corpus/corpus.jsonl`](crates/ingredient/tests/corpus/corpus.jsonl)
is the north-star quality metric and the home for parse-accuracy cases. It is
JSON-lines; `//` and blank lines are ignored. Each row is an input plus its
expected `name`, `amounts`, `modifier`, and `optional`.

There are two kinds of rows:

- **Committed rows** (no `xfail`): MUST parse exactly as labeled. A mismatch
  fails [`tests/accuracy.rs`](crates/ingredient/tests/accuracy.rs). This is a
  per-row ratchet — no committed row can ever silently regress.
- **Known gaps** (`"xfail": "reason"`): the label is the *desired* parse the
  parser does not yet produce. A mismatch is reported but tolerated. An `xfail`
  row that passes fails the test (`PROMOTE`): remove the marker, or pin the
  field that is actually wrong.

### Adding cases

Append real lines, then run
`cargo test -p ingredient --test accuracy -- --nocapture`. A row the parser
already gets right is best generated with
`cargo run -p food-cli -- ingredient parse "<line>" --emit-corpus-row`; a desired
parse the parser misses gets `"xfail": "<reason>"`. The loader rejects
malformed, duplicate, and hand-rounded (`0.667`) rows.

### Browsing the corpus

To eyeball the whole corpus as a rendered table, run:

```bash
cargo run -p food-cli --quiet -- corpus table
```

It renders `corpus.jsonl` to a temporary HTML page (grouped by section, with
ranges and `xfail` rows highlighted) and opens it in your default browser. Pass
`--out file.html` to write it somewhere, or `--out -` to stream HTML to stdout.

## Snapshot tests

If a change intentionally alters a retained `insta` snapshot, review and accept
it with `cargo insta review`.
