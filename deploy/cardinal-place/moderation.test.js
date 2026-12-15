import test from "node:test";
import assert from "node:assert/strict";
import { sign } from "./signing.fixture.js";
import { moderate } from "./moderate.js";
import { VoiceStore } from "./voice-store.js";
import worker from "./worker.js";

const origin = "https://cardinal.place";
const env = {
  VOICE_BUCKET: "test", VOICE_ACCESS_KEY_ID: "test-id", VOICE_SECRET_ACCESS_KEY: "test-secret",
  VOICE_UPLOADS: { limit: async () => ({ success: true }) },
};
const store = new VoiceStore(env);
const utf8 = new TextEncoder();

function storage(t) {
  const data = new Map();
  t.mock.method(globalThis, "fetch", async req => {
    assert.match(req.headers.get("authorization"), /^AWS4-HMAC-SHA256 Credential=test-id\//);
    assert.equal(req.redirect, "manual");
    assert.equal(req.headers.has("cookie"), false);
    assert.equal(req.headers.has("origin"), false);
    assert.ok(req.url.startsWith("https://t3.storage.dev/test/voices/"));
    const key = new URL(req.url).pathname.slice("/test/voices/".length);
    const old = data.get(key);
    if (req.headers.has("if-none-match") && old ||
        req.headers.has("if-match") && old?.tag !== req.headers.get("if-match")) return new Response(null, { status: 412 });
    if (req.method === "PUT") {
      data.set(key, {
        value: new Uint8Array(await req.arrayBuffer()), tag: crypto.randomUUID(),
        modified: new Date(Date.now()).toUTCString(),
      });
      return new Response();
    }
    if (req.method === "DELETE") {
      data.delete(key);
      return new Response(null, { status: 204 });
    }
    if (!old) return new Response(null, { status: 404 });
    const headers = new Headers({ etag: old.tag, "x-amz-id": "private" });
    if (old.modified) headers.set("last-modified", old.modified);
    return new Response(req.method === "HEAD" ? null : old.value, { headers });
  });
  return data;
}

async function voice() {
  const bytes = crypto.getRandomValues(new Uint8Array(32));
  const key = await crypto.subtle.importKey("raw", bytes, "AES-GCM", false, ["encrypt"]);
  const iv = crypto.getRandomValues(new Uint8Array(12));
  const encrypted = await crypto.subtle.encrypt({
    name: "AES-GCM", iv, additionalData: utf8.encode("cardinal.place/voice/v1"),
  }, key, new Uint8Array(16384 - 29));
  return { payload: Uint8Array.from([1, ...iv, ...new Uint8Array(encrypted)]), key: Buffer.from(bytes).toString("base64url") };
}

const get = suffix => worker.fetch(new Request(origin + "/api/voices/" + suffix), env);
function post(suffix, payload = [], seed = 1, signed = true) {
  const path = "/api/voices" + suffix;
  return worker.fetch(new Request(origin + path, {
    method: "POST", body: signed ? sign(path, payload, seed) : payload,
    headers: { "Content-Type": "application/octet-stream", ...(!signed && { Origin: origin }) },
  }), env);
}
const report = (id, key, web = false, details = "") => post("/" + id + (web ? "/web-report" : "/report"),
  utf8.encode(JSON.stringify({ key, reason: "consent", details })), 3, !web);
const remove = ids => post("/delete", utf8.encode(JSON.stringify(ids)));
const actions = async seed => (await post("/actions", [], seed)).json();
async function upload(payload, seed) {
  const result = await post("", payload, seed);
  assert.equal(result.status, 201);
  return (await result.json()).id;
}

test("signed reports suspend, dismiss restores, ban disables other links, notices are private", async t => {
  storage(t);
  const { payload, key } = await voice();
  const id = await upload(payload);
  const second = await upload(payload);
  const opened = await get(id + "/identified");
  const creator = opened.headers.get("x-voice-creator");
  assert.match(creator, /^[a-f0-9]{64}$/);
  assert.equal(opened.headers.has("x-amz-id"), false);
  assert.match(opened.headers.get("cache-control"), /no-store/);
  assert.deepEqual(new Uint8Array(await opened.arrayBuffer()), payload);
  assert.equal((await report(id, "A".repeat(43))).status, 400);
  assert.equal((await get(id)).status, 200);
  assert.equal((await post("/" + id + "/report", [], 1, false)).status, 401);
  assert.equal((await report(id, key, false, "a".repeat(1001))).status, 400);
  assert.equal((await report(id, key, false, "This is me.\n\x1b[2J\u202e")).status, 204);
  assert.equal((await report(id, key, true)).status, 204);
  const { data: pending } = await store.pending(id);
  assert.equal(pending.key, key);
  assert.equal(Buffer.from(pending.submissions[0].reporter.publicKey, "base64").length, 1984);
  assert.notEqual(pending.submissions[0].reporter.id, creator);
  assert.equal(pending.submissions[1].details, "");
  assert.equal(pending.submissions[1].reporter, null);
  const print = t.mock.method(console, "log", () => {});
  await moderate(store, ["show", id]);
  const text = print.mock.calls[0].arguments[0];
  assert.ok(text.includes("This is me."));
  assert.ok(!text.includes(key) && !/[\x1b\u202e]/.test(text));
  print.mock.restore();
  assert.equal((await get(id)).status, 410);
  assert.equal((await post("/actions", [], 1, false)).status, 401);
  assert.deepEqual((await actions(3)).actions, []);
  assert.equal((await actions(1)).actions[0].kind, "suspended");
  await moderate(store, ["dismiss", id, "Cleared"]);
  assert.equal((await get(id)).status, 200);
  assert.equal((await report(id, key, true)).status, 204);
  await moderate(store, ["ban", id, "No consent"]);
  assert.equal((await get(id)).status, 404);
  assert.equal((await get(second)).status, 410);
  assert.equal((await post("", payload)).status, 403);
  assert.equal((await actions(1)).actions[0].message, "No consent");
  await moderate(store, ["unban", creator, "Appeal accepted"]);
  assert.equal((await get(second)).status, 200);
});

test("individual and batch deletion check ownership first and never undo a report", async t => {
  storage(t);
  const { payload, key } = await voice();
  const id = await upload(payload);
  const second = await upload(payload);
  const other = await upload(payload, 3);
  assert.equal((await remove([id, other])).status, 403);
  assert.equal((await get(id)).status, 200);
  await report(id, key);
  assert.equal((await remove([id, second])).status, 204);
  assert.ok(await store.get("reports/" + id));
  await moderate(store, ["dismiss", id, "OK"]);
  assert.equal((await get(id)).status, 404);
  assert.equal((await get(second)).status, 404);
  assert.equal((await remove([id])).status, 204);
  assert.equal((await get(other)).status, 200);
});

test("signed and legacy links expire at seven days even before lifecycle cleanup", async t => {
  const data = storage(t);
  const start = Date.UTC(2026, 0, 1);
  let now = start;
  t.mock.method(Date, "now", () => now);
  const { payload, key } = await voice();
  const id = await upload(payload);
  const legacy = "1".repeat(32);
  await store.put("v1/" + legacy, payload);
  now = start + 168 * 3600000 - 1;
  assert.equal((await get(id + "/identified")).status, 200);
  assert.equal((await get(legacy)).status, 200);
  assert.equal((await report(id, key)).status, 204);
  now++;
  assert.equal((await get(legacy)).status, 410);
  assert.equal((await report(legacy, key, true)).status, 410);
  assert.equal((await report(id, key)).status, 410);
  assert.equal((await store.pending(id)).data.submissions.length, 1);
  await moderate(store, ["dismiss", id, "Cleared"]);
  assert.equal((await get(id)).status, 410);
  assert.equal((await get(id + "/identified")).status, 410);
  assert.ok(data.has("v1/" + id));
  assert.equal((await remove([id])).status, 204);
  assert.equal((await get(id)).status, 404);
});

test("unknown upload time prevents access but still allows owner deletion", async t => {
  const data = storage(t);
  const { payload, key } = await voice();
  const id = await upload(payload);
  for (const modified of [null, "bad date"]) {
    data.get("v1/" + id).modified = modified;
    assert.equal((await get(id)).status, 502);
    assert.equal((await report(id, key)).status, 502);
  }
  assert.equal((await remove([id])).status, 204);
});

test("old links work outside identified-only clients, remain reportable and cannot be claimed", async t => {
  storage(t);
  const id = "1".repeat(32);
  const { payload, key } = await voice();
  await store.put("v1/" + id, payload);
  assert.equal((await get(id)).status, 200);
  assert.equal((await get(id + "/identified")).status, 410);
  assert.equal((await remove([id])).status, 403);
  assert.equal((await report(id, key, true)).status, 204);
  assert.equal((await get(id)).status, 410);
  await moderate(store, ["remove", id, "Unauthorized"]);
  assert.equal((await get(id)).status, 404);
});
