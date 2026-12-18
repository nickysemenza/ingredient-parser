//! Private source-bearing parse representation. Text origins are carried through
//! explicit slices/edits; no output-text search reconstructs field provenance.
use core::range::Range;

use crate::canonical::{
    ItemsRelation, SubRecipeHint, SubRecipeRefMethod, build_items_and_relation, build_single_item,
    infer_density_qualifier,
};
use crate::parser::{MeasurementMode, MeasurementParser};
use crate::quantity::{AmountExpr, PlusExtra, Quantity};
use crate::unit::Unit;
use crate::{Field, Ingredient, PARSER_VERSION};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum ModifierKind {
    Raw,
    Prep,
    Alternative,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ModifierPart {
    pub kind: ModifierKind,
    pub value: String,
    pub origins: Vec<Range<usize>>,
}
impl ModifierPart {
    pub(crate) fn raw(value: String) -> Self {
        Self {
            kind: ModifierKind::Raw,
            value,
            origins: vec![],
        }
    }
    pub(crate) fn prep(value: String) -> Self {
        Self {
            kind: ModifierKind::Prep,
            value,
            origins: vec![],
        }
    }
    pub(crate) fn alternative(value: String) -> Self {
        Self {
            kind: ModifierKind::Alternative,
            value,
            origins: vec![],
        }
    }
    pub(crate) fn text(&self) -> &str {
        &self.value
    }
    pub(crate) fn at(mut self, origins: Vec<Range<usize>>) -> Self {
        self.origins = origins;
        self
    }
    pub(crate) fn at_range(self, origin: Range<usize>) -> Self {
        self.at(vec![origin])
    }
}

/// A text view whose bytes retain their original positions. Inserted separators
/// have no origin.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct SourceText {
    pub text: String,
    pub map: Vec<Option<usize>>,
}
impl SourceText {
    pub(crate) fn append(&mut self, text: &str, offset: usize) {
        for (i, ch) in text.char_indices() {
            if ch.is_whitespace() {
                if !self.text.is_empty() && !self.text.ends_with(' ') {
                    self.text.push(' ');
                    self.map.push(Some(offset + i));
                }
            } else {
                self.text.push(ch);
                self.map
                    .extend((0..ch.len_utf8()).map(|j| Some(offset + i + j)));
            }
        }
    }
    pub(crate) fn trim(&mut self) {
        let start = self.text.len() - self.text.trim_start().len();
        let end = self.text.trim_end().len().max(start);
        self.text = self.text[start..end].to_string();
        self.map = self.map[start..end].to_vec();
    }
    pub(crate) fn origins(&self, range: impl Into<Range<usize>>) -> Vec<Range<usize>> {
        ranges(&self.map[range.into()])
    }
}

fn ranges(map: &[Option<usize>]) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = Vec::new();
    for &offset in map.iter().flatten() {
        if let Some(last) = out.last_mut()
            && last.end == offset
        {
            last.end += 1;
        } else {
            out.push(Range {
                start: offset,
                end: offset + 1,
            });
        }
    }
    out
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ParsedIngredient {
    pub name: String,
    pub equivalents: Vec<AmountExpr>,
    pub modifier: Vec<ModifierPart>,
    pub optional: bool,
    pub unresolved_quantity: bool,
    pub sub_recipe_ref: Option<(Option<u32>, SubRecipeRefMethod)>,
    pub source: String,
    pub name_map: Vec<Option<usize>>,
    pub measure_spans: Vec<Range<usize>>,
    /// Separately quantified `"or"` alternative branches (flat, in source order).
    pub alternatives: Vec<ParsedIngredient>,
}

