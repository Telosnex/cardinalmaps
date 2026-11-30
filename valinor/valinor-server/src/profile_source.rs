//! Where `--speed-profile` comes from, and reloading it (`--speed-profile-reload-secs`).
//!
//! The source is a local path or an `http`/`https` URL, naming a profile
//! (`valinor_sif::speed_profile`'s JSON) or a pointer to one
//! (`valinor_sif::speed_profile::SpeedProfilePointer`), whose file is relative to the
//! pointer's own location. A [`Loader`] reads the source; each [`Loader::load`] after the first
//! does no more work than it must:
//!
//! - a pointer naming the file already loaded reads nothing more (dated files are written
//!   once, so the same name is the same profile);
//! - a profile named directly is read again, but parsed and swapped in only if its bytes
//!   changed. So for a large profile at a URL, give a pointer: a reload then fetches only it
//!   while nothing changes.
//!
//! Only a profile that parses and passes every check replaces the current one: a load that
//! fails leaves the loader as it was, and the caller keeps serving the profile it has.
//!
//! [`reload`] does one load and swaps the profile into the server's
//! [`SharedSpeedProfile`] slot, atomically: requests that have started keep the profile they
//! took, and the next ones take the new one. [`spawn_reloads`] runs it on a schedule, on a thread
//! of its own (fetching blocks, and parsing a large profile takes a while, so neither runs on
//! the async runtime's workers or on a request's path). A fetch has timeouts, a size limit, and
//! no retries: the next scheduled load is the retry.
//!
//! Control scales (`--control-scales`) are checked against the tiles at start-up, and a reload
//! changes only the speed profile, never the tiles, so the check holds for every profile loaded:
//! the scales multiply whatever delay the profile of the moment gives.

use core::fmt;
use core::hash::Hasher;
use core::str::FromStr;
use core::time::Duration;
use std::hash::DefaultHasher;
use std::io::Read;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, bail};
use tracing::{error, info, warn};
use ureq::http::Uri;
use valinor_sif::SpeedProfile;
use valinor_sif::speed_profile::SpeedProfileDocument;
use valinor_thor::SharedSpeedProfile;

/// How long connecting to a URL may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a whole fetch may take, body included.
const FETCH_TIMEOUT: Duration = Duration::from_secs(300);

/// A place to read a profile or pointer from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Location {
    /// A local file.
    Path(PathBuf),
    /// An `http` or `https` URL, without a fragment.
    Url(String),
}

impl FromStr for Location {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let lower = s.get(..8).unwrap_or(s).to_ascii_lowercase();
        if !(lower.starts_with("http://") || lower.starts_with("https://")) {
            if s.is_empty() {
                bail!("the speed profile's location is empty");
            }
            return Ok(Self::Path(PathBuf::from(s)));
        }
        let uri: Uri = s
            .parse()
            .with_context(|| format!("parse the speed profile URL {s:?}"))?;
        if uri.authority().is_none() {
            bail!("the speed profile URL {s:?} has no host");
        }
        Ok(Self::Url(s.split('#').next().unwrap_or(s).to_owned()))
    }
}

impl fmt::Display for Location {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Path(p) => write!(f, "{}", p.display()),
            Self::Url(u) => f.write_str(u),
        }
    }
}

impl Location {
    /// The location of `file` (a pointer's, already checked to be a relative name of plain
    /// segments) relative to this one: beside it in its directory, or for a URL, after the last
    /// `/` of its path, with no query.
    fn join(&self, file: &str) -> anyhow::Result<Self> {
        match self {
            Self::Path(p) => Ok(Self::Path(
                p.parent().unwrap_or_else(|| Path::new("")).join(file),
            )),
            Self::Url(u) => {
                let uri: Uri = u.parse().with_context(|| format!("parse {u:?}"))?;
                let (Some(scheme), Some(authority)) = (uri.scheme_str(), uri.authority()) else {
                    bail!("the speed profile URL {u:?} has no scheme or host");
                };
                let path = uri.path();
                let directory = path.rfind('/').map_or("/", |i| &path[..=i]);
                Ok(Self::Url(format!(
                    "{scheme}://{authority}{directory}{file}"
                )))
            }
        }
    }
}

