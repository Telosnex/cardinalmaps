import { onIOS, voiceFragment } from "./app-link.js";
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
const report = document.querySelector("#report");
const block = document.querySelector("#block");
const result = document.querySelector("#result");
const api = "/api/voices/" + location.pathname.split("/").pop();
const ios = onIOS(navigator);
const voiceLink = voiceFragment(location.hash);
if (voiceLink) {
  button.disabled = false;
  report.disabled = block.disabled = false;
} else {
  status.textContent = "This link is incomplete. Ask for the full link, including the part after #.";
}

let worker, audio, playing, reportedCreator, disabled = false;

function stopPreview() {
  disabled = button.disabled = true;
  if (playing) {
    playing.onended = null;
    playing.stop();
  }
  worker?.terminate();
  status.textContent = "Voice unavailable.";
  document.querySelector("#install-voice").hidden = true;
}

async function download() {
  const response = await fetch(api + (ios ? "/identified" : ""), { redirect: "error" });
  const creator = response.headers.get("X-Voice-Creator");
  if (!response.ok || (ios && !creator)) throw Error();
  const voice = await decryptVoice(new Uint8Array(await response.arrayBuffer()), voiceLink.key);
  return { creator, voice };
}

report.onclick = async () => {
  report.disabled = true;
  try {
    const response = await fetch(api + "/web-report", {
      method: "POST", redirect: "error", headers: { "Content-Type": "application/octet-stream" },
      body: JSON.stringify({ key: voiceLink.key, reason: document.querySelector("#reason").value,
        details: document.querySelector("#details").value }),
    });
    if (!response.ok) throw Error();
    reportedCreator = response.headers.get("X-Voice-Creator");
    document.querySelector("#details").value = "";
    stopPreview();
    result.textContent = "Report sent. This link is suspended during review.";
  } catch {
    report.disabled = false;
    result.textContent = "Couldn’t report this voice. Check the link or contact us by email.";
  }
};

block.onclick = async () => {
  block.disabled = true;
  try {
    const creator = reportedCreator ?? (await download()).creator;
    if (!creator) {
      result.textContent = "This older link has no creator identity. You can still report it.";
      return;
    }
    localStorage.setItem("blocked:" + creator, "1");
    stopPreview();
    result.textContent = "Creator blocked in this browser.";
  } catch {
    result.textContent = "Couldn’t block this creator. Check your link and browser storage settings.";
    block.disabled = false;
  }
};

async function synthesize() {
  let voice;
  if (!worker) {
    status.textContent = "Opening voice…";
    const opened = await download();
    if (disabled) return;
    if (opened.creator && localStorage.getItem("blocked:" + opened.creator)) {
      stopPreview();
      status.textContent = "You blocked this creator.";
      return;
    }
    voice = opened.voice;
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
    if (disabled) return;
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
    button.disabled = disabled;
  }
};
