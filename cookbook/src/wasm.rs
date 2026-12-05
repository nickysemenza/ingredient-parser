//! The browser boundary. A JavaScript host opens a book from EPUB bytes or
//! pre-extracted PDF pages, asks for an outline, layout, page images, section
//! summaries, or an estimate, and runs extraction with a `send` callback (or
//! direct structured model callback) plus an optional `decide` callback for
//! section/image triage and post-extraction QA.
//!
//! Every type crossing here is one of the crate's serde structs; the
//! TypeScript declarations are generated from them by tsify.

use std::rc::Rc;

use futures::FutureExt;
use serde::{Deserialize, Serialize};
use tsify_next::Tsify;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::{JsFuture, future_to_promise};

use crate::cache::NoCache;
use crate::contract::ChunkRequest;
use crate::decision::{
    ChunkQaSummary, DecisionRequest, DecisionResponse, DecisionTransport, ImageClass, ImageSummary,
    QaVerdict, SectionClass, SectionSummary,
};
use crate::executor::StructuredModelTransport;
use crate::gateway::CallResult;
use crate::model::{BookLayout, ImageRef};
use crate::models::{Model, Reasoning};
use crate::pages::{BookMetadataInput, PageInput};
use crate::report::{BookOutline, Estimate, ExtractOptions, Progress};
use crate::transport::{CancelToken, HttpRequest, HttpResponse, Transport, TransportError};
use crate::{Error, Usage};

fn serializer() -> serde_wasm_bindgen::Serializer {
    serde_wasm_bindgen::Serializer::new().serialize_maps_as_objects(true)
}

fn to_js<T: serde::Serialize + ?Sized>(value: &T) -> Result<JsValue, JsError> {
    value
        .serialize(&serializer())
        .map_err(|e| JsError::new(&e.to_string()))
}

fn js_message(value: &JsValue) -> String {
    value
        .dyn_ref::<js_sys::Error>()
        .map(|e| String::from(e.message()))
        .or_else(|| value.as_string())
        .unwrap_or_else(|| "JavaScript error".into())
}

async fn js_sleep(ms: u64) {
    let promise = js_sys::Promise::new(&mut |resolve, _| {
        let window = js_sys::global();
        let set_timeout =
            js_sys::Reflect::get(&window, &"setTimeout".into()).unwrap_or(JsValue::UNDEFINED);
        if let Some(f) = set_timeout.dyn_ref::<js_sys::Function>() {
            let _ = f.call2(&window, &resolve, &JsValue::from_f64(ms as f64));
        } else {
            let _ = resolve.call0(&JsValue::NULL);
        }
    });
    let _ = JsFuture::from(promise).await;
}

/// Carries requests through a JavaScript `send(request) => Promise<response>`.
struct JsTransport {
    send: js_sys::Function,
}

impl Transport for JsTransport {
    async fn send(
        &self,
        request: HttpRequest,
        cancel: &CancelToken,
    ) -> Result<HttpResponse, TransportError> {
        let request = to_js(&request)
            .map_err(|_| TransportError::Other("cannot serialize request".into()))?;
        let promise = self
            .send
            .call1(&JsValue::NULL, &request)
            .map_err(|e| TransportError::Other(js_message(&e)))?;
        let promise = js_sys::Promise::resolve(&promise);
        let response = futures::select_biased! {
            _ = cancel.cancelled().fuse() => return Err(TransportError::Cancelled),
            r = JsFuture::from(promise).fuse() => r.map_err(|e| TransportError::Other(js_message(&e)))?,
        };
        serde_wasm_bindgen::from_value::<HttpResponse>(response)
            .map_err(|e| TransportError::Other(format!("response shape: {e}")))
    }

    async fn sleep(&self, ms: u64) {
        js_sleep(ms).await;
    }
}

/// Carries triage and QA decisions through a JavaScript
/// `decide(request: DecisionRequest) => Promise<DecisionResponse>`.
struct JsDecisionTransport {
    decide: js_sys::Function,
}

