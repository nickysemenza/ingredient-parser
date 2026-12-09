use std::collections::HashSet;

use crate::{
    DEFAULT_PARSER, IngredientParser,
    parser::{MeasurementMode, MeasurementParser},
    unit::{Measure, Unit},
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value")]
pub enum Chunk {
    Measure(Vec<Measure>),
    Text(String),
    Ing(String),
}
pub type Rich = Vec<Chunk>;

/// Error returned by [`RichParser::parse`] when the underlying nom grammar fails
/// to consume the input.
///
/// In practice `parse` is effectively infallible on real prose — the grammar's
/// `text_chunk` fallback accepts any character — but the nom combinator surface
/// is fallible, so the failure is surfaced as a typed error (matching the crate's
/// `thiserror`-based [`IngredientError`](crate::IngredientError)) rather than a
/// bare `String`.
#[derive(thiserror::Error, Debug, Clone, PartialEq)]
pub enum RichParseError {
    /// The rich-text grammar failed on `input`; `reason` carries the nom error.
    #[error("unable to parse '{input}': {reason}")]
    Parse { input: String, reason: String },
}
/// Full name first (longest), then drop one leading word at a time, so the head
/// noun is always the shortest variant. Generic — no vocab, no word lists.
/// "extra virgin olive oil" -> ["extra virgin olive oil", "virgin olive oil",
/// "olive oil", "oil"]; "red onion" -> ["red onion", "onion"].
fn name_variants(name: &str) -> Vec<String> {
    let toks: Vec<&str> = name.split_whitespace().collect();
    (0..toks.len()).map(|i| toks[i..].join(" ")).collect()
}

/// Is `c` an ASCII alphanumeric character? Word boundaries are defined by
/// `char::is_alphanumeric` elsewhere; suffix/prefix folding only cares about the
/// ASCII letter run, which is what cooking-prose plurals and casing live in.
fn is_word_char(c: char) -> bool {
    c.is_alphanumeric()
}

/// Whether the byte at `idx` (or the string edge) is a word boundary in `s`.
fn boundary_at(s: &str, idx: usize) -> bool {
    s[idx..].chars().next().is_none_or(|c| !is_word_char(c))
}

/// Whether the char *before* `idx` (or string start) is a word boundary.
fn boundary_before(s: &str, idx: usize) -> bool {
    s[..idx]
        .chars()
        .next_back()
        .is_none_or(|c| !is_word_char(c))
}

/// Recipe steps often open with an imperative verb spelled like an ingredient
/// ("Oil the pan", "Salt to taste", "Cream together"). Case-insensitive matching
/// at sentence start would false-positive on those; block when the tail matches.
fn is_imperative_continuation(tail: &str) -> bool {
    tail.starts_with(" the ")
        || tail.starts_with(" to ")
        || tail.starts_with(" together")
        || tail.starts_with(" well")
        || tail.starts_with(" until ")
        || tail.starts_with(" for ")
}

/// Case-insensitive match at the start of a text chunk only — catches
/// sentence-initial capitalized mentions ("Parsley makes…") without folding case
/// mid-sentence ("the best Parsley around") or on imperative openers ("Oil the
/// pan"). Uses char-wise comparison so multibyte haystacks never slice mid-char.
fn find_candidate_case_insensitive_at_start(
    haystack: &str,
    candidate: &str,
) -> Option<(usize, usize)> {
    if candidate.is_empty() {
        return None;
    }
    if !boundary_before(haystack, 0) {
        return None;
    }
    let mut h_iter = haystack.char_indices().peekable();
    for c in candidate.chars() {
        let (_, h) = h_iter.next()?;
        if !h.eq_ignore_ascii_case(&c) {
            return None;
        }
    }
    let base_end = h_iter.peek().map(|(i, _)| *i).unwrap_or(haystack.len());
    let tail = &haystack[base_end..];
    if is_imperative_continuation(tail) {
        return None;
    }
    if tail.starts_with("es") && boundary_at(haystack, base_end + 2) {
        return Some((0, base_end + 2));
    }
    if tail.starts_with('s') && boundary_at(haystack, base_end + 1) {
        return Some((0, base_end + 1));
    }
    if boundary_at(haystack, base_end) {
        return Some((0, base_end));
    }
    None
}

/// Locate `candidate` in `haystack`, returning the matched **surface span**
/// `(pos, end)` in `haystack` byte offsets, or `None`.
///
/// Generic — no vocab, no word lists. One extension over plain exact match,
/// preserving the word-boundary guard (so "oil" never matches inside "broil"):
///
/// **Optional trailing plural suffix.** After the base candidate, an optional
/// `"es"` (preferred) or `"s"` is consumed *iff* a word boundary holds after it
/// — so name "egg" matches prose "eggs" but not "eggshell", and "lime" does not
/// punch through "limestone". The returned span is sliced out of the original
/// `haystack`, so the caller emits the prose's own suffix ("eggs", "tomatoes").
///
/// Matching is **case-sensitive** except at chunk start, where a guarded
/// case-insensitive pass catches sentence-initial capitalized mentions without
/// mis-highlighting imperative step openers ("Oil the pan") or mid-sentence
/// capitals ("the best Parsley around").
fn find_candidate(haystack: &str, candidate: &str) -> Option<(usize, usize)> {
    let clen = candidate.len();
    for (pos, m) in haystack.match_indices(candidate) {
        let base_end = pos + m.len();
        debug_assert_eq!(m.len(), clen);

        // Leading boundary: char before `pos` must be a non-word char / edge.
        if !boundary_before(haystack, pos) {
            continue;
        }

        // Trailing boundary, with optional plural suffix. Check "es" before "s"
        // so "tomato"->"tomatoes" consumes the pair as a unit.
        let tail = &haystack[base_end..];
        if tail.starts_with("es") && boundary_at(haystack, base_end + 2) {
            return Some((pos, base_end + 2));
        }
        if tail.starts_with('s') && boundary_at(haystack, base_end + 1) {
            return Some((pos, base_end + 1));
        }
        if boundary_at(haystack, base_end) {
            return Some((pos, base_end));
        }
        // Otherwise this occurrence fails the trailing guard; `match_indices`
        // keeps scanning for a later, boundary-valid one.
    }
    find_candidate_case_insensitive_at_start(haystack, candidate)
}

// find any text chunks which have an ingredient name as a substring in them.
// if so, split on the ingredient name, giving it it's own `Chunk::Ing`.
//
// Repeatedly splits at the EARLIEST match across all names, so extraction is
// independent of the order names are listed in and repeated names are all
// found ("Add sugar and flour" highlights both for names ["flour", "sugar"]).
fn extract_ingredients(r: Rich, ingredient_names: &[String]) -> Rich {
    // Match the full name *and* every trailing sub-phrase, so prose that refers
    // to an ingredient by its head noun ("red onion" -> "onion") still
    // highlights. Built once; the longest variant still wins via the tie-break
    // below, so the full phrase fires when prose spells it out.
    let candidates: Vec<String> = ingredient_names
        .iter()
        .flat_map(|n| name_variants(n))
        .collect();

    r.into_iter()
        .flat_map(|s| match s {
            Chunk::Text(text) => {
                let mut text_or_ing_res = vec![];
                let mut rest = text.as_str();

                // Earliest word-boundary match across all candidates; ties go to
                // the longer candidate so "sea salt" wins over "salt" and the
                // full name wins over its head-noun variant. `find_candidate`
                // returns the matched *surface span* `(pos, end)` in `haystack`
                // (NOT the candidate string), so the emitted Ing carries the
                // prose's own plural suffix ("eggs", "tomatoes"). The boundary
                // guard (non-alphanumeric or string edge on both sides) stops a
                // short candidate like "oil" matching inside "broil"; for
                // plurals it is re-checked *past* the suffix.
                let earliest = |haystack: &str| {
                    candidates
                        .iter()
                        .filter(|c| !c.is_empty())
                        .filter_map(|c| {
                            find_candidate(haystack, c).map(|(pos, end)| (pos, end, c.len()))
                        })
                        // Tie-break on *candidate* length (not span length) so the
                        // longest name wins regardless of any plural suffix the
                        // prose happens to add.
                        .min_by_key(|(pos, _end, clen)| (*pos, std::cmp::Reverse(*clen)))
                };

                while let Some((pos, end, _clen)) = earliest(rest) {
                    if pos > 0 {
                        text_or_ing_res.push(Chunk::Text(rest[..pos].to_string()));
                    }
                    // Surface text actually matched in the prose, including any
                    // plural suffix.
                    text_or_ing_res.push(Chunk::Ing(rest[pos..end].to_string()));
                    rest = &rest[end..];
                }
                if !rest.is_empty() {
                    // ignore empty
                    text_or_ing_res.push(Chunk::Text(rest.to_string()));
                }

                text_or_ing_res
            }
            other => vec![other],
        })
        .collect()
}

/// Check whether the current slice could possibly start a prose measurement
/// (`parse_prose_measurement`), avoiding invoking nom on ordinary prose characters.
#[inline]
fn could_start_prose_measure(slice: &str) -> bool {
    let mut chars = slice.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if first.is_ascii_digit() || crate::fraction::is_vulgar(first) {
        return true;
    }
    if matches!(first, '.' | '+' | '-') {
        return chars.next().is_some_and(|c| c.is_ascii_digit());
    }
    slice.starts_with("up to") || slice.starts_with("at most")
}

/// Heating and cooking cues that place a following `at`/`to` target number
/// in a temperature setting ("bake at 180C", "heating the oil to 180 C",
/// "cook at 200 C", "preheat oven to 375").
const HEATING_CUES: &[&str] = &[
    "oven",
    "heat",
    "heated",
    "heating",
    "preheat",
    "preheated",
    "preheating",
    "bake",
    "baked",
    "baking",
    "roast",
    "roasted",
    "roasting",
    "broil",
    "broiled",
    "broiling",
    "fry",
    "fried",
    "frying",
    "cook",
    "cooked",
    "cooking",
    "grill",
    "grilled",
    "grilling",
    "smoke",
    "smoked",
    "smoking",
    "warm",
    "warmed",
    "warming",
    "temp",
    "temperature",
];

/// Minimum plausible temperature when disambiguating a bare `C`/`c` token from
/// cups ("bake at 180C" vs "cook until reduced to 1 c").
const MIN_BARE_CELSIUS: f64 = 50.0;

/// Minimum plausible temperature when interpreting a unitless target number
/// after `at`/`to` as degrees ("preheat oven to 375" vs "reduce heat to 5").
const MIN_BARE_DEGREE: f64 = 100.0;

/// Clause-local prose immediately preceding a measure, resetting at sentence
/// and clause punctuation so an earlier step cannot bleed across boundaries
/// ("Remove from the heat. Add 2 c water.").
fn clause_before(before: &str) -> &str {
    match before.rfind(['.', ';', '!', '?', '\n']) {
        Some(idx) => &before[idx + 1..],
        None => before,
    }
}

/// Whether `before` ends with a heating target phrase: within the same clause,
/// the number is introduced by `at` or `to` (allowing an optional `about` or
/// `around` right before the number), and a heating cue appears in the five
/// words before that preposition.
fn heating_target_context(before: &str) -> bool {
    let clause = clause_before(before);
    let mut words = clause
        .split(|c: char| !c.is_alphabetic())
        .filter(|w| !w.is_empty())
        .rev();

    let Some(last) = words.next() else {
        return false;
    };
    let prep = if last.eq_ignore_ascii_case("about") || last.eq_ignore_ascii_case("around") {
        let Some(prev) = words.next() else {
            return false;
        };
        prev
    } else {
        last
    };
    if !(prep.eq_ignore_ascii_case("at") || prep.eq_ignore_ascii_case("to")) {
        return false;
    }

    words
        .take(5)
        .any(|w| HEATING_CUES.iter().any(|cue| w.eq_ignore_ascii_case(cue)))
}

/// True when `consumed` contains a bare `c`/`C` unit token (such as `"180C"`,
/// `"180 c"`, `"180-200C"`, or `"180C / 350F"`), excluding spelled-out words
/// like `"180 cups"`.
fn has_bare_c_token(consumed: &str) -> bool {
    let bytes = consumed.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if !matches!(b, b'c' | b'C') {
            continue;
        }
        let next_is_alpha = consumed[i + 1..]
            .chars()
            .next()
            .is_some_and(char::is_alphabetic);
        if next_is_alpha {
            continue;
        }
        let preceded_by_digit = consumed[..i]
            .trim_end()
            .bytes()
            .last()
            .is_some_and(|prev| prev.is_ascii_digit());
        if preceded_by_digit {
            return true;
        }
    }
    false
}

