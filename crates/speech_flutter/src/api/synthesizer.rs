//! What Dart calls: open a [`Synthesizer`] from the model's files, load or clone
//! [`SynthesizerVoice`]s with it, and speak texts in them ([`Synthesizer::speak`]), as streams
//! of samples an [`Utterance`] can stop.
//!
//! Only quick reads and writes of flags are `#[frb(sync)]`. The rest reads files or runs the
//! model, for up to seconds, so flutter_rust_bridge runs it on its worker pool, off the UI
//! isolate's thread: this library's own pool, apart from the other bridges'.

use std::ops::ControlFlow;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use flutter_rust_bridge::frb;
use speech::{Engine, Model, Voice};

use crate::frb_generated::StreamSink;

/// What kind of failure it was: one for each of the `speech` crate's errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpeechErrorKind {
    /// A file can't be read or written.
    Io,
    /// The model file isn't one this library runs, or there's no model by the name given.
    InvalidModel,
    /// The tokenizer file isn't the model's `tokenizer.json`.
    InvalidTokenizer,
    /// The voice file isn't a voice of the model.
    InvalidVoice,
    /// The recording can't be cloned from: it's empty, its sample rate is outside 8–192 kHz, or it has samples
    /// that aren't numbers.
    InvalidAudio,
    /// The text has nothing to speak.
    EmptyText,
    /// No speaker encoder is attached, so voices can't be cloned.
    CloningUnsupported,
    /// A failure inside the runtime while speaking, cloning or loading, which can only be
    /// reported.
    Runtime,
}

/// Why a step failed.
#[derive(Debug)]
pub struct SpeechError {
    pub kind: SpeechErrorKind,
    /// A description for logs, naming the file when there is one.
    pub message: String,
}

impl From<speech::Error> for SpeechError {
    fn from(e: speech::Error) -> Self {
        use speech::Error as E;
        let kind = match &e {
            E::Io { .. } => SpeechErrorKind::Io,
            E::InvalidModel { .. } => SpeechErrorKind::InvalidModel,
            E::InvalidTokenizer { .. } => SpeechErrorKind::InvalidTokenizer,
            E::InvalidVoice { .. } => SpeechErrorKind::InvalidVoice,
            E::InvalidAudio(_) => SpeechErrorKind::InvalidAudio,
            E::EmptyText => SpeechErrorKind::EmptyText,
            E::CloningUnsupported => SpeechErrorKind::CloningUnsupported,
            E::Runtime(_) => SpeechErrorKind::Runtime,
        };
        SpeechError {
            kind,
            message: e.to_string(),
        }
    }
}

/// The speech model, loaded with its tokenizer, and the speaker encoder once it's attached.
/// Opaque to Dart.
///
/// It does one thing at a time. Speaking, cloning, loading a voice and attaching the encoder
/// each take the engine for as long as they run, and a call made meanwhile waits for it: a
/// second utterance waits for the first to be spoken or cancelled, and a cloning for the
/// utterance under way (and an utterance for a cloning, a few seconds on a phone). The engine
/// only needs to be taken for [`Synthesizer::attach_encoder`], which changes it; the others
/// take it too so that no two of them share the phone's two compute threads, or its memory
/// (cloning takes about 250 MB more).
#[frb(opaque)]
pub struct Synthesizer {
    engine: Mutex<Engine>,
    /// Whether voices can be cloned, beside the engine so that asking never waits for it.
    cloning: AtomicBool,
}

impl Synthesizer {
    /// Loads the model Kyutai calls `model` (such as `english_18m_2026-10`) from `weights`, the
    /// release's model file, and `tokenizer`, its `tokenizer.json`: a fraction of a second on
    /// a phone. Keep it: the model stays in memory.
    pub fn open(
        model: String,
        weights: String,
        tokenizer: String,
    ) -> Result<Synthesizer, SpeechError> {
        let Some(model) = Model::from_name(&model) else {
            return Err(SpeechError {
                kind: SpeechErrorKind::InvalidModel,
                message: format!("there is no model named {model:?}"),
            });
        };
        let engine = guard(|| Engine::load(model, Path::new(&weights), Path::new(&tokenizer)))?;
        Ok(Synthesizer {
            cloning: AtomicBool::new(engine.supports_cloning()),
            engine: Mutex::new(engine),
        })
    }

