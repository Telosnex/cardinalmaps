//! The model's tokenizer, a Hugging Face `tokenizer.json` read by the pure-Rust `tokenizers`
//! crate: Kyutai's own file for the 100M models, or the one the pack tool converts from the
//! English model's SentencePiece `tokenizer.model` (see `spm`). Adapted from Kyutai's
//! `rust/src/tokenizer.rs`.

use crate::{Error, Result};
use std::path::Path;
use std::sync::Arc;

/// Tokenizer files are tens or hundreds of kilobytes; anything far bigger is not one.
pub(crate) const MAX_TOKENIZER_BYTES: u64 = 64 << 20;

pub(crate) struct Tokenizer(tokenizers::Tokenizer);

impl Tokenizer {
    /// Reads the `tokenizer.json` at `path`, which must have the `n_bins` tokens the model's
    /// text table was trained for.
    pub fn load(path: &Path, n_bins: usize) -> Result<Self> {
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
        let tokenizer = tokenizers::Tokenizer::from_bytes(&bytes).map_err(|e| {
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
        assert!(matches!(Tokenizer::load(path, 4000), Err(Error::Io { .. })));
    }

    #[test]
    fn garbage_is_not_a_tokenizer() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tokenizer.json");
        for bytes in [&b"\x08\x96\x01 a protobuf"[..], b"{\"not\": 1}", b""] {
            std::fs::write(&path, bytes).unwrap();
            assert!(
                matches!(
                    Tokenizer::load(&path, 4000),
                    Err(Error::InvalidTokenizer { .. })
                ),
                "{bytes:?}"
            );
        }
        std::fs::write(&path, b"\x0a\x09\x0a\x05<unk>").unwrap();
        let Err(Error::InvalidTokenizer { reason, .. }) = Tokenizer::load(&path, 4000) else {
            panic!("a SentencePiece model loaded");
        };
        assert!(reason.contains("pack tool"), "{reason}");
    }
}
