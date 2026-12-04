//! Freedesktop Thumbnail Managing Standard (`~/.cache/thumbnails`) disk cache
//! with pure-Rust MD5 (RFC 1321) URI hashing.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, UNIX_EPOCH};

use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};

use crate::{Thumbnail, ThumbnailFingerprint};

/// Characters percent-encoded in `file://` URIs per RFC 3986 / Freedesktop spec.
const URI_ENCODE_SET: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'%')
    .add(b'<')
    .add(b'>')
    .add(b'?')
    .add(b'`')
    .add(b'{')
    .add(b'}');

static NEXT_CACHE_TMP: AtomicU64 = AtomicU64::new(1);

fn thumbnails_root() -> Option<PathBuf> {
    if let Some(cache_home) = std::env::var_os("XDG_CACHE_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(cache_home).join("thumbnails"));
    }
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(|home| PathBuf::from(home).join(".cache/thumbnails"))
}

fn bucket_for_edge(max_edge: u32) -> &'static str {
    if max_edge <= 128 { "normal" } else { "large" }
}

/// Converts a canonical local path to its Freedesktop `file://` URI.
pub(crate) fn file_uri_for_path(path: &Path) -> Option<String> {
    let raw = path.to_str()?;
    if !raw.starts_with('/') {
        return None;
    }
    let encoded = utf8_percent_encode(raw, URI_ENCODE_SET).to_string();
    Some(format!("file://{encoded}"))
}

fn cache_path_for(root: &Path, path: &Path, max_edge: u32) -> Option<PathBuf> {
    if path.starts_with(root) {
        return None;
    }
    if path.to_string_lossy().contains("/gvfs/") {
        return None;
    }
    let uri = file_uri_for_path(path)?;
    let hash = md5_hex(uri.as_bytes());
    Some(
        root.join(bucket_for_edge(max_edge))
            .join(format!("{hash}.png")),
    )
}

/// Attempts to load a fresh cached thumbnail from `~/.cache/thumbnails`.
pub(crate) fn load_cached(
    path: &Path,
    max_edge: u32,
    fingerprint: ThumbnailFingerprint,
) -> Option<Thumbnail> {
    let root = thumbnails_root()?;
    load_cached_in(&root, path, max_edge, fingerprint)
}

pub(crate) fn load_cached_in(
    root: &Path,
    path: &Path,
    max_edge: u32,
    fingerprint: ThumbnailFingerprint,
) -> Option<Thumbnail> {
    let cache_file = cache_path_for(root, path, max_edge)?;
    let cache_meta = fs::metadata(&cache_file).ok()?;
    if let Some(source_mtime) = fingerprint.modified {
        let cache_mtime = cache_meta.modified().ok()?;
        let source_secs = u64::try_from(source_mtime.seconds).ok()?;
        let source_time = UNIX_EPOCH + Duration::from_secs(source_secs);
        if cache_mtime < source_time {
            return None;
        }
    }
    let image = image::open(&cache_file).ok()?;
    let rgba = image.into_rgba8();
    let (width, height) = rgba.dimensions();
    if width == 0 || height == 0 {
        return None;
    }
    Some(Thumbnail {
        rgba: Arc::from(rgba.into_raw()),
        width,
        height,
        fingerprint,
    })
}

/// Atomically writes a rendered RGBA thumbnail into `~/.cache/thumbnails`.
pub(crate) fn store_cached(path: &Path, max_edge: u32, rgba: &[u8], width: u32, height: u32) {
    let Some(root) = thumbnails_root() else {
        return;
    };
    store_cached_in(&root, path, max_edge, rgba, width, height);
}

