//! Speaking faster or slower, and higher or lower, than the model does. The audio is
//! time-stretched at the same pitch (WSOLA, with the `wsola` crate), then, for another pitch,
//! resampled (with `rubato`'s sinc resampler), as it streams.
//!
//! A pitch of `p` semitones is a factor `r = 2^(p/12)`. The stretcher changes the tempo by
//! `speed / r` and keeps the pitch. Resampling by `r` then makes the audio `r` times shorter
//! and `r` times higher. The result lasts `1 / speed` as long as the model's audio, at `r`
//! times its pitch. At speed 1 and pitch 0 the audio is untouched, and at pitch 0 nothing is
//! resampled.

use crate::config::SAMPLE_RATE;
use crate::{Error, Result};
use rubato::{
    Resampler, SincFixedIn, SincInterpolationParameters, SincInterpolationType, WindowFunction,
};
use std::num::{NonZeroU16, NonZeroU32};
use std::ops::ControlFlow;
use wsola::TimeStretch;

/// The slowest speed, as a factor of the model's: slower is clamped to it.
pub const MIN_SPEED: f32 = 0.8;
/// The fastest speed: faster is clamped to it. On the slowest phone tried, synthesis runs
/// about 2.5 times faster than real time at speed 1, but at 2 it is only 1.14 times faster
/// than playback, so any hitch would stall the audio. 1.6 leaves room for one.
pub const MAX_SPEED: f32 = 1.6;
/// The speed the app speaks at unless the user picks another. A speed that is not a number
/// is taken as this one.
pub const DEFAULT_SPEED: f32 = 1.1;

/// The lowest pitch, in semitones from the voice's own: lower is clamped to it.
pub const MIN_PITCH: f32 = -6.0;
/// The highest pitch: higher is clamped to it.
pub const MAX_PITCH: f32 = 6.0;
/// The pitch the app speaks at unless the user picks another: the voice's own. A pitch that
/// is not a number is taken as this one.
pub const DEFAULT_PITCH: f32 = 0.0;

/// `speed` within [`MIN_SPEED`] and [`MAX_SPEED`], or [`DEFAULT_SPEED`] if it is not a number.
pub(crate) fn clamp_speed(speed: f32) -> f32 {
    if speed.is_nan() {
        DEFAULT_SPEED
    } else {
        speed.clamp(MIN_SPEED, MAX_SPEED)
    }
}

/// `pitch` within [`MIN_PITCH`] and [`MAX_PITCH`], or [`DEFAULT_PITCH`] if it is not a number.
pub(crate) fn clamp_pitch(pitch: f32) -> f32 {
    if pitch.is_nan() {
        DEFAULT_PITCH
    } else {
        pitch.clamp(MIN_PITCH, MAX_PITCH)
    }
}

/// The factor of frequency `semitones` make.
fn pitch_factor(semitones: f32) -> f64 {
    2f64.powf(f64::from(semitones) / 12.0)
}

/// The tempo the stretcher runs at for `speed` and `pitch` (clamped): `speed / r`, from 0.57
/// (slowest and highest) to 2.26 (fastest and lowest), within the stretcher's 0.25 to 4.
fn tempo(speed: f32, pitch: f32) -> f32 {
    (f64::from(speed) / pitch_factor(pitch)) as f32
}

/// The stretcher's windows, for speech at 24 kHz: a 15 ms hop (frames of 30 ms) and a search
/// of 12 ms either way, the crate's defaults. A frame holds two periods of a voice down to
/// 67 Hz, and the search spans a whole period down to 83 Hz: the built-in voices tried, alba
/// and peter_yearsley, speak at 110-160 Hz and 72-130 Hz.
///
/// Tried on both at tempos from 0.57 to 2.83 against 10/8, 20/15 and 15/6 ms (hop/search),
/// measuring how periodic the voiced frames stay (rough joins lower it) and how closely the
/// loudness follows the input's in time: shorter hops and searches follow the loudness more
/// closely, longer ones keep the voice smoother. At 1.2, about the default speed, 15/12 kept
/// the input's periodicity where 10/8 and 15/6 lost 0.013 of it, and followed the loudness
/// nearly as closely (a correlation of 0.93 against 0.97). At 2 it lost 0.045 against 10/8's
/// 0.056, and 20/15 smeared the loudness most (0.67 at 2.83 against 0.80). It costs 2 to
/// 10 ms of a desktop core per second of the model's audio, 15/6 about half.
const STRETCH: wsola::Config = wsola::Config {
    hop_ms: 15.0,
    search_ms: 12.0,
};