    /// The engine, once whatever has it is done (see [`Synthesizer`]).
    fn engine(&self) -> MutexGuard<'_, Engine> {
        // A panic while the engine was taken left it as it was: only `attach_encoder` changes
        // it, once the encoder has loaded.
        self.engine.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The samples per second of what [`Synthesizer::speak`] makes, and of nothing else: 24000.
    #[frb(sync)]
    pub fn sample_rate(&self) -> u32 {
        speech::SAMPLE_RATE
    }

    /// Reads a voice file: one of the release's, or one [`SynthesizerVoice::save`] wrote. Takes
    /// 0.2 to 0.5 s on a phone: load a voice once and keep it.
    pub fn load_voice(&self, path: String) -> Result<SynthesizerVoice, SpeechError> {
        let voice = guard(|| self.engine().load_voice(Path::new(&path)))?;
        Ok(SynthesizerVoice { voice })
    }

    /// Speaks `text` in `voice` into `sink` (a stream in Dart): mono samples at
    /// [`Synthesizer::sample_rate`], a chunk as each frame or few is decoded, the first about a
    /// frame after the utterance starts. The stream ends when the utterance has been spoken, or
    /// cancelled ([`Utterance::cancel`]), or has failed, and once synthesis has stopped: then
    /// [`Utterance::take_error`] says why it failed, if it did.
    ///
    /// `speed` is how many times faster than the model to speak, from [`min_speed`] to
    /// [`max_speed`], and `pitch` how many semitones higher (lower if negative), from
    /// [`min_pitch`] to [`max_pitch`]: others are clamped, and one that isn't a number is taken
    /// as the default. At speed 1 and pitch 0 the model's audio is as it decodes it; otherwise
    /// it is stretched and resampled as it comes, and the last of it comes as one more chunk
    /// once the text is spoken.
    ///
    /// It waits for the engine first (see [`Synthesizer`]), and doesn't start if `utterance`
    /// was cancelled meanwhile. Synthesis stops at the next frame once `utterance` is
    /// cancelled, or once Dart no longer listens. An `utterance` is for one call.
    pub fn speak(
        &self,
        voice: &SynthesizerVoice,
        text: String,
        speed: f32,
        pitch: f32,
        utterance: &Utterance,
        sink: StreamSink<Vec<f32>>,
    ) {
        let spoken = self.speak_with(voice, &text, speed, pitch, utterance, |pcm| {
            sink.add(pcm.to_vec()).is_ok()
        });
        if let Err(e) = spoken {
            utterance.failed(e);
        }
        // Dropping the sink ends the stream in Dart, which then asks for the error: kept first.
        drop(sink);
    }

    /// [`Synthesizer::speak`] with each chunk handed to `send`, which says whether it was
    /// taken: synthesis stops at the first it wasn't. Returns once synthesis has stopped.
    #[frb(ignore)]
    pub fn speak_with(
        &self,
        voice: &SynthesizerVoice,
        text: &str,
        speed: f32,
        pitch: f32,
        utterance: &Utterance,
        send: impl FnMut(&[f32]) -> bool,
    ) -> Result<(), SpeechError> {
        let engine = self.engine();
        if utterance.is_cancelled() {
            return Ok(());
        }
        let mut on_audio = sending(utterance, send);
        guard(|| engine.synthesize(&voice.voice, text, speed, pitch, &mut on_audio))
    }

    /// Lets voices be cloned with the speaker encoder at `path`, the release's encoder file,
    /// which must stay there: it's read again for each cloning. Checks the file by loading it.
    pub fn attach_encoder(&self, path: String) -> Result<(), SpeechError> {
        let mut engine = self.engine();
        guard(|| engine.attach_encoder(Path::new(&path)))?;
        self.cloning
            .store(engine.supports_cloning(), Ordering::Relaxed);
        Ok(())
    }

