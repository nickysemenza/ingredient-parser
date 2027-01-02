//! Extract a structured recipe tree from an EPUB cookbook.
//!
//! The book is read into one cleaned line stream, cut into chunks, and each
//! chunk is sent to a model that answers with *line indices* — Rust copies the
//! text, so nothing is ever paraphrased. Deterministic validation and a
//! table-of-contents cross-check run on every book; a second model re-reads
//! only what was flagged. The result is a [`Cookbook`]: chapters of recipes,
//! techniques and essays with dependency edges, photos, and provenance, plus a
//! [`RunReport`] recording every call, its cost, and its outcome.
//!
//! Hosts differ only in the transport that carries a fully built gateway
//! request: native code uses reqwest, the browser hands it to a JavaScript
//! callback.

pub mod assemble;
#[cfg(feature = "native")]
pub mod bundle;
pub mod cache;
#[cfg(feature = "native")]
pub mod catalog;
pub mod chunk;
pub mod classify;
pub mod clock;
pub mod contract;
pub mod cost;
pub mod crosscheck;
pub mod decision;
pub mod epub;
mod error;
pub mod eta;
#[cfg(feature = "native")]
pub mod eval;
pub mod executor;
pub mod gateway;
#[cfg(feature = "native")]
pub mod harness;
pub mod library;
pub mod lines;
pub mod model;
pub mod models;
pub mod names;
#[cfg(feature = "native")]
pub mod native;
pub mod pages;
pub mod parse;
pub mod refs;
pub mod report;
pub mod run;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
pub mod transport;
pub mod validate;
// The JavaScript boundary only makes sense on wasm32; a native build with
// every feature on (coverage) must not compile it.
#[cfg(all(feature = "wasm", target_arch = "wasm32"))]
pub mod wasm;

pub use clock::Timestamp;
pub use cost::{Usage, cost_for_usage};
pub use decision::{
    ChunkQaSummary, DecisionRequest, DecisionResponse, DecisionTransport,
    HeuristicDecisionTransport, ImageClass, ImageSummary, QaVerdict, SectionClass, SectionSummary,
};
pub use error::{Error, Result};
pub use executor::{
    StructuredCallRequest, StructuredCallResponse, StructuredExecutor, StructuredModelTransport,
};
pub use model::*;
pub use pages::{BookMetadataInput, PageImageRef, PageInput};
pub use report::*;
pub use transport::{CancelToken, HttpRequest, HttpResponse, Transport, TransportError};

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};

use futures::{FutureExt, StreamExt, stream};

use crate::cache::ChunkCache;
use crate::chunk::{Chunk, ChunkOptions};
use crate::contract::{CONTRACT_VERSION, build_request};
use crate::epub::clean::extract_document_images;
use crate::epub::nav::Nav;
use crate::epub::open::{Package, read_image, sha256_hex};
use crate::executor::{ModelCall, ModelExecutor};
use crate::gateway::CallMeta;
use crate::lines::BookLines;
use crate::models::Model;
use crate::parse::LineParser;
use crate::run::{RunInput, run_with_decision};

/// Records per-stage wall times while opening a book.
struct StageTimer {
    mark: Timestamp,
    stages: Vec<StageTiming>,
}

impl StageTimer {
    fn new() -> Self {
        Self {
            mark: Timestamp::now(),
            stages: Vec::new(),
        }
    }

    fn record(&mut self, stage: Phase) {
        let now = Timestamp::now();
        self.stages.push(StageTiming {
            stage,
            ms: elapsed_ms(self.mark, now),
        });
        self.mark = now;
    }
}

/// An opened cookbook (EPUB archive or pre-extracted page stream): source
/// metadata plus everything derived without a model. Cheap to keep around;
/// `read_image` reads EPUB archive bytes on demand.
pub struct Book {
    bytes: Vec<u8>,
    package: Package,
    source: BookSource,
    nav: Nav,
    lines: BookLines,
    chunks: Vec<Chunk>,
    chunking: ChunkOptions,
    cover: Option<ImageRef>,
    page_images: Vec<PageImage>,
    open_stages: Vec<StageTiming>,
    #[cfg(feature = "native")]
    catalog_entries: Vec<catalog::Entry>,
    catalog_id: Option<String>,
}

impl Book {
    /// Open an EPUB, clean, read the contents, and chunk.
    pub fn open(bytes: Vec<u8>, label: impl Into<String>) -> Result<Book> {
        Self::open_with(bytes, label, &ChunkOptions::default())
    }

