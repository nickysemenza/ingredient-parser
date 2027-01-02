//! Cross-references between items: an ingredient line naming another recipe,
//! a step pointing at a technique, a note citing a page. Resolved by the
//! strongest evidence available: an internal link's target, then a printed
//! page number, then the target's title in the text.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use ingredient::{SubRecipeHint, SubRecipeRefMethod};
use petgraph::algo::{tarjan_scc, toposort};
use petgraph::graphmap::DiGraphMap;
use regex::Regex;

use crate::crosscheck::normalize_title;
use crate::lines::BookLines;
use crate::model::{Chapter, Cookbook, Edge, ImageRef, Item, RecipeRef, RefKind, RefMethod};
use crate::report::UnresolvedRef;

static PAGE_REF: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:see\s+)?(?:page|p\.)\s*(\d{1,4})\b")
        .unwrap_or_else(|e| unreachable!("{e}"))
});

/// Words that signal a cross-reference even when the title is short.
const MARKERS: &[&str] = &[
    "recipe",
    "this page",
    "see ",
    "opposite",
    "page",
    "above",
    "below",
    "here",
    "preceding",
    "following",
];

struct Index<'a> {
    book: &'a BookLines,
    ids: Vec<String>,
    /// Line → item ordinal.
    owner: Vec<Option<usize>>,
    spans: Vec<(usize, usize, Option<usize>)>,
    /// Chapter index for each item ordinal.
    chapter_of: Vec<usize>,
    /// Canonical line (title line or span start) for each item ordinal.
    line_of: Vec<usize>,
    /// Printed page number for each item ordinal, when numeric.
    page_of: Vec<Option<u32>>,
    /// Chapter line ranges `(start, end)` for orphan photo chapter lookup.
    chapter_spans: Vec<(usize, usize)>,
    /// All normalized titles grouped by normalized string, longest first.
    /// Each entry is `(normalized_title, display_title, candidate_ordinals)`.
    titles: Vec<(String, String, Vec<usize>)>,
}

impl Index<'_> {
    fn owner_of(&self, line: usize) -> Option<usize> {
        self.owner.get(line).copied().flatten()
    }

    fn chapter_for_line(&self, line: usize) -> Option<usize> {
        self.chapter_spans
            .iter()
            .position(|&(s, e)| s <= line && line < e)
    }

    fn page_for_line(&self, line: usize) -> Option<u32> {
        self.book
            .lines
            .get(line)
            .and_then(|l| l.page.as_deref())
            .and_then(|p| p.parse::<u32>().ok())
    }

    /// Pick the best candidate ordinal among items sharing the same normalized
    /// title: prefer same chapter, optional forward preference (`recipe follows`),
    /// then closest line distance, then closest page distance.
    fn disambiguate(
        &self,
        candidates: &[usize],
        self_ordinal: Option<usize>,
        from_chapter: Option<usize>,
        from_line: usize,
        prefer_after: bool,
    ) -> Option<usize> {
        let from_page = self.page_for_line(from_line);
        candidates
            .iter()
            .copied()
            .filter(|&c| Some(c) != self_ordinal)
            .min_by_key(|&c| {
                let same_chapter = from_chapter.is_some_and(|ch| self.chapter_of[c] == ch);
                let is_after = self.line_of[c] > from_line;
                let line_dist = self.line_of[c].abs_diff(from_line);
                let page_dist = match (from_page, self.page_of[c]) {
                    (Some(a), Some(b)) => a.abs_diff(b),
                    _ => u32::MAX,
                };
                (
                    !same_chapter,
                    prefer_after && !is_after,
                    line_dist,
                    page_dist,
                    c,
                )
            })
    }

    /// The item printed on page `n`: the one whose title starts on it, else
    /// the first whose span reaches it.
    fn item_for_page(&self, n: u32) -> Option<usize> {
        let start = self.book.page_line(n)?;
        let end = self.book.next_page_line(n).unwrap_or(self.book.len());
        self.spans
            .iter()
            .position(|(_, _, title)| title.is_some_and(|t| start <= t && t < end))
            .or_else(|| {
                self.spans
                    .iter()
                    .position(|(s, e, _)| *s < end && start < *e)
            })
    }
}

/// Specific photo move triggered by a caption edge:
/// `(from_item_id, photo_path, photo_line, to_item_id)`.
struct CaptionMove {
    from_id: String,
    photo_path: String,
    photo_line: Option<usize>,
    to_id: String,
}

