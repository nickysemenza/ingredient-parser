use std::fmt;

use serde::{Deserialize, Serialize};

use crate::canonical::{
    DensityQualifier, IngredientItem, ItemsRelation, SubRecipeHint, build_items_and_relation,
    infer_density_qualifier,
};
use crate::quantity::Quantity;
use crate::unit::Measure;
use crate::usage::{IngredientUsage, classify_usage};
use crate::{PARSER_VERSION, ParseNotes, from_str};

fn default_parser_version() -> String {
    PARSER_VERSION.to_string()
}

// `PartialEq`/`PartialOrd` are hand-written below (excluding `parser_version`,
// `raw`, and `parse_notes`), so they're intentionally absent from this derive list.
/// A parsed ingredient line with typed v2 structure.
///
/// # Fields
///
/// * `parser_version` - Semver version of the parser that produced this result ([`PARSER_VERSION`])
/// * `raw` - Preserved raw source line
/// * `items` - One or more parsed food items (`items.len() >= 1`, except an
///   empty list for a cookbook table header row such as
///   `FLOUR | BAKER’S % | WEIGHT`, which names no food), each with
///   surface `name`, normalized `canonical_name`, nutrition-bearing `form`,
///   prep-only `prep`, `edible_state`, optional `brand`, and optional per-item
///   `quantity` override (`None` inherits the line's top-level `quantity`)
/// * `items_relation` - Whether `items` is a single food, alternatives (`or`),
///   or a compound (`and`)
/// * `quantity` - Structured [`Quantity`] (`None` or `Measured` with equivalents,
///   additive terms, per-unit container sizes, `divided`, and `plus_extra`)
/// * `modifier` - Preserved human-readable full modifier text for display/UI
/// * `optional` - Whether this ingredient is optional
/// * `usage` - The role the line declares (e.g. `"oil, for frying"` -> `FryingMedium`)
/// * `density_qualifier` - Packing/cut qualifier relevant to volume-to-weight density
/// * `sub_recipe_hint` - Extracted cross-reference / sub-recipe hint
/// * `parse_notes` - Non-failing parse diagnostics and structural flags
///
/// # Examples
///
/// ```
/// use ingredient::from_str;
///
/// let ingredient = from_str("2 cups all-purpose flour, sifted");
/// assert_eq!(ingredient.primary_name(), "all-purpose flour");
/// assert_eq!(ingredient.primary_canonical_name(), "all-purpose flour");
/// assert_eq!(ingredient.effective_measures().len(), 1);
/// assert_eq!(ingredient.modifier, Some("sifted".to_string()));
/// ```
#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[cfg_attr(feature = "wasm", derive(tsify_next::Tsify))]
pub struct Ingredient {
    /// Semver version of the parser that produced this parse.
    #[serde(default = "default_parser_version")]
    pub parser_version: String,
    /// Original raw input line as provided to the parser.
    #[serde(default)]
    pub raw: String,
    /// One or more structured food items. Empty only for a table header row
    /// (see [`crate::is_table_header_line`]), which callers should drop.
    pub items: Vec<IngredientItem>,
    /// Relationship among `items` (`single`, `alternate`, or `compound`).
    #[serde(default)]
    pub items_relation: ItemsRelation,
    /// Structured quantity (`none` or `measured`).
    #[serde(default)]
    pub quantity: Quantity,
    /// Preserved human-readable full modifier text for display/UI alongside
    /// structured `prep`/`form` on each item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modifier: Option<String>,
    /// Whether this ingredient is optional (e.g., wrapped in parentheses or `(optional)`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub optional: bool,
    /// The role this line plays in the recipe (frying medium, garnish, ...).
    pub usage: IngredientUsage,
    /// Volume-to-weight density qualifier (chopped, sifted, packed, melted, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub density_qualifier: Option<DensityQualifier>,
    /// Extracted sub-recipe cross-reference hint (e.g. `(page 214)` or `1/2 recipe ...`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub_recipe_hint: Option<SubRecipeHint>,
    /// Non-failing diagnostics and structural flags describing how this line parsed.
    #[serde(default)]
    pub parse_notes: ParseNotes,
}

impl Default for Ingredient {
    fn default() -> Self {
        Self {
            parser_version: PARSER_VERSION.to_string(),
            raw: String::new(),
            items: vec![IngredientItem::default()],
            items_relation: ItemsRelation::Single,
            quantity: Quantity::None,
            modifier: None,
            optional: false,
            usage: IngredientUsage::Normal,
            density_qualifier: None,
            sub_recipe_hint: None,
            parse_notes: ParseNotes::default(),
        }
    }
}

