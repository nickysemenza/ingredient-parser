//! Turn chunk answers into the book tree: merge recipes cut across chunks,
//! attach variations, demote phantoms, bind photos, and group items into
//! chapters from the table of contents.

use std::collections::{BTreeSet, HashSet};

use crate::contract::{ChunkItem, Kind, Lowered, Text};
use crate::crosscheck::titles_match;
use crate::epub::nav::Nav;
use crate::lines::BookLines;
use crate::model::{
    Chapter, Essay, ImageRef, IngredientLine, Item, Note, Recipe, RecipeMeta, Section, Span, Step,
    Technique,
};
use crate::parse::LineParser;
use crate::run::ChunkResult;

/// Lines above a title within which an unclaimed image is the item's hero.
const HERO_REACH: usize = 6;
/// Lines after an image within which a figure line is its caption.
const CAPTION_REACH: usize = 3;

/// An item after cross-chunk merging, before conversion.
#[derive(Debug, Clone)]
struct Merged {
    item: ChunkItem,
    /// Ingredient-less variations folded into this item as labelled notes.
    variation_notes: Vec<(String, Vec<Text>)>,
}

/// The tree plus captioned photos that no item's span covered; the reference
/// pass places those by what their caption names.
pub struct Assembled {
    pub chapters: Vec<Chapter>,
    pub orphan_photos: Vec<ImageRef>,
}

