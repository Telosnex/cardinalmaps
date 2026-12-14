// Same wire format and limits as share_links.dart. The label is supplied
// by the sender. Only the coordinates determine the pin.
export function sharedAddress(path) {
  const match = /^\/address\/([\w-]{1,1536})$/.exec(path);
  if (!match) return null;
  try {
    const data = atob(match[1].replaceAll("-", "+").replaceAll("_", "/"));
    const bytes = Uint8Array.from(data, c => c.charCodeAt(0));
    const { address, lat, lon } = JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(bytes));
    if (typeof address !== "string" || address.length > 320 || !address.trim() ||
        /[\p{Cc}\p{Cs}\p{Zl}\p{Zp}\p{Bidi_Control}]/u.test(address) ||
        !Number.isFinite(lat) || Math.abs(lat) > 90 ||
        !Number.isFinite(lon) || Math.abs(lon) > 180) return null;
    return { address, lat, lon };
  } catch {
    return null;
  }
}
