import { authenticate, base64, overhead } from "./identity.js";
import { bounded, limit, voiceId, VoiceStore } from "./voice-store.js";
import { openEnvelope } from "./public/voice-format.js";

const origin = "https://cardinal.place";

// 0.7.0 encrypts an 8-byte-aligned tensor with a version byte, 12-byte
// nonce and 16-byte tag. Signed uploads add 5381 bytes, so even a public
// key starting with 0x01 has a different wire length. Never downgrade a
// failed signature or grant a publisher identity based on the user agent.
function legacyUpload(request, env, bytes) {
  return bytes[0] === 1 && (bytes.length - 29) % 8 === 0 &&
    !request.headers.has("Origin") &&
    /^Cardinal\/0\.7\.0(?:\+\d+)?$/.test(request.headers.get("User-Agent")) &&
    Date.now() < Date.parse(env.LEGACY_VOICE_UPLOADS_UNTIL);
}

export async function voices(request, env, path) {
  const headers = new Headers({
    "Cache-Control": "private, no-store",
    "Cross-Origin-Resource-Policy": "same-origin",
    "X-Content-Type-Options": "nosniff",
    "Content-Type": "application/octet-stream",
    Vary: "Origin",
  });
  const respond = (status, body = null) => new Response(body, { status, headers });
  const json = (status, data) => {
    headers.set("Content-Type", "application/json");
    return respond(status, JSON.stringify(data));
  };
  const from = request.headers.get("Origin");
  if (from !== null && from !== origin) return respond(403);
  if (from) headers.set("Access-Control-Allow-Origin", origin);

  const upload = path === "/api/voices";
  const remove = path === "/api/voices/delete";
  const inbox = path === "/api/voices/actions";
  const match = /^\/api\/voices\/([a-f0-9]{32})(?:\/(identified|report|web-report))?$/.exec(path);
  if (!upload && !remove && !inbox && !match) return respond(404);
  const [, id, op] = match ?? [];
  const web = op === "web-report";
  if (web && from !== origin) return respond(403);
  const method = match && (!op || op === "identified") ? "GET" : "POST";
  if (request.method === "OPTIONS") {
    headers.set("Access-Control-Allow-Methods", method);
    headers.set("Access-Control-Allow-Headers", "Content-Type");
    return respond(204);
  }
  if (request.method !== method) return respond(405);
  let store;
  try { store = new VoiceStore(env); } catch { return respond(503); }

  try {
    let auth, payload;
    if (method === "POST") {
      if (request.headers.get("Content-Type") !== "application/octet-stream" ||
          request.headers.has("Content-Encoding")) return respond(415);
      const { success } = await env.VOICE_UPLOADS.limit({
        key: request.headers.get("CF-Connecting-IP") ?? "local",
      });
      if (!success) return respond(429);
      const bytes = await bounded(request, (upload ? limit : remove ? 600 : op ? 6500 : 0) + (web ? 0 : overhead));
      if (!bytes) return respond(413);
      if (web || (upload && legacyUpload(request, env, bytes))) {
        payload = bytes;
      } else {
        auth = await authenticate(path, bytes, key => store.put("nonces/" + key, "1"));
        if (!auth) return respond(401);
        payload = auth.payload;
      }
    }

    if (inbox) return json(200, (await store.state(auth.id)).data);
    if (upload) {
      if (payload.length > limit) return respond(413);
      if (payload.length < 256 || payload[0] !== 1) return respond(400);
      let stored = payload;
      if (auth) {
        if ((await store.state(auth.id)).data.banned) return respond(403);
        stored = Uint8Array.from([2, ...Uint8Array.from(atob(auth.publicKey), c => c.charCodeAt(0)), ...payload]);
      }
      const newId = crypto.randomUUID().replaceAll("-", "");
      if (!await store.put("v1/" + newId, stored)) return respond(409);
      return json(201, { id: newId });
    }

    if (remove) {
      let ids;
      try { ids = JSON.parse(new TextDecoder().decode(payload)); } catch { return respond(400); }
      if (!Array.isArray(ids) || !ids.length || ids.length > 16 ||
          !ids.every(value => typeof value === "string" && voiceId.test(value))) return respond(400);
      // Authorize the entire batch before deleting anything. Missing objects
      // are already gone, so a partial storage failure can safely be retried.
      const owned = [];
      for (const item of new Set(ids)) {
        const voice = await store.voice(item);
        if (!voice) continue;
        if (voice.creator !== auth.id) return respond(403);
        owned.push(item);
      }
      for (const item of owned) await store.delete("v1/" + item);
      return respond(204);
    }

    const voice = await store.voice(id);
    if (!voice) return respond(404);
    // Fail closed for downloads and new reports. Owners can still delete
    // an object even when storage returns a missing or invalid timestamp.
    if (!Number.isFinite(voice.expiresAt)) return respond(502);
    if (Date.now() >= voice.expiresAt) return respond(410);
    const { creator, bytes } = voice;
    if (!creator && op === "identified") return respond(410);
    if (method === "GET") {
      if (await store.exists("reports/" + id) ||
          (creator && (await store.state(creator)).data.banned)) return respond(410);
      if (creator) headers.set("X-Voice-Creator", creator);
      return respond(200, bytes);
    }

    // Check possession before suspending. A link preview bot, bad fragment
    // or a guess at the ID must never be enough to take down a voice.
    let key, reason, details;
    try {
      ({ key, reason, details = "" } = JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(payload)));
      if (typeof details !== "string" || details.length > 1000) return respond(400);
      if (typeof key !== "string" || !["consent", "impersonation", "offensive", "other"].includes(reason)) {
        return respond(400);
      }
      await openEnvelope(bytes, key);
    } catch { return respond(400); }
    const submission = {
      reason, details, at: new Date().toISOString(),
      reporter: web ? null : { id: auth.id, publicKey: auth.publicKey },
    };
    const report = { id, creator, key, envelope: base64(bytes), submissions: [submission] };
    // The pending case IS the suspension. Concurrent reports append with
    // an ETag check so a later report can't replace an earlier one.
    if (await store.put("reports/" + id, JSON.stringify(report))) {
      await store.notify(creator, "suspended", id, "Someone reported this voice. Sharing is paused during review.");
    } else if (!await store.append(id, submission)) {
      return respond(409);
    }
    if (creator) headers.set("X-Voice-Creator", creator);
    return respond(204);
  } catch {
    return respond(502);
  }
}

// Only the pinned public English 18M release. No voice IDs or keys go upstream.
export async function modelFile(name) {
  try {
    const url = `https://public.cardinalmaps.co/releases/speech/2026-12-14/eng/${name}`;
    const response = await fetch(url);
    if (response.status === 200) {
      return new Response(response.body, { headers: {
        "Content-Type": "application/octet-stream",
        "Cache-Control": "public, max-age=86400",
        "Cross-Origin-Resource-Policy": "same-origin",
      } });
    }
  } catch { /* Surface only a generic failure to the player. */ }
  return new Response(null, { status: 502 });
}