/// Resolve references on every ingredient line, step, note, and caption, and
/// derive the edge list. Returns the edges and what could not be resolved.
pub fn resolve(
    chapters: &mut [Chapter],
    book: &BookLines,
    orphan_photos: Vec<ImageRef>,
) -> (Vec<Edge>, Vec<UnresolvedRef>) {
    let mut items: Vec<(usize, &Item)> = Vec::new();
    let chapter_spans: Vec<(usize, usize)> = chapters
        .iter()
        .map(|c| (c.span.start, c.span.end))
        .collect();
    for (ch_idx, chapter) in chapters.iter().enumerate() {
        for item in &chapter.items {
            items.push((ch_idx, item));
        }
    }
    let ids: Vec<String> = items.iter().map(|(_, i)| i.id().to_string()).collect();
    let chapter_of: Vec<usize> = items.iter().map(|(ch, _)| *ch).collect();
    let spans: Vec<(usize, usize, Option<usize>)> = items
        .iter()
        .map(|(_, i)| {
            let s = i.span();
            let title = (s.start..s.end)
                .find(|&l| book.lines.get(l).is_some_and(|line| line.id() == i.id()));
            (s.start, s.end, title)
        })
        .collect();
    let line_of: Vec<usize> = spans
        .iter()
        .map(|&(start, _, title)| title.unwrap_or(start))
        .collect();
    let page_of: Vec<Option<u32>> = items
        .iter()
        .map(|(_, i)| i.span().page.as_deref().and_then(|p| p.parse::<u32>().ok()))
        .collect();
    let mut owner = vec![None; book.len()];
    for (ordinal, (s, e, _)) in spans.iter().enumerate() {
        for slot in owner.iter_mut().take((*e).min(book.len())).skip(*s) {
            if slot.is_none() {
                *slot = Some(ordinal);
            }
        }
    }
    let mut grouped: HashMap<String, (String, Vec<usize>)> = HashMap::new();
    for (ordinal, (_, item)) in items.iter().enumerate() {
        let norm = normalize_title(item.title());
        if norm.is_empty() {
            continue;
        }
        grouped
            .entry(norm)
            .and_modify(|(_, ordinals)| ordinals.push(ordinal))
            .or_insert_with(|| (item.title().to_string(), vec![ordinal]));
    }
    let mut titles: Vec<(String, String, Vec<usize>)> = grouped
        .into_iter()
        .map(|(norm, (display, ordinals))| (norm, display, ordinals))
        .collect();
    titles.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.0.cmp(&b.0)));

    let index = Index {
        book,
        ids,
        owner,
        spans,
        chapter_of,
        line_of,
        page_of,
        chapter_spans,
        titles,
    };

    let mut edges: Vec<Edge> = Vec::new();
    let mut unresolved: Vec<UnresolvedRef> = Vec::new();
    let mut caption_moves: Vec<CaptionMove> = Vec::new();
    let mut ordinal = 0usize;
    for chapter in chapters.iter_mut() {
        for item in chapter.items.iter_mut() {
            let self_id = item.id().to_string();
            let mut ctx = Ctx {
                index: &index,
                me: ordinal,
                self_id: &self_id,
                edges: &mut edges,
                unresolved: &mut unresolved,
            };
            match item {
                Item::Recipe(r) => {
                    for section in &mut r.sections {
                        for line in &mut section.ingredients {
                            line.refs = ctx.resolve_with_hint(
                                &line.raw,
                                line.line,
                                RefKind::Ingredient,
                                line.parsed.sub_recipe_hint.as_ref(),
                            );
                        }
                        for step in &mut section.steps {
                            step.refs = ctx.resolve(&step.text, step.line, RefKind::Step);
                        }
                    }
                    for note in &mut r.notes {
                        note.refs = ctx.resolve(&note.text, note.line, RefKind::Note);
                    }
                    if let Some(parent) = &r.variant_of {
                        ctx.edges.push(Edge {
                            from: self_id.clone(),
                            to: parent.clone(),
                            kind: RefKind::Variation,
                            method: RefMethod::Title,
                        });
                    }
                }
                Item::Technique(t) => {
                    for step in &mut t.steps {
                        step.refs = ctx.resolve(&step.text, step.line, RefKind::Step);
                    }
                }
                Item::Essay(_) => {}
            }
            for photo in item.photos() {
                if let (Some(caption), Some(image_line)) = (&photo.caption, photo.line) {
                    let caption_line = crate::assemble::caption_line_for(index.book, image_line)
                        .filter(|(_, text)| *text == caption.as_str())
                        .map(|(l, _)| l)
                        .unwrap_or(image_line);
                    let cap_refs = ctx.resolve(caption, caption_line, RefKind::Caption);
                    if let Some(first_ref) = cap_refs.first() {
                        caption_moves.push(CaptionMove {
                            from_id: self_id.clone(),
                            photo_path: photo.path.clone(),
                            photo_line: photo.line,
                            to_id: first_ref.target_id.clone(),
                        });
                    }
                }
            }
            ordinal += 1;
        }
    }
    let mut seen = HashSet::new();
    edges.retain(|e| seen.insert(e.clone()));
    move_captioned_photos(chapters, &caption_moves);
    place_orphan_photos(chapters, &index, orphan_photos);
    (edges, unresolved)
}

