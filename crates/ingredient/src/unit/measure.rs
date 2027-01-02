use crate::unit::singular;
use crate::unit::{Unit, kind::MeasureKind};
use crate::util::{format_quantity, num_without_zeroes};
use crate::{IngredientError, IngredientResult};
use num_rational::Rational64;
use num_traits::{CheckedAdd, CheckedMul, Signed, ToPrimitive};
use serde::{Deserialize, Serialize, de::Deserializer, ser::Serializer};
use std::fmt;
use std::str::FromStr;
use tracing::debug;

/// Convert an `f64` quantity to an exact rational. Cooking fractions (½, ⅓, …)
/// and terminating decimals recover to their simple form via continued-fraction
/// approximation, so SAME-UNIT equality is exact (e.g. ⅓ == ⅓, not 0.333… ≈
/// 0.333…). NOTE: this exactness only holds within a single unit. Cross-unit
/// arithmetic (`normalize()` and the conversion graph) multiplies by `f64`
/// conversion factors and round-trips Rational64 → f64 → Rational64, so adding
/// measures of different units is approximate, not exact.
/// Input that `approximate_float` can't represent splits two ways. A finite
/// magnitude beyond `i64` range clamps to a sign-preserving extreme, so a
/// valid-but-enormous quantity stays enormous and ordered instead of silently
/// becoming 0 (which would corrupt the parse). Non-finite input — NaN or an
/// infinity, neither of which should reach here once `finite_double` guards the
/// number parsers and the conversion graph drops non-finite edge factors — maps
/// to 0, since saturating an infinity to `i64::MAX` would present garbage as a
/// real, astronomically large measurement.
fn to_rational(value: f64) -> Rational64 {
    Rational64::approximate_float(value).unwrap_or_else(|| {
        if !value.is_finite() {
            Rational64::from_integer(0)
        } else if value < 0.0 {
            Rational64::from_integer(i64::MIN)
        } else {
            Rational64::from_integer(i64::MAX)
        }
    })
}

/// Ensure a range reads low→high. A reversed range like "5 to 2 cups" is almost
/// certainly a transcription quirk, and downstream code assumes
/// `value <= upper_value`; swap so that invariant always holds. The upper-bound
/// -only form `(0.0, Some(upper))` ("up to 5") is already ordered, so it is left
/// untouched.
///
/// Generic over the bound type so [`Measure::scale`] can re-order exact
/// `Rational64` bounds without a lossy trip through `f64`; the constructors
/// still call it with `f64`.
fn ordered_bounds<T: PartialOrd + Copy>(value: T, upper_value: Option<T>) -> (T, Option<T>) {
    match upper_value {
        Some(upper) if upper < value => (upper, Some(value)),
        other => (value, other),
    }
}

/// Best-effort `f64` view of a rational (for arithmetic, conversion, and the
/// `value()` public accessor).
fn to_f64(value: Rational64) -> f64 {
    value.to_f64().unwrap_or(0.0)
}

/// The largest denominator we treat as a genuine cooking fraction. Real recipe
/// quantities are simple fractions (halves … up to roughly sixteenths/whole-cup
/// subdivisions); anything with a larger denominator is f64 noise, not a fraction
/// worth authoring. `128` covers every fraction the parser recognizes with margin.
///
/// The guard matters because the parser's mixed-number path accumulates in f64
/// ("1 2/3" → `1 + 0.666…` = `1.6666666666666665`), which `approximate_float`
/// then recovers as a *huge*-denominator rational rather than 5/3. Emitting that
/// as `"1 1125899906842625/1688849860263938"` would be worse than the plain
/// number, so we cap the denominator and let such values fall back to their f64
/// form (which round-trips exactly, since deserialization re-derives the same
/// rational from that same f64).
const MAX_COOKING_DENOM: i64 = 128;

/// Render a rational as an exact fraction string — `"N/D"`, or `"W N/D"` for a
/// mixed number — but only when it is *not* a terminating decimal and is a
/// plausible cooking fraction (denominator ≤ [`MAX_COOKING_DENOM`]). A rational
/// terminates as a decimal iff its reduced denominator's only prime factors are
/// 2 and 5; those (2, 0.5, 14.5, …) return `None` so the caller can emit a plain
/// number. Non-terminating values (⅔ = 2/3, ⅐ = 1/7) return the fraction form,
/// which round-trips exactly through the corpus's fraction-string parser.
fn rational_as_fraction_str(value: Rational64) -> Option<String> {
    // `Rational64` keeps the sign on the numerator and the denominator positive
    // in reduced form, but normalize defensively so the arithmetic below is sound
    // regardless.
    let (mut numer, mut denom) = (*value.numer(), *value.denom());
    if denom < 0 {
        numer = -numer;
        denom = -denom;
    }
    if denom == 1 {
        return None; // whole number → plain integer
    }
    if denom > MAX_COOKING_DENOM {
        return None; // f64 noise, not a cooking fraction → let the caller emit the number
    }
    // A reduced fraction terminates as a decimal iff its denominator's only prime
    // factors are 2 and 5. Strip those; anything left means the decimal repeats.
    let mut d = denom;
    while d % 2 == 0 {
        d /= 2;
    }
    while d % 5 == 0 {
        d /= 5;
    }
    if d == 1 {
        return None; // terminating decimal (½, ¼, 0.1, …)
    }

    let whole = numer / denom;
    let rem = (numer % denom).abs();
    if whole == 0 {
        Some(format!("{numer}/{denom}"))
    } else {
        // Mixed number "W N/D". The sign lives on the whole part and applies to
        // the whole quantity, so `parse_fraction_str` must subtract the
        // fraction when W is negative — "-1 1/3" is -4/3, not -2/3.
        Some(format!("{whole} {rem}/{denom}"))
    }
}

use super::conversion::{ConversionTarget, MeasureConversions};

#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[cfg_attr(feature = "wasm", derive(tsify_next::Tsify))]
// The TypeScript overrides below describe the *serialized* form (the custom
// serde functions), not the in-memory `Unit`/`Rational64`.
pub struct Measure {
    #[serde(
        serialize_with = "serialize_unit",
        deserialize_with = "deserialize_unit"
    )]
    #[cfg_attr(feature = "typescript", ts(type = "string"))]
    #[cfg_attr(feature = "wasm", tsify(type = "string"))]
    unit: Unit,
    // Stored as an exact rational so equality is exact; (de)serialized as f64 to
    // keep the JSON/wasm representation a plain number.
    #[serde(
        serialize_with = "serialize_rational",
        deserialize_with = "deserialize_rational"
    )]
    #[cfg_attr(feature = "typescript", ts(type = "number"))]
    #[cfg_attr(feature = "wasm", tsify(type = "number"))]
    value: Rational64,
    // Omitted when absent, so a point measure is `{unit, value}` (the shape
    // downstream amount types use); `null` still deserializes as absent.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "serialize_rational_opt",
        deserialize_with = "deserialize_rational_opt"
    )]
    #[cfg_attr(feature = "typescript", ts(as = "Option<f64>", optional))]
    #[cfg_attr(feature = "wasm", tsify(type = "number", optional))]
    upper_value: Option<Rational64>,
}

/// Serialize Unit as its canonical string form (e.g., "cup", "g", "$")
fn serialize_unit<S: Serializer>(unit: &Unit, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&unit.to_str())
}

/// Deserialize Unit from a string
fn deserialize_unit<'de, D: Deserializer<'de>>(d: D) -> Result<Unit, D::Error> {
    let s = String::deserialize(d)?;
    // `Unit::from_str` is infallible (the fallback arm is unreachable);
    // `normalize` singularizes unknown units.
    Ok(Unit::from_str(&s).unwrap_or(Unit::Other(s)).normalize())
}

/// Serialize a rational quantity as a plain JSON number (f64).
fn serialize_rational<S: Serializer>(value: &Rational64, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_f64(to_f64(*value))
}

