//! [`Engine`]: a loaded model, which speaks texts in voices and clones voices from recordings.
//!
//! Speaking follows Kyutai's `rust/src/model.rs` (their port of the Python package's
//! `TTSModel`): the text is split into chunks, and for each the flow LM is prompted with the
//! voice and the chunk's tokens, then steps out one latent per 80 ms frame on a thread of its
//! own while the calling thread decodes the latents with Mimi as they come and hands the audio
//! over. Kyutai decodes on the spawned thread; here the caller's thread does, so the callback
//! runs where it was given and needn't be `Send`.

use crate::audio;
use crate::config::{self, FRAME_RATE, MAX_TOKENS_PER_CHUNK, Model, SAMPLE_RATE, SEED};
use crate::delivery;
use crate::model_file::{self, Part};
use crate::text;
use crate::tokenizer::{SharedTokenizer, Tokenizer};
use crate::voice::{self, StateDims, Voice, VoiceFile};
use crate::{Error, Result};
use ptts::flow_lm::{FlowLMState, NormalRng, StepInput};
use ptts::mimi::{MimiConfig, MimiEncoder};
use ptts::transformer::StreamingTransformerState;
use ptts::tts_model::{TTSConfig, TTSModel, TTSState};
use std::collections::HashMap;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use xn::{CpuDevice, Tensor, Unquantized};

/// The runtime with int8 weights for the flow LM's transformer linears (q8_0 blocks), and f32
/// for the rest, Mimi included.
pub(crate) type Q = xn::quantized::Q80F32;

/// Threads the tensor operations run on, the calling one included: on the dev phone
/// (Snapdragon 680) two were as fast as more.
const THREADS: usize = 2;

/// Kyutai's bound on the frames of a chunk: three tokens a second, and two seconds more.
const TOKENS_PER_SECOND_ESTIMATE: f64 = 3.0;
const GEN_SECONDS_PADDING: f64 = 2.0;
/// The end of speech is ignored on the first frames: before speech starts, the EOS logit of some
/// voices can cross the threshold, and a short text then ends before the word is spoken.
const MIN_FRAMES_BEFORE_EOS: usize = 6;
/// Voices are cloned from at most the first 8 s of a recording; the app asks for about 6 s of
/// speech. The speaker encoder runs on the whole recording at once, with attention over all of
/// its 200 Hz positions, so its time and memory grow faster than the length: on the dev phone
/// (Snapdragon 680), cloning 5.9 s took 4.1 s and a peak of 244 MB, and 10 s took 8.2 s and
/// 559 MB (on a desktop, 20 s peaked at 1.8 GB and 30 s at 3.8 GB). 8 s leaves room for a
/// recording that runs long, and stays clear of the 10 s figures. Built-in voices, cloned on a
/// desktop, take what Kyutai's do (`pack::voice`).
pub(crate) const MAX_CLONE_SECONDS: usize = 8;

/// A model, loaded, with its tokenizer. Loading takes a fraction of a second and the model
/// stays in memory: keep one and reuse it. It can be shared between threads.
pub struct Engine {
    model: Model,
    pub(crate) config: TTSConfig,
    pub(crate) tts: TTSModel<Q>,
    tokenizer: Arc<Tokenizer>,
    /// The file the speaker encoder is read from for each cloning: Kyutai's weights file, which
    /// has it, or the encoder file given to [`Engine::attach_encoder`].
    pub(crate) encoder: Option<PathBuf>,
}

