//! # Ingredient Parser
//!
//! A Rust library for parsing recipe ingredient lines into structured data using
//! [nom](https://github.com/Geal/nom) parser combinators.
//!
//! ## Features
//!
//! - Parse complex ingredient strings with multiple units and values
//! - Support for fractions, ranges, and text numbers ("one", "a")
//! - Extract ingredient names and modifiers (preparation instructions)
//! - Handle common recipe notation and edge cases gracefully
//! - Support for Unicode fractions (½, ¼, etc.) in rich text mode
//! - Customizable units and adjectives
//!
//! ## Design Decisions
//!
//! Each example below is a doctest: `p(line)` renders `name | measures | modifier`.
//! The accuracy corpus (`tests/corpus/corpus.jsonl`) is the full contract;
//! `docs/parser-semantics.md` records the rules behind contested cases.
//!
//! ```
//! # fn p(line: &str) -> String {
//! #     let i = ingredient::from_str(line);
//! #     let m: Vec<String> = i.effective_measures().iter().map(ToString::to_string).collect();
//! #     format!("{} | {} | {}", i.display_name(), m.join("; "), i.modifier.unwrap_or_default())
//! # }
//! // A size word between an explicit count and the food becomes the count unit,
//! // because USDA portions are keyed by size ("1 medium carrot = 61 g"). With no
//! // count, or with another unit in the slot, size stays in the name. Requiring
//! // a count avoids blocklists for "medium heat" / "large pot"; "baby" is a
//! // variety, not a size.
//! assert_eq!(p("2 large eggs"), "eggs | 2 large | ");
//! assert_eq!(p("medium onion, diced"), "medium onion |  | diced");
//! assert_eq!(p("2 cups large onion"), "large onion | 2 cups | ");
//!
//! // No unit means `whole` (individual items); "1 whole" consumes the word.
//! assert_eq!(p("2 eggs"), "eggs | 2 | ");
//! assert_eq!(p("1 whole chicken"), "chicken | 1 | ");
//! assert_eq!(p("whole chicken"), "whole chicken |  | ");
//!
//! // Preparation words leave the name for the modifier, leading or trailing.
//! // "fresh" is the implied default of produce, so it is extracted; marked
//! // forms ("dried", "frozen") are identity and stay.
//! assert_eq!(p("2 cups flour, sifted"), "flour | 2 cups | sifted");
//! assert_eq!(p("1 cup chopped onion"), "onion | 1 cup | chopped");
//! assert_eq!(p("fresh mint"), "mint |  | fresh");
//!
//! // A curated produce allowlist reads a trailing count noun as the unit. The
//! // list is narrow on purpose: it keeps "cinnamon stick" a name.
//! assert_eq!(p("One 3-ounce celery stalk"), "celery | 1 stalk; 3 oz | ");
//! assert_eq!(p("1 cinnamon stick"), "cinnamon stick | 1 | ");
//!
//! // Unquantified alternatives become alternate items sharing the head noun;
//! // a quantified alternative stays in the modifier.
//! assert_eq!(p("1 red or white onion"), "red onion or white onion | 1 | ");
//!
//! // Multiple unit formats are separate measures, never converted; a range is
//! // one measure with an upper bound.
//! assert_eq!(p("1 cup / 240ml flour"), "flour | 1 cup; 240 ml | ");
//! assert_eq!(p("2-3 cups flour"), "flour | 2 - 3 cups | ");
//!
//! // Parsing never fails: unrecognized input falls back to a name-only result.
//! assert_eq!(p("mystery ingredient xyz"), "mystery ingredient xyz |  | ");
//! ```
//!
//! Prose and instructions use [`rich_text::RichParser`], which also recognizes
//! step numbers and embedded measurements ("cook for 30 minutes at 350°F").
//!
//! ## Quick Start
//!
//! The simplest way to parse an ingredient is using [`from_str`]:
//!
//! ```
//! use ingredient::from_str;
//!
//! let ingredient = from_str("2 cups all-purpose flour, sifted");
//! assert_eq!(ingredient.primary_name(), "all-purpose flour");
//! assert_eq!(ingredient.effective_measures().len(), 1);
//! assert_eq!(ingredient.modifier, Some("sifted".to_string()));
//! ```
//!
//! ## Advanced Usage
//!
//! For more control, use [`IngredientParser`] directly:
//!
//! ```
//! use ingredient::IngredientParser;
//!
//! let parser = IngredientParser::new();
//! let ingredient = parser.from_str("1¼ cups / 155.5g flour");
//! assert_eq!(ingredient.effective_measures().len(), 2); // Multiple units parsed
//! ```

