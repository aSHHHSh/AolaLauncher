//! Sessionless HTTPS for assets. The desktop backend is used only for its
//! game socket framing, never for its general filesystem or HTTP access.

use async_channel::{Receiver, Sender};
use encoding_rs::Encoding;
use reqwest::{Client, Response, header, redirect::Policy};
use ruffle_core::backend::navigator::{
    ErrorResponse, NavigationMethod, NavigatorBackend, NullExecutor, NullSpawner, OwnedFuture,
    Request, SocketMode, SuccessResponse, async_return, get_encoding,
};
use ruffle_core::indexmap::IndexMap;
use ruffle_core::loader::Error;
use ruffle_core::socket::{ConnectionState, SocketAction, SocketHandle};
use ruffle_frontend_utils::backends::navigator::{
    ExternalNavigatorBackend, FutureSpawner, NavigatorInterface,
};
use ruffle_frontend_utils::content::{ContentDescriptor, PlayingContent};
use std::{
    borrow::Cow, collections::HashSet, fs::File, io, path::Path, rc::Rc, sync::Arc, time::Duration,
};
use tokio::sync::{Mutex, OwnedSemaphorePermit, Semaphore};
use url::{ParseError, Url};

const ASSET_LIMIT: usize = 32 * 1024 * 1024;
const POST_LIMIT: usize = 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(30);
const REFERER: &str = "https://aola.100bt.com/play/play.html";

fn official_host(host: &str) -> bool {
    host.len() <= 253
        && host.to_ascii_lowercase().ends_with(".100bt.com")
        && host.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

fn upgrade(mut url: Url) -> Url {
    if url.scheme() == "http" {
        let _ = url.set_scheme("https");
    }
    url
}

fn asset_url(base: &Url, raw: &str) -> Result<Url, ParseError> {
    if raw.len() > 8192 || raw.contains('\\') || raw.chars().any(char::is_control) {
        return Err(ParseError::InvalidDomainCharacter);
    }
    let mut url = upgrade(base.join(raw)?);
    if url.scheme() != "https"
        || !url.host_str().is_some_and(official_host)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return Err(ParseError::InvalidDomainCharacter);
    }
    url.set_fragment(None);
    Ok(url)
}

fn asset_request(client: &Client, url: Url, request: &Request) -> Result<reqwest::Request, ()> {
    // Do not forward any SWF-supplied headers. Choose the POST media type
    // independently so arbitrary fields cannot reach the HTTP stack.
    let builder = match request.method() {
        NavigationMethod::Get => client.get(url),
        NavigationMethod::Post => {
            let mut builder = client.post(url);
            if let Some((body, mime)) = request.body() {
                if body.len() > POST_LIMIT || mime.len() > 256 || mime.chars().any(char::is_control)
                {
                    return Err(());
                }
                let mime = mime
                    .split(';')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase();
                let media_type = match mime.as_str() {
                    "application/x-www-form-urlencoded"
                    | "application/json"
                    | "application/xml"
                    | "text/xml"
                    | "text/plain"
                    | "application/x-amf" => mime.as_str(),
                    _ => "application/octet-stream",
                };
                builder = builder
                    .header(header::CONTENT_TYPE, media_type)
                    .body(body.clone());
            }
            builder
        }
    };
    builder
        .header(header::REFERER, REFERER)
        .build()
        .map_err(|_| ())
}

struct Tasks(NullSpawner);

impl FutureSpawner<Error> for Tasks {
    fn spawn(&self, future: OwnedFuture<(), Error>) {
        // NullSpawner logs the full error on failure, potentially including
        // a query string. Ruffle's loader dispatches its own error events.
        self.0.spawn_local(Box::pin(async move {
            let _ = future.await;
            Ok(())
        }));
    }
}

#[derive(Clone)]
struct Sockets;

impl NavigatorInterface for Sockets {
    fn navigate_to_website(&self, _url: Url) {}

    async fn open_file(&self, _path: &Path) -> io::Result<File> {
        Err(io::ErrorKind::PermissionDenied.into())
    }

    async fn confirm_socket(&self, host: &str, port: u16) -> bool {
        port != 0 && official_host(host)
    }
}

struct Navigator {
    base: Url,
    client: Client,
    slots: Arc<Semaphore>,
    sockets: ExternalNavigatorBackend<Tasks, Sockets>,
}