/// Reclassify a plausible heating target written with a bare `C`/`c`
/// (`"180C"`, `"180 c"`) from cups to Celsius, or a plausible unitless target
/// number (`"Preheat the oven to 375"`) from `Whole` to `Degree`.
fn reclassify_heating_measures(consumed: &str, measures: Vec<Measure>) -> Vec<Measure> {
    let bare_c = has_bare_c_token(consumed);
    measures
        .into_iter()
        .map(|m| {
            if bare_c && *m.unit() == Unit::Cup && m.value() >= MIN_BARE_CELSIUS {
                Measure::new_with_upper(Unit::Celsius, m.value(), m.upper_value())
            } else if *m.unit() == Unit::Whole && m.value() >= MIN_BARE_DEGREE {
                Measure::new_with_upper(Unit::Degree, m.value(), m.upper_value())
            } else {
                m
            }
        })
        .collect()
}

/// Linearly scan `input`, slicing contiguous plain-text runs in O(n) with zero
/// per-character `String` allocations.
fn scan_prose_chunks(units: &HashSet<String>, input: &str) -> Rich {
    let mp = MeasurementParser::new(units, MeasurementMode::RichText);
    let mut chunks = Vec::new();
    let mut text_start = 0usize;
    let mut cursor = 0usize;

    while cursor < input.len() {
        let slice = &input[cursor..];
        if could_start_prose_measure(slice)
            && let Ok((rest, measures)) = mp.parse_prose_measurement(slice)
            && rest.len() < slice.len()
        {
            if cursor > text_start {
                chunks.push(Chunk::Text(input[text_start..cursor].to_string()));
            }
            let consumed = &slice[..slice.len() - rest.len()];
            let before = &input[..cursor];
            let measures = if heating_target_context(before) {
                reclassify_heating_measures(consumed, measures)
            } else {
                measures
            };
            chunks.push(Chunk::Measure(measures));
            cursor = input.len() - rest.len();
            text_start = cursor;
            continue;
        }
        let ch_len = slice.chars().next().map_or(1, char::len_utf8);
        cursor += ch_len;
    }

    if text_start < input.len() {
        chunks.push(Chunk::Text(input[text_start..].to_string()));
    }

    chunks
}

