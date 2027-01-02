//! Structured v2 quantity representation for parsed ingredient lines.
//!
//! Replaces the lossy v1 `amounts: Vec<Measure>` with a typed hierarchy that
//! keeps distinct semantics separate:
//! - [`MeasuredQuantity::equivalents`]: alternate measurements of the *same*
//!   quantity (e.g. `"1 cup (120 g)"` -> two [`AmountExpr`]s).
//! - [`AmountExpr::terms`]: additive terms summed before conversion (e.g.
//!   `"1 cup plus 2 tbsp"` -> two [`QuantityTerm`]s inside one [`AmountExpr`]).
//! - [`QuantityTerm::per_unit`]: per-container / per-item size attached to a
//!   count (e.g. `"2 (14.5 oz) cans"` -> `measure: 2 can, per_unit: Some(14.5 oz)`).

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::unit::measure::TSP_TO_ML;
use crate::unit::{Measure, MeasureKind, Unit, singular};

/// A single term inside an additive [`AmountExpr`].
#[derive(Clone, PartialEq, Eq, PartialOrd, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[cfg_attr(feature = "wasm", derive(tsify_next::Tsify))]
pub struct QuantityTerm {
    /// The primary measure (e.g. `2 can`, `1 cup`, `120 g`).
    pub measure: Measure,
    /// Optional per-unit size when `measure` is a count of sized items or
    /// containers (e.g. `"2 (14.5 oz) cans"` -> `measure: 2 can`,
    /// `per_unit: Some(14.5 oz)`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub per_unit: Option<Measure>,
}

impl QuantityTerm {
    /// Construct a plain term with no per-unit container size.
    pub fn new(measure: Measure) -> Self {
        Self {
            measure,
            per_unit: None,
        }
    }

    /// Construct a term with a per-unit container/item size.
    pub fn with_per_unit(measure: Measure, per_unit: Measure) -> Self {
        Self {
            measure,
            per_unit: Some(per_unit),
        }
    }

    /// Multiply `measure` (count) by `per_unit` (size per unit) when present.
    ///
    /// For `"2 (14.5 oz) cans"`, returns `Some(29 oz)`.
    pub fn total_per_unit(&self) -> Option<Measure> {
        self.per_unit
            .as_ref()
            .and_then(|pu| pu.mul_by_count(&self.measure))
    }

    /// Scale this term by `factor`.
    ///
    /// Only the outer count/quantity (`measure`) scales; `per_unit` stays fixed
    /// because doubling `"2 (14.5 oz) cans"` means `"4 (14.5 oz) cans"`, not
    /// `"4 (29 oz) cans"`.
    pub fn scale(&self, factor: f64) -> Self {
        Self {
            measure: self.measure.scale(factor),
            per_unit: self.per_unit.clone(),
        }
    }
}

impl fmt::Display for QuantityTerm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.per_unit {
            Some(pu) => {
                let measure = self.measure.denormalize();
                if *measure.unit() == Unit::Whole {
                    write!(f, "{measure} ({pu})")
                } else {
                    measure.write_numeric_range(f)?;
                    write!(f, " ({pu}) {}", measure.unit_as_string())
                }
            }
            None => write!(f, "{}", self.measure),
        }
    }
}

/// One measurement expression, composed of one or more additive [`QuantityTerm`]s.
///
/// A simple amount like `"1 cup"` has `terms.len() == 1`. An additive compound
/// like `"1 cup plus 2 tbsp"` has `terms.len() == 2`, which [`Self::effective_measures`]
/// sums when their kinds are compatible.
#[derive(Clone, PartialEq, Eq, PartialOrd, Debug, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[cfg_attr(feature = "wasm", derive(tsify_next::Tsify))]
pub struct AmountExpr {
    pub terms: Vec<QuantityTerm>,
}

impl AmountExpr {
    /// Construct a single-term expression.
    pub fn single(measure: Measure) -> Self {
        Self {
            terms: vec![QuantityTerm::new(measure)],
        }
    }

    /// Construct a single-term expression carrying a per-unit size.
    pub fn with_per_unit(measure: Measure, per_unit: Measure) -> Self {
        Self {
            terms: vec![QuantityTerm::with_per_unit(measure, per_unit)],
        }
    }

