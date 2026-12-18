//! Synthetic integration tests for cookbook v2 features:
//! - `Book::open_pages` PDF page-stream pipeline
//! - `DecisionTransport` spine triage, image triage, and post-extraction QA gate
//! - `StructuredModelTransport` direct structured execution

#![cfg(not(target_arch = "wasm32"))]

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use cookbook::cache::NoCache;
use cookbook::contract::ChunkRequest;
use cookbook::gateway::CallResult;
use cookbook::models::{Model, Reasoning};
use cookbook::{
    Book, BookLayout, BookMetadataInput, CancelToken, Chapter, ChunkQaSummary, DecisionTransport,
    Error, ExtractOptions, ImageClass, ImageRef, ImageSummary, Item, PageImageRef, PageInput,
    Phase, Progress, QaVerdict, Recipe, RefKind, RefMethod, SectionClass, SectionSummary,
    StructuredModelTransport, TransportError, Usage,
};
use serde_json::json;

struct ScriptedDecision {
    qa_escalate_chunks: Vec<String>,
    seen_sections: Mutex<Vec<String>>,
    seen_images: Mutex<Vec<String>>,
    seen_qa: Mutex<Vec<String>>,
}

#[cfg(test)]
impl DecisionTransport for ScriptedDecision {
    async fn classify_section(
        &self,
        summary: &SectionSummary,
        _cancel: &CancelToken,
    ) -> Result<SectionClass, TransportError> {
        self.seen_sections
            .lock()
            .unwrap()
            .push(summary.doc_path.clone());
        Ok(cookbook::decision::heuristic_classify_section(summary))
    }

    async fn classify_image(
        &self,
        summary: &ImageSummary,
        _cancel: &CancelToken,
    ) -> Result<ImageClass, TransportError> {
        self.seen_images.lock().unwrap().push(summary.path.clone());
        Ok(cookbook::decision::heuristic_classify_image(summary))
    }

    async fn qa_chunk(
        &self,
        summary: &ChunkQaSummary,
        _cancel: &CancelToken,
    ) -> Result<QaVerdict, TransportError> {
        self.seen_qa.lock().unwrap().push(summary.chunk_id.clone());
        if self.qa_escalate_chunks.contains(&summary.chunk_id) {
            Ok(QaVerdict::Escalate)
        } else {
            Ok(QaVerdict::Pass)
        }
    }
}

struct ScriptedStructured {
    calls: Mutex<Vec<(String, String)>>,
}

#[cfg(test)]
impl StructuredModelTransport for ScriptedStructured {
    async fn call_structured(
        &self,
        model: &Model,
        request: &ChunkRequest,
        _max_tokens: u32,
        _reasoning: Reasoning,
        _cancel: &CancelToken,
    ) -> Result<(CallResult, Option<String>), TransportError> {
        self.calls
            .lock()
            .unwrap()
            .push((model.id.to_string(), request.user.clone()));

        let payload =
            if request.user.contains("Herb Oil") && request.user.contains("Roasted Squash") {
                json!({
                    "items": [
                        {
                            "kind": "recipe",
                            "title": [[0, 0]],
                            "recipe_yield": [[1, 1]],
                            "sections": [{
                                "ingredients": [[2, 3]],
                                "steps": [[4, 4]]
                            }]
                        },
                        {
                            "kind": "recipe",
                            "title": [[5, 5]],
                            "recipe_yield": [[6, 6]],
                            "sections": [{
                                "ingredients": [[7, 9]],
                                "steps": [[10, 10]]
                            }]
                        }
                    ]
                })
            } else {
                json!({ "items": [] })
            };

        Ok((
            CallResult {
                input: Some(payload),
                usage: Usage {
                    input_tokens: 120,
                    output_tokens: 30,
                    ..Usage::default()
                },
                truncated: false,
                request_id: Some("structured-test".into()),
            },
            Some(model.id.to_string()),
        ))
    }
}

