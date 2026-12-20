//! HTTP client for the Anthropic Messages API: streaming, retries with backoff,
//! key validation, and readable error messages.

use std::time::Duration;

use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use super::stream::{SseParser, StreamAccumulator, StreamUpdate};
use super::types::Completion;
use crate::logging::redact;

pub const API_VERSION: &str = "2023-06-01";
const MAX_RETRIES: u32 = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApiError {
    InvalidKey,
    PermissionDenied(String),
    RateLimited { retry_after: Option<u64> },
    Overloaded(String),
    InsufficientCredits,
    Network(String),
    Http { status: u16, message: String },
    Cancelled,
}

impl ApiError {
    /// A short, readable sentence for the UI. Never contains raw bodies or keys.
    pub fn user_message(&self) -> String {
        match self {
            ApiError::InvalidKey => {
                "The API key was rejected. Check the key and try again.".to_string()
            }
            ApiError::PermissionDenied(m) => format!("This key is not allowed to do that. {m}"),
            ApiError::RateLimited { retry_after } => match retry_after {
                Some(s) => format!("Rate limited by the API. Try again in about {s} seconds."),
                None => "Rate limited by the API. Try again in a moment.".to_string(),
            },
            ApiError::Overloaded(m) => {
                format!("The API is busy right now. Try again shortly. {m}")
            }
            ApiError::InsufficientCredits => {
                "Your Anthropic account has insufficient credits. Add credits at console.anthropic.com.".to_string()
            }
            ApiError::Network(m) => format!("Network problem: {m}. Check your connection."),
            ApiError::Http { status, message } => format!("The API returned an error ({status}): {message}"),
            ApiError::Cancelled => "Stopped.".to_string(),
        }
    }

    fn is_retryable(&self) -> bool {
        matches!(
            self,
            ApiError::RateLimited { .. } | ApiError::Overloaded(_) | ApiError::Network(_)
        )
    }
}

/// Client bound to one API key and base URL.
#[derive(Clone)]
pub struct ApiClient {
    http: reqwest::Client,
    base: String,
    key: String,
}

impl ApiClient {
    pub fn new(http: reqwest::Client, base: &str, key: &str) -> ApiClient {
        ApiClient {
            http,
            base: base.trim_end_matches('/').to_string(),
            key: key.to_string(),
        }
    }

