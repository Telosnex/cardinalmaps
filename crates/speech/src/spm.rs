//! Converting a SentencePiece unigram model (Kyutai's English `tokenizer.model`) to the
//! Hugging Face `tokenizer.json` the runtime reads, so that the phone needs no C++.
//!
//! The model file is a protobuf `ModelProto`, read here with a minimal reader of the few fields
//! that matter: the pieces with their scores and kinds, the trainer's model type and byte
//! fallback, and the normalizer's options. Only the options Kyutai's model has are supported,
//! and anything else is refused rather than converted into a tokenizer that encodes otherwise:
//!
//! - unigram, with byte fallback: a character no piece covers becomes its UTF-8 bytes;
//! - the `identity` normalizer: the text is not rewritten, so no NFKC table;
//! - `add_dummy_prefix` on and `remove_extra_whitespaces` off: one space goes before the text
//!   and every space is kept, so the eight spaces put before short inputs count;
//! - spaces escaped to `▁` (U+2581), as pieces spell them.
//!
//! In `tokenizer.json` terms that is a normalizer replacing each space with `▁` and then
//! prepending one `▁`, no pre-tokenizer, and a `Unigram` model with byte fallback. (The
//! `Metaspace` pre-tokenizer does not fit: it skips the prefix when the text starts with a
//! space.) SentencePiece keeps control, unknown and unused pieces out of the lattice; the
//! `Unigram` model has no such kinds, so those pieces are renamed with a private-use prefix,
//! keeping their ids, which no text spells.
//!
//! The converted tokenizer gives the same ids as SentencePiece on the inputs the engine gives
//! it, chunks of at most 50 tokens (see the test in `src/tests.rs`). It differs in two cases
//! the engine does not meet. Text that spells a byte piece, such as `<0x41>`, is that piece,
//! as byte fallback finds byte pieces by name and they cannot be renamed. And on inputs of
//! thousands of tokens, a few near-ties between segmentations (scores within 0.003) resolve
//! the other way, SentencePiece summing scores in f32 and `tokenizers` in f64.

use serde_json::{Value, json};

/// SentencePiece's `ModelProto.SentencePiece.Type`.
const NORMAL: u64 = 1;
const UNKNOWN: u64 = 2;
const CONTROL: u64 = 3;
const USER_DEFINED: u64 = 4;
const UNUSED: u64 = 5;
const BYTE: u64 = 6;

/// `TrainerSpec.ModelType.UNIGRAM`.
const UNIGRAM: u64 = 1;

/// What renamed pieces start with: the last code point of the private use area, which no text
/// the app speaks has.
const HIDDEN_PREFIX: char = '\u{f8ff}';

/// The `tokenizer.json` of the SentencePiece model `bytes`, or why it cannot be converted.
pub(crate) fn to_tokenizer_json(bytes: &[u8]) -> Result<Value, String> {
    let mut pieces = Vec::new();
    let mut trainer = None;
    let mut normalizer = None;
    for field in Fields(bytes) {
        match field? {
            (1, Wire::Bytes(piece)) => pieces.push(read_piece(piece)?),
            (2, Wire::Bytes(spec)) => trainer = Some(spec),
            (3, Wire::Bytes(spec)) => normalizer = Some(spec),
            _ => {}
        }
    }
    check_trainer(trainer.unwrap_or_default())?;
    check_normalizer(normalizer.unwrap_or_default())?;

    let mut unk_id = None;
    let mut bytes_found = 0;
    let mut vocab = Vec::with_capacity(pieces.len());
    for (id, (piece, score, kind)) in pieces.into_iter().enumerate() {
        let piece = match kind {
            NORMAL => piece,
            BYTE if is_byte_piece(&piece) => {
                bytes_found += 1;
                piece
            }
            UNKNOWN if unk_id.is_none() => {
                unk_id = Some(id);
                format!("{HIDDEN_PREFIX}{piece}")
            }
            CONTROL | UNUSED => format!("{HIDDEN_PREFIX}{piece}"),
            USER_DEFINED => {
                return Err(format!(
                    "piece {piece:?} is user-defined, which SentencePiece matches before the \
                     unigram model and the conversion does not support"
                ));
            }
            other => return Err(format!("piece {id} {piece:?} has kind {other}")),
        };
        vocab.push(json!([piece, score as f64]));
    }
    let unk_id = unk_id.ok_or("it has no unknown piece")?;
    if bytes_found != 256 {
        return Err(format!(
            "byte fallback needs the 256 byte pieces, and it has {bytes_found}"
        ));
    }
    Ok(json!({
        "version": "1.0",
        "truncation": null,
        "padding": null,
        "added_tokens": [],
        "normalizer": {
            "type": "Sequence",
            "normalizers": [
                { "type": "Replace", "pattern": { "String": " " }, "content": "\u{2581}" },
                { "type": "Prepend", "prepend": "\u{2581}" },
            ],
        },
        "pre_tokenizer": null,
        "post_processor": null,
        "decoder": {
            "type": "Sequence",
            "decoders": [
                { "type": "Replace", "pattern": { "String": "\u{2581}" }, "content": " " },
                { "type": "ByteFallback" },
                { "type": "Fuse" },
                { "type": "Strip", "content": " ", "start": 1, "stop": 0 },
            ],
        },
        "model": {
            "type": "Unigram",
            "unk_id": unk_id,
            "vocab": vocab,
            "byte_fallback": true,
        },
    }))
}