#[tokio::test]
async fn open_pages_runs_full_triage_structured_extraction_and_refs_pipeline() {
    let pages = vec![
        // Page 1: front matter (skipped by spine triage!)
        PageInput {
            page_number: 1,
            text: "Copyright 2026 Synthetic Press\nAll rights reserved.\nDedication: For home cooks."
                .into(),
            headings: vec!["Copyright 2026 Synthetic Press".into()],
            images: vec![],
        },
        // Page 12: Recipe 1 (Herb Oil) with a finished dish photo AND a decorative logo
        PageInput {
            page_number: 12,
            text: "Herb Oil\nMakes 1 cup\n1 cup olive oil\n1/2 cup basil leaves\nBlend until bright green and strain."
                .into(),
            headings: vec!["Herb Oil".into()],
            images: vec![
                PageImageRef {
                    path: "pdf-p12-finished-dish.jpg".into(),
                    mime: "image/jpeg".into(),
                    alt: Some("Green herb oil in bowl".into()),
                    caption: None,
                },
                PageImageRef {
                    path: "pdf-p12-process-step-1.jpg".into(),
                    mime: "image/jpeg".into(),
                    alt: Some("Blending herbs step".into()),
                    caption: None,
                },
                PageImageRef {
                    path: "pdf-p12-publisher-logo.png".into(),
                    mime: "image/png".into(),
                    alt: Some("Publisher logo ornament".into()),
                    caption: None,
                },
            ],
        },
        // Page 14: Recipe 2 (Roasted Squash) referencing page 12
        PageInput {
            page_number: 14,
            text: "Roasted Squash\nServes 4\n2 pounds squash, cubed\n1 tbsp salt\n2 tbsp Herb Oil (page 12)\nRoast at 425°F for 30 minutes and drizzle with Herb Oil."
                .into(),
            headings: vec!["Roasted Squash".into()],
            images: vec![],
        },
    ];

    let metadata = BookMetadataInput {
        label: "synthetic.pdf".into(),
        title: "Synthetic PDF Cookbook".into(),
        authors: vec!["A. Chef".into()],
        layout: BookLayout::Reflowable,
        ..BookMetadataInput::default()
    };

    let book = Book::open_pages_with(
        &pages,
        metadata,
        &cookbook::chunk::ChunkOptions {
            budget: 80,
            slack: 20,
        },
    )
    .unwrap();
    assert_eq!(book.source().title, "Synthetic PDF Cookbook");
    assert_eq!(book.layout(), BookLayout::Reflowable);
    assert_eq!(book.page_images().len(), 3);
    assert_eq!(book.lines().page_line(12), Some(3));
    assert_eq!(book.lines().page_line(14), Some(8));

    // Open with default chunking: spine triage skips page 1 BEFORE chunking,
    // so only pages 12+14 are chunked into k000 (lines 3..14) with zero
    // front-matter text sent to the model!
    let book = Book::open_pages(
        &pages,
        BookMetadataInput {
            label: "synthetic.pdf".into(),
            title: "Synthetic PDF Cookbook".into(),
            authors: vec!["A. Chef".into()],
            ..BookMetadataInput::default()
        },
    )
    .unwrap();

    let decision = ScriptedDecision {
        qa_escalate_chunks: vec!["k000".into()],
        seen_sections: Mutex::new(Vec::new()),
        seen_images: Mutex::new(Vec::new()),
        seen_qa: Mutex::new(Vec::new()),
    };
    let transport = ScriptedStructured {
        calls: Mutex::new(Vec::new()),
    };
    let options = ExtractOptions {
        label: "synthetic.pdf".into(),
        concurrency: 2,
        second_opinion: false,
        whole_book_escalation: true,
        ..ExtractOptions::default()
    };

    let mut progress_events: Vec<Progress> = Vec::new();
    let extraction = book
        .extract_structured(
            &options,
            transport,
            Some(&decision),
            &NoCache,
            &CancelToken::new(),
            |p| progress_events.push(p),
        )
        .await
        .unwrap();

    // Section triage emitted live Progress events (0/3 .. 3/3) before extraction.
    let triage_progress: Vec<(usize, usize)> = progress_events
        .iter()
        .filter(|p| p.phase == Phase::Triage)
        .map(|p| (p.done, p.total))
        .collect();
    assert_eq!(triage_progress, [(0, 3), (1, 3), (2, 3), (3, 3)]);

    // Image triage emitted live Progress events (0/3 .. 3/3) during assembly.
    let image_progress: Vec<(usize, usize)> = progress_events
        .iter()
        .filter(|p| p.phase == Phase::Assemble)
        .map(|p| (p.done, p.total))
        .collect();
    assert_eq!(image_progress, [(0, 3), (1, 3), (2, 3), (3, 3)]);

    // Spine triage inspected all 3 pages and excluded page 1 (lines 0..3) before chunking.
    assert_eq!(decision.seen_sections.lock().unwrap().len(), 3);
    assert_eq!(extraction.report.chunks.len(), 1);
    assert_eq!(
        extraction.report.chunks[0].start, 3,
        "front-matter page 1 excluded before chunking"
    );
    // QA gate escalated k000 from gpt-6-luna -> gpt-6.1-terra!
    assert_eq!(
        extraction.report.chunks[0].final_model.as_deref(),
        Some("gpt-6.1-terra")
    );
    assert_eq!(
        extraction
            .report
            .escalation
            .as_ref()
            .map(|e| (e.from_model.as_str(), e.to_model.as_str())),
        Some(("gpt-6-luna", "gpt-6.1-terra"))
    );

    let recipes: Vec<_> = extraction.cookbook.recipes().collect();
    assert_eq!(recipes.len(), 2);
    let herb_oil = recipes.iter().find(|r| r.title == "Herb Oil").unwrap();
    let squash = recipes
        .iter()
        .find(|r| r.title == "Roasted Squash")
        .unwrap();

    // Image triage dropped the decorative publisher logo and kept BOTH finished_dish + process_step!
    let photo_paths: Vec<&str> = herb_oil.photos.iter().map(|p| p.path.as_str()).collect();
    assert_eq!(
        photo_paths,
        ["pdf-p12-finished-dish.jpg", "pdf-p12-process-step-1.jpg"]
    );

    // Cross-reference via printed page 12 resolved cleanly and DAG puts Herb Oil before Roasted Squash!
    let squash_ref = squash.sections[0].ingredients[2]
        .refs
        .first()
        .expect("page 12 ref resolved");
    assert_eq!(squash_ref.target_id, herb_oil.id);
    assert_eq!(squash_ref.kind, RefKind::Ingredient);
    assert_eq!(squash_ref.method, RefMethod::Page);
    assert_eq!(
        extraction.cookbook.dependency_order(),
        [herb_oil.id.clone(), squash.id.clone()]
    );
}

