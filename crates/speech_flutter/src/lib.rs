//! On-device text to speech for the app: the `speech` crate's engine, reached from Dart through
//! flutter_rust_bridge ([`api`]).
//!
//! The app opens a [`api::synthesizer::Synthesizer`] from the model's downloaded files, loads
//! or clones [`api::synthesizer::SynthesizerVoice`]s with it, and speaks texts in them as
//! streams of 24 kHz samples, which it plays as they come.

pub mod api;
mod frb_generated;