    pub fn open_with(
        bytes: Vec<u8>,
        label: impl Into<String>,
        chunking: &ChunkOptions,
    ) -> Result<Book> {
        let mut timer = StageTimer::new();
        let package = Package::parse(&bytes)?;
        let docs = package.spine_docs(&bytes)?;
        let sha256 = sha256_hex(&bytes);
        timer.record(Phase::Open);
        let nav = Nav::read(&bytes, &package);
        timer.record(Phase::Nav);
        let lines = BookLines::build(&docs, &nav);
        let page_images: Vec<PageImage> = docs
            .iter()
            .map(|doc| PageImage {
                page_index: doc.index,
                doc_path: doc.path.clone(),
                images: extract_document_images(&doc.xhtml, &doc.path),
            })
            .collect();
        timer.record(Phase::Clean);
        let chunks = chunk::chunk(&lines, chunking);
        timer.record(Phase::Chunk);
        let source = BookSource {
            label: label.into(),
            sha256,
            title: package.title.clone(),
            authors: package.authors.clone(),
            identifiers: package.identifiers.clone(),
            subjects: package.subjects.clone(),
            spine_docs: docs.len(),
            lines: lines.len(),
            layout: package.layout,
        };
        let cover = package.cover_ref();
        Ok(Book {
            bytes,
            package,
            source,
            nav,
            lines,
            chunks,
            chunking: *chunking,
            cover,
            page_images,
            open_stages: timer.stages,
            #[cfg(feature = "native")]
            catalog_entries: vec![],
            catalog_id: None,
        })
    }

    /// Open a pre-extracted page stream (such as a text-layer PDF extracted
    /// via browser `pdf.js` or CLI `pdftotext`) into the exact same pipeline.
    pub fn open_pages(pages: &[PageInput], metadata: BookMetadataInput) -> Result<Book> {
        Self::open_pages_with(pages, metadata, &ChunkOptions::default())
    }

    pub fn open_pages_with(
        pages: &[PageInput],
        metadata: BookMetadataInput,
        chunking: &ChunkOptions,
    ) -> Result<Book> {
        if pages.is_empty() {
            return Err(Error::Config("no pages provided".into()));
        }
        let mut timer = StageTimer::new();
        let sha256 = metadata
            .sha256
            .clone()
            .filter(|s| s.len() >= 8)
            .unwrap_or_else(|| pages::pages_sha256(pages, &metadata));
        timer.record(Phase::Open);
        let nav = Nav::default();
        timer.record(Phase::Nav);
        let (lines, page_images) = BookLines::build_from_pages(pages);
        timer.record(Phase::Clean);
        let chunks = chunk::chunk(&lines, chunking);
        timer.record(Phase::Chunk);
        let title = if metadata.title.is_empty() {
            metadata.label.clone()
        } else {
            metadata.title.clone()
        };
        let cover = metadata.cover.map(|c| c.into_image_ref(None));
        let package = Package {
            version: "pages".to_string(),
            title: title.clone(),
            authors: metadata.authors.clone(),
            identifiers: metadata.identifiers.clone(),
            subjects: metadata.subjects.clone(),
            manifest: Vec::new(),
            spine: Vec::new(),
            cover: None,
            ncx: None,
            nav: None,
            layout: metadata.layout,
        };
        let source = BookSource {
            label: metadata.label,
            sha256,
            title,
            authors: metadata.authors,
            identifiers: metadata.identifiers,
            subjects: metadata.subjects,
            spine_docs: pages.len(),
            lines: lines.len(),
            layout: metadata.layout,
        };
        Ok(Book {
            bytes: Vec::new(),
            package,
            source,
            nav,
            lines,
            chunks,
            chunking: *chunking,
            cover,
            page_images,
            open_stages: timer.stages,
            #[cfg(feature = "native")]
            catalog_entries: vec![],
            catalog_id: None,
        })
    }

    pub fn source(&self) -> &BookSource {
        &self.source
    }

    pub fn layout(&self) -> BookLayout {
        self.source.layout
    }

    pub fn page_images(&self) -> &[PageImage] {
        &self.page_images
    }

    pub fn section_summaries(&self) -> Vec<SectionSummary> {
        decision::section_summaries(&self.lines)
    }

