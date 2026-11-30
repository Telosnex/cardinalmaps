//! What the phone measures of its driving for traffic priors (Part 1 of
//! `valinor/docs/traffic-priors-from-traces.md`), behind [`crate::api::trace_report`].
//!
//! - [`measure`]: the state machine that turns each fix's match into drives along whole edges
//!   and approaches to controls, with the trims, standstills, gaps, and queues.
//! - [`coverage`]: how much road and how many controls each cell holds, from the phone's
//!   tiles, cached on disk per routing release; it picks the cell each row is reported under.
//! - [`graph`]: what both read of the routing graph.
//! - [`answer`]: what the measurement reads of a `trace_attributes` answer.
//! - [`clock`]: the local hour of the week.
//!
//! The rows themselves, their censoring, and the upload are `valinor-trace-report`'s, shared
//! with the server.

pub(crate) mod answer;
pub(crate) mod clock;
pub(crate) mod coverage;
pub(crate) mod graph;
pub(crate) mod measure;
