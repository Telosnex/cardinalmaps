//! Packs the files the phone downloads, by hand on a desktop.
//!
//! ```text
//! cargo run --release -p speech --example pack -- model MODEL SOURCE.safetensors MODEL.gguf ENCODER.gguf
//! cargo run --release -p speech --example pack -- tokenizer MODEL SOURCE OUT.json
//! cargo run --release -p speech --example pack -- voice MODEL WEIGHTS ENCODER TOKENIZER.json RECORDING.wav OUT.safetensors
//! cargo run --release -p speech --example pack -- release MODEL SOURCE.safetensors SOURCE_TOKENIZER RECORDINGS OUT
//! ```
//!
//! `MODEL` is Kyutai's name for it, such as `english_18m_2026-10`. `model` writes the model
//! file and the encoder file from Kyutai's `model.safetensors` (see `speech::pack`).
//! `tokenizer` writes the `tokenizer.json` the runtime reads, from Kyutai's `tokenizer.model`
//! or `tokenizer.json`. `voice` clones a voice from a WAV recording (any rate, channels
//! averaged; up to 30 s, as Kyutai's export takes) and writes it as a voice file of latents,
//! a few kilobytes.
//!
//! `release` does all of it into `OUT/<dir>/`, the layout the publish tool takes, where `<dir>`
//! is the model's language (`eng`):
//!
//! ```text
//! eng/model.gguf
//! eng/encoder.gguf
//! eng/tokenizer.json
//! eng/voices/<name>.safetensors
//! ```
//!
//! with every voice `voices.json` lists, cloned from `RECORDINGS/<file>`: a copy of the files
//! of Kyutai's `tts-voices` repository at the listed paths, each checked against its digest.
//! For `english_2026-10`, run after packing English 18M. Adds only the enhanced
//! model and tokenizer in `eng/enhanced/`, reusing the base voices and encoder.
//! For example, with the recordings fetched as `voices.json` lists them:
//!
//! ```text
//! jq -r '.voices[] | "\(.revision) \(.file)"' crates/speech/voices.json |
//!   while read -r revision file; do
//!     curl -fL --create-dirs -o "recordings/$file" \
//!       "https://huggingface.co/kyutai/tts-voices/resolve/$revision/$file"
//!   done
//! cargo run --release -p speech --example pack -- release english_18m_2026-10 \
//!   model.safetensors tokenizer.model recordings release
//! ```

use sha2::{Digest, Sha256};
use speech::{Engine, Model};
use std::path::Path;
use std::process::ExitCode;
use std::time::Instant;

/// The built-in voices: name, source file, digest, licence, credit.
const VOICES: &str = include_str!("../voices.json");

