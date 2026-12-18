//! Pluggable triage and QA decision transport for cookbook extraction.
//!
//! Hosts may supply a [`DecisionTransport`] (for example backed by a fast
//! closed-set classifier like `typesafe/jev` or a lightweight JS callback in
//! `cookbook::wasm`) to:
//! 1. **Spine/section triage**: classify each spine document into
//!    [`SectionClass`] and skip non-recipe sections (`front_or_back_matter`,
//!    `toc_or_index`, `essay_or_technique`) before chunk extraction.
//! 2. **Image triage**: classify item photos into [`ImageClass`], dropping
//!    `decorative_or_logo` assets while keeping multiple `finished_dish` and
//!    `process_step` photos per recipe.
//! 3. **Post-extraction QA gate**: inspect extracted chunk summaries and route
//!    suspect chunks to the escalation tier via [`QaVerdict::Escalate`].
//!
//! When no external transport is provided, deterministic heuristics
//! ([`HeuristicDecisionTransport`]) are available for offline and test runs.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::clock::Timestamp;
use futures::{FutureExt, StreamExt, stream};
use serde::{Deserialize, Serialize};

use crate::chunk::Chunk;
use crate::lines::{BookLines, looks_like_yield};
use crate::model::Chapter;
use crate::report::{Eta, Phase, Progress, ProgressSink};
use crate::transport::{CancelToken, TransportError};

/// Default bounded concurrency for section and image triage when no
/// `ExtractOptions` concurrency is provided.
pub const DEFAULT_TRIAGE_CONCURRENCY: usize = 8;

/// Bounded concurrency for triage derived from [`crate::ExtractOptions::concurrency`].
/// Keeps triage responsive (at least 4 in flight) without overwhelming
/// lightweight classifier endpoints (capped at 8).
pub fn triage_concurrency(option_concurrency: usize) -> usize {
    option_concurrency.clamp(4, 8)
}

/// Classification of one spine document / section during pre-extraction triage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[cfg_attr(feature = "wasm", derive(tsify_next::Tsify))]
#[cfg_attr(feature = "wasm", tsify(into_wasm_abi, from_wasm_abi))]
#[cfg_attr(feature = "wasm", tsify(hashmap_as_object))]
#[serde(rename_all = "snake_case")]
pub enum SectionClass {
    SingleRecipe,
    MultiRecipe,
    EssayOrTechnique,
    TocOrIndex,
    FrontOrBackMatter,
}

impl SectionClass {
    /// `true` when this section is expected to contain extractable recipes.
    pub const fn has_recipes(self) -> bool {
        matches!(self, SectionClass::SingleRecipe | SectionClass::MultiRecipe)
    }
}

/// Compact summary of one spine document for section triage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[cfg_attr(feature = "wasm", derive(tsify_next::Tsify))]
#[cfg_attr(feature = "wasm", tsify(into_wasm_abi, from_wasm_abi))]
#[cfg_attr(feature = "wasm", tsify(hashmap_as_object))]
pub struct SectionSummary {
    pub doc_index: usize,
    pub doc_path: String,
    pub first_line: usize,
    pub line_count: usize,
    pub char_count: usize,
    pub quantity_lines: usize,
    pub has_yield: bool,
    pub headings: Vec<String>,
    /// Representative preview text (capped at 1,200 characters) combining opening
    /// text, recipe signals (yield/ingredients), and headings for classification.
    pub preview: String,
}

/// Classification of a candidate photo attached to an extracted item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[cfg_attr(feature = "wasm", derive(tsify_next::Tsify))]
#[cfg_attr(feature = "wasm", tsify(into_wasm_abi, from_wasm_abi))]
#[cfg_attr(feature = "wasm", tsify(hashmap_as_object))]
#[serde(rename_all = "snake_case")]
pub enum ImageClass {
    FinishedDish,
    ProcessStep,
    DecorativeOrLogo,
}

impl ImageClass {
    /// `true` when this photo should be kept on the item.
    pub const fn keep(self) -> bool {
        matches!(self, ImageClass::FinishedDish | ImageClass::ProcessStep)
    }
}

/// Compact metadata describing one photo for image triage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[cfg_attr(feature = "wasm", derive(tsify_next::Tsify))]
#[cfg_attr(feature = "wasm", tsify(into_wasm_abi, from_wasm_abi))]
#[cfg_attr(feature = "wasm", tsify(hashmap_as_object))]
pub struct ImageSummary {
    pub path: String,
    pub mime: String,
    pub alt: Option<String>,
    pub caption: Option<String>,
    pub item_title: String,
}

/// Post-extraction QA gate verdict for one chunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[cfg_attr(feature = "wasm", derive(tsify_next::Tsify))]
#[cfg_attr(feature = "wasm", tsify(into_wasm_abi, from_wasm_abi))]
#[cfg_attr(feature = "wasm", tsify(hashmap_as_object))]
#[serde(rename_all = "snake_case")]
pub enum QaVerdict {
    Pass,
    Escalate,
}

/// Compact summary of one extracted chunk for post-extraction QA.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[cfg_attr(feature = "wasm", derive(tsify_next::Tsify))]
#[cfg_attr(feature = "wasm", tsify(into_wasm_abi, from_wasm_abi))]
#[cfg_attr(feature = "wasm", tsify(hashmap_as_object))]
pub struct ChunkQaSummary {
    pub chunk_id: String,
    pub chunk_index: usize,
    pub lines: usize,
    pub chars: usize,
    pub recipes: usize,
    pub items: usize,
    pub ingredient_lines: usize,
    pub step_lines: usize,
    pub ignored_quantity_lines: usize,
    pub flags: Vec<String>,
    pub titles: Vec<String>,
}

/// Tagged decision request for hosts bridging all three decision hooks over a
/// single callback (such as `cookbook::wasm`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[cfg_attr(feature = "wasm", derive(tsify_next::Tsify))]
#[cfg_attr(feature = "wasm", tsify(into_wasm_abi, from_wasm_abi))]
#[cfg_attr(feature = "wasm", tsify(hashmap_as_object))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DecisionRequest {
    TriageSection(SectionSummary),
    TriageImage(ImageSummary),
    QaChunk(ChunkQaSummary),
}

