//! A cache of fetched tiles (and TileJSON) on disk, keyed by URL: an SQLite file holding
//! each response's body as the server sent it, its ETag, when it was fetched and last
//! used, and, for a response that may be kept only so long, when it expires. The least
//! recently used entries are evicted once it outgrows its size; an expired one is never
//! answered, and is deleted when it's next looked up, when the cache is opened, and
//! every [`PRUNE_EVERY`] while responses are stored.

use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension};

/// How often storing a response also deletes the expired ones.
pub const PRUNE_EVERY: Duration = Duration::from_secs(60);

/// What [`DiskCache::get`] found.
pub struct Cached {
    /// `None` for a URL the server had nothing at.
    pub data: Option<Vec<u8>>,
    pub etag: Option<String>,
    /// Time since it was fetched or last revalidated.
    pub age: Duration,
}

pub struct DiskCache {
    conn: Mutex<Connection>,
    /// Bytes it may hold.
    capacity: u64,
    /// Bytes it holds.
    size: Mutex<u64>,
    /// When expired responses were last deleted, in seconds since the epoch.
    pruned: Mutex<i64>,
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

impl DiskCache {
    /// Open (or create) the cache in `dir`, or keep it in memory without one.
    pub fn open(dir: Option<&Path>, capacity: u64) -> Result<Self> {
        let conn = match dir {
            Some(dir) => {
                std::fs::create_dir_all(dir)
                    .with_context(|| format!("creating {}", dir.display()))?;
                let path = dir.join("tiles.sqlite");
                let conn = Connection::open(&path)
                    .with_context(|| format!("opening {}", path.display()))?;
                // Several apps may share the cache. Use the pragma because rusqlite's
                // busy_timeout calls sqlite3_set_clientdata, absent on iOS 16.
                conn.pragma_update(None, "busy_timeout", 5_000)?;
                conn.pragma_update(None, "journal_mode", "WAL")?;
                conn.pragma_update(None, "synchronous", "NORMAL")?;
                conn
            }
            None => Connection::open_in_memory()?,
        };
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS responses (
                url TEXT PRIMARY KEY,
                data BLOB,
                etag TEXT,
                fetched INTEGER NOT NULL,
                used INTEGER NOT NULL,
                size INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS responses_used ON responses (used);",
        )?;
        // Caches made before responses could expire lack the column: theirs never do.
        let has_expires = conn
            .prepare("SELECT 1 FROM pragma_table_info('responses') WHERE name = 'expires'")?
            .exists([])?;
        if !has_expires {
            conn.execute_batch("ALTER TABLE responses ADD COLUMN expires INTEGER")?;
        }
        conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS responses_expires ON responses (expires)
                WHERE expires IS NOT NULL;",
        )?;
        let now = now();
        conn.execute(
            "DELETE FROM responses WHERE expires IS NOT NULL AND expires <= ?1",
            [now],
        )?;
        let size: i64 =
            conn.query_row("SELECT COALESCE(SUM(size), 0) FROM responses", [], |r| {
                r.get(0)
            })?;
        let cache = Self {
            conn: Mutex::new(conn),
            capacity,
            size: Mutex::new(size as u64),
            pruned: Mutex::new(now),
        };
        cache.evict()?;
        Ok(cache)
    }

