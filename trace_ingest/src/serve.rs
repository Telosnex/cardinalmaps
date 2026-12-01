//! Serving HTTP/1.1, keeping nothing about connections.
//!
//! This is a small accept loop over hyper rather than `axum::serve`, for three reasons:
//!
//! - **No `Date` header.** hyper adds one to every response by default; this server doesn't,
//!   so no response carries the time of its request. (A proxy in front may add its own,
//!   which reaches only the phone that sent the request.)
//! - **The client's address is dropped** as soon as a connection is accepted. Nothing can read
//!   it later, because nothing holds it.
//! - **Connections are bounded:** at most so many at once, and a client must send its headers
//!   within a timeout.
//!
//! Connection errors (resets, timeouts, malformed requests) aren't logged: each would be a
//! timestamped line about one client.
//!
//! HTTP/1.1 only: the service sits behind a proxy, which speaks HTTP/1.1 to it.

use core::future::Future;
use core::time::Duration;
use std::sync::Arc;

use axum::Router;
use hyper::server::conn::http1;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::server::graceful::GracefulShutdown;
use hyper_util::service::TowerToHyperService;
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tracing::{error, info, warn};

/// How long to wait after a failed `accept` (out of file descriptors, say) before the next.
const ACCEPT_BACKOFF: Duration = Duration::from_millis(100);

/// Limits on connections.
#[derive(Clone, Copy, Debug)]
pub struct ServerLimits {
    /// Connections open at once; more wait to be accepted.
    pub max_connections: usize,
    /// How long a client may take to send a request's headers.
    pub header_timeout: Duration,
    /// How long shutdown waits for open requests to finish.
    pub drain_timeout: Duration,
}

impl Default for ServerLimits {
    fn default() -> Self {
        Self {
            max_connections: 256,
            header_timeout: Duration::from_secs(10),
            drain_timeout: Duration::from_secs(20),
        }
    }
}

/// Serves `app` on `listener` until `stop` completes, then stops accepting and waits for open
/// requests to finish (up to the drain timeout).
pub async fn serve(
    listener: TcpListener,
    app: Router,
    limits: ServerLimits,
    stop: impl Future<Output = ()>,
) {
    let connections = Arc::new(Semaphore::new(limits.max_connections.max(1)));
    let graceful = GracefulShutdown::new();
    let service = TowerToHyperService::new(app);
    let mut stop = core::pin::pin!(stop);
    let mut accept_failing = false;
    loop {
        let permit = tokio::select! {
            () = &mut stop => break,
            permit = connections.clone().acquire_owned() => match permit {
                Ok(permit) => permit,
                // Never closed.
                Err(_) => break,
            },
        };
        let stream = tokio::select! {
            () = &mut stop => break,
            accepted = listener.accept() => match accepted {
                // The client's address is dropped here, unread.
                Ok((stream, _)) => {
                    if accept_failing {
                        info!("accepting connections works again");
                        accept_failing = false;
                    }
                    stream
                }
                Err(e) => {
                    if !accept_failing {
                        error!("accept a connection: {e}");
                        accept_failing = true;
                    }
                    tokio::time::sleep(ACCEPT_BACKOFF).await;
                    continue;
                }
            },
        };
        let connection = http1::Builder::new()
            .auto_date_header(false)
            .timer(TokioTimer::new())
            .header_read_timeout(limits.header_timeout)
            .serve_connection(TokioIo::new(stream), service.clone());
        let connection = graceful.watch(connection);
        tokio::spawn(async move {
            // Its errors are about one client; see the module documentation.
            let _ = connection.await;
            drop(permit);
        });
    }
    drop(listener);
    tokio::select! {
        () = graceful.shutdown() => {}
        () = tokio::time::sleep(limits.drain_timeout) => {
            warn!("requests still open after {} s; stopping anyway", limits.drain_timeout.as_secs());
        }
    }
}
