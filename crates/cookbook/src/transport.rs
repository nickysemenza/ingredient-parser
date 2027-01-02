//! The one seam between the runtime-agnostic core and a host: carrying a fully
//! built gateway request over HTTP.
//!
//! The core builds the path, headers, and body; it never sees credentials. A
//! native host adds the gateway base URL and `cf-aig-authorization` and sends
//! with reqwest; the browser host hands the request to cubby's server, which
//! signs and forwards it.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use serde::{Deserialize, Serialize};

/// A request relative to the gateway root, e.g. path `/anthropic/v1/messages`.
/// Headers never include authorization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[cfg_attr(feature = "wasm", derive(tsify_next::Tsify))]
#[cfg_attr(feature = "wasm", tsify(into_wasm_abi, from_wasm_abi))]
#[cfg_attr(feature = "wasm", tsify(hashmap_as_object))]
pub struct HttpRequest {
    pub path: String,
    pub headers: Vec<(String, String)>,
    #[cfg_attr(feature = "typescript", ts(type = "unknown"))]
    #[cfg_attr(feature = "wasm", tsify(type = "unknown"))]
    pub body: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[cfg_attr(feature = "wasm", derive(tsify_next::Tsify))]
#[cfg_attr(feature = "wasm", tsify(into_wasm_abi, from_wasm_abi))]
#[cfg_attr(feature = "wasm", tsify(hashmap_as_object))]
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl HttpResponse {
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// First header value with this name, case-insensitively.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// No usable HTTP response was obtained.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TransportError {
    #[error("request timed out")]
    Timeout,
    #[error("could not connect")]
    Connect,
    #[error("cancelled")]
    Cancelled,
    #[error("allowance exhausted: {0}")]
    Allowance(String),
    #[error("{0}")]
    Other(String),
}

impl TransportError {
    pub fn kind(&self) -> &'static str {
        match self {
            TransportError::Timeout => "timeout",
            TransportError::Connect => "connect",
            TransportError::Cancelled => "cancelled",
            TransportError::Other(_) => "other",
            TransportError::Allowance(_) => "allowance",
        }
    }
}

/// Carries one request. Implementations may consult `cancel` to abandon a
/// call in flight; the core stops issuing calls once it is set either way.
pub trait Transport {
    fn send(
        &self,
        request: HttpRequest,
        cancel: &CancelToken,
    ) -> impl std::future::Future<Output = Result<HttpResponse, TransportError>>;

    /// Wait before a retry. The default returns at once, which is right for
    /// tests; hosts back it with their timer.
    fn sleep(&self, _ms: u64) -> impl std::future::Future<Output = ()> {
        std::future::ready(())
    }
}

/// A shared cancellation flag that also wakes anyone awaiting it.
#[derive(Debug, Clone, Default)]
pub struct CancelToken(Arc<Inner>);

#[derive(Debug, Default)]
struct Inner {
    cancelled: AtomicBool,
    next_id: AtomicU64,
    wakers: Mutex<Vec<(u64, Waker)>>,
    failure: Mutex<Option<String>>,
}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        let wakers = {
            let mut guard = self.0.wakers.lock().unwrap_or_else(|e| e.into_inner());
            self.0.cancelled.store(true, Ordering::SeqCst);
            std::mem::take(&mut *guard)
        };
        for (_, waker) in wakers {
            waker.wake();
        }
    }

    pub fn fail(&self, message: String) {
        let mut failure = self.0.failure.lock().unwrap_or_else(|e| e.into_inner());
        if failure.is_none() {
            *failure = Some(message);
        }
        drop(failure);
        self.cancel();
    }

    pub fn failure(&self) -> Option<String> {
        self.0
            .failure
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::SeqCst)
    }

    /// Resolves when the token is cancelled.
    pub fn cancelled(&self) -> Cancelled {
        Cancelled {
            token: self.clone(),
            id: None,
        }
    }
}

pub struct Cancelled {
    token: CancelToken,
    id: Option<u64>,
}

impl Drop for Cancelled {
    fn drop(&mut self) {
        if let Some(id) = self.id.take() {
            self.token
                .0
                .wakers
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|(entry_id, _)| *entry_id != id);
        }
    }
}

impl Future for Cancelled {
    type Output = ();

    fn poll(self: std::pin::Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let this = self.get_mut();
        if this.token.is_cancelled() {
            return Poll::Ready(());
        }
        let mut wakers = this
            .token
            .0
            .wakers
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if this.token.is_cancelled() {
            return Poll::Ready(());
        }
        if let Some(id) = this.id {
            if let Some((_, slot)) = wakers.iter_mut().find(|(entry_id, _)| *entry_id == id) {
                slot.clone_from(cx.waker());
            } else {
                wakers.push((id, cx.waker().clone()));
            }
        } else {
            let id = this.token.0.next_id.fetch_add(1, Ordering::Relaxed);
            this.id = Some(id);
            wakers.push((id, cx.waker().clone()));
        }
        Poll::Pending
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_lookup_is_case_insensitive() {
        let r = HttpResponse {
            status: 200,
            headers: vec![("CF-AIG-Log-Id".into(), "abc".into())],
            body: String::new(),
        };
        assert_eq!(r.header("cf-aig-log-id"), Some("abc"));
        assert!(r.is_success());
        assert!(!HttpResponse { status: 429, ..r }.is_success());
    }

    #[test]
    fn cancel_wakes_waiters() {
        let token = CancelToken::new();
        let waiter = token.cancelled();
        let mut waiter = Box::pin(waiter);
        let waker = std::task::Waker::noop();
        let mut cx = Context::from_waker(waker);
        assert!(waiter.as_mut().poll(&mut cx).is_pending());
        token.cancel();
        assert!(token.is_cancelled());
        assert!(waiter.as_mut().poll(&mut cx).is_ready());
    }

    #[test]
    fn dropped_and_repolled_cancelled_futures_do_not_leak_wakers() {
        let token = CancelToken::new();
        let waker = std::task::Waker::noop();
        let mut cx = Context::from_waker(waker);

        // Simulating repeated select_biased! iterations creating and dropping Cancelled.
        for _ in 0..50 {
            let mut waiter = Box::pin(token.cancelled());
            assert!(waiter.as_mut().poll(&mut cx).is_pending());
            assert!(waiter.as_mut().poll(&mut cx).is_pending());
            assert_eq!(token.0.wakers.lock().unwrap().len(), 1);
        }
        assert!(
            token.0.wakers.lock().unwrap().is_empty(),
            "dropping Cancelled removes its registered waker"
        );
    }
}
