//! The models this crate runs, each a built-in configuration: Kyutai's YAML config of the
//! model (`pocket_tts/config/<name>.yaml`), translated to the `config.json` schema of xn-ptts
//! as `Config::to_ptts` of Kyutai's `rust/src/config.rs` does, with the options of its text,
//! its tokenizer and its sampling beside it.
//!
//! The configs are constants rather than YAML read at run time: each is a handful of numbers,
//! and a model is only worth listing once it has been checked to run. Adding a language is
//! adding a [`Model`] variant and its [`ModelSpec`], translated from its YAML the same way.

use crate::text::TextOptions;
use serde_json::{Value, json};

/// The sample rate of the audio every model here produces and clones from.
pub const SAMPLE_RATE: u32 = 24_000;

/// The frames per second of the flow LM and the Mimi codec of every model here.
pub(crate) const FRAME_RATE: f64 = 12.5;

/// Kyutai's `MAX_TOKEN_PER_CHUNK`: longer texts are spoken in chunks of at most this many
/// tokens, as some voices never end a longer one.
pub(crate) const MAX_TOKENS_PER_CHUNK: usize = 50;

/// The seed of the sampling noise. Each [`crate::Engine::synthesize`] starts from it, so a text
/// in a voice always sounds the same, and the same as Kyutai's binary gives on its first run
/// when built for the same CPU features.
pub(crate) const SEED: u64 = 42;

/// A model this crate can run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Model {
    /// `english_18m_2026-10`: 18.2M parameters (a 15.6M flow LM and a 2.6M decoder), and a
    /// 9.7M speaker encoder for cloning. Kyutai's tokenizer for it is a SentencePiece
    /// `tokenizer.model`, which the pack tool converts.
    English18m,
    /// `english_2026-10`: enhanced English speech using the 100M architecture.
    English100m,
    /// `french`: the older 100M architecture (a 1024-wide flow LM of 6 layers), with a
    /// Hugging Face `tokenizer.json`.
    French,
}

impl Model {
    /// Every built-in model.
    pub const ALL: [Model; 3] = [Model::English18m, Model::English100m, Model::French];

    /// Kyutai's name for the model, that of its config file.
    pub fn name(self) -> &'static str {
        self.spec().name
    }

    /// The directory of the model's files in a release, such as `eng`.
    pub fn release_dir(self) -> &'static str {
        self.spec().release_dir
    }

    /// The model Kyutai calls `name`.
    pub fn from_name(name: &str) -> Option<Model> {
        Self::ALL.into_iter().find(|model| model.name() == name)
    }

    /// These two releases use identical speaker encoder weights. Only the encoder
    /// and its output latents are interchangeable, never the LM or its cached state.
    pub(crate) fn shares_encoder(self, name: &str) -> bool {
        matches!(
            (self, Self::from_name(name)),
            (Self::English18m, Some(Self::English100m))
                | (Self::English100m, Some(Self::English18m))
        )
    }

    pub(crate) fn spec(self) -> &'static ModelSpec {
        match self {
            Model::English18m => &ENGLISH_18M,
            Model::English100m => &ENGLISH_100M,
            Model::French => &FRENCH,
        }
    }
}

impl std::fmt::Display for Model {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// The two tokenizer files Kyutai's models come with. The runtime reads only the second: the
/// pack tool converts the first to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TokenizerKind {
    /// A SentencePiece `tokenizer.model`.
    SentencePiece,
    /// A Hugging Face `tokenizer.json`.
    Json,
}

/// What [`Model`] stands for.
pub(crate) struct ModelSpec {
    pub name: &'static str,
    /// The directory of the model's files in a release: under its language's ISO 639-3 code.
    pub release_dir: &'static str,
    /// The tokenizer file Kyutai publishes with the model.
    pub tokenizer: TokenizerKind,
    /// The tokenizer's vocabulary size, which the text table is built for.
    pub n_bins: usize,
    /// SHA-256 of the packed vocabulary in token ID order, each UTF-8 piece followed by NUL.
    pub vocab_sha256: &'static str,
    pub text: TextOptions,
    /// `default_temperature`: the variance of the sampling noise.
    pub temperature: f32,
    /// `model_recommended_frames_after_eos`: frames generated after the end of speech, a guess
    /// from the text's length when `None`.
    pub frames_after_eos: Option<usize>,
    /// The xn-ptts `TTSConfig`.
    pub ptts: fn() -> Value,
}

