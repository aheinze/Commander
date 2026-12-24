use dualpane_core::tr;
use image::ImageDecoder as _;
use std::io::{BufReader, Read};

use dualpane_core::{CancelToken, EntryKind, VPath};
use dualpane_vfs::Vfs;
use sha2::{Digest, Sha256};

pub mod accounts;
pub mod checksums;
pub mod compare;
pub mod disk_usage;
pub mod duplicates;
pub mod file_compare;
pub mod links;
pub mod list_tree;
pub mod rename_preview;
pub mod s3;
pub mod ssh_config;
pub mod templates;
pub mod trash;
#[cfg(test)]
use compare::compare_directories;

mod search;
#[cfg(test)]
use search::recursive_search;
pub use search::{
    MAX_CONTENT_BYTES, SearchHit, SearchOptions, SearchResults, search_tagged_files, stream_search,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ImageOutputFormat {
    Png,
    Jpeg,
    WebP,
    Bmp,
}

impl ImageOutputFormat {
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::WebP => "webp",
            Self::Bmp => "bmp",
        }
    }

    const fn image_format(self) -> image::ImageFormat {
        match self {
            Self::Png => image::ImageFormat::Png,
            Self::Jpeg => image::ImageFormat::Jpeg,
            Self::WebP => image::ImageFormat::WebP,
            Self::Bmp => image::ImageFormat::Bmp,
        }
    }
}

/// Cheap menu/command eligibility using the converter's enabled decoders.
/// Actual image contents are validated by the decoder when conversion starts.
pub fn supports_image_conversion(path: &VPath, kind: EntryKind) -> bool {
    kind == EntryKind::File
        && path
            .as_path()
            .extension()
            .and_then(image::ImageFormat::from_extension)
            .is_some_and(|format| format.reading_enabled())
}

pub fn convert_image(
    vfs: &dyn Vfs,
    source: &VPath,
    destination: &VPath,
    format: ImageOutputFormat,
    cancel: &CancelToken,
) -> Result<(), String> {
    cancel
        .check()
        .map_err(|_| tr("Image conversion cancelled").to_owned())?;
    let reader = BufReader::new(vfs.open_read(source).map_err(|error| error.to_string())?);
    let mut reader = image::ImageReader::new(reader);
    // Formats such as TGA have no identifying header. Keep the extension as a
    // fallback while allowing recognized file contents to override it.
    if let Ok(format) = image::ImageFormat::from_path(source.as_path()) {
        reader.set_format(format);
    }
    let image = reader
        .with_guessed_format()
        .map_err(|error| error.to_string())
        .and_then(|reader| decode_upright(reader).map_err(|error| error.to_string()))?;
    cancel
        .check()
        .map_err(|_| tr("Image conversion cancelled").to_owned())?;
    let mut writer = vfs
        .create_write(destination, dualpane_core::SizeHint::Unknown)
        .map_err(|error| error.to_string())?;
    image
        .write_to(&mut writer, format.image_format())
        .map_err(|error| error.to_string())
}

/// Turns the picture the way its camera noted, because the converted file does
/// not keep that note.
fn decode_upright(
    reader: image::ImageReader<impl std::io::BufRead + std::io::Seek>,
) -> image::ImageResult<image::DynamicImage> {
    let mut decoder = reader.into_decoder()?;
    let mut limits = image::Limits::default();
    limits.reserve(decoder.total_bytes())?;
    decoder.set_limits(limits)?;
    let orientation = decoder.orientation()?;
    let mut image = image::DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    Ok(image)
}

const READ_BUFFER_SIZE: usize = 128 * 1_024;
pub fn sha256(vfs: &dyn Vfs, path: &VPath, cancel: &CancelToken) -> Result<String, String> {
    let mut reader = vfs.open_read(path).map_err(|error| error.to_string())?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; READ_BUFFER_SIZE];
    loop {
        cancel
            .check()
            .map_err(|_| tr("Checksum cancelled").to_owned())?;
        let count = reader
            .read(&mut buffer)
            .map_err(|error| error.to_string())?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use dualpane_core::{CancelToken, VPath};
    use dualpane_vfs::LocalFs;

    use super::compare::CompareStatus;
    use super::{SearchOptions, compare_directories, recursive_search, sha256};

    #[test]
    fn search_checksum_and_compare_use_the_vfs() {
        let fixture = tempfile::tempdir().expect("fixture");
        let left = fixture.path().join("left");
        let right = fixture.path().join("right");
        fs::create_dir_all(&left).expect("left");
        fs::create_dir_all(&right).expect("right");
        fs::write(left.join("needle.txt"), "find the needle").expect("left file");
        fs::write(right.join("needle.txt"), "different").expect("right file");
        let cancel = CancelToken::new();

        let hits = recursive_search(
            &LocalFs,
            &VPath::from(left.as_path()),
            &SearchOptions {
                query: "needle".to_owned(),
                search_content: true,
                ..SearchOptions::default()
            },
            &cancel,
        )
        .expect("search");
        assert_eq!(hits.hits.len(), 1);
        assert_eq!(
            sha256(&LocalFs, &VPath::from(left.join("needle.txt")), &cancel).expect("checksum"),
            "9d6a242e1a2b40d9b3d72fbf34f34aac8a26e894868c78be4cd86610a72d7068"
        );
        let compared = compare_directories(
            &LocalFs,
            &VPath::from(left.as_path()),
            &VPath::from(right.as_path()),
            &cancel,
        )
        .expect("compare");
        assert_eq!(compared[0].status, CompareStatus::Different);
    }

    #[test]
    fn converted_photos_stay_upright() {
        let fixture = tempfile::tempdir().unwrap();
        let (source, converted) = (
            fixture.path().join("photo.jpg"),
            fixture.path().join("photo.png"),
        );
        let mut plain = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(40, 20)
            .write_to(&mut plain, image::ImageFormat::Jpeg)
            .unwrap();
        let plain = plain.into_inner();
        // An Exif block with orientation 6: turned a quarter to the right.
        let exif = b"Exif\0\0II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0";
        let length = u16::try_from(exif.len() + 2).unwrap().to_be_bytes();
        let photo = [&plain[..2], &[0xff, 0xe1], &length, exif, &plain[2..]].concat();
        fs::write(&source, photo).unwrap();
        super::convert_image(
            &LocalFs,
            &source.as_path().into(),
            &converted.as_path().into(),
            super::ImageOutputFormat::Png,
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(image::image_dimensions(converted).unwrap(), (20, 40));
    }
}
