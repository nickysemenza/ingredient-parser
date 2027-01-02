use std::collections::{HashMap, HashSet};

use recipe::{YieldAmount, YieldUnitKind};
use scraper::{Html, Selector};
use serde_json::{Map, Value};
use tracing::{error, info};

use crate::{RecipeSection, RecipeTimes, RecipeYield, ScrapeError, ScrapedRecipe};

/// Maximum recursion depth when walking untrusted JSON-LD trees.
const MAX_DEPTH: usize = 64;

/// Map from `@id` URI/fragment to its JSON-LD node across all blocks on a page.
pub(crate) type IdIndex<'a> = HashMap<&'a str, &'a Value>;

/// Heading names that mark a trailing "notes"/"tips" section rather than steps.
pub(crate) fn is_notes_heading(name: &str) -> bool {
    matches!(
        name.trim()
            .trim_end_matches(':')
            .to_ascii_lowercase()
            .as_str(),
        "note"
            | "notes"
            | "tip"
            | "tips"
            | "recipe note"
            | "recipe notes"
            | "chef's note"
            | "chef's notes"
    )
}

/// Parse an ISO-8601 duration (e.g. `PT1H30M`, `PT35M`, `P0DT1H30M`) into whole
/// minutes. Returns `None` for anything that isn't a `P…` duration with at least
/// one component, and for a duration that comes to zero minutes (`PT0M`,
/// `PT45S`) — a recipe time of nothing is no time at all. A date part may carry
/// a day count (folded into minutes — WP Recipe Maker emits `P0DT0H30M`); only
/// hours/minutes are surfaced (seconds are dropped — recipe times never need
/// them). Anything so large it overflows the minute count is adversarial rather
/// than a recipe time, and is rejected instead of wrapping or panicking.
pub(crate) fn parse_iso8601_duration(input: &str) -> Option<u32> {
    let trimmed = input.trim();
    let rest = trimmed
        .strip_prefix('P')
        .or_else(|| trimmed.strip_prefix('p'))?;
    let (date_part, time_part) = match rest.split_once(['T', 't']) {
        Some((d, t)) => (d, t),
        None => (rest, ""),
    };
    let mut minutes: u64 = 0;
    let mut num = String::new();
    let mut saw_component = false;
    // Date part: only a day count is meaningful for recipe times; anything
    // else (years/months/weeks) isn't a recipe duration.
    if !date_part.is_empty() {
        let days_str = date_part
            .strip_suffix('D')
            .or_else(|| date_part.strip_suffix('d'))?;
        let days: u64 = days_str.parse().ok()?;
        minutes = minutes.checked_add(days.checked_mul(24 * 60)?)?;
        saw_component = true;
    }
    for c in time_part.chars() {
        match c {
            '0'..='9' => num.push(c),
            'H' | 'h' => {
                minutes = minutes.checked_add(num.parse::<u64>().ok()?.checked_mul(60)?)?;
                num.clear();
                saw_component = true;
            }
            'M' | 'm' => {
                minutes = minutes.checked_add(num.parse::<u64>().ok()?)?;
                num.clear();
                saw_component = true;
            }
            'S' | 's' => {
                // Seconds: consume digits (must be valid integer) and ignore value.
                let _: u64 = num.parse().ok()?;
                num.clear();
                saw_component = true;
            }
            _ => return None,
        }
    }
    // Trailing digits with no unit, or no component at all -> not a duration.
    if !num.is_empty() || !saw_component {
        return None;
    }
    let minutes = u32::try_from(minutes).ok()?;
    (minutes > 0).then_some(minutes)
}