impl ParsedIngredient {
    pub(crate) fn set_name(&mut self, mut text: SourceText) {
        text.trim();
        self.name = text.text;
        self.name_map = text.map;
    }
    pub(crate) fn name_origins(&self, range: Range<usize>) -> Vec<Range<usize>> {
        self.name_map.get(range).map_or_default(ranges)
    }
    /// Remove exactly the selected name bytes, preserving the origins of both
    /// surviving slices. This is the only primitive name-local extraction needs.
    pub(crate) fn remove_name(&mut self, range: impl Into<Range<usize>>) -> Vec<Range<usize>> {
        let range = range.into();
        let origins = self.name_origins(range);
        let left = self.name[..range.start].trim_end();
        let right_raw = &self.name[range.end..];
        let right = right_raw.trim_start();
        let right_start = range.end + right_raw.len() - right.len();
        let mut name = left.to_string();
        let mut map = self.name_map.get(..left.len()).unwrap_or_default().to_vec();
        if !left.is_empty() && !right.is_empty() {
            name.push(' ');
            map.push(None);
        }
        name.push_str(right);
        map.extend_from_slice(self.name_map.get(right_start..).unwrap_or_default());
        self.name = name;
        self.name_map = map;
        origins
    }
    pub(crate) fn extract_name(&mut self, range: impl Into<Range<usize>>, kind: ModifierKind) {
        let range = range.into();
        let value = self.name[range].trim().to_string();
        let origins = self.remove_name(range);
        self.push_modifier(ModifierPart {
            kind,
            value,
            origins,
        });
    }
    pub(crate) fn rebase(&mut self, source: &str, offset: usize) {
        for origin in self.name_map.iter_mut().flatten() {
            *origin += offset;
        }
        for range in self
            .measure_spans
            .iter_mut()
            .chain(self.modifier.iter_mut().flat_map(|p| p.origins.iter_mut()))
        {
            range.start += offset;
            range.end += offset;
        }
        for alt in &mut self.alternatives {
            alt.rebase(source, offset);
        }
        self.source = source.to_string();
    }
    pub(crate) fn ownership(&self) -> Vec<(Range<usize>, Field)> {
        let mut spans: Vec<_> = self
            .measure_spans
            .iter()
            .map(|&r| (r, Field::Amount))
            .collect();
        spans.extend(ranges(&self.name_map).into_iter().map(|r| (r, Field::Name)));
        spans.extend(
            self.modifier
                .iter()
                .flat_map(|p| p.origins.iter().map(|&r| (r, Field::Modifier))),
        );
        for alt in &self.alternatives {
            spans.extend(alt.ownership());
        }
        spans
    }
    pub(crate) fn order_modifiers(&mut self) {
        self.modifier
            .sort_by_key(|p| p.origins.first().map(|r| r.start).unwrap_or(usize::MAX));
        for alt in &mut self.alternatives {
            alt.order_modifiers();
        }
    }
    pub(crate) fn modifier_string(&self) -> Option<String> {
        let mut out = String::new();
        for part in &self.modifier {
            let text = part.text().trim().trim_start_matches(',').trim();
            if text.is_empty() {
                continue;
            }
            if !out.is_empty() {
                out.push_str(if text.starts_with('(') { " " } else { ", " });
            }
            out.push_str(text);
        }
        (!out.is_empty()).then_some(out)
    }
    pub(crate) fn push_modifier(&mut self, part: ModifierPart) {
        if !part.text().trim().is_empty() {
            self.modifier.push(part);
        }
    }
    pub(crate) fn has_alternative_modifier(&self) -> bool {
        self.modifier
            .iter()
            .any(|p| p.kind == ModifierKind::Alternative)
    }
    /// Lower this source-bearing IR into a typed v2 [`Ingredient`].
    pub(crate) fn into_ingredient(self, units: &std::collections::HashSet<String>) -> Ingredient {
        let modifier = super::refine::strip_wrapping_parens(self.modifier_string());
        let divided = detect_divided(&self.modifier, modifier.as_deref());
        let plus_extra = extract_plus_extra(&self.modifier, modifier.as_deref(), units);

        // Structured prep tokens collected from Prep modifier parts (excluding
        // pure "divided" / "to taste" / "as needed" / purpose phrases).
        let prep_tokens: Vec<String> = self
            .modifier
            .iter()
            .filter(|p| p.kind == ModifierKind::Prep)
            .map(|p| p.value.trim().to_string())
            .filter(|t| !t.is_empty() && !is_non_prep_modifier(t))
            .collect();

        let (mut items, mut items_relation) =
            build_items_and_relation(&self.name, &prep_tokens, modifier.as_deref());

        if !self.alternatives.is_empty() {
            if items_relation == ItemsRelation::Compound {
                items = vec![build_single_item(
                    &self.name,
                    &prep_tokens,
                    modifier.as_deref(),
                )];
            }
            for alt in self.alternatives {
                let alt_modifier = super::refine::strip_wrapping_parens(alt.modifier_string());
                let alt_divided = detect_divided(&alt.modifier, alt_modifier.as_deref());
                let alt_plus_extra =
                    extract_plus_extra(&alt.modifier, alt_modifier.as_deref(), units);
                let alt_prep_tokens: Vec<String> = alt
                    .modifier
                    .iter()
                    .filter(|p| p.kind == ModifierKind::Prep)
                    .map(|p| p.value.trim().to_string())
                    .filter(|t| !t.is_empty() && !is_non_prep_modifier(t))
                    .collect();
                let alt_qty =
                    Quantity::from_equivalents(alt.equivalents, alt_divided, alt_plus_extra);
                let alt_qty_opt = alt_qty.is_measured().then_some(alt_qty);
                let (alt_items, alt_relation) =
                    build_items_and_relation(&alt.name, &alt_prep_tokens, alt_modifier.as_deref());
                let branch_items = if alt_relation == ItemsRelation::Compound {
                    vec![build_single_item(
                        &alt.name,
                        &alt_prep_tokens,
                        alt_modifier.as_deref(),
                    )]
                } else {
                    alt_items
                };
                for mut item in branch_items {
                    item.quantity = alt_qty_opt.clone();
                    item.modifier = alt_modifier.clone();
                    items.push(item);
                }
            }
            if items.len() > 1 {
                items_relation = ItemsRelation::Alternate;
            }
        }

        let has_batch_unit = self.equivalents.iter().any(|e| {
            e.terms
                .iter()
                .any(|t| matches!(t.measure.unit(), Unit::Batch))
        });

        let sub_recipe_hint = build_sub_recipe_hint(
            self.sub_recipe_ref,
            has_batch_unit,
            items.first().map_or_default(|i| i.name.as_str()),
        );

        let quantity = Quantity::from_equivalents(self.equivalents, divided, plus_extra);
        let density_qualifier = infer_density_qualifier(
            items.first().map_or_default(|i| i.prep.as_slice()),
            modifier.as_deref(),
        );

        Ingredient {
            parser_version: PARSER_VERSION.to_string(),
            raw: String::new(),
            items,
            items_relation,
            quantity,
            modifier,
            optional: self.optional,
            usage: Default::default(),
            density_qualifier,
            sub_recipe_hint,
            parse_notes: Default::default(),
        }
    }
}