impl JsDecisionTransport {
    async fn invoke(
        &self,
        request: &DecisionRequest,
        cancel: &CancelToken,
    ) -> Result<DecisionResponse, TransportError> {
        let js_req = to_js(request)
            .map_err(|_| TransportError::Other("cannot serialize decision request".into()))?;
        let promise = self
            .decide
            .call1(&JsValue::NULL, &js_req)
            .map_err(|e| TransportError::Other(js_message(&e)))?;
        let promise = js_sys::Promise::resolve(&promise);
        let response = futures::select_biased! {
            _ = cancel.cancelled().fuse() => return Err(TransportError::Cancelled),
            r = JsFuture::from(promise).fuse() => r.map_err(|e| TransportError::Other(js_message(&e)))?,
        };
        serde_wasm_bindgen::from_value::<DecisionResponse>(response)
            .map_err(|e| TransportError::Other(format!("decision response shape: {e}")))
    }
}

impl DecisionTransport for JsDecisionTransport {
    async fn classify_section(
        &self,
        summary: &SectionSummary,
        cancel: &CancelToken,
    ) -> Result<SectionClass, TransportError> {
        match self
            .invoke(&DecisionRequest::TriageSection(summary.clone()), cancel)
            .await?
        {
            DecisionResponse::Section { class } => Ok(class),
            other => Err(TransportError::Other(format!(
                "expected section decision response, got {other:?}"
            ))),
        }
    }

    async fn classify_image(
        &self,
        summary: &ImageSummary,
        cancel: &CancelToken,
    ) -> Result<ImageClass, TransportError> {
        match self
            .invoke(&DecisionRequest::TriageImage(summary.clone()), cancel)
            .await?
        {
            DecisionResponse::Image { class } => Ok(class),
            other => Err(TransportError::Other(format!(
                "expected image decision response, got {other:?}"
            ))),
        }
    }

    async fn qa_chunk(
        &self,
        summary: &ChunkQaSummary,
        cancel: &CancelToken,
    ) -> Result<QaVerdict, TransportError> {
        match self
            .invoke(&DecisionRequest::QaChunk(summary.clone()), cancel)
            .await?
        {
            DecisionResponse::Qa { verdict } => Ok(verdict),
            other => Err(TransportError::Other(format!(
                "expected qa decision response, got {other:?}"
            ))),
        }
    }
}

/// Request passed to a JavaScript structured model callback.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Tsify)]
#[tsify(into_wasm_abi, from_wasm_abi)]
pub struct StructuredCallRequest {
    pub model: String,
    pub system: String,
    pub user: String,
    pub tool_name: String,
    #[tsify(type = "unknown")]
    pub tool_schema: serde_json::Value,
    pub max_tokens: u32,
    pub reasoning: Reasoning,
}

/// Response returned by a JavaScript structured model callback.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Tsify)]
#[tsify(into_wasm_abi, from_wasm_abi)]
pub struct StructuredCallResponse {
    #[serde(default)]
    #[tsify(type = "unknown | null")]
    pub input: Option<serde_json::Value>,
    #[serde(default)]
    pub usage: Usage,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub request_id: Option<String>,
    #[serde(default)]
    pub actual_model: Option<String>,
}

/// Carries direct structured tool calls through a JavaScript
/// `call(request: StructuredCallRequest) => Promise<StructuredCallResponse>`.
struct JsStructuredTransport {
    call: js_sys::Function,
}

impl StructuredModelTransport for JsStructuredTransport {
    async fn call_structured(
        &self,
        model: &Model,
        request: &ChunkRequest,
        max_tokens: u32,
        reasoning: Reasoning,
        cancel: &CancelToken,
    ) -> Result<(CallResult, Option<String>), TransportError> {
        let payload = StructuredCallRequest {
            model: model.id.to_string(),
            system: request.system.clone(),
            user: request.user.clone(),
            tool_name: request.tool_name.clone(),
            tool_schema: request.tool_schema.clone(),
            max_tokens,
            reasoning,
        };
        let js_req = to_js(&payload)
            .map_err(|_| TransportError::Other("cannot serialize structured request".into()))?;
        let promise = self
            .call
            .call1(&JsValue::NULL, &js_req)
            .map_err(|e| TransportError::Other(js_message(&e)))?;
        let promise = js_sys::Promise::resolve(&promise);
        let response = futures::select_biased! {
            _ = cancel.cancelled().fuse() => return Err(TransportError::Cancelled),
            r = JsFuture::from(promise).fuse() => r.map_err(|e| TransportError::Other(js_message(&e)))?,
        };
        let decoded = serde_wasm_bindgen::from_value::<StructuredCallResponse>(response)
            .map_err(|e| TransportError::Other(format!("structured response shape: {e}")))?;
        Ok((
            CallResult {
                input: decoded.input,
                usage: decoded.usage,
                truncated: decoded.truncated,
                request_id: decoded.request_id,
            },
            decoded.actual_model,
        ))
    }