/// Parse either an ISO-8601 duration (`PT1H30M`) or a human-readable duration
/// (`"1 hr 30 mins"`, `"45 minutes"`, `"2 hours"`, `"15m"`) into whole minutes.
pub(crate) fn parse_duration_minutes(input: &str) -> Option<u32> {
    if let Some(m) = parse_iso8601_duration(input) {
        return Some(m);
    }

    let cleaned = input.trim().to_ascii_lowercase();
    if cleaned.is_empty() {
        return None;
    }

    // Tokenize into alternating numeric/alpha spans so "1h 30m", "15 mins",
    // "2 hours 10 minutes", and "1 day 2 hrs" all parse cleanly.
    let mut tokens: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut current_is_digit: Option<bool> = None;

    for ch in cleaned.chars() {
        if ch.is_ascii_digit() {
            if current_is_digit == Some(false) && !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
            current.push(ch);
            current_is_digit = Some(true);
        } else if ch.is_ascii_alphabetic() {
            if current_is_digit == Some(true) && !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
            current.push(ch);
            current_is_digit = Some(false);
        } else if !current.is_empty() {
            tokens.push(std::mem::take(&mut current));
            current_is_digit = None;
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }

    let mut total_minutes: u64 = 0;
    let mut matched = false;
    let mut i = 0;
    while i + 1 < tokens.len() {
        if let Ok(val) = tokens[i].parse::<u64>() {
            let unit = tokens[i + 1].as_str();
            let factor = match unit {
                "d" | "day" | "days" => Some(24 * 60),
                "h" | "hr" | "hrs" | "hour" | "hours" => Some(60),
                "m" | "min" | "mins" | "minute" | "minutes" => Some(1),
                _ => None,
            };
            if let Some(f) = factor {
                total_minutes = total_minutes.checked_add(val.checked_mul(f)?)?;
                matched = true;
                i += 2;
                continue;
            }
        }
        i += 1;
    }

    if !matched {
        return None;
    }
    let minutes = u32::try_from(total_minutes).ok()?;
    (minutes > 0).then_some(minutes)
}

/// Render whole minutes as prose ("1 hour 30 minutes", "35 minutes"). Only ever
/// called with a non-zero count, so it always produces at least one part.
pub(crate) fn humanize_minutes(total: u32) -> String {
    let (hours, minutes) = (total / 60, total % 60);
    let mut parts = Vec::new();
    if hours > 0 {
        parts.push(format!("{hours} hour{}", if hours == 1 { "" } else { "s" }));
    }
    if minutes > 0 {
        parts.push(format!(
            "{minutes} minute{}",
            if minutes == 1 { "" } else { "s" }
        ));
    }
    parts.join(" ")
}

/// Both forms of one duration string: the display prose and the sortable minute count.
fn scraped_time_str(raw: Option<&str>) -> (Option<String>, Option<u32>) {
    let minutes = raw.and_then(parse_duration_minutes);
    (minutes.map(humanize_minutes), minutes)
}

/// Build an optional [`RecipeTimes`] from raw prep, cook, and total time strings.
pub(crate) fn scraped_times(
    prep_raw: Option<&str>,
    cook_raw: Option<&str>,
    total_raw: Option<&str>,
) -> Option<RecipeTimes> {
    let (prep, prep_minutes) = scraped_time_str(prep_raw);
    let (cook, cook_minutes) = scraped_time_str(cook_raw);
    let (total, total_minutes) = scraped_time_str(total_raw);
    let times = RecipeTimes {
        prep,
        cook,
        total,
        prep_minutes,
        cook_minutes,
        total_minutes,
        ..Default::default()
    };
    (!times.is_empty()).then_some(times)
}

/// Parse a yield string into a structured v2 [`RecipeYield`] (via
/// `recipe::parse_yield`) plus the minimum integer servings count when
/// the yield represents servings.
pub fn parse_yield_string(input: &str) -> (Option<RecipeYield>, Option<u32>) {
    match recipe::parse_yield(input) {
        Some(parsed) => {
            let servings = parsed.servings.map(|s| s.min);
            (Some(parsed), servings)
        }
        None => (None, None),
    }
}

/// Extract a v2 [`RecipeYield`] from any JSON-LD `recipeYield` shape:
/// string, number, array of strings/numbers, or `QuantitativeValue` object.
pub(crate) fn extract_yield_from_value(value: &Value) -> (Option<RecipeYield>, Option<u32>) {
    match value {
        Value::String(s) => parse_yield_string(s),
        Value::Number(n) => {
            let Some(f) = n.as_f64() else {
                return (None, None);
            };
            if !f.is_finite() || f <= 0.0 {
                return (None, None);
            }
            let raw = n.to_string();
            if f < 100_000.0 {
                parse_yield_string(&raw)
            } else {
                // Adversarial/huge finite magnitude: preserve raw value, reject servings.
                (
                    Some(RecipeYield {
                        raw,
                        equivalents: vec![YieldAmount {
                            value: f,
                            upper_value: None,
                            unit: "serving".to_string(),
                            unit_kind: YieldUnitKind::Serving,
                        }],
                        servings: None,
                    }),
                    None,
                )
            }
        }
        Value::Array(arr) => {
            // WordPress plugins frequently emit `["12", "12 pancakes"]` where the
            // bare number comes first. Prefer an entry with alphabetic characters
            // so count nouns like "pancakes" are preserved instead of erased to
            // generic servings.
            for item in arr {
                if let Value::String(s) = item
                    && s.chars().any(char::is_alphabetic)
                {
                    let parsed = parse_yield_string(s);
                    if parsed.0.is_some() {
                        return parsed;
                    }
                }
            }
            for item in arr {
                let parsed = extract_yield_from_value(item);
                if parsed.0.is_some() {
                    return parsed;
                }
            }
            (None, None)
        }
        Value::Object(obj) => extract_yield_from_quantitative_object(obj),
        _ => (None, None),
    }
}

/// Best-effort extraction for a schema.org `QuantitativeValue` object such as
/// `{ "@type": "QuantitativeValue", "value": 12, "unitText": "pancakes" }` or
/// `{ "minValue": 4, "maxValue": 6, "unitText": "servings" }`.
fn extract_yield_from_quantitative_object(
    obj: &Map<String, Value>,
) -> (Option<RecipeYield>, Option<u32>) {
    let unit_text = obj
        .get("unitText")
        .or_else(|| obj.get("unitCode"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let min_val = obj.get("minValue").and_then(value_as_number_string);
    let max_val = obj.get("maxValue").and_then(value_as_number_string);
    let single_val = obj.get("value").and_then(value_as_number_string);

    let qty = match (min_val, max_val, single_val) {
        (Some(lo), Some(hi), _) => Some(format!("{lo}-{hi}")),
        (Some(lo), None, _) => Some(lo),
        (_, _, Some(v)) => Some(v),
        _ => None,
    };

    let Some(qty) = qty else {
        return (None, None);
    };

    let combined = match unit_text {
        Some(unit) => format!("{qty} {unit}"),
        None => qty,
    };

    // Guard against huge numeric strings producing bogus servings
    if let Ok(f) = combined.parse::<f64>()
        && (!f.is_finite() || f <= 0.0 || f >= 100_000.0)
    {
        return (None, None);
    }

    parse_yield_string(&combined)
}

fn value_as_number_string(v: &Value) -> Option<String> {
    match v {
        Value::Number(n) => Some(n.to_string()),
        Value::String(s) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        _ => None,
    }
}

/// Extract equipment names from schema.org HowTo `tool`, which may be a bare
/// string, an array of strings, or `{ "name": ... }` / `@id` objects. The
/// generic placeholder "n/a" some sites emit is dropped.
fn extract_tool_names<'a>(
    value: &'a Value,
    index: &IdIndex<'a>,
    visited: &mut HashSet<&'a str>,
    depth: usize,
) -> Vec<String> {
    if depth > MAX_DEPTH {
        return Vec::new();
    }
    match value {
        Value::String(s) => {
            let name = s.trim();
            if !name.is_empty() && !name.eq_ignore_ascii_case("n/a") {
                vec![name.to_string()]
            } else {
                Vec::new()
            }
        }
        Value::Object(obj) => {
            if let Some(name) = obj.get("name").and_then(extract_first_string) {
                let trimmed = name.trim();
                if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("n/a") {
                    return vec![trimmed.to_string()];
                }
            }
            if let Some(id) = obj.get("@id").and_then(Value::as_str)
                && visited.insert(id)
                && let Some(target) = index.get(id)
            {
                return extract_tool_names(target, index, visited, depth + 1);
            }
            Vec::new()
        }
        Value::Array(items) => items
            .iter()
            .flat_map(|item| extract_tool_names(item, index, visited, depth + 1))
            .collect(),
        _ => Vec::new(),
    }
}

/// Check whether a string represents schema.org type `expected`
/// (case-insensitive, supporting prefixed or full URL forms like
/// `schema:Recipe` or `https://schema.org/Recipe`).
fn type_str_matches(s: &str, expected: &str) -> bool {
    let t = s.trim();
    t.eq_ignore_ascii_case(expected)
        || t.rsplit_once('/')
            .is_some_and(|(_, tail)| tail.eq_ignore_ascii_case(expected))
        || t.rsplit_once(':')
            .is_some_and(|(_, tail)| tail.eq_ignore_ascii_case(expected))
}

/// Check whether an `@type` value contains `"Recipe"`.
/// Returns `Some(true)` if matched, `Some(false)` if `@type` is present but not
/// a Recipe, and `None` if `@type` is absent or non-string.
fn type_matches_recipe(value: &Value) -> Option<bool> {
    match value {
        Value::String(s) => Some(type_str_matches(s, "recipe")),
        Value::Array(arr) => {
            let mut saw_string = false;
            for item in arr {
                if let Value::String(s) = item {
                    saw_string = true;
                    if type_str_matches(s, "recipe") {
                        return Some(true);
                    }
                }
            }
            saw_string.then_some(false)
        }
        _ => None,
    }
}

fn type_matches_name(value: &Value, expected: &str) -> bool {
    match value {
        Value::String(s) => type_str_matches(s, expected),
        Value::Array(arr) => arr
            .iter()
            .any(|v| v.as_str().is_some_and(|s| type_str_matches(s, expected))),
        _ => false,
    }
}

/// Build an `@id` -> `&Value` lookup table across a JSON-LD tree.
pub(crate) fn index_ids<'a>(value: &'a Value, out: &mut IdIndex<'a>, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    match value {
        Value::Object(obj) => {
            // Only index objects that have substantive fields beyond `@id` itself,
            // so a pure reference `{ "@id": "#img" }` doesn't overwrite the real
            // `ImageObject` node.
            if let Some(id) = obj.get("@id").and_then(Value::as_str)
                && obj.len() > 1
            {
                out.entry(id).or_insert(value);
            }
            for child in obj.values() {
                index_ids(child, out, depth + 1);
            }
        }
        Value::Array(arr) => {
            for item in arr {
                index_ids(item, out, depth + 1);
            }
        }
        _ => {}
    }
}

fn is_pure_id_ref(obj: &Map<String, Value>) -> Option<&str> {
    if obj.len() == 1 {
        obj.get("@id").and_then(Value::as_str)
    } else {
        None
    }
}

fn has_recipe_body(obj: &Map<String, Value>) -> bool {
    let has_ing = obj
        .get("recipeIngredient")
        .or_else(|| obj.get("ingredients"))
        .is_some_and(|v| match v {
            Value::Array(a) => !a.is_empty(),
            Value::String(s) => !s.trim().is_empty(),
            _ => false,
        });
    let has_inst = obj.get("recipeInstructions").is_some_and(|v| match v {
        Value::Array(a) => !a.is_empty(),
        Value::String(s) => !s.trim().is_empty(),
        Value::Object(_) => true,
        _ => false,
    });
    has_ing || has_inst
}