use std::collections::HashSet;
use std::sync::LazyLock;

/// Semver version of the ingredient parser AST and parsing rules.
pub const PARSER_VERSION: &str = "2.0.0";

pub use crate::canonical::{
    DensityQualifier, EdibleState, IngredientItem, ItemsRelation, SubRecipeHint,
    SubRecipeRefMethod, canonicalize_ingredient_name,
};
pub use crate::drift::{DriftField, ParseDrift, parse_drift};
pub use crate::error::{IngredientError, IngredientResult};
pub use crate::ingredient::Ingredient;
pub use crate::quantity::{
    AmountExpr, MeasuredQuantity, PlusExtra, Quantity, QuantityTerm, ResolvedQuantity,
    canonical_measure,
};
pub use crate::recipe_yield::{
    FULL_RECIPE_UNIT, ParsedRecipeYield, ServingsRange, YieldAmount, YieldUnitKind, parse_yield,
    yield_mappings, yield_ratio,
};
pub use crate::usage::{IngredientUsage, classify_usage};
use parser::{MeasurementMode, MeasurementParser};
use unit::{Measure, Unit};

pub mod canonical;
pub mod drift;
pub mod error;
pub mod fraction;
pub mod ingredient;
pub(crate) mod parser;
pub mod quantity;
pub mod recipe_yield;
pub mod rich_text;
pub mod trace;
pub mod unit;
pub mod unit_mapping;
pub mod usage;
pub mod util;

pub(crate) use parser::Res;

/// Parse an ingredient string using default settings
///
/// This is the simplest way to parse an ingredient string. It uses default
/// units and adjectives, and handles most common ingredient formats gracefully.
///
/// # Arguments
///
/// * `input` - The ingredient string to parse (e.g. "2 cups flour, sifted")
///
/// # Returns
///
/// An [`Ingredient`] struct containing the structured items, quantity, and modifier.
/// If parsing fails completely, returns an ingredient with just the input as the name.
///
/// # Examples
///
/// ```
/// use ingredient::from_str;
///
/// let ingredient = from_str("2 cups all-purpose flour, sifted");
/// assert_eq!(ingredient.primary_name(), "all-purpose flour");
/// assert_eq!(ingredient.effective_measures().len(), 1);
/// assert_eq!(ingredient.modifier, Some("sifted".to_string()));
///
/// // Handles fractions and multiple units
/// let ingredient = from_str("1¼ cups / 155.5g flour");
/// assert_eq!(ingredient.effective_measures().len(), 2);
///
/// // Gracefully handles unparseable input
/// let ingredient = from_str("some weird ingredient");
/// assert_eq!(ingredient.primary_name(), "some weird ingredient");
/// ```
///
/// Use [`IngredientParser`] directly for more control over parsing behavior.
pub fn from_str(input: &str) -> Ingredient {
    DEFAULT_PARSER.from_str(input)
}

/// Parse a standalone amount string using the shared default parser.
pub fn parse_amount(input: &str) -> IngredientResult<Vec<Measure>> {
    DEFAULT_PARSER.parse_amount(input)
}

/// Parse a bare quantity using the shared default parser. See
/// [`IngredientParser::parse_quantity`].
pub fn parse_quantity(input: &str) -> IngredientResult<Measure> {
    DEFAULT_PARSER.parse_quantity(input)
}

/// Borrow the shared process-lifetime default [`IngredientParser`].
pub fn default_parser() -> &'static IngredientParser {
    &DEFAULT_PARSER
}

/// The line the parser actually reads: the authored line with extraction
/// artifacts removed (list bullets, footnote glyphs, doubled parentheses,
/// trailing baker's-percentage table columns, EPUB-glued mixed fractions) and
/// whitespace collapsed. [`Ingredient::raw`] stays the authored line; use this
/// for a cleaned display or storage copy.
///
/// ```
/// use ingredient::normalize_line;
/// assert_eq!(normalize_line("WATER (850 g) | BAKER’S %: 85%"), "WATER (850 g)");
/// assert_eq!(normalize_line("212 g/11/2 cups Kamut flour"), "212 g/1 1/2 cups Kamut flour");
/// assert_eq!(normalize_line("1 pound 90/10 ground beef"), "1 pound 90/10 ground beef");
/// ```
pub fn normalize_line(input: &str) -> String {
    parser::normalize::normalize_input(input).into_owned()
}

