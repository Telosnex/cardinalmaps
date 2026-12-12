//! Speaks, cancels and clones through what Dart calls, on Kyutai's English model packed as a
//! release packs it. Its weights are gated and not in the repository: the tests read them
//! from the directory `CARDINAL_SPEECH_TEST_MODELS` names, the one the speech crate's tests
//! read (`model.safetensors`, `tokenizer.model`, the prebuilt voice `alba.safetensors` and
//! `sample.wav`, a few seconds of speech), and are skipped when it's unset. Run them
//! optimized, one at a time for the timings they print:
//!
//! ```text
//! CARDINAL_SPEECH_TEST_MODELS=DIR cargo test --release -p speech_flutter -- --test-threads=1 --nocapture
//! ```

use speech::Model;
use speech_flutter::api::synthesizer::{
    SpeechError, SpeechErrorKind, Synthesizer, SynthesizerVoice, Utterance, default_speed,
    max_speed,
};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// A short announcement, and three sentences, which are spoken as more than one chunk of text.
const SHORT: &str = "In two hundred feet, turn left onto Pine Street.";
const LONG: &str = "In two hundred feet, turn left onto Pine Street, then keep right at the fork \
    toward the ferry terminal. Continue for half a mile past the market and the library. Your \
    destination is on the left, after the second traffic light, across from the park.";

const RATE: f64 = 24_000.0;

fn models() -> Option<PathBuf> {
    let dir = std::env::var_os("CARDINAL_SPEECH_TEST_MODELS").map(PathBuf::from);
    if dir.is_none() {
        eprintln!("skipped: set CARDINAL_SPEECH_TEST_MODELS to the directory of the test models");
    }
    dir
}

/// The files of a release, as the pack tool makes them from Kyutai's, made once for all the
/// tests of the process.
struct Release {
    model: String,
    encoder: String,
    tokenizer: String,
}

fn release(dir: &Path) -> &'static Release {
    static RELEASE: OnceLock<(tempfile::TempDir, Release)> = OnceLock::new();
    let (_, release) = RELEASE.get_or_init(|| {
        let temp = tempfile::tempdir().unwrap();
        let model = temp.path().join("model.gguf");
        let encoder = temp.path().join("encoder.gguf");
        let tokenizer = temp.path().join("tokenizer.json");
        speech::pack::model(
            Model::English18m,
            &dir.join("model.safetensors"),
            &model,
            &encoder,
        )
        .unwrap();
        speech::pack::tokenizer(Model::English18m, &dir.join("tokenizer.model"), &tokenizer)
            .unwrap();
        let path = |p: PathBuf| p.to_string_lossy().into_owned();
        let release = Release {
            model: path(model),
            encoder: path(encoder),
            tokenizer: path(tokenizer),
        };
        (temp, release)
    });
    release
}

fn open(dir: &Path) -> Synthesizer {
    let release = release(dir);
    Synthesizer::open(
        Model::English18m.name().into(),
        release.model.clone(),
        release.tokenizer.clone(),
    )
    .unwrap()
}

fn alba(synthesizer: &Synthesizer, dir: &Path) -> SynthesizerVoice {
    let path = dir.join("alba.safetensors").to_string_lossy().into_owned();
    synthesizer.load_voice(path).unwrap()
}

/// What an utterance sent: when each chunk came, and its samples.
#[derive(Default)]
struct Heard {
    chunks: Vec<(Instant, usize)>,
    samples: usize,
}

impl Heard {
    fn seconds(&self) -> f64 {
        self.samples as f64 / RATE
    }
}

/// Speaks `text` whole, as Dart would, and what was sent.
fn speak(synthesizer: &Synthesizer, voice: &SynthesizerVoice, text: &str) -> Heard {
    speak_at(synthesizer, voice, text, 1.0, 0.0)
}