/// Parse an *exact* fraction string into a `Rational64`.
///
/// Accepts `"N/D"` (e.g. `"2/3"`), mixed numbers `"W N/D"` (e.g. `"1 2/3"`),
/// and bare whole numbers `"2"`. Deliberately REJECTS decimal strings like
/// `"0.667"`: the whole point of the string form is to author exact fractions
/// without an f64 round-trip, so a decimal-in-a-string would silently
/// reintroduce the very footgun this exists to kill (`"0.667"` → 667/1000 ≠
/// ⅔). Authors wanting a decimal should write a plain JSON *number*, which
/// still flows through `approximate_float` and recovers cooking fractions.
fn parse_fraction_str(s: &str) -> Result<Rational64, String> {
    let s = s.trim();
    if s.is_empty() {
        return Err("empty amount string".to_string());
    }
    let int = |part: &str| -> Result<i64, String> {
        part.parse::<i64>()
            .map_err(|_| format!("invalid fraction {s:?}: {part:?} is not an integer"))
    };
    let rational = |num_den: &str| -> Result<Rational64, String> {
        let (n, d) = num_den
            .split_once('/')
            .ok_or_else(|| format!("invalid fraction {s:?}: expected N/D"))?;
        let d = int(d)?;
        if d == 0 {
            return Err(format!("invalid fraction {s:?}: zero denominator"));
        }
        Ok(Rational64::new(int(n)?, d))
    };

    match s.split_once(char::is_whitespace) {
        // Mixed number "W N/D": whole part plus a proper fraction. The sign
        // sits on the whole part and covers the whole quantity, so a negative
        // W SUBTRACTS the fraction — "-1 1/3" is -4/3, not -2/3.
        Some((whole, frac)) => {
            let whole = Rational64::from_integer(int(whole)?);
            let frac = rational(frac.trim_start())?;
            Ok(if whole.numer().is_negative() {
                whole - frac
            } else {
                whole + frac
            })
        }
        // No space: a bare fraction "N/D", or a whole number "W". A decimal
        // string is rejected so the exact-f64 footgun can't return via quoting.
        None if s.contains('/') => rational(s),
        None if s.contains('.') => Err(format!(
            "invalid amount {s:?}: decimal strings are rejected; write a JSON number or a fraction like \"2/3\""
        )),
        None => Ok(Rational64::from_integer(int(s)?)),
    }
}

/// serde `Visitor` accepting either a JSON number (existing `approximate_float`
/// behavior, for full backward compatibility) or an exact fraction string
/// (`"2/3"`, `"1 2/3"`). See [`parse_fraction_str`] for the string grammar.
struct RationalVisitor;

impl serde::de::Visitor<'_> for RationalVisitor {
    type Value = Rational64;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a number or an exact fraction string like \"2/3\" or \"1 2/3\"")
    }

    fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<Self::Value, E> {
        Ok(to_rational(v))
    }

    fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Self::Value, E> {
        Ok(Rational64::from_integer(v))
    }

    fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Self::Value, E> {
        Ok(to_rational(v as f64))
    }

    fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
        parse_fraction_str(v).map_err(E::custom)
    }
}

/// Deserialize a JSON number or exact fraction string into an exact rational.
fn deserialize_rational<'de, D: Deserializer<'de>>(d: D) -> Result<Rational64, D::Error> {
    d.deserialize_any(RationalVisitor)
}

fn serialize_rational_opt<S: Serializer>(
    value: &Option<Rational64>,
    s: S,
) -> Result<S::Ok, S::Error> {
    value.map(to_f64).serialize(s)
}

fn deserialize_rational_opt<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<Option<Rational64>, D::Error> {
    /// Newtype so we can reuse [`RationalVisitor`] inside an `Option`.
    struct Wrap(Rational64);
    impl<'de> Deserialize<'de> for Wrap {
        fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            deserialize_rational(d).map(Wrap)
        }
    }
    Ok(Option::<Wrap>::deserialize(d)?.map(|w| w.0))
}

// Multiplication factors for unit conversions
const TSP_TO_DSP: f64 = 2.0;
const TSP_TO_TBSP: f64 = 3.0;
// 1 fl oz = 2 tbsp = 6 tsp (the table below is teaspoons-per-from-unit)
const TSP_TO_FL_OZ: f64 = TSP_TO_TBSP * 2.0;
// Bridge between the two volume normalization bases (teaspoon for the US/spoon family,
// milliliter for the metric family). Fixed geometric ratio, density-independent:
// 1 US tsp = 4.92892 ml (keeps cup = 48 tsp = 236.59 ml consistent). Seeded into the
// conversion graph so US and metric volumes interconvert; see conversion.rs make_graph.
pub(crate) const TSP_TO_ML: f64 = 4.92892;
// The tiny volumetric kitchen units, in teaspoons. Like tsp↔ml these are fixed
// conventions, not densities: the standard US mini-measuring-spoon set defines a
// halving ladder where each unit is half the one above it (dash = ½ tsp/4,
// pinch = ½ dash). That internal consistency is why a pinch is 1/16 tsp here and
// not the 1/8 sometimes quoted — 1/8 tsp is the *dash*. Applied in
// conversion.rs's convert path, not seeded as graph nodes; see
// `tiny_volume_in_tsp`.
pub(crate) const DASH_TO_TSP: f64 = 1.0 / 8.0;
pub(crate) const PINCH_TO_TSP: f64 = 1.0 / 16.0;
const MG_TO_G: f64 = 0.001;
const G_TO_K: f64 = 1000.0;
const CL_TO_ML: f64 = 10.0;
const DL_TO_ML: f64 = 100.0;
const CUP_TO_PINT: f64 = 2.0;
const CUP_TO_QUART: f64 = 4.0;
const QUART_TO_GALLON: f64 = 4.0;
const TSP_TO_CUP: f64 = 48.0;
// Standard US culinary stick (butter/shortening): 1 stick = 1/2 cup = 24 tsp (= 4 oz).
const TSP_TO_STICK: f64 = TSP_TO_CUP * 0.5;
const GRAM_TO_OZ: f64 = 28.3495;
const OZ_TO_LB: f64 = 16.0;
const CENTS_TO_DOLLAR: f64 = 100.0;
const SEC_TO_MIN: f64 = 60.0;
const SEC_TO_HOUR: f64 = 3600.0;
const SEC_TO_DAY: f64 = 86400.0;

/// Normalization rule: convert `from` unit to `to_base` unit by multiplying by `factor`
struct NormalizationRule {
    from: Unit,
    to_base: Unit,
    factor: f64,
}

/// Rules for normalizing units to their base units
static NORMALIZATION_RULES: &[NormalizationRule] = &[
    // Weight: normalize to grams
    NormalizationRule {
        from: Unit::Milligram,
        to_base: Unit::Gram,
        factor: MG_TO_G,
    },
    NormalizationRule {
        from: Unit::Kilogram,
        to_base: Unit::Gram,
        factor: G_TO_K,
    },
    NormalizationRule {
        from: Unit::Ounce,
        to_base: Unit::Gram,
        factor: GRAM_TO_OZ,
    },
    NormalizationRule {
        from: Unit::Pound,
        to_base: Unit::Gram,
        factor: GRAM_TO_OZ * OZ_TO_LB,
    },
    // Volume: normalize to teaspoons (or milliliters)
    NormalizationRule {
        from: Unit::Centiliter,
        to_base: Unit::Milliliter,
        factor: CL_TO_ML,
    },
    NormalizationRule {
        from: Unit::Deciliter,
        to_base: Unit::Milliliter,
        factor: DL_TO_ML,
    },
    NormalizationRule {
        from: Unit::Liter,
        to_base: Unit::Milliliter,
        factor: G_TO_K,
    },
    NormalizationRule {
        from: Unit::Dessertspoon,
        to_base: Unit::Teaspoon,
        factor: TSP_TO_DSP,
    },
    NormalizationRule {
        from: Unit::Tablespoon,
        to_base: Unit::Teaspoon,
        factor: TSP_TO_TBSP,
    },
    NormalizationRule {
        from: Unit::Cup,
        to_base: Unit::Teaspoon,
        factor: TSP_TO_CUP,
    },
    NormalizationRule {
        from: Unit::Pint,
        to_base: Unit::Teaspoon,
        factor: CUP_TO_PINT * TSP_TO_CUP,
    },
    NormalizationRule {
        from: Unit::Quart,
        to_base: Unit::Teaspoon,
        factor: CUP_TO_QUART * TSP_TO_CUP,
    },
    NormalizationRule {
        from: Unit::Gallon,
        to_base: Unit::Teaspoon,
        factor: QUART_TO_GALLON * CUP_TO_QUART * TSP_TO_CUP, // 4 * 4 * 48 = 768 tsp/gal
    },
    NormalizationRule {
        from: Unit::FluidOunce,
        to_base: Unit::Teaspoon,
        factor: TSP_TO_FL_OZ,
    },
    NormalizationRule {
        from: Unit::Stick,
        to_base: Unit::Teaspoon,
        factor: TSP_TO_STICK,
    },
    // Money: normalize to cents
    NormalizationRule {
        from: Unit::Dollar,
        to_base: Unit::Cent,
        factor: CENTS_TO_DOLLAR,
    },
    // Time: normalize to seconds
    NormalizationRule {
        from: Unit::Minute,
        to_base: Unit::Second,
        factor: SEC_TO_MIN,
    },
    NormalizationRule {
        from: Unit::Hour,
        to_base: Unit::Second,
        factor: SEC_TO_HOUR,
    },
    NormalizationRule {
        from: Unit::Day,
        to_base: Unit::Second,
        factor: SEC_TO_DAY,
    },
];

/// Find the normalization rule for a given unit
fn find_normalization_rule(unit: &Unit) -> Option<&'static NormalizationRule> {
    NORMALIZATION_RULES.iter().find(|rule| &rule.from == unit)
}

/// Known nutrient unit prefixes (mass/energy units used for nutrients)
static NUTRIENT_UNIT_PREFIXES: &[&str] = &["g", "mg", "ug", "µg", "mcg", "kcal", "iu"];

