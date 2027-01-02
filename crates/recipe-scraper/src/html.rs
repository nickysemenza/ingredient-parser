use std::collections::HashSet;

use scraper::{ElementRef, Html, Selector};
use serde_json::{Map, Value};

use crate::ld_json::{
    IdIndex, collapse_ws, extract_yield_from_value, find_schema_recipe_in_tree, index_ids,
    normalize_recipe_object, parse_yield_string, push_keywords_csv, scraped_times,
    split_instruction_string,
};
use crate::{RecipeSection, ScrapeError, ScrapedRecipe};

const MAX_JSON_DEPTH: usize = 64;
const MAX_DOM_DEPTH: usize = 64;

fn element_text(el: ElementRef<'_>) -> String {
    collapse_ws(&el.text().collect::<Vec<_>>().join(""))
}

/// Strip leading decorative checkbox glyphs emitted by WPRM/Tasty/Mediavine.
fn clean_ingredient_text(raw: &str) -> String {
    let collapsed = collapse_ws(raw);
    collapsed
        .trim_start_matches(['▢', '☐', '☑', '✓', '✔', '•', '·', '-', '–', '—'])
        .trim()
        .to_string()
}

/// Strip a leading metadata label like `"Yield:"`, `"Prep Time:"`, `"Author:"`.
fn strip_label_prefix<'a>(text: &'a str, prefixes: &[&str]) -> &'a str {
    let trimmed = text.trim();
    for &prefix in prefixes {
        if let Some(head) = trimmed.get(..prefix.len())
            && head.eq_ignore_ascii_case(prefix)
        {
            return trimmed[prefix.len()..].trim_start_matches(':').trim();
        }
    }
    trimmed
}