fn collect_recipe_candidates<'a>(
    value: &'a Value,
    index: &IdIndex<'a>,
    depth: usize,
    visited_ids: &mut HashSet<&'a str>,
    typed: &mut Vec<&'a Map<String, Value>>,
    untyped: &mut Vec<&'a Map<String, Value>>,
) {
    if depth > MAX_DEPTH {
        return;
    }
    match value {
        Value::Array(arr) => {
            for item in arr {
                collect_recipe_candidates(item, index, depth + 1, visited_ids, typed, untyped);
            }
        }
        Value::Object(obj) if let Some(id) = is_pure_id_ref(obj) => {
            if visited_ids.insert(id)
                && let Some(target) = index.get(id)
            {
                collect_recipe_candidates(target, index, depth + 1, visited_ids, typed, untyped);
            }
        }
        Value::Object(obj) => {
            match obj
                .get("@type")
                .or_else(|| obj.get("type"))
                .and_then(type_matches_recipe)
            {
                Some(true) => {
                    typed.push(obj);
                    return;
                }
                None => {
                    let has_name = obj.get("name").is_some() || obj.get("headline").is_some();
                    let has_recipe_keys = obj.contains_key("recipeIngredient")
                        || obj.contains_key("recipeInstructions")
                        || obj.contains_key("ingredients");
                    if has_name && has_recipe_keys {
                        untyped.push(obj);
                    }
                }
                Some(false) => {}
            }

            // Walk standard schema.org graph/container keys.
            const CONTAINER_KEYS: &[&str] = &[
                "@graph",
                "mainEntity",
                "mainEntityOfPage",
                "itemListElement",
                "item",
                "hasPart",
                "about",
                "subjectOf",
                "mentions",
            ];
            for &key in CONTAINER_KEYS {
                if let Some(child) = obj.get(key) {
                    collect_recipe_candidates(child, index, depth + 1, visited_ids, typed, untyped);
                }
            }
        }
        _ => {}
    }
}

fn pick_best_recipe_candidate<'a>(
    typed: &[&'a Map<String, Value>],
    untyped: &[&'a Map<String, Value>],
) -> Option<&'a Map<String, Value>> {
    if !typed.is_empty() {
        return typed
            .iter()
            .copied()
            .find(|obj| has_recipe_body(obj))
            .or_else(|| typed.first().copied());
    }
    untyped
        .iter()
        .copied()
        .find(|obj| has_recipe_body(obj))
        .or_else(|| untyped.first().copied())
}

fn find_recipe_in_values<'a>(
    values: &'a [Value],
    index: &IdIndex<'a>,
) -> Option<&'a Map<String, Value>> {
    let mut typed = Vec::new();
    let mut untyped = Vec::new();
    let mut visited = HashSet::new();
    for val in values {
        collect_recipe_candidates(val, index, 0, &mut visited, &mut typed, &mut untyped);
    }
    pick_best_recipe_candidate(&typed, &untyped)
}

fn collect_schema_recipes_in_tree<'a>(
    value: &'a Value,
    index: &IdIndex<'a>,
    depth: usize,
    visited_ids: &mut HashSet<&'a str>,
    typed: &mut Vec<&'a Map<String, Value>>,
    untyped: &mut Vec<&'a Map<String, Value>>,
) {
    if depth > MAX_DEPTH {
        return;
    }
    match value {
        Value::Array(arr) => {
            for item in arr {
                collect_schema_recipes_in_tree(item, index, depth + 1, visited_ids, typed, untyped);
            }
        }
        Value::Object(obj) if let Some(id) = is_pure_id_ref(obj) => {
            if visited_ids.insert(id)
                && let Some(target) = index.get(id)
            {
                collect_schema_recipes_in_tree(
                    target,
                    index,
                    depth + 1,
                    visited_ids,
                    typed,
                    untyped,
                );
            }
        }
        Value::Object(obj) => {
            match obj
                .get("@type")
                .or_else(|| obj.get("type"))
                .and_then(type_matches_recipe)
            {
                Some(true) => {
                    typed.push(obj);
                    return;
                }
                None => {
                    let has_name = obj.get("name").is_some() || obj.get("headline").is_some();
                    let has_schema_keys = obj.contains_key("recipeIngredient")
                        || obj.contains_key("recipeInstructions");
                    if has_name && has_schema_keys {
                        untyped.push(obj);
                    }
                }
                Some(false) => {}
            }

            for child in obj.values() {
                collect_schema_recipes_in_tree(
                    child,
                    index,
                    depth + 1,
                    visited_ids,
                    typed,
                    untyped,
                );
            }
        }
        _ => {}
    }
}

/// Search an arbitrary JSON tree (such as Next.js `__NEXT_DATA__` with
/// `props.pageProps`) for an embedded schema.org Recipe object.
pub(crate) fn find_schema_recipe_in_tree<'a>(
    root: &'a Value,
    index: &IdIndex<'a>,
) -> Option<&'a Map<String, Value>> {
    let mut typed = Vec::new();
    let mut untyped = Vec::new();
    let mut visited = HashSet::new();
    collect_schema_recipes_in_tree(root, index, 0, &mut visited, &mut typed, &mut untyped);
    pick_best_recipe_candidate(&typed, &untyped)
}

fn extract_first_string(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        Value::Array(arr) => arr.iter().find_map(extract_first_string),
        Value::Object(obj) => obj
            .get("@value")
            .or_else(|| obj.get("name"))
            .or_else(|| obj.get("text"))
            .and_then(extract_first_string),
        _ => None,
    }
}

fn extract_image(
    value: &Value,
    index: &IdIndex<'_>,
    visited: &mut HashSet<String>,
    depth: usize,
) -> Option<String> {
    if depth > MAX_DEPTH {
        return None;
    }
    match value {
        Value::String(s) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        Value::Array(arr) => arr
            .iter()
            .find_map(|item| extract_image(item, index, visited, depth + 1)),
        Value::Object(obj) => {
            for key in ["url", "contentUrl", "thumbnailUrl"] {
                if let Some(v) = obj.get(key)
                    && let Some(found) = extract_image(v, index, visited, depth + 1)
                {
                    return Some(found);
                }
            }
            if let Some(id) = obj.get("@id").and_then(Value::as_str)
                && visited.insert(id.to_string())
                && let Some(target) = index.get(id)
            {
                return extract_image(target, index, visited, depth + 1);
            }
            None
        }
        _ => None,
    }
}

fn extract_author(
    value: &Value,
    index: &IdIndex<'_>,
    visited: &mut HashSet<String>,
    depth: usize,
) -> Option<String> {
    if depth > MAX_DEPTH {
        return None;
    }
    match value {
        Value::String(s) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        Value::Object(obj) if let Some(name) = obj.get("name").and_then(extract_first_string) => {
            Some(name)
        }
        Value::Object(obj) => {
            if let Some(id) = obj.get("@id").and_then(Value::as_str)
                && visited.insert(id.to_string())
                && let Some(target) = index.get(id)
            {
                return extract_author(target, index, visited, depth + 1);
            }
            None
        }
        Value::Array(arr) => {
            let mut names: Vec<String> = Vec::new();
            for item in arr {
                if let Some(name) = extract_author(item, index, visited, depth + 1)
                    && !names.iter().any(|n| n.eq_ignore_ascii_case(&name))
                {
                    names.push(name);
                }
            }
            (!names.is_empty()).then(|| names.join(", "))
        }
        _ => None,
    }
}

pub(crate) fn push_keywords_csv(out: &mut Vec<String>, raw: &str) {
    for part in raw.split(',') {
        let trimmed = part.trim();
        if !trimmed.is_empty() && !out.iter().any(|k| k.eq_ignore_ascii_case(trimmed)) {
            out.push(trimmed.to_string());
        }
    }
}

fn extract_keywords(value: &Value) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    match value {
        Value::String(s) => push_keywords_csv(&mut out, s),
        Value::Array(arr) => {
            for item in arr {
                if let Some(s) = extract_first_string(item) {
                    push_keywords_csv(&mut out, &s);
                }
            }
        }
        _ => {}
    }
    out
}

