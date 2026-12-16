//! The recipe shape shared across the workspace and with external consumers,
//! plus the source-independent step that parses its raw lines.
//!
//! [`RecipeSection`], [`RecipeMeta`], and [`RecipeTimes`] are plain serde data
//! that web scraping and cookbook extraction both produce. [`parse_sections`]
//! and [`execute_sections`] run those raw lines through the `ingredient` parser.
//! Yields have one definition, in `ingredient`, re-exported here.

mod parsing;
mod types;

pub use ingredient::{
    ParsedRecipeYield as RecipeYield, ServingsRange, YieldAmount, YieldUnitKind, parse_yield,
};
pub use parsing::{
    IngredientObservation, InstructionDiagnostic, ParsedRecipe, ParsedSection, RecipeExecution,
    execute_sections, parse_sections,
};
pub use types::{RecipeMeta, RecipeSection, RecipeTimes, null_as_empty_vec};

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    /// The yield JSON is a public contract: stored and sent by consumers of
    /// `recipe` and `recipe-scraper`.
    #[test]
    fn recipe_yield_json_shape() {
        let count = parse_yield("Makes 12 pancakes").unwrap();
        let json = serde_json::json!({
            "raw": "Makes 12 pancakes",
            "equivalents": [{"value": 12.0, "unit": "pancake", "unit_kind": "count"}],
        });
        assert_eq!(serde_json::to_value(&count).unwrap(), json);
        assert_eq!(serde_json::from_value::<RecipeYield>(json).unwrap(), count);

        let range = serde_json::to_value(parse_yield("Serves 4-6").unwrap()).unwrap();
        assert_eq!(range["servings"], serde_json::json!({"min": 4, "max": 6}));
        assert_eq!(
            serde_json::from_str::<RecipeYield>(r#"{"raw": ""}"#).unwrap(),
            RecipeYield::default()
        );
    }
}