pub fn new(url: Url, executor: &NullExecutor) -> Result<impl NavigatorBackend + use<>, ()> {
    if url.host_str() != Some("aola.100bt.com")
        || url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(());
    }
    let base = url.join("./").map_err(|_| ())?;
    let client = Client::builder()
        .https_only(true)
        .redirect(Policy::none())
        .referer(false)
        .connect_timeout(Duration::from_secs(10))
        .timeout(TIMEOUT)
        .build()
        .map_err(|_| ())?;
    let content = PlayingContent::DirectFile(ContentDescriptor::new_remote(url.clone()));
    let sockets = ExternalNavigatorBackend::new(
        url,
        None,
        None,
        Tasks(executor.spawner()),
        None,
        true,
        HashSet::new(),
        SocketMode::Ask,
        Rc::new(content),
        Sockets,
    );
    Ok(Navigator {
        base,
        client,
        slots: Arc::new(Semaphore::new(6)),
        sockets,
    })
}

fn failure() -> ErrorResponse {
    ErrorResponse {
        url: String::new(),
        error: Error::FetchError("Resource unavailable".into()),
    }
}

impl NavigatorBackend for Navigator {
    fn navigate_to_url(
        &self,
        _url: &str,
        _target: &str,
        _vars_method: Option<(NavigationMethod, IndexMap<String, String>)>,
    ) {
    }

    fn fetch(&self, request: Request) -> OwnedFuture<Box<dyn SuccessResponse>, ErrorResponse> {
        let Ok(url) = self.resolve_url(request.url()) else {
            return async_return(Err(failure()));
        };
        let Ok(request) = asset_request(&self.client, url.clone(), &request) else {
            return async_return(Err(failure()));
        };
        let client = self.client.clone();
        let slots = self.slots.clone();
        Box::pin(async move {
            let permit = tokio::time::timeout(TIMEOUT, slots.acquire_owned())
                .await
                .map_err(|_| failure())?
                .map_err(|_| failure())?;
            let response = client.execute(request).await.map_err(|_| failure())?;
            let status = response.status();
            if !status.is_success() || response.url() != &url {
                return Err(ErrorResponse {
                    url: String::new(),
                    error: Error::HttpNotOk("Resource rejected".into(), status.as_u16(), false, 0),
                });
            }
            let length = response.content_length();
            if length.is_some_and(|n| n > ASSET_LIMIT as u64) {
                return Err(failure());
            }
            let encoding = response
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|h| h.to_str().ok())
                .and_then(get_encoding);
            let resource: Box<dyn SuccessResponse> = Box::new(Resource {
                url: url.into(),
                status: status.as_u16(),
                encoding,
                length,
                stream: Arc::new(Mutex::new(Stream {
                    response,
                    remaining: ASSET_LIMIT,
                    _permit: permit,
                })),
            });
            Ok(resource)
        })
    }

    fn resolve_url(&self, raw: &str) -> Result<Url, ParseError> {
        asset_url(&self.base, raw)
    }

    fn pre_process_url(&self, url: Url) -> Url {
        upgrade(url)
    }

    fn spawn_future(&mut self, future: OwnedFuture<(), Error>) {
        self.sockets.spawn_future(future);
    }

    fn connect_socket(
        &mut self,
        host: String,
        port: u16,
        timeout: Duration,
        handle: SocketHandle,
        receiver: Receiver<Vec<u8>>,
        sender: Sender<SocketAction>,
    ) {
        // Reject before the shared backend logs the destination. It performs
        // the same check through confirm_socket before opening a connection.
        if !official_host(&host) || port == 0 {
            self.spawn_future(Box::pin(async move {
                let _ = sender
                    .send(SocketAction::Connect(handle, ConnectionState::Failed))
                    .await;
                Ok(())
            }));
            return;
        }
        self.sockets
            .connect_socket(host, port, timeout.min(TIMEOUT), handle, receiver, sender);
    }
}

struct Stream {
    response: Response,
    remaining: usize,
    _permit: OwnedSemaphorePermit,
}