fn extract_ingredients(value: &Value, depth: usize) -> Vec<String> {
    if depth > MAX_DEPTH {
        return Vec::new();
    }
    match value {
        Value::Array(arr) => {
            let mut out = Vec::new();
            for item in arr {
                match item {
                    Value::String(s) => {
                        let trimmed = s.trim();
                        if !trimmed.is_empty() {
                            out.push(trimmed.to_string());
                        }
                    }
                    Value::Array(_) => out.extend(extract_ingredients(item, depth + 1)),
                    Value::Object(obj)
                        if let Some(text) = obj
                            .get("text")
                            .or_else(|| obj.get("name"))
                            .and_then(extract_first_string) =>
                    {
                        out.push(text);
                    }
                    _ => {}
                }
            }
            out
        }
        Value::String(s) => s
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(ToString::to_string)
            .collect(),
        _ => Vec::new(),
    }
}

#[derive(Debug, Clone, PartialEq)]
struct InstructionGroup {
    name: Option<String>,
    steps: Vec<String>,
}

/// Detect whether a string looks like an HTML fragment containing block/inline
/// tags rather than plain prose with `<` comparisons (e.g. `"< 10 minutes"`).
fn looks_like_html(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    [
        "<p>", "<p ", "</p>", "<li>", "<li ", "</li>", "<br>", "<br/>", "<br />", "<div>", "<div ",
        "</div>", "<ol>", "<ol ", "<ul>", "<ul ", "<strong>", "<em>", "<a ",
    ]
    .iter()
    .any(|tag| lower.contains(tag))
}

/// Split a string-form `recipeInstructions` (HTML paragraphs/lists OR plain-text
/// lines/paragraphs) into individual non-empty step strings.
pub(crate) fn split_instruction_string(raw: &str) -> Vec<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    if looks_like_html(trimmed) {
        let lower = trimmed.to_ascii_lowercase();
        let fragment = Html::parse_fragment(trimmed);

        if lower.contains("<li")
            && let Ok(sel) = Selector::parse("li")
        {
            let items: Vec<String> = fragment
                .select(&sel)
                .map(|el| collapse_ws(&el.text().collect::<Vec<_>>().join("")))
                .filter(|s| !s.is_empty())
                .collect();
            if !items.is_empty() {
                return items;
            }
        }

        if lower.contains("<p")
            && let Ok(sel) = Selector::parse("p")
        {
            let items: Vec<String> = fragment
                .select(&sel)
                .map(|el| el.text().collect::<Vec<_>>().join(""))
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            if !items.is_empty() {
                return items;
            }
        }

        // Convert <br> variants to newlines, strip remaining tags, split lines.
        let with_breaks = replace_br_tags(trimmed);
        let stripped = Html::parse_fragment(&with_breaks)
            .root_element()
            .text()
            .collect::<Vec<_>>()
            .join("");
        let lines: Vec<String> = stripped
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(ToString::to_string)
            .collect();
        if !lines.is_empty() {
            return lines;
        }
    }

    // Plain-text string (no HTML tags): split on newlines (handles both `\n\n`
    // paragraphs and single `\n` steps).
    trimmed
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(ToString::to_string)
        .collect()
}

fn replace_br_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<'
            && let Some(end_rel) = s[i..].find('>')
        {
            let tag = &s[i + 1..i + end_rel];
            let norm = tag.trim().trim_end_matches('/').trim();
            if norm.eq_ignore_ascii_case("br") {
                out.push('\n');
                i += end_rel + 1;
                continue;
            }
        }
        let Some(ch) = s[i..].chars().next() else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

pub(crate) fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn clean_step_text(s: &str) -> String {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if looks_like_html(trimmed) {
        let with_breaks = replace_br_tags(trimmed);
        let text = Html::parse_fragment(&with_breaks)
            .root_element()
            .text()
            .collect::<Vec<_>>()
            .join("");
        collapse_ws(&text)
    } else {
        trimmed.to_string()
    }
}

fn push_loose_steps(groups: &mut Vec<InstructionGroup>, steps: Vec<String>) {
    if steps.is_empty() {
        return;
    }
    if let Some(last) = groups.last_mut()
        && last.name.is_none()
    {
        last.steps.extend(steps);
    } else {
        groups.push(InstructionGroup { name: None, steps });
    }
}

/// Collect flat step strings from inside a `HowToSection` or nested `HowToStep`.
fn collect_flat_steps<'a>(
    value: &'a Value,
    index: &IdIndex<'a>,
    visited: &mut HashSet<&'a str>,
    out: &mut Vec<String>,
    depth: usize,
) {
    if depth > MAX_DEPTH {
        return;
    }
    match value {
        Value::String(s) => out.extend(split_instruction_string(s)),
        Value::Array(arr) => {
            for item in arr {
                collect_flat_steps(item, index, visited, out, depth + 1);
            }
        }
        Value::Object(obj) if let Some(id) = is_pure_id_ref(obj) => {
            if visited.insert(id)
                && let Some(target) = index.get(id)
            {
                collect_flat_steps(target, index, visited, out, depth + 1);
            }
        }
        Value::Object(obj) => {
            if let Some(text_val) = obj
                .get("text")
                .or_else(|| obj.get("description"))
                .and_then(extract_first_string)
            {
                let cleaned = clean_step_text(&text_val);
                if !cleaned.is_empty() {
                    out.push(cleaned);
                }
                return;
            }
            if let Some(children) = obj.get("itemListElement").or_else(|| obj.get("steps")) {
                if let Some(id) = obj.get("@id").and_then(Value::as_str) {
                    visited.insert(id);
                }
                let before = out.len();
                collect_flat_steps(children, index, visited, out, depth + 1);
                if out.len() > before {
                    return;
                }
            }
            if let Some(name) = obj.get("name").and_then(extract_first_string) {
                let cleaned = clean_step_text(&name);
                if !cleaned.is_empty() {
                    out.push(cleaned);
                }
            }
        }
        _ => {}
    }
}

fn walk_instructions<'a>(
    value: &'a Value,
    index: &IdIndex<'a>,
    visited: &mut HashSet<&'a str>,
    groups: &mut Vec<InstructionGroup>,
    notes: &mut Vec<String>,
    depth: usize,
) {
    if depth > MAX_DEPTH {
        return;
    }
    match value {
        Value::String(s) => {
            push_loose_steps(groups, split_instruction_string(s));
        }
        Value::Array(arr) => {
            for item in arr {
                walk_instructions(item, index, visited, groups, notes, depth + 1);
            }
        }
        Value::Object(obj) if let Some(id) = is_pure_id_ref(obj) => {
            if visited.insert(id)
                && let Some(target) = index.get(id)
            {
                walk_instructions(target, index, visited, groups, notes, depth + 1);
            }
        }
        Value::Object(obj) => {
            let is_howto_section = obj
                .get("@type")
                .or_else(|| obj.get("type"))
                .is_some_and(|t| type_matches_name(t, "HowToSection"))
                || (obj.contains_key("itemListElement")
                    && obj.get("text").is_none()
                    && !obj
                        .get("@type")
                        .is_some_and(|t| type_matches_name(t, "HowToStep")));

            if is_howto_section {
                if let Some(id) = obj.get("@id").and_then(Value::as_str) {
                    visited.insert(id);
                }
                let section_name = obj
                    .get("name")
                    .and_then(extract_first_string)
                    .filter(|s| !s.is_empty());
                let mut section_steps = Vec::new();
                if let Some(children) = obj.get("itemListElement").or_else(|| obj.get("steps")) {
                    collect_flat_steps(children, index, visited, &mut section_steps, depth + 1);
                }
                if section_steps.is_empty() {
                    return;
                }
                if section_name.as_deref().is_some_and(is_notes_heading) {
                    notes.extend(section_steps);
                } else {
                    groups.push(InstructionGroup {
                        name: section_name,
                        steps: section_steps,
                    });
                }
                return;
            }

            // HowToStep / HowToDirection / HowToTip / bare step object.
            let mut steps = Vec::new();
            collect_flat_steps(value, index, visited, &mut steps, depth + 1);
            push_loose_steps(groups, steps);
        }
        _ => {}
    }
}

