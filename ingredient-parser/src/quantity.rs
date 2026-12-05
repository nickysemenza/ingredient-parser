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

use crate::unit::{Measure, MeasureKind, Unit};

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
                if *self.measure.unit() == Unit::Whole {
                    write!(f, "{} ({pu})", self.measure)
                } else {
                    write!(
                        f,
                        "{} ({pu}) {}",
                        crate::util::format_quantity(self.measure.value()),
                        self.measure.unit_as_string()
                    )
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
            if !folded.contains(&total) {
                folded.push(total);
            }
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

    /// Preferred canonical measure: first weight measure in [`Self::effective_measures`],
    /// else first effective measure.
    pub fn canonical_amount(&self) -> Option<Measure> {
        let measures = self.effective_measures();
        measures
            .iter()
            .find(|m| matches!(m.kind(), MeasureKind::Weight))
            .or_else(|| measures.first())
            .cloned()
    }

    /// First explicit or derived weight measure (including `count * per_unit`
    /// totals like `2 * 14.5 oz = 29 oz`).
    pub fn canonical_weight(&self) -> Option<Measure> {
        self.effective_measures()
            .into_iter()
            .find(|m| matches!(m.kind(), MeasureKind::Weight))
    }

    /// Total weight in grams if any effective measure has [`MeasureKind::Weight`].
    pub fn canonical_weight_grams(&self) -> Option<f64> {
        self.canonical_weight().map(|m| m.normalize().value())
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

    /// Preferred canonical measure (first weight, else first effective measure).
    pub fn canonical_amount(&self) -> Option<Measure> {
        self.as_measured()
            .and_then(MeasuredQuantity::canonical_amount)
    }

    /// First weight measure (including multiplied `count * per_unit` weights).
    pub fn canonical_weight(&self) -> Option<Measure> {
        self.as_measured()
            .and_then(MeasuredQuantity::canonical_weight)
    }

    /// Weight in grams when a weight measure is present.
    pub fn canonical_weight_grams(&self) -> Option<f64> {
        self.as_measured()
            .and_then(MeasuredQuantity::canonical_weight_grams)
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
}
