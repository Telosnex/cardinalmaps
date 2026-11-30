//! Writing a run's files to the output directory, so that a refused file can never take the
//! place of a published one.
//!
//! - A file that passes the check is written as `<date>.json`, then `latest.json` names it.
//! - A refused file is written as `<date>.refused.json`, for inspection: a name no pointer may
//!   name as published, so a later sync can't mistake it for one, and `<date>.json` and
//!   `latest.json` are left alone.
//! - A passing file never replaces the dated file `latest.json` names unless it is the same,
//!   byte for byte: a second run on one date must not change what servers already load
//!   (servers that start later would read the new bytes under the published name).
//!
//! Every file is written to a temporary name beside it and renamed, so a reader never sees half
//! a file.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use thiserror::Error;
use valinor_sif::speed_profile::{PointerError, SpeedProfilePointer};

use crate::job::JobOutput;

/// The pointer's name in the output directory.
pub const POINTER_NAME: &str = "latest.json";

/// What was written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Published {
    /// The file passed and `latest.json` names it.
    Published(PathBuf),
    /// The file was refused, and written under this name for inspection only.
    Refused(PathBuf),
}

/// A failure to write a run's files.
#[derive(Debug, Error)]
pub enum PublishError {
    /// Writing or reading a file failed.
    #[error("{action} {path}: {source}")]
    Io {
        action: &'static str,
        path: PathBuf,
        source: io::Error,
    },
    /// The pointer in the directory can't be read.
    #[error("read the pointer {path}: {source}")]
    Pointer { path: PathBuf, source: PointerError },
    /// The run would replace the published file with different bytes.
    #[error(
        "publish {path}: latest.json names it, and this run's file differs from it; a run can't \
         replace a published file (run for another date, or move the published one away)"
    )]
    WouldReplacePublished { path: PathBuf },
}

fn io_error(action: &'static str, path: &Path) -> impl FnOnce(io::Error) -> PublishError {
    let path = path.to_owned();
    move |source| PublishError::Io {
        action,
        path,
        source,
    }
}

/// Writes a file whole or not at all.
fn write_atomically(path: &Path, contents: &[u8]) -> Result<(), PublishError> {
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(".partial");
    let temporary = PathBuf::from(temporary);
    fs::write(&temporary, contents).map_err(io_error("write", &temporary))?;
    fs::rename(&temporary, path).map_err(io_error("rename to", path))
}

/// The name a refused file is written under.
#[must_use]
pub fn refused_name(file_name: &str) -> String {
    match file_name.strip_suffix(".json") {
        Some(stem) => format!("{stem}.refused.json"),
        None => format!("{file_name}.refused"),
    }
}

/// Writes a run's files to `dir` (see the module documentation).
///
/// # Errors
///
/// Fails if a file can't be written or the pointer there can't be read, or if the run would
/// replace the published file with different bytes (then nothing is written).
pub fn publish(out: &JobOutput, dir: &Path) -> Result<Published, PublishError> {
    fs::create_dir_all(dir).map_err(io_error("create", dir))?;
    if !out.check.passes() {
        let path = dir.join(refused_name(&out.file_name));
        write_atomically(&path, out.json.as_bytes())?;
        return Ok(Published::Refused(path));
    }
    let dated = dir.join(&out.file_name);
    let pointer_path = dir.join(POINTER_NAME);
    match fs::read_to_string(&pointer_path) {
        Ok(text) => {
            let pointer =
                SpeedProfilePointer::from_json(&text).map_err(|source| PublishError::Pointer {
                    path: pointer_path.clone(),
                    source,
                })?;
            if pointer.file() == out.file_name {
                match fs::read(&dated) {
                    Ok(bytes) if bytes == out.json.as_bytes() => {}
                    Ok(_) => return Err(PublishError::WouldReplacePublished { path: dated }),
                    // The pointer names a file that isn't there: nothing to protect.
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(e) => return Err(io_error("read", &dated)(e)),
                }
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(io_error("read", &pointer_path)(e)),
    }
    write_atomically(&dated, out.json.as_bytes())?;
    let pointer = out
        .pointer
        .to_json()
        .map_err(|source| PublishError::Pointer {
            path: pointer_path.clone(),
            source,
        })?;
    write_atomically(&pointer_path, (pointer + "\n").as_bytes())?;
    Ok(Published::Published(dated))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::job::Check;
    use crate::output::Written;

    fn output(json: &str, passes: bool) -> JobOutput {
        JobOutput {
            file_name: "2026-11-29.json".to_owned(),
            json: json.to_owned(),
            pointer: SpeedProfilePointer::new("2026-11-29.json").expect("a pointer"),
            check: Check {
                held_out_km: 100.0,
                new: Some(if passes { 0.1 } else { 0.3 }),
                current: Some(0.2),
                current_published: None,
            },
            written: Written::default(),
        }
    }

    fn read(dir: &Path, name: &str) -> Option<String> {
        fs::read_to_string(dir.join(name)).ok()
    }

    #[test]
    fn a_refused_file_never_takes_a_published_name() {
        let dir = tempfile::tempdir().expect("tempdir");
        let d = dir.path();
        assert_eq!(
            publish(&output("first", true), d).expect("publishes"),
            Published::Published(d.join("2026-11-29.json"))
        );
        assert_eq!(read(d, "2026-11-29.json").as_deref(), Some("first"));
        let pointer = read(d, POINTER_NAME).expect("a pointer");
        // A second run on the same date that scores worse: written aside, nothing else touched.
        assert_eq!(
            publish(&output("worse", false), d).expect("writes aside"),
            Published::Refused(d.join("2026-11-29.refused.json"))
        );
        assert_eq!(read(d, "2026-11-29.json").as_deref(), Some("first"));
        assert_eq!(read(d, "2026-11-29.refused.json").as_deref(), Some("worse"));
        assert_eq!(read(d, POINTER_NAME), Some(pointer.clone()));
        // A second passing run with other bytes can't replace the published file either.
        let err = publish(&output("other", true), d).expect_err("refuses");
        assert!(
            matches!(err, PublishError::WouldReplacePublished { .. }),
            "{err}"
        );
        assert_eq!(read(d, "2026-11-29.json").as_deref(), Some("first"));
        assert_eq!(read(d, POINTER_NAME), Some(pointer));
        // The same bytes again are fine.
        assert!(publish(&output("first", true), d).is_ok());
        // A run of another date may follow.
        let mut next = output("next", true);
        next.file_name = "2026-11-30.json".to_owned();
        next.pointer = SpeedProfilePointer::new("2026-11-30.json").expect("a pointer");
        assert!(publish(&next, d).is_ok());
        assert!(
            read(d, POINTER_NAME)
                .expect("a pointer")
                .contains("2026-11-30.json")
        );
        // A refused first run leaves no pointer and no dated file.
        let fresh = tempfile::tempdir().expect("tempdir");
        publish(&output("worse", false), fresh.path()).expect("writes aside");
        assert_eq!(read(fresh.path(), POINTER_NAME), None);
        assert_eq!(read(fresh.path(), "2026-11-29.json"), None);
    }

    #[test]
    fn refused_names() {
        assert_eq!(refused_name("2026-11-29.json"), "2026-11-29.refused.json");
        assert_eq!(refused_name("x"), "x.refused");
        // A pointer can't name a refused file as published by accident: it's another name.
        assert_ne!(refused_name("2026-11-29.json"), "2026-11-29.json");
    }
}
