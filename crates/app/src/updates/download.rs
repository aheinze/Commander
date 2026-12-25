use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;

use super::*;

/// Saves the package where the user asked for it.
pub(crate) fn download(
    update: &Available,
    asset: &Asset,
    destination: &Path,
    cancel: &CancelToken,
    progress: impl FnMut(u64),
) -> Result<PathBuf> {
    publish(asset, destination, cancel, |folder| {
        fetch(update, asset, folder, cancel, progress)
    })
}

/// Downloads the package into a temporary file in `folder` and verifies it.
pub(super) fn fetch(
    update: &Available,
    asset: &Asset,
    folder: &Path,
    cancel: &CancelToken,
    progress: impl FnMut(u64),
) -> Result<NamedTempFile> {
    check_cancel(cancel)?;
    let response = github::agent(600)
        .get(update.download_url(asset))
        .header(
            "User-Agent",
            concat!("Commander/", env!("CARGO_PKG_VERSION")),
        )
        .call()
        .map_err(|_| {
            Failure::new(tr(
                "Could not download the update. Check your connection and try again.",
            ))
        })?;
    if response.status().as_u16() != 200 {
        return Err(github::response_failure(response.status().as_u16(), None));
    }
    verify(
        response.into_body().into_reader(),
        asset,
        folder,
        cancel,
        progress,
    )
}

pub(super) fn publish(
    asset: &Asset,
    destination: &Path,
    cancel: &CancelToken,
    fetch: impl FnOnce(&Path) -> Result<NamedTempFile>,
) -> Result<PathBuf> {
    check_cancel(cancel)?;
    let parent = destination
        .parent()
        .ok_or_else(|| Failure::new(tr("Choose a local destination folder.")))?;
    // Never overwrite a user file, even after the chooser's overwrite prompt.
    if destination.symlink_metadata().is_ok() {
        return Err(Failure::new(tr(
            "A file already exists at this location. Choose a new filename.",
        )));
    }
    let file = fetch(parent)?;
    #[cfg(unix)]
    if asset.format == Format::AppImage {
        use std::os::unix::fs::PermissionsExt;
        file.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o700))?;
    }
    file.as_file().sync_all()?;
    check_cancel(cancel)?;
    // persist_noclobber is atomic with respect to other files appearing here.
    file.persist_noclobber(destination)
        .map_err(|error| Failure::from(error.error))?;
    Ok(destination.to_owned())
}

/// Copies the package into a temporary file in `folder`, which is removed again
/// unless its size and digest are the signed ones.
pub(super) fn verify(
    mut reader: impl Read,
    asset: &Asset,
    folder: &Path,
    cancel: &CancelToken,
    mut progress: impl FnMut(u64),
) -> Result<NamedTempFile> {
    check_cancel(cancel)?;
    if asset.size == 0 || asset.size > MAX_DOWNLOAD {
        return Err(Failure::new(tr("The update size is invalid.")));
    }
    let expected = hex::<32>(&asset.sha256)?;
    let mut file = tempfile::Builder::new()
        .prefix(".commander-download-")
        .tempfile_in(folder)?;
    let mut digest = Sha256::new();
    let mut received = 0;
    let mut buffer = [0; 64 * 1024];
    loop {
        check_cancel(cancel)?;
        let count = reader.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        check_cancel(cancel)?;
        received += count as u64;
        if received > asset.size {
            return Err(Failure::new(tr(
                "The download is larger than the signed package size.",
            )));
        }
        digest.update(&buffer[..count]);
        file.write_all(&buffer[..count])?;
        progress(received);
    }
    check_cancel(cancel)?;
    if received != asset.size || digest.finalize().as_slice() != expected {
        return Err(Failure::new(tr(
            "Download verification failed. The incomplete or changed file was removed.",
        )));
    }
    Ok(file)
}
