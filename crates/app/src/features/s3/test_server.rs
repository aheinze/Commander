//! A small S3 stand-in on the loopback interface.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

use super::{S3Config, sha256_hex, sign_request};

#[derive(Default)]
pub(crate) struct State {
    pub(crate) objects: BTreeMap<String, Vec<u8>>,
    /// Method and key of each request that carried a valid signature.
    pub(crate) requests: Vec<String>,
    /// Requests that are refused, as in `requests`.
    pub(crate) refuse: Vec<String>,
    /// Ends the connection halfway through objects.
    pub(crate) cut_objects: bool,
    /// Repeats the first page whatever token is sent.
    pub(crate) ignore_token: bool,
}

pub(crate) struct Server {
    pub(crate) config: S3Config,
    pub(crate) state: Arc<Mutex<State>>,
}

impl Server {
    /// Serves the bucket `b` below `path`, with `page` keys per listing page.
    pub(crate) fn start(path: &str, page: usize) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let config = S3Config {
            endpoint: format!("{origin}{path}"),
            region: "test-1".to_owned(),
            bucket: "b".to_owned(),
            access_key: "access".to_owned(),
            secret_key: "secret".to_owned(),
            session_token: None,
        };
        let state = Arc::new(Mutex::new(State::default()));
        let served = Arc::clone(&state);
        // Signatures are checked against the path that arrives, so this must
        // not know the path from the client's configuration.
        let signer = S3Config {
            endpoint: origin,
            ..config.clone()
        };
        let root = format!("{path}/b");
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let _ = serve(stream.unwrap(), &root, page, &signer, &served);
            }
        });
        Self { config, state }
    }

    pub(crate) fn put(&self, key: &str, contents: impl Into<Vec<u8>>) {
        let mut state = self.state.lock().unwrap();
        state.objects.insert(key.to_owned(), contents.into());
    }

    pub(crate) fn get(&self, key: &str) -> Option<Vec<u8>> {
        self.state.lock().unwrap().objects.get(key).cloned()
    }

    pub(crate) fn keys(&self) -> Vec<String> {
        self.state.lock().unwrap().objects.keys().cloned().collect()
    }
}

fn decode(value: &str) -> String {
    relm4::gtk::glib::Uri::unescape_string(value, None::<&str>)
        .unwrap()
        .into()
}

fn serve(
    mut stream: TcpStream,
    root: &str,
    page: usize,
    signer: &S3Config,
    state: &Mutex<State>,
) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_owned();
    let target = parts.next().unwrap_or_default().to_owned();
    let (path, query) = target.split_once('?').unwrap_or((&target, ""));
    let mut headers = BTreeMap::new();
    loop {
        let mut header = String::new();
        reader.read_line(&mut header)?;
        let Some((name, value)) = header.trim().split_once(':') else {
            break;
        };
        headers.insert(name.to_ascii_lowercase(), value.trim().to_owned());
    }
    let header = |name: &str| headers.get(name).cloned().unwrap_or_default();
    let mut body = vec![0; header("content-length").parse().unwrap_or(0)];
    // A client that gives up leaves the object as it is.
    reader.read_exact(&mut body)?;

    let signature = sign_request(
        signer,
        &method,
        path,
        query,
        &header("x-amz-content-sha256"),
        &header("x-amz-date"),
    );
    let mut state = state.lock().unwrap();
    let valid = signature == Ok(header("authorization"))
        && header("x-amz-content-sha256") == sha256_hex(&body)
        && !headers.contains_key("transfer-encoding");
    let key = path.strip_prefix(root).map(|key| {
        let key = decode(key);
        key.strip_prefix('/').unwrap_or(&key).to_owned()
    });
    let (status, reply) = match key {
        Some(key) if valid => {
            let request = format!("{method} {key}");
            state.requests.push(request.clone());
            if state.refuse.contains(&request) {
                (403, Vec::new())
            } else if key.is_empty() {
                (200, list(&state, query, page).into_bytes())
            } else {
                match method.as_str() {
                    "PUT" => {
                        state.objects.insert(key, body);
                        (200, Vec::new())
                    }
                    "DELETE" => {
                        state.objects.remove(&key);
                        (204, Vec::new())
                    }
                    _ => match state.objects.get(&key) {
                        Some(object) => (200, object.clone()),
                        None => (404, Vec::new()),
                    },
                }
            }
        }
        _ => (400, Vec::new()),
    };
    write!(
        stream,
        "HTTP/1.1 {status} Reply\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        reply.len()
    )?;
    let sent = if state.cut_objects && !query.contains("list-type") {
        reply.len() / 2
    } else {
        reply.len()
    };
    stream.write_all(&reply[..sent])
}

/// `ListObjectsV2` with `/` as the delimiter, as AWS words it.
fn list(state: &State, query: &str, page: usize) -> String {
    let parameter = |name: &str| {
        query
            .split('&')
            .filter_map(|part| part.split_once('='))
            .find(|(key, _)| *key == name)
            .map(|(_, value)| decode(value))
    };
    let prefix = parameter("prefix").unwrap_or_default();
    let after = parameter("continuation-token").filter(|_| !state.ignore_token);
    let escape = |value: &str| {
        value
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('"', "&quot;")
            .replace('\'', "&#39;")
            .replace('\r', "&#xD;")
    };
    let mut items: Vec<(String, String)> = Vec::new();
    for (key, contents) in &state.objects {
        let Some(rest) = key.strip_prefix(&prefix) else {
            continue;
        };
        let item = match rest.split_once('/') {
            Some((folder, _)) => {
                let folder = format!("{prefix}{folder}/");
                let xml = format!(
                    "<CommonPrefixes><Prefix>{}</Prefix></CommonPrefixes>",
                    escape(&folder)
                );
                (folder, xml)
            }
            None => (
                key.clone(),
                format!(
                    "<Contents><Key>{}</Key><Size>{}</Size>\
                     <LastModified>2026-12-03T00:00:00Z</LastModified></Contents>",
                    escape(key),
                    contents.len()
                ),
            ),
        };
        if items.last() != Some(&item) {
            items.push(item);
        }
    }
    items.retain(|(key, _)| after.as_ref().is_none_or(|after| key > after));
    let truncated = items.len() > page;
    items.truncate(page);
    let token = items
        .last()
        .filter(|_| truncated)
        .map(|(key, _)| {
            format!(
                "<NextContinuationToken>{}</NextContinuationToken>",
                escape(key)
            )
        })
        .unwrap_or_default();
    let items: String = items.into_iter().map(|(_, xml)| xml).collect();
    format!(
        "<ListBucketResult><Name>b</Name><Prefix>{}</Prefix>\
         <IsTruncated>{truncated}</IsTruncated>{token}{items}</ListBucketResult>",
        escape(&prefix)
    )
}
