//! Navigation sounds that don't need a speech model.

use std::f64::consts::{PI, TAU};

const RATE: u32 = speech::SAMPLE_RATE;

fn samples(ms: usize) -> usize {
    ms * RATE as usize / 1000
}

/// Skip, the two descending wooden knocks played on leaving the route.
/// Returns the sample rate and mono PCM, independent of voice speed and pitch.
pub fn rerouting_earcon() -> (u32, Vec<f32>) {
    let mut pcm = vec![0.0; samples(367)];
    knock(&mut pcm[..samples(205)], 740.0, 0.82);
    knock(&mut pcm[samples(151)..], 494.0, 0.78);
    (RATE, pcm)
}

fn ramp(x: f64) -> f64 {
    0.5 - 0.5 * (PI * x.clamp(0.0, 1.0)).cos()
}

fn knock(out: &mut [f32], hz: f64, level: f64) {
    // Frequency ratio, amplitude and decay in ms. The higher resonances fade
    // quickly after the strike, leaving the fundamental to ring.
    const WOOD: [(f64, f64, f64); 4] = [
        (1.0, 1.0, 141.0),
        (1.51, 0.45, 48.0),
        (2.72, 0.53, 28.0),
        (4.06, 0.24, 16.0),
    ];
    let gain = level * 10.0_f64.powf(-12.1 / 20.0);
    let ms = 1000.0 / f64::from(RATE);
    let end = (out.len() - 1) as f64 * ms;
    let mut phase = 0.0;
    for (i, sample) in out.iter_mut().enumerate() {
        let t = i as f64 * ms;
        // The strike starts slightly sharp and settles over 17 ms.
        phase += TAU / f64::from(RATE) * hz * (1.055 - 0.055 * ramp(t / 17.0));
        let envelope = ramp(t / 4.0) * ramp((end - t) / 77.0);
        let tone: f64 = WOOD
            .iter()
            .map(|(ratio, amplitude, decay)| amplitude * (ratio * phase).sin() * (-t / decay).exp())
            .sum();
        *sample += (gain * envelope * tone) as f32;
    }
}
