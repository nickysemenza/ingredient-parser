//! Network fetch layer for recipe scraping: downloads a recipe page's HTML
//! and hands it to [`scrape`] for extraction.
//!
//! [`Fetcher`] wraps a `reqwest` client (with a descriptive bot user-agent so
//! recipe sites don't block it) and an optional URL → HTML cache for
//! offline/replay testing (`Fetcher::new_with_cache`). [`Fetcher::scrape_url`]
//! is the one entry point most callers need — it fetches (or reads from
//! cache) then calls [`scrape`].

use std::collections::HashMap;
use std::time::{Duration, Instant};

use tracing::{debug, error};

use crate::{ScrapeError, ScrapedRecipe, scrape};

const HTTP_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const HTTP_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

fn http_client() -> reqwest::Result<reqwest::Client> {
    http_client_with_timeouts(HTTP_CONNECT_TIMEOUT, HTTP_REQUEST_TIMEOUT)
}

fn http_client_with_timeouts(
    connect_timeout: Duration,
    timeout: Duration,
) -> reqwest::Result<reqwest::Client> {
    // Bounded timeouts: without them a hung/slow-loris server stalls
    // scrape_url forever (reqwest's default has NO total or connect timeout).
    reqwest::Client::builder()
        .timeout(timeout)
        .connect_timeout(connect_timeout)
        .build()
}

#[derive(Debug)]
pub struct Fetcher {
    client: Result<reqwest::Client, String>,
    cache: Option<HashMap<String, String>>,
}
impl Fetcher {
    /// Construct while retaining transport initialization failures for a
    /// cache miss by `scrape_url`. Use `try_new` to detect them immediately.
    pub fn new() -> Self {
        Fetcher {
            client: http_client().map_err(|error| error.to_string()),
            cache: None,
        }
    }
    /// Cached reads remain available even if network initialization fails.
    pub fn new_with_cache(m: HashMap<String, String>) -> Self {
        Fetcher {
            client: http_client().map_err(|error| error.to_string()),
            cache: Some(m),
        }
    }
    /// Construct eagerly, returning TLS/resolver initialization errors.
    pub fn try_new() -> Result<Self, ScrapeError> {
        Self::try_new_with_cache(HashMap::new()).map(|mut fetcher| {
            fetcher.cache = None;
            fetcher
        })
    }

    /// Construct a cache-backed fetcher and validate its network transport.
    pub fn try_new_with_cache(cache: HashMap<String, String>) -> Result<Self, ScrapeError> {
        Ok(Self {
            client: Ok(http_client().map_err(|error| ScrapeError::Http(error.to_string()))?),
            cache: Some(cache),
        })
    }

    #[tracing::instrument(name = "scrape_url", skip(self))]
    pub async fn scrape_url(&self, url: &str) -> Result<ScrapedRecipe, ScrapeError> {
        let body = self.fetch_html(url).await?;
        scrape(body.as_ref(), url)
    }

    #[tracing::instrument(skip(self))]
    pub async fn fetch_html(&self, url: &str) -> Result<String, ScrapeError> {
        if let Some(cache) = &self.cache
            && let Some(cached) = cache.get(url)
        {
            return Ok(cached.to_string());
        }

        let client = self
            .client
            .as_ref()
            .map_err(|error| ScrapeError::Http(error.clone()))?;
        let started = Instant::now();
        let r = client
            .get(url)
            // A bare "recipe" UA gets blocked by many sites; use a descriptive,
            // browser-prefixed bot UA that real recipe sites generally accept.
            .header(
                "user-agent",
                concat!(
                    "Mozilla/5.0 (compatible; ingredient-parser/",
                    env!("CARGO_PKG_VERSION"),
                    "; +https://github.com/nickysemenza/ingredient-parser)"
                ),
            )
            .send()
            .await
            .map_err(|e| ScrapeError::Http(e.to_string()))?;
        debug!(
            status = r.status().as_u16(),
            elapsed_ms = started.elapsed().as_millis() as u64,
            "response received"
        );
        if let Err(e) = r.error_for_status_ref() {
            let err_string = e.to_string();
            error!(
                "failed to fetch {}: {}",
                url,
                r.text().await.unwrap_or_default()
            );
            return Err(ScrapeError::Http(err_string));
        }
        r.text()
            .await
            .map_err(|e| ScrapeError::Http(format!("failed to read response body: {e}")))
    }
}

