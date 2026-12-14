//! Reading a model's weights: the two files [`crate::pack`] writes for the phone (GGUF, the
//! model with the weights the runtime quantizes already in int8, and the speaker encoder), or
//! Kyutai's own `model.safetensors`, which has both.
//!
//! A packed file's header is checked before xn reads it, against the file's length, so that a
//! damaged or foreign file is an error rather than a huge allocation: xn trusts the lengths it
//! reads. Its metadata names the model and the part it holds, which must be those asked for.

use crate::config::Model;
use crate::{Error, Result};
use std::fs::File;
use std::io::{BufReader, Read, Seek};
use std::path::Path;
use xn::CpuDevice;
use xn::nn::{VB, var_builder::Path as VarPath};

/// The metadata key naming the model a packed file holds.
pub(crate) const MODEL_KEY: &str = "cardinal.speech.model";
/// The metadata key naming the part of the model a packed file holds ([`Part::name`]).
pub(crate) const PART_KEY: &str = "cardinal.speech.part";
/// The metadata key of the layout version of a packed file.
pub(crate) const VERSION_KEY: &str = "cardinal.speech.pack_version";
/// The layout [`crate::pack`] writes: Kyutai's tensor names, split into a model file and an
/// encoder file, with xn's int8 blocks for the flow LM's transformer linears and the source's
/// float type for the rest. (Version 1 was a single file.)
pub(crate) const VERSION: u32 = 2;

/// The two files a model is packed into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Part {
    /// What speaking needs: the flow LM, the Mimi decoder, and the speaker projection that
    /// voices saved as latents are rebuilt with.
    Model,
    /// What only cloning needs: Mimi's encoder.
    Encoder,
}

impl Part {
    pub fn name(self) -> &'static str {
        match self {
            Part::Model => "model",
            Part::Encoder => "encoder",
        }
    }
}

/// The GGUF types a packed file may hold: f32, f16, q8_0 and bf16, as ggml numbers them.
const GGML_F32: u32 = 0;
const GGML_F16: u32 = 1;
const GGML_Q8_0: u32 = 8;
const GGML_BF16: u32 = 30;
/// GGUF aligns the tensor data to 32 bytes unless the metadata says otherwise, which a packed
/// file does not.
const GGUF_ALIGNMENT: u64 = 32;

/// The weights of `model` at `path`, under the names xn-ptts loads them by: a packed file of
/// `part`, or Kyutai's file, which has every part.
pub(crate) fn open(path: &Path, model: Model, part: Part) -> Result<VarPath<CpuDevice>> {
    let invalid = |reason: String| Error::InvalidModel {
        path: path.to_path_buf(),
        reason,
    };
    let mut file = File::open(path).map_err(|e| Error::io(path, e))?;
    let mut magic = [0u8; 4];
    let gguf = match file.read_exact(&mut magic) {
        Ok(()) => &magic == b"GGUF",
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => false,
        Err(e) => return Err(Error::io(path, e)),
    };
    let vb = if gguf {
        file.rewind().map_err(|e| Error::io(path, e))?;
        let len = file.metadata().map_err(|e| Error::io(path, e))?.len();
        let mut reader = BufReader::new(file);
        check_packed(&mut reader, len, model, part).map_err(invalid)?;
        reader.rewind().map_err(|e| Error::io(path, e))?;
        VB::load_gguf_with_key_map(reader, CpuDevice, remap_key)
    } else {
        drop(file);
        VB::load_with_key_map(&[path], CpuDevice, remap_key)
    };
    vb.map(VB::root).map_err(|e| invalid(e.to_string()))
}

/// Kyutai's names for the tensors to xn-ptts's, as Kyutai's `rust/src/weights.rs` maps them;
/// `None` drops a tensor the runtime has no use for.
pub(crate) fn remap_key(name: &str) -> Option<String> {
    let name = ptts::loader::remap_key(name)?;
    // pocket-tts prepends `bos_before_voice` to the voice prompt, which xn-ptts models as the
    // sink of the `speaker_wavs` conditioning (`prefix_sinks` in the config).
    if name == "flow_lm.bos_before_voice" {
        return Some("flow_lm.condition_provider.conditioners.speaker_wavs.sink".to_string());
    }
    Some(name)
}

