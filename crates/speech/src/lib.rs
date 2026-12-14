//! Text to speech on the device: Kyutai's Pocket TTS, including English in standard (18M)
//! and enhanced (100M) sizes. Kyutai's Rust runtime (xn-ptts) runs on the CPU with
//! the flow LM's transformer in int8.
//!
//! [`Engine::load`] reads the model file and the tokenizer. [`Engine::synthesize`] speaks a
//! text in a [`Voice`], at a speed and pitch of the user's ([`MIN_SPEED`] to [`MAX_SPEED`],
//! [`MIN_PITCH`] to [`MAX_PITCH`]), handing 24 kHz mono samples to a callback as each frame
//! is decoded, and stops when the callback says so. [`Engine::load_voice`] reads a voice, and once the
//! speaker encoder is attached ([`Engine::attach_encoder`]), [`Engine::clone_voice`] makes one
//! from a recording, which [`Voice::save`] keeps. Everything is synchronous: the caller picks
//! the thread.
//!
//! The files are those [`pack`] writes from Kyutai's (`examples/pack.rs`): a model file with
//! the weights the runtime would quantize at load already in int8, so the phone never holds
//! the float32 file; an encoder file with what only cloning needs; and a `tokenizer.json`.
//! Kyutai's `model.safetensors` loads too, with the same output and a higher peak of memory.
//!
//! Nothing here does network I/O, and nothing decodes audio files: the app downloads the files
//! and records the voice itself.
//!
//! Adapted in part from Kyutai's pocket-tts (MIT); see `NOTICE.md`.

mod audio;
mod config;
mod delivery;
mod engine;
mod model_file;
pub mod pack;
mod spm;
#[cfg(test)]
mod tests;
mod text;
mod tokenizer;
mod voice;

pub use config::{Model, SAMPLE_RATE};
pub use delivery::{DEFAULT_PITCH, DEFAULT_SPEED, MAX_PITCH, MAX_SPEED, MIN_PITCH, MIN_SPEED};
pub use engine::Engine;
pub use voice::Voice;

use std::path::PathBuf;

/// What went wrong.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cannot read or write {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("{path} is not a model file this crate can run: {reason}")]
    InvalidModel { path: PathBuf, reason: String },
    #[error("{path} is not the model's tokenizer: {reason}")]
    InvalidTokenizer { path: PathBuf, reason: String },
    #[error("{path} is not a voice of this model: {reason}")]
    InvalidVoice { path: PathBuf, reason: String },
    #[error("the recording cannot be used: {0}")]
    InvalidAudio(String),
    #[error("there is no text to speak")]
    EmptyText,
    #[error("no speaker encoder is attached, so voices cannot be cloned")]
    CloningUnsupported,
    /// A failure inside the runtime or the tokenizer while speaking or cloning, which a caller
    /// can only report.
    #[error("{0}")]
    Runtime(String),
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub(crate) fn io(path: &std::path::Path, source: std::io::Error) -> Self {
        Self::Io {
            path: path.to_path_buf(),
            source,
        }
    }
}

impl From<xn::Error> for Error {
    fn from(e: xn::Error) -> Self {
        Self::Runtime(e.to_string())
    }
}