    /// Classify every spine document / page section using `decision` with
    /// bounded concurrency, preserving original `doc_index` order.
    pub async fn triage_sections<D: DecisionTransport>(
        &self,
        decision: &D,
        cancel: &CancelToken,
    ) -> Vec<(usize, SectionClass)> {
        self.triage_sections_with_progress(
            decision,
            decision::DEFAULT_TRIAGE_CONCURRENCY,
            Timestamp::now(),
            cancel,
            &mut |_| {},
        )
        .await
    }

    /// Classify every spine document / page section using `decision` with
    /// bounded concurrency and live [`Progress`] updates (`Phase::Triage`),
    /// preserving original `doc_index` order.
    pub async fn triage_sections_with_progress<D: DecisionTransport>(
        &self,
        decision: &D,
        concurrency: usize,
        started: Timestamp,
        cancel: &CancelToken,
        progress: ProgressSink<'_>,
    ) -> Vec<(usize, SectionClass)> {
        let summaries = self.section_summaries();
        let total = summaries.len();
        if total == 0 || cancel.is_cancelled() {
            return Vec::new();
        }

        let emit = |progress: ProgressSink<'_>, done: usize, in_flight: usize, failed: usize| {
            progress(Progress {
                phase: Phase::Triage,
                done,
                total,
                in_flight,
                failed,
                cached: 0,
                recipes_so_far: 0,
                cost_so_far_usd: 0.0,
                elapsed_ms: elapsed_ms(started, Timestamp::now()),
                eta: Eta {
                    remaining_low_ms: 0,
                    remaining_high_ms: 0,
                    projected_cost_usd: 0.0,
                },
                active_models: Vec::new(),
            });
        };

        let mut results: Vec<Option<(usize, SectionClass)>> = vec![None; total];
        let in_flight_counter = AtomicUsize::new(0);
        let mut done = 0usize;
        let mut failed = 0usize;

        emit(progress, 0, 0, 0);