/// Checks a packed file's header against its length `len`: every count and string is bounded,
/// every tensor's data lies in the file, and the metadata names `model`, `part` and this
/// layout.
fn check_packed(
    reader: &mut impl Read,
    len: u64,
    model: Model,
    part: Part,
) -> std::result::Result<(), String> {
    let mut reader = Counting {
        inner: reader,
        read: 0,
    };
    let truncated = |e: std::io::Error| format!("its header is cut short ({e})");
    let magic = reader.u32().map_err(truncated)?;
    let version = reader.u32().map_err(truncated)?;
    if magic != u32::from_le_bytes(*b"GGUF") || version != 3 {
        return Err(format!("not a GGUF v3 file (version {version})"));
    }
    let tensor_count = reader.u64().map_err(truncated)?;
    let metadata_count = reader.u64().map_err(truncated)?;
    if tensor_count > 100_000 || metadata_count > 1_000 {
        return Err(format!(
            "{tensor_count} tensors and {metadata_count} metadata entries are not a model"
        ));
    }
    let (mut packed_model, mut packed_part, mut packed_version) = (None, None, None);
    for _ in 0..metadata_count {
        let key = reader.string(len).map_err(truncated)?;
        match reader.u32().map_err(truncated)? {
            // ggml's U32 and STRING metadata types, the only ones a packed file has.
            4 => {
                let value = reader.u32().map_err(truncated)?;
                if key == VERSION_KEY {
                    packed_version = Some(value);
                }
            }
            8 => {
                let value = reader.string(len).map_err(truncated)?;
                if key == MODEL_KEY {
                    packed_model = Some(value);
                } else if key == PART_KEY {
                    packed_part = Some(value);
                }
            }
            other => return Err(format!("metadata {key:?} has type {other}")),
        }
    }
    match packed_model {
        Some(name)
            if name == model.name() || (part == Part::Encoder && model.shares_encoder(&name)) => {}
        Some(name) => return Err(format!("it holds the model {name}, not {model}")),
        None => return Err("it was not written by the pack tool".into()),
    }
    if packed_version != Some(VERSION) {
        return Err(format!(
            "its layout is version {packed_version:?}, this build reads version {VERSION}"
        ));
    }
    if packed_part.as_deref() != Some(part.name()) {
        return Err(format!(
            "it holds the {} part, not the {} part",
            packed_part.as_deref().unwrap_or("unnamed"),
            part.name()
        ));
    }
    let mut extents = Vec::with_capacity(tensor_count as usize);
    for _ in 0..tensor_count {
        let name = reader.string(len).map_err(truncated)?;
        let n_dims = reader.u32().map_err(truncated)?;
        if n_dims == 0 || n_dims > 4 {
            return Err(format!("tensor {name} has {n_dims} dimensions"));
        }
        let mut elements: u64 = 1;
        let mut innermost = 0;
        for i in 0..n_dims {
            let dim = reader.u64().map_err(truncated)?;
            // GGUF lists the dimensions innermost first.
            if i == 0 {
                innermost = dim;
            }
            elements = elements
                .checked_mul(dim)
                .filter(|&n| n <= len)
                .ok_or(format!("tensor {name} is bigger than the file"))?;
        }
        let dtype = reader.u32().map_err(truncated)?;
        let offset = reader.u64().map_err(truncated)?;
        let bytes = match dtype {
            GGML_F32 => elements * 4,
            GGML_F16 | GGML_BF16 => elements * 2,
            GGML_Q8_0 if innermost % 32 == 0 => elements / 32 * 34,
            GGML_Q8_0 => return Err(format!("tensor {name} has rows of {innermost}, not blocks")),
            other => return Err(format!("tensor {name} has ggml type {other}")),
        };
        extents.push((name, offset, bytes));
    }
    let data_start = reader.read.div_ceil(GGUF_ALIGNMENT) * GGUF_ALIGNMENT;
    for (name, offset, bytes) in extents {
        let end = data_start
            .checked_add(offset)
            .and_then(|start| start.checked_add(bytes));
        if end.is_none_or(|end| end > len) {
            return Err(format!(
                "the file is cut short: tensor {name} is not all there"
            ));
        }
    }
    Ok(())
}

/// A reader that knows how far it has read, and reads GGUF's little-endian fields.
struct Counting<'a, R: Read> {
    inner: &'a mut R,
    read: u64,
}

