//! Pure-Rust AWS S3 / S3-compatible object storage client (AWS SigV4 over `ureq`).
//!
//! Works with AWS S3 as well as MinIO, Cloudflare R2, Backblaze B2, Wasabi, and
//! other S3-compatible endpoints without external tools or extra crates.

use dualpane_core::tr;
use std::collections::HashSet;
use std::fs;
use std::io::{self, Read, Seek};
use std::path::{Path, PathBuf};

use dualpane_core::{CancelToken, VPath};
use sha2::{Digest, Sha256};

/// Listing stops after this many items: enough for a folder to look through,
/// few enough for memory and the list widget.
const MAX_LISTED: usize = 10_000;

/// Connection parameters for an S3 bucket.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct S3Config {
    /// Custom endpoint URL (e.g. `https://s3.eu-central-1.amazonaws.com` or `http://127.0.0.1:9000`).
    /// When empty, defaults to `https://s3.<region>.amazonaws.com`.
    pub endpoint: String,
    pub region: String,
    pub bucket: String,
    pub access_key: String,
    pub secret_key: String,
    pub session_token: Option<String>,
}

impl S3Config {
    /// Reads default AWS credentials from environment variables or `~/.aws/credentials`.
    pub fn from_defaults() -> Self {
        let mut cfg = Self {
            endpoint: std::env::var("AWS_ENDPOINT_URL").unwrap_or_default(),
            region: std::env::var("AWS_REGION")
                .or_else(|_| std::env::var("AWS_DEFAULT_REGION"))
                .unwrap_or_else(|_| "us-east-1".to_owned()),
            bucket: String::new(),
            access_key: std::env::var("AWS_ACCESS_KEY_ID").unwrap_or_default(),
            secret_key: std::env::var("AWS_SECRET_ACCESS_KEY").unwrap_or_default(),
            session_token: std::env::var("AWS_SESSION_TOKEN")
                .ok()
                .filter(|v| !v.is_empty()),
        };
        if cfg.access_key.is_empty()
            && let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty())
        {
            let creds = PathBuf::from(home).join(".aws/credentials");
            if let Ok(content) = fs::read_to_string(creds)
                && let Some((ak, sk, tok)) = parse_aws_credentials_ini(&content, "default")
            {
                cfg.access_key = ak;
                cfg.secret_key = sk;
                if cfg.session_token.is_none() {
                    cfg.session_token = tok;
                }
            }
        }
        cfg
    }

    fn resolved_endpoint(&self) -> String {
        let trimmed = self.endpoint.trim().trim_end_matches('/');
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
        let region = if self.region.trim().is_empty() {
            "us-east-1"
        } else {
            self.region.trim()
        };
        format!("https://s3.{region}.amazonaws.com")
    }

    fn host_header(&self) -> Result<String, String> {
        let endpoint = self.resolved_endpoint();
        let after_scheme = endpoint
            .strip_prefix("https://")
            .or_else(|| endpoint.strip_prefix("http://"))
            .ok_or_else(|| tr("Endpoint URL must start with https:// or http://").to_owned())?;
        let host = after_scheme.split('/').next().unwrap_or("");
        if host.is_empty() {
            return Err(tr("Endpoint URL has an empty host").to_owned());
        }
        Ok(host.to_owned())
    }

    /// The path in front of the bucket, which some providers have
    /// (`https://<project>.example/storage/v1/s3`).
    fn endpoint_path(&self) -> String {
        let endpoint = self.resolved_endpoint();
        endpoint
            .split_once("://")
            .and_then(|(_, rest)| rest.find('/').map(|start| rest[start..].to_owned()))
            .unwrap_or_default()
    }

    fn region_or_default(&self) -> &str {
        let r = self.region.trim();
        if r.is_empty() { "us-east-1" } else { r }
    }
}

/// One folder (common prefix) or object returned by `ListObjectsV2`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct S3Entry {
    pub key: String,
    pub name: String,
    pub is_folder: bool,
    pub size: u64,
    pub last_modified: String,
}

/// What `ListObjectsV2` found under a prefix.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct S3Listing {
    pub entries: Vec<S3Entry>,
    /// The folder holds more than was read.
    pub truncated: bool,
}

/// What to do with names that are already taken at the destination.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OnExisting {
    Replace,
    KeepBoth,
}