/// Tagged decision response paired with [`DecisionRequest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[cfg_attr(feature = "wasm", derive(tsify_next::Tsify))]
#[cfg_attr(feature = "wasm", tsify(into_wasm_abi, from_wasm_abi))]
#[cfg_attr(feature = "wasm", tsify(hashmap_as_object))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DecisionResponse {
    Section { class: SectionClass },
    Image { class: ImageClass },
    Qa { verdict: QaVerdict },
}

/// Optional triage and QA transport.
pub trait DecisionTransport {
    fn classify_section(
        &self,
        summary: &SectionSummary,
        cancel: &CancelToken,
    ) -> impl std::future::Future<Output = Result<SectionClass, TransportError>>;

    fn classify_image(
        &self,
        summary: &ImageSummary,
        cancel: &CancelToken,
    ) -> impl std::future::Future<Output = Result<ImageClass, TransportError>>;

    fn qa_chunk(
        &self,
        summary: &ChunkQaSummary,
        cancel: &CancelToken,
    ) -> impl std::future::Future<Output = Result<QaVerdict, TransportError>>;
}

/// Deterministic offline fallback implementing [`DecisionTransport`] with zero
/// network or model calls.
#[derive(Debug, Clone, Copy, Default)]
pub struct HeuristicDecisionTransport;

impl DecisionTransport for HeuristicDecisionTransport {
    async fn classify_section(
        &self,
        summary: &SectionSummary,
        _cancel: &CancelToken,
    ) -> Result<SectionClass, TransportError> {
        Ok(heuristic_classify_section(summary))
    }

    async fn classify_image(
        &self,
        summary: &ImageSummary,
        _cancel: &CancelToken,
    ) -> Result<ImageClass, TransportError> {
        Ok(heuristic_classify_image(summary))
    }

    async fn qa_chunk(
        &self,
        summary: &ChunkQaSummary,
        _cancel: &CancelToken,
    ) -> Result<QaVerdict, TransportError> {
        Ok(heuristic_qa_chunk(summary))
    }
}

/// Maximum character length for [`SectionSummary::preview`].
const PREVIEW_MAX_CHARS: usize = 1_200;
/// Opening text budget when a longer section also carries later recipe signals
/// or headings to surface in [`SectionSummary::preview`].
const PREVIEW_OPENING_CHARS: usize = 450;
/// Budget for the first yield/ingredient window surfaced past the opening text.
const PREVIEW_SIGNAL_WINDOW_CHARS: usize = 450;

fn push_capped(out: &mut String, used_chars: &mut usize, text: &str, limit: usize) {
    let remaining = limit.saturating_sub(*used_chars);
    if remaining == 0 {
        return;
    }
    for ch in text.chars().take(remaining) {
        out.push(ch);
        *used_chars += 1;
    }
}

fn has_alnum_word(text: &str) -> bool {
    text.chars().filter(|c| c.is_alphanumeric()).count() >= 2
}

