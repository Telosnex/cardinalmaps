// Version 1: 12-byte nonce, AES-256-GCM ciphertext and 16-byte tag.
// Only accept the single bounded F32 speaker tensor emitted by speech::Voice.
export async function openEnvelope(bytes, fragment) {
  if (!/^[\w-]{42}[AEIMQUYcgkosw048]$/.test(fragment) || bytes.byteLength > 16384 ||
      bytes.byteLength < 256 || bytes[0] !== 1) throw Error();
  const raw = atob(fragment.replaceAll("-", "+").replaceAll("_", "/") + "=");
  const key = await crypto.subtle.importKey("raw",
    Uint8Array.from(raw, c => c.charCodeAt(0)), "AES-GCM", false, ["decrypt"]);
  const plain = await crypto.subtle.decrypt({
    name: "AES-GCM", iv: bytes.subarray(1, 13),
    additionalData: new TextEncoder().encode("cardinal.place/voice/v1"),
  }, key, bytes.subarray(13));
  return plain;
}

export async function decryptVoice(bytes, fragment) {
  const plain = await openEnvelope(bytes, fragment);
  const offset = 8 + Number(new DataView(plain).getBigUint64(0, true));
  if (offset > 2056 || offset % 8 || offset >= plain.byteLength) throw Error();
  const header = JSON.parse(new TextDecoder("utf-8", { fatal: true })
    .decode(new Uint8Array(plain, 8, offset - 8)));
  const { __metadata__, speaker_wavs: tensor } = header;
  const values = new Float32Array(plain, offset);
  if (Object.keys(header).length !== 2 ||
      !["english_18m_2026-10", "english_2026-10"].includes(__metadata__["cardinal.speech.model"]) ||
      tensor.dtype !== "F32" || values.length % 32 || values.length > 32 * 126 ||
      JSON.stringify(tensor.shape) !== JSON.stringify([1, 32, values.length / 32]) ||
      JSON.stringify(tensor.data_offsets) !== JSON.stringify([0, values.byteLength]) ||
      !values.every(x => Number.isFinite(x) && Math.abs(x) <= 1024)) throw Error();
  return values;
}
