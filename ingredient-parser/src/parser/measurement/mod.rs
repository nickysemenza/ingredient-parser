//! Measurement parsing for ingredient strings
//!
//! This module contains all the parsers for extracting measurements from ingredient
//! strings, including single measurements, ranges, and combined expressions.
//!
//! ## Rich-text mode ([`MeasurementMode`])
//!
//! The same parsers serve two modes, selected by the [`MeasurementMode`] on
//! [`MeasurementParser`]: **ingredient-list** mode (the default — "2 cups flour")
//! and **rich-text/prose** mode (measurements embedded in instructions — "cook for
//! 30 minutes"). Both share number and unit recognition. Prose leaves surrounding
//! text unconsumed instead of using ingredient-list assembly shortcuts:
//!
//! - `number::parse_number` — prose mode excludes spelled-out text numbers
//!   ("one", "a") so words like "a pinch" or "one more" aren't read as counts.
//! - `single::rejected_in_rich_text` — prose mode rejects step numbers
//!   ("1. Bring…"); dimensions such as "1-inch piece" remain Measures.
//! - `parse_prose_measurement` — leaves list separators and parentheses as prose.
//! - `single::leading_qualifier` / `trailing_prose` — retain surrounding text.
//! - `single::parse_unit_only` — disabled entirely in prose (a bare unit like
//!   "cup" in prose is a noun, not "1 cup"); only fires in ingredient-list mode.
//!
//! (Secondary-amount extraction in `refine` deliberately parses its parenthetical
//! in ingredient-list mode regardless — "(about 2 cups)" is always a quantity.)

mod composite;
pub(crate) mod guards;
mod number;
mod range;
pub(crate) mod single;

use std::collections::HashSet;

use nom::{Parser, branch::alt, bytes::complete::tag, error::context, multi::separated_list1};

use crate::parser::Res;
use crate::quantity::AmountExpr;
use crate::traced_parser;
use crate::unit::Measure;

/// Shared test fixture data for the measurement submodules' co-located tests.
#[cfg(test)]
pub(crate) mod test_support {
    use std::collections::HashSet;

    /// The unit set used across measurement tests.
    pub(crate) fn units() -> HashSet<String> {
        [
            "cup",
            "cups",
            "tbsp",
            "tsp",
            "gram",
            "grams",
            "g",
            "whole",
            "lb",
            "oz",
            "ml",
            "tablespoon",
            "tablespoons",
            "teaspoon",
            "teaspoons",
            "slice",
            "slices",
            "ounce",
            "ounces",
            "piece",
            "pieces",
            "can",
            "cans",
        ]
        .iter()
        .map(|&s| s.to_string())
        .collect()
    }
}

/// Default unit for amounts without a specified unit (e.g., "2 eggs")
pub(super) const DEFAULT_UNIT: &str = "whole";

/// Which input the measurement parsers are reading, selecting the mode-specific
/// rejections described in the module docs. Replaces a bare `bool` so call sites
/// read as `MeasurementMode::RichText` rather than an unlabeled `true`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum MeasurementMode {
    /// Ingredient-list lines ("2 cups flour") — the default, most permissive mode.
    IngredientList,
    /// Measurements embedded in prose/instructions ("cook for 30 minutes").
    RichText,
}

/// Parser for extracting measurements from ingredient strings
///
/// This struct holds configuration for parsing measurements, including
/// the set of recognized units and which [`MeasurementMode`] is active.
pub(crate) struct MeasurementParser<'a> {
    pub units: &'a HashSet<String>,
    pub mode: MeasurementMode,
}

impl<'a> MeasurementParser<'a> {
    /// Create a new measurement parser with the given configuration
    pub fn new(units: &'a HashSet<String>, mode: MeasurementMode) -> Self {
        Self { units, mode }
    }