fn usage() -> ExitCode {
    eprintln!(
        "usage: pack model MODEL SOURCE.safetensors MODEL.gguf ENCODER.gguf\n       \
         pack tokenizer MODEL SOURCE OUT.json\n       \
         pack voice MODEL WEIGHTS ENCODER TOKENIZER.json RECORDING.wav OUT.safetensors\n       \
         pack release MODEL SOURCE.safetensors SOURCE_TOKENIZER RECORDINGS OUT"
    );
    ExitCode::from(2)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let path = Path::new;
    let result = match args[..] {
        ["model", model, source, model_out, encoder_out] => model_by_name(model).and_then(|m| {
            pack_model(m, path(source), path(model_out), path(encoder_out)).map(drop)
        }),
        ["tokenizer", model, source, out] => {
            model_by_name(model).and_then(|m| pack_tokenizer(m, path(source), path(out)))
        }
        ["voice", model, weights, encoder, tokenizer, recording, out] => model_by_name(model)
            .and_then(|m| load(m, path(weights), path(encoder), path(tokenizer)))
            .and_then(|engine| pack_voice(&engine, path(recording), path(out))),
        ["release", model, source, tokenizer, recordings, out] => {
            model_by_name(model).and_then(|m| {
                release(
                    m,
                    path(source),
                    path(tokenizer),
                    path(recordings),
                    path(out),
                )
            })
        }
        _ => return usage(),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn model_by_name(name: &str) -> Result<Model, String> {
    Model::from_name(name).ok_or_else(|| {
        let known: Vec<&str> = Model::ALL.iter().map(|m| m.name()).collect();
        format!("no model {name:?}; the models are {known:?}")
    })
}

/// Packs the model and encoder files; whether the source had an encoder to pack.
fn pack_model(
    model: Model,
    source: &Path,
    model_out: &Path,
    encoder_out: &Path,
) -> Result<bool, String> {
    let start = Instant::now();
    let packed =
        speech::pack::model(model, source, model_out, encoder_out).map_err(|e| e.to_string())?;
    println!("packed in {:.1} s:", start.elapsed().as_secs_f64());
    for file in std::iter::once(&packed.model).chain(&packed.encoder) {
        println!(
            "  {}: {} bytes, {} tensors ({} in q8_0)",
            file.path.display(),
            file.bytes,
            file.tensors,
            file.quantized,
        );
    }
    if packed.encoder.is_none() {
        println!("  no encoder file: the source has no speaker encoder");
    }
    if !packed.dropped.is_empty() {
        println!("left out, unread by the runtime: {:?}", packed.dropped);
    }
    Ok(packed.encoder.is_some())
}

fn pack_tokenizer(model: Model, source: &Path, out: &Path) -> Result<(), String> {
    let bytes = speech::pack::tokenizer(model, source, out).map_err(|e| e.to_string())?;
    println!("wrote {}: {bytes} bytes", out.display());
    Ok(())
}

/// The engine of the packed files, with the encoder attached.
fn load(model: Model, weights: &Path, encoder: &Path, tokenizer: &Path) -> Result<Engine, String> {
    let mut engine = Engine::load(model, weights, tokenizer).map_err(|e| e.to_string())?;
    engine.attach_encoder(encoder).map_err(|e| e.to_string())?;
    Ok(engine)
}

fn pack_voice(engine: &Engine, recording: &Path, out: &Path) -> Result<(), String> {
    let bytes = std::fs::read(recording).map_err(|e| format!("{}: {e}", recording.display()))?;
    write_voice(engine, recording, &bytes, out)
}

fn write_voice(engine: &Engine, recording: &Path, bytes: &[u8], out: &Path) -> Result<(), String> {
    let (samples, sample_rate) = read_wav(recording, bytes)?;
    let start = Instant::now();
    let voice = speech::pack::voice(engine, &samples, sample_rate).map_err(|e| e.to_string())?;
    voice.save(out).map_err(|e| e.to_string())?;
    let size = std::fs::metadata(out).map_err(|e| e.to_string())?.len();
    println!(
        "  {}: {size} bytes, from {:.2} s of recording, in {} ms",
        out.display(),
        samples.len() as f64 / sample_rate as f64,
        start.elapsed().as_millis()
    );
    Ok(())
}

#[test]
fn failed_release_leaves_the_destination_available() {
    let out = tempfile::tempdir().unwrap();
    let missing = out.path().join("missing");
    let result = release(Model::English18m, &missing, &missing, &missing, out.path());
    assert!(result.is_err());
    assert_eq!(std::fs::read_dir(out.path()).unwrap().count(), 0);
}

fn release(
    model: Model,
    source: &Path,
    tokenizer: &Path,
    recordings: &Path,
    out: &Path,
) -> Result<(), String> {
    let destination = out.join(model.release_dir());
    if destination.exists() {
        return Err(format!(
            "{} exists: a release is made whole, into a new directory",
            destination.display()
        ));
    }
    // Keep incomplete releases out of the published path, including on a failed retry.
    std::fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    let staging = tempfile::tempdir_in(out).map_err(|e| format!("{}: {e}", out.display()))?;
    let dir = staging.path().join(model.release_dir());
    if model == Model::English100m {
        let base = out.join(Model::English18m.release_dir());
        if !base.join("voices").is_dir() {
            return Err("pack standard English before enhanced English".into());
        }
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let weights = dir.join("model.gguf");
        let tokens = dir.join("tokenizer.json");
        pack_model(
            model,
            source,
            &weights,
            &staging.path().join("encoder.gguf"),
        )?;
        pack_tokenizer(model, tokenizer, &tokens)?;
        let engine = load(model, &weights, &base.join("encoder.gguf"), &tokens)?;
        for voice in std::fs::read_dir(base.join("voices")).map_err(|e| e.to_string())? {
            engine
                .load_voice(&voice.map_err(|e| e.to_string())?.path())
                .map_err(|e| e.to_string())?;
        }
        return std::fs::rename(&dir, &destination)
            .map_err(|e| format!("{}: {e}", destination.display()));
    }
    let voices_dir = dir.join("voices");
    std::fs::create_dir_all(&voices_dir).map_err(|e| format!("{}: {e}", voices_dir.display()))?;
    let (model_file, encoder_file) = (dir.join("model.gguf"), dir.join("encoder.gguf"));
    if !pack_model(model, source, &model_file, &encoder_file)? {
        return Err("a release needs the speaker encoder, to clone its voices".into());
    }
    let tokenizer_file = dir.join("tokenizer.json");
    pack_tokenizer(model, tokenizer, &tokenizer_file)?;
    let engine = load(model, &model_file, &encoder_file, &tokenizer_file)?;

    let voices: serde_json::Value = serde_json::from_str(VOICES).map_err(|e| e.to_string())?;
    let voices = voices["voices"]
        .as_array()
        .ok_or("voices.json lists no voices")?;
    println!("{} voices:", voices.len());
    for voice in voices {
        let field = |key: &str| {
            voice[key]
                .as_str()
                .ok_or_else(|| format!("a voice in voices.json has no {key}"))
        };
        let (name, file, digest) = (field("name")?, field("file")?, field("sha256")?);
        let recording = recordings.join(file);
        let bytes =
            std::fs::read(&recording).map_err(|e| format!("{}: {e}", recording.display()))?;
        let found: String = Sha256::digest(&bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        if found != digest {
            return Err(format!(
                "{} is not the recording voices.json lists for {name}: its SHA-256 is {found}",
                recording.display()
            ));
        }
        write_voice(
            &engine,
            &recording,
            &bytes,
            &voices_dir.join(format!("{name}.safetensors")),
        )?;
    }
    std::fs::rename(&dir, &destination).map_err(|e| format!("{}: {e}", destination.display()))?;
    println!("wrote {}", destination.display());
    Ok(())
}

/// A WAV file's samples, the channels averaged, and its sample rate.
fn read_wav(path: &Path, bytes: &[u8]) -> Result<(Vec<f32>, u32), String> {
    let mut reader =
        hound::WavReader::new(bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    let spec = reader.spec();
    let samples: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => reader.samples::<f32>().collect::<Result<_, _>>(),
        hound::SampleFormat::Int => {
            let scale = 1.0 / (1u64 << (spec.bits_per_sample - 1)) as f32;
            reader
                .samples::<i32>()
                .map(|s| s.map(|s| s as f32 * scale))
                .collect::<Result<_, _>>()
        }
    }
    .map_err(|e| format!("{}: {e}", path.display()))?;
    let channels = spec.channels.max(1) as usize;
    let mono = samples
        .chunks_exact(channels)
        .map(|frame| frame.iter().sum::<f32>() / channels as f32)
        .collect();
    Ok((mono, spec.sample_rate))
}
