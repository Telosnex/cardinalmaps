//! Tests of the handlers: good, bad, too large, slow, and unspoolable uploads, the concurrency
//! limit, and the health check.

use std::fs;
use std::path::Path;

use axum::body::Body;
use axum::http::Request;
use http_body_util::BodyExt;
use tempfile::TempDir;
use tokio::sync::mpsc;
use tower::ServiceExt;

use super::*;
use crate::clock::ManualClock;
use crate::testing::upload_json;

struct Rig {
    dir: TempDir,
    spool: Arc<Spool>,
    app: Router,
}

impl Rig {
    fn new(limits: Limits) -> Self {
        let dir = TempDir::new().expect("tmp");
        let spool = Arc::new(Spool::open(dir.path()).expect("opens").spool);
        let clock = Arc::new(ManualClock::new("2026-W48".parse().expect("week")));
        let app = router(AppState::new(spool.clone(), clock), limits);
        Self { dir, spool, app }
    }

    fn pooled(&self) -> usize {
        self.spool.pools().iter().map(|p| p.entries.len()).sum()
    }

    fn v1(&self) -> std::path::PathBuf {
        self.dir.path().join("v1")
    }
}

fn post(body: impl Into<Body>) -> Request<Body> {
    Request::post("/v1/trace-report")
        .header("content-type", "application/json")
        .body(body.into())
        .expect("request")
}

/// The status, headers, and body of a response.
async fn send(app: &Router, request: Request<Body>) -> (StatusCode, axum::http::HeaderMap, String) {
    let response = app.clone().oneshot(request).await.expect("answers");
    let (parts, body) = response.into_parts();
    let bytes = body.collect().await.expect("body").to_bytes();
    (
        parts.status,
        parts.headers,
        String::from_utf8(bytes.to_vec()).expect("utf-8"),
    )
}

/// Replaces a directory of the spool with a file, so nothing can be written in it.
fn break_dir(path: &Path) {
    fs::remove_dir_all(path).expect("removes");
    fs::write(path, b"").expect("a file instead");
}

fn mend_dir(path: &Path) {
    fs::remove_file(path).expect("removes");
    fs::create_dir(path).expect("mkdir");
}

#[tokio::test]
async fn a_good_upload_is_spooled_and_answered_with_nothing() {
    let rig = Rig::new(Limits::default());
    let (status, headers, body) = send(&rig.app, post(upload_json(41, true, true))).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(body, "");
    // Nothing but the body's length (which hyper leaves out of a 204).
    assert!(
        headers.keys().all(|k| *k == header::CONTENT_LENGTH),
        "{headers:?}"
    );
    assert_eq!(rig.pooled(), 2);
    // Speed rows alone are an upload too.
    let (status, _, _) = send(&rig.app, post(upload_json(42, true, false))).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(rig.pooled(), 3);
}

#[tokio::test]
async fn a_bad_upload_is_refused_with_a_reason() {
    let rig = Rig::new(Limits::default());
    let cases = [
        ("not json".to_owned(), "parse the upload"),
        (
            upload_json(41, true, true).replace("\"schema_version\": 1", "\"schema_version\": 2"),
            "schema version 2 isn't supported",
        ),
        (upload_json(41, false, false), "it has no rows"),
        (
            upload_json(41, true, true).replace("\"hour_of_week\": 41", "\"hour_of_week\": 168"),
            "row 0",
        ),
        (
            upload_json(41, true, true).replace(
                "\"routing_release\"",
                "\"device_id\": \"abc\", \"routing_release\"",
            ),
            "unknown field",
        ),
        (
            upload_json(41, true, true).replace("\"seconds\": 162", "\"seconds\": 1"),
            "check the upload's speed row 0",
        ),
    ];
    for (json, reason) in cases {
        let (status, headers, body) = send(&rig.app, post(json.clone())).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
        assert!(body.contains(reason), "{body} for {json}");
        assert!(body.len() <= MAX_REASON + '…'.len_utf8(), "{body}");
        assert_eq!(
            headers
                .get(header::CONTENT_TYPE)
                .map(axum::http::HeaderValue::as_bytes),
            Some(&b"text/plain; charset=utf-8"[..])
        );
    }
    assert_eq!(rig.pooled(), 0);
    // A long reason is cut short.
    let long = format!(
        "{{\"schema_version\": 1, \"{}\": 1}}",
        "x".repeat(2 * MAX_REASON)
    );
    let (status, _, body) = send(&rig.app, post(long)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        body.ends_with('…') && body.len() <= MAX_REASON + 3,
        "{body}"
    );
}

