//! Tiles from a tile server: a TileJSON URL, whose `tiles` template says where each tile
//! is. Responses go through a [`DiskCache`], tiles as the server sent them (usually
//! gzipped), so a tile is fetched once and later revalidated with its ETag. A response
//! the server marks `Cache-Control: no-store` isn't cached.
//!
//! A server can be opened at once ([`TileServer::open`]), or on demand
//! ([`TileServer::deferred`]): then nothing is asked of it until its TileJSON is first
//! wanted ([`TileServer::open_in_background`]), so a source no layer draws costs no
//! request, and one that can't be reached doesn't stop the map.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use sparkle::TileId;
use ureq::Agent;
use ureq::http::StatusCode;

use crate::cache::{Cached, DiskCache};
use crate::mbtiles::{Metadata, TileFormat, decompress};

/// Cached tiles older than this are drawn, then checked with the server.
pub const REVALIDATE_AFTER: Duration = Duration::from_secs(24 * 60 * 60);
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
    pub url: String,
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
        offline: bool,
    ) -> Result<(Self, Metadata)> {
        let server = Self::deferred(url, agent, cache, format, offline);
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
        offline: bool,
    ) -> Self {
        Self {
            url: url.to_owned(),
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
            }) => {
                if store {
                    self.cache.put(url, Some(&body), etag.as_deref())?;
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
                    return Err(err.context(format!("fetching {url}")));
                };
                if !offline {
                    log::warn!("{url}: {err:#}; using the cached TileJSON");
                }
                body
            }
        };
        let resolved = parse_tile_json(url, &decompress(text)?, self.format)?;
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
                            log::info!("{}: reachable again", server.url);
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
            log::warn!("{}: {err}", self.url);
            self.opening.lock().unwrap().in_flight = false;
        }
    }

    /// Where the tile is; an error until the TileJSON has been read.
    fn tile_url(&self, id: TileId) -> Result<String> {
        let resolved = self
            .resolved
            .get()
            .with_context(|| format!("{}: TileJSON not read yet", self.url))?;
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
        } = match result {
            Ok(response) => {
                if self.unreachable.swap(false, Ordering::Relaxed) {
                    log::info!("{}: reachable again", self.url);
                }
                response
            }
            Err(err) => {
                if !self.unreachable.swap(true, Ordering::Relaxed) {
                    log::warn!("{}: {err:#}; retrying", self.url);
                }
                return Err(err.context(url));
            }
        };
        Ok(match (status, body) {
            (StatusCode::OK, Some(body)) => {
                if store {
                    self.cache.put(&url, Some(&body), etag.as_deref())?;
                }
                Fetched::Tile(body)
            }
            (StatusCode::NOT_MODIFIED, _) => {
                self.cache.revalidated(&url)?;
                Fetched::Unchanged
            }
            (StatusCode::NO_CONTENT | StatusCode::NOT_FOUND, _) => {
                self.cache.put(&url, None, None)?;
                Fetched::Empty
            }
            (status, _) => {
                // Not cached: it may be fixed by the next run.
                log::warn!("{url}: HTTP {status}");
                Fetched::Empty
            }
        })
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
}

