# trace_ingest

Receives the phones' trace reports for traffic priors and stores their rows.
This is part 2 of the design in
[valinor/docs/traffic-priors-from-traces.md](../valinor/docs/traffic-priors-from-traces.md):
after a navigation session, the phone uploads small tables of totals by district, road
class, and hour of week. The service checks each upload, keeps its rows on local disk filed
under the week they arrived in, and writes them to an S3-compatible bucket as Parquet files,
pooled with other uploads' rows. The nightly job reads those files.

The upload's format, its checks, and the stored files' columns and names are in the
`valinor-trace-report` crate (`valinor/valinor-trace-report`), shared with the phone and the
nightly job.

```sh
AWS_ACCESS_KEY_ID=... AWS_SECRET_ACCESS_KEY=... cargo run --release -- \
  --spool /var/lib/trace-ingest --s3-endpoint https://s3.example.com --s3-bucket example-bucket
```

## API

### `POST /v1/trace-report`

The body is the JSON of an upload, uncompressed (see `valinor-trace-report`'s `upload`
module for the format). Answers:

| Status | When |
| --- | --- |
| 204 | The upload is stored: its rows are on disk and survive a crash. |
| 400 | The upload isn't valid: bad JSON, an unknown or missing key, a schema version this build doesn't read, no rows, a value out of range, or rows out of order. The body says why, in a line. |
| 408 | The body took longer than the body timeout to arrive. |
| 413 | The body is larger than 8 MiB, or declares that it is. |
| 503 | The upload can't be stored now (the spool is failing). `Retry-After` says when to try again. |

An upload is stored at least once. A phone that doesn't get its 204 (a dropped connection, a
503) should send it again later. Uploads carry no identifier, so the server can't tell a
retry from another drive; that is the price of not identifying uploads, and a retry after a
lost answer is rare.

### `GET /health`

`ok` while the spool's directory is there, else 503.

There is no other endpoint, and no metrics. Even a plain count of uploads, scraped every few
seconds, would keep in the metrics database roughly when each upload arrived.

## What is kept, and what isn't

The service records nothing about a request:

- **No access log, no tracing spans, and no per-request log lines** at any level.
  Logging is for the service's lifecycle and its errors, and nothing is logged while
  answering a request. A failing spool is found and logged by a periodic check (the
  flusher's tick, every 10 s, and each health probe), when it starts failing and when it
  works again, so no log line's time is a request's, and none holds anything from one.
- **No client address.** The server drops it as soon as it accepts a connection.
  Handlers read no header but the body's length, so user agents and forwarded addresses
  are never seen.
- **No time but the week.** The one reading of the clock that is stored is the ISO week of
  arrival (by the server's clock, in UTC), which files the rows. Responses carry no `Date`
  header.
- **Rows, not uploads.** Each stored row keeps its upload's routing release, since that
  release's tiles gave its road class and default speed. An upload's rows are never stored
  alone: a part file holds the rows of at least `--min-uploads-per-part` uploads (20 by
  default, provisional) of one routing release, sorted, so it doesn't keep which rows came
  together, and a release few phones still run can't single out their rows. The one exception
  is a week's leftovers (see "When parts are written"). Part files are named at random, never
  by time.
- **No write time that dates an upload.** Parts are written only at fixed times (once a day,
  and when a week ends), never because a pool reached a count or a size, or because some
  upload started a timer. So an object's time of writing, which object storage keeps, says
  nothing about when any upload arrived.

Tests check this: no log line at any level for good, bad, too large, or malformed requests,
nor for uploads refused because the spool fails (the next health probe logs that, once,
without anything from a request); no `Date` header; parts written only at the scheduled
time; and a part file whose bytes are the same however and whenever its uploads arrived.

What it can't control, and how it is deployed must:

- **Turn off request logging for this path at every proxy in front of it.** A proxy's access
  log keeps exactly what the service doesn't: times and addresses. The example deployment's
  Caddy proxy (`k8s/cardinal/proxy/Caddyfile`) marks the path `log_skip` and passes on neither
  the client's address nor its user agent. The example's Tailscale ingress in front of Caddy
  has no access log to turn off, but a tailnet with network flow logs turned on records
  connections to it. If you put another ingress in front, turn its logging off for this path
  (with ingress-nginx, the `nginx.ingress.kubernetes.io/enable-access-log: "false"`
  annotation, on an ingress of its own for the path).
- **Don't back up or copy the spool.** The spool's files hold only rows, but the filesystem
  keeps its own times of each file, which say when each upload arrived, until the upload is
  written into a part and deleted (see "The spool").
- **Object storage keeps each part's time of writing.** That is why a part never holds one
  upload alone (but for a week's leftovers), and why parts are written only at fixed times.

## Configuration

Options, also as environment variables:

| Option | Variable | Default | |
| --- | --- | --- | --- |
| `--bind` | `TRACE_INGEST_BIND` | `127.0.0.1:8080` | The address to listen on (the image sets `0.0.0.0:8080`). |
| `--spool` | `TRACE_INGEST_SPOOL` | required | The spool directory, on a persistent volume. |
| `--s3-endpoint` | `TRACE_INGEST_S3_ENDPOINT` | required | The S3-compatible endpoint, as a URL. |
| `--s3-bucket` | `TRACE_INGEST_S3_BUCKET` | required | The bucket parts are written to. |
| `--s3-region` | `TRACE_INGEST_S3_REGION` | `auto` | The bucket's region (`auto` for Tigris). |
| `--s3-url-style` | `TRACE_INGEST_S3_URL_STYLE` | `path` | `path` or `virtual-host`. |
| `--min-uploads-per-part` | `TRACE_INGEST_MIN_UPLOADS_PER_PART` | 20 | The fewest uploads in a part, except a week's leftovers. At least 2. |
| `--flush-at` | `TRACE_INGEST_FLUSH_AT` | `00:00` | The time of day, `HH:MM` in UTC, that the week's pools that meet the minimum are written at. |
| `--max-part-bytes` | `TRACE_INGEST_MAX_PART_BYTES` | 134217728 | About the most spooled bytes in a part; larger pools are split. |
| `--concurrency` | `TRACE_INGEST_CONCURRENCY` | 8 | Uploads read and spooled at once; more wait. |
| `--max-connections` | `TRACE_INGEST_MAX_CONNECTIONS` | 256 | Connections open at once; more wait to be accepted. |
| `--body-timeout` | `TRACE_INGEST_BODY_TIMEOUT` | 60 | Seconds a client may take to send a body. |

Credentials come from `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY` (and
`AWS_SESSION_TOKEN`, if set). The service only writes objects, under `trace-priors/rows/`;
give its key no other permission. `RUST_LOG` sets the log level (default `info`).

A client must send its headers within 10 s. On SIGTERM or SIGINT the service stops accepting,
waits up to 20 s for open requests, tries the batches already sealed once more (up to 25 s),
and exits; it seals nothing new (a shutdown isn't a scheduled time), and everything else stays
in the spool for the next start.

Memory: reading 8 uploads at once peaks at about 130 MB when each is the largest valid
upload, and encoding the largest part at about 330 MB; the example deployment's limit is
768 MiB. Junk is refused at its first bad row, without being read into memory.

The `Dockerfile` builds an image that runs `trace_ingest`, from this directory with `valinor/`
as a second build context:

```sh
docker build --build-context valinor=../valinor .
```

`k8s/cardinal/trace-ingest` is an example deployment.

## When parts are written

A pool is the spooled rows of one week, routing release, and table (speed or control).
Parts are written only at fixed wall-clock times; every 10 s the service looks whether one
has come:

- **Once a day, at `--flush-at`** (00:00 UTC by default), each pool of the current week that
  holds at least the minimum is written. A pool below it waits for the next day, or the end of
  its week.
- **When a week ends** (Monday 00:00 UTC), its pools are written whole, even if they hold
  fewer than the minimum. Dropping the leftovers would drop nearly everything while there are
  few users. Such a part can hold a single upload's rows; its object's time is then about
  midnight UTC at the start of the following Monday, not the time of the drive.

A start isn't a scheduled time: after a restart, the current week waits for the next
`--flush-at`. A closed week's pools found at a start are written then (that time depends on
the restart, not on any upload), and so are batches sealed before the stop.

A large pool is split into parts of at least the minimum, each of about `--max-part-bytes`
of spooled rows at most. Rows in a part are sorted. An upload with both speed and control
rows counts towards both tables' pools; an upload with rows of one table only counts towards
that table's.

## The spool

The spool directory holds a tree per upload schema version (`v1/`), so a build of a new
version never misreads an older build's spool; a tree of another version is left alone (and
logged at start). Within it, an upload's rows move through these states, each a directory:

| State | Directory | |
| --- | --- | --- |
| staged | `tmp/<upload>/` | being written |
| pooled | `pool/<week>/<release>/<upload>/` | accepted; `speed.json` and `control.json` are its rows of each table |
| gathering | `gathering/<part>/` | being moved into a batch, after the batch's `batch.json` (its week, release, and table) |
| sealed | `sealed/<part>/` | fixed; its part is to be written at the key its name gives |
| done | `done/<part>/` | its part is written; being deleted |
| failed | `failed/<part>/` | its rows can't be read; kept for an operator |

Every move is a rename within the volume, so a table's rows of an upload are always in
exactly one place, and each step is synced to disk before the next. The service answers 204
only once an upload is pooled durably. After a crash, the next start:

- empties `tmp/` (those uploads weren't answered, so the phones still have them);
- returns `gathering/` batches' rows to the pool (no part is written before sealing);
- writes `sealed/` batches' parts again, at the same keys;
- deletes `done/` batches.

So a crash between writing a part and deleting its rows from the spool can't store them
twice: the batch is still sealed, and writing it again writes the same rows to the same
object. No part is written before its batch's seal is synced (if that `fsync` fails, the
batch waits, and it is tried again). Rows are deleted only after the batch is durably marked
done, so a sealed batch never loses rows (which would rewrite its part with fewer). The module documentation of
`src/spool.rs` has the full argument, and its tests stop the process at each step.

A failed write keeps the batch sealed and is tried again, waiting 5 s, then twice as long
each time, up to an hour; so does a batch whose task failed while holding it, which is found
on disk again. A batch whose rows can't be read (a damaged disk) is moved to
`failed/` and logged; nothing reads it again, and an operator should delete it once they
have looked. If the spool holds something its states can't
explain, the service refuses to start, so an operator can look before anything is changed.

## How the nightly job gets the data

Parts are written to the bucket at

```
trace-priors/rows/v{schema}/{speed|control}/week={YYYY-Www}/part-{random}.parquet
```

(`valinor_trace_report::storage::ObjectKey`). The job lists a table's prefix of the schema
version it reads, and reads every part with `valinor_trace_report::storage::read_parquet`,
which checks every row again. A week's prefix holds every row filed in that week; old weeks
can be dropped by prefix. A week keeps getting parts until shortly after it ends, when its
leftovers are written, so a job that wants complete weeks should read a week only once the
next has begun.

Rows of the current week reach the bucket at the first `--flush-at` after their pool meets
the minimum. Run the nightly job after that time.

## Tests

`cargo test`: the spool's states and each transition, with the process stopped at every step
(`src/spool_tests.rs`); when pools become parts (only at the scheduled time, per release),
retries, a crash between writing and trimming, and shutdown, against a store in memory (`src/flush_tests.rs`); the handlers
(`src/api_tests.rs`); the S3 client against a fake S3 server on a local port; and over real
TCP, that requests leave no log line and responses no `Date` (`tests/requests.rs`), and that
a part's bytes don't depend on when or in what order its uploads arrived (`tests/stored.rs`).