/// Whether a line is a rendered cookbook table header row
/// (`FLOUR | BAKER’S % | WEIGHT`, `Ingredient | Weight (g) | Baker’s %`) rather
/// than an ingredient. [`from_str`] parses such a line to an [`Ingredient`]
/// with no items.
///
/// ```
/// use ingredient::{from_str, is_table_header_line};
/// assert!(is_table_header_line("FLOUR | BAKER’S % | WEIGHT"));
/// assert!(!is_table_header_line("Flour (500 g | 4 cups)"));
/// assert!(from_str("BAKER’S % | WEIGHT").items.is_empty());
/// ```
pub fn is_table_header_line(input: &str) -> bool {
    parser::normalize::is_table_header_line(&parser::normalize::normalize_input(input))
}

/// Decompose a line into final-field spans over the authored source, using the
/// shared default parser. See [`IngredientParser::decompose`].
///
/// ```
/// use ingredient::{decompose, Field};
/// let d = decompose("2 cups flour");
/// assert_eq!(d.spans.iter().map(|s| s.field).collect::<Vec<_>>(), vec![Field::Amount, Field::Name]);
/// ```
pub fn decompose(input: &str) -> Decomposition {
    DEFAULT_PARSER.decompose(input)
}

/// Execute the pipeline once with the shared default parser and return every
/// requested observation. See [`IngredientParser::parse_line`].
///
/// Prefer this to `IngredientParser::new().parse_line(..)` at a call boundary
/// that runs per keystroke or per line — constructing a parser builds two
/// `HashSet<String>` of default vocab every time.
pub fn parse_line(input: &str, options: ParseOptions) -> ParseExecution {
    DEFAULT_PARSER.parse_line(input, options)
}

/// Shared default parser used by convenience functions ([`from_str`],
/// [`parse_amount`], [`parse_yield`], [`rich_text::RichParser::new`]). Building an
/// [`IngredientParser`] allocates two `HashSet<String>` of default vocab, so we
/// construct it once and borrow it for every call. `IngredientParser` is
/// `Send + Sync` and immutable, so a process-lifetime static is safe.
pub(crate) static DEFAULT_PARSER: LazyLock<IngredientParser> = LazyLock::new(IngredientParser::new);

/// How confident the parser is in a result, derived from how it was reached.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[cfg_attr(feature = "wasm", derive(tsify_next::Tsify))]
#[serde(rename_all = "lowercase")]
pub enum Confidence {
    /// A structured parse with at least one amount.
    High,
    /// A clean name-only parse with no digit present (e.g. "salt to taste").
    #[default]
    Medium,
    /// A digit was present but produced no measure — a likely missed quantity,
    /// or a hard fallback to a name-only ingredient.
    Low,
}

/// Structured, non-failing metadata about *how* a line parsed — surfaced as
/// [`Ingredient::parse_notes`] and across the wasm boundary as `WParseNotes`.
///
/// It reports **parse fidelity** (did the parse fall back, or leave a digit
/// unparsed), *not* costability: "a handful of parsley" is a clean parse whose
/// uncostable quantity a consumer derives from the unit, not from here.
///
/// Review-queue consumers should key off the discrete [`fell_back`] /
/// [`unparsed_digit`] booleans rather than a [`confidence`] threshold.
///
/// ```
/// use ingredient::{from_str, ParseNotes, Confidence};
///
/// let notes: ParseNotes = from_str("2 cups flour").parse_notes;
/// assert_eq!(notes.confidence, Confidence::High);
/// assert!(!notes.fell_back);
///
/// let notes = from_str("salt to taste").parse_notes;
/// assert_eq!(notes.confidence, Confidence::Medium);
/// ```
///
/// [`fell_back`]: ParseNotes::fell_back
/// [`unparsed_digit`]: ParseNotes::unparsed_digit
/// [`confidence`]: ParseNotes::confidence
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[cfg_attr(feature = "wasm", derive(tsify_next::Tsify))]
pub struct ParseNotes {
    /// Overall confidence in the parse (a convenience rollup of the booleans).
    #[serde(default)]
    pub confidence: Confidence,
    /// The parse fell back to a name-only ingredient (no recognizer/core parse).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fell_back: bool,
    /// A quantity remained unresolved with no parsed measure: digits in the name
    /// or a recognized but unsupported quantity expression. Descriptive
    /// dimensions and discarded references do not trigger this review heuristic.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unparsed_digit: bool,
    /// A unit in the parsed quantity is vague or non-standard (e.g. `pinch`,
    /// `dash`, `handful`, `bunch`, `head`, or `Unit::Other`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ambiguous_unit: bool,
    /// The quantity contains an additive compound sum (e.g. `"1 cup plus 2 tbsp"`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub compound_sum: bool,
    /// The quantity contains a per-unit container/package size (e.g. `"2 (14.5 oz) cans"`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub container_size: bool,
    /// The line expresses alternative food items (`ItemsRelation::Alternate` or
    /// an alternative clause in the modifier).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub alternate_items: bool,
}