    /// Whether [`Synthesizer::clone_voice`] can clone: once the encoder is attached.
    #[frb(sync)]
    pub fn supports_cloning(&self) -> bool {
        self.cloning.load(Ordering::Relaxed)
    }

    /// A voice cloned from a recording: mono `samples` at `sample_rate` Hz, of which the first
    /// 8 s are used; about 6 s of clear speech is enough. Takes about 5 s and 250 MB on a phone
    /// for 6 s. Without the encoder, [`SpeechErrorKind::CloningUnsupported`].
    pub fn clone_voice(
        &self,
        samples: Vec<f32>,
        sample_rate: i64,
    ) -> Result<SynthesizerVoice, SpeechError> {
        // Keep Dart's signed integer intact until it has been checked. The resampler
        // sizes its FFT buffers from the input rate.
        if !(8_000..=192_000).contains(&sample_rate) {
            return Err(speech::Error::InvalidAudio(format!(
                "unsupported sample rate: {sample_rate} Hz"
            ))
            .into());
        }
        let voice = guard(|| self.engine().clone_voice(&samples, sample_rate as u32))?;
        Ok(SynthesizerVoice { voice })
    }
}

/// The slowest speed [`Synthesizer::speak`] speaks at, as a factor of the model's: 0.8.
#[frb(sync)]
pub fn min_speed() -> f64 {
    decimal(speech::MIN_SPEED)
}

/// The fastest speed [`Synthesizer::speak`] speaks at: 1.6.
#[frb(sync)]
pub fn max_speed() -> f64 {
    decimal(speech::MAX_SPEED)
}

/// The speed to speak at unless the user picks another: 1.1.
#[frb(sync)]
pub fn default_speed() -> f64 {
    decimal(speech::DEFAULT_SPEED)
}

/// The lowest pitch [`Synthesizer::speak`] speaks at, in semitones from the voice's own: -6.
#[frb(sync)]
pub fn min_pitch() -> f64 {
    decimal(speech::MIN_PITCH)
}

/// The highest pitch [`Synthesizer::speak`] speaks at: 6.
#[frb(sync)]
pub fn max_pitch() -> f64 {
    decimal(speech::MAX_PITCH)
}

/// The pitch to speak at unless the user picks another: the voice's own, 0.
#[frb(sync)]
pub fn default_pitch() -> f64 {
    decimal(speech::DEFAULT_PITCH)
}

/// `x` as Dart should see it: the decimal it was written as (the shortest that reads back as
/// it), not its binary value widened, which for 0.8 is 0.800000011920929.
fn decimal(x: f32) -> f64 {
    x.to_string().parse().unwrap_or(f64::from(x))
}

/// The callback [`Synthesizer::speak_with`] gives the engine: it hands each chunk to `send`
/// until `utterance` is cancelled or a chunk isn't taken, and then stops synthesis.
fn sending<'a>(
    utterance: &'a Utterance,
    mut send: impl FnMut(&[f32]) -> bool + 'a,
) -> impl FnMut(&[f32]) -> ControlFlow<()> + 'a {
    move |pcm| {
        if utterance.is_cancelled() || !send(pcm) {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    }
}

/// A voice of the model, loaded or cloned. Opaque to Dart.
///
/// A voice holds the model's state after it, a few megabytes: dispose of voices no longer
/// spoken in.
#[frb(opaque)]
pub struct SynthesizerVoice {
    voice: Voice,
}

impl SynthesizerVoice {
    /// Writes the voice to `path`, for [`Synthesizer::load_voice`]: a cloned one is a few
    /// kilobytes. It's written beside `path` and renamed into place once whole.
    pub fn save(&self, path: String) -> Result<(), SpeechError> {
        guard(|| self.voice.save(Path::new(&path)))
    }
}