struct DelayedDecision {
    current_in_flight: AtomicUsize,
    max_in_flight: AtomicUsize,
    started_count: AtomicUsize,
    cancel_after: Option<(usize, CancelToken)>,
}

impl DelayedDecision {
    fn new(cancel_after: Option<(usize, CancelToken)>) -> Self {
        Self {
            current_in_flight: AtomicUsize::new(0),
            max_in_flight: AtomicUsize::new(0),
            started_count: AtomicUsize::new(0),
            cancel_after,
        }
    }

    fn record_enter(&self) {
        self.started_count.fetch_add(1, Ordering::SeqCst);
        let active = self.current_in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_in_flight.fetch_max(active, Ordering::SeqCst);
    }

    fn record_exit(&self) {
        self.current_in_flight.fetch_sub(1, Ordering::SeqCst);
    }
}

impl DecisionTransport for DelayedDecision {
    async fn classify_section(
        &self,
        summary: &SectionSummary,
        _cancel: &CancelToken,
    ) -> Result<SectionClass, TransportError> {
        self.record_enter();
        // Reverse-ordered delays force out-of-order completions.
        let delay_ms = (12usize.saturating_sub(summary.doc_index) as u64) * 8 + 10;
        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        self.record_exit();
        if let Some((limit, ref token)) = self.cancel_after
            && self.started_count.load(Ordering::SeqCst) >= limit
        {
            token.cancel();
        }
        Ok(cookbook::decision::heuristic_classify_section(summary))
    }

    async fn classify_image(
        &self,
        summary: &ImageSummary,
        _cancel: &CancelToken,
    ) -> Result<ImageClass, TransportError> {
        self.record_enter();
        // Staggered delays so later images finish before earlier ones.
        let idx = summary
            .path
            .rsplit_once('-')
            .and_then(|(_, rest)| rest.split('.').next())
            .and_then(|n| n.parse::<usize>().ok())
            .unwrap_or(0);
        let delay_ms = (8usize.saturating_sub(idx) as u64) * 8 + 10;
        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        self.record_exit();
        if let Some((limit, ref token)) = self.cancel_after
            && self.started_count.load(Ordering::SeqCst) >= limit
        {
            token.cancel();
        }
        Ok(cookbook::decision::heuristic_classify_image(summary))
    }

    async fn qa_chunk(
        &self,
        _summary: &ChunkQaSummary,
        _cancel: &CancelToken,
    ) -> Result<QaVerdict, TransportError> {
        Ok(QaVerdict::Pass)
    }
}

