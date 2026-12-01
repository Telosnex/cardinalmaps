//! The ingest service for traffic priors from users' driving
//! (part 2 of `valinor/docs/traffic-priors-from-traces.md`).
//!
//! A phone uploads the totals of a navigation session (`POST /v1/trace-report`, the JSON of
//! `valinor_trace_report::Upload`). The service checks it, keeps its rows in a spool on local
//! disk filed under the week it arrived in, and writes them to object storage as Parquet part
//! files once enough uploads are pooled that a part can't single one out. The nightly job reads
//! the parts. See README.md for the privacy guarantees and how to run it.
//!
//! - [`api`]: the HTTP handlers, which record nothing about a request.
//! - [`serve`]: the HTTP/1.1 server, which keeps no client address and sends no `Date`.
//! - [`spool`]: the durable spool, its states, and its recovery after a crash.
//! - [`flush`]: when pools become parts, and writing them until they are stored.
//! - [`store`]: object storage (S3-compatible), behind a trait.
//! - [`clock`]: the week of arrival, the only reading of the clock that is stored.

pub mod api;
pub mod clock;
pub mod flush;
pub mod serve;
pub mod spool;
pub mod store;
#[cfg(test)]
pub(crate) mod testing;