/// The YAML's `remove_semicolons` and others left at their defaults.
const DEFAULT_TEXT: TextOptions = TextOptions {
    expand_english_ordinals: false,
    pad_with_spaces_for_short_inputs: false,
    remove_semicolons: false,
    append_terminal_punctuation: true,
    capitalize_first_letter: true,
    replace_characters: &[],
};

/// Kyutai's `DEFAULT_TEMPERATURE` and `DEFAULT_EOS_THRESHOLD`, for configs that set neither.
const DEFAULT_TEMPERATURE: f32 = 0.3;
const DEFAULT_EOS_THRESHOLD: f32 = -4.0;

/// `pocket_tts/config/english_18m_2026-10.yaml`.
const ENGLISH_18M: ModelSpec = ModelSpec {
    name: "english_18m_2026-10",
    release_dir: "eng",
    tokenizer: TokenizerKind::SentencePiece,
    n_bins: 4000,
    vocab_sha256: "0cc379b4731e301d3d7a5e117352a7532a62b0eaadde242ff2b6b65eaa5d8949",
    text: TextOptions {
        expand_english_ordinals: true,
        replace_characters: &[('–', ","), ('—', ","), ('’', "'"), ('‘', "'")],
        ..DEFAULT_TEXT
    },
    temperature: 0.3,
    frames_after_eos: None,
    ptts: || {
        json!({
            "flow_lm": {
                "d_model": 512,
                "num_heads": 8,
                "num_layers": 8,
                // `d_model * hidden_scale`.
                "dim_feedforward": 512,
                "max_period": 10000.0,
                "n_bins": 4000,
                "lut_dim": 512,
                "flow_dim": 192,
                "flow_depth": 4,
                // The Mimi quantizer's dimension.
                "ldim": 32,
                "flow_type": "drifting",
                "z_dim": 64,
            },
            // The decoder has dims of its own: they go to `mimi`, which xn-ptts decodes with,
            // and the encoder's to `speaker_mimi`, under the same weight prefix.
            "mimi": mimi(MimiDims {
                dimension: 128,
                n_filters: 32,
                kernel_size: 3,
                d_model: 128,
                num_heads: 4,
                num_layers: 12,
                context: 50,
                dim_feedforward: 384,
                quantizer_output_dimension: 128,
            }),
            "speaker_mimi": { "prefix": "mimi", "mimi": mimi(MIMI_512.with_quantizer_output(128)) },
            "lsd_decode_steps": 1,
            // `default_eos_threshold`.
            "eos_threshold": -1.0,
            "model_id": null,
            // `insert_bos_before_voice`: the voice prompt starts with `bos_before_voice`, which
            // xn-ptts models as the sink of the `speaker_wavs` conditioning.
            "prefix_sinks": { "speaker_wavs": {} },
            "cfg_null_audio_empty": true,
        })
    },
};

/// `pocket_tts/config/english_2026-10.yaml`. The same architecture and sampling
/// settings as French, with its own vocabulary and normalization.
const ENGLISH_100M: ModelSpec = ModelSpec {
    name: "english_2026-10",
    release_dir: "eng/enhanced",
    vocab_sha256: "b78acb51ec1486e1716a3e8757eecd00020c2e471671614c10dcbed63ef0066f",
    text: TextOptions {
        replace_characters: &[('’', "'"), ('‘', "'")],
        ..DEFAULT_TEXT
    },
    ..FRENCH
};

/// `pocket_tts/config/french.yaml`.
const FRENCH: ModelSpec = ModelSpec {
    name: "french",
    release_dir: "fra",
    tokenizer: TokenizerKind::Json,
    n_bins: 4000,
    vocab_sha256: "ac55fdc37e7f7c8b8e288406c6dfd7b877fdd178ea70149c5aea4269dfe69703",
    text: TextOptions {
        remove_semicolons: true,
        replace_characters: &[
            ('"', ""),
            ('“', ""),
            ('”', ""),
            ('„', ""),
            ('«', ""),
            ('»', ""),
            ('’', "'"),
            ('‘', "'"),
            (':', ","),
            ('(', ""),
            (')', ""),
            ('[', ""),
            (']', ""),
            ('–', ","),
        ],
        ..DEFAULT_TEXT
    },
    temperature: DEFAULT_TEMPERATURE,
    frames_after_eos: None,
    ptts: || {
        json!({
            "flow_lm": {
                "d_model": 1024,
                "num_heads": 16,
                "num_layers": 6,
                "dim_feedforward": 4096,
                "max_period": 10000.0,
                "n_bins": 4000,
                "lut_dim": 1024,
                "flow_dim": 512,
                "flow_depth": 6,
                "ldim": 32,
                "flow_type": "lsd",
            },
            "mimi": mimi(MIMI_512),
            "lsd_decode_steps": 1,
            "eos_threshold": DEFAULT_EOS_THRESHOLD,
            "model_id": null,
            "prefix_sinks": { "speaker_wavs": {} },
            "cfg_null_audio_empty": true,
        })
    },
};