/// Pure-Rust HMAC-SHA256 (RFC 2104).
pub fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    const BLOCK_SIZE: usize = 64;
    let mut normalized = [0_u8; BLOCK_SIZE];
    if key.len() > BLOCK_SIZE {
        let hashed = Sha256::digest(key);
        normalized[..32].copy_from_slice(&hashed);
    } else {
        normalized[..key.len()].copy_from_slice(key);
    }
    let mut o_key_pad = [0x5c_u8; BLOCK_SIZE];
    let mut i_key_pad = [0x36_u8; BLOCK_SIZE];
    for i in 0..BLOCK_SIZE {
        o_key_pad[i] ^= normalized[i];
        i_key_pad[i] ^= normalized[i];
    }
    let mut inner = Sha256::new();
    inner.update(i_key_pad);
    inner.update(data);
    let inner_digest = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(o_key_pad);
    outer.update(inner_digest);
    let result = outer.finalize();
    let mut out = [0_u8; 32];
    out.copy_from_slice(&result);
    out
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex_lower(&Sha256::digest(bytes))
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// URI-encodes a string per AWS SigV4 rules (leaving unreserved chars untouched).
pub fn uri_encode(input: &str, encode_slash: bool) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        let keep = byte.is_ascii_alphanumeric()
            || matches!(byte, b'-' | b'_' | b'.' | b'~')
            || (!encode_slash && byte == b'/');
        if keep {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Builds the AWS SigV4 `Authorization` header. `canonical_uri` is the path
/// below the endpoint.
pub fn sign_request(
    config: &S3Config,
    method: &str,
    canonical_uri: &str,
    canonical_query: &str,
    payload_hash: &str,
    amz_date: &str,
) -> Result<String, String> {
    if amz_date.len() < 8 {
        return Err(tr("Invalid timestamp for SigV4 signing").to_owned());
    }
    let date_stamp = &amz_date[..8];
    let host = config.host_header()?;
    let region = config.region_or_default();

    let (canonical_headers, signed_headers) = if let Some(token) = &config.session_token {
        (
            format!(
                "host:{host}\nx-amz-content-sha256:{payload_hash}\nx-amz-date:{amz_date}\nx-amz-security-token:{token}\n"
            ),
            "host;x-amz-content-sha256;x-amz-date;x-amz-security-token",
        )
    } else {
        (
            format!("host:{host}\nx-amz-content-sha256:{payload_hash}\nx-amz-date:{amz_date}\n"),
            "host;x-amz-content-sha256;x-amz-date",
        )
    };

    let endpoint_path = config.endpoint_path();
    let canonical_request = format!(
        "{method}\n{endpoint_path}{canonical_uri}\n{canonical_query}\n{canonical_headers}\n{signed_headers}\n{payload_hash}"
    );
    let credential_scope = format!("{date_stamp}/{region}/s3/aws4_request");
    let string_to_sign = format!(
        "AWS4-HMAC-SHA256\n{amz_date}\n{credential_scope}\n{}",
        sha256_hex(canonical_request.as_bytes())
    );

    let k_date = hmac_sha256(
        format!("AWS4{}", config.secret_key).as_bytes(),
        date_stamp.as_bytes(),
    );
    let k_region = hmac_sha256(&k_date, region.as_bytes());
    let k_service = hmac_sha256(&k_region, b"s3");
    let k_signing = hmac_sha256(&k_service, b"aws4_request");
    let signature = hex_lower(&hmac_sha256(&k_signing, string_to_sign.as_bytes()));

    Ok(format!(
        "AWS4-HMAC-SHA256 Credential={}/{credential_scope}, SignedHeaders={signed_headers}, Signature={signature}",
        config.access_key
    ))
}

fn current_amz_date() -> Result<String, String> {
    let now = relm4::gtk::glib::DateTime::now_utc()
        .map_err(|error| tr!("Could not read UTC clock: {error}", error))?;
    now.format("%Y%m%dT%H%M%SZ")
        .map(|s| s.to_string())
        .map_err(|error| tr!("Could not format UTC clock: {error}", error))
}

fn canonical_bucket_uri(bucket: &str, key: &str) -> String {
    let bucket_enc = uri_encode(bucket.trim_matches('/'), true);
    if key.is_empty() {
        format!("/{bucket_enc}")
    } else {
        let key_enc = uri_encode(key.trim_start_matches('/'), false);
        format!("/{bucket_enc}/{key_enc}")
    }
}

/// Lists folders (`CommonPrefixes`) and objects (`Contents`) under `prefix`.
pub fn list_objects(
    config: &S3Config,
    prefix: &str,
    cancel: &CancelToken,
) -> Result<S3Listing, String> {
    let mut listing = S3Listing::default();
    let mut token = None;
    loop {
        let xml = list_page(config, prefix, token.as_deref(), cancel)?;
        listing.entries.extend(parse_list_objects_xml(&xml, prefix));
        if xml_tag_text(&xml, "IsTruncated").is_none_or(|value| value.trim() != "true") {
            break;
        }
        let next = xml_tag_text(&xml, "NextContinuationToken").map(xml_unescape);
        // A server that repeats its token would send the same page forever.
        if listing.entries.len() >= MAX_LISTED || next.is_none() || next == token {
            listing.truncated = true;
            break;
        }
        token = next;
    }
    sort_entries(&mut listing.entries);
    Ok(listing)
}

/// Reads one page, up to 1,000 keys, of a listing.
fn list_page(
    config: &S3Config,
    prefix: &str,
    token: Option<&str>,
    cancel: &CancelToken,
) -> Result<String, String> {
    cancel.check().map_err(|_| "Cancelled".to_owned())?;
    if config.bucket.trim().is_empty() {
        return Err(tr("Enter an S3 bucket name").to_owned());
    }
    let amz_date = current_amz_date()?;
    let payload_hash = sha256_hex(&[]);
    let canonical_uri = canonical_bucket_uri(&config.bucket, "");
    let mut query_parts = vec![("delimiter", "/"), ("list-type", "2")];
    if !prefix.is_empty() {
        query_parts.push(("prefix", prefix));
    }
    if let Some(token) = token {
        query_parts.push(("continuation-token", token));
    }
    query_parts.sort_by_key(|(k, _)| *k);
    let canonical_query = query_parts
        .iter()
        .map(|(k, v)| format!("{}={}", uri_encode(k, true), uri_encode(v, true)))
        .collect::<Vec<_>>()
        .join("&");

    let auth = sign_request(
        config,
        "GET",
        &canonical_uri,
        &canonical_query,
        &payload_hash,
        &amz_date,
    )?;
    let url = format!(
        "{}{canonical_uri}?{canonical_query}",
        config.resolved_endpoint()
    );
    let mut request = ureq::get(&url)
        .header("x-amz-date", &amz_date)
        .header("x-amz-content-sha256", &payload_hash)
        .header("Authorization", &auth);
    if let Some(token) = &config.session_token {
        request = request.header("x-amz-security-token", token);
    }
    let mut response = request
        .call()
        .map_err(|error| tr!("S3 list failed: {error}", error))?;
    response
        .body_mut()
        .read_to_string()
        .map_err(|error| tr!("Could not read S3 response: {error}", error))
}

/// Whether the bucket holds an object at `key`. Needs only the right to list,
/// which browsing has already used.
fn object_exists(config: &S3Config, key: &str, cancel: &CancelToken) -> Result<bool, String> {
    // Keys come in order, so the key itself is the first one that starts with it.
    let xml = list_page(config, key, None, cancel)?;
    Ok(xml_blocks(&xml, "Contents")
        .into_iter()
        .filter_map(|block| xml_tag_text(block, "Key"))
        .any(|found| xml_unescape(found) == key))
}

/// Downloads an object to `destination`. If something is there already, `ask`
/// decides; without an answer nothing changes and `None` comes back.
/// Otherwise returns where the file went, and its size.
pub fn download_file(
    config: &S3Config,
    key: &str,
    destination: &VPath,
    cancel: &CancelToken,
    ask: impl FnOnce(&[String]) -> Option<OnExisting>,
) -> Result<Option<(VPath, u64)>, String> {
    let mut on_existing = OnExisting::KeepBoth;
    if destination.as_path().symlink_metadata().is_ok() {
        let name = destination
            .file_name()
            .map(|name| name.to_string_lossy().into_owned());
        match ask(&Vec::from_iter(name)) {
            Some(answer) => on_existing = answer,
            None => return Ok(None),
        }
    }
    download_object(config, key, destination, on_existing, cancel).map(Some)
}

/// Downloads an S3 object to a local file atomically (via a sibling temp file).
fn download_object(
    config: &S3Config,
    key: &str,
    destination: &VPath,
    on_existing: OnExisting,
    cancel: &CancelToken,
) -> Result<(VPath, u64), String> {
    cancel.check().map_err(|_| "Cancelled".to_owned())?;
    let amz_date = current_amz_date()?;
    let payload_hash = sha256_hex(&[]);
    let canonical_uri = canonical_bucket_uri(&config.bucket, key);
    let auth = sign_request(config, "GET", &canonical_uri, "", &payload_hash, &amz_date)?;
    let url = format!("{}{canonical_uri}", config.resolved_endpoint());
    let mut request = ureq::get(&url)
        .header("x-amz-date", &amz_date)
        .header("x-amz-content-sha256", &payload_hash)
        .header("Authorization", &auth);
    if let Some(token) = &config.session_token {
        request = request.header("x-amz-security-token", token);
    }
    let mut response = request
        .call()
        .map_err(|error| tr!("S3 download failed: {error}", error))?;
    let mut reader = response.body_mut().as_reader();
    let parent = destination
        .parent()
        .ok_or_else(|| tr("Destination has no parent directory").to_owned())?;
    fs::create_dir_all(parent.as_path()).map_err(|error| error.to_string())?;
    let mut builder = tempfile::Builder::new();
    builder.prefix(".commander-s3-").suffix(".tmp");
    #[cfg(unix)]
    {
        // The usual rights of a new file, instead of a private one.
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o666));
    }
    // Removes itself unless it is published below.
    let mut file = builder
        .tempfile_in(parent.as_path())
        .map_err(|error| error.to_string())?;
    let mut total = 0_u64;
    let mut buf = [0_u8; 64 * 1_024];
    loop {
        if cancel.is_cancelled() {
            return Err(tr("Cancelled").to_owned());
        }
        let n = reader.read(&mut buf).map_err(|error| error.to_string())?;
        if n == 0 {
            break;
        }
        io::Write::write_all(&mut file, &buf[..n]).map_err(|error| error.to_string())?;
        total += n as u64;
    }
    file.as_file()
        .sync_all()
        .map_err(|error| error.to_string())?;
    if on_existing == OnExisting::Replace {
        file.persist(destination.as_path())
            .map_err(|error| error.error.to_string())?;
        return Ok((destination.clone(), total));
    }
    // Something may also have appeared here during the download.
    let mut target = destination.clone();
    loop {
        match file.persist_noclobber(target.as_path()) {
            Ok(_) => return Ok((target, total)),
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
                file = error.file;
                target = dualpane_engine::unique_renamed_path(destination, |candidate| {
                    candidate.as_path().symlink_metadata().is_ok()
                });
            }
            Err(error) => return Err(error.error.to_string()),
        }
    }
}