fn synthetic_pages(count: usize) -> Vec<PageInput> {
    (0..count)
        .map(|i| PageInput {
            page_number: (i + 1) as u32,
            text: format!("Recipe {i}\nServes 4\n1 cup flour\n2 tbsp butter\nBake until golden."),
            headings: vec![format!("Recipe {i}")],
            images: vec![],
        })
        .collect()
}

#[tokio::test]
async fn triage_sections_runs_concurrently_preserves_order_and_emits_progress() {
    let book = Book::open_pages(
        &synthetic_pages(12),
        BookMetadataInput {
            label: "concurrent.pdf".into(),
            title: "Concurrent Triage".into(),
            ..BookMetadataInput::default()
        },
    )
    .unwrap();

    let decision = DelayedDecision::new(None);
    let cancel = CancelToken::new();
    let mut events: Vec<Progress> = Vec::new();
    let classes = book
        .triage_sections_with_progress(
            &decision,
            4,
            cookbook::Timestamp::now(),
            &cancel,
            &mut |p| events.push(p),
        )
        .await;

    let max_in_flight = decision.max_in_flight.load(Ordering::SeqCst);
    assert!(
        (2..=4).contains(&max_in_flight),
        "expected bounded concurrency in 2..=4, got {max_in_flight}"
    );
    // Original doc_index order preserved despite reverse-delayed completions.
    let doc_indices: Vec<usize> = classes.iter().map(|(idx, _)| *idx).collect();
    assert_eq!(doc_indices, (0..12).collect::<Vec<_>>());
    assert!(
        classes
            .iter()
            .all(|(_, c)| *c == SectionClass::SingleRecipe)
    );

    // Initial 0/12 followed by 1/12 .. 12/12, ending with 0 in flight.
    assert_eq!(events.len(), 13);
    assert!(events.iter().all(|p| p.phase == Phase::Triage));
    let done_seq: Vec<(usize, usize)> = events.iter().map(|p| (p.done, p.total)).collect();
    let expected: Vec<(usize, usize)> = (0..=12).map(|d| (d, 12)).collect();
    assert_eq!(done_seq, expected);
    assert_eq!(events.last().unwrap().in_flight, 0);
}

#[tokio::test]
async fn triage_sections_cancel_stops_pending_work_and_cancels_extraction() {
    let book = Book::open_pages(
        &synthetic_pages(12),
        BookMetadataInput {
            label: "cancel-triage.pdf".into(),
            title: "Cancel During Triage".into(),
            ..BookMetadataInput::default()
        },
    )
    .unwrap();

    let cancel = CancelToken::new();
    let decision = DelayedDecision::new(Some((4, cancel.clone())));
    let transport = ScriptedStructured {
        calls: Mutex::new(Vec::new()),
    };
    let options = ExtractOptions {
        label: "cancel-triage.pdf".into(),
        concurrency: 4,
        ..ExtractOptions::default()
    };

    let err = book
        .extract_structured(
            &options,
            transport,
            Some(&decision),
            &NoCache,
            &cancel,
            |_| {},
        )
        .await
        .unwrap_err();

    assert!(
        matches!(err, Error::Cancelled(_)),
        "expected Error::Cancelled, got {err:?}"
    );
    if let Error::Cancelled(report) = err {
        assert!(report.cancelled);
        assert!(report.incomplete);
        assert!(
            report.calls.is_empty(),
            "extraction must not start after triage cancel"
        );
    }
    let started = decision.started_count.load(Ordering::SeqCst);
    assert!(
        started < 12,
        "expected cancellation to stop pending triage sections, started {started}/12"
    );
}