/// What reads a location: an HTTP agent with timeouts, and a size limit for every read.
pub(crate) struct Fetcher {
    agent: ureq::Agent,
    max_bytes: u64,
}

impl Fetcher {
    pub(crate) fn new(max_bytes: u64) -> Self {
        let agent = ureq::Agent::config_builder()
            .timeout_connect(Some(CONNECT_TIMEOUT))
            .timeout_global(Some(FETCH_TIMEOUT))
            .user_agent(concat!("valinor-server/", env!("CARGO_PKG_VERSION")))
            .build()
            .into();
        Self { agent, max_bytes }
    }

    /// A location's text, at most `max_bytes` of it.
    fn read(&self, location: &Location) -> anyhow::Result<String> {
        match location {
            Location::Path(path) => {
                let file = std::fs::File::open(path)
                    .with_context(|| format!("read {}", path.display()))?;
                // One byte past the limit tells a file at the limit from one over it, even if
                // the file grows while it is read.
                let mut text = String::new();
                file.take(self.max_bytes.saturating_add(1))
                    .read_to_string(&mut text)
                    .with_context(|| format!("read {} (as UTF-8)", path.display()))?;
                if text.len() as u64 > self.max_bytes {
                    bail!(
                        "{} is more than the limit of {} bytes",
                        path.display(),
                        self.max_bytes
                    );
                }
                Ok(text)
            }
            Location::Url(url) => {
                // Statuses other than 2xx are errors (the agent's default).
                let mut response = self
                    .agent
                    .get(url)
                    .call()
                    .with_context(|| format!("fetch {url}"))?;
                response
                    .body_mut()
                    .with_config()
                    .limit(self.max_bytes)
                    .read_to_string()
                    .with_context(|| {
                        format!("read {url} (at most {} bytes, as UTF-8)", self.max_bytes)
                    })
            }
        }
    }
}

/// The file a loaded profile came from, and a hash of its bytes: what a [`Loader`] remembers,
/// once the caller has put the profile in service ([`Loader::loaded`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Loaded {
    file: Location,
    hash: u64,
}

impl Loaded {
    /// The file the profile came from.
    pub(crate) const fn file(&self) -> &Location {
        &self.file
    }
}

/// What a load found.
#[derive(Debug)]
pub(crate) enum Outcome {
    /// The profile loaded already: nothing to replace.
    Unchanged,
    /// A new profile, and where it came from, for [`Loader::loaded`] once it is in service.
    New(Box<SpeedProfile>, Loaded),
}

/// Reads a speed profile from its source, remembering what it last loaded (see the module
/// documentation).
pub(crate) struct Loader {
    source: Location,
    fetcher: Fetcher,
    loaded: Option<Loaded>,
}

fn hash(text: &str) -> u64 {
    let mut h = DefaultHasher::new();
    h.write(text.as_bytes());
    h.finish()
}

impl Loader {
    pub(crate) const fn new(source: Location, fetcher: Fetcher) -> Self {
        Self {
            source,
            fetcher,
            loaded: None,
        }
    }

    /// The source.
    pub(crate) const fn source(&self) -> &Location {
        &self.source
    }

    /// Reads the source, and the file it points to if it is a pointer, and checks the profile.
    ///
    /// # Errors
    ///
    /// Fails if a file can't be read (or is too large), isn't a valid profile or pointer, or a
    /// pointer names another pointer. The loader is then as it was.
    pub(crate) fn load(&mut self) -> anyhow::Result<Outcome> {
        let text = self.fetcher.read(&self.source)?;
        let source = Loaded {
            file: self.source.clone(),
            hash: hash(&text),
        };
        // The profile loaded last, named directly, and unchanged: not parsed again.
        if self.loaded.as_ref() == Some(&source) {
            return Ok(Outcome::Unchanged);
        }
        let document = SpeedProfileDocument::from_json(&text)
            .with_context(|| format!("read {}", self.source))?;
        let (profile, loaded) = match document {
            SpeedProfileDocument::Profile(profile) => (profile, source),
            SpeedProfileDocument::Pointer(pointer) => {
                let file = self.source.join(pointer.file())?;
                if self.loaded.as_ref().is_some_and(|l| l.file == file) {
                    return Ok(Outcome::Unchanged);
                }
                let text = self.fetcher.read(&file)?;
                // A pointer names a profile, not another pointer.
                let profile =
                    SpeedProfile::from_json(&text).with_context(|| format!("read {file}"))?;
                let loaded = Loaded {
                    file,
                    hash: hash(&text),
                };
                (Box::new(profile), loaded)
            }
        };
        Ok(Outcome::New(profile, loaded))
    }