/// [`speak`] at `speed` and `pitch`.
fn speak_at(
    synthesizer: &Synthesizer,
    voice: &SynthesizerVoice,
    text: &str,
    speed: f32,
    pitch: f32,
) -> Heard {
    let utterance = Utterance::new();
    let mut heard = Heard::default();
    synthesizer
        .speak_with(voice, text, speed, pitch, &utterance, |pcm| {
            heard.chunks.push((Instant::now(), pcm.len()));
            heard.samples += pcm.len();
            true
        })
        .unwrap();
    assert!(utterance.take_error().is_none());
    heard
}

#[test]
fn speaks_in_chunks_as_they_are_decoded() {
    let Some(dir) = models() else { return };
    let start = Instant::now();
    let synthesizer = open(&dir);
    println!("opened the model in {} ms", start.elapsed().as_millis());
    assert_eq!(synthesizer.sample_rate(), 24_000);
    assert!(!synthesizer.supports_cloning());
    let start = Instant::now();
    let voice = alba(&synthesizer, &dir);
    println!("loaded alba in {} ms", start.elapsed().as_millis());

    for text in [SHORT, LONG] {
        let start = Instant::now();
        let heard = speak(&synthesizer, &voice, text);
        let elapsed = start.elapsed();
        let first = heard.chunks[0].0 - start;
        println!(
            "spoke {:.2} s of audio in {} ms, first chunk after {} ms, in {} chunks",
            heard.seconds(),
            elapsed.as_millis(),
            first.as_millis(),
            heard.chunks.len(),
        );
        assert!(heard.seconds() > 1.5, "{} s", heard.seconds());
        assert!(heard.chunks.len() > 3, "{} chunks", heard.chunks.len());
        // The first chunk comes as soon as a frame is decoded, not with the rest.
        if text == LONG {
            assert!(first * 2 < elapsed, "first after {first:?} of {elapsed:?}");
        }
    }
}

/// At another speed and pitch, the audio is as long as at speed 1 over the speed, within
/// 60 ms (the stretcher's frames at each end), and still comes in chunks as it's decoded.
/// Speeds and pitches out of range are clamped, and ones that aren't numbers are the default.
#[test]
fn speaks_at_the_speed_and_pitch_asked() {
    let Some(dir) = models() else { return };
    let synthesizer = open(&dir);
    let voice = alba(&synthesizer, &dir);
    let plain = speak(&synthesizer, &voice, LONG).seconds();
    // As Dart gives them: the bridge's range is in f64.
    let (default, max) = (default_speed() as f32, max_speed() as f32);
    for (speed, pitch, as_if) in [
        (default, 0.0, default),
        (max, -6.0, max),
        (f32::NAN, f32::NAN, default),
        (9.0, 40.0, max),
    ] {
        let start = Instant::now();
        let heard = speak_at(&synthesizer, &voice, LONG, speed, pitch);
        let elapsed = start.elapsed();
        let first = heard.chunks[0].0 - start;
        let off = heard.seconds() - plain / as_if as f64;
        println!(
            "{speed}x {pitch:+}: {:.2} s of audio ({off:+.3} s from {plain:.2} s over \
             {as_if}) in {} ms, first chunk after {} ms, in {} chunks",
            heard.seconds(),
            elapsed.as_millis(),
            first.as_millis(),
            heard.chunks.len(),
        );
        assert!(off.abs() < 0.06, "{speed}x {pitch}: {off} s off");
        assert!(heard.chunks.len() > 3, "{} chunks", heard.chunks.len());
        assert!(first * 2 < elapsed, "first after {first:?} of {elapsed:?}");
    }
}

/// Also when the audio is stretched and resampled on its way.
#[test]
fn cancelling_stops_synthesis_within_a_frame() {
    let Some(dir) = models() else { return };
    let synthesizer = open(&dir);
    let voice = alba(&synthesizer, &dir);
    for (speed, pitch) in [(1.0, 0.0), (max_speed() as f32, -6.0)] {
        cancel_after_a_second(&synthesizer, &voice, speed, pitch);
    }
}

