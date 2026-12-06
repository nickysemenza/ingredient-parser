---
name: corpus-harvest
description: Grow ingredient-parser's accuracy corpus (tests/corpus/corpus.jsonl) from real ingredient lines in EPUB cookbooks or recipe websites, finding parser gaps and adding committed or xfail rows. Use when asked to grow or refine the corpus or harvest parser test cases.
---

The loader, `accuracy_corpus`, and `--emit-corpus-row` enforce the row schema,
exact amounts, uniqueness, and regressions; their error messages say what to
do. This skill covers the judgment they cannot.

## Loop

1. Collect lines. Website: `cargo run -p food-cli -- recipe scrape <url> --format json`.
   EPUB: `cargo run -p food-cli -- cookbook extract BOOK.epub --out run.json`
   (credentials: `docs/cookbook.md`). Library breadth: `cookbook library`.
2. Parse them all: `cargo run -p food-cli -- ingredient batch lines.txt --format jsonl`.
   Dedup by line, then write a throwaway filter for the current parser
   (signals below). Do not keep or reuse the filter; the signal drifts.
3. Label each suspicious line with its desired parse. The contract is the
   committed corpus rows, the `lib.rs` Design Decisions doctests, and
   `docs/parser-semantics.md`. When a new label conflicts with a committed
   row, the committed row wins.
4. If the parser is already right, append
   `cargo run -p food-cli -- ingredient parse "<line>" --emit-corpus-row`.
   If it is wrong and the desired parse is clear, hand-write the desired row
   with `"xfail": "<reason>"`. Drop garbage (OCR glyphs, pure
   cross-references, non-food).
5. Keep at most three xfail rows per bug class, under a dated
   `// --- section ---`. Run
   `cargo test -p ingredient --test accuracy -- --nocapture` and remove the
   `xfail` from any row it reports as `PROMOTE`. Show the user the curated
   set before committing.

## Suspicious-line signals

- A digit or vulgar fraction but no amounts, unless the only number is a
  dimension (`9-inch pan`).
- Name starts with a digit, punctuation, or a unit word.
- A `[a-z][A-Z]` or `)x` seam in name or modifier; modifier starts with `(` or `,`.
- `this page` or `(optional)` left in name or modifier.

Not gaps: digits in brand or product names (`tipo 00 flour`, `Beefeater 24
gin`, `U10 scallops`, `Chinese 5-spice powder`) and quantity-less
sub-recipe references (`Graham Cracker Crust (this page), fully baked in a
9-inch pan`).

Do not fix a gap that needs machinery the design rejects, such as a size-word
blocklist. Drop it with a `//` comment giving the reason.