fn synthetic_chapters_with_photos() -> Vec<Chapter> {
    let photo = |path: &str| ImageRef {
        path: path.into(),
        mime: "image/jpeg".into(),
        alt: None,
        caption: None,
        line: None,
    };
    let span = || cookbook::Span {
        start: 0,
        end: 1,
        doc_path: "doc".into(),
        page: None,
    };
    let recipe = |id: &str, title: &str, photos: Vec<ImageRef>| {
        Item::Recipe(Box::new(Recipe {
            id: id.into(),
            title: title.into(),
            name: title.into(),
            meta: cookbook::RecipeMeta::default(),
            sections: vec![],
            notes: vec![],
            photos,
            variant_of: None,
            span: span(),
        }))
    };
    vec![Chapter {
        id: "ch00".into(),
        title: Some("Mains".into()),
        span: span(),
        intro: vec![],
        items: vec![
            recipe(
                "r1",
                "Dish One",
                vec![
                    photo("img/dish-0.jpg"),
                    photo("img/logo-1.png"),
                    photo("img/dish-2.jpg"),
                    photo("img/icon-3.png"),
                ],
            ),
            recipe(
                "r2",
                "Dish Two",
                vec![
                    photo("img/dish-4.jpg"),
                    photo("img/ornament-5.png"),
                    photo("img/dish-6.jpg"),
                    photo("img/dish-7.jpg"),
                ],
            ),
        ],
    }]
}

#[tokio::test]
async fn filter_chapter_images_runs_concurrently_preserves_order_and_emits_progress() {
    let mut chapters = synthetic_chapters_with_photos();
    let decision = DelayedDecision::new(None);
    let cancel = CancelToken::new();
    let mut events: Vec<Progress> = Vec::new();

    let cancelled = cookbook::decision::filter_chapter_images_with_progress(
        &mut chapters,
        &decision,
        3,
        cookbook::decision::ImageFilterProgress {
            started: cookbook::Timestamp::now(),
            recipes_so_far: 2,
            cost_so_far_usd: 0.15,
        },
        &cancel,
        &mut |p| events.push(p),
    )
    .await;

    assert!(!cancelled);
    let max_in_flight = decision.max_in_flight.load(Ordering::SeqCst);
    assert!(
        (2..=3).contains(&max_in_flight),
        "expected bounded image concurrency in 2..=3, got {max_in_flight}"
    );

    let r1_paths: Vec<&str> = chapters[0].items[0]
        .photos()
        .iter()
        .map(|p| p.path.as_str())
        .collect();
    let r2_paths: Vec<&str> = chapters[0].items[1]
        .photos()
        .iter()
        .map(|p| p.path.as_str())
        .collect();
    assert_eq!(r1_paths, ["img/dish-0.jpg", "img/dish-2.jpg"]);
    assert_eq!(
        r2_paths,
        ["img/dish-4.jpg", "img/dish-6.jpg", "img/dish-7.jpg"]
    );

    assert_eq!(events.len(), 9);
    assert!(events.iter().all(|p| p.phase == Phase::Assemble));
    assert!(events.iter().all(|p| p.recipes_so_far == 2));
    let done_seq: Vec<(usize, usize)> = events.iter().map(|p| (p.done, p.total)).collect();
    let expected: Vec<(usize, usize)> = (0..=8).map(|d| (d, 8)).collect();
    assert_eq!(done_seq, expected);
    assert_eq!(events.last().unwrap().in_flight, 0);
}

#[tokio::test]
async fn filter_chapter_images_cancel_stops_pending_work_and_keeps_unclassified_photos() {
    let mut chapters = synthetic_chapters_with_photos();
    let cancel = CancelToken::new();
    let decision = DelayedDecision::new(Some((3, cancel.clone())));

    let cancelled = cookbook::decision::filter_chapter_images_with_progress(
        &mut chapters,
        &decision,
        3,
        cookbook::decision::ImageFilterProgress {
            started: cookbook::Timestamp::now(),
            recipes_so_far: 2,
            cost_so_far_usd: 0.15,
        },
        &cancel,
        &mut |_| {},
    )
    .await;

    assert!(cancelled);
    let started = decision.started_count.load(Ordering::SeqCst);
    assert!(
        started < 8,
        "expected cancellation to stop pending image triage, started {started}/8"
    );
    // Unclassified photos must not be dropped on cancel.
    let total_photos: usize = chapters[0].items.iter().map(|i| i.photos().len()).sum();
    assert!(
        total_photos >= 5,
        "expected unclassified photos preserved, got {total_photos}"
    );
}

struct AlwaysEssayDecision;

impl DecisionTransport for AlwaysEssayDecision {
    async fn classify_section(
        &self,
        _summary: &SectionSummary,
        _cancel: &CancelToken,
    ) -> Result<SectionClass, TransportError> {
        Ok(SectionClass::EssayOrTechnique)
    }

    async fn classify_image(
        &self,
        _summary: &ImageSummary,
        _cancel: &CancelToken,
    ) -> Result<ImageClass, TransportError> {
        Ok(ImageClass::FinishedDish)
    }

