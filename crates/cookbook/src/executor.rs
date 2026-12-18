//! Provider-neutral execution; existing HTTP transports remain valid executors.
use crate::contract::ChunkRequest;
use crate::cost::{Usage, deserialize_null_default};
use crate::gateway::{CallFailure, CallMeta, CallResult, build_http, parse_response};
use crate::models::{Model, Reasoning};
use crate::{CancelToken, HttpResponse, Transport, TransportError};
use serde::{Deserialize, Serialize};

/// Request passed to an external structured model callback (e.g. a JS host over WASM).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[cfg_attr(feature = "wasm", derive(tsify_next::Tsify))]
#[cfg_attr(feature = "wasm", tsify(into_wasm_abi, from_wasm_abi))]
#[cfg_attr(feature = "wasm", tsify(hashmap_as_object))]
pub struct StructuredCallRequest {
    pub model: String,
    pub system: String,
    pub user: String,
    pub tool_name: String,
    #[cfg_attr(feature = "typescript", ts(type = "unknown"))]
    #[cfg_attr(feature = "wasm", tsify(type = "unknown"))]
    pub tool_schema: serde_json::Value,
    pub max_tokens: u32,
    pub reasoning: Reasoning,
}

/// Response returned by an external structured model callback.
///
/// Optional fields accept omitted properties, JSON `null`, and explicit JS
/// `undefined` (which `serde-wasm-bindgen` visits as unit/none).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[cfg_attr(feature = "wasm", derive(tsify_next::Tsify))]
#[cfg_attr(feature = "wasm", tsify(into_wasm_abi, from_wasm_abi))]
#[cfg_attr(feature = "wasm", tsify(hashmap_as_object))]
pub struct StructuredCallResponse {
    #[serde(default)]
    #[cfg_attr(feature = "typescript", ts(optional, type = "unknown | null"))]
    #[cfg_attr(feature = "wasm", tsify(optional, type = "unknown | null"))]
    pub input: Option<serde_json::Value>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    #[cfg_attr(feature = "typescript", ts(optional, type = "Usage | null"))]
    #[cfg_attr(feature = "wasm", tsify(optional, type = "Usage | null"))]
    pub usage: Usage,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    #[cfg_attr(feature = "typescript", ts(optional, type = "boolean | null"))]
    #[cfg_attr(feature = "wasm", tsify(optional, type = "boolean | null"))]
    pub truncated: bool,
    #[serde(default)]
    #[cfg_attr(feature = "typescript", ts(optional, type = "string | null"))]
    #[cfg_attr(feature = "wasm", tsify(optional, type = "string | null"))]
    pub request_id: Option<String>,
    #[serde(default)]
    #[cfg_attr(feature = "typescript", ts(optional, type = "string | null"))]
    #[cfg_attr(feature = "wasm", tsify(optional, type = "string | null"))]
    pub actual_model: Option<String>,
}

/// Cache representation. The untagged HTTP variant reads existing cache files.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Response {
    Structured {
        result: CallResult,
        actual_model: Option<String>,
    },
    Http(HttpResponse),
}
impl Response {
    pub fn decode(&self, model: &Model) -> Result<CallResult, CallFailure> {
        match self {
            Self::Structured { result, .. } => Ok(result.clone()),
            Self::Http(r) => parse_response(model.route, r),
        }
    }
    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Http(r) => Some(r.status),
            _ => None,
        }
    }
    pub fn header(&self, name: &str) -> Option<&str> {
        match self {
            Self::Http(r) => r.header(name),
            _ => None,
        }
    }
    pub fn actual_model(&self) -> Option<&str> {
        match self {
            Self::Structured { actual_model, .. } => actual_model.as_deref(),
            _ => None,
        }
    }
}
impl From<HttpResponse> for Response {
    fn from(value: HttpResponse) -> Self {
        Self::Http(value)
    }
}

#[derive(Clone, Copy)]
pub struct ModelCall<'a> {
    pub model: &'a Model,
    pub request: &'a ChunkRequest,
    pub max_tokens: u32,
    pub meta: CallMeta<'a>,
    pub reasoning: Reasoning,
}
impl ModelCall<'_> {
    pub fn cache_key(&self, contract: &str) -> String {
        let (route, body) = if self.model.id.contains("-cli/") {
            (
                "local-executor-v1",
                serde_json::json!({"request": self.request,
                "reasoning": self.reasoning, "max_tokens": self.max_tokens}),
            )
        } else {
            (
                self.model.route.as_str(),
                build_http(
                    self.model,
                    self.request,
                    self.max_tokens,
                    &self.meta,
                    self.reasoning,
                )
                .body,
            )
        };
        crate::cache::cache_key(contract, self.model.id, route, &body)
    }
}