pub(crate) fn store_cached_in(
    root: &Path,
    path: &Path,
    max_edge: u32,
    rgba: &[u8],
    width: u32,
    height: u32,
) {
    let Some(cache_file) = cache_path_for(root, path, max_edge) else {
        return;
    };
    let Some(parent) = cache_file.parent() else {
        return;
    };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    let Some(buffer) = image::RgbaImage::from_raw(width, height, rgba.to_vec()) else {
        return;
    };
    let id = NEXT_CACHE_TMP.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(".commander-thumb-{}-{id}.png", std::process::id()));
    if buffer
        .save_with_format(&tmp, image::ImageFormat::Png)
        .is_ok()
    {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        }
        let _ = fs::rename(&tmp, &cache_file);
    } else {
        let _ = fs::remove_file(&tmp);
    }
}

/// Pure-Rust MD5 (RFC 1321) used solely for Freedesktop thumbnail filenames.
pub(crate) fn md5_hex(input: &[u8]) -> String {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    const K: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613,
        0xfd469501, 0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193,
        0xa679438e, 0x49b40821, 0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d,
        0x02441453, 0xd8a1e681, 0xe7d3fbc8, 0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed,
        0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a, 0xfffa3942, 0x8771f681, 0x6d9d6122,
        0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70, 0x289b7ec6, 0xeaa127fa,
        0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665, 0xf4292244,
        0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
        0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb,
        0xeb86d391,
    ];

    let bit_len = (input.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(input.len() + 72);
    padded.extend_from_slice(input);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_le_bytes());

    let mut a0: u32 = 0x6745_2301;
    let mut b0: u32 = 0xefcd_ab89;
    let mut c0: u32 = 0x98ba_dcfe;
    let mut d0: u32 = 0x1032_5476;

    for chunk in padded.as_chunks::<64>().0 {
        let mut m = [0_u32; 16];
        for (i, word) in m.iter_mut().enumerate() {
            let off = i * 4;
            *word =
                u32::from_le_bytes([chunk[off], chunk[off + 1], chunk[off + 2], chunk[off + 3]]);
        }
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i {
                0..=15 => ((b & c) | ((!b) & d), i),
                16..=31 => ((d & b) | ((!d) & c), (5 * i + 1) % 16),
                32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | (!d)), (7 * i) % 16),
            };
            let temp = d;
            d = c;
            c = b;
            let sum = a.wrapping_add(f).wrapping_add(K[i]).wrapping_add(m[g]);
            b = b.wrapping_add(sum.rotate_left(S[i]));
            a = temp;
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }

    let mut digest = [0_u8; 16];
    digest[0..4].copy_from_slice(&a0.to_le_bytes());
    digest[4..8].copy_from_slice(&b0.to_le_bytes());
    digest[8..12].copy_from_slice(&c0.to_le_bytes());
    digest[12..16].copy_from_slice(&d0.to_le_bytes());
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(32);
    for byte in digest {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn md5_matches_rfc1321_vectors() {
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(
            md5_hex(b"message digest"),
            "f96b697d7cb7938d525a2f31aaf161d0"
        );
    }

    #[test]
    fn stores_and_loads_cached_thumbnails_and_rejects_stale_ones() {
        let fixture = tempfile::tempdir().unwrap();
        let cache_root = fixture.path().join("thumbs");
        let source = fixture.path().join("photo with space.png");
        fs::write(&source, b"src").unwrap();
        let fp = ThumbnailFingerprint {
            identity: None,
            size: 3,
            modified: Some(dualpane_core::Timestamp {
                seconds: 1_000,
                nanoseconds: 0,
            }),
        };
        let pixels = vec![255_u8; 4 * 4 * 4];
        store_cached_in(&cache_root, &source, 128, &pixels, 4, 4);

        let loaded = load_cached_in(&cache_root, &source, 128, fp).expect("cached hit");
        assert_eq!((loaded.width, loaded.height), (4, 4));
        assert_eq!(loaded.rgba.as_ref(), pixels.as_slice());

        // A source mtime far in the future invalidates the cached PNG.
        let newer_fp = ThumbnailFingerprint {
            modified: Some(dualpane_core::Timestamp {
                seconds: 4_000_000_000,
                nanoseconds: 0,
            }),
            ..fp
        };
        assert!(load_cached_in(&cache_root, &source, 128, newer_fp).is_none());
    }
}