// Identity is the parsed *semantic* data only; `parser_version`, `raw`, and
// `parse_notes` are metadata/provenance so equivalent spellings ("1/2 cup flour"
// vs "½ cup flour") and hand-built ingredients compare equal.
//
// Both impls exhaustively destructure `Self` with no `..` so any new field must
// explicitly be placed into identity or metadata.
impl PartialEq for Ingredient {
    fn eq(&self, other: &Self) -> bool {
        let Self {
            parser_version: _,
            raw: _,
            items,
            items_relation,
            quantity,
            modifier,
            optional,
            usage,
            density_qualifier,
            sub_recipe_hint,
            parse_notes: _,
        } = self;
        *items == other.items
            && *items_relation == other.items_relation
            && *quantity == other.quantity
            && *modifier == other.modifier
            && *optional == other.optional
            && *usage == other.usage
            && *density_qualifier == other.density_qualifier
            && *sub_recipe_hint == other.sub_recipe_hint
    }
}

impl PartialOrd for Ingredient {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        let Self {
            parser_version: _,
            raw: _,
            items,
            items_relation,
            quantity,
            modifier,
            optional,
            usage,
            density_qualifier,
            sub_recipe_hint,
            parse_notes: _,
        } = self;
        (
            items,
            items_relation,
            quantity,
            modifier,
            optional,
            usage,
            density_qualifier,
            sub_recipe_hint,
        )
            .partial_cmp(&(
                &other.items,
                &other.items_relation,
                &other.quantity,
                &other.modifier,
                &other.optional,
                &other.usage,
                &other.density_qualifier,
                &other.sub_recipe_hint,
            ))
    }
}

impl Ingredient {
    /// Construct a new [`Ingredient`] from a surface name, structured [`Quantity`],
    /// and optional modifier.
    ///
    /// # Example
    /// ```
    /// use ingredient::{Ingredient, Quantity, unit::Measure};
    ///
    /// let ingredient = Ingredient::new(
    ///     "flour",
    ///     Quantity::from_measures(vec![Measure::new("cups", 2.0)]),
    ///     Some("sifted"),
    /// );
    /// assert_eq!(ingredient.primary_name(), "flour");
    /// ```
    pub fn new(name: &str, quantity: Quantity, modifier: Option<&str>) -> Self {
        Self::build_manual(name, quantity, modifier, false)
    }

    /// Construct a new optional [`Ingredient`].
    ///
    /// # Example
    /// ```
    /// use ingredient::{Ingredient, Quantity, unit::Measure};
    ///
    /// let ingredient = Ingredient::new_optional(
    ///     "walnuts",
    ///     Quantity::from_measures(vec![Measure::new("cup", 0.5)]),
    ///     Some("chopped"),
    /// );
    /// assert!(ingredient.optional);
    /// ```
    pub fn new_optional(name: &str, quantity: Quantity, modifier: Option<&str>) -> Self {
        Self::build_manual(name, quantity, modifier, true)
    }

    fn build_manual(
        name: &str,
        quantity: Quantity,
        modifier: Option<&str>,
        optional: bool,
    ) -> Self {
        let (items, items_relation) = build_items_and_relation(name, &[], modifier);
        let density_qualifier = infer_density_qualifier(&[], modifier);
        let usage = classify_usage(name, modifier, None, None);
        Ingredient {
            parser_version: PARSER_VERSION.to_string(),
            raw: String::new(),
            items,
            items_relation,
            quantity,
            modifier: modifier.map(String::from),
            optional,
            usage,
            density_qualifier,
            sub_recipe_hint: None,
            parse_notes: ParseNotes::default(),
        }
    }

    /// The primary (first) parsed [`IngredientItem`].
    pub fn primary_item(&self) -> Option<&IngredientItem> {
        self.items.first()
    }

    /// Surface name of the primary item (or `""` if somehow empty).
    pub fn primary_name(&self) -> &str {
        self.items.first().map_or_default(|i| i.name.as_str())
    }

    /// Canonical normalized lookup noun of the primary item.
    pub fn primary_canonical_name(&self) -> &str {
        self.items
            .first()
            .map_or_default(|i| i.canonical_name.as_str())
    }