fn is_non_prep_modifier(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    matches!(lower.as_str(), "divided" | "to taste" | "as needed")
        || lower.starts_with("for ")
        || lower.starts_with("to ")
        || lower.starts_with("plus ")
        || lower.starts_with("per ")
}

fn detect_divided(parts: &[ModifierPart], modifier: Option<&str>) -> bool {
    for p in parts {
        let lower = p.value.trim().to_ascii_lowercase();
        if lower == "divided" || lower.starts_with("divided ") {
            return true;
        }
    }
    if let Some(m) = modifier {
        for seg in m.split([',', ';']) {
            let s = seg.trim().to_ascii_lowercase();
            if s == "divided" || s.starts_with("divided ") {
                return true;
            }
        }
    }
    false
}

fn extract_plus_extra(
    parts: &[ModifierPart],
    modifier: Option<&str>,
    units: &std::collections::HashSet<String>,
) -> Option<PlusExtra> {
    // Look for a clause containing `"plus "` (e.g. `"plus more for dusting"`,
    // `"chopped plus more for garnish"`, `"plus 4 teaspoons to garnish"`).
    let candidate = parts
        .iter()
        .find_map(|p| find_plus_clause(&p.value))
        .or_else(|| modifier.and_then(find_plus_clause))?;

    let (amount, purpose) = parse_plus_clause(candidate, units);

    Some(PlusExtra {
        text: candidate.to_string(),
        amount,
        purpose,
    })
}

/// Adjective/filler words that can sit between a `plus_extra` clause's count and
/// its unit (e.g. `"plus an extra sprig"`, `"plus 1 to 2 more tbsp"`).
const EXTRA_FILLER_WORDS: &[&str] = &[
    "extra",
    "more",
    "additional",
    "spare",
    "small",
    "medium",
    "large",
    "fresh",
    "heaping",
    "scant",
    "generous",
];

