//! Preparing a recording to clone a voice from: resampled to the model's rate as
//! `ptts::audio::resample` does, and cut to end on a pause as Kyutai's `end_on_pause` does
//! (`rust/src/audio.rs`, from `pocket_tts/data/audio_utils.py`).

use crate::{Error, Result};

/// `pcm` at `sr_in` Hz, at `sr_out` Hz: `ptts::audio::resample`, copied rather than taken from
/// ptts, whose `audio` feature also brings symphonia's decoders, which nothing here needs.
pub(crate) fn resample(pcm: Vec<f32>, sr_in: usize, sr_out: usize) -> Result<Vec<f32>> {
    use rubato::Resampler;

    if sr_in == sr_out {
        return Ok(pcm);
    }
    let failed = |e: &dyn std::fmt::Display| Error::Runtime(format!("cannot resample: {e}"));
    let mut out =
        Vec::with_capacity((pcm.len() as f64 * sr_out as f64 / sr_in as f64) as usize + 1024);
    let mut resampler =
        rubato::FftFixedInOut::<f32>::new(sr_in, sr_out, 1024, 1).map_err(|e| failed(&e))?;
    let mut buf = resampler.output_buffer_allocate(true);

    let mut pos = 0;
    while pos + resampler.input_frames_next() < pcm.len() {
        let (used, made) = resampler
            .process_into_buffer(&[&pcm[pos..]], &mut buf, None)
            .map_err(|e| failed(&e))?;
        pos += used;
        out.extend_from_slice(&buf[0][..made]);
    }
    if pos < pcm.len() {
        let (_, made) = resampler
            .process_partial_into_buffer(Some(&[&pcm[pos..]]), &mut buf, None)
            .map_err(|e| failed(&e))?;
        out.extend_from_slice(&buf[0][..made]);
    }
    Ok(out)
}

/// End a voice prompt on exactly `pause_sec` of silence.
///
/// Training prompts end inside the pause between two words. A prompt that stops on speech makes
/// the model continue that utterance, and one that ends on a long silence delays the onset. The
/// trailing silence (20 ms frames more than `floor_db` below the loudest one) is cut, the last
/// `fade_sec` of what remains is faded out, and `pause_sec` of zeros is appended.
pub(crate) fn end_on_pause(wav: &[f32], sample_rate: usize) -> Vec<f32> {
    let (pause_sec, fade_sec, floor_db) = (0.08, 0.02, 35.0f32);
    let frame = ((0.02 * sample_rate as f64) as usize).max(1);
    let n = wav.len() / frame;
    if n == 0 {
        return wav.to_vec();
    }
    let db: Vec<f32> = wav[..n * frame]
        .chunks_exact(frame)
        .map(|chunk| {
            let rms = (chunk.iter().map(|v| v * v).sum::<f32>() / frame as f32).sqrt();
            20.0 * (rms + 1e-12).log10()
        })
        .collect();
    let max_db = db.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let last_loud = db.iter().rposition(|&d| d > max_db - floor_db).unwrap_or(0);
    let end = (last_loud + 1) * frame;
    let mut out = wav[..end].to_vec();
    let fade = ((fade_sec * sample_rate as f64) as usize).min(end);
    for i in 0..fade {
        let gain = if fade == 1 {
            1.0
        } else {
            1.0 - i as f32 / (fade - 1) as f32
        };
        out[end - fade + i] *= gain;
    }
    out.extend(std::iter::repeat_n(
        0.0,
        (pause_sec * sample_rate as f64) as usize,
    ));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn end_on_pause_trims_silence_and_appends_a_pause() {
        let sr = 1000;
        let mut wav = vec![0.5f32; 500];
        wav.extend(vec![0.0f32; 500]);
        let out = end_on_pause(&wav, sr);
        assert_eq!(out.len(), 500 + 80);
        assert_eq!(out[0], 0.5);
        assert_eq!(out[499], 0.0);
        assert!(out[500..].iter().all(|&v| v == 0.0));
    }

    #[test]
    fn resampling_keeps_the_duration() {
        let one_second: Vec<f32> = (0..44_100).map(|i| (i as f32 * 0.01).sin()).collect();
        let out = resample(one_second, 44_100, 24_000).unwrap();
        assert!((out.len() as i64 - 24_000).abs() < 1100, "{}", out.len());
        let same = resample(vec![0.5; 10], 24_000, 24_000).unwrap();
        assert_eq!(same, vec![0.5; 10]);
    }
}