    /// Human-readable combined name across [`Self::items`], joining with
    /// `" or "` for [`ItemsRelation::Alternate`] and `" and "` for
    /// [`ItemsRelation::Compound`].
    pub fn display_name(&self) -> String {
        match self.items.as_slice() {
            [] => String::new(),
            [only] => only.name.clone(),
            many => {
                let sep = match self.items_relation {
                    ItemsRelation::Alternate => " or ",
                    ItemsRelation::Compound => " and ",
                    ItemsRelation::Single => ", ",
                };
                many.iter()
                    .map(|i| i.name.as_str())
                    .collect::<Vec<_>>()
                    .join(sep)
            }
        }
    }

    /// Resolved effective measures (summing additive terms and multiplying
    /// container counts by `per_unit`).
    pub fn effective_measures(&self) -> Vec<Measure> {
        self.quantity.effective_measures()
    }

    /// Preferred canonical measure (metric weight, then imperial weight, then
    /// first effective measure).
    pub fn canonical_amount(&self) -> Option<Measure> {
        self.quantity.canonical_amount()
    }

    /// Preferred explicit or derived weight measure, metric first (including
    /// multiplied container weights).
    pub fn canonical_weight(&self) -> Option<Measure> {
        self.quantity.canonical_weight()
    }

    /// Effective measures with any quantified `plus_extra` resolved; see
    /// [`MeasuredQuantity::resolve_with_plus_extra`](crate::MeasuredQuantity::resolve_with_plus_extra).
    pub fn resolve_with_plus_extra(&self) -> crate::ResolvedQuantity {
        self.quantity.resolve_with_plus_extra()
    }

    /// Effective quantity for `self.items[index]`, falling back to the line's
    /// top-level [`Self::quantity`] when the item has no per-item override.
    pub fn item_quantity(&self, index: usize) -> Option<&Quantity> {
        self.items
            .get(index)
            .map(|item| item.quantity.as_ref().unwrap_or(&self.quantity))
    }

    /// Scale every scalable measure in [`Self::quantity`] by `factor`.
    ///
    /// Non-scalable measures (length, temperature, time) and per-unit container
    /// sizes stay fixed; only the outer quantity scales.
    ///
    /// # Example
    /// ```
    /// use ingredient::{Ingredient, Quantity, unit::Measure};
    ///
    /// let doubled = Ingredient::new(
    ///     "flour",
    ///     Quantity::from_measures(vec![Measure::new("cup", 1.5)]),
    ///     None,
    /// )
    /// .scale(2.0);
    /// assert_eq!(doubled.effective_measures()[0].value(), 3.0);
    /// ```
    pub fn scale(&self, factor: f64) -> Ingredient {
        Ingredient {
            parser_version: self.parser_version.clone(),
            raw: self.raw.clone(),
            items: self.items.iter().map(|i| i.scale(factor)).collect(),
            items_relation: self.items_relation,
            quantity: self.quantity.scale(factor),
            modifier: self.modifier.clone(),
            optional: self.optional,
            usage: self.usage,
            density_qualifier: self.density_qualifier,
            sub_recipe_hint: self.sub_recipe_hint.clone(),
            parse_notes: self.parse_notes,
        }
    }
}

impl From<&str> for Ingredient {
    fn from(value: &str) -> Ingredient {
        from_str(value)
    }
}

impl std::str::FromStr for Ingredient {
    /// Parsing never fails — unparseable input falls back to a name-only
    /// ingredient — so the error type is [`Infallible`](std::convert::Infallible).
    type Err = std::convert::Infallible;

    /// Enables the idiomatic `str::parse` form alongside [`From<&str>`]:
    ///
    /// ```
    /// use ingredient::Ingredient;
    ///
    /// let ing: Ingredient = "2 cups flour, sifted".parse().unwrap();
    /// assert_eq!(ing.primary_name(), "flour");
    /// ```
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(from_str(s))
    }
}

impl fmt::Display for Ingredient {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let amounts: Vec<String> = self
            .effective_measures()
            .iter()
            .map(ToString::to_string)
            .collect();
        let modifier = self
            .modifier
            .as_ref()
            .map_or_else(String::new, |m| format!(", {m}"));

        let amount_list = if amounts.is_empty() {
            "n/a ".to_string()
        } else {
            format!("{} ", amounts.join(" / "))
        };

        let optional_marker = if self.optional { " (optional)" } else { "" };

