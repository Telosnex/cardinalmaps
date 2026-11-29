//! Tiles from a tile server: a TileJSON URL, whose `tiles` template says where each tile
//! is. Responses go through a [`DiskCache`], tiles as the server sent them (usually
//! gzipped), so a tile is fetched once and later revalidated with its ETag. A response
//! the server marks `Cache-Control: no-store` isn't cached, and a server's responses may
//! be kept only as long as HTTP says ([`Keeping`]).
//!
//! URLs may carry an API key in their query (`?api_key=…`), so none is logged or put in
//! an error as it is: [`redact`] hides the values of such parameters.
//!
//! A server can be opened at once ([`TileServer::open`]), or on demand
//! ([`TileServer::deferred`]): then nothing is asked of it until its TileJSON is first
//! wanted ([`TileServer::open_in_background`]), so a source no layer draws costs no
//! request, and one that can't be reached doesn't stop the map.

use std::borrow::Cow;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use sparkle::TileId;
use ureq::Agent;
use ureq::http::StatusCode;

use crate::cache::{Cached, DiskCache};
use crate::mbtiles::{Metadata, TileFormat, decompress};

/// Cached tiles older than this are drawn, then checked with the server.
pub const REVALIDATE_AFTER: Duration = Duration::from_secs(24 * 60 * 60);
/// How long a response may be kept under [`Keeping::AsHttpAllows`] when its headers
/// don't say.
pub const DEFAULT_LIFETIME: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// Responses bigger than this are refused.
const MAX_BODY: u64 = 64 << 20;
/// The wait before trying a deferred server's TileJSON again, doubling with each failure
/// up to [`MAX_OPEN_BACKOFF`].
const FIRST_OPEN_BACKOFF: Duration = Duration::from_secs(2);
const MAX_OPEN_BACKOFF: Duration = Duration::from_secs(60);

/// The `User-Agent` tile servers are sent when `--user-agent` doesn't say another.
pub const DEFAULT_USER_AGENT: &str = concat!("sparkle/", env!("CARGO_PKG_VERSION"));

/// The HTTP client every server shares, so connections are kept alive between tiles,
/// sending `user_agent` as its `User-Agent`.
pub fn agent(user_agent: &str) -> Agent {
    Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_global(Some(Duration::from_secs(30)))
        .http_status_as_error(false)
        .user_agent(user_agent)
        .build()
        .into()
}

pub fn is_url(path: &str) -> bool {
    path.starts_with("https://") || path.starts_with("http://")
}

/// What the server answered for a tile.
pub enum Fetched {
    /// The tile, as sent (possibly gzipped).
    Tile(Vec<u8>),
    /// The server has nothing here.
    Empty,
    /// Revalidation found the cached tile current.
    Unchanged,
}

/// How long a server's responses may be kept in the tile cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keeping {
    /// Until evicted: revalidated after [`REVALIDATE_AFTER`], and, offline, drawn
    /// however old.
    UntilEvicted,
    /// No longer than the response's `Cache-Control: max-age` (less its `Age`) or
    /// `Expires` allows, or [`DEFAULT_LIFETIME`] if it says neither; then it's neither
    /// drawn nor kept, online or off, until fetched again. A response that may not be
    /// reused (`no-store`, `no-cache`, `max-age=0`) isn't stored. A 304 sets the
    /// lifetime anew, from its own headers.
    AsHttpAllows,
}

/// What a server's TileJSON says.
#[derive(Debug, Clone)]
pub struct TileJson {
    pub metadata: Metadata,
    /// Its `attribution`, as given: text that may hold links.
    pub attribution: Option<String>,
    /// Its `tileSize`, which isn't in the TileJSON spec but which servers of raster
    /// tiles give.
    pub tile_size: Option<u32>,
}

/// Where a server's tiles are, once its TileJSON has been read.
struct Resolved {
    /// With `{z}`, `{x}` and `{y}`.
    template: String,
    /// TileJSON's `scheme: tms` counts rows from the bottom.
    tms: bool,
    tile_json: TileJson,
}

/// A deferred server's tries at its TileJSON.
#[derive(Default)]
struct Opening {
    in_flight: bool,
    /// Not tried again before this.
    next_try: Option<Instant>,
    failures: u32,
}

pub struct TileServer {
    /// The TileJSON's URL.
    url: String,
    /// It, [`redact`]ed, for logs and errors.
    pub name: String,
    keeping: Keeping,
    /// The format assumed if the TileJSON doesn't name one.
    format: TileFormat,
    resolved: OnceLock<Resolved>,
    opening: Mutex<Opening>,
    agent: Agent,
    cache: Arc<DiskCache>,
    /// Tiles being revalidated, so that each is checked once at a time.
    revalidating: Mutex<HashSet<TileId>>,
    /// The last request failed. Logged once until one succeeds, not for every tile.
    unreachable: AtomicBool,
    /// Asking the server is off: only the cache answers, and nothing is fetched or
    /// revalidated until it's on again ([`TileServer::set_offline`]).
    offline: AtomicBool,
}