fn build_section_preview(book: &BookLines, doc: &crate::lines::DocSpan) -> String {
    let start = doc.first_line;
    let end = (doc.first_line + doc.len).min(book.lines.len());
    if start >= end {
        return String::new();
    }

    // Short documents fit verbatim inside the preview budget.
    let doc_lines = &book.lines[start..end];
    let mut total_chars = 0usize;
    let mut fits_whole = true;
    for (offset, line) in doc_lines.iter().enumerate() {
        if offset > 0 {
            total_chars += 1;
        }
        total_chars += line.text().chars().count();
        if total_chars > PREVIEW_MAX_CHARS {
            fits_whole = false;
            break;
        }
    }
    if fits_whole {
        return doc_lines
            .iter()
            .map(|line| line.text())
            .collect::<Vec<_>>()
            .join("\n");
    }

    // Collect representative headings and recipe-title candidates across the doc
    // (explicit headings plus title-like lines that introduce an ingredient run).
    let mut rep_titles: Vec<String> = Vec::new();
    let mut seen_titles: HashSet<String> = HashSet::new();
    for idx in start..end {
        if rep_titles.len() >= 12 {
            break;
        }
        let line = &book.lines[idx];
        let text = line.text().trim();
        if !has_alnum_word(text) {
            continue;
        }
        let is_rep = line.clean.heading.is_some()
            || (book.title_like(idx)
                && book
                    .next_ingredient_run(idx + 1, 25usize.min(end.saturating_sub(idx + 1)))
                    .is_some());
        if is_rep {
            let key = text.to_lowercase();
            if seen_titles.insert(key) {
                rep_titles.push(text.to_string());
            }
        }
    }

    // First, compute where the opening budget would end if we also have later
    // recipe signals or headings to include.
    let mut probe_chars = 0usize;
    let mut opening_end = start;
    for (offset, line) in doc_lines.iter().enumerate() {
        let sep = usize::from(offset > 0);
        if probe_chars + sep >= PREVIEW_OPENING_CHARS {
            break;
        }
        let len = line.text().chars().count();
        opening_end = start + offset + 1;
        probe_chars += sep + len;
        if probe_chars >= PREVIEW_OPENING_CHARS {
            break;
        }
    }

    // Find the first recipe-signal anchor after the opening text, preferring an
    // explicit yield line (which reliably lands inside a recipe rather than a
    // numbered photo-caption list), then an ingredient run, then any quantity line.
    let signal_idx = (opening_end..end)
        .find(|&idx| looks_like_yield(book.lines[idx].text()))
        .or_else(|| (opening_end..end).find(|&idx| book.ingredient_run_start(idx)))
        .or_else(|| (opening_end..end).find(|&idx| book.quantity_like(idx)));

    // If neither a later recipe-signal window nor representative headings exist,
    // use the full preview budget for the opening text.
    if signal_idx.is_none() && rep_titles.is_empty() {
        let mut preview = String::new();
        let mut used = 0usize;
        for line in doc_lines {
            let sep = usize::from(!preview.is_empty());
            if used + sep >= PREVIEW_MAX_CHARS {
                break;
            }
            if sep > 0 {
                push_capped(&mut preview, &mut used, "\n", PREVIEW_MAX_CHARS);
            }
            push_capped(&mut preview, &mut used, line.text(), PREVIEW_MAX_CHARS);
        }
        return preview;
    }

    let mut preview = String::new();
    let mut used = 0usize;

    // 1. Opening text (up to PREVIEW_OPENING_CHARS, or larger if no signal window).
    let opening_limit = if signal_idx.is_some() {
        PREVIEW_OPENING_CHARS
    } else {
        PREVIEW_MAX_CHARS.saturating_sub(350)
    };
    let mut actual_opening_end = start;
    for (offset, line) in doc_lines.iter().enumerate() {
        let sep = usize::from(!preview.is_empty());
        if used + sep >= opening_limit {
            break;
        }
        if sep > 0 {
            push_capped(&mut preview, &mut used, "\n", opening_limit);
        }
        push_capped(&mut preview, &mut used, line.text(), opening_limit);
        actual_opening_end = start + offset + 1;
    }

    // 2. First yield/ingredient window past the opening text, prefixed by its
    // nearest preceding heading or recipe title when present.
    if let Some(sig) = signal_idx.filter(|&sig| sig >= actual_opening_end) {
        let window_limit = (used + 5 + PREVIEW_SIGNAL_WINDOW_CHARS).min(PREVIEW_MAX_CHARS);
        push_capped(&mut preview, &mut used, "\n...\n", window_limit);
        let search_back = sig.saturating_sub(25).max(actual_opening_end);
        let title_idx = (search_back..sig).rev().find(|&i| {
            let line = &book.lines[i];
            has_alnum_word(line.text()) && (line.clean.heading.is_some() || book.title_like(i))
        });
        let mut emitted_any = false;
        if let Some(t_idx) = title_idx {
            push_capped(
                &mut preview,
                &mut used,
                book.lines[t_idx].text(),
                window_limit,
            );
            emitted_any = true;
        }
        let mut lines_taken = 0usize;
        for line in &book.lines[sig..end] {
            if used >= window_limit || lines_taken >= 12 {
                break;
            }
            let text = line.text();
            if !has_alnum_word(text) {
                continue;
            }
            if emitted_any {
                push_capped(&mut preview, &mut used, "\n", window_limit);
            }
            push_capped(&mut preview, &mut used, text, window_limit);
            emitted_any = true;
            lines_taken += 1;
        }
    }

    // 3. Representative headings / recipe titles not already shown as a line in preview.
    let preview_lines: HashSet<String> = preview
        .lines()
        .map(|line| line.trim().to_lowercase())
        .collect();
    let remaining_titles: Vec<&str> = rep_titles
        .iter()
        .map(String::as_str)
        .filter(|t| !preview_lines.contains(&t.to_lowercase()))
        .collect();
    if !remaining_titles.is_empty() && used + 24 < PREVIEW_MAX_CHARS {
        push_capped(
            &mut preview,
            &mut used,
            "\n...\nHeadings: ",
            PREVIEW_MAX_CHARS,
        );
        for (i, title) in remaining_titles.iter().enumerate() {
            if used >= PREVIEW_MAX_CHARS {
                break;
            }
            if i > 0 {
                if used + 2 >= PREVIEW_MAX_CHARS {
                    break;
                }
                push_capped(&mut preview, &mut used, "; ", PREVIEW_MAX_CHARS);
            }
            push_capped(&mut preview, &mut used, title, PREVIEW_MAX_CHARS);
        }
    }

    preview
}

/// Build one [`SectionSummary`] per spine document in `book`.
pub fn section_summaries(book: &BookLines) -> Vec<SectionSummary> {
    book.docs
        .iter()
        .map(|doc| {
            let end = (doc.first_line + doc.len).min(book.lines.len());
            let mut char_count = 0usize;
            let mut quantity_lines = 0usize;
            let mut has_yield = false;
            let mut headings = Vec::new();
            for idx in doc.first_line..end {
                let line = &book.lines[idx];
                let text = line.text();
                char_count += text.len();
                if book.quantity_like(idx) {
                    quantity_lines += 1;
                }
                if looks_like_yield(text) {
                    has_yield = true;
                }
                if line.clean.heading.is_some() && headings.len() < 8 {
                    headings.push(text.to_string());
                }
            }
            let preview = build_section_preview(book, doc);
            SectionSummary {
                doc_index: doc.index,
                doc_path: doc.path.clone(),
                first_line: doc.first_line,
                line_count: doc.len,
                char_count,
                quantity_lines,
                has_yield,
                headings,
                preview,
            }
        })
        .collect()
}

/// Returns `true` when `summary` carries strong deterministic signals of
/// extractable recipes (at least 4 quantity lines, or a yield statement paired
/// with at least 2 quantity lines).
pub const fn has_strong_recipe_signals(summary: &SectionSummary) -> bool {
    summary.quantity_lines >= 4 || (summary.has_yield && summary.quantity_lines >= 2)
}

/// Deterministic recipe-signal guard applied after triage classification.
///
/// Any spine document with strong recipe signals MUST NOT be dropped as
/// `EssayOrTechnique`, `TocOrIndex`, or `FrontOrBackMatter`: promote it to
/// [`SectionClass::MultiRecipe`] or [`SectionClass::SingleRecipe`] so full
/// recipe chapters opening with narrative essays are never discarded.
pub const fn guard_section_class(summary: &SectionSummary, class: SectionClass) -> SectionClass {
    if class.has_recipes() || !has_strong_recipe_signals(summary) {
        return class;
    }
    if summary.quantity_lines >= 12
        || summary.headings.len() >= 3
        || summary.char_count >= crate::chunk::CHUNK_BUDGET
    {
        SectionClass::MultiRecipe
    } else {
        SectionClass::SingleRecipe
    }
}

