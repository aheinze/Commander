//! Pure-Rust AWS S3 / S3-compatible object storage client (AWS SigV4 over `ureq`).
//!
//! Works with AWS S3 as well as MinIO, Cloudflare R2, Backblaze B2, Wasabi, and
//! other S3-compatible endpoints without external tools or extra crates.

use dualpane_core::tr;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use dualpane_core::{CancelToken, VPath};
use sha2::{Digest, Sha256};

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

/// Builds AWS SigV4 signing headers `(amz_date, payload_hash, authorization)`.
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

    let canonical_request = format!(
        "{method}\n{canonical_uri}\n{canonical_query}\n{canonical_headers}\n{signed_headers}\n{payload_hash}"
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
) -> Result<Vec<S3Entry>, String> {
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
    let xml = response
        .body_mut()
        .read_to_string()
        .map_err(|error| tr!("Could not read S3 response: {error}", error))?;
    Ok(parse_list_objects_xml(&xml, prefix))
}

/// Downloads an S3 object to a local file atomically (via a sibling temp file).
pub fn download_object(
    config: &S3Config,
    key: &str,
    destination: &VPath,
    cancel: &CancelToken,
) -> Result<u64, String> {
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
    let tmp = parent.join_name(std::ffi::OsStr::new(".commander-s3-download.tmp"));
    let mut file = fs::File::create(tmp.as_path()).map_err(|error| error.to_string())?;
    let mut total = 0_u64;
    let mut buf = [0_u8; 64 * 1_024];
    loop {
        if cancel.is_cancelled() {
            let _ = fs::remove_file(tmp.as_path());
            return Err(tr("Cancelled").to_owned());
        }
        let n = reader.read(&mut buf).map_err(|error| error.to_string())?;
        if n == 0 {
            break;
        }
        io::Write::write_all(&mut file, &buf[..n]).map_err(|error| error.to_string())?;
        total += n as u64;
    }
    file.sync_all().map_err(|error| error.to_string())?;
    fs::rename(tmp.as_path(), destination.as_path()).map_err(|error| {
        let _ = fs::remove_file(tmp.as_path());
        error.to_string()
    })?;
    Ok(total)
}

/// Uploads a local file to S3 at `key`.
pub fn upload_object(
    config: &S3Config,
    source: &Path,
    key: &str,
    cancel: &CancelToken,
) -> Result<u64, String> {
    cancel.check().map_err(|_| "Cancelled".to_owned())?;
    let data =
        fs::read(source).map_err(|error| tr!("Could not read upload source: {error}", error))?;
    let size = data.len() as u64;
    let amz_date = current_amz_date()?;
    let payload_hash = sha256_hex(&data);
    let canonical_uri = canonical_bucket_uri(&config.bucket, key);
    let auth = sign_request(config, "PUT", &canonical_uri, "", &payload_hash, &amz_date)?;
    let url = format!("{}{canonical_uri}", config.resolved_endpoint());
    let mut request = ureq::put(&url)
        .header("x-amz-date", &amz_date)
        .header("x-amz-content-sha256", &payload_hash)
        .header("Authorization", &auth);
    if let Some(token) = &config.session_token {
        request = request.header("x-amz-security-token", token);
    }
    request
        .send(&data[..])
        .map_err(|error| tr!("S3 upload failed: {error}", error))?;
    Ok(size)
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
    entries.sort_by(|a, b| {
        b.is_folder
            .cmp(&a.is_folder)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    entries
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

fn xml_unescape(value: &str) -> String {
    value
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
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
mod tests {
    use super::*;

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