/// A captioned photo outside every span goes to the item its caption names:
/// by the caption's link, its printed page, or a title in its text.
fn place_orphan_photos(chapters: &mut [Chapter], index: &Index<'_>, orphans: Vec<ImageRef>) {
    for photo in orphans {
        let Some(image_line) = photo.line else {
            continue;
        };
        let caption = photo.caption.clone().unwrap_or_default();
        let line = crate::assemble::caption_line_for(index.book, image_line)
            .filter(|(_, text)| *text == caption.as_str())
            .map(|(l, _)| l)
            .unwrap_or(image_line);
        let mut target: Option<usize> = None;
        if let Some(l) = index.book.lines.get(line) {
            let doc_path = index.book.doc_path(line);
            target = l
                .clean
                .links
                .iter()
                .find_map(|link| index.book.resolve_href(doc_path, &link.href))
                .and_then(|t| index.owner_of(t));
        }
        if target.is_none() {
            target = PAGE_REF
                .captures_iter(&caption)
                .find_map(|c| c.get(1).and_then(|m| m.as_str().parse::<u32>().ok()))
                .and_then(|n| index.item_for_page(n));
        }
        if target.is_none() {
            let normalized = normalize_title(&caption);
            let from_chapter = index.chapter_for_line(line);
            target = index
                .titles
                .iter()
                .find(|(n, _, _)| contains_whole_tokens(&normalized, n))
                .and_then(|(_, _, candidates)| {
                    index.disambiguate(candidates, None, from_chapter, line, false)
                });
        }
        let Some(target) = target else {
            continue;
        };
        if let Some(item) = chapters
            .iter_mut()
            .flat_map(|c| c.items.iter_mut())
            .nth(target)
        {
            item.photos_mut().push(photo);
        }
    }
}

/// Move ONLY the specific photo whose caption created a reference edge to
/// another item, leaving all other captioned photos on the source item intact.
fn move_captioned_photos(chapters: &mut [Chapter], moves: &[CaptionMove]) {
    for mv in moves {
        let mut taken: Option<ImageRef> = None;
        for item in chapters.iter_mut().flat_map(|c| c.items.iter_mut()) {
            if item.id() == mv.from_id {
                let photos = item.photos_mut();
                if let Some(pos) = photos
                    .iter()
                    .position(|p| p.path == mv.photo_path && p.line == mv.photo_line)
                {
                    taken = Some(photos.remove(pos));
                }
                break;
            }
        }
        if let Some(photo) = taken {
            for item in chapters.iter_mut().flat_map(|c| c.items.iter_mut()) {
                if item.id() == mv.to_id {
                    item.photos_mut().push(photo);
                    break;
                }
            }
        }
    }
}

struct Ctx<'a, 'b> {
    index: &'a Index<'b>,
    me: usize,
    self_id: &'a str,
    edges: &'a mut Vec<Edge>,
    unresolved: &'a mut Vec<UnresolvedRef>,
}

impl Ctx<'_, '_> {
    fn resolve(&mut self, text: &str, line: usize, kind: RefKind) -> Vec<RecipeRef> {
        self.resolve_with_hint(text, line, kind, None)
    }