        if self.items_relation == ItemsRelation::Alternate
            && self.items.iter().any(|item| item.quantity.is_some())
        {
            let parts: Vec<String> = self
                .items
                .iter()
                .enumerate()
                .map(|(idx, item)| match &item.quantity {
                    Some(q) => {
                        let q_str: Vec<String> = q
                            .effective_measures()
                            .iter()
                            .map(ToString::to_string)
                            .collect();
                        if q_str.is_empty() {
                            item.name.clone()
                        } else {
                            format!("{} {}", q_str.join(" / "), item.name)
                        }
                    }
                    None if idx == 0 => format!("{amount_list}{}", item.name),
                    None => item.name.clone(),
                })
                .collect();
            return write!(f, "{}{}{}", parts.join(" or "), modifier, optional_marker);
        }

        write!(
            f,
            "{}{}{}{}",
            amount_list,
            self.display_name(),
            modifier,
            optional_marker
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unit::Measure;

    #[test]
    fn scale_maps_every_measure() {
        let ing = Ingredient::new(
            "flour",
            Quantity::from_measures(vec![Measure::new("cup", 1.0), Measure::new("ml", 240.0)]),
            Some("sifted"),
        );
        let doubled = ing.scale(2.0);
        let eff = doubled.effective_measures();

        assert_eq!(eff[0].value(), 2.0);
        assert_eq!(eff[1].value(), 480.0);
        assert_eq!(doubled.items, ing.items);
        assert_eq!(doubled.modifier, ing.modifier);
        assert_eq!(doubled.optional, ing.optional);
        assert_eq!(doubled.usage, ing.usage);
    }

    #[test]
    fn scale_leaves_non_scalable_measures_alone() {
        let ing = Ingredient::new(
            "pie crust",
            Quantity::from_measures(vec![Measure::new("whole", 1.0), Measure::new("inch", 9.0)]),
            None,
        );
        let doubled = ing.scale(2.0);
        let eff = doubled.effective_measures();
        assert_eq!(eff[0].value(), 2.0);
        assert_eq!(eff[1].value(), 9.0);
    }

    #[test]
    fn scale_preserves_parse_notes() {
        let mut ing = Ingredient::new(
            "flour",
            Quantity::from_measures(vec![Measure::new("cup", 1.0)]),
            None,
        );
        ing.parse_notes = ParseNotes {
            fell_back: true,
            ..Default::default()
        };

        let scaled = ing.scale(2.0);
        assert!(
            scaled.parse_notes.fell_back,
            "parse_notes was dropped by scale"
        );
    }

    #[test]
    fn test_ingredient_display() {
        let ingredient = Ingredient::new(
            "flour",
            Quantity::from_measures(vec![Measure::new("cups", 2.0)]),
            None,
        );
        assert_eq!(ingredient.to_string(), "2 cups flour");

        let ingredient = Ingredient::new(
            "flour",
            Quantity::from_measures(vec![Measure::new("cups", 2.0)]),
            Some("sifted"),
        );
        assert_eq!(ingredient.to_string(), "2 cups flour, sifted");

        let ingredient = Ingredient::new(
            "water",
            Quantity::from_measures(vec![Measure::new("cup", 1.0), Measure::new("ml", 240.0)]),
            None,
        );
        assert_eq!(ingredient.to_string(), "1 cup / 240 ml water");

        let ingredient = Ingredient::new("salt", Quantity::None, Some("to taste"));
        assert_eq!(ingredient.to_string(), "n/a salt, to taste");

        let ingredient = Ingredient::new_optional(
            "walnuts",
            Quantity::from_measures(vec![Measure::new("cup", 0.5)]),
            Some("chopped"),
        );
        assert_eq!(ingredient.to_string(), "½ cup walnuts, chopped (optional)");
    }

    #[test]
    fn parse_notes_excluded_from_identity() {
        use crate::Confidence;
        let mut a = Ingredient::new(
            "flour",
            Quantity::from_measures(vec![Measure::new("cup", 1.0)]),
            None,
        );
        let mut b = a.clone();
        a.parse_notes = ParseNotes {
            confidence: Confidence::High,
            fell_back: false,
            unparsed_digit: false,
            ..Default::default()
        };
        b.parse_notes = ParseNotes {
            confidence: Confidence::Low,
            fell_back: true,
            unparsed_digit: true,
            ..Default::default()
        };
        assert_eq!(a, b, "differing only in parse_notes must stay equal");

        let c = Ingredient::new(
            "sugar",
            Quantity::from_measures(vec![Measure::new("cup", 1.0)]),
            None,
        );
        assert_ne!(a, c, "a real name difference must be unequal");
    }
}