/// A piece's text, score and kind (`SentencePiece` fields 1, 2 and 3; the kind is `NORMAL`
/// when absent).
fn read_piece(bytes: &[u8]) -> Result<(String, f32, u64), String> {
    let (mut piece, mut score, mut kind) = (None, 0.0, NORMAL);
    for field in Fields(bytes) {
        match field? {
            (1, Wire::Bytes(text)) => {
                piece = Some(
                    String::from_utf8(text.to_vec())
                        .map_err(|_| "a piece is not UTF-8".to_string())?,
                );
            }
            (2, Wire::Fixed32(bits)) => score = f32::from_bits(bits),
            (3, Wire::Varint(value)) => kind = value,
            _ => {}
        }
    }
    let piece = piece.ok_or("a piece has no text")?;
    if !score.is_finite() {
        return Err(format!("piece {piece:?} has score {score}"));
    }
    Ok((piece, score, kind))
}

/// `TrainerSpec`: a unigram model (field 3) with byte fallback (field 35).
fn check_trainer(bytes: &[u8]) -> Result<(), String> {
    let (mut model_type, mut byte_fallback) = (UNIGRAM, false);
    for field in Fields(bytes) {
        match field? {
            (3, Wire::Varint(value)) => model_type = value,
            (35, Wire::Varint(value)) => byte_fallback = value != 0,
            _ => {}
        }
    }
    if model_type != UNIGRAM {
        return Err(format!("its model type is {model_type}, not unigram"));
    }
    if !byte_fallback {
        return Err("it has no byte fallback".into());
    }
    Ok(())
}

/// `NormalizerSpec`: the `identity` rule (fields 1 and 2), a dummy prefix (3), every space kept
/// (4) and escaped (5). Absent booleans are true, as in SentencePiece's schema.
fn check_normalizer(bytes: &[u8]) -> Result<(), String> {
    let (mut name, mut charsmap) = ("", 0);
    let (mut dummy_prefix, mut remove_extra_spaces, mut escape_spaces) = (true, true, true);
    for field in Fields(bytes) {
        match field? {
            (1, Wire::Bytes(value)) => name = std::str::from_utf8(value).unwrap_or("?"),
            (2, Wire::Bytes(value)) => charsmap = value.len(),
            (3, Wire::Varint(value)) => dummy_prefix = value != 0,
            (4, Wire::Varint(value)) => remove_extra_spaces = value != 0,
            (5, Wire::Varint(value)) => escape_spaces = value != 0,
            _ => {}
        }
    }
    if name != "identity" || charsmap != 0 {
        return Err(format!(
            "its normalizer is {name:?}, which rewrites text; only identity is supported"
        ));
    }
    if !dummy_prefix || remove_extra_spaces || !escape_spaces {
        return Err(format!(
            "its normalizer has add_dummy_prefix {dummy_prefix}, remove_extra_whitespaces \
             {remove_extra_spaces} and escape_whitespaces {escape_spaces}; only true, false \
             and true are supported"
        ));
    }
    Ok(())
}

/// Whether `piece` is a byte piece's name, `<0x00>` to `<0xFF>`, as byte fallback looks
/// them up.
fn is_byte_piece(piece: &str) -> bool {
    piece.len() == 6
        && piece.starts_with("<0x")
        && piece.ends_with('>')
        && piece[3..5]
            .chars()
            .all(|c| c.is_ascii_digit() || ('A'..='F').contains(&c))
}

/// A protobuf field's value, by wire type.
enum Wire<'a> {
    Varint(u64),
    Fixed64,
    Bytes(&'a [u8]),
    Fixed32(u32),
}

/// The fields of a protobuf message, as (number, value), or an error where it is cut short.
struct Fields<'a>(&'a [u8]);

impl<'a> Iterator for Fields<'a> {
    type Item = Result<(u64, Wire<'a>), String>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.0.is_empty() {
            return None;
        }
        let field = self.field();
        if field.is_err() {
            // Nothing more is read after an error.
            self.0 = &[];
        }
        Some(field)
    }
}

impl<'a> Fields<'a> {
    fn field(&mut self) -> Result<(u64, Wire<'a>), String> {
        let key = self.varint()?;
        let value = match key & 7 {
            0 => Wire::Varint(self.varint()?),
            1 => {
                self.take(8)?;
                Wire::Fixed64
            }
            2 => {
                let len = self.varint()?;
                let len = usize::try_from(len).map_err(|_| "a field is too long")?;
                Wire::Bytes(self.take(len)?)
            }
            5 => {
                let bytes = self.take(4)?.try_into().expect("four bytes");
                Wire::Fixed32(u32::from_le_bytes(bytes))
            }
            other => return Err(format!("protobuf wire type {other} is not supported")),
        };
        Ok((key >> 3, value))
    }

