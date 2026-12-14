import { AwsClient } from "aws4fetch";

const limit = 16 * 1024;
const origin = "https://cardinal.place";

// AES-GCM envelope. Only clients can inspect the enclosed safetensors.
async function envelope(message) {
  if (!message.body || Number(message.headers.get("Content-Length")) > limit) return null;
  const reader = message.body.getReader();
  const bytes = new Uint8Array(limit);
  let length = 0;
  for (;;) {
    const { value, done } = await reader.read();
    if (done) return bytes.subarray(0, length);
    if (length + value.length > limit) {
      await reader.cancel();
      return null;
    }
    bytes.set(value, length);
    length += value.length;
  }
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
  const from = request.headers.get("Origin");
  if (from !== null && from !== origin) return respond(403);
  if (from) headers.set("Access-Control-Allow-Origin", origin);

  const upload = path === "/api/voices";
  const match = /^\/api\/voices\/([a-f0-9]{32})$/.exec(path);
  if (!upload && !match) return respond(404);
  const method = upload ? "POST" : "GET";
  if (request.method === "OPTIONS") {
    headers.set("Access-Control-Allow-Methods", method);
    headers.set("Access-Control-Allow-Headers", "Content-Type");
    return respond(204);
  }
  if (request.method !== method) return respond(405);
  if (!env?.VOICE_ACCESS_KEY_ID || !env.VOICE_SECRET_ACCESS_KEY ||
      !/^[a-z0-9][a-z0-9.-]{1,61}[a-z0-9]$/.test(env.VOICE_BUCKET ?? "")) return respond(503);

  try {
    let body;
    if (upload) {
      if (request.headers.get("Content-Type") !== "application/octet-stream" ||
          request.headers.has("Content-Encoding")) return respond(415);
      const { success } = await env.VOICE_UPLOADS.limit({
        key: request.headers.get("CF-Connecting-IP") ?? "local",
      });
      if (!success) return respond(429);
      body = await envelope(request);
      if (!body) return respond(413);
      if (body.length < 256 || body[0] !== 1) return respond(400);
    }

    const id = upload ? crypto.randomUUID().replaceAll("-", "") : match[1];
    const client = new AwsClient({
      accessKeyId: env.VOICE_ACCESS_KEY_ID,
      secretAccessKey: env.VOICE_SECRET_ACCESS_KEY,
      service: "s3", region: "auto",
    });
    const url = `https://t3.storage.dev/${env.VOICE_BUCKET}/voices/v1/${id}`;
    const signed = await client.sign(url, {
      method: upload ? "PUT" : "GET", body, redirect: "manual",
    });
    const response = await fetch(signed);
    if (!upload && response.status === 404) return respond(404);
    if (!response.ok) return respond(502);
    if (upload) {
      headers.set("Content-Type", "application/json");
      return respond(201, JSON.stringify({ id, namedLinks: true }));
    }
    const bytes = await envelope(response);
    if (!bytes || bytes.length < 256 || bytes[0] !== 1) return respond(502);
    return respond(200, bytes);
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
