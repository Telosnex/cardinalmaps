//! What the service keeps of a request, over real TCP: no `Date` in responses, and no log line,
//! at any level, for good, bad, too large, or malformed requests. A spool failure is logged
//! once, without anything from the request, and once more when it works again.
//!
//! In its own test binary, because it installs the process's global log subscriber.

use std::io::Write;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, PoisonError};

use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use trace_ingest::api::{AppState, Limits, router};
use trace_ingest::clock::ManualClock;
use trace_ingest::serve::{ServerLimits, serve};
use trace_ingest::spool::Spool;
use tracing_subscriber::fmt::MakeWriter;

/// Every log line written, at every level.
#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Captured {
    fn text(&self) -> String {
        let bytes = self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        String::from_utf8(bytes).expect("utf-8")
    }

    fn lines(&self) -> Vec<String> {
        self.text().lines().map(str::to_owned).collect()
    }
}

impl Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for Captured {
    type Writer = Self;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

fn upload_json(hour: u8) -> String {
    format!(
        r#"{{"schema_version": 1, "routing_release": "2026-11-11",
            "speed_rows": [{{"tile": 792230, "district": 6, "class": "primary",
              "default_kph": 56, "hour_of_week": {hour}, "pace_bin": 2,
              "metres": 1840, "seconds": 162}}],
            "control_rows": [{{"tile": 792230, "district": 6, "control": "signal",
              "movement": "left", "hour_of_week": {hour}, "count": 2, "queued_seconds": 71}}]}}"#
    )
}

/// Sends raw bytes on a new connection and reads until the server closes it.
async fn exchange(address: SocketAddr, request: &[u8]) -> String {
    let mut stream = TcpStream::connect(address).await.expect("connects");
    stream.write_all(request).await.expect("writes");
    let mut response = Vec::new();
    let _ = stream.read_to_end(&mut response).await;
    String::from_utf8_lossy(&response).into_owned()
}

fn post(body: &str, length: usize) -> Vec<u8> {
    format!(
        "POST /v1/trace-report HTTP/1.1\r\nHost: ingest.example\r\n\
         User-Agent: Cardinal/1.0 (test)\r\nX-Forwarded-For: 198.51.100.7\r\n\
         Content-Type: application/json\r\nContent-Length: {length}\r\n\
         Connection: close\r\n\r\n{body}"
    )
    .into_bytes()
}

/// The status line's code and the header names of a response.
fn status_and_headers(response: &str) -> (u16, Vec<String>) {
    let head = response.split("\r\n\r\n").next().expect("a head");
    let mut lines = head.lines();
    let status = lines
        .next()
        .and_then(|line| line.split(' ').nth(1))
        .and_then(|code| code.parse().ok())
        .expect("a status line");
    let names = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, _)| name.to_ascii_lowercase())
        .collect();
    (status, names)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_leaves_nothing_but_its_rows() {
    let logs = Captured::default();
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(logs.clone())
        .init();

    let dir = TempDir::new().expect("tmp");
    let spool = Arc::new(Spool::open(dir.path()).expect("opens").spool);
    let clock = Arc::new(ManualClock::new("2026-W48".parse().expect("week")));
    let app = router(AppState::new(spool.clone(), clock), Limits::default());
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
    let address = listener.local_addr().expect("address");
    tokio::spawn(serve(
        listener,
        app,
        ServerLimits {
            header_timeout: std::time::Duration::from_secs(1),
            ..ServerLimits::default()
        },
        core::future::pending(),
    ));

    let good = upload_json(41);
    let too_large = 8 * 1024 * 1024 + 1;
    let cases: Vec<(Vec<u8>, u16)> = vec![
        (post(&good, good.len()), 204),
        (post("{\"schema_version\": 1}", 21), 400),
        (post("not json", 8), 400),
        (post("", too_large), 413),
        (
            b"GET /v1/trace-report HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n".to_vec(),
            405,
        ),
        (
            b"GET /health HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n".to_vec(),
            200,
        ),
        (
            b"GET /metrics HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n".to_vec(),
            404,
        ),
        (b"NOT HTTP AT ALL\r\n\r\n".to_vec(), 400),
    ];
    for (request, expected) in cases {
        let response = exchange(address, &request).await;
        let (status, headers) = status_and_headers(&response);
        assert_eq!(status, expected, "{response}");
        // No response carries the time of its request.
        assert!(!headers.iter().any(|h| h == "date"), "{response}");
        if status == 204 {
            assert!(headers.iter().all(|h| h == "connection"), "{response}");
        }
    }
    // A connection that sends half a request and goes away.
    exchange(address, b"POST /v1/trace-report HTTP/1.1\r\nContent-Le").await;
    assert_eq!(spool.pools().len(), 2);
    // Not one log line, at any level.
    assert_eq!(logs.text(), "");

    // The spool fails: requests are answered 503 and log nothing; the next health probe
    // logs it, once, with nothing from any request.
    let tmp = dir.path().join("v1/tmp");
    std::fs::remove_dir(&tmp).expect("removes tmp/");
    std::fs::write(&tmp, b"").expect("a file instead");
    for hour in [42, 43] {
        let json = upload_json(hour);
        let response = exchange(address, &post(&json, json.len())).await;
        assert_eq!(status_and_headers(&response).0, 503, "{response}");
    }
    assert_eq!(logs.text(), "");
    let health = b"GET /health HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n";
    for _ in 0..2 {
        let response = exchange(address, health).await;
        assert_eq!(status_and_headers(&response).0, 503, "{response}");
    }
    let lines = logs.lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains("the spool can't be written"), "{lines:?}");
    for leak in [
        "792230",
        "2026-11-11",
        "primary",
        "198.51.100.7",
        "127.0.0.1",
        "Cardinal/1.0",
        "W48",
    ] {
        assert!(!lines[0].contains(leak), "{leak} in {lines:?}");
    }
    // It works again: uploads are stored without a word, and the next probe logs it.
    std::fs::remove_file(&tmp).expect("removes the file");
    std::fs::create_dir(&tmp).expect("makes tmp/");
    for hour in [44, 45] {
        let json = upload_json(hour);
        let response = exchange(address, &post(&json, json.len())).await;
        assert_eq!(status_and_headers(&response).0, 204, "{response}");
    }
    assert_eq!(logs.lines().len(), 1);
    let response = exchange(address, health).await;
    assert_eq!(status_and_headers(&response).0, 200, "{response}");
    let lines = logs.lines();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(
        lines[1].contains("the spool can be written again"),
        "{lines:?}"
    );
}
