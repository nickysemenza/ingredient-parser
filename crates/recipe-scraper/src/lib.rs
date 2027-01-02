//! Extracts a structured recipe (ingredients, instructions, yield, times) from
//! a recipe web page's raw HTML.
//!
//! Extraction does no I/O; the opt-in `fetch` feature adds `Fetcher`, which
//! downloads a page first. [`scrape`] tries tolerant schema.org
//! JSON-LD tree walking first (enriching flattened ingredient lists with DOM
//! group headings when WPRM/Tasty/Mediavine markup is present), then falls back
//! to structured HTML extractors (WP Recipe Maker, Tasty Recipes, Mediavine
//! Create, Jetpack, schema.org Microdata, Next.js `__NEXT_DATA__`, and
//! ChefSteps). [`extract_readable_markdown`] strips page chrome into compact
//! Markdown for downstream LLM extraction on non-schema pages.
//! [`parse_sections`] runs each scraped ingredient line through `ingredient`'s
//! v2 parser.

use chefsteps::parse_chefsteps;
use html::{enrich_sections_from_dom, scrape_from_html};
use html_escape::decode_html_entities;
use ld_json::{extract_ld, scrape_from_ld_blocks};
// Public entrypoint for callers parsing yields without scraping a page.
pub use ld_json::parse_yield_string;
pub use markdown::extract_readable_markdown;
use scraper::Html;

use serde::{Deserialize, Serialize};
mod chefsteps;
#[cfg(all(feature = "fetch", not(target_arch = "wasm32")))]
mod fetch;
mod html;
pub mod ld_json;
pub mod markdown;
#[cfg(all(feature = "fetch", not(target_arch = "wasm32")))]
pub use fetch::Fetcher;
use thiserror::Error;
use tracing::info;

#[derive(Error, Debug)]
pub enum ScrapeError {
    #[error("fetch failed: {0}")]
    Http(String),
    #[error("could not find ld+json for `{0}`")]
    NoLDJSON(String),
    #[error("could not find recipe in ld+json for `{0}`, tried {1} chunks")]
    LDJSONMissingRecipe(String, usize),
    #[error("could not deserialize `{0}`")]
    Deserialize(#[from] serde_json::Error),
    #[error("could not parse `{0}`")]
    Parse(String),
}

// Expose the shared recipe types alongside the scraper that returns them.
pub use recipe::{
    ParsedRecipe, ParsedSection, RecipeSection, RecipeTimes, RecipeYield, ServingsRange,
    YieldAmount, YieldUnitKind, parse_sections,
};

/// A scraped recipe: sections plus the metadata we can source from a page.
///
/// The `description`, `times`, `category`, `notes`, and `equipment` fields mirror
/// `recipe::RecipeMeta`'s names/types so the web and EPUB flows converge on
/// one shape. They are kept inline rather than `#[serde(flatten)] meta: RecipeMeta`
/// on purpose: the web shape diverges from `RecipeMeta` on two fields a flatten
/// can't reconcile — the page uses `name` (not `RecipeMeta`'s required `title`),
/// and `recipe_yield` is the structured `Option<RecipeYield>` here vs `RecipeMeta`'s
/// `Option<String>`. Flattening would emit a redundant `title` key and collide on
/// `recipe_yield`, changing the public JSON contract. The `drift_guard` test below
/// fails loudly if any of the five mirrored fields ever diverge from `RecipeMeta`.
#[derive(Debug, Deserialize, Serialize, Clone, PartialEq, Default)]
pub struct ScrapedRecipe {
    /// Recipe components; most recipes have a single unnamed section.
    pub sections: Vec<RecipeSection>,
    pub name: String,
    pub url: String,
    pub image: Option<String>,
    /// Parsed v2 yield (e.g., `"Makes 12 pancakes"`, `"Serves 4-6"`).
    pub recipe_yield: Option<RecipeYield>,
    /// Minimum servings count as integer (extracted from `recipe_yield.servings`).
    pub servings: Option<u32>,
    /// Headnote / intro blurb (schema.org `description`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Prep/cook/total times (humanized from ISO-8601 or readable durations).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub times: Option<RecipeTimes>,
    /// Dish category (schema.org `recipeCategory`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    /// Cuisine (schema.org `recipeCuisine`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cuisine: Option<String>,
    /// Keywords / tags (schema.org `keywords`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keywords: Vec<String>,
    /// Recipe author (schema.org `author`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// Tips / do-ahead notes (best-effort: a "Notes"/"Tips" instruction section or DOM notes).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    /// Special equipment (best-effort: schema.org HowTo `tool`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub equipment: Vec<String>,
}

impl ScrapedRecipe {
    pub fn parse(&self) -> ParsedRecipe {
        ParsedRecipe {
            sections: parse_sections(&self.sections),
        }
    }

