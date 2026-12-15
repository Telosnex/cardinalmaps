import init, { Preview } from "./vendor/speech_web.js";

import { modelFiles } from "./voice-model.js";

let speaker;
self.onmessage = async ({ data: { voice, text } }) => {
  try {
    if (!speaker) {
      const [[weights, tokenizer]] = await Promise.all([modelFiles(), init()]);
      speaker = new Preview(weights, tokenizer, voice);
    }
    self.postMessage("ready");
    const pcm = speaker.speak(text);
    if (!pcm.length || !pcm.every(Number.isFinite)) throw Error();
    self.postMessage(pcm, [pcm.buffer]);
  } catch {
    self.postMessage(null);
  }
};
