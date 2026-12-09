//! Composite measurement parsing (plus expressions, parenthesized amounts)

use nom::{
    Parser,
    branch::alt,
    bytes::complete::{tag, tag_no_case, take_till},
    character::complete::{char, space0, space1},
    combinator::verify,
    error::{ParseError, context},
    multi::many1,
    sequence::delimited,
};
use nom_language::error::VerboseError;

use crate::parser::Res;
use crate::quantity::{AmountExpr, QuantityTerm};
use crate::traced_parser;
use crate::unit::Measure;

use super::guards::find_matching_paren;
use super::{DEFAULT_UNIT, MeasurementParser};

use crate::parser::vocab::CONTAINER_NOUNS;

fn after_container(input: &str) -> &str {
    if input
        .get(..3)
        .is_some_and(|s| s.eq_ignore_ascii_case("of "))
    {
        input[3..].trim_start()
    } else {
        input
    }
}

impl<'a> MeasurementParser<'a> {
    pub(crate) fn is_container_unit(&self, word: &str) -> bool {
        CONTAINER_NOUNS.contains(&word.to_ascii_lowercase().as_str())
            || crate::unit::is_addon_unit(self.units, word)
    }
    /// Parse structured amount expressions enclosed in matching delimiters.
    fn parse_delimited_amount_exprs<'b>(
        &self,
        input: &'b str,
        open: char,
        close: char,
        name: &'static str,
    ) -> Res<&'b str, Vec<AmountExpr>> {
        traced_parser!(
            name,
            input,
            context(
                name,
                // The close arm tolerates a *space-separated, digit-free*
                // descriptive tail before ')': "(8 ounces by weight)" parses
                // "8 ounces" and discards " by weight" rather than failing the
                // whole delimited parse (which would abort the entire line). Two
                // load-bearing guards keep real content from being silently eaten:
                //   - the space requirement keeps "(70% cacao)" failing here (the
                //     "%" abuts the bare "70", which must stay a modifier, not
                //     become a unitless amount);
                //   - the digit-free requirement keeps a quantity clause like
                //     "(2 sticks minus 1 tablespoon)" failing here so it stays a
                //     modifier instead of collapsing to just "2 sticks".
                // Only a wordy descriptor ("by weight"/"by volume"/"packed") drops.
                delimited(
                    char(open),
                    |a| self.parse_amount_expr_list(a),
                    alt((
                        char(close).map(|_| ()),
                        (
                            space1,
                            verify(take_till(|c: char| c == close), |s: &str| {
                                !s.chars().any(|c| c.is_ascii_digit())
                            }),
                            char(close),
                        )
                            .map(|_| ()),
                    )),
                ),
            )
            .parse(input),
            |exprs: &Vec<AmountExpr>| exprs
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", "),
            "no delimited amounts"
        )
    }

    /// Parse structured amount expressions enclosed in parentheses: `(1 cup)`.
    pub(crate) fn parse_parenthesized_amount_exprs<'b>(
        &self,
        input: &'b str,
    ) -> Res<&'b str, Vec<AmountExpr>> {
        self.parse_delimited_amount_exprs(input, '(', ')', "parenthesized_amounts")
    }

    /// Parse structured amount expressions enclosed in square brackets: `[56 G]`.
    pub(crate) fn parse_bracketed_amount_exprs<'b>(
        &self,
        input: &'b str,
    ) -> Res<&'b str, Vec<AmountExpr>> {
        self.parse_delimited_amount_exprs(input, '[', ']', "bracketed_amounts")
    }

    /// Parse measurements enclosed in parentheses: (1 cup)
    pub(crate) fn parse_parenthesized_amounts<'b>(
        &self,
        input: &'b str,
    ) -> Res<&'b str, Vec<Measure>> {
        self.parse_parenthesized_amount_exprs(input)
            .map(|(rest, exprs)| {
                (
                    rest,
                    exprs
                        .into_iter()
                        .flat_map(|e| e.effective_measures())
                        .collect(),
                )
            })
    }

    /// Parse "`<count> (<size>) <container>`" such as `"1 (1-ounce) piece"`,
    /// `"2 (14.5 oz) cans"`, `"2 × 200g (7oz) blocks"`, and the paren-less
    /// hyphenated form `"One 10-ounce disk"`, producing structured [`AmountExpr`]s
    /// with `QuantityTerm { measure: count_container, per_unit: Some(size) }`.
    pub(super) fn parse_count_with_parenthetical_size_expr<'b>(
        &self,
        input: &'b str,
    ) -> Res<&'b str, Vec<AmountExpr>> {
        let reject = || {
            nom::Err::Error(VerboseError::from_error_kind(
                input,
                nom::error::ErrorKind::Verify,
            ))
        };

        // Leading count, e.g. "1" or "One".
        let (rest, value) = self.parse_value(input).map_err(|_| reject())?;
        let (rest, _) = space0::<_, VerboseError<&str>>(rest).map_err(|_| reject())?;

        // Multiplication sign package separator: `"2 × 200g (7oz) blocks"` ->
        // two equivalents with per_unit sizes `200 g` and `7 oz` on count `2 block`.
        if let Some(size) = rest.strip_prefix('×') {
            let (rest, primary) = self.parse_single_measurement(size.trim_start())?;
            if matches!(primary.unit(), crate::unit::Unit::Whole) {
                return Err(reject());
            }
            let mut sizes = vec![primary];
            let rest = rest.trim_start();
            let (rest, secondary) = if rest.starts_with('(') {
                self.parse_parenthesized_amounts(rest)?
            } else {
                (rest, Vec::new())
            };
            sizes.extend(secondary);
            let rest = rest.trim_start();
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            let container = rest[..end].to_lowercase();
            if !self.is_container_unit(&container) {
                return Err(reject());
            }
            let after = rest[end..].trim_start();
            let after = after_container(after);
            let count_measure = Measure::from_parts(&container, value.0, value.1);
            let exprs = sizes
                .into_iter()
                .map(|pu| AmountExpr::with_per_unit(count_measure.clone(), pu))
                .collect();
            return Ok((after, exprs));
        }

        // Extract the size string and the remainder after it, for either the
        // parenthesized form "(…)" or the bare hyphenated adjective "10-ounce".
        let (inner, after) = if rest.starts_with('(') {
            let close = find_matching_paren(rest).ok_or_else(reject)?;
            (&rest[1..close], rest[close + 1..].trim_start())
        } else {
            let starts_size_adjective = rest
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_digit() || c == '-' || crate::fraction::is_vulgar(c));
            if !starts_size_adjective {
                return Err(reject());
            }
            let tok_end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            let size = &rest[..tok_end];
            if !size.contains('-') {
                return Err(reject());
            }
            (size, rest[tok_end..].trim_start())
        };

        let first_end = after.find(char::is_whitespace).unwrap_or(after.len());
        let first_word = after[..first_end].to_lowercase();
        let (container, after_rest): (String, &str) = if self.is_container_unit(&first_word) {
            let r = after[first_end..].trim_start();
            let remainder = after_container(r);
            (first_word, remainder)
        } else {
            let last_word = after.rsplit(char::is_whitespace).next().unwrap_or("");
            let last_lower = last_word.to_lowercase();
            if self.is_container_unit(&last_lower) {
                let name = after[..after.len() - last_word.len()].trim_end();
                (last_lower, name)
            } else {
                (DEFAULT_UNIT.to_string(), after)
            }
        };

        let inner_norm = inner.replace('-', " ");
        let inner_measures = match self.parse_measurement_list(inner_norm.as_str()) {
            Ok((r, m)) if r.trim().is_empty() && !m.is_empty() => m,
            _ => return Err(reject()),
        };

        let count_measure = Measure::from_parts(container.as_str(), value.0, value.1);
        let exprs = inner_measures
            .into_iter()
            .map(|pu| AmountExpr::with_per_unit(count_measure.clone(), pu))
            .collect();
        Ok((after_rest, exprs))
    }

    /// Parse additive expressions with `"plus"` or `"+"`, e.g.
    /// `"1 cup plus 2 tablespoons"` or `"½ cup + 2 tablespoons"`.
    ///
    /// Preserves every additive term inside a single [`AmountExpr`] rather than
    /// prematurely collapsing or conflating incompatible units with equivalents.
    pub(super) fn parse_plus_amount_expr<'b>(&self, input: &'b str) -> Res<&'b str, AmountExpr> {
        let plus_parser = (
            |a| self.parse_single_measurement(a),
            many1((space1, alt((tag_no_case("plus"), tag("+"))), space1, |a| {
                self.parse_single_measurement(a)
            })),
        );

        traced_parser!(
            "parse_plus_expression",
            input,
            context("plus_expression", plus_parser).parse(input).map(
                |(next_input, (first_measure, rest_terms))| {
                    let mut terms = Vec::with_capacity(1 + rest_terms.len());
                    terms.push(QuantityTerm::new(first_measure));
                    for (_, _, _, m) in rest_terms {
                        terms.push(QuantityTerm::new(m));
                    }
                    (next_input, AmountExpr::sum(terms))
                },
            ),
            |expr: &AmountExpr| expr.to_string(),
            "no plus expression"
        )
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::super::test_support::units;
    use super::super::{MeasurementMode, MeasurementParser};
    use rstest::{fixture, rstest};
    use std::collections::HashSet;

    #[fixture]
    fn units_fx() -> HashSet<String> {
        units()
    }

    #[rstest]
    #[case::single("(2 cups)", 1)]
    #[case::multiple("(1 cup / 240 ml)", 2)]
    // A trailing descriptor inside the parens is dropped, not fatal.
    #[case::by_weight("(8 ounces by weight)", 1)]
    fn test_parenthesized_amounts(
        units_fx: HashSet<String>,
        #[case] input: &str,
        #[case] expected_count: usize,
    ) {
        let parser = MeasurementParser::new(&units_fx, MeasurementMode::IngredientList);
        let result = parser.parse_parenthesized_amounts(input);
        assert!(result.is_ok());
        let (_, measures) = result.unwrap();
        assert_eq!(measures.len(), expected_count);
    }

    #[rstest]
    // Compatible kinds (volume + volume) preserve 2 terms and fold to 1 effective measure.
    #[case::word("1 cup plus 2 tbsp", 2, 1)]
    #[case::symbol("½ cup + 2 tbsp", 2, 1)]
    // Incompatible kinds (volume + weight) preserve 2 terms and 2 effective measures.
    #[case::incompatible("1 cup plus 100 grams", 2, 2)]
    fn test_plus_expression(
        units_fx: HashSet<String>,
        #[case] input: &str,
        #[case] expected_terms: usize,
        #[case] expected_effective: usize,
    ) {
        let parser = MeasurementParser::new(&units_fx, MeasurementMode::IngredientList);
        let (_, expr) = parser.parse_plus_amount_expr(input).unwrap();
        assert_eq!(expr.terms.len(), expected_terms, "input: {input}");
        assert_eq!(
            expr.effective_measures().len(),
            expected_effective,
            "input: {input}"
        );
    }

    /// A parenthetical size — hyphenated ("1-ounce") or space form ("14.5 oz") —
    /// attaches as `per_unit` on the container term so effective measures multiply
    /// count * per_unit: `"2 (14.5 oz) cans"` -> `[2 can, 29 oz]`.
    #[rstest]
    #[case::piece("1 (1-ounce) piece ginger", "piece", 1.0)]
    #[case::can("1 (28-ounce) can tomatoes", "can", 28.0)]
    #[case::space_form("2 (14.5 oz) cans tomatoes", "cans", 29.0)]
    fn test_count_with_parenthetical_size(
        units_fx: HashSet<String>,
        #[case] input: &str,
        #[case] first_unit: &str,
        #[case] total_oz: f64,
    ) {
        let parser = MeasurementParser::new(&units_fx, MeasurementMode::IngredientList);
        let (_, exprs) = parser
            .parse_count_with_parenthetical_size_expr(input)
            .unwrap();
        assert_eq!(exprs.len(), 1, "input: {input}");
        let eff = exprs[0].effective_measures();
        assert_eq!(eff.len(), 2, "input: {input}");
        assert_eq!(eff[0].unit_as_string(), first_unit);
        assert_eq!(eff[1].unit_as_string(), "oz");
        assert!((eff[1].value() - total_oz).abs() < 1e-6, "input: {input}");
    }

    #[rstest]
    #[case::paren("1 (3 ounce) chicken")]
    #[case::hyphen("One 6-ounce carrot")]
    fn test_count_with_size_no_container(units_fx: HashSet<String>, #[case] input: &str) {
        let parser = MeasurementParser::new(&units_fx, MeasurementMode::IngredientList);
        let (_, exprs) = parser
            .parse_count_with_parenthetical_size_expr(input)
            .unwrap();
        assert_eq!(exprs.len(), 1, "input: {input}");
        let eff = exprs[0].effective_measures();
        assert_eq!(eff.len(), 2, "input: {input}");
        assert_eq!(eff[0].unit_as_string(), "whole");
        assert_eq!(eff[1].unit_as_string(), "oz");
    }

    #[rstest]
    fn test_parenthetical_size_rejects_non_size(units_fx: HashSet<String>) {
        let parser = MeasurementParser::new(&units_fx, MeasurementMode::IngredientList);
        assert!(
            parser
                .parse_count_with_parenthetical_size_expr("1 (not defrosted) can tomatoes")
                .is_err()
        );
    }
}