impl Engine {
    /// Loads `model` from its weights (the packed model file, or Kyutai's `model.safetensors`)
    /// and its `tokenizer.json`.
    ///
    /// The packed model file has what speaking needs and not the speaker encoder, which
    /// cloning needs: see [`Engine::attach_encoder`]. Kyutai's file has both.
    ///
    /// The first load also starts the pool of threads the tensor operations run on, for the
    /// whole process.
    pub fn load(model: Model, weights: &Path, tokenizer: &Path) -> Result<Engine> {
        let tokenizer = Arc::new(Tokenizer::load(tokenizer, model)?);
        let config = config::ptts_config(model)?;
        let vb = model_file::open(weights, model, Part::Model)?;
        let tts = guard(|| {
            start_thread_pool();
            TTSModel::<Q>::load(
                &vb,
                Box::new(SharedTokenizer(tokenizer.clone())),
                &config,
                &HashMap::new(),
            )
        })
        .map_err(|reason| Error::InvalidModel {
            path: weights.to_path_buf(),
            reason,
        })?;
        let encoder = has_encoder(&vb, &config).then(|| weights.to_path_buf());
        Ok(Engine {
            model,
            config,
            tts,
            tokenizer,
            encoder,
        })
    }

    /// Load a preview in a Web Worker. The two English models use the
    /// same encoder, so both kinds of clone can condition the small model.
    #[cfg(target_arch = "wasm32")]
    pub fn web_preview(weights: Vec<u8>, tokens: &[u8], samples: &[f32]) -> Result<(Self, Voice)> {
        use xn::nn::VB;
        if samples.is_empty()
            || !samples.len().is_multiple_of(32)
            || samples.len() > 32 * 126
            || samples.iter().any(|v| !v.is_finite() || v.abs() > 1024.)
        {
            return Err(Error::Runtime("invalid speaker latents".into()));
        }
        let model = Model::English18m;
        let config = config::ptts_config(model)?;
        let tokenizer = Arc::new(Tokenizer::from_bytes(
            tokens,
            model,
            Path::new("tokenizer.json"),
        )?);
        let vb = VB::load_gguf_with_key_map(
            std::io::Cursor::new(weights),
            CpuDevice,
            model_file::remap_key,
        )?
        .root();
        let tts = TTSModel::<Q>::load(
            &vb,
            Box::new(SharedTokenizer(tokenizer.clone())),
            &config,
            &HashMap::new(),
        )?;
        let engine = Self {
            model,
            config,
            tts,
            tokenizer,
            encoder: None,
        };
        let latents = Tensor::from_vec(samples.to_vec(), (1, 32, samples.len() / 32), &CpuDevice)?;
        let voice = Voice {
            model,
            state: engine.prompt_voice(&latents)?,
            latents: None,
        };
        Ok((engine, voice))
    }

    /// The model loaded.
    pub fn model(&self) -> Model {
        self.model
    }

    /// Lets the engine clone voices with the speaker encoder at `path`: the encoder file the
    /// pack tool writes beside the model file (or Kyutai's file). The model stays loaded.
    ///
    /// The file is checked here by loading the encoder, which is dropped again: it is read
    /// for each [`Engine::clone_voice`] and dropped after, as it is only needed for the few
    /// seconds a cloning takes, so the file must stay where it is.
    ///
    /// A packed file must name a model with the same encoder. Kyutai's original files
    /// carry no such tag, so matching shapes alone cannot rule out incompatible weights.
    pub fn attach_encoder(&mut self, path: &Path) -> Result<()> {
        if self.tts.speaker_proj().is_none() {
            return Err(Error::CloningUnsupported);
        }
        drop(self.load_encoder(path)?);
        self.encoder = Some(path.to_path_buf());
        Ok(())
    }

    /// Whether [`Engine::clone_voice`] can clone: the weights had the speaker encoder, or an
    /// encoder file was attached.
    pub fn supports_cloning(&self) -> bool {
        self.encoder.is_some() && self.tts.speaker_proj().is_some()
    }

    /// A voice cloned from a recording: mono samples at `sample_rate` Hz, of which the first
    /// 8 seconds are used. A few seconds of clear speech are enough. The recording is levelled
    /// first, so a voice speaks about as loud as the built-in ones however loud it was recorded.
    ///
    /// Without an encoder ([`Engine::supports_cloning`]), [`Error::CloningUnsupported`]. The
    /// encoder is read for each cloning and dropped after; cloning 6 s takes about 250 MB more
    /// memory for a few seconds on a phone (see `MAX_CLONE_SECONDS`).
    pub fn clone_voice(&self, samples: &[f32], sample_rate: u32) -> Result<Voice> {
        self.clone_voice_up_to(samples, sample_rate, MAX_CLONE_SECONDS)
    }

