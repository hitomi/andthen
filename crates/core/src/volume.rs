//! Image volume v1. The storage adapter manages SQLite, the host owns files.
//! A writer emits 4 MiB parts. A reader also accepts older, shorter parts.
use sha2::{Digest, Sha256};
use std::{ffi::CStr, ops::Range};

pub const CHUNK_SIZE: usize = 4 * 1024 * 1024;

pub fn chunk_range(length: usize, part: usize) -> Option<Range<usize>> {
    let start = part.checked_mul(CHUNK_SIZE)?;
    (start < length).then(|| start..length.min(start.saturating_add(CHUNK_SIZE)))
}

/// These tags describe the existing images.format column, not a decoder's
/// supported formats. In particular v1 labels any ftyp container as HEIF.
pub fn media_type(bytes: &[u8]) -> &'static CStr {
    match bytes {
        [137, 80, 78, 71, 13, 10, 26, 10, ..] => c"image/png",
        [255, 216, 255, ..] => c"image/jpeg",
        [71, 73, 70, 56, ..] => c"image/gif",
        _ if bytes.get(4..8) == Some(b"ftyp") => c"image/heif",
        _ if bytes.get(8..12) == Some(b"WEBP") => c"image/webp",
        [73, 73, 42, 0, ..] | [77, 77, 0, 42, ..] => c"image/tiff",
        _ => c"application/octet-stream",
    }
}

/// One directory entry plus B-tree and overflow-page overhead.
pub fn estimated_bytes(count: i64) -> i64 {
    count.saturating_add((count / 4088 + 1) * 8 + 4096)
}

/// Never split an image. An empty volume accepts an oversized first image.
/// Widen the calculation because the catalog may contain extreme values.
pub fn should_roll(count: i64, bytes: i64, reusable: i64, estimate: i64, target: i64) -> bool {
    count > 0
        && i128::from(bytes) - i128::from(reusable) + i128::from(estimate) > i128::from(target)
}

/// The host probes file identity and supplies only a writable, local volume.
/// A preference change affects the next file, never the current file's limit.
#[derive(Clone, Copy, Debug)]
pub struct Capacity {
    pub count: i64,
    pub bytes: i64,
    pub reusable: i64,
    pub target: i64,
}

#[repr(C)]
#[derive(Debug, PartialEq, Eq)]
pub struct Placement {
    pub seal_current: bool,
    pub create: bool,
    pub seal_written: bool,
}

pub fn placement(
    active: Option<Capacity>,
    estimate: i64,
    length: i64,
    new_limit: i64,
) -> Placement {
    let seal_current =
        active.is_some_and(|v| should_roll(v.count, v.bytes, v.reusable, estimate, v.target));
    let create = active.is_none() || seal_current;
    let limit = active.filter(|_| !create).map_or(new_limit, |v| v.target);
    Placement {
        seal_current,
        create,
        seal_written: length > limit,
    }
}

/// Only a pending seal may get one version ahead of its catalog entry.
pub fn version_matches(
    actual: i64,
    sealed: bool,
    catalog: i64,
    catalog_sealed: bool,
    reserved: bool,
) -> bool {
    if sealed == catalog_sealed {
        actual == catalog
    } else {
        sealed && reserved && catalog.checked_add(1) == Some(actual)
    }
}

pub struct ImageVerifier {
    hash: Sha256,
    next: i64,
    remaining: i64,
}

impl ImageVerifier {
    pub fn new(expected: i64) -> Self {
        Self {
            hash: Sha256::new(),
            next: 0,
            remaining: expected,
        }
    }

    /// Consume SQLite's borrowed BLOB before advancing its cursor. A broken
    /// chain is permanently invalid, even if the caller goes on reading.
    pub fn push(&mut self, part: i64, bytes: &[u8]) -> bool {
        if self.next != part
            || bytes.is_empty()
            || bytes.len() > CHUNK_SIZE
            || bytes.len() as i64 > self.remaining
        {
            self.remaining = -1;
            return false;
        }
        self.hash.update(bytes);
        self.next += 1;
        self.remaining -= bytes.len() as i64;
        true
    }

    pub fn matches(&self, image_id: &[u8]) -> bool {
        if self.next == 0 || self.remaining != 0 || image_id.len() != 64 {
            return false;
        }
        const HEX: &[u8; 16] = b"0123456789abcdef";
        self.hash
            .clone()
            .finalize()
            .iter()
            .zip(image_id.as_chunks::<2>().0)
            .all(|(&byte, &pair)| {
                pair == [HEX[usize::from(byte >> 4)], HEX[usize::from(byte & 15)]]
            })
    }
}

/// Bind purge authorization to the complete inventory difference, not only
/// the number of missing objects. V1 hashes the sorted IDs separated by LF.
pub fn deletion_digest<'a>(images: impl IntoIterator<Item = &'a str>) -> String {
    let mut sorted: Vec<_> = images.into_iter().collect();
    sorted.sort_unstable();
    let mut hash = Sha256::new();
    for (i, id) in sorted.into_iter().enumerate() {
        if i != 0 {
            hash.update(b"\n");
        }
        hash.update(id.as_bytes());
    }
    use std::fmt::Write;
    let mut hex = String::with_capacity(64);
    for byte in hash.finalize() {
        write!(&mut hex, "{byte:02x}").expect("writing hex to String");
    }
    hex
}