impl<R: Read> Counting<'_, R> {
    fn bytes<const N: usize>(&mut self) -> std::io::Result<[u8; N]> {
        let mut buf = [0u8; N];
        self.inner.read_exact(&mut buf)?;
        self.read += N as u64;
        Ok(buf)
    }

    fn u32(&mut self) -> std::io::Result<u32> {
        self.bytes().map(u32::from_le_bytes)
    }

    fn u64(&mut self) -> std::io::Result<u64> {
        self.bytes().map(u64::from_le_bytes)
    }

    /// A string of at most 64 KiB and at most the file's length `len`.
    fn string(&mut self, len: u64) -> std::io::Result<String> {
        let n = self.u64()?;
        if n > (64 << 10).min(len) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("a string of {n} bytes"),
            ));
        }
        let mut buf = vec![0u8; n as usize];
        self.inner.read_exact(&mut buf)?;
        self.read += n;
        Ok(String::from_utf8_lossy(&buf).into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xn::quantized::gguf_file::{self, Value};
    use xn::quantized::{GgmlDType, QTensor};

    fn write(path: &Path, model: &str, version: u32, tensors: &[(&str, &QTensor)]) {
        let mut out = std::io::BufWriter::new(File::create(path).unwrap());
        let (model, version) = (Value::String(model.into()), Value::U32(version));
        let part = Value::String(Part::Model.name().into());
        gguf_file::write(
            &mut out,
            &[
                (MODEL_KEY, &model),
                (PART_KEY, &part),
                (VERSION_KEY, &version),
            ],
            tensors,
        )
        .unwrap();
    }

    fn reason(path: &Path, model: Model) -> String {
        reason_for(path, model, Part::Model)
    }

    fn reason_for(path: &Path, model: Model, part: Part) -> String {
        match open(path, model, part) {
            Err(Error::InvalidModel { reason, .. }) => reason,
            Err(other) => panic!("not an invalid model: {other}"),
            Ok(_) => panic!("{} opened", path.display()),
        }
    }

    #[test]
    fn a_missing_file_is_an_io_error() {
        assert!(matches!(
            open(
                Path::new("/nonexistent/model.gguf"),
                Model::English18m,
                Part::Model
            ),
            Err(Error::Io { .. })
        ));
    }

    #[test]
    fn garbage_is_not_a_model() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model");
        for bytes in [
            &b""[..],
            b"GG",
            b"not a model at all",
            &u64::MAX.to_le_bytes(),
        ] {
            std::fs::write(&path, bytes).unwrap();
            reason(&path, Model::English18m);
        }
        // GGUF magic and version, then counts that would have xn allocate without end.
        let mut bytes = b"GGUF".to_vec();
        bytes.extend(3u32.to_le_bytes());
        bytes.extend(1u64.to_le_bytes());
        bytes.extend(1u64.to_le_bytes());
        bytes.extend(u64::MAX.to_le_bytes());
        std::fs::write(&path, &bytes).unwrap();
        reason(&path, Model::English18m);
    }

    #[test]
    fn packs_are_checked_against_their_model_and_length() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.gguf");
        let weights: Vec<f32> = (0..64 * 32).map(|i| i as f32).collect();
        let q8 = QTensor::quantize_f32(&weights, &(64, 32).into(), GgmlDType::Q8_0).unwrap();
        let tensors = [("flow_lm.transformer.layers.0.linear1.weight", &q8)];

        write(&path, "english_18m_2026-10", VERSION, &tensors);
        open(&path, Model::English18m, Part::Model).unwrap();
        assert!(reason(&path, Model::English100m).contains("not english_2026-10"));
        assert!(reason(&path, Model::French).contains("not french"));
        assert!(
            reason_for(&path, Model::English18m, Part::Encoder).contains("not the encoder part")
        );

        write(&path, "english_18m_2026-10", VERSION + 1, &tensors);
        assert!(reason(&path, Model::English18m).contains("version"));

        // Cut short: the header is whole, the data is not.
        write(&path, "english_18m_2026-10", VERSION, &tensors);
        let bytes = std::fs::read(&path).unwrap();
        std::fs::write(&path, &bytes[..bytes.len() - 100]).unwrap();
        assert!(reason(&path, Model::English18m).contains("cut short"));
        std::fs::write(&path, &bytes[..40]).unwrap();
        assert!(reason(&path, Model::English18m).contains("cut short"));
    }
}