fn doc_has_strong_recipe_signals(book: &BookLines, doc: &crate::lines::DocSpan) -> bool {
    let end = (doc.first_line + doc.len).min(book.lines.len());
    let mut quantity_lines = 0usize;
    let mut has_yield = false;
    for idx in doc.first_line..end {
        if book.quantity_like(idx) {
            quantity_lines += 1;
        }
        if looks_like_yield(book.lines[idx].text()) {
            has_yield = true;
        }
        if quantity_lines >= 4 || (has_yield && quantity_lines >= 2) {
            return true;
        }
    }
    false
}

fn normalize_words(text: &str) -> String {
    text.to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn is_structural_code_prefix(tok: &str) -> bool {
    let prefix = tok.trim_end_matches(|c: char| c.is_ascii_digit());
    prefix.len() < tok.len()
        && matches!(
            prefix,
            "c" | "ch" | "chap" | "chapter" | "p" | "pg" | "page" | "fm" | "bm" | "sec" | "part"
        )
}

/// Normalize a spine document's filename stem (without directory or extension)
/// into space-separated whole words for exact front-matter / TOC matching.
fn doc_stem_phrase(doc_path: &str) -> String {
    let file = doc_path.rsplit(['/', '\\']).next().unwrap_or(doc_path);
    let stem = file.rsplit_once('.').map_or(file, |(base, _)| base);
    let raw: Vec<String> = stem
        .to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .collect();

    let mut words: Vec<&str> = Vec::with_capacity(raw.len());
    for (idx, tok) in raw.iter().enumerate() {
        if tok.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        if idx == 0 && raw.len() > 1 && is_structural_code_prefix(tok) {
            continue;
        }
        let trimmed = tok.trim_end_matches(|c: char| c.is_ascii_digit());
        if !trimmed.is_empty() {
            words.push(trimmed);
        }
    }
    words.join(" ")
}

fn is_toc_or_index_stem(stem: &str) -> bool {
    matches!(
        stem,
        "toc"
            | "contents"
            | "table of contents"
            | "index"
            | "recipe index"
            | "subject index"
            | "general index"
            | "alphabetical index"
            | "index of recipes"
            | "nav"
            | "navigation"
            | "front toc"
            | "back index"
            | "book index"
    )
}

fn is_toc_or_index_heading(heading: &str) -> bool {
    let norm = normalize_words(heading);
    matches!(
        norm.as_str(),
        "toc"
            | "contents"
            | "table of contents"
            | "index"
            | "recipe index"
            | "subject index"
            | "general index"
            | "alphabetical index"
            | "index of recipes"
            | "navigation"
    )
}

fn is_front_or_back_stem(stem: &str) -> bool {
    matches!(
        stem,
        "cover"
            | "front cover"
            | "back cover"
            | "frontcover"
            | "backcover"
            | "cover page"
            | "coverpage"
            | "title"
            | "title page"
            | "titlepage"
            | "half title"
            | "halftitle"
            | "copyright"
            | "copyright page"
            | "colophon"
            | "dedication"
            | "acknowledgment"
            | "acknowledgments"
            | "acknowledgement"
            | "acknowledgements"
            | "about the author"
            | "about the authors"
            | "about author"
            | "also by"
            | "praise"
            | "praise for"
            | "epigraph"
            | "bibliography"
            | "credits"
            | "photo credits"
            | "image credits"
            | "permissions"
            | "imprint"
            | "front matter"
            | "frontmatter"
            | "back matter"
            | "backmatter"
            | "end matter"
            | "endmatter"
            | "next reads"
            | "newsletter"
            | "adcard"
            | "ad card"
    )
}

fn starts_with_whole_phrase(text: &str, prefix: &str) -> bool {
    text.strip_prefix(prefix)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
}

fn is_front_or_back_heading(heading: &str) -> bool {
    let norm = normalize_words(heading);
    if matches!(
        norm.as_str(),
        "cover"
            | "front cover"
            | "back cover"
            | "title page"
            | "half title"
            | "copyright"
            | "copyright notice"
            | "copyright page"
            | "colophon"
            | "dedication"
            | "acknowledgment"
            | "acknowledgments"
            | "acknowledgement"
            | "acknowledgements"
            | "about the author"
            | "about the authors"
            | "about the chef"
            | "about this book"
            | "also by"
            | "praise"
            | "epigraph"
            | "bibliography"
            | "credits"
            | "photo credits"
            | "image credits"
            | "illustration credits"
            | "permissions"
            | "imprint"
            | "front matter"
            | "back matter"
    ) {
        return true;
    }
    const PREFIXES: &[&str] = &[
        "copyright",
        "also by",
        "praise for",
        "about the author",
        "about the authors",
        "dedication",
        "acknowledgments",
        "acknowledgements",
        "colophon",
        "permissions",
        "photo credits",
        "image credits",
    ];
    PREFIXES.iter().any(|p| starts_with_whole_phrase(&norm, p))
}

/// Deterministic fallback classifier for spine sections.
pub fn heuristic_classify_section(summary: &SectionSummary) -> SectionClass {
    let has_recipe_signals = summary.quantity_lines >= 2 || summary.has_yield;

    if !has_recipe_signals {
        let stem = doc_stem_phrase(&summary.doc_path);
        if is_toc_or_index_stem(&stem)
            || summary.headings.iter().any(|h| is_toc_or_index_heading(h))
        {
            return SectionClass::TocOrIndex;
        }
        if is_front_or_back_stem(&stem)
            || summary.headings.iter().any(|h| is_front_or_back_heading(h))
        {
            return SectionClass::FrontOrBackMatter;
        }
    }

    if summary.quantity_lines >= 2 || (summary.has_yield && summary.quantity_lines >= 1) {
        if summary.quantity_lines >= 12 || summary.headings.len() >= 3 {
            SectionClass::MultiRecipe
        } else {
            SectionClass::SingleRecipe
        }
    } else if summary.line_count == 0 {
        SectionClass::FrontOrBackMatter
    } else {
        SectionClass::EssayOrTechnique
    }
}

/// Tokenize an image path on `/`, `\`, `_`, `-`, `.` into normalized tokens
/// (lowercased, with trailing digits stripped so `icon01.png` -> `icon` while
/// `iconic.jpg` stays `iconic`).
fn image_path_tokens(path: &str) -> Vec<String> {
    path.to_ascii_lowercase()
        .split(['/', '\\', '_', '-', '.'])
        .filter(|t| !t.is_empty())
        .map(|t| {
            let trimmed = t.trim_end_matches(|c: char| c.is_ascii_digit());
            if trimmed.is_empty() { t } else { trimmed }.to_string()
        })
        .collect()
}

fn has_decorative_path_token(path: &str) -> bool {
    const DECORATIVE_TOKENS: &[&str] = &[
        "logo",
        "logos",
        "icon",
        "icons",
        "ornament",
        "ornaments",
        "dingbat",
        "dingbats",
        "divider",
        "dividers",
        "flourish",
        "flourishes",
        "publisher",
        "colophon",
        "imprint",
        "separator",
        "separators",
        "watermark",
        "qrcode",
        "barcode",
        "social",
        "nextreads",
        "headshot",
    ];
    let tokens = image_path_tokens(path);
    if tokens
        .iter()
        .any(|t| DECORATIVE_TOKENS.contains(&t.as_str()))
    {
        return true;
    }
    tokens.array_windows().any(|[a, b]| {
        matches!(
            (a.as_str(), b.as_str()),
            ("next", "reads") | ("qr", "code") | ("bar", "code")
        )
    })
}

fn has_process_word(text: &str) -> bool {
    const PROCESS_TOKENS: &[&str] = &[
        "step",
        "steps",
        "process",
        "technique",
        "howto",
        "method",
        "folding",
        "shaping",
        "rolling",
        "kneading",
        "whisking",
    ];
    let tokens: Vec<String> = text
        .to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(|t| {
            let trimmed = t.trim_end_matches(|c: char| c.is_ascii_digit());
            if trimmed.is_empty() { t } else { trimmed }.to_string()
        })
        .collect();
    if tokens.iter().any(|t| PROCESS_TOKENS.contains(&t.as_str())) {
        return true;
    }
    tokens.array_windows().any(|[a, b]| a == "how" && b == "to")
}

/// Deterministic fallback classifier for item images.
pub fn heuristic_classify_image(summary: &ImageSummary) -> ImageClass {
    if has_decorative_path_token(&summary.path) {
        return ImageClass::DecorativeOrLogo;
    }
    if has_process_word(&summary.path)
        || summary.alt.as_deref().is_some_and(has_process_word)
        || summary.caption.as_deref().is_some_and(has_process_word)
    {
        return ImageClass::ProcessStep;
    }
    ImageClass::FinishedDish
}

/// Deterministic fallback QA gate for an extracted chunk.
pub fn heuristic_qa_chunk(summary: &ChunkQaSummary) -> QaVerdict {
    if summary.ignored_quantity_lines >= 4
        || summary.flags.iter().any(|f| {
            matches!(
                f.as_str(),
                "missing_nav_title" | "recipe_without_steps" | "truncated"
            )
        })
    {
        QaVerdict::Escalate
    } else {
        QaVerdict::Pass
    }
}

/// Chunk only the spine sections classified as containing recipes
/// (`SingleRecipe` / `MultiRecipe`), completely skipping `FrontOrBackMatter`,
/// `TocOrIndex`, and `EssayOrTechnique` BEFORE chunking so non-recipe matter
/// never bleeds into recipe chunks. Global line indices are preserved.
pub fn chunk_triaged_sections(
    book: &BookLines,
    classifications: &[(usize, SectionClass)],
    opts: &crate::chunk::ChunkOptions,
) -> Vec<Chunk> {
    let doc_by_index: HashMap<usize, &crate::lines::DocSpan> =
        book.docs.iter().map(|d| (d.index, d)).collect();
    let kept_docs: HashSet<usize> = classifications
        .iter()
        .filter(|(doc, class)| {
            class.has_recipes()
                || doc_by_index
                    .get(doc)
                    .is_some_and(|span| doc_has_strong_recipe_signals(book, span))
        })
        .map(|(doc, _)| *doc)
        .collect();

    // Merge contiguous kept docs into line ranges so recipes spanning adjacent
    // kept docs (like page-split EPUBs or multi-page PDF recipes) stay whole.
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for doc in &book.docs {
        if doc.len == 0 || !kept_docs.contains(&doc.index) {
            continue;
        }
        let start = doc.first_line;
        let end = (doc.first_line + doc.len).min(book.lines.len());
        if let Some((_, prev_end)) = ranges.last_mut()
            && *prev_end == start
        {
            *prev_end = end;
        } else {
            ranges.push((start, end));
        }
    }

    let mut out = Vec::new();
    for (start, end) in ranges {
        for mut c in crate::chunk::chunk_range(book, start, end, opts) {
            c.index = out.len();
            c.id = format!("k{:03}", c.index);
            out.push(c);
        }
    }
    out
}

/// Filter pre-built chunks according to spine section triage: drop chunks whose
/// lines belong exclusively to skipped sections (`FrontOrBackMatter`,
/// `TocOrIndex`, `EssayOrTechnique`).
pub fn filter_chunks_by_triage(
    chunks: &[Chunk],
    book: &BookLines,
    classifications: &[(usize, SectionClass)],
) -> Vec<Chunk> {
    let doc_by_index: HashMap<usize, &crate::lines::DocSpan> =
        book.docs.iter().map(|d| (d.index, d)).collect();
    let kept_docs: HashSet<usize> = classifications
        .iter()
        .filter(|(doc, class)| {
            class.has_recipes()
                || doc_by_index
                    .get(doc)
                    .is_some_and(|span| doc_has_strong_recipe_signals(book, span))
        })
        .map(|(doc, _)| *doc)
        .collect();
    chunks
        .iter()
        .filter(|chunk| {
            (chunk.start..chunk.end).any(|idx| {
                book.lines
                    .get(idx)
                    .is_some_and(|line| kept_docs.contains(&line.doc))
            })
        })
        .enumerate()
        .map(|(new_index, chunk)| {
            let mut c = chunk.clone();
            c.index = new_index;
            c
        })
        .collect()
}

/// Progress context reported while filtering chapter images.
#[derive(Debug, Clone, Copy)]
pub struct ImageFilterProgress {
    pub started: Timestamp,
    pub recipes_so_far: usize,
    pub cost_so_far_usd: f64,
}

/// Run image triage across every assembled item with bounded concurrency,
/// dropping `DecorativeOrLogo` images and keeping multiple `FinishedDish` /
/// `ProcessStep` photos per item.
pub async fn filter_chapter_images<D: DecisionTransport>(
    chapters: &mut [Chapter],
    decision: &D,
    cancel: &CancelToken,
) {
    let _ = filter_chapter_images_with_progress(
        chapters,
        decision,
        DEFAULT_TRIAGE_CONCURRENCY,
        ImageFilterProgress {
            started: Timestamp::now(),
            recipes_so_far: 0,
            cost_so_far_usd: 0.0,
        },
        cancel,
        &mut |_| {},
    )
    .await;
}

/// Run image triage across every assembled item with bounded concurrency and
/// live [`Progress`] updates (`Phase::Assemble`), preserving per-item photo
/// order. Returns `true` if cancelled before all images settled; any
/// unclassified photos remain attached.
pub async fn filter_chapter_images_with_progress<D: DecisionTransport>(
    chapters: &mut [Chapter],
    decision: &D,
    concurrency: usize,
    progress_ctx: ImageFilterProgress,
    cancel: &CancelToken,
    progress: ProgressSink<'_>,
) -> bool {
    let ImageFilterProgress {
        started,
        recipes_so_far,
        cost_so_far_usd,
    } = progress_ctx;
    let mut jobs: Vec<ImageSummary> = Vec::new();
    for chapter in chapters.iter() {
        for item in &chapter.items {
            let item_title = item.title().to_string();
            for photo in item.photos() {
                jobs.push(ImageSummary {
                    path: photo.path.clone(),
                    mime: photo.mime.clone(),
                    alt: photo.alt.clone(),
                    caption: photo.caption.clone(),
                    item_title: item_title.clone(),
                });
            }
        }
    }

    let total = jobs.len();
    if total == 0 {
        return false;
    }
    if cancel.is_cancelled() {
        return true;
    }

    let emit = |progress: ProgressSink<'_>, done: usize, in_flight: usize, failed: usize| {
        progress(Progress {
            phase: Phase::Assemble,
            done,
            total,
            in_flight,
            failed,
            cached: 0,
            recipes_so_far,
            cost_so_far_usd,
            elapsed_ms: crate::elapsed_ms(started, Timestamp::now()),
            eta: Eta {
                remaining_low_ms: 0,
                remaining_high_ms: 0,
                projected_cost_usd: cost_so_far_usd,
            },
            active_models: Vec::new(),
        });
    };

    let mut decisions: Vec<Option<bool>> = vec![None; total];
    let in_flight_counter = AtomicUsize::new(0);
    let mut done = 0usize;
    let mut failed = 0usize;

    emit(progress, 0, 0, 0);

    {
        let mut stream = stream::iter(jobs.into_iter().enumerate())
            .map(async |(pos, summary)| {
                if cancel.is_cancelled() {
                    return None;
                }
                in_flight_counter.fetch_add(1, Ordering::Relaxed);
                let _guard = std::mem::DropGuard::new(&in_flight_counter, |counter| {
                    counter.fetch_sub(1, Ordering::Relaxed);
                });
                let (keep, is_failed) = match decision.classify_image(&summary, cancel).await {
                    Ok(class) => (class.keep(), false),
                    Err(TransportError::Cancelled) => return None,
                    // Fall back to heuristic on transport error rather than losing photos.
                    Err(_) => (heuristic_classify_image(&summary).keep(), true),
                };
                Some((pos, keep, is_failed))
            })
            .buffer_unordered(concurrency.max(1));

        loop {
            let next = futures::select_biased! {
                _ = cancel.cancelled().fuse() => None,
                item = stream.next().fuse() => item,
            };
            let Some(item) = next else {
                break;
            };
            let Some((pos, keep, is_failed)) = item else {
                break;
            };
            decisions[pos] = Some(keep);
            done += 1;
            if is_failed {
                failed += 1;
            }
            emit(
                progress,
                done,
                in_flight_counter.load(Ordering::Relaxed),
                failed,
            );
        }
    }

    let mut cursor = 0usize;
    for chapter in chapters.iter_mut() {
        for item in chapter.items.iter_mut() {
            let photos = std::mem::take(item.photos_mut());
            let mut kept = Vec::with_capacity(photos.len());
            for photo in photos {
                let keep = decisions[cursor].unwrap_or(true);
                cursor += 1;
                if keep {
                    kept.push(photo);
                }
            }
            *item.photos_mut() = kept;
        }
    }

    cancel.is_cancelled() && done < total
}