    /// Recognize one Measure expression in prose. Ingredient-list separators,
    /// parentheses and assembly shortcuts are prose here, so they stay with the
    /// caller. Cross-unit ranges still belong to a single Measure expression.
    pub(crate) fn parse_prose_measurement<'b>(&self, input: &'b str) -> Res<&'b str, Vec<Measure>> {
        alt((
            |i| self.parse_cross_unit_range(i),
            nom::combinator::map_opt(|i| self.parse_range_with_units(i), |m| m.map(|m| vec![m])),
            |i| {
                self.parse_single_measurement(i)
                    .map(|(rest, m)| (rest, vec![m]))
            },
        ))
        .parse(input)
    }

    /// Parse a list of structured [`AmountExpr`] equivalents separated by
    /// `/`, `|`, `;`, `, `, `×`, or whitespace.
    #[tracing::instrument(name = "many_amount", level = "trace", skip_all)]
    pub(crate) fn parse_amount_expr_list<'b>(
        &self,
        input: &'b str,
    ) -> Res<&'b str, Vec<AmountExpr>> {
        let amount_separators = alt((
            tag("; "),
            tag(" / "),
            tag(" /"),
            tag("/ "),
            tag(" | "),
            tag(" × "),
            tag("× "),
            tag("/"),
            tag(", "),
            tag(" "),
        ));

        let amount_parsers = alt((
            // "1 cup plus 2 tbsp" -> one additive AmountExpr with 2+ terms
            |input| {
                self.parse_plus_amount_expr(input)
                    .map(|(next, expr)| (next, vec![expr]))
            },
            // Cross-unit range "2 tsp to 2 tbsp" -> [2 tsp, 2 tbsp]
            |input| {
                self.parse_cross_unit_range(input).map(|(next, measures)| {
                    (next, measures.into_iter().map(AmountExpr::single).collect())
                })
            },
            // Same-unit range: "2-3 cups" or "1 to 2 tbsp"
            |input| {
                self.parse_range_with_units(input)
                    .map(|(next, opt_measure)| {
                        (
                            next,
                            opt_measure.map_or_else(Vec::new, |m| vec![AmountExpr::single(m)]),
                        )
                    })
            },
            // "2 (14.5 oz) cans" -> [AmountExpr::with_per_unit(2 can, 14.5 oz)]
            |input| self.parse_count_with_parenthetical_size_expr(input),
            // Parenthesized equivalents like "(1 cup)"
            |input| self.parse_parenthesized_amount_exprs(input),
            // Single measurement like "2 cups"
            |input| {
                self.parse_single_measurement(input)
                    .map(|(next, measure)| (next, vec![AmountExpr::single(measure)]))
            },
            // Implicit count of 1 on an addon unit, like "pinch of salt"
            |input| {
                self.parse_unit_only(input)
                    .map(|(next, measure)| (next, vec![AmountExpr::single(measure)]))
            },
        ));

        traced_parser!(
            "measurement_list",
            input,
            context(
                "measurement_list",
                separated_list1(amount_separators, amount_parsers),
            )
            .parse(input)
            .map(|(next_input, expr_lists)| {
                (
                    next_input,
                    expr_lists
                        .into_iter()
                        .flatten()
                        .collect::<Vec<AmountExpr>>(),
                )
            }),
            |exprs: &Vec<AmountExpr>| exprs
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", "),
            "no measurements found"
        )
    }

    /// Parse a list of measurements, flattening structured [`AmountExpr`]s into
    /// their resolved effective [`Measure`]s.
    pub fn parse_measurement_list<'b>(&self, input: &'b str) -> Res<&'b str, Vec<Measure>> {
        self.parse_amount_expr_list(input).map(|(rest, exprs)| {
            let mut out = Vec::new();
            for expr in exprs {
                for m in expr.effective_measures() {
                    if !out.contains(&m) {
                        out.push(m);
                    }
                }
            }
            (rest, out)
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::test_support::units;
    use super::*;
    use crate::{
        IngredientParser,
        rich_text::{Chunk, RichParser},
        unit::Measure,
    };
    use rstest::{fixture, rstest};

    #[fixture]
    fn units_fx() -> HashSet<String> {
        units()
    }

    #[rstest]
    fn test_measurement_parser(units_fx: HashSet<String>) {
        let parser = MeasurementParser::new(&units_fx, MeasurementMode::IngredientList);
        let result = parser.parse_measurement_list("2 cups");
        assert!(result.is_ok());
        let (remaining, measures) = result.unwrap();
        assert_eq!(remaining, "");
        assert_eq!(measures.len(), 1);
    }

    #[rstest]
    #[case::hyphen("2-3 cups")]
    #[case::to("2 to 3 cups")]
    #[case::through("2 through 3 cups")]
    #[case::or("2 or 3 cups")]
    fn test_range_formats(units_fx: HashSet<String>, #[case] input: &str) {
        let parser = MeasurementParser::new(&units_fx, MeasurementMode::IngredientList);
        let result = parser.parse_measurement_list(input);
        assert!(result.is_ok(), "Failed to parse: {input}");
        let (_, measures) = result.unwrap();
        assert!(!measures.is_empty());
    }

    #[rstest]
    #[case::lower("2 to 3 tablespoons")]
    #[case::upper("2 TO 3 tablespoons")]
    #[case::mixed("2 tO 3 tablespoons")]
    #[case::upper_line("2 TO 3 TABLESPOONS")]
    fn test_parse_amount_range_connectors_ignore_case(#[case] input: &str) {
        assert_eq!(
            IngredientParser::new().parse_amount(input).unwrap(),
            vec![Measure::with_range("tablespoons", 2.0, 3.0)]
        );
    }

    #[rstest]
    #[case::lower("Add 2 to 3 tablespoons water.")]
    #[case::upper("Add 2 TO 3 tablespoons water.")]
    #[case::upper_line("Add 2 TO 3 TABLESPOONS WATER.")]
    fn test_rich_range_connectors_ignore_case(#[case] input: &str) {
        let chunks = RichParser::default().parse(input).unwrap();
        assert!(matches!(
            chunks.as_slice(),
            [Chunk::Text(before), Chunk::Measure(measures), Chunk::Text(after)]
                if before == "Add "
                    && measures == &vec![Measure::with_range("tablespoons", 2.0, 3.0)]
                    && (after == " water." || after == " WATER.")
        ));
    }

    #[rstest]
    #[case::semicolon("2 cups; 1 tbsp", 2)]
    #[case::slash("1 cup / 240 ml", 2)]
    #[case::comma("1 cup, 2 tbsp", 2)]
    #[case::pipe("150 grams | 1 cup", 2)]
    #[case::multiplication_sign("1 × 400 grams", 2)]
    fn test_measurement_list_separators(
        units_fx: HashSet<String>,
        #[case] input: &str,
        #[case] expected_count: usize,
    ) {
        let parser = MeasurementParser::new(&units_fx, MeasurementMode::IngredientList);
        let result = parser.parse_measurement_list(input);
        assert!(result.is_ok());
        let (_, measures) = result.unwrap();
        assert_eq!(measures.len(), expected_count);
    }

    #[rstest]
    #[case::step_number("1 Bring a pot of water to a boil.")]
    #[case::numbered_instruction("2 Set out 4 ramen bowls.")]
    fn test_step_numbers_not_parsed_as_measurements(
        units_fx: HashSet<String>,
        #[case] input: &str,
    ) {
        let parser = MeasurementParser::new(&units_fx, MeasurementMode::RichText);
        assert!(parser.parse_measurement_list(input).is_err());
    }
}
