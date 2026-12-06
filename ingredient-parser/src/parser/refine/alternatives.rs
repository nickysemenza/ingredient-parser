use super::*;

fn is_homemade_word(word: &str) -> bool {
    matches!(word, "homemade" | "home-made" | "home made")
}

fn match_provenance_prefix(lower: &str, allow_canned: bool) -> Option<(&'static str, usize)> {
    for &adj in crate::parser::vocab::PROVENANCE_ADJECTIVES {
        if let Some(rest) = lower.strip_prefix(adj)
            && rest.starts_with(char::is_whitespace)
        {
            return Some((adj, adj.len()));
        }
    }
    if allow_canned
        && let Some(rest) = lower.strip_prefix("canned")
        && rest.starts_with(char::is_whitespace)
    {
        return Some(("canned", "canned".len()));
    }
    None
}

/// Match a leading `<provenance> or <provenance> <head noun>` prefix such as
/// `"store-bought or homemade garam masala"` or `"packaged or homemade phyllo
/// dough"`. Returns the byte offset in `trimmed` where the head noun begins.
fn match_provenance_alternative(trimmed: &str) -> Option<usize> {
    let lower = crate::parser::byte_aligned_lowercase(trimmed)?;
    let (left, left_len) = match_provenance_prefix(&lower, true)?;
    let after_left = &lower[left_len..];
    let ws1 = after_left.len() - after_left.trim_start().len();
    let at_or = &after_left[ws1..];
    let after_or = at_or.strip_prefix("or")?;
    if !after_or.starts_with(char::is_whitespace) {
        return None;
    }
    let ws2 = after_or.len() - after_or.trim_start().len();
    let at_right = &after_or[ws2..];
    let (right, right_len) = match_provenance_prefix(at_right, true)?;

    // Only allow `"canned"` as a provenance modifier when paired directly with
    // `"homemade"` (so `"canned or fresh tomatoes"` stays a form contrast).
    if (left == "canned" && !is_homemade_word(right))
        || (right == "canned" && !is_homemade_word(left))
    {
        return None;
    }

    let after_right = &at_right[right_len..];
    let ws3 = after_right.len() - after_right.trim_start().len();
    let head = &after_right[ws3..];
    if head.is_empty() {
        return None;
    }
    let cut = left_len + ws1 + "or".len() + ws2 + right_len + ws3;
    trimmed.is_char_boundary(cut).then_some(cut)
}

impl IngredientParser {
    /// Recover a leading preparation or provenance *alternative* that precedes
    /// the head noun, e.g.:
    /// - `"grated or finely chopped lemon zest"` -> name `"lemon zest"`,
    ///   modifier `"grated or finely chopped"`
    /// - `"store-bought or homemade garam masala"` -> name `"garam masala"`,
    ///   modifier `"store-bought or homemade"`
    ///
    /// Guarded tightly so genuine two-ingredient alternatives (`"basil or
    /// chopped parsley"`, `"vegetable oil or ghee"`) and nutrition-bearing form
    /// contrasts (`"fresh or frozen blueberries"`) are left alone.
    pub(super) fn extract_leading_prep_alternative(&self, parsed: &mut ParsedIngredient) {
        let leading_ws = parsed.name.len() - parsed.name.trim_start().len();
        let trimmed = parsed.name.trim();
        if let Some(cut) = match_provenance_alternative(trimmed) {
            parsed.extract_name(leading_ws..leading_ws + cut, ModifierKind::Raw);
            return;
        }
        let words: Vec<&str> = trimmed.split_whitespace().collect();
        if words.len() < 4 {
            return;
        }
        // Every guard below matches tokens against lowercase vocab ("or", known
        // adjectives), so lowercase each token once up front instead of repeating
        // `words[i].to_lowercase()` per check.
        let words_lower: Vec<String> = words.iter().map(|w| w.to_lowercase()).collect();
        if words_lower[1] != "or" {
            return;
        }
        let first = &words_lower[0];
        let first_is_prep = crate::parser::token::is_participle(first, &self.adjectives);
        if !first.chars().all(char::is_alphabetic) || !first_is_prep {
            return;
        }
        // A known adjective phrase (two words then one) immediately after "or".
        // Only build the two-word key when there's room for it — the common
        // short-name case never allocates the `format!`.
        let two_word_adj = words.len() >= 5
            && words_lower.get(3).is_some_and(|w3| {
                self.adjectives
                    .contains(&format!("{} {}", words_lower[2], w3))
            });
        let adj_len = if two_word_adj {
            2
        } else if self.adjectives.contains(&words_lower[2]) {
            1
        } else {
            return;
        };
        let name_start = 2 + adj_len;
        if name_start >= words.len() {
            return;
        }
        let cut = crate::parser::token::offsets(trimmed)
            .nth(name_start)
            .map(|(i, _)| i);
        if let Some(cut) = cut {
            parsed.extract_name(0..cut, ModifierKind::Prep);
        }
    }
}