/// A reason a parse is worth a human look, in report order.
///
/// The rule lives here so every surface agrees on it; colour and severity stay
/// with each surface, since a miette severity, a desktop palette entry and a CSS
/// class are not the same axis.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ReviewReason {
    /// No recognizer or core parse succeeded; the whole line became the name.
    FellBack,
    /// The line contains a digit that produced no measure — a likely missed
    /// quantity, and the corpus-harvesting signal.
    UnparsedDigit,
}

impl ReviewReason {
    /// The stable machine tag and the human sentence, in one place so they
    /// cannot drift apart.
    const fn parts(self) -> (&'static str, &'static str) {
        match self {
            ReviewReason::FellBack => ("fell_back", "fell back to a name-only ingredient"),
            ReviewReason::UnparsedDigit => (
                "unparsed_digit",
                "contains a digit that produced no measure (likely missed quantity)",
            ),
        }
    }

    /// A stable machine tag, for a caller that branches rather than prints.
    pub const fn tag(self) -> &'static str {
        self.parts().0
    }
}

impl std::fmt::Display for ReviewReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.parts().1)
    }
}

impl ParseNotes {
    /// Why this parse is worth a human look, in report order; empty when it
    /// isn't. Prefer this to reading the booleans.
    ///
    /// ```
    /// use ingredient::{from_str, ReviewReason};
    ///
    /// assert!(from_str("2 cups flour").parse_notes.review_reasons().is_empty());
    ///
    /// let notes = from_str("3 whole large eggs beaten with a fork").parse_notes;
    /// for reason in notes.review_reasons() {
    ///     println!("{}: {reason}", reason.tag());
    /// }
    /// ```
    pub fn review_reasons(&self) -> Vec<ReviewReason> {
        let mut out = Vec::new();
        if self.fell_back {
            out.push(ReviewReason::FellBack);
        }
        if self.unparsed_digit {
            out.push(ReviewReason::UnparsedDigit);
        }
        out
    }

    /// Derive notes from the resolved fields and structural uncertainty.
    /// Pure bookkeeping; source references and descriptions are already resolved.
    pub(crate) fn derive(
        ingredient: &Ingredient,
        fell_back: bool,
        unresolved_quantity: bool,
        has_alternative_modifier: bool,
    ) -> Self {
        let had_digit = ingredient.items.iter().any(|item| {
            item.name
                .chars()
                .any(|c| c.is_ascii_digit() || crate::fraction::is_vulgar(c))
        });
        let has_quantity = ingredient.quantity.is_measured();
        let unparsed_digit = (had_digit || unresolved_quantity) && !has_quantity;
        let confidence = if has_quantity {
            // A structured parse with at least one amount.
            Confidence::High
        } else if unparsed_digit {
            // A digit produced no measure — a likely missed quantity.
            Confidence::Low
        } else {
            // A plausible name-only ingredient (no digit, e.g. "salt to taste").
            Confidence::Medium
        };

        let (ambiguous_unit, compound_sum, container_size) = match &ingredient.quantity {
            Quantity::None => (false, false, false),
            Quantity::Measured(mq) => {
                let compound_sum = mq.equivalents.iter().any(AmountExpr::is_compound_sum);
                let container_size = mq.equivalents.iter().any(AmountExpr::has_per_unit);
                let ambiguous_unit = mq
                    .equivalents
                    .iter()
                    .flat_map(|e| e.terms.iter())
                    .any(|t| matches!(t.measure.unit(), Unit::Other(_)));
                (ambiguous_unit, compound_sum, container_size)
            }
        };
        let alternate_items =
            ingredient.items_relation == ItemsRelation::Alternate || has_alternative_modifier;

        ParseNotes {
            confidence,
            fell_back,
            unparsed_digit,
            ambiguous_unit,
            compound_sum,
            container_size,
            alternate_items,
        }
    }
}

/// Which output field a source span became, for the `--explain` decomposition
/// view (see [`decompose`](IngredientParser::decompose)).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Field {
    /// A measurement region (a primary, bracketed, or parenthesized amount).
    Amount,
    /// Authored text that became the final ingredient name.
    Name,
    /// Authored text that became the final modifier.
    Modifier,
}