    /// Builds the shared HTTP client (rustls, sensible connect timeout).
    pub fn build_http() -> Result<reqwest::Client, String> {
        reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .user_agent(concat!("claude-agent-desktop/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| format!("Could not start the network client: {e}"))
    }

    fn request(&self, path: &str) -> reqwest::RequestBuilder {
        self.http
            .post(format!("{}{}", self.base, path))
            .header("x-api-key", &self.key)
            .header("anthropic-version", API_VERSION)
            .header("content-type", "application/json")
    }

    /// Sends a one-token request to confirm the key works before it is saved.
    pub async fn validate(&self, model: &str) -> Result<(), ApiError> {
        let body = json!({
            "model": model,
            "max_tokens": 1,
            "messages": [{"role": "user", "content": "ping"}]
        });
        let response = self
            .request("/v1/messages")
            .json(&body)
            .send()
            .await
            .map_err(|e| ApiError::Network(e.to_string()))?;
        if response.status().is_success() {
            return Ok(());
        }
        Err(map_error(response).await)
    }

    /// Streams one Messages request. Text is reported through `on_update` as it arrives.
    /// Rate limits and overload errors are retried with exponential backoff; `on_retry`
    /// is told about each wait so the UI can show it.
    pub async fn stream(
        &self,
        body: &Value,
        cancel: &CancellationToken,
        on_update: &mut (dyn FnMut(StreamUpdate) + Send),
        on_retry: &mut (dyn FnMut(String) + Send),
    ) -> Result<Completion, ApiError> {
        let mut attempt = 0;
        loop {
            if cancel.is_cancelled() {
                return Err(ApiError::Cancelled);
            }
            let result = tokio::select! {
                _ = cancel.cancelled() => return Err(ApiError::Cancelled),
                r = self.stream_once(body, cancel, on_update) => r,
            };
            match result {
                Ok(done) => return Ok(done),
                Err(err) if err.is_retryable() && attempt < MAX_RETRIES => {
                    attempt += 1;
                    let wait = match &err {
                        ApiError::RateLimited {
                            retry_after: Some(s),
                        } => (*s).clamp(1, 120),
                        _ => (1u64 << (attempt - 1)).min(32),
                    };
                    on_retry(format!(
                        "{} Retrying in {wait}s (attempt {attempt} of {MAX_RETRIES})…",
                        err.user_message()
                    ));
                    tokio::select! {
                        _ = cancel.cancelled() => return Err(ApiError::Cancelled),
                        _ = tokio::time::sleep(Duration::from_secs(wait)) => {}
                    }
                }
                Err(err) => return Err(err),
            }
        }
    }

    async fn stream_once(
        &self,
        body: &Value,
        cancel: &CancellationToken,
        on_update: &mut (dyn FnMut(StreamUpdate) + Send),
    ) -> Result<Completion, ApiError> {
        let mut body = body.clone();
        body["stream"] = Value::Bool(true);
        let mut response = self
            .request("/v1/messages")
            .header("accept", "text/event-stream")
            .json(&body)
            .send()
            .await
            .map_err(|e| ApiError::Network(e.to_string()))?;

        if !response.status().is_success() {
            return Err(map_error(response).await);
        }

        let mut parser = SseParser::new();
        let mut acc = StreamAccumulator::new();
        loop {
            let chunk = tokio::select! {
                _ = cancel.cancelled() => return Err(ApiError::Cancelled),
                c = response.chunk() => c.map_err(|e| ApiError::Network(e.to_string()))?,
            };
            let Some(chunk) = chunk else { break };
            for event in parser.feed(&chunk) {
                match acc.apply(&event) {
                    Ok(Some(update)) => on_update(update),
                    Ok(None) => {}
                    Err(message) => return Err(ApiError::Overloaded(redact(&message))),
                }
            }
        }
        Ok(Completion {
            content: acc.content(),
            stop_reason: acc.stop_reason.clone(),
            usage: acc.usage,
        })
    }

    /// Best-effort month-to-date spend from the Admin usage API. Only works with an
    /// admin key; returns an error for ordinary keys (the UI then falls back to a manual balance).
    pub async fn admin_month_spend_usd(&self) -> Result<f64, String> {
        let now = chrono::Utc::now();
        let start = now.format("%Y-%m-01T00:00:00Z").to_string();
        let response = self
            .http
            .get(format!(
                "{}/v1/organizations/cost_report?starting_at={start}",
                self.base
            ))
            .header("x-api-key", &self.key)
            .header("anthropic-version", API_VERSION)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !response.status().is_success() {
            return Err(format!(
                "This key cannot read usage data (HTTP {}). Enter your balance manually in Settings.",
                response.status().as_u16()
            ));
        }
        let value: Value = response.json().await.map_err(|e| e.to_string())?;
        let mut total = 0.0;
        if let Some(buckets) = value.get("data").and_then(Value::as_array) {
            for bucket in buckets {
                for result in bucket
                    .get("results")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let amount = result.get("amount").and_then(|a| {
                        a.as_f64()
                            .or_else(|| a.as_str().and_then(|s| s.parse::<f64>().ok()))
                    });
                    total += amount.unwrap_or(0.0);
                }
            }
        }
        Ok(total)
    }
}

/// Reads an error response and maps it to an [`ApiError`].
async fn map_error(response: reqwest::Response) -> ApiError {
    let status = response.status().as_u16();
    let retry_after = response
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    let text = response.text().await.unwrap_or_default();
    let message = serde_json::from_str::<Value>(&text)
        .ok()
        .and_then(|v| {
            v.pointer("/error/message")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| text.chars().take(200).collect());
    let message = redact(&message);
    match status {
        401 => ApiError::InvalidKey,
        403 => ApiError::PermissionDenied(message),
        429 => ApiError::RateLimited { retry_after },
        500 | 502 | 503 | 504 | 529 => ApiError::Overloaded(message),
        400 if message.to_lowercase().contains("credit balance") => ApiError::InsufficientCredits,
        _ => ApiError::Http { status, message },
    }
}