#[tokio::test]
async fn a_large_upload_is_refused_as_too_large() {
    let rig = Rig::new(Limits::default());
    let (status, _, body) = send(&rig.app, post(vec![b' '; MAX_UPLOAD_BYTES + 1])).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(body, "the upload is too large");
    // A declared length is refused without waiting for the body.
    let declared = Request::post("/v1/trace-report")
        .header(header::CONTENT_LENGTH, MAX_UPLOAD_BYTES + 1)
        .body(Body::empty())
        .expect("request");
    let (status, _, _) = send(&rig.app, declared).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    // A body of unknown length, too.
    let chunks = (0..9).map(|_| Ok::<_, std::io::Error>(Bytes::from(vec![b' '; 1 << 20])));
    let stream = Body::from_stream(futures_util::stream::iter(chunks));
    let (status, _, _) = send(&rig.app, post(stream)).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    // Exactly the limit is read (and refused as JSON).
    let (status, _, _) = send(&rig.app, post(vec![b' '; MAX_UPLOAD_BYTES])).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(rig.pooled(), 0);
}

#[tokio::test]
async fn a_spool_failure_is_a_503_until_it_works() {
    let rig = Rig::new(Limits::default());
    let tmp = rig.v1().join("tmp");
    break_dir(&tmp);
    for _ in 0..2 {
        let (status, headers, body) = send(&rig.app, post(upload_json(41, true, true))).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body, "the upload can't be stored now");
        assert_eq!(
            headers
                .get(header::RETRY_AFTER)
                .map(axum::http::HeaderValue::as_bytes),
            Some(&b"300"[..])
        );
    }
    assert_eq!(rig.pooled(), 0);
    // A bad upload is still refused as bad: it never reaches the spool.
    let (status, _, _) = send(&rig.app, post("{}")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    mend_dir(&tmp);
    let (status, _, _) = send(&rig.app, post(upload_json(41, true, true))).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(rig.pooled(), 2);
}

#[tokio::test]
async fn other_methods_and_paths() {
    let rig = Rig::new(Limits::default());
    let get = Request::get("/v1/trace-report")
        .body(Body::empty())
        .expect("request");
    assert_eq!(send(&rig.app, get).await.0, StatusCode::METHOD_NOT_ALLOWED);
    let elsewhere = Request::post("/v1/trace-reports")
        .body(Body::from(upload_json(41, true, true)))
        .expect("request");
    assert_eq!(send(&rig.app, elsewhere).await.0, StatusCode::NOT_FOUND);
    assert_eq!(rig.pooled(), 0);
}

#[tokio::test]
async fn health_says_whether_the_spool_is_there() {
    let rig = Rig::new(Limits::default());
    let health = || {
        Request::get("/health")
            .body(Body::empty())
            .expect("request")
    };
    let (status, _, body) = send(&rig.app, health()).await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "ok"));
    break_dir(&rig.v1().join("tmp"));
    let (status, _, _) = send(&rig.app, health()).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
}

/// A request whose body is sent by the test, a chunk at a time.
fn streamed() -> (mpsc::Sender<Result<Bytes, std::io::Error>>, Request<Body>) {
    let (send, receive) = mpsc::channel(4);
    let stream = futures_util::stream::unfold(receive, |mut receive| async move {
        receive.recv().await.map(|chunk| (chunk, receive))
    });
    (send, post(Body::from_stream(stream)))
}

#[tokio::test]
async fn a_slow_body_times_out() {
    let rig = Rig::new(Limits {
        body_timeout: Duration::from_millis(50),
        ..Limits::default()
    });
    let (sender, request) = streamed();
    sender
        .send(Ok(Bytes::from_static(b"{\"schema_version\"")))
        .await
        .expect("sends");
    let (status, _, body) = send(&rig.app, request).await;
    assert_eq!(status, StatusCode::REQUEST_TIMEOUT);
    assert_eq!(body, "the upload took too long to send");
    drop(sender);
}

#[tokio::test]
async fn uploads_beyond_the_concurrency_wait() {
    let rig = Rig::new(Limits {
        concurrency: 1,
        ..Limits::default()
    });
    // The first upload holds the only permit while its body is being sent.
    let (sender, first) = streamed();
    let app = rig.app.clone();
    let first = tokio::spawn(async move { send(&app, first).await.0 });
    tokio::time::sleep(Duration::from_millis(50)).await;
    let app = rig.app.clone();
    let mut second =
        tokio::spawn(async move { send(&app, post(upload_json(42, true, true))).await.0 });
    assert!(
        tokio::time::timeout(Duration::from_millis(100), &mut second)
            .await
            .is_err(),
        "the second upload waits"
    );
    // Health checks don't wait behind uploads.
    let health = Request::get("/health")
        .body(Body::empty())
        .expect("request");
    assert_eq!(send(&rig.app, health).await.0, StatusCode::OK);
    let json = upload_json(41, true, true);
    sender.send(Ok(Bytes::from(json))).await.expect("sends");
    drop(sender);
    assert_eq!(first.await.expect("first"), StatusCode::NO_CONTENT);
    assert_eq!(second.await.expect("second"), StatusCode::NO_CONTENT);
    assert_eq!(rig.pooled(), 4);
}