fn cancel_after_a_second(
    synthesizer: &Synthesizer,
    voice: &SynthesizerVoice,
    speed: f32,
    pitch: f32,
) {
    let whole = speak_at(synthesizer, voice, LONG, speed, pitch).seconds();

    let utterance = Utterance::new();
    let heard = Mutex::new(Heard::default());
    let (started, wait_started) = mpsc::channel();
    let (cancelled, stopped) = std::thread::scope(|scope| {
        let speaking = scope.spawn(|| {
            synthesizer
                .speak_with(voice, LONG, speed, pitch, &utterance, |pcm| {
                    let mut heard = heard.lock().unwrap();
                    heard.chunks.push((Instant::now(), pcm.len()));
                    heard.samples += pcm.len();
                    // A second in, as the speaker would be cut off by a reroute.
                    if heard.seconds() >= 1.0 {
                        let _ = started.send(());
                    }
                    true
                })
                .unwrap();
            Instant::now()
        });
        wait_started.recv().unwrap();
        utterance.cancel();
        let cancelled = Instant::now();
        (cancelled, speaking.join().unwrap())
    });
    let heard = heard.into_inner().unwrap();
    let late = heard.chunks.iter().filter(|(t, _)| *t > cancelled).count();
    let last = heard.chunks.last().unwrap().0;
    println!(
        "{speed}x {pitch:+}: cancelled after {:.2} s of {whole:.2} s of audio: synthesis \
         stopped {} ms after cancelling ({} ms after the last chunk), {late} chunks after",
        heard.seconds(),
        (stopped - cancelled).as_millis(),
        (stopped - last).as_millis(),
    );
    assert!(utterance.take_error().is_none());
    // A chunk whose check came just before the cancel can still be sent.
    assert!(late <= 1, "{late} chunks after cancelling");
    assert!(
        stopped - cancelled < Duration::from_millis(500),
        "stopped {:?} after cancelling",
        stopped - cancelled
    );
    assert!(
        heard.seconds() < whole / 2.0,
        "{} of {whole} s",
        heard.seconds()
    );
}

#[test]
fn an_utterance_waits_for_the_one_being_spoken() {
    let Some(dir) = models() else { return };
    let synthesizer = open(&dir);
    let voice = alba(&synthesizer, &dir);

    let first = Utterance::new();
    let (started, wait_started) = mpsc::channel();
    let (first_stopped, second_heard) = std::thread::scope(|scope| {
        let speaking = scope.spawn(|| {
            synthesizer
                .speak_with(&voice, LONG, 1.0, 0.0, &first, |_| {
                    let _ = started.send(());
                    true
                })
                .unwrap();
            Instant::now()
        });
        wait_started.recv().unwrap();
        let waiting = scope.spawn(|| speak(&synthesizer, &voice, SHORT));
        // The second waits for as long as the first speaks.
        std::thread::sleep(Duration::from_millis(300));
        assert!(!waiting.is_finished());
        first.cancel();
        (speaking.join().unwrap(), waiting.join().unwrap())
    });
    assert!(second_heard.chunks[0].0 > first_stopped);
    assert!(second_heard.seconds() > 1.5);
    assert!(first.take_error().is_none());
}

#[test]
fn an_utterance_cancelled_before_its_turn_never_starts() {
    let Some(dir) = models() else { return };
    let synthesizer = open(&dir);
    let voice = alba(&synthesizer, &dir);
    let utterance = Utterance::new();
    utterance.cancel();
    let mut sent = 0;
    synthesizer
        .speak_with(&voice, LONG, 1.0, 0.0, &utterance, |_| {
            sent += 1;
            true
        })
        .unwrap();
    assert_eq!(sent, 0);
}

