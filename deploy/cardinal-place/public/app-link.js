import { sharedAddress } from "./address.js";

// Only construct handoffs for the same paths that the phone accepts. Never
// interpolate raw fragments or query parameters into Android's Intent grammar.
const keyPattern = /^[\w-]{42}[AEIMQUYcgkosw048]$/;

// Display hints, never proof of identity. See sharedVoiceLabel in the app.
const label = /^\p{L}[\p{L}\p{M}\p{Nd}’'-]*(?: [\p{L}\p{Nd}][\p{L}\p{M}\p{Nd}’'-]*){0,3}$/u;
const reserved = /cardinal|official|support|verified|security|admin|premium|billing|\b(?:system|alert|warning|install|download|update|required|tap|click|verify|payment|account|password)\b/i;

export function voiceFragment(hash) {
  const [key, ...labels] = hash.slice(1).split("&name=");
  if (!keyPattern.test(key)) return null;
  let name = "";
  if (labels.length === 1 && labels[0].length <= 360) {
    try {
      const value = decodeURIComponent(labels[0]).trim();
      if (value.length <= 40 && label.test(value) && !reserved.test(value) &&
          !/\p{Default_Ignorable_Code_Point}|\p{M}{3}/u.test(value)) {
        name = value;
      }
    } catch { /* The key still works without a label. */ }
  }
  return { key, name };
}

// A fallback can target a specific installation, but an untrusted URL must
// never choose an arbitrary package to receive a private voice fragment.
const packages = new Map([
  ["play", "com.cardinalcarto.cardinal"],
  ["direct", "com.cardinalcarto.cardinal.direct"],
  ["test", "com.cardinalcarto.cardinal.test.direct"],
]);

export function appLink(url, android, build = url.searchParams.get("app")) {
  const path = url.pathname;
  let hash = "";
  if (/^\/voice\/[0-9a-f]{32}$/.test(path)) {
    const voice = voiceFragment(url.hash);
    if (!voice) return null;
    hash = "#" + voice.key;
    if (voice.name) hash += "&name=" + encodeURIComponent(voice.name);
  } else if (!/^\/(poi|wof)\/[1-9]\d{0,19}$/.test(path) && !sharedAddress(path)) {
    return null;
  }

  // A different associated host lets the OS open the user's verified build.
  const target = android && packages.get(build);
  if (!target) return "https://open.cardinal.place" + path + hash;
  const fallback = "https://cardinal.place" + path + (build === "test" ? "?app=test&open=1" : "?open=1") + hash;
  // Android parses the final #Intent section and preserves the earlier
  // fragment in the HTTPS URI. The fallback keeps it after # as well.
  return `intent://cardinal.place${path}${hash}#Intent;scheme=https;package=${target};` +
    `S.browser_fallback_url=${encodeURIComponent(fallback)};end`;
}

if (typeof document !== "undefined") {
  // A second link to the same ID may differ only in its key or label.
  if (location.pathname.startsWith("/voice/")) {
    window.addEventListener("hashchange", () => location.reload());
  }
  const url = new URL(location.href);
  const android = /Android/i.test(navigator.userAgent);
  const ios = /iPhone|iPad|iPod/i.test(navigator.userAgent) ||
    (navigator.platform === "MacIntel" && navigator.maxTouchPoints > 1);
  const href = appLink(url, android);
  if (href && (android || ios)) {
    for (const link of document.querySelectorAll("#open-app, #install-voice")) {
      link.href = href;
      link.hidden = false;
    }
    if (url.searchParams.get("open") === "1") {
      if (android && !url.searchParams.has("app")) {
        document.querySelector("#open-play").href = appLink(url, true, "play");
        document.querySelector("#open-direct").href = appLink(url, true, "direct");
        document.querySelector("#android-builds").hidden = false;
      } else {
        document.querySelector("#open-help").hidden = false;
      }
    }
  }
}