impl TileServer {
    /// Read the TileJSON at `url`, from the server if it answers, else from the cache;
    /// only from the cache if `offline`, which the server starts as.
    /// `format` is assumed if the TileJSON doesn't name one.
    pub fn open(
        url: &str,
        agent: Agent,
        cache: Arc<DiskCache>,
        format: TileFormat,
        keeping: Keeping,
        offline: bool,
    ) -> Result<(Self, Metadata)> {
        let server = Self::deferred(url, agent, cache, format, keeping, offline);
        let metadata = server.resolve()?.tile_json.metadata.clone();
        Ok((server, metadata))
    }

    /// A server whose TileJSON at `url` isn't read yet: nothing is asked of it until
    /// [`TileServer::resolve`] or [`TileServer::open_in_background`].
    pub fn deferred(
        url: &str,
        agent: Agent,
        cache: Arc<DiskCache>,
        format: TileFormat,
        keeping: Keeping,
        offline: bool,
    ) -> Self {
        Self {
            url: url.to_owned(),
            name: redact(url).into_owned(),
            keeping,
            format,
            resolved: OnceLock::new(),
            opening: Mutex::default(),
            agent,
            cache,
            revalidating: Mutex::new(HashSet::new()),
            unreachable: AtomicBool::new(false),
            offline: AtomicBool::new(offline),
        }
    }

    /// What the TileJSON says, once it has been read.
    pub fn tile_json(&self) -> Option<&TileJson> {
        self.resolved.get().map(|r| &r.tile_json)
    }

    /// Read the TileJSON, if it hasn't been: from the server if it answers, else from the
    /// cache; only from the cache while asking is off.
    fn resolve(&self) -> Result<&Resolved> {
        if let Some(resolved) = self.resolved.get() {
            return Ok(resolved);
        }
        let (url, offline) = (self.url.as_str(), self.offline());
        let fetched = match offline {
            true => Err(anyhow!("offline")),
            false => get(&self.agent, url, None),
        };
        let text = match fetched {
            Ok(Response {
                status: StatusCode::OK,
                body: Some(body),
                etag,
                store,
                lifetime,
            }) => {
                if let Some(kept) = self.kept(store, lifetime) {
                    self.cache.put(url, Some(&body), etag.as_deref(), kept)?;
                }
                body
            }
            result => {
                let err = match result {
                    Ok(response) => anyhow!("HTTP {}", response.status),
                    Err(err) => err,
                };
                let Some(Cached {
                    data: Some(body), ..
                }) = self.cache.get(url)?
                else {
                    return Err(err.context(format!("fetching {}", self.name)));
                };
                if !offline {
                    log::warn!("{}: {err:#}; using the cached TileJSON", self.name);
                }
                body
            }
        };
        let resolved = parse_tile_json(&self.name, &decompress(text)?, self.format)?;
        Ok(self.resolved.get_or_init(|| resolved))
    }

    /// Read the TileJSON on a thread of its own, unless it's read already, being read,
    /// or failed too recently, calling `opened` with it once it's read. A failure is
    /// logged once, until a try succeeds, and tried again (backing off) the next time
    /// this is called after the wait.
    pub fn open_in_background(self: &Arc<Self>, opened: impl FnOnce(&TileJson) + Send + 'static) {
        if self.resolved.get().is_some() {
            return;
        }
        {
            let mut opening = self.opening.lock().unwrap();
            if opening.in_flight || opening.next_try.is_some_and(|t| Instant::now() < t) {
                return;
            }
            opening.in_flight = true;
        }
        let server = self.clone();
        let spawned = thread::Builder::new()
            .name("tilejson".into())
            .spawn(move || {
                let result = server.resolve().map(|r| r.tile_json.clone());
                {
                    let mut opening = server.opening.lock().unwrap();
                    opening.in_flight = false;
                    match &result {
                        Ok(_) => *opening = Opening::default(),
                        Err(_) => {
                            let wait = FIRST_OPEN_BACKOFF
                                .saturating_mul(1 << opening.failures.min(16))
                                .min(MAX_OPEN_BACKOFF);
                            opening.failures += 1;
                            opening.next_try = Some(Instant::now() + wait);
                        }
                    }
                }
                match result {
                    Ok(tile_json) => {
                        if server.unreachable.swap(false, Ordering::Relaxed) {
                            log::info!("{}: reachable again", server.name);
                        }
                        opened(&tile_json);
                    }
                    Err(err) => {
                        if !server.unreachable.swap(true, Ordering::Relaxed) {
                            log::warn!("{err:#}; trying again later");
                        }
                    }
                }
            });
        if let Err(err) = spawned {
            log::warn!("{}: {err}", self.name);
            self.opening.lock().unwrap().in_flight = false;
        }
    }

    /// Where the tile is; an error until the TileJSON has been read.
    fn tile_url(&self, id: TileId) -> Result<String> {
        let resolved = self
            .resolved
            .get()
            .with_context(|| format!("{}: TileJSON not read yet", self.name))?;
        let y = if resolved.tms {
            (1u32 << id.z) - 1 - id.y
        } else {
            id.y
        };
        Ok(resolved
            .template
            .replace("{z}", &id.z.to_string())
            .replace("{x}", &id.x.to_string())
            .replace("{y}", &y.to_string()))
    }

    /// The tile as cached, if it is. Nothing is, until the TileJSON has been read.
    pub fn cached(&self, id: TileId) -> Result<Option<Cached>> {
        if self.resolved.get().is_none() {
            return Ok(None);
        }
        self.cache.get(&self.tile_url(id)?)
    }