#[cfg(test)]
mod tests {
    use super::*;

    fn section(
        doc_path: &str,
        headings: &[&str],
        preview: &str,
        quantity_lines: usize,
        has_yield: bool,
    ) -> SectionSummary {
        SectionSummary {
            doc_index: 0,
            doc_path: doc_path.into(),
            first_line: 0,
            line_count: 10,
            char_count: preview.len(),
            quantity_lines,
            has_yield,
            headings: headings.iter().map(|h| (*h).to_string()).collect(),
            preview: preview.into(),
        }
    }

    fn image(path: &str, alt: Option<&str>, caption: Option<&str>) -> ImageSummary {
        ImageSummary {
            path: path.into(),
            mime: "image/jpeg".into(),
            alt: alt.map(str::to_string),
            caption: caption.map(str::to_string),
            item_title: "Roast Chicken".into(),
        }
    }

    #[test]
    fn section_triage_does_not_drop_recipes_on_substrings_or_body_prose() {
        // "cover and bake" and "discovery" in body text must never trigger FrontOrBackMatter.
        assert_eq!(
            heuristic_classify_section(&section(
                "OEBPS/text/ch04.xhtml",
                &["Braised Lamb"],
                "Cover and bake at 350F until tender. A culinary discovery.",
                2,
                false,
            )),
            SectionClass::SingleRecipe
        );
        // Even with 0 quantity lines (an essay/technique), "cover and bake" / "discovery"
        // in body prose must not be classified as FrontOrBackMatter.
        assert_eq!(
            heuristic_classify_section(&section(
                "OEBPS/text/ch04.xhtml",
                &["Roasting Technique"],
                "Cover and bake slowly; this discovery changes how you roast.",
                0,
                false,
            )),
            SectionClass::EssayOrTechnique
        );
        // "Navarin" must not match "nav", "Stock" must not match "toc", "Discovery" must not match "cover".
        assert_eq!(
            heuristic_classify_section(&section(
                "OEBPS/text/ch05-navarin-of-lamb.xhtml",
                &["Navarin of Lamb"],
                "A classic French stew.",
                0,
                false,
            )),
            SectionClass::EssayOrTechnique
        );
        assert_eq!(
            heuristic_classify_section(&section(
                "OEBPS/text/ch02-chicken-stock.xhtml",
                &["Chicken Stock"],
                "Simmer bones gently.",
                2,
                false,
            )),
            SectionClass::SingleRecipe
        );
        // Sections with quantity_lines >= 2 are never FrontOrBackMatter or TocOrIndex,
        // even if a filename or heading looks front-matter-like.
        assert_eq!(
            heuristic_classify_section(&section(
                "OEBPS/text/cover.xhtml",
                &["Cover"],
                "1 cup flour\n2 eggs",
                2,
                false,
            )),
            SectionClass::SingleRecipe
        );
        assert_eq!(
            heuristic_classify_section(&section(
                "OEBPS/text/index.xhtml",
                &["Index"],
                "1 cup broth\n2 tbsp butter",
                2,
                false,
            )),
            SectionClass::SingleRecipe
        );
    }

