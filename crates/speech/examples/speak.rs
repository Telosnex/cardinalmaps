//! Speaks a text into a WAV file and says how long each step took, to try a model and voice
//! on a desktop.
//!
//! ```text
//! cargo run --release -p speech --example speak -- [--speed X] [--pitch N] \
//!     MODEL WEIGHTS TOKENIZER.json VOICE TEXT OUT.wav [ENCODER]
//! ```
//!
//! `VOICE` is a voice file (`.safetensors`) or a WAV recording to clone, as the phone does
//! (the first 8 s), which needs the packed `ENCODER` file unless `WEIGHTS` is Kyutai's file.
//! `--speed` is how many times faster than the model to speak (1 unless given), and `--pitch`
//! how many semitones higher (0 unless given), clamped as the engine clamps them.
//! The WAV written is 16-bit, as Kyutai's binary writes it, without the silence it appends.

use speech::{Engine, Model, SAMPLE_RATE};
use std::ops::ControlFlow;
use std::path::Path;
use std::process::ExitCode;
use std::time::Instant;

fn main() -> ExitCode {
    let usage = "usage: speak [--speed X] [--pitch N] MODEL WEIGHTS TOKENIZER.json VOICE TEXT \
                 OUT.wav [ENCODER]";
    let args: Vec<_> = std::env::args().skip(1).collect();
    let (speed, pitch, args) = match options(&args) {
        Ok(parsed) => parsed,
        Err(error) => {
            eprintln!("{error}\n{usage}");
            return ExitCode::from(2);
        }
    };
    let (encoder, args) = match args {
        [args @ .., encoder] if args.len() == 6 => (Some(encoder.as_str()), args),
        args => (None, args),
    };
    let [model, weights, tokenizer, voice, text, out] = args else {
        eprintln!("{usage}");
        return ExitCode::from(2);
    };
    match speak(
        model, weights, tokenizer, encoder, voice, text, speed, pitch, out,
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Options precede MODEL. From MODEL on, even "--speed" can be text or a path.
fn options(mut args: &[String]) -> Result<(f32, f32, &[String]), String> {
    let (mut speed, mut pitch) = (1.0, 0.0);
    while let Some((arg, rest)) = args.split_first() {
        let option = match arg.as_str() {
            "--speed" => &mut speed,
            "--pitch" => &mut pitch,
            _ => break,
        };
        *option = rest
            .first()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| format!("{arg} needs a number"))?;
        args = &rest[1..];
    }
    Ok((speed, pitch, args))
}

#[allow(clippy::too_many_arguments)]
fn speak(
    model: &str,
    weights: &str,
    tokenizer: &str,
    encoder: Option<&str>,
    voice: &str,
    text: &str,
    speed: f32,
    pitch: f32,
    out: &str,
) -> Result<(), String> {
    let model = Model::from_name(model).ok_or(format!("no model {model:?}"))?;
    let start = Instant::now();
    let mut engine =
        Engine::load(model, Path::new(weights), Path::new(tokenizer)).map_err(|e| e.to_string())?;
    println!("loaded the model in {} ms", start.elapsed().as_millis());
    if let Some(encoder) = encoder {
        let start = Instant::now();
        engine
            .attach_encoder(Path::new(encoder))
            .map_err(|e| e.to_string())?;
        println!("attached the encoder in {} ms", start.elapsed().as_millis());
    }

    let start = Instant::now();
    let voice = if voice.ends_with(".wav") {
        let (samples, rate) = read_wav(Path::new(voice))?;
        let voice = engine
            .clone_voice(&samples, rate)
            .map_err(|e| e.to_string())?;
        println!(
            "cloned {:.1} s of recording in {} ms",
            samples.len() as f64 / rate as f64,
            start.elapsed().as_millis()
        );
        voice
    } else {
        let voice = engine
            .load_voice(Path::new(voice))
            .map_err(|e| e.to_string())?;
        println!("loaded the voice in {} ms", start.elapsed().as_millis());
        voice
    };

    let mut samples: Vec<f32> = Vec::new();
    let mut first_audio = None;
    let mut callbacks = 0;
    let start = Instant::now();
    engine
        .synthesize(&voice, text, speed, pitch, |pcm| {
            first_audio.get_or_insert_with(|| start.elapsed());
            callbacks += 1;
            samples.extend_from_slice(pcm);
            ControlFlow::Continue(())
        })
        .map_err(|e| e.to_string())?;
    let elapsed = start.elapsed();
    let seconds = samples.len() as f64 / SAMPLE_RATE as f64;
    println!(
        "spoke {seconds:.2} s of audio in {} ms ({:.2}x real time), first audio after {} ms, \
         in {callbacks} callbacks",
        elapsed.as_millis(),
        seconds / elapsed.as_secs_f64(),
        first_audio.map_or(0, |t| t.as_millis()),
    );

    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: SAMPLE_RATE,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(out, spec).map_err(|e| e.to_string())?;
    for sample in samples {
        let sample = (sample.clamp(-1.0, 1.0) * 32767.0) as i16;
        writer.write_sample(sample).map_err(|e| e.to_string())?;
    }
    writer.finalize().map_err(|e| e.to_string())
}

/// A WAV file's samples, the channels averaged, and its sample rate.
fn read_wav(path: &Path) -> Result<(Vec<f32>, u32), String> {
    let mut reader =
        hound::WavReader::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_stop_at_the_model() {
        let args = [
            "--pitch",
            "-6",
            "--speed",
            "1.5",
            "model",
            "weights",
            "tokenizer",
            "voice",
            "--speed",
            "--pitch",
            "encoder",
        ]
        .map(String::from);
        assert_eq!(options(&args).unwrap(), (1.5, -6.0, &args[4..]));
        assert_eq!(options(&args[4..]).unwrap(), (1.0, 0.0, &args[4..]));
    }

    #[test]
    fn leading_options_need_numbers() {
        assert!(options(&["--pitch".into()]).is_err());
        assert!(options(&["--speed".into(), "model".into()]).is_err());
    }
}
