use crate::{ScrapeError, ScrapedRecipe};
use serde::Deserialize;

pub(crate) fn parse_chefsteps(json: &str) -> Result<ScrapedRecipe, ScrapeError> {
    let v: Root = serde_json::from_str(json)?;
    let ingredients = v
        .ingredients
        .iter()
        .map(|i| {
            let base = [i.quantity.trim(), i.unit.trim(), i.title.trim()]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            let note = i.note.trim();
            if note.is_empty() {
                base
            } else if base.is_empty() {
                note.to_string()
            } else {
                format!("{base}, {note}")
            }
        })
        .collect();
    let instructions = v.steps.iter().map(|i| i.directions.clone()).collect();
    Ok(ScrapedRecipe {
        sections: vec![crate::RecipeSection::new(ingredients, instructions)],
        name: v.title,
        url: v.url,
        image: Some(v.image),
        // ChefSteps API doesn't provide yield/metadata in the parsed format.
        ..Default::default()
    })
}

#[derive(Deserialize)]
struct Root {
    title: String,
    image: String,
    url: String,
    ingredients: Vec<Ingredient>,
    steps: Vec<Step>,
}

#[derive(Deserialize)]
struct Ingredient {
    title: String,
    quantity: String,
    unit: String,
    note: String,
}

#[derive(Deserialize)]
struct Step {
    directions: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn omits_extra_spaces_when_quantity_or_unit_is_empty() {
        let json = r#"{
            "title": "Simple Eggs",
            "image": "https://example.com/eggs.jpg",
            "url": "https://www.chefsteps.com/activities/simple-eggs",
            "ingredients": [
                { "quantity": "2", "unit": "", "title": "eggs", "note": "" },
                { "quantity": "", "unit": "", "title": "kosher salt", "note": "to taste" },
                { "quantity": "1", "unit": "tbsp", "title": "butter", "note": "unsalted" },
                { "quantity": "", "unit": "pinch", "title": "pepper", "note": "" }
            ],
            "steps": [{ "directions": "Cook gently." }]
        }"#;

        let recipe = parse_chefsteps(json).unwrap();
        assert_eq!(
            recipe.ingredients().collect::<Vec<_>>(),
            vec![
                "2 eggs",
                "kosher salt, to taste",
                "1 tbsp butter, unsalted",
                "pinch pepper",
            ]
        );
    }
}
