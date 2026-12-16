//! Structured recipe yield parser (`"Makes 12 pancakes"`, `"Serves 4-6"`,
//! `"Makes 2 cups (480 g), serves 8"`).
//!
//! Unlike v1 yield parsing (which erased count nouns like `"pancakes"` to
//! `"whole"`), [`parse_yield`] preserves singular count nouns with explicit
//! [`YieldUnitKind`], supports ranges (`upper_value` / [`ServingsRange`]), and
//! captures multi-equivalent yields.

use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::parser::{MeasurementMode, MeasurementParser};
use crate::unit::{Measure, MeasureKind, Unit, convert_with_fallback, make_graph, singular};

/// The unit of one complete run of a recipe: the node every declared yield
/// maps onto in [`yield_mappings`], and the unit [`yield_ratio`] answers in.
///
/// It is distinct from [`Unit::Batch`] because a recipe can declare its yield
/// in batches (`"Makes 2 batches"`), in which case one batch is half a run.
/// The spelling is two words so no parsed amount can produce it.
pub const FULL_RECIPE_UNIT: &str = "full recipe";

/// Conversion mappings that tie a recipe's declared yields to
/// [`FULL_RECIPE_UNIT`]: `(yield, 1 full recipe)` for each yield with a
/// positive, finite value, plus `(1 batch, 1 full recipe)` unless a yield is
/// itself in batches, so `"1 batch"` / `"½ recipe"` always denominates.
///
/// Feed these into a graph alongside per-run mappings (the run's cost, weight,
/// or nutrients, keyed on `1 full recipe`) to convert a parent recipe's amount
/// of a sub-recipe through its yield. [`yield_ratio`] is the yield-only case.
pub fn yield_mappings(yields: &[Measure]) -> Vec<(Measure, Measure)> {
    let full_recipe = Measure::new(FULL_RECIPE_UNIT, 1.0);
    let usable = yields
        .iter()
        .filter(|measure| measure.value().is_finite() && measure.value() > 0.0);
    let mut mappings: Vec<(Measure, Measure)> = usable
        .map(|measure| (measure.clone(), full_recipe.clone()))
        .collect();
    if !mappings
        .iter()
        .any(|(measure, _)| measure.unit().normalize() == Unit::Batch)
    {
        mappings.push((Measure::new("batch", 1.0), full_recipe));
    }
    mappings
}

/// How many complete runs of a recipe `amounts` represent, given the recipe's
/// equivalent declared `yields` (`"8 servings"`, `"1.5 kg"`, `"2 batches"`).
///
/// Built-in unit conversion does the rest: `300 g` of a `1.5 kg` yield is 0.2,
/// `1 quart` of an `8 cup` yield is 0.5, `2 servings` of `8 servings` is 0.25,
/// and a written `"1 batch"` or `"½ recipe"` is a fraction of one run even with
/// no declared yield. Ranges propagate in either position. The amounts are
/// tried canonical-first ([`convert_with_fallback`]), and the answer is
/// [`FULL_RECIPE_UNIT`]s, or `None` when no amount reaches a yield or the result
/// is not positive and finite.
///
/// ```
/// use ingredient::unit::Measure;
/// use ingredient::yield_ratio;
///
/// let ratio = |yields: &[Measure], amount: Measure| {
///     yield_ratio(yields, &[amount]).map(|runs| runs.value())
/// };
/// assert_eq!(ratio(&[Measure::new("kg", 1.5)], Measure::new("g", 300.0)), Some(0.2));
/// assert_eq!(
///     ratio(&[Measure::new("servings", 8.0), Measure::new("kg", 1.0)], Measure::new("g", 250.0)),
///     Some(0.25),
/// );
/// assert_eq!(ratio(&[Measure::new("batches", 2.0)], Measure::new("batch", 1.0)), Some(0.5));
/// assert_eq!(ratio(&[], Measure::new("recipe", 0.5)), Some(0.5));
/// assert_eq!(ratio(&[Measure::new("cup", 4.0)], Measure::new("ladle", 1.0)), None);
/// ```
pub fn yield_ratio(yields: &[Measure], amounts: &[Measure]) -> Option<Measure> {
    let graph = make_graph(&yield_mappings(yields));
    convert_with_fallback(
        amounts,
        &graph,
        MeasureKind::Other(FULL_RECIPE_UNIT.to_string()),
    )
    .filter(|runs| runs.value().is_finite() && runs.value() > 0.0)
}