    #[test]
    fn section_triage_still_catches_real_front_matter_and_toc() {
        assert_eq!(
            heuristic_classify_section(&section(
                "OEBPS/text/01_toc.xhtml",
                &["Table of Contents"],
                "Chapter 1 ... 12",
                0,
                false,
            )),
            SectionClass::TocOrIndex
        );
        assert_eq!(
            heuristic_classify_section(&section(
                "OEBPS/text/nav.xhtml",
                &["Navigation"],
                "Contents",
                0,
                false,
            )),
            SectionClass::TocOrIndex
        );
        assert_eq!(
            heuristic_classify_section(&section(
                "OEBPS/text/bm01_index.xhtml",
                &["Recipe Index"],
                "Apples, 12",
                0,
                false,
            )),
            SectionClass::TocOrIndex
        );
        assert_eq!(
            heuristic_classify_section(&section(
                "OEBPS/text/cover.xhtml",
                &["Cover"],
                "",
                0,
                false,
            )),
            SectionClass::FrontOrBackMatter
        );
        assert_eq!(
            heuristic_classify_section(&section(
                "page-0001",
                &["Copyright 2026 Synthetic Press"],
                "All rights reserved.",
                0,
                false,
            )),
            SectionClass::FrontOrBackMatter
        );
    }