    /// [`Engine::clone_voice`] from at most the first `max_seconds` of the recording.
    pub(crate) fn clone_voice_up_to(
        &self,
        samples: &[f32],
        sample_rate: u32,
        max_seconds: usize,
    ) -> Result<Voice> {
        let Some(encoder) = self.encoder.as_deref().filter(|_| self.supports_cloning()) else {
            return Err(Error::CloningUnsupported);
        };
        if sample_rate == 0 {
            return Err(Error::InvalidAudio("its sample rate is 0".into()));
        }
        if samples.is_empty() {
            return Err(Error::InvalidAudio("it has no samples".into()));
        }
        if samples.iter().any(|s| !s.is_finite()) {
            return Err(Error::InvalidAudio(
                "it has samples that are not numbers".into(),
            ));
        }
        // Cut at the recording's own rate, before resampling, as Kyutai does.
        let keep = samples.len().min(max_seconds * sample_rate as usize);
        // A muted input can return a full recording of zeros. Check only the part we use,
        // before resampling can introduce transients into a constant signal.
        if samples[..keep].iter().all(|&sample| sample == samples[0]) {
            return Err(Error::InvalidAudio("it contains no signal".into()));
        }
        let rate = SAMPLE_RATE as usize;
        let audio = audio::resample(samples[..keep].to_vec(), sample_rate as usize, rate)?;
        let audio = audio::prepare_prompt(&audio, rate);
        let latents = self.encode(encoder, audio)?;
        let state = self.prompt_voice(&latents)?;
        Ok(Voice {
            model: self.model,
            latents: Some(latents),
            state,
        })
    }

    /// Reads a voice written by [`Voice::save`], or a state written by Kyutai's tools, such as
    /// their prebuilt voices. A voice saved as latents has its state rebuilt here by running
    /// the flow LM over them, which took 358 ms on the dev phone for a 6 s voice: load the
    /// voice once and keep it.
    pub fn load_voice(&self, path: &Path) -> Result<Voice> {
        let flow_lm = &self.config.flow_lm;
        let dims = StateDims {
            num_layers: flow_lm.num_layers,
            num_kv_heads: flow_lm.num_kv_heads.unwrap_or(flow_lm.num_heads),
            head_dim: flow_lm.attn_dim.unwrap_or(flow_lm.d_model) / flow_lm.num_heads,
        };
        let invalid = |reason: String| Error::InvalidVoice {
            path: path.to_path_buf(),
            reason,
        };
        match voice::read(path, self.model, &dims)? {
            VoiceFile::Latents(latents) => {
                let Some(proj) = self.tts.speaker_proj() else {
                    return Err(invalid("this model has no speaker projection".into()));
                };
                let (channels, expected) = (latents.dim(1usize)?, proj.weight().dims()[1]);
                if channels != expected {
                    return Err(invalid(format!(
                        "its latents have {channels} channels, the model's {expected}"
                    )));
                }
                let state = self.prompt_voice(&latents)?;
                Ok(Voice {
                    model: self.model,
                    latents: Some(latents),
                    state,
                })
            }
            VoiceFile::State(state) => Ok(Voice {
                model: self.model,
                latents: None,
                state,
            }),
        }
    }

