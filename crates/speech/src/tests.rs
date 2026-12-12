//! Tests that run the models, on Kyutai's weights, which are gated and not in the repository:
//! they read them from the directory `CARDINAL_SPEECH_TEST_MODELS` names, and are skipped when
//! it is unset. Run them optimized, as the models are too slow without:
//!
//! ```text
//! CARDINAL_SPEECH_TEST_MODELS=DIR cargo test --release -p speech
//! ```
//!
//! `DIR` holds, for `english_18m_2026-10`, `model.safetensors` (the weights with the speaker
//! encoder), `tokenizer.model`, `alba.safetensors` (a prebuilt voice state) and `sample.wav`
//! (a few seconds of speech); and optionally, in `fr/`, the French model's
//! `model.safetensors`, `tokenizer.json` and `estelle.safetensors`.

use crate::engine::{MAX_CLONE_SECONDS, Q};
use crate::model_file::Part;
use crate::{
    DEFAULT_SPEED, Engine, Error, MAX_PITCH, MAX_SPEED, MIN_PITCH, MIN_SPEED, Model, SAMPLE_RATE,
    Voice,
};
use ptts::transformer::{LayerAttentionState, StreamingTransformerState};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Instant;
use xn::{CpuDevice, Tensor};

/// A short announcement, and three sentences, which are spoken as more than one chunk.
const SHORT: &str = "In two hundred feet, turn left onto Pine Street.";
const LONG: &str = "In two hundred feet, turn left onto Pine Street, then keep right at the fork \
    toward the ferry terminal. Continue for half a mile past the market and the library. Your \
    destination is on the left, after the second traffic light, across from the park.";

fn models() -> Option<PathBuf> {
    let dir = std::env::var_os("CARDINAL_SPEECH_TEST_MODELS").map(PathBuf::from);
    if dir.is_none() {
        eprintln!("skipped: set CARDINAL_SPEECH_TEST_MODELS to the directory of the test models");
    }
    dir
}

/// The files the pack tool makes of the English model, made once for all the tests of the
/// process.
struct Packed {
    model: PathBuf,
    encoder: PathBuf,
    tokenizer: PathBuf,
}

fn packed(dir: &Path) -> &'static Packed {
    static PACKED: OnceLock<(tempfile::TempDir, Packed)> = OnceLock::new();
    let (_, packed) = PACKED.get_or_init(|| {
        let temp = tempfile::tempdir().unwrap();
        let packed = Packed {
            model: temp.path().join("model.gguf"),
            encoder: temp.path().join("encoder.gguf"),
            tokenizer: temp.path().join("tokenizer.json"),
        };
        let source = dir.join("model.safetensors");
        crate::pack::model(Model::English18m, &source, &packed.model, &packed.encoder).unwrap();
        crate::pack::tokenizer(
            Model::English18m,
            &dir.join("tokenizer.model"),
            &packed.tokenizer,
        )
        .unwrap();
        (temp, packed)
    });
    packed
}

/// The engine of the packed model file, without the encoder.
fn english(dir: &Path) -> Engine {
    let packed = packed(dir);
    Engine::load(Model::English18m, &packed.model, &packed.tokenizer).unwrap()
}

/// The engine of the packed model file, with the encoder attached.
fn english_with_encoder(dir: &Path) -> Engine {
    let mut engine = english(dir);
    engine.attach_encoder(&packed(dir).encoder).unwrap();
    engine
}

/// The engine of Kyutai's own file.
fn english_original(dir: &Path) -> Engine {
    let tokenizer = &packed(dir).tokenizer;
    Engine::load(Model::English18m, &dir.join("model.safetensors"), tokenizer).unwrap()
}

/// All the audio of `text`.
fn speak(engine: &Engine, voice: &Voice, text: &str) -> Vec<f32> {
    let mut samples = Vec::new();
    engine
        .synthesize(voice, text, 1.0, 0.0, |pcm| {
            samples.extend_from_slice(pcm);
            ControlFlow::Continue(())
        })
        .unwrap();
    samples
}

fn read_wav(path: &Path) -> (Vec<f32>, u32) {
    let mut reader = hound::WavReader::open(path).unwrap();
    let spec = reader.spec();
    assert_eq!((spec.channels, spec.bits_per_sample), (1, 16), "{spec:?}");
    let samples = reader
        .samples::<i16>()
        .map(|s| s.unwrap() as f32 / 32768.0)
        .collect();
    (samples, spec.sample_rate)
}