    #[test]
    fn image_triage_does_not_drop_dish_photos_from_caption_prose() {
        assert_eq!(
            heuristic_classify_image(&image(
                "OEBPS/images/roast-01.jpg",
                Some("Golden roast chicken"),
                Some("Our iconic roast chicken for Sunday dinner"),
            )),
            ImageClass::FinishedDish
        );
        assert_eq!(
            heuristic_classify_image(&image(
                "OEBPS/images/dish-02.jpg",
                None,
                Some("Photo by the author at the market"),
            )),
            ImageClass::FinishedDish
        );
        assert_eq!(
            heuristic_classify_image(&image(
                "OEBPS/images/pasta.jpg",
                Some("Fresh tagliatelle"),
                Some("The golden rule of pasta dough"),
            )),
            ImageClass::FinishedDish
        );
        assert_eq!(
            heuristic_classify_image(&image(
                "OEBPS/images/feast.jpg",
                None,
                Some("A platter built for social gatherings"),
            )),
            ImageClass::FinishedDish
        );
        // Path tokens must match whole segments, never substrings like "iconic".
        assert_eq!(
            heuristic_classify_image(&image("OEBPS/images/iconic-roast.jpg", None, None)),
            ImageClass::FinishedDish
        );
    }

    #[test]
    fn image_triage_drops_decorative_path_tokens_and_keeps_process_steps() {
        for path in [
            "OEBPS/images/publisher-logo.png",
            "OEBPS/images/icon_01.svg",
            "OEBPS/images/chapter-ornament.png",
            "OEBPS/images/section_divider.png",
            "OEBPS/images/colophon.jpg",
            "OEBPS/images/next-reads-banner.jpg",
            "OEBPS/images/social_share.png",
            "OEBPS/images/qrcode.png",
            "OEBPS/images/qr-code-02.png",
            "OEBPS/images/barcode.svg",
        ] {
            assert_eq!(
                heuristic_classify_image(&image(path, None, None)),
                ImageClass::DecorativeOrLogo,
                "expected decorative for {path}"
            );
        }
        assert_eq!(
            heuristic_classify_image(&image(
                "OEBPS/images/pdf-p12-process-step-1.jpg",
                Some("Folding the dough"),
                None,
            )),
            ImageClass::ProcessStep
        );
    }