    /// Whether asking the server is off.
    pub fn offline(&self) -> bool {
        self.offline.load(Ordering::Relaxed)
    }

    /// Turns asking the server off or on. Requests under way finish; while it's off,
    /// [`TileServer::fetch`] fails without asking. Turned on, an unread TileJSON is
    /// tried again at once, without waiting out its backoff.
    pub fn set_offline(&self, offline: bool) {
        self.offline.store(offline, Ordering::Relaxed);
        if !offline {
            self.opening.lock().unwrap().next_try = None;
        }
    }

    /// Ask the server for a tile, revalidating the cached one if `etag` is given, and
    /// cache the answer. Errors are worth retrying: the server couldn't be reached, or
    /// was unavailable, or asking it is off.
    pub fn fetch(&self, id: TileId, etag: Option<&str>) -> Result<Fetched> {
        if self.offline() {
            bail!("offline");
        }
        let url = self.resolve().and_then(|_| self.tile_url(id))?;
        let result = get(&self.agent, &url, etag).and_then(|response| {
            let status = response.status;
            if status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS {
                bail!("HTTP {status}");
            }
            Ok(response)
        });
        let Response {
            status,
            body,
            etag,
            store,
            lifetime,
        } = match result {
            Ok(response) => {
                if self.unreachable.swap(false, Ordering::Relaxed) {
                    log::info!("{}: reachable again", self.name);
                }
                response
            }
            Err(err) => {
                if !self.unreachable.swap(true, Ordering::Relaxed) {
                    log::warn!("{}: {err:#}; retrying", self.name);
                }
                return Err(err.context(redact(&url).into_owned()));
            }
        };
        let kept = self.kept(store, lifetime);
        Ok(match (status, body) {
            (StatusCode::OK, Some(body)) => {
                if let Some(kept) = kept {
                    self.cache.put(&url, Some(&body), etag.as_deref(), kept)?;
                }
                Fetched::Tile(body)
            }
            (StatusCode::NOT_MODIFIED, _) => {
                let lifetime = match (kept, self.keeping) {
                    (Some(kept), _) => kept,
                    (None, Keeping::UntilEvicted) => None,
                    // It may no longer be kept: expired now, so the next lookup drops it.
                    (None, Keeping::AsHttpAllows) => Some(Duration::ZERO),
                };
                self.cache.revalidated(&url, lifetime)?;
                Fetched::Unchanged
            }
            (StatusCode::NO_CONTENT | StatusCode::NOT_FOUND, _) => {
                if let Some(kept) = kept {
                    self.cache.put(&url, None, None, kept)?;
                }
                Fetched::Empty
            }
            (status, _) => {
                // Not cached: it may be fixed by the next run.
                log::warn!("{}: HTTP {status}", redact(&url));
                Fetched::Empty
            }
        })
    }

    /// Whether a response may be stored, and if so for how long (`Some(None)`: until
    /// evicted), given whether it allows storing and the lifetime its headers give.
    fn kept(&self, store: bool, lifetime: Option<Duration>) -> Option<Option<Duration>> {
        if !store {
            return None;
        }
        match self.keeping {
            Keeping::UntilEvicted => Some(None),
            Keeping::AsHttpAllows => {
                let lifetime = lifetime.unwrap_or(DEFAULT_LIFETIME);
                (!lifetime.is_zero()).then_some(Some(lifetime))
            }
        }
    }

    /// Note that `id` is being revalidated. False if it already is.
    pub fn start_revalidating(&self, id: TileId) -> bool {
        self.revalidating.lock().unwrap().insert(id)
    }

    pub fn end_revalidating(&self, id: TileId) {
        self.revalidating.lock().unwrap().remove(&id);
    }
}

/// What a `GET` answered.
struct Response {
    status: StatusCode,
    /// The body of a 200.
    body: Option<Vec<u8>>,
    etag: Option<String>,
    /// Whether it may be cached: not if its `Cache-Control` says `no-store`.
    store: bool,
    /// How long it may be reused, if its headers say ([`lifetime`]).
    lifetime: Option<Duration>,
}

/// `GET url`, conditional on `etag`. Its errors don't hold the URL's secrets.
fn get(agent: &Agent, url: &str, etag: Option<&str>) -> Result<Response> {
    // ureq's errors may quote the URL (`bad uri: …`).
    let hide = |err: ureq::Error| anyhow!("{}", redact(&err.to_string()));
    // Without ureq's gzip feature, gzipped bodies arrive as they are, which is how the
    // cache keeps them.
    let mut request = agent.get(url).header("Accept-Encoding", "gzip");
    if let Some(etag) = etag {
        request = request.header("If-None-Match", etag);
    }
    let mut response = request.call().map_err(hide)?;
    let status = response.status();
    let headers = response.headers();
    let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    let etag = header("etag").map(str::to_owned);
    let cache_control: Vec<&str> = headers
        .get_all("cache-control")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .collect();
    let store = !cache_control.iter().any(|v| says_no_store(v));
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let lifetime = lifetime(
        &cache_control,
        header("expires"),
        header("date"),
        header("age"),
        now,
    );
    let body = if status == StatusCode::OK {
        Some(
            response
                .body_mut()
                .with_config()
                .limit(MAX_BODY)
                .read_to_vec()
                .map_err(hide)?,
        )
    } else {
        None
    };
    Ok(Response {
        status,
        body,
        etag,
        store,
        lifetime,
    })
}

