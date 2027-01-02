use super::*;
use crate::parser::{MeasurementMode, MeasurementParser};
use crate::quantity::AmountExpr;

fn find_top_level_from_or_of(lower: &str) -> Option<(usize, usize)> {
    let mut depth = 0usize;
    for (i, &b) in lower.as_bytes().iter().enumerate() {
        match b {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            _ if depth == 0 => {
                for sep in [" from ", " of "] {
                    if lower.get(i..i + sep.len()) == Some(sep) {
                        return Some((i, sep.len()));
                    }
                }
            }
            _ => {}
        }
    }
    None
}

fn singular_preserving_case(word: &str) -> String {
    let s = unit::singular(word);
    if word.chars().next().is_some_and(char::is_uppercase) {
        let mut chars = s.chars();
        match chars.next() {
            Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
            None => String::new(),
        }
    } else {
        s.into_owned()
    }
}

fn singularize_source_food(food: &str) -> String {
    match food.rsplit_once(char::is_whitespace) {
        Some((prefix, last)) => {
            format!("{} {}", prefix.trim_end(), singular_preserving_case(last))
        }
        None => singular_preserving_case(food),
    }
}

impl IngredientParser {
    /// Postfix produce count-units: "1 medium garlic clove" -> name "garlic",
    /// amount `{clove:1}`, with leading descriptors ("medium") moved to the
    /// modifier. Only fires for the curated [`vocab::POSTFIX_PRODUCE_UNITS`]
    /// pairs and only when the count is a count (or absent), so
    /// weights/volumes and idioms like "cinnamon stick" / "wood ear mushroom"
    /// are untouched.
    ///
    /// [`vocab::POSTFIX_PRODUCE_UNITS`]: crate::parser::vocab::POSTFIX_PRODUCE_UNITS
    pub(super) fn extract_postfix_produce_unit(&self, parsed: &mut ParsedIngredient) {
        // The count must be a plain count (the default count unit) or
        // there must be no amount at all; a real volume/weight lead means the
        // trailing word isn't acting as the count unit.
        let whole_idx = parsed.equivalents.iter().position(|e| {
            e.terms.len() == 1 && matches!(e.terms[0].measure.unit(), unit::Unit::Whole)
        });
        if whole_idx.is_none() && !parsed.equivalents.is_empty() {
            return;
        }

        let Some(name_lower) = crate::parser::byte_aligned_lowercase(&parsed.name) else {
            return;
        };
        for (food, units) in crate::parser::vocab::POSTFIX_PRODUCE_UNITS {
            for unit_word in *units {
                let suffix = format!("{food} {unit_word}");
                if name_lower != suffix && !name_lower.ends_with(&format!(" {suffix}")) {
                    continue;
                }
                // `suffix` is ASCII produce, so lowercasing preserved byte
                // lengths and this offset is a valid char boundary in `name`.
                let food_start = parsed.name.len() - suffix.len();
                match whole_idx {
                    Some(i) => {
                        let relabeled = parsed.equivalents[i].terms[0]
                            .measure
                            .relabel_unit(unit_word);
                        parsed.equivalents[i].terms[0].measure = relabeled;
                    }
                    None => parsed
                        .equivalents
                        .push(AmountExpr::single(Measure::new(unit_word, 1.0))),
                }
                let food_end = food_start + food.len();
                let unit_origins = parsed.remove_name(food_end..parsed.name.len());
                parsed.measure_spans.extend(unit_origins);
                if food_start > 0 {
                    parsed.extract_name(0..food_start, ModifierKind::Prep);
                }
                return;
            }
        }
    }

