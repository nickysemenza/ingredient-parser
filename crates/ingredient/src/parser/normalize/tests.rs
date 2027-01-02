use super::*;
use rstest::rstest;

#[test]
fn rewrite_ids_are_unique() {
    crate::assert_stage_pipeline!(REWRITES);
}

#[rstest]
#[case::nbsp("1\u{a0}cup\u{a0}flour", "1 cup flour")]
#[case::no_nbsp("1 cup flour", "1 cup flour")]
fn test_strip_nbsp(#[case] input: &str, #[case] expected: &str) {
    assert_eq!(rewrite_text(RewriteId::Nbsp, input), expected);
}

#[rstest]
// Circled-number footnote markers are dropped.
#[case::circled("rye flour \u{2460}", "rye flour ")]
#[case::dingbat("salt \u{2776}", "salt ")]
// No marker → passes through unchanged.
#[case::clean("rye flour", "rye flour")]
fn test_strip_footnote_markers(#[case] input: &str, #[case] expected: &str) {
    assert_eq!(rewrite_text(RewriteId::FootnoteMarkers, input), expected);
}

#[rstest]
// A trailing asterisk/dagger footnote marker is dropped.
#[case::asterisk("shredded zucchini (see note)*", "shredded zucchini (see note)")]
#[case::dagger("kosher salt \u{2020}", "kosher salt")]
#[case::double_dagger("flour\u{2021}", "flour")]
// A mid-name asterisk is NOT trailing → left alone.
#[case::mid("2% milk", "2% milk")]
// No marker → unchanged.
#[case::clean("rye flour", "rye flour")]
fn test_strip_trailing_footnote_markers(#[case] input: &str, #[case] expected: &str) {
    assert_eq!(
        rewrite_text(RewriteId::TrailingFootnoteMarkers, input),
        expected
    );
}

#[rstest]
// Leading list bullets (en/em-dash, bullet, asterisk) are stripped.
#[case::en_dash("– shiitake mushrooms, whole", "shiitake mushrooms, whole")]
#[case::em_dash("— bean sprouts", "bean sprouts")]
#[case::bullet("• daikon, sliced", "daikon, sliced")]
#[case::ascii_hyphen("- firm tofu", "firm tofu")]
// A hyphenated leading token (no trailing space after the dash) is untouched.
#[case::hyphenated_name("all-purpose flour", "all-purpose flour")]
fn test_strip_leading_bullet(#[case] input: &str, #[case] expected: &str) {
    assert_eq!(
        rewrite_text(RewriteId::LeadingBullet, input).as_ref(),
        expected,
        "input: {input}"
    );
}

#[rstest]
// A redundant layer wrapping the whole parenthetical is collapsed.
#[case::doubled("1 pound ground pork ((450g))", "1 pound ground pork (450g)")]
#[case::tripled("flour (((sifted)))", "flour (sifted)")]
#[case::inner_whitespace("onion ( (150g) )", "onion ( 150g )")]
#[case::two_spans("a ((b)) c ((d))", "a (b) c (d)")]
#[case::whole_line("((1 egg))", "(1 egg)")]
// The inner parens do not span the whole content → not redundant.
#[case::alternatives("flour ((a) or (b))", "flour ((a) or (b))")]
#[case::siblings("flour (1 cup) (120g)", "flour (1 cup) (120g)")]
// Single layer and unbalanced input are untouched; an empty layer still peels.
#[case::single("1 pound ground pork (450g)", "1 pound ground pork (450g)")]
#[case::unbalanced("1 pound ground pork ((450g)", "1 pound ground pork ((450g)")]
#[case::empty_inner("flour (())", "flour ()")]
fn test_collapse_doubled_parens(#[case] input: &str, #[case] expected: &str) {
    assert_eq!(
        rewrite_text(RewriteId::CollapseDoubledParens, input).as_ref(),
        expected,
        "input: {input}"
    );
}