/// What differs between the Mimi codecs of Kyutai's models; the rest is shared: mono 24 kHz
/// at 12.5 frames a second, SEANet ratios 6, 5, 4, 32-wide latents.
#[derive(Clone, Copy)]
struct MimiDims {
    dimension: usize,
    n_filters: usize,
    kernel_size: usize,
    d_model: usize,
    num_heads: usize,
    num_layers: usize,
    /// The YAML's `context`, which counts the current key.
    context: usize,
    dim_feedforward: usize,
    quantizer_output_dimension: usize,
}

/// The 512-wide Mimi of the 100M models, and the encoder of the small ones.
const MIMI_512: MimiDims = MimiDims {
    dimension: 512,
    n_filters: 64,
    kernel_size: 7,
    d_model: 512,
    num_heads: 8,
    num_layers: 2,
    context: 250,
    dim_feedforward: 2048,
    quantizer_output_dimension: 512,
};

impl MimiDims {
    const fn with_quantizer_output(self, quantizer_output_dimension: usize) -> Self {
        Self {
            quantizer_output_dimension,
            ..self
        }
    }
}

/// `Config::mimi_to_ptts`.
fn mimi(dims: MimiDims) -> Value {
    json!({
        "channels": 1,
        "sample_rate": SAMPLE_RATE,
        "frame_rate": FRAME_RATE,
        "dimension": dims.dimension,
        "quantizer_dimension": 32,
        "quantizer_output_dimension": dims.quantizer_output_dimension,
        "n_filters": dims.n_filters,
        "n_residual_layers": 1,
        "ratios": [6, 5, 4],
        "kernel_size": dims.kernel_size,
        "last_kernel_size": 3,
        "residual_kernel_size": 3,
        "dilation_base": 2,
        "compress": 2,
        "transformer_d_model": dims.d_model,
        "transformer_num_heads": dims.num_heads,
        "transformer_num_layers": dims.num_layers,
        "transformer_layer_scale": 0.01,
        // pocket-tts counts the current key in the `context` keys a query attends to, where
        // xn-ptts counts the positions before it: one less is the same window.
        "transformer_context": dims.context - 1,
        "transformer_max_period": 10000.0,
        "transformer_dim_feedforward": dims.dim_feedforward,
        "downsample_channel_wise": false,
        "inner_dim": 32,
    })
}

/// The xn-ptts config of `model`.
pub(crate) fn ptts_config(model: Model) -> xn::Result<ptts::tts_model::TTSConfig> {
    serde_json::from_value((model.spec().ptts)()).map_err(xn::Error::wrap)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_model_has_a_config_xn_ptts_reads() {
        for model in Model::ALL {
            let config = ptts_config(model).unwrap();
            assert_eq!(config.mimi.sample_rate, SAMPLE_RATE as usize, "{model}");
            assert_eq!(config.mimi.frame_rate, FRAME_RATE, "{model}");
            assert_eq!(config.flow_lm.n_bins, model.spec().n_bins, "{model}");
            assert_eq!(Model::from_name(model.name()), Some(model));
        }
        assert_eq!(Model::from_name("klingon"), None);
    }

    #[test]
    fn the_small_english_model_decodes_with_its_own_dims() {
        let config = ptts_config(Model::English18m).unwrap();
        assert_eq!(config.mimi.dimension, 128);
        assert_eq!(config.mimi.transformer_context, 49);
        let speaker = config.speaker_mimi.as_ref().unwrap();
        assert_eq!(
            (speaker.prefix.as_str(), speaker.mimi.dimension),
            ("mimi", 512)
        );
        assert_eq!(config.speaker_mimi_cfg().latent_dim(), 32);
        assert_eq!(config.flow_lm.flow_type, ptts::flow_lm::FlowType::Drifting);
    }
}
