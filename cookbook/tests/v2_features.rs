//! Synthetic integration tests for cookbook v2 features:
//! - `Book::open_pages` PDF page-stream pipeline
//! - `DecisionTransport` spine triage, image triage, and post-extraction QA gate
//! - `StructuredModelTransport` direct structured execution

#![cfg(not(target_arch = "wasm32"))]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Mutex;

use cookbook::cache::NoCache;
use cookbook::contract::ChunkRequest;
use cookbook::gateway::CallResult;
use cookbook::models::{Model, Reasoning};
use cookbook::{
    Book, BookLayout, BookMetadataInput, CancelToken, ChunkQaSummary, DecisionTransport,
    ExtractOptions, ImageClass, ImageSummary, PageImageRef, PageInput, QaVerdict, RefKind,
    RefMethod, SectionClass, SectionSummary, StructuredModelTransport, TransportError, Usage,
};
use serde_json::json;

struct ScriptedDecision {
    qa_escalate_chunks: Vec<String>,
    seen_sections: Mutex<Vec<String>>,
    seen_images: Mutex<Vec<String>>,
    seen_qa: Mutex<Vec<String>>,
}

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

    let extraction = book
        .extract_structured(
            &options,
            transport,
            Some(&decision),
            &NoCache,
            &CancelToken::new(),
            |_| {},
        )
        .await
        .unwrap();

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