/// A final-field byte span into the Ingredient line exactly as authored.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct FieldSpan {
    /// Which output field this span became.
    pub field: Field,
    /// Byte range into [`Decomposition::source`].
    pub range: std::ops::Range<usize>,
    /// The text at `range` (a copy, for convenience).
    pub text: String,
}

/// Which authored regions became final fields, for the `--explain` view. See
/// [`decompose`](IngredientParser::decompose).
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Decomposition {
    /// The Ingredient line byte-for-byte as authored.
    pub source: String,
    /// Ordered, non-overlapping final-field spans. A field may be discontinuous;
    /// discarded and synthetic text is omitted.
    pub spans: Vec<FieldSpan>,
}

/// One contiguous region of an authored Ingredient line, optionally labeled
/// with the final field that owns it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct DecompositionSegment {
    /// Text copied from [`Decomposition::source`].
    pub text: String,
    /// The final field that owns this text, or `None` for punctuation and text
    /// discarded by the parser.
    pub field: Option<Field>,
}

impl Decomposition {
    /// Project the authored Ingredient line into ordered segments that exactly
    /// reconstruct [`Self::source`].
    ///
    /// Invalid spans are treated as untrusted parser output: rather than panic
    /// or return a partial projection, this returns the whole authored line as
    /// one unlabeled segment. An empty authored line with no spans has no
    /// segments.
    pub fn segments(&self) -> Vec<DecompositionSegment> {
        let mut segments = Vec::new();
        let mut previous_end = 0;

        for span in &self.spans {
            let range = &span.range;
            let valid_range = range.start < range.end
                && range.start >= previous_end
                && range.end <= self.source.len()
                && self.source.is_char_boundary(range.start)
                && self.source.is_char_boundary(range.end);
            if !valid_range || self.source.get(range.clone()) != Some(span.text.as_str()) {
                return vec![DecompositionSegment {
                    text: self.source.clone(),
                    field: None,
                }];
            }

            if range.start > previous_end {
                segments.push(DecompositionSegment {
                    text: self.source[previous_end..range.start].to_string(),
                    field: None,
                });
            }
            segments.push(DecompositionSegment {
                text: span.text.clone(),
                field: Some(span.field),
            });
            previous_end = range.end;
        }

        if previous_end < self.source.len() {
            segments.push(DecompositionSegment {
                text: self.source[previous_end..].to_string(),
                field: None,
            });
        }

        segments
    }
}

#[cfg(test)]
mod decomposition_segment_tests {
    use super::{Decomposition, DecompositionSegment, Field, FieldSpan};
    use rstest::rstest;

    #[test]
    fn segments_reconstruct_authored_text_with_fields_and_gaps() {
        let decomposition = Decomposition {
            source: "½ jalapeño, émincé".to_string(),
            spans: vec![
                FieldSpan {
                    field: Field::Amount,
                    range: 0..2,
                    text: "½".to_string(),
                },
                FieldSpan {
                    field: Field::Name,
                    range: 3..12,
                    text: "jalapeño".to_string(),
                },
                FieldSpan {
                    field: Field::Modifier,
                    range: 14..22,
                    text: "émincé".to_string(),
                },
            ],
        };

        let segments = decomposition.segments();
        assert_eq!(
            segments,
            vec![
                DecompositionSegment {
                    text: "½".to_string(),
                    field: Some(Field::Amount),
                },
                DecompositionSegment {
                    text: " ".to_string(),
                    field: None,
                },
                DecompositionSegment {
                    text: "jalapeño".to_string(),
                    field: Some(Field::Name),
                },
                DecompositionSegment {
                    text: ", ".to_string(),
                    field: None,
                },
                DecompositionSegment {
                    text: "émincé".to_string(),
                    field: Some(Field::Modifier),
                },
            ]
        );
        assert_eq!(
            segments
                .iter()
                .map(|segment| segment.text.as_str())
                .collect::<String>(),
            decomposition.source
        );
    }

