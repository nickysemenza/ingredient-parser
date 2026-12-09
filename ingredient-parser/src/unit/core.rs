use super::kind::MeasureKind;
use super::measure::is_nutrient_unit;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::str::FromStr;
use std::sync::LazyLock;

pub fn is_valid(units: &HashSet<String>, s: &str) -> bool {
    // A built-in unit, or a registered addon unit. Checked via `Unit::is_known`
    // rather than `from_str(..) != Other`, which allocated a throwaway
    // `Unit::Other(String)` on every miss — this runs for every unit token on
    // every parse.
    Unit::is_known(&singular(s)) || is_addon_unit(units, s)
}

/// Check if a string matches an addon unit (from the custom units set)
///
/// This does NOT check built-in units - use `is_valid` for that.
pub(crate) fn is_addon_unit(units: &HashSet<String>, s: &str) -> bool {
    units.contains(&s.to_lowercase())
}

// NOTE: deliberately NOT `#[non_exhaustive]` (considered for todo 009). The
// integration tests (`tests/units.rs`, `tests/parsing.rs`) — which compile as
// separate crates — construct `Unit` variants by value extensively (e.g.
// `Unit::Gram`, `Unit::Other(...)`), and `#[non_exhaustive]` forbids external
// variant construction (E0639). Hardening this would require routing all those
// constructions through an in-crate constructor; deferred as out of scope.
#[derive(Clone, PartialEq, PartialOrd, Debug, Eq, Hash, Serialize, Deserialize)]
pub enum Unit {
    Milligram,
    Gram,
    Kilogram,
    Liter,
    Deciliter,
    Centiliter,
    Milliliter,
    Teaspoon,
    Dessertspoon,
    Tablespoon,
    Cup,
    Pint,
    Quart,
    Gallon,
    FluidOunce,
    Stick,
    Ounce,
    Pound,
    Cent,
    Dollar,
    KCal,
    // time
    Day,
    Hour,
    Minute,
    Second,
    // temperature
    Fahrenheit,
    Celsius,
    /// Context-neutral degree (`°` or `"degrees"` without explicit F/C).
    Degree,
    // distance
    Inch,
    /// A bare natural item count (e.g. `"2 eggs"`, `"1 whole chicken"`).
    /// Distinct from [`Unit::Each`], which denotes an explicit retail/packaged
    /// `"each"` unit.
    Whole,
    /// An explicit `"each"` / `"ea"` count unit (e.g. retail/package unit),
    /// kept distinct from [`Unit::Whole`].
    Each,
    /// A recipe batch or sub-recipe count (`"batch"`, `"batches"`, `"recipe"`,
    /// `"recipes"`, `"quantity"`, `"quantities"`).
    Batch,
    // https://stackoverflow.com/a/77723851
    #[serde(untagged)]
    Other(String),
}