/// One call of [`Synthesizer::speak`], as Dart follows it: cancelling it, and why it failed.
/// Opaque to Dart.
#[frb(opaque)]
pub struct Utterance {
    cancelled: AtomicBool,
    error: Mutex<Option<SpeechError>>,
}

impl Utterance {
    /// An utterance not yet spoken, for one call of [`Synthesizer::speak`].
    #[frb(sync)]
    pub fn new() -> Utterance {
        Utterance {
            cancelled: AtomicBool::new(false),
            error: Mutex::new(None),
        }
    }

    /// Stops the utterance: one waiting for the engine never starts, and one being spoken
    /// stops at its next frame. Its stream then ends.
    #[frb(sync)]
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    /// Whether [`Utterance::cancel`] was called.
    #[frb(sync)]
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    /// Why the utterance failed, once its stream has ended; `None` if it didn't. It's given
    /// once.
    #[frb(sync)]
    pub fn take_error(&self) -> Option<SpeechError> {
        self.error
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    fn failed(&self, error: SpeechError) {
        *self.error.lock().unwrap_or_else(PoisonError::into_inner) = Some(error);
    }
}

impl Default for Utterance {
    fn default() -> Self {
        Self::new()
    }
}

/// Runs `f`, turning a panic into a runtime error. The engine catches the runtime's panics on
/// files that lie about their shapes as it loads them, but not while speaking, and a panic
/// would reach Dart as no error at all from [`Synthesizer::speak`] (its stream just ends).
fn guard<T>(f: impl FnOnce() -> speech::Result<T>) -> Result<T, SpeechError> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(result) => result.map_err(SpeechError::from),
        Err(panic) => {
            let message = panic
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| panic.downcast_ref::<String>().cloned())
                .unwrap_or_default();
            Err(SpeechError {
                kind: SpeechErrorKind::Runtime,
                message: format!("the runtime failed: {message}"),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn each_error_keeps_its_kind_and_message() {
        let path = PathBuf::from("/data/speech/model.gguf");
        let cases = [
            (
                speech::Error::Io {
                    path: path.clone(),
                    source: std::io::Error::from(std::io::ErrorKind::NotFound),
                },
                SpeechErrorKind::Io,
            ),
            (
                speech::Error::InvalidModel {
                    path: path.clone(),
                    reason: "no weights".into(),
                },
                SpeechErrorKind::InvalidModel,
            ),
            (
                speech::Error::InvalidTokenizer {
                    path: path.clone(),
                    reason: "no vocabulary".into(),
                },
                SpeechErrorKind::InvalidTokenizer,
            ),
            (
                speech::Error::InvalidVoice {
                    path: path.clone(),
                    reason: "another model's".into(),
                },
                SpeechErrorKind::InvalidVoice,
            ),
            (
                speech::Error::InvalidAudio("it has no samples".into()),
                SpeechErrorKind::InvalidAudio,
            ),
            (speech::Error::EmptyText, SpeechErrorKind::EmptyText),
            (
                speech::Error::CloningUnsupported,
                SpeechErrorKind::CloningUnsupported,
            ),
            (
                speech::Error::Runtime("out of memory".into()),
                SpeechErrorKind::Runtime,
            ),
        ];
        for (error, kind) in cases {
            let message = error.to_string();
            let bridged = SpeechError::from(error);
            assert_eq!(bridged.kind, kind);
            assert_eq!(bridged.message, message);
        }
    }

    #[test]
    fn an_unknown_model_is_an_invalid_model() {
        let Err(error) = Synthesizer::open("klingon_1m".into(), "model".into(), "tok".into())
        else {
            panic!("opened a model that doesn't exist");
        };
        assert_eq!(error.kind, SpeechErrorKind::InvalidModel);
        assert!(error.message.contains("klingon_1m"), "{}", error.message);
    }

    #[test]
    fn missing_files_are_io_errors() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing").to_string_lossy().into_owned();
        let Err(error) = Synthesizer::open(
            Model::English18m.name().into(),
            missing.clone(),
            missing.clone(),
        ) else {
            panic!("opened files that aren't there");
        };
        assert_eq!(error.kind, SpeechErrorKind::Io);
        assert!(error.message.contains(&missing), "{}", error.message);
    }

    #[test]
    fn a_file_that_isnt_a_tokenizer_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let tokenizer = dir.path().join("tokenizer.json");
        std::fs::write(&tokenizer, b"not json").unwrap();
        let Err(error) = Synthesizer::open(
            Model::English18m.name().into(),
            dir.path().join("model.gguf").to_string_lossy().into_owned(),
            tokenizer.to_string_lossy().into_owned(),
        ) else {
            panic!("opened a tokenizer that isn't one");
        };
        assert_eq!(error.kind, SpeechErrorKind::InvalidTokenizer);
    }