    /// Resolve a size adjective sitting between an explicit whole count and a
    /// known count/piece/container unit followed by a food name:
    /// `"4 medium cloves garlic"` -> `{clove:4}` `"garlic"`, modifier `"medium"`,
    /// `"3 fat cloves of garlic"` -> `{clove:3}` `"garlic"`, modifier `"fat"`.
    ///
    /// Runs before [`Self::extract_size_unit_from_name`] so `"medium"` is NOT
    /// promoted into the unit leaving `"cloves garlic"` as the food name.
    /// Requires a non-empty food name after the count unit (so `"4 medium
    /// cloves, toasted"` keeps `"cloves"` as the ingredient).
    pub(super) fn extract_size_qualified_unit(&self, parsed: &mut ParsedIngredient) {
        let Some(idx) = parsed.equivalents.iter().position(|e| {
            e.terms.len() == 1 && matches!(e.terms[0].measure.unit(), unit::Unit::Whole)
        }) else {
            return;
        };

        let leading_ws = parsed.name.len() - parsed.name.trim_start().len();
        let trimmed = parsed.name[leading_ws..].trim_end();
        let Some(lower) = crate::parser::byte_aligned_lowercase(trimmed) else {
            return;
        };

        let Some(size) = crate::parser::vocab::COUNT_UNIT_SIZE_ADJECTIVES
            .iter()
            .copied()
            .find(|w| {
                lower
                    .strip_prefix(w)
                    .is_some_and(|rest| rest.starts_with(char::is_whitespace))
            })
        else {
            return;
        };

        let after_size = &lower[size.len()..];
        let ws1 = after_size.len() - after_size.trim_start().len();
        let unit_start_rel = size.len() + ws1;
        let rest_at_unit = &lower[unit_start_rel..];
        let unit_len = rest_at_unit
            .find(char::is_whitespace)
            .unwrap_or(rest_at_unit.len());
        if unit_len == 0 {
            return;
        }
        let unit_end_rel = unit_start_rel + unit_len;
        let unit_token = &lower[unit_start_rel..unit_end_rel];
        if !crate::parser::vocab::SIZE_QUALIFIED_COUNT_UNITS.contains(&unit_token)
            || !unit::is_valid(&self.units, unit_token)
        {
            return;
        }

        let after_unit = &lower[unit_end_rel..];
        let ws2 = after_unit.len() - after_unit.trim_start().len();
        let mut food_start_rel = unit_end_rel + ws2;
        if food_start_rel >= trimmed.len() {
            return;
        }

        // Optional connector "of" between unit and food ("4 medium cloves of garlic").
        let mut of_end_rel = None;
        if let Some(after_of) = lower[food_start_rel..].strip_prefix("of")
            && after_of.starts_with(char::is_whitespace)
        {
            let ws3 = after_of.len() - after_of.trim_start().len();
            let next_food_start = food_start_rel + "of".len() + ws3;
            if next_food_start < trimmed.len() {
                of_end_rel = Some(next_food_start);
                food_start_rel = next_food_start;
            }
        }

        if !trimmed[food_start_rel..].chars().any(char::is_alphanumeric) {
            return;
        }

        let unit_owned = unit_token.to_string();
        // Remove right-to-left so earlier byte offsets in `parsed.name` stay valid.
        if let Some(of_end) = of_end_rel {
            parsed.remove_name(leading_ws + unit_end_rel..leading_ws + of_end);
        }
        let unit_origins =
            parsed.remove_name(leading_ws + unit_start_rel..leading_ws + unit_end_rel);
        parsed.measure_spans.extend(unit_origins);
        parsed.extract_name(leading_ws..leading_ws + size.len(), ModifierKind::Raw);

        let relabeled = parsed.equivalents[idx].terms[0]
            .measure
            .relabel_unit(&unit_owned);
        parsed.equivalents[idx].terms[0].measure = relabeled;
    }

    /// Consume a leading size descriptor as the count *unit* for an explicitly
    /// counted item: "3 medium carrots" -> `{medium:3}` carrots, "2 extra large
    /// eggs" -> `{extra large:2}` eggs.
    pub(super) fn extract_size_unit_from_name(&self, parsed: &mut ParsedIngredient) {
        // Require an explicit whole count — the load-bearing gate. No count means
        // there is no portion to size ("medium heat" has no amount).
        let Some(idx) = parsed.equivalents.iter().position(|e| {
            e.terms.len() == 1 && matches!(e.terms[0].measure.unit(), unit::Unit::Whole)
        }) else {
            return;
        };

        let leading_ws = parsed.name.len() - parsed.name.trim_start().len();
        let name = parsed.name[leading_ws..].trim_end();
        let Some(name_lower) = crate::parser::byte_aligned_lowercase(name) else {
            return;
        };
        let mut matched: Option<&str> = None;
        for w in crate::parser::vocab::SIZE_UNIT_WORDS {
            if let Some(rest) = name_lower.strip_prefix(*w)
                && rest.starts_with(char::is_whitespace)
            {
                matched = Some(*w);
                break;
            }
        }
        let Some(size) = matched else {
            return;
        };

        let rest = name[size.len()..].trim();
        if rest.is_empty() {
            return;
        }
        let next = rest.split_whitespace().next().unwrap_or("").to_lowercase();
        if next == "or"
            || next == "and"
            || crate::parser::vocab::SIZE_WORDS.contains(&next.as_str())
        {
            return;
        }

        let unit_str = match size {
            "extra large" | "extra-large" => "extra large",
            other => other,
        };
        let relabeled = parsed.equivalents[idx].terms[0]
            .measure
            .relabel_unit(unit_str);
        parsed.equivalents[idx].terms[0].measure = relabeled;
        let origins = parsed.remove_name(leading_ws..leading_ws + size.len());
        parsed.measure_spans.extend(origins);
    }