    async fn qa_chunk(
        &self,
        _summary: &ChunkQaSummary,
        _cancel: &CancelToken,
    ) -> Result<QaVerdict, TransportError> {
        Ok(QaVerdict::Pass)
    }
}

struct CompactStepStructured;

impl StructuredModelTransport for CompactStepStructured {
    async fn call_structured(
        &self,
        model: &Model,
        request: &ChunkRequest,
        _max_tokens: u32,
        _reasoning: Reasoning,
        _cancel: &CancelToken,
    ) -> Result<(CallResult, Option<String>), TransportError> {
        let lines: Vec<&str> = request.user.lines().collect();
        let find = |needle: &str| lines.iter().position(|l| l.contains(needle));
        let payload = if let (Some(title), Some(ry), Some(i0), Some(i1), Some(s0), Some(s1)) = (
            find("SPICED LENTILS"),
            find("SERVES 4"),
            find("2 cups red lentils"),
            find("1 tsp turmeric"),
            find("1.Heat the skillet"),
            find("1.5 tbsp oil should shimmer"),
        ) {
            json!({
                "items": [{
                    "kind": "recipe",
                    "title": [[title, title]],
                    "recipe_yield": [[ry, ry]],
                    "sections": [{
                        "ingredients": [[i0, i1]],
                        "steps": [[s0, s1]]
                    }]
                }]
            })
        } else {
            json!({ "items": [] })
        };
        Ok((
            CallResult {
                input: Some(payload),
                usage: Usage::default(),
                truncated: false,
                request_id: Some("compact-step-test".into()),
            },
            Some(model.id.to_string()),
        ))
    }
}

#[tokio::test]
async fn narrative_recipe_chapter_survives_hostile_triage_and_normalizes_compact_steps() {
    let intro = "Long narrative essay opening a chapter about neighborhood kitchens, spice merchants, and evening gatherings before the recipes begin. ".repeat(8);
    let chapter_text = format!(
        "EVENING CHAPTER\n{intro}\nSPICED LENTILS\nSERVES 4\n2 cups red lentils\n3 tbsp ghee\n2 cloves garlic\n1 tsp turmeric\n1.Heat the skillet over medium heat.\n1.5 tbsp oil should shimmer before adding onions."
    );
    let pages = vec![
        PageInput {
            page_number: 1,
            text: "Dedication\nFor all home cooks.".into(),
            headings: vec!["Dedication".into()],
            images: vec![],
        },
        PageInput {
            page_number: 2,
            text: chapter_text,
            headings: vec![],
            images: vec![],
        },
    ];
    let book = Book::open_pages(
        &pages,
        BookMetadataInput {
            label: "narrative.pdf".into(),
            title: "Narrative Cookbook".into(),
            ..BookMetadataInput::default()
        },
    )
    .unwrap();

    let summaries = book.section_summaries();
    assert_eq!(summaries.len(), 2);
    assert!(summaries[1].preview.contains("EVENING CHAPTER"));
    assert!(summaries[1].preview.contains("SPICED LENTILS"));
    assert!(summaries[1].preview.contains("SERVES 4"));
    assert!(summaries[1].preview.chars().count() <= 1_200);

    let classes = book
        .triage_sections(&AlwaysEssayDecision, &CancelToken::new())
        .await;
    assert_eq!(classes[0], (0, SectionClass::EssayOrTechnique));
    assert!(
        classes[1].1.has_recipes(),
        "chapter with strong recipe signals must be promoted, got {:?}",
        classes[1].1
    );

    let options = ExtractOptions {
        label: "narrative.pdf".into(),
        concurrency: 2,
        second_opinion: false,
        whole_book_escalation: false,
        ..ExtractOptions::default()
    };
    let extraction = book
        .extract_structured(
            &options,
            CompactStepStructured,
            Some(&AlwaysEssayDecision),
            &NoCache,
            &CancelToken::new(),
            |_| {},
        )
        .await
        .unwrap();

    let recipes: Vec<_> = extraction.cookbook.recipes().collect();
    assert_eq!(recipes.len(), 1);
    let steps: Vec<&str> = recipes[0].sections[0]
        .steps
        .iter()
        .map(|s| s.text.as_str())
        .collect();
    assert_eq!(
        steps,
        [
            "Heat the skillet over medium heat.",
            "1.5 tbsp oil should shimmer before adding onions."
        ]
    );
}
