# Hostname proxy

A Cloudflare Worker that serves your own hostnames from origins that only
accept their own names, such as Tailscale Funnel (`*.ts.net`) and Tigris
(`*.t3.tigrisfiles.io`). Pointing a proxied Cloudflare record straight at
them fails with 525, because Cloudflare sends your hostname in the TLS
handshake and the `Host` header and the origin refuses it. The Worker fetches
the origin by its own name instead, so the origin needs no custom
certificate.

`ORIGINS` maps each public hostname to its origin; paths and queries pass
through unchanged. Copy `wrangler.example.toml` to `wrangler.toml`, fill in
your hostnames and origins, and run `npx wrangler deploy`.
