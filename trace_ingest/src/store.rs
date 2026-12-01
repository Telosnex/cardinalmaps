//! Object storage for part files: an S3-compatible bucket (Tigris, in Cardinal's deployment),
//! behind a trait so that the flusher can be tested against a store in memory.
//!
//! The service only ever writes whole objects, at keys that [`ObjectKey`] lays out
//! (`trace-priors/rows/v{schema}/{table}/week={week}/part-{name}.parquet`). It never lists,
//! reads, or deletes: the nightly job reads, and retention is the job's (or a bucket rule's).
//! Writing a key twice writes the same rows twice to the same object, which is how a part
//! whose spool was not yet trimmed is retried after a crash (see [`crate::spool`]).

use core::future::Future;
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Duration;

use reqwest::header::CONTENT_TYPE;
use rusty_s3::{Bucket, BucketError, Credentials, S3Action, UrlStyle};
use thiserror::Error;
use url::Url;
use valinor_trace_report::storage::ObjectKey;

/// How long a signed request stays valid: long enough for a slow upload of a large part.
const SIGNED_FOR: Duration = Duration::from_mins(15);
/// The media type of Parquet files.
const PARQUET: &str = "application/vnd.apache.parquet";
/// How much of an error response's body to keep in the error, in bytes.
const ERROR_BODY: usize = 512;

/// A failure to write an object.
#[derive(Debug, Error)]
pub enum StoreError {
    /// The request didn't complete (connection, TLS, timeout). Without its URL: a presigned
    /// URL carries the request's signature, which must not reach a log.
    #[error("send the part to object storage: {0}")]
    Request(#[source] reqwest::Error),
    /// The store refused the object.
    #[error("store the part: object storage answered {status}: {body}")]
    Status {
        status: reqwest::StatusCode,
        body: String,
    },
}

/// Where part files are written.
pub trait ObjectStore: Send + Sync + 'static {
    /// Writes `body` as the object at `key`, replacing any object there.
    ///
    /// # Errors
    ///
    /// If the object may not have been written; the caller keeps the rows and tries again.
    fn put(
        &self,
        key: &ObjectKey,
        body: Vec<u8>,
    ) -> impl Future<Output = Result<(), StoreError>> + Send;
}

/// How a bucket is named in its URLs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum BucketUrlStyle {
    /// `https://endpoint/bucket/key`.
    Path,
    /// `https://bucket.endpoint/key`.
    VirtualHost,
}

/// A failure to set up the S3 client.
#[derive(Debug, Error)]
pub enum S3ConfigError {
    /// The endpoint or bucket can't make a bucket URL.
    #[error("set up the bucket: {0}")]
    Bucket(#[from] BucketError),
    /// The HTTP client can't be built.
    #[error("set up the HTTP client: {0}")]
    Client(#[from] reqwest::Error),
}

/// An S3-compatible bucket, written with presigned `PUT` requests.
pub struct S3Store {
    bucket: Bucket,
    credentials: Credentials,
    client: reqwest::Client,
}

impl core::fmt::Debug for S3Store {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        // Never the credentials.
        write!(f, "S3Store({})", self.bucket.name())
    }
}

impl S3Store {
    /// A store writing to `bucket` at `endpoint` (`https://...`, or `http://...` for a local
    /// test server).
    ///
    /// # Errors
    ///
    /// If the endpoint and bucket can't make a URL, or the HTTP client can't be built.
    pub fn new(
        endpoint: Url,
        style: BucketUrlStyle,
        bucket: String,
        region: String,
        credentials: Credentials,
    ) -> Result<Self, S3ConfigError> {
        let style = match style {
            BucketUrlStyle::Path => UrlStyle::Path,
            BucketUrlStyle::VirtualHost => UrlStyle::VirtualHost,
        };
        let bucket = Bucket::new(endpoint, style, bucket, region)?;
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(30))
            .timeout(Duration::from_mins(10))
            .build()?;
        Ok(Self {
            bucket,
            credentials,
            client,
        })
    }
}