    /// Speaks `text` in `voice`, handing 24 kHz mono samples to `on_audio` as each batch of
    /// frames is decoded: the first chunk comes once the first frame is, not when the text is
    /// done. Returns once the text is spoken, or as soon as `on_audio` breaks: generation stops
    /// within a frame.
    ///
    /// `speed` is how many times faster than the model to speak, and `pitch` how many
    /// semitones higher (lower if negative), clamped to [`MIN_SPEED`](crate::MIN_SPEED) to
    /// [`MAX_SPEED`](crate::MAX_SPEED) and [`MIN_PITCH`](crate::MIN_PITCH) to
    /// [`MAX_PITCH`](crate::MAX_PITCH); one that is not a number is taken as the default. At
    /// speed 1 and pitch 0 the model's audio is handed over as it is decoded. Otherwise it is
    /// stretched to the speed at the same pitch, then resampled to the pitch, as it comes: a
    /// call for each batch as before, and one more with the last of it at the end, unless
    /// `on_audio` broke. The first audio comes as soon, with the first batch (80 ms or more):
    /// the stretcher starts on 30 ms of the model's audio. It then holds back up to 40 ms, and
    /// the resampler up to 30 ms more, so the first call brings less than the others.
    ///
    /// A text always sounds the same in a voice: the sampling noise starts from a fixed seed.
    /// Only the rounding of the decoder varies, by a unit in the last place here and there,
    /// with how many frames it decodes at once.
    pub fn synthesize(
        &self,
        voice: &Voice,
        text: &str,
        speed: f32,
        pitch: f32,
        mut on_audio: impl FnMut(&[f32]) -> ControlFlow<()>,
    ) -> Result<()> {
        if voice.model != self.model {
            return Err(Error::Runtime(format!(
                "the voice belongs to {}, not {}",
                voice.model, self.model
            )));
        }
        let spec = self.model.spec();
        let chunks = text::split_into_best_sentences(
            self.tokenizer.as_ref(),
            text,
            MAX_TOKENS_PER_CHUNK,
            &spec.text,
        )?;
        let mut rng = NormalRng::new(config::TEMPERATURE, SEED)?;
        delivery::deliver(speed, pitch, &mut on_audio, |on_audio| {
            for chunk in chunks {
                let (prompt, frames_after_eos_guess) =
                    text::prepare_text_prompt(&chunk, &spec.text)?;
                let frames_after_eos = spec.frames_after_eos.unwrap_or(frames_after_eos_guess + 2);
                let flow = self.speak(voice, &prompt, frames_after_eos, &mut rng, on_audio)?;
                if flow.is_break() {
                    return Ok(flow);
                }
            }
            Ok(ControlFlow::Continue(()))
        })
    }

    /// Speaks one chunk: generation on a thread of its own, decoding here.
    fn speak(
        &self,
        voice: &Voice,
        text: &str,
        frames_after_eos: usize,
        rng: &mut NormalRng,
        on_audio: &mut dyn FnMut(&[f32]) -> ControlFlow<()>,
    ) -> Result<ControlFlow<()>> {
        let tokens = self.tokenizer.encode(text)?;
        let gen_seconds = tokens.len() as f64 / TOKENS_PER_SECOND_ESTIMATE + GEN_SECONDS_PADDING;
        let max_frames = (gen_seconds * FRAME_RATE).ceil() as usize;
        let transformer_state = voice
            .state
            .with_seq_budget(voice.len() + tokens.len() + max_frames)?;
        let mut state = TTSState {
            flow_lm_state: FlowLMState {
                transformer_state,
                conditions: None,
            },
        };
        self.tts.prompt_text(&mut state, &tokens)?;

        let stop = AtomicBool::new(false);
        let (latents_tx, latents_rx) = std::sync::mpsc::channel();
        // In the browser one worker generates the short preview in full,
        // then decodes it. No shared memory or cross-origin isolation.
        #[cfg(target_arch = "wasm32")]
        {
            self.generate(
                &mut state,
                max_frames,
                frames_after_eos,
                rng,
                &latents_tx,
                &stop,
            )?;
            drop(latents_tx);
            self.decode(&latents_rx, on_audio)
        }
        #[cfg(not(target_arch = "wasm32"))]
        std::thread::scope(|scope| {
            let (state, stop) = (&mut state, &stop);
            let generator = std::thread::Builder::new()
                .name("speech-flow-lm".into())
                .spawn_scoped(scope, move || {
                    // Moved here, so that the decoding below ends when generation does.
                    let latents_tx = latents_tx;
                    self.generate(state, max_frames, frames_after_eos, rng, &latents_tx, stop)
                })
                .map_err(|e| Error::Runtime(format!("cannot start generating: {e}")))?;
            let decoded = self.decode(&latents_rx, on_audio);
            // After a break or an error, generation stops at its next frame.
            stop.store(true, Ordering::Relaxed);
            drop(latents_rx);
            let generated = generator
                .join()
                .unwrap_or_else(|_| Err(Error::Runtime("generation panicked".into())));
            let flow = decoded?;
            generated?;
            Ok(flow)
        })
    }