/// Known nutrient names that follow the unit prefix, in their canonical
/// *singular* form — `is_nutrient_unit` singularizes the descriptor before
/// matching, so a unit that has been normalized ("g carbs" -> "g carb") is still
/// recognized. `carb` is the only entry that differs from its plural input
/// form; the rest are already singular.
static NUTRIENT_NAMES: &[&str] = &[
    "protein",
    "fat",
    "carb",
    "fiber",
    "calcium",
    "iron",
    "magnesium",
    "potassium",
    "sodium",
    "zinc",
    "selenium",
    "cholesterol",
    "saturated_fat",
    "vitamin_a",
    "vitamin_b6",
    "vitamin_b12",
    "vitamin_c",
    "vitamin_d",
    "vitamin_e",
    "vitamin_k",
    "folate",
];

/// Check if a unit string represents a nutrient (e.g., "g protein", "mg sodium")
pub(crate) fn is_nutrient_unit(s: &str) -> bool {
    let mut parts = s.split_whitespace();
    let (Some(prefix), Some(name), None) = (parts.next(), parts.next(), parts.next()) else {
        return false; // require exactly two whitespace-separated tokens
    };
    let prefix = prefix.to_lowercase();
    // Singularize the descriptor so the normalized form ("carbs" -> "carb") still
    // matches — `make_graph`/`normalize` singularize units, so the classifier has
    // to agree or a normalized nutrient unit reads as `other:*` instead.
    let lowered = name.to_lowercase();
    let name = singular(&lowered);
    NUTRIENT_UNIT_PREFIXES.contains(&prefix.as_str()) && NUTRIENT_NAMES.contains(&name.as_ref())
}

impl Measure {
    pub(crate) fn new_with_upper(unit: Unit, value: f64, upper_value: Option<f64>) -> Measure {
        let (value, upper_value) = ordered_bounds(value, upper_value);
        Measure {
            unit,
            value: to_rational(value),
            upper_value: upper_value.map(to_rational),
        }
    }
    /// Change only the unit label, retaining the exact rational bounds.
    pub(crate) fn relabel_unit(&self, unit: &str) -> Self {
        let mut measure = self.clone();
        measure.unit = Self::new(unit, 1.0).unit;
        measure
    }

    pub fn unit(&self) -> &Unit {
        &self.unit
    }
    /// Get the primary value of this measure
    pub fn value(&self) -> f64 {
        to_f64(self.value)
    }
    /// Get the upper value of this measure (for ranges like "2-3 cups")
    pub fn upper_value(&self) -> Option<f64> {
        self.upper_value.map(to_f64)
    }

    /// The exact `"N/D"` (or `"W N/D"` mixed) fraction string for the primary
    /// value, but *only* when its `f64` view is a non-terminating decimal
    /// (⅔ → `"2/3"`). Returns `None` for values that render exactly as a decimal
    /// (2, 0.5, 14.5), so a caller can prefer the plain JSON number there.
    ///
    /// This backs the corpus-authoring path (`food-cli ingredient parse
    /// --emit-corpus-row`): the corpus stores `value` as a JSON number, and a
    /// non-terminating f64 like `0.6666…` would not round-trip to the exact ⅔ the
    /// parser produced. Emitting the fraction string preserves the exact rational.
    pub fn value_as_fraction_str(&self) -> Option<String> {
        rational_as_fraction_str(self.value)
    }

    /// Like [`value_as_fraction_str`](Self::value_as_fraction_str) for the upper
    /// bound of a range. `None` when there is no upper bound *or* it renders
    /// exactly as a decimal.
    pub fn upper_value_as_fraction_str(&self) -> Option<String> {
        self.upper_value.and_then(rational_as_fraction_str)
    }
    /// Normalize this measure to its base unit
    ///
    /// Converts units like cups to teaspoons, kg to grams, etc.
    /// Uses the NORMALIZATION_RULES table for conversion factors.
    pub(crate) fn normalize(&self) -> Measure {
        // Handle custom units - normalize the unit name (singularize)
        if let Unit::Other(x) = &self.unit {
            return Measure {
                unit: Unit::Other(singular(x).into_owned()),
                value: self.value,
                upper_value: self.upper_value,
            };
        }

        // Look up conversion rule in the table
        if let Some(rule) = find_normalization_rule(&self.unit) {
            return Measure {
                unit: rule.to_base.clone(),
                value: to_rational(self.value() * rule.factor),
                upper_value: self.upper_value().map(|x| to_rational(x * rule.factor)),
            };
        }

        // Unit is already a base unit, return as-is
        self.clone()
    }
    pub fn add(&self, b: Measure) -> IngredientResult<Measure> {
        debug!("adding {:?} to {:?}", self, b);

        let b_kind = b.kind();
        let self_kind = self.kind();

        if self_kind != b_kind {
            // A custom-unit rhs that doesn't match keeps self: unknown units must not
            // poison an otherwise-valid sum. Matching kinds — including identical
            // custom kinds like clove+clove or whole+whole — fall through and add.
            if matches!(b_kind, MeasureKind::Other(_)) {
                return Ok(self.clone());
            }
            return Err(IngredientError::MeasureError {
                operation: "add".to_string(),
                reason: format!(
                    "Cannot add measures of different kinds: {self_kind:?} and {b_kind:?}"
                ),
            });
        }
        let left = self.normalize();
        let mut right = b.normalize();

        if left.unit != right.unit {
            let Some(factor) = add_bridge_factor(&right.unit, &left.unit) else {
                return Err(IngredientError::MeasureError {
                    operation: "add".to_string(),
                    reason: format!(
                        "Cannot add measures with incompatible base units: {} and {}",
                        left.unit, right.unit
                    ),
                });
            };
            let scale = |a: Rational64| -> Rational64 {
                a.checked_mul(&factor)
                    .unwrap_or_else(|| to_rational(to_f64(a) * to_f64(factor)))
            };
            right.value = scale(right.value);
            if let Some(upper) = right.upper_value {
                right.upper_value = Some(scale(upper));
            }
            right.unit = left.unit.clone();
        }

        // Exact rational add, but fall back to f64 if the i64 numerator/denominator
        // math would overflow. `num_rational`'s `+` panics (debug) / wraps (release)
        // on overflow; large quantities scaled by conversion factors can reach that,
        // so guard it to uphold the parser's "never panics" contract.
        let checked_add = |a: Rational64, b: Rational64| -> Rational64 {
            a.checked_add(&b)
                .unwrap_or_else(|| to_rational(to_f64(a) + to_f64(b)))
        };

        Ok(Measure {
            unit: left.unit.clone(),
            value: checked_add(left.value, right.value),
            upper_value: match (left.upper_value, right.upper_value) {
                (Some(a), Some(b)) => Some(checked_add(a, b)),
                (None, None) => None,
                (None, Some(b)) => Some(checked_add(left.value, b)),
                (Some(a), None) => Some(checked_add(a, right.value)),
            },
        })
    }
    /// Scale this measure by `factor`, keeping the value exact.
    ///
    /// The multiply happens on the stored [`Rational64`], so the result is the
    /// exact rational rather than an `f64` approximation of it: `⅓ cup` scaled
    /// by 7 and then by 3 is exactly `7`, where the same arithmetic in `f64`
    /// lands on `6.999999999999999`.
    ///
    /// Note this is not usually visible in rendered output — [`format_quantity`]
    /// matches vulgar fractions within a tolerance, so it prints "7 cups"
    /// either way. Exactness matters for the things with no tolerance:
    /// `PartialEq`/`Hash` (so scaled measures dedup and compare), and
    /// [`value_as_fraction_str`](Self::value_as_fraction_str), which declines
    /// past a cooking-fraction denominator cap and so decides whether a scaled value can be
    /// authored back into the corpus as a clean fraction.
    ///
    /// Measures whose kind is not scalable — length, time, temperature, money,
    /// calories, nutrients (see [`MeasureKind::is_scalable`]) — come back
    /// unchanged: doubling a recipe leaves a 9-inch pan at 9 inches. A
    /// non-finite `factor` is likewise a no-op, since the f64→rational conversion would
    /// clamp it and silently turn "2 cups" into `i64::MAX` cups.
    ///
    /// Both bounds of a range scale, and the low→high invariant holds even
    /// under a negative factor.
    ///
    /// Exact for any result representable as `i64/i64`; beyond that the
    /// operation degrades to `f64` precision rather than wrapping or panicking,
    /// matching [`Measure::add`].
    ///
    /// # Example
    /// ```
    /// use ingredient::unit::Measure;
    /// let third = Measure::new("cup", 1.0 / 3.0);
    /// assert_eq!(third.scale(3.0).to_string(), "1 cup");
    ///
    /// // A length is not a quantity, so it does not scale.
    /// let pan = Measure::new("inch", 9.0);
    /// assert_eq!(pan.scale(2.0), pan);
    /// ```
    pub fn scale(&self, factor: f64) -> Measure {
        if !factor.is_finite() || factor == 1.0 || !self.kind().is_scalable() {
            return self.clone();
        }

        let f = to_rational(factor);
        // Same overflow policy as `add`: `*` panics (debug) / wraps (release),
        // and a wrapped quantity is worse than an imprecise one.
        let mul = |a: Rational64| -> Rational64 {
            a.checked_mul(&f)
                .unwrap_or_else(|| to_rational(to_f64(a) * factor))
        };

        // NOT `normalize()`: it would re-unit `1 cup × 2` as `96 tsp`, and it
        // round-trips through f64.
        let (value, upper_value) = ordered_bounds(mul(self.value), self.upper_value.map(mul));
        Measure {
            unit: self.unit.clone(),
            value,
            upper_value,
        }
    }