impl Unit {
    /// Canonicalize a unit.
    ///
    /// Built-in variants are already canonical and returned unchanged. An
    /// `Other` may hold a known alias when constructed directly (the variant is
    /// public), e.g. `Unit::Other("cup".into())`; such values are promoted to
    /// their built-in (`Unit::Cup`). A genuinely-unknown unit is normalized to
    /// its lowercase, singular form (e.g. `Other("Cloves")` -> `Other("clove")`).
    pub fn normalize(&self) -> Unit {
        match self {
            // `from_str` lower-cases/singularizes for lookup and promotes known
            // aliases; it only ever returns `Other` for truly-unknown units (and
            // never `Err`), in which case we canonicalize the stored text.
            Unit::Other(x) => match Unit::from_str(x) {
                Ok(Unit::Other(_)) | Err(()) => Unit::Other(singular(x).into_owned()),
                Ok(known) => known,
            },
            // Built-in variants hold no heap data, so this clone is a cheap copy;
            // taking `&self` lets callers normalize a borrow without cloning first.
            canonical => canonical.clone(),
        }
    }
    /// The unit's canonical string form. Built-in variants borrow a `&'static
    /// str`; only `Other(s)` allocates (to singularize), so `Display` and other
    /// output paths avoid a per-call `String` for the common case.
    pub fn to_str(&self) -> Cow<'static, str> {
        match self {
            Unit::Milligram => Cow::Borrowed("mg"),
            Unit::Gram => Cow::Borrowed("g"),
            Unit::Kilogram => Cow::Borrowed("kg"),
            Unit::Liter => Cow::Borrowed("l"),
            Unit::Deciliter => Cow::Borrowed("dl"),
            Unit::Centiliter => Cow::Borrowed("cl"),
            Unit::Milliliter => Cow::Borrowed("ml"),
            Unit::Teaspoon => Cow::Borrowed("tsp"),
            Unit::Dessertspoon => Cow::Borrowed("dsp"),
            Unit::Tablespoon => Cow::Borrowed("tbsp"),
            Unit::Cup => Cow::Borrowed("cup"),
            Unit::Pint => Cow::Borrowed("pint"),
            Unit::Quart => Cow::Borrowed("quart"),
            Unit::Gallon => Cow::Borrowed("gallon"),
            Unit::FluidOunce => Cow::Borrowed("fl oz"),
            Unit::Stick => Cow::Borrowed("stick"),
            Unit::Ounce => Cow::Borrowed("oz"),
            Unit::Pound => Cow::Borrowed("lb"),
            Unit::Cent => Cow::Borrowed("cent"),
            Unit::Dollar => Cow::Borrowed("$"),
            Unit::KCal => Cow::Borrowed("kcal"),
            Unit::Second => Cow::Borrowed("second"),
            Unit::Minute => Cow::Borrowed("minute"),
            Unit::Hour => Cow::Borrowed("hour"),
            Unit::Day => Cow::Borrowed("day"),
            Unit::Fahrenheit => Cow::Borrowed("fahrenheit"),
            Unit::Celsius => Cow::Borrowed("celsius"),
            Unit::Degree => Cow::Borrowed("degree"),
            Unit::Inch => Cow::Borrowed("\""),
            Unit::Whole => Cow::Borrowed("whole"),
            Unit::Each => Cow::Borrowed("each"),
            Unit::Batch => Cow::Borrowed("batch"),
            Unit::Other(s) => Cow::Owned(singular(s).into_owned()),
        }
    }

    /// The measurement category this unit belongs to. A pure function of the
    /// unit (no value needed), so the graph viz and other unit-only callers can
    /// classify a node without constructing a `Measure`. `Measure::kind`
    /// delegates here.
    pub fn kind(&self) -> MeasureKind {
        match self {
            // Weight units
            Unit::Milligram | Unit::Gram | Unit::Kilogram | Unit::Ounce | Unit::Pound => {
                MeasureKind::Weight
            }

            // Volume units
            Unit::Milliliter
            | Unit::Centiliter
            | Unit::Deciliter
            | Unit::Liter
            | Unit::Teaspoon
            | Unit::Dessertspoon
            | Unit::Tablespoon
            | Unit::Cup
            | Unit::Pint
            | Unit::Quart
            | Unit::Gallon
            | Unit::FluidOunce
            | Unit::Stick => MeasureKind::Volume,

            // Money units
            Unit::Cent | Unit::Dollar => MeasureKind::Money,

            // Time units
            Unit::Second | Unit::Minute | Unit::Hour | Unit::Day => MeasureKind::Time,

            // Temperature units
            Unit::Fahrenheit | Unit::Celsius | Unit::Degree => MeasureKind::Temperature,

            // Energy units
            Unit::KCal => MeasureKind::Calories,

            // Length units
            Unit::Inch => MeasureKind::Length,

            // Other/custom units
            Unit::Whole => MeasureKind::Other("whole".to_string()),
            Unit::Each => MeasureKind::Other("each".to_string()),
            Unit::Batch => MeasureKind::Other("batch".to_string()),
            Unit::Other(s) => {
                if is_length_unit(s) {
                    return MeasureKind::Length;
                }
                // Nutrient unit pattern like "g protein", "mg sodium", "ug vitamin_b12"
                if is_nutrient_unit(s) {
                    MeasureKind::Nutrient(s.clone())
                } else {
                    MeasureKind::Other(s.clone())
                }
            }
        }
    }
}