#[rstest]
#[case("\t2\tcups\nflour\r\n", "2 cups flour")]
#[case("•\t½\u{a0}cup\nflour①", "½ cup flour")]
#[case("flour (optional) (see page 12)", "flour (optional) (see page 12)")]
#[case("1 pound ground pork ((450g))", "1 pound ground pork (450g)")]
#[case(
    "2 batches of filling (2 pounds in total)",
    "2 batches of filling (2 pounds in total)"
)]
fn plain_and_mapped_lexical_paths_agree(#[case] input: &str, #[case] expected: &str) {
    assert_eq!(normalize_input(input), expected);
    let mapped = normalize_source(input);
    assert_eq!(mapped.text, expected);
    for (index, ch) in mapped.text.char_indices() {
        let origins = mapped.project(index..index + ch.len_utf8());
        assert!(!origins.is_empty());
        for origin in origins {
            assert!(input.is_char_boundary(origin.start));
            assert!(input.is_char_boundary(origin.end));
        }
    }
}

#[test]
fn mapped_repeated_words_keep_occurrence_identity() {
    let input = "• flour①\tflour";
    let mapped = normalize_source(input);
    assert_eq!(mapped.text, "flour flour");
    let first = input.find("flour").unwrap();
    let last = input.rfind("flour").unwrap();
    assert_eq!(
        mapped.project(0..5),
        vec![Range {
            start: first,
            end: first + 5
        }]
    );
    assert_eq!(
        mapped.project(6..11),
        vec![Range {
            start: last,
            end: last + 5
        }]
    );
}

#[test]
fn whitespace_collapse_does_not_reclaim_deleted_footnote() {
    let input = "flour ① flour";
    let source = normalize_source(input);
    assert_eq!(source.text, "flour flour");
    let marker = input.find('①').unwrap();
    assert!(
        source
            .project(0..source.text.len())
            .iter()
            .all(|range| { range.end <= marker || range.start >= marker + '①'.len_utf8() })
    );
}

#[rstest]
#[case::named_column("WATER (850 g) | BAKER’S %: 85%", "WATER (850 g)")]
#[case::decimal("FINE SEA SALT (25 g) | BAKER’S %: 2.5%", "FINE SEA SALT (25 g)")]
#[case::bare_percent("LEAVEN (500 g) | 50%", "LEAVEN (500 g)")]
#[case::small_percent("Yeast (2 g) | 0.2%", "Yeast (2 g)")]
#[case::straight_apostrophe("Rye flour (100 g) | Baker's %: 10%", "Rye flour (100 g)")]
#[case::two_columns("Water (700 g) | 70% | Baker's %: 70%", "Water (700 g)")]
#[case::page_ref(
    "Overnight poolish (see page 58) (250 g) | 25%",
    "Overnight poolish (see page 58) (250 g)"
)]
#[case::no_measure("Whole-grain Kamut flour | BAKER’S %: 60%", "Whole-grain Kamut flour")]
// `%` outside a pipe cell and pipes inside parentheses are ingredient text.
#[case::paren_percent(
    "454 g chopped bittersweet chocolate (70%)",
    "454 g chopped bittersweet chocolate (70%)"
)]
#[case::milk("2% milk", "2% milk")]
#[case::paren_pipe("Flour (500 g | 4 cups)", "Flour (500 g | 4 cups)")]
#[case::non_percent_column("Flour | Half Batch: 500 g", "Flour | Half Batch: 500 g")]
#[case::only_column("| 50%", "| 50%")]
fn test_strip_bakers_percent_columns(#[case] input: &str, #[case] expected: &str) {
    assert_eq!(
        rewrite_text(RewriteId::BakersPercentColumns, input).as_ref(),
        expected,
        "input: {input}"
    );
}

