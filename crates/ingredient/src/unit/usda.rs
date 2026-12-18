//! USDA FoodData Central unit vocabulary: portion modifiers and branded
//! serving-size codes, normalized to the units the conversion graph keys on.

use super::{Unit, parse_portion_label};

/// The conversion-graph unit for a USDA portion modifier (`food_portion.modifier`).
///
/// A trailing clarifying parenthetical — a dimension (`"large (7-1/4\" long)"`)
/// or a count (`"cup (4.86 large eggs)"`) — is dropped so the portion reaches
/// the bare unit a recipe line parses to. A density-qualified portion is then
/// canonicalized through [`parse_portion_label`] (`"cup, finely chopped"` →
/// `"cup chopped"`), the label [`make_graph`](super::make_graph) folds onto its
/// qualified node. Anything else is returned trimmed, as written. A modifier
/// that is entirely parenthetical is kept whole rather than emptied.
///
/// ```
/// use ingredient::unit::usda_portion_unit;
///
/// assert_eq!(usda_portion_unit("large (7-1/4\" long)"), "large");
/// assert_eq!(usda_portion_unit("cup (4.86 large eggs)"), "cup");
/// assert_eq!(usda_portion_unit("cup, finely chopped"), "cup chopped");
/// assert_eq!(usda_portion_unit("tbsp"), "tbsp");
/// assert_eq!(usda_portion_unit("(1 NLEA serving)"), "(1 NLEA serving)");
/// ```
pub fn usda_portion_unit(modifier: &str) -> String {
    let stripped = strip_portion_parenthetical(modifier);
    match parse_portion_label(stripped) {
        (base, Some(qualifier)) if !matches!(base, Unit::Other(_)) => {
            format!("{} {}", base.to_str(), qualifier.as_str())
        }
        _ => stripped.to_string(),
    }
}

/// The text before a modifier's first parenthesis, or the whole modifier when
/// it has no parenthesis or nothing precedes it.
fn strip_portion_parenthetical(modifier: &str) -> &str {
    let modifier = modifier.trim();
    match modifier.split_once('(') {
        Some((base, _)) if !base.trim().is_empty() => base.trim(),
        _ => modifier,
    }
}

/// The unit spelling for a USDA branded `serving_size_unit` code, or `None`
/// for a code outside the FDC enumeration (the caller should drop the
/// serving mapping rather than guess).
///
/// | FDC code              | unit   |
/// | --------------------- | ------ |
/// | `GM`, `GRM`, `g`      | `"g"`  |
/// | `MLT`, `MC`, `ml`     | `"ml"` |
/// | `OZ`, `oz`            | `"oz"` |
/// | `MG`                  | `"mg"` |
/// | `IU`                  | `"IU"` |
///
/// ```
/// use ingredient::unit::usda_serving_size_unit;
///
/// assert_eq!(usda_serving_size_unit("GRM"), Some("g"));
/// assert_eq!(usda_serving_size_unit("MLT"), Some("ml"));
/// assert_eq!(usda_serving_size_unit("cup"), None);
/// ```
pub fn usda_serving_size_unit(code: &str) -> Option<&'static str> {
    match code {
        "GM" | "GRM" | "g" => Some("g"),
        "MLT" | "MC" | "ml" => Some("ml"),
        "OZ" | "oz" => Some("oz"),
        "MG" => Some("mg"),
        "IU" => Some("IU"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portion_units_reach_the_parsed_unit() {
        for (modifier, expected) in [
            ("large (7-1/4\" long)", "large"),
            ("cup (4.86 large eggs)", "cup"),
            ("  cup, shredded (packed)  ", "cup shredded"),
            ("tbsp, melted", "tbsp melted"),
            ("slice", "slice"),
            ("(1 NLEA serving)", "(1 NLEA serving)"),
            ("", ""),
        ] {
            assert_eq!(usda_portion_unit(modifier), expected, "{modifier:?}");
        }
    }

    #[test]
    fn serving_codes_resolve_to_graph_units() {
        use std::str::FromStr;
        for code in ["GM", "GRM", "g", "MLT", "MC", "ml", "OZ", "oz", "MG"] {
            let unit = usda_serving_size_unit(code).map(Unit::from_str);
            std::assert_matches!(
                unit,
                Some(Ok(u)) if !matches!(u, Unit::Other(_)),
                "{code}"
            );
        }
        assert_eq!(usda_serving_size_unit("IU"), Some("IU"));
        assert_eq!(usda_serving_size_unit("TBSP"), None);
    }
}