/// Normalize a JSON-LD Recipe object (as a `serde_json::Map`) into a
/// [`ScrapedRecipe`], preserving `HowToSection` names as distinct
/// [`RecipeSection`]s.
pub(crate) fn normalize_recipe_object<'a>(
    obj: &'a Map<String, Value>,
    index: &IdIndex<'a>,
    url: &str,
) -> ScrapedRecipe {
    let name = obj
        .get("name")
        .and_then(extract_first_string)
        .or_else(|| obj.get("headline").and_then(extract_first_string))
        .unwrap_or_default();

    let description = obj.get("description").and_then(extract_first_string);

    let mut img_visited = HashSet::new();
    let image = obj
        .get("image")
        .and_then(|v| extract_image(v, index, &mut img_visited, 0));

    let (recipe_yield, servings) = obj
        .get("recipeYield")
        .map_or_default(extract_yield_from_value);

    let total_raw = obj.get("totalTime").and_then(extract_first_string);
    let prep_raw = obj.get("prepTime").and_then(extract_first_string);
    let cook_raw = obj
        .get("cookTime")
        .or_else(|| obj.get("performTime"))
        .and_then(extract_first_string);
    let times = scraped_times(
        prep_raw.as_deref(),
        cook_raw.as_deref(),
        total_raw.as_deref(),
    );

    let category = obj.get("recipeCategory").and_then(extract_first_string);
    let cuisine = obj.get("recipeCuisine").and_then(extract_first_string);
    let keywords = obj.get("keywords").map_or_default(extract_keywords);
    let mut author_visited = HashSet::new();
    let author = obj
        .get("author")
        .and_then(|v| extract_author(v, index, &mut author_visited, 0));

    let mut tool_visited = HashSet::new();
    let equipment = obj
        .get("tool")
        .map_or_default(|v| extract_tool_names(v, index, &mut tool_visited, 0));

    let ingredients = obj
        .get("recipeIngredient")
        .or_else(|| obj.get("ingredients"))
        .map_or_default(|v| extract_ingredients(v, 0));

    let mut inst_groups = Vec::new();
    let mut notes = Vec::new();
    let mut inst_visited = HashSet::new();
    if let Some(inst_val) = obj.get("recipeInstructions") {
        walk_instructions(
            inst_val,
            index,
            &mut inst_visited,
            &mut inst_groups,
            &mut notes,
            0,
        );
    }
    inst_groups.retain(|g| !g.steps.is_empty());

    let sections = assemble_sections(ingredients, inst_groups);

    ScrapedRecipe {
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
        keywords,
        author,
        notes,
        equipment,
    }
}

fn assemble_sections(
    ingredients: Vec<String>,
    inst_groups: Vec<InstructionGroup>,
) -> Vec<RecipeSection> {
    match inst_groups.len() {
        0 => vec![RecipeSection::new(ingredients, Vec::new())],
        1 => {
            let mut iter = inst_groups.into_iter();
            let Some(only) = iter.next() else {
                return vec![RecipeSection::new(ingredients, Vec::new())];
            };
            vec![RecipeSection {
                name: only.name,
                ingredients,
                instructions: only.steps,
            }]
        }
        _ => {
            let mut sections = Vec::with_capacity(inst_groups.len() + 1);
            let mut iter = inst_groups.into_iter();
            if let Some(first) = iter.next() {
                if first.name.is_none() {
                    sections.push(RecipeSection {
                        name: None,
                        ingredients,
                        instructions: first.steps,
                    });
                } else {
                    if !ingredients.is_empty() {
                        sections.push(RecipeSection::new(ingredients, Vec::new()));
                    }
                    sections.push(RecipeSection {
                        name: first.name,
                        ingredients: Vec::new(),
                        instructions: first.steps,
                    });
                }
            }
            for group in iter {
                sections.push(RecipeSection {
                    name: group.name,
                    ingredients: Vec::new(),
                    instructions: group.steps,
                });
            }
            sections
        }
    }
}

/// Extract all `<script type="application/ld+json">` payloads from an HTML document.
pub(crate) fn extract_ld(dom: &Html, url: &str) -> Result<Vec<String>, ScrapeError> {
    let selector =
        Selector::parse("script[type]").map_err(|e| ScrapeError::Parse(format!("{e:?}")))?;

    let json_chunks: Vec<String> = dom
        .select(&selector)
        .filter(|el| {
            el.value().attr("type").is_some_and(|t| {
                let lower = t.trim().to_ascii_lowercase();
                lower == "application/ld+json" || lower.starts_with("application/ld+json;")
            })
        })
        .map(|element| element.inner_html())
        .filter(|s| !s.trim().is_empty())
        .collect();

    if json_chunks.is_empty() {
        Err(ScrapeError::NoLDJSON(url.to_string()))
    } else {
        Ok(json_chunks)
    }
}

/// Strip common HTML wrappers around JSON-LD (BOM, HTML comments, CDATA).
fn strip_json_wrappers(raw: &str) -> &str {
    let mut s = raw.trim().trim_start_matches('\u{feff}').trim();
    if let Some(inner) = s.strip_prefix("<!--") {
        s = inner.trim_end().trim_suffix("-->").trim();
    }
    if let Some(inner) = s.strip_prefix("/*<![CDATA[*/") {
        s = inner.trim_end().trim_suffix("/*]]>*/").trim();
    } else if let Some(inner) = s.strip_prefix("<![CDATA[") {
        s = inner.trim_end().trim_suffix("]]>").trim();
    }
    s
}

/// Escape literal control characters (`\n`, `\r`, `\t`) that appear unescaped
/// inside JSON string literals — a common issue in hand-built CMS templates.
fn escape_control_chars_in_strings(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_string = false;
    let mut escaped = false;
    for ch in input.chars() {
        if in_string {
            if escaped {
                out.push(ch);
                escaped = false;
            } else {
                match ch {
                    '\\' => {
                        out.push(ch);
                        escaped = true;
                    }
                    '"' => {
                        out.push(ch);
                        in_string = false;
                    }
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '\t' => out.push_str("\\t"),
                    c if (c as u32) < 0x20 => {}
                    _ => out.push(ch),
                }
            }
        } else {
            if ch == '"' {
                in_string = true;
            }
            out.push(ch);
        }
    }
    out
}

fn parse_json_value(json: &str) -> Result<Value, ScrapeError> {
    let cleaned = strip_json_wrappers(json);
    match serde_json::from_str::<Value>(cleaned) {
        Ok(v) => Ok(v),
        Err(first_err) => {
            let repaired = escape_control_chars_in_strings(cleaned);
            serde_json::from_str::<Value>(&repaired).map_err(|_| {
                let preview: String = cleaned.chars().take(500).collect();
                error!("failed to parse ld+json: {first_err}; preview: {preview}");
                ScrapeError::Deserialize(first_err)
            })
        }
    }
}

