//! Cookbook-extraction artifacts: rendered baker's-percentage table columns,
//! table header rows, and EPUB mixed fractions whose `<sup>`/`<sub>` markup was
//! flattened without a space (`1<sup>1</sup>/<sub>2</sub>` → `11/2`).
//!
//! Each rewrite is an occurrence edit, so `decompose` spans stay aligned with
//! the authored line.

use super::{Edit, delete};

/// Byte offsets of the `|` cell separators outside parentheses and brackets.
/// `Flour (500 g | 4 cups)` has none: that pipe joins equivalents.
fn top_level_pipes(input: &str) -> Vec<usize> {
    let mut depth = 0usize;
    let mut pipes = Vec::new();
    for (i, c) in input.char_indices() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth = depth.saturating_sub(1),
            '|' if depth == 0 => pipes.push(i),
            _ => {}
        }
    }
    pipes
}

/// The cells between top-level pipes, trimmed.
fn table_cells(input: &str) -> Vec<&str> {
    let mut cells = Vec::new();
    let mut start = 0;
    for pipe in top_level_pipes(input) {
        cells.push(input[start..pipe].trim());
        start = pipe + 1;
    }
    cells.push(input[start..].trim());
    cells
}

/// A rendered percentage column: `BAKER’S %: 85%`, `Baker's percentage: 2.5%`,
/// `50%`, `0.2%`.
fn is_percent_cell(cell: &str) -> bool {
    crate::lazy_regex!(
        PERCENT_CELL,
        r"(?i)^\s*(?:(?:bakers?['’‘]?s?\s*(?:%|percent(?:age)?)|percent(?:age)?|%)\s*:\s*)?\d+(?:[.,]\d+)?\s*%\s*$"
    );
    PERCENT_CELL.is_match(cell)
}

/// Delete the trailing run of pipe-delimited percentage columns a cookbook
/// table renders after the ingredient (`WATER (850 g) | BAKER’S %: 85%` →
/// `WATER (850 g)`). A `%` outside a pipe cell (`chocolate (70%)`, `2% milk`)
/// is ingredient text and stays.
pub(super) fn bakers_percent_column_edits(input: &str) -> Vec<Edit> {
    let mut cut = input.len();
    for pipe in top_level_pipes(input).into_iter().rev() {
        if !is_percent_cell(&input[pipe + 1..cut]) {
            break;
        }
        cut = pipe;
    }
    let kept = input[..cut].trim_end();
    if cut == input.len() || kept.trim_start().is_empty() {
        return Vec::new();
    }
    vec![delete(kept.len()..input.len())]
}

/// Column-header vocabulary for cookbook ingredient tables.
fn is_column_header(cell: &str) -> bool {
    const HEADERS: &[&str] = &[
        "ingredient",
        "ingredients",
        "item",
        "items",
        "component",
        "components",
        "quantity",
        "quantities",
        "qty",
        "amount",
        "amounts",
        "measure",
        "measures",
        "measurement",
        "measurements",
        "weight",
        "weights",
        "volume",
        "volumes",
        "metric",
        "imperial",
        "us",
        "u.s.",
        "grams",
        "gram",
        "g",
        "ounces",
        "ounce",
        "oz",
        "cups",
        "cup",
        "ml",
        "baker's %",
        "bakers %",
        "baker's percent",
        "bakers percent",
        "baker's percentage",
        "bakers percentage",
        "percent",
        "percentage",
        "%",
        "note",
        "notes",
        "prep",
        "preparation",
    ];
    let lower = cell.trim().to_lowercase().replace(['’', '‘'], "'");
    // A unit qualifier names the column's unit: `Weight (g)`, `Volume (cups)`.
    let label = match lower.split_once('(') {
        Some((head, tail)) if tail.trim_end().ends_with(')') => head.trim(),
        _ => lower.as_str(),
    };
    HEADERS.contains(&label)
}

/// A rendered table header row: two or more pipe-delimited cells, no amounts,
/// every cell after the first a column header, and the first cell either a
/// column header (`Ingredient | Weight (g) | Baker’s %`) or the label of a
/// baker's-percentage group (`FLOUR | BAKER’S % | WEIGHT`).
pub(crate) fn is_table_header_line(input: &str) -> bool {
    if input
        .chars()
        .any(|c| c.is_ascii_digit() || crate::fraction::is_vulgar(c))
    {
        return false;
    }
    let cells = table_cells(input);
    let Some((first, rest)) = cells.split_first() else {
        return false;
    };
    if rest.is_empty() || cells.iter().any(|c| c.is_empty()) {
        return false;
    }
    if !rest.iter().all(|c| is_column_header(c)) {
        return false;
    }
    is_column_header(first) || rest.iter().any(|c| is_percent_header(c))
}

fn is_percent_header(cell: &str) -> bool {
    let lower = cell.trim().to_lowercase();
    lower.contains('%') || lower.contains("percent")
}