/// Uploads files into the folder `prefix`. If names are taken there, `ask`
/// decides about them once; without an answer nothing changes and `None` comes
/// back. Otherwise returns how many files were uploaded.
pub fn upload_files(
    config: &S3Config,
    files: &[VPath],
    prefix: &str,
    cancel: &CancelToken,
    ask: impl FnOnce(&[String]) -> Option<OnExisting>,
) -> Result<Option<usize>, String> {
    let names: Vec<String> = files
        .iter()
        .map(|file| {
            file.file_name().map_or_else(
                || "file".to_owned(),
                |name| name.to_string_lossy().into_owned(),
            )
        })
        .collect();
    let mut existing: Vec<String> = Vec::new();
    for name in &names {
        if !existing.contains(name) && object_exists(config, &format!("{prefix}{name}"), cancel)? {
            existing.push(name.clone());
        }
    }
    let on_existing = if existing.is_empty() {
        OnExisting::KeepBoth
    } else {
        match ask(&existing) {
            Some(answer) => answer,
            None => return Ok(None),
        }
    };
    // Files from different folders can share a name. That never replaces one.
    let mut uploaded: HashSet<String> = HashSet::new();
    for (file, name) in files.iter().zip(&names) {
        let result = (|| {
            let mut name = name.clone();
            let replace = on_existing == OnExisting::Replace && existing.contains(&name);
            // A long upload leaves time for a name to be taken after the question.
            if uploaded.contains(&name)
                || (!replace && object_exists(config, &format!("{prefix}{name}"), cancel)?)
            {
                name = free_name(config, prefix, &name, &uploaded, cancel)?;
            }
            upload_object(config, file.as_path(), &format!("{prefix}{name}"), cancel)?;
            Ok(name)
        })();
        match result {
            Ok(name) => {
                uploaded.insert(name);
            }
            Err(error) if files.len() == 1 => return Err(error),
            Err(error) => {
                let error: String = error;
                return Err(tr!(
                    "Uploaded {done} of {total} files, then “{name}” failed. {error}",
                    done = uploaded.len(),
                    total = files.len(),
                    name,
                    error
                ));
            }
        }
    }
    Ok(Some(uploaded.len()))
}