impl ObjectStore for S3Store {
    async fn put(&self, key: &ObjectKey, body: Vec<u8>) -> Result<(), StoreError> {
        let key = key.to_string();
        let url = self
            .bucket
            .put_object(Some(&self.credentials), &key)
            .sign(SIGNED_FOR);
        let response = self
            .client
            .put(url)
            .header(CONTENT_TYPE, PARQUET)
            .body(body)
            .send()
            .await
            .map_err(|e| StoreError::Request(e.without_url()))?;
        let status = response.status();
        if status.is_success() {
            return Ok(());
        }
        // The body of an S3 error names its code; keep the start of it for the log, reading no
        // more than that of a body that may be any size.
        let mut response = response;
        let mut kept = Vec::with_capacity(ERROR_BODY);
        while kept.len() < ERROR_BODY {
            let Ok(Some(chunk)) = response.chunk().await else {
                break;
            };
            let take = chunk.len().min(ERROR_BODY - kept.len());
            kept.extend_from_slice(&chunk[..take]);
        }
        let mut body = String::from_utf8_lossy(&kept).into_owned();
        if body.len() > ERROR_BODY {
            let mut end = ERROR_BODY;
            while !body.is_char_boundary(end) {
                end -= 1;
            }
            body.truncate(end);
        }
        Err(StoreError::Status { status, body })
    }
}

/// A store in memory, for tests and trials: every object written, by key.
#[derive(Debug, Default)]
pub struct MemoryStore {
    objects: Mutex<BTreeMap<String, Vec<u8>>>,
    /// How many of the next writes fail.
    failures: Mutex<usize>,
}

impl MemoryStore {
    /// Makes the next `n` writes fail.
    pub fn fail_next(&self, n: usize) {
        *lock(&self.failures) = n;
    }

