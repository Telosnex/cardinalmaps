# Notices

This crate is licensed GPL-3.0-only. Parts of it are adapted from code under the MIT license,
whose notice follows.

## Kyutai's pocket-tts

From [kyutai-labs/pocket-tts](https://github.com/kyutai-labs/pocket-tts) at commit
`e6d97d446bb145d0f188088e8f589753354ffe09`, the Rust binary in its `rust/` directory:

| This crate | Adapted from |
|---|---|
| `src/text.rs` | `rust/src/text.rs`: text preparation and sentence chunking, with its tests |
| `src/tokenizer.rs` | `rust/src/tokenizer.rs` |
| `src/engine.rs` | `rust/src/model.rs`: generation, decoding as latents come, cloning |
| `src/voice.rs` | `rust/src/model.rs`: reading and writing voice states (`import_state`, `VoiceState::export`) |
| `src/model_file.rs` | `rust/src/weights.rs`: the mapping of tensor names (`remap_key`) |
| `src/config.rs` | `rust/src/config.rs` (`Config::to_ptts`), applied to `pocket_tts/config/english_18m_2026-10.yaml`, `pocket_tts/config/english_2026-10.yaml` and `pocket_tts/config/french.yaml` |
| `src/audio.rs` | `rust/src/audio.rs`: `end_on_pause` |

## xn-ptts

From [gabrieldemarmiesse/xn-ptts](https://github.com/gabrieldemarmiesse/xn-ptts) (a fork of
[gradium-ai/xn-ptts](https://github.com/gradium-ai/xn-ptts)) at commit
`7efa26973f81bba42cf2ace8da2c1eb9b605d54d`, licensed MIT OR Apache-2.0, used here under MIT:
`resample` in `src/audio.rs`, from `ptts/src/audio.rs`.

## The MIT license

Permission is hereby granted, free of charge, to any person obtaining a copy of this software
and associated documentation files (the "Software"), to deal in the Software without
restriction, including without limitation the rights to use, copy, modify, merge, publish,
distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the
Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or
substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING
BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND
NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM,
DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.

## Model weights

No weights are in this repository. Kyutai's weights and voices have their own terms, on their
Hugging Face pages; the files `examples/pack.rs` writes are derived from them.

## Built-in voices

No recordings are in this repository either. The built-in voices `pack release` makes are
cloned from recordings in Kyutai's [kyutai/tts-voices](https://huggingface.co/kyutai/tts-voices)
repository, which `voices.json` lists one by one, with the file, its revision and digest, its
licence and the credit the app shows:

- `alba`: voiced by Alba MacKenna, CC BY 4.0.
- `anna`, `azelma`, `charles`, `eponine`, `eve`, `fantine`, `george`, `jane`, `mary`,
  `michael`, `paul`, `vera`: from the CSTR VCTK Corpus (University of Edinburgh), CC BY 4.0,
  in the enhanced versions Kyutai made.
- `bill_boerst`, `caro_davy`, `peter_yearsley`, `stuart_bell`: from Voice-Zero, a selection of
  LibriVox voices, CC0.
- `javert`, `marius`: from Kyutai's Unmute Voice Donation Project, CC0.
- `estelle`: Kyutai's own recording, CC0.

Kyutai's other voices are left out: `cosette` and `jean` are licensed for non-commercial use
only, and the licences of `giovanni`, `lola`, `juergen`, `rafael` and `daan` are not stated.
