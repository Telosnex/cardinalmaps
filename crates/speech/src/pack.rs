//! Packing Kyutai's files into the files the phone downloads, run by hand on a desktop
//! (`examples/pack.rs`).
//!
//! [`model`] splits Kyutai's `model.safetensors` in two. The model file has what speaking
//! needs: the flow LM, the Mimi decoder, and the speaker projection that voices saved as
//! latents are rebuilt with. The encoder file has Mimi's encoder, which only cloning needs, so
//! the phone fetches it when someone first adds a voice ([`crate::Engine::attach_encoder`]).
//! Tensors neither reads are left out.
//!
//! The runtime's int8 mode keeps the flow LM's transformer linears (attention in and out
//! projections, the two feed-forward layers) as q8_0 blocks, quantized from f32 when the model
//! loads, and everything else in f32: the text table, the flow head, Mimi. The model file holds
//! those linears already quantized, as the runtime would, and every other tensor as the source
//! stores it, so loading it gives the same weights bit for bit and the phone never holds the
//! f32 linears.
//!
//! Both are GGUF files, the format xn reads quantized weights from, with Kyutai's tensor names
//! and metadata naming the model and the part (see `model_file`).
//!
//! [`tokenizer`] writes the `tokenizer.json` the runtime reads, converting the English
//! model's SentencePiece file (see `spm`), and [`voice`] clones the built-in voices.

use crate::config::{self, Model, TokenizerKind};
use crate::engine::{self, Engine};
use crate::model_file::{self, MODEL_KEY, PART_KEY, Part, VERSION, VERSION_KEY};
use crate::tokenizer::{MAX_TOKENIZER_BYTES, Tokenizer};
use crate::{Error, Result, Voice, spm};
use ptts::tts_model::{TTSConfig, TTSModel};
use safetensors::{Dtype, SafeTensors};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use xn::nn::var_builder::Path as VarPath;
use xn::quantized::gguf_file::{self, Value};
use xn::quantized::{GgmlDType, QTensor, ggml_file};
use xn::{CpuDevice, Unquantized};

/// Kyutai's `export-voice`, like the Python package's `truncate=True`, clones from the first
/// 30 s of a recording. Built-in voices are cloned from as much, on a desktop, so that they
/// come as close to Kyutai's prebuilt ones as this runtime allows; the phone stops at 8 s.
pub const KYUTAI_EXPORT_SECONDS: usize = 30;

/// One file [`model`] wrote.
#[derive(Debug)]
pub struct PackedFile {
    pub path: PathBuf,
    /// Tensors in the file.
    pub tensors: usize,
    /// Of which in q8_0.
    pub quantized: usize,
    /// The file's size.
    pub bytes: u64,
}

/// What [`model`] wrote.
#[derive(Debug)]
pub struct Packed {
    pub model: PackedFile,
    /// The encoder file, unless the source had no speaker encoder (Kyutai publishes most
    /// models without one too).
    pub encoder: Option<PackedFile>,
    /// Kyutai's names of the tensors left out, which the runtime does not read.
    pub dropped: Vec<String>,
}

/// Packs Kyutai's weights of `model` at `source` (safetensors) into the model file at
/// `model_out` and the encoder file at `encoder_out`. Each is written beside its destination
/// and renamed into place once both are whole and loaded back.
pub fn model(model: Model, source: &Path, model_out: &Path, encoder_out: &Path) -> Result<Packed> {
    let invalid = |reason: String| Error::InvalidModel {
        path: source.to_path_buf(),
        reason,
    };
    let config = config::ptts_config(model)?;
    let bytes = std::fs::read(source).map_err(|e| Error::io(source, e))?;
    let file = SafeTensors::deserialize(&bytes)
        .map_err(|e| invalid(format!("not a safetensors file: {e}")))?;

    // Which tensors each part reads, by xn-ptts's names.
    let vb = model_file::open(source, model, Part::Model)?;
    let model_unread = unread(&vb, |vb| {
        load_model::<Unquantized<f32, CpuDevice>>(vb, &config)
    })
    .map_err(invalid)?;
    let with_encoder = engine::has_encoder(&vb, &config);
    let encoder_unread = if with_encoder {
        let vb = model_file::open(source, model, Part::Encoder)?;
        unread(&vb, |vb| {
            engine::load_encoder(vb, &config)
                .map(drop)
                .map_err(|e| e.to_string())
        })
        .map_err(invalid)?
    } else {
        HashSet::new()
    };

    let mut names: Vec<String> = file.names().into_iter().map(str::to_string).collect();
    names.sort();
    let (mut model_tensors, mut encoder_tensors) = (Vec::new(), Vec::new());
    let mut dropped = Vec::new();
    for name in names {
        let Some(mapped) = model_file::remap_key(&name) else {
            dropped.push(name);
            continue;
        };
        let in_model = !model_unread.contains(&mapped);
        let in_encoder = with_encoder && !encoder_unread.contains(&mapped);
        let part = match (in_model, in_encoder) {
            (false, false) => {
                dropped.push(name);
                continue;
            }
            (true, false) => &mut model_tensors,
            (false, true) => &mut encoder_tensors,
            // Not so in Kyutai's models: the encoder is all Mimi's own.
            (true, true) => return Err(invalid(format!("{name} is read by both parts"))),
        };
        let tensor = packed_tensor(&vb, &file, &name, &mapped).map_err(invalid)?;
        part.push((name, tensor));
    }
    drop(vb);
    drop(bytes);

    let model_partial = model_out.with_extension("partial");
    write_gguf(&model_partial, model, Part::Model, &model_tensors)?;
    // Loaded back as the phone will, every tensor read.
    let vb = model_file::open(&model_partial, model, Part::Model)?;
    load_model::<engine::Q>(&vb, &config).map_err(invalid)?;
    vb.check_all_used()
        .map_err(|e| invalid(format!("the model file has tensors it does not read: {e}")))?;
    drop(vb);

    let encoder_partial = encoder_out.with_extension("partial");
    if with_encoder {
        write_gguf(&encoder_partial, model, Part::Encoder, &encoder_tensors)?;
        let vb = model_file::open(&encoder_partial, model, Part::Encoder)?;
        engine::load_encoder(&vb, &config).map_err(|e| invalid(e.to_string()))?;
        vb.check_all_used().map_err(|e| {
            invalid(format!(
                "the encoder file has tensors it does not read: {e}"
            ))
        })?;
    }

    let model = finish(&model_partial, model_out, &model_tensors)?;
    let encoder = if with_encoder {
        Some(finish(&encoder_partial, encoder_out, &encoder_tensors)?)
    } else {
        None
    };
    Ok(Packed {
        model,
        encoder,
        dropped,
    })
}

