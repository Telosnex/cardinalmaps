# Public object origin

One Go HTTP server sits behind `public.cardinalmaps.co`. It serves
`GET` and `HEAD` on `/gtfs-rt/<64 lowercase hex digits>.pb` from one local
volume. Missing and malformed feed paths return 404, including after a
withdrawal. Other reads get a 307 to
`https://cardinal-carto-public.t3.tigrisfiles.io` with the original path and
query. A client can repeat a HEAD or a range request at that hostname.
The server never fetches from Tigris or redirects writes.

Only the [updater](../gtfs-rt-cache/README.md) writes feeds. It validates each
protobuf before sending a PUT with a known length (1 byte to 32 MiB) and
`x-amz-meta-fetched-at` in Unix seconds. A DELETE withdraws the feed and
succeeds even if the file is missing. Both require
`Authorization: Bearer <GTFS_RT_UPLOAD_TOKEN>` and return 204 on success.
Use the origin's own HTTPS hostname for writes throughout the rollout.

A PUT streams into a temporary file on the volume, sets its modification time
to the fetch timestamp, then renames it over the old file. A reader gets the
timestamp and bytes from the same open file, even during a replacement. Keep
modification times intact when moving the volume. Reads use `io.Copy` from the
file to Go's HTTP response with a known length, allowing Linux to use
`sendfile` on the plain HTTP connection behind Fly's TLS termination.

## Deploy and test alongside Tigris

The Images workflow publishes both images on main. Pin the owner and commit
tags in both Fly manifests. Run from the repository root. Use one machine
per app. Independent volumes would split the feed set between machines.
The example starts with 10 GB. Monitor free space for active feeds, concurrent
uploads, and old keys left by manifest changes. A machine restart briefly
interrupts reads. A lost volume refills on subsequent refreshes.

1. Create the origin in the updater's region and set the same random secret
   on both apps. Keep that token out of client builds and source control.
   The commands assume the updater already exists.

   ```sh
   fly apps create cardinal-public-origin
   fly volumes create public_feeds --region sjc --size 10 -a cardinal-public-origin
   token=$(openssl rand -hex 32)
   printf 'GTFS_RT_UPLOAD_TOKEN=%s\n' "$token" | fly secrets import --stage -a cardinal-public-origin
   printf 'GTFS_RT_UPLOAD_TOKEN=%s\n' "$token" | fly secrets import --stage -a cardinal-gtfs-rt-cache
   unset token
   fly deploy -c deploy/public-origin/fly.toml --ha=false
   ```

2. Deploy the updater with the new origin URL and `GTFS_RT_UPLOAD_TIGRIS=true`
   as in [fly.toml](../gtfs-rt-cache/fly.toml). Keep its Tigris credentials.
   Leave the public host pointing at the bucket while the disk fills.

   ```sh
   fly deploy -c deploy/gtfs-rt-cache/fly.toml --ha=false
   ```

3. Allow several refresh cycles. Check updater logs for both destinations,
   `partial_upload`, and failed deletes. With the updater requirements installed,
   compare the same feed on both hosts. Matching fetch timestamps should have
   identical byte counts and SHA-256 digests. Check that the timestamp advances.
   The release request should first return 307 and then succeed on Tigris.

   ```sh
   origin=https://cardinal-public-origin.fly.dev
   python deploy/gtfs-rt-cache/diagnose.py us-wa-Metro-Transit --cache-url "$origin/gtfs-rt"
   python deploy/gtfs-rt-cache/diagnose.py us-wa-Metro-Transit
   curl -sSIL "$origin/releases/latest.json"
   ```

## Switch reads, then retire Tigris writes

1. Check `CARDINAL_REALTIME_CACHE_URL` in the release build's
   `CARDINAL_DART_DEFINES` secret and local Dart defines. Use
   `https://public.cardinalmaps.co/gtfs-rt` for clients that should follow
   the switch. The [hostname proxy](../hostname-proxy/README.md) can serve
   that URL from the bucket before cutover. Builds pinned to a Tigris
   hostname bypass this switch and lose live updates once writes stop.
   Check other feed consumers for direct bucket URLs too.
2. In the proxy's untracked `wrangler.toml`, change only the
   `public.cardinalmaps.co` entry in `ORIGINS` to
   `https://cardinal-public-origin.fly.dev` and deploy the Worker.
   It passes 307 responses through. Repeat the probes against the public
   hostname. Verify an offline region download, including background and
   resumed range downloads on iOS and Android, if releases use this hostname.
3. Once satisfied with public reads and direct-bucket client migration, set
   `GTFS_RT_UPLOAD_TIGRIS = "false"` in the updater's Fly environment and
   redeploy the updater. Confirm startup logs show only `origin` and
   public timestamps still advance. Release manifests and other objects
   stay in Tigris. Only the updater's S3 writes stop.

To roll back while dual-writing, restore the proxy entry to
`https://cardinal-carto-public.t3.tigrisfiles.io`. If writes have stopped,
first restore the updater's credentials and `GTFS_RT_UPLOAD_TIGRIS=true`,
redeploy, and verify fresh bucket copies before switching the proxy back.
Removing `GTFS_RT_UPLOAD_URL` returns the updater to Tigris alone.

## Local checks

Run `go test -race ./...` in this directory. For local use, set
`GTFS_RT_DIR` to a writable feed directory (default `/data/gtfs-rt`),
`LISTEN_ADDR=127.0.0.1:8080` (default `:8080`), and
`GTFS_RT_UPLOAD_TOKEN`, then run `go run .`. The updater accepts HTTP on
loopback for testing. Use synthetic feeds for local tests.