/// Semantic category of a [`YieldAmount`] unit.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[cfg_attr(feature = "wasm", derive(tsify_next::Tsify))]
#[serde(rename_all = "snake_case")]
pub enum YieldUnitKind {
    Serving,
    Count,
    Weight,
    Volume,
    Batch,
    Other,
}

/// One equivalent yield measurement (e.g. `12 pancake`, `2 cup`, `480 g`, `4-6 serving`).
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[cfg_attr(feature = "wasm", derive(tsify_next::Tsify))]
pub struct YieldAmount {
    pub value: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upper_value: Option<f64>,
    pub unit: String,
    pub unit_kind: YieldUnitKind,
}

impl YieldAmount {
    /// Format this yield scaled by `factor`, pluralizing countable nouns above
    /// 1 while preserving the authored unit spelling (so aliases such as
    /// `"recipe"`, `"quantity"`, `"calories"`, `"grams"`, or `"ounces"` are not
    /// collapsed to canonical unit codes) and keeping abbreviations (`"g"`,
    /// `"ml"`, `"oz"`, `"fl oz"`) invariant.
    pub fn format_scaled(&self, factor: f64) -> String {
        let value = self.value * factor;
        let upper = self.upper_value.map(|u| u * factor);
        let qty = match upper {
            Some(upper) => format!(
                "{}-{}",
                crate::util::format_quantity(value),
                crate::util::format_quantity(upper),
            ),
            None => crate::util::format_quantity(value),
        };
        let unit = crate::unit::core::format_unit_label(&self.unit, upper.unwrap_or(value));
        if unit.is_empty() {
            qty
        } else {
            format!("{qty} {unit}")
        }
    }
}

/// Integer servings count or range (e.g. `"Serves 4-6"` -> `min: 4, max: Some(6)`).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[cfg_attr(feature = "wasm", derive(tsify_next::Tsify))]
pub struct ServingsRange {
    pub min: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<u32>,
}

/// Structured recipe yield parsed from a raw yield string.
#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[cfg_attr(feature = "wasm", derive(tsify_next::Tsify))]
pub struct ParsedRecipeYield {
    pub raw: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub equivalents: Vec<YieldAmount>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub servings: Option<ServingsRange>,
}

/// Parse a recipe yield string such as `"Makes 12 pancakes"`, `"Serves 4-6"`,
/// or `"Makes 2 cups (480 g), serves 8"` into a [`ParsedRecipeYield`].
///
/// Returns `None` if no numeric yield can be extracted.
pub fn parse_yield(input: &str) -> Option<ParsedRecipeYield> {
    let raw = input.trim();
    if raw.is_empty() {
        return None;
    }

    let mut equivalents: Vec<YieldAmount> = Vec::new();
    let mut servings: Option<ServingsRange> = None;

    for clause in split_yield_clauses(raw) {
        let clause = clause.trim();
        if clause.is_empty() {
            continue;
        }
        parse_yield_clause(clause, &mut equivalents, &mut servings);
    }

    if equivalents.is_empty() && servings.is_none() {
        return None;
    }

    Some(ParsedRecipeYield {
        raw: raw.to_string(),
        equivalents,
        servings,
    })
}

/// Split top-level `,` / `;` / `|` clauses (never splitting inside parens or
/// inside numeric commas like `1,000` or `1,5`).
fn split_yield_clauses(input: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let bytes = input.as_bytes();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            b';' | b'|' if depth == 0 => {
                out.push(&input[start..i]);
                start = i + 1;
            }
            b',' if depth == 0 => {
                let numeric_comma = i > 0
                    && bytes[i - 1].is_ascii_digit()
                    && bytes.get(i + 1).is_some_and(u8::is_ascii_digit);
                if !numeric_comma {
                    out.push(&input[start..i]);
                    start = i + 1;
                }
            }
            _ => {}
        }
    }
    out.push(&input[start..]);
    out
}