    /// Create a new measure from a unit string and value
    ///
    /// # Arguments
    /// * `unit` - The unit string (e.g., "cups", "grams")
    /// * `value` - The numeric value
    ///
    /// # Example
    /// ```
    /// use ingredient::unit::Measure;
    /// let m = Measure::new("cups", 2.0);
    /// ```
    pub fn new(unit: &str, value: f64) -> Measure {
        Measure::from_parts(unit, value, None)
    }

    /// Create a new measure with a range (lower to upper value)
    ///
    /// # Arguments
    /// * `unit` - The unit string (e.g., "cups", "grams")
    /// * `lower` - The lower bound of the range
    /// * `upper` - The upper bound of the range
    ///
    /// # Example
    /// ```
    /// use ingredient::unit::Measure;
    /// let m = Measure::with_range("cups", 2.0, 3.0);
    /// ```
    pub fn with_range(unit: &str, lower: f64, upper: f64) -> Measure {
        Measure::from_parts(unit, lower, Some(upper))
    }

    /// Create a measure from parts (core implementation)
    ///
    /// This is the low-level constructor used by `new` and `with_range`.
    pub(crate) fn from_parts(unit: &str, value: f64, upper_value: Option<f64>) -> Measure {
        let normalized_unit = singular(unit);
        let unit =
            Unit::from_str(&normalized_unit).unwrap_or(Unit::Other(normalized_unit.into_owned()));

        let (value, upper_value) = ordered_bounds(value, upper_value);
        Measure {
            unit,
            value: to_rational(value),
            upper_value: upper_value.map(to_rational),
        }
    }
    /// Get the kind/category of this measurement (weight, volume, time, etc.).
    /// The category depends only on the unit, so this delegates to
    /// [`Unit::kind`] (which graph/unit-only callers can use without a value).
    pub fn kind(&self) -> MeasureKind {
        self.unit.kind()
    }

    /// Multiply this per-unit measure by a count measure (handling ranges on
    /// either side via exact interval multiplication `[a, b] * [c, d] = [a*c, b*d]`).
    ///
    /// Used for container sizes like `2 (14.5 oz) cans` -> `14.5 oz * 2 = 29 oz`,
    /// or `4 (4-6 oz) fillets` -> `16-24 oz`. Returns `None` if `self` is not
    /// scalable (e.g. a descriptive length/temperature).
    pub fn mul_by_count(&self, count: &Measure) -> Option<Measure> {
        if !self.kind().is_scalable() {
            return None;
        }
        let mul = |a: Rational64, b: Rational64| -> Rational64 {
            a.checked_mul(&b)
                .unwrap_or_else(|| to_rational(to_f64(a) * to_f64(b)))
        };
        let lower = mul(self.value, count.value);
        let upper = match (self.upper_value, count.upper_value) {
            (None, None) => None,
            (Some(su), None) => Some(mul(su, count.value)),
            (None, Some(cu)) => Some(mul(self.value, cu)),
            (Some(su), Some(cu)) => Some(mul(su, cu)),
        };
        let (value, upper_value) = ordered_bounds(lower, upper);
        Some(Measure {
            unit: self.unit.clone(),
            value,
            upper_value,
        })
    }

    pub fn denormalize(&self) -> Measure {
        let (u, f) = match &self.unit {
            Unit::Gram => (Unit::Gram, 1.0),
            Unit::Milliliter => (Unit::Milliliter, 1.0),
            Unit::Teaspoon => match self.value() {
                // only for these measurements to we convert to the best fit, others stay bare due to the nature of the values
                m if { m < 3.0 } => (Unit::Teaspoon, 1.0),
                m if { m < 12.0 } => (Unit::Tablespoon, TSP_TO_TBSP),
                m if { m < CUP_TO_QUART * TSP_TO_CUP } => (Unit::Cup, TSP_TO_CUP),
                _ => (Unit::Quart, CUP_TO_QUART * TSP_TO_CUP),
            },
            Unit::Cent => (Unit::Dollar, CENTS_TO_DOLLAR),
            Unit::KCal => (Unit::KCal, 1.0),
            Unit::Second => match self.value() {
                // only for these measurements to we convert to the best fit, others stay bare due to the nature of the values
                m if { m < SEC_TO_MIN } => (Unit::Second, 1.0),
                m if { m < SEC_TO_HOUR } => (Unit::Minute, SEC_TO_MIN),
                m if { m < SEC_TO_DAY } => (Unit::Hour, SEC_TO_HOUR),
                _ => (Unit::Day, SEC_TO_DAY),
            },
            Unit::Inch => (Unit::Inch, 1.0),
            Unit::Other(o) => (Unit::Other(o.clone()), 1.0),
            Unit::Milligram
            | Unit::Kilogram
            | Unit::Deciliter
            | Unit::Centiliter
            | Unit::Liter
            | Unit::Dessertspoon
            | Unit::Tablespoon
            | Unit::Cup
            | Unit::Pint
            | Unit::Quart
            | Unit::Gallon
            | Unit::FluidOunce
            | Unit::Stick
            | Unit::Ounce
            | Unit::Pound
            | Unit::Dollar
            | Unit::Fahrenheit
            | Unit::Celsius
            | Unit::Degree
            | Unit::Whole
            | Unit::Each
            | Unit::Batch
            | Unit::Minute
            | Unit::Hour
            | Unit::Day => return self.clone(),
        };
        Measure {
            unit: u,
            value: to_rational(self.value() / f),
            upper_value: self.upper_value().map(|x| to_rational(x / f)),
        }
    }

    /// Format this measure with the larger units a shopper would expect on a list.
    ///
    /// This is intentionally opt-in: [`std::fmt::Display`] continues to render
    /// the parser's regular denormalized form. Grams only become pounds at one
    /// pound, and milliliters only become liters at one liter; every other unit
    /// uses the regular formatter unchanged.
    pub fn format_shopper(&self) -> String {
        let measure = self.denormalize();
        let value = measure.value();
        let (unit, factor) = match measure.unit() {
            Unit::Gram if value >= GRAM_TO_OZ * OZ_TO_LB => (Unit::Pound, GRAM_TO_OZ * OZ_TO_LB),
            Unit::Milliliter if value >= G_TO_K => (Unit::Liter, G_TO_K),
            _ => return measure.to_string(),
        };

        Measure::new_with_upper(
            unit,
            value / factor,
            measure.upper_value().map(|upper| upper / factor),
        )
        .to_string()
    }

    /// Convert this measure to a target kind using user-provided mappings.
    pub fn convert_measure_via_mappings(
        &self,
        target: MeasureKind,
        mappings: &[(Measure, Measure)],
    ) -> Option<Measure> {
        MeasureConversions::new(mappings).convert(self, ConversionTarget::Kind(target))
    }
    /// Write just the numeric value or range (`"2"`, `"2 - 3"`, or `"3"` for
    /// `0..=3`), without any unit suffix. Shared between [`Measure::fmt`] and
    /// [`crate::quantity::QuantityTerm::fmt`].
    pub(crate) fn write_numeric_range(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let value = self.value();
        if let Some(u) = self.upper_value()
            && u != 0.0
        {
            if value == 0.0 {
                // "up to X" case - just show the upper bound
                write!(f, "{}", format_quantity(u))
            } else {
                // Normal range "X - Y"
                write!(f, "{} - {}", format_quantity(value), format_quantity(u))
            }
        } else {
            write!(f, "{}", format_quantity(value))
        }
    }
    /// Get the unit as a display string, pluralized when appropriate.
    ///
    /// For example, `Measure::new("cup", 2.0).unit_as_string()` returns `"cups"`,
    /// `Measure::new("loaf", 2.0).unit_as_string()` returns `"loaves"`, while
    /// abbreviations (`"g"`, `"ml"`, `"oz"`, `"fl oz"`) stay invariant.
    pub fn unit_as_string(&self) -> String {
        let unit_str = self.unit().to_str();
        let base = singular(&unit_str);
        if self.unit().is_pluralizable()
            && (self.value() > 1.0 || self.upper_value().unwrap_or(0.0) > 1.0)
        {
            super::core::plural_noun(&base)
        } else {
            base.into_owned()
        }
    }
}