    /// Construct an additive expression from multiple terms.
    pub fn sum(terms: Vec<QuantityTerm>) -> Self {
        Self { terms }
    }

    /// True if this expression contains an additive sum of 2 or more terms.
    pub fn is_compound_sum(&self) -> bool {
        self.terms.len() > 1
    }

    /// True if any term carries a per-unit container/package size.
    pub fn has_per_unit(&self) -> bool {
        self.terms.iter().any(|t| t.per_unit.is_some())
    }

    /// Resolve this expression into effective [`Measure`]s:
    /// - Single term without `per_unit`: `[measure]`
    /// - Single term with `per_unit`: `[measure, count * per_unit]`
    /// - Multiple additive terms: compatible terms are summed in order;
    ///   incompatible terms remain separate; any `per_unit` totals are also
    ///   resolved and summed by kind when compatible.
    pub fn effective_measures(&self) -> Vec<Measure> {
        if self.terms.is_empty() {
            return Vec::new();
        }
        if self.terms.len() == 1 {
            let term = &self.terms[0];
            let mut out = vec![term.measure.clone()];
            if let Some(total) = term.total_per_unit()
                && !out.contains(&total)
            {
                out.push(total);
            }
            return out;
        }

        // Additive fold: sum compatible terms (same MeasureKind) in order while
        // preserving incompatible terms instead of dropping them.
        let mut folded: Vec<Measure> = Vec::with_capacity(self.terms.len());
        let mut per_unit_totals: Vec<Measure> = Vec::new();
        for term in &self.terms {
            fold_additive(&mut folded, term.measure.clone());
            if let Some(total) = term.total_per_unit() {
                fold_additive(&mut per_unit_totals, total);
            }
        }
        for total in per_unit_totals {
            fold_additive(&mut folded, total);
        }
        folded
    }

    /// Scale every term in this expression by `factor`.
    pub fn scale(&self, factor: f64) -> Self {
        Self {
            terms: self.terms.iter().map(|t| t.scale(factor)).collect(),
        }
    }
}

/// Add `incoming` into the first compatible measure in `acc`, or push it if none
/// share its [`MeasureKind`].
fn fold_additive(acc: &mut Vec<Measure>, incoming: Measure) {
    let incoming_kind = incoming.kind();
    if let Some(slot) = acc.iter_mut().find(|m| m.kind() == incoming_kind)
        && let Ok(summed) = slot.add(incoming.clone())
    {
        *slot = summed;
        return;
    }
    acc.push(incoming);
}

impl fmt::Display for AmountExpr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, term) in self.terms.iter().enumerate() {
            if i > 0 {
                f.write_str(" + ")?;
            }
            write!(f, "{term}")?;
        }
        Ok(())
    }
}

/// Structured representation of a trailing surplus/extra phrase such as
/// `"plus more for dusting"` or `"plus 4 teaspoons to garnish"`.
#[derive(Clone, PartialEq, Eq, PartialOrd, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[cfg_attr(feature = "wasm", derive(tsify_next::Tsify))]
pub struct PlusExtra {
    /// Human-readable surplus text as written.
    pub text: String,
    /// Optional explicit amount stated inside the extra phrase (e.g. `4 tsp`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<AmountExpr>,
    /// Optional purpose phrase (e.g. `"for dusting"`, `"for garnish"`, `"to taste"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purpose: Option<String>,
}

impl PlusExtra {
    /// Scale the explicit extra amount, if any.
    pub fn scale(&self, factor: f64) -> Self {
        Self {
            text: self.text.clone(),
            amount: self.amount.as_ref().map(|a| a.scale(factor)),
            purpose: self.purpose.clone(),
        }
    }
}

/// A measured ingredient quantity: one or more equivalent [`AmountExpr`]s,
/// optional `divided` flag, and optional trailing [`PlusExtra`].
#[derive(Clone, PartialEq, Eq, PartialOrd, Debug, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[cfg_attr(feature = "wasm", derive(tsify_next::Tsify))]
pub struct MeasuredQuantity {
    /// Alternate representations of the *same* quantity (e.g. `"1 cup (120 g)"`
    /// -> `[1 cup, 120 g]`). Never conflated with additive sums.
    pub equivalents: Vec<AmountExpr>,
    /// True when the ingredient is divided across recipe steps
    /// (e.g. `"1 cup flour, divided"` or `"1 cup flour divided"`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub divided: bool,
    /// Optional trailing extra/surplus specification (e.g. `"plus more for dusting"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plus_extra: Option<PlusExtra>,
}

