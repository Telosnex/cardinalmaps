import { ed25519 } from "@noble/curves/ed25519.js";
import { ml_dsa65 } from "@noble/post-quantum/ml-dsa.js";

const utf8 = new TextEncoder();
const domain = utf8.encode("cardinal.place/voice/auth/v1\0");
const keys = 32 + 1952, signatures = 64 + 3309;
export const overhead = keys + signatures + 8 + 16;

export function base64(bytes) {
  return btoa(String.fromCharCode(...bytes));
}

export async function fingerprint(bytes) {
  const digest = await crypto.subtle.digest("SHA-256", bytes);
  return Array.from(new Uint8Array(digest), b => b.toString(16).padStart(2, "0")).join("");
}

// Binary POST body: both public keys, both signatures, milliseconds (big
// endian), random 16-byte nonce, payload. The route is implicit and signed.
// Reserve each nonce atomically only after BOTH signatures verify.
export async function authenticate(path, bytes, claim, now = Date.now()) {
  if (bytes.length < overhead) return null;
  const publicKey = bytes.slice(0, keys);
  const sig = bytes.subarray(keys, keys + signatures);
  const body = bytes.subarray(keys + signatures);
  const stamp = new DataView(body.buffer, body.byteOffset).getBigUint64(0);
  if (Math.abs(Number(stamp) - now) > 300000) return null;
  const message = Uint8Array.from([...domain, ...publicKey, ...utf8.encode(path + "\n"), ...body]);
  const ed = publicKey.subarray(0, 32);
  try {
    if (ed25519.Point.fromBytes(ed).isSmallOrder() ||
        !ed25519.verify(sig.subarray(0, 64), message, ed, { zip215: false }) ||
        !ml_dsa65.verify(sig.subarray(64), message, publicKey.subarray(32))) return null;
  } catch {
    return null;
  }
  const id = await fingerprint(publicKey);
  const nonce = await fingerprint(body.subarray(8, 24));
  if (!await claim(id + "/" + nonce)) return null;
  return { id, publicKey: base64(publicKey), payload: body.slice(24) };
}