fn parse_yield_clause(
    clause: &str,
    equivalents: &mut Vec<YieldAmount>,
    servings: &mut Option<ServingsRange>,
) {
    let lower = clause.to_ascii_lowercase();
    let clause_implies_servings = lower.contains("serv")
        || lower.contains("portion")
        || lower.contains("people")
        || lower.contains("person");

    // Extract any parenthesized equivalent amounts first (e.g. "(480 g)", "(about 2 cups)"),
    // leaving descriptive parens like "(9-inch)" out of equivalents.
    let mut paren_equivalents: Vec<YieldAmount> = Vec::new();
    let stripped = strip_and_collect_yield_parens(clause, &mut paren_equivalents);

    // Strip leading yield verbs & approximation qualifiers.
    let after_lead = strip_yield_prefix(&stripped);

    // Find the start of the numeric quantity (digit, vulgar fraction, or spelled number).
    let qty_slice = find_quantity_slice(after_lead);

    if let Some(qty_text) = qty_slice {
        let mp = MeasurementParser::new(
            crate::DEFAULT_PARSER.units(),
            MeasurementMode::IngredientList,
        );
        if let Ok((rest, measure)) = mp.parse_single_measurement(qty_text) {
            let mut value = measure.value();
            let mut upper_value = measure.upper_value();
            let mut rest = rest.trim();

            // Handle "2 dozen cookies" where `2` parsed as Whole and `dozen` follows.
            if *measure.unit() == Unit::Whole
                && let Some(after_dozen) = strip_word_ci(rest, "dozen")
            {
                value *= 12.0;
                upper_value = upper_value.map(|u| u * 12.0);
                rest = after_dozen.trim();
            }

            let (unit_str, unit_kind) =
                classify_yield_unit(measure.unit(), rest, clause_implies_servings);

            if unit_kind == YieldUnitKind::Serving && servings.is_none() {
                *servings = servings_range_from_f64(value, upper_value);
            }

            push_unique_yield(
                equivalents,
                YieldAmount {
                    value,
                    upper_value,
                    unit: unit_str,
                    unit_kind,
                },
            );
        }
    }

    for equiv in paren_equivalents {
        if equiv.unit_kind == YieldUnitKind::Serving && servings.is_none() {
            *servings = servings_range_from_f64(equiv.value, equiv.upper_value);
        }
        push_unique_yield(equivalents, equiv);
    }
}

fn push_unique_yield(equivalents: &mut Vec<YieldAmount>, item: YieldAmount) {
    if !equivalents.contains(&item) {
        equivalents.push(item);
    }
}

fn strip_and_collect_yield_parens(clause: &str, out: &mut Vec<YieldAmount>) -> String {
    let mp = MeasurementParser::new(
        crate::DEFAULT_PARSER.units(),
        MeasurementMode::IngredientList,
    );
    let mut cleaned = String::with_capacity(clause.len());
    let mut cursor = 0usize;
    for span in crate::parser::paren::spans(clause) {
        cleaned.push_str(&clause[cursor..span.range.start]);
        let inner = span.inner.trim();
        let inner_trimmed = strip_yield_prefix(inner);
        // Skip descriptive dimensions like "(9-inch)" or "(23 cm)" — they describe
        // pan size, not total yield weight/volume.
        if !crate::parser::paren::is_descriptive(inner)
            && let Ok((rest, measures)) = mp.parse_measurement_list(inner_trimmed)
        {
            let rest = rest.trim();
            let implies_serv = inner.to_ascii_lowercase().contains("serv");
            for m in measures {
                let (unit, unit_kind) = classify_yield_unit(m.unit(), rest, implies_serv);
                // Only hoist paren measurements that carry a real unit or explicit serving.
                if unit_kind != YieldUnitKind::Other || !rest.is_empty() {
                    out.push(YieldAmount {
                        value: m.value(),
                        upper_value: m.upper_value(),
                        unit,
                        unit_kind,
                    });
                }
            }
        }
        cursor = span.range.end;
    }
    cleaned.push_str(&clause[cursor..]);
    cleaned
}

