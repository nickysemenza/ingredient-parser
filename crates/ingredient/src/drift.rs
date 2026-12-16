//! Deterministic parse-drift comparison between a stored [`Ingredient`] and
//! a freshly reparsed [`Ingredient`].

use serde::{Deserialize, Serialize};

use crate::Ingredient;

/// Individual fields checked by [`parse_drift`].
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[cfg_attr(feature = "wasm", derive(tsify_next::Tsify))]
#[serde(rename_all = "snake_case")]
pub enum DriftField {
    ParserVersion,
    Items,
    CanonicalName,
    ItemsRelation,
    Quantity,
    EffectiveMeasures,
    Modifier,
    Optional,
    Usage,
    DensityQualifier,
    SubRecipeHint,
}

/// Structured diff summary produced by [`parse_drift`].
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[cfg_attr(feature = "wasm", derive(tsify_next::Tsify))]
pub struct ParseDrift {
    /// True if any semantic parsed field changed (excludes `parser_version`-only bumps).
    pub semantic_changed: bool,
    /// True if `parser_version` changed.
    pub version_changed: bool,
    /// Ordered list of fields that differed between `stored` and `reparsed`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed_fields: Vec<DriftField>,
}

/// Compare a previously stored [`Ingredient`] with a newly reparsed one to
/// detect version bumps and semantic parse drift.
pub fn parse_drift(stored: &Ingredient, reparsed: &Ingredient) -> ParseDrift {
    let mut changed_fields = Vec::new();
    let version_changed = stored.parser_version != reparsed.parser_version;
    if version_changed {
        changed_fields.push(DriftField::ParserVersion);
    }

    let mut semantic_changed = false;
    let mut record_semantic = |field: DriftField| {
        semantic_changed = true;
        changed_fields.push(field);
    };

    if stored.items != reparsed.items {
        record_semantic(DriftField::Items);
        let stored_canon: Vec<&str> = stored
            .items
            .iter()
            .map(|i| i.canonical_name.as_str())
            .collect();
        let reparsed_canon: Vec<&str> = reparsed
            .items
            .iter()
            .map(|i| i.canonical_name.as_str())
            .collect();
        if stored_canon != reparsed_canon {
            record_semantic(DriftField::CanonicalName);
        }
    }
    if stored.items_relation != reparsed.items_relation {
        record_semantic(DriftField::ItemsRelation);
    }
    if stored.quantity != reparsed.quantity {
        record_semantic(DriftField::Quantity);
        if stored.effective_measures() != reparsed.effective_measures() {
            record_semantic(DriftField::EffectiveMeasures);
        }
    }
    if stored.modifier != reparsed.modifier {
        record_semantic(DriftField::Modifier);
    }
    if stored.optional != reparsed.optional {
        record_semantic(DriftField::Optional);
    }
    if stored.usage != reparsed.usage {
        record_semantic(DriftField::Usage);
    }
    if stored.density_qualifier != reparsed.density_qualifier {
        record_semantic(DriftField::DensityQualifier);
    }
    if stored.sub_recipe_hint != reparsed.sub_recipe_hint {
        record_semantic(DriftField::SubRecipeHint);
    }

    ParseDrift {
        semantic_changed,
        version_changed,
        changed_fields,
    }
}