    fn resolve_with_hint(
        &mut self,
        text: &str,
        line: usize,
        kind: RefKind,
        hint: Option<&SubRecipeHint>,
    ) -> Vec<RecipeRef> {
        let index = self.index;
        let from_chapter = Some(index.chapter_of[self.me]);
        let mut refs: Vec<RecipeRef> = Vec::new();
        let mut attempted: Vec<RefMethod> = Vec::new();
        let push = |target: usize,
                    text: String,
                    method: RefMethod,
                    refs: &mut Vec<RecipeRef>,
                    edges: &mut Vec<Edge>| {
            if target == self.me {
                return;
            }
            let target_id = index.ids[target].clone();
            if refs.iter().any(|r| r.target_id == target_id) {
                return;
            }
            edges.push(Edge {
                from: self.self_id.to_string(),
                to: target_id.clone(),
                kind,
                method,
            });
            refs.push(RecipeRef {
                target_id,
                text,
                kind,
                method,
            });
        };

        // 1. Anchors.
        if let Some(l) = index.book.lines.get(line) {
            let doc_path = index.book.doc_path(line);
            for link in &l.clean.links {
                attempted.push(RefMethod::Anchor);
                if let Some(target_line) = index.book.resolve_href(doc_path, &link.href)
                    && let Some(target) = index.owner_of(target_line)
                {
                    push(
                        target,
                        link.text.clone(),
                        RefMethod::Anchor,
                        &mut refs,
                        self.edges,
                    );
                }
            }
        }
        // 2. Printed page numbers (from regex and from `ingredient` v2 `sub_recipe_hint`).
        for cap in PAGE_REF.captures_iter(text) {
            attempted.push(RefMethod::Page);
            if let Some(n) = cap.get(1).and_then(|m| m.as_str().parse::<u32>().ok())
                && let Some(target) = index.item_for_page(n)
            {
                push(
                    target,
                    cap.get(0).map_or_default(|m| m.as_str().to_string()),
                    RefMethod::Page,
                    &mut refs,
                    self.edges,
                );
            }
        }
        if let Some(hint) = hint
            && let Some(n) = hint.page
        {
            if !attempted.contains(&RefMethod::Page) {
                attempted.push(RefMethod::Page);
            }
            if let Some(target) = index.item_for_page(n) {
                push(
                    target,
                    format!("page {n}"),
                    RefMethod::Page,
                    &mut refs,
                    self.edges,
                );
            }
        }

        // 3. `ingredient` v2 `sub_recipe_hint` title match (covers batch-unit
        // and recipe-follows cues even for short titles).
        if let Some(hint) = hint {
            let norm_hint = normalize_title(&hint.referenced_title);
            if !norm_hint.is_empty() {
                if !attempted.contains(&RefMethod::Title) {
                    attempted.push(RefMethod::Title);
                }
                let prefer_after = matches!(hint.method, SubRecipeRefMethod::RecipeFollows);
                for (norm_title, title, candidates) in &index.titles {
                    if (norm_hint == *norm_title || contains_whole_tokens(&norm_hint, norm_title))
                        && let Some(target) = index.disambiguate(
                            candidates,
                            Some(self.me),
                            from_chapter,
                            line,
                            prefer_after,
                        )
                    {
                        push(
                            target,
                            title.clone(),
                            RefMethod::Title,
                            &mut refs,
                            self.edges,
                        );
                        break;
                    }
                }
            }
        }

        // 4. Titles in the text (preserving ALL non-overlapping matches on a line).
        let lower = text.to_lowercase();
        let has_marker = hint.is_some() || MARKERS.iter().any(|m| lower.contains(m));
        if !refs.is_empty() || kind != RefKind::Ingredient || has_marker || !attempted.is_empty() {
            attempted.push(RefMethod::Title);
        }
        let normalized = normalize_title(&text.replace(['{', '}'], " "));
        let tokens: Vec<&str> = normalized.split(' ').filter(|t| !t.is_empty()).collect();
        let mut claimed_tokens = vec![false; tokens.len()];
        for (norm_title, title, candidates) in &index.titles {
            let short = norm_title.split(' ').count() < 3 && norm_title.len() < 12;
            if short && !has_marker {
                continue;
            }
            let needle: Vec<&str> = norm_title.split(' ').filter(|t| !t.is_empty()).collect();
            if let Some(pos) = find_unclaimed_tokens(&tokens, &claimed_tokens, &needle)
                && let Some(target) =
                    index.disambiguate(candidates, Some(self.me), from_chapter, line, false)
            {
                for flag in &mut claimed_tokens[pos..pos + needle.len()] {
                    *flag = true;
                }
                if !attempted.contains(&RefMethod::Title) {
                    attempted.push(RefMethod::Title);
                }
                push(
                    target,
                    title.clone(),
                    RefMethod::Title,
                    &mut refs,
                    self.edges,
                );
            }
        }
        if refs.is_empty()
            && (attempted.contains(&RefMethod::Anchor) || attempted.contains(&RefMethod::Page))
        {
            self.unresolved.push(UnresolvedRef {
                item_id: self.self_id.to_string(),
                line,
                text: text.to_string(),
                attempted,
            });
        }
        refs
    }
}