    #[test]
    fn section_preview_surfaces_recipe_window_and_headings_past_long_intro_essay() {
        let intro_para = "A long narrative travelogue paragraph describing markets, streets, cafés, and morning rituals across the city before any recipe appears. ".repeat(6);
        let xhtml = format!(
            "<html><body>\
             <p class=\"chapter\">MORNING CHAPTER</p>\
             <p>{intro_para}</p>\
             <p>1 First historical street photograph</p>\
             <p>2 Second market stall photograph</p>\
             <p class=\"title\">SPICED SCRAMBLED EGGS</p>\
             <p>A comforting breakfast dish enjoyed with warm toasted bread.</p>\
             <p>SERVES 4</p>\
             <p>6 large eggs</p>\
             <p>2 tbsp butter</p>\
             <p>1 tsp ground cumin</p>\
             <p>1.Heat the butter in a pan.</p>\
             <p class=\"title\">CARDAMOM PORRIDGE</p>\
             <p>SERVES 2</p>\
             <p>1 cup rolled oats</p>\
             <p>2 cups whole milk</p>\
             <p>1/2 tsp crushed cardamom</p>\
             <p>1.Simmer gently until creamy.</p>\
             </body></html>"
        );
        let doc = crate::epub::open::SpineDoc {
            index: 0,
            path: "OEBPS/xhtml/05_breakfast.xhtml".into(),
            xhtml,
        };
        let book = BookLines::build(&[doc], &crate::epub::nav::Nav::default());
        let summaries = section_summaries(&book);
        assert_eq!(summaries.len(), 1);
        let summary = &summaries[0];

        assert!(summary.has_yield);
        assert!(summary.quantity_lines >= 6);
        assert!(
            summary.preview.chars().count() <= PREVIEW_MAX_CHARS,
            "preview exceeded max chars: {}",
            summary.preview.chars().count()
        );
        // Opening narrative text is present.
        assert!(summary.preview.contains("MORNING CHAPTER"));
        // Explicit yield window wins over earlier numbered photo captions.
        assert!(
            summary.preview.contains("SPICED SCRAMBLED EGGS"),
            "preview should include first recipe title: {}",
            summary.preview
        );
        assert!(
            summary.preview.contains("SERVES 4"),
            "preview should include yield line: {}",
            summary.preview
        );
        assert!(
            summary.preview.contains("6 large eggs"),
            "preview should include ingredient lines: {}",
            summary.preview
        );
        assert!(
            summary.preview.contains("CARDAMOM PORRIDGE"),
            "preview should list later recipe titles: {}",
            summary.preview
        );
    }

    #[test]
    fn guard_section_class_promotes_strong_recipe_signals_and_keeps_real_non_recipes() {
        let chapter_summary = SectionSummary {
            doc_index: 1,
            doc_path: "OEBPS/xhtml/10_dinner.xhtml".into(),
            first_line: 0,
            line_count: 120,
            char_count: 20_000,
            quantity_lines: 30,
            has_yield: true,
            headings: vec![],
            preview: "Opening essay...".into(),
        };
        for dropped in [
            SectionClass::EssayOrTechnique,
            SectionClass::FrontOrBackMatter,
            SectionClass::TocOrIndex,
        ] {
            assert_eq!(
                guard_section_class(&chapter_summary, dropped),
                SectionClass::MultiRecipe
            );
        }

        let single_recipe = SectionSummary {
            doc_index: 2,
            doc_path: "OEBPS/xhtml/11_sauce.xhtml".into(),
            first_line: 120,
            line_count: 15,
            char_count: 800,
            quantity_lines: 2,
            has_yield: true,
            headings: vec!["Quick Sauce".into()],
            preview: "Quick Sauce\nMakes 1 cup\n1 cup tomatoes\n1 tbsp olive oil".into(),
        };
        assert_eq!(
            guard_section_class(&single_recipe, SectionClass::EssayOrTechnique),
            SectionClass::SingleRecipe
        );

        let pure_essay = SectionSummary {
            doc_index: 3,
            doc_path: "OEBPS/xhtml/02_intro.xhtml".into(),
            first_line: 135,
            line_count: 20,
            char_count: 3_000,
            quantity_lines: 1,
            has_yield: false,
            headings: vec!["Introduction".into()],
            preview: "Thoughts on seasonal cooking.".into(),
        };
        assert_eq!(
            guard_section_class(&pure_essay, SectionClass::EssayOrTechnique),
            SectionClass::EssayOrTechnique
        );
        assert_eq!(
            guard_section_class(&pure_essay, SectionClass::FrontOrBackMatter),
            SectionClass::FrontOrBackMatter
        );
    }

    #[test]
    fn chunk_triaged_sections_guards_and_splits_long_misclassified_recipe_chapter() {
        let mut body = String::from("<p>An opening essay about pantry staples.</p>");
        for r in 0..8 {
            body.push_str(&format!(
                "<h2>Synthetic Dish {r}</h2><p>Serves 4</p>\
                 <p>2 cups ingredient alpha {r}</p>\
                 <p>1 tbsp ingredient beta {r}</p>\
                 <p>1 tsp spice gamma {r}</p>\
                 <p>1.Cook slowly for 25 minutes until fragrant and tender, stirring occasionally to build depth of flavour for dish {r}.</p>"
            ));
        }
        let docs = [
            crate::epub::open::SpineDoc {
                index: 0,
                path: "OEBPS/xhtml/00_dedication.xhtml".into(),
                xhtml: "<html><body><p>For everyone who loves to cook.</p></body></html>".into(),
            },
            crate::epub::open::SpineDoc {
                index: 1,
                path: "OEBPS/xhtml/01_mains.xhtml".into(),
                xhtml: format!("<html><body>{body}</body></html>"),
            },
        ];
        let book = BookLines::build(&docs, &crate::epub::nav::Nav::default());
        // Hostile triage marks BOTH docs as EssayOrTechnique.
        let classifications = [
            (0, SectionClass::EssayOrTechnique),
            (1, SectionClass::EssayOrTechnique),
        ];
        let chunks = chunk_triaged_sections(
            &book,
            &classifications,
            &crate::chunk::ChunkOptions {
                budget: 500,
                slack: 150,
            },
        );
        // Doc 0 (dedication, no recipe signals) stays dropped; doc 1 survives AND splits into multiple chunks.
        assert!(
            chunks.len() >= 2,
            "expected long promoted chapter to split into multiple chunks, got {}",
            chunks.len()
        );
        assert_eq!(chunks[0].start, book.docs[1].first_line);
        assert_eq!(
            chunks.last().map(|c| c.end),
            Some(book.docs[1].first_line + book.docs[1].len)
        );
    }
}