/// How long a response with these headers may be reused, as RFC 9111 (§4.2.1) has it
/// for a private cache, less its `Age`: from `Cache-Control: max-age`, else `Expires`
/// less `Date` (or `now`, seconds since the epoch). Zero if it may not be reused without
/// asking again: `no-cache`, or an unreadable `max-age` or `Expires`, which count as in
/// the past. `None` if the headers don't say.
fn lifetime(
    cache_control: &[&str],
    expires: Option<&str>,
    date: Option<&str>,
    age: Option<&str>,
    now: u64,
) -> Option<Duration> {
    let mut max_age = None;
    for directive in cache_control.iter().flat_map(|v| v.split(',')) {
        let (name, value) = directive.split_once('=').unwrap_or((directive, ""));
        let name = name.trim();
        if name.eq_ignore_ascii_case("no-cache") {
            return Some(Duration::ZERO);
        }
        if name.eq_ignore_ascii_case("max-age") {
            let seconds = value.trim().trim_matches('"').parse::<u64>().unwrap_or(0);
            max_age = Some(max_age.map_or(seconds, |m: u64| m.min(seconds)));
        }
    }
    let fresh_for = match (max_age, expires) {
        (Some(seconds), _) => seconds,
        (None, Some(expires)) => match http_date(expires) {
            Some(expires) => expires.saturating_sub(date.and_then(http_date).unwrap_or(now)),
            None => 0,
        },
        (None, None) => return None,
    };
    let age = age.and_then(|a| a.trim().parse::<u64>().ok()).unwrap_or(0);
    Some(Duration::from_secs(fresh_for.saturating_sub(age)))
}

/// An HTTP date in its preferred form, `Sun, 06 Nov 1994 08:49:37 GMT`, as seconds since
/// the epoch. The obsolete forms aren't read.
fn http_date(text: &str) -> Option<u64> {
    let (_, rest) = text.trim().split_once(", ")?;
    let mut parts = rest.split(' ');
    let day: u64 = parts.next()?.parse().ok()?;
    let month = parts.next()?;
    let month = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ]
    .iter()
    .position(|m| *m == month)? as u64
        + 1;
    let year: u64 = parts.next()?.parse().ok()?;
    let mut time = parts.next()?.split(':').map(|t| t.parse::<u64>().ok());
    let (h, m, s) = (time.next()??, time.next()??, time.next()??);
    if parts.next()? != "GMT" || parts.next().is_some() || !(1..=31).contains(&day) {
        return None;
    }
    if year < 1970 || h > 23 || m > 59 || s > 60 {
        return None;
    }
    // Days since the epoch of a proleptic Gregorian date (Howard Hinnant's
    // `days_from_civil`).
    let (y, mp) = match month {
        1 | 2 => (year - 1, month + 9),
        _ => (year, month - 3),
    };
    let era = y / 400;
    let yoe = y - era * 400;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = (era * 146_097 + doe).checked_sub(719_468)?;
    Some(days * 86_400 + h * 3600 + m * 60 + s)
}

/// `text` with the values of URL query parameters that look secret hidden: any whose
/// name holds `key`, `token`, `secret`, `password` or `signature` (`api_key`,
/// `access_token`, …), whatever its case. For URLs and messages that quote them, so that
/// neither logs nor errors give away an API key.
pub fn redact(text: &str) -> Cow<'_, str> {
    const SECRET: [&str; 5] = ["key", "token", "secret", "password", "signature"];
    const HIDDEN: &str = "***";
    let bytes = text.as_bytes();
    let mut out = String::new();
    let mut copied = 0;
    let mut i = 0;
    while i < bytes.len() {
        if !matches!(bytes[i], b'?' | b'&') {
            i += 1;
            continue;
        }
        let name_start = i + 1;
        let name_end = name_start
            + bytes[name_start..]
                .iter()
                .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
                .count();
        if bytes.get(name_end) != Some(&b'=') {
            i = name_end.max(i + 1);
            continue;
        }
        let name = text[name_start..name_end].to_ascii_lowercase();
        let value_start = name_end + 1;
        let mut value_end = value_start
            + bytes[value_start..]
                .iter()
                .take_while(|b| {
                    !b.is_ascii_whitespace()
                        && !matches!(b, b'&' | b'#' | b'"' | b'\'' | b'<' | b'>')
                })
                .count();
        // Punctuation after a URL in a message (`…?api_key=x: HTTP 500`) isn't its value.
        while value_end > value_start
            && matches!(
                bytes[value_end - 1],
                b':' | b';' | b',' | b'.' | b')' | b']'
            )
        {
            value_end -= 1;
        }
        if SECRET.iter().any(|s| name.contains(s)) && value_end > value_start {
            out.push_str(&text[copied..value_start]);
            out.push_str(HIDDEN);
            copied = value_end;
        }
        i = value_end.max(i + 1);
    }
    if copied == 0 {
        return Cow::Borrowed(text);
    }
    out.push_str(&text[copied..]);
    Cow::Owned(out)
}

/// Whether a `Cache-Control` value has the `no-store` directive.
fn says_no_store(value: &str) -> bool {
    value
        .split(',')
        .any(|d| d.trim().eq_ignore_ascii_case("no-store"))
}