/// Input to the resampler at a time: 10.7 ms. Smaller holds back less audio, larger takes
/// fewer calls; either way each decoded frame (80 ms) fills several.
const RESAMPLE_CHUNK: usize = 256;

/// Runs `speak`, which speaks an utterance through the callback it's given and returns once
/// it is spoken or the callback broke, and hands its audio to `on_audio` at `speed` and
/// `pitch` (clamped), as it comes: once for each time `speak` calls back with audio, and once
/// more with the last of it after `speak` returns, unless `on_audio` broke.
///
/// At speed 1 and pitch 0, `speak` calls `on_audio` itself.
pub(crate) fn deliver(
    speed: f32,
    pitch: f32,
    on_audio: &mut dyn FnMut(&[f32]) -> ControlFlow<()>,
    speak: impl FnOnce(&mut dyn FnMut(&[f32]) -> ControlFlow<()>) -> Result<ControlFlow<()>>,
) -> Result<()> {
    let Some(mut shaper) = Shaper::new(speed, pitch)? else {
        return speak(on_audio).map(drop);
    };
    let mut failed = None;
    let flow = speak(&mut |pcm| match shaper.push(pcm) {
        // The stretcher waits for more input: the next frame's audio brings it.
        Ok([]) => ControlFlow::Continue(()),
        Ok(shaped) => on_audio(shaped),
        Err(e) => {
            failed = Some(e);
            ControlFlow::Break(())
        }
    })?;
    if let Some(e) = failed {
        return Err(e);
    }
    if flow.is_continue() {
        let tail = shaper.finish()?;
        if !tail.is_empty() {
            // The end either way.
            let _ = on_audio(tail);
        }
    }
    Ok(())
}

/// An utterance's audio on its way to the callback: the stretcher, and the resampler unless
/// the pitch is the voice's own. One for the whole utterance, so that its chunks join as the
/// model's audio does.
pub(crate) struct Shaper {
    stretch: TimeStretch,
    /// What the stretcher is pulled into: whole hops, as it needs.
    pulled: Box<[f32]>,
    /// The stretcher's output for the audio last pushed.
    stretched: Vec<f32>,
    repitch: Option<Repitch>,
}

impl Shaper {
    /// The shaper for `speed` and `pitch`, clamped, or `None` at speed 1 and pitch 0.
    pub(crate) fn new(speed: f32, pitch: f32) -> Result<Option<Shaper>> {
        let (speed, pitch) = (clamp_speed(speed), clamp_pitch(pitch));
        if speed == 1.0 && pitch == 0.0 {
            return Ok(None);
        }
        let rate = NonZeroU32::new(SAMPLE_RATE).expect("the sample rate is not 0");
        let mut stretch = TimeStretch::with_config(rate, NonZeroU16::MIN, STRETCH)
            .map_err(|e| Error::Runtime(format!("cannot change the speed: {e}")))?;
        stretch.set_tempo(tempo(speed, pitch));
        // 16 hops at a time: more than a decoded frame (1920 samples) makes at the slowest.
        let pulled = vec![0.0; stretch.min_output_buff_size() * 16].into_boxed_slice();
        let repitch = if pitch == 0.0 {
            None
        } else {
            Some(Repitch::new(pitch_factor(pitch))?)
        };
        Ok(Some(Shaper {
            stretch,
            pulled,
            stretched: Vec::new(),
            repitch,
        }))
    }

    /// The audio `pcm` and what came before it make ready: possibly none, as the stretcher
    /// looks ahead.
    pub(crate) fn push(&mut self, pcm: &[f32]) -> Result<&[f32]> {
        self.stretch.push(pcm);
        self.pull();
        match &mut self.repitch {
            None => Ok(&self.stretched),
            Some(repitch) => repitch.push(&self.stretched),
        }
    }