pub(super) static UNIT_MAPPINGS: &[(&str, Unit)] = &[
    ("mg", Unit::Milligram),
    ("milligram", Unit::Milligram),
    ("g", Unit::Gram),
    ("gram", Unit::Gram),
    ("kg", Unit::Kilogram),
    ("kilogram", Unit::Kilogram),
    ("l", Unit::Liter),
    ("liter", Unit::Liter),
    ("litre", Unit::Liter),
    ("dl", Unit::Deciliter),
    ("deciliter", Unit::Deciliter),
    ("decilitre", Unit::Deciliter),
    ("cl", Unit::Centiliter),
    ("centiliter", Unit::Centiliter),
    ("centilitre", Unit::Centiliter),
    ("ml", Unit::Milliliter),
    ("milliliter", Unit::Milliliter),
    ("millilitre", Unit::Milliliter),
    ("tsp", Unit::Teaspoon),
    ("teaspoon", Unit::Teaspoon),
    ("dsp", Unit::Dessertspoon),
    ("dessertspoon", Unit::Dessertspoon),
    ("tbsp", Unit::Tablespoon),
    ("tbs", Unit::Tablespoon),
    ("tbl", Unit::Tablespoon),
    ("tablespoon", Unit::Tablespoon),
    ("cup", Unit::Cup),
    ("c", Unit::Cup),
    ("pt", Unit::Pint),
    ("pint", Unit::Pint),
    ("quart", Unit::Quart),
    ("qt", Unit::Quart),
    ("q", Unit::Quart),
    ("gallon", Unit::Gallon),
    ("gal", Unit::Gallon),
    ("fl oz", Unit::FluidOunce),
    ("fl. oz", Unit::FluidOunce),
    ("fl. oz.", Unit::FluidOunce),
    ("fl oz.", Unit::FluidOunce),
    ("floz", Unit::FluidOunce),
    ("fluid oz", Unit::FluidOunce),
    ("fluid ounce", Unit::FluidOunce),
    ("stick", Unit::Stick),
    ("oz", Unit::Ounce),
    ("ounce", Unit::Ounce),
    ("lb", Unit::Pound),
    ("pound", Unit::Pound),
    ("cent", Unit::Cent),
    ("$", Unit::Dollar),
    ("dollar", Unit::Dollar),
    ("kcal", Unit::KCal),
    ("calorie", Unit::KCal),
    ("cal", Unit::KCal),
    // time
    ("second", Unit::Second),
    ("sec", Unit::Second),
    ("s", Unit::Second),
    ("minute", Unit::Minute),
    ("min", Unit::Minute),
    ("hour", Unit::Hour),
    ("hr", Unit::Hour),
    ("day", Unit::Day),
    // temperature
    ("fahrenheit", Unit::Fahrenheit),
    ("f", Unit::Fahrenheit),
    ("°f", Unit::Fahrenheit),
    ("ºf", Unit::Fahrenheit),
    ("celsius", Unit::Celsius),
    ("celcius", Unit::Celsius),
    ("°c", Unit::Celsius),
    ("ºc", Unit::Celsius),
    ("°", Unit::Degree),
    ("º", Unit::Degree),
    ("degree", Unit::Degree),
    // distance
    ("\"", Unit::Inch),
    ("inch", Unit::Inch),
    // count / batch
    ("whole", Unit::Whole),
    ("each", Unit::Each),
    ("ea", Unit::Each),
    ("batch", Unit::Batch),
    ("recipe", Unit::Batch),
    ("quantity", Unit::Batch),
];

/// O(1) lookup from string to Unit
static UNIT_MAP: LazyLock<HashMap<&'static str, Unit>> =
    LazyLock::new(|| UNIT_MAPPINGS.iter().map(|(s, u)| (*s, u.clone())).collect());

impl Unit {
    /// True if `s` (expected already singularized) maps to a built-in unit.
    /// Pure lookup — unlike `from_str`, it never allocates an `Other(String)`
    /// for the miss case, so it's safe to call on the parser hot path.
    pub(crate) fn is_known(s: &str) -> bool {
        UNIT_MAP.contains_key(s)
    }

    /// Whether this unit should be pluralized when its display quantity exceeds 1.
    /// Built-in abbreviations (`g`, `ml`, `oz`, `tsp`, `tbsp`, `fl oz`), length
    /// abbreviations (`cm`, `mm`, `in`), nutrient descriptors (`g protein`), and
    /// parenthesized qualifiers (`tsp (chopped)`) stay invariant.
    pub(crate) fn is_pluralizable(&self) -> bool {
        match self {
            Unit::Cup
            | Unit::Pint
            | Unit::Quart
            | Unit::Gallon
            | Unit::Stick
            | Unit::Cent
            | Unit::Second
            | Unit::Minute
            | Unit::Hour
            | Unit::Day
            | Unit::Batch => true,
            Unit::Other(s) => is_pluralizable_label(&singular(s)),
            _ => false,
        }
    }
}