    /// The response cached for `url`, marking it used; none once it has expired, when
    /// it's deleted.
    pub fn get(&self, url: &str) -> Result<Option<Cached>> {
        let conn = self.conn.lock().unwrap();
        let found = conn
            .prepare_cached(
                "SELECT data, etag, fetched, expires, size FROM responses WHERE url = ?1",
            )?
            .query_row([url], |r| {
                Ok((
                    r.get::<_, Option<Vec<u8>>>(0)?,
                    r.get(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                    r.get::<_, i64>(4)?,
                ))
            })
            .optional()?;
        let Some((data, etag, fetched, expires, size)) = found else {
            return Ok(None);
        };
        let now = now();
        if expires.is_some_and(|e| e <= now) {
            conn.prepare_cached("DELETE FROM responses WHERE url = ?1")?
                .execute([url])?;
            let mut total = self.size.lock().unwrap();
            *total = total.saturating_sub(size as u64);
            return Ok(None);
        }
        conn.prepare_cached("UPDATE responses SET used = ?2 WHERE url = ?1")?
            .execute((url, now))?;
        Ok(Some(Cached {
            data,
            etag,
            age: Duration::from_secs(now.saturating_sub(fetched) as u64),
        }))
    }

    /// Store the response for `url`: its body, or `None` if the server had nothing; kept
    /// for at most `lifetime` from now, if given, else until evicted.
    pub fn put(
        &self,
        url: &str,
        data: Option<&[u8]>,
        etag: Option<&str>,
        lifetime: Option<Duration>,
    ) -> Result<()> {
        let size = (url.len() + data.map_or(0, <[u8]>::len)) as u64;
        let now = now();
        {
            let conn = self.conn.lock().unwrap();
            let old: Option<i64> = conn
                .prepare_cached("SELECT size FROM responses WHERE url = ?1")?
                .query_row([url], |r| r.get(0))
                .optional()?;
            conn.prepare_cached(
                "INSERT OR REPLACE INTO responses (url, data, etag, fetched, used, size, expires)
                 VALUES (?1, ?2, ?3, ?4, ?4, ?5, ?6)",
            )?
            .execute((url, data, etag, now, size as i64, expiry(now, lifetime)))?;
            let mut total = self.size.lock().unwrap();
            *total = (*total + size).saturating_sub(old.unwrap_or(0) as u64);
        }
        self.prune(now)?;
        self.evict()
    }

    /// The server said the response cached for `url` is still current, for at most
    /// `lifetime` more if given, else until evicted.
    pub fn revalidated(&self, url: &str, lifetime: Option<Duration>) -> Result<()> {
        let now = now();
        self.conn
            .lock()
            .unwrap()
            .prepare_cached("UPDATE responses SET fetched = ?2, expires = ?3 WHERE url = ?1")?
            .execute((url, now, expiry(now, lifetime)))?;
        Ok(())
    }

    /// Delete the expired responses, if that wasn't done in the last [`PRUNE_EVERY`].
    fn prune(&self, now: i64) -> Result<()> {
        {
            let mut pruned = self.pruned.lock().unwrap();
            if now - *pruned < PRUNE_EVERY.as_secs() as i64 {
                return Ok(());
            }
            *pruned = now;
        }
        let conn = self.conn.lock().unwrap();
        let freed: i64 = conn.query_row(
            "SELECT COALESCE(SUM(size), 0) FROM responses
             WHERE expires IS NOT NULL AND expires <= ?1",
            [now],
            |r| r.get(0),
        )?;
        let deleted = conn.execute(
            "DELETE FROM responses WHERE expires IS NOT NULL AND expires <= ?1",
            [now],
        )?;
        let mut total = self.size.lock().unwrap();
        *total = total.saturating_sub(freed as u64);
        if deleted > 0 {
            log::debug!("tile cache: deleted {deleted} expired responses");
        }
        Ok(())
    }

    /// Drop the least recently used responses until it fits in nine tenths of its
    /// capacity, so that it isn't evicting on every store.
    fn evict(&self) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let mut total = self.size.lock().unwrap();
        if *total <= self.capacity {
            return Ok(());
        }
        let target = self.capacity / 10 * 9;
        let mut doomed = Vec::new();
        let mut left = *total;
        {
            let mut stmt = conn.prepare("SELECT url, size FROM responses ORDER BY used, rowid")?;
            let mut rows = stmt.query([])?;
            while left > target
                && let Some(row) = rows.next()?
            {
                doomed.push(row.get::<_, String>(0)?);
                left = left.saturating_sub(row.get::<_, i64>(1)? as u64);
            }
        }
        let tx = conn.unchecked_transaction()?;
        for url in &doomed {
            tx.execute("DELETE FROM responses WHERE url = ?1", [url])?;
        }
        tx.commit()?;
        log::debug!("tile cache: evicted {} responses", doomed.len());
        *total = left;
        Ok(())
    }
}

impl DiskCache {
    /// How long until `url`'s response expires (`None` inside: never), if it's cached.
    #[cfg(test)]
    pub fn expires_in(&self, url: &str) -> Option<Option<Duration>> {
        let expires: Option<i64> = self
            .conn
            .lock()
            .unwrap()
            .query_row("SELECT expires FROM responses WHERE url = ?1", [url], |r| {
                r.get(0)
            })
            .optional()
            .unwrap()?;
        Some(expires.map(|e| Duration::from_secs(e.saturating_sub(now()).max(0) as u64)))
    }
}