    /// The rest of the audio, once there is no more to push.
    pub(crate) fn finish(&mut self) -> Result<&[f32]> {
        self.stretch.set_draining();
        self.pull();
        match &mut self.repitch {
            None => Ok(&self.stretched),
            Some(repitch) => repitch.finish(&self.stretched),
        }
    }

    /// Everything the stretcher can give, into `stretched`. It fails only for want of input
    /// (the buffer is whole hops), and after draining, once it has reset.
    fn pull(&mut self) {
        self.stretched.clear();
        while let Ok(n) = self.stretch.pull(&mut self.pulled)
            && n > 0
        {
            self.stretched.extend_from_slice(&self.pulled[..n]);
        }
    }
}

/// The resampler that changes the pitch by `factor` and the length by its inverse, streaming:
/// it takes whole chunks and keeps the rest for the next call. Its output starts with the
/// input (rubato starts the filter half its length before the first sample), and the end is
/// brought out by silence after it.
struct Repitch {
    resampler: SincFixedIn<f32>,
    factor: f64,
    /// Input that does not fill a chunk yet.
    pending: Vec<f32>,
    out: Vec<Vec<f32>>,
    /// The output for the input last pushed.
    shaped: Vec<f32>,
    /// Input samples taken, and output samples given, over the utterance.
    taken: usize,
    given: usize,
}

impl Repitch {
    fn new(factor: f64) -> Result<Repitch> {
        // A filter of 128 taps, with the cutoff rubato reckons for its length and window, at
        // 128 sub-sample positions interpolated cubically: more than speech from a phone's
        // speaker needs, for some 3 ms of a desktop core per second.
        let (sinc_len, window) = (128, WindowFunction::BlackmanHarris2);
        let parameters = SincInterpolationParameters {
            sinc_len,
            f_cutoff: rubato::calculate_cutoff(sinc_len, window),
            oversampling_factor: 128,
            interpolation: SincInterpolationType::Cubic,
            window,
        };
        let resampler = SincFixedIn::new(1.0 / factor, 1.0, parameters, RESAMPLE_CHUNK, 1)
            .map_err(|e| Error::Runtime(format!("cannot change the pitch: {e}")))?;
        Ok(Repitch {
            out: resampler.output_buffer_allocate(true),
            resampler,
            factor,
            pending: Vec::new(),
            shaped: Vec::new(),
            taken: 0,
            given: 0,
        })
    }

    fn push(&mut self, input: &[f32]) -> Result<&[f32]> {
        self.shaped.clear();
        self.taken += input.len();
        self.resample(input)?;
        self.given += self.shaped.len();
        Ok(&self.shaped)
    }

    /// `input`, the last, and the rest: as many samples in all as the input's length over the
    /// factor, rounded.
    fn finish(&mut self, input: &[f32]) -> Result<&[f32]> {
        self.shaped.clear();
        self.taken += input.len();
        self.resample(input)?;
        let total = (self.taken as f64 / self.factor).round() as usize;
        // Silence after the end brings out what did not fill a chunk and what the filter holds
        // back (under a chunk): a chunk of it, or two. Bounded all the same.
        for _ in 0..8 {
            if self.given + self.shaped.len() >= total {
                break;
            }
            let pad = RESAMPLE_CHUNK - self.pending.len();
            self.resample(&vec![0.0; pad])?;
        }
        self.shaped.truncate(total.saturating_sub(self.given));
        self.given += self.shaped.len();
        Ok(&self.shaped)
    }

