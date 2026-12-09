//! Pre-extracted page-stream input for text-layer PDF cookbooks (e.g. fed from
//! browser `pdf.js` or CLI `pdftotext`).
//!
//! Converts structured page streams into the exact same [`BookLines`],
//! [`Chunk`](crate::chunk::Chunk), triage, extraction, validation, assembly,
//! and cross-reference pipeline used for EPUB cookbooks.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::epub::clean::{CleanLine, normalize_ws};
use crate::model::{BookLayout, ImageRef, PageImage};

/// An image reference discovered on an extracted PDF/document page.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[cfg_attr(feature = "wasm", derive(tsify_next::Tsify))]
#[cfg_attr(feature = "wasm", tsify(into_wasm_abi, from_wasm_abi))]
#[cfg_attr(feature = "wasm", tsify(hashmap_as_object))]
pub struct PageImageRef {
    /// Host-supplied image identifier or asset path (e.g. `"page-12-img-0.jpg"`).
    pub path: String,
    /// MIME type, e.g. `"image/jpeg"` or `"image/png"`.
    pub mime: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
}

impl PageImageRef {
    pub fn into_image_ref(self, line: Option<usize>) -> ImageRef {
        ImageRef {
            path: self.path,
            mime: self.mime,
            alt: self.alt,
            caption: self.caption,
            line,
        }
    }
}

/// One pre-extracted page from a text-layer PDF or document stream.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[cfg_attr(feature = "wasm", derive(tsify_next::Tsify))]
#[cfg_attr(feature = "wasm", tsify(into_wasm_abi, from_wasm_abi))]
#[cfg_attr(feature = "wasm", tsify(hashmap_as_object))]
pub struct PageInput {
    /// 1-based page number (as printed or PDF page index).
    pub page_number: u32,
    /// Extracted text for this page, newline-separated.
    pub text: String,
    /// Optional headings detected on this page (e.g. from larger font sizes).
    #[serde(default)]
    pub headings: Vec<String>,
    /// Optional images extracted from this page.
    #[serde(default)]
    pub images: Vec<PageImageRef>,
}

/// Book-level metadata supplied alongside pre-extracted pages.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[cfg_attr(feature = "wasm", derive(tsify_next::Tsify))]
#[cfg_attr(feature = "wasm", tsify(into_wasm_abi, from_wasm_abi))]
#[cfg_attr(feature = "wasm", tsify(hashmap_as_object))]
pub struct BookMetadataInput {
    /// Caller's label (file name or display title).
    pub label: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub authors: Vec<String>,
    #[serde(default)]
    pub identifiers: Vec<String>,
    #[serde(default)]
    pub subjects: Vec<String>,
    /// Optional precomputed SHA-256 hex digest of the source file. Computed
    /// deterministically from the pages when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    /// Optional cover image reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover: Option<PageImageRef>,
    /// Reflowable vs fixed-layout hint (defaults to `Reflowable`).
    #[serde(default)]
    pub layout: BookLayout,
}

/// Deterministic SHA-256 hex digest for a page stream + metadata.
pub fn pages_sha256(pages: &[PageInput], metadata: &BookMetadataInput) -> String {
    let mut hasher = Sha256::new();
    hasher.update(metadata.title.as_bytes());
    hasher.update(b"\0");
    for author in &metadata.authors {
        hasher.update(author.as_bytes());
        hasher.update(b"\0");
    }
    for page in pages {
        hasher.update(page.page_number.to_le_bytes());
        hasher.update(page.text.as_bytes());
        hasher.update(b"\0");
        for heading in &page.headings {
            hasher.update(heading.as_bytes());
            hasher.update(b"\0");
        }
        for img in &page.images {
            hasher.update(img.path.as_bytes());
            hasher.update(b"\0");
        }
    }
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Clean one [`PageInput`] into [`CleanLine`]s plus its [`PageImage`] record.
pub(crate) fn clean_page(page: &PageInput, doc_path: &str) -> (Vec<CleanLine>, PageImage) {
    let headings: Vec<String> = page
        .headings
        .iter()
        .map(|h| normalize_ws(h).to_ascii_lowercase())
        .filter(|h| !h.is_empty())
        .collect();

    let mut lines: Vec<CleanLine> = Vec::new();
    for raw in page.text.lines() {
        let text = normalize_ws(raw);
        if text.is_empty() {
            continue;
        }
        let is_heading = headings.iter().any(|h| h == &text.to_ascii_lowercase());
        let (block_tag, heading, tag) = if is_heading {
            ("h2".to_string(), Some(2u8), Some("h2".to_string()))
        } else {
            ("p".to_string(), None, None)
        };
        lines.push(CleanLine {
            text,
            block_tag,
            classes: Vec::new(),
            anchors: Vec::new(),
            links: Vec::new(),
            images: Vec::new(),
            heading,
            in_figure: false,
            pagebreak: None,
            transformed: false,
            tag,
        });
    }

    if let Some(first) = lines.first_mut() {
        first.pagebreak = Some(page.page_number.to_string());
    }

    let mut page_images: Vec<ImageRef> = Vec::with_capacity(page.images.len());
    for img_input in &page.images {
        let img = img_input.clone().into_image_ref(None);
        page_images.push(img.clone());
        if let Some(caption) = &img.caption {
            let norm_cap = normalize_ws(caption).to_ascii_lowercase();
            if let Some(target) = lines
                .iter_mut()
                .find(|l| l.text.to_ascii_lowercase() == norm_cap)
            {
                target.in_figure = true;
                target.tag = Some("caption".to_string());
                target.images.push(img);
                continue;
            }
        }
        if let Some(first) = lines.first_mut() {
            first.images.push(img);
        }
    }

    let page_image = PageImage {
        page_index: page.page_number as usize,
        doc_path: doc_path.to_string(),
        images: page_images,
    };

    (lines, page_image)
}