        {
            let mut stream = stream::iter(summaries.into_iter().enumerate())
                .map(async |(pos, summary)| {
                    if cancel.is_cancelled() {
                        return None;
                    }
                    in_flight_counter.fetch_add(1, Ordering::Relaxed);
                    let _guard = std::mem::DropGuard::new(&in_flight_counter, |counter| {
                        counter.fetch_sub(1, Ordering::Relaxed);
                    });
                    let (raw_class, is_failed) =
                        match decision.classify_section(&summary, cancel).await {
                            Ok(c) => (c, false),
                            Err(TransportError::Cancelled) => return None,
                            Err(_) => (decision::heuristic_classify_section(&summary), true),
                        };
                    let class = decision::guard_section_class(&summary, raw_class);
                    Some((pos, summary.doc_index, class, is_failed))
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
                let Some((pos, doc_index, class, is_failed)) = item else {
                    break;
                };
                results[pos] = Some((doc_index, class));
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

        results.into_iter().flatten().collect()
    }

    pub fn package(&self) -> &Package {
        &self.package
    }

    pub fn nav(&self) -> &Nav {
        &self.nav
    }

    pub fn lines(&self) -> &BookLines {
        &self.lines
    }

    pub fn chunks(&self) -> &[Chunk] {
        &self.chunks
    }

    pub fn cover(&self) -> Option<&ImageRef> {
        self.cover.as_ref()
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn read_image(&self, path: &str) -> Option<(Vec<u8>, String)> {
        read_image(&self.bytes, path)
    }

    pub fn outline(&self) -> BookOutline {
        BookOutline {
            source: self.source.clone(),
            cover: self.cover.clone(),
            chapters: crosscheck::nav_chapter_entries(&self.lines, &self.nav)
                .into_iter()
                .map(|(label, _)| label)
                .collect(),
            nav_recipe_titles: crosscheck::nav_recipe_titles(&self.lines, &self.nav).len(),
            chunks: self.chunks.len(),
            lines: self.lines.len(),
        }
    }

    fn catalog_hints(&self, chunks: &[Chunk]) -> BTreeMap<String, String> {
        cfg_select! {
            feature = "native" => {{
                let mut hints = BTreeMap::new();
                for chunk in chunks {
                    let entries: Vec<_> = self
                        .catalog_entries
                        .iter()
                        .filter(|e| e.start < chunk.end && e.end > chunk.start)
                        .collect();
                    if !entries.is_empty() {
                        hints.insert(
                            chunk.id.clone(),
                            serde_json::to_string(&entries).unwrap_or_default(),
                        );
                    }
                }
                hints
            }}
            _ => {
                let _ = chunks;
                BTreeMap::new()
            }
        }
    }

    /// Chunks the cache already answers for the ladder's first model.
    fn cache_hits(
        &self,
        chunks: &[Chunk],
        ladder: &[&'static Model],
        options: &ExtractOptions,
        cache: &impl ChunkCache,
    ) -> usize {
        let Some(primary) = ladder.first() else {
            return 0;
        };
        let hints = self.catalog_hints(chunks);
        chunks
            .iter()
            .filter(|chunk| {
                let mut request = build_request(chunk, &self.lines);
                executor::add_catalog_hint(
                    &mut request,
                    hints.get(&chunk.id).map(String::as_str),
                    chunk.start,
                );
                let meta = CallMeta {
                    cookbook: &options.label,
                    chunk: &chunk.id,
                    purpose: "extract",
                    gateway_cache: options.gateway_cache,
                };
                let call = ModelCall {
                    model: primary,
                    request: &request,
                    max_tokens: options.max_output_tokens,
                    meta,
                    reasoning: models::effective_reasoning(primary, options),
                };
                cache.get(&call.cache_key(CONTRACT_VERSION)).is_some()
            })
            .count()
    }

    /// Cost and time before spending anything.
    pub fn estimate(&self, options: &ExtractOptions, cache: &impl ChunkCache) -> Result<Estimate> {
        let ladder = models::resolve_ladder(&options.ladder)?;
        let hits = self.cache_hits(&self.chunks, &ladder, options, cache);
        Ok(with_reasoning_assumptions(
            eta::cold_estimate(&self.chunks, &ladder, options.concurrency, hits),
            &ladder,
            options,
        ))
    }

    async fn run_section_triage<D: DecisionTransport>(
        &self,
        decision: &D,
        concurrency: usize,
        started: Timestamp,
        stages: &mut Vec<StageTiming>,
        cancel: &CancelToken,
        progress: ProgressSink<'_>,
    ) -> Vec<Chunk> {
        let triage_start = Timestamp::now();
        let classes = self
            .triage_sections_with_progress(decision, concurrency, started, cancel, progress)
            .await;
        stages.push(StageTiming {
            stage: Phase::Triage,
            ms: elapsed_ms(triage_start, Timestamp::now()),
        });
        decision::chunk_triaged_sections(&self.lines, &classes, &self.chunking)
    }

    /// Run the whole pipeline. `progress` is called after every settled chunk
    /// and at each phase change. Cancellation returns the partial report.
    pub async fn extract<T: Transport, C: ChunkCache>(
        &self,
        options: &ExtractOptions,
        transport: &T,
        cache: &C,
        cancel: &CancelToken,
        progress: impl FnMut(Progress) + report::MaybeSend,
    ) -> Result<Extraction> {
        self.extract_with_executor(options, transport, cache, cancel, progress)
            .await
    }

    /// Run extraction with a direct [`StructuredModelTransport`] and optional
    /// [`DecisionTransport`].
    pub async fn extract_structured<
        T: StructuredModelTransport,
        D: DecisionTransport,
        C: ChunkCache,
    >(
        &self,
        options: &ExtractOptions,
        transport: T,
        decision: Option<&D>,
        cache: &C,
        cancel: &CancelToken,
        progress: impl FnMut(Progress) + report::MaybeSend,
    ) -> Result<Extraction> {
        let executor = StructuredExecutor(transport);
        self.extract_full(options, &executor, decision, cache, cancel, progress)
            .await
    }

    pub async fn extract_with_executor<T: ModelExecutor, C: ChunkCache>(
        &self,
        options: &ExtractOptions,
        transport: &T,
        cache: &C,
        cancel: &CancelToken,
        progress: impl FnMut(Progress) + report::MaybeSend,
    ) -> Result<Extraction> {
        self.extract_full::<T, HeuristicDecisionTransport, C>(
            options, transport, None, cache, cancel, progress,
        )
        .await
    }

    /// Full pipeline entrypoint accepting any [`ModelExecutor`] and an optional
    /// [`DecisionTransport`]. When `decision` is `Some`, spine triage, QA
    /// gating, and image triage all run through it; when `decision` is `None`,
    /// deterministic heuristics run only if `options.triage_sections` or
    /// `options.triage_images` is enabled.
    pub async fn extract_full<T: ModelExecutor, D: DecisionTransport, C: ChunkCache>(
        &self,
        options: &ExtractOptions,
        transport: &T,
        decision: Option<&D>,
        cache: &C,
        cancel: &CancelToken,
        mut progress: impl FnMut(Progress) + report::MaybeSend,
    ) -> Result<Extraction> {
        let started = Timestamp::now();
        let ladder = models::resolve_ladder(&options.ladder)?;
        let mut stages = self.open_stages.clone();

        // Optional spine/section triage before chunk extraction.
        let triage_concurrency = decision::triage_concurrency(options.concurrency);
        let active_chunks: Vec<Chunk> = if let Some(dec) = decision {
            self.run_section_triage(
                dec,
                triage_concurrency,
                started,
                &mut stages,
                cancel,
                &mut progress,
            )
            .await
        } else if options.triage_sections {
            self.run_section_triage(
                &HeuristicDecisionTransport,
                triage_concurrency,
                started,
                &mut stages,
                cancel,
                &mut progress,
            )
            .await
        } else {
            self.chunks.clone()
        };

        let hits = self.cache_hits(&active_chunks, &ladder, options, cache);
        let estimate = with_reasoning_assumptions(
            eta::cold_estimate(&active_chunks, &ladder, options.concurrency, hits),
            &ladder,
            options,
        );
        let output = if cancel.is_cancelled() {
            run::RunOutput {
                chunks: Vec::new(),
                calls: Vec::new(),
                crosscheck: CrossCheck {
                    nav_titles: 0,
                    matched: 0,
                    missing: vec![],
                    phantom: vec![],
                    recall: None,
                },
                escalation: None,
                eta_trace: Vec::new(),
                incomplete: true,
                cancelled: true,
            }
        } else {
            let input = RunInput {
                book: &self.lines,
                nav: &self.nav,
                chunks: &active_chunks,
                ladder: ladder.clone(),
                options,
                started,
                catalog_hints: self.catalog_hints(&active_chunks),
            };
            run_with_decision(&input, transport, decision, cache, cancel, &mut progress).await
        };
        let mut mark = Timestamp::now();
        stages.push(StageTiming {
            stage: Phase::Extract,
            ms: elapsed_ms(started, mark),
        });

        let parser = LineParser::new();
        let assemble::Assembled {
            mut chapters,
            orphan_photos,
        } = assemble::assemble(
            &self.lines,
            &self.nav,
            &output.chunks,
            &output.crosscheck.phantom,
            &parser,
        );
        let now = Timestamp::now();
        stages.push(StageTiming {
            stage: Phase::Assemble,
            ms: elapsed_ms(mark, now),
        });
        mark = now;
        let (edges, unresolved_refs) = refs::resolve(&mut chapters, &self.lines, orphan_photos);
        let image_triage_cancelled = if output.cancelled || cancel.is_cancelled() {
            false
        } else if let Some(dec) = decision {
            run_image_triage(
                &mut chapters,
                dec,
                triage_concurrency,
                started,
                &output,
                cancel,
                &mut progress,
            )
            .await
        } else if options.triage_images {
            run_image_triage(
                &mut chapters,
                &HeuristicDecisionTransport,
                triage_concurrency,
                started,
                &output,
                cancel,
                &mut progress,
            )
            .await
        } else {
            false
        };
        let now = Timestamp::now();
        stages.push(StageTiming {
            stage: Phase::Refs,
            ms: elapsed_ms(mark, now),
        });
        mark = now;
        names::assign_names(&mut chapters);
        stages.push(StageTiming {
            stage: Phase::Names,
            ms: elapsed_ms(mark, Timestamp::now()),
        });

        let cookbook = Cookbook {
            contract: CONTRACT_VERSION.to_string(),
            source: self.source.clone(),
            cover: self.cover.clone(),
            chapters,
            edges,
        };

        let catalog_missing = cfg_select! {
            feature = "native" => {{
                let mut missing = Vec::new();
                for entry in &self.catalog_entries {
                    if matches!(
                        entry.kind,
                        contract::Kind::Recipe | contract::Kind::Variation
                    ) && !entry.uncertain
                    {
                        let title = self.lines.text(entry.title_line);
                        if !cookbook
                            .chapters
                            .iter()
                            .flat_map(|c| &c.items)
                            .any(|item| crosscheck::titles_match(item.title(), title))
                        {
                            missing.push(title.to_string());
                        }
                    }
                }
                missing
            }}
            _ => Vec::new(),
        };
        let mut by_model: BTreeMap<String, ModelUsage> = BTreeMap::new();
        let mut cost_complete = true;
        for call in &output.calls {
            let entry = by_model
                .entry(call.model.clone())
                .or_insert_with(|| ModelUsage {
                    model: call.model.clone(),
                    calls: 0,
                    usage: Usage::default(),
                    cost_usd: Some(0.0),
                });
            entry.calls += 1;
            entry.usage.add(&call.usage);
            match (entry.cost_usd, call.cost_usd) {
                (Some(sum), Some(c)) => entry.cost_usd = Some(sum + c),
                _ => {
                    entry.cost_usd = None;
                    cost_complete = false;
                }
            }
        }
        let total_cost_usd = by_model.values().filter_map(|m| m.cost_usd).sum();
        let cancelled = output.cancelled || image_triage_cancelled;
        let incomplete = output.incomplete || image_triage_cancelled;
        let finished = Timestamp::now();
        let short_sha: String = self.source.sha256.chars().take(8).collect();
        let report = RunReport {
            run_id: format!("{}-{short_sha}", started.compact()),
            started_at: started.to_string(),
            finished_at: finished.to_string(),
            book: self.source.clone(),
            options: options.clone(),
            catalog_id: self.catalog_id.clone(),
            catalog_missing,
            estimate,
            stages,
            calls: output.calls,
            chunks: output.chunks.into_iter().map(|c| c.report).collect(),
            crosscheck: output.crosscheck,
            escalation: output.escalation,
            unresolved_refs,
            usage_by_model: by_model.into_values().collect(),
            total_cost_usd,
            cost_complete,
            eta_trace: output.eta_trace,
            wall_ms: elapsed_ms(started, finished),
            incomplete,
            cancelled,
        };
        if let Some(message) = cancel.failure() {
            return Err(Error::Config(message));
        }
        if cancelled {
            return Err(Error::Cancelled(Box::new(report)));
        }
        Ok(Extraction { cookbook, report })
    }
}

impl Cookbook {
    /// Items in an order where every dependency precedes what needs it.
    pub fn dependency_order(&self) -> Vec<String> {
        refs::dependency_order(self)
    }
}

/// Token usage from a raw provider response for `model`, for hosts that
/// record usage per call. `None` for unknown models or bodies without usage.
pub fn usage_from_response(model: &str, body: &str) -> Option<Usage> {
    let m = models::model(model)?;
    gateway::usage_from_response(m.route, body)
}

pub(crate) fn elapsed_ms(from: Timestamp, to: Timestamp) -> u64 {
    (to.as_millisecond() - from.as_millisecond()).max(0) as u64
}

#[cfg(all(test, feature = "typescript"))]
mod typescript_tests {
    use ts_rs::TS;

    #[test]
    fn book_tree_declares_in_typescript() {
        let cfg = ts_rs::Config::default();
        let decl = super::Cookbook::decl(&cfg);
        assert!(decl.contains("chapters: Array<Chapter>"), "{decl}");
        let line = super::IngredientLine::decl(&cfg);
        assert!(line.contains("parsed: Ingredient"), "{line}");
        assert!(line.contains("refs: Array<RecipeRef>"), "{line}");
    }
}

async fn run_image_triage<D: DecisionTransport>(
    chapters: &mut [Chapter],
    decision: &D,
    concurrency: usize,
    started: Timestamp,
    output: &run::RunOutput,
    cancel: &CancelToken,
    progress: ProgressSink<'_>,
) -> bool {
    let recipes_so_far = chapters
        .iter()
        .flat_map(|c| &c.items)
        .filter(|item| matches!(item, Item::Recipe(_)))
        .count();
    let cost_so_far_usd: f64 = output.calls.iter().filter_map(|c| c.cost_usd).sum();
    let progress_ctx = decision::ImageFilterProgress {
        started,
        recipes_so_far,
        cost_so_far_usd,
    };
    decision::filter_chapter_images_with_progress(
        chapters,
        decision,
        concurrency,
        progress_ctx,
        cancel,
        progress,
    )
    .await
}

/// Name each model's non-default reasoning setting in the estimate, so the
/// run report records how much thinking a run allowed.
fn with_reasoning_assumptions(
    mut estimate: Estimate,
    ladder: &[&'static Model],
    options: &ExtractOptions,
) -> Estimate {
    for model in ladder {
        let setting = models::effective_reasoning(model, options);
        if setting != models::Reasoning::Default {
            estimate
                .assumptions
                .push(format!("{}: reasoning {setting}", model.id));
        }
    }
    estimate
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod triage_cache_tests {
    use super::*;
    use crate::cache::MemoryCache;
    use crate::gateway::Route;
    use crate::test_support::{ScriptedTransport, tool_response};
    use serde_json::json;

    #[tokio::test]
    async fn extract_full_counts_cache_hits_over_post_triage_active_chunks() {
        // Page 1 is front matter (dropped by triage), Page 2 is a recipe.
        // Force a tiny chunk budget so pre-triage has 2 chunks while post-triage
        // has only 1 active chunk.
        let pages = vec![
            PageInput {
                page_number: 1,
                text: "Copyright\nAll rights reserved by Synthetic Press.".into(),
                headings: vec!["Copyright".into()],
                images: vec![],
            },
            PageInput {
                page_number: 2,
                text:
                    "Tomato Soup\nServes 4\n2 cups tomatoes\n1 tbsp olive oil\nSimmer until rich."
                        .into(),
                headings: vec!["Tomato Soup".into()],
                images: vec![],
            },
        ];
        let book = Book::open_pages_with(
            &pages,
            BookMetadataInput {
                label: "triage-cache".into(),
                title: "Triage Cache".into(),
                ..Default::default()
            },
            &ChunkOptions {
                budget: 80,
                slack: 20,
            },
        )
        .unwrap();
        assert_eq!(book.chunks().len(), 2, "pre-triage has 2 chunks");

        let cache = MemoryCache::default();
        let options = ExtractOptions {
            ladder: vec!["gemini-2.5-flash".into()],
            triage_sections: true,
            second_opinion: false,
            whole_book_escalation: false,
            ..Default::default()
        };
        // Pre-populate cache for BOTH pre-triage chunks so the old code (counting
        // over self.chunks) would report cache_hits = 2 > active_chunks.len() = 1.
        let ladder = models::resolve_ladder(&options.ladder).unwrap();
        let primary = ladder[0];
        let fake_resp = tool_response(
            Route::CompatChat,
            &json!({"items":[{"title":[[0,0]],"recipe_yield":[[1,1]],"sections":[{"ingredients":[[2,3]],"steps":[[4,4]]}]}]}),
            Usage::default(),
            false,
        );
        for chunk in book.chunks() {
            let req = build_request(chunk, book.lines());
            let call = ModelCall {
                model: primary,
                request: &req,
                max_tokens: options.max_output_tokens,
                meta: CallMeta {
                    cookbook: &options.label,
                    chunk: &chunk.id,
                    purpose: "extract",
                    gateway_cache: options.gateway_cache,
                },
                reasoning: models::effective_reasoning(primary, &options),
            };
            let key = call.cache_key(CONTRACT_VERSION);
            cache.put(
                &key,
                &cache::CachedCall {
                    key: key.clone(),
                    model: primary.id.into(),
                    contract: CONTRACT_VERSION.into(),
                    response: fake_resp.clone().into(),
                    usage: Usage::default(),
                    recorded_at: "now".into(),
                },
            );
        }

        let transport = ScriptedTransport::new(move |_, _| Ok(fake_resp.clone()));
        let ext = book
            .extract_full::<_, HeuristicDecisionTransport, _>(
                &options,
                &transport,
                None,
                &cache,
                &CancelToken::new(),
                |_| {},
            )
            .await
            .unwrap();
        assert_eq!(ext.report.estimate.chunks, 1);
        assert_eq!(
            ext.report.estimate.cache_hits, 0,
            "re-chunked post-triage chunk k000 has different lines than pre-triage k000/k001"
        );

        // Second run hits the cache for the 1 post-triage active chunk (never 2).
        let ext2 = book
            .extract_full::<_, HeuristicDecisionTransport, _>(
                &options,
                &transport,
                None,
                &cache,
                &CancelToken::new(),
                |_| {},
            )
            .await
            .unwrap();
        assert_eq!(ext2.report.estimate.chunks, 1);
        assert_eq!(ext2.report.estimate.cache_hits, 1);
    }
}