impl MeasuredQuantity {
    /// Collect deduplicated effective measures across all equivalents,
    /// multiplying container counts by `per_unit` and summing additive terms.
    pub fn effective_measures(&self) -> Vec<Measure> {
        let mut out = Vec::new();
        for expr in &self.equivalents {
            for measure in expr.effective_measures() {
                if !out.contains(&measure) {
                    out.push(measure);
                }
            }
        }
        out
    }

    /// Preferred canonical measure among [`Self::effective_measures`], using
    /// [`canonical_measure`]'s precedence (metric weight, then imperial weight,
    /// then the first effective measure).
    pub fn canonical_amount(&self) -> Option<Measure> {
        canonical_measure(&self.effective_measures()).cloned()
    }

    /// Preferred explicit or derived weight measure (including `count * per_unit`
    /// totals like `2 * 14.5 oz = 29 oz`): first metric weight, else first
    /// imperial weight.
    pub fn canonical_weight(&self) -> Option<Measure> {
        canonical_weight_measure(&self.effective_measures()).cloned()
    }

    /// Total weight in grams if any effective measure has [`MeasureKind::Weight`].
    pub fn canonical_weight_grams(&self) -> Option<f64> {
        self.canonical_weight().map(|m| m.normalize().value())
    }

    /// Resolve [`Self::effective_measures`] together with a quantified
    /// [`PlusExtra`].
    ///
    /// Compatible extras (same unit, weight + weight, volume + volume) are added
    /// into every matching primary equivalent, preserving ranges. Extras that
    /// need an ingredient's conversion graph (e.g. `"200 g flour, plus 2 tbsp"`)
    /// land in [`ResolvedQuantity::extra`]. Unquantified extras (`"plus more for
    /// dusting"`) leave `primary` unchanged.
    ///
    /// Persisted values from older parser versions are repaired from
    /// [`PlusExtra::text`]: a bare `1 whole` stored for `"plus an extra sprig"`
    /// reads as `1 sprig`, and a missing amount on `"plus another sprig"` reads
    /// as `1 sprig`.
    pub fn resolve_with_plus_extra(&self) -> ResolvedQuantity {
        let mut primary = self.effective_measures();
        let mut extra = Vec::new();
        for measure in plus_extra_measures(self.plus_extra.as_ref(), &primary) {
            let mut folded = false;
            for base in &mut primary {
                if let Some(summed) = add_compatible_measure(base, &measure) {
                    *base = summed;
                    folded = true;
                }
            }
            if !folded {
                extra.push(measure);
            }
        }
        ResolvedQuantity { primary, extra }
    }

    /// Scale every equivalent (and any explicit `plus_extra` amount) by `factor`.
    pub fn scale(&self, factor: f64) -> Self {
        Self {
            equivalents: self.equivalents.iter().map(|e| e.scale(factor)).collect(),
            divided: self.divided,
            plus_extra: self.plus_extra.as_ref().map(|p| p.scale(factor)),
        }
    }
}

/// Primary equivalents with compatible quantified `plus_extra` folded in, plus
/// any quantified extras that need an ingredient's conversion graph to combine.
///
/// Returned by [`MeasuredQuantity::resolve_with_plus_extra`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResolvedQuantity {
    /// Effective equivalents, each including every compatible extra amount.
    pub primary: Vec<Measure>,
    /// Quantified extras incompatible with every primary equivalent
    /// (e.g. `2 tbsp` for `"200 g flour, plus 2 tbsp"`).
    pub extra: Vec<Measure>,
}

fn is_metric_weight(unit: &Unit) -> bool {
    matches!(
        unit.normalize(),
        Unit::Milligram | Unit::Gram | Unit::Kilogram
    )
}

fn canonical_weight_measure(measures: &[Measure]) -> Option<&Measure> {
    measures
        .iter()
        .find(|m| is_metric_weight(m.unit()))
        .or_else(|| {
            measures
                .iter()
                .find(|m| matches!(m.kind(), MeasureKind::Weight))
        })
}

