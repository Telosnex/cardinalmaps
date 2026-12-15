import { voiceFragment } from "./app-link.js";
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
const voiceLink = voiceFragment(location.hash);
if (voiceLink) {
  button.disabled = false;
  if (voiceLink.name) document.querySelector("#voice-name").textContent = voiceLink.name;
} else {
  status.textContent = "This link is incomplete. Ask for the full link, including the part after #.";
}

let worker, audio, playing;
async function synthesize() {
  let voice;
  if (!worker) {
    const id = location.pathname.split("/").pop();
    status.textContent = "Opening voice…";
    const response = await fetch("/api/voices/" + id, { redirect: "error" });
    if (!response.ok) throw Error();
    voice = await decryptVoice(new Uint8Array(await response.arrayBuffer()), voiceLink.key);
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
    // iOS can mute ambient Web Audio in Silent Mode even while its clock runs.
    // A tapped preview should follow media volume. Keep the default if unsupported.
    try {
      if (navigator.audioSession) navigator.audioSession.type = "playback";
    } catch { /* Some browsers expose a restricted audio session. */ }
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
      status.textContent = "Each play gives you a new direction.";
      button.textContent = "Play another";
      button.classList.remove("playing");
    };
    playing.start();
    status.textContent = "Playing sample…";
    button.textContent = "Stop";
    button.classList.add("playing");
  } catch {
    worker?.terminate();
    worker = null;
    button.textContent = "Download and play";
    playing = null;
    status.textContent = "Couldn’t play this voice. Check your link and connection.";
  } finally {
    button.disabled = false;
  }
};
