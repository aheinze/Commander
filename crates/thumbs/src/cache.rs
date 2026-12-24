//! Freedesktop Thumbnail Managing Standard (`~/.cache/thumbnails`) disk cache
//! with pure-Rust MD5 (RFC 1321) URI hashing.

use std::fs;
use std::io::{Cursor, Write as _};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};

use crate::{Thumbnail, ThumbnailFingerprint};

/// Characters percent-encoded in `file://` URIs. The same ones as in GLib, or
/// other programs would look for the thumbnail under another name.
const URI_ENCODE_SET: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'%')
    .add(b';')
    .add(b'<')
    .add(b'>')
    .add(b'?')
    .add(b'[')
    .add(b'\\')
    .add(b']')
    .add(b'^')
    .add(b'`')
    .add(b'{')
    .add(b'|')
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
    let png = fs::read(&cache_file).ok()?;
    // Comparing with the age of the thumbnail is not enough: another picture
    // can take over the name and bring its older time along.
    let modified = fingerprint.modified?.seconds.to_string();
    if text(&png, MTIME)? != modified.as_bytes()
        || text(&png, SIZE).is_some_and(|size| size != fingerprint.size.to_string().as_bytes())
    {
        return None;
    }
    let image = image::load_from_memory_with_format(&png, image::ImageFormat::Png).ok()?;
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
pub(crate) fn store_cached(path: &Path, max_edge: u32, thumbnail: &Thumbnail) {
    let Some(root) = thumbnails_root() else {
        return;
    };
    store_cached_in(&root, path, max_edge, thumbnail);
}

pub(crate) fn store_cached_in(root: &Path, path: &Path, max_edge: u32, thumbnail: &Thumbnail) {
    // Without the source's time nobody could tell later whether this still fits.
    let (Some(uri), Some(modified)) = (file_uri_for_path(path), thumbnail.fingerprint.modified)
    else {
        return;
    };
    let Some(cache_file) = cache_path_for(root, path, max_edge) else {
        return;
    };
    let Some(parent) = cache_file.parent() else {
        return;
    };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    let mut png = Vec::new();
    if image::write_buffer_with_format(
        &mut Cursor::new(&mut png),
        &thumbnail.rgba,
        thumbnail.width,
        thumbnail.height,
        image::ExtendedColorType::Rgba8,
        image::ImageFormat::Png,
    )
    .is_err()
        || png.len() < TEXT_POSITION
    {
        return;
    }
    let texts = [
        text_chunk(URI, &uri),
        text_chunk(MTIME, &modified.seconds.to_string()),
        text_chunk(SIZE, &thumbnail.fingerprint.size.to_string()),
    ]
    .concat();
    png.splice(TEXT_POSITION..TEXT_POSITION, texts);
    let id = NEXT_CACHE_TMP.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(".commander-thumb-{}-{id}.png", std::process::id()));
    let written = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .and_then(|mut file| file.write_all(&png))
        .and_then(|()| fs::rename(&tmp, &cache_file));
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
}

const URI: &str = "Thumb::URI";
const MTIME: &str = "Thumb::MTime";
const SIZE: &str = "Thumb::Size";

const SIGNATURE: usize = 8;
/// Behind the signature and the header, which always is the first chunk.
const TEXT_POSITION: usize = SIGNATURE + 12 + 13;

/// A PNG `tEXt` chunk, which `image` cannot write.
fn text_chunk(keyword: &str, value: &str) -> Vec<u8> {
    let body = [b"tEXt", keyword.as_bytes(), b"\0", value.as_bytes()].concat();
    let mut crc = u32::MAX;
    for byte in &body {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
        }
    }
    [
        &((body.len() - 4) as u32).to_be_bytes()[..],
        &body,
        &(!crc).to_be_bytes(),
    ]
    .concat()
}

/// The value of a `tEXt` chunk, wherever another program put it.
fn text<'a>(png: &'a [u8], keyword: &str) -> Option<&'a [u8]> {
    let mut rest = png.get(SIGNATURE..)?;
    loop {
        let length = u32::from_be_bytes(*rest.first_chunk::<4>()?) as usize;
        let kind = rest.get(4..8)?;
        let data = rest.get(8..)?.get(..length)?;
        if kind == b"tEXt"
            && let Some(value) = data
                .strip_prefix(keyword.as_bytes())
                .and_then(|value| value.strip_prefix(b"\0"))
        {
            return Some(value);
        }
        rest = rest.get(length + 12..)?;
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
        let thumbnail = Thumbnail {
            rgba: Arc::from(pixels.as_slice()),
            width: 4,
            height: 4,
            fingerprint: fp,
        };
        store_cached_in(&cache_root, &source, 128, &thumbnail);

        let loaded = load_cached_in(&cache_root, &source, 128, fp).expect("cached hit");
        assert_eq!((loaded.width, loaded.height), (4, 4));
        assert_eq!(loaded.rgba.as_ref(), pixels.as_slice());

        // A picture that takes over the name is another one, however old it is.
        for (seconds, size) in [(4_000_000_000, 3), (500, 3), (1_000, 4)] {
            let other = ThumbnailFingerprint {
                size,
                modified: Some(dualpane_core::Timestamp {
                    seconds,
                    nanoseconds: 0,
                }),
                ..fp
            };
            assert!(load_cached_in(&cache_root, &source, 128, other).is_none());
        }
    }

    /// Other programs write their notes in any order and place, and none at all
    /// means that nobody knows which picture this shows.
    #[test]
    fn thumbnails_of_other_programs_are_used_only_with_the_right_time() {
        let fixture = tempfile::tempdir().unwrap();
        let source = fixture.path().join("IMG [1];ä.png");
        assert!(
            file_uri_for_path(&source)
                .unwrap()
                .ends_with("/IMG%20%5B1%5D%3B%C3%A4.png")
        );
        let cache_file = cache_path_for(fixture.path().join("t").as_path(), &source, 192).unwrap();
        fs::create_dir_all(cache_file.parent().unwrap()).unwrap();
        let fingerprint = ThumbnailFingerprint {
            identity: None,
            size: 3,
            modified: Some(dualpane_core::Timestamp {
                seconds: 1_000,
                nanoseconds: 5,
            }),
        };
        let mut plain = Vec::new();
        image::RgbaImage::from_pixel(2, 2, image::Rgba([1, 2, 3, 255]))
            .write_to(&mut Cursor::new(&mut plain), image::ImageFormat::Png)
            .unwrap();
        let load = |png: &[u8]| {
            fs::write(&cache_file, png).unwrap();
            load_cached_in(&fixture.path().join("t"), &source, 192, fingerprint).is_some()
        };
        assert!(!load(&plain));
        assert!(!load(b"no picture"));
        let end = plain.len() - 12;
        for (position, time, used) in [
            (TEXT_POSITION, "1000", true),
            (end, "1000", true),
            (end, "999", false),
        ] {
            let mut png = plain.clone();
            let notes = [text_chunk("Software", "Other"), text_chunk(MTIME, time)].concat();
            png.splice(position..position, notes);
            assert_eq!(load(&png), used, "{position} {time}");
        }
    }
}
