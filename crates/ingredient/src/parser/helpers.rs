//! Helper functions for parsing ingredients
//!
//! This module contains low-level parsing helpers used by the main ingredient parser.

use nom::{
    IResult, Parser,
    branch::alt,
    bytes::complete::{tag, tag_no_case, take_while_m_n, take_while1},
    character::complete::{alpha1, char},
    combinator::{opt, recognize},
    error::{ParseError, context},
    multi::{many0, many1},
};
use nom_language::error::VerboseError;

use crate::fraction::{finite_double, fraction_number};
use crate::unit::Measure;

pub(crate) type Res<T, U> = IResult<T, U, VerboseError<T>>;

/// Lowercase `s` only when the result preserves byte length, so offsets found in
/// the lowercase copy align with `s` for slicing. Returns `None` when case-folding
/// changes byte length (e.g. `'İ'` → `"i\u{307}"`).
pub(crate) fn byte_aligned_lowercase(s: &str) -> Option<String> {
    let lower = s.to_lowercase();
    (lower.len() == s.len()).then_some(lower)
}

/// Whether `text` begins with a quantity: an ASCII digit, a vulgar fraction,
/// or a spelled-out number word/article recognized by [`text_number`].
pub(crate) fn starts_quantity(text: &str) -> bool {
    text.chars()
        .next()
        .is_some_and(|c| c.is_ascii_digit() || crate::fraction::is_vulgar(c))
        || text_number(text).is_ok()
}