pub fn assemble(
    book: &BookLines,
    nav: &Nav,
    results: &[ChunkResult],
    phantoms: &[String],
    parser: &LineParser,
) -> Assembled {
    let mut merged: Vec<Merged> = Vec::new();
    let mut ignored: BTreeSet<usize> = BTreeSet::new();
    let mut chapter_headings: BTreeSet<usize> = BTreeSet::new();
    let mut previous_chunk_ok = false;

    for result in results {
        let Some(lowered) = &result.lowered else {
            previous_chunk_ok = false;
            continue;
        };
        collect_outside(lowered, &mut ignored, &mut chapter_headings);
        for (index, item) in lowered.items.iter().enumerate() {
            let mut item = item.clone();
            drop_table_header_ingredients(&mut item);
            if item.kind == Kind::Recipe && strip_variation_label(&item.title) != item.title.trim()
            {
                // The book's own marker outranks the model's kind.
                item.kind = Kind::Variation;
            }
            if item.continues
                && index == 0
                && previous_chunk_ok
                && let Some(last) = merged.last_mut().filter(|m| continues_into(&m.item, &item))
            {
                merge_into(&mut last.item, item);
                if !matches!(last.item.kind, Kind::Recipe | Kind::Variation)
                    && last.item.ingredient_count() > 0
                {
                    // The headnote half was read as an essay because its
                    // ingredients sat in the next chunk.
                    last.item.kind = Kind::Recipe;
                }
                continue;
            }
            item.title = crate::crosscheck::strip_photo_pointers(&item.title);
            if let Some((section, recipe)) = split_group_heading(book, &item) {
                merged.push(Merged {
                    item: section,
                    variation_notes: Vec::new(),
                });
                item = recipe;
            }
            if is_formula_table(book, &item) {
                // A baker's formula printed for comparison, with no method:
                // kept as prose, not offered as a recipe.
                item.kind = Kind::Essay;
            }
            if matches!(item.kind, Kind::Recipe | Kind::Variation) && ingredients_are_prose(&item) {
                // A recipe told in paragraphs ("For four, you need a pound of
                // gizzards…") has no ingredient list to import; keep it as a
                // technique with the paragraphs as its steps.
                item = prose_recipe_to_technique(item);
            }
            if item.continues && item.kind == Kind::Recipe && item.ingredient_count() == 0 {
                // Nothing to continue into and no ingredient list of its own:
                // the hint named a sidebar, not a recipe.
                item.kind = if item.step_count() > 0 {
                    Kind::Technique
                } else {
                    Kind::Essay
                };
            }
            match item.kind {
                Kind::Variation if item.ingredient_count() == 0 => {
                    let parent = parent_index(&merged, &item);
                    match parent {
                        Some(p) => {
                            let mut text = item.description.clone();
                            text.extend(item.notes.iter().cloned());
                            text.extend(item.sections.iter().flat_map(|s| s.steps.iter().cloned()));
                            text.sort_by_key(|t| t.line);
                            merged[p].variation_notes.push((item.title.clone(), text));
                            merged[p].item.last = merged[p].item.last.max(item.last);
                        }
                        None => merged.push(Merged {
                            item,
                            variation_notes: Vec::new(),
                        }),
                    }
                }
                Kind::Variation => {
                    let mut item = item;
                    item.title = strip_variation_label(&item.title);
                    merged.push(Merged {
                        item,
                        variation_notes: Vec::new(),
                    });
                }
                _ => merged.push(Merged {
                    item,
                    variation_notes: Vec::new(),
                }),
            }
        }
        previous_chunk_ok = true;
    }

    merge_nav_titled_essays(book, nav, &mut merged);

    // Spans, in book order; every item owns its lines up to the next item.
    let mut spans: Vec<Span> = merged
        .iter()
        .map(|m| {
            // The page is read at the title, not at a photo pulled in above it.
            let anchor = m.item.title_lines.first().copied().unwrap_or(m.item.first);
            Span {
                start: m.item.first,
                end: m.item.last + 1,
                doc_path: book.doc_path(m.item.first).to_string(),
                page: book.lines.get(anchor).and_then(|l| l.page.clone()),
            }
        })
        .collect();
    let title_lines: Vec<Option<usize>> = merged
        .iter()
        .map(|m| m.item.title_lines.first().copied())
        .collect();
    let parents: Vec<Option<usize>> = merged
        .iter()
        .map(|m| {
            (m.item.kind == Kind::Variation)
                .then(|| parent_index(&merged, &m.item))
                .flatten()
        })
        .collect();
    let ids: Vec<String> = merged
        .iter()
        .map(|m| {
            book.lines
                .get(m.item.title_lines.first().copied().unwrap_or(m.item.first))
                .map_or_default(|l| l.id())
        })
        .collect();
    let photos = bind_photos(book, &spans, &title_lines, &merged);
    let claimed: HashSet<&str> = photos.iter().flatten().map(|p| p.path.as_str()).collect();
    let orphan_photos: Vec<ImageRef> = book
        .lines
        .iter()
        .filter(|l| l.clean.in_figure && (!l.clean.links.is_empty() || !l.text().is_empty()))
        .flat_map(|l| l.clean.images.iter().map(move |img| (l.idx, img)))
        .filter(|(_, img)| !claimed.contains(img.path.as_str()))
        .map(|(line, img)| {
            let mut img = img.clone();
            img.line = Some(line);
            img.caption = caption_for(book, line);
            img
        })
        .collect();
    for (span, photos) in spans.iter_mut().zip(&photos) {
        for p in photos {
            if let Some(line) = p.line {
                span.start = span.start.min(line);
            }
        }
    }

    let mut items: Vec<Item> = Vec::new();
    for (i, m) in merged.into_iter().enumerate() {
        let is_phantom = m.item.kind == Kind::Recipe
            && phantoms.iter().any(|p| titles_match(p, &m.item.title))
            && m.item.ingredient_count() <= 3
            && m.item.step_count() == 0;
        let kind = if is_phantom { Kind::Essay } else { m.item.kind };
        let id = ids[i].clone();
        let span = spans[i].clone();
        let photos = photos[i].clone();
        let item = m.item;
        match kind {
            Kind::Recipe | Kind::Variation => {
                let mut notes: Vec<Note> = item.notes.iter().map(note_from).collect();
                for (label, text) in m.variation_notes {
                    for t in text {
                        notes.push(Note {
                            label: Some(label.clone()),
                            text: t.text,
                            line: t.line,
                            refs: Vec::new(),
                        });
                    }
                }
                notes.sort_by_key(|n| n.line);
                items.push(Item::Recipe(Box::new(Recipe {
                    id,
                    title: item.title,
                    name: String::new(),
                    meta: RecipeMeta {
                        description: item.description.into_iter().map(|t| t.text).collect(),
                        recipe_yield: item.recipe_yield,
                        times: item.times,
                        equipment: item.equipment.into_iter().map(|t| t.text).collect(),
                        category: item.category.map(|t| t.text),
                        page: item.page.map(|t| t.text).or_else(|| span.page.clone()),
                    },
                    sections: item
                        .sections
                        .into_iter()
                        .map(|s| Section {
                            name: s.name,
                            ingredients: s
                                .ingredients
                                .into_iter()
                                .map(|t| {
                                    let (parsed, confidence) = parser.parse(&t.text);
                                    IngredientLine {
                                        raw: t.text,
                                        line: t.line,
                                        parsed,
                                        confidence,
                                        refs: Vec::new(),
                                    }
                                })
                                .collect(),
                            steps: s.steps.into_iter().map(step_from).collect(),
                        })
                        .collect(),
                    photos,
                    notes,
                    variant_of: parents[i].and_then(|p| ids.get(p).cloned()),
                    span,
                })));
            }
            Kind::Technique => items.push(Item::Technique(Technique {
                id,
                title: item.title,
                name: String::new(),
                description: item
                    .description
                    .into_iter()
                    .chain(item.notes)
                    .map(|t| t.text)
                    .collect(),
                steps: item
                    .sections
                    .into_iter()
                    .flat_map(|s| s.steps)
                    .map(step_from)
                    .collect(),
                photos,
                span,
            })),
            Kind::Essay => {
                let mut text: Vec<Text> = item.description;
                text.extend(item.notes);
                text.extend(item.equipment);
                text.extend(
                    item.sections
                        .into_iter()
                        .flat_map(|s| s.ingredients.into_iter().chain(s.steps)),
                );
                text.sort_by_key(|t| t.line);
                items.push(Item::Essay(Essay {
                    id,
                    title: item.title,
                    name: String::new(),
                    text: text.into_iter().map(|t| t.text).collect(),
                    photos,
                    span,
                }));
            }
        }
    }
    Assembled {
        chapters: into_chapters(book, nav, items, &ignored, &chapter_headings),
        orphan_photos,
    }
}