    #[rstest]
    #[case::zero_width("abc", vec![FieldSpan {
        field: Field::Name,
        range: 1..1,
        text: String::new(),
    }])]
    #[case::span_in_empty_source("", vec![FieldSpan {
        field: Field::Name,
        range: 0..1,
        text: String::new(),
    }])]
    #[case::reversed("abc", vec![FieldSpan {
        field: Field::Name,
        range: std::ops::Range { start: 2, end: 1 },
        text: String::new(),
    }])]
    #[case::out_of_order("abc", vec![
        FieldSpan {
            field: Field::Name,
            range: 2..3,
            text: "c".to_string(),
        },
        FieldSpan {
            field: Field::Amount,
            range: 0..1,
            text: "a".to_string(),
        },
    ])]
    #[case::overlap("abc", vec![
        FieldSpan {
            field: Field::Name,
            range: 0..2,
            text: "ab".to_string(),
        },
        FieldSpan {
            field: Field::Modifier,
            range: 1..3,
            text: "bc".to_string(),
        },
    ])]
    #[case::out_of_bounds("abc", vec![FieldSpan {
        field: Field::Name,
        range: 0..4,
        text: "abc".to_string(),
    }])]
    #[case::non_utf8_boundary("½c", vec![FieldSpan {
        field: Field::Name,
        range: 0..1,
        text: "".to_string(),
    }])]
    #[case::text_mismatch("abc", vec![FieldSpan {
        field: Field::Name,
        range: 0..2,
        text: "wrong".to_string(),
    }])]
    fn invalid_spans_fall_back_to_one_unlabeled_segment(
        #[case] source: &str,
        #[case] spans: Vec<FieldSpan>,
    ) {
        let decomposition = Decomposition {
            source: source.to_string(),
            spans,
        };

        assert_eq!(
            decomposition.segments(),
            vec![DecompositionSegment {
                text: source.to_string(),
                field: None,
            }]
        );
    }

    #[rstest]
    #[case::empty_source("", Vec::new())]
    #[case::unlabeled_source(
        "salt",
        vec![DecompositionSegment {
            text: "salt".to_string(),
            field: None,
        }]
    )]
    fn empty_and_unlabeled_sources_reconstruct(
        #[case] source: &str,
        #[case] expected: Vec<DecompositionSegment>,
    ) {
        let decomposition = Decomposition {
            source: source.to_string(),
            spans: Vec::new(),
        };
        let segments = decomposition.segments();

        assert_eq!(segments, expected);
        assert_eq!(
            segments
                .iter()
                .map(|segment| segment.text.as_str())
                .collect::<String>(),
            source
        );
    }
}

/// Amount of execution diagnostics to collect for [`IngredientParser::parse_line`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TraceDetail {
    /// Ordinary hot path: no stage or trace storage.
    #[default]
    None,
    /// Record the authoritative ordered stage report only.
    Stages,
    /// Record both the stage report and detailed grammar trace.
    Full,
}

/// Optional observations requested for one Ingredient-line execution.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ParseOptions {
    pub decomposition: bool,
    pub trace: TraceDetail,
}

/// All products derived from one execution of the Ingredient-line pipeline.
#[derive(Debug, Clone)]
pub struct ParseExecution {
    pub ingredient: Ingredient,
    pub decomposition: Option<Decomposition>,
    pub stages: Option<trace::StageReport>,
    pub trace: Option<trace::ParseTrace>,
}

/// Customizable ingredient parser with configurable units and adjectives
///
/// This parser allows you to customize which units and adjectives are recognized
/// during parsing. For parsing recipe instructions (with rich text support),
/// use [`RichParser`](crate::rich_text::RichParser) instead.
///
/// # Examples
///
/// ```
/// use ingredient::IngredientParser;
///
/// // Create parser with custom units
/// let parser = IngredientParser::new()
///     .with_units(&["handful", "handfuls"]);
///
/// let ingredient = parser.from_str("2 handfuls of nuts");
/// assert_eq!(ingredient.primary_name(), "nuts");
/// ```
#[derive(Clone, PartialEq, Debug, Default)]
pub struct IngredientParser {
    /// Set of recognized measurement units
    units: HashSet<String>,
    /// Set of recognized adjectives that get moved to modifier field
    adjectives: HashSet<String>,
}

impl IngredientParser {
    /// Create a new ingredient parser with default units and adjectives
    ///
    /// # Returns
    ///
    /// A new `IngredientParser` with sensible defaults for common cooking units
    /// and adjectives like "chopped", "minced", "sifted", etc.
    ///
    /// # Examples
    ///
    /// ```
    /// use ingredient::IngredientParser;
    ///
    /// // Standard parser
    /// let parser = IngredientParser::new();
    ///
    /// // With custom units
    /// let parser = IngredientParser::new()
    ///     .with_units(&["sprig", "sprigs"]);
    /// ```
    pub fn new() -> Self {
        // Non-standard units that aren't really convertible for the most part.
        // (See vocab::NON_STANDARD_UNITS for why "whole" is excluded.)
        let units: HashSet<String> = parser::vocab::NON_STANDARD_UNITS
            .iter()
            .map(|&s| s.to_string())
            .collect();

        // Combine preparation adjectives and purpose phrases
        let adjectives: HashSet<String> = parser::vocab::DEFAULT_PREPARATION_ADJECTIVES
            .iter()
            .chain(parser::vocab::DEFAULT_PURPOSE_PHRASES.iter())
            .map(|&s| s.to_string())
            .collect();

        IngredientParser { units, adjectives }
    }