    #[test]
    fn a_cancelled_utterance_stops_before_sending() {
        let utterance = Utterance::new();
        let mut sent = 0;
        {
            let mut on_audio = sending(&utterance, |_| {
                sent += 1;
                true
            });
            assert_eq!(on_audio(&[0.0; 4]), ControlFlow::Continue(()));
            assert_eq!(on_audio(&[0.0; 4]), ControlFlow::Continue(()));
            utterance.cancel();
            assert_eq!(on_audio(&[0.0; 4]), ControlFlow::Break(()));
        }
        assert_eq!(sent, 2);
        assert!(utterance.is_cancelled());
    }

    #[test]
    fn a_chunk_not_taken_stops_synthesis() {
        let utterance = Utterance::new();
        let mut on_audio = sending(&utterance, |pcm| pcm.len() < 3);
        assert_eq!(on_audio(&[0.0; 2]), ControlFlow::Continue(()));
        assert_eq!(on_audio(&[0.0; 3]), ControlFlow::Break(()));
        // Not cancelled: Dart stopped listening, which is for Dart to know.
        assert!(!utterance.is_cancelled());
    }

    #[test]
    fn an_utterance_gives_its_error_once() {
        let utterance = Utterance::default();
        assert!(utterance.take_error().is_none());
        utterance.failed(speech::Error::EmptyText.into());
        let error = utterance.take_error().unwrap();
        assert_eq!(error.kind, SpeechErrorKind::EmptyText);
        assert!(utterance.take_error().is_none());
    }

    #[test]
    fn panics_become_runtime_errors() {
        let error = guard(|| -> speech::Result<()> { panic!("index out of bounds") }).unwrap_err();
        assert_eq!(error.kind, SpeechErrorKind::Runtime);
        assert!(
            error.message.contains("index out of bounds"),
            "{}",
            error.message
        );
        assert_eq!(guard(|| Ok(3)).unwrap(), 3);
    }

    #[test]
    fn the_range_is_the_crates_as_written() {
        let range = [
            min_speed(),
            default_speed(),
            max_speed(),
            min_pitch(),
            default_pitch(),
            max_pitch(),
        ];
        let crates = [
            speech::MIN_SPEED,
            speech::DEFAULT_SPEED,
            speech::MAX_SPEED,
            speech::MIN_PITCH,
            speech::DEFAULT_PITCH,
            speech::MAX_PITCH,
        ];
        for (bridged, own) in range.into_iter().zip(crates) {
            assert_eq!(bridged as f32, own);
            assert_eq!(bridged.to_string(), own.to_string());
        }
        assert_eq!(min_speed(), 0.8);
        assert_eq!(default_speed(), 1.1);
        assert_eq!(max_speed(), 1.6);
        assert_eq!(decimal(f32::NAN).to_string(), "NaN");
    }

    #[test]
    fn handles_can_be_shared_between_threads() {
        // frb keeps opaque handles behind an `Arc` and calls them from its worker pool.
        fn shared<T: Send + Sync>() {}
        shared::<Synthesizer>();
        shared::<SynthesizerVoice>();
        shared::<Utterance>();
    }
}