#[test]
fn failures_say_what_failed() {
    let Some(dir) = models() else { return };
    let release = release(&dir);
    let synthesizer = open(&dir);
    let voice = alba(&synthesizer, &dir);
    let temp = tempfile::tempdir().unwrap();
    let path = |name: &str| temp.path().join(name).to_string_lossy().into_owned();
    fn kind<T>(result: Result<T, SpeechError>) -> SpeechErrorKind {
        match result {
            Ok(_) => panic!("succeeded"),
            Err(e) => e.kind,
        }
    }

    // A file that isn't a model, beside a real tokenizer.
    std::fs::write(path("model.gguf"), b"GGUF and nothing more").unwrap();
    assert_eq!(
        kind(Synthesizer::open(
            Model::English18m.name().into(),
            path("model.gguf"),
            release.tokenizer.clone(),
        )),
        SpeechErrorKind::InvalidModel
    );
    std::fs::write(path("voice.safetensors"), b"not a voice").unwrap();
    assert_eq!(
        kind(synthesizer.load_voice(path("voice.safetensors"))),
        SpeechErrorKind::InvalidVoice
    );
    assert_eq!(
        kind(synthesizer.load_voice(path("missing.safetensors"))),
        SpeechErrorKind::Io
    );
    let utterance = Utterance::new();
    assert_eq!(
        kind(synthesizer.speak_with(&voice, " \n ", 1.0, 0.0, &utterance, |_| true)),
        SpeechErrorKind::EmptyText
    );
    assert_eq!(
        kind(synthesizer.clone_voice(vec![0.1; 24_000], 24_000)),
        SpeechErrorKind::CloningUnsupported
    );
    assert_eq!(
        kind(synthesizer.attach_encoder(path("missing.gguf"))),
        SpeechErrorKind::Io
    );
    assert!(!synthesizer.supports_cloning());
    synthesizer.attach_encoder(release.encoder.clone()).unwrap();
    assert_eq!(
        kind(synthesizer.clone_voice(vec![], 24_000)),
        SpeechErrorKind::InvalidAudio
    );
}

#[test]
fn clones_a_voice_that_saves_and_speaks() {
    let Some(dir) = models() else { return };
    let release = release(&dir);
    let synthesizer = open(&dir);
    let start = Instant::now();
    synthesizer.attach_encoder(release.encoder.clone()).unwrap();
    println!("attached the encoder in {} ms", start.elapsed().as_millis());
    assert!(synthesizer.supports_cloning());

    let (samples, rate) = read_wav(&dir.join("sample.wav"));
    let start = Instant::now();
    let cloned = synthesizer
        .clone_voice(samples.clone(), rate.into())
        .unwrap();
    println!(
        "cloned {:.1} s of recording in {} ms",
        samples.len() as f64 / rate as f64,
        start.elapsed().as_millis()
    );
    let temp = tempfile::tempdir().unwrap();
    let saved = temp.path().join("mine.safetensors");
    cloned.save(saved.to_string_lossy().into_owned()).unwrap();
    // A voice saved as latents: a few kilobytes.
    let bytes = std::fs::metadata(&saved).unwrap().len();
    assert!(bytes < 100_000, "{bytes} bytes");

    let loaded = synthesizer
        .load_voice(saved.to_string_lossy().into_owned())
        .unwrap();
    assert!(speak(&synthesizer, &loaded, SHORT).seconds() > 1.5);
    assert!(speak(&synthesizer, &cloned, SHORT).seconds() > 1.5);
}

/// A 16-bit WAV file's samples, the channels averaged, and its sample rate.
fn read_wav(path: &Path) -> (Vec<f32>, u32) {
    let mut reader = hound::WavReader::open(path).unwrap();
    let spec = reader.spec();
    assert_eq!(spec.bits_per_sample, 16, "{spec:?}");
    let channels = spec.channels.max(1) as usize;
    let samples: Vec<f32> = reader
        .samples::<i16>()
        .map(|s| s.unwrap() as f32 / 32768.0)
        .collect();
    let mono = samples
        .chunks_exact(channels)
        .map(|frame| frame.iter().sum::<f32>() / channels as f32)
        .collect();
    (mono, spec.sample_rate)
}