/// `name (2).ext` or the next one that is free in the folder `prefix`.
fn free_name(
    config: &S3Config,
    prefix: &str,
    name: &str,
    uploaded: &HashSet<String>,
    cancel: &CancelToken,
) -> Result<String, String> {
    let text = |path: &VPath| path.as_path().to_string_lossy().into_owned();
    let mut failed = None;
    let free = dualpane_engine::unique_renamed_path(&VPath::from(name), |candidate| {
        let candidate = text(candidate);
        uploaded.contains(&candidate)
            || object_exists(config, &format!("{prefix}{candidate}"), cancel).unwrap_or_else(
                |error| {
                    failed = Some(error);
                    false
                },
            )
    });
    match failed {
        Some(error) => Err(error),
        None => Ok(text(&free)),
    }
}

/// Uploads a local file to S3 at `key`, replacing what is there.
fn upload_object(
    config: &S3Config,
    source: &Path,
    key: &str,
    cancel: &CancelToken,
) -> Result<u64, String> {
    cancel.check().map_err(|_| "Cancelled".to_owned())?;
    let unreadable = |error: io::Error| tr!("Could not read upload source: {error}", error);
    // The signature covers the contents, so the file is read twice instead of
    // being kept in memory. The server refuses it if it changes in between.
    let mut file = fs::File::open(source).map_err(unreadable)?;
    let mut hash = Sha256::new();
    let mut size = 0_u64;
    let mut buf = vec![0_u8; 256 * 1_024];
    loop {
        cancel.check().map_err(|_| "Cancelled".to_owned())?;
        let n = file.read(&mut buf).map_err(unreadable)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
        size += n as u64;
    }
    file.rewind().map_err(unreadable)?;
    let mut body = UploadBody {
        file,
        left: size,
        cancel,
    };
    let amz_date = current_amz_date()?;
    let payload_hash = hex_lower(&hash.finalize());
    let canonical_uri = canonical_bucket_uri(&config.bucket, key);
    let auth = sign_request(config, "PUT", &canonical_uri, "", &payload_hash, &amz_date)?;
    let url = format!("{}{canonical_uri}", config.resolved_endpoint());
    let mut request = ureq::put(&url)
        .header("x-amz-date", &amz_date)
        .header("x-amz-content-sha256", &payload_hash)
        .header("Content-Length", size.to_string())
        .header("Authorization", &auth);
    if let Some(token) = &config.session_token {
        request = request.header("x-amz-security-token", token);
    }
    request
        .send(ureq::SendBody::from_reader(&mut body))
        .map_err(|error| tr!("S3 upload failed: {error}", error))?;
    Ok(size)
}