    /// Resamples the whole chunks `input` completes, adding to `shaped`.
    fn resample(&mut self, input: &[f32]) -> Result<()> {
        self.pending.extend_from_slice(input);
        let mut used = 0;
        while self.pending.len() - used >= RESAMPLE_CHUNK {
            let chunk = &self.pending[used..used + RESAMPLE_CHUNK];
            let (_, made) = self
                .resampler
                .process_into_buffer(&[chunk], &mut self.out, None)
                .map_err(|e| Error::Runtime(format!("cannot change the pitch: {e}")))?;
            used += RESAMPLE_CHUNK;
            self.shaped.extend_from_slice(&self.out[0][..made]);
        }
        self.pending.drain(..used);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f64 = SAMPLE_RATE as f64;
    /// What the decoder hands over at a time: one 80 ms frame.
    const FRAME: usize = 1920;

    fn tone(hz: f64, seconds: f64) -> Vec<f32> {
        let n = (seconds * RATE) as usize;
        (0..n)
            .map(|i| (0.5 * (std::f64::consts::TAU * hz * i as f64 / RATE).sin()) as f32)
            .collect()
    }

    /// Something like speech: a voice at 110 Hz with ten harmonics, its pitch gliding, in
    /// syllables four times a second, and bursts of noise between them.
    fn speechlike(seconds: f64) -> Vec<f32> {
        let n = (seconds * RATE) as usize;
        let mut noise = 0x2545_f491_4f6c_dd1du64;
        let mut phase = 0.0f64;
        (0..n)
            .map(|i| {
                let t = i as f64 / RATE;
                phase += std::f64::consts::TAU * 110.0 * (1.0 + 0.2 * (t * 1.3).sin()) / RATE;
                let syllable = (std::f64::consts::PI * 4.0 * t).sin().max(0.0);
                let voice: f64 = (1..=10).map(|h| (h as f64 * phase).sin() / h as f64).sum();
                noise ^= noise << 13;
                noise ^= noise >> 7;
                noise ^= noise << 17;
                let burst = if syllable < 0.1 {
                    (noise as f64 / u64::MAX as f64 - 0.5) * 0.3
                } else {
                    0.0
                };
                (0.25 * syllable * voice + burst) as f32
            })
            .collect()
    }

    /// What [`deliver`] hands over for `input` given a frame at a time, and in how many calls.
    fn delivered(input: &[f32], speed: f32, pitch: f32) -> (Vec<f32>, usize) {
        let (mut out, mut calls) = (Vec::new(), 0);
        deliver(
            speed,
            pitch,
            &mut |pcm| {
                out.extend_from_slice(pcm);
                calls += 1;
                ControlFlow::Continue(())
            },
            |on_audio| {
                for frame in input.chunks(FRAME) {
                    if on_audio(frame).is_break() {
                        return Ok(ControlFlow::Break(()));
                    }
                }
                Ok(ControlFlow::Continue(()))
            },
        )
        .unwrap();
        (out, calls)
    }

    /// The frequency of the strongest component of `samples` between 50 Hz and 3 kHz, from the
    /// spectrum of its middle half second, Hann-windowed (by Goertzel's recurrence): scanned
    /// in 5 Hz steps, then in tenths of a hertz around the best.
    fn dominant_frequency(samples: &[f32]) -> f64 {
        let n = (RATE / 2.0) as usize;
        let windowed: Vec<f64> = samples[(samples.len() - n) / 2..][..n]
            .iter()
            .enumerate()
            .map(|(i, &s)| {
                s as f64 * (0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / n as f64).cos())
            })
            .collect();
        let power = |hz: f64| {
            let coefficient = 2.0 * (std::f64::consts::TAU * hz / RATE).cos();
            let (mut s1, mut s2) = (0.0, 0.0);
            for &x in &windowed {
                (s1, s2) = (x + coefficient * s1 - s2, s1);
            }
            s1 * s1 + s2 * s2 - coefficient * s1 * s2
        };
        let best = |candidates: &mut dyn Iterator<Item = f64>| {
            candidates
                .map(|hz| (hz, power(hz)))
                .fold((0.0, f64::MIN), |a, b| if b.1 > a.1 { b } else { a })
                .0
        };
        let coarse = best(&mut (10..=600).map(|i| i as f64 * 5.0));
        best(&mut (-50..=50).map(|i| coarse + i as f64 / 10.0))
    }

    fn peak(samples: &[f32]) -> f32 {
        samples.iter().fold(0.0, |a, s| a.max(s.abs()))
    }