    /// Steps the flow LM, sending each latent, until the end of speech and `frames_after_eos`
    /// frames more, `max_frames`, or `stop`.
    fn generate(
        &self,
        state: &mut TTSState<Q>,
        max_frames: usize,
        frames_after_eos: usize,
        rng: &mut NormalRng,
        latents: &Sender<Tensor<f32, CpuDevice>>,
        stop: &AtomicBool,
    ) -> Result<()> {
        let mut previous: Option<Tensor<f32, CpuDevice>> = None;
        let mut eos_step = None;
        for step in 0..max_frames {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            let input = match &previous {
                None => StepInput::Bos { batch: 1 },
                Some(latent) => StepInput::Latent(latent),
            };
            let (latent, is_eos) = self.tts.generate_step(state, input, rng)?;
            if is_eos && eos_step.is_none() && step >= MIN_FRAMES_BEFORE_EOS {
                eos_step = Some(step);
            }
            if eos_step.is_some_and(|eos_step| step >= eos_step + frames_after_eos) {
                break;
            }
            // A closed channel means the decoding stopped.
            if latents.send(latent.clone()).is_err() {
                break;
            }
            previous = Some(latent);
        }
        Ok(())
    }

    /// Decodes the latents as they come, in batches, and hands the audio to
    /// `on_audio` until the latents end or it breaks.
    fn decode(
        &self,
        latents: &Receiver<Tensor<f32, CpuDevice>>,
        on_audio: &mut dyn FnMut(&[f32]) -> ControlFlow<()>,
    ) -> Result<ControlFlow<()>> {
        let mut mimi_state = self.tts.init_mimi_state(1)?;
        // A fresh Mimi decoder state puts a small step in its first samples, heard as a click at
        // the start of every chunk: fade the first 5 ms in.
        let fade_len = SAMPLE_RATE as usize / 200;
        let mut fade_in = true;
        while let Ok(latent) = latents.recv() {
            let mut queued = vec![latent];
            // Keep the larger decoder's temporary buffers small even when generation
            // gets far ahead. Two frames bounded peak RSS and playback gaps on Android.
            if self.model == Model::English100m {
                queued.extend(latents.try_iter().take(1));
            } else {
                queued.extend(latents.try_iter());
            }
            let refs: Vec<&Tensor<f32, CpuDevice>> = queued.iter().collect();
            let batch = Tensor::cat(&refs, 1)?;
            let mut pcm = self.tts.decode_latent(&batch, &mut mimi_state)?.to_vec()?;
            if fade_in {
                let n = fade_len.min(pcm.len());
                for (i, sample) in pcm[..n].iter_mut().enumerate() {
                    *sample *= i as f32 / (fade_len - 1) as f32;
                }
                fade_in = false;
            }
            if on_audio(&pcm).is_break() {
                return Ok(ControlFlow::Break(()));
            }
        }
        Ok(ControlFlow::Continue(()))
    }

    /// The speaker encoder's latents of `audio` (mono, 24 kHz), `[1, channels, frames]`, with
    /// the encoder read from `path`.
    fn encode(&self, path: &Path, audio: Vec<f32>) -> Result<Tensor<f32, CpuDevice>> {
        // Read for each cloning and dropped after: it is a third of the English model's
        // weights, and nothing else uses it.
        let encoder = self.load_encoder(path)?;
        guard(|| {
            let len = audio.len();
            let audio = Tensor::from_vec(audio, (1, 1, len), &CpuDevice)?;
            encoder.encode_to_latent(&audio)
        })
        .map_err(Error::Runtime)
    }

