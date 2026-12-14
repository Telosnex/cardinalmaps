import init, { Preview } from "./vendor/speech_web.js";

async function model(name, digest) {
  const response = await fetch("/voice-model/" + name, { redirect: "error" });
  if (!response.ok) throw Error();
  const bytes = await response.arrayBuffer();
  const hash = new Uint8Array(await crypto.subtle.digest("SHA-256", bytes));
  if (Array.from(hash, b => b.toString(16).padStart(2, "0")).join("") !== digest) throw Error();
  return new Uint8Array(bytes);
}

let speaker;
self.onmessage = async ({ data: { voice, text } }) => {
  try {
    if (!speaker) {
      const [weights, tokenizer] = await Promise.all([
        model("model.gguf", "9e2bb7e470cbba485165b148b0b9f5c8b23e9f911607e44bde84cd462ee4f79b"),
        model("tokenizer.json", "cd63159699cdf6eba9125ebbd5f9d88b97db6925f9fe4bdf71d6a662272e751e"),
        init(),
      ]);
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