/// Units that corroborate a glued mixed fraction when they follow it.
const FRACTION_UNITS: &[&str] = &[
    "cup",
    "cups",
    "c",
    "tbsp",
    "tbs",
    "tablespoon",
    "tablespoons",
    "tsp",
    "teaspoon",
    "teaspoons",
    "t",
    "oz",
    "ounce",
    "ounces",
    "fl",
    "lb",
    "lbs",
    "pound",
    "pounds",
    "pint",
    "pints",
    "pt",
    "pts",
    "quart",
    "quarts",
    "qt",
    "qts",
    "gallon",
    "gallons",
    "gal",
    "gals",
    "ml",
    "l",
    "liter",
    "liters",
    "litre",
    "litres",
    "g",
    "gram",
    "grams",
    "kg",
    "stick",
    "sticks",
    "inch",
    "inches",
    "in",
    "cm",
    "can",
    "cans",
    "clove",
    "cloves",
    "slice",
    "slices",
    "bunch",
    "bunches",
    "sprig",
    "sprigs",
    "stalk",
    "stalks",
    "head",
    "heads",
    "loaf",
    "loaves",
    "sheet",
    "sheets",
    "piece",
    "pieces",
    "package",
    "packages",
    "pkg",
    "pkgs",
    "bag",
    "bags",
    "jar",
    "jars",
    "bottle",
    "bottles",
    "pinch",
    "pinches",
    "dash",
    "dashes",
    "small",
    "medium",
    "large",
];

/// Metric/imperial units that precede `/` in a dual-measure line
/// (`212 g/11/2 cups`).
const EQUIVALENT_UNITS: &[&str] = &["g", "kg", "ml", "l", "oz", "lb", "lbs"];

/// Words after which a quantity starts (`2 T plus 11/2 t`).
const QUANTITY_JOINERS: &[&str] = &["plus", "and", "to", "or"];

/// A reduced proper fraction printed in recipes.
fn is_kitchen_fraction(numerator: u8, denominator: u8) -> bool {
    matches!(
        (numerator, denominator),
        (b'1', b'2')
            | (b'1', b'3')
            | (b'2', b'3')
            | (b'1', b'4')
            | (b'3', b'4')
            | (b'1', b'8')
            | (b'3', b'8')
            | (b'5', b'8')
            | (b'7', b'8')
    )
}

/// A unit word follows, after optional spaces or a hyphen.
fn unit_follows(rest: &str) -> bool {
    let rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '-');
    let word_len = rest
        .find(|c: char| !c.is_ascii_alphabetic())
        .unwrap_or(rest.len());
    word_len > 0 && FRACTION_UNITS.contains(&rest[..word_len].to_ascii_lowercase().as_str())
}

/// `g/`, `ml/`, `lbs/`, … immediately precede the token.
fn equivalent_slash_precedes(before: &str) -> bool {
    let Some(head) = before.strip_suffix('/') else {
        return false;
    };
    let word_start = head
        .rfind(|c: char| !c.is_ascii_alphabetic())
        .map_or_default(|i| i + 1);
    EQUIVALENT_UNITS.contains(&head[word_start..].to_ascii_lowercase().as_str())
}

/// The token begins a quantity: at line start (after an opening paren), after
/// a joiner word, or after a dash.
fn quantity_starts(before: &str) -> bool {
    let head = before.trim_end();
    if head.trim_start_matches(['(', '[']).is_empty() {
        return true;
    }
    if head.ends_with(['-', '–', '—']) {
        return true;
    }
    if head.len() == before.len() {
        // A joiner word needs whitespace before the token.
        return false;
    }
    let word_start = head
        .rfind(|c: char| !c.is_ascii_alphabetic())
        .map_or_default(|i| i + 1);
    QUANTITY_JOINERS.contains(&head[word_start..].to_ascii_lowercase().as_str())
}

/// Split a whole number glued onto a kitchen fraction (`11/2` → `1 1/2`) when
/// the context shows it is a quantity: a unit follows, a dual-measure slash
/// precedes, or a quantity starts there. Ratios (`90/10`, `16/20`, `50/50`),
/// unreduced or improper fractions (`10/2`, `12/4`), and dates (`12/3/2026`)
/// are untouched.
pub(super) fn glued_fraction_edits(input: &str) -> Vec<Edit> {
    crate::lazy_regex!(GLUED, r"\d+/\d+");
    let bytes = input.as_bytes();
    GLUED
        .find_iter(input)
        .filter_map(|found| {
            let &[whole, numerator, b'/', denominator] = found.as_str().as_bytes() else {
                return None;
            };
            if whole == b'0' || !is_kitchen_fraction(numerator, denominator) {
                return None;
            }
            if found
                .start()
                .checked_sub(1)
                .and_then(|i| bytes.get(i))
                .is_some_and(|b| matches!(b, b'.' | b','))
            {
                return None;
            }
            let after = &input[found.end()..];
            let mut after_bytes = after.bytes();
            match (after_bytes.next(), after_bytes.next()) {
                (Some(b'/'), _) => return None,
                (Some(b'.' | b','), Some(next)) if next.is_ascii_digit() => return None,
                _ => {}
            }
            let before = &input[..found.start()];
            let corroborated =
                unit_follows(after) || equivalent_slash_precedes(before) || quantity_starts(before);
            corroborated.then(|| Edit {
                range: core::range::Range {
                    start: found.start(),
                    end: found.start() + 1,
                },
                replacement: format!("{} ", char::from(whole)),
            })
        })
        .collect()
}
