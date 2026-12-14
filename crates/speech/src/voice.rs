//! Voices: what the model is conditioned on before it speaks, and the files that keep them.
//!
//! A voice is the flow LM's state after the voice prompt: per attention layer, the keys and
//! values of the prompt's positions. That state is several megabytes, but it is computed in a
//! fraction of a second from the speaker encoder's latents of the recording (32 numbers per
//! 80 ms frame), so a voice is saved as those latents, about 1.6 KB a second, and its state is
//! rebuilt when it is loaded ([`crate::Engine::load_voice`]). Voices that come only as a state,
//! such as Kyutai's prebuilt ones, are read and written in Kyutai's state format.

use crate::config::Model;
use crate::{Error, Result};
use ptts::transformer::{LayerAttentionState, StreamingMHAState, StreamingTransformerState};
use safetensors::{Dtype, SafeTensors};
use std::collections::HashMap;
use std::io::Write;
use std::path::Path;
use xn::{CpuDevice, Tensor};

/// A 30 s prompt's state is about 12 MB for the English model and 28 MB for the 100M ones;
/// anything far bigger is not a voice.
const MAX_VOICE_BYTES: u64 = 256 << 20;

/// The tensor of a voice file of latents, `[1, channels, frames]`, named as xn-ptts names the
/// speaker latents its loader projects (`ptts::loader::SPEAKER_WAVS_TENSOR`).
const LATENTS_TENSOR: &str = ptts::loader::SPEAKER_WAVS_TENSOR;

/// The metadata key naming the model a voice file was made with, which loading checks.
const MODEL_KEY: &str = "cardinal.speech.model";

/// A voice the model speaks in, from [`crate::Engine::clone_voice`] or
/// [`crate::Engine::load_voice`]. It belongs to the model it was made with.
pub struct Voice {
    pub(crate) model: Model,
    /// The speaker encoder's latents, `[1, channels, frames]`, when the voice was cloned or
    /// read from latents: what [`Voice::save`] writes.
    pub(crate) latents: Option<Tensor<f32, CpuDevice>>,
    /// The flow LM's state after the voice prompt, which every text starts from.
    pub(crate) state: StreamingTransformerState<f32, CpuDevice>,
}

impl Voice {
    /// The model the voice belongs to.
    pub fn model(&self) -> Model {
        self.model
    }

    /// Positions of the voice prompt in the flow LM's state.
    pub(crate) fn len(&self) -> usize {
        match self.state.layer_states.first() {
            Some(LayerAttentionState::FlowLm(state)) => state.current_end,
            _ => 0,
        }
    }

    /// Writes the voice: its latents when it has them, otherwise its state in Kyutai's
    /// format (that of the Python package's `export_model_state`). The file is written beside
    /// `path` and renamed into place once whole.
    pub fn save(&self, path: &Path) -> Result<()> {
        let mut tensors: Vec<(String, Dtype, Vec<usize>, Vec<u8>)> = Vec::new();
        match &self.latents {
            Some(latents) => {
                let values = latents.to_vec()?;
                tensors.push((
                    LATENTS_TENSOR.to_string(),
                    Dtype::F32,
                    latents.dims().to_vec(),
                    values.iter().flat_map(|v| v.to_le_bytes()).collect(),
                ));
            }
            None => {
                for (i, layer) in self.state.layer_states.iter().enumerate() {
                    let LayerAttentionState::FlowLm(state) = layer else {
                        return Err(Error::Runtime(format!(
                            "layer {i} of the voice has no flow LM state"
                        )));
                    };
                    let (b, _, h, d) = state.k_cache.dims4()?;
                    let t = state.current_end;
                    let mut bytes = Vec::with_capacity(2 * b * t * h * d * 4);
                    for cache in [&state.k_cache, &state.v_cache] {
                        let values = cache.narrow(1, 0..t)?.contiguous()?.to_vec()?;
                        bytes.extend(values.iter().flat_map(|v| v.to_le_bytes()));
                    }
                    let module = format!("transformer.layers.{i}.self_attn");
                    tensors.push((
                        format!("{module}/cache"),
                        Dtype::F32,
                        vec![2, b, t, h, d],
                        bytes,
                    ));
                    let offset = (0..b).flat_map(|_| (t as i64).to_le_bytes()).collect();
                    tensors.push((format!("{module}/offset"), Dtype::I64, vec![b], offset));
                }
            }
        }
        let views = tensors
            .iter()
            .map(|(name, dtype, shape, bytes)| {
                safetensors::tensor::TensorView::new(*dtype, shape.clone(), bytes)
                    .map(|view| (name.clone(), view))
            })
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|e| Error::Runtime(format!("cannot lay out the voice: {e}")))?;
        let metadata = HashMap::from([(MODEL_KEY.to_string(), self.model.name().to_string())]);
        let bytes = safetensors::tensor::serialize(views, Some(metadata))
            .map_err(|e| Error::Runtime(format!("cannot lay out the voice: {e}")))?;
        // Concurrent saves must never write through the same temporary file.
        let parent = path.parent().unwrap_or(Path::new("."));
        let mut partial =
            tempfile::NamedTempFile::new_in(parent).map_err(|e| Error::io(path, e))?;
        partial.write_all(&bytes).map_err(|e| Error::io(path, e))?;
        partial
            .persist(path)
            .map_err(|e| Error::io(path, e.error))?;
        Ok(())
    }
}

