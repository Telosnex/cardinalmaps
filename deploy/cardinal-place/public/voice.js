import { decryptVoice } from "./voice-format.js";

import prompts from "./vendor/prompts.js";

let remaining = [];
let current;
function nextPrompt() {
  if (!remaining.length) {
    do {
      remaining = [...prompts];
      for (let i = remaining.length - 1; i > 0; i--) {
        const j = Math.floor(Math.random() * (i + 1));
        [remaining[i], remaining[j]] = [remaining[j], remaining[i]];
      }
    } while (remaining.at(-1) === current);
  }
  current = remaining.pop();
  document.querySelector("blockquote").textContent = `“${current}”`;
}
nextPrompt();

const button = document.querySelector("#play");
const status = document.querySelector("#status");
const fragment = location.hash.slice(1);
if (/^[\w-]{42}[AEIMQUYcgkosw048]$/.test(fragment)) {
  button.disabled = false;
} else {
  status.textContent = "This link is incomplete. Ask the sender for the full link, including the part after #.";
}

let worker, audio, playing;
async function synthesize() {
  let voice;
  if (!worker) {
    const id = location.pathname.split("/").pop();
    status.textContent = "Opening voice…";
    const response = await fetch("/api/voices/" + id, { redirect: "error" });
    if (!response.ok) throw Error();
    voice = await decryptVoice(new Uint8Array(await response.arrayBuffer()), fragment);
    status.textContent = "Downloading the speech model and player…";
    worker = new Worker("/voice-worker.js", { type: "module" });
  } else {
    nextPrompt();
  }
  return new Promise((resolve, reject) => {
    worker.onerror = reject;
    worker.onmessage = ({ data }) => {
      if (data === "ready") status.textContent = "Preparing your sample…";
      else if (data) resolve(data);
      else reject();
    };
    worker.postMessage({ voice, text: current }, voice ? [voice.buffer] : []);
  });
}

button.onclick = async () => {
  if (playing) {
    playing.stop();
    return;
  }
  button.disabled = true;
  try {
    audio ??= new AudioContext();
    await audio.resume();
    const pcm = await synthesize();
    const buffer = audio.createBuffer(1, pcm.length, 24000);
    buffer.copyToChannel(pcm, 0);
    playing = audio.createBufferSource();
    playing.buffer = buffer;
    playing.connect(audio.destination);
    playing.onended = () => {
      playing = null;
      status.textContent = "Try another direction without downloading again.";
      button.textContent = "Play another sample";
    };
    playing.start();
    status.textContent = "Playing sample…";
    button.textContent = "Stop";
  } catch {
    worker?.terminate();
    worker = null;
    button.textContent = "Download and play";
    playing = null;
    status.textContent = "Couldn’t play this voice. Check the full link and your connection, then try again.";
  } finally {
    button.disabled = false;
  }
};
