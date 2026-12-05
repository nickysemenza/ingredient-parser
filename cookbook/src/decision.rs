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

use serde::{Deserialize, Serialize};

use crate::chunk::Chunk;
use crate::lines::{BookLines, looks_like_yield};
use crate::model::{Chapter, ImageRef};
use crate::transport::{CancelToken, TransportError};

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

/// Deterministic fallback classifier for spine sections.
pub fn heuristic_classify_section(summary: &SectionSummary) -> SectionClass {
    let path_lower = summary.doc_path.to_ascii_lowercase();
    let heading_lower: String = summary
        .headings
        .iter()
        .map(|h| h.to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join(" ");
    let preview_lower = summary.preview.to_ascii_lowercase();

    let is_toc_or_index = ["toc", "contents", "index", "nav"]
        .iter()
        .any(|k| path_lower.contains(k) || heading_lower.contains(k));
    if is_toc_or_index && summary.quantity_lines < 3 && !summary.has_yield {
        return SectionClass::TocOrIndex;
    }

    let is_front_or_back = [
        "cover",
        "titlepage",
        "title-page",
        "title_page",
        "copyright",
        "colophon",
        "dedication",
        "acknowledg",
        "about the author",
        "about-the-author",
        "also by",
        "praise for",
        "epigraph",
        "bibliography",
        "credits",
        "permissions",
    ]
    .iter()
    .any(|k| path_lower.contains(k) || heading_lower.contains(k) || preview_lower.contains(k));
    if is_front_or_back && summary.quantity_lines < 3 && !summary.has_yield {
        return SectionClass::FrontOrBackMatter;
    }

    if summary.quantity_lines >= 3 || (summary.has_yield && summary.quantity_lines >= 1) {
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

/// Deterministic fallback classifier for item images.
pub fn heuristic_classify_image(summary: &ImageSummary) -> ImageClass {
    let haystack = format!(
        "{} {} {}",
        summary.path.to_ascii_lowercase(),
        summary.alt.as_deref().unwrap_or("").to_ascii_lowercase(),
        summary
            .caption
            .as_deref()
            .unwrap_or("")
            .to_ascii_lowercase()
    );
    const DECORATIVE: &[&str] = &[
        "logo",
        "icon",
        "ornament",
        "dingbat",
        "divider",
        "flourish",
        "publisher",
        "colophon",
        "imprint",
        "banner",
        "badge",
        "bullet",
        "rule",
        "separator",
        "watermark",
        "qrcode",
        "qr-code",
        "barcode",
        "social",
        "author",
        "headshot",
    ];
    if DECORATIVE.iter().any(|k| haystack.contains(k)) {
        return ImageClass::DecorativeOrLogo;
    }
    const PROCESS: &[&str] = &[
        "step",
        "process",
        "technique",
        "howto",
        "how-to",
        "method",
        "folding",
        "shaping",
        "rolling",
        "kneading",
        "whisking",
    ];
    if PROCESS.iter().any(|k| haystack.contains(k)) {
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

/// Run image triage across every assembled item, dropping `DecorativeOrLogo`
/// images and keeping multiple `FinishedDish` / `ProcessStep` photos per item.
pub async fn filter_chapter_images<D: DecisionTransport>(
    chapters: &mut [Chapter],
    decision: &D,
    cancel: &CancelToken,
) {
    for chapter in chapters.iter_mut() {
        for item in chapter.items.iter_mut() {
            if cancel.is_cancelled() {
                return;
            }
            let item_title = item.title().to_string();
            let photos: Vec<ImageRef> = std::mem::take(item.photos_mut());
            let mut kept = Vec::with_capacity(photos.len());
            for photo in photos {
                if cancel.is_cancelled() {
                    kept.push(photo);
                    continue;
                }
                let summary = ImageSummary {
                    path: photo.path.clone(),
                    mime: photo.mime.clone(),
                    alt: photo.alt.clone(),
                    caption: photo.caption.clone(),
                    item_title: item_title.clone(),
                };
                let keep = match decision.classify_image(&summary, cancel).await {
                    Ok(class) => class.keep(),
                    // Fall back to heuristic on transport error rather than losing photos.
                    Err(_) => heuristic_classify_image(&summary).keep(),
                };
                if keep {
                    kept.push(photo);
                }
            }
            *item.photos_mut() = kept;
        }
    }
}