/// Writes the `tokenizer.json` of `model` to `destination`, from Kyutai's tokenizer file at
/// `source`: the English model's SentencePiece `tokenizer.model`, converted, or the
/// `tokenizer.json` of the others, copied. It is read back as the engine reads it before it is
/// renamed into place. Returns its size.
pub fn tokenizer(model: Model, source: &Path, destination: &Path) -> Result<u64> {
    let spec = model.spec();
    let invalid = |reason: String| Error::InvalidTokenizer {
        path: source.to_path_buf(),
        reason,
    };
    let len = std::fs::metadata(source)
        .map_err(|e| Error::io(source, e))?
        .len();
    if len > MAX_TOKENIZER_BYTES {
        return Err(invalid(format!("{len} bytes is too big for a tokenizer")));
    }
    let bytes = std::fs::read(source).map_err(|e| Error::io(source, e))?;
    let json = match spec.tokenizer {
        TokenizerKind::SentencePiece => {
            let json = spm::to_tokenizer_json(&bytes).map_err(invalid)?;
            serde_json::to_vec(&json).map_err(|e| invalid(e.to_string()))?
        }
        TokenizerKind::Json => bytes,
    };
    let partial = destination.with_extension("partial");
    std::fs::write(&partial, &json).map_err(|e| Error::io(&partial, e))?;
    if let Err(e) = Tokenizer::load(&partial, spec.n_bins) {
        let _ = std::fs::remove_file(&partial);
        return Err(e);
    }
    std::fs::rename(&partial, destination).map_err(|e| Error::io(destination, e))?;
    Ok(json.len() as u64)
}

/// A built-in voice, cloned from the first [`KYUTAI_EXPORT_SECONDS`] of a recording: mono
/// samples at `sample_rate` Hz. [`crate::Engine::clone_voice`] stops at 8 s, for the phone's
/// sake; this is for a desktop, where cloning 30 s peaks at about 4 GB.
pub fn voice(engine: &Engine, samples: &[f32], sample_rate: u32) -> Result<Voice> {
    engine.clone_voice_up_to(samples, sample_rate, KYUTAI_EXPORT_SECONDS)
}

/// The xn-ptts names of the tensors in `vb` that `load` does not read.
fn unread(
    vb: &VarPath<CpuDevice>,
    load: impl FnOnce(&VarPath<CpuDevice>) -> std::result::Result<(), String>,
) -> std::result::Result<HashSet<String>, String> {
    load(vb)?;
    let unread = RefCell::new(HashSet::new());
    vb.check_all_used_with_ignore(|name| {
        unread.borrow_mut().insert(name.to_string());
        true
    })
    .map_err(|e| e.to_string())?;
    Ok(unread.into_inner())
}