/// What the TileJSON `text` at `url` says; `format` is assumed if it doesn't name one.
fn parse_tile_json(url: &str, text: &[u8], format: TileFormat) -> Result<Resolved> {
    let json: serde_json::Value =
        serde_json::from_slice(text).with_context(|| format!("{url}: not JSON"))?;
    let template = json["tiles"][0]
        .as_str()
        .with_context(|| format!("{url}: TileJSON without `tiles`"))?
        .to_owned();
    let numbers = |key: &str| -> Option<Vec<f64>> {
        json[key].as_array()?.iter().map(|v| v.as_f64()).collect()
    };
    let zoom = |key: &str, default: u8| json[key].as_u64().map_or(default, |z| z as u8);
    let metadata = Metadata {
        format: match json["format"].as_str() {
            Some(name) => TileFormat::from_name(name).with_context(|| url.to_owned())?,
            // Without `format` (as go-pmtiles serves TileJSON), the tile URLs'
            // extension, such as `.mlt`, says; failing that, `format`.
            None => template_format(&template).unwrap_or(format),
        },
        min_zoom: zoom("minzoom", 0),
        max_zoom: zoom("maxzoom", 22),
        center: numbers("center").and_then(|v| Some((*v.first()?, *v.get(1)?, *v.get(2)?))),
        bounds: numbers("bounds").and_then(|v| v.try_into().ok()),
    };
    let attribution = json["attribution"]
        .as_str()
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .map(str::to_owned);
    Ok(Resolved {
        tms: json["scheme"] == "tms",
        template,
        tile_json: TileJson {
            metadata,
            attribution,
            tile_size: json["tileSize"].as_u64().map(|s| s as u32),
        },
    })
}

/// What the TileJSON `text` says, for tests elsewhere.
#[cfg(test)]
pub(crate) fn read_tile_json(text: &str) -> TileJson {
    parse_tile_json("test", text.as_bytes(), TileFormat::Image)
        .unwrap()
        .tile_json
}

/// The tile format a tile URL template's extension names (`…/{z}/{x}/{y}.mlt`), if any.
fn template_format(template: &str) -> Option<TileFormat> {
    let path = template.split(['?', '#']).next()?;
    let (_, ext) = path.rsplit_once('/')?.1.rsplit_once('.')?;
    TileFormat::from_name(&ext.to_ascii_lowercase()).ok()
}

#[cfg(test)]
mod template_format_tests {
    use super::*;

