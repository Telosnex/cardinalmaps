import test from "node:test";
import assert from "node:assert/strict";
import { authenticate, fingerprint } from "./identity.js";
import { sign } from "./signing.fixture.js";

test("matches Rust, binds both keys, signatures, route and payload, and rejects replay", async () => {
  const path = "/api/voices/actions";
  const wire = sign(path, [], 1, 0, new Uint8Array(16));
  assert.equal(await fingerprint(wire.slice(0, -24)),
    "b4e8b3dcf719ae8b8943a61d26e2d012a94e88a5cf38b3fcec883178cb094b58");
  const used = new Set();
  const claim = key => !used.has(key) && used.add(key);
  for (const index of [0, 32, 1984, 2048, wire.length - 1]) {
    const bad = wire.slice();
    bad[index] ^= 1;
    assert.equal(await authenticate(path, bad, claim, 0), null);
  }
  assert.equal(await authenticate(path, Uint8Array.from([...wire, 1]), claim, 0), null);
  assert.equal(await authenticate(path + "/other", wire, claim, 0), null);
  assert.equal(await authenticate(path, wire, claim, 300001), null);
  assert.equal(used.size, 0);
  assert.ok(await authenticate(path, wire, claim, 0));
  assert.equal(await authenticate(path, wire, claim, 0), null);
});