/// What a voice file holds.
pub(crate) enum VoiceFile {
    /// Speaker latents, `[1, channels, frames]`.
    Latents(Tensor<f32, CpuDevice>),
    /// The flow LM's state after the prompt.
    State(StreamingTransformerState<f32, CpuDevice>),
}

/// The flow LM dims a state must have to be one of the model's.
pub(crate) struct StateDims {
    pub num_layers: usize,
    pub num_kv_heads: usize,
    pub head_dim: usize,
}

/// Reads compatible speaker latents or a state specific to this model.
pub(crate) fn read(path: &Path, model: Model, dims: &StateDims) -> Result<VoiceFile> {
    let invalid = |reason: String| Error::InvalidVoice {
        path: path.to_path_buf(),
        reason,
    };
    let len = std::fs::metadata(path)
        .map_err(|e| Error::io(path, e))?
        .len();
    if len > MAX_VOICE_BYTES {
        return Err(invalid(format!("{len} bytes is too big for a voice")));
    }
    let bytes = std::fs::read(path).map_err(|e| Error::io(path, e))?;
    let (_, header) = SafeTensors::read_metadata(&bytes)
        .map_err(|e| invalid(format!("not a safetensors file: {e}")))?;
    let file = SafeTensors::deserialize(&bytes)
        .map_err(|e| invalid(format!("not a safetensors file: {e}")))?;
    let latents = file.tensor(LATENTS_TENSOR);
    if let Some(name) = header.metadata().as_ref().and_then(|m| m.get(MODEL_KEY))
        && name != model.name()
        && !(latents.is_ok() && model.shares_encoder(name))
    {
        return Err(invalid(format!("it was made with {name}, not {model}")));
    }
    if let Ok(latents) = latents {
        let [1, channels, frames] = latents.shape()[..] else {
            return Err(invalid(format!(
                "{LATENTS_TENSOR} has shape {:?}, expected [1, channels, frames]",
                latents.shape()
            )));
        };
        if frames == 0 {
            return Err(invalid("it has no frames".into()));
        }
        let values = f32s(&latents).map_err(invalid)?;
        let tensor = Tensor::from_vec(values, (1, channels, frames), &CpuDevice)?;
        return Ok(VoiceFile::Latents(tensor));
    }
    read_state(&file, dims)
        .map(VoiceFile::State)
        .map_err(invalid)
}

