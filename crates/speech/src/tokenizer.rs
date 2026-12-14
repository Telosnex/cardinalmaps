//! The model's tokenizer, a Hugging Face `tokenizer.json` read by the pure-Rust `tokenizers`
//! crate: Kyutai's own file for the 100M models, or the one the pack tool converts from the
//! English model's SentencePiece `tokenizer.model` (see `spm`). Adapted from Kyutai's
//! `rust/src/tokenizer.rs`.

use crate::{Error, Model, Result};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::sync::Arc;

/// Tokenizer files are tens or hundreds of kilobytes; anything far bigger is not one.
pub(crate) const MAX_TOKENIZER_BYTES: u64 = 64 << 20;

pub(crate) struct Tokenizer(tokenizers::Tokenizer);

impl Tokenizer {
    /// The token IDs must match the rows of the model's text embedding table.
    pub fn load(path: &Path, model: Model) -> Result<Self> {
        let invalid = |reason: String| Error::InvalidTokenizer {
            path: path.to_path_buf(),
            reason,
        };
        let len = std::fs::metadata(path)
            .map_err(|e| Error::io(path, e))?
            .len();
        if len > MAX_TOKENIZER_BYTES {
            return Err(invalid(format!("{len} bytes is too big for a tokenizer")));
        }
        let bytes = std::fs::read(path).map_err(|e| Error::io(path, e))?;
        Self::from_bytes(&bytes, model, path)
    }

    pub(crate) fn from_bytes(bytes: &[u8], model: Model, path: &Path) -> Result<Self> {
        let n_bins = model.spec().n_bins;
        let invalid = |reason: String| Error::InvalidTokenizer {
            path: path.to_path_buf(),
            reason,
        };
        let tokenizer = tokenizers::Tokenizer::from_bytes(bytes).map_err(|e| {
            if bytes.first() == Some(&b'{') {
                invalid(e.to_string())
            } else {
                invalid(
                    "not a tokenizer.json (a SentencePiece tokenizer.model must be converted \
                     by the pack tool first)"
                        .into(),
                )
            }
        })?;
        let vocab_size = tokenizer.get_vocab_size(true);
        if vocab_size != n_bins {
            return Err(invalid(format!(
                "it has {vocab_size} tokens where the model has {n_bins}"
            )));
        }
        // Both languages have 4000 tokens. Check their mapping independently of JSON formatting.
        let mut digest = Sha256::new();
        for id in 0..n_bins {
            let piece = tokenizer
                .id_to_token(id as u32)
                .ok_or_else(|| invalid(format!("missing token {id}")))?;
            digest.update(piece.as_bytes());
            digest.update([0]);
        }
        let found: String = digest
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        if found != model.spec().vocab_sha256 {
            return Err(invalid(format!("the vocabulary does not match {model}")));
        }
        Ok(Self(tokenizer))
    }

    pub fn encode(&self, text: &str) -> Result<Vec<u32>> {
        // `add_special_tokens` as in Python's `Tokenizer.encode` default.
        Ok(self
            .0
            .encode(text, true)
            .map_err(|e| Error::Runtime(format!("cannot tokenize: {e}")))?
            .get_ids()
            .to_vec())
    }

    pub fn decode(&self, ids: &[u32]) -> Result<String> {
        self.0
            .decode(ids, true)
            .map_err(|e| Error::Runtime(format!("cannot decode tokens: {e}")))
    }
}

impl crate::text::TextTokenizer for Tokenizer {
    fn encode(&self, text: &str) -> Result<Vec<u32>> {
        Tokenizer::encode(self, text)
    }

    fn decode(&self, tokens: &[u32]) -> Result<String> {
        Tokenizer::decode(self, tokens)
    }
}

/// The tokenizer as xn-ptts's flow LM holds it, shared with the text chunking.
pub(crate) struct SharedTokenizer(pub Arc<Tokenizer>);

impl ptts::Tokenizer for SharedTokenizer {
    fn encode(&self, text: &str) -> xn::Result<Vec<u32>> {
        self.0
            .encode(text)
            .map_err(|e| xn::Error::msg(e.to_string()))
    }

    fn decode(&self, tokens: &[u32]) -> xn::Result<String> {
        self.0
            .decode(tokens)
            .map_err(|e| xn::Error::msg(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_file_is_an_io_error() {
        let path = Path::new("/nonexistent/tokenizer.json");
        assert!(matches!(
            Tokenizer::load(path, Model::English18m),
            Err(Error::Io { .. })
        ));
    }

    #[test]
    fn garbage_is_not_a_tokenizer() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tokenizer.json");
        for bytes in [&b"\x08\x96\x01 a protobuf"[..], b"{\"not\": 1}", b""] {
            std::fs::write(&path, bytes).unwrap();
            assert!(
                matches!(
                    Tokenizer::load(&path, Model::English18m),
                    Err(Error::InvalidTokenizer { .. })
                ),
                "{bytes:?}"
            );
        }
        std::fs::write(&path, b"\x0a\x09\x0a\x05<unk>").unwrap();
        let Err(Error::InvalidTokenizer { reason, .. }) = Tokenizer::load(&path, Model::English18m)
        else {
            panic!("a SentencePiece model loaded");
        };
        assert!(reason.contains("pack tool"), "{reason}");
    }
}
