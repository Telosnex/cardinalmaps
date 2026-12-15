// Local operator tool. Never import this module from the Worker or public assets.
import { readFile, writeFile } from "node:fs/promises";
import { pathToFileURL } from "node:url";
import { VoiceStore, creatorId, voiceId } from "./voice-store.js";
import { decryptVoice } from "./public/voice-format.js";
import { fingerprint } from "./identity.js";

const usage = `node moderate.js list
node moderate.js show VOICE
node moderate.js listen VOICE NEW.wav
node moderate.js dismiss|remove|ban VOICE "message to publisher"
node moderate.js unban CREATOR "message to publisher"`;

async function list(store) {
  const query = new URLSearchParams({ "list-type": "2", prefix: "voices/reports/" });
  for (;;) {
    const result = await store.request("?" + query);
    if (!result.ok) throw Error("Cannot list reports");
    const xml = await result.text();
    // Our keys consist exclusively of the fixed prefix and lowercase hex.
    for (const [, id] of xml.matchAll(/<Key>voices\/reports\/([0-9a-f]{32})<\/Key>/g)) console.log(id);
    if (!xml.includes("<IsTruncated>true</IsTruncated>")) return;
    const token = xml.match(/<NextContinuationToken>([^<]+)<\/NextContinuationToken>/)?.[1];
    if (!token) throw Error("Missing continuation token");
    query.set("continuation-token", token.replaceAll("&amp;", "&"));
  }
}

function wav(pcm) {
  if (!pcm.length || !pcm.every(Number.isFinite)) throw Error("No valid preview");
  const out = Buffer.alloc(44 + pcm.length * 2);
  out.write("RIFF");
  out.writeUInt32LE(out.length - 8, 4);
  out.write("WAVEfmt ", 8);
  out.writeUInt32LE(16, 16);
  out.writeUInt16LE(1, 20);
  out.writeUInt16LE(1, 22);
  out.writeUInt32LE(24000, 24);
  out.writeUInt32LE(48000, 28);
  out.writeUInt16LE(2, 32);
  out.writeUInt16LE(16, 34);
  out.write("data", 36);
  out.writeUInt32LE(out.length - 44, 40);
  pcm.forEach((x, i) => out.writeInt16LE(Math.round(Math.max(-1, Math.min(1, x)) * 32767), 44 + 2*i));
  return out;
}

async function listen(report, path) {
  const voice = await decryptVoice(new Uint8Array(Buffer.from(report.envelope, "base64")), report.key);
  const { default: init, Preview } = await import("./public/vendor/speech_web.js");
  await init({ module_or_path: await readFile(new URL("./public/vendor/speech_web_bg.wasm", import.meta.url)) });
  const { modelFiles } = await import("./public/voice-model.js");
  const [model, tokenizer] = await modelFiles("https://cardinal.place");
  const preview = new Preview(model, tokenizer, voice);
  const samples = preview.speak("Turn right onto Cedar Street.");
  await writeFile(path, wav(samples), { flag: "wx", mode: 0o600 });
}

export async function moderate(store, [op, id, message, ...extra]) {
  if (op === "list" && !id) return list(store);
  if (extra.length) throw Error(usage);
  if (op === "listen") {
    if (!message?.endsWith(".wav")) throw Error(usage);
  } else if (op !== "show" && (!message?.trim() || Buffer.byteLength(message) > 400 ||
      /[\x00-\x1f\x7f]/.test(message))) throw Error(usage);
  if (op === "unban" && creatorId.test(id)) return store.notify(id, op, null, message);
  if (!voiceId.test(id)) throw Error(usage);
  const path = "reports/" + id;
  const pending = await store.get(path);
  if (!pending?.tag) throw Error("No versioned pending case for this ID");
  const report = JSON.parse(new TextDecoder().decode(pending.bytes));
  const { creator, reporter, at, reason } = report;
  if (report.id !== id || (creator !== null && !creatorId.test(creator))) throw Error("Invalid report");
  if (reporter && await fingerprint(Buffer.from(reporter.publicKey, "base64")) !== reporter.id) {
    throw Error("Invalid reporter");
  }
  if (op === "show") {
    console.log(JSON.stringify({ id, creator, reporter: reporter?.id ?? "web", at, reason }, null, 2));
    return;
  }
  if (op === "listen") return listen(report, message);
  if (!["dismiss", "remove", "ban"].includes(op)) throw Error(usage);
  if (op === "ban" && !creator) throw Error("Legacy link has no publisher. Use remove.");
  // Never resurrect a deleted voice. Leave suspension in place on failure.
  if (op !== "dismiss") await store.delete("v1/" + id);
  await store.notify(creator, op, id, message);
  await store.delete(path, pending.tag);
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  try {
    if (!process.argv[2]) throw Error(usage);
    await moderate(new VoiceStore(process.env), process.argv.slice(2));
  } catch (error) {
    console.error(error.message || "Review failed");
    process.exitCode = 1;
  }
}