impl fmt::Display for Measure {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let measure = self.denormalize();
        let value = measure.value();
        // Money renders symbol-first ("$5", "$2 - $4") instead of with a trailing
        // unit suffix, matching conventional currency formatting. `denormalize`
        // already folded `Cent` into `Dollar` (value in dollars), so the symbol is
        // always "$". Uses `num_without_zeroes` rather than `format_quantity` so
        // cents render as decimals ("$0.5") instead of vulgar fractions ("$½").
        if *measure.unit() == Unit::Dollar {
            let money = |v: f64| format!("${}", num_without_zeroes(v));
            return match measure.upper_value() {
                Some(u) if u != 0.0 && value == 0.0 => write!(f, "{}", money(u)),
                Some(u) if u != 0.0 => write!(f, "{} - {}", money(value), money(u)),
                _ => write!(f, "{}", money(value)),
            };
        }
        // `Unit::Whole` is the parser-internal sentinel for a bare count ("2 eggs"); it
        // renders as just the quantity, as does an empty `Unit::Other("")`.
        // Serialization still emits "whole" via `to_str()`.
        // The suffix must come from the DENORMALIZED measure: `denormalize` can remap
        // the unit (48 tsp -> 1 cup, 7200 s -> 2 hours), and value/unit must agree.
        // A degree with no named scale prints as the sign it was read from ("375°").
        let unit = measure.unit_as_string();
        let suffix = if *measure.unit() == Unit::Whole || unit.is_empty() {
            String::new()
        } else if *measure.unit() == Unit::Degree {
            "°".to_string()
        } else {
            format!(" {unit}")
        };
        measure.write_numeric_range(f)?;
        f.write_str(&suffix)
    }
}

/// Exact length in millimeters for length units supported by [`Measure::add`].
fn length_in_mm(unit: &Unit) -> Option<Rational64> {
    match unit {
        Unit::Inch => Some(Rational64::new(127, 5)), // 1 in = 25.4 mm
        Unit::Other(s) => match singular(s).as_ref() {
            "in" | "inch" => Some(Rational64::new(127, 5)),
            "cm" | "centimeter" | "centimetre" => Some(Rational64::from_integer(10)),
            "mm" | "millimeter" | "millimetre" => Some(Rational64::from_integer(1)),
            _ => None,
        },
        _ => None,
    }
}