impl Default for Fetcher {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // `.invalid` is RFC 2606-reserved and guaranteed never to resolve; a
    // registrable name (the old doesnotresolve.com) could be bought or
    // wildcarded by a captive resolver, inverting these tests.
    const UNRESOLVABLE: &str = "https://nonexistent.invalid";

    /// The client builder enforces the configured timeouts: a request to a
    /// non-routable address must resolve (with an error) rather than hang
    /// forever. `192.0.2.1` is TEST-NET-1 (RFC 5737), reserved and
    /// non-routable, so no live network is needed — either the connect is
    /// blackholed and the connect-timeout fires, or (in a network-isolated
    /// sandbox) it fails immediately. Using a short connect timeout here
    /// exercises the real timeout machinery without stalling test runs for 10s.
    #[tokio::test]
    async fn http_client_request_is_bounded_by_timeouts() {
        assert!(http_client().is_ok());
        assert!(HTTP_CONNECT_TIMEOUT < HTTP_REQUEST_TIMEOUT);
        let client =
            http_client_with_timeouts(Duration::from_millis(200), Duration::from_secs(1)).unwrap();
        let fut = client.get("http://192.0.2.1/").send();
        let result = tokio::time::timeout(Duration::from_secs(5), fut).await;
        // Did not exceed the outer bound (i.e. the built-in timeouts kicked in).
        assert!(
            result.is_ok(),
            "request should complete within the configured timeouts, not hang"
        );
        // And it errored rather than somehow connecting to a reserved address.
        assert!(result.unwrap().is_err());
    }

    #[tokio::test]
    async fn scrape_errors() {
        std::assert_matches!(
            Fetcher::new().scrape_url(UNRESOLVABLE).await.unwrap_err(),
            crate::ScrapeError::Http(_)
        );

        assert_eq!(
            Fetcher::new_with_cache(HashMap::from([(
                UNRESOLVABLE.to_string(),
                "foo".to_string(),
            )]))
            .fetch_html(UNRESOLVABLE)
            .await
            .unwrap(),
            "foo"
        );
    }

    #[tokio::test]
    async fn construction_failure_is_returned_and_cached_reads_still_work() {
        let fetcher = Fetcher {
            client: Err("TLS initialization failed".to_string()),
            cache: Some(HashMap::from([("cached".to_string(), "body".to_string())])),
        };
        assert_eq!(fetcher.fetch_html("cached").await.unwrap(), "body");
        std::assert_matches!(
            fetcher.fetch_html("uncached").await,
            Err(ScrapeError::Http(message)) if message == "TLS initialization failed"
        );
        assert!(Fetcher::try_new().is_ok());
    }

    #[tokio::test]
    async fn test_cache_hit() {
        let html_content = r#"<!DOCTYPE html>
<html>
<head>
<script type="application/ld+json">
{
  "name": "Test Recipe",
  "recipeIngredient": ["1 cup flour"],
  "recipeInstructions": []
}
</script>
</head>
<body></body>
</html>"#;

        let fetcher = Fetcher::new_with_cache(HashMap::from([(
            "https://example.com/recipe".to_string(),
            html_content.to_string(),
        )]));

        // This should hit the cache and not make a network request
        let result = fetcher.scrape_url("https://example.com/recipe").await;
        assert!(result.is_ok());
        let recipe = result.unwrap();
        assert_eq!(recipe.name, "Test Recipe");
    }
}