/// Whether an already-singularized lowercase unit or count-noun label should
/// take plural inflection when formatted above 1.
pub(crate) fn is_pluralizable_label(norm: &str) -> bool {
    let norm = norm.trim();
    !norm.is_empty()
        && !is_length_unit(norm)
        && !is_nutrient_unit(norm)
        && !norm.contains(['(', ')', '%', '"', '°', 'º'])
        && !INVARIANT_ABBREVS.contains(&norm)
        && !crate::parser::vocab::SIZE_WORDS.contains(&norm)
        && !crate::parser::vocab::SIZE_UNIT_WORDS.contains(&norm)
}

/// Format an arbitrary unit or yield noun label for `max_value`, preserving
/// its authored spelling (unlike `Unit::from_str`, never collapsing aliases
/// such as `recipe` -> `batch` or `grams` -> `g`) while pluralizing countable
/// nouns above 1 and leaving abbreviations invariant.
pub(crate) fn format_unit_label(raw: &str, max_value: f64) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let base = singular(trimmed);
    if is_pluralizable_label(&base) && max_value > 1.0 {
        plural_noun(&base)
    } else {
        base.into_owned()
    }
}

impl FromStr for Unit {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        // `singular` lowercases internally, borrowing without allocation when the
        // input is already lowercase ASCII (the common case off a recipe line),
        // so there's no need for an unconditional `to_lowercase()` here.
        let s_norm = singular(s);
        // O(1) lookup using HashMap
        if let Some(unit) = UNIT_MAP.get(&*s_norm) {
            return Ok(unit.clone());
        }
        Ok(Unit::Other(s.to_string()))
    }
}

/// Length aliases deliberately remain `Unit::Other` to preserve the public unit
/// representation. Rich instruction parsing recognizes them explicitly, and
/// their semantic kind must remain fixed when recipe quantities scale.
fn is_length_unit(unit: &str) -> bool {
    matches!(
        singular(unit).as_ref(),
        "in" | "inch" | "cm" | "centimeter" | "centimetre" | "mm" | "millimeter" | "millimetre"
    )
}
impl fmt::Display for Unit {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}", self.to_str())
    }
}

/// Irregular culinary/unit plurals, as `(plural, singular)`. [`strip_plural`]
/// reads them one way and [`plural_noun`] the other, so the two cannot drift.
const IRREGULAR_PLURALS: &[(&str, &str)] = &[
    ("leaves", "leaf"),
    ("loaves", "loaf"),
    ("halves", "half"),
    ("knives", "knife"),
    ("tomatoes", "tomato"),
    ("potatoes", "potato"),
    ("mangoes", "mango"),
    ("anchovies", "anchovy"),
    ("berries", "berry"),
    ("pastries", "pastry"),
    ("patties", "patty"),
    ("cherries", "cherry"),
    ("strawberries", "strawberry"),
    ("blueberries", "blueberry"),
    ("raspberries", "raspberry"),
    ("cranberries", "cranberry"),
    ("blackberries", "blackberry"),
    ("boysenberries", "boysenberry"),
    ("gooseberries", "gooseberry"),
    ("elderberries", "elderberry"),
    ("mulberries", "mulberry"),
    ("chilies", "chili"),
    ("chillies", "chilli"),
    ("bellies", "belly"),
    ("candies", "candy"),
    ("curries", "curry"),
    ("gravies", "gravy"),
    ("jellies", "jelly"),
    ("quantities", "quantity"),
];

/// Words and abbreviations that end in `s` but are not plurals.
const INVARIANT_S: &[&str] = &[
    "tbs",
    "celsius",
    "celcius",
    "molasses",
    "coulis",
    "hummus",
    "couscous",
    "asparagus",
    "citrus",
    "series",
    "species",
    "oats",
    "grits",
    "greens",
    "nibs",
    "swiss",
    "bass",
    "octopus",
    "hibiscus",
];

/// Short abbreviations that may arrive as `Unit::Other` and must never take
/// a plural `-s` suffix when formatted.
const INVARIANT_ABBREVS: &[&str] = &[
    "cm", "mm", "in", "m", "ft", "yd", "pt", "qt", "gal", "pkg", "ct", "doz", "pc", "pcs", "ea",
    "oz", "lb", "g", "kg", "mg", "ml", "cl", "dl", "l", "tsp", "tbsp", "dsp", "fl oz", "kcal",
    "cal", "%",
];

