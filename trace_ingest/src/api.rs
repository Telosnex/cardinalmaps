//! The HTTP API: `POST /v1/trace-report` and `GET /health`.
//!
//! # What is recorded about a request
//!
//! Nothing. There is no access log, no tracing span, and no metric. Handlers never read the
//! client's address (the server doesn't keep it, see [`crate::serve`]), any header but the
//! body's length, or the time; the one reading of the clock is the week, from [`WeekClock`].
//! A bad upload is answered and forgotten. Nothing is logged while answering a request, not
//! even a spool failure: that is logged by the health check, which the flusher's ticks and
//! health probes run ([`Spool::check_health`]), so no log line's time is a request's.
//!
//! There is deliberately no request counter either: a count scraped every few seconds would
//! keep, in the metrics database, roughly when each upload arrived.

use core::time::Duration;
use std::sync::Arc;

use axum::Router;
use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::{DefaultBodyLimit, FromRequest, Request, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use tokio::task::spawn_blocking;
use tower::limit::ConcurrencyLimitLayer;
use tower_http::timeout::{RequestBodyDeadlineLayer, TimeoutError};
use valinor_trace_report::upload::MAX_UPLOAD_BYTES;
use valinor_trace_report::{UploadError, ValidUpload};

use crate::clock::WeekClock;
use crate::spool::Spool;

/// The longest reason a 400 gives, in bytes.
const MAX_REASON: usize = 300;

/// Limits on requests.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Uploads read and spooled at once; the rest wait.
    pub concurrency: usize,
    /// How long reading an upload's body may take, from when the request is let in.
    /// (Spooling isn't timed out: an upload stored after its answer timed out would be stored
    /// again when the phone retried.)
    pub body_timeout: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            concurrency: 8,
            body_timeout: Duration::from_secs(60),
        }
    }
}

struct Inner<C> {
    spool: Arc<Spool>,
    clock: Arc<C>,
}

/// What the handlers share.
pub struct AppState<C>(Arc<Inner<C>>);

impl<C> Clone for AppState<C> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<C: WeekClock> AppState<C> {
    pub fn new(spool: Arc<Spool>, clock: Arc<C>) -> Self {
        Self(Arc::new(Inner { spool, clock }))
    }
}

/// The service's routes.
pub fn router<C: WeekClock>(state: AppState<C>, limits: Limits) -> Router {
    // The limits are the upload route's alone, so health checks never wait behind uploads.
    let uploads = Router::new()
        .route("/v1/trace-report", post(upload::<C>))
        .layer(RequestBodyDeadlineLayer::new(limits.body_timeout))
        .layer(ConcurrencyLimitLayer::new(limits.concurrency.max(1)))
        .layer(DefaultBodyLimit::max(MAX_UPLOAD_BYTES));
    Router::new()
        .route("/health", get(health::<C>))
        .merge(uploads)
        .with_state(state)
}

fn text(status: StatusCode, body: impl Into<String>) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        body.into(),
    )
        .into_response()
}

/// A reason short enough to answer with.
fn reason(e: &UploadError) -> String {
    let mut reason = e.to_string();
    if reason.len() > MAX_REASON {
        let mut end = MAX_REASON;
        while !reason.is_char_boundary(end) {
            end -= 1;
        }
        reason.truncate(end);
        reason.push('…');
    }
    reason
}

/// Whether reading a body failed because it took too long.
fn timed_out(rejection: &BytesRejection) -> bool {
    let mut source: Option<&(dyn core::error::Error + 'static)> = Some(rejection);
    while let Some(e) = source {
        if e.is::<TimeoutError>() {
            return true;
        }
        source = e.source();
    }
    false
}

/// What became of an upload.
enum Outcome {
    Stored,
    Rejected(UploadError),
    Unavailable,
}

/// Whether a request says its body is longer than an upload may be.
fn declares_too_large(request: &Request) -> bool {
    request
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|length| length.to_str().ok())
        .and_then(|length| length.parse::<u64>().ok())
        .is_some_and(|length| length > MAX_UPLOAD_BYTES as u64)
}

async fn upload<C: WeekClock>(State(state): State<AppState<C>>, request: Request) -> Response {
    // Refused before waiting for a body it won't read.
    if declares_too_large(&request) {
        return text(StatusCode::PAYLOAD_TOO_LARGE, "the upload is too large");
    }
    let body = match Bytes::from_request(request, &()).await {
        Ok(body) => body,
        Err(rejection) if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE => {
            return text(StatusCode::PAYLOAD_TOO_LARGE, "the upload is too large");
        }
        Err(rejection) if timed_out(&rejection) => {
            return text(
                StatusCode::REQUEST_TIMEOUT,
                "the upload took too long to send",
            );
        }
        Err(_) => return text(StatusCode::BAD_REQUEST, "the upload's body can't be read"),
    };
    let inner = state.0.clone();
    let outcome = spawn_blocking(move || {
        let upload = match ValidUpload::from_json(&body) {
            Ok(upload) => upload,
            Err(e) => return Outcome::Rejected(e),
        };
        let Ok(week) = inner.clock.week() else {
            return Outcome::Unavailable;
        };
        match inner.spool.accept(week, &upload) {
            Ok(()) => Outcome::Stored,
            Err(_) => Outcome::Unavailable,
        }
    })
    .await
    .unwrap_or(Outcome::Unavailable);
    match outcome {
        Outcome::Stored => StatusCode::NO_CONTENT.into_response(),
        Outcome::Rejected(e @ UploadError::TooLarge(_)) => {
            text(StatusCode::PAYLOAD_TOO_LARGE, reason(&e))
        }
        Outcome::Rejected(e) => text(StatusCode::BAD_REQUEST, reason(&e)),
        // Not logged here: a log line's time would be this request's. The flusher's ticks and
        // health probes log a failing spool (`Spool::check_health`).
        Outcome::Unavailable => (
            StatusCode::SERVICE_UNAVAILABLE,
            [
                (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
                (header::RETRY_AFTER, "300"),
            ],
            "the upload can't be stored now",
        )
            .into_response(),
    }
}

async fn health<C: WeekClock>(State(state): State<AppState<C>>) -> Response {
    let spool = state.0.spool.clone();
    match spawn_blocking(move || spool.check_health()).await {
        Ok(true) => text(StatusCode::OK, "ok"),
        _ => text(StatusCode::SERVICE_UNAVAILABLE, "the spool is unavailable"),
    }
}

#[cfg(test)]
#[path = "api_tests.rs"]
mod tests;