    /// Add custom units to the parser (chainable)
    ///
    /// Note: You should add both singular and plural forms if applicable.
    ///
    /// # Example
    /// ```
    /// use ingredient::IngredientParser;
    ///
    /// let parser = IngredientParser::new()
    ///     .with_units(&["sprig", "sprigs"]);
    ///
    /// let ingredient = parser.from_str("3 sprigs thyme");
    /// assert_eq!(ingredient.primary_name(), "thyme");
    /// ```
    pub fn with_units(mut self, units: &[&str]) -> Self {
        self.units.extend(units.iter().map(|&s| s.to_string()));
        self
    }

    /// Get a reference to the units set (crate-internal use only)
    pub(crate) fn units(&self) -> &HashSet<String> {
        &self.units
    }

    /// Parse an ingredient string into an [`Ingredient`].
    ///
    /// Never fails: unparseable input falls back to a name-only ingredient.
    ///
    /// ```
    /// use ingredient::from_str;
    /// assert_eq!(from_str("one whole egg").to_string(), "1 egg");
    /// ```
    pub fn from_str(&self, input: &str) -> Ingredient {
        self.parse_line(input, ParseOptions::default()).ingredient
    }

    /// Parse an ingredient string with debug tracing enabled
    ///
    /// This method returns both the parsed result and a trace of which
    /// parser functions were called, including which `alt()` branches
    /// were tried and their outcomes.
    ///
    /// # Arguments
    ///
    /// * `input` - The ingredient string to parse
    ///
    /// # Returns
    ///
    /// A [`ParseWithTrace`](trace::ParseWithTrace) containing:
    /// - `result`: The parsed [`Ingredient`], preserving [`from_str`] fallback behavior
    /// - `trace`: A [`ParseTrace`](trace::ParseTrace) that can be formatted as a tree
    ///
    /// # Examples
    ///
    /// ```
    /// use ingredient::IngredientParser;
    ///
    /// let parser = IngredientParser::new();
    /// let result = parser.parse_with_trace("2 cups flour");
    ///
    /// // Print the trace tree
    /// println!("{}", result.trace.format_tree(false));
    ///
    /// // Access the parsed ingredient
    /// if let Ok(ingredient) = result.result {
    ///     println!("Parsed: {}", ingredient.primary_name());
    /// }
    /// ```
    pub fn parse_with_trace(&self, input: &str) -> trace::ParseWithTrace<Ingredient> {
        let execution = self.parse_line(
            input,
            ParseOptions {
                decomposition: false,
                trace: TraceDetail::Full,
            },
        );
        trace::ParseWithTrace {
            result: Ok(execution.ingredient),
            trace: execution
                .trace
                .unwrap_or_else(|| trace::ParseTrace::new(input)),
        }
    }

    /// Parse a string containing one or more measurements, e.g. `12 grams` or
    /// `120 grams / 1 cup`.
    ///
    /// Returns the parsed [`Measure`]s, or an error if no measurement is found.
    ///
    /// ```
    /// use ingredient::{IngredientParser,unit::Measure};
    /// let ip = IngredientParser::new();
    /// assert_eq!(
    ///    ip.parse_amount("120 grams").unwrap(),
    ///    vec![Measure::new("grams",120.0)]
    ///  );
    /// assert_eq!(
    ///    ip.parse_amount("120 grams / 1 cup").unwrap(),
    ///    vec![Measure::new("grams",120.0),Measure::new("cup", 1.0)]
    ///  );
    /// assert_eq!(
    ///    ip.parse_amount("120 grams / 1 cup / 1 whole").unwrap(),
    ///    vec![Measure::new("grams",120.0),Measure::new("cup", 1.0),Measure::new("whole", 1.0)]
    ///  );
    /// ```
    /// Parse a bare quantity: the inverse of [`util::format_quantity_ascii`].
    ///
    /// Accepts whole numbers, decimals (including a decimal comma), fractions,
    /// mixed numbers, vulgar fractions, number words and ranges, and nothing
    /// else: the whole input must be one quantity with no unit or trailing
    /// text. The result is a [`Unit::Whole`] measure carrying the value and a
    /// range's upper bound.
    ///
    /// ```
    /// use ingredient::{parse_quantity, util::format_quantity_ascii};
    ///
    /// assert_eq!(parse_quantity("1 1/2").unwrap().value(), 1.5);
    /// assert_eq!(parse_quantity("⅓").unwrap().value(), 1.0 / 3.0);
    /// let range = parse_quantity("2-3").unwrap();
    /// assert_eq!((range.value(), range.upper_value()), (2.0, Some(3.0)));
    /// assert_eq!(parse_quantity(&format_quantity_ascii(0.75)).unwrap().value(), 0.75);
    /// assert!(parse_quantity("2 cups").is_err());
    /// assert!(parse_quantity("2 x").is_err());
    /// assert!(parse_quantity("").is_err());
    /// ```
    pub fn parse_quantity(&self, input: &str) -> IngredientResult<Measure> {
        let error = |reason: &str| IngredientError::AmountParseError {
            input: input.to_string(),
            reason: reason.to_string(),
        };
        let mp = MeasurementParser::new(&self.units, MeasurementMode::IngredientList);
        match mp.parse_measurement_list(input.trim()) {
            Ok((rest, measures)) if rest.trim().is_empty() => match measures.as_slice() {
                [measure] if *measure.unit() == Unit::Whole => Ok(measure.clone()),
                [_] => Err(error("a quantity takes no unit")),
                _ => Err(error("expected a single quantity")),
            },
            Ok(_) => Err(error("unexpected text after the quantity")),
            Err(_) => Err(error("no recognizable quantity found")),
        }
    }