    #[test]
    fn the_range_is_clamped() {
        assert_eq!(clamp_speed(0.5), MIN_SPEED);
        assert_eq!(clamp_speed(3.0), MAX_SPEED);
        assert_eq!(clamp_speed(f32::INFINITY), MAX_SPEED);
        assert_eq!(clamp_speed(f32::NEG_INFINITY), MIN_SPEED);
        assert_eq!(clamp_speed(f32::NAN), DEFAULT_SPEED);
        assert_eq!(clamp_speed(1.5), 1.5);
        assert_eq!(clamp_pitch(-12.0), MIN_PITCH);
        assert_eq!(clamp_pitch(f32::INFINITY), MAX_PITCH);
        assert_eq!(clamp_pitch(f32::NAN), DEFAULT_PITCH);
        assert_eq!(clamp_pitch(-2.5), -2.5);
        assert!((MIN_SPEED..=MAX_SPEED).contains(&DEFAULT_SPEED));
        assert!((MIN_PITCH..=MAX_PITCH).contains(&DEFAULT_PITCH));

        // Out of range is as fast as the range allows, and no speed or pitch is an error.
        let input = tone(220.0, 2.0);
        assert_eq!(
            delivered(&input, 9.0, 0.0),
            delivered(&input, MAX_SPEED, 0.0)
        );
        assert_eq!(
            delivered(&input, 1.5, -40.0),
            delivered(&input, 1.5, MIN_PITCH)
        );
        assert_eq!(
            delivered(&input, f32::NAN, f32::NAN),
            delivered(&input, DEFAULT_SPEED, DEFAULT_PITCH)
        );
    }

    #[test]
    fn the_tempo_stays_within_the_stretchers_range() {
        for (speed, pitch) in [
            (MIN_SPEED, MIN_PITCH),
            (MIN_SPEED, MAX_PITCH),
            (MAX_SPEED, MIN_PITCH),
            (MAX_SPEED, MAX_PITCH),
        ] {
            let tempo = tempo(speed, pitch);
            assert!(
                (wsola::MIN_TEMPO..=wsola::MAX_TEMPO).contains(&tempo),
                "{tempo} at {speed}x, {pitch} semitones"
            );
        }
        assert!((tempo(MAX_SPEED, MIN_PITCH) - 1.6 * 2f32.sqrt()).abs() < 1e-5);
        assert!((tempo(MIN_SPEED, MAX_PITCH) - 0.8 / 2f32.sqrt()).abs() < 1e-5);
    }

    #[test]
    fn speed_1_and_pitch_0_hand_over_the_audio_untouched() {
        assert!(Shaper::new(1.0, 0.0).unwrap().is_none());
        assert!(Shaper::new(1.0, -0.0).unwrap().is_none());
        assert!(Shaper::new(1.0, 1.0).unwrap().is_some());
        assert!(Shaper::new(1.2, 0.0).unwrap().is_some());

        // The very slices, one call for each, and nothing after.
        let input = speechlike(1.0);
        let frames: Vec<&[f32]> = input.chunks(FRAME).collect();
        let mut handed = Vec::new();
        deliver(
            1.0,
            0.0,
            &mut |pcm| {
                handed.push((pcm.as_ptr(), pcm.len()));
                ControlFlow::Continue(())
            },
            |on_audio| {
                for frame in &frames {
                    let _ = on_audio(frame);
                }
                Ok(ControlFlow::Continue(()))
            },
        )
        .unwrap();
        let given: Vec<_> = frames.iter().map(|f| (f.as_ptr(), f.len())).collect();
        assert_eq!(handed, given);
    }

    /// The length is the input's over the speed, give or take what the stretcher's frames
    /// make of the ends: it starts on a whole frame, and its last frame starts up to an
    /// analysis hop (up to 2.26 hops of 15 ms) before the input ends: 60 ms at most, and
    /// under 25 ms here. The pitch is kept, or moved by the factor, to within 0.3% (a
    /// twentieth of a semitone; under 0.06% here, the scan's resolution): the stretcher copies
    /// the input's waveform, joined where it matches best, and the resampler's ratio is exact.
    #[test]
    fn the_length_follows_the_speed_and_the_frequency_the_pitch() {
        let hz = 220.0;
        let input = tone(hz, 2.0);
        let corners = [MIN_SPEED, 1.0, DEFAULT_SPEED, MAX_SPEED]
            .into_iter()
            .flat_map(|speed| [MIN_PITCH, 0.0, MAX_PITCH].map(|pitch| (speed, pitch)));
        for (speed, pitch) in corners.chain([(1.5, -3.0), (1.5, 3.0)]) {
            let (out, _) = delivered(&input, speed, pitch);
            let expected = input.len() as f64 / speed as f64;
            let off = (out.len() as f64 - expected) / RATE;
            let factor = pitch_factor(pitch);
            let measured = dominant_frequency(&out);
            let error = measured / (hz * factor) - 1.0;
            eprintln!(
                "{speed}x {pitch:+}: {:+.1} ms, {measured:.2} Hz ({error:+.5})",
                off * 1e3
            );
            assert!(
                off.abs() < 0.06,
                "{speed}x {pitch}: {} samples, not {expected:.0}",
                out.len()
            );
            assert!(
                error.abs() < 0.003,
                "{speed}x {pitch}: {measured:.1} Hz, not {:.1}",
                hz * factor
            );
            assert!(out.iter().all(|s| s.is_finite()), "{speed}x {pitch}");
        }
    }