    /// The speaker encoder, from the encoder file or Kyutai's file at `path`.
    fn load_encoder(&self, path: &Path) -> Result<SpeakerEncoder> {
        let vb = model_file::open(path, self.model, Part::Encoder)?;
        guard(|| load_encoder(&vb, &self.config)).map_err(|reason| Error::InvalidModel {
            path: path.to_path_buf(),
            reason,
        })
    }

    /// The flow LM's state after the voice prompt of `latents`: the speaker projection of the
    /// latents, after the voice's sink, as `MimiEnc::encode_audio` and `prompt_audio` of
    /// xn-ptts make it from a recording.
    fn prompt_voice(
        &self,
        latents: &Tensor<f32, CpuDevice>,
    ) -> Result<StreamingTransformerState<f32, CpuDevice>> {
        let proj = self.tts.speaker_proj().ok_or(Error::CloningUnsupported)?;
        let conditioning = proj.forward(&latents.transpose(1, 2)?.contiguous()?)?;
        let frames = conditioning.dim(1usize)?;
        let mut state = self
            .tts
            .init_flow_lm_state(1, self.tts.voice_prompt_len(frames))?;
        self.tts.prompt_audio(&mut state, &conditioning)?;
        Ok(state.flow_lm_state.transformer_state)
    }
}

/// Mimi's encoder, which turns a recording into the latents a voice is made of. It runs in f32
/// whatever the flow LM runs in, as in Kyutai's binary.
pub(crate) type SpeakerEncoder = MimiEncoder<Unquantized<f32, CpuDevice>>;

/// Loads the speaker encoder of the model `config` describes from `vb`.
pub(crate) fn load_encoder(
    vb: &xn::nn::var_builder::Path<CpuDevice>,
    config: &TTSConfig,
) -> xn::Result<SpeakerEncoder> {
    let speaker = config.speaker_mimi_cfg();
    let mimi = MimiConfig {
        gelu: Some(speaker.gelu.unwrap_or_else(|| config.default_gelu())),
        ..speaker.clone()
    };
    SpeakerEncoder::load(&vb.pp(config.speaker_mimi_prefix()), &mimi)
}

/// Whether `vb` has the speaker encoder of the model `config` describes.
pub(crate) fn has_encoder(vb: &xn::nn::var_builder::Path<CpuDevice>, config: &TTSConfig) -> bool {
    vb.contains(&format!(
        "{}.encoder.model.0.conv.weight",
        config.speaker_mimi_prefix()
    ))
}

/// Starts xn's pool of threads with [`THREADS`] participants, on threads of its own, rather
/// than letting xn size it from the CPUs (or set `RAYON_NUM_THREADS` in the environment, which
/// `xn::set_num_threads` does, unsafely in a process with other threads).
fn start_thread_pool() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        let config = xn::threadpool::PoolConfig {
            workers: THREADS - 1,
            spin_budget: None,
        };
        xn::threadpool::start_pool_with(config, |job| {
            std::thread::Builder::new()
                .name("speech-xn".into())
                .spawn(job)
                .expect("starting a thread of the tensor pool");
        });
    });
}

/// Runs `f`, turning its error or a panic into a message: the runtime trusts the shapes of the
/// weights it reads, and indexes out of bounds on a file that lies about them.
fn guard<T>(f: impl FnOnce() -> xn::Result<T>) -> std::result::Result<T, String> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(result) => result.map_err(|e| e.to_string()),
        Err(panic) => {
            let message = panic
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| panic.downcast_ref::<String>().cloned())
                .unwrap_or_default();
            Err(format!("the runtime failed: {message}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engines_can_be_shared_between_threads() {
        fn shared<T: Send + Sync>() {}
        shared::<Engine>();
        shared::<Voice>();
    }

    #[test]
    fn panics_become_errors() {
        let error = guard(|| -> xn::Result<()> { panic!("index out of bounds") }).unwrap_err();
        assert!(error.contains("index out of bounds"), "{error}");
        assert_eq!(guard(|| Ok(3)), Ok(3));
    }
}