    #[tracing::instrument(name = "parse_amount", level = "trace", skip_all)]
    pub fn parse_amount(&self, input: &str) -> IngredientResult<Vec<Measure>> {
        let mp = MeasurementParser::new(&self.units, MeasurementMode::IngredientList);
        match mp.parse_measurement_list(input) {
            Ok((_, measurements)) => Ok(measurements),
            Err(e) => Err(IngredientError::AmountParseError {
                input: input.to_string(),
                reason: match e {
                    nom::Err::Incomplete(_) => "incomplete input".to_string(),
                    nom::Err::Error(_) | nom::Err::Failure(_) => {
                        "no recognizable measurement found".to_string()
                    }
                },
            }),
        }
    }
}

#[cfg(test)]
mod review_reason_tests {
    use super::*;

    #[test]
    fn parse_quantity_accepts_bare_numbers_fractions_ranges_and_rejects_units_or_trailing_text() {
        assert_eq!(parse_quantity("1 1/2").map(|m| m.value()).ok(), Some(1.5));
        assert_eq!(
            parse_quantity(" ⅓ ").map(|m| m.value()).ok(),
            Some(1.0 / 3.0)
        );
        assert_eq!(
            parse_quantity("2-3")
                .map(|m| (m.value(), m.upper_value()))
                .ok(),
            Some((2.0, Some(3.0)))
        );
        assert!(parse_quantity("2 cups").is_err());
        assert!(parse_quantity("2 x").is_err());
        assert!(parse_quantity("").is_err());
        assert!(parse_quantity("1 / 2 3").is_err());
    }

    #[test]
    fn clean_parse_has_no_review_reasons() {
        assert!(
            from_str("2 cups flour")
                .parse_notes
                .review_reasons()
                .is_empty()
        );
    }

    #[test]
    fn unparsed_digit_is_reported() {
        let notes = from_str("mystery 5 xyz qqq").parse_notes;
        assert!(notes.unparsed_digit);
        assert_eq!(notes.review_reasons(), [ReviewReason::UnparsedDigit]);
    }

    /// Both notes set: the reasons come back in report order, fallback first.
    #[test]
    fn reasons_are_ordered_fallback_then_digit() {
        let notes = ParseNotes {
            confidence: Confidence::Low,
            fell_back: true,
            unparsed_digit: true,
            ..Default::default()
        };
        assert_eq!(
            notes.review_reasons(),
            [ReviewReason::FellBack, ReviewReason::UnparsedDigit]
        );
    }

    /// The tag is what a caller branches on, the Display string what it shows.
    /// Both are part of the contract.
    #[test]
    fn tag_and_message_are_the_published_pair() {
        assert_eq!(ReviewReason::FellBack.tag(), "fell_back");
        assert_eq!(ReviewReason::UnparsedDigit.tag(), "unparsed_digit");
        assert_eq!(
            ReviewReason::FellBack.to_string(),
            "fell back to a name-only ingredient"
        );
        assert_eq!(
            ReviewReason::UnparsedDigit.to_string(),
            "contains a digit that produced no measure (likely missed quantity)"
        );
    }
}