fn strip_yield_prefix(input: &str) -> &str {
    const PREFIXES: &[&str] = &[
        "yield:",
        "yields:",
        "yields",
        "yield",
        "makes:",
        "makes",
        "serves:",
        "serves",
        "servings:",
        "serving:",
        "enough for",
        "about",
        "approximately",
        "approx.",
        "approx",
        "roughly",
        "around",
        "for",
    ];
    let mut rest = input.trim();
    loop {
        let mut changed = false;
        for &prefix in PREFIXES {
            if let Some(after) = strip_prefix_word_ci(rest, prefix) {
                rest = after.trim_start();
                changed = true;
                break;
            }
        }
        if !changed {
            break;
        }
    }
    rest
}

fn strip_prefix_word_ci<'a>(input: &'a str, prefix: &str) -> Option<&'a str> {
    let head = input.get(..prefix.len())?;
    if !head.eq_ignore_ascii_case(prefix) {
        return None;
    }
    let tail = &input[prefix.len()..];
    if prefix.ends_with(':')
        || tail.is_empty()
        || tail.starts_with(char::is_whitespace)
        || tail.starts_with(':')
    {
        Some(tail.trim_start_matches(':'))
    } else {
        None
    }
}

fn strip_word_ci<'a>(input: &'a str, word: &str) -> Option<&'a str> {
    let head = input.get(..word.len())?;
    if !head.eq_ignore_ascii_case(word) {
        return None;
    }
    let tail = &input[word.len()..];
    if tail.is_empty() || tail.starts_with(char::is_whitespace) {
        Some(tail)
    } else {
        None
    }
}

fn find_quantity_slice(input: &str) -> Option<&str> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    // Try start directly (handles digits, vulgar fractions, "one", "a dozen", etc.)
    if starts_with_yield_number(trimmed) {
        return Some(trimmed);
    }
    // Otherwise scan for first digit or vulgar fraction.
    trimmed
        .char_indices()
        .find(|(_, c)| c.is_ascii_digit() || crate::fraction::is_vulgar(*c))
        .map(|(i, _)| &trimmed[i..])
}

fn starts_with_yield_number(s: &str) -> bool {
    if s.chars()
        .next()
        .is_some_and(|c| c.is_ascii_digit() || crate::fraction::is_vulgar(c))
    {
        return true;
    }
    // Reject indefinite phrases like "a lot" / "a couple" / "a bunch" that are
    // not quantitative yields.
    let lower = s.to_ascii_lowercase();
    if lower.starts_with("a lot") || lower.starts_with("a bunch") {
        return false;
    }
    crate::parser::text_number(s).is_ok()
}

fn classify_yield_unit(
    parsed_unit: &Unit,
    trailing: &str,
    clause_implies_servings: bool,
) -> (String, YieldUnitKind) {
    match parsed_unit {
        u if matches!(u.kind(), MeasureKind::Weight) => {
            (u.to_str().into_owned(), YieldUnitKind::Weight)
        }
        u if matches!(u.kind(), MeasureKind::Volume) => {
            (u.to_str().into_owned(), YieldUnitKind::Volume)
        }
        Unit::Batch => ("batch".to_string(), YieldUnitKind::Batch),
        Unit::Other(custom) => {
            let norm = singular(custom).into_owned();
            if is_serving_noun(&norm) {
                ("serving".to_string(), YieldUnitKind::Serving)
            } else if norm == "batch" || norm == "recipe" || norm == "quantity" {
                ("batch".to_string(), YieldUnitKind::Batch)
            } else {
                (norm, YieldUnitKind::Count)
            }
        }
        Unit::Whole | Unit::Each => {
            // Look at the trailing words after the number! NEVER erase a real
            // count noun like "pancakes" or "cookies" to "whole".
            if let Some((noun, kind)) = extract_count_noun(trailing) {
                return (noun, kind);
            }
            // No trailing noun: if the clause said "Serves 4-6" or it was a bare
            // number ("12" / "4"), treat as servings.
            let _ = clause_implies_servings;
            ("serving".to_string(), YieldUnitKind::Serving)
        }
        other => (other.to_str().into_owned(), YieldUnitKind::Other),
    }
}

