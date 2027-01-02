# Changelog

All notable changes to the `ingredient` crate are documented here. The format is
based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the
project aims to follow [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Removed

- `serde-derive` feature: this no-op feature was deprecated and is no longer supported.
- **Breaking:** `trace::GrammarOutcome::Skipped`: this legacy variant was never constructed by the parser pipeline.
- **Breaking:** `util::truncate_3_decimals`: unused helper removed from the public API.

### Added

- `canonical_measure`: the shared canonical-amount precedence over a list of
  equivalents (metric weight, then imperial weight, then first as written).
- `ResolvedQuantity` and `resolve_with_plus_extra` on `MeasuredQuantity`,
  `Quantity` and `Ingredient`: fold a quantified `plus_extra` into every
  compatible equivalent (same unit, weight + weight, volume + volume, ranges
  kept) and keep cross-dimension extras (`"200 g flour, plus 2 tbsp"`) separate.
  Values persisted by earlier parsers (`1 whole` for `"plus an extra sprig"`, no
  amount for `"plus another sprig"`) are repaired from the clause text.
- `parse_quantity` / `IngredientParser::parse_quantity`: the strict inverse of
  `util::format_quantity_ascii`, reading a bare number, fraction, mixed number,
  vulgar fraction, number word or range (and rejecting units or trailing text)
  through the shared default parser.
- `unit::known_aliases_for_kinds`: every spelling (with round-tripping plurals)
  the amount grammar reads as a unit of the given kinds, longest first, derived
  from the unit table.
- `Unit::is_retail_container` and `Unit::is_multipack_inner_unit`, backed by the
  parser's container vocabulary.
- `MeasureConversions::implicit_bridges`: the minimal edges joining stored
  mappings that built-in conversions already connect, for graph drawings.
- `unit::usda_portion_unit` (drops clarifying parentheticals, canonicalizes
  density-qualified portions) and `unit::usda_serving_size_unit` (FDC serving
  codes such as `GRM`, `MLT`).
- `yield_ratio`, `yield_mappings` and `FULL_RECIPE_UNIT`: scale an amount of a
  sub-recipe through one or more equivalent declared yields, `Unit::Batch`
  amounts and ranges included.
- `regex-perf` feature: the `regex` crate's faster engines, now opt-in.
- `Ingredient::parse_notes`, a non-failing `ParseNotes { confidence, fell_back,
  unparsed_digit }` field (with the `Confidence` enum) — surfaces whether a
  line parsed cleanly or quietly fell back to a name-only ingredient.
- `ParseTrace::stages` returning a structured `StageReport` (normalize rewrites,
  recognizer attempts, grammar outcome, refine passes, result preview) — the
  data behind the `--explain` stage view, for programmatic consumers.
- Spelled-out word numbers `two`–`twelve` and `dozen` (e.g. `two eggs` →
  `2 whole`). Previously only `one`/`a`/`an` were recognized. Numeric words are
  matched only on word boundaries, so `ten` is not matched inside `tenderloin`.
- `"X of N item"` constructions such as `Juice of 1 lemon` and `Zest of 2 limes`
  now parse to the item as the name with the leading phrase as the modifier.
- Leading preparation words (`packed`, `firmly packed`, `loosely packed`,
  `lightly packed`, `sifted`) are now extracted to the modifier
  (e.g. `1 cup packed brown sugar` → name `brown sugar`, modifier `packed`).
- `impl FromStr for Ingredient` (error type `Infallible`), enabling
  `"2 cups flour".parse::<Ingredient>()` alongside the existing `From<&str>`.
- `Measure` now derives `Eq` and `Hash` (its fields are all exact — `Unit`,
  `Rational64`, `Option<Rational64>`), so `Measure` can be used as a `HashMap`
  key or in a `HashSet`. `PartialOrd` is retained.
- Runnable examples under `ingredient-parser/examples/` (`parse`,
  `custom_parser`, `rich_text`).
- `CONTRIBUTING.md` and this `CHANGELOG.md`.

### Changed

- `canonical_amount` / `canonical_weight` (and `unit::canonical_amount`) prefer
  a metric weight over an imperial one regardless of written order, so
  `"1 cup / 1 oz / 25 g"` resolves to `25 g`.
- `Measure` serializes `upper_value` only for ranges (`{"unit":"cup","value":2}`);
  the TypeScript declarations say `upper_value?: number`. `null` still
  deserializes as absent.
- `Measure`'s `Display` no longer leaves a trailing space for an empty
  `Unit::Other("")`.
- The `regex` perf engines are off unless `regex-perf` is enabled, which trims
  about 250 kB from wasm builds at a ~12% parse-throughput cost.
- **Unit conversions no longer round their result to a whole number.**
  `convert_measure_with_graph`, `convert_measure_with_graph_explained`, and
  `Measure::convert_measure_via_mappings` now round to 6 significant figures
  instead of to an integer of the target kind's base unit. The integer round
  annihilated any value below half a base unit, which was worst for
  `MeasureKind::Other(_)` targets — their base unit is a whole count, so
  converting 825 g against `1 each = 5 lb` returned **0 each** instead of
  `0.363763`, and a caller multiplying by a package price got exactly zero.
  Sub-gram weights (`1 pinch` → `0.15625 g`, previously `0 g`) and sub-kcal
  nutrients were lost the same way. Callers that want whole numbers should round
  at their display boundary; `Display for Measure` already formats to 2 decimals,
  so rendered output is unchanged for typical values. This restores the
  precision the crate had before `be4be71`, which replaced two-decimal rounding
  with `.round()` as an undocumented side effect of a nom v8 upgrade.
- `Measure` stores quantities as **exact rationals** internally (`⅓ == ⅓`
  exactly; same-unit addition is exact). The public API and JSON wire format
  are unchanged: `value()`/`upper_value()` still return `f64`, serde still
  reads/writes plain numbers.
- `Display` renders cooking fractions as vulgar glyphs (`½ cup` instead of
  `0.5 cup`, mixed `1¼`), with a decimal fallback for non-fraction values; the
  denormalized value now always pairs with the denormalized **unit** (48 tsp
  displays `1 cup`, not `1 tsp`), and second/hour/day pluralize like minute.
- `serde` is now a required dependency: the optional `serde-derive` feature
  never compiled when disabled (unit/measure types used serde unconditionally)
  and `serde_json` was required anyway.
- Range endpoints compare by canonical unit, not spelling: `2 tsp to 3
  teaspoons` folds into one ranged measure, `1g-2G` parses as `1-2 g`.
- More count units recognize their plurals (`packets`, `heads`, `bunches`,
  `cans`, `packages`, `tins`, `strands`, `pinches`), and sibilant `-es` plurals
  singularize correctly (`bunches` → `bunch`, not `bunche`).
- `RichParser` ingredient-name extraction is order-independent and matches
  repeated names (earliest-match scan instead of one pass per name).
- `RichParser::new` now accepts any `IntoIterator<Item: Into<String>>` instead of
  only `Vec<String>`, so callers can pass `["flour", "sugar"]` without
  `.to_string()`. Existing `Vec<String>` callers are unaffected; empty literals
  now need an element type (e.g. `Vec::<String>::new()`).
- `"plus"`/`"+"` expressions with incompatible units now keep **both** measures
  instead of silently dropping the second
  (e.g. `1 cup plus 100 grams flour` → `[1 cup, 100 g]`). Compatible units are
  still summed (`1 tbsp plus 1 tsp` → `4 tsp`).
- `Unit::normalize` now promotes an `Other` that holds a known alias to its
  built-in variant (e.g. `Unit::Other("cup")` → `Unit::Cup`); genuinely-unknown
  units are still lowercased and singularized.
- Trailing parenthesized modifiers are unwrapped (`1 cup flour (sifted)` →
  modifier `sifted`).
- **Breaking:** `RichParser::parse` now returns `Result<Rich, RichParseError>`
  instead of `Result<Rich, String>`. `RichParseError` is a `thiserror` enum
  (matching `IngredientError`); its `Display` message is unchanged, so callers
  that only format or `.ok()` the error need no change.
- **Breaking:** `unit::print_graph` now takes `&MeasureGraph` instead of
  consuming the graph by value, so callers can keep using the graph afterward.
  Update call sites from `print_graph(g)` to `print_graph(&g)`.

### Fixed

- `Measure::add` now converts cross-system operands of the same kind instead of summing mismatched base units (`1 cup + 240 ml` bridges via `TSP_TO_ML`, `in`/`cm`/`mm` convert into the left operand's unit, and `°F + °C` converts the right operand as a temperature delta; unbridgeable pairs such as `°F + Degree` return `MeasureError`).
- `AmountExpr::effective_measures` folds `per_unit` totals with compatible additive terms, and `QuantityTerm`'s `Display` preserves range upper bounds and `0..=U` formatting when `per_unit` is set on non-`Whole` units.
- `MeasureConversions::failure_for` and `ConversionTarget::Unit` now account for `pinch`/`dash` bridging and qualified portion nodes, `explain_with_qualifier` labels synthetic `pinch`/`dash → tsp` hops `Fixed`, and `print_graph` renders one-way `NonInvertibleBound` edges as directed.
- `canonical` brand-plus-food alternatives (`"Kerrygold butter or olive oil"`) no longer graft the right-hand head noun onto the left alternative.
- `fraction_number` subtracts the fractional part on negative mixed numbers (including `-0`).
- Parser hardening: `matching_close_paren` enforces a leading `(`, `extract_postfix_produce_unit` uses byte-aligned lowercasing, `CROSS_REF_OPTIONAL`/`MINUS_PAREN` match whole parentheticals, `MinusEquivalence` respects `primary_limit`, `is_gerund` is case-insensitive, `starts_with_yield_number` rejects `"a couple"`, and `IngredientParser::parse_amount`'s rustdoc/doctest is attached to `parse_amount`.
- `plus_extra` skips filler words between the count and the unit
  (`"plus an extra sprig to garnish"` is `1 sprig`, not `1 whole`;
  `"plus 1 to 2 more tbsp"` is `1-2 tbsp`) and reads `"plus another sprig"` as
  `1 sprig`. Unquantified clauses (`"plus more for dusting"`) still have no amount.
- A comma-split series of pre-nominal adjectives before a food now names that
  food: `"460ml dry, spicy bourbon"` parses as `"dry, spicy bourbon"` and
  `"½ cup dry, crisp white wine"` as `"dry, crisp white wine"`, instead of
  naming `"dry"` and stranding the food in the modifier. `"dry white wine"`
  and `"dry mustard"` are unchanged.
- A paren-less hyphenated size that is a range or mixed number now reads as a
  per-unit size: `"One 3- to 4-pound chicken"` parses as `1 whole` per
  `3–4 lb` chicken and `"One 1 1/2-pound chicken"` as `1 whole` per `1.5 lb`.
  A unitless value or a plain following measure (`"1 2-3 cups water"`) is never
  read as a size.
- `classify_usage` classifies every line in a garnish section (`To garnish`,
  `For garnish`, `Garnish:`, `To decorate`, `For decoration`) as
  `IngredientUsage::Garnish`. The whole heading must match, and serving
  sections (`To serve`, `For serving`) stay `Normal`, since they hold
  accompaniments that are eaten in full.
- Doubled parenthetical wrappers, as emitted by WP Recipe Maker when an
  authored note already has parens (`1 pound ground pork ((450g))`), are
  collapsed during normalization. The wrapped amount, `(optional)` marker, or
  `(see note)` reference now resolves as it does single-wrapped instead of
  landing verbatim in the modifier (`((450g))` previously dropped the gram
  amount; `holy basil leaves ((about 1 1/2 cups packed))` parsed with no
  amount at all).
- A leading multiplier (`N x`) applied to a *ranged* quantity now scales **both**
  bounds: `3 x 100-120 g` is `300-360 g` (previously only the lower bound scaled,
  yielding a nonsensical `120-300 g` after the range was reordered).
- Adversarial slash-heavy input (e.g. a long `1/1/1/…` run) no longer parses in
  near-quadratic time: the count-with-hyphenated-size parser gated a per-element
  whitespace scan behind an O(1) first-character check, so parsing a long
  separator-delimited amount list is now linear.

- Fluid-ounce conversions were 3× off: the fl oz → tsp factor was 2.0 (the
  tablespoons-per-fl-oz value); 1 fl oz now correctly normalizes to 6 tsp.
- `Measure::add` silently kept only the left operand for same-kind custom
  units (`1 clove + 2 cloves` returned `1 clove`; bare counts too). Identical
  custom kinds now sum.
- `from_str` could panic on inputs whose lowercase form changes byte length
  (e.g. `İ`); it now always falls back gracefully.
- `inf`/`nan` no longer parse as quantities anywhere (one number parser had
  bypassed the finite guard), so `nan lb = $5` is rejected instead of becoming
  a 0-lb mapping.
- Prep adjectives are no longer stolen out of `or` alternatives:
  `basil or chopped parsley` keeps `chopped` with the alternative.
- The mixed-number `and` separator works with vulgar fractions (`1 and ½`).
- Deprecated `IngredientError::ParseError`/`Generic` (never produced).
- Adjective extraction now respects whole-word boundaries, so an adjective inside
  a hyphenated token is left alone: `3 tablespoons well-chopped parsley` keeps
  the name `well-chopped parsley` instead of corrupting it to `well-`.

### Internal

- Removed the stale `feature/nlp-enhancements` worktree/branch and the empty
  `tools/` directory.
- Grew the accuracy corpus with new committed rows for the cases above and new
  `xfail` rows tracking remaining gaps (plural container counts, `N and M/D`
  mixed numbers, `half a <unit>`).