fn collect_outside(
    lowered: &Lowered,
    ignored: &mut BTreeSet<usize>,
    headings: &mut BTreeSet<usize>,
) {
    ignored.extend(lowered.ignored.iter().copied());
    headings.extend(lowered.chapter_headings.iter().copied());
}

fn note_from(t: &Text) -> Note {
    let (label, text) = split_note_label(&t.text);
    Note {
        label,
        text,
        line: t.line,
        refs: Vec::new(),
    }
}

fn step_from(t: Text) -> Step {
    Step {
        text: strip_step_number(&t.text),
        line: t.line,
        refs: Vec::new(),
    }
}

/// Strip a leading step number (`1. `, `1.Heat`, `2) `, `12)Stir`) when
/// followed by prose (a letter, or opening quote/parenthesis + letter), so
/// rendered `<ol>` lists do not double-number steps (`1. 1.Heat`).
///
/// Decimal measurements (`1.5 tbsp oil`, `2.5 hours`, `3.25 cm`) are left
/// intact because the period is followed by a digit rather than prose.
pub fn strip_step_number(text: &str) -> String {
    let trimmed = text.trim_start();
    let digits_len = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits_len == 0 || digits_len > 3 {
        return text.to_string();
    }
    let after_digits = &trimmed[digits_len..];
    let Some(after_delim) = after_digits
        .strip_prefix('.')
        .or_else(|| after_digits.strip_prefix(')'))
    else {
        return text.to_string();
    };
    let rest = after_delim.trim_start();
    let mut chars = rest.chars();
    let starts_prose = match chars.next() {
        Some(c) if c.is_alphabetic() => true,
        Some('"' | '\'' | '“' | '‘' | '(' | '[' | '«' | '„') => chars
            .find(|c| !matches!(c, '"' | '\'' | '“' | '‘' | '(' | '[' | '«' | '„'))
            .is_some_and(char::is_alphabetic),
        _ => false,
    };
    if starts_prose {
        rest.to_string()
    } else {
        text.to_string()
    }
}

/// `Variation Polenta with Fresh Corn` → `Polenta with Fresh Corn`. The word
/// is the book's marker for the item's kind, not part of its name.
pub fn strip_variation_label(title: &str) -> String {
    let trimmed = title.trim();
    for label in ["variations:", "variation:", "variations", "variation"] {
        let boundary = trimmed
            .get(label.len()..)
            .and_then(|r| r.chars().next())
            .is_some_and(|c| !c.is_alphanumeric());
        if trimmed.len() > label.len()
            && boundary
            && trimmed[..label.len()].eq_ignore_ascii_case(label)
        {
            let rest = trimmed[label.len()..]
                .trim_start_matches([' ', ':', '-', '–', '—'])
                .trim();
            if !rest.is_empty() {
                return rest.to_string();
            }
        }
    }
    trimmed.to_string()
}

