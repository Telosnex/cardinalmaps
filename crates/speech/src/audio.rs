//! Preparing a recording to clone a voice from: resampled to the model's rate as
//! `ptts::audio::resample` does, cut to end on a pause as Kyutai's `end_on_pause` does
//! (`rust/src/audio.rs`, from `pocket_tts/data/audio_utils.py`), then levelled for playback.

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

/// Measure gain after trimming and fading so a discarded peak cannot limit the
/// gain of the speech that reaches the encoder.
pub(crate) fn prepare_prompt(wav: &[f32], sample_rate: usize) -> Vec<f32> {
    let mut prompt = end_on_pause(wav, sample_rate);
    level(&mut prompt, sample_rate);
    prompt
}

/// The loudness of speech a recording is brought to before a voice is cloned from it, in dBFS:
/// about that of the recordings of Kyutai's built-in voices, most of which measure −17 to −19.
/// The model speaks about as loud as the recording it was given (12 dB quieter in, 14 dB quieter
/// out), so a recording made quietly would make a voice too quiet to hear over the road.
const SPEECH_DBFS: f32 = -18.5;
/// The loudest a sample may be once levelled, in dBFS, so that nothing clips.
const PEAK_DBFS: f32 = -1.0;
/// The most a recording is raised, in dB, so that one of near silence isn't made loud noise.
const MAX_GAIN_DB: f32 = 30.0;
/// Speech, for measuring it: the 20 ms frames within this many dB of the loudest.
const SPEECH_RANGE_DB: f32 = 30.0;

/// `wav` scaled so that its speech is [`SPEECH_DBFS`] loud, as far as [`PEAK_DBFS`] and
/// [`MAX_GAIN_DB`] allow: quiet recordings are raised and loud ones lowered. Speech is measured
/// over its loud frames only, so pauses don't count towards it. One gain for the whole
/// recording, so its own rise and fall are kept.
fn level(wav: &mut [f32], sample_rate: usize) {
    let peak = wav.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    if peak == 0.0 {
        return;
    }
    let frame = ((0.02 * sample_rate as f64) as usize).max(1);
    let mut energies: Vec<f32> = wav
        .chunks_exact(frame)
        .map(|chunk| chunk.iter().map(|v| v * v).sum::<f32>() / frame as f32)
        .collect();
    if energies.is_empty() {
        energies.push(wav.iter().map(|v| v * v).sum::<f32>() / wav.len() as f32);
    }
    let loudest = energies.iter().copied().fold(0.0f32, f32::max);
    let floor = loudest * 10f32.powf(-SPEECH_RANGE_DB / 10.0);
    let speech: Vec<f32> = energies.into_iter().filter(|&e| e >= floor).collect();
    let speech_db = 10.0 * (speech.iter().sum::<f32>() / speech.len() as f32).log10();
    let peak_db = 20.0 * peak.log10();
    let gain_db = (SPEECH_DBFS - speech_db)
        .min(PEAK_DBFS - peak_db)
        .min(MAX_GAIN_DB);
    let gain = 10f32.powf(gain_db / 20.0);
    for v in wav.iter_mut() {
        *v *= gain;
    }
}

/// End a voice prompt on exactly `pause_sec` of silence.
///
/// Training prompts end inside the pause between two words. A prompt that stops on speech makes
/// the model continue that utterance, and one that ends on a long silence delays the onset. The
/// trailing silence (20 ms frames more than `floor_db` below the loudest one) is cut, the last
/// `fade_sec` of what remains is faded out, and `pause_sec` of zeros is appended.
fn end_on_pause(wav: &[f32], sample_rate: usize) -> Vec<f32> {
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

    /// The loudness of the speech in `wav` as [`level`] measures it, and its peak, in dBFS.
    fn loudness(wav: &[f32], sample_rate: usize) -> (f32, f32) {
        let frame = sample_rate / 50;
        let energies: Vec<f32> = wav
            .chunks_exact(frame)
            .map(|c| c.iter().map(|v| v * v).sum::<f32>() / frame as f32)
            .collect();
        let loudest = energies.iter().copied().fold(0.0f32, f32::max);
        let speech: Vec<f32> = energies
            .into_iter()
            .filter(|&e| e >= loudest / 1000.0)
            .collect();
        let peak = wav.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        (
            10.0 * (speech.iter().sum::<f32>() / speech.len() as f32).log10(),
            20.0 * peak.log10(),
        )
    }

    /// One second of a tone at `amplitude`, then one second of silence: speech and a pause.
    fn take(amplitude: f32, sample_rate: usize) -> Vec<f32> {
        let mut wav: Vec<f32> = (0..sample_rate)
            .map(|i| amplitude * (i as f32 * 0.07).sin())
            .collect();
        wav.extend(vec![0.0; sample_rate]);
        wav
    }

    #[test]
    fn quiet_and_loud_recordings_are_levelled_alike_and_pauses_dont_count() {
        let sr = 24_000;
        for amplitude in [0.01, 0.05, 0.9] {
            let mut wav = take(amplitude, sr);
            level(&mut wav, sr);
            let (speech, peak) = loudness(&wav, sr);
            assert!(
                (speech - SPEECH_DBFS).abs() < 0.05,
                "{amplitude}: {speech} dBFS"
            );
            assert!(peak <= PEAK_DBFS + 1e-3, "{amplitude}: peak {peak}");
            assert!(wav[sr..].iter().all(|&v| v == 0.0));
        }
    }

    #[test]
    fn levelling_never_clips() {
        let sr = 24_000;
        // Quiet speech with one click near full scale: raised only as far as the click allows.
        let mut wav = take(0.01, sr);
        wav[100] = 0.8;
        level(&mut wav, sr);
        let (speech, peak) = loudness(&wav, sr);
        assert!((peak - PEAK_DBFS).abs() < 1e-3, "peak {peak}");
        assert!(speech < SPEECH_DBFS, "{speech}");
    }

    #[test]
    fn near_silence_is_raised_at_most_30_db_and_silence_not_at_all() {
        let sr = 24_000;
        let quiet = take(0.0001, sr);
        let mut wav = quiet.clone();
        level(&mut wav, sr);
        let raised = 20.0 * (wav[sr / 4] / quiet[sr / 4]).log10();
        assert!((raised - MAX_GAIN_DB).abs() < 1e-3, "{raised} dB");

        let mut silence = vec![0.0f32; sr];
        level(&mut silence, sr);
        assert!(silence.iter().all(|&v| v == 0.0));
        let mut short = vec![0.01f32; 10];
        level(&mut short, sr);
        assert!(short.iter().all(|v| v.is_finite()));
        level(&mut [], sr);
    }

    #[test]
    fn discarded_clicks_do_not_limit_the_gain_of_quiet_speech() {
        let sr = 24_000;
        let mut wav = take(0.01, sr);
        wav.truncate(sr);
        let clean = prepare_prompt(&wav, sr);

        // The fade zeros the last sample. The following partial frame is dropped.
        wav[sr - 1] = 0.9;
        wav.extend([0.9; 120]);
        let with_click = prepare_prompt(&wav, sr);
        let (speech, _) = loudness(&with_click, sr);
        assert!((speech - SPEECH_DBFS).abs() < 0.05, "{speech} dBFS");
        assert!(with_click == clean);
    }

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