/// Parse some rich text that has some parsable [Measure] scattered around in it. Useful for displaying text with fancy formatting.
/// returns [Rich]
/// ```
/// use ingredient::{unit::Measure, rich_text::{RichParser, Chunk}};
/// assert_eq!(
/// RichParser::new(Vec::<String>::new()).parse("hello 1 cups foo bar").unwrap(),
/// vec![
///     Chunk::Text("hello ".to_string()),
///     Chunk::Measure(vec![Measure::new("cups", 1.0)]),
///     Chunk::Text(" foo bar".to_string())
/// ]
/// );
/// ```
#[derive(Clone, PartialEq, Debug, Default)]
pub struct RichParser {
    ingredient_names: Vec<String>,
    /// `None` borrows [`DEFAULT_PARSER`] so [`RichParser::new`] and
    /// [`RichParser::default`] allocate zero unit `HashSet`s.
    custom_parser: Option<IngredientParser>,
}
impl RichParser {
    /// Create a new RichParser for parsing recipe instructions using the shared
    /// default measurement vocabulary (no per-call parser allocation).
    ///
    /// # Arguments
    ///
    /// * `ingredient_names` - List of ingredient names to highlight in the text
    ///
    /// # Example
    /// ```
    /// use ingredient::rich_text::RichParser;
    ///
    /// // Accepts anything iterable of string-likes — no `.to_string()` needed:
    /// let parser = RichParser::new(["flour", "sugar"]);
    /// let chunks = parser.parse("Add 2 cups flour").unwrap();
    /// ```
    pub fn new<I, S>(ingredient_names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            ingredient_names: ingredient_names.into_iter().map(Into::into).collect(),
            custom_parser: None,
        }
    }

    /// Use the same configured measurement vocabulary as ingredient parsing.
    pub fn with_parser<I, S>(ingredient_names: I, parser: &IngredientParser) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            ingredient_names: ingredient_names.into_iter().map(Into::into).collect(),
            custom_parser: Some(parser.clone()),
        }
    }

    #[tracing::instrument(level = "trace", skip_all)]
    pub fn parse(&self, input: &str) -> Result<Rich, RichParseError> {
        let units = self
            .custom_parser
            .as_ref()
            .unwrap_or(&DEFAULT_PARSER)
            .units();
        let scanned = scan_prose_chunks(units, input);
        Ok(extract_ingredients(scanned, &self.ingredient_names))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use rstest::{fixture, rstest};

    #[fixture]
    fn parser() -> RichParser {
        RichParser::new(Vec::<String>::new())
    }

    // ============================================================================
    // RichParser Basic Tests
    // ============================================================================

    #[rstest]
    fn test_rich_parse_error_display() {
        // The Display text is public API (callers were promised the old
        // Result<_, String> message verbatim) — pin it. The Err branch in
        // parse() itself is practically unreachable (many0 + a catch-all
        // text_chunk), matching the old String-error behavior.
        let err = RichParseError::Parse {
            input: "2 cups flour".into(),
            reason: "boom".into(),
        };
        assert_eq!(err.to_string(), "unable to parse '2 cups flour': boom");
    }

    #[rstest]
    #[case("Mix? Add 2 cups flour 😀", "Mix? Add <2 cups> flour 😀")]
    #[case(
        "Salt & pepper\nthen 2 cups flour",
        "Salt & pepper\nthen <2 cups> flour"
    )]
    #[case("About 3 minutes. Continue", "About <3 minutes>. Continue")]
    #[case("Add (2 cups) of flour", "Add (<2 cups>) of flour")]
    #[case("Use 12\t cookies", "Use <12>\t cookies")]
    #[case("Use 2 cups, 3 tbsp; then stir", "Use <2 cups>, <3 tbsp>; then stir")]
    #[case("Add 2 cups of flour", "Add <2 cups> of flour")]
    #[case("Use 2 tsp to 3 tbsp. Stir", "Use <2 tsp|3 tbsp>. Stir")]
    #[case("Use 1 (well beaten) egg", "Use <1> (well beaten) egg")]
    #[case("Use ½ cup flour", "Use <½ cup> flour")]
    fn test_prose_survives_measure_recognition(#[case] input: &str, #[case] expected: &str) {
        let parsed = RichParser::default().parse(input).unwrap();
        let rendered: String = parsed
            .into_iter()
            .map(|chunk| match chunk {
                Chunk::Text(s) | Chunk::Ing(s) => s,
                Chunk::Measure(ms) => format!(
                    "<{}>",
                    ms.iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join("|")
                ),
            })
            .collect();
        assert_eq!(rendered, expected);
    }

    #[rstest]
    fn test_rich_parser_empty_input(parser: RichParser) {
        assert!(parser.parse("").unwrap().is_empty());
    }

    #[rstest]
    fn test_rich_parser_bullet_proof_text(parser: RichParser) {
        // "bullet-proof" should NOT be parsed as containing a measurement
        let result = parser.parse("This bullet-proof recipe translates").unwrap();
        // Should be a single text chunk with no measurements extracted
        let has_measure = result.iter().any(|c| matches!(c, Chunk::Measure(_)));
        assert!(
            !has_measure,
            "bullet-proof should not extract measurements: {result:?}"
        );
    }

    #[rstest]
    #[case("Reinforce the edges of the tart")]
    #[case("infused with vanilla")]
    #[case("nantucket cranberries")]
    fn test_rich_parser_no_inf_nan_words(parser: RichParser, #[case] input: &str) {
        // nom's float parser accepts "inf"/"infinity"/"nan"; words containing
        // them must NOT extract a (non-finite) measurement.
        let result = parser.parse(input).unwrap();
        let has_measure = result.iter().any(|c| matches!(c, Chunk::Measure(_)));
        assert!(!has_measure, "should not extract a measurement: {result:?}");
    }

    /// Regression: the measure parser swallows a leading qualifier ("about ")
    /// and a trailing sentence boundary (". "); in instruction prose those must
    /// be preserved, or the measure glues onto the next sentence
    /// ("...foamy, about 3 minutes. Continue" → "...3 minutesContinue").
    #[rstest]
    fn test_rich_parser_preserves_qualifier_and_boundary(parser: RichParser) {
        let result = parser
            .parse("melt butter until foamy, about 3 minutes. Continue cooking")
            .unwrap();
        // The measure is still extracted (highlighted).
        assert!(
            result.iter().any(|c| matches!(c, Chunk::Measure(_))),
            "no measure extracted: {result:?}"
        );
        // "about " is kept as prose rather than deleted (condensed into the
        // preceding text run).
        assert!(
            result
                .iter()
                .any(|c| matches!(c, Chunk::Text(t) if t.ends_with("about "))),
            "leading qualifier dropped: {result:?}"
        );
        // The ". " sentence boundary survives, so "Continue" isn't glued on.
        assert!(
            result
                .iter()
                .any(|c| matches!(c, Chunk::Text(t) if t.starts_with(". Continue"))),
            "sentence boundary dropped: {result:?}"
        );
    }

    /// The reconstructed plain text (measures rendered via `Display`) must
    /// contain the original sentence boundary — no two words concatenated.
    #[rstest]
    #[case(
        "melt butter until foamy, about 3 minutes. Continue cooking",
        "3 minutes. Continue"
    )]
    #[case(
        "stir on low until creamy, about 2 minutes. Add the egg",
        "2 minutes. Add"
    )]
    #[case(
        "bake until set, 10 minutes. Transfer to a wire rack",
        "10 minutes. Transfer"
    )]
    fn test_rich_parser_no_run_on(
        parser: RichParser,
        #[case] input: &str,
        #[case] must_contain: &str,
    ) {
        let result = parser.parse(input).unwrap();
        let reconstructed: String = result
            .iter()
            .map(|c| match c {
                Chunk::Text(t) | Chunk::Ing(t) => t.clone(),
                Chunk::Measure(ms) => ms
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(" "),
            })
            .collect();
        assert!(
            reconstructed.contains(must_contain),
            "run-on at boundary: expected {must_contain:?} in {reconstructed:?}"
        );
    }

    // ============================================================================
    // Extract Ingredients Tests
    // ============================================================================

    #[test]
    fn test_extract_ingredients() {
        let chunks = vec![Chunk::Text("Add flour and sugar".to_string())];
        let names = vec!["flour".to_string(), "sugar".to_string()];
        let result = extract_ingredients(chunks, &names);

        let has_flour = result
            .iter()
            .any(|c| matches!(c, Chunk::Ing(s) if s == "flour"));
        let has_sugar = result
            .iter()
            .any(|c| matches!(c, Chunk::Ing(s) if s == "sugar"));
        assert!(has_flour);
        assert!(has_sugar);
    }

    #[test]
    fn test_extract_ingredients_empty_name() {
        let chunks = vec![Chunk::Text("some text".to_string())];
        let names = vec!["".to_string(), "flour".to_string()];
        let result = extract_ingredients(chunks, &names);
        assert!(!result.is_empty());
    }

    /// Plural matching slices `haystack` by byte offsets (base match + optional
    /// suffix); multibyte prose (Turkish dotted-İ, accents, emoji) must never
    /// split a char or panic. Regression guard for the surface-slice fix.
    #[rstest]
    #[case("İstanbul eggs İ", "egg")]
    #[case("naïve broil café", "oil")]
    #[case("eggs😀more", "egg")]
    #[case("café. Parsley", "parsley")]
    #[case("İ", "i")]
    fn test_extract_multibyte_no_panic(#[case] input: &str, #[case] name: &str) {
        let chunks = vec![Chunk::Text(input.to_string())];
        let _ = extract_ingredients(chunks, &[name.to_string()]);
    }

    /// Extraction must be independent of the order names are listed: with
    /// names ["flour", "sugar"], "Add sugar and flour" must highlight BOTH
    /// (the old one-pass-per-name scan never revisited the prefix, leaving
    /// "sugar" as plain text).
    #[test]
    fn test_extract_ingredients_order_independent() {
        let chunks = vec![Chunk::Text("Add sugar and flour".to_string())];
        let names = vec!["flour".to_string(), "sugar".to_string()];
        let result = extract_ingredients(chunks, &names);
        assert_eq!(
            result,
            vec![
                Chunk::Text("Add ".to_string()),
                Chunk::Ing("sugar".to_string()),
                Chunk::Text(" and ".to_string()),
                Chunk::Ing("flour".to_string()),
            ]
        );
    }

    /// Remaining direct cases cover punctuation and case boundaries not yet
    /// labeled in the rich-text corpus. Plural and false-positive boundaries
    /// with independently labeled outcomes live in that corpus.
    #[rstest]
    // apostrophe-s is a boundary, not a plural to absorb.
    #[case::apostrophe_s("trim the egg's shell", "egg", vec![
        Chunk::Text("trim the ".into()), Chunk::Ing("egg".into()), Chunk::Text("'s shell".into())])]
    // Sentence-initial capitalized head noun matches via guarded case-insensitive pass.
    #[case::cap_start_match("Parsley is nice", "parsley", vec![
        Chunk::Ing("Parsley".into()), Chunk::Text(" is nice".into())])]
    // same guard after a sentence terminator: still no case-fold.
    #[case::cap_after_period_no_match("Stir well. Onion adds depth", "onion", vec![
        Chunk::Text("Stir well. Onion adds depth".into())])]
    // the imperative-verb false positive that case-folding would introduce:
    // "Oil" opening a step must stay text, not highlight name "olive oil".
    #[case::imperative_verb_guard("Oil the pan well", "olive oil", vec![
        Chunk::Text("Oil the pan well".into())])]
    #[case::imperative_salt_to("Salt to taste", "salt", vec![
        Chunk::Text("Salt to taste".into())])]
    #[case::cap_start_plural_es("Tomatoes are ripe", "tomato", vec![
        Chunk::Ing("Tomatoes".into()), Chunk::Text(" are ripe".into())])]
    // lowercase exact still works unchanged.
    #[case::lower_exact("add the onion", "onion", vec![
        Chunk::Text("add the ".into()), Chunk::Ing("onion".into())])]
    fn test_extract_plural_and_case(
        #[case] input: &str,
        #[case] name: &str,
        #[case] expected: Vec<Chunk>,
    ) {
        let chunks = vec![Chunk::Text(input.to_string())];
        let result = extract_ingredients(chunks, &[name.to_string()]);
        assert_eq!(result, expected, "input={input:?} name={name:?}");
    }

    // ============================================================================
    // Complete prose through the public parser
    // ============================================================================

    #[rstest]
    #[case::exclamation("hello!")]
    #[case::parenthesis("(test)")]
    #[case::semicolon(";")]
    #[case::colon(":")]
    #[case::comma(",")]
    #[case::slash("/")]
    #[case::hash("#")]
    fn test_prose_special_chars(#[case] input: &str) {
        assert_eq!(
            RichParser::default().parse(input).unwrap(),
            vec![Chunk::Text(input.to_string())]
        );
    }

    // ============================================================================
    // Cooking Terms Should Not Be Measurements
    // ============================================================================

    #[rstest]
    #[case::medium_speed("on medium speed until done")]
    #[case::high_heat("over high heat for 5 minutes")]
    #[case::low_heat("simmer on low heat")]
    #[case::medium_high_heat("cook over medium heat")]
    #[case::small_sheet_tray("on a small sheet tray")]
    #[case::large_pot("in a large pot")]
    #[case::medium_bowl("in a medium bowl")]
    #[case::small_saucepan("in a small saucepan")]
    fn test_cooking_terms_not_measurements(parser: RichParser, #[case] input: &str) {
        let result = parser.parse(input).unwrap();
        // "medium speed", "high heat", etc. should NOT produce a Measure chunk
        // with units like "medium" or "high"
        let has_size_measure = result.iter().any(|c| {
            matches!(c, Chunk::Measure(measures) if measures.iter().any(|m| {
                let unit_str = m.unit().to_string().to_lowercase();
                matches!(unit_str.as_str(), "small" | "medium" | "large" | "high" | "low")
            }))
        });
        assert!(
            !has_size_measure,
            "Should not parse cooking terms as measurements: {input:?} -> {result:?}"
        );
    }

    // Regression test: numbers followed by periods and capitalized words (like oven temps)
    // should be parsed as measurements, not rejected as step numbers
    #[test]
    fn test_oven_temperature_parsing() {
        let parser = RichParser::new(Vec::<String>::new());
        let result = parser.parse("Heat oven to 375. Combine flour").unwrap();
        // "375" should be parsed as a Measure with Whole unit
        let has_375 = result.iter().any(|c| match c {
            Chunk::Measure(measures) => measures.iter().any(|m| (m.value() - 375.0).abs() < 0.01),
            _ => false,
        });
        assert!(has_375, "Should parse 375 as a measurement: {result:?}");
    }

    #[rstest]
    #[case::degrees_f("Bake at 365 degrees F.")]
    #[case::degree_sign_f("Bake at 350°F.")]
    #[case::spaced_degree_sign_c("Bake at 180° C.")]
    #[case::bare_c("Bake at 180C for 20 minutes.")]
    #[case::spaced_bare_c("Heat the oil to 180 c.")]
    #[case::participle_bare_c("Heating the oil to 180C.")]
    #[case::ordinal_c("Preheat the oven to 160ºC.")]
    #[case::ordinal_bare("Roast at 180º until tender.")]
    #[case::bare_oven_number("Preheat the oven to 375.")]
    #[case::temperature_range("Bake at 350–375°F.")]
    #[case::centimeters("Cut into 3cm (1¼ inch) cubes.")]
    #[case::dimension_range("Cut into 2–3cm pieces.")]
    #[case::millimeters("Roll to 5 millimeters thick.")]
    fn test_instruction_temperatures_and_dimensions_do_not_scale(
        parser: RichParser,
        #[case] input: &str,
    ) {
        let parsed = parser.parse(input).unwrap();
        let measures: Vec<_> = parsed
            .iter()
            .filter_map(|chunk| match chunk {
                Chunk::Measure(measures) => Some(measures),
                Chunk::Text(_) | Chunk::Ing(_) => None,
            })
            .flatten()
            .collect();
        assert!(!measures.is_empty(), "no measures parsed: {parsed:?}");
        assert!(
            measures
                .iter()
                .all(|measure| measure.scale(2.0) == **measure),
            "scaled a temperature or dimension: {parsed:?}"
        );
    }

    /// Bare `C` becomes Celsius and bare unitless numbers become `Degree` only
    /// inside a clause-local heating target (`at`/`to` + heating cue + plausible
    /// temperature floor). Cup amounts and small counts stay scalable.
    #[rstest]
    #[case::bake_at("Bake at 180C.", Unit::Celsius)]
    #[case::cook_at("Cook at 180 C.", Unit::Celsius)]
    #[case::grill_about("Grill at about 200 C.", Unit::Celsius)]
    #[case::heating_participle("Heating the oil to 180C.", Unit::Celsius)]
    #[case::warm_temp("Warm milk to 60C.", Unit::Celsius)]
    #[case::ordinal_bare("Roast at 180º.", Unit::Degree)]
    #[case::oven_to_bare("Preheat the oven to 375.", Unit::Degree)]
    #[case::bake_at_bare("Bake at 425 until golden.", Unit::Degree)]
    #[case::heat_cup_milk("Heat 1 c milk.", Unit::Cup)]
    #[case::fry_cup_oil("Fry in 2 c oil.", Unit::Cup)]
    #[case::roast_cup_stock("Roast with 1 c stock.", Unit::Cup)]
    #[case::cross_sentence_heat("Remove from the heat. Add 2 c water.", Unit::Cup)]
    #[case::cook_reduced_cup("Cook until reduced to 1 c.", Unit::Cup)]
    #[case::simmer_reduced_cup("Simmer until reduced to 1 c.", Unit::Cup)]
    #[case::add_cups("Add 2 C water.", Unit::Cup)]
    #[case::reduce_heat_fraction("Reduce heat to 1/2.", Unit::Whole)]
    #[case::oven_rack_number("Move oven rack to 2.", Unit::Whole)]
    #[case::bake_count("Bake 2 loaves.", Unit::Other("loaf".into()))]
    fn test_temperature_disambiguation_by_context(
        parser: RichParser,
        #[case] input: &str,
        #[case] unit: Unit,
    ) {
        let parsed = parser.parse(input).unwrap();
        let units: Vec<_> = parsed
            .iter()
            .filter_map(|chunk| match chunk {
                Chunk::Measure(measures) => Some(measures),
                Chunk::Text(_) | Chunk::Ing(_) => None,
            })
            .flatten()
            .map(|m| m.unit().clone())
            .collect();
        assert_eq!(units, vec![unit], "{input}: {parsed:?}");
    }

    /// The presentation path scales ingredient quantities in an instruction but
    /// leaves descriptive dimensions, oven temperatures, and elapsed time fixed.
    /// This composes the actual shared rich parser with `Measure::scale`, which
    /// is what the native and WASM recipe views use.
    #[test]
    fn test_instruction_scaling_keeps_physical_constraints_fixed() {
        use crate::unit::{MeasureKind, Unit};

        let parsed = RichParser::default()
            .parse(
                "Add 1 cup (240 g) water; cut into 3cm cubes, then bake at 365 degrees F for 20 minutes.",
            )
            .unwrap();
        let measures: Vec<_> = parsed
            .iter()
            .filter_map(|chunk| match chunk {
                Chunk::Measure(measures) => Some(measures),
                Chunk::Text(_) | Chunk::Ing(_) => None,
            })
            .flatten()
            .collect();

        assert!(measures.iter().any(|measure| {
            measure.unit() == &Unit::Cup
                && measure.value() == 1.0
                && measure.scale(2.0).value() == 2.0
        }));
        assert!(measures.iter().any(|measure| {
            measure.unit() == &Unit::Gram
                && measure.value() == 240.0
                && measure.scale(2.0).value() == 480.0
        }));
        for kind in [
            MeasureKind::Length,
            MeasureKind::Temperature,
            MeasureKind::Time,
        ] {
            let measure = measures
                .iter()
                .find(|measure| measure.kind() == kind)
                .unwrap();
            assert_eq!(measure.scale(2.0), **measure, "scaled {kind}");
        }
    }

    #[test]
    fn test_fixed_instruction_ranges_preserve_bounds_and_surrounding_text() {
        let parsed = RichParser::default()
            .parse("Bake at 350–375°F; cut 2–3cm.")
            .unwrap();
        assert_eq!(
            parsed,
            vec![
                Chunk::Text("Bake at ".to_string()),
                Chunk::Measure(vec![Measure::with_range("°f", 350.0, 375.0)]),
                Chunk::Text("; cut ".to_string()),
                Chunk::Measure(vec![Measure::with_range("cm", 2.0, 3.0)]),
                Chunk::Text(".".to_string()),
            ]
        );
    }

    #[test]
    fn test_rich_dimension_preserves_the_existing_other_unit_wire_format() {
        let parsed = RichParser::default().parse("Cut 3cm pieces.").unwrap();
        let measure = parsed
            .iter()
            .find_map(|chunk| match chunk {
                Chunk::Measure(measures) => measures.first(),
                Chunk::Text(_) | Chunk::Ing(_) => None,
            })
            .unwrap();
        assert_eq!(measure.kind(), crate::unit::MeasureKind::Length);
        assert_eq!(serde_json::to_value(measure).unwrap()["unit"], "cm");
    }
}