/// Find the first position where `needle` appears consecutively in `tokens`
/// without overlapping any already-claimed token span.
fn find_unclaimed_tokens(tokens: &[&str], claimed: &[bool], needle: &[&str]) -> Option<usize> {
    if needle.is_empty() || needle.len() > tokens.len() {
        return None;
    }
    (0..=tokens.len() - needle.len()).find(|&start| {
        !claimed[start..start + needle.len()].iter().any(|&c| c)
            && &tokens[start..start + needle.len()] == needle
    })
}

/// `needle`'s tokens appear consecutively in `haystack` on token boundaries.
pub fn contains_whole_tokens(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let h: Vec<&str> = haystack.split(' ').collect();
    let n: Vec<&str> = needle.split(' ').collect();
    h.windows(n.len()).any(|w| w == n.as_slice())
}

/// Items in an order where every dependency (ingredient and variation edges)
/// comes before the item that needs it. A cycle is broken by dropping the
/// earlier items' forward references to its latest item, so the later item
/// still links back to what came before it (a consumer then treats the
/// forward reference as a plain ingredient).
pub fn dependency_order(cookbook: &Cookbook) -> Vec<String> {
    let ids: Vec<&str> = cookbook.items().map(Item::id).collect();
    let position: HashMap<&str, usize> = ids.iter().enumerate().map(|(i, id)| (*id, i)).collect();
    let mut graph: DiGraphMap<usize, ()> = DiGraphMap::new();
    for (i, _) in ids.iter().enumerate() {
        graph.add_node(i);
    }
    for edge in &cookbook.edges {
        if !matches!(edge.kind, RefKind::Ingredient | RefKind::Variation) {
            continue;
        }
        if let (Some(&from), Some(&to)) = (
            position.get(edge.from.as_str()),
            position.get(edge.to.as_str()),
        ) && from != to
        {
            graph.add_edge(to, from, ());
        }
    }
    loop {
        match toposort(&graph, None) {
            Ok(order) => {
                // Stable: among independent items keep reading order.
                let mut result: Vec<usize> = Vec::with_capacity(order.len());
                let mut placed = vec![false; ids.len()];
                let mut remaining: Vec<usize> = (0..ids.len()).collect();
                while !remaining.is_empty() {
                    let next = remaining
                        .iter()
                        .copied()
                        .find(|&i| {
                            graph
                                .neighbors_directed(i, petgraph::Direction::Incoming)
                                .all(|d| placed[d])
                        })
                        .unwrap_or(remaining[0]);
                    placed[next] = true;
                    result.push(next);
                    remaining.retain(|&i| i != next);
                }
                return result.into_iter().map(|i| ids[i].to_string()).collect();
            }
            Err(_) => {
                for scc in tarjan_scc(&graph) {
                    if scc.len() < 2 {
                        continue;
                    }
                    let latest = scc.iter().copied().max().unwrap_or(0);
                    // Edges run dependency → item; an earlier item depending
                    // on the latest one is the forward reference to drop.
                    let cut: Vec<usize> = scc
                        .iter()
                        .copied()
                        .filter(|&n| n != latest && graph.contains_edge(latest, n))
                        .collect();
                    for n in cut {
                        graph.remove_edge(latest, n);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{BookSource, Recipe, RecipeMeta, Span};

    fn recipe(id: &str) -> Item {
        Item::Recipe(Box::new(Recipe {
            id: id.into(),
            title: id.into(),
            name: id.into(),
            meta: RecipeMeta::default(),
            sections: vec![],
            photos: vec![],
            notes: vec![],
            variant_of: None,
            span: Span {
                start: 0,
                end: 0,
                doc_path: String::new(),
                page: None,
            },
        }))
    }

    fn cookbook(ids: &[&str], edges: &[(&str, &str)]) -> Cookbook {
        Cookbook {
            contract: String::new(),
            source: BookSource {
                label: String::new(),
                sha256: String::new(),
                title: String::new(),
                authors: vec![],
                identifiers: vec![],
                subjects: vec![],
                spine_docs: 0,
                lines: 0,
                layout: crate::model::BookLayout::Reflowable,
            },
            cover: None,
            chapters: vec![Chapter {
                id: "ch00".into(),
                title: None,
                span: Span {
                    start: 0,
                    end: 0,
                    doc_path: String::new(),
                    page: None,
                },
                intro: vec![],
                items: ids.iter().map(|i| recipe(i)).collect(),
            }],
            edges: edges
                .iter()
                .map(|(f, t)| Edge {
                    from: f.to_string(),
                    to: t.to_string(),
                    kind: RefKind::Ingredient,
                    method: RefMethod::Anchor,
                })
                .collect(),
        }
    }

    #[test]
    fn dependencies_come_first_and_cycles_break_at_the_later_item() {
        let c = cookbook(
            &["pie", "crust", "sauce"],
            &[("pie", "crust"), ("pie", "sauce")],
        );
        assert_eq!(dependency_order(&c), ["crust", "sauce", "pie"]);
        let c = cookbook(&["a", "b", "c"], &[("a", "b"), ("b", "a")]);
        assert_eq!(
            dependency_order(&c),
            ["a", "b", "c"],
            "a's forward reference to b is dropped; b still follows a"
        );
        let c = cookbook(&["a", "b"], &[]);
        assert_eq!(dependency_order(&c), ["a", "b"]);
    }

    #[test]
    fn whole_token_containment() {
        assert!(contains_whole_tokens(
            "1 recipe polenta made without butter",
            "polenta"
        ));
        assert!(!contains_whole_tokens("polentas", "polenta"));
        assert!(contains_whole_tokens(
            "graham cracker crust speculoos variation",
            "graham cracker crust"
        ));
        assert!(!contains_whole_tokens("x", ""));
    }

    #[test]
    fn move_captioned_photos_moves_only_matching_photo() {
        use crate::epub::nav::Nav;
        use crate::epub::open::SpineDoc;
        use crate::model::{ImageRef, Recipe, RecipeMeta, Span};

        let docs = [SpineDoc {
            index: 0,
            path: "c.xhtml".into(),
            xhtml: "<html><body>\
                <h2>Apple Tart</h2>\
                <p>Apple Tart sliced warm</p>\
                <p>Lemon Curd, see recipe</p>\
                <h2>Lemon Curd</h2>\
            </body></html>"
                .into(),
        }];
        let book = BookLines::build(&docs, &Nav::default());
        let mut chapters = vec![Chapter {
            id: "ch00".into(),
            title: Some("Desserts".into()),
            span: Span {
                start: 0,
                end: 4,
                doc_path: "c.xhtml".into(),
                page: None,
            },
            intro: vec![],
            items: vec![
                Item::Recipe(Box::new(Recipe {
                    id: book.lines[0].id(),
                    title: "Apple Tart".into(),
                    name: "Apple Tart".into(),
                    meta: RecipeMeta::default(),
                    sections: vec![],
                    photos: vec![
                        ImageRef {
                            path: "images/apple-tart-own.jpg".into(),
                            mime: "image/jpeg".into(),
                            alt: None,
                            caption: Some("Apple Tart sliced warm".into()),
                            line: Some(1),
                        },
                        ImageRef {
                            path: "images/lemon-curd-ref.jpg".into(),
                            mime: "image/jpeg".into(),
                            alt: None,
                            caption: Some("Lemon Curd, see recipe".into()),
                            line: Some(2),
                        },
                    ],
                    notes: vec![],
                    variant_of: None,
                    span: Span {
                        start: 0,
                        end: 3,
                        doc_path: "c.xhtml".into(),
                        page: None,
                    },
                })),
                Item::Recipe(Box::new(Recipe {
                    id: book.lines[3].id(),
                    title: "Lemon Curd".into(),
                    name: "Lemon Curd".into(),
                    meta: RecipeMeta::default(),
                    sections: vec![],
                    photos: vec![],
                    notes: vec![],
                    variant_of: None,
                    span: Span {
                        start: 3,
                        end: 4,
                        doc_path: "c.xhtml".into(),
                        page: None,
                    },
                })),
            ],
        }];

        let (edges, _) = resolve(&mut chapters, &book, vec![]);
        assert!(
            edges
                .iter()
                .any(|e| e.kind == RefKind::Caption && e.to == book.lines[3].id())
        );
        let tart_photos: Vec<&str> = chapters[0].items[0]
            .photos()
            .iter()
            .map(|p| p.path.as_str())
            .collect();
        let curd_photos: Vec<&str> = chapters[0].items[1]
            .photos()
            .iter()
            .map(|p| p.path.as_str())
            .collect();
        assert_eq!(
            tart_photos,
            ["images/apple-tart-own.jpg"],
            "source recipe keeps its own captioned photo"
        );
        assert_eq!(
            curd_photos,
            ["images/lemon-curd-ref.jpg"],
            "only the photo whose caption named Lemon Curd moves"
        );
    }

    #[test]
    fn duplicate_titles_disambiguate_by_chapter_and_distance_and_keep_all_ingredient_refs() {
        use crate::epub::nav::Nav;
        use crate::epub::open::SpineDoc;
        use crate::model::{IngredientLine, Recipe, RecipeMeta, Section, Span};
        use crate::parse::LineParser;

        let docs = [SpineDoc {
            index: 0,
            path: "c.xhtml".into(),
            xhtml: "<html><body>\
                <h2>Pie Dough</h2>\
                <h2>Pastry Cream</h2>\
                <h2>Fruit Tart</h2>\
                <p>1 recipe Pie Dough and 1 recipe Pastry Cream</p>\
                <h2>Pie Dough</h2>\
                <h2>Savory Quiche</h2>\
                <p>1 recipe Pie Dough</p>\
            </body></html>"
                .into(),
        }];
        let book = BookLines::build(&docs, &Nav::default());
        let parser = LineParser::new();
        let make_ing = |line_idx: usize| {
            let raw = book.text(line_idx).to_string();
            let (parsed, confidence) = parser.parse(&raw);
            IngredientLine {
                raw,
                line: line_idx,
                parsed,
                confidence,
                refs: vec![],
            }
        };
        let mut chapters = vec![
            Chapter {
                id: "ch00".into(),
                title: Some("Sweet".into()),
                span: Span {
                    start: 0,
                    end: 4,
                    doc_path: "c.xhtml".into(),
                    page: None,
                },
                intro: vec![],
                items: vec![
                    Item::Recipe(Box::new(Recipe {
                        id: book.lines[0].id(),
                        title: "Pie Dough".into(),
                        name: "Pie Dough (Sweet)".into(),
                        meta: RecipeMeta::default(),
                        sections: vec![],
                        photos: vec![],
                        notes: vec![],
                        variant_of: None,
                        span: Span {
                            start: 0,
                            end: 1,
                            doc_path: "c.xhtml".into(),
                            page: None,
                        },
                    })),
                    Item::Recipe(Box::new(Recipe {
                        id: book.lines[1].id(),
                        title: "Pastry Cream".into(),
                        name: "Pastry Cream".into(),
                        meta: RecipeMeta::default(),
                        sections: vec![],
                        photos: vec![],
                        notes: vec![],
                        variant_of: None,
                        span: Span {
                            start: 1,
                            end: 2,
                            doc_path: "c.xhtml".into(),
                            page: None,
                        },
                    })),
                    Item::Recipe(Box::new(Recipe {
                        id: book.lines[2].id(),
                        title: "Fruit Tart".into(),
                        name: "Fruit Tart".into(),
                        meta: RecipeMeta::default(),
                        sections: vec![Section {
                            name: None,
                            ingredients: vec![make_ing(3)],
                            steps: vec![],
                        }],
                        photos: vec![],
                        notes: vec![],
                        variant_of: None,
                        span: Span {
                            start: 2,
                            end: 4,
                            doc_path: "c.xhtml".into(),
                            page: None,
                        },
                    })),
                ],
            },
            Chapter {
                id: "ch01".into(),
                title: Some("Savory".into()),
                span: Span {
                    start: 4,
                    end: 7,
                    doc_path: "c.xhtml".into(),
                    page: None,
                },
                intro: vec![],
                items: vec![
                    Item::Recipe(Box::new(Recipe {
                        id: book.lines[4].id(),
                        title: "Pie Dough".into(),
                        name: "Pie Dough (Savory)".into(),
                        meta: RecipeMeta::default(),
                        sections: vec![],
                        photos: vec![],
                        notes: vec![],
                        variant_of: None,
                        span: Span {
                            start: 4,
                            end: 5,
                            doc_path: "c.xhtml".into(),
                            page: None,
                        },
                    })),
                    Item::Recipe(Box::new(Recipe {
                        id: book.lines[5].id(),
                        title: "Savory Quiche".into(),
                        name: "Savory Quiche".into(),
                        meta: RecipeMeta::default(),
                        sections: vec![Section {
                            name: None,
                            ingredients: vec![make_ing(6)],
                            steps: vec![],
                        }],
                        photos: vec![],
                        notes: vec![],
                        variant_of: None,
                        span: Span {
                            start: 5,
                            end: 7,
                            doc_path: "c.xhtml".into(),
                            page: None,
                        },
                    })),
                ],
            },
        ];

        let (_edges, _) = resolve(&mut chapters, &book, vec![]);

        let Item::Recipe(tart) = &chapters[0].items[2] else {
            unreachable!();
        };
        let tart_targets: Vec<&str> = tart.sections[0].ingredients[0]
            .refs
            .iter()
            .map(|r| r.target_id.as_str())
            .collect();
        assert!(
            tart_targets.contains(&book.lines[0].id().as_str()),
            "Fruit Tart resolves Pie Dough to Sweet chapter's Pie Dough: {tart_targets:?}"
        );
        assert!(
            tart_targets.contains(&book.lines[1].id().as_str()),
            "Fruit Tart preserves BOTH refs on the same ingredient line: {tart_targets:?}"
        );

        let Item::Recipe(quiche) = &chapters[1].items[1] else {
            unreachable!();
        };
        let quiche_targets: Vec<&str> = quiche.sections[0].ingredients[0]
            .refs
            .iter()
            .map(|r| r.target_id.as_str())
            .collect();
        assert_eq!(
            quiche_targets,
            [book.lines[4].id().as_str()],
            "Savory Quiche resolves Pie Dough to Savory chapter's Pie Dough"
        );
    }

    #[test]
    fn caption_ref_resolves_anchor_from_caption_line_not_image_line() {
        use crate::epub::nav::Nav;
        use crate::epub::open::SpineDoc;
        use crate::model::{ImageRef, Recipe, RecipeMeta, Span};

        // Line 0: Apple Tart (with image attached to line 1, plain paragraph)
        // Line 2: <figcaption> with anchor link pointing to #curd (line 3)
        let docs = [SpineDoc {
            index: 0,
            path: "c.xhtml".into(),
            xhtml: "<html><body>\
                <h2>Apple Tart</h2>\
                <p><img src=\"images/curd.jpg\"/>Serve warm.</p>\
                <figure><figcaption>See <a href=\"#curd\">this page</a></figcaption></figure>\
                <h2 id=\"curd\">Lemon Curd</h2>\
            </body></html>"
                .into(),
        }];
        let book = BookLines::build(&docs, &Nav::default());
        assert_eq!(book.lines[1].text(), "Serve warm.");
        assert!(book.lines[1].clean.links.is_empty());
        assert!(book.lines[2].clean.in_figure);
        assert_eq!(book.lines[2].clean.links.len(), 1);

        let mut chapters = vec![Chapter {
            id: "ch00".into(),
            title: Some("Desserts".into()),
            span: Span {
                start: 0,
                end: 4,
                doc_path: "c.xhtml".into(),
                page: None,
            },
            intro: vec![],
            items: vec![
                Item::Recipe(Box::new(Recipe {
                    id: book.lines[0].id(),
                    title: "Apple Tart".into(),
                    name: "Apple Tart".into(),
                    meta: RecipeMeta::default(),
                    sections: vec![],
                    photos: vec![ImageRef {
                        path: "images/curd.jpg".into(),
                        mime: "image/jpeg".into(),
                        alt: None,
                        caption: Some(book.lines[2].text().to_string()),
                        line: Some(1),
                    }],
                    notes: vec![],
                    variant_of: None,
                    span: Span {
                        start: 0,
                        end: 3,
                        doc_path: "c.xhtml".into(),
                        page: None,
                    },
                })),
                Item::Recipe(Box::new(Recipe {
                    id: book.lines[3].id(),
                    title: "Lemon Curd".into(),
                    name: "Lemon Curd".into(),
                    meta: RecipeMeta::default(),
                    sections: vec![],
                    photos: vec![],
                    notes: vec![],
                    variant_of: None,
                    span: Span {
                        start: 3,
                        end: 4,
                        doc_path: "c.xhtml".into(),
                        page: None,
                    },
                })),
            ],
        }];

        let (edges, _) = resolve(&mut chapters, &book, vec![]);
        assert!(
            edges.iter().any(|e| {
                e.kind == RefKind::Caption
                    && e.method == RefMethod::Anchor
                    && e.to == book.lines[3].id()
            }),
            "expected caption anchor edge to Lemon Curd, got {edges:?}"
        );
        assert!(chapters[0].items[0].photos().is_empty());
        assert_eq!(chapters[0].items[1].photos().len(), 1);
    }
}