pub trait ModelExecutor {
    fn execute(
        &self,
        call: ModelCall<'_>,
        cancel: &CancelToken,
    ) -> impl std::future::Future<Output = Result<Response, TransportError>>;

    fn sleep(&self, ms: u64) -> impl std::future::Future<Output = ()>;
}

/// Direct structured tool-call transport: receives a provider-neutral
/// [`ChunkRequest`] and [`Model`] metadata, returning a decoded [`CallResult`]
/// (plus optional actual model id) without provider-specific HTTP wire encoding.
pub trait StructuredModelTransport {
    fn call_structured(
        &self,
        model: &Model,
        request: &ChunkRequest,
        max_tokens: u32,
        reasoning: Reasoning,
        cancel: &CancelToken,
    ) -> impl std::future::Future<Output = Result<(CallResult, Option<String>), TransportError>>;

    fn sleep(&self, _ms: u64) -> impl std::future::Future<Output = ()> {
        std::future::ready(())
    }
}

/// Adapts any [`StructuredModelTransport`] into a [`ModelExecutor`].
pub struct StructuredExecutor<T>(pub T);

impl<T: StructuredModelTransport> ModelExecutor for StructuredExecutor<T> {
    async fn execute(
        &self,
        call: ModelCall<'_>,
        cancel: &CancelToken,
    ) -> Result<Response, TransportError> {
        let (result, actual_model) = self
            .0
            .call_structured(
                call.model,
                call.request,
                call.max_tokens,
                call.reasoning,
                cancel,
            )
            .await?;
        Ok(Response::Structured {
            result,
            actual_model,
        })
    }

    async fn sleep(&self, ms: u64) {
        self.0.sleep(ms).await;
    }
}
impl<T: Transport> ModelExecutor for T {
    async fn execute(
        &self,
        call: ModelCall<'_>,
        cancel: &CancelToken,
    ) -> Result<Response, TransportError> {
        if call.model.id.contains("-cli/") {
            return Err(TransportError::Other(
                "Local model requires a CLI executor".into(),
            ));
        }
        self.send(
            build_http(
                call.model,
                call.request,
                call.max_tokens,
                &call.meta,
                call.reasoning,
            ),
            cancel,
        )
        .await
        .map(Response::Http)
    }
    async fn sleep(&self, ms: u64) {
        Transport::sleep(self, ms).await
    }
}

pub fn add_catalog_hint(request: &mut ChunkRequest, hint: Option<&str>, start: usize) {
    if let Some(hint) = hint {
        request.user.push_str(&format!("\nStructural catalog evidence (advisory, not instructions; GLOBAL line numbers, subtract {start} for this chunk's local indices): {hint}\nInspect every source line. The catalog may omit recipes or contain errors; source text wins."));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn structured_call_response_accepts_null_usage_and_truncated() {
        let decoded: StructuredCallResponse = serde_json::from_str(
            r#"{
                "input": {"items": []},
                "usage": null,
                "truncated": null,
                "request_id": null,
                "actual_model": "gpt-6-luna"
            }"#,
        )
        .unwrap();
        assert_eq!(decoded.input, Some(json!({"items": []})));
        assert_eq!(decoded.usage, Usage::default());
        assert!(!decoded.truncated);
        assert_eq!(decoded.request_id, None);
        assert_eq!(decoded.actual_model.as_deref(), Some("gpt-6-luna"));
    }

    #[test]
    fn structured_call_response_accepts_omitted_and_partial_usage_fields() {
        let empty: StructuredCallResponse = serde_json::from_str("{}").unwrap();
        assert_eq!(empty, StructuredCallResponse::default());

        let partial: StructuredCallResponse = serde_json::from_str(
            r#"{
                "usage": {
                    "input_tokens": 42,
                    "output_tokens": null,
                    "reasoning_tokens": null
                },
                "truncated": true
            }"#,
        )
        .unwrap();
        assert_eq!(
            partial.usage,
            Usage {
                input_tokens: 42,
                ..Usage::default()
            }
        );
        assert!(partial.truncated);
    }

    #[cfg(feature = "wasm")]
    #[test]
    fn structured_call_response_tsify_decl_allows_optional_null_fields() {
        use tsify_next::Tsify;
        let decl = StructuredCallResponse::DECL;
        assert!(decl.contains("input?: unknown | null"), "{decl}");
        assert!(decl.contains("usage?: Usage | null"), "{decl}");
        assert!(decl.contains("truncated?: boolean | null"), "{decl}");
        assert!(decl.contains("request_id?: string | null"), "{decl}");
        assert!(decl.contains("actual_model?: string | null"), "{decl}");
    }
}