    /// Overlapping frames of the same waveform add up to it, and the resampler's filter rings
    /// little: the peak stays within 5% of the input's, on a signal with onsets and noise.
    #[test]
    fn the_level_is_kept() {
        let input = speechlike(3.0);
        let input_peak = peak(&input);
        for (speed, pitch) in [
            (MIN_SPEED, 0.0),
            (DEFAULT_SPEED, 0.0),
            (MAX_SPEED, 0.0),
            (MIN_SPEED, MAX_PITCH),
            (MAX_SPEED, MIN_PITCH),
            (1.0, MAX_PITCH),
            (1.0, MIN_PITCH),
        ] {
            let (out, _) = delivered(&input, speed, pitch);
            assert!(out.iter().all(|s| s.is_finite()), "{speed}x {pitch}");
            let out_peak = peak(&out);
            assert!(
                out_peak < input_peak * 1.05,
                "{speed}x {pitch}: peak {out_peak}, the input's {input_peak}"
            );
            // And it is not lost either: the stretched audio is as loud.
            let rms = |s: &[f32]| (s.iter().map(|v| v * v).sum::<f32>() / s.len() as f32).sqrt();
            let ratio = rms(&out) / rms(&input);
            assert!(
                (0.85..1.15).contains(&ratio),
                "{speed}x {pitch}: rms x{ratio}"
            );
        }
    }

    /// The audio comes as the input does: a call for each decoded frame from the first, each
    /// before the next frame is decoded, and one with the rest at the end. The first frame
    /// alone is enough for the first audio, at every speed and pitch.
    #[test]
    fn audio_streams_from_the_first_frame() {
        let input = speechlike(2.0);
        for (speed, pitch) in [
            (DEFAULT_SPEED, 0.0),
            (MAX_SPEED, 0.0),
            (MAX_SPEED, MIN_PITCH),
            (MIN_SPEED, MAX_PITCH),
            (1.0, MAX_PITCH),
        ] {
            // (frames given so far, samples handed over) at each call; past the end, MAX.
            let given = std::cell::Cell::new(0);
            let mut calls: Vec<(usize, usize)> = Vec::new();
            deliver(
                speed,
                pitch,
                &mut |pcm| {
                    calls.push((given.get(), pcm.len()));
                    ControlFlow::Continue(())
                },
                |on_audio| {
                    for frame in input.chunks(FRAME) {
                        given.set(given.get() + 1);
                        let _ = on_audio(frame);
                    }
                    given.set(usize::MAX);
                    Ok(ControlFlow::Continue(()))
                },
            )
            .unwrap();
            let frames = input.len().div_ceil(FRAME);
            let frames_given: Vec<usize> = calls.iter().map(|c| c.0).collect();
            let mut expected: Vec<usize> = (1..=frames).collect();
            expected.push(usize::MAX);
            assert_eq!(frames_given, expected, "{speed}x {pitch}");
            assert!(calls.iter().all(|c| c.1 > 0), "{speed}x {pitch}: {calls:?}");
        }
    }