/// Pick the canonical measure from a list of equivalents.
///
/// Precedence:
/// 1. First metric weight (`mg`, `g`, `kg`), regardless of whether it was
///    written before or after an imperial weight.
/// 2. First imperial weight (`oz`, `lb`).
/// 3. First measure as written.
///
/// ```
/// use ingredient::canonical_measure;
/// use ingredient::unit::Measure;
///
/// let amounts = [
///     Measure::new("cup", 1.0),
///     Measure::new("oz", 1.0),
///     Measure::new("g", 25.0),
/// ];
/// assert_eq!(canonical_measure(&amounts), Some(&amounts[2]));
/// ```
pub fn canonical_measure(measures: &[Measure]) -> Option<&Measure> {
    canonical_weight_measure(measures).or_else(|| measures.first())
}

/// Grams per unit for weights, milliliters per unit for volumes.
fn fixed_base_factor(unit: &Unit) -> Option<(MeasureKind, f64)> {
    let base = Measure::new(&unit.to_str(), 1.0).normalize();
    match base.unit() {
        Unit::Gram => Some((MeasureKind::Weight, base.value())),
        Unit::Milliliter => Some((MeasureKind::Volume, base.value())),
        Unit::Teaspoon => Some((MeasureKind::Volume, base.value() * TSP_TO_ML)),
        _ => None,
    }
}

/// Exact factor converting `from` into `to`, when no ingredient density is needed.
fn fixed_conversion_factor(from: &Unit, to: &Unit) -> Option<f64> {
    if from.normalize() == to.normalize() {
        return Some(1.0);
    }
    let (from_kind, from_factor) = fixed_base_factor(from)?;
    let (to_kind, to_factor) = fixed_base_factor(to)?;
    (from_kind == to_kind && to_factor > 0.0).then(|| from_factor / to_factor)
}

/// Add `extra` into `base` in `base`'s unit when a fixed conversion exists,
/// carrying ranges from either side.
fn add_compatible_measure(base: &Measure, extra: &Measure) -> Option<Measure> {
    let factor = fixed_conversion_factor(extra.unit(), base.unit())?;
    let add_lo = extra.value() * factor;
    let add_hi = extra.upper_value().map_or(add_lo, |u| u * factor);
    let lo = base.value() + add_lo;
    if !add_lo.is_finite()
        || add_lo < 0.0
        || !add_hi.is_finite()
        || (add_lo == 0.0 && add_hi <= 0.0)
        || !lo.is_finite()
    {
        return None;
    }
    let hi = base.upper_value().unwrap_or(base.value()) + add_hi;
    let unit = base.unit().to_str();
    if hi.is_finite() && hi > lo {
        Some(Measure::with_range(&unit, lo, hi))
    } else {
        Some(Measure::new(&unit, lo))
    }
}

fn is_bare_whole(measure: &Measure) -> bool {
    measure.unit().normalize() == Unit::Whole
}

fn names_unit(text: &str, unit: &str) -> bool {
    let target = singular(unit.trim()).to_ascii_lowercase();
    !target.is_empty()
        && text
            .split(|c: char| !c.is_alphanumeric())
            .filter(|tok| !tok.is_empty())
            .any(|tok| singular(&tok.to_ascii_lowercase()) == target)
}

fn with_unit(measure: &Measure, unit: &str) -> Measure {
    match measure.upper_value() {
        Some(upper) if upper > measure.value() => Measure::with_range(unit, measure.value(), upper),
        _ => Measure::new(unit, measure.value()),
    }
}

/// Rebind a bare `whole` extra stored by an older parser to the unit its text
/// names: first via the current clause parser, then via a primary unit named in
/// the text (`"plus an extra wedge"` with `1 wedge`).
fn repair_bare_whole(
    measure: Measure,
    reparsed: &[Measure],
    text: &str,
    primary: &[Measure],
) -> Measure {
    if !is_bare_whole(&measure) {
        return measure;
    }
    if let Some(specific) = reparsed.iter().find(|m| !is_bare_whole(m)) {
        return with_unit(&measure, &specific.unit().to_str());
    }
    primary
        .iter()
        .filter(|p| !is_bare_whole(p))
        .map(|p| p.unit().to_str())
        .find(|unit| names_unit(text, unit))
        .map_or(measure.clone(), |unit| with_unit(&measure, &unit))
}