/// Kyutai's `import_state`: per layer, `{module}/cache` of shape `[2, 1, capacity, heads, dim]`
/// and the positions used in `{module}/offset`.
fn read_state(
    file: &SafeTensors,
    dims: &StateDims,
) -> std::result::Result<StreamingTransformerState<f32, CpuDevice>, String> {
    let mut layer_states = Vec::with_capacity(dims.num_layers);
    for i in 0..dims.num_layers {
        let module = format!("transformer.layers.{i}.self_attn");
        let cache_name = format!("{module}/cache");
        let cache = file.tensor(&cache_name).map_err(|_| {
            format!("it has neither {LATENTS_TENSOR} latents nor a state ({cache_name})")
        })?;
        let [2, 1, capacity, h, d] = cache.shape()[..] else {
            return Err(format!(
                "{cache_name} has shape {:?}, expected [2, 1, time, heads, dim]",
                cache.shape()
            ));
        };
        if h != dims.num_kv_heads || d != dims.head_dim {
            return Err(format!(
                "{cache_name} has shape {:?}, this model needs [2, 1, _, {}, {}]",
                cache.shape(),
                dims.num_kv_heads,
                dims.head_dim
            ));
        }
        let values = f32s(&cache)?;
        // States written before the offset was stored hold the position in the length of
        // `current_end`.
        let offset_name = format!("{module}/offset");
        let current_end_name = format!("{module}/current_end");
        let used = if let Ok(offset) = file.tensor(&offset_name) {
            first_integer(&offset).ok_or(format!("{offset_name} is not an integer"))?
        } else if let Ok(current_end) = file.tensor(&current_end_name) {
            current_end.shape().first().copied().unwrap_or(0)
        } else {
            capacity
        };
        if used > capacity {
            return Err(format!(
                "{offset_name} is {used}, past the {capacity} cached positions"
            ));
        }
        let per_position = h * d;
        let plane = capacity * per_position;
        let take = |start: usize| {
            let data = values[start..start + used * per_position].to_vec();
            Tensor::from_vec(data, (1, used, h, d), &CpuDevice).map_err(|e| e.to_string())
        };
        layer_states.push(LayerAttentionState::FlowLm(StreamingMHAState {
            k_cache: take(0)?,
            v_cache: take(plane)?,
            current_end: used,
        }));
    }
    Ok(StreamingTransformerState { layer_states })
}

fn f32s(view: &safetensors::tensor::TensorView) -> std::result::Result<Vec<f32>, String> {
    match view.dtype() {
        Dtype::F32 => Ok(view
            .data()
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b))
            .collect()),
        Dtype::BF16 => Ok(view
            .data()
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| f32::from_bits((u16::from_le_bytes(*b) as u32) << 16))
            .collect()),
        other => Err(format!("tensors of {other:?} are not supported")),
    }
}