/// Sends exactly the announced number of bytes, or fails, so that the server
/// drops an upload that was cancelled or whose file became shorter.
struct UploadBody<'a> {
    file: fs::File,
    left: u64,
    cancel: &'a CancelToken,
}

impl Read for UploadBody<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.cancel.is_cancelled() {
            return Err(io::Error::other(tr("Cancelled")));
        }
        let n = (&mut self.file).take(self.left).read(buf)?;
        if n == 0 && self.left > 0 && !buf.is_empty() {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        self.left -= n as u64;
        Ok(n)
    }
}

/// Deletes an S3 object by key.
pub fn delete_object(config: &S3Config, key: &str, cancel: &CancelToken) -> Result<(), String> {
    cancel.check().map_err(|_| "Cancelled".to_owned())?;
    let amz_date = current_amz_date()?;
    let payload_hash = sha256_hex(&[]);
    let canonical_uri = canonical_bucket_uri(&config.bucket, key);
    let auth = sign_request(
        config,
        "DELETE",
        &canonical_uri,
        "",
        &payload_hash,
        &amz_date,
    )?;
    let url = format!("{}{canonical_uri}", config.resolved_endpoint());
    let mut request = ureq::delete(&url)
        .header("x-amz-date", &amz_date)
        .header("x-amz-content-sha256", &payload_hash)
        .header("Authorization", &auth);
    if let Some(token) = &config.session_token {
        request = request.header("x-amz-security-token", token);
    }
    request
        .call()
        .map_err(|error| tr!("S3 delete failed: {error}", error))?;
    Ok(())
}

/// Parses an S3 `ListObjectsV2` XML response into folders and objects.
pub fn parse_list_objects_xml(xml: &str, prefix: &str) -> Vec<S3Entry> {
    let mut entries = Vec::new();
    for block in xml_blocks(xml, "CommonPrefixes") {
        if let Some(raw_prefix) = xml_tag_text(block, "Prefix") {
            let full = xml_unescape(raw_prefix);
            let name = full
                .strip_prefix(prefix)
                .unwrap_or(&full)
                .trim_end_matches('/')
                .to_owned();
            if !name.is_empty() {
                entries.push(S3Entry {
                    key: full,
                    name,
                    is_folder: true,
                    size: 0,
                    last_modified: String::new(),
                });
            }
        }
    }
    for block in xml_blocks(xml, "Contents") {
        if let Some(raw_key) = xml_tag_text(block, "Key") {
            let full = xml_unescape(raw_key);
            if full == prefix || full.ends_with('/') {
                continue;
            }
            let name = full.strip_prefix(prefix).unwrap_or(&full).to_owned();
            if name.is_empty() {
                continue;
            }
            let size = xml_tag_text(block, "Size")
                .and_then(|s| s.trim().parse::<u64>().ok())
                .unwrap_or(0);
            let last_modified = xml_tag_text(block, "LastModified")
                .map(|s| s.trim().to_owned())
                .unwrap_or_default();
            entries.push(S3Entry {
                key: full,
                name,
                is_folder: false,
                size,
                last_modified,
            });
        }
    }
    sort_entries(&mut entries);
    entries
}

