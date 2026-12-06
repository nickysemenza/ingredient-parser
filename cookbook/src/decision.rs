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

use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};

use futures::{FutureExt, StreamExt, stream};
use jiff::Timestamp;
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

pub(crate) struct InFlightGuard<'a>(&'a AtomicUsize);

impl<'a> InFlightGuard<'a> {
    pub(crate) fn enter(counter: &'a AtomicUsize) -> Self {
        counter.fetch_add(1, Ordering::Relaxed);
        Self(counter)
    }
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Classification of one spine document / section during pre-extraction triage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[cfg_attr(feature = "wasm", derive(tsify_next::Tsify))]
#[cfg_attr(feature = "wasm", tsify(into_wasm_abi, from_wasm_abi))]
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
pub struct SectionSummary {
    pub doc_index: usize,
    pub doc_path: String,
    pub first_line: usize,
    pub line_count: usize,
    pub char_count: usize,
    pub quantity_lines: usize,
    pub has_yield: bool,
    pub headings: Vec<String>,
    /// Leading preview text (capped around 400 characters) for classification.
    pub preview: String,
}

/// Classification of a candidate photo attached to an extracted item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[cfg_attr(feature = "wasm", derive(tsify_next::Tsify))]
#[cfg_attr(feature = "wasm", tsify(into_wasm_abi, from_wasm_abi))]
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
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DecisionResponse {
    Section { class: SectionClass },
    Image { class: ImageClass },
    Qa { verdict: QaVerdict },
}

/// Optional triage and QA transport.
#[allow(async_fn_in_trait)]
pub trait DecisionTransport {
    async fn classify_section(
        &self,
        summary: &SectionSummary,
        cancel: &CancelToken,
    ) -> Result<SectionClass, TransportError>;

    async fn classify_image(
        &self,
        summary: &ImageSummary,
        cancel: &CancelToken,
    ) -> Result<ImageClass, TransportError>;

    async fn qa_chunk(
        &self,
        summary: &ChunkQaSummary,
        cancel: &CancelToken,
    ) -> Result<QaVerdict, TransportError>;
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
            let mut preview = String::new();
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
                if preview.len() < 400 {
                    if !preview.is_empty() {
                        preview.push('\n');
                    }
                    let remaining = 400usize.saturating_sub(preview.len());
                    for ch in text.chars().take(remaining) {
                        preview.push(ch);
                    }
                }
            }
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
    tokens.windows(2).any(|pair| {
        matches!(
            (pair[0].as_str(), pair[1].as_str()),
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
    tokens
        .windows(2)
        .any(|pair| pair[0] == "how" && pair[1] == "to")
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
    let kept_docs: HashSet<usize> = classifications
        .iter()
        .filter(|(_, class)| class.has_recipes())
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
    let kept_docs: HashSet<usize> = classifications
        .iter()
        .filter(|(_, class)| class.has_recipes())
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
        Timestamp::now(),
        0,
        0.0,
        cancel,
        &mut |_| {},
    )
    .await;
}

/// Run image triage across every assembled item with bounded concurrency and
/// live [`Progress`] updates (`Phase::Assemble`), preserving per-item photo
/// order. Returns `true` if cancelled before all images settled; any
/// unclassified photos remain attached.
#[allow(clippy::too_many_arguments)]
pub async fn filter_chapter_images_with_progress<D: DecisionTransport>(
    chapters: &mut [Chapter],
    decision: &D,
    concurrency: usize,
    started: Timestamp,
    recipes_so_far: usize,
    cost_so_far_usd: f64,
    cancel: &CancelToken,
    progress: ProgressSink<'_>,
) -> bool {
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
    let in_flight_ref = &in_flight_counter;
    let mut done = 0usize;
    let mut failed = 0usize;

    emit(progress, 0, 0, 0);

    {
        let mut stream = stream::iter(jobs.into_iter().enumerate())
            .map(move |(pos, summary)| async move {
                if cancel.is_cancelled() {
                    return None;
                }
                let _guard = InFlightGuard::enter(in_flight_ref);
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
}