    /// Every object, by key.
    pub fn objects(&self) -> BTreeMap<String, Vec<u8>> {
        lock(&self.objects).clone()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl ObjectStore for MemoryStore {
    fn put(
        &self,
        key: &ObjectKey,
        body: Vec<u8>,
    ) -> impl Future<Output = Result<(), StoreError>> + Send {
        let mut failures = lock(&self.failures);
        let result = if *failures > 0 {
            *failures -= 1;
            Err(StoreError::Status {
                status: reqwest::StatusCode::SERVICE_UNAVAILABLE,
                body: "a failure the test asked for".to_owned(),
            })
        } else {
            lock(&self.objects).insert(key.to_string(), body);
            Ok(())
        };
        core::future::ready(result)
    }
}

impl<S: ObjectStore> ObjectStore for std::sync::Arc<S> {
    fn put(
        &self,
        key: &ObjectKey,
        body: Vec<u8>,
    ) -> impl Future<Output = Result<(), StoreError>> + Send {
        (**self).put(key, body)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::Router;
    use axum::body::Bytes;
    use axum::extract::{Path, RawQuery, State};
    use axum::http::{HeaderMap, Method, StatusCode};
    use axum::routing::any;
    use valinor_trace_report::Table;
    use valinor_trace_report::storage::PartName;

    use super::*;

    /// What the fake S3 server saw: method, path, query, content type, and body.
    type Seen = Arc<Mutex<Vec<(Method, String, String, String, Vec<u8>)>>>;

    /// An S3 server on a local port that records requests and answers with `status`.
    async fn fake_s3(status: StatusCode) -> (Url, Seen) {
        fake_s3_answering(status, "<Error><Code>SlowDown</Code></Error>".into()).await
    }

    /// An S3 server on a local port that records requests and answers with `status` and `body`.
    async fn fake_s3_answering(status: StatusCode, answer: String) -> (Url, Seen) {
        let seen: Seen = Arc::default();
        let app = Router::new()
            .route(
                "/{*path}",
                any(
                    move |State(seen): State<Seen>,
                          method: Method,
                          Path(path): Path<String>,
                          RawQuery(query): RawQuery,
                          headers: HeaderMap,
                          body: Bytes| {
                        let answer = answer.clone();
                        async move {
                            let content_type = headers
                                .get("content-type")
                                .and_then(|v| v.to_str().ok())
                                .unwrap_or_default()
                                .to_owned();
                            lock(&seen).push((
                                method,
                                path,
                                query.unwrap_or_default(),
                                content_type,
                                body.to_vec(),
                            ));
                            (status, answer)
                        }
                    },
                ),
            )
            .with_state(seen.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let address = listener.local_addr().expect("address");
        tokio::spawn(async move {
            let service = hyper_util::service::TowerToHyperService::new(app);
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                let service = service.clone();
                tokio::spawn(
                    hyper::server::conn::http1::Builder::new()
                        .serve_connection(hyper_util::rt::TokioIo::new(stream), service),
                );
            }
        });
        let url = format!("http://{address}").parse().expect("url");
        (url, seen)
    }

    fn key() -> ObjectKey {
        ObjectKey::new(
            Table::Speed,
            "2026-W48".parse().expect("week"),
            PartName::try_new("00112233445566778899aabbccddeeff".to_owned()).expect("part"),
        )
    }

    fn store(endpoint: Url) -> S3Store {
        S3Store::new(
            endpoint,
            BucketUrlStyle::Path,
            "example-bucket".to_owned(),
            "auto".to_owned(),
            Credentials::new("example-key", "example-secret"),
        )
        .expect("store")
    }

    #[tokio::test]
    async fn puts_parts_at_their_keys() {
        let (endpoint, seen) = fake_s3(StatusCode::OK).await;
        let s3 = store(endpoint);
        s3.put(&key(), b"PAR1...".to_vec()).await.expect("put");
        let seen = lock(&seen).clone();
        assert_eq!(seen.len(), 1);
        let (method, path, query, content_type, body) = &seen[0];
        assert_eq!(method, Method::PUT);
        assert_eq!(
            path,
            "example-bucket/trace-priors/rows/v1/speed/week=2026-W48/\
             part-00112233445566778899aabbccddeeff.parquet"
        );
        // Presigned: the signature is in the query, and the credentials' secret isn't.
        assert!(query.contains("X-Amz-Signature="), "{query}");
        assert!(query.contains("X-Amz-Credential=example-key"), "{query}");
        assert!(!query.contains("example-secret"), "{query}");
        assert_eq!(content_type, PARQUET);
        assert_eq!(body, b"PAR1...");
        assert_eq!(format!("{s3:?}"), "S3Store(example-bucket)");
    }

    #[tokio::test]
    async fn refusals_are_errors() {
        let (endpoint, _) = fake_s3(StatusCode::SERVICE_UNAVAILABLE).await;
        let err = store(endpoint)
            .put(&key(), b"PAR1".to_vec())
            .await
            .expect_err("refused");
        assert!(
            matches!(err, StoreError::Status { status, ref body }
                if status == StatusCode::SERVICE_UNAVAILABLE && body.contains("SlowDown")),
            "{err}"
        );
        // Nothing listens on port 9 of localhost.
        let err = store("http://127.0.0.1:9".parse().expect("url"))
            .put(&key(), b"PAR1".to_vec())
            .await
            .expect_err("no server");
        assert!(matches!(err, StoreError::Request(_)), "{err}");
        // Neither the URL nor its signature reaches the error, however it's printed.
        let mut printed = vec![err.to_string(), format!("{err:?}")];
        let mut source = std::error::Error::source(&err);
        while let Some(e) = source {
            printed.extend([e.to_string(), format!("{e:?}")]);
            source = e.source();
        }
        let printed = printed.join(" ");
        assert!(!printed.contains("X-Amz"), "{printed}");
        assert!(!printed.contains("example-bucket"), "{printed}");
    }

    #[tokio::test]
    async fn a_long_refusal_keeps_only_the_start_of_its_body() {
        // An error page of 8 MiB: only the start is read and kept.
        let answer = format!(
            "<Error><Code>SlowDown</Code></Error>{}",
            "x".repeat(8 << 20)
        );
        let (endpoint, _) = fake_s3_answering(StatusCode::SERVICE_UNAVAILABLE, answer).await;
        let err = store(endpoint)
            .put(&key(), b"PAR1".to_vec())
            .await
            .expect_err("refused");
        let StoreError::Status { body, .. } = err else {
            panic!("{err}");
        };
        assert!(body.starts_with("<Error><Code>SlowDown</Code>"), "{body}");
        assert_eq!(body.len(), ERROR_BODY);
    }

    #[tokio::test]
    async fn the_memory_store_fails_when_asked() {
        let memory = MemoryStore::default();
        memory.fail_next(1);
        assert!(memory.put(&key(), vec![1]).await.is_err());
        memory.put(&key(), vec![2]).await.expect("put");
        memory.put(&key(), vec![3]).await.expect("put again");
        let objects = memory.objects();
        assert_eq!(objects.len(), 1);
        assert_eq!(objects[&key().to_string()], vec![3]);
    }
}