fn sort_entries(entries: &mut [S3Entry]) {
    entries.sort_by(|a, b| {
        b.is_folder
            .cmp(&a.is_folder)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
}

fn xml_blocks<'a>(xml: &'a str, tag: &str) -> Vec<&'a str> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find(&open) {
        let after_open = &rest[start + open.len()..];
        let Some(end) = after_open.find(&close) else {
            break;
        };
        out.push(&after_open[..end]);
        rest = &after_open[end + close.len()..];
    }
    out
}

fn xml_tag_text<'a>(block: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = block.find(&open)? + open.len();
    let end = block[start..].find(&close)?;
    Some(&block[start..start + end])
}

/// Decodes each XML entity once, so that a name with `&lt;` in it stays intact.
fn xml_unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let entity = rest
            .find(';')
            .and_then(|end| Some((xml_entity(&rest[1..end])?, end + 1)));
        let (character, length) = entity.unwrap_or(('&', 1));
        out.push(character);
        rest = &rest[length..];
    }
    out.push_str(rest);
    out
}

fn xml_entity(name: &str) -> Option<char> {
    match name {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        _ => {
            let number = name.strip_prefix('#')?;
            let code = match number.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16),
                None => number.parse(),
            };
            char::from_u32(code.ok()?)
        }
    }
}

/// Parses `[profile]` credentials from an `~/.aws/credentials` INI file.
pub fn parse_aws_credentials_ini(
    content: &str,
    profile: &str,
) -> Option<(String, String, Option<String>)> {
    let mut active = false;
    let mut access_key = None;
    let mut secret_key = None;
    let mut token = None;
    for raw in content.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(section) = line.strip_prefix('[').and_then(|v| v.strip_suffix(']')) {
            active = section.trim() == profile;
            continue;
        }
        if !active {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            match k.trim() {
                "aws_access_key_id" => access_key = Some(v.trim().to_owned()),
                "aws_secret_access_key" => secret_key = Some(v.trim().to_owned()),
                "aws_session_token" => token = Some(v.trim().to_owned()),
                _ => {}
            }
        }
    }
    Some((access_key?, secret_key?, token))
}

#[cfg(test)]
pub(crate) mod test_server;

#[cfg(test)]
mod tests {
    use super::test_server::Server;
    use super::*;

    fn names(listing: &S3Listing) -> Vec<&str> {
        let entries = listing.entries.iter();
        entries.map(|entry| entry.name.as_str()).collect()
    }