    /// All ingredient lines across every section, in order.
    pub fn ingredients(&self) -> impl Iterator<Item = &str> {
        self.sections
            .iter()
            .flat_map(|s| s.ingredients.iter().map(String::as_str))
    }

    /// All instruction lines across every section, in order.
    pub fn instructions(&self) -> impl Iterator<Item = &str> {
        self.sections
            .iter()
            .flat_map(|s| s.instructions.iter().map(String::as_str))
    }

    /// Normalize scraped text in place: decode HTML entities across every
    /// user-facing field, and collapse the non-breaking spaces / newlines in the
    /// ingredient & instruction lines the line parser consumes.
    pub(crate) fn clean_text(&mut self) {
        self.name = decode_entities(&self.name);
        if let Some(d) = self.description.take() {
            self.description = Some(decode_entities(&d));
        }
        if let Some(c) = self.category.take() {
            self.category = Some(decode_entities(&c));
        }
        if let Some(c) = self.cuisine.take() {
            self.cuisine = Some(decode_entities(&c));
        }
        if let Some(a) = self.author.take() {
            self.author = Some(decode_entities(&a));
        }
        for kw in &mut self.keywords {
            *kw = decode_entities(kw);
        }
        for note in &mut self.notes {
            *note = decode_entities(note);
        }
        for item in &mut self.equipment {
            *item = decode_entities(item);
        }
        for section in &mut self.sections {
            if let Some(name) = section.name.take() {
                section.name = Some(decode_entities(&name));
            }
            for line in &mut section.ingredients {
                *line = clean_line(line);
            }
            for line in &mut section.instructions {
                *line = clean_line(line);
            }
        }
    }
}

/// Whether `raw_url`'s host is `domain` or a subdomain of it. Parses the URL
/// properly (via the `url` crate) so a substring `contains` check can't misroute
/// `?ref=chefsteps.com` or `chefsteps.com.evil.test`.
fn is_host(raw_url: &str, domain: &str) -> bool {
    url::Url::parse(raw_url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
        .is_some_and(|host| host == domain || host.ends_with(&format!(".{domain}")))
}

pub fn scrape(body: &str, url: &str) -> Result<ScrapedRecipe, ScrapeError> {
    info!("scraping {} bytes from {url}", body.len());
    if is_host(url, "chefsteps.com") {
        info!("scraping chefsteps");
        return parse_chefsteps(body).map(|mut r| {
            r.clean_text();
            r
        });
    }
    let dom = Html::parse_document(body);

    // Prefer LD+JSON, enriching flattened ingredient lists with DOM group
    // headings (WPRM / Tasty / Mediavine) when available. Fall back to
    // structured HTML extractors on *any* LD+JSON failure.
    //
    // `scrape_from_ld_blocks` already runs `clean_text()` once before DOM
    // enrichment (so decoded HowToSection names match decoded DOM headings),
    // while DOM extractors receive already-decoded text from `html5ever` (and
    // `scrape_next_data` cleans its own raw `<script>` JSON).
    let from_ld = match extract_ld(&dom, url) {
        Ok(ld_blocks) => scrape_from_ld_blocks(&ld_blocks, url).map(|mut recipe| {
            enrich_sections_from_dom(&dom, &mut recipe);
            recipe
        }),
        Err(e) => Err(e),
    };

    from_ld.or_else(|ld_err| {
        info!("ld+json scrape failed ({ld_err}); falling back to HTML");
        scrape_from_html(&dom, url)
    })
}

/// Decode HTML entities repeatedly until the string stops changing. Scraped
/// JSON-LD can be single- or double-encoded (e.g. `&amp;#39;` -> `&#39;` -> `'`),
/// so a single pass isn't enough. The cap bounds pathological input; clean text
/// stabilizes on the first pass.
fn decode_entities(s: &str) -> String {
    let mut current = s.to_owned();
    for _ in 0..3 {
        let next = decode_html_entities(&current).into_owned();
        if next == current {
            break;
        }
        current = next;
    }
    current
}

/// An ingredient/instruction line: decode entities, then collapse the
/// non-breaking spaces (decoded from `&nbsp;`) and newlines that would otherwise
/// break the line parser.
fn clean_line(s: &str) -> String {
    decode_entities(s).replace(['\u{a0}', '\n'], " ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use recipe::RecipeMeta;

    /// Drift guard for the five `RecipeMeta`-mirrored fields on [`ScrapedRecipe`]
    /// (`description`, `times`, `category`, `notes`, `equipment`).
    #[test]
    fn scraped_recipe_mirrors_recipe_meta_fields() {
        let meta = RecipeMeta {
            title: "ignored".to_string(),
            description: Some("a blurb".to_string()),
            recipe_yield: Some("Makes 1 loaf".to_string()),
            times: Some(RecipeTimes {
                prep: Some("10 min".to_string()),
                cook: Some("20 min".to_string()),
                ..Default::default()
            }),
            equipment: vec!["stand mixer".to_string()],
            notes: vec!["make ahead".to_string()],
            category: Some("Dessert".to_string()),
            page: None,
        };

        let mut meta_json = serde_json::to_value(&meta).unwrap();
        let obj = meta_json.as_object_mut().unwrap();
        obj.remove("title");
        obj.remove("recipe_yield");
        obj.insert("sections".to_string(), serde_json::json!([]));
        obj.insert("name".to_string(), serde_json::json!(""));
        obj.insert("url".to_string(), serde_json::json!(""));

        let scraped: ScrapedRecipe = serde_json::from_value(meta_json).unwrap();

        assert_eq!(scraped.description, meta.description);
        assert_eq!(scraped.times, meta.times);
        assert_eq!(scraped.category, meta.category);
        assert_eq!(scraped.notes, meta.notes);
        assert_eq!(scraped.equipment, meta.equipment);
    }

    #[test]
    fn json_ld_cleans_once_before_dom_enrichment_without_overdecoding_dom() {
        let html = r#"<!DOCTYPE html>
<html>
<head>
<script type="application/ld+json">
{
  "@context": "https://schema.org",
  "@type": "Recipe",
  "name": "Mac &amp;amp;amp;lt;Cheese&amp;amp;amp;gt;",
  "recipeIngredient": ["1 lb elbow pasta", "2 cups cheddar"],
  "recipeInstructions": [
    {
      "@type": "HowToSection",
      "name": "Mac &amp; Cheese",
      "itemListElement": [{ "@type": "HowToStep", "text": "Combine pasta and sauce." }]
    }
  ]
}
</script>
</head>
<body>
  <div class="wprm-recipe-container">
    <div class="wprm-recipe-ingredient-group">
      <h4 class="wprm-recipe-group-name">Mac &amp; Cheese</h4>
      <ul>
        <li class="wprm-recipe-ingredient">1 lb elbow pasta &amp;lt;fresh&amp;gt;</li>
        <li class="wprm-recipe-ingredient">2 cups cheddar</li>
      </ul>
    </div>
  </div>
</body>
</html>"#;

        let recipe = scrape(html, "https://example.com/mac").unwrap();
        // JSON-LD clean_text runs once (capped at 3 passes), not twice (6 passes).
        assert_eq!(recipe.name, "Mac &amp;lt;Cheese&amp;gt;");
        // JSON-LD HowToSection name was decoded before enrich_sections_from_dom,
        // so it matched the decoded WPRM DOM heading.
        assert_eq!(recipe.sections.len(), 1);
        assert_eq!(recipe.sections[0].name.as_deref(), Some("Mac & Cheese"));
        // DOM-enriched ingredient text was already decoded by html5ever and
        // must not be decoded a second time into `<fresh>`.
        assert_eq!(
            recipe.sections[0].ingredients,
            vec!["1 lb elbow pasta &lt;fresh&gt;", "2 cups cheddar"]
        );
    }

    #[test]
    fn html_extractors_do_not_overdecode_dom_entities_and_decode_title() {
        let html = r#"<!DOCTYPE html>
<html>
<head><title>Mac &amp; Cheese &amp;lt;Baked&amp;gt;</title></head>
<body>
  <div class="wprm-recipe-container">
    <div class="wprm-recipe-ingredient-group">
      <ul>
        <li class="wprm-recipe-ingredient">1 cup milk &amp;lt;whole&amp;gt;</li>
      </ul>
    </div>
    <div class="wprm-recipe-instruction-group">
      <ol>
        <li class="wprm-recipe-instruction"><div class="wprm-recipe-instruction-text">Bake &amp;lt;30 min&amp;gt;.</div></li>
      </ol>
    </div>
  </div>
</body>
</html>"#;

        let recipe = scrape(html, "https://example.com/wprm-entities").unwrap();
        assert_eq!(recipe.name, "Mac & Cheese &lt;Baked&gt;");
        assert_eq!(
            recipe.ingredients().collect::<Vec<_>>(),
            vec!["1 cup milk &lt;whole&gt;"]
        );
        assert_eq!(
            recipe.instructions().collect::<Vec<_>>(),
            vec!["Bake &lt;30 min&gt;."]
        );
    }
}