/// `DO AHEAD Mushrooms can be…` → (`DO AHEAD`, `Mushrooms can be…`). A label
/// is up to three leading all-caps words followed by more text.
pub fn split_note_label(text: &str) -> (Option<String>, String) {
    let words: Vec<&str> = text.split(' ').collect();
    let caps = words
        .iter()
        .take(3)
        .take_while(|w| {
            let letters: Vec<char> = w.chars().filter(|c| c.is_alphabetic()).collect();
            letters.len() >= 2
                && letters.iter().all(|c| c.is_uppercase())
                && w.trim_end_matches(':')
                    .chars()
                    .all(|c| c.is_alphabetic() || c == '-')
        })
        .count();
    let rest_is_prose = words
        .get(caps)
        .is_some_and(|w| w.chars().next().is_some_and(char::is_alphabetic));
    if caps == 0 || caps == words.len() || !rest_is_prose {
        return (None, text.to_string());
    }
    let label = words[..caps].join(" ").trim_end_matches(':').to_string();
    (Some(label), words[caps..].join(" "))
}

/// `<h1>Doughnuts</h1>` + two paragraphs + `<h2>Sugared Doughnuts</h2>` +
/// ingredients: the model titled the recipe by the section heading. The
/// heading one level down (or, without headings, the last title-like line
/// before the ingredients), sitting between the title and the first
/// ingredient with only description lines before it, is the recipe's real
/// title; the higher heading becomes an essay over those paragraphs.
fn split_group_heading(book: &BookLines, item: &ChunkItem) -> Option<(ChunkItem, ChunkItem)> {
    if item.kind != Kind::Recipe || item.continues {
        return None;
    }
    let &title = item.title_lines.first()?;
    let first_ingredient = item
        .sections
        .iter()
        .flat_map(|s| s.ingredients.iter().map(|t| t.line))
        .min()?;
    let named: HashSet<usize> = item
        .sections
        .iter()
        .flat_map(|s| s.name_lines.iter().copied())
        .collect();
    let described: HashSet<usize> = item.description.iter().map(|t| t.line).collect();
    let sub = match book.lines.get(title)?.clean.heading {
        // A heading one level down.
        Some(level) => (title + 1..first_ingredient).find(|&i| {
            book.lines.get(i).and_then(|l| l.clean.heading) == Some(level + 1)
                && !named.contains(&i)
        })?,
        // No headings ("my favorite bar is a baked potato bar" over prose,
        // then "Baked Potato Bar"): the last title-like line before the
        // ingredients, with at least one paragraph between it and the title.
        // Upper-case lines are subtitles or labels, never the real title;
        // neither is a quoted sentence from the headnote.
        None => (title + 2..first_ingredient).rev().find(|&i| {
            book.title_like(i)
                && !named.contains(&i)
                && described.contains(&(i - 1))
                && book.text(i).split_whitespace().count() >= 2
                && book.text(i).chars().any(|c| c.is_lowercase())
                && !crate::validate::is_label(book.text(i))
                && !crate::validate::is_prose(book.text(i))
        })?,
    };
    if !(title + 1..sub).all(|i| described.contains(&i)) {
        return None;
    }
    let mut section = ChunkItem {
        kind: Kind::Essay,
        title: book.text(title).to_string(),
        title_lines: vec![title],
        continues: false,
        variation_of: Vec::new(),
        description: item
            .description
            .iter()
            .filter(|t| t.line < sub)
            .cloned()
            .collect(),
        recipe_yield: None,
        times: None,
        equipment: Vec::new(),
        category: None,
        page: None,
        sections: Vec::new(),
        notes: Vec::new(),
        photos: Vec::new(),
        first: title,
        last: sub - 1,
    };
    section.last = section
        .description
        .iter()
        .map(|t| t.line)
        .max()
        .unwrap_or(title)
        .max(title);
    let mut recipe = item.clone();
    recipe.title = book.text(sub).to_string();
    recipe.title_lines = vec![sub];
    recipe.description.retain(|t| t.line > sub);
    recipe.first = sub;
    Some((section, recipe))
}

/// A rendered table header row (`FLOUR | BAKER’S % | WEIGHT`) stays in the
/// chunk so the model reads the table's columns, but it names no food: when
/// the model files it under ingredients, it is dropped.
fn drop_table_header_ingredients(item: &mut ChunkItem) {
    for section in &mut item.sections {
        section
            .ingredients
            .retain(|t| !ingredient::is_table_header_line(&t.text));
    }
}

/// Every ingredient line is a sentence.
fn ingredients_are_prose(item: &ChunkItem) -> bool {
    item.ingredient_count() > 0
        && item
            .sections
            .iter()
            .flat_map(|s| s.ingredients.iter())
            .all(|t| {
                let text = t.text.trim();
                text.len() > 160 || (text.len() > 100 && text.ends_with('.'))
            })
}

