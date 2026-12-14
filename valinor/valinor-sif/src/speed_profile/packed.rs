//! Read the published zstd `SquashFS` directly, with no mount or temporary tree.

use std::collections::BTreeMap;
use std::io::{Cursor, Read};

use backhand::{FilesystemReader, InnerNode};

use super::regional::read_assembled;
use super::{ImageError, ImageManifest, SpeedProfile};

/// Reads a packed image, in memory: the manifest and the files it lists, which may together
/// unpack to at most `max_bytes`. Only the assembled grid gets a costing index.
///
/// # Errors
///
/// Fails if the bytes aren't a squashfs image this build reads (version 4, compressed with
/// zstd or not at all); if the manifest or a file it lists isn't in it as a plain file,
/// doesn't unpack, isn't UTF-8, or takes the unpacked size over the limit; or as
/// `read_image_with`.
pub fn read_packed_profile(
    bytes: Vec<u8>,
    max_bytes: u64,
) -> Result<(ImageManifest, SpeedProfile), ImageError> {
    let filesystem = FilesystemReader::from_reader(Cursor::new(bytes))
        .map_err(|e| ImageError::Squashfs(e.to_string()))?;
    // Plain files by their path in the image, without the root's `/`.
    let files: BTreeMap<&str, _> = filesystem
        .files()
        .filter_map(|node| {
            let InnerNode::File(file) = &node.inner else {
                return None;
            };
            let name = node.fullpath.strip_prefix("/").ok()?.to_str()?;
            Some((name, file))
        })
        .collect();
    let mut left = max_bytes;
    read_assembled(
        |name| {
            let unfit = |problem: String| ImageError::File {
                file: name.to_owned(),
                problem,
            };
            let file = files
                .get(name)
                .ok_or_else(|| unfit("it isn't in the image, as a plain file".to_owned()))?;
            let length = file.file_len() as u64;
            if length > left {
                return Err(unfit(format!(
                    "with it, the image unpacks to more than the limit of {max_bytes} bytes"
                )));
            }
            left -= length;
            let mut unpacked = Vec::new();
            // One byte past its size tells a file of its size from one that unpacks to more.
            filesystem
                .file(file)
                .reader()
                .take(length.saturating_add(1))
                .read_to_end(&mut unpacked)
                .map_err(|e| unfit(format!("it doesn't unpack: {e}")))?;
            if unpacked.len() as u64 != length {
                return Err(unfit("it doesn't unpack to its size".to_owned()));
            }
            String::from_utf8(unpacked).map_err(|_| unfit("it isn't UTF-8 text".to_owned()))
        },
        None,
    )
}