    fn varint(&mut self) -> Result<u64, String> {
        let mut value = 0u64;
        for shift in (0..64).step_by(7) {
            let (&byte, rest) = self.0.split_first().ok_or("the file is cut short")?;
            self.0 = rest;
            value |= u64::from(byte & 0x7f) << shift;
            if byte < 0x80 {
                return Ok(value);
            }
        }
        Err("a varint is longer than 64 bits".into())
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], String> {
        if len > self.0.len() {
            return Err("the file is cut short".into());
        }
        let (taken, rest) = self.0.split_at(len);
        self.0 = rest;
        Ok(taken)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Protobuf encoding, enough to write test models.
    fn varint(mut value: u64, out: &mut Vec<u8>) {
        while value >= 0x80 {
            out.push((value as u8) | 0x80);
            value >>= 7;
        }
        out.push(value as u8);
    }

    fn bytes_field(number: u64, bytes: &[u8], out: &mut Vec<u8>) {
        varint(number << 3 | 2, out);
        varint(bytes.len() as u64, out);
        out.extend_from_slice(bytes);
    }

    fn varint_field(number: u64, value: u64, out: &mut Vec<u8>) {
        varint(number << 3, out);
        varint(value, out);
    }

    fn piece(text: &str, score: f32, kind: u64) -> Vec<u8> {
        let mut out = Vec::new();
        bytes_field(1, text.as_bytes(), &mut out);
        varint(2 << 3 | 5, &mut out);
        out.extend(score.to_le_bytes());
        varint_field(3, kind, &mut out);
        out
    }

    /// A model like Kyutai's: unknown, control and byte pieces, then a few normal ones.
    fn model(normalizer_name: &str, remove_extra_spaces: u64) -> Vec<u8> {
        let mut out = Vec::new();
        bytes_field(1, &piece("<unk>", 0.0, UNKNOWN), &mut out);
        bytes_field(1, &piece("<s>", 0.0, CONTROL), &mut out);
        for byte in 0..=255u8 {
            bytes_field(1, &piece(&format!("<0x{byte:02X}>"), 0.0, BYTE), &mut out);
        }
        for (text, score) in [("\u{2581}", -2.0), ("\u{2581}a", -3.0), ("b", -4.0)] {
            bytes_field(1, &piece(text, score, NORMAL), &mut out);
        }
        let mut trainer = Vec::new();
        varint_field(3, UNIGRAM, &mut trainer);
        varint_field(35, 1, &mut trainer);
        bytes_field(2, &trainer, &mut out);
        let mut normalizer = Vec::new();
        bytes_field(1, normalizer_name.as_bytes(), &mut normalizer);
        varint_field(3, 1, &mut normalizer);
        varint_field(4, remove_extra_spaces, &mut normalizer);
        bytes_field(3, &normalizer, &mut out);
        out
    }

    fn tokenizer(json: &Value) -> tokenizers::Tokenizer {
        tokenizers::Tokenizer::from_bytes(serde_json::to_vec(json).unwrap()).unwrap()
    }

    #[test]
    fn a_model_like_kyutais_converts_and_encodes_as_sentencepiece_would() {
        let json = to_tokenizer_json(&model("identity", 0)).unwrap();
        let tokenizer = tokenizer(&json);
        assert_eq!(tokenizer.get_vocab_size(true), 2 + 256 + 3);
        let ids = |text: &str| tokenizer.encode(text, true).unwrap().get_ids().to_vec();
        let (space, space_a, b) = (258, 259, 260);
        // The dummy prefix, every space kept, and `c` as its byte.
        assert_eq!(ids("ab"), [space_a, b]);
        assert_eq!(ids("  a"), [space, space, space_a]);
        assert_eq!(ids("c"), [space, 2 + 0x63]);
        // Control pieces are not matched in text.
        assert!(!ids("<s>").contains(&1));
        assert_eq!(
            tokenizer.decode(&[space_a, b, 2 + 0x63], true).unwrap(),
            "abc"
        );
    }

    #[test]
    fn other_normalizers_and_damaged_files_are_refused() {
        assert!(
            to_tokenizer_json(&model("nmt_nfkc", 0))
                .unwrap_err()
                .contains("identity")
        );
        assert!(
            to_tokenizer_json(&model("identity", 1))
                .unwrap_err()
                .contains("remove_extra_whitespaces")
        );
        let whole = model("identity", 0);
        assert!(to_tokenizer_json(&whole[..whole.len() - 3]).is_err());
        assert!(to_tokenizer_json(b"not a model").is_err());
        assert!(to_tokenizer_json(&[0xff; 12]).is_err());
        // An empty message has no unknown piece.
        assert!(to_tokenizer_json(b"").is_err());
    }
}