    fn folder_names(folder: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn listings_read_every_page_and_exact_names() {
        let server = Server::start("", 2);
        let expected = [
            "sub",
            "&lt;tag&gt;.txt",
            "a+b c%20d.txt",
            "it's \"quoted\" & more.txt",
            "line\rbreak.txt",
            "ümlaut.txt",
        ];
        for name in &expected[1..] {
            server.put(&format!("docs/{name}"), "x");
        }
        server.put("docs/sub/deep.txt", "x");
        server.put("docs/sub/other.txt", "x");
        server.put("elsewhere.txt", "x");
        let cancel = CancelToken::new();
        let listing = list_objects(&server.config, "docs/", &cancel).unwrap();
        assert_eq!(names(&listing), expected);
        assert!(!listing.truncated);
        assert_eq!(server.state.lock().unwrap().requests.len(), 3);

        // What is listed can also be fetched under its name.
        let folder = tempfile::tempdir().unwrap();
        for entry in &listing.entries[1..] {
            let target = VPath::from(folder.path().join("copy"));
            download_file(&server.config, &entry.key, &target, &cancel, |_| {
                Some(OnExisting::Replace)
            })
            .unwrap();
        }

        // A server without working tokens must not be asked forever.
        server.state.lock().unwrap().ignore_token = true;
        let listing = list_objects(&server.config, "docs/", &cancel).unwrap();
        assert!(listing.truncated);
        assert_eq!(listing.entries.len(), 4);
    }

    #[test]
    fn very_long_listings_stop_and_say_so() {
        let server = Server::start("", 1_000);
        {
            let mut state = server.state.lock().unwrap();
            for index in 0..MAX_LISTED + 1 {
                state.objects.insert(format!("{index:06}"), Vec::new());
            }
        }
        let listing = list_objects(&server.config, "", &CancelToken::new()).unwrap();
        assert_eq!(listing.entries.len(), MAX_LISTED);
        assert!(listing.truncated);
    }

    #[test]
    fn entities_are_decoded_once() {
        for (xml, text) in [
            ("a &amp;lt; b", "a &lt; b"),
            ("&#39;&#x27;&#X27;&apos;", "''''"),
            ("&quot;&lt;&gt;&amp;", "\"<>&"),
            ("R&D; &unknown; &#xZZ; & &", "R&D; &unknown; &#xZZ; & &"),
            ("&#8364;&#x1F600;", "€😀"),
        ] {
            assert_eq!(xml_unescape(xml), text);
        }
    }

    #[test]
    fn endpoints_with_a_path_are_signed_with_it() {
        let server = Server::start("/storage/v1/s3", 1_000);
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("a b.txt");
        fs::write(&file, "contents").unwrap();
        let cancel = CancelToken::new();
        let files = [VPath::from(file.as_path())];
        let never = |_: &[String]| panic!("nothing is in the way");
        assert_eq!(
            upload_files(&server.config, &files, "in/", &cancel, never),
            Ok(Some(1))
        );
        assert_eq!(server.get("in/a b.txt").unwrap(), b"contents");
        let listing = list_objects(&server.config, "in/", &cancel).unwrap();
        assert_eq!(names(&listing), ["a b.txt"]);
        let copy = VPath::from(folder.path().join("copy.txt"));
        let copied = download_file(&server.config, "in/a b.txt", &copy, &cancel, never);
        assert_eq!(copied, Ok(Some((copy.clone(), 8))));
        assert_eq!(fs::read(copy.as_path()).unwrap(), b"contents");
        delete_object(&server.config, "in/a b.txt", &cancel).unwrap();
        assert!(server.keys().is_empty());
    }

    #[test]
    fn downloads_ask_before_replacing_and_leave_no_partial_files() {
        let server = Server::start("", 1_000);
        server.put("report.pdf", "from the bucket");
        let folder = tempfile::tempdir().unwrap();
        let mine = folder.path().join("report.pdf");
        let target = VPath::from(mine.as_path());
        let cancel = CancelToken::new();
        let download = |answer: Option<OnExisting>| {
            fs::write(&mine, "my own work").unwrap();
            download_file(&server.config, "report.pdf", &target, &cancel, |names| {
                assert_eq!(names, ["report.pdf"]);
                answer
            })
        };
        assert_eq!(download(None), Ok(None));
        assert_eq!(fs::read(&mine).unwrap(), b"my own work");
        assert_eq!(folder_names(folder.path()), ["report.pdf"]);

        for number in 2..4 {
            let copy = folder.path().join(format!("report ({number}).pdf"));
            assert_eq!(
                download(Some(OnExisting::KeepBoth)),
                Ok(Some((VPath::from(copy.as_path()), 15)))
            );
            assert_eq!(fs::read(&mine).unwrap(), b"my own work");
            assert_eq!(fs::read(&copy).unwrap(), b"from the bucket");
        }

        assert_eq!(
            download(Some(OnExisting::Replace)),
            Ok(Some((target.clone(), 15)))
        );
        assert_eq!(fs::read(&mine).unwrap(), b"from the bucket");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let plain = folder.path().join("plain");
            fs::write(&plain, "").unwrap();
            let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode();
            assert_eq!(mode(&mine), mode(&plain));
            fs::remove_file(plain).unwrap();
        }

        // A connection that breaks in the middle changes nothing.
        server.state.lock().unwrap().cut_objects = true;
        download(Some(OnExisting::Replace)).unwrap_err();
        assert_eq!(fs::read(&mine).unwrap(), b"my own work");
        assert_eq!(
            folder_names(folder.path()),
            ["report (2).pdf", "report (3).pdf", "report.pdf"]
        );
    }

    #[test]
    fn uploads_ask_before_replacing_and_never_replace_each_other() {
        let server = Server::start("", 1_000);
        let folder = tempfile::tempdir().unwrap();
        let mut files = Vec::new();
        for (path, contents) in [("a.txt", "one"), ("more/a.txt", "two"), ("b.txt", "b")] {
            let path = folder.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, contents).unwrap();
            files.push(VPath::from(path.as_path()));
        }
        let cancel = CancelToken::new();
        let upload = |answer: Option<OnExisting>| {
            server.state.lock().unwrap().objects.clear();
            server.put("in/a.txt", "remote");
            server.put("in/b.txt.bak", "remote");
            upload_files(&server.config, &files, "in/", &cancel, |names| {
                assert_eq!(names, ["a.txt"]);
                answer
            })
        };
        assert_eq!(upload(None), Ok(None));
        assert_eq!(server.keys(), ["in/a.txt", "in/b.txt.bak"]);