/// Scrape from multiple `<script type="application/ld+json">` blocks together,
/// sharing one cross-block `@id` index.
pub(crate) fn scrape_from_ld_blocks(
    blocks: &[String],
    url: &str,
) -> Result<ScrapedRecipe, ScrapeError> {
    let mut parsed_values = Vec::new();
    let mut last_err: Option<ScrapeError> = None;
    for block in blocks {
        match parse_json_value(block) {
            Ok(v) => parsed_values.push(v),
            Err(e) => {
                info!("skipping malformed ld+json block: {e}");
                last_err = Some(e);
            }
        }
    }

    if parsed_values.is_empty() {
        return Err(last_err
            .unwrap_or_else(|| ScrapeError::LDJSONMissingRecipe(url.to_string(), blocks.len())));
    }

    let mut index = IdIndex::new();
    for val in &parsed_values {
        index_ids(val, &mut index, 0);
    }

    let Some(recipe_obj) = find_recipe_in_values(&parsed_values, &index) else {
        return Err(ScrapeError::LDJSONMissingRecipe(
            url.to_string(),
            blocks.len(),
        ));
    };

    let mut recipe = normalize_recipe_object(recipe_obj, &index, url);
    recipe.clean_text();
    Ok(recipe)
}

/// Parse a single JSON-LD payload string into a [`ScrapedRecipe`].
pub fn scrape_from_ld_json(json: &str, url: &str) -> Result<ScrapedRecipe, ScrapeError> {
    let value = parse_json_value(json)?;
    let values = [value];
    let mut index = IdIndex::new();
    index_ids(&values[0], &mut index, 0);

    let Some(recipe_obj) = find_recipe_in_values(&values, &index) else {
        return Err(ScrapeError::LDJSONMissingRecipe(url.to_string(), 1));
    };

    let mut recipe = normalize_recipe_object(recipe_obj, &index, url);
    recipe.clean_text();
    Ok(recipe)
}

#[cfg(test)]
mod tests {
    use super::*;
    use recipe::ServingsRange;
    use rstest::rstest;
    use serde_json::json;

