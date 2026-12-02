// Serves custom hostnames from origins that only answer to their own names.
//
// Tailscale Funnel and Tigris both reject a TLS handshake or Host header for
// any name but their own, so a proxied Cloudflare record pointing at them
// fails with 525. A Worker's fetch() connects to the origin by the origin's
// name, so it works without a custom certificate at the origin.
//
// ORIGINS maps each public hostname to the origin that serves it, e.g.
//   {"geocoder.example.com": "https://myhost.tailnet.ts.net"}
// The request's path and query are passed through unchanged.

export default {
  async fetch(request, env) {
    const origins = typeof env.ORIGINS === "string" ? JSON.parse(env.ORIGINS) : env.ORIGINS;
    const url = new URL(request.url);
    const origin = origins?.[url.hostname];
    if (!origin) return new Response("unknown host\n", { status: 421 });

    const target = new URL(url.pathname + url.search, origin);
    const headers = new Headers(request.headers);
    headers.delete("host");
    return fetch(target, {
      method: request.method,
      headers,
      body: request.body,
      redirect: "manual",
    });
  },
};