    /// How far behind its input the output runs, given 2 ms at a time: the input taken when
    /// the first audio comes, and at most, the input taken less what the output given covers
    /// (its length times the speed), both in ms of the model's audio. Also how much audio the
    /// decoder's first frame brings, in ms as heard, and the time taken per second of input.
    fn latency(speed: f32, pitch: f32) -> (f64, f64, f64, std::time::Duration) {
        let input = speechlike(3.0);
        let mut shaper = Shaper::new(speed, pitch).unwrap().unwrap();
        let (mut taken, mut given, mut first, mut most) = (0, 0, None, 0.0f64);
        let start = std::time::Instant::now();
        for piece in input.chunks(48) {
            taken += piece.len();
            given += shaper.push(piece).unwrap().len();
            if given > 0 {
                first.get_or_insert(taken);
            }
            most = most.max(taken as f64 - given as f64 * speed as f64);
        }
        let per_second = start.elapsed().div_f64(input.len() as f64 / RATE);
        let mut shaper = Shaper::new(speed, pitch).unwrap().unwrap();
        let first_frame = shaper.push(&input[..FRAME]).unwrap().len();
        let ms = |samples: f64| samples * 1000.0 / RATE;
        (
            ms(first.unwrap() as f64),
            ms(most),
            ms(first_frame as f64),
            per_second,
        )
    }

    /// The stretcher starts once it has a frame (30 ms), and then looks a frame and a search
    /// ahead of where it reads, less the half frame it holds back to overlap: 40 ms. The
    /// resampler holds back up to a chunk and its filter's reach, of the stretched audio,
    /// which at the fastest tempo (1.6x, -6 semitones) is up to 30 ms more of the model's.
    /// Both are under the 80 ms of the decoder's first frame, which always brings audio.
    #[test]
    fn the_output_lags_its_input_by_the_windows() {
        for (speed, pitch) in [
            (DEFAULT_SPEED, 0.0),
            (MAX_SPEED, 0.0),
            (MIN_SPEED, 0.0),
            (DEFAULT_SPEED, MIN_PITCH),
            (DEFAULT_SPEED, MAX_PITCH),
            (MAX_SPEED, MIN_PITCH),
            (MIN_SPEED, MAX_PITCH),
            (1.0, MAX_PITCH),
        ] {
            let (first, most, first_frame, cost) = latency(speed, pitch);
            eprintln!(
                "{speed}x {pitch:+}: first audio after {first:.1} ms, lag at most {most:.1} ms, \
                 the first frame brings {first_frame:.1} ms, {cost:?} per second"
            );
            let bound = if pitch == 0.0 { 45.0 } else { 85.0 };
            assert!(
                first <= 30.0 && most < bound,
                "{speed}x {pitch}: {first} {most}"
            );
            assert!(first_frame > 0.0);
        }
    }

    /// When the callback breaks, nothing more is asked of the input and nothing more is
    /// handed over: no tail.
    #[test]
    fn a_break_stops_at_once() {
        let input = speechlike(3.0);
        for (speed, pitch) in [(MAX_SPEED, 0.0), (MIN_SPEED, MAX_PITCH), (1.0, MIN_PITCH)] {
            let (mut calls, mut frames) = (0, 0);
            deliver(
                speed,
                pitch,
                &mut |_| {
                    calls += 1;
                    if calls == 3 {
                        ControlFlow::Break(())
                    } else {
                        ControlFlow::Continue(())
                    }
                },
                |on_audio| {
                    for frame in input.chunks(FRAME) {
                        frames += 1;
                        if on_audio(frame).is_break() {
                            return Ok(ControlFlow::Break(()));
                        }
                    }
                    Ok(ControlFlow::Continue(()))
                },
            )
            .unwrap();
            assert_eq!((calls, frames), (3, 3), "{speed}x {pitch}");
        }
    }

    /// The resampler's output is aligned with its input, and as long as it over the factor:
    /// an impulse lands where its time over the factor says.
    #[test]
    fn the_resampler_keeps_time() {
        for pitch in [MIN_PITCH, -1.0, 4.0, MAX_PITCH] {
            let factor = pitch_factor(pitch);
            let mut repitch = Repitch::new(factor).unwrap();
            let mut input = vec![0.0f32; 4000];
            input[1000] = 1.0;
            let mut out = repitch.push(&input[..1500]).unwrap().to_vec();
            out.extend_from_slice(repitch.finish(&input[1500..]).unwrap());
            assert_eq!(out.len(), (4000.0 / factor).round() as usize, "{pitch}");
            let at = (0..out.len())
                .max_by(|&a, &b| out[a].abs().total_cmp(&out[b].abs()))
                .unwrap();
            let expected = 1000.0 / factor;
            assert!(
                (at as f64 - expected).abs() <= 1.0,
                "{pitch}: at {at}, not {expected:.1}"
            );
        }
    }
}