/// The tensor Kyutai names `name` (xn-ptts's `mapped`), as a packed file holds it: in q8_0 if
/// the runtime quantizes it, in its source type otherwise.
fn packed_tensor(
    vb: &VarPath<CpuDevice>,
    file: &SafeTensors,
    name: &str,
    mapped: &str,
) -> std::result::Result<QTensor, String> {
    let view = file.tensor(name).map_err(|e| e.to_string())?;
    let shape = view.shape().to_vec();
    if is_quantized(mapped) {
        // What `QLinear::from_linear` does with the f32 weight at load.
        let weight = vb
            .tensor::<f32>(mapped, shape.clone())
            .map_err(|e| e.to_string())?;
        let values = weight.to_vec().map_err(|e| e.to_string())?;
        return QTensor::quantize_f32(&values, weight.shape(), GgmlDType::Q8_0)
            .map_err(|e| e.to_string());
    }
    let dtype = match view.dtype() {
        Dtype::F32 => GgmlDType::F32,
        Dtype::F16 => GgmlDType::F16,
        Dtype::BF16 => GgmlDType::BF16,
        other => return Err(format!("{name} has type {other:?}")),
    };
    ggml_file::qtensor_from_ggml(dtype, view.data(), shape).map_err(|e| e.to_string())
}

/// Writes `tensors` as the packed file of `part` of `model` at `path`, synced to disk.
fn write_gguf(path: &Path, model: Model, part: Part, tensors: &[(String, QTensor)]) -> Result<()> {
    let written = std::fs::File::create(path).map_err(|e| Error::io(path, e))?;
    let mut out = std::io::BufWriter::new(written);
    let name = Value::String(model.name().into());
    let part = Value::String(part.name().into());
    let version = Value::U32(VERSION);
    let refs: Vec<(&str, &QTensor)> = tensors.iter().map(|(n, t)| (n.as_str(), t)).collect();
    gguf_file::write(
        &mut out,
        &[
            (MODEL_KEY, &name),
            (PART_KEY, &part),
            (VERSION_KEY, &version),
        ],
        &refs,
    )?;
    out.into_inner()
        .map_err(|e| Error::io(path, e.into_error()))?
        .sync_all()
        .map_err(|e| Error::io(path, e))
}

/// Renames the checked `partial` file into place at `destination`.
fn finish(partial: &Path, destination: &Path, tensors: &[(String, QTensor)]) -> Result<PackedFile> {
    std::fs::rename(partial, destination).map_err(|e| Error::io(destination, e))?;
    let bytes = std::fs::metadata(destination)
        .map_err(|e| Error::io(destination, e))?
        .len();
    Ok(PackedFile {
        path: destination.to_path_buf(),
        tensors: tensors.len(),
        quantized: tensors
            .iter()
            .filter(|(_, t)| t.dtype() == GgmlDType::Q8_0)
            .count(),
        bytes,
    })
}

/// Whether the runtime's int8 mode quantizes the tensor named `name` (xn-ptts's name): the
/// linears that `StreamingMultiheadAttention` and `StreamingTransformerLayer` of the flow LM
/// load through `BackendQ::linear_load`. Mimi's transformers load theirs unquantized.
fn is_quantized(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("flow_lm.transformer.layers.") else {
        return false;
    };
    let Some((layer, linear)) = rest.split_once('.') else {
        return false;
    };
    layer.parse::<usize>().is_ok()
        && matches!(
            linear,
            "self_attn.in_proj.weight"
                | "self_attn.out_proj.weight"
                | "linear1.weight"
                | "linear2.weight"
        )
}

/// Loads the model (what speaking needs) from `vb`, marking what it reads.
fn load_model<Q: xn::BackendQ<B = CpuDevice>>(
    vb: &VarPath<CpuDevice>,
    config: &TTSConfig,
) -> std::result::Result<(), String> {
    struct NoTokenizer;
    impl ptts::Tokenizer for NoTokenizer {
        fn encode(&self, _: &str) -> xn::Result<Vec<u32>> {
            xn::bail!("packing tokenizes nothing")
        }
        fn decode(&self, _: &[u32]) -> xn::Result<String> {
            xn::bail!("packing tokenizes nothing")
        }
    }
    TTSModel::<Q>::load(vb, Box::new(NoTokenizer), config, &HashMap::new())
        .map(drop)
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_flow_lm_transformer_linears_are_quantized() {
        for name in [
            "flow_lm.transformer.layers.0.self_attn.in_proj.weight",
            "flow_lm.transformer.layers.7.self_attn.out_proj.weight",
            "flow_lm.transformer.layers.3.linear1.weight",
            "flow_lm.transformer.layers.11.linear2.weight",
        ] {
            assert!(is_quantized(name), "{name}");
        }
        for name in [
            "flow_lm.transformer.layers.0.norm1.weight",
            "flow_lm.conditioner.embed.weight",
            "flow_lm.flow_net.res_blocks.0.mlp.0.weight",
            "mimi.decoder_transformer.transformer.layers.0.linear1.weight",
            "mimi.encoder_transformer.transformer.layers.0.self_attn.in_proj.weight",
            "flow_lm.transformer.layers.x.linear1.weight",
        ] {
            assert!(!is_quantized(name), "{name}");
        }
    }
}