fn first_integer(view: &safetensors::tensor::TensorView) -> Option<usize> {
    let data = view.data();
    let value = match view.dtype() {
        Dtype::I64 => i64::from_le_bytes(data.get(..8)?.try_into().ok()?),
        Dtype::I32 => i32::from_le_bytes(data.get(..4)?.try_into().ok()?) as i64,
        _ => return None,
    };
    usize::try_from(value).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIMS: StateDims = StateDims {
        num_layers: 2,
        num_kv_heads: 2,
        head_dim: 4,
    };

    fn state(used: usize) -> StreamingTransformerState<f32, CpuDevice> {
        let layer = |seed: f32| {
            let values = |offset: f32| -> Vec<f32> {
                (0..used * 8).map(|i| seed + offset + i as f32).collect()
            };
            LayerAttentionState::FlowLm(StreamingMHAState {
                k_cache: Tensor::from_vec(values(0.0), (1, used, 2, 4), &CpuDevice).unwrap(),
                v_cache: Tensor::from_vec(values(0.5), (1, used, 2, 4), &CpuDevice).unwrap(),
                current_end: used,
            })
        };
        StreamingTransformerState {
            layer_states: vec![layer(0.0), layer(1000.0)],
        }
    }

    fn values(state: &StreamingTransformerState<f32, CpuDevice>) -> Vec<f32> {
        let mut out = vec![];
        for layer in &state.layer_states {
            let LayerAttentionState::FlowLm(s) = layer else {
                panic!()
            };
            out.extend(
                s.k_cache
                    .narrow(1, 0..s.current_end)
                    .unwrap()
                    .contiguous()
                    .unwrap()
                    .to_vec()
                    .unwrap(),
            );
            out.extend(
                s.v_cache
                    .narrow(1, 0..s.current_end)
                    .unwrap()
                    .contiguous()
                    .unwrap()
                    .to_vec()
                    .unwrap(),
            );
        }
        out
    }

    #[test]
    fn states_and_latents_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("voice.safetensors");

        let voice = Voice {
            model: Model::English18m,
            latents: None,
            state: state(3),
        };
        voice.save(&path).unwrap();
        let VoiceFile::State(read_back) = read(&path, Model::English18m, &DIMS).unwrap() else {
            panic!("a state was saved")
        };
        assert_eq!(values(&read_back), values(&voice.state));
        assert!(read(&path, Model::English100m, &DIMS).is_err());

        let latents = Tensor::from_vec(vec![0.25f32; 32 * 5], (1, 32, 5), &CpuDevice).unwrap();
        let voice = Voice {
            model: Model::English18m,
            latents: Some(latents),
            state: state(1),
        };
        voice.save(&path).unwrap();
        // Latents of 5 frames: a few hundred bytes, not a state.
        assert!(std::fs::metadata(&path).unwrap().len() < 2000);
        let VoiceFile::Latents(read_back) = read(&path, Model::English18m, &DIMS).unwrap() else {
            panic!("latents were saved")
        };
        assert!(matches!(
            read(&path, Model::English100m, &DIMS),
            Ok(VoiceFile::Latents(_))
        ));
        assert!(read(&path, Model::French, &DIMS).is_err());
        assert_eq!(read_back.dims(), [1, 32, 5]);
        assert!(read_back.to_vec().unwrap().iter().all(|&v| v == 0.25));
    }

    #[test]
    fn a_voice_of_another_model_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("voice.safetensors");
        let voice = Voice {
            model: Model::French,
            latents: None,
            state: state(3),
        };
        voice.save(&path).unwrap();
        let error = read(&path, Model::English18m, &DIMS).err().unwrap();
        assert!(matches!(error, Error::InvalidVoice { .. }), "{error}");
        assert!(error.to_string().contains("french"), "{error}");
    }

    #[test]
    fn states_of_other_dims_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("voice.safetensors");
        Voice {
            model: Model::English18m,
            latents: None,
            state: state(3),
        }
        .save(&path)
        .unwrap();
        let wider = StateDims {
            num_kv_heads: 8,
            ..DIMS
        };
        assert!(matches!(
            read(&path, Model::English18m, &wider),
            Err(Error::InvalidVoice { .. })
        ));
        let deeper = StateDims {
            num_layers: 3,
            ..DIMS
        };
        assert!(matches!(
            read(&path, Model::English18m, &deeper),
            Err(Error::InvalidVoice { .. })
        ));
    }

    #[test]
    fn bad_files_are_errors() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.safetensors");
        assert!(matches!(
            read(&missing, Model::English18m, &DIMS),
            Err(Error::Io { .. })
        ));

        let path = dir.path().join("garbage.safetensors");
        for bytes in [
            &b""[..],
            b"garbage",
            // A header length far past the end of the file.
            &u64::MAX.to_le_bytes(),
            &[&16u64.to_le_bytes()[..], b"{\"a\":1}"].concat(),
        ] {
            std::fs::write(&path, bytes).unwrap();
            assert!(
                matches!(
                    read(&path, Model::English18m, &DIMS),
                    Err(Error::InvalidVoice { .. })
                ),
                "{bytes:?}"
            );
        }

        // A state whose offset is past its cache.
        let cache = vec![0u8; 2 * 3 * 8 * 4];
        let offset = 7i64.to_le_bytes();
        let mut tensors = vec![];
        for i in 0..2 {
            let module = format!("transformer.layers.{i}.self_attn");
            tensors.push((
                format!("{module}/cache"),
                safetensors::tensor::TensorView::new(Dtype::F32, vec![2, 1, 3, 2, 4], &cache)
                    .unwrap(),
            ));
            tensors.push((
                format!("{module}/offset"),
                safetensors::tensor::TensorView::new(Dtype::I64, vec![1], &offset).unwrap(),
            ));
        }
        std::fs::write(
            &path,
            safetensors::tensor::serialize(tensors, None).unwrap(),
        )
        .unwrap();
        let error = read(&path, Model::English18m, &DIMS).err().unwrap();
        assert!(error.to_string().contains("past the 3"), "{error}");
    }
}