fn rms(samples: &[f32]) -> f32 {
    (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
}

/// The frames of a voice's latents.
fn frames(voice: &Voice) -> usize {
    voice.latents.as_ref().unwrap().dim(2usize).unwrap()
}

/// Every key and value of a state, and the positions of each layer.
fn state_values(state: &StreamingTransformerState<f32, CpuDevice>) -> (Vec<usize>, Vec<f32>) {
    let (mut positions, mut values) = (vec![], vec![]);
    for layer in &state.layer_states {
        let LayerAttentionState::FlowLm(layer) = layer else {
            panic!("not a flow LM state")
        };
        positions.push(layer.current_end);
        for cache in [&layer.k_cache, &layer.v_cache] {
            let used = cache.narrow(1, 0..layer.current_end).unwrap();
            values.extend(used.contiguous().unwrap().to_vec().unwrap());
        }
    }
    (positions, values)
}

/// The decoder runs on as many frames as are queued when it is free, and its rounding depends
/// on how many: two runs differ by a unit in the last place here and there, never in length.
fn assert_same_audio(a: &[f32], b: &[f32]) {
    assert_eq!(a.len(), b.len());
    let worst = a
        .iter()
        .zip(b)
        .map(|(x, y)| (x - y).abs())
        .fold(0.0, f32::max);
    assert!(worst < 1e-3, "samples differ by up to {worst}");
}

#[test]
fn the_packed_files_speak_as_kyutais_does() {
    let Some(dir) = models() else { return };
    let original = english_original(&dir);
    let packed_engine = english(&dir);
    assert!(original.supports_cloning());
    assert!(!packed_engine.supports_cloning());
    let alba = dir.join("alba.safetensors");
    let from_original = speak(&original, &original.load_voice(&alba).unwrap(), SHORT);
    let from_packed = speak(
        &packed_engine,
        &packed_engine.load_voice(&alba).unwrap(),
        SHORT,
    );
    assert_same_audio(&from_original, &from_packed);

    let seconds = from_packed.len() as f64 / SAMPLE_RATE as f64;
    assert!((1.5..6.0).contains(&seconds), "{seconds} s");
    assert!(rms(&from_packed) > 0.02, "{}", rms(&from_packed));
    // A third of Kyutai's f32 file without the f32 linears and the encoder; the encoder, f32
    // as the runtime runs it, is most of the rest.
    let size = |path: &Path| std::fs::metadata(path).unwrap().len();
    let (model, encoder) = (size(&packed(&dir).model), size(&packed(&dir).encoder));
    assert!(model < 40_000_000, "{model}");
    assert!(encoder < 45_000_000, "{encoder}");
}

#[test]
fn cloning_needs_the_encoder_and_matches_the_runtimes_own() {
    let Some(dir) = models() else { return };
    let (samples, rate) = read_wav(&dir.join("sample.wav"));
    let mut engine = english(&dir);
    assert!(matches!(
        engine.clone_voice(&samples, rate),
        Err(Error::CloningUnsupported)
    ));
    // Only the encoder file is an encoder.
    let temp = tempfile::tempdir().unwrap();
    let garbage = temp.path().join("garbage.gguf");
    std::fs::write(&garbage, b"GGUF but not really").unwrap();
    for wrong in [&packed(&dir).model, &garbage] {
        assert!(
            matches!(
                engine.attach_encoder(wrong),
                Err(Error::InvalidModel { .. })
            ),
            "{}",
            wrong.display()
        );
        assert!(!engine.supports_cloning());
    }
    engine.attach_encoder(&packed(&dir).encoder).unwrap();
    assert!(engine.supports_cloning());
    let voice = engine.clone_voice(&samples, rate).unwrap();

    // The state xn-ptts's own cloning (`MimiEnc`, which projects inside the encoder) gives,
    // from Kyutai's file.
    let original_weights = dir.join("model.safetensors");
    let vb = crate::model_file::open(&original_weights, Model::English18m, Part::Encoder).unwrap();
    let encoder = ptts::tts_model::MimiEnc::<Q>::load(&vb, &engine.config).unwrap();
    let mut audio =
        crate::audio::resample(samples.clone(), rate as usize, SAMPLE_RATE as usize).unwrap();
    crate::audio::level(&mut audio, SAMPLE_RATE as usize);
    let audio = crate::audio::end_on_pause(&audio, SAMPLE_RATE as usize);
    let audio = Tensor::from_vec(audio.clone(), (1, 1, audio.len()), &CpuDevice).unwrap();
    let conditioning = encoder.encode_audio(&audio).unwrap();
    let tts = &engine.tts;
    let positions = conditioning.dim(1usize).unwrap();
    let mut reference = tts
        .init_flow_lm_state(1, tts.voice_prompt_len(positions))
        .unwrap();
    tts.prompt_audio(&mut reference, &conditioning).unwrap();
    let reference = reference.flow_lm_state.transformer_state;
    assert_eq!(state_values(&voice.state), state_values(&reference));

    // Saved as its latents, a few kilobytes; read back, the same state.
    let path = temp.path().join("voice.safetensors");
    voice.save(&path).unwrap();
    let bytes = std::fs::metadata(&path).unwrap().len();
    assert!(bytes < 64 << 10, "{bytes} bytes");
    let start = Instant::now();
    let loaded = engine.load_voice(&path).unwrap();
    eprintln!("a voice of {bytes} bytes loaded in {:?}", start.elapsed());
    assert_eq!(state_values(&loaded.state), state_values(&voice.state));

    // Kyutai's f32 file has the same encoder: the same latents, byte for byte.
    let path_original = temp.path().join("voice-original.safetensors");
    english_original(&dir)
        .clone_voice(&samples, rate)
        .unwrap()
        .save(&path_original)
        .unwrap();
    assert_eq!(
        std::fs::read(&path).unwrap(),
        std::fs::read(&path_original).unwrap()
    );

    // And it speaks.
    let audio = speak(&engine, &loaded, SHORT);
    assert!(rms(&audio) > 0.02, "{}", rms(&audio));
}

#[test]
fn recordings_are_cut_at_8_seconds_and_built_in_voices_at_kyutais_length() {
    let Some(dir) = models() else { return };
    let engine = english_with_encoder(&dir);
    let (sample, rate) = read_wav(&dir.join("sample.wav"));
    // Two takes of the sample, nearly 12 s, ending on speech as the sample does.
    let recording = [&sample[..], &sample[..]].concat();
    let seconds = recording.len() as f64 / rate as f64;
    assert!(seconds > 11.0, "{seconds} s");

    // 8 s, and the 80 ms pause cloning ends a recording with, less any quiet end it trims.
    let cut = frames(&engine.clone_voice(&recording, rate).unwrap());
    let most = (MAX_CLONE_SECONDS as f64 * 12.5).ceil() as usize + 1;
    assert!((most - 10..=most).contains(&cut), "{cut} frames");
    // All of it, as Kyutai's export takes up to 30 s.
    let whole = frames(&crate::pack::voice(&engine, &recording, rate).unwrap());
    assert!(whole as f64 > seconds * 12.5 - 15.0, "{whole} frames");
}

#[test]
fn audio_streams_and_stops_when_asked() {
    let Some(dir) = models() else { return };
    let engine = english(&dir);
    let voice = engine.load_voice(&dir.join("alba.safetensors")).unwrap();

    let start = Instant::now();
    let (mut first, mut callbacks, mut samples) = (None, 0, 0);
    engine
        .synthesize(&voice, LONG, 1.0, 0.0, |pcm| {
            first.get_or_insert_with(|| start.elapsed());
            callbacks += 1;
            samples += pcm.len();
            ControlFlow::Continue(())
        })
        .unwrap();
    let whole = start.elapsed();
    let first = first.unwrap();
    eprintln!(
        "{:.1} s of audio in {whole:?}, the first after {first:?}, in {callbacks} callbacks",
        samples as f64 / SAMPLE_RATE as f64
    );
    assert!(
        samples as f64 / SAMPLE_RATE as f64 > 8.0,
        "{samples} samples"
    );
    assert!(callbacks > 3);
    assert!(
        first * 4 < whole,
        "first audio after {first:?} of {whole:?}"
    );

    // A break stops it there: one callback, and back long before the text would be done.
    let start = Instant::now();
    let mut callbacks = 0;
    engine
        .synthesize(&voice, LONG, 1.0, 0.0, |_| {
            callbacks += 1;
            ControlFlow::Break(())
        })
        .unwrap();
    let stopped = start.elapsed();
    assert_eq!(callbacks, 1);
    assert!(
        stopped * 2 < whole,
        "stopped after {stopped:?} of {whole:?}"
    );

    assert!(matches!(
        engine.synthesize(&voice, " \n ", 1.0, 0.0, |_| ControlFlow::Continue(())),
        Err(Error::EmptyText)
    ));
}

fn peak(samples: &[f32]) -> f32 {
    samples.iter().fold(0.0, |a, s| a.max(s.abs()))
}

/// Faster, slower, higher and lower, the audio lasts as long as the model's over the speed,
/// to within 60 ms (the stretcher's frames at each end: see `delivery`), still streams, keeps
/// its level, and stops when asked.
#[test]
fn speed_and_pitch_change_the_length_and_still_stream() {
    let Some(dir) = models() else { return };
    let engine = english(&dir);
    let voice = engine.load_voice(&dir.join("alba.safetensors")).unwrap();
    let start = Instant::now();
    let plain = speak(&engine, &voice, LONG);
    let plain_time = start.elapsed();

    for (speed, pitch) in [
        (MIN_SPEED, 0.0),
        (DEFAULT_SPEED, 0.0),
        (MAX_SPEED, 0.0),
        (1.0, MAX_PITCH),
        (MAX_SPEED, MIN_PITCH),
        (MIN_SPEED, MAX_PITCH),
    ] {
        let start = Instant::now();
        let (mut first, mut samples) = (None, Vec::new());
        engine
            .synthesize(&voice, LONG, speed, pitch, |pcm| {
                first.get_or_insert_with(|| start.elapsed());
                samples.extend_from_slice(pcm);
                ControlFlow::Continue(())
            })
            .unwrap();
        let (whole, first) = (start.elapsed(), first.unwrap());
        let expected = plain.len() as f64 / speed as f64;
        let off = (samples.len() as f64 - expected) / SAMPLE_RATE as f64;
        eprintln!(
            "{speed}x {pitch:+}: {:.2} s, {:+.3} s from the model's over the speed, the first \
             audio after {first:?} of {whole:?}, peak {:.3} against {:.3}",
            samples.len() as f64 / SAMPLE_RATE as f64,
            off,
            peak(&samples),
            peak(&plain)
        );
        assert!(off.abs() < 0.06, "{speed}x {pitch}: {off} s off");
        assert!(
            first * 4 < whole,
            "{speed}x {pitch}: {first:?} of {whole:?}"
        );
        assert!(samples.iter().all(|s| s.is_finite()), "{speed}x {pitch}");
        assert!(
            peak(&samples) < peak(&plain) * 1.05,
            "{speed}x {pitch}: {} against {}",
            peak(&samples),
            peak(&plain)
        );
    }

    // Broken off a few frames in, it stops there, with both the stretcher and the resampler.
    let start = Instant::now();
    let mut callbacks = 0;
    engine
        .synthesize(&voice, LONG, MAX_SPEED, MIN_PITCH, |_| {
            callbacks += 1;
            if callbacks == 10 {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        })
        .unwrap();
    let stopped = start.elapsed();
    assert_eq!(callbacks, 10);
    assert!(
        stopped * 2 < plain_time,
        "stopped after {stopped:?} of {plain_time:?}"
    );
}

#[test]
fn a_quiet_recording_makes_a_voice_as_loud_as_a_loud_one() {
    let Some(dir) = models() else { return };
    let engine = english_with_encoder(&dir);
    let (sample, rate) = read_wav(&dir.join("sample.wav"));
    // 24 dB down: without levelling, the voice spoke about 29 dB quieter.
    let quiet: Vec<f32> = sample.iter().map(|v| v * 0.063).collect();
    let loud = rms(&speak(
        &engine,
        &engine.clone_voice(&sample, rate).unwrap(),
        SHORT,
    ));
    let soft = rms(&speak(
        &engine,
        &engine.clone_voice(&quiet, rate).unwrap(),
        SHORT,
    ));
    let apart = 20.0 * (loud / soft).log10();
    assert!(apart.abs() < 1.0, "{apart} dB apart");
}

#[test]
fn recordings_that_cannot_be_cloned_are_errors() {
    let Some(dir) = models() else { return };
    let engine = english_with_encoder(&dir);
    for (samples, rate) in [
        (vec![], 24_000),
        (vec![0.0; 6 * 24_000], 24_000),
        (vec![0.01; 3 * 48_000], 48_000),
        (vec![0.1; 100], 0),
        (vec![0.1, f32::NAN, 0.1], 24_000),
    ] {
        assert!(
            matches!(
                engine.clone_voice(&samples, rate),
                Err(Error::InvalidAudio(_))
            ),
            "{samples:?} at {rate} Hz"
        );
    }
    // Other rates are resampled.
    let (samples, rate) = read_wav(&dir.join("sample.wav"));
    let at_48k = crate::audio::resample(samples, rate as usize, 48_000).unwrap();
    engine.clone_voice(&at_48k, 48_000).unwrap();
}

#[test]
fn french_loads_and_speaks() {
    let Some(dir) = models() else { return };
    let fr = dir.join("fr");
    if !fr.is_dir() {
        eprintln!("skipped: no fr/ in the test models");
        return;
    }
    let start = Instant::now();
    let engine = Engine::load(
        Model::French,
        &fr.join("model.safetensors"),
        &fr.join("tokenizer.json"),
    )
    .unwrap();
    eprintln!("the French model loaded in {:?}", start.elapsed());
    let voice = engine.load_voice(&fr.join("estelle.safetensors")).unwrap();
    let start = Instant::now();
    let audio = speak(
        &engine,
        &voice,
        "Dans deux cents mètres, tournez à gauche sur la rue des Pins.",
    );
    let seconds = audio.len() as f64 / SAMPLE_RATE as f64;
    eprintln!("{seconds:.1} s of French in {:?}", start.elapsed());
    assert!((1.5..8.0).contains(&seconds), "{seconds} s");
    assert!(rms(&audio) > 0.02, "{}", rms(&audio));

    // The two vocabularies are the same size, but assign different IDs.
    for (model, tokenizer) in [
        (Model::English18m, fr.join("tokenizer.json")),
        (Model::French, packed(&dir).tokenizer.clone()),
    ] {
        assert!(matches!(
            crate::tokenizer::Tokenizer::load(&tokenizer, model),
            Err(Error::InvalidTokenizer { .. })
        ));
    }

    // Voices belong to their model.
    let english = english(&dir);
    assert!(matches!(
        english.load_voice(&fr.join("estelle.safetensors")),
        Err(Error::InvalidVoice { .. })
    ));
    let alba = english.load_voice(&dir.join("alba.safetensors")).unwrap();
    assert!(
        engine
            .synthesize(&alba, "Bonjour.", 1.0, 0.0, |_| ControlFlow::Continue(()))
            .is_err()
    );
}

/// The tokenizer converted from Kyutai's `tokenizer.model` gives SentencePiece's ids for what
/// the engine tokenizes: chunks of at most 50 tokens of directions and general sentences, as
/// the engine prepares them, and as they come. It differs only on inputs the engine does not
/// give it: text spelling a byte piece (`<0x41>`), and inputs of thousands of tokens, where a
/// few near-ties resolve the other way (see `spm`).
#[cfg(not(any(target_os = "android", target_os = "ios")))]
#[test]
fn the_converted_tokenizer_encodes_as_sentencepiece_does() {
    use crate::config::MAX_TOKENS_PER_CHUNK;
    use crate::text::{prepare_text_prompt, split_into_best_sentences};
    let Some(dir) = models() else { return };
    let spm = sentencepiece::SentencePieceProcessor::open(dir.join("tokenizer.model")).unwrap();
    let ours =
        crate::tokenizer::Tokenizer::load(&packed(&dir).tokenizer, Model::English18m).unwrap();
    let options = &Model::English18m.spec().text;

    let mut inputs = Vec::new();
    for text in corpus() {
        for chunk in split_into_best_sentences(&ours, &text, MAX_TOKENS_PER_CHUNK, options)
            .unwrap_or_default()
        {
            if let Ok((prompt, _)) = prepare_text_prompt(&chunk, options) {
                inputs.push(prompt);
            }
            inputs.push(chunk);
        }
        inputs.push(format!("        {text}"));
        inputs.push(text);
    }
    let (mut compared, mut tokens, mut different) = (0, 0, Vec::new());
    for input in &inputs {
        let expected: Vec<u32> = spm.encode(input).unwrap().iter().map(|p| p.id).collect();
        if expected.len() > MAX_TOKENS_PER_CHUNK {
            continue;
        }
        compared += 1;
        tokens += expected.len();
        if ours.encode(input).unwrap() != expected {
            different.push(input);
        }
    }
    eprintln!("{compared} inputs of up to 50 tokens, {tokens} tokens, compared");
    assert!(compared > 5_000, "{compared}");
    assert!(
        different.is_empty(),
        "{} differ: {:?}",
        different.len(),
        &different[..different.len().min(10)]
    );
}

/// A few thousand texts like those the app speaks, from templates and lists of the numbers,
/// abbreviations, punctuation and names of directions, then general sentences, then
/// paragraphs of both, which the engine speaks in chunks.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn corpus() -> Vec<String> {
    const TEMPLATES: &[&str] = &[
        "In {dist}, turn {turn} onto {street}.",
        "Turn {turn} onto {street}.",
        "Turn {turn} to stay on {street}.",
        "Keep {side} at the fork toward {place}.",
        "Keep {side} to take {street} toward {place}.",
        "Take exit {exit} toward {place}.",
        "Continue on {street} for {dist}.",
        "Head {dir} on {street}.",
        "At the roundabout, take the {ord} exit onto {street}.",
        "Make a U-turn at {street}.",
        "Merge onto {street} {dir}.",
        "Your destination is on the {side}.",
        "You have arrived at {place}.",
        "Arrive at {place}, on the {side}.",
        "Cross {street}, then walk {dist} to {place}.",
        "Board {route} toward {place} at {time}.",
        "Get off at {place}, after {n} stops.",
        "Transfer to {route} at {place}; it leaves in {n} minutes.",
        "Walk {dist} to {place} (about {n} min).",
        "Traffic ahead: expect a {n}-minute delay on {street}.",
        "Road closed — detour via {street} and {street}.",
        "Then, in {dist}, bear {side} onto {street}.",
        "Enter the roundabout and take the {ord} exit, toward {place}.",
        "Take the ramp on the {side} to {street} {dir}.",
        "“{place}” is {dist} ahead, past {street}.",
        "Recalculating… turn {turn} at the next intersection.",
        "{n} stops until {place}.",
        "Your bus arrives at {time}, {n} min late.",
        "Continue straight for {dist}, then turn {turn} onto {street}, then keep {side}.",
        "Rerouting.",
        "GPS signal lost.",
    ];
    const STREETS: &[&str] = &[
        "Main Street",
        "Oak Avenue",
        "Elm St",
        "Broadway",
        "Fifth Avenue",
        "Market Street",
        "Park Lane",
        "Station Road",
        "High Street",
        "Mill Rd",
        "Lakeshore Drive",
        "Church St.",
        "N Cedar Ave",
        "S Maple Blvd",
        "E 14th St",
        "W 3rd Street",
        "Martin Luther King Jr. Boulevard",
        "Avenue of the Americas",
        "Rue de l'Église",
        "Champs-Élysées",
        "Calle de Alcalá",
        "Karl-Marx-Allee",
        "Straße des 17. Juni",
        "Via del Corso",
        "Avenida Paulista",
        "O'Connell Street",
        "St. James's Place",
        "Queen’s Road",
        "Route 66",
        "I-95 South",
        "US-1 North",
        "the A1(M)",
        "the M25",
        "E40",
        "Highway 7",
        "the Ring Road",
        "Nørrebrogade",
        "Dvořákova",
        "Ulica Marszałkowska",
        "Rue du Faubourg Saint-Honoré",
        "Ōmotesandō",
        "Kärntner Straße",
    ];
    const PLACES: &[&str] = &[
        "Central Station",
        "the airport",
        "Terminal 2",
        "Gate B12",
        "City Hall",
        "the ferry terminal",
        "Union Square",
        "the museum",
        "St. Mary's Hospital",
        "the park and ride",
        "Platform 9",
        "the Café Müller",
        "Zoë's Bakery",
        "the 24-hour pharmacy",
        "the north entrance",
        "Lot C",
        "Building 4",
        "Gare de Lyon",
        "Hauptbahnhof",
        "the University",
    ];
    const DISTANCES: &[&str] = &[
        "200 feet",
        "500 ft",
        "a quarter mile",
        "half a mile",
        "1.5 miles",
        "0.3 mi",
        "2 miles",
        "300 meters",
        "50 m",
        "1.2 kilometers",
        "2 km",
        "800 metres",
        "1,000 feet",
        "10 miles",
    ];
    const TURNS: &[&str] = &[
        "left",
        "right",
        "slight left",
        "slight right",
        "sharp left",
        "sharp right",
    ];
    const SIDES: &[&str] = &["left", "right"];
    const ORDINALS: &[&str] = &["first", "second", "third", "fourth", "1st", "2nd", "3rd"];
    const DIRECTIONS: &[&str] = &["north", "south", "east", "west", "northeast", "southwest"];
    const TIMES: &[&str] = &[
        "7:45 AM",
        "12:05 p.m.",
        "18:30",
        "noon",
        "midnight",
        "10:15",
    ];
    const ROUTES: &[&str] = &[
        "bus 10",
        "the 44",
        "Route 7",
        "the A train",
        "line 2",
        "tram 12",
        "the S5",
        "the ferry",
        "night bus N29",
    ];
    const EXITS: &[&str] = &["23A", "5", "112B", "7", "41"];
    const GENERAL: &[&str] = &[
        "The quick brown fox jumps over the lazy dog.",
        "It's 3:45 p.m. and the café is still open.",
        "She said, “We'll meet at the station at 6.”",
        "Prices rose 4.5% in 2023, to $1,299.99.",
        "Dr. Smith's office (Room 204) is on the 2nd floor.",
        "Don't forget: the museum is closed on Mondays!",
        "Is it 10 km or 10 miles? Nobody knows...",
        "Naïve coöperation, résumé, façade, jalapeño and crème brûlée.",
        "Wait—what?",
        "Set the alarm for 06:00, then 06:15, then 06:30.",
        "The temperature dropped to −5 °C overnight.",
        "Call 555-0123 or write to info@example.com.",
        "Visit https://example.org/maps for details.",
        "“Quoted” and ‘single-quoted’ text, with an apostrophe’s curl.",
        "Ærøskøbing, Łódź, Kraków, São Paulo and Zürich.",
        "Emoji 🚲 and symbols like ½, ¾, ©, ™ and §.",
        "Tabs\tand\nnewlines\nin the middle.",
        "ALL CAPS IS LOUD; MiXeD cAsE iS wEiRd.",
        "1st, 2nd, 3rd and 4th place; the 100th anniversary.",
        "Mr. and Mrs. Jones live at No. 12, Flat 3B.",
        "e.g., i.e., etc., vs. and a.m. are abbreviations.",
        "The year 1999 came before 2000, and 2000 before 2001.",
        "Numbers like 3.14159, 2.71828 and 1.41421 are irrational.",
        "He paid €12.50 for two coffees and £3 for a croissant.",
        "Good morning! Good afternoon. Good evening? Good night...",
        "You've got mail; I'd rather not; they're here; we'll see.",
        "A sentence with (parentheses), [brackets] and {braces}.",
        "Hyphenated-words, en–dashes, em—dashes and minus − signs.",
        "Ellipsis… and three dots ... look alike.",
        "Sentences without a final period",
        "a lowercase start and no punctuation",
        "“Ça va?” asked the driver; «très bien» came the reply.",
        "Tokyo (東京) and Seoul (서울) are capitals.",
        "Москва and Αθήνα are in other scripts.",
        "100% of 0 is 0, and 0/0 is undefined.",
        "The code is A1B2-C3D4, case sensitive.",
        "<html> & \"quotes\" & 'apostrophes' & ampersands",
        "    leading spaces and trailing spaces    ",
        "double  spaces  between  words",
    ];

    // A fixed linear congruential sequence: the same corpus every run.
    let mut state: u64 = 0x5eed;
    let mut pick = |list: &[&'static str]| {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        list[(state >> 33) as usize % list.len()]
    };
    let mut sentences = Vec::new();
    for i in 0..3000 {
        let mut sentence = TEMPLATES[i % TEMPLATES.len()].to_string();
        for (key, list) in [
            ("{street}", STREETS),
            ("{place}", PLACES),
            ("{dist}", DISTANCES),
            ("{turn}", TURNS),
            ("{side}", SIDES),
            ("{ord}", ORDINALS),
            ("{dir}", DIRECTIONS),
            ("{time}", TIMES),
            ("{route}", ROUTES),
            ("{exit}", EXITS),
        ] {
            while sentence.contains(key) {
                sentence = sentence.replacen(key, pick(list), 1);
            }
        }
        let n = (i * 7 % 23 + 1).to_string();
        sentences.push(sentence.replace("{n}", &n));
    }
    sentences.extend(GENERAL.iter().map(|s| s.to_string()));
    let mut texts = sentences.clone();
    for i in 0..600 {
        let len = 2 + i % 5;
        let start = (i * 37) % (sentences.len() - len);
        texts.push(sentences[start..start + len].join(" "));
    }
    texts
}
