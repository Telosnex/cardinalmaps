// Test-only identity. Keep this deterministic vector in sync with Rust.
import { ed25519 } from "@noble/curves/ed25519.js";
import { ml_dsa65 } from "@noble/post-quantum/ml-dsa.js";

export function sign(path, payload = [], seed = 1, stamp = Date.now(), nonce = crypto.getRandomValues(new Uint8Array(16))) {
  const ed = ed25519.keygen(new Uint8Array(32).fill(seed));
  const ml = ml_dsa65.keygen(new Uint8Array(32).fill(seed + 1));
  const publicKey = [...ed.publicKey, ...ml.publicKey];
  const time = new Uint8Array(8);
  new DataView(time.buffer).setBigUint64(0, BigInt(stamp));
  const body = [...time, ...nonce, ...payload];
  const utf8 = new TextEncoder();
  const msg = Uint8Array.from([...utf8.encode("cardinal.place/voice/auth/v1\0"),
    ...publicKey, ...utf8.encode(path + "\n"), ...body]);
  return Uint8Array.from([...publicKey, ...ed25519.sign(msg, ed.secretKey),
    ...ml_dsa65.sign(msg, ml.secretKey, { extraEntropy: false }), ...body]);
}