/// When a response stored at `now` for `lifetime` expires, in seconds since the epoch.
fn expiry(now: i64, lifetime: Option<Duration>) -> Option<i64> {
    lifetime.map(|l| now.saturating_add(l.as_secs().min(i64::MAX as u64) as i64))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evicts_the_least_recently_used() {
        let cache = DiskCache::open(None, 3000).unwrap();
        cache.put("a", Some(&[0; 1000]), None, None).unwrap();
        cache
            .put("b", Some(&[0; 1000]), Some("\"b\""), None)
            .unwrap();
        cache.put("c", None, None, None).unwrap();
        // Same second, so make `a` the most recently used by hand.
        let conn = cache.conn.lock().unwrap();
        conn.execute("UPDATE responses SET used = used + 10 WHERE url = 'a'", [])
            .unwrap();
        drop(conn);
        cache.put("d", Some(&[0; 1500]), None, None).unwrap();
        assert!(cache.get("b").unwrap().is_none());
        assert!(cache.get("a").unwrap().is_some());
        assert!(cache.get("d").unwrap().is_some());
        let empty = cache.get("c").unwrap().unwrap();
        assert!(empty.data.is_none() && empty.etag.is_none());
    }

    #[test]
    fn replacing_a_response_counts_its_size_once() {
        let cache = DiskCache::open(None, 10_000).unwrap();
        cache.put("a", Some(&[0; 4000]), None, None).unwrap();
        cache.put("a", Some(&[0; 4000]), None, None).unwrap();
        assert_eq!(*cache.size.lock().unwrap(), 4001);
        assert!(cache.get("a").unwrap().is_some());
    }

    /// Make `url`'s entry expire `secs` from now (negative: in the past).
    fn expire(cache: &DiskCache, url: &str, secs: i64) {
        let conn = cache.conn.lock().unwrap();
        conn.execute(
            "UPDATE responses SET expires = ?2 WHERE url = ?1",
            (url, now() + secs),
        )
        .unwrap();
    }

    #[test]
    fn an_expired_response_is_not_answered_and_is_deleted() {
        let cache = DiskCache::open(None, 1 << 20).unwrap();
        let week = Some(Duration::from_secs(7 * 24 * 60 * 60));
        cache.put("kept", Some(&[0; 100]), None, None).unwrap();
        cache.put("fresh", Some(&[0; 100]), None, week).unwrap();
        cache.put("stale", Some(&[0; 100]), None, week).unwrap();
        expire(&cache, "stale", -1);
        assert!(cache.get("kept").unwrap().is_some());
        assert!(cache.get("fresh").unwrap().is_some());
        assert!(cache.get("stale").unwrap().is_none());
        let rows: i64 = cache
            .conn
            .lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM responses", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 2);
        assert_eq!(*cache.size.lock().unwrap(), 2 * 100 + 4 + 5);
    }

    #[test]
    fn revalidating_sets_a_new_expiry() {
        let cache = DiskCache::open(None, 1 << 20).unwrap();
        let day = Some(Duration::from_secs(24 * 60 * 60));
        cache.put("a", Some(&[1]), Some("\"a\""), day).unwrap();
        expire(&cache, "a", 5);
        cache.revalidated("a", day).unwrap();
        let expires: i64 = cache
            .conn
            .lock()
            .unwrap()
            .query_row("SELECT expires FROM responses WHERE url = 'a'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert!(expires >= now() + 24 * 60 * 60 - 1, "{expires}");
    }

    #[test]
    fn opening_deletes_expired_responses_and_upgrades_an_old_cache() {
        let dir = std::env::temp_dir().join(format!(
            "sparkle-cache-test-{}-{}",
            std::process::id(),
            now()
        ));
        {
            // A cache from before responses could expire.
            std::fs::create_dir_all(&dir).unwrap();
            let conn = Connection::open(dir.join("tiles.sqlite")).unwrap();
            conn.execute_batch(
                "CREATE TABLE responses (
                    url TEXT PRIMARY KEY, data BLOB, etag TEXT,
                    fetched INTEGER NOT NULL, used INTEGER NOT NULL, size INTEGER NOT NULL
                );
                INSERT INTO responses VALUES ('old', x'00', NULL, 0, 0, 4);",
            )
            .unwrap();
        }
        {
            let cache = DiskCache::open(Some(&dir), 1 << 20).unwrap();
            assert!(cache.get("old").unwrap().is_some());
            cache
                .put("stale", Some(&[0; 10]), None, Some(Duration::from_secs(60)))
                .unwrap();
            expire(&cache, "stale", -1);
        }
        let cache = DiskCache::open(Some(&dir), 1 << 20).unwrap();
        let rows: i64 = cache
            .conn
            .lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM responses", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 1);
        assert_eq!(*cache.size.lock().unwrap(), 4);
        drop(cache);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