fn strip_plural_word(word: &str) -> Cow<'_, str> {
    if let Some(fixed) = IRREGULAR_PLURALS
        .iter()
        .find_map(|(many, one)| (*many == word).then_some(*one))
    {
        return Cow::Borrowed(fixed);
    }

    if INVARIANT_S.contains(&word) {
        return Cow::Borrowed(word);
    }

    // Sibilant "-es" plurals ("glasses" -> "glass", "bunches" -> "bunch",
    // "boxes" -> "box", "batches" -> "batch", "dishes" -> "dish").
    if let Some(base) = word.strip_suffix("es")
        && (base.ends_with("ch")
            || base.ends_with("sh")
            || base.ends_with("ss")
            || base.ends_with('x')
            || base.ends_with('z'))
    {
        return Cow::Borrowed(base);
    }

    // Preserve singular nouns ending in "-ss" ("glass", "cress", "watercress"),
    // "-us" ("citrus", "hummus"), or "-is" ("coulis").
    if word.ends_with("ss") || word.ends_with("us") || word.ends_with("is") {
        return Cow::Borrowed(word);
    }

    // Preserve lone "s" from matching as a 0-char stem, while still stripping
    // regular plural "-s" on multi-char words ("cups" -> "cup", "cookies" ->
    // "cookie", "brookies" -> "brookie", "potpies" -> "potpie", "pancakes" ->
    // "pancake", "lbs" -> "lb"). Known "-ies" -> "-y" culinary nouns live in
    // `IRREGULAR_PLURALS` so unlisted `-ie` stems never get rewritten to `-y`.
    match word.strip_suffix('s') {
        Some(base) if !base.is_empty() => Cow::Borrowed(base),
        _ => Cow::Borrowed(word),
    }
}

/// Strip a plural suffix from an already-lowercase (singular or plural) unit
/// or count-noun phrase (inflecting its final word).
fn strip_plural(s: &str) -> Cow<'_, str> {
    let Some((head, last)) = s.rsplit_once(' ') else {
        return strip_plural_word(s);
    };
    let singular_last = strip_plural_word(last);
    if singular_last.as_ref() == last {
        Cow::Borrowed(s)
    } else {
        Cow::Owned(format!("{head} {singular_last}"))
    }
}

/// The plural of a singular noun phrase, pluralizing its last word: the
/// inverse of [`singular`] for countable nouns ("loaf" -> "loaves",
/// "batch" -> "batches", "berry" -> "berries", "pancake" -> "pancakes").
/// Invariant words ("celsius") stay as they are.
pub(crate) fn plural_noun(s: &str) -> String {
    let (head, last) = s.rsplit_once(' ').map_or(("", s), |(h, l)| (h, l));
    let many = if let Some((many, _)) = IRREGULAR_PLURALS.iter().find(|(_, one)| *one == last) {
        (*many).to_string()
    } else if INVARIANT_S.contains(&last) || INVARIANT_ABBREVS.contains(&last) || last.is_empty() {
        last.to_string()
    } else if ["ch", "sh", "ss", "x", "z"]
        .iter()
        .any(|end| last.ends_with(end))
    {
        format!("{last}es")
    } else if let Some(stem) = last.strip_suffix('y')
        && !stem.ends_with(['a', 'e', 'i', 'o', 'u'])
        && !stem.is_empty()
    {
        format!("{stem}ies")
    } else {
        format!("{last}s")
    };
    if head.is_empty() {
        many
    } else {
        format!("{head} {many}")
    }
}