/// Strip a leading approximation word (case-insensitive, byte-safe for
/// multibyte UTF-8) and any whitespace following it.
pub(crate) fn strip_approx_prefix(input: &str) -> &str {
    for prefix in [
        "approximately ",
        "approx. ",
        "approx ",
        "about ",
        "roughly ",
        "around ",
    ] {
        if input
            .get(..prefix.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
        {
            return input[prefix.len()..].trim_start();
        }
    }
    input
}

/// Parse a simple amount string like "4 lb", "$5", "120g", "1/2 cup"
///
/// Crate-internal utility for parsing standalone amount strings without full
/// ingredient context (used by `unit_mapping`). It handles:
/// - Currency prefix: "$5", "$3.50"
/// - Number + unit: "4 lb", "120g", "2.5 cups"
/// - Fractions: "1/2 cup", "1 ½ lb"
///
/// # Examples
///
/// ```ignore
/// let measure = parse_amount_string("4 lb").unwrap();
/// assert_eq!(measure.value(), 4.0);
///
/// let price = parse_amount_string("$5").unwrap();
/// assert_eq!(price.value(), 5.0);
/// ```
pub(crate) fn parse_amount_string(input: &str) -> Result<Measure, String> {
    let input = input.trim();
    if input.is_empty() {
        return Err("Empty amount".to_string());
    }

    // Handle currency prefix: "$5", "$3.50"
    if let Some(price_str) = input.strip_prefix('$') {
        return parse_number(price_str.trim())
            .map(|(_, value)| Measure::new("dollar", value))
            .map_err(|_| format!("Invalid price value: '{input}'"));
    }

    // Parse number (supports fractions, decimals)
    let (remaining, value) =
        parse_number(input).map_err(|_| format!("Invalid numeric value in: '{input}'"))?;

    // Extract unit from remaining text
    let unit = remaining.trim();
    if unit.is_empty() {
        return Err(format!("Missing unit in: '{input}'"));
    }

    // Parse the unit text (letters only). Any trailing leftover is ignored —
    // a bare amount string still succeeds with the recognized unit.
    let (_leftover, unit_str) =
        parse_unit_text(unit).map_err(|_| format!("Invalid unit in: '{input}'"))?;

    if unit_str.is_empty() {
        return Err(format!("Missing unit in: '{input}'"));
    }

    Ok(Measure::new(unit_str, value))
}

/// Parse a number using fraction, thousands-separated, European decimal comma, or decimal parsing
fn parse_number(input: &str) -> Res<&str, f64> {
    // Fraction first ("1/2", "1 ½"), then thousands-separated integers ("1,000"),
    // then European decimal commas ("1,5"), then a plain decimal.
    // thousands_number must come before decimal_comma_number so "1,000" -> 1000.0
    // while "1,5" -> 1.5 and "0,125" -> 0.125.
    // finite_double (not raw `double`) so "inf"/"nan" never parse as amounts.
    alt((
        fraction_number,
        thousands_number,
        decimal_comma_number,
        finite_double,
    ))
    .parse(input)
}

/// Parse a number written with thousands separators, e.g. "1,000" or "1,000,000"
/// (optionally with a decimal part). The leading group starts with a non-zero
/// digit (`1..=9`), every comma group has *exactly* three digits, and the last
/// group must not be immediately followed by another digit — so "1,000" parses
/// as `1000.0` while European decimal commas like "1,5" or "0,125" fall through
/// to [`decimal_comma_number`].
pub(crate) fn thousands_number(input: &str) -> Res<&str, f64> {
    if !input
        .as_bytes()
        .first()
        .is_some_and(|b| matches!(b, b'1'..=b'9'))
    {
        return Err(nom::Err::Error(VerboseError::from_error_kind(
            input,
            nom::error::ErrorKind::Digit,
        )));
    }
    let is_digit = |c: char| c.is_ascii_digit();
    let (rest, matched) = recognize((
        take_while_m_n(1, 3, is_digit),
        many1((char(','), take_while_m_n(3, 3, is_digit))),
        opt((char('.'), take_while1(is_digit))),
    ))
    .parse(input)?;
    // Reject if another digit immediately follows (e.g. "1,2345").
    if rest.as_bytes().first().is_some_and(u8::is_ascii_digit) {
        return Err(nom::Err::Error(VerboseError::from_error_kind(
            input,
            nom::error::ErrorKind::Verify,
        )));
    }
    let val = matched.replace(',', "").parse::<f64>().map_err(|_| {
        nom::Err::Error(VerboseError::from_error_kind(
            input,
            nom::error::ErrorKind::Float,
        ))
    })?;
    if !val.is_finite() {
        return Err(nom::Err::Error(VerboseError::from_error_kind(
            input,
            nom::error::ErrorKind::Float,
        )));
    }
    Ok((rest, val))
}

/// Parse a European decimal-comma number such as `"1,5"`, `"0,25"`, or `"0,125"`.
///
/// Must be tried *after* [`thousands_number`] so English `"1,000"` still parses
/// as `1000.0`. Requires at least one digit immediately before and after the
/// comma with no intervening whitespace (so list commas like `"1, 2"` are never
/// matched).
pub(crate) fn decimal_comma_number(input: &str) -> Res<&str, f64> {
    let is_digit = |c: char| c.is_ascii_digit();
    let (rest, matched) =
        recognize((take_while1(is_digit), char(','), take_while1(is_digit))).parse(input)?;
    // Do not match a second comma followed by digits (malformed multi-comma).
    if rest.starts_with(',') && rest.as_bytes().get(1).is_some_and(u8::is_ascii_digit) {
        return Err(nom::Err::Error(VerboseError::from_error_kind(
            input,
            nom::error::ErrorKind::Verify,
        )));
    }
    let val = matched.replace(',', ".").parse::<f64>().map_err(|_| {
        nom::Err::Error(VerboseError::from_error_kind(
            input,
            nom::error::ErrorKind::Float,
        ))
    })?;
    if !val.is_finite() {
        return Err(nom::Err::Error(VerboseError::from_error_kind(
            input,
            nom::error::ErrorKind::Float,
        )));
    }
    Ok((rest, val))
}

/// Parse unit/amount text including degrees and quotes.
///
/// Returns the consumed slice directly via `recognize`, avoiding the per-token
/// `Vec<&str>` + `join` allocation this used to do on every unit parse.
pub(crate) fn parse_unit_text(input: &str) -> Res<&str, &str> {
    recognize(many0(alt((alpha1, tag("°"), tag("º"), tag("\""))))).parse(input)
}

/// Match a spelled-out number word, requiring a trailing word boundary
/// (whitespace or end of input). Without this, `tag("ten")` would match inside
/// "tenderloin" and `tag("one")` inside a hyphenated "five-spice", producing
/// nonsense amounts. Case-insensitive so a capitalized leading count
/// ("One 10-ounce disk") parses like its lowercase form.
fn number_word<'a>(word: &'static str, value: f64, input: &'a str) -> Res<&'a str, f64> {
    let (rest, _) = tag_no_case(word).parse(input)?;
    match rest.chars().next() {
        None => Ok((rest, value)),
        Some(c) if c.is_whitespace() => Ok((rest, value)),
        _ => Err(nom::Err::Error(VerboseError::from_error_kind(
            input,
            nom::error::ErrorKind::Tag,
        ))),
    }
}

/// Try each spelled-out number word from [`vocab::NUMBER_WORDS`], longest first.
fn try_spelled_number_words(input: &str) -> Res<&str, f64> {
    for &(word, value) in crate::parser::vocab::NUMBER_WORDS {
        if let Ok(result) = number_word(word, value, input) {
            return Ok(result);
        }
    }
    Err(nom::Err::Error(VerboseError::from_error_kind(
        input,
        nom::error::ErrorKind::Tag,
    )))
}

/// Parse spelled-out text numbers: integer words ("one".."twelve", "dozen") and
/// the articles "a"/"an" (which mean a quantity of one). Numeric words require a
/// word boundary so they never match inside a larger word.
pub(crate) fn text_number(input: &str) -> Res<&str, f64> {
    // An article in an indefinite quantity is not a count of one. Keep the
    // authored phrase opaque rather than inventing a precise measurement.
    if ["a little", "a few", "a bit"].iter().any(|prefix| {
        input
            .get(..prefix.len())
            .is_some_and(|s| s.eq_ignore_ascii_case(prefix))
            && input[prefix.len()..]
                .chars()
                .next()
                .is_none_or(char::is_whitespace)
    }) || is_indefinite_a_quantity(input)
    {
        return Err(nom::Err::Error(VerboseError::from_error_kind(
            input,
            nom::error::ErrorKind::Verify,
        )));
    }
    context(
        "text_number",
        alt((
            |i| tag_no_case("a couple of ").parse(i).map(|(r, _)| (r, 2.0)),
            |i| tag_no_case("couple of ").parse(i).map(|(r, _)| (r, 2.0)),
            try_spelled_number_words,
            |i| tag_no_case("an ").parse(i).map(|(r, _)| (r, 1.0)),
            |i| tag_no_case("a ").parse(i).map(|(r, _)| (r, 1.0)),
        )),
    )
    .parse(input)
}

/// Reject indefinite `"a quantity ..."` / `"a <adj> quantity ..."` phrases such
/// as `"a small quantity of salt"` so the article `"a"` does not invent a
/// numeric `1 batch` measurement. Explicit numbers (`"1 quantity"`, `"½ quantity"`,
/// `"one quantity"`, `"half a quantity"`) still parse as [`Unit::Batch`].
fn is_indefinite_a_quantity(input: &str) -> bool {
    let Some(rest) = input
        .get(..2)
        .filter(|s| s.eq_ignore_ascii_case("a "))
        .map(|_| input[2..].trim_start())
    else {
        return false;
    };
    let mut words = rest.split_whitespace();
    let Some(first) = words.next() else {
        return false;
    };
    let is_quantity_word = |w: &str| {
        let trimmed = w.trim_end_matches(|c: char| !c.is_alphabetic());
        trimmed.eq_ignore_ascii_case("quantity") || trimmed.eq_ignore_ascii_case("quantities")
    };
    is_quantity_word(first) || words.next().is_some_and(is_quantity_word)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    // ============================================================================
    // parse_unit_text() Parser Tests
    // ============================================================================

    #[rstest]
    #[case::unit("cups", "", "cups")]
    #[case::degrees("°F", "", "°F")]
    #[case::quote("\"", "", "\"")]
    #[case::short_unit("oz", "", "oz")]
    #[case::empty("", "", "")]
    fn test_parse_unit_text(#[case] input: &str, #[case] remaining: &str, #[case] expected: &str) {
        assert_eq!(parse_unit_text(input), Ok((remaining, expected)));
    }

    // ============================================================================
    // text_number() Parser Tests
    // ============================================================================

    #[rstest]
    #[case::one("one", "", 1.0)]
    #[case::two("two", "", 2.0)]
    #[case::three("three", "", 3.0)]
    #[case::twelve("twelve", "", 12.0)]
    #[case::dozen("dozen", "", 12.0)]
    #[case::a("a ", "", 1.0)]
    #[case::an("an ", "", 1.0)]
    // Articles are case-insensitive like the number words ("An egg", "A cup").
    #[case::a_capitalized("A cup", "cup", 1.0)]
    #[case::an_capitalized("An egg", "egg", 1.0)]
    #[case::half("half", "", 0.5)]
    #[case::half_a("half a cup", " a cup", 0.5)]
    #[case::two_with_remainder("two eggs", " eggs", 2.0)]
    #[case::ten_with_remainder("ten cloves", " cloves", 10.0)]
    fn test_text_number_success(
        #[case] input: &str,
        #[case] remaining: &str,
        #[case] expected: f64,
    ) {
        assert_eq!(text_number(input), Ok((remaining, expected)));
    }

    #[rstest]
    #[case::digit("1")]
    #[case::word("flour")]
    // Numeric words must hit a word boundary: "ten" must not match inside "tenderloin".
    #[case::embedded_ten("tenderloin")]
    #[case::embedded_one("oner")]
    #[case::hyphenated("five-spice")]
    #[case::indefinite_small_quantity("a small quantity of salt")]
    #[case::indefinite_quantity("a quantity of salt")]
    fn test_text_number_fail(#[case] input: &str) {
        assert!(text_number(input).is_err());
    }

    // ============================================================================
    // parse_amount_string() Success Tests
    // ============================================================================

    #[rstest]
    #[case::basic("4 lb", 4.0)]
    #[case::currency("$5", 5.0)]
    #[case::currency_decimal("$3.50", 3.5)]
    #[case::extra_text("4 lb extra", 4.0)]
    fn test_parse_amount_string_success(#[case] input: &str, #[case] expected: f64) {
        let measure = parse_amount_string(input).unwrap();
        assert_eq!(measure.value(), expected);
    }

    #[test]
    fn test_parse_amount_string_fraction() {
        let measure = parse_amount_string("1/2 cup").unwrap();
        assert!((measure.value() - 0.5).abs() < 0.001);
    }

    // ============================================================================
    // parse_amount_string() Error Tests
    // ============================================================================

    #[rstest]
    #[case::empty("", "Empty")]
    #[case::whitespace("   ", "Empty")]
    #[case::missing_unit("4", "Missing unit")]
    #[case::missing_unit_space("4 ", "Missing unit")]
    #[case::invalid_number("abc lb", "Invalid")]
    #[case::invalid_currency("$abc", "Invalid price")]
    #[case::non_alpha_unit("5 !!!", "Missing unit")]
    // Non-finite spellings must not parse as numbers (finite_double guard):
    // "$inf" would otherwise clamp to i64::MAX, "nan lb" to a 0-lb measure.
    #[case::inf_value("inf lb", "Invalid")]
    #[case::nan_value("nan lb", "Invalid")]
    #[case::inf_currency("$inf", "Invalid price")]
    #[case::nan_currency("$nan", "Invalid price")]
    fn test_parse_amount_string_error(#[case] input: &str, #[case] expected_error: &str) {
        let result = parse_amount_string(input);
        assert!(result.is_err());
        assert!(
            result.unwrap_err().contains(expected_error),
            "Expected error containing '{expected_error}'"
        );
    }

    #[test]
    fn test_currency_with_leftover() {
        // "$5x" parses "5", leaving "x" as leftover but still succeeds
        let measure = parse_amount_string("$5x").unwrap();
        assert_eq!(measure.value(), 5.0);
    }
}