fn plus_extra_measures(plus_extra: Option<&PlusExtra>, primary: &[Measure]) -> Vec<Measure> {
    let Some(pe) = plus_extra else {
        return Vec::new();
    };
    let positive = |m: &Measure| {
        (m.value().is_finite() && m.value() > 0.0)
            || (m.value() >= 0.0 && m.upper_value().is_some_and(|u| u.is_finite() && u > 0.0))
    };
    let stored: Vec<Measure> = pe
        .amount
        .as_ref()
        .map_or_default(AmountExpr::effective_measures);
    if !stored.is_empty() && !stored.iter().any(is_bare_whole) {
        return stored.into_iter().filter(positive).collect();
    }

    let (reparsed, _) =
        crate::parser::ir::parse_plus_clause(&pe.text, crate::default_parser().units());
    let reparsed: Vec<Measure> = reparsed
        .as_ref()
        .map_or_default(AmountExpr::effective_measures);
    // Stored values win over the text: `scale` updates `amount` but not `text`.
    let source = if pe.amount.is_some() {
        stored
    } else {
        reparsed.clone()
    };
    source
        .into_iter()
        .filter(positive)
        .map(|m| repair_bare_whole(m, &reparsed, &pe.text, primary))
        .collect()
}

/// Top-level quantity of an [`Ingredient`](crate::Ingredient).
#[derive(Clone, PartialEq, Eq, PartialOrd, Debug, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[cfg_attr(feature = "wasm", derive(tsify_next::Tsify))]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum Quantity {
    /// No measured quantity (e.g. `"salt to taste"`).
    #[default]
    None,
    /// One or more measured equivalents.
    Measured(MeasuredQuantity),
}

impl Quantity {
    /// Build a `Quantity` from a list of equivalent [`AmountExpr`]s.
    /// Returns [`Quantity::None`] when `equivalents` is empty.
    pub fn from_equivalents(
        equivalents: Vec<AmountExpr>,
        divided: bool,
        plus_extra: Option<PlusExtra>,
    ) -> Self {
        if equivalents.is_empty() {
            Quantity::None
        } else {
            Quantity::Measured(MeasuredQuantity {
                equivalents,
                divided,
                plus_extra,
            })
        }
    }

    /// Build a `Quantity` from flat equivalent [`Measure`]s (each becomes a
    /// single-term [`AmountExpr`]).
    pub fn from_measures(measures: Vec<Measure>) -> Self {
        let equivalents = measures.into_iter().map(AmountExpr::single).collect();
        Self::from_equivalents(equivalents, false, None)
    }

    /// True if no measurement was parsed.
    pub fn is_none(&self) -> bool {
        matches!(self, Quantity::None)
    }

    /// True if at least one measurement was parsed.
    pub fn is_measured(&self) -> bool {
        matches!(self, Quantity::Measured(_))
    }

    /// Borrow the inner [`MeasuredQuantity`], if present.
    pub fn as_measured(&self) -> Option<&MeasuredQuantity> {
        match self {
            Quantity::None => None,
            Quantity::Measured(mq) => Some(mq),
        }
    }

    /// Resolve effective measures (summing additive terms and multiplying
    /// container counts by `per_unit`). Empty for [`Quantity::None`].
    pub fn effective_measures(&self) -> Vec<Measure> {
        match self {
            Quantity::None => Vec::new(),
            Quantity::Measured(mq) => mq.effective_measures(),
        }
    }

    /// Preferred canonical measure (metric weight, then imperial weight, then
    /// first effective measure).
    pub fn canonical_amount(&self) -> Option<Measure> {
        self.as_measured()
            .and_then(MeasuredQuantity::canonical_amount)
    }

    /// Preferred weight measure, metric first (including multiplied
    /// `count * per_unit` weights).
    pub fn canonical_weight(&self) -> Option<Measure> {
        self.as_measured()
            .and_then(MeasuredQuantity::canonical_weight)
    }

    /// Weight in grams when a weight measure is present.
    pub fn canonical_weight_grams(&self) -> Option<f64> {
        self.as_measured()
            .and_then(MeasuredQuantity::canonical_weight_grams)
    }