fn is_serving_noun(word: &str) -> bool {
    matches!(word, "serving" | "portion" | "person" | "people" | "guest")
}

/// Extract a singular count noun (or serving/batch/weight/volume unit) from the
/// trailing words after a bare count in a yield string.
///
/// Examples:
/// - `"pancakes"` -> `Some(("pancake", Count))`
/// - `"large cookies"` -> `Some(("cookie", Count))`
/// - `"chocolate chip cookies"` -> `Some(("cookie", Count))`
/// - `"servings"` -> `Some(("serving", Serving))`
/// - `"batches"` -> `Some(("batch", Batch))`
/// - `"pie"` -> `Some(("pie", Count))`
fn extract_count_noun(trailing: &str) -> Option<(String, YieldUnitKind)> {
    let words: Vec<&str> = trailing
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric() && c != '-'))
        .filter(|w| !w.is_empty())
        .collect();
    if words.is_empty() {
        return None;
    }

    // Stop before prepositions/clauses like "of ...", "for ...", "with ...", "to ..."
    let mut noun_words: Vec<&str> = Vec::new();
    for w in words {
        let lower = w.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "of" | "for" | "with" | "to" | "as" | "if" | "or" | "and" | "depending" | "about"
        ) {
            break;
        }
        // Skip leading size/quality adjectives before the count noun ("large", "medium", "small", "generous", "mini")
        if noun_words.is_empty()
            && matches!(
                lower.as_str(),
                "small"
                    | "medium"
                    | "large"
                    | "big"
                    | "mini"
                    | "tiny"
                    | "jumbo"
                    | "generous"
                    | "heaping"
                    | "standard"
                    | "regular"
                    | "thick"
                    | "thin"
            )
        {
            continue;
        }
        noun_words.push(w);
    }

    let head = *noun_words.last()?;
    let norm = singular(head).into_owned();
    if norm.is_empty() {
        return None;
    }
    if is_serving_noun(&norm) {
        return Some(("serving".to_string(), YieldUnitKind::Serving));
    }
    if let Ok(unit) = Unit::from_str(&norm) {
        match unit.kind() {
            MeasureKind::Weight => {
                return Some((unit.to_str().into_owned(), YieldUnitKind::Weight));
            }
            MeasureKind::Volume => {
                return Some((unit.to_str().into_owned(), YieldUnitKind::Volume));
            }
            _ if unit == Unit::Batch => return Some(("batch".to_string(), YieldUnitKind::Batch)),
            _ => {}
        }
    }
    Some((norm, YieldUnitKind::Count))
}

fn servings_range_from_f64(value: f64, upper: Option<f64>) -> Option<ServingsRange> {
    let min = to_serving_u32(value)?;
    let max = upper.and_then(to_serving_u32).filter(|&u| u > min);
    Some(ServingsRange { min, max })
}