    /// Records a profile [`Loader::load`] found as the one in service, once the caller has
    /// stored it: so a load whose profile never reached service (a store that didn't happen,
    /// or a panic between) leaves the next load to find it again, rather than call the source
    /// unchanged.
    pub(crate) fn loaded(&mut self, loaded: Loaded) {
        self.loaded = Some(loaded);
    }
}

/// A line about a profile, for the log.
pub(crate) fn describe(profile: &SpeedProfile) -> String {
    let mut parts = vec![match profile.published() {
        Some(published) => format!("version {}, published {published}", profile.version()),
        None => format!("version {}", profile.version()),
    }];
    let regions: Vec<&str> = profile.region_names().collect();
    if !regions.is_empty() {
        parts.push(format!("regions {}", regions.join(", ")));
    }
    let mut multipliers = false;
    if let Some(grid) = profile.grid() {
        let (curves, region_values, cells, controls) = grid.counts();
        parts.push(format!(
            "a grid of {curves} curves, {region_values} curve region values, {cells} cell \
             values, and {controls} control multipliers"
        ));
        multipliers = controls > 0;
    }
    let delays: Vec<&str> = profile.regions_with_control_delays().collect();
    let mut table = if delays.is_empty() {
        "control delays from the compiled-in table".to_owned()
    } else {
        format!(
            "control delays from regions {} (the compiled-in table elsewhere)",
            delays.join(", ")
        )
    };
    if multipliers {
        table.push_str(", times the grid's multipliers where it has them");
    }
    parts.push(table);
    parts.join("; ")
}

/// What [`reload`] did.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Reloaded {
    /// The source names the profile loaded already.
    Unchanged,
    /// A new profile replaced the old.
    Replaced,
    /// The load failed, and the old profile stays.
    Failed,
    /// The reload panicked (a bug), and the old profile stays.
    Panicked,
}

/// One reload: a load, and if it found a new profile, the profile swapped into `slot`.
pub(crate) fn reload(loader: &mut Loader, slot: &SharedSpeedProfile) -> Reloaded {
    let started = std::time::Instant::now();
    match loader.load() {
        Ok(Outcome::Unchanged) => Reloaded::Unchanged,
        Ok(Outcome::New(profile, found)) => {
            info!(
                "speed profile reloaded from {}: {} (in {:.1} ms)",
                found.file(),
                describe(&profile),
                started.elapsed().as_secs_f64() * 1000.0
            );
            slot.store(Some(Arc::from(profile)));
            loader.loaded(found);
            Reloaded::Replaced
        }
        Err(e) => {
            warn!(
                "speed profile not reloaded from {}, keeping the one in service: {e:#}",
                loader.source()
            );
            Reloaded::Failed
        }
    }
}

/// One scheduled tick: `reload`, with a panic caught and logged at error level, so that a bug
/// in one load can't end the reloads (the thread would otherwise die silently, and the server
/// serve its old profile for good). The slot is untouched by a panicking load (a profile is
/// stored only once it is whole), and so is the loader's record of what it loaded (written
/// last), so the next tick starts afresh.
fn tick(source: &Location, reload: impl FnOnce() -> Reloaded) -> Reloaded {
    catch_unwind(AssertUnwindSafe(reload)).unwrap_or_else(|panic| {
        let message = panic
            .downcast_ref::<&str>()
            .map(|s| (*s).to_owned())
            .or_else(|| panic.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "a panic without a message".to_owned());
        error!(
            "speed profile reload from {source} panicked, keeping the one in service and \
             trying again at the next reload: {message}"
        );
        Reloaded::Panicked
    })
}