/// The paragraphs become steps, in line order.
fn prose_recipe_to_technique(mut item: ChunkItem) -> ChunkItem {
    let mut steps: Vec<Text> = Vec::new();
    for section in &mut item.sections {
        steps.append(&mut section.ingredients);
        steps.append(&mut section.steps);
    }
    steps.sort_by_key(|t| t.line);
    item.sections = vec![crate::contract::ChunkSection {
        name: None,
        name_lines: Vec::new(),
        ingredients: Vec::new(),
        steps,
    }];
    item.kind = Kind::Technique;
    item
}

/// A recipe with at most a couple of explanatory paragraphs, no yield, and
/// only table rows as ingredients is a formula listed for comparison, not
/// something to cook from.
fn is_formula_table(book: &BookLines, item: &ChunkItem) -> bool {
    // A formula printed as a variation of a base recipe is still a formula.
    matches!(item.kind, Kind::Recipe | Kind::Variation)
        && !item.continues
        && item.step_count() <= 2
        && item.recipe_yield.is_none()
        && item.ingredient_count() > 0
        && item
            .sections
            .iter()
            .flat_map(|s| s.ingredients.iter())
            .all(|t| {
                book.lines
                    .get(t.line)
                    .is_some_and(|l| l.clean.is_table_row())
            })
}

/// The recipe a variation belongs to: the one whose title line it names,
/// else the nearest preceding recipe.
fn parent_index(merged: &[Merged], item: &ChunkItem) -> Option<usize> {
    if let Some(&line) = item.variation_of.first()
        && let Some(p) = merged
            .iter()
            .rposition(|m| m.item.title_lines.contains(&line))
    {
        return Some(p);
    }
    merged.iter().rposition(|m| m.item.kind == Kind::Recipe)
}

/// The contents list a title as a recipe, the model read it as an essay
/// (its headnote), and the very next item, titled by a line the contents do
/// not know (a sidebar heading like "TO CORKSCREW A LEG of LAMB"), holds the
/// ingredients: one recipe, titled as the contents say. Only when the
/// contents name enough recipes to be trusted.
fn merge_nav_titled_essays(book: &BookLines, nav: &Nav, merged: &mut Vec<Merged>) {
    let nav_lines: HashSet<usize> = crate::crosscheck::nav_recipe_titles(book, nav)
        .into_iter()
        .map(|(_, line)| line)
        .collect();
    let nav_usable = nav_lines.len() >= crate::crosscheck::MIN_NAV_TITLES;
    let mut i = 0;
    while i + 1 < merged.len() {
        let (a, b) = (&merged[i].item, &merged[i + 1].item);
        let a_title = a.title_lines.first().copied();
        let b_title = b.title_lines.first().copied();
        // Either the contents vouch for the essay's title, or the essay is a
        // headnote-sized stub and the recipe's title is an imperative
        // technique heading ("TO CORKSCREW A LEG of LAMB"), the sidebar a
        // recipe is printed with.
        let contents_vouch = nav_usable
            && a_title.is_some_and(|l| nav_lines.contains(&l))
            && b_title.is_some_and(|l| !nav_lines.contains(&l));
        let sidebar_titled = a.description.len() <= 5
            && a.step_count() == 0
            && is_imperative_heading(&b.title)
            && !is_imperative_heading(&a.title);
        let joins = matches!(a.kind, Kind::Essay | Kind::Technique)
            && b.kind == Kind::Recipe
            && !b.continues
            && b.ingredient_count() > 0
            && b_title.is_some_and(|l| {
                book.lines
                    .get(l)
                    .is_some_and(|line| line.clean.heading.is_none())
            })
            && b.first == a.last + 1
            && (contents_vouch || sidebar_titled);
        if !joins {
            i += 1;
            continue;
        }
        let Merged {
            item: mut sidebar,
            variation_notes,
        } = merged.remove(i + 1);
        let target = &mut merged[i];
        // The sidebar heading reads as part of the headnote.
        if let Some(line) = b_title {
            sidebar.description.insert(
                0,
                Text {
                    line,
                    text: sidebar.title.clone(),
                },
            );
        }
        sidebar.continues = true;
        merge_into(&mut target.item, sidebar);
        target.item.kind = Kind::Recipe;
        target.variation_notes.extend(variation_notes);
        i += 1;
    }
}

/// `TO CORKSCREW A LEG of LAMB`, `HOW TO LINE A LOAF PAN`: a technique
/// heading, never the name of a dish.
fn is_imperative_heading(title: &str) -> bool {
    let lower = title.trim().to_ascii_lowercase();
    lower.starts_with("to ") || lower.starts_with("how to ")
}