    #[test]
    fn the_tile_urls_extension_names_the_format() {
        let mlt = template_format("https://tiles.example.org/2026-11-11/planet/{z}/{x}/{y}.mlt");
        assert!(matches!(mlt, Some(TileFormat::Mlt)));
        let mvt = template_format("https://example.org/t/{z}/{x}/{y}.pbf?key=1");
        assert!(matches!(mvt, Some(TileFormat::Mvt)));
        assert!(template_format("http://127.0.0.1:3001/tiles/basemap/{z}/{x}/{y}").is_none());
        assert!(template_format("https://example.org/v1.2/{z}/{x}/{y}").is_none());
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;

    use super::*;

    type Routes = HashMap<String, (u16, Vec<(String, String)>, Vec<u8>)>;

    /// A local HTTP server answering each path as `routes(base URL)` says, with
    /// `(status, headers, body)`, recording each request's path and `User-Agent`.
    struct MockServer {
        base: String,
        requests: Arc<Mutex<Vec<(String, String)>>>,
    }

    impl MockServer {
        fn start(routes: impl FnOnce(&str) -> Routes) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let routes = routes(&base);
            let requests: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
            let seen = requests.clone();
            thread::spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { continue };
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut line = String::new();
                    if reader.read_line(&mut line).is_err() {
                        continue;
                    }
                    let path = line.split(' ').nth(1).unwrap_or("").to_owned();
                    let mut agent = String::new();
                    loop {
                        let mut header = String::new();
                        if reader.read_line(&mut header).unwrap_or(0) == 0 || header == "\r\n" {
                            break;
                        }
                        if let Some((name, value)) = header.split_once(':')
                            && name.eq_ignore_ascii_case("user-agent")
                        {
                            agent = value.trim().to_owned();
                        }
                    }
                    seen.lock().unwrap().push((path.clone(), agent));
                    let (status, headers, body) =
                        routes
                            .get(&path)
                            .cloned()
                            .unwrap_or((404, Vec::new(), Vec::new()));
                    let mut response = format!(
                        "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n",
                        body.len()
                    );
                    for (name, value) in headers {
                        response.push_str(&format!("{name}: {value}\r\n"));
                    }
                    response.push_str("\r\n");
                    let _ = stream.write_all(response.as_bytes());
                    let _ = stream.write_all(&body);
                }
            });
            Self { base, requests }
        }

        fn paths(&self) -> Vec<String> {
            self.requests
                .lock()
                .unwrap()
                .iter()
                .map(|(p, _)| p.clone())
                .collect()
        }
    }

    /// The synthetic API key the imagery server's URLs carry.
    const KEY: &str = "SYNTHETIC-KEY-0000";

    /// A server shaped as Stadia Maps' imagery is: its TileJSON at
    /// `/data/imagery.json?api_key=…`, as theirs is (no `tileSize`; the tiles are 512
    /// pixels), with tiles at `/data/imagery/{z}/{x}/{y}.jpg?api_key=…`: one that may be
    /// cached a day (3/1/2), one that mustn't be stored (3/2/2), one without caching
    /// headers (3/3/2), one that mayn't be reused (3/4/2), and one the server fails at
    /// (3/5/2). The tiles are a few bytes, not imagery.
    fn imagery() -> MockServer {
        MockServer::start(|base| {
            let tile_json = serde_json::json!({
                "tilejson": "3.0.0",
                "tiles": [format!("{base}/data/imagery/{{z}}/{{x}}/{{y}}.jpg?api_key={KEY}")],
                "attribution": STADIA_ATTRIBUTION,
                "bounds": [-180, -85.05, 180, 85.05],
                "center": [0, 0, 0],
                "maxzoom": 18,
                "minzoom": 0,
                "name": "imagery",
                "scheme": "xyz",
            });
            let tile = vec![0xff, 0xd8, 0xff, 0xe0, 1, 2, 3];
            let header = |v: &str| vec![("Cache-Control".to_owned(), v.to_owned())];
            let at = |xy: &str| format!("/data/imagery/3/{xy}/2.jpg?api_key={KEY}");
            HashMap::from([
                (
                    format!("/data/imagery.json?api_key={KEY}"),
                    (200, Vec::new(), tile_json.to_string().into_bytes()),
                ),
                (
                    at("1"),
                    (200, header("private, max-age=86400"), tile.clone()),
                ),
                (at("2"), (200, header("no-store"), tile.clone())),
                (at("3"), (200, Vec::new(), tile.clone())),
                (at("4"), (200, header("public, no-cache"), tile)),
                (at("5"), (500, Vec::new(), Vec::new())),
            ])
        })
    }

    /// Stadia Maps' imagery attribution, as its TileJSON gives it.
    const STADIA_ATTRIBUTION: &str = "<a href=\"https://stadiamaps.com/attribution/\" \
        target=\"_blank\">&copy; Stadia Maps</a> &copy; CNES, Distribution Airbus DS, \
        &copy; Airbus DS, &copy; PlanetObserver (Contains Copernicus Data)";

    fn tile_json_url(server: &MockServer) -> String {
        format!("{}/data/imagery.json?api_key={KEY}", server.base)
    }

    fn settle() {
        thread::sleep(Duration::from_millis(50));
    }

    fn deferred(url: &str, offline: bool, cache: Arc<DiskCache>) -> Arc<TileServer> {
        Arc::new(TileServer::deferred(
            url,
            agent("Cardinal/0.3.0"),
            cache,
            TileFormat::Image,
            Keeping::AsHttpAllows,
            offline,
        ))
    }

    #[test]
    fn a_deferred_server_asks_nothing_until_opened_then_reads_its_tile_json() {
        let imagery = imagery();
        let cache = Arc::new(DiskCache::open(None, 1 << 20).unwrap());
        let server = deferred(&tile_json_url(&imagery), false, cache);
        settle();
        assert!(imagery.paths().is_empty(), "{:?}", imagery.paths());
        assert!(server.tile_json().is_none());
        assert!(server.cached(TileId::new(3, 1, 2)).unwrap().is_none());

        let (tx, rx) = mpsc::channel();
        server.open_in_background(move |t| tx.send(t.clone()).unwrap());
        let tile_json = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(tile_json.attribution.as_deref(), Some(STADIA_ATTRIBUTION));
        // Stadia's TileJSON doesn't say: the style's source does (`MapSource::opened`).
        assert_eq!(tile_json.tile_size, None);
        assert_eq!(
            (tile_json.metadata.min_zoom, tile_json.metadata.max_zoom),
            (0, 18)
        );
        // Opened once: asking again does nothing.
        server.open_in_background(|_| panic!("opened twice"));

        assert!(matches!(
            server.fetch(TileId::new(3, 1, 2), None).unwrap(),
            Fetched::Tile(_)
        ));
        settle();
        let requests = imagery.requests.lock().unwrap().clone();
        let paths: Vec<&str> = requests.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(
            paths,
            [
                format!("/data/imagery.json?api_key={KEY}"),
                format!("/data/imagery/3/1/2.jpg?api_key={KEY}"),
            ]
        );
        assert!(requests.iter().all(|(_, agent)| agent == "Cardinal/0.3.0"));
    }

    #[test]
    fn a_tile_marked_no_store_is_not_cached() {
        let imagery = imagery();
        let cache = Arc::new(DiskCache::open(None, 1 << 20).unwrap());
        let server = deferred(&tile_json_url(&imagery), false, cache);
        let kept = TileId::new(3, 1, 2);
        let not_kept = TileId::new(3, 2, 2);
        assert!(matches!(
            server.fetch(kept, None).unwrap(),
            Fetched::Tile(_)
        ));
        assert!(matches!(
            server.fetch(not_kept, None).unwrap(),
            Fetched::Tile(_)
        ));
        assert!(server.cached(kept).unwrap().is_some());
        assert!(server.cached(not_kept).unwrap().is_none());
    }

    #[test]
    fn offline_a_deferred_server_reads_only_the_cache_and_waits_quietly() {
        let imagery = imagery();
        let url = tile_json_url(&imagery);
        let cache = Arc::new(DiskCache::open(None, 1 << 20).unwrap());
        let server = deferred(&url, true, cache.clone());
        let (tx, rx) = mpsc::channel();
        let opened = tx.clone();
        server.open_in_background(move |_| opened.send(()).unwrap());
        // Nothing cached: it fails without asking, and isn't tried again at once.
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
        server.open_in_background(|_| panic!("tried during its backoff"));
        settle();
        assert!(imagery.paths().is_empty(), "{:?}", imagery.paths());
        assert!(server.fetch(TileId::new(3, 1, 2), None).is_err());

        // Online again, it's tried at once.
        server.set_offline(false);
        server.open_in_background(move |_| tx.send(()).unwrap());
        rx.recv_timeout(Duration::from_secs(10)).unwrap();

        // Another, offline, takes the cached TileJSON without asking.
        let before = imagery.paths().len();
        let again = deferred(&url, true, cache);
        let (tx, rx) = mpsc::channel();
        again.open_in_background(move |t| tx.send(t.clone()).unwrap());
        let tile_json = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(tile_json.metadata.max_zoom, 18);
        settle();
        assert_eq!(imagery.paths().len(), before);
    }

    #[test]
    fn no_store_is_found_among_directives() {
        assert!(says_no_store("no-store"));
        assert!(says_no_store("private, No-Store"));
        assert!(!says_no_store("private, max-age=86400"));
    }

    #[test]
    fn imagery_is_kept_only_as_long_as_http_allows() {
        let imagery = imagery();
        let cache = Arc::new(DiskCache::open(None, 1 << 20).unwrap());
        let server = deferred(&tile_json_url(&imagery), false, cache.clone());
        for x in 1..=4 {
            assert!(matches!(
                server.fetch(TileId::new(3, x, 2), None).unwrap(),
                Fetched::Tile(_)
            ));
        }
        let expires_in = |x: u32| {
            let url = server.tile_url(TileId::new(3, x, 2)).unwrap();
            cache.expires_in(&url).map(|e| e.map(|d| d.as_secs()))
        };
        // `max-age` says a day; nothing says a week; `no-store` and `no-cache` aren't kept.
        assert!(matches!(expires_in(1), Some(Some(86_398..=86_400))));
        let week = DEFAULT_LIFETIME.as_secs();
        assert!(matches!(expires_in(3), Some(Some(s)) if s + 2 >= week && s <= week));
        assert_eq!(expires_in(2), None);
        assert_eq!(expires_in(4), None);
        // The TileJSON too: it says nothing, so a week.
        let tile_json = cache.expires_in(&tile_json_url(&imagery)).unwrap().unwrap();
        assert!(tile_json.as_secs() + 2 >= week);

        // Our own tiles are kept until evicted.
        let ours = TileServer::deferred(
            &tile_json_url(&imagery),
            agent("Cardinal/0.3.0"),
            Arc::new(DiskCache::open(None, 1 << 20).unwrap()),
            TileFormat::Image,
            Keeping::UntilEvicted,
            false,
        );
        ours.fetch(TileId::new(3, 3, 2), None).unwrap();
        let url = ours.tile_url(TileId::new(3, 3, 2)).unwrap();
        assert_eq!(ours.cache.expires_in(&url), Some(None));
    }

    #[test]
    fn the_lifetime_is_http_s() {
        let now = 784_111_777; // Sun, 06 Nov 1994 08:49:37 GMT
        let date = Some("Sun, 06 Nov 1994 08:49:37 GMT");
        let secs = |s: u64| Some(Duration::from_secs(s));
        assert_eq!(
            lifetime(&["private, max-age=86400"], None, None, None, now),
            secs(86_400)
        );
        // Less its age; the smaller `max-age` if there are two.
        assert_eq!(
            lifetime(&["max-age=600"], None, None, Some("100"), now),
            secs(500)
        );
        assert_eq!(
            lifetime(&["max-age=600", "max-age=60"], None, None, None, now),
            secs(60)
        );
        assert_eq!(
            lifetime(&["max-age=60"], None, None, Some("600"), now),
            secs(0)
        );
        // `max-age` wins over `Expires`.
        let tomorrow = Some("Mon, 07 Nov 1994 08:49:37 GMT");
        assert_eq!(lifetime(&["max-age=5"], tomorrow, date, None, now), secs(5));
        assert_eq!(lifetime(&[], tomorrow, date, None, now), secs(86_400));
        assert_eq!(lifetime(&[], tomorrow, None, None, now), secs(86_400));
        // Unreadable or past dates, `no-cache` and a bad `max-age` mean it's stale already.
        assert_eq!(lifetime(&[], Some("0"), date, None, now), secs(0));
        assert_eq!(
            lifetime(&[], Some("Sat, 05 Nov 1994 08:49:37 GMT"), date, None, now),
            secs(0)
        );
        assert_eq!(
            lifetime(&["public, no-cache"], None, None, None, now),
            secs(0)
        );
        assert_eq!(lifetime(&["max-age=soon"], None, None, None, now), secs(0));
        // Saying nothing leaves it to the caller.
        assert_eq!(lifetime(&["private"], None, date, Some("5"), now), None);
        assert_eq!(lifetime(&[], None, None, None, now), None);
    }

    #[test]
    fn http_dates() {
        assert_eq!(
            http_date("Sun, 06 Nov 1994 08:49:37 GMT"),
            Some(784_111_777)
        );
        assert_eq!(http_date("Thu, 01 Jan 1970 00:00:00 GMT"), Some(0));
        assert_eq!(
            http_date("Sat, 28 Nov 2026 12:00:00 GMT"),
            Some(1_795_867_200)
        );
        assert_eq!(
            http_date("Tue, 29 Feb 2028 00:00:00 GMT"),
            Some(1_835_395_200)
        );
        assert_eq!(http_date("Sunday, 06-Nov-94 08:49:37 GMT"), None);
        assert_eq!(http_date("Sun Nov  6 08:49:37 1994"), None);
        assert_eq!(http_date("Sun, 06 Nov 1994 08:49:37 PST"), None);
        assert_eq!(http_date("0"), None);
    }

    #[test]
    fn secrets_in_urls_are_redacted() {
        let cases = [
            (
                "https://tiles.stadiamaps.com/data/imagery.json?api_key=0123-abcd",
                "https://tiles.stadiamaps.com/data/imagery.json?api_key=***",
            ),
            (
                "https://x.org/t/{z}/{x}/{y}.jpg?api_key=k1&lang=en: HTTP 500",
                "https://x.org/t/{z}/{x}/{y}.jpg?api_key=***&lang=en: HTTP 500",
            ),
            (
                "fetching https://x.org/a?style=1&key=abc&access_token=pk.ey.J9; retrying",
                "fetching https://x.org/a?style=1&key=***&access_token=***; retrying",
            ),
            (
                "bad uri: \"https://x.org/a?Token=T0K3N#frag\"",
                "bad uri: \"https://x.org/a?Token=***#frag\"",
            ),
            (
                "https://x.org/a?API_KEY=abc.",
                "https://x.org/a?API_KEY=***.",
            ),
            (
                "https://x.org/a?apikey=abc&x-amz-signature=s1",
                "https://x.org/a?apikey=***&x-amz-signature=***",
            ),
        ];
        for (text, redacted) in cases {
            assert_eq!(redact(text), redacted);
        }
        for kept in [
            "https://tiles.example.org/planet/{z}/{x}/{y}.mlt",
            "https://x.org/a?lang=en&size=512",
            "https://x.org/a?api_key=",
            "a & b ? c",
        ] {
            assert!(
                matches!(redact(kept), Cow::Borrowed(t) if t == kept),
                "{kept}"
            );
        }
    }

    /// Every log record of this process's tests, formatted.
    fn logged() -> &'static Mutex<Vec<String>> {
        static LOGGED: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
        struct Capture;
        impl log::Log for Capture {
            fn enabled(&self, _: &log::Metadata) -> bool {
                true
            }
            fn log(&self, record: &log::Record) {
                let line = format!("{} {}: {}", record.level(), record.target(), record.args());
                logged().lock().unwrap().push(line);
            }
            fn flush(&self) {}
        }
        let logged = LOGGED.get_or_init(Mutex::default);
        static INSTALLED: OnceLock<()> = OnceLock::new();
        INSTALLED.get_or_init(|| {
            log::set_logger(&Capture).unwrap();
            // As verbose as sparkle's own logs get; ureq shows a URL's path and query
            // only at trace.
            log::set_max_level(log::LevelFilter::Debug);
        });
        logged
    }

    #[test]
    fn the_api_key_is_never_logged_or_put_in_an_error() {
        let logged = logged();
        let imagery = imagery();
        let cache = Arc::new(DiskCache::open(None, 1 << 20).unwrap());
        let server = deferred(&tile_json_url(&imagery), false, cache.clone());
        assert!(!server.name.contains(KEY), "{}", server.name);
        let mut errors = Vec::new();
        // The server failing a tile, retried; then answering again.
        for x in [5, 5, 1] {
            if let Err(err) = server.fetch(TileId::new(3, x, 2), None) {
                errors.push(format!("{err:#} {err:?}"));
            }
        }
        // A TileJSON that isn't there, and a server that can't be reached, opened in the
        // background (and logged there) and at once.
        let missing = format!("{}/data/missing.json?api_key={KEY}", imagery.base);
        let gone = {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            drop(listener);
            format!("http://127.0.0.1:{port}/data/imagery.json?api_key={KEY}")
        };
        for url in [
            &missing,
            &gone,
            &"http://bad uri/?api_key=SYNTHETIC-KEY-0000".to_owned(),
        ] {
            let server = deferred(url, false, cache.clone());
            server.open_in_background(|_| {});
            if let Err(err) = server.fetch(TileId::new(3, 1, 2), None) {
                errors.push(format!("{err:#} {err:?}"));
            }
            match TileServer::open(
                url,
                agent("Cardinal/0.3.0"),
                cache.clone(),
                TileFormat::Image,
                Keeping::AsHttpAllows,
                false,
            ) {
                Ok(_) => panic!("{url} opened"),
                Err(err) => errors.push(format!("{err:#} {err:?}")),
            }
        }
        thread::sleep(Duration::from_millis(500));
        assert_eq!(errors.len(), 8, "{errors:#?}");
        for error in &errors {
            assert!(!error.contains(KEY), "{error}");
            assert!(error.contains("api_key=***"), "{error}");
        }
        let logged = logged.lock().unwrap();
        assert!(
            logged.iter().any(|l| l.contains("api_key=***")),
            "{logged:#?}"
        );
        for line in logged.iter() {
            assert!(!line.contains(KEY), "{line}");
        }
    }
}