#[rstest]
#[case::after_weight("212 g/11/2 cups Kamut flour", "212 g/1 1/2 cups Kamut flour")]
#[case::thirds(
    "272 g/21/3 cups whole-grain barley flour",
    "272 g/2 1/3 cups whole-grain barley flour"
)]
#[case::two_thirds("255 g/22/3 cups walnuts", "255 g/2 2/3 cups walnuts")]
#[case::after_ml("300 ml/11/3 cups water", "300 ml/1 1/3 cups water")]
#[case::quarters(
    "680 g/43/4 cups whole-grain Kamut flour",
    "680 g/4 3/4 cups whole-grain Kamut flour"
)]
#[case::line_start("21/4 t baking powder", "2 1/4 t baking powder")]
#[case::line_start_paren("(13/4 t fine sea salt)", "(1 3/4 t fine sea salt)")]
#[case::after_plus(
    "37 g/2 T plus 11/2 t Same-Day Poolish (page 58)",
    "37 g/2 T plus 1 1/2 t Same-Day Poolish (page 58)"
)]
#[case::before_plus(
    "226 g/13/4 cups plus 2 T raw pistachios",
    "226 g/1 3/4 cups plus 2 T raw pistachios"
)]
#[case::hyphen_unit("a 11/2-inch piece of ginger", "a 1 1/2-inch piece of ginger")]
#[case::paren_percent(
    "454 g/22/3 cups chopped bittersweet chocolate (70%), preferably Valrhona",
    "454 g/2 2/3 cups chopped bittersweet chocolate (70%), preferably Valrhona"
)]
// Ratios, unreduced or improper fractions, dates, and uncorroborated tokens.
#[case::ratio("1 pound 90/10 ground beef", "1 pound 90/10 ground beef")]
#[case::count_ratio(
    "3 to 6 pounds fresh large shrimp in the shells (preferably 16/20 per pound)",
    "3 to 6 pounds fresh large shrimp in the shells (preferably 16/20 per pound)"
)]
#[case::half_and_half("50/50 Sablé Cookies", "50/50 Sablé Cookies")]
#[case::plain_fraction("1/2 cup sugar", "1/2 cup sugar")]
#[case::spaced_mixed("1 1/2 cups flour", "1 1/2 cups flour")]
#[case::zero_numerator("10/2", "10/2")]
#[case::unreduced("12/4", "12/4")]
#[case::date("12/3/2026", "12/3/2026")]
#[case::prose("Serve on 11/2", "Serve on 11/2")]
#[case::decimal_before("1.11/2 cups", "1.11/2 cups")]
fn test_unglue_mixed_fractions(#[case] input: &str, #[case] expected: &str) {
    assert_eq!(
        rewrite_text(RewriteId::GluedMixedFractions, input).as_ref(),
        expected,
        "input: {input}"
    );
}

#[rstest]
#[case::bakers_only("BAKER’S % | WEIGHT", true)]
#[case::flour_group("FLOUR | BAKER’S % | WEIGHT", true)]
#[case::additions_group("ADDITIONS | BAKER’S % | WEIGHT", true)]
#[case::unit_qualifier("Ingredient | Weight (g) | Baker’s %", true)]
#[case::generic("Ingredient | Quantity", true)]
#[case::row("WATER (850 g) | BAKER’S %: 85%", false)]
#[case::unlabelled_group("Flour | Weight", false)]
#[case::single_cell("Weight", false)]
#[case::food_cells("Salt | Pepper", false)]
#[case::paren_pipe("Flour (g | cups)", false)]
#[case::empty_cell("Ingredient | ", false)]
fn test_is_table_header_line(#[case] input: &str, #[case] expected: bool) {
    assert_eq!(is_table_header_line(input), expected, "input: {input}");
}

#[rstest]
#[case("WATER (850 g) | BAKER’S %: 85%", "WATER (850 g)")]
#[case("212 g/11/2 cups Kamut flour", "212 g/1 1/2 cups Kamut flour")]
#[case("• 21/4 t baking powder | 2.5%", "2 1/4 t baking powder")]
fn extraction_rewrites_keep_authored_origins(#[case] input: &str, #[case] expected: &str) {
    assert_eq!(normalize_input(input), expected);
    let mapped = normalize_source(input);
    assert_eq!(mapped.text, expected);
    for (index, ch) in mapped.text.char_indices() {
        assert!(!mapped.project(index..index + ch.len_utf8()).is_empty());
    }
}