fn to_serving_u32(v: f64) -> Option<u32> {
    (v.is_finite() && (0.0..100_000.0).contains(&v) && v >= 1.0).then_some(v.round() as u32)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn runs(yields: &[Measure], amounts: &[Measure]) -> Option<(f64, Option<f64>)> {
        yield_ratio(yields, amounts).map(|m| (m.value(), m.upper_value()))
    }

    #[test]
    fn yield_ratio_scales_through_unit_conversion() {
        let cup = |v| Measure::new("cup", v);
        assert_eq!(runs(&[cup(4.0)], &[cup(2.0)]), Some((0.5, None)));
        assert_eq!(
            runs(&[cup(8.0)], &[Measure::new("quart", 1.0)]),
            Some((0.5, None))
        );
        assert_eq!(
            runs(
                &[Measure::new("servings", 8.0)],
                &[Measure::new("serving", 2.0)]
            ),
            Some((0.25, None))
        );
        // A ranged yield makes a ranged answer, and so does a ranged amount.
        assert_eq!(
            runs(
                &[Measure::with_range("servings", 4.0, 8.0)],
                &[Measure::new("serving", 2.0)]
            ),
            Some((0.25, Some(0.5)))
        );
        assert_eq!(
            runs(&[cup(4.0)], &[Measure::with_range("cup", 1.0, 2.0)]),
            Some((0.25, Some(0.5)))
        );
    }

    #[test]
    fn yield_ratio_batches_and_unusable_yields() {
        // No usable yield: a batch amount still denominates; anything else cannot.
        for unusable in [
            vec![],
            vec![Measure::new("cup", 0.0)],
            vec![Measure::new("cup", f64::NAN)],
        ] {
            assert_eq!(
                runs(&unusable, &[Measure::new("batch", 2.0)]),
                Some((2.0, None))
            );
            assert_eq!(runs(&unusable, &[Measure::new("cup", 2.0)]), None);
        }
        // A declared batch yield replaces the implicit 1 batch = 1 run.
        assert_eq!(
            runs(
                &[Measure::new("batches", 2.0)],
                &[Measure::new("batch", 1.0)]
            ),
            Some((0.5, None))
        );
        assert_eq!(
            runs(
                &[Measure::new("servings", 8.0)],
                &[Measure::new("g", 200.0)]
            ),
            None
        );
        assert_eq!(
            runs(&[Measure::new("cup", 4.0)], &[Measure::new("batch", 0.0)]),
            None
        );
        assert_eq!(yield_mappings(&[]).len(), 1);
    }

    #[test]
    fn makes_12_pancakes_preserves_singular_count_noun() {
        let y = parse_yield("Makes 12 pancakes").unwrap();
        assert_eq!(y.raw, "Makes 12 pancakes");
        assert_eq!(y.servings, None);
        assert_eq!(
            y.equivalents,
            vec![YieldAmount {
                value: 12.0,
                upper_value: None,
                unit: "pancake".to_string(),
                unit_kind: YieldUnitKind::Count,
            }]
        );
    }

    #[test]
    fn makes_10_to_12_cookies_preserves_range_and_noun() {
        let y = parse_yield("Makes 10-12 cookies").unwrap();
        assert_eq!(y.servings, None);
        assert_eq!(
            y.equivalents,
            vec![YieldAmount {
                value: 10.0,
                upper_value: Some(12.0),
                unit: "cookie".to_string(),
                unit_kind: YieldUnitKind::Count,
            }]
        );
    }

    #[test]
    fn serves_4_to_6_parses_servings_range() {
        let y = parse_yield("Serves 4-6").unwrap();
        assert_eq!(
            y.servings,
            Some(ServingsRange {
                min: 4,
                max: Some(6),
            })
        );
        assert_eq!(
            y.equivalents,
            vec![YieldAmount {
                value: 4.0,
                upper_value: Some(6.0),
                unit: "serving".to_string(),
                unit_kind: YieldUnitKind::Serving,
            }]
        );
    }

    #[test]
    fn multi_equivalent_with_weight_and_servings() {
        let y = parse_yield("Makes 2 cups (480 g), serves 8").unwrap();
        assert_eq!(y.servings, Some(ServingsRange { min: 8, max: None }));
        assert_eq!(
            y.equivalents,
            vec![
                YieldAmount {
                    value: 2.0,
                    upper_value: None,
                    unit: "cup".to_string(),
                    unit_kind: YieldUnitKind::Volume,
                },
                YieldAmount {
                    value: 480.0,
                    upper_value: None,
                    unit: "g".to_string(),
                    unit_kind: YieldUnitKind::Weight,
                },
                YieldAmount {
                    value: 8.0,
                    upper_value: None,
                    unit: "serving".to_string(),
                    unit_kind: YieldUnitKind::Serving,
                },
            ]
        );
    }

    #[test]
    fn dozen_and_pan_size_yields() {
        let cookies = parse_yield("Makes about 2 dozen cookies").unwrap();
        assert_eq!(cookies.equivalents[0].value, 24.0);
        assert_eq!(cookies.equivalents[0].unit, "cookie");
        assert_eq!(cookies.equivalents[0].unit_kind, YieldUnitKind::Count);

        let pie = parse_yield("Makes 1 (9-inch) pie, serves 8").unwrap();
        assert_eq!(pie.equivalents[0].unit, "pie");
        assert_eq!(pie.equivalents[0].unit_kind, YieldUnitKind::Count);
        assert_eq!(pie.servings, Some(ServingsRange { min: 8, max: None }));
    }

    #[test]
    fn invalid_yield_returns_none() {
        assert_eq!(parse_yield(""), None);
        assert_eq!(parse_yield("a lot"), None);
        assert_eq!(parse_yield("Makes a small quantity"), None);
    }

    #[test]
    fn british_quantity_yield_maps_to_batch() {
        let single = parse_yield("MAKES 1 QUANTITY").unwrap();
        assert_eq!(single.servings, None);
        assert_eq!(
            single.equivalents,
            vec![YieldAmount {
                value: 1.0,
                upper_value: None,
                unit: "batch".to_string(),
                unit_kind: YieldUnitKind::Batch,
            }]
        );

        let plural = parse_yield("Makes 2 quantities").unwrap();
        assert_eq!(
            plural.equivalents,
            vec![YieldAmount {
                value: 2.0,
                upper_value: None,
                unit: "batch".to_string(),
                unit_kind: YieldUnitKind::Batch,
            }]
        );

        let with_vol = parse_yield("MAKES 1 QUANTITY (ABOUT 500ML)").unwrap();
        assert_eq!(with_vol.equivalents.len(), 2);
        assert_eq!(with_vol.equivalents[0].unit, "batch");
        assert_eq!(with_vol.equivalents[0].unit_kind, YieldUnitKind::Batch);
        assert_eq!(with_vol.equivalents[1].unit, "ml");
        assert_eq!(with_vol.equivalents[1].unit_kind, YieldUnitKind::Volume);
    }

    #[test]
    fn format_scaled_preserves_authored_unit_spelling_and_abbreviations() {
        for (value, upper, unit, factor, expected) in [
            (1.0, None, "recipe", 1.0, "1 recipe"),
            (1.0, None, "recipe", 2.0, "2 recipes"),
            (1.0, None, "quantity", 2.0, "2 quantities"),
            (1.0, None, "calories", 200.0, "200 calories"),
            (1.0, None, "calories", 1.0, "1 calorie"),
            (500.0, None, "grams", 1.0, "500 grams"),
            (1.0, None, "grams", 1.0, "1 gram"),
            (16.0, None, "ounces", 2.0, "32 ounces"),
            (500.0, None, "g", 2.0, "1000 g"),
            (250.0, None, "ml", 2.0, "500 ml"),
            (16.0, None, "oz", 2.0, "32 oz"),
            (8.0, None, "fl oz", 2.0, "16 fl oz"),
            (1.0, None, "loaf", 0.5, "½ loaf"),
            (1.0, None, "loaf", 2.0, "2 loaves"),
            (1.0, None, "candy", 2.0, "2 candies"),
            (1.0, None, "potpies", 1.0, "1 potpie"),
            (1.0, None, "potpies", 2.0, "2 potpies"),
            (2.0, Some(4.0), "serving", 2.0, "4-8 servings"),
            (2.0, None, "", 2.0, "4"),
        ] {
            let y = YieldAmount {
                value,
                upper_value: upper,
                unit: unit.to_string(),
                unit_kind: YieldUnitKind::Other,
            };
            assert_eq!(
                y.format_scaled(factor),
                expected,
                "yield ({value}, {upper:?}, {unit:?}) x {factor}"
            );
        }
    }
}