/// Whether the first, untitled item of a chunk continues `last`: any recipe
/// or variation (the model's kind for a titled recipe with a subtitle), or
/// an essay or technique whose title the continuation hint names, which is
/// the headnote half of a recipe cut before its ingredient list.
fn continues_into(last: &ChunkItem, continuation: &ChunkItem) -> bool {
    matches!(last.kind, Kind::Recipe | Kind::Variation)
        || crate::crosscheck::titles_match(&last.title, &continuation.title)
}

/// Fold a continuation into the recipe it continues: unnamed sections merge
/// into the main one, named sections append, everything else concatenates.
fn merge_into(target: &mut ChunkItem, continuation: ChunkItem) {
    for section in continuation.sections {
        match section.name {
            None if let Some(main) = target.sections.iter_mut().find(|s| s.name.is_none()) => {
                main.ingredients.extend(section.ingredients);
                main.steps.extend(section.steps);
            }
            _ => target.sections.push(section),
        }
    }
    target.description.extend(continuation.description);
    target.notes.extend(continuation.notes);
    target.equipment.extend(continuation.equipment);
    target.photos.extend(continuation.photos);
    if target.recipe_yield.is_none() {
        target.recipe_yield = continuation.recipe_yield;
    }
    if target.times.is_none() {
        target.times = continuation.times;
    }
    if target.category.is_none() {
        target.category = continuation.category;
    }
    if target.page.is_none() {
        target.page = continuation.page;
    }
    target.last = target.last.max(continuation.last);
}

/// Images inside each span, plus an unclaimed image just above the title as
/// the hero (first).
fn bind_photos(
    book: &BookLines,
    spans: &[Span],
    title_lines: &[Option<usize>],
    merged: &[Merged],
) -> Vec<Vec<ImageRef>> {
    let owner = |line: usize| spans.iter().position(|s| s.contains(line));
    let mut out = Vec::with_capacity(spans.len());
    for (i, span) in spans.iter().enumerate() {
        let mut photos: Vec<ImageRef> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut push = |line: usize, photos: &mut Vec<ImageRef>| {
            if let Some(l) = book.lines.get(line) {
                for img in &l.clean.images {
                    if seen.insert(img.path.clone()) {
                        let mut img = img.clone();
                        img.line = Some(line);
                        img.caption = caption_for(book, line);
                        photos.push(img);
                    }
                }
            }
        };
        // Hero: nearest image above the title not owned by another item.
        let title = title_lines[i].unwrap_or(span.start);
        for line in (title.saturating_sub(HERO_REACH)..title).rev() {
            if owner(line).is_some_and(|o| o != i) {
                break;
            }
            if let Some(l) = book.lines.get(line)
                && !l.clean.images.is_empty()
            {
                // A captioned figure with a link shows some other recipe; the
                // reference pass will hand it to that recipe.
                if !l.clean.in_figure || l.clean.links.is_empty() {
                    push(line, &mut photos);
                }
                break;
            }
        }
        for line in span.start..span.end {
            push(line, &mut photos);
        }
        // Captions the model assigned to this item pull their images in too.
        for &line in &merged[i].item.photos {
            for l in line.saturating_sub(CAPTION_REACH)..=line {
                push(l, &mut photos);
            }
        }
        out.push(photos);
    }
    out
}

pub(crate) fn caption_line_for(book: &BookLines, image_line: usize) -> Option<(usize, &str)> {
    (image_line..=(image_line + CAPTION_REACH).min(book.len().saturating_sub(1)))
        .filter_map(|l| book.lines.get(l).map(|line| (l, line)))
        .find(|(_, l)| l.clean.in_figure && !l.text().is_empty())
        .map(|(idx, l)| (idx, l.text()))
}

fn caption_for(book: &BookLines, image_line: usize) -> Option<String> {
    caption_line_for(book, image_line).map(|(_, text)| text.to_string())
}

