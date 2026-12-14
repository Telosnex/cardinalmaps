//! Browser voice preview. The JS worker checks the pinned model digests before loading.
#![cfg(target_arch = "wasm32")]

use speech::{DEFAULT_PITCH, DEFAULT_SPEED, Engine, Voice};
use std::ops::ControlFlow;
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
pub struct Preview {
    engine: Engine,
    voice: Voice,
}

#[wasm_bindgen]
impl Preview {
    #[wasm_bindgen(constructor)]
    pub fn new(weights: Vec<u8>, tokenizer: &[u8], latents: &[f32]) -> Result<Preview, JsError> {
        let (engine, voice) = Engine::web_preview(weights, tokenizer, latents)
            .map_err(|e| JsError::new(&e.to_string()))?;
        Ok(Self { engine, voice })
    }

    pub fn speak(&self, text: &str) -> Result<Vec<f32>, JsError> {
        let mut pcm = vec![];
        self.engine
            .synthesize(&self.voice, text, DEFAULT_SPEED, DEFAULT_PITCH, |audio| {
                pcm.extend_from_slice(audio);
                ControlFlow::Continue(())
            })
            .map_err(|e| JsError::new(&e.to_string()))?;
        Ok(pcm)
    }
}