/// Lowercase + strip a plural suffix from a unit word ("Scoops" -> "scoop",
/// "pouches" -> "pouch", "glasses" -> "glass", "glass" -> "glass"). Public
/// because downstream boundary code must relabel units with exactly the form
/// this parser would read off a recipe line — reimplementing the rule there
/// would drift.
pub fn singular(s: &str) -> Cow<'_, str> {
    // Fast path: if already lowercase ASCII, borrow directly when no irregular
    // rewrite allocates.
    if s.bytes().all(|b| !b.is_ascii_uppercase()) {
        strip_plural(s)
    } else {
        // Slow path: needs lowercasing
        let lowered = s.to_lowercase();
        Cow::Owned(strip_plural(&lowered).into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_plural_inverts_singular_and_guards_abbreviations() {
        for (one, many) in [
            ("pancake", "pancakes"),
            ("loaf", "loaves"),
            ("batch", "batches"),
            ("berry", "berries"),
            ("candy", "candies"),
            ("cookie", "cookies"),
            ("brookie", "brookies"),
            ("potpie", "potpies"),
            ("goodie", "goodies"),
            ("baggie", "baggies"),
            ("brie", "bries"),
            ("brownie", "brownies"),
            ("blondie", "blondies"),
            ("pie", "pies"),
            ("hand pie", "hand pies"),
            ("bay leaf", "bay leaves"),
            ("serving", "servings"),
            ("day", "days"),
            ("celsius", "celsius"),
            ("g", "g"),
            ("ml", "ml"),
            ("oz", "oz"),
            ("fl oz", "fl oz"),
        ] {
            assert_eq!(plural_noun(one), many, "plural_noun({one:?})");
            assert_eq!(singular(many), one, "singular({many:?})");
        }

        for invariant in [
            "g",
            "kg",
            "ml",
            "oz",
            "lb",
            "fl oz",
            "tsp",
            "tbsp",
            "cm",
            "mm",
            "in",
            "g protein",
            "tsp (chopped)",
            "large",
            "medium",
            "small",
            "extra large",
            "whole",
            "each",
        ] {
            let unit = Unit::from_str(invariant).unwrap_or(Unit::Other(invariant.to_string()));
            assert!(!unit.is_pluralizable(), "{invariant:?} must not pluralize");
        }

        for countable in [
            "cup", "pint", "quart", "gallon", "stick", "batch", "can", "loaf", "pancake",
            "serving", "candy", "hand pie",
        ] {
            let unit = Unit::from_str(countable).unwrap_or(Unit::Other(countable.to_string()));
            assert!(unit.is_pluralizable(), "{countable:?} should pluralize");
        }
    }

    #[test]
    fn test_singular_plural_suffixes() {
        // Bare trailing "s"
        assert_eq!(singular("cups"), "cup");
        assert_eq!(singular("slices"), "slice");
        assert_eq!(singular("recipes"), "recipe");
        assert_eq!(singular("pancakes"), "pancake");
        assert_eq!(singular("cookies"), "cookie");
        // Sibilant "-es" plurals strip the whole suffix ("bunche" was wrong)
        assert_eq!(singular("bunches"), "bunch");
        assert_eq!(singular("pinches"), "pinch");
        assert_eq!(singular("boxes"), "box");
        assert_eq!(singular("glasses"), "glass");
        assert_eq!(singular("batches"), "batch");
        assert_eq!(singular("quantities"), "quantity");
        assert_eq!(singular("Quantities"), "quantity");
        assert_eq!(singular("dishes"), "dish");
        // Irregulars
        assert_eq!(singular("leaves"), "leaf");
        assert_eq!(singular("loaves"), "loaf");
        assert_eq!(singular("halves"), "half");
        assert_eq!(singular("berries"), "berry");
        // Already singular & invariants stay put
        assert_eq!(singular("glass"), "glass");
        assert_eq!(singular("Glass"), "glass");
        assert_eq!(singular("tbs"), "tbs");
        assert_eq!(singular("bunch"), "bunch");
        assert_eq!(singular("box"), "box");
        assert_eq!(singular("Celsius"), "celsius");
        assert_eq!(singular("celcius"), "celcius");
        assert_eq!(singular("hummus"), "hummus");
        assert_eq!(singular("asparagus"), "asparagus");
    }

    #[test]
    fn test_is_addon_unit() {
        let custom_units: HashSet<String> =
            HashSet::from(["packet".to_string(), "slice".to_string()]);

        assert!(is_addon_unit(&custom_units, "packet"));
        assert!(is_addon_unit(&custom_units, "slice"));
        assert!(is_addon_unit(&custom_units, "PACKET")); // Case insensitive
        assert!(!is_addon_unit(&custom_units, "cup"));
        assert!(!is_addon_unit(&custom_units, "unknown"));
    }

    // `is_known` replaced `from_str(..) != Other` in the `is_valid` hot path to
    // avoid allocating a throwaway `Other(String)`. Guard that the two agree so
    // the refactor can't silently drift from the old semantics.
    #[test]
    fn test_is_known_matches_from_str() {
        for s in [
            "gram",
            "grams",
            "cup",
            "cups",
            "tablespoon",
            "quantity",
            "quantities",
            "°",
            "",
            "flour",
            "1",
            "xyzzy",
        ] {
            let norm = singular(s);
            let known_via_from_str = !matches!(Unit::from_str(&norm), Ok(Unit::Other(_)));
            assert_eq!(
                Unit::is_known(&norm),
                known_via_from_str,
                "is_known disagreed with from_str for {s:?}"
            );
        }
    }
}