        assert_eq!(upload(Some(OnExisting::KeepBoth)), Ok(Some(3)));
        for (key, contents) in [
            ("in/a.txt", "remote"),
            ("in/a (2).txt", "one"),
            ("in/a (3).txt", "two"),
            ("in/b.txt", "b"),
        ] {
            assert_eq!(server.get(key).unwrap(), contents.as_bytes(), "{key}");
        }

        assert_eq!(upload(Some(OnExisting::Replace)), Ok(Some(3)));
        assert_eq!(server.get("in/a.txt").unwrap(), b"one");
        assert_eq!(server.get("in/a (2).txt").unwrap(), b"two");
        assert_eq!(server.keys().len(), 4);

        // The message tells how far a failed upload came.
        server.state.lock().unwrap().refuse = vec!["PUT in/b.txt".to_owned()];
        let error = upload(Some(OnExisting::Replace)).unwrap_err();
        assert!(
            error.starts_with("Uploaded 2 of 3 files, then “b.txt” failed."),
            "{error}"
        );
    }

    #[test]
    fn uploads_send_files_in_parts_and_only_whole() {
        let server = Server::start("", 1_000);
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("big.bin");
        let big: Vec<u8> = (0..3 * 1024 * 1024 + 7).map(|i| (i % 251) as u8).collect();
        fs::write(&path, &big).unwrap();
        let cancel = CancelToken::new();
        upload_object(&server.config, &path, "big.bin", &cancel).unwrap();
        assert!(server.get("big.bin").unwrap() == big);
        fs::write(&path, "").unwrap();
        upload_object(&server.config, &path, "empty", &cancel).unwrap();
        assert_eq!(server.get("empty").unwrap(), b"");

        let body = |left, cancel| UploadBody {
            file: fs::File::open(folder.path().join("part")).unwrap(),
            left,
            cancel,
        };
        fs::write(folder.path().join("part"), "12345").unwrap();
        let mut sent = Vec::new();
        body(3, &cancel).read_to_end(&mut sent).unwrap();
        assert_eq!(sent, b"123", "a file that grew is cut to its signed size");
        let error = body(9, &cancel).read_to_end(&mut sent).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
        cancel.cancel();
        body(5, &cancel).read_to_end(&mut sent).unwrap_err();
    }

    #[test]
    fn hmac_sha256_matches_rfc_test_vector() {
        // RFC 4231 Test Case 2: key = "Jefe", data = "what do ya want for nothing?"
        let mac = hmac_sha256(b"Jefe", b"what do ya want for nothing?");
        assert_eq!(
            hex_lower(&mac),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn signs_sigv4_and_parses_list_objects_xml() {
        let cfg = S3Config {
            endpoint: "https://s3.us-east-1.amazonaws.com".to_owned(),
            region: "us-east-1".to_owned(),
            bucket: "my-bucket".to_owned(),
            access_key: "AKIAEXAMPLE".to_owned(),
            secret_key: "SECRETEXAMPLE".to_owned(),
            session_token: None,
        };
        let auth = sign_request(
            &cfg,
            "GET",
            "/my-bucket",
            "delimiter=%2F&list-type=2",
            &sha256_hex(&[]),
            "20261203T010000Z",
        )
        .unwrap();
        assert!(auth.starts_with(
            "AWS4-HMAC-SHA256 Credential=AKIAEXAMPLE/20261203/us-east-1/s3/aws4_request"
        ));

        let xml = r#"
        <ListBucketResult>
          <CommonPrefixes><Prefix>docs/sub/</Prefix></CommonPrefixes>
          <Contents>
            <Key>docs/readme &amp; notes.md</Key>
            <Size>42</Size>
            <LastModified>2026-12-03T00:00:00Z</LastModified>
          </Contents>
          <Contents>
            <Key>docs/</Key>
            <Size>0</Size>
          </Contents>
        </ListBucketResult>
        "#;
        let items = parse_list_objects_xml(xml, "docs/");
        assert_eq!(items.len(), 2);
        assert!(items[0].is_folder);
        assert_eq!(items[0].name, "sub");
        assert!(!items[1].is_folder);
        assert_eq!(items[1].name, "readme & notes.md");
        assert_eq!(items[1].size, 42);
    }

    #[test]
    fn parses_aws_credentials_ini() {
        let ini = "[default]\naws_access_key_id = AKIA123\naws_secret_access_key = SEC456\n";
        let (ak, sk, tok) = parse_aws_credentials_ini(ini, "default").unwrap();
        assert_eq!(ak, "AKIA123");
        assert_eq!(sk, "SEC456");
        assert!(tok.is_none());
    }
}