    async fn sleep(&self, ms: u64) {
        js_sleep(ms).await;
    }
}

/// An opened cookbook (EPUB or pre-extracted page stream). Keep it around for
/// `read_image`; drop it to free the bytes.
#[wasm_bindgen]
pub struct Book {
    inner: Rc<crate::Book>,
    cancel: CancelToken,
}

/// Open an EPUB from its bytes. `label` names it in reports and gateway
/// metadata (a file name is fine).
#[wasm_bindgen]
pub fn open_book(bytes: Vec<u8>, label: String) -> Result<Book, JsError> {
    open_epub(bytes, label)
}

/// Open an EPUB from its bytes.
#[wasm_bindgen]
pub fn open_epub(bytes: Vec<u8>, label: String) -> Result<Book, JsError> {
    let inner = crate::Book::open_epub(bytes, label).map_err(|e| JsError::new(&e.to_string()))?;
    Ok(Book {
        inner: Rc::new(inner),
        cancel: CancelToken::new(),
    })
}

/// Open a pre-extracted page stream (such as text-layer PDF pages extracted via
/// `pdf.js` in a Web Worker) into the exact same extraction pipeline.
#[wasm_bindgen]
pub fn open_pages(
    #[wasm_bindgen(unchecked_param_type = "PageInput[]")] pages: JsValue,
    metadata: BookMetadataInput,
) -> Result<Book, JsError> {
    let pages: Vec<PageInput> = serde_wasm_bindgen::from_value(pages)
        .map_err(|e| JsError::new(&format!("invalid pages input: {e}")))?;
    let inner =
        crate::Book::open_pages(&pages, metadata).map_err(|e| JsError::new(&e.to_string()))?;
    Ok(Book {
        inner: Rc::new(inner),
        cancel: CancelToken::new(),
    })
}

#[wasm_bindgen]
impl Book {
    pub fn outline(&self) -> BookOutline {
        self.inner.outline()
    }

    pub fn layout(&self) -> BookLayout {
        self.inner.layout()
    }

    #[wasm_bindgen(unchecked_return_type = "PageImage[]")]
    pub fn page_images(&self) -> Result<JsValue, JsError> {
        to_js(self.inner.page_images())
    }

    #[wasm_bindgen(unchecked_return_type = "SectionSummary[]")]
    pub fn section_summaries(&self) -> Result<JsValue, JsError> {
        to_js(&self.inner.section_summaries())
    }

    /// Cost and time before spending anything. The browser has no chunk
    /// cache, so every chunk counts.
    pub fn estimate(&self, options: ExtractOptions) -> Result<Estimate, JsError> {
        self.inner
            .estimate(&options, &NoCache)
            .map_err(|e| JsError::new(&e.to_string()))
    }

    /// Run extraction. `send(request)` must return a promise of
    /// `{status, headers, body}`; `on_progress(progress)` is called after
    /// every settled chunk. Resolves with the `Extraction`; rejects with the
    /// error message, or with `"cancelled"` after `cancel()`.
    #[wasm_bindgen(unchecked_return_type = "Promise<Extraction>")]
    pub fn extract(
        &self,
        options: ExtractOptions,
        send: js_sys::Function,
        on_progress: js_sys::Function,
    ) -> js_sys::Promise {
        self.extract_with_decision(options, send, None, on_progress)
    }

    /// Run extraction with an optional JS `decide(request: DecisionRequest) =>
    /// Promise<DecisionResponse>` callback for section triage, image triage,
    /// and post-extraction QA.
    #[wasm_bindgen(unchecked_return_type = "Promise<Extraction>")]
    pub fn extract_with_decision(
        &self,
        options: ExtractOptions,
        send: js_sys::Function,
        decide: Option<js_sys::Function>,
        on_progress: js_sys::Function,
    ) -> js_sys::Promise {
        let book = Rc::clone(&self.inner);
        let cancel = self.cancel.clone();
        future_to_promise(async move {
            let transport = JsTransport { send };
            let decision = decide.map(|decide| JsDecisionTransport { decide });
            let progress = |p: Progress| {
                if let Ok(value) = to_js(&p) {
                    let _ = on_progress.call1(&JsValue::NULL, &value);
                }
            };
            match book
                .extract_full(
                    &options,
                    &transport,
                    decision.as_ref(),
                    &NoCache,
                    &cancel,
                    progress,
                )
                .await
            {
                Ok(extraction) => to_js(&extraction).map_err(JsValue::from),
                Err(Error::Cancelled(_)) => Err(JsValue::from_str("cancelled")),
                Err(e) => Err(JsValue::from_str(&e.to_string())),
            }
        })
    }