impl Stream {
    async fn append(&mut self, output: &mut Vec<u8>) -> Result<bool, Error> {
        let Some(chunk) = self.response.chunk().await.map_err(|_| failure().error)? else {
            return Ok(false);
        };
        self.remaining = self
            .remaining
            .checked_sub(chunk.len())
            .ok_or_else(|| failure().error)?;
        output.extend_from_slice(&chunk);
        Ok(true)
    }
}

struct Resource {
    url: String,
    status: u16,
    encoding: Option<&'static Encoding>,
    length: Option<u64>,
    stream: Arc<Mutex<Stream>>,
}

impl SuccessResponse for Resource {
    fn url(&self) -> Cow<'_, str> {
        Cow::Borrowed(&self.url)
    }

    fn set_url(&mut self, url: String) {
        self.url = url;
    }

    fn status(&self) -> u16 {
        self.status
    }

    fn redirected(&self) -> bool {
        false
    }

    fn text_encoding(&self) -> Option<&'static Encoding> {
        self.encoding
    }

    fn expected_length(&self) -> Result<Option<u64>, Error> {
        Ok(self.length)
    }

    fn body(self: Box<Self>) -> OwnedFuture<Vec<u8>, Error> {
        Box::pin(async move {
            let mut stream = self.stream.try_lock().map_err(|_| failure().error)?;
            let mut body = Vec::new();
            while stream.append(&mut body).await? {}
            Ok(body)
        })
    }

    fn next_chunk(&mut self) -> OwnedFuture<Option<Vec<u8>>, Error> {
        let stream = self.stream.clone();
        Box::pin(async move {
            let mut stream = stream.try_lock().map_err(|_| failure().error)?;
            let mut bytes = Vec::new();
            Ok(stream.append(&mut bytes).await?.then_some(bytes))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dns_labels_must_be_real_subdomains() {
        for host in ["AOLA.100bt.com", "a.b.100bt.com"] {
            assert!(official_host(host));
        }
        for host in [
            "127.0.0.1",
            "::1",
            "localhost",
            "not100bt.com",
            ".100bt.com",
            "x..100bt.com",
            "-x.100bt.com",
            "x.100bt.com.invalid",
            "x@aola.100bt.com",
            "x\0.100bt.com",
        ] {
            assert!(!official_host(host));
        }
    }

    #[test]
    fn relative_assets_upgrade_without_opening_other_schemes() {
        let base = Url::parse(REFERER).unwrap();
        assert_eq!(
            asset_url(&base, "res.xml").unwrap().as_str(),
            "https://aola.100bt.com/play/res.xml"
        );
        assert_eq!(
            asset_url(&base, "http://cdn.100bt.com/a#x")
                .unwrap()
                .as_str(),
            "https://cdn.100bt.com/a"
        );
        for raw in [
            "file:///private/sample",
            "data:text/plain,hello",
            "javascript:alert(1)",
            "//aola.100bt.com.test/x",
            "//127.0.0.1/",
            "https://user@aola.100bt.com/",
            "https://aola.100bt.com:444/",
            "x\r\ny",
            "C:\\Secret",
        ] {
            assert!(asset_url(&base, raw).is_err());
        }
    }

    #[test]
    fn requests_cannot_override_transport_headers_or_post_limits() {
        let client = Client::builder().build().unwrap();
        let target = Url::parse(REFERER).unwrap();
        let post =
            |bytes, mime: &str| Request::post(REFERER.to_owned(), Some((bytes, mime.to_owned())));
        let mut req = post(vec![1, 2], "application/json");
        req.set_headers(
            [
                "Cookie",
                "Authorization",
                "Host",
                "Referer",
                "Content-Length",
            ]
            .into_iter()
            .map(|k| (k.to_owned(), "untrusted".to_owned()))
            .collect(),
        );
        let built = asset_request(&client, target.clone(), &req).unwrap();
        assert_eq!(built.headers()[header::REFERER], REFERER);
        assert_eq!(built.headers()[header::CONTENT_TYPE], "application/json");
        assert!(!built.headers().values().any(|v| v == "untrusted"));
        assert!(
            asset_request(
                &client,
                target.clone(),
                &post(Vec::new(), "application/xml\r\nX: y")
            )
            .is_err()
        );
        assert!(
            asset_request(
                &client,
                target,
                &post(vec![0; POST_LIMIT + 1], "text/plain")
            )
            .is_err()
        );
    }
}