/// Group items into chapters from depth-1 nav entries. Items before the first
/// entry form a leading untitled chapter. Without a nav, each spine document
/// with items is a chapter.
fn into_chapters(
    book: &BookLines,
    nav: &Nav,
    items: Vec<Item>,
    ignored: &BTreeSet<usize>,
    headings: &BTreeSet<usize>,
) -> Vec<Chapter> {
    let mut starts: Vec<(Option<String>, usize)> =
        crate::crosscheck::nav_chapter_entries(book, nav)
            .into_iter()
            .map(|(label, line)| (Some(label), line))
            .collect();
    if starts.is_empty() {
        for doc in &book.docs {
            let has_item = items.iter().any(|i| {
                doc.first_line <= i.span().start && i.span().start < doc.first_line + doc.len
            });
            if has_item {
                let title = (doc.first_line..doc.first_line + doc.len)
                    .find(|&l| headings.contains(&l) || book.lines[l].clean.heading.is_some())
                    .map(|l| book.text(l).to_string());
                starts.push((title, doc.first_line));
            }
        }
    }
    starts.sort_by_key(|(_, line)| *line);
    starts.dedup_by_key(|(_, line)| *line);
    if starts
        .first()
        .is_none_or(|(_, line)| *line > items.first().map(|i| i.span().start).unwrap_or(0))
    {
        starts.insert(0, (None, 0));
    }
    let mut chapters: Vec<Chapter> = starts
        .iter()
        .enumerate()
        .map(|(i, (title, line))| {
            let end = starts.get(i + 1).map(|(_, l)| *l).unwrap_or(book.len());
            Chapter {
                id: format!("ch{i:02}"),
                title: title.clone(),
                span: Span {
                    start: *line,
                    end,
                    doc_path: book.doc_path(*line).to_string(),
                    page: book.lines.get(*line).and_then(|l| l.page.clone()),
                },
                intro: Vec::new(),
                items: Vec::new(),
            }
        })
        .collect();
    for item in items {
        let start = item.span().start;
        let index = chapters
            .iter()
            .rposition(|c| c.span.start <= start)
            .unwrap_or(0);
        chapters[index].items.push(item);
    }
    for chapter in &mut chapters {
        let first_item = chapter
            .items
            .first()
            .map(|i| i.span().start)
            .unwrap_or(chapter.span.end);
        chapter.intro = (chapter.span.start..first_item)
            .filter(|l| ignored.contains(l) && !headings.contains(l))
            .map(|l| book.text(l).to_string())
            .filter(|t| !t.is_empty())
            .collect();
    }
    chapters.retain(|c| !c.items.is_empty() || c.title.is_some());
    chapters
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    #[rstest]
    #[case("Variation POLENTA with FRESH CORN", "POLENTA with FRESH CORN")]
    #[case("VARIATION: Brown Butter", "Brown Butter")]
    #[case("Variations", "Variations")]
    #[case("Polenta", "Polenta")]
    fn variation_labels(#[case] title: &str, #[case] expected: &str) {
        assert_eq!(strip_variation_label(title), expected);
    }

    #[rstest]
    #[case(
        "DO AHEAD Mushrooms can be roasted ahead.",
        Some("DO AHEAD"),
        "Mushrooms can be roasted ahead."
    )]
    #[case("NOTE: Any mushroom works.", Some("NOTE"), "Any mushroom works.")]
    #[case("Wine: Merlot delle Venezie", None, "Wine: Merlot delle Venezie")]
    #[case("SERVES 4", None, "SERVES 4")]
    #[case("A plain note.", None, "A plain note.")]
    fn note_labels(#[case] text: &str, #[case] label: Option<&str>, #[case] rest: &str) {
        let (l, t) = split_note_label(text);
        assert_eq!(l.as_deref(), label);
        assert_eq!(t, rest);
    }

    #[rstest]
    #[case("1.Heat the grill to high.", "Heat the grill to high.")]
    #[case("1. Heat the grill to high.", "Heat the grill to high.")]
    #[case("12. Simmer for 20 minutes.", "Simmer for 20 minutes.")]
    #[case("  3) Whisk until frothy.", "Whisk until frothy.")]
    #[case("2)Stir continuously.", "Stir continuously.")]
    #[case(
        "1.(Optional) Toast the spices first.",
        "(Optional) Toast the spices first."
    )]
    #[case("1. \"Low and slow\" is the key.", "\"Low and slow\" is the key.")]
    #[case("1.“Wake” the spices gently.", "“Wake” the spices gently.")]
    #[case("1. Épluchez les pommes.", "Épluchez les pommes.")]
    #[case(
        "1.5 tbsp oil should be heated first.",
        "1.5 tbsp oil should be heated first."
    )]
    #[case("2.5 hours later, remove the lid.", "2.5 hours later, remove the lid.")]
    #[case("3.25 cm thick slices work best.", "3.25 cm thick slices work best.")]
    #[case(
        "1984. The bakery opened its doors.",
        "1984. The bakery opened its doors."
    )]
    #[case("1.", "1.")]
    #[case("Heat the grill to high.", "Heat the grill to high.")]
    fn step_numbers_strip_without_corrupting_decimals(#[case] input: &str, #[case] expected: &str) {
        assert_eq!(strip_step_number(input), expected);
    }

    #[test]
    fn table_header_rows_are_not_ingredients() {
        use crate::chunk::{Boundary, Chunk};
        use crate::epub::open::SpineDoc;
        use serde_json::json;

        let doc = SpineDoc {
            index: 0,
            path: "c.xhtml".into(),
            xhtml: "<html><body><p>Country Loaf</p><table>\
                <tr><td>FLOUR</td><td>BAKER\u{2019}S %</td><td>WEIGHT</td></tr>\
                <tr><td>WATER</td><td>85</td><td>850 g</td></tr>\
                <tr><td>ADDITIONS</td><td>BAKER\u{2019}S %</td><td>WEIGHT</td></tr>\
                <tr><td>FINE SEA SALT</td><td>2.5</td><td>25 g</td></tr>\
                </table><p>Mix and bake.</p></body></html>"
                .into(),
        };
        let book = BookLines::build(&[doc], &Nav::default());
        let texts: Vec<&str> = (0..book.len()).map(|i| book.text(i)).collect();
        assert_eq!(
            texts,
            [
                "Country Loaf",
                "FLOUR | BAKER\u{2019}S % | WEIGHT",
                "WATER (850 g) | BAKER\u{2019}S %: 85%",
                "ADDITIONS | BAKER\u{2019}S % | WEIGHT",
                "FINE SEA SALT (25 g) | BAKER\u{2019}S %: 2.5%",
                "Mix and bake.",
            ]
        );
        let chunk = Chunk {
            id: "k000".into(),
            index: 0,
            start: 0,
            end: book.len(),
            chars: 0,
            title_hint: None,
            boundary: Boundary::Start,
        };
        let payload =
            json!({"items":[{"title":[0],"sections":[{"ingredients":[1,2,3,4],"steps":[5]}]}]});
        let lowered = crate::contract::lower(&chunk, &book, payload).unwrap();
        let mut item = lowered.items[0].clone();
        drop_table_header_ingredients(&mut item);
        let kept: Vec<usize> = item.sections[0]
            .ingredients
            .iter()
            .map(|t| t.line)
            .collect();
        assert_eq!(kept, [2, 4]);
    }

    #[test]
    fn bullet_split_recipe_is_not_demoted_as_formula_table() {
        use crate::chunk::{Boundary, Chunk};
        use crate::epub::open::SpineDoc;
        use serde_json::json;

        let doc = SpineDoc {
            index: 0,
            path: "c.xhtml".into(),
            xhtml: "<html><body>\
                <h3>Salade de Figues</h3>\
                <p>• 1 tbsp butter • 1 red onion, thinly sliced • 7 oz chicken livers • 2/3 cup walnuts</p>\
                <p>Sauté the onion and livers in butter, then toss with walnuts.</p>\
                </body></html>"
                .into(),
        };
        let book = BookLines::build(&[doc], &Nav::default());
        let chunk = Chunk {
            id: "k000".into(),
            index: 0,
            start: 0,
            end: book.len(),
            chars: 0,
            title_hint: None,
            boundary: Boundary::Start,
        };
        let payload =
            json!({"items":[{"title":[0],"sections":[{"ingredients":[1,2,3,4],"steps":[5]}]}]});
        let lowered = crate::contract::lower(&chunk, &book, payload).unwrap();
        assert!(!is_formula_table(&book, &lowered.items[0]));

        // Contrast with an actual formula table (tr rows, no yield, <= 2 steps).
        let table_doc = SpineDoc {
            index: 0,
            path: "t.xhtml".into(),
            xhtml: "<html><body>\
                <h3>Country Formula</h3>\
                <table><tr><td>Flour</td><td>1000 g</td></tr><tr><td>Water</td><td>750 g</td></tr></table>\
                <p>Compare hydration ratios.</p>\
                </body></html>"
                .into(),
        };
        let table_book = BookLines::build(&[table_doc], &Nav::default());
        let table_chunk = Chunk {
            id: "k000".into(),
            index: 0,
            start: 0,
            end: table_book.len(),
            chars: 0,
            title_hint: None,
            boundary: Boundary::Start,
        };
        let table_payload =
            json!({"items":[{"title":[0],"sections":[{"ingredients":[1,2],"steps":[3]}]}]});
        let table_lowered =
            crate::contract::lower(&table_chunk, &table_book, table_payload).unwrap();
        assert!(is_formula_table(&table_book, &table_lowered.items[0]));
    }
}