fn og_image(dom: &Html) -> Option<String> {
    let sel = Selector::parse(r#"meta[property="og:image"]"#).ok()?;
    dom.select(&sel)
        .next()
        .and_then(|el| el.value().attr("content"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn page_title(dom: &Html) -> String {
    Selector::parse("title")
        .ok()
        .and_then(|sel| dom.select(&sel).next())
        .map_or_default(element_text)
}

fn first_img_src(root: ElementRef<'_>, selector: &str) -> Option<String> {
    let sel = Selector::parse(selector).ok()?;
    let img = root.select(&sel).next()?;
    for attr in ["data-lazy-src", "data-src", "data-pin-media", "src"] {
        if let Some(val) = img.value().attr(attr) {
            let trimmed = val.trim();
            if !trimmed.is_empty() && !trimmed.starts_with("data:") {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

fn first_text(root: ElementRef<'_>, selector: &str) -> Option<String> {
    let sel = Selector::parse(selector).ok()?;
    root.select(&sel).map(element_text).find(|s| !s.is_empty())
}

/// Normalize a section heading so ingredient groups like `"For the Sauce:"` and
/// instruction groups like `"To make the sauce"` match cleanly.
fn normalize_heading_key(name: &str) -> String {
    let mut s = name.trim().trim_end_matches(':').to_ascii_lowercase();
    for prefix in ["to make the ", "for the ", "to make ", "make the ", "for "] {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = rest.trim().to_string();
            break;
        }
    }
    s
}

/// Pair named/unnamed ingredient groups and instruction groups into unified
/// [`RecipeSection`]s, merging groups with matching headings.
fn pair_groups(
    ing_groups: Vec<(Option<String>, Vec<String>)>,
    inst_groups: Vec<(Option<String>, Vec<String>)>,
) -> Vec<RecipeSection> {
    if ing_groups.is_empty() && inst_groups.is_empty() {
        return Vec::new();
    }
    // Common single unnamed section case.
    if ing_groups.len() <= 1
        && inst_groups.len() <= 1
        && ing_groups.first().and_then(|(n, _)| n.as_ref()).is_none()
        && inst_groups.first().and_then(|(n, _)| n.as_ref()).is_none()
    {
        let ingredients = ing_groups.into_iter().next().map_or_default(|(_, v)| v);
        let instructions = inst_groups.into_iter().next().map_or_default(|(_, v)| v);
        return vec![RecipeSection::new(ingredients, instructions)];
    }

    let mut sections: Vec<RecipeSection> = ing_groups
        .into_iter()
        .map(|(name, ingredients)| RecipeSection {
            name,
            ingredients,
            instructions: Vec::new(),
        })
        .collect();

    for (inst_name, steps) in inst_groups {
        if steps.is_empty() {
            continue;
        }
        let matched = if let Some(ref iname) = inst_name {
            let key = normalize_heading_key(iname);
            sections.iter_mut().find(|sec| {
                sec.instructions.is_empty()
                    && sec
                        .name
                        .as_deref()
                        .is_some_and(|sn| normalize_heading_key(sn) == key)
            })
        } else if sections.len() == 1
            && sections[0].name.is_none()
            && sections[0].instructions.is_empty()
        {
            sections.first_mut()
        } else {
            None
        };

        if let Some(sec) = matched {
            sec.instructions = steps;
        } else {
            sections.push(RecipeSection {
                name: inst_name,
                ingredients: Vec::new(),
                instructions: steps,
            });
        }
    }

    sections
}

/// Walk a container that interleaves group headings (`h3`/`h4`/`h5` or
/// `<p><strong>Heading</strong></p>`) with `<ul>`/`<ol>` lists (used by Tasty
/// Recipes and Mediavine Create).
fn extract_heading_list_groups(
    container: ElementRef<'_>,
    clean_item: fn(&str) -> String,
    allow_paragraph_items: bool,
) -> Vec<(Option<String>, Vec<String>)> {
    let mut groups: Vec<(Option<String>, Vec<String>)> = Vec::new();
    let mut current_heading: Option<String> = None;
    let mut current_items: Vec<String> = Vec::new();

    walk_heading_list_groups(
        container,
        clean_item,
        allow_paragraph_items,
        0,
        &mut groups,
        &mut current_heading,
        &mut current_items,
    );

    if !current_items.is_empty() {
        groups.push((current_heading.take(), current_items));
    }
    groups
}

fn walk_heading_list_groups(
    container: ElementRef<'_>,
    clean_item: fn(&str) -> String,
    allow_paragraph_items: bool,
    depth: usize,
    groups: &mut Vec<(Option<String>, Vec<String>)>,
    current_heading: &mut Option<String>,
    current_items: &mut Vec<String>,
) {
    if depth > MAX_DOM_DEPTH {
        return;
    }

    let flush = |groups: &mut Vec<(Option<String>, Vec<String>)>,
                 heading: &mut Option<String>,
                 items: &mut Vec<String>| {
        if !items.is_empty() {
            groups.push((heading.take(), std::mem::take(items)));
        }
    };

    for child in container.children() {
        let Some(el) = ElementRef::wrap(child) else {
            continue;
        };
        let tag = el.value().name();
        match tag {
            "h2" | "h3" | "h4" | "h5" | "h6" => {
                // Skip top-level card section labels like "Ingredients" / "Instructions".
                let text = element_text(el);
                if text.is_empty()
                    || matches!(
                        text.trim_end_matches(':').to_ascii_lowercase().as_str(),
                        "ingredients" | "instructions" | "directions" | "method" | "steps"
                    )
                {
                    continue;
                }
                flush(groups, current_heading, current_items);
                *current_heading = Some(text);
            }
            "ul" | "ol" => {
                for li_child in el.children() {
                    let Some(li) = ElementRef::wrap(li_child) else {
                        continue;
                    };
                    if li.value().name() != "li" {
                        continue;
                    }
                    let text = clean_item(&li.text().collect::<Vec<_>>().join(""));
                    if !text.is_empty() {
                        current_items.push(text);
                    }
                }
            }
            "p" => {
                let text = element_text(el);
                if text.is_empty() {
                    continue;
                }
                // Detect `<p><strong>For the Sauce</strong></p>` style group headers.
                if is_bold_only_heading(el, &text) {
                    flush(groups, current_heading, current_items);
                    *current_heading = Some(text);
                } else if allow_paragraph_items {
                    let item = clean_item(&text);
                    if !item.is_empty() {
                        current_items.push(item);
                    }
                }
            }
            "div" | "section" => {
                // Recurse into wrapper divs/sections up to MAX_DOM_DEPTH,
                // carrying current heading/items so headings before wrappers stay attached.
                walk_heading_list_groups(
                    el,
                    clean_item,
                    allow_paragraph_items,
                    depth + 1,
                    groups,
                    current_heading,
                    current_items,
                );
            }
            _ => {}
        }
    }
}

/// Returns true when a `<p>` element's entire visible text comes from a single
/// `<strong>` or `<b>` child (common WordPress convention for ingredient group
/// subheadings).
fn is_bold_only_heading(p: ElementRef<'_>, full_text: &str) -> bool {
    let Ok(sel) = Selector::parse("strong, b") else {
        return false;
    };
    let bold_text: String = p
        .select(&sel)
        .map(element_text)
        .collect::<Vec<_>>()
        .join(" ");
    let bold_collapsed = collapse_ws(&bold_text);
    !bold_collapsed.is_empty()
        && bold_collapsed == full_text
        && full_text.len() <= 80
        && !full_text.ends_with('.')
}

fn extract_notes_from_container(container: ElementRef<'_>) -> Vec<String> {
    if let Ok(li_sel) = Selector::parse("li") {
        let items: Vec<String> = container
            .select(&li_sel)
            .map(element_text)
            .filter(|s| !s.is_empty())
            .collect();
        if !items.is_empty() {
            return items;
        }
    }
    if let Ok(p_sel) = Selector::parse("p") {
        let items: Vec<String> = container
            .select(&p_sel)
            .map(element_text)
            .filter(|s| !s.is_empty())
            .collect();
        if !items.is_empty() {
            return items;
        }
    }
    container
        .text()
        .collect::<Vec<_>>()
        .join("")
        .lines()
        .map(collapse_ws)
        .filter(|s| !s.is_empty())
        .collect()
}

// ============================================================================
// DOM Section-Heading Enrichment (JSON-LD + WPRM / Tasty / Mediavine DOM)
// ============================================================================

fn extract_wprm_ingredient_groups(root: ElementRef<'_>) -> Vec<(Option<String>, Vec<String>)> {
    let Ok(group_sel) = Selector::parse(".wprm-recipe-ingredient-group") else {
        return Vec::new();
    };
    let Ok(name_sel) = Selector::parse(".wprm-recipe-group-name, h4, h3, h5") else {
        return Vec::new();
    };
    let Ok(ing_sel) = Selector::parse("li.wprm-recipe-ingredient, .wprm-recipe-ingredient") else {
        return Vec::new();
    };

    let mut groups = Vec::new();
    for group in root.select(&group_sel) {
        let heading = group
            .select(&name_sel)
            .map(element_text)
            .find(|s| !s.is_empty());
        let items: Vec<String> = group
            .select(&ing_sel)
            .map(|li| clean_ingredient_text(&li.text().collect::<Vec<_>>().join("")))
            .filter(|s| !s.is_empty())
            .collect();
        if !items.is_empty() {
            groups.push((heading, items));
        }
    }
    groups
}

fn extract_dom_ingredient_groups(dom: &Html) -> Vec<(Option<String>, Vec<String>)> {
    let root = dom.root_element();

    // 1. WP Recipe Maker
    let wprm = extract_wprm_ingredient_groups(root);
    if wprm.iter().any(|(name, _)| name.is_some()) {
        return wprm;
    }

    // 2. Tasty Recipes
    for sel_str in [
        ".tasty-recipes-ingredients-body",
        ".tasty-recipes-ingredients",
    ] {
        if let Ok(sel) = Selector::parse(sel_str)
            && let Some(container) = dom.select(&sel).next()
        {
            let groups = extract_heading_list_groups(container, clean_ingredient_text, false);
            if groups.iter().any(|(name, _)| name.is_some()) {
                return groups;
            }
        }
    }

    // 3. Mediavine Create
    if let Ok(sel) = Selector::parse(".mv-create-ingredients")
        && let Some(container) = dom.select(&sel).next()
    {
        let groups = extract_heading_list_groups(container, clean_ingredient_text, false);
        if groups.iter().any(|(name, _)| name.is_some()) {
            return groups;
        }
    }

    Vec::new()
}

/// If JSON-LD flattened ingredients into a single unnamed list while the HTML
/// DOM carries structured WPRM/Tasty/Mediavine ingredient group headings,
/// recover those named sections onto the scraped recipe.
pub(crate) fn enrich_sections_from_dom(dom: &Html, recipe: &mut ScrapedRecipe) {
    let sections_with_ings = recipe
        .sections
        .iter()
        .filter(|s| !s.ingredients.is_empty())
        .count();
    if sections_with_ings > 1 {
        return;
    }

    let dom_groups = extract_dom_ingredient_groups(dom);
    if !dom_groups.iter().any(|(name, _)| name.is_some()) {
        return;
    }

    let dom_total: usize = dom_groups.iter().map(|(_, items)| items.len()).sum();
    let ld_total: usize = recipe.sections.iter().map(|s| s.ingredients.len()).sum();
    if dom_total == 0 || (ld_total > 0 && dom_total * 2 < ld_total) {
        return;
    }

    // Strip the flat JSON-LD ingredients and retain instruction sections.
    let mut inst_sections: Vec<RecipeSection> = std::mem::take(&mut recipe.sections)
        .into_iter()
        .map(|mut s| {
            s.ingredients.clear();
            s
        })
        .filter(|s| !s.instructions.is_empty())
        .collect();

    let mut unmatched_ing_sections: Vec<RecipeSection> = Vec::new();
    for (group_name, items) in dom_groups {
        let matched = if let Some(ref gname) = group_name {
            let key = normalize_heading_key(gname);
            inst_sections.iter_mut().find(|sec| {
                sec.ingredients.is_empty()
                    && sec
                        .name
                        .as_deref()
                        .is_some_and(|sn| normalize_heading_key(sn) == key)
            })
        } else {
            None
        };

        if let Some(sec) = matched {
            sec.ingredients = items;
        } else {
            unmatched_ing_sections.push(RecipeSection {
                name: group_name,
                ingredients: items,
                instructions: Vec::new(),
            });
        }
    }

    unmatched_ing_sections.extend(inst_sections);
    recipe.sections = unmatched_ing_sections;
}

// ============================================================================
// 1. WP Recipe Maker (WPRM)
// ============================================================================

fn scrape_wprm(dom: &Html, url: &str) -> Option<ScrapedRecipe> {
    let container_sel = Selector::parse(".wprm-recipe-container, .wprm-recipe").ok()?;
    let container = dom.select(&container_sel).next()?;

    let name = first_text(container, ".wprm-recipe-name").unwrap_or_else(|| page_title(dom));

    let mut ing_groups = extract_wprm_ingredient_groups(container);
    if ing_groups.is_empty()
        && let Ok(sel) = Selector::parse("li.wprm-recipe-ingredient, .wprm-recipe-ingredient")
    {
        let items: Vec<String> = container
            .select(&sel)
            .map(|el| clean_ingredient_text(&el.text().collect::<Vec<_>>().join("")))
            .filter(|s| !s.is_empty())
            .collect();
        if !items.is_empty() {
            ing_groups.push((None, items));
        }
    }

    let mut inst_groups: Vec<(Option<String>, Vec<String>)> = Vec::new();
    if let Ok(group_sel) = Selector::parse(".wprm-recipe-instruction-group")
        && let Ok(name_sel) = Selector::parse(".wprm-recipe-group-name, h4, h3, h5")
        && let Ok(step_sel) =
            Selector::parse("li.wprm-recipe-instruction, .wprm-recipe-instruction")
    {
        let text_sel = Selector::parse(".wprm-recipe-instruction-text").ok();
        for group in container.select(&group_sel) {
            let heading = group
                .select(&name_sel)
                .map(element_text)
                .find(|s| !s.is_empty());
            let steps: Vec<String> = group
                .select(&step_sel)
                .map(|li| {
                    text_sel
                        .as_ref()
                        .and_then(|s| li.select(s).next())
                        .map(element_text)
                        .filter(|t| !t.is_empty())
                        .unwrap_or_else(|| element_text(li))
                })
                .filter(|s| !s.is_empty())
                .collect();
            if !steps.is_empty() {
                inst_groups.push((heading, steps));
            }
        }
    }
    if inst_groups.is_empty()
        && let Ok(step_sel) =
            Selector::parse("li.wprm-recipe-instruction, .wprm-recipe-instruction")
    {
        let steps: Vec<String> = container
            .select(&step_sel)
            .map(element_text)
            .filter(|s| !s.is_empty())
            .collect();
        if !steps.is_empty() {
            inst_groups.push((None, steps));
        }
    }

    if ing_groups.is_empty() && inst_groups.is_empty() {
        return None;
    }

    let sections = pair_groups(ing_groups, inst_groups);

    let yield_str = first_text(container, ".wprm-recipe-servings-with-unit").or_else(|| {
        let num = first_text(container, ".wprm-recipe-servings")?;
        match first_text(container, ".wprm-recipe-servings-unit") {
            Some(unit) => Some(format!("{num} {unit}")),
            None => Some(num),
        }
    });
    let (recipe_yield, servings) = yield_str
        .as_deref()
        .map(parse_yield_string)
        .unwrap_or((None, None));

    let prep_raw = first_text(
        container,
        ".wprm-recipe-prep_time-container .wprm-recipe-time, .wprm-recipe-prep-time-container .wprm-recipe-time, .wprm-recipe-prep_time",
    );
    let cook_raw = first_text(
        container,
        ".wprm-recipe-cook_time-container .wprm-recipe-time, .wprm-recipe-cook-time-container .wprm-recipe-time, .wprm-recipe-cook_time",
    );
    let total_raw = first_text(
        container,
        ".wprm-recipe-total_time-container .wprm-recipe-time, .wprm-recipe-total-time-container .wprm-recipe-time, .wprm-recipe-total_time",
    );
    let times = scraped_times(
        prep_raw.as_deref(),
        cook_raw.as_deref(),
        total_raw.as_deref(),
    );

    let notes = Selector::parse(".wprm-recipe-notes")
        .ok()
        .and_then(|sel| container.select(&sel).next())
        .map_or_default(extract_notes_from_container);

    let name_sel = Selector::parse(".wprm-recipe-equipment-name").ok();
    let mut equipment: Vec<String> = Selector::parse(".wprm-recipe-equipment-item")
        .ok()
        .map_or_default(|item_sel| {
            container
                .select(&item_sel)
                .map(|item| {
                    name_sel
                        .as_ref()
                        .and_then(|s| item.select(s).next())
                        .map(element_text)
                        .filter(|t| !t.is_empty())
                        .unwrap_or_else(|| element_text(item))
                })
                .filter(|s| !s.is_empty())
                .collect()
        });
    if equipment.is_empty()
        && let Some(ref sel) = name_sel
    {
        equipment = container
            .select(sel)
            .map(element_text)
            .filter(|s| !s.is_empty())
            .collect();
    }

    let mut keywords = Vec::new();
    if let Some(raw) = first_text(container, ".wprm-recipe-keyword") {
        push_keywords_csv(&mut keywords, &raw);
    }

    Some(ScrapedRecipe {
        sections,
        name,
        url: url.to_string(),
        image: first_img_src(container, ".wprm-recipe-image img").or_else(|| og_image(dom)),
        recipe_yield,
        servings,
        description: first_text(container, ".wprm-recipe-summary"),
        times,
        category: first_text(container, ".wprm-recipe-course"),
        cuisine: first_text(container, ".wprm-recipe-cuisine"),
        keywords,
        author: first_text(container, ".wprm-recipe-author"),
        notes,
        equipment,
    })
}

// ============================================================================
// 2 & 3. Tasty Recipes and Mediavine Create Cards
// ============================================================================

struct CardSelectors {
    container: &'static str,
    title: &'static str,
    title_fallback: Option<&'static str>,
    ingredients: &'static str,
    instructions: &'static str,
    yield_sel: &'static str,
    prep_time: &'static str,
    cook_time: &'static str,
    cook_prefixes: &'static [&'static str],
    total_time: &'static str,
    notes: &'static str,
    equipment: Option<&'static str>,
    image: &'static str,
    description: &'static str,
    category: &'static str,
    cuisine: &'static str,
    author: &'static str,
}

const TASTY_SELECTORS: CardSelectors = CardSelectors {
    container: ".tasty-recipes, .tasty-recipe-card",
    title: ".tasty-recipes-title",
    title_fallback: Some("h2, h3"),
    ingredients: ".tasty-recipes-ingredients-body, .tasty-recipes-ingredients",
    instructions: ".tasty-recipes-instructions-body, .tasty-recipes-instructions",
    yield_sel: ".tasty-recipes-yield",
    prep_time: ".tasty-recipes-prep-time",
    cook_time: ".tasty-recipes-cook-time",
    cook_prefixes: &["cook time", "cook"],
    total_time: ".tasty-recipes-total-time",
    notes: ".tasty-recipes-notes-body, .tasty-recipes-notes",
    equipment: None,
    image: ".tasty-recipes-image img",
    description: ".tasty-recipes-description-body, .tasty-recipes-description",
    category: ".tasty-recipes-category",
    cuisine: ".tasty-recipes-cuisine",
    author: ".tasty-recipes-author-name",
};

const MEDIAVINE_SELECTORS: CardSelectors = CardSelectors {
    container: ".mv-create-card",
    title: ".mv-create-title",
    title_fallback: None,
    ingredients: ".mv-create-ingredients",
    instructions: ".mv-create-instructions",
    yield_sel: ".mv-create-yield",
    prep_time: ".mv-create-time-prep .mv-create-time-format, .mv-create-time-prep",
    cook_time: ".mv-create-time-active .mv-create-time-format, .mv-create-time-active",
    cook_prefixes: &["cook time", "active time", "cook", "active"],
    total_time: ".mv-create-time-total .mv-create-time-format, .mv-create-time-total",
    notes: ".mv-create-notes-content, .mv-create-notes",
    equipment: Some(".mv-create-products-product-name"),
    image: ".mv-create-image img",
    description: ".mv-create-description",
    category: ".mv-create-category",
    cuisine: ".mv-create-cuisine",
    author: ".mv-create-author",
};

fn scrape_card(dom: &Html, url: &str, sel: &CardSelectors) -> Option<ScrapedRecipe> {
    let container_sel = Selector::parse(sel.container).ok()?;
    let container = dom.select(&container_sel).next()?;

    let name = first_text(container, sel.title)
        .or_else(|| sel.title_fallback.and_then(|fb| first_text(container, fb)))
        .unwrap_or_else(|| page_title(dom));

    let ing_groups = Selector::parse(sel.ingredients)
        .ok()
        .and_then(|s| container.select(&s).next())
        .map_or_default(|el| extract_heading_list_groups(el, clean_ingredient_text, false));

    let inst_groups = Selector::parse(sel.instructions)
        .ok()
        .and_then(|s| container.select(&s).next())
        .map_or_default(|el| extract_heading_list_groups(el, collapse_ws, true));

    if ing_groups.is_empty() && inst_groups.is_empty() {
        return None;
    }

    let sections = pair_groups(ing_groups, inst_groups);

    let yield_raw = first_text(container, sel.yield_sel);
    let (recipe_yield, servings) = yield_raw
        .as_deref()
        .map(|s| strip_label_prefix(s, &["yield", "servings", "serves"]))
        .map_or_default(parse_yield_string);

    let prep_raw = first_text(container, sel.prep_time);
    let cook_raw = first_text(container, sel.cook_time);
    let total_raw = first_text(container, sel.total_time);
    let times = scraped_times(
        prep_raw
            .as_deref()
            .map(|s| strip_label_prefix(s, &["prep time", "prep"])),
        cook_raw
            .as_deref()
            .map(|s| strip_label_prefix(s, sel.cook_prefixes)),
        total_raw
            .as_deref()
            .map(|s| strip_label_prefix(s, &["total time", "total"])),
    );

    let notes = Selector::parse(sel.notes)
        .ok()
        .and_then(|s| container.select(&s).next())
        .map_or_default(extract_notes_from_container);

    let equipment = sel
        .equipment
        .and_then(|s| Selector::parse(s).ok())
        .map_or_default(|s| {
            container
                .select(&s)
                .map(element_text)
                .filter(|t| !t.is_empty())
                .collect()
        });

    Some(ScrapedRecipe {
        sections,
        name,
        url: url.to_string(),
        image: first_img_src(container, sel.image).or_else(|| og_image(dom)),
        recipe_yield,
        servings,
        description: first_text(container, sel.description),
        times,
        category: first_text(container, sel.category)
            .map(|s| strip_label_prefix(&s, &["category"]).to_string())
            .filter(|s| !s.is_empty()),
        cuisine: first_text(container, sel.cuisine)
            .map(|s| strip_label_prefix(&s, &["cuisine"]).to_string())
            .filter(|s| !s.is_empty()),
        keywords: Vec::new(),
        author: first_text(container, sel.author)
            .map(|s| strip_label_prefix(&s, &["author"]).to_string())
            .filter(|s| !s.is_empty()),
        notes,
        equipment,
    })
}

// ============================================================================
// 4. Jetpack Recipe (Smitten Kitchen and Jetpack WordPress sites)
// ============================================================================

fn scrape_jetpack(dom: &Html, url: &str) -> Option<ScrapedRecipe> {
    let ingredient_selector = Selector::parse("li.jetpack-recipe-ingredient").ok()?;
    let directions_selector = Selector::parse("div.jetpack-recipe-directions").ok()?;

    let directions_elem = dom.select(&directions_selector).next()?;

    let ingredients: Vec<String> = dom
        .select(&ingredient_selector)
        .map(|i| {
            i.text()
                .collect::<Vec<_>>()
                .join("")
                .replace(['\u{a0}', '\n'], " ")
        })
        .collect();

    let instructions: Vec<String> = directions_elem
        .text()
        .collect::<Vec<_>>()
        .join("")
        .split('\n')
        .map(|line| line.replace('\u{a0}', " "))
        .collect();

    Some(ScrapedRecipe {
        sections: vec![RecipeSection::new(ingredients, instructions)],
        name: page_title(dom),
        url: url.to_string(),
        image: og_image(dom),
        ..Default::default()
    })
}

// ============================================================================
// 5. Schema.org Microdata (`itemtype*="schema.org/Recipe"`)
// ============================================================================

fn belongs_to_scope(el: ElementRef<'_>, scope_root: ElementRef<'_>) -> bool {
    let mut current = el.parent();
    while let Some(node) = current {
        if let Some(ancestor) = ElementRef::wrap(node) {
            if ancestor.id() == scope_root.id() {
                return true;
            }
            if ancestor.value().attr("itemscope").is_some() {
                return false;
            }
        }
        current = node.parent();
    }
    false
}

fn microdata_props<'a>(scope_root: ElementRef<'a>, prop_names: &[&str]) -> Vec<ElementRef<'a>> {
    let Ok(sel) = Selector::parse("[itemprop]") else {
        return Vec::new();
    };
    scope_root
        .select(&sel)
        .filter(|el| {
            let matches_prop = el.value().attr("itemprop").is_some_and(|attr| {
                attr.split_whitespace()
                    .any(|token| prop_names.iter().any(|p| token.eq_ignore_ascii_case(p)))
            });
            matches_prop && belongs_to_scope(*el, scope_root)
        })
        .collect()
}

fn microdata_value(el: ElementRef<'_>) -> String {
    let tag = el.value().name();
    if matches!(tag, "meta" | "data")
        && let Some(content) = el
            .value()
            .attr("content")
            .or_else(|| el.value().attr("value"))
    {
        return collapse_ws(content);
    }
    if tag == "time"
        && let Some(dt) = el.value().attr("datetime")
    {
        let trimmed = dt.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    if let Some(content) = el.value().attr("content") {
        let trimmed = content.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    element_text(el)
}

fn scrape_microdata(dom: &Html, url: &str) -> Option<ScrapedRecipe> {
    let sel = Selector::parse("[itemtype]").ok()?;
    let recipe_root = dom.select(&sel).find(|el| {
        el.value()
            .attr("itemtype")
            .is_some_and(|t| t.to_ascii_lowercase().contains("schema.org/recipe"))
    })?;

    let ingredients: Vec<String> =
        microdata_props(recipe_root, &["recipeIngredient", "ingredients"])
            .into_iter()
            .map(|el| clean_ingredient_text(&microdata_value(el)))
            .filter(|s| !s.is_empty())
            .collect();

    let mut instructions: Vec<String> = Vec::new();
    let raw_inst_elems = microdata_props(recipe_root, &["recipeInstructions"]);
    // Drop container elements that wrap nested `itemprop="recipeInstructions"`
    // children (e.g. `<ol itemprop="recipeInstructions"><li itemprop="recipeInstructions">`)
    // so the concatenated container text isn't emitted before each individual step.
    let mut ancestor_inst_ids = HashSet::new();
    for &el in &raw_inst_elems {
        let mut cur = el.parent();
        while let Some(node) = cur {
            if node.id() == recipe_root.id() {
                break;
            }
            ancestor_inst_ids.insert(node.id());
            cur = node.parent();
        }
    }
    let inst_elems: Vec<ElementRef<'_>> = raw_inst_elems
        .into_iter()
        .filter(|el| !ancestor_inst_ids.contains(&el.id()))
        .collect();

    if inst_elems.len() == 1 {
        let el = inst_elems[0];
        if let Ok(li_sel) = Selector::parse("li") {
            let items: Vec<String> = el
                .select(&li_sel)
                .map(element_text)
                .filter(|s| !s.is_empty())
                .collect();
            if !items.is_empty() {
                instructions = items;
            }
        }
        if instructions.is_empty()
            && let Ok(p_sel) = Selector::parse("p")
        {
            let items: Vec<String> = el
                .select(&p_sel)
                .map(element_text)
                .filter(|s| !s.is_empty())
                .collect();
            if !items.is_empty() {
                instructions = items;
            }
        }
        if instructions.is_empty() {
            let raw = el.text().collect::<Vec<_>>().join("");
            instructions = split_instruction_string(&raw)
                .into_iter()
                .map(|s| s.replace('\u{a0}', " "))
                .collect();
        }
    } else {
        for el in inst_elems {
            let text = microdata_value(el).replace(['\u{a0}', '\n'], " ");
            if !text.is_empty() {
                instructions.push(text);
            }
        }
    }

    if ingredients.is_empty() && instructions.is_empty() {
        return None;
    }

    let name = microdata_props(recipe_root, &["name"])
        .into_iter()
        .map(microdata_value)
        .find(|s| !s.is_empty())
        .unwrap_or_else(|| page_title(dom));

    let description = microdata_props(recipe_root, &["description"])
        .into_iter()
        .map(microdata_value)
        .find(|s| !s.is_empty());

    let image = microdata_props(recipe_root, &["image"])
        .into_iter()
        .find_map(|el| {
            for attr in ["content", "src", "href"] {
                if let Some(v) = el.value().attr(attr) {
                    let trimmed = v.trim();
                    if !trimmed.is_empty() && !trimmed.starts_with("data:") {
                        return Some(trimmed.to_string());
                    }
                }
            }
            first_img_src(el, "img")
        })
        .or_else(|| og_image(dom));

    let yield_raw = microdata_props(recipe_root, &["recipeYield"])
        .into_iter()
        .map(microdata_value)
        .find(|s| !s.is_empty());
    let (recipe_yield, servings) = yield_raw
        .as_deref()
        .map(parse_yield_string)
        .unwrap_or((None, None));

    let prep_raw = microdata_props(recipe_root, &["prepTime"])
        .into_iter()
        .map(microdata_value)
        .find(|s| !s.is_empty());
    let cook_raw = microdata_props(recipe_root, &["cookTime"])
        .into_iter()
        .map(microdata_value)
        .find(|s| !s.is_empty());
    let total_raw = microdata_props(recipe_root, &["totalTime"])
        .into_iter()
        .map(microdata_value)
        .find(|s| !s.is_empty());
    let times = scraped_times(
        prep_raw.as_deref(),
        cook_raw.as_deref(),
        total_raw.as_deref(),
    );

    let category = microdata_props(recipe_root, &["recipeCategory"])
        .into_iter()
        .map(microdata_value)
        .find(|s| !s.is_empty());
    let cuisine = microdata_props(recipe_root, &["recipeCuisine"])
        .into_iter()
        .map(microdata_value)
        .find(|s| !s.is_empty());
    let mut keywords = Vec::new();
    for el in microdata_props(recipe_root, &["keywords"]) {
        push_keywords_csv(&mut keywords, &microdata_value(el));
    }
    let author = microdata_props(recipe_root, &["author"])
        .into_iter()
        .find_map(|el| {
            Selector::parse("[itemprop='name']")
                .ok()
                .and_then(|s| el.select(&s).next())
                .map(element_text)
                .filter(|t| !t.is_empty())
                .or_else(|| {
                    let t = microdata_value(el);
                    (!t.is_empty()).then_some(t)
                })
        });

    Some(ScrapedRecipe {
        sections: vec![RecipeSection::new(ingredients, instructions)],
        name,
        url: url.to_string(),
        image,
        recipe_yield,
        servings,
        description,
        times,
        category,
        cuisine,
        keywords,
        author,
        notes: Vec::new(),
        equipment: Vec::new(),
    })
}

// ============================================================================
// 6. Next.js `__NEXT_DATA__`
// ============================================================================

fn scrape_next_data(dom: &Html, url: &str) -> Option<ScrapedRecipe> {
    let sel = Selector::parse("script#__NEXT_DATA__").ok()?;
    let script = dom.select(&sel).next()?;
    let raw = script.inner_html();
    let root: Value = serde_json::from_str(raw.trim()).ok()?;

    let mut index = IdIndex::new();
    index_ids(&root, &mut index, 0);

    // First check if a schema.org Recipe object is embedded anywhere inside
    // __NEXT_DATA__ (typically under `props.pageProps`).
    if let Some(ld_obj) = find_schema_recipe_in_tree(&root, &index) {
        let mut recipe = normalize_recipe_object(ld_obj, &index, url);
        if recipe.ingredients().next().is_some() || recipe.instructions().next().is_some() {
            recipe.clean_text();
            return Some(recipe);
        }
    }

    // Otherwise recursively search for a custom Next.js recipe-shaped object
    // with title + ingredients + instructions.
    let mut found: Option<ScrapedRecipe> = None;
    search_next_recipe(&root, url, dom, 0, &mut found);
    if let Some(ref mut recipe) = found {
        recipe.clean_text();
    }
    found
}

fn search_next_recipe(
    value: &Value,
    url: &str,
    dom: &Html,
    depth: usize,
    out: &mut Option<ScrapedRecipe>,
) {
    if out.is_some() || depth > MAX_JSON_DEPTH {
        return;
    }
    match value {
        Value::Object(obj) if let Some(recipe) = try_extract_next_recipe_object(obj, url, dom) => {
            *out = Some(recipe);
        }
        Value::Object(obj) => {
            for child in obj.values() {
                search_next_recipe(child, url, dom, depth + 1, out);
                if out.is_some() {
                    return;
                }
            }
        }
        Value::Array(arr) => {
            for item in arr {
                search_next_recipe(item, url, dom, depth + 1, out);
                if out.is_some() {
                    return;
                }
            }
        }
        _ => {}
    }
}

fn try_extract_next_recipe_object(
    obj: &Map<String, Value>,
    url: &str,
    dom: &Html,
) -> Option<ScrapedRecipe> {
    let name = obj
        .get("title")
        .or_else(|| obj.get("name"))
        .or_else(|| obj.get("headline"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();

    let ing_val = obj
        .get("ingredients")
        .or_else(|| obj.get("recipeIngredient"))
        .or_else(|| obj.get("ingredientGroups"))
        .or_else(|| obj.get("ingredient_groups"))
        .or_else(|| obj.get("ingredientSections"))?;

    let inst_val = obj
        .get("instructions")
        .or_else(|| obj.get("steps"))
        .or_else(|| obj.get("directions"))
        .or_else(|| obj.get("recipeInstructions"))
        .or_else(|| obj.get("preparation"))
        .or_else(|| obj.get("preparationSteps"))
        .or_else(|| obj.get("instructionGroups"))?;

    let ing_groups = extract_next_ingredient_groups(ing_val);
    let inst_groups = extract_next_instruction_groups(inst_val);

    if ing_groups.is_empty() || inst_groups.is_empty() {
        return None;
    }

    let sections = pair_groups(ing_groups, inst_groups);

    let description = obj
        .get("description")
        .or_else(|| obj.get("summary"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let image = obj
        .get("image")
        .or_else(|| obj.get("imageUrl"))
        .or_else(|| obj.get("photo"))
        .and_then(extract_next_image)
        .or_else(|| og_image(dom));

    let (recipe_yield, servings) = obj
        .get("recipeYield")
        .or_else(|| obj.get("yield"))
        .or_else(|| obj.get("servingsText"))
        .or_else(|| obj.get("servings"))
        .map_or_default(extract_yield_from_value);

    let prep_raw = obj
        .get("prepTime")
        .or_else(|| obj.get("prep_time"))
        .and_then(Value::as_str);
    let cook_raw = obj
        .get("cookTime")
        .or_else(|| obj.get("cook_time"))
        .and_then(Value::as_str);
    let total_raw = obj
        .get("totalTime")
        .or_else(|| obj.get("total_time"))
        .and_then(Value::as_str);
    let times = scraped_times(prep_raw, cook_raw, total_raw);

    let author = obj.get("author").and_then(|v| match v {
        Value::String(s) => (!s.trim().is_empty()).then(|| s.trim().to_string()),
        Value::Object(o) => o
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string),
        _ => None,
    });

    let category = obj
        .get("category")
        .or_else(|| obj.get("recipeCategory"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let cuisine = obj
        .get("cuisine")
        .or_else(|| obj.get("recipeCuisine"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let notes = obj.get("notes").map_or_default(|v| match v {
        Value::String(s) => split_instruction_string(s),
        Value::Array(arr) => arr
            .iter()
            .filter_map(|item| item.as_str().map(str::trim))
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .collect(),
        _ => Vec::new(),
    });

    Some(ScrapedRecipe {
        sections,
        name,
        url: url.to_string(),
        image,
        recipe_yield,
        servings,
        description,
        times,
        category,
        cuisine,
        keywords: Vec::new(),
        author,
        notes,
        equipment: Vec::new(),
    })
}

fn extract_next_image(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => {
            let t = s.trim();
            (!t.is_empty()).then(|| t.to_string())
        }
        Value::Object(o) => ["url", "src", "contentUrl", "imageUrl"]
            .into_iter()
            .find_map(|k| o.get(k).and_then(extract_next_image)),
        Value::Array(arr) => arr.iter().find_map(extract_next_image),
        _ => None,
    }
}

fn extract_next_ingredient_line(item: &Value) -> Option<String> {
    match item {
        Value::String(s) => {
            let t = s.trim();
            (!t.is_empty()).then(|| t.to_string())
        }
        Value::Object(o) => {
            for key in ["text", "raw", "display", "description", "line"] {
                if let Some(s) = o.get(key).and_then(Value::as_str) {
                    let t = s.trim();
                    if !t.is_empty() {
                        return Some(t.to_string());
                    }
                }
            }
            let qty = o
                .get("quantity")
                .or_else(|| o.get("amount"))
                .and_then(|v| match v {
                    Value::String(s) => (!s.trim().is_empty()).then(|| s.trim().to_string()),
                    Value::Number(n) => Some(n.to_string()),
                    _ => None,
                });
            let unit = o
                .get("unit")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let name = o
                .get("name")
                .or_else(|| o.get("ingredient"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())?;
            let mut parts = Vec::new();
            if let Some(q) = qty {
                parts.push(q);
            }
            if let Some(u) = unit {
                parts.push(u.to_string());
            }
            parts.push(name.to_string());
            Some(parts.join(" "))
        }
        _ => None,
    }
}

fn extract_next_groups(
    arr: &[Value],
    sub_keys: &[&str],
    extract_item: fn(&Value) -> Option<String>,
) -> Vec<(Option<String>, Vec<String>)> {
    let mut groups: Vec<(Option<String>, Vec<String>)> = Vec::new();
    let mut loose: Vec<String> = Vec::new();

    for item in arr {
        if let Value::Object(o) = item
            && let Some(sub_arr) = sub_keys
                .iter()
                .find_map(|k| o.get(*k))
                .and_then(Value::as_array)
        {
            let heading = o
                .get("name")
                .or_else(|| o.get("title"))
                .or_else(|| o.get("heading"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            let lines: Vec<String> = sub_arr.iter().filter_map(extract_item).collect();
            if !lines.is_empty() {
                if !loose.is_empty() {
                    groups.push((None, std::mem::take(&mut loose)));
                }
                groups.push((heading, lines));
            }
            continue;
        }
        if let Some(line) = extract_item(item) {
            loose.push(line);
        }
    }

    if !loose.is_empty() {
        groups.push((None, loose));
    }
    groups
}

fn extract_next_ingredient_groups(val: &Value) -> Vec<(Option<String>, Vec<String>)> {
    let Value::Array(arr) = val else {
        return Vec::new();
    };
    extract_next_groups(arr, &["ingredients", "items"], extract_next_ingredient_line)
}

fn extract_next_step_text(item: &Value) -> Option<String> {
    match item {
        Value::String(s) => {
            let t = s.trim();
            (!t.is_empty()).then(|| t.to_string())
        }
        Value::Object(o) => {
            for key in [
                "text",
                "description",
                "body",
                "instruction",
                "directions",
                "step",
            ] {
                if let Some(s) = o.get(key).and_then(Value::as_str) {
                    let t = s.trim();
                    if !t.is_empty() {
                        return Some(t.to_string());
                    }
                }
            }
            None
        }
        _ => None,
    }
}

fn extract_next_instruction_groups(val: &Value) -> Vec<(Option<String>, Vec<String>)> {
    match val {
        Value::String(s) => {
            let steps = split_instruction_string(s);
            if steps.is_empty() {
                Vec::new()
            } else {
                vec![(None, steps)]
            }
        }
        Value::Array(arr) => extract_next_groups(
            arr,
            &["steps", "instructions", "items"],
            extract_next_step_text,
        ),
        _ => Vec::new(),
    }
}

// ============================================================================
// Entry point
// ============================================================================

/// Try structured HTML recipe extractors in priority order when JSON-LD is
/// absent or unusable:
/// 1. WP Recipe Maker (`.wprm-recipe-container`)
/// 2. Tasty Recipes (`.tasty-recipes`)
/// 3. Mediavine Create (`.mv-create-card`)
/// 4. Jetpack Recipe (`li.jetpack-recipe-ingredient` + `div.jetpack-recipe-directions`)
/// 5. Schema.org Microdata (`[itemtype*="schema.org/Recipe"]`)
/// 6. Next.js `__NEXT_DATA__` (`script#__NEXT_DATA__`)
pub(crate) fn scrape_from_html(dom: &Html, url: &str) -> Result<ScrapedRecipe, ScrapeError> {
    if let Some(r) = scrape_wprm(dom, url) {
        return Ok(r);
    }
    if let Some(r) = scrape_card(dom, url, &TASTY_SELECTORS) {
        return Ok(r);
    }
    if let Some(r) = scrape_card(dom, url, &MEDIAVINE_SELECTORS) {
        return Ok(r);
    }
    if let Some(r) = scrape_jetpack(dom, url) {
        return Ok(r);
    }
    if let Some(r) = scrape_microdata(dom, url) {
        return Ok(r);
    }
    if let Some(r) = scrape_next_data(dom, url) {
        return Ok(r);
    }

    Err(ScrapeError::Parse(
        "no ld+json, and no supported HTML recipe markup (WPRM, Tasty, Mediavine, Jetpack, Microdata, __NEXT_DATA__) found"
            .to_string(),
    ))
}

#[cfg(test)]
mod tests {
    use crate::{ServingsRange, YieldUnitKind, scrape};

    #[test]
    fn scrape_microdata_recipe() {
        let html = r#"<!DOCTYPE html>
<html>
<head><title>Grandma's Soup</title></head>
<body>
  <article itemscope itemtype="https://schema.org/Recipe">
    <h1 itemprop="name">Roasted Tomato Soup</h1>
    <p itemprop="description">Velvety roasted tomatoes with basil.</p>
    <span itemprop="author" itemscope itemtype="https://schema.org/Person">
      <span itemprop="name">Nadia Chef</span>
    </span>
    <img itemprop="image" src="https://example.com/tomato-soup.jpg" alt="Soup" />
    <span itemprop="recipeYield">Serves 4-6</span>
    <time itemprop="prepTime" datetime="PT15M">15 mins</time>
    <time itemprop="cookTime" datetime="PT45M">45 mins</time>
    <time itemprop="totalTime" datetime="PT1H">1 hour</time>
    <meta itemprop="recipeCategory" content="Soup" />
    <meta itemprop="recipeCuisine" content="Italian" />
    <meta itemprop="keywords" content="tomato, soup, roasted" />
    <ul>
      <li itemprop="recipeIngredient">2 lb ripe tomatoes</li>
      <li itemprop="recipeIngredient">1 tbsp olive oil</li>
      <li itemprop="recipeIngredient">4 cloves garlic</li>
    </ul>
    <div itemprop="recipeInstructions">
      <ol>
        <li>Roast tomatoes and garlic at 400F for 35 minutes.</li>
        <li>Blend until smooth and simmer 10 minutes.</li>
      </ol>
    </div>
  </article>
</body>
</html>"#;

        let recipe = scrape(html, "https://example.com/soup").unwrap();
        assert_eq!(recipe.name, "Roasted Tomato Soup");
        assert_eq!(recipe.author.as_deref(), Some("Nadia Chef"));
        assert_eq!(
            recipe.image.as_deref(),
            Some("https://example.com/tomato-soup.jpg")
        );
        assert_eq!(
            recipe.description.as_deref(),
            Some("Velvety roasted tomatoes with basil.")
        );
        assert_eq!(recipe.category.as_deref(), Some("Soup"));
        assert_eq!(recipe.cuisine.as_deref(), Some("Italian"));
        assert_eq!(recipe.keywords, vec!["tomato", "soup", "roasted"]);
        let y = recipe.recipe_yield.as_ref().unwrap();
        assert_eq!(
            y.servings,
            Some(ServingsRange {
                min: 4,
                max: Some(6)
            })
        );
        assert_eq!(recipe.servings, Some(4));
        let times = recipe.times.as_ref().unwrap();
        assert_eq!(times.prep_minutes, Some(15));
        assert_eq!(times.cook_minutes, Some(45));
        assert_eq!(times.total_minutes, Some(60));
        assert_eq!(
            recipe.ingredients().collect::<Vec<_>>(),
            vec!["2 lb ripe tomatoes", "1 tbsp olive oil", "4 cloves garlic"]
        );
        assert_eq!(
            recipe.instructions().collect::<Vec<_>>(),
            vec![
                "Roast tomatoes and garlic at 400F for 35 minutes.",
                "Blend until smooth and simmer 10 minutes."
            ]
        );
    }

    #[test]
    fn scrape_wprm_recipe_with_named_groups() {
        let html = r#"<!DOCTYPE html>
<html>
<body>
  <div class="wprm-recipe-container">
    <h2 class="wprm-recipe-name">Buttermilk Pancakes with Berry Compote</h2>
    <div class="wprm-recipe-summary">Tall, tender pancakes topped with warm berries.</div>
    <div class="wprm-recipe-image"><img data-lazy-src="https://example.com/pancakes.jpg" /></div>
    <span class="wprm-recipe-servings-with-unit">Makes 12 pancakes</span>
    <span class="wprm-recipe-author">Sam Baker</span>
    <span class="wprm-recipe-course">Breakfast</span>
    <span class="wprm-recipe-cuisine">American</span>
    <div class="wprm-recipe-prep-time-container"><span class="wprm-recipe-time">10 mins</span></div>
    <div class="wprm-recipe-cook-time-container"><span class="wprm-recipe-time">20 mins</span></div>
    <div class="wprm-recipe-ingredient-group">
      <h4 class="wprm-recipe-group-name">For the Pancakes</h4>
      <ul>
        <li class="wprm-recipe-ingredient">▢ 2 cups all-purpose flour</li>
        <li class="wprm-recipe-ingredient">▢ 2 cups buttermilk</li>
      </ul>
    </div>
    <div class="wprm-recipe-ingredient-group">
      <h4 class="wprm-recipe-group-name">For the Berry Compote</h4>
      <ul>
        <li class="wprm-recipe-ingredient">▢ 2 cups mixed berries</li>
        <li class="wprm-recipe-ingredient">▢ 3 tbsp maple syrup</li>
      </ul>
    </div>
    <div class="wprm-recipe-instruction-group">
      <h4 class="wprm-recipe-group-name">For the Berry Compote</h4>
      <ol>
        <li class="wprm-recipe-instruction"><div class="wprm-recipe-instruction-text">Simmer berries with maple syrup for 8 minutes.</div></li>
      </ol>
    </div>
    <div class="wprm-recipe-instruction-group">
      <h4 class="wprm-recipe-group-name">For the Pancakes</h4>
      <ol>
        <li class="wprm-recipe-instruction"><div class="wprm-recipe-instruction-text">Whisk batter gently.</div></li>
        <li class="wprm-recipe-instruction"><div class="wprm-recipe-instruction-text">Cook on buttered griddle until bubbles form.</div></li>
      </ol>
    </div>
    <div class="wprm-recipe-notes">
      <ul><li>Leftover pancakes freeze well for up to 2 months.</li></ul>
    </div>
  </div>
</body>
</html>"#;

        let recipe = scrape(html, "https://example.com/wprm-pancakes").unwrap();
        assert_eq!(recipe.name, "Buttermilk Pancakes with Berry Compote");
        assert_eq!(recipe.author.as_deref(), Some("Sam Baker"));
        assert_eq!(recipe.category.as_deref(), Some("Breakfast"));
        assert_eq!(recipe.cuisine.as_deref(), Some("American"));
        assert_eq!(
            recipe.image.as_deref(),
            Some("https://example.com/pancakes.jpg")
        );
        let y = recipe.recipe_yield.as_ref().unwrap();
        assert_eq!(y.equivalents[0].value, 12.0);
        assert_eq!(y.equivalents[0].unit, "pancake");
        assert_eq!(y.equivalents[0].unit_kind, YieldUnitKind::Count);
        assert_eq!(recipe.servings, None);
        assert_eq!(recipe.sections.len(), 2);
        assert_eq!(recipe.sections[0].name.as_deref(), Some("For the Pancakes"));
        assert_eq!(
            recipe.sections[0].ingredients,
            vec!["2 cups all-purpose flour", "2 cups buttermilk"]
        );
        assert_eq!(
            recipe.sections[0].instructions,
            vec![
                "Whisk batter gently.",
                "Cook on buttered griddle until bubbles form."
            ]
        );
        assert_eq!(
            recipe.sections[1].name.as_deref(),
            Some("For the Berry Compote")
        );
        assert_eq!(
            recipe.sections[1].ingredients,
            vec!["2 cups mixed berries", "3 tbsp maple syrup"]
        );
        assert_eq!(
            recipe.sections[1].instructions,
            vec!["Simmer berries with maple syrup for 8 minutes."]
        );
        assert_eq!(
            recipe.notes,
            vec!["Leftover pancakes freeze well for up to 2 months."]
        );
    }

    #[test]
    fn json_ld_enriched_with_wprm_dom_ingredient_headings() {
        // JSON-LD has all ingredients flattened into one list, while the WPRM
        // DOM preserves named ingredient groups and JSON-LD preserves HowToSection headings.
        let html = r#"<!DOCTYPE html>
<html>
<head>
<script type="application/ld+json">
{
  "@context": "https://schema.org",
  "@type": "Recipe",
  "name": "Tacos with Salsa Verde",
  "recipeYield": "Makes 8 tacos",
  "recipeIngredient": ["8 corn tortillas", "1 lb chicken", "1 lb tomatillos", "1 jalapeno"],
  "recipeInstructions": [
    { "@type": "HowToSection", "name": "Salsa Verde", "itemListElement": [{ "@type": "HowToStep", "text": "Char tomatillos and blend." }] },
    { "@type": "HowToSection", "name": "Tacos", "itemListElement": [{ "@type": "HowToStep", "text": "Warm tortillas and fill with chicken." }] }
  ]
}
</script>
</head>
<body>
  <div class="wprm-recipe-container">
    <div class="wprm-recipe-ingredient-group">
      <h4 class="wprm-recipe-group-name">For the Tacos</h4>
      <ul>
        <li class="wprm-recipe-ingredient">8 corn tortillas</li>
        <li class="wprm-recipe-ingredient">1 lb chicken</li>
      </ul>
    </div>
    <div class="wprm-recipe-ingredient-group">
      <h4 class="wprm-recipe-group-name">For the Salsa Verde</h4>
      <ul>
        <li class="wprm-recipe-ingredient">1 lb tomatillos</li>
        <li class="wprm-recipe-ingredient">1 jalapeno</li>
      </ul>
    </div>
  </div>
</body>
</html>"#;

        let recipe = scrape(html, "https://example.com/tacos").unwrap();
        assert_eq!(recipe.name, "Tacos with Salsa Verde");
        assert_eq!(recipe.sections.len(), 2);
        // Matched by normalized heading key ("For the Salsa Verde" <-> "Salsa Verde")!
        assert_eq!(recipe.sections[0].name.as_deref(), Some("Salsa Verde"));
        assert_eq!(
            recipe.sections[0].ingredients,
            vec!["1 lb tomatillos", "1 jalapeno"]
        );
        assert_eq!(
            recipe.sections[0].instructions,
            vec!["Char tomatillos and blend."]
        );
        assert_eq!(recipe.sections[1].name.as_deref(), Some("Tacos"));
        assert_eq!(
            recipe.sections[1].ingredients,
            vec!["8 corn tortillas", "1 lb chicken"]
        );
        assert_eq!(
            recipe.sections[1].instructions,
            vec!["Warm tortillas and fill with chicken."]
        );
    }

    #[test]
    fn scrape_tasty_recipe() {
        let html = r#"<!DOCTYPE html>
<html>
<body>
  <div class="tasty-recipes">
    <h2 class="tasty-recipes-title">Crispy Garlic Broccoli</h2>
    <div class="tasty-recipes-description-body"><p>Charred broccoli florets with lemon.</p></div>
    <div class="tasty-recipes-image"><img src="https://example.com/broccoli.jpg" /></div>
    <span class="tasty-recipes-yield">Yield: 4 servings</span>
    <span class="tasty-recipes-author-name">Author: Lena Cook</span>
    <span class="tasty-recipes-prep-time">Prep Time: 10 minutes</span>
    <span class="tasty-recipes-cook-time">Cook Time: 20 minutes</span>
    <div class="tasty-recipes-ingredients">
      <h3>Ingredients</h3>
      <div class="tasty-recipes-ingredients-body">
        <h4>Broccoli</h4>
        <ul>
          <li>2 heads broccoli, cut into florets</li>
          <li>3 tbsp olive oil</li>
        </ul>
        <h4>Topping</h4>
        <ul>
          <li>1 lemon, zested</li>
          <li>2 tbsp grated parmesan</li>
        </ul>
      </div>
    </div>
    <div class="tasty-recipes-instructions">
      <h3>Instructions</h3>
      <div class="tasty-recipes-instructions-body">
        <ol>
          <li>Toss broccoli with olive oil and roast at 425F for 20 minutes.</li>
          <li>Finish with lemon zest and parmesan.</li>
        </ol>
      </div>
    </div>
    <div class="tasty-recipes-notes">
      <div class="tasty-recipes-notes-body"><p>Use a preheated baking sheet for extra crispiness.</p></div>
    </div>
  </div>
</body>
</html>"#;

        let recipe = scrape(html, "https://example.com/tasty-broccoli").unwrap();
        assert_eq!(recipe.name, "Crispy Garlic Broccoli");
        assert_eq!(recipe.author.as_deref(), Some("Lena Cook"));
        assert_eq!(recipe.servings, Some(4));
        assert_eq!(recipe.times.as_ref().unwrap().prep_minutes, Some(10));
        assert_eq!(recipe.times.as_ref().unwrap().cook_minutes, Some(20));
        assert_eq!(recipe.sections[0].name.as_deref(), Some("Broccoli"));
        assert_eq!(recipe.sections[0].ingredients.len(), 2);
        assert_eq!(recipe.sections[1].name.as_deref(), Some("Topping"));
        assert_eq!(recipe.sections[1].ingredients.len(), 2);
        assert_eq!(recipe.instructions().count(), 2);
        assert_eq!(
            recipe.notes,
            vec!["Use a preheated baking sheet for extra crispiness."]
        );
    }

    #[test]
    fn scrape_mediavine_create_recipe() {
        let html = r#"<!DOCTYPE html>
<html>
<body>
  <section class="mv-create-card">
    <h2 class="mv-create-title">Lemon Herb Salmon</h2>
    <div class="mv-create-description">Quick weeknight baked salmon.</div>
    <div class="mv-create-image"><img src="https://example.com/salmon.jpg" /></div>
    <div class="mv-create-yield">Yield: 4 servings</div>
    <div class="mv-create-time-prep"><span class="mv-create-time-format">5 minutes</span></div>
    <div class="mv-create-time-active"><span class="mv-create-time-format">15 minutes</span></div>
    <div class="mv-create-time-total"><span class="mv-create-time-format">20 minutes</span></div>
    <div class="mv-create-ingredients">
      <h3>Ingredients</h3>
      <h4>Salmon</h4>
      <ul>
        <li>4 salmon fillets</li>
        <li>2 tbsp melted butter</li>
      </ul>
      <h4>Herb Crust</h4>
      <ul>
        <li>2 tbsp chopped dill</li>
        <li>1 tsp lemon zest</li>
      </ul>
    </div>
    <div class="mv-create-instructions">
      <h3>Instructions</h3>
      <ol>
        <li>Brush salmon with butter and top with dill and zest.</li>
        <li>Bake at 400F for 12-15 minutes.</li>
      </ol>
    </div>
    <div class="mv-create-notes">
      <div class="mv-create-notes-content"><p>Check internal temperature reaches 125F.</p></div>
    </div>
  </section>
</body>
</html>"#;

        let recipe = scrape(html, "https://example.com/mv-salmon").unwrap();
        assert_eq!(recipe.name, "Lemon Herb Salmon");
        assert_eq!(recipe.servings, Some(4));
        assert_eq!(recipe.times.as_ref().unwrap().total_minutes, Some(20));
        assert_eq!(recipe.sections[0].name.as_deref(), Some("Salmon"));
        assert_eq!(recipe.sections[1].name.as_deref(), Some("Herb Crust"));
        assert_eq!(recipe.ingredients().count(), 4);
        assert_eq!(recipe.instructions().count(), 2);
        assert_eq!(
            recipe.notes,
            vec!["Check internal temperature reaches 125F."]
        );
    }

    #[test]
    fn scrape_next_data_recipe() {
        let html = r#"<!DOCTYPE html>
<html>
<head><title>Miso Ramen</title></head>
<body>
  <div id="__next"></div>
  <script id="__NEXT_DATA__" type="application/json">
  {
    "props": {
      "pageProps": {
        "recipe": {
          "title": "Spicy Miso Ramen",
          "description": "Rich savory broth with springy noodles.",
          "image": { "url": "https://example.com/ramen.jpg" },
          "yield": "Serves 2",
          "prepTime": "PT15M",
          "cookTime": "PT25M",
          "author": { "name": "Kenji" },
          "ingredientGroups": [
            {
              "name": "Broth",
              "ingredients": [
                { "text": "4 cups chicken stock" },
                { "quantity": 3, "unit": "tbsp", "name": "red miso paste" }
              ]
            },
            {
              "name": "Noodles",
              "ingredients": ["2 packs fresh ramen noodles"]
            }
          ],
          "instructions": [
            { "description": "Simmer stock and whisk in miso off the heat." },
            { "description": "Boil noodles and assemble bowls." }
          ]
        }
      }
    }
  }
  </script>
</body>
</html>"#;

        let recipe = scrape(html, "https://example.com/ramen").unwrap();
        assert_eq!(recipe.name, "Spicy Miso Ramen");
        assert_eq!(recipe.author.as_deref(), Some("Kenji"));
        assert_eq!(
            recipe.image.as_deref(),
            Some("https://example.com/ramen.jpg")
        );
        assert_eq!(recipe.servings, Some(2));
        assert_eq!(recipe.times.as_ref().unwrap().prep_minutes, Some(15));
        assert_eq!(recipe.times.as_ref().unwrap().cook_minutes, Some(25));
        assert_eq!(recipe.sections[0].name.as_deref(), Some("Broth"));
        assert_eq!(
            recipe.sections[0].ingredients,
            vec!["4 cups chicken stock", "3 tbsp red miso paste"]
        );
        assert_eq!(recipe.sections[1].name.as_deref(), Some("Noodles"));
        assert_eq!(
            recipe.sections[1].ingredients,
            vec!["2 packs fresh ramen noodles"]
        );
        assert_eq!(
            recipe.instructions().collect::<Vec<_>>(),
            vec![
                "Simmer stock and whisk in miso off the heat.",
                "Boil noodles and assemble bowls."
            ]
        );
    }

    #[test]
    fn cross_script_ld_json_id_lookup_and_tasty_dom_enrichment() {
        let html = r#"<!DOCTYPE html>
<html>
<head>
<script type="application/ld+json; charset=utf-8">
{
  "@context": "https://schema.org",
  "@type": "ImageObject",
  "@id": "https://example.com/#hero",
  "contentUrl": "https://example.com/hero.jpg"
}
</script>
<script type="application/ld+json">
{
  "@context": "https://schema.org",
  "@type": "Recipe",
  "name": "Herb Vinaigrette Salad",
  "image": { "@id": "https://example.com/#hero" },
  "recipeIngredient": ["4 cups greens", "2 tbsp olive oil", "1 tbsp vinegar"],
  "recipeInstructions": ["Whisk dressing.", "Toss with greens."]
}
</script>
</head>
<body>
  <div class="tasty-recipes">
    <div class="tasty-recipes-ingredients-body">
      <h4>Salad</h4>
      <ul><li>4 cups greens</li></ul>
      <h4>Dressing</h4>
      <ul><li>2 tbsp olive oil</li><li>1 tbsp vinegar</li></ul>
    </div>
  </div>
</body>
</html>"#;

        let recipe = scrape(html, "https://example.com/salad").unwrap();
        assert_eq!(recipe.name, "Herb Vinaigrette Salad");
        assert_eq!(
            recipe.image.as_deref(),
            Some("https://example.com/hero.jpg")
        );
        assert_eq!(recipe.sections[0].name.as_deref(), Some("Salad"));
        assert_eq!(recipe.sections[0].ingredients, vec!["4 cups greens"]);
        assert_eq!(recipe.sections[1].name.as_deref(), Some("Dressing"));
        assert_eq!(
            recipe.sections[1].ingredients,
            vec!["2 tbsp olive oil", "1 tbsp vinegar"]
        );
        assert_eq!(
            recipe.instructions().collect::<Vec<_>>(),
            vec!["Whisk dressing.", "Toss with greens."]
        );
    }

    #[test]
    fn scrape_wprm_equipment_does_not_duplicate_wrapper_and_name() {
        let html = r#"<!DOCTYPE html>
<html>
<body>
  <div class="wprm-recipe-container">
    <h2 class="wprm-recipe-name">Skillet Cornbread</h2>
    <ul><li class="wprm-recipe-ingredient">1 cup cornmeal</li></ul>
    <ol><li class="wprm-recipe-instruction">Bake in skillet.</li></ol>
    <ul class="wprm-recipe-equipment">
      <li class="wprm-recipe-equipment-item">
        <span class="wprm-recipe-equipment-name">Cast iron skillet</span>
      </li>
      <li class="wprm-recipe-equipment-item">Mixing bowl</li>
    </ul>
  </div>
</body>
</html>"#;

        let recipe = scrape(html, "https://example.com/cornbread").unwrap();
        assert_eq!(recipe.equipment, vec!["Cast iron skillet", "Mixing bowl"]);

        // Bare `.wprm-recipe-equipment-name` without `.wprm-recipe-equipment-item` wrapper.
        let bare_html = r#"<!DOCTYPE html>
<html>
<body>
  <div class="wprm-recipe-container">
    <h2 class="wprm-recipe-name">Toast</h2>
    <ul><li class="wprm-recipe-ingredient">2 slices bread</li></ul>
    <div class="wprm-recipe-equipment">
      <span class="wprm-recipe-equipment-name">Toaster</span>
    </div>
  </div>
</body>
</html>"#;
        let bare = scrape(bare_html, "https://example.com/toast").unwrap();
        assert_eq!(bare.equipment, vec!["Toaster"]);
    }

    #[test]
    fn heading_list_groups_attach_across_wrapper_divs_skip_nested_li_and_cap_depth() {
        let html = r#"<!DOCTYPE html>
<html>
<body>
  <div class="tasty-recipes">
    <h2 class="tasty-recipes-title">Wrapped Pasta</h2>
    <div class="tasty-recipes-ingredients-body">
      <h4>For the Sauce</h4>
      <div class="wrapper">
        <ul>
          <li>1 cup marinara
            <ul>
              <li>San Marzano preferred</li>
            </ul>
          </li>
          <li>2 tbsp olive oil</li>
        </ul>
      </div>
      <h4>For the Pasta</h4>
      <ul>
        <li>1 lb spaghetti</li>
      </ul>
    </div>
    <div class="tasty-recipes-instructions-body">
      <ol><li>Cook and toss.</li></ol>
    </div>
  </div>
</body>
</html>"#;

        let recipe = scrape(html, "https://example.com/wrapped-pasta").unwrap();
        assert_eq!(recipe.sections[0].name.as_deref(), Some("For the Sauce"));
        assert_eq!(
            recipe.sections[0].ingredients,
            vec!["1 cup marinara San Marzano preferred", "2 tbsp olive oil"]
        );
        assert_eq!(recipe.sections[1].name.as_deref(), Some("For the Pasta"));
        assert_eq!(recipe.sections[1].ingredients, vec!["1 lb spaghetti"]);

        // Deeply nested divs (> 64 levels) must terminate cleanly without stack overflow.
        let mut deep = String::from(
            r#"<html><body><div class="tasty-recipes"><h2>Deep</h2><div class="tasty-recipes-ingredients-body">"#,
        );
        for _ in 0..80 {
            deep.push_str("<div>");
        }
        deep.push_str("<ul><li>1 cup water</li></ul>");
        for _ in 0..80 {
            deep.push_str("</div>");
        }
        deep.push_str(
            r#"</div><div class="tasty-recipes-instructions-body"><ol><li>Boil.</li></ol></div></div></body></html>"#,
        );
        let deep_recipe = scrape(&deep, "https://example.com/deep").unwrap();
        assert_eq!(deep_recipe.name, "Deep");
        assert_eq!(deep_recipe.ingredients().count(), 0);
        assert_eq!(
            deep_recipe.instructions().collect::<Vec<_>>(),
            vec!["Boil."]
        );
    }

    #[test]
    fn tasty_title_fallback_preserves_precedence() {
        let with_title_class = r#"<html><body>
            <div class="tasty-recipes">
                <h2>Promo Banner</h2>
                <h3 class="tasty-recipes-title">Actual Recipe Title</h3>
                <div class="tasty-recipes-ingredients"><ul><li>1 cup oats</li></ul></div>
            </div>
        </body></html>"#;
        let r1 = scrape(with_title_class, "https://example.com/t1").unwrap();
        assert_eq!(r1.name, "Actual Recipe Title");

        let fallback_only = r#"<html><head><title>Page Title</title></head><body>
            <div class="tasty-recipes">
                <h3>Fallback Heading</h3>
                <div class="tasty-recipes-ingredients"><ul><li>1 cup oats</li></ul></div>
            </div>
        </body></html>"#;
        let r2 = scrape(fallback_only, "https://example.com/t2").unwrap();
        assert_eq!(r2.name, "Fallback Heading");
    }

    #[test]
    fn scrape_microdata_nested_instruction_itemprops_do_not_duplicate() {
        let html = r#"<!DOCTYPE html>
<html>
<body>
  <article itemscope itemtype="https://schema.org/Recipe">
    <h1 itemprop="name">Quick Omelette</h1>
    <ul><li itemprop="recipeIngredient">3 eggs</li></ul>
    <ol itemprop="recipeInstructions">
      <li itemprop="recipeInstructions" itemscope itemtype="https://schema.org/HowToStep">
        <span itemprop="text">Beat the eggs with salt.</span>
      </li>
      <li itemprop="recipeInstructions" itemscope itemtype="https://schema.org/HowToStep">
        <span itemprop="text">Cook in butter until set.</span>
      </li>
    </ol>
  </article>
</body>
</html>"#;

        let recipe = scrape(html, "https://example.com/omelette").unwrap();
        assert_eq!(
            recipe.instructions().collect::<Vec<_>>(),
            vec!["Beat the eggs with salt.", "Cook in butter until set."]
        );
    }

    #[test]
    fn scrape_next_data_schema_org_under_page_props_and_decodes_entities() {
        let html = r##"<!DOCTYPE html>
<html>
<head><title>Page Title</title></head>
<body>
  <script id="__NEXT_DATA__" type="application/json">
  {
    "props": {
      "pageProps": {
        "author": { "@id": "#chef", "name": "Chef &amp; Co" },
        "recipe": {
          "@type": "Recipe",
          "name": "Mac &amp; Cheese",
          "author": { "@id": "#chef" },
          "performTime": "PT25M",
          "keywords": "pasta, comfort, Pasta",
          "tool": ["Dutch oven"],
          "recipeIngredient": ["1 lb pasta &amp; salt"],
          "recipeInstructions": [
            {
              "@type": "HowToSection",
              "name": "Sauce &amp; Bake",
              "itemListElement": [
                { "@type": "HowToStep", "text": "Bake at 350&#176;F." }
              ]
            }
          ]
        }
      }
    }
  }
  </script>
</body>
</html>"##;

        let recipe = scrape(html, "https://example.com/next-schema").unwrap();
        assert_eq!(recipe.name, "Mac & Cheese");
        assert_eq!(recipe.author.as_deref(), Some("Chef & Co"));
        assert_eq!(recipe.times.as_ref().unwrap().cook_minutes, Some(25));
        assert_eq!(recipe.keywords, vec!["pasta", "comfort"]);
        assert_eq!(recipe.equipment, vec!["Dutch oven"]);
        assert_eq!(recipe.sections.len(), 1);
        assert_eq!(recipe.sections[0].name.as_deref(), Some("Sauce & Bake"));
        assert_eq!(recipe.sections[0].ingredients, vec!["1 lb pasta & salt"]);
        assert_eq!(recipe.sections[0].instructions, vec!["Bake at 350°F."]);
    }
}