/// Parse the amount and purpose of a `"plus ..."` clause (the leading `"plus "`
/// is optional).
///
/// Filler adjectives between the count and the unit are skipped, so
/// `"plus an extra sprig to garnish"` reads as `1 sprig`, and `"plus another
/// sprig"` reads as `1 sprig`. Clauses without an explicit count
/// (`"plus more for dusting"`, `"plus extra to serve"`) have no amount.
pub(crate) fn parse_plus_clause(
    clause: &str,
    units: &std::collections::HashSet<String>,
) -> (Option<AmountExpr>, Option<String>) {
    let trimmed = clause.trim();
    let after_plus = match trimmed.get(..5) {
        Some(head) if head.eq_ignore_ascii_case("plus ") => trimmed[5..].trim(),
        _ => trimmed,
    };

    let mp = MeasurementParser::new(units, MeasurementMode::IngredientList);

    // `"another <unit>"` means one more; `"another ½ cup"` / `"another 2 tbsp"`
    // keeps its own explicit count.
    let another_rest = match after_plus.get(..8) {
        Some(head) if head.eq_ignore_ascii_case("another ") => Some(after_plus[8..].trim_start()),
        _ => None,
    };
    let normalized = match another_rest {
        Some(rest)
            if mp
                .parse_amount_expr_list(rest)
                .is_ok_and(|(_, exprs)| !exprs.is_empty()) =>
        {
            rest.to_string()
        }
        Some(rest) => format!("1 {rest}"),
        None => after_plus.to_string(),
    };

    let Ok((rest, exprs)) = mp.parse_amount_expr_list(&normalized) else {
        return (None, extract_extra_purpose(&normalized));
    };
    let Some(first) = exprs.into_iter().next() else {
        return (None, extract_extra_purpose(&normalized));
    };

    // A bare count followed by filler (`"an extra sprig"` -> `1 whole` +
    // `"extra sprig"`): drop the filler and re-read so the unit is recovered.
    // If the remainder after fillers already starts with its own quantity
    // (`"an extra 2 tbsp"`), use that quantity directly instead of prefixing.
    let all_whole = first
        .terms
        .iter()
        .all(|t| t.per_unit.is_none() && t.measure.unit().normalize() == Unit::Whole);
    let stripped = strip_leading_fillers(rest.trim_start());
    if all_whole && stripped.len() < rest.trim_start().len() && !stripped.is_empty() {
        if let Ok((direct_rest, direct_exprs)) = mp.parse_amount_expr_list(stripped)
            && let Some(direct_first) = direct_exprs.into_iter().next()
        {
            return (
                Some(direct_first),
                extract_extra_purpose(direct_rest.trim()),
            );
        }
        let count = normalized[..normalized.len() - rest.len()].trim_end();
        let count = if count.eq_ignore_ascii_case("a") || count.eq_ignore_ascii_case("an") {
            "1"
        } else {
            count
        };
        let retry = format!("{count} {stripped}");
        if let Ok((retry_rest, retry_exprs)) = mp.parse_amount_expr_list(&retry)
            && let Some(retry_first) = retry_exprs.into_iter().next()
        {
            return (Some(retry_first), extract_extra_purpose(retry_rest.trim()));
        }
    }

    (Some(first), extract_extra_purpose(rest.trim()))
}

fn strip_leading_fillers(text: &str) -> &str {
    let mut rest = text.trim_start();
    loop {
        let word_end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let word = rest[..word_end].trim_matches(|c: char| !c.is_alphanumeric());
        if word.is_empty()
            || !EXTRA_FILLER_WORDS
                .iter()
                .any(|f| f.eq_ignore_ascii_case(word))
        {
            return rest;
        }
        rest = rest[word_end..].trim_start();
    }
}

fn find_plus_clause(text: &str) -> Option<&str> {
    let lower = text.to_ascii_lowercase();
    if lower.starts_with("plus ") {
        return Some(text.trim());
    }
    let idx = lower.find(" plus ")?;
    Some(text[idx + 1..].trim())
}

fn extract_extra_purpose(tail: &str) -> Option<String> {
    let lower = tail.to_ascii_lowercase();
    for marker in ["for ", "to ", "as needed", "if needed"] {
        if let Some(pos) = lower.find(marker) {
            let phrase = tail[pos..].trim();
            if !phrase.is_empty() {
                return Some(phrase.to_string());
            }
        }
    }
    None
}

fn build_sub_recipe_hint(
    explicit_ref: Option<(Option<u32>, SubRecipeRefMethod)>,
    has_batch_unit: bool,
    primary_title: &str,
) -> Option<SubRecipeHint> {
    let title = primary_title.trim();
    if title.is_empty() {
        return None;
    }
    if let Some((page, method)) = explicit_ref {
        return Some(SubRecipeHint {
            referenced_title: title.to_string(),
            page,
            method,
        });
    }
    if has_batch_unit {
        return Some(SubRecipeHint {
            referenced_title: title.to_string(),
            page: None,
            method: SubRecipeRefMethod::BatchUnit,
        });
    }
    None
}