    /// Effective measures with any quantified `plus_extra` resolved; see
    /// [`MeasuredQuantity::resolve_with_plus_extra`]. Empty for [`Quantity::None`].
    pub fn resolve_with_plus_extra(&self) -> ResolvedQuantity {
        self.as_measured()
            .map_or_default(MeasuredQuantity::resolve_with_plus_extra)
    }

    /// Whether `"divided"` was specified.
    pub fn divided(&self) -> bool {
        self.as_measured().is_some_and(|mq| mq.divided)
    }

    /// Trailing extra/surplus specification, if any.
    pub fn plus_extra(&self) -> Option<&PlusExtra> {
        self.as_measured().and_then(|mq| mq.plus_extra.as_ref())
    }

    /// Scale this quantity by `factor`.
    pub fn scale(&self, factor: f64) -> Self {
        match self {
            Quantity::None => Quantity::None,
            Quantity::Measured(mq) => Quantity::Measured(mq.scale(factor)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn container_size_multiplies_in_effective_measures_and_scales_count_only() {
        let qty = Quantity::from_equivalents(
            vec![AmountExpr::with_per_unit(
                Measure::new("can", 2.0),
                Measure::new("oz", 14.5),
            )],
            false,
            None,
        );
        assert_eq!(
            qty.effective_measures(),
            vec![Measure::new("can", 2.0), Measure::new("oz", 29.0)]
        );
        assert_eq!(qty.canonical_weight(), Some(Measure::new("oz", 29.0)));

        let doubled = qty.scale(2.0);
        assert_eq!(
            doubled.effective_measures(),
            vec![Measure::new("can", 4.0), Measure::new("oz", 58.0)]
        );
        let term = &doubled.as_measured().map(|m| &m.equivalents[0].terms[0]);
        assert_eq!(
            term.and_then(|t| t.per_unit.as_ref()),
            Some(&Measure::new("oz", 14.5))
        );
    }

    #[test]
    fn additive_terms_sum_compatible_and_preserve_incompatible() {
        let compat = AmountExpr::sum(vec![
            QuantityTerm::new(Measure::new("cup", 1.0)),
            QuantityTerm::new(Measure::new("tbsp", 2.0)),
        ]);
        let eff = compat.effective_measures();
        assert_eq!(eff.len(), 1);
        assert_eq!(eff[0].to_string(), "1⅛ cups");

        let incompat = AmountExpr::sum(vec![
            QuantityTerm::new(Measure::new("cup", 1.0)),
            QuantityTerm::new(Measure::new("g", 100.0)),
        ]);
        assert_eq!(
            incompat.effective_measures(),
            vec![Measure::new("cup", 1.0), Measure::new("g", 100.0)]
        );
    }

    #[test]
    fn effective_measures_sums_matching_per_unit_totals_into_folded_terms() {
        let same_vol = AmountExpr::sum(vec![
            QuantityTerm::new(Measure::new("cup", 1.0)),
            QuantityTerm::with_per_unit(Measure::new("carton", 1.0), Measure::new("cup", 1.0)),
        ]);
        let eff = same_vol.effective_measures();
        assert_eq!(eff.len(), 2);
        assert_eq!(eff[0].to_string(), "2 cups");
        assert_eq!(eff[1], Measure::new("carton", 1.0));

        let mixed_weight = Quantity::from_equivalents(
            vec![AmountExpr::sum(vec![
                QuantityTerm::new(Measure::new("g", 200.0)),
                QuantityTerm::with_per_unit(Measure::new("can", 1.0), Measure::new("oz", 14.5)),
            ])],
            false,
            None,
        );
        let grams = mixed_weight.canonical_weight_grams().unwrap();
        let expected = 200.0 + 14.5 * 28.3495;
        assert!(
            (grams - expected).abs() < 1e-3,
            "got {grams}, want {expected}"
        );
    }

    #[test]
    fn quantity_term_display_preserves_ranges_with_per_unit() {
        let ranged = QuantityTerm::with_per_unit(
            Measure::with_range("can", 2.0, 3.0),
            Measure::new("oz", 14.5),
        );
        assert_eq!(ranged.to_string(), "2 - 3 (14½ oz) cans");

        let up_to = QuantityTerm::with_per_unit(
            Measure::with_range("can", 0.0, 3.0),
            Measure::new("oz", 14.5),
        );
        assert_eq!(up_to.to_string(), "3 (14½ oz) cans");
    }
}