/// `GET url`, conditional on `etag`.
fn get(agent: &Agent, url: &str, etag: Option<&str>) -> Result<Response> {
    // Without ureq's gzip feature, gzipped bodies arrive as they are, which is how the
    // cache keeps them.
    let mut request = agent.get(url).header("Accept-Encoding", "gzip");
    if let Some(etag) = etag {
        request = request.header("If-None-Match", etag);
    }
    let mut response = request.call()?;
    let status = response.status();
    let etag = response
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let store = !response
        .headers()
        .get_all("cache-control")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(says_no_store);
    let body = if status == StatusCode::OK {
        Some(
            response
                .body_mut()
                .with_config()
                .limit(MAX_BODY)
                .read_to_vec()?,
        )
    } else {
        None
    };
    Ok(Response {
        status,
        body,
        etag,
        store,
    })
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

    /// A server as the premium relay is: TileJSON at `/satellite.json`, a tile at
    /// `/satellite/3/1/2` that may be cached a day, and one at `/satellite/3/2/2` that
    /// mustn't be stored. The tiles are a few bytes, not imagery.
    fn relay() -> MockServer {
        MockServer::start(|base| {
            let tile_json = serde_json::json!({
                "tilejson": "3.0.0", "scheme": "xyz", "tileSize": 256,
                "minzoom": 0, "maxzoom": 19,
                "attribution": "Powered by Esri | Source: Synthetic",
                "tiles": [format!("{base}/satellite/{{z}}/{{x}}/{{y}}")],
            });
            let tile = vec![0xff, 0xd8, 0xff, 0xe0, 1, 2, 3];
            let header = |v: &str| vec![("Cache-Control".to_owned(), v.to_owned())];
            HashMap::from([
                (
                    "/satellite.json".to_owned(),
                    (200, Vec::new(), tile_json.to_string().into_bytes()),
                ),
                (
                    "/satellite/3/1/2".to_owned(),
                    (200, header("private, max-age=86400"), tile.clone()),
                ),
                (
                    "/satellite/3/2/2".to_owned(),
                    (200, header("no-store"), tile),
                ),
            ])
        })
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
            offline,
        ))
    }

    #[test]
    fn a_deferred_server_asks_nothing_until_opened_then_reads_its_tile_json() {
        let relay = relay();
        let cache = Arc::new(DiskCache::open(None, 1 << 20).unwrap());
        let server = deferred(&format!("{}/satellite.json", relay.base), false, cache);
        settle();
        assert!(relay.paths().is_empty(), "{:?}", relay.paths());
        assert!(server.tile_json().is_none());
        assert!(server.cached(TileId::new(3, 1, 2)).unwrap().is_none());

        let (tx, rx) = mpsc::channel();
        server.open_in_background(move |t| tx.send(t.clone()).unwrap());
        let tile_json = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(
            tile_json.attribution.as_deref(),
            Some("Powered by Esri | Source: Synthetic")
        );
        assert_eq!(tile_json.tile_size, Some(256));
        assert_eq!(
            (tile_json.metadata.min_zoom, tile_json.metadata.max_zoom),
            (0, 19)
        );
        // Opened once: asking again does nothing.
        server.open_in_background(|_| panic!("opened twice"));

        assert!(matches!(
            server.fetch(TileId::new(3, 1, 2), None).unwrap(),
            Fetched::Tile(_)
        ));
        settle();
        let requests = relay.requests.lock().unwrap().clone();
        let paths: Vec<&str> = requests.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(paths, ["/satellite.json", "/satellite/3/1/2"]);
        assert!(requests.iter().all(|(_, agent)| agent == "Cardinal/0.3.0"));
    }

    #[test]
    fn a_tile_marked_no_store_is_not_cached() {
        let relay = relay();
        let cache = Arc::new(DiskCache::open(None, 1 << 20).unwrap());
        let server = deferred(&format!("{}/satellite.json", relay.base), false, cache);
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
        let relay = relay();
        let url = format!("{}/satellite.json", relay.base);
        let cache = Arc::new(DiskCache::open(None, 1 << 20).unwrap());
        let server = deferred(&url, true, cache.clone());
        let (tx, rx) = mpsc::channel();
        let opened = tx.clone();
        server.open_in_background(move |_| opened.send(()).unwrap());
        // Nothing cached: it fails without asking, and isn't tried again at once.
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
        server.open_in_background(|_| panic!("tried during its backoff"));
        settle();
        assert!(relay.paths().is_empty(), "{:?}", relay.paths());
        assert!(server.fetch(TileId::new(3, 1, 2), None).is_err());

        // Online again, it's tried at once.
        server.set_offline(false);
        server.open_in_background(move |_| tx.send(()).unwrap());
        rx.recv_timeout(Duration::from_secs(10)).unwrap();

        // Another, offline, takes the cached TileJSON without asking.
        let before = relay.paths().len();
        let again = deferred(&url, true, cache);
        let (tx, rx) = mpsc::channel();
        again.open_in_background(move |t| tx.send(t.clone()).unwrap());
        let tile_json = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(tile_json.tile_size, Some(256));
        settle();
        assert_eq!(relay.paths().len(), before);
    }

    #[test]
    fn no_store_is_found_among_directives() {
        assert!(says_no_store("no-store"));
        assert!(says_no_store("private, No-Store"));
        assert!(!says_no_store("private, max-age=86400"));
    }
}