    #[test]
    fn test_list_root_picks_first_recipe() {
        let json = r#"[
            { "@type": "Recipe", "name": "First", "recipeIngredient": ["1 cup flour"], "recipeInstructions": [] },
            { "@type": "Recipe", "name": "Second", "recipeIngredient": ["2 cups sugar"], "recipeInstructions": [] }
        ]"#;
        let recipe = scrape_from_ld_json(json, "https://example.com").unwrap();
        assert_eq!(recipe.name, "First");
    }

    #[test]
    fn test_empty_list_returns_missing_recipe() {
        let result = scrape_from_ld_json("[]", "https://example.com");
        std::assert_matches!(result, Err(ScrapeError::LDJSONMissingRecipe(_, _)));
    }

    #[test]
    fn test_instructions_string_array() {
        let json = r#"{
            "@type": "Recipe",
            "name": "Quick Toast",
            "recipeIngredient": ["2 slices bread", "1 tbsp butter"],
            "recipeInstructions": ["Toast the bread until golden.", "Spread with butter and serve."]
        }"#;
        let recipe = scrape_from_ld_json(json, "https://example.com").unwrap();
        let steps: Vec<&str> = recipe.instructions().collect();
        assert_eq!(
            steps,
            vec![
                "Toast the bread until golden.",
                "Spread with butter and serve."
            ]
        );
    }

    #[test]
    fn test_instructions_plain_text_string_without_html() {
        let json = r#"{
            "@type": "Recipe",
            "name": "Plain Text Steps",
            "recipeIngredient": ["1 cup oats", "2 cups water"],
            "recipeInstructions": "Bring water to a boil.\n\nStir in oats and reduce heat.\nSimmer for 5 minutes."
        }"#;
        let recipe = scrape_from_ld_json(json, "https://example.com").unwrap();
        let steps: Vec<&str> = recipe.instructions().collect();
        assert_eq!(
            steps,
            vec![
                "Bring water to a boil.",
                "Stir in oats and reduce heat.",
                "Simmer for 5 minutes."
            ]
        );
    }

    #[test]
    fn test_instructions_html_paragraphs() {
        let json = r#"{
            "name": "Test",
            "recipeIngredient": [],
            "recipeInstructions": "<p>Step 1</p><p>Step 2</p>"
        }"#;
        let recipe = scrape_from_ld_json(json, "https://example.com").unwrap();
        let instructions: Vec<&str> = recipe.instructions().collect();
        assert_eq!(instructions, vec!["Step 1", "Step 2"]);
    }

    #[test]
    fn test_instructions_nested_arrays_flattened() {
        let json = r#"{
            "@type": "Recipe",
            "name": "Grouped",
            "recipeIngredient": [],
            "recipeInstructions": [
                [{ "@type": "HowToStep", "text": "Step 1" }, { "@type": "HowToStep", "text": "Step 2" }],
                [{ "@type": "HowToStep", "text": "Step 3" }]
            ]
        }"#;
        let recipe = scrape_from_ld_json(json, "https://example.com").unwrap();
        let instructions: Vec<&str> = recipe.instructions().collect();
        assert_eq!(instructions, vec!["Step 1", "Step 2", "Step 3"]);
    }

    #[test]
    fn test_howto_section_headings_preserved_as_distinct_sections() {
        let json = r#"{
            "@type": "Recipe",
            "name": "Layer Cake",
            "recipeIngredient": ["2 cups flour", "1 cup sugar", "1 cup cream"],
            "recipeInstructions": [
                {
                    "@type": "HowToSection",
                    "name": "For the Cake",
                    "itemListElement": [
                        { "@type": "HowToStep", "text": "Whisk flour and sugar." },
                        { "@type": "HowToStep", "text": "Bake at 350F." }
                    ]
                },
                {
                    "@type": "HowToSection",
                    "name": "For the Frosting",
                    "itemListElement": [
                        { "@type": "HowToStep", "text": "Whip the cream to stiff peaks." }
                    ]
                }
            ]
        }"#;
        let recipe = scrape_from_ld_json(json, "https://example.com").unwrap();
        assert_eq!(recipe.sections.len(), 3);
        assert_eq!(recipe.sections[0].name, None);
        assert_eq!(recipe.sections[0].ingredients.len(), 3);
        assert_eq!(recipe.sections[1].name.as_deref(), Some("For the Cake"));
        assert_eq!(
            recipe.sections[1].instructions,
            vec!["Whisk flour and sugar.", "Bake at 350F."]
        );
        assert_eq!(recipe.sections[2].name.as_deref(), Some("For the Frosting"));
        assert_eq!(
            recipe.sections[2].instructions,
            vec!["Whip the cream to stiff peaks."]
        );
    }

    #[test]
    fn test_graph_with_id_image_object_and_array_context() {
        let json = r#"{
            "@context": ["https://schema.org", { "@language": "en" }],
            "@graph": [
                {
                    "@type": "WebPage",
                    "@id": "https://example.com/pancakes/#webpage",
                    "name": "Blog Page"
                },
                {
                    "@type": "ImageObject",
                    "@id": "https://example.com/pancakes/#primaryimage",
                    "contentUrl": "https://example.com/images/pancakes.jpg"
                },
                {
                    "@type": "Person",
                    "@id": "https://example.com/#author",
                    "name": "Chef Alex"
                },
                {
                    "@type": ["recipe", "HowTo"],
                    "name": "Fluffy Pancakes",
                    "author": { "@id": "https://example.com/#author" },
                    "image": { "@id": "https://example.com/pancakes/#primaryimage" },
                    "recipeYield": ["12", "Makes 12 pancakes"],
                    "recipeCategory": ["Breakfast", "Brunch"],
                    "recipeCuisine": "American",
                    "keywords": "pancakes, breakfast, weekend",
                    "recipeIngredient": "2 cups flour\n1 cup milk\n2 eggs",
                    "recipeInstructions": ["Whisk batter.", "Cook on griddle."]
                }
            ]
        }"#;

        let recipe = scrape_from_ld_json(json, "https://example.com/pancakes").unwrap();
        assert_eq!(recipe.name, "Fluffy Pancakes");
        assert_eq!(
            recipe.image.as_deref(),
            Some("https://example.com/images/pancakes.jpg")
        );
        assert_eq!(recipe.author.as_deref(), Some("Chef Alex"));
        assert_eq!(recipe.category.as_deref(), Some("Breakfast"));
        assert_eq!(recipe.cuisine.as_deref(), Some("American"));
        assert_eq!(recipe.keywords, vec!["pancakes", "breakfast", "weekend"]);
        assert_eq!(recipe.ingredients().count(), 3);
        let y = recipe.recipe_yield.unwrap();
        assert_eq!(y.raw, "Makes 12 pancakes");
        assert_eq!(y.equivalents.len(), 1);
        assert_eq!(y.equivalents[0].value, 12.0);
        assert_eq!(y.equivalents[0].unit, "pancake");
        assert_eq!(y.equivalents[0].unit_kind, YieldUnitKind::Count);
        assert_eq!(recipe.servings, None);
    }

    #[test]
    fn test_nested_main_entity_recipe() {
        let json = r#"{
            "@context": { "@vocab": "https://schema.org/" },
            "@type": "WebPage",
            "name": "Wrapper Page",
            "mainEntity": {
                "@type": "https://schema.org/Recipe",
                "name": "Nested Chili",
                "image": [{ "@type": "ImageObject", "contentUrl": "https://example.com/chili.jpg" }],
                "recipeYield": "Serves 4-6",
                "recipeIngredient": ["1 lb beans"],
                "recipeInstructions": ["Simmer."]
            }
        }"#;
        let recipe = scrape_from_ld_json(json, "https://example.com/chili").unwrap();
        assert_eq!(recipe.name, "Nested Chili");
        assert_eq!(
            recipe.image.as_deref(),
            Some("https://example.com/chili.jpg")
        );
        let y = recipe.recipe_yield.unwrap();
        assert_eq!(
            y.servings,
            Some(ServingsRange {
                min: 4,
                max: Some(6)
            })
        );
        assert_eq!(recipe.servings, Some(4));
    }

    #[test]
    fn test_non_recipe_type_is_rejected() {
        let json = r#"{
            "@context": "https://schema.org",
            "@type": "Article",
            "name": "Not a Recipe",
            "description": "Just a blog post"
        }"#;
        let res = scrape_from_ld_json(json, "https://example.com/blog");
        std::assert_matches!(res, Err(ScrapeError::LDJSONMissingRecipe(_, _)));
    }

    #[rstest]
    #[case::servings_plural("4 servings", Some(("serving", YieldUnitKind::Serving, 4.0, None)), Some(4))]
    #[case::servings_range("Serves 4-6", Some(("serving", YieldUnitKind::Serving, 4.0, Some(6.0))), Some(4))]
    #[case::pancakes("Makes 12 pancakes", Some(("pancake", YieldUnitKind::Count, 12.0, None)), None)]
    #[case::cookies("24 cookies", Some(("cookie", YieldUnitKind::Count, 24.0, None)), None)]
    #[case::plain_number("4", Some(("serving", YieldUnitKind::Serving, 4.0, None)), Some(4))]
    #[case::empty("", None, None)]
    #[case::invalid_text("invalid", None, None)]
    fn test_parse_yield_string_v2(
        #[case] input: &str,
        #[case] expected_first: Option<(&str, YieldUnitKind, f64, Option<f64>)>,
        #[case] expected_servings: Option<u32>,
    ) {
        let (recipe_yield, servings) = parse_yield_string(input);
        assert_eq!(servings, expected_servings);
        match expected_first {
            Some((unit, kind, value, upper)) => {
                let y = recipe_yield.unwrap();
                assert_eq!(y.equivalents[0].unit, unit);
                assert_eq!(y.equivalents[0].unit_kind, kind);
                assert_eq!(y.equivalents[0].value, value);
                assert_eq!(y.equivalents[0].upper_value, upper);
            }
            None => assert_eq!(recipe_yield, None),
        }
    }

    #[test]
    fn test_extract_yield_from_value_variants() {
        let (y, s) = extract_yield_from_value(&json!(4));
        assert_eq!(s, Some(4));
        assert_eq!(y.unwrap().equivalents[0].value, 4.0);

        let (y, s) = extract_yield_from_value(&json!(["invalid", "8 pancakes"]));
        assert_eq!(s, None);
        let y = y.unwrap();
        assert_eq!(y.equivalents[0].unit, "pancake");
        assert_eq!(y.equivalents[0].value, 8.0);

        // Adversarial huge magnitude preserves raw/value without bogus servings
        let (y, s) = extract_yield_from_value(&json!(1e30));
        assert!(y.is_some());
        assert_eq!(s, None);

        // QuantitativeValue object extracts cleanly
        let (y, s) = extract_yield_from_value(&json!({
            "@type": "QuantitativeValue",
            "value": 12,
            "unitText": "muffins"
        }));
        assert_eq!(s, None);
        let y = y.unwrap();
        assert_eq!(y.equivalents[0].unit, "muffin");
        assert_eq!(y.equivalents[0].value, 12.0);

        // Arbitrary unrecognized object degrades cleanly to None
        assert_eq!(
            extract_yield_from_value(&json!({ "foo": "bar" })),
            (None, None)
        );
    }

    #[rstest]
    #[case::minutes("PT35M", Some("35 minutes"), Some(35))]
    #[case::one_minute("PT1M", Some("1 minute"), Some(1))]
    #[case::hour_and_minutes("PT1H30M", Some("1 hour 30 minutes"), Some(90))]
    #[case::leading_zero_hours("PT0H15M", Some("15 minutes"), Some(15))]
    #[case::whole_hours("PT2H", Some("2 hours"), Some(120))]
    #[case::one_hour("PT1H", Some("1 hour"), Some(60))]
    #[case::seconds_only("PT45S", None, None)]
    #[case::hour_minute_seconds("PT1H5M30S", Some("1 hour 5 minutes"), Some(65))]
    #[case::zero("PT0M", None, None)]
    #[case::no_prefix("35M", None, None)]
    #[case::garbage("nonsense", None, None)]
    #[case::empty("", None, None)]
    #[case::trailing_digits("PT1H30", None, None)]
    #[case::zero_days("P0DT1H30M", Some("1 hour 30 minutes"), Some(90))]
    #[case::days_and_hours("P1DT2H", Some("26 hours"), Some(1560))]
    #[case::days_only("P1D", Some("24 hours"), Some(1440))]
    #[case::months_rejected("P1M", None, None)]
    #[case::years_rejected("P1Y", None, None)]
    #[case::weeks_rejected("P2W", None, None)]
    #[case::days_overflow("P1000000000000000000D", None, None)]
    #[case::days_beyond_u32_minutes("P100000000D", None, None)]
    fn test_parse_iso8601_duration(
        #[case] input: &str,
        #[case] expected_prose: Option<&str>,
        #[case] expected_minutes: Option<u32>,
    ) {
        let minutes = parse_iso8601_duration(input);
        assert_eq!(minutes, expected_minutes);
        assert_eq!(
            minutes.map(humanize_minutes),
            expected_prose.map(ToString::to_string)
        );
    }

    #[test]
    fn test_extract_tool_names_object_array() {
        let tool = json!([
            { "@type": "HowToTool", "name": "Stand mixer" },
            { "@type": "HowToTool", "name": "n/a" },
            "Rolling pin"
        ]);
        let index = IdIndex::new();
        let mut visited = HashSet::new();
        assert_eq!(
            extract_tool_names(&tool, &index, &mut visited, 0),
            vec!["Stand mixer", "Rolling pin"]
        );
    }

    #[test]
    fn test_scrape_extracts_metadata() {
        let json = r#"{
            "name": "Cake",
            "description": "A nice cake",
            "prepTime": "PT15M",
            "cookTime": "PT1H30M",
            "totalTime": "PT1H45M",
            "recipeCategory": "Dessert",
            "recipeCuisine": "French",
            "keywords": ["cake", "baking"],
            "author": { "@type": "Person", "name": "Julia" },
            "tool": ["9-inch pan", { "@type": "HowToTool", "name": "Whisk" }],
            "recipeIngredient": [],
            "recipeInstructions": []
        }"#;

        let recipe = scrape_from_ld_json(json, "https://example.com").unwrap();
        assert_eq!(recipe.description.as_deref(), Some("A nice cake"));
        assert_eq!(recipe.category.as_deref(), Some("Dessert"));
        assert_eq!(recipe.cuisine.as_deref(), Some("French"));
        assert_eq!(recipe.keywords, vec!["cake", "baking"]);
        assert_eq!(recipe.author.as_deref(), Some("Julia"));
        let times = recipe.times.unwrap();
        assert_eq!(times.prep.as_deref(), Some("15 minutes"));
        assert_eq!(times.cook.as_deref(), Some("1 hour 30 minutes"));
        assert_eq!(times.total.as_deref(), Some("1 hour 45 minutes"));
        assert_eq!(times.active, None);
        assert_eq!(recipe.equipment, vec!["9-inch pan", "Whisk"]);
    }

    #[test]
    fn test_scrape_splits_notes_section_from_instructions() {
        let json = r#"{
            "name": "Test",
            "recipeIngredient": [],
            "recipeInstructions": [
                { "@type": "HowToSection", "name": "Steps",
                  "itemListElement": [{ "@type": "HowToStep", "text": "Mix everything" }] },
                { "@type": "HowToSection", "name": "Notes",
                  "itemListElement": [{ "@type": "HowToStep", "text": "Store airtight" }] }
            ]
        }"#;

        let recipe = scrape_from_ld_json(json, "https://example.com").unwrap();
        let instructions: Vec<&str> = recipe.instructions().collect();
        assert_eq!(instructions, vec!["Mix everything"]);
        assert_eq!(recipe.notes, vec!["Store airtight"]);
    }

    #[test]
    fn test_scrape_keeps_nameless_howtosection_steps() {
        let json = r#"{
            "name": "Test",
            "recipeIngredient": [],
            "recipeInstructions": [
                { "@type": "HowToSection",
                  "itemListElement": [
                      { "@type": "HowToStep", "text": "Mix everything" },
                      { "@type": "HowToStep", "text": "Bake" }
                  ] }
            ]
        }"#;

        let recipe = scrape_from_ld_json(json, "https://example.com").unwrap();
        let instructions: Vec<&str> = recipe.instructions().collect();
        assert_eq!(instructions, vec!["Mix everything", "Bake"]);
        assert!(recipe.notes.is_empty());
    }

    #[test]
    fn test_scrape_tolerates_object_recipe_yield() {
        let json = r#"{
            "name": "Object Yield",
            "recipeYield": { "@type": "QuantitativeValue", "value": 4 },
            "recipeIngredient": ["1 cup flour", "2 eggs"],
            "recipeInstructions": [{ "@type": "HowToStep", "text": "Mix" }]
        }"#;

        let recipe = scrape_from_ld_json(json, "https://example.com").unwrap();
        assert_eq!(recipe.name, "Object Yield");
        assert_eq!(recipe.ingredients().count(), 2);
        assert_eq!(recipe.instructions().collect::<Vec<_>>(), vec!["Mix"]);
        assert_eq!(recipe.servings, Some(4));
    }

    #[test]
    fn test_scrape_decodes_html_entities() {
        let json = r#"{
            "name": "The Food Lab&amp;#39;s Chocolate Chip Cookies",
            "description": "Salt &amp; pepper, the chef&#39;s way — cr&eacute;me too",
            "recipeIngredient": ["2 cups flour &amp;amp; salt"],
            "recipeInstructions": [{ "@type": "HowToStep", "text": "Mix at 350&#176;." }]
        }"#;

        let recipe = scrape_from_ld_json(json, "https://example.com").unwrap();
        assert_eq!(recipe.name, "The Food Lab's Chocolate Chip Cookies");
        assert_eq!(
            recipe.description.as_deref(),
            Some("Salt & pepper, the chef's way — créme too")
        );
        assert_eq!(
            recipe.ingredients().collect::<Vec<_>>(),
            vec!["2 cups flour & salt"]
        );
        assert_eq!(
            recipe.instructions().collect::<Vec<_>>(),
            vec!["Mix at 350°."]
        );
    }

    #[test]
    fn test_existing_fixture_files_parse_with_value_walker() {
        for raw in [
            include_str!(
                "../test_data/thewoksoflife_vietnamese-rice-noodle-salad-chicken.partial.json"
            ),
            include_str!("../test_data/kingarthurbaking_pretzel-focaccia-recipe.json"),
            include_str!("../test_data/food52_85952-nectarine-crumble-recipe.json"),
            include_str!("../test_data/omnivorescookbook_sichuan-shrimp-stir-fry.json"),
            include_str!("../test_data/nytimes_1022674-chewy-gingerbread-cookies.json"),
        ] {
            let recipe = scrape_from_ld_json(raw, "https://example.com").unwrap();
            assert!(!recipe.name.is_empty());
            assert!(recipe.ingredients().count() > 0);
        }
    }

    #[test]
    fn test_cyclic_id_branching_instructions_and_tools_do_not_blow_up() {
        // Branching self-cycle in HowToStep, branching mutual cycle across
        // @graph nodes, cyclic HowToSection, and cyclic HowToTool must all
        // terminate immediately without exponential calls or OOM.
        let json = r##"{
            "@context": "https://schema.org",
            "@graph": [
                {
                    "@id": "#step-loop",
                    "@type": "HowToStep",
                    "name": "Cyclic step fallback",
                    "itemListElement": [{ "@id": "#step-loop" }, { "@id": "#step-loop" }]
                },
                {
                    "@id": "#a",
                    "name": "Node A",
                    "itemListElement": [{ "@id": "#b" }, { "@id": "#b" }]
                },
                {
                    "@id": "#b",
                    "name": "Node B",
                    "itemListElement": [{ "@id": "#a" }, { "@id": "#a" }]
                },
                {
                    "@id": "#sec-loop",
                    "@type": "HowToSection",
                    "name": "Cyclic Section",
                    "itemListElement": [{ "@id": "#sec-loop" }, { "@id": "#sec-loop" }]
                },
                {
                    "@id": "#valid-step",
                    "@type": "HowToStep",
                    "text": "Bake until golden."
                },
                {
                    "@id": "#tool-loop",
                    "@type": "HowToTool"
                },
                {
                    "@type": "Recipe",
                    "name": "Cyclic Graph Recipe",
                    "tool": [{ "@id": "#tool-loop" }, { "@id": "#tool-loop" }, "Skillet"],
                    "recipeIngredient": ["1 cup flour"],
                    "recipeInstructions": [
                        { "@id": "#step-loop" },
                        { "@id": "#a" },
                        { "@id": "#sec-loop" },
                        { "@id": "#valid-step" }
                    ]
                }
            ]
        }"##;

        let recipe = scrape_from_ld_json(json, "https://example.com/cyclic").unwrap();
        assert_eq!(recipe.name, "Cyclic Graph Recipe");
        assert_eq!(recipe.equipment, vec!["Skillet"]);
        let steps: Vec<&str> = recipe.instructions().collect();
        assert!(steps.contains(&"Bake until golden."), "got: {steps:?}");
        assert!(
            steps.len() <= 4,
            "must not duplicate cyclic steps: {steps:?}"
        );
    }

    #[test]
    fn test_extract_ld_missing_reports_url() {
        let dom = Html::parse_document("<html><body><p>No schema here</p></body></html>");
        let err = extract_ld(&dom, "https://example.com/plain").unwrap_err();
        match err {
            ScrapeError::NoLDJSON(msg) => assert_eq!(msg, "https://example.com/plain"),
            other => panic!("expected NoLDJSON, got {other:?}"),
        }
    }
}