/// Reloads on a schedule, every `every`, on a thread of its own, for as long as the process
/// runs; a reload that panics is logged and the next one runs as usual ([`tick`]).
///
/// # Errors
///
/// Fails if the thread can't be started.
pub(crate) fn spawn_reloads(
    mut loader: Loader,
    slot: SharedSpeedProfile,
    every: Duration,
) -> anyhow::Result<()> {
    std::thread::Builder::new()
        .name("speed-profile-reload".to_owned())
        .spawn(move || {
            loop {
                std::thread::sleep(every);
                let source = loader.source().clone();
                tick(&source, || reload(&mut loader, &slot));
            }
        })
        .context("start the speed profile reload thread")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::Mutex;

    use serde_json::json;
    use valinor_sif::speed_profile::SpeedProfilePointer;

    use super::*;

    /// A version 1 profile of one region over Andorra with every class's time times `factor`.
    fn profile_json(factor: f64) -> String {
        let class = json!({
            "weekday": vec![factor; 24],
            "saturday": vec![factor; 24],
            "sunday": vec![factor; 24],
            "untimed": factor,
            "free_flow": factor,
        });
        json!({
            "format": "valinor_speed_profile",
            "version": 1,
            "regions": [{
                "name": format!("times {factor}"),
                "area": {"type": "Polygon", "coordinates": [[
                    [0.0, 41.0], [3.0, 41.0], [3.0, 44.0], [0.0, 44.0], [0.0, 41.0]
                ]]},
                "taper_m": 0,
                "classes": {"primary": class},
                "keep_default": ["motorway", "trunk", "secondary", "tertiary", "unclassified",
                                 "residential", "service_other"],
            }],
        })
        .to_string()
    }

    fn pointer_json(file: &str) -> String {
        SpeedProfilePointer::new(file)
            .expect("valid")
            .to_json()
            .expect("writes")
    }

    /// The region name of the profile in a slot (which says which file it came from).
    fn in_slot(slot: &SharedSpeedProfile) -> Option<String> {
        slot.load()
            .and_then(|p| p.region_names().next().map(str::to_owned))
    }

    fn loader(source: &Path) -> Loader {
        Loader::new(Location::Path(source.to_owned()), Fetcher::new(1 << 20))
    }

    fn write(path: &Path, text: &str) {
        std::fs::write(path, text).expect("write");
    }

    #[test]
    fn locations_are_paths_or_urls() {
        assert_eq!(
            "kcm.json".parse::<Location>().expect("a path"),
            Location::Path(PathBuf::from("kcm.json"))
        );
        assert_eq!(
            "HTTPS://example.com/p/latest.json#x"
                .parse::<Location>()
                .expect("a URL"),
            Location::Url("HTTPS://example.com/p/latest.json".to_owned())
        );
        assert!("".parse::<Location>().is_err());
        assert!("https://".parse::<Location>().is_err());
        assert!("http:///nohost".parse::<Location>().is_err());
    }

    #[test]
    fn pointers_name_files_beside_them() {
        let join = |base: &str, file: &str| {
            base.parse::<Location>()
                .expect("a location")
                .join(file)
                .expect("joins")
        };
        assert_eq!(
            join("/srv/priors/latest.json", "2026-11-29.json"),
            Location::Path(PathBuf::from("/srv/priors/2026-11-29.json"))
        );
        assert_eq!(
            join("latest.json", "runs/a.json"),
            Location::Path(PathBuf::from("runs/a.json"))
        );
        assert_eq!(
            join(
                "https://bucket.example/priors/latest.json?x=1",
                "2026-11-29.json"
            ),
            Location::Url("https://bucket.example/priors/2026-11-29.json".to_owned())
        );
        assert_eq!(
            join("http://localhost:8080", "a.json"),
            Location::Url("http://localhost:8080/a.json".to_owned())
        );
        assert_eq!(
            join("http://localhost:8080/dir/", "a.json"),
            Location::Url("http://localhost:8080/dir/a.json".to_owned())
        );
    }

    #[test]
    fn a_good_file_replaces_the_profile_and_a_bad_one_keeps_it() {
        let dir = tempfile::tempdir().expect("a directory");
        let file = dir.path().join("profile.json");
        write(&file, &profile_json(1.5));
        let mut loader = loader(&file);
        let slot = SharedSpeedProfile::default();
        assert_eq!(reload(&mut loader, &slot), Reloaded::Replaced);
        assert_eq!(in_slot(&slot).as_deref(), Some("times 1.5"));
        // The same bytes again: nothing to do, and the very same profile stays.
        let before = slot.load().expect("a profile");
        assert_eq!(reload(&mut loader, &slot), Reloaded::Unchanged);
        assert!(Arc::ptr_eq(&before, &slot.load().expect("a profile")));
        // A new file replaces it.
        write(&file, &profile_json(2.0));
        assert_eq!(reload(&mut loader, &slot), Reloaded::Replaced);
        assert_eq!(in_slot(&slot).as_deref(), Some("times 2"));
        // Broken files keep it: JSON that doesn't parse, a profile that fails its checks, a
        // file that's gone, and one over the size limit.
        for bad in [
            "{".to_owned(),
            profile_json(20.0),
            r#"{"format": "valinor_speed_profile_pointer", "version": 1, "file": "../a.json"}"#
                .to_owned(),
            "x".repeat(2 << 20),
        ] {
            write(&file, &bad);
            assert_eq!(reload(&mut loader, &slot), Reloaded::Failed);
            assert_eq!(in_slot(&slot).as_deref(), Some("times 2"));
        }
        std::fs::remove_file(&file).expect("remove");
        assert_eq!(reload(&mut loader, &slot), Reloaded::Failed);
        assert_eq!(in_slot(&slot).as_deref(), Some("times 2"));
        // And the old file back is no change.
        write(&file, &profile_json(2.0));
        assert_eq!(reload(&mut loader, &slot), Reloaded::Unchanged);
    }

    #[test]
    fn a_pointer_to_the_loaded_file_does_no_work() {
        let dir = tempfile::tempdir().expect("a directory");
        let latest = dir.path().join("latest.json");
        write(&dir.path().join("2026-11-28.json"), &profile_json(1.5));
        write(&latest, &pointer_json("2026-11-28.json"));
        let mut loader = loader(&latest);
        let slot = SharedSpeedProfile::default();
        assert_eq!(reload(&mut loader, &slot), Reloaded::Replaced);
        assert_eq!(in_slot(&slot).as_deref(), Some("times 1.5"));
        // The file it names isn't read again: even broken, it isn't noticed.
        write(&dir.path().join("2026-11-28.json"), "{");
        assert_eq!(reload(&mut loader, &slot), Reloaded::Unchanged);
        assert_eq!(in_slot(&slot).as_deref(), Some("times 1.5"));
        // A new run's file and pointer.
        write(&dir.path().join("2026-11-29.json"), &profile_json(2.0));
        write(&latest, &pointer_json("2026-11-29.json"));
        assert_eq!(reload(&mut loader, &slot), Reloaded::Replaced);
        assert_eq!(in_slot(&slot).as_deref(), Some("times 2"));
        // A pointer to a missing, broken, or pointer file keeps the profile, and is tried
        // again at the next reload.
        for (name, text) in [
            ("2026-11-30.json", None),
            ("2026-12-01.json", Some("[]".to_owned())),
            ("2026-12-02.json", Some(pointer_json("2026-11-29.json"))),
        ] {
            if let Some(text) = text {
                write(&dir.path().join(name), &text);
            }
            write(&latest, &pointer_json(name));
            assert_eq!(reload(&mut loader, &slot), Reloaded::Failed, "{name}");
            assert_eq!(in_slot(&slot).as_deref(), Some("times 2"));
        }
        write(&dir.path().join("2026-11-30.json"), &profile_json(3.0));
        write(&latest, &pointer_json("2026-11-30.json"));
        assert_eq!(reload(&mut loader, &slot), Reloaded::Replaced);
        assert_eq!(in_slot(&slot).as_deref(), Some("times 3"));
        // Back to an earlier run's file: a new load.
        write(&latest, &pointer_json("2026-11-29.json"));
        assert_eq!(reload(&mut loader, &slot), Reloaded::Replaced);
        assert_eq!(in_slot(&slot).as_deref(), Some("times 2"));
    }

    #[test]
    fn a_panicking_reload_is_caught_and_the_next_one_runs() {
        let dir = tempfile::tempdir().expect("a directory");
        let file = dir.path().join("profile.json");
        write(&file, &profile_json(1.5));
        let mut loader = loader(&file);
        let slot = SharedSpeedProfile::default();
        let source = loader.source().clone();
        assert_eq!(
            tick(&source, || reload(&mut loader, &slot)),
            Reloaded::Replaced
        );
        // A bug in a load, with a message of either kind, and one without.
        assert_eq!(tick(&source, || panic!("a bug")), Reloaded::Panicked);
        let n = 7;
        assert_eq!(tick(&source, || panic!("bug {n}")), Reloaded::Panicked);
        assert_eq!(
            tick(&source, || std::panic::panic_any(3_u8)),
            Reloaded::Panicked
        );
        assert_eq!(in_slot(&slot).as_deref(), Some("times 1.5"));
        // A panic partway through a load, after it read the new file: the profile in service
        // stays, and the next tick loads the new file as if nothing happened.
        write(&file, &profile_json(2.0));
        assert_eq!(
            tick(&source, || {
                let _ = loader.fetcher.read(&source);
                panic!("after the read")
            }),
            Reloaded::Panicked
        );
        assert_eq!(in_slot(&slot).as_deref(), Some("times 1.5"));
        assert_eq!(
            tick(&source, || reload(&mut loader, &slot)),
            Reloaded::Replaced
        );
        assert_eq!(in_slot(&slot).as_deref(), Some("times 2"));
    }

    #[test]
    fn a_profile_that_never_reached_service_is_loaded_again() {
        let dir = tempfile::tempdir().expect("a directory");
        let latest = dir.path().join("latest.json");
        write(&dir.path().join("a.json"), &profile_json(1.5));
        write(&latest, &pointer_json("a.json"));
        let mut loader = loader(&latest);
        let slot = SharedSpeedProfile::default();
        assert_eq!(reload(&mut loader, &slot), Reloaded::Replaced);
        // A new run, whose load succeeds but whose profile is never stored (as if a panic
        // came between the load and the store).
        write(&dir.path().join("b.json"), &profile_json(2.0));
        write(&latest, &pointer_json("b.json"));
        let source = loader.source().clone();
        assert_eq!(
            tick(&source, || {
                assert!(matches!(loader.load(), Ok(Outcome::New(..))));
                panic!("before the store")
            }),
            Reloaded::Panicked
        );
        assert_eq!(in_slot(&slot).as_deref(), Some("times 1.5"));
        // The next reload doesn't take the pointer as unchanged: it puts the new run in.
        assert_eq!(reload(&mut loader, &slot), Reloaded::Replaced);
        assert_eq!(in_slot(&slot).as_deref(), Some("times 2"));
        assert_eq!(reload(&mut loader, &slot), Reloaded::Unchanged);
        // Likewise for a profile named directly.
        let file = dir.path().join("b.json");
        let mut direct = super::Loader::new(Location::Path(file.clone()), Fetcher::new(1 << 20));
        assert!(matches!(direct.load(), Ok(Outcome::New(..))));
        assert_eq!(reload(&mut direct, &slot), Reloaded::Replaced);
        assert_eq!(reload(&mut direct, &slot), Reloaded::Unchanged);
    }

    #[test]
    fn requests_keep_the_profile_they_started_with() {
        let dir = tempfile::tempdir().expect("a directory");
        let file = dir.path().join("profile.json");
        write(&file, &profile_json(1.5));
        let mut loader = loader(&file);
        let slot = SharedSpeedProfile::default();
        reload(&mut loader, &slot);
        // A request's snapshot is its own: a reload replaces the slot's, not the request's.
        let snapshot = slot.load().expect("a profile");
        write(&file, &profile_json(2.0));
        assert_eq!(reload(&mut loader, &slot), Reloaded::Replaced);
        assert_eq!(snapshot.region_names().next(), Some("times 1.5"));
        assert_eq!(in_slot(&slot).as_deref(), Some("times 2"));
        // Clones of the slot (the router's config holds one) see the swap.
        let clone = slot.clone();
        write(&file, &profile_json(3.0));
        reload(&mut loader, &slot);
        assert_eq!(in_slot(&clone).as_deref(), Some("times 3"));
    }

    /// A one-thread HTTP server of fixed files, counting the requests for each path.
    struct Files {
        address: String,
        hits: Arc<Mutex<Vec<String>>>,
    }

    impl Files {
        fn serve(files: Arc<Mutex<Vec<(String, String)>>>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
            let address = format!("http://{}", listener.local_addr().expect("an address"));
            let hits = Arc::new(Mutex::new(Vec::new()));
            let seen = Arc::clone(&hits);
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { continue };
                    let mut reader = BufReader::new(stream.try_clone().expect("a stream"));
                    let mut line = String::new();
                    if reader.read_line(&mut line).is_err() {
                        continue;
                    }
                    let path = line.split(' ').nth(1).unwrap_or("").to_owned();
                    // The rest of the head.
                    loop {
                        let mut header = String::new();
                        if reader.read_line(&mut header).map_or(true, |n| n == 0)
                            || header == "\r\n"
                        {
                            break;
                        }
                    }
                    seen.lock().expect("lock").push(path.clone());
                    let body = files
                        .lock()
                        .expect("lock")
                        .iter()
                        .find(|(p, _)| *p == path)
                        .map(|(_, b)| b.clone());
                    let response = match body {
                        Some(b) => format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
                            b.len()
                        ),
                        None => {
                            "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                                .to_owned()
                        }
                    };
                    let _ = stream.write_all(response.as_bytes());
                    let _ = stream.read(&mut [0; 1]);
                }
            });
            Self { address, hits }
        }

        fn hits(&self, path: &str) -> usize {
            self.hits
                .lock()
                .expect("lock")
                .iter()
                .filter(|p| *p == path)
                .count()
        }
    }

    #[test]
    fn urls_load_as_paths_do() {
        let files = Arc::new(Mutex::new(vec![
            ("/priors/latest.json".to_owned(), pointer_json("a.json")),
            ("/priors/a.json".to_owned(), profile_json(1.5)),
            ("/priors/big.json".to_owned(), "x".repeat(2 << 20)),
        ]));
        let server = Files::serve(Arc::clone(&files));
        let source: Location = format!("{}/priors/latest.json", server.address)
            .parse()
            .expect("a URL");
        let mut loader = Loader::new(source, Fetcher::new(1 << 20));
        let slot = SharedSpeedProfile::default();
        assert_eq!(reload(&mut loader, &slot), Reloaded::Replaced);
        assert_eq!(in_slot(&slot).as_deref(), Some("times 1.5"));
        // The pointer again: it alone is fetched.
        assert_eq!(reload(&mut loader, &slot), Reloaded::Unchanged);
        assert_eq!(server.hits("/priors/latest.json"), 2);
        assert_eq!(server.hits("/priors/a.json"), 1);
        // Missing (404) and too large: kept, each fetched once (no retries).
        for (name, path) in [
            ("gone.json", "/priors/gone.json"),
            ("big.json", "/priors/big.json"),
        ] {
            files.lock().expect("lock")[0].1 = pointer_json(name);
            assert_eq!(reload(&mut loader, &slot), Reloaded::Failed, "{name}");
            assert_eq!(server.hits(path), 1);
            assert_eq!(in_slot(&slot).as_deref(), Some("times 1.5"));
        }
        files
            .lock()
            .expect("lock")
            .push(("/priors/b.json".to_owned(), profile_json(2.0)));
        files.lock().expect("lock")[0].1 = pointer_json("b.json");
        assert_eq!(reload(&mut loader, &slot), Reloaded::Replaced);
        assert_eq!(in_slot(&slot).as_deref(), Some("times 2"));
    }
}