    /// Run extraction using a direct JS structured model callback
    /// `call_structured(request: StructuredCallRequest) => Promise<StructuredCallResponse>`
    /// plus an optional JS `decide` callback.
    #[wasm_bindgen(unchecked_return_type = "Promise<Extraction>")]
    pub fn extract_structured(
        &self,
        options: ExtractOptions,
        call_structured: js_sys::Function,
        decide: Option<js_sys::Function>,
        on_progress: js_sys::Function,
    ) -> js_sys::Promise {
        let book = Rc::clone(&self.inner);
        let cancel = self.cancel.clone();
        future_to_promise(async move {
            let transport = JsStructuredTransport {
                call: call_structured,
            };
            let decision = decide.map(|decide| JsDecisionTransport { decide });
            let progress = |p: Progress| {
                if let Ok(value) = to_js(&p) {
                    let _ = on_progress.call1(&JsValue::NULL, &value);
                }
            };
            match book
                .extract_structured(
                    &options,
                    transport,
                    decision.as_ref(),
                    &NoCache,
                    &cancel,
                    progress,
                )
                .await
            {
                Ok(extraction) => to_js(&extraction).map_err(JsValue::from),
                Err(Error::Cancelled(_)) => Err(JsValue::from_str("cancelled")),
                Err(e) => Err(JsValue::from_str(&e.to_string())),
            }
        })
    }

    /// Stop an extraction in flight. The pending promise rejects with
    /// `"cancelled"`. A new extraction on the same book needs a fresh token,
    /// so this book cannot be extracted again after cancelling.
    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    /// Image bytes for an `ImageRef.path`, or `undefined`.
    pub fn read_image(&self, path: &str) -> Option<Vec<u8>> {
        self.inner.read_image(path).map(|(bytes, _)| bytes)
    }

    pub fn image_mime(&self, path: &str) -> Option<String> {
        self.inner.read_image(path).map(|(_, mime)| mime)
    }

    pub fn cover(&self) -> Option<ImageRef> {
        self.inner.cover().cloned()
    }

    pub fn sha256(&self) -> String {
        self.inner.source().sha256.clone()
    }
}

/// Token usage from a raw provider response body, for hosts that record usage
/// per call. `model` is the catalog id the request was built for.
#[wasm_bindgen]
pub fn usage_from_response(model: &str, body: &str) -> Option<Usage> {
    crate::usage_from_response(model, body)
}

/// What a host records per gateway call: the provider, the token usage, and
/// the catalog's cost for it (`None` for unpriced models).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Tsify)]
#[tsify(into_wasm_abi, from_wasm_abi)]
pub struct GatewayCallUsage {
    pub provider: String,
    pub usage: Usage,
    pub cost_usd: Option<f64>,
}

/// Usage and cost from a raw provider response body, for AI-usage accounting.
#[wasm_bindgen]
pub fn gateway_call_usage(model: &str, body: &str) -> Option<GatewayCallUsage> {
    let m = crate::models::model(model)?;
    let usage = crate::gateway::usage_from_response(m.route, body)?;
    Some(GatewayCallUsage {
        provider: m.provider.as_str().to_string(),
        usage,
        cost_usd: crate::cost::cost_for_usage(m, &usage),
    })
}

/// The catalog's default model ladder, for display.
#[wasm_bindgen]
pub fn default_ladder() -> Vec<String> {
    crate::models::DEFAULT_LADDER
        .iter()
        .map(|s| s.to_string())
        .collect()
}

/// Reports which parts of the extraction were served by which model, so a host
/// can render the catalog entries by id.
#[wasm_bindgen]
pub fn model_catalog() -> Result<JsValue, JsError> {
    to_js(&crate::models::catalog())
}