    /// Resolve a measured derived-component phrase such as `"2 tablespoons (30ml)
    /// juice from 1 lemon, divided"` or `"1/2 cup juice of 1 lemon"`.
    ///
    /// When the line already carries a leading measurement (`equivalents` is
    /// non-empty) and the name has the shape `<component> from/of <N> <source>`
    /// (where `<component>` ends in a [`vocab::DERIVED_COMPONENT_NOUNS`] word),
    /// move `"from/of <N> <source>"` into the modifier and qualify a bare
    /// component noun with the singular source food (`"juice"` -> `"lemon juice"`).
    pub(super) fn extract_derived_source_from_name(&self, parsed: &mut ParsedIngredient) {
        if parsed.equivalents.is_empty() {
            return;
        }
        let Some(lower) = crate::parser::byte_aligned_lowercase(&parsed.name) else {
            return;
        };
        let Some((pivot_start, pivot_len)) = find_top_level_from_or_of(&lower) else {
            return;
        };

        let before = parsed.name[..pivot_start].trim();
        let before_lower = lower[..pivot_start].trim();
        let Some(component_word) = before_lower.split_whitespace().next_back() else {
            return;
        };
        if !crate::parser::vocab::DERIVED_COMPONENT_NOUNS.contains(&component_word) {
            return;
        }

        let after = parsed.name[pivot_start + pivot_len..].trim_start();
        let after_approx = crate::parser::strip_approx_prefix(after);
        if !crate::parser::starts_quantity(after_approx) {
            return;
        }

        let mp = MeasurementParser::new(&self.units, MeasurementMode::IngredientList);
        let Ok((remaining, measures)) = mp.parse_measurement_list(after_approx) else {
            return;
        };
        if measures.is_empty() {
            return;
        }

        let mut source_food = remaining.trim();
        let source_lower = source_food.to_ascii_lowercase();
        for &size in crate::parser::vocab::COUNT_UNIT_SIZE_ADJECTIVES {
            if let Some(rest) = source_lower.strip_prefix(size)
                && rest.starts_with(char::is_whitespace)
            {
                let candidate = source_food[size.len()..].trim_start();
                if !candidate.is_empty() {
                    source_food = candidate;
                    break;
                }
            }
        }
        if source_food.is_empty() || source_food.split_whitespace().count() > 3 {
            return;
        }
        let source_food_lower = source_food.to_ascii_lowercase();
        if source_food_lower.contains(" or ") || source_food_lower.contains(" and ") {
            return;
        }

        let need_prepend = before.split_whitespace().count() == 1;
        let source_singular = singularize_source_food(source_food);

        parsed.extract_name(pivot_start..parsed.name.len(), ModifierKind::Raw);
        if need_prepend {
            let prefix = format!("{source_singular} ");
            parsed.name.insert_str(0, &prefix);
            parsed
                .name_map
                .splice(0..0, std::iter::repeat_n(None, prefix.len()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn postfix_produce_unit_skips_non_byte_aligned_lowercase() {
        let parser = IngredientParser::new();
        // U+212A (Kelvin sign, 3 UTF-8 bytes) lowercases to 'k' (1 byte).
        let input = "1 celery stal\u{212A}";
        let mut parsed = ParsedIngredient {
            name: "celery stal\u{212A}".to_string(),
            equivalents: vec![AmountExpr::single(Measure::new("whole", 1.0))],
            source: input.to_string(),
            ..Default::default()
        };
        parser.extract_postfix_produce_unit(&mut parsed);
        assert_eq!(parsed.name, "celery stal\u{212A}");
        assert!(parsed.modifier.is_empty());
    }

    #[test]
    fn size_unit_from_name_respects_leading_whitespace() {
        let parser = IngredientParser::new();
        let mut parsed = ParsedIngredient {
            name: "  medium carrots".to_string(),
            name_map: (0.."  medium carrots".len()).map(Some).collect(),
            equivalents: vec![AmountExpr::single(Measure::new("whole", 3.0))],
            ..Default::default()
        };
        parser.extract_size_unit_from_name(&mut parsed);
        assert_eq!(parsed.name, "carrots");
        assert_eq!(
            parsed.equivalents[0].terms[0].measure.unit_as_string(),
            "medium"
        );
    }
}