/// Conversion factor to bridge `from` into `to` for [`Measure::add`] when two
/// same-kind measures normalize to different base units.
fn add_bridge_factor(from: &Unit, to: &Unit) -> Option<Rational64> {
    match (from, to) {
        // Exact rational representation of `TSP_TO_ML` (4.92892 = 123223 / 25000).
        (Unit::Teaspoon, Unit::Milliliter) => Some(Rational64::new(123_223, 25_000)),
        (Unit::Milliliter, Unit::Teaspoon) => Some(Rational64::new(25_000, 123_223)),
        // Temperature delta scaling: Δ1°C = 9/5 °F, Δ1°F = 5/9 °C.
        (Unit::Celsius, Unit::Fahrenheit) => Some(Rational64::new(9, 5)),
        (Unit::Fahrenheit, Unit::Celsius) => Some(Rational64::new(5, 9)),
        _ => Some(length_in_mm(from)? / length_in_mm(to)?),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    // ============================================================================
    // Rational conversion + range-ordering invariants
    // ============================================================================

    /// A magnitude beyond `i64` range must clamp to a sign-preserving extreme,
    /// never collapse to 0 (which silently corrupted huge quantities before).
    #[test]
    fn test_to_rational_overflow_clamps_not_zero() {
        let huge = to_rational(1e30);
        assert_ne!(huge, Rational64::from_integer(0));
        assert!(to_f64(huge) > 0.0);
        assert_eq!(to_rational(-1e30), Rational64::from_integer(i64::MIN));
        // NaN has no magnitude, so it maps to 0.
        assert_eq!(to_rational(f64::NAN), Rational64::from_integer(0));
        assert_eq!(to_rational(f64::INFINITY), Rational64::from_integer(0));
        assert_eq!(to_rational(f64::NEG_INFINITY), Rational64::from_integer(0));
    }

    // ============================================================================
    // Rational (de)serialization: numbers stay numbers; strings are exact fractions
    // ============================================================================

    /// Deserialize a single `Measure`'s `value` from a JSON snippet.
    fn value_of(json: &str) -> Rational64 {
        serde_json::from_str::<Measure>(json).unwrap().value
    }

    /// A JSON *number* must behave EXACTLY as before (the `approximate_float`
    /// path) and must serialize back to a plain number — the wasm/JSON contract.
    #[test]
    fn test_rational_number_roundtrip_unchanged() {
        let m = Measure::new("cup", 2.5);
        let json = serde_json::to_string(&m).unwrap();
        assert!(json.contains("2.5"), "expected plain number, got {json}");
        assert_eq!(serde_json::from_str::<Measure>(&json).unwrap(), m);
        // The old repeating-decimal footgun value still recovers to exactly ⅔.
        assert_eq!(
            value_of(r#"{"unit":"cup","value":0.6666666666666666}"#),
            Rational64::new(2, 3)
        );
    }

    /// A fraction *string* constructs the exact rational with no float
    /// round-trip: "2/3" is precisely 2/3, and "1 1/2" is the mixed number 3/2.
    #[test]
    fn test_rational_fraction_strings_are_exact() {
        assert_eq!(
            value_of(r#"{"unit":"cup","value":"2/3"}"#),
            Rational64::new(2, 3)
        );
        assert_eq!(
            value_of(r#"{"unit":"cup","value":"1 1/2"}"#),
            Rational64::new(3, 2)
        );
        assert_eq!(
            value_of(r#"{"unit":"cup","value":"1 2/3"}"#),
            Rational64::new(5, 3)
        );
        // Bare whole-number string is accepted.
        assert_eq!(
            value_of(r#"{"unit":"cup","value":"2"}"#),
            Rational64::from_integer(2)
        );
        // The Option variant (upper_value) accepts fraction strings too.
        let m =
            serde_json::from_str::<Measure>(r#"{"unit":"cup","value":"1/3","upper_value":"2/3"}"#)
                .unwrap();
        assert_eq!(m.value, Rational64::new(1, 3));
        assert_eq!(m.upper_value, Some(Rational64::new(2, 3)));
    }

    /// Decimal *strings* are rejected so the exact-f64 footgun cannot sneak back
    /// in via quoting: "0.667" would become 667/1000 and silently miss ⅔.
    #[test]
    fn test_rational_decimal_string_rejected() {
        let err = serde_json::from_str::<Measure>(r#"{"unit":"cup","value":"0.667"}"#)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("decimal"),
            "expected a decimal-rejection error, got {err}"
        );
    }

    /// Documents the old/new equivalence: the repeating decimal a corpus author
    /// used to write and the fraction string that now replaces it are the same
    /// rational, so the migration cannot move the accuracy needle.
    #[test]
    fn test_approximate_float_equals_fraction() {
        assert_eq!(
            Rational64::approximate_float(0.6666666666666666).unwrap(),
            Rational64::new(2, 3)
        );
        assert_eq!(
            Rational64::approximate_float(0.3333333333333333).unwrap(),
            Rational64::new(1, 3)
        );
    }

    /// `Measure` derives `Eq`/`Hash` (all fields are exact: `Unit`, `Rational64`,
    /// `Option<Rational64>`), so equal measures collapse in a `HashSet`. Guards
    /// against a refactor that reintroduces a non-`Eq` field (e.g. a bare `f64`).
    #[test]
    fn test_measure_eq_hash_dedup() {
        use std::collections::HashSet;
        let mut set = HashSet::new();
        set.insert(Measure::new("cup", 2.0));
        set.insert(Measure::new("cups", 2.0)); // singularizes to the same Measure
        set.insert(Measure::with_range("g", 100.0, 120.0));
        set.insert(Measure::with_range("g", 100.0, 120.0)); // exact duplicate
        assert_eq!(set.len(), 2);
        assert!(set.contains(&Measure::new("cup", 2.0)));
        // ⅓ and ⅓ hash equal (exact rationals), but ⅓ ≠ ½.
        assert_eq!(
            Measure::new("cup", 1.0 / 3.0),
            Measure::new("cup", 1.0 / 3.0)
        );
        set.insert(Measure::new("cup", 1.0 / 3.0));
        set.insert(Measure::new("cup", 1.0 / 3.0));
        assert_eq!(set.len(), 3);
    }

    /// A reversed range ("5 to 2 cups") must be stored low→high so downstream
    /// code can rely on `value <= upper_value`.
    #[test]
    fn test_reversed_range_is_ordered() {
        let m = Measure::with_range("cup", 5.0, 2.0);
        assert_eq!(m.value(), 2.0);
        assert_eq!(m.upper_value(), Some(5.0));
        // An already-ordered range is untouched, and the upper-bound-only form
        // (0 lower) is left as-is.
        let ok = Measure::with_range("cup", 2.0, 3.0);
        assert_eq!((ok.value(), ok.upper_value()), (2.0, Some(3.0)));
        let upper_only = Measure::new_with_upper(Unit::Cup, 0.0, Some(5.0));
        assert_eq!(
            (upper_only.value(), upper_only.upper_value()),
            (0.0, Some(5.0))
        );
    }

    // ============================================================================
    // Measure Normalization Tests
    // ============================================================================

    #[test]
    fn test_measure_normalize() {
        let m1 = Measure::new("tbsp", 16.0);
        assert_eq!(
            m1.normalize(),
            Measure::new_with_upper(Unit::Teaspoon, 48.0, None)
        );
        assert_eq!(m1.normalize(), Measure::new("cup", 1.0).normalize());
    }

    /// 1 gallon == 4 quarts: both normalize to 768 tsp, so a gallon-priced
    /// product reaches the standard volume graph instead of islanding.
    #[test]
    fn test_gallon_quart_roundtrip() {
        assert_eq!(
            Measure::new("gallon", 1.0).normalize(),
            Measure::new("quart", 4.0).normalize()
        );
        assert_eq!(
            Measure::new("gallon", 1.0).normalize(),
            Measure::new_with_upper(Unit::Teaspoon, 768.0, None)
        );
    }

    #[rstest]
    #[case::grams_small("grams", 25.2, "g", 25.2)]
    #[case::grams_large("grams", 2500.2, "g", 2500.2)]
    #[case::inch("inch", 5.0, "\"", 5.0)]
    fn test_measure_denormalize(
        #[case] input_unit: &str,
        #[case] input_value: f64,
        #[case] expected_unit: &str,
        #[case] expected_value: f64,
    ) {
        let m = Measure::new(input_unit, input_value);
        let d = m.denormalize();
        assert_eq!(d.unit().to_str(), expected_unit);
        assert_eq!(d.value(), expected_value);
    }

    // ============================================================================
    // Teaspoon and Second Denormalization (Unit-based)
    // ============================================================================

    #[rstest]
    #[case::small_tsp(2.0, Unit::Teaspoon)]
    #[case::tablespoon(6.0, Unit::Tablespoon)]
    #[case::cup(48.0, Unit::Cup)]
    #[case::quart(200.0, Unit::Quart)]
    fn test_teaspoon_denormalize_unit(#[case] value: f64, #[case] expected: Unit) {
        let m = Measure::new_with_upper(Unit::Teaspoon, value, None);
        assert_eq!(*m.denormalize().unit(), expected);
    }

    #[rstest]
    #[case::small_sec(30.0, Unit::Second)]
    #[case::minute(120.0, Unit::Minute)]
    #[case::hour(7200.0, Unit::Hour)]
    #[case::day(90000.0, Unit::Day)]
    fn test_second_denormalize_unit(#[case] value: f64, #[case] expected: Unit) {
        let m = Measure::new_with_upper(Unit::Second, value, None);
        assert_eq!(*m.denormalize().unit(), expected);
    }

    // ============================================================================
    // Shopper Formatting (opt-in; Display and denormalize stay unchanged)
    // ============================================================================

    #[rstest]
    #[case::one_pound_threshold("g", GRAM_TO_OZ * OZ_TO_LB, "1 lb")]
    #[case::above_pound_threshold("g", 1360.0, "3 lb")]
    #[case::five_hundred_grams("g", 500.0, "1.1 lb")]
    #[case::below_pound_threshold("g", 300.0, "300 g")]
    #[case::one_liter_threshold("ml", G_TO_K, "1 l")]
    #[case::above_liter_threshold("ml", 1500.0, "1½ l")]
    #[case::below_liter_threshold("ml", 250.0, "250 ml")]
    #[case::zero("g", 0.0, "0 g")]
    #[case::negative("ml", -1500.0, "-1500 ml")]
    #[case::passthrough_count("whole", 3.0, "3")]
    #[case::existing_volume_ladder("tsp", 48.0, "1 cup")]
    fn test_measure_format_shopper(#[case] unit: &str, #[case] value: f64, #[case] expected: &str) {
        assert_eq!(Measure::new(unit, value).format_shopper(), expected);
    }

    #[test]
    fn test_measure_format_shopper_scales_ranges_together() {
        let shopper = Measure::with_range("g", 1000.0, 2000.0).format_shopper();
        assert_eq!(shopper, "2.2 - 4.41 lb");
    }

    #[test]
    fn test_measure_format_shopper_only_changes_at_the_lower_threshold() {
        let pound = GRAM_TO_OZ * OZ_TO_LB;
        let just_below = Measure::new("g", pound - 0.01);
        let just_above = Measure::new("g", pound + 0.01);
        let range_crossing_threshold = Measure::with_range("g", 300.0, 1000.0);
        let upper_only_range = Measure::with_range("g", 0.0, 1000.0);

        assert_eq!(just_below.format_shopper(), just_below.to_string());
        assert_eq!(just_above.format_shopper(), "1 lb");
        assert_eq!(
            range_crossing_threshold.format_shopper(),
            range_crossing_threshold.to_string()
        );
        assert_eq!(
            upper_only_range.format_shopper(),
            upper_only_range.to_string()
        );
    }

    #[test]
    fn test_measure_format_shopper_does_not_change_default_formatting() {
        let measure = Measure::new("g", 1360.0);
        assert_eq!(measure.denormalize(), measure);
        assert_eq!(measure.to_string(), "1360 g");
    }

    // ============================================================================
    // Singular/Plural Tests
    // ============================================================================

    #[rstest]
    #[case::cup_singular("cup", 1.0, "cup")]
    #[case::cup_plural("cup", 2.0, "cups")]
    #[case::grams_no_plural("grams", 3.0, "g")]
    fn test_singular_plural(#[case] unit: &str, #[case] value: f64, #[case] expected: &str) {
        assert_eq!(Measure::new(unit, value).unit_as_string(), expected);
    }

    // ============================================================================
    // Nutrient Unit Tests
    // ============================================================================

    #[rstest]
    #[case::g_protein("g protein", true)]
    #[case::mg_sodium("mg sodium", true)]
    #[case::ug_b12("ug vitamin_b12", true)]
    // "carbs" is the lone plural nutrient name; both it and the normalized
    // singular "carb" must be recognized so a unit isn't `other:*` after
    // singularization.
    #[case::g_carbs_plural("g carbs", true)]
    #[case::g_carb_singular("g carb", true)]
    #[case::case_insensitive("G PROTEIN", true)]
    #[case::mixed_case("MG Calcium", true)]
    #[case::kcal_fat("kcal fat", true)]
    #[case::no_nutrient("g", false)]
    #[case::no_prefix("protein", false)]
    #[case::regular_unit("cups", false)]
    #[case::unknown_nutrient("g unknown", false)]
    #[case::unknown_prefix("xyz protein", false)]
    #[case::too_many_parts("g protein extra", false)]
    fn test_is_nutrient_unit(#[case] input: &str, #[case] expected: bool) {
        assert_eq!(is_nutrient_unit(input), expected);
    }

    #[rstest]
    #[case::protein("g protein", 12.5, "g protein")]
    #[case::sodium("mg sodium", 500.0, "mg sodium")]
    #[case::b12("ug vitamin_b12", 2.4, "ug vitamin_b12")]
    fn test_measure_kind_nutrients(
        #[case] unit: &str,
        #[case] value: f64,
        #[case] expected_nutrient: &str,
    ) {
        let m = Measure::new(unit, value);
        assert_eq!(
            m.kind(),
            MeasureKind::Nutrient(expected_nutrient.to_string())
        );
    }

    #[test]
    fn test_measure_kind_other_units() {
        let m_whole = Measure::new("whole", 1.0);
        std::assert_matches!(m_whole.kind(), MeasureKind::Other(_));

        let m_slice = Measure::new("slice", 2.0);
        assert_eq!(m_slice.kind(), MeasureKind::Other("slice".to_string()));
    }

    // ============================================================================
    // Serialization Tests
    // ============================================================================

    #[rstest]
    #[case::simple("cup", 2.0, None)]
    #[case::range("tablespoon", 1.0, Some(2.0))]
    #[case::custom("pinch", 1.0, None)]
    fn test_measure_serialization(
        #[case] unit: &str,
        #[case] value: f64,
        #[case] upper: Option<f64>,
    ) {
        let measure = match upper {
            Some(u) => Measure::with_range(unit, value, u),
            None => Measure::new(unit, value),
        };

        let json = serde_json::to_string(&measure).unwrap();
        let deserialized: Measure = serde_json::from_str(&json).unwrap();

        assert_eq!(deserialized.value(), value);
        assert_eq!(deserialized.upper_value(), upper);
    }

    /// A point measure omits `upper_value`; a range carries it.
    #[test]
    fn test_measure_serializes_upper_value_only_for_ranges() {
        assert_eq!(
            serde_json::to_string(&Measure::new("cup", 2.0)).unwrap(),
            r#"{"unit":"cup","value":2.0}"#
        );
        assert_eq!(
            serde_json::to_string(&Measure::with_range("cup", 1.0, 2.0)).unwrap(),
            r#"{"unit":"cup","value":1.0,"upper_value":2.0}"#
        );
    }

    #[test]
    fn test_measure_deserialization_unknown_unit() {
        let json = r#"{"unit":"weird_unit","value":1.0,"upper_value":null}"#;
        let measure: Measure = serde_json::from_str(json).unwrap();
        std::assert_matches!(measure.unit(), Unit::Other(_));
    }

    // ============================================================================
    // Display Tests
    // ============================================================================

    #[rstest]
    #[case::simple_cup("cup", 2.0, None, "2 cups")]
    #[case::simple_gram("g", 100.0, None, "100 g")]
    #[case::range("cup", 1.0, Some(2.0), "1 - 2 cups")]
    // `Unit::Whole` renders bare (no " whole") — it's the parser-internal bare-count
    // sentinel. Serialization still emits "whole" (see core.rs `to_str` / `unit_as_string`).
    #[case::whole_unit("whole", 3.0, None, "3")]
    #[case::empty_unit("", 3.0, None, "3")]
    #[case::empty_unit_range("", 1.0, Some(2.0), "1 - 2")]
    #[case::whole_single("whole", 1.0, None, "1")]
    #[case::whole_range("whole", 2.0, Some(4.0), "2 - 4")]
    #[case::zero_upper_bound("cup", 1.0, Some(0.0), "1 cup")]
    // Money renders symbol-first with a plain decimal (no vulgar fractions, no
    // trailing "$"), so it reads as conventional currency.
    #[case::money_dollars("$", 5.0, None, "$5")]
    #[case::money_cents("$", 0.01, None, "$0.01")]
    #[case::money_half("$", 0.5, None, "$0.5")]
    #[case::money_range("$", 2.0, Some(4.0), "$2 - $4")]
    // Display must pair the denormalized VALUE with the denormalized UNIT:
    // 48 tsp denormalizes to 1 cup, 7200 s to 2 hours.
    #[case::tsp_denormalizes_to_cup("tsp", 48.0, None, "1 cup")]
    #[case::seconds_denormalize_to_hours("second", 7200.0, None, "2 hours")]
    fn test_measure_display(
        #[case] unit: &str,
        #[case] value: f64,
        #[case] upper: Option<f64>,
        #[case] expected: &str,
    ) {
        let measure = match upper {
            Some(u) => Measure::with_range(unit, value, u),
            None => Measure::new(unit, value),
        };
        assert_eq!(format!("{measure}"), expected);
    }

    // ============================================================================
    // Add Tests (overflow-safety + same-unit exactness)
    // ============================================================================

    /// Adding two very large same-unit measures must not panic on `i64` overflow —
    /// `add` uses `checked_add` with an f64 fallback to uphold the "never panics"
    /// contract. The fallback loses exactness, which is acceptable for the rare
    /// overflow case.
    #[test]
    fn test_add_large_values_does_not_panic() {
        let big = 1e17_f64; // big enough that grams-scale rationals overflow i64 math
        let a = Measure::new("g", big);
        let b = Measure::new("g", big);
        let sum = a.add(b).unwrap();
        assert!(sum.value().is_finite());
        assert!(sum.value() > big);
    }

    /// 1 fl oz = 2 tbsp = 6 tsp, so 1 fl oz + 1 tbsp = 9 tsp (displays "3 tbsp").
    /// Pins the TSP_TO_FL_OZ factor, which was 2.0 (tbsp-per-fl-oz misapplied as
    /// tsp-per-fl-oz) — a silent 3x error in every fl-oz conversion.
    #[test]
    fn test_add_fl_oz_factor() {
        let sum = Measure::new("fl oz", 1.0)
            .add(Measure::new("tbsp", 1.0))
            .unwrap();
        assert_eq!(*sum.unit(), Unit::Teaspoon);
        assert_eq!(sum.value(), 9.0);
        assert_eq!(format!("{sum}"), "3 tbsp");
    }

    /// Adding two measures of the SAME custom kind must sum, not silently keep
    /// the left operand (the Other-kind early-return used to fire before the
    /// kind-equality check). Bare counts (whole) are Other("whole") and add too.
    #[rstest]
    #[case::custom_unit("clove", 1.0, 2.0, 3.0)]
    #[case::bare_count("whole", 2.0, 3.0, 5.0)]
    fn test_add_same_other_kind(
        #[case] unit: &str,
        #[case] a: f64,
        #[case] b: f64,
        #[case] expected: f64,
    ) {
        let sum = Measure::new(unit, a).add(Measure::new(unit, b)).unwrap();
        assert_eq!(sum.value(), expected);
    }

    /// Same-unit rational add stays exact: ⅓ cup + ⅓ cup == ⅔ cup, with no f64
    /// drift (the exactness guarantee scoped to same-unit arithmetic).
    #[test]
    fn test_add_same_unit_thirds_is_exact() {
        let third = 1.0 / 3.0;
        let a = Measure::new("cup", third);
        let b = Measure::new("cup", third);
        let sum = a.add(b).unwrap();
        // Compare exact rationals, not f64s: ⅓ + ⅓ == ⅔.
        let two_thirds = Measure::new("cup", 2.0 / 3.0).normalize();
        assert_eq!(sum.value, two_thirds.value);
    }

    /// `value_as_fraction_str` returns the exact fraction only for
    /// non-terminating decimals; terminating ones (2, 0.5, 14.5, 0.1) return
    /// `None` so the corpus-row writer emits a plain JSON number for them.
    #[rstest]
    #[case::whole(2.0, None)]
    #[case::half(0.5, None)]
    #[case::quarter(0.25, None)]
    #[case::terminating_decimal(14.5, None)]
    #[case::tenth(0.1, None)]
    #[case::two_thirds(2.0 / 3.0, Some("2/3"))]
    #[case::one_third(1.0 / 3.0, Some("1/3"))]
    #[case::seventh(1.0 / 7.0, Some("1/7"))]
    // A clean mixed number whose f64 recovers to a small-denominator rational
    // renders as "W N/D". (Constructed as an exact rational, not accumulated in
    // f64 — the parser's own "1 2/3" path drifts to a huge denominator and so
    // correctly falls back to the plain number; see `noisy_mixed_falls_back`.)
    #[case::mixed_five_thirds(5.0 / 3.0, Some("1 2/3"))]
    fn test_value_as_fraction_str(#[case] value: f64, #[case] expected: Option<&str>) {
        let got = Measure::new("cup", value).value_as_fraction_str();
        assert_eq!(got.as_deref(), expected);
    }

    /// A mixed fraction must survive render → parse, negative included. The
    /// sign lives on the whole part and covers the whole quantity, so "-1 1/3"
    /// is -4/3; reading it as whole + fraction gave -2/3.
    #[rstest]
    #[case(4, 3)]
    #[case(-4, 3)]
    #[case(-5, 3)]
    #[case(-2, 3)]
    #[case(5, 3)]
    #[case(-1, 7)]
    fn mixed_fraction_strings_round_trip(#[case] numer: i64, #[case] denom: i64) {
        let value = Rational64::new(numer, denom);
        let Some(rendered) = rational_as_fraction_str(value) else {
            return; // terminating decimal; the caller emits a plain number
        };
        assert_eq!(
            parse_fraction_str(&rendered),
            Ok(value),
            "{value} rendered as {rendered:?} did not parse back"
        );
    }

    /// A denominator past [`MAX_COOKING_DENOM`] is f64 noise, not a cooking
    /// fraction, so the accessor declines and the caller emits the plain number.
    #[test]
    fn noisy_mixed_falls_back() {
        // The real "1 2/3" parse accumulates in f64 to 1.6666666666666665, which
        // `approximate_float` recovers as a huge-denominator rational.
        let noisy = Measure::new("cup", 1.6666666666666665);
        assert_eq!(noisy.value_as_fraction_str(), None);
    }

    /// A range's upper bound gets the same treatment via
    /// `upper_value_as_fraction_str`; the accessor is `None` when there is no
    /// upper bound.
    #[test]
    fn test_upper_value_as_fraction_str() {
        let ranged = Measure::new_with_upper(Unit::Cup, 1.0 / 3.0, Some(2.0 / 3.0));
        assert_eq!(ranged.value_as_fraction_str().as_deref(), Some("1/3"));
        assert_eq!(ranged.upper_value_as_fraction_str().as_deref(), Some("2/3"));

        let no_upper = Measure::new("cup", 2.0 / 3.0);
        assert_eq!(no_upper.upper_value_as_fraction_str(), None);
    }

    // ============================================================================
    // Scaling: exact rational multiply, non-scalable kinds pass through
    // ============================================================================

    /// Asserts on the private `value`: an f64 comparison passes for anything
    /// within a rounding step, so it cannot tell "the denominator collapsed"
    /// from "the product rounded close".
    #[rstest]
    #[case::two_thirds_tripled(2.0 / 3.0, 3.0, Rational64::from_integer(2))]
    #[case::one_third_tripled(1.0 / 3.0, 3.0, Rational64::from_integer(1))]
    #[case::one_third_doubled(1.0 / 3.0, 2.0, Rational64::new(2, 3))]
    #[case::half_tripled(0.5, 3.0, Rational64::new(3, 2))]
    #[case::halved(1.0, 0.5, Rational64::new(1, 2))]
    fn scale_is_exact_for_cooking_fractions(
        #[case] value: f64,
        #[case] factor: f64,
        #[case] expected: Rational64,
    ) {
        assert_eq!(Measure::new("cup", value).scale(factor).value, expected);
    }

    /// A single-division factor (`target / original`, what a scale-to-yield UI
    /// produces) recovers exactly — the reason `scale` takes an `f64`.
    #[rstest]
    #[case::seven_thirds(3.0, 7.0 / 3.0, Rational64::from_integer(7))]
    #[case::four_thirds(3.0, 8.0 / 6.0, Rational64::from_integer(4))]
    fn scale_factor_recovers_simple_ratio(
        #[case] value: f64,
        #[case] factor: f64,
        #[case] expected: Rational64,
    ) {
        assert_eq!(Measure::new("cup", value).scale(factor).value, expected);
    }

    /// Scale up then back down is the identity — the assertion an f64-based
    /// scale cannot pass.
    #[test]
    fn scale_round_trip_is_identity() {
        let m = Measure::new("cup", 1.0 / 3.0);
        assert_eq!(m.scale(3.0).scale(1.0 / 3.0), m);
    }

    /// `1.0` is a no-op and `0.0` zeroes the value without disturbing the unit.
    #[test]
    fn scale_identity_and_zero() {
        let m = Measure::new("cup", 2.0 / 3.0);
        assert_eq!(m.scale(1.0), m);

        let zeroed = m.scale(0.0);
        assert_eq!(zeroed.value, Rational64::from_integer(0));
        assert_eq!(zeroed.unit(), &Unit::Cup);
    }

    /// Without the guard, `to_rational` clamps infinity to `i64::MAX`.
    #[rstest]
    #[case(f64::NAN)]
    #[case(f64::INFINITY)]
    #[case(f64::NEG_INFINITY)]
    fn scale_non_finite_is_identity(#[case] factor: f64) {
        let m = Measure::new("cup", 2.0);
        assert_eq!(m.scale(factor), m);
    }

    /// Scaling one bound and not the other would make "2-3 cups" read "4-3".
    #[test]
    fn scale_scales_both_range_bounds() {
        let scaled = Measure::with_range("g", 100.0, 120.0).scale(0.5);
        assert_eq!(scaled.value, Rational64::from_integer(50));
        assert_eq!(scaled.upper_value, Some(Rational64::from_integer(60)));
    }

    /// "up to 5 cups": `0` stays `0`, the bound scales.
    #[test]
    fn scale_upper_only_range() {
        let scaled = Measure::new_with_upper(Unit::Cup, 0.0, Some(5.0)).scale(2.0);
        assert_eq!(scaled.value, Rational64::from_integer(0));
        assert_eq!(scaled.upper_value, Some(Rational64::from_integer(10)));
    }

    /// A negative factor inverts the bounds; `value <= upper_value` must hold.
    #[test]
    fn scale_keeps_bounds_ordered() {
        let scaled = Measure::with_range("g", 100.0, 120.0).scale(-1.0);
        assert!(
            scaled.value <= scaled.upper_value.unwrap(),
            "bounds inverted: {scaled:?}"
        );
    }

    /// If `scale` ever called `normalize()`, this reads "96 tsp".
    #[test]
    fn scale_preserves_unit() {
        let scaled = Measure::new("cup", 1.0).scale(2.0);
        assert_eq!(scaled.unit(), &Unit::Cup);
        assert_eq!(scaled.to_string(), "2 cups");
    }

    /// The "never panics" contract outranks exactness on overflow.
    #[test]
    fn scale_overflow_falls_back_to_f64() {
        let huge = Measure::new("g", 1e17);
        let scaled = huge.scale(1e17);
        assert!(to_f64(scaled.value).is_finite());
        assert!(to_f64(scaled.value) > 0.0);
    }

    /// Doubling must not resize the pan, reheat the oven or lengthen the rest —
    /// but must double the flour, and a bare count is a quantity.
    #[rstest]
    #[case::inch("\"", false)]
    #[case::fahrenheit("°F", false)]
    #[case::minute("minute", false)]
    #[case::calories("kcal", false)]
    #[case::money("$", false)]
    #[case::gram("g", true)]
    #[case::cup("cup", true)]
    #[case::custom_unit("clove", true)]
    #[case::bare_count("whole", true)]
    fn scale_respects_kind(#[case] unit: &str, #[case] expect_scaled: bool) {
        let m = Measure::new(unit, 9.0);
        let scaled = m.scale(2.0);
        if expect_scaled {
            assert_ne!(scaled, m, "{unit} should have scaled");
            assert_eq!(scaled.value, Rational64::from_integer(18));
        } else {
            assert_eq!(scaled, m, "{unit} must not scale");
        }
    }

    #[test]
    fn add_bridges_us_and_metric_volumes() {
        let sum = Measure::new("cup", 1.0)
            .add(Measure::new("ml", 240.0))
            .unwrap();
        assert_eq!(sum.unit(), &Unit::Teaspoon);
        let expected_tsp = 48.0 + 240.0 / TSP_TO_ML;
        assert!(
            (sum.value() - expected_tsp).abs() < 1e-3,
            "got {}, expected {expected_tsp}",
            sum.value()
        );

        let sum_metric = Measure::new("ml", 240.0)
            .add(Measure::new("cup", 1.0))
            .unwrap();
        assert_eq!(sum_metric.unit(), &Unit::Milliliter);
        let expected_ml = 240.0 + 48.0 * TSP_TO_ML;
        assert!(
            (sum_metric.value() - expected_ml).abs() < 1e-3,
            "got {}, expected {expected_ml}",
            sum_metric.value()
        );
    }

    #[test]
    fn add_bridges_length_units() {
        let in_plus_cm = Measure::new("inch", 1.0)
            .add(Measure::new("cm", 2.54))
            .unwrap();
        assert_eq!(in_plus_cm.unit(), &Unit::Inch);
        assert!((in_plus_cm.value() - 2.0).abs() < 1e-9);

        let cm_plus_mm = Measure::new("cm", 1.0)
            .add(Measure::new("mm", 5.0))
            .unwrap();
        assert_eq!(cm_plus_mm.unit(), &Unit::Other("cm".to_string()));
        assert!((cm_plus_mm.value() - 1.5).abs() < 1e-9);

        let mm_plus_in = Measure::new("mm", 10.0)
            .add(Measure::new("inch", 1.0))
            .unwrap();
        assert_eq!(mm_plus_in.unit(), &Unit::Other("mm".to_string()));
        assert!((mm_plus_in.value() - 35.4).abs() < 1e-9);
    }

    #[test]
    fn add_bridges_temperature_deltas_and_rejects_mixed_degree() {
        let f_plus_c = Measure::new("fahrenheit", 350.0)
            .add(Measure::new("celsius", 10.0))
            .unwrap();
        assert_eq!(f_plus_c.unit(), &Unit::Fahrenheit);
        assert!((f_plus_c.value() - 368.0).abs() < 1e-9);

        let c_plus_f = Measure::new("celsius", 180.0)
            .add(Measure::new("fahrenheit", 18.0))
            .unwrap();
        assert_eq!(c_plus_f.unit(), &Unit::Celsius);
        assert!((c_plus_f.value() - 190.0).abs() < 1e-9);

        let deg_plus_deg = Measure::new("degree", 300.0)
            .add(Measure::new("degree", 50.0))
            .unwrap();
        assert_eq!(deg_plus_deg.unit(), &Unit::Degree);
        assert!((deg_plus_deg.value() - 350.0).abs() < 1e-9);

        assert!(
            Measure::new("fahrenheit", 350.0)
                .add(Measure::new("degree", 10.0))
                .is_err()
        );
        assert!(
            Measure::new("degree", 350.0)
                .add(Measure::new("celsius", 10.0))
                .is_err()
        );
    }
}

#[cfg(all(test, feature = "typescript"))]
mod typescript_tests {
    use super::Measure;
    use ts_rs::TS;

    /// The declaration must describe the serialized form, not the rational.
    #[test]
    fn measure_declares_serialized_shape() {
        let decl = Measure::decl(&ts_rs::Config::default());
        assert!(decl.contains("unit: string"), "{decl}");
        assert!(decl.contains("value: number"), "{decl}");
        assert!(decl.contains("upper_value?: number,"), "{decl}");
    }
}
